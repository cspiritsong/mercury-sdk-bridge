"""sdk-bridge wrapper. Written by `sdk-bridge prepare`; Mercury's Python host loads it.

It loads the merged-SDK plugin that sits beside it in `sdk_plugin/`, and registers each tool that
`prepare` allowed (listed in bridge.json) through Mercury's own register_tool. A tool handler does
what stock Hermes does for an SDK tool (hermes_cli/plugin_sdk/activation.py, tool_handler): check
the arguments with the SDK, call the tool, and encode the result as text.

Limits, said plainly: the bridge gives a tool no Hermes services and an empty chat ID. A tool
that asks for services gets an error, never a fake answer. Nothing else is registered.
"""

import json
from inspect import isawaitable
from pathlib import Path

_HERE = Path(__file__).resolve().parent


def _tool_error(message, **extra):
    # The error body that stock Hermes builds with tools.registry.tool_error: the error first,
    # bounded to 2048 characters, then the extra fields.
    text = str(message)
    if len(text) > 2048:
        text = text[:2048] + "… [truncated]"
    return json.dumps({"error": text, **extra}, ensure_ascii=False)


def _encode(result):
    from hermes_sdk import ToolError

    if isinstance(result, str):
        return result
    if isinstance(result, ToolError):
        payload = json.loads(_tool_error(result.message))
        for key, value in result.details.items():
            if key != "error":
                payload[key] = value
        return json.dumps(payload, allow_nan=False, ensure_ascii=False)
    return json.dumps(result, allow_nan=False, ensure_ascii=False)


def _handler(tool):
    from hermes_sdk import ToolCall
    from hermes_sdk.tools import ArgumentError

    def handle(args, task_id=None, **_ignored):
        try:
            values = tool.parse(args)
        except ArgumentError as refusal:
            return _tool_error(f"{refusal} The tool was NOT invoked.", error_type="invalid_arguments")
        result = tool.run(ToolCall("", task_id=task_id), values)
        if isawaitable(result):
            async def finish():
                return _encode(await result)

            return finish()
        return _encode(result)

    return handle


def _availability(tool):
    check = tool.available
    if check is None:
        return None
    # prepare allowed only zero-argument checks; the SDK wrapper ignores the services argument.
    return lambda: check(None) is True


def register(ctx):
    from hermes_sdk import Plugin

    allowed = json.loads((_HERE / "bridge.json").read_text(encoding="utf-8"))["tools"]
    from . import sdk_plugin

    plugin = getattr(sdk_plugin, "plugin", None)
    if not isinstance(plugin, Plugin):
        raise RuntimeError("sdk-bridge: the plugin no longer exports a hermes_sdk.Plugin named 'plugin'")
    declared = {tool.name: tool for tool in plugin.tools}
    missing = [name for name in allowed if name not in declared]
    if missing:
        raise RuntimeError("sdk-bridge: prepared tools are gone: " + ", ".join(missing))
    for name in allowed:
        tool = declared[name]
        ctx.register_tool(
            tool.name,
            tool.toolset or "sdk-bridge",
            tool.schema,
            _handler(tool),
            check_fn=_availability(tool),
            requires_env=list(tool.requires_env),
            description=tool.description,
            emoji=tool.emoji,
        )
