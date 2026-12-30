"""Every way a page with a beforeunload handler can be left, on one browser.

handle_dialog accepting a `beforeunload` waits for the navigation it let
go and names the URL reached. The issues about it were found one way at a
time: a navigate right after the accept cancelled it (ISSUE-76), then a
history move, which Firefox commits without telling it (#293). Here each
cell leaves an armed page another way (navigate to a URL, reload, a
history move back or forward, and the page's own link, form, assignment to
`location.href` and `history.back()`): the move must stop at the dialog,
its reply saying so, and accepting it must name the URL the tab reached,
the one it then shows and list_tabs gives. (Chrome 158 was seen opening the dialog of a
click's `history.back()` after the click answered; since 1.7.0 the reply
names it in every try, on both browsers, and the cell asks it to.)

With `--local` the accept lets the tab go where the call the dialog held
would not have left it: a navigation that ends on an address that is not
local, after a redirect or on a history entry, fails and leaves the tab on
about:blank, and handle_dialog ended it there without a check (#360). Here
each way that can end remote is held by the dialog, on a page that loads
at once, late, or that opens dialogs or pauses as it loads: the accept must
fail naming `--local` and the address, the tab end on about:blank and stay
there; one that ends local must succeed. So must a history move no dialog
holds, to a page whose server redirects late (Firefox gave up on it after 1 s,
and the tab went there unchecked). (The remote pages are the
browser's own answers, `mock_route`: nothing leaves the machine.)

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
           "<button id=go onclick=\"location.href = location.search.slice(1) || '/second.html?js'\">go</button>")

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

REMOTE = "http://remote.test"
# Each remote page, and what it does as it loads.
REMOTE_PAGES = {
    "plain": "<title>remote</title><p>REMOTE</p>",
    "alert": "<script>alert('one')</script><p>REMOTE</p>",
    "alerts": "<script>for (let i = 0; i < 4; i++) alert('burst ' + i)</script><p>REMOTE</p>",
    "late-alert": "<script>setTimeout(() => alert('late'), 30)</script><p>REMOTE</p>",
    "pause": "<script>debugger; document.title = 'resumed'</script><p>REMOTE</p>",
}
# Where the local server redirects to: looked up, never built from a request.
REMOTE_URLS = {name: "%s/%s" % (REMOTE, name) for name in REMOTE_PAGES}
# Each way to leave under --local: the calls before the page is armed, the
# page left, the call that leaves it, and whether it ends remote. The local
# server redirects /hop/<page>, and /once/<page> from its second request on.
# The ways of UNHELD leave a page that is not armed.
LOCAL_CELLS = {
    "navigate-redirected": ([], "/leaving.html", ("navigate", {"url": "{base}/hop/{page}"}), True),
    "navigate-redirected-late": ([], "/leaving.html", ("navigate", {"url": "{base}/slow-hop/{page}"}), True),
    "reload-redirected": ([], "/once/{page}", ("reload", {}), True),
    # By a click: where a script goes is left by the next call (#432).
    "history-back-remote": ([("evaluate_js", {"expression": "document.body.innerHTML = \"<a href='%s/{page}'>there</a>\"" % REMOTE}),
                             ("click_element", {"selector": "a"})],
                            "/leaving.html", ("navigate", {"history": "back"}), True),
    "page-link-redirected": ([], "/leaving.html?{base}/hop/{page}", ("click_element", {"selector": "#go"}), True),
    "navigate-local": ([], "/leaving.html", ("navigate", {"url": "{base}/second.html"}), False),
    "navigate-local-late": ([], "/leaving.html", ("navigate", {"url": "{base}/slow.html"}), False),
    "history-back-redirected-late": ([("navigate", {"url": "{base}/slow-once/{page}"})], "/leaving.html",
                                     ("navigate", {"history": "back"}), True),
}
UNHELD = {"history-back-redirected-late"}
# Longer than handle_dialog waits without --local.
SLOW_S = 6
# With `no-store`, keeps a page out of the caches: a move back asks for it again.
SOCKET = "<script>window.socket = new WebSocket('ws://' + location.host + '/none')</script>"


def serve():
    """The pages on 127.0.0.1 and a free port."""
    seen = {}

    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *args):
            pass

        def do_GET(self):
            path = self.path.split("?")[0]
            _, way, page = (path.split("/") + ["", ""])[:3]
            asked = seen.setdefault(path, 0)
            seen[path] += 1
            once = way in ("once", "slow-once")
            if way.startswith("slow") and (asked or not once):
                time.sleep(SLOW_S)
            if way in ("hop", "slow-hop") or once and asked:
                self.send_response(302)
                self.send_header("Location", REMOTE_URLS.get(page, REMOTE))
                self.send_header("Content-Length", "0")
                self.end_headers()
                return
            body = LEAVING + SOCKET if once else PAGES.get(path.replace("/slow.html", "/second.html"))
            data = (body or "").encode()
            self.send_response(200 if body else 404)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            if once:
                self.send_header("Cache-Control", "no-store")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

    httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    return httpd


def body_of(reply):
    """The JSON of a reply, after its first line if any."""
    return json.loads(reply.text[reply.text.index("{"):])


def call(server, tool, args, tab):
    reply = server.call(tool, dict(args, tab_id=tab))
    if reply.is_error and tool != "navigate" and tool != "reload":
        raise RuntimeError("%s: %s" % (tool, reply.short(160)))
    return reply


def run(server, base, cell):
    """What the accept named, where the tab is and where list_tabs says it
    is, for `cell`."""
    pages, before, (tool, args), _ = CELLS[cell]
    opened = server.call("open_tab", {"url": base + pages[0]})
    if opened.is_error:
        raise RuntimeError("open_tab: " + opened.short(160))
    tab = body_of(opened)["tab_id"]
    try:
        for page in pages[1:]:
            call(server, "navigate", {"url": base + page}, tab)
        for step_tool, step_args in before:
            call(server, step_tool, step_args, tab)
        call(server, "click_element", {"selector": "#arm"}, tab)
        args = json.loads(json.dumps(args).replace("{base}", base))
        left = call(server, tool, args, tab)
        if "beforeunload" not in left.text:
            raise RuntimeError("%s did not stop at the dialog: %s" % (tool, left.short(160)))
        accepted = call(server, "handle_dialog", {"accept": True}, tab)
        named = re.search(r"The tab navigated to (\S+)\.(?:\n|$)", accepted.text)
        where = json.loads(call(server, "evaluate_js", {"expression": "location.href"}, tab).text)["value"]
        listed = next(t["url"] for t in body_of(server.call("list_tabs", {}))["tabs"] if t["tab_id"] == tab)
        return (named.group(1) if named else accepted.short(120)), where, listed
    finally:
        server.call("close_tab", {"tab_id": tab})


def run_local(server, base, cell, page):
    """What is wrong with `cell` under --local, its remote page `page`."""
    before, start, (tool, args), remote = LOCAL_CELLS[cell]

    def filled(value):
        return json.loads(json.dumps(value).replace("{base}", base).replace("{page}", page))

    tab = body_of(server.call("open_tab", {"url": base + "/first.html"}))["tab_id"]
    try:
        # A tab's routes are its own; a breakpoint keeps the page's own
        # `debugger;` from being resumed at once.
        for name, body in REMOTE_PAGES.items():
            server.call("mock_route", {"tab_id": tab, "url_pattern": "%s/%s" % (REMOTE, name),
                                       "body": "<!doctype html>" + body, "content_type": "text/html"})
        if page == "pause":
            server.call("set_breakpoint", {"tab_id": tab, "url": base + "/none.js", "line_number": 0})
        for step, step_args in before:
            server.call(step, dict(filled(step_args), tab_id=tab))
            time.sleep(1)
            while not server.call("handle_dialog", {"tab_id": tab, "accept": True}).is_error:
                pass
            server.call("resume", {"tab_id": tab})
        server.call("navigate", {"tab_id": tab, "url": base + filled(start)})
        if cell not in UNHELD:
            call(server, "click_element", {"selector": "#arm"}, tab)
        accepted = server.call(tool, dict(filled(args), tab_id=tab), timeout=60)
        if cell not in UNHELD:
            if "beforeunload" not in accepted.text:
                raise RuntimeError("%s did not stop at the dialog: %s" % (tool, accepted.short(160)))
            accepted = server.call("handle_dialog", {"tab_id": tab, "accept": True}, timeout=60)
        time.sleep(0.5)
        listed = body_of(server.call("list_tabs", {}))["tabs"]
        where = next(t["url"] for t in listed if t["tab_id"] == tab)
        href = server.call("evaluate_js", {"tab_id": tab, "expression": "location.href"}).short(120)
        if remote:
            ok = (accepted.is_error and "--local" in accepted.text and REMOTE in accepted.text
                  and "sent back to about:blank" in accepted.text and where == "about:blank" and "about:blank" in href)
        else:
            ok = not accepted.is_error and where in accepted.text and where.startswith(base)
        return "" if ok else "%s; at %s; location %s" % (accepted.short(900)[-330:], where, href)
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
                named, where, listed = run(server, base, name)
                ok = named == where == listed == wanted
                detail = "named %s, at %s, listed at %s, wanted %s" % (named, where, listed, wanted)
            except Exception as error:  # a cell that cannot run is a failure
                ok, detail = False, str(error)[:220]
            failures += not ok
            print("%s %-20s %s" % ("PASS" if ok else "FAIL", name, "" if ok else detail), flush=True)
        server.close()
        server = Server(command + ["--local", "--tool-groups", "network,debug"], timeout=120)
        for cell, (_, _, _, remote) in LOCAL_CELLS.items():
            for page in REMOTE_PAGES if remote else ["plain"]:
                if args.only and args.only not in (cell, "local") or "late" in cell and page != "plain":
                    continue
                count += 1
                try:
                    wrong = run_local(server, base, cell, page)
                    if "NS_ERROR_ABORT" in wrong:  # the machine's network changed: navigation_matrix.py
                        wrong = run_local(server, base, cell, page)
                except Exception as error:  # a cell that cannot run is a failure
                    wrong = str(error)[:220]
                failures += bool(wrong)
                print("%s --local %-36s %s" % ("FAIL" if wrong else "PASS", cell + ":" + page, wrong), flush=True)
    finally:
        server.close()
        httpd.shutdown()
    print("Leave matrix (%s): %d cells, %d failure(s)" % (args.browser, count, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
