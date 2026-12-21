pub mod loader;
pub mod store;
pub mod validate;

use hodeco_contract::config::{
    CommandsFile, Config, SchedulesFile, ServicesFile, StatesFile, TasksFile,
};

/// The effective startup configuration: the core file plus the catalogs.
#[derive(Debug, Clone, PartialEq)]
pub struct ConfigBundle {
    pub config: Config,
    pub services: ServicesFile,
    pub tasks: TasksFile,
    pub schedules: SchedulesFile,
    pub commands: CommandsFile,
    pub states: StatesFile,
    pub things: crate::things::ThingCatalog,
}

pub use loader::{
    CatalogPaths, ConfigError, absolute_path, catalog_path, default_path, executable_directory,
    load, load_bundle, load_default_bundle, parse_str, prepare_runtime_directories,
    prepare_working_directory, read_yaml, save, save_yaml,
};
pub use store::{ConfigStore, ServicesStore};
pub use validate::{
    validate, validate_bundle, validate_catalog_id, validate_command, validate_schedule,
    validate_state, validate_task,
};
