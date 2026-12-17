use grammers_client::tl;
use grammers_client::{Client, media::Media, message::Message};
use grammers_session::types::PeerRef;
use gtk::glib;

#[derive(Debug, Clone, Copy, PartialEq, Eq, gtk::glib::Variant)]
pub enum Kind {
    Photo,
    Video,
    Audio,
    Voice,
    Sticker,
    VideoSticker,
    AnimatedSticker,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Photo => "Фото",
            Self::Video => "Видео",
            Self::Audio => "Аудио",
            Self::Voice => "Голосовое сообщение",
            _ => "Стикер",
        }
    }
}

// The boolean indicates a Telegram spoiler.
pub type Attachment = (Kind, bool);

pub fn classify(msg: &Message) -> Option<Attachment> {
    match msg.media()? {
        Media::Photo(p) if p.ttl_seconds().is_none() => Some((Kind::Photo, p.is_spoiler())),
        Media::Sticker(s) => Some((
            match s.document.mime_type()? {
                "video/webm" => Kind::VideoSticker,
                "application/x-tgsticker" => Kind::AnimatedSticker,
                _ => Kind::Sticker,
            },
            false,
        )),
        Media::Document(d) if d.raw.ttl_seconds.is_none() => {
            let kind = match d.mime_type()?.split_once('/')?.0 {
                "image" => Kind::Photo,
                "video" => Kind::Video,
                "audio" => {
                    let voice = match d.raw.document.as_ref() {
                        Some(tl::enums::Document::Document(file)) => file.attributes.iter().any(|a| {
                            matches!(a, tl::enums::DocumentAttribute::Audio(audio) if audio.voice)
                        }),
                        _ => false,
                    };
                    if voice { Kind::Voice } else { Kind::Audio }
                }
                _ => return None,
            };
            Some((kind, d.is_spoiler()))
        }
        _ => None,
    }
}

pub fn body(msg: &Message) -> (String, Option<Attachment>) {
    let attachment = classify(msg);
    let text = if attachment.is_some() {
        msg.text()
    } else {
        crate::message_text::display_text(msg.text())
    };
    (text.to_owned(), attachment)
}

#[derive(Debug, Clone, glib::Variant)]
pub struct AudioInfo {
    pub title: Option<String>,
    pub duration: i32,
    pub waveform: Vec<u8>,
}

fn audio_info(media: &Media) -> Option<AudioInfo> {
    let Media::Document(d) = media else {
        return None;
    };
    let tl::enums::Document::Document(doc) = d.raw.document.as_ref()? else {
        return None;
    };
    let audio = doc.attributes.iter().find_map(|attr| match attr {
        tl::enums::DocumentAttribute::Audio(a) => Some(a),
        _ => None,
    })?;
    let title = if audio.voice {
        None
    } else {
        d.audio_title()
            .or_else(|| d.name())
            .map(|t| match d.performer() {
                Some(artist) => format!("{artist} — {t}"),
                None => t.to_owned(),
            })
    };
    Some(AudioInfo {
        title,
        duration: audio.duration,
        waveform: audio.waveform.clone().unwrap_or_default(),
    })
}

pub fn audio(msg: &Message, attachment: Option<Attachment>) -> Option<AudioInfo> {
    if !matches!(attachment, Some((Kind::Voice | Kind::Audio, _))) {
        return None;
    }
    audio_info(&msg.media()?)
}

#[derive(Debug)]
pub enum Download {
    Video(std::sync::Arc<crate::video::Buffer>),
    AudioInfo(AudioInfo),
    Thumbnail(Vec<u8>),
    Progress(f64),
    Complete(Vec<u8>),
    TooLarge(usize),
}

pub async fn fetch(
    client: Client,
    peer: PeerRef,
    id: i32,
    expected: Attachment,
    preview: bool,
    reply: &async_channel::Sender<Download>,
) -> Option<Download> {
    use tokio::time::{Duration, timeout};
    let msg = timeout(
        Duration::from_secs(30),
        client.get_messages_by_id(peer, &[id]),
    )
    .await
    .ok()?
    .ok()?
    .pop()??;
    if classify(&msg)? != expected {
        return None;
    }
    let media = msg.media()?;
    if expected.0 == Kind::Video && !preview {
        use crate::video::{CHUNK, Writer};
        let size = media
            .size()
            .filter(|size| *size > 0 && size.div_ceil(CHUNK) <= i32::MAX as usize)?;
        let writer = Writer::new(size);
        let mut started = false;
        while let Some(index) = writer.next().await {
            let mut part = client
                .iter_download(&media)
                .chunk_size(CHUNK as i32)
                .skip_chunks(index as i32);
            let bytes = timeout(Duration::from_secs(45), part.next())
                .await
                .ok()?
                .ok()??;
            writer.insert(index, bytes)?;
            if !started {
                reply.send(Download::Video(writer.buffer())).await.ok()?;
                started = true;
            }
        }
        return None;
    }
    if let Some(info) = audio_info(&media) {
        reply.send(Download::AudioInfo(info)).await.ok()?;
    }
    let limit = if preview && expected.0 != Kind::Photo {
        2
    } else if matches!(expected.0, Kind::Audio | Kind::Voice) {
        64
    } else {
        12
    } * 1024
        * 1024;
    let medium = match &media {
        Media::Photo(photo) if preview => photo
            .thumbs()
            .into_iter()
            .find(|t| t.photo_type() == "m" && Some(t.size()) < photo.size()),
        _ => None,
    };
    let mut download = if let Some(thumb) = medium.as_ref() {
        client.iter_download(thumb)
    } else if preview && expected.0 != Kind::Photo {
        let thumbs = match &media {
            Media::Document(d) => d.thumbs(),
            Media::Sticker(s) => s.document.thumbs(),
            Media::Photo(p) => p.thumbs(),
            _ => return None,
        };
        client.iter_download(&thumbs.into_iter().max_by_key(|t| t.size())?)
    } else {
        if media.size()? > limit {
            return Some(Download::TooLarge(limit));
        }
        client.iter_download(&media)
    };
    let mut bytes = Vec::new();
    while let Some(chunk) = download.next().await.ok()? {
        if bytes.len() + chunk.len() > limit {
            return Some(Download::TooLarge(limit));
        }
        bytes.extend(chunk);
        if !preview && let Some(size) = media.size().filter(|n| *n > 0) {
            let _ = reply.try_send(Download::Progress(
                (bytes.len() as f64 / size as f64).min(1.0),
            ));
        }
    }
    if bytes.is_empty() {
        return None;
    }
    Some(if medium.is_some() {
        Download::Thumbnail(bytes)
    } else {
        Download::Complete(bytes)
    })
}
