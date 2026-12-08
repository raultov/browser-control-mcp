"""Each way a debugger step ends, on one browser.

README, `step_out`: `paused: false` when no caller stops. A step that
leaves the outermost frame (a function a timer called) has no caller to
stop in: Firefox's debugger then stepped into the next script to run, so
`step_out` answered `paused: false` and the next `evaluate_js` paused at
its first line (#283); `step_over` and `step_into` past the end of the
frame do the same. Here such a step must answer `paused: false` and leave
nothing behind: `evaluate_js` then answers. A step with somewhere to stop
(a caller, the line after an `await`) must still stop there. Each way runs
alone and with another breakpoint set, in code that never runs: Chrome
kept such a step armed while a breakpoint was left (#289).

Usage (from the repository root):
    python3 -I tests/differential/step_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only way|way+bp]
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

# Each way: the function a timer calls, the 0-based line of steps.js to
# pause on, the step, and whether it must stop (in a caller, after an await).
WAYS = {
    "out-no-caller": ("outer", 1, "step_out", False),
    "over-past-end": ("outer", 2, "step_over", False),
    "into-past-end": ("outer", 2, "step_into", False),
    "out-to-caller": ("caller", 1, "step_out", True),
    "over-await": ("waits", 9, "step_over", True),
}

# How many steps a way that must not stop may take to leave the frame.
MAX_STEPS = 4

# The 0-based line of steps.js in `idle`, which never runs: the other
# breakpoint of a way's "+bp" cell.
IDLE_LINE = 13


def body(reply):
    return json.loads(reply.text[reply.text.index("{"):])


def paused(server):
    """Waits up to 5 s for the tab to pause."""
    for _ in range(25):
        if not server.call("call_stack", {}).is_error:
            return True
        time.sleep(0.2)
    return False


def check(server, site, function, line, step, stops, other):
    """Pauses on `line` in `function` (with a breakpoint in `idle` too when
    `other`), steps; whether it held, and what was seen."""
    server.call("navigate", {"url": site.url("/steps.html")})
    time.sleep(0.5)
    if other:
        idle = server.call("set_breakpoint", {"url": site.url("/steps.js"), "line_number": IDLE_LINE})
        if idle.is_error:
            return False, "set_breakpoint in idle: " + idle.short(120)
        try:
            return check_stepping(server, site, function, line, step, stops)
        finally:
            server.call("remove_breakpoint", {"breakpoint_id": body(idle)["breakpoint_id"]})
    return check_stepping(server, site, function, line, step, stops)


def check_stepping(server, site, function, line, step, stops):
    """The part of `check` once the page is loaded."""
    set_bp = server.call("set_breakpoint", {"url": site.url("/steps.js"), "line_number": line})
    if set_bp.is_error:
        return False, "set_breakpoint: " + set_bp.short(120)
    server.call("evaluate_js", {"expression": "setTimeout(%s, 50); 0" % function})
    if not paused(server):
        return False, "never paused on line %d" % line
    server.call("remove_breakpoint", {"breakpoint_id": body(set_bp)["breakpoint_id"]})
    seen = []
    for _ in range(1 if stops else MAX_STEPS):
        reply = server.call(step, {})
        if reply.is_error:
            return False, "; ".join(seen + ["%s: %s" % (step, reply.short(120))])
        stopped = body(reply)["paused"]
        location = body(reply).get("location") or {}
        seen.append("%s line %s" % ("paused" if stopped else "running", location.get("line_number")))
        if not stopped:
            break
    if stops:
        if not stopped:
            return False, "; ".join(seen)
        server.call("resume", {})
        time.sleep(0.5)
    # Nothing left behind: the page answers.
    reply = server.call("evaluate_js", {"expression": "[window.result, window.after, window.waited]"})
    if reply.is_error:
        server.call("resume", {})
        return False, "; ".join(seen) + "; then evaluate_js: " + reply.short(100)
    return not stopped or stops, "; ".join(seen) + "; then " + json.dumps(body(reply).get("value"))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", help="a way")
    parser.add_argument("--visible", action="store_true")
    args = parser.parse_args()

    command = [args.bin, "--browser", args.browser, "--tool-groups", "debug"]
    command += [] if args.visible else ["--headless"]
    site = Site()
    server = Server(command, timeout=120)
    failures = count = 0
    try:
        cells = [(way, other) for way in WAYS for other in (False, True)]
        for way, other in cells:
            cell = way + ("+bp" if other else "")
            if args.only and args.only not in (way, cell):
                continue
            function, line, step, stops = WAYS[way]
            count += 1
            try:
                ok, detail = check(server, site, function, line, step, stops, other)
            except Exception as error:  # a cell that cannot run is a failure
                ok, detail = False, str(error)[:220]
            failures += not ok
            print("%s %-19s %s" % ("PASS" if ok else "FAIL", cell, detail), flush=True)
    finally:
        server.close()
        site.stop()
    print("Step matrix (%s): %d cells, %d failure(s)" % (args.browser, count, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
