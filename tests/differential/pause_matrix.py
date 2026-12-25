"""How a debugger pause ends when nobody resumes it, on one browser.

A breakpoint holds the page's own code: whatever ends the pause must let the
page go on, and leave no trace of it.

`leave/...`: a page of a browser the server did not start is paused when the
server leaves it (close_instance and stop_browser, looked at while the server
goes on, its exit, and a kill): its code must run again (#389: Chrome kept the
connection of an instance that was gone, and the page frozen).

Usage (from the repository root):
    python3 -I tests/differential/pause_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only cell] [--visible]
Exits 1 when a cell fails.
"""

import argparse
import os
import sys
import time
from http.server import BaseHTTPRequestHandler

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)

from isolation_matrix import (  # noqa: E402
    ROOT, Check, Running, Theirs, close_instance, expect, kill, serve, stop_browser, until)

# Line 3 (0-based) is tick()'s.
TICKING = """<!doctype html><title>ticking</title><link rel=icon href=data:,>
<script>
function tick() {
  fetch('/tick');
}
setInterval(tick, 100);
</script>
"""
PAGES = {"/ticking": TICKING}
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
        self.send_header("Content-Type", "text/html")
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


CELLS = {
    "leave/close-instance": leaving(close_instance),
    "leave/stop-browser": leaving(stop_browser),
    "leave/exit": leaving(Running.close),
    "leave/kill": leaving(kill),
}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", help="a cell, or the start of some")
    parser.add_argument("--visible", action="store_true")
    options = parser.parse_args()

    port, failures, cells = serve(Site), 0, 0
    for name, run in CELLS.items():
        if options.only and not name.startswith(options.only):
            continue
        cells += 1
        detail = ""
        try:
            run(options, port)
        except (Check, ValueError, KeyError, StopIteration, OSError) as wrong:
            detail = str(wrong) or repr(wrong)
            failures += 1
        print("%s %-24s %s" % ("FAIL" if detail else "PASS", name, detail), flush=True)
    print("Pause matrix (%s): %d cells, %d failure(s)" % (options.browser, cells, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
