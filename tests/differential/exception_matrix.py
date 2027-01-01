"""What pauses a page that pauses on exceptions, on one browser.

pause_on_exceptions is for the page's code, and the agent's. The server's own
throws too, or is thrown to: a selector that is not valid, a window of another
origin, a getter of the page's that throws to what reads it. All of it is caught, and
it paused the page in code that is not the page's, the tool failing (#460).

`<tool>...`: each tool, on a page whose elements throw when they are asked, and with
a selector that is not valid, answers with `uncaught` and with `all` what it
answers with `none`, and leaves nothing paused.

`place/...`: so do three of them wherever the page is: the debugger of each tab, of
each frame of another origin and of a page loaded after a crash is told on its own.

`page/...`: what the page's code throws to itself or to nobody, whatever tool led it
there, and what the agent's does, pauses where it is thrown, and only when it should.

`step/...`: an agent that steps in code of the page's that the server's read runs keeps
its place there when a line throws.

`over/...`: a pause that the agent ends before Firefox tells it (20 ms after) holds back
nothing of what comes next.

`log/...`: an error of the page's that a tool led to is in its console.

`breakpoint/<tool>...`: a breakpoint holds the page's code whoever runs it, so one in
what the elements are asked pauses the page in the tools that ask them. Their reply says
where it paused, at once, and a click says whether it reached the page (#463).

Usage (from the repository root):
    python3 -I tests/differential/exception_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only cell] [--visible]
Exits 1 when a cell fails.
"""

import argparse
import json
import os
import re
import sys
import tempfile
import time
from urllib.parse import urlencode

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "tests", "compare"))

from mcp_client import Server  # noqa: E402
from siteserver import Site  # noqa: E402

sys.path.insert(0, HERE)
from document_names_matrix import difference  # noqa: E402

PAGE = """<!doctype html><html lang=en><title>throwing</title><meta charset=utf-8><link rel=icon href=data:,>
<script>
const thrown = what => { throw new Error('mine: ' + what); };
class Grim extends HTMLElement {
  get onclick() { thrown('onclick'); }
  get disabled() { for (const time of [1, 2]) { try { throw new Error('mine: ' + time); } catch (e) {} } thrown('disabled'); }
  get checked() { return this.inner(90); } inner(deep) { deep ? this.inner(deep - 1) : thrown('checked'); }
}
function says() { thrown('message'); }
Object.defineProperty(Grim.prototype, 'validationMessage', { get: says });
Object.defineProperty(Grim.prototype, 'required', { get: () => thrown('required') });
for (const name of ['type', 'selected']) Object.defineProperty(Grim.prototype, name, { get() { thrown(name); } });
customElements.define('x-grim', Grim);
customElements.define('x-slow', class extends HTMLElement {
  get checked() { const until = Date.now() + 1700; while (Date.now() < until); thrown('slow'); }
});
customElements.define('x-dull', class extends HTMLElement { focus = false; });
const asks = () => { try { return document.querySelector('x-grim').checked; } catch (e) { return 'caught'; } };
var steps = { get value() {
  let first = 0;
  try { thrown('step'); } catch (e) { first = 1; }
  first += 1;
  return first;
} };
</script>
<h1>Top</h1><x-grim role=checkbox aria-label=grim aria-invalid=true tabindex=0>grim</x-grim><button id=ok>Ok</button>
<input id=field aria-label=field><select id=list aria-label=list><option>one<option>two</select><input type=file id=file aria-label=file>
<div id=from draggable=true>from</div><div id=to ondragover="event.preventDefault()">to</div>
<button id=bad onclick="thrown('click')">bad</button><button id=catches onclick="try { thrown('click') } catch (e) {}">catches</button>
<button id=asks onclick="asks()">asks</button><input id=refuses aria-label=refuses oninput="thrown('input')">
<select id=picky aria-label=picky onchange="thrown('change')"><option>one<option>two</select><x-dull>dull</x-dull>
<button id=named>named</button><script>named.addEventListener('click', function get() { thrown('get'); });</script>
<button id=slows onclick="document.body.append(Object.assign(document.createElement('x-slow'), { role: 'checkbox', textContent: 'slow' }))">slows</button>
<iframe src="%(other)s" width=300 height=60></iframe><iframe width=300 height=60 srcdoc="<script>
const thrown = what => { throw new Error('mine: ' + what); }, later = () => setTimeout(() => thrown('later'), 50);
customElements.define('x-grim', class extends HTMLElement { get checked() { thrown('within'); } });
var grim = { get value() { try { throw new Error('mine: once'); } catch (e) {} throw new Error('mine: value'); } };
</script><button>inside</button><x-grim role=checkbox>within</x-grim>"></iframe>
<p id=far style="margin-top: 3000px">far</p>"""

NOT_VALID = {"selector": "["}
FILE = os.path.join(ROOT, "README.md")
PDF = os.path.join(tempfile.gettempdir(), "exception_matrix_%d.pdf" % os.getpid())
KEEPS = {"expression": "location.reload(); await new Promise(r => setTimeout(r, 2000))"}
# The element this adds throws after 1.7 s, when the call waits for the outline no more.
SLOW = {"selector": "#slows", "report_changes": True}
# What goes on in the page after the reply: how long it may take to pause it.
GOES_ON = {id(KEEPS): 1.5, id(SLOW): 1}

# Each cell of a tool: the call.
TOOLS = {
    "snapshot": ("snapshot", {}),
    "snapshot, not valid": ("snapshot", NOT_VALID),
    "find_in_snapshot": ("find_in_snapshot", {"text": "Ok"}),
    "find_in_snapshot, not valid": ("find_in_snapshot", {"regex": "("}),
    "inspect_dom": ("inspect_dom", {"query": "Top"}),
    "click_element": ("click_element", {"selector": "#ok"}),
    "click_element, not valid": ("click_element", NOT_VALID),
    "click_element, no element": ("click_element", {"selector": "#none"}),
    "click_element, report_changes": ("click_element", {"selector": "#ok", "report_changes": True}),
    "click_element, slow to report": ("click_element", SLOW),
    "hover": ("hover", {"selector": "x-grim"}),
    "hover, not valid": ("hover", NOT_VALID),
    "scroll": ("scroll", {"selector": "#far"}),
    "scroll, not valid": ("scroll", NOT_VALID),
    "fill_input": ("fill_input", {"selector": "#field", "text": "x"}),
    "fill_input, a list": ("fill_input", {"selector": "#list", "text": "two"}),
    "fill_input, not valid": ("fill_input", {"selector": "[", "text": "x"}),
    "fill_form": ("fill_form", {"fields": [{"selector": "#field", "value": "y"}]}),
    "fill_form, not valid": ("fill_form", {"fields": [{"selector": "[", "value": "y"}]}),
    "press_key": ("press_key", {"selector": "#field", "key": "a"}),
    "press_key, not valid": ("press_key", {"selector": "[", "key": "a"}),
    "press_key, no focus()": ("press_key", {"selector": "x-dull", "key": "a"}),
    "drag": ("drag", {"from": "#from", "to": "#to"}),
    "drag, not valid": ("drag", {"from": "[", "to": "#to"}),
    "wait_for": ("wait_for", {"text": "Top", "timeout_ms": 1000}),
    "wait_for, not valid": ("wait_for", {"selector": "[", "timeout_ms": 1000}),
    "capture_screenshot": ("capture_screenshot", {"selector": "#ok"}),
    "capture_screenshot, not valid": ("capture_screenshot", NOT_VALID),
    "capture_screenshot, full_page": ("capture_screenshot", {"full_page": True}),
    "get_css_styles": ("get_css_styles", {"selector": "#ok", "properties": ["color"]}),
    "get_css_styles, not valid": ("get_css_styles", NOT_VALID),
    "upload_file": ("upload_file", {"selector": "#file", "paths": [FILE]}),
    "upload_file, not valid": ("upload_file", {"selector": "[", "paths": [FILE]}),
    "audit_page": ("audit_page", {}),
    "get_performance_metrics": ("get_performance_metrics", {}),
    "get_issues": ("get_issues", {}),
    "profile_page_performance": ("profile_page_performance", {"duration_ms": 200, "insights": True}),
    "search_scripts": ("search_scripts", {"query": "class Grim"}),
    "save_pdf": ("save_pdf", {"path": PDF}),
    "emulate": ("emulate", {"width": 900, "height": 700}),
    "evaluate_js": ("evaluate_js", {"expression": "[1, {a: document.title}]"}),
    "evaluate_js, a list of nodes": ("evaluate_js", {"expression": "document.querySelectorAll('button')"}),
    "evaluate_js, a getter throws": ("evaluate_js", {"expression": "({get g() { return asks.call() && thrown('value'); }})"}),
    "evaluate_js, an iframe's value": ("evaluate_js", {"expression": "frames[1].grim"}),
    "evaluate_js, a promise": ("evaluate_js", {"expression": "new Promise(r => setTimeout(r, 50, [1]))"}),
    "evaluate_js, leaves the page": ("evaluate_js", KEEPS),
}
# What a reply says that two pages alike do not share, or measures.
MEASURED = re.compile(r"https?://[^\s\"]*|\b(f\d+)?e\d+\b|\bf\d+\b|\b[0-9A-F]{32}\b|\"scriptId\": \"[^\"]*\"|\b\d+(\.\d+)?\b")
# The tools whose reply says what was measured at the time: only whether they answered is compared.
COUNTS = ("get_performance_metrics", "profile_page_performance")

# A getter of the page's that leaves something to run, which no read of the server's is thrown.
LATER = """{ customElements.define('x-late', class extends HTMLElement { get checked() { setTimeout(() => thrown('later'), 50); } });
document.createElement('x-late').checked; } 1"""
# A method that looks like a getter from outside, as the browser calls it with nothing.
OWN_GET = """{ customElements.define('x-gets', class extends HTMLElement { get() { thrown('own'); } });
const own = document.createElement('x-gets'); setTimeout(own.get.bind(own), 50); } 1"""
# What must pause the page, when and where: the call that leads there, and the function paused in
# with `uncaught` and with `all` (None: it goes on).
PAUSES = {
    "a handler throws": ("click_element", {"selector": "#bad"}, "thrown", "thrown"),
    "a handler catches": ("click_element", {"selector": "#catches"}, None, "thrown"),
    "a handler asks the element": ("click_element", {"selector": "#asks"}, None, "thrown"),
    "a field's handler throws": ("fill_input", {"selector": "#refuses", "text": "x"}, "thrown", "thrown"),
    "a list's handler throws": ("fill_input", {"selector": "#picky", "text": "two"}, "thrown", "thrown"),
    "a handler named get throws": ("click_element", {"selector": "#named"}, "thrown", "thrown"),
    "a timer named get throws": ("evaluate_js", {"expression": "setTimeout(function get() { thrown('timer') }, 50); 1"}, "thrown", "thrown"),
    "what a getter left throws": ("evaluate_js", {"expression": LATER}, "thrown", "thrown"),
    "an element's own get throws": ("evaluate_js", {"expression": OWN_GET}, "thrown", "thrown"),
    "a timer throws": ("evaluate_js", {"expression": "setTimeout(() => thrown('timer'), 50); 1"}, "thrown", "thrown"),
    "an iframe's timer throws": ("evaluate_js", {"expression": "frames[1].eval('later()'); 1"}, "thrown", "thrown"),
    "a timer asks the element": ("evaluate_js", {"expression": "setTimeout(asks, 50); 1"}, None, "thrown"),
    "the agent asks the element": ("evaluate_js", {"expression": "asks()"}, None, "thrown"),
}
# Where the page may be: what leads there gives the arguments that name its tab and what its selectors
# begin with.
PLACES = {
    "another site": lambda page: page.goes(page.url, page.elsewhere),
    "a page the tab went back to": lambda page: page.goes(page.url, "about:blank", history="back"),
    "a page that crashed": lambda page: page.crashed(),
    "a popup": lambda page: page.popup(),
    "an isolated tab": lambda page: page.opened(page.server.call("open_tab", {"url": page.url, "isolated": True})),
    "a frame of another origin": lambda page: page.framed(),
}
READS = {"click_element": {"selector": "["}, "snapshot": {}, "evaluate_js": {"expression": "[1]"}}
# What ends a pause: the call, made as soon as the page paused.
OVER = {
    "the agent resumes the page": lambda page: page.server.call("resume"),
    "the agent leaves the page": lambda page: page.server.call("navigate", {"url": page.elsewhere}),
}
LOGS = {
    "click_element": ("click_element", {"selector": "#bad"}, "mine: click"),
    "fill_input": ("fill_input", {"selector": "#refuses", "text": "x"}, "mine: input"),
    "fill_input, a list": ("fill_input", {"selector": "#picky", "text": "two"}, "mine: change"),
}


# The page, whose elements answer, all of them through this line.
ANSWERS = "  return what;"
CALM = PAGE.replace("{ throw new Error('mine: ' + what); };", "{\n%s\n};" % ANSWERS, 1)
CALM += "<script>var clicks = 0; addEventListener('click', () => clicks++, true)</script>"
# The tools that ask the elements, with what the breakpoint waits for, if anything: the outline that
# is read after the click is the second.
ASKS = {
    "snapshot": ("snapshot", {}),
    "find_in_snapshot": ("find_in_snapshot", {"text": "Ok"}),
    "click_element, report_changes": ("click_element", {"selector": "#ok", "report_changes": True}),
    "hover, report_changes": ("hover", {"selector": "#ok", "report_changes": True}),
    "evaluate_js": ("evaluate_js", {"expression": "asks()"}),
    "click_element, its second outline": ("click_element", {"selector": "#ok", "report_changes": True}, "clicks"),
}


def told(reply):
    """The JSON a reply has after its first line."""
    if "{" not in reply.text:
        raise RuntimeError("no JSON: " + reply.short(160))
    return json.loads(reply.text[reply.text.index("{"):])


class Page:
    """The page, loaded anew for each call, on a server of its own."""

    def __init__(self, server, site, browser):
        self.server, self.site, self.browser = server, site, browser
        path = self.path(PAGE % {"other": site.other_origin("/basic.html")})
        self.url, self.elsewhere = site.url(path), site.other_origin(path)

    def path(self, html):
        return "/page?" + urlencode({"html": html})

    def call(self, state, tool, args):
        self.server.call("navigate", {"url": self.url})
        self.server.call("pause_on_exceptions", {"state": state})
        reply = self.server.call(tool, args, timeout=60)
        if "Unknown argument" in reply.text:
            raise RuntimeError("the tool did not run: " + reply.short(160))
        return reply

    def goes(self, *urls, history=None):
        for url in urls:
            self.server.call("navigate", {"url": url})
        if history:
            self.server.call("navigate", {"history": history})
        return {}, ""

    def crashed(self):
        self.goes(self.url)
        if self.browser == "chrome":  # No command crashes a page of Firefox.
            self.server.call("send_cdp_command", {"method": "Page.crash", "params": {}})
            time.sleep(0.3)
        self.server.call("reload")
        return {}, ""

    def opened(self, reply):
        return {"tab_id": json.loads(reply.text)["tab_id"]}, ""

    def popup(self):
        self.goes(self.site.url("/basic.html"))
        opening = {"expression": "window.open(%s); 1" % json.dumps(self.url), "user_gesture": True}
        before = self.server.call("list_tabs").text
        self.server.call("evaluate_js", opening)
        for _ in range(40):
            tabs = self.server.call("list_tabs").text
            new = [tab for tab in json.loads(tabs)["tabs"] if '"%s"' % tab["tab_id"] not in before]
            if new:
                self.server.call("wait_for", {"text": "Top", "timeout_ms": 5000, "tab_id": new[0]["tab_id"]})
                return {"tab_id": new[0]["tab_id"]}, ""
            time.sleep(0.05)
        raise RuntimeError("no popup: " + tabs[:200])

    def framed(self):
        self.goes(self.site.url(self.path("<!doctype html><title>t</title><iframe src='%s' width=600 height=400></iframe>" % self.elsewhere)))
        for _ in range(40):
            shown = self.server.call("snapshot").text
            if '"Top"' in shown:
                return {}, re.search(r"\[frame=(f\d+)\]", shown)[1] + " >>> "
            time.sleep(0.05)
        raise RuntimeError("no frame")

    def paused(self, seconds, tab={}):
        """The functions of the stack the page of `tab` is paused in, waited for up to `seconds`; it goes on then."""
        until = time.monotonic() + seconds
        while True:
            stack = self.server.call("call_stack", tab)
            if not stack.is_error or time.monotonic() > until:
                break
            time.sleep(0.05)
        if stack.is_error:
            return None
        while "was not paused" not in self.server.call("resume", tab).text:
            pass
        frames = told(stack)["frames"]
        return [frame.get("function_name") for frame in frames]


def same_answer(page, tool, args):
    """Why the tool does not answer the same whatever pauses the page, if it does not."""
    def said(reply):
        return (reply.is_error, None if tool in COUNTS else MEASURED.sub("N", reply.text))

    wanted = None
    for state in ("none", "uncaught", "all"):
        reply = page.call(state, tool, args)
        stopped = page.paused(GOES_ON.get(id(args), 0))
        if stopped:
            return "%s: paused in %s: %s" % (state, " < ".join(map(str, stopped[:4])), reply.short(160))
        wanted = wanted or said(reply)
        if said(reply) != wanted:
            return "%s: %s" % (state, difference(wanted, said(reply)))
    return ""


def same_there(page, lead):
    """Why one of READS leaves the page paused where `lead` leads, or nothing pauses it there, if so."""
    tab, within = lead(page)
    page.server.call("pause_on_exceptions", {"state": "all", **tab})
    for tool, args in READS.items():
        args = {**args, "selector": within + args["selector"]} if "selector" in args else args
        reply = page.server.call(tool, {**args, **tab}, timeout=60)
        stopped = page.paused(0, tab)
        if stopped:
            return "%s: paused in %s: %s" % (tool, " < ".join(map(str, stopped[:4])), reply.short(160))
    page.server.call("evaluate_js", {"expression": "nope", **tab})
    stopped = page.paused(1, tab)
    page.server.call("pause_on_exceptions", {"state": "none", **tab})
    if tab:
        page.server.call("close_tab", tab)
    return "" if stopped else "what the agent's code throws pauses nothing"


def pauses(page, tool, args, *functions):
    for state, function in zip(("uncaught", "all"), functions):
        reply = page.call(state, tool, args)
        stopped = page.paused(2 if function else 0.3)
        if (stopped or [None])[0] != function:
            return "%s: paused in %s, not in %s: %s" % (state, stopped, function, reply.short(160))
    return ""


def steps(page):
    """Why an agent that stops in a getter that `evaluate_js` reads, and steps over what it throws, is not
    there after each step, if so."""
    for state in ("none", "uncaught", "all"):
        page.server.call("navigate", {"url": page.url})
        page.server.call("pause_on_exceptions", {"state": state})
        line = (PAGE % {"other": ""}).split("let first")[0].count("\n")
        reply = page.server.call("set_breakpoint", {"url": page.url, "line_number": line})
        page.server.call("evaluate_js", {"expression": "steps"}, timeout=60)
        at = []
        for _ in range(4):
            step = page.server.call("step_over")
            at.append(told(step)["location"] if "{" in step.text else None)
        bound = told(reply)["breakpoint_id"]
        page.server.call("remove_breakpoint", {"breakpoint_id": bound})
        page.paused(0)
        if not all(at):
            return "%s: steps end at %s" % (state, [place and place["line_number"] for place in at])
    return ""


def over(page, end):
    """Why `snapshot` does not answer at once, without a pause, after one that `end` ended, if so."""
    for delay in (0.002, 0.008, 0.015):
        page.call("all", "evaluate_js", {"expression": "setTimeout(() => thrown('early'), 0); 1"})
        time.sleep(delay)
        end(page)
        page.server.call("pause_on_exceptions", {"state": "uncaught"})
        reply = page.server.call("snapshot", timeout=60)
        stopped = page.paused(0)
        if stopped or reply.is_error or reply.ms > 5000:
            return "after %d ms: %d ms, paused in %s: %s" % (delay * 1000, reply.ms, (stopped or [])[:4], reply.short(160))
    return ""


def logs(page, tool, args, message):
    page.server.call("get_console_logs", {"clear": True})
    page.call("none", tool, args)
    for _ in range(20):
        logged = page.server.call("get_console_logs")
        if message in logged.text:
            return ""
        time.sleep(0.05)
    return logged.short(160)


def names_the_pause(page, tool, args, condition=None, asks=True):
    """Why the reply does not say that a breakpoint in what the elements are asked paused the page, and
    where, if so; or why nothing was paused, when it `asks` them."""
    url = page.site.url(page.path(CALM % {"other": page.site.other_origin("/basic.html")}))
    page.server.call("navigate", {"url": url})
    line = CALM.split(ANSWERS)[0].count("\n")
    placed = page.server.call("set_breakpoint", {"url": url, "line_number": line, **({"condition": condition} if condition else {})})
    reply = page.server.call(tool, args, timeout=60)
    stopped = page.paused(0)
    page.server.call("remove_breakpoint", {"breakpoint_id": told(placed)["breakpoint_id"]})
    named = "paused in the debugger at %s line %d" % (url, line) in reply.text
    if bool(stopped) != named or asks and not stopped:
        return "paused in %s: %s" % ((stopped or [None])[0], reply.text.replace(url, "URL")[:200])
    clicks = json.loads(page.server.call("evaluate_js", {"expression": "clicks"}).text)["value"]
    if stopped and bool(clicks) == reply.is_error or reply.ms > 2000 and named:
        return "%d ms, %d click(s): %s" % (reply.ms, clicks, reply.text.replace(url, "URL")[:160])
    return ""


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", help="a cell, or the start of some")
    parser.add_argument("--visible", action="store_true")
    options = parser.parse_args()

    cells = {name: lambda page, call=call: same_answer(page, *call) for name, call in TOOLS.items()}
    cells.update({"place/" + name: lambda page, lead=lead: same_there(page, lead) for name, lead in PLACES.items()})
    cells.update({"page/" + name: lambda page, call=call: pauses(page, *call) for name, call in PAUSES.items()})
    cells["step/in a getter that a read runs"] = steps
    cells.update({"over/" + name: lambda page, end=end: over(page, end) for name, end in OVER.items()})
    cells.update({"log/" + name: lambda page, call=call: logs(page, *call) for name, call in LOGS.items()})
    cells.update({"breakpoint/" + name: lambda page, call=call: names_the_pause(page, *call, asks=False) for name, call in TOOLS.items()})
    cells.update({"breakpoint/" + name: lambda page, call=call: names_the_pause(page, *call) for name, call in ASKS.items()})
    site = Site()
    # Where upload_file reads and save_pdf writes, wherever this is run from
    roots = [arg for root in (ROOT, tempfile.gettempdir()) for arg in ("--upload-root", root)]
    server = Server([options.bin, "--browser", options.browser, "--tool-groups", "all", *roots]
                    + ([] if options.visible else ["--headless"]), timeout=120)
    failures = count = 0
    try:
        page = Page(server, site, options.browser)
        for name, run in cells.items():
            if options.only and not name.startswith(options.only):
                continue
            count += 1
            try:
                problem = run(page)
            except Exception as error:  # a cell that cannot run is a failure
                problem = "%s: %s" % (type(error).__name__, str(error)[:200])
            failures += bool(problem)
            print("%s %-33s %s" % ("FAIL" if problem else "PASS", name, problem), flush=True)
    finally:
        server.close()
        site.stop()
        if os.path.exists(PDF):
            os.remove(PDF)
    print("Exception matrix (%s): %d cells, %d failure(s)" % (options.browser, count, failures))
    return 1 if failures or not count else 0


if __name__ == "__main__":
    sys.exit(main())
