use super::{Download, Request};
use crate::model::ChatId;
use crate::model::media::AudioInfo;
use gtk::{glib, prelude::*};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

type Key = (ChatId, i32);

struct Row {
    key: Key,
    icon: glib::WeakRef<gtk::Image>,
    wave: glib::WeakRef<gtk::DrawingArea>,
    description: String,
    button: glib::WeakRef<gtk::Button>,
}

pub struct Player {
    pub bar: gtk::Box,
    pub source: gtk::Button,
    title: gtk::Label,
    clock: gtk::Label,
    toggle: gtk::Button,
    scale: gtk::Scale,
    stream: gtk::MediaFile,
    declared_seconds: Cell<i32>,
    video: glib::WeakRef<gtk::MediaFile>,
    current: Cell<Option<Key>>,
    task: RefCell<Option<glib::JoinHandle<()>>>,
    rows: RefCell<Vec<Row>>,
}

// Telegram gives whole seconds. Keep the decoder's finer precision when it
// agrees, but ignore missing or substantially different duration estimates.
fn duration_us(seconds: i32, decoded: i64) -> i64 {
    let declared = i64::from(seconds) * 1_000_000;
    if declared > 0 && (decoded <= 0 || decoded.abs_diff(declared) >= 1_000_000) {
        declared
    } else {
        decoded.max(0)
    }
}

fn fraction(position: i64, duration: i64) -> f64 {
    if duration <= 0 {
        return 0.;
    }
    position.clamp(0, duration) as f64 / duration as f64
}

fn time(us: i64) -> String {
    let seconds = us.max(0) / 1_000_000;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

// Telegram packs successive waveform amplitudes into five bits, least significant bit first.
fn unpack(bytes: &[u8]) -> Vec<u8> {
    (0..bytes.len() * 8 / 5)
        .map(|i| {
            let bit = 5 * i;
            let offset = bit / 8;
            let word =
                u16::from_le_bytes([bytes[offset], bytes.get(offset + 1).copied().unwrap_or(0)]);
            ((word >> (bit % 8)) & 31) as u8
        })
        .collect()
}

fn label(button: &gtk::Button, name: &str) {
    button.set_tooltip_text(Some(name));
    button.update_property(&[gtk::accessible::Property::Label(name)]);
}

fn draw_wave(
    area: &gtk::DrawingArea,
    cr: &gtk::cairo::Context,
    w: i32,
    h: i32,
    samples: &[u8],
    fraction: f64,
) {
    if samples.is_empty() || w <= 0 {
        return;
    }
    let color = area.color();
    let count = (w / 4).max(1) as usize;
    let step = w as f64 / count as f64;
    for i in 0..count {
        let peak = samples[i * samples.len() / count];
        let height = 2. + (h - 4).max(0) as f64 * peak as f64 / 31.;
        let x = step * (i as f64 + 0.5);
        let alpha = if x <= fraction * w as f64 { 1. } else { 0.35 };
        cr.set_source_rgba(
            color.red() as f64,
            color.green() as f64,
            color.blue() as f64,
            alpha,
        );
        cr.rectangle(x - 1., (h as f64 - height) / 2., 2., height);
        let _ = cr.fill();
    }
}

impl Player {
    pub fn new() -> Rc<Self> {
        let bar = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .visible(false)
            .css_classes(["audio-player"])
            .build();
        let toggle = gtk::Button::builder()
            .valign(gtk::Align::Center)
            .css_classes(["circular", "suggested-action"])
            .build();
        let stop = gtk::Button::builder()
            .icon_name("window-close-symbolic")
            .valign(gtk::Align::Center)
            .css_classes(["flat", "circular"])
            .build();
        label(&stop, "Остановить и закрыть плеер");
        let title = gtk::Label::builder()
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .xalign(0.)
            .single_line_mode(true)
            .css_classes(["caption", "heading"])
            .build();
        let source = gtk::Button::builder()
            .child(&title)
            .hexpand(true)
            .css_classes(["flat", "audio-title"])
            .tooltip_text("Перейти к сообщению")
            .build();
        let clock = gtk::Label::builder()
            .css_classes(["numeric", "caption"])
            .build();
        let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0., 1., 0.01);
        scale.set_draw_value(false);
        scale.set_hexpand(true);
        scale.update_property(&[gtk::accessible::Property::Label("Позиция воспроизведения")]);
        let timeline = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        timeline.append(&toggle);
        timeline.append(&stop);
        timeline.append(&scale);
        timeline.append(&clock);
        bar.append(&source);
        bar.append(&timeline);
        let player = Rc::new(Self {
            bar,
            source,
            title,
            clock,
            toggle,
            scale,
            stream: gtk::MediaFile::new(),
            declared_seconds: Cell::new(0),
            current: Cell::new(None),
            video: glib::WeakRef::new(),
            task: RefCell::default(),
            rows: RefCell::default(),
        });
        stop.connect_clicked(glib::clone!(
            #[weak]
            player,
            move |_| player.stop()
        ));
        player.toggle.connect_clicked(glib::clone!(
            #[weak]
            player,
            move |_| player.toggle()
        ));
        player.scale.connect_change_value(glib::clone!(
            #[weak]
            player,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, _, v| {
                if player.stream.is_seekable() {
                    player
                        .stream
                        .seek((v.clamp(0., 1.) * player.duration() as f64) as i64);
                }
                glib::Propagation::Proceed
            }
        ));
        player.stream.connect_duration_notify(glib::clone!(
            #[weak]
            player,
            move |_| player.refresh_time()
        ));
        player.stream.connect_timestamp_notify(glib::clone!(
            #[weak]
            player,
            move |_| player.refresh_time()
        ));
        player.stream.connect_prepared_notify(glib::clone!(
            #[weak]
            player,
            move |_| player.refresh()
        ));
        player.stream.connect_seekable_notify(glib::clone!(
            #[weak]
            player,
            move |_| player.refresh_time()
        ));
        player.stream.connect_playing_notify(glib::clone!(
            #[weak]
            player,
            move |_| player.refresh()
        ));
        player.stream.connect_ended_notify(glib::clone!(
            #[weak]
            player,
            move |s| {
                if s.is_ended() {
                    player.stop();
                }
            }
        ));
        player.stream.connect_error_notify(glib::clone!(
            #[weak]
            player,
            move |s| {
                if s.error().is_some() {
                    player.fail("Ошибка воспроизведения");
                }
            }
        ));
        player
    }

    pub fn current(&self) -> Option<Key> {
        self.current.get()
    }

    pub fn remove(&self, peer: ChatId, ids: &[i32]) {
        if self
            .current()
            .is_some_and(|(p, id)| p == peer && ids.contains(&id))
        {
            self.stop();
        }
    }

    pub(super) fn watch_video(self: &Rc<Self>, video: &gtk::MediaFile) {
        self.stop();
        self.video.set(Some(video));
        video.connect_playing_notify(glib::clone!(
            #[weak(rename_to=player)]
            self,
            move |v| {
                if v.is_playing() {
                    player.stop();
                }
            }
        ));
    }

    pub fn stop(&self) {
        if self.current.take().is_none() {
            return;
        }
        if let Some(task) = self.task.take() {
            task.abort();
        }
        self.stream.pause();
        self.stream.clear();
        self.declared_seconds.set(0);
        self.scale.set_value(0.);
        self.bar.set_visible(false);
        self.refresh();
    }

    fn fail(&self, message: &str) {
        self.clock.set_label(message);
        self.toggle.set_sensitive(false);
        self.scale.set_sensitive(false);
        self.refresh_rows();
    }

    fn toggle(&self) {
        self.stream.set_playing(!self.stream.is_playing());
    }

    fn duration(&self) -> i64 {
        duration_us(self.declared_seconds.get(), self.stream.duration())
    }

    fn progress(&self) -> f64 {
        fraction(self.stream.timestamp(), self.duration())
    }

    fn refresh_time(&self) {
        let duration = self.duration();
        let pos = self.stream.timestamp();
        self.scale
            .set_sensitive(self.stream.is_seekable() && duration > 0);
        if self.stream.is_prepared() {
            let elapsed = time(pos);
            let text = format!("{} / {}", elapsed, time(duration));
            self.clock.set_label(&text);
            self.scale.set_value(self.progress());
            self.scale
                .update_property(&[gtk::accessible::Property::ValueText(&text)]);
            for row in self
                .rows
                .borrow()
                .iter()
                .filter(|r| self.current() == Some(r.key))
            {
                if let Some(wave) = row.wave.upgrade() {
                    wave.queue_draw();
                }
            }
        }
    }

    fn refresh(&self) {
        let playing = self.stream.is_playing();
        self.toggle.set_icon_name(if playing {
            "media-playback-pause-symbolic"
        } else {
            "media-playback-start-symbolic"
        });
        label(
            &self.toggle,
            if playing {
                "Пауза"
            } else {
                "Продолжить воспроизведение"
            },
        );
        self.toggle.set_sensitive(self.stream.is_prepared());
        self.refresh_time();
        self.refresh_rows();
    }

    fn refresh_rows(&self) {
        self.rows.borrow_mut().retain(|row| {
            let (Some(icon), Some(button)) = (row.icon.upgrade(), row.button.upgrade()) else {
                return false;
            };
            let active = self.current() == Some(row.key);
            let (name, tip) = if active && self.stream.is_playing() {
                ("media-playback-pause-symbolic", "Пауза")
            } else if active && !self.stream.is_prepared() && self.task.borrow().is_some() {
                ("process-stop-symbolic", "Отменить загрузку")
            } else {
                ("media-playback-start-symbolic", "Воспроизвести")
            };
            icon.set_icon_name(Some(name));
            button.set_tooltip_text(Some(tip));
            button.update_property(&[gtk::accessible::Property::Label(&format!(
                "{tip} · {}",
                row.description
            ))]);
            if let Some(wave) = row.wave.upgrade() {
                wave.queue_draw();
            }
            if active {
                button.add_css_class("accent");
            } else {
                button.remove_css_class("accent");
            }
            true
        });
    }

    pub(super) fn row(
        self: &Rc<Self>,
        request: Request,
        source: String,
        info: Option<&AudioInfo>,
    ) -> gtk::Button {
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let icon = gtk::Image::new();
        content.append(&icon);
        let key = (request.peer_id, request.id);
        let name = info
            .and_then(|i| i.title.as_deref())
            .unwrap_or(request.attachment.0.label());
        let duration = info
            .map(|i| time(i64::from(i.duration) * 1_000_000))
            .unwrap_or_default();
        let description = format!("{name} {duration}");
        let samples = info.map(|i| unpack(&i.waveform)).unwrap_or_default();
        let wave = gtk::DrawingArea::builder()
            .hexpand(true)
            .height_request(30)
            .build();
        if samples.is_empty() {
            content.append(
                &gtk::Label::builder()
                    .label(name)
                    .hexpand(true)
                    .xalign(0.)
                    .single_line_mode(true)
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .build(),
            );
        } else {
            wave.set_draw_func(glib::clone!(
                #[weak(rename_to=player)]
                self,
                move |area, cr, w, h| {
                    let pos = if player.current() == Some(key) {
                        player.progress()
                    } else {
                        0.
                    };
                    draw_wave(area, cr, w, h, &samples, pos);
                }
            ));
            let click = gtk::GestureClick::new();
            click.connect_pressed(glib::clone!(
                #[weak(rename_to=player)]
                self,
                move |gesture, _, x, _| {
                    if player.current() == Some(key)
                        && player.stream.is_seekable()
                        && let Some(area) = gesture.widget()
                    {
                        gesture.set_state(gtk::EventSequenceState::Claimed);
                        let position = (x / area.width().max(1) as f64).clamp(0., 1.);
                        player
                            .stream
                            .seek((position * player.duration() as f64) as i64);
                    }
                }
            ));
            wave.add_controller(click);
            content.append(&wave);
        }
        if !duration.is_empty() {
            content.append(
                &gtk::Label::builder()
                    .label(&duration)
                    .css_classes(["caption", "numeric"])
                    .build(),
            );
        }
        let button = gtk::Button::builder().child(&content).hexpand(true).build();
        self.rows.borrow_mut().push(Row {
            key,
            description,
            wave: wave.downgrade(),
            icon: icon.downgrade(),
            button: button.downgrade(),
        });
        self.refresh_rows();
        let seconds = info.map_or(0, |info| info.duration);
        button.connect_clicked(move |_| request.player.play(&request, &source, seconds));
        button
    }

    fn play(self: &Rc<Self>, request: &Request, source: &str, seconds: i32) {
        let key = (request.peer_id, request.id);
        if self.current() == Some(key) {
            if self.stream.is_prepared() {
                self.toggle();
                return;
            }
            if self.task.borrow().is_some() {
                self.stop();
                return;
            }
        }
        self.stop();
        if let Some(video) = self.video.upgrade() {
            video.pause();
        }
        self.declared_seconds.set(seconds);
        self.current.set(Some(key));
        self.title.set_label(source);
        self.source
            .set_tooltip_text(Some(&format!("Перейти к сообщению · {source}")));
        self.clock.set_label("Загрузка…");
        self.bar.set_visible(true);
        let rx = request.download(false);
        let weak = Rc::downgrade(self);
        let source = source.to_owned();
        let task = glib::spawn_future_local(async move {
            loop {
                let event = rx.recv().await;
                let Some(player) = weak.upgrade() else { return };
                if player.current() != Some(key) {
                    return;
                }
                match event {
                    Ok(Download::Progress(f)) => {
                        player.clock.set_label(&format!("{:.0} %", 100. * f))
                    }
                    Ok(Download::AudioInfo(AudioInfo {
                        title, duration, ..
                    })) => {
                        if duration > 0 {
                            player.declared_seconds.set(duration);
                        }
                        if let Some(title) = title {
                            player.title.set_label(&format!("{title} · {source}"));
                        }
                    }
                    result => {
                        player.task.take();
                        match result {
                            Ok(Download::Complete(bytes)) => {
                                let input = gtk::gio::MemoryInputStream::from_bytes(
                                    &glib::Bytes::from_owned(bytes),
                                );
                                player.stream.set_input_stream(Some(&input));
                                player.stream.play();
                            }
                            Ok(Download::TooLarge(_)) => player.fail("Больше 64 МиБ"),
                            _ => player.fail("Ошибка загрузки"),
                        }
                        break;
                    }
                }
            }
        });
        self.task.replace(Some(task));
        self.refresh();
    }
}

#[test]
fn long_voice_progress_handles_missing_and_short_duration_estimates() {
    for estimate in [0, 12_000_000, 50_000_000] {
        let duration = duration_us(50, estimate);
        assert_eq!(fraction(10_000_000, duration), 0.2);
        assert_eq!(fraction(15_000_000, duration), 0.3);
        assert_eq!(fraction(50_000_000, duration), 1.);
    }
    assert_eq!(fraction(10_000_000, duration_us(0, 0)), 0.);
    assert_eq!(duration_us(50, 50_300_000), 50_300_000);
    assert_eq!(duration_us(0, 12_000_000), 12_000_000);
}

#[test]
fn telegram_waveform() {
    assert_eq!(
        unpack(&[0x41, 0x0c, 0x52, 0xcc, 0x41]),
        [1, 2, 3, 4, 5, 6, 7, 8]
    );
    assert_eq!(unpack(&[255]), [31]);
}

#[test]
#[ignore = "Requires a GTK display"]
fn shared_playback() {
    use crate::{model::media::Kind, services::tg::TgCommand};
    use adw::prelude::AdwWindowExt;
    adw::init().unwrap();
    crate::ui::load_app_css();
    let player = Player::new();
    let win = adw::Window::builder()
        .default_width(360)
        .default_height(240)
        .build();
    let layout = adw::ToolbarView::new();
    layout.add_bottom_bar(&player.bar);
    win.set_content(Some(&layout));
    win.present();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let duration = std::env::var("GNOMEGRAM_TEST_AUDIO_SECONDS")
        .ok()
        .and_then(|s| s.parse::<i32>().ok())
        .unwrap_or(3);
    let row = |peer| {
        player.row(
            Request {
                tx: tx.clone(),
                player: player.clone(),
                peer_id: crate::model::id::chat(peer),
                id: 1,
                attachment: (Kind::Voice, false),
            },
            format!("Отправитель · Чат {peer} · 12:00"),
            Some(&AudioInfo {
                title: None,
                waveform: vec![0x55; 63],
                duration,
            }),
        )
    };
    let mut pending = || {
        let TgCommand::FetchMedia { reply, .. } = rx.try_recv().unwrap() else {
            panic!()
        };
        reply
    };
    let ctx = glib::MainContext::default();
    let wait = |millis| {
        ctx.block_on(glib::timeout_future(std::time::Duration::from_millis(
            millis,
        )))
    };
    let first = row(10);
    let wrapper = super::widget(
        tx.clone(),
        crate::model::id::chat(10),
        44,
        (Kind::Voice, false),
        &player,
        None,
        "Голосовое".into(),
    );
    wrapper.allocate(560, 60, -1, None);
    assert_eq!(
        wrapper
            .first_child()
            .unwrap()
            .compute_bounds(&wrapper)
            .unwrap()
            .width() as i32,
        560
    );
    layout.set_content(Some(&first));
    first.emit_clicked();
    let old = pending();
    let second = row(20);
    layout.set_content(Some(&second));
    second.emit_clicked();
    let active = pending();
    wait(80);
    assert!(old.is_closed());
    assert_eq!(player.current(), Some((crate::model::id::chat(20), 1)));
    assert!(player.title.label().contains("Чат 20"));
    assert!(player.bar.is_visible());
    let timeline = player.bar.last_child().unwrap();
    assert_eq!(timeline.first_child().unwrap(), player.toggle);
    let close = player
        .toggle
        .next_sibling()
        .and_downcast::<gtk::Button>()
        .unwrap();
    assert_eq!(close.icon_name().as_deref(), Some("window-close-symbolic"));
    assert_eq!(player.scale.parent().unwrap(), timeline);
    assert!(player.bar.measure(gtk::Orientation::Vertical, 280).0 <= 60);
    assert!(player.bar.measure(gtk::Orientation::Horizontal, -1).0 <= 240);
    layout.set_content(Some(&first));
    drop(second);
    let audio = std::env::var_os("GNOMEGRAM_TEST_AUDIO").map(|p| std::fs::read(p).unwrap());
    if let Some(bytes) = audio {
        active
            .try_send(Download::AudioInfo(AudioInfo {
                duration,
                title: None,
                waveform: vec![0x55; 63],
            }))
            .unwrap();
        active.try_send(Download::Complete(bytes.clone())).unwrap();
        wait(600);
        assert!(player.stream.is_playing(), "{:?}", player.stream.error());
        assert!(player.stream.timestamp() > 0);
        assert!(player.scale.is_visible());
        assert!(player.stream.is_seekable());
        player
            .scale
            .emit_by_name::<bool>("change-value", &[&gtk::ScrollType::Jump, &0.5f64]);
        wait(250);
        assert!(player.stream.timestamp() >= player.stream.duration() / 2 - 150_000);
        player.toggle.emit_clicked();
        assert!(!player.stream.is_playing());
        player.toggle.emit_clicked();
        assert!(player.stream.is_playing());
        first.emit_clicked();
        assert!(!player.stream.is_playing());
        assert!(player.stream.input_stream().is_none());
        pending()
            .try_send(Download::Complete(bytes.clone()))
            .unwrap();
        wait(500);
        assert!(player.stream.is_playing());
        assert_eq!(player.current(), Some((crate::model::id::chat(10), 1)));
        if duration == 50 {
            wait(14_500);
            assert!((0.27..0.33).contains(&player.progress()));
            assert!((0.27..0.33).contains(&player.scale.value()));
        }

        player.stream.seek(player.stream.duration() - 250_000);
        wait(900);
        assert!(player.current().is_none());
        first.emit_clicked();
        pending().try_send(Download::Complete(bytes)).unwrap();
        wait(400);
        assert!(player.stream.is_playing());
    }
    close.emit_clicked();
    assert!(!player.bar.is_visible());
    assert!(player.current().is_none());
    assert!(!player.stream.is_playing());
    win.destroy();
}
