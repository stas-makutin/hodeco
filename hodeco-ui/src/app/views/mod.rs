//! Tab views and modal dialogs.

use super::App;
use crate::ui::widgets;
use egui::Ui;

pub(crate) mod builder;
pub(crate) mod commands;
pub(crate) mod config_ui;
pub(crate) mod configuration;
pub(crate) mod console;
pub(crate) mod dialogs;
pub(crate) mod discovery;
pub(crate) mod messages;
pub(crate) mod networks;
pub(crate) mod recognize;
pub(crate) mod runs;
pub(crate) mod schedules;
pub(crate) mod server;
pub(crate) mod services;
pub(crate) mod states;
pub(crate) mod task_history;
pub(crate) mod tasks;
pub(crate) mod things;

impl App {
    pub(super) fn ui_networks_area(&mut self, ui: &mut Ui) {
        let record_focus = self.focus_chain_enabled();
        ui.horizontal(|ui| {
            for tab in super::NetworksTab::ALL {
                let response = ui.add(egui::Button::selectable(
                    self.networks_tab == tab,
                    tab.label(),
                ));
                if record_focus {
                    widgets::record_focus_response(ui, &response);
                }
                if response.clicked() {
                    ui.memory_mut(|memory| memory.request_focus(response.id));
                    self.networks_tab = tab;
                    if tab == super::NetworksTab::Networks {
                        self.ensure_networks_loaded();
                    }
                }
            }
        });
        ui.separator();
        match self.networks_tab {
            super::NetworksTab::Networks => networks::ui(self, ui),
            super::NetworksTab::Services => services::ui(self, ui),
            super::NetworksTab::Discovery => discovery::ui(self, ui),
        }
    }

    pub(super) fn ui_tasks_area(&mut self, ui: &mut Ui) {
        let record_focus = self.focus_chain_enabled();
        ui.horizontal(|ui| {
            for tab in super::TasksTab::ALL {
                let response = ui.add(egui::Button::selectable(self.tasks_tab == tab, tab.label()));
                if record_focus {
                    widgets::record_focus_response(ui, &response);
                }
                if response.clicked() {
                    ui.memory_mut(|memory| memory.request_focus(response.id));
                    self.request_tasks_tab(tab);
                }
            }
        });
        ui.separator();
        match self.tasks_tab {
            super::TasksTab::Tasks => tasks::ui(self, ui),
            super::TasksTab::Schedules => schedules::ui(self, ui),
            super::TasksTab::Commands => commands::ui(self, ui),
            super::TasksTab::Runs => runs::ui(self, ui),
        }
    }

    pub(super) fn ui_things_area(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            for tab in super::ThingsTab::ALL {
                if ui
                    .add(egui::Button::selectable(
                        self.things_tab == tab,
                        tab.label(),
                    ))
                    .clicked()
                {
                    self.request_things_tab(tab);
                }
            }
        });
        ui.separator();
        match self.things_tab {
            super::ThingsTab::Things => things::ui(self, ui),
            super::ThingsTab::Events => things::ui_events(self, ui),
        }
    }

    pub(super) fn ui_states_area(&mut self, ui: &mut Ui) {
        let record_focus = self.focus_chain_enabled();
        ui.horizontal(|ui| {
            for tab in super::StatesTab::ALL {
                let response = ui.add(egui::Button::selectable(
                    self.states_tab == tab,
                    tab.label(),
                ));
                if record_focus {
                    widgets::record_focus_response(ui, &response);
                }
                if response.clicked() {
                    ui.memory_mut(|memory| memory.request_focus(response.id));
                    self.request_states_tab(tab);
                }
            }
        });
        ui.separator();
        match self.states_tab {
            super::StatesTab::Collectors if self.states.log_open => states::ui_log(self, ui),
            super::StatesTab::Collectors => states::ui_collectors(self, ui),
            super::StatesTab::Latest => states::ui_latest(self, ui),
        }
    }

    pub(super) fn ui_messages(&mut self, ui: &mut Ui) {
        messages::ui(self, ui);
    }

    pub(super) fn ui_configuration(&mut self, ui: &mut Ui) {
        configuration::ui(self, ui);
    }

    pub(super) fn ui_server(&mut self, ui: &mut Ui) {
        server::ui(self, ui);
    }

    pub(super) fn ui_console(&mut self, ui: &mut Ui) {
        console::ui(self, ui);
    }
}
