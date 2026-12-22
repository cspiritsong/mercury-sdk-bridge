"""Test kit case: zero-argument `available` checks (dummy data).
`ready` is offered; `never` is declared but its check says no, so neither host offers it.
"""
from hermes_sdk import Plugin

plugin = Plugin()


def _always() -> bool:
    return True


def _not_now() -> bool:
    return False


@plugin.tool(available=_always)
def ready(name: str) -> str:
    """Greet by name."""
    return f"hello {name}"


@plugin.tool(available=_not_now)
def never() -> str:
    """A tool whose availability check says no."""
    return "should not run"
