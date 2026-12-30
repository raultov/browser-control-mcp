"""The tools that scroll an element into view, on pages that scrolling snaps, on
one browser.

On a page whose root has a `scroll-snap-type`, Firefox moves twice for one
`scrollIntoView`: at once to where it snaps, and some 20 ms later to the place
asked for, which it leaves no more. A tool that read the page between the two
said a place the page left, and a capture put the scroll back before the
second move, which then moved the page (#439). Here an element of the first
screen (`near`) and one further on (`far`) are acted on in each way a page may
snap (WAYS), by each tool that scrolls to one (TOOLS). The page must be where
the tool left it 0.3 s later: where it was after a capture, where the reply
says after a `scroll`, and where the element got its event after an input, and
these where it snaps for the element. Its root must have the style it had.

Chrome moves once, to where the page snaps. Both must refuse what the snapping
keeps out of the window.

Usage (from the repository root):
    python3 -I tests/differential/snap_matrix.py [--browser chrome|firefox]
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

from isolation_matrix import ROOT, Cell, Check, Running, body, expect, serve  # noqa: E402

# Longer than the second move takes to come.
LATER = 0.3
# Without a scroll bar, which would leave a window lower than a screen.
STYLE = """html, body { margin: 0 } html { scrollbar-width: none } section { height: 100vh; position: relative; scroll-snap-align: start }
button, .slot, .editor { position: absolute; box-sizing: border-box; width: 100px; height: 40px; margin: 0; padding: 0; border: 0 }
.editor { overflow: hidden } textarea { position: absolute; width: 1px; height: 1px; padding: 0; border: 0; opacity: 0 }
iframe { position: absolute; left: 20px; width: 600px; height: 150px; border: 0 }"""
# What an element got, with the place of the page at that moment.
SCRIPT = """<script>
const told = (what, id) => { try { top.got.push([what, id, ...top.place()]); } catch (e) { top.postMessage([what, id], '*'); } };
if (top === window) {
  window.got = []; window.place = () => [scrollX, scrollY].map(Math.round);
  addEventListener('message', e => got.push([...e.data, ...place()]));
}
for (const type of ['click', 'mouseover', 'dragstart', 'drop']) addEventListener(type, e => { if (e.target.id) told(type, e.target.id); });
addEventListener('dragover', e => { if (e.target.className === 'slot') e.preventDefault(); });
for (const editor of document.querySelectorAll('.editor')) editor.addEventListener('click', () => editor.firstChild.focus());
</script>"""


def things(name, down, left=50):
    """What the tools act on, `down` the screen: a button, one to drag, where to drop it, and a code editor."""
    return ("<button id={0} style='left:{2}px;top:{1}'>{0}</button>"
            "<button id={0}-card draggable=true style='left:{3}px;top:{1}'>card</button>"
            "<div id={0}-slot class=slot style='left:{4}px;top:{1};background:#cfc'>slot</div>"
            "<div id={0}-editor class=editor style='left:{5}px;top:{1};background:#ccf'>"
            "<textarea id={0}-keys></textarea></div>").format(name, down, left, left + 120, left + 240, left + 360)


def screens(down="80vh"):
    """Three screens, the first two with something to act on."""
    return "<section>%s</section><section>%s</section><section></section>" % (things("near", down), things("far", down))


def framed(path):
    """Three screens, the first two with a frame."""
    frame = "<section><iframe id=%s-frame src='%s?%s' style='top:75vh'></iframe></section>"
    return frame % ("near", path, "near") + frame % ("far", path, "far") + "<section></section>"


# How a page snaps: its style, what is in it, the attributes of its root and
# its Content-Security-Policy. `far`: where the page snaps for the element
# further on, in windows (0, 0 for `near`). `out`: that keeps it out of the
# window. `back`: a box goes back from the element for `scroll`, which moves it
# sideways only as far as it must. `within`: where the elements are.
WAYS = {
    "screens": {"css": "html { scroll-snap-type: y mandatory }", "body": screens()},
    # Only near the place it snaps to.
    "proximity": {"css": "html { scroll-snap-type: y proximity }", "body": screens("70vh")},
    "both-axes": {"css": "html { scroll-snap-type: both mandatory } body { width: 200vw }", "body": screens()},
    # Right to left, along a sheet that starts at its right edge.
    "sideways": {"far": [-1, 0], "html": "dir=rtl", "css": """html { scroll-snap-type: x mandatory } body { display: flex; width: 300vw }
        section { flex: 0 0 100vw; direction: ltr }""", "body": "<section>%s</section><section>%s</section><section></section>"
                 % (things("near", "40vh", 2), things("far", "40vh", 2))},
    "first-screen-only": {"css": "html { scroll-snap-type: y mandatory } section + section { scroll-snap-align: none }",
                          "body": screens(), "far": [0, 0], "out": True},
    "smooth": {"css": "html { scroll-snap-type: y mandatory; scroll-behavior: smooth }", "body": screens()},
    # What no rule of a stylesheet can go over: an important one in a layer.
    "important": {"css": "@layer base { html { scroll-snap-type: y mandatory !important } }", "body": screens()},
    "in-its-style": {"html": "style='color: black; scroll-snap-type: y mandatory;'", "css": "", "body": screens()},
    # Its policy lets no script write a style attribute.
    "policy": {"css": "html { scroll-snap-type: y mandatory }", "body": screens().replace(" style=", " data-style="),
               "policy": "style-src 'nonce-it'"},
    # A box that snaps, on a page that does.
    "carousel": {"css": """html { scroll-snap-type: y mandatory }
        .box { position: absolute; top: 60vh; width: 600px; height: 200px; display: flex; overflow-x: auto; scroll-snap-type: x mandatory }
        .box > div { flex: 0 0 600px; position: relative; scroll-snap-align: start }""",
                 "body": "<section><div class=box><div></div><div>%s</div></div></section>"
                         "<section><div class=box><div></div><div>%s</div></div></section><section></section>"
                         % (things("near", "100px"), things("far", "100px")), "back": True},
    "frame": {"css": "html { scroll-snap-type: y mandatory }", "body": framed("/framed"), "within": "#%s-frame >>> "},
    "frame-of-another-origin": {"css": "html { scroll-snap-type: y mandatory }", "body": framed("http://localhost:%PORT%/framed"),
                                "within": "of its number"},
}


class Site(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        path, _, name = self.path.partition("?")
        way = {"css": "", "body": things(name, "60px")} if path == "/framed" else WAYS[path[1:]]
        css, html = STYLE + way["css"], way["body"].replace("%PORT%", str(self.server.server_address[1]))
        if "policy" in way:
            # Its elements are placed by script, as such a page does.
            html += "<script>for (const e of document.querySelectorAll('[data-style]')) e.style.cssText = e.dataset.style;</script>"
        page = ("<!doctype html><html %s><head><title>snaps</title><link rel=icon href=data:,><style nonce=it>%s</style></head>"
                "<body>%s%s</body></html>" % (way.get("html", ""), css, html, SCRIPT)).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        if "policy" in way:
            self.send_header("Content-Security-Policy", way["policy"])
        self.send_header("Content-Length", str(len(page)))
        self.end_headers()
        self.wfile.write(page)


ROOT_STYLE = "[document.documentElement.getAttribute('style'), getComputedStyle(document.documentElement).scrollSnapType]"


class On(Cell):
    """A tab on a page that snaps in one way."""

    def __init__(self, running, options, site, way):
        super().__init__(running, options, site)
        self.way = WAYS[way]
        self.tab = self.open()
        self.path = "/" + way

    def fresh(self, name):
        """The page loaded again, and what the elements' names begin with."""
        self.goto(self.tab, self.path)
        self.style = self.js(ROOT_STYLE)
        within = self.way.get("within", "")
        if within == "of its number":
            # The frames in the order of the page, after the page's own.
            shown = self.on.call("snapshot", tab_id=self.tab)
            numbers = [part.split("]")[0] for part in shown.split("[frame=")[1:]]
            within = numbers[name == "far"] + " >>> "
        return (within % name if "%s" in within else within) + "#" + name

    def js(self, code):
        return self.on.js(self.tab, code)

    def place(self):
        return self.js("place()")

    def snapped(self, name):
        """Where the page snaps for the element."""
        across, down = self.way.get("far", [0, 1]) if name == "far" else [0, 0]
        return self.js("[%d * innerWidth, %d * innerHeight]" % (across, down))

    def call(self, tool, **args):
        return self.on.call(tool, tab_id=self.tab, **args)

    def stays(self, there, after):
        """The page must be at `there` still, and its root as it was."""
        time.sleep(LATER)
        expect("where the page is %.1f s after %s" % (LATER, after), self.place(), there)
        expect("the style of its root", self.js(ROOT_STYLE), self.style)

    def refused(self, tool, **args):
        """What the snapping keeps out of the window is refused."""
        said = self.on.refused(tool, tab_id=self.tab, **args)
        if "outside the" not in said:
            raise Check("%s says %r" % (tool, said))
        self.stays(self.snapped("far"), "%s was refused" % tool)


def capture(on, name):
    element = on.fresh(name)
    before = on.place()
    shot = on.on.server.call("capture_screenshot", {"selector": element, "tab_id": on.tab})
    if shot.is_error or shot.images != [(100, 40)]:
        raise Check("capture_screenshot: %s %s" % (shot.images, shot.short(200)))
    on.stays(before, "the capture of %s" % name)


def scroll(on, name):
    said = body(on.call("scroll", selector=on.fresh(name)))
    seen = "back" not in on.way and not ("out" in on.way and name == "far")
    expect("whether %s is in view" % name, said["element_in_view"], seen)
    if on.way.get("within") == "of its number":
        return  # It says where the frame is, which does not scroll.
    if not on.way.get("within"):
        expect("where scroll says the page is", [round(said["after"][side]) for side in "xy"], on.snapped(name))
    on.stays(on.snapped(name), "scroll to %s" % name)


def got(on, name, tool, *wanted):
    """The elements must have got the events `wanted`, `(type, id)`, one after
    another, where the page snaps, and it must stay there."""
    events = [event for event in on.js("got") if tuple(event[:2]) in wanted]
    expect("what they got", [tuple(event[:2]) for event in events], list(wanted))
    if on.way.get("within") != "of its number":
        expect("the places of the page meanwhile", [event[2:] for event in events], [on.snapped(name)] * len(events))
        on.stays(on.snapped(name), "%s of %s" % (tool, name))


def acted(on, name, tool, args, *wanted):
    if on.way.get("out") and name == "far":
        return on.refused(tool, **args)
    on.call(tool, **args)
    got(on, name, tool, *wanted)


def click(on, name):
    acted(on, name, "click_element", {"selector": on.fresh(name)}, ("click", name))


def hover(on, name):
    acted(on, name, "hover", {"selector": on.fresh(name)}, ("mouseover", name))


def drag(on, name):
    element = on.fresh(name)
    acted(on, name, "drag", {"from": element + "-card", "to": element + "-slot"},
          ("dragstart", name + "-card"), ("drop", name + "-slot"))


def fill(on, name):
    """Into a code editor: its box is scrolled to and clicked, and the keys go to a hidden field."""
    element = on.fresh(name)
    if on.way.get("out") and name == "far":
        return
    on.call("fill_input", selector=element + "-keys", text="typed")
    got(on, name, "fill_input", ("click", name + "-editor"))
    if on.way.get("within") != "of its number":
        frame = "document.getElementById('%s-frame').contentDocument" % name if on.way.get("within") else "document"
        expect("what the editor holds", on.js("%s.getElementById('%s-keys').value" % (frame, name)), "typed")


TOOLS = {"capture": capture, "scroll": scroll, "click": click, "hover": hover, "drag": drag, "fill": fill}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", help="a cell (screens/capture), or the start of some")
    parser.add_argument("--visible", action="store_true")
    options = parser.parse_args()

    site = "http://127.0.0.1:%d" % serve(Site)
    running, failures, cells = Running(options), 0, 0
    try:
        for way in WAYS:
            for tool, run in TOOLS.items():
                name = "%s/%s" % (way, tool)
                if options.only and not name.startswith(options.only):
                    continue
                if (way, tool) == ("frame-of-another-origin", "capture"):
                    print("SKIP %-32s capture_screenshot takes no element of such a frame" % name, flush=True)
                    continue
                cells += 1
                wrong, cell = [], None
                for element in ("near", "far"):
                    try:
                        cell = cell or On(running, options, site, way)
                        run(cell, element)
                    except (Check, ValueError, KeyError, IndexError, OSError) as error:
                        wrong.append("%s: %s" % (element, str(error) or repr(error)))
                if cell:
                    cell.end()
                failures += bool(wrong)
                print("%s %-32s %s" % ("FAIL" if wrong else "PASS", name, "; ".join(wrong)), flush=True)
    finally:
        running.close()
    print("Snap matrix (%s): %d cells, %d failure(s)" % (options.browser, cells, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
