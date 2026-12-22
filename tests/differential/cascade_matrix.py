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

The mark compares the declarations of one property. A shorthand and one
of its longhands (`margin: 0` over `margin-top: 40px`) are not compared:
the reply must say so, naming both and pointing to `computed`, and must
not when no such pair is declared. #318 found the pairs told by their
names: `gap` and `row-gap`, `font` and `line-height`, `inset` and `top`
were not noted. Here shorthands whose longhands are named otherwise must
be noted too, asking for the shorthand must keep the longhand's
declaration and its computed value, and two properties named alike that
set nothing in common (`outline` and `outline-offset`) must not be noted.

With `include_inherited` each ancestor's rules are listed with its
distance (the parent is 1). #361 found a grandparent's rule at distance 1
when the parent had none: the ancestors listed were numbered. Here each
rule listed must be at the distance of the ancestor it is written for,
whichever ancestors have no rule, or none of the properties asked for.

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


# Each cell: the style sheet, the properties asked for, the pairs the
# reply must say it did not compare (none: no note), and computed values
# the reply must give.
NOTED = {
    "shorthand-over-longhand": ("#t { margin: 0 } div { margin-top: 40px }", ["margin"], [("margin", "margin-top")],
                                ["margin-top"]),
    "longhand-over-shorthand": ("#t { border-top-width: 3px } div { border: 1px solid }", ["border"],
                                [("border", "border-top-width")], ["border-top-width"]),
    "border-color": ("#t { border-color: blue } div { border-top-color: red }", ["border-color"],
                     [("border-color", "border-top-color")], ["border-top-color"]),
    "inset": ("#t { position: relative; inset: 0 } div { top: 3px }", ["inset"], [("inset", "top")], ["top"]),
    "gap": ("#t { display: grid; gap: 0 } div { row-gap: 5px }", ["gap"], [("gap", "row-gap")], ["row-gap"]),
    "font": ("#t { font: 12px serif } div { line-height: 30px }", ["font"], [("font", "line-height")],
             ["line-height"]),
    "place-items": ("#t { display: grid; place-items: center } div { align-items: end }", ["place-items"],
                    [("place-items", "align-items")], ["align-items"]),
    "columns": ("#t { columns: 2 } div { column-count: 3 }", ["columns"], [("columns", "column-count")],
                ["column-count"]),
    "border-radius": ("#t { border-radius: 2px } div { border-top-left-radius: 9px }", ["border-radius"],
                      [("border-radius", "border-top-left-radius")], ["border-top-left-radius"]),
    "two-pairs": ("#t { margin: 0; display: grid; gap: 0 } div { margin-top: 40px; row-gap: 5px }", ["margin", "gap"],
                  [("margin", "margin-top"), ("gap", "row-gap")], ["margin-top", "row-gap"]),
    "named-alike": ("#t { outline: 1px solid } div { outline-offset: 2px }", ["outline", "outline-offset"], [],
                    ["outline-offset"]),
    "one-property": ("#t { color: %s } div { color: %s }" % (RED, BLUE), ["color"], [], ["color"]),
    "custom-properties": ("#t { --gap: 1px; --gap-wide: 2px; color: var(--gap-wide) }", ["--gap", "--gap-wide"], [],
                          []),
}


# Each cell of inherited rules: the body, the selector and the properties
# asked for, and each rule listed (.a, .b... on an ancestor) with its
# distance (by browser where they differ: Chrome's inspector goes up through
# the slot an element is assigned to, Firefox's to the host).
SHEET = "<style>.a { color: %s } .b { color: %s } .f { font-size: 9px }</style>" % (RED, BLUE)
SHADOWED = (SHEET + "<div class=a><section><div id=h%s>%s</div></section></div><script>document.getElementById('h')"
            ".attachShadow({mode: 'open'}).innerHTML = %r</script>")
INHERITED = {
    "inherited-parent": (SHEET + "<div class=a><section class=b><p id=t>t</p></section></div>", "#t", None,
                         [(1, ".b"), (2, ".a")]),
    "inherited-parent-without-rule": (SHEET + "<div class=a><section><p id=t>t</p></section></div>", "#t", None,
                                      [(2, ".a")]),
    "inherited-gaps": (SHEET + "<div class=a><div><div class=b><span><em><b id=t>t</b></em></span></div></div></div>",
                       "#t", None, [(3, ".b"), (5, ".a")]),
    "inherited-filtered": (SHEET + "<div class=a><section class=f><p id=t>t</p></section></div>", "#t", ["color"],
                           [(2, ".a")]),
    "inherited-shadow-child": (SHADOWED % ("", "", "<b id=t>t</b>"), "#h >>> #t", None, [(3, ".a")]),
    "inherited-shadow-host-rule": (SHADOWED % (" class=b", "", "<i><b id=t>t</b></i>"), "#h >>> #t", None,
                                   [(2, ".b"), (4, ".a")]),
    "inherited-slotted": (SHADOWED % (" class=b", "<p id=t>t</p>", "<i><slot></slot></i>"), "#t", None,
                          {"chrome": [(3, ".b"), (5, ".a")], "firefox": [(1, ".b"), (3, ".a")]}),
    "inherited-iframe": ("<iframe id=f srcdoc=\"%s<div class=a><p><b id=t>t</b></p></div>\"></iframe>" % SHEET,
                         "#f >>> #t", None, [(2, ".a")]),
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
            cell = self.path.strip("/")
            body = page(*CELLS[cell]) if cell in CELLS else page(NOTED.get(cell, ("",))[0], "")
            if cell in INHERITED:
                body = ("<!doctype html><link rel=icon href=data:,>" + INHERITED[cell][0]).encode()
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


def run_noted(server, base, cell):
    _, properties, pairs, computed = NOTED[cell]
    server.call("navigate", {"url": "%s/%s" % (base, cell)})
    reply = server.call("get_css_styles", {"selector": "#t", "properties": properties})
    if reply.is_error:
        return False, reply.short(200)
    note = [line for line in reply.text.splitlines() if line.startswith("Note: `overridden` compares")]
    named = ", ".join("'%s' and '%s'" % pair for pair in pairs)
    noted = note == [] if not pairs else len(note) == 1 and (named + " are not compared with each other") in note[0]
    styles = json.loads(reply.text[reply.text.index("{"):reply.text.rindex("}") + 1])
    missing = [name for name in computed if name not in styles.get("computed", {})]
    return noted and not missing, "note: %s; computed missing: %s" % (note or "none", missing)


def run_inherited(server, base, cell, browser):
    _, selector, properties, wanted = INHERITED[cell]
    wanted = wanted[browser] if isinstance(wanted, dict) else wanted
    server.call("navigate", {"url": "%s/%s" % (base, cell)})
    asked = {"selector": selector, "include_inherited": True}
    reply = server.call("get_css_styles", dict(asked, properties=properties) if properties else asked)
    if reply.is_error:
        return False, reply.short(200)
    styles, _ = json.JSONDecoder().raw_decode(reply.text[reply.text.index("{"):])
    listed = [(group["distance"], rule["selector"]) for group in styles.get("inherited", []) for rule in group["rules"]]
    return listed == wanted, "listed %s, wanted %s" % (listed, wanted)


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
        for cell in list(CELLS) + list(NOTED) + list(INHERITED):
            if args.only and args.only != cell:
                continue
            count += 1
            try:
                if cell in INHERITED:
                    ok, detail = run_inherited(server, base, cell, args.browser)
                else:
                    ok, detail = (run_cell if cell in CELLS else run_noted)(server, base, cell)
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
