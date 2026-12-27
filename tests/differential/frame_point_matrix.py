"""Every way a frame can be laid out between a point and its content, on one
browser.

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

The other way, out of a frame, is every tool that takes a selector: an
element of a frame is clicked at a point of the page. It added the frame's
rect and border, without its padding, a transform or `zoom`, so the click
went to another element, reported as done (#406). In each of LAYOUTS a frame
of the page's origin, one of another origin and one inside another hold a
grid of buttons, and each `tool` must act on the one its selector names:
the page notes which got the event, and a screenshot must show its colour
alone. A cell a tool states it does not cover is skipped, saying why.

Usage (from the repository root):
    python3 -I tests/differential/frame_point_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only cell]
        (a cell, or layout[:frame[:tool]])
Exits 1 when a cell fails.
"""

import argparse
import json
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

# The page of a frame reached by a selector: a grid of coloured buttons, 50 x
# 25 each, that tell the top document what they got, a card to drag and the
# slot that takes it.
COLOURS = ["#c00000", "#00a000", "#0000c0", "#c0c000", "#c000c0", "#00c0c0", "#804000", "#404040"]
GRID = ("<!doctype html><style>body{margin:0;width:200px}button,div{display:block;float:left;width:50px;height:25px;"
        "margin:0;padding:0;border:0;font-size:8px;color:#fff}#card,#slot{width:100px;height:50px;color:#000}</style>"
        + "".join("<button id=b%d style='background:%s'>%d</button>" % (n, colour, n)
                  for n, colour in enumerate(COLOURS))
        + "<div id=card draggable=true>card</div><div id=slot>slot</div><script>"
          "const tell = text => top.postMessage(text, '*');"
          "for (const b of document.querySelectorAll('button')) { b.onclick = () => tell('click ' + b.id);"
          " b.onmouseenter = () => tell('hover ' + b.id); }"
          "card.ondragstart = e => { e.dataTransfer.setData('text/plain', 'x'); tell('dragstart'); };"
          "slot.ondragover = e => e.preventDefault(); slot.ondrop = e => { e.preventDefault(); tell('drop'); };"
          "</script>")

# How each frame is laid out: the HTML before it, its own style, and the
# HTML after it. The frame is 200 x 100 at (0, 0) of what holds it.
LAYOUTS = {
    "plain": ("", "", ""),
    "border": ("", "border:7px solid #888", ""),
    "padding": ("", "padding:50px 0 0 30px", ""),
    "border-box": ("", "border:7px solid #888;padding:20px;box-sizing:border-box;width:254px;height:154px", ""),
    "scaled-down": ("", "transform:scale(.5);transform-origin:0 0", ""),
    "scaled-up": ("", "transform:scale(1.5);transform-origin:0 0", ""),
    "scaled-padding-border": ("", "transform:scale(.6);transform-origin:0 0;padding:40px;border:9px solid #888", ""),
    "scaled-ancestor": ('<div style="transform:scale(.5);transform-origin:0 0">', "padding-top:30px", "</div>"),
    "tiny": ("", "transform:scale(.1);transform-origin:0 0", ""),
    "zoomed": ("", "zoom:1.5;padding-top:30px", ""),
    "zoomed-ancestor": ('<div style="zoom:1.5">', "border:3px solid #888", "</div>"),
    "zoomed-and-scaled": ('<div style="zoom:1.5"><div style="transform:scale(.8);transform-origin:0 0">',
                          "padding-left:30px", "</div></div>"),
    "rotated": ('<div style="padding:120px">', "transform:rotate(30deg);padding-top:20px", "</div>"),
    "quarter-turned": ('<div style="padding:120px">', "transform:rotate(90deg)", "</div>"),
    "mirrored": ("", "transform:scaleX(-1);padding-left:30px", ""),
    "skewed": ('<div style="padding:120px">', "transform:skew(20deg,10deg)", "</div>"),
}

# What the page shows in each kind of frame: the frame's document, and how
# a selector reaches into it. `nested`: a frame of the page's origin,
# laid out the same, holds the grid's.
FRAMES = {
    "same-origin": ("{same}/grid.html", "#fr >>> "),
    "other-origin": ("{other}/grid.html", None),
    "nested": ("{same}/nest/%s", "#fr >>> #fr >>> "),
}


def layout(name, src, width=200, height=100):
    before, style, after = LAYOUTS[name]
    return ('%s<iframe id=fr src="%s" style="display:block;border:0;width:%dpx;height:%dpx;%s"></iframe>%s'
            % (before, src, width, height, style, after))


# Cells clicked as soon as navigate answers, each that many times in a
# fresh load of another cell's page.
FRESH = {"right-after-load": ("plain", 20)}

TOP = ("<!doctype html><html><head><style>body{margin:0}</style></head><body>%s<script>"
       "window.all = []; addEventListener('message', e => { window.got = String(e.data); all.push(got); });"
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
        if path == "/grid.html":
            return GRID
        if path.startswith("/nest/"):
            return "<!doctype html><style>body{margin:0}</style>" + layout(path[len("/nest/"):], same + "/grid.html")
        if path.startswith("/layout/"):
            name, frame = path[len("/layout/"):].split("/")
            src = FRAMES[frame][0].replace("{same}", same).replace("{other}", other)
            nested = frame == "nested"
            return TOP % layout(name, src % name if nested else src, *((450, 350) if nested else ()))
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


def heard(server, wanted, tries=20):
    """Whether the page noted `wanted`, and all it noted."""
    for _ in range(tries):
        got = evaluate(server, "window.all")
        if wanted in got:
            break
        time.sleep(0.05)
    return wanted in got, got


def reach(server, frame):
    """What selects an element of the grid: its frame's selectors, or, in a
    frame of another origin, the number snapshot gives it."""
    if FRAMES[frame][1]:
        return FRAMES[frame][1]
    for _ in range(20):
        found = re.search(r"\[ref=(f\d+)e\d+\]", server.call("snapshot", {}).text)
        if found:
            return found.group(1) + " >>> "
        time.sleep(0.1)
    raise RuntimeError("snapshot gave no ref in the frame")


def acts(tool, event):
    """The cells of `click_element` and `hover`: each button of the grid's
    corners and middle is the one that gets the event."""
    def check(server, inside):
        wrong = []
        for name in ("b0", "b3", "b5", "b7"):
            evaluate(server, "window.all = [], 1")
            reply = server.call(tool, {"selector": inside + "#" + name})
            ok, got = heard(server, "%s %s" % (event, name), 6)
            others = [e for e in got if e.startswith("click ") and e != "click " + name]
            if reply.is_error or not ok or others:
                wrong.append("%s: %s; the page got %s" % (name, reply.short(110), got))
        return "; ".join(wrong)
    return check


def drags(server, inside):
    evaluate(server, "window.all = [], 1")
    reply = server.call("drag", {"from": inside + "#card", "to": inside + "#slot"})
    ok, got = heard(server, "drop")
    return "" if ok and not reply.is_error else "%s; the page got %s" % (reply.short(140), got)


def pictures(server, inside):
    """A screenshot of a button has its colour in the middle: read by the
    page itself, from the PNG."""
    wrong = []
    for n in (0, 5):
        shot = {"name": "capture_screenshot", "arguments": {"selector": "%s#b%d" % (inside, n), "format": "png"}}
        blocks = server.request("tools/call", shot).get("result", {}).get("content", [])
        data = next((block["data"] for block in blocks if block.get("type") == "image"), None)
        if data is None:
            wrong.append("b%d: %s" % (n, json.dumps(blocks)[:120]))
            continue
        script = ("(async () => { const i = new Image(); i.src = 'data:image/png;base64,%s'; await i.decode(); "
                  "const c = document.createElement('canvas'); c.width = i.width; c.height = i.height; "
                  "const x = c.getContext('2d'); x.drawImage(i, 0, 0); const near = [.35, .65].flatMap(u => [.35, .65]"
                  ".map(v => '#' + Array.from(x.getImageData(Math.floor(i.width * u), Math.floor(i.height * v), 1, 1)"
                  ".data.slice(0, 3)).map(b => b.toString(16).padStart(2, '0')).join(''))); return near; })()" % data)
        near = evaluate(server, script)
        # Its number is drawn near the middle, and a skewed one leaves corners.
        if sum(colour == COLOURS[n] for colour in near) < 2:
            wrong.append("b%d (%s): the picture shows %s" % (n, COLOURS[n], near))
    return "; ".join(wrong)


TOOLS = {"click_element": acts("click_element", "click"), "hover": acts("hover", "hover"), "drag": drags,
         "capture_screenshot": pictures}

# The cells a tool does not cover, on both browsers.
FRAMED_SHOT = "capture_screenshot takes no selector in a frame of another origin"
GAPS = {("other-origin", "capture_screenshot"): FRAMED_SHOT}
# At a tenth of its size a button is 5 x 2.5 px, too small to read there.
SMALL = {("tiny", "capture_screenshot"), ("tiny", "drag")}


# And on one browser alone.
BROWSER_GAPS = {
    ("firefox", "zoomed-and-scaled", "nested", "capture_screenshot"):
        "Firefox 162 can leave a frame of a zoomed frame out of a picture cut inside it",
}


def layouts(server, httpd, browser, only, report):
    """Runs the cells of LAYOUTS; how many ran and failed."""
    count = failures = 0
    only = (only or "").split(":") + ["", "", ""]
    for name in LAYOUTS:
        for frame in FRAMES:
            if (only[0] and only[0] != name) or (only[1] and only[1] != frame):
                continue
            # Twice inside itself, a frame at a tenth is a hundredth.
            if name == "tiny" and frame == "nested":
                continue
            server.call("navigate", {"url": "http://127.0.0.1:%d/layout/%s/%s" % (httpd.server_port, name, frame)})
            time.sleep(0.2)
            for tool, check in TOOLS.items():
                if (only[2] and only[2] != tool) or (name, tool) in SMALL:
                    continue
                cell = "%s:%s:%s" % (name, frame, tool)
                gap = GAPS.get((frame, tool)) or BROWSER_GAPS.get((browser, name, frame, tool))
                if gap:
                    print("SKIP %-52s %s" % (cell, gap), flush=True)
                    continue
                count += 1
                try:
                    failed = check(server, reach(server, frame))
                except Exception as error:  # a cell that cannot run is a failure
                    failed = str(error)[:220]
                failures += report(cell, failed)
    return count, failures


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

        def report(cell, failed):
            print("%s %-52s %s" % ("FAIL" if failed else "PASS", cell, failed[:400]), flush=True)
            return bool(failed)

        if not args.only or args.only.split(":")[0] in LAYOUTS:
            ran, failed = layouts(server, httpd, args.browser, args.only, report)
            count, failures = count + ran, failures + failed
    finally:
        server.close()
        httpd.shutdown()
    print("Frame point matrix (%s): %d cells, %d failure(s)" % (args.browser, count, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
