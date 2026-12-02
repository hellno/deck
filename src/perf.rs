//! `--features perf`: startup and key-to-screen latency. A measured run is the app with
//! `APP_PERF_*` set (`src/launch.rs`). `--perf-harness`, which `just perf` runs, launches
//! measured runs, prints a table and checks it against budgets and a saved baseline.
//! docs/LEARNINGS.md §13 explains the numbers.

use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    fs,
    io::Write as _,
    path::Path,
    process::{Command, ExitCode},
    rc::Rc,
    sync::OnceLock,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[cfg(feature = "launcher")]
use gpui_kit::component::IconName;
use gpui_kit::{
    AnyWindowHandle, App, AsyncApp, Keystroke, Window, WindowId,
    profiler::{FrameEvent, FrameTimingCollector, set_trace_enabled},
};
use serde::{Deserialize, Serialize};

use crate::launch::{PERF_VARS, Perf, Scenario};

/// Startup launches: discarded warm-ups, then measured runs.
const STARTUP_RUNS: (usize, usize) = (3, 20);
/// A run that waits longer than this for a frame fails instead of hanging.
const TIMEOUT: Duration = Duration::from_secs(5);
/// One palette round: open ⌘K, type a query with three matches, ↓, ↑, clear it, close.
/// Every key changes the screen, so every key gets a present.
pub(crate) const PALETTE_KEYS: &str = "secondary-k t h e m e down up escape escape";
/// One launcher round: type a query, ↓, ↑, then Esc clears it. Every key changes the screen.
#[cfg(feature = "launcher")]
pub(crate) const LAUNCHER_KEYS: &str = "i t e m space 4 2 down up escape";

type Then = Box<dyn FnOnce(Instant, &mut App)>;

static MAIN: OnceLock<(SystemTime, Instant)> = OnceLock::new();

thread_local! {
    static ARMED: RefCell<Vec<(WindowId, Then)>> = const { RefCell::new(Vec::new()) };
}

/// The `startup.main` stop: first thing in `main()`.
pub fn stamp_main() -> (SystemTime, Instant) {
    *MAIN.get_or_init(|| (SystemTime::now(), Instant::now()))
}

/// Calls `then` with the time just after `window`'s next frame has been presented, including
/// the first frame after the window is shown, which GPUI's frame trace drops. The window's root
/// view must call [`rendered`] from `render`.
pub fn after_next_present(window: &Window, then: impl FnOnce(Instant, &mut App) + 'static) {
    window.on_next_frame(move |window, _| {
        let id = window.window_handle().window_id();
        ARMED.with_borrow_mut(|armed| armed.push((id, Box::new(then))));
        // Next-frame callbacks run before the frame draws. A dirty window makes this same
        // frame render, and then present, the view that calls `rendered`.
        window.refresh();
    });
}

/// Call from the root view's `render`; see [`after_next_present`].
pub fn rendered(window: &Window, cx: &mut App) {
    let id = window.window_handle().window_id();
    let due: Vec<_> = ARMED.with_borrow_mut(|armed| armed.extract_if(.., |a| a.0 == id).collect());
    for (_, then) in due {
        // Work deferred during a draw runs after that frame's present.
        cx.defer(move |cx| then(Instant::now(), cx));
    }
}

/// Starts the measured run `perf` asks for on `window`, the app's first window.
pub fn start(perf: Perf, window: AnyWindowHandle, cx: &mut App) {
    if !perf.is_on() {
        return;
    }
    let first_frame = Rc::new(Cell::new(None));
    let slot = first_frame.clone();
    // If this fails, waiting for the first frame below times out with an error.
    drop(window.update(cx, |_, window, _| {
        after_next_present(window, move |at, _| slot.set(Some(at)));
    }));
    cx.spawn(async move |cx: &mut AsyncApp| {
        if let Err(err) = measure(perf, window, &first_frame, cx).await {
            eprintln!("perf: {err}");
            std::process::exit(1);
        }
    })
    .detach();
}

async fn measure(
    perf: Perf,
    mut window: AnyWindowHandle,
    first_frame: &Cell<Option<Instant>>,
    cx: &mut AsyncApp,
) -> Result<(), String> {
    let presented = poll(cx, "first frame", |_| first_frame.take()).await?;
    let mut run = Run::default();
    if let Some(t0) = perf.t0 {
        let (main_at, main) = stamp_main();
        let since_epoch = main_at.duration_since(UNIX_EPOCH).unwrap_or_default();
        let to_main = Duration::from_nanos(since_epoch.as_nanos().saturating_sub(t0) as u64);
        run.record("startup.main", to_main);
        run.record("startup.first_frame", to_main + (presented - main));
    }
    if let Some(scenario) = perf.scenario {
        settle(window, cx).await;
        window = run_scenario(scenario, window, &mut run, cx).await?;
    }
    let report = cx.update(|cx| run.report(window, cx))?;
    let json = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
    match &perf.report {
        Some(path) => fs::write(path, json).map_err(|e| format!("{}: {e}", path.display()))?,
        None => println!("{json}"),
    }
    if perf.exit_after_first_frame || perf.scenario.is_some() {
        cx.update(|cx| cx.quit());
    }
    Ok(())
}

/// Waits until `window` is key and GPUI sees it on screen, for at most [`TIMEOUT`]. A newly
/// shown window turns key first, and the frame trace drops frames drawn before it turned
/// visible: a key sent earlier would be timed to whichever frame comes next. If it never
/// settles, the run goes on and its report says the window wasn't active.
async fn settle(window: AnyWindowHandle, cx: &mut AsyncApp) {
    let settled = |cx: &mut AsyncApp| {
        let now = window.update(cx, |_, w, _| w.is_window_active() && w.is_visible());
        now.unwrap_or(true).then_some(())
    };
    drop(poll(cx, "activation", settled).await);
}

/// Returns the window the report describes.
async fn run_scenario(
    scenario: Scenario,
    window: AnyWindowHandle,
    run: &mut Run,
    cx: &mut AsyncApp,
) -> Result<AnyWindowHandle, String> {
    match scenario {
        // Six rounds: 60 `key.to_present` samples.
        Scenario::Palette => {
            for key in PALETTE_KEYS.split(' ').cycle().take(60) {
                run.key(window, key, cx).await?;
            }
            Ok(window)
        }
        #[cfg(feature = "launcher")]
        Scenario::Launcher => launcher(run, cx).await,
    }
}

/// Summons and hides the panel 30 times, then types into a panel of 10,000 rows.
#[cfg(feature = "launcher")]
async fn launcher(run: &mut Run, cx: &mut AsyncApp) -> Result<AnyWindowHandle, String> {
    use crate::launcher::{self, items, view::Item};
    for i in 0..30 {
        cx.update(launcher::hide);
        cx.background_executor().timer(jitter(i)).await;
        run.record("launcher.summon", summon(cx, launcher::summon).await?.1);
    }
    let mut list = cx.update(|cx| items::root(cx.global()));
    list.items = (0..10_000)
        .map(|i| Item::new(format!("Item {i}"), IconName::File))
        .collect();
    let (window, _) = summon(cx, |cx| launcher::open(list, cx)).await?;
    settle(window, cx).await;
    for key in LAUNCHER_KEYS.split(' ').cycle().take(60) {
        run.key(window, key, cx).await?;
    }
    Ok(window)
}

/// Opens a panel and times it from the request to its first present.
#[cfg(feature = "launcher")]
async fn summon(
    cx: &mut AsyncApp,
    open: impl FnOnce(&mut App) -> Option<AnyWindowHandle>,
) -> Result<(AnyWindowHandle, Duration), String> {
    let presented = Rc::new(Cell::new(None));
    let slot = presented.clone();
    let start = Instant::now();
    let window = cx.update(|cx| {
        let window = open(cx)?;
        let armed = window.update(cx, |_, window, _| {
            after_next_present(window, move |at, _| slot.set(Some(at)));
        });
        armed.ok().map(|()| window)
    });
    let window = window.ok_or("the launcher did not open")?;
    let at = poll(cx, "launcher summon", |_| presented.take()).await?;
    Ok((window, at - start))
}

/// A measured run's samples, in ms per metric id.
#[derive(Default)]
pub struct Run {
    samples: BTreeMap<String, Vec<f64>>,
    frames: Option<FrameTimingCollector>,
    /// Whether the window was active at every key; `None` before the first.
    window_active: Option<bool>,
}

impl Run {
    pub fn record(&mut self, metric: &str, elapsed: Duration) {
        let samples = self.samples.entry(metric.into()).or_default();
        samples.push(ms(elapsed));
    }

    /// Dispatches `key` (`Keystroke` syntax; `secondary-` is ⌘ on macOS) to `window` as if
    /// typed, and records `key.to_present` up to that window's next present in GPUI's frame
    /// trace. Then waits 20–60 ms: a fixed gap phase-locks to vsync.
    pub async fn key(
        &mut self,
        window: AnyWindowHandle,
        key: &str,
        cx: &mut AsyncApp,
    ) -> Result<(), String> {
        let os = cx.update(|cx| cx.platform_info().os);
        let keystroke = Keystroke::parse_with_os(key, os).map_err(|e| format!("{key:?}: {e}"))?;
        let frames = self.frames.get_or_insert_with(|| {
            set_trace_enabled(true);
            FrameTimingCollector::new()
        });
        frames.collect_unseen();
        let start = Instant::now();
        let active = window.update(cx, |_, window, cx| {
            window.dispatch_keystroke(keystroke, cx);
            window.is_window_active()
        });
        let active = active.map_err(|e| e.to_string())?;
        let presented = poll(cx, key, |_| {
            frames
                .collect_unseen()
                .into_iter()
                .find_map(|event| match event {
                    FrameEvent::Present(p) if p.window_id == window.window_id() => {
                        Some(p.present_end).filter(|end| *end >= start)
                    }
                    _ => None,
                })
        })
        .await?;
        self.window_active = Some(self.window_active.unwrap_or(true) && active);
        self.record("key.to_present", presented - start);
        let n = self.samples["key.to_present"].len() as u64;
        cx.background_executor().timer(jitter(n)).await;
        Ok(())
    }

    fn report(self, window: AnyWindowHandle, cx: &mut App) -> Result<Report, String> {
        let mut report = Report::new();
        for (id, mut samples) in self.samples {
            report.metrics.insert(id, Stats::of(&mut samples));
        }
        let update = window.update(cx, |_, window, cx| {
            report.refresh_interval_ms = window.refresh_interval(cx).map(ms);
            report.window_active = self.window_active.unwrap_or(window.is_window_active());
            let frames = window.frame_duration_snapshot();
            let draw = ("gpui.draw", frames.draw_duration_histogram);
            let dirty = ("gpui.dirty_to_present", frames.dirty_to_present_histogram);
            for (id, hist) in [draw, dirty].into_iter().filter(|h| !h.1.is_empty()) {
                let at = |q: f64| hist.value_at_quantile(q) as f64 / 1e6;
                let (n, p50, p95, max) = (hist.len() as usize, at(0.5), at(0.95), at(1.0));
                report.context.insert(id.into(), Stats { n, p50, p95, max });
            }
        });
        update.map_err(|e| e.to_string())?;
        Ok(report)
    }
}

/// Calls `ready` every millisecond until it returns a value, for at most [`TIMEOUT`].
async fn poll<T>(
    cx: &mut AsyncApp,
    what: &str,
    mut ready: impl FnMut(&mut AsyncApp) -> Option<T>,
) -> Result<T, String> {
    let start = Instant::now();
    loop {
        if let Some(value) = ready(cx) {
            return Ok(value);
        }
        if start.elapsed() > TIMEOUT {
            return Err(format!("no frame presented within {TIMEOUT:?} ({what})"));
        }
        cx.background_executor()
            .timer(Duration::from_millis(1))
            .await;
    }
}

/// A run's report, and the harness's summary (also the baseline file). Times are in ms.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub schema: u32,
    pub metrics: BTreeMap<String, Stats>,
    /// GPUI's own frame histograms (`frame_duration_snapshot`), in a measured run's report
    /// only: for reading by hand, never judged.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub context: BTreeMap<String, Stats>,
    pub os: String,
    pub refresh_interval_ms: Option<f64>,
    pub profile: String,
    pub features: Vec<String>,
    pub window_active: bool,
}

impl Report {
    fn new() -> Self {
        let features = [
            ("perf", true),
            ("tray", cfg!(feature = "tray")),
            ("launcher", cfg!(feature = "launcher")),
        ];
        Self {
            schema: 1,
            os: std::env::consts::OS.into(),
            profile: if cfg!(debug_assertions) {
                "debug"
            } else {
                "release"
            }
            .into(),
            features: features
                .iter()
                .filter(|f| f.1)
                .map(|f| f.0.into())
                .collect(),
            ..Self::default()
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Stats {
    pub n: usize,
    pub p50: f64,
    pub p95: f64,
    pub max: f64,
}

impl Stats {
    /// Nearest-rank percentiles of a non-empty sample.
    fn of(samples: &mut [f64]) -> Self {
        samples.sort_by(f64::total_cmp);
        let n = samples.len();
        let at = |q: f64| samples[((q * n as f64).ceil() as usize).max(1) - 1];
        let (p50, p95, max) = (at(0.5), at(0.95), at(1.0));
        Self { n, p50, p95, max }
    }
}

/// The p95 budget of a metric id, with or without its `scenario/` prefix.
pub fn budget(metric: &str, refresh_interval_ms: Option<f64>) -> Option<f64> {
    match metric.rsplit('/').next()? {
        "key.to_present" => Some(2.0 * refresh_interval_ms.unwrap_or(1000.0 / 60.0)),
        "launcher.summon" => Some(50.0),
        _ => None,
    }
}

/// Whether the baseline rule judges a metric. Not `startup.main`: a few ms, mostly the OS
/// loader and noise, which trips 10% + 1 ms under ordinary load.
fn against_baseline(metric: &str) -> bool {
    metric.rsplit('/').next() != Some("startup.main")
}

/// Why a metric fails, if it does: p95 over budget, or p50 over baseline p50 × 1.10 + 1 ms.
pub fn verdict(id: &str, s: &Stats, budget: Option<f64>, base: Option<&Stats>) -> Option<String> {
    if let Some(budget) = budget.filter(|budget| s.p95 > *budget) {
        return Some(format!("{id}: p95 {:.1} > budget {budget:.1}", s.p95));
    }
    let base = base.filter(|base| against_baseline(id) && s.p50 > base.p50 * 1.10 + 1.0)?;
    Some(format!("{id}: p50 {:.1} > baseline {:.1}", s.p50, base.p50))
}

/// Why a baseline can't be compared with this run, if it can't: they were measured at
/// different refresh rates (whole Hz). Key times are quantized by vsync, and a Mac opens the
/// window on whichever display is main.
pub fn refresh_mismatch(base: Option<f64>, run: Option<f64>) -> Option<String> {
    let hz = |ms: Option<f64>| ms.map(|ms| (1000.0 / ms).round() as u32);
    if hz(base) == hz(run) {
        return None;
    }
    let rate = |ms| hz(ms).map_or("an unknown refresh rate".into(), |hz| format!("{hz} Hz"));
    Some(format!(
        "baseline recorded at {}, this run at {}: not compared; save a baseline on this display",
        rate(base),
        rate(run)
    ))
}

/// `--perf-harness [--save-baseline]`, what `just perf` runs; `None` for other arguments.
pub fn harness_from_args() -> Option<ExitCode> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let save_baseline = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["--perf-harness"] => false,
        ["--perf-harness", "--save-baseline"] => true,
        ["--perf-harness", ..] => {
            eprintln!("usage: --perf-harness [--save-baseline]");
            return Some(ExitCode::from(2));
        }
        _ => return None,
    };
    let passed = harness(save_baseline).unwrap_or_else(|err| {
        eprintln!("perf: {err}");
        false
    });
    Some(ExitCode::from(u8::from(!passed)))
}

fn harness(save_baseline: bool) -> Result<bool, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    // `<target>/release/<app>` → `<target>/perf/`: per machine, and follows CARGO_TARGET_DIR.
    let dir = exe
        .parent()
        .and_then(Path::parent)
        .ok_or("no target dir")?
        .join("perf");
    fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    // A launcher build measures a different window: it keeps its own baseline.
    let path = dir.join(if cfg!(feature = "launcher") {
        "baseline-launcher.json"
    } else {
        "baseline.json"
    });
    // A file, not stdout: anything the app prints would break the JSON.
    let run_json = dir.join("run.json");
    let secs = 10 + 5 * Scenario::ALL.len();
    print!("perf: taking keyboard focus for about {secs} s; hands off the keyboard. ");
    for n in ["3", "2", "1"] {
        print!("{n}… ");
        drop(std::io::stdout().flush());
        std::thread::sleep(Duration::from_secs(1));
    }
    println!();

    let mut summary = Report::new();
    let mut startup = BTreeMap::<String, Vec<f64>>::new();
    let (warmups, runs) = STARTUP_RUNS;
    for run in 0..warmups + runs {
        let t0 = (
            "APP_PERF_T0",
            UNIX_EPOCH
                .elapsed()
                .unwrap_or_default()
                .as_nanos()
                .to_string(),
        );
        let vars = [t0, ("APP_PERF_EXIT", "first-frame".into())];
        let report = measured_run(&exe, &run_json, &vars)?;
        summary.refresh_interval_ms = report.refresh_interval_ms;
        for (id, stats) in report.metrics.into_iter().filter(|_| run >= warmups) {
            startup.entry(id).or_default().push(stats.p50);
        }
    }
    for (id, mut samples) in startup {
        summary.metrics.insert(id, Stats::of(&mut samples));
    }
    summary.window_active = true;
    for name in Scenario::ALL.iter().map(|scenario| scenario.name()) {
        let report = measured_run(&exe, &run_json, &[("APP_PERF_SCENARIO", name.into())])?;
        summary.window_active &= report.window_active;
        let metrics = report.metrics.into_iter();
        summary
            .metrics
            .extend(metrics.map(|(id, s)| (format!("{name}/{id}"), s)));
    }

    let io_error = |e: std::io::Error| format!("{}: {e}", path.display());
    let baseline: Option<Report> = match fs::read_to_string(&path) {
        Ok(json) if !save_baseline => Some(serde_json::from_str(&json).map_err(|e| e.to_string())?),
        _ => None,
    };
    let mismatch = baseline
        .as_ref()
        .and_then(|base| refresh_mismatch(base.refresh_interval_ms, summary.refresh_interval_ms));
    let compared = baseline.as_ref().filter(|_| mismatch.is_none());
    let mut failures = print_table(&summary, compared);
    if !summary.window_active {
        let throttled = "window was not active; numbers include GPUI's inactive-window throttle";
        failures.push(throttled.into());
    }
    if let Some(mismatch) = mismatch {
        println!("{mismatch}");
    }
    if save_baseline && !summary.window_active {
        println!("not saving the baseline: the window was not active");
    } else if save_baseline {
        let json = serde_json::to_string_pretty(&summary).map_err(|e| e.to_string())?;
        fs::write(&path, json).map_err(io_error)?;
        println!("saved {}", path.display());
    } else if baseline.is_none() {
        println!("no baseline yet: `--save-baseline` saves one for this machine");
    }
    for failure in &failures {
        println!("FAIL {failure}");
    }
    if !failures.is_empty() {
        println!("re-run before believing a single failure (docs/LEARNINGS.md §13)");
    }
    Ok(failures.is_empty())
}

fn measured_run(exe: &Path, report: &Path, vars: &[(&str, String)]) -> Result<Report, String> {
    let mut command = Command::new(exe);
    for key in PERF_VARS {
        command.env_remove(key);
    }
    command
        .env("APP_DRY_RUN", "1")
        .env("APP_PERF_REPORT", report);
    let status = command.envs(vars.iter().cloned()).status();
    let status = status.map_err(|e| format!("{}: {e}", exe.display()))?;
    if !status.success() {
        return Err(format!("measured run {vars:?} failed ({status})"));
    }
    let json = fs::read_to_string(report).map_err(|e| format!("{}: {e}", report.display()))?;
    serde_json::from_str(&json).map_err(|e| format!("{}: {e}", report.display()))
}

/// Returns the failures.
fn print_table(report: &Report, baseline: Option<&Report>) -> Vec<String> {
    let refresh = report.refresh_interval_ms.map_or("unknown".into(), |ms| {
        format!("{ms:.1} ms ({:.0} Hz)", 1000.0 / ms)
    });
    let features = report.features.join(", ");
    let (os, profile, active) = (&report.os, &report.profile, report.window_active);
    println!(
        "\n{os} · {profile} · features: {features} · refresh {refresh} · window_active {active}"
    );
    println!(
        "metric (ms)                       n     p50     p95     max  budget  vs base  result"
    );
    let mut failures = Vec::new();
    for (id, s) in &report.metrics {
        let budget = budget(id, report.refresh_interval_ms);
        let base = baseline.and_then(|b| b.metrics.get(id));
        let failure = verdict(id, s, budget, base);
        let result = match &failure {
            Some(_) => "FAIL",
            None if budget.is_none() && !against_baseline(id) => "info",
            None => "PASS",
        };
        let budget = budget.map_or("-".into(), |b| format!("{b:.1}"));
        let delta = base.map_or("-".into(), |b| format!("{:+.1}", s.p50 - b.p50));
        let (n, p50, p95, max) = (s.n, s.p50, s.p95, s.max);
        println!("{id:<30}{n:>5}{p50:>8.1}{p95:>8.1}{max:>8.1}{budget:>8}{delta:>9}  {result}");
        failures.extend(failure);
    }
    failures
}

/// A deterministic gap of 20–60 ms for the `i`th key (SplitMix64 of `i`).
fn jitter(i: u64) -> Duration {
    let mut z = i.wrapping_add(1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    Duration::from_millis(20 + (z ^ (z >> 31)) % 41)
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

#[cfg(test)]
mod tests {
    use super::{Report, Stats, budget, jitter, refresh_mismatch, verdict};

    fn stats(p50: f64, p95: f64) -> Stats {
        Stats {
            n: 50,
            p50,
            p95,
            max: p95,
        }
    }

    #[test]
    fn percentiles_are_nearest_rank() {
        let mut samples: Vec<f64> = (1..=20).rev().map(f64::from).collect();
        let s = Stats::of(&mut samples);
        assert_eq!((s.n, s.p50, s.p95, s.max), (20, 10.0, 19.0, 20.0));
        assert_eq!(
            Stats::of(&mut [7.0]),
            Stats {
                n: 1,
                p50: 7.0,
                p95: 7.0,
                max: 7.0
            }
        );
    }

    #[test]
    fn the_key_budget_is_two_refresh_intervals() {
        let at_120_hz = budget("palette/key.to_present", Some(1000.0 / 120.0));
        assert!((at_120_hz.expect("has a budget") - 16.67).abs() < 0.01);
        assert!((budget("key.to_present", None).expect("60 Hz") - 33.33).abs() < 0.01);
        assert_eq!(budget("startup.first_frame", Some(8.3)), None);
        assert_eq!(budget("launcher/launcher.summon", Some(8.3)), Some(50.0));
    }

    #[test]
    fn a_metric_fails_over_budget_or_regressed_by_ten_percent_and_a_millisecond() {
        let id = "palette/key.to_present";
        assert!(verdict(id, &stats(8.0, 16.0), Some(16.7), None).is_none());
        assert!(verdict(id, &stats(8.0, 17.0), Some(16.7), None).is_some());
        let base = stats(10.0, 12.0);
        assert!(verdict(id, &stats(11.9, 13.0), None, Some(&base)).is_none());
        assert!(verdict(id, &stats(12.1, 13.0), None, Some(&base)).is_some());
        assert!(verdict(id, &stats(5.0, 6.0), None, Some(&base)).is_none());
        let slower = stats(20.0, 30.0);
        assert!(
            verdict("startup.main", &slower, None, Some(&base)).is_none(),
            "startup.main isn't judged against the baseline"
        );
        assert!(verdict("startup.first_frame", &slower, None, Some(&base)).is_some());
    }

    #[test]
    fn a_baseline_from_another_refresh_rate_is_not_compared() {
        let (at_60_hz, at_120_hz) = (Some(1000.0 / 60.0), Some(1000.0 / 120.0));
        assert_eq!(
            refresh_mismatch(at_60_hz, Some(16.68)),
            None,
            "59.95 Hz is 60"
        );
        assert_eq!(refresh_mismatch(None, None), None);
        let mismatch = refresh_mismatch(at_120_hz, at_60_hz).expect("120 Hz vs 60 Hz");
        let expected = "baseline recorded at 120 Hz, this run at 60 Hz: not compared";
        assert!(mismatch.starts_with(expected), "{mismatch}");
        assert!(refresh_mismatch(at_60_hz, None).is_some());
    }

    #[test]
    fn the_report_keeps_schema_1() {
        let mut report = Report::new();
        report
            .metrics
            .insert("startup.main".into(), stats(1.0, 2.0));
        report.refresh_interval_ms = Some(8.3);
        let json = serde_json::to_value(&report).expect("serializes");
        assert_eq!(json["schema"], 1);
        for key in [
            "os",
            "refresh_interval_ms",
            "profile",
            "features",
            "window_active",
        ] {
            assert!(json.get(key).is_some(), "missing {key}");
        }
        for key in ["n", "p50", "p95", "max"] {
            assert!(
                json["metrics"]["startup.main"].get(key).is_some(),
                "missing {key}"
            );
        }
        assert_eq!(
            serde_json::from_value::<Report>(json).expect("parses"),
            report
        );
    }

    #[test]
    fn key_gaps_are_jittered_between_20_and_60_ms() {
        let gaps: Vec<u128> = (0..200).map(|i| jitter(i).as_millis()).collect();
        assert!(gaps.iter().all(|gap| (20..=60).contains(gap)));
        assert!(gaps.iter().any(|gap| *gap < 30) && gaps.iter().any(|gap| *gap > 50));
    }
}
