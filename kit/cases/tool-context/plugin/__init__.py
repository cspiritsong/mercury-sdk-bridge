"""Test kit case: tools that take the call context (dummy data).

`label_task` reads only what Mercury can give (task ID and the stop flag), so both hosts agree.
`uses_services` reads `call.services`: TestHost has fakes, sdk-bridge has none. `check` finds the
use in its code and refuses the tool, so `prepare` leaves it out (kit case `tool-data-dir` shows
that a use `check` cannot see gets an error, never a fake answer).
"""
from hermes_sdk import Plugin, ToolCall

plugin = Plugin()


@plugin.tool
def label_task(call: ToolCall, label: str) -> dict:
    """Return the label with the task ID and the stop flag."""
    return {"label": label, "task": call.task_id, "stopped": call.interrupted}


@plugin.tool
def uses_services(call: ToolCall) -> str:
    """Report whether Hermes services are bound to this call."""
    services = call.services
    return "services: " + type(services).__name__
