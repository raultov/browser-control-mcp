"""Every input action whose handler opens a dialog, on one browser.

A JavaScript dialog blocks the page from the moment it opens: the command
that caused it gets no answer until the dialog closes. ISSUE-11 made a
click a dialog interrupted a success noting the dialog; #305 found such a
click on a background Chrome tab answering after the 10 s command timeout
(the page was hidden again while the dialog blocked it), and #307
fill_input failing for a `<select>` option it had picked. Here each input
action, on the tab in front and on a tab in the background, must answer
within 2 s and name the dialog. An action whose effect happened (a click,
a key, an option picked, a value set, a drop) succeeds; one the dialog
stopped part-way (typing, a form before its last field) fails saying what
was not done. Once the dialog is closed the page must have the effect, and
a background page must be hidden again.

A dialog a timer of the page opens while an action is still sending its
input (a drag between two of its moves, a long text between two of its
keys) is no handler's: a browser drops the input it sends to the page
while it is open. Chrome answered each event at once, and the drag
reported a drop the page never got; the action must fail naming the
dialog (on Firefox a drag whose moves go on once the dialog is closed
notes it instead).

On a hidden Firefox page a timer waits 1 s: the drag's timer of 150 ms
opens its dialog after the drag answered, and no reply can name a dialog
that opens after it (1.7.0 did, as it waited 1 s for every action on a
tab in the background). That cell is skipped, saying why.

A handler that opens several dialogs, one as the last closes, must have
handle_dialog name each as it closes it, with a call between or none, and
though they say the same: on Firefox the next dialog was forgotten as the
last closed, and closed later as `"dialog": null` (#363; it depends on
which event is read first, so each chain runs several times). Each reply
must also name the dialog that is open now, `next_dialog`, and the last one
none (#370): also when the handler works for 300 ms between two, and in a
frame of another origin, whose process the page's own answers say nothing of.

A tool that reads the page while it is busy, which then opens a dialog,
must answer within 2 s too: on Chrome failing with the dialog named (its
command waits for the page: snapshot, find_in_snapshot and a selector in a
frame of another origin waited 10 to 30 s, the last then saying that the
frame was not known); Firefox answers the read while the dialog is open.

A tool that changes what the page sees (`set_offline`, `emulate`), and then asks
the page, must not deny the change when the page opens a dialog for it: it
succeeds, or fails naming the dialog and saying that its effect may have
happened, which the page must see once the dialog is closed. With a frame of
another origin, which takes the change after the page, set_offline on Chrome
said that a dialog was open on the tab, to be closed first (#438).

A page that opens a dialog as capture_screenshot scrolls to an element, however
it notices, must be where it was once the dialog is closed, and the capture
answer at once: Chrome runs nothing of the page meanwhile, and it stayed at the
element (#423), some captures waiting 10 s. On Firefox the capture succeeds with
the dialog open, or before the page notices, also of what is to the left of
where a right-to-left page opens, captured another way (#424).

Usage (from the repository root):
    python3 -I tests/differential/dialog_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only cell]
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

# Each control opens a dialog from one of its handlers; window.seen logs
# what the controls got.
PAGE = b"""<!doctype html><html><head><link rel=icon href=data:,><style>
body { margin: 0 } .c { position: absolute; width: 120px; height: 30px }
</style></head><body>
<button class=c id=bc style="left: 10px; top: 10px" onclick="alert('click')">bc</button>
<div class=c id=hv style="left: 10px; top: 60px; background: #ddd" onmouseover="if (!window.hovered) { window.hovered = 1; alert('hover') }">hv</div>
<input class=c id=pk style="left: 10px; top: 110px" onkeydown="if (event.key === 'Enter') alert('key')">
<input class=c id=tk style="left: 10px; top: 160px" onkeydown="if (event.key === 'c') alert('typing')">
<input class=c id=tf style="left: 10px; top: 260px" oninput="if (this.value === '') alert('emptied')" value=old>
<select class=c id=sl style="left: 200px; top: 10px" onchange="confirm('select')"><option>a</option><option>b</option></select>
<input class=c id=dt type=date style="left: 200px; top: 60px" onchange="alert('date')">
<input class=c id=f1 style="left: 200px; top: 110px">
<select class=c id=f2 style="left: 200px; top: 160px" onchange="confirm('form')"><option>a</option><option>b</option></select>
<input class=c id=f3 style="left: 200px; top: 210px">
<div class=c id=dg draggable=true style="left: 400px; top: 10px; background: #ccc">dg</div>
<div class=c id=dz style="left: 400px; top: 110px; background: #eee" ondrop="alert('drop')">dz</div>
<div class=c id=ld style="left: 400px; top: 210px; background: #ccc" onmousedown="setTimeout(() => alert('late drag'), 150)">ld</div>
<input class=c id=lk style="left: 200px; top: 260px" onkeydown="if (event.key === 'b') setTimeout(() => alert('late key'), 0)">
<button class=c id=ch style="left: 10px; top: 310px" onclick="alert('one'); const ok = confirm('two'); chained = ok + ':' + prompt('three', 'dflt')">ch</button>
<button class=c id=cb style="left: 400px; top: 310px" onclick="alert('one'); for (const t = Date.now(); Date.now() - t < 300;); chained = String(confirm('two'))">cb</button>
<button class=c id=cs style="left: 200px; top: 310px" onclick="alert('same'); alert('same'); alert('same'); chained = 'done'">cs</button>
<script>window.seen = []; window.chained = '';
const note = e => seen.push(e.type + ':' + (e.target.id || e.target.tagName));
for (const k of ['mouseover', 'click', 'keydown', 'change', 'drop']) addEventListener(k, note, true);
document.getElementById('dz').addEventListener('dragover', e => e.preventDefault());
const value = id => document.getElementById(id).value;
</script></body></html>"""

# A page holding PAGE in a frame of another origin (`localhost`), at its
# own corner.
FRAMING = b"""<!doctype html><html><head><link rel=icon href=data:,></head><body style="margin: 0">
<iframe id=framed style="border: 0; width: 700px; height: 400px" src="http://localhost:%d/page.html"></iframe>
<script>function late() { setTimeout(() => { for (const t = Date.now(); Date.now() - t < 400;); alert('late') }, 30); return 1 }</script>
</body></html>"""

# Each cell: the tool, its arguments, whether the action completed (a
# success) or stopped part-way (an error), and an expression true once the
# dialog is closed (either by browser where they differ).
CELLS = {
    "click-selector": ("click_element", {"selector": "#bc"}, True, "seen.includes('click:bc')"),
    "click-point": ("click_element", {"x": 40, "y": 25}, True, "seen.includes('click:bc')"),
    "hover-selector": ("hover", {"selector": "#hv"}, True, "seen.includes('mouseover:hv')"),
    "hover-point": ("hover", {"x": 40, "y": 75}, True, "seen.includes('mouseover:hv')"),
    "click-hover-handler": ("click_element", {"selector": "#hv"}, False,
                            "seen.includes('mouseover:hv') && !seen.includes('click:hv')"),
    "press-key": ("press_key", {"selector": "#pk", "key": "Enter"}, True, "seen.includes('keydown:pk')"),
    "fill-select": ("fill_input", {"selector": "#sl", "text": "b"}, True, "value('sl') === 'b'"),
    "fill-date": ("fill_input", {"selector": "#dt", "text": "2026-12-11"}, True, "value('dt') === '2026-12-11'"),
    # Firefox goes on with the keys of its command once a dialog a key's
    # handler opened closes; Chrome drops the input sent while it is open.
    "fill-typing": ("fill_input", {"selector": "#tk", "text": "abcdef"}, False,
                    {"chrome": "value('tk') === 'abc'", "firefox": "value('tk') === 'abcdef'"}),
    "fill-readied": ("fill_input", {"selector": "#tf", "text": "xyz"}, False, "!value('tf').includes('x')"),
    "fill-form-last": ("fill_form", {"fields": [{"selector": "#f1", "value": "one"}, {"selector": "#f2", "value": "b"}]},
                       True, "value('f1') === 'one' && value('f2') === 'b'"),
    "fill-form-first": ("fill_form", {"fields": [{"selector": "#f2", "value": "b"}, {"selector": "#f3", "value": "three"}]},
                        False, "value('f2') === 'b' && value('f3') === ''"),
    "drag": ("drag", {"from": "#dg", "to": "#dz"}, True, "seen.includes('drop:dz')"),
    # A dialog a timer opens while the action still sends its input.
    "drag-late-dialog": ("drag", {"from": "#ld", "to": "#dz"}, {"chrome": False, "firefox": True}, "true"),
    "typing-late-dialog": ("fill_input", {"selector": "#lk", "text": "ab" + "c" * 300}, False,
                           "value('lk').length < 302"),
}

# What a reply must say, besides naming the dialog.
SAYS = {
    "click-hover-handler": "nothing was clicked",
    "fill-typing": "may hold only part of the text",
    "drag-late-dialog": "late drag",
    "typing-late-dialog": "late key",
    "fill-readied": "nothing was typed",
    "fill-form-first": "#f3",
}

# Each chain: the page, what is clicked, the answers, the dialogs they must
# name, and what the page then holds (None: it is in a frame).
CHAINS = {
    "chain": ("/page.html", {"selector": "#ch"}, [{"accept": True}, {"accept": True}, {"accept": True, "prompt_text": "abc"}],
              [("alert", "one"), ("confirm", "two"), ("prompt", "three")], "true:abc"),
    "chain-dismissed": ("/page.html", {"selector": "#ch"}, [{"accept": True}, {"accept": False}, {"accept": False}],
                        [("alert", "one"), ("confirm", "two"), ("prompt", "three")], "false:null"),
    "chain-same-text": ("/page.html", {"selector": "#cs"}, [{"accept": True}] * 3, [("alert", "same")] * 3, "done"),
    "chain-busy": ("/page.html", {"selector": "#cb"}, [{"accept": True}] * 2, [("alert", "one"), ("confirm", "two")],
                   "true"),
    "chain-frame": ("/framing.html", {"x": 40, "y": 325}, [{"accept": True}] * 3,
                    [("alert", "one"), ("confirm", "two"), ("prompt", "three")], None),
}
CHAIN_ROUNDS = 6
# 1.20.2 left the second dialog of this one unnamed in 5 of 72 rounds on
# Firefox, which answered the server's script as it opened that dialog and
# announced it later than the server waited.
BUSY_ROUNDS = 20

# Each read of FRAMING while it is busy, before its dialog: the tool and its
# arguments ({frame}: the frame's ref).
READS = {
    "read-snapshot": ("snapshot", {}),
    "read-snapshot-element": ("snapshot", {"selector": "#framed"}),
    "read-snapshot-frame": ("snapshot", {"selector": "{frame}"}),
    "read-find": ("find_in_snapshot", {"text": "bc"}),
    "read-evaluate": ("evaluate_js", {"expression": "1"}),
    "read-css": ("get_css_styles", {"selector": "#framed"}),
    "read-screenshot": ("capture_screenshot", {}),
    "read-audit": ("audit_page", {}),
    "read-scroll": ("scroll", {"selector": "#framed"}),
    "read-scroll-frame": ("scroll", {"selector": "{frame} >>> #bc"}),
    "read-wait-frame": ("wait_for", {"selector": "{frame} >>> #bc"}),
}
# The rounds of a read whose first command the dialog stops, and which goes
# on: 1.20.2 waited 10 s for its next one in 1 of 4 on Chrome.
READ_ROUNDS = {"read-screenshot": 8}

# Each change: the script of a page that opens a dialog for it, what goes before
# it, the tool and its arguments, and what the page sees then.
CHANGING = """<!doctype html><html><head><link rel=icon href=data:,></head><body>
<iframe src="http://localhost:%d/page.html"></iframe><script>let armed = false;
const seen = () => { if (armed) { armed = false; alert('seen') } };
const media = query => matchMedia(query).addEventListener('change', seen); %s</script></body></html>"""
CHANGES = {
    "change-offline": ("addEventListener('offline', seen)", None, "set_offline", {"offline": True}, "!navigator.onLine"),
    "change-online": ("addEventListener('online', seen)", ("set_offline", {"offline": True}), "set_offline",
                      {"offline": False}, "navigator.onLine"),
    "change-viewport": ("addEventListener('resize', seen)", None, "emulate", {"width": 500, "height": 400},
                        "innerWidth === 500"),
    "change-scheme": ("media('(prefers-color-scheme: dark)')", None, "emulate", {"color_scheme": "dark"},
                      "matchMedia('(prefers-color-scheme: dark)').matches"),
    "change-media": ("media('print')", None, "emulate", {"media": "print"}, "matchMedia('print').matches"),
    # Chrome only: Firefox has no `navigator.connection`.
    "change-network": ("navigator.connection?.addEventListener('change', seen)", None, "emulate",
                       {"network_throttling": "slow-3g"}, "(navigator.connection?.rtt ?? 1) > 0"),
}
CHANGE_ROUNDS = 5

# A page that opens a dialog as its element, inside a box that scrolls too, is
# scrolled to: `scrolled` does once the element is in view.
SCROLLING = """<!doctype html><html %s><head><link rel=icon href=data:,></head><body style="margin: 0">
<div style="width: 3000px; height: 9000px">top</div>
<div id=box style="width: 3000px; height: 300px; overflow: auto"><div style="height: 900px"></div>
<p id=far style="height: 100px">far</p><div style="height: 900px"></div></div><div style="height: 3000px">end</div>
<script>let armed = false, always = false; const far = document.getElementById('far'), box = document.getElementById('box');
const scrolled = () => { if (!armed || far.getBoundingClientRect().top > innerHeight) return; armed = always; alert('scrolled') };
const place = () => [scrollX, scrollY, box.scrollTop].join(); %s</script></body></html>"""
SCROLLS = {
    "scroll-listener": "addEventListener('scroll', scrolled)",
    "scroll-each": "always = true; addEventListener('scroll', () => { if (armed) alert('scrolled') })",
    "scroll-box": "box.addEventListener('scroll', scrolled)",
    "scroll-timer": "setInterval(scrolled, 1)",
    "scroll-frame": "(function each() { scrolled(); requestAnimationFrame(each) })()",
    "scroll-observer": "onload = () => new IntersectionObserver(scrolled).observe(far)",
    # Chrome's capture resizes the page.
    "scroll-resize": "addEventListener('resize', scrolled)",
    # The dialog opens before the capture's first script has run.
    "scroll-busy": "function late() { armed = false; setTimeout(() => { for (const t = Date.now(); Date.now() - t < 400;); alert('scrolled') }, 30); return 1 }",
}
# Where the page is before: to the side of where it opens, and in its box.
PLACES = ((0, 0, 0), (40, 500, 30))

LIMIT_MS = 2000

# The cells whose dialog cannot open during the action: (browser, cell,
# in the background) and why.
SKIPS = {
    ("firefox", "drag-late-dialog", True): "a hidden Firefox page's timer of 150 ms waits 1 s: its dialog opens "
                                           "after the drag answered",
}


def serve():
    """PAGE at any path but FRAMING's, on 127.0.0.1 and a free port."""
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            framing = self.path == "/framing.html"
            body = FRAMING % self.server.server_port if framing else PAGE
            way, _, direction = self.path.strip("/").partition(":")
            if way in SCROLLS:
                body = (SCROLLING % (direction and "dir=" + direction, SCROLLS[way])).encode()
            if way in CHANGES:
                body = (CHANGING % (self.server.server_port, CHANGES[way][0])).encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    return httpd


def tab_of(reply):
    return json.loads(reply.text[reply.text.index("{"):])["tab_id"]


def evaluate(server, tab, expression):
    reply = server.call("evaluate_js", {"tab_id": tab, "expression": expression})
    return json.loads(reply.text).get("value")


def by_browser(value, browser):
    return value[browser] if isinstance(value, dict) else value


def run_cell(server, base, browser, cell, background):
    tool, args, completes, effect = CELLS[cell]
    completes, effect = by_browser(completes, browser), by_browser(effect, browser)
    says = by_browser(SAYS.get(cell, ""), browser)
    tab = tab_of(server.call("open_tab", {"url": base + "/page.html"}))
    front = tab_of(server.call("open_tab", {"url": base + "/page.html?front"})) if background else tab
    try:
        time.sleep(0.3)
        reply = server.call(tool, dict(args, tab_id=tab), timeout=30)
        closed = server.call("handle_dialog", {"tab_id": tab, "accept": True})
        time.sleep(0.2)
        done = evaluate(server, tab, effect)
        state = evaluate(server, tab, "document.visibilityState")
        active = json.loads(server.call("list_tabs", {}).text)["active_tab_id"]
        said = reply.text.lower()
        ok = (reply.is_error != completes and reply.ms < LIMIT_MS and "dialog" in said
              and says.lower() in said and not closed.is_error and done is True
              and state == ("hidden" if background else "visible") and active == front)
        detail = "%d ms, error %s: %s; dialog closed: %s; effect %s; then %s, active %s" % (
            reply.ms, reply.is_error, reply.short(140), not closed.is_error, done, state, active)
        return ok, detail
    finally:
        server.call("close_tab", {"tab_id": tab})
        if background:
            server.call("close_tab", {"tab_id": front})


def run_chain(server, base, cell, between):
    """The rounds of the chain `cell` that named a dialog wrong, the one
    closed or the one open next."""
    path, clicked, answers, wanted, holds = CHAINS[cell]
    wrong = []
    for turn in range(BUSY_ROUNDS if cell == "chain-busy" else CHAIN_ROUNDS):
        tab = tab_of(server.call("open_tab", {"url": base + path}))
        try:
            time.sleep(0.3 if holds is None else 0)
            server.call("click_element", dict(clicked, tab_id=tab))
            named, following = [], []
            for answer in answers:
                reply = server.call("handle_dialog", dict(answer, tab_id=tab))
                if reply.is_error:
                    raise RuntimeError("handle_dialog: " + reply.short(120))
                body = json.loads(reply.text[reply.text.index("{"):])
                for found, key in ((named, "dialog"), (following, "next_dialog")):
                    dialog = body.get(key) or {}
                    found.append((dialog.get("type"), dialog.get("message")))
                if between:
                    server.call("evaluate_js", {"tab_id": tab, "expression": "1"})
            held = holds and evaluate(server, tab, "chained")
            if named != wanted or following != wanted[1:] + [(None, None)] or held != holds:
                wrong.append("round %d named %s, then %s, the page holds %r" % (turn, named, following, held))
        finally:
            server.call("close_tab", {"tab_id": tab})
    return wrong


def run_read(server, base, browser, cell):
    """Whether the read `cell` answered in time, and what it said."""
    tool, args = READS[cell]
    tab = tab_of(server.call("open_tab", {"url": base + "/framing.html"}))
    try:
        time.sleep(0.3)
        frame = re.search(r"\[frame=(f\d+)\]", server.call("snapshot", {"tab_id": tab}).text)
        if not frame:
            return False, "the snapshot names no frame"
        args = {key: value.replace("{frame}", frame.group(1)) for key, value in args.items()}
        server.call("evaluate_js", {"tab_id": tab, "expression": "late()"})
        time.sleep(0.1)
        reply = server.call(tool, dict(args, tab_id=tab), timeout=60)
        named = reply.is_error and '"late"' in reply.text
        ok = reply.ms < LIMIT_MS and (named or browser == "firefox" and not reply.is_error)
        time.sleep(0.5)
        closed = server.call("handle_dialog", {"tab_id": tab, "accept": True})
        return ok and not closed.is_error, "%d ms, error %s: %s; dialog closed: %s" % (
            reply.ms, reply.is_error, reply.short(140), not closed.is_error)
    finally:
        server.call("close_tab", {"tab_id": tab})


def run_change(server, base, cell):
    """Whether the change `cell` holds, and its reply does not deny it."""
    _, first, tool, args, holds = CHANGES[cell]
    tab = tab_of(server.call("open_tab", {"url": base + "/" + cell}))
    try:
        time.sleep(0.2)
        if first:
            server.call(first[0], dict(first[1], tab_id=tab))
        evaluate(server, tab, "armed = true")
        reply = server.call(tool, dict(args, tab_id=tab), timeout=30)
        time.sleep(0.1)
        closed = server.call("handle_dialog", {"tab_id": tab, "accept": True})
        done = evaluate(server, tab, holds)
        told = not reply.is_error or '"seen"' in reply.text and "may have happened" in reply.text
        return told and done is True and reply.ms < LIMIT_MS, "%d ms, error %s: %s; dialog closed: %s; then the page sees it: %s" % (
            reply.ms, reply.is_error, reply.short(200), not closed.is_error, done)
    finally:
        server.call("close_tab", {"tab_id": tab})


def capture_from(server, base, cell, place):
    """Captures the element of the page `cell`, scrolled to `place`, and closes
    the dialogs it opened: the reply, where the page was and is, and how many."""
    tab = tab_of(server.call("open_tab", {"url": base + "/" + cell}))
    try:
        evaluate(server, tab, "(scrollTo(%d, %d), box.scrollTop = %d, 1)" % place)
        time.sleep(0.2)
        before = evaluate(server, tab, "armed = true, place()")
        busy = cell.startswith("scroll-busy")
        if busy:
            evaluate(server, tab, "late()")
            time.sleep(0.1)
        reply = server.call("capture_screenshot", {"tab_id": tab, "selector": "#far"}, timeout=60)
        time.sleep(0.5 if busy else 0.1)
        closed = 0
        while closed < 5 and not server.call("handle_dialog", {"tab_id": tab, "accept": True}).is_error:
            closed += 1
            time.sleep(0.1)
        return reply, before, evaluate(server, tab, "place()"), closed
    finally:
        server.call("close_tab", {"tab_id": tab})


def run_scroll(server, base, browser, cell):
    """Whether the page `cell` is back where it was once the dialog it opened
    during an element's capture is closed, the capture answering at once: with
    the image, or an error naming the dialog."""
    for x, y, inside in PLACES:
        place = (-x if cell.endswith("rtl") else x, y, inside)
        # The capture may be over before the page notices: seldom on Chrome,
        # where the cell needs the dialog.
        for _ in range(5):
            reply, before, after, closed = capture_from(server, base, cell, place)
            named = not reply.is_error or '"scrolled"' in reply.text
            if after != before or reply.ms > LIMIT_MS or not named:
                return False, "at %s, then at %s; %d ms, error %s: %s; %d dialogs closed" % (
                    before, after, reply.ms, reply.is_error, reply.short(120), closed)
            if closed or browser == "firefox":
                break
        else:
            return False, "the page opened no dialog, from %s" % before
    return True, ""


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", help="a cell")
    parser.add_argument("--visible", action="store_true")
    args = parser.parse_args()

    command = [args.bin, "--browser", args.browser, "--tool-groups", "perf,network,emulation"] + ([] if args.visible else ["--headless"])
    httpd = serve()
    base = "http://127.0.0.1:%d" % httpd.server_port
    server = Server(command, timeout=120)
    failures = count = 0
    try:
        for cell in CELLS:
            if args.only and args.only != cell:
                continue
            for background in (False, True):
                count += 1
                name = cell + (" (background)" if background else "")
                skipped = SKIPS.get((args.browser, cell, background))
                if skipped:
                    print("SKIP %-30s %s" % (name, skipped), flush=True)
                    continue
                try:
                    ok, detail = run_cell(server, base, args.browser, cell, background)
                except Exception as error:  # a cell that cannot run is a failure
                    ok, detail = False, str(error)[:220]
                failures += not ok
                print("%s %-30s %s" % ("PASS" if ok else "FAIL", name, "" if ok else detail), flush=True)
        for cell in CHAINS:
            if args.only and args.only != cell:
                continue
            for between in (False, True):
                count += 1
                name = cell + (" (a call between)" if between else "")
                try:
                    wrong = run_chain(server, base, cell, between)
                except Exception as error:  # a cell that cannot run is a failure
                    wrong = [str(error)[:220]]
                failures += bool(wrong)
                print("%s %-34s %s" % ("FAIL" if wrong else "PASS", name, "; ".join(wrong)), flush=True)
        for cell in READS:
            if args.only and args.only != cell:
                continue
            count += 1
            ok, detail, rounds = True, "", READ_ROUNDS.get(cell, 1)
            while ok and rounds:
                rounds -= 1
                try:
                    ok, detail = run_read(server, base, args.browser, cell)
                except Exception as error:  # a cell that cannot run is a failure
                    ok, detail = False, str(error)[:220]
            failures += not ok
            print("%s %-30s %s" % ("PASS" if ok else "FAIL", cell, "" if ok else detail), flush=True)
        for cell in CHANGES:
            if args.only and args.only not in (cell, "change"):
                continue
            count += 1
            ok, detail, rounds = True, "", CHANGE_ROUNDS
            while ok and rounds:
                rounds -= 1
                try:
                    ok, detail = run_change(server, base, cell)
                except Exception as error:  # a cell that cannot run is a failure
                    ok, detail = False, str(error)[:220]
            failures += not ok
            print("%s %-30s %s" % ("PASS" if ok else "FAIL", cell, "" if ok else detail), flush=True)
        for cell in [way + direction for way in SCROLLS for direction in ("", ":rtl")]:
            if args.only and args.only not in (cell, "scroll"):
                continue
            count += 1
            try:
                ok, detail = run_scroll(server, base, args.browser, cell)
            except Exception as error:  # a cell that cannot run is a failure
                ok, detail = False, str(error)[:220]
            failures += not ok
            print("%s %-30s %s" % ("PASS" if ok else "FAIL", cell, "" if ok else detail), flush=True)
    finally:
        server.close()
        httpd.shutdown()
    print("Dialog matrix (%s): %d cells, %d failure(s)" % (args.browser, count, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
