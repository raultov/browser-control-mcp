"""What profile_page_performance counts as the page's, on one browser.

Chrome traces the whole browser and reports the coverage of each document
apart, so what a worker, another tab or a frame did, or loaded, was given as
the page's, or twice (#403, #404, #446, #453, #454). Here something is done
once while the page is profiled, by each of what may do it (WHO):

`blocking/`: a script runs for 300 ms: `total_blocking_time_ms` must be what the
page's own `longtask` observer saw, and one task listed, or none.
`reflows/`: a script forces layouts: `forced_reflows` must name it when it is of
the page or of a frame of its origin, and only then.
`unused/`: a script and a stylesheet, half of each used, are loaded by the page,
by a frame of its origin, or by both: `unused_code` must give each its size, and
half of it unused.
`held/`: a dialog holds the page a `reload` brings, as it loads: the call must
fail naming it.
`stuck/`: the page is busy for 300 ms, then cannot answer (a dialog, a way to a
server that does not), without a `reload`: the call must give the long task,
which Chrome traced, and say what holds the page.
`before/`: the page is held as the call comes: on its way to a server that does
not answer, it is profiled for the time asked, whatever that takes; paused in the
debugger, it answers, so nothing of the reply is missing.
`images/`: an image larger than what it is shown at, from each kind of source and
turned in each way, must be listed with the pixels of its file and the sides it is
shown at, and one that fits not (#452).

Firefox gives no trace: `images/` alone.

Usage (from the repository root):
    python3 -I tests/differential/profile_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only cell] [--visible]
Exits 1 when a cell fails.
"""

import argparse
import json
import os
import struct
import sys
import threading
import time
import zlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "tests", "compare"))

from mcp_client import Server  # noqa: E402

# What each of WHO has: a long task, and what forces layouts, on request.
WORK = """function busy() { const end = performance.now() + 300; while (performance.now() < end); }
function thrash() { for (let i = 0; i < 40; i++) { document.body.style.width = 500 + i + 'px'; document.body.offsetHeight; } }
addEventListener('message', e => { if (e.data === 'busy' || e.data === 'thrash') setTimeout(self[e.data], 600); });"""
ROWS = "<p>some text here</p>" * 1500
OBSERVED = """<script>window.blocked = 0; new PerformanceObserver(list => list.getEntries().forEach(e => { blocked += e.duration - 50 }))
.observe({ type: 'longtask' });</script>"""
# How the page has each of WHO, and how it asks it: another tab, and a popup,
# which shares the page's thread, are asked in their own.
WHO = {
    "nobody": ("", ""),
    "page": ("", "postMessage(%s, '*')"),
    "frame": ("<iframe src='/work'></iframe>", "frames[0].postMessage(%s, '*')"),
    "other-origin-frame": ("<iframe src='%(other)s/work'></iframe>", "frames[0].postMessage(%s, '*')"),
    "worker": ("<script>const worker = new Worker('/work.js')</script>", "worker.postMessage(%s)"),
    "other-tab": ("", None),
    "popup": ("<a id=open href='/work?popup' target=popup rel=opener>open</a>", None),
}
OF_THE_PAGE = ("page", "frame")

HALF = "function used() { return '%s' }\nfunction left() { return '%s' }\nused();\n" % ("x" * 20000, "y" * 20000)
STYLES = ".used { color: #000000; --x: '%s' }\n.left { color: #ffffff; --y: '%s' }\n" % ("x" * 20000, "y" * 20000)
LOADS = "<link rel=stylesheet href=/half.css><p class=used>used</p><script src=/half.js></script>"
UNUSED = {
    "page": LOADS,
    "frame": "<iframe src='/loads'></iframe>",
    "both": LOADS + "<iframe src='/loads'></iframe>",
    "two-frames": "<iframe src='/loads'></iframe><iframe src='/loads?2'></iframe>",
}

HELD = {
    "alert": "<h1>held</h1><script>alert('held')</script>",
    "alert-first": "<script>alert('held')</script><h1>held</h1>",
    "confirm": "<h1>held</h1><script src=/confirm.js></script>",
}

# What leaves the page without an answer, and what the reply says of it.
STUCK = {
    "alert": ("alert('stuck')", "handle_dialog"),
    "leaving": ("location.href = '/never'", "/never"),
}

# What holds the page as the call comes, and what the reply says of it. It is busy
# for 200 ms twice a second, until then.
BEFORE = {"leaving": "/never", "paused": "paused in the debugger"}
BUSY = """let turns = 0;
setInterval(() => { const end = performance.now() + 200; while (performance.now() < end); turn(); }, 500);
function turn() {
  turns++;
}"""

# Each image: how it is on the page, and the pixels and sides it must be listed
# with; None when it fits. The file has as many pixels as its name.
BIG = "/800x800.png"
IMAGES = {
    "plain": ("<img src=%s style='width: 100px; height: 100px'>" % BIG, ([800, 800], [100, 100])),
    "srcset": ("<img src=/100x100.png srcset='%s 1x' style='width: 100px; height: 100px'>" % BIG, ([800, 800], [100, 100])),
    "srcset-2x": ("<img src=/100x100.png srcset='%s 1x, %s 2x' style='width: 100px; height: 100px'>" % (BIG, BIG),
                  ([800, 800], [100, 100])),
    "srcset-widths": ("<img srcset='%s 1600w' sizes=100px style='width: 100px; height: 100px'>" % BIG, ([800, 800], [100, 100])),
    "picture": ("<picture><source srcset='%s 4x'><img src=/100x100.png style='width: 100px; height: 100px'></picture>" % BIG,
                ([800, 800], [100, 100])),
    "turned": ("<img src=%s style='width: 200px; height: 100px; object-fit: cover; transform: rotate(45deg)'>" % BIG,
               ([800, 800], [200, 100])),
    "turned-by-parent": ("<div style='rotate: 30deg'><img src=%s style='width: 200px; height: 100px'></div>" % BIG,
                         ([800, 800], [200, 100])),
    "scaled": ("<img src=%s style='width: 400px; height: 400px; transform: scale(.25)'>" % BIG, ([800, 800], [100, 100])),
    "fits": ("<img src=/100x100.png style='width: 100px; height: 100px'>", None),
    "fits-srcset": ("<img srcset='/100x100.png 1x' style='width: 100px; height: 100px'>", None),
    "fits-turned": ("<img src=%s style='width: 780px; height: 780px; transform: rotate(45deg)'>" % BIG, None),
}



def png(width, height):
    """An opaque PNG of that size that does not compress: of some weight."""
    def chunk(kind, data):
        body = kind + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body))
    noise = bytes((i * 7919 >> 3) & 255 for i in range(width * 3))
    rows = b"".join(b"\0" + noise[y % 97:] + noise[:y % 97] for y in range(height))
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(rows, 0)) + chunk(b"IEND", b""))


def site():
    """The server of all of it: `/who?W`, `/unused?W`, `/held?W`, `/image?W`."""
    files = {}

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            path, _, which = self.path.partition("?")
            head = "<!doctype html><link rel=icon href=data:,>"
            other = {"other": "http://localhost:%d" % self.server.server_port}
            kind = "text/html"
            if path == "/work.js":
                body, kind = WORK, "text/javascript"
            elif path == "/work":
                body = head + ROWS + "<script>%s</script>" % WORK
            elif path == "/who":
                held = WHO[which][0]
                body = head + OBSERVED + "<script src=/work.js></script>" + ROWS + (held % other if "%(" in held else held)
            elif path == "/half.js":
                body, kind = HALF, "text/javascript"
            elif path == "/half.css":
                body, kind = STYLES, "text/css"
            elif path == "/loads":
                body = head + LOADS
            elif path == "/unused":
                body = head + UNUSED[which]
            elif path == "/confirm.js":
                body, kind = "confirm('held')", "text/javascript"
            elif path == "/held":
                body = head + (HELD[which] if self.server.hold else "<h1>held</h1>")
            elif path == "/image":
                body = head + IMAGES[which][0]
            elif path == "/busy.js":
                body, kind = BUSY, "text/javascript"
            elif path == "/busy":
                body = head + "<h1>busy</h1><script src=/busy.js></script>"
            elif path == "/never":
                self.server.over.wait(60)
                return
            else:
                size = tuple(int(side) for side in path[1:-4].split("x"))
                body, kind = files.setdefault(size, png(*size)), "image/png"
            body = body if isinstance(body, bytes) else body.encode()
            self.send_response(200)
            self.send_header("Content-Type", kind)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            try:
                self.wfile.write(body)
            except OSError:
                pass

    httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    httpd.daemon_threads = True
    httpd.hold, httpd.over = False, threading.Event()
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    return httpd


class Page:
    """A tab on a page of the site, closed at the end with what it opened."""

    def __init__(self, server, httpd, path):
        self.server, self.own = server, "http://127.0.0.1:%d" % httpd.server_port
        self.tab = self.open(path)
        self.more = []

    def call(self, tool, **args):
        return self.server.call(tool, {"tab_id": self.tab, **args})

    def open(self, path, **more):
        opened = self.server.call("open_tab", {"url": self.own + path, **more})
        return json.loads(opened.text[opened.text.index("{"):])["tab_id"]

    def tabs(self):
        text = self.server.call("list_tabs").text
        return {tab["tab_id"] for tab in json.loads(text[text.index("{"):])["tabs"]}

    def js(self, expression, tab=None):
        said = self.server.call("evaluate_js", {"tab_id": tab or self.tab, "expression": expression})
        if said.is_error:
            raise RuntimeError("evaluate_js: " + said.short(200))
        return json.loads(said.text)["value"]

    def profile(self, **args):
        said = self.call("profile_page_performance", **{"duration_ms": 1500, "insights": True, **args})
        if said.is_error:
            raise RuntimeError(said.text)
        return json.loads(said.text)

    def close(self):
        self.server.call("handle_dialog", {"tab_id": self.tab, "accept": False})
        for tab in [*self.more, self.tab]:
            self.server.call("close_tab", {"tab_id": tab})


def done_by(server, httpd, who, work):
    """What the page's profile says while `who` does `work` once, and what the
    page's own observer saw."""
    page = Page(server, httpd, "/who?" + who)
    try:
        ask = WHO[who][1]
        if who == "other-tab":
            page.more = [page.open("/work", background=True)]
        elif who == "popup":
            before = page.tabs()
            page.call("click_element", selector="#open")
            page.more = list(page.tabs() - before)
            if len(page.more) != 1:
                raise RuntimeError("the page opened %d popups" % len(page.more))
        time.sleep(0.5)  # What the pages do as they load.
        page.js("window.blocked = 0")
        if page.more:
            page.js("postMessage('%s', '*')" % work, page.more[0])
        elif ask:
            page.js(ask % ("'%s'" % work))
        said = page.profile()
        return said, page.js("Math.round(blocked)")
    finally:
        page.close()


def blocking(server, httpd, who):
    said, seen = done_by(server, httpd, who, "busy")
    told, tasks = said["total_blocking_time_ms"], len(said["top_long_tasks"])
    wrong = []
    if abs(told - seen) > 60:
        wrong.append("total_blocking_time_ms %d, the page's observer saw %d" % (told, seen))
    if tasks != (1 if seen else 0):
        wrong.append("%d long tasks" % tasks)
    if bool(seen) != (who in OF_THE_PAGE):
        wrong.append("the page's observer saw %d ms of %s" % (seen, who))
    return wrong


def reflows(server, httpd, who):
    said, _ = done_by(server, httpd, who, "thrash")
    named = "thrash" in json.dumps(said["insights"]["forced_reflows"])
    return [] if named == (who in OF_THE_PAGE) else ["forced_reflows: %s" % json.dumps(said["insights"]["forced_reflows"])[:200]]


def unused(server, httpd, who):
    page = Page(server, httpd, "/unused?" + who)
    try:
        found = page.profile(action="reload")["insights"]["unused_code"]
    finally:
        page.close()
    wrong = []
    for kind, size in (("js", len(HALF)), ("css", len(STYLES))):
        files = [f for f in found["top_unused"] if f["url"].endswith("/half." + kind)]
        if len(files) != 1 or files[0]["total_bytes"] != size or not 0.48 * size < files[0]["unused_bytes"] < 0.52 * size:
            wrong.append("%s of %d bytes, half used: %s" % (kind, size, json.dumps(files)[:200]))
    return wrong


def held(server, httpd, how):
    page = Page(server, httpd, "/held?" + how)
    httpd.hold = True
    try:
        said = page.call("profile_page_performance", action="reload", duration_ms=1000)
        return [] if said.is_error and how.partition("-")[0] in said.text else ["answered: %s" % said.short(200)]
    finally:
        httpd.hold = False
        page.close()


def stuck(server, httpd, how):
    page = Page(server, httpd, "/who?page")
    script, named = STUCK[how]
    try:
        page.js("setTimeout(() => { busy(); setTimeout(() => { %s }, 100); }, 600)" % script)
        said = page.profile()
    finally:
        page.close()
    wrong = [] if len(said["top_long_tasks"]) == 1 else ["%d long tasks" % len(said["top_long_tasks"])]
    if said["insights"]["forced_reflows"] is None:
        wrong.append("no forced_reflows")
    for place, notes in ("the reply", said["notes"]), ("its insights", said["insights"]["notes"]):
        if named not in " ".join(notes):
            wrong.append("%s does not name %s: %s" % (place, named, json.dumps(notes)[:200]))
    return wrong


def before(server, httpd, how):
    page = Page(server, httpd, "/busy")
    try:
        if how == "paused":
            page.call("set_breakpoint", url=page.own + "/busy.js", line_number=4)
            time.sleep(1.5)
            said = page.profile()
        else:
            page.js("setTimeout(() => { location.href = '/never' }); 1")
            time.sleep(0.3)
            said = page.profile(duration_ms=2000, insights=False)
    finally:
        page.call("resume")
        page.close()
    wrong = [] if BEFORE[how] in " ".join(said["notes"]) else ["not named: %s" % json.dumps(said["notes"])[:200]]
    if how == "paused":
        wrong += [name for name, given in (("no timings", said["load_event_ms"]), ("no insights", said["insights"].get("document"))) if not given]
    elif not (3 <= len(said["top_long_tasks"]) <= 5 and 400 <= said["total_blocking_time_ms"] <= 900):
        wrong.append("blocked for %d ms, %d long tasks" % (said["total_blocking_time_ms"], len(said["top_long_tasks"])))
    return wrong


def images(server, httpd, how):
    page = Page(server, httpd, "/image?" + how)
    try:
        page.js("(async () => { await Promise.all([...document.images].map(i => i.decode())); return 1 })()")
        listed = [image for image in page.profile(duration_ms=500)["insights"]["images"] if image["oversized"]]
    finally:
        page.close()
    wanted = IMAGES[how][1]
    got = [(image["natural_px"], image["rendered_px"]) for image in listed]
    return [] if got == ([wanted] if wanted else []) else ["listed %s, wanted %s" % (got, wanted)]


GROUPS = {"blocking": (blocking, WHO), "reflows": (reflows, WHO), "unused": (unused, UNUSED), "held": (held, HELD),
          "stuck": (stuck, STUCK), "before": (before, BEFORE), "images": (images, IMAGES)}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", default="", help="a cell (blocking/worker), or the start of some")
    parser.add_argument("--visible", action="store_true")
    args = parser.parse_args()

    server = Server([args.bin, "--browser", args.browser, "--tool-groups", "perf,debug"]
                    + ([] if args.visible else ["--headless"]), timeout=60)
    httpd, count, failures = site(), 0, 0
    try:
        for group, (check, cells) in GROUPS.items():
            for cell in cells:
                name = "%s/%s" % (group, cell)
                if not name.startswith(args.only) or args.browser == "firefox" and group != "images":
                    continue
                try:
                    wrong = check(server, httpd, cell)
                except Exception as error:  # a cell that cannot run is a failure
                    wrong = ["%s: %s" % (type(error).__name__, str(error)[:300])]
                count, failures = count + 1, failures + bool(wrong)
                print("%s %-30s %s" % ("FAIL" if wrong else "PASS", name, "; ".join(wrong)), flush=True)
    finally:
        httpd.over.set()
        server.close()
    print("Profile matrix (%s): %d cells, %d failure(s)" % (args.browser, count, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
