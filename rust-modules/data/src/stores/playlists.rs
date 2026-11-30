//! Physically owned Playlists-tab model and its landing adapter. Like the collection store
//! (`super::collection`), it starts no worker: its pump emits the next read as a
//! [`StoreJob`](super::StoreJob) its owner takes and hands to a runner (`Bridge::playlists_pump`),
//! and it reads no registry: which servers hold a client arrives as [`ClientKeys`].

use crate::playlists::{PlaylistsAdapter, PlaylistsPort, PlaylistsState, PlaylistsView};
use plx_plex::plex::ClientKeys;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlaylistsCmd {
    /// The tab was entered: list every server's video playlists again.
    Open,
    /// The error state's Try Again: the same as `Open`.
    Retry,
    /// The tab was left: stop reading, keep what is listed for a quick return.
    Close,
    /// Sign-out or profile switch: forget everything.
    Reset,
}

pub struct PlaylistsStore {
    state: PlaylistsState,
    adapter: Arc<PlaylistsAdapter>,
    notice_gen: AtomicU32,
    notice_dirty: AtomicBool,
}

impl Default for PlaylistsStore {
    fn default() -> Self {
        Self { state: Default::default(), adapter: Arc::new(Default::default()),
            notice_gen: AtomicU32::new(0), notice_dirty: AtomicBool::new(false) }
    }
}

impl PlaylistsStore {
    fn bump(&self) {
        self.notice_dirty.store(true, Ordering::Relaxed);
        self.notice_gen.fetch_add(1, Ordering::Relaxed);
    }
    pub fn gen(&self) -> u32 { self.notice_gen.load(Ordering::Relaxed) }
    pub fn take_notice(&self) -> Option<u32> {
        self.notice_dirty.swap(false, Ordering::Relaxed).then(|| self.gen())
    }
    pub fn view(&self) -> PlaylistsView<'_> { self.state.view() }

    /// Run one command. `keys` is the registry's answer as of this call. A command emits no job.
    pub fn run(&mut self, cmd: PlaylistsCmd, keys: &ClientKeys) -> bool {
        if matches!(cmd, PlaylistsCmd::Reset) { self.adapter = Arc::new(Default::default()); }
        let changed = self.state.run(&self.adapter, cmd, keys);
        if changed { self.bump(); }
        changed
    }

    /// One pump: take the landing and emit the next read, if one is owed. The caller takes the job
    /// with [`PlaylistsStore::take_jobs`] and hands it to a runner in the same turn.
    pub fn pump(&mut self, gate: &plx_machine::landgate::Gate, keys: &ClientKeys) -> bool {
        let changed = self.state.pump_with_gate(&self.adapter, gate, keys);
        if changed { self.bump(); }
        changed
    }

    /// Take the jobs the pump emitted, in order. The caller OWES each one to a runner.
    #[must_use]
    pub fn take_jobs(&mut self) -> Vec<super::StoreJob> {
        std::mem::take(&mut self.state.jobs)
    }

    pub fn has_jobs(&self) -> bool {
        !self.state.jobs.is_empty()
    }

    pub fn playlists_port(&self) -> PlaylistsPort {
        PlaylistsPort::of(&self.adapter)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn install_for_test(&mut self, cards: Vec<crate::playlists::PlaylistCard>, status: crate::playlists::PlaylistsStatus) {
        self.state.install_for_test(cards, status);
        self.bump();
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn adapter_for_test(&self) -> Arc<PlaylistsAdapter> { Arc::clone(&self.adapter) }
}
