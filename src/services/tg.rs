//! Session lifecycle and MTProto command dispatch.
mod auth;
mod dialogs;
mod downloads;
mod errors;
mod helpers;
mod history;
pub(crate) mod media;
mod messages;
mod outgoing;
mod profiles;
mod protocol;
mod readers;
mod updates;

use crate::model::{
    ChatId, UserId,
    message_text::{bounded, name as display_name},
    time::{format_unix_hhmm, now_hhmm},
};
use messages::CachedChat;
use profiles::build_profile_info;
use updates::*;

redacted_debug!(Credentials);

/// Application identity supplied by the environment for this worker only.
pub(crate) struct Credentials {
    pub(crate) api_id: i32,
    pub(crate) api_hash: String,
}

use crate::model::{
    ChatFolderInfo, CommonChatInfo, DialogInfo, ForwardAuthor, GroupMemberInfo, MessageInfo,
    MessagePage, MessageStatus, ProfileInfo, ProfileKind, ReaderInfo, revise,
};
pub(crate) use history::History;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use grammers_client::client::{LoginToken, PasswordToken};
use grammers_client::message::InputMessage;
use grammers_client::peer::Peer;
use grammers_client::tl;
use grammers_client::update::Update;
use grammers_client::{Client, SignInError};
use grammers_session::storages::SqliteSession;
use grammers_session::updates::UpdatesLike;
use grammers_session::{
    Session,
    types::{PeerId, PeerRef},
};
use tokio::sync::Mutex;
use tokio::sync::mpsc::{Receiver, UnboundedReceiver};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use helpers::{
    build_client, can_send_to_peer, delete_messages, fetch_dialog_filters, fetch_messages_batch,
    forward_messages, is_muted_until, normalize_proxy, peer_photo_info, search_chat_messages,
    spawn_avatar_downloads,
};

const CACHE_TTL: Duration = Duration::from_secs(20);
const PAGE_SIZE: usize = 30;
const MAX_DIALOGS: usize = 300;
const MAX_INITIAL_AVATAR_FETCH: usize = 60;

pub(crate) use protocol::{TgCommand, TgEvent};
type ReadOutbox = Arc<Mutex<HashMap<ChatId, (i32, Vec<ReaderInfo>)>>>;
type PeerEntry = (PeerRef, bool, bool);

/// Run MTProto until shutdown, then persist or erase the active session.
pub(crate) async fn run_telegram_worker(
    credentials: Credentials,
    legacy: PathBuf,
    avatars: PathBuf,
    proxy: Result<Option<String>, crate::model::ProxyError>,
    commands: UnboundedReceiver<TgCommand>,
    events: async_channel::Sender<TgEvent>,
    mut stop: tokio::sync::oneshot::Receiver<()>,
) {
    use crate::services::privacy;
    let Ok(mut db) = privacy::session::Database::start(legacy).await else {
        let _ = events
            .send(TgEvent::Error(
                "Не удалось открыть защищённую сессию. Проверьте хранилище и XDG_RUNTIME_DIR."
                    .into(),
            ))
            .await;
        return;
    };
    let worker = network_loop(
        credentials,
        db.path.clone(),
        avatars,
        proxy,
        commands,
        events.clone(),
    );
    tokio::pin!(worker);
    let mut tick = tokio::time::interval(Duration::from_secs(3));
    let mut failed = false;
    let mut prune = tokio::time::interval(Duration::from_secs(3600));
    loop {
        tokio::select! {
            _ = &mut stop => break,
            _ = &mut worker => break,
            _ = prune.tick() => { let _ = privacy::prune(false); }
            _ = tick.tick() => {
                let error = db.path.is_file() && db.save().await.is_err();
                if error && !failed {
                    let _ = events.send(TgEvent::Error("Ошибка сохранения защищённой сессии".into())).await;
                }
                failed = error;
            }
        }
    }
    if privacy::LOGGED_OUT.load(std::sync::atomic::Ordering::Relaxed) {
        let erased = db.erase();
        let cleared = privacy::prune(true);
        if erased.is_err() || cleared.is_err() {
            let _ = events
                .send(TgEvent::Error(
                    "Сеанс завершён, но не удалось удалить все локальные файлы".into(),
                ))
                .await;
        } else {
            let _ = events.send(TgEvent::LoggedOut).await;
        }
    } else if db.path.is_file() && db.save().await.is_err() {
        gtk::glib::g_debug!("Gnomegram", "Ошибка сохранения защищённой сессии");
    }
}

async fn network_loop(
    credentials: Credentials,
    session_path: PathBuf,
    avatar_cache_dir: PathBuf,
    initial_proxy: Result<Option<String>, crate::model::ProxyError>,
    mut cmd_rx: UnboundedReceiver<TgCommand>,
    ev_tx: async_channel::Sender<TgEvent>,
) {
    let session = match SqliteSession::open(&session_path).await {
        Ok(s) => Arc::new(s),
        Err(_) => {
            let _ = ev_tx.send(TgEvent::Error("Ошибка БД сессии".into())).await;
            return;
        }
    };

    let history_root = avatar_cache_dir.with_file_name(crate::services::privacy::HISTORY_DIR);
    let mut history = session
        .peer(PeerId::self_user())
        .await
        .ok()
        .flatten()
        .and_then(|me| ChatId::from_peer(me.id()))
        .and_then(ChatId::user)
        .map(|id| History::new(&history_root, id));
    if let Some(cache) = &history {
        if let Some(folders) = cache.folders() {
            let _ = ev_tx.send(TgEvent::FoldersLoaded(folders)).await;
        }
        let dialogs = cache.dialogs().unwrap_or_default();
        let _ = ev_tx
            .send(TgEvent::CachedDialogs(cache.clone(), dialogs))
            .await;
    }

    // Keep disk writes ordered without blocking GTK or the network loop.
    let ui_tx = ev_tx;
    let (ev_tx, events) = async_channel::bounded(128);
    tokio::task::spawn_blocking(move || {
        let mut pending_folders = None;
        while let Ok(event) = events.recv_blocking() {
            if history.is_none()
                && let TgEvent::FoldersLoaded(folders) = &event
            {
                pending_folders = Some(TgEvent::FoldersLoaded(folders.clone()));
            }
            if let TgEvent::MyProfileLoaded(profile) = &event {
                history = profile
                    .peer_id
                    .user()
                    .map(|id| History::new(&history_root, id));
            }
            if let Some(cache) = &history {
                if let Some(folders) = pending_folders.take()
                    && cache.record(&folders).is_err()
                {
                    gtk::glib::g_debug!("Gnomegram", "Ошибка записи кеша папок");
                }
                if cache.record(&event).is_err() {
                    gtk::glib::g_debug!("Gnomegram", "Ошибка записи кеша");
                }
            }
            if matches!(event, TgEvent::NeedPhone) {
                pending_folders = None;
                history = None;
            }
            if ui_tx.send_blocking(event).is_err() {
                break;
            }
        }
    });

    // A missing keyring item is not permission to connect directly.
    let initial_proxy = match initial_proxy {
        Ok(value) => value,
        Err(_) => {
            let _ = ev_tx.send(TgEvent::ConnectionFailed { proxy: true }).await;
            loop {
                match cmd_rx.recv().await {
                    Some(TgCommand::SetProxy { proxy_url }) => break proxy_url,
                    None => return,
                    _ => continue,
                }
            }
        }
    };
    let using_proxy = initial_proxy.is_some();
    let (client, runner_task, updates_rx) =
        build_client(&session, credentials.api_id, normalize_proxy(initial_proxy));
    let mut worker = Worker {
        client,
        session,
        credentials,
        runner_task,
        updates_rx,
        updates_task: None,
        login_token: None,
        password_token: None,
        ev_tx,
        avatar_cache_dir,
        my_peer: None,
        my_id: None,
        // Each profile request lives until its dialog or sidebar closes.
        profile_requests: Default::default(),
        search_task: None,
        active_load_task: None,
        older_load_task: None,
        slots: Arc::new(tokio::sync::Semaphore::new(3)),
        playback_slots: Arc::new(tokio::sync::Semaphore::new(2)),
        peers: Default::default(),
        known_peers: Default::default(),
        read_outbox_map: Default::default(),
        messages_cache: Default::default(),
        in_flight_avatars: Default::default(),
    };
    worker.check_authorization(using_proxy, 8).await;
    while let Some(cmd) = cmd_rx.recv().await {
        match cmd {
            TgCommand::Logout => {
                if matches!(
                    timeout(Duration::from_secs(15), worker.client.sign_out()).await,
                    Ok(Ok(_))
                ) {
                    crate::services::privacy::LOGGED_OUT
                        .store(true, std::sync::atomic::Ordering::Relaxed);
                    worker.client.disconnect();
                    return;
                }
                let _ = worker
                    .ev_tx
                    .send(TgEvent::Error(
                        "Telegram не подтвердил выход. Проверьте подключение.".into(),
                    ))
                    .await;
            }
            TgCommand::SetProxy { proxy_url } => worker.reconnect(proxy_url).await,
            TgCommand::RequestCode { phone } => worker.request_code(phone).await,
            TgCommand::SubmitCode { code } => worker.submit_code(code).await,
            TgCommand::SubmitPassword { password } => worker.submit_password(password).await,
            TgCommand::FetchMedia {
                peer_id,
                id,
                attachment,
                preview,
                reply,
            } => {
                worker
                    .fetch_media(peer_id, id, attachment, preview, reply)
                    .await
            }
            TgCommand::LoadDialogs => worker.load_dialogs().await,
            TgCommand::LoadProfile {
                peer_id,
                in_sidebar,
            } => worker.load_profile(peer_id, in_sidebar).await,
            TgCommand::ToggleMute { peer_id, mute } => worker.toggle_mute(peer_id, mute).await,
            TgCommand::LoadCommonChats { peer_id } => worker.load_common_chats(peer_id).await,
            TgCommand::MarkAsRead { peer_id } => worker.mark_as_read(peer_id).await,
            TgCommand::SearchChatMessages { peer_id, query } => {
                worker.search_chat_messages(peer_id, query).await
            }
            TgCommand::LoadReaders {
                peer_id,
                msg_id,
                show,
            } => worker.load_readers(peer_id, msg_id, show).await,
            TgCommand::LoadMessages {
                target,
                peer_id,
                force,
                unread_count,
                read_inbox_max_id,
                start_from_unread,
            } => {
                worker
                    .load_messages(
                        target,
                        peer_id,
                        force,
                        unread_count,
                        read_inbox_max_id,
                        start_from_unread,
                    )
                    .await
            }
            TgCommand::LoadOlderMessages { peer_id, offset_id } => {
                worker.load_older_messages(peer_id, offset_id).await
            }
            TgCommand::SendMessage {
                peer_id,
                local_id,
                text,
                reply_to_id,
            } => {
                worker
                    .send_message(peer_id, local_id, text, reply_to_id)
                    .await
            }
            TgCommand::DeleteMessages { peer_id, msg_ids } => {
                worker.delete_messages(peer_id, msg_ids).await
            }
            TgCommand::ForwardMessages {
                from_peer_id,
                to_peer_id,
                msg_ids,
            } => {
                worker
                    .forward_messages(from_peer_id, to_peer_id, msg_ids)
                    .await
            }
        }
    }
}

struct Worker {
    credentials: Credentials,
    session: Arc<SqliteSession>,
    runner_task: JoinHandle<()>,
    updates_task: Option<JoinHandle<()>>,
    updates_rx: Option<Receiver<UpdatesLike>>,
    login_token: Option<LoginToken>,
    password_token: Option<PasswordToken>,
    client: Client,
    ev_tx: async_channel::Sender<TgEvent>,
    avatar_cache_dir: PathBuf,
    my_peer: Option<Peer>,
    my_id: Option<ChatId>,
    profile_requests: [std::sync::Weak<ChatId>; 2],
    search_task: Option<JoinHandle<()>>,
    active_load_task: Option<JoinHandle<()>>,
    older_load_task: Option<JoinHandle<()>>,
    slots: Arc<tokio::sync::Semaphore>,
    playback_slots: Arc<tokio::sync::Semaphore>,
    peers: Arc<Mutex<HashMap<ChatId, PeerEntry>>>,
    known_peers: Arc<Mutex<HashMap<ChatId, Peer>>>,
    read_outbox_map: ReadOutbox,
    messages_cache: Arc<Mutex<HashMap<ChatId, CachedChat>>>,
    in_flight_avatars: Arc<Mutex<HashSet<ChatId>>>,
}
