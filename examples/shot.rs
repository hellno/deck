//! `just shot <page> <light|dark> <out.png>`: renders the root view to a 2x PNG with the
//! headless GPU renderer, with no window. Other `APP_*` variables apply as in the app.

use std::{path::Path, process::ExitCode, sync::Arc, time::Duration};

use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Bounds, HeadlessAppContext, Pixels, Size, WindowBounds,
    WindowOptions, test::TestWindowExt as _,
};

use {{crate_name}}::settings::SettingsFile;
use {{crate_name}}::shell::Shell;
use {{crate_name}}::theme::Appearance;
use {{crate_name}}::{Launch, Page};

const USAGE: &str = "usage: just shot <home|settings|launcher> <light|dark> <out.png>";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [page, appearance, out] = args.as_slice() else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let Some(appearance @ (Appearance::Light | Appearance::Dark)) = Appearance::parse(appearance)
    else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let launch = match Launch::from_env() {
        Ok(launch) => Launch {
            appearance: Some(appearance),
            ..launch
        },
        Err(err) => {
            eprintln!("shot: {err}");
            return ExitCode::from(2);
        }
    };
    #[cfg(feature = "launcher")]
    if page == "launcher" {
        return report(out, shoot(Path::new(out), |cx| launcher(&launch, cx)));
    }
    let Some(page) = Page::parse(page) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let launch = Launch { page, ..launch };
    report(out, shoot(Path::new(out), |cx| shell(&launch, cx)))
}

fn report(out: &str, shot: gpui_kit::Result<()>) -> ExitCode {
    match shot {
        Ok(()) => {
            println!("{out}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("shot: {err:#}");
            ExitCode::FAILURE
        }
    }
}

/// Must run on the main thread (the macOS platform requires it).
fn shoot(
    out: &Path,
    open: impl FnOnce(&mut App) -> gpui_kit::Result<AnyWindowHandle>,
) -> gpui_kit::Result<()> {
    let mut cx = HeadlessAppContext::with_platform(
        gpui_kit::platform::current_platform(true).text_system(),
        Arc::new(gpui_kit::assets::Assets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.update({{crate_name}}::init);
    let handle = cx.update(open)?;
    // Draw once, then let entrance animations finish on the test clock before the frame
    // that gets captured; otherwise anything animating is caught at its first frame.
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))?;
    cx.advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))?;
    cx.capture_screenshot(handle)?.save(out)?;
    Ok(())
}

fn options(size: Size<Pixels>) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin: Default::default(),
            size,
        })),
        focus: false,
        show: false,
        ..Default::default()
    }
}

fn shell(launch: &Launch, cx: &mut App) -> gpui_kit::Result<AnyWindowHandle> {
    let options = options({{crate_name}}::MAIN_WINDOW_SIZE);
    let (handle, _) = gpui_kit::open_window(options, cx, |window, cx| {
        cx.new(|cx| Shell::new(launch, SettingsFile::none(), window, cx))
    })?;
    Ok(handle)
}

/// The launcher panel's view alone, on its root list: no panel window, no hotkey.
#[cfg(feature = "launcher")]
fn launcher(launch: &Launch, cx: &mut App) -> gpui_kit::Result<AnyWindowHandle> {
    use {{crate_name}}::launcher::{items, view};
    let (list, appearance) = (items::root(launch), launch.appearance.unwrap_or_default());
    let (handle, _) = gpui_kit::open_window(options(view::SIZE), cx, |window, cx| {
        {{crate_name}}::theme::apply(appearance, window, cx);
        cx.new(|cx| view::LauncherView::new(list, window, cx))
    })?;
    Ok(handle)
}
