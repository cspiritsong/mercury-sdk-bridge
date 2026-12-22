"""Test kit control: run a case's calls through the SDK's own TestHost (stock behaviour).

Usage: python3 testhost.py <case dir>   (Python with pydantic; hermes_sdk on PYTHONPATH)
Prints one JSON object: which tools TestHost says are available, and each call's result encoded
as text the way stock Hermes encodes an SDK tool result (hermes_cli/plugin_sdk/activation.py):
a str stays as it is, a ToolError becomes tool_error(...) plus its details, anything else is
json.dumps(..., ensure_ascii=False), and refused arguments become tool_error(... NOT invoked.).
"""

import asyncio
import importlib.util
import inspect
import json
import os
import sys
from pathlib import Path


async def _wait(awaitable):
    return await awaitable


def tool_error(message, **extra):
    # tools/registry.py tool_error and _bound_error_text at Nous ce0bcaef.
    text = str(message)
    if len(text) > 2048:
        text = text[:2048] + "… [truncated]"
    return json.dumps({"error": text, **extra}, ensure_ascii=False)


def encode(result):
    from hermes_sdk import ToolError

    if isinstance(result, str):
        return result
    if isinstance(result, ToolError):
        payload = json.loads(tool_error(result.message))
        for key, value in result.details.items():
            if key != "error":
                payload[key] = value
        return json.dumps(payload, allow_nan=False, ensure_ascii=False)
    return json.dumps(result, allow_nan=False, ensure_ascii=False)


def main():
    case = Path(sys.argv[1])
    spec_data = json.loads((case / "case.json").read_text(encoding="utf-8"))
    for key, value in spec_data.get("env", {}).items():
        os.environ[key] = value
    folder = case / "plugin"
    spec = importlib.util.spec_from_file_location(
        "kit_case", folder / "__init__.py", submodule_search_locations=[str(folder)])
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)

    from hermes_sdk.testing import TestHost
    from hermes_sdk.tools import ArgumentError

    out = {"available": {}, "calls": []}
    with TestHost(module.plugin, plugin_id="kit") as host:
        for tool in module.plugin.tools:
            try:
                out["available"][tool.name] = host.is_tool_available(tool.name)
            except Exception as exc:
                out["available"][tool.name] = f"raised {type(exc).__name__}"
        for call in spec_data["calls"]:
            try:
                value = host.call_tool(call["tool"], call["args"])
                if inspect.isawaitable(value):
                    # TestHost hands back the coroutine; stock Hermes awaits it (activation.py).
                    value = asyncio.run(_wait(value))
                out["calls"].append({"text": encode(value)})
            except ArgumentError as refusal:
                out["calls"].append({"text": tool_error(f"{refusal} The tool was NOT invoked.", error_type="invalid_arguments")})
            except Exception as exc:
                out["calls"].append({"raised": f"{type(exc).__name__}: {exc}"})
    print(json.dumps(out, ensure_ascii=False))


main()
