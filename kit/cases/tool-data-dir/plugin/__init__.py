"""Test kit case: tools that use `data_dir`, as the SDK guide tells authors to (dummy data).

`save_note` reads `call.services.data_dir` itself. `save_via_helper` reaches it through a
function of this plugin. `check` finds both by reading their code and refuses them, because
sdk-bridge gives no Hermes services. `hidden_data_dir` builds the attribute name, so `check`
cannot see the use: it is served, and each call must get an error, never a fake answer.
`echo_plain` needs nothing. The controls (TestHost, stock Hermes) give real or fake services.
"""
from pathlib import Path

from hermes_sdk import Plugin, ToolCall

plugin = Plugin()


def _notes(call):
    return Path(call.services.data_dir) / "notes.txt"


@plugin.tool
def save_note(call: ToolCall, text: str) -> str:
    """Save a note in the plugin's data folder."""
    folder = Path(call.services.data_dir)
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "notes.txt").write_text(text, encoding="utf-8")
    return "saved"


@plugin.tool
def save_via_helper(call: ToolCall, text: str) -> str:
    """Save a note through a helper function."""
    path = _notes(call)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")
    return "saved"


@plugin.tool
def hidden_data_dir(call: ToolCall) -> str:
    """Read data_dir through a built attribute name, which check cannot see."""
    services = getattr(call, "serv" + "ices")
    return "data_dir type: " + type(services.data_dir).__name__


@plugin.tool
def echo_plain(text: str) -> str:
    """Return the text."""
    return "plain:" + text
