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

/// Did the card's latest move send it back to building from validating or ready (failed
/// gates, a review, a failed integration)? The move log is the signal; the note prefixes
/// Moe writes are only the fallback for a card with no move logged.
pub(crate) fn sent_back(events: &[moe_db::CardEvent], note: Option<&str>) -> bool {
    match events.iter().rev().find(|e| e.kind == "move") {
        Some(e) => e.text.starts_with("validating → building") || e.text.starts_with("ready → building"),
        None => note.is_some_and(|n| n.starts_with("gates failed") || n.starts_with("integration failed")),
    }
}

/// Card + session state → badge. `sent_back`: see [`sent_back`]; `reviewing`: a reviewer
/// session is open on the card.
pub(super) fn badge_kind(role: &str, lane: &str, sent_back: bool, integrating: bool, reviewing: bool) -> Option<Badge> {
    if role == "reviewer" {
        return Some(Badge::Review);
    }
    if role != "worker" {
        return None;
    }
    Some(match lane {
        "building" if sent_back => Badge::Failed,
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

    fn ev(kind: &str, text: &str) -> moe_db::CardEvent {
        moe_db::CardEvent { id: 0, card_id: 1, at: 0, kind: kind.into(), text: text.into() }
    }

    #[test]
    fn worker_follows_the_lane() {
        let k = |lane, sb, integ, rev| badge_kind("worker", lane, sb, integ, rev);
        assert_eq!(k("building", false, false, false), Some(Badge::Building));
        assert_eq!(k("building", true, false, false), Some(Badge::Failed));
        assert_eq!(k("validating", false, false, false), Some(Badge::Validating));
        assert_eq!(k("validating", false, false, true), Some(Badge::Review));
        assert_eq!(k("needs_you", false, false, false), Some(Badge::NeedsYou));
        assert_eq!(k("ready", false, false, false), Some(Badge::Ready));
        assert_eq!(k("ready", false, true, false), Some(Badge::Integrating));
        assert_eq!(k("done", false, false, false), None);
        assert_eq!(k("inbox", false, false, false), None);
    }

    #[test]
    fn reviewer_is_always_review_and_chats_have_none() {
        assert_eq!(badge_kind("reviewer", "done", false, false, false), Some(Badge::Review));
        assert_eq!(badge_kind("chat", "building", false, false, false), None);
    }

    #[test]
    fn sent_back_reads_the_last_move() {
        let back = [ev("move", "building → validating"), ev("gate", "FAIL x"), ev("move", "validating → building: gates failed")];
        assert!(sent_back(&back, None));
        assert!(sent_back(&[ev("move", "ready → building: integration failed")], None));
        // A reviewer's free-text rejection counts too: the log has the move, not the words.
        assert!(sent_back(&[ev("move", "validating → building: tests miss a case")], None));
        let again = [ev("move", "validating → building: x"), ev("move", "needs_you → building")];
        assert!(!sent_back(&again, Some("gates failed: old")));
        assert!(!sent_back(&[ev("lease", "leased")], None));
        // No move logged: fall back to the note text.
        assert!(sent_back(&[], Some("gates failed:\nx")));
        assert!(!sent_back(&[], Some("started")));
    }
}
