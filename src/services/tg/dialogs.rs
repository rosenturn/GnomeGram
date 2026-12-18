use super::*;
impl Worker {
    pub(super) async fn load_dialogs(&mut self) {
        {
            let dl_client = self.client.clone();
            let dl_tx = self.ev_tx.clone();
            tokio::spawn(async move {
                if let Some(folders) = fetch_dialog_filters(&dl_client).await {
                    let _ = dl_tx.send(TgEvent::FoldersLoaded(folders)).await;
                }
            });
        }

        let mut avatars_to_fetch = Vec::new();

        if self.my_peer.is_none()
            && let Ok(Ok(me)) = timeout(Duration::from_secs(15), self.client.get_me()).await
        {
            let me_peer = Peer::User(me);
            self.my_id = ChatId::from_peer(me_peer.id());
            if let Some(uid) = self.my_id {
                self.known_peers.lock().await.insert(uid, me_peer.clone());
                let (profile, extra_avatars) = build_profile_info(
                    uid,
                    &self.client,
                    &me_peer,
                    true,
                    false,
                    &self.avatar_cache_dir,
                )
                .await;
                avatars_to_fetch.extend(extra_avatars);
                let _ = self.ev_tx.send(TgEvent::MyProfileLoaded(profile)).await;
            }
            self.my_peer = Some(me_peer);
        }

        let mut dialogs_iter = self.client.iter_dialogs();
        let mut list = Vec::new();

        while let Ok(Ok(Some(dialog))) = timeout(Duration::from_secs(15), dialogs_iter.next()).await
        {
            let peer = dialog.peer();
            let Some(peer_id) = ChatId::from_peer(peer.id()) else {
                continue;
            };
            let Ok(Some(peer_ref)) = peer.to_ref().await else {
                continue;
            };

            self.known_peers.lock().await.insert(peer_id, peer.clone());

            let is_saved_messages = self.my_id == Some(peer_id);
            let (is_user, is_contact, is_bot, is_group, is_channel) = match peer {
                Peer::User(u) => {
                    let (contact, bot) = match &u.raw {
                        tl::enums::User::User(raw) => (raw.contact, raw.bot),
                        tl::enums::User::Empty(_) => (false, false),
                    };
                    (true, contact, bot, false, false)
                }
                Peer::Group(_) => (false, false, false, true, false),
                Peer::Community(_) => (false, false, false, true, true),
                Peer::Channel(_) => (false, false, false, false, true),
            };
            let can_send = can_send_to_peer(peer);

            let title = if is_saved_messages {
                "Избранное".to_string()
            } else {
                display_name(peer.name().unwrap_or("Без названия"))
            };
            let last_message = dialog
                .last_message
                .as_ref()
                .filter(|m| expires_at(m).is_none())
                .map(|m| {
                    if m.text().is_empty()
                        && let Some((kind, _)) = media::classify(m)
                    {
                        kind.label().to_owned()
                    } else {
                        bounded(m.text(), 16 * 1024).replace('\n', " ")
                    }
                })
                .unwrap_or_default();
            let last_message_time = dialog
                .last_message
                .as_ref()
                .map(|m| format_unix_hhmm(m.date().as_second()))
                .unwrap_or_default();

            let (unread_count, read_inbox_max_id, read_outbox_max_id, is_muted, is_archived) =
                match &dialog.raw {
                    tl::enums::Dialog::Dialog(d) => {
                        let muted = match &d.notify_settings {
                            tl::enums::PeerNotifySettings::Settings(ns) => {
                                is_muted_until(ns.mute_until)
                            }
                        };
                        (
                            d.unread_count,
                            d.read_inbox_max_id,
                            d.read_outbox_max_id,
                            muted,
                            d.folder_id == Some(1),
                        )
                    }
                    _ => (0, 0, 0, false, false),
                };

            let mut avatar_path = None;
            if !is_saved_messages && let Some((photo_id, dc_id)) = peer_photo_info(peer) {
                let path = self
                    .avatar_cache_dir
                    .join(format!("{peer_id}_{photo_id}.jpg"));
                if !path.exists() && avatars_to_fetch.len() < MAX_INITIAL_AVATAR_FETCH {
                    avatars_to_fetch.push((
                        peer_id,
                        peer_ref.into(),
                        photo_id,
                        dc_id,
                        path.clone(),
                    ));
                }
                avatar_path = Some(path);
            }

            let initial_readers = if is_user
                && !is_saved_messages
                && read_outbox_max_id > 0
                && let Some(user_id) = peer_id.user()
            {
                vec![ReaderInfo {
                    user_id,
                    name: title.clone(),
                    avatar_path: avatar_path.clone(),
                }]
            } else {
                Vec::new()
            };
            self.read_outbox_map
                .lock()
                .await
                .insert(peer_id, (read_outbox_max_id, initial_readers));

            self.peers
                .lock()
                .await
                .insert(peer_id, (peer_ref, is_group, can_send));
            list.push(DialogInfo {
                peer_id,
                title,
                last_message,
                last_message_time,
                unread_count,
                read_inbox_max_id,
                read_outbox_max_id,
                is_saved_messages,
                is_user,
                is_contact,
                is_bot,
                is_group,
                is_channel,
                can_send,
                is_muted,
                is_archived,
                avatar_path,
            });

            if list.len() >= MAX_DIALOGS {
                break;
            }
        }

        let _ = self.ev_tx.send(TgEvent::DialogsLoaded(list)).await;
        spawn_avatar_downloads(
            self.client.clone(),
            self.ev_tx.clone(),
            Arc::clone(&self.in_flight_avatars),
            avatars_to_fetch,
        );
    }
}
