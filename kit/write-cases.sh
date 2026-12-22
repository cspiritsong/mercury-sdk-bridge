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
  "about": "Tools that take the call context. The services call is the stated limit: Mercury must report an error. TestHost answers with fakes and stock Hermes with its real services.",
  "check": {"tool '"'"'label_task'"'"'": "works with limits", "tool '"'"'uses_services'"'"'": "works with limits"},
  "proves": ["context"],
  "prepare": "prepared",
  "listed": ["label_task", "uses_services"],
  "calls": [
    {"tool": "label_task", "args": {"label": "a"}, "same": true},
    {"tool": "uses_services", "args": {}, "same": false, "mercury_error": "No profile services bound to this invocation"}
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
