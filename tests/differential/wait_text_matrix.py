"""Where wait_for sees a text, on one browser.

wait_for waits for a visible text of the page, read from the top
document, its open shadow roots and its same-origin iframes. #311 found a
text that is a node of its own in an open shadow root (not inside an
element) never seen: the wait timed out on a text the page showed. Here
each place a shown text can be must be seen at once, and a text the page
hides must not be (`text` times out, `text_gone` holds).

The text and the URL are the page's whatever the `selector`: with one in a
frame of another origin (`f1e1`) the whole check ran in that frame, so the
tab's URL and text timed out and the frame's were taken for them (#365).
Here a selector in a frame of another origin, on another port (the same
site, so Chrome keeps it in the page's process) and on another host, is
waited for with each other condition, of the page and of the frame.

Usage (from the repository root):
    python3 -I tests/differential/wait_text_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only cell]
Exits 1 when a cell fails.
"""

import argparse
import os
import re
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "tests", "compare"))

from mcp_client import Server  # noqa: E402

# A shadow root attached to #h, holding `content` (HTML).
SHADOW = "<div id=h></div><script>document.getElementById('h').attachShadow({mode: 'open'}).innerHTML = %r</script>"

# Each cell: the page's body, and whether the text WORD is shown.
WORD = "needle" + "-text"
CELLS = {
    "body": ("<p>%s</p>" % WORD, True),
    "shadow-element": (SHADOW % ("<b>%s</b>" % WORD), True),
    "shadow-text-node": (SHADOW % WORD, True),
    "nested-shadow-text-node": (
        "<div id=h></div><script>const outer = document.getElementById('h').attachShadow({mode: 'open'});"
        " outer.innerHTML = '<span id=k></span>'; outer.getElementById('k').attachShadow({mode: 'open'}).textContent = %r"
        "</script>" % WORD, True),
    "slotted-text": ("<div id=h>%s</div><script>document.getElementById('h').attachShadow({mode: 'open'})"
                     ".innerHTML = '<slot></slot>'</script>" % WORD, True),
    "iframe": ("<iframe srcdoc='<p>%s</p>'></iframe>" % WORD, True),
    "iframe-shadow-text-node": (
        "<iframe srcdoc=\"<div id=h></div><script>document.getElementById('h').attachShadow({mode: 'open'})"
        ".textContent = '%s'</script>\"></iframe>" % WORD, True),
    "hidden-body": ("<p hidden>%s</p>" % WORD, False),
    "hidden-host-text-node": (SHADOW.replace("<div id=h>", "<div id=h hidden>") % WORD, False),
    "hidden-shadow-element": (SHADOW % ("<b hidden>%s</b>" % WORD), False),
}


# Each cell with a selector in the frame: the conditions given with it, and
# whether they hold (the frame's own text and URL are not the page's).
FRAMED = {
    "selector-alone": ({}, True),
    "tab-url": ({"url": "/top-only"}, True),
    "frame-url": ({"url": "/frame-only"}, False),
    "tab-text": ({"text": "TOPMARK"}, True),
    "frame-text": ({"text": "FRAMEMARK"}, False),
    "tab-text-gone": ({"text_gone": "TOPMARK"}, False),
    "frame-text-gone": ({"text_gone": "FRAMEMARK"}, True),
    "all-of-the-tab": ({"text": "TOPMARK", "url": "/top-only", "text_gone": "FRAMEMARK"}, True),
    "hidden-in-the-frame": ({"state": "hidden", "text": "TOPMARK"}, False),
}


def serve():
    """Each cell's page at /<cell>, on 127.0.0.1 and a free port."""
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            path, _, frame = self.path.partition("?")
            body = CELLS.get(path.strip("/"), ("", True))[0]
            if path == "/top-only":
                body = "<p>TOPMARK</p><iframe src='%s/frame-only'></iframe>" % frame
            if path == "/frame-only":
                body = "<button id=b>Inner</button><p>FRAMEMARK</p>"
            page = ("<!doctype html><html><head><link rel=icon href=data:,></head><body>%s</body></html>"
                    % body).encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.send_header("Content-Length", str(len(page)))
            self.end_headers()
            self.wfile.write(page)

    httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    return httpd


def run_cell(server, base, cell):
    shown = CELLS[cell][1]
    server.call("navigate", {"url": "%s/%s" % (base, cell)})
    seen = server.call("wait_for", {"text": WORD, "timeout_ms": 1000})
    gone = server.call("wait_for", {"text_gone": WORD, "timeout_ms": 1000})
    ok = seen.is_error != shown and gone.is_error == shown
    return ok, "text: %s; text_gone: %s" % (seen.short(100), gone.short(100))


def run_framed(server, url, cell):
    conditions, holds = FRAMED[cell]
    server.call("navigate", {"url": url})
    ref = None
    for _ in range(20):
        ref = re.search(r'button "Inner" \[ref=(f\d+e\d+)\]', server.call("snapshot", {}).text)
        if ref:
            break
        time.sleep(0.25)
    if not ref:
        return False, "snapshot gave no ref in the frame"
    failed = []
    frame = ref.group(1).split("e")[0]
    for selector in (ref.group(1), frame + " >>> #b"):
        reply = server.call("wait_for", dict({"selector": selector, "timeout_ms": 700}, **conditions))
        # Either way the reply names the tab's URL, never the frame's.
        if reply.is_error == holds or "/top-only?" not in reply.text:
            failed.append("%s: %s" % (selector, reply.short(160)))
    return not failed, "; ".join(failed)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", help="a cell")
    parser.add_argument("--visible", action="store_true")
    args = parser.parse_args()

    command = [args.bin, "--browser", args.browser] + ([] if args.visible else ["--headless"])
    httpd, other = serve(), serve()
    base = "http://127.0.0.1:%d" % httpd.server_port
    server = Server(command, timeout=120)
    failures = count = 0
    try:
        for cell in CELLS:
            if args.only and args.only != cell:
                continue
            count += 1
            try:
                ok, detail = run_cell(server, base, cell)
            except Exception as error:  # a cell that cannot run is a failure
                ok, detail = False, str(error)[:220]
            failures += not ok
            print("%s %-26s %s" % ("PASS" if ok else "FAIL", cell, "" if ok else detail), flush=True)
        port = httpd.server_port
        for relation, origin in (("other-port", "http://127.0.0.1:%d" % other.server_port),
                                 ("other-host", "http://localhost:%d" % port)):
            for cell in FRAMED:
                name = "framed-%s:%s" % (cell, relation)
                if args.only and args.only not in (name, "framed"):
                    continue
                count += 1
                try:
                    ok, detail = run_framed(server, "%s/top-only?%s" % (base, origin), cell)
                except Exception as error:  # a cell that cannot run is a failure
                    ok, detail = False, str(error)[:220]
                failures += not ok
                print("%s %-38s %s" % ("PASS" if ok else "FAIL", name, "" if ok else detail), flush=True)
    finally:
        server.close()
        httpd.shutdown()
        other.shutdown()
    print("Wait text matrix (%s): %d cells, %d failure(s)" % (args.browser, count, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
