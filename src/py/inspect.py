"""sdk-bridge inspection script. sdk-bridge writes it to a scratch folder and runs it with
`mercury-python-host run`, so the plugin is imported by Mercury's own embedded Python.

It imports the plugin once and reads what the plugin declares from the SDK objects, or records
which registrars a register(ctx) plugin calls. It calls no tool. It writes one JSON report to the
file named by SDK_BRIDGE_REPORT. Nobody writes the list of needs by hand: it comes from here.
"""

import ast
import importlib.util
import inspect
import json
import os
import sys
import traceback


PLUGIN_MODULE = "sdk_bridge_inspected"


def load(folder):
    spec = importlib.util.spec_from_file_location(
        PLUGIN_MODULE, os.path.join(folder, "__init__.py"),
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


# The parts of the call context that only a Hermes host can fill (`call.services`, with
# `data_dir`, and `call.session`). sdk-bridge gives neither.
HOST_SERVICES = ("services", "session")


def function_node(function):
    """The syntax tree of a function's own source, or None when the source cannot be read."""
    try:
        source = inspect.getsource(function)
        # A method is indented. `if True:` accepts the indent as it is. textwrap.dedent does not
        # remove it when a string or a comment in the method starts in column 0.
        if source[:1].isspace():
            source = "if True:\n" + source
        tree = ast.parse(source)
    except (OSError, TypeError, SyntaxError, ValueError):
        return None
    for node in ast.walk(tree):
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
            return node
    return None


def positional(node):
    return [a.arg for a in node.args.posonlyargs + node.args.args]


def under_decorators(declared):
    """The function under a tool's decorators, and how many parameters its source has before the
    call context: 1 when the tool, or a step that a decorator wraps, is a bound method (the
    source starts with `self` or `cls`), else 0. The SDK refuses functools.partial."""
    steps = []
    function = inspect.unwrap(declared, stop=steps.append)  # append returns None: never stops
    return function, int(any(map(inspect.ismethod, steps + [function])))


def plugin_helper(function, name):
    """The plugin function that `name` means in `function`, when check follows it: a plain
    function of this plugin with no decorator. Else None."""
    target = getattr(function, "__globals__", {}).get(name)
    module = getattr(target, "__module__", None) or ""
    if not inspect.isfunction(target) or hasattr(target, "__wrapped__"):
        return None
    if module != PLUGIN_MODULE and not module.startswith(PLUGIN_MODULE + "."):
        return None
    node = function_node(target)
    if node is None or node.decorator_list:
        return None
    return target, node


def receivers(call, held, node):
    """The parameters of the helper `node` that get a value named in `held` in this call. When
    that cannot be told (unpacked arguments, *args, **kwargs), every parameter."""
    names = positional(node)
    every = set(names + [a.arg for a in node.args.kwonlyargs])
    every |= {a.arg for a in (node.args.vararg, node.args.kwarg) if a is not None}
    got = set()
    for index, arg in enumerate(call.args):
        if isinstance(arg, ast.Starred):
            if any(isinstance(n, ast.Name) and n.id in held for n in ast.walk(arg)):
                return every
            continue
        if isinstance(arg, ast.Name) and arg.id in held:
            if any(isinstance(a, ast.Starred) for a in call.args[:index]) or index >= len(names):
                return every
            got.add(names[index])
    for keyword in call.keywords:
        if isinstance(keyword.value, ast.Name) and keyword.value.id in held:
            if keyword.arg is None:
                return every
            if keyword.arg in every:
                got.add(keyword.arg)
            elif node.args.kwarg is not None:
                return every
    return got


def services_used(tool):
    """Which host services the tool reads on its call context, found in its source without running
    it. Returns (names, read): `read` is False when the source could not be read.

    Matched: an attribute `services` or `session` on the call context (the tool's first parameter,
    or the one after `self` or `cls` in a method), also in nested functions;
    `getattr(<context>, "services")` with a fixed name; and
    the same in a plugin function that the tool calls by its plain name with the context as an
    argument (on the parameter that gets it, or on every parameter, and on one element of it such
    as args[0], when that cannot be told).
    Not seen: a copy of the context under another name, a built attribute name, helpers reached as
    module.name or as methods, decorated helpers, the code of decorators, other packages."""
    if not tool.context:
        return [], True
    function, before = under_decorators(tool.function)
    node = function_node(function)
    context = positional(node)[before:before + 1] if node is not None else []
    if not context:
        return [], False
    found, seen = set(), set()
    todo = [(function, node, frozenset(context))]
    while todo:
        function, node, held = todo.pop()
        if (node.lineno, function.__code__, held) in seen or not held:
            continue
        seen.add((node.lineno, function.__code__, held))

        def holds(expr):
            # The held name itself, or one element of it (args[0], kwargs["call"]).
            if isinstance(expr, ast.Subscript):
                expr = expr.value
            return isinstance(expr, ast.Name) and expr.id in held

        for part in ast.walk(node):
            if isinstance(part, ast.Attribute) and part.attr in HOST_SERVICES and holds(part.value):
                found.add(part.attr)
            if not isinstance(part, ast.Call) or not isinstance(part.func, ast.Name):
                continue
            if part.func.id == "getattr" and len(part.args) >= 2 and holds(part.args[0]) \
                    and isinstance(part.args[1], ast.Constant) and part.args[1].value in HOST_SERVICES:
                found.add(part.args[1].value)
            helper = plugin_helper(function, part.func.id)
            if helper is not None:
                todo.append((helper[0], helper[1], frozenset(receivers(part, held, helper[1]))))
    return sorted(found), True


def tool_item(tool):
    function = tool.function
    services, code_read = services_used(tool)
    return {
        "kind": "tool",
        "name": tool.name,
        "availability": availability(tool),
        "context": bool(tool.context),
        "is_async": inspect.iscoroutinefunction(function),
        "requires_env": list(tool.requires_env),
        "services": services,
        "code_read": code_read,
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
