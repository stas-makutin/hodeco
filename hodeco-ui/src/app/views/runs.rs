//! Runs list and inline run detail pane.

use super::super::{App, MessageView};
use crate::model;
use crate::ui::widgets;
use crate::ui::widgets::ScrollAreaFocusExt as _;

use chrono::{DateTime, Duration, Utc};
use egui::{RichText, Ui};
use egui_extras::{Column, TableBuilder};
use hodeco_contract::api::payloads::MessageTimeRange;
use hodeco_contract::domain::{
    ActionOutcome, HttpMethodCode, Message, NextConditionCode, RunAction, RunOutcome, RunStage,
    RunSummary, RunTrigger, SelectorOutcome, TaskRun, TriggerRef, TriggerType,
};
use hodeco_contract::utils::Base64Bytes;
use std::collections::BTreeSet;

pub(crate) const RUN_PAGE_LIMIT: u32 = 200;
pub(crate) const RUN_LIST_CAP: usize = 1_000;

pub(crate) fn sorted_runs(mut runs: Vec<RunSummary>) -> Vec<RunSummary> {
    runs.sort_by_key(|run| (run.time, run.id));
    let mut seen = BTreeSet::new();
    runs.retain(|run| seen.insert(run.id));
    runs
}

/// Filters nothing; page bounds for run windows. `period_from` is the filter
/// cutoff. Older pages continue with the newest-first bounds, Newer pages with
/// the oldest-first bounds.
pub(crate) fn run_page_bounds(
    period_from: Option<DateTime<Utc>>,
    kind: crate::client::RunPageKind,
    older_next: &Option<MessageTimeRange>,
    newer_next: &Option<MessageTimeRange>,
) -> (
    Option<DateTime<Utc>>,
    Option<DateTime<Utc>>,
    hodeco_contract::domain::MessageOrder,
) {
    use hodeco_contract::domain::MessageOrder;
    match kind {
        crate::client::RunPageKind::Refresh => (period_from, None, MessageOrder::NewestFirst),
        crate::client::RunPageKind::Older => {
            let bounds = older_next.as_ref();
            (
                bounds.and_then(|bounds| bounds.from).or(period_from),
                bounds.and_then(|bounds| bounds.until),
                MessageOrder::NewestFirst,
            )
        }
        crate::client::RunPageKind::Newer => {
            let bounds = newer_next.as_ref();
            (
                bounds.and_then(|bounds| bounds.from).or(period_from),
                bounds.and_then(|bounds| bounds.until),
                MessageOrder::OldestFirst,
            )
        }
    }
}

/// Whether a page request of `kind` may start for a run window in the given
/// state. Refresh always proceeds; Older/Newer require no in-flight request
/// and a server-provided bound pair to continue from.
pub(crate) fn run_page_request_allowed(
    kind: crate::client::RunPageKind,
    loading: bool,
    loading_older: bool,
    loading_newer: bool,
    older_next: &Option<MessageTimeRange>,
    newer_next: &Option<MessageTimeRange>,
) -> bool {
    if kind != crate::client::RunPageKind::Refresh && loading {
        return false;
    }
    match kind {
        crate::client::RunPageKind::Refresh => true,
        crate::client::RunPageKind::Older => {
            !(loading_older || loading_newer || older_next.is_none())
        }
        crate::client::RunPageKind::Newer => {
            !(loading_newer || loading_older || newer_next.is_none())
        }
    }
}

/// Prepends an older page and trims the newest rows past the local cap,
/// repairing `newer_next` so the trimmed rows remain fetchable.
pub(crate) fn window_prepend_older(
    runs: &mut Vec<RunSummary>,
    newer_next: &mut Option<MessageTimeRange>,
    incoming: Vec<RunSummary>,
    cap: usize,
) {
    let mut merged = incoming;
    merged.extend(std::mem::take(runs));
    *runs = sorted_runs(merged);
    if runs.len() > cap {
        let excess = runs.len() - cap;
        let from = runs[runs.len() - excess].time;
        runs.truncate(cap);
        *newer_next = Some(MessageTimeRange {
            from: Some(from),
            until: newer_next.as_ref().and_then(|next| next.until),
        });
    }
}

/// Appends a newer page and trims the oldest rows past the local cap,
/// repairing `older_next` so the trimmed rows remain fetchable.
pub(crate) fn window_append_newer(
    runs: &mut Vec<RunSummary>,
    older_next: &mut Option<MessageTimeRange>,
    incoming: Vec<RunSummary>,
    cap: usize,
) {
    let mut merged = std::mem::take(runs);
    merged.extend(incoming);
    *runs = sorted_runs(merged);
    if runs.len() > cap {
        let excess = runs.len() - cap;
        let until = runs[excess - 1]
            .time
            .checked_add_signed(chrono::TimeDelta::nanoseconds(1));
        runs.drain(0..excess);
        *older_next = Some(MessageTimeRange {
            from: older_next.as_ref().and_then(|next| next.from),
            until,
        });
    }
}

/// Re-derives both paging bound pairs from the current window edges after
/// rows were removed out-of-band (for example `events.taskRunDropped`). Each
/// pair keeps its far-side edge and moves its known edge just outside the
/// retained rows so later pages do not skip or re-fetch them.
pub(crate) fn window_repair_bounds(
    runs: &[RunSummary],
    older_next: &mut Option<MessageTimeRange>,
    newer_next: &mut Option<MessageTimeRange>,
) {
    let (Some(first), Some(last)) = (runs.first(), runs.last()) else {
        *older_next = None;
        *newer_next = None;
        return;
    };
    if let Some(older) = older_next {
        let from = older.from;
        *older_next = Some(MessageTimeRange {
            from,
            until: first
                .time
                .checked_sub_signed(chrono::TimeDelta::nanoseconds(1)),
        });
    }
    if let Some(newer) = newer_next {
        let until = newer.until;
        *newer_next = Some(MessageTimeRange {
            from: last
                .time
                .checked_add_signed(chrono::TimeDelta::nanoseconds(1)),
            until,
        });
    }
}

#[derive(Debug, Default)]
pub(crate) struct RunDetailActions {
    pub open_run: Option<(String, uuid::Uuid)>,
    pub locate_message: Option<uuid::Uuid>,
}

#[derive(Debug, Clone)]
pub(crate) struct RunningRun {
    pub id: uuid::Uuid,
    pub task_id: String,
    pub trigger: TriggerRef,
    pub started_at: DateTime<Utc>,
    pub delayed_until: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
enum RunActivation {
    Running(uuid::Uuid),
    History(String, uuid::Uuid),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RunOutcomeFilter {
    Running,
    Outcome(RunOutcome),
}

impl RunOutcomeFilter {
    pub(crate) const ALL: [Self; 4] = [
        Self::Running,
        Self::Outcome(RunOutcome::Succeeded),
        Self::Outcome(RunOutcome::Failed),
        Self::Outcome(RunOutcome::Cancelled),
    ];

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Running => "Running",
            Self::Outcome(outcome) => outcome.label(),
        }
    }
}

pub(crate) fn clear_run_selection(app: &mut App) {
    app.runs.selected = None;
    app.runs.selected_running = None;
    app.runs.selected_index = None;
    app.runs.detail = None;
    app.runs.detail_loading = false;
    app.runs.detail_error = None;
}

fn activation_matches(app: &App, activation: &RunActivation) -> bool {
    match activation {
        RunActivation::Running(id) => app.runs.selected_running == Some(*id),
        RunActivation::History(task_id, run_id) => app
            .runs
            .selected
            .as_ref()
            .is_some_and(|(task, run)| task == task_id && run == run_id),
    }
}

fn apply_run_activation(app: &mut App, activation: RunActivation) {
    match activation {
        RunActivation::Running(id) => {
            app.runs.selected = None;
            app.runs.selected_running = Some(id);
            app.runs.detail = None;
            app.runs.detail_loading = false;
            app.runs.detail_error = None;
        }
        RunActivation::History(task_id, run_id) => app.select_run(&task_id, run_id),
    }
}

#[derive(Debug)]
pub(crate) struct RunsUi {
    /// Completed runs in oldest-first display order.
    pub runs: Vec<RunSummary>,
    pub running: Vec<RunningRun>,
    pub loading: bool,
    pub loading_older: bool,
    pub loading_newer: bool,
    pub older_next: Option<MessageTimeRange>,
    pub newer_next: Option<MessageTimeRange>,
    pub error: Option<String>,
    pub filter_task: Option<String>,
    pub filter_type: Option<TriggerType>,
    pub filter_outcome: Option<RunOutcomeFilter>,
    pub period_hours: u32,
    pub at_bottom: bool,
    pub scroll_to_bottom: bool,
    pub scroll_to_selected: bool,
    pub scroll_anchor: Option<uuid::Uuid>,
    /// Height available to the run table in the last frame.
    pub list_height: f32,
    /// Rows visible in the run table in the last frame.
    pub visible_rows: usize,
    pub selected: Option<(String, uuid::Uuid)>,
    pub selected_running: Option<uuid::Uuid>,
    pub selected_index: Option<usize>,
    pub detail: Option<TaskRun>,
    pub detail_loading: bool,
    pub detail_error: Option<String>,
    pub cancelling: BTreeSet<uuid::Uuid>,
    pub generation: u64,
    pub pending_new: usize,
    /// Finish events received while a feed page is in flight.
    pub pending_feed: Vec<RunSummary>,
    /// Runs dropped while a feed page is in flight.
    pub pending_dropped: std::collections::HashSet<uuid::Uuid>,
}

impl RunsUi {
    pub fn filter_matches(&self, run: &RunSummary) -> bool {
        self.filter_task
            .as_ref()
            .is_none_or(|task| task == &run.task_id)
            && self.filter_type.is_none_or(|kind| kind == run.trigger.kind)
            && self.filter_outcome.is_none_or(|filter| match filter {
                RunOutcomeFilter::Running => false,
                RunOutcomeFilter::Outcome(outcome) => outcome == run.outcome,
            })
    }

    pub fn running_matches(&self, run: &RunningRun) -> bool {
        self.filter_task
            .as_ref()
            .is_none_or(|task| task == &run.task_id)
            && self.filter_type.is_none_or(|kind| kind == run.trigger.kind)
            && !matches!(self.filter_outcome, Some(RunOutcomeFilter::Outcome(_)))
    }
}

impl Default for RunsUi {
    fn default() -> Self {
        Self {
            runs: Vec::new(),
            running: Vec::new(),
            loading: false,
            loading_older: false,
            loading_newer: false,
            older_next: None,
            newer_next: None,
            error: None,
            filter_task: None,
            filter_type: None,
            filter_outcome: None,
            period_hours: 24,
            at_bottom: true,
            scroll_to_bottom: false,
            scroll_to_selected: false,
            scroll_anchor: None,
            list_height: 0.0,
            visible_rows: 10,
            selected: None,
            selected_running: None,
            selected_index: None,
            detail: None,
            detail_loading: false,
            detail_error: None,
            cancelling: BTreeSet::new(),
            generation: 0,
            pending_new: 0,
            pending_feed: Vec::new(),
            pending_dropped: std::collections::HashSet::new(),
        }
    }
}

pub(crate) fn ui(app: &mut App, ui: &mut Ui) {
    let theme = app.theme;
    let palette = app.palette();
    let live = app.gateway.phase().is_live();
    if (app.runs.selected.is_some() || app.runs.selected_running.is_some())
        && app.dialog.is_none()
        && !ui.ctx().any_popup_open()
        && ui.input(|input| input.key_pressed(egui::Key::Escape))
    {
        clear_run_selection(app);
        ui.ctx().memory_mut(|memory| {
            if let Some(focused) = memory.focused() {
                memory.surrender_focus(focused);
            }
            memory.stop_text_input();
        });
    }
    widgets::suspend_focus_chain(ui.ctx());
    run_context(app, ui);
    widgets::resume_focus_chain(ui.ctx());

    let task_options: Vec<(String, String)> = app
        .tasks
        .tasks
        .iter()
        .map(|info| (info.task.id.clone(), info.task.name.to_string()))
        .collect();
    let visible_completed = app
        .runs
        .runs
        .iter()
        .filter(|run| app.runs.filter_matches(run))
        .count();

    widgets::page_header(
        ui,
        theme,
        "Runs",
        Some(&if app.runs.running.is_empty() {
            format!("{visible_completed} recent")
        } else {
            format!(
                "{visible_completed} recent · {} running",
                app.runs.running.len()
            )
        }),
        |ui| {
            let refresh = ui.add_enabled(live, egui::Button::new("Refresh"));
            if live {
                widgets::record_focus_response(ui, &refresh);
            }
            if refresh.clicked() {
                app.refresh_runs();
            }
        },
    );

    ui.horizontal_wrapped(|ui| {
        ui.label("Task");
        let task_filter = egui::ComboBox::from_id_salt("runs-task-filter")
            .selected_text(
                app.runs
                    .filter_task
                    .as_ref()
                    .and_then(|id| task_options.iter().find(|(task, _)| task == id))
                    .map(|(_, name)| name.clone())
                    .unwrap_or_else(|| "Any".to_string()),
            )
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(app.runs.filter_task.is_none(), "Any")
                    .clicked()
                {
                    app.runs.filter_task = None;
                    app.refresh_runs();
                }
                for (id, name) in &task_options {
                    if ui
                        .selectable_label(app.runs.filter_task.as_deref() == Some(id), name)
                        .clicked()
                    {
                        app.runs.filter_task = Some(id.clone());
                        app.refresh_runs();
                    }
                }
            });
        widgets::record_focus_response(ui, &task_filter.response);
        ui.label("Trigger");
        let type_filter = egui::ComboBox::from_id_salt("runs-type-filter")
            .selected_text(
                app.runs
                    .filter_type
                    .map(|kind| kind.label())
                    .unwrap_or("Any"),
            )
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(app.runs.filter_type.is_none(), "Any")
                    .clicked()
                {
                    app.runs.filter_type = None;
                    app.refresh_runs();
                }
                for kind in TriggerType::ALL {
                    if ui
                        .selectable_label(app.runs.filter_type == Some(kind), kind.label())
                        .clicked()
                    {
                        app.runs.filter_type = Some(kind);
                        app.refresh_runs();
                    }
                }
            });
        widgets::record_focus_response(ui, &type_filter.response);
        ui.label("Outcome");
        let outcome_filter = egui::ComboBox::from_id_salt("runs-outcome-filter")
            .selected_text(
                app.runs
                    .filter_outcome
                    .map(|outcome| outcome.label())
                    .unwrap_or("Any"),
            )
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(app.runs.filter_outcome.is_none(), "Any")
                    .clicked()
                {
                    app.runs.filter_outcome = None;
                    app.refresh_runs();
                }
                for outcome in RunOutcomeFilter::ALL {
                    if ui
                        .selectable_label(app.runs.filter_outcome == Some(outcome), outcome.label())
                        .clicked()
                    {
                        app.runs.filter_outcome = Some(outcome);
                        app.refresh_runs();
                    }
                }
            });
        widgets::record_focus_response(ui, &outcome_filter.response);
        ui.label("Period");
        if widgets::period_combo(ui, "runs-period", &mut app.runs.period_hours) {
            app.refresh_runs();
        }
        if app.runs.loading {
            ui.spinner();
        }
        if app.runs.pending_new > 0 {
            let response = ui.button(format!("{} new run(s)", app.runs.pending_new));
            widgets::record_focus_response(ui, &response);
            if response.clicked() {
                app.runs.pending_new = 0;
                app.runs.scroll_anchor = None;
                app.runs.scroll_to_bottom = true;
                app.runs.at_bottom = true;
            }
        }
        if app.runs.loading_older || app.runs.loading_newer {
            ui.spinner();
        }
        if let Some(error) = &app.runs.error {
            ui.label(RichText::new(error).color(palette.red));
        }
    });
    ui.add_space(4.0);

    let mut running: Vec<RunningRun> = app
        .runs
        .running
        .iter()
        .filter(|run| app.runs.running_matches(run))
        .cloned()
        .collect();
    running.sort_by_key(|run| run.started_at);
    let runs: Vec<RunSummary> = app
        .runs
        .runs
        .iter()
        .filter(|run| app.runs.filter_matches(run))
        .cloned()
        .collect();
    let completed_count = runs.len();
    let running_count = running.len();
    let total = completed_count + running_count;
    let activation_for = |index: usize| -> Option<RunActivation> {
        if index < completed_count {
            runs.get(index)
                .map(|run| RunActivation::History(run.task_id.clone(), run.id))
        } else {
            running
                .get(index - completed_count)
                .map(|run| RunActivation::Running(run.id))
        }
    };
    let selected_by_id = app
        .runs
        .selected_running
        .and_then(|id| {
            running
                .iter()
                .position(|run| run.id == id)
                .map(|index| index + completed_count)
        })
        .or_else(|| {
            app.runs.selected.as_ref().and_then(|(task, id)| {
                runs.iter()
                    .position(|run| run.task_id == *task && run.id == *id)
            })
        });
    if (app.runs.selected.is_some() || app.runs.selected_running.is_some())
        && selected_by_id.is_none()
    {
        clear_run_selection(app);
    }
    let mut selected =
        selected_by_id.or_else(|| app.runs.selected_index.filter(|index| *index < total));
    let nav = if app.dialog.is_none() && total > 0 {
        widgets::list_nav_global(ui)
    } else {
        None
    };
    let mut activate = None;
    if let Some(nav) = nav {
        let next = nav.apply(selected, total, app.runs.visible_rows.max(1));
        selected = Some(next);
        activate = activation_for(next);
    }
    if let Some(activation) = activate.take() {
        apply_run_activation(app, activation);
    }
    if running_count > 0 {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_secs(1));
    }
    let mut first_visible_index = None;
    let mut last_visible_index = None;
    let mut action_focus_id = None;
    let mut row_focus = Vec::new();
    let list_height = ui.available_height();
    let height_changed = (app.runs.list_height - list_height).abs() > 0.5;
    app.runs.list_height = list_height;
    if height_changed && selected.is_some() {
        app.runs.scroll_to_selected = true;
    }
    let scroll_to = if nav.is_some() {
        selected.map(|index| (index, None))
    } else if app.runs.scroll_to_selected {
        selected.map(|index| (index, None))
    } else if let Some(anchor) = app.runs.scroll_anchor.take() {
        runs.iter()
            .position(|run| run.id == anchor)
            .map(|index| (index, None))
    } else if app.runs.scroll_to_bottom && total > 0 {
        Some((total - 1, Some(egui::Align::BOTTOM)))
    } else {
        None
    };
    app.runs.scroll_to_selected = false;
    app.runs.scroll_to_bottom = false;

    let cancel_available = selected
        .and_then(|index| index.checked_sub(completed_count))
        .and_then(|index| running.get(index))
        .is_some_and(|run| !app.runs.cancelling.contains(&run.id));
    let list_focus = widgets::list_focus_with_tab(
        ui,
        theme,
        "runs-list",
        nav.is_some(),
        false,
        cancel_available,
    );
    if nav.is_some() && !list_focus.focused {
        ui.ctx()
            .memory_mut(|memory| memory.request_focus(list_focus.id));
    }
    if total > 0 {
        widgets::record_focus_id(ui.ctx(), list_focus.id);
    }
    let focus_row_actions = cancel_available && widgets::list_tab_pressed(ui, list_focus.id);
    if list_focus.focused
        && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter))
        && let Some(activation) = selected.and_then(activation_for)
    {
        apply_run_activation(app, activation);
    }

    // Text in the table stays selectable so Ctrl+C can copy it. Selectable
    // labels consume clicks, so row selection is also checked from raw pointer
    // input below.
    ui.style_mut().interaction.selectable_labels = true;
    let ctx = ui.ctx().clone();

    egui::ScrollArea::horizontal()
        .id_salt("runs-horizontal")
        .auto_shrink([false, false])
        .show_focus_scroll(ui, |ui| {
            ui.set_min_width(1050.0);
            let mut table = TableBuilder::new(ui)
                .id_salt("runs-table")
                .striped(true)
                .resizable(true)
                .sense(egui::Sense::hover())
                .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                .column(Column::initial(150.0).at_least(120.0))
                .column(Column::initial(160.0).at_least(120.0))
                .column(Column::initial(140.0).at_least(100.0))
                .column(Column::initial(100.0).at_least(80.0))
                .column(Column::initial(90.0).at_least(70.0))
                .column(Column::initial(70.0).at_least(50.0))
                .column(Column::initial(70.0).at_least(50.0))
                .column(Column::remainder().at_least(160.0));
            if let Some((index, align)) = scroll_to {
                table = table.scroll_to_row(index, align);
            }
            table
                .header(28.0, |mut header| {
                    for (title, hover) in [
                        ("Time", "When the run was recorded"),
                        ("Task", "Task that produced the run"),
                        ("Trigger", "Trigger ID and type"),
                        ("Outcome", "Run result"),
                        ("Duration", "Start to finish"),
                        ("Control", "Row actions; Cancel is available while running"),
                        ("Next tasks", "Number of next tasks started by this run"),
                        ("Error", "Run error, if any"),
                    ] {
                        header.col(|ui| {
                            ui.label(RichText::new(title).strong()).on_hover_text(hover);
                        });
                    }
                })
                .body(|body| {
                    body.rows(30.0, total, |mut row| {
                        let index = row.index();
                        if first_visible_index.is_none() {
                            first_visible_index = Some(index);
                        }
                        last_visible_index = Some(index);
                        if index < completed_count {
                            let run = &runs[index];
                            row.set_selected(selected == Some(index));
                            row.col(|ui| {
                                ui.label(RichText::new(model::format_datetime(run.time)).small());
                            });
                            row.col(|ui| {
                                ui.label(RichText::new(&run.task_id).small());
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
                                ui.label(RichText::new(run.outcome.label()).small().color(color));
                            });
                            row.col(|ui| {
                                let duration = run.finished_at - run.started_at;
                                ui.label(RichText::new(model::format_duration(duration)).small());
                            });
                            row.col(|ui| {
                                ui.label(RichText::new("—").color(palette.muted));
                            });
                            row.col(|ui| {
                                ui.label(RichText::new(run.next_count.to_string()).small());
                            });
                            row.col(|ui| {
                                if let Some(error) = &run.error {
                                    ui.label(RichText::new(error).small().color(palette.red));
                                } else {
                                    ui.label(RichText::new("—").color(palette.muted));
                                }
                            });
                            let response = row.response();
                            if response.clicked() || widgets::row_clicked(&response) {
                                let activation =
                                    RunActivation::History(run.task_id.clone(), run.id);
                                if activation_matches(app, &activation) {
                                    clear_run_selection(app);
                                    selected = None;
                                } else {
                                    apply_run_activation(app, activation);
                                    selected = Some(index);
                                }
                                ctx.memory_mut(|memory| memory.request_focus(list_focus.id));
                            }
                        } else {
                            let run = &running[index - completed_count];
                            row.set_selected(selected == Some(index));
                            row.col(|ui| {
                                ui.label(
                                    RichText::new(model::format_datetime(run.started_at)).small(),
                                );
                            });
                            row.col(|ui| {
                                ui.label(RichText::new(&run.task_id).small());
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
                            let now = Utc::now();
                            let delayed = run
                                .delayed_until
                                .is_some_and(|delayed_until| delayed_until > now);
                            row.col(|ui| {
                                ui.horizontal(|ui| {
                                    ui.spinner();
                                    ui.label(
                                        RichText::new(if delayed { "Delayed" } else { "Running" })
                                            .small(),
                                    );
                                });
                            });
                            row.col(|ui| {
                                let response = ui.label(
                                    RichText::new(model::format_duration(now - run.started_at))
                                        .small(),
                                );
                                if let Some(delayed_until) = run.delayed_until {
                                    response.on_hover_text(format!(
                                        "Actions start at {}",
                                        model::format_datetime(delayed_until)
                                    ));
                                }
                            });
                            let mut cancel_clicked = false;
                            row.col(|ui| {
                                let cancelling = app.runs.cancelling.contains(&run.id);
                                let response = ui
                                    .push_id(("run-cancel", run.id), |ui| {
                                        ui.add_enabled(
                                            !cancelling,
                                            egui::Button::new("Cancel").small(),
                                        )
                                    })
                                    .inner;
                                if !cancelling {
                                    row_focus.push((index, response.id));
                                }
                                if !cancelling && selected == Some(index) {
                                    action_focus_id = Some(response.id);
                                }
                                if response.on_hover_text("Stop this run").clicked() {
                                    app.cancel_task_run(&run.task_id, run.id);
                                    cancel_clicked = true;
                                }
                            });
                            row.col(|ui| {
                                ui.label(RichText::new("—").color(palette.muted));
                            });
                            row.col(|ui| {
                                ui.label(RichText::new("—").color(palette.muted));
                            });
                            let response = row.response();
                            if !cancel_clicked
                                && (response.clicked() || widgets::row_clicked(&response))
                            {
                                let activation = RunActivation::Running(run.id);
                                if activation_matches(app, &activation) {
                                    clear_run_selection(app);
                                    selected = None;
                                } else {
                                    apply_run_activation(app, activation);
                                    selected = Some(index);
                                }
                                ctx.memory_mut(|memory| memory.request_focus(list_focus.id));
                            }
                        }
                    });
                });
        });
    // Tab from the selected running row moves to its Cancel action.
    if focus_row_actions {
        if let Some(id) = action_focus_id {
            ui.memory_mut(|memory| memory.request_focus(id));
        } else {
            ui.memory_mut(|memory| {
                if let Some(focused) = memory.focused() {
                    memory.surrender_focus(focused);
                }
            });
        }
    }
    widgets::record_row_focus_controls(ui, selected, &row_focus);

    app.runs.visible_rows = first_visible_index
        .zip(last_visible_index)
        .map_or(0, |(first, last)| {
            last.saturating_sub(first).saturating_add(1)
        });
    app.runs.at_bottom =
        total == 0 || last_visible_index.is_some_and(|last| last.saturating_add(1) >= total);
    if app.runs.at_bottom {
        app.runs.pending_new = 0;
    }
    if !app.runs.loading_older
        && !matches!(app.runs.filter_outcome, Some(RunOutcomeFilter::Running))
        && first_visible_index == Some(0)
        && app.runs.older_next.is_some()
    {
        app.load_older_runs();
    } else if !app.runs.loading_newer
        && completed_count > 0
        && last_visible_index.is_some_and(|last| last.saturating_add(1) >= completed_count)
        && app.runs.newer_next.is_some()
    {
        app.load_newer_runs();
    }
    app.runs.selected_index = selected;

    if total == 0 && !app.runs.loading {
        widgets::empty_state(
            ui,
            theme,
            "No runs",
            "Runs that match the current task, trigger, and period appear here.",
        );
    }
    widgets::append_deferred_focus_chains(ui.ctx());
}

fn run_context(app: &mut App, ui: &mut Ui) {
    let selected_running = app
        .runs
        .selected_running
        .and_then(|id| app.runs.running.iter().find(|run| run.id == id).cloned());
    if app.runs.selected.is_none() && selected_running.is_none() {
        return;
    }
    let palette = app.palette();
    let mut close = false;
    let mut refresh = false;
    let mut cancel = None;
    let mut detail_actions = RunDetailActions::default();
    let max_height = (ui.available_height() - 160.0).max(140.0);
    egui::Panel::bottom("hodeco-run-context")
        .resizable(true)
        .default_size(360.0)
        .min_size(140.0)
        .max_size(max_height)
        .frame(
            egui::Frame::new()
                .fill(palette.panel)
                .stroke(egui::Stroke::new(1.0, palette.border))
                .inner_margin(egui::Margin::symmetric(12, 8)),
        )
        .show(ui, |ui| {
            widgets::set_auto_focus_recording(ui.ctx(), true);
            widgets::allow_text_selection(ui);
            ui.painter().rect_filled(ui.max_rect(), 0.0, palette.panel);
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Run detail").strong());
                let run_id = selected_running
                    .as_ref()
                    .map(|run| run.id)
                    .or_else(|| app.runs.selected.as_ref().map(|(_, id)| *id));
                if let Some(run_id) = run_id {
                    ui.label(
                        RichText::new(run_id.to_string())
                            .small()
                            .color(palette.muted),
                    );
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let mut right_focus = Vec::new();
                    let close_response = ui.button("Close").on_hover_text("Close run detail");
                    right_focus.push(close_response.id);
                    if close_response.clicked() {
                        close = true;
                    }
                    ui.add_space(18.0);
                    let refresh_response = ui
                        .button("Refresh")
                        .on_hover_text("Refresh the selected run detail");
                    right_focus.push(refresh_response.id);
                    if refresh_response.clicked() {
                        refresh = true;
                    }
                    if let Some(run) = &selected_running {
                        let cancelling = app.runs.cancelling.contains(&run.id);
                        let cancel_response = ui
                            .add_enabled(!cancelling, egui::Button::new("Cancel run"))
                            .on_hover_text("Stop this run and skip its remaining next tasks");
                        if !cancelling {
                            right_focus.push(cancel_response.id);
                        }
                        if cancel_response.clicked() {
                            cancel = Some((run.task_id.clone(), run.id));
                        }
                    }
                    if selected_running.is_none()
                        && let Some(detail) = &app.runs.detail
                    {
                        let copy = ui.button("Copy JSON");
                        right_focus.push(copy.id);
                        if copy.clicked() {
                            ui.ctx().copy_text(model::pretty_json(detail));
                        }
                    }
                    right_focus.reverse();
                    widgets::record_focus_ids(ui, right_focus);
                });
            });
            ui.separator();
            let content_width = ui.available_width();
            egui::ScrollArea::both()
                .id_salt("run-context-scroll")
                .auto_shrink([false, false])
                .show_focus_scroll(ui, |ui| {
                    ui.set_max_width(content_width);
                    if let Some(run) = &selected_running {
                        running_detail_ui(ui, run, app);
                    } else if app.runs.detail_loading {
                        ui.spinner();
                    } else if let Some(error) = &app.runs.detail_error {
                        ui.label(RichText::new(error).color(palette.red));
                    } else if let Some(detail) = &app.runs.detail {
                        detail_actions = detail_ui(ui, detail, app);
                    }
                });
            ui.painter().rect_stroke(
                ui.max_rect(),
                0.0,
                egui::Stroke::new(1.0, palette.border),
                egui::StrokeKind::Inside,
            );
            widgets::set_auto_focus_recording(ui.ctx(), false);
        });
    if let Some(id) = detail_actions.locate_message {
        app.locate_message(id);
    }
    if let Some((task_id, run_id)) = detail_actions.open_run {
        app.open_run(&task_id, run_id);
    }
    if close {
        clear_run_selection(app);
    }
    if refresh {
        if let Some((task_id, run_id)) = app.runs.selected.clone() {
            app.select_run(&task_id, run_id);
        } else {
            app.refresh_runs();
        }
    }
    if let Some((task_id, run_id)) = cancel {
        app.cancel_task_run(&task_id, run_id);
    }
}

fn running_detail_ui(ui: &mut Ui, run: &RunningRun, app: &App) {
    widgets::allow_text_selection(ui);
    let palette = app.palette();
    let now = Utc::now();
    let delayed = run.delayed_until.is_some_and(|until| until > now);
    egui::CollapsingHeader::new(RichText::new("General").strong())
        .default_open(true)
        .show(ui, |ui| {
            egui::Grid::new("running-run-detail-summary")
                .num_columns(2)
                .min_col_width(200.0)
                .spacing([18.0, 5.0])
                .show(ui, |ui| {
                    detail_label(ui, &palette, "Run");
                    ui.label(RichText::new(run.id.to_string()).monospace());
                    ui.end_row();
                    detail_label(ui, &palette, "Task");
                    ui.label(task_display(app, &run.task_id));
                    ui.end_row();
                    detail_label(ui, &palette, "Trigger type");
                    ui.label(run.trigger.kind.label());
                    ui.end_row();
                    detail_label(ui, &palette, "Trigger ID");
                    ui.label(RichText::new(&run.trigger.id).monospace());
                    ui.end_row();
                    detail_label(ui, &palette, "Started");
                    ui.label(model::format_datetime(run.started_at));
                    ui.end_row();
                    detail_label(ui, &palette, "Elapsed");
                    ui.label(model::format_duration(now - run.started_at));
                    ui.end_row();
                    detail_label(ui, &palette, "State");
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(if delayed { "Delayed" } else { "Running" });
                    });
                    ui.end_row();
                    if let Some(delayed_until) = run.delayed_until {
                        detail_label(ui, &palette, "Delayed until");
                        ui.label(model::format_datetime(delayed_until));
                        ui.end_row();
                        detail_label(ui, &palette, "Initial delay");
                        ui.label(model::format_duration(delayed_until - run.started_at));
                        ui.end_row();
                    }
                });
        });
    ui.add_space(6.0);
    ui.label(
        RichText::new("Actions and output become available after the run finishes.")
            .small()
            .color(palette.muted),
    );
}

fn trigger_detail_ui(ui: &mut Ui, trigger: &RunTrigger, app: &App, actions: &mut RunDetailActions) {
    let palette = app.palette();
    let message = match trigger {
        RunTrigger::Message(trigger) => Some(Message {
            id: trigger.message_id,
            time: trigger.time,
            service: trigger.service.clone(),
            state: trigger.state,
            payload: trigger
                .payload
                .clone()
                .unwrap_or_else(|| Base64Bytes::from(Vec::new())),
        }),
        _ => None,
    };

    egui::Grid::new("run-trigger-summary")
        .num_columns(2)
        .min_col_width(200.0)
        .spacing([18.0, 5.0])
        .show(ui, |ui| {
            detail_label(ui, &palette, "Type");
            ui.label(trigger.kind().label());
            ui.end_row();
            detail_label(ui, &palette, "ID");
            ui.label(RichText::new(trigger.id()).monospace());
            ui.end_row();
            match trigger {
                RunTrigger::Message(trigger) => {
                    detail_label(ui, &palette, "Message ID");
                    message_id_link(ui, trigger.message_id, actions);
                    ui.end_row();
                    detail_label(ui, &palette, "Time");
                    ui.label(model::format_datetime(trigger.time));
                    ui.end_row();
                    detail_label(ui, &palette, "Service (display)");
                    ui.label(model::display_service(&app.services, &trigger.service));
                    ui.end_row();
                    detail_label(ui, &palette, "Service (composite)");
                    ui.label(model::composite_key(&trigger.service));
                    ui.end_row();
                    detail_label(ui, &palette, "State");
                    ui.label(model::message_state_label(trigger.state));
                    ui.end_row();
                    if let Some(message) = &message {
                        detail_label(ui, &palette, "Payload size");
                        ui.label(format!("{} bytes", message.payload.len()));
                        ui.end_row();
                        detail_label(ui, &palette, "Decoded");
                        ui.label(model::message_summary(&app.services, message));
                        ui.end_row();
                        if !message.payload.as_slice().is_empty() {
                            detail_label(ui, &palette, "Payload");
                            ui.label(
                                RichText::new(model::message_preview(message, 64)).monospace(),
                            )
                            .on_hover_text(
                                hodeco_codec::hex::spaced_hex(message.payload.as_slice()),
                            );
                            ui.end_row();
                        }
                    }
                }
                RunTrigger::Schedule(trigger) => {
                    detail_label(ui, &palette, "Schedule");
                    ui.label(RichText::new(&trigger.schedule_id).monospace());
                    ui.end_row();
                    detail_label(ui, &palette, "Occurrence");
                    ui.label(model::format_datetime(trigger.occurrence_at));
                    ui.end_row();
                }
                RunTrigger::Http(trigger) => {
                    detail_label(ui, &palette, "Method");
                    ui.label(http_method_code_label(trigger.method));
                    ui.end_row();
                    detail_label(ui, &palette, "Path");
                    ui.label(RichText::new(&trigger.path).monospace());
                    ui.end_row();
                    if let Some(query) = &trigger.query {
                        detail_label(ui, &palette, "Query");
                        ui.label(RichText::new(query).monospace());
                        ui.end_row();
                    }
                    if let Some(remote) = &trigger.remote {
                        detail_label(ui, &palette, "Remote");
                        ui.label(remote);
                        ui.end_row();
                    }
                    if !trigger.headers.is_empty() {
                        detail_label(ui, &palette, "Headers");
                        ui.label(trigger.headers.len().to_string());
                        ui.end_row();
                    }
                    if let Some(payload) = &trigger.payload {
                        detail_label(ui, &palette, "Payload");
                        ui.label(
                            RichText::new(model::hex_preview(payload.as_slice(), 64)).monospace(),
                        )
                        .on_hover_text(hodeco_codec::hex::spaced_hex(payload.as_slice()));
                        ui.end_row();
                    }
                }
                RunTrigger::Manual(trigger) => {
                    detail_label(ui, &palette, "Source");
                    ui.label("Manual or API");
                    ui.end_row();
                    if let Some(payload) = &trigger.payload {
                        detail_label(ui, &palette, "Payload");
                        ui.label(
                            RichText::new(model::hex_preview(payload.as_slice(), 64)).monospace(),
                        )
                        .on_hover_text(hodeco_codec::hex::spaced_hex(payload.as_slice()));
                        ui.end_row();
                    }
                    if !trigger.metadata.is_empty() {
                        detail_label(ui, &palette, "Metadata");
                        ui.label(RichText::new(model::pretty_json(&trigger.metadata)).monospace());
                        ui.end_row();
                    }
                }
                RunTrigger::Task(trigger) => {
                    detail_label(ui, &palette, "Rule");
                    ui.label(next_condition_label(trigger.rule));
                    ui.end_row();
                    if let Some(payload) = &trigger.payload {
                        detail_label(ui, &palette, "Payload");
                        ui.label(
                            RichText::new(model::hex_preview(payload.as_slice(), 64)).monospace(),
                        )
                        .on_hover_text(hodeco_codec::hex::spaced_hex(payload.as_slice()));
                        ui.end_row();
                    }
                }
                RunTrigger::ThingProperty(trigger) => {
                    detail_label(ui, &palette, "Thing");
                    ui.label(RichText::new(&trigger.thing).monospace());
                    ui.end_row();
                    detail_label(ui, &palette, "Property");
                    ui.label(RichText::new(&trigger.property).monospace());
                    ui.end_row();
                    detail_label(ui, &palette, "Value");
                    ui.label(model::pretty_json(&trigger.value));
                    ui.end_row();
                    if let Some(previous) = &trigger.previous {
                        detail_label(ui, &palette, "Previous");
                        ui.label(model::pretty_json(previous));
                        ui.end_row();
                    }
                    detail_label(ui, &palette, "Source");
                    ui.label(format!("{:?}", trigger.source));
                    ui.end_row();
                    detail_label(ui, &palette, "Time");
                    ui.label(model::format_datetime(trigger.time));
                    ui.end_row();
                    if let Some(message_id) = trigger.message_id {
                        detail_label(ui, &palette, "Message ID");
                        message_id_link(ui, message_id, actions);
                        ui.end_row();
                    }
                }
                RunTrigger::ThingEvent(trigger) => {
                    detail_label(ui, &palette, "Thing");
                    ui.label(RichText::new(&trigger.thing).monospace());
                    ui.end_row();
                    detail_label(ui, &palette, "Event");
                    ui.label(RichText::new(&trigger.event).monospace());
                    ui.end_row();
                    detail_label(ui, &palette, "Data");
                    ui.label(model::pretty_json(&trigger.data));
                    ui.end_row();
                    detail_label(ui, &palette, "Time");
                    ui.label(model::format_datetime(trigger.time));
                    ui.end_row();
                    detail_label(ui, &palette, "Message ID");
                    message_id_link(ui, trigger.message_id, actions);
                    ui.end_row();
                }
            }
        });

    if let RunTrigger::Http(trigger) = trigger
        && !trigger.headers.is_empty()
    {
        egui::CollapsingHeader::new(RichText::new("Headers").strong())
            .default_open(false)
            .show(ui, |ui| {
                let mut text = model::pretty_json(&trigger.headers);
                ui.add(
                    egui::TextEdit::multiline(&mut text)
                        .font(egui::TextStyle::Monospace)
                        .desired_rows(6)
                        .desired_width(ui.available_width())
                        .interactive(false)
                        .code_editor(),
                );
            });
    }

    if let Some(message) = &message
        && !message.payload.as_slice().is_empty()
        && model::message_has_parser(&app.services, message)
    {
        egui::CollapsingHeader::new(RichText::new("Parsed message").strong())
            .default_open(false)
            .show(ui, |ui| {
                let _ = super::messages::render_message(
                    ui,
                    app.theme,
                    &app.services,
                    &app.things.infos,
                    message,
                    MessageView::Parsed,
                    model::TextEncoding::Ascii,
                );
            });
    }

    ui.collapsing("Raw trigger JSON", |ui| {
        let mut text = model::pretty_json(trigger);
        ui.add(
            egui::TextEdit::multiline(&mut text)
                .font(egui::TextStyle::Monospace)
                .text_color(ui.visuals().text_color())
                .desired_rows(10)
                .desired_width(ui.available_width())
                .interactive(false),
        );
    });
}

fn http_method_code_label(method: HttpMethodCode) -> &'static str {
    match method {
        HttpMethodCode::Get => "GET",
        HttpMethodCode::Post => "POST",
    }
}

fn next_condition_label(condition: NextConditionCode) -> &'static str {
    match condition {
        NextConditionCode::Always => "Always",
        NextConditionCode::AllSucceeded => "All actions succeeded",
        NextConditionCode::AnyFailed => "Any action failed",
        NextConditionCode::AllFailed => "All actions failed",
        NextConditionCode::CommandResult => "Command result",
    }
}

fn action_status_label(status: ActionOutcome) -> &'static str {
    match status {
        ActionOutcome::Succeeded => "succeeded",
        ActionOutcome::Failed => "failed",
    }
}

fn selector_outcome_label(outcome: SelectorOutcome) -> &'static str {
    match outcome {
        SelectorOutcome::Matched => "matched",
        SelectorOutcome::NoMatch => "no match",
        SelectorOutcome::Error => "error",
    }
}

fn run_stage_label(stage: RunStage) -> &'static str {
    match stage {
        RunStage::Trigger => "trigger",
        RunStage::Actions => "actions",
        RunStage::Selector => "selector",
        RunStage::Internal => "internal",
    }
}

fn exit_code_label(exit_code: Option<i32>) -> String {
    exit_code.map_or_else(|| "no exit code".to_string(), |code| format!("exit {code}"))
}

#[cfg(test)]
fn message_result_label(message_id: Option<uuid::Uuid>) -> String {
    message_id.map_or_else(
        || "message not queued".to_string(),
        |message_id| format!("message {message_id}"),
    )
}

fn command_args_label(args: &[String]) -> String {
    args.iter()
        .map(|arg| {
            if arg.is_empty() {
                "\"\"".to_string()
            } else if arg.chars().any(char::is_whitespace) || arg.contains('"') {
                format!("\"{}\"", arg.replace('\\', "\\\\").replace('"', "\\\""))
            } else {
                arg.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Muted label matching the Messages detail pane. Section headers keep their
/// stronger `CollapsingHeader` styling so labels and sections stay distinct.
fn detail_label(ui: &mut Ui, palette: &crate::theme::Palette, text: &str) {
    ui.label(RichText::new(text).size(13.5).color(palette.muted));
}

fn action_duration(action: &RunAction) -> chrono::TimeDelta {
    action.finished_at - action.started_at
}

fn action_kind_text(action: &RunAction) -> &'static str {
    if action.command.is_some() {
        "command"
    } else if action.message.is_some() {
        "message"
    } else if action.delay.is_some() {
        "delay"
    } else if action.task_enabled.is_some() {
        "task enabled"
    } else if action.thing_write.is_some() {
        "thing write"
    } else if action.thing_invoke.is_some() {
        "thing invoke"
    } else {
        "action"
    }
}

fn action_header_text(action: &RunAction, index: usize) -> String {
    let mut text = format!(
        "#{} {} - {}",
        index + 1,
        action.id,
        action_kind_text(action)
    );
    if let Some(command) = &action.command {
        text.push_str(" - ");
        text.push_str(&command.command_id);
        let args = command_args_label(&command.args);
        if !args.is_empty() {
            text.push(' ');
            text.push_str(&args);
        }
        text.push_str(" - ");
        text.push_str(&exit_code_label(command.exit_code));
    } else if let Some(message) = &action.message {
        text.push_str(" - ");
        match message.message_id {
            Some(id) => text.push_str(&format!("message {}", model::short_id(id))),
            None => text.push_str("message not queued"),
        }
    } else if let Some(delay) = &action.delay {
        text.push_str(" - ");
        text.push_str(&delay.duration.to_string());
        if let Some(jitter) = delay.jitter {
            text.push_str(&format!(" - {jitter}"));
        }
    } else if let Some(task) = &action.task_enabled {
        text.push_str(" - ");
        text.push_str(&task.task_id);
        text.push_str(" -> ");
        text.push_str(if task.enabled { "enabled" } else { "disabled" });
        if !task.changed {
            text.push_str(" - already");
        }
    } else if let Some(thing_write) = &action.thing_write {
        text.push_str(" - ");
        text.push_str(&format!("{} write(s)", thing_write.writes.len()));
        if let Some(first) = thing_write.writes.first() {
            text.push_str(" - ");
            text.push_str(&first.thing);
            text.push('.');
            text.push_str(&first.property);
        }
    } else if let Some(thing_invoke) = &action.thing_invoke {
        text.push_str(" - ");
        text.push_str(&thing_invoke.thing);
        text.push('.');
        text.push_str(&thing_invoke.action);
    }
    text.push_str(" - ");
    text.push_str(&model::format_duration(action_duration(action)));
    text.push_str(" - ");
    text.push_str(action_status_label(action.status));
    text
}

fn message_id_link(ui: &mut Ui, id: uuid::Uuid, actions: &mut RunDetailActions) {
    let link = ui
        .link(RichText::new(id.to_string()).monospace())
        .on_hover_text("Show in messages");
    widgets::record_auto_focus_response(ui, &link);
    if link.clicked() {
        actions.locate_message = Some(id);
    }
}

fn bytes_display(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text)
            if !text
                .chars()
                .any(|character| character.is_control() && !character.is_whitespace()) =>
        {
            text.to_string()
        }
        _ => hodeco_codec::hex::spaced_hex(bytes),
    }
}

fn output_block(
    ui: &mut Ui,
    palette: &crate::theme::Palette,
    label: &str,
    output: Option<&Base64Bytes>,
    truncated: bool,
) {
    ui.add_space(3.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).strong().small());
        if let Some(bytes) = output
            && !bytes.as_slice().is_empty()
        {
            let copy = ui.small_button("Copy");
            widgets::record_auto_focus_response(ui, &copy);
            if copy.clicked() {
                ui.ctx().copy_text(bytes_display(bytes.as_slice()));
            }
        }
    });
    match output {
        Some(bytes) => {
            let text = bytes_display(bytes.as_slice());
            if text.is_empty() {
                ui.label(RichText::new("(empty)").small().color(palette.muted));
            } else {
                ui.add(egui::Label::new(RichText::new(text).monospace().small()).wrap());
            }
        }
        None => {
            ui.label(RichText::new("Not captured").small().color(palette.muted));
        }
    }
    if truncated {
        ui.label(
            RichText::new("Output was truncated at the 8 KiB run limit.")
                .small()
                .color(palette.amber),
        );
    }
}

fn task_display(app: &App, task_id: &str) -> String {
    app.tasks
        .tasks
        .iter()
        .find(|info| info.task.id == task_id)
        .map(|info| format!("{} ({})", info.task.name, task_id))
        .unwrap_or_else(|| task_id.to_string())
}

fn run_task_id(app: &App, run_id: uuid::Uuid) -> Option<String> {
    app.runs
        .runs
        .iter()
        .find(|run| run.id == run_id)
        .map(|run| run.task_id.clone())
        .or_else(|| {
            app.runs
                .running
                .iter()
                .find(|run| run.id == run_id)
                .map(|run| run.task_id.clone())
        })
}

fn action_detail_ui(
    ui: &mut Ui,
    run: &TaskRun,
    action: &RunAction,
    app: &App,
    actions: &mut RunDetailActions,
    index: usize,
) {
    let palette = app.palette();
    egui::Grid::new(("run-action-grid", run.summary.id, index))
        .num_columns(2)
        .min_col_width(200.0)
        .spacing([18.0, 4.0])
        .show(ui, |ui| {
            detail_label(ui, &palette, "Started");
            ui.label(model::format_datetime(action.started_at));
            ui.end_row();
            detail_label(ui, &palette, "Finished");
            ui.label(model::format_datetime(action.finished_at));
            ui.end_row();
            detail_label(ui, &palette, "Duration");
            ui.label(model::format_duration(action_duration(action)));
            ui.end_row();
            if let Some(command) = &action.command {
                detail_label(ui, &palette, "Command");
                ui.label(RichText::new(&command.command_id).monospace());
                ui.end_row();
                detail_label(ui, &palette, "Executable");
                ui.label(RichText::new(&command.executable).monospace());
                ui.end_row();
                detail_label(ui, &palette, "Arguments");
                let args = command_args_label(&command.args);
                ui.label(
                    RichText::new(if args.is_empty() {
                        "—".to_string()
                    } else {
                        args
                    })
                    .monospace(),
                );
                ui.end_row();
                detail_label(ui, &palette, "Exit code");
                ui.label(exit_code_label(command.exit_code));
                ui.end_row();
            } else if let Some(message) = &action.message {
                detail_label(ui, &palette, "Service");
                ui.label(model::display_service(&app.services, &message.service));
                ui.end_row();
                detail_label(ui, &palette, "Service key");
                ui.label(RichText::new(model::composite_key(&message.service)).monospace());
                ui.end_row();
                detail_label(ui, &palette, "TTL");
                ui.label(
                    message
                        .ttl
                        .map(|ttl| ttl.to_string())
                        .unwrap_or_else(|| "Service default".to_string()),
                );
                ui.end_row();
                detail_label(ui, &palette, "Payload size");
                ui.label(format!("{} bytes", message.payload.as_slice().len()));
                ui.end_row();
                detail_label(ui, &palette, "Message ID");
                match message.message_id {
                    Some(id) => message_id_link(ui, id, actions),
                    None => {
                        ui.label(RichText::new("not queued").color(palette.muted));
                    }
                }
                ui.end_row();
            } else if let Some(delay) = &action.delay {
                detail_label(ui, &palette, "Configured delay");
                ui.label(delay.duration.to_string());
                ui.end_row();
                detail_label(ui, &palette, "Jitter");
                ui.label(
                    delay
                        .jitter
                        .map(|jitter| format!("± {jitter}"))
                        .unwrap_or_else(|| "—".to_string()),
                );
                ui.end_row();
                detail_label(ui, &palette, "Actual wait");
                ui.label(model::format_duration(action_duration(action)));
                ui.end_row();
            } else if let Some(task) = &action.task_enabled {
                detail_label(ui, &palette, "Task");
                ui.label(task_display(app, &task.task_id));
                ui.end_row();
                detail_label(ui, &palette, "Requested state");
                ui.label(if task.enabled { "Enabled" } else { "Disabled" });
                ui.end_row();
                detail_label(ui, &palette, "Changed");
                ui.label(if task.changed { "Yes" } else { "No" });
                ui.end_row();
            } else if let Some(thing_write) = &action.thing_write {
                detail_label(ui, &palette, "Targets");
                ui.label(format!("{} write(s)", thing_write.writes.len()));
                ui.end_row();
                detail_label(ui, &palette, "Batches");
                ui.label(format!("{} batch(es)", thing_write.batches.len()));
                ui.end_row();
                for (write_index, write) in thing_write.writes.iter().enumerate() {
                    detail_label(ui, &palette, &format!("Write {}", write_index + 1));
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(format!("{}.{}", write.thing, write.property))
                                .monospace(),
                        );
                        ui.label("=");
                        ui.label(RichText::new(model::pretty_json(&write.value)).monospace());
                        if let Some(batch) = write.batch {
                            ui.label(
                                RichText::new(format!("batch #{batch}"))
                                    .small()
                                    .color(palette.muted),
                            );
                        }
                        if let Some(message_id) = write.message_id {
                            message_id_link(ui, message_id, actions);
                        }
                        if let Some(code) = write.error_code {
                            ui.label(
                                RichText::new(format!("error {code}"))
                                    .small()
                                    .color(palette.red),
                            );
                        }
                    });
                    ui.end_row();
                    if let Some(error) = &write.error {
                        detail_label(ui, &palette, "Write error");
                        ui.label(RichText::new(error).color(palette.red));
                        ui.end_row();
                    }
                }
            } else if let Some(thing_invoke) = &action.thing_invoke {
                detail_label(ui, &palette, "Thing");
                ui.label(RichText::new(&thing_invoke.thing).monospace());
                ui.end_row();
                detail_label(ui, &palette, "Action");
                ui.label(RichText::new(&thing_invoke.action).monospace());
                ui.end_row();
                detail_label(ui, &palette, "Input");
                ui.label(
                    thing_invoke
                        .input
                        .as_ref()
                        .map(model::pretty_json)
                        .unwrap_or_else(|| "(none)".to_string()),
                );
                ui.end_row();
                detail_label(ui, &palette, "Message ID");
                match thing_invoke.message_id {
                    Some(id) => message_id_link(ui, id, actions),
                    None => {
                        ui.label(RichText::new("not queued").color(palette.muted));
                    }
                }
                ui.end_row();
                if thing_invoke.error_code.is_some() || thing_invoke.error.is_some() {
                    detail_label(ui, &palette, "Invoke error");
                    let code = thing_invoke
                        .error_code
                        .map(|code| format!("{code}: "))
                        .unwrap_or_default();
                    ui.label(
                        RichText::new(format!(
                            "{code}{}",
                            thing_invoke.error.as_deref().unwrap_or("invoke failed")
                        ))
                        .color(palette.red),
                    );
                    ui.end_row();
                }
            }
            if let Some(error) = &action.error {
                detail_label(ui, &palette, "Error");
                ui.label(RichText::new(error).color(palette.red));
                ui.end_row();
            }
        });

    if let Some(command) = &action.command {
        output_block(
            ui,
            &palette,
            "stdout",
            command.stdout.as_ref(),
            command.output_truncated,
        );
    }
    if let Some(message) = &action.message {
        output_block(ui, &palette, "Payload", Some(&message.payload), false);
    }
    if let Some(thing_write) = &action.thing_write {
        if !thing_write.batches.is_empty() {
            egui::CollapsingHeader::new(RichText::new("Batches").strong())
                .default_open(thing_write.batches.len() <= 4)
                .show(ui, |ui| {
                    for (batch_index, batch) in thing_write.batches.iter().enumerate() {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                RichText::new(format!(
                                    "#{batch_index} {} protocol {} mode {} count {}",
                                    batch.network, batch.protocol, batch.mode, batch.count
                                ))
                                .monospace()
                                .small(),
                            );
                            ui.label(
                                RichText::new(format!("state {:?}", batch.state))
                                    .small()
                                    .color(palette.muted),
                            );
                            message_id_link(ui, batch.message_id, actions);
                        });
                    }
                });
        }
        let failed: Vec<_> = thing_write
            .writes
            .iter()
            .filter(|write| write.error_code.is_some() || write.error.is_some())
            .collect();
        if !failed.is_empty() {
            egui::CollapsingHeader::new(RichText::new("Rejected writes").strong())
                .default_open(true)
                .show(ui, |ui| {
                    for write in failed {
                        ui.label(
                            RichText::new(format!(
                                "{}.{}: {}",
                                write.thing,
                                write.property,
                                write.error.as_deref().unwrap_or("write rejected")
                            ))
                            .small()
                            .color(palette.red),
                        );
                    }
                });
        }
    }
    if let Some(thing_invoke) = &action.thing_invoke
        && let Some(input) = &thing_invoke.input
    {
        output_block(
            ui,
            &palette,
            "Input",
            Some(&Base64Bytes::from(model::pretty_json(input).into_bytes())),
            false,
        );
    }
}

pub(crate) fn detail_ui(ui: &mut Ui, run: &TaskRun, app: &App) -> RunDetailActions {
    widgets::allow_text_selection(ui);
    let palette = app.palette();
    let mut actions = RunDetailActions::default();

    egui::CollapsingHeader::new(RichText::new("General").strong())
        .default_open(true)
        .show(ui, |ui| {
            egui::Grid::new("run-detail-summary")
                .num_columns(2)
                .min_col_width(200.0)
                .spacing([18.0, 5.0])
                .show(ui, |ui| {
                    detail_label(ui, &palette, "Run");
                    ui.label(RichText::new(run.summary.id.to_string()).monospace());
                    ui.end_row();
                    detail_label(ui, &palette, "Task");
                    ui.label(task_display(app, &run.summary.task_id));
                    ui.end_row();
                    detail_label(ui, &palette, "Outcome");
                    let color = match run.summary.outcome {
                        RunOutcome::Succeeded => palette.green,
                        RunOutcome::Failed => palette.red,
                        RunOutcome::Cancelled => palette.amber,
                    };
                    ui.label(RichText::new(run.summary.outcome.label()).color(color));
                    ui.end_row();
                    detail_label(ui, &palette, "Started");
                    ui.label(model::format_datetime(run.summary.started_at));
                    ui.end_row();
                    detail_label(ui, &palette, "Duration");
                    ui.label(model::format_duration(
                        run.summary.finished_at - run.summary.started_at,
                    ));
                    ui.end_row();
                    if let Some(delayed_until) = run.summary.delayed_until {
                        detail_label(ui, &palette, "Delayed until");
                        ui.label(model::format_datetime(delayed_until));
                        ui.end_row();
                        detail_label(ui, &palette, "Initial delay");
                        ui.label(model::format_duration(
                            delayed_until - run.summary.started_at,
                        ));
                        ui.end_row();
                    }
                    detail_label(ui, &palette, "Finished");
                    ui.label(model::format_datetime(run.summary.finished_at));
                    ui.end_row();
                    detail_label(ui, &palette, "Actions");
                    ui.label(format!("{} executed", run.actions.len()));
                    ui.end_row();
                    detail_label(ui, &palette, "Next tasks");
                    ui.label(format!(
                        "{} started · {} skipped",
                        run.next_tasks.len(),
                        run.skipped_next.len()
                    ));
                    ui.end_row();
                });
        });

    egui::CollapsingHeader::new(RichText::new("Chain").strong())
        .default_open(false)
        .show(ui, |ui| {
            egui::Grid::new("run-detail-chain")
                .num_columns(2)
                .min_col_width(200.0)
                .spacing([18.0, 5.0])
                .show(ui, |ui| {
                    detail_label(ui, &palette, "Chain ID");
                    ui.label(RichText::new(run.chain.chain_id.to_string()).monospace());
                    ui.end_row();
                    detail_label(ui, &palette, "Parent run");
                    match run.chain.parent_run_id {
                        Some(parent) => {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(parent.to_string()).monospace());
                                if let Some(task_id) = run_task_id(app, parent) {
                                    let response = ui.small_button("Show parent run");
                                    widgets::record_auto_focus_response(ui, &response);
                                    if response.clicked() {
                                        actions.open_run = Some((task_id, parent));
                                    }
                                }
                            });
                        }
                        None => {
                            ui.label(RichText::new("—").color(palette.muted));
                        }
                    }
                    ui.end_row();
                    detail_label(ui, &palette, "Depth");
                    ui.label(run.chain.depth.to_string());
                    ui.end_row();
                });
        });

    egui::CollapsingHeader::new(RichText::new("Trigger").strong())
        .default_open(true)
        .show(ui, |ui| {
            trigger_detail_ui(ui, &run.trigger, app, &mut actions);
        });

    egui::CollapsingHeader::new(RichText::new("Actions").strong())
        .default_open(true)
        .show(ui, |ui| {
            if run.actions.is_empty() {
                ui.label(RichText::new("No actions executed.").color(palette.muted));
            }
            for (index, action) in run.actions.iter().enumerate() {
                egui::CollapsingHeader::new(
                    RichText::new(action_header_text(action, index)).strong(),
                )
                .id_salt(("run-action", run.summary.id, index))
                .default_open(action.status == ActionOutcome::Failed)
                .show(ui, |ui| {
                    action_detail_ui(ui, run, action, app, &mut actions, index);
                });
            }
        });

    if let Some(selector) = &run.selector {
        egui::CollapsingHeader::new(RichText::new("Selector").strong())
            .default_open(selector.outcome == SelectorOutcome::Error)
            .show(ui, |ui| {
                egui::Grid::new("run-selector-detail")
                    .num_columns(2)
                    .min_col_width(200.0)
                    .spacing([18.0, 4.0])
                    .show(ui, |ui| {
                        detail_label(ui, &palette, "Command");
                        ui.label(RichText::new(&selector.command_id).monospace());
                        ui.end_row();
                        detail_label(ui, &palette, "Executable");
                        ui.label(RichText::new(&selector.executable).monospace());
                        ui.end_row();
                        detail_label(ui, &palette, "Arguments");
                        let args = command_args_label(&selector.args);
                        ui.label(
                            RichText::new(if args.is_empty() {
                                "—".to_string()
                            } else {
                                args
                            })
                            .monospace(),
                        );
                        ui.end_row();
                        detail_label(ui, &palette, "Exit code");
                        ui.label(exit_code_label(selector.exit_code));
                        ui.end_row();
                        detail_label(ui, &palette, "Outcome");
                        ui.label(selector_outcome_label(selector.outcome));
                        ui.end_row();
                        if let Some(error) = &selector.error {
                            detail_label(ui, &palette, "Error");
                            ui.label(RichText::new(error).color(palette.red));
                            ui.end_row();
                        }
                    });
                ui.label(
                    RichText::new(
                        "Exit codes 0–254 select a case; 255 is reserved for selector errors.",
                    )
                    .small()
                    .color(palette.muted),
                );
            });
    }

    if !run.next_tasks.is_empty() || !run.skipped_next.is_empty() {
        egui::CollapsingHeader::new(RichText::new("Next tasks").strong())
            .default_open(true)
            .show(ui, |ui| {
                if !run.next_tasks.is_empty() {
                    ui.label(RichText::new("Started").strong().small());
                    for next in &run.next_tasks {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(task_display(app, &next.task_id));
                            let mut detail = next_condition_label(next.rule).to_string();
                            if let Some(code) = next.selector_exit_code {
                                detail.push_str(&format!(" · exit {code}"));
                            }
                            ui.label(
                                RichText::new(format!("· {detail}"))
                                    .small()
                                    .color(palette.muted),
                            );
                            ui.label(
                                RichText::new(format!("· run {}", model::short_id(next.run_id)))
                                    .small()
                                    .monospace()
                                    .color(palette.muted),
                            )
                            .on_hover_text(next.run_id.to_string());
                            let response = ui.small_button("Show run");
                            widgets::record_auto_focus_response(ui, &response);
                            if response.clicked() {
                                actions.open_run = Some((next.task_id.clone(), next.run_id));
                            }
                        });
                    }
                }
                if !run.skipped_next.is_empty() {
                    ui.add_space(4.0);
                    ui.label(RichText::new("Skipped").strong().small());
                    for skipped in &run.skipped_next {
                        let mut detail = next_condition_label(skipped.rule).to_string();
                        if let Some(code) = skipped.selector_exit_code {
                            detail.push_str(&format!(" · exit {code}"));
                        }
                        ui.horizontal_wrapped(|ui| {
                            ui.label(task_display(app, &skipped.task_id));
                            ui.label(
                                RichText::new(format!("· {detail}"))
                                    .small()
                                    .color(palette.muted),
                            );
                            ui.label(
                                RichText::new(skipped.reason.label())
                                    .small()
                                    .color(palette.amber),
                            );
                        });
                    }
                }
            });
    }

    if let Some(error) = &run.error {
        egui::CollapsingHeader::new(RichText::new("Error").strong())
            .default_open(true)
            .show(ui, |ui| {
                ui.label(
                    RichText::new(format!(
                        "{}: {}",
                        run_stage_label(error.stage),
                        error.message
                    ))
                    .color(palette.red),
                );
            });
    }
    egui::CollapsingHeader::new(RichText::new("Raw JSON").strong())
        .default_open(false)
        .show(ui, |ui| {
            let mut text = model::pretty_json(run);
            ui.add(
                egui::TextEdit::multiline(&mut text)
                    .font(egui::TextStyle::Monospace)
                    .text_color(ui.visuals().text_color())
                    .desired_rows(12)
                    .desired_width(ui.available_width())
                    .interactive(false)
                    .code_editor(),
            );
        });

    actions
}

/// Builds a `tasks.runFeed` page request. Callers must check
/// [`run_page_request_allowed`] first; the bound pairs are then present.
pub(crate) fn run_feed_params(
    app: &App,
    kind: crate::client::RunPageKind,
) -> hodeco_contract::api::payloads::TasksRunFeedParams {
    let period_from = (app.runs.period_hours > 0)
        .then(|| Utc::now() - Duration::hours(app.runs.period_hours as i64));
    let (from, until, order) = run_page_bounds(
        period_from,
        kind,
        &app.runs.older_next,
        &app.runs.newer_next,
    );
    hodeco_contract::api::payloads::TasksRunFeedParams {
        task_ids: app.runs.filter_task.iter().cloned().collect(),
        types: app.runs.filter_type.into_iter().collect(),
        outcomes: match app.runs.filter_outcome {
            Some(RunOutcomeFilter::Outcome(outcome)) => vec![outcome],
            _ => Vec::new(),
        },
        from,
        until,
        order,
        limit: Some(RUN_PAGE_LIMIT),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use hodeco_contract::domain::{RunThingInvokeAction, RunThingWrite, RunThingWriteAction};
    use serde_json::Value;

    fn run(id: uuid::Uuid, time: i64) -> RunSummary {
        RunSummary {
            id,
            task_id: "task".to_string(),
            time: Utc.timestamp_opt(time, 0).unwrap(),
            started_at: Utc.timestamp_opt(time, 0).unwrap(),
            delayed_until: None,
            finished_at: Utc.timestamp_opt(time + 1, 0).unwrap(),
            trigger: TriggerRef {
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
    fn run_detail_labels_do_not_use_rust_debug_syntax() {
        let message_id = uuid::Uuid::new_v4();
        let message = message_result_label(Some(message_id));
        assert_eq!(message, format!("message {message_id}"));
        assert!(!message.contains("Some("));
        assert_eq!(message_result_label(None), "message not queued");

        assert_eq!(command_args_label(&["--flag".to_string()]), "--flag");
        assert_eq!(
            command_args_label(&["two words".to_string()]),
            "\"two words\""
        );
        assert_eq!(exit_code_label(Some(0)), "exit 0");
        assert_eq!(exit_code_label(None), "no exit code");
        assert_eq!(selector_outcome_label(SelectorOutcome::Matched), "matched");
        assert_eq!(run_stage_label(RunStage::Trigger), "trigger");
    }

    #[test]
    fn thing_action_headers_and_kinds_render_compact_labels() {
        let now = Utc.timestamp_opt(10, 0).unwrap();
        let write = RunAction {
            id: "warm".to_string(),
            started_at: now,
            finished_at: now + chrono::TimeDelta::seconds(2),
            status: ActionOutcome::Succeeded,
            command: None,
            message: None,
            delay: None,
            task_enabled: None,
            thing_write: Some(RunThingWriteAction {
                writes: vec![RunThingWrite {
                    thing: "hallway-thermostat".to_string(),
                    property: "setpoint".to_string(),
                    value: Value::from(22),
                    batch: Some(0),
                    message_id: None,
                    error_code: None,
                    error: None,
                }],
                batches: Vec::new(),
            }),
            thing_invoke: None,
            error: None,
        };
        assert_eq!(action_kind_text(&write), "thing write");
        let header = action_header_text(&write, 0);
        assert!(header.contains("thing write"), "{header}");
        assert!(header.contains("hallway-thermostat.setpoint"), "{header}");

        let invoke = RunAction {
            id: "toggle".to_string(),
            started_at: now,
            finished_at: now + chrono::TimeDelta::seconds(1),
            status: ActionOutcome::Failed,
            command: None,
            message: None,
            delay: None,
            task_enabled: None,
            thing_write: None,
            thing_invoke: Some(RunThingInvokeAction {
                thing: "hallway-dimmer".to_string(),
                action: "toggle".to_string(),
                input: None,
                message_id: None,
                error_code: Some(39),
                error: Some("thing unavailable".to_string()),
            }),
            error: Some("thing unavailable".to_string()),
        };
        assert_eq!(action_kind_text(&invoke), "thing invoke");
        let header = action_header_text(&invoke, 1);
        assert!(header.contains("hallway-dimmer.toggle"), "{header}");
        assert!(header.contains("failed"), "{header}");
    }

    #[test]
    fn running_outcome_filter_matches_only_active_rows() {
        let mut ui = RunsUi {
            filter_outcome: Some(RunOutcomeFilter::Running),
            ..RunsUi::default()
        };
        let summary = run(uuid::Uuid::new_v4(), 10);
        assert!(!ui.filter_matches(&summary));
        let running = RunningRun {
            id: uuid::Uuid::new_v4(),
            task_id: "task".to_string(),
            trigger: TriggerRef {
                id: "manual".to_string(),
                kind: TriggerType::Manual,
            },
            started_at: Utc.timestamp_opt(10, 0).unwrap(),
            delayed_until: None,
        };
        assert!(ui.running_matches(&running));

        ui.filter_outcome = Some(RunOutcomeFilter::Outcome(RunOutcome::Failed));
        assert!(!ui.filter_matches(&summary));
        assert!(!ui.running_matches(&running));
    }

    #[test]
    fn sorts_oldest_first_and_drops_duplicate_ids() {
        let id = uuid::Uuid::new_v4();
        let runs = sorted_runs(vec![
            run(id, 3),
            run(uuid::Uuid::new_v4(), 1),
            run(id, 4),
            run(uuid::Uuid::new_v4(), 2),
        ]);
        assert_eq!(runs.len(), 3);
        assert_eq!(runs[0].time.timestamp(), 1);
        assert_eq!(runs[2].time.timestamp(), 3);
        assert_eq!(runs[2].id, id);
    }
}
