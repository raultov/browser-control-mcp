"""Every way a tab gets its document, and the console errors audit_page
counts as that document's, on one browser.

The console keeps a tab's messages across same-site navigations and
reloads, and audit_page's `errors-in-console` counts only those the
current document logged since it was loaded or restored from the
back-forward cache. Each browser tells a document's messages its own way
(Chrome by the commit it reports, Firefox by when the navigation started
and by the global that logged), and the issues about it were found one
way at a time: an earlier page's errors counted (#323), then the error a
page restored from the back-forward cache logged in `pageshow` missed, on
Chrome, which reports the restore after the page's messages, and its
load error listed twice, as Chrome reports a restored page's messages
again (#327); then a worker's message listed twice on Chrome, as `[log]`
and `[info]`, after a restore (#330), and on Firefox a message a `clear`
removed listed again after a restore (#331). Here each way of getting a
document must count exactly the errors that document logged since it was
shown (a page restored counts what it logged on its restore, not on its
first load), and `get_console_logs` must list each message once (whatever
its level), and none a `clear` removed.

Usage (from the repository root):
    python3 -I tests/differential/document_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only way]
Exits 1 when a cell fails.
"""

import argparse
import json
import os
import re
import sys
import threading
from collections import Counter
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "tests", "compare"))

from mcp_client import Server  # noqa: E402

HEAD = ("<!doctype html><html lang=en><head><meta charset=utf-8><title>t</title><link rel=icon href='data:,'>"
        "</head><body><p>page</p>"
        "<script>addEventListener('pageshow', e => { if (e.persisted) window.restored = true })</script>")


def page(load="", restored="", extra=""):
    """A page that logs `load` as an error when it loads and `restored`
    when the back-forward cache restores it."""
    script = ""
    if load:
        script += "console.error('%s ' + Math.random());" % load
    if restored:
        script += "addEventListener('pageshow', e => { if (e.persisted) %s });" % restored
    return HEAD + "<script>%s</script>%s" % (script, extra)


PAGES = {
    "/clean.html": page(),
    "/load.html": page("LOAD-ERROR"),
    "/show.html": page("SHOW-LOAD", "console.error('SHOW-RESTORED ' + Math.random())"),
    "/throw.html": page("", "setTimeout(() => { throw new Error('THROWN-RESTORED') })"),
    # Its WebSocket (refused) and no-store keep it out of Chrome's
    # back-forward cache, which restores a no-store page. The socket's error
    # is not compared: Firefox delays a socket's next try at a server whose
    # last one failed, by a time of its own.
    "/kept-out.html": page("KEPT-OUT-LOAD", "console.error('KEPT-OUT-RESTORED ' + Math.random())",
                           "<script>window.socket = new WebSocket('ws://' + location.host + '/no-socket')</script>"),
    # A dedicated worker, a same-origin frame and a frame of another origin
    # that log as they load.
    "/worker.html": page(extra="<script>new Worker('/worker.js')</script>"),
    "/worker.js": "console.log('WORKER-LOG ' + Math.random())",
    "/frames.html": page(extra="<iframe srcdoc=\"<script>console.log('SRCDOC-LOG ' + Math.random())</script>\"></iframe>"
                               "<iframe src='OTHER-ORIGIN/frame-log.html'></iframe>"),
    "/frame-log.html": "<!doctype html><script>console.log('FRAME-LOG ' + Math.random())</script>",
}


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        path = self.path.split("?")[0].split("#")[0]
        other_origin = "http://localhost:%d" % self.server.server_address[1]
        body = PAGES.get(path, "").replace("OTHER-ORIGIN", other_origin).encode()
        self.send_response(200 if body else 404)
        if self.path.startswith("/kept-out.html"):
            self.send_header("Cache-Control", "no-store")
        kind = "text/javascript" if path.endswith(".js") else "text/html; charset=utf-8"
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def to(path):
    return ("navigate", {"url": path})


def other(path):
    return ("navigate", {"url": ("other", path)})


def error(text):
    return ("evaluate_js", {"expression": "console.error('%s ' + Math.random()); 1" % text})


# Returns the messages and removes them; leaves the page time to log.
CLEAR = ("get_console_logs", {"clear": True})
SETTLE = ("evaluate_js", {"expression": "new Promise(r => setTimeout(r, 500)).then(() => 1)"})
BACK = ("navigate", {"history": "back"})
FORWARD = ("navigate", {"history": "forward"})
RELOAD = ("reload", {})
PUSH = ("evaluate_js", {"expression": "history.pushState({}, '', '#pushed'); 1"})


def shown(restored_text, loaded_text):
    """What a page counts once shown: what it logged on its restore, or on
    its load when it was loaded again."""
    return lambda restored: [t for t in [restored_text if restored else loaded_text] if t]


# Each way: the steps, and the errors the document the tab ends on counts
# (a list, or a function of whether that document was restored).
WAYS = {
    "load": ([to("/load.html")], ["LOAD-ERROR"]),
    "logged-later": ([to("/clean.html"), error("LATER")], ["LATER"]),
    "next-page": ([to("/load.html"), to("/clean.html")], []),
    "reload": ([to("/load.html"), RELOAD], ["LOAD-ERROR"]),
    "reload-after-later": ([to("/clean.html"), error("LATER"), RELOAD], []),
    "same-document": ([to("/load.html"), PUSH], ["LOAD-ERROR"]),
    "back": ([to("/show.html"), to("/clean.html"), BACK], shown("SHOW-RESTORED", "SHOW-LOAD")),
    "back-then-later": ([to("/show.html"), to("/clean.html"), BACK, error("LATER")],
                        lambda restored: shown("SHOW-RESTORED", "SHOW-LOAD")(restored) + ["LATER"]),
    "back-to-clean": ([to("/clean.html"), to("/show.html"), BACK], []),
    "forward": ([to("/clean.html"), to("/show.html"), BACK, FORWARD], shown("SHOW-RESTORED", "SHOW-LOAD")),
    "back-twice": ([to("/show.html"), to("/clean.html"), BACK, FORWARD, BACK],
                   shown("SHOW-RESTORED", "SHOW-LOAD")),
    "back-thrown": ([to("/throw.html"), to("/clean.html"), BACK], shown("THROWN-RESTORED", None)),
    "back-kept-out": ([to("/kept-out.html"), to("/clean.html"), BACK],
                      shown("KEPT-OUT-RESTORED", "KEPT-OUT-LOAD")),
    "other-site": ([to("/load.html"), other("/clean.html")], []),
    "back-from-other-site": ([to("/show.html"), other("/clean.html"), BACK], shown("SHOW-RESTORED", "SHOW-LOAD")),
    "back-worker": ([to("/worker.html"), SETTLE, to("/clean.html"), BACK], []),
    "back-frames": ([to("/frames.html"), SETTLE, to("/clean.html"), BACK], []),
    "clear-then-back": ([to("/show.html"), CLEAR, to("/clean.html"), BACK], shown("SHOW-RESTORED", "SHOW-LOAD")),
    "clear-then-back-worker": ([to("/worker.html"), SETTLE, CLEAR, to("/clean.html"), BACK], []),
}

TOKENS = ["LOAD-ERROR", "LATER", "SHOW-LOAD", "SHOW-RESTORED", "THROWN-RESTORED", "KEPT-OUT-LOAD",
          "KEPT-OUT-RESTORED"]


def counted(server):
    """The errors `errors-in-console` lists, by their token (a socket's
    error left out)."""
    reply = server.call("audit_page", {"categories": ["best_practices"]})
    if reply.is_error:
        raise RuntimeError("audit_page: " + reply.short(160))
    audit = json.loads(reply.text[reply.text.index("{"):])
    details = [e.get("detail") or "" for f in audit.get("failed", []) if f.get("id") == "errors-in-console"
               for e in f.get("elements", [])]
    return sorted(next((t for t in TOKENS if t in d), d[:60]) for d in details if "ws://" not in d)


# A message the pages log: its token and its random number.
LOGGED = re.compile(r"\b([A-Z]+(?:-[A-Z]+)+) (0\.\d+)")


def run(server, base, other_base, steps):
    """Runs `steps` in a new tab; whether its document was restored, the
    console's lines, and the messages a `clear` removed."""
    server.call("open_tab", {"url": "about:blank"})
    cleared = set()
    for tool, args in steps:
        if tool == "navigate" and isinstance(args.get("url"), tuple):
            args = {"url": other_base + args["url"][1]}
        elif tool == "navigate" and "url" in args:
            args = {"url": base + args["url"]}
        reply = server.call(tool, args, timeout=60)
        if reply.is_error:
            raise RuntimeError("%s: %s" % (tool, reply.short(160)))
        if tool == "get_console_logs":
            cleared.update(LOGGED.findall(reply.text))
    # A restore's late error (a timer of `pageshow`) is in by then.
    server.call("evaluate_js", {"expression": "new Promise(r => setTimeout(r, 300)).then(() => 1)"})
    restored = json.loads(server.call("evaluate_js", {"expression": "!!window.restored"}).text)["value"]
    logs = server.call("get_console_logs", {}).text
    return restored, logs, cleared


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", help="a way")
    parser.add_argument("--visible", action="store_true")
    args = parser.parse_args()

    httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    httpd.daemon_threads = True
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    port = httpd.server_address[1]
    base, other_base = "http://127.0.0.1:%d" % port, "http://localhost:%d" % port
    command = [args.bin, "--browser", args.browser, "--tool-groups", "perf"] + ([] if args.visible else ["--headless"])
    server = Server(command, timeout=120)
    failures = count = 0
    try:
        for way, (steps, wanted) in WAYS.items():
            if args.only and args.only != way:
                continue
            count += 1
            try:
                restored, logs, cleared = run(server, base, other_base, steps)
                wanted = sorted(wanted(restored) if callable(wanted) else wanted)
                got = counted(server)
                repeated = [line for line in logs.splitlines() if "[x" in line and "ws://" not in line]
                listed = Counter(LOGGED.findall(logs))
                repeated += ["%s %s (%d times)" % (t, n, c) for (t, n), c in listed.items() if c > 1]
                back = ["%s %s" % m for m in listed if m in cleared]
                ok = got == wanted and not repeated and not back
                detail = "counted %s, wanted %s (%s)" % (got, wanted, "restored" if restored else "loaded")
                if repeated:
                    detail += "; get_console_logs repeats %s" % repeated
                if back:
                    detail += "; get_console_logs lists again what clear removed: %s" % back
            except Exception as failure:  # a cell that cannot run is a failure
                ok, detail = False, str(failure)[:220]
            finally:
                server.call("close_tab", {})
            failures += not ok
            print("%s %-22s %s" % ("PASS" if ok else "FAIL", way, "" if ok else detail), flush=True)
    finally:
        server.close()
        httpd.shutdown()
    print("Document matrix (%s): %d cells, %d failure(s)" % (args.browser, count, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
