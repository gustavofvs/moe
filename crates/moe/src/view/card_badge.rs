//! The card state a worker or reviewer session row shows in the sidebar.

/// What a row's badge says; the labels and colours are the board's (lane) ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Badge {
    Building,
    Validating,
    Review,
    Ready,
    NeedsYou,
    Integrating,
    /// Back in building after failed gates, a failed integration or a review.
    Failed,
}

/// Card + session state → badge. `reviewing`: a reviewer session is open on the card.
/// shortcut: "back to building" is spotted by Moe's own note prefixes; a reviewer's
/// free-text rejection is not, upgrade when the card records why it went back.
pub(super) fn badge_kind(role: &str, lane: &str, note: Option<&str>, integrating: bool, reviewing: bool) -> Option<Badge> {
    if role == "reviewer" {
        return Some(Badge::Review);
    }
    if role != "worker" {
        return None;
    }
    Some(match lane {
        "building" if note.is_some_and(|n| n.starts_with("gates failed") || n.starts_with("integration failed")) => Badge::Failed,
        "building" => Badge::Building,
        "validating" if reviewing => Badge::Review,
        "validating" => Badge::Validating,
        "needs_you" => Badge::NeedsYou,
        "ready" if integrating => Badge::Integrating,
        "ready" => Badge::Ready,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_follows_the_lane() {
        let k = |lane, note, integ, rev| badge_kind("worker", lane, note, integ, rev);
        assert_eq!(k("building", None, false, false), Some(Badge::Building));
        assert_eq!(k("building", Some("gates failed:\nx"), false, false), Some(Badge::Failed));
        assert_eq!(k("building", Some("integration failed: x"), false, false), Some(Badge::Failed));
        assert_eq!(k("building", Some("started"), false, false), Some(Badge::Building));
        assert_eq!(k("validating", None, false, false), Some(Badge::Validating));
        assert_eq!(k("validating", None, false, true), Some(Badge::Review));
        assert_eq!(k("needs_you", None, false, false), Some(Badge::NeedsYou));
        assert_eq!(k("ready", None, false, false), Some(Badge::Ready));
        assert_eq!(k("ready", None, true, false), Some(Badge::Integrating));
        assert_eq!(k("done", None, false, false), None);
        assert_eq!(k("inbox", None, false, false), None);
    }

    #[test]
    fn reviewer_is_always_review_and_chats_have_none() {
        assert_eq!(badge_kind("reviewer", "done", None, false, false), Some(Badge::Review));
        assert_eq!(badge_kind("chat", "building", None, false, false), None);
    }
}
