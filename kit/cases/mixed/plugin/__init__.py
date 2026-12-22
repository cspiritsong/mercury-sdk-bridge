"""Test kit case: one tool beside other SDK declarations (dummy data).
sdk-bridge serves the tool only with --tools-only and names each thing it leaves out.
"""
from hermes_sdk import CommandContext, HookContext, Plugin, middleware, tool

plugin = Plugin()


@plugin.tool
def shout(text: str) -> str:
    """Return the text in capitals."""
    return text.upper()


@plugin.on(tool.before_call)
def guard(ctx: HookContext, event):
    return None


@plugin.command("hello")
def hello(ctx: CommandContext, raw_args: str) -> str:
    return "hello " + raw_args


plugin.system_prompt_section("kit-note", "Kit note: dummy prompt text.")


@plugin.middleware(middleware.llm_request)
def passthrough(ctx, request):
    return request


@plugin.setup
def setup(ctx):
    return None
