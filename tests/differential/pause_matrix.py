"""How a debugger pause ends when nobody resumes it, on one browser.

A breakpoint holds the page's own code: whatever ends the pause must let the
page go on, and leave no trace of it.

`leave/...`: a page of a browser the server did not start is paused when the
server leaves it (close_instance and stop_browser, looked at while the server
goes on, its exit, and a kill): its code must run again (#389: Chrome kept the
connection of an instance that was gone, and the page frozen).

`frame/...`: a frame of another origin is paused, and its page, which runs on,
reloads it, moves it or removes it. The pause must end with its document (#388):
call_stack says that nothing is paused, a click reaches the page, the frame's new
document loads and runs, and the breakpoint pauses it again. Firefox kept the
pause, refusing every input; Chrome left the new document blank.

`popup/...`: the same of a popup of another origin its opener moves.
`worker/...`: a dedicated worker the page ends while paused (Firefox, whose
breakpoints reach workers) stays so until resume, and then nothing is.

`styles/...`: the page, or its frame of another origin, is paused, and
get_css_styles reads an element of each: the other one, which runs on, answers,
and on Chrome the one paused, whose inspector would wait 10 s, says so at once,
as does a second frame of that site, which Chrome runs in the same process.

`crash/...`: a page crashes and a tool its error names loads it again: what
paused it before must pause it (#420: nothing did after a reload), within 5 s
(navigate took 10). Chrome; no command crashes a page of Firefox.

`waits/...`: what waits for a page that is paused says so. `as-it-pauses`: of 20
evaluate_js sent at once as the page pauses, 10 times over, each gives its value or
names the pause, within 5 s (#466: 1.22.0 waited 10 s on Chrome in half of those
rounds, naming none). `resumed`: code that a pause of its own stops, and a resume
sent 0.1 s later lets go, gives its value on Chrome; Firefox ends it at once, naming
the pause (one round of ten is enough, as the resume may come later on a loaded
machine). `webmcp` (Chrome): webmcp_invoke_tool names at once the breakpoint that the
page's tool hits, or the dialog it opens, and the tool goes on after it; on a page that
was paused before it, it invokes none, which Chrome would never run (1.22.0 waited for
all its time each time). `paused-before`: on a page that was
paused already, evaluate_js and wait_for name the pause, Chrome at once for code and
the rest as their time passes. `frame-paused`: with its frame of another origin
paused alone, the page's promises are awaited, its position is read by emulate, and a
wait in the frame alone names the pause. `page-paused`: with the page paused alone,
what comes in that frame is waited for.

Usage (from the repository root):
    python3 -I tests/differential/pause_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only cell] [--visible]
Exits 1 when a cell fails.
"""

import argparse
import os
import re
import sys
import time
from http.server import BaseHTTPRequestHandler
from urllib.parse import quote

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)

from isolation_matrix import (  # noqa: E402
    ROOT, Cell, Check, Running, Theirs, body, close_instance, expect, kill, serve, stop_browser, until)
from pipelined_matrix import at_once  # noqa: E402

# Line 3 (0-based) is tick()'s.
TICKING = """<!doctype html><title>ticking</title><link rel=icon href=data:,>
<script>
function tick() {
  fetch('/tick');
}
setInterval(tick, 100);
</script>
"""
# Line 3 is hit()'s, where a message to the frame pauses it, and line 7 the
# one that says it loaded, with its query.
FRAME = """<!doctype html><title>frame</title><link rel=icon href=data:,>
<script>
function hit() {
  return 1;
}
const home = window.opener ?? parent;
onmessage = late => { if (late.data === 'late') return setTimeout(() => b.id = 'late', 1000); hit(); home.postMessage('ran', '*') };
home.postMessage('loaded' + location.search, '*');
</script><button id=b>in the frame</button>
"""
# A page with the frame its query names, which counts what the frames say.
PAGE = """<!doctype html><title>page</title><link rel=icon href=data:,>
<script>said = {}; hear = event => said[event.data] = (said[event.data] ?? 0) + 1;
onmessage = hear; clicks = 0</script><button onclick="clicks++">in the page</button>
<script>const at = decodeURIComponent(location.search.slice(1));
if (at) document.body.insertAdjacentHTML('beforeend', '<iframe id=f src="' + at + '"></iframe>');
const f = document.getElementById('f')</script>
"""
# A frame that holds the frame its query names, and passes on what is said.
OUTER = """<!doctype html><title>outer</title>
<script>onmessage = event => (event.source === parent ? inner.contentWindow : parent).postMessage(event.data, '*');
document.write('<iframe id=inner src="' + decodeURIComponent(location.search.slice(1)) + '"></iframe>')</script>
"""
# Line 1 is hit()'s.
WORKER = """function hit() {
  return 1;
}
onmessage = () => { hit(); postMessage('ran') };
postMessage('loaded');
"""
# Line 2 is hit()'s, line 4 runs as the page loads.
CRASHING = """<!doctype html><title>crashing</title><link rel=icon href=data:,>
<script>function hit() {
  return 1;
}
window.ran = 1;
</script>
"""
# A page whose WebMCP tools are stopped, or stop it; line 2 is hit()'s.
TOOLS = """<!doctype html><title>tools</title><link rel=icon href=data:,>
<script>function hit() {
  return 1;
}
const tool = (name, execute) => document.modelContext.registerTool(
  {name, description: name, inputSchema: {type: 'object', properties: {}}, execute});
tool('stops', () => { hit(); return 'went on'; });
tool('asks', () => 'asked ' + confirm('sure?'));
tool('tells', () => { setTimeout(() => alert('added'), 0); return 'told'; });
tool('plain', () => 'done');
</script>
"""
PAGES = {"/ticking": TICKING, "/frame": FRAME, "/page": PAGE, "/outer": OUTER, "/worker.js": WORKER,
         "/crashing": CRASHING, "/tools": TOOLS}
ticks = []


class Site(BaseHTTPRequestHandler):
    """The pages, and /tick, which counts the times the page's code ran."""

    def log_message(self, *args):
        pass

    def do_GET(self):
        path = self.path.split("?")[0]
        if path == "/tick":
            ticks.append(time.time())
        body = PAGES.get(path, "").encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/javascript" if path.endswith(".js") else "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def paused(on):
    """Whether the active tab is paused, as call_stack says."""
    return not on.server.call("call_stack").is_error


def ticks_in(seconds):
    before = len(ticks)
    time.sleep(seconds)
    return len(ticks) - before


# ---- leave: a browser the server did not start ----

def leaving(end):
    """A cell where a server leaves a paused page by `end` (which returns
    true when the server goes on)."""
    def run(options, port):
        theirs = Theirs(options)
        try:
            on, url = theirs.attach(), "http://127.0.0.1:%d/ticking" % port
            on.call("navigate", url=url)
            on.call("set_breakpoint", url=url, line_number=3)
            until("paused", lambda: paused(on), True)
            expect("the page's code while it is paused", ticks_in(1), 0)
            runs = end(on)
            until("the page's code after it", lambda: ticks_in(0.5) > 0, True)
            if runs:
                on.close()
        finally:
            theirs.close()
    return run


# ---- frame, popup, worker: the paused document goes, its page stays ----

class Moving(Cell):
    """A page and what is paused in it, of another origin."""

    def __init__(self, on, options, port):
        super().__init__(on, options, "http://127.0.0.1:%d" % port)
        self.frame = "http://localhost:%d/frame" % port
        self.third = "http://a.localhost:%d" % port

    def start(self, at=None):
        self.tab = self.open("/page?" + quote(at or self.frame))
        self.says("loaded", 1)

    def said(self, what):
        return self.on.js(self.tab, "said['%s'] ?? 0" % what)

    def says(self, what, times):
        until("the times it said %s" % what, lambda: self.said(what), times)

    def stops(self, tab=None, poke="f.contentWindow.postMessage(1, '*'); 1"):
        """What `poke`s reaches hit() and pauses in `tab`."""
        self.on.js(self.tab, poke)
        until("paused", lambda: self.is_paused(tab), True)

    def is_paused(self, tab=None):
        return not self.on.server.call("call_stack", {"tab_id": tab or self.tab}).is_error

    def line(self):
        """The line the tab is paused on, 0-based."""
        stack = self.on.server.call("call_stack", {"tab_id": self.tab})
        return None if stack.is_error else body(stack.text)["frames"][0]["line_number"]

    def goes_on(self, tab=None):
        """Nothing is paused in `tab`, for any tool."""
        tab = tab or self.tab
        until("paused still", lambda: self.is_paused(tab), False)
        expect("call_stack says", self.on.refused("call_stack", tab_id=tab).endswith("the debugger is not paused"), True)
        self.on.call("click_element", selector="button", tab_id=tab)
        resumed = self.on.call("resume", tab_id=tab)
        expect("resume says", "nothing to resume" in resumed, True)
        self.on.call("snapshot", tab_id=tab)


def moved(move, loaded=("loaded", 2), again=True, before=None, at=None):
    """The page changes its paused frame by `move`; then `loaded` is what the
    new document said, and how many times it was heard in all (None: there is
    none), and when `again` the breakpoint pauses it too."""
    def run(cell):
        cell.start(at and at(cell))
        breakpoint = cell.on.call("set_breakpoint", url=cell.frame, line_number=3, tab_id=cell.tab)
        cell.stops()
        if before:
            before(cell, re.search(r"bp-\d+", breakpoint).group())
        cell.on.js(cell.tab, (move % {"frame": cell.frame, "third": cell.third}) + "; 1")
        if loaded:
            cell.says(*loaded)
        cell.goes_on()
        expect("the clicks the page got", cell.on.js(cell.tab, "clicks"), 1)
        if not loaded:
            return
        # Chrome runs the old document's code on when its process has no
        # other: what it said is not the new one's.
        ran = cell.said("ran")
        if again:
            cell.stops()
            cell.on.call("resume", tab_id=cell.tab)
        else:
            cell.on.js(cell.tab, "f.contentWindow.postMessage(1, '*'); 1")
        cell.says("ran", ran + 1)
    return run


def stopping(frame):
    """A breakpoint on what the new document runs as it loads, set while the
    old one is paused, pauses it, and that pause stays."""
    def run(cell):
        there = frame % {"frame": cell.frame, "third": cell.third}
        cell.start()
        cell.on.call("set_breakpoint", url=cell.frame, line_number=3, tab_id=cell.tab)
        cell.stops()
        cell.on.call("set_breakpoint", url=there, line_number=7, column_number=0, tab_id=cell.tab)
        cell.on.js(cell.tab, "f.src = '%s'; 1" % there)
        until("where it is paused", cell.line, 7)
        time.sleep(0.5)
        expect("where it is paused later", cell.line(), 7)
        expect("the times the new document said loaded", cell.said("loaded"), 1)
        cell.on.call("resume", tab_id=cell.tab)
        cell.says("loaded", 2)
        cell.goes_on()
    return run


def unset(cell, breakpoint):
    cell.on.call("remove_breakpoint", breakpoint_id=breakpoint, tab_id=cell.tab)


def stepped(cell, breakpoint):
    cell.on.call("step_over", tab_id=cell.tab)
    expect("paused once stepped", cell.is_paused(), True)


def nested(cell):
    return cell.third + "/outer?" + quote(cell.frame)


def popup_moved(to, loaded):
    """The page moves its paused popup of another origin."""
    return lambda cell: move_popup(cell, to % {"frame": cell.frame, "third": cell.third}, loaded)


def move_popup(cell, to, loaded):
    cell.tab = cell.open("/page")
    popup = cell.popup(cell.tab, "window.child = open('%s'); 1" % cell.frame)
    cell.says("loaded", 1)
    cell.on.call("set_breakpoint", url=cell.frame, line_number=3, tab_id=popup)
    cell.stops(popup, "child.postMessage(1, '*'); 1")
    cell.on.js(cell.tab, "child.location = '%s'; 1" % to)
    cell.says(*loaded)
    cell.goes_on(popup)


def worker_ended(cell):
    """The page ends its paused worker, which Firefox keeps paused: a resume
    lets it end, and the next worker pauses and runs."""
    if cell.options.browser == "chrome":
        return
    cell.tab = cell.open("/page")
    start = "window.w = new Worker('/worker.js'); w.onmessage = hear; 1"
    cell.on.js(cell.tab, start)
    cell.says("loaded", 1)
    cell.on.call("set_breakpoint", url=cell.site + "/worker.js", line_number=1, tab_id=cell.tab)
    cell.stops(poke="w.postMessage(1); 1")
    cell.on.js(cell.tab, "w.terminate(); 1")
    expect("the worker ended is paused still", cell.is_paused(), True)
    cell.on.call("resume", tab_id=cell.tab)
    cell.goes_on()
    cell.on.js(cell.tab, start)
    cell.stops(poke="w.postMessage(1); 1")
    cell.on.call("resume", tab_id=cell.tab)
    cell.says("ran", 1)


def styles_while(paused):
    """The styles of an element of the page, of its frame and of a second frame of that site, with one of the first two `paused`."""
    def run(cell):
        cell.start()
        cell.on.js(cell.tab, "document.body.append(Object.assign(document.createElement('iframe'), {src: f.src + '?2'})); 1")
        cell.says("loaded?2", 1)
        frame, second = re.findall(r"\[frame=(f\d+)\]", cell.on.call("snapshot", tab_id=cell.tab))
        held = {"page": ["page"], "frame": ["frame", "second frame"]}[paused] if cell.options.browser == "chrome" else []
        if paused == "frame":
            cell.on.call("set_breakpoint", url=cell.frame, line_number=3, tab_id=cell.tab)
            cell.stops()
        else:
            cell.on.call("pause_on_exceptions", state="uncaught", tab_id=cell.tab)
            cell.stops(poke="setTimeout(() => { throw new Error('held') }, 0); 1")
        for where, within in ("page", ""), ("frame", frame + " >>> "), ("second frame", second + " >>> "):
            asked = {"selector": within + "button", "tab_id": cell.tab}
            said = timed(lambda: cell.on.server.call("get_css_styles", asked))
            expect("get_css_styles in the %s was refused" % where, said.is_error, where in held)
            expect("it names the pause", "paused in the debugger" in said.text, where in held)
        cell.on.call("resume", tab_id=cell.tab)
    return run


# ---- crash: the page's process dies, and a tool loads it again ----

# ---- waits: what waits for a paused page ----

# A promise that the page settles, as its timers run.
LATER = "new Promise(settle => setTimeout(() => settle(7), 50))"


def names_the_pause(said):
    return "paused in the debugger" in said


def with_a_breakpoint(run):
    """The cell `run` on a page whose hit() pauses it, at line 2."""
    def ready(cell):
        cell.tab = cell.open("/crashing")
        cell.on.call("set_breakpoint", url=cell.site + "/crashing", line_number=2, tab_id=cell.tab)
        run(cell)
    return ready


def as_it_pauses(cell):
    for after in range(10):
        codes = ["setTimeout(hit, %d); 1" % (after % 4)] + ["1"] * 20
        calls = [("evaluate_js", {"expression": code, "tab_id": cell.tab}) for code in codes]
        replies = timed(lambda: at_once(cell.on.server, calls))
        others = {reply.short(200) for reply in replies if reply.is_error and not names_the_pause(reply.text)}
        expect("what else they say", others, set())
        until("paused", cell.is_paused, True)
        cell.on.call("resume", tab_id=cell.tab)


def resumed(cell):
    wanted = "the value 5" if cell.options.browser == "chrome" else "the pause"
    for _ in range(10):
        calls = [("evaluate_js", {"expression": "hit() + 4", "tab_id": cell.tab}), ("resume", {"tab_id": cell.tab})]
        value, _ = at_once(cell.on.server, calls, apart=0.1)
        said = "the value %s" % body(value.text)["value"] if not value.is_error else value.short(300)
        said = "the pause" if names_the_pause(said) else said
        if cell.is_paused():
            cell.on.call("resume", tab_id=cell.tab)
        if said == wanted:
            return
        expect("the code says", said, "the pause")
    raise Check("the code never says %s, in 10 rounds" % wanted)


def webmcp(cell):
    if cell.options.browser == "firefox":
        return
    cell.tab = cell.open("/tools")
    tools = lambda: cell.on.server.call("webmcp_list_tools", {"tab_id": cell.tab}).text
    until("the page has its tools", lambda: "plain" in tools(), True)
    cell.on.call("set_breakpoint", url=cell.site + "/tools", line_number=2, tab_id=cell.tab)

    invoke = lambda tool: cell.on.call("webmcp_invoke_tool", toolName=tool, tab_id=cell.tab).strip()

    def stopped(tool, by):
        args = {"toolName": tool, "timeout_ms": 20000, "tab_id": cell.tab}
        said = timed(lambda: cell.on.refused("webmcp_invoke_tool", **args))
        expect("%s names what stops it: %s" % (tool, said), by in said, True)
        return re.search(r'invocationId="(\w+)"', said).group(1)

    def goes_on(invocation, output):
        said = lambda: cell.on.call("webmcp_get_invocation", invocationId=invocation, tab_id=cell.tab)
        until("it goes on: %s" % output, lambda: output in said(), True)

    at = "paused in the debugger at %s/tools line 2" % cell.site
    hits = stopped("stops", at)
    said = cell.on.refused("webmcp_invoke_tool", toolName="plain", tab_id=cell.tab)
    expect("a paused page's tool is not invoked: %s" % said, at in said and "nothing was invoked" in said, True)
    cell.on.call("resume", tab_id=cell.tab)
    goes_on(hits, "went on")
    expect("it is then", invoke("plain"), '"done"')
    asks = stopped("asks", 'confirm dialog ("sure?")')
    cell.on.call("handle_dialog", accept=True, tab_id=cell.tab)
    goes_on(asks, "asked true")
    expect("one that answers, and then opens a dialog", invoke("tells"), '"told"')


webmcp.flags = ["--enable-webmcp"]


def paused_before(cell):
    cell.stops(poke="setTimeout(hit, 0); 1")
    for tool, args in (("evaluate_js", {"expression": LATER, "timeout_ms": 1000}),
                       ("evaluate_js", {"expression": LATER, "timeout_ms": 11000}),
                       ("wait_for", {"text": "never", "timeout_ms": 500})):
        said = cell.on.refused(tool, tab_id=cell.tab, **args)
        expect("%s names the pause: %s" % (tool, said), names_the_pause(said), True)
    expect("it says where", "/crashing line 2" in said, True)
    expect("code that waits for nothing", cell.on.js(cell.tab, "1 + 1"), 2)
    cell.on.call("resume", tab_id=cell.tab)
    expect("code once it runs again", cell.on.js(cell.tab, LATER), 7)


def in_its_frame(cell):
    """The page with its frame, as its snapshot names it."""
    cell.start()
    return re.search(r"\[frame=(f\d+)\]", cell.on.call("snapshot", tab_id=cell.tab)).group(1)


def frame_paused(cell):
    frame = in_its_frame(cell)
    cell.on.call("set_breakpoint", url=cell.frame, line_number=3, tab_id=cell.tab)
    cell.stops()
    expect("the page's promise", cell.on.js(cell.tab, LATER), 7)
    there = {"latitude": 1.5, "longitude": 2.5}
    seen = body(cell.on.call("emulate", geolocation=there, tab_id=cell.tab))["geolocation"]
    expect("the position emulate reads", {key: seen[key] for key in there} if isinstance(seen, dict) else seen, there)
    for selector, held in ("#never", False), (frame + " >>> #never", True):
        said = cell.on.refused("wait_for", selector=selector, timeout_ms=500, tab_id=cell.tab)
        expect("a wait for %s names the pause" % selector, names_the_pause(said), held)
    cell.on.call("resume", tab_id=cell.tab)


def page_paused(cell):
    frame = in_its_frame(cell)
    cell.on.call("pause_on_exceptions", state="uncaught", tab_id=cell.tab)
    cell.on.js(cell.tab, "f.contentWindow.postMessage('late', '*'); 1")
    cell.stops(poke="setTimeout(() => { throw new Error('held') }, 0); 1")
    cell.on.call("wait_for", selector=frame + " >>> #late", timeout_ms=4000, tab_id=cell.tab)
    expect("the page is paused still", cell.is_paused(), True)
    cell.on.call("resume", tab_id=cell.tab)


STOPS = {"an exception": "throw new Error('uncaught')", "a breakpoint": "hit()", "debugger;": "debugger"}


def crashed(*tools):
    """Each of `tools` (its name and arguments) loads the page that crashed."""
    def run(cell):
        if cell.options.browser == "firefox":
            return
        ready(cell)
        for tool, args in tools:
            crash(cell)
            reply = timed(lambda: cell.on.call(tool, tab_id=cell.tab, **args(cell)))
            expect("the status of the page loaded", body(reply)["status"], 200)
            for what, code in STOPS.items():
                cell.on.js(cell.tab, "setTimeout(() => { %s }, 0); 1" % code)
                until("paused by " + what, cell.is_paused, True)
                cell.on.call("resume", tab_id=cell.tab)
                until("paused still", cell.is_paused, False)
    return run


def crashed_stopping(cell):
    """A breakpoint on what runs as the page loads stops the reload too."""
    if cell.options.browser == "firefox":
        return
    ready(cell)
    cell.on.call("set_breakpoint", url=cell.site + "/crashing", line_number=4, tab_id=cell.tab)
    crash(cell)
    said = timed(lambda: cell.on.refused("reload", tab_id=cell.tab))
    expect("the reload says where it stopped", "/crashing line 4" in said, True)
    cell.on.call("resume", tab_id=cell.tab)
    until("what ran", lambda: cell.on.js(cell.tab, "window.ran"), 1)


def ready(cell):
    """A page with another before it in its history, and what pauses each."""
    cell.tab = cell.open("/crashing?before")
    cell.goto(cell.tab, "/crashing")
    cell.on.call("pause_on_exceptions", state="uncaught", tab_id=cell.tab)
    for page in ("/crashing", "/crashing?before"):
        cell.on.call("set_breakpoint", url=cell.site + page, line_number=2, tab_id=cell.tab)


def crash(cell):
    cell.on.refused("send_cdp_command", method="Page.crash", tab_id=cell.tab)
    refused = lambda: cell.on.server.call("evaluate_js", {"expression": "1", "tab_id": cell.tab}).text
    until("the page crashed", lambda: "page crashed" in refused(), True)


def timed(load):
    before = time.time()
    said = load()
    expect("it took less than 5 s", time.time() - before < 5, True)
    return said


RELOAD = ("reload", lambda cell: {})
NAVIGATE = ("navigate", lambda cell: {"url": cell.site + "/crashing"})
AGAIN = ("loaded?again", 1)
TWICE = "f.src = f.src; setTimeout(() => { f.src = '%%(frame)s?again' }, %d)"
MOVING = {
    "frame/reload": moved("f.src = f.src"),
    "frame/reload-twice": moved(TWICE % 300, AGAIN, False),
    "frame/reload-twice-at-once": moved(TWICE % 5, AGAIN, False),
    "frame/same-site": moved("f.src = '%(frame)s?again'", AGAIN, False),
    "frame/other-origin": moved("f.src = '%(third)s/frame'", again=False),
    "frame/page-origin": moved("f.src = '/frame'", again=False),
    "frame/srcdoc": moved("f.srcdoc = '<button>in the frame</button>'", None),
    "frame/remove": moved("f.remove()", None),
    "frame/remove-and-add": moved("f.remove(); document.body.append(f)"),
    "frame/after-a-step": moved("f.src = f.src", before=stepped),
    "frame/without-its-breakpoint": moved("f.src = f.src", again=False, before=unset),
    "frame/outer-reload": moved("f.src = f.src", at=nested),
    "frame/reload-stops-again": stopping("%(frame)s"),
    "frame/other-origin-stops-again": stopping("%(third)s/frame"),
    "popup/same-site": popup_moved("%(frame)s?again", AGAIN),
    "popup/other-origin": popup_moved("%(third)s/frame", ("loaded", 2)),
    "popup/page-origin": popup_moved("/frame", ("loaded", 2)),
    "worker/ended": worker_ended,
    "styles/page": styles_while("page"),
    "styles/frame": styles_while("frame"),
    "crash/reload": crashed(RELOAD),
    "crash/reload-twice": crashed(RELOAD, RELOAD),
    "crash/navigate": crashed(NAVIGATE),
    "crash/back": crashed(("navigate", lambda cell: {"history": "back"})),
    "crash/reload-stops": crashed_stopping,
    "waits/as-it-pauses": with_a_breakpoint(as_it_pauses),
    "waits/resumed": with_a_breakpoint(resumed),
    "waits/webmcp": webmcp,
    "waits/paused-before": with_a_breakpoint(paused_before),
    "waits/frame-paused": frame_paused,
    "waits/page-paused": page_paused,
}


CELLS = {
    "leave/close-instance": leaving(close_instance),
    "leave/stop-browser": leaving(stop_browser),
    "leave/exit": leaving(Running.close),
    "leave/kill": leaving(kill),
}


def moving(run):
    """The cell `run` on a server of its own: a tab left stuck by one must
    not fail the next."""
    def alone(options, port):
        on = Running(options, *getattr(run, "flags", []))
        try:
            run(Moving(on, options, port))
        finally:
            on.close()
    return alone


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", help="a cell, or the start of some")
    parser.add_argument("--visible", action="store_true")
    options = parser.parse_args()

    port, failures, cells = serve(Site), 0, 0
    for name, run in {**CELLS, **{name: moving(run) for name, run in MOVING.items()}}.items():
        if options.only and not name.startswith(options.only):
            continue
        cells += 1
        detail = ""
        try:
            run(options, port)
        except (Check, ValueError, KeyError, StopIteration, OSError) as wrong:
            detail = str(wrong) or repr(wrong)
            failures += 1
        print("%s %-29s %s" % ("FAIL" if detail else "PASS", name, detail), flush=True)
    print("Pause matrix (%s): %d cells, %d failure(s)" % (options.browser, cells, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
