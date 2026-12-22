"""Test kit control 2: run a case's calls through STOCK Hermes (its own plugin loader and registry).

Usage: python3 stockhost.py <case dir> --stock <Hermes checkout> --home <new empty folder>
Run it with Python that has the Hermes dependencies; the Hermes checkout goes first on sys.path.

What it does, the way a user installs a plugin in stock Hermes:
1. Copies the case plugin, unchanged, to <home>/plugins/<name from plugin.yaml>.
2. Writes <home>/config.yaml with `plugins: enabled: [<name>]`.
3. Sets HERMES_HOME and HOME to <home>, then calls Hermes' own `discover_plugins()`.
4. Asks Hermes' own tool registry which of the plugin's tools it offers (`get_definitions`, which
   applies each tool's `check_fn`) and runs each call with `registry.dispatch(tool, args)`, the
   function that the agent loop uses for a tool call.

Prints one JSON object on the last line of stdout:
  {"loaded": bool, "error": str|None, "registered": [...], "available": {tool: bool},
   "calls": [{"text": ...} | {"raised": ...}]}
Everything that Hermes prints goes to stderr, so stdout holds only the result.
"""

import argparse
import json
import os
import shutil
import sys
from pathlib import Path


def plugin_name(folder):
    for line in (folder / "plugin.yaml").read_text(encoding="utf-8").splitlines():
        if line.startswith("name:"):
            return line.split(":", 1)[1].strip()
    raise SystemExit("plugin.yaml has no name")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("case")
    parser.add_argument("--stock", required=True)
    parser.add_argument("--home", required=True)
    args = parser.parse_args()
    case = Path(args.case)
    spec = json.loads((case / "case.json").read_text(encoding="utf-8"))
    home = Path(args.home)
    if home.exists() and any(home.iterdir()):
        raise SystemExit("--home must be a new empty folder")
    name = plugin_name(case / "plugin")
    (home / "plugins").mkdir(parents=True, exist_ok=True)
    shutil.copytree(case / "plugin", home / "plugins" / name,
                    ignore=shutil.ignore_patterns("__pycache__"))
    (home / "config.yaml").write_text(f"plugins:\n  enabled:\n    - {name}\n", encoding="utf-8")
    os.environ.update(spec.get("env", {}))
    os.environ["HERMES_HOME"] = str(home)
    os.environ["HOME"] = str(home)

    real_out = os.fdopen(os.dup(1), "w", buffering=1, encoding="utf-8")
    os.dup2(2, 1)
    sys.stdout = sys.stderr
    sys.path.insert(0, args.stock)

    from hermes_cli.plugins import discover_plugins, get_plugin_manager
    from tools.registry import registry

    discover_plugins()
    info = next((p for p in get_plugin_manager().list_plugins() if p["name"] == name), None)
    loaded = next((p for p in get_plugin_manager()._plugins.values() if p.manifest.name == name), None)
    registered = sorted(getattr(loaded, "tools_registered", None) or [])
    offered = {d["function"]["name"] for d in registry.get_definitions(set(registered), quiet=True)}
    out = {
        "loaded": bool(info) and info.get("error") is None and bool(registered),
        "error": (info or {}).get("error") if info else "the plugin was not discovered",
        "registered": registered,
        "available": {tool: tool in offered for tool in registered},
        "calls": [],
    }
    for call in spec["calls"]:
        try:
            value = registry.dispatch(call["tool"], call["args"])
            out["calls"].append({"text": value if isinstance(value, str) else json.dumps(value, ensure_ascii=False)})
        except Exception as exc:  # noqa: BLE001  the control reports, it does not stop
            out["calls"].append({"raised": f"{type(exc).__name__}: {exc}"})
    real_out.write(json.dumps(out, ensure_ascii=False, default=str) + "\n")
    real_out.flush()
    sys.stderr.flush()
    os._exit(0)


main()
