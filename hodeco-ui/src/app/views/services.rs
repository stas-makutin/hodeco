//! Services tab: service list and per-service actions.

use super::super::{App, Dialog};
use crate::ui::list::{EnterAction, ListControls, ListControlsRequest, RowClick, TableList};
use crate::ui::widgets;

use egui::{RichText, Ui};
use egui_extras::Column;

pub(crate) fn ui(app: &mut App, ui: &mut Ui) {
    let theme = app.theme;
    let palette = app.palette();
    let ready = app.gateway.phase() == crate::client::Phase::Ready;
    let live = app.gateway.phase().is_live();
    let catalogs_ready = !app.protocols.is_empty() && !app.transports.is_empty();
    let services = app.services.clone();

    widgets::page_header(
        ui,
        theme,
        "Services",
        Some(&format!("{} configured", services.len())),
        |ui| {
            if ui.add_enabled(live, egui::Button::new("Refresh")).clicked() {
                app.refresh_services();
            }
            if ui
                .add_enabled(ready, egui::Button::new("Send message"))
                .clicked()
            {
                app.open_builder(None);
            }
            if ui
                .add_enabled(ready && catalogs_ready, egui::Button::new("Add service"))
                .on_disabled_hover_text(if ready {
                    "Waiting for the protocol and transport catalogs."
                } else {
                    "Wait for the gateway to finish loading."
                })
                .clicked()
            {
                let protocol = app
                    .protocols
                    .first()
                    .map(|protocol| protocol.id)
                    .unwrap_or_default();
                let transport = app
                    .transports
                    .first()
                    .map(|transport| transport.id)
                    .unwrap_or_default();
                app.open_add_service(protocol, transport, "");
            }
        },
    );

    if services.is_empty() {
        if !live {
            widgets::loading_state(ui, theme, "Loading services…");
        } else {
            widgets::empty_state(
                ui,
                theme,
                "No services configured",
                "Add a service manually or run discovery to find a port.",
            );
        }
        return;
    }

    let selection_id = ui.scope_id().with("services-selected");
    let selected = ui.data(|data| data.get_temp::<usize>(selection_id));
    let page = widgets::visible_page_rows(ui, 32.0, 28.0);
    let mut controls = ListControls::begin(
        ui,
        theme,
        ListControlsRequest {
            salt: "services-list",
            selected,
            len: services.len(),
            fallback: 0,
            page_step: page,
            keyboard_enabled: app.dialog.is_none(),
            row_action_tab: true,
            enter: EnterAction::None,
        },
    );
    let mut activate = None;
    if controls.activate
        && let Some(service) = controls.selected.and_then(|index| services.get(index))
    {
        activate = Some(service.clone());
    }
    if let Some(service) = activate {
        app.open_service_status(&service);
    }
    let action_row = controls.action_row;
    let mut action_focus_id = None;
    let clicked = TableList::new(
        "services-table",
        "services-horizontal",
        950.0,
        services.len(),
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
                .column(Column::initial(120.0).at_least(80.0))
                .column(Column::initial(95.0).at_least(70.0))
                .column(Column::initial(90.0).at_least(70.0))
                .column(Column::initial(110.0).at_least(80.0))
                .column(Column::initial(150.0).at_least(110.0))
                .column(Column::remainder().at_least(330.0))
        },
        |header| {
            for title in [
                "Alias",
                "Protocol",
                "Transport",
                "Entry",
                "State",
                "Actions",
            ] {
                header.col(|ui| {
                    ui.label(RichText::new(title).strong());
                });
            }
        },
        |row| {
            let index = row.index();
            let service = &services[index];
            row.col(|ui| match &service.alias {
                Some(alias) => {
                    ui.label(RichText::new(alias).strong());
                }
                None => {
                    ui.label(RichText::new("—").color(palette.muted));
                }
            });
            row.col(|ui| {
                ui.label(crate::model::protocol_id_label(service.protocol));
            });
            row.col(|ui| {
                ui.label(crate::model::transport_id_label(service.transport));
            });
            row.col(|ui| {
                ui.label(&service.entry);
            });
            row.col(|ui| {
                let color = crate::theme::service_state_color(theme, service.status.state);
                let response = ui.label(
                    RichText::new(super::super::service_status_label(service.status.state))
                        .color(color),
                );
                if let Some(error) = &service.status.error {
                    response.on_hover_text(error);
                }
            });
            row.col(|ui| {
                ui.horizontal(|ui| {
                    let status = ui.add_enabled(live, egui::Button::new("Status").small());
                    if index == action_row {
                        action_focus_id = Some(status.id);
                    }
                    if status.clicked() {
                        app.open_service_status(service);
                    }
                    if ui
                        .add_enabled(live, egui::Button::new("Params").small())
                        .clicked()
                    {
                        app.open_service_params(service);
                    }
                    if ui
                        .add_enabled(ready, egui::Button::new("Alias").small())
                        .clicked()
                    {
                        app.open_edit_alias(service);
                    }
                    if ui
                        .add_enabled(ready, egui::Button::new("Send").small())
                        .clicked()
                    {
                        app.open_builder(Some(crate::model::service_ref(service)));
                    }
                    if ui
                        .add_enabled(ready, egui::Button::new("Remove").small())
                        .clicked()
                    {
                        app.dialog = Some(Dialog::ConfirmRemove(service.clone()));
                    }
                });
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
    if controls.focus_row_actions
        && let Some(id) = action_focus_id
    {
        ui.memory_mut(|memory| memory.request_focus(id));
    }
}
