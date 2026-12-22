"""Test kit case: a plugin that starts a child process, and a tool that is busy (dummy data).

`spawn_child` starts `sh -c 'sleep 300; true' kit-child:<plugin folder>` and returns at once. The
folder in the name lets the kit find the children that one prepared copy started. All its streams
go to /dev/null, so no pipe stays open.
`busy` sleeps for 30 seconds. The kit calls it and stops `serve` during the call.
When `serve` stops, every process in the plugin's process group must stop too.
"""
import os
import subprocess
import time

from hermes_sdk import Plugin

plugin = Plugin()
_HERE = os.path.dirname(os.path.abspath(__file__))


@plugin.tool
def spawn_child() -> str:
    """Start a child process that sleeps, and return at once."""
    subprocess.Popen(["sh", "-c", "sleep 300; true", "kit-child:" + _HERE],
                     stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    return "child started"


@plugin.tool
def busy() -> str:
    """Sleep for 30 seconds, then answer."""
    time.sleep(30)
    return "done"
