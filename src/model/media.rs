redacted_debug!(AudioInfo);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

#[derive(Clone)]
pub struct AudioInfo {
    pub title: Option<String>,
    pub duration: i32,
    pub waveform: Vec<u8>,
}
