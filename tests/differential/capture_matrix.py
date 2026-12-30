"""The captures of a page that opens at its right or its bottom edge, on one browser.

A page of right-to-left text (`dir=rtl`), or whose lines stack from the right
(`writing-mode: vertical-rl`), opens at 0 and overflows at negative document
coordinates: an element there was refused as outside the page, Chrome captured
another place for one in view, and Firefox's full page lacked what overflows
(#424). Here one page is laid out in each way, always the same to the eye,
and each capture of it must be the image, byte for byte, that the page laid
out from left to right gives, and an element's leave the page's scroll as it
was. What is over the edge the page opens at is cut off, or refused, as over
the left one.

Usage (from the repository root):
    python3 -I tests/differential/capture_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only way[:capture]]
Exits 1 when a cell fails.
"""

import argparse
import base64
import json
import os
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlencode, urlparse

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "tests", "compare"))

from mcp_client import Server, image_dims  # noqa: E402

# The page: a sheet wider and taller than the viewport, whose colour tells
# each place of it, with a few elements at their place whatever the page's
# direction. `over` and `out` are off the edge it opens at when that is the
# right one.
PAGE = """%(doctype)s<html %(html)s><head><title>captures</title><link rel=icon href=data:,><style>
html, body { margin: 0 }
#sheet { width: %(width)spx; height: 1500px; position: relative; direction: ltr; writing-mode: horizontal-tb;
  background: linear-gradient(90deg, #fff, #048), linear-gradient(#fff, #840); background-blend-mode: multiply }
#sheet > * { position: absolute; width: 100px; height: 300px; border: 0 }
</style></head><body %(body)s><div id=sheet>
<div id=left style="left: 0; top: 0; background: #f00">left</div>
<div id=mid style="left: 1450px; top: 600px; background: #0f0">mid</div>
<div id=right style="right: 0; bottom: 0; background: #00f">right</div>
<div id=wide style="left: 40px; top: 400px; width: 2900px; height: 60px; background: #ff08">wide</div>
<div id=tall style="left: 300px; top: 20px; width: 60px; height: 1460px; background: #0ff8">tall</div>
<iframe id=frame style="left: 500px; top: 40px; width: 300px" src="/frame"></iframe>%(more)s</div></body></html>"""
FRAME = "<!doctype html><title>frame</title><p id=inside style='background: #fc0'>inside the frame</p>"
OVER = """<div id=over style="right: -50px; top: 0; background: #888">over</div>
<div id=out style="right: -500px; top: 0; background: #888">out</div>"""

VERTICAL = "style='writing-mode: %s; direction: %s'"
# How a page is laid out: what its tags hold, and how it is opened.
WAYS = {
    "rtl": {"html": "dir=rtl"},
    "rtl-body": {"body": "dir=rtl"},
    "rtl-under-ltr": {"html": "dir=rtl", "body": "dir=ltr"},
    "rtl-quirks": {"html": "dir=rtl", "doctype": ""},
    "rtl-not-scrollable": {"html": "dir=rtl style='overflow: hidden'"},
    "rtl-smooth": {"html": "dir=rtl style='scroll-behavior: smooth'"},
    "rtl-snapped": {"html": "dir=rtl style='scroll-snap-type: x mandatory'", "body": "style='scroll-snap-align: start'"},
    "rtl-scrolled": {"html": "dir=rtl", "scroll": [-300, 200]},
    "rtl-ratio-2": {"html": "dir=rtl", "ratio": 2},
    "rtl-too-wide": {"html": "dir=rtl", "width": 20000},
    "vertical-rl": {"html": VERTICAL % ("vertical-rl", "ltr")},
    "vertical-rl-body": {"body": VERTICAL % ("vertical-rl", "ltr")},
    "vertical-rl-rtl": {"html": VERTICAL % ("vertical-rl", "rtl")},
    "vertical-rl-rtl-scrolled": {"html": VERTICAL % ("vertical-rl", "rtl"), "scroll": [-300, -200]},
    "vertical-lr-rtl": {"html": VERTICAL % ("vertical-lr", "rtl")},
    "sideways-lr": {"html": VERTICAL % ("sideways-lr", "ltr")},
}
# What the plain page must share with one laid out in a way, to look the same.
SHARED = ("width", "ratio")

CAPTURES = {
    "full_page": {"full_page": True},
    "left": {"selector": "#left"},
    "mid": {"selector": "#mid"},
    "right": {"selector": "#right"},
    "wide": {"selector": "#wide"},
    "tall": {"selector": "#tall"},
    "in-a-frame": {"selector": "#frame >>> #inside"},
    "full_page-webp": {"full_page": True, "format": "webp", "quality": 40},
    "left-jpeg": {"selector": "#left", "format": "jpeg", "quality": 40},
}
# A WebP image has 16 383 pixels per side at most: there is none of this page.
NO_IMAGE = {("rtl-too-wide", "full_page-webp")}


def serve():
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            url = urlparse(self.path)
            asked = {key: value[0] for key, value in parse_qs(url.query, keep_blank_values=True).items()}
            given = {"doctype": "<!doctype html>", "html": "", "body": "", "width": "3000", "more": "", **asked}
            body = (FRAME if url.path == "/frame" else PAGE % given).encode()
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
    """A tab showing the page laid out in `way`."""

    def __init__(self, server, base, way, more=""):
        self.server, self.snaps = server, "scroll-snap" in way.get("html", "")
        query = {key: value for key, value in way.items() if key not in ("scroll", "ratio")}
        server.call("emulate", {"device_scale_factor": way["ratio"]} if "ratio" in way else {"reset": True})
        server.call("navigate", {"url": base + "/page?" + urlencode({**query, "more": more})})
        if "scroll" in way:
            self.value("(scrollTo({left: %d, top: %d, behavior: 'instant'}), 1)" % tuple(way["scroll"]))

    def value(self, expression):
        return json.loads(self.server.call("evaluate_js", {"expression": expression}).text)["value"]

    def capture(self, args):
        """The image (base64) and the text of a capture, and what is wrong when an element's moved the page."""
        where = "[scrollX, scrollY]"
        before = self.value(where)
        reply = self.server.request("tools/call", {"name": "capture_screenshot", "arguments": args}, 60)["result"]
        if self.snaps:  # Firefox moved such a page some 20 ms later (#439, snap_matrix.py)
            time.sleep(0.2)
        after = self.value(where)
        blocks = reply["content"]
        image = next((block["data"] for block in blocks if block["type"] == "image"), None)
        text = " ".join(block["text"] for block in blocks if block["type"] == "text")
        moved = "selector" in args and after != before
        return image, text, "it left the page at %s, not at %s" % (after, before) if moved else ""


def size_of(image):
    return image_dims(base64.b64decode(image)) if image else None


def compared(plain, laid_out):
    """What is wrong in the capture `laid_out`, from the one of the `plain` page."""
    (wanted, said, _), (image, text, moved) = plain, laid_out
    if image is None:
        return "no image: " + text
    if text != said:
        return "it says %r, not %r" % (text, said)
    if image != wanted:
        return "another image than of the plain page (%s, not %s)" % (size_of(image), size_of(wanted))
    return moved


def over_the_edge(page):
    """What is wrong in the captures of what lies over the edge a right-to-left page opens at."""
    image, text, moved = page.capture({"selector": "#over"})
    if size_of(image) != (50, 300) or "partly outside the page" not in text:
        return "of #over: %s %r" % (size_of(image), text)
    refused, why, moved_too = page.capture({"selector": "#out"})
    if refused is not None or "is outside the page" not in why:
        return "of #out: %s %r" % (size_of(refused), why)
    return moved or moved_too


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", help="a way, or way:capture")
    parser.add_argument("--visible", action="store_true")
    args = parser.parse_args()

    command = [args.bin, "--browser", args.browser, "--tool-groups", "emulation"] + ([] if args.visible else ["--headless"])
    httpd = serve()
    base = "http://127.0.0.1:%d" % httpd.server_port
    server = Server(command, timeout=120)
    way_wanted, _, capture_wanted = (args.only or "").partition(":")
    failures = count = 0
    plain = {}

    def of_the_plain_page(how, name):
        """The capture `name` of the page laid out from left to right that looks as one laid out as `how`."""
        shared = {key: value for key, value in how.items() if key in SHARED}
        key = (name, json.dumps(shared))
        if key not in plain:
            plain[key] = Page(server, base, shared).capture(CAPTURES[name])
        return plain[key]

    def cell(way, name, check):
        nonlocal failures, count
        if (way_wanted and way != way_wanted) or (capture_wanted and name != capture_wanted):
            return
        count += 1
        try:
            problem = check()
        except Exception as error:  # a cell that cannot run is a failure
            problem = "%s: %s" % (type(error).__name__, str(error)[:200])
        failures += bool(problem)
        print("%s %-25s %-15s %s" % ("FAIL" if problem else "PASS", way, name, problem), flush=True)

    try:
        for way, how in WAYS.items():
            for name, capture in CAPTURES.items():
                if (way, name) in NO_IMAGE:
                    continue
                cell(way, name, lambda: compared(of_the_plain_page(how, name), Page(server, base, how).capture(capture)))
        cell("rtl", "over-the-edge", lambda: over_the_edge(Page(server, base, WAYS["rtl"], OVER)))
    finally:
        server.close()
        httpd.shutdown()
    print("Capture matrix (%s): %d cells, %d failure(s)" % (args.browser, count, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
