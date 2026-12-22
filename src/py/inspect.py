"""sdk-bridge inspection script. sdk-bridge writes it to a scratch folder and runs it with
`mercury-python-host run`, so the plugin is imported by Mercury's own embedded Python.

It imports the plugin once and reads what the plugin declares from the SDK objects, or records
which registrars a register(ctx) plugin calls. It calls no tool. It writes one JSON report to the
file named by SDK_BRIDGE_REPORT. Nobody writes the list of needs by hand: it comes from here.
"""

import importlib.util
import inspect
import json
import os
import sys
import traceback


def load(folder):
    spec = importlib.util.spec_from_file_location(
        "sdk_bridge_inspected", os.path.join(folder, "__init__.py"),
        submodule_search_locations=[folder])
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


def availability(tool):
    check = tool.available
    if check is None:
        return "none"
    from hermes_sdk.tools import availability_check

    # The SDK wraps a zero-argument predicate in one nested function. Every wrapper shares that
    # function's code object, so this test is exact. Anything else asks for Hermes services.
    sample = availability_check(lambda: True)
    return "zero" if getattr(check, "__code__", None) is sample.__code__ else "services"


def tool_item(tool):
    function = tool.function
    return {
        "kind": "tool",
        "name": tool.name,
        "availability": availability(tool),
        "context": bool(tool.context),
        "is_async": inspect.iscoroutinefunction(function),
        "requires_env": list(tool.requires_env),
    }


def provider_kind(instance):
    # Every class name in the provider's ancestry, so sdk-bridge can match the SDK base class.
    return "provider:" + ",".join(cls.__name__ for cls in type(instance).__mro__ if cls is not object)


KNOWN_FIELDS = {
    "_tools", "_platforms", "_endpoints", "_subscriptions", "_wrappers", "_setup", "_surfaces",
    "_extensions", "_providers", "_models", "_factories", "_speech", "_memory", "_blueprints",
}


def surface_name(item):
    for field in ("id", "name", "keys", "patterns"):
        value = getattr(item, field, None)
        if value:
            return value if isinstance(value, str) else ",".join(map(str, value))
    return type(item).__name__


def sdk_items(plugin):
    items = [tool_item(tool) for tool in plugin.tools]
    items += [{"kind": "hook", "name": sub.hook.name} for sub in plugin.subscriptions]
    items += [{"kind": "middleware", "name": item.target.name} for item in plugin.wrappers]
    if plugin.initializer is not None:
        items.append({"kind": "setup", "name": getattr(plugin.initializer, "__name__", "setup")})
    items += [{"kind": "extension:" + type(item).__name__, "name": str(getattr(item, "name", ""))}
              for item in plugin.extensions]
    items += [{"kind": "surface:" + type(item).__name__, "name": surface_name(item)}
              for item in plugin.surfaces]
    items += [{"kind": provider_kind(item), "name": type(item).__name__} for item in plugin.providers]
    items += [{"kind": "provider_factory", "name": getattr(item, "__name__", "factory")}
              for item in plugin.provider_factories]
    items += [{"kind": "model_provider", "name": getattr(item, "__name__", "factory")}
              for item in plugin.model_factories]
    items += [{"kind": "speech", "name": getattr(item, "__name__", "factory")}
              for item in plugin.speech_factories]
    if plugin.memory_factory is not None:
        items.append({"kind": "memory", "name": getattr(plugin.memory_factory, "__name__", "memory")})
    items += [{"kind": "blueprint", "name": item.key} for item in plugin.blueprints]
    items += [{"kind": "platform", "name": item.name} for item in plugin.platforms]
    items += [{"kind": "endpoint:" + type(item).__name__, "name": str(getattr(item, "prefix", "") or getattr(item, "path", ""))}
              for item in plugin.endpoints]
    # A field that a newer SDK adds must not pass in silence.
    for field, value in sorted(getattr(plugin, "__dict__", {}).items()):
        if field not in KNOWN_FIELDS and value:
            items.append({"kind": "unknown", "name": field})
    return items


class Recorder:
    """A stand-in ctx for register(ctx) plugins. It records each method the plugin calls."""

    def __init__(self):
        self.calls = []

    def __getattr__(self, name):
        if name.startswith("__"):
            raise AttributeError(name)

        def record(*args, **kwargs):
            del args, kwargs
            self.calls.append(name)

        return record


def main():
    report = {"kind": None, "items": [], "error": None}
    try:
        sys.path.insert(0, os.environ["SDK_BRIDGE_PACKAGES"])
        module = load(os.environ["SDK_BRIDGE_PLUGIN"])
        plugin = getattr(module, "plugin", None)
        sdk_plugin = None
        try:
            from hermes_sdk import Plugin as sdk_plugin
        except ImportError:
            sdk_plugin = None
        if sdk_plugin is not None and isinstance(plugin, sdk_plugin):
            report["kind"] = "sdk"
            report["items"] = sdk_items(plugin)
        elif callable(getattr(module, "register", None)):
            report["kind"] = "register"
            recorder = Recorder()
            try:
                module.register(recorder)
            except Exception as exc:
                report["error"] = f"register(ctx) stopped: {type(exc).__name__}: {exc}"
            report["items"] = [{"kind": "registrar", "name": name} for name in dict.fromkeys(recorder.calls)]
        else:
            report["error"] = "The plugin has no module-level hermes_sdk.Plugin named 'plugin' and no register(ctx)."
    except BaseException as exc:
        last = traceback.extract_tb(exc.__traceback__)[-1:] if exc.__traceback__ else []
        where = f" ({os.path.basename(last[0].filename)} line {last[0].lineno})" if last else ""
        report["error"] = f"The plugin could not be imported: {type(exc).__name__}: {exc}{where}"
    with open(os.environ["SDK_BRIDGE_REPORT"], "w", encoding="utf-8") as out:
        json.dump(report, out)


main()
