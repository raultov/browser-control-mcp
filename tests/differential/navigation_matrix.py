"""Every way a tab gets its document, and the status navigate reports, on
one browser.

`navigate` and `reload` answer with `status`, the document's HTTP status,
and a note for an error status (README, "Same replies on both browsers").
Each browser names the document's request its own way (Chrome a loader
id, Firefox a navigation id), and the issues about it were found one way
at a time: a page holding an `<object>` document (#247), a move in the
history (#253), a move back from the error page of a navigation that
failed (#294). Here each way of getting a document must answer the
status the server gave it, with the note from 400 up: a URL, a redirect,
a reload, a move back or forward (to another document or within the same
one, or from a failed navigation's error page), and a page holding an
`<object>`.

Usage (from the repository root):
    python3 -I tests/differential/navigation_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only way]
Exits 1 when a cell fails.
"""

import argparse
import json
import os
import socket
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "tests", "compare"))

from mcp_client import Server  # noqa: E402
from siteserver import Site  # noqa: E402

PUSH = {"evaluate_js": "history.pushState({}, '', '#pushed'); 1"}


def to(path):
    return {"navigate": path}


BACK = {"navigate": {"history": "back"}}
FORWARD = {"navigate": {"history": "forward"}}
RELOAD = {"reload": {}}
# A navigation that fails (nothing listens on the port): Chrome shows its
# error page.
FAILED = {"refused": None}

# Each way: the steps (the last one's reply is checked), and the status the
# server gave the document the tab ends on.
WAYS = {
    "url": ([to("/basic.html")], 200),
    "url-error": ([to("/status/404")], 404),
    "redirect": ([to("/chain")], 200),
    "redirect-to-error": ([to("/redirect?to=/status/500")], 500),
    "reload-error": ([to("/status/404"), RELOAD], 404),
    "back": ([to("/basic.html"), to("/second.html"), BACK], 200),
    "back-to-error": ([to("/status/404"), to("/second.html"), BACK], 404),
    "back-after-a-failed-navigation": ([to("/basic.html"), FAILED, BACK], 200),
    "forward-to-error": ([to("/basic.html"), to("/status/404"), BACK, FORWARD], 404),
    "back-same-document": ([to("/status/404"), PUSH, BACK], 404),
    "forward-same-document": ([to("/status/404"), PUSH, BACK, FORWARD], 404),
    "object-page": ([to("/object.html")], 200),
    "back-to-object-page": ([to("/object.html"), to("/second.html"), BACK], 200),
}


def body_of(reply):
    text = reply.text
    return json.loads(text[text.find("{"):text.rfind("}") + 1])


def refused_url():
    """A URL of 127.0.0.1 on a port nothing listens on."""
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return "http://127.0.0.1:%d/" % sock.getsockname()[1]


def run(server, site, steps):
    """Runs `steps` in a new tab; the last reply's body."""
    server.call("open_tab", {"url": "about:blank"})
    reply = None
    for step in steps:
        (tool, arg), = step.items()
        if tool == "refused":
            failed = server.call("navigate", {"url": refused_url()}, timeout=60)
            if not failed.is_error:
                raise RuntimeError("navigate to a refused port: " + failed.short(160))
            continue
        if tool == "navigate" and isinstance(arg, str):
            reply = server.call("navigate", {"url": site.url(arg)}, timeout=60)
        elif tool == "navigate":
            reply = server.call("navigate", arg, timeout=60)
        elif tool == "reload":
            reply = server.call("reload", {}, timeout=60)
        else:
            reply = server.call("evaluate_js", {"expression": arg})
        if reply.is_error:
            raise RuntimeError("%s: %s" % (tool, reply.short(160)))
    server.call("close_tab", {})
    return body_of(reply)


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
        for way, (steps, status) in WAYS.items():
            if args.only and args.only != way:
                continue
            count += 1
            note = "the server answered HTTP %d" % status
            try:
                body = run(server, site, steps)
                notes = body.get("notes") or []
                ok = body.get("status") == status and (note in notes) == (status >= 400)
                detail = "status %s, notes %s; wanted %d" % (body.get("status"), notes, status)
            except Exception as error:  # a cell that cannot run is a failure
                ok, detail = False, str(error)[:220]
            failures += not ok
            print("%s %-22s %s" % ("PASS" if ok else "FAIL", way, "" if ok else detail), flush=True)
    finally:
        server.close()
        site.stop()
    print("Navigation matrix (%s): %d cells, %d failure(s)" % (args.browser, count, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
