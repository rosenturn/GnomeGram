//! The v2 wire format is owned by the cache, not the domain types.
use crate::model::{
    ChatFolderInfo, ChatId, DialogInfo, ForwardAuthor, MessageInfo, MessageStatus,
    media::{Attachment, AudioInfo, Kind},
};
use gtk::glib::{
    Variant, VariantTy, VariantType,
    variant::{FromVariant, StaticVariantType, ToVariant},
};
use std::{borrow::Cow, path::PathBuf, sync::OnceLock};

impl StaticVariantType for ChatId {
    fn static_variant_type() -> Cow<'static, VariantTy> {
        i64::static_variant_type()
    }
}
impl ToVariant for ChatId {
    fn to_variant(&self) -> Variant {
        self.encoded().to_variant()
    }
}
impl FromVariant for ChatId {
    fn from_variant(v: &Variant) -> Option<Self> {
        Self::parse(v.get()?)
    }
}

// Keep the field order and serializer together. Readers reject invalid IDs.
macro_rules! record {
    ($name:ident { $($field:ident: $ty:ty),+ $(,)? } $(, $skip:ident = $default:expr)*) => {
        impl StaticVariantType for $name {
            fn static_variant_type() -> Cow<'static, VariantTy> {
                static TYPE:OnceLock<VariantType> = OnceLock::new();
                Cow::Borrowed(TYPE.get_or_init(||VariantType::new_tuple([$(<$ty>::static_variant_type()),+])))
            }
        }
        impl ToVariant for $name {
            fn to_variant(&self) -> Variant {
                Variant::tuple_from_iter([$(self.$field.to_variant()),+])
            }
        }
        impl FromVariant for $name {
            fn from_variant(v:&Variant) -> Option<Self> {
                if !v.is::<Self>() { return None; }
                let mut fields=v.iter();
                Some(Self { $($field:fields.next()?.get::<$ty>()?,)+ $($skip:$default,)* })
            }
        }
    };
}
macro_rules! tags {
    ($name:ident, $($tag:ident),+) => {
        impl StaticVariantType for $name {
            fn static_variant_type()->Cow<'static,VariantTy>{String::static_variant_type()}
        }
        impl ToVariant for $name {
            fn to_variant(&self)->Variant{match self {$(Self::$tag=>stringify!($tag).to_variant()),+}}
        }
        impl FromVariant for $name {
            fn from_variant(v:&Variant)->Option<Self>{
                match v.str()? {$(stringify!($tag)=>Some(Self::$tag),)+_=>None}
            }
        }
    }
}
tags!(MessageStatus, None, Sending, Sent, Read, Failed);
tags!(
    Kind,
    Photo,
    Video,
    Audio,
    Voice,
    Sticker,
    VideoSticker,
    AnimatedSticker
);
record!(DialogInfo {
    peer_id: ChatId,
    title: String,
    last_message: String,
    last_message_time: String,
    unread_count: i32,
    read_inbox_max_id: i32,
    read_outbox_max_id: i32,
    is_saved_messages: bool,
    is_user: bool,
    is_contact: bool,
    is_bot: bool,
    is_group: bool,
    is_channel: bool,
    can_send: bool,
    is_muted: bool,
    is_archived: bool,
    avatar_path: Option<PathBuf>,
});
record!(ChatFolderInfo {
    id: i32,
    title: String,
    icon_name: String,
    is_all: bool,
    contacts: bool,
    non_contacts: bool,
    groups: bool,
    broadcasts: bool,
    bots: bool,
    exclude_muted: bool,
    exclude_read: bool,
    exclude_archived: bool,
    include_peer_ids: Vec<ChatId>,
    exclude_peer_ids: Vec<ChatId>,
});
record!(ForwardAuthor {
    id: Option<ChatId>,
    name: String,
    avatar: Option<PathBuf>,
});
record!(AudioInfo {
    title: Option<String>,
    duration: i32,
    waveform: Vec<u8>,
});
// Expiring messages are filtered before saving. Readers and reply text stay in memory.
record!(MessageInfo {
    audio: Option<AudioInfo>,
    attachment: Option<Attachment>,
    id: i32,
    sender_id: Option<ChatId>,
    sender: String,
    text: String,
    timestamp: String,
    timestamp_secs: i64,
    outgoing: bool,
    status: MessageStatus,
    reply_to_id: Option<i32>,
    source: Option<(ChatId, i32)>,
    album_id: Option<i64>,
    forwarded: Option<ForwardAuthor>,
    sender_avatar_path: Option<PathBuf>,
}, readers = Vec::new(), reply_preview = None, expires_at = None);
