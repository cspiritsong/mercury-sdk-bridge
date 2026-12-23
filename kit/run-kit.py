#!/usr/bin/env python3
"""sdk-bridge test kit runner. Runs inside a sealed container (--network none).

For each case in kit/cases: `check` verdicts against case.json, `prepare`, `serve`, then
Mercury's own client (a throwaway test built from a git-archive export of Mercury) lists and
calls the tools through two settings routes, and the SDK TestHost and stock Hermes run the same
calls. A call marked "same" must give the same text on all of them. Then the deliberate breaks,
which must fail, and the mutation breaks, which the comparisons must catch.

Nothing here is Mercury- or bridge-specific except the two `client` commands: point
--engine-test and --gateway-test at another client to test a different route, such as a
future SDK port inside Mercury (see kit/README.md).
"""

import argparse
import hashlib
import http.client
import json
import os
import re
import shutil
import signal
import socket
import subprocess
import sys
import threading
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import reseal  # noqa: E402  the kit's own helper, beside this file
import workdir  # noqa: E402  the kit's own helper, beside this file

VERDICT = re.compile(r"^  (works with limits|works|not proven|refused|needs Mercury)\s+(.+?'[^']*')(?::|$)")
CALL = re.compile(r"^GATE (engine|desktop) call (\d+) (.*)$")
LIST = re.compile(r"GATE (engine|desktop) target=\S+ list (.*)$")
ENGINE = "connector::sdk_bridge_gate::"
GATEWAY = "methods::tests::sdk_bridge_gate::sdk_bridge_gate_settings_add_and_test"
MAX_CONNECTIONS = 32

# Bridge changes that the comparisons must catch: (case, what, old text, new text).
MUTATIONS = [
    ("tool-structured", "result encoding",
     "return json.dumps(result, allow_nan=False, ensure_ascii=False)",
     "return json.dumps(result, allow_nan=False, ensure_ascii=True)"),
    ("tool-context", "call context", 'ToolCall("", task_id=task_id)', 'ToolCall("", task_id="mutant-task")'),
    ("tool-available", "available check", "return lambda: check(None) is True", "return lambda: True"),
    ("tool-env-unnamed", "requires_env", "requires_env=list(tool.requires_env)", "requires_env=[]"),
]

results = []
SINK = None


def record(case, name, ok, detail=""):
    entry = {"case": case, "check": name, "ok": bool(ok), "detail": detail}
    if SINK is not None:
        SINK.append(entry)
        return
    results.append(entry)
    print(f"{'PASS' if ok else 'FAIL'}  {case}: {name}" + (f"  [{detail}]" if detail and not ok else ""), flush=True)


def capture(work):
    """Run `work` with record() writing to a private list. Returns the failed entries."""
    global SINK
    SINK = []
    try:
        work()
    finally:
        failed = [e for e in SINK if not e["ok"]]
        SINK = None
    return failed


def run(cmd, env=None, timeout=300):
    done = subprocess.run(cmd, capture_output=True, text=True, env=env, timeout=timeout)
    return done.returncode, done.stdout, done.stderr


def verdicts(text):
    found = {}
    for line in text.splitlines():
        match = VERDICT.match(line)
        if match:
            found[match.group(2)] = match.group(1)
    return found


def wait_port(port, seconds=30, proc=None):
    end = time.time() + seconds
    while time.time() < end:
        with socket.socket() as probe:
            if probe.connect_ex(("127.0.0.1", port)) == 0:
                return True
        if proc is not None and proc.poll() is not None:
            return False
        time.sleep(0.2)
    return False


def wait_until(test, seconds):
    end = time.time() + seconds
    while time.time() < end:
        if test():
            return True
        time.sleep(0.2)
    return test()


def processes(*needles):
    found = []
    for pid in os.listdir("/proc"):
        if not pid.isdigit():
            continue
        try:
            cmdline = Path(f"/proc/{pid}/cmdline").read_bytes().replace(b"\0", b" ").decode(errors="replace")
            state = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()[0]
        except (OSError, IndexError):
            continue
        if state != "Z" and all(n in cmdline for n in needles):
            found.append((pid, cmdline))
    return found


def host_processes(marker):
    return [pid for pid, cmd in processes("serve", marker) if "sdk-bridge" not in cmd.split(" ")[0]]


def tree_prints(root):
    return {p.relative_to(root).as_posix(): hashlib.sha256(p.read_bytes()).hexdigest()
            for p in sorted(root.rglob("*")) if p.is_file() and "__pycache__" not in p.parts}


def serve_env(spec):
    return dict(os.environ, **spec.get("env", {}), **spec.get("serve_env", {}))


def pass_flags(spec):
    return [word for name in spec.get("pass_env", []) for word in ("--pass-env", name)]


class Serve:
    def __init__(self, a, out, env, log, extra=()):
        self.out = out
        self.log = log
        manifest = json.loads((out / "sdk-bridge.json").read_text())
        self.port = manifest["port"]
        self.url = f"http://127.0.0.1:{self.port}/mcp"
        self.token_file = out / "token"
        self.out_file, self.err_file = Path(f"{log}.stdout"), Path(f"{log}.stderr")
        self.stdout = open(self.out_file, "w")
        self.stderr = open(self.err_file, "w")
        self.proc = subprocess.Popen([a.bridge, "serve", str(out), *extra], stdout=self.stdout, stderr=self.stderr, env=env)
        self.up = wait_port(self.port, proc=self.proc)

    def printed(self):
        return self.out_file.read_text()

    def stop(self):
        if self.proc.poll() is None:
            self.proc.send_signal(signal.SIGINT)
            try:
                self.proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait()
        if not self.stdout.closed:
            self.stdout.close()
            self.stderr.close()


def serve_refuses(a, folder, words, env=None):
    """Start serve on a folder that it must refuse. Returns (refused with the words, detail)."""
    proc = subprocess.Popen([a.bridge, "serve", str(folder)], stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                            text=True, env=env)
    try:
        out, err = proc.communicate(timeout=20)
    except subprocess.TimeoutExpired:
        proc.send_signal(signal.SIGINT)
        try:
            out, err = proc.communicate(timeout=10)
        except subprocess.TimeoutExpired:
            proc.kill()
            out, err = proc.communicate()
        return False, "serve started instead of refusing: " + err[-200:]
    return proc.returncode != 0 and all(w in err for w in words), err[-300:]


def client(a, test, serve, calls, extra_env=None):
    env = dict(os.environ, SDK_BRIDGE_URL=serve.url, SDK_BRIDGE_TOKEN_FILE=str(serve.token_file),
               SDK_BRIDGE_CALLS=json.dumps([{"tool": c["tool"], "args": c["args"]} for c in calls]))
    env.update(extra_env or {})
    return run([a.engine_test, test, "--exact", "--nocapture", "--test-threads=1"], env=env, timeout=600)


def parse_client(stdout):
    listed, calls = {}, {}
    for line in stdout.splitlines():
        if (m := LIST.search(line)):
            listed[m.group(1)] = json.loads(m.group(2))
        elif (m := CALL.match(line)):
            calls[(m.group(1), int(m.group(2)))] = m.group(3)
    return listed, calls


def testhost(a, case_dir):
    env = dict(os.environ, PYTHONPATH=a.pypath, PYTHONDONTWRITEBYTECODE="1")
    code, out, err = run([a.py, "-s", str(Path(a.kit) / "testhost.py"), str(case_dir)], env=env)
    if code != 0:
        return None, err[-800:]
    return json.loads(out.strip().splitlines()[-1]), ""


def stockhost(a, case_dir, work):
    """Control 2: stock Hermes' own plugin loader and tool registry (kit/stockhost.py)."""
    if not a.stock:
        return None, "no --stock checkout given"
    home = work / case_dir.name / "stock-home"
    shutil.rmtree(home, ignore_errors=True)
    env = dict(os.environ, PYTHONPATH=a.stock_pypath, PYTHONDONTWRITEBYTECODE="1")
    code, out, err = run([a.py, "-s", str(Path(a.kit) / "stockhost.py"), str(case_dir), "--stock", a.stock,
                          "--home", str(home)], env=env)
    (work / f"{case_dir.name}.stock.stderr").write_text(err)
    if code != 0 or not out.strip():
        return None, err[-800:]
    (work / f"{case_dir.name}.stock.json").write_text(out)
    return json.loads(out.strip().splitlines()[-1]), ""


def stock_load(name, spec, stock):
    """Stock Hermes for a case that sdk-bridge does not serve."""
    if name == "register-legacy":
        record(name, "stock Hermes loads the register(ctx) plugin (sdk-bridge does not serve it)",
               stock["loaded"], str(stock))
    elif not spec["check"]:
        record(name, "stock Hermes also refuses to load the plugin", not stock["loaded"] and bool(stock["error"]), str(stock))


def compare_stock(name, spec, listed, calls, stock, route):
    """The standard: the same plugin in stock Hermes gives the same tool result as Mercury."""
    offered = sorted(t for t, ok in stock["available"].items() if ok is True)
    want = sorted(spec.get("stock_listed", spec.get("testhost_listed", spec["listed"])))
    record(name, f"{route}: stock Hermes loads the plugin and offers the expected tools", stock["loaded"] and offered == want,
           f"{stock['available']} vs {want}")
    for index, call in enumerate(spec["calls"]):
        raw = calls.get((route, index), "MISSING")
        theirs = stock["calls"][index] if index < len(stock["calls"]) else {}
        if raw.startswith("ERROR") or raw == "MISSING" or "text" not in theirs:
            record(name, f"{route}: call {index} {call['tool']} answered on both hosts", False, f"mercury={raw[:200]} stock={theirs}")
            continue
        text = json.loads(raw)["content"][0]["text"]
        kind = call.get("stock", "same" if call["same"] else "limit")
        if kind == "same":
            record(name, f"{route}: call {index} {call['tool']} same as stock Hermes", theirs["text"] == text,
                   f"mercury={text!r} stock={theirs['text']!r}")
        elif kind == "differs":
            # A stated difference: both refuse, both say the tool was not invoked, the words differ.
            both = all("NOT invoked" in t and '"error_type": "invalid_arguments"' in t for t in (text, theirs["text"]))
            record(name, f"{route}: call {index} {call['tool']} stated difference: both refuse, with different words",
                   both and text != theirs["text"] and call["stock_has"] in theirs["text"],
                   f"mercury={text!r} stock={theirs['text']!r}")
        else:
            ok = '"error"' not in theirs["text"] and call["mercury_error"] in text
            record(name, f"{route}: call {index} {call['tool']} stated limit: stock Hermes answers, Mercury reports an error",
                   ok, f"mercury={text!r} stock={theirs['text']!r}")


def compare_calls(name, spec, listed, calls, control, route):
    want_list = sorted(("sdk__" if route == "engine" else "mcp__") + t for t in spec["listed"])
    record(name, f"{route}: Mercury lists exactly the offered tools", sorted(listed.get(route, [])) == want_list,
           f"{listed.get(route)} vs {want_list}")
    for index, call in enumerate(spec["calls"]):
        raw = calls.get((route, index), "MISSING")
        if raw.startswith("ERROR") or raw == "MISSING":
            record(name, f"{route}: call {index} {call['tool']} answered", False, raw[:300])
            continue
        result = json.loads(raw)
        text = result["content"][0]["text"]
        stock = control["calls"][index]
        if call["same"]:
            same = stock.get("text") == text
            record(name, f"{route}: call {index} {call['tool']} same as TestHost", same,
                   f"mercury={text!r} testhost={stock!r}")
            is_error = isinstance(json.loads(text), dict) and "error" in json.loads(text) if text.startswith("{") else False
            record(name, f"{route}: call {index} isError matches the text", result.get("isError") == is_error,
                   f"isError={result.get('isError')}")
        else:
            ok = result.get("isError") is True and call["mercury_error"] in text and "text" in stock
            record(name, f"{route}: call {index} {call['tool']} is the stated limit (Mercury reports an error)", ok,
                   f"mercury={text!r} testhost={stock!r}")


def raw_request(port, method, path, headers, body=b"", timeout=10):
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=timeout)
    try:
        conn.putrequest(method, path, skip_host=True, skip_accept_encoding=True)
        for key, value in headers.items():
            conn.putheader(key, value)
        if body or method == "POST":
            conn.putheader("Content-Length", str(len(body)))
        conn.endheaders()
        if body:
            conn.send(body)
        response = conn.getresponse()
        data = response.read()
        return response.status, data
    except (ConnectionResetError, BrokenPipeError):
        # The server answered and closed before it read the whole body.
        return "closed", b""
    except (socket.timeout, TimeoutError):
        return "timeout", b""
    except OSError as error:
        # For example, nothing listens on the port.
        return f"no connection ({type(error).__name__})", b""
    finally:
        conn.close()


def good_headers(serve):
    token = serve.token_file.read_text().strip()
    return {"Host": f"127.0.0.1:{serve.port}", "Authorization": f"Bearer {token}", "Content-Type": "application/json"}


def rpc(serve, method, params, timeout=10):
    body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).encode()
    status, data = raw_request(serve.port, "POST", "/mcp", good_headers(serve), body, timeout)
    return status, data.decode(errors="replace")


def slow_client_breaks(name, serve):
    """A local process without the token must not stall the server."""
    good = good_headers(serve)
    ping = json.dumps({"jsonrpc": "2.0", "id": 1, "method": "ping"}).encode()
    silent = socket.create_connection(("127.0.0.1", serve.port))
    silent.sendall(b"POST /mcp HTTP/1.1\r\n")
    time.sleep(0.3)
    started = time.time()
    status, _ = raw_request(serve.port, "POST", "/mcp", good, ping, timeout=10)
    took = time.time() - started
    silent.close()
    record(name, "break: a silent half-sent request does not stall a good request", status == 200 and took < 3,
           f"{status} after {took:.1f}s")

    drip = socket.create_connection(("127.0.0.1", serve.port))
    drip.settimeout(0.5)
    started, closed = time.time(), False
    while time.time() - started < 15 and not closed:
        try:
            drip.sendall(b"X")
            drip.recv(4096)  # an answer (408) or the end of the stream: the server let go
            closed = True
        except socket.timeout:
            continue
        except OSError:
            closed = True
    took = time.time() - started
    drip.close()
    record(name, "break: a client that sends one byte at a time is cut off by the deadline", closed and took < 10,
           f"closed={closed} after {took:.1f}s")

    early = socket.create_connection(("127.0.0.1", serve.port))
    early.settimeout(3)
    early.sendall((f"POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{serve.port}\r\nAuthorization: Bearer {'0' * 64}\r\n"
                   "Content-Length: 100000\r\n\r\n").encode())
    try:
        first = early.recv(64)
    except (socket.timeout, OSError):
        first = b""
    early.close()
    record(name, "break: a wrong token is refused before the body is read (401 at once)", first.startswith(b"HTTP/1.1 401"),
           repr(first[:40]))

    many = [socket.create_connection(("127.0.0.1", serve.port)) for _ in range(MAX_CONNECTIONS + 8)]
    time.sleep(0.8)
    busy = 0
    for conn in many:
        conn.settimeout(0.2)
        try:
            busy += conn.recv(64).startswith(b"HTTP/1.1 503")
        except (socket.timeout, OSError):
            pass
    for conn in many:
        conn.close()
    time.sleep(0.5)
    status, _ = raw_request(serve.port, "POST", "/mcp", good, ping, timeout=10)
    record(name, f"break: more than {MAX_CONNECTIONS} open connections get 503, and the server answers after",
           busy >= 8 and status == 200, f"busy={busy} then {status}")


def safety_breaks(name, serve):
    token = serve.token_file.read_text().strip()
    good = good_headers(serve)
    ping = json.dumps({"jsonrpc": "2.0", "id": 1, "method": "ping"}).encode()
    status, _ = raw_request(serve.port, "POST", "/mcp", good, ping)
    record(name, "control: a good request is answered (200)", status == 200, str(status))
    status, _ = raw_request(serve.port, "POST", "/mcp", {**good, "Authorization": "Bearer " + "0" * 64}, ping)
    record(name, "break: wrong token is refused (401)", status == 401, str(status))
    status, _ = raw_request(serve.port, "POST", "/mcp", {k: v for k, v in good.items() if k != "Authorization"}, ping)
    record(name, "break: no token is refused (401)", status == 401, str(status))
    status, _ = raw_request(serve.port, "POST", "/mcp", {**good, "Origin": "http://example.invalid"}, ping)
    record(name, "break: browser Origin is refused (403)", status == 403, str(status))
    status, _ = raw_request(serve.port, "POST", "/mcp", {**good, "Host": "example.invalid"}, ping)
    record(name, "break: foreign Host header is refused (403)", status == 403, str(status))
    status, _ = raw_request(serve.port, "POST", "/mcp", good, b"x" * (1024 * 1024 + 1))
    time.sleep(0.5)
    logged = "413 request body is larger than 1 MiB" in serve.err_file.read_text()
    record(name, "break: body over 1 MiB is refused (413)", status in (413, "closed") and logged, f"{status} logged={logged}")
    status, _ = raw_request(serve.port, "GET", "/mcp", good)
    record(name, "break: GET is refused (405)", status == 405, str(status))
    hook = json.dumps({"jsonrpc": "2.0", "id": 2, "method": "hermes/hook", "params": {}}).encode()
    status, data = raw_request(serve.port, "POST", "/mcp", good, hook)
    record(name, "break: a non-tool method is refused (-32601)", status == 200 and json.loads(data)["error"]["code"] == -32601, data[:200].decode(errors="replace"))
    hello = json.dumps({"jsonrpc": "2.0", "id": 3, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}}).encode()
    status, data = raw_request(serve.port, "POST", "/mcp", good, hello)
    caps = json.loads(data)["result"]["capabilities"] if status == 200 else None
    record(name, "control: the server declares only the tools capability", caps == {"tools": {"listChanged": False}}, str(caps))
    answer = json.dumps({"jsonrpc": "2.0", "id": 9, "result": {}}).encode()
    status, data = raw_request(serve.port, "POST", "/mcp", good, answer)
    record(name, "a JSON-RPC response from the client is accepted with 202", status == 202 and not data, f"{status} {data[:80]!r}")
    record(name, "serve does not print the token", token not in serve.printed() and token not in
           serve.err_file.read_text())
    slow_client_breaks(name, serve)


def prepare(a, case_dir, out, tools_only=False, wheels=None, host=None):
    cmd = [a.bridge, "prepare", str(case_dir / "plugin"), "--sdk", a.sdk, "--host", host or a.host, "--out", str(out),
           "--wheels", wheels or a.wheels]
    if tools_only:
        cmd.append("--tools-only")
    return run(cmd)


def env_checks(name, spec, serve):
    """A variable that the user did not name with --pass-env never reaches the plugin."""
    if spec.get("absent"):
        texts = [rpc(serve, "tools/call", {"name": tool, "arguments": {}})[1] for tool in spec["raw_calls"]]
        leaked = [value for value in spec["absent"] if any(value in text for text in texts)]
        record(name, "a variable that the user did not name never reaches the plugin", not leaked and all(texts),
               f"leaked={leaked} answers={[t[:120] for t in texts]}")
    for variable in spec.get("not_passed", []):
        shown = re.search(r"^Not passed.*\b" + re.escape(variable) + r"\b", serve.printed(), re.M)
        record(name, f"serve shows, before the plugin starts, that {variable} is asked for and not passed", bool(shown),
               serve.printed()[-300:])
        command = re.search(r"^  sdk-bridge serve .*--pass-env " + re.escape(variable) + r"\b", serve.printed(), re.M)
        record(name, f"serve prints the serve command with --pass-env {variable} for the tool that is not offered", bool(command),
               serve.printed()[:500])


def process_checks(name, serve, target):
    """Every process of the plugin stops with serve, also during a busy call."""
    marker = str(target / "plugin")
    children = "kit-child:" + str(target / "plugin" / "sdk_plugin")
    record(name, "the plugin's child processes run while serve runs", bool(processes(children)), str(processes(children)))

    def hold():
        try:
            rpc(serve, "tools/call", {"name": "busy", "arguments": {}}, timeout=40)
        except OSError:
            pass

    holder = threading.Thread(target=hold, daemon=True)
    holder.start()
    time.sleep(2)
    # While the busy call holds the plugin, requests that need no plugin call must still be
    # answered, and each must free its connection: more than 32 in a row, all 200.
    answers = [rpc(serve, "ping", {}, timeout=5)[0] for _ in range(40)]
    record(name, "during a busy call, 40 pings in a row are all answered (no connection waits for the plugin)",
           answers.count(200) == 40, f"{sorted(set(map(str, answers)))} ok={answers.count(200)}")
    started = time.time()
    serve.stop()
    took = time.time() - started
    gone = wait_until(lambda: not host_processes(marker) and not processes(children), 8)
    record(name, "serve stops during a busy call, and the host and every child process stop within 8 s",
           gone and took < 10, f"stop took {took:.1f}s host={host_processes(marker)} children={processes(children)}")


def run_case(a, case_dir, work, stocks):
    name = case_dir.name
    spec = json.loads((case_dir / "case.json").read_text())
    original = tree_prints(case_dir / "plugin")
    code, out, err = run([a.bridge, "check", str(case_dir / "plugin"), "--sdk", a.sdk, "--host", a.host, "--wheels", a.wheels])
    (work / f"{name}.check.txt").write_text(out + err)
    found = verdicts(out)
    # Mercury's own host can answer differently by version (PR #787 refuses a whole plugin that
    # calls an unsupported registrar). A case can name the expected verdicts per host label.
    expected = spec.get("check_by_host", {}).get(a.label, spec["check"])
    record(name, f"check verdicts match case.json ({a.label} host)", code == 0 and found == expected, f"rc={code} found={found} err={err[-300:]}")
    for key, error in spec.get("reasons", {}).items():
        line = next((l for l in out.splitlines() if f"{key}:" in l), "")
        record(name, f"check names the right error for {key}: {error}", error in line, line[-300:])
    if not spec["check"]:
        record(name, "check names the problem", "Problem:" in out, out[-300:])
    if name == "register-legacy":
        record(name, "check does not claim that Mercury installs register(ctx) plugins itself",
               "installs these itself" not in out and "installs register(ctx) plugins itself" not in out, out[-300:])
    stock, why = stockhost(a, case_dir, work)
    stocks[name] = stock
    if a.stock:
        record(name, "stock Hermes ran the case", stock is not None, why)
    target = work / name / "out"
    target.parent.mkdir(parents=True, exist_ok=True)
    mode = spec["prepare"]
    if mode == "refused":
        if stock is not None:
            stock_load(name, spec, stock)
        code, out, err = prepare(a, case_dir, target)
        record(name, "prepare refuses", code != 0 and not target.exists(), err[-300:])
        if name == "register-legacy":
            record(name, "prepare does not claim that Mercury installs register(ctx) plugins itself",
                   "installs register(ctx) plugins itself" not in err, err[-300:])
        return None
    if mode == "tools-only":
        code, out, err = prepare(a, case_dir, target)
        record(name, "prepare refuses without --tools-only", code != 0 and "--tools-only" in err and not target.exists(), err[-300:])
        code, out, err = prepare(a, case_dir, target, tools_only=True)
        record(name, "prepare --tools-only prepares and lists what is left out", code == 0 and "Left out" in out, (out + err)[-400:])
    else:
        code, out, err = prepare(a, case_dir, target)
        record(name, "prepare succeeds", code == 0, (out + err)[-400:])
    (work / f"{name}.prepare.txt").write_text(out + err)
    if code != 0:
        return None
    asked = spec.get("pass_env", []) + spec.get("not_passed", [])
    if asked:
        want = f"Next: sdk-bridge serve {target}" + "".join(f" --pass-env {n}" for n in asked)
        record(name, "prepare's Next line names --pass-env for each variable that the tools ask for",
               any(line.endswith(want) for line in out.splitlines()), out[-300:])
    mode_bits = (target / "token").stat().st_mode & 0o777
    record(name, "the token file is owner-only (600)", mode_bits == 0o600, oct(mode_bits))

    serve = Serve(a, target, serve_env(spec), work / f"{name}.serve", pass_flags(spec))
    record(name, "serve starts and listens on 127.0.0.1", serve.up, serve.err_file.read_text()[-300:] if not serve.up else "")
    if not serve.up:
        serve.stop()
        return None
    count = re.search(r"^sdk-bridge offers (\d+) tool\(s\) to Mercury now: ", serve.printed(), re.M)
    record(name, "serve counts only the tools that Mercury's host offers", bool(count) and int(count.group(1)) == len(spec["listed"]),
           serve.printed()[:300])
    control, why = testhost(a, case_dir)
    record(name, "TestHost ran the case", control is not None, why)
    if control is not None:
        offered = sorted(t for t, ok in control["available"].items() if ok is True)
        record(name, "TestHost offers the same tools", offered == sorted(spec.get("testhost_listed", spec["listed"])), str(control["available"]))
        _, engine_out, engine_err = client(a, ENGINE + "sdk_bridge_gate_engine_lists_and_calls", serve, spec["calls"])
        _, desk_out, _ = client(a, ENGINE + "sdk_bridge_gate_engine_desktop_card_route", serve, spec["calls"])
        (work / f"{name}.mercury.txt").write_text(engine_out + engine_err + desk_out)
        listed, calls = parse_client(engine_out + desk_out)
        compare_calls(name, spec, listed, calls, control, "engine")
        compare_calls(name, spec, listed, calls, control, "desktop")
        if stock is not None:
            compare_stock(name, spec, listed, calls, stock, "engine")
            compare_stock(name, spec, listed, calls, stock, "desktop")
    env_checks(name, spec, serve)
    if spec.get("logs_tool_error"):
        logged = serve.err_file.read_text()
        record(name, "the serve log names a tool call that reported an error (not a bare 200)",
               "200 tools/call: the tool reported an error" in logged, logged[-400:])
    if name == "tool-plain":
        safety_breaks(name, serve)
        code, out, _ = client(a, ENGINE + "sdk_bridge_gate_engine_refuses_a_wrong_token", serve, spec["calls"])
        record(name, "break: Mercury's client with a wrong token does not connect", code == 0 and "failed=true" in out, out[-300:])
        env = dict(os.environ, SDK_BRIDGE_URL=serve.url, SDK_BRIDGE_TOKEN_FILE=str(serve.token_file))
        code, out, err = run([a.gateway_test, GATEWAY, "--exact", "--nocapture", "--test-threads=1"], env=env, timeout=600)
        (work / f"{name}.gateway.txt").write_text(out + err)
        record(name, "Mercury settings (mcp.servers.add + test) accept the address and token; a wrong token fails", code == 0, (out + err)[-400:])
    marker = str(target / "plugin")
    record(name, "the Python host runs while serve runs", bool(host_processes(marker)))
    if name == "tool-process":
        process_checks(name, serve, target)
    serve.stop()
    gone = wait_until(lambda: not host_processes(marker), 5)
    record(name, "the Python host stops when serve stops", gone, str(host_processes(marker)))
    record(name, "the original plugin is unchanged, and the copy holds the same files",
           tree_prints(case_dir / "plugin") == original and tree_prints(target / "plugin" / "sdk_plugin") == original)
    if name == "tool-plain":
        code, out, _ = client(a, ENGINE + "sdk_bridge_gate_engine_lists_and_calls", serve, spec["calls"])
        record(name, "break: with the bridge off, Mercury's client fails", code != 0, out[-200:])
    return target


def break_changed_file(a, name, target, work):
    copy = work / name / "changed"
    shutil.copytree(target, copy)
    with open(copy / "plugin" / "sdk_plugin" / "__init__.py", "a") as handle:
        handle.write("# changed after prepare\n")
    ok, detail = serve_refuses(a, copy, ["Files changed"])
    record(name, "break: a file changed after prepare stops serve", ok, detail)
    shutil.rmtree(copy)

    copy = work / name / "forged"
    shutil.copytree(target, copy)
    reseal.forge(copy, "plugin/sdk_plugin/__init__.py")
    ok, detail = serve_refuses(a, copy, ["seal"])
    record(name, "break: a changed file whose record in sdk-bridge.json was edited to match (no key) stops serve", ok, detail)
    shutil.rmtree(copy)

    copy = work / name / "loose-token"
    shutil.copytree(target, copy)
    (copy / "token").chmod(0o644)
    ok, detail = serve_refuses(a, copy, ["chmod 600"])
    record(name, "break: a token file others can read stops serve", ok, detail)
    shutil.rmtree(copy)
    break_permissions(a, name, target, work)


def break_permissions(a, name, target, work):
    """serve starts only when nobody else can change the prepared files: a prepared folder that
    other users can open, a folder under packages/ that the group can write, a file under
    plugin/ that the group can write, and a prepared folder named through a symbolic link."""
    copy = work / name / "open-root"
    shutil.copytree(target, copy)
    copy.chmod(0o755)
    ok, detail = serve_refuses(a, copy, ["chmod 700"])
    record(name, "break: a prepared folder that other users can open (755) stops serve", ok, detail)
    shutil.rmtree(copy)

    copy = work / name / "group-dir"
    shutil.copytree(target, copy)
    (copy / "packages" / "hermes_sdk").chmod(0o775)
    ok, detail = serve_refuses(a, copy, ["can change"])
    record(name, "break: a folder under packages/ that the group can write stops serve", ok, detail)
    shutil.rmtree(copy)

    copy = work / name / "group-file"
    shutil.copytree(target, copy)
    path = copy / "plugin" / "sdk_plugin" / "__init__.py"
    path.chmod(path.stat().st_mode | 0o020)
    ok, detail = serve_refuses(a, copy, ["can change"])
    record(name, "break: a file under plugin/ that the group can write stops serve (before the fingerprint)", ok, detail)
    shutil.rmtree(copy)

    link = work / name / "linked"
    link.symlink_to(target)
    ok, detail = serve_refuses(a, link, ["symbolic link"])
    record(name, "break: a prepared folder named through a symbolic link stops serve", ok, detail)
    link.unlink()

    modes = sorted({oct(p.stat().st_mode & 0o022) for sub in ("plugin", "packages") for p in [target / sub, *(target / sub).rglob("*")]})
    record(name, "prepare leaves nothing under plugin/ or packages/ that the group or others can write",
           modes == ["0o0"], str(modes))


def break_new_token(a, name, target, work):
    """serve --new-token writes a new token; the old one stops working."""
    copy = work / name / "new-token"
    shutil.copytree(target, copy)
    old = (copy / "token").read_text().strip()
    serve = Serve(a, copy, dict(os.environ), work / f"{name}.new-token", ["--new-token"])
    new = (copy / "token").read_text().strip()
    ping = json.dumps({"jsonrpc": "2.0", "id": 1, "method": "ping"}).encode()
    headers = {"Host": f"127.0.0.1:{serve.port}", "Content-Type": "application/json"}
    with_old, _ = raw_request(serve.port, "POST", "/mcp", {**headers, "Authorization": f"Bearer {old}"}, ping)
    with_new, _ = raw_request(serve.port, "POST", "/mcp", {**headers, "Authorization": f"Bearer {new}"}, ping)
    serve.stop()
    record(name, "serve --new-token replaces the token: the old one gets 401, the new one 200",
           serve.up and new != old and len(new) == 64 and with_old == 401 and with_new == 200, f"{with_old} {with_new}")
    shutil.rmtree(copy)


def break_no_pydantic(a, case_dir, work):
    wheels = work / "wheels-without-pydantic"
    wheels.mkdir(exist_ok=True)
    for wheel in Path(a.wheels).glob("*.whl"):
        if not wheel.name.startswith("pydantic"):
            shutil.copy(wheel, wheels / wheel.name)
    target = work / case_dir.name / "no-pydantic"
    code, out, err = prepare(a, case_dir, target, wheels=str(wheels))
    record(case_dir.name, "break: without pydantic, prepare refuses and names it", code != 0 and "pydantic" in err and not target.exists(), err[-300:])


def break_install_args(a, case_dir, work):
    """With --wheels, Mercury's install never looks at a package index; without, it gets hash pins."""
    fake_dir = work / "fake-host"
    fake_dir.mkdir(exist_ok=True)
    fake = fake_dir / "mercury-python-host"
    shutil.copy(Path(a.kit) / "fake-host.sh", fake)
    fake.chmod(0o755)
    argv = {}
    for label, extra in (("wheels", ["--wheels", a.wheels]), ("network", [])):
        record_file = fake_dir / "argv-install.txt"
        record_file.unlink(missing_ok=True)
        target = work / case_dir.name / f"fake-{label}"
        run([a.bridge, "prepare", str(case_dir / "plugin"), "--sdk", a.sdk, "--host", str(fake), "--out", str(target), *extra])
        argv[label] = record_file.read_text().splitlines() if record_file.exists() else []
    record(case_dir.name, "with --wheels, Mercury's install gets --no-index (no package index, no network)",
           "--no-index" in argv["wheels"], str(argv["wheels"][:6]))
    record(case_dir.name, "without --wheels, Mercury's install gets --require-hashes and a pinned requirements file",
           "--require-hashes" in argv["network"] and "-r" in argv["network"], str(argv["network"][:6]))
    check = work / "pin-check"
    shutil.rmtree(check, ignore_errors=True)
    (check / "home" / "tmp").mkdir(parents=True)
    env = {"PATH": os.environ.get("PATH", "/usr/bin:/bin"), "HOME": str(check / "home"),
           "TMPDIR": str(check / "home" / "tmp"), "PIP_CONFIG_FILE": "/dev/null"}
    code, out, err = run([a.host, "install", str(check / "packages"), "--no-index", "--find-links", a.wheels,
                          "--require-hashes", "-r", a.requirements], env=env)
    record(case_dir.name, "the pinned pydantic hashes match the wheel files (offline install with --require-hashes)",
           code == 0, (out + err)[-300:])


def break_named_not_set(a, target, work):
    """serve --pass-env NAME when NAME is not set: serve must say that it is not set, and must not
    tell the user to add a --pass-env that is already there."""
    env = {k: v for k, v in os.environ.items() if k != "KIT_DEMO_VALUE"}
    serve = Serve(a, target, env, work / "tool-env.named-not-set", ["--pass-env", "KIT_DEMO_VALUE"])
    wait_until(lambda: "Type this into Mercury" in serve.printed(), 10)
    printed = serve.printed()
    serve.stop()
    lines = [l for l in printed.splitlines() if "KIT_DEMO_VALUE" in l]
    record("tool-env", "serve --pass-env KIT_DEMO_VALUE without the variable set says that it is not set",
           serve.up and any("not set" in l for l in lines), printed[:600])
    record("tool-env", "... and does not call it 'not passed' or print a command that adds --pass-env again",
           serve.up and not any("not passed" in l for l in lines) and "To pass them" not in printed, printed[:600])


def break_host_name(a, case_dir, work):
    """--host takes the name of mercury-python-host when it is on PATH, as a shell would."""
    bindir = work / "host-on-path"
    bindir.mkdir(exist_ok=True)
    link = bindir / "mercury-python-host"
    if not link.exists():
        link.symlink_to(Path(a.host).resolve())
    env = dict(os.environ, PATH=f"{bindir}:{os.environ.get('PATH', '/usr/bin:/bin')}")
    spec = json.loads((case_dir / "case.json").read_text())
    code, out, err = run([a.bridge, "check", str(case_dir / "plugin"), "--sdk", a.sdk, "--host", "mercury-python-host",
                          "--wheels", a.wheels], env=env)
    record(case_dir.name, "check finds --host mercury-python-host by its name on PATH",
           code == 0 and verdicts(out) == spec["check"], (out + err)[-300:])


def break_mutation(a, case_dir, target, work, stock, what, old, new):
    """A changed bridge (re-sealed with the key, so serve starts) must fail the comparisons."""
    name = case_dir.name
    spec = json.loads((case_dir / "case.json").read_text())
    slug = re.sub(r"[^a-z]+", "-", what)
    copy = work / name / f"mutant-{slug}"
    shutil.copytree(target, copy)
    bridge = copy / "plugin" / "__init__.py"
    text = bridge.read_text()
    mutated = text.replace(old, new)
    if mutated == text:
        record(name, f"mutation ({what}): the bridge text was found to mutate", False)
        return
    bridge.write_text(mutated)
    reseal.reseal(copy)
    serve = Serve(a, copy, serve_env(spec), work / f"{name}.mutant-{slug}", pass_flags(spec))
    if not serve.up:
        serve.stop()
        record(name, f"mutation ({what}): the re-sealed mutant serves", False, serve.err_file.read_text()[-300:])
        return
    control, _ = testhost(a, case_dir)
    _, out, _ = client(a, ENGINE + "sdk_bridge_gate_engine_lists_and_calls", serve, spec["calls"])
    serve.stop()
    listed, calls = parse_client(out)
    by_testhost = capture(lambda: compare_calls(name, spec, listed, calls, control, "engine")) if control else []
    by_stock = capture(lambda: compare_stock(name, spec, listed, calls, stock, "engine")) if stock else []
    detail = f"testhost failures={len(by_testhost)} stock failures={len(by_stock)}"
    if what == "result encoding":
        record(name, "mutation: a bridge with a different encoding fails the TestHost comparison", by_testhost, detail)
        if a.stock:
            record(name, "mutation: a bridge with a different encoding fails the stock Hermes comparison", by_stock, detail)
    else:
        record(name, f"mutation ({what}): a changed bridge fails the kit comparison", by_testhost or by_stock, detail)
    shutil.rmtree(copy)


def main():
    p = argparse.ArgumentParser()
    for flag in ("bridge", "host", "sdk", "wheels", "py", "pypath", "engine-test", "gateway-test", "kit", "work", "label"):
        p.add_argument("--" + flag, required=True)
    p.add_argument("--stock", default="", help="a stock Hermes checkout: also compare with stock Hermes (kit/stockhost.py)")
    p.add_argument("--stock-pypath", default="", help="PYTHONPATH with the Hermes dependencies, for --stock")
    p.add_argument("--requirements", default="", help="sdk-bridge's pinned requirements file (src/py/pydantic-requirements.txt)")
    p.add_argument("--only", default="", help="comma-separated case names; the default is every case")
    a = p.parse_args()
    if not a.requirements:
        a.requirements = str(Path(a.kit).resolve().parent / "src" / "py" / "pydantic-requirements.txt")
    work = workdir.fresh(a.work, "--work")
    # sdk-bridge keeps its seal key here (outside every prepared folder). sdk-bridge creates it.
    os.environ["SDK_BRIDGE_STATE"] = str(work / "state")
    only = {n for n in a.only.split(",") if n}
    cases = sorted(d for d in (Path(a.kit) / "cases").iterdir() if d.is_dir() and (not only or d.name in only))
    prepared, stocks = {}, {}
    for case_dir in cases:
        target = run_case(a, case_dir, work, stocks)
        if target is not None:
            prepared[case_dir.name] = (case_dir, target)
    if "tool-plain" in prepared:
        case_dir, target = prepared["tool-plain"]
        break_changed_file(a, "tool-plain", target, work)
        break_new_token(a, "tool-plain", target, work)
        break_no_pydantic(a, case_dir, work)
        break_install_args(a, case_dir, work)
        break_host_name(a, case_dir, work)
    if "tool-env" in prepared:
        break_named_not_set(a, prepared["tool-env"][1], work)
    for case, what, old, new in MUTATIONS:
        if case in prepared:
            break_mutation(a, *prepared[case], work, stocks.get(case), what, old, new)
    passed = sum(r["ok"] for r in results)
    print(f"\nKIT {a.label}: {passed} of {len(results)} checks passed; {len(cases)} cases")
    with open(work / "results.jsonl", "w") as handle:
        for r in results:
            handle.write(json.dumps(r, ensure_ascii=False) + "\n")
    sys.exit(0 if passed == len(results) else 1)


main()
