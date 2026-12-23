//! Discovery tab: choose a protocol/transport pair, run discovery, and add a
//! discovered entry as a service.

use super::super::App;
use crate::ui::list::{EnterAction, ListControls, ListControlsRequest, RowClick, TableList};
use crate::ui::widgets::{self, Tone};

use egui::{ComboBox, RichText, Ui};
use egui_extras::Column;
use hodeco_contract::domain::{DiscoveryState, TransportInfo};

pub(crate) fn ui(app: &mut App, ui: &mut Ui) {
    let theme = app.theme;
    let palette = app.palette();
    let ready = app.gateway.phase() == crate::client::Phase::Ready;
    let running = app
        .discovery
        .current
        .as_ref()
        .is_some_and(|discovery| discovery.state == DiscoveryState::Running);
    let protocols = app.protocols.clone();
    let transports = app.transports.clone();

    let mut header_focus = Vec::new();
    widgets::page_header(
        ui,
        theme,
        "Discovery",
        Some("Find transport entries and add them as services"),
        |ui| {
            let start = ui.add_enabled(
                ready && !running,
                egui::Button::new(if app.discovery.starting {
                    "Starting…"
                } else {
                    "Start discovery"
                }),
            );
            if ready && !running {
                header_focus.push(start.id);
            }
            if start.clicked() {
                app.start_discovery();
            }
            let cancel = ui.add_enabled(running, egui::Button::new("Cancel"));
            if running {
                header_focus.push(cancel.id);
            }
            if cancel.clicked() {
                app.cancel_discovery();
            }
        },
    );
    header_focus.reverse();
    widgets::record_focus_ids(ui, header_focus);

    ui.horizontal(|ui| {
        ui.label("Protocol");
        let selected_protocol = if app.discovery.protocol == 0 {
            "Select protocol".to_string()
        } else {
            protocols
                .iter()
                .find(|protocol| protocol.id == app.discovery.protocol)
                .map(|protocol| protocol.name.to_string())
                .unwrap_or_else(|| {
                    crate::model::protocol_id_label(app.discovery.protocol).to_string()
                })
        };
        let protocol_response = ComboBox::from_id_salt("discovery-protocol")
            .selected_text(selected_protocol)
            .show_ui(ui, |ui| {
                for protocol in &protocols {
                    ui.selectable_value(
                        &mut app.discovery.protocol,
                        protocol.id,
                        protocol.name.to_string(),
                    );
                }
            });
        widgets::record_focus_response(ui, &protocol_response.response);
        let supported: Vec<&TransportInfo> =
            crate::model::supported_transports(&protocols, app.discovery.protocol, &transports);
        if !supported
            .iter()
            .any(|transport| transport.id == app.discovery.transport)
        {
            app.discovery.transport = supported
                .first()
                .map(|transport| transport.id)
                .unwrap_or_default();
        }
        ui.add_space(12.0);
        ui.label("Transport");
        let selected_transport = if app.discovery.transport == 0 {
            "No compatible transport".to_string()
        } else {
            supported
                .iter()
                .find(|transport| transport.id == app.discovery.transport)
                .map(|transport| transport.name.to_string())
                .unwrap_or_else(|| {
                    crate::model::transport_id_label(app.discovery.transport).to_string()
                })
        };
        let transport_response = ComboBox::from_id_salt("discovery-transport")
            .selected_text(selected_transport)
            .show_ui(ui, |ui| {
                for transport in &supported {
                    ui.selectable_value(
                        &mut app.discovery.transport,
                        transport.id,
                        transport.name.to_string(),
                    );
                }
            });
        widgets::record_focus_response(ui, &transport_response.response);
    });
    let key = (app.discovery.protocol, app.discovery.transport);
    if app
        .discovery
        .editor_key
        .as_ref()
        .is_some_and(|existing| existing != &key)
    {
        app.discovery.editor = None;
        app.discovery.editor_key = None;
    }
    if key.0 != 0 && key.1 != 0 {
        app.ensure_protocol_params(key.0, key.1);
    }
    let definitions = app.protocol_params.get(&key).cloned();
    let definition_error = app.protocol_params_errors.get(&key).cloned();
    if let Some(definitions) = &definitions
        && app.discovery.editor_key.as_ref() != Some(&key)
    {
        app.discovery.editor = Some(crate::ui::params::ParamEditor::new_overrides(
            definitions,
            &hodeco_contract::domain::ParamValues::new(),
        ));
        app.discovery.editor_key = Some(key);
    }

    if key.0 != 0 && key.1 != 0 {
        ui.add_space(6.0);
        let probe_response = egui::CollapsingHeader::new("Probe parameters")
            .default_open(false)
            .show(ui, |ui| {
                ui.label(
                    RichText::new(
                        "Optional serial settings used for the discovery probe. Values equal to the defaults are omitted.",
                    )
                    .size(13.5)
                    .color(palette.muted),
                );
                if let Some(definitions) = &definitions {
                    if definitions.is_empty() {
                        ui.label(
                            RichText::new("No parameters are exposed for this pair.")
                                .size(13.5)
                                .color(palette.muted),
                        );
                    } else if let Some(editor) = &mut app.discovery.editor {
                        widgets::set_auto_focus_recording(ui.ctx(), true);
                        editor.ui(ui, theme);
                        widgets::set_auto_focus_recording(ui.ctx(), false);
                    }
                } else if let Some(error) = &definition_error {
                    ui.label(RichText::new(error).size(13.5).color(palette.red));
                } else {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().size(14.0));
                        ui.label(
                            RichText::new("Loading parameter definitions…")
                                .size(13.5)
                                .color(palette.muted),
                        );
                    });
                }
            });
        widgets::record_focus_response(ui, &probe_response.header_response);
    }

    if app.protocols.is_empty() || app.transports.is_empty() {
        ui.label(
            RichText::new("Catalogs are still loading; discovery is unavailable.")
                .size(13.5)
                .color(palette.muted),
        );
    } else if !ready {
        ui.label(
            RichText::new("Start is disabled until the gateway finishes loading.")
                .size(13.5)
                .color(palette.amber),
        );
    }

    if let Some(error) = &app.discovery.error {
        ui.add_space(6.0);
        widgets::banner(
            ui,
            theme,
            Tone::Error,
            "Discovery error",
            Some(error),
            |_ui| {},
        );
    }

    ui.add_space(8.0);
    let viewing_earlier = app.discovery.viewing.is_some();
    let current_running = app
        .discovery
        .current
        .as_ref()
        .is_some_and(|current| current.state == DiscoveryState::Running);
    let shown = app
        .discovery
        .viewing
        .and_then(|id| {
            app.discovery
                .history
                .iter()
                .find(|entry| entry.info.id == id)
                .map(|entry| entry.info.clone())
        })
        .or_else(|| app.discovery.current.clone());
    match shown {
        Some(discovery) => {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!(
                        "{} / {}",
                        crate::model::protocol_id_label(discovery.protocol),
                        crate::model::transport_id_label(discovery.transport)
                    ))
                    .strong(),
                );
                let (tone, label) = match discovery.state {
                    DiscoveryState::Running => (Tone::Info, "Running"),
                    DiscoveryState::Finished => (Tone::Success, "Finished"),
                    DiscoveryState::Cancelled => (Tone::Neutral, "Cancelled"),
                    DiscoveryState::Failed => (Tone::Error, "Failed"),
                };
                widgets::pill(ui, theme, label, tone);
                ui.label(
                    RichText::new(format!("{} entries", discovery.entries.len()))
                        .size(13.5)
                        .color(palette.muted),
                );
                if viewing_earlier {
                    ui.label(
                        RichText::new("earlier scan")
                            .size(14.0)
                            .color(palette.muted),
                    );
                    let show_current = ui.button("Show current");
                    widgets::record_focus_response(ui, &show_current);
                    if show_current.clicked() {
                        app.discovery.viewing = None;
                    }
                    if current_running {
                        widgets::pill(ui, theme, "current scan still running", Tone::Info);
                    }
                }
            });
            ui.add_space(4.0);

            if discovery.entries.is_empty() {
                widgets::empty_state(
                    ui,
                    theme,
                    if discovery.state == DiscoveryState::Running {
                        "Scanning…"
                    } else {
                        "No entries found"
                    },
                    "Discovery results appear here as the scan progresses.",
                );
            } else {
                let selection_id = ui.scope_id().with("discovery-selected");
                let selected = ui.data(|data| data.get_temp::<usize>(selection_id));
                let page = widgets::visible_page_rows(ui, 32.0, 28.0);
                let mut controls = ListControls::begin(
                    ui,
                    theme,
                    ListControlsRequest {
                        salt: "discovery-list",
                        selected,
                        len: discovery.entries.len(),
                        fallback: 0,
                        page_step: page,
                        keyboard_enabled: app.dialog.is_none(),
                        row_action_tab: true,
                        enter: EnterAction::None,
                    },
                );
                let mut activate = None;
                if controls.activate
                    && let Some(entry) = controls
                        .selected
                        .and_then(|index| discovery.entries.get(index))
                {
                    activate = Some(entry.clone());
                }
                if let Some(entry) = activate
                    && entry.available
                {
                    app.open_add_service(discovery.protocol, discovery.transport, entry.entry);
                }
                let action_row = controls.action_row;
                let mut action_focus_id = None;
                let mut row_focus = Vec::new();
                let clicked = TableList::new(
                    "discovery-table-v2",
                    "discovery-horizontal",
                    600.0,
                    discovery.entries.len(),
                    32.0,
                    28.0,
                    controls.selected,
                )
                .scroll_to(controls.scroll_to)
                .row_click(RowClick::ResponseOrRaw)
                .show(
                    ui,
                    |table| {
                        table
                            .column(Column::initial(120.0).at_least(90.0))
                            .column(Column::initial(100.0).at_least(84.0))
                            .column(Column::exact(126.0))
                            .column(Column::remainder().at_least(140.0).clip(true))
                    },
                    |header| {
                        for title in ["Entry", "Status", "Actions", "Description"] {
                            header.col(|ui| {
                                ui.label(RichText::new(title).strong());
                            });
                        }
                    },
                    |row| {
                        let index = row.index();
                        let entry = &discovery.entries[index];
                        row.col(|ui| {
                            ui.label(RichText::new(&entry.entry).monospace());
                        });
                        row.col(|ui| {
                            if entry.available {
                                ui.label(RichText::new("Available").color(palette.green));
                            } else {
                                let response =
                                    ui.label(RichText::new("Unavailable").color(palette.muted));
                                if let Some(error) = &entry.error {
                                    response.on_hover_text(error);
                                }
                            }
                        });
                        row.col(|ui| {
                            let enabled = ready && entry.available;
                            let response =
                                ui.add_enabled(enabled, egui::Button::new("Add service").small());
                            let response = if enabled {
                                response
                            } else {
                                response.on_disabled_hover_text(if ready {
                                    entry
                                        .error
                                        .as_deref()
                                        .unwrap_or("Only available entries can be added.")
                                } else {
                                    "Wait for the gateway to finish loading."
                                })
                            };
                            if enabled {
                                row_focus.push((index, response.id));
                            }
                            if index == action_row {
                                action_focus_id = Some(response.id);
                            }
                            if response.clicked() {
                                app.open_add_service(
                                    discovery.protocol,
                                    discovery.transport,
                                    entry.entry.clone(),
                                );
                            }
                        });
                        row.col(|ui| {
                            ui.label(entry.description.as_deref().unwrap_or("—"));
                        });
                    },
                );
                if let Some(index) = clicked {
                    controls.selected = Some(index);
                    if app.dialog.is_none() {
                        controls.select_clicked(ui, index);
                    }
                }
                if let Some(selected) = controls.selected {
                    ui.data_mut(|data| data.insert_temp(selection_id, selected));
                }
                widgets::record_row_focus_controls(ui, controls.selected, &row_focus);
                if let Some(id) = action_focus_id
                    && controls.focus_row_actions
                {
                    ui.memory_mut(|memory| memory.request_focus(id));
                }
            }
        }
        None => {
            widgets::empty_state(
                ui,
                theme,
                "No discovery yet",
                "Select a protocol and transport, then start discovery.",
            );
        }
    }

    if app.discovery.history.len() > 1 {
        ui.add_space(8.0);
        let recent_response =
            egui::CollapsingHeader::new(format!("Recent scans ({})", app.discovery.history.len()))
                .default_open(false)
                .show(ui, |ui| {
                    let shown_id = app
                        .discovery
                        .viewing
                        .or_else(|| app.discovery.current.as_ref().map(|current| current.id));
                    let mut view = None;
                    for entry in app.discovery.history.iter().rev() {
                        let discovery = &entry.info;
                        let is_shown = shown_id == Some(discovery.id);
                        let (tone, label) = match discovery.state {
                            DiscoveryState::Running => (Tone::Info, "Running"),
                            DiscoveryState::Finished => (Tone::Success, "Finished"),
                            DiscoveryState::Cancelled => (Tone::Neutral, "Cancelled"),
                            DiscoveryState::Failed => (Tone::Error, "Failed"),
                        };
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(crate::model::format_datetime(entry.seen_at))
                                    .monospace()
                                    .size(13.5)
                                    .color(palette.muted),
                            );
                            ui.label(
                                RichText::new(format!(
                                    "{} / {}",
                                    crate::model::protocol_id_label(discovery.protocol),
                                    crate::model::transport_id_label(discovery.transport)
                                ))
                                .monospace(),
                            );
                            widgets::pill(ui, theme, label, tone);
                            ui.label(
                                RichText::new(format!("{} entries", discovery.entries.len()))
                                    .size(13.5)
                                    .color(palette.muted),
                            );
                            if is_shown {
                                ui.label(RichText::new("shown").size(14.0).color(palette.green));
                            } else {
                                let response = ui.small_button("View");
                                widgets::record_focus_response(ui, &response);
                                if response.clicked() {
                                    view = Some(discovery.id);
                                }
                            }
                        });
                    }
                    if let Some(id) = view {
                        let current_id = app.discovery.current.as_ref().map(|current| current.id);
                        app.discovery.viewing = (current_id != Some(id)).then_some(id);
                    }
                });
        widgets::record_focus_response(ui, &recent_response.header_response);
    }
}
