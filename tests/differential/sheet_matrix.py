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

Usage (from the repository root):
    python3 -I tests/differential/sheet_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only cell]
Exits 1 when a cell fails.
"""

import argparse
import json
import os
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
ADOPT = ("<script>const sheet = new CSSStyleSheet(); sheet.replaceSync(%s); "
         "document.adoptedStyleSheets = [sheet];</script>" % json.dumps(RED))

# Each cell: its sheets (path: text), the page's head, and the rules that
# match `#t`, each (selector, the path of its sheet, or "page").
CELLS = {
    "one-sheet": ({"/a.css": RED}, "<link rel=stylesheet href=/a.css>", [(".card", "/a.css")]),
    "two-sheets": ({"/a.css": RED, "/b.css": DIV}, "<link rel=stylesheet href=/a.css><link rel=stylesheet href=/b.css>",
                   [(".card", "/a.css"), ("div", "/b.css")]),
    "shared-rule": ({"/a.css": RED, "/b.css": RED + "\n" + DIV},
                    "<link rel=stylesheet href=/a.css><link rel=stylesheet href=/b.css>",
                    [(".card", "/a.css"), (".card", "/b.css"), ("div", "/b.css")]),
    "shared-rule-reversed": ({"/a.css": RED, "/b.css": RED + "\n" + DIV},
                             "<link rel=stylesheet href=/b.css><link rel=stylesheet href=/a.css>",
                             [(".card", "/a.css"), (".card", "/b.css"), ("div", "/b.css")]),
    "identical-sheets": ({"/a.css": RED, "/c.css": RED},
                         "<link rel=stylesheet href=/a.css><link rel=stylesheet href=/c.css>",
                         [(".card", "/a.css"), (".card", "/c.css")]),
    "identical-matches": ({"/a.css": RED + "\n.x { top: 0px; }", "/c.css": RED + "\n.y { top: 0px; }"},
                          "<link rel=stylesheet href=/c.css><link rel=stylesheet href=/a.css>",
                          [(".card", "/a.css"), (".card", "/c.css")]),
    "inline-and-link": ({"/b.css": RED + "\n" + DIV}, "<style>%s</style><link rel=stylesheet href=/b.css>" % RED,
                        [(".card", "page"), (".card", "/b.css"), ("div", "/b.css")]),
    "link-and-inline": ({"/a.css": RED}, "<link rel=stylesheet href=/a.css><style>%s\n%s</style>" % (RED, DIV),
                        [(".card", "/a.css"), (".card", "page"), ("div", "page")]),
    "import": ({"/a.css": "@import '/i.css';\n" + RED, "/i.css": RED + "\n" + DIV},
               "<link rel=stylesheet href=/a.css>", [(".card", "/a.css"), (".card", "/i.css"), ("div", "/i.css")]),
    "constructed": ({"/b.css": RED + "\n" + DIV}, "<link rel=stylesheet href=/b.css>" + ADOPT,
                    [(".card", "page"), (".card", "/b.css"), ("div", "/b.css")]),
    "media": ({"/a.css": "@media screen { %s }" % RED, "/b.css": RED + "\n" + DIV},
              "<link rel=stylesheet href=/a.css><link rel=stylesheet href=/b.css>",
              [(".card", "/a.css"), (".card", "/b.css"), ("div", "/b.css")]),
    "same-sheet-twice": ({"/a.css": RED + "\n" + RED}, "<link rel=stylesheet href=/a.css>",
                         [(".card", "/a.css"), (".card", "/a.css")]),
    "chain": ({"/a.css": RED, "/b.css": RED + "\n" + DIV, "/c.css": DIV + "\n#t { top: 0px; }"},
              "<link rel=stylesheet href=/a.css><link rel=stylesheet href=/b.css><link rel=stylesheet href=/c.css>",
              [(".card", "/a.css"), (".card", "/b.css"), ("div", "/b.css"), ("div", "/c.css"), ("#t", "/c.css")]),
    # A sheet of another origin, which the page cannot read, next to one it can
    "other-origin": ({"/a.css": RED, "/x.css": RED + "\n" + DIV},
                     "<link rel=stylesheet href=/a.css><link rel=stylesheet href=OTHER/x.css>",
                     [(".card", "/a.css"), (".card", "other/x.css"), ("div", "other/x.css")]),
}


# The same server under another origin (set by main).
OTHER = {"origin": None}


def serve():
    """Each cell's page at /<cell>, and its sheets, on 127.0.0.1."""
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            cell, _, path = self.path.lstrip("/").partition("/")
            sheets, head, _ = CELLS.get(cell, ({}, "", []))
            # Each cell's sheets are under its own path
            if path:
                body, kind = sheets.get("/" + path), "text/css"
                body = body and body.replace("@import '/", "@import '/%s/" % cell)
            else:
                head = head.replace("href=/", "href=/%s/" % cell).replace("href=OTHER/", "href=%s/%s/" % (OTHER["origin"], cell))
                body, kind = "<!doctype html><html><head>%s</head><body><div id=t class=card>x</div></body></html>" % head, "text/html"
            if body is None:
                self.send_response(404)
                self.end_headers()
                return
            data = body.encode()
            self.send_response(200)
            self.send_header("Content-Type", kind)
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

    httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    return httpd


def run_cell(server, base, cell):
    wanted = CELLS[cell][2]
    page = "%s/%s" % (base, cell)
    server.call("navigate", {"url": page})
    reply = server.call("get_css_styles", {"selector": "#t"})
    if reply.is_error:
        return False, reply.short(160)
    styles = json.loads(reply.text[reply.text.index("{"):])
    named = [(r.get("selector"), r.get("stylesheet", "")) for r in styles.get("matched", [])
             if r.get("origin") not in ("user-agent", "inline")]
    other = "%s/%s/" % (OTHER["origin"], cell)

    def short(url):
        if url == page:
            return "page"
        if url.startswith(page + "/"):
            return url[len(page):]
        return "other/" + url[len(other):] if url.startswith(other) else url

    shown = Counter((selector, short(url)) for selector, url in named)
    ok = shown == Counter(wanted)
    return ok, "named %s" % sorted(shown.elements())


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
    OTHER["origin"] = "http://localhost:%d" % httpd.server_port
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
            print("%s %-22s %s" % ("PASS" if ok else "FAIL", cell, "" if ok else detail), flush=True)
    finally:
        server.close()
        httpd.shutdown()
    print("Sheet matrix (%s): %d cells, %d failure(s)" % (args.browser, count, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
