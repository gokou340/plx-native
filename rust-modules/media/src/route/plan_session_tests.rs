//! Prime-decision and playback-session classification tests: clip queue rows, control-
//! snapshot expiry, and prime refusal causes.

use super::*;
#[allow(unused_imports)]
use super::test_support::*;

#[test]
fn a_clip_queue_row_does_not_arm_up_next() {
    let clip = plx_plex::plex::QueueRow {
        kind: "clip".into(),
        rk: "9".into(),
        part: "/p".into(),
        ..Default::default()
    };
    assert!(up_next_of(&clip).is_none());
    let movie = plx_plex::plex::QueueRow {
        kind: "movie".into(),
        rk: "1".into(),
        ..Default::default()
    };
    assert!(up_next_of(&movie).is_none());
}

/// **A playlist's queue offers its next row whatever video it is**, and only a playlist's: the
/// same movie and clip rows that an ordinary queue never arms (above) arm Up Next when the queue
/// was built from a playlist, and an episode arms it either way. A row with no key never does.
#[test]
fn a_playlist_queue_arms_up_next_for_movies_and_clips_but_an_ordinary_one_does_not() {
    let row = |kind: &str, rk: &str| plx_plex::plex::QueueRow { kind: kind.into(), rk: rk.into(),
        part: "/p".into(), title: "T".into(), ..Default::default() };
    for kind in ["movie", "clip"] {
        assert!(up_next_of_queue(&row(kind, "5"), false).is_none(), "{kind} in an ordinary queue");
        let next = up_next_of_queue(&row(kind, "5"), true).expect(kind);
        assert_eq!((next.rk.as_str(), next.ep_title.as_str()), ("5", "T"));
    }
    assert!(up_next_of_queue(&row("episode", "6"), false).is_some());
    assert!(up_next_of_queue(&row("episode", "6"), true).is_some());
    assert!(up_next_of_queue(&row("movie", ""), true).is_none(), "no key, nothing to start");
    assert!(up_next_of_queue(&row("track", "7"), true).is_none(), "audio is never video Up Next");
}

/// A continuation built from rows alone (an explicit queue handoff) is not a playlist's, so its
/// Up Next keeps the episode-only rule: the playlist flag is only ever carried from a session
/// whose queue was created from a playlist (`QueueContinuation::capture`).
#[test]
fn a_continuation_from_rows_alone_keeps_the_episode_only_up_next() {
    let row = |id: i64, kind: &str, rk: &str| plx_plex::plex::QueueRow { item_id: id, kind: kind.into(),
        rk: rk.into(), part: "/p".into(), ..Default::default() };
    let rows = vec![row(1, "movie", "10"), row(2, "movie", "11")];
    let resolved = crate::route::QueueContinuation::from_queue("55".into(), rows.clone(), &rows[0])
        .expect("selects its row").resolve();
    assert!(resolved.up_next.is_none());
    assert!(!resolved.playlist);
}


#[test]
fn a_route_change_wins_over_an_expired_control_snapshot() {
    assert!(matches!(
        classify_prime_decision(false, plx_plex::plex::JsonDeadlineOutcome::Deadline),
        Err(PrimeRefusal::Session),
    ));
}


#[test]
fn prime_refusals_follow_the_issued_cause_not_the_clock_at_return() {
    let response = |status, body: &[u8]| plx_plex::plex::JsonDeadlineOutcome::Response {
        reply: plx_plex::http::Reply {
            status,
            body: body.to_vec(),
            peer_pin: None,
        },
        parsed: None,
    };
    assert!(matches!(
        classify_prime_decision(true, response(500, b"nope")),
        Err(PrimeRefusal::Control),
    ));
    assert!(matches!(
        classify_prime_decision(true, response(200, b"not-json")),
        Err(PrimeRefusal::Control),
    ));
    assert!(matches!(
        classify_prime_decision(true, plx_plex::plex::JsonDeadlineOutcome::Transport),
        Err(PrimeRefusal::Control),
    ));
    assert!(matches!(
        classify_prime_decision(true, plx_plex::plex::JsonDeadlineOutcome::Deadline),
        Err(PrimeRefusal::Deadline),
    ));
    assert!(matches!(
        classify_prime_decision(false, response(500, b"nope")),
        Err(PrimeRefusal::Session),
    ));
    assert!(matches!(
        classify_prime_decision(false, plx_plex::plex::JsonDeadlineOutcome::Transport),
        Err(PrimeRefusal::Session),
    ));
}

