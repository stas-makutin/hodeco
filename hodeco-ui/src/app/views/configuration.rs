//! Configuration tab: structured editor for the full persisted configuration.

use super::super::{App, Dialog};
use crate::theme::{UiTheme, palette};
use crate::ui::fields::{self, previous_hint};
use crate::ui::widgets::ScrollAreaFocusExt as _;
use crate::ui::widgets::{self, Tone};

use egui::{ComboBox, DragValue, RichText, TextEdit, TextStyle, Ui};
use hodeco_contract::config::{Archive, CorruptPolicy};

pub(crate) fn ui(app: &mut App, ui: &mut Ui) {
    let theme = app.theme;
    let live = app.gateway.phase().is_live();
    let ready = app.gateway.phase() == crate::client::Phase::Ready;

    if let Some(error) = &app.config_ui.error {
        let error = error.clone();
        widgets::banner(
            ui,
            theme,
            Tone::Error,
            "Configuration error",
            Some(&error),
            |_ui| {},
        );
    }
    if !app.config_ui.restart_required.is_empty() {
        let fields = app.config_ui.restart_required.join(", ");
        widgets::banner(
            ui,
            theme,
            Tone::Info,
            "Configuration saved; restart required",
            Some(&format!(
                "The file was written. Restart the gateway to apply: {fields}."
            )),
            |ui| {
                let response = ui.button("Restart gateway");
                widgets::record_focus_response(ui, &response);
                if response.clicked() {
                    app.dialog = Some(Dialog::ConfirmRestart);
                }
            },
        );
    } else if app.config_ui.saved {
        widgets::banner(
            ui,
            theme,
            Tone::Success,
            "Configuration saved",
            Some("The persisted configuration was updated."),
            |_ui| {},
        );
    }
    let dirty = app.config_ui.dirty;
    let saving = app.config_ui.saving;
    let mut header_focus = Vec::new();
    widgets::page_header(
        ui,
        theme,
        "Configuration",
        Some("Persisted gateway configuration; saving never restarts the gateway"),
        |ui| {
            let save_enabled = ready && dirty && !saving;
            let save = ui.add_enabled(
                save_enabled,
                egui::Button::new(if saving { "Saving…" } else { "Save" }),
            );
            if save_enabled {
                header_focus.push(save.id);
            }
            if save.clicked() {
                app.save_config_draft();
            }
            let discard_enabled = dirty && !saving;
            let discard = ui.add_enabled(discard_enabled, egui::Button::new("Discard"));
            if discard_enabled {
                header_focus.push(discard.id);
            }
            if discard.clicked() {
                app.discard_config_draft();
            }
            let refresh_enabled = live && !dirty && !saving;
            let refresh = ui
                .add_enabled(refresh_enabled, egui::Button::new("Refresh"))
                .on_hover_text("Reload the persisted configuration");
            if refresh_enabled {
                header_focus.push(refresh.id);
            }
            if refresh.clicked() {
                app.refresh_config();
            }
            if let Some(config) = &app.config {
                let json = crate::model::pretty_json(config);
                let (_, copy) = widgets::copy_with_feedback_response(ui, &json, "Copy JSON");
                header_focus.push(copy.id);
            }
        },
    );
    header_focus.reverse();
    widgets::record_focus_ids(ui, header_focus);

    let Some(config) = app.config.clone() else {
        if live {
            widgets::loading_state(ui, theme, "Loading configuration…");
        } else {
            widgets::empty_state(
                ui,
                theme,
                "No configuration loaded",
                "Connect to a gateway to read its effective configuration.",
            );
        }
        return;
    };

    if app.config_ui.draft.is_none() {
        app.config_ui.load(&config);
    }

    let Some(draft) = app.config_ui.draft.as_mut() else {
        return;
    };

    let mut changed = false;
    let mut jump_to: Option<&'static str> = None;
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("Jump to").small().color(palette(theme).muted));
        for title in [
            "Paths",
            "Catalog files",
            "Log",
            "HTTP server",
            "History log",
            "Task engine",
            "State engine",
        ] {
            let response = ui.link(title);
            widgets::record_focus_response(ui, &response);
            if response.clicked() {
                jump_to = Some(title);
            }
        }
    });
    ui.add_space(4.0);
    widgets::set_auto_focus_recording(ui.ctx(), true);
    egui::ScrollArea::vertical()
        .id_salt("configuration-scroll")
        .auto_shrink([false, false])
        .show_focus_scroll(ui, |ui| {
            widgets::keyboard_scroll(ui, ui.rect_contains_pointer(ui.max_rect()));
            section(ui, theme, "Paths", jump_to == Some("Paths"), |ui| {
                widgets::control_group(ui, "Runtime", |ui| {
                    grid(ui, theme, |ui| {
                        text_row(
                            ui,
                            theme,
                            "Working directory",
                            &mut draft.working_dir,
                            config.working_dir.display(),
                            &mut changed,
                        );
                        note_row(
                            ui,
                            theme,
                            "Base directory for relative paths and runtime data.",
                        );
                    });
                });
            });

            section(ui, theme, "Catalog files", jump_to == Some("Catalog files"), |ui| {
                widgets::control_group(ui, "Paths", |ui| {
                    grid(ui, theme, |ui| {
                        text_row(
                            ui,
                            theme,
                            "Services",
                            &mut draft.files.services,
                            config.files.services.display(),
                            &mut changed,
                        );
                        note_row(ui, theme, "Path to services.yaml, relative to config.yaml.");
                        text_row(
                            ui,
                            theme,
                            "Tasks",
                            &mut draft.files.tasks,
                            config.files.tasks.display(),
                            &mut changed,
                        );
                        note_row(ui, theme, "Path to tasks.yaml.");
                        text_row(
                            ui,
                            theme,
                            "Schedules",
                            &mut draft.files.schedules,
                            config.files.schedules.display(),
                            &mut changed,
                        );
                        note_row(ui, theme, "Path to schedules.yaml.");
                        text_row(
                            ui,
                            theme,
                            "Commands",
                            &mut draft.files.commands,
                            config.files.commands.display(),
                            &mut changed,
                        );
                        note_row(ui, theme, "Path to commands.yaml.");
                        text_row(
                            ui,
                            theme,
                            "States",
                            &mut draft.files.states,
                            config.files.states.display(),
                            &mut changed,
                        );
                        note_row(ui, theme, "Path to states.yaml.");
                        text_row(
                            ui,
                            theme,
                            "Things",
                            &mut draft.files.things,
                            config.files.things.display(),
                            &mut changed,
                        );
                        note_row(ui, theme, "Path to things.yaml.");
                    });
                });
            });

            section(ui, theme, "Log", jump_to == Some("Log"), |ui| {
                widgets::control_group(ui, "Files", |ui| {
                    grid(ui, theme, |ui| {
                        text_row(
                            ui,
                            theme,
                            "Directory",
                            &mut draft.log.dir,
                            config.log.dir.display(),
                            &mut changed,
                        );
                        note_row(ui, theme, "Directory for rolling log files.");
                        text_row(
                            ui,
                            theme,
                            "File",
                            &mut draft.log.file,
                            &config.log.file,
                            &mut changed,
                        );
                        note_row(ui, theme, "Log file name, placed inside the log directory.");
                        octal_row(
                            ui,
                            theme,
                            "Directory mode",
                            &mut draft.log.dir_mode,
                            config.log.dir_mode,
                            &mut changed,
                        );
                        note_row(ui, theme, "Unix permissions used when creating the directory.");
                        octal_row(
                            ui,
                            theme,
                            "File mode",
                            &mut draft.log.file_mode,
                            config.log.file_mode,
                            &mut changed,
                        );
                        note_row(ui, theme, "Unix permissions used for new log files.");
                    });
                });
                widgets::control_group(ui, "Rotation", |ui| {
                    grid(ui, theme, |ui| {
                        size_row(
                            ui,
                            theme,
                            "Max size",
                            &mut draft.log.max_size,
                            config.log.max_size,
                            &mut changed,
                        );
                        note_row(ui, theme, "Rotate the active file when it reaches this size.");
                        duration_row(
                            ui,
                            theme,
                            "Max age",
                            &mut draft.log.max_age,
                            config.log.max_age,
                            &mut changed,
                        );
                        note_row(ui, theme, "Rotate the active file after this age.");
                        number_row_u32(
                            ui,
                            theme,
                            "Backups",
                            &mut draft.log.backups,
                            config.log.backups,
                            &mut changed,
                        );
                        note_row(ui, theme, "Maximum retained rotated files.");
                        number_row_u32(
                            ui,
                            theme,
                            "Backup days",
                            &mut draft.log.backup_days,
                            config.log.backup_days,
                            &mut changed,
                        );
                        note_row(ui, theme, "Delete backups older than this many days.");
                        ui.label(field_label(theme, "Archive"));
                        let archive_changed = draft.log.archive != config.log.archive;
                        ui.horizontal(|ui| {
                            let archive_response = ComboBox::from_id_salt("config-log-archive")
                                .selected_text(archive_label(draft.log.archive))
                                .show_ui(ui, |ui| {
                                    let mut changed = false;
                                    changed |= ui
                                        .selectable_value(
                                            &mut draft.log.archive,
                                            Archive::None,
                                            "None",
                                        )
                                        .changed();
                                    changed |= ui
                                        .selectable_value(
                                            &mut draft.log.archive,
                                            Archive::Zip,
                                            "Zip",
                                        )
                                        .changed();
                                    changed
                                });
                            widgets::record_auto_focus_response(
                                ui,
                                &archive_response.response,
                            );
                            changed |= archive_response.inner.unwrap_or(false);
                            if previous_hint(
                                ui,
                                theme,
                                archive_changed,
                                archive_label(config.log.archive),
                            ) {
                                draft.log.archive = config.log.archive;
                                changed = true;
                            }
                        });
                        ui.end_row();
                        note_row(ui, theme, "Optionally compress rotated files as ZIP archives.");
                    });
                });
            });

            section(ui, theme, "HTTP server", jump_to == Some("HTTP server"), |ui| {
                widgets::control_group(ui, "Listener", |ui| {
                    grid(ui, theme, |ui| {
                        text_row(
                            ui,
                            theme,
                            "Bind",
                            &mut draft.http_server.bind,
                            &config.http_server.bind,
                            &mut changed,
                        );
                        note_row(
                            ui,
                            theme,
                            "Interface to bind; 0.0.0.0 (default) listens on all interfaces, 127.0.0.1 only on this host.",
                        );
                        number_row_u16(
                            ui,
                            theme,
                            "Port",
                            &mut draft.http_server.port,
                            config.http_server.port,
                            &mut changed,
                        );
                        note_row(ui, theme, "TCP port for HTTP and WebSocket clients.");
                        number_row_u32(
                            ui,
                            theme,
                            "Max connections",
                            &mut draft.http_server.max_connections,
                            config.http_server.max_connections,
                            &mut changed,
                        );
                        note_row(
                            ui,
                            theme,
                            "Concurrent accepted connections; 0 removes the limit.",
                        );
                        number_row_u32(
                            ui,
                            theme,
                            "Max header bytes",
                            &mut draft.http_server.max_header_bytes,
                            config.http_server.max_header_bytes,
                            &mut changed,
                        );
                        note_row(ui, theme, "Maximum size of request headers.");
                    });
                });
                widgets::control_group(ui, "Timeouts", |ui| {
                    grid(ui, theme, |ui| {
                        duration_row(
                            ui,
                            theme,
                            "Read timeout",
                            &mut draft.http_server.read_timeout,
                            config.http_server.read_timeout,
                            &mut changed,
                        );
                        note_row(ui, theme, "Maximum time to read the request body.");
                        duration_row(
                            ui,
                            theme,
                            "Read header timeout",
                            &mut draft.http_server.read_header_timeout,
                            config.http_server.read_header_timeout,
                            &mut changed,
                        );
                        note_row(ui, theme, "Maximum time to read request headers.");
                        duration_row(
                            ui,
                            theme,
                            "Write timeout",
                            &mut draft.http_server.write_timeout,
                            config.http_server.write_timeout,
                            &mut changed,
                        );
                        note_row(ui, theme, "Maximum time to write a response.");
                        duration_row(
                            ui,
                            theme,
                            "Idle timeout",
                            &mut draft.http_server.idle_timeout,
                            config.http_server.idle_timeout,
                            &mut changed,
                        );
                        note_row(ui, theme, "Keep-alive idle timeout.");
                    });
                });
                widgets::control_group(ui, "Static assets", |ui| {
                    grid(ui, theme, |ui| {
                        text_row(
                            ui,
                            theme,
                            "Directory",
                            &mut draft.http_server.static_assets.dir,
                            config.http_server.static_assets.dir.display(),
                            &mut changed,
                        );
                        note_row(ui, theme, "Directory containing the built web UI.");
                        text_row(
                            ui,
                            theme,
                            "Index",
                            &mut draft.http_server.static_assets.index,
                            &config.http_server.static_assets.index,
                            &mut changed,
                        );
                        note_row(ui, theme, "Index file served for the UI root.");
                        bool_row(
                            ui,
                            theme,
                            "SPA fallback",
                            &mut draft.http_server.static_assets.spa_fallback,
                            config.http_server.static_assets.spa_fallback,
                            &mut changed,
                        );
                        note_row(ui, theme, "Serve the index for unknown non-API paths.");
                        bool_row(
                            ui,
                            theme,
                            "Precompressed assets",
                            &mut draft.http_server.static_assets.precompressed,
                            config.http_server.static_assets.precompressed,
                            &mut changed,
                        );
                        note_row(ui, theme, "Prefer sibling .br or .gz files when supported.");
                    });
                });
            });

            section(ui, theme, "History log", jump_to == Some("History log"), |ui| {
                widgets::control_group(ui, "Storage", |ui| {
                    grid(ui, theme, |ui| {
                        duration_row(
                            ui,
                            theme,
                            "Flush interval",
                            &mut draft.history.flush_interval,
                            config.history.flush_interval,
                            &mut changed,
                        );
                        note_row(ui, theme, "How often active history log segments are synced to disk.");
                        octal_row(
                            ui,
                            theme,
                            "File mode",
                            &mut draft.history.file_mode,
                            config.history.file_mode,
                            &mut changed,
                        );
                        note_row(ui, theme, "Unix permissions for new history log segments.");
                        corrupt_row(
                            ui,
                            theme,
                            "On corrupt",
                            &mut draft.history.on_corrupt,
                            config.history.on_corrupt,
                            &mut changed,
                            "config-history-corrupt",
                        );
                        note_row(ui, theme, "Ignore skips a corrupt segment; Fail refuses startup.");
                    });
                });
                widgets::control_group(ui, "Message history log", |ui| {
                    grid(ui, theme, |ui| {
                        text_row(
                            ui,
                            theme,
                            "Directory",
                            &mut draft.history.messages.dir,
                            config.history.messages.dir.display(),
                            &mut changed,
                        );
                        note_row(
                            ui,
                            theme,
                            "Segmented message history log (.hseg). Legacy messages.log files are not read.",
                        );
                        size_row(
                            ui,
                            theme,
                            "Memory size",
                            &mut draft.history.messages.memory_size,
                            config.history.messages.memory_size,
                            &mut changed,
                        );
                        note_row(
                            ui,
                            theme,
                            "In-memory hot store used by messages.list and messages.get.",
                        );
                        size_row(
                            ui,
                            theme,
                            "History log size",
                            &mut draft.history.messages.history_size,
                            config.history.messages.history_size,
                            &mut changed,
                        );
                        note_row(
                            ui,
                            theme,
                            "Oldest sealed segments are deleted above this size.",
                        );
                        size_row(
                            ui,
                            theme,
                            "Segment size",
                            &mut draft.history.messages.segment_size,
                            config.history.messages.segment_size,
                            &mut changed,
                        );
                        note_row(ui, theme, "Target size before a new segment is started.");
                        duration_row(
                            ui,
                            theme,
                            "Pending timeout",
                            &mut draft.history.messages.pending_timeout,
                            config.history.messages.pending_timeout,
                            &mut changed,
                        );
                        note_row(
                            ui,
                            theme,
                            "Unresolved outgoing messages are recorded as timed out.",
                        );
                    });
                });
                widgets::control_group(ui, "Task history log", |ui| {
                    grid(ui, theme, |ui| {
                        text_row(
                            ui,
                            theme,
                            "Directory",
                            &mut draft.history.tasks.dir,
                            config.history.tasks.dir.display(),
                            &mut changed,
                        );
                        note_row(ui, theme, "One segmented .hseg partition per task.");
                        size_row(
                            ui,
                            theme,
                            "Segment size",
                            &mut draft.history.tasks.segment_size,
                            config.history.tasks.segment_size,
                            &mut changed,
                        );
                        note_row(
                            ui,
                            theme,
                            "Target size before a task history log segment is rotated.",
                        );
                    });
                });
                ui.label(
                    RichText::new(
                        "Per-task history log size and row limits are configured in the task editor.",
                    )
                    .size(13.0)
                    .color(palette(theme).muted),
                );
                widgets::control_group(ui, "State history log", |ui| {
                    grid(ui, theme, |ui| {
                        text_row(
                            ui,
                            theme,
                            "Directory",
                            &mut draft.history.states.dir,
                            config.history.states.dir.display(),
                            &mut changed,
                        );
                        note_row(ui, theme, "One segmented .hseg partition per state collector.");
                        size_row(
                            ui,
                            theme,
                            "Segment size",
                            &mut draft.history.states.segment_size,
                            config.history.states.segment_size,
                            &mut changed,
                        );
                        note_row(
                            ui,
                            theme,
                            "Target size before a state history log segment is rotated.",
                        );
                    });
                });
                ui.label(
                    RichText::new(
                        "Per-state history log size and row limits are configured in the state editor.",
                    )
                    .size(13.0)
                    .color(palette(theme).muted),
                );
                widgets::control_group(ui, "Thing history log", |ui| {
                    grid(ui, theme, |ui| {
                        text_row(
                            ui,
                            theme,
                            "Directory",
                            &mut draft.history.things.dir,
                            config.history.things.dir.display(),
                            &mut changed,
                        );
                        note_row(ui, theme, "One directory per thing (latest snapshot + history log segments).");
                        size_row(
                            ui,
                            theme,
                            "Segment size",
                            &mut draft.history.things.segment_size,
                            config.history.things.segment_size,
                            &mut changed,
                        );
                        note_row(ui, theme, "Target size before a thing history log segment is rotated.");
                    });
                });
            });

            section(ui, theme, "Task engine", jump_to == Some("Task engine"), |ui| {
                widgets::control_group(ui, "Safety limits", |ui| {
                    grid(ui, theme, |ui| {
                        size_row(
                            ui,
                            theme,
                            "Max trigger payload",
                            &mut draft.task_engine.max_trigger_payload_size,
                            config.task_engine.max_trigger_payload_size,
                            &mut changed,
                        );
                        note_row(
                            ui,
                            theme,
                            "Largest accepted trigger payload; the hard cap may be lower.",
                        );
                        number_row_u32(
                            ui,
                            theme,
                            "Max concurrent runs",
                            &mut draft.task_engine.max_concurrent_runs,
                            config.task_engine.max_concurrent_runs,
                            &mut changed,
                        );
                        note_row(
                            ui,
                            theme,
                            "Global cap across tasks; excess triggers are suppressed.",
                        );
                        number_row_u32(
                            ui,
                            theme,
                            "Max chain depth",
                            &mut draft.task_engine.max_chain_depth,
                            config.task_engine.max_chain_depth,
                            &mut changed,
                        );
                        note_row(
                            ui,
                            theme,
                            "Maximum next-task depth from one trigger.",
                        );
                        number_row_u32(
                            ui,
                            theme,
                            "Max fan out",
                            &mut draft.task_engine.max_fan_out,
                            config.task_engine.max_fan_out,
                            &mut changed,
                        );
                        note_row(
                            ui,
                            theme,
                            "Maximum net tasks started from one trigger fan-out.",
                        );
                        number_row_u32(
                            ui,
                            theme,
                            "Run feed rows",
                            &mut draft.task_engine.run_feed.max_rows,
                            config.task_engine.run_feed.max_rows,
                            &mut changed,
                        );
                        note_row(
                            ui,
                            theme,
                            "Recent completed runs kept in memory and returned by tasks.runFeed.",
                        );
                        size_row(
                            ui,
                            theme,
                            "Run feed size",
                            &mut draft.task_engine.run_feed.max_size,
                            config.task_engine.run_feed.max_size,
                            &mut changed,
                        );
                        note_row(
                            ui,
                            theme,
                            "Byte cap for recent runs; the oldest run is evicted first.",
                        );
                    });
                });
            });

            section(ui, theme, "State engine", jump_to == Some("State engine"), |ui| {
                widgets::control_group(ui, "Pacing", |ui| {
                    grid(ui, theme, |ui| {
                        duration_row(
                            ui,
                            theme,
                            "Min poll interval",
                            &mut draft.state_engine.min_poll_interval,
                            config.state_engine.min_poll_interval,
                            &mut changed,
                        );
                        note_row(
                            ui,
                            theme,
                            "Minimum spacing between node poll attempts on one service.",
                        );
                        duration_row(
                            ui,
                            theme,
                            "Response timeout",
                            &mut draft.state_engine.response_timeout,
                            config.state_engine.response_timeout,
                            &mut changed,
                        );
                        note_row(
                            ui,
                            theme,
                            "Application report window after a SendData transaction. The controller transmit timeout is set on the Z-Wave service.",
                        );
                        duration_row(
                            ui,
                            theme,
                            "Max backoff",
                            &mut draft.state_engine.max_backoff,
                            config.state_engine.max_backoff,
                            &mut changed,
                        );
                        note_row(
                            ui,
                            theme,
                            "Maximum retry delay for a failed node or probe. Default 5 min; effective minimum 2 × response timeout.",
                        );
                    });
                });
            });

        });
    widgets::set_auto_focus_recording(ui.ctx(), false);

    if changed {
        app.config_ui.saved = false;
        app.config_ui.error = None;
    }
    let dirty = match (&app.config, app.config_ui.draft.as_mut()) {
        (Some(config), Some(draft)) => draft.differs_from(config),
        _ => false,
    };
    app.config_ui.dirty = dirty;
}

fn section(ui: &mut Ui, _theme: UiTheme, title: &str, jump: bool, body: impl FnOnce(&mut Ui)) {
    ui.add_space(4.0);
    let id_salt = ("config-section", title);
    let header_id = ui
        .scope_id()
        .with(egui::IdSalt::new("child"))
        .with(egui::IdSalt::new(id_salt));
    widgets::record_focus_id(ui.ctx(), header_id);
    let response = egui::CollapsingHeader::new(RichText::new(title).size(15.0).strong())
        .id_salt(id_salt)
        .default_open(true)
        .open(jump.then_some(true))
        .show(ui, body);
    debug_assert_eq!(response.header_response.id, header_id);
    if jump {
        ui.scroll_to_rect(response.header_response.rect, Some(egui::Align::TOP));
    }
}

fn grid(ui: &mut Ui, _theme: UiTheme, body: impl FnOnce(&mut Ui)) {
    egui::Grid::new(ui.next_auto_id())
        .num_columns(2)
        .spacing([18.0, 4.0])
        .show(ui, body);
}

fn note_row(ui: &mut Ui, theme: UiTheme, note: &str) {
    ui.label("");
    ui.label(RichText::new(note).small().color(palette(theme).muted));
    ui.end_row();
}

fn field_label(theme: UiTheme, label: &str) -> RichText {
    widgets::field_label_text(theme, label)
}

fn text_row(
    ui: &mut Ui,
    theme: UiTheme,
    label: &str,
    value: &mut String,
    previous: impl std::fmt::Display,
    changed: &mut bool,
) {
    let previous = previous.to_string();
    ui.label(field_label(theme, label));
    *changed |= fields::mono_text(ui, theme, value, &previous, "", 420.0);
    ui.end_row();
}

fn bool_row(
    ui: &mut Ui,
    theme: UiTheme,
    label: &str,
    value: &mut bool,
    previous: bool,
    changed: &mut bool,
) {
    ui.label(field_label(theme, label));
    *changed |= fields::checkbox(ui, theme, value, "Enabled", previous);
    ui.end_row();
}

fn duration_row(
    ui: &mut Ui,
    theme: UiTheme,
    label: &str,
    value: &mut String,
    previous: impl std::fmt::Display,
    changed: &mut bool,
) {
    let previous = previous.to_string();
    ui.label(field_label(theme, label));
    *changed |= fields::duration(ui, theme, value, &previous, std::time::Duration::ZERO, true);
    ui.end_row();
}

fn size_row(
    ui: &mut Ui,
    theme: UiTheme,
    label: &str,
    value: &mut String,
    previous: impl std::fmt::Display,
    changed: &mut bool,
) {
    let previous = previous.to_string();
    ui.label(field_label(theme, label));
    *changed |= fields::size(ui, theme, value, &previous, 0);
    ui.end_row();
}

fn number_row_u16(
    ui: &mut Ui,
    theme: UiTheme,
    label: &str,
    value: &mut String,
    previous: impl std::fmt::Display,
    changed: &mut bool,
) {
    number_row(ui, theme, label, value, previous, changed, u16::MAX as u64)
}

fn number_row_u32(
    ui: &mut Ui,
    theme: UiTheme,
    label: &str,
    value: &mut String,
    previous: impl std::fmt::Display,
    changed: &mut bool,
) {
    number_row(ui, theme, label, value, previous, changed, u32::MAX as u64)
}

fn number_row(
    ui: &mut Ui,
    theme: UiTheme,
    label: &str,
    value: &mut String,
    previous: impl std::fmt::Display,
    changed: &mut bool,
    max: u64,
) {
    let previous = previous.to_string();
    ui.label(field_label(theme, label));
    if let Ok(mut number) = value.trim().parse::<u64>() {
        ui.horizontal(|ui| {
            let response = ui.add(DragValue::new(&mut number).range(0..=max).speed(1.0));
            widgets::record_auto_focus_response(ui, &response);
            if response.changed() {
                *value = number.to_string();
                *changed = true;
            }
            if previous_hint(ui, theme, value.trim() != previous.trim(), &previous) {
                *value = previous.clone();
                *changed = true;
            }
        });
    } else {
        ui.horizontal(|ui| {
            let response = ui.add(
                TextEdit::singleline(value)
                    .desired_width(180.0)
                    .font(TextStyle::Monospace),
            );
            widgets::record_auto_focus_response(ui, &response);
            widgets::scroll_on_focus(&response);
            *changed |= response.changed();
            if previous_hint(ui, theme, value.trim() != previous.trim(), &previous) {
                *value = previous.clone();
                *changed = true;
            }
        });
    }
    ui.end_row();
}

fn octal_row(
    ui: &mut Ui,
    theme: UiTheme,
    label: &str,
    value: &mut String,
    previous: impl std::fmt::Display,
    changed: &mut bool,
) {
    let previous = previous.to_string();
    ui.label(field_label(theme, label));
    ui.horizontal(|ui| {
        let response = ui.add(
            TextEdit::singleline(value)
                .hint_text("0644")
                .desired_width(120.0)
                .font(TextStyle::Monospace),
        );
        widgets::record_auto_focus_response(ui, &response);
        widgets::scroll_on_focus(&response);
        if response.changed() {
            let filtered: String = value
                .chars()
                .filter(|character| matches!(character, '0'..='7'))
                .collect();
            if *value != filtered {
                *value = filtered;
            }
            *changed = true;
        }
        if previous_hint(ui, theme, value.trim() != previous.trim(), &previous) {
            *value = previous.clone();
            *changed = true;
        }
    });
    ui.end_row();
}

fn corrupt_row(
    ui: &mut Ui,
    theme: UiTheme,
    label: &str,
    value: &mut CorruptPolicy,
    previous: CorruptPolicy,
    changed: &mut bool,
    id_salt: &str,
) {
    ui.label(field_label(theme, label));
    ui.horizontal(|ui| {
        let response = ComboBox::from_id_salt(id_salt)
            .selected_text(corrupt_label(*value))
            .show_ui(ui, |ui| {
                let mut changed = false;
                changed |= ui
                    .selectable_value(value, CorruptPolicy::Ignore, "Ignore")
                    .changed();
                changed |= ui
                    .selectable_value(value, CorruptPolicy::Fail, "Fail")
                    .changed();
                changed
            });
        widgets::record_auto_focus_response(ui, &response.response);
        let selection_changed = response.inner.unwrap_or(false);
        *changed |= selection_changed;
        if previous_hint(ui, theme, *value != previous, corrupt_label(previous)) {
            *value = previous;
            *changed = true;
        }
    });
    ui.end_row();
}

fn archive_label(archive: Archive) -> &'static str {
    match archive {
        Archive::None => "None",
        Archive::Zip => "Zip",
    }
}

fn corrupt_label(policy: CorruptPolicy) -> &'static str {
    match policy {
        CorruptPolicy::Ignore => "Ignore",
        CorruptPolicy::Fail => "Fail",
    }
}
