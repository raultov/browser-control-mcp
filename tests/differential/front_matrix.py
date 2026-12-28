"""The tab the browser shows after an input action has a page show another, on one browser.

The active tab is the one in front. A page shows another when it opens one
and, on Chrome, also when it uses a window that is open again, by its name, or
focuses it (#417: that one stayed in front, and the active tab hidden).

Each way, from a click (`click/`), from the Enter key (`key/`), in a tab in the
background (`behind/`), and from a handler that then opens a dialog (`alert/`,
for a tab it opens), must leave the active tab active and shown, and every other
one hidden but a window of its own; and the reply must name the tab opened, or
the open one shown. An active tab that was not in front (`switch_tab` with
`activate: false`) must not be brought there (`apart/`).

Usage (from the repository root):
    python3 -I tests/differential/front_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only cell] [--visible]
Exits 1 when a cell fails.
"""

import argparse
import os
import re
import sys
from http.server import BaseHTTPRequestHandler

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)

from isolation_matrix import ROOT, Cell, Check, Running, expect, serve  # noqa: E402

# `help` is the name of a window each cell opens first.
PAGE = """<!doctype html><title>page</title><link rel=icon href=data:,>
<a id=link-new target=_blank href="/new">new</a> <a id=link-named target=help href="/help?link">named</a>
<form target=help action=/help><button id=form-named name=by value=form>form</button></form>
<button id=open-new>open</button> <button id=window>window</button> <button id=open-named>named</button>
<button id=open-same>same</button> <button id=focus>focus</button> <button id=nothing>nothing</button>
<script>const ways = { 'open-new': () => open('/new'), 'window': () => open('/new', '_blank', 'width=300,height=200'),
  'open-named': () => open('/help?open', 'help'), 'open-same': () => open('', 'help'), 'focus': () => help.focus(), 'nothing': () => {} };
window.then = () => {};
for (const [id, way] of Object.entries(ways)) document.getElementById(id).onclick = () => { way(); then() }</script>"""
OPENS = ["link-new", "open-new", "window"]
SHOWS = ["link-named", "form-named", "open-named", "open-same", "focus"]
STATE = "document.visibilityState"


class Site(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        page = PAGE.encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(page)))
        self.end_headers()
        self.wfile.write(page)


class Shown(Cell):
    """A page with a window of its open, which it names `help`."""

    def __init__(self, running, options, site):
        super().__init__(running, options, site)
        self.page = self.open("/page")
        self.help = self.popup(self.page, "window.help = open('/help', 'help'); 1")
        running.call("switch_tab", tab_id=self.page)

    def click(self, way):
        return self.on.call("click_element", selector="#" + way, tab_id=self.page)

    def key(self, way):
        return self.on.call("press_key", selector="#" + way, key="Enter", tab_id=self.page)

    def check(self, way, active, reply):
        """`active` must be active and shown, the others hidden, and the reply name the tab `way` shows."""
        tabs = self.on.tabs()
        new = [tab for tab in tabs if tab not in self.known]
        self.closing += new
        expect("the active tab", self.on.active(), active)
        shown = [tab for tab in self.closing if self.on.js(tab, STATE) == "visible"]
        expect("the tabs shown", shown, [active] + (new if way == "window" else []))
        named = r"The action opened tab %s\b" % new[0] if new else r"The action showed tab %s \(http" % self.help
        wanted = way in OPENS or self.options.browser == "chrome"
        expect("the reply names the tab, in %r" % reply[:400], bool(re.search(named, reply)), wanted)

    def run(self, act, way):
        self.known = set(self.on.tabs())
        return act(way)


def click(cell, way):
    cell.check(way, cell.page, cell.run(cell.click, way))


def key(cell, way):
    cell.check(way, cell.page, cell.run(cell.key, way))


def behind(cell, way):
    """The action in a tab in the background."""
    front = cell.open("/front")
    cell.check(way, front, cell.run(cell.click, way))


def alert(cell, way):
    """The page opens a dialog once it opened the tab."""
    cell.on.js(cell.page, "window.then = () => alert('done'); 1")
    said = cell.run(cell.click, way)
    expect("the reply names the dialog, in %r" % said[:400], '"done"' in said, True)
    cell.on.call("handle_dialog", accept=True, tab_id=cell.page)
    cell.check(way, cell.page, said)


def apart(cell, way):
    """The active tab is not the one in front, which stays there."""
    front = cell.open("/front")
    cell.on.call("switch_tab", tab_id=cell.page, activate=False)
    cell.run(cell.click, way)
    expect("the active tab", cell.on.active(), cell.page)
    expect("the tab in front", cell.on.js(front, STATE), "visible")


def cells():
    for name, run in (("click", click), ("key", key), ("behind", behind)):
        for way in OPENS + SHOWS:
            yield "%s/%s" % (name, way), run, way
    for way in ("open-new", "window"):
        yield "alert/%s" % way, alert, way
    yield "apart/nothing", apart, "nothing"


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", help="a cell (click/focus), or the start of some")
    parser.add_argument("--visible", action="store_true")
    options = parser.parse_args()

    site = "http://127.0.0.1:%d" % serve(Site)
    running, failures, count = Running(options), 0, 0
    try:
        for name, run, way in cells():
            if options.only and not name.startswith(options.only):
                continue
            count += 1
            detail, cell = "", None
            try:
                cell = Shown(running, options, site)
                run(cell, way)
            except (Check, ValueError, KeyError, IndexError, OSError) as wrong:
                detail = str(wrong) or repr(wrong)
                failures += 1
            finally:
                if cell:
                    cell.end()
            print("%s %-20s %s" % ("FAIL" if detail else "PASS", name, detail), flush=True)
    finally:
        running.close()
    print("Front matrix (%s): %d cells, %d failure(s)" % (options.browser, count, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
