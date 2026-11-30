//! Playlist listings and contents: the reads behind the Playlists tab and the Playlist page.
//!
//! Read-only by design. The app lists the signed-in profile's VIDEO playlists, reads one
//! playlist's header and its items, and plays one through a PlayQueue
//! ([`Client::create_playlist_queue`], in `timeline.rs`). It never creates, edits, reorders or
//! deletes a playlist: those are account writes this client does not make.
//!
//! The shapes are the bundled spec's (`docs/plex-openapi.json`: `GET /playlists`,
//! `GET /playlists/{playlistId}`, `GET /playlists/{playlistId}/items`). They have not yet been
//! recorded against a live server in `docs/pms-api.md`; until they are, the reads accept only what
//! the existing `Metadata` DTO already parses and add no field of their own.

use super::collections::CollectionOutcome;
use super::models::Metadata;
use super::paging::{paged_path, PageReq};
use super::ServerId;

/// A playlist read keeps the same three server answers a collection read does (refused, gone,
/// anything else retryable), so it is the same type: the Playlist page presents them exactly as
/// the Collection page does.
pub type PlaylistOutcome = CollectionOutcome;

/// One playlist, as a card or a link names it. `rk` is the playlist's ratingKey (its `playlistId`
/// on the wire) and is the identity, together with the server; `title` is what the page shows
/// until the playlist's own header lands and is never identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaylistRef {
    pub sid: ServerId,
    pub rk: String,
    pub title: String,
}

impl PlaylistRef {
    pub fn new(sid: ServerId, rk: &str, title: &str) -> Self {
        Self { sid, rk: rk.to_owned(), title: title.to_owned() }
    }

    /// THE playlist identity rule: the same server and the same non-empty ratingKey. Titles are
    /// not compared (two playlists may share one, and a renamed playlist is still itself).
    pub fn same_playlist(&self, other: &Self) -> bool {
        self.sid == other.sid && !self.rk.is_empty() && self.rk == other.rk
    }

    /// The `{rk}` from a listing row, or `None` for a row that is not a playlist or has no key:
    /// such a row must not become a card that opens nothing.
    pub fn of_row(sid: ServerId, row: &Metadata) -> Option<Self> {
        (row.kind == "playlist" && !row.rating_key.is_empty())
            .then(|| Self::new(sid, &row.rating_key, &row.title))
    }
}

/// The poster path of a playlist: its server-drawn composite of the first items' art.
///
/// Playlist rows carry the composite as `composite` (`/playlists/{id}/composite/{updatedAt}`),
/// which the shared `Metadata` DTO does not parse; the path is rebuilt from the two fields it is
/// made of instead of widening that DTO for every row of every listing. An `updatedAt` of zero
/// still names the composite, just without the cache-busting suffix.
pub fn composite_path(row: &Metadata) -> String {
    if !row.thumb.is_empty() {
        return row.thumb.clone();
    }
    if row.updated_at > 0 {
        format!("/playlists/{}/composite/{}", row.rating_key, row.updated_at)
    } else {
        format!("/playlists/{}/composite", row.rating_key)
    }
}

/// `GET /playlists`, VIDEO playlists only, one window. Audio and photo playlists are filtered by
/// the server (`playlistType=video`): the app plays neither.
pub fn playlists_path(start: i64, size: i64) -> String {
    paged_path("/playlists?playlistType=video", PageReq::window(start, size))
}

/// `GET /playlists/{rk}`: one playlist's own row (title, item count, total duration).
pub fn playlist_path(rk: &str) -> String {
    format!("/playlists/{rk}")
}

/// `GET /playlists/{rk}/items`, one window, in playlist order.
pub fn playlist_items_path(rk: &str, start: i64, size: i64) -> String {
    paged_path(&format!("/playlists/{rk}/items"), PageReq::window(start, size))
}

impl super::client::Client {
    /// The signed-in profile's video playlists on this server, one window.
    pub fn playlists(&self, start: i64, size: i64) -> PlaylistOutcome {
        self.collection_get(&playlists_path(start, size))
    }

    /// One playlist's header row.
    pub fn playlist(&self, rk: &str) -> PlaylistOutcome {
        self.collection_get(&playlist_path(rk))
    }

    /// One window of a playlist's items, in playlist order.
    pub fn playlist_items(&self, rk: &str, start: i64, size: i64) -> PlaylistOutcome {
        self.collection_get(&playlist_items_path(rk, start, size))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::models::{Envelope, MediaContainer};

    fn page(json: &[u8]) -> MediaContainer {
        serde_json::from_slice::<Envelope>(json).expect("playlist fixture").media_container
    }

    #[test]
    fn the_listing_asks_for_video_playlists_in_one_window() {
        assert_eq!(
            playlists_path(0, 60),
            "/playlists?playlistType=video&X-Plex-Container-Start=0&X-Plex-Container-Size=60"
        );
        assert_eq!(
            playlists_path(-5, 10),
            "/playlists?playlistType=video&X-Plex-Container-Start=0&X-Plex-Container-Size=10",
            "a negative offset is sent as zero, never wrapped"
        );
    }

    #[test]
    fn a_playlists_header_and_items_are_addressed_by_its_rating_key() {
        assert_eq!(playlist_path("8812"), "/playlists/8812");
        assert_eq!(
            playlist_items_path("8812", 120, 60),
            "/playlists/8812/items?X-Plex-Container-Start=120&X-Plex-Container-Size=60"
        );
    }

    /// A redacted listing in the spec's shape: two video playlists (one smart) and a row of
    /// another type that must not become a card.
    #[test]
    fn listing_rows_become_playlist_refs_only_when_they_are_playlists_with_a_key() {
        let mc = page(br#"{"MediaContainer":{"size":3,"totalSize":3,"Metadata":[
            {"ratingKey":"8812","key":"/playlists/8812/items","type":"playlist","title":"Road trip",
             "playlistType":"video","smart":"0","leafCount":"14","duration":"91234000","updatedAt":1764500000},
            {"ratingKey":"8813","key":"/playlists/8813/items","type":"playlist","title":"Unwatched 4K",
             "playlistType":"video","smart":"1","leafCount":0,"duration":0},
            {"ratingKey":"9001","type":"movie","title":"Not a playlist"}
        ]}}"#);
        let sid = ServerId::UNSET;
        let refs: Vec<_> = mc.metadata.iter().filter_map(|r| PlaylistRef::of_row(sid, r)).collect();
        assert_eq!(refs.len(), 2);
        assert_eq!(refs[0], PlaylistRef::new(sid, "8812", "Road trip"));
        assert_eq!(mc.metadata[0].leaf_count, 14, "a quoted count still parses");
        assert_eq!(mc.metadata[0].duration, 91_234_000);
        assert!(mc.metadata[1].smart, "a smart playlist is marked");
        assert!(PlaylistRef::of_row(sid, &Metadata::default()).is_none(), "no key, no card");
    }

    #[test]
    fn the_poster_is_the_composite_rebuilt_from_the_row() {
        let mut row = Metadata { rating_key: "8812".into(), updated_at: 1_764_500_000, ..Default::default() };
        assert_eq!(composite_path(&row), "/playlists/8812/composite/1764500000");
        row.updated_at = 0;
        assert_eq!(composite_path(&row), "/playlists/8812/composite");
        row.thumb = "/library/metadata/1/thumb/2".into();
        assert_eq!(composite_path(&row), "/library/metadata/1/thumb/2", "a thumb the server sent wins");
    }

    #[test]
    fn playlist_identity_is_server_and_rating_key_never_title() {
        let a = PlaylistRef::new(ServerId::UNSET, "8812", "Road trip");
        assert!(a.same_playlist(&PlaylistRef::new(ServerId::UNSET, "8812", "Renamed")));
        assert!(!a.same_playlist(&PlaylistRef::new(ServerId::UNSET, "8813", "Road trip")));
        let empty = PlaylistRef::new(ServerId::UNSET, "", "x");
        assert!(!empty.same_playlist(&empty), "an empty key names nothing");
    }
}
