use super::{Download, Kind, Request, decode};
use adw::prelude::*;
use gtk::{gdk, glib};
use std::{
    cell::{Cell, OnceCell},
    rc::Rc,
};

// Owned by the chat row. Reopening during an upgrade shares the same request.
pub(super) struct Preview {
    preview: gdk::Texture,
    thumbnail: bool,
    full: OnceCell<glib::Bytes>,
    pending: Cell<bool>,
    target: glib::WeakRef<gtk::Picture>,
}

impl Preview {
    pub(super) fn new(preview: gdk::Texture, thumbnail: bool) -> Rc<Self> {
        Rc::new(Self {
            preview,
            thumbnail,
            full: OnceCell::new(),
            pending: Cell::new(false),
            target: glib::WeakRef::new(),
        })
    }

    fn present(self: &Rc<Self>, picture: &gtk::Picture, request: &Request) {
        self.target.set(Some(picture));
        if let Some(bytes) = self.full.get().cloned() {
            picture.set_paintable(Some(&self.preview));
            let target = picture.downgrade();
            glib::spawn_future_local(async move {
                if let Some(texture) = decode(bytes).await
                    && let Some(picture) = target.upgrade()
                {
                    picture.set_paintable(Some(&texture));
                }
            });
            return;
        }
        picture.set_paintable(Some(&self.preview));
        if !self.thumbnail || self.pending.replace(true) {
            return;
        }
        let rx = request.download(false);
        let photo = self.clone();
        glib::spawn_future_local(async move {
            while let Ok(event) = rx.recv().await {
                if let Download::Complete(bytes) = event {
                    let bytes = glib::Bytes::from_owned(bytes);
                    if let Some(texture) = decode(bytes.clone()).await {
                        let _ = photo.full.set(bytes);
                        if let Some(target) = photo.target.upgrade() {
                            target.set_paintable(Some(&texture));
                        }
                    }
                    break;
                }
            }
            photo.pending.set(false);
        });
    }
}

// GTK embeds its volume popover inside the media controls.
fn volume_popup(widget: &gtk::Widget) -> Option<gtk::Popover> {
    if let Some(scale) = widget.downcast_ref::<gtk::ScaleButton>() {
        return scale.popup().downcast().ok();
    }
    let mut child = widget.first_child();
    while let Some(w) = child {
        if let Some(popup) = volume_popup(&w) {
            return Some(popup);
        }
        child = w.next_sibling();
    }
    None
}

fn window(widget: &impl IsA<gtk::Widget>) -> Option<gtk::Window> {
    widget.root()?.downcast().ok()
}

fn pages(main: &adw::ApplicationWindow) -> Option<gtk::Stack> {
    main.content()?
        .downcast::<adw::ToolbarView>()
        .ok()?
        .content()?
        .downcast()
        .ok()
}

fn dismiss(panel: &gtk::Box) {
    let Some(win) = window(panel) else { return };
    if let Some(stack) = panel.parent().and_downcast::<gtk::Stack>() {
        win.unfullscreen();
        stack.set_visible_child_name("chats");
        stack.remove(panel);
    } else {
        win.close();
    }
}

pub(crate) fn close_all(main: &adw::ApplicationWindow) {
    if let Some(panel) = pages(main)
        .and_then(|s| s.child_by_name("viewer"))
        .and_downcast::<gtk::Box>()
    {
        dismiss(&panel);
    }
    if let Some(app) = main.application() {
        for win in app.windows() {
            if win.has_css_class("media-popout")
                && win.transient_for().as_ref() == Some(main.upcast_ref())
            {
                win.close();
            }
        }
    }
}

fn move_player(panel: &gtk::Box, button: &gtk::Button) {
    let Some(win) = window(panel) else { return };
    if let Ok(main) = win.clone().downcast::<adw::ApplicationWindow>() {
        let Some(stack) = pages(&main) else { return };
        let popup = adw::Window::builder()
            .title("Видео")
            .transient_for(&main)
            .destroy_with_parent(true)
            .default_width(480)
            .default_height(340)
            .css_classes(["media-popout"])
            .build();
        popup.set_application(main.application().as_ref());
        main.unfullscreen();
        stack.set_visible_child_name("chats");
        stack.remove(panel);
        popup.set_content(Some(panel));
        button.set_icon_name("view-restore-symbolic");
        button.set_tooltip_text(Some("Вернуть в приложение"));
        button.update_property(&[gtk::accessible::Property::Label("Вернуть в приложение")]);
        popup.present();
    } else if let Some(main) = win.transient_for().and_downcast::<adw::ApplicationWindow>()
        && let Some(stack) = pages(&main)
        && let Some(popup) = win.downcast_ref::<adw::Window>()
    {
        if let Some(old) = stack.child_by_name("viewer").and_downcast::<gtk::Box>() {
            dismiss(&old);
        }
        popup.set_content(None::<&gtk::Widget>);
        stack.add_named(panel, Some("viewer"));
        stack.set_visible_child(panel);
        button.set_icon_name("window-new-symbolic");
        button.set_tooltip_text(Some("Вынести в отдельное окно"));
        button.update_property(&[gtk::accessible::Property::Label("Вынести в отдельное окно")]);
        popup.close();
        main.present();
    }
    panel.grab_focus();
}

pub(super) fn action(icon: &str, tip: &str) -> gtk::Button {
    let button = gtk::Button::builder()
        .icon_name(icon)
        .tooltip_text(tip)
        .css_classes(["flat", "circular"])
        .build();
    button.update_property(&[gtk::accessible::Property::Label(tip)]);
    button
}

fn fullscreen(widget: &impl IsA<gtk::Widget>) {
    if let Some(win) = window(widget) {
        win.set_fullscreened(!win.is_fullscreen());
    }
}

fn toggle(stream: &gtk::MediaFile) {
    if !stream.is_prepared() {
        return;
    }
    if stream.is_ended() {
        stream.seek(0);
    }
    stream.set_playing(!stream.is_playing());
}

// Animate only a temporary preview. Layout and playback underneath it stay stable.
fn expand_preview(
    stage: &gtk::Overlay,
    stack: &gtk::Stack,
    origin: gtk::graphene::Rect,
    texture: &gdk::Texture,
) {
    if !stage.settings().is_gtk_enable_animations() || origin.width() <= 0. || origin.height() <= 0.
    {
        return;
    }
    let cover = gtk::Box::builder()
        .can_target(false)
        .css_classes(["media-viewer"])
        .build();
    let image = gtk::Picture::builder()
        .paintable(texture)
        .can_shrink(true)
        .content_fit(gtk::ContentFit::Contain)
        .hexpand(true)
        .vexpand(true)
        .build();
    image.set_opacity(0.);
    cover.append(&image);
    stage.add_overlay(&cover);
    let stack = stack.downgrade();
    stage.add_tick_callback(move |stage, _| {
        if stage.width() == 0 || stage.height() == 0 {
            return glib::ControlFlow::Continue;
        }
        let Some(bounds) = stack
            .upgrade()
            .and_then(|stack| stage.compute_bounds(&stack))
        else {
            stage.remove_overlay(&cover);
            return glib::ControlFlow::Break;
        };
        let w = bounds.width();
        let h = bounds.height();
        let x = (origin.x() - bounds.x()).clamp(0., (w - origin.width()).max(0.));
        let y = (origin.y() - bounds.y()).clamp(0., (h - origin.height()).max(0.));
        let image = image.clone();
        let target = adw::CallbackAnimationTarget::new(move |value| {
            image.set_opacity(1.);
            let remaining = 1. - value as f32;
            image.set_margin_start((x * remaining) as i32);
            image.set_margin_top((y * remaining) as i32);
            image.set_margin_end(((w - x - origin.width()).max(0.) * remaining) as i32);
            image.set_margin_bottom(((h - y - origin.height()).max(0.) * remaining) as i32);
        });
        let animation = adw::TimedAnimation::new(stage, 0., 1., 220, target);
        animation.set_easing(adw::Easing::EaseOutCubic);
        let cover = cover.clone();
        animation.connect_done(glib::clone!(
            #[weak]
            stage,
            move |_| stage.remove_overlay(&cover)
        ));
        animation.play();
        glib::ControlFlow::Break
    });
}

pub(super) fn show(source: &impl IsA<gtk::Widget>, request: Request, photo: Option<Rc<Preview>>) {
    let Some(main) = source.root().and_downcast::<adw::ApplicationWindow>() else {
        return;
    };
    let Some(stack) = pages(&main) else { return };
    close_all(&main);
    let origin = source.compute_bounds(&stack);
    let video = request.attachment.0 == Kind::Video;
    let panel = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .focusable(true)
        .css_classes(["media-viewer"])
        .build();
    let bar = gtk::Box::builder()
        .spacing(6)
        .margin_start(10)
        .margin_end(10)
        .margin_top(6)
        .margin_bottom(6)
        .build();
    let title = gtk::Label::builder()
        .label(request.attachment.0.label())
        .hexpand(true)
        .xalign(0.0)
        .css_classes(["heading"])
        .build();
    let back = action("go-previous-symbolic", "Назад (Esc)");
    back.connect_clicked(glib::clone!(
        #[weak]
        panel,
        move |_| dismiss(&panel)
    ));
    bar.append(&back);
    bar.append(&title);
    let handle = gtk::WindowHandle::new();
    handle.set_child(Some(&bar));
    panel.append(&handle);
    if video {
        let pop = action("window-new-symbolic", "Вынести в отдельное окно");
        pop.connect_clicked(glib::clone!(
            #[weak]
            panel,
            move |b| move_player(&panel, b)
        ));
        bar.append(&pop);
    }
    let expand = action("view-fullscreen-symbolic", "Полный экран (F11)");
    expand.connect_clicked(fullscreen);
    // A player can move between two toplevels while it is playing.
    let binding = std::cell::RefCell::new(None::<glib::Binding>);
    expand.connect_root_notify(move |b| {
        if let Some(old) = binding.take() {
            old.unbind();
        }
        if let Some(win) = window(b) {
            let current = win
                .bind_property("fullscreened", b, "icon-name")
                .transform_to(|_, full: bool| {
                    Some(if full {
                        "view-restore-symbolic"
                    } else {
                        "view-fullscreen-symbolic"
                    })
                })
                .sync_create()
                .build();
            binding.replace(Some(current));
        }
    });
    bar.append(&expand);
    let stage = gtk::Overlay::builder().vexpand(true).hexpand(true).build();
    let picture = gtk::Picture::builder()
        .can_shrink(true)
        .content_fit(gtk::ContentFit::Contain)
        .build();

    let loading = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .build();
    let status = gtk::Label::builder()
        .label("Загрузка…")
        .wrap(true)
        .max_width_chars(32)
        .build();
    let progress = gtk::ProgressBar::builder().width_request(200).build();
    loading.append(&status);
    if video {
        progress.set_visible(false);
        loading.add_css_class("osd");
        loading.add_css_class("video-loading");
        loading.prepend(
            &adw::Spinner::builder()
                .width_request(24)
                .height_request(24)
                .build(),
        );
    } else {
        loading.append(&progress);
    }
    stage.add_overlay(&loading);
    panel.append(&stage);

    let stream = gtk::MediaFile::new();
    if video {
        stage.set_child(Some(&picture));
        request.player.watch_video(&stream);
        let controls = gtk::MediaControls::new(Some(&stream));
        if let Some(popup) = volume_popup(controls.upcast_ref()) {
            popup.set_position(gtk::PositionType::Top);
        }
        controls.set_margin_bottom(8);
        controls.set_margin_start(8);
        controls.set_margin_end(8);
        panel.append(&controls);
        if let Some(preview) = photo.as_ref() {
            picture.set_paintable(Some(&preview.preview));
        }
        picture.connect_realize(glib::clone!(
            #[weak]
            stream,
            move |p| {
                if let Some(surface) = p.native().and_then(|n| n.surface()) {
                    stream.realize(&surface);
                }
            }
        ));
        picture.connect_unrealize(glib::clone!(
            #[weak]
            stream,
            move |p| {
                if let Some(surface) = p.native().and_then(|n| n.surface()) {
                    stream.unrealize(&surface);
                }
            }
        ));
        stream.connect_prepared_notify(glib::clone!(
            #[weak]
            loading,
            #[weak]
            picture,
            move |s| {
                if s.is_prepared() {
                    picture.set_paintable(Some(s));
                    loading.set_visible(false);
                }
            }
        ));
        stream.connect_error_notify(glib::clone!(
            #[weak]
            loading,
            #[weak]
            status,
            move |s| {
                if s.error().is_some() {
                    status.set_label("Не удалось воспроизвести видео");
                    loading.set_visible(true);
                }
            }
        ));
        let click = gtk::GestureClick::new();
        click.connect_released(glib::clone!(
            #[weak]
            stream,
            move |_, _, _, _| toggle(&stream)
        ));
        picture.add_controller(click);
    } else {
        super::zoom::install(&panel, &stage, &picture);
        let click = gtk::GestureClick::new();
        click.connect_released(|gesture, n, _, _| {
            if n == 2
                && let Some(widget) = gesture.widget()
            {
                fullscreen(&widget);
            }
        });
        stage.add_controller(click);
    }
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed(glib::clone!(
        #[weak]
        panel,
        #[strong]
        stream,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, key, _, _| {
            match key {
                gdk::Key::Escape => {
                    if let Some(win) = window(&panel)
                        && win.is_fullscreen()
                    {
                        win.unfullscreen();
                    } else {
                        dismiss(&panel);
                    }
                }
                gdk::Key::F11 => fullscreen(&panel),
                gdk::Key::space if video && panel.has_focus() => toggle(&stream),
                gdk::Key::Left | gdk::Key::Right
                    if video && panel.has_focus() && stream.is_seekable() =>
                {
                    let delta = if key == gdk::Key::Right {
                        5_000_000
                    } else {
                        -5_000_000
                    };
                    stream.seek((stream.timestamp() + delta).clamp(0, stream.duration().max(0)));
                }
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        }
    ));
    panel.add_controller(keys);
    stack.add_named(&panel, Some("viewer"));
    stack.set_visible_child(&panel);
    panel.grab_focus();

    if let (Some(origin), Some(preview)) = (origin, photo.as_ref()) {
        expand_preview(&stage, &stack, origin, &preview.preview);
    }
    if !video && let Some(photo) = photo {
        loading.set_visible(false);
        photo.present(&picture, &request);
        return;
    }
    let rx = request.download(false);
    let player = request.player;
    let future = glib::spawn_future_local(async move {
        while let Ok(event) = rx.recv().await {
            match event {
                Download::AudioInfo(_) | Download::Thumbnail(_) => continue,
                Download::Video(buffer) => {
                    status.set_label("Буферизация…");
                    progress.set_visible(false);
                    stream.set_input_stream(Some(&buffer.input()));
                    if player.current().is_none() {
                        stream.play();
                    }
                }
                Download::Progress(fraction) => {
                    progress.set_fraction(fraction);
                    status.set_label(&format!("Загрузка · {:.0} %", fraction * 100.0));
                }
                Download::TooLarge(limit) => {
                    status.set_label(&format!("Файл превышает лимит {} МиБ", limit / 1024 / 1024));
                    progress.set_visible(false);
                    return;
                }
                Download::Complete(bytes) => {
                    loading.set_visible(false);
                    progress.set_visible(false);
                    let bytes = glib::Bytes::from_owned(bytes);
                    if let Some(texture) = decode(bytes).await {
                        picture.set_paintable(Some(&texture));
                        return;
                    }
                    break;
                }
            }
        }
        loading.set_visible(true);
        progress.set_visible(false);
        status.set_label("Не удалось загрузить файл. Откройте его ещё раз.");
    });
    panel.connect_destroy(move |_| future.abort());
}

#[test]
#[ignore = "Requires a GTK display"]
fn viewer_round_trip() {
    use crate::services::tg::TgCommand;
    adw::init().unwrap();
    let main = adw::ApplicationWindow::builder()
        .default_width(800)
        .default_height(600)
        .build();
    let stack = gtk::Stack::new();
    let source = gtk::Box::new(gtk::Orientation::Vertical, 0);
    stack.add_named(&source, Some("chats"));
    let layout = adw::ToolbarView::new();
    layout.set_content(Some(&stack));
    main.set_content(Some(&layout));
    main.present();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let req = Request {
        player: super::audio::Player::new(),
        tx,
        peer_id: crate::model::id::chat(1),
        id: 2,
        attachment: (Kind::Photo, false),
    };
    show(&source, req.clone(), None);
    let TgCommand::FetchMedia {
        preview: false,
        reply,
        ..
    } = rx.try_recv().unwrap()
    else {
        panic!()
    };
    let tex = gdk::MemoryTexture::new(
        1,
        1,
        gdk::MemoryFormat::R8g8b8a8,
        &glib::Bytes::from_static(&[0, 0, 255, 255]),
        4,
    );
    reply
        .try_send(Download::Complete(tex.save_to_png_bytes().to_vec()))
        .unwrap();
    let ctx = glib::MainContext::default();
    ctx.block_on(glib::timeout_future(std::time::Duration::from_millis(120)));
    let panel = stack
        .child_by_name("viewer")
        .and_downcast::<gtk::Box>()
        .unwrap();
    let buttons = panel.last_child().unwrap();
    let scroll = buttons
        .prev_sibling()
        .and_downcast::<gtk::Overlay>()
        .unwrap()
        .child()
        .and_downcast::<gtk::ScrolledWindow>()
        .unwrap();
    let picture = scroll
        .child()
        .unwrap()
        .first_child()
        .and_downcast::<gtk::Picture>()
        .unwrap();
    assert!(picture.paintable().is_some());
    scroll.allocate(640, 400, -1, None);
    let original = picture.width_request();
    buttons
        .last_child()
        .and_downcast::<gtk::Button>()
        .unwrap()
        .emit_clicked();
    assert!(picture.width_request() > original);
    buttons
        .first_child()
        .and_downcast::<gtk::Button>()
        .unwrap()
        .emit_clicked();
    assert_eq!(picture.width_request(), original);
    assert!(!picture.can_target());
    let controllers = scroll.parent().unwrap().observe_controllers();
    let wheel = controllers
        .iter::<glib::Object>()
        .flatten()
        .find_map(|o| o.downcast::<gtk::EventControllerScroll>().ok())
        .unwrap();
    let drag = controllers
        .iter::<glib::Object>()
        .flatten()
        .find_map(|o| o.downcast::<gtk::GestureDrag>().ok())
        .unwrap();
    assert!(wheel.emit_by_name::<bool>("scroll", &[&0f64, &-1f64]));
    assert!(picture.width_request() > original);
    scroll.allocate(640, 400, -1, None);
    let vertical = scroll.vadjustment();
    assert!(vertical.upper() > vertical.page_size());
    vertical.set_value(0.);
    drag.emit_by_name::<()>("drag-begin", &[&20f64, &80f64]);
    drag.emit_by_name::<()>("drag-update", &[&0f64, &-25f64]);
    assert_eq!(vertical.value(), 25.);
    assert!(wheel.emit_by_name::<bool>("scroll", &[&0f64, &1f64]));
    assert_eq!(picture.width_request(), original);
    let header = panel
        .first_child()
        .and_downcast::<gtk::WindowHandle>()
        .unwrap()
        .child()
        .unwrap();
    let back = header.first_child().and_downcast::<gtk::Button>().unwrap();
    assert_eq!(back.icon_name().as_deref(), Some("go-previous-symbolic"));
    back.emit_clicked();
    assert_eq!(stack.visible_child_name().as_deref(), Some("chats"));

    // The full photo is ready immediately; a thumbnail upgrades just once,
    // including when the viewer is reopened before Telegram answers.
    let full = Preview::new(tex.clone().upcast(), false);
    show(&source, req.clone(), Some(full));
    assert!(rx.try_recv().is_err());
    let preview = Preview::new(tex.clone().upcast(), true);
    show(&source, req.clone(), Some(preview.clone()));
    assert!(preview.target.upgrade().unwrap().paintable().is_some());
    let TgCommand::FetchMedia {
        preview: false,
        reply,
        ..
    } = rx.try_recv().unwrap()
    else {
        panic!()
    };
    show(&source, req.clone(), Some(preview.clone()));
    assert!(rx.try_recv().is_err());
    reply
        .try_send(Download::Complete(tex.save_to_png_bytes().to_vec()))
        .unwrap();
    ctx.block_on(glib::timeout_future(std::time::Duration::from_millis(120)));
    assert!(preview.full.get().is_some());
    show(&source, req.clone(), Some(preview));
    assert!(rx.try_recv().is_err());
    close_all(&main);
    let row = super::widget(
        req.tx.clone(),
        crate::model::id::chat(1),
        3,
        (Kind::Video, false),
        &req.player,
        None,
        String::new(),
    );
    source.append(&row);
    let TgCommand::FetchMedia {
        preview: true,
        reply,
        ..
    } = rx.try_recv().unwrap()
    else {
        panic!()
    };
    reply
        .try_send(Download::Complete(tex.save_to_png_bytes().to_vec()))
        .unwrap();
    ctx.block_on(glib::timeout_future(std::time::Duration::from_millis(120)));
    let frame = row.first_child().unwrap();
    assert!(frame.next_sibling().is_none());
    let launch = frame.last_child().and_downcast::<gtk::Button>().unwrap();
    let play = launch
        .child()
        .unwrap()
        .last_child()
        .and_downcast::<gtk::Image>()
        .unwrap();
    assert_eq!(
        play.icon_name().as_deref(),
        Some("media-playback-start-symbolic")
    );
    assert_eq!(
        (play.halign(), play.valign()),
        (gtk::Align::Center, gtk::Align::Center)
    );
    ctx.block_on(glib::timeout_future(std::time::Duration::from_millis(120)));
    launch.emit_clicked();
    let TgCommand::FetchMedia {
        preview: false,
        reply,
        ..
    } = rx.try_recv().unwrap()
    else {
        panic!()
    };
    let panel = stack
        .child_by_name("viewer")
        .and_downcast::<gtk::Box>()
        .unwrap();
    let controls = panel
        .last_child()
        .and_downcast::<gtk::MediaControls>()
        .unwrap();
    assert_eq!(
        volume_popup(controls.upcast_ref()).unwrap().position(),
        gtk::PositionType::Top
    );
    let stream = controls.media_stream().unwrap();
    if let Some(path) = std::env::var_os("GNOMEGRAM_TEST_VIDEO") {
        use crate::services::video::CHUNK;
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        let bytes = std::fs::read(path).unwrap();
        let size = bytes.len();
        let received = Arc::new(AtomicUsize::new(size.min(CHUNK)));
        let downloaded = received.clone();
        let writer = crate::services::video::Writer::new(bytes.len());
        writer
            .insert(
                0,
                bytes[..bytes.len().min(crate::services::video::CHUNK)].to_vec(),
            )
            .unwrap();
        reply.try_send(Download::Video(writer.buffer())).unwrap();

        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
                .unwrap();
            rt.block_on(async move {
                while let Some(i) = writer.next().await {
                    tokio::time::sleep(std::time::Duration::from_millis(40)).await;
                    let chunk = bytes[i * CHUNK..((i + 1) * CHUNK).min(size)].to_vec();
                    downloaded.fetch_add(chunk.len(), Ordering::Relaxed);
                    writer.insert(i, chunk).unwrap();
                }
            });
        });
        ctx.block_on(glib::timeout_future(std::time::Duration::from_millis(1000)));
        assert!(stream.error().is_none(), "{:?}", stream.error());
        assert!(stream.timestamp() > 0);
        if size > 16 * CHUNK {
            let loaded = received.load(Ordering::Relaxed);
            gtk::glib::g_debug!(
                "Gnomegram",
                "Playback started with {loaded} of {size} bytes"
            );
            assert!(loaded < size);
        }
        assert!(stream.is_seekable());
        stream.pause();
        stream.seek(1_500_000);
        ctx.block_on(glib::timeout_future(std::time::Duration::from_millis(300)));
        assert!(stream.timestamp().abs_diff(1_500_000) < 300_000);
        stream.play();
    }
    let button = gtk::Button::new();
    move_player(&panel, &button);
    assert_eq!(stack.visible_child_name().as_deref(), Some("chats"));
    assert!(window(&panel).unwrap().has_css_class("media-popout"));
    if stream.is_prepared() {
        let position = stream.timestamp();
        ctx.block_on(glib::timeout_future(std::time::Duration::from_millis(300)));
        assert!(stream.timestamp() > position);
    }
    move_player(&panel, &button);
    assert_eq!(stack.visible_child_name().as_deref(), Some("viewer"));
    assert_eq!(controls.media_stream().unwrap(), stream);
    dismiss(&panel);
    assert_eq!(stack.visible_child_name().as_deref(), Some("chats"));
    main.destroy();
}
