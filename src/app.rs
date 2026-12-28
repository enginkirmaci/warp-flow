//! The app's launch contract and the standalone binary's bootstrap.

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::prelude::*;
use gpui::{App, Bounds, KeyBinding, TitlebarOptions, WindowBounds, WindowOptions, px, size};
use gpui_platform::application;

use crate::author_host::AuthorHost;
use crate::door::{Door, SharedBoard};
use crate::host::Host;
use crate::ui::window::{
    Back, FlowApp, FocusSearch, OpenActionPanel, OpenPalette, OpenRepos, OpenRuns, OpenSettings,
    ShowShortcuts, ToggleList,
};

/// The window's own keys, registered in the bootstrap like every app-wide
/// table. `Ctrl+\` is the title bar's list toggle from the keyboard, and
/// `Ctrl+/` the keyboard-reference sheet, `Alt+←` the title bar's Back, and
/// `Ctrl/Cmd+K` the title-bar search field.
///
/// A bare `?` is deliberately not bound: an app-wide printable key is matched
/// before a field's text input, so `why?` in the request would lose its
/// question mark to the sheet.
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-\\", ToggleList, None),
        KeyBinding::new("ctrl-/", ShowShortcuts, None),
        KeyBinding::new("alt-left", Back, None),
        KeyBinding::new("ctrl-k", FocusSearch, None),
        KeyBinding::new("cmd-k", FocusSearch, None),
        KeyBinding::new("ctrl-1", OpenRuns, None),
        KeyBinding::new("ctrl-2", OpenRepos, None),
        KeyBinding::new("ctrl-3", OpenSettings, None),
        KeyBinding::new("ctrl-p", OpenPalette, None),
        KeyBinding::new("cmd-p", OpenPalette, None),
        KeyBinding::new("ctrl-shift-a", OpenActionPanel, None),
        KeyBinding::new("cmd-shift-a", OpenActionPanel, None),
    ]);
}

/// What a launch asks for: repositories to remember and show. `--repo` is
/// repeatable; a bare launch shows the repositories already in settings.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Launch {
    pub repos: Vec<PathBuf>,
}

/// The quit path, and the one place it runs from.
///
/// The door goes down first (no new verbs), then every driven run is asked to
/// stop at its next boundary and its worker joined, then every authoring
/// worker is cancelled and its isolated checkout cleaned up, then the endpoint
/// is withdrawn. It is safe to ask twice: the second ask finds nothing to do.
///
/// It must not depend on gpui's `on_app_quit` alone. Those handlers run only
/// from `App::shutdown`, which the platform calls once after the event loop
/// returns, and only when the `App` is not borrowed at that moment; the Linux
/// platform drops the request otherwise. Whether that moment collides with the
/// app's own polling is a race this app can neither see nor control. It did not
/// lose it in the compositor-closed launches of one session, 40 of 40, which is
/// no proof that it cannot. The window's view is released when the last window
/// closes, before any of that, so the path also hangs on a plain `Drop` there
/// ([`QuitOnDrop`]), and the app-level handler stays as the second net for a
/// quit that never closes a window. Neither runs for a process killed by a
/// signal.
#[derive(Clone)]
pub struct Quit(Arc<QuitState>);

struct QuitState {
    door: Option<Arc<Door>>,
    host: Arc<Host>,
    author: Option<Arc<AuthorHost>>,
    done: AtomicBool,
}

impl Quit {
    pub(crate) fn new(door: Option<Arc<Door>>, host: Arc<Host>) -> Self {
        Self::with_author(door, host, None)
    }

    pub(crate) fn with_author(
        door: Option<Arc<Door>>,
        host: Arc<Host>,
        author: Option<Arc<AuthorHost>>,
    ) -> Self {
        Self(Arc::new(QuitState {
            door,
            host,
            author,
            done: AtomicBool::new(false),
        }))
    }

    /// Run the quit path once; a second run finds nothing left to do.
    fn run(&self) {
        let state = &self.0;
        if state.done.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Some(door) = &state.door {
            door.close();
        }
        state.host.shutdown();
        // The authoring workers' sessions are independent of Flow's own
        // protocol-1 door: cancel and join them before the endpoint goes
        // away, so a quit never leaves a session or a temporary checkout
        // behind.
        if let Some(author) = &state.author {
            author.shutdown();
        }
        if let Some(door) = &state.door {
            door.unpublish();
            tracing::info!("warp-flow's door is withdrawn");
        }
    }
}

/// [`Quit`] as the window's view holds it: released with the view, which is
/// what makes the path run however the app goes away.
pub struct QuitOnDrop(Quit);

impl QuitOnDrop {
    pub(crate) fn new(quit: Quit) -> Self {
        Self(quit)
    }
}

/// The window's guard over the app's own door and host: what [`run`] hands
/// [`FlowApp::with_quit`], and what a probe hands its own door.
#[doc(hidden)]
pub fn window_guard(door: Option<Arc<Door>>, host: Arc<Host>) -> QuitOnDrop {
    QuitOnDrop(Quit::new(door, host))
}

/// The window's guard over the app's own door, run host and authoring host.
///
/// The app bootstrap hands this to [`FlowApp::with_quit`]; a probe that opens
/// a window with an authoring host uses it too. Dropping the guard cancels
/// and cleans up every authoring worker, as it does for driven runs.
#[doc(hidden)]
pub fn window_guard_with_author(
    door: Option<Arc<Door>>,
    host: Arc<Host>,
    author: Arc<AuthorHost>,
) -> QuitOnDrop {
    QuitOnDrop(Quit::with_author(door, host, Some(author)))
}

impl Drop for QuitOnDrop {
    fn drop(&mut self) {
        self.0.run();
    }
}

/// Parse the launch arguments. Unknown arguments are ignored, so a stale
/// desktop shortcut never blocks the window.
pub fn parse_launch(args: impl IntoIterator<Item = OsString>) -> Launch {
    let mut launch = Launch::default();
    let mut args = args
        .into_iter()
        .map(|arg| arg.to_string_lossy().into_owned());
    while let Some(arg) = args.next() {
        if arg == "--repo"
            && let Some(value) = args.next().filter(|value| !value.starts_with('-'))
        {
            launch.repos.push(PathBuf::from(value));
        }
    }
    launch
}

/// Open the one window. The caller keeps the logging guard alive for the
/// process lifetime; this function owns the rest of the startup sequence.
pub fn run(launch: Launch) {
    application()
        .with_assets(crate::assets::EmbedAssets::new())
        .run(move |cx: &mut App| {
            // The family startup: kit init, shared text size and palette, the
            // follow hooks, the first theme pass and reduced motion. The app's
            // own reduce-motion switch is applied just after, when the settings
            // screen that owns it is built.
            warpui_kit_core::bootstrap::init(cx, None, false, crate::theme::apply_kit_theme);
            bind_keys(cx);

            // The app's own door, over the same host and board the window
            // uses. A failure to bind or publish is logged and the window
            // still opens: the app keeps working with its door down, and the
            // door's absence is a client's problem.
            let host = Arc::new(Host::new());
            // One authoring host for the window. It starts nothing until the
            // composer's explicit Generate action; the quit guard below
            // cancels and cleans up every active draft with the same drop
            // that stops the run host. The window's composer shares this Arc;
            // the guard keeps a clone so a quit always reaches it.
            let author = Arc::new(AuthorHost::new());
            let board = SharedBoard::new();
            let door = match Door::start(Arc::clone(&host), board.clone()) {
                Ok(door) => {
                    tracing::info!("warp-flow's door is listening on 127.0.0.1:{}", door.port());
                    Some(Arc::new(door))
                }
                Err(error) => {
                    tracing::warn!("warp-flow's door is down: {error}");
                    None
                }
            };
            // The quit path is one shared [`Quit`]: the window's view runs it
            // when the last window closes, and this handler is the second net
            // (see `Quit` for why neither can be the only one).
            let guard =
                window_guard_with_author(door.clone(), Arc::clone(&host), Arc::clone(&author));
            let quit = guard.0.clone();
            cx.on_app_quit(move |_| {
                quit.run();
                std::future::ready(())
            })
            .detach();

            let bounds = Bounds::centered(None, size(px(1500.), px(960.)), cx);
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    // empty by default in GPUI — needed so Hyprland/launchers
                    // match StartupWMClass in the desktop entry
                    app_id: Some("warp-flow".into()),
                    titlebar: Some(TitlebarOptions {
                        title: Some("Warp Flow".into()),
                        appears_transparent: true,
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                cx,
                move |window, cx| {
                    // The composer shares the one AuthorHost the guard keeps, so
                    // an explicit Generate and a quit reach the same workers.
                    cx.new(|cx| {
                        FlowApp::with_quit_and_author(
                            launch, host, board, author, guard, window, cx,
                        )
                    })
                },
            )
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}
