//! sdk-bridge test kit: Mercury's own client, as a test file. It is copied into a `git archive`
//! export of Mercury `main` as `crates/engine/src/sdk_bridge_gate.rs`, never into Mercury's
//! repository. It uses Mercury's own code: `connector::add_server` (the function that the
//! gateway's `mcp.servers.add` calls), `connector::save` (the Desktop "MCP server" card),
//! `connector::connect_all` / `connect` (what a turn uses) and `Mcp::call`.
//!
//! Target: the stand-in server below, or a running sdk-bridge when SDK_BRIDGE_URL is set.
//! SDK_BRIDGE_TOKEN_FILE names the token file. The token is never printed.
//! SDK_BRIDGE_CALLS is a JSON list of {"tool": name, "args": {...}}.
use super::*;
use std::path::PathBuf;

const STAND_IN_TOKEN: &str = "gate0b-dummy-token-0000";

/// A stand-in tool server: one tool, bearer token required, browser origin refused.
async fn stand_in() -> String {
    use axum::{
        Json, Router,
        http::{HeaderMap, StatusCode},
        response::IntoResponse,
        routing::post,
    };
    let route = post(|headers: HeaderMap, Json(msg): Json<serde_json::Value>| async move {
        let wanted = format!("Bearer {STAND_IN_TOKEN}");
        if headers.get("authorization").and_then(|v| v.to_str().ok()) != Some(wanted.as_str()) {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        if headers.contains_key("origin") {
            return StatusCode::FORBIDDEN.into_response();
        }
        let reply = |result: serde_json::Value| {
            Json(serde_json::json!({"jsonrpc":"2.0","id":msg["id"],"result":result})).into_response()
        };
        match msg["method"].as_str().unwrap_or_default() {
            "initialize" => reply(serde_json::json!({"protocolVersion":"2025-06-18","capabilities":{"tools":{}}})),
            "tools/list" => reply(serde_json::json!({"tools":[{"name":"echo","description":"Echo the text.",
                "inputSchema":{"type":"object","properties":{"text":{"type":"string"}},"required":["text"]}}]})),
            "tools/call" => {
                let text = msg["params"]["arguments"]["text"].as_str().unwrap_or_default().to_owned();
                reply(serde_json::json!({"content":[{"type":"text","text":format!("echo:{text}")}],"isError":false}))
            }
            _ => StatusCode::ACCEPTED.into_response(),
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, Router::new().route("/mcp", route)).await.unwrap() });
    url
}

/// (url, token, label)
async fn target() -> (String, String, &'static str) {
    match std::env::var("SDK_BRIDGE_URL") {
        Ok(url) => {
            let file = PathBuf::from(std::env::var("SDK_BRIDGE_TOKEN_FILE").unwrap());
            let token = std::fs::read_to_string(file).unwrap().trim().to_owned();
            (url, token, "sdk-bridge")
        }
        Err(_) => (stand_in().await, STAND_IN_TOKEN.to_owned(), "stand-in"),
    }
}

fn calls() -> Vec<(String, serde_json::Value)> {
    let raw = std::env::var("SDK_BRIDGE_CALLS").unwrap_or_else(|_| r#"[{"tool":"echo","args":{"text":"x"}}]"#.into());
    let list: Vec<serde_json::Value> = serde_json::from_str(&raw).unwrap();
    list.into_iter().map(|c| (c["tool"].as_str().unwrap().to_owned(), c["args"].clone())).collect()
}

fn names(server: &Mcp) -> Vec<String> {
    server.specs().iter().filter_map(|s| s["function"]["name"].as_str().map(str::to_owned)).collect()
}

async fn run_calls(server: &mut Mcp, prefix: &str, label: &str) {
    for (index, (tool, args)) in calls().into_iter().enumerate() {
        let wanted = format!("{prefix}__{tool}");
        match server.call(&wanted, &args).await {
            Ok(result) => println!("GATE {label} call {index} {}", serde_json::to_string(&result).unwrap()),
            Err(error) => println!("GATE {label} call {index} ERROR {error:#}"),
        }
    }
}

#[tokio::test]
async fn sdk_bridge_gate_engine_lists_and_calls() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let (url, token, label) = target().await;
    add_server(root, "sdk", &url, BTreeMap::new(), Some(&token), true).unwrap();
    let (mut connected, failed) = connect_all(root).await.unwrap();
    assert!(!failed, "Mercury could not connect to the {label}");
    assert_eq!(connected.len(), 1);
    println!("GATE engine target={label} list {}", serde_json::to_string(&names(&connected[0])).unwrap());
    run_calls(&mut connected[0], "sdk", "engine").await;
    for server in &mut connected {
        server.close().await;
    }
}

#[tokio::test]
async fn sdk_bridge_gate_engine_desktop_card_route() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let (url, token, label) = target().await;
    // The Desktop "MCP server" card saves the URL and the bearer token with `connector::save`.
    save(root, &url, &token, false).unwrap();
    let mut server = connect(root).await.unwrap().expect("a saved server connects");
    println!("GATE desktop target={label} list {}", serde_json::to_string(&names(&server)).unwrap());
    run_calls(&mut server, "mcp", "desktop").await;
    server.close().await;
}

#[tokio::test]
async fn sdk_bridge_gate_engine_refuses_a_wrong_token() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let (url, _token, label) = target().await;
    add_server(root, "sdk", &url, BTreeMap::new(), Some("wrong-token-0000"), true).unwrap();
    let (connected, failed) = connect_all(root).await.unwrap();
    println!("GATE engine wrong-token target={label} failed={failed} connected={}", connected.len());
    assert!(failed, "a wrong token must not connect");
    assert!(connected.is_empty());
}
