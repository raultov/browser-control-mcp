"""Every tool that reads the page's tree, wherever an element is in it.

A page's tree is more than its document: open shadow roots, slots and
same-origin iframes hold what the page shows. Each tool that reads it
(wait_for, inspect_dom, snapshot, find_in_snapshot, the selectors of the
input tools, scroll's clipping ancestors, get_css_styles, audit_page,
Firefox's get_performance_metrics)
walked it with code of its own, and each had its own bug there: a modal
dialog in a shadow root (#267), an image under an inert shadow host (#286),
a text slotted over a shadow root's background (#290), a frame in a shadow
root (#291), a text node of a shadow root (#311), the nodes of a shadow
root and a nested frame left out of the metrics (#325), a frame of another
origin counted 2 on Chrome (#328), an `<object>` or `<embed>` document not
counted (#333), a visible button in a `visibility: hidden` parent left out
of the snapshot (#335), a page served as XHTML without roles or refs, as
its tags are in lower case (#414), a frame showing an SVG image, whose
document has no body, taken for one of another origin (#415), a page nested
over 60 levels deep, whose outline took 10 s on Chrome and had no closed
shadow root, a closed shadow root in an iframe or in a frame of another origin,
left out of the outline without a word (#422). Here one button, one text and
one image without
`alt` are put in each place of the tree, and every tool must find them
there, and `get_performance_metrics` must count exactly one frame more for
a frame added there, an `<object>` or an `<embed>` document, and two for a
frame of another origin holding one: the family's bug is a missing cell.

A cell a tool states it does not cover is skipped, saying why.

Usage (from the repository root):
    python3 -I tests/differential/tree_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only place[:tool]]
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

# What every place holds: a text of its own, a button that counts its
# clicks in the top document's title, and an image without alt.
PIXEL = "data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7"
MARK = ("MARK-text<button id=m onclick=\"top.document.title = 'clicks:' + (top.clicks = (top.clicks || 0) + 1)\">"
        "MARK-btn</button><img id=im src=\"%s\" width=20 height=20>" % PIXEL)

SHADOW = "<div id=h></div><script>document.getElementById('h').attachShadow({mode: 'open'}).innerHTML = %s</script>"


def shadow(content, mode="open"):
    # `</script>` in the text would end the script holding it.
    return (SHADOW % json.dumps(content).replace("</", "<\\/")).replace("'open'", "'%s'" % mode)


def deep(content, levels=100):
    return "<div>" * levels + content + "</div>" * levels


def frame(body, name="f"):
    return "<iframe id=%s srcdoc=\"%s\" width=400 height=200></iframe>" % (
        name, ("<!doctype html><body>" + body).replace("&", "&amp;").replace('"', "&quot;"))


NESTED = ("<div id=h></div><script>const outer = document.getElementById('h').attachShadow({mode: 'open'});"
          " outer.innerHTML = '<span id=k></span>'; outer.getElementById('k').attachShadow({mode: 'open'}).innerHTML = %s"
          "</script>" % json.dumps(MARK))

# The same in XML: a page served as XHTML, and an SVG image holding it.
XMARK = ("MARK-text<button id='m' onclick=\"top.document.title = 'clicks:' + (top.clicks = (top.clicks || 0) + 1)\">"
         "MARK-btn</button><img id='im' src='%s' width='20' height='20'/>" % PIXEL)
XML = {
    "xhtml": ("application/xhtml+xml", "<!DOCTYPE html><html xmlns='http://www.w3.org/1999/xhtml' lang='en'><head>"
              "<title>tree</title><link rel='icon' href='data:,'/></head><body>%s</body></html>" % XMARK),
    "svg": ("image/svg+xml", "<svg xmlns='http://www.w3.org/2000/svg' width='300' height='100'><foreignObject width='300' "
            "height='100'><div xmlns='http://www.w3.org/1999/xhtml'>%s</div></foreignObject></svg>" % XMARK),
}

CLOSED_IN = "<div id=h></div><script>const outer = document.getElementById('h').attachShadow({mode: %r}); " \
            "outer.innerHTML = '<p>x</p><div><b>x</b><span id=k></span></div>'; " \
            "outer.getElementById('k').attachShadow({mode: 'closed'}).innerHTML = " + json.dumps(MARK) + "</script>"

# What a frame of another origin holds: its button tells the top document.
FAR = MARK.replace("top.document.title = 'clicks:' + (top.clicks = (top.clicks || 0) + 1)", "top.postMessage('click', '*')")
TOLD = "<script>onmessage = () => { document.title = 'clicks:' + (window.clicks = (window.clicks || 0) + 1) }</script>"


def far(origin, path):
    """A frame of the origin main names `origin`."""
    return "<iframe id=f src=%s/%s width=400 height=250></iframe>" % (origin, path)


# Pages the frames of the places show.
FRAMED = {"far": shadow(FAR, "closed"), "farther": "<iframe src=/far width=380 height=200></iframe>"}

# Each place: the page's body, and the selector that reaches the button.
PLACES = {
    "document": (MARK, "#m"),
    "shadow-root": (shadow(MARK), "#h >>> #m"),
    "nested-shadow-root": (NESTED, "#h >>> #k >>> #m"),
    "slotted": ("<div id=h>%s</div><script>document.getElementById('h').attachShadow({mode: 'open'})"
                ".innerHTML = '<p><slot></slot></p>'</script>" % MARK, "#m"),
    "iframe": (frame(MARK), "#f >>> #m"),
    "iframe-shadow-root": (frame(shadow(MARK)), "#f >>> #h >>> #m"),
    "nested-iframe": (frame(frame(MARK, "g")), "#f >>> #g >>> #m"),
    "visible-in-invisible": ("<div style='visibility:hidden'>hidden-text<div style='visibility:visible'>%s</div></div>"
                             % MARK, "#m"),
    "deep": (deep(MARK), "#m"),
    # Closed shadow roots, which only Chrome's outline enters (and no
    # selector): by themselves, in another, in an open one and deep.
    "closed-root": (shadow(MARK, "closed"), None),
    "closed-in-closed": (CLOSED_IN % "closed", None),
    "closed-in-open": (CLOSED_IN % "open", None),
    "closed-deep": (deep(shadow(MARK, "closed")), None),
    "closed-very-deep": (deep(shadow(MARK, "closed"), 300), None),
    # And in frames (#422): in an iframe, in one inside another, in one that
    # another closed root holds, in a frame of another site (a process of its
    # own on Chrome) and of another port (the page's process), and in an
    # iframe inside each.
    "closed-in-iframe": (frame(shadow(MARK, "closed")), None),
    "closed-in-nested-iframe": (frame(frame(shadow(MARK, "closed"), "g")), None),
    "closed-in-iframe-in-closed": (shadow(frame(shadow(MARK, "closed")), "closed"), None),
    "closed-in-other-site": (far("OTHER-SITE", "far"), None),
    "closed-in-other-port": (far("OTHER-PORT", "far"), None),
    "closed-under-other-site": (far("OTHER-SITE", "farther"), None),
    "closed-under-other-port": (far("OTHER-PORT", "farther"), None),
    "xhtml": ("", "#m"),
    "xhtml-iframe": ("<iframe id=f src=/xhtml width=400 height=200></iframe>", "#f >>> #m"),
    "svg-iframe": ("<iframe id=f src=/svg width=400 height=200></iframe>", "#f >>> #m"),
}

# The cells a tool states it does not cover (README, feature matrix), on
# both browsers or on one.
GAPS = {
    ("iframe", "audit_page"): "audit_page does not audit the content of iframes",
    ("iframe-shadow-root", "audit_page"): "audit_page does not audit the content of iframes",
    ("nested-iframe", "audit_page"): "audit_page does not audit the content of iframes",
    ("xhtml-iframe", "audit_page"): "audit_page does not audit the content of iframes",
    ("svg-iframe", "audit_page"): "audit_page does not audit the content of iframes",
}
# What reaches a closed shadow root (README, `snapshot` row), on Chrome.
OUTLINES = ("snapshot", "find_in_snapshot", "click-ref")
CLOSED = "only Chrome's snapshot enters a closed shadow root"
EMBED_IN_SHADOW = "Chrome gives an <embed> in a shadow root no window the page can reach"
BROWSER_GAPS = {
    ("chrome", "shadow-root", "get_performance_metrics-embed"): EMBED_IN_SHADOW,
    ("chrome", "nested-shadow-root", "get_performance_metrics-embed"): EMBED_IN_SHADOW,
    ("chrome", "iframe-shadow-root", "get_performance_metrics-embed"): EMBED_IN_SHADOW,
}


def serve():
    """Each place's page at /<place>, on 127.0.0.1 and a free port."""
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            path = self.path.strip("/")
            body = LEAF if path == "leaf" else FRAMED.get(path) or PLACES.get(path, ("", ""))[0]
            for name, origin in OTHER.items():
                body = body.replace(name, origin or "")
            kind, page = XML.get(path) or (
                "text/html", "<!doctype html><html lang=en><head><title>tree</title><link rel=icon href=data:,>%s</head>"
                             "<body>%s</body></html>" % ("" if path in FRAMED else TOLD, body))
            page = page.encode()
            self.send_response(200)
            self.send_header("Content-Type", kind)
            self.send_header("Content-Length", str(len(page)))
            self.end_headers()
            self.wfile.write(page)

    httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    return httpd


# The most an outline of these small pages may take, in ms.
OUTLINE_LIMIT = 3000


def title(server):
    reply = server.call("evaluate_js", {"expression": "document.title"})
    return json.loads(reply.text).get("value")


def wait_text(server, selector):
    reply = server.call("wait_for", {"text": "MARK-text", "timeout_ms": 1000})
    return not reply.is_error, reply.short(120)


def wait_selector(server, selector):
    reply = server.call("wait_for", {"selector": selector, "state": "visible", "timeout_ms": 1000})
    return not reply.is_error, reply.short(120)


def inspect_dom(server, selector):
    reply = server.call("inspect_dom", {"query": "MARK-btn"})
    return not reply.is_error and "MARK-btn" in reply.text and "not found" not in reply.text, reply.short(120)


def snapshot(server, selector):
    reply = server.call("snapshot", {})
    if reply.ms > OUTLINE_LIMIT:
        return False, "it took %d ms" % reply.ms
    text = reply.text
    lines = [line.strip() for line in text.splitlines() if "MARK" in line]
    ok = any(re.search(r'button "MARK-btn" \[ref=\w+\]', line) for line in lines) and any("MARK-text" in line for line in lines)
    return ok, " | ".join(lines)[:160]


def find_in_snapshot(server, selector):
    reply = server.call("find_in_snapshot", {"text": "MARK-btn"})
    in_time = reply.ms <= OUTLINE_LIMIT
    return in_time and not reply.is_error and 'button "MARK-btn"' in reply.text, "%d ms: %s" % (reply.ms, reply.short(120))


def click_selector(server, selector):
    before = title(server)
    reply = server.call("click_element", {"selector": selector})
    after = title(server)
    return not reply.is_error and after != before and str(after).startswith("clicks:"), "%s; title %r" % (reply.short(100), after)


def click_ref(server, selector):
    found = re.search(r'button "MARK-btn" \[ref=(\w+)\]', server.call("snapshot", {}).text)
    if not found:
        return False, "no ref in the snapshot"
    before = title(server)
    reply = server.call("click_element", {"selector": found.group(1)})
    after = title(server)
    return not reply.is_error and after != before and str(after).startswith("clicks:"), "%s; title %r" % (reply.short(100), after)


def scroll(server, selector):
    """#348: the button is said in view once scrolled to, its ancestors'
    clips read through the flat tree."""
    reply = server.call("scroll", {"selector": selector})
    if reply.is_error:
        return False, reply.short(120)
    body = json.loads(reply.text[reply.text.index("{"):])
    return body.get("element_in_view") is True, reply.short(120)


def get_css_styles(server, selector):
    reply = server.call("get_css_styles", {"selector": selector, "properties": ["display"]})
    return not reply.is_error and "button#m" in reply.text, reply.short(120)


def audit_page(server, selector):
    reply = server.call("audit_page", {"categories": ["accessibility"]})
    if reply.is_error:
        return False, reply.short(160)
    report = json.loads(reply.text[reply.text.index("{"):])
    failing = [check for check in report.get("failed", []) if check.get("id") == "image-alt"]
    return bool(failing) and failing[0].get("count") == 1, json.dumps(failing)[:160]


# Adds 50 spans and an iframe next to the button of a place (its
# selector, `a >>> b` through shadow roots and frames), in its document or
# shadow root.
GROW = ("(() => { let scope = document, el = null; for (const part of %s.split(' >>> ')) "
        "{ el = scope.querySelector(part); scope = el && (el.shadowRoot || el.contentDocument); } "
        "const doc = el.ownerDocument; for (let i = 0; i < 50; i++) el.parentNode.append(doc.createElementNS('http://www.w3.org/1999/xhtml', 'span')); "
        "el.parentNode.append(doc.createElementNS('http://www.w3.org/1999/xhtml', 'iframe')); return 1; })()")


# A page of another origin (OTHER, set by main) holding a frame of its own.
LEAF = "<p>leaf</p><iframe src=/inner></iframe>"
OTHER = {"OTHER-SITE": None, "OTHER-PORT": None}

# Adds a frame of another origin, which holds one, next to the button of a
# place, and waits for both to load.
GROW_OTHER = ("(() => { let scope = document, el = null; for (const part of %s.split(' >>> ')) "
              "{ el = scope.querySelector(part); scope = el && (el.shadowRoot || el.contentDocument); } "
              "const frame = el.ownerDocument.createElementNS('http://www.w3.org/1999/xhtml', 'iframe'); frame.src = %s; "
              "return new Promise(loaded => { frame.onload = () => loaded(1); el.parentNode.append(frame); }); })()")


def metrics(server, collect=True):
    text = server.call("get_performance_metrics", {"collect_garbage": collect}).text
    return json.JSONDecoder().raw_decode(text[text.index("{"):])[0]


def get_performance_metrics(server, selector):
    """#325: Nodes counts what a place holds, and Frames a frame there."""
    before = metrics(server)
    server.call("evaluate_js", {"expression": GROW % json.dumps(selector)})
    after = metrics(server)
    nodes, frames = after["Nodes"] - before["Nodes"], after["Frames"] - before["Frames"]
    return nodes >= 50 and frames == 1, "Nodes %+d, Frames %+d" % (nodes, frames)


def other_origin_frames(server, selector):
    """#328: the page and its frames are its Frames, and a frame of another
    origin holding one is two more (read without collecting garbage, as
    Chrome's own counter of its renderer's frames gave 4 for a page without
    frames, and 2 for a frame of another origin)."""
    place = next(body for body, reaching in PLACES.values() if reaching == selector)
    server.call("reload", {})  # without the frames the cells before added
    before = metrics(server, collect=False)["Frames"]
    leaf = json.dumps(OTHER["OTHER-SITE"] + "/leaf")
    reply = server.call("evaluate_js", {"expression": GROW_OTHER % (json.dumps(selector), leaf)})
    if reply.is_error:
        return False, reply.short(120)
    added = metrics(server, collect=False)["Frames"] - before
    ok = before == place.count("<iframe") + 1 and added == 2
    return ok, "Frames %d, then %+d" % (before, added)


# Adds an <object> or an <embed> (the tag) of an HTML document next to the
# button of a place, and waits for it to load.
GROW_EMBEDDED = ("(() => { let scope = document, el = null; for (const part of %s.split(' >>> ')) "
                 "{ el = scope.querySelector(part); scope = el && (el.shadowRoot || el.contentDocument); } "
                 "const node = el.ownerDocument.createElementNS('http://www.w3.org/1999/xhtml', %s); node.type = 'text/html'; "
                 "if (node.localName === 'object') node.data = '/inner'; else node.src = '/inner'; "
                 "return new Promise(loaded => { node.onload = () => loaded(1); setTimeout(() => loaded(0), 3000); "
                 "el.parentNode.append(node); }); })()")


def embedded_frames(tag):
    """#333: an <object> or an <embed> of an HTML document is a frame, as
    the browser's own `window.length` counts it."""
    def check(server, selector):
        before = metrics(server, collect=False)["Frames"]
        reply = server.call("evaluate_js", {"expression": GROW_EMBEDDED % (json.dumps(selector), json.dumps(tag))})
        if reply.is_error:
            return False, reply.short(120)
        added = metrics(server, collect=False)["Frames"] - before
        return added == 1, "Frames %+d (%s loaded: %s)" % (added, tag, json.loads(reply.text).get("value"))
    return check


TOOLS = {
    "wait_for-text": wait_text,
    "wait_for-selector": wait_selector,
    "inspect_dom": inspect_dom,
    "snapshot": snapshot,
    "find_in_snapshot": find_in_snapshot,
    "click-selector": click_selector,
    "click-ref": click_ref,
    "scroll": scroll,
    "get_css_styles": get_css_styles,
    "audit_page": audit_page,
    "get_performance_metrics": get_performance_metrics,
    "get_performance_metrics-other-origin": other_origin_frames,
    "get_performance_metrics-object": embedded_frames("object"),
    "get_performance_metrics-embed": embedded_frames("embed"),
}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", help="a place, or place:tool")
    parser.add_argument("--visible", action="store_true")
    args = parser.parse_args()

    command = [args.bin, "--browser", args.browser, "--tool-groups", "perf"] + ([] if args.visible else ["--headless"])
    only_place, _, only_tool = (args.only or "").partition(":")
    httpd, other = serve(), serve()
    base = "http://127.0.0.1:%d" % httpd.server_port
    OTHER["OTHER-SITE"] = "http://localhost:%d" % httpd.server_port
    OTHER["OTHER-PORT"] = "http://127.0.0.1:%d" % other.server_port
    server = Server(command, timeout=120)
    failures = count = 0
    try:
        for place, (_, selector) in PLACES.items():
            if only_place and only_place != place:
                continue
            server.call("navigate", {"url": "%s/%s" % (base, place)})
            for tool, check in TOOLS.items():
                if only_tool and only_tool != tool:
                    continue
                name = "%s:%s" % (place, tool)
                gap = GAPS.get((place, tool)) or BROWSER_GAPS.get((args.browser, place, tool))
                if selector is None and (args.browser != "chrome" or tool not in OUTLINES):
                    gap = CLOSED
                if gap:
                    print("SKIP %-36s %s" % (name, gap), flush=True)
                    continue
                count += 1
                try:
                    ok, detail = check(server, selector)
                except Exception as error:  # a cell that cannot run is a failure
                    ok, detail = False, str(error)[:220]
                failures += not ok
                print("%s %-36s %s" % ("PASS" if ok else "FAIL", name, "" if ok else detail), flush=True)
    finally:
        server.close()
        httpd.shutdown()
        other.shutdown()
    print("Tree matrix (%s): %d cells, %d failure(s)" % (args.browser, count, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
