"""Every tool on a tab that waits for a server, on one browser.

While a tab is on its way to another page and the server has not answered,
Chrome holds what it is asked of the page the tab still shows, and runs it once
the server answers, in the page that comes. A tool failed after 10 to 40 s
naming a protocol command, and the code of an `evaluate_js` given up ran later,
in another page (#442). Firefox answers all of it at once, of the page shown.

`old`: tabs that have waited for longer than a call does (10 s from when they
left). Each tool must answer within 2 s: on Chrome fail naming the server, or
do its work when that needs nothing of the page; on Firefox do it. Then the
server answers, and the page that comes must be as it was written: nothing a
call left behind may run in it.

`new`: a tab that has just left, for a server that never answers, or answers
later. A call waits for the page that comes (Chrome), as long as it may, and
acts on it when it does, once it is parsed: Chrome runs what it held in a page
of which nothing is there yet (#450, #451). So does a tab that opens at such a
server. What a debugger tool sets meanwhile is that page's too. A server that answers with no
page (a download, a 204) leaves the tab where it was, and keeps the value of the
code that asked for it. `navigate`, `reload` and `lighthouse_report` go on at
once, and stop nothing when they fail, or say so; a page that does not come has no
report.

`frame`: so for a frame of another origin in the page, which waits for a server
of its own, as one that pays does: what acts in it is refused, or waits, as in a
tab, and the page around it answers at once. `wait_for` follows it to its next
page, wherever that comes from.

Usage (from the repository root):
    python3 -I tests/differential/held_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only cell] [--part K/N] [--visible]
Exits 1 when a cell fails.
"""

import argparse
import atexit
import json
import os
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)

from isolation_matrix import ROOT, Check, Running, body, expect, serve  # noqa: E402
from targets import add_part, in_part  # noqa: E402

# How long a call waits for the page to come, from when the tab left.
WAIT = 10
# The tabs that wait at once: an instance has 16 at most.
TABS = 12
# What the page that comes got: each event of its own, and what else a call
# could have changed. Line 4 is the first of its script.
PAGE = """<!doctype html><title>{0}</title><link rel=icon href=data:,><style>body {{ height: 3000px }}</style>
<h1 data-at="{0}">Shop</h1><a id=go href="/first">go</a> <button id=buy>Buy</button> <input id=text aria-label=text> <input id=file type=file>
<div id=card draggable=true>card</div><div id=slot ondragover="event.preventDefault()">slot</div><a id=away href="/never" target=_blank>away</a>
<script>
function findme() {{ return 1 }} console.log('shown');
setTimeout(() => {{ findme(); try {{ throw new Error('caught') }} catch (e) {{}} }}, 500);
window.got = [];
for (const type of ['click', 'input', 'change', 'keydown', 'mousedown', 'mouseover', 'dragstart', 'drop', 'scroll', 'focusin'])
  addEventListener(type, () => got.push(type), true);
</script>"""
# What a frame shows of what it got, as no other page can ask it; the server its
# link leaves for is in its URL.
FRAME = """<p id=state></p><script>
if (location.hash) go.href = location.hash.slice(1);
setInterval(() => { const own = got.filter(type => !['mouseover', 'focusin', 'scroll'].includes(type));
  state.textContent = `got ${own.join() || 'nothing'}, ran ${window.ran || 0}`; }, 100);
</script>"""
STATE = ("JSON.stringify([got, window.ran || 0, localStorage.length, scrollY, navigator.onLine, innerWidth === 777,"
         " document.title === 'changed'])")
UNTOUCHED = [[], 0, 0, 0, True, False, False]
# Where `findme()`'s code starts, 0-based.
FINDME = {"line_number": 4, "column_number": 20}


class Site(BaseHTTPRequestHandler):
    """`/first`, at once; `/held`, once `answer` is set; `/never`; `/later?N`,
    after N seconds; so `/parts?N`, whose body comes a moment after its head,
    and `/none?N` and `/file?N`, which are no page; `/framed`
    and `/near`, with a frame of another origin, in a process of its own and, as
    its site is the page's, in that of the page; `/outer`, whose frame has one."""

    answer = threading.Event()
    near = 0

    def log_message(self, *args):
        pass

    def do_GET(self):
        path, _, query = self.path.partition("?")
        if path == "/held":
            Site.answer.wait(900)
        elif path == "/never":
            time.sleep(60)
        elif query and path != "/first":
            time.sleep(float(query))
        page = PAGE.format(path)
        own = self.server.server_port
        frames = {"/framed": "localhost:%d/first" % own, "/near": "127.0.0.1:%d/first" % Site.near,
                  "/outer": "localhost:%d/holder" % own, "/holder": "a.localhost:%d/first" % own}
        if path in frames:
            page = page.replace("3000px", "600px").replace("Shop", "Outer")
            page += "<iframe src='http://%s#/never' style='width: 600px; height: 300px'></iframe>" % frames[path]
        else:
            page += FRAME
        page = page.encode()
        try:
            self.send_response(204 if path == "/none" else 200)
            self.send_header("Content-Type", "text/html")
            if path == "/file":
                self.send_header("Content-Disposition", "attachment; filename=held.txt")
            self.send_header("Content-Length", str(len(page)))
            self.end_headers()
            if path == "/parts":
                head, page = page.split(b"<h1", 1)
                self.wfile.write(head)
                time.sleep(0.4)
                page = b"<h1" + page
            self.wfile.write(page)
        except OSError:
            pass  # The tab is gone.


class On:
    """A tab on `/first`, or on another page, that then left for `path`; or
    `tab`, which opened so."""

    opened = []

    def __init__(self, running, site, path, page="/first", tab=None):
        self.running, self.site, self.path = running, site, path
        self.tab = tab or running.open(site + page)
        On.opened.append(self)

    def leave(self):
        self.running.js(self.tab, "setTimeout(() => { location.href = %s }, 0); 1" % json.dumps(self.path))
        self.left = time.time()

    def call(self, tool, **args):
        """`(reply, seconds it took)`."""
        before = time.time()
        reply = self.running.server.call(tool, args if tool == "list_tabs" else {"tab_id": self.tab, **args})
        return reply, time.time() - before

    def now(self, code="location.pathname"):
        """What `code` gives in the page shown, which must answer at once."""
        said, took = self.call("evaluate_js", expression=code)
        if said.is_error or took > 1:
            raise Check("then took %.1f s: %s" % (took, said.short(300)))
        return body(said.text)["value"]

    @staticmethod
    def close_all():
        while On.opened:
            on = On.opened.pop()
            on.running.server.call("close_tab", {"tab_id": on.tab})


class Framed(On):
    """A tab whose frame of another origin (f1) then left for `path`."""

    def __init__(self, running, site, path, page="/framed"):
        super().__init__(running, site, path, page)
        deadline = time.time() + 5
        while "[ref=f1e" not in running.call("snapshot", tab_id=self.tab):
            if time.time() > deadline:
                raise Check("the snapshot lists no frame of another origin")

    def leave(self, host=None):
        """The frame's own server is that of `site`, under its other name."""
        host = host or self.site.replace("127.0.0.1", "localhost")
        self.running.js(self.tab, "setTimeout(() => { document.querySelector('iframe').src = %s }, 0); 1"
                        % json.dumps(host + self.path))
        self.left = time.time()


# Where the server may read it, and a Firefox that is a snap too.
UPLOAD = tempfile.NamedTemporaryFile(suffix=".txt", dir=os.path.join(ROOT, "target"))
atexit.register(UPLOAD.close)  # Its end alone left it there.
FIELD = {"selector": "#text", "value": "x"}
# What each tool is asked, and what it must do on Chrome: "page" when it needs
# the page, else a text of the reply it gives without it.
TOOLS = {
    "evaluate_js": ({"expression": "window.ran = 1"}, "page"),
    "evaluate_js-promise": ({"expression": "await 1; window.ran = 1"}, "page"),
    "evaluate_js-gesture": ({"expression": "window.ran = 1", "user_gesture": True}, "page"),
    "snapshot": ({}, "page"),
    "find_in_snapshot": ({"text": "Buy"}, "page"),
    "inspect_dom": ({}, "page"),
    "click_element": ({"selector": "#buy"}, "page"),
    "click_element-report": ({"selector": "#buy", "report_changes": True}, "page"),
    "hover": ({"selector": "#buy"}, "page"),
    "fill_input": ({"selector": "#text", "text": "x"}, "page"),
    "fill_form": ({"fields": [FIELD]}, "page"),
    "press_key-selector": ({"selector": "#text", "key": "a"}, "page"),
    "drag": ({"from": "#card", "to": "#slot"}, "page"),
    "upload_file": ({"selector": "#file", "paths": [UPLOAD.name]}, "page"),
    "scroll": ({"y": 500}, "page"),
    "scroll-selector": ({"selector": "#slot"}, "page"),
    "capture_screenshot-selector": ({"selector": "h1"}, "page"),
    "capture_screenshot-full_page": ({"full_page": True}, "page"),
    "audit_page": ({}, "page"),
    "get_css_styles": ({"selector": "h1"}, "page"),
    "web_storage": ({"action": "set", "key": "a", "value": "b"}, "page"),
    "emulate": ({"width": 777, "height": 500}, "page"),
    "set_offline": ({"offline": True}, "page"),
    "wait_for": ({"text": "none", "timeout_ms": 500}, "page"),
    "pause_on_load": ({}, "page"),
    "send_cdp_command": ({"method": "Runtime.evaluate", "params": {"expression": "window.ran = 1"}}, "page"),
    # The page still shown is left to be pressed, seen, printed and listed.
    "press_key": ({"key": "a"}, "Pressed a"),
    "capture_screenshot": ({}, ""),
    "save_pdf": ({}, "PDF"),
    "get_console_logs": ({}, "shown"),
    "get_network_logs": ({}, "/first"),
    "get_network_logs-details": ({"include_details": True}, "/first"),
    "get_issues": ({}, "issue"),
    "get_performance_metrics": ({}, "JSHeapUsedSize"),
    "cookies": ({"action": "get"}, "cookies"),
    "search_scripts": ({"query": "function findme"}, "findme"),
    "mock_route": ({"url_pattern": "*/none", "body": "x"}, "route"),
    "list_tabs": ({}, "/first"),
}
# A page that pauses as it loads is reloaded, which a tab on Firefox would do
# too: the page that comes is then another.
CHROME_ONLY = ["pause_on_load", "send_cdp_command"]


# The same for a frame: "page" when a tool needs that of the frame.
IN_FRAME = {
    "click_element": ({"selector": "f1 >>> #buy"}, "page"),
    "hover": ({"selector": "f1 >>> #buy"}, "page"),
    "fill_input": ({"selector": "f1 >>> #text", "text": "x"}, "page"),
    "fill_form": ({"fields": [{"selector": "f1 >>> #text", "value": "x"}]}, "page"),
    "press_key-selector": ({"selector": "f1 >>> #text", "key": "a"}, "page"),
    "drag": ({"from": "f1 >>> #card", "to": "f1 >>> #slot"}, "page"),
    "upload_file": ({"selector": "f1 >>> #file", "paths": [UPLOAD.name]}, "page"),
    "scroll": ({"selector": "f1 >>> #slot"}, "page"),
    "get_css_styles": ({"selector": "f1 >>> h1"}, "page"),
    "snapshot-frame": ({"selector": "f1"}, "page"),
    "wait_for": ({"selector": "f1 >>> #none", "timeout_ms": 500}, "page"),
    # The page around it answers, and takes what is set.
    "snapshot": ({}, "The frame is on its way to http://localhost:"),
    "find_in_snapshot": ({"text": "Outer"}, "Outer"),
    "evaluate_js": ({"expression": "document.title"}, "/framed"),
    "click_element-page": ({"selector": "#buy"}, "clicked"),
    "wait_for-page": ({"text": "Outer"}, "Waited"),
    "get_network_logs": ({"include_details": True}, "/first"),
    "search_scripts": ({"query": "function findme"}, "findme"),
    "set_breakpoint": ({"url": "http://127.0.0.1:1/none.js", "line_number": 1, "column_number": 0}, "breakpoint"),
    "pause_on_exceptions": ({"state": "none"}, "pause"),
    "emulate": ({"locale": "fr-FR"}, "fr-FR"),
    "mock_route": ({"url_pattern": "*/none", "body": "x"}, "route"),
}


def named(cell):
    return cell.partition("-")[0]


def outcome(on, cell, tools):
    """The tool must answer within 2 seconds (to print takes longer), and as `tools` says."""
    args, wanted = tools[cell]
    reply, took = on.call(named(cell), **args)
    text = reply.text or json.dumps(reply.images)
    if took > (5 if cell == "save_pdf" else 2):
        raise Check("took %.1f s: %s" % (took, reply.short(200)))
    refused = wanted == "page" and on.running.browser == "chrome"
    if cell == "wait_for":  # What it waits for never comes.
        refused = True
    if reply.is_error != refused:
        raise Check("%s: %s" % ("not refused" if refused else "refused", reply.short(300)))
    server = on.site.partition("127.0.0.1")[2] + on.path
    if refused and on.running.browser == "chrome" and server not in text:
        raise Check("does not name the server: %s" % reply.short(300))
    if on.running.browser == "chrome" and wanted != "page" and wanted not in text:
        raise Check("does not say %r: %s" % (wanted, reply.short(300)))


def shown(on, path, within):
    """The tab must show `path` within some seconds."""
    deadline = time.time() + within
    while time.time() < deadline:
        said, _ = on.call("evaluate_js", expression="location.pathname + ' ' + document.readyState")
        if not said.is_error and body(said.text)["value"] == path + " complete":
            return
        time.sleep(0.05)
    raise Check("the tab did not get to %s: %s" % (path, said.short(200)))


def untouched(on):
    """The page that comes must have got nothing."""
    shown(on, "/held", 20)
    got = json.loads(on.running.js(on.tab, STATE))
    # On Firefox the tools did their work on the page before; what they set is
    # the tab's.
    if on.running.browser == "firefox":
        got = got[:2] + UNTOUCHED[2:]
    # The browser moves the mouse and the focus of a page itself.
    got[0] = [event for event in got[0] if event not in ("mouseover", "focusin", "scroll")]
    expect("the page that came", got, UNTOUCHED)


def frame_untouched(on):
    """So must that of the frame."""
    on.running.call("wait_for", tab_id=on.tab, selector='f1 >>> [data-at="/held"]', timeout_ms=20000)
    deadline = time.time() + 5
    while True:
        said = on.running.call("snapshot", tab_id=on.tab, selector="f1")
        if "got nothing, ran 0" in said:
            return
        if time.time() > deadline:
            raise Check("the frame's page that came: %s" % " ".join(said.split())[-300:])


def old(running, site, group, wanted):
    """The tools `wanted` on tabs that have waited for long, then what their pages got."""
    kind, tools, check = GROUPS[group]
    Site.answer.clear()
    tabs = {cell: kind(running, site, "/held?" + cell) for cell in wanted}
    for on in tabs.values():
        on.leave()
    time.sleep(WAIT + 0.5)
    wrong = {}
    for cell, on in tabs.items():
        try:
            outcome(on, cell, tools)
        except (Check, ValueError, KeyError) as error:
            wrong[cell] = str(error) or repr(error)
    Site.answer.set()
    for cell, on in tabs.items():
        try:
            try:
                check(on)
            except Check:
                # Firefox cuts what waits as the machine's network changes.
                if running.browser == "chrome":
                    raise
                on.leave()
                check(on)
        except (Check, ValueError, KeyError) as error:
            wrong[cell] = "; ".join(filter(None, [wrong.get(cell), str(error) or repr(error)]))
        yield group + "/" + cell, wrong.get(cell, "")


# What waits, the tools asked, and the check of the page that comes.
GROUPS = {"old": (On, TOOLS, untouched), "frame": (Framed, IN_FRAME, frame_untouched)}


def new_given_up(running, site):
    """Code given up while the server had not answered never runs."""
    on = On(running, site, "/later?4")
    on.leave()
    said, took = on.call("evaluate_js", expression="window.ran = 1", timeout_ms=1500)
    if running.browser == "chrome":
        if not said.is_error or site + "/later?4" not in said.text or took > 2.5:
            raise Check("took %.1f s: %s" % (took, said.short(300)))
    elif said.is_error or took > 1:
        raise Check("took %.1f s: %s" % (took, said.short(300)))
    shown(on, "/later", 10)
    expect("the page that came", json.loads(running.js(on.tab, STATE)), UNTOUCHED)


def new_waits(tool, args, check, path="/later?2"):
    """A call made as the tab left acts on the page that comes (Chrome), or at once on the one shown (Firefox)."""
    def run(running, site):
        on = On(running, site, path)
        on.leave()
        said, took = on.call(tool, **args)
        chrome = running.browser == "chrome"
        if said.is_error or took > (3.5 if chrome else 1.5):
            raise Check("took %.1f s: %s" % (took, said.short(300)))
        if (check if chrome else check.replace(path.partition("?")[0], "/first")) not in said.text:
            raise Check("says %s" % said.short(300))
    return run


def new_longer(running, site):
    """`timeout_ms` over the 10 s of one command is waited for."""
    on = On(running, site, "/later?11")
    on.leave()
    said, took = on.call("evaluate_js", expression="location.pathname", timeout_ms=20000)
    wanted = "/later" if running.browser == "chrome" else "/first"
    if said.is_error or body(said.text)["value"] != wanted or took > 12.5:
        raise Check("took %.1f s: %s" % (took, said.short(300)))


def waits_once(on, tool, **args):
    """The call waits for the page once, however many things it asks."""
    said, took = on.call(tool, **args)
    if on.running.browser == "chrome":
        server = on.site.partition("127.0.0.1")[2] + "/never"
        if not said.is_error or server not in said.text or not WAIT - 1.5 < took < WAIT + 1.5:
            raise Check("took %.1f s: %s" % (took, said.short(300)))
    elif said.is_error or took > 2:
        raise Check("took %.1f s: %s" % (took, said.short(300)))


def new_once(tool, **args):
    """A tool that asks the page several things waits for it once."""
    def run(running, site):
        on = On(running, site, "/never")
        on.leave()
        waits_once(on, tool, **args)
    return run


def new_frame(running, site):
    """So one that acts in a frame of another origin of the page shown."""
    on = Framed(running, site, "/never")
    On.leave(on)
    waits_once(on, "click_element", selector="f1 >>> #buy")


def frame_once(running, site):
    """A tool that acts in the frame waits for it once; `snapshot` then gives the
    page around it, and says where the frame goes."""
    on = Framed(running, site, "/never")
    on.leave()
    waits_once(on, "click_element", selector="f1 >>> #buy")
    on = Framed(running, site, "/never")
    on.leave()
    said, took = on.call("snapshot")
    if said.is_error or "Outer" not in said.text or took > (WAIT + 1 if running.browser == "chrome" else 1.5):
        raise Check("snapshot took %.1f s: %s" % (took, said.short(300)))
    if running.browser == "chrome" and "The frame is on its way to" not in said.text:
        raise Check("snapshot says %s" % said.short(500))


def frame_nested(running, site):
    """So a tool that acts in a frame of that frame, which is not unknown."""
    on = Framed(running, site, "/never", "/outer")
    on.leave()
    waits_once(on, "click_element", selector="f2 >>> #buy")


def frame_click(running, site):
    """A click that sends the frame there answers at once, and so do the tools
    that set what its next page has too."""
    on = Framed(running, site, "/never")
    for tool, args in [("click_element", {"selector": "f1 >>> #go"}), ("pause_on_exceptions", {"state": "none"}),
                       ("emulate", {"locale": "fr-FR"}), ("click_element", {"selector": "#buy"})]:
        said, took = on.call(tool, **args)
        if said.is_error or took > 1.8:
            raise Check("%s took %.1f s: %s" % (tool, took, said.short(300)))


def frame_waits(host=None, path="/later?2"):
    """A call made as the frame left acts on its page that comes (Chrome), or at
    once on the one shown (Firefox)."""
    def run(running, site):
        on = Framed(running, site, path)
        on.leave(host(site) if host else None)
        said, took = on.call("click_element", selector="f1 >>> #buy")
        if said.is_error or took > (3.5 if running.browser == "chrome" else 1.5):
            raise Check("took %.1f s: %s" % (took, said.short(300)))
        running.call("wait_for", tab_id=on.tab, selector='f1 >>> [data-at="%s"]' % path.partition("?")[0])
        time.sleep(0.3)
        said = running.call("snapshot", tab_id=on.tab, selector="f1")
        if ("got mousedown,click" if running.browser == "chrome" else "got nothing") not in said:
            raise Check("the frame's page that came: %s" % " ".join(said.split())[-300:])
    return run


def frame_followed(path, page="/framed", host=None):
    """`wait_for` waits for an element of the frame's next page, whichever
    process it comes in, for as long as it is asked to."""
    def run(running, site):
        on = Framed(running, site, path, page)
        on.leave(host(site) if host else None)
        said, took = on.call("wait_for", selector='f1 >>> [data-at="/later"]', timeout_ms=20000)
        if said.is_error or took > float(path.partition("?")[2]) + 1.5:
            raise Check("took %.1f s: %s" % (took, said.short(300)))
        said, took = on.call("click_element", selector="f1 >>> #buy")
        if said.is_error or took > 1.5:
            raise Check("then took %.1f s: %s" % (took, said.short(300)))
    return run


def new_popup(running, site):
    """So the first call on a tab that opens at such a server; `navigate` takes
    it elsewhere at once."""
    on = On(running, site, "/never")
    known = running.tabs()
    running.call("click_element", selector="#away", tab_id=on.tab)
    opened = [tab for tab in running.tabs() if tab not in known]
    expect("tabs opened", len(opened), 1)
    popup = On(running, site, "/never", tab=opened[0])
    waits_once(popup, "snapshot")
    said, took = popup.call("navigate", url=site + "/first")
    if said.is_error or took > 3:
        raise Check("navigate took %.1f s: %s" % (took, said.short(300)))
    expect("the page it shows then", popup.now(), "/first")


def new_click(running, site):
    """The reply to the click that leaves names the server."""
    on = On(running, site, "/never")
    running.js(on.tab, "go.href = '/never'")
    said, took = on.call("click_element", selector="#go")
    if said.is_error or took > 1.8:
        raise Check("took %.1f s: %s" % (took, said.short(300)))
    if running.browser == "chrome" and site + "/never" not in said.text:
        raise Check("does not name the server: %s" % said.short(300))


def new_code(value, path="/never", **args):
    """Code that sends the tab to the server itself answers at once. An object
    is read after the code, once the server answers: Chrome has it no more when
    a page came, and none is waited for longer than the code may take."""
    def run(running, site):
        on = On(running, site, path)
        said, took = on.call("evaluate_js", expression="location.href = '%s'; (%s)" % (path, json.dumps(value)), **args)
        if said.is_error or took > 1.5 + float(path.partition("?")[2] or 0):
            raise Check("took %.1f s: %s" % (took, said.short(300)))
        kept = not isinstance(value, dict) or path != "/never" or running.browser == "firefox"
        expect("its value", body(said.text)["value"], value if kept else None)
    return run


def new_stays(tool, code="location.pathname", value="/first", before=None, **args):
    """A tool that has the tab stay, or go elsewhere, does so at once, also right
    after another gave up, and the page shown then answers."""
    def run(running, site):
        on = On(running, site, "/never", page="/first?1")
        running.call("navigate", tab_id=on.tab, url=site + "/first?2")
        on.leave()
        time.sleep(0.3)
        if before:
            on.call(before)
        said, took = on.call(tool, **{key: site + arg if key == "url" else arg for key, arg in args.items()})
        if said.is_error or took > 3:
            raise Check("%s took %.1f s: %s" % (tool, took, said.short(300)))
        expect("the page shown then", on.now(code), value)
    return run


def new_fails(tool, says, stops, **args):
    """A call that fails before it takes the tab elsewhere leaves it on its way,
    or says that it no longer is."""
    def run(running, site):
        on = On(running, site, "/later?2")
        on.leave()
        time.sleep(0.3)
        said, took = on.call(tool, **args)
        if not said.is_error or says not in said.text or took > 1.5:
            raise Check("took %.1f s: %s" % (took, said.short(300)))
        stopped = stops and running.browser == "chrome"
        expect("it says that it stopped the tab", "stopped the tab on its way to %s/later?2" % site in said.text, stopped)
        time.sleep(max(0, on.left + 2.5 - time.time()))
        expect("the page shown then", on.now(), "/first" if stopped else "/later")
    return run


def new_no_report(running, site):
    """A URL the browser saves has no report, and is not said to be late."""
    on = On(running, site, "/first")
    said, took = on.call("lighthouse_report", url=site + "/file?1", categories=["seo"])
    if not said.is_error or "download" not in said.text or took > 3:
        raise Check("took %.1f s: %s" % (took, said.short(300)))


def new_late_report(running, site):
    """`lighthouse_report` of a page whose server has not answered after 30 s
    names it, where it gave the scores of the blank page it starts from, and what
    the tab emulated before is that of the page that comes."""
    seen = "[innerWidth, navigator.maxTouchPoints].join()"
    on = On(running, site, "/first")
    before = on.now(seen)
    said, took = on.call("lighthouse_report", url=site + "/later?33", categories=["seo"])
    if not said.is_error or site + "/later?33" not in said.text or took > 32.5:
        raise Check("took %.1f s: %s" % (took, said.short(300)))
    shown(on, "/later", 10)
    expect("what the page that came emulates", on.now(seen), before)


def new_no_page(path):
    """A server that answers with no page leaves the tab where it was: a call
    made meanwhile waits for the answer, and acts there."""
    def run(running, site):
        on = On(running, site, path)
        on.leave()
        said, took = on.call("evaluate_js", expression="location.pathname")
        if said.is_error or body(said.text)["value"] != "/first" or took > 3.5:
            raise Check("took %.1f s: %s" % (took, said.short(300)))
        time.sleep(max(0, on.left + 2.5 - time.time()))
        expect("the page shown then", on.now(), "/first")
    return run


def new_pauses(tool, **args):
    """What a debugger tool sets while the tab waits holds in the page that
    comes, which pauses (what it runs at once, as it loads, Chrome does not
    pause: it takes the setting as the page has begun)."""
    def run(running, site):
        on = On(running, site, "/later?2")
        # So does the page shown, until it has run it.
        time.sleep(1)
        on.leave()
        said, took = on.call(tool, **{key: site + arg if key == "url" else arg for key, arg in args.items()})
        if said.is_error or took > 1.5:
            raise Check("%s took %.1f s: %s" % (tool, took, said.short(300)))
        while time.time() < on.left + 6:
            stack, _ = on.call("call_stack")
            if not stack.is_error:
                break
            time.sleep(0.1)
        if stack.is_error or "/later?2" not in stack.text:
            raise Check("the page that came did not pause: %s" % stack.short(300))
        running.call("resume", tab_id=on.tab)
    return run


# Where a frame goes that is then in the page's process, or in one of its own.
HOME, AWAY = (lambda site: site), (lambda site: site.replace("127.0.0.1", "a.localhost"))
NEW = {
    "given-up": new_given_up,
    "evaluate_js": new_waits("evaluate_js", {"expression": "document.title"}, "/later"),
    "snapshot": new_waits("snapshot", {}, '("/later")'),
    "click_element": new_waits("click_element", {"selector": "#buy"}, "clicked"),
    "press_key": new_waits("press_key", {"key": "a"}, "Pressed"),
    "parsed-evaluate_js": new_waits("evaluate_js", {"expression": "document.body.tagName + document.title"},
                                    "BODY/parts", "/parts?1"),
    "parsed-snapshot": new_waits("snapshot", {}, 'heading "Shop"', "/parts?1"),
    "parsed-click_element": new_waits("click_element", {"selector": "#buy"}, "clicked", "/parts?1"),
    "timeout_ms": new_longer,
    "once-snapshot": new_once("snapshot"),
    "once-capture_screenshot": new_once("capture_screenshot", selector="h1"),
    "once-fill_form": new_once("fill_form", fields=[FIELD]),
    "once-frame": new_frame,
    "once-popup": new_popup,
    "click": new_click,
    "code": new_code(7),
    "code-object": new_code({"a": 1}, timeout_ms=1000),
    "code-object-204": new_code({"a": 1}, "/none?2"),
    "code-object-download": new_code({"a": 1}, "/file?1"),
    "stays-reload": new_stays("reload", "location.search", "?2"),
    "stays-reload-script": new_stays("reload", "window.ran", 5, init_script="window.ran = 5"),
    "stays-navigate": new_stays("navigate", url="/first"),
    "stays-navigate-script": new_stays("navigate", "window.ran", 5, url="/first", init_script="window.ran = 5"),
    "stays-back": new_stays("navigate", "location.search", "?1", history="back"),
    "stays-refused": new_stays("reload", "window.ran", 5, before="snapshot", init_script="window.ran = 5"),
    "stays-report": new_stays("lighthouse_report", url="/first", categories=["seo"]),
    "fails-script": new_fails("reload", "SyntaxError", True, init_script="let ="),
    "fails-history": new_fails("navigate", "no next page", False, history="forward"),
    "report-download": new_no_report,
    "report-late": new_late_report,
    "no-page-204": new_no_page("/none?2"),
    "no-page-download": new_no_page("/file?2"),
    "pauses-breakpoint": new_pauses("set_breakpoint", url="/later?2", **FINDME),
    "pauses-exceptions": new_pauses("pause_on_exceptions", state="all"),
    "frame-once": frame_once,
    "frame-nested": frame_nested,
    "frame-click": frame_click,
    "frame-waits": frame_waits(),
    "frame-waits-home": frame_waits(HOME),
    "frame-parsed": frame_waits(path="/parts?1"),
    "frame-followed": frame_followed("/later?0"),
    "frame-followed-late": frame_followed("/later?11"),
    "frame-followed-near": frame_followed("/later?1", "/near", lambda site: "http://127.0.0.1:%d" % Site.near),
    "frame-followed-home": frame_followed("/later?1", host=HOME),
    "frame-followed-away": frame_followed("/later?1", host=AWAY),
    "frame-followed-late-home": frame_followed("/later?11", host=HOME),
    "frame-followed-late-away": frame_followed("/later?11", host=AWAY),
}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", help="a cell (old/snapshot), or the start of some")
    add_part(parser)
    parser.add_argument("--visible", action="store_true")
    options = parser.parse_args()

    site = "http://127.0.0.1:%d" % serve(Site)
    Site.near = serve(Site)
    running, failures, cells = Running(options), 0, 0

    def told(cell, wrong):
        nonlocal failures, cells
        cells += 1
        failures += bool(wrong)
        print("%s %-34s %s" % ("FAIL" if wrong else "PASS", cell, wrong), flush=True)

    try:
        for index, (name, run) in enumerate(NEW.items()):
            if options.only and not ("new/" + name).startswith(options.only) or not in_part(index, options.part):
                continue
            wrong = ""
            try:
                run(running, site)
            except (Check, ValueError, KeyError) as error:
                wrong = str(error) or repr(error)
            On.close_all()
            told("new/" + name, wrong)
        skipped = CHROME_ONLY if options.browser == "firefox" else []
        for group, (_, tools, _) in GROUPS.items():
            wanted = [cell for index, cell in enumerate(tools) if in_part(index, options.part)
                      and cell not in skipped and (group + "/" + cell).startswith(options.only or "")]
            for first in range(0, len(wanted), TABS):
                for cell, wrong in old(running, site, group, wanted[first:first + TABS]):
                    told(cell, wrong)
                On.close_all()
    finally:
        Site.answer.set()
        running.close()
    print("Held matrix (%s): %d cells, %d failure(s)" % (options.browser, cells, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
