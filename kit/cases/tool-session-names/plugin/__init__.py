"""Test kit case: the words `services` and `session` used for other things (dummy data, no network).

`db_session`, `requests_session` and `helper_other_value` take the call context, but read
`session` only on other objects (`db.session`, `requests.session()`, a helper parameter that is
not the call context) and read a global named `services`. check must NOT refuse them.
`reads_session` reads `call.session`, `session_via_helper` passes the call context by keyword to a
helper that reads `.session` on it, `session_via_star` passes it to a helper that takes `*args`
and reads `args[0].session`, and `services_by_getattr` uses `getattr(call, "services")`:
check must refuse these four and name the right error. `hidden_session` builds the attribute
name, so check cannot see it: it is served, and its call must give Mercury's error.
`requests` here is a local stand-in object with the same name as the package; nothing is imported.

The tools of `_Store` are methods: their source starts with `self` or `cls`, and the call context
comes second. The `*_own_session` tools read `session` on their own object and must NOT be
refused. The `*_reads_*` tools read it on the call context and must be refused. They cover a bound
method, a classmethod, a staticmethod (no `self`), a decorated method and a wrapped bound method.
`method_reads_services` also has a string line that starts in column 0.
"""
import functools

from hermes_sdk import Plugin, ToolCall

plugin = Plugin()


class _Session:
    def commit(self):
        return "committed"


class _Db:
    session = _Session()


class _Requests:
    @staticmethod
    def session():
        return _Session()


db = _Db()
requests = _Requests()
services = {"name": "local"}


def _commit(conn, call):
    return conn.session.commit() + ":" + str(call.interrupted)


def _open(conn):
    return conn.session.commit()


def _ask(context):
    return type(context.session).__name__


def _star(*args):
    return type(args[0].session).__name__


@plugin.tool
def db_session(call: ToolCall) -> str:
    """Use db.session, an attribute of another object."""
    return db.session.commit() + ":" + str(call.interrupted)


@plugin.tool
def requests_session(call: ToolCall) -> str:
    """Call requests.session() and read a global named services."""
    return requests.session().commit() + ":" + services["name"] + ":" + str(call.interrupted)


@plugin.tool
def helper_other_value(call: ToolCall) -> str:
    """Pass the call context to a helper that reads session on its other parameter."""
    return _commit(db, call) + ":" + _open(db)


@plugin.tool
def reads_session(call: ToolCall) -> str:
    """Read call.session."""
    return "session: " + type(call.session).__name__


@plugin.tool
def session_via_helper(call: ToolCall) -> str:
    """Pass the call context by keyword to a helper that reads session on it."""
    return _ask(context=call)


@plugin.tool
def session_via_star(call: ToolCall) -> str:
    """Pass the call context to a helper that takes *args and reads session on args[0]."""
    return _star(call)


@plugin.tool
def services_by_getattr(call: ToolCall) -> str:
    """Read the services with getattr and a fixed name."""
    return type(getattr(call, "services")).__name__


@plugin.tool
def hidden_session(call: ToolCall) -> str:
    """Read the session through a built attribute name, which check cannot see."""
    return "session type: " + type(getattr(call, "sess" + "ion")).__name__


def _traced(function):
    @functools.wraps(function)
    def wrapper(*args, **kwargs):
        return function(*args, **kwargs)

    return wrapper


class _Store:
    session = _Session()

    def __init__(self):
        self.services = {"name": "local"}

    def method_own_session(self, call: ToolCall) -> str:
        """Use self.session and self.services on the plugin's own object."""
        return self.session.commit() + ":" + self.services["name"] + ":" + str(call.interrupted)

    def method_reads_session(self, call: ToolCall) -> str:
        """Read call.session in a method."""
        return "session: " + type(call.session).__name__

    def method_reads_services(self, call: ToolCall) -> str:
        """Read call.services in a method that has a string line in column 0."""
        label = """services:
"""
        return label + type(call.services).__name__

    @classmethod
    def class_own_session(cls, call: ToolCall) -> str:
        """Use cls.session in a classmethod."""
        return cls.session.commit() + ":" + str(call.interrupted)

    @classmethod
    def class_reads_session(cls, call: ToolCall) -> str:
        """Read call.session in a classmethod."""
        return "session: " + type(call.session).__name__

    @staticmethod
    def static_reads_session(call: ToolCall) -> str:
        """Read call.session in a staticmethod, which has no self."""
        return "session: " + type(call.session).__name__

    @_traced
    def traced_own_session(self, call: ToolCall) -> str:
        """Use self.session in a decorated method."""
        return self.session.commit() + ":" + str(call.interrupted)

    @_traced
    def traced_reads_services(self, call: ToolCall) -> str:
        """Read call.services in a decorated method."""
        return type(call.services).__name__

    def wrapped_own_session(self, call: ToolCall) -> str:
        """Use self.session in a bound method that a wrapper calls."""
        return self.session.commit() + ":" + str(call.interrupted)

    def wrapped_reads_session(self, call: ToolCall) -> str:
        """Read call.session in a bound method that a wrapper calls."""
        return "session: " + type(call.session).__name__


_store = _Store()
for _tool in (
    _store.method_own_session,
    _store.method_reads_session,
    _store.method_reads_services,
    _Store.class_own_session,
    _Store.class_reads_session,
    _Store.static_reads_session,
    _store.traced_own_session,
    _store.traced_reads_services,
    _traced(_store.wrapped_own_session),
    _traced(_store.wrapped_reads_session),
):
    plugin.tool(_tool)
