use crate::app::{self, ShutdownReason};
use crate::command_line::CommandLine;
use crate::config;
use crate::config::ConfigBundle;
use crate::logging::{self, ServiceLogLevel, ServiceLogger};
use crate::logging::{error, info, warn};
use std::path::{Path, PathBuf};
use tokio_util::sync::CancellationToken;

/// Result of one gateway process lifetime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceOutcome {
    Stopped,
    Failed,
}

impl ServiceOutcome {
    pub fn succeeded(self) -> bool {
        !matches!(self, Self::Failed)
    }
}

/// Runs the gateway from process startup through shutdown. A requested
/// `system.restart` loops in place: only the per-run cancellation token is
/// cancelled while the process, Tokio runtime, and signal handlers stay alive.
pub fn service_main(logger: ServiceLogger, root_cancel: CancellationToken) -> ServiceOutcome {
    let command_line = CommandLine::from_env();
    let loaded = match load_config(&command_line, logger) {
        Some(config) => config,
        None => return ServiceOutcome::Failed,
    };
    let config_path = loaded.config_path.clone();
    let default_config_missing = loaded.default_config_missing.clone();
    let mut next_bundle = Some(loaded.bundle);

    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("hodeco")
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            logger(
                ServiceLogLevel::Error,
                &format!("Failed to initialize service runtime: {error}"),
            );
            return ServiceOutcome::Failed;
        }
    };

    let mut signals_installed = false;

    loop {
        if root_cancel.is_cancelled() {
            return ServiceOutcome::Stopped;
        }
        let bundle = match next_bundle.take() {
            Some(bundle) => bundle,
            None => match reload_config(&config_path, default_config_missing.as_deref(), logger) {
                Some(bundle) => bundle,
                None => return ServiceOutcome::Failed,
            },
        };
        let config = bundle.config.clone();
        let services_count = bundle.services.services.len();

        if let Err(error) = config::prepare_working_directory(&config) {
            logger(ServiceLogLevel::Error, &format!("{error}"));
            return ServiceOutcome::Failed;
        }

        let warnings = match config::prepare_runtime_directories(&config) {
            Ok(warnings) => warnings,
            Err(error) => {
                logger(ServiceLogLevel::Error, &format!("{error}"));
                return ServiceOutcome::Failed;
            }
        };

        if let Err(error) = logging::init(&config.log, logger) {
            logger(
                ServiceLogLevel::Error,
                &format!("Failed to initialize logging: {error}"),
            );
            return ServiceOutcome::Failed;
        }

        for warning in warnings {
            warn!("{warning}");
        }
        if let Some(path) = &default_config_missing {
            info!(
                path = %path.display(),
                "configuration file not found; using defaults"
            );
        }

        info!(
            http = %format!("{}:{}", config.http_server.bind, config.http_server.port),
            services = services_count,
            "configuration loaded"
        );
        info!("service started");

        if !signals_installed {
            runtime.block_on(async {
                install_signal_handlers(root_cancel.clone());
            });
            signals_installed = true;
        }

        let run_cancel = root_cancel.child_token();
        let outcome = runtime.block_on(app::run(bundle, config_path.clone(), run_cancel));

        match outcome {
            Ok(ShutdownReason::Stopped) => {
                info!("service stopped");
                logging::shutdown();
                return ServiceOutcome::Stopped;
            }
            Ok(ShutdownReason::Restart) => {
                info!("service restarting");
                logging::shutdown();
                if root_cancel.is_cancelled() {
                    return ServiceOutcome::Stopped;
                }
            }
            Err(error) => {
                error!(error = %error, "service failed");
                logger(ServiceLogLevel::Error, &format!("Service failed: {error}"));
                logging::shutdown();
                return ServiceOutcome::Failed;
            }
        }
    }
}

/// Installs console and SIGTERM handling on the service runtime. This keeps
/// signal delivery on Tokio instead of dedicating another OS thread to it.
fn install_signal_handlers(cancel: CancellationToken) {
    tokio::spawn(async move {
        #[cfg(unix)]
        {
            let mut terminate =
                match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
                    Ok(signal) => signal,
                    Err(error) => {
                        warn!(error = %error, "failed to install SIGTERM handler");
                        return;
                    }
                };

            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = terminate.recv() => {}
            }
        }
        #[cfg(not(unix))]
        {
            if let Err(error) = tokio::signal::ctrl_c().await {
                warn!(error = %error, "failed to install Ctrl+C handler");
                return;
            }
        }

        info!("shutdown signal received");
        cancel.cancel();
    });
}

struct LoadedConfig {
    bundle: ConfigBundle,
    config_path: PathBuf,
    default_config_missing: Option<PathBuf>,
}

fn load_config(command_line: &CommandLine, logger: ServiceLogger) -> Option<LoadedConfig> {
    match command_line.options.config_file.as_deref() {
        Some(path) => {
            let path = match config::absolute_path(Path::new(path)) {
                Ok(path) => path,
                Err(error) => {
                    logger(
                        ServiceLogLevel::Error,
                        &format!("Failed to resolve configuration path '{}': {error}", path),
                    );
                    return None;
                }
            };
            match config::load_bundle(&path) {
                Ok(bundle) => Some(LoadedConfig {
                    bundle,
                    config_path: path,
                    default_config_missing: None,
                }),
                Err(error) => {
                    logger(ServiceLogLevel::Error, &format!("{error}"));
                    None
                }
            }
        }
        None => {
            let path = config::default_path();
            let path = match config::absolute_path(&path) {
                Ok(path) => path,
                Err(error) => {
                    logger(
                        ServiceLogLevel::Error,
                        &format!(
                            "Failed to resolve configuration path '{}': {error}",
                            path.display()
                        ),
                    );
                    return None;
                }
            };
            if path.exists() {
                match config::load_bundle(&path) {
                    Ok(bundle) => Some(LoadedConfig {
                        bundle,
                        config_path: path,
                        default_config_missing: None,
                    }),
                    Err(error) => {
                        logger(ServiceLogLevel::Error, &format!("{error}"));
                        None
                    }
                }
            } else {
                Some(LoadedConfig {
                    bundle: default_bundle(logger)?,
                    config_path: path.clone(),
                    default_config_missing: Some(path),
                })
            }
        }
    }
}

fn reload_config(
    config_path: &Path,
    default_config_missing: Option<&Path>,
    logger: ServiceLogger,
) -> Option<ConfigBundle> {
    if default_config_missing.is_some_and(|path| path == config_path) && !config_path.exists() {
        return default_bundle(logger);
    }
    match config::load_bundle(config_path) {
        Ok(bundle) => Some(bundle),
        Err(error) => {
            logger(ServiceLogLevel::Error, &format!("{error}"));
            None
        }
    }
}

fn default_bundle(logger: ServiceLogger) -> Option<ConfigBundle> {
    let config = hodeco_contract::config::Config::default();
    if let Err(error) = config::validate(&config) {
        logger(ServiceLogLevel::Error, &format!("{error}"));
        return None;
    }
    Some(ConfigBundle {
        config,
        services: hodeco_contract::config::ServicesFile::default(),
        tasks: hodeco_contract::config::TasksFile::default(),
        schedules: hodeco_contract::config::SchedulesFile::default(),
        commands: hodeco_contract::config::CommandsFile::default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn logger(_level: ServiceLogLevel, _message: &str) {}

    #[test]
    fn reloads_changed_config_and_rejects_invalid_config() {
        let dir =
            std::env::temp_dir().join(format!("hodeco-service-reload-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.yaml");
        std::fs::write(&path, "{}").unwrap();
        let bundle = reload_config(&path, None, logger).expect("valid config");
        assert_eq!(bundle.config.http_server.port, 8180);

        std::fs::write(&path, "httpServer:\n  port: 0\n").unwrap();
        assert!(reload_config(&path, None, logger).is_none());

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn default_bundle_is_valid() {
        let bundle = default_bundle(logger).expect("defaults validate");
        assert_eq!(bundle.tasks.tasks.len(), 0);
        assert_eq!(bundle.services.services.len(), 0);
    }
}
