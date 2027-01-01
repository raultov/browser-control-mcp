"""What only a page's scripts know of its elements, on one browser.

A handler set as a property (`el.onclick = f`), and what the class of a custom
element gives it: a state (`get checked()`), the message of a field the page
rejects, a `focus()` that hands the focus to the input inside it. The server's
scripts run apart from the page's (#443), and see none of it on Chrome: each is
asked of the page's own. Here snapshot must show each, and press_key and
fill_input focus the element as its class does, wherever it is: in the page, in
an iframe of its origin, in one of another host or port, in an open shadow root
and, on Chrome, in a closed one. The `focus()` of the last ones opens a dialog the
first time (`-dialog`), which ends that call: a later one, once the focus went
elsewhere, must focus them too.

Usage (from the repository root):
    python3 -I tests/differential/given_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only place[:what]]
Exits 1 when a cell fails.
"""

import argparse
import json
import os
import re
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "tests", "compare"))

from mcp_client import Server  # noqa: E402

# Each element, and what snapshot must say of it: its line without the ref.
SHOWN = {
    "handler": ("<div id=handler>by property</div>", 'clickable "by property"'),
    "drop": ("<div id=drop>drops</div>", 'clickable "drops"'),
    "attribute": ("<div onclick=1>by attribute</div>", 'clickable "by attribute"'),
    "disabled": ("<x-off role=button>off</x-off>", 'button "off" [disabled]'),
    "required": ("<x-must role=textbox aria-label=must></x-must>", 'textbox "must" [required]'),
    "checked": ("<x-box role=checkbox>box</x-box>", 'checkbox "box" [checked]'),
    "unchecked": ("<x-other role=checkbox>other</x-other>", 'checkbox "other"'),
    "selected": ("<div role=listbox aria-label=list><x-opt role=option>opt</x-opt></div>", 'option "opt" [selected]'),
    "message": ("<x-bad role=textbox aria-label=bad aria-invalid=true></x-bad>", 'textbox "bad" [invalid] [error="Too short"]'),
    "label": ("<label for=face>Email</label><x-face id=face role=textbox></x-face>", 'textbox "Email"'),
    "nothing": ("<x-plain role=button>plain</x-plain>", 'button "plain"'),
}
# In a page of its own, as one element that throws when it is asked may cost more
# than itself: up to 1.21.2 a state that did failed the whole snapshot, and in 1.21.3
# so did an `onclick` on Firefox, which on Chrome hid the handlers of all the others
# (#461). So did, on Chrome, one whose class has its own `localName` or `shadowRoot`.
THROWS = {
    "throws": ("<x-throws role=button>throws</x-throws>", 'button "throws"'),
    "all-throw": ("<x-grim role=checkbox aria-invalid=true>grim</x-grim>", 'checkbox "grim" [invalid]'),
    "its-root": ("<x-veiled></x-veiled>", 'clickable "deep"'),
    "its-name": ("<x-named role=button>named</x-named>", 'button "named" [disabled]'),
    "no-role": ("<x-grim><button>inside</button></x-grim>", 'button "inside"'),
    **{what: SHOWN[what] for what in ("handler", "drop", "disabled", "checked", "message")},
}
CONTENT = "".join(html for html, _ in SHOWN.values()) + """<x-host id=host role=textbox aria-label=host tabindex=0></x-host>
<x-host role=textbox aria-label=asking></x-host><x-editor role=textbox aria-label=asker tabindex=0 style='display: block; width: 100px; height: 30px'></x-editor>
<x-editor role=textbox aria-label=editor tabindex=0 style='display: block; width: 100px; height: 30px'></x-editor>"""
SCRIPT = """<script>
const own = (name, members) => customElements.define(name, class extends HTMLElement {
    constructor() { super(); Object.defineProperties(this, Object.getOwnPropertyDescriptors(members)); } });
class Face extends HTMLElement { static formAssociated = true; constructor() { super(); this.attachInternals(); } }
customElements.define('x-face', Face);
own('x-off', { get disabled() { return true; } }); own('x-must', { get required() { return true; } });
own('x-box', { type: 'checkbox', checked: true }); own('x-other', { type: 'other', checked: true });
own('x-opt', { get selected() { return true; } }); own('x-bad', { get validationMessage() { return 'Too short'; } });
own('x-plain', {}); own('x-throws', { get disabled() { throw new Error('not yet'); } });
const grim = { get() { throw new Error('never'); } };
own('x-grim', Object.defineProperties({}, { onclick: grim, ondrop: grim, ondragover: grim, disabled: grim, required: grim,
    checked: grim, selected: grim, validationMessage: grim, type: grim, localName: grim, shadowRoot: grim }));
customElements.define('x-veiled', class extends HTMLElement {
    constructor() {
        super(); const root = this.attachShadow({ mode: 'open' }); root.innerHTML = '<div>deep</div>';
        root.firstChild.onclick = () => {};
    }
    get localName() {} get shadowRoot() { return 'none of yours'; }
});
customElements.define('x-named', class extends HTMLElement { get localName() { return 'Ann'; } get disabled() { return true; } });
class Host extends HTMLElement {
    connectedCallback() {
        if (this.inner) return;
        const root = this.attachShadow({ mode: 'open' }); root.innerHTML = '<input>'; this.inner = root.querySelector('input');
        this.inner.oninput = () => this.after(this.getAttribute('aria-label') + ' holds ' + this.inner.value);
    }
    focus() {
        const name = this.getAttribute('aria-label');
        if (name.startsWith('ask') && !this.told) { this.told = true; alert('first'); }
        this.inner.focus();
    }
}
customElements.define('x-host', Host); customElements.define('x-editor', class extends Host {});
const made = root => { root.getElementById('handler').onclick = () => {}; root.getElementById('drop').ondrop = () => {}; };
</script>"""
INNER = SCRIPT + CONTENT + "<script>made(document);</script>"


def rooted(mode):
    return SCRIPT + ("<div id=holder></div><script>const root = holder.attachShadow({ mode: '%s' });"
                     "root.innerHTML = %s; made(root);</script>" % (mode, json.dumps(CONTENT)))


PLACES = {
    "page": INNER,
    "iframe": "<iframe src=/inner width=600 height=600></iframe>",
    "other-host": "<iframe src='http://localhost:%(port)d/inner' width=600 height=600></iframe>",
    "other-port": "<iframe src='http://127.0.0.1:%(other)d/inner' width=600 height=600></iframe>",
    "open-root": rooted("open"),
    "closed-root": rooted("closed"),
    "throwing": SCRIPT + "".join(html for html, _ in THROWS.values()) + "<button>editor</button><script>made(document);</script>",
}
# Firefox gives a closed shadow root to nobody.
GAPS = {("firefox", "closed-root"): "Firefox gives no closed shadow root"}
# The element each tool focuses, whose class hands the focus to an input inside it.
FOCUS = {"press_key": "host", "fill_input": "editor", "press_key-dialog": "asking", "fill_input-dialog": "asker"}


def serve(pages):
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            body = ("<!doctype html><html lang=en><head><title>t</title><link rel=icon href=data:,></head><body>%s</body></html>"
                    % pages.get(self.path.strip("/"), "")).encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    httpd.daemon_threads = True
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    return httpd


def outlined(server):
    """The lines of the snapshot, by the name each has, once the page and its frame are there."""
    for _ in range(30):
        text = server.call("snapshot", {}).text
        if '"editor"' in text:
            break
        time.sleep(0.1)
    return {re.search(r'"([^"]*)"', line)[1]: line.strip().lstrip("- ") for line in text.splitlines()[1:] if '"' in line}


def not_typed(server, lines, tool, name):
    """Why the input inside the element `name` does not hold the `q` that `tool` typed into the element, if it does not."""
    ref = lambda name: re.search(r"\[ref=([^\]]+)\]", lines.get(name, "[ref=none]"))[1]
    tool, _, dialog = tool.partition("-")
    typed = {"selector": ref(name), **({"key": "q"} if tool == "press_key" else {"text": "q"})}
    said = server.call(tool, typed)
    if dialog:
        closed = server.call("handle_dialog", {"accept": True})
        if closed.is_error:
            return "no dialog opened: %s, %s" % (said.short(90), closed.short(90))
        server.call("click_element", {"selector": ref("plain")})  # Takes the focus away.
        said = server.call(tool, typed)
    held = "%s holds q" % name
    return "" if held in server.call("find_in_snapshot", {"text": held}).text.partition("\n")[2] else said.short(200)


def cells(server, base, place):
    """The outcome of each cell of `place`: empty when it holds."""
    server.call("navigate", {"url": "%s/%s" % (base, place)})
    lines = outlined(server)
    for what, (_, wanted) in (THROWS if place == "throwing" else SHOWN).items():
        name = re.search(r'"([^"]*)"', wanted)[1]
        got = re.sub(r" \[ref=[^\]]+\]", "", lines.get(name, "no line")).rstrip(":")
        yield what, "" if got == wanted else "got %s, wanted %s" % (got, wanted)
    for tool, name in FOCUS.items() if place != "throwing" else ():
        yield tool, not_typed(server, lines, tool, name)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", help="a place, or place:what")
    parser.add_argument("--visible", action="store_true")
    args = parser.parse_args()

    pages = {}
    other, httpd = serve(pages), serve(pages)
    ports = {"port": httpd.server_port, "other": other.server_port}
    pages.update({place: body % ports if "%(" in body else body for place, body in PLACES.items()}, inner=INNER)
    server = Server([args.bin, "--browser", args.browser] + ([] if args.visible else ["--headless"]), timeout=120)
    place_wanted, _, what_wanted = (args.only or "").partition(":")
    failures = count = 0
    try:
        for place in PLACES:
            if place_wanted and place != place_wanted:
                continue
            if (args.browser, place) in GAPS:
                print("SKIP %-12s %s" % (place, GAPS[args.browser, place]), flush=True)
                continue
            for what, problem in cells(server, "http://127.0.0.1:%d" % httpd.server_port, place):
                if what_wanted and what != what_wanted:
                    continue
                count += 1
                failures += bool(problem)
                print("%s %-12s %-11s %s" % ("FAIL" if problem else "PASS", place, what, problem), flush=True)
    finally:
        server.close()
        httpd.shutdown()
        other.shutdown()
    print("Given matrix (%s): %d cells, %d failure(s)" % (args.browser, count, failures))
    return 1 if failures or not count else 0


if __name__ == "__main__":
    sys.exit(main())
