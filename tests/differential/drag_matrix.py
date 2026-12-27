"""An HTML5 drag, in every place of the tree and every way it ends, on one
browser.

Chrome drags for real; on Firefox, whose WebDriver input starts a native
drag and never drops it, the server replays the drag with script events. The
page must see the same on both. The issues about it were found one at a
time: a drag inside a same-origin iframe or an open shadow root dropped
nothing (#400), and one whose `dragstart` the page cancelled dropped all the
same (#401). Here a card and a slot are put in each place of the tree, and
in each the slot takes the drop, does not take it, or the page refuses the
drag. The page must see the events of that ending alone, with the data the
card gave, at the slot's middle in its own viewport, and the events must be
of the frame's own classes; a refused drag must go on with the mouse, which
is released over the slot (it is after a replayed drag too, where Chrome's
page sees no mouse). Last, the card and the slot are put at DISTANCES: a
slot less than 45 px away got nothing on Firefox, whose drag starts some
pixels from the press, after the server had looked for it (#407), and one
smaller than a step of a long drag got nothing on Chrome, where an element
the drag enters may take it only from the next move on.

Usage (from the repository root):
    python3 -I tests/differential/drag_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only place[:ending]]
Exits 1 when a cell fails.
"""

import argparse
import json
import os
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "tests", "compare"))

from mcp_client import Server  # noqa: E402

# Puts a card and a slot in `root`, which log what they get in the top
# window: each kind of event once, a drop with its data and how far from the
# slot's middle it was.
BOARD = """
function board(root) {
  const seen = top.seen = [], ending = top.location.search.slice(1);
  const note = text => { if (!seen.includes(text)) seen.push(text); };
  const holder = document.createElement('div');
  holder.innerHTML = '<div id=card draggable=true style="width:80px;height:40px;background:#ccc">card</div>'
    + '<div id=slot style="width:200px;height:80px;background:#eef"><p>slot</p></div>';
  const near = /\\/(down|across)-(\\d+)/.exec(location.pathname), far = /\\/far-(\\d+)/.exec(location.pathname);
  if (far) holder.children[1].style.cssText += ';width:80px;height:40px;margin-top:' + far[1] + 'px';
  if (near) for (const box of holder.children) box.style.cssText += ';overflow:hidden;font-size:6px;'
    + (near[1] === 'down' ? 'width:80px;height:' + near[2] + 'px' : 'float:left;height:40px;width:' + near[2] + 'px');
  if (near) holder.querySelector('p').style.margin = 0;
  root.append(holder);
  const card = holder.querySelector('#card'), slot = holder.querySelector('#slot');
  card.addEventListener('dragstart', e => {
    note('dragstart');
    if (ending === 'refused') e.preventDefault(); else e.dataTransfer.setData('text/plain', 'the card');
  });
  card.addEventListener('dragend', () => note('dragend'));
  slot.addEventListener('dragover', e => {
    note(e instanceof DragEvent ? 'dragover' : 'dragover of another window');
    if (ending === 'taken') e.preventDefault();
  });
  slot.addEventListener('drop', e => {
    e.preventDefault();
    const r = slot.getBoundingClientRect();
    const off = Math.hypot(e.clientX - r.left - r.width / 2, e.clientY - r.top - r.height / 2);
    note('drop of ' + e.dataTransfer.getData('text/plain') + (off < 2 ? '' : ', ' + Math.round(off) + ' px off'));
  });
  slot.addEventListener('mouseup', () => note('mouseup'));
}
"""

IN_BODY = "<script>%s board(document.body)</script>" % BOARD
IN_SHADOW = "<div id=h></div><script>%s board(document.getElementById('h').attachShadow({mode: 'open'}))</script>" % BOARD
IN_NESTED = ("<div id=h></div><script>%s const outer = document.getElementById('h').attachShadow({mode: 'open'});"
             " outer.innerHTML = '<div id=k></div>'; board(outer.getElementById('k').attachShadow({mode: 'open'}))"
             "</script>" % BOARD)
SLOTTED = ("<div id=h></div><script>%s document.getElementById('h').attachShadow({mode: 'open'}).innerHTML ="
           " '<section style=\"padding:20px\"><slot></slot></section>'; board(document.getElementById('h'))</script>" % BOARD)


def frame(page, name="f"):
    return "<p>above</p><iframe id=%s src=/%s width=320 height=220 style='border:5px solid;margin:7px'></iframe>" % (name, page)


# Each place: the page's body, and what reaches the card and the slot in it.
PLACES = {
    "document": (IN_BODY, ""),
    "shadow-root": (IN_SHADOW, "#h >>> "),
    "nested-shadow-root": (IN_NESTED, "#h >>> #k >>> "),
    "slotted": (SLOTTED, ""),
    "iframe": (frame("document"), "#f >>> "),
    "iframe-shadow-root": (frame("shadow-root"), "#f >>> #h >>> "),
    "nested-iframe": (frame("inner"), "#f >>> #g >>> "),
}
# The slot right under the card or beside it, their middles this many CSS
# pixels apart (the rows of a list, the cells of a board).
DISTANCES = ["down-%d" % px for px in (12, 16, 22, 30, 36, 42, 45, 60)] + ["across-%d" % px for px in (14, 30, 44)]
# A slot 40 px high this many below the card.
DISTANCES += ["far-%d" % px for px in (260, 500, 700)]
PLACES.update({distance: (IN_BODY, "") for distance in DISTANCES})
INNER = {"inner": frame("document", "g")}

# Each ending, and all the page must see of it.
ENDINGS = {
    "taken": ["dragstart", "dragover", "drop of the card", "dragend"],
    "not-taken": ["dragstart", "dragover", "dragend"],
    "refused": ["dragstart", "mouseup"],
}


def serve():
    """Each place's page at /<place>, on 127.0.0.1 and a free port."""
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            place = self.path.partition("?")[0].strip("/")
            body = INNER.get(place) or PLACES.get(place, ("", ""))[0]
            page = ("<!doctype html><title>drag</title><link rel=icon href=data:,><body>%s</body>" % body).encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.send_header("Content-Length", str(len(page)))
            self.end_headers()
            self.wfile.write(page)

    httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    return httpd


def run_cell(server, base, place, ending):
    """What failed in the cell; empty when it holds."""
    reach = PLACES[place][1]
    server.call("navigate", {"url": "%s/%s?%s" % (base, place, ending)})
    reply = server.call("drag", {"from": reach + "#card", "to": reach + "#slot"})
    seen = json.loads(server.call("evaluate_js", {"expression": "window.seen"}).text)["value"]
    if ending != "refused":
        seen = [event for event in seen or [] if event != "mouseup"]
    if reply.is_error or seen != ENDINGS[ending]:
        return "the page saw %s; the reply: %s" % (seen, reply.short(200))
    refused = "the page cancelled the drag" in reply.text
    if server.browser == "firefox" and refused != (ending == "refused"):
        return "the reply: %s" % reply.short(300)
    return ""


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", help="a place, or place:ending")
    parser.add_argument("--visible", action="store_true")
    args = parser.parse_args()

    only_place, _, only_ending = (args.only or "").partition(":")
    httpd = serve()
    base = "http://127.0.0.1:%d" % httpd.server_port
    server = Server([args.bin, "--browser", args.browser] + ([] if args.visible else ["--headless"]), timeout=120)
    server.browser = args.browser
    failures = count = 0
    try:
        for place in PLACES:
            for ending in ENDINGS:
                if (only_place and only_place != place) or (only_ending and only_ending != ending):
                    continue
                count += 1
                try:
                    failed = run_cell(server, base, place, ending)
                except Exception as error:  # a cell that cannot run is a failure
                    failed = str(error)[:220]
                failures += bool(failed)
                print("%s %-30s %s" % ("FAIL" if failed else "PASS", place + ":" + ending, failed), flush=True)
    finally:
        server.close()
        httpd.shutdown()
    print("Drag matrix (%s): %d cells, %d failure(s)" % (args.browser, count, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
