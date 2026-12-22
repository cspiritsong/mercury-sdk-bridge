"""Test kit case: the "reply-note" example from the Nous plugin SDK guide, copied unchanged from
apps/docs/content/en/developer-guide/plugins/sdk-guide.md at Nous ce0bcaef (the two code blocks,
in order). It is the only published SDK plugin code that was found. It is documentation, not a
released plugin.
"""
from hermes_sdk import Plugin, ToolCall

plugin = Plugin()
notes: dict[str, str] = {}

@plugin.tool
def attach_note(ctx: ToolCall, text: str) -> str:
    """Add text to the next reply in this chat."""
    notes[ctx.session_id] = text
    return "Note queued"
from hermes_sdk import HookContext, ModelOutput, model

@plugin.on(model.output, hold_stream=True)
def append_note(ctx: HookContext, event: ModelOutput) -> str | None:
    note = notes.pop(event.session_id, None)
    if note:
        return f"{event.response_text} ({note})"
    return None
