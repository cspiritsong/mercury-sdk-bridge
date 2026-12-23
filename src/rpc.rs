//! The tool-server side of the protocol (MCP over Streamable HTTP, stateless, JSON replies).
//! Only `initialize`, `ping`, `tools/list` and `tools/call` are offered. Nothing else is
//! forwarded to the plugin: no hooks, no prompts, no resources.

use serde_json::{Value, json};

/// MCP versions that Mercury's client accepts, newest first.
const VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

/// Methods that the log names as they are. Any other name is logged as "another method", so a
/// client cannot write its own text (or control characters) into the log.
const KNOWN: [&str; 6] = ["initialize", "ping", "tools/list", "tools/call", "notifications/initialized", "notifications/cancelled"];

/// What answers the forwarded calls: the Python host, or a fake in tests.
pub trait Backend {
    fn request(&mut self, method: &str, params: &Value) -> Result<Value, String>;
}

pub enum Reply {
    /// HTTP 200 with this JSON-RPC message.
    Message(Value),
    /// HTTP 202, no body: a notification, or a response from the client.
    Accepted,
}

fn error(id: &Value, code: i64, message: &str) -> Reply {
    Reply::Message(json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}))
}

fn result(id: &Value, value: Value) -> Reply {
    // Built by hand so the result moves into the reply without a copy.
    let mut message = serde_json::Map::new();
    message.insert("jsonrpc".to_owned(), json!("2.0"));
    message.insert("id".to_owned(), id.clone());
    message.insert("result".to_owned(), value);
    Reply::Message(Value::Object(message))
}

fn method_of(message: &Value) -> &str {
    message.get("method").and_then(Value::as_str).unwrap_or("(none)")
}

/// The method name for the log line: a known name, or "another method". Never the arguments.
pub fn log_name(message: &Value) -> &'static str {
    match message.get("method").and_then(Value::as_str) {
        None if message.get("result").is_some() || message.get("error").is_some() => "a response",
        None => "(no method)",
        Some(name) => KNOWN.iter().find(|known| **known == name).copied().unwrap_or("another method"),
    }
}

/// What the log adds after the method name, so that a failed call does not look like a good one.
/// The HTTP status stays 200, as the protocol asks. Never the arguments or the result text.
pub fn outcome(answer: &Value) -> &'static str {
    if answer.get("error").is_some() {
        return ": failed (JSON-RPC error)";
    }
    if answer.pointer("/result/isError").and_then(Value::as_bool) == Some(true) {
        return ": the tool reported an error";
    }
    ""
}

pub fn answer(message: &Value, backend: &mut dyn Backend, allowed: &[String]) -> Reply {
    let null = Value::Null;
    if message.is_array() {
        return error(&null, -32600, "Batches are not accepted. Send one request at a time.");
    }
    if message.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return error(&null, -32600, "Not a JSON-RPC 2.0 message.");
    }
    // A response from the client (it has no method) is accepted with 202, like a notification.
    if message.get("method").is_none() && (message.get("result").is_some() || message.get("error").is_some()) {
        return Reply::Accepted;
    }
    let Some(id) = message.get("id") else { return Reply::Accepted };
    let params = message.get("params").unwrap_or(&null);
    match method_of(message) {
        "initialize" => {
            let asked = params.get("protocolVersion").and_then(Value::as_str).unwrap_or_default();
            let version = VERSIONS.iter().find(|v| **v == asked).unwrap_or(&VERSIONS[0]);
            result(id, json!({
                "protocolVersion": version,
                "capabilities": {"tools": {"listChanged": false}},
                "serverInfo": {"name": "sdk-bridge", "version": env!("CARGO_PKG_VERSION")},
            }))
        }
        "ping" => result(id, json!({})),
        "tools/list" => match backend.request("tools/list", &json!({})) {
            Ok(listed) => result(id, json!({"tools": offered(&listed, allowed)})),
            Err(why) => error(id, -32603, &why),
        },
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return error(id, -32602, "tools/call needs a tool name.");
            };
            if !allowed.iter().any(|a| a == name) {
                return error(id, -32602, &format!("Unknown tool: {name}"));
            }
            let arguments = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            if !arguments.is_object() {
                return error(id, -32602, "Tool arguments must be an object.");
            }
            match backend.request("tools/call", &json!({"name": name, "arguments": arguments})) {
                Ok(called) => result(id, called),
                Err(why) => error(id, -32603, &why),
            }
        }
        other => error(id, -32601, &format!("sdk-bridge offers only tools. Not offered: {other}")),
    }
}

/// Only prepared tools, and only the fields a tool list needs.
fn offered(listed: &Value, allowed: &[String]) -> Vec<Value> {
    let tools = listed.get("tools").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    tools
        .iter()
        .filter(|tool| tool.get("name").and_then(Value::as_str).is_some_and(|n| allowed.iter().any(|a| a == n)))
        .map(|tool| json!({"name": tool["name"], "description": tool["description"], "inputSchema": tool["inputSchema"]}))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake {
        calls: Vec<(String, Value)>,
        fail: bool,
    }

    impl Backend for Fake {
        fn request(&mut self, method: &str, params: &Value) -> Result<Value, String> {
            self.calls.push((method.to_owned(), params.clone()));
            if self.fail {
                return Err("The Python host stopped.".to_owned());
            }
            Ok(match method {
                "tools/list" => json!({"tools": [
                    {"name": "echo", "description": "d", "inputSchema": {"type": "object"}, "extra": 1},
                    {"name": "secret_tool", "description": "x", "inputSchema": {}}]}),
                _ => json!({"content": [{"type": "text", "text": "echo:x"}], "isError": false}),
            })
        }
    }

    fn fake() -> Fake {
        Fake { calls: Vec::new(), fail: false }
    }

    fn message(reply: Reply) -> Value {
        match reply {
            Reply::Message(value) => value,
            Reply::Accepted => Value::Null,
        }
    }

    fn allowed() -> Vec<String> {
        vec!["echo".to_owned()]
    }

    #[test]
    fn initialize_is_answered_here_with_tools_only() {
        let mut backend = fake();
        let hello = message(answer(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}), &mut backend, &allowed()));
        assert_eq!(hello["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(hello["result"]["capabilities"], json!({"tools": {"listChanged": false}}));
        let unknown = message(answer(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"1999"}}), &mut backend, &allowed()));
        assert_eq!(unknown["result"]["protocolVersion"], "2025-06-18");
        assert!(backend.calls.is_empty(), "initialize never reaches the plugin");
    }

    #[test]
    fn the_server_declares_only_the_tools_capability() {
        let mut backend = fake();
        let hello = message(answer(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}), &mut backend, &allowed()));
        let capabilities = hello["result"]["capabilities"].as_object().unwrap();
        let keys: Vec<&String> = capabilities.keys().collect();
        assert_eq!(keys, ["tools"], "no capability other than tools may be declared");
        assert!(hello["result"].get("experimental").is_none());
        assert!(!hello.to_string().contains("hooks"));
    }

    #[test]
    fn only_prepared_tools_are_listed_and_called() {
        let mut backend = fake();
        let listed = message(answer(&json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}), &mut backend, &allowed()));
        assert_eq!(listed["result"]["tools"], json!([{"name":"echo","description":"d","inputSchema":{"type":"object"}}]));
        let called = message(answer(&json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"echo","arguments":{"text":"x"},"task_id":"t"}}), &mut backend, &allowed()));
        assert_eq!(called["result"]["content"][0]["text"], "echo:x");
        assert_eq!(backend.calls[1].1, json!({"name":"echo","arguments":{"text":"x"}}), "only name and arguments are forwarded");
        let refused = message(answer(&json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"secret_tool"}}), &mut backend, &allowed()));
        assert_eq!(refused["error"]["code"], -32602);
        assert_eq!(backend.calls.len(), 2, "an unprepared tool never reaches the plugin");
        let bad = message(answer(&json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"echo","arguments":[1]}}), &mut backend, &allowed()));
        assert_eq!(bad["error"]["code"], -32602);
    }

    #[test]
    fn other_methods_batches_and_notifications() {
        let mut backend = fake();
        let hook = message(answer(&json!({"jsonrpc":"2.0","id":6,"method":"hermes/hook","params":{}}), &mut backend, &allowed()));
        assert_eq!(hook["error"]["code"], -32601);
        let batch = message(answer(&json!([{"jsonrpc":"2.0","id":7,"method":"ping"}]), &mut backend, &allowed()));
        assert_eq!(batch["error"]["code"], -32600);
        assert!(matches!(answer(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}), &mut backend, &allowed()), Reply::Accepted));
        assert!(backend.calls.is_empty());
    }

    #[test]
    fn a_response_from_the_client_is_accepted_and_logs_hold_only_known_names() {
        let mut backend = fake();
        let response = json!({"jsonrpc":"2.0","id":9,"result":{}});
        assert!(matches!(answer(&response, &mut backend, &allowed()), Reply::Accepted));
        let failure = json!({"jsonrpc":"2.0","id":9,"error":{"code":1,"message":"x"}});
        assert!(matches!(answer(&failure, &mut backend, &allowed()), Reply::Accepted));
        assert!(backend.calls.is_empty());
        assert_eq!(log_name(&response), "a response");
        assert_eq!(log_name(&json!({"method":"tools/call"})), "tools/call");
        assert_eq!(log_name(&json!({"method":"evil\u{1b}[2J\nFAKE LINE"})), "another method");
        assert_eq!(log_name(&json!({"id":1})), "(no method)");
    }

    #[test]
    fn the_log_names_a_failed_call_as_failed() {
        let good = json!({"jsonrpc":"2.0","id":1,"result":{"content":[],"isError":false}});
        let tool_error = json!({"jsonrpc":"2.0","id":1,"result":{"content":[],"isError":true}});
        let rpc_error = json!({"jsonrpc":"2.0","id":1,"error":{"code":-32602,"message":"Unknown tool: x"}});
        assert_eq!(outcome(&good), "");
        assert_eq!(outcome(&json!({"jsonrpc":"2.0","id":1,"result":{}})), "");
        assert_eq!(outcome(&tool_error), ": the tool reported an error");
        assert_eq!(outcome(&rpc_error), ": failed (JSON-RPC error)");
        assert!(!outcome(&rpc_error).contains("Unknown tool"), "the log never carries the message text");
    }

    #[test]
    fn a_stopped_host_is_an_error_not_an_empty_list() {
        let mut backend = Fake { calls: Vec::new(), fail: true };
        let listed = message(answer(&json!({"jsonrpc":"2.0","id":8,"method":"tools/list"}), &mut backend, &allowed()));
        assert_eq!(listed["error"]["message"], "The Python host stopped.");
    }
}
