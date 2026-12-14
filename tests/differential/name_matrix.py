"""Every way aria-labelledby names a button, on one browser.

snapshot names an element, and audit_page's button-name check lists a
button without a name, by the same script on both browsers (`nameOf` in
`src/util/outline.rs`). A name from aria-labelledby joins the text of each
element it names, and the issues about it were found one element at a
time: an `<img alt>` named nothing (#322), then a label hidden by
`visibility: hidden` and a text field (#326). Here the browser is the
oracle: the button's name in its accessibility tree (Chrome:
`Accessibility.getFullAXTree`; Firefox: `browsingContext.locateNodes` by
role and name, from the root that holds the button, as it does not enter
shadow roots). Each cell labels one button through aria-labelledby and
checks that the browser gives it the cell's name, that snapshot gives it
the same, and that button-name lists it exactly when that name is empty.

Not compared, as the browsers name them differently (Chrome 158, Firefox
162): the blocks of a hidden label (Chrome `Open now`, Firefox
`Opennow`), inline parts of a label hidden by `hidden` (Chrome `Op en`),
a visible part of a `visibility: hidden` part (Chrome leaves it out), the
CSS generated text of a `visibility: hidden` label (Firefox keeps it), a
default submit button (`Submit`, `Submit Query`) and a `<select multiple>`.

Usage (from the repository root):
    python3 -I tests/differential/name_matrix.py [--browser chrome|firefox]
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

# The button each cell labels: the last button of the page, in the order
# of the flat tree.
BUTTON = "<button id=b aria-labelledby='%s'></button>"

# `shadow(host, html)` attaches an open shadow root to `host`.
HELPERS = "const shadow = (host, html) => { const root = host.attachShadow({mode: 'open'}); root.innerHTML = html; return root; };"

# Each cell: the page's body before the button, the ids its aria-labelledby
# names, a setup script, and the name the browser gives the button.
CELLS = {
    "text": ("<span id=l>Open</span>", "l", "", "Open"),
    "two-ids": ("<span id=l>Open</span><span id=m>file</span>", "l m", "", "Open file"),
    "missing-id": ("", "nope", "", ""),
    "empty": ("<span id=l></span>", "l", "", ""),
    "display-none": ("<span id=l style='display:none'>Open</span>", "l", "", "Open"),
    "hidden-attribute": ("<span id=l hidden>Open</span>", "l", "", "Open"),
    "hidden-ancestor": ("<div hidden><span id=l>Open</span></div>", "l", "", "Open"),
    "visibility-hidden": ("<span id=l style='visibility:hidden'>Open</span>", "l", "", "Open"),
    "visibility-ancestor": ("<div style='visibility:hidden'><span id=l>Open</span></div>", "l", "", "Open"),
    "hidden-with-hidden-part": ("<span id=l hidden>Open <b style='display:none'>now</b></span>", "l", "", "Open now"),
    "invisible-inline-parts": ("<span id=l style='visibility:hidden'><b>Op</b><b>en</b></span>", "l", "", "Open"),
    "aria-hidden": ("<span id=l aria-hidden=true>Open</span>", "l", "", "Open"),
    "hidden-part": ("<span id=l>Open<span style='display:none'> secret</span></span>", "l", "", "Open"),
    "invisible-part": ("<span id=l>Open<span style='visibility:hidden'> secret</span></span>", "l", "", "Open"),
    "aria-hidden-part": ("<span id=l>Open<span aria-hidden=true> secret</span></span>", "l", "", "Open"),
    "inline-parts": ("<span id=l><b>Op</b>en</span>", "l", "", "Open"),
    "blocks": ("<div id=l><div>Open</div><div>now</div></div>", "l", "", "Open now"),
    "inline-blocks": ("<div id=l><span style='display:inline-block'>Open</span>"
                      "<span style='display:inline-block'>now</span></div>", "l", "", "Open now"),
    "generated-text": ("<style>#l::before{content:'Open'}</style><span id=l></span>", "l", "", "Open"),
    "generated-around": ("<style>#l::before{content:'Op'}#l::after{content:'now'}</style><span id=l>en </span>",
                         "l", "", "Open now"),
    "aria-label": ("<span id=l aria-label=Open>x</span>", "l", "", "Open"),
    "part-aria-label": ("<span id=l><i aria-label=Open></i></span>", "l", "", "Open"),
    "title": ("<span id=l title=Open></span>", "l", "", "Open"),
    "part-title": ("<span id=l><i title=Open></i></span>", "l", "", "Open"),
    "image": ("<img id=l alt=Open>", "l", "", "Open"),
    "part-image": ("<span id=l><img alt=Open></span>", "l", "", "Open"),
    "part-svg-title": ("<span id=l><svg><title>Open</title></svg></span>", "l", "", "Open"),
    "text-field": ("<input id=l value=Rename>", "l", "", "Rename"),
    "hidden-field": ("<input id=l type=hidden value=Rename>", "l", "", ""),
    "textarea": ("<textarea id=l>Rename</textarea>", "l", "", "Rename"),
    "checkbox": ("<input id=l type=checkbox>", "l", "", ""),
    "input-button": ("<input id=l type=button value=Go>", "l", "", "Go"),
    "select": ("<select id=l><option>One<option selected>Two</select>", "l", "", "Two"),
    "range": ("<input id=l type=range value=30>", "l", "", "30"),
    "aria-listbox": ("<div id=l role=listbox><div role=option aria-selected=true>Two</div>"
                     "<div role=option>One</div></div>", "l", "", "Two"),
    "aria-textbox": ("<div id=l role=textbox>Rename</div>", "l", "", "Rename"),
    "part-field": ("<span id=l>Size <input value=10></span>", "l", "", "Size 10"),
    "part-link": ("<span id=l>Open <a href='#x'>file</a></span>", "l", "", "Open file"),
    "shadow-host": ("<span id=l></span>", "l", "shadow(l, 'Open')", "Open"),
    "slotted": ("<span id=l>Open</span>", "l", "shadow(l, '<b><slot></slot></b>')", "Open"),
    "in-shadow-root": ("<div id=h></div>", None,
                       "shadow(h, \"<span id=l style='visibility:hidden'>Open</span>\" + "
                       "\"<button id=b aria-labelledby=l></button>\")", "Open"),
}

# The root holding the button, where it is not the document.
ROOTS = {"in-shadow-root": "document.getElementById('h').shadowRoot"}


def evaluate(server, expression):
    reply = server.call("evaluate_js", {"expression": expression})
    if reply.is_error:
        raise RuntimeError("evaluate_js: " + reply.short(160))
    return json.loads(reply.text)["value"]


def call(server, tool, args):
    reply = server.call(tool, args)
    if reply.is_error:
        raise RuntimeError("%s: %s" % (tool, reply.short(160)))
    return reply.text


def snapshot_name(server):
    """The name snapshot gives the last button."""
    names = re.findall(r'- button(?: "((?:[^"\\]|\\.)*)")?', call(server, "snapshot", {}))
    if not names:
        raise RuntimeError("snapshot lists no button")
    return json.loads('"%s"' % names[-1])


def flagged(server):
    """Whether audit_page's button-name lists the button."""
    text = call(server, "audit_page", {"categories": ["accessibility"]})
    audit = json.loads(text[text.index("{"):])
    return any(e.get("selector", "").endswith("#b")
               for f in audit.get("failed", []) if f.get("id") == "button-name" for e in f.get("elements", []))


def browser_names(server, browser, name, root):
    """Whether the browser gives the button `name`, and if not, what it
    says: Chrome's name of the last button of its accessibility tree;
    Firefox's buttons of that name under `root` (each element's id)."""
    if browser == "chrome":
        text = call(server, "send_cdp_command", {"method": "Accessibility.getFullAXTree", "params": {}})
        nodes = json.loads(text[text.index("{"):]).get("nodes", [])
        names = [n.get("name", {}).get("value", "") for n in nodes
                 if n.get("role", {}).get("value") == "button" and not n.get("ignored")]
        return bool(names) and names[-1] == name, "Chrome names it %r" % (names[-1] if names else None)
    tree = call(server, "send_bidi_command", {"method": "browsingContext.getTree", "params": {"maxDepth": 0}})
    context = re.search(r'"context":\s*"([^"]+)"', tree).group(1)
    held = call(server, "send_bidi_command", {"method": "script.evaluate", "params": {
        "expression": root, "target": {"context": context}, "awaitPromise": False}})
    start = re.search(r'"sharedId":\s*"([^"]+)"', held).group(1)
    text = call(server, "send_bidi_command", {"method": "browsingContext.locateNodes", "params": {
        "context": context, "startNodes": [{"sharedId": start}],
        "locator": {"type": "accessibility", "value": {"role": "button", "name": name}}}})
    ids = re.findall(r'"id":\s*"([^"]*)"', text)
    return "b" in ids, "Firefox's buttons named %r: %s" % (name, ids)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", help="a cell")
    parser.add_argument("--visible", action="store_true")
    args = parser.parse_args()

    command = [args.bin, "--browser", args.browser, "--tool-groups", "all"] + ([] if args.visible else ["--headless"])
    site = Site()
    server = Server(command, timeout=120)
    failures = count = 0
    try:
        for name, (body, ids, setup, wanted) in CELLS.items():
            if args.only and args.only != name:
                continue
            count += 1
            try:
                call(server, "navigate", {"url": site.url("/basic.html")})
                page = body + (BUTTON % ids if ids else "")
                evaluate(server, "document.body.innerHTML = %s; %s %s; 1" % (json.dumps(page), HELPERS, setup))
                named, said = browser_names(server, args.browser, wanted, ROOTS.get(name, "document"))
                got, listed = snapshot_name(server), flagged(server)
                problems = []
                if not named:
                    problems.append("the browser does not name it %r (%s)" % (wanted, said))
                if got != wanted:
                    problems.append("snapshot names it %r, the browser %r" % (got, wanted))
                if listed != (wanted == ""):
                    problems.append("button-name %s it" % ("lists" if listed else "does not list"))
                ok, detail = not problems, "; ".join(problems)
            except Exception as error:  # a cell that cannot run is a failure
                ok, detail = False, str(error)[:220]
            failures += not ok
            print("%s %-24s %s" % ("PASS" if ok else "FAIL", name, "" if ok else detail), flush=True)
    finally:
        server.close()
        site.stop()
    print("Name matrix (%s): %d cells, %d failure(s)" % (args.browser, count, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
