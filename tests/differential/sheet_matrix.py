"""Which stylesheet get_css_styles names for each rule, on one browser.

get_css_styles lists the rules matching an element, each with the sheet it
comes from. Chrome names it; Firefox 159 names a rule's sheet only by an
id of its own, so the server finds that sheet in the page by the rules it
holds. #86 found it by one rule of each sheet, and #332 found a sheet
named after another that held the same rule: every rule of the second
sheet took the first one's URL. Here each way two sheets can hold the
same rules (a shared rule, in either order, identical sheets, an inline
`<style>`, an `@import`ed sheet, a constructed sheet, `@media`, a chain of
three) must have every rule named by the sheet that holds it, with the
URL of the page for a sheet that has none.

Each rule's `line_number` and `column_number` must also be where it is
written in its sheet's source (the file, or the `<style>` element's text),
and be left out for a rule that is written nowhere: #336 found Firefox
giving a rule the page added with `insertRule` the position of the
sheet's first rule. A rule the page added, moved or changed through the
CSSOM (`insertRule`, `deleteRule`, its `style`) has none, and neither does
a constructed sheet's. A rule can be in another root than its element: a
`:host` one in the element's shadow root, a `::slotted` one in that of its
slot, a `::part` one outside its host (#413: Firefox's were named the
page's). Firefox does not tell which rules of a sheet the
page changed are still those of its source, so it gives none for any rule
of such a sheet (`{"chrome": ..., "firefox": None}`).

Each cell runs again with its page in a frame of another origin
(`fN >>> #t`), which Chrome reads in a session of its own and Firefox
through a target of its own: every such call failed with "DOM agent needs to
be enabled first" on Chrome, and with "Element not found" on Firefox (#379).
`FRAMES` holds the ways a frame is inside others.

Usage (from the repository root):
    python3 -I tests/differential/sheet_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only cell]
Exits 1 when a cell fails.
"""

import argparse
import json
import os
import re
import sys
import threading
from collections import Counter
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "tests", "compare"))

from mcp_client import Server  # noqa: E402

RED = ".card { color: red; }"
DIV = "div { margin: 0px; }"
MARGIN = ".card { margin: 0px; }"
ADOPT = ("<script>const sheet = new CSSStyleSheet(); sheet.replaceSync(%s); "
         "document.adoptedStyleSheets = [sheet];</script>" % json.dumps(RED))
# A sheet whose second rule matches, and a script that changes it
TWO = ".x { top: 0px; }\n" + MARGIN
INSERT = "document.styleSheets[0].insertRule(%s, %d)"
# The position of a rule of a sheet the page changed: Firefox gives none
CHANGED = {"chrome": (1, 0), "firefox": None}


# A shadow root on `host`, holding `html`.
ROOT_OF = "%s.attachShadow({mode: 'open'}).innerHTML = %s;"
# Puts the element `#t` in a new host `h`.
HOSTED = "const el = t, h = document.createElement('x-h'); h.id = 'h'; el.replaceWith(h); h.append(el); "


def cell(sheets, head, rules, script="", at="#t"):
    """A cell: its sheets (path: text), the page's head, the rules that
    match the element `at`, each (selector, the path of its sheet or
    "page", its position (line, column) or None), and a script the body
    runs."""
    return sheets, head, rules, script, at


CELLS = {
    "one-sheet": cell({"/a.css": RED}, "<link rel=stylesheet href=/a.css>", [(".card", "/a.css", (0, 0))]),
    "two-sheets": cell({"/a.css": RED, "/b.css": DIV}, "<link rel=stylesheet href=/a.css><link rel=stylesheet href=/b.css>",
                       [(".card", "/a.css", (0, 0)), ("div", "/b.css", (0, 0))]),
    "shared-rule": cell({"/a.css": RED, "/b.css": RED + "\n" + DIV},
                        "<link rel=stylesheet href=/a.css><link rel=stylesheet href=/b.css>",
                        [(".card", "/a.css", (0, 0)), (".card", "/b.css", (0, 0)), ("div", "/b.css", (1, 0))]),
    "shared-rule-reversed": cell({"/a.css": RED, "/b.css": RED + "\n" + DIV},
                                 "<link rel=stylesheet href=/b.css><link rel=stylesheet href=/a.css>",
                                 [(".card", "/a.css", (0, 0)), (".card", "/b.css", (0, 0)), ("div", "/b.css", (1, 0))]),
    "identical-sheets": cell({"/a.css": RED, "/c.css": RED},
                             "<link rel=stylesheet href=/a.css><link rel=stylesheet href=/c.css>",
                             [(".card", "/a.css", (0, 0)), (".card", "/c.css", (0, 0))]),
    "identical-matches": cell({"/a.css": RED + "\n.x { top: 0px; }", "/c.css": RED + "\n.y { top: 0px; }"},
                              "<link rel=stylesheet href=/c.css><link rel=stylesheet href=/a.css>",
                              [(".card", "/a.css", (0, 0)), (".card", "/c.css", (0, 0))]),
    "inline-and-link": cell({"/b.css": RED + "\n" + DIV}, "<style>%s</style><link rel=stylesheet href=/b.css>" % RED,
                            [(".card", "page", (0, 0)), (".card", "/b.css", (0, 0)), ("div", "/b.css", (1, 0))]),
    "link-and-inline": cell({"/a.css": RED}, "<link rel=stylesheet href=/a.css><style>%s\n%s</style>" % (RED, DIV),
                            [(".card", "/a.css", (0, 0)), (".card", "page", (0, 0)), ("div", "page", (1, 0))]),
    "import": cell({"/a.css": "@import '/i.css';\n" + RED, "/i.css": RED + "\n" + DIV},
                   "<link rel=stylesheet href=/a.css>",
                   [(".card", "/a.css", (1, 0)), (".card", "/i.css", (0, 0)), ("div", "/i.css", (1, 0))]),
    "constructed": cell({"/b.css": RED + "\n" + DIV}, "<link rel=stylesheet href=/b.css>" + ADOPT,
                        [(".card", "page", None), (".card", "/b.css", (0, 0)), ("div", "/b.css", (1, 0))]),
    "media": cell({"/a.css": "@media screen { %s }" % RED, "/b.css": RED + "\n" + DIV},
                  "<link rel=stylesheet href=/a.css><link rel=stylesheet href=/b.css>",
                  [(".card", "/a.css", (0, 16)), (".card", "/b.css", (0, 0)), ("div", "/b.css", (1, 0))]),
    "same-sheet-twice": cell({"/a.css": RED + "\n" + RED}, "<link rel=stylesheet href=/a.css>",
                             [(".card", "/a.css", (0, 0)), (".card", "/a.css", (1, 0))]),
    "chain": cell({"/a.css": RED, "/b.css": RED + "\n" + DIV, "/c.css": DIV + "\n#t { top: 0px; }"},
                  "<link rel=stylesheet href=/a.css><link rel=stylesheet href=/b.css><link rel=stylesheet href=/c.css>",
                  [(".card", "/a.css", (0, 0)), (".card", "/b.css", (0, 0)), ("div", "/b.css", (1, 0)),
                   ("div", "/c.css", (0, 0)), ("#t", "/c.css", (1, 0))]),
    # A sheet of another origin, which the page cannot read, next to one it can
    "other-origin": cell({"/a.css": RED, "/x.css": RED + "\n" + DIV},
                         "<link rel=stylesheet href=/a.css><link rel=stylesheet href=OTHER/x.css>",
                         [(".card", "/a.css", (0, 0)), (".card", "other/x.css", (0, 0)), ("div", "other/x.css", (1, 0))]),
    # Rules the page's script adds or changes (#336)
    "inserted": cell({"/a.css": TWO}, "<link rel=stylesheet href=/a.css>",
                     [(".card", "/a.css", None), (".card", "/a.css", CHANGED)], INSERT % (json.dumps(RED), 0)),
    "inserted-last": cell({"/a.css": TWO}, "<link rel=stylesheet href=/a.css>",
                          [(".card", "/a.css", None), (".card", "/a.css", CHANGED)], INSERT % (json.dumps(RED), 2)),
    "inserted-lines": cell({"/a.css": TWO}, "<link rel=stylesheet href=/a.css>",
                           [(".card", "/a.css", None), (".card", "/a.css", CHANGED)],
                           INSERT % (json.dumps("\n\n  .card {\n  color: red; }"), 0)),
    "inserted-media": cell({"/a.css": TWO}, "<link rel=stylesheet href=/a.css>",
                           [(".card", "/a.css", None), (".card", "/a.css", CHANGED)],
                           INSERT % (json.dumps("@media all { %s }" % RED), 0)),
    "inserted-in-group": cell({"/a.css": ".x { top: 0px; }\n@media screen { %s }" % MARGIN}, "<link rel=stylesheet href=/a.css>",
                              [(".card", "/a.css", None), (".card", "/a.css", {"chrome": (1, 16), "firefox": None})],
                              "document.styleSheets[0].cssRules[1].insertRule(%s, 0)" % json.dumps(RED)),
    "deleted": cell({"/a.css": TWO}, "<link rel=stylesheet href=/a.css>", [(".card", "/a.css", CHANGED)],
                    "document.styleSheets[0].deleteRule(0)"),
    "declaration-set": cell({"/a.css": TWO}, "<link rel=stylesheet href=/a.css>", [(".card", "/a.css", None)],
                            "document.styleSheets[0].cssRules[1].style.color = 'red'"),
    "inline-inserted": cell({}, "<style>\n%s</style>" % MARGIN, [(".card", "page", None), (".card", "page", None)],
                            INSERT % (json.dumps(RED), 0)),
    "inline-text-set": cell({}, "<style>.x { top: 0px; }</style>", [(".card", "page", (1, 0))],
                            "document.querySelector('style').textContent = %s" % json.dumps("\n" + RED)),
    "constructed-inserted": cell({}, "", [(".card", "page", None), (".card", "page", None)],
                                 "const sheet = new CSSStyleSheet(); sheet.replaceSync(%s); sheet.insertRule(%s, 0); "
                                 "document.adoptedStyleSheets = [sheet];" % (json.dumps("\n" + MARGIN), json.dumps(RED))),
    # Rules in another root than the element's (#413)
    "host-rule": cell({"/a.css": RED, "/h.css": "span { top: 0px; }\n:host { margin: 0px; }"}, "<link rel=stylesheet href=/a.css>",
                      [(".card", "/a.css", (0, 0)), (":host", "/h.css", (1, 0))],
                      ROOT_OF % ("t", "'<link rel=stylesheet href=/h.css><span></span>'")),
    "host-rule-inline": cell({"/a.css": RED}, "<link rel=stylesheet href=/a.css>",
                             [(".card", "/a.css", (0, 0)), (":host", "page", (0, 0))],
                             ROOT_OF % ("t", "'<style>:host { margin: 0px; }</style>'")),
    "host-rule-twice": cell({"/h.css": ":host { margin: 0px; }", "/i.css": ":host { margin: 0px; }\n:host { top: 0px; }"}, "",
                            [(":host", "/h.css", (0, 0)), (":host", "/i.css", (0, 0)), (":host", "/i.css", (1, 0))],
                            ROOT_OF % ("t", "'<link rel=stylesheet href=/i.css><link rel=stylesheet href=/h.css>'")),
    "slotted-rule": cell({"/a.css": RED, "/s.css": "::slotted(.card) { margin: 0px; }"}, "<link rel=stylesheet href=/a.css>",
                         [(".card", "/a.css", (0, 0)), ("::slotted(.card)", "/s.css", (0, 0))],
                         HOSTED + ROOT_OF % ("h", "'<link rel=stylesheet href=/s.css><slot></slot>'")),
    "slotted-in-a-slot": cell({"/s.css": "::slotted(.card) { margin: 0px; }", "/u.css": "::slotted(.card) { margin: 0px; }"}, "",
                              [("::slotted(.card)", "/s.css", (0, 0)), ("::slotted(.card)", "/u.css", (0, 0))],
                              HOSTED + ROOT_OF % ("h", "'<link rel=stylesheet href=/s.css><x-i id=i><slot></slot></x-i>'")
                              + ROOT_OF % ("h.shadowRoot.getElementById('i')", "'<link rel=stylesheet href=/u.css><slot></slot>'")),
    "part-rule": cell({"/a.css": "x-h::part(p) { margin: 0px; }", "/p.css": "\nb { top: 0px; }"}, "<link rel=stylesheet href=/a.css>",
                      [("x-h::part(p)", "/a.css", (0, 0)), ("b", "/p.css", (1, 0))],
                      HOSTED + ROOT_OF % ("h", "'<link rel=stylesheet href=/p.css><b id=p part=p>x</b>'"), "#h >>> #p"),
    "part-rule-between": cell({"/m.css": "x-i::part(p) { margin: 0px; }"}, "", [("x-i::part(p)", "/m.css", (0, 0))],
                              HOSTED + ROOT_OF % ("h", "'<link rel=stylesheet href=/m.css><x-i id=i></x-i>'")
                              + ROOT_OF % ("h.shadowRoot.getElementById('i')", "'<b id=p part=p>x</b>'"), "#h >>> #i >>> #p"),
}


# Where the framed page is, in a page of http://127.0.0.1 (the frames down
# to it): in one frame of another host, of another port of the same host
# (one process on both browsers), in a frame of another origin inside
# another, through a same-origin iframe, and in a same-origin iframe of a
# frame of another origin, whose elements are the frame's by `iframe >>> #t`.
FRAMES = {
    "another-host": ["host"],
    "another-port": ["port"],
    "nested": ["host", "back"],
    "nested-same-host": ["host", "port"],
    "through-a-same-origin-iframe": ["same", "host"],
    "its-own-iframe": ["host", "same"],
}

# The same server under another origin (set by main), and on another port.
OTHER = {"origin": None, "port": None}


def serve():
    """Each cell's page at /<cell>, and its sheets, on 127.0.0.1."""
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            cell, _, path = self.path.lstrip("/").partition("/")
            if cell == "framing":
                return self.answer("<!doctype html><iframe src='http://127.0.0.1:%d/%s'></iframe>"
                                   % (self.server.server_port, path), "text/html")
            if cell == "frames":  # /frames/<kind>/<kind>/.../<cell>
                kind, _, rest = path.partition("/")
                if kind not in ("host", "port", "back", "same"):
                    self.path = "/" + path
                    return self.do_GET()
                here = "http://" + self.headers["Host"]
                origin = {"host": OTHER["origin"], "port": OTHER["port"], "same": here,
                          "back": "http://127.0.0.1:%d" % self.server.server_port}[kind]
                return self.answer("<!doctype html><iframe src='%s/frames/%s'></iframe>" % (origin, rest), "text/html")
            sheets, head, _, script, _ = CELLS.get(cell, ({}, "", [], "", ""))
            # Each cell's sheets are under its own path
            if path:
                body, kind = sheets.get("/" + path), "text/css"
                body = body and body.replace("@import '/", "@import '/%s/" % cell)
            else:
                own = lambda text: text.replace("href=/", "href=/%s/" % cell)
                head, script = own(head).replace("href=OTHER/", "href=%s/%s/" % (OTHER["origin"], cell)), own(script)
                body, kind = ("<!doctype html><html><head>%s</head><body><div id=t class=card>x</div><script>%s</script></body></html>"
                              % (head, script)), "text/html"
            if body is None:
                self.send_response(404)
                self.end_headers()
                return
            self.answer(body, kind)

        def answer(self, body, kind):
            data = body.encode()
            self.send_response(200)
            self.send_header("Content-Type", kind)
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

    httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    return httpd


def run_cell(server, base, cell, browser, framed):
    wanted = [(selector, sheet, position.get(browser) if isinstance(position, dict) else position)
              for selector, sheet, position in CELLS[cell][2]]
    page = "%s/%s" % (base, cell)
    selector = CELLS[cell][4]
    if framed:
        server.call("navigate", {"url": "%s/framing/%s" % (OTHER["origin"], cell)})
        frame = re.search(r"\[frame=(f\d+)\]", server.call("snapshot", {}).text)
        if not frame:
            return False, "the snapshot names no frame"
        selector = "%s >>> %s" % (frame.group(1), selector)
    else:
        server.call("navigate", {"url": page})
    reply = server.call("get_css_styles", {"selector": selector})
    if reply.is_error:
        return False, reply.short(160)
    styles = json.loads(reply.text[reply.text.index("{"):])
    named = [(r.get("selector"), r.get("stylesheet", ""), r.get("line_number"), r.get("column_number"))
             for r in styles.get("matched", []) if r.get("origin") not in ("user-agent", "inline-style")]
    other = "%s/%s/" % (OTHER["origin"], cell)

    def short(url):
        if url == page:
            return "page"
        if url.startswith(page + "/"):
            return url[len(page):]
        return "other/" + url[len(other):] if url.startswith(other) else url

    def position(line, column):
        return None if line is None and column is None else (line, column)

    shown = Counter((selector, short(url), position(line, column)) for selector, url, line, column in named)
    ok = shown == Counter(wanted)
    return ok, "named %s, wanted %s" % (sorted(shown.elements(), key=str), sorted(wanted, key=str))


def run_frames(server, base, way):
    """The element of the innermost frame has the rule and the colour its
    page's sheet gives it, and a selector that names nothing there says so."""
    server.call("navigate", {"url": "%s/frames/%s/one-sheet" % (base, "/".join(FRAMES[way]))})
    lines = []
    for _ in range(50):
        lines = server.call("snapshot", {}).text.splitlines()
        if any("text: x" in line or '"x"' in line for line in lines):
            break
    frames = [m.group(1) for m in (re.search(r"\[frame=(f\d+)\]", line) for line in lines) if m]
    if not frames:
        return False, "the snapshot names no frame: %s" % lines
    inside = "iframe >>> #t" if FRAMES[way][-1] == "same" else "#t"
    selector = "%s >>> %s" % (frames[-1], inside)
    reply = server.call("get_css_styles", {"selector": selector, "include_inherited": True})
    if reply.is_error:
        return False, reply.short(200)
    styles = json.loads(reply.text[reply.text.index("{"):])
    named = [(r["selector"], r["stylesheet"].rpartition("/")[2]) for r in styles["matched"]]
    if named != [(".card", "a.css")] or styles.get("computed", {}).get("color") != "rgb(255, 0, 0)":
        return False, "%s: %s" % (selector, reply.text[:300])
    gone = server.call("get_css_styles", {"selector": "%s >>> #none" % frames[-1]})
    ok = gone.is_error and gone.text.startswith("Element not found: %s >>> #none" % frames[-1])
    return ok, "a selector that names nothing: %s" % gone.short(200)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", help="a cell")
    parser.add_argument("--visible", action="store_true")
    args = parser.parse_args()

    command = [args.bin, "--browser", args.browser] + ([] if args.visible else ["--headless"])
    httpd = serve()
    base = "http://127.0.0.1:%d" % httpd.server_port
    beside = serve()
    OTHER["origin"] = "http://localhost:%d" % httpd.server_port
    OTHER["port"] = "http://127.0.0.1:%d" % beside.server_port
    server = Server(command, timeout=120)
    failures = count = 0
    try:
        cells = [(cell + (" (in a frame)" if framed else ""), run_cell, (cell, args.browser, framed))
                 for framed in (False, True) for cell in CELLS]
        cells += [(way, run_frames, (way,)) for way in FRAMES]
        for name, run, of in cells:
            if args.only and args.only != of[0]:
                continue
            count += 1
            try:
                ok, detail = run(server, base, *of)
            except Exception as error:  # a cell that cannot run is a failure
                ok, detail = False, str(error)[:220]
            failures += not ok
            print("%s %-34s %s" % ("PASS" if ok else "FAIL", name, "" if ok else detail), flush=True)
    finally:
        server.close()
        httpd.shutdown()
        beside.shutdown()
    print("Sheet matrix (%s): %d cells, %d failure(s)" % (args.browser, count, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
