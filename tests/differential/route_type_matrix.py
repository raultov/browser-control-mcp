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

Workers load scripts too: a dedicated, module or shared worker's own
script, a classic worker's `importScripts`, a module worker's import, and
a worker's `fetch()`. #319 found Chrome letting a worker's script past a
`Script` route, which Firefox blocks: Chrome's Fetch domain calls it
`Other` (its Network domain calls it `Script`). The README states that as
a limit, and so the cells of `LIMITS`: there the route must take nothing,
and a browser that starts telling the kind fails the cell.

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
from urllib.parse import parse_qs, urlsplit

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "tests", "compare"))

from mcp_client import Server  # noqa: E402

PNG = base64.b64decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==")

# A worker started by `%s`, answering what it posts, or 'failed'.
WORKER = ("new Promise(r => { const w = %s; w.onmessage = e => r(e.data); w.onerror = () => r('failed');"
          " setTimeout(() => r('timeout'), 3000); })")

# How the page loads a URL as each kind, each answering 'ok', 'failed' or
# the text it got.
LOADS = {
    "Image": "new Promise(r => { const i = new Image(); i.onload = () => r('ok'); i.onerror = () => r('failed'); i.src = u; })",
    "Script": "new Promise(r => { const s = document.createElement('script'); s.onload = () => r('ok');"
              " s.onerror = () => r('failed'); s.src = u; document.head.append(s); })",
    "Fetch": "fetch(u).then(r => r.text()).then(t => t === 'MOCK' ? t : 'ok', () => 'failed')",
    "XHR": "new Promise(r => { const x = new XMLHttpRequest(); x.onload = () => r(x.responseText === 'MOCK' ? 'MOCK' : 'ok');"
           " x.onerror = () => r('failed'); x.open('GET', u); x.send(); })",
    "Worker": WORKER % "new Worker(u)",
    "ModuleWorker": WORKER % "new Worker(u, {type: 'module'})",
    "SharedWorker": "new Promise(r => { const w = new SharedWorker(u); w.port.onmessage = e => r(e.data);"
                    " w.onerror = () => r('failed'); setTimeout(() => r('timeout'), 3000); })",
    "WorkerImport": WORKER % "new Worker('/res/importer.js?u=' + encodeURIComponent(u))",
    "WorkerFetch": WORKER % "new Worker('/res/fetcher.js?u=' + encodeURIComponent(u))",
    "ModuleImport": WORKER % "new Worker('/res/module.js?u=' + encodeURIComponent(u), {type: 'module'})",
}

# The kind each load is (a worker's own script is a script).
KIND = {"Worker": "Script", "ModuleWorker": "Script", "SharedWorker": "Script", "WorkerImport": "Script",
        "WorkerFetch": "Fetch", "ModuleImport": "Script"}

# The kinds a route narrowed to a kind takes (`Fetch` and `XHR` are one).
TAKES = {"Image": {"Image"}, "Script": {"Script"}, "Fetch": {"Fetch", "XHR"}, "XHR": {"Fetch", "XHR"}}

# Each cell: the path loaded, the kinds it is loaded as, and the kind the
# route is narrowed to (whose loads must be the only ones that fail).
CELLS = {
    "image": ("/res/pixel.png", ["Image", "Fetch", "XHR"], "Image"),
    "fetch": ("/res/pixel.png", ["Image", "Fetch", "XHR"], "Fetch"),
    "xhr": ("/res/pixel.png", ["Image", "Fetch", "XHR"], "XHR"),
    "script": ("/res/code.js", ["Script", "Fetch"], "Script"),
    "worker-script": ("/res/worker.js", ["Worker", "Fetch"], "Script"),
    "module-worker-script": ("/res/worker.js", ["ModuleWorker", "Fetch"], "Script"),
    "shared-worker-script": ("/res/shared.js", ["SharedWorker", "Fetch"], "Script"),
    "worker-import": ("/res/code.js", ["WorkerImport", "Fetch"], "Script"),
    "worker-fetch": ("/res/pixel.png", ["WorkerFetch", "Image"], "Fetch"),
    "module-worker-import": ("/res/code.js", ["ModuleImport", "Fetch"], "Script"),
}

# What a browser does not tell as the kind the README names, stated there
# as a limit: the cell holds that the route does not take the load (it
# fails once the browser tells it, and the limit can go).
LIMITS = {
    ("chrome", "worker-script"): "Chrome's Fetch calls a worker's own script Other",
    ("chrome", "module-worker-script"): "Chrome's Fetch calls a worker's own script Other",
    ("chrome", "shared-worker-script"): "Chrome's Fetch calls a worker's own script Other",
    ("chrome", "module-worker-import"): "Chrome's Fetch calls a module worker's imports Other",
    ("firefox", "shared-worker-script"): "Firefox routes no request of a shared worker",
}


def serve():
    """A page, a PNG and a script, on 127.0.0.1 and a free port."""
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            path = self.path.split("?")[0]
            if path == "/res/module.js":
                imported = parse_qs(urlsplit(self.path).query)["u"][0]
                code = "import %s; postMessage('ok')" % json.dumps(imported)
                return self.answer("text/javascript", code.encode())
            kind, body = {
                "/res/pixel.png": ("image/png", PNG),
                "/res/code.js": ("text/javascript", b"self.ran = (self.ran || 0) + 1;"),
                "/res/worker.js": ("text/javascript", b"postMessage('ok')"),
                "/res/shared.js": ("text/javascript", b"onconnect = e => e.ports[0].postMessage('ok')"),
                "/res/importer.js": ("text/javascript", b"try { importScripts(new URL(location).searchParams.get('u'));"
                                     b" postMessage('ok') } catch (e) { postMessage('failed') }"),
                "/res/fetcher.js": ("text/javascript", b"fetch(new URL(location).searchParams.get('u'))"
                                    b".then(r => r.text()).then(t => postMessage(t === 'MOCK' ? t : 'ok'), () => postMessage('failed'))"),
            }.get(path, ("text/html", b"<!doctype html><link rel=icon href=data:,><p>routes</p>"))
            self.answer(kind, body)

        def answer(self, kind, body):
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


def typed_cell(page, cell, limit=None):
    """The loads of the route's kind fail, each a hit; past a browser's
    limit (`limit`) none is taken, and the cell holds that it is not."""
    path, kinds, typed = CELLS[cell]
    added = page.server.call("mock_route", {"url_pattern": "*" + path + "*", "resource_type": typed, "abort": True})
    if added.is_error:
        return False, added.short(200)
    seen = page.load(path, kinds)
    routes = page.routes()
    taken = [kind for kind in kinds if KIND.get(kind, kind) in TAKES[typed] and not limit]
    wanted = {kind: "failed" if kind in taken else "ok" for kind in kinds}
    hits = len(taken)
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
    named = all(kind in reply.text for kind in TAKES)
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
    limits = {cell: why for (browser, cell), why in LIMITS.items() if browser == args.browser}
    failures = count = 0
    try:
        for cell, run in cells.items():
            if args.only and args.only != cell:
                continue
            count += 1
            server.call("navigate", {"url": base + "/page.html?" + cell})
            try:
                ok, detail = run(page, cell, limits[cell]) if cell in limits else run(page, cell)
            except Exception as error:  # a cell that cannot run is a failure
                ok, detail = False, str(error)[:220]
            finally:
                server.call("remove_route", {})
            failures += not ok
            note = "(limit: %s)" % limits[cell] if ok and cell in limits else ""
            print("%s %-22s %s" % ("PASS" if ok else "FAIL", cell, detail if not ok else note), flush=True)
    finally:
        server.close()
        httpd.shutdown()
    print("Route type matrix (%s): %d cells, %d failure(s)" % (args.browser, count, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
