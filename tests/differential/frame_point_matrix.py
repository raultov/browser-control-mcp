"""Every way a frame of another origin can be under a point, on one browser.

click_element with `x` and `y` clicks a point of the viewport. Chrome
sends the input to the frame under it; Firefox sends it to the top
document, which never reaches a frame of another process, so the server
finds that frame and sends the input to it, at the point in its viewport.
The issues about it were found one way at a time: a frame of another
origin at all (#287), then one in a shadow root, or scaled with a CSS
transform (#291). Here each cell puts such a frame under a point another
way (with a border and padding, in a shadow root, a nested one, slotted,
scaled, under a scaled ancestor, rotated, on a scrolled page or in a
scrolled box, under a same-origin frame or a frame of another origin,
under a layer that takes no pointer events), and the frame's button must
get the click at the point the cell names in the frame's viewport (or the
top document, for a point on the frame's border). The cells wait a moment
after the page loads; `right-after-load` clicks the plain frame as soon
as navigate answers, in 20 fresh loads: Chrome lost about 1 such click in
10 (the e2e found it).

Usage (from the repository root):
    python3 -I tests/differential/frame_point_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only cell]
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

# The frame's page: one button over its whole viewport, telling the top
# document where in that viewport it was clicked.
BUTTON = ("<!doctype html><style>html,body{margin:0;height:100%}button{display:block;width:100%;height:100%;"
          "border:0}</style><button id=b>b</button><script>b.onclick = e => top.postMessage("
          "'frame ' + e.clientX + ',' + e.clientY, '*')</script>")

# A frame holding the button's frame at (20, 20), 200 x 100.
HOLDER = ("<!doctype html><style>body{margin:0}iframe{position:absolute;left:20px;top:20px;width:200px;"
          "height:100px;border:0}</style><iframe src=\"{inner}\"></iframe>")

FRAME = '<iframe src="{frame}" style="border:0;width:300px;height:150px;display:block{style}"></iframe>'


def shadow(html):
    """A script giving `#h` an open shadow root holding `html`."""
    return "<script>h.attachShadow({mode: 'open'}).innerHTML = %s</script>" % json.dumps(html)


# Each cell: the top document's body, the point clicked, and where the
# frame's button must get it ("top": the top document must).
CELLS = {
    "plain": (FRAME.format(frame="{frame}", style=""), (150, 75), (150, 75)),
    "border-padding": ('<div style="padding:10px 0 0 20px"><iframe src="{frame}" style="border:5px solid #888;'
                       'padding:7px;width:200px;height:100px;display:block"></iframe></div>', (100, 60), (68, 38)),
    "on-the-border": ('<div style="padding:10px 0 0 20px"><iframe src="{frame}" style="border:5px solid #888;'
                      'width:200px;height:100px;display:block"></iframe></div>', (22, 50), "top"),
    "in-shadow": ("<div id=h></div>" + shadow(FRAME.format(frame="{frame}", style="")), (150, 75), (150, 75)),
    "in-nested-shadow": ("<div id=h></div>" + shadow("<div id=g></div>")
                         + "<script>h.shadowRoot.getElementById('g').attachShadow({mode: 'open'}).innerHTML = %s"
                         "</script>" % json.dumps(FRAME.format(frame="{frame}", style="")), (150, 75), (150, 75)),
    "slotted": ("<div id=h>" + FRAME.format(frame="{frame}", style="") + "</div>"
                + shadow('<div style="padding:10px"><slot></slot></div>'), (110, 60), (100, 50)),
    "scaled": (FRAME.format(frame="{frame}", style=";transform:scale(0.5);transform-origin:0 0"), (50, 20),
               (100, 40)),
    "in-shadow-scaled": ("<div id=h></div>" + shadow(FRAME.format(
        frame="{frame}", style=";transform:scale(0.5);transform-origin:0 0")), (50, 20), (100, 40)),
    "under-a-scaled-ancestor": ('<div style="transform:scale(2);transform-origin:0 0">'
                                + FRAME.format(frame="{frame}", style="") + "</div>", (100, 60), (50, 30)),
    "rotated": (FRAME.format(frame="{frame}", style=";transform:translate(150px,0) rotate(90deg);"
                             "transform-origin:0 0"), (70, 50), (50, 80)),
    "scrolled-page": ('<div style="height:1000px"></div>' + FRAME.format(frame="{frame}", style="")
                      + '<div style="height:2000px"></div><script>scrollTo(0, 900)</script>', (150, 150),
                      (150, 50)),
    "in-a-scrolled-box": ('<div id=box style="height:300px;overflow:auto"><div style="height:600px"></div>'
                          + FRAME.format(frame="{frame}", style="") + '<div style="height:600px"></div></div>'
                          "<script>box.scrollTop = 500</script>", (150, 150), (150, 50)),
    "under-a-same-origin-frame": ('<iframe src="/holder.html?other" style="border:0;width:300px;height:150px;'
                                  'display:block;margin:10px"></iframe>', (130, 80), (100, 50)),
    "under-a-frame-of-another-origin": ('<iframe src="{holder}" style="border:0;width:300px;height:150px;'
                                        'display:block"></iframe>', (120, 70), (100, 50)),
    "under-a-layer-without-pointer-events": (
        FRAME.format(frame="{frame}", style="")
        + '<div style="position:absolute;left:0;top:0;width:300px;height:150px;pointer-events:none"></div>',
        (150, 75), (150, 75)),
}

# Cells clicked as soon as navigate answers, each that many times in a
# fresh load of another cell's page.
FRESH = {"right-after-load": ("plain", 20)}

TOP = ("<!doctype html><html><head><style>body{margin:0}</style></head><body>%s<script>"
       "addEventListener('message', e => { window.got = String(e.data); });"
       "document.addEventListener('click', () => { window.got = 'top'; });</script></body></html>")


def serve():
    """The cells' pages on 127.0.0.1 and a free port; `localhost` on the
    same port is another origin."""
    def page(handler, path, query):
        port = handler.server.server_address[1]
        same, other = "http://127.0.0.1:%d" % port, "http://localhost:%d" % port
        if path == "/button.html":
            return BUTTON
        if path == "/holder.html":
            return HOLDER.replace("{inner}", (other if query == "other" else same) + "/button.html")
        if path.startswith("/cell/"):
            body = CELLS[path[len("/cell/"):]][0]
            return TOP % body.replace("{frame}", other + "/button.html").replace(
                "{holder}", other + "/holder.html?same")
        return None

    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *args):
            pass

        def do_GET(self):
            path, _, query = self.path.partition("?")
            body = page(self, path, query)
            data = (body or "").encode()
            self.send_response(200 if body else 404)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Cache-Control", "no-store")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

    httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    return httpd


def evaluate(server, expression):
    reply = server.call("evaluate_js", {"expression": expression})
    if reply.is_error:
        raise RuntimeError("evaluate_js: " + reply.short(160))
    return json.loads(reply.text)["value"]


def clicked(server, point):
    """Who got the click at `point`: "top", "frame x,y", or None."""
    reply = server.call("click_element", {"x": point[0], "y": point[1]})
    if reply.is_error:
        raise RuntimeError("click_element: " + reply.short(160))
    for _ in range(20):
        got = evaluate(server, "window.got || null")
        if got:
            return got
        time.sleep(0.1)
    return None


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", help="a cell")
    parser.add_argument("--visible", action="store_true")
    args = parser.parse_args()

    command = [args.bin, "--browser", args.browser] + ([] if args.visible else ["--headless"])
    httpd = serve()
    server = Server(command, timeout=120)
    failures = count = 0
    try:
        for name, (_, point, where) in CELLS.items():
            if args.only and args.only != name:
                continue
            count += 1
            wanted = where if where == "top" else "frame %d,%d" % where
            try:
                server.call("navigate", {"url": "http://127.0.0.1:%d/cell/%s" % (httpd.server_port, name)})
                time.sleep(0.3)
                got = clicked(server, point)
                ok, detail = got == wanted, "clicked %s, wanted %s" % (got, wanted)
            except Exception as error:  # a cell that cannot run is a failure
                ok, detail = False, str(error)[:220]
            failures += not ok
            print("%s %-38s %s" % ("PASS" if ok else "FAIL", name, "" if ok else detail), flush=True)
        for name, (cell, times) in FRESH.items():
            if args.only and args.only != name:
                continue
            count += 1
            wanted = "frame %d,%d" % CELLS[cell][2]
            ok, detail = True, ""
            try:
                for n in range(times):
                    url = "http://127.0.0.1:%d/cell/%s?%d" % (httpd.server_port, cell, n)
                    server.call("navigate", {"url": url})
                    got = clicked(server, CELLS[cell][1])
                    if got != wanted:
                        ok, detail = False, "load %d of %d: clicked %s, wanted %s" % (n + 1, times, got, wanted)
                        break
            except Exception as error:  # a cell that cannot run is a failure
                ok, detail = False, str(error)[:220]
            failures += not ok
            print("%s %-38s %s" % ("PASS" if ok else "FAIL", name, detail), flush=True)
    finally:
        server.close()
        httpd.shutdown()
    print("Frame point matrix (%s): %d cells, %d failure(s)" % (args.browser, count, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
