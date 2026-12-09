"""Every way a page with a beforeunload handler can be left, on one browser.

handle_dialog accepting a `beforeunload` waits for the navigation it let
go and names the URL reached. The issues about it were found one way at a
time: a navigate right after the accept cancelled it (ISSUE-76), then a
history move, which Firefox commits without telling it (#293). Here each
cell leaves an armed page another way (navigate to a URL, reload, a
history move back or forward, and the page's own link, form, assignment to
`location.href` and `history.back()`): the move must stop at the dialog
(its reply says so, or the tab shows the dialog right after), and
accepting it must name the URL the tab reached, the one it then shows.

Usage (from the repository root):
    python3 -I tests/differential/leave_matrix.py [--browser chrome|firefox]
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
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "tests", "compare"))

from mcp_client import Server  # noqa: E402

# The page left: #arm arms its beforeunload (a click also gives it the
# user activation Firefox and Chrome ask before showing the dialog).
LEAVING = ("<!doctype html><title>leaving</title>"
           "<button id=arm onclick=\"onbeforeunload = e => { e.preventDefault(); e.returnValue = ''; }\">arm</button>"
           "<a id=link href=/second.html>link</a>"
           "<form id=form action=/second.html><input name=q value=x><button id=submit>submit</button></form>"
           "<button id=back onclick=\"history.back()\">back</button>"
           "<button id=go onclick=\"location.href = '/second.html?js'\">go</button>")

PAGES = {
    "/first.html": "<!doctype html><title>first</title>first",
    "/second.html": "<!doctype html><title>second</title>second",
    "/leaving.html": LEAVING,
}

# Each cell: the pages opened before (the last is the page left), the
# calls on it before it is armed, the call that leaves it, and the path
# (with its query) the accept must name.
CELLS = {
    "navigate": (["/first.html", "/leaving.html"], [], ("navigate", {"url": "{base}/second.html"}),
                 "/second.html"),
    "reload": (["/first.html", "/leaving.html"], [], ("reload", {}), "/leaving.html"),
    "history-back": (["/first.html", "/leaving.html"], [], ("navigate", {"history": "back"}), "/first.html"),
    "history-forward": (["/leaving.html", "/second.html"], [("navigate", {"history": "back"})],
                        ("navigate", {"history": "forward"}), "/second.html"),
    "page-link": (["/first.html", "/leaving.html"], [], ("click_element", {"selector": "#link"}), "/second.html"),
    "page-form": (["/first.html", "/leaving.html"], [], ("click_element", {"selector": "#submit"}),
                  "/second.html?q=x"),
    "page-location": (["/first.html", "/leaving.html"], [], ("click_element", {"selector": "#go"}),
                      "/second.html?js"),
    "page-history-back": (["/first.html", "/leaving.html"], [], ("click_element", {"selector": "#back"}),
                          "/first.html"),
}


def serve():
    """The pages on 127.0.0.1 and a free port."""
    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *args):
            pass

        def do_GET(self):
            body = PAGES.get(self.path.split("?")[0])
            data = (body or "").encode()
            self.send_response(200 if body else 404)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

    httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    return httpd


def call(server, tool, args, tab):
    reply = server.call(tool, dict(args, tab_id=tab))
    if reply.is_error and tool != "navigate" and tool != "reload":
        raise RuntimeError("%s: %s" % (tool, reply.short(160)))
    return reply


def dialog_shown(server, tab):
    """Whether the tab shows a dialog within 3 s: on Chrome the
    `beforeunload` of a page's `history.back()` from a click opens once
    the click's reply came (measured on Chrome 158)."""
    for _ in range(30):
        reply = server.call("evaluate_js", {"expression": "1", "tab_id": tab})
        if reply.is_error and "beforeunload dialog" in reply.text:
            return True
        time.sleep(0.1)
    return False


def run(server, base, cell):
    """What the accept named and where the tab is, for `cell`."""
    pages, before, (tool, args), _ = CELLS[cell]
    opened = server.call("open_tab", {"url": base + pages[0]})
    if opened.is_error:
        raise RuntimeError("open_tab: " + opened.short(160))
    tab = json.loads(opened.text[opened.text.index("{"):])["tab_id"]
    try:
        for page in pages[1:]:
            call(server, "navigate", {"url": base + page}, tab)
        for step_tool, step_args in before:
            call(server, step_tool, step_args, tab)
        call(server, "click_element", {"selector": "#arm"}, tab)
        args = json.loads(json.dumps(args).replace("{base}", base))
        left = call(server, tool, args, tab)
        if "beforeunload" not in left.text and not dialog_shown(server, tab):
            raise RuntimeError("%s did not stop at the dialog: %s" % (tool, left.short(160)))
        accepted = call(server, "handle_dialog", {"accept": True}, tab)
        named = re.search(r"The tab navigated to (\S+)\.(?:\n|$)", accepted.text)
        where = json.loads(call(server, "evaluate_js", {"expression": "location.href"}, tab).text)["value"]
        return (named.group(1) if named else accepted.short(120)), where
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
    httpd = serve()
    base = "http://127.0.0.1:%d" % httpd.server_port
    server = Server(command, timeout=120)
    failures = count = 0
    try:
        for name, (_, _, _, path) in CELLS.items():
            if args.only and args.only != name:
                continue
            count += 1
            wanted = base + path
            try:
                named, where = run(server, base, name)
                ok = named == wanted and where == wanted
                detail = "named %s, at %s, wanted %s" % (named, where, wanted)
            except Exception as error:  # a cell that cannot run is a failure
                ok, detail = False, str(error)[:220]
            failures += not ok
            print("%s %-20s %s" % ("PASS" if ok else "FAIL", name, "" if ok else detail), flush=True)
    finally:
        server.close()
        httpd.shutdown()
    print("Leave matrix (%s): %d cells, %d failure(s)" % (args.browser, count, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
