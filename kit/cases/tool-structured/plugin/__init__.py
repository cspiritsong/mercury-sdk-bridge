"""Test kit case: tools that return structured data, a float and a ToolError (dummy data)."""
from hermes_sdk import Plugin, ToolError

plugin = Plugin()


@plugin.tool
def add(a: int, b: int) -> dict:
    """Add two whole numbers and describe the result."""
    total = a + b
    return {"sum": total, "even": total % 2 == 0, "parts": [a, b], "note": "café ✓"}


@plugin.tool
def divide(a: float, b: float) -> float | ToolError:
    """Divide a by b. Dividing by zero is refused with a ToolError."""
    if b == 0:
        return ToolError("Cannot divide by zero", {"code": "zero_divisor", "a": a})
    return a / b
