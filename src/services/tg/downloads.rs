use super::*;
impl Worker {
    pub(super) async fn fetch_media(
        &mut self,
        peer_id: ChatId,
        id: i32,
        attachment: media::Attachment,
        preview: bool,
        reply: async_channel::Sender<media::Download>,
    ) {
        let Some((peer, _, _)) = self.peers.lock().await.get(&peer_id).copied() else {
            return;
        };
        let client = self.client.clone();
        let slots = if preview {
            self.slots.clone()
        } else {
            self.playback_slots.clone()
        };
        tokio::spawn(async move {
            let work = async {
                let _permit = slots.acquire().await.ok()?;
                let fetch = media::fetch(client, peer, id, attachment, preview, &reply);
                if !preview && attachment.0 == media::Kind::Video {
                    // Streaming lives until the viewer closes. Each range has its own timeout.
                    fetch.await
                } else {
                    timeout(Duration::from_secs(90), fetch).await.ok().flatten()
                }
            };
            tokio::select! {
                _ = reply.closed() => {},
                data = work => if let Some(data) = data { let _ = reply.send(data).await; }
            }
        });
    }
}
