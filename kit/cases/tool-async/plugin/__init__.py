"""Test kit case: an async tool (dummy data). The merged SDK refuses async tools when the plugin
is imported ("expected a synchronous function returning a value"), so sdk-bridge must report
that problem and refuse to prepare. It must never pretend the tool works.
"""
import asyncio

from hermes_sdk import Plugin

plugin = Plugin()


@plugin.tool
async def slow_echo(text: str, times: int = 2) -> str:
    """Wait a moment, then repeat the text."""
    await asyncio.sleep(0.01)
    return "-".join([text] * times)
