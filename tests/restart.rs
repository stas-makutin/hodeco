use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::time::Duration;

use hodeco::app::{self, ShutdownReason};
use hodeco::config::ConfigBundle;
use hodeco_contract::config::{
    CommandsFile, Config, SchedulesFile, ServicesFile, StatesFile, TasksFile,
};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_util::sync::CancellationToken;

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn bundle(dir: &Path, port: u16) -> ConfigBundle {
    let mut config = Config {
        working_dir: dir.to_path_buf(),
        ..Config::default()
    };
    config.http_server.bind = "127.0.0.1".to_string();
    config.http_server.port = port;
    config.history.messages.dir = dir.join("messages");
    config.history.tasks.dir = dir.join("tasks");
    config.history.states.dir = dir.join("states");
    config.history.things.dir = dir.join("things");
    config.http_server.static_assets.dir = dir.join("site");
    std::fs::create_dir_all(&config.history.tasks.dir).unwrap();
    std::fs::create_dir_all(&config.history.states.dir).unwrap();
    std::fs::create_dir_all(&config.history.things.dir).unwrap();
    ConfigBundle {
        config,
        services: ServicesFile::default(),
        tasks: TasksFile::default(),
        schedules: SchedulesFile::default(),
        commands: CommandsFile::default(),
        states: StatesFile::default(),
        things: hodeco::things::ThingCatalog::default(),
    }
}

async fn try_rpc(port: u16, method: &str) -> Result<Value, String> {
    let body = json!({"i": "1", "q": method, "p": {}}).to_string();
    let request = format!(
        "POST /api/rpc HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    );
    let mut stream = TcpStream::connect(("127.0.0.1", port))
        .await
        .map_err(|error| error.to_string())?;
    stream
        .write_all(request.as_bytes())
        .await
        .map_err(|error| error.to_string())?;
    let mut response = Vec::new();
    let mut buffer = [0_u8; 4096];
    let header_end = loop {
        let read = stream
            .read(&mut buffer)
            .await
            .map_err(|error| error.to_string())?;
        if read == 0 {
            return Err("connection closed before headers".to_string());
        }
        response.extend_from_slice(&buffer[..read]);
        if let Some(position) = response.windows(4).position(|window| window == b"\r\n\r\n") {
            break position + 4;
        }
    };
    let headers = String::from_utf8_lossy(&response[..header_end]);
    let chunked = headers.lines().any(|line| {
        line.split_once(':').is_some_and(|(name, value)| {
            name.eq_ignore_ascii_case("transfer-encoding")
                && value.to_ascii_lowercase().contains("chunked")
        })
    });
    let content_length = headers
        .lines()
        .find_map(|line| {
            line.split_once(':').and_then(|(name, value)| {
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().ok())
                    .flatten()
            })
        })
        .unwrap_or(0);
    while content_length > 0 && response.len() < header_end + content_length {
        let read = stream
            .read(&mut buffer)
            .await
            .map_err(|error| error.to_string())?;
        if read == 0 {
            break;
        }
        response.extend_from_slice(&buffer[..read]);
    }
    if chunked {
        loop {
            let read = stream
                .read(&mut buffer)
                .await
                .map_err(|error| error.to_string())?;
            if read == 0 {
                break;
            }
            response.extend_from_slice(&buffer[..read]);
        }
    }
    let raw_body = &response[header_end..];
    let body = if chunked {
        decode_chunked(raw_body)?
    } else {
        raw_body[..content_length.min(raw_body.len())].to_vec()
    };
    serde_json::from_slice(&body).map_err(|error| {
        format!(
            "invalid RPC response: {error}: {}",
            String::from_utf8_lossy(&response)
        )
    })
}

fn decode_chunked(mut data: &[u8]) -> Result<Vec<u8>, String> {
    let mut body = Vec::new();
    loop {
        let line_end = data
            .windows(2)
            .position(|window| window == b"\r\n")
            .ok_or_else(|| "chunk size line is incomplete".to_string())?;
        let size_text =
            std::str::from_utf8(&data[..line_end]).map_err(|error| error.to_string())?;
        let size = usize::from_str_radix(size_text.trim(), 16)
            .map_err(|error| format!("invalid chunk size: {error}"))?;
        data = &data[line_end + 2..];
        if size == 0 {
            break;
        }
        if data.len() < size {
            return Err("chunk body is incomplete".to_string());
        }
        body.extend_from_slice(&data[..size]);
        data = &data[size..];
        if data.starts_with(b"\r\n") {
            data = &data[2..];
        }
    }
    Ok(body)
}

async fn rpc(port: u16, method: &str) -> Value {
    try_rpc(port, method).await.unwrap()
}

async fn wait_for_rpc(port: u16, method: &str) -> Value {
    let mut last_error = String::new();
    for _ in 0..100 {
        match tokio::time::timeout(Duration::from_millis(100), try_rpc(port, method)).await {
            Ok(Ok(result)) => return result,
            Ok(Err(error)) => last_error = error,
            Err(_) => last_error = "request timed out".to_string(),
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("gateway did not answer on port {port}: {last_error}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn app_restarts_in_place_with_a_new_port_and_started_at() {
    let dir = tempfile::tempdir().unwrap();
    let config_path = PathBuf::from(dir.path()).join("config.yaml");

    let first_port = free_port();
    let first_cancel = CancellationToken::new();
    let mut first = tokio::spawn(app::run(
        bundle(dir.path(), first_port),
        config_path.clone(),
        first_cancel.clone(),
    ));
    let first_info = tokio::select! {
        info = wait_for_rpc(first_port, "server.info") => info,
        result = &mut first => panic!("first run stopped early: {result:?}"),
    };
    let first_started = first_info["p"]["startedAt"].as_str().unwrap().to_string();
    rpc(first_port, "system.restart").await;
    let outcome = first.await.unwrap().unwrap();
    assert_eq!(outcome, ShutdownReason::Restart);

    let second_port = free_port();
    let second_cancel = CancellationToken::new();
    let mut second = tokio::spawn(app::run(
        bundle(dir.path(), second_port),
        config_path,
        second_cancel.clone(),
    ));
    let second_info = tokio::select! {
        info = wait_for_rpc(second_port, "server.info") => info,
        result = &mut second => panic!("second run stopped early: {result:?}"),
    };
    let second_started = second_info["p"]["startedAt"].as_str().unwrap().to_string();
    assert_ne!(first_started, second_started);
    assert_eq!(second_info["p"]["version"], env!("CARGO_PKG_VERSION"));

    second_cancel.cancel();
    let outcome = second.await.unwrap().unwrap();
    assert_eq!(outcome, ShutdownReason::Stopped);

    let third_cancel = CancellationToken::new();
    let mut third = tokio::spawn(app::run(
        bundle(dir.path(), second_port),
        PathBuf::from(dir.path()).join("config.yaml"),
        third_cancel.clone(),
    ));
    tokio::select! {
        info = wait_for_rpc(second_port, "server.info") => {
            assert_eq!(info["p"]["apiVersion"], "1.0");
        }
        result = &mut third => panic!("third run stopped early: {result:?}"),
    }
    third_cancel.cancel();
    let outcome = third.await.unwrap().unwrap();
    assert_eq!(outcome, ShutdownReason::Stopped);
}
