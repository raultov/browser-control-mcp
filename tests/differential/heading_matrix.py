"""The level of each heading, and the levels heading-order compares, on
one browser.

snapshot gives a heading `[level=N]`, and audit_page's `heading-order`
(and lighthouse_report's accessibility score, where it weighs 3) lists a
heading that skips a level, by the same script on both browsers
(`headingLevel` in `src/util/outline.rs`). A native heading's level was
its tag's; Firefox 162 computes it with `headingoffset` and
`headingreset` (an `<h1>` in a `<section headingoffset=1>` is a level 2
heading), and heading-order listed a level skipped that was not (#339).
Here the level is the browser's: on Chrome the one its accessibility
tree gives (`Accessibility.getPartialAXTree`; Chrome 158 has no
`headingoffset`), on Firefox the one written in the cell, which Firefox
162 computes (its `:heading()`). Each cell checks the levels snapshot
gives, that heading-order lists exactly the headings that skip a level
by those levels, and that lighthouse_report fails heading-order exactly
then.

Usage (from the repository root):
    python3 -I tests/differential/heading_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only cell]
Exits 1 when a cell fails.
"""

import argparse
import json
import os
import re
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "tests", "compare"))

from mcp_client import Server  # noqa: E402

# Each cell: its body (headings #h0, #h1... in that order) and the levels
# Firefox 162 gives them.
CELLS = {
    "no-offset": ("<h1 id=h0>A</h1><h2 id=h1>B</h2><h4 id=h2>C</h4>", [1, 2, 4]),
    "offset-card": ("<h1 id=h0>A</h1><section headingoffset=1><h1 id=h1>B</h1></section><h3 id=h2>C</h3>", [1, 2, 3]),
    "offset-skip": ("<h1 id=h0>A</h1><section headingoffset=2><h1 id=h1>B</h1></section>", [1, 3]),
    "nested-offsets": ("<h1 id=h0>A</h1><h2 id=h1>B</h2><section headingoffset=1><section headingoffset=1>"
                       "<h1 id=h2>C</h1></section></section>", [1, 2, 3]),
    "reset": ("<h1 id=h0>A</h1><section headingoffset=2><h1 id=h1>B</h1><div headingreset><h2 id=h2>C</h2></div>"
              "</section>", [1, 3, 2]),
    "above-six": ("<h1 id=h0>A</h1><div headingoffset=8><h1 id=h1>B</h1><h6 id=h2>C</h6></div>", [1, 9, 9]),
    "aria-level": ("<h1 id=h0>A</h1><section headingoffset=1><h3 id=h1 aria-level=2>B</h3>"
                   "<div role=heading id=h2>C</div></section>", [1, 2, 2]),
    "invalid-offsets": ("<h1 id=h0>A</h1><section headingoffset=x><h2 id=h1>B</h2></section>"
                        "<section headingoffset=-1><h3 id=h2>C</h3></section>", [1, 2, 3]),
}


def serve():
    """Each cell's page at /<cell> (lighthouse_report loads it anew)."""
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            cell = CELLS.get(self.path.lstrip("/"))
            if cell is None:
                self.send_response(404)
                self.end_headers()
                return
            data = ("<!doctype html><html lang=en><head><title>%s</title><link rel=icon href='data:,'></head>"
                    "<body>%s</body></html>" % (self.path, cell[0])).encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

    httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    return httpd


def call(server, tool, args):
    reply = server.call(tool, args)
    if reply.is_error:
        raise RuntimeError("%s: %s" % (tool, reply.short(160)))
    return reply.text


def chrome_levels(server, count):
    levels = []
    for index in range(count):
        held = call(server, "send_cdp_command", {"method": "Runtime.evaluate", "params": {
            "expression": "document.getElementById('h%d')" % index}})
        target = re.search(r'"objectId":\s*"([^"]+)"', held).group(1)
        text = call(server, "send_cdp_command", {"method": "Accessibility.getPartialAXTree", "params": {
            "objectId": target, "fetchRelatives": False}})
        node = json.loads(text[text.index("{"):])["nodes"][0]
        level = [p["value"]["value"] for p in node.get("properties", []) if p["name"] == "level"]
        levels.append(level[0] if level else None)
    return levels


def skipping(levels):
    """The indexes of the headings that skip a level."""
    return {index for index in range(1, len(levels)) if levels[index] > levels[index - 1] + 1}


def run_cell(server, browser, cell):
    _, firefox = CELLS[cell]
    wanted = chrome_levels(server, len(firefox)) if browser == "chrome" else firefox
    shown = [int(level) for level in re.findall(r"- heading .*?\[level=(\d+)\]", call(server, "snapshot", {}))]
    problems = []
    if shown != wanted:
        problems.append("snapshot gives levels %s, the browser %s" % (shown, wanted))
    text = call(server, "audit_page", {"categories": ["accessibility"]})
    audit = json.loads(text[text.index("{"):])
    listed = {int(e["selector"].lstrip("#h")) for f in audit.get("failed", []) if f.get("id") == "heading-order"
              for e in f.get("elements", [])}
    if listed != skipping(wanted):
        problems.append("heading-order lists %s, wanted %s" % (sorted(listed), sorted(skipping(wanted))))
    text = call(server, "lighthouse_report", {"categories": ["accessibility"]})
    report = json.loads(text[text.index("{"):])
    failed = any(f == "heading-order" or (isinstance(f, dict) and f.get("id") == "heading-order")
                 for f in report.get("failed", []))
    if failed != bool(skipping(wanted)):
        problems.append("lighthouse_report %s heading-order" % ("fails" if failed else "passes"))
    return not problems, "; ".join(problems)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", help="a cell")
    parser.add_argument("--visible", action="store_true")
    args = parser.parse_args()

    command = [args.bin, "--browser", args.browser, "--tool-groups", "all"] + ([] if args.visible else ["--headless"])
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
                call(server, "navigate", {"url": "%s/%s" % (base, cell)})
                ok, detail = run_cell(server, args.browser, cell)
            except Exception as error:  # a cell that cannot run is a failure
                ok, detail = False, str(error)[:220]
            failures += not ok
            print("%s %-18s %s" % ("PASS" if ok else "FAIL", cell, detail), flush=True)
    finally:
        server.close()
        httpd.shutdown()
    print("Heading matrix (%s): %d cells, %d failure(s)" % (args.browser, count, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
