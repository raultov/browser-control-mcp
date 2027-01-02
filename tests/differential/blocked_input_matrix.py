"""What an input tool says and does when a breakpoint or a dialog blocks the page while it
runs, on one browser.

Chrome answers the input it is sent for a blocked page at once, as done, and drops it;
Firefox drops it too, and finds `<html>` at every point of a paused page. A click was so
answered as made, and the page got none (#463). Of an input that is on its way as
something blocks the page, Chrome's answer does not always tell whether the page got it:
a dialog's reply, and a hover's, may then say that it did not, which one cell in some
thousand does on a loaded machine; and what the page leaves for later may come just as
the call replies. Such a cell fails when it does so twice.

`pause <moment>/<tool>` and `alert <moment>/<tool>`: the page pauses, or opens an alert,
at that moment of the call: in a handler of an event that the tool leads to (`scroll`,
as it scrolls its element into view, `mousedown`, `heldmove`: a mouse that moves with its
button down...), or a moment after it, in what that handler left for later (`+timer`,
`+frame`). Within 3 s the reply must name what blocks it, unless that came after it, and
say what the page then gets once it runs again: the whole of an action told as done, and
nothing of one told as not done, unless the reply says that it may be. No button or key
is left held, and the next click is made, once, by a press of its own (one that came
after a drag so stopped was its drop, on Chrome). `no mousedown`: the page cancels
`pointerdown`, as sliders do, and so gets none of the mouse's own events.

`steps <moment>/<tool>`: the handler is gone through step by step. What is left of the
action goes once it ends, and not as the page pauses at the next step. `nothing left`: so
it is once nothing else would pause the tab (Chrome skipped the steps as well).

`next/<tool>`: an action that leads to another page is told as done, and names what
blocks that page as it loads (Chrome's answers are of the page shown, which got no
input). When its server takes 4 s to answer, the reply does not wait for it, though the
tab may pause.

`other/<tool>`: a worker, or a frame of another origin, pauses while a tool reads the
page, or as the mouse or its button reaches it. The page runs on, so the tool must do as
it says, and a click be made, once (Firefox failed).

`both/<which pauses last>, a <frame or worker>`: a press pauses the page, just before or
just after that one. The debugger's tools act on the last, and on the other once it runs
again, also with no breakpoint left: then the page gets the rest of the click, and both
run (one was paused for good). `a step of the frame`: with none left to pause at, it stops
in the frame, whatever `debugger;` the page runs.

`within/<move>, the <page, frame or worker> paused`: a tab that stays on its page, as it
goes to a fragment of it, or to a download, keeps that pause, and `resume` ends it (on
Firefox it was forgotten, and that one stopped for good). `in the middle of a click`: the
page gets the rest of that once it is resumed, and not before.

`left/<tool>, <way>`: the page is left, to another or back, while it is paused in the
middle of the action: the one that comes gets none of it (on Firefox it got a click).

`after/drag, <what stopped it>`: a drag after one that was stopped at its press, whose
element could not be dragged any more then, is made (on Firefox it dropped nothing).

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
var stop = '', later = '', got = {}, cancels = false;
const waits = { timer: setTimeout, frame: requestAnimationFrame };
const heard = event => {
  const type = event.type === 'mousemove' ? event.buttons ? 'heldmove' : 'freemove' : event.type;
  for (const name of [type, type + '@' + event.target.id]) got[name] = (got[name] ?? 0) + 1;
  if (cancels && type === 'pointerdown') event.preventDefault();
  if (stop !== type) return;
  stop = '';
  later ? waits[later].call(window, () => hit()) : hit();
};
for (const type of ['scroll', 'focus', 'pointermove', 'mouseover', 'mousemove', 'pointerdown', 'mousedown', 'pointerup',
  'mouseup', 'click', 'keydown', 'keyup', 'beforeinput', 'input', 'change', 'wheel', 'dragstart', 'dragenter', 'dragover',
  'drop', 'dragend']) addEventListener(type, heard, true);
</script><style>div { margin: 4px }</style>
<div><button id=go>Go</button></div><div style="height: 3000px"></div>
<div><button id=far>Far</button><input id=field aria-label=field><input type=checkbox id=check aria-label=check>
<select id=list aria-label=list><option>one<option>two</select><input type=file id=file aria-label=file></div>
<div id=from draggable=true>from</div><div id=knob>knob</div><div id=to ondragover="event.preventDefault()">to</div>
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
onmessage = event => event.data < 0 ? postMessage(0) : setTimeout(hit, event.data);
"""
WORKER_AT = "/raw?" + urlencode({"type": "text/javascript", "hex": WORKER.encode().hex()})
FRAME = """<!doctype html><title>frame</title><script>function hit() {
  return 1;
}
onmessage = event => event.data < 0 ? parent.postMessage(0, '*') : setTimeout(hit, event.data);
</script>in the frame"""

# A page that a press pauses, after its frame or its worker when it `waits`, or before: that one is told to pause as the
# mouse arrives, as Chrome sends no message of a page that is paused. Line 2 is hit()'s.
BOTH = """<!doctype html><html lang=en><title>both</title><link rel=icon href=data:,><script>
function hit() {
  return 1;
}
var got = [], runs = 0, waits = false, tell;
const worker = new Worker('%(worker)s');
worker.onmessage = onmessage = () => runs++;
for (const type of ['mousedown', 'mouseup', 'click']) addEventListener(type, () => {
  got.push(type);
  if (type !== 'mousedown') return;
  const until = performance.now() + (waits ? 150 : 0);
  while (performance.now() < until);
  hit();
}, true);
</script><button id=go onmouseover="tell(waits ? 0 : 400)">Go</button><iframe id=frame src="%(frame)s"></iframe>"""

# Line 2 (0-based) is the first of the handler of the event given.
STEPS = """<!doctype html><html lang=en><title>steps</title><link rel=icon href=data:,><script>
function hit(a) {
  a = 1;
  a += 1;
  a += 2;
  a += 3;
  a += 4;
  return a;
}
var heard = [];
for (const type of ['mousedown', 'mouseup', 'click', 'keydown', 'keyup'])
  addEventListener(type, () => { heard.push(type); if (type === '%s') hit(); }, true);
</script><button id=go>Go</button><input id=field aria-label=field>"""

# The page that comes after one that was left in the middle of an input: what it hears is that one's.
COMES = """<!doctype html><html lang=en><title>comes</title><link rel=icon href=data:,><script>
var heard = [];
for (const type of ['mousedown', 'mouseup', 'click', 'keydown', 'keyup', 'input'])
  addEventListener(type, () => heard.push(type), true);
</script><button id=go>Go</button><input id=field aria-label=field autofocus>"""

# The page that an action leads to, whose line 2 (0-based) is hit()'s, and the one it is led from.
NEXT = """<html lang=en><title>next</title><link rel=icon href=data:,><script>
function hit() {
  return 1;
}
hit();
</script><p>the next page"""
FIRST = """<html lang=en><title>first</title><link rel=icon href=data:,><script>
const next = %s;
</script><button id=go onclick="location.href = next">go on</button>"""

CLICK = ("mousedown", "mouseup", "click")
TAP = ("pointerdown", "pointerup", "click")
# What each tool is called with, what the page must have got once it runs again when the call says it is done, and
# what it must not when the call failed: event names (`mouseup@to`: of the element `to`), or a check of its values
# (`field=`: any text).
TOOLS = {
    "click_element": ({"selector": "#far"}, CLICK, CLICK),
    "click_element, in view": ({"selector": "#go"}, CLICK, CLICK),
    "click_element, report_changes": ({"selector": "#far", "report_changes": True}, CLICK, CLICK),
    "click_element, a point": ({"x": 20, "y": 20}, CLICK, CLICK),
    "click_element, no mousedown": ({"selector": "#far"}, TAP, TAP),
    "hover": ({"selector": "#far"}, ("mouseover@far",), ("mouseover@far",)),
    "hover, report_changes": ({"selector": "#far", "report_changes": True}, ("mouseover@far",), ("mouseover@far",)),
    "press_key": ({"selector": "#field", "key": "a"}, ("keydown", "keyup", "field=a"), ("keydown",)),
    "fill_input": ({"selector": "#field", "text": "abc"}, ("field=abc",), ("field=",)),
    "fill_input, a list": ({"selector": "#list", "text": "two"}, ("list=two", "change"), ("input",)),
    "fill_form": ({"fields": [{"selector": "#field", "value": "x"}, {"selector": "#check", "value": "true"}]},
                  ("field=x", "check=true", "change"), ("check=true",)),
    "drag": ({"from": "#from", "to": "#to"}, ("mousedown@from", "drop@to"), ("drop",)),
    "drag, the mouse": ({"from": "#knob", "to": "#to"}, ("mousedown@knob", "mouseup@to"), ("mouseup@to",)),
    "upload_file": ({"selector": "#file", "paths": [FILE]}, ("file=1", "change"), ("input",)),
    "scroll, the wheel": ({"wheel": True, "y": 200}, ("wheel",), ("wheel",)),
}
# The moments a tool is paused at, by the event its handler hears.
AT = {
    "scroll": ("click_element", "click_element, report_changes", "hover", "hover, report_changes", "press_key",
               "fill_input", "fill_form", "drag"),
    "focus": ("click_element", "press_key", "fill_input", "fill_form"),
    "pointermove": ("click_element", "click_element, in view", "click_element, a point", "hover", "fill_form", "drag"),
    "pointerdown": ("click_element", "click_element, no mousedown"),
    "mouseover": ("click_element", "click_element, a point", "hover", "hover, report_changes", "fill_form", "drag"),
    "mousedown": ("click_element", "click_element, in view", "click_element, a point", "fill_form", "drag", "drag, the mouse"),
    "heldmove": ("drag, the mouse",),
    "pointerup": ("click_element, no mousedown",),
    "mouseup": ("click_element", "click_element, report_changes", "fill_form", "drag, the mouse"),
    "click": ("click_element", "click_element, report_changes", "click_element, no mousedown", "fill_form"),
    "keydown": ("press_key", "fill_input", "fill_form"),
    "keyup": ("press_key", "fill_input", "fill_form"),
    "beforeinput": ("press_key", "fill_input"),
    "input": ("press_key", "fill_input", "fill_input, a list", "fill_form", "upload_file"),
    "change": ("fill_input, a list", "fill_form", "upload_file"),
    "wheel": ("scroll, the wheel",),
    "dragstart": ("drag",),
    "dragenter": ("drag",),
    "dragover": ("drag",),
    "drop": ("drag",),
    "dragend": ("drag",),
}
# The handlers that leave the pause for later.
LATER = {
    "timer": {"mouseover": ("click_element", "hover", "drag"), "mousedown": ("click_element", "drag"),
              "click": ("click_element", "fill_form"), "keydown": ("press_key", "fill_input"),
              "keyup": ("press_key", "fill_input"), "focus": ("press_key", "fill_input"),
              "scroll": ("click_element", "scroll, the wheel"), "heldmove": ("drag, the mouse",), "dragstart": ("drag",),
              "dragover": ("drag",), "drop": ("drag",)},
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
    def __init__(self, server, site, browser=""):
        self.server, self.site, self.browser, self.block = server, site, browser, "pause"

    def call(self, tool, **args):
        return self.server.call(tool, args, timeout=90)

    def url(self, html, origin=None, **query):
        return (origin or self.site.url)("/page?" + urlencode({"html": html, **query}))

    def show(self, url):
        reply = self.call("navigate", url=url)
        if reply.is_error:
            raise RuntimeError("no page: " + reply.text)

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
    """Whether the page got the event `wanted`, or has the value of `name=value` (any, of `name=`)."""
    name, valued, value = wanted.partition("=")
    if not valued:
        return bool(got.get(wanted))
    read = {"check": "check.checked", "file": "file.files.length"}.get(name, name + ".value")
    now = str(page.value("String(%s)" % read))
    return now == value if value else bool(now)


def at_a_moment(page, block, tool, event, later):
    """Why `tool` is told or does as it should not, on a page that `event` blocks, if so."""
    args, done, undone = TOOLS[tool]
    page.block = block
    url = page.url(PAGE if block == "pause" else PAGE.replace("return 1;", "alert(7);"))
    page.show(url)
    page.call("hover", x=600, y=300)  # The mouse is where the last cell left it.
    if block == "pause":
        placed = page.call("set_breakpoint", url=url, line_number=LINE)
    cancels = "true" if "no mousedown" in tool else "false"
    page.call("evaluate_js", expression="got = {}; stop = %r; later = %r; cancels = %s; 1" % (event, later, cancels))
    reply = page.call(tool.split(",")[0], **args)
    stopped = page.paused()
    late = not stopped and page.paused(0.15)
    # A script makes the HTML5 drags of Firefox: one that was not over goes on.
    left = tool == "drag" and block == "pause" and stopped and not reply.is_error and not page.value("got.drop ?? 0")
    page.run_on()
    if block == "pause":
        page.call("remove_breakpoint", breakpoint_id=told(placed)["breakpoint_id"])
    got = page.value("got")
    said = "%d ms, got %s: %s" % (reply.ms, ",".join("%s%d" % item for item in got.items() if "@" not in item[0]),
                                  re.sub(r"\s+", " ", reply.text.replace(url, "URL"))[:230])
    if not stopped and not late:
        return "nothing paused it; " + said
    # Chrome answers a turn of the wheel before a passive listener hears it, and the page is not watched after it.
    heard_later = tool == "scroll, the wheel" and (later or page.browser == "chrome")
    if stopped and NAMED[block] not in reply.text and not heard_later:
        return "the %s is not named; %s" % (block, said)
    if reply.ms > LIMIT_MS:
        return "slow; " + said
    missing = [] if reply.is_error else [what for what in done if not has(page, got, what)]
    if missing:
        return "told as done, without %s; %s" % (", ".join(missing), said)
    sure = reply.is_error and not re.search("may have happened|may hold only part", reply.text)
    extra = [what for what in undone if has(page, got, what)] if sure else []
    if extra:
        return "told as not done, with %s; %s" % (", ".join(extra), said)
    for down, up in (("pointerdown", "pointerup"), ("mousedown", "mouseup"), ("keydown", "keyup")):
        # An HTML5 drag ends without the release.
        if got.get(down, 0) != got.get(up, 0) and tool != "drag":
            return "%d %s and %d %s; %s" % (got.get(down, 0), down, got.get(up, 0), up, said)
    if tool == "drag" and page.browser == "chrome" and not reply.is_error and got.get("mouseup"):
        return "a release after its drop; " + said
    if left and "is not known yet" not in reply.text:
        return "told as dropped before it was; " + said
    page.value("got = {}; cancels = false; 1")
    page.call("click_element", selector="#go")
    after = {name: count for name, count in page.value("got").items() if "@" not in name}
    wanted = {"pointerdown": 1, "mousedown": 1, "pointerup": 1, "mouseup": 1, "click": 1, "heldmove": 0, "keyup": 0,
              "dragover": 0, "drop": 0, "dragend": 0}
    wrong = {name: after.get(name, 0) for name in wanted if after.get(name, 0) != wanted[name]}
    return "the next click got %s; %s" % (wrong, said) if wrong else ""


def some_time_after(page, block, tool, event, later):
    """`at_a_moment`, where an input, or the reply, may be on its way as the page blocks."""
    problem = at_a_moment(page, block, tool, event, later)
    unsure = problem.startswith("told as not done") and (block == "alert" or tool.startswith("hover"))
    if not unsure and "is not named" not in problem:
        return problem
    return at_a_moment(page, block, tool, event, later)


def stepped(page, tool, args, event, wanted):
    """What the page got of `tool`, whose handler of `event` is stepped through, when it is not what is `wanted`."""
    page.block = "pause"
    url = page.url(STEPS % event)
    page.show(url)
    left = "nothing left" not in tool
    for turn in range(9):
        if left and turn:
            page.value("heard = []; 1")
        else:
            placed = page.call("set_breakpoint", url=url, line_number=2)
            page.value("heard = []; 1")
        reply = page.call(tool.split(",")[0], **args)
        if not left:
            page.call("remove_breakpoint", breakpoint_id=told(placed)["breakpoint_id"])
            page.call("pause_on_exceptions", state="none")
        for _ in range(2 + turn % 3):
            page.call("step_over")
            if not page.paused():
                return "the page ran on from a step"
        for _ in range(4):
            if not page.paused(0.1):
                break
            page.call("resume")
        got = page.value("heard.join(' ')")
        if got != wanted or reply.is_error:
            return "the page got %s; %s" % (got, re.sub(r"\s+", " ", reply.text.replace(url, "URL"))[:200])
    if left:
        page.call("remove_breakpoint", breakpoint_id=told(placed)["breakpoint_id"])
    return ""


STEPPED = {
    "click_element": ({"selector": "#go"}, "mousedown", "mousedown mouseup click"),
    "click_element, nothing left": ({"selector": "#go"}, "mousedown", "mousedown mouseup click"),
    "click_element, twice": ({"selector": "#go", "click_count": 2}, "mousedown", " ".join(["mousedown mouseup click"] * 2)),
    "press_key": ({"selector": "#field", "key": "a"}, "keydown", "keydown keyup"),
}


def left(page, tool, args, event, way):
    """What the page that comes gets of `tool`, if anything, when the one it was for is left (`way`) while it is paused in
    its handler of `event`. In turns, as Firefox gave the click to that page once in four times."""
    page.block = "pause"
    for turn in range(6 if page.browser == "firefox" else 2):
        comes = page.url(COMES, turn=turn)
        page.show(comes)
        url = page.url(STEPS % event, turn=turn)
        page.show(url)
        placed = page.call("set_breakpoint", url=url, line_number=2)
        page.call(tool.split(",")[0], **args)
        if not page.paused():
            return "nothing was paused"
        gone = page.call("navigate", **({"url": comes} if way == "to another page" else {"history": "back"}))
        page.call("remove_breakpoint", breakpoint_id=told(placed)["breakpoint_id"])
        time.sleep(0.2)
        title, heard = page.value("[document.title, heard.join(' ')]")
        if gone.is_error or title != "comes" or heard:
            return "the page that came got %s; %s" % (heard or "nothing", re.sub(r"\s+", " ", gone.text)[:200])
    return ""


def leads(page, tool, args, to):
    """Why `tool`, which leads to another page, is not told as done at once, if so: one that `to` blocks as it loads,
    or whose server is slow."""
    page.block = "alert" if to == "alert" else "pause"
    after = page.url(NEXT.replace("return 1;", "alert(7);") if to == "alert" else NEXT, ms=4000 if to == "slow" else 0)
    page.show(page.url(FIRST % json.dumps(after)))
    if to != "alert":
        placed = page.call("set_breakpoint", url=after, line_number=2, column_number=2)
    reply = page.call(tool.split(",")[0], **args)
    stopped = to != "slow" and page.paused(1)
    if to != "slow":
        page.run_on()
    title = page.value("document.title") if to != "slow" else "next"
    if to != "alert":
        page.call("remove_breakpoint", breakpoint_id=told(placed)["breakpoint_id"])
    said = "%d ms: %s" % (reply.ms, re.sub(r"\s+", " ", reply.text.replace(after, "NEXT"))[:330])
    if reply.is_error or title != "next" or reply.ms > LIMIT_MS:
        return "not told as done, at once; " + said
    if to != "slow" and not (stopped and NAMED[page.block] in reply.text):
        return "the %s is not named; %s" % (page.block, said)
    return ""


LEADS = {
    "click_element": {"selector": "#go"},
    "click_element, a key held": {"selector": "#go", "modifiers": ["Shift"]},
    "press_key": {"selector": "#go", "key": "Enter"},
}


# How the page tells each to pause after some time.
TELL = {"worker": "worker.postMessage(%s)", "frame": "frame.contentWindow.postMessage(%s, '*')"}


def beside(page, html, who):
    """Opens the page `html`, which has a worker and a frame, with a breakpoint in that one of them (`who`): the URL of
    each, and the breakpoint's id."""
    page.block = "pause"
    frame = page.url(FRAME, page.site.other_origin)
    url = page.url(html % {"worker": WORKER_AT, "frame": frame})
    page.show(url)
    page.call("hover", x=600, y=300)
    page.call("wait_for", selector="#frame")
    whose = page.site.url(WORKER_AT) if who == "worker" else frame
    for _ in range(40):  # until the debugger has the worker
        placed = page.call("set_breakpoint", url=whose, line_number=1)
        if not placed.is_error:
            break
        time.sleep(0.05)
    return url, whose, told(placed)["breakpoint_id"]


def others(page, tool, args, who, at=""):
    """Why `tool` does not answer as the page does, while its worker or its frame (`who`) is paused, if so: as the page
    is read, or from its event `at`."""
    url, whose, placed = beside(page, OTHER, who)
    to = TELL[who]
    by = "go.addEventListener('%s', () => %s, { once: true })" % (at, to % 0) if at else "setTimeout(() => %s, 0)" % (to % 150)
    page.call("evaluate_js", expression=by + "; 1")
    reply = page.call(tool.split(",")[0], **args)
    stopped = page.paused(0.5)
    page.run_on()
    page.call("remove_breakpoint", breakpoint_id=placed)
    said = "%d ms: %s" % (reply.ms, re.sub(r"\s+", " ", reply.text.replace(url, "URL").replace(whose, "WHOSE"))[:330])
    if not stopped:
        return "nothing was paused; " + said
    clicks = page.value("clicks")
    # As when the pause came before the call: an input tool waits for what is paused in the tab.
    if "report_changes" in tool and not clicks and "did nothing" in reply.text and NAMED["pause"] in reply.text:
        return ""
    if clicks != tool.startswith("click"):
        return "%d click(s); %s" % (clicks, said)
    return said if reply.is_error else ""


OTHERS = {
    "snapshot": {},
    "find_in_snapshot": {"text": "Go"},
    "click_element": {"selector": "#go"},
    "click_element, report_changes": {"selector": "#go", "report_changes": True},
}


def both(page, who, page_last):
    """Why a tab does not go on from two pauses at once, if so: of its page, as it gets a click, and of its frame or its
    worker (`who`)."""
    url, whose, placed = beside(page, BOTH, who)
    at_press = told(page.call("set_breakpoint", url=url, line_number=2))["breakpoint_id"]
    page.value("tell = after => %s; waits = %s; 1" % (TELL[who] % "after", json.dumps(page_last)))
    reply = page.call("click_element", selector="#go")
    time.sleep(0.7)
    for one in (placed, at_press):
        page.call("remove_breakpoint", breakpoint_id=one)
    names, at = {url: "page", whose: who, None: "runs"}, []
    for tool in ("step_over", "resume", "step_over", "resume"):
        now = page.call(tool)
        other = " beside it" if "Another thread of the tab" in now.text else ""
        at.append("error" if now.is_error else names[(told(now)["location"] or {}).get("url")] + other)
    said = "stopped at the %s; %s" % (", the ".join(at), re.sub(r"\s+", " ", reply.text.replace(url, "URL"))[:200])
    last, first = ("page", who) if page_last else (who, "page")
    if at != [last, first + " beside it", first, "runs"]:
        return said
    got = page.value("tell(-1); got.join(' ')")
    time.sleep(0.3)
    if got != " ".join(CLICK) or not page.value("runs"):
        return "the page got %s, and the %s ran on %d time(s); %s" % (got, who, page.value("runs"), said)
    return ""


# Where a tab goes that stays on its page, `url`.
MOVES = {
    "to a fragment": lambda url: {"url": url + "#third"},
    "back": lambda _: {"history": "back"},
    "to a download": lambda url: {"url": url.split("/page?")[0] + "/download"},
}


def within(page, who, move):
    """Why a tab that stays on its page (`move`) does not keep the pause of its frame, its worker or that page (`who`),
    if so: the one that was paused is so still."""
    url, _, placed = beside(page, BOTH, "worker" if who == "worker" else "frame")
    if who == "page":
        page.call("remove_breakpoint", breakpoint_id=placed)
        placed = told(page.call("set_breakpoint", url=url, line_number=2))["breakpoint_id"]
    page.value("history.pushState(0, '', '#first'); history.pushState(0, '', '#second'); 1")
    page.value("setTimeout(() => %s, 0); 1" % (TELL[who] % 0 if who in TELL else "hit()"))
    if not page.paused(1):
        return "nothing was paused"
    moved = page.call("navigate", **MOVES[move](url))
    stack = page.call("call_stack")
    page.call("remove_breakpoint", breakpoint_id=placed)
    resumed = page.call("resume")
    page.value("setTimeout(() => %s, 0); 1" % (TELL[who] % -1 if who in TELL else "runs++"))
    time.sleep(0.3)
    said = "; ".join(re.sub(r"\s+", " ", reply.text.replace(url, "URL"))[:160] for reply in (moved, stack, resumed))
    if moved.is_error != ("download" in move) or stack.is_error or not page.value("runs"):
        return "the %s is %s, and %s; %s" % (who, "not paused" if stack.is_error else "paused",
                                              "goes on" if page.value("runs") else "stays stopped", said)
    return ""


def within_a_click(page, block):
    """Why a page that something stopped in the middle of a click does not get the rest of it as the agent has it go on,
    and no sooner, if so, when the tab goes to a fragment of it meanwhile."""
    page.block = block
    url = page.url(STEPS % "mousedown")
    page.show(url)
    placed = page.call("set_breakpoint", url=url, line_number=2)
    page.call("click_element", selector="#go")
    moved = page.call("navigate", url=url + "#part")
    line = None if page.call("call_stack").is_error else told(page.call("step_over"))["location"]["line_number"]
    page.call("remove_breakpoint", breakpoint_id=told(placed)["breakpoint_id"])
    page.run_on()
    got = page.value("heard.join(' ')")
    if moved.is_error or line != 3 or got != " ".join(CLICK):
        return "stepped to line %s, and the page got %s; %s" % (line, got, re.sub(r"\s+", " ", moved.text.replace(url, "URL"))[:160])
    return ""


def beside_its_own(page):
    """Why a step of a frame, in a tab with nothing left to pause at, is not one of that frame, if so: its page runs a
    `debugger;` of its own time and again, which pauses nothing."""
    url, whose, placed = beside(page, BOTH, "frame")
    page.value("frame.contentWindow.postMessage(0, '*'); 1")
    if not page.paused(1):
        return "nothing was paused"
    page.call("remove_breakpoint", breakpoint_id=placed)
    page.value("setInterval(() => { debugger; got.push('ran'); }, 3); 1")
    names, at = {url: "page", whose: "frame", None: "runs"}, []
    for tool in ("step_over", "resume"):
        now = page.call(tool)
        at.append("error" if now.is_error else names[(told(now)["location"] or {}).get("url")])
    page.value("got = []; 1")
    time.sleep(0.2)
    ran = page.value("got.length")
    if at != ["frame", "runs"] or not ran:
        return "stopped at the %s, and the page ran %d time(s)" % (", the ".join(at), ran)
    return ""


def dragged_again(page, block):
    """Why a drag is not made, if so, after one that something stopped at its press, whose element could not be dragged
    any more then: no `dragstart` came of it."""
    page.block = block
    url = page.url(PAGE if block == "pause" else PAGE.replace("return 1;", "alert(7);"))
    page.show(url)
    page.call("hover", x=600, y=300)
    if block == "pause":
        placed = page.call("set_breakpoint", url=url, line_number=LINE)
    page.value("stop = 'mousedown'; addEventListener('mousedown', () => from.draggable = false, { once: true }); 1")
    drag = {"from": "#from", "to": "#to"}
    first = page.call("drag", **drag)
    page.run_on()
    if block == "pause":
        page.call("remove_breakpoint", breakpoint_id=told(placed)["breakpoint_id"])
    page.value("from.draggable = true; got = {}; 1")
    again = page.call("drag", **drag)
    got = page.value("got")
    if not first.is_error or again.is_error or got.get("drop") != 1:
        said = "; ".join(" ".join(reply.text.split())[:200] for reply in (first, again))
        return "the second one dropped %s time(s); %s" % (got.get("drop", 0), said)
    return ""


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
            yield name, (some_time_after if later else at_a_moment, block, tool, event, later)
    for tool, (args, event, wanted) in STEPPED.items():
        yield "steps %s/%s" % (event, tool), (stepped, tool, args, event, wanted)
    for tool, (args, event, _) in STEPPED.items():
        for way in ("to another page", "back"):
            if "nothing left" not in tool:
                yield "left/%s, %s" % (tool, way), (left, tool, args, event, way)
    for to in ("pause", "alert", "slow"):
        for tool, args in LEADS.items():
            yield "next/%s, %s" % (tool, to), (leads, tool, args, to)
    for who in ("frame", "worker"):
        # Chrome pauses no worker.
        if who == "frame" or browser == "firefox":
            for tool, args in OTHERS.items():
                yield "other/%s, a %s" % (tool, who), (others, tool, args, who)
            for at in ("mouseover", "mousedown"):
                yield "other/click_element, a %s from its %s" % (who, at), (others, "click_element", OTHERS["click_element"], who, at)
            for last in (who, "page"):
                yield "both/the %s last, a %s" % (last, who), (both, who, last == "page")
    yield "both/a step of the frame, debugger; in the page", (beside_its_own,)
    for block in NAMED:
        yield "after/drag, %s" % block, (dragged_again, block)
    for who in ("page", "frame", "worker"):
        for move in MOVES:
            if who != "worker" or browser == "firefox":
                yield "within/%s, the %s paused" % (move, who), (within, who, move)
    yield "within/to a fragment, in the middle of a click", (within_a_click, "pause")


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
        page = Page(server, site, options.browser)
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
