use crate::model::{
    ChatId,
    media::{Attachment, Kind},
};
use crate::services::tg::{TgCommand, media::Download};
use gtk::{glib, prelude::*};
use tokio::sync::mpsc::UnboundedSender;
pub(super) mod audio;
pub(super) mod viewer;
mod zoom;
use std::rc::Rc;

#[derive(Clone)]
struct Request {
    player: Rc<audio::Player>,
    tx: UnboundedSender<TgCommand>,
    peer_id: ChatId,
    id: i32,
    attachment: Attachment,
}

pub fn widget(
    tx: UnboundedSender<TgCommand>,
    peer_id: ChatId,
    id: i32,
    attachment: Attachment,
    player: &Rc<audio::Player>,
    audio: Option<&crate::model::media::AudioInfo>,
    source: String,
) -> gtk::Box {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 4);
    root.set_halign(gtk::Align::Start);
    let request = Request {
        player: player.clone(),
        tx,
        peer_id,
        id,
        attachment,
    };
    let (kind, spoiler) = attachment;
    if matches!(kind, Kind::Voice | Kind::Audio) {
        root.set_halign(gtk::Align::Fill);
        root.set_hexpand(true);
        root.append(&player.row(request, source, audio));
    } else if spoiler {
        request.button(&root, "Показать спойлер");
    } else {
        request.load(&root, kind == Kind::Video);
    }
    root
}

fn clear(root: &gtk::Box) {
    while let Some(child) = root.first_child() {
        root.remove(&child);
    }
}

impl Request {
    fn download(&self, preview: bool) -> async_channel::Receiver<Download> {
        let (reply, rx) = async_channel::bounded(2);
        let _ = self.tx.send(TgCommand::FetchMedia {
            peer_id: self.peer_id,
            id: self.id,
            attachment: self.attachment,
            preview,
            reply,
        });
        rx
    }

    fn open(&self, source: &gtk::Box) {
        if matches!(self.attachment.0, Kind::Photo | Kind::Video) {
            viewer::show(source, self.clone(), None);
        } else {
            self.load(source, false);
        }
    }

    fn button(&self, root: &gtk::Box, label: &str) {
        let button = gtk::Button::with_label(label);
        let request = self.clone();
        let weak = root.downgrade();
        button.connect_clicked(move |_| {
            if let Some(root) = weak.upgrade() {
                request.open(&root);
            }
        });
        root.append(&button);
    }

    fn load(&self, root: &gtk::Box, video_preview: bool) {
        clear(root);
        let kind = self.attachment.0;
        let sticker = matches!(
            kind,
            Kind::Sticker | Kind::AnimatedSticker | Kind::VideoSticker
        );
        let (w, h) = if sticker { (152, 152) } else { (264, 190) };
        let spinner = adw::Spinner::new();
        spinner.set_size_request(28, 28);
        spinner.set_valign(gtk::Align::Center);
        spinner.set_halign(gtk::Align::Center);
        let frame = gtk::Overlay::new();
        frame.set_size_request(w, h);
        frame.add_overlay(&spinner);
        root.append(&frame);
        let rx =
            self.download(video_preview || matches!(kind, Kind::AnimatedSticker | Kind::Photo));
        let request = self.clone();
        let weak = root.downgrade();
        let future = glib::spawn_future_local(async move {
            let mut thumbnail = false;
            let data = loop {
                match rx.recv().await {
                    Ok(Download::Thumbnail(bytes)) => {
                        thumbnail = true;
                        break Some(glib::Bytes::from_owned(bytes));
                    }
                    Ok(Download::Complete(bytes)) => break Some(glib::Bytes::from_owned(bytes)),
                    Ok(Download::Progress(_)) => continue,
                    _ => break None,
                }
            };
            let Some(root) = weak.upgrade() else { return };
            frame.remove_overlay(&spinner);
            if kind == Kind::VideoSticker {
                if let Some(bytes) = data {
                    let input = gtk::gio::MemoryInputStream::from_bytes(&bytes);
                    let stream = gtk::MediaFile::for_input_stream(&input);
                    stream.set_loop(sticker);
                    stream.set_muted(sticker);
                    let player = gtk::Video::for_media_stream(Some(&stream));
                    player.connect_map(glib::clone!(
                        #[weak]
                        stream,
                        move |_| stream.play()
                    ));
                    player.connect_unmap(glib::clone!(
                        #[weak]
                        stream,
                        move |_| stream.pause()
                    ));
                    frame.add_overlay(&player);
                    stream.connect_error_notify(move |s| {
                        if s.error().is_some()
                            && let Some(root) = weak.upgrade()
                        {
                            clear(&root);
                            request.button(&root, "Ошибка воспроизведения · Повторить");
                        }
                    });
                    stream.play();
                    return;
                }
            } else {
                let texture = match data {
                    Some(bytes) => decode(bytes).await,
                    None => None,
                };
                if video_preview || kind == Kind::Photo && texture.is_some() {
                    let picture = gtk::Picture::builder().can_target(false).build();
                    picture.set_paintable(texture.as_ref());
                    let overlay = gtk::Overlay::new();
                    overlay.set_child(Some(&picture));
                    if video_preview {
                        let play = gtk::Image::builder()
                            .icon_name("media-playback-start-symbolic")
                            .pixel_size(40)
                            .halign(gtk::Align::Center)
                            .valign(gtk::Align::Center)
                            .css_classes(["video-play"])
                            .can_target(false)
                            .build();
                        overlay.add_overlay(&play);
                    }
                    let name = if video_preview {
                        "Смотреть видео"
                    } else {
                        "Открыть фото"
                    };
                    let button = gtk::Button::builder()
                        .child(&overlay)
                        .css_classes(["flat"])
                        .tooltip_text(name)
                        .build();
                    button.update_property(&[gtk::accessible::Property::Label(name)]);
                    let photo = texture.map(|t| viewer::Preview::new(t, thumbnail));
                    button
                        .connect_clicked(move |b| viewer::show(b, request.clone(), photo.clone()));
                    frame.add_overlay(&button);
                    return;
                }
                if let Some(texture) = texture {
                    let picture = gtk::Picture::for_paintable(&texture);
                    picture.set_alternative_text(Some(kind.label()));
                    frame.add_overlay(&picture);
                    return;
                }
            }
            clear(&root);
            request.button(
                &root,
                &format!("{} · Не удалось загрузить · Повторить", kind.label()),
            );
        });
        root.connect_destroy(move |_| future.abort());
    }
}

// Telegram serves static stickers and some document thumbnails as WebP.
#[link(name = "webp")]
unsafe extern "C" {
    fn WebPGetInfo(data: *const u8, len: usize, width: *mut i32, height: *mut i32) -> i32;
    fn WebPDecodeRGBAInto(
        data: *const u8,
        len: usize,
        output: *mut u8,
        size: usize,
        stride: i32,
    ) -> *mut u8;
}

async fn decode(bytes: glib::Bytes) -> Option<gtk::gdk::Texture> {
    gtk::gio::spawn_blocking(move || texture_from_bytes(bytes))
        .await
        .ok()
        .flatten()
}

fn texture_from_bytes(bytes: glib::Bytes) -> Option<gtk::gdk::Texture> {
    use gtk::gdk::{MemoryFormat, MemoryTexture, Texture};
    if !bytes.starts_with(b"RIFF") || bytes.get(8..12) != Some(b"WEBP") {
        return Texture::from_bytes(&bytes).ok();
    }
    let (mut w, mut h) = (0, 0);
    // SAFETY: the input slice and both writable integers live through the call.
    if unsafe { WebPGetInfo(bytes[..].as_ptr(), bytes.len(), &mut w, &mut h) } == 0
        || !(1..=4096).contains(&w)
        || !(1..=4096).contains(&h)
    {
        return None;
    }
    let stride = 4 * w;
    let mut pixels = vec![0u8; (stride * h) as usize];
    // SAFETY: the bounded RGBA buffer covers all rows and no pointer is retained.
    let result = unsafe {
        WebPDecodeRGBAInto(
            bytes[..].as_ptr(),
            bytes.len(),
            pixels.as_mut_ptr(),
            pixels.len(),
            stride,
        )
    };
    if result.is_null() {
        return None;
    }
    Some(
        MemoryTexture::new(
            w,
            h,
            MemoryFormat::R8g8b8a8,
            &glib::Bytes::from_owned(pixels),
            stride as usize,
        )
        .upcast(),
    )
}

#[test]
fn webp_sticker_decodes_and_rejects_truncated_input() {
    // A single green pixel encoded with WebPEncodeLosslessRGBA.
    const WEBP: &[u8] = &[
        82, 73, 70, 70, 28, 0, 0, 0, 87, 69, 66, 80, 86, 80, 56, 76, 15, 0, 0, 0, 47, 0, 0, 0, 0,
        7, 208, 255, 136, 254, 7, 34, 162, 255, 1, 0,
    ];
    let texture = texture_from_bytes(glib::Bytes::from_static(WEBP)).unwrap();
    assert_eq!((texture.width(), texture.height()), (1, 1));
    assert!(texture_from_bytes(glib::Bytes::from_static(&WEBP[..22])).is_none());
}
