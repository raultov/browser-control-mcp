"""A form with a field named like a property of the form, on one browser.

A form's field takes the place of the form's own property of that name: in
`<form><input name="children">`, `form.children` is the input. A script that
reads such a property of a form reads the field. audit_page counted no
sibling with a field named `children`, so its selector named another field
than its ref (#410), and snapshot marked a form `[disabled]` or
`[required]`, or left it out as inert, for a field named so. Here one page,
with a form that fails several checks, is read with a field of each name:
snapshot, audit_page, click_element (its replies name elements), scroll and
get_css_styles must answer as with a field named `plain`, and each selector
audit_page gives must name the element of the ref beside it.

Usage (from the repository root):
    python3 -I tests/differential/form_names_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only name]
Exits 1 when a cell fails.
"""

import argparse
import json
import os
import re
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "tests", "compare"))

from mcp_client import Server  # noqa: E402

# The name every other one is compared with, then names fields have and
# properties the scripts read.
PLAIN = "plain"
NAMES = ["id", "children", "type", "title", "name", "value", "disabled", "required", "checked", "selected", "inert",
         "open", "hidden", "label", "labels", "role", "text", "size", "max", "min", "multiple", "lang", "dir", "style",
         "draggable", "className", "method", "action", "target", "elements", "length", "parentNode", "nextSibling",
         "tabIndex", "onclick", "innerText", "textContent"]

# The form has an id, holds an unnamed field and an unnamed button, and is
# clickable; a layer over its last button covers it.
PAGE = ("<!doctype html><html lang=en><head><title>t</title><link rel=icon href=data:,></head><body><h1>T</h1>"
        "<div><form aria-label=First><p>words</p></form>"
        "<form id=f aria-label=Second><p>words</p><input id=first aria-label=First><input class=unnamed>"
        "<input name=%s aria-label=Named><button type=button></button>"
        "<button id=go type=button onclick='window.hits = (window.hits || 0) + 1'>Go</button>"
        "<div style='position:relative;width:200px'><button type=button id=under>Under</button>"
        "<form id=over class=top style='position:absolute;inset:0;background:#fff'><input type=hidden name=%s></form>"
        "</div></form></div></body></html>")


def serve():
    """The page with a field of each name at /<name>."""
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            name = self.path.strip("/")
            page = (PAGE % (name, name)).encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.send_header("Content-Length", str(len(page)))
            self.end_headers()
            self.wfile.write(page)

    httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    return httpd


def evaluate(server, expression):
    return json.loads(server.call("evaluate_js", {"expression": expression}).text)["value"]


# The snippets `audit_page` and the page give of an element: its opening tag.
OPENING = "(() => { const el = document.querySelector(%s); return el && el.outerHTML.slice(0, el.outerHTML.indexOf('>') + 1); })()"


def read(server, base, name):
    """What each tool answers on the page of `name`, without what must
    differ (the refs, the port, the field's own name), and the selectors
    of audit_page that name another element."""
    server.call("navigate", {"url": "%s/%s" % (base, name)})

    def plain(text):
        return re.sub(r"\be\d+\b", "e", text.replace("/" + name, "/NAME").replace("name=\"%s\"" % name, "name=NAME"))

    got = {"snapshot": plain(server.call("snapshot", {}).text)}
    text = server.call("audit_page", {}).text
    audit = json.JSONDecoder().raw_decode(text[text.index("{"):])[0]
    failed = [(check["id"], element) for check in audit["failed"] for element in check["elements"] if "selector" in element]
    got["audit_page"] = plain(json.dumps(audit))
    wrong = []
    for check, element in failed:
        shown = evaluate(server, OPENING % json.dumps(element["selector"]))
        if shown != element["snippet"]:
            wrong.append("%s: %s names %s, not %s" % (check, element["selector"], shown, element["snippet"]))
    for tool, args in (("click_element", {"selector": "#go"}), ("click_element", {"selector": "#under"}),
                       ("scroll", {"selector": "#f"}),
                       ("get_css_styles", {"selector": "#f", "properties": ["display"], "include_user_agent": True})):
        got["%s %s" % (tool, args["selector"])] = plain(server.call(tool, args).text)
    got["clicks"] = evaluate(server, "window.hits")
    return got, wrong


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", help="a name")
    parser.add_argument("--visible", action="store_true")
    args = parser.parse_args()

    command = [args.bin, "--browser", args.browser, "--tool-groups", "perf"] + ([] if args.visible else ["--headless"])
    httpd = serve()
    base = "http://127.0.0.1:%d" % httpd.server_port
    server = Server(command, timeout=120)
    failures = count = 0
    try:
        wanted, _ = read(server, base, PLAIN)
        for name in [PLAIN] + NAMES:
            if args.only and args.only != name:
                continue
            count += 1
            try:
                got, wrong = read(server, base, name)
                problems = wrong + ["%s: %s" % (key, difference(wanted[key], got[key]))
                                    for key in wanted if got[key] != wanted[key]]
            except Exception as error:  # a cell that cannot run is a failure
                problems = [str(error)[:220]]
            failures += bool(problems)
            print("%s %-14s %s" % ("FAIL" if problems else "PASS", name, "; ".join(problems)[:600]), flush=True)
    finally:
        server.close()
        httpd.shutdown()
    print("Form names matrix (%s): %d cells, %d failure(s)" % (args.browser, count, failures))
    return 1 if failures else 0


def difference(wanted, got):
    """Where two replies part, a little of each."""
    wanted, got = str(wanted), str(got)
    at = next((i for i, (a, b) in enumerate(zip(wanted, got)) if a != b), min(len(wanted), len(got)))
    start = max(0, at - 40)
    return "%r, not %r" % (got[start:at + 80], wanted[start:at + 80])


if __name__ == "__main__":
    sys.exit(main())
