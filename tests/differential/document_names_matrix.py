"""A page with names of its own for what the browser defines, on one browser.

An `<img>`, a `<form>`, an `<iframe>`, an `<embed>` or an `<object>` takes, by
its `name`, the place of the property of `document` of that name: with
`<img name=body>`, `document.body` is the image. A script that reads such a
property reads the element: snapshot answered an empty outline, the tools
given a selector failed with a TypeError, and a move back took 30 s (#426; a
form's fields do the same to their form, #410, form_names_matrix.py).

A script of the page takes the place of a global: a `let` (or a `class`)
wherever a script names it, a function also as a property of the window. With a
`class Map`, snapshot failed, with an `Event` of the page's, fill_input did, and
with a `scrollY`, scroll said that nothing moved (#443). What reads a value among
the page's scripts had its own: with that class evaluate_js described a Map without
its size (#459), and with a `class Set` no logged error had its causes. Those read
what the page made before it took any name. They reach the browser's own from a
value, so the page with a `let` for each global also has a function of its own as the
`constructor` of its lists and strings: one that gives its `List` the prototype of the
browser's `Array` has.

Here one page has an element for every property `document` has, or a global of
its own for every one of the browser's, in the page, in a frame of it and in two
of another origin, and each tool that reads the page must answer as on the same
page without them.

Usage (from the repository root):
    python3 -I tests/differential/document_names_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only kind[:tool]] [--names]
With --names, a tool that answers something else is tried with each name
alone, to say which one does it. Exits 1 when a cell fails.
"""

import argparse
import hashlib
import json
import os
import re
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlparse

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "tests", "compare"))

from mcp_client import Server  # noqa: E402

sys.path.insert(0, HERE)
from value_matrix import JSON_FORM, OTHER  # noqa: E402

# Made before the page takes a name: every kind of value (whose own code knows
# the browser's `Error`), an error with causes, and what throws it later.
KEPT = """<script>window.kept = (Error => ({ %s }))(Error);
kept.cause = new Error("outer", { cause: new TypeError("inner", { cause: { k: [1, "two"] } }) });
kept.fail = setTimeout.bind(window, () => { throw kept.cause; });</script>""" % ", ".join(
    "%s: (%s)" % (json.dumps(kind), expression) for kind, (expression, _) in {**JSON_FORM, **OTHER}.items())
# What a tool needs of the browser's own as a property of the window: no value
# leads to it. A function of the page's takes that place, and a `let` does not.
NEEDS = {"evaluate_js": "JSON", "evaluate_on_call_frame": "JSON"}

# Every global a script may take the place of.
GLOBALS = """(() => { const names = new Set();
for (let of = window; of && of !== Object.prototype; of = Object.getPrototypeOf(of)) for (const name of Object.getOwnPropertyNames(of))
    if (of !== window || Object.getOwnPropertyDescriptor(of, name).configurable) names.add(name);
return [...names].filter(name => /^[a-z_]\\w*$/i.test(name)).sort(); })()"""

# Every property of `document`, those of its prototypes included.
PROPERTIES = """(() => { const names = new Set();
for (let of = document; of; of = Object.getPrototypeOf(of)) Object.getOwnPropertyNames(of).forEach(name => names.add(name));
return [...names].filter(name => /^\\w+$/.test(name)).sort(); })()"""

# The elements that take the place of a property by their name. An `<iframe>`
# gives its window and is a document more, so only some names are tried with
# it.
KINDS = {
    "img": "<img hidden alt='' name=%s>",
    "form": "<form hidden name=%s></form>",
    "object": "<object hidden name=%s></object>",
    "embed": "<embed hidden name=%s>",
    "iframe": "<iframe hidden name=%s></iframe>",
}
# The scripts that take the place of a global: a function says that it was
# called. The same page without them declares as much, where nothing sees it.
SCRIPTS = {
    "let": "let %s = {page: 1};",
    "function": "function %s() { window.called = 1; }",
}
MAKERS = """for (const { __proto__: made } of [[], new ''.constructor]) { const { name } = made.constructor;
made.constructor = ({ [name]() { window.called = 1; } })[name]; }"""
DECLARED = {"all": "<script>%s window.declared = 1;</script>", "plain": "<script>(() => { %s window.declared = 1; })()</script>"}
FEW = {"iframe": ["activeElement", "body", "createRange", "defaultView", "documentElement", "elementFromPoint", "hasFocus",
                  "host", "nodeType", "querySelector", "querySelectorAll", "readyState", "title", "visibilityState"]}

# What the page and its frame hold besides the named elements.
CONTENT = """<h1>the %(place)s</h1><p id=words>words of the %(place)s</p>
<button id=b onclick="try { top.hits = (top.hits || 0) + 1; } catch (e) {}">go %(place)s</button><input id=i aria-label="field %(place)s">
<select id=s aria-label="list %(place)s"><option>one<option>two</select>
<div id=e contenteditable role=textbox aria-label="editor %(place)s">x</div><label id=lost for=nothing>of no field</label>
<div id=host><template shadowrootmode=open><button id=in>shadow %(place)s</button></template></div>
<div><template shadowrootmode=closed><button>closed %(place)s</button></template></div>
<div id=set>set by a script</div><x-own id=own role=button>own %(place)s</x-own><script>set.onclick = () => {};</script>"""
HEAD = """<!doctype html><html lang=en><head><title>The %s</title><link rel=icon href=data:,><style>#b { color: rgb(1, 2, 3) }</style>
<script>customElements.define("x-own", class extends HTMLElement { get disabled() { return true; } });</script></head><body>"""
PAGE = (HEAD % "title" + KEPT.replace("%", "%%") + "%(named)s" + CONTENT % {"place": "page"} + """
<div id=from draggable=true>from</div><div id=to ondragover="event.preventDefault()" ondrop="window.dropped = 1">to</div>
<iframe id=fr width=500 height=260 src="/frame?%(query)s"></iframe><iframe id=site width=500 height=260 src="%(site)s/frame?%(query)s"></iframe>
<iframe id=port width=500 height=260 src="%(port)s/frame?%(query)s"></iframe><div style="height: 3000px"></div><p id=far>far</p>
<script>window.said = 'an inline script';</script></body></html>""")
FRAME = HEAD % "frame" + "%(named)s" + CONTENT % {"place": "frame"} + "</body></html>"

# What each cell compares.
TOOLS = ["snapshot", "find_in_snapshot", "inspect_dom", "wait_for", "click_element", "report_changes", "hover", "scroll",
         "fill_input", "fill_form", "press_key", "drag", "capture_screenshot", "get_css_styles", "audit_page", "get_issues",
         "get_performance_metrics", "profile_page_performance", "background tab", "navigate back", "search_scripts",
         "frame of another site", "frame of another port", "evaluate_js", "evaluate_on_call_frame", "get_console_logs"]


def named_by(kind, names, which, but):
    """What gives a page its own names: `which` is all of `names`, plain or one of them. A function takes not the name `but`."""
    given = {"all": names, "plain": names}.get(which, [which])
    given = [name for name in given if kind != "function" or name != but]
    if kind in SCRIPTS:
        scripts = [SCRIPTS[kind] % name for name in given] + [MAKERS] * (kind == "let" and which != "plain")
        return DECLARED["plain" if which == "plain" else "all"] % " ".join(scripts)
    # Names nothing has, as long as the ones they stand for.
    return "".join(KINDS[kind] % ("z" * len(name) if which == "plain" else name) for name in given)


def serve(names, other=None, named_by=named_by):
    """The site: `/page?kind=<kind>&names=all|plain|<name>&but=<name>`, and `/frame`
    with the same; `names` by kind. The frames of another port are of `other`."""
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            url = urlparse(self.path)
            asked = {key: value[0] for key, value in parse_qs(url.query).items()}
            body = "<!doctype html><title>other</title>other"
            if "kind" in asked:
                named = named_by(asked["kind"], names[asked["kind"]], asked["names"], asked.get("but"))
                site, port = "http://localhost:%d" % self.server.server_port, other and "http://127.0.0.1:%d" % other.server_port
                body = (FRAME if url.path == "/frame" else PAGE) % {"named": named, "query": url.query, "site": site, "port": port}
            body = body.encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    httpd.daemon_threads = True
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    return httpd


def plain(value):
    """A value as WebDriver BiDi gives it, as Python has it."""
    return [plain(one) for one in value["value"]] if value["type"] == "array" else value.get("value")


class Page:
    """What each tool answers on one page, without what must differ."""

    def __init__(self, server, base, firefox, kind, which, tool):
        self.server, self.base, self.firefox, self.which = server, base, firefox, which
        self.query = "kind=%s&names=%s&but=%s" % (kind, which, NEEDS.get(tool, ""))
        self.load()
        self.context = self.raw("browsingContext.getTree", maxDepth=0)["contexts"][0]["context"] if firefox else None
        if kind in SCRIPTS and not self.value("[window, fr.contentWindow].every(w => w.declared)"):
            raise RuntimeError("the page's script did not run")

    def load(self):
        self.server.call("navigate", {"url": "%s/page?%s" % (self.base, self.query)})

    def called(self):
        """Whether a function of the page's, or of its frame's, was called."""
        return self.value("[window, fr.contentWindow].some(w => w.called)")

    def call(self, tool, **args):
        """The text of a reply, and the digest of its images: every tool answers, and without an error on the plain page."""
        reply = self.server.request("tools/call", {"name": tool, "arguments": args}, 60)
        result = reply.get("result")
        if not result or (self.which == "plain" and result.get("isError")):
            raise RuntimeError("%s on the %s page: %s" % (tool, self.which, json.dumps(reply)[:300]))
        said = [block.get("text") or hashlib.sha256(block.get("data", "").encode()).hexdigest() for block in result.get("content", [])]
        text = "\n".join(said).replace(self.query, "QUERY")
        # Refs and frames, times, and where a text is in a page as long as its names.
        return re.sub(r'\b(f\d+)?e\d+\b|\bf\d+(?=\]| >>> )|\b\d+(\.\d+)? ?ms\b|"elapsed_ms": \d+|at position \d+', "...", text)

    def raw(self, method, **params):
        """The result of a command of the browser's own protocol."""
        reply = self.server.call("send_bidi_command" if self.firefox else "send_cdp_command", {"method": method, "params": params})
        if reply.is_error:
            raise RuntimeError(reply.short(200))
        said = json.loads(reply.text[reply.text.index("{"):])
        return said if self.firefox and "contexts" in said else said["result"]

    def value(self, expression):
        """The value of `expression` in the page, whatever its names: evaluate_js reads one with the page's own JSON."""
        if self.firefox:
            return plain(self.raw("script.evaluate", expression=expression, awaitPromise=False, target={"context": self.context}))
        return self.raw("Runtime.evaluate", expression=expression, returnByValue=True).get("value")

    def read(self, tool):
        special = getattr(self, tool.replace(" ", "_"), None)
        told = special() if special else self.call(tool)
        return (told, "a function of the page was called") if self.called() else told

    def find_in_snapshot(self):
        return self.call("find_in_snapshot", text="shadow")

    def inspect_dom(self):
        return self.call("inspect_dom", query="words of the frame", before=30, after=30)

    def wait_for(self):
        return [self.call("wait_for", timeout_ms=1500, **wanted) for wanted in (
            {"text": "words of the page"}, {"text": "words of the frame"}, {"selector": "#fr >>> #b"})]

    def click_element(self):
        told = [self.call("click_element", selector=selector) for selector in
                ("#b", "#fr >>> #b", "#host >>> #in", "#fr >>> #host >>> #in")]
        return told + [self.value("window.hits")]

    def report_changes(self):
        return self.call("click_element", selector="#b", report_changes=True)

    def hover(self):
        return self.call("hover", selector="#fr >>> #b")

    def scroll(self):
        return [self.call("scroll", selector=selector) for selector in ("#far", "#fr >>> #b")]

    def fill_input(self):
        told = [self.call("fill_input", selector=within + selector, text=text) for within in ("", "#fr >>> ")
                for selector, text in (("#i", "a\tb"), ("#s", "two"), ("#e", "typed"))]
        return told + [self.value("[window, fr.contentWindow].map(w => [w.i.value, w.s.value, w.e.textContent])")]

    def fill_form(self):
        fields = [("#i", "one"), ("#s", "one"), ("#fr >>> #i", "two")]
        return self.call("fill_form", fields=[{"selector": selector, "value": value} for selector, value in fields])

    def press_key(self):
        return self.call("press_key", selector="#fr >>> #i", key="x") + self.value("fr.contentWindow.i.value")

    def drag(self):
        return self.call("drag", **{"from": "#from", "to": "#to"}) + str(self.value("window.dropped"))

    def capture_screenshot(self):
        """Each of a page just loaded: in a page it captured before, Chrome draws
        the edge of a text another way once in some hundred times."""
        told = []
        for what in {"selector": "#words"}, {"selector": "#fr >>> #words"}, {"full_page": True}:
            self.load()
            told.append((self.call("capture_screenshot", **what), self.called()))
        return told

    def get_css_styles(self):
        return self.call("get_css_styles", selector="#b", properties=["color"])

    def get_issues(self):
        # How many there are by now is the browser's, and in which order, as the frames load at once: which elements they name.
        told = re.findall("elements: ([^\n]*)", self.call("get_issues"))
        return sorted({", ".join(sorted(named.split(", "))) for named in told})

    def get_performance_metrics(self):
        counted = "Frames|Nodes" if self.firefox else "Frames"
        return re.findall('"(?:%s)": [0-9.]+' % counted, self.call("get_performance_metrics"))

    def profile_page_performance(self):
        told = self.call("profile_page_performance", insights=True, duration_ms=200)
        return re.findall(r'"dom_size": \{.*?\}', told, re.S)

    def background_tab(self):
        """A click in the tab with another one in front."""
        tabs = json.loads(self.server.call("list_tabs", {}).text)
        other = json.loads(self.server.call("open_tab", {"url": self.base + "/other"}).text)["tab_id"]
        clicked = self.server.call("click_element", {"tab_id": tabs["active_tab_id"], "selector": "#b"})
        self.server.call("close_tab", {"tab_id": other})
        self.server.call("switch_tab", {"tab_id": tabs["active_tab_id"]})
        return clicked.short(60) + (" in %d ms" % clicked.ms if clicked.ms > 2000 else "")

    def navigate_back(self):
        self.server.call("navigate", {"url": self.base + "/other"})
        reply = self.server.call("navigate", {"history": "back"})
        slow = " in %d ms" % reply.ms if reply.ms > 5000 else ""
        return reply.short(400).replace(self.query, "QUERY").partition(" ")[0] + slow

    def foreign(self, number):
        """The tools in the frame of another origin that is `number` in the page."""
        within = re.findall(r"\[frame=(f\d+)\]", self.server.call("snapshot", {}).text)[number] + " >>> "
        told = [self.call(tool, selector=within + selector, **more) for tool, selector, more in (
            ("wait_for", "#words", {"timeout_ms": 1500}), ("hover", "#b", {}), ("click_element", "#b", {}),
            ("click_element", "#host >>> #in", {}), ("fill_input", "#i", {"text": "typed"}), ("press_key", "#i", {"key": "x"}),
            ("fill_input", "#s", {"text": "two"}), ("scroll", "#e", {}), ("get_css_styles", "#b", {"properties": ["color"]}))]
        return told + [self.call("find_in_snapshot", regex="frame|two|typed")]

    def frame_of_another_site(self):
        return self.foreign(0)

    def frame_of_another_port(self):
        return self.foreign(1)

    def search_scripts(self):
        """The inline script of a page the browser restored, whose debugger may hold it no more."""
        self.navigate_back()
        return re.findall('"linePreview": [^\n]*', self.call("search_scripts", query="an inline script"))

    def evaluate_js(self, tool="evaluate_js"):
        """Every kind of value, or why the browser does not hand it over."""
        told = {kind: self.server.call(tool, {"expression": "kept[%s]" % json.dumps(kind)}).text for kind in {**JSON_FORM, **OTHER}}
        if self.which == "plain" and '"Map(1)"' not in told["map"]:
            raise RuntimeError("no value is read: " + told["map"][:300])
        return list(told.items())

    def evaluate_on_call_frame(self):
        """The same, in a frame of the page, paused at what it throws."""
        self.call("pause_on_exceptions", state="uncaught")
        self.value("void kept.fail()")
        for _ in range(40):
            if not self.server.call("call_stack", {}).is_error:
                break
            time.sleep(0.05)
        else:
            raise RuntimeError("the page did not pause")
        told = self.evaluate_js("evaluate_on_call_frame")
        self.server.call("resume", {})
        self.call("pause_on_exceptions", state="none")
        return told

    def get_console_logs(self):
        """An uncaught error with its causes, which only Chrome lists."""
        self.server.call("get_console_logs", {"clear": True})
        self.value("void kept.fail()")
        for _ in range(40):
            told = self.call("get_console_logs", level_filter="error")
            if ": outer" in told:
                break
            time.sleep(0.05)
        if self.which == "plain" and (": outer" not in told or told.count("Caused by: ") != (0 if self.firefox else 2)):
            raise RuntimeError("the error, or its causes, are not as thought: " + told[:300])
        return told


def difference(wanted, got):
    """Where two replies part, a little of each."""
    wanted, got = str(wanted), str(got)
    at = next((i for i, (a, b) in enumerate(zip(wanted, got)) if a != b), min(len(wanted), len(got)))
    start = max(0, at - 40)
    return "%r, not %r" % (got[start:at + 90], wanted[start:at + 60])


def run(groups, tools, page=Page, named_by=named_by):
    """Tries each of `tools` on a page with names of its own, for each kind of `groups`: some kinds, and
    the snippet that lists the names they take. Gives the browser, the names by kind, the cells and the failures."""
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", help="a kind of name, or kind:tool")
    parser.add_argument("--names", action="store_true", help="try each name alone where a tool fails")
    parser.add_argument("--visible", action="store_true")
    args = parser.parse_args()

    command = [args.bin, "--browser", args.browser, "--tool-groups", "all"] + ([] if args.visible else ["--headless"])
    names = dict(FEW)
    other = serve(names, named_by=named_by)
    httpd = serve(names, other, named_by)
    base = "http://127.0.0.1:%d" % httpd.server_port
    server = Server(command, timeout=120)
    failures = count = 0
    kind_wanted, _, tool_wanted = (args.only or "").partition(":")
    try:
        server.call("navigate", {"url": base + "/other"})
        for kinds, listed in groups:
            found = json.loads(server.call("evaluate_js", {"expression": listed}).text)["value"]
            names.update((kind, FEW.get(kind, found)) for kind in kinds)

        def read(kind, which, tool):
            return page(server, base, args.browser == "firefox", kind, which, tool).read(tool)

        for kind in [kind for kinds, _ in groups for kind in kinds]:
            for tool in tools:
                if (kind_wanted and kind != kind_wanted) or (tool_wanted and tool != tool_wanted):
                    continue
                count += 1
                try:
                    wanted, got = read(kind, "plain", tool), read(kind, "all", tool)
                    problem = "" if got == wanted else difference(wanted, got)
                    if problem and args.names:
                        guilty = [name for name in names[kind] if read(kind, name, tool) != wanted]
                        problem = "%s: %s" % (", ".join(guilty), problem)
                except Exception as error:  # a cell that cannot run is a failure
                    problem = "%s: %s" % (type(error).__name__, str(error)[:200])
                failures += bool(problem)
                print("%s %-7s %-25s %s" % ("FAIL" if problem else "PASS", kind, tool, problem[:600]), flush=True)
    finally:
        server.close()
        httpd.shutdown()
        other.shutdown()
    return args.browser, names, count, failures


def main():
    browser, names, count, failures = run([(KINDS, PROPERTIES), (SCRIPTS, GLOBALS)], TOOLS)
    print("Document names matrix (%s): %d properties, %d globals, %d cells, %d failure(s)" % (
        browser, len(names["img"]), len(names["let"]), count, failures))
    return 1 if failures or not count else 0


if __name__ == "__main__":
    sys.exit(main())
