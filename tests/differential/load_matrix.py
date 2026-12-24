"""What prepares a page load, on one browser (#382): the `init_script` of
navigate and reload, and the `body_file` of mock_route.

`script/...`: a script that declares every kind of name must have run once,
before the first script of the page, in each document the tab gets (the
first load, a reload, another site, a redirect, a link, a page with a
strict CSP and Trusted Types) and in its frames (of its origin, of another,
nested, sandboxed, srcdoc, blank, data:, an <object>), whose first script
says what it saw; `evaluate_js` must read its names too, as they are now.
Another script replaces it, '' takes it back, another tab and a popup never
get it. A load that fails has set it too: the next one runs it. What it
throws must be listed once, at the script's own URL and line, in the page
and in a frame of another origin; one that does not compile must be
refused, saying where, with nothing loaded or run and the one before kept.
What the page sees of one that throws midway, and of one too long for the
server to read its names, is each browser's, and the reply says the
second. `pause_on_load` must still pause at its own statement.

`file/...`: a route must answer with the file's bytes, 1.1 MB of HTML whose
scripts run or 10 MB of random ones, as they are at each request (an edit
is served on the next reload), and to 40 requests at once. A file that is gone, too large, or a symlink
repointed out of the upload roots when the request comes must fail it, with
the reason in list_routes; one that is so when the route is made must be
refused.

Usage (from the repository root):
    python3 -I tests/differential/load_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only cell] [--visible]
Exits 1 when a cell fails.
"""

import argparse
import base64
import hashlib
import json
import os
import re
import shutil
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "tests", "compare"))

from mcp_client import Server  # noqa: E402

URL = "browser-control-mcp://init_script"
PNG = base64.b64decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==")

SCRIPT = """function helper() { return 'h' }
async function later() { return 'a' }
var v = 1;
let l = [];
const c = () => l.length;
const {d, e: [f]} = {d: 4, e: [5]};
class K {}
window.w = 2;
l.push(location.pathname);
window.ran = (window.ran ?? 0) + 1;"""
NAMES = ["helper", "later", "v", "l", "c", "d", "f", "K", "w"]
SEES = "[%s, window.ran].join(' ')" % ", ".join("typeof " + name for name in NAMES)
ALL = "function function number object function number number function number 1"
NONE = "undefined " * len(NAMES)

# The frames of /frames; %(other)s is the other site.
FRAMES = {
    "same": "<iframe name=same src=/inner></iframe>",
    "cross": "<iframe name=cross src=%(other)s/inner></iframe>",
    "nested": "<iframe name=outer src=%(other)s/outer></iframe>",
    "sandboxed": "<iframe name=sandboxed sandbox=allow-scripts src=/inner></iframe>",
    "srcdoc": "<iframe name=srcdoc srcdoc=\"%(tells)s\"></iframe>",
    "object": "<object name=object type=text/html data=/inner></object>",
    "data": "<iframe name=data src=\"data:text/html,%(tells)s\"></iframe>",
}
TELLS = "<script nonce=a>top.postMessage(name + ': ' + %s, '*')</script>" % SEES
# Those a script of the page adds: one it loads later, one of a blob: page.
ADDED = """<script>
const add = (name, src) => { const f = document.createElement('iframe'); f.name = name; if (src) f.src = src; document.body.append(f); return f };
add('blob', URL.createObjectURL(new Blob([%s], {type: 'text/html'})));
const late = add('late'); setTimeout(() => { late.src = '/inner' }, 50);
</script>"""


class Pages(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    port = 0

    def log_message(self, *args):
        pass

    def do_GET(self):
        path = self.path.split("?")[0]
        if path == "/redirect":
            self.send_response(302)
            self.send_header("Location", "/page")
            self.send_header("Content-Length", "0")
            return self.end_headers()
        other = "http://%s:%d" % ("localhost" if "127.0.0.1" in self.headers["Host"] else "127.0.0.1", self.port)
        head = "<!doctype html><title>%s</title><script nonce=a>window.seen = %s</script>" % (path, SEES)
        body, extra = "<p>page</p>", []
        if path == "/strict":
            extra = [("Content-Security-Policy", "default-src 'none'; script-src 'nonce-a';"
                      " require-trusted-types-for 'script'; trusted-types 'none'")]
        elif path == "/inner":
            head = "<!doctype html>" + TELLS
        elif path == "/outer":
            head, body = "<!doctype html>" + TELLS, "<iframe name=nested src=%s/inner></iframe>" % other
        elif path == "/frames":
            head += "<script>got = {}; onmessage = e => { const [k, v] = e.data.split(': '); got[k] = v }</script>"
            tells = TELLS.replace("&", "&amp;").replace('"', "&quot;")
            body = "".join(FRAMES.values()) % {"other": other, "tells": tells} + "<iframe name=blank></iframe>"
            body += ADDED % json.dumps("<!doctype html>" + TELLS).replace("</", "<\\/")
        elif path == "/script.js":
            head, body = "window.loaded = 'network'", ""
        elif path == "/withscript":
            body = "<script src=/script.js></script>"
        data = (head + body).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/javascript" if path.endswith(".js") else "text/html")
        for name, value in extra:
            self.send_header(name, value)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


class Check(Exception):
    """What a cell found wrong."""


def body(text):
    """The JSON object a reply ends with."""
    return json.loads(text[text.index("{"):])


def expect(what, got, wanted):
    if got != wanted:
        raise Check("%s: got %r, wanted %r" % (what, got, wanted))


class Cell:
    """The calls of a cell, on a tab of its own."""

    def __init__(self, server, browser, directory):
        self.server, self.browser, self.directory = server, browser, directory
        self.site, self.other = "http://127.0.0.1:%d" % Pages.port, "http://localhost:%d" % Pages.port
        self.tab = body(self.call("open_tab"))["tab_id"]

    def call(self, tool, **args):
        if tool != "open_tab":
            args.setdefault("tab_id", self.tab)
        result = self.server.call(tool, args)
        if result.is_error:
            raise Check("%s failed: %s" % (tool, result.short(300)))
        return result.text

    def refused(self, tool, **args):
        result = self.server.call(tool, dict(args, tab_id=self.tab))
        if not result.is_error:
            raise Check("%s was not refused: %s" % (tool, result.short(200)))
        return result.short(600)

    def js(self, code):
        return body(self.call("evaluate_js", expression=code)).get("value")

    def until(self, code, wanted, what):
        for _ in range(40):
            got = self.js(code)
            if got == wanted:
                return
            time.sleep(0.05)
        expect(what, got, wanted)

    def goto(self, path, site=None, **args):
        return self.call("navigate", url=(site or self.site) + path, **args)

    def logged(self):
        """The console's lines, without the header and the stacks."""
        time.sleep(0.3)
        lines = self.call("get_console_logs").strip().splitlines()[1:]
        return [line for line in lines if re.match(r"\[\w+\]", line)]

    def file(self, name, data):
        path = os.path.join(self.directory, name)
        with open(path, "wb") as f:
            f.write(data)
        return path

    def last_error(self):
        return body(self.call("list_routes"))["routes"][-1].get("last_error", "")


def script_first(cell):
    reply = cell.goto("/page", init_script=SCRIPT)
    if "init_script is set" not in reply:
        raise Check("the reply does not say it is set: " + reply[:200])
    expect("the page's first script", cell.js("seen"), ALL)


def later_load(move):
    """A cell where `move` gets the tab another document after the first."""
    def run(cell):
        script_first(cell)
        path = move(cell)
        cell.until("location.pathname", path, "where the tab is")
        cell.until("window.seen", ALL, "the page's first script")
    return run


def by_link(cell):
    cell.call("evaluate_js", expression="setTimeout(() => { location.href = '/linked' }, 0); 1")
    cell.call("wait_for", url="/linked")
    return "/linked"


def script_reload(cell):
    cell.goto("/page")
    expect("without it", cell.js("seen"), NONE)
    cell.call("reload", init_script=SCRIPT)
    expect("the reload that sets it", cell.js("seen"), ALL)
    if "init_script is set" not in cell.call("reload"):
        raise Check("a later reload does not say it is set")
    expect("a later reload", cell.js("seen"), ALL)


def script_back(cell):
    """A page restored from the back-forward cache keeps what it had; one
    loaded again gets it again: once either way."""
    script_first(cell)
    cell.goto("/other", site=cell.other)
    cell.call("navigate", history="back")
    expect("the page gone back to", cell.js("[location.pathname, seen].join()"), "/page," + ALL)


def script_names(cell):
    """evaluate_js reads its names, as they are now, and the page takes
    over one it declares."""
    script_first(cell)
    expect("its names", cell.js("[helper(), await later(), v, c(), d, f, new K() instanceof K, l[0]].join()"),
           "h,a,1,1,4,5,true,/page")
    expect("a change", cell.js("l.push('x'); c()"), 2)
    cell.call("evaluate_js", expression="window.s = document.createElement('script'); s.textContent = 'var d = 9'; document.head.append(s)")
    expect("a name the page declares", cell.js("d"), 9 if cell.browser == "firefox" else 4)


def script_use_strict(cell):
    cell.goto("/page", init_script="'use strict';\n" + SCRIPT)
    expect("the page's first script", cell.js("seen"), ALL)


def script_frames(cell):
    cell.goto("/frames", init_script=SCRIPT)
    wanted = {name: ALL for name in [*FRAMES, "outer", "blob", "late"]}
    cell.until("JSON.stringify(got, Object.keys(got).sort())", json.dumps(wanted, separators=(",", ":"), sort_keys=True), "the frames' first scripts")
    expect("a frame without a page", cell.js("frames.blank.eval(%s)" % json.dumps(SEES)), ALL)


def script_other_tab(cell):
    """Neither another tab nor a popup of the page gets it."""
    script_first(cell)
    cell.call("evaluate_js", expression="window.p = open('/popup'); 1", user_gesture=True)
    cell.until("window.p?.seen ?? 'loading'", NONE, "a popup")
    other = body(cell.call("open_tab", url=cell.site + "/page"))["tab_id"]
    expect("another tab", body(cell.call("evaluate_js", expression="seen", tab_id=other))["value"], NONE)
    cell.call("close_tab", tab_id=other)


def script_replaced(cell):
    script_first(cell)
    cell.goto("/page", init_script="window.second = 1")
    expect("the first", cell.js("seen"), NONE)
    expect("the second", cell.js("second"), 1)
    reply = cell.call("reload", init_script="")
    if "no init_script is set any more" not in reply:
        raise Check("the reply does not say it was removed: " + reply[-200:])
    expect("once removed", cell.js("[seen, typeof second].join()"), NONE + ",undefined")
    if "init_script" in cell.call("reload"):
        raise Check("a later reload still speaks of it")


def script_removed_while_busy(cell):
    """Taken back while a script keeps the page busy for longer than the
    server waits: the browser does as the page answers, before the next."""
    script_first(cell)
    cell.call("evaluate_js", expression="setTimeout(() => { const t = Date.now(); while (Date.now() - t < 13000); }, 200); 1")
    time.sleep(0.4)
    started = time.time()
    reply = cell.goto("/later", init_script="")
    expect("the page was busy", time.time() - started > 10, True)
    expect("the reply says so", "no init_script is set any more" in reply, True)
    expect("the next page", cell.js("[location.pathname, seen].join()"), "/later," + NONE)


def script_storage(cell):
    """It runs in the page's origin, and in no other document on the way."""
    code = "localStorage.setItem('k', 'v'); console.log('ran at ' + location.pathname)"
    for path in ("/one", "/two"):
        cell.goto(path, init_script=code)
        expect("the page's storage", cell.js("localStorage.getItem('k')"), "v")
        lines = [line for line in cell.logged() if path in line]
        expect("what it logged", lines, ["[log] ran at %s @ %s:1" % (path, URL)])
        cell.call("get_console_logs", clear=True)


def throwing(code, line, text):
    """A cell where the script throws at `line`."""
    def run(cell):
        cell.goto("/page", init_script=code)
        expect("the page still loads", cell.js("document.querySelector('p').textContent"), "page")
        lines = cell.logged()
        if len(lines) != 1 or text not in lines[0] or not lines[0].endswith("@ %s:%d" % (URL, line)):
            raise Check("the log has %r" % lines)
    return run


def script_throws_in_a_frame(cell):
    code = "\nif (self !== top && location.pathname === '/inner') document.body.append('x')"
    cell.goto("/frames", init_script=code)
    lines = [line for line in cell.logged() if "[error]" in line]
    # One a frame: the console folds those next to each other. On Firefox a
    # frame of the page's origin still has the address of its blank page
    # then (not the late one, whose blank page it left).
    times = sum(int((re.search(r"\[x(\d+)\]$", line) or [0, 1])[1]) for line in lines)
    expect("the frames' errors", times, 6 if cell.browser == "chrome" else 4)
    if any("@ %s:2" % URL not in line for line in lines):
        raise Check("the log has %r" % lines)


def script_throws_a_value(cell):
    cell.goto("/page", init_script="throw 3")
    lines = cell.logged()
    if len(lines) != 1 or "3" not in lines[0] or URL not in lines[0]:
        raise Check("the log has %r" % lines)


def script_throws_midway(cell):
    """What it declared before it threw is there on Chrome, as a page's
    script's; on Firefox its let, const and class are not."""
    cell.goto("/page", init_script="var v = 1; let l = 2; throw new Error('midway')")
    expect("what it declared", cell.js("[typeof v, typeof l].join()"),
           "number,number" if cell.browser == "chrome" else "number,undefined")


def script_long(cell):
    """The names of a script over 64 KiB, which on Firefox are not read:
    the reply says so."""
    reply = cell.goto("/page", init_script="var v = 1; let l = 2; /*%s*/" % ("x" * 70_000))
    chrome = cell.browser == "chrome"
    expect("what it declared", cell.js("[typeof v, typeof l].join()"), "number,number" if chrome else "number,undefined")
    expect("the reply says so", "let, const or class" in reply, not chrome)


def script_failed_load(cell):
    """The load that sets it fails: the next one runs it, and says so."""
    said = cell.refused("navigate", url="http://127.0.0.1:9/", init_script="window.second = 1")
    expect("the refusal", "Navigation failed" in said, True)
    expect("the next load says so", "init_script is set" in cell.goto("/page"), True)
    expect("it ran", cell.js("second"), 1)


def script_syntax(cell):
    """Refused, with nothing loaded and the one before kept."""
    script_first(cell)
    for code, at in (("let = = 3", (1, 7)), ("window.x = 1;\nfoo(;", (2, 5)), ("return 1", (1, 1)),
                     ("'use strict'; with (x) {}", (1, 15)), ("let a;\nlet a", (2, 5)), ("\nawait 1", (2, 1)),
                     ("};window.x = 1;function f() {", (1, 1)), ("});window.x = 1;(function () {", (1, 1)), ("new.target", (1, 1))):
        said = cell.refused("navigate", url=cell.site + "/other", init_script=code)
        found = re.search(r"SyntaxError: .*\(line (\d+), column (\d+)\)", said)
        # The browsers point at a little before or after the same place.
        if not found or int(found[1]) != at[0] or abs(int(found[2]) - at[1]) > 6:
            raise Check("%r says %s" % (code, said))
    expect("where the tab is", cell.js("[location.pathname, typeof x].join()"), "/page,undefined")
    cell.call("reload")
    expect("the one before", cell.js("seen"), ALL)
    # What a script may have, a block or a function not
    for code in ("var twice = 1; function twice() {} // a comment", "function twice() {} var twice = 1",
                 "'use strict'; function f() {} function f() {} window.twice = 1", "async function twice() {} var twice = 1"):
        cell.call("reload", init_script=code)
        expect("a name declared twice", cell.js("twice"), 1)


def script_paused(cell):
    """Set while the debugger pauses on every exception, and on a page
    paused by one, it pauses on nothing of the server's own."""
    cell.goto("/page")
    cell.call("pause_on_exceptions", state="all")
    before = time.time()
    cell.goto("/before", init_script=SCRIPT)
    cell.refused("reload", init_script="let = 3 4")
    expect("the page's first script", cell.js("seen"), ALL)
    cell.call("evaluate_js", expression="setTimeout(() => { throw new Error('stop') }, 0); 1")
    time.sleep(0.4)
    expect("paused", "Paused (exception)" in cell.call("call_stack"), True)
    cell.goto("/after", init_script=SCRIPT + "window.second = 2")
    expect("the page's first script", cell.js("[seen, second].join()"), ALL + ",2")
    if time.time() - before > 5:
        raise Check("it took %d s" % (time.time() - before))


def script_crash(cell):
    """It stays over a crash of the page, which cannot be given another."""
    script_first(cell)
    cell.refused("send_cdp_command", method="Page.crash")
    time.sleep(0.4)
    before = time.time()
    said = cell.refused("reload", init_script="window.second = 1")
    expect("the refusal", "page crashed" in said and "without init_script" in said and time.time() - before < 2, True)
    cell.call("reload")
    expect("the page's first script", cell.js("[seen, typeof second].join()"), ALL + ",undefined")


def script_pause_on_load(cell):
    script_first(cell)
    reply = cell.call("pause_on_load")
    if "paused before its first script runs, at pause_on_load's own" not in reply:
        raise Check("pause_on_load says " + reply[:200])
    cell.call("resume")
    cell.until("window.seen", ALL, "the page's first script, once resumed")


def file_document(cell):
    """1.1 MB of HTML in place of a page, with its scripts, edited later."""
    page = "<!doctype html><title>saved</title><script>first = 1</script>%s<script>last = document.title</script>"
    path = cell.file("page.html", (page % ("<p>%s</p>\n" % ("x" * 92) * 11000)).encode())
    expect("the size", os.path.getsize(path) > 1_100_000, True)
    reply = cell.call("mock_route", url_pattern="*/page", body_file=path, content_type="text/html")
    if "with the file" not in reply or "Content-Type" in reply.split("\n")[0]:
        raise Check("the reply says " + reply[:300])
    cell.goto("/page")
    expect("its scripts", cell.js("[first, last, document.querySelectorAll('p').length].join()"), "1,saved,11000")
    cell.file("page.html", (page % "<p>edited</p>").encode())
    cell.call("reload")
    expect("the edit", cell.js("document.querySelector('p').textContent"), "edited")


def file_subresource(cell):
    """A script of the page, which the browser may have cached."""
    path = cell.file("script.js", b"window.loaded = 'one'")
    cell.call("mock_route", url_pattern="*/script.js", body_file=path, content_type="text/javascript")
    cell.goto("/withscript")
    expect("the file", cell.js("loaded"), "one")
    cell.file("script.js", b"window.loaded = 'two'")
    cell.call("reload")
    expect("the edit", cell.js("loaded"), "two")


def file_bytes(cell):
    cell.goto("/page")
    for size in (0, 1000, 10_000_000):
        data = os.urandom(size)
        path = cell.file("bytes.bin", data)
        cell.call("mock_route", url_pattern="*/bytes", body_file=path)
        got = cell.js("const b = await (await fetch('/bytes')).arrayBuffer(); const h = new Uint8Array(await crypto.subtle.digest('SHA-256', b));"
                      " [...h].map(x => x.toString(16).padStart(2, '0')).join('')")
        expect("the hash of %d bytes" % size, got, hashlib.sha256(data).hexdigest())
    path = cell.file("dot.png", PNG)
    cell.call("mock_route", url_pattern="*/dot", body_file=path, content_type="image/png")
    expect("an image", cell.js("const i = new Image(); i.src = '/dot'; await i.decode(); i.naturalWidth"), 1)


def file_many(cell):
    """40 requests at once for a file of 2 MB: each gets it whole."""
    data = os.urandom(2_000_000)
    cell.goto("/page")
    cell.call("mock_route", url_pattern="*/many*", body_file=cell.file("many.bin", data))
    got = cell.js("const one = async i => { const h = await crypto.subtle.digest('SHA-256', await (await fetch('/many?' + i)).arrayBuffer());"
                  " return [...new Uint8Array(h)].map(x => x.toString(16).padStart(2, '0')).join('') };"
                  " const all = await Promise.all([...Array(40).keys()].map(one)); [all.length, ...new Set(all)].join()")
    expect("the hashes", got, "40," + hashlib.sha256(data).hexdigest())


def file_in_a_frame(cell):
    path = cell.file("frame.html", b"<!doctype html><script>top.postMessage(name + ': file', '*')</script>")
    cell.call("mock_route", url_pattern="*/inner", body_file=path, content_type="text/html")
    cell.goto("/frames")
    cell.until("[got.same, got.cross, got.sandboxed].join()", "file,file,file", "the frames' pages")


def file_unreadable(cell):
    """What a file has become when a request comes fails it, saying why."""
    outside = tempfile.mkdtemp(prefix="bcm-outside-")
    try:
        secret = os.path.join(outside, "secret.txt")
        with open(secret, "w") as f:
            f.write("secret")
        cell.goto("/page")
        path = cell.file("later.txt", b"now")
        link = os.path.join(cell.directory, "link.txt")
        os.symlink(path, link)
        get = "await fetch('/later').then(r => r.text(), () => 'failed')"
        cell.call("mock_route", url_pattern="*/later", body_file=link)
        expect("the file", cell.js(get), "now")
        os.remove(link)
        os.symlink(secret, link)
        expect("a symlink repointed outside", cell.js(get), "failed")
        expect("why", "is outside the upload roots" in cell.last_error(), True)
        os.remove(link)
        expect("a file that is gone", cell.js(get), "failed")
        expect("why", cell.last_error(), "the file does not exist")
        cell.file("link.txt", b"x" * 10_000_001)
        expect("a file too large", cell.js(get), "failed")
        expect("why", "at most 10000000" in cell.last_error(), True)
        cell.file("link.txt", b"back")
        expect("the file again", cell.js(get), "back")
        # And refused when the route is made
        os.symlink(secret, os.path.join(cell.directory, "out.txt"))
        for bad, says in ((secret, "is outside the upload roots"), (os.path.join(cell.directory, "out.txt"), "is outside the upload roots"),
                          (os.path.join(cell.directory, "none"), "does not exist"), (cell.directory, "is not a file"), ("later.txt", "not an absolute path")):
            said = cell.refused("mock_route", url_pattern="*", body_file=bad)
            if says not in said:
                raise Check("%s says %s" % (bad, said))
        said = cell.refused("mock_route", url_pattern="*", body_file=path, abort=True)
        expect("with abort", "body_file" in said, True)
    finally:
        shutil.rmtree(outside, ignore_errors=True)


def file_untyped(cell):
    """Without a content_type the reply says so."""
    path = cell.file("untyped.html", b"<!doctype html><p>untyped")
    reply = cell.call("mock_route", url_pattern="*/page", body_file=path)
    if "It has no Content-Type" not in reply:
        raise Check("the reply says " + reply[:300])


CELLS = {
    "script/first": script_first,
    "script/reload": script_reload,
    "script/other-site": later_load(lambda cell: cell.goto("/there", site=cell.other) and "/there"),
    "script/redirect": later_load(lambda cell: cell.goto("/redirect") and "/page"),
    "script/link": later_load(by_link),
    "script/strict-csp": later_load(lambda cell: cell.goto("/strict") and "/strict"),
    "script/back": script_back,
    "script/names": script_names,
    "script/use-strict": script_use_strict,
    "script/frames": script_frames,
    "script/other-tab": script_other_tab,
    "script/replaced": script_replaced,
    "script/removed-while-busy": script_removed_while_busy,
    "script/storage": script_storage,
    "script/throws": throwing("\n\ndocument.body.append('x')", 3, "TypeError"),
    "script/throws-deep": throwing("function f() {\n  throw new Error('boom')\n}\nf()", 2, "Uncaught Error: boom"),
    "script/throws-later": throwing("\nsetTimeout(() => { throw new Error('later') }, 0)", 2, "Uncaught Error: later"),
    "script/rejects": throwing("\nPromise.reject(new Error('no'))", 2, "Uncaught (in promise) Error: no"),
    "script/throws-in-a-frame": script_throws_in_a_frame,
    "script/throws-a-value": script_throws_a_value,
    "script/throws-midway": script_throws_midway,
    "script/long": script_long,
    "script/failed-load": script_failed_load,
    "script/syntax": script_syntax,
    "script/paused": script_paused,
    "script/crash": script_crash,
    "script/pause-on-load": script_pause_on_load,
    "file/document": file_document,
    "file/subresource": file_subresource,
    "file/bytes": file_bytes,
    "file/many": file_many,
    "file/frames": file_in_a_frame,
    "file/unreadable": file_unreadable,
    "file/untyped": file_untyped,
}


# The cells a browser cannot run, and why: skipped, not failed.
GAPS = {
    ("firefox", "script/crash"): "no command crashes a page",
    ("firefox", "script/pause-on-load"): "pause_on_load is Chrome's",
}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", help="a cell, or the start of some")
    parser.add_argument("--visible", action="store_true")
    args = parser.parse_args()

    http = ThreadingHTTPServer(("127.0.0.1", 0), Pages)
    Pages.port = http.server_address[1]
    threading.Thread(target=http.serve_forever, daemon=True).start()
    root = tempfile.mkdtemp(prefix="bcm-load-")
    command = [args.bin, "--browser", args.browser, "--tool-groups", "all", "--upload-root", root]
    server = Server(command + ([] if args.visible else ["--headless"]), timeout=120)
    failures = cells = 0
    try:
        for name, run in CELLS.items():
            if args.only and not name.startswith(args.only):
                continue
            gap = GAPS.get((args.browser, name))
            if gap:
                print("SKIP %-26s %s" % (name, gap), flush=True)
                continue
            cells += 1
            directory = os.path.join(root, name.replace("/", "-"))
            os.mkdir(directory)
            detail, cell = "", None
            try:
                cell = Cell(server, args.browser, directory)
                run(cell)
            except (Check, ValueError, KeyError) as wrong:
                detail = str(wrong) or repr(wrong)
                failures += 1
            if cell:
                server.call("close_tab", {"tab_id": cell.tab})
            print("%s %-26s %s" % ("FAIL" if detail else "PASS", name, detail), flush=True)
    finally:
        server.close()
        http.shutdown()
        shutil.rmtree(root, ignore_errors=True)
    print("Load matrix (%s): %d cells, %d failure(s)" % (args.browser, cells, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
