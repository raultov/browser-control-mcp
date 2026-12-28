"""Where a breakpoint binds: each way a script can be on the line asked
for, on one browser.

README, `set_breakpoint`: by `url` and 0-based line, it pauses where the
line's code starts, and a line without code fails. Each browser reads a
missing column its own way, and the issues about it came one place at a
time: a script that loads later (#320, #371), a line without code (#372),
and the line an inline script starts on after its `<script>` tag, where
Chrome binds nothing before the script's column (#381). Here each such
line must take the breakpoint, on that line, and pause in its code, also
after a reload; and a line without code must fail and leave nothing set.

The script is found as the README's "Debugging JavaScript" says: the match
of `search_scripts` must name its URL and its line, and those two are what
sets the breakpoint (#421: Chrome's match had no URL), a script named by a
`sourceURL` included. Chrome lists a script without one, with `url: null`,
which its id sets (`eval-without-url`); on Firefox it is left out.

`before-load` sets it before the page loads: on Chrome it then pauses in
the script that loads; Firefox, whose debugger takes none without a column
before that, must say so. `by-id`, `by-hash` and `eval-without-url` are
Chrome's.

Usage (from the repository root):
    python3 -I tests/differential/breakpoint_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only way]
Exits 1 when a cell fails.
"""

import argparse
import json
import os
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "tests", "compare"))

from mcp_client import Server  # noqa: E402

HEAD = "<!doctype html><title>p</title>\n"
RUN = "function run() { return 'here'; }"
OTHER = "function other() { return 1; }"
# A script an `eval` runs, `%s` its last line: `function run()` is in it alone.
EVAL = "<script>\n(0, eval)(['// first line', 'function ru' + 'n() { return 1; }', '%s'].join('\\n'))\n</script>"

# Each way: the page's HTML, the 0-based line asked for, and the function
# that must pause there (None: the line has no code, and the call fails).
WAYS = {
    "own-line": (HEAD + "<script>\n" + RUN + "\n</script>", 2, "run"),
    "tag-line": (HEAD + "<script>" + RUN + "</script>", 1, "run"),
    "module-tag-line": (HEAD + "<script type=module>" + RUN + " window.run = run;</script>", 1, "run"),
    "after-an-element": (HEAD + "<p>text</p><script>" + RUN + "</script>", 1, "run"),
    "two-on-the-line": (HEAD + "<script>" + RUN + "</script><script>" + OTHER + "</script>", 1, "run"),
    "after-a-script-without-code-there":
        (HEAD + "<script>\n" + OTHER + "</script><script>\n</script>\n<script>" + RUN + "</script>", 4, "run"),
    "no-code-on-the-tag-line": (HEAD + "<script>\n" + RUN + "\n</script>", 1, None),
    "comment-line": (HEAD + "<script>\n// a comment\n" + RUN + "\n</script>", 2, None),
    "past-the-end": (HEAD + "<script>" + RUN + "</script>", 9, None),
    "external": ("/app.js", 1, "run"),
    "external-first-line": ("/app.js", 0, "other"),
    "external-empty-line": ("/app.js", 2, None),
    "same-origin-frame": ("frame", 1, "run"),
    "foreign-frame": ("foreign", 1, "run"),
    "eval-named": (HEAD + EVAL % "//# sourceURL=named.js", 1, "run"),
    "eval-named-with-a-scheme": (HEAD + EVAL % "//# sourceURL=webpack://app/named.js", 1, "run"),
    "eval-without-url": (HEAD + EVAL % "", 1, "run"),
    "by-id": (HEAD + "<script>" + RUN + "</script>", 1, "run"),
    "by-hash": (HEAD + "<script>" + RUN + "</script>", 1, "run"),
    "before-load": (HEAD + "<script>" + RUN + "</script>", 1, "run"),
    "before-load-second-script":
        (HEAD + "<script>" + OTHER + "</script>\n<p>x</p><script>" + RUN + "</script>", 2, "run"),
}
CHROME_ONLY = ("eval-without-url", "by-id", "by-hash")
# An id is of one document.
BY_ID = ("eval-without-url", "by-id")
APP = OTHER + "\n" + RUN + "\n\n// the end\n"


class Pages(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        port = self.server.server_address[1]
        way = self.path.strip("/").split("?")[0]
        kind, body = "text/html", ""
        if way == "app.js":
            kind, body = "text/javascript", APP
        elif way == "inner":
            body = HEAD + "<script>" + RUN + "</script><script>onmessage = () => setTimeout(run, 0);</script>"
        elif way in WAYS:
            body = WAYS[way][0]
            body = {
                "/app.js": HEAD + "<script src=/app.js></script>",
                "frame": HEAD + "<iframe src=/inner></iframe>",
                "foreign": HEAD + "<iframe src=http://localhost:%d/inner></iframe>" % port,
            }.get(body, body)
        body = body.encode()
        self.send_response(200)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def body_of(reply):
    """The JSON of a reply, after its first line."""
    text = reply.text
    start = min(i for i in (text.find("{"), text.find("[")) if i >= 0)
    return json.JSONDecoder().raw_decode(text[start:])[0]


def script_of(way, base, browser):
    """The URL of the script the way's breakpoint is in."""
    page = WAYS[way][0]
    if way == "eval-without-url":
        return None
    if way == "eval-named-with-a-scheme":
        return "webpack://app/named.js"
    if way == "eval-named":  # Firefox gives it from the page
        return "named.js" if browser == "chrome" else base + "/named.js"
    if page == "/app.js":
        return base + "/app.js"
    if page == "frame":
        return base + "/inner"
    if page == "foreign":
        return base.replace("127.0.0.1", "localhost") + "/inner"
    return base + "/" + way


def paused_in(server, way, function):
    """Runs `function` from a timer: the function and the line of the pause
    it met, or None."""
    call = "setTimeout(() => %s(), 0); 1" % function
    if WAYS[way][0] in ("frame", "foreign"):
        # A frame of another origin is reached by a message: its page runs
        # the function when it gets one.
        server.call("evaluate_js", {"expression": "frames[0].postMessage('run', '*'); 1"})
    else:
        server.call("evaluate_js", {"expression": call})
    deadline = time.time() + 3
    while time.time() < deadline:
        stack = server.call("call_stack")
        if not stack.is_error and body_of(stack).get("frames"):
            top = body_of(stack)["frames"][0]
            server.call("resume")
            return top["function_name"], top["line_number"]
        time.sleep(0.1)
    return None


def named(found, way):
    """The arguments that name the script of a match, as the way asks."""
    if way in BY_ID:
        return {"script_id": found["scriptId"]}
    return {"script_hash": found["scriptHash"]} if way == "by-hash" else {"url": found["url"]}


def checked(server, browser, base, way):
    """Whether the way's cell holds, and why not."""
    _, line, function = WAYS[way]
    page, url = base + "/" + way, script_of(way, base, browser)
    early = way.startswith("before-load")
    server.call("navigate", {"url": "about:blank" if early else page})
    server.call("wait_for", {"selector": "html"})
    script = {"url": url}
    if function and not early:
        found = body_of(server.call("search_scripts", {"query": "function %s()" % function}))
        if len(found) != 1 or (found[0].get("url", "no url"), found[0]["lineNumber"]) != (url, line):
            return False, "search_scripts found %s, wanted %s at line %d" % (found, url, line)
        script = named(found[0], way)
    reply = server.call("set_breakpoint", {**script, "line_number": line})
    if early and browser == "firefox":
        ok = reply.is_error and "column_number" in reply.text
        return ok, reply.short(160)
    if function is None:
        left = server.call("remove_breakpoint", {"breakpoint_id": "none"}).text
        ok = reply.is_error and left.strip().endswith("Breakpoints: none")
        return ok, "%s; then %s" % (reply.short(120), left.strip())
    if reply.is_error:
        return False, reply.short(160)
    placed = body_of(reply)
    try:
        if early:
            server.call("navigate", {"url": page})
        elif placed["line_number"] != line or not placed["resolved"]:
            return False, "set at %s" % placed
        for when in ("", " after a reload"):
            met = paused_in(server, way, function)
            if met != (function, line):
                return False, "paused at %s%s, wanted %s at line %d" % (met, when, function, line)
            if way not in BY_ID:
                server.call("reload")
    finally:
        server.call("remove_breakpoint", {"breakpoint_id": placed["breakpoint_id"]})
    met = paused_in(server, way, function)
    return met is None, "removed, and still paused at %s" % (met,)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", help="a way")
    parser.add_argument("--visible", action="store_true")
    args = parser.parse_args()

    httpd = ThreadingHTTPServer(("127.0.0.1", 0), Pages)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    base = "http://127.0.0.1:%d" % httpd.server_address[1]
    command = [args.bin, "--browser", args.browser, "--tool-groups", "debug"]
    server = Server(command + ([] if args.visible else ["--headless"]), timeout=120)
    failures = count = 0
    try:
        for way in WAYS:
            if args.only and args.only != way:
                continue
            if way in CHROME_ONLY and args.browser != "chrome":
                continue
            count += 1
            try:
                ok, detail = checked(server, args.browser, base, way)
            except Exception as error:  # a cell that cannot run is a failure
                ok, detail = False, "%s: %s" % (type(error).__name__, str(error)[:200])
            failures += not ok
            print("%s %-34s %s" % ("PASS" if ok else "FAIL", way, "" if ok else detail), flush=True)
    finally:
        server.close()
        httpd.shutdown()
    print("Breakpoint matrix (%s): %d cells, %d failure(s)" % (args.browser, count, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
