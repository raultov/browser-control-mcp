"""Which tabs list what a service worker logs, on one browser (#392).

A service worker serves every tab of its scope, and `get_console_logs` lists
its messages in each. Firefox gives a worker's console to one listener, the
last tab that began to follow it: of two tabs of a site only the newest
listed them, and Firefox has a tab follow the workers of its host, another
visitor's (an isolated tab's) too.

`tabs/...`: tabs of one site, opened one after another, in the background or
by the page; each must list what the worker logs, once and in order, whichever
of them makes it log, also a count, two workers of two scopes, a worker that
takes another's place, and after another tab cleared its own list.

`leave/...`: a tab that went to another site must list nothing the worker logs
meanwhile, and those that stay everything; back on the site, it lists again.

`close/...`: once the newest tab closes (close_tab, its page), the others must
go on listing.

`visitors/...`: a normal tab and isolated ones (#384) must each list their own
worker's messages alone, in whatever order they opened.

Usage (from the repository root):
    python3 -I tests/differential/service_worker_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only cell] [--visible]
Exits 1 when a cell fails.
"""

import argparse
import os
import re
import sys
import time
from http.server import BaseHTTPRequestHandler

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)

from isolation_matrix import ROOT, Cell, Check, Running, expect, serve, until  # noqa: E402

# Each worker marks its messages with its name (its script's query).
WORKER = """const name = new URL(location.href).searchParams.get('name');
oninstall = () => skipWaiting();
onactivate = event => event.waitUntil(clients.claim());
onmessage = event => {
  if (event.data === 'count') console.count(name + ' counted');
  else console.log(name + ':' + event.data);
  event.ports[0].postMessage(1);
};"""


class Site(BaseHTTPRequestHandler):
    """A page anywhere, and the worker's script at any .../sw.js."""

    def log_message(self, *args):
        pass

    def do_GET(self):
        script = self.path.split("?")[0].endswith("/sw.js")
        body = (WORKER if script else "<!doctype html><title>page</title><link rel=icon href=data:,>").encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/javascript" if script else "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


class Tabs(Cell):
    """The tabs of a cell, all at a scope of its own. Both browsers list in
    a tab what every worker of its origin logs, those of the cells before
    this one too: each worker's messages are marked with their cell."""
    cells = 0

    def __init__(self, running, options, site):
        super().__init__(running, options, site)
        Tabs.cells += 1
        self.scope, self.mark = "/scope%d/" % Tabs.cells, "cell%d-" % Tabs.cells

    def tab(self, **args):
        return self.open(self.scope, **args)

    def register(self, tab, name="sw", scope=None):
        """Has the worker `name` serve the page of `tab`."""
        scope = scope or self.scope
        self.on.js(tab, """
            await navigator.serviceWorker.register('%ssw.js?name=%s', {scope: '%s'});
            const serves = () => navigator.serviceWorker.controller?.scriptURL.endsWith('=%s');
            while (!serves()) await new Promise(done => setTimeout(done, 20)); 1""" % ((scope, self.mark + name) * 2))

    def post(self, tab, text):
        """The page of `tab` has its worker log `text`."""
        self.on.js(tab, """
            const channel = new MessageChannel();
            const done = new Promise(told => { channel.port1.onmessage = told; });
            navigator.serviceWorker.controller.postMessage('%s', [channel.port2]); await done; 1""" % text)

    def listed(self, tab, **args):
        """What the cell's workers logged, as the tab lists it, in order."""
        logs = self.on.call("get_console_logs", tab_id=tab, **args)
        lines = [line for line in logs.splitlines() if "(service worker)" in line]
        said = [re.search(self.mark + r"(\w+(:\w+| counted: \d+))", line) for line in lines]
        return [found.group(1) for found in said if found]

    def lists(self, tab, wanted, what="the tab"):
        until(what + " lists", lambda: self.listed(tab), wanted)

    def never(self, tab, wanted, what):
        """The tab lists `wanted`, and nothing more half a second later."""
        self.lists(tab, wanted, what)
        time.sleep(0.5)
        expect(what + " lists later", self.listed(tab), wanted)


# ---- tabs of one site ----

def tabs(count, posting):
    """`count` tabs, the worker logging before and after each opened; the
    page of tab number `posting` has it log."""
    def run(cell):
        opened, wanted = [cell.tab()], []
        cell.register(opened[0])
        for number in range(count):
            if number:
                opened.append(cell.tab())
            sender = opened[min(posting, number) if posting >= 0 else -1]
            cell.post(sender, "m%d" % number)
            wanted.append("sw:m%d" % number)
        for number, tab in enumerate(opened):
            # Chrome lists what was logged since a tab was served; Firefox
            # sends a new tab what the worker logged before too.
            until("tab %d lists" % number, lambda: cell.listed(tab)[-(count - number):], wanted[number:])
            got = cell.listed(tab)
            expect("tab %d, each once and in order" % number, got, wanted[-len(got):])
    return run


def tabs_background(cell):
    first = cell.tab()
    cell.register(first)
    behind = cell.tab(background=True)
    cell.post(first, "one")
    cell.lists(first, ["sw:one"], "the active tab")
    cell.lists(behind, ["sw:one"], "the tab behind")


def tabs_popup(cell):
    first = cell.tab()
    cell.register(first)
    popup = cell.popup(first, "window.child = open('%s'); 1" % cell.scope)
    time.sleep(1)
    cell.post(first, "one")
    cell.lists(first, ["sw:one"], "the opener")
    cell.lists(popup, ["sw:one"], "the popup")


def tabs_count(cell):
    first = cell.tab()
    cell.register(first)
    cell.post(first, "count")
    second = cell.tab()
    cell.post(first, "count")
    cell.post(second, "count")
    cell.lists(first, ["sw counted: %d" % n for n in (1, 2, 3)], "the first tab")
    until("the second tab lists", lambda: cell.listed(second)[-2:], ["sw counted: 2", "sw counted: 3"])


def tabs_two_scopes(cell):
    """Each tab must list its own scope's worker."""
    here, there = cell.scope + "a/", cell.scope + "b/"
    first, second = cell.open(here), cell.open(there)
    cell.register(first, "a", here)
    cell.register(second, "b", there)
    cell.post(first, "one")
    cell.post(second, "two")
    cell.post(first, "three")
    own = lambda tab, name: [line for line in cell.listed(tab) if line.startswith(name + ":")]
    until("the first tab lists", lambda: own(first, "a"), ["a:one", "a:three"])
    until("the second tab lists", lambda: own(second, "b"), ["b:two"])


def tabs_replaced(cell):
    """A worker that takes another's place serves the same tabs."""
    first = cell.tab()
    cell.register(first)
    second = cell.tab()
    cell.post(first, "one")
    cell.register(first, "next")
    cell.post(first, "two")
    for name, tab in (("the first tab", first), ("the second tab", second)):
        cell.lists(tab, ["sw:one", "next:two"], name)


def tabs_cleared(cell):
    first = cell.tab()
    cell.register(first)
    second = cell.tab()
    cell.post(first, "one")
    cell.lists(second, ["sw:one"], "the second tab")
    cell.lists(first, ["sw:one"], "the first tab")
    cell.listed(first, clear=True)
    cell.post(second, "two")
    cell.never(first, ["sw:two"], "the one cleared")
    cell.lists(second, ["sw:one", "sw:two"], "the other")


# ---- leave: a tab at another site ----

def leaving(newest):
    """The newest tab, or the first, goes to another site, and comes back."""
    def run(cell):
        first = cell.tab()
        cell.register(first)
        second = cell.tab()
        gone, stays = (second, first) if newest else (first, second)
        away = cell.site.replace("127.0.0.1", "localhost") + cell.scope
        cell.on.call("navigate", url=away, tab_id=gone)
        cell.post(stays, "away")
        cell.lists(stays, ["sw:away"], "the tab that stays")
        cell.never(gone, [], "the tab that left")
        cell.goto(gone, cell.scope)
        cell.post(stays, "back")
        cell.lists(stays, ["sw:away", "sw:back"], "the tab that stays, later")
        until("the tab that came back lists", lambda: cell.listed(gone)[-1:], ["sw:back"])
    return run


# ---- close: the newest tab closes ----

def closing(how):
    def run(cell):
        first = cell.tab()
        cell.register(first)
        newest = cell.popup(first, "window.child = open('%s'); 1" % cell.scope)
        time.sleep(1)
        cell.post(first, "one")
        how(cell, first, newest)
        until("the newest tab open", lambda: newest in cell.on.tabs(), False)
        time.sleep(0.5)
        cell.post(first, "two")
        cell.lists(first, ["sw:one", "sw:two"], "the tab left")
    return run


def by_tool(cell, first, newest):
    cell.on.call("close_tab", tab_id=newest)


def by_page(cell, first, newest):
    cell.on.js(first, "window.child.close(); 1")


# ---- visitors: normal and isolated tabs ----

def visitors(*isolated):
    """Tabs of different visitors, opened in this order, each with its own
    worker at the same URL."""
    def run(cell):
        opened = []
        for number, apart in enumerate(isolated):
            tab = cell.tab(**({"isolated": True} if apart else {}))
            cell.register(tab)
            cell.post(tab, "from%d" % number)
            opened.append(tab)
        for number, tab in enumerate(opened):
            cell.post(tab, "again%d" % number)
        for number, tab in enumerate(opened):
            wanted = ["sw:from%d" % number, "sw:again%d" % number]
            cell.never(tab, wanted, "visitor %d" % number)
    return run


CELLS = {
    "tabs/two": tabs(2, 0),
    "tabs/two-newest-posts": tabs(2, -1),
    "tabs/three": tabs(3, 0),
    "tabs/three-middle-posts": tabs(3, 1),
    "tabs/background": tabs_background,
    "tabs/popup": tabs_popup,
    "tabs/count": tabs_count,
    "tabs/two-scopes": tabs_two_scopes,
    "tabs/replaced": tabs_replaced,
    "tabs/cleared": tabs_cleared,
    "leave/newest": leaving(True),
    "leave/first": leaving(False),
    "close/close-tab": closing(by_tool),
    "close/by-page": closing(by_page),
    "visitors/isolated-last": visitors(False, True),
    "visitors/isolated-first": visitors(True, False),
    "visitors/two-isolated": visitors(True, True),
}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", help="a cell, or the start of some")
    parser.add_argument("--visible", action="store_true")
    options = parser.parse_args()

    site = "http://127.0.0.1:%d" % serve(Site)
    on, failures, cells = Running(options), 0, 0
    try:
        for name, run in CELLS.items():
            if options.only and not name.startswith(options.only):
                continue
            cells += 1
            detail, cell = "", Tabs(on, options, site)
            try:
                run(cell)
            except (Check, ValueError, KeyError, StopIteration, OSError) as wrong:
                detail = str(wrong) or repr(wrong)
                failures += 1
            cell.end()
            print("%s %-26s %s" % ("FAIL" if detail else "PASS", name, detail), flush=True)
    finally:
        on.close()
    print("Service worker matrix (%s): %d cells, %d failure(s)" % (options.browser, cells, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
