"""Every console method, with and without arguments, on one browser.

get_console_logs lists a console call as `[level] text`. Each browser
reports the calls in its own protocol (CDP's `Runtime.consoleAPICalled`,
WebDriver BiDi's `log.entryAdded` and, for workers on Firefox, its
debugger's console messages), and the issues about them were found one
method at a time: `console.log` read as info (#75), `console.count` and
the timers without their count or time (#80), then `console.trace()` and
`console.assert(false)` without arguments listed with no text on Firefox
(#259). Here each call runs alone in a fresh page, and must be listed with
the text Chrome's console gives it (a call without arguments that prints
nothing, `console.log()`, is no message: Chrome reports none), the same on
both browsers. The level is each browser's name for the call (Chrome's
`startgroup` is Firefox's `group`) and is not compared. A cell a browser
does not report is skipped, saying why (each in the README).

Usage (from the repository root):
    python3 -I tests/differential/console_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only cell]
Exits 1 when a cell fails.
"""

import argparse
import json
import os
import re
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "tests", "compare"))

from mcp_client import Server  # noqa: E402
from siteserver import Site  # noqa: E402

# A timer's text: its label and time (Chrome `t: 0.01 ms`, Firefox `t: 0ms`).
TIME = r"t: [\d.]+ ?ms"

# Each cell: the calls, and the texts they must list, in order (a regular
# expression each, matched whole).
CELLS = {
    "log": ("console.log('x', 1)", ["x 1"]),
    # Nested over 128 levels of JSON on Firefox, whose event was lost.
    "log-deep": ("let a = [1]; for (let i = 1; i < 150; i++) a = [a]; console.log('x', a)", [r"x \[Array\(1\)\]"]),
    "log-bare": ("console.log()", []),
    "info-bare": ("console.info()", []),
    "warn-bare": ("console.warn()", []),
    "error-bare": ("console.error()", []),
    "debug-bare": ("console.debug()", []),
    "dir-bare": ("console.dir()", []),
    "dirxml-bare": ("console.dirxml()", []),
    "table-bare": ("console.table()", []),
    "trace": ("console.trace('T')", ["T"]),
    "trace-bare": ("console.trace()", ["console.trace"]),
    "assert": ("console.assert(false, 'A')", ["A"]),
    "assert-bare": ("console.assert(false)", ["console.assert"]),
    "assert-true": ("console.assert(true)", []),
    "group": ("console.group('G')", ["G"]),
    "group-bare": ("console.group()", ["console.group"]),
    "group-collapsed": ("console.groupCollapsed('G')", ["G"]),
    "group-collapsed-bare": ("console.groupCollapsed()", ["console.groupCollapsed"]),
    "group-end": ("console.group('G'); console.groupEnd()", ["G", "console.groupEnd"]),
    "count": ("console.count('c'); console.count('c')", ["c: 1", "c: 2"]),
    "count-bare": ("console.count()", ["default: 1"]),
    "count-reset": ("console.count(); console.countReset(); console.count()",
                    ["default: 1", "default: 0", "default: 1"]),
    "time-log": ("console.time('t'); console.timeLog('t')", [TIME]),
    "time-end": ("console.time('t'); console.timeEnd('t')", [TIME + "( - timer ended)?"]),
    "clear": ("console.clear()", ["console.clear"]),
    # A first argument that is a string is a format, substituted as
    # Chrome's console does (#344: Chrome listed it as written, the values
    # after it).
    "format": ("console.log('%s is %d years', 'Bob', 42)", ["Bob is 42 years"]),
    "format-integer": ("console.log('pct %% done %i', 7.9)", ["pct % done 7"]),
    "format-float": ("console.log('%f', 1.5)", [r"1\.5"]),
    "format-style": ("console.log('%cstyled', 'color:red')", ["styled"]),
    "format-percent": ("console.log('100%%')", ["100%"]),
    "format-again": ("console.log('%s', '%d', 5)", ["5"]),
    "format-unknown": ("console.log('%x %s', 'a')", ["%x a"]),
    "format-object": ("console.log('obj %o end', {a: 1})", [r"obj \{a: 1\} end"]),
    # An object logged with a value BiDi does not serialize keeps its
    # preview (#347: Firefox listed `Object(1) Map(0)`).
    "with-map": ("console.log({k: 'alpha7'}, new Map())", [r"\{k: 'alpha7'\} Map\(0\)"]),
    "with-error": ("console.log({k: 'alpha7'}, new Error('e'))", [r"\{k: 'alpha7'\} Error: e(\n.*)*"]),
}

# The cells a browser does not report, and why: skipped, not failed.
GAPS = {
    ("firefox", "group-end"): "Firefox reports no page's console.groupEnd() to WebDriver BiDi",
    ("firefox", "clear"): "Firefox reports no console.clear() to WebDriver BiDi",
    ("chrome", "count-reset"): "Chrome reports no message for console.countReset()",
    ("firefox", "format-object"): "Firefox substitutes %o itself, setting the object apart: obj  {a: 1}  end",
    ("firefox", "format-float"): "Firefox substitutes %f itself, with six decimals: 1.500000",
}


def listed(server):
    """The texts of the console calls the tab lists, oldest first, cleared."""
    reply = server.call("get_console_logs", {"include_details": True, "clear": True, "limit": 200})
    if reply.is_error:
        raise RuntimeError("get_console_logs: " + reply.short(160))
    messages = json.loads(reply.text[reply.text.index("{"):])["messages"]
    return [m["text"] for m in messages if m.get("source") == "console-api"]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", help="a cell")
    parser.add_argument("--visible", action="store_true")
    args = parser.parse_args()

    command = [args.bin, "--browser", args.browser] + ([] if args.visible else ["--headless"])
    site = Site()
    server = Server(command, timeout=120)
    failures = count = 0
    try:
        for name, (calls, wanted) in CELLS.items():
            if args.only and args.only != name:
                continue
            count += 1
            gap = GAPS.get((args.browser, name))
            if gap:
                print("SKIP %-22s %s" % (name, gap), flush=True)
                continue
            try:
                server.call("navigate", {"url": site.url("/basic.html")})
                listed(server)
                done = server.call("evaluate_js", {"expression": calls + "; 'done'"})
                if done.is_error:
                    raise RuntimeError("evaluate_js: " + done.short(160))
                # One more message, after the calls: every feed delivered theirs.
                server.call("evaluate_js", {"expression": "console.log('console-matrix-end')"})
                texts = []
                for _ in range(20):
                    texts += listed(server)
                    if "console-matrix-end" in texts:
                        break
                got = texts[:texts.index("console-matrix-end")] if "console-matrix-end" in texts else texts
                ok = len(got) == len(wanted) and all(re.fullmatch(w, t) for w, t in zip(wanted, got))
                detail = "listed %s, wanted %s" % (json.dumps(got)[:200], json.dumps(wanted)[:200])
            except Exception as error:  # a cell that cannot run is a failure
                ok, detail = False, str(error)[:220]
            failures += not ok
            print("%s %-22s %s" % ("PASS" if ok else "FAIL", name, "" if ok else detail), flush=True)
    finally:
        server.close()
        site.stop()
    print("Console matrix (%s): %d cells, %d failure(s)" % (args.browser, count, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
