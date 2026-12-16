"""The role snapshot gives a `<header>` and a `<footer>`, on one browser.

snapshot gives each element a role, by the same script on both browsers
(`roleOf` in `src/util/outline.rs`). A `<header>` or `<footer>` is the
page's banner or contentinfo, unless it is a section's (#338: every card
of a page of articles listed its header as a banner, and a search for
the page's banner found a dozen). Here the browser is the oracle: the
element's role in its accessibility tree (Chrome:
`Accessibility.getPartialAXTree`; Firefox: `browsingContext.locateNodes`
by role, from the root that holds the element). Each cell places one
`<header id=x>` (or `<footer>`) and checks that snapshot gives it the
browser's role. The `page` cell holds a page's header and footer and two
articles with their own: snapshot, and find_in_snapshot by `^banner` and
`^contentinfo`, must find one of each, and a button in an article's
header must answer a click by its ref.

The browsers disagree on some places (Chrome 158, Firefox 162); the
snapshot follows one, named by the cell, and the cell is skipped on the
other: an ancestor with an ARIA role of a section (`role=main`...),
which Chrome counts and Firefox does not, and an `<article role=none>`,
which Firefox counts and Chrome does not (both follow Firefox: the
element, not its role); a `<blockquote>` or a `<td>`, which Firefox
counts as a section and Chrome does not, and a header in a shadow root
of a host in an article, or slotted into an article of a shadow root,
which Chrome counts (the flat tree) and Firefox does not (all follow
Chrome).

Usage (from the repository root):
    python3 -I tests/differential/role_matrix.py [--browser chrome|firefox]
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

HOST = "document.getElementById('host')"

# Each cell: the body, a script run after it, the root holding #x, its role,
# and the browser the snapshot follows where the browsers disagree.
CELLS = {
    "body": ("<header id=x>h</header>", "", "document", "banner", None),
    "body-footer": ("<footer id=x>f</footer>", "", "document", "contentinfo", None),
    "main": ("<main><header id=x>h</header></main>", "", "document", "sectionheader", None),
    "article": ("<article><header id=x>h</header></article>", "", "document", "sectionheader", None),
    "article-footer": ("<article><footer id=x>f</footer></article>", "", "document", "sectionfooter", None),
    "aside": ("<aside><header id=x>h</header></aside>", "", "document", "sectionheader", None),
    "aside-footer": ("<aside><footer id=x>f</footer></aside>", "", "document", "sectionfooter", None),
    "nav": ("<nav><header id=x>h</header></nav>", "", "document", "sectionheader", None),
    "section": ("<section><header id=x>h</header></section>", "", "document", "sectionheader", None),
    "section-named": ("<section aria-label=S><footer id=x>f</footer></section>", "", "document", "sectionfooter", None),
    "deep": ("<article><div><div><header id=x>h</header></div></div></article>", "", "document", "sectionheader", None),
    "named-region": ("<div role=region aria-label=R><header id=x>h</header></div>", "", "document", "banner", None),
    "explicit-role": ("<article><header id=x role=banner>h</header></article>", "", "document", "banner", None),
    "header-in-header": ("<header><header id=x>h</header></header>", "", "document", "banner", None),
    "article-in-header": ("<header><article><header id=x>h</header></article></header>", "", "document",
                          "sectionheader", None),
    "role-main": ("<div role=main><header id=x>h</header></div>", "", "document", "banner", "firefox"),
    "role-article": ("<div role=article><footer id=x>f</footer></div>", "", "document", "contentinfo", "firefox"),
    "article-role-none": ("<article role=none><header id=x>h</header></article>", "", "document",
                          "sectionheader", "firefox"),
    "blockquote": ("<blockquote><header id=x>h</header></blockquote>", "", "document", "banner", "chrome"),
    "td": ("<table><tr><td><header id=x>h</header></td></tr></table>", "", "document", "banner", "chrome"),
    "in-shadow-root": ("<article><div id=host></div></article>",
                       HOST + ".attachShadow({mode: 'open'}).innerHTML = '<header id=x>h</header>'",
                       HOST + ".shadowRoot", "sectionheader", "chrome"),
    "slotted": ("<div id=host><header id=x>h</header></div>",
                HOST + ".attachShadow({mode: 'open'}).innerHTML = '<article><slot></slot></article>'",
                "document", "sectionheader", "chrome"),
}

PAGE = """<header>Site</header><main>
<article><header>Card one <button onclick="document.title = 'clicked'">Open</button></header><p>a</p><footer>one</footer></article>
<article><header>Card two</header><p>b</p><footer>two</footer></article>
</main><footer>Legal</footer>"""


def call(server, tool, args):
    reply = server.call(tool, args)
    if reply.is_error:
        raise RuntimeError("%s: %s" % (tool, reply.short(160)))
    return reply.text


def browser_role(server, browser, root, role):
    """Whether the browser gives #x `role`, and what it says."""
    if browser == "chrome":
        held = call(server, "send_cdp_command", {"method": "Runtime.evaluate", "params": {
            "expression": "(%s).querySelector('#x')" % root}})
        target = re.search(r'"objectId":\s*"([^"]+)"', held).group(1)
        text = call(server, "send_cdp_command", {"method": "Accessibility.getPartialAXTree", "params": {
            "objectId": target, "fetchRelatives": False}})
        node = json.loads(text[text.index("{"):])["nodes"][0]
        given = node.get("role", {}).get("value")
        return given == role, "Chrome gives it %r" % given
    tree = call(server, "send_bidi_command", {"method": "browsingContext.getTree", "params": {"maxDepth": 0}})
    context = re.search(r'"context":\s*"([^"]+)"', tree).group(1)
    held = call(server, "send_bidi_command", {"method": "script.evaluate", "params": {
        "expression": root, "target": {"context": context}, "awaitPromise": False}})
    start = re.search(r'"sharedId":\s*"([^"]+)"', held).group(1)
    given = []
    for candidate in ["banner", "contentinfo", "sectionheader", "sectionfooter", "generic"]:
        text = call(server, "send_bidi_command", {"method": "browsingContext.locateNodes", "params": {
            "context": context, "startNodes": [{"sharedId": start}],
            "locator": {"type": "accessibility", "value": {"role": candidate}}}})
        if "x" in re.findall(r'"id":\s*"([^"]*)"', text):
            given.append(candidate)
    return given == [role], "Firefox gives it %s" % given


def snapshot_roles(server):
    """The role of each line of the snapshot, without its indentation."""
    text = call(server, "snapshot", {})
    return [m.group(1) for m in re.finditer(r"^\s*- (\w+)", text, re.M)]


def run_cell(server, browser, cell):
    body, setup, root, role, follows = CELLS[cell]
    call(server, "evaluate_js", {"expression": "document.body.innerHTML = %s; %s; 1" % (json.dumps(body), setup)})
    if follows and follows != browser:
        named, said = browser_role(server, browser, root, role)
        return None, "skipped: the snapshot follows %s here (%s)" % (follows, said)
    named, said = browser_role(server, browser, root, role)
    roles = [r for r in snapshot_roles(server) if r in ("banner", "contentinfo", "sectionheader", "sectionfooter")]
    problems = []
    if not named:
        problems.append("the browser does not give it %r (%s)" % (role, said))
    if roles[-1:] != [role]:
        problems.append("snapshot gives %s" % roles)
    return not problems, "; ".join(problems)


def run_page(server):
    call(server, "evaluate_js", {"expression": "document.body.innerHTML = %s; 1" % json.dumps(PAGE)})
    roles = snapshot_roles(server)
    counts = {role: roles.count(role) for role in ("banner", "contentinfo", "sectionheader", "sectionfooter")}
    problems = []
    if counts != {"banner": 1, "contentinfo": 1, "sectionheader": 2, "sectionfooter": 2}:
        problems.append("snapshot lists %s" % counts)
    for regex in ("^banner", "^contentinfo"):
        found = call(server, "find_in_snapshot", {"regex": regex})
        if not found.startswith("1 match"):
            problems.append("find_in_snapshot %s: %s" % (regex, found.splitlines()[0]))
    ref = re.search(r'- button "Open" \[ref=(\w+)\]', call(server, "snapshot", {}))
    if not ref:
        return False, "; ".join(problems + ["no button Open in the snapshot"])
    call(server, "click_element", {"selector": ref.group(1)})
    title = json.loads(call(server, "evaluate_js", {"expression": "document.title"}))["value"]
    if title != "clicked":
        problems.append("the click by ref did not reach the button (title %r)" % title)
    return not problems, "; ".join(problems)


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
        for cell in list(CELLS) + ["page"]:
            if args.only and args.only != cell:
                continue
            count += 1
            try:
                call(server, "navigate", {"url": site.url("/basic.html")})
                ok, detail = run_page(server) if cell == "page" else run_cell(server, args.browser, cell)
            except Exception as error:  # a cell that cannot run is a failure
                ok, detail = False, str(error)[:220]
            failures += ok is False
            status = "SKIP" if ok is None else "PASS" if ok else "FAIL"
            print("%s %-20s %s" % (status, cell, detail if ok is not True else ""), flush=True)
    finally:
        server.close()
        site.stop()
    print("Role matrix (%s): %d cells, %d failure(s)" % (args.browser, count, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
