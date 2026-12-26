"""Isolated tabs (`open_tab` with `isolated`), on one browser (#384): what
is their own, what still works in them, and when it goes.

`own/...`: a normal tab and two isolated ones on the same site must each
see only their own cookies (what the page sends, reads and `cookies`
lists), storage of every kind, cached responses and service worker.

`gone/...`: once the last tab of a context closes (close_tab, the page
itself, a popup that outlived its opener) the browser must have no context
left, and the next isolated tab must start empty; nor may a tab that fails
to open leave one.

`works/...`: downloads, mocked routes, the console and network logs, the
debugger, an init_script, an emulated position (granted there alone, and
taken back there alone), input and captures must work in an isolated tab,
with the viewport other tabs have, and in the background; its popups must
be in its context.

`browser/...`: with a server of its own, an isolated tab must be there on
the first call and when no tab is left, go on when the normal ones closed,
go through the instance's proxy and its credentials, and not survive
restart_browser. The browser must be the server's own, also when another
program launches one at once and takes the port the server's was given.

`attached/...`: in a browser the server did not start, stop_browser and
close_instance (looked at while the server goes on) and the server's exit
must leave no context and no tab of theirs (Chrome's go even when the
server is killed), and a context of someone else's must be marked and never
discarded.

Usage (from the repository root):
    python3 -I tests/differential/isolation_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only cell] [--visible]
Exits 1 when a cell fails.
"""

import argparse
import base64
import json
import os
import select
import shutil
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "tests", "compare"))

from mcp_client import Server  # noqa: E402

PAGE = """<!doctype html><title>page</title><link rel=icon href='data:,'>
<script>sent = %s</script><script src=/cached.js?%s></script>
<button id=b onclick="this.textContent = 'clicked'">go</button> <input id=i>
<a id=d href=/file>file</a> <a id=p href=/popup target=_blank rel=noopener>popup</a>"""

# Every kind of storage a page keeps, written and read at once.
DATABASE = """const store = mode => new Promise((done, failed) => {
  const open = indexedDB.open('d'); open.onerror = failed;
  open.onupgradeneeded = () => open.result.createObjectStore('s');
  open.onsuccess = () => done([open.result, open.result.transaction('s', mode).objectStore('s')]) });
const asked = request => new Promise((done, failed) => { request.onsuccess = () => done(request.result); request.onerror = failed });
"""
STORE = DATABASE + """localStorage.who = '%(who)s'; sessionStorage.who = '%(who)s';
await (await caches.open('c')).put('/k', new Response('%(who)s'));
const [db, s] = await store('readwrite'); await asked(s.put('%(who)s', 'k')); db.close(); 1"""
STORED = DATABASE + """const cached = await caches.match('/k'); const [db, s] = await store('readonly');
const kept = await asked(s.get('k')); db.close();
[localStorage.who, sessionStorage.who, cached && await cached.text(), kept].map(v => v ?? '-').join()"""

WORKER = """onfetch = e => { if (e.request.url.endsWith('/swtest')) e.respondWith(new Response('from a service worker')) };
oninstall = () => skipWaiting(); onactivate = e => e.waitUntil(clients.claim())"""
REGISTER = """await navigator.serviceWorker.register('/sw.js'); await navigator.serviceWorker.ready;
if (!navigator.serviceWorker.controller) await new Promise(r => { navigator.serviceWorker.oncontrollerchange = r });
await fetch('/swtest').then(r => r.text())"""

POSITION = ("await new Promise(r => navigator.geolocation.getCurrentPosition(p => r(p.coords.latitude),"
            " e => r('refused ' + e.code), {timeout: 3000}))")
PERMISSION = "await navigator.permissions.query({name: 'geolocation'}).then(p => p.state)"


class Site(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    hits = []

    def log_message(self, *args):
        pass

    def do_GET(self):
        path, _, query = self.path.partition("?")
        Site.hits.append(self.path)
        kind, extra = "text/html", [("Cache-Control", "no-store")]
        if path == "/cached.js":
            kind, extra, text = "text/javascript", [("Cache-Control", "max-age=3600")], "window.cached = 1"
        elif path == "/sw.js":
            kind, text = "text/javascript", WORKER
        elif path == "/swtest":
            kind, text = "text/plain", "from the network"
        elif path == "/file":
            kind, text = "text/plain", "a file"
            extra.append(("Content-Disposition", "attachment; filename=file.txt"))
        else:
            if path == "/login":
                extra.append(("Set-Cookie", "server=%s; Path=/; HttpOnly" % query))
            text = PAGE % (json.dumps(self.headers.get("Cookie", "")), query if path == "/fresh" else "")
        data = text.encode()
        self.send_response(200)
        for name, value in [("Content-Type", kind), ("Content-Length", str(len(data))), *extra]:
            self.send_header(name, value)
        self.end_headers()
        self.wfile.write(data)


class Proxy(BaseHTTPRequestHandler):
    """A proxy that wants user:secret, and answers itself."""
    protocol_version = "HTTP/1.1"
    asked = 0

    def log_message(self, *args):
        pass

    def do_GET(self):
        wanted = "Basic " + base64.b64encode(b"user:secret").decode()
        if self.headers.get("Proxy-Authorization") == wanted:
            status, text, extra = 200, "<!doctype html><title>proxied</title><p>through the proxy", []
        else:
            Proxy.asked += 1
            status, text, extra = 407, "who?", [("Proxy-Authenticate", 'Basic realm="p"')]
        self.send_response(status)
        for name, value in [("Content-Type", "text/html"), ("Content-Length", str(len(text))), *extra]:
            self.send_header(name, value)
        self.end_headers()
        self.wfile.write(text.encode())


def serve(handler):
    http = ThreadingHTTPServer(("127.0.0.1", 0), handler)
    threading.Thread(target=http.serve_forever, daemon=True).start()
    return http.server_address[1]


class Check(Exception):
    """What a cell found wrong."""


def body(text):
    """The JSON object a reply ends with."""
    return json.loads(text[text.index("{"):])


def expect(what, got, wanted):
    if got != wanted:
        raise Check("%s: got %r, wanted %r" % (what, got, wanted))


def until(what, read, wanted, seconds=4):
    """`read()` must become `wanted`."""
    deadline = time.time() + seconds
    while read() != wanted and time.time() < deadline:
        time.sleep(0.05)
    expect(what, read(), wanted)


class Cdp:
    """One command at a time to Chrome's browser endpoint, which no tool
    reaches: what it answers is not the server's word."""

    def __init__(self, port):
        with urllib.request.urlopen("http://127.0.0.1:%d/json/version" % port, timeout=10) as reply:
            path = json.load(reply)["webSocketDebuggerUrl"].split("/", 3)[3]
        self.socket = socket.create_connection(("127.0.0.1", port), timeout=10)
        key = base64.b64encode(os.urandom(16)).decode()
        self.socket.sendall(("GET /%s HTTP/1.1\r\nHost: 127.0.0.1:%d\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
                             "Sec-WebSocket-Key: %s\r\nSec-WebSocket-Version: 13\r\n\r\n" % (path, port, key)).encode())
        self.read = self.socket.makefile("rb")
        while self.read.readline() not in (b"\r\n", b""):
            pass
        self.n = 0

    def frame(self):
        head = self.read.read(2)
        size = head[1] & 127
        if size > 125:
            size = struct.unpack(*((">H", self.read.read(2)) if size == 126 else (">Q", self.read.read(8))))[0]
        return self.read.read(size)

    def command(self, method, **params):
        self.n += 1
        data = json.dumps({"id": self.n, "method": method, "params": params}).encode()
        size = bytes([0x80 | len(data)]) if len(data) < 126 else b"\xfe" + struct.pack(">H", len(data))
        # Masked with zeros: as a client must, without the arithmetic.
        self.socket.sendall(b"\x81" + size + b"\0\0\0\0" + data)
        while True:
            reply = json.loads(self.frame())
            if reply.get("id") == self.n:
                return reply["result"]

    def close(self):
        self.read.close()
        self.socket.close()


def free_port():
    with socket.socket() as found:
        found.bind(("127.0.0.1", 0))
        return found.getsockname()[1]


class Running:
    """A server on a browser, and what the browser itself has."""

    def __init__(self, options, *flags, port=None, env=None):
        self.browser, self.port = options.browser, port
        command = [options.bin, "--browser", options.browser, "--tool-groups", "all", *flags]
        self.server = Server(command + ([] if options.visible or port else ["--headless"]), env=env, timeout=90)

    def call(self, tool, **args):
        result = self.server.call(tool, args)
        if result.is_error:
            raise Check("%s failed: %s" % (tool, result.short(400)))
        return result.text

    def refused(self, tool, **args):
        result = self.server.call(tool, args)
        if not result.is_error:
            raise Check("%s was not refused: %s" % (tool, result.short(200)))
        return result.short(600)

    def open(self, url="about:blank", **args):
        return body(self.call("open_tab", url=url, **args))["tab_id"]

    def tabs(self):
        """Each tab's id, and whether it is marked as isolated."""
        listed = body(self.call("list_tabs"))
        return {tab["tab_id"]: tab.get("isolated", False) for tab in listed["tabs"]}

    def active(self):
        return body(self.call("list_tabs"))["active_tab_id"]

    def js(self, tab, code, **args):
        return body(self.call("evaluate_js", expression=code, tab_id=tab, **args)).get("value")

    def loaded(self, tab):
        """Whether `tab` has loaded its page. Until then an evaluation may
        fail as the page navigated: not yet."""
        code = "document.readyState === 'complete' && location.href !== 'about:blank'"
        reply = self.server.call("evaluate_js", {"expression": code, "tab_id": tab})
        return not reply.is_error and body(reply.text).get("value") is True

    def contexts(self):
        """How many contexts the browser has besides its own."""
        if self.browser == "firefox":
            reply = body(self.call("send_bidi_command", method="browser.getUserContexts", params={}))
            return len(reply["userContexts"]) - 1
        instances = json.loads(self.call("list_instances"))
        port = self.port or (instances if isinstance(instances, list) else instances["instances"])[0]["port"]
        browser = Cdp(port)
        try:
            return len(browser.command("Target.getBrowserContexts")["browserContextIds"])
        finally:
            browser.close()

    def close(self):
        self.server.close()


class Cell:
    """The tabs of a cell, closed at its end."""

    def __init__(self, running, options, site):
        self.on, self.options, self.site, self.closing = running, options, site, []

    def open(self, path=None, **args):
        tab = self.on.open(self.site + path if path else "about:blank", **args)
        self.closing.append(tab)
        return tab

    def isolated(self, path=None, **args):
        return self.open(path, isolated=True, **args)

    def goto(self, tab, path, **args):
        return self.on.call("navigate", url=self.site + path, tab_id=tab, **args)

    def popup(self, tab, how="window.child = open('/popup'); 1"):
        """The tab the page of `tab` opens by `how`, once loaded."""
        known = self.on.tabs()
        self.on.js(tab, how, user_gesture=True)
        until("a popup", lambda: len(self.on.tabs()), len(known) + 1)
        found = next(t for t in self.on.tabs() if t not in known)
        self.closing.append(found)
        until("the popup's page", lambda: self.on.loaded(found), True)
        return found

    def end(self):
        for tab in self.on.tabs():
            if tab in self.closing:
                self.on.server.call("close_tab", {"tab_id": tab})


def three_tabs(cell, path="/page"):
    """A normal tab and two isolated ones, on the same page."""
    one = {"one": cell.isolated(path % "one" if "%" in path else path)}
    normal = {"normal": cell.open(path % "normal" if "%" in path else path)}
    return {**normal, **one, "two": cell.isolated(path % "two" if "%" in path else path)}


# ---- own ----

def own_cookies(cell):
    on, tabs = cell.on, three_tabs(cell, "/login?%s")
    for who, tab in tabs.items():
        on.js(tab, "document.cookie = 'page=%s'" % who)
        on.call("cookies", action="set", name="tool", value=who, tab_id=tab)
    for who, tab in tabs.items():
        cell.goto(tab, "/page")
        expect(who + ", what the page sends", sorted(on.js(tab, "sent").split("; ")),
               ["page=" + who, "server=" + who, "tool=" + who])
        expect(who + ", what the page reads", sorted(on.js(tab, "document.cookie").split("; ")), ["page=" + who, "tool=" + who])
        listed = body(on.call("cookies", action="get", show_values=True, tab_id=tab))["cookies"]
        expect(who + ", what cookies lists", sorted((c["name"], c["value"]) for c in listed),
               [("page", who), ("server", who), ("tool", who)])
        site = body(on.call("cookies", action="get", show_values=True, domain="127.0.0.1", tab_id=tab))["cookies"]
        expect(who + ", what it lists of the domain", {c["value"] for c in site}, {who})
        # From another site too, where Firefox is asked for more than the
        # tab's own partition.
        on.call("navigate", url=cell.site.replace("127.0.0.1", "localhost") + "/page", tab_id=tab)
        for chosen in ({"domain": "127.0.0.1"}, {"url": cell.site + "/page"}):
            away = body(on.call("cookies", action="get", show_values=True, tab_id=tab, **chosen))["cookies"]
            expect(who + ", what it lists from another site", sorted(c["value"] for c in away), [who] * 3)
        cell.goto(tab, "/page")
    on.call("cookies", action="delete", tab_id=tabs["one"])
    left = {who: on.js(tab, "document.cookie !== ''") for who, tab in tabs.items()}
    expect("once deleted in one", left, {"normal": True, "one": False, "two": True})
    on.call("cookies", action="delete", tab_id=tabs["normal"])
    expect("once deleted in the normal one", on.js(tabs["two"], "document.cookie !== ''"), True)


def own_storage(cell):
    on, tabs = cell.on, three_tabs(cell)
    for tab in tabs.values():
        expect("to begin with", on.js(tab, STORED), "-,-,-,-")
    for who, tab in tabs.items():
        on.js(tab, STORE % {"who": who})
    for who, tab in tabs.items():
        expect(who, on.js(tab, STORED), ",".join([who] * 4))
    said = on.call("web_storage", action="get", show_values=True, tab_id=tabs["one"])
    expect("what web_storage reads", ['"one"' in said, "normal" in said], [True, False])
    on.call("web_storage", action="clear", tab_id=tabs["one"])
    expect("once cleared in one", [on.js(tab, "localStorage.length") for tab in tabs.values()], [1, 0, 1])


def own_channel(cell):
    """A page speaks to those of its own context only."""
    on, tabs = cell.on, three_tabs(cell)
    for tab in tabs.values():
        on.js(tab, "got = []; channel = new BroadcastChannel('c'); channel.onmessage = e => { got.push(e.data) }; 1")
    for who, tab in tabs.items():
        on.js(tab, "new BroadcastChannel('c').postMessage('%s'); 1" % who)
    for who, tab in tabs.items():
        until(who, lambda: on.js(tab, "got.join()"), who)


def own_cache(cell):
    on, mark = cell.on, "cache-%d" % time.time_ns()
    asked = lambda: Site.hits.count("/cached.js?" + mark)  # noqa: E731
    one = cell.isolated("/fresh?" + mark)
    expect("the first tab", asked(), 1)
    cell.goto(one, "/fresh?" + mark)
    expect("the same tab again", asked(), 1)
    cell.isolated("/fresh?" + mark)
    expect("another isolated tab", asked(), 2)
    cell.open("/fresh?" + mark)
    expect("a normal tab", asked(), 3)
    on.call("close_tab", tab_id=one)
    cell.isolated("/fresh?" + mark)
    expect("an isolated tab opened later", asked(), 4)


def own_service_worker(cell):
    on, tabs = cell.on, three_tabs(cell)
    asked = "await fetch('/swtest').then(r => r.text())"
    expect("the tab that registers one", on.js(tabs["one"], REGISTER), "from a service worker")
    for who in ("normal", "two"):
        cell.goto(tabs[who], "/page")
        expect(who, on.js(tabs[who], asked), "from the network")
    cell.goto(tabs["one"], "/page")
    expect("the same tab again", on.js(tabs["one"], asked), "from a service worker")


# ---- gone ----

def gone_after_close(cell):
    on, before = cell.on, cell.on.contexts()
    tab = cell.isolated("/login?before")
    on.js(tab, STORE % {"who": "before"})
    expect("the contexts", on.contexts(), before + 1)
    on.call("close_tab", tab_id=tab)
    until("the contexts once it closed", on.contexts, before)
    tab = cell.isolated("/page")
    expect("the next isolated tab", [on.js(tab, "sent + document.cookie"), on.js(tab, STORED)], ["", "-,-,-,-"])


def gone_with_the_page(cell):
    """A page that closes itself."""
    on, before = cell.on, cell.on.contexts()
    tab = cell.isolated("/page")
    # A page closes itself only when a script opened it.
    popup = cell.popup(tab)
    on.call("close_tab", tab_id=tab)
    expect("with its popup open", on.contexts(), before + 1)
    on.server.call("evaluate_js", {"expression": "window.close()", "tab_id": popup})
    until("the contexts once the popup closed itself", on.contexts, before)


def gone_with_a_popup(cell):
    """A popup is in its opener's context, and keeps it once that closes."""
    on, before = cell.on, cell.on.contexts()
    tab = cell.isolated("/login?opener")
    first, second = cell.popup(tab), cell.popup(tab, "document.querySelector('#p').click(); 1")
    for popup in (first, second):
        expect("a popup's mark", on.tabs()[popup], True)
        until("a popup's cookies", lambda: on.js(popup, "window.sent"), "server=opener")
    on.call("close_tab", tab_id=tab)
    cell.goto(second, "/page")
    expect("a popup once its opener closed", on.js(second, "sent"), "server=opener")
    on.call("close_tab", tab_id=first)
    expect("the contexts with a popup left", on.contexts(), before + 1)
    on.call("close_tab", tab_id=second)
    until("the contexts once the last popup closed", on.contexts, before)


def gone_when_not_opened(cell):
    """A label in use, the tab limit: refused, with nothing left behind."""
    on, before = cell.on, cell.on.contexts()
    cell.isolated(label="taken")
    refused = on.refused("open_tab", isolated=True, label="taken")
    expect("a label in use", "taken" in refused, True)
    expect("the contexts", on.contexts(), before + 1)
    while len(on.tabs()) < 16:
        cell.open(background=True)
    refused = on.refused("open_tab", isolated=True)
    expect("at the tab limit", "Tab limit" in refused, True)
    expect("the contexts", on.contexts(), before + 1)
    # A popup past the limit is no tab, and keeps the context all the same.
    tab = next(t for t, isolated in on.tabs().items() if isolated)
    cell.goto(tab, "/page")
    said = on.call("click_element", selector="#p", tab_id=tab)
    expect("what the click says", "not tracked" in said, True)
    on.call("close_tab", tab_id=tab)
    time.sleep(0.4)
    expect("the contexts with a page that is no tab", on.contexts(), before + 1)


# ---- works ----

def works_listed(cell):
    on = cell.on
    normal, one = cell.open("/page"), cell.isolated("/page", label="visitor")
    expect("the active tab", on.active(), one)
    expect("the marks", {t: m for t, m in on.tabs().items() if t in (normal, one)}, {normal: False, one: True})
    for tab in (normal, one, normal):
        on.call("switch_tab", tab_id=tab)
        expect("the tab switched to", [on.active(), on.js(tab, "document.visibilityState")], [tab, "visible"])
    reply = body(on.call("open_tab", isolated=True, background=True))
    cell.closing.append(reply["tab_id"])
    expect("one in the background", [reply["isolated"], reply["active"], on.active()], [True, False, normal])
    expect("the active tab then", on.js(normal, "document.visibilityState"), "visible")
    expect("a normal tab's reply", "isolated" in body(on.call("open_tab")), False)
    cell.closing.append(on.active())


def works_viewport(cell):
    on, sizes = cell.on, "[innerWidth, innerHeight, devicePixelRatio].join()"
    normal, one = cell.open("/page"), cell.isolated("/page")
    expect("its size", on.js(one, sizes), on.js(normal, sizes))


def works_download(cell):
    on, one = cell.on, cell.isolated("/page")
    before = len(json.loads(on.call("list_downloads"))["downloads"])
    on.call("click_element", selector="#d", tab_id=one)

    def last():
        listed = json.loads(on.call("list_downloads"))["downloads"]
        return (len(listed) - before, listed[-1]["state"]) if listed else (0, "")
    until("the downloads", last, (1, "completed"))
    path = json.loads(on.call("list_downloads"))["downloads"][-1]["path"]
    with open(path) as saved:
        expect("the file", [os.path.basename(path).startswith("file"), saved.read()], [True, "a file"])


def works_routes(cell):
    on, tabs = cell.on, three_tabs(cell)
    asked = "await fetch('/swtest').then(r => r.text())"
    for who in ("one", "normal"):
        on.call("mock_route", url_pattern="*/swtest", body="mocked for " + who, tab_id=tabs[who])
    expect("each tab", {who: on.js(tab, asked) for who, tab in tabs.items()},
           {"normal": "mocked for normal", "one": "mocked for one", "two": "from the network"})
    on.call("mock_route", url_pattern="*/page", body="<title>mocked page</title>", content_type="text/html", tab_id=tabs["two"])
    cell.goto(tabs["two"], "/page")
    expect("a page mocked", on.js(tabs["two"], "document.title"), "mocked page")


def works_logs(cell):
    on, one = cell.on, cell.isolated("/page")
    normal = cell.open("/page")
    on.js(one, "console.log('from the isolated tab'); await fetch('/swtest?logged'); setTimeout(() => { throw new Error('thrown there') }, 0); 1")
    for wanted in ("from the isolated tab", "thrown there"):
        until("the console", lambda: on.call("get_console_logs", tab_id=one).count(wanted), 1)
        expect("another tab's console", wanted in on.call("get_console_logs", tab_id=normal), False)
    logged = on.call("get_network_logs", tab_id=one)
    expect("its requests", ["/page" in logged, "/swtest?logged" in logged], [True, True])
    popup = cell.popup(one)
    until("a popup's requests", lambda: "/popup" in on.call("get_network_logs", tab_id=popup), True)
    expect("another tab's requests", "/swtest?logged" in on.call("get_network_logs", tab_id=normal), False)


def works_debugger(cell):
    on, one = cell.on, cell.isolated("/page")
    on.call("pause_on_exceptions", state="all", tab_id=one)
    on.js(one, "setTimeout(() => { throw new Error('stop') }, 0); 1")
    until("paused", lambda: "Paused (exception)" in on.server.call("call_stack", {"tab_id": one}).text, True)
    on.call("resume", tab_id=one)
    expect("resumed", on.js(one, "1 + 1"), 2)


def works_init_script(cell):
    on, one = cell.on, cell.isolated()
    cell.goto(one, "/page", init_script="localStorage.before = 'set'; window.ran = (window.ran ?? 0) + 1")
    expect("the script", on.js(one, "[ran, localStorage.before].join()"), "1,set")


def works_input(cell):
    on = cell.on
    normal, one = cell.open("/page"), cell.isolated("/page")
    # Also as the tab that is not the active one.
    on.call("switch_tab", tab_id=normal)
    on.call("fill_input", selector="#i", text="typed", tab_id=one)
    on.call("click_element", selector="#b", tab_id=one)
    expect("the page", on.js(one, "[b.textContent, i.value].join()"), "clicked,typed")
    expect("the other page", on.js(normal, "[b.textContent, i.value].join()"), "go,")
    expect("snapshot", "clicked" in on.call("snapshot", tab_id=one), True)
    shot = on.server.call("capture_screenshot", {"tab_id": one})
    expect("a screenshot", [shot.is_error, len(shot.images)], [False, 1])


def works_position(cell):
    """Granted in its context alone, and taken back there alone."""
    on, tabs = cell.on, three_tabs(cell)
    if cell.options.browser == "chrome":
        # Of the last test on it, in the browser's own context
        on.call("emulate", reset=True, tab_id=tabs["normal"])
    states = lambda: {who: on.js(tab, PERMISSION) for who, tab in tabs.items()}  # noqa: E731

    def position(tab):
        """What the page reads, shown: Chrome tells a hidden one nothing."""
        on.call("switch_tab", tab_id=tab)
        return on.js(tab, POSITION)
    place = {"latitude": 10.5, "longitude": 1}
    before = states()
    on.call("emulate", geolocation=place, tab_id=tabs["one"])
    expect("where it is granted", states(), {**before, "one": "granted"})
    expect("its position", position(tabs["one"]), 10.5)
    cell.goto(tabs["one"], "/other")
    expect("on another page", position(tabs["one"]), 10.5)
    on.call("emulate", geolocation=place, tab_id=tabs["normal"])
    on.call("emulate", reset=True, tab_id=tabs["one"])
    expect("once reset there", states(), {**before, "normal": "granted"})
    on.call("emulate", geolocation=place, tab_id=tabs["one"])
    on.call("emulate", reset=True, tab_id=tabs["normal"])
    expect("once reset in the normal one", states(), {**before, "one": "granted"})
    # A tab of its own context shares it
    popup = cell.popup(tabs["one"])
    on.call("emulate", geolocation=place, tab_id=popup)
    on.call("emulate", reset=True, tab_id=popup)
    expect("once reset in its popup", position(tabs["one"]), 10.5)


# ---- browser: with a server of its own ----

def browser_first_call(cell):
    on = Running(cell.options)
    try:
        tab = on.open(cell.site + "/login?first", isolated=True)
        until("the tabs", lambda: sorted(on.tabs().values()), [False, True])
        expect("the active one", [on.active(), on.js(tab, "document.cookie || document.title")], [tab, "page"])
        cookies = on.call("cookies", action="get", tab_id=next(t for t, isolated in on.tabs().items() if not isolated), url=cell.site)
        expect("the start tab's cookies", "server" in cookies, False)
    finally:
        on.close()


def browser_no_tab_left(cell):
    if cell.options.visible and cell.options.browser == "chrome":
        return  # it quits with its last tab
    on = Running(cell.options)
    try:
        on.call("navigate", url=cell.site + "/page")
        before = on.contexts()
        # Not a session cookie, which goes with Chrome's last normal tab.
        on.js(on.active(), "localStorage.who = 'normal'")
        for tab in list(on.tabs()):
            on.call("close_tab", tab_id=tab)
        kept = "localStorage.who ?? '-'"
        tab = on.open(cell.site + "/page", isolated=True)
        expect("the tab", [on.tabs(), on.active(), on.js(tab, kept)], [{tab: True}, tab, "-"])
        on.call("close_tab", tab_id=tab)
        tab = on.open(cell.site + "/page")
        expect("a normal one then", [on.tabs(), on.js(tab, kept)], [{tab: False}, "normal"])
        until("the contexts", on.contexts, before)
    finally:
        on.close()


def browser_isolated_alone(cell):
    """The normal tabs closed, the isolated ones go on."""
    on = Running(cell.options)
    try:
        on.call("navigate", url=cell.site + "/page")
        start, before = on.active(), on.contexts()
        one, two = (on.open(cell.site + "/login?" + who, isolated=True) for who in ("one", "two"))
        on.call("close_tab", tab_id=start)
        for who, tab in (("one", one), ("two", two)):
            on.call("navigate", url=cell.site + "/page", tab_id=tab)
            expect(who, on.js(tab, "sent"), "server=" + who)
        on.call("close_tab", tab_id=one)
        expect("the tabs", [on.tabs(), on.active(), on.contexts()], [{two: True}, two, before + 1])
    finally:
        on.close()


def browser_proxy(cell):
    on = Running(cell.options, "--proxy-server", "http://127.0.0.1:%d" % serve(Proxy))
    try:
        for isolated in (False, True):
            tab, asked = on.open(isolated=isolated), Proxy.asked
            # Firefox answers for every tab from the first call on; Chrome
            # for the tab named, whose context keeps the credentials.
            if cell.options.browser == "chrome" or not isolated:
                on.call("enable_proxy_auth", username="user", password="secret", tab_id=tab, prewarm_url="http://site.test/warm")
                until("the proxy asked who it was", lambda: Proxy.asked > asked, True)
            on.call("navigate", url="http://site.test/page", tab_id=tab)
            expect("isolated %s" % isolated, on.js(tab, "document.title"), "proxied")
    finally:
        on.close()


def browser_restart(cell):
    on = Running(cell.options)
    try:
        on.open(cell.site + "/login?before", isolated=True)
        on.call("restart_browser")
        expect("the tabs", True in on.tabs().values(), False)
        tab = on.open(cell.site + "/page", isolated=True)
        expect("one opened then", [on.tabs()[tab], on.js(tab, "sent")], [True, ""])
    finally:
        on.close()


# Chrome, whose port another program's (tests/chrome.sh) takes first, when it
# is given one.
# Runs another program's browser on the port the server gives its own, then
# that one: each browser's flag naming the port, and the other's settings.
RACED = """#!/usr/bin/env bash
port=$(printf '%%s\\n' "$@" | sed -n 's/^%(flag)s//p')
[ -f '%(home)s/asked' ] || echo "$port" > '%(home)s/asked'
export %(path)s='%(browser)s'
[ "${port:-0}" = 0 ] || %(ports)s BROWSER_CONTROL_MCP_E2E_HOME='%(home)s' '%(script)s' start > /dev/null
exec "$%(path)s" "$@"
"""


def raced_wrapper(browser, home, script):
    """The RACED script of `browser`: its path, and the variable naming it."""
    if browser == "chrome":
        found = subprocess.run([script, "path"], check=True, capture_output=True, text=True).stdout.strip()
        flag, path, ports = "--remote-debugging-port=", "CHROME_PATH", 'CHROME_PORT="$port"'
    else:
        found = os.environ.get("FIREFOX_PATH") or shutil.which("firefox")
        flag, path, ports = "ws:", "FIREFOX_PATH", 'RDP_PORT="$port" FIREFOX_PORT=%d' % free_port()
    raced = os.path.join(home, "raced")
    with open(raced, "w") as wrapper:
        wrapper.write(RACED % {"home": home, "flag": flag, "path": path, "browser": found, "ports": ports, "script": script})
    os.chmod(raced, 0o755)
    return path, raced


def browser_port_taken(cell):
    """Two programs launching a browser at once: each drives its own, its
    debugger too (Chrome's one port; Firefox's debugger port, #394)."""
    browser = cell.options.browser
    base = os.path.expanduser("~/snap/firefox/common")
    home = tempfile.mkdtemp(prefix="bcm-raced-", dir=base if browser == "firefox" and os.path.isdir(base) else None)
    script = os.path.join(ROOT, "tests", browser + ".sh")
    path, raced = raced_wrapper(browser, home, script)
    on = Running(cell.options, env=dict(os.environ, TMPDIR=home, **{path: raced}))
    try:
        on.call("navigate", url=cell.site + "/page")
        on.call("search_scripts", query="x")
        with open(os.path.join(home, "asked")) as file:
            port = int(file.read())
        if browser == "firefox":
            expect("another Firefox ran on the port", os.path.exists(os.path.join(home, "firefox.pid")), True)
        elif port:
            with urllib.request.urlopen("http://127.0.0.1:%d/json/list" % port, timeout=10) as reply:
                pages = [page["url"] for page in json.load(reply)]
            expect("the page is in the other program's Chrome", cell.site + "/page" in pages, False)
    finally:
        on.close()
        subprocess.run([script, "stop"], env=dict(os.environ, BROWSER_CONTROL_MCP_E2E_HOME=home), check=False,
                       stdout=subprocess.DEVNULL)
        shutil.rmtree(home, ignore_errors=True)


# ---- attached: a browser the server did not start ----

class Theirs:
    """A browser tests/chrome.sh or tests/firefox.sh starts, on a profile
    and ports of its own."""

    def __init__(self, options):
        self.options, self.port, rdp = options, free_port(), free_port()
        base = os.path.expanduser("~/snap/firefox/common")
        base = base if options.browser == "firefox" and os.path.isdir(base) else None
        self.home = tempfile.mkdtemp(prefix="bcm-isolation-", dir=base)
        self.script = os.path.join(ROOT, "tests", options.browser + ".sh")
        self.env = dict(os.environ, BROWSER_CONTROL_MCP_E2E_HOME=self.home, E2E_VISIBLE=str(int(options.visible)),
                        CHROME_PORT=str(self.port), FIREFOX_PORT=str(self.port), RDP_PORT=str(rdp))
        self.run("start")
        self.flags = ["--port", str(self.port)]
        if options.browser == "firefox":
            self.flags = ["--firefox-port", str(self.port), "--firefox-rdp-port", str(rdp)]

    def run(self, action):
        subprocess.run([self.script, action], env=self.env, check=True, stdout=subprocess.DEVNULL)

    def attach(self):
        return Running(self.options, *self.flags, port=self.port)

    def left(self):
        """The contexts and the tabs the browser has, asked by another
        server (it has at least one tab, its own)."""
        on = self.attach()
        try:
            return on.contexts(), len(on.tabs())
        finally:
            on.close()

    def close(self):
        self.run("stop")
        subprocess.run(["rm", "-rf", self.home], check=False)


def leaving(end):
    """A cell where a server leaves the browser by `end` with isolated tabs
    open. One that goes on after it (`end` returns true) must have removed
    them itself, and see only the browser's own tab on its next call."""
    def run(cell):
        theirs = Theirs(cell.options)
        try:
            before = theirs.left()
            on = theirs.attach()
            for _ in range(2):
                on.open(cell.site + "/page", isolated=True)
            expect("while it runs", on.contexts(), before[0] + 2)
            runs = end(on)
            until("what is left", theirs.left, before, seconds=8)
            if runs:
                expect("the tabs it finds later", list(on.tabs().values()), [False])
                on.close()
        finally:
            theirs.close()
    return run


def stop_browser(on):
    on.call("stop_browser")
    return True


def close_instance(on):
    on.call("close_instance", instance_id="default")
    return True


def kill(on):
    os.kill(on.server.proc.pid, signal.SIGKILL)
    on.close()


def terminate(on):
    on.server.proc.send_signal(signal.SIGTERM)
    ready, _, _ = select.select([on.server.proc.stdout], [], [], 10)
    expect("the server ended", bool(ready), True)
    on.close()


def attached_theirs(cell):
    """A context someone else made: marked, and never discarded."""
    theirs = Theirs(cell.options)
    try:
        on = theirs.attach()
        on.call("navigate", url=cell.site + "/login?normal")
        if cell.options.browser == "chrome":
            other = Cdp(theirs.port)
            context = other.command("Target.createBrowserContext")["browserContextId"]
            other.command("Target.createTarget", url=cell.site + "/page", browserContextId=context)
        else:
            made = body(on.call("send_bidi_command", method="browser.createUserContext", params={}))["userContext"]
            on.call("send_bidi_command", method="browsingContext.create", params={"type": "tab", "userContext": made})
        until("the marks", lambda: sorted(on.tabs().values()), [False, True])
        tab, before = next(t for t, isolated in on.tabs().items() if isolated), on.contexts()
        cell.on = on
        cell.goto(tab, "/page")
        expect("its cookies", on.js(tab, "sent"), "")
        on.call("close_tab", tab_id=tab)
        time.sleep(0.5)
        expect("the contexts once its tab closed", on.contexts(), before)
        on.close()
    finally:
        theirs.close()


CELLS = {
    "own/cookies": own_cookies,
    "own/storage": own_storage,
    "own/channel": own_channel,
    "own/cache": own_cache,
    "own/service-worker": own_service_worker,
    "gone/after-close": gone_after_close,
    "gone/with-the-page": gone_with_the_page,
    "gone/with-a-popup": gone_with_a_popup,
    "gone/when-not-opened": gone_when_not_opened,
    "works/listed": works_listed,
    "works/viewport": works_viewport,
    "works/download": works_download,
    "works/routes": works_routes,
    "works/logs": works_logs,
    "works/debugger": works_debugger,
    "works/init-script": works_init_script,
    "works/input": works_input,
    "works/position": works_position,
    "browser/first-call": browser_first_call,
    "browser/no-tab-left": browser_no_tab_left,
    "browser/isolated-alone": browser_isolated_alone,
    "browser/proxy": browser_proxy,
    "browser/restart": browser_restart,
    "browser/port-taken": browser_port_taken,
    "attached/stop-browser": leaving(stop_browser),
    "attached/close-instance": leaving(close_instance),
    "attached/exit": leaving(Running.close),
    "attached/terminate": leaving(terminate),
    "attached/kill": leaving(kill),
    "attached/theirs": attached_theirs,
}

# The cells a browser cannot run, and why: skipped, not failed.
GAPS = {
    ("firefox", "attached/kill"): "Firefox keeps the user context, and its tabs",
}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", help="a cell, or the start of some")
    parser.add_argument("--visible", action="store_true")
    options = parser.parse_args()

    site = "http://127.0.0.1:%d" % serve(Site)
    shared, failures, cells = Running(options), 0, 0
    try:
        shared.open()  # launches it, on the port contexts() asks
        for name, run in CELLS.items():
            if options.only and not name.startswith(options.only):
                continue
            gap = GAPS.get((options.browser, name))
            if gap:
                print("SKIP %-24s %s" % (name, gap), flush=True)
                continue
            cells += 1
            detail, cell = "", Cell(shared, options, site)
            try:
                run(cell)
            except (Check, ValueError, KeyError, StopIteration, OSError) as wrong:
                detail = str(wrong) or repr(wrong)
                failures += 1
            cell.on = shared
            cell.end()
            print("%s %-24s %s" % ("FAIL" if detail else "PASS", name, detail), flush=True)
    finally:
        shared.close()
    print("Isolation matrix (%s): %d cells, %d failure(s)" % (options.browser, cells, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
