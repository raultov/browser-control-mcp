"""Every input action on a tab in the background, on one browser.

A tool given the `tab_id` of a tab the browser does not show acts there
without bringing it to the front. Its page is hidden: Chrome holds a mouse
move for it until it draws, which a hidden page never does, and #298 found
click_element and hover on Chrome answering after 5 to 7 s. Here each
input action on a background tab must act (the page saw it), answer within
2 s, leave the page hidden and the shown tab in front (a drag on Firefox,
replayed by script with a pause between its steps, took 10 s: a hidden
page's timers wait 1 s).

A tab some seconds in the background is slower still: its page's timers
and frames come at 1 s wake-ups. 1.7.0 took 1 s for every action there on
Firefox (the watch of the page settling waited with the page's timer),
and on Chrome 1 s for a click and up to 2 s for a hover (a mouse move
waits for the page's next frame). The `later/` cells act one after
another on one tab 3 s in the background, each within 800 ms: a drag on
Chrome takes 600 ms itself.

`open_tab` with `background: true` opens a tab behind the shown one
(#340): the `behind/` cells run each action on a tab opened so, and the
`open/` cells check that the tab active before stays active and shown
(its page sees no visibility change) while the new one loads hidden and
answers by its tab_id, also when the active tab is not the one shown
(`switch_tab` with `activate: false`); that with no tab left the new tab
is the active one; and that its history holds its page alone ('back'
finds no page before it, and reaches an entry the page pushed while it
loaded, #116).

Usage (from the repository root):
    python3 -I tests/differential/background_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only cell]
Exits 1 when a cell fails.
"""

import argparse
import json
import os
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "tests", "compare"))

from mcp_client import Server  # noqa: E402

# A page that logs what its controls get into window.seen.
PAGE = b"""<!doctype html><html><head><link rel=icon href=data:,><style>
body { margin: 0 } #b, #s, #t { position: absolute; width: 100px; height: 40px }
#b { left: 10px; top: 10px } #i { position: absolute; left: 10px; top: 80px }
#s { left: 10px; top: 140px; background: #ccc } #t { left: 200px; top: 140px; background: #eee }
</style></head><body>
<button id=b>b</button><input id=i><div id=s draggable=true>s</div><div id=t>t</div>
<script>window.seen = [];
const note = e => seen.push(e.type + ':' + (e.target.id || e.target.tagName));
for (const k of ['mouseover', 'click', 'keydown', 'input', 'dragstart', 'drop', 'mouseup']) addEventListener(k, note, true);
document.getElementById('t').addEventListener('dragover', e => e.preventDefault());
window.shown = [];
document.addEventListener('visibilitychange', () => shown.push(document.visibilityState));
if (location.search === '?push') history.pushState({}, '', '?pushed');
</script></body></html>"""

# Each cell: the tool, its arguments, and what the page must have seen.
CELLS = {
    "click-selector": ("click_element", {"selector": "#b"}, "click:b"),
    "click-point": ("click_element", {"x": 30, "y": 25}, "click:b"),
    "hover-selector": ("hover", {"selector": "#b"}, "mouseover:b"),
    "hover-point": ("hover", {"x": 30, "y": 25}, "mouseover:b"),
    "fill-input": ("fill_input", {"selector": "#i", "text": "abc"}, "input:i"),
    "press-key": ("press_key", {"selector": "#i", "key": "Enter"}, "keydown:i"),
    "drag": ("drag", {"from": "#s", "to": "#t"}, "drop:t"),
}

LIMIT_MS = 2000

# A tab this long in the background, and how fast each action must answer
# there, one after another, in this order: a hover finds the mouse away
# from the button (the drag leaves it on #t), as a hover where the mouse
# already is gets no `mouseover`.
LATER_S, LATER_LIMIT_MS = 3, 800
LATER = ["hover-selector", "click-selector", "fill-input", "press-key", "drag", "hover-point", "click-point"]


def serve():
    """PAGE, at any path, on 127.0.0.1 and a free port."""
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.send_header("Content-Length", str(len(PAGE)))
            self.end_headers()
            self.wfile.write(PAGE)

    httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    return httpd


def tab_of(reply):
    return json.loads(reply.text[reply.text.index("{"):])["tab_id"]


def evaluate(server, tab, expression):
    reply = server.call("evaluate_js", {"tab_id": tab, "expression": expression})
    return json.loads(reply.text).get("value")


def act(server, back, front, tool, args, wanted, limit):
    """Runs one action on the tab `back`: whether it acted within `limit`
    and left the page hidden and `front` in front."""
    evaluate(server, back, "seen = []; 0")
    reply = server.call(tool, dict(args, tab_id=back), timeout=30)
    seen = evaluate(server, back, "seen.join(' ')") or ""
    state = evaluate(server, back, "document.visibilityState")
    active = json.loads(server.call("list_tabs", {}).text)["active_tab_id"]
    ok = (not reply.is_error and reply.ms < limit and wanted in seen
          and state == "hidden" and active == front)
    detail = "%d ms, %s; saw %r; then %s, active %s" % (reply.ms, reply.short(60), seen[:80], state, active)
    return ok, detail


def run_cell(server, base, tool, args, wanted, behind=False):
    if behind:
        front = tab_of(server.call("open_tab", {"url": base + "/page.html?front"}))
        back = tab_of(server.call("open_tab", {"url": base + "/page.html", "background": True}))
    else:
        back = tab_of(server.call("open_tab", {"url": base + "/page.html"}))
        front = tab_of(server.call("open_tab", {"url": base + "/page.html?front"}))
    try:
        time.sleep(0.3)
        return act(server, back, front, tool, args, wanted, LIMIT_MS)
    finally:
        server.call("close_tab", {"tab_id": back})
        server.call("close_tab", {"tab_id": front})


def run_later(server, base, cells, report):
    """Each of `cells` on one tab LATER_S in the background, one after
    another; `report(cell, ok, detail)` for each."""
    back = tab_of(server.call("open_tab", {"url": base + "/page.html"}))
    front = tab_of(server.call("open_tab", {"url": base + "/page.html?front"}))
    try:
        time.sleep(LATER_S)
        for cell in cells:
            tool, args, wanted = CELLS[cell]
            try:
                ok, detail = act(server, back, front, tool, args, wanted, LATER_LIMIT_MS)
            except Exception as error:  # a cell that cannot run is a failure
                ok, detail = False, str(error)[:220]
            report("later/" + cell, ok, detail)
    finally:
        server.call("close_tab", {"tab_id": back})
        server.call("close_tab", {"tab_id": front})


def active_tab(server):
    return json.loads(server.call("list_tabs", {}).text)["active_tab_id"]


def opened_behind(server, url, front, shown):
    """Opens `url` in the background: whether the tab `front` stayed the
    active one, `shown` stayed visible with no visibility change, and the
    new tab loaded hidden, answering by its tab_id."""
    reply = server.call("open_tab", {"url": url, "background": True})
    body = json.loads(reply.text[reply.text.index("{"):]) if not reply.is_error else {}
    back = body.get("tab_id")
    problems = []
    if reply.is_error or body.get("active") is not False:
        problems.append("open_tab answered %s" % reply.short(120))
    if active_tab(server) != front:
        problems.append("the active tab is %s, not %s" % (active_tab(server), front))
    seen = (evaluate(server, shown, "document.visibilityState"), evaluate(server, shown, "shown.join(' ')"))
    if seen != ("visible", ""):
        problems.append("the shown tab is %s after %r" % seen)
    state = evaluate(server, back, "document.visibilityState") if back else None
    if state != "hidden" or evaluate(server, back, "location.href") != url.replace("?push", "?pushed"):
        problems.append("the new tab is %s at %s" % (state, back and evaluate(server, back, "location.href")))
    return back, problems


def run_open(server, base, cell):
    """One `open/` cell: whether it holds, and what failed."""
    page = base + "/page.html"
    tabs = []
    try:
        if cell == "open/stays-active":
            tabs.append(tab_of(server.call("open_tab", {"url": page + "?front"})))
            back, problems = opened_behind(server, page, tabs[0], tabs[0])
            tabs.append(back)
        elif cell == "open/active-not-shown":
            tabs.append(tab_of(server.call("open_tab", {"url": page + "?a"})))
            tabs.append(tab_of(server.call("open_tab", {"url": page + "?shown"})))
            server.call("switch_tab", {"tab_id": tabs[0], "activate": False})
            back, problems = opened_behind(server, page + "?c", tabs[0], tabs[1])
            tabs.append(back)
        elif cell == "open/no-tab":
            for tab in json.loads(server.call("list_tabs", {}).text)["tabs"]:
                server.call("close_tab", {"tab_id": tab["tab_id"]})
            reply = server.call("open_tab", {"url": page, "background": True})
            body = json.loads(reply.text[reply.text.index("{"):]) if not reply.is_error else {}
            tabs.append(body.get("tab_id"))
            problems = []
            if body.get("active") is not True or active_tab(server) != tabs[0]:
                problems.append("open_tab answered %s, active %s" % (reply.short(120), active_tab(server)))
        else:
            tabs.append(tab_of(server.call("open_tab", {"url": page + "?front"})))
            url = page + ("?push" if cell == "open/history-pushed" else "?b")
            back, problems = opened_behind(server, url, tabs[0], tabs[0])
            tabs.append(back)
            if back and cell == "open/history-pushed":
                server.call("navigate", {"tab_id": back, "history": "back"})
                if evaluate(server, back, "location.href") != page + "?push":
                    problems.append("'back' reached %s" % evaluate(server, back, "location.href"))
            if back:
                reply = server.call("navigate", {"tab_id": back, "history": "back"})
                if "no previous page" not in reply.text:
                    problems.append("'back' from its first page answered %s" % reply.short(120))
        return not problems, "; ".join(problems)
    finally:
        for tab in tabs:
            if tab:
                server.call("close_tab", {"tab_id": tab})


OPEN = ["open/stays-active", "open/active-not-shown", "open/history", "open/history-pushed", "open/no-tab"]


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

    def report(cell, ok, detail):
        nonlocal failures, count
        count += 1
        failures += not ok
        print("%s %-22s %s" % ("PASS" if ok else "FAIL", cell, "" if ok else detail), flush=True)

    try:
        for cell, (tool, tool_args, wanted) in CELLS.items():
            if args.only and args.only != cell:
                continue
            try:
                ok, detail = run_cell(server, base, tool, tool_args, wanted)
            except Exception as error:  # a cell that cannot run is a failure
                ok, detail = False, str(error)[:220]
            report(cell, ok, detail)
        for cell, (tool, tool_args, wanted) in CELLS.items():
            if args.only and args.only != "behind/" + cell:
                continue
            try:
                ok, detail = run_cell(server, base, tool, tool_args, wanted, behind=True)
            except Exception as error:  # a cell that cannot run is a failure
                ok, detail = False, str(error)[:220]
            report("behind/" + cell, ok, detail)
        for cell in OPEN:
            if args.only and args.only != cell:
                continue
            try:
                ok, detail = run_open(server, base, cell)
            except Exception as error:  # a cell that cannot run is a failure
                ok, detail = False, str(error)[:220]
            report(cell, ok, detail)
        later = [cell for cell in LATER if not args.only or args.only in (cell, "later/" + cell)]
        if later:
            run_later(server, base, later, report)
    finally:
        server.close()
        httpd.shutdown()
    print("Background matrix (%s): %d cells, %d failure(s)" % (args.browser, count, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
