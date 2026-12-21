//! Full-page per-task persistent run history.

use super::super::App;
use super::runs;
use crate::client::{RequestTag, TaskHistoryPageKind};
use crate::model;
use crate::ui::widgets;
use crate::ui::widgets::ScrollAreaFocusExt as _;

use chrono::{Duration, Utc};
use egui::{RichText, Ui};
use egui_extras::{Column, TableBuilder};
use hodeco_contract::api::Method;
use hodeco_contract::api::payloads::TasksHistoryParams;
use hodeco_contract::domain::{MessageOrder, RunOutcome, RunSummary, TaskRun, TriggerType};
use serde_json::json;
use uuid::Uuid;

/// Rows fetched per window for the virtualized run history. The window is a
/// data cache only; navigation uses the absolute run total.
pub(crate) const WINDOW_ROWS: u32 = 500;

const TABLE_HEADER_HEIGHT: f32 = 26.0;
/// Minimum width for all history columns; narrower windows scroll sideways.
const TASK_HISTORY_MIN_WIDTH: f32 = 900.0;

#[derive(Debug, Clone)]
pub struct TaskHistoryUi {
    pub task_id: String,
    pub task_name: String,
    /// Loaded window in oldest-first display order.
    pub runs: Vec<RunSummary>,
    /// Matching retained run count.
    pub total: u64,
    pub loading: bool,
    pub error: Option<String>,
    pub selected: Option<Uuid>,
    /// Absolute oldest-first row of the list cursor. It is valid independently
    /// of the loaded window; the selection resolves to a run ID once the row
    /// is loaded.
    pub cursor_row: Option<u64>,
    pub detail: Option<TaskRun>,
    pub detail_loading: bool,
    pub detail_error: Option<String>,
    pub generation: u64,
    pub scroll_to_bottom: bool,
    pub scroll_to_selected: bool,
    /// Body height of the history table in the last frame.
    pub list_height: f32,
    pub visible_start: u64,
    pub visible_rows: usize,
    pub window_offset: u64,
    pub window_loading: bool,
    pub triggers: Vec<(String, TriggerType)>,
    pub filter_type: Option<TriggerType>,
    pub filter_trigger: Option<String>,
    pub filter_outcome: Option<RunOutcome>,
    pub period_hours: u32,
}

impl TaskHistoryUi {
    /// Keeps the trigger-ID filter consistent with the trigger-type filter.
    fn sync_trigger_filter(&mut self) {
        let Some(filter_type) = self.filter_type else {
            return;
        };
        if self.filter_trigger.as_ref().is_some_and(|id| {
            !self
                .triggers
                .iter()
                .any(|(trigger_id, kind)| trigger_id == id && *kind == filter_type)
        }) {
            self.filter_trigger = None;
        }
    }

    pub fn new(task_id: String, task_name: String, triggers: Vec<(String, TriggerType)>) -> Self {
        Self {
            task_id,
            task_name,
            triggers,
            runs: Vec::new(),
            total: 0,
            loading: false,
            error: None,
            selected: None,
            cursor_row: None,
            detail: None,
            detail_loading: false,
            detail_error: None,
            generation: 0,
            scroll_to_bottom: true,
            scroll_to_selected: false,
            list_height: 0.0,
            visible_start: 0,
            visible_rows: 10,
            window_offset: 0,
            window_loading: false,
            filter_type: None,
            filter_trigger: None,
            filter_outcome: None,
            period_hours: 0,
        }
    }

    fn has_selection(&self) -> bool {
        self.selected.is_some() || self.cursor_row.is_some() || self.detail.is_some()
    }

    fn clear_selection(&mut self) {
        self.selected = None;
        self.cursor_row = None;
        self.detail = None;
        self.detail_loading = false;
        self.detail_error = None;
        self.scroll_to_selected = false;
    }

    fn run_at(&self, row: usize) -> Option<&RunSummary> {
        row.checked_sub(self.window_offset as usize)
            .and_then(|local| self.runs.get(local))
    }

    /// Resolves the cursor to a run ID once its row is loaded. Returns the ID
    /// only when it differs from the current selection.
    fn resolve_cursor(&mut self) -> Option<Uuid> {
        let row = self.cursor_row?;
        if row >= self.total {
            self.cursor_row = None;
            return None;
        }
        let run = usize::try_from(row).ok().and_then(|row| self.run_at(row))?;
        (self.selected != Some(run.id)).then_some(run.id)
    }
}

fn page_params(dialog: &TaskHistoryUi, kind: TaskHistoryPageKind) -> TasksHistoryParams {
    let from =
        (dialog.period_hours > 0).then(|| Utc::now() - Duration::hours(dialog.period_hours as i64));
    let (order, offset) = match kind {
        TaskHistoryPageKind::Refresh => (MessageOrder::NewestFirst, 0),
        TaskHistoryPageKind::Window(offset) => (MessageOrder::OldestFirst, offset),
    };
    TasksHistoryParams {
        task_ids: vec![dialog.task_id.clone()],
        trigger_ids: dialog.filter_trigger.iter().cloned().collect(),
        types: dialog.filter_type.into_iter().collect(),
        outcomes: dialog.filter_outcome.into_iter().collect(),
        from,
        until: None,
        order,
        limit: Some(WINDOW_ROWS),
        offset,
        include_feed: true,
    }
}

pub(crate) fn request_page(app: &mut App, dialog: &mut TaskHistoryUi, kind: TaskHistoryPageKind) {
    if kind == TaskHistoryPageKind::Refresh {
        dialog.loading = true;
        dialog.cursor_row = None;
    } else {
        if dialog.window_loading || dialog.loading {
            return;
        }
        dialog.window_loading = true;
    }
    dialog.generation = dialog.generation.wrapping_add(1);
    let generation = dialog.generation;
    let params = serde_json::to_value(page_params(dialog, kind)).unwrap_or_else(|_| json!({}));
    if app.rpc(
        RequestTag::TaskHistoryPage { generation, kind },
        Method::TasksHistory,
        params,
    ) {
        if kind == TaskHistoryPageKind::Refresh {
            dialog.scroll_to_bottom = dialog.selected.is_none();
        }
        dialog.error = None;
    } else {
        dialog.loading = false;
        dialog.window_loading = false;
        dialog.error = Some("The gateway is not connected.".to_string());
    }
}

fn request_window(app: &mut App, dialog: &mut TaskHistoryUi, row: u64) {
    if dialog.loading || dialog.window_loading || dialog.total == 0 {
        return;
    }
    let page = u64::from(WINDOW_ROWS);
    let offset = row
        .saturating_sub(page / 2)
        .min(dialog.total.saturating_sub(page));
    request_page(app, dialog, TaskHistoryPageKind::Window(offset));
}

pub(crate) fn request_detail(app: &mut App, dialog: &mut TaskHistoryUi, run_id: Uuid) {
    dialog.detail = None;
    dialog.detail_error = None;
    dialog.detail_loading = true;
    if !app.rpc(
        RequestTag::TaskHistoryRunGet {
            task_id: dialog.task_id.clone(),
            run_id,
        },
        Method::TasksGetRun,
        json!({ "taskId": dialog.task_id, "runId": run_id }),
    ) {
        dialog.detail_loading = false;
        dialog.detail_error = Some("The gateway is not connected.".to_string());
    }
}

pub(crate) fn ui(app: &mut App, ui: &mut Ui) {
    let Some(mut history) = app.tasks.history.take() else {
        return;
    };
    let theme = app.theme;
    let palette = app.palette();
    let mut back = false;
    let mut refresh = false;
    let mut select = None;
    let mut detail_actions = runs::RunDetailActions::default();
    let mut leave_history = false;

    // The absolute cursor resolves as soon as its window has loaded.
    if let Some(id) = history.resolve_cursor() {
        history.selected = Some(id);
        select = Some(id);
    }

    if app.dialog.is_none()
        && !ui.ctx().any_popup_open()
        && ui.input(|input| input.key_pressed(egui::Key::Escape))
    {
        if history.has_selection() {
            history.clear_selection();
            select = None;
            ui.ctx().memory_mut(|memory| {
                if let Some(focused) = memory.focused() {
                    memory.surrender_focus(focused);
                }
                memory.stop_text_input();
            });
        } else {
            back = true;
        }
    }

    ui.horizontal(|ui| {
        if ui
            .add(egui::Button::new("← Tasks"))
            .on_hover_text("Back to tasks")
            .clicked()
        {
            back = true;
        }
        ui.add_space(8.0);
        ui.label(RichText::new("Run history log").size(18.0).strong());
        ui.label(RichText::new(&history.task_name).color(palette.muted));
        ui.label(RichText::new(&history.task_id).small().color(palette.muted));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("Close").clicked() {
                back = true;
            }
            ui.add_space(18.0);
            if ui
                .add_enabled(!history.loading, egui::Button::new("Refresh"))
                .clicked()
            {
                refresh = true;
            }
            ui.add_space(12.0);
            ui.label(
                RichText::new(format!("{} runs", history.total))
                    .small()
                    .color(palette.muted),
            );
        });
    });
    ui.horizontal_wrapped(|ui| {
        ui.label("Trigger type");
        egui::ComboBox::from_id_salt("task-history-type-filter")
            .selected_text(
                history
                    .filter_type
                    .map(|kind| kind.label())
                    .unwrap_or("Any"),
            )
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(history.filter_type.is_none(), "Any")
                    .clicked()
                {
                    history.filter_type = None;
                    history.sync_trigger_filter();
                    refresh = true;
                }
                for kind in TriggerType::ALL {
                    if ui
                        .selectable_label(history.filter_type == Some(kind), kind.label())
                        .clicked()
                    {
                        history.filter_type = Some(kind);
                        history.sync_trigger_filter();
                        refresh = true;
                    }
                }
            });
        ui.label("Trigger ID");
        let filter_type = history.filter_type;
        let triggers = history.triggers.clone();
        egui::ComboBox::from_id_salt("task-history-trigger-filter")
            .selected_text(history.filter_trigger.as_deref().unwrap_or("Any"))
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(history.filter_trigger.is_none(), "Any")
                    .clicked()
                {
                    history.filter_trigger = None;
                    refresh = true;
                }
                for (id, kind) in triggers
                    .iter()
                    .filter(|(_, kind)| filter_type.is_none_or(|filter_type| *kind == filter_type))
                {
                    let label = format!("{} · {id}", kind.label());
                    if ui
                        .selectable_label(history.filter_trigger.as_deref() == Some(id), label)
                        .clicked()
                    {
                        history.filter_trigger = Some(id.clone());
                        refresh = true;
                    }
                }
            });
        ui.label("Outcome");
        egui::ComboBox::from_id_salt("task-history-outcome-filter")
            .selected_text(
                history
                    .filter_outcome
                    .map(|outcome| outcome.label())
                    .unwrap_or("Any"),
            )
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(history.filter_outcome.is_none(), "Any")
                    .clicked()
                {
                    history.filter_outcome = None;
                    refresh = true;
                }
                for outcome in RunOutcome::ALL {
                    if ui
                        .selectable_label(history.filter_outcome == Some(outcome), outcome.label())
                        .clicked()
                    {
                        history.filter_outcome = Some(outcome);
                        refresh = true;
                    }
                }
            });
        ui.label("Period");
        if widgets::period_combo(ui, "task-history-period", &mut history.period_hours) {
            refresh = true;
        }
    });
    if let Some(error) = &history.error {
        ui.label(RichText::new(error).color(palette.red));
    }
    if history.loading || history.window_loading {
        ui.horizontal(|ui| {
            ui.spinner();
        });
    }

    let total = usize::try_from(history.total).unwrap_or(usize::MAX);
    let mut selected_row = history
        .cursor_row
        .and_then(|row| usize::try_from(row).ok())
        .or_else(|| {
            history.selected.and_then(|id| {
                history
                    .runs
                    .iter()
                    .position(|run| run.id == id)
                    .map(|local| history.window_offset as usize + local)
            })
        });
    let nav = if total > 0 && app.dialog.is_none() && !ui.ctx().any_popup_open() {
        widgets::list_nav_global(ui)
    } else {
        None
    };
    if let Some(nav) = nav {
        let last = total.saturating_sub(1);
        let target = nav.apply_from(
            selected_row,
            history.visible_start as usize,
            last,
            history.visible_rows.max(1),
        );
        select = history.run_at(target).map(|run| run.id);
        selected_row = Some(target);
        if let Some(id) = select {
            if history.selected != Some(id) {
                history.detail = None;
                history.detail_error = None;
                history.detail_loading = true;
            }
            history.selected = Some(id);
            history.cursor_row = Some(target as u64);
            history.scroll_to_selected = true;
        } else {
            // The cursor is absolute and independent of the loaded window.
            history.cursor_row = Some(target as u64);
            history.scroll_to_selected = true;
            request_window(app, &mut history, target as u64);
        }
    }

    let list_focus =
        widgets::list_focus_with_tab(ui, theme, "task-history-list", nav.is_some(), false, false);
    if nav.is_some() && !list_focus.focused {
        ui.ctx()
            .memory_mut(|memory| memory.request_focus(list_focus.id));
    }
    if list_focus.focused
        && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter))
        && let Some(row) = selected_row
    {
        select = history.run_at(row).map(|run| run.id);
    }

    let full_rect = ui.available_rect_before_wrap();
    let detail_height = if history.selected.is_some() {
        360.0_f32.min((full_rect.height() - 168.0).max(140.0))
    } else {
        0.0
    };
    let gap = if detail_height > 0.0 { 8.0 } else { 0.0 };
    let table_height = (full_rect.height() - detail_height - gap).max(120.0);
    let height_changed = (history.list_height - table_height).abs() > 0.5;
    history.list_height = table_height;
    if height_changed && history.selected.is_some() {
        history.scroll_to_selected = true;
    }
    let table_body_height = (table_height - TABLE_HEADER_HEIGHT).max(60.0);
    let table_rect =
        egui::Rect::from_min_size(full_rect.min, egui::vec2(full_rect.width(), table_height));
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(table_rect)
            .layout(egui::Layout::top_down(egui::Align::Min)),
        |ui| {
            if total == 0 {
                if history.loading {
                    ui.label(RichText::new("Loading run history log...").color(palette.muted));
                } else {
                    ui.label(
                        RichText::new(
                            "No run history log. Recent completed runs appear here until the gateway restarts; enable the history log for this task to keep runs.",
                        )
                        .color(palette.muted),
                    );
                }
            } else {
                let mut first_visible = None;
                let mut last_visible = None;
                let scroll_to = if history.scroll_to_selected {
                    selected_row.map(|index| (index, None))
                } else if history.scroll_to_bottom {
                    Some((total - 1, Some(egui::Align::BOTTOM)))
                } else {
                    None
                };
                history.scroll_to_selected = false;
                history.scroll_to_bottom = false;
                if let Some((index, _)) = scroll_to
                    && history.run_at(index).is_none()
                {
                    request_window(app, &mut history, index as u64);
                }

                // Text in the table stays selectable so Ctrl+C can copy it.
                // Selectable labels consume clicks, so row selection is also
                // checked from raw pointer input below.
                ui.style_mut().interaction.selectable_labels = true;
                egui::ScrollArea::horizontal()
                    .id_salt("task-history-horizontal")
                    .auto_shrink([false, true])
                    .show_focus_scroll(ui, |ui| {
                        ui.set_min_width(TASK_HISTORY_MIN_WIDTH);
                        let mut table = TableBuilder::new(ui)
                            .id_salt("task-history-table")
                            .striped(true)
                            .resizable(true)
                            .sense(egui::Sense::hover())
                            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                            .column(Column::initial(150.0).at_least(120.0))
                            .column(Column::initial(160.0).at_least(110.0))
                            .column(Column::initial(100.0).at_least(80.0))
                            .column(Column::initial(90.0).at_least(70.0))
                            .column(Column::initial(80.0).at_least(60.0))
                            .column(Column::initial(80.0).at_least(60.0))
                            .column(Column::remainder().at_least(140.0));
                        if let Some((index, align)) = scroll_to {
                            table = table.scroll_to_row(index, align);
                        }
                        table
                            .max_scroll_height(table_body_height)
                            .header(TABLE_HEADER_HEIGHT, |mut header| {
                                for (title, hover) in [
                                    ("Time", "When the run was recorded"),
                                    ("Trigger", "Trigger ID and type"),
                                    ("Outcome", "Run result"),
                                    ("Duration", "Start to finish"),
                                    ("Actions run", "Number of actions executed"),
                                    ("Next tasks", "Number of next tasks started"),
                                    ("Error", "Run error, if any"),
                                ] {
                                    header.col(|ui| {
                                        ui.label(RichText::new(title).strong())
                                            .on_hover_text(hover);
                                    });
                                }
                            })
                            .body(|body| {
                                body.rows(28.0, total, |mut row| {
                                    let index = row.index();
                                    if first_visible.is_none() {
                                        first_visible = Some(index);
                                    }
                                    last_visible = Some(index);
                                    let is_cursor = history.cursor_row == Some(index as u64);
                                    let Some(run) = history.run_at(index) else {
                                        if is_cursor {
                                            row.set_selected(true);
                                        }
                                        row.col(|ui| {
                                            ui.label(
                                                RichText::new("Loading…")
                                                    .small()
                                                    .color(palette.muted),
                                            );
                                        });
                                        for _ in 1..7 {
                                            row.col(|_| {});
                                        }
                                        return;
                                    };
                                    row.set_selected(
                                        history.selected == Some(run.id) || is_cursor,
                                    );
                                    row.col(|ui| {
                                        ui.label(
                                            RichText::new(model::format_datetime(run.time))
                                                .small(),
                                        );
                                    });
                                    row.col(|ui| {
                                        ui.label(
                                            RichText::new(format!(
                                                "{} · {}",
                                                run.trigger.kind.label(),
                                                run.trigger.id
                                            ))
                                            .small(),
                                        );
                                    });
                                    row.col(|ui| {
                                        let color = match run.outcome {
                                            RunOutcome::Succeeded => palette.green,
                                            RunOutcome::Failed => palette.red,
                                            RunOutcome::Cancelled => palette.amber,
                                        };
                                        ui.label(
                                            RichText::new(run.outcome.label()).small().color(color),
                                        );
                                    });
                                    row.col(|ui| {
                                        let duration = run.finished_at - run.started_at;
                                        ui.label(
                                            RichText::new(model::format_duration(duration)).small(),
                                        );
                                    });
                                    row.col(|ui| {
                                        ui.label(RichText::new(run.action_count.to_string()).small());
                                    });
                                    row.col(|ui| {
                                        ui.label(RichText::new(run.next_count.to_string()).small());
                                    });
                                    row.col(|ui| {
                                        if let Some(error) = &run.error {
                                            ui.label(
                                                RichText::new(error).small().color(palette.red),
                                            );
                                        } else {
                                            ui.label(RichText::new("—").color(palette.muted));
                                        }
                                    });
                                    let run_id = run.id;
                                    let response = row.response();
                                    if response.clicked() || widgets::row_clicked(&response) {
                                        if history.selected == Some(run_id) {
                                            history.clear_selection();
                                            selected_row = None;
                                        } else {
                                            history.selected = Some(run_id);
                                            history.cursor_row = Some(index as u64);
                                            selected_row = Some(index);
                                            select = Some(run_id);
                                        }
                                    }
                                });
                            });
                    });

                history.visible_start = first_visible.unwrap_or(0) as u64;
                history.visible_rows = first_visible.zip(last_visible).map_or(0, |(first, last)| {
                    last.saturating_sub(first).saturating_add(1)
                });
                if let (Some(first), Some(last)) = (first_visible, last_visible) {
                    let window_start = history.window_offset;
                    let window_end = window_start + history.runs.len() as u64;
                    let first = first as u64;
                    let last = last as u64;
                    if history.runs.is_empty() || first < window_start || last >= window_end {
                        let target = if first < window_start { first } else { last };
                        request_window(app, &mut history, target);
                    }
                }
            }
        },
    );
    if history.selected.is_some() {
        let detail_rect = egui::Rect::from_min_max(
            egui::pos2(
                full_rect.min.x,
                (table_rect.bottom() + gap).min(full_rect.bottom()),
            ),
            full_rect.max,
        );
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(detail_rect)
                .layout(egui::Layout::top_down(egui::Align::Min)),
            |ui| {
                detail_actions = detail_frame(app, ui, &mut history);
            },
        );
    }

    if let Some(id) = detail_actions.locate_message {
        app.locate_message(id);
    }
    if let Some((task_id, run_id)) = detail_actions.open_run {
        app.open_run(&task_id, run_id);
        leave_history = true;
    }

    if let Some(run_id) = select {
        history.selected = Some(run_id);
        request_detail(app, &mut history, run_id);
    }
    if refresh {
        request_page(app, &mut history, TaskHistoryPageKind::Refresh);
    }

    if back || leave_history {
        app.tasks.history = None;
    } else {
        app.tasks.history = Some(history);
    }
}

fn detail_frame(app: &App, ui: &mut Ui, history: &mut TaskHistoryUi) -> runs::RunDetailActions {
    let Some(run_id) = history.selected else {
        return runs::RunDetailActions::default();
    };
    let palette = app.palette();
    let mut close = false;
    let mut detail_actions = runs::RunDetailActions::default();
    egui::Frame::new()
        .fill(palette.panel)
        .stroke(egui::Stroke::new(1.0, palette.border))
        .inner_margin(egui::Margin::symmetric(12, 8))
        .show(ui, |ui| {
            widgets::allow_text_selection(ui);
            ui.set_min_width(ui.available_width());
            ui.set_min_height(360.0);
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Run detail").strong());
                ui.label(
                    RichText::new(run_id.to_string())
                        .small()
                        .color(palette.muted),
                );
                if history.detail_loading {
                    ui.spinner();
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Close").clicked() {
                        close = true;
                    }
                    if let Some(run) = &history.detail
                        && ui.button("Copy JSON").clicked()
                    {
                        ui.ctx().copy_text(model::pretty_json(run));
                    }
                });
            });
            if let Some(error) = &history.detail_error {
                ui.label(RichText::new(error).color(palette.red));
            } else if let Some(run) = history.detail.clone() {
                egui::ScrollArea::vertical()
                    .id_salt("task-history-detail")
                    .max_height(320.0)
                    .auto_shrink([false, false])
                    .show_focus_scroll(ui, |ui| {
                        detail_actions = runs::detail_ui(ui, &run, app);
                    });
            }
        });
    if close {
        history.clear_selection();
    }
    detail_actions
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offsets_are_sent_to_api() {
        let dialog = TaskHistoryUi::new("task".to_string(), "Task".to_string(), Vec::new());
        let params = page_params(&dialog, TaskHistoryPageKind::Window(150));
        assert_eq!(params.order, MessageOrder::OldestFirst);
        assert_eq!(params.offset, 150);
        assert!(params.until.is_none());

        let params = page_params(&dialog, TaskHistoryPageKind::Refresh);
        assert_eq!(params.order, MessageOrder::NewestFirst);
        assert_eq!(params.offset, 0);
    }

    fn run(id: u128) -> RunSummary {
        let now = Utc::now();
        RunSummary {
            id: Uuid::from_u128(id),
            task_id: "task".to_string(),
            time: now,
            started_at: now,
            delayed_until: None,
            finished_at: now,
            trigger: hodeco_contract::domain::TriggerRef {
                id: "manual".to_string(),
                kind: TriggerType::Manual,
            },
            outcome: RunOutcome::Succeeded,
            action_count: 0,
            next_count: 0,
            error: None,
        }
    }

    #[test]
    fn cursor_row_resolves_only_when_its_window_loaded() {
        let mut dialog = TaskHistoryUi::new("task".to_string(), "Task".to_string(), Vec::new());
        dialog.total = 200;
        dialog.window_offset = 100;
        dialog.runs = vec![run(1), run(2)];

        dialog.cursor_row = Some(101);
        assert_eq!(dialog.resolve_cursor(), Some(Uuid::from_u128(2)));
        assert_eq!(
            dialog.cursor_row,
            Some(101),
            "the cursor stays absolute after resolution"
        );

        dialog.selected = Some(Uuid::from_u128(2));
        assert_eq!(dialog.resolve_cursor(), None);
        assert_eq!(dialog.cursor_row, Some(101));

        dialog.cursor_row = Some(5);
        assert_eq!(dialog.resolve_cursor(), None);
        assert_eq!(
            dialog.cursor_row,
            Some(5),
            "an unloaded target must survive until its window arrives"
        );

        dialog.total = 5;
        assert_eq!(dialog.resolve_cursor(), None);
        assert_eq!(dialog.cursor_row, None, "stale targets are dropped");
    }

    #[test]
    fn escape_clears_cursor_and_selected_run() {
        let mut dialog = TaskHistoryUi::new("task".to_string(), "Task".to_string(), Vec::new());
        assert!(!dialog.has_selection());
        dialog.cursor_row = Some(7);
        assert!(dialog.has_selection());
        dialog.selected = Some(Uuid::from_u128(1));
        dialog.clear_selection();
        assert!(!dialog.has_selection());
        assert_eq!(dialog.cursor_row, None);
        assert_eq!(dialog.selected, None);
    }

    #[test]
    fn filters_are_sent_to_api() {
        let mut dialog = TaskHistoryUi::new("task".to_string(), "Task".to_string(), Vec::new());
        dialog.filter_type = Some(TriggerType::Schedule);
        dialog.filter_trigger = Some("evening".to_string());
        dialog.filter_outcome = Some(RunOutcome::Failed);
        dialog.period_hours = 1;

        let params = page_params(&dialog, TaskHistoryPageKind::Refresh);
        assert_eq!(params.task_ids, vec!["task".to_string()]);
        assert_eq!(params.trigger_ids, vec!["evening".to_string()]);
        assert_eq!(params.types, vec![TriggerType::Schedule]);
        assert_eq!(params.outcomes, vec![RunOutcome::Failed]);
        assert!(params.from.is_some());
        assert!(params.until.is_none());
        assert!(params.include_feed);
    }

    #[test]
    fn trigger_filter_is_cleared_when_it_does_not_match_the_type() {
        let mut dialog = TaskHistoryUi::new(
            "task".to_string(),
            "Task".to_string(),
            vec![("evening".to_string(), TriggerType::Schedule)],
        );
        dialog.filter_trigger = Some("evening".to_string());
        dialog.filter_type = Some(TriggerType::Manual);
        dialog.sync_trigger_filter();
        assert_eq!(dialog.filter_trigger, None);

        dialog.filter_trigger = Some("evening".to_string());
        dialog.filter_type = Some(TriggerType::Schedule);
        dialog.sync_trigger_filter();
        assert_eq!(dialog.filter_trigger.as_deref(), Some("evening"));
    }
}
