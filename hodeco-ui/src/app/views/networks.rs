//! Networks tab: read-only network list and selected-network context pane.

use super::super::{App, service_status_label};
use crate::model;
use crate::theme::{Palette, UiTheme, service_state_color};
use crate::ui::list::{EnterAction, ListControls, ListControlsRequest, RowClick, TableList};
use crate::ui::widgets::ScrollAreaFocusExt as _;
use crate::ui::widgets::{self, Tone};

use egui::{RichText, Ui};
use egui_extras::Column;
use hodeco_contract::api::things::{NetworkRow, NetworksListResult, ThingInfo};
use hodeco_contract::domain::{ServiceInfo, ServiceKey, ServiceState};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum NetworkPadTab {
    #[default]
    Info,
    Things,
}

impl NetworkPadTab {
    pub const ALL: [Self; 2] = [Self::Info, Self::Things];

    pub fn label(self, things: usize) -> String {
        match self {
            Self::Info => "Info".to_string(),
            Self::Things => format!("Things ({things})"),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct NetworksUi {
    pub list: Option<NetworksListResult>,
    pub loading: bool,
    pub error: Option<String>,
    /// Underlying service key rather than effective network ID, so an alias
    /// rename keeps the selection on the same service.
    pub selected: Option<ServiceKey>,
    pub pad_tab: NetworkPadTab,
    /// Body height of the network table in the last frame, used to keep the
    /// selected row visible when the context pane opens or is resized.
    pub list_height: f32,
}

impl NetworksUi {
    pub fn clear_selection(&mut self) {
        self.selected = None;
        self.pad_tab = NetworkPadTab::Info;
    }

    pub fn reconcile_selection(&mut self) {
        let Some(selected) = &self.selected else {
            return;
        };
        let exists = self.list.as_ref().is_some_and(|list| {
            list.networks
                .iter()
                .any(|row| list.services.get(row.service) == Some(selected))
        });
        if !exists {
            self.clear_selection();
        }
    }
}

#[derive(Debug, Clone)]
struct ThingUsage {
    key: String,
    id: String,
    label: String,
    bindings: Vec<String>,
}

#[derive(Debug, Clone)]
struct NetworkViewRow {
    id: String,
    service_key: Option<ServiceKey>,
    service: Option<ServiceInfo>,
    state: ServiceState,
    error: Option<String>,
    detail: Option<String>,
    things: Vec<ThingUsage>,
    /// Distinct node/eui64 addresses referenced by Things on this network.
    nodes: usize,
}

pub(crate) fn ui(app: &mut App, ui: &mut Ui) {
    let theme = app.theme;
    let live = app.gateway.phase().is_live();
    let list = app.networks.list.clone();
    let services = app.services.clone();
    let things = app.things.infos.clone();
    let rows = list
        .as_ref()
        .map(|list| build_rows(list, &services, &things))
        .unwrap_or_default();

    let subtitle = match (&list, app.networks.loading) {
        (Some(list), _) => {
            let count = list.networks.len();
            if count == 1 {
                "1 network".to_string()
            } else {
                format!("{count} networks")
            }
        }
        (None, true) => "Loading networks...".to_string(),
        (None, false) => "No networks loaded".to_string(),
    };
    widgets::page_header(ui, theme, "Networks", Some(&subtitle), |ui| {
        let response = ui.add_enabled(live, egui::Button::new("Refresh"));
        if live {
            widgets::record_focus_response(ui, &response);
        }
        if response.clicked() {
            app.refresh_services();
        }
    });

    if let Some(error) = app.networks.error.clone() {
        widgets::banner(
            ui,
            theme,
            Tone::Error,
            "Could not load networks",
            Some(&error),
            |ui| {
                let response = ui.button("Retry");
                widgets::record_focus_response(ui, &response);
                if response.clicked() {
                    app.refresh_networks();
                }
            },
        );
    }

    let Some(list) = list else {
        if app.networks.loading || !live {
            widgets::loading_state(ui, theme, "Loading networks...");
        } else {
            widgets::empty_state(
                ui,
                theme,
                "No networks loaded",
                "Refresh or check the connection to load networks.",
            );
        }
        return;
    };

    if list.networks.is_empty() {
        widgets::empty_state(
            ui,
            theme,
            "No networks configured",
            "Networks are derived from configured services. Add a service in the Services sub-tab or run Discovery.",
        );
        return;
    }

    let mut selected_index = app.networks.selected.as_ref().and_then(|key| {
        rows.iter()
            .position(|row| row.service_key.as_ref() == Some(key))
    });
    if app.networks.selected.is_some() && selected_index.is_none() {
        app.networks.clear_selection();
    }

    let page = widgets::visible_page_rows(ui, 32.0, 28.0);
    let mut controls = ListControls::begin(
        ui,
        theme,
        ListControlsRequest {
            salt: "networks-list",
            selected: selected_index,
            len: rows.len(),
            fallback: 0,
            page_step: page,
            keyboard_enabled: app.dialog.is_none(),
            row_action_tab: false,
            enter: EnterAction::None,
        },
    );
    selected_index = controls.selected;
    if let Some(index) = selected_index
        && let Some(key) = rows.get(index).and_then(|row| row.service_key.clone())
    {
        app.networks.selected = Some(key);
    }

    network_details(app, ui, rows.get(selected_index.unwrap_or(usize::MAX)));

    let list_height = ui.available_height();
    let height_changed = (app.networks.list_height - list_height).abs() > 0.5;
    app.networks.list_height = list_height;
    let scroll_to = controls.scroll_to.or_else(|| {
        (height_changed && selected_index.is_some())
            .then_some(selected_index)
            .flatten()
    });

    let clicked = TableList::new(
        "networks-table",
        "networks-horizontal",
        780.0,
        rows.len(),
        32.0,
        28.0,
        selected_index,
    )
    .scroll_to(scroll_to)
    .row_click(RowClick::ResponseOrRaw)
    .show(
        ui,
        |table| {
            table
                .column(Column::initial(180.0).at_least(120.0))
                .column(Column::initial(100.0).at_least(80.0))
                .column(Column::initial(90.0).at_least(70.0))
                .column(Column::initial(150.0).at_least(110.0))
                .column(Column::initial(100.0).at_least(80.0))
                .column(Column::remainder().at_least(80.0))
        },
        |header| {
            for title in [
                "Network",
                "Protocol",
                "Transport",
                "Entry",
                "State",
                "Things",
            ] {
                header.col(|ui| {
                    ui.label(RichText::new(title).strong());
                });
            }
        },
        |row| {
            let index = row.index();
            let network = &rows[index];
            row.col(|ui| {
                ui.label(RichText::new(&network.id).strong());
            });
            row.col(|ui| {
                let text = network
                    .service_key
                    .as_ref()
                    .map(|key| model::protocol_id_label(key.protocol))
                    .unwrap_or("-");
                ui.label(text);
            });
            row.col(|ui| {
                let text = network
                    .service_key
                    .as_ref()
                    .map(|key| model::transport_id_label(key.transport))
                    .unwrap_or("-");
                ui.label(text);
            });
            row.col(|ui| match &network.service_key {
                Some(key) => {
                    ui.label(&key.entry);
                }
                None => {
                    ui.label(RichText::new("-").color(ui.visuals().weak_text_color()));
                }
            });
            row.col(|ui| {
                let response = ui.label(
                    RichText::new(service_status_label(network.state))
                        .color(service_state_color(theme, network.state)),
                );
                if let Some(error) = &network.error {
                    response.on_hover_text(error);
                } else if let Some(detail) = &network.detail {
                    response.on_hover_text(detail);
                }
            });
            row.col(|ui| {
                ui.label(network.things.len().to_string());
            });
        },
    );
    if let Some(index) = clicked {
        controls.select_clicked(ui, index);
        if let Some(key) = rows.get(index).and_then(|row| row.service_key.clone()) {
            app.networks.selected = Some(key);
        }
    }
}

fn build_rows(
    list: &NetworksListResult,
    services: &[ServiceInfo],
    things: &BTreeMap<String, ThingInfo>,
) -> Vec<NetworkViewRow> {
    list.networks
        .iter()
        .map(|row| build_row(row, list, services, things))
        .collect()
}

fn build_row(
    row: &NetworkRow,
    list: &NetworksListResult,
    services: &[ServiceInfo],
    things: &BTreeMap<String, ThingInfo>,
) -> NetworkViewRow {
    let service_key = list.services.get(row.service).cloned();
    let service = service_key
        .as_ref()
        .and_then(|key| find_service(services, key))
        .cloned();
    let state = service
        .as_ref()
        .map(|service| service.status.state)
        .unwrap_or(row.state);
    let error = service
        .as_ref()
        .and_then(|service| service.status.error.clone());
    let detail = service
        .as_ref()
        .and_then(|service| service.status.detail.clone());
    let mut nodes = BTreeSet::new();
    let mut usage: Vec<ThingUsage> = things
        .iter()
        .filter_map(|(key, info)| {
            let bindings: Vec<String> = info
                .bindings
                .iter()
                .filter(|(_, binding)| binding.network == row.id)
                .map(|(name, _)| name.clone())
                .collect();
            if bindings.is_empty() {
                return None;
            }
            for binding in info.bindings.values() {
                if binding.network != row.id {
                    continue;
                }
                if let Some(node) = binding.node {
                    nodes.insert(format!("node:{node}"));
                } else if let Some(eui64) = &binding.eui64 {
                    nodes.insert(format!("eui64:{}", eui64.to_ascii_lowercase()));
                }
            }
            Some(ThingUsage {
                key: key.clone(),
                id: info.id.clone(),
                label: model::thing_label(info),
                bindings,
            })
        })
        .collect();
    usage.sort_by(|left, right| {
        left.label
            .to_lowercase()
            .cmp(&right.label.to_lowercase())
            .then_with(|| left.id.cmp(&right.id))
    });
    NetworkViewRow {
        id: row.id.clone(),
        service_key,
        service,
        state,
        error,
        detail,
        things: usage,
        nodes: nodes.len(),
    }
}

fn find_service<'a>(services: &'a [ServiceInfo], key: &ServiceKey) -> Option<&'a ServiceInfo> {
    services.iter().find(|service| {
        service.protocol == key.protocol
            && service.transport == key.transport
            && service.entry == key.entry
    })
}

fn service_state_tone(state: ServiceState) -> Tone {
    match state {
        ServiceState::Running => Tone::Success,
        ServiceState::Starting => Tone::Warning,
        ServiceState::Error => Tone::Error,
        ServiceState::Stopped => Tone::Neutral,
    }
}

fn network_details(app: &mut App, ui: &mut Ui, network: Option<&NetworkViewRow>) {
    let Some(network) = network else {
        return;
    };
    let theme = app.theme;
    let palette = app.palette();
    let max_height = (ui.available_height() - 160.0).max(140.0);
    let mut close = false;
    let mut pad_tab = app.networks.pad_tab;
    let mut open_thing: Option<(String, String)> = None;

    egui::Panel::bottom("hodeco-network-context")
        .resizable(true)
        .default_size(300.0)
        .min_size(160.0)
        .max_size(max_height)
        .show(ui, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("Network {}", network.id)).strong());
                ui.add_space(6.0);
                widgets::pill(
                    ui,
                    theme,
                    service_status_label(network.state),
                    service_state_tone(network.state),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let response = ui.button("Close").on_hover_text("Close network details");
                    widgets::record_focus_response(ui, &response);
                    if response.clicked() {
                        close = true;
                    }
                });
            });
            ui.horizontal(|ui| {
                for tab in NetworkPadTab::ALL {
                    let response = ui.add(egui::Button::selectable(
                        pad_tab == tab,
                        tab.label(network.things.len()),
                    ));
                    widgets::record_focus_response(ui, &response);
                    if response.clicked() {
                        ui.memory_mut(|memory| memory.request_focus(response.id));
                        pad_tab = tab;
                    }
                }
            });
            ui.separator();
            match pad_tab {
                NetworkPadTab::Info => network_info_tab(ui, theme, palette, network),
                NetworkPadTab::Things => {
                    open_thing = network_things_tab(ui, palette, network);
                }
            }
        });

    app.networks.pad_tab = pad_tab;
    if let Some((key, id)) = open_thing {
        app.open_thing_in_things_tab(key, Some(id));
    }
    if close {
        app.networks.clear_selection();
    }
}

fn network_info_tab(ui: &mut Ui, theme: UiTheme, palette: Palette, network: &NetworkViewRow) {
    ui.label(
        RichText::new("Read-only network information. Network actions are not available yet.")
            .small()
            .color(palette.muted),
    );
    ui.add_space(2.0);
    let content_width = ui.available_width();
    egui::ScrollArea::both()
        .id_salt("network-context-scroll")
        .auto_shrink([false, false])
        .show_focus_scroll(ui, |ui| {
            ui.set_max_width(content_width);
            egui::Grid::new("network-context-grid")
                .num_columns(2)
                .spacing([18.0, 4.0])
                .show(ui, |ui| {
                    widgets::field_label(ui, theme, "Network ID");
                    ui.label(RichText::new(&network.id).strong());
                    ui.end_row();

                    widgets::field_label(ui, theme, "Service");
                    let service_text = match &network.service_key {
                        Some(key) => format!(
                            "{} / {} / {}",
                            model::protocol_id_label(key.protocol),
                            model::transport_id_label(key.transport),
                            key.entry
                        ),
                        None => "-".to_string(),
                    };
                    ui.label(service_text);
                    ui.end_row();

                    widgets::field_label(ui, theme, "Alias");
                    let alias = network
                        .service
                        .as_ref()
                        .and_then(|service| service.alias.clone())
                        .unwrap_or_else(|| "-".to_string());
                    ui.label(alias);
                    ui.end_row();

                    widgets::field_label(ui, theme, "State");
                    let response = ui.label(
                        RichText::new(service_status_label(network.state))
                            .color(service_state_color(theme, network.state)),
                    );
                    if let Some(detail) = &network.detail {
                        response.on_hover_text(detail);
                    }
                    ui.end_row();

                    if let Some(error) = &network.error {
                        widgets::field_label(ui, theme, "Error");
                        ui.label(RichText::new(error).color(palette.red));
                        ui.end_row();
                    }
                });

            ui.add_space(6.0);
            ui.label(RichText::new("Technical info").strong());
            egui::Grid::new("network-tech-grid")
                .num_columns(2)
                .spacing([18.0, 4.0])
                .show(ui, |ui| {
                    widgets::field_label(ui, theme, "Controller");
                    let controller = network.detail.as_deref().unwrap_or("Unknown");
                    ui.label(controller);
                    ui.end_row();

                    widgets::field_label(ui, theme, "Nodes");
                    ui.label(network.nodes.to_string());
                    ui.end_row();
                });
            ui.label(
                RichText::new("Node count is derived from Things bindings.")
                    .small()
                    .color(palette.muted),
            );
        });
}

fn network_things_tab(
    ui: &mut Ui,
    palette: Palette,
    network: &NetworkViewRow,
) -> Option<(String, String)> {
    if network.things.is_empty() {
        ui.label(RichText::new("No Things use this network.").color(palette.muted));
        return None;
    }
    ui.label(
        RichText::new("Click a thing to open it in the Things tab.")
            .small()
            .color(palette.muted),
    );
    ui.add_space(2.0);
    let available_height = ui.available_height().max(80.0);
    let clicked = TableList::new(
        "network-things-table",
        "network-things-horizontal",
        520.0,
        network.things.len(),
        28.0,
        26.0,
        None,
    )
    .row_click(RowClick::ResponseOrRaw)
    .max_scroll_height((available_height - 30.0).max(60.0))
    .show(
        ui,
        |table| {
            table
                .column(Column::initial(220.0).at_least(140.0).clip(true))
                .column(Column::initial(140.0).at_least(100.0).clip(true))
                .column(Column::remainder().at_least(120.0).clip(true))
        },
        |header| {
            for title in ["Thing", "ID", "Bindings"] {
                header.col(|ui| {
                    ui.label(RichText::new(title).strong());
                });
            }
        },
        |row| {
            let index = row.index();
            let usage = &network.things[index];
            row.col(|ui| {
                ui.add(egui::Label::new(RichText::new(&usage.label).strong()).truncate())
                    .on_hover_text(&usage.label);
            });
            row.col(|ui| {
                ui.add(
                    egui::Label::new(RichText::new(&usage.id).small().color(palette.muted))
                        .truncate(),
                )
                .on_hover_text(&usage.id);
            });
            row.col(|ui| {
                ui.label(RichText::new(usage.bindings.join(", ")).small());
            });
        },
    );
    clicked.map(|index| {
        let usage = &network.things[index];
        (usage.key.clone(), usage.id.clone())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use hodeco_contract::api::things::NetworkRow;
    use hodeco_contract::catalog::{PROTOCOL_ZWAVE, TRANSPORT_SERIAL};

    fn key(entry: &str) -> ServiceKey {
        ServiceKey {
            protocol: PROTOCOL_ZWAVE,
            transport: TRANSPORT_SERIAL,
            entry: entry.to_string(),
        }
    }

    fn list(entry: &str, id: &str) -> NetworksListResult {
        NetworksListResult {
            services: vec![key(entry)],
            networks: vec![NetworkRow {
                id: id.to_string(),
                service: 0,
                state: ServiceState::Running,
            }],
        }
    }

    #[test]
    fn selection_survives_alias_rename_and_clears_on_removal() {
        let mut ui = NetworksUi {
            list: Some(list("COM3", "ZW")),
            selected: Some(key("COM3")),
            ..NetworksUi::default()
        };
        ui.list = Some(list("COM3", "ZW-Lobby"));
        ui.reconcile_selection();
        assert_eq!(ui.selected, Some(key("COM3")));

        ui.list = Some(NetworksListResult {
            services: vec![key("COM4")],
            networks: vec![NetworkRow {
                id: "ZW-Other".to_string(),
                service: 0,
                state: ServiceState::Stopped,
            }],
        });
        ui.reconcile_selection();
        assert_eq!(ui.selected, None);
    }
}
