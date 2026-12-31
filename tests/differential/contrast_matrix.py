"""Every place a text's background can be painted, on one browser.

audit_page checks a text's contrast against what is painted under the
middle of its text. The issues about it were found one place at a time:
a layer that is the text's sibling, not its ancestor (#244), then the
black of a wrapper in the shadow root a white text is slotted into (#290),
which the document's hit test names as the shadow host. Here each cell
puts a text over one layer of a colour of its own, wherever that layer is
(an ancestor, a sibling, the shadow root the text is slotted into, a
nested one, the host, the light tree under a text in a shadow root, an
outer shadow root), with a text colour close to it: the audit must list
the text, naming that colour as its background (white when it took the
wrong layer, since the page is white).

An opacity fades a text, the layers under it, or both as one (#445: black
text at `opacity: .3` passed). The `faded/` cells put one on the text, on its
ancestors, on a host, on a layer beside it, and where it does not reach (a
modal dialog, the page's canvas): the audit must name the text's colour and
its background as they are painted, which screenshots gave once.

Usage (from the repository root):
    python3 -I tests/differential/contrast_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only cell]
Exits 1 when a cell fails.
"""

import argparse
import json
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "tests", "compare"))

from mcp_client import Server  # noqa: E402
from siteserver import Site  # noqa: E402

# `shadow(host, html)` attaches an open shadow root to `host`.
HELPERS = "const shadow = (host, html) => { const root = host.attachShadow({mode: 'open'}); " \
          "root.innerHTML = html; return root; };"

TEXT = '<span id=t style="color:{fg}">Text</span>'
LAYER = '<div style="position:absolute;inset:0;background:{bg}"></div>'

# Each cell: the page's body, a setup script, and the background colour
# painted under the text (`{bg}`, the text being `{fg}`), or None for the
# colour each cell gives itself in `MIXED`.
CELLS = {
    "ancestor": ('<div style="background:{bg}">' + TEXT + "</div>", "", "#204060"),
    "sibling-layer": ('<div style="position:relative;height:40px">' + LAYER
                      + '<span id=t style="position:absolute;color:{fg}">Text</span></div>', "", "#402060"),
    "slotted-on-shadow-wrapper": ("<div id=h>" + TEXT + "</div>",
                                  "shadow(h, '<div style=\"background:{bg};padding:8px\"><slot></slot></div>')",
                                  "#000000"),
    "slotted-on-shadow-layer": ("<div id=h>" + TEXT + "</div>",
                                "shadow(h, '<div style=\"position:relative\">" + LAYER.replace('"', '\\"')
                                + "<span style=\"position:relative\"><slot></slot></span></div>')", "#602040"),
    "slotted-through-nested-shadow": ("<div id=h>" + TEXT + "</div>",
                                      "const r = shadow(h, '<div id=g><slot></slot></div>'); "
                                      "shadow(r.getElementById('g'), "
                                      "'<div style=\"background:{bg}\"><slot></slot></div>')", "#206040"),
    "slotted-on-host": ('<div id=h style="background:{bg}">' + TEXT + "</div>",
                        "shadow(h, '<div><slot></slot></div>')", "#604020"),
    "in-shadow-on-own-wrapper": ("<div id=h></div>",
                                 "shadow(h, '<div style=\"background:{bg}\">" + TEXT.replace('"', '\\"')
                                 + "</div>')", "#406020"),
    "in-shadow-on-light-ancestor": ('<div style="background:{bg}"><div id=h></div></div>',
                                    "shadow(h, '" + TEXT.replace('"', '\\"') + "')", "#305070"),
    "in-shadow-on-light-layer": ('<div style="position:relative;height:40px">' + LAYER
                                 + '<div id=h style="position:absolute"></div></div>',
                                 "shadow(h, '" + TEXT.replace('"', '\\"') + "')", "#503070"),
    "in-nested-shadow-on-outer-shadow-layer": (
        "<div id=h></div>",
        "const r = shadow(h, '<div style=\"position:relative;height:40px\">" + LAYER.replace('"', '\\"')
        + "<div id=g style=\"position:absolute\"></div></div>'); "
        "shadow(r.getElementById('g'), '" + TEXT.replace('"', '\\"') + "')", "#705030"),
    "in-shadow-without-pointer-events": ("<div id=h></div>",
                                         "shadow(h, '<div style=\"background:{bg};pointer-events:none\">"
                                         + TEXT.replace('"', '\\"') + "</div>')", "#307050"),
    "slotted-on-translucent-shadow-wrapper": (
        '<div style="background:#000080"><div id=h><span id=t style="color:#4848a8">Text</span></div></div>',
        "shadow(h, '<div style=\"background:rgba(255,255,255,0.25)\"><slot></slot></div>')", None),
}

# The colour a cell paints by mixing layers: a quarter of white over navy.
MIXED = {"slotted-on-translucent-shadow-wrapper": "#4040a0"}


def text(colour, more=""):
    return '<span id=t style="color:%s;%s">Text</span>' % (colour, more)


def over_layer(layer, content):
    return ('<div style="position:relative;height:40px"><div style="position:absolute;inset:0;%s"></div>'
            '<span style="position:absolute">%s</span></div>' % (layer, content))


# Each cell: the page's body, a setup script, and the text's colour and its
# background as they are painted, or None for a text nobody sees.
FADED = {
    "faded/text": (text("#000", "opacity:.3"), "", "#b3b3b3 on #ffffff"),
    "faded/ancestor": ('<div style="opacity:.3">' + text("#000") + "</div>", "", "#b3b3b3 on #ffffff"),
    "faded/nested": ('<div style="opacity:.6"><div style="opacity:.5">' + text("#000") + "</div></div>", "",
                     "#b3b3b3 on #ffffff"),
    "faded/panel": ('<div style="opacity:.25;background:#000">' + text("#fff") + "</div>", "", "#ffffff on #bfbfbf"),
    "faded/panel-on-colour": ('<div style="background:#804020"><div style="opacity:.5;background:#000">'
                              + text("#404040") + "</div></div>", "", "#604030 on #402010"),
    "faded/translucent-panel": ('<div style="opacity:.5;background:rgba(0,0,0,.5)">' + text("#404040") + "</div>", "",
                                "#a0a0a0 on #bfbfbf"),
    "faded/no-pointer-events": ('<div style="opacity:.5;pointer-events:none;background:#000">' + text("#555")
                                + "</div>", "", "#aaaaaa on #808080"),
    "faded/host": ('<div id=h style="opacity:.3"></div>', "shadow(h, '" + text("#000") + "')", "#b3b3b3 on #ffffff"),
    "faded/slotted": ("<div id=h>" + text("#000") + "</div>",
                      "shadow(h, '<div style=\"opacity:.3\"><slot></slot></div>')", "#b3b3b3 on #ffffff"),
    "faded/layer": (over_layer("background:#000;opacity:.5", text("#888")), "", "#888888 on #808080"),
    "faded/layer-unseen": (over_layer("background:#000;opacity:0", text("#c0c0c0")), "", "#c0c0c0 on #ffffff"),
    "faded/text-and-layer": ('<div style="opacity:.5">' + over_layer("background:#0000ff", text("#2020ff"))
                             + "</div>", "", "#9090ff on #8080ff"),
    "faded/not-a-modal": ('<div style="opacity:.3"><dialog id=d style="background:#204060">' + text("#385878")
                          + "</dialog></div>", "d.showModal()", "#385878 on #204060"),
    "faded/not-a-popover": ('<div style="opacity:.3"><div popover id=d style="background:#204060">'
                            + text("#385878") + "</div></div>", "d.showPopover()", "#385878 on #204060"),
    "faded/not-the-canvas": (text("#fff"), "document.body.style.cssText = 'background:#204060;opacity:.5'",
                             "#90a0b0 on #204060"),
    "faded/body": (text("#fff"), "document.documentElement.style.background = '#fff'; "
                                 "document.body.style.cssText = 'background:#204060;opacity:.5'",
                   "#ffffff on #90a0b0"),
    "faded/unseen": ('<div style="opacity:0">' + text("#ccc") + "</div>", "", None),
}


def near(colour):
    """A text colour a little lighter than `colour`: too little contrast."""
    channels = [int(colour[i:i + 2], 16) for i in (1, 3, 5)]
    return "#" + "".join("%02x" % min(255, c + 24) for c in channels)


def evaluate(server, expression):
    reply = server.call("evaluate_js", {"expression": expression})
    if reply.is_error:
        raise RuntimeError("evaluate_js: " + reply.short(160))
    return json.loads(reply.text)["value"]


def colours_named(server):
    """The colours the audit names for the text `#t`, `TEXT on BACKGROUND`, or what it said."""
    reply = server.call("audit_page", {"categories": ["accessibility"]})
    if reply.is_error:
        raise RuntimeError("audit_page: " + reply.short(160))
    report = json.loads(reply.text[reply.text.index("{"):])
    for check in report.get("failed", []):
        for element in check.get("elements", []) if check.get("id") == "color-contrast" else []:
            if 'id="t"' in element.get("snippet", ""):
                detail = element.get("detail", "")
                return detail.split("(")[1].split(",")[0] if " on " in detail else detail
    return NOT_LISTED


NOT_LISTED = "not listed"


def cells():
    """Each cell: its name, its page's body and setup script, and what the audit must name."""
    for name, (body, setup, colour) in CELLS.items():
        fill = {"bg": colour or "", "fg": near(colour) if colour else ""}
        yield name, body.format(**fill), setup.format(**fill), " on " + (colour or MIXED[name])
    for name, (body, setup, colours) in FADED.items():
        yield name, body, setup, colours or NOT_LISTED


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", help="a cell")
    parser.add_argument("--visible", action="store_true")
    args = parser.parse_args()

    command = [args.bin, "--browser", args.browser, "--tool-groups", "perf"] + ([] if args.visible else ["--headless"])
    site = Site()
    server = Server(command, timeout=120)
    failures = count = 0
    try:
        for name, body, setup, wanted in cells():
            if args.only and args.only != name:
                continue
            count += 1
            try:
                server.call("navigate", {"url": site.url("/basic.html")})
                evaluate(server, "document.body.innerHTML = %s; %s %s; 1"
                         % (json.dumps(body), HELPERS, setup))
                got = colours_named(server)
                ok, detail = got.endswith(wanted), "named %s, painted %s" % (got, wanted)
            except Exception as error:  # a cell that cannot run is a failure
                ok, detail = False, str(error)[:220]
            failures += not ok
            print("%s %-40s %s" % ("PASS" if ok else "FAIL", name, "" if ok else detail), flush=True)
    finally:
        server.close()
        site.stop()
    print("Contrast matrix (%s): %d cells, %d failure(s)" % (args.browser, count, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
