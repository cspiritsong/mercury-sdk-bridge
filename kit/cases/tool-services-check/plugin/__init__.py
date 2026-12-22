"""Test kit case: a tool whose `available` check asks for Hermes services (dummy data).
sdk-bridge has no services, so `needs_services` is refused. `plain_neighbour` can still be
prepared with --tools-only.
"""
from hermes_sdk import Plugin

plugin = Plugin()


def _check(services) -> bool:
    return services is not None


@plugin.tool(available=_check)
def needs_services(text: str) -> str:
    """Only offered when Hermes services say so."""
    return text


@plugin.tool
def plain_neighbour(text: str) -> str:
    """A plain tool beside it."""
    return text.upper()
