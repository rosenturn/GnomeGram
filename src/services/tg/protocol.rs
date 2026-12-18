use super::*;
redacted_debug!(TgEvent, TgCommand);
/// Requests from GTK. Credentials are never included in diagnostic output.
pub enum TgCommand {
    FetchMedia {
        peer_id: ChatId,
        id: i32,
        attachment: media::Attachment,
        preview: bool,
        reply: async_channel::Sender<media::Download>,
    },
    Logout,
    SetProxy {
        proxy_url: Option<String>,
    },
    RequestCode {
        phone: String,
    },
    SubmitCode {
        code: String,
    },
    SubmitPassword {
        password: String,
    },
    LoadDialogs,
    LoadReaders {
        peer_id: ChatId,
        msg_id: i32,
        show: bool,
    },
    LoadMessages {
        target: Option<i32>,
        peer_id: ChatId,
        force: bool,
        unread_count: i32,
        read_inbox_max_id: i32,
        start_from_unread: bool,
    },
    LoadOlderMessages {
        peer_id: ChatId,
        offset_id: i32,
    },
    LoadProfile {
        peer_id: Option<ChatId>,
        in_sidebar: bool,
    },
    LoadCommonChats {
        peer_id: ChatId,
    },
    ToggleMute {
        peer_id: ChatId,
        mute: bool,
    },
    MarkAsRead {
        peer_id: ChatId,
    },
    SearchChatMessages {
        peer_id: ChatId,
        query: String,
    },
    SendMessage {
        peer_id: ChatId,
        local_id: i32,
        text: String,
        reply_to_id: Option<i32>,
    },
    DeleteMessages {
        peer_id: ChatId,
        msg_ids: Vec<i32>,
    },
    ForwardMessages {
        from_peer_id: ChatId,
        to_peer_id: ChatId,
        msg_ids: Vec<i32>,
    },
}

/// Updates and localised failures delivered to GTK in cache write order.
pub enum TgEvent {
    LoggedOut,
    Edited {
        attachment: Option<media::Attachment>,
        peer_id: ChatId,
        id: i32,
        text: String,
    },
    Removed {
        channel: Option<ChatId>,
        ids: Vec<i32>,
    },
    CachedDialogs(History, Vec<DialogInfo>),
    ConnectionFailed {
        proxy: bool,
    },
    NeedPhone,
    NeedCode,
    NeedPassword {
        hint: String,
    },
    Authorized,
    MyProfileLoaded(ProfileInfo),
    ProfileLoading {
        request: Arc<ChatId>,
        name: String,
        in_sidebar: bool,
    },
    ProfileLoaded {
        request: std::sync::Weak<ChatId>,
        profile: ProfileInfo,
        in_sidebar: bool,
    },
    MuteUpdated {
        peer_id: ChatId,
        is_muted: bool,
    },
    CommonChatsLoaded {
        peer_id: ChatId,
        chats: Vec<CommonChatInfo>,
    },
    FoldersLoaded(Vec<ChatFolderInfo>),
    DialogsLoaded(Vec<DialogInfo>),
    AvatarLoaded {
        peer_id: ChatId,
        path: PathBuf,
    },
    MessagesLoaded(MessagePage),
    OlderMessagesLoaded {
        peer_id: ChatId,
        is_group: bool,
        messages: Vec<MessageInfo>,
        has_more: bool,
    },
    SearchResults {
        peer_id: ChatId,
        query: String,
        messages: Vec<MessageInfo>,
    },
    NewMessage {
        peer_id: ChatId,
        chat_title: String,
        is_group: bool,
        message: MessageInfo,
    },
    MessageSent {
        peer_id: ChatId,
        local_id: i32,
        message: MessageInfo,
    },
    MessageSendFailed {
        peer_id: ChatId,
        local_id: i32,
        error: String,
    },
    MessageReaders {
        peer_id: ChatId,
        msg_id: i32,
        show: bool,
        readers: Option<Vec<ReaderInfo>>,
    },
    OutboxRead {
        peer_id: ChatId,
        max_id: i32,
        readers: Vec<ReaderInfo>,
    },
    MessagesDeleted {
        peer_id: ChatId,
        msg_ids: Vec<i32>,
    },
    Info(String),
    Error(String),
}
