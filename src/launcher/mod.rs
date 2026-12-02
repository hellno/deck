//! `--features launcher`: a summoned panel instead of a main window, toggled by a global
//! hotkey. docs/LEARNINGS.md §15 explains the window lifecycle.

pub mod items;
pub mod view;

use global_hotkey::{
    GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState,
    hotkey::{Code, HotKey, Modifiers},
};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, AsyncApp, Bounds, Context, Global, Window, WindowBounds,
    WindowKind, WindowOptions,
    base::{Root, async_util::unbounded},
};

use crate::{
    APP_NAME, Launch,
    settings::SettingsFile,
    shell::Shell,
    theme::{self, Appearance},
};

/// ⌃⌥Space, unless `APP_HOTKEY` sets another.
const HOTKEY: (Modifiers, Code) = (Modifiers::CONTROL.union(Modifiers::ALT), Code::Space);

/// The open panel. Each summon builds a fresh one: root list, empty query.
struct Panel(AnyWindowHandle);
impl Global for Panel {}

/// Dropping the manager unregisters the hotkey.
struct Hotkey(#[allow(dead_code)] GlobalHotKeyManager);
impl Global for Hotkey {}

/// The panel's appearance: `APP_APPEARANCE` or the saved one, read once by `start`, then the
/// user's latest pick. Summoning reads no file.
struct PanelAppearance(Appearance);
impl Global for PanelAppearance {}

/// Whether the panel runs here. On Linux, X11 gives a pop-up no keyboard focus, so the app
/// opens its main window instead.
pub const RUNS: bool = cfg!(target_os = "macos");

/// Registers the hotkey and shows the panel once; `None` when the panel doesn't run here.
pub fn start(cx: &mut App) -> Option<AnyWindowHandle> {
    if !RUNS {
        eprintln!("{APP_NAME}: the launcher panel is macOS-only; opening the main window");
        return None;
    }
    view::bind_keys(cx);
    let launch = cx.global::<Launch>();
    let (dry_run, appearance) = (launch.dry_run, launch.appearance);
    let hotkey = launch
        .hotkey
        .unwrap_or(HotKey::new(Some(HOTKEY.0), HOTKEY.1));
    let appearance =
        appearance.unwrap_or_else(|| SettingsFile::for_app(dry_run).load().settings.appearance);
    cx.set_global(PanelAppearance(appearance));
    // A dry run leaves the user's key combinations alone.
    if !dry_run {
        register(hotkey, cx);
    }
    summon(cx)
}

fn register(hotkey: HotKey, cx: &mut App) {
    let (sender, receiver) = unbounded::<GlobalHotKeyEvent>();
    // Before registering: the handler can be set once, and the first event fixes it.
    GlobalHotKeyEvent::set_event_handler(Some(move |event| {
        let _ = sender.try_send(event);
    }));
    match GlobalHotKeyManager::new().and_then(|hotkeys| hotkeys.register(hotkey).map(|()| hotkeys))
    {
        // Registration succeeds even when another app already owns the combination.
        Ok(hotkeys) => {
            cx.set_global(Hotkey(hotkeys));
            println!("{APP_NAME}: {hotkey} shows the launcher (APP_HOTKEY changes it)");
        }
        Err(err) => return eprintln!("{APP_NAME}: no hotkey ({hotkey}): {err}"),
    }
    cx.spawn(async move |cx: &mut AsyncApp| {
        while let Ok(event) = receiver.recv().await {
            if event.state == HotKeyState::Pressed {
                cx.update(toggle);
            }
        }
    })
    .detach();
}

pub fn toggle(cx: &mut App) {
    if !hide(cx) {
        summon(cx);
    }
}

/// Removes the panel; `false` if it wasn't open.
pub fn hide(cx: &mut App) -> bool {
    let panel = cx.try_global::<Panel>().map(|panel| panel.0);
    panel.is_some_and(|panel| {
        panel
            .update(cx, |_, window, _| window.remove_window())
            .is_ok()
    })
}

/// Opens a fresh panel on the root list.
pub fn summon(cx: &mut App) -> Option<AnyWindowHandle> {
    let list = items::root(cx.global::<Launch>());
    open(list, cx)
}

/// Opens a fresh panel on `list`, replacing any open one.
pub fn open(list: view::List, cx: &mut App) -> Option<AnyWindowHandle> {
    hide(cx);
    let appearance = appearance(cx);
    // A dry run shows the panel without taking the keyboard.
    let takes_keys = cx.global::<Launch>().takes_focus();
    let bounds = Bounds::centered(None, view::SIZE, cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        // No traffic lights, title bar or frame: the panel is its rounded content.
        titlebar: None,
        kind: WindowKind::PopUp,
        show: !takes_keys,
        focus: false,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        ..Default::default()
    };
    let opened = gpui_kit::open_window(options, cx, |window, cx| {
        theme::apply(appearance, window, cx);
        cx.new(|cx| view::LauncherView::new(list, window, cx))
    });
    let opened = opened.inspect_err(|err| eprintln!("{APP_NAME}: no launcher panel: {err}"));
    let (panel, _) = opened.ok()?;
    // Shows it on the next tick, after its first frame is drawn: no stale or blank frame. It
    // takes the keyboard without activating the app.
    if takes_keys {
        drop(panel.update(cx, |_, window, _| window.activate_window()));
    }
    cx.set_global(Panel(panel));
    Some(panel)
}

/// Brings up the main window and runs `f` on its view. Called once the panel is gone: a
/// pop-up floats above normal windows. An accessory app's window is neither visible nor key
/// until the app activates.
pub(crate) fn hand_off(cx: &mut App, f: impl FnOnce(&mut Shell, &mut Context<Shell>)) {
    crate::show_main_window(cx);
    cx.activate(true);
    update_main(cx, |shell, _, cx| f(shell, cx));
}

/// Runs `f` on the main window's view, if that window is open.
fn update_main<R>(
    cx: &mut App,
    f: impl FnOnce(&mut Shell, &mut Window, &mut Context<Shell>) -> R,
) -> Option<R> {
    let update = crate::main_window(cx)?.update(cx, |root, window, cx| {
        let shell = root.downcast::<Root>().ok()?.read(cx).view().clone();
        let shell = shell.downcast::<Shell>().ok()?;
        Some(shell.update(cx, |shell, cx| f(shell, window, cx)))
    });
    update.ok().flatten()
}

pub(crate) fn appearance(cx: &App) -> Appearance {
    cx.try_global::<PanelAppearance>()
        .map_or_else(Appearance::default, |appearance| appearance.0)
}

/// The user picked `appearance`, here or in Settings: the next panel applies it, and
/// `APP_APPEARANCE` no longer does, here or in a Settings window opened later.
pub(crate) fn remember_appearance(appearance: Appearance, cx: &mut App) {
    cx.set_global(PanelAppearance(appearance));
    if cx.has_global::<Launch>() {
        cx.global_mut::<Launch>().appearance = None;
    }
}

/// Saves `appearance`, through the main window while it's open so its Appearance select
/// stays current.
pub(crate) fn set_appearance(appearance: Appearance, cx: &mut App) {
    remember_appearance(appearance, cx);
    let set = update_main(cx, |shell, window, cx| {
        shell.set_appearance(appearance, window, cx)
    });
    if set.is_none() {
        let mut file = SettingsFile::for_app(cx.global::<Launch>().dry_run);
        let mut settings = file.load().settings;
        settings.appearance = appearance;
        file.save_best_effort(&settings);
    }
}
