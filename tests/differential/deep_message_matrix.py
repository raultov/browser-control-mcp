"""Replies and events nested deep in JSON, asked for by the raw tools.

A browser describes a tree, or a nested value, in JSON nested as deep, and
the protocol clients refused a message of 128 levels or more: its command
took 10 s and failed, its event was lost without a word (#416), and on
Firefox's debugger the actor that sent it answered nothing after it
(raultov/bidi-lite#4). A message is read up to 320 levels deep. Here each
command must give the innermost value, or, past what is read or what the
browser itself sends, fail saying so, and always at once. What a page logs
is in console_matrix.py (`log-deep`), and the outline of a deep page in
tree_matrix.py.

Usage (from the repository root):
    python3 -I tests/differential/deep_message_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only cell]
Exits 1 when a cell fails.
"""

import argparse
import http.server
import os
import re
import sys
import threading
import time

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "tests", "compare"))

from mcp_client import Server  # noqa: E402

# The most a reply may take, in ms: the protocol clients' timeout is 10 s.
LIMIT = 3000
# The innermost value of each tree.
LEAF = "LEAF"
UNREADABLE = "could not be read"


class Page(http.server.BaseHTTPRequestHandler):
    """`/N`: LEAF inside N nested elements."""

    def log_message(self, *args):
        pass

    def do_GET(self):
        depth = int(self.path[1:]) if self.path[1:].isdigit() else 0
        body = "<!doctype html><title>deep</title>" + "<div>" * depth + LEAF + "</div>" * depth
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.end_headers()
        self.wfile.write(body.encode())


def nested(depth):
    """An expression whose value is LEAF inside `depth` nested arrays."""
    return "(() => { let a = ['%s']; for (let i = 1; i < %d; i++) a = [a]; return a })()" % (LEAF, depth)


class Raw:
    """The raw tools of a server on `base`'s pages."""

    def __init__(self, server, base):
        self.server, self.base = server, base

    def open(self, depth):
        self.server.call("navigate", {"url": "%s/%d" % (self.base, depth)})

    def cdp(self, method, **params):
        return self.server.call("send_cdp_command", {"method": method, "params": params})

    def document(self, depth):
        self.open(depth)
        return [self.cdp("DOM.getDocument", depth=-1)]

    def children(self, depth):
        """The event Chrome describes the page's tree in."""
        self.open(depth)
        self.cdp("DOM.enable")
        root = re.search(r'"nodeId":\s*(\d+)', self.cdp("DOM.getDocument", depth=0).text)
        asked = self.cdp("DOM.requestChildNodes", nodeId=int(root.group(1)), depth=-1)
        return [asked, self.server.call("get_custom_events", {"filter_method": "DOM.setChildNodes", "limit": 0})]

    def by_value(self, depth):
        return [self.cdp("Runtime.evaluate", expression=nested(depth), returnByValue=True)]

    def bidi_value(self, depth):
        self.open(0)
        tree = self.server.call("send_bidi_command", {"method": "browsingContext.getTree", "params": {}}).text
        target = {"context": re.search(r'"context": "([^"]+)"', tree).group(1)}
        params = {"expression": nested(depth), "target": target, "awaitPromise": False}
        return [self.server.call("send_bidi_command", {"method": "script.evaluate", "params": params})]

    def environment(self, depth):
        """The scopes of a frame paused inside `depth` functions, asked of
        its actor twice."""
        self.open(0)
        self.server.call("pause_on_exceptions", {"state": "uncaught"})
        code = "(() => { debugger; })()"
        for i in range(depth):
            code = "(() => { let %s%d = 1; return %s })()" % (LEAF, depth - i, code)
        self.server.call("evaluate_js", {"expression": "setTimeout(() => { %s }, 0); 1" % code})
        deadline = time.time() + 5
        while self.server.call("call_stack", {}).is_error and time.time() < deadline:
            time.sleep(0.05)
        try:
            frames = self.server.call("send_rdp_request", {
                "to": "thread", "request_type": "frames", "params": {"start": 0, "count": 1}}).text
            actor = re.search(r'"actor": "([^"]*frame[^"]*)"', frames).group(1)
            ask = {"to": actor, "request_type": "getEnvironment"}
            return [self.server.call("send_rdp_request", ask) for _ in range(2)]
        finally:
            self.server.call("resume", {})


# Each cell: what is asked, how deep, and what its last reply must hold (each
# reply, when it is an error).
CELLS = {
    "chrome": {
        "document": (Raw.document, 80, LEAF),
        "document-past-chrome": (Raw.document, 200, "stack limit exceeded"),
        "children-event": (Raw.children, 80, LEAF),
        "value": (Raw.by_value, 200, LEAF),
    },
    "firefox": {
        "value": (Raw.bidi_value, 100, LEAF),
        "value-past-limit": (Raw.bidi_value, 500, UNREADABLE),
        "environment": (Raw.environment, 130, LEAF + "1"),
        "environment-past-limit": (Raw.environment, 400, UNREADABLE),
    },
}


def problem(replies, wanted):
    """What is wrong with `replies`, or None."""
    refused = wanted not in (LEAF, LEAF + "1")
    for reply in replies:
        if reply.ms > LIMIT:
            return "it took %d ms: %s" % (reply.ms, reply.short(160))
        if reply.is_error != refused:
            return reply.short(200)
    checked = replies if refused else replies[-1:]
    lost = [reply for reply in checked if wanted not in reply.text]
    return "no %s in %s" % (wanted, lost[0].short(160)) if lost else None


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", help="a cell")
    parser.add_argument("--visible", action="store_true")
    args = parser.parse_args()

    httpd = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Page)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    command = [args.bin, "--browser", args.browser, "--tool-groups", "raw,debug"]
    server = Server(command + ([] if args.visible else ["--headless"]), timeout=120)
    raw = Raw(server, "http://127.0.0.1:%d" % httpd.server_port)
    failures = count = 0
    try:
        for name, (ask, depth, wanted) in CELLS[args.browser].items():
            if args.only and args.only != name:
                continue
            count += 1
            try:
                wrong = problem(ask(raw, depth), wanted)
            except Exception as error:  # a cell that cannot run is a failure
                wrong = str(error)[:220]
            failures += bool(wrong)
            print("%s %-22s %s" % ("FAIL" if wrong else "PASS", name, wrong or ""), flush=True)
    finally:
        server.close()
        httpd.shutdown()
    print("Deep message matrix (%s): %d cells, %d failure(s)" % (args.browser, count, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
