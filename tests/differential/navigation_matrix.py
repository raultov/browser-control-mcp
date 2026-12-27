"""Every way a tab gets its document, and the status navigate reports, on
one browser.

`navigate` and `reload` answer with `status`, the document's HTTP status,
and a note for an error status (README, "Same replies on both browsers").
Each browser names the document's request its own way (Chrome a loader
id, Firefox a navigation id), and the issues about it were found one way
at a time: a page holding an `<object>` document (#247), a move in the
history (#253), a move back from the error page of a navigation that
failed (#294), a reload or a move to a page that now asks for HTTP
authentication (#295, after ISSUE-50 for a URL). Here each way of getting
a document must answer the status the server gave it, with the note from
400 up: a URL, a redirect, a reload, a move back or forward (to another
document or within the same one, or from a failed navigation's error
page, also of a tab's first navigation, #302), and a page holding an
`<object>`; and each way of reaching a page
that asks for HTTP authentication (a URL, a reload, a move back or
forward, open_tab, lighthouse_report) must fail naming it, as `navigate`
does, while a 401 whose challenges ask for no login (#303: Bearer) is a
page with its status. `proxy/...`: behind a proxy that asks for credentials
(#387), a load fails as the proxy's, not the page's, when nobody has them or
it rejects them, and succeeds when `enable_proxy_auth` answers it.
`prompt/...`: a headless browser shows a login prompt to nobody, so none
may stay open: whatever asked for it (a load, a link, a frame, a `fetch`), the
next loads must take their usual time (Firefox took 5 s for the next one that
asks for a login, and at times failed `open_tab` after 10 s), and the request
end; what has the credentials (the URL, an intercept of the agent's) logs in.
Whatever the way, `list_tabs` gives the URL the page is at (#375: Firefox
announces no event for a move back from a `#fragment` to the page without
one, and the list kept the URL the tab had left).

Usage (from the repository root):
    python3 -I tests/differential/navigation_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only way]
Exits 1 when a cell fails.
"""

import argparse
import base64
import json
import os
import re
import socket
import sys
import threading
import time
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "tests", "compare"))

from mcp_client import Server  # noqa: E402
from siteserver import Site  # noqa: E402

PUSH = {"evaluate_js": "history.pushState({}, '', '#pushed'); 1"}


def to(path):
    return {"navigate": path}


BACK = {"navigate": {"history": "back"}}
FORWARD = {"navigate": {"history": "forward"}}
RELOAD = {"reload": {}}
# A navigation that fails (nothing listens on the port): Chrome shows its
# error page. As a cell's first step, the tab opens on that URL instead.
FAILED = {"refused": None}
OPEN_FAILED = {"open-refused": None}
# The site's /session page starts asking for HTTP authentication (its
# session expires), or stops.
EXPIRE = {"session": "expire"}
EXPIRE_BEARER = {"session": "expire?scheme=bearer"}
RENEW = {"session": "renew"}
# The status of a cell whose last step must fail naming the authentication.
AUTH = "auth"
# The status of a cell whose last step must fail finding no entry, the tab
# left where it was (#302: Chrome went to the page the tab was created with).
NO_ENTRY = "no entry"
# The status of a cell whose last step must fail as the navigation to the
# refused port failed, naming its URL (a move or a reload onto it).
FAILED_AGAIN = "failed again"

# Each way: the steps (the last one's reply is checked), and the status the
# server gave the document the tab ends on.
WAYS = {
    "url": ([to("/basic.html")], 200),
    "url-error": ([to("/status/404")], 404),
    "redirect": ([to("/chain")], 200),
    "redirect-to-error": ([to("/redirect?to=/status/500")], 500),
    "reload-error": ([to("/status/404"), RELOAD], 404),
    "back": ([to("/basic.html"), to("/second.html"), BACK], 200),
    "back-to-error": ([to("/status/404"), to("/second.html"), BACK], 404),
    "back-after-a-failed-navigation": ([to("/basic.html"), FAILED, BACK], 200),
    "back-after-a-failed-first-navigation": ([FAILED, BACK], NO_ENTRY),
    "back-after-a-failed-open-tab": ([OPEN_FAILED, BACK], NO_ENTRY),
    "forward-to-a-failed-navigation": ([to("/basic.html"), FAILED, BACK, FORWARD], FAILED_AGAIN),
    "reload-of-a-failed-navigation": ([to("/basic.html"), FAILED, RELOAD], FAILED_AGAIN),
    "forward-to-error": ([to("/basic.html"), to("/status/404"), BACK, FORWARD], 404),
    "back-same-document": ([to("/status/404"), PUSH, BACK], 404),
    "forward-same-document": ([to("/status/404"), PUSH, BACK, FORWARD], 404),
    "object-page": ([to("/object.html")], 200),
    "back-to-object-page": ([to("/object.html"), to("/second.html"), BACK], 200),
    "url-asking-auth": ([to("/auth")], AUTH),
    "reload-asking-auth": ([RENEW, to("/session"), EXPIRE, RELOAD], AUTH),
    "back-to-asking-auth": ([RENEW, to("/session"), to("/second.html"), EXPIRE, BACK], AUTH),
    "forward-to-asking-auth": ([RENEW, to("/second.html"), to("/session"), BACK, EXPIRE, FORWARD], AUTH),
    "open-tab-asking-auth": ([{"open": "/auth"}], AUTH),
    "report-asking-auth": ([{"report": "/auth"}], AUTH),
    "reload-to-bearer": ([RENEW, to("/session"), EXPIRE_BEARER, RELOAD], 401),
    "back-to-bearer": ([RENEW, to("/session"), to("/second.html"), EXPIRE_BEARER, BACK], 401),
}

# A 401 asks for a login only with a challenge of a scheme the browsers
# answer with one (Basic, Digest, NTLM); with no such challenge (Bearer,
# Negotiate, a scheme of an API's own) it is a page like any other error
# status (#303). Chrome reads the first challenge of each header line,
# Firefox every one: a Basic challenge after a Bearer one in the same line
# is a login on Firefox only. One cell per kind of `WWW-Authenticate` of
# the site's /challenge page.
SCHEMES = {
    "basic": AUTH,
    "digest": AUTH,
    "ntlm": AUTH,
    "negotiate": 401,
    "bearer": 401,
    "custom": 401,
    "quoted-comma": 401,
    "bearer-then-basic": {"chrome": 401, "firefox": AUTH},
    "bearer-and-basic-headers": AUTH,
}
for scheme, outcome in SCHEMES.items():
    WAYS["url-" + scheme] = ([to("/challenge?scheme=" + scheme)], outcome)


def body_of(reply):
    text = reply.text
    return json.loads(text[text.find("{"):text.rfind("}") + 1])


def refused_url():
    """A URL of 127.0.0.1 on a port nothing listens on."""
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return "http://127.0.0.1:%d/" % sock.getsockname()[1]


def run(server, site, steps):
    """Runs `steps` in a new tab; the last reply (the others must succeed),
    then the tab's `location.href` and the URL `list_tabs` gives for it."""
    if steps[0] == OPEN_FAILED:
        opened = server.call("open_tab", {"url": refused_url()}, timeout=60)
        if not opened.is_error or "stays open" not in opened.text:
            raise RuntimeError("open_tab on a refused port: " + opened.short(160))
        steps = steps[1:]
    else:
        server.call("open_tab", {"url": "about:blank"})
    reply = None
    for number, step in enumerate(steps, 1):
        (tool, arg), = step.items()
        if tool == "session":
            urllib.request.urlopen(site.url("/session/" + arg), timeout=10).read()
            continue
        if tool == "refused":
            failed = server.call("navigate", {"url": refused_url()}, timeout=60)
            if not failed.is_error:
                raise RuntimeError("navigate to a refused port: " + failed.short(160))
            continue
        if tool == "open":
            reply = server.call("open_tab", {"url": site.url(arg)}, timeout=60)
        elif tool == "report":
            reply = server.call("lighthouse_report", {"url": site.url(arg)}, timeout=90)
        elif tool == "navigate" and isinstance(arg, str):
            reply = server.call("navigate", {"url": site.url(arg)}, timeout=60)
        elif tool == "navigate":
            reply = server.call("navigate", arg, timeout=60)
        elif tool == "reload":
            reply = server.call("reload", {}, timeout=60)
        else:
            reply = server.call("evaluate_js", {"expression": arg})
        if reply.is_error and number < len(steps):
            raise RuntimeError("%s: %s" % (tool, reply.short(160)))
    href = body_of(server.call("evaluate_js", {"expression": "location.href"})).get("value") or ""
    tabs = body_of(server.call("list_tabs"))
    listed = next(tab["url"] for tab in tabs["tabs"] if tab["tab_id"] == tabs["active_tab_id"])
    server.call("close_tab", {})
    return reply, href, listed


def checked(reply, href, listed, status):
    """Whether `reply` is what a document of `status` gives, and why not."""
    if status == AUTH:
        ok = reply.is_error and "asks for HTTP authentication" in reply.text
        return ok, reply.short(160)
    if status == FAILED_AGAIN:
        ok = reply.is_error and "Navigation failed:" in reply.text and "(http://127.0.0.1:" in reply.text
        return ok, reply.short(160)
    if status == NO_ENTRY:
        ok = reply.is_error and "There is no previous page" in reply.text and "about:blank" not in href
        return ok, "%s; then at %s" % (reply.short(120), href[:80])
    if reply.is_error:
        return False, reply.short(160)
    if listed != href:
        return False, "at %s, and list_tabs says %s" % (href, listed)
    body = body_of(reply)
    notes = body.get("notes") or []
    note = "the server answered HTTP %d" % status
    ok = body.get("status") == status and (note in notes) == (status >= 400)
    return ok, "status %s, notes %s; wanted %d" % (body.get("status"), notes, status)


# ---- proxy: behind one that asks for credentials ----

class Proxy(BaseHTTPRequestHandler):
    """A proxy that wants user:secret and answers for every site itself:
    once more with a 407 for the first request of a /again page, whatever it
    carries, and with a challenge no browser answers for a /bearer one. It
    hangs up on a CONNECT it lets through."""
    protocol_version = "HTTP/1.1"
    wanted = "Basic " + base64.b64encode(b"user:secret").decode()
    asked_again = set()

    def log_message(self, *args):
        pass

    def known(self):
        return self.headers.get("Proxy-Authorization") == self.wanted

    def ask(self, challenge='Basic realm="corp proxy"'):
        self.answer(407, b"<title>the proxy's page</title>", ("Proxy-Authenticate", challenge))

    def answer(self, status, body, *headers):
        self.send_response(status)
        for name, value in (("Content-Type", "text/html"), ("Content-Length", str(len(body))),
                            ("Cache-Control", "no-store"), *headers):
            self.send_header(name, value)
        self.end_headers()
        self.wfile.write(body)

    def do_CONNECT(self):
        if not self.known():
            return self.ask()
        self.send_response(200)
        self.end_headers()
        self.close_connection = True

    def do_GET(self):
        if "/bearer" in self.path:
            return self.ask('Bearer realm="api"')
        if "/login" in self.path and self.known():
            return self.answer(401, b"<title>login</title>", ("WWW-Authenticate", 'Basic realm="site"'))
        again = "/again" in self.path and self.known() and self.path not in self.asked_again
        if again:
            self.asked_again.add(self.path)
        if again or not self.known():
            return self.ask()
        self.answer(200, b"<!doctype html><title>through the proxy</title>")


def navigate_to(url):
    return ("navigate", {"url": url})


HTTP, HTTPS = "http://site.test/page", "https://site.test/page"
# The outcomes of a load behind the proxy: it asks (an error naming it),
# another error, not about a login, or the status of the page shown.
ASKS, OTHER = "the proxy asks", "another error"
# Each way: the password enable_proxy_auth gets (None: not called), the
# calls (the last one's reply is checked) and the outcome.
PROXY = {
    "none": (None, [navigate_to(HTTP)], ASKS),
    "none-https": (None, [navigate_to(HTTPS)], ASKS),
    "none-in-the-url": (None, [navigate_to("http://user:secret@site.test/page")], ASKS),
    "none-open-tab": (None, [("open_tab", {"url": HTTP})], ASKS),
    "none-bearer": (None, [navigate_to("http://site.test/bearer")], 407),
    "right": ("secret", [navigate_to(HTTP)], 200),
    "right-https": ("secret", [navigate_to(HTTPS)], OTHER),
    "right-asked-again": ("secret", [navigate_to(HTTP), navigate_to("http://site.test/again")], 200),
    "right-reload": ("secret", [navigate_to(HTTP), ("reload", {})], 200),
    "wrong": ("wrong", [navigate_to(HTTP)], ASKS),
    "wrong-https": ("wrong", [navigate_to(HTTPS)], ASKS),
    "wrong-reload": ("wrong", [navigate_to(HTTP), ("reload", {})], ASKS),
}


def behind_proxy(command, port, way):
    """Runs `way` of PROXY in a browser of its own, which keeps no
    credentials of another."""
    password, calls, outcome = PROXY[way]
    server = Server(command + ["--proxy-server", "http://127.0.0.1:%d" % port], timeout=120)
    try:
        if password:
            # Its first page is not the proxy's: the navigation meets the 407.
            server.call("enable_proxy_auth", {"username": "user", "password": password, "prewarm_url": "about:blank"})
            time.sleep(1)
        for tool, args in calls:
            reply = server.call(tool, args, timeout=60)
    finally:
        server.close()
    asks = 'the proxy asks for authentication (Basic, realm "corp proxy")' in reply.text
    if outcome in (ASKS, OTHER):
        named = asks and "enable_proxy_auth" in reply.text if outcome == ASKS else "authentication" not in reply.text
        return reply.is_error and named and reply.ms < 10000, "%d ms: %s" % (reply.ms, reply.short(160))
    ok = not reply.is_error and body_of(reply).get("status") == outcome
    return ok, reply.short(160)


# ---- prompt: the logins a headless browser asks nobody for ----

# What each way does in a page of the site, for its /auth page to ask for a
# login.
ASKING = {
    "navigate": ("navigate", {"url": "%s"}),
    "open-tab": ("open_tab", {"url": "%s"}),
    "open-tab-behind": ("open_tab", {"url": "%s", "background": True}),
    "link": ("evaluate_js", {"expression": "const a = document.createElement('a'); a.href = '%s'; a.click(); 1"}),
    "frame": ("evaluate_js", {"expression": "const f = document.createElement('iframe'); f.src = '%s'; document.body.append(f); 1"}),
    "fetch": ("evaluate_js", {"expression": "fetch('%s').catch(() => 0); 1"}),
    "image": ("evaluate_js", {"expression": "new Image().src = '%s'; 1"}),
}
# The most one of the loads after it may take, in ms.
PROMPT_LIMIT = 3000


def in_time(reply, asks):
    """`reply`, of a load that `asks` for a login or not, came in time."""
    if reply.ms > PROMPT_LIMIT or reply.is_error != asks or asks and "asks for HTTP authentication" not in reply.text:
        raise RuntimeError("%s took %d ms: %s" % (reply.name, reply.ms, reply.short(160)))


def after_prompt(server, site, way):
    tool, args = ASKING[way]
    server.call(tool, {name: value % site.url("/auth") if value is not True else value for name, value in args.items()})
    time.sleep(0.5)
    in_time(server.call("open_tab", {"url": site.url("/auth")}), True)
    in_time(server.call("open_tab", {}), False)
    in_time(server.call("navigate", {"url": site.url("/second.html")}), False)


def ends(code, wanted):
    """What a page asks its site for ends, as `wanted`, when it gets the 401."""
    def check(server, site):
        within = "Promise.race([%s, new Promise(late => setTimeout(() => late('pending'), 3000))])"
        ended = body_of(server.call("evaluate_js", {"expression": within % (code % site.url("/auth"))})).get("value")
        if ended != wanted:
            raise RuntimeError("it ended as %r" % ended)
    return check


# An element of the page that asks for the URL, and the event it ends with.
ELEMENT = ("new Promise(end => { const el = document.createElement('%s'); el.onload = () => end('load');"
           " el.onerror = () => end('error'); el.src = '%%s'; document.body.append(el); })")


def url_logs_in(server, site):
    in_time(server.call("navigate", {"url": site.url("/auth").replace("://", "://user:pass@")}), False)


def agent_logs_in(server, site):
    """A challenge an intercept of the agent's holds is the agent's."""
    if server.browser == "chrome":
        return agent_logs_in_on_chrome(server, site)
    bidi = lambda method, **params: server.call("send_bidi_command", {"method": method, "params": params})
    bidi("session.subscribe", events=["network.authRequired"])
    bidi("network.addIntercept", phases=["authRequired"])
    server.call("evaluate_js", {"expression": "window.status = 0; fetch('%s').then(got => { window.got = got.status }); 1" % site.url("/auth")})
    time.sleep(0.5)
    events = server.call("get_custom_events", {}).text
    request = re.search(r'"request": "([^"]+)"', events)
    if not request:
        raise RuntimeError("no network.authRequired event: " + events[:160])
    answer = bidi("network.continueWithAuth", request=request.group(1), action="provideCredentials",
                  credentials={"type": "password", "username": "user", "password": "pass"})
    time.sleep(0.5)
    got = body_of(server.call("evaluate_js", {"expression": "window.got"})).get("value")
    if got != 200:
        raise RuntimeError("the fetch got %r; the answer: %s" % (got, answer.short(120)))


def agent_logs_in_on_chrome(server, site):
    """Chrome asks one session alone (#393): the agent's while its `Fetch`
    handles logins, also after a navigation, and the server's once it ends."""
    def cdp(method, **params):
        reply = server.call("send_cdp_command", {"method": method, "params": params})
        if reply.is_error:
            raise RuntimeError(reply.short(160))

    def request_of(event):
        for _ in range(20):
            events = json.loads(server.call("get_custom_events", {"clear": True}).text)
            for got in events if isinstance(events, list) else events["events"]:
                if got["method"] == event:
                    return got["params"]["requestId"]
            time.sleep(0.1)
        raise RuntimeError("no " + event)

    server.call("navigate", {"url": site.url("/second.html")})
    cdp("Fetch.enable", patterns=[{"urlPattern": "*/auth*"}], handleAuthRequests=True)
    server.call("navigate", {"url": site.url("/basic.html")})
    server.call("evaluate_js", {"expression": "fetch('%s').then(got => { window.got = got.status }); 1" % site.url("/auth")})
    cdp("Fetch.continueRequest", requestId=request_of("Fetch.requestPaused"))
    login = {"response": "ProvideCredentials", "username": "user", "password": "pass"}
    cdp("Fetch.continueWithAuth", requestId=request_of("Fetch.authRequired"), authChallengeResponse=login)
    time.sleep(0.5)
    got = body_of(server.call("evaluate_js", {"expression": "window.got"})).get("value")
    if got != 200:
        raise RuntimeError("the fetch got %r" % got)
    cdp("Fetch.disable")


def agent_leaves(how):
    """Once the agent's `Fetch` ends (disabled, or `how`: its tab closed),
    nobody sees the logins again, in the pages open meanwhile either, its
    tab's, another's and a frame's (#409), and in one loaded after it."""
    def check(server, site):
        server.call("evaluate_js", {"expression": FRAMED % site.url("/basic.html")})
        other = re.search(r"tab-\d+", server.call("open_tab", {"url": site.url("/basic.html")}).text).group(0)
        if server.browser == "chrome":
            reply = server.call("send_cdp_command", {"method": "Fetch.enable", "params": {"handleAuthRequests": True}})
            if reply.is_error:
                raise RuntimeError(reply.short(160))
        if how == "closed":
            server.call("close_tab", {"tab_id": other})
        elif server.browser == "chrome":
            server.call("send_cdp_command", {"method": "Fetch.disable"})
        time.sleep(0.5)
        in_frame = "document.querySelector('iframe').contentWindow.fetch('%s').then(got => got.status)"
        if how != "closed":
            FETCH_ENDS(server, site)
            server.call("switch_tab", {"tab_id": next(tab for tab in tabs_of(server) if tab != other)})
        FETCH_ENDS(server, site)
        ends(in_frame, 401)(server, site)
        server.call("navigate", {"url": site.url("/basic.html")})
        FETCH_ENDS(server, site)
    return check


# Adds a frame of the page's site to the page, and waits for it.
FRAMED = ("new Promise(loaded => { const f = document.createElement('iframe'); f.onload = () => loaded(1);"
          " f.src = '%s'; document.body.append(f); })")


def tabs_of(server):
    return re.findall(r"\btab-\d+\b", server.call("list_tabs", {}).text)


def proxied_page_asks(server, site):
    """A site's own login, while enable_proxy_auth answers the proxy's."""
    server.call("enable_proxy_auth", {"username": "user", "password": "secret", "prewarm_url": "about:blank"})
    time.sleep(1)
    for _ in range(2):
        in_time(server.call("open_tab", {"url": "http://site.test/login"}), True)
    in_time(server.call("open_tab", {"url": HTTP}), False)


FETCH_ENDS = ends("fetch('%s').then(got => got.status)", 401)
PROMPT = {"after-" + way: lambda server, site, way=way: after_prompt(server, site, way) for way in ASKING}
PROMPT.update({"fetch-ends": FETCH_ENDS, "image-ends": ends(ELEMENT % "img", "error"),
               "script-ends": ends(ELEMENT % "script", "error"), "frame-ends": ends(ELEMENT % "iframe", "load"),
               "url-credentials": url_logs_in, "agent-intercept": agent_logs_in, "agent-leaves": agent_leaves("disabled"),
               "agent-tab-closes": agent_leaves("closed"),
               "proxied-page": proxied_page_asks})


def without_a_person(options, site, port, way):
    """Runs `way` of PROMPT in a browser of its own."""
    command = [options.bin, "--browser", options.browser, "--tool-groups", "all", "--headless"]
    server = Server(command + (["--proxy-server", "http://127.0.0.1:%d" % port] if way == "proxied-page" else []), timeout=120)
    server.browser = options.browser
    try:
        if way != "proxied-page":
            server.call("navigate", {"url": site.url("/basic.html")})
        else:
            server.call("list_tabs")
        PROMPT[way](server, site)
    finally:
        server.close()
    return True, ""


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", help="a way")
    parser.add_argument("--visible", action="store_true")
    args = parser.parse_args()

    command = [args.bin, "--browser", args.browser, "--tool-groups", "perf"] + ([] if args.visible else ["--headless"])
    site = Site()
    server = Server(command, timeout=120)
    failures = count = 0
    try:
        for way, (steps, status) in WAYS.items():
            if args.only and args.only != way:
                continue
            count += 1
            if isinstance(status, dict):
                status = status[args.browser]
            try:
                ok, detail = checked(*run(server, site, steps), status)
            except Exception as error:  # a cell that cannot run is a failure
                ok, detail = False, str(error)[:220]
            failures += not ok
            print("%s %-22s %s" % ("PASS" if ok else "FAIL", way, "" if ok else detail), flush=True)
    finally:
        server.close()
    proxy = ThreadingHTTPServer(("127.0.0.1", 0), Proxy)
    proxy.handle_error = lambda *_: None  # a browser that hangs up
    threading.Thread(target=proxy.serve_forever, daemon=True).start()
    port = proxy.server_address[1]
    alone = {"proxy/" + way: lambda way=way: behind_proxy(command, port, way) for way in PROXY}
    if not args.visible:
        alone.update({"prompt/" + way: lambda way=way: without_a_person(args, site, port, way) for way in PROMPT})
    for way, cell in alone.items():
        if args.only and args.only != way:
            continue
        count += 1
        try:
            ok, detail = cell()
        except Exception as error:  # a cell that cannot run is a failure
            ok, detail = False, str(error)[:220]
        failures += not ok
        print("%s %-22s %s" % ("PASS" if ok else "FAIL", way, "" if ok else detail), flush=True)
    site.stop()
    print("Navigation matrix (%s): %d cells, %d failure(s)" % (args.browser, count, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
