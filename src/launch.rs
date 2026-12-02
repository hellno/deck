//! Launch options from the `APP_*` environment variables listed in `main.rs`.

use std::path::PathBuf;

use gpui_kit::Global;

use crate::theme::Appearance;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Home,
    Settings,
}

impl Page {
    pub const ALL: [Page; 2] = [Page::Home, Page::Settings];

    pub fn label(self) -> &'static str {
        match self {
            Page::Home => "Home",
            Page::Settings => "Settings",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|page| page.label().eq_ignore_ascii_case(name))
    }
}

/// A scripted interaction for `APP_PERF_SCENARIO`; each runs in `src/perf.rs`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scenario {
    Palette,
    #[cfg(feature = "launcher")]
    Launcher,
}

impl Scenario {
    /// What this build runs. A launcher build has no main window for the palette.
    #[cfg(not(feature = "launcher"))]
    pub const ALL: &[Scenario] = &[Scenario::Palette];
    #[cfg(feature = "launcher")]
    pub const ALL: &[Scenario] = &[Scenario::Launcher];

    pub fn name(self) -> &'static str {
        match self {
            Scenario::Palette => "palette",
            #[cfg(feature = "launcher")]
            Scenario::Launcher => "launcher",
        }
    }
}

/// `APP_PERF_*`: a measured run. Only a `--features perf` build accepts them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Perf {
    /// Unix nanoseconds when the harness spawned this process; turns on startup stamps.
    pub t0: Option<u128>,
    pub exit_after_first_frame: bool,
    pub scenario: Option<Scenario>,
    /// Where the JSON report goes; stdout if unset.
    pub report: Option<PathBuf>,
}

impl Perf {
    pub fn is_on(&self) -> bool {
        *self != Self::default()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Launch {
    pub dry_run: bool,
    pub page: Page,
    pub appearance: Option<Appearance>,
    pub fixtures: bool,
    pub perf: Perf,
    /// `APP_HOTKEY`; `None` is the launcher's default, ⌃⌥Space.
    #[cfg(feature = "launcher")]
    pub hotkey: Option<global_hotkey::hotkey::HotKey>,
}

impl Global for Launch {}

impl Launch {
    /// Read the `APP_*` variables. An unrecognized value is an error, not a silent default.
    pub fn from_env() -> Result<Self, String> {
        // Non-UTF-8 values become U+FFFD and then fail to parse, rather than being ignored.
        Self::from_vars(|key| std::env::var_os(key).map(|v| v.to_string_lossy().into_owned()))
    }

    fn from_vars(var: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let flag = |key: &str| match var(key) {
            None => Ok(false),
            Some(value) => match value.to_ascii_lowercase().as_str() {
                "" | "0" | "false" => Ok(false),
                "1" | "true" => Ok(true),
                _ => Err(format!("{key}={value:?}: expected 1 or 0")),
            },
        };
        let page = match var("APP_PAGE") {
            None => Page::default(),
            Some(value) => Page::parse(&value)
                .ok_or_else(|| format!("APP_PAGE={value:?}: expected home or settings"))?,
        };
        let appearance = match var("APP_APPEARANCE") {
            None => None,
            Some(value) => Some(Appearance::parse(&value).ok_or_else(|| {
                format!("APP_APPEARANCE={value:?}: expected system, light or dark")
            })?),
        };
        let hotkey = var("APP_HOTKEY");
        if !cfg!(feature = "launcher") && hotkey.is_some() {
            return Err(
                "APP_HOTKEY needs a launcher build: rebuild with --features launcher".into(),
            );
        }
        Ok(Self {
            dry_run: flag("APP_DRY_RUN")?,
            page,
            appearance,
            fixtures: flag("APP_FIXTURES")?,
            perf: perf(&var, cfg!(feature = "perf"))?,
            #[cfg(feature = "launcher")]
            hotkey: match hotkey {
                None => None,
                Some(value) => Some(value.parse().map_err(|_| {
                    format!("APP_HOTKEY={value:?}: expected keys like ctrl+alt+Space")
                })?),
            },
        })
    }

    /// A dry run leaves focus alone, except a measured one: GPUI throttles a window that
    /// isn't key, which would skew the numbers.
    pub fn takes_focus(&self) -> bool {
        !self.dry_run || self.perf.is_on()
    }
}

pub const PERF_VARS: [&str; 4] = [
    "APP_PERF_T0",
    "APP_PERF_EXIT",
    "APP_PERF_SCENARIO",
    "APP_PERF_REPORT",
];

/// `built` is whether this binary has the `perf` feature.
fn perf(var: &impl Fn(&str) -> Option<String>, built: bool) -> Result<Perf, String> {
    if !built && let Some(key) = PERF_VARS.into_iter().find(|key| var(key).is_some()) {
        return Err(format!(
            "{key} needs a perf build: rebuild with --features perf"
        ));
    }
    let t0 =
        match var("APP_PERF_T0") {
            None => None,
            Some(value) => Some(value.parse().map_err(|_| {
                format!("APP_PERF_T0={value:?}: expected unix time in nanoseconds")
            })?),
        };
    let exit_after_first_frame = match var("APP_PERF_EXIT").as_deref() {
        None => false,
        Some("first-frame") => true,
        Some(value) => return Err(format!("APP_PERF_EXIT={value:?}: expected first-frame")),
    };
    let scenario = match var("APP_PERF_SCENARIO") {
        None => None,
        Some(value) => Some(
            Scenario::ALL
                .iter()
                .copied()
                .find(|scenario| scenario.name() == value)
                .ok_or_else(|| {
                    let names: Vec<_> = Scenario::ALL.iter().map(|s| s.name()).collect();
                    let names = names.join(", ");
                    format!("APP_PERF_SCENARIO={value:?}: expected one of {names}")
                })?,
        ),
    };
    if exit_after_first_frame && scenario.is_some() {
        return Err(
            "APP_PERF_EXIT and APP_PERF_SCENARIO: set one; a scenario quits when done".into(),
        );
    }
    Ok(Perf {
        t0,
        exit_after_first_frame,
        scenario,
        report: var("APP_PERF_REPORT").map(PathBuf::from),
    })
}

#[cfg(test)]
mod tests {
    use super::{Launch, Page, Perf, Scenario};
    use crate::theme::Appearance;

    fn launch(vars: &[(&str, &str)]) -> Result<Launch, String> {
        Launch::from_vars(|key| {
            vars.iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| value.to_string())
        })
    }

    #[test]
    fn no_variables_means_a_normal_launch() {
        assert_eq!(launch(&[]), Ok(Launch::default()));
    }

    #[test]
    fn hooks_set_page_appearance_and_flags() {
        let launch = launch(&[
            ("APP_DRY_RUN", "1"),
            ("APP_PAGE", "settings"),
            ("APP_APPEARANCE", "dark"),
            ("APP_FIXTURES", "True"),
        ])
        .expect("valid hooks parse");
        assert!(launch.dry_run && launch.fixtures);
        assert_eq!(launch.page, Page::Settings);
        assert_eq!(launch.appearance, Some(Appearance::Dark));
    }

    #[test]
    fn unknown_values_are_errors() {
        // A mistyped dry-run flag must not silently fall back to the real settings file.
        assert!(launch(&[("APP_DRY_RUN", "yes")]).is_err());
        assert!(launch(&[("APP_PAGE", "inbox")]).is_err());
        assert!(launch(&[("APP_APPEARANCE", "sepia")]).is_err());
    }

    fn perf(vars: &[(&str, &str)], built: bool) -> Result<Perf, String> {
        super::perf(
            &|key: &str| {
                vars.iter()
                    .find(|(name, _)| *name == key)
                    .map(|(_, value)| value.to_string())
            },
            built,
        )
    }

    #[test]
    fn perf_variables_parse() {
        let scenario = Scenario::ALL[0];
        let run = perf(
            &[
                ("APP_PERF_T0", "1764590400000000000"),
                ("APP_PERF_SCENARIO", scenario.name()),
                ("APP_PERF_REPORT", "out.json"),
            ],
            true,
        )
        .expect("valid perf variables parse");
        assert_eq!(run.t0, Some(1_764_590_400_000_000_000));
        assert_eq!(run.scenario, Some(scenario));
        assert_eq!(
            run.report.as_deref(),
            Some(std::path::Path::new("out.json"))
        );
        let startup = perf(&[("APP_PERF_EXIT", "first-frame")], true).expect("parses");
        assert!(startup.exit_after_first_frame && startup.is_on());
        assert!(!perf(&[], true).expect("parses").is_on());
    }

    #[test]
    fn perf_variables_reject_unknown_values() {
        assert!(perf(&[("APP_PERF_T0", "soon")], true).is_err());
        assert!(perf(&[("APP_PERF_EXIT", "later")], true).is_err());
        assert!(perf(&[("APP_PERF_SCENARIO", "inbox")], true).is_err());
        let both = [
            ("APP_PERF_EXIT", "first-frame"),
            ("APP_PERF_SCENARIO", Scenario::ALL[0].name()),
        ];
        assert!(perf(&both, true).is_err());
    }

    #[cfg(feature = "launcher")]
    #[test]
    fn the_hotkey_parses_or_is_an_error() {
        let hotkey = launch(&[("APP_HOTKEY", "ctrl+alt+Space")])
            .expect("parses")
            .hotkey;
        assert_eq!(
            hotkey.map(|hotkey| hotkey.to_string()).as_deref(),
            Some("control+alt+Space")
        );
        assert!(launch(&[("APP_HOTKEY", "ctrl+alt+Nope")]).is_err());
    }

    #[test]
    fn perf_variables_need_a_perf_build() {
        let err = perf(&[("APP_PERF_REPORT", "out.json")], false).expect_err("not a perf build");
        assert!(err.contains("--features perf"), "{err}");
        assert_eq!(perf(&[], false), Ok(Perf::default()));
    }
}
