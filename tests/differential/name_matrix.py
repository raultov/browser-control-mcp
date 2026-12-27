"""Every way a button, a link or a field is named, on one browser.

snapshot names an element, and audit_page's button-name, link-name and
label checks list one without a name, by the same script on both browsers
(`nameOf` in `src/util/outline.rs`). The issues about it were found one
way of naming at a time: through aria-labelledby, an `<img alt>` named
nothing (#322), then a label hidden by `visibility: hidden` and a text
field (#326); from the content, CSS generated text and an open shadow root
named nothing (#329). Here the browser is the oracle: the element's name
in its accessibility tree (Chrome: `Accessibility.getFullAXTree`; Firefox:
`browsingContext.locateNodes` by role and name, from the root that holds
the element, as it does not enter shadow roots). Each cell names one
element (a button through aria-labelledby or its content, a link by its
content, a field by its `<label>`) and checks that the browser gives it
the cell's name, that snapshot gives it the same, and that audit_page's
check lists it exactly when that name is empty.

Not compared, as the browsers name them differently (Chrome 158, Firefox
162): the blocks of a hidden label (Chrome `Open now`, Firefox
`Opennow`), inline parts of a label hidden by `hidden` (Chrome `Op en`),
a visible part of a `visibility: hidden` part (Chrome leaves it out), the
CSS generated text of a `visibility: hidden` label (Firefox keeps it), a
default submit button (`Submit`, `Submit Query`), a `<select multiple>`,
the summary of a closed `<details>` in a name (Firefox leaves it out),
and the title of an empty part of a button (`<button><i title=Open>`:
Chrome no name, Firefox `Open`), which follows Firefox's.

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
    # What the label, or what holds it, hides while shown itself (#408).
    "hiding-its-contents": ("<div id=l style='content-visibility:hidden'>Open</div>", "l", "", ""),
    "in-hidden-contents": ("<div style='content-visibility:hidden'><span id=l>Open</span></div>", "l", "", ""),
    "contents-in-hidden-contents": ("<div style='content-visibility:hidden'><span id=l style='display:contents'>Open"
                                    "</span></div>", "l", "", ""),
    "until-found": ("<div id=l hidden=until-found>Open</div>", "l", "", ""),
    "in-until-found": ("<div hidden=until-found><span id=l>Open</span></div>", "l", "", ""),
    "part-hiding-its-contents": ("<div id=l>Open<div style='content-visibility:hidden'> secret</div></div>", "l", "", "Open"),
    "hidden-with-such-a-part": ("<div id=l hidden>Open<div style='content-visibility:hidden'> secret</div></div>",
                                "l", "", "Open secret"),
    "in-closed-details": ("<details><summary>S</summary><span id=l>Open</span></details>", "l", "", ""),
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
    # Named by its own content (#329), the page's body holding the element.
    "content-text": ("<button id=b>Open</button>", None, "", "Open"),
    "content-before": ("<style>#b::before{content:'Open'}</style><button id=b></button>", None, "", "Open"),
    "content-after": ("<style>#b::after{content:'Open'}</style><button id=b></button>", None, "", "Open"),
    "content-around": ("<style>#b::before{content:'Op'}#b::after{content:'now'}</style><button id=b>en </button>",
                       None, "", "Open now"),
    "content-attr": ("<style>#b::before{content:attr(data-label)}</style><button id=b data-label=Open></button>",
                     None, "", "Open"),
    "content-alt-text": ("<style>#b::before{content:'x' / 'Open'}</style><button id=b></button>", None, "", "Open"),
    "content-part-before": ("<style>#b i::before{content:'Open'}</style><button id=b><i></i></button>", None, "", "Open"),
    "content-shadow-root": ("<x-b id=b role=button></x-b>", None, "shadow(b, '<span>Open</span>')", "Open"),
    "content-slotted": ("<div id=b role=button>Open</div>", None, "shadow(b, '<b><slot></slot></b>')", "Open"),
    "content-part-shadow-root": ("<button id=b><x-l id=xl></x-l></button>", None, "shadow(xl, '<b>Open</b>')", "Open"),
    "content-image": ("<button id=b><img alt=Open></button>", None, "", "Open"),
    "content-svg-title": ("<button id=b><svg><title>Open</title></svg></button>", None, "", "Open"),
    "content-uppercase": ("<button id=b style='text-transform:uppercase'>open</button>", None, "", "OPEN"),
    "content-lowercase": ("<button id=b style='text-transform:lowercase'>OPEN</button>", None, "", "open"),
    "content-capitalize": ("<button id=b style='text-transform:capitalize'>open now</button>", None, "", "Open Now"),
    "label-uppercase": ("<label for=b style='text-transform:uppercase'>email</label><input id=b>", None, "", "EMAIL"),
    "content-part-aria-label": ("<button id=b><i aria-label=Open></i></button>", None, "", "Open"),
    "content-title": ("<button id=b title=Open></button>", None, "", "Open"),
    "content-hidden-part": ("<button id=b>Open<span style='display:none'> secret</span></button>", None, "", "Open"),
    "content-invisible-part": ("<button id=b>Open<span style='visibility:hidden'> secret</span></button>",
                               None, "", "Open"),
    "content-aria-hidden-part": ("<button id=b>Open<span aria-hidden=true> secret</span></button>", None, "", "Open"),
    "content-hiding-its-own": ("<div id=b role=button style='content-visibility:hidden'>Open</div>", None, "", ""),
    "content-hiding-part": ("<button id=b>Open<span style='display:inline-block;content-visibility:hidden'> secret</span>"
                            "</button>", None, "", "Open"),
    "content-hiding-named-part": ("<button id=b>Open<span style='display:inline-block;content-visibility:hidden'>"
                                  "<i aria-label=secret></i></span></button>", None, "", "Open"),
    "content-inline-until-found": ("<button id=b>Open<span hidden=until-found> now</span></button>", None, "", "Open now"),
    "content-hiding-generated": ("<style>#b::before{content:'Open'}</style><button id=b style='content-visibility:hidden'>x"
                                 "</button>", None, "", ""),
    "content-blocks": ("<button id=b><div>Open</div><div>now</div></button>", None, "", "Open now"),
    "content-line-break": ("<button id=b>Open<br>now</button>", None, "", "Open now"),
    "content-field": ("<div id=b role=button>Size <input value=10></div>", None, "", "Size 10"),
    "content-empty": ("<button id=b></button>", None, "", ""),
    "content-empty-icon": ("<button id=b><i></i></button>", None, "", ""),
    "link-text": ("<a id=b href='#x'>Docs</a>", None, "", "Docs"),
    "link-before": ("<style>#b::before{content:'Docs'}</style><a id=b href='#x'></a>", None, "", "Docs"),
    "link-shadow-root": ("<a id=b href='#x'><x-l id=xl></x-l></a>", None, "shadow(xl, '<b>Docs</b>')", "Docs"),
    "link-image": ("<a id=b href='#x'><img alt=Docs></a>", None, "", "Docs"),
    "link-empty": ("<a id=b href='#x'></a>", None, "", ""),
    # A field named by its <label>s, walked the same way.
    "label-text": ("<label>Email <input id=b></label>", None, "", "Email"),
    "label-for": ("<label for=b>Email</label><input id=b>", None, "", "Email"),
    "label-holds-field": ("<label>Email <input id=b value=me></label>", None, "", "Email"),
    "label-before": ("<style>label::before{content:'Email'}</style><label for=b></label><input id=b>", None, "", "Email"),
    "label-shadow-root": ("<label for=b><x-l id=xl></x-l></label><input id=b>", None, "shadow(xl, 'Email')", "Email"),
    "label-image": ("<label for=b><img alt=Email></label><input id=b>", None, "", "Email"),
    "label-hidden-part": ("<label for=b>Email<span style='display:none'> secret</span></label><input id=b>",
                          None, "", "Email"),
    "label-in-hidden-contents": ("<div style='content-visibility:hidden'><label for=b>Email</label></div><input id=b>",
                                 None, "", ""),
    "label-in-closed-details": ("<details><summary>S</summary><label for=b>Email</label></details><input id=b>",
                                None, "", ""),
    "label-empty": ("<label for=b></label><input id=b>", None, "", ""),
}

# The root holding the button, where it is not the document.
ROOTS = {"in-shadow-root": "document.getElementById('h').shadowRoot"}

# The role of the element a cell names, where it is not a button, and the
# audit_page check that lists it when it has no name.
ROLES = {cell: "link" for cell in CELLS if cell.startswith("link-")}
ROLES.update({cell: "textbox" for cell in CELLS if cell.startswith("label-")})
CHECKS = {"button": "button-name", "link": "link-name", "textbox": "label"}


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


def snapshot_name(server, role):
    """The name snapshot gives the last element of `role`."""
    names = re.findall(r'- %s(?: "((?:[^"\\]|\\.)*)")?' % role, call(server, "snapshot", {}))
    if not names:
        raise RuntimeError("snapshot lists no %s" % role)
    return json.loads('"%s"' % names[-1])


def flagged(server, role):
    """Whether audit_page's check for `role` (button-name, link-name or
    label) lists the element."""
    text = call(server, "audit_page", {"categories": ["accessibility"]})
    audit = json.loads(text[text.index("{"):])
    return any(e.get("selector", "").endswith("#b")
               for f in audit.get("failed", []) if f.get("id") == CHECKS[role] for e in f.get("elements", []))


def browser_names(server, browser, name, root, role):
    """Whether the browser gives the element `name`, and if not, what it
    says: Chrome's name of the last element of `role` in its accessibility
    tree; Firefox's elements of that role and name under `root` (each
    element's id)."""
    if browser == "chrome":
        text = call(server, "send_cdp_command", {"method": "Accessibility.getFullAXTree", "params": {}})
        nodes = json.loads(text[text.index("{"):]).get("nodes", [])
        names = [n.get("name", {}).get("value", "") for n in nodes
                 if n.get("role", {}).get("value") == role and not n.get("ignored")]
        return bool(names) and names[-1] == name, "Chrome names it %r" % (names[-1] if names else None)
    tree = call(server, "send_bidi_command", {"method": "browsingContext.getTree", "params": {"maxDepth": 0}})
    context = re.search(r'"context":\s*"([^"]+)"', tree).group(1)
    held = call(server, "send_bidi_command", {"method": "script.evaluate", "params": {
        "expression": root, "target": {"context": context}, "awaitPromise": False}})
    start = re.search(r'"sharedId":\s*"([^"]+)"', held).group(1)
    text = call(server, "send_bidi_command", {"method": "browsingContext.locateNodes", "params": {
        "context": context, "startNodes": [{"sharedId": start}],
        "locator": {"type": "accessibility", "value": {"role": role, "name": name}}}})
    ids = re.findall(r'"id":\s*"([^"]*)"', text)
    return "b" in ids, "Firefox's %s elements named %r: %s" % (role, name, ids)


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
                role = ROLES.get(name, "button")
                named, said = browser_names(server, args.browser, wanted, ROOTS.get(name, "document"), role)
                got, listed = snapshot_name(server, role), flagged(server, role)
                problems = []
                if not named:
                    problems.append("the browser does not name it %r (%s)" % (wanted, said))
                if got != wanted:
                    problems.append("snapshot names it %r, the browser %r" % (got, wanted))
                if listed != (wanted == ""):
                    problems.append("%s %s it" % (CHECKS[role], "lists" if listed else "does not list"))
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
