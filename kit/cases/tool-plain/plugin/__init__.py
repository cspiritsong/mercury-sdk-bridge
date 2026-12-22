"""Test kit case: a plain tool (dummy data)."""
from hermes_sdk import Plugin

plugin = Plugin()


@plugin.tool
def echo(text: str) -> str:
    """Echo the text back with a prefix."""
    return "echo:" + text
