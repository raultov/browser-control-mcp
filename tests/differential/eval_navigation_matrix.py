"""Each way the code of evaluate_js navigates the page while it awaits, on
one browser.

README, `evaluate_js`: code that navigates the page while it awaits fails
saying so as the new document commits, and runs once. The issues of this
family were found one way at a time: a reload and `location.href` (1.1.1),
a form's `submit()`, after which Firefox left the command unanswered, and
Firefox's retry of a command a navigation interrupted, which ran the code
again in the next document, up to 10 times (#276). Here each way must fail
saying the page navigated, within a few seconds, and the code must have run
once: it counts its runs in `sessionStorage` (kept across the tab's
documents of one origin), and the tab must stay where it is sent next. A
frame's navigation or a `pushState` meanwhile is not one: the code gives
its value.

Usage (from the repository root):
    python3 -I tests/differential/eval_navigation_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only way]
Exits 1 when a cell fails.
"""

import argparse
import json
import os
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "tests", "compare"))

from mcp_client import Server  # noqa: E402
from siteserver import Site  # noqa: E402

# The page each cell starts on: two forms and a frame, the run count reset.
SETUP = ("(() => { sessionStorage.runs = '0';"
         " document.body.insertAdjacentHTML('beforeend', \"<form id=g action=/second.html></form>"
         "<form id=p method=post action=/post><input name=a value=1></form><iframe id=f src=/second.html></iframe>\");"
         " return true; })()")
COUNT = "sessionStorage.runs = String(+sessionStorage.runs + 1); "
NEVER = "; await new Promise(() => {})"

# Each way: the code, its arguments, and whether it navigates the page.
WAYS = {
    "form-get": ("setTimeout(() => document.getElementById('g').submit(), 300)" + NEVER, {}, True),
    "form-post": ("setTimeout(() => document.getElementById('p').submit(), 300)" + NEVER, {}, True),
    "form-get-timeout-ms": ("setTimeout(() => document.getElementById('g').submit(), 300)" + NEVER,
                            {"timeout_ms": 15000}, True),
    "location-href": ("setTimeout(() => { location.href = '/second.html' }, 300)" + NEVER, {}, True),
    "reload": ("setTimeout(() => location.reload(), 300)" + NEVER, {}, True),
    "frame-navigates": ("setTimeout(() => { document.getElementById('f').src = '/basic.html' }, 300);"
                        " await new Promise(r => setTimeout(() => r('ok'), 1500))", {}, False),
    "push-state": ("setTimeout(() => history.pushState({}, '', '#pushed'), 300);"
                   " await new Promise(r => setTimeout(() => r('ok'), 1000))", {}, False),
}


def value(server, expression):
    reply = server.call("evaluate_js", {"expression": expression})
    if reply.is_error:
        raise RuntimeError("evaluate_js: " + reply.short(160))
    return json.loads(reply.text[reply.text.index("{"):]).get("value")


def check(server, site, code, extra, navigates):
    """Runs `code` on the start page; whether it held, and what was seen."""
    server.call("navigate", {"url": site.url("/basic.html")})
    value(server, SETUP)
    started = time.time()
    reply = server.call("evaluate_js", dict(expression=COUNT + code, **extra))
    took = time.time() - started
    if navigates:
        said = reply.is_error and "the page navigated" in reply.text and took < 5
    else:
        said = not reply.is_error and json.loads(reply.text[reply.text.index("{"):]).get("value") == "ok"
    # A run again in a later document would count, or take the tab away.
    server.call("navigate", {"url": site.url("/basic.html")})
    time.sleep(1.5)
    runs, path = value(server, "sessionStorage.runs"), value(server, "location.pathname")
    ok = said and runs == "1" and path == "/basic.html"
    return ok, "after %.1f s: %s; runs %s; then at %s" % (took, reply.short(90).replace("\n", " "), runs, path)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", help="a way")
    parser.add_argument("--visible", action="store_true")
    args = parser.parse_args()

    command = [args.bin, "--browser", args.browser] + ([] if args.visible else ["--headless"])
    site = Site()
    server = Server(command, timeout=120)
    failures = count = 0
    try:
        for way, (code, extra, navigates) in WAYS.items():
            if args.only and args.only != way:
                continue
            count += 1
            try:
                ok, detail = check(server, site, code, extra, navigates)
            except Exception as error:  # a cell that cannot run is a failure
                ok, detail = False, str(error)[:220]
            failures += not ok
            print("%s %-20s %s" % ("PASS" if ok else "FAIL", way, "" if ok else detail), flush=True)
    finally:
        server.close()
        site.stop()
    print("Evaluation navigation matrix (%s): %d cells, %d failure(s)" % (args.browser, count, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
