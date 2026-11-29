//! Native command-line and browser-query startup configuration.

use crate::client::endpoint::{self, DEFAULT_NATIVE_ENDPOINT};
use url::Url;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Startup {
    pub endpoint: String,
    pub demo: bool,
}

impl Startup {
    pub fn native(endpoint: impl Into<String>, demo: bool) -> Result<Self, String> {
        let endpoint = endpoint::normalize(&endpoint.into())
            .map_err(|error| format!("invalid gateway endpoint: {error}"))?;
        Ok(Self { endpoint, demo })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartupAction {
    Run(Startup),
    Help,
}

pub fn help_text() -> String {
    format!(
        "\
hodeco-ui - admin and diagnostics frontend for the hodeco gateway

USAGE:
    hodeco-ui [OPTIONS]

OPTIONS:
    --gateway-url <URL>    Gateway base URL or WebSocket URL
                           (default: {DEFAULT_NATIVE_ENDPOINT})
    --demo                 Run with bundled fixture data; no network connection
    -h, --help             Print this help

Web:
    ?gateway_url=<URL>     Override the gateway endpoint
    ?demo=1                Run with bundled fixture data
"
    )
}

pub fn from_native_args<I, S>(args: I) -> Result<StartupAction, String>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut endpoint = DEFAULT_NATIVE_ENDPOINT.to_string();
    let mut demo = false;
    let mut args = args.into_iter().map(Into::into).peekable();

    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--gateway-url" | "--server" => {
                endpoint = args
                    .next()
                    .ok_or_else(|| "--gateway-url expects a URL".to_string())?;
            }
            "--demo" => demo = true,
            "-h" | "--help" => return Ok(StartupAction::Help),
            other if other.starts_with("--gateway-url=") => {
                endpoint = other["--gateway-url=".len()..].to_string();
            }
            other if other.starts_with("--server=") => {
                endpoint = other["--server=".len()..].to_string();
            }
            other => return Err(format!("unknown argument '{other}' (try --help)")),
        }
    }

    Startup::native(endpoint, demo).map(StartupAction::Run)
}

/// Parses startup data from a browser location. Split out from the DOM access so
/// it can be unit-tested on every platform.
pub fn from_web_location(href: &str) -> Result<Startup, String> {
    let location = Url::parse(href).map_err(|error| format!("invalid page URL: {error}"))?;
    let host = location
        .host_str()
        .ok_or_else(|| "page URL has no host".to_string())?;
    let host = match location.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    };
    let mut endpoint = endpoint::web_default(location.scheme(), &host, location.path())
        .map_err(|error| format!("cannot derive a WebSocket endpoint: {error}"))?;
    let mut gateway_override = None;
    let mut legacy_override = None;
    let mut demo = false;

    for (key, value) in location.query_pairs() {
        match key.as_ref() {
            "gateway_url" if !value.trim().is_empty() => {
                gateway_override = Some(value.into_owned());
            }
            "server" if !value.trim().is_empty() => {
                legacy_override = Some(value.into_owned());
            }
            "demo" => {
                demo = value.is_empty()
                    || matches!(
                        value.to_ascii_lowercase().as_str(),
                        "1" | "true" | "yes" | "on"
                    );
            }
            _ => {}
        }
    }

    if let Some(value) = gateway_override.or(legacy_override) {
        endpoint = endpoint::web_override(&location, &value)
            .map_err(|error| format!("invalid ?gateway_url= endpoint: {error}"))?;
    }

    Ok(Startup { endpoint, demo })
}

#[cfg(target_arch = "wasm32")]
pub fn from_web() -> Result<Startup, String> {
    let location = web_sys::window()
        .and_then(|window| window.location().href().ok())
        .ok_or_else(|| "cannot read window.location".to_string())?;
    from_web_location(&location)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_native_defaults_and_overrides() {
        let action = from_native_args(Vec::<String>::new()).unwrap();
        assert_eq!(
            action,
            StartupAction::Run(Startup {
                endpoint: DEFAULT_NATIVE_ENDPOINT.to_string(),
                demo: false,
            })
        );

        let action =
            from_native_args(["--gateway-url", "http://127.0.0.1:9000", "--demo"]).unwrap();
        assert_eq!(
            action,
            StartupAction::Run(Startup {
                endpoint: "ws://127.0.0.1:9000/api/ws".to_string(),
                demo: true,
            })
        );

        let action = from_native_args(["--gateway-url=wss://example.com/api/ws"]).unwrap();
        assert_eq!(
            action,
            StartupAction::Run(Startup {
                endpoint: "wss://example.com/api/ws".to_string(),
                demo: false,
            })
        );
    }

    #[test]
    fn accepts_legacy_server_flag() {
        let action = from_native_args(["--server", "http://127.0.0.1:9000"]).unwrap();
        assert_eq!(
            action,
            StartupAction::Run(Startup {
                endpoint: "ws://127.0.0.1:9000/api/ws".to_string(),
                demo: false,
            })
        );

        let action = from_native_args(["--server=wss://example.com/api/ws"]).unwrap();
        assert_eq!(
            action,
            StartupAction::Run(Startup {
                endpoint: "wss://example.com/api/ws".to_string(),
                demo: false,
            })
        );
    }

    #[test]
    fn rejects_unknown_native_arguments() {
        assert!(from_native_args(["--wat"]).is_err());
        assert!(from_native_args(["--gateway-url"]).is_err());
        assert!(from_native_args(["--server"]).is_err());
        assert_eq!(from_native_args(["--help"]).unwrap(), StartupAction::Help);
    }

    #[test]
    fn parses_web_default_and_query_overrides() {
        let startup = from_web_location("http://127.0.0.1:8080/index.html").unwrap();
        assert_eq!(startup.endpoint, "ws://127.0.0.1:8080/api/ws");
        assert!(!startup.demo);

        let startup =
            from_web_location("https://gateway.example/ui/?gateway_url=192.168.1.5:8180&demo=1")
                .unwrap();
        assert_eq!(startup.endpoint, "ws://192.168.1.5:8180/api/ws");
        assert!(startup.demo);

        let startup =
            from_web_location("http://gateway.example/?gateway_url=%2Fprefix%2F&demo=true")
                .unwrap();
        assert_eq!(startup.endpoint, "ws://gateway.example/prefix/api/ws");
        assert!(startup.demo);
    }

    #[test]
    fn web_defaults_follow_the_page_directory() {
        for (page, endpoint) in [
            ("http://host/", "ws://host/api/ws"),
            ("http://host/index.html", "ws://host/api/ws"),
            ("http://host/hodeco/", "ws://host/hodeco/api/ws"),
            ("http://host/hodeco/index.html", "ws://host/hodeco/api/ws"),
            ("https://host/hodeco/", "wss://host/hodeco/api/ws"),
            ("http://host/hodeco/tasks", "ws://host/hodeco/api/ws"),
        ] {
            let startup = from_web_location(page).unwrap();
            assert_eq!(startup.endpoint, endpoint, "{page}");
        }
    }

    #[test]
    fn query_override_replaces_the_page_directory() {
        let startup = from_web_location("http://host/hodeco/?gateway_url=%2Fother%2F").unwrap();
        assert_eq!(startup.endpoint, "ws://host/other/api/ws");
    }

    #[test]
    fn accepts_legacy_server_query_key() {
        let startup = from_web_location("https://gateway.example/?server=%2Fprefix%2F").unwrap();
        assert_eq!(startup.endpoint, "wss://gateway.example/prefix/api/ws");
    }

    #[test]
    fn canonical_gateway_url_wins_over_legacy_alias() {
        let startup = from_web_location(
            "https://gateway.example/?server=%2Flegacy%2F&gateway_url=%2Fcanonical%2F",
        )
        .unwrap();
        assert_eq!(startup.endpoint, "wss://gateway.example/canonical/api/ws");
    }
}
