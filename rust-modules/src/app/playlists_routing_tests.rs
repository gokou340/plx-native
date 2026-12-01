//! The Playlists tab through the mounted dispatcher and the loop's real request drain: the strip's
//! presses from the page must reach the other tabs, as they do from Live TV.

use super::*;
use crate::app::{run::{lifecycle_regression_tests::app, Frame}, App};
use plx_screens::registry::HomeReq;

struct NoTap;
impl plx_ui::dispatch::Tap<AppHost> for NoTap {
    fn effect(&mut self, _frame: u64, _effect: &plx_machine::machine::Stamped<AppHost>) {}
}

fn step(app: &mut App, now: &mut u32) {
    *now += 16;
    super::app_frame_with_tap(app, Tick { ms: *now, dt_us: 16_000 }, Vec::new(), &mut NoTap);
    let mut frame = Frame::begin(&app.player.session, app.runtime.metadata_view());
    frame.now = *now;
    crate::app::content::content_requests(app, &mut frame);
    app.runtime.bridge(&mut app.bridge).assert_no_store_jobs_left_for_test();
}

fn settle(app: &mut App, now: &mut u32) {
    for _ in 0..24 { step(app, now); }
}

fn mounted(app: &App) -> MachineId {
    MachineId::Instance(app.pages.top_page().expect("the asking page is mounted"))
}

fn open_playlists(app: &mut App, now: &mut u32) {
    let card = plx_data::playlists::PlaylistCard {
        sid: plx_plex::plex::ServerId::from_raw(0), rk: "8801".into(), title: "Road trip".into(),
        thumb: String::new(), count: 3, duration_ms: 0, smart: false,
    };
    app.runtime.bridge(&mut app.bridge).stores.playlists
        .install_for_test(vec![card], plx_data::playlists::PlaylistsStatus::Ready);
    super::nav_root(&mut app.pages, AppArg::Playlists);
    settle(app, now);
    assert!(app.route() == AppArg::Playlists);
}

/// The page asks for the tab as `HomeReq::Tab`, the same request Live TV sends; the first builds
/// refused it in `content::home_command` (only Home and Live TV were let through), so no pill on
/// the top bar did anything from the Playlists tab.
#[test]
fn the_top_bar_reaches_the_other_tabs_from_the_playlists_tab() {
    let _serial = plx_base::testlock::serial();
    let _session = plx_plex::plex::session::TempSession::new("playlists-strip-requests");
    plx_plex::plex::reset_servers_for_test();
    let mut app = app();
    let mut now = 0;
    for (tab, route) in [(HomeTab::Search, AppArg::Search), (HomeTab::Home, AppArg::Home)] {
        open_playlists(&mut app, &mut now);
        let source = mounted(&app);
        app.pages.emit(source, Fx::App(AppFx::Home(HomeReq::Tab(tab))));
        settle(&mut app, &mut now);
        assert!(app.route() == route, "{tab:?} from the Playlists tab is accepted by the loop");
    }
    open_playlists(&mut app, &mut now);
    let source = mounted(&app);
    app.pages.emit(source, Fx::App(AppFx::Home(HomeReq::Tab(HomeTab::Playlists))));
    settle(&mut app, &mut now);
    assert!(app.route() == AppArg::Playlists, "the current tab's own pill keeps the page");
    assert_eq!(mounted(&app), source);
}

/// Home-only requests (its hero and shelves) stay Home's: the Playlists page cannot start them.
#[test]
fn home_only_requests_from_the_playlists_tab_are_discarded() {
    let _serial = plx_base::testlock::serial();
    let _session = plx_plex::plex::session::TempSession::new("playlists-home-only");
    plx_plex::plex::reset_servers_for_test();
    let mut app = app();
    let mut now = 0;
    open_playlists(&mut app, &mut now);
    let source = mounted(&app);
    app.pages.emit(source, Fx::App(AppFx::Home(HomeReq::FoldToHero)));
    settle(&mut app, &mut now);
    assert!(app.route() == AppArg::Playlists);
    assert_eq!(mounted(&app), source);
}
