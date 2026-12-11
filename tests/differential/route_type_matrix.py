"""mock_route narrowed to a kind of request, on one browser.

A route matches by URL glob; with `resource_type` it matches only the
requests of that kind (#313: blocking every image, or every script,
without the document). Each browser tells the kind its own way as it
holds the request: Chrome in `Fetch.requestPaused`, Firefox by the
request's destination or initiator. Chrome calls a `fetch()` it holds
`XHR`, so `Fetch` and `XHR` are one kind on both browsers. Here one URL is
loaded as an image, by fetch and by XHR (and a script as a script and by
fetch): a route narrowed to one kind must fail the loads of that kind
alone and gain a hit for each, a request of another kind must fall
through to an older route without a kind, and a kind that is not offered
must be refused.

Usage (from the repository root):
    python3 -I tests/differential/route_type_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only cell]
Exits 1 when a cell fails.
"""

import argparse
import base64
import json
import os
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "tests", "compare"))

from mcp_client import Server  # noqa: E402

PNG = base64.b64decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==")

# How the page loads a URL as each kind, each answering 'ok', 'failed' or
# the text it got.
LOADS = {
    "Image": "new Promise(r => { const i = new Image(); i.onload = () => r('ok'); i.onerror = () => r('failed'); i.src = u; })",
    "Script": "new Promise(r => { const s = document.createElement('script'); s.onload = () => r('ok');"
              " s.onerror = () => r('failed'); s.src = u; document.head.append(s); })",
    "Fetch": "fetch(u).then(r => r.text()).then(t => t === 'MOCK' ? t : 'ok', () => 'failed')",
    "XHR": "new Promise(r => { const x = new XMLHttpRequest(); x.onload = () => r(x.responseText === 'MOCK' ? 'MOCK' : 'ok');"
           " x.onerror = () => r('failed'); x.open('GET', u); x.send(); })",
}

# The kinds a route narrowed to a kind takes (`Fetch` and `XHR` are one).
TAKES = {"Image": {"Image"}, "Script": {"Script"}, "Fetch": {"Fetch", "XHR"}, "XHR": {"Fetch", "XHR"}}

# Each cell: the path loaded, the kinds it is loaded as, and the kind the
# route is narrowed to (whose loads must be the only ones that fail).
CELLS = {
    "image": ("/res/pixel.png", ["Image", "Fetch", "XHR"], "Image"),
    "fetch": ("/res/pixel.png", ["Image", "Fetch", "XHR"], "Fetch"),
    "xhr": ("/res/pixel.png", ["Image", "Fetch", "XHR"], "XHR"),
    "script": ("/res/code.js", ["Script", "Fetch"], "Script"),
}


def serve():
    """A page, a PNG and a script, on 127.0.0.1 and a free port."""
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            path = self.path.split("?")[0]
            kind, body = {
                "/res/pixel.png": ("image/png", PNG),
                "/res/code.js": ("text/javascript", b"window.ran = (window.ran || 0) + 1;"),
            }.get(path, ("text/html", b"<!doctype html><link rel=icon href=data:,><p>routes</p>"))
            self.send_response(200)
            self.send_header("Content-Type", kind)
            self.send_header("Cache-Control", "no-store")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    return httpd


class Page:
    def __init__(self, server, base):
        self.server, self.base, self.count = server, base, 0

    def load(self, path, kinds):
        """Loads `path` as each of `kinds`, one after another: {kind: outcome}."""
        outcomes = {}
        for kind in kinds:
            self.count += 1
            url = "%s%s?n=%d" % (self.base, path, self.count)
            reply = self.server.call("evaluate_js", {"expression": "const u = %s; await %s" % (json.dumps(url), LOADS[kind])})
            outcomes[kind] = json.loads(reply.text).get("value") if not reply.is_error else reply.short(80)
        return outcomes

    def routes(self):
        listed = self.server.call("list_routes", {}).text
        return json.loads(listed[listed.index("{"):])["routes"]


def typed_cell(page, cell):
    path, kinds, typed = CELLS[cell]
    added = page.server.call("mock_route", {"url_pattern": "*" + path + "*", "resource_type": typed, "abort": True})
    if added.is_error:
        return False, added.short(200)
    seen = page.load(path, kinds)
    routes = page.routes()
    wanted = {kind: "failed" if kind in TAKES[typed] else "ok" for kind in kinds}
    hits = sum(kind in TAKES[typed] for kind in kinds)
    ok = seen == wanted and [r.get("resource_type") for r in routes] == [typed] and routes[0]["hits"] == hits
    return ok, "loads %s; routes %s" % (seen, json.dumps(routes))


def fallback_cell(page, _cell):
    """A request of another kind falls through to an older route without
    one; removing the narrowed route gives it its kind back."""
    path = "/res/pixel.png"
    page.server.call("mock_route", {"url_pattern": "*" + path + "*", "body": "MOCK", "content_type": "text/plain"})
    typed = page.server.call("mock_route", {"url_pattern": "*" + path + "*", "resource_type": "Fetch", "abort": True})
    first = page.load(path, ["Image", "Fetch"])
    hits = [r["hits"] for r in page.routes()]
    route = json.loads(typed.text[typed.text.index("{"):])["route_id"]
    page.server.call("remove_route", {"route_id": route})
    after = page.load(path, ["Fetch"])
    # (the image gets the older route's text, which is no image)
    ok = first == {"Image": "failed", "Fetch": "failed"} and hits == [1, 1] and after == {"Fetch": "MOCK"}
    return ok, "loads %s, hits %s; once removed %s" % (first, hits, after)


def unknown_cell(page, _cell):
    """A kind that is not offered is refused, naming the ones that are."""
    reply = page.server.call("mock_route", {"url_pattern": "*", "resource_type": "Stylesheet", "abort": True})
    named = all(kind in reply.text for kind in LOADS)
    return reply.is_error and named and page.routes() == [], reply.short(200)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", help="a cell")
    parser.add_argument("--visible", action="store_true")
    args = parser.parse_args()

    command = [args.bin, "--browser", args.browser, "--tool-groups", "network"] + ([] if args.visible else ["--headless"])
    httpd = serve()
    base = "http://127.0.0.1:%d" % httpd.server_port
    server = Server(command, timeout=120)
    page = Page(server, base)
    cells = dict({cell: typed_cell for cell in CELLS}, fallback=fallback_cell, **{"unknown-kind": unknown_cell})
    failures = count = 0
    try:
        for cell, run in cells.items():
            if args.only and args.only != cell:
                continue
            count += 1
            server.call("navigate", {"url": base + "/page.html?" + cell})
            try:
                ok, detail = run(page, cell)
            except Exception as error:  # a cell that cannot run is a failure
                ok, detail = False, str(error)[:220]
            finally:
                server.call("remove_route", {})
            failures += not ok
            print("%s %-14s %s" % ("PASS" if ok else "FAIL", cell, "" if ok else detail), flush=True)
    finally:
        server.close()
        httpd.shutdown()
    print("Route type matrix (%s): %d cells, %d failure(s)" % (args.browser, count, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
