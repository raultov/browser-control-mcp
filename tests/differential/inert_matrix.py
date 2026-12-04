"""Every way a page makes elements inert, on one browser.

snapshot leaves out what the page made inert: an `inert` subtree, and
everything outside an open modal `<dialog>`. The issues about it were
found one place at a time: the background of a modal dialog listed (#40),
then a modal dialog in a shadow root, and `inert` on the body (#267). Here
the browser is the oracle: an inert element cannot take the focus, so a
button must be listed exactly when `focus()` gives it the focus, and gives
it to each `<iframe>` it is in (the content of an inert `<iframe>` still
takes the focus from a script, but nothing reaches it), wherever
the modal dialog or the `inert` attribute is (the document, an open shadow
root, a nested one, a slot, a same-origin iframe, the iframe element, the
body or the root element), for the page and for a `selector` scope.

Usage (from the repository root):
    python3 -I tests/differential/inert_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only cell]
Exits 1 when a cell fails.
"""

import argparse
import json
import os
import re
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "tests", "compare"))

from mcp_client import Server  # noqa: E402
from siteserver import Site  # noqa: E402

# Helpers each cell's setup may call: `shadow(host, html)` attaches an open
# shadow root, `frame(html)` appends a same-origin iframe (its document
# written at once) and returns it.
HELPERS = """
const shadow = (host, html) => { const root = host.attachShadow({mode: 'open'}); root.innerHTML = html; return root; };
const frame = html => { const f = document.createElement('iframe'); f.id = 'f'; document.body.append(f);
  f.contentDocument.body.innerHTML = html; return f; };
"""

# Each cell: the page's body, a setup script, and the snapshot's selector
# (None: the page) with the oracle's scope (a JavaScript expression).
CELLS = {
    "modal": ("<button>Out</button><dialog id=d><button>In</button></dialog>",
              "d.showModal()", None),
    "modal-in-shadow": ("<button>Out</button><div id=h></div>",
                        "shadow(h, '<dialog><button>In</button></dialog>').querySelector('dialog').showModal()", None),
    "modal-in-nested-shadow": ("<button>Out</button><div id=h></div>",
                               "const r = shadow(h, '<button>Mid</button><div id=g></div>'); "
                               "shadow(r.getElementById('g'), '<dialog><button>In</button></dialog>')"
                               ".querySelector('dialog').showModal()", None),
    "modal-slotted": ("<button>Out</button><div id=h><button>Slotted</button></div>",
                      "shadow(h, '<dialog><slot></slot><button>In</button></dialog>').querySelector('dialog').showModal()",
                      None),
    "modal-in-iframe": ("<button>Out</button>",
                        "const f = frame('<button>FrameOut</button><dialog><button>In</button></dialog>'); "
                        "f.contentDocument.querySelector('dialog').showModal()", None),
    "modal-outside-iframe": ("<dialog id=d><button>In</button></dialog>",
                             "frame('<button>Framed</button>'); d.showModal()", None),
    "inert-body": ("<button>A</button><div id=h></div>", "shadow(h, '<button>B</button>'); document.body.inert = true",
                   None),
    "inert-html": ("<button>A</button>", "document.documentElement.inert = true", None),
    "inert-div": ("<div inert><button>A</button></div><button>B</button>", "", None),
    "inert-shadow-host": ("<div id=h inert></div><button>B</button>", "shadow(h, '<button>A</button>')", None),
    "inert-in-shadow": ("<div id=h></div><button>B</button>",
                        "shadow(h, '<div inert><button>A</button></div><button>C</button>')", None),
    "inert-iframe": ("<button>B</button>", "frame('<button>A</button>').inert = true", None),
    "scope-in-inert": ("<div inert><div id=inside><button>A</button></div></div><button>B</button>", "",
                       ("#inside", "document.getElementById('inside')")),
    "scope-outside-modal": ("<div id=side><button>Out</button></div><dialog id=d><button>In</button></dialog>",
                            "d.showModal()", ("#side", "document.getElementById('side')")),
    "scope-in-inert-iframe": ("<button>B</button>",
                              "const f = frame('<div id=inner><button>A</button></div>'); f.inert = true",
                              ("#f >>> #inner", "document.getElementById('f').contentDocument.getElementById('inner')")),
    "scope-in-shadow-modal": ("<div id=h></div>",
                              "shadow(h, '<div id=side><button>Out</button></div><dialog><button>In</button></dialog>')"
                              ".querySelector('dialog').showModal()",
                              ("#h >>> #side", "h.shadowRoot.getElementById('side')")),
}

# The buttons that take the focus, within `scope` (null: everywhere).
ORACLE = """(() => {
  const scope = %s, all = [];
  const collect = root => { for (const el of root.querySelectorAll('*')) {
    if (el.tagName === 'BUTTON') all.push(el);
    if (el.shadowRoot) collect(el.shadowRoot);
    if (el.tagName === 'IFRAME' && el.contentDocument) collect(el.contentDocument); } };
  collect(document);
  const up = n => { if (n.assignedSlot) return n.assignedSlot; const p = n.parentNode; if (!p) return null;
    if (p.nodeType === 11) return p.host; return p.nodeType === 9 ? p.defaultView.frameElement : p; };
  const inside = el => { for (let n = el; n; n = up(n)) if (n === scope) return true; return false; };
  const focusable = el => { const root = el.getRootNode(); if (root.activeElement) root.activeElement.blur();
    el.focus(); const ok = root.activeElement === el; el.blur(); return ok; };
  const frames = el => { const out = []; for (let w = el.ownerDocument.defaultView; w.frameElement; w = w.parent) out.unshift(w.frameElement); return out; };
  const reached = b => frames(b).every(focusable) && focusable(b);
  return JSON.stringify(all.filter(b => !scope || inside(b)).filter(reached).map(b => b.textContent.trim()).sort());
})()"""


def evaluate(server, expression):
    reply = server.call("evaluate_js", {"expression": expression})
    if reply.is_error:
        raise RuntimeError("evaluate_js: " + reply.short(160))
    return json.loads(reply.text)["value"]


def listed(server, selector):
    """The names of the buttons the snapshot lists."""
    reply = server.call("snapshot", {"selector": selector} if selector else {})
    if reply.is_error:
        raise RuntimeError("snapshot: " + reply.short(160))
    return sorted(re.findall(r'- button "([^"]*)"', reply.text))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", help="a cell")
    parser.add_argument("--visible", action="store_true")
    args = parser.parse_args()

    command = [args.bin, "--browser", args.browser] + ([] if args.visible else ["--headless"])
    site = Site()
    server = Server(command, timeout=120)
    failures = count = 0
    try:
        for name, (body, setup, scoped) in CELLS.items():
            if args.only and args.only != name:
                continue
            count += 1
            selector, scope = scoped or (None, "null")
            try:
                server.call("navigate", {"url": site.url("/basic.html")})
                evaluate(server, "document.body.innerHTML = %s; %s %s; 1" % (json.dumps(body), HELPERS, setup))
                got = listed(server, selector)
                wanted = sorted(json.loads(evaluate(server, ORACLE % scope)))
                ok, detail = got == wanted, "listed %s, focusable %s" % (got, wanted)
            except Exception as error:  # a cell that cannot run is a failure
                ok, detail = False, str(error)[:220]
            failures += not ok
            print("%s %-24s %s" % ("PASS" if ok else "FAIL", name, "" if ok else detail), flush=True)
    finally:
        server.close()
        site.stop()
    print("Inert matrix (%s): %d cells, %d failure(s)" % (args.browser, count, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
