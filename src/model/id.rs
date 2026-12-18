//! Validated dialog keys retain the distinction between users, chats and channels.
use grammers_session::types::PeerId;
use std::fmt;

/// Signed Telegram dialog ID. Only concrete peers can enter the model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct ChatId(i64);

/// A user is a subset of the possible senders of a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct UserId(ChatId);

impl ChatId {
    pub(crate) fn from_peer(peer: PeerId) -> Option<Self> {
        Self::parse(peer.bot_api_dialog_id()?)
    }
    pub(crate) fn parse(encoded: i64) -> Option<Self> {
        PeerId::from_bot_api_dialog_id(encoded).map(|_| Self(encoded))
    }
    pub(crate) fn encoded(self) -> i64 {
        self.0
    }
    pub(crate) fn user(self) -> Option<UserId> {
        UserId::new(self.0)
    }
    /// Profile rows show the original MTProto number.
    pub(crate) fn bare(self) -> Option<i64> {
        PeerId::from_bot_api_dialog_id(self.0)?.bare_id()
    }
}

impl UserId {
    pub(crate) fn new(raw: i64) -> Option<Self> {
        PeerId::user(raw).map(|_| Self(ChatId(raw)))
    }
    pub(crate) fn chat(self) -> ChatId {
        self.0
    }
}

impl fmt::Display for ChatId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

#[cfg(test)]
pub(crate) fn chat(id: i64) -> ChatId {
    ChatId::parse(id).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peers_with_the_same_number_never_share_a_key() {
        let peers = [PeerId::user(8), PeerId::chat(8), PeerId::channel(8)]
            .map(|peer| ChatId::from_peer(peer.unwrap()).unwrap());
        assert_eq!(std::collections::HashSet::from(peers).len(), 3);
        for id in peers {
            assert_eq!(id.bare(), Some(8));
            assert_eq!(ChatId::parse(id.encoded()), Some(id));
        }
        assert_eq!(peers[0].user(), UserId::new(8));
        assert!(peers[1].user().is_none());
        assert!(peers[2].user().is_none());
        assert!(ChatId::from_peer(PeerId::self_user()).is_none());
        for invalid in [0, i64::MIN, i64::MAX, -1_000_000_000_000] {
            assert!(ChatId::parse(invalid).is_none());
        }
    }
}
