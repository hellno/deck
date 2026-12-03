//! The panel: its rows (`Item`, `List`, `Run`), search field, list, bottom bar, ⌘K action
//! panel and the Esc ladder. What it lists, and how a query scores a row, comes from
//! `items.rs`.

use std::{cmp::Reverse, ops::Range, rc::Rc};

use gpui_kit::{
    AnyElement, App, Context, Div, Entity, FocusHandle, FontWeight, KeyBinding, Pixels,
    ScrollStrategy, SharedString, Size, Stateful, Subscription, UniformListScrollHandle, Window,
    component::{
        ActiveTheme as _, FocusTrapElement as _, Icon, IconName,
        command::{Command, CommandItem, CommandState},
        h_flex,
        input::{Input, InputEvent, InputState},
        v_flex,
    },
    div,
    prelude::*,
    px, size, uniform_list,
};

use super::items;
use crate::TogglePalette;

pub const SIZE: Size<Pixels> = size(px(750.0), px(475.0));
const RADIUS: Pixels = px(12.0);
const PADDING: Pixels = px(16.0);
const SEARCH_HEIGHT: Pixels = px(56.0);
const SEARCH_TEXT: Pixels = px(18.0);
const SECTION_HEIGHT: Pixels = px(28.0);
const SECTION_TEXT: Pixels = px(12.0);
const ROW_HEIGHT: Pixels = px(40.0);
const ICON: Pixels = px(20.0);
const ICON_GAP: Pixels = px(12.0);
const TITLE_TEXT: Pixels = px(14.0);
const ACCESSORY_TEXT: Pixels = px(13.0);
/// The selection's inset from the panel's edges, and its corner radius.
const INSET: Pixels = px(8.0);
const BAR_HEIGHT: Pixels = px(40.0);
const ACTIONS_WIDTH: Pixels = px(320.0);
/// The keys shown next to an item's first and second action.
const ACTION_KEYS: [&[&str]; 2] = [&["↵"], &["⌘", "↵"]];

const CONTEXT: &str = "Launcher";

gpui_kit::actions!(launcher, [SelectPrevious, SelectNext, Back]);

/// Runs the selected item's action at this index.
#[derive(Clone, Debug, PartialEq, gpui_kit::Action)]
#[action(namespace = launcher, no_json)]
struct RunAction(usize);

/// Call once. ⌘K is the app's `TogglePalette` shortcut.
pub fn bind_keys(cx: &mut App) {
    let secondary_enter = if cfg!(target_os = "macos") {
        "cmd-enter"
    } else {
        "ctrl-enter"
    };
    cx.bind_keys([
        KeyBinding::new("up", SelectPrevious, Some(CONTEXT)),
        KeyBinding::new("ctrl-p", SelectPrevious, Some(CONTEXT)),
        KeyBinding::new("down", SelectNext, Some(CONTEXT)),
        KeyBinding::new("ctrl-n", SelectNext, Some(CONTEXT)),
        KeyBinding::new("enter", RunAction(0), Some(CONTEXT)),
        KeyBinding::new(secondary_enter, RunAction(1), Some(CONTEXT)),
        KeyBinding::new("escape", Back, Some(CONTEXT)),
    ]);
}

/// A row. The selection follows `id` (the title, unless set) while the query changes.
pub struct Item {
    pub id: SharedString,
    pub title: SharedString,
    pub subtitle: SharedString,
    pub accessory: SharedString,
    pub icon: IconName,
    /// Space-separated words a query also matches.
    pub keywords: SharedString,
    pub checked: bool,
    /// ↵ runs the first, ⌘↵ the second; ⌘K lists them all.
    pub actions: Vec<(SharedString, Run)>,
}

#[derive(Clone)]
pub enum Run {
    /// Hides the panel, then runs.
    Hide(Rc<dyn Fn(&mut App)>),
    /// Shows another list; Esc comes back.
    Push(Rc<dyn Fn(&mut App) -> List>),
}

/// The root list, or one an action pushed: `title` in the bottom bar, `section` above the rows.
pub struct List {
    pub title: SharedString,
    pub section: SharedString,
    pub items: Vec<Item>,
}

impl Item {
    pub fn new(title: impl Into<SharedString>, icon: IconName) -> Self {
        let title = title.into();
        Self {
            id: title.clone(),
            title,
            subtitle: SharedString::default(),
            accessory: SharedString::default(),
            icon,
            keywords: SharedString::default(),
            checked: false,
            actions: Vec::new(),
        }
    }

    pub fn action(mut self, title: impl Into<SharedString>, run: Run) -> Self {
        self.actions.push((title.into(), run));
        self
    }
}

/// Indices of the items `query` matches (`items::score`), best first; ties keep their order
/// in `items`.
pub fn rank(items: &[Item], query: &str) -> Vec<usize> {
    let scored = items.iter().enumerate();
    let mut ranked: Vec<_> = scored
        .filter_map(|(ix, it)| Some((items::score(query, it)?, ix)))
        .collect();
    ranked.sort_by_key(|&(score, _)| Reverse(score));
    ranked.into_iter().map(|(_, ix)| ix).collect()
}

pub struct LauncherView {
    input: Entity<InputState>,
    /// The root list first; an action pushes, Esc pops.
    stack: Vec<Level>,
    scroll: UniformListScrollHandle,
    /// The ⌘K action panel and the focus trap around it.
    actions: Option<(Entity<CommandState>, FocusHandle)>,
    _subscriptions: [Subscription; 2],
}

struct Level {
    list: List,
    /// Indices into `list.items` that match the query, best first.
    ranked: Vec<usize>,
    /// Index into `ranked`.
    selected: usize,
}

impl LauncherView {
    pub fn new(list: List, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search for commands…"));
        input.update(cx, |input, cx| input.focus(window, cx));
        let typed = cx.subscribe(&input, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.rerank(cx);
            }
        });
        // Another app or window took the keyboard. Removing the window doesn't trigger this.
        let blurred = cx.observe_window_activation(window, |_, window, cx| {
            if !window.is_window_active() {
                let panel = window.window_handle();
                cx.defer(move |cx| drop(panel.update(cx, |_, window, _| window.remove_window())));
            }
        });
        let mut this = Self {
            input,
            stack: Vec::new(),
            scroll: UniformListScrollHandle::new(),
            actions: None,
            _subscriptions: [typed, blurred],
        };
        this.push(list, window, cx);
        this
    }

    fn level(&self) -> &Level {
        self.stack.last().expect("the root list stays")
    }

    fn selected(&self) -> Option<&Item> {
        let level = self.level();
        Some(&level.list.items[*level.ranked.get(level.selected)?])
    }

    fn push(&mut self, list: List, window: &mut Window, cx: &mut Context<Self>) {
        let (ranked, selected) = (Vec::new(), 0);
        self.stack.push(Level {
            list,
            ranked,
            selected,
        });
        self.clear_query(window, cx);
    }

    fn clear_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A programmatic write emits no `Change`.
        self.input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.rerank(cx);
    }

    /// Filters for the query, keeping the selected item if it still matches.
    fn rerank(&mut self, cx: &mut Context<Self>) {
        let query = self.input.read(cx).value();
        let level = self.stack.last_mut().expect("the root list stays");
        let items = &level.list.items;
        let selected = level.ranked.get(level.selected).map(|&ix| &items[ix].id);
        let ranked = rank(items, &query);
        let row = ranked
            .iter()
            .position(|&ix| Some(&items[ix].id) == selected);
        level.ranked = ranked;
        self.select(row.unwrap_or(0), cx);
    }

    fn select(&mut self, row: usize, cx: &mut Context<Self>) {
        let level = self.stack.last_mut().expect("the root list stays");
        level.selected = row.min(level.ranked.len().saturating_sub(1));
        self.scroll
            .scroll_to_item(level.selected, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn run(&mut self, action: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.close_actions(window, cx);
        let item = self.selected().and_then(|item| item.actions.get(action));
        match item.map(|(_, run)| run.clone()) {
            Some(Run::Push(list)) => self.push(list(cx), window, cx),
            Some(Run::Hide(run)) => {
                window.remove_window();
                // Once the panel is gone, so it doesn't cover what `run` opens.
                cx.defer(move |cx| run(cx));
            }
            None => {}
        }
    }

    /// A click selects; a click on the selected row runs it. While ⌘K is open, nothing.
    fn click(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.actions.is_some() {
            return;
        }
        if self.level().selected == row {
            self.run(0, window, cx);
        } else {
            self.select(row, cx);
        }
    }

    /// The back chevron pops the list, whatever the query. While ⌘K is open, nothing.
    fn click_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.actions.is_none() && self.stack.len() > 1 {
            self.pop(window, cx);
        }
    }

    fn pop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.stack.pop();
        self.clear_query(window, cx);
    }

    /// Esc closes the action panel, else clears the query, else pops the list, else hides.
    fn back(&mut self, _: &Back, window: &mut Window, cx: &mut Context<Self>) {
        if self.actions.is_some() {
            self.close_actions(window, cx);
        } else if !self.input.read(cx).value().is_empty() {
            self.clear_query(window, cx);
        } else if self.stack.len() > 1 {
            self.pop(window, cx);
        } else {
            window.remove_window();
        }
    }

    fn toggle_actions(&mut self, _: &TogglePalette, window: &mut Window, cx: &mut Context<Self>) {
        if self.actions.is_some() || self.selected().is_none() {
            return self.close_actions(window, cx);
        }
        let state = cx.new(|cx| CommandState::new(window, cx));
        state.update(cx, |state, cx| state.focus(window, cx));
        self.actions = Some((state, cx.focus_handle()));
        cx.notify();
    }

    fn close_actions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.actions.take().is_some() {
            self.input.update(cx, |input, cx| input.focus(window, cx));
            cx.notify();
        }
    }

    fn render_rows(
        &mut self,
        rows: Range<usize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Stateful<Div>> {
        let (level, theme) = (self.level(), cx.theme());
        let muted = |size, text: &SharedString| {
            div()
                .text_size(size)
                .text_color(theme.muted_foreground)
                .child(text.clone())
        };
        rows.map(|row| {
            let item = &level.list.items[level.ranked[row]];
            h_flex()
                .id(row)
                .h(ROW_HEIGHT)
                .w_full()
                .px(INSET)
                .gap(ICON_GAP)
                .rounded(INSET)
                .text_size(TITLE_TEXT)
                .when(row == level.selected, |this| this.bg(theme.secondary))
                .child(Icon::new(item.icon.clone()).size(ICON))
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .child(item.title.clone()),
                )
                .child(muted(TITLE_TEXT, &item.subtitle).flex_1())
                .child(muted(ACCESSORY_TEXT, &item.accessory))
                .when(item.checked, |this| this.child(Icon::new(IconName::Check)))
                .on_click(cx.listener(move |this, _, window, cx| this.click(row, window, cx)))
        })
        .collect()
    }

    fn render_bar(&self, cx: &App) -> Div {
        let theme = cx.theme();
        let primary = self.selected().and_then(|item| item.actions.first());
        band(BAR_HEIGHT, cx)
            .gap_1()
            .border_t_1()
            .text_size(ACCESSORY_TEXT)
            .child(div().flex_1().child(self.level().list.title.clone()))
            .when_some(primary, |this, (title, _)| {
                let title = div().text_color(theme.foreground).child(title.clone());
                let rule = div().w_px().h(px(16.0)).mx_2().bg(theme.border);
                this.child(title).child(keycap("↵", cx)).child(rule)
            })
            .child("Actions")
            .children(["⌘", "K"].map(|key| keycap(key, cx)))
    }

    fn render_actions(
        &self,
        state: &Entity<CommandState>,
        trap: &FocusHandle,
        cx: &Context<Self>,
    ) -> AnyElement {
        let actions = self
            .selected()
            .map(|item| &item.actions[..])
            .unwrap_or_default();
        let rows = actions.iter().enumerate().map(|(ix, (title, _))| {
            let (label, keys) = (
                title.clone(),
                ACTION_KEYS.get(ix).copied().unwrap_or_default(),
            );
            CommandItem::new().label(title.clone()).child(move |_, cx| {
                let keys = keys.iter().map(|key| keycap(key, cx));
                h_flex()
                    .flex_1()
                    .gap_1()
                    .child(div().flex_1().child(label.clone()))
                    .children(keys)
            })
        });
        let view = cx.entity().downgrade();
        let command = Command::new(state)
            .placeholder("Search for actions…")
            .items(rows)
            .on_confirm(move |ix, window, cx| {
                drop(view.update(cx, |this, cx| this.run(ix.row, window, cx)))
            });
        div()
            .absolute()
            .right(INSET)
            .bottom(BAR_HEIGHT)
            .w(ACTIONS_WIDTH)
            .rounded(cx.theme().radius_lg)
            .shadow_lg()
            .child(command)
            .focus_trap("launcher-actions", trap)
            .into_any_element()
    }
}

/// A full-width strip: the search field, the section label, the bottom bar.
fn band(height: Pixels, cx: &App) -> Div {
    let theme = cx.theme();
    h_flex()
        .h(height)
        .flex_none()
        .px(PADDING)
        .border_color(theme.border)
        .text_color(theme.muted_foreground)
}

fn keycap(key: &'static str, cx: &App) -> Div {
    div()
        .min_w(ICON)
        .px_1()
        .rounded(px(4.0))
        .bg(cx.theme().secondary_active)
        .text_center()
        .child(key)
}

impl Render for LauncherView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(feature = "perf")]
        crate::perf::rendered(_window, cx);
        let level = self.level();
        let rows = uniform_list("rows", level.ranked.len(), cx.processor(Self::render_rows));
        // A search glyph at the root, the back chevron in a pushed list: the same slot, so the
        // field doesn't move. A plain div, not a `Button`: a button takes focus on click, and
        // typing must stay in the search field. The negative margin lines the glyph up with
        // the row icons.
        let (pushed, hover) = (self.stack.len() > 1, cx.theme().secondary);
        let glyph = if pushed {
            IconName::ChevronLeft
        } else {
            IconName::Search
        };
        let back = div()
            .id("back")
            .ml(px(-4.0))
            .p_1()
            .rounded(px(6.0))
            .child(Icon::new(glyph).size(ICON))
            .when(pushed, |this| {
                this.hover(move |this| this.bg(hover))
                    .on_click(cx.listener(|this, _, window, cx| this.click_back(window, cx)))
            });
        let search = band(SEARCH_HEIGHT, cx).border_b_1().child(back).child(
            Input::new(&self.input)
                .appearance(false)
                .text_size(SEARCH_TEXT),
        );
        let section = band(SECTION_HEIGHT, cx)
            .text_size(SECTION_TEXT)
            .child(level.list.section.clone());
        let actions = self
            .actions
            .as_ref()
            .map(|(state, trap)| self.render_actions(state, trap, cx));
        v_flex()
            .size_full()
            .rounded(RADIUS)
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .key_context(CONTEXT)
            // While ⌘K is open, the keys it doesn't handle (⌃N/⌃P, ⌘↵) leave the list alone.
            .on_action(cx.listener(|this, _: &SelectPrevious, _, cx| {
                if this.actions.is_none() {
                    this.select(this.level().selected.saturating_sub(1), cx);
                }
            }))
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| {
                if this.actions.is_none() {
                    this.select(this.level().selected + 1, cx);
                }
            }))
            .on_action(cx.listener(|this, action: &RunAction, window, cx| {
                if this.actions.is_none() {
                    this.run(action.0, window, cx);
                }
            }))
            .on_action(cx.listener(Self::back))
            .on_action(cx.listener(Self::toggle_actions))
            .child(search)
            .child(section)
            .child(rows.flex_1().px(INSET).track_scroll(&self.scroll))
            .child(self.render_bar(cx))
            .children(actions)
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc};

    use gpui_kit::{
        AnyWindowHandle, AppContext as _, Entity, TestAppContext, component::IconName,
        test::TestWindowExt as _,
    };

    use super::{Item, LauncherView, List, Run, rank};

    type Panel = (AnyWindowHandle, Entity<LauncherView>);

    fn list(n: usize) -> List {
        let items = (0..n).map(|i| Item::new(format!("Item {i}"), IconName::File));
        List {
            title: "Test".into(),
            section: "Items".into(),
            items: items.collect(),
        }
    }

    /// `n` rows; each pushes three rows on ↵ and sets `ran` on ⌘↵.
    fn open(cx: &mut TestAppContext, n: usize, ran: &Rc<Cell<bool>>) -> Panel {
        let ran = ran.clone();
        let (push, hide) = (
            Run::Push(Rc::new(|_| list(3))),
            Run::Hide(Rc::new(move |_| ran.set(true))),
        );
        let mut root = list(n);
        for item in &mut root.items {
            item.actions = vec![("Open".into(), push.clone()), ("Run".into(), hide.clone())];
        }
        let opened = cx.update(|cx| {
            crate::init(cx);
            super::bind_keys(cx);
            gpui_kit::open_window(Default::default(), cx, |window, cx| {
                cx.new(|cx| LauncherView::new(root, window, cx))
            })
        });
        opened.expect("open a window")
    }

    /// Types (`type …`), clicks the back chevron (`click back`) or a row (`click <row>`), or
    /// presses `keys`, then shows: rows, list depth, selected title, query, and whether ⌘K is
    /// open.
    fn step(cx: &mut TestAppContext, (window, view): &Panel, keys: &str) -> String {
        let pressed = cx.update_window(*window, |_, window, cx| {
            window.render_frame(cx);
            if let Some(text) = keys.strip_prefix("type ") {
                window.input(text, cx);
            } else if keys == "click back" {
                view.update(cx, |view, cx| view.click_back(window, cx));
            } else if let Some(row) = keys.strip_prefix("click ") {
                let row = row.parse().expect("a row number");
                view.update(cx, |view, cx| view.click(row, window, cx));
            } else {
                keys.split_whitespace()
                    .for_each(|key| window.press(key, cx));
            }
        });
        pressed.expect("the panel is open");
        cx.run_until_parked();
        view.read_with(cx, |view, cx| {
            let (rows, depth) = (view.level().ranked.len(), view.stack.len());
            let title = view.selected().map_or("", |item| item.title.as_ref());
            let query = view.input.read(cx).value();
            let actions = if view.actions.is_some() { " ⌘K" } else { "" };
            format!("{rows} {depth} {title} {query:?}{actions}")
        })
    }

    #[gpui_kit::test]
    fn keys_filter_select_push_and_back_out(cx: &mut TestAppContext) {
        let ran = Rc::new(Cell::new(false));
        let panel = open(cx, 100, &ran);
        // "Item 4" and "Item 40"–"Item 49" by prefix, then the other titles with a 4.
        assert_eq!(step(cx, &panel, "type item 4"), r#"19 1 Item 4 "item 4""#);
        assert_eq!(
            step(cx, &panel, "down backspace"),
            r#"100 1 Item 40 "item ""#
        );
        assert_eq!(step(cx, &panel, "enter"), r#"3 2 Item 0 """#);
        assert_eq!(step(cx, &panel, "secondary-k"), r#"3 2 Item 0 "" ⌘K"#);
        let under_actions = [
            "ctrl-n",
            "ctrl-p",
            "secondary-enter",
            "click 1",
            "click 0",
            "click back",
        ];
        for keys in under_actions {
            let under = step(cx, &panel, keys);
            assert_eq!(
                under, r#"3 2 Item 0 "" ⌘K"#,
                "{keys} reached the list under ⌘K"
            );
        }
        assert_eq!(
            step(cx, &panel, "escape"),
            r#"3 2 Item 0 """#,
            "Esc closes only ⌘K"
        );
        assert_eq!(step(cx, &panel, "escape"), r#"100 1 Item 40 """#);
        assert_eq!(step(cx, &panel, "ctrl-n"), r#"100 1 Item 41 """#);
        step(cx, &panel, "secondary-enter");
        assert!(ran.get(), "⌘↵ runs the second action");
        assert!(
            cx.update_window(panel.0, |_, _, _| ()).is_err(),
            "and hides the panel"
        );
    }

    #[gpui_kit::test]
    fn the_back_chevron_pops_whatever_the_query(cx: &mut TestAppContext) {
        let panel = open(cx, 100, &Rc::default());
        assert_eq!(step(cx, &panel, "down enter"), r#"3 2 Item 0 """#);
        assert_eq!(step(cx, &panel, "type 2"), r#"1 2 Item 2 "2""#);
        assert_eq!(step(cx, &panel, "click back"), r#"100 1 Item 1 """#);
        assert_eq!(
            step(cx, &panel, "click back"),
            r#"100 1 Item 1 """#,
            "the root list stays"
        );
    }

    #[test]
    fn rank_keeps_ties_in_their_order() {
        let items: Vec<_> = (0..3).map(|_| Item::new("Item", IconName::File)).collect();
        assert_eq!(rank(&items, "Item"), [0, 1, 2]);
    }

    /// `just perf-launcher` waits for a frame after every key, and its next round needs an open
    /// panel with an empty query.
    #[cfg(feature = "perf")]
    #[gpui_kit::test]
    fn the_perf_round_changes_the_panel_on_every_key(cx: &mut TestAppContext) {
        let panel = open(cx, 1000, &Rc::default());
        let mut last = step(cx, &panel, "");
        for key in crate::perf::LAUNCHER_KEYS.split(' ') {
            let now = step(cx, &panel, key);
            assert_ne!(now, last, "{key}");
            last = now;
        }
        assert_eq!(last, r#"1000 1 Item 42 """#);
    }
}
