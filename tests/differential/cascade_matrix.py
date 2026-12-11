"""Which declaration get_css_styles marks applied, on one browser.

get_css_styles lists the rules matching an element and marks each
declaration a declaration of higher priority beats `overridden`. Neither
browser marks them: the server works the cascade out. #308 found the
applied `!important` declaration of an earlier `@layer` marked
overridden (layers rank the other way round for `!important` ones). Here
each way the cascade orders two declarations of `color` (specificity,
layers, nested and anonymous layers, `!important`, the `style` attribute,
two declarations in one rule) must leave exactly one declaration of
`color` not overridden: the one whose value the browser computed.

Usage (from the repository root):
    python3 -I tests/differential/cascade_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only cell]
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

RED, BLUE, GREEN = "rgb(255, 0, 0)", "rgb(0, 0, 255)", "rgb(0, 128, 0)"

# Each cell: the style sheet, and the `style` attribute of #t.
CELLS = {
    "specificity": ("#t { color: %s } div { color: %s }" % (RED, BLUE), ""),
    "later-layer": ("@layer a, b; @layer a { #t { color: %s } } @layer b { div { color: %s } }" % (RED, BLUE), ""),
    "unlayered-over-layer": ("@layer a { #t { color: %s } } div { color: %s }" % (RED, BLUE), ""),
    "important-earlier-layer": ("@layer base, theme; @layer base { #t { color: %s !important } }"
                                " @layer theme { #t { color: %s !important } }" % (RED, BLUE), ""),
    "important-layer-over-unlayered": ("@layer a { div { color: %s !important } } #t { color: %s !important }"
                                       % (RED, BLUE), ""),
    "important-over-attribute": ("div { color: %s !important }" % RED, "color: %s" % GREEN),
    "important-attribute": ("@layer a { #t { color: %s !important } }" % RED, "color: %s !important" % GREEN),
    "nested-layer": ("@layer a { @layer x { div { color: %s !important } } } @layer b { #t { color: %s !important } }"
                     % (RED, BLUE), ""),
    "anonymous-layer": ("@layer { div { color: %s !important } } @layer b { #t { color: %s !important } }"
                        % (RED, BLUE), ""),
    "twice-in-a-rule": ("#t { color: %s; color: %s }" % (RED, BLUE), ""),
}


def page(sheet, attribute):
    style = ' style="%s"' % attribute if attribute else ""
    return ("<!doctype html><html><head><link rel=icon href=data:,><style>%s</style></head>"
            "<body><div id=t%s>T</div></body></html>" % (sheet, style)).encode()


def serve():
    """Each cell's page at /<cell>, on 127.0.0.1 and a free port."""
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            body = page(*CELLS.get(self.path.strip("/"), ("", "")))
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    return httpd


def run_cell(server, base, cell):
    server.call("navigate", {"url": "%s/%s" % (base, cell)})
    reply = server.call("get_css_styles", {"selector": "#t", "properties": ["color"]})
    if reply.is_error:
        return False, reply.short(200)
    styles = json.loads(reply.text[reply.text.index("{"):])
    computed = styles.get("computed", {}).get("color")
    applied = [d["value"] for rule in styles["matched"] for d in rule["declarations"]
               if d["name"] == "color" and not d.get("overridden")]
    return applied == [computed], "computed %s; not overridden: %s" % (computed, applied)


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
            print("%s %-32s %s" % ("PASS" if ok else "FAIL", cell, "" if ok else detail), flush=True)
    finally:
        server.close()
        httpd.shutdown()
    print("Cascade matrix (%s): %d cells, %d failure(s)" % (args.browser, count, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
