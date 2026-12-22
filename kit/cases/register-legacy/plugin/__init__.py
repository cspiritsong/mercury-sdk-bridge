"""Test kit case: an old-style register(ctx) plugin (dummy data). sdk-bridge does not serve it;
check reports each registrar it calls, judged by what Mercury's own host registered.
"""


def _hello(args, **kwargs):
    return "hi"


def register(ctx):
    ctx.register_tool("legacy_hi", "kit", {"description": "Say hi", "parameters": {"type": "object", "properties": {}}}, _hello)
    ctx.register_cli_command("kit-cli", "A CLI command", lambda parser: None, lambda args: None)
