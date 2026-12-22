"""Test kit case: a tool that names an environment variable (dummy data).
The kit runs serve with KIT_DEMO_VALUE=dummy-value-42 so the variable is set on both hosts.
"""
import os

from hermes_sdk import Plugin

plugin = Plugin()


@plugin.tool(requires_env=("KIT_DEMO_VALUE",))
def read_demo() -> str:
    """Return the demo value from the environment."""
    return "value=" + os.environ.get("KIT_DEMO_VALUE", "(unset)")
