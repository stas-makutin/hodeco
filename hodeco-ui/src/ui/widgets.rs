//! Shared widget building blocks.
//!
//! These helpers keep the views visually consistent and centralise the places
//! where colours from [`crate::theme`] are turned into egui paint calls.

use super::params::{format_duration_value, format_size_value};
use super::time::{self, TimeUnit};
use crate::theme::{Palette, UiTheme, palette};
use egui::{
    Align, Align2, Atom, AtomExt as _, Color32, ComboBox, Context, Frame, Id, Label, Layout,
    Margin, Popup, PopupCloseBehavior, Response, RichText, ScrollArea, Stroke, TextEdit, TextStyle,
    Ui, Vec2,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Neutral,
    Info,
    Success,
    Warning,
    Error,
}

impl Tone {
    pub fn color(self, theme: UiTheme) -> Color32 {
        let palette = palette(theme);
        match self {
            Self::Neutral => palette.muted,
            Self::Info => palette.accent,
            Self::Success => palette.green,
            Self::Warning => palette.amber,
            Self::Error => palette.red,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Toast {
    pub text: String,
    pub tone: Tone,
}

#[derive(Debug, Clone, Copy)]
pub struct ComboOptions<'a, T> {
    pub any_label: Option<&'a str>,
    pub emphasize: &'a [T],
}

/// Maximum height of the scrollable result list inside a [`searchable_combo`]
/// popup.
pub(crate) const LIST_MAX_HEIGHT: f32 = 270.0;

fn focus_chain_key() -> Id {
    Id::NULL.with("hodeco-focus-chain")
}

fn focus_chain_enabled_key() -> Id {
    Id::NULL.with("hodeco-focus-chain-enabled")
}

/// Starts recording the current frame's visual tab-order chain in egui memory.
/// Shared widgets can append their response ids without threading a collector
/// through every helper signature.
pub(crate) fn begin_focus_chain(ctx: &Context, enabled: bool) {
    ctx.data_mut(|data| {
        data.insert_temp(focus_chain_enabled_key(), enabled);
        data.insert_temp(focus_chain_key(), Vec::<Id>::new());
        data.insert_temp(deferred_focus_stack_key(), Vec::<Vec<Id>>::new());
        data.insert_temp(deferred_focus_branches_key(), Vec::<Vec<Id>>::new());
        data.insert_temp(auto_focus_key(), false);
    });
}

/// Returns the visual focus chain recorded during the frame.
pub(crate) fn finish_focus_chain(ctx: &Context) -> Vec<Id> {
    ctx.data_mut(|data| {
        data.insert_temp(focus_chain_enabled_key(), false);
        data.remove_temp::<Vec<Id>>(focus_chain_key())
            .unwrap_or_default()
    })
}

/// Appends a focusable widget id to the current frame's visual tab chain.
pub(crate) fn record_focus_id(ctx: &Context, id: Id) {
    if !ctx.data(|data| {
        data.get_temp::<bool>(focus_chain_enabled_key())
            .unwrap_or(false)
    }) {
        return;
    }
    ctx.data_mut(|data| {
        data.get_temp_mut_or_default::<Vec<Id>>(focus_chain_key())
            .push(id);
    });
}

/// Appends a widget response id to the current frame's visual tab chain.
pub(crate) fn record_focus_response(ui: &Ui, response: &Response) {
    record_focus_id(ui.ctx(), response.id);
}

/// Appends several focusable widget ids to the current frame's visual tab chain.
pub(crate) fn record_focus_ids(ui: &Ui, ids: impl IntoIterator<Item = Id>) {
    for id in ids {
        record_focus_id(ui.ctx(), id);
    }
}

/// Appends table row controls so Tab from the list starts in the selected row
/// and continues down the matrix through the last row, then leaves the list.
///
/// `controls` holds `(row_index, widget_id)` pairs in visual discovery order.
/// Rows before the selected row are not revisited by wrapping; when nothing is
/// selected the list starts from row 0.
pub(crate) fn record_row_focus_controls(
    ui: &Ui,
    selected_row: Option<usize>,
    controls: &[(usize, Id)],
) {
    let selected = selected_row.unwrap_or(0);
    let mut ordered: Vec<(usize, Id)> = controls
        .iter()
        .filter(|(row, _)| *row >= selected)
        .copied()
        .collect();
    ordered.sort_by_key(|(row, _)| *row);
    for (_, id) in ordered {
        record_focus_id(ui.ctx(), id);
    }
}

fn deferred_focus_stack_key() -> Id {
    Id::NULL.with("hodeco-focus-chain-suspended")
}

fn deferred_focus_branches_key() -> Id {
    Id::NULL.with("hodeco-focus-chain-deferred")
}

fn auto_focus_key() -> Id {
    Id::NULL.with("hodeco-focus-chain-auto")
}

/// Enables automatic focus-chain recording for shared form-field helpers.
/// Views with manual chain assembly leave this off.
pub(crate) fn set_auto_focus_recording(ctx: &Context, enabled: bool) {
    ctx.data_mut(|data| {
        data.insert_temp(auto_focus_key(), enabled);
    });
}

/// Records a shared form-field control when automatic recording is enabled.
pub(crate) fn record_auto_focus_response(ui: &Ui, response: &Response) {
    if ui
        .ctx()
        .data(|data| data.get_temp::<bool>(auto_focus_key()).unwrap_or(false))
    {
        record_focus_response(ui, response);
    }
}

fn focus_recording_enabled(ctx: &Context) -> bool {
    ctx.data(|data| {
        data.get_temp::<bool>(focus_chain_enabled_key())
            .unwrap_or(false)
    })
}

/// Temporarily records a view branch (for example a bottom panel rendered
/// before the main list) into its own chain so it can be appended later.
pub(crate) fn suspend_focus_chain(ctx: &Context) {
    if !focus_recording_enabled(ctx) {
        return;
    }
    ctx.data_mut(|data| {
        let current = std::mem::take(data.get_temp_mut_or_default::<Vec<Id>>(focus_chain_key()));
        data.get_temp_mut_or_default::<Vec<Vec<Id>>>(deferred_focus_stack_key())
            .push(current);
    });
}

/// Restores the chain from [`suspend_focus_chain`] and saves the branch
/// recorded in the meantime for [`append_deferred_focus_chains`].
pub(crate) fn resume_focus_chain(ctx: &Context) {
    if !focus_recording_enabled(ctx) {
        return;
    }
    ctx.data_mut(|data| {
        let branch = std::mem::take(data.get_temp_mut_or_default::<Vec<Id>>(focus_chain_key()));
        let previous = data
            .get_temp_mut_or_default::<Vec<Vec<Id>>>(deferred_focus_stack_key())
            .pop()
            .unwrap_or_default();
        data.get_temp_mut_or_default::<Vec<Vec<Id>>>(deferred_focus_branches_key())
            .push(branch);
        *data.get_temp_mut_or_default::<Vec<Id>>(focus_chain_key()) = previous;
    });
}

/// Appends branches saved by [`resume_focus_chain`] to the current chain.
pub(crate) fn append_deferred_focus_chains(ctx: &Context) {
    if !focus_recording_enabled(ctx) {
        return;
    }
    ctx.data_mut(|data| {
        let branches = std::mem::take(
            data.get_temp_mut_or_default::<Vec<Vec<Id>>>(deferred_focus_branches_key()),
        );
        let current = data.get_temp_mut_or_default::<Vec<Id>>(focus_chain_key());
        for branch in branches {
            current.extend(branch);
        }
    });
}

/// Widest a searchable combo popup may grow to fit long labels. Wider labels
/// are truncated and reveal their full text in a hover tooltip.
const POPUP_MAX_WIDTH: f32 = 720.0;

/// Width of `text` in the button font, used to size combo popups before
/// rendering their rows.
fn text_width(ui: &mut Ui, text: &str) -> f32 {
    let font = TextStyle::Button.resolve(ui.style());
    ui.fonts_mut(|fonts| {
        fonts
            .layout_no_wrap(text.to_owned(), font, Color32::PLACEHOLDER)
            .size()
            .x
    })
}

/// Popup width that fits the widest option label, clamped to the button width
/// and the screen.
fn fit_popup_width<T>(ui: &mut Ui, button_width: f32, items: &[(T, String)]) -> f32 {
    let mut desired = button_width;
    for (_, label) in items {
        desired = desired.max(text_width(ui, label) + 40.0);
    }
    let screen_cap = (ui.ctx().content_rect().width() - 48.0).max(button_width);
    desired
        .min(POPUP_MAX_WIDTH.max(button_width))
        .min(screen_cap)
}

/// A combo box with a filter field in its popup.
///
/// The filter text is kept in egui's temporary data so callers do not need to
/// add UI-only fields to their state. This is intended for catalogs with many
/// entries, such as the Z-Wave command-class and command pickers.
pub fn searchable_combo<T: Clone + PartialEq>(
    ui: &mut Ui,
    id_salt: &str,
    selected_text: String,
    width: f32,
    selected: &mut Option<T>,
    options: ComboOptions<'_, T>,
    items: &[(T, String)],
) {
    let ComboOptions {
        any_label,
        emphasize,
    } = options;
    let filter_id = ui.make_persistent_id((id_salt, "filter"));
    // `ComboBox` stores its salt as an `IdSalt` and then derives the button
    // id from that, so reproduce the same id to address its popup state.
    let button_id = ui.make_persistent_id(egui::IdSalt::new(id_salt));
    let popup_id = button_id.with("popup");
    let was_open = Popup::is_id_open(ui.ctx(), popup_id);
    let mut filter = ui
        .data_mut(|data| data.get_temp::<String>(filter_id))
        .unwrap_or_default();
    let filter_before = filter.clone();
    let selected_tooltip =
        (text_width(ui, &selected_text) > width - 24.0).then(|| selected_text.clone());
    let popup_width_id = ui.make_persistent_id((id_salt, "popup-width"));

    let response = ComboBox::from_id_salt(id_salt)
        .selected_text(selected_text)
        .width(width)
        .height(360.0)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .show_ui(ui, |ui| {
            // Capture the widest label when the popup opens and keep that
            // width while it stays open, so focusing the filter or typing
            // does not resize it.
            let screen_cap = (ui.ctx().content_rect().width() - 48.0).max(width);
            let popup_width = if was_open {
                ui.data(|data| data.get_temp::<f32>(popup_width_id))
                    .unwrap_or(width)
                    .min(screen_cap)
                    .max(width)
            } else {
                let desired = fit_popup_width(ui, width, items);
                ui.data_mut(|data| data.insert_temp(popup_width_id, desired));
                desired
            };
            // The popup is sized to its widest label, so only labels beyond
            // the screen cap are truncated. Those rows explain themselves in
            // a hover tooltip.
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
            ui.set_min_width(popup_width);
            ui.set_max_width(popup_width);
            // Keep the filter outside the list's scroll area so it remains
            // visible while the user scrolls through the catalog.
            const CLEAR_WIDTH: f32 = 58.0;
            // egui popups are laid out inside the previous frame's rect
            // (`egui::containers::Area::content_ui`) and can therefore only
            // shrink while they are open, never grow back. Reserve the full
            // list height on every frame so filtering down to a few matches
            // — then clearing the filter — keeps the dropdown at a stable
            // size instead of leaving it permanently shrunk.
            ui.set_min_height(
                ui.spacing().interact_size.y + ui.spacing().item_spacing.y * 2.0 + LIST_MAX_HEIGHT,
            );
            let mut clear_clicked = false;
            // Decide this before the TextEdit consumes input. Otherwise the
            // first typed character adds Clear while the filter still occupies
            // the full width, making the popup grow by the button width.
            let show_clear = !filter.is_empty();
            ui.horizontal(|ui| {
                let reserved = if show_clear {
                    CLEAR_WIDTH + ui.spacing().item_spacing.x
                } else {
                    0.0
                };
                let filter_width = (popup_width - reserved).max(80.0);
                let filter_response = ui.add_sized(
                    [filter_width, ui.spacing().interact_size.y],
                    TextEdit::singleline(&mut filter).hint_text("Filter…"),
                );
                if !was_open {
                    filter_response.request_focus();
                }
                if show_clear {
                    let clear_response = ui.add_sized(
                        [CLEAR_WIDTH, ui.spacing().interact_size.y],
                        egui::Button::new("Clear").small(),
                    );
                    if clear_response.clicked() {
                        clear_clicked = true;
                    }
                }
            });
            if clear_clicked {
                filter.clear();
            }
            ui.separator();

            let needle = filter.trim().to_ascii_lowercase();
            let matches =
                |label: &str| needle.is_empty() || label.to_ascii_lowercase().contains(&needle);
            let fits = |ui: &mut Ui, label: &str| text_width(ui, label) <= popup_width - 24.0;

            let list = ScrollArea::vertical()
                .max_height(LIST_MAX_HEIGHT)
                .auto_shrink([false, true]);
            let list = if !was_open || filter != filter_before {
                // A new search or a reopened popup should start at the first
                // result instead of retaining the previous scroll position.
                list.vertical_scroll_offset(0.0)
            } else {
                list
            };
            list.show_focus_scroll(ui, |ui| {
                let mut shown = false;
                if let Some(any_label) = any_label
                    && matches(any_label)
                {
                    shown = true;
                    let row = ui.selectable_label(selected.is_none(), any_label);
                    let clicked = row.clicked();
                    if !fits(ui, any_label) {
                        row.on_hover_text(any_label);
                    }
                    if clicked {
                        *selected = None;
                        filter.clear();
                        Popup::close_id(ui.ctx(), popup_id);
                    }
                }
                for (value, label) in items {
                    if !matches(label) {
                        continue;
                    }
                    shown = true;
                    // `RichText::strong` only changes the text colour in
                    // egui, and this theme maps that colour to normal text.
                    // Use the accent colour for a visible emphasis instead.
                    let text = if emphasize.contains(value) {
                        RichText::new(label.as_str()).color(ui.visuals().hyperlink_color)
                    } else {
                        RichText::new(label.as_str())
                    };
                    let row = ui.selectable_label(selected.as_ref() == Some(value), text);
                    let clicked = row.clicked();
                    if !fits(ui, label) {
                        row.on_hover_text(label.as_str());
                    }
                    if clicked {
                        *selected = Some(value.clone());
                        filter.clear();
                        Popup::close_id(ui.ctx(), popup_id);
                    }
                }
                if !shown {
                    ui.label(
                        RichText::new("No matching entries")
                            .size(13.5)
                            .color(ui.visuals().weak_text_color()),
                    );
                }
            });
        });
    record_focus_response(ui, &response.response);
    if let Some(tooltip) = selected_tooltip {
        response.response.on_hover_text(tooltip);
    }

    ui.data_mut(|data| data.insert_temp(filter_id, filter));
}

/// Multi-select variant of [`searchable_combo`].
///
/// The popup keeps the same fixed size and filter field, but each row is a
/// checkbox and the popup stays open while selections change. Selected values
/// that are no longer present in `items` are shown as unknown so they can be
/// removed.
pub fn searchable_multi_combo<T: Clone + PartialEq + std::fmt::Display>(
    ui: &mut Ui,
    id_salt: &str,
    selected_text: String,
    width: f32,
    selected: &mut Vec<T>,
    items: &[(T, String)],
) {
    let filter_id = ui.make_persistent_id((id_salt, "filter"));
    let button_id = ui.make_persistent_id(egui::IdSalt::new(id_salt));
    let popup_id = button_id.with("popup");
    let was_open = Popup::is_id_open(ui.ctx(), popup_id);
    let mut filter = ui
        .data_mut(|data| data.get_temp::<String>(filter_id))
        .unwrap_or_default();
    let filter_before = filter.clone();
    let selected_tooltip =
        (text_width(ui, &selected_text) > width - 24.0).then(|| selected_text.clone());
    let popup_width_id = ui.make_persistent_id((id_salt, "popup-width"));

    let response = ComboBox::from_id_salt(id_salt)
        .selected_text(selected_text)
        .width(width)
        .height(360.0)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .show_ui(ui, |ui| {
            let screen_cap = (ui.ctx().content_rect().width() - 48.0).max(width);
            let popup_width = if was_open {
                ui.data(|data| data.get_temp::<f32>(popup_width_id))
                    .unwrap_or(width)
                    .min(screen_cap)
                    .max(width)
            } else {
                let desired = fit_popup_width(ui, width, items);
                ui.data_mut(|data| data.insert_temp(popup_width_id, desired));
                desired
            };
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
            ui.set_min_width(popup_width);
            ui.set_max_width(popup_width);
            const CLEAR_WIDTH: f32 = 58.0;
            ui.set_min_height(
                ui.spacing().interact_size.y + ui.spacing().item_spacing.y * 2.0 + LIST_MAX_HEIGHT,
            );
            let mut clear_clicked = false;
            let show_clear = !filter.is_empty();
            ui.horizontal(|ui| {
                let reserved = if show_clear {
                    CLEAR_WIDTH + ui.spacing().item_spacing.x
                } else {
                    0.0
                };
                let filter_width = (popup_width - reserved).max(80.0);
                let filter_response = ui.add_sized(
                    [filter_width, ui.spacing().interact_size.y],
                    TextEdit::singleline(&mut filter).hint_text("Filter…"),
                );
                if !was_open {
                    filter_response.request_focus();
                }
                if show_clear {
                    let clear_response = ui.add_sized(
                        [CLEAR_WIDTH, ui.spacing().interact_size.y],
                        egui::Button::new("Clear").small(),
                    );
                    if clear_response.clicked() {
                        clear_clicked = true;
                    }
                }
            });
            if clear_clicked {
                filter.clear();
            }
            ui.separator();

            let needle = filter.trim().to_ascii_lowercase();
            let matches =
                |label: &str| needle.is_empty() || label.to_ascii_lowercase().contains(&needle);
            let fits = |ui: &mut Ui, label: &str| text_width(ui, label) <= popup_width - 24.0;

            let list = ScrollArea::vertical()
                .max_height(LIST_MAX_HEIGHT)
                .auto_shrink([false, true]);
            let list = if !was_open || filter != filter_before {
                list.vertical_scroll_offset(0.0)
            } else {
                list
            };
            list.show_focus_scroll(ui, |ui| {
                let mut shown = false;
                for (value, label) in items {
                    if !matches(label) {
                        continue;
                    }
                    shown = true;
                    let mut checked = selected.contains(value);
                    let response = ui.checkbox(&mut checked, label);
                    let changed = response.changed();
                    if !fits(ui, label) {
                        response.on_hover_text(label.as_str());
                    }
                    if changed {
                        if checked {
                            selected.push(value.clone());
                        } else {
                            selected.retain(|candidate| candidate != value);
                        }
                    }
                }
                let unknown: Vec<T> = selected
                    .iter()
                    .filter(|value| !items.iter().any(|(item, _)| item == *value))
                    .cloned()
                    .collect();
                for value in unknown {
                    let label = format!("{value} (unknown)");
                    if !matches(&label) {
                        continue;
                    }
                    shown = true;
                    let mut checked = true;
                    let response = ui.checkbox(&mut checked, &label);
                    let changed = response.changed();
                    if !fits(ui, &label) {
                        response.on_hover_text(label.as_str());
                    }
                    if changed && !checked {
                        selected.retain(|candidate| candidate != &value);
                    }
                }
                if !shown {
                    ui.label(
                        RichText::new("No matching entries")
                            .size(13.5)
                            .color(ui.visuals().weak_text_color()),
                    );
                }
            });
        });
    record_focus_response(ui, &response.response);
    if let Some(tooltip) = selected_tooltip {
        response.response.on_hover_text(tooltip);
    }

    ui.data_mut(|data| data.insert_temp(filter_id, filter));
}

pub fn pill(ui: &mut Ui, theme: UiTheme, text: &str, tone: Tone) {
    let color = tone.color(theme);
    Frame::new()
        .fill(color.gamma_multiply(0.14))
        .stroke(Stroke::new(1.0, color.gamma_multiply(0.55)))
        .corner_radius(10)
        .inner_margin(Margin::symmetric(8, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(text).color(color).size(14.0).strong());
        });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListNav {
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    Activate,
}

impl ListNav {
    /// Shared selection arithmetic for list keyboard navigation. An empty
    /// selection starts at the first row; `Activate` keeps the current
    /// selection (or the first row) so the caller can act on it. `page_step`
    /// is the number of rows in one visible page.
    pub fn apply(self, selected: Option<usize>, len: usize, page_step: usize) -> usize {
        self.apply_from(selected, 0, len.saturating_sub(1), page_step)
    }

    /// Selection arithmetic for views that start from the first visible row
    /// instead of row zero. `fallback` is the row used when nothing is
    /// selected; `last` is the final valid index; `page_step` is the
    /// PageUp/PageDown distance.
    pub fn apply_from(
        self,
        selected: Option<usize>,
        fallback: usize,
        last: usize,
        page_step: usize,
    ) -> usize {
        let page_step = page_step.max(1);
        let current = selected.unwrap_or(fallback.min(last));
        match self {
            Self::Up => selected.map_or(current, |index| index.saturating_sub(1)),
            Self::Down => selected.map_or(current, |index| (index + 1).min(last)),
            Self::PageUp => selected.unwrap_or(current).saturating_sub(page_step),
            Self::PageDown => (selected.unwrap_or(current) + page_step).min(last),
            Self::Home => 0,
            Self::End => last,
            Self::Activate => current,
        }
    }
}

/// Number of fixed-height rows that fit in the remaining list area. Used so
/// PageUp/PageDown move by one visible page instead of a hardcoded row count.
pub fn visible_page_rows(ui: &Ui, row_height: f32, header_height: f32) -> usize {
    let available = ui.available_height();
    if !available.is_finite() {
        return 10;
    }
    // `TableBuilder` adds the UI item spacing to each row height.
    let row_height = (row_height + ui.spacing().item_spacing.y).max(1.0);
    ((available - header_height).max(0.0) / row_height)
        .floor()
        .max(1.0) as usize
}

/// A focusable but non-clickable region that makes a table/list a Tab stop.
pub struct ListFocus {
    pub id: Id,
    pub rect: egui::Rect,
    pub focused: bool,
    pub hovered: bool,
}

/// A passive list region for views whose keyboard navigation is logical rather
/// than egui-focus based. It never claims or consumes keyboard focus.
pub fn list_region(
    ui: &mut Ui,
    theme: UiTheme,
    salt: impl std::hash::Hash + std::fmt::Debug,
    highlight: bool,
) -> ListFocus {
    let rect = ui.available_rect_before_wrap();
    let id = ui.scope_id().with(("list-region", salt));
    let response = ui.interact(rect, id, egui::Sense::focusable_noninteractive());
    ui.memory_mut(|memory| {
        memory.set_focus_lock_filter(
            id,
            egui::EventFilter {
                vertical_arrows: true,
                tab: false,
                ..Default::default()
            },
        );
    });
    record_focus_id(ui.ctx(), id);
    if highlight || response.has_focus() {
        ui.painter().rect_stroke(
            rect.shrink(1.0),
            4.0,
            Stroke::new(1.0, palette(theme).accent.gamma_multiply(0.7)),
            egui::StrokeKind::Inside,
        );
    }
    ListFocus {
        id,
        rect,
        focused: response.has_focus(),
        hovered: response.hovered(),
    }
}

pub fn list_focus(
    ui: &mut Ui,
    theme: UiTheme,
    salt: impl std::hash::Hash + std::fmt::Debug,
    claim_focus: bool,
    highlight: bool,
) -> ListFocus {
    list_focus_with_tab(ui, theme, salt, claim_focus, highlight, true)
}

/// Like [`list_focus`], but lets the caller decide whether Tab stays locked to
/// the list for manual handoff to a row action.
pub fn list_focus_with_tab(
    ui: &mut Ui,
    theme: UiTheme,
    salt: impl std::hash::Hash + std::fmt::Debug,
    claim_focus: bool,
    highlight: bool,
    lock_tab: bool,
) -> ListFocus {
    let id = list_focus_id(ui, salt);
    list_focus_with_id(ui, theme, id, claim_focus, highlight, lock_tab)
}

/// The focus id [`list_focus`] and [`list_focus_with_tab`] create for `salt`.
pub fn list_focus_id(ui: &Ui, salt: impl std::hash::Hash + std::fmt::Debug) -> Id {
    ui.scope_id().with(("list-focus", salt))
}

/// [`list_focus`] using an explicit focus id, for lists that hand focus off from
/// an earlier-rendered search field.
pub fn list_focus_with_id(
    ui: &mut Ui,
    theme: UiTheme,
    id: Id,
    claim_focus: bool,
    highlight: bool,
    lock_tab: bool,
) -> ListFocus {
    let rect = ui.available_rect_before_wrap();
    list_focus_with_rect(ui, theme, id, rect, claim_focus, highlight, lock_tab)
}

/// [`list_focus_with_id`] for a table or list that only owns an explicit
/// on-screen rectangle rather than the rest of the current UI.
pub fn list_focus_with_rect(
    ui: &mut Ui,
    theme: UiTheme,
    id: Id,
    rect: egui::Rect,
    claim_focus: bool,
    highlight: bool,
    lock_tab: bool,
) -> ListFocus {
    if claim_focus {
        ui.memory_mut(|memory| memory.request_focus(id));
    }
    let response = ui.interact(rect, id, egui::Sense::focusable_noninteractive());
    // Arrow keys drive the list selection, not egui's widget-focus navigation.
    // Without this filter, Up/Down can move focus to a nearby button while the
    // list itself still handles the selection.
    ui.memory_mut(|memory| {
        memory.set_focus_lock_filter(
            id,
            egui::EventFilter {
                tab: lock_tab,
                vertical_arrows: true,
                escape: true,
                ..Default::default()
            },
        );
    });
    if response.has_focus() || highlight {
        ui.painter().rect_stroke(
            rect.shrink(1.0),
            4.0,
            Stroke::new(1.0, palette(theme).accent.gamma_multiply(0.7)),
            egui::StrokeKind::Inside,
        );
    }
    ListFocus {
        id,
        rect,
        focused: response.has_focus(),
        hovered: response.hovered(),
    }
}

/// True when Tab was pressed while the list had keyboard focus.
pub fn list_tab_pressed(ui: &Ui, id: Id) -> bool {
    ui.memory(|memory| memory.had_focus_last_frame(id))
        && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Tab))
}

/// Keyboard navigation for a focused or hovered list. Text fields keep their
/// usual key handling because hover navigation is disabled while any widget has
/// focus; an explicitly focused list still receives the keys.
pub fn list_nav(ui: &Ui, focused: bool, hovered: bool) -> Option<ListNav> {
    if !focused && (!hovered || ui.ctx().memory(|memory| memory.focused().is_some())) {
        return None;
    }
    read_list_nav(ui, true)
}

/// Arrow navigation for a list that owns the page context. This keeps working
/// after Tab lands on a control above or below the list, while leaving text
/// fields and open popups in control of their own keys.
/// After rendering a search field, hand Tab from the search field directly to
/// the list focus id instead of the next toolbar control. Call this before
/// rendering other focusable toolbar controls.
pub fn search_tab_to_list(ui: &mut Ui, search_id: Id, list_id: Id) -> bool {
    let from_search = ui
        .memory(|memory| memory.has_focus(search_id) || memory.had_focus_last_frame(search_id))
        && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Tab));
    if from_search {
        let layer = ui.layer_id();
        ui.memory_mut(|memory| {
            memory.interested_in_focus(list_id, layer);
            memory.request_focus(list_id);
        });
    }
    from_search
}

/// Like [`search_tab_to_list`], for lists that track keyboard navigation with a
/// boolean instead of a focusable list region. Returns true when Tab was
/// pressed in the focused search field.
pub fn search_tab_to_list_keyboard(ui: &mut Ui, search_id: Id) -> bool {
    let from_search = ui
        .memory(|memory| memory.has_focus(search_id) || memory.had_focus_last_frame(search_id))
        && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Tab));
    if from_search {
        ui.memory_mut(|memory| memory.stop_text_input());
    }
    from_search
}

/// When the list focus is active, hand Shift+Tab back to the search field.
pub fn list_shift_tab_to_search(ui: &mut Ui, list_id: Id, search_id: Id) -> bool {
    let list_focused =
        ui.memory(|memory| memory.has_focus(list_id) || memory.had_focus_last_frame(list_id));
    if list_focused
        && ui.input_mut(|input| input.consume_key(egui::Modifiers::SHIFT, egui::Key::Tab))
    {
        ui.memory_mut(|memory| memory.request_focus(search_id));
        return true;
    }
    false
}

pub fn list_nav_global(ui: &Ui) -> Option<ListNav> {
    if ui.ctx().text_edit_focused() || ui.ctx().any_popup_open() {
        return None;
    }
    read_list_nav(ui, false)
}

fn read_list_nav(ui: &Ui, allow_activate: bool) -> Option<ListNav> {
    ui.input_mut(|input| {
        if input.modifiers.any() {
            return None;
        }
        if input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp) {
            Some(ListNav::Up)
        } else if input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) {
            Some(ListNav::Down)
        } else if input.consume_key(egui::Modifiers::NONE, egui::Key::PageUp) {
            Some(ListNav::PageUp)
        } else if input.consume_key(egui::Modifiers::NONE, egui::Key::PageDown) {
            Some(ListNav::PageDown)
        } else if input.consume_key(egui::Modifiers::NONE, egui::Key::Home) {
            Some(ListNav::Home)
        } else if input.consume_key(egui::Modifiers::NONE, egui::Key::End) {
            Some(ListNav::End)
        } else if allow_activate && input.consume_key(egui::Modifiers::NONE, egui::Key::Enter) {
            Some(ListNav::Activate)
        } else {
            None
        }
    })
}

/// Scrolls the current scroll area with arrow/page keys when no widget has
/// keyboard focus. Call this from inside the scroll area's content closure.
pub fn keyboard_scroll(ui: &Ui, active: bool) {
    if !active || ui.ctx().memory(|memory| memory.focused().is_some()) {
        return;
    }
    let page = (ui.available_height() * 0.8).max(60.0);
    let delta = ui.input(|input| {
        if input.modifiers.any() {
            return 0.0;
        }
        if input.key_pressed(egui::Key::ArrowUp) {
            36.0
        } else if input.key_pressed(egui::Key::ArrowDown) {
            -36.0
        } else if input.key_pressed(egui::Key::PageUp) {
            page
        } else if input.key_pressed(egui::Key::PageDown) {
            -page
        } else if input.key_pressed(egui::Key::Home) {
            // Clamped by the scroll area to the content bounds.
            1.0e9
        } else if input.key_pressed(egui::Key::End) {
            -1.0e9
        } else {
            0.0
        }
    });
    if delta != 0.0 {
        ui.scroll_with_delta(Vec2::new(0.0, delta));
    }
}

/// Scrolls a newly focused control into the nearest scroll area. This makes
/// Tab navigation usable inside tall dialogs.
pub fn scroll_on_focus(response: &egui::Response) {
    if response.gained_focus() {
        response.scroll_to_me(Some(Align::Center));
    }
}

/// Makes a [`ScrollArea`] bring a newly focused widget into view.
///
/// Egui focuses the next/previous widget itself during Tab/Shift+Tab
/// navigation, but it does not scroll arbitrary widgets (buttons, checkboxes,
/// combo boxes, ...) into view. Wrapping the scroll area lets us do that once
/// the focused widget's current rect is known, without changing each widget.
pub trait ScrollAreaFocusExt {
    fn show_focus_scroll<R>(
        self,
        ui: &mut Ui,
        add_contents: impl FnOnce(&mut Ui) -> R,
    ) -> egui::scroll_area::ScrollAreaOutput<R>;
}

impl ScrollAreaFocusExt for ScrollArea {
    fn show_focus_scroll<R>(
        self,
        ui: &mut Ui,
        add_contents: impl FnOnce(&mut Ui) -> R,
    ) -> egui::scroll_area::ScrollAreaOutput<R> {
        self.show(ui, |ui| {
            let result = add_contents(ui);
            scroll_focused_into_view(ui);
            result
        })
    }
}

/// Scroll the current scroll area so that a newly focused descendant is
/// visible. This is called by [`ScrollAreaFocusExt`] after the content has
/// been built, when the focused widget's rect is available for this pass.
pub fn scroll_focused_into_view(ui: &Ui) {
    scroll_focused_into_view_except(ui, None);
}

/// Like [`scroll_focused_into_view`], optionally skipping one focus id whose
/// caller scrolls a more specific sub-region (such as the selected list row).
pub fn scroll_focused_into_view_except(ui: &Ui, ignore: Option<Id>) {
    // `read_response` re-evaluates widget interaction. A pointer click/press
    // elsewhere would surrender focus from a widget that just received
    // programmatic focus in this pass (for example a popup search field), so
    // leave pointer-driven focus changes alone.
    if ui
        .ctx()
        .input(|input| input.pointer.any_down() || input.pointer.any_click())
    {
        return;
    }
    let Some(focused) = ui.ctx().memory(|memory| memory.focused()) else {
        return;
    };
    if Some(focused) == ignore {
        return;
    }
    let Some(response) = ui.ctx().read_response(focused) else {
        return;
    };
    if !response.gained_focus() {
        return;
    }
    if response.layer_id != ui.layer_id()
        || !response.rect.is_finite()
        || !response.rect.is_positive()
    {
        return;
    }
    let clip = ui.clip_rect();
    if clip.contains_rect(response.rect) {
        return;
    }
    // Large list/table focus regions are scrolled to their selected row by the
    // view itself; don't center the whole region here.
    if response.rect.width() > clip.width() + 1.0 || response.rect.height() > clip.height() + 1.0 {
        return;
    }
    // Only scroll for widgets that actually belong to this scroll area's
    // content. The small tolerance covers strokes and rounded widget frames.
    if !ui.min_rect().expand(2.0).contains_rect(response.rect) {
        return;
    }
    ui.scroll_to_rect(response.rect, Some(Align::Center));
}

pub fn status_dot(ui: &mut Ui, color: Color32) {
    let radius = 4.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(radius * 2.0), egui::Sense::hover());
    ui.painter().circle_filled(rect.center(), radius, color);
}

pub fn page_header(
    ui: &mut Ui,
    theme: UiTheme,
    title: &str,
    subtitle: Option<&str>,
    actions: impl FnOnce(&mut Ui),
) {
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new(title).size(24.0).strong());
        ui.add_space(8.0);
        if let Some(subtitle) = subtitle {
            ui.label(
                RichText::new(subtitle)
                    .color(palette(theme).muted)
                    .size(14.0),
            );
        }
        ui.with_layout(Layout::right_to_left(Align::Center), actions);
    });
    ui.add_space(6.0);
}

pub fn section_header(ui: &mut Ui, title: &str, actions: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(title).size(15.0).strong());
        ui.with_layout(Layout::right_to_left(Align::Center), actions);
    });
    ui.add_space(2.0);
}

/// A persistent tinted message with a left accent bar and an optional action row.
pub fn banner(
    ui: &mut Ui,
    theme: UiTheme,
    tone: Tone,
    title: &str,
    detail: Option<&str>,
    actions: impl FnOnce(&mut Ui),
) {
    let color = tone.color(theme);
    let palette = palette(theme);
    Frame::new()
        .fill(color.gamma_multiply(if theme == UiTheme::Dark { 0.12 } else { 0.09 }))
        .stroke(Stroke::new(1.0, color.gamma_multiply(0.4)))
        .corner_radius(6)
        .inner_margin(Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(title).strong().color(color));
                ui.with_layout(Layout::right_to_left(Align::Center), actions);
            });
            if let Some(detail) = detail {
                ui.label(RichText::new(detail).color(palette.text).size(14.0));
            }
        });
    ui.add_space(4.0);
}

pub fn empty_state(ui: &mut Ui, theme: UiTheme, title: &str, detail: &str) {
    let palette = palette(theme);
    ui.add_space(36.0);
    ui.vertical_centered(|ui| {
        ui.label(RichText::new(title).size(16.0).color(palette.text));
        ui.add_space(4.0);
        ui.label(RichText::new(detail).size(14.0).color(palette.muted));
    });
    ui.add_space(36.0);
}

pub fn loading_state(ui: &mut Ui, theme: UiTheme, text: &str) {
    ui.add_space(24.0);
    ui.horizontal(|ui| {
        ui.add(egui::Spinner::new().size(16.0));
        ui.label(RichText::new(text).color(palette(theme).muted));
    });
    ui.add_space(24.0);
}

/// Muted form label used by the configuration and automation editors.
pub fn field_label_text(theme: UiTheme, label: &str) -> RichText {
    RichText::new(label).size(13.5).color(palette(theme).muted)
}

/// Draws a muted form label.
pub fn field_label(ui: &mut Ui, theme: UiTheme, label: &str) {
    ui.label(field_label_text(theme, label));
}

/// Draws the muted one-line help text that follows a form field.
pub fn field_note(ui: &mut Ui, theme: UiTheme, note: &str) {
    ui.label(RichText::new(note).small().color(palette(theme).muted));
}

/// A form control followed by a muted one-line description.
pub fn field_with_note(ui: &mut Ui, theme: UiTheme, note: &str, add: impl FnOnce(&mut Ui)) {
    ui.vertical(|ui| {
        add(ui);
        field_note(ui, theme, note);
    });
}

const PERIOD_CHOICES: &[(u32, &str)] = &[
    (0, "All time"),
    (1, "Last hour"),
    (24, "Last 24 hours"),
    (168, "Last 7 days"),
    (720, "Last 30 days"),
];

/// Time-window picker shared by runs, task history, and state logs. Returns
/// `true` when the selection changed.
pub fn period_combo(ui: &mut Ui, id_salt: &str, hours: &mut u32) -> bool {
    let previous = *hours;
    let response = ComboBox::from_id_salt(id_salt)
        .selected_text(match previous {
            0 => "All time".to_string(),
            1 => "Last hour".to_string(),
            24 => "Last 24 hours".to_string(),
            168 => "Last 7 days".to_string(),
            720 => "Last 30 days".to_string(),
            hours => format!("Last {hours} h"),
        })
        .show_ui(ui, |ui| {
            for &(value, label) in PERIOD_CHOICES {
                if ui.selectable_label(previous == value, label).clicked() {
                    *hours = value;
                }
            }
        });
    record_focus_response(ui, &response.response);
    *hours != previous
}

/// Number-plus-unit duration editor shared by task and schedule forms.
pub fn duration_editor(ui: &mut Ui, value: &mut String, minimum: std::time::Duration) -> bool {
    duration_editor_impl(ui, value, minimum, false)
}

/// Same as [`duration_editor`] but also offers milliseconds, for fields such
/// as task delay actions where sub-second precision matters.
pub fn duration_editor_millis(
    ui: &mut Ui,
    value: &mut String,
    minimum: std::time::Duration,
) -> bool {
    duration_editor_impl(ui, value, minimum, true)
}

fn duration_editor_impl(
    ui: &mut Ui,
    value: &mut String,
    minimum: std::time::Duration,
    allow_millis: bool,
) -> bool {
    let units = TimeUnit::editor_units(allow_millis);
    let Some(mut parts) = time::parse_parts(value, units) else {
        let response = ui.add(
            egui::TextEdit::singleline(value)
                .hint_text(if allow_millis { "150 ms" } else { "5m" })
                .desired_width(160.0),
        );
        record_auto_focus_response(ui, &response);
        return response.changed();
    };
    let min_nanos = minimum.as_nanos();
    let mut changed = false;
    ui.horizontal(|ui| {
        let response = ui.add(
            egui::DragValue::new(&mut parts.amount)
                .range(1..=u64::MAX)
                .speed(1.0),
        );
        record_auto_focus_response(ui, &response);
        let original_unit = parts.unit;
        let unit_response = egui::ComboBox::from_id_salt(ui.next_auto_id())
            .selected_text(parts.unit.suffix())
            .width(56.0)
            .show_ui(ui, |ui| {
                for candidate in units {
                    ui.selectable_value(&mut parts.unit, *candidate, candidate.suffix());
                }
            });
        record_auto_focus_response(ui, &unit_response.response);
        let mut clamped = false;
        let nanos = u128::from(parts.amount) * parts.unit.nanos();
        if nanos < min_nanos {
            parts.amount = u64::try_from(min_nanos.div_ceil(parts.unit.nanos()))
                .unwrap_or(1)
                .max(1);
            clamped = true;
        }
        if response.changed() || parts.unit != original_unit || clamped {
            *value = time::format_parts(parts);
            changed = true;
        }
    });
    changed
}

const NAV_ROW_HEIGHT: f32 = 22.0;
const NAV_ARROW_WIDTH: f32 = 10.0;
const NAV_ARROW_HEIGHT: f32 = 12.0;
const NAV_ARROW_GUTTER_WIDTH: f32 = 14.0;
const NAV_ARROW_GUTTER_HEIGHT: f32 = 18.0;

fn paint_nav_arrow(ui: &Ui, rect: egui::Rect, open: bool, response: &Response) {
    let color = ui.style().interact(response).fg_stroke.color;
    let points = if open {
        vec![
            rect.left_top(),
            rect.right_top(),
            egui::pos2(rect.center().x, rect.bottom()),
        ]
    } else {
        vec![
            rect.left_top(),
            egui::pos2(rect.right(), rect.center().y),
            rect.left_bottom(),
        ]
    };
    ui.painter()
        .add(egui::Shape::convex_polygon(points, color, Stroke::NONE));
}

/// Result of drawing a tree section row.
pub(crate) struct NavSectionResponse {
    /// The disclosure arrow was clicked.
    pub toggled: bool,
    /// The section label was clicked.
    pub selected: bool,
    /// The full row response for scrolling and hover handling.
    pub response: Response,
}

/// A full-width tree section row with an optional disclosure arrow and count.
///
/// The arrow only toggles expansion; the label selects the section. Sections
/// without children still show their count but no arrow.
pub(crate) fn nav_section(
    ui: &mut Ui,
    depth: usize,
    label: &str,
    count: Option<usize>,
    open: bool,
    selected: bool,
    tooltip: &str,
) -> NavSectionResponse {
    let mut toggled = false;
    let mut selected_clicked = false;
    let response = ui
        .horizontal(|ui| {
            ui.add_space(depth as f32 * 16.0);
            let has_children = count.is_some_and(|count| count > 0);
            let (gutter, arrow) = ui.allocate_exact_size(
                Vec2::new(NAV_ARROW_GUTTER_WIDTH, NAV_ARROW_GUTTER_HEIGHT),
                if has_children {
                    egui::Sense::click()
                } else {
                    egui::Sense::hover()
                },
            );
            if has_children {
                if arrow.clicked() {
                    toggled = true;
                }
                let icon_rect = egui::Rect::from_center_size(
                    gutter.center(),
                    Vec2::new(NAV_ARROW_WIDTH, NAV_ARROW_HEIGHT),
                );
                paint_nav_arrow(ui, icon_rect, open, &arrow);
            }
            let button = if let Some(count) = count {
                egui::Button::selectable(
                    selected,
                    (
                        RichText::new(label).strong(),
                        Atom::grow(),
                        RichText::new(format!("({count})")).small().weak(),
                    ),
                )
            } else {
                egui::Button::selectable(selected, (RichText::new(label).strong(), Atom::grow()))
            };
            let response = ui.add_sized(
                [ui.available_width(), NAV_ROW_HEIGHT],
                button.truncate().min_size(Vec2::new(0.0, NAV_ROW_HEIGHT)),
            );
            if response.clicked() {
                selected_clicked = true;
            }
            response.on_hover_text(tooltip)
        })
        .inner;
    NavSectionResponse {
        toggled,
        selected: selected_clicked,
        response,
    }
}

/// A full-width, indented tree item row.
pub(crate) fn nav_item(
    ui: &mut Ui,
    depth: usize,
    label: &str,
    hint: Option<&str>,
    selected: bool,
    tooltip: &str,
) -> Response {
    ui.horizontal(|ui| {
        ui.add_space(depth as f32 * 16.0);
        // Reserve the disclosure gutter for every item so leaf labels line up
        // under their parent labels instead of under the parent arrow.
        ui.allocate_exact_size(
            Vec2::new(NAV_ARROW_GUTTER_WIDTH, NAV_ARROW_GUTTER_HEIGHT),
            egui::Sense::hover(),
        );
        let button = match hint.filter(|hint| !hint.is_empty()) {
            Some(hint) => egui::Button::selectable(
                selected,
                (
                    RichText::new(label),
                    Atom::grow(),
                    // Keep the primary label readable; long secondary hints
                    // truncate into the remaining row space instead.
                    RichText::new(hint).small().weak().atom_shrink(true),
                ),
            ),
            None => egui::Button::selectable(selected, (RichText::new(label), Atom::grow())),
        };
        ui.add_sized(
            [ui.available_width(), NAV_ROW_HEIGHT],
            button.truncate().min_size(Vec2::new(0.0, NAV_ROW_HEIGHT)),
        )
        .on_hover_text(tooltip)
    })
    .inner
}

/// A bordered group of related form controls with a section title.
///
/// Long editors split fields into groups instead of one flat form.
pub fn control_group(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Ui)) {
    control_group_inner(ui, title, false, add);
}

/// Same as [`control_group`], but the group fills the available width.
/// Use this in dialogs where the group should align with the dialog edges.
pub fn control_group_fill(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Ui)) {
    control_group_inner(ui, title, true, add);
}

fn control_group_inner(ui: &mut Ui, title: &str, fill: bool, add: impl FnOnce(&mut Ui)) {
    ui.add_space(2.0);
    Frame::group(ui.style())
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.vertical(|ui| {
                if fill {
                    let width = ui.available_width();
                    if width.is_finite() && width > 0.0 {
                        ui.set_min_width(width);
                    }
                }
                ui.label(RichText::new(title).strong());
                ui.add_space(6.0);
                add(ui);
            });
        });
    ui.add_space(6.0);
}

pub fn copy_button(ui: &mut Ui, value: &str) -> bool {
    copy_with_feedback(ui, value, "Copy")
}

/// Copy action with a short-lived inline confirmation. Clipboard access on the
/// web is asynchronous and can be denied outside a secure context, so silent
/// buttons are indistinguishable from broken ones.
pub fn copy_with_feedback(ui: &mut Ui, value: &str, label: &str) -> bool {
    let (clicked, response) = copy_with_feedback_response(ui, value, label);
    record_focus_response(ui, &response);
    clicked
}

/// Like [`copy_with_feedback`], also returning the button response so views
/// with a custom focus chain can place it in visual order.
pub fn copy_with_feedback_response(ui: &mut Ui, value: &str, label: &str) -> (bool, Response) {
    let id = ui.scope_id().with(("copy-feedback", label));
    let response = ui.small_button(label).on_hover_text("Copy to clipboard");
    let clicked = response.clicked();
    let mut copied = false;
    if clicked {
        copied = copy_text(ui, value);
        if copied {
            // Read input before taking the data write lock. Re-entering the
            // context while `data_mut` holds it deadlocks on wasm.
            let now = ui.input(|input| input.time);
            ui.data_mut(|data| data.insert_temp(id, now));
        }
    }
    let recent = ui
        .data(|data| data.get_temp::<f64>(id))
        .is_some_and(|at| ui.input(|input| input.time) - at < 2.0);
    if recent {
        ui.label(RichText::new("Copied").size(13.5).color(Color32::GREEN));
    } else if clicked && !copied {
        ui.label(RichText::new("Copy failed").size(13.5).color(Color32::RED));
    }
    (clicked, response)
}

fn copy_text(ui: &Ui, value: &str) -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        // Browsers without a secure context (plain HTTP on a LAN address) have
        // no navigator.clipboard. Use the legacy selection-based path.
        if web_sys::window().is_some_and(|window| !window.is_secure_context()) {
            return copy_text_fallback(value);
        }
    }
    ui.ctx().copy_text(value.to_string());
    true
}

/// Keep text selection enabled in a detail pane even when an ancestor table
/// disabled it for row clicks.
pub(crate) fn allow_text_selection(ui: &mut Ui) {
    let interaction = &mut ui.style_mut().interaction;
    interaction.selectable_labels = true;
    interaction.multi_widget_text_select = true;
}

/// True when the primary button was clicked inside this row. Selectable labels
/// consume the click, so the row response alone is not enough.
pub(crate) fn row_clicked(response: &Response) -> bool {
    response.container_contains_pointer()
        && response.ctx.input(|input| {
            input.pointer.primary_clicked()
                && input
                    .pointer
                    .interact_pos()
                    .is_some_and(|pos| response.rect.contains(pos))
        })
}

/// True when the primary button was double-clicked inside this row.
pub(crate) fn row_double_clicked(response: &Response) -> bool {
    response.container_contains_pointer()
        && response.ctx.input(|input| {
            input
                .pointer
                .button_double_clicked(egui::PointerButton::Primary)
                && input
                    .pointer
                    .interact_pos()
                    .is_some_and(|pos| response.rect.contains(pos))
        })
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn copy_text_fallback(value: &str) -> bool {
    use wasm_bindgen::JsCast;

    let Some(document) = web_sys::window().and_then(|window| window.document()) else {
        return false;
    };
    let previous_focus = document.active_element();
    let Ok(element) = document.create_element("textarea") else {
        return false;
    };
    let Ok(textarea) = element.dyn_into::<web_sys::HtmlTextAreaElement>() else {
        return false;
    };
    textarea.set_value(value);
    let _ = textarea.set_attribute(
        "style",
        "position:fixed;left:-10000px;top:0;opacity:0;pointer-events:none;",
    );
    let Some(body) = document.body() else {
        return false;
    };
    if body.append_child(&textarea).is_err() {
        return false;
    }
    textarea.select();
    let copied = document
        .dyn_into::<web_sys::HtmlDocument>()
        .ok()
        .and_then(|document| document.exec_command("copy").ok())
        .unwrap_or(false);
    textarea.remove();
    if let Some(element) =
        previous_focus.and_then(|element| element.dyn_into::<web_sys::HtmlElement>().ok())
    {
        let _ = element.focus();
    }
    copied
}

struct HexBuffer<'a> {
    text: &'a mut String,
    /// Cursor position after an insertion that re-spaced the text.
    cursor_after: Option<usize>,
}

struct HexBufferMarker;

/// Character index just after the first `digits` hex digits in `text`.
fn cursor_after_digits(text: &str, digits: usize) -> usize {
    if digits == 0 {
        return 0;
    }
    let mut seen = 0;
    for (index, character) in text.chars().enumerate() {
        if character.is_ascii_hexdigit() {
            seen += 1;
            if seen == digits {
                return index + 1;
            }
        }
    }
    text.chars().count()
}

impl egui::TextBuffer for HexBuffer<'_> {
    fn is_mutable(&self) -> bool {
        true
    }

    fn as_str(&self) -> &str {
        self.text
    }

    fn insert_text(&mut self, input: &str, char_index: egui::text::CharIndex) -> usize {
        let digits: String = {
            let mut output = String::new();
            let mut chars = input.chars().peekable();
            while let Some(character) = chars.next() {
                if character == '0' && matches!(chars.peek(), Some('x' | 'X')) {
                    chars.next();
                    continue;
                }
                if character.is_ascii_hexdigit() {
                    output.push(character.to_ascii_lowercase());
                }
            }
            output
        };
        if digits.is_empty() {
            return 0;
        }

        let mut chars: Vec<char> = self.text.chars().collect();
        let digits_before = chars
            .iter()
            .take(char_index.0.min(chars.len()))
            .filter(|character| character.is_ascii_hexdigit())
            .count();
        let at_end = char_index.0 >= chars.len();
        let inserted = if at_end {
            let mut inserted = 0;
            let mut digit_count = chars
                .iter()
                .filter(|character| character.is_ascii_hexdigit())
                .count();
            for digit in digits.chars() {
                chars.push(digit);
                inserted += 1;
                digit_count += 1;
                if digit_count.is_multiple_of(2) && chars.last().is_some_and(|c| *c != ' ') {
                    chars.push(' ');
                    inserted += 1;
                }
            }
            *self.text = chars.into_iter().collect();
            inserted
        } else {
            let index = char_index.0.min(chars.len());
            for (offset, digit) in digits.chars().enumerate() {
                chars.insert(index + offset, digit);
            }
            let digits: String = chars
                .into_iter()
                .filter(|character| character.is_ascii_hexdigit())
                .collect();
            *self.text = crate::model::normalize_hex_text(&digits);
            digits.len()
        };
        let total_digits = digits_before + digits.chars().count();
        self.cursor_after = Some(if at_end {
            self.text.chars().count()
        } else {
            cursor_after_digits(self.text, total_digits)
        });
        inserted
    }

    fn delete_char_range(&mut self, char_range: std::ops::Range<egui::text::CharIndex>) {
        <String as egui::TextBuffer>::delete_char_range(self.text, char_range);
    }

    fn type_id(&self) -> std::any::TypeId {
        std::any::TypeId::of::<HexBufferMarker>()
    }
}

/// Hex text field that rejects non-hex characters at the buffer level and
/// inserts a space every two digits while typing or pasting at the end.
pub fn hex_input(
    ui: &mut Ui,
    text: &mut String,
    hint: &str,
    multiline: bool,
    rows: usize,
    width: f32,
) -> bool {
    hex_input_response(ui, text, hint, multiline, rows, width).0
}

/// Same as [`hex_input`], but also returns the response so the caller can
/// restore focus or detect Enter.
pub fn hex_input_response(
    ui: &mut Ui,
    text: &mut String,
    hint: &str,
    multiline: bool,
    rows: usize,
    width: f32,
) -> (bool, egui::Response) {
    let mut buffer = HexBuffer {
        text,
        cursor_after: None,
    };
    let edit = if multiline {
        TextEdit::multiline(&mut buffer)
            .desired_width(width)
            .desired_rows(rows)
            .font(TextStyle::Monospace)
    } else {
        TextEdit::singleline(&mut buffer)
            .desired_width(width)
            .font(TextStyle::Monospace)
    };
    let mut output = edit.hint_text(hint).show(ui);
    if output.response.changed()
        && let Some(cursor) = buffer.cursor_after.take()
    {
        output
            .state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::one(
                egui::text::CCursor::new(cursor),
            )));
        output.state.store(ui.ctx(), output.response.id);
    }
    let changed = output.response.changed();
    let response = output.response.response;
    (changed, response)
}

/// Numeric text field. Non-digit characters are rejected before they can enter
/// the buffer; separators can be allowed for comma-separated lists.
pub fn numeric_input(
    ui: &mut Ui,
    text: &mut String,
    hint: &str,
    width: f32,
    separators: bool,
) -> bool {
    numeric_text_input(ui, text, hint, width, separators, false)
}

/// Numeric input that also accepts a single leading minus sign.
pub fn signed_numeric_input(ui: &mut Ui, text: &mut String, hint: &str, width: f32) -> bool {
    numeric_text_input(ui, text, hint, width, false, true)
}

fn numeric_text_input(
    ui: &mut Ui,
    text: &mut String,
    hint: &str,
    width: f32,
    separators: bool,
    allow_negative: bool,
) -> bool {
    let edit = TextEdit::singleline(text)
        .hint_text(hint)
        .desired_width(width);
    let mut output = edit.show(ui);
    if output.response.changed() {
        let allowed = |character: char| {
            character.is_ascii_digit()
                || (separators && matches!(character, ',' | ';' | ' '))
                || (allow_negative && character == '-')
        };
        let previous_chars = text.chars().count();
        let cursor_index = output.cursor_range.map_or(previous_chars, |range| {
            range.primary.index.0.min(previous_chars)
        });
        let cursor_was_at_end = cursor_index >= previous_chars;
        let allowed_before = text
            .chars()
            .take(cursor_index)
            .filter(|c| allowed(*c))
            .count();
        let filtered: String = text.chars().filter(|c| allowed(*c)).collect();
        let filtered = if allow_negative {
            normalize_signed(&filtered)
        } else {
            filtered
        };
        if *text != filtered {
            *text = filtered;
            let new_len = text.chars().count();
            let cursor = if cursor_was_at_end {
                new_len
            } else {
                allowed_before.min(new_len)
            };
            let cursor = egui::text::CCursor::new(cursor);
            output
                .state
                .cursor
                .set_char_range(Some(egui::text::CCursorRange::one(cursor)));
            output.state.store(ui.ctx(), output.response.id);
        }
        true
    } else {
        false
    }
}

fn normalize_signed(text: &str) -> String {
    let negative = text.contains('-');
    let digits: String = text
        .chars()
        .filter(|character| character.is_ascii_digit())
        .collect();
    if negative {
        format!("-{digits}")
    } else {
        digits
    }
}

/// Compact, non-interactive chip used for tags and labels.
pub fn chip(ui: &mut Ui, theme: UiTheme, text: &str, tone: Tone) {
    let color = tone.color(theme);
    Frame::new()
        .fill(color.gamma_multiply(0.12))
        .stroke(Stroke::new(1.0, color.gamma_multiply(0.45)))
        .corner_radius(9)
        .inner_margin(Margin::symmetric(6, 1))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(12.0).color(color));
        });
}

fn paint_chip_focus(ui: &Ui, response: &Response, palette: &Palette, corner_radius: u8) {
    if !response.has_focus() {
        return;
    }
    let rect = response.rect;
    ui.painter().rect_stroke(
        rect.expand(1.5),
        egui::CornerRadius::same(corner_radius + 1),
        Stroke::new(
            1.5,
            palette
                .accent
                .gamma_multiply(if ui.visuals().dark_mode { 0.55 } else { 0.4 }),
        ),
        egui::StrokeKind::Outside,
    );
    ui.painter().rect_stroke(
        rect.shrink(0.5),
        egui::CornerRadius::same(corner_radius),
        Stroke::new(2.0, palette.accent),
        egui::StrokeKind::Inside,
    );
}

/// Compact toggleable filter chip.
pub fn filter_chip_response(
    ui: &mut Ui,
    theme: UiTheme,
    selected: bool,
    enabled: bool,
    label: &str,
) -> Response {
    let palette = palette(theme);
    let active = selected || enabled;
    let color = if selected {
        palette.accent
    } else if enabled {
        palette.muted
    } else {
        palette.muted.gamma_multiply(0.45)
    };
    let text = RichText::new(label).size(13.5).color(color);
    let response = ui.add_enabled(
        active,
        egui::Button::new(text)
            .fill(if selected {
                palette.accent.gamma_multiply(0.16)
            } else {
                egui::Color32::TRANSPARENT
            })
            .stroke(Stroke::new(
                1.0,
                if selected {
                    palette.accent
                } else if enabled {
                    palette.border
                } else {
                    palette.border.gamma_multiply(0.45)
                },
            ))
            .corner_radius(9)
            .small(),
    );
    paint_chip_focus(ui, &response, &palette, 9);
    response
}

/// Compact toggleable filter chip. Returns true when clicked.
pub fn filter_chip(
    ui: &mut Ui,
    theme: UiTheme,
    selected: bool,
    enabled: bool,
    label: &str,
) -> bool {
    filter_chip_response(ui, theme, selected, enabled, label).clicked()
}

/// Removable filter chip rendered as a single button.
///
/// This is one widget and therefore wraps correctly inside
/// [`Ui::horizontal_wrapped`]. Clicking anywhere on the chip removes it.
pub fn removable_chip_button_response(
    ui: &mut Ui,
    theme: UiTheme,
    text: &str,
    tone: Tone,
) -> Response {
    let color = tone.color(theme);
    let response = ui
        .add(
            egui::Button::new(RichText::new(format!("{text}  ×")).size(13.5).color(color))
                .fill(color.gamma_multiply(0.12))
                .stroke(Stroke::new(1.0, color.gamma_multiply(0.45)))
                .corner_radius(9)
                .small(),
        )
        .on_hover_text("Remove filter");
    paint_chip_focus(ui, &response, &palette(theme), 9);
    response
}

/// Removable filter chip button; returns true when clicked.
pub fn removable_chip_button(ui: &mut Ui, theme: UiTheme, text: &str, tone: Tone) -> bool {
    removable_chip_button_response(ui, theme, text, tone).clicked()
}

/// Width of a [`Ui::small_button`] with the given label, including padding.
pub fn small_button_width(ui: &Ui, text: &str) -> f32 {
    let font = TextStyle::Button.resolve(ui.style());
    let color = ui.visuals().text_color();
    let galley = ui.fonts_mut(|fonts| fonts.layout_no_wrap(text.to_owned(), font, color));
    galley.size().x + 2.0 * ui.spacing().button_padding.x
}

/// Single-line text field that grows with its contents up to `max_width`.
///
/// egui's `TextEdit` only accepts a fixed desired width, so this measures the
/// current text (or hint) and applies the clamp before laying out the field.
pub fn auto_width_text_edit(
    ui: &mut Ui,
    text: &mut String,
    hint: &str,
    min_width: f32,
    max_width: f32,
) -> Response {
    let font_id = TextStyle::Body.resolve(ui.style());
    let measured = if text.is_empty() { hint } else { text.as_str() };
    let galley = ui.fonts_mut(|fonts| {
        fonts.layout_no_wrap(measured.to_string(), font_id, Color32::PLACEHOLDER)
    });
    let width = (galley.size().x + 18.0).clamp(min_width, max_width);
    let response = ui.add(
        TextEdit::singleline(text)
            .hint_text(hint)
            .desired_width(width),
    );
    record_auto_focus_response(ui, &response);
    response
}

/// Full-width read-only value field with a copy action. Long values scroll
/// horizontally; multiline values wrap instead.
pub fn copy_field(ui: &mut Ui, theme: UiTheme, label: &str, value: &str, multiline: bool) {
    let palette = palette(theme);
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).size(13.5).color(palette.muted));
        copy_button(ui, value);
    });
    let available = (ui.available_width() - 10.0).max(120.0);
    egui::Frame::new()
        .fill(palette.input)
        .inner_margin(Margin::symmetric(6, 4))
        .show(ui, |ui| {
            ui.set_width(available);
            let text = RichText::new(value).monospace().color(palette.text);
            if multiline {
                ui.add(Label::new(text).selectable(true).wrap());
            } else {
                egui::ScrollArea::horizontal()
                    .id_salt(ui.next_auto_id())
                    .show_focus_scroll(ui, |ui| {
                        ui.add(
                            Label::new(text)
                                .selectable(true)
                                .wrap_mode(egui::TextWrapMode::Extend),
                        );
                    });
            }
        });
}

/// Fixed dialog header.
pub fn dialog_header(ui: &mut Ui, theme: UiTheme, title: &str, subtitle: Option<&str>) {
    ui.label(RichText::new(title).size(21.0).strong());
    if let Some(subtitle) = subtitle {
        ui.label(
            RichText::new(subtitle)
                .size(14.0)
                .color(palette(theme).muted),
        );
    }
    ui.add_space(4.0);
    ui.separator();
}

/// Scrollable dialog body with a bounded height so the footer stays visible.
/// The height is also capped by the viewport so the modal never grows past the
/// window at the minimum supported size (960x600).
pub fn dialog_body(ui: &mut Ui, max_height: f32, body: impl FnOnce(&mut Ui)) {
    let viewport_cap = (ui.ctx().content_rect().height() - 220.0).max(120.0);
    let max_height = max_height.min(viewport_cap);
    ScrollArea::vertical()
        .max_height(max_height)
        .auto_shrink([false, true])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
        .show_focus_scroll(ui, |ui| {
            keyboard_scroll(ui, ui.rect_contains_pointer(ui.max_rect()));
            body(ui);
        });
}

/// Fixed dialog footer with right-aligned actions and an optional error on the
/// same row. The error is truncated before it can squeeze or move the actions.
pub fn dialog_footer(
    ui: &mut Ui,
    theme: UiTheme,
    error: Option<&str>,
    footer: impl FnOnce(&mut Ui),
) {
    ui.add_space(4.0);
    ui.separator();
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            footer(ui);
            if let Some(error) = error {
                let remaining = ui.available_width();
                if remaining > 8.0 {
                    ui.allocate_ui_with_layout(
                        Vec2::new(remaining, ui.spacing().interact_size.y),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.add_space(8.0);
                            ui.add(
                                Label::new(RichText::new(error).color(palette(theme).red))
                                    .truncate(),
                            );
                        },
                    );
                }
            }
        });
    });
}

pub fn dialog_width(ui: &mut Ui, width: f32) {
    ui.set_min_width(width);
    ui.set_max_width(width);
}

/// Standard confirmation modal with Cancel and a destructive action.
/// Returns `Some(true)` to confirm, `Some(false)` to cancel, or `None` while
/// the dialog is still open.
pub fn confirm_modal(
    ctx: &Context,
    theme: UiTheme,
    id: &str,
    title: &str,
    detail: &str,
    confirm_label: &str,
) -> Option<bool> {
    let palette = palette(theme);
    let mut result = None;
    let response = egui::Modal::new(Id::unique(id))
        .frame(modal_frame(theme))
        .show(ctx, |ui| {
            dialog_width(ui, 400.0);
            dialog_header(ui, theme, title, None);
            dialog_body(ui, 180.0, |ui| {
                ui.label(detail);
            });
            dialog_footer(ui, theme, None, |ui| {
                if ui.button("Cancel").clicked() {
                    result = Some(false);
                }
                if ui
                    .button(RichText::new(confirm_label).color(palette.red))
                    .clicked()
                {
                    result = Some(true);
                }
            });
            false
        });
    if response.should_close() && result.is_none() {
        result = Some(false);
    }
    result
}

/// Standard modal frame. `Modal` already supplies a backdrop and window frame.
pub fn modal_frame(theme: UiTheme) -> Frame {
    let palette = palette(theme);
    Frame::new()
        .fill(palette.panel)
        .stroke(Stroke::new(1.0, palette.border))
        .corner_radius(8)
        .inner_margin(Margin::same(14))
}

pub fn show_toasts(ctx: &Context, theme: UiTheme, toasts: &[Toast]) {
    if toasts.is_empty() {
        return;
    }
    let palette = palette(theme);
    egui::Area::new(Id::unique("hodeco-toasts"))
        .anchor(Align2::RIGHT_BOTTOM, Vec2::new(-16.0, -28.0))
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            ui.set_max_width(460.0);
            for toast in toasts.iter().rev() {
                let color = toast.tone.color(theme);
                Frame::new()
                    .fill(palette.panel)
                    .stroke(Stroke::new(1.0, color))
                    .corner_radius(6)
                    .inner_margin(Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new(toast.text.clone()).color(palette.text));
                        });
                    });
                ui.add_space(4.0);
            }
        });
}

/// Renders a parameter value with a type-appropriate read-only representation.
pub fn param_value_text(
    kind: hodeco_contract::domain::ParamType,
    value: &serde_json::Value,
) -> String {
    use hodeco_contract::domain::ParamType;
    match kind {
        ParamType::Bool => value
            .as_bool()
            .map(|value| if value { "true" } else { "false" }.to_string())
            .unwrap_or_else(|| value.to_string()),
        ParamType::Int | ParamType::Uint => value.to_string(),
        ParamType::String => value.as_str().unwrap_or_default().to_string(),
        ParamType::Bytes => value.as_str().unwrap_or_default().to_string(),
        ParamType::Duration => format_duration_value(value)
            .or_else(|| value.as_str().map(str::to_string))
            .unwrap_or_else(|| value.to_string()),
        ParamType::Size => format_size_value(value)
            .or_else(|| value.as_str().map(str::to_string))
            .unwrap_or_else(|| value.to_string()),
        ParamType::FileMode => value
            .as_str()
            .map(str::to_string)
            .unwrap_or_else(|| value.to_string()),
        ParamType::Json => value.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::TextBuffer as _;

    #[test]
    fn param_value_text_formats_duration_and_size_units() {
        use hodeco_contract::domain::ParamType;
        assert_eq!(
            param_value_text(ParamType::Duration, &serde_json::json!(5_000)),
            "5 s"
        );
        assert_eq!(
            param_value_text(ParamType::Duration, &serde_json::json!(1_600)),
            "1600 ms"
        );
        assert_eq!(
            param_value_text(ParamType::Size, &serde_json::json!(10_485_760)),
            "10 MiB"
        );
        assert_eq!(
            param_value_text(ParamType::Duration, &serde_json::json!("15 s")),
            "15 s"
        );
    }

    #[test]
    fn page_navigation_uses_the_supplied_visible_page_size() {
        assert_eq!(ListNav::PageDown.apply(Some(5), 100, 20), 25);
        assert_eq!(ListNav::PageUp.apply(Some(45), 100, 20), 25);
        assert_eq!(ListNav::PageDown.apply(Some(95), 100, 20), 99);
        assert_eq!(ListNav::PageUp.apply(Some(5), 100, 20), 0);
        assert_eq!(ListNav::PageDown.apply(None, 100, 20), 20);
        assert_eq!(ListNav::PageUp.apply(None, 100, 20), 0);
    }

    #[test]
    fn dialog_footer_error_stays_on_the_action_row() {
        let ctx = egui::Context::default();
        let mut heights = Vec::new();
        for error in [None, Some("a service for COM4 already exists")] {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(800.0, 600.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    ui.vertical(|ui| {
                        ui.set_width(720.0);
                        let top = ui.cursor().top();
                        dialog_footer(ui, UiTheme::Dark, error, |ui| {
                            let _ = ui.button("Cancel");
                            let _ = ui.button("Add service");
                        });
                        heights.push(ui.min_rect().bottom() - top);
                    });
                },
            );
            output.textures_delta.clear();
        }
        assert!((heights[0] - heights[1]).abs() < 1.0);
    }

    #[test]
    fn combo_popup_width_grows_for_long_labels() {
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            },
            |ui| {
                let items = vec![
                    (0u8, "3  Hallway dimmer".to_string()),
                    (
                        1u8,
                        "17  A very long device label that does not fit in 200 points (Living room)"
                            .to_string(),
                    ),
                ];
                let width = fit_popup_width(ui, 200.0, &items);
                assert!(width > 200.0, "popup width did not grow: {width}");
                assert!(
                    width <= POPUP_MAX_WIDTH,
                    "popup width exceeded the cap: {width}"
                );
            },
        );
        output.textures_delta.clear();
    }

    #[test]
    fn signed_numbers_keep_one_leading_minus() {
        assert_eq!(normalize_signed("-5"), "-5");
        assert_eq!(normalize_signed("5-"), "-5");
        assert_eq!(normalize_signed("--5"), "-5");
        assert_eq!(normalize_signed("1-2"), "-12");
        assert_eq!(normalize_signed("42"), "42");
    }

    #[test]
    fn hex_buffer_rejects_noise_and_groups_at_the_end() {
        let mut text = String::new();
        let cursor = {
            let mut buffer = HexBuffer {
                text: &mut text,
                cursor_after: None,
            };
            assert_eq!(buffer.insert_text("ab0x10g", egui::text::CharIndex(0)), 6);
            buffer.cursor_after
        };
        assert_eq!(text, "ab 10 ");
        assert_eq!(cursor, Some(text.chars().count()));

        {
            let mut buffer = HexBuffer {
                text: &mut text,
                cursor_after: None,
            };
            assert_eq!(buffer.insert_text("xyz", egui::text::CharIndex(6)), 0);
        }
        assert_eq!(text, "ab 10 ");
    }

    fn parts(value: &str, allow_millis: bool) -> Option<(u64, TimeUnit)> {
        time::parse_parts(value, TimeUnit::editor_units(allow_millis))
            .map(|parts| (parts.amount, parts.unit))
    }

    #[test]
    fn duration_parts_keep_the_literal_unit() {
        assert_eq!(parts("60 m", false), Some((60, TimeUnit::Minutes)));
        assert_eq!(parts("60 s", false), Some((60, TimeUnit::Seconds)));
        assert_eq!(parts("1 h", false), Some((1, TimeUnit::Hours)));
    }

    #[test]
    fn duration_parts_only_offer_milliseconds_when_requested() {
        assert_eq!(parts("150 ms", false), None);
        assert_eq!(parts("150 ms", true), Some((150, TimeUnit::Milliseconds)));
        assert_eq!(parts("0.25s", true), Some((250, TimeUnit::Milliseconds)));
    }

    #[test]
    fn scroll_area_focus_scroll_keeps_tab_focus_visible() {
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(420.0, 260.0));
        let first_id = std::cell::Cell::new(None);
        let last_id = std::cell::Cell::new(None);
        let initial_last = std::cell::Cell::new(None);
        let run = |events: Vec<egui::Event>| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        ScrollArea::vertical()
                            .id_salt("focus-scroll-test")
                            .max_height(180.0)
                            .auto_shrink([false, false])
                            .show_focus_scroll(ui, |ui| {
                                for index in 0..24usize {
                                    let response = ui.button(format!("button {index}"));
                                    if index == 0 {
                                        first_id.set(Some(response.id));
                                    }
                                    if index == 23 {
                                        last_id.set(Some(response.id));
                                        if initial_last.get().is_none() {
                                            initial_last.set(Some(response.rect));
                                        }
                                    }
                                }
                            });
                    });
                },
            );
            output.textures_delta.clear();
            output
        };
        let _ = run(Vec::new());
        let first_id = first_id.get().expect("first button id");
        let last_id = last_id.get().expect("last button id");
        let initial_last = initial_last.get().expect("last button rect");
        assert!(initial_last.top() > screen.bottom());

        ctx.memory_mut(|memory| memory.request_focus(first_id));
        let _ = run(Vec::new());
        for _ in 0..40 {
            let _ = run(vec![egui::Event::Key {
                key: egui::Key::Tab,
                physical_key: Some(egui::Key::Tab),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }]);
            if ctx.memory(|memory| memory.focused()) == Some(last_id) {
                break;
            }
        }
        assert_eq!(ctx.memory(|memory| memory.focused()), Some(last_id));
        for _ in 0..30 {
            let _ = run(Vec::new());
        }
        let last_rect = ctx
            .read_response(last_id)
            .expect("last button response")
            .rect;
        assert!(
            last_rect.top() >= screen.top() && last_rect.bottom() <= screen.bottom(),
            "Tab to the last button did not scroll it into view: {last_rect:?}"
        );
        assert!(last_rect.top() < initial_last.top() - 100.0);

        for _ in 0..40 {
            let _ = run(vec![egui::Event::Key {
                key: egui::Key::Tab,
                physical_key: Some(egui::Key::Tab),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::SHIFT,
            }]);
            let _ = run(Vec::new());
            if ctx.memory(|memory| memory.focused()) == Some(first_id) {
                break;
            }
        }
        assert_eq!(ctx.memory(|memory| memory.focused()), Some(first_id));
        for _ in 0..30 {
            let _ = run(Vec::new());
        }
        let first_rect = ctx
            .read_response(first_id)
            .expect("first button response")
            .rect;
        assert!(
            first_rect.top() >= screen.top() && first_rect.bottom() <= screen.bottom(),
            "Shift+Tab back to the first button did not scroll it into view: {first_rect:?}"
        );
    }

    #[test]
    fn selected_row_controls_flow_down_to_the_last_row_and_exit() {
        let ctx = egui::Context::default();
        let row0a = Id::unique("row0a");
        let row0b = Id::unique("row0b");
        let row1a = Id::unique("row1a");
        let row1b = Id::unique("row1b");
        let row2a = Id::unique("row2a");
        let controls = [(0, row0a), (0, row0b), (1, row1a), (1, row1b), (2, row2a)];
        let mut chain = Vec::new();
        let mut last_row_chain = Vec::new();
        let mut no_selection_chain = Vec::new();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            begin_focus_chain(ui.ctx(), true);
            record_row_focus_controls(ui, Some(1), &controls);
            chain = finish_focus_chain(ui.ctx());

            begin_focus_chain(ui.ctx(), true);
            record_row_focus_controls(ui, Some(2), &controls);
            last_row_chain = finish_focus_chain(ui.ctx());

            begin_focus_chain(ui.ctx(), true);
            record_row_focus_controls(ui, None, &controls);
            no_selection_chain = finish_focus_chain(ui.ctx());
        });
        output.textures_delta.clear();
        assert_eq!(chain, vec![row1a, row1b, row2a]);
        assert_eq!(last_row_chain, vec![row2a]);
        assert_eq!(no_selection_chain, vec![row0a, row0b, row1a, row1b, row2a]);
    }

    #[test]
    fn hex_buffer_keeps_the_cursor_after_a_mid_string_insert() {
        let mut text = "01 03".to_string();
        let cursor = {
            let mut buffer = HexBuffer {
                text: &mut text,
                cursor_after: None,
            };
            buffer.insert_text("a", egui::text::CharIndex(3));
            buffer.cursor_after
        };
        assert_eq!(text, "01 a0 3");
        assert_eq!(cursor, Some(4));
    }
}
