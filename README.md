# sdk-bridge

sdk-bridge lets Mercury use the **tools** of a plugin that was made with the merged Nous Hermes
plugin SDK (`hermes_sdk`). Mercury is the Rust rewrite of Hermes Agent. It cannot load SDK
plugins itself yet.

Status: early version (0.1). Linux only. Read "Safety" before you use it.

## How it works

```
 Mercury  --(address + token)-->  sdk-bridge serve  --(stdin/stdout)-->  mercury-python-host
 (settings: MCP server)            127.0.0.1 only                         (Mercury's own Python)
                                                                           + the bridge
                                                                           + your SDK plugin
```

1. `sdk-bridge check` imports the plugin and gives one verdict for each thing it declares.
2. `sdk-bridge prepare` writes a **new** folder: a copy of the plugin, a small bridge, the SDK
   from your Hermes checkout, and `pydantic`. Your original plugin does not change.
3. `sdk-bridge serve` starts Mercury's own Python host with that folder, and a tool server on
   `127.0.0.1`. It prints the address, and the path of the file that holds the token.
4. You type the address and the token into Mercury's settings. Mercury then lists the tools and
   calls them like any other tool.

Only tools go through. Everything else that the plugin declares gets a verdict and is left out.

## What you need

- Linux, with `/usr/bin/kill` or `/bin/kill` (the `procps` package). Without it, sdk-bridge
  starts no plugin, because it could not stop the plugin's processes.
- Mercury's `mercury-python-host` program. Mercury is at
  <https://github.com/itsflownium/mercury-hermes-rust-rewrite>. You can get the program in two
  ways:
  - **From a Mercury release** (<https://github.com/itsflownium/mercury-hermes-rust-rewrite/releases/latest>).
    Mercury's Linux packaging script (`scripts/package-linux.sh` on Mercury `main`) puts it in
    `Mercury/bin/mercury-python-host` in the `.tar.gz` file, and in
    `/opt/mercury/bin/mercury-python-host` in the `.deb` package. It is not put on your `PATH`.
    We read this in the script only. We did not open a release package, and no release package
    was tested with sdk-bridge.
  - **Built from source** (this is what the tests used). Follow Mercury's build instructions
    (`docs/configuration-reference.md`, section "Build from source"): set up the pinned Python
    with `scripts/python-runtime.sh`, then run `cargo build --locked -p mercury-python-host`.
    The program is then `target/debug/mercury-python-host` in the Mercury checkout.

  `mercury-python-host --version` prints the Python version that it uses.
- A checkout of Nous Hermes Agent that has the `hermes_sdk/` folder. sdk-bridge copies the SDK
  from it. sdk-bridge does not contain the SDK. To get the commit that the tests used:

  ```
  git clone https://github.com/NousResearch/hermes-agent ~/hermes-agent
  git -C ~/hermes-agent checkout ce0bcaefec7fa86ccf41bdda627aa5f2328a6493
  ```

  Hermes Agent `main` also has `hermes_sdk/`, but newer commits were not tested.
- `pydantic` for Mercury's Python: either a folder of wheel files (`--wheels`), or network access.
  Without `--wheels`, sdk-bridge installs exact versions that are pinned by SHA-256 (for
  CPython 3.13 on Linux x86_64, the Python that Mercury ships). To make the wheels folder on a
  computer with network access, run this in the sdk-bridge folder (pip 26.2.2 was tested):

  ```
  python3 -m pip download --dest ~/pydantic-wheels --only-binary=:all: \
    --platform manylinux2014_x86_64 --python-version 3.13 --implementation cp \
    -r src/py/pydantic-requirements.txt
  ```

  `pip` checks each file against the pinned SHA-256. The command was tested with pip 26.2.2
  only; keep that in mind with another pip version. If `python3 -m pip` says that there is no
  module named pip, use a Python that has pip. For another Python version or computer,
  change `--python-version` and `--platform`; the pinned file then does not fit, so download
  without `-r` (`pydantic==2.13.4`) and check the files yourself.
- Rust, to build sdk-bridge. It was built and tested with Rust 1.100.1 only. `Cargo.toml`
  names 1.85 as the lowest version, but no older version than 1.100.1 was tested.

## Use it

Build it once, in this folder:

```
cargo build --release
```

The program is `target/release/sdk-bridge`. The steps below call it `sdk-bridge`.
`--host` takes the full path of `mercury-python-host`, or only its name when it is on your
`PATH`.

1. Check the plugin. This imports the plugin (its code runs) and writes only to a scratch folder.

   ```
   sdk-bridge check ./my-plugin --sdk ~/hermes-agent --host /path/to/mercury-python-host
   ```

   Without network, add `--wheels ~/pydantic-wheels` (the folder from "What you need"). Then no
   package index is used at all. This is the same for `prepare`.

2. Prepare a new folder. Name a folder that does not exist yet, outside the plugin folder.

   ```
   sdk-bridge prepare ./my-plugin --sdk ~/hermes-agent --host /path/to/mercury-python-host --out ~/my-plugin-for-mercury
   ```

   If the plugin also declares things that are not tools, `prepare` stops and lists them.
   Add `--tools-only` to prepare the tools anyway. The output names each thing it leaves out.
   A tool of a shape that no test proves yet ("not proven") is served only with
   `--allow-unproven`. The last line gives the `serve` command to run next, with a
   `--pass-env` for each variable that the tools ask for.

3. Start the server. Keep this window open.

   ```
   sdk-bridge serve ~/my-plugin-for-mercury
   ```

   Before the plugin starts, `serve` shows which environment variables the plugin's tools ask
   for. **No variable from your environment passes unless you name it**:

   ```
   sdk-bridge serve ~/my-plugin-for-mercury --pass-env WEATHER_API_KEY
   ```

   A tool whose variable is not passed is prepared, but Mercury's host does not offer it.
   `serve` counts only the tools that are offered. For the others, it names the variables that
   you did not name and prints the `serve` command with the `--pass-env` options to use. A
   variable that you named but that is not set in your environment is called "not set": set
   it, then start `serve` again. A name that `--pass-env` does not take (letters, digits and
   `_` only; not `HOME`, `HERMES_HOME`, `TMPDIR`, `PYTHONDONTWRITEBYTECODE` or `PATH`) is listed,
   but never put into a printed command. The `Next:` line of `prepare` follows the same rule.

   `serve` prints an address such as `http://127.0.0.1:43117/mcp` and the path of the token file
   (`token` in the prepared folder). Add `--show-token` to print the token too. The address and
   the token stay the same each time you serve the same prepared folder. **A new `prepare` makes
   a new port and a new token**, so then change the URL and the token in Mercury's settings too.
   To use another port, add `--port <number>`.

4. In Mercury, open **Capabilities** and find the **MCP server** card. (These labels come from
   Mercury's source code. The Mercury window itself was not tested; the tests used the same
   functions that the card calls.)
   - **URL**: the address that `serve` printed.
   - **Bearer token (optional)**: the text in the token file. Mercury's field says "optional",
     but sdk-bridge refuses every request without the token.
   - Click **Save**, then **Discover tools**.
   - Make sure that **Offer MCP tools to Mercury** is on.

   Mercury shows the tools as `mcp__<tool name>`. A named server added through Mercury's
   gateway method `mcp.servers.add` (fields `name`, `config.url`, `bearer_token`) also works;
   its tools are shown as `<name>__<tool name>`.

5. To stop, press Ctrl-C in the `serve` window. The plugin, and every process that it started in
   its process group, stop too.

If you press Ctrl-C during `check` or `prepare`, the plugin's processes are stopped, but a scratch
folder can stay in your temporary folder (its name starts with `sdk-bridge-`), and `prepare` can
leave an unfinished `--out` folder. `serve` refuses an unfinished folder (it has no valid seal).
Delete both by hand.

If `serve` cannot use its port, another program holds it. That program may belong to another
user of the computer, so do not let Mercury connect to it: it would receive your token. Start
`serve` with `--port <another number> --new-token`, and change the URL and the token in
Mercury's settings.

## The verdicts

| Verdict | Meaning |
|---|---|
| works | Proven: in the test kit, the same plugin gave the same tool result in stock Hermes (its own plugin loader and tool registry), in the SDK's own TestHost, and in Mercury through sdk-bridge, and a deliberate break failed. The host differences under "Limits" apply to every tool |
| works with limits | Works, with a limit that the output states, for example "no Hermes services" |
| not proven | It may work, but no test proves it yet. `prepare` serves it only with `--allow-unproven` |
| refused | It cannot work here. The output gives the reason |
| needs Mercury | Mercury must add something first. The output names the request |

What the test kit proved for tools: plain tools, tools that return structured data or a
`ToolError`, tools that take the call context (with limits), zero-argument `available` checks,
and tools that name environment variables (with limits: you pass each one with `--pass-env`).
An `available` check that asks for Hermes services is refused, and so is a tool whose code
reads Hermes services (for example `data_dir`; see "Limits"). The merged SDK itself refuses
async tools, and stock Hermes also refuses to load such a plugin.

For a plugin that uses the old `register(ctx)` style, `check` names each registrar that it
calls and gives a verdict from what Mercury's own Python host registered. sdk-bridge does not
serve these plugins. Mercury itself loads `register(ctx)` plugins only from its own plugin
catalog.

The verdicts say what can work. They are not a security scan.

## Safety

**Mercury does not check a plugin that comes in through a tool server address.** Mercury's own
plugin checks (pinned source, fingerprint, approval) apply only to plugins from its catalog.
So sdk-bridge does its own checks:

- It listens on `127.0.0.1` only.
- Each request must carry the token. The token is random and is kept in a file that only you
  can read; `serve` refuses a token file that belongs to another user or that others can read.
  sdk-bridge never writes the token or the tool arguments to its log.
- It refuses a request from a web page (a browser `Origin` header), a request that names
  another host, and a request body over 1 MiB. It checks the token before it reads the body.
- A request must arrive within a time limit (headers in 5 seconds, the whole request in 30), and
  each connection has its own thread. So one slow or silent client cannot block the others. The
  server takes up to 32 connections at the same time; one more gets the answer 503 ("busy") at
  once. A local program that keeps 32 connections open can make the server refuse others until
  those connections reach their time limit.
- `prepare` copies the plugin first and inspects the copy, so what it judged is what is served.
  It records the SHA-256 and the mode of every file under `plugin/` and `packages/` in the
  prepared folder (not `data/`, the plugin's own data folder), and the SHA-256 of the token and
  of the `mercury-python-host` program.
- `serve` refuses to start unless the prepared folder is yours and only you can open it
  (mode 700), it is not named through a symbolic link, and every folder and file under
  `plugin/` and `packages/` is yours and cannot be changed by the group or other users. Then it
  refuses to start if a recorded file changed, was added or removed, or if the
  `mercury-python-host` program changed. It compares the files when it starts and once more after
  the plugin has loaded. It does not compare them again while it serves; the owner and mode rules
  are what keep other users out during that time.
- That record (`sdk-bridge.json`) is sealed with a key that is kept **outside** the prepared
  folder, in `$SDK_BRIDGE_STATE`, else `$XDG_STATE_HOME/sdk-bridge`, else
  `~/.local/state/sdk-bridge`. Without the key, nobody can change the record to match a changed
  file.
- The plugin gets a small environment: its own data folder as `HOME`, `PATH`, the language and
  time zone settings, and only the variables that you name with `--pass-env`.
- The plugin runs in its own process group. When `serve` stops (Ctrl-C, a kill, a crash), a small
  guard process stops the whole group. The first calls to the plugin (its import, and the list of
  its tools) have a time limit (300 and 60 seconds); a plugin that hangs there is stopped.

**This is not a sandbox. Plugin code runs with your rights.** `check` and `prepare` import the
plugin, and `serve` runs it. While it runs, it can read and change what you can: your files,
the seal key, and the prepared folder. It can start a process outside its process group. The
checks above stop other people and accidents, not a plugin that you should not trust. Use only
plugins that you trust.

When `serve` ends on a signal (Ctrl-C, or a kill), the guard process stops the plugin's
processes. It signals them by their process IDs. If one of them ends and the system gives its
number to a new process in the same moment, that new process could get the signal. This is
unlikely, but possible.

## Limits

- Tools only. Event hooks, slash commands, prompt sections, memory, setup functions and the
  other SDK features are not served. `check` says which ones need Mercury.
- A tool gets no Hermes services (`call.services`, with `data_dir` and the rest, and
  `call.session`) and an empty chat ID. It never gets a fake answer. (Stock Hermes gives the
  tool its real services.) This matters because the SDK guide tells authors to keep a tool's
  files in `data_dir`:
  - `check` reads the source of each tool that takes the call context, without running it. It
    refuses the tool ("refused", and `prepare` leaves it out) when it finds one of these, where
    `call` is the call context, whatever its name (the tool's first parameter, or the one after
    `self` or `cls` when the tool is a method):
    - `call.services` or `call.session` (an attribute read), also inside a nested function;
    - `getattr(call, "services")` or `getattr(call, "session")`, with the name written out;
    - the same in a function of the same plugin that the tool calls by its plain name, such as
      `helper(call)` or `helper(context=call)`. `check` follows the parameter that gets `call`.
      When it cannot tell which parameter that is (`*args`, `**kwargs`, unpacked arguments), it
      looks at every parameter of that function, and at one element of it (`args[0].session`).

    Other uses of the words are not refused: `db.session`, `requests.session()`, a global
    named `services`, or `.session` on a helper parameter that does not get `call`. A tool is
    refused also when it has its own fallback for missing services, because `check` does not
    run it.
  - `check` matches the name of the context, not its value. A shadowed name (`call = x`, then
    `call.session`) may be refused although it is not the context.
  - A helper that is defined inside the tool is not followed as a helper. `check` reads its body
    as part of the tool, so it sees `call.session` there only under the name `call`. It does not
    see `c.session` in a nested `def helper(c)` that gets `call`.
  - Each refusal names the error that the call would give: "No profile services bound to this
    invocation" for `call.services` (with `data_dir`), and "No session bound to this invocation"
    for `call.session`.
  - `check` does not see: a copy of the call context under another name (`c = call`), a built
    attribute name (`getattr(call, "serv" + "ices")`), helpers reached as `module.helper(...)` or
    as methods, helpers with a decorator (it does not follow them), the code of any decorator
    (for a tool under another decorator, it reads only the tool's own function, through
    `functools.wraps`), and code in other packages. If it cannot read a tool's source at all, the
    verdict says so. Such a tool is served, and each call that reaches the use returns the error
    above. It never gets a fake answer.
  - What to use instead: under sdk-bridge, `HOME` is the plugin's own data folder (`data/` in
    the prepared folder), so a tool can keep its files under `Path.home()`. In stock Hermes,
    `HOME` is your home folder, which is not the same place as `data_dir`. A folder that you
    name in a variable and pass with `--pass-env` also works.
- One tool call at a time. A slow tool makes the next call wait.
- Linux only.

Host differences that apply to every tool. They come from Mercury or from stock Hermes, not from
the plugin:

- **A wrong argument name.** Stock Hermes refuses a call with an argument name that the tool
  does not declare before the tool runs, with its own words (`wrong: not a parameter of echo.
  The tool was NOT invoked. Valid parameters: text.`). Through sdk-bridge, the SDK refuses the
  same call with the SDK's words. Both refuse, both say that the tool was not invoked, and both
  set `error_type` to `invalid_arguments`. The words are different.
- **What the model sees.** Stock Hermes sends the tool's text to the model as it is. Mercury
  sends the same text inside an MCP result object: `{"content":[{"type":"text","text":"..."}],
  "isError":false}`. For a `ToolError`, Mercury sets `"isError": true`.
- **How the model finds the tool.** Stock Hermes offers plugin tools through `tool_search`,
  `tool_describe` and `tool_call`. Mercury offers them directly, as `mcp__<tool name>`, and in
  its default approval mode it asks the user to approve each call.

## What is proven, and what is not

Proven on Linux, in a container with no network and no real credential, with Mercury `main`
`19f6f52a688e9b59fba307ac4fdecebea458f88c`, the Mercury pull request 787 head
`e27123cacdb6b24d1b02367a3a2cdb6d393630fd` (for the Python host) and Nous Hermes Agent
`ce0bcaef`: the test kit in `kit/` on both Mercury commits (each tool case compared with stock
Hermes and with the SDK's TestHost, and every deliberate break), and one chat turn on each host
with a scripted stand-in model. The test logs of those runs are not in this repository: they
hold paths of the test computer. Run the kit yourself to see them (`kit/README.md`).

Also run with network access, with no plugin code and no credential: the `pip download` command
above, with the same options and pip 26.2.2 (twice; each file matched its pinned SHA-256, and
the kit case `tool-plain` then passed with those wheels as `--wheels`), and the network install
that sdk-bridge does without `--wheels` (Mercury's `mercury-python-host install` with
`--require-hashes` and the pinned file, into an empty folder, once with each of the two Python
host builds).

Not proven: a chat with a real model, a packaged Mercury install, the Mercury desktop window
itself, macOS and Windows, Rust versions other than 1.100.1, `pydantic` for a Python other than
CPython 3.13 on Linux x86_64 (the download without `-r` above was not tried), and any real
published SDK plugin (none was found).

## Files

| Path | What it is |
|---|---|
| `src/` | The program (Rust). `src/py/` holds the two Python files that are built into it, and the pinned `pydantic` requirements |
| `kit/` | The test kit: small plugins with dummy data, expected verdicts, the TestHost and stock Hermes controls, Mercury's client as test files, and the runner. Read `kit/README.md` |
| `LICENSE` | MIT |
| `NOTICE` | Attribution for the Hermes Agent material that is copied or adapted |
