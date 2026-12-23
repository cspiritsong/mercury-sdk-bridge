# sdk-bridge test kit

A set of small plugins with dummy data, and a runner that proves each verdict that `sdk-bridge`
gives. It is kept apart from the program so that it can also test another route later, for
example an SDK port inside Mercury itself.

## What one run proves

For each case in `cases/`:

1. `sdk-bridge check` gives exactly the verdicts in `case.json`.
2. `sdk-bridge prepare` succeeds, or refuses, as `case.json` says. With `"tools-only"`, it must
   refuse first and then prepare with `--tools-only` and list what it left out.
3. `sdk-bridge serve` starts. Mercury's own client lists the tools and calls them, through two
   settings routes: a named server (`connector::add_server`, which the gateway's
   `mcp.servers.add` uses) and the Desktop "MCP server" card (`connector::save`).
4. The SDK `TestHost` (the SDK's own test host) runs the same calls. A call marked `"same": true`
   must give the same text on both. A call marked `"same": false` is a stated limit: Mercury must
   report the error in `mercury_error`, never a fake answer.
5. **Stock Hermes** (`stockhost.py`, with `--stock <Hermes checkout>`) runs the same, unchanged
   plugin the way a user installs it: the folder in `$HERMES_HOME/plugins/<name>/`, the name in
   `plugins: enabled:`, then Hermes' own `discover_plugins()`, its tool registry
   (`get_definitions` for the offered tools) and `registry.dispatch` for each call. This is the
   standard. Each Mercury result must equal stock Hermes' text, except a call marked
   `"stock": "differs"` (a stated difference, checked by its words) and a `"same": false` call
   (stock Hermes answers, Mercury reports the error). A case that sdk-bridge does not serve is
   checked too: stock Hermes also refuses `tool-async` and `not-a-plugin`, and loads the
   `register(ctx)` plugin.
6. The Python host runs while `serve` runs and stops when `serve` stops. The original plugin
   folder is unchanged (every file), and the prepared copy holds the same files.

Case-specific checks:

- `tool-env`: the user passes `KIT_DEMO_VALUE` with `serve --pass-env`, and the last line of
  `prepare` names that option. A second `serve` with `--pass-env KIT_DEMO_VALUE` and the
  variable not set must say "not set", and must not call it "not passed" or print a command
  that adds the option again.
- `tool-env-unnamed`: `serve` runs with two variables set and no `--pass-env`. Neither value may
  reach the plugin (one is named by the tool, one by nothing), and `serve` must show, before the
  plugin starts, that the named one is not passed, and print the `serve` command with
  `--pass-env KIT_DEMO_VALUE`.
- `tool-data-dir`: two tools read `call.services.data_dir` (one through a function of the
  plugin): `check` must refuse both and name the error "No profile services bound to this
  invocation". A third builds the attribute name, so `check` cannot see it: it is served, and
  its call must give Mercury's error, never a fake answer.
- `tool-session-names`: three tools take the call context but use the words for other things
  (`db.session`, `requests.session()` on a local stand-in object, a global named `services`,
  `.session` on a helper parameter that does not get the call context): `check` must not refuse
  them, and their calls must match TestHost and stock Hermes. `call.session`, the call context
  passed by keyword to a helper that reads `.session`, the call context passed to a helper that
  takes `*args` and reads `args[0].session`, and `getattr(call, "services")` must be
  refused with the right error ("No session bound to this invocation" or "No profile services
  bound to this invocation"). A built name (`getattr(call, "sess" + "ion")`) is served, and its
  call must give Mercury's session error. The same case holds method tools, where `self` or `cls`
  comes before the call context: a bound method, a classmethod, a staticmethod, a decorated
  method and a wrapped bound method. `self.session` or `cls.session` must not be refused.
  `call.session` and `call.services` in them must be refused.
- `tool-structured`: the `serve` log must name the call that returns a `ToolError` as an error.
- `tool-process`: a tool starts a child process, and a busy tool sleeps. `serve` is stopped
  during a busy call; the host and every child process must stop within 8 seconds.
- `register-legacy`: `check` and `prepare` must not claim that Mercury installs such plugins.

In every case that `serve` starts, the tool count that `serve` prints must equal the number of
tools that Mercury lists.

Deliberate breaks, each of which must fail: a wrong token, no token, a browser `Origin` header,
a foreign `Host` header, a body over 1 MiB, a `GET`, a non-tool method, a wrong token through
Mercury's client and through Mercury's settings probe, the bridge switched off, a file changed
after `prepare`, a changed file whose record in `sdk-bridge.json` was edited to match (without
the seal key), a token file that others can read, `prepare` without `pydantic`, a silent
half-sent request (a good request must still be answered at once), a client that sends one byte
at a time (cut off by the deadline), a wrong token with a large announced body (refused before
the body), more than 32 open connections (503, then normal service), a prepared folder that
other users can open (755), a folder under `packages/` or a file under `plugin/` that the group
can write, and a prepared folder named through a symbolic link.

Other checks: a JSON-RPC response from the client gets 202; `serve` does not print the token;
`serve --new-token` makes the old token fail; `prepare` leaves nothing under `plugin/` or
`packages/` that the group or others can write; during a busy tool call, 40 pings in a row are
all answered; with `--wheels`, Mercury's install command gets
`--no-index`, and without it, `--require-hashes` with the pinned file (a stand-in host,
`fake-host.sh`, records the arguments); the pinned hashes match the wheel files; `check` finds
`--host mercury-python-host` by its name on `PATH`.

Mutation breaks: a copy of a prepared folder with one change in the bridge, re-sealed with the
key (`reseal.py`) so that `serve` starts. The comparisons must catch each one: a different
result encoding (`tool-structured`, against TestHost and against stock Hermes), a different call
context (`tool-context`), an `available` check that always says yes (`tool-available`), and
`requires_env` dropped (`tool-env-unnamed`).

## Files

| File | Job |
|---|---|
| `cases/<name>/plugin/` | The plugin (dummy data). `plugin.yaml` and `__init__.py` |
| `cases/<name>/case.json` | Expected verdicts (`check`, or `check_by_host` when Mercury's own host answers differently by version), prepare outcome, the tool shapes that the case proves (`proves`, checked against `PROVEN` in `src/verdict.rs` by a unit test), environment (`env` for every host, `serve_env` for `serve` only, `pass_env`), offered tools (`listed` for Mercury, optional `testhost_listed` and `stock_listed`), calls (optional `"stock": "differs"` with `stock_has`) |
| `write-cases.sh` | Writes every `plugin.yaml` and `case.json` (so they stay uniform) |
| `testhost.py` | Control 1: runs the calls through `hermes_sdk.testing.TestHost` and encodes results as stock Hermes does |
| `stockhost.py` | Control 2, the standard: runs the unchanged plugin in stock Hermes (its own plugin loader and tool registry) |
| `run-kit.py` | The runner. Prints one PASS or FAIL line for each check and writes `results.jsonl` |
| `reseal.py` | Re-seals a deliberately changed copy (mutation breaks), or edits it without the key (the forged-record break) |
| `fake-host.sh` | A stand-in for `mercury-python-host` that records its arguments and fails |
| `workdir.py`, `test-work-guard.sh` | The work-folder rule (empty only a folder that the kit made), and its test |
| `mercury-client/engine_gate.rs`, `mercury-client/gateway_gate.rs` | Mercury's own client, as test files. They are copied into a `git archive` export of Mercury, never into Mercury's repository |

## Run it

Run the kit in a container with no network. You need:

- an sdk-bridge build (`--bridge`), Mercury's `mercury-python-host` (`--host`), a Hermes
  checkout with `hermes_sdk/` (`--sdk`), and a folder of `pydantic` wheels for Python 3.13
  (`--wheels`);
- Python 3.12 or newer with `pydantic` and the SDK on `--pypath` (for `testhost.py`);
- optional: a stock Hermes checkout (`--stock`) and the Hermes dependencies (`--stock-pypath`);
- Mercury's client: copy `mercury-client/engine_gate.rs` into a `git archive` export of Mercury
  as `crates/engine/src/sdk_bridge_gate.rs` (add `#[cfg(test)] #[path = "sdk_bridge_gate.rs"]
  mod sdk_bridge_gate;` to `crates/engine/src/connector.rs`), and `gateway_gate.rs` as
  `crates/gateway/src/methods/tests/sdk_bridge_gate.rs` (add `mod sdk_bridge_gate;` to
  `crates/gateway/src/methods/tests.rs`). Build the test binaries of `mercury-engine` and
  `mercury-gateway-core` with `cargo test --no-run`, and pass them as `--engine-test` and
  `--gateway-test`.

```
python3 kit/run-kit.py --bridge target/release/sdk-bridge --host <mercury-python-host> \
  --sdk <Hermes checkout> --wheels <wheels> --py python3 --pypath <Hermes checkout>:<site-packages> \
  --stock <Hermes checkout> --stock-pypath <site-packages> \
  --engine-test <engine test binary> --gateway-test <gateway test binary> \
  --kit kit --work <new folder> --label main [--only case1,case2]
```

The runner sets `SDK_BRIDGE_STATE` to `<work>/state`, so the kit's seal key stays in its own
folder.

**The work folder is emptied at each run.** To keep a mistake such as `--work .` from deleting
your files, the runner uses a folder only when it does not exist, is empty, or holds the file
`.sdk-bridge-kit-work` that the runner wrote in an earlier run. Any other folder is refused and
left as it is. The chat proof (`OUT`, and `stock_chat.py --out`) follows the same rule.
`kit/test-work-guard.sh <run-kit.py>` tests this rule without running a plugin.

## Add a case

1. Make `cases/<name>/plugin/__init__.py` with dummy data only.
2. Add its `case.json` in `write-cases.sh` and run it.
3. Run the kit. A new kind of tool stays "not proven" in `src/verdict.rs` (`PROVEN`) until a
   case for it passes. Then add the shape to that case's `proves` list.

## Test a future SDK port in Mercury

The cases, `testhost.py` and `stockhost.py` do not depend on sdk-bridge. To test a port, install
each case plugin through Mercury's own plugin route, call the same tools from Mercury, and
compare with `stockhost.py`'s output for that case. `run-kit.py` keeps the client in two commands
(`--engine-test`, `--gateway-test`), so a port needs only a new client and none of the
`prepare`/`serve` steps.
