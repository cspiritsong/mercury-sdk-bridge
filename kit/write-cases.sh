#!/usr/bin/env bash
# Write plugin.yaml and case.json for each kit case. Run once on the project host; the files are
# committed. Re-running overwrites them with the same text.
set -euo pipefail
K=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/cases
for c in "$K"/*/; do
  n=$(basename "$c")
  printf 'name: kit-%s\nversion: 1.0.0\ndescription: sdk-bridge test kit case (dummy data)\n' "$n" > "$c/plugin/plugin.yaml"
done
w() { printf '%s\n' "$2" > "$K/$1/case.json"; }
w tool-plain '{
  "about": "A plain tool. The bad-arguments call is refused by the SDK on Mercury and TestHost. Stock Hermes refuses it earlier, in its tool registry, with its own words (an undeclared argument name in a closed schema): a stated difference.",
  "check": {"tool '"'"'echo'"'"'": "works"},
  "proves": ["plain"],
  "prepare": "prepared",
  "listed": ["echo"],
  "calls": [
    {"tool": "echo", "args": {"text": "x"}, "same": true},
    {"tool": "echo", "args": {"text": "non-ASCII é ✓"}, "same": true},
    {"tool": "echo", "args": {"wrong": 1}, "same": true, "stock": "differs", "stock_has": "wrong: not a parameter of echo. The tool was NOT invoked."}
  ]
}'
w tool-structured '{
  "about": "Structured results, a float, and a ToolError with details.",
  "check": {"tool '"'"'add'"'"'": "works", "tool '"'"'divide'"'"'": "works"},
  "prepare": "prepared",
  "logs_tool_error": true,
  "listed": ["add", "divide"],
  "calls": [
    {"tool": "add", "args": {"a": 2, "b": 3}, "same": true},
    {"tool": "add", "args": {"a": 2.0, "b": 4}, "same": true},
    {"tool": "divide", "args": {"a": 6, "b": 3}, "same": true},
    {"tool": "divide", "args": {"a": 1, "b": 0}, "same": true}
  ]
}'
w tool-async '{
  "about": "An async tool. The merged SDK itself refuses it at import (tools must be synchronous), so check names the problem and prepare refuses.",
  "check": {},
  "prepare": "refused",
  "listed": [],
  "calls": []
}'
w tool-context '{
  "about": "Tools that take the call context. label_task reads only what Mercury can give. uses_services reads call.services: check finds that in its code and refuses it, so prepare leaves it out (--tools-only). The controls offer both (TestHost with fakes, stock Hermes with its real services).",
  "check": {"tool '"'"'label_task'"'"'": "works with limits", "tool '"'"'uses_services'"'"'": "refused"},
  "proves": ["context"],
  "prepare": "tools-only",
  "listed": ["label_task"],
  "testhost_listed": ["label_task", "uses_services"],
  "calls": [
    {"tool": "label_task", "args": {"label": "a"}, "same": true}
  ]
}'
w tool-data-dir '{
  "about": "The data_dir pattern of the SDK guide. save_note reads call.services.data_dir, and save_via_helper reaches it through a function of the plugin: check finds both in the code and refuses them. hidden_data_dir builds the attribute name, so check cannot see it: it is served, and the call is the stated limit (Mercury reports an error, never a fake answer). echo_plain needs nothing.",
  "check": {"tool '"'"'save_note'"'"'": "refused", "tool '"'"'save_via_helper'"'"'": "refused", "tool '"'"'hidden_data_dir'"'"'": "works with limits", "tool '"'"'echo_plain'"'"'": "works"},
  "reasons": {"tool '"'"'save_note'"'"'": "No profile services bound to this invocation", "tool '"'"'save_via_helper'"'"'": "No profile services bound to this invocation"},
  "prepare": "tools-only",
  "listed": ["echo_plain", "hidden_data_dir"],
  "testhost_listed": ["echo_plain", "hidden_data_dir", "save_note", "save_via_helper"],
  "calls": [
    {"tool": "echo_plain", "args": {"text": "abc"}, "same": true},
    {"tool": "hidden_data_dir", "args": {}, "same": false, "mercury_error": "No profile services bound to this invocation"}
  ]
}'
w tool-session-names '{
  "about": "The words services and session used for other things. db_session, requests_session and helper_other_value read session on other objects (db.session, requests.session(), a helper parameter that is not the call context) and a global named services: check must not refuse them. reads_session (call.session), session_via_helper (the call context passed by keyword to a helper that reads .session on it) and services_by_getattr (getattr with a fixed name) are refused with the right error. hidden_session builds the name: it is served, and its call gives Mercury'"'"'s session error. The method tools (bound method, classmethod, staticmethod, decorated method, wrapped bound method) take the call context after self or cls: the *_own_session ones read session on their own object and must not be refused, the *_reads_* ones read it on the call context and are refused.",
  "check": {"tool '"'"'db_session'"'"'": "works with limits", "tool '"'"'requests_session'"'"'": "works with limits", "tool '"'"'helper_other_value'"'"'": "works with limits", "tool '"'"'reads_session'"'"'": "refused", "tool '"'"'session_via_helper'"'"'": "refused", "tool '"'"'session_via_star'"'"'": "refused", "tool '"'"'services_by_getattr'"'"'": "refused", "tool '"'"'hidden_session'"'"'": "works with limits", "tool '"'"'method_own_session'"'"'": "works with limits", "tool '"'"'method_reads_session'"'"'": "refused", "tool '"'"'method_reads_services'"'"'": "refused", "tool '"'"'class_own_session'"'"'": "works with limits", "tool '"'"'class_reads_session'"'"'": "refused", "tool '"'"'static_reads_session'"'"'": "refused", "tool '"'"'traced_own_session'"'"'": "works with limits", "tool '"'"'traced_reads_services'"'"'": "refused", "tool '"'"'wrapped_own_session'"'"'": "works with limits", "tool '"'"'wrapped_reads_session'"'"'": "refused"},
  "reasons": {"tool '"'"'reads_session'"'"'": "No session bound to this invocation", "tool '"'"'session_via_helper'"'"'": "No session bound to this invocation", "tool '"'"'session_via_star'"'"'": "No session bound to this invocation", "tool '"'"'services_by_getattr'"'"'": "No profile services bound to this invocation", "tool '"'"'method_reads_session'"'"'": "No session bound to this invocation", "tool '"'"'method_reads_services'"'"'": "No profile services bound to this invocation", "tool '"'"'class_reads_session'"'"'": "No session bound to this invocation", "tool '"'"'static_reads_session'"'"'": "No session bound to this invocation", "tool '"'"'traced_reads_services'"'"'": "No profile services bound to this invocation", "tool '"'"'wrapped_reads_session'"'"'": "No session bound to this invocation"},
  "prepare": "tools-only",
  "listed": ["class_own_session", "db_session", "helper_other_value", "hidden_session", "method_own_session", "requests_session", "traced_own_session", "wrapped_own_session"],
  "testhost_listed": ["class_own_session", "class_reads_session", "db_session", "helper_other_value", "hidden_session", "method_own_session", "method_reads_services", "method_reads_session", "reads_session", "requests_session", "services_by_getattr", "session_via_helper", "session_via_star", "static_reads_session", "traced_own_session", "traced_reads_services", "wrapped_own_session", "wrapped_reads_session"],
  "calls": [
    {"tool": "db_session", "args": {}, "same": true},
    {"tool": "requests_session", "args": {}, "same": true},
    {"tool": "helper_other_value", "args": {}, "same": true},
    {"tool": "hidden_session", "args": {}, "same": false, "mercury_error": "No session bound to this invocation"},
    {"tool": "method_own_session", "args": {}, "same": true},
    {"tool": "class_own_session", "args": {}, "same": true},
    {"tool": "traced_own_session", "args": {}, "same": true},
    {"tool": "wrapped_own_session", "args": {}, "same": true}
  ]
}'
w tool-available '{
  "about": "Zero-argument availability checks: one tool is offered, one is not.",
  "check": {"tool '"'"'ready'"'"'": "works", "tool '"'"'never'"'"'": "works"},
  "proves": ["zero_check"],
  "prepare": "prepared",
  "listed": ["ready"],
  "calls": [
    {"tool": "ready", "args": {"name": "Ada"}, "same": true}
  ]
}'
w tool-services-check '{
  "about": "An availability check that needs Hermes services is refused. The plain tool is prepared with --tools-only.",
  "check": {"tool '"'"'needs_services'"'"'": "refused", "tool '"'"'plain_neighbour'"'"'": "works"},
  "prepare": "tools-only",
  "listed": ["plain_neighbour"],
  "testhost_listed": ["needs_services", "plain_neighbour"],
  "calls": [
    {"tool": "plain_neighbour", "args": {"text": "abc"}, "same": true}
  ]
}'
w tool-env '{
  "about": "A tool that names an environment variable. The kit sets KIT_DEMO_VALUE for serve and for the controls, and the user names it with serve --pass-env.",
  "check": {"tool '"'"'read_demo'"'"'": "works with limits"},
  "proves": ["requires_env"],
  "prepare": "prepared",
  "env": {"KIT_DEMO_VALUE": "dummy-value-42"},
  "pass_env": ["KIT_DEMO_VALUE"],
  "listed": ["read_demo"],
  "calls": [
    {"tool": "read_demo", "args": {}, "same": true}
  ]
}'
w tool-env-unnamed '{
  "about": "Variables that the user did not name. serve runs with KIT_DEMO_VALUE (named by the tool) and KIT_UNDECLARED_SECRET (named by nothing) set, and no --pass-env. Neither value may reach the plugin: Mercury hides read_demo (its variable is not set in the host), and read_other sees nothing. The controls run without the variables.",
  "check": {"tool '"'"'read_demo'"'"'": "works with limits", "tool '"'"'read_other'"'"'": "works"},
  "prepare": "prepared",
  "serve_env": {"KIT_DEMO_VALUE": "dummy-value-42", "KIT_UNDECLARED_SECRET": "dummy-secret-7"},
  "absent": ["dummy-value-42", "dummy-secret-7"],
  "raw_calls": ["read_demo", "read_other"],
  "not_passed": ["KIT_DEMO_VALUE"],
  "listed": ["read_other"],
  "testhost_listed": ["read_demo", "read_other"],
  "stock_listed": ["read_demo", "read_other"],
  "calls": [
    {"tool": "read_other", "args": {}, "same": true}
  ]
}'
w tool-process '{
  "about": "A tool that starts a child process, and a busy tool. When serve stops (also during a busy call), every process of the plugin must stop.",
  "check": {"tool '"'"'spawn_child'"'"'": "works", "tool '"'"'busy'"'"'": "works"},
  "prepare": "prepared",
  "listed": ["busy", "spawn_child"],
  "calls": [
    {"tool": "spawn_child", "args": {}, "same": true}
  ]
}'
w mixed '{
  "about": "One tool beside a hook, a slash command, a prompt section, middleware and setup.",
  "check": {
    "tool '"'"'shout'"'"'": "works",
    "event hook '"'"'pre_tool_call'"'"'": "needs Mercury",
    "middleware '"'"'llm_request'"'"'": "needs Mercury",
    "setup function '"'"'setup'"'"'": "refused",
    "slash command '"'"'hello'"'"'": "needs Mercury",
    "system prompt section '"'"'kit-note'"'"'": "needs Mercury"
  },
  "prepare": "tools-only",
  "listed": ["shout"],
  "calls": [
    {"tool": "shout", "args": {"text": "quiet"}, "same": true}
  ]
}'
w docs-reply-note '{
  "about": "The reply-note example from the Nous SDK guide, unchanged. The tool is served; the output hook that makes the note appear is not, so the plugin does not do its job on Mercury.",
  "check": {"tool '"'"'attach_note'"'"'": "works with limits", "event hook '"'"'transform_llm_output'"'"'": "needs Mercury"},
  "prepare": "tools-only",
  "listed": ["attach_note"],
  "calls": [
    {"tool": "attach_note", "args": {"text": "draft"}, "same": true}
  ]
}'
w register-legacy '{
  "about": "An old-style register(ctx) plugin: each registrar is judged by what Mercury registered.",
  "check": {"registrar '"'"'register_tool'"'"'": "not proven", "registrar '"'"'register_cli_command'"'"'": "needs Mercury"},
  "check_by_host": {"pr": {"registrar '"'"'register_tool'"'"'": "refused", "registrar '"'"'register_cli_command'"'"'": "refused"}},
  "prepare": "refused",
  "listed": [],
  "calls": []
}'
w not-a-plugin '{
  "about": "A module that is not a plugin: check says so, prepare refuses.",
  "check": {},
  "prepare": "refused",
  "listed": [],
  "calls": []
}'
echo "cases written: $(ls "$K" | wc -l)"
