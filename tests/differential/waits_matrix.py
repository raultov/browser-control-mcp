"""The tools that wait for the page, on pages that settle no wait, on one browser.

A tool may wait for something of the page (what its focus handlers queued, two
drawn frames, a resize, its animations, its position) with the page's own
timers, frames and events. Some pages run none of a snippet's callbacks, and the
call failed after its 10 s command timeout (#418): the server keeps the time
too. Each kind of page:

`plain`: an ordinary one, whose waits settle.
`sandbox`: sent with `Content-Security-Policy: sandbox`, its scripts off.
`disabled`: its scripts off by `Emulation.setScriptExecutionDisabled` (Chrome).
`frame`: an `<iframe sandbox>`, whose elements the tools reach by its number.
`clock`: a clock of the page's in place of its timers and frames, as a test's
fake one, which nothing moves on.

Each tool must do on it what it does on the plain one, or say why not, within
4 s, and a click or a hover in the frame within 0.8 s (it waited 1 s for the
mouse to be seen by a listener that never ran).

Usage (from the repository root):
    python3 -I tests/differential/waits_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only cell] [--visible]
Exits 1 when a cell fails.
"""

import argparse
import os
import sys
import time
from http.server import BaseHTTPRequestHandler

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)

from isolation_matrix import ROOT, Cell, Check, Running, body, expect, serve, until  # noqa: E402

LIMIT, SOON = 4, 0.8
# A clock nothing moves on, as sinon's or a test runner's fake timers.
CLOCK = "<script>window.setTimeout = window.setInterval = window.requestAnimationFrame = () => 0;</script>"
# What each tool does shows in the outline: the values, the box checked, a
# text only the hovered button shows. `#moving` is animated for longer than a
# drag waits.
PAGE = """<!doctype html><title>page</title><link rel=icon href=data:,>%s<style>
body { margin: 0; height: 600px } body > * { position: absolute; left: 10px; width: 100px; height: 20px; margin: 0 }
#moving { top: 400px; animation: fade 60s } @keyframes fade { from { opacity: .4 } to { opacity: 1 } }
#shown { top: 120px; display: none } #over:hover + #shown { display: block }
</style>
<input id=text aria-label=text style="top:10px"><textarea id=area aria-label=area style="top:40px">before </textarea>
<input id=box type=checkbox aria-label=box style="top:70px"><button id=over style="top:95px">over</button><p id=shown>hovered</p>
<div id=from draggable=true style="top:160px;background:#fcc">from</div>
<div id=to style="top:200px;background:#ccf" ondragover="event.preventDefault()" ondrop="this.textContent = 'dropped'">to</div>
<div id=moving>moving</div>%s"""
FRAMED = """<!doctype html><title>framed</title><link rel=icon href=data:,><style>body { margin: 0 }</style>
<iframe sandbox src=/inner style="border:0;width:500px;height:500px"></iframe>"""


class Site(BaseHTTPRequestHandler):
    """The pages, and an image that comes after a second."""

    def log_message(self, *args):
        pass

    def do_GET(self):
        path = self.path.split("?")[0]
        if path == "/slow.png":
            time.sleep(1)
        slow = "<img src='/slow.png?%f'>" % time.time() if path.endswith("-slow") else ""
        page = FRAMED if path == "/frame" else PAGE % (CLOCK if path.startswith("/clock") else "", slow)
        self.send_response(200)
        self.send_header("Content-Type", "image/png" if path == "/slow.png" else "text/html")
        # Left, the page is not kept: a move back loads it.
        self.send_header("Cache-Control", "no-store")
        if path.startswith("/sandbox"):
            self.send_header("Content-Security-Policy", "sandbox")
        body = b"" if path == "/slow.png" else page.encode()
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


class On(Cell):
    """A tab on a page of `kind`, and what its tools do there."""

    def __init__(self, running, options, site, kind):
        super().__init__(running, options, site)
        self.kind = kind
        self.act_in(self.open())
        self.goto(self.tab, "/" + kind)
        # The frame's number, by which its elements are named.
        self.within = "f%s >>> " % self.shows().split("[frame=f")[1].split("]")[0] if kind == "frame" else ""

    def act_in(self, tab):
        """`tab` is the cell's from now on."""
        self.tab = tab
        if self.kind == "disabled":
            self.on.call("send_cdp_command", method="Emulation.setScriptExecutionDisabled",
                         params='{"value": true}', tab_id=tab)

    def at(self, selector):
        return self.within + selector

    def shows(self):
        return self.on.call("snapshot", tab_id=self.tab)

    def do(self, tool, limit=LIMIT, **args):
        """`tool`'s reply, which must come within `limit` seconds."""
        before = time.time()
        said = self.on.call(tool, tab_id=self.tab, **args)
        took = time.time() - before
        if took > limit:
            raise Check("%s took %.1f s" % (tool, took))
        return said

    def expect_shown(self, *texts):
        shown = self.shows()
        for text in texts:
            if text not in shown:
                raise Check("%r is not in %r" % (text, shown[:900]))


def fill(cell):
    cell.do("fill_input", selector=cell.at("#text"), text="typed")
    cell.do("fill_input", selector=cell.at("#area"), text="after", append=True)
    cell.expect_shown('"typed"', '"before after"')


def form(cell):
    fields = [{"selector": cell.at("#text"), "value": "one"}, {"selector": cell.at("#area"), "value": "two"},
              {"selector": cell.at("#box"), "value": "true"}]
    cell.do("fill_form", fields=fields)
    cell.expect_shown('"one"', '"two"', "[checked]")


def click(cell):
    cell.do("click_element", SOON, selector=cell.at("#box"))
    cell.expect_shown("[checked]")


def hover(cell):
    cell.do("hover", SOON, selector=cell.at("#over"))
    cell.expect_shown("hovered")


def click_point(cell):
    cell.do("click_element", x=20, y=80)
    cell.expect_shown("[checked]")


def hover_point(cell):
    cell.do("hover", x=20, y=105)
    cell.expect_shown("hovered")


def drag(cell):
    cell.do("drag", **{"from": cell.at("#from"), "to": cell.at("#to")})
    if cell.kind in ("plain", "clock"):
        cell.expect_shown("dropped")


def size(cell):
    seen = body(cell.do("emulate", width=500, height=400))
    expect("the size the page sees", (seen["width"], seen["height"]), (500, 400))
    seen = body(cell.do("emulate", reset=True))
    expect("the size it sees after a reset", seen["width"] == 500, False)


def position(cell):
    """The position the page reads, or why it reads none."""
    seen = body(cell.do("emulate", geolocation={"latitude": 1, "longitude": 2}))["geolocation"]
    if cell.kind in ("plain", "clock"):
        expect("the position the page reads", (seen["latitude"], seen["longitude"]), (1, 2))
    else:
        expect("why there is none", "scripts are off" in str(seen), True)


def back(cell):
    """A move back to a page that takes a second to load, in a popup: a page
    with an opener is not kept, to be shown again at once."""
    opener, known = cell.open("/plain"), cell.on.tabs()
    cell.on.js(opener, "window.child = open('about:blank'); 1", user_gesture=True)
    until("the tabs", lambda: len(cell.on.tabs()), len(known) + 1)
    popup = next(tab for tab in cell.on.tabs() if tab not in known)
    cell.closing.append(popup)
    cell.act_in(popup)
    cell.goto(cell.tab, "/%s-slow" % cell.kind)
    cell.goto(cell.tab, "/plain")
    before = time.time()
    said = body(cell.do("navigate", history="back"))
    expect("it was loaded again", time.time() - before > 0.9, True)
    expect("what the move notes", said.get("notes"), None)
    expect("the page's state", cell.on.js(cell.tab, "document.readyState"), "complete")


TOOLS = {"fill": fill, "form": form, "click": click, "hover": hover, "click-point": click_point,
         "hover-point": hover_point, "drag": drag, "size": size, "position": position, "back": back}
KINDS = ["plain", "sandbox", "disabled", "frame", "clock"]
# What a cell cannot be: the tab's own, not its frame's.
OF_THE_TAB = ("size", "position", "back")


def skipped(browser, kind, tool):
    if kind == "disabled" and browser == "firefox":
        return "no command turns a page's scripts off"
    if kind == "frame" and tool in OF_THE_TAB:
        return "it is the tab's, not a frame's"
    return None


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", help="a cell (sandbox/fill), or the start of some")
    parser.add_argument("--visible", action="store_true")
    options = parser.parse_args()

    site = "http://127.0.0.1:%d" % serve(Site)
    running, failures, cells = Running(options), 0, 0
    try:
        for kind in KINDS:
            for tool, run in TOOLS.items():
                name = "%s/%s" % (kind, tool)
                if options.only and not name.startswith(options.only):
                    continue
                why = skipped(options.browser, kind, tool)
                if why:
                    print("SKIP %-21s %s" % (name, why), flush=True)
                    continue
                cells += 1
                detail, cell = "", None
                try:
                    cell = On(running, options, site, kind)
                    run(cell)
                except (Check, ValueError, KeyError, IndexError, OSError) as wrong:
                    detail = str(wrong) or repr(wrong)
                    failures += 1
                finally:
                    if cell:
                        cell.end()
                print("%s %-21s %s" % ("FAIL" if detail else "PASS", name, detail), flush=True)
    finally:
        running.close()
    print("Waits matrix (%s): %d cells, %d failure(s)" % (options.browser, cells, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
