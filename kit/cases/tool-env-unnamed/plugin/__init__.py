"""Test kit case: environment variables that the user did NOT name (dummy data).

`read_demo` names KIT_DEMO_VALUE in `requires_env`. `read_other` reads KIT_UNDECLARED_SECRET and
names nothing. The kit sets both variables where `serve` runs, but gives no `--pass-env`, so
neither value may reach the plugin. The controls (TestHost, stock Hermes) run without them.
"""
import os

from hermes_sdk import Plugin

plugin = Plugin()


@plugin.tool(requires_env=("KIT_DEMO_VALUE",))
def read_demo() -> str:
    """Return the demo value from the environment."""
    return "value=" + os.environ.get("KIT_DEMO_VALUE", "(unset)")


@plugin.tool
def read_other() -> str:
    """Return a variable that this tool does not declare."""
    return "other=" + os.environ.get("KIT_UNDECLARED_SECRET", "(unset)")
