"""What an input tool says and does when a breakpoint or a dialog blocks the page while it
runs, on one browser.

Chrome answers the input it is sent for a blocked page at once, as done, and drops it;
Firefox drops it too, and finds `<html>` at every point of a paused page. A click was so
answered as made, and the page got none (#463).

`pause <moment>/<tool>` and `alert <moment>/<tool>`: the page pauses, or opens an alert,
at that moment of the call: in a handler of an event that the tool leads to (`scroll`,
as it scrolls its element into view, `mousedown`...), or a moment after it, in what that
handler left for later (`+timer`, `+frame`). Within 3 s the reply must name what blocks
it, unless nothing does, and say what the page then gets once it runs again: the whole
of an action told as done, nothing of one told as not done, and no button or key left
held. The next click must be made, once (one that came after a drag so stopped was its
drop, on Chrome).

`other/<tool>`: a worker, or a frame of another origin, pauses while a tool reads the
page, which answers all the same: so must the tool (Firefox failed), and a click told as
not made must not blame what report_changes reads. One that makes the frame pause as the
button goes down must be made, once, and told so.

Usage (from the repository root):
    python3 -I tests/differential/blocked_input_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only cell] [--part K/N] [--visible]
Exits 1 when a cell fails.
"""

import argparse
import json
import os
import re
import sys
import time
from urllib.parse import urlencode

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path[:0] = [HERE, os.path.join(ROOT, "tests", "compare")]

from mcp_client import Server  # noqa: E402
from siteserver import Site  # noqa: E402
from targets import add_part, in_part  # noqa: E402

LIMIT_MS = 3000
FILE = os.path.join(ROOT, "README.md")
# What blocks the page, and how a reply names it.
NAMED = {"pause": "paused in the debugger", "alert": "JavaScript alert dialog"}

# Line 2 (0-based) is hit()'s. `stop` names the event whose handler calls it, once.
PAGE = """<!doctype html><html lang=en><title>pausing</title><meta charset=utf-8><link rel=icon href=data:,>
<script>function hit() {
  return 1;
}
var stop = '', later = '', got = {};
const held = { timer: setTimeout, frame: requestAnimationFrame };
const heard = event => {
  got[event.type] = (got[event.type] ?? 0) + 1;
  if (stop !== event.type) return;
  stop = '';
  later ? held[later].call(window, () => hit()) : hit();
};
for (const type of ['scroll', 'focus', 'pointermove', 'mouseover', 'mousedown', 'mouseup', 'click', 'keydown', 'keyup',
  'beforeinput', 'input', 'change', 'wheel', 'dragstart', 'drop']) addEventListener(type, heard, true);
</script><style>div { margin: 4px }</style>
<div><button id=go>Go</button></div><div style="height: 3000px"></div>
<div><button id=far>Far</button><input id=field aria-label=field><input type=checkbox id=check aria-label=check>
<select id=list aria-label=list><option>one<option>two</select><input type=file id=file aria-label=file></div>
<div id=from draggable=true>from</div><div id=to ondragover="event.preventDefault()">to</div>
<div style="height: 3000px"></div>"""
LINE = 2

# A page whose frame of another origin and worker pause at a time of their own, 150 ms after they are told,
# while the page takes longer to be read: it runs on. Line 1 of each is hit()'s.
OTHER = """<!doctype html><html lang=en><title>others</title><meta charset=utf-8><link rel=icon href=data:,>
<script>
const worker = new Worker('%(worker)s');
customElements.define('x-slow', class extends HTMLElement {
  get checked() { const until = Date.now() + 450; while (Date.now() < until); return false; }
});
var clicks = 0;
</script>
<button id=go onclick="clicks++">Go</button><x-slow>slow</x-slow><iframe id=frame src="%(frame)s"></iframe>"""
WORKER = """function hit() {
  return 1;
}
onmessage = event => setTimeout(hit, event.data);
"""
WORKER_AT = "/raw?" + urlencode({"type": "text/javascript", "hex": WORKER.encode().hex()})
FRAME = """<!doctype html><title>frame</title><script>function hit() {
  return 1;
}
onmessage = event => setTimeout(hit, event.data);
</script>in the frame"""

CLICK = ("mousedown", "mouseup", "click")
# What each tool is called with, what the page must have got once it runs again when the call says it is done, and
# what it must not when the call failed: event names, or a check of its values.
TOOLS = {
    "click_element": ({"selector": "#far"}, CLICK, CLICK),
    "click_element, in view": ({"selector": "#go"}, CLICK, CLICK),
    "click_element, report_changes": ({"selector": "#far", "report_changes": True}, CLICK, CLICK),
    "click_element, a point": ({"x": 20, "y": 20}, CLICK, CLICK),
    "hover": ({"selector": "#far"}, ("pointermove",), ()),
    "hover, report_changes": ({"selector": "#far", "report_changes": True}, ("pointermove",), ()),
    "press_key": ({"selector": "#field", "key": "a"}, ("keydown", "keyup", "field=a"), ("keydown",)),
    "fill_input": ({"selector": "#field", "text": "abc"}, ("field=abc",), ()),
    "fill_input, a list": ({"selector": "#list", "text": "two"}, ("list=two", "change"), ()),
    "fill_form": ({"fields": [{"selector": "#field", "value": "x"}, {"selector": "#check", "value": "true"}]},
                  ("field=x", "check=true", "change"), ("check=true",)),
    "drag": ({"from": "#from", "to": "#to"}, ("mousedown", "drop"), ("drop",)),
    "upload_file": ({"selector": "#file", "paths": [FILE]}, ("file=1", "change"), ()),
    "scroll, the wheel": ({"wheel": True, "y": 200}, ("wheel",), ()),
}
# The moments a tool is paused at, by the event its handler hears.
AT = {
    "scroll": ("click_element", "click_element, report_changes", "hover", "hover, report_changes", "press_key",
               "fill_input", "fill_form", "drag"),
    "focus": ("click_element", "press_key", "fill_input", "fill_form"),
    "pointermove": ("click_element", "click_element, in view", "click_element, a point", "hover", "fill_form", "drag"),
    "mouseover": ("click_element", "click_element, a point", "hover", "hover, report_changes", "fill_form", "drag"),
    "mousedown": ("click_element", "click_element, in view", "click_element, a point", "fill_form", "drag"),
    "mouseup": ("click_element", "click_element, report_changes", "fill_form"),
    "click": ("click_element", "click_element, report_changes", "fill_form"),
    "keydown": ("press_key", "fill_input", "fill_form"),
    "keyup": ("press_key", "fill_input", "fill_form"),
    "beforeinput": ("press_key", "fill_input"),
    "input": ("press_key", "fill_input", "fill_input, a list", "fill_form", "upload_file"),
    "change": ("fill_input, a list", "fill_form", "upload_file"),
    "wheel": ("scroll, the wheel",),
    "dragstart": ("drag",),
}
# The handlers that leave the pause for later.
LATER = {
    "timer": {"mouseover": ("click_element", "hover", "drag"), "mousedown": ("click_element", "drag"),
              "click": ("click_element", "fill_form"), "keydown": ("press_key", "fill_input"),
              "keyup": ("press_key", "fill_input"), "focus": ("press_key", "fill_input"),
              "scroll": ("click_element", "scroll, the wheel")},
    "frame": {"mouseover": ("click_element", "hover", "drag"), "mousedown": ("click_element",),
              "click": ("click_element",), "keydown": ("press_key",), "focus": ("press_key", "fill_input"),
              "scroll": ("click_element",)},
}


def told(reply):
    """The JSON in `reply`, after its words."""
    if "{" not in reply.text:
        raise ValueError("no JSON in: " + reply.text)
    return json.loads(reply.text[reply.text.index("{"):])


class Page:
    def __init__(self, server, site):
        self.server, self.site, self.block = server, site, "pause"

    def call(self, tool, **args):
        return self.server.call(tool, args, timeout=90)

    def url(self, html, origin=None, **query):
        return (origin or self.site.url)("/page?" + urlencode({"html": html, **query}))

    def value(self, expression):
        return told(self.call("evaluate_js", expression=expression))["value"]

    def blocked(self):
        if self.block == "alert":
            return "dialog is open" in self.call("evaluate_js", expression="1").text
        return not self.call("call_stack").is_error

    def paused(self, within=0.0):
        """Whether something is paused, or a dialog open, or is `within` some seconds."""
        until = time.monotonic() + within
        while True:
            if self.blocked():
                return True
            if time.monotonic() > until:
                return False
            time.sleep(0.02)

    def run_on(self):
        """Lets the page run until nothing pauses it, and what it was still to get come."""
        for _ in range(8):
            if not self.paused(0.25):
                return
            self.call("handle_dialog", accept=True) if self.block == "alert" else self.call("resume")


def has(page, got, wanted):
    """Whether the page got the event `wanted`, or has the value of `name=value`."""
    name, _, value = wanted.partition("=")
    if not value:
        return bool(got.get(wanted))
    read = {"check": "check.checked", "file": "file.files.length"}.get(name, name + ".value")
    return str(page.value("String(%s)" % read)) == value


def at_a_moment(page, block, tool, event, later=""):
    args, done, undone = TOOLS[tool]
    page.block = block
    url = page.url(PAGE if block == "pause" else PAGE.replace("return 1;", "alert(7);"))
    page.call("navigate", url=url)
    page.call("hover", x=600, y=300)  # The mouse is where the last cell left it.
    if block == "pause":
        placed = page.call("set_breakpoint", url=url, line_number=LINE)
    page.call("evaluate_js", expression="got = {}; stop = %r; later = %r; 1" % (event, later))
    reply = page.call(tool.split(",")[0], **args)
    stopped = page.paused()
    late = not stopped and page.paused(0.15)
    page.run_on()
    if block == "pause":
        page.call("remove_breakpoint", breakpoint_id=told(placed)["breakpoint_id"])
    got = page.value("got")
    said = "%d ms, got %s: %s" % (reply.ms, ",".join("%s%d" % item for item in got.items()),
                                  re.sub(r"\s+", " ", reply.text.replace(url, "URL"))[:230])
    if not stopped and not late:
        return "" if later else "nothing paused it; " + said
    if stopped and NAMED[block] not in reply.text:
        return "the %s is not named; %s" % (block, said)
    if reply.ms > LIMIT_MS:
        return "slow; " + said
    missing = [] if reply.is_error else [what for what in done if not has(page, got, what)]
    if missing:
        return "told as done, without %s; %s" % (", ".join(missing), said)
    extra = [what for what in undone if has(page, got, what)] if reply.is_error else []
    if extra:
        return "told as not done, with %s; %s" % (", ".join(extra), said)
    for down, up in (("mousedown", "mouseup"), ("keydown", "keyup")):
        # A key's second release is let be: Chrome tells of a dialog that it left for later 0.06 ms after its answer.
        twice = up == "mouseup" and got.get(up, 0) > got.get(down, 0)
        if (got.get(down, 0) > got.get(up, 0) or twice) and tool != "drag":
            return "%d %s and %d %s; %s" % (got.get(down, 0), down, got.get(up, 0), up, said)
    page.value("got = {}; 1")
    page.call("click_element", selector="#go")
    after = page.value("got")
    return "" if after.get("click") == 1 else "the next click got %s; %s" % (after, said)


def others(page, tool, args, who):
    """Why `tool` does not answer as the page does, while its worker or its frame (`who`) is paused, if so."""
    page.block = "pause"
    frame = page.url(FRAME, page.site.other_origin)
    url = page.url(OTHER % {"worker": WORKER_AT, "frame": frame})
    page.call("navigate", url=url)
    page.call("wait_for", selector="#frame")
    whose = page.site.url(WORKER_AT) if who == "worker" else frame
    for _ in range(40):  # until the debugger has the worker
        placed = page.call("set_breakpoint", url=whose, line_number=1)
        if not placed.is_error:
            break
        time.sleep(0.05)
    to = "worker.postMessage(150)" if who == "worker" else "frame.contentWindow.postMessage(150, '*')"
    by = "setTimeout(() => %s, 0)" % to
    if who == "frame it tells":
        by = "go.addEventListener('mousedown', () => frame.contentWindow.postMessage(0, '*'))"
    page.call("evaluate_js", expression=by + "; 1")
    reply = page.call(tool.split(",")[0], **args)
    stopped = page.paused(0.5)
    page.run_on()
    page.call("remove_breakpoint", breakpoint_id=told(placed)["breakpoint_id"])
    said = "%d ms: %s" % (reply.ms, re.sub(r"\s+", " ", reply.text.replace(url, "URL").replace(whose, "WHOSE"))[:330])
    if not stopped:
        return "nothing was paused; " + said
    if tool.startswith("click"):
        clicks = page.value("clicks")
        if clicks != (not reply.is_error) or who == "frame it tells" and not clicks:
            return "%d click(s); %s" % (clicks, said)
        return "report_changes is blamed; " + said if "read its outline" in reply.text else ""
    return said if reply.is_error else ""


OTHERS = {
    "snapshot": {},
    "find_in_snapshot": {"text": "Go"},
    "click_element": {"selector": "#go"},
    "click_element, report_changes": {"selector": "#go", "report_changes": True},
}


def cells(browser):
    """Each cell's name and what runs it."""
    moments = [(event, tool, "") for event, tools in AT.items() for tool in tools]
    moments += [(event, tool, later) for later, events in LATER.items() for event, tools in events.items()
                for tool in tools]
    for block in NAMED:
        for event, tool, later in moments:
            # Firefox tells of a dialog that opens as it gets the input only once it answered as if it were done.
            opening = event == "scroll" or later and event in ("focus", "mouseover")
            if block == "alert" and browser == "firefox" and opening:
                continue
            name = "%s %s%s/%s" % (block, event, later and "+" + later, tool)
            yield name, (at_a_moment, block, tool, event, later)
    for who in ("frame", "worker"):
        # Chrome pauses no worker.
        if who == "frame" or browser == "firefox":
            for tool, args in OTHERS.items():
                yield "other/%s, a %s" % (tool, who), (others, tool, args, who)
    yield "other/click_element, a frame it tells", (others, "click_element", OTHERS["click_element"], "frame it tells")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", help="a cell, or the start of some")
    parser.add_argument("--visible", action="store_true")
    add_part(parser)
    options = parser.parse_args()

    site = Site()
    server = Server([options.bin, "--browser", options.browser, "--tool-groups", "all", "--upload-root", ROOT]
                    + ([] if options.visible else ["--headless"]), timeout=120)
    failures = count = 0
    try:
        page = Page(server, site)
        for index, (name, (run, *call)) in enumerate(cells(options.browser)):
            if options.only and not name.startswith(options.only) or not in_part(index, options.part):
                continue
            count += 1
            try:
                problem = run(page, *call)
            except Exception as error:  # a cell that cannot run is a failure
                problem = "%s: %s" % (type(error).__name__, str(error)[:200])
            failures += bool(problem)
            print("%s %-44s %s" % ("FAIL" if problem else "PASS", name, problem), flush=True)
    finally:
        server.close()
        site.stop()
    print("Blocked input matrix (%s): %d cells, %d failure(s)" % (options.browser, count, failures))
    return 1 if failures or not count else 0


if __name__ == "__main__":
    sys.exit(main())
