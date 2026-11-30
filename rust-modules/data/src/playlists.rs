//! The Playlists tab's data: every VIDEO playlist on every server the profile reaches, as one list
//! sorted by title.
//!
//! One physically owned state machine, one generation-stamped mailbox, one fetch at a time — the
//! collection store's shape (`crate::collection`), reduced to a listing with no paging window.
//! The step starts nothing and reads no registry: `Open` takes the servers to ask from the
//! [`ClientKeys`] it is handed, and the pump emits the next read as a
//! [`StoreJob::Playlists`](crate::stores::StoreJob::Playlists) for the application's runner to
//! start on a worker. Servers are read one after another, each to its end (or to
//! [`MAX_PER_SERVER`]), and the rows already landed are shown while the rest are still read.
//!
//! Opening a playlist is the collection page's business (`CollectionRef::playlist`): this store
//! only lists them.

use plx_machine::job::{Job, Port};
use plx_machine::machine::{Addr, MachineId, RequestId};
use plx_plex::plex::collections::CollectionOutcome;
use plx_plex::plex::playlists::{composite_path, PlaylistRef};
use plx_plex::plex::{ClientKey, ClientKeys, ServerId};
use std::panic::catch_unwind;
use std::sync::Arc;

/// Rows asked for per read.
pub const PAGE_SIZE: usize = crate::stores::page_cache::PAGE;
/// The most playlists kept per server: a bound on what one listing can hold on a 32-bit TV. A
/// server with more lists its first `MAX_PER_SERVER` by the server's own order.
pub const MAX_PER_SERVER: usize = 500;

/// One card on the Playlists tab.
#[derive(Clone, Debug, PartialEq)]
pub struct PlaylistCard {
    pub sid: ServerId,
    pub rk: String,
    pub title: String,
    /// The server's composite poster path (`playlists::composite_path`).
    pub thumb: String,
    /// Items in the playlist (`leafCount`).
    pub count: usize,
    /// Total length in milliseconds, 0 when the server did not say.
    pub duration_ms: i64,
    /// A smart playlist (a saved filter the server expands).
    pub smart: bool,
}

impl PlaylistCard {
    pub fn of(row: &plx_plex::plex::Metadata, sid: ServerId) -> Option<Self> {
        let id = PlaylistRef::of_row(sid, row)?;
        Some(Self { sid, rk: id.rk, title: id.title, thumb: composite_path(row),
            count: row.leaf_count.max(0) as usize, duration_ms: row.duration.max(0), smart: row.smart })
    }

    /// The link the card opens: the playlist page, which is the collection page reading a playlist.
    pub fn link(&self) -> plx_plex::plex::collections::CollectionRef {
        plx_plex::plex::collections::CollectionRef::playlist(self.sid, &self.rk, &self.title)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PlaylistsStatus {
    /// Nothing landed yet and servers are still to be read.
    #[default]
    Loading,
    /// At least one playlist is listed (more may still be loading: [`PlaylistsView::loading`]).
    Ready,
    /// Every server answered, and none holds a video playlist.
    Empty,
    /// Nothing is listed and at least one server failed: the tab shows its error with Try Again.
    Failed,
}

#[derive(Clone, Copy)]
pub struct PlaylistsView<'a> {
    state: &'a PlaylistsState,
}

impl<'a> PlaylistsView<'a> {
    pub fn cards(self) -> &'a [PlaylistCard] { &self.state.cards }
    pub fn status(self) -> PlaylistsStatus { self.state.status }
    /// More servers are still to be read (the grid can show a spinner at its end).
    pub fn loading(self) -> bool { self.state.open && self.state.cursor < self.state.servers.len() }
    pub fn revision(self) -> u64 { self.state.revision }
    pub fn is_open(self) -> bool { self.state.open }
}

/// The servers a listing reads, in the order it reads them, and where it stands in them.
pub struct PlaylistsState {
    open: bool,
    servers: Vec<ServerId>,
    /// Index into `servers` of the server being read; `servers.len()` once all are read.
    cursor: usize,
    /// The next row offset on `servers[cursor]`.
    start: usize,
    cards: Vec<PlaylistCard>,
    /// A server failed or could not be asked during this listing.
    failed_any: bool,
    status: PlaylistsStatus,
    generation: u32,
    revision: u64,
    pub(crate) jobs: Vec<crate::stores::StoreJob>,
}

impl Default for PlaylistsState {
    fn default() -> Self {
        Self { open: false, servers: Vec::new(), cursor: 0, start: 0, cards: Vec::new(), failed_any: false,
            status: PlaylistsStatus::Loading, generation: 0, revision: 0, jobs: Vec::new() }
    }
}

impl PlaylistsState {
    pub fn view(&self) -> PlaylistsView<'_> { PlaylistsView { state: self } }

    pub fn generation(&self) -> u32 { self.generation }

    fn supersede(&mut self, adapter: &PlaylistsAdapter) {
        self.generation = self.generation.checked_add(1).expect("playlists generation exhausted");
        adapter.fetch.clear();
    }

    /// Run a command. `keys` is the registry's answer as of this call: `Open` lists the servers
    /// that hold a client now, in the registry's order. A command emits no job.
    pub fn run(&mut self, adapter: &Arc<PlaylistsAdapter>, cmd: crate::stores::playlists::PlaylistsCmd,
               keys: &ClientKeys) -> bool {
        use crate::stores::playlists::PlaylistsCmd;
        let changed = match cmd {
            // Re-entering the tab re-reads: a playlist made on another device since appears.
            PlaylistsCmd::Open | PlaylistsCmd::Retry => {
                self.supersede(adapter);
                *self = Self { generation: self.generation, revision: self.revision, jobs: std::mem::take(&mut self.jobs),
                    open: true, servers: keys.iter().map(|(sid, _)| sid).collect(), ..Self::default() };
                self.settle();
                true
            }
            PlaylistsCmd::Close => {
                let was = self.open;
                self.open = false;
                adapter.fetch.clear();
                was
            }
            PlaylistsCmd::Reset => {
                self.supersede(adapter);
                *self = Self { generation: self.generation, revision: self.revision, ..Self::default() };
                true
            }
        };
        self.revision += u64::from(changed);
        changed
    }

    /// The pump: take the landing, then emit the next read as a job if one is owed.
    pub fn pump_with_gate(&mut self, adapter: &Arc<PlaylistsAdapter>, gate: &plx_machine::landgate::Gate,
                          keys: &ClientKeys) -> bool {
        let mut changed = false;
        let reply = crate::stores::take_landing_owed(gate, crate::stores::StoreId::Playlists,
            || adapter.fetch.busy(), || adapter.fetch.take_current(|m: &Mail| m.gen));
        if let Some(reply) = reply {
            if reply.gen == self.generation {
                self.apply(reply.what);
                changed = true;
            }
        }
        self.maybe_spawn(adapter, keys);
        self.revision += u64::from(changed);
        changed
    }

    fn maybe_spawn(&mut self, adapter: &Arc<PlaylistsAdapter>, keys: &ClientKeys) {
        if !self.open || adapter.fetch.busy() { return; }
        // A server that no longer holds a client is skipped (and counts as a failure): the
        // listing never waits on a server it cannot ask.
        while let Some(&sid) = self.servers.get(self.cursor) {
            let Some(key) = keys.key(sid) else {
                self.failed_any = true;
                self.next_server();
                continue;
            };
            let generation = self.generation;
            adapter.fetch.claim(generation);
            self.jobs.push(crate::stores::StoreJob::Playlists(
                Job { addr: playlists_addr(generation), req: PlaylistsReq { sid, key, start: self.start } },
                PlaylistsPort::of(adapter),
            ));
            return;
        }
        self.settle();
    }

    fn next_server(&mut self) {
        self.cursor += 1;
        self.start = 0;
    }

    fn apply(&mut self, landing: Landing) {
        match landing {
            Landing::Rows { sid, start, got, total, cards } => {
                for card in cards {
                    if !self.cards.iter().any(|c| c.sid == card.sid && c.rk == card.rk) {
                        self.cards.push(card);
                    }
                }
                // A stable order across servers: by title, then by server and key, so two equal
                // titles never swap places between frames.
                self.cards.sort_by(|a, b| {
                    a.title.to_lowercase().cmp(&b.title.to_lowercase())
                        .then(a.sid.raw().cmp(&b.sid.raw())).then(a.rk.cmp(&b.rk))
                });
                let next = start + got;
                let same_server = self.servers.get(self.cursor) == Some(&sid);
                if same_server && got > 0 && next < total && next < MAX_PER_SERVER {
                    self.start = next;
                } else if same_server {
                    self.next_server();
                }
            }
            Landing::Failed { sid } => {
                self.failed_any = true;
                if self.servers.get(self.cursor) == Some(&sid) { self.next_server(); }
            }
        }
        self.settle();
    }

    fn settle(&mut self) {
        let done = self.cursor >= self.servers.len();
        self.status = if !self.cards.is_empty() {
            PlaylistsStatus::Ready
        } else if !done {
            PlaylistsStatus::Loading
        } else if self.failed_any {
            PlaylistsStatus::Failed
        } else {
            PlaylistsStatus::Empty
        };
    }

    /// A listing that has read every server and holds `cards`, for a screen's tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn install_for_test(&mut self, cards: Vec<PlaylistCard>, status: PlaylistsStatus) {
        *self = Self { open: true, cards, status, revision: self.revision + 1, generation: self.generation, ..Self::default() };
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn take_landing_for_test(&mut self, adapter: &PlaylistsAdapter) -> bool {
        let Some(mail) = adapter.fetch.take_current(|m: &Mail| m.gen) else { return false };
        if mail.gen != self.generation { return false; }
        self.apply(mail.what);
        self.revision += 1;
        true
    }
}

/// The one read a [`StoreJob::Playlists`](crate::stores::StoreJob::Playlists) carries.
#[derive(Clone, Debug, PartialEq)]
pub struct PlaylistsReq {
    sid: ServerId,
    key: ClientKey,
    start: usize,
}

impl PlaylistsReq {
    /// The server to ask and the client the step decided to ask it through.
    pub fn server(&self) -> (ServerId, ClientKey) { (self.sid, self.key) }
}

/// A read's answer, opaque to the runner.
pub struct PlaylistsAnswer(Landing);

/// Where a playlists read's ONE answer goes: the adapter the request was made from.
#[derive(Clone)]
pub struct PlaylistsPort(Arc<PlaylistsAdapter>);

impl PlaylistsPort {
    pub(crate) fn of(adapter: &Arc<PlaylistsAdapter>) -> Self { Self(Arc::clone(adapter)) }
}

impl PartialEq for PlaylistsPort {
    fn eq(&self, other: &Self) -> bool { Arc::ptr_eq(&self.0, &other.0) }
}

impl std::fmt::Debug for PlaylistsPort {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PlaylistsPort({:p})", Arc::as_ptr(&self.0))
    }
}

impl Port<PlaylistsAnswer> for PlaylistsPort {
    fn done(&self, addr: Addr, out: PlaylistsAnswer) {
        self.0.land(addr.req.0, out.0);
    }

    /// Never started: hand the claim back so the next pump asks again.
    fn refused(&self, addr: Addr) {
        self.0.fetch.release_for(addr.req.0);
    }
}

fn playlists_addr(generation: u32) -> Addr {
    Addr { to: MachineId::Store(crate::stores::StoreId::Playlists.ord()), req: RequestId(generation) }
}

/// The read's IO body and its completion. A read that unwinds still answers (`Failed`).
pub fn finish_playlists_job(port: &PlaylistsPort, addr: Addr, client: &'static plx_plex::plex::Client,
                            req: PlaylistsReq) {
    let PlaylistsReq { sid, start, .. } = req;
    let what = catch_unwind(|| run_job(client, sid, start)).unwrap_or(Landing::Failed { sid });
    port.done(addr, PlaylistsAnswer(what));
}

fn run_job(client: &'static plx_plex::plex::Client, sid: ServerId, start: usize) -> Landing {
    let size = PAGE_SIZE.min(MAX_PER_SERVER.saturating_sub(start)).max(1);
    match client.playlists(start as i64, size as i64) {
        CollectionOutcome::Ok(page) => landed(sid, start, page),
        // A server that refuses the listing, or does not have it, simply lists nothing: it is
        // not an error the tab should show when another server answered.
        CollectionOutcome::Denied | CollectionOutcome::Missing => {
            Landing::Rows { sid, start, got: 0, total: 0, cards: Vec::new() }
        }
        CollectionOutcome::Transport => Landing::Failed { sid },
    }
}

/// One answered window, reduced to cards: pure, so the reduction is graded without a server.
fn landed(sid: ServerId, start: usize, page: plx_plex::plex::MediaContainer) -> Landing {
    let total = page.total_size.max(page.size).max(0) as usize;
    let got = page.metadata.len();
    let cards = page.metadata.iter().filter_map(|row| PlaylistCard::of(row, sid)).collect();
    Landing::Rows { sid, start, got, total, cards }
}

#[derive(Clone)]
enum Landing {
    /// `got` is the rows the server sent (before any non-playlist row was dropped), so the next
    /// offset follows the server's paging.
    Rows { sid: ServerId, start: usize, got: usize, total: usize, cards: Vec<PlaylistCard> },
    Failed { sid: ServerId },
}

struct Mail { gen: u32, what: Landing }

#[derive(Default)]
pub struct PlaylistsAdapter { fetch: crate::stores::Fetch<Mail> }

impl PlaylistsAdapter {
    fn land(&self, generation: u32, what: Landing) {
        self.fetch.post(Mail { gen: generation, what }, |old| old.gen < generation);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn busy_for_test(&self) -> bool { self.fetch.busy() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stores::playlists::PlaylistsCmd;
    use crate::stores::StoreJob;

    fn sid(n: u16) -> ServerId { ServerId::from_raw(n) }

    fn keys(servers: &[u16]) -> ClientKeys {
        ClientKeys::from_keys(servers.iter().map(|&n| (sid(n), ClientKey { instance: u32::from(n), token: 1, grant: 1 })))
    }

    fn row(rk: &str, title: &str, kind: &str) -> plx_plex::plex::Metadata {
        plx_plex::plex::Metadata { rating_key: rk.into(), title: title.into(), kind: kind.into(),
            leaf_count: 3, ..Default::default() }
    }

    fn page(rows: Vec<plx_plex::plex::Metadata>, total: i64) -> plx_plex::plex::MediaContainer {
        plx_plex::plex::MediaContainer { size: rows.len() as i64, total_size: total, metadata: rows, ..Default::default() }
    }

    /// Pump once and return the read the store emitted, as (server, start).
    fn pumped(state: &mut PlaylistsState, adapter: &Arc<PlaylistsAdapter>, keys: &ClientKeys) -> Option<(ServerId, usize)> {
        state.pump_with_gate(adapter, &plx_machine::landgate::Gate::default(), keys);
        match state.jobs.pop() {
            Some(StoreJob::Playlists(job, _)) => Some((job.req.sid, job.req.start)),
            Some(_) => panic!("the playlists store emitted another store's job"),
            None => None,
        }
    }

    #[test]
    fn servers_are_read_one_at_a_time_and_merged_by_title() {
        let adapter = Arc::new(PlaylistsAdapter::default());
        let mut state = PlaylistsState::default();
        let keys = keys(&[1, 2]);
        assert!(state.run(&adapter, PlaylistsCmd::Open, &keys));
        assert_eq!(state.view().status(), PlaylistsStatus::Loading);
        assert_eq!(pumped(&mut state, &adapter, &keys), Some((sid(1), 0)));
        assert_eq!(pumped(&mut state, &adapter, &keys), None, "one read out at a time");
        let g = state.generation();
        adapter.land(g, landed(sid(1), 0, page(vec![row("10", "Zombies", "playlist"),
            row("11", "Not one", "movie")], 2)));
        assert_eq!(pumped(&mut state, &adapter, &keys), Some((sid(2), 0)), "the first server is done");
        assert_eq!(state.view().status(), PlaylistsStatus::Ready, "landed rows show while the rest load");
        assert!(state.view().loading());
        adapter.land(g, landed(sid(2), 0, page(vec![row("20", "action night", "playlist")], 1)));
        assert_eq!(pumped(&mut state, &adapter, &keys), None);
        let titles: Vec<_> = state.view().cards().iter().map(|c| c.title.as_str()).collect();
        assert_eq!(titles, ["action night", "Zombies"], "case-insensitive title order across servers");
        assert!(!state.view().loading());
        assert_eq!(state.view().cards()[0].link(),
            plx_plex::plex::collections::CollectionRef::playlist(sid(2), "20", "action night"));
    }

    #[test]
    fn a_long_listing_pages_on_the_same_server_until_its_total() {
        let adapter = Arc::new(PlaylistsAdapter::default());
        let mut state = PlaylistsState::default();
        let keys = keys(&[1]);
        state.run(&adapter, PlaylistsCmd::Open, &keys);
        assert_eq!(pumped(&mut state, &adapter, &keys), Some((sid(1), 0)));
        let rows = (0..PAGE_SIZE).map(|i| row(&i.to_string(), &format!("P{i:03}"), "playlist")).collect();
        adapter.land(state.generation(), landed(sid(1), 0, page(rows, (PAGE_SIZE + 5) as i64)));
        assert_eq!(pumped(&mut state, &adapter, &keys), Some((sid(1), PAGE_SIZE)));
    }

    #[test]
    fn no_playlists_anywhere_is_empty_and_a_failure_with_nothing_listed_is_failed() {
        let adapter = Arc::new(PlaylistsAdapter::default());
        let mut state = PlaylistsState::default();
        let keys = keys(&[1, 2]);
        state.run(&adapter, PlaylistsCmd::Open, &keys);
        pumped(&mut state, &adapter, &keys);
        adapter.land(state.generation(), landed(sid(1), 0, page(vec![], 0)));
        pumped(&mut state, &adapter, &keys);
        adapter.land(state.generation(), landed(sid(2), 0, page(vec![], 0)));
        pumped(&mut state, &adapter, &keys);
        assert_eq!(state.view().status(), PlaylistsStatus::Empty);

        state.run(&adapter, PlaylistsCmd::Retry, &keys);
        pumped(&mut state, &adapter, &keys);
        adapter.land(state.generation(), Landing::Failed { sid: sid(1) });
        pumped(&mut state, &adapter, &keys);
        adapter.land(state.generation(), landed(sid(2), 0, page(vec![], 0)));
        pumped(&mut state, &adapter, &keys);
        assert_eq!(state.view().status(), PlaylistsStatus::Failed, "nothing listed and a server failed");
    }

    #[test]
    fn an_answer_for_a_superseded_listing_is_dropped() {
        let adapter = Arc::new(PlaylistsAdapter::default());
        let mut state = PlaylistsState::default();
        let keys = keys(&[1]);
        state.run(&adapter, PlaylistsCmd::Open, &keys);
        pumped(&mut state, &adapter, &keys);
        let old = state.generation();
        state.run(&adapter, PlaylistsCmd::Open, &keys);
        adapter.land(old, landed(sid(1), 0, page(vec![row("10", "Old", "playlist")], 1)));
        assert!(!state.take_landing_for_test(&adapter));
        assert!(state.view().cards().is_empty());
    }

    #[test]
    fn a_closed_tab_emits_nothing() {
        let adapter = Arc::new(PlaylistsAdapter::default());
        let mut state = PlaylistsState::default();
        let keys = keys(&[1]);
        state.run(&adapter, PlaylistsCmd::Open, &keys);
        state.run(&adapter, PlaylistsCmd::Close, &keys);
        assert_eq!(pumped(&mut state, &adapter, &keys), None);
    }
}
