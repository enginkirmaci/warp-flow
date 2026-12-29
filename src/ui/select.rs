//! The app's select: a `.field`-shaped trigger and the list it opens.
//!
//! Three step fields are picked rather than typed — the harness a step runs on,
//! one of that harness's models, one of that model's efforts. They are what the
//! door publishes (`core::door::read_catalog`), so a field offering them as a
//! list of names cannot be given a name that does not exist, and the empty
//! choice carries a meaning of its own (the engine's choice, the harness's
//! first model, the model's default effort) instead of being a blank box.
//!
//! The trigger is the family's `.field` box, so a select sits in a form beside
//! the text fields without a second look. The list is deliberately not a child
//! of the row: a catalog long enough to matter would be clipped by the form's
//! scroll container and could not open past the pane's edge. So the row reports
//! where its trigger was drawn ([`Anchors`]) and the caller renders [`panel`]
//! once, as the last child of the pane that owns the form — a window-sized
//! catcher with the card anchored under the trigger in window coordinates. That
//! is the family's menu pattern: the catcher makes a click anywhere else
//! dismiss the list, and `anchored` keeps a long list on screen.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Bounds, ClickEvent, FocusHandle, KeyDownEvent, Pixels, Role, SharedString,
    Window, anchored, div, point, px,
};
use gpui_kit::TestSupportExt as _;
use gpui_kit::base::ElementExt as _;
use warpui_kit_core::A11y as _;
use warpui_kit_core::{icon, shell};

use crate::theme;

/// The open list's narrowest width: the trigger's own width when it is wider,
/// so a model key and the harness beside it still fit.
const PANEL_MIN_WIDTH: f32 = 300.;

/// The open list's ceiling before it scrolls, so the rows under it stay
/// reachable with the list open.
const PANEL_MAX_HEIGHT: f32 = 320.;

/// A form row's own vertical padding around the field.
const ROW_PADDING_Y: f32 = 6.;

/// A pick: the value a row writes back to the caller that opened the list.
pub type PickFn = Rc<dyn Fn(&str, &mut Window, &mut App)>;

/// A dismissal: the caller closes the list it opened.
pub type DismissFn = Rc<dyn Fn(&mut App)>;

/// One row the list offers: the value the graph would carry, and how it reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    /// The value a pick writes: a harness id, a model key, an effort variant.
    pub value: String,
    /// The row's label. A harness id or a model key is its own label.
    pub label: String,
    /// A quiet word after the label: the harness a model belongs to, or a
    /// harness's long name beside its id.
    pub hint: Option<String>,
}

impl Choice {
    /// A choice whose label is its value.
    pub fn new(value: &str) -> Self {
        Self {
            value: value.to_owned(),
            label: value.to_owned(),
            hint: None,
        }
    }

    /// The same choice with a quiet word after the label.
    pub fn with_hint(mut self, hint: Option<String>) -> Self {
        self.hint = hint;
        self
    }
}

/// What one select draws: its label, its value, and what it offers.
pub struct Select<'a> {
    /// The selector base. The trigger answers to `id`, a row to `id-<value>`
    /// and the clear row to `id-clear`, so a probe reaches any of them by name.
    pub id: &'a str,
    /// The row's label in the form.
    pub label: &'a str,
    /// What the graph holds, shown in the trigger.
    pub value: Option<String>,
    /// The trigger's text when nothing is picked, which is what the empty
    /// choice means: "The engine's choice", "The harness's first".
    pub unset: &'a str,
    /// The rows after it, in the door's order.
    pub choices: Vec<Choice>,
    /// One line above the rows. A list that is empty, or that waits on another
    /// field, says so here instead of showing nothing.
    pub note: Option<String>,
    /// Whether the list is showing.
    pub open: bool,
}

/// Where an open select's trigger was drawn, in window pixels.
///
/// The list is rendered by the pane rather than by the row, so the row has to
/// report its own geometry. It is a `Cell` because prepaint is where bounds are
/// known and it hands out `&`, and it is keyed by the field because all three
/// triggers prepaint in the same frame.
/// One trigger's drawn position: the field's selector base and where it was.
type Slot = (String, Bounds<Pixels>);

#[derive(Default)]
struct AnchorState {
    slots: Vec<Slot>,
    /// Roving keyboard cursor for an open select (`0` is the clear row, then
    /// `1..=choices.len()` in choice order). Kept beside the trigger bounds so
    /// `row` and the separately rendered `panel` share it without changing
    /// either's public signature or adding global state.
    cursors: Vec<(String, usize)>,
    /// Programmatic focus handle for the open list, created lazily by the
    /// first keyboard event so no new handle is minted per frame.
    panel_focus: Vec<(String, FocusHandle)>,
    /// The trigger's handle, so Escape or a pick on the list can return focus
    /// to the trigger even when the list opened from a mouse click.
    trigger_focus: Vec<(String, FocusHandle)>,
}

#[derive(Clone, Default)]
pub struct Anchors(Rc<RefCell<AnchorState>>);

impl Anchors {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record `id`'s trigger bounds, as its prepaint does.
    ///
    /// Every field keeps its own slot: all three triggers prepaint in one
    /// frame, and the last one to prepaint is not the one whose list is open.
    fn set(&self, id: &str, bounds: Bounds<Pixels>) {
        let mut state = self.0.borrow_mut();
        match state.slots.iter_mut().find(|(slot, _)| slot == id) {
            Some((_, slot)) => *slot = bounds,
            None => state.slots.push((id.to_owned(), bounds)),
        }
    }

    /// Where `id`'s trigger was last drawn.
    pub fn bounds_of(&self, id: &str) -> Option<Bounds<Pixels>> {
        self.0
            .borrow()
            .slots
            .iter()
            .find(|(slot, _)| slot == id)
            .map(|(_, bounds)| *bounds)
    }

    fn cursor_of(&self, id: &str) -> Option<usize> {
        self.0
            .borrow()
            .cursors
            .iter()
            .find(|(key, _)| key == id)
            .map(|(_, cursor)| *cursor)
    }

    fn set_cursor(&self, id: &str, cursor: usize) {
        let mut state = self.0.borrow_mut();
        match state.cursors.iter_mut().find(|(key, _)| key == id) {
            Some((_, slot)) => *slot = cursor,
            None => state.cursors.push((id.to_owned(), cursor)),
        }
    }

    fn panel_focus(&self, id: &str) -> Option<FocusHandle> {
        self.0
            .borrow()
            .panel_focus
            .iter()
            .find(|(key, _)| key == id)
            .map(|(_, handle)| handle.clone())
    }

    fn panel_focus_or_insert(&self, id: &str, cx: &mut App) -> FocusHandle {
        if let Some(handle) = self.panel_focus(id) {
            return handle;
        }
        let handle = cx.focus_handle();
        self.0
            .borrow_mut()
            .panel_focus
            .push((id.to_owned(), handle.clone()));
        handle
    }

    fn record_trigger_focus(&self, id: &str, focus: &FocusHandle) {
        let mut state = self.0.borrow_mut();
        match state.trigger_focus.iter_mut().find(|(key, _)| key == id) {
            Some((_, slot)) => *slot = focus.clone(),
            None => state.trigger_focus.push((id.to_owned(), focus.clone())),
        }
    }

    fn trigger_focus(&self, id: &str) -> Option<FocusHandle> {
        self.0
            .borrow()
            .trigger_focus
            .iter()
            .find(|(key, _)| key == id)
            .map(|(_, handle)| handle.clone())
    }
}

/// The cursor row when a list opens: the picked choice, or the clear row when
/// nothing is picked. Slot `0` is always the clear row.
fn initial_cursor(value: Option<&str>, choices: &[Choice]) -> usize {
    match value {
        None => 0,
        Some(value) => choices
            .iter()
            .position(|choice| choice.value == value)
            .map_or(0, |index| index + 1),
    }
}

/// Move the roving cursor for a navigation key, wrapping at either end.
fn move_cursor(cursor: usize, count: usize, key: &str) -> Option<usize> {
    if count == 0 {
        return None;
    }
    let cursor = cursor.min(count - 1);
    match key {
        "down" | "arrowdown" => Some((cursor + 1) % count),
        "up" | "arrowup" => Some(if cursor == 0 { count - 1 } else { cursor - 1 }),
        "home" => Some(0),
        "end" => Some(count - 1),
        _ => None,
    }
}

/// The value the row at `cursor` picks (`""` clears the field).
fn cursor_value(cursor: usize, choices: &[Choice]) -> String {
    if cursor == 0 {
        String::new()
    } else {
        choices
            .get(cursor - 1)
            .map(|choice| choice.value.clone())
            .unwrap_or_default()
    }
}

fn is_open_key(key: &str) -> bool {
    matches!(
        key,
        "enter" | "space" | " " | "down" | "arrowdown" | "up" | "arrowup"
    )
}

/// One field of the form: its label, its trigger, and the click that opens it.
///
/// `label_width` is the form's own label column, so a select lines up with the
/// text fields around it. `on_toggle` opens or closes the list and `on_dismiss`
/// closes it from Escape.
pub fn row(
    select: &Select<'_>,
    label_width: f32,
    anchors: &Anchors,
    focus: &FocusHandle,
    on_toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_dismiss: impl Fn(&mut App) + 'static,
    window: &Window,
) -> AnyElement {
    let id = select.id;
    let measured = anchors.clone();
    let measured_id = id.to_owned();
    let value = select.value.clone();
    let open = select.open;
    let count = select.choices.len() + 1;
    let initial = initial_cursor(select.value.as_deref(), &select.choices);
    anchors.record_trigger_focus(id, focus);

    // `cx.focus_handle()` defaults to `tab_stop(false)`, which overrides an
    // element's `.tab_index(0)`; turn the caller's handle into a real tab stop.
    let tab_focus = focus.clone().tab_index(0).tab_stop(true);
    let click_toggle = Rc::new(on_toggle);
    let key_toggle = Rc::clone(&click_toggle);
    let key_dismiss = Rc::new(on_dismiss);
    let dismiss_on_escape = Rc::clone(&key_dismiss);
    let key_anchors = anchors.clone();
    let key_id = id.to_owned();
    let trigger_focus = focus.clone();

    // the id becomes the box's element id (and its debug selector), which the
    // kit takes as an owned name
    let trigger = warpui_kit_core::field::boxed(
        SharedString::from(id.to_owned()),
        &tab_focus,
        window,
        shell::field_height(),
    )
    .tab_index(0)
    .cursor_pointer()
    .a11y_button(format!(
        "{}: {}",
        select.label,
        value.as_deref().unwrap_or(select.unset)
    ))
    .aria_expanded(open)
    .on_click(move |event, window, cx| click_toggle(event, window, cx))
    .on_key_down(move |event: &KeyDownEvent, window, cx| {
        let key = event.keystroke.key.as_str();
        if key == "escape" {
            if open {
                dismiss_on_escape(cx);
                window.focus(&trigger_focus, cx);
                cx.stop_propagation();
            }
            return;
        }
        if !open {
            if is_open_key(key) {
                key_anchors.set_cursor(&key_id, initial);
                key_toggle(&ClickEvent::default(), window, cx);
                let panel_focus = key_anchors.panel_focus_or_insert(&key_id, cx);
                window.focus(&panel_focus, cx);
                window.refresh();
                cx.stop_propagation();
            }
            return;
        }
        if let Some(next) = move_cursor(
            key_anchors
                .cursor_of(&key_id)
                .unwrap_or(initial)
                .min(count - 1),
            count,
            key,
        ) {
            key_anchors.set_cursor(&key_id, next);
            let panel_focus = key_anchors.panel_focus_or_insert(&key_id, cx);
            window.focus(&panel_focus, cx);
            window.refresh();
            cx.stop_propagation();
        } else if matches!(key, "enter" | "space" | " ") {
            // While open and still focused on the trigger (for example after a
            // mouse open), Enter/Space toggles the list closed.
            key_toggle(&ClickEvent::default(), window, cx);
            cx.stop_propagation();
        }
    })
    .child(
        div()
            .flex_1()
            .min_w_0()
            .truncate()
            .font_family(theme::code_font())
            .text_size(px(theme::font_mono_meta()))
            .when(value.is_none(), |text| text.text_color(theme::text_muted()))
            .child(match value {
                Some(value) => value,
                None => select.unset.to_owned(),
            }),
    )
    .child(icon(
        if open {
            "icons/icon-chevron-up.svg"
        } else {
            "icons/icon-chevron-down.svg"
        },
        px(theme::icon_small()),
        theme::text_muted(),
    ));

    div()
        .debug_selector({
            let selector = format!("{id}-row");
            move || selector.clone()
        })
        .flex()
        .items_center()
        .gap(px(12.))
        .min_h(shell::field_height())
        .py(px(ROW_PADDING_Y))
        .child(
            div()
                .flex_shrink_0()
                .w(px(label_width))
                .text_size(px(theme::font_label()))
                .text_color(theme::text_dim())
                .child(select.label.to_owned()),
        )
        // the trigger measures itself, which is what the floating list opens
        // against: a row never knows where it landed, and prepaint does
        .child(
            div()
                .flex_1()
                .min_w_0()
                .on_prepaint(move |bounds, _, _| measured.set(&measured_id, bounds))
                .child(trigger),
        )
        .into_any_element()
}

/// The open list: a pane-sized catcher with the card anchored under the open
/// trigger.
///
/// Render it once, as the last child of the pane that owns the form, so it
/// paints over the form and is not clipped by the form's scroller. Returns
/// `None` on every frame but the one where a select is open.
pub fn panel(
    select: &Select<'_>,
    anchors: &Anchors,
    on_pick: PickFn,
    on_dismiss: DismissFn,
) -> Option<AnyElement> {
    if !select.open {
        return None;
    }
    let at = anchors.bounds_of(select.id)?;
    let position = point(at.origin.x, at.origin.y + at.size.height);
    let width = at.size.width.max(px(shell::scaled(PANEL_MIN_WIDTH)));
    let count = select.choices.len() + 1;
    let initial = initial_cursor(select.value.as_deref(), &select.choices);
    let cursor = anchors
        .cursor_of(select.id)
        .unwrap_or(initial)
        .min(count - 1);
    let panel_focus = anchors.panel_focus(select.id);

    let mut rows = div()
        .id(SharedString::from(format!("{}-rows", select.id)))
        .debug_selector({
            let selector = format!("{}-rows", select.id);
            move || selector.clone()
        })
        .role(Role::ListBox)
        .aria_label(format!("{} options", select.label))
        .max_h(px(shell::scaled(PANEL_MAX_HEIGHT)))
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(2.));
    if let Some(handle) = &panel_focus {
        rows = rows.track_focus(handle);
    }
    {
        let key_anchors = anchors.clone();
        let key_id = select.id.to_owned();
        let choices_for_keys = select.choices.clone();
        let key_pick = Rc::clone(&on_pick);
        let key_dismiss = Rc::clone(&on_dismiss);
        rows = rows.on_key_down(move |event: &KeyDownEvent, window, cx| {
            let key = event.keystroke.key.as_str();
            let current = key_anchors
                .cursor_of(&key_id)
                .unwrap_or(initial)
                .min(count - 1);
            if let Some(next) = move_cursor(current, count, key) {
                key_anchors.set_cursor(&key_id, next);
                window.refresh();
                cx.stop_propagation();
                return;
            }
            match key {
                "enter" | "space" | " " => {
                    let value = cursor_value(current, &choices_for_keys);
                    key_pick(value.as_str(), window, cx);
                    if let Some(handle) = key_anchors.trigger_focus(&key_id) {
                        window.focus(&handle, cx);
                    }
                    cx.stop_propagation();
                }
                "escape" => {
                    key_dismiss(cx);
                    if let Some(handle) = key_anchors.trigger_focus(&key_id) {
                        window.focus(&handle, cx);
                    }
                    cx.stop_propagation();
                }
                _ => {}
            }
        });
    }
    if let Some(note) = &select.note {
        let note_id = format!("{}-note", select.id);
        let debug_note = note_id.clone();
        rows = rows.child(
            div()
                .id(SharedString::from(note_id))
                .debug_selector(move || debug_note.clone())
                .role(gpui::Role::Status)
                .aria_label(note.clone())
                .test_support()
                .px(px(8.))
                .py(px(6.))
                .text_size(px(theme::font_sub()))
                .text_color(theme::text_muted())
                .child(note.clone()),
        );
    }
    rows = rows.child(option_row(
        &format!("{}-clear", select.id),
        select.unset,
        None,
        select.value.is_none(),
        cursor == 0,
        {
            let on_pick = Rc::clone(&on_pick);
            move |_: &ClickEvent, window, cx| on_pick.as_ref()("", window, cx)
        },
    ));
    for (index, choice) in select.choices.iter().enumerate() {
        let selected = select.value.as_deref() == Some(choice.value.as_str());
        rows = rows.child(option_row(
            &format!("{}-{}", select.id, choice.value),
            &choice.label,
            choice.hint.as_deref(),
            selected,
            cursor == index + 1,
            {
                let on_pick = Rc::clone(&on_pick);
                let value = choice.value.clone();
                move |_: &ClickEvent, window, cx| on_pick.as_ref()(&value, window, cx)
            },
        ));
    }

    let card = div()
        .id(SharedString::from(format!("{}-panel", select.id)))
        .debug_selector({
            let selector = format!("{}-panel", select.id);
            move || selector.clone()
        })
        .flex()
        .flex_col()
        .w(width)
        // the card is opaque to the catcher beneath it: without this a press on
        // a row reaches the catcher too, which closes the list before the row's
        // own click lands
        .occlude()
        .rounded(px(8.))
        .border_1()
        .border_color(theme::line_strong())
        .bg(theme::popup())
        .shadow_lg()
        .p(px(4.))
        .child(rows);

    // the catcher covers the pane, so a press anywhere in it closes the list;
    // the card sits above it, and a press on a row lands on the row instead
    let catcher = div()
        .id(SharedString::from(format!("{}-catcher", select.id)))
        .debug_selector({
            let selector = format!("{}-catcher", select.id);
            move || selector.clone()
        })
        .absolute()
        .inset_0()
        .occlude()
        .on_mouse_down(gpui::MouseButton::Left, {
            let on_dismiss = Rc::clone(&on_dismiss);
            move |_, _, cx| on_dismiss.as_ref()(cx)
        })
        .on_mouse_down_out({
            let on_dismiss = Rc::clone(&on_dismiss);
            move |_, _, cx| on_dismiss.as_ref()(cx)
        })
        .child(
            anchored()
                .position(position)
                .offset(point(px(0.), px(4.)))
                .snap_to_window_with_margin(px(8.))
                .child(card),
        );

    Some(catcher.into_any_element())
}

/// One row of the list: the check column, the label, the quiet hint.
fn option_row(
    id: &str,
    label: &str,
    hint: Option<&str>,
    selected: bool,
    highlighted: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let selector = id.to_owned();
    div()
        .id(SharedString::from(id.to_owned()))
        .debug_selector(move || selector.clone())
        .a11y_option(label.to_owned(), selected)
        .min_h(px(theme::scaled(28.)))
        .w_full()
        .px(px(8.))
        .py(px(4.))
        .flex()
        .items_center()
        .gap(px(8.))
        .rounded(px(6.))
        .cursor_pointer()
        .when(highlighted, |row| row.bg(theme::accent_soft()))
        .hover(|style| style.bg(theme::HOVER))
        .on_click(on_click)
        .child(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .w(px(theme::icon_small()))
                .child(if selected {
                    icon(
                        "icons/icon-check.svg",
                        px(theme::icon_small()),
                        theme::accent_ink(),
                    )
                    .into_any_element()
                } else {
                    div().into_any_element()
                }),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_family(theme::code_font())
                .text_size(px(theme::font_mono_meta()))
                .text_color(if selected {
                    theme::text()
                } else {
                    theme::text_dim()
                })
                .child(label.to_owned()),
        )
        .children(hint.map(|hint| {
            div()
                .flex_shrink_0()
                .text_size(px(theme::font_sub()))
                .text_color(theme::text_muted())
                .child(hint.to_owned())
        }))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn choices() -> Vec<Choice> {
        ["dsh", "oc"].iter().map(|id| Choice::new(id)).collect()
    }

    #[test]
    fn initial_cursor_starts_on_the_picked_row_or_clear() {
        let choices = choices();
        assert_eq!(initial_cursor(None, &choices), 0);
        assert_eq!(initial_cursor(Some("oc"), &choices), 2);
        assert_eq!(initial_cursor(Some("ghost"), &choices), 0);
    }

    #[test]
    fn cursor_navigation_wraps_and_handles_home_end() {
        let count = 3;
        assert_eq!(move_cursor(0, count, "down"), Some(1));
        assert_eq!(move_cursor(2, count, "arrowdown"), Some(0));
        assert_eq!(move_cursor(0, count, "up"), Some(2));
        assert_eq!(move_cursor(1, count, "arrowup"), Some(0));
        assert_eq!(move_cursor(1, count, "home"), Some(0));
        assert_eq!(move_cursor(0, count, "end"), Some(2));
        assert_eq!(move_cursor(0, count, "enter"), None);
        assert_eq!(move_cursor(0, 0, "down"), None);
    }

    #[test]
    fn cursor_value_maps_clear_and_choices_and_clamps_garbage() {
        let choices = choices();
        assert_eq!(cursor_value(0, &choices), "");
        assert_eq!(cursor_value(1, &choices), "dsh");
        assert_eq!(cursor_value(2, &choices), "oc");
        assert_eq!(cursor_value(99, &choices), "");
    }

    #[test]
    fn open_keys_cover_enter_space_and_arrows_only() {
        assert!(is_open_key("enter"));
        assert!(is_open_key("space"));
        assert!(is_open_key("down"));
        assert!(is_open_key("arrowdown"));
        assert!(is_open_key("up"));
        assert!(is_open_key("arrowup"));
        assert!(!is_open_key("tab"));
        assert!(!is_open_key("escape"));
        assert!(!is_open_key("a"));
    }
}
