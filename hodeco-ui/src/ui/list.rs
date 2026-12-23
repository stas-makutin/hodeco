//! Shared selection, keyboard navigation, and table rendering for list views.
//!
//! Every selectable table in the UI uses [`ListControls`] for keyboard
//! navigation and selection, and [`TableList`] for rendering. Scroll requests
//! are one-shot and only come from discrete navigation events (keyboard
//! movement, row-action Tab handoff, or explicit restore flags), never from the
//! persistent selection alone. Last-row scroll targets use minimal scrolling so
//! they stay reachable and do not leave an egui scroll animation running
//! forever (which shows up as a blinking selected row).

use crate::theme::UiTheme;
use crate::ui::widgets::{self, ListNav, ScrollAreaFocusExt as _};
use egui::Ui;
use egui_extras::{TableBuilder, TableRow};

/// How Enter behaves while the list itself owns keyboard focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum EnterAction {
    /// Leave Enter alone for the view.
    #[default]
    None,
    /// Select the first row when needed and signal activation.
    Activate,
}

/// Inputs for [`ListControls::begin`].
pub(crate) struct ListControlsRequest<'a> {
    pub salt: &'a str,
    pub selected: Option<usize>,
    pub len: usize,
    /// Row used when keyboard navigation starts without a selection.
    pub fallback: usize,
    /// Rows moved by PageUp/PageDown.
    pub page_step: usize,
    /// Whether keyboard navigation is active (typically no dialog is open).
    pub keyboard_enabled: bool,
    /// Capture Tab on the list to move focus into the selected row's actions.
    pub row_action_tab: bool,
    pub enter: EnterAction,
}

/// Selection and keyboard state for one list frame.
pub(crate) struct ListControls {
    pub id: egui::Id,
    /// Selection after applying keyboard navigation / Tab row-action focus.
    pub selected: Option<usize>,
    /// Row whose action controls should be focused on Tab handoff.
    pub action_row: usize,
    pub focus_row_actions: bool,
    /// True when Enter should activate the selected row.
    pub activate: bool,
    /// One-shot row to scroll to on this frame. Only set for keyboard
    /// navigation or row-action focus handoff; never for persistent selection.
    pub scroll_to: Option<usize>,
}

impl ListControls {
    pub fn begin(ui: &mut Ui, theme: UiTheme, request: ListControlsRequest<'_>) -> Self {
        let len = request.len;
        let nav = if request.keyboard_enabled && len > 0 {
            widgets::list_nav_global(ui)
        } else {
            None
        };
        let focus = widgets::list_focus_with_tab(
            ui,
            theme,
            request.salt,
            nav.is_some(),
            false,
            request.row_action_tab,
        );
        if nav.is_some() && !focus.focused {
            ui.ctx().memory_mut(|memory| memory.request_focus(focus.id));
        }
        let focus_row_actions = request.row_action_tab && widgets::list_tab_pressed(ui, focus.id);
        let mut selected = request.selected.filter(|index| *index < len);
        let mut action_row = selected.unwrap_or(0).min(len.saturating_sub(1));
        if focus_row_actions && len > 0 {
            selected = Some(action_row);
        }
        let mut activate = false;
        if let Some(nav) = nav {
            let last = len.saturating_sub(1);
            let next = nav.apply_from(
                selected,
                request.fallback.min(last),
                last,
                request.page_step.max(1),
            );
            selected = Some(next);
            action_row = next;
            if nav == ListNav::Activate {
                activate = true;
            }
        } else if focus.focused
            && len > 0
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter))
        {
            match request.enter {
                EnterAction::None => {}
                EnterAction::Activate => {
                    if selected.is_none() {
                        selected = Some(0);
                        action_row = 0;
                    }
                    activate = true;
                }
            }
        }
        let scroll_to = if nav.is_some() || focus_row_actions {
            selected
        } else {
            None
        };
        if len > 0 {
            widgets::record_focus_id(ui.ctx(), focus.id);
        }
        Self {
            id: focus.id,
            selected,
            action_row,
            focus_row_actions,
            activate,
            scroll_to,
        }
    }

    /// Applies a row click and makes the list the keyboard focus target.
    pub fn select_clicked(&mut self, ui: &Ui, index: usize) {
        self.selected = Some(index);
        ui.ctx().memory_mut(|memory| memory.request_focus(self.id));
    }
}

/// Shared keyboard selection helper for lists that persist selection outside
/// the shared table wrapper (windowed logs and virtualized lists).
///
/// Returns `(selected, nav)` after applying arrow/page/home/end navigation and
/// Enter selection when the list has focus. Callers must only use `nav` (or an
/// explicit one-shot restore flag) to request scrolling.
#[allow(clippy::too_many_arguments)]
pub(crate) fn list_selection(
    ui: &mut Ui,
    theme: UiTheme,
    salt: &str,
    selected: Option<usize>,
    len: usize,
    fallback: usize,
    page_step: usize,
    keyboard_enabled: bool,
) -> (Option<usize>, Option<ListNav>) {
    let nav = if keyboard_enabled && len > 0 {
        widgets::list_nav_global(ui)
    } else {
        None
    };
    let focus = widgets::list_focus_with_tab(ui, theme, salt, nav.is_some(), false, false);
    let mut selected = selected.filter(|index| *index < len);
    if let Some(nav) = nav {
        selected = Some(nav.apply_from(
            selected,
            fallback.min(len.saturating_sub(1)),
            len.saturating_sub(1),
            page_step.max(1),
        ));
    }
    if focus.focused
        && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter))
        && selected.is_none()
    {
        selected = Some(0);
    }
    if len > 0 {
        widgets::record_focus_id(ui.ctx(), focus.id);
    }
    (selected, nav)
}

/// Which click checks select a table row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RowClick {
    /// Rows are not click-selectable.
    None,
    /// The row response or raw pointer clicks inside the row, so selectable
    /// labels and other click-consuming cell content still select the row.
    ResponseOrRaw,
}

/// Shared horizontal scrolling + selectable table rendering.
pub(crate) struct TableList<'a> {
    table_id: &'a str,
    horizontal_id: &'a str,
    min_width: f32,
    rows: usize,
    row_height: f32,
    header_height: f32,
    selected: Option<usize>,
    scroll_to: Option<usize>,
    striped: bool,
    resizable: bool,
    row_click: RowClick,
    selectable_labels: bool,
    max_scroll_height: Option<f32>,
    auto_shrink_y: bool,
}

impl<'a> TableList<'a> {
    pub fn new(
        table_id: &'a str,
        horizontal_id: &'a str,
        min_width: f32,
        rows: usize,
        row_height: f32,
        header_height: f32,
        selected: Option<usize>,
    ) -> Self {
        Self {
            table_id,
            horizontal_id,
            min_width,
            rows,
            row_height,
            header_height,
            selected,
            scroll_to: None,
            striped: true,
            resizable: true,
            row_click: RowClick::None,
            selectable_labels: false,
            max_scroll_height: None,
            auto_shrink_y: true,
        }
    }

    /// One-shot scroll target. Pass [`ListControls::scroll_to`] or an explicit
    /// one-shot restore target, never the persistent selection.
    pub fn scroll_to(mut self, row: Option<usize>) -> Self {
        self.scroll_to = row;
        self
    }

    pub fn row_click(mut self, mode: RowClick) -> Self {
        self.row_click = mode;
        self
    }

    pub fn max_scroll_height(mut self, height: f32) -> Self {
        self.max_scroll_height = Some(height);
        self
    }

    /// Renders the table and returns the row index clicked this frame, if any.
    pub fn show(
        self,
        ui: &mut Ui,
        configure: impl FnOnce(TableBuilder<'_>) -> TableBuilder<'_>,
        add_header: impl FnOnce(&mut TableRow<'_, '_>),
        mut add_row: impl FnMut(&mut TableRow<'_, '_>),
    ) -> Option<usize> {
        if self.selectable_labels {
            widgets::allow_text_selection(ui);
        }
        let mut clicked = None;
        egui::ScrollArea::horizontal()
            .id_salt(self.horizontal_id)
            .auto_shrink([false, self.auto_shrink_y])
            .show_focus_scroll(ui, |ui| {
                ui.set_min_width(self.min_width);
                let sense = if self.row_click == RowClick::None {
                    egui::Sense::hover()
                } else {
                    egui::Sense::CLICK
                };
                let mut table = TableBuilder::new(ui)
                    .id_salt(self.table_id)
                    .striped(self.striped)
                    .resizable(self.resizable)
                    .sense(sense)
                    .cell_layout(egui::Layout::left_to_right(egui::Align::Center));
                if let Some(max_height) = self.max_scroll_height {
                    table = table.max_scroll_height(max_height);
                }
                table = configure(table);
                if let Some(index) = self.scroll_to {
                    // `None` scrolls just enough to make the row visible. Using
                    // `Align::Center` on the last row leaves an unreachable
                    // scroll target and keeps egui animating forever.
                    table = table.scroll_to_row(index, None);
                }
                table
                    .header(self.header_height, |mut header_row| {
                        add_header(&mut header_row);
                    })
                    .body(|body| {
                        body.rows(self.row_height, self.rows, |mut table_row| {
                            let index = table_row.index();
                            table_row.set_selected(self.selected == Some(index));
                            add_row(&mut table_row);
                            if self.row_click != RowClick::None {
                                let response = table_row.response();
                                let row_clicked = match self.row_click {
                                    RowClick::None => false,
                                    RowClick::ResponseOrRaw => {
                                        response.clicked() || widgets::row_clicked(&response)
                                    }
                                };
                                if row_clicked {
                                    clicked = Some(index);
                                }
                            }
                        });
                    });
            });
        clicked
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request<'a>(selected: Option<usize>, len: usize) -> ListControlsRequest<'a> {
        ListControlsRequest {
            salt: "test-list",
            selected,
            len,
            fallback: 0,
            page_step: 2,
            keyboard_enabled: true,
            row_action_tab: false,
            enter: EnterAction::None,
        }
    }

    #[test]
    fn persistent_last_row_selection_does_not_request_scrolling() {
        let ctx = egui::Context::default();
        let mut scroll_to = Some(Some(0));
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let controls = ListControls::begin(ui, UiTheme::Dark, request(Some(2), 3));
            scroll_to = Some(controls.scroll_to);
        });
        output.textures_delta.clear();
        assert_eq!(
            scroll_to,
            Some(None),
            "selection alone must never request a scroll every frame"
        );
    }

    #[test]
    fn keyboard_navigation_requests_a_one_shot_scroll() {
        let ctx = egui::Context::default();
        let mut scroll_to = None;
        let input = egui::RawInput {
            events: vec![egui::Event::Key {
                key: egui::Key::ArrowDown,
                physical_key: Some(egui::Key::ArrowDown),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            let controls = ListControls::begin(ui, UiTheme::Dark, request(Some(1), 3));
            scroll_to = controls.scroll_to;
        });
        output.textures_delta.clear();
        assert_eq!(scroll_to, Some(2));
    }
}
