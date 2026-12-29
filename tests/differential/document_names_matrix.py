"""A page with elements named like the properties of `document`, on one browser.

An `<img>`, a `<form>`, an `<iframe>`, an `<embed>` or an `<object>` takes, by
its `name`, the place of the property of `document` of that name: with
`<img name=body>`, `document.body` is the image. A script that reads such a
property reads the element: snapshot answered an empty outline, the tools
given a selector failed with a TypeError, and a move back took 30 s (#426; a
form's fields do the same to their form, #410, form_names_matrix.py). Here one
page has an element for every property `document` has, in the page and in a
frame of it, and each tool that reads the page must answer as on the same page
with other names.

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
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlparse

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "tests", "compare"))

from mcp_client import Server  # noqa: E402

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
FEW = {"iframe": ["activeElement", "body", "createRange", "defaultView", "documentElement", "elementFromPoint", "hasFocus",
                  "host", "nodeType", "querySelector", "querySelectorAll", "readyState", "title", "visibilityState"]}

# What the page and its frame hold besides the named elements.
CONTENT = """<h1>the %(place)s</h1><p id=words>words of the %(place)s</p>
<button id=b onclick="top.hits = (top.hits || 0) + 1">go %(place)s</button><input id=i aria-label="field %(place)s">
<select id=s aria-label="list %(place)s"><option>one<option>two</select>
<div id=e contenteditable role=textbox aria-label="editor %(place)s">x</div><label id=lost for=nothing>of no field</label>
<div id=host><template shadowrootmode=open><button id=in>shadow %(place)s</button></template></div>"""
PAGE = ("<!doctype html><html lang=en><head><title>The title</title><link rel=icon href=data:,>"
        "<style>#b { color: rgb(1, 2, 3) }</style></head><body>%(named)s" + CONTENT % {"place": "page"} + """
<div id=from draggable=true>from</div><div id=to ondragover="event.preventDefault()" ondrop="window.dropped = 1">to</div>
<iframe id=fr width=500 height=260 src="/frame?%(query)s"></iframe><div style="height: 3000px"></div><p id=far>far</p>
<script>window.said = 'an inline script';</script></body></html>""")
FRAME = "<!doctype html><html lang=en><head><title>The frame</title></head><body>%(named)s" + CONTENT % {"place": "frame"} + "</body></html>"

# What each cell compares.
TOOLS = ["snapshot", "find_in_snapshot", "inspect_dom", "wait_for", "click_element", "report_changes", "hover", "scroll",
         "fill_input", "fill_form", "press_key", "drag", "capture_screenshot", "get_css_styles", "audit_page", "get_issues",
         "get_performance_metrics", "profile_page_performance", "background tab", "navigate back", "search_scripts"]


def serve(names):
    """The site: `/page?kind=<kind>&names=all|plain|<name>`, and `/frame` with the same."""
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            url = urlparse(self.path)
            asked = {key: value[0] for key, value in parse_qs(url.query).items()}
            body = "<!doctype html><title>other</title>other"
            if "kind" in asked:
                every, which = FEW.get(asked["kind"], names), asked["names"]
                # Names nothing has, as long as the ones they stand for.
                given = {"all": every, "plain": ["z" * len(name) for name in every]}.get(which, [which])
                named = "".join(KINDS[asked["kind"]] % name for name in given)
                body = (FRAME if url.path == "/frame" else PAGE) % {"named": named, "query": url.query}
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


class Page:
    """What each tool answers on one page, without what must differ."""

    def __init__(self, server, base, firefox, query):
        self.server, self.base, self.firefox, self.query = server, base, firefox, query
        self.open()

    def open(self):
        self.server.call("navigate", {"url": "%s/page?%s" % (self.base, self.query)})

    def call(self, tool, **args):
        """The text of a reply, and the digest of its images."""
        result = self.server.request("tools/call", {"name": tool, "arguments": args}, 60).get("result", {})
        said = [block.get("text") or hashlib.sha256(block.get("data", "").encode()).hexdigest() for block in result.get("content", [])]
        text = "\n".join(said).replace(self.query, "QUERY")
        # Refs, times, and where a text is in a page as long as its names.
        return re.sub(r'\be\d+\b|\b\d+(\.\d+)? ?ms\b|"elapsed_ms": \d+|at position \d+', "...", text)

    def value(self, expression):
        return json.loads(self.server.call("evaluate_js", {"expression": expression}).text)["value"]

    def read(self, tool):
        special = getattr(self, tool.replace(" ", "_"), None)
        return special() if special else self.call(tool)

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
        return [self.call("capture_screenshot", **what) for what in
                ({"selector": "#words"}, {"selector": "#fr >>> #words"}, {"full_page": True})]

    def get_css_styles(self):
        return self.call("get_css_styles", selector="#b", properties=["color"])

    def get_issues(self):
        # How many there are by now is the browser's: which elements they name.
        return sorted(set(re.findall("elements: [^\n]*", self.call("get_issues"))))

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

    def search_scripts(self):
        """The inline script of a page the browser restored, whose debugger may hold it no more."""
        self.navigate_back()
        return re.findall('"linePreview": [^\n]*', self.call("search_scripts", query="an inline script"))


def difference(wanted, got):
    """Where two replies part, a little of each."""
    wanted, got = str(wanted), str(got)
    at = next((i for i, (a, b) in enumerate(zip(wanted, got)) if a != b), min(len(wanted), len(got)))
    start = max(0, at - 40)
    return "%r, not %r" % (got[start:at + 90], wanted[start:at + 60])


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", help="a kind of element, or kind:tool")
    parser.add_argument("--names", action="store_true", help="try each name alone where a tool fails")
    parser.add_argument("--visible", action="store_true")
    args = parser.parse_args()

    command = [args.bin, "--browser", args.browser, "--tool-groups", "all"] + ([] if args.visible else ["--headless"])
    names = []
    httpd = serve(names)
    base = "http://127.0.0.1:%d" % httpd.server_port
    server = Server(command, timeout=120)
    failures = count = 0
    kind_wanted, _, tool_wanted = (args.only or "").partition(":")
    try:
        server.call("navigate", {"url": base + "/other"})
        names.extend(json.loads(server.call("evaluate_js", {"expression": PROPERTIES}).text)["value"])

        def read(kind, which, tool):
            return Page(server, base, args.browser == "firefox", "kind=%s&names=%s" % (kind, which)).read(tool)

        for kind in KINDS:
            for tool in TOOLS:
                if (kind_wanted and kind != kind_wanted) or (tool_wanted and tool != tool_wanted):
                    continue
                count += 1
                try:
                    wanted, got = read(kind, "plain", tool), read(kind, "all", tool)
                    problem = "" if got == wanted else difference(wanted, got)
                    if problem and args.names:
                        guilty = [name for name in FEW.get(kind, names) if read(kind, name, tool) != wanted]
                        problem = "%s: %s" % (", ".join(guilty), problem)
                except Exception as error:  # a cell that cannot run is a failure
                    problem = "%s: %s" % (type(error).__name__, str(error)[:200])
                failures += bool(problem)
                print("%s %-7s %-25s %s" % ("FAIL" if problem else "PASS", kind, tool, problem[:600]), flush=True)
    finally:
        server.close()
        httpd.shutdown()
    print("Document names matrix (%s): %d names, %d cells, %d failure(s)" % (args.browser, len(names), count, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
