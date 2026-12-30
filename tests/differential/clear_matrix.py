"""What get_network_logs `clear` removes, on one browser.

`clear` removes the entries a call returns, and nothing else: whatever
the filters, the next call must list exactly what the call before the
clear listed, less what the clear returned. An early release emptied
everything whatever the filters; #337 found the opposite: a clear with
`ws_direction_filter` returned a closed socket's `closed` line but kept
it while frames of the other direction were left, so it was listed, and
returned, again. Each cell runs one or more clearing calls with its
filters on the same page: two navigations, scripts, a fetch, a socket
the page closes after two echoes, one it leaves open and one open too on
which nothing is said (only `include_details` lists it, #383), and one of the
page before; after each, the listing must be the one before it less what the
clear returned, and what it returned must have been listed. One of the
current navigation returns all of the page shown and nothing of the one
before (#436: its socket was returned, and removed).

Usage (from the repository root):
    python3 -I tests/differential/clear_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only cell]
Exits 1 when a cell fails.
"""

import argparse
import json
import os
import re
import sys
import threading
import time
from collections import Counter
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "tests", "compare"))
sys.path.insert(0, HERE)

from mcp_client import Server  # noqa: E402
import ws_server  # noqa: E402

ICON = "<link rel=icon href='data:,'>"
FIRST = """<!doctype html><html><head>%s<script src=/first.js></script></head><body>first<script>
const old = new WebSocket('ws://127.0.0.1:WS/first');
old.onopen = () => old.send('OLD-1');
</script></body></html>""" % ICON
PAGE = """<!doctype html><html><head>%s<script src=/a.js></script></head><body>page<script>
fetch('/data.json').then(r => r.text());
const one = new WebSocket('ws://127.0.0.1:WS/one');
let echoed = 0;
one.onopen = () => { one.send('UP-1'); one.send('UP-2'); };
one.onmessage = () => { if (++echoed === 2) one.close(1000, 'done'); };
const two = new WebSocket('ws://127.0.0.1:WS/two');
two.onopen = () => two.send('LIVE-1');
const quiet = new WebSocket('ws://127.0.0.1:WS/quiet');
</script></body></html>""" % ICON
FILES = {
    "/first": ("text/html", FIRST),
    "/first.js": ("text/javascript", "var first = 1;"),
    "/page": ("text/html", PAGE),
    "/a.js": ("text/javascript", "var a = 1;"),
    "/data.json": ("application/json", '{"ok": true}'),
}

# Each cell: the filters of its clearing calls, in order ("DATA" names the
# request of /data.json for request_id).
CELLS = {
    "all": [{}],
    "all-twice": [{}, {}],
    "rest": [{"type_filter": "rest"}],
    "websocket": [{"type_filter": "websocket"}],
    "rest-then-websocket": [{"type_filter": "rest"}, {"type_filter": "websocket"}],
    "sent": [{"ws_direction_filter": "sent"}],
    "received": [{"ws_direction_filter": "received"}],
    "sent-then-received": [{"ws_direction_filter": "sent"}, {"ws_direction_filter": "received"}],
    "received-then-sent": [{"ws_direction_filter": "received"}, {"ws_direction_filter": "sent"}],
    "websocket-sent-then-all": [{"type_filter": "websocket", "ws_direction_filter": "sent"}, {}],
    "content": [{"ws_content_filter": "UP-1"}],
    "content-then-all": [{"ws_content_filter": "up"}, {}],
    "url-closed-socket": [{"url_filter": "/one"}],
    "url-open-socket": [{"url_filter": "/two"}],
    "url-script": [{"url_filter": ".js"}],
    "url-then-direction": [{"url_filter": "/one", "ws_direction_filter": "received"}, {"url_filter": "/one"}],
    "current-navigation": [{"current_navigation_only": True}],
    "current-navigation-then-all": [{"current_navigation_only": True}, {}],
    "current-navigation-details": [{"current_navigation_only": True, "include_details": True}],
    "current-navigation-sent": [{"current_navigation_only": True, "ws_direction_filter": "sent"}, {}],
    "request-id": [{"request_id": "DATA"}, {}],
    "details": [{"include_details": True}],
    "details-sent-then-all": [{"include_details": True, "ws_direction_filter": "sent"}, {}],
    "details-twice": [{"include_details": True}, {"include_details": True}],
    "details-quiet-socket": [{"include_details": True, "url_filter": "/quiet"}],
    "summary-then-details": [{}, {"include_details": True}],
}

HEADER = re.compile(r"^(\d+ request\(s\)|\d+ WebSocket frame\(s\)|Note: )")
REQUEST = re.compile(r"^(\S+) ([A-Z]+) (\S+) => (.*)$")
FRAME = re.compile(r"^(\S+) (sent|received) (\S*) \((\d+) bytes(?:, \+[\d.]+s)?\): (.*)$")
CLOSE = re.compile(r"^(\S+) (closed|failed) ")


def serve():
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            kind, body = FILES.get(self.path, ("text/plain", None))
            if body is None:
                self.send_response(404)
                self.end_headers()
                return
            data = body.replace("WS", str(WS["port"])).encode()
            self.send_response(200)
            self.send_header("Content-Type", kind)
            self.send_header("Content-Length", str(len(data)))
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            self.wfile.write(data)

    httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    return httpd


WS = {"port": None}


def entries(text):
    """The entries of a summary reply, each (kind, id[, direction, payload])."""
    found = Counter()
    for line in text.splitlines():
        if not line.strip() or HEADER.match(line):
            continue
        frame, close, request = FRAME.match(line), CLOSE.match(line), REQUEST.match(line)
        if frame:
            found[("frame", frame.group(1), frame.group(2), frame.group(5))] += 1
        elif close:
            found[("close", close.group(1))] += 1
        elif request:
            found[("request", request.group(1))] += 1
        else:
            found[("line", line)] += 1
    return found


def detailed(text):
    """The entries of an include_details reply."""
    data = json.loads(text)
    found = Counter(("request", id) for id in data.get("requests", {}))
    for id, frames in data.get("websocket_frames", {}).items():
        for frame in frames:
            found[("frame", id, "sent" if frame.get("is_sent") else "received", frame.get("payload_data", ""))] += 1
    for id in data.get("websocket_closes", {}):
        found[("close", id)] += 1
    # One with frames is listed for them.
    for id in data.get("websocket_open", {}).keys() - data.get("websocket_frames", {}).keys():
        found[("quiet", id)] += 1
    return found


def listing(server, tab):
    """The entries of the tab's summary, with the sockets only the details
    give, and its text."""
    reply = server.call("get_network_logs", {"tab_id": tab})
    details = server.call("get_network_logs", {"tab_id": tab, "include_details": True, "type_filter": "websocket"})
    quiet = Counter(key for key in detailed(details.text) if key[0] == "quiet")
    return entries(reply.text) + quiet, reply.text


def shows(server, tab, texts):
    """Waits for the first page's log to have `texts`."""
    for _ in range(50):
        _, text = listing(server, tab)
        if all(text.count(said) >= count for said, count in texts.items()):
            return
        time.sleep(0.1)
    raise RuntimeError("the first page did not settle: %s" % text[-300:])


def of_page_shown(server, tab, before, args):
    """What a call of the current navigation with `args` is to return of
    `before`."""
    _, text = listing(server, tab)
    first = {line.split(" ")[0] for line in text.splitlines() if "/first" in line}
    details, way = args.get("include_details"), args.get("ws_direction_filter")
    return Counter({key: count for key, count in before.items() if key[1] not in first
                    and (key[0] != "quiet" or (details and not way)) and (key[0] != "frame" or way in (None, key[2]))})


def settled(server, tab):
    """The tab's listing once the page is done: two sockets echoed, the
    first one closed, the third open, no request pending."""
    deadline = time.time() + 15
    text = ""
    while time.time() < deadline:
        found, text = listing(server, tab)
        received = [key for key in found if key[0] == "frame" and key[2] == "received"]
        closed = [key for key in found if key[0] == "close"]
        quiet = [key for key in found if key[0] == "quiet"]
        if len(received) >= 4 and len(closed) >= 2 and quiet and "pending" not in text:
            time.sleep(0.3)
            again, _ = listing(server, tab)
            if again == found:
                return found
        time.sleep(0.2)
    raise RuntimeError("the page did not settle: %s" % text[-300:])


def run_cell(server, base, cell):
    opened = server.call("open_tab", {"url": base + "/first"})
    tab = re.search(r"tab-\d+", opened.text).group(0)
    try:
        shows(server, tab, {"OLD-1": 2})
        server.call("navigate", {"url": base + "/page", "tab_id": tab})
        before = settled(server, tab)
        for step, filters in enumerate(CELLS[cell]):
            args = dict(filters, clear=True, tab_id=tab)
            if args.get("request_id") == "DATA":
                _, text = listing(server, tab)
                data = [line.split(" ")[0] for line in text.splitlines() if "/data.json =>" in line]
                if not data:
                    return False, "step %d: no request of /data.json listed" % step
                args["request_id"] = data[0]
            wanted = of_page_shown(server, tab, before, args) if "current_navigation_only" in args else None
            reply = server.call("get_network_logs", args)
            if reply.is_error:
                return False, "step %d: %s" % (step, reply.short(160))
            if "request_id" in args:
                returned = Counter([("request", args["request_id"])])
            elif args.get("include_details"):
                returned = detailed(reply.text)
            else:
                returned = entries(reply.text)
            if wanted not in (None, returned):
                return False, "step %d: of the page before %s, not returned %s" % (
                    step, sorted((returned - wanted).elements()), sorted((wanted - returned).elements()))
            after, _ = listing(server, tab)
            unlisted = returned - before
            if unlisted:
                return False, "step %d returned what was not listed: %s" % (step, sorted(unlisted))
            if after != before - returned:
                again = sorted((after - (before - returned)).elements())
                kept = sorted(((before - returned) - after).elements())
                return False, "step %d %s: listed again %s, removed though not returned %s" % (
                    step, json.dumps(filters), again, kept)
            before = after
        return True, ""
    finally:
        server.call("close_tab", {"tab_id": tab})


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", help="a cell")
    parser.add_argument("--visible", action="store_true")
    args = parser.parse_args()

    command = [args.bin, "--browser", args.browser] + ([] if args.visible else ["--headless"])
    WS["port"] = ws_server.start()
    httpd = serve()
    base = "http://127.0.0.1:%d" % httpd.server_port
    server = Server(command, timeout=120)
    failures = count = 0
    try:
        for cell in CELLS:
            if args.only and args.only != cell:
                continue
            count += 1
            try:
                ok, detail = run_cell(server, base, cell)
            except Exception as error:  # a cell that cannot run is a failure
                ok, detail = False, str(error)[:300]
            failures += not ok
            print("%s %-28s %s" % ("PASS" if ok else "FAIL", cell, detail), flush=True)
    finally:
        server.close()
        httpd.shutdown()
    print("Clear matrix (%s): %d cells, %d failure(s)" % (args.browser, count, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
