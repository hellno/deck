//! What the launcher lists and how a query scores a row. A fork replaces this file, keeping
//! the signatures of `root` and `score`; the panel (`view.rs`) and its wiring (`mod.rs`)
//! don't need to change.

use std::rc::Rc;

use gpui_kit::{App, ClipboardItem, SharedString, component::IconName};

use super::view::{Item, List, Run};
use crate::{APP_NAME, Launch, Page, theme::Appearance};

fn hide(run: impl Fn(&mut App) + 'static) -> Run {
    Run::Hide(Rc::new(run))
}

fn command(title: impl Into<SharedString>, icon: IconName, keywords: &'static str) -> Item {
    let (subtitle, accessory) = (APP_NAME.into(), "Command".into());
    Item {
        subtitle,
        accessory,
        keywords: keywords.into(),
        ..Item::new(title, icon)
    }
}

/// The list each summon starts on.
pub fn root(launch: &Launch) -> List {
    let (title, section) = (APP_NAME.into(), "Commands".into());
    List {
        title,
        section,
        items: items(launch),
    }
}

/// The root list's rows. `APP_FIXTURES=1` adds samples.
pub fn items(launch: &Launch) -> Vec<Item> {
    let open =
        |page: Page| hide(move |cx| super::hand_off(cx, move |shell, cx| shell.navigate(page, cx)));
    let version = concat!("Version ", env!("CARGO_PKG_VERSION"));
    let copy = hide(move |cx| cx.write_to_clipboard(ClipboardItem::new_string(version.into())));
    let mut items = vec![
        command("Open Settings", IconName::Settings, "preferences")
            .action("Open Settings", open(Page::Settings))
            .action("Open Home", open(Page::Home)),
        command("Appearance", IconName::Palette, "theme dark light")
            .action("Choose Appearance", Run::Push(Rc::new(appearance))),
        Item {
            subtitle: version.into(),
            ..command(format!("About {APP_NAME}"), IconName::Info, "")
        }
        .action("Copy Version", copy),
        command(format!("Quit {APP_NAME}"), IconName::Close, "exit")
            .action("Quit", hide(|cx| cx.quit())),
    ];
    if launch.fixtures {
        let samples = ["Quarterly report", "Design review", "Groceries"];
        items.extend(samples.map(|t| Item::new(t, IconName::File).action("Open", hide(|_| {}))));
    }
    items
}

fn appearance(cx: &mut App) -> List {
    let current = super::appearance(cx);
    let items = [IconName::Palette, IconName::Sun, IconName::Moon];
    let items = Appearance::ALL
        .into_iter()
        .zip(items)
        .map(|(appearance, icon)| {
            let label = appearance.label();
            let run = hide(move |cx| super::set_appearance(appearance, cx));
            let checked = appearance == current;
            Item {
                checked,
                ..Item::new(label, icon)
            }
            .action(format!("Use {label}"), run)
        });
    let (title, section) = ("Appearance".into(), "Theme".into());
    List {
        title,
        section,
        items: items.collect(),
    }
}

/// How well `query` matches `item`, higher is better; `None` leaves it out. A title prefix
/// beats word initials ("os" → Open Settings), which beat any subsequence, which beats a
/// keyword prefix.
pub fn score(query: &str, item: &Item) -> Option<u32> {
    let (query, title) = (query.trim(), &item.title);
    if starts_with(title, query) {
        Some(3)
    } else if initials(title, query) {
        Some(2)
    } else if subsequence(title, query) {
        Some(1)
    } else {
        item.keywords
            .split_whitespace()
            .any(|k| starts_with(k, query))
            .then_some(0)
    }
}

fn same(a: char, b: char) -> bool {
    a == b || a.to_lowercase().eq(b.to_lowercase())
}

fn starts_with(text: &str, query: &str) -> bool {
    let mut text = text.chars();
    query
        .chars()
        .all(|q| text.next().is_some_and(|t| same(t, q)))
}

/// The query is a run of word prefixes, in order: "os" and "opse" match "Open Settings".
fn initials(text: &str, query: &str) -> bool {
    let mut rest = query;
    for word in text.split(|c: char| !c.is_alphanumeric()) {
        let matched = word
            .chars()
            .zip(rest.chars())
            .take_while(|&(w, q)| same(w, q));
        rest = rest[matched.map(|(_, q)| q.len_utf8()).sum::<usize>()..].trim_start();
        if rest.is_empty() {
            return true;
        }
    }
    false
}

fn subsequence(text: &str, query: &str) -> bool {
    let mut text = text.chars();
    let mut query = query.chars().filter(|c| !c.is_whitespace());
    query.all(|q| text.any(|t| same(t, q)))
}

#[cfg(test)]
mod tests {
    use gpui_kit::component::IconName;

    use super::score;
    use crate::launcher::view::{Item, rank};

    fn ranked(titles: &[&str], keywords: &str, query: &str) -> Vec<String> {
        let mut items: Vec<_> = titles
            .iter()
            .map(|t| Item::new(*t, IconName::File))
            .collect();
        items[0].keywords = keywords.to_string().into();
        let titles = rank(&items, query)
            .into_iter()
            .map(|ix| items[ix].title.to_string());
        titles.collect()
    }

    #[test]
    fn a_prefix_beats_initials_beats_a_subsequence_beats_a_keyword() {
        let titles = ["Tools", "Open Settings", "Close Window", "Settings"];
        let tiers = ["Settings", "Open Settings", "Close Window", "Tools"];
        assert_eq!(ranked(&titles, "settings", "se"), tiers);
        assert_eq!(ranked(&titles, "", "SETT"), ["Settings", "Open Settings"]);
        let open_settings = Item::new("Open Settings", IconName::Settings);
        assert_eq!(score("os", &open_settings), Some(2), "initials");
        assert_eq!(score("o s", &open_settings), Some(2), "initials");
    }

    #[test]
    fn ties_keep_their_order_and_a_miss_is_left_out() {
        let titles = ["Beta", "Alpha", "Banana"];
        assert_eq!(ranked(&titles, "", ""), titles);
        assert_eq!(ranked(&titles, "", "b"), ["Beta", "Banana"]);
        assert!(ranked(&titles, "", "zz").is_empty());
    }
}
