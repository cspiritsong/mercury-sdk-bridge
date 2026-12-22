//! sdk-bridge test kit: Mercury's own settings methods, as a test file (also used for the first gate check).
//! It is copied into a `git archive` export of Mercury `main` as `crates/gateway/src/methods/tests/sdk_bridge_gate.rs`,
//! never into Mercury's repository. It drives Mercury's own settings methods through the
//! gateway dispatcher: `mcp.servers.add` (the settings form) and `mcp.servers.test` (the
//! settings "test" button).
//!
//! Target: the stand-in server below, or a running sdk-bridge when SDK_BRIDGE_URL is set.
//! SDK_BRIDGE_TOKEN_FILE names the token file. The token is never printed.
use super::*;
use axum::{
    Json, Router,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::post,
};

const STAND_IN_TOKEN: &str = "gate0b-dummy-token-0000";

async fn stand_in() -> String {
    let route = post(|headers: HeaderMap, Json(msg): Json<Value>| async move {
        let wanted = format!("Bearer {STAND_IN_TOKEN}");
        if headers.get("authorization").and_then(|v| v.to_str().ok()) != Some(wanted.as_str()) {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        if headers.contains_key("origin") {
            return StatusCode::FORBIDDEN.into_response();
        }
        let reply = |result: Value| Json(json!({"jsonrpc":"2.0","id":msg["id"],"result":result})).into_response();
        match msg["method"].as_str().unwrap_or_default() {
            "initialize" => reply(json!({"protocolVersion":"2025-06-18","capabilities":{"tools":{}}})),
            "tools/list" => reply(json!({"tools":[{"name":"echo","description":"Echo the text.",
                "inputSchema":{"type":"object","properties":{"text":{"type":"string"}},"required":["text"]}}]})),
            _ => StatusCode::ACCEPTED.into_response(),
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, Router::new().route("/mcp", route)).await.unwrap() });
    url
}

async fn target() -> (String, String, &'static str) {
    match std::env::var("SDK_BRIDGE_URL") {
        Ok(url) => {
            let file = std::env::var("SDK_BRIDGE_TOKEN_FILE").unwrap();
            let token = std::fs::read_to_string(file).unwrap().trim().to_owned();
            (url, token, "sdk-bridge")
        }
        Err(_) => (stand_in().await, STAND_IN_TOKEN.to_owned(), "stand-in"),
    }
}

async fn start_gateway(dir: &std::path::Path) -> RunningGateway {
    let config = Config { base_url: "http://127.0.0.1:1/v1".into(), model: "fixture".into(), api_key: String::new(), ..Default::default() };
    Gateway::start(GatewayConfig::new(dir, config)).await.unwrap()
}

#[tokio::test]
async fn sdk_bridge_gate_settings_add_and_test() {
    let dir = tempfile::tempdir().unwrap();
    let (url, token, label) = target().await;
    let gateway = start_gateway(dir.path()).await;
    let local = peer(true);
    let call = async |method: &str, params: Value| gateway.shared.dispatch(method, &params, &local).await;

    // The fields a user types into Mercury's settings: a name, the address, the token.
    let added = call("mcp.servers.add", json!({"name":"sdk","config":{"url":url},"bearer_token":token})).await.unwrap();
    assert_eq!(added["ok"], true, "{added}");
    println!("GATE gateway add target={label} ok={} url={}", added["ok"], added["server"]["url"]);
    let tested = call("mcp.servers.test", json!({"name":"sdk"})).await.unwrap();
    let names: Vec<&str> = tested["tools"].as_array().map(|t| t.iter().filter_map(|x| x["name"].as_str()).collect()).unwrap_or_default();
    println!("GATE gateway test target={label} ok={} tools={names:?}", tested["ok"]);
    assert_eq!(tested["ok"], true, "{tested}");
    assert!(!names.is_empty());

    // Deliberate break: the same address with a wrong token.
    let wrong = call("mcp.servers.add", json!({"name":"sdkwrong","config":{"url":url},"bearer_token":"wrong-token-0000"})).await.unwrap();
    assert_eq!(wrong["ok"], true, "{wrong}");
    let refused = call("mcp.servers.test", json!({"name":"sdkwrong"})).await.unwrap();
    println!("GATE gateway wrong-token target={label} ok={} error={}", refused["ok"], refused["error"]);
    assert_eq!(refused["ok"], false, "{refused}");
    gateway.shutdown().await.unwrap();
}
