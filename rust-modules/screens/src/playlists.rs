//! **The Playlists page**: a PEER of Home on the shared strip, reached from the playlist mark. It lists
//! every video playlist on every server the profile reaches (`plx_data::playlists`, one list sorted by
//! title) as a six-column poster grid under a one-title header row, the Watchlist's geometry. OK on a
//! playlist opens its page — the collection page reading a playlist (`CollectionRef::playlist`), which
//! wears Play and Shuffle — and BACK first returns to the strip, then leaves for Home.
//!
//! The page owns only presentation: it snapshots the store's cards when the store's revision moves
//! (the grid's cards borrow the page, never the store), asks the store to read when it is entered and
//! to stop when it is left, and sends the strip's presses to the application as Home's requests, as
//! the Live TV page does. A playlist's poster is the server's composite; its caption is its title and
//! its item count.

use std::borrow::Cow;
use std::ffi::CString;

use plx_data::playlists::{PlaylistCard, PlaylistsStatus};
use plx_data::stores::playlists::PlaylistsCmd;
use plx_data::stores::{StoreCmd, StoreId};
use plx_machine::machine::{Canon, Cx, Delivery, Edge, Effects, Enter, EntryId, FocusTarget, Fx, GroupId,
    Handled, InputEvent, InputKind, Key, Leave, LogicalState, Machine, Measure};
use plx_machine::present::Provenance;
use plx_ui::cards::{CardEvent, CardSource, GridSpec, Kind, SectionSpec, Stack, StackEvent, StackPage, TileLabel};
use plx_ui::consts::*;
use plx_ui::page_header::{HeaderItem, HeaderLayout, PageHeader, PageHeaderSpec};
use plx_ui::screen::{FocusSource, HitSource, Link, RenderStrategy, Screen, ScreenEvent};
use plx_ui::widgets::{Art, PageGround, StatusKind, StatusOverlay, TabStrip};
use plx_ui::{Env, Painter, Rect};

use super::registry::{AppFx, ContentArg, ContentReq, HomeReq, HomeTab, PageMemory, PlaylistsLike};

/// The grid's first row of posters: the Watchlist's and the Library's (244).
pub const GRID_TOP: f32 = plx_ui::page_header::GRID_TOP;
/// Six columns of posters from the row's text edge to its right text edge, the Watchlist's.
const COLS: usize = 6;
const GRID_GAP: f32 = (plx_ui::page_header::TEXT_X1 - MARGIN_X - COLS as f32 * CARD_W) / (COLS as f32 - 1.0);
/// The failed read-out's Try again.
pub const RETRY_ELEM: u32 = 1;
/// The first card's element; card `i` is `FIRST_CARD_ELEM + i`.
const FIRST_CARD_ELEM: u32 = 0x1000;
/// A poster's art resolution: the shared 2:3 card.
const ART_RES: (std::os::raw::c_int, std::os::raw::c_int) = (250, 375);

const GRID_GROUP: GroupId = GroupId(0);
const HEADER_GROUP: GroupId = GroupId(1);
const STATUS_GROUP: GroupId = GroupId(2);

/// The quiet read-outs' region: where the grid would be.
const STATUS_FRAME: Rect = Rect { x: MARGIN_X, y: GRID_TOP, w: SCR_W - 2.0 * MARGIN_X, h: SCR_H - GRID_TOP - MARGIN_X };

fn grid_spec() -> GridSpec {
    GridSpec::resting(GRID_TOP).columns(COLS, plx_ui::cards::RowStyle { gap: GRID_GAP, ..plx_ui::cards::RowStyle::HOME }, MARGIN_X)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sec {
    /// The title row ("Playlists"): drawn, never focused.
    Head,
    /// The playlists.
    Items,
    /// The quiet read-outs, and Try again for a failed read.
    Status,
}

/// One card as the grid draws it: the store's row and its caption lines, built once per landing.
struct Cell {
    card: PlaylistCard,
    title: CString,
    caption: CString,
}

impl Cell {
    fn of(card: &PlaylistCard) -> Self {
        let caption = plx_ui::fmt::collection_count(None, card.count as i64);
        Self {
            title: CString::new(card.title.replace('\0', "")).unwrap_or_default(),
            caption: CString::new(caption).unwrap_or_default(),
            card: card.clone(),
        }
    }
}

/// What the page's sections read: a snapshot of the store as of [`Page::synced`].
struct Page {
    entry: EntryId,
    cells: Vec<Cell>,
    status: PlaylistsStatus,
    /// The store's revision the cells were taken at; `None` before the first sync.
    synced: Option<u64>,
    /// The title row, laid out once (its words are the catalog's, fixed for the page's life).
    header: Option<(PageHeader, HeaderLayout)>,
    capsules: TabStrip,
    links: Vec<Link>,
}

impl Page {
    fn sync<H: PlaylistsLike>(&mut self, cx: &Cx<'_, H>) -> bool {
        let view = H::playlists(cx);
        if self.synced == Some(view.revision()) { return false; }
        self.synced = Some(view.revision());
        self.cells = view.cards().iter().map(Cell::of).collect();
        self.status = view.status();
        true
    }

    fn header(&mut self, measure: &dyn Measure) -> &(PageHeader, HeaderLayout) {
        self.header.get_or_insert_with(|| {
            let left = vec![HeaderItem { label: plx_os::i18n::msg::browse_chrome_playlists().to_owned(), title: true, ..Default::default() }];
            let page = PageHeader::new(PageHeaderSpec { left, ..Default::default() }, &[], measure);
            let layout = page.layout(SCR_W, measure);
            (page, layout)
        })
    }

    fn card_of(&self, elem: u32) -> Option<&PlaylistCard> {
        elem.checked_sub(FIRST_CARD_ELEM).and_then(|i| self.cells.get(i as usize)).map(|c| &c.card)
    }

    fn failed(&self) -> bool {
        self.status == PlaylistsStatus::Failed
    }

    fn status_overlay<'a>(&self, tick: u32) -> Option<StatusOverlay<'a>> {
        use plx_os::i18n::msg;
        Some(match self.status {
            PlaylistsStatus::Ready => return None,
            // placeholder-exempt: builds the value only; counted where drawn (StatusOverlay::draw_geometry, Working)
            PlaylistsStatus::Loading => StatusOverlay::new(STATUS_FRAME, msg::browse_playlists_loading_c(), StatusKind::Working).phase(tick),
            PlaylistsStatus::Empty => StatusOverlay::new(STATUS_FRAME, msg::browse_playlists_empty_c(), StatusKind::Empty),
            PlaylistsStatus::Failed => StatusOverlay::new(Rect::FULL, msg::browse_home_failed_c(), StatusKind::Failed)
                .page(plx_ui::icons::Icon::ServerBadgeMinus)
                .action(msg::browse_action_retry_c())
                .glyph_ceiling(GRID_TOP),
        })
    }
}

/// The grid's cards, read off the page's snapshot.
struct Cards<'a> {
    page: &'a Page,
}

impl<H: plx_machine::machine::Host<Elem = u32>> CardSource<H> for Cards<'_> {
    fn len(&self) -> usize { self.page.cells.len() }
    fn elem(&self, i: usize) -> u32 { FIRST_CARD_ELEM + i as u32 }
    fn index_of(&self, e: &u32) -> Option<usize> {
        e.checked_sub(FIRST_CARD_ELEM).map(|i| i as usize).filter(|&i| i < self.page.cells.len())
    }
    fn art(&self, i: usize) -> Art<'_> {
        match self.page.cells.get(i) {
            Some(cell) => Art::Thumb { sid: cell.card.sid.raw(), key: &cell.card.thumb, res: ART_RES },
            None => Art::Poster(None),
        }
    }
    fn label(&self, i: usize) -> TileLabel {
        self.page.cells.get(i).map(|cell| TileLabel {
            title: Some(cell.title.clone()),
            caption: Some(cell.caption.clone()),
            ..Default::default()
        }).unwrap_or_default()
    }
    /// The playlist's ratingKey: what a by-id press names to stay on the playlist it read.
    fn subject(&self, i: usize) -> Option<Cow<'_, str>> {
        self.page.cells.get(i).map(|cell| Cow::Borrowed(cell.card.rk.as_str()))
    }
}

impl<H: PlaylistsLike> StackPage<H> for Page {
    type Key = Sec;
    type Cards<'a> = Cards<'a>;

    fn revision(&self, _cx: &Cx<'_, H>) -> u64 {
        self.synced.unwrap_or(0)
    }

    fn sections(&self, cx: &Cx<'_, H>, out: &mut Vec<SectionSpec<Sec>>) {
        out.push(SectionSpec::new(Sec::Head, Kind::Custom { height: GRID_TOP, focusable: false }, HEADER_GROUP)
            .ranked(1).named("header"));
        out.push(SectionSpec::new(Sec::Items, Kind::Grid { spec: grid_spec() }, GRID_GROUP)
            .seated(plx_ui::page_regions::CONTENT_HEAD_SEAT).named("grid"));
        let retry = self.failed().then(|| self.status_overlay(cx.tick.ms))
            .flatten().and_then(|o| o.action_frame_measured(cx.measure));
        out.push(SectionSpec::new(Sec::Status, Kind::Overlay { rect: retry.unwrap_or(STATUS_FRAME), focusable: retry.is_some() }, STATUS_GROUP)
            .ranked(2).named("status"));
    }

    fn fallback(&self, _cx: &Cx<'_, H>, out: &mut Vec<Sec>) {
        out.extend([Sec::Items, Sec::Status, Sec::Head]);
    }

    fn cards<'a>(&'a self, _cx: &'a Cx<'_, H>, k: Sec) -> Option<Cards<'a>> {
        (k == Sec::Items && !self.cells.is_empty()).then_some(Cards { page: self })
    }

    /// A playlist has no hold menu: OK opens it, and its page holds the actions.
    fn card_has_menu(&self, _cx: &Cx<'_, H>, _k: Sec, _elem: &u32) -> bool {
        false
    }

    fn elem_of(&self, k: Sec) -> Option<u32> {
        (k == Sec::Status && self.failed()).then_some(RETRY_ELEM)
    }

    fn plain_name(&self, k: Sec, _n: usize) -> Option<&'static str> {
        (k == Sec::Status).then_some("retry")
    }

    fn custom_draw(&self, k: Sec, f: &mut plx_ui::screen::DrawFrame<'_, '_, H>, _r: Rect, scroll: f32) {
        let p = f.painter.alpha(f.page_alpha);
        match k {
            Sec::Head => if let Some((header, layout)) = &self.header {
                header.draw(p.translate(0.0, -scroll), layout, &self.capsules, 1.0, None);
            },
            Sec::Status => if let Some(overlay) = self.status_overlay(f.cx.tick.ms) {
                let on = f.focus.current.is_some_and(|key| key.entry == self.entry && key.elem == RETRY_ELEM);
                overlay.focused(on).draw_measured(&Env::inert(), p, f.measure);
            },
            Sec::Items => {}
        }
    }
}

pub struct PlaylistsScreen {
    page: Page,
    stack: Stack<Sec>,
    ground: PageGround,
    /// The store was told the page is gone (`Close`), so a second leave does not tell it again.
    closed: bool,
}

impl PlaylistsScreen {
    pub const SHAPE: &'static str = "PlaylistsScreen{entry:u32,cards:[{sid:u32,rk:String}],synced:Option<u64>,stack:Stack{scroll:{pos:f32,vel:f32},target:f32,sections:[Grid{bands,pop}]}}";

    pub fn new(entry: EntryId) -> Self {
        Self {
            page: Page { entry, cells: Vec::new(), status: PlaylistsStatus::Loading, synced: None, header: None,
                capsules: TabStrip::new(), links: Vec::new() },
            stack: Stack::new(entry).home_when_unfocused(true),
            ground: PageGround::new(),
            closed: false,
        }
    }

    fn view<H: PlaylistsLike>(&self) -> impl plx_ui::screen::Focusable<H> + '_ {
        self.stack.view(&self.page)
    }

    fn store<H: PlaylistsLike>(cmd: PlaylistsCmd, fx: &mut Effects<'_, H>) {
        fx.push(Fx::App(AppFx::Store(StoreId::Playlists, StoreCmd::Playlists(cmd))));
    }

    fn route<H: PlaylistsLike>(out: HomeReq, fx: &mut Effects<'_, H>) {
        fx.push(Fx::App(AppFx::Home(out)));
        fx.invalidate(Provenance::Input);
    }

    /// A non-card element pressed, by the pointer (`Activate`) or the remote (`PressCommit`):
    /// Try again, the strip's pills and the chip.
    fn activate<H: PlaylistsLike>(elem: u32, fx: &mut Effects<'_, H>) -> Handled {
        if elem == RETRY_ELEM {
            Self::store(PlaylistsCmd::Retry, fx);
            return Handled::Yes;
        }
        match Self::strip_press(elem) {
            Some(Some(out)) => { Self::route(out, fx); Handled::Yes }
            Some(None) => Handled::Yes,
            None => Handled::No,
        }
    }

    /// A press on the shared strip: the other tabs and the chip are requests; the playlist mark is
    /// the page the reader is already on.
    fn strip_press(elem: u32) -> Option<Option<HomeReq>> {
        use plx_ui::widgets::{TAB_KEY_CHIP, TAB_KEY_HOME, TAB_KEY_LIVETV, TAB_KEY_MOVIES, TAB_KEY_PLAYLISTS,
            TAB_KEY_SEARCH, TAB_KEY_SHOWS, TAB_KEY_WATCHLIST};
        match elem {
            TAB_KEY_HOME => Some(Some(HomeReq::Tab(HomeTab::Home))),
            TAB_KEY_MOVIES => Some(Some(HomeReq::Tab(HomeTab::Movies))),
            TAB_KEY_SHOWS => Some(Some(HomeReq::Tab(HomeTab::Shows))),
            TAB_KEY_SEARCH => Some(Some(HomeReq::Tab(HomeTab::Search))),
            TAB_KEY_WATCHLIST => Some(Some(HomeReq::Tab(HomeTab::Watchlist))),
            TAB_KEY_LIVETV => Some(Some(HomeReq::Tab(HomeTab::LiveTv))),
            TAB_KEY_CHIP => Some(Some(HomeReq::Account)),
            TAB_KEY_PLAYLISTS => Some(None),
            _ => None,
        }
    }

    /// BACK: from the page, up to the strip (the Watchlist's and Live TV's first step); from the
    /// strip, Home.
    fn back<H: PlaylistsLike>(&self, cx: &Cx<'_, H>, fx: &mut Effects<'_, H>) {
        let on_strip = cx.focus.current.is_some_and(|key| key.elem >= plx_ui::dispatch::STRIP_BASE);
        if on_strip {
            Self::route(HomeReq::Tab(HomeTab::Home), fx);
        } else {
            let focus = FocusTarget::ContainerGroup(plx_ui::containers::tabs::STRIP);
            fx.push(Fx::Deliver(fx.from(), Delivery::Screen(ScreenEvent::Enter(Enter::Fresh { focus }))));
            fx.invalidate(Provenance::Input);
        }
    }
}

plx_ui::focusable_via_view!(PlaylistsScreen, H: [PlaylistsLike], view);

impl LogicalState for PlaylistsScreen {
    fn write(&self, c: &mut Canon) {
        c.u32(self.page.entry.0).seq(self.page.cells.len());
        for cell in &self.page.cells { c.u32(cell.card.sid.raw() as u32).str(&cell.card.rk); }
        match self.page.synced { Some(r) => { c.bool(true).u64(r); } None => { c.bool(false); } }
        self.stack.write(c);
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("playlists cards={} status={:?}", self.page.cells.len(), self.page.status));
    }
}

impl<H: PlaylistsLike> Machine<H> for PlaylistsScreen {
    type Ev = ScreenEvent<H>;
    fn step(&mut self, ev: &Self::Ev, cx: &Cx<'_, H>, fx: &mut Effects<'_, H>) -> Handled {
        if matches!(ev, ScreenEvent::Tick(_) | ScreenEvent::StoreChanged(..)) && self.page.sync(cx) {
            fx.invalidate(Provenance::Landing(fx.from()));
        }
        let card = match self.stack.on(&self.page, ev, cx, fx) {
            Some(StackEvent::Card(_, card)) => Some(card),
            _ => None,
        };
        match ev {
            ScreenEvent::Tick(_) => {
                self.page.header(cx.measure);
                Handled::Yes
            }
            // Entering the tab reads again: a playlist made on another device since appears.
            ScreenEvent::Enter(_) => {
                self.closed = false;
                Self::store(PlaylistsCmd::Open, fx);
                fx.invalidate(Provenance::Nav);
                Handled::Yes
            }
            ScreenEvent::Uncover => { fx.invalidate(Provenance::Nav); Handled::Yes }
            ScreenEvent::Activate(elem) => Self::activate(*elem, fx),
            ScreenEvent::PressCommit(_) => {
                if let Some(CardEvent::Activate(elem)) = card {
                    if let Some(playlist) = self.page.card_of(elem) {
                        fx.push(Fx::App(AppFx::Content(ContentReq::Push(ContentArg::Collection(playlist.link())))));
                        fx.invalidate(Provenance::Input);
                    }
                } else if let Some(key) = cx.focus.current.filter(|key| key.entry == self.page.entry) {
                    // The remote's OK on a strip pill, the chip or Try again: an armed press on a
                    // non-card element commits here (Live TV's and the Watchlist's rule).
                    Self::activate(key.elem, fx);
                }
                Handled::Yes
            }
            ScreenEvent::Input(InputEvent { kind: InputKind::Key { key: Key::Back, edge: Edge::Down, .. }, .. }) => {
                self.back(cx, fx);
                Handled::Yes
            }
            ScreenEvent::WillLeave(Leave::ForGood) | ScreenEvent::Unmount => {
                if !self.closed {
                    self.closed = true;
                    Self::store(PlaylistsCmd::Close, fx);
                }
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
}

impl<H: PlaylistsLike> Screen<H> for PlaylistsScreen {
    fn redraw_focused(&self, f: &mut plx_ui::screen::DrawFrame<'_, '_, H>, focus: Option<plx_machine::machine::FocusKey<u32>>) {
        self.stack.view(&self.page).redraw_focused(f, focus);
    }
    fn glides(&self) -> bool { true }
    fn name(&self) -> &'static str { super::registry::word::PLAYLISTS }
    /// A peer of Home on the strip: no page beneath to name.
    fn crumb(&self, _cx: &Cx<'_, H>) -> Option<Cow<'_, str>> { None }
    fn state(&self) -> &dyn LogicalState { self }
    fn prepare(&mut self, _budget: &mut plx_ui::frame::Budget, _cx: &Cx<'_, H>) {}
    fn draw(&mut self, f: &mut plx_ui::screen::DrawFrame<'_, '_, H>) {
        self.page.header(f.measure);
        let p: Painter = f.painter.alpha(f.page_alpha);
        self.ground.draw(p, Rect::FULL);
        self.stack.view(&self.page).paint(f);
    }
    fn render(&self) -> RenderStrategy { RenderStrategy::Page }
    fn focus_source(&self) -> FocusSource { FocusSource::Engine }
    fn hit_source(&self) -> HitSource { HitSource::Engine }
    fn links(&self, out: &mut Vec<Link>) { out.extend(self.page.links.iter().copied()); }
    fn memory_at(&self, _focus: Option<plx_machine::machine::FocusKey<u32>>) -> PageMemory { PageMemory::None }
    fn as_any(&self) -> Option<&dyn std::any::Any> { Some(self) }
    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> { Some(self) }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use plx_machine::machine::{FocusKey, FocusRead, Host, InputOwner, PressRead, Tick};
    use plx_ui::fixture::FixtureMeasure;

    pub(crate) struct PlaylistsHost;
    impl Host for PlaylistsHost {
        type Arg = crate::registry::SettingsPage;
        type Fx = AppFx;
        type Msg = crate::registry::AppMsg;
        type Elem = u32;
        type Views<'a> = plx_data::playlists::PlaylistsView<'a>;
        type Init = crate::registry::NoInit;
        type Memory = PageMemory;
    }
    impl PlaylistsLike for PlaylistsHost {
        fn playlists<'a>(cx: &Cx<'a, Self>) -> plx_data::playlists::PlaylistsView<'a> { cx.views }
    }

    const ENTRY: EntryId = EntryId(9);

    fn card(i: usize) -> PlaylistCard {
        PlaylistCard { sid: plx_plex::plex::ServerId::UNSET, rk: (8800 + i).to_string(), title: format!("Playlist {i:02}"),
            thumb: format!("/playlists/{}/composite/1", 8800 + i), count: i + 1, duration_ms: 0, smart: false }
    }

    struct Harness {
        store: plx_data::stores::playlists::PlaylistsStore,
        screen: PlaylistsScreen,
        focus: Option<FocusKey<u32>>,
    }

    impl Harness {
        fn new(n: usize, status: PlaylistsStatus) -> Self {
            let mut store = plx_data::stores::playlists::PlaylistsStore::default();
            store.install_for_test((0..n).map(card).collect(), status);
            let mut h = Self { store, screen: PlaylistsScreen::new(ENTRY), focus: None };
            h.step(ScreenEvent::Tick(Tick { ms: 0, dt_us: 16_667 }));
            h
        }
        fn cx(&self) -> Cx<'_, PlaylistsHost> {
            Cx { views: self.store.view(), tick: Tick { ms: 0, dt_us: 16_667 }, measure: &FixtureMeasure,
                press: PressRead { scale: 1.0, owner: self.focus, ..Default::default() },
                modal: Default::default(), page_image: Default::default(), hold_hint: Default::default(),
                focus: FocusRead { current: self.focus, ..Default::default() }, owner: InputOwner::Entry(ENTRY) }
        }
        fn step(&mut self, ev: ScreenEvent<PlaylistsHost>) -> Vec<plx_machine::machine::Stamped<PlaylistsHost>> {
            let mut present = plx_machine::present::Present::new();
            let mut out = Vec::new();
            let cx = Cx { views: self.store.view(), tick: Tick { ms: 0, dt_us: 16_667 }, measure: &FixtureMeasure,
                press: PressRead { scale: 1.0, owner: self.focus, ..Default::default() },
                modal: Default::default(), page_image: Default::default(), hold_hint: Default::default(),
                focus: FocusRead { current: self.focus, ..Default::default() }, owner: InputOwner::Entry(ENTRY) };
            let mut fx = Effects::new(&mut out, plx_machine::machine::MachineId::Instance(plx_machine::machine::InstanceId(9)), &mut present);
            Machine::<PlaylistsHost>::step(&mut self.screen, &ev, &cx, &mut fx);
            out
        }
    }

    pub(crate) fn playlists_conforms() -> plx_ui::a11y::Namespaces {
        use plx_ui::a11y::{conform, A11yPath, Role};
        use plx_ui::screen::Focusable;
        let h = Harness::new(14, PlaylistsStatus::Ready);
        let cx = h.cx();
        let namespace = conform::<PlaylistsHost, _>(&h.screen, &cx);
        let rel = |id: &str| A11yPath::parse_relative(id).expect("a well-formed id");
        for i in [0, 6, 13] {
            let elem = Focusable::<PlaylistsHost>::a11y_find(&h.screen, &rel(&format!("grid.card.{i}")), &cx)
                .unwrap_or_else(|| panic!("card {i} resolves"));
            let a = Focusable::<PlaylistsHost>::a11y(&h.screen, &elem, &cx).expect("a card projects");
            assert_eq!(a.role, Role::Card);
            assert_eq!(a.subject.as_deref(), Some((8800 + i).to_string().as_str()), "the subject is the playlist's ratingKey");
        }
        assert_eq!(Focusable::<PlaylistsHost>::a11y_find(&h.screen, &rel("grid.card.14"), &cx), None, "one past the end");
        assert_eq!(Focusable::<PlaylistsHost>::a11y_find(&h.screen, &rel("status.retry"), &cx), None, "no read-out is up");
        vec![namespace]
    }

    #[test]
    fn the_page_conforms() {
        playlists_conforms();
    }

    #[test]
    fn entering_the_tab_asks_the_store_to_read_and_leaving_tells_it_once() {
        let mut h = Harness::new(0, PlaylistsStatus::Loading);
        let opened = h.step(ScreenEvent::Enter(Enter::Fresh { focus: FocusTarget::FirstInGroup(GRID_GROUP) }));
        assert!(opened.iter().any(|e| matches!(&e.fx, Fx::App(AppFx::Store(StoreId::Playlists, StoreCmd::Playlists(PlaylistsCmd::Open))))));
        let left = h.step(ScreenEvent::Unmount);
        assert!(left.iter().any(|e| matches!(&e.fx, Fx::App(AppFx::Store(StoreId::Playlists, StoreCmd::Playlists(PlaylistsCmd::Close))))));
        let again = h.step(ScreenEvent::Unmount);
        assert!(!again.iter().any(|e| matches!(&e.fx, Fx::App(AppFx::Store(..)))), "the store is told once");
    }

    #[test]
    fn ok_on_a_playlist_opens_its_page_as_a_playlist() {
        let mut h = Harness::new(3, PlaylistsStatus::Ready);
        let elem = FIRST_CARD_ELEM + 1;
        h.focus = Some(FocusKey { entry: ENTRY, elem });
        let out = h.step(ScreenEvent::PressCommit(plx_machine::machine::PressId(1)));
        let pushed = out.iter().find_map(|e| match &e.fx {
            Fx::App(AppFx::Content(ContentReq::Push(ContentArg::Collection(r)))) => Some(r.clone()),
            _ => None,
        });
        assert_eq!(pushed, Some(plx_plex::plex::collections::CollectionRef::playlist(
            plx_plex::plex::ServerId::UNSET, "8801", "Playlist 01")));
    }

    #[test]
    fn the_strip_presses_go_to_the_other_tabs_and_the_playlist_mark_stays() {
        use plx_ui::widgets::{TAB_KEY_HOME, TAB_KEY_PLAYLISTS, TAB_KEY_WATCHLIST};
        assert_eq!(PlaylistsScreen::strip_press(TAB_KEY_HOME), Some(Some(HomeReq::Tab(HomeTab::Home))));
        assert_eq!(PlaylistsScreen::strip_press(TAB_KEY_WATCHLIST), Some(Some(HomeReq::Tab(HomeTab::Watchlist))));
        assert_eq!(PlaylistsScreen::strip_press(TAB_KEY_PLAYLISTS), Some(None));
        assert_eq!(PlaylistsScreen::strip_press(FIRST_CARD_ELEM), None);
    }

    /// The remote's OK on a strip pill (or on Try again) reaches the page as an armed press's
    /// `PressCommit` with no card event, as Live TV's and the Watchlist's do. The first build only
    /// answered a bare `Activate`, so from the Playlists tab no other tab could be opened.
    #[test]
    fn ok_on_a_strip_pill_or_try_again_commits_the_press() {
        use plx_ui::widgets::{TAB_KEY_HOME, TAB_KEY_MOVIES};
        let commit = || ScreenEvent::PressCommit(plx_machine::machine::PressId(1));
        let routed = |out: &[plx_machine::machine::Stamped<PlaylistsHost>]| out.iter().find_map(|e| match &e.fx {
            Fx::App(AppFx::Home(req)) => Some(req.clone()),
            _ => None,
        });
        let mut h = Harness::new(3, PlaylistsStatus::Ready);
        for (elem, tab) in [(TAB_KEY_HOME, HomeTab::Home), (TAB_KEY_MOVIES, HomeTab::Movies)] {
            h.focus = Some(FocusKey { entry: ENTRY, elem });
            assert_eq!(routed(&h.step(commit())), Some(HomeReq::Tab(tab)));
        }
        let mut failed = Harness::new(0, PlaylistsStatus::Failed);
        failed.focus = Some(FocusKey { entry: ENTRY, elem: RETRY_ELEM });
        let out = failed.step(commit());
        assert!(out.iter().any(|e| matches!(&e.fx, Fx::App(AppFx::Store(StoreId::Playlists, StoreCmd::Playlists(PlaylistsCmd::Retry))))));
    }

    #[test]
    fn an_empty_list_and_a_failed_read_read_out_and_only_the_failure_offers_try_again() {
        let empty = Harness::new(0, PlaylistsStatus::Empty);
        assert!(empty.screen.page.status_overlay(0).is_some());
        assert!(!empty.screen.page.failed());
        let mut failed = Harness::new(0, PlaylistsStatus::Failed);
        assert!(failed.screen.page.failed());
        let out = failed.step(ScreenEvent::Activate(RETRY_ELEM));
        assert!(out.iter().any(|e| matches!(&e.fx, Fx::App(AppFx::Store(StoreId::Playlists, StoreCmd::Playlists(PlaylistsCmd::Retry))))));
    }
}
