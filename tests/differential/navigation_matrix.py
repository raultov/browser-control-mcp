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
`<object>`; a page kept in the back-forward cache and a move within the
page by URL give the status of the page too; and each way of reaching a page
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
`onward/...`: a page that goes on to another by script (#425), however it does
and whatever loaded it: the status is the one the site sent for the URL the
reply names, the page's or the other's, never one's with the other's. When the
page goes on before its `load` the other one is waited for, and named, also
when that one goes on too, its server answers late or it is the one before,
which the back-forward cache may have kept; when it fails to load, so
does the call. One that stops loading without its `load` (`window.stop()`, or a
script that goes to a 204, to a link no application takes or to a URL the
browser refuses) is answered as it stops, one that gives itself another URL as it
loads (`pushState`, a fragment) once it has loaded, one whose server answers late
once it did, and one that opens a dialog at once, naming it.
`hurry/...`: a call sent right after the reply about such a page, onto one that
fails to load, fails too, and at once; onto one that goes on as well, it names the
page the tab ends on (#430: Firefox gives the first up, and the call failed), and
onto a URL that gives no page it fails.
`local/...`: with `--local`, a page that goes on before its `load` to one that is
not local fails naming it, and the tab is sent back to about:blank. One that goes on
later (`local/then-...`, #432) is left by the next call on the tab, which says so,
also when the other page opens a dialog or pauses, when an input call failed
meanwhile (`failed-input`) and in the tab a browser starts with (`start-...`); calls
sent with one that loads another page (`at-once`) read nothing of it, nor stop the
load. Where a click leads stays, also when a call does not leave it: the page asks
before, or the URL is a 204 or a download (`click-held`...); not when a call loads
that page again (`click-again`).
`frames/...`: a move over the entry a link followed in a frame added (#427) is of
the page, which stays, and is answered once the frame has loaded what its server
gives it now, wherever the frame is and however late: Chrome took 30 s, and
Firefox failed when the server took over 1 s. When it gives no page (a 204, a
download) nothing moves, and the call fails, as it does for the tab's own page.
`frames/page-...`: a move of the page itself waits for no frame: neither those of a
page the browser kept (its back-forward cache), nor one that its `popstate` handler
adds, nor does it fail when the page adds an entry of its own at once.
`left/...`: a page that gives itself another URL as the tab leaves it, on a timer or
from its `beforeunload` or `pagehide` handler (as one that saves its scroll position
with `history.replaceState`), is not the one the reply names: Firefox answers its own
command at that change, up to some ms before it says that the tab goes. When the
other gives no page the call fails, on Chrome too, which took the change for the move.
`opened/...`: `open_tab`, in front or behind, says of a page what `navigate` says:
its URL and its notes (#437), or why it fails, at once when `navigate` does (#429:
Chrome took 30 s for a page that opens a dialog as it loads), naming the tab.
`silent/...`: a server that takes the request and never answers it (#431) is waited
for 30 s, whatever asks it, and the reply is of the page the tab is still at, with
the note, also when that page gives itself another URL meanwhile; one that stops, or
moves within itself, before it goes to such a server is answered as it does (on
Firefox one that stops is waited for as well). Chrome answers nothing asked of the
page meanwhile, and each took 10 s more.
`unasked/...`: what a browser asks a person before it goes on, in a window no tool
can answer, is not asked (#428, on Firefox): a form a local page sends to an `http`
site is sent, a reload sends again the form its page answered, and headless a page
that prints goes on, all at once.
Whatever the way, `list_tabs` gives the URL the page is at (#375: Firefox
announces no event for a move back from a `#fragment` to the page without
one, and the list kept the URL the tab had left).

Usage (from the repository root):
    python3 -I tests/differential/navigation_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only way] [--part K/N]
`--part 2/4` runs the second of every four cells: `make e2e` runs the parts at
once. Exits 1 when a cell fails.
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
import urllib.parse
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import quote

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path[:0] = [HERE, os.path.join(ROOT, "tests", "compare")]

import pipelined_matrix  # noqa: E402
from mcp_client import Server  # noqa: E402
from siteserver import SITE, Site  # noqa: E402
from targets import add_part, in_part  # noqa: E402

PUSH = {"evaluate_js": "history.pushState({}, '', '#pushed'); 1"}


def to(path):
    return {"navigate": path}


# Its WebSocket (refused) keeps a page out of the back-forward caches: a move
# back asks its server for it again.
NOT_KEPT = "<script>window.socket = new WebSocket('ws://' + location.host + '/no-socket')</script>"


def page_at(**page):
    return "/page?" + urllib.parse.urlencode(page)


def turning(path, html=NOT_KEPT):
    """The path of a page of `html` that gives what `path` does after TURN."""
    return "/turning?" + urllib.parse.urlencode({"to": path, "html": html})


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
# The status of a cell whose last step must fail at once, its entry giving no
# page now, with the tab left where it was.
NO_PAGE = "no page"
# From now on /turning gives what its `to` says, or its page again.
TURN = {"turn": "on"}
TURN_BACK = {"turn": "off"}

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
    "back-to-a-kept-page": ([to("/kept.html"), to("/status/404"), BACK], 200),
    # Past the navigations whose requests the server keeps.
    "back-to-a-page-kept-for-long": ([to("/kept.html"), to("/basic.html"), to("/second.html"), to("/status/404"),
                                      BACK, BACK, BACK], 200),
    "fragment": ([to("/basic.html"), to("/basic.html#there")], 200),
    "fragment-of-an-error": ([to("/status/404"), to("/status/404#there")], 404),
    "url-asking-auth": ([to("/auth")], AUTH),
    "reload-asking-auth": ([RENEW, to("/session"), EXPIRE, RELOAD], AUTH),
    "back-to-asking-auth": ([RENEW, to("/session"), to("/second.html"), EXPIRE, BACK], AUTH),
    "forward-to-asking-auth": ([RENEW, to("/second.html"), to("/session"), BACK, EXPIRE, FORWARD], AUTH),
    "open-tab-asking-auth": ([{"open": "/auth"}], AUTH),
    "report-asking-auth": ([{"report": "/auth"}], AUTH),
    "reload-to-bearer": ([RENEW, to("/session"), EXPIRE_BEARER, RELOAD], 401),
    "back-to-bearer": ([RENEW, to("/session"), to("/second.html"), EXPIRE_BEARER, BACK], 401),
    "back-to-no-content": ([TURN_BACK, to(turning("/status/204")), to("/second.html"), TURN, BACK], NO_PAGE),
    "back-to-a-download": ([TURN_BACK, to(turning("/download")), to("/second.html"), TURN, BACK], NO_PAGE),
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


def active_tab(server, **ids):
    """The active tab, as `list_tabs` gives it."""
    tabs = body_of(server.call("list_tabs", ids))
    return next(tab for tab in tabs["tabs"] if tab["tab_id"] == tabs["active_tab_id"])


def active_url(server, **ids):
    """The URL `list_tabs` gives for the active tab."""
    return active_tab(server, **ids)["url"]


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
        if tool in ("session", "turn"):
            urllib.request.urlopen(site.url("/%s/%s" % (tool, arg)), timeout=10).read()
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
    listed = active_url(server)
    server.call("close_tab", {})
    return reply, href, listed


def checked(reply, href, listed, status, browser):
    """Whether `reply` is what a document of `status` (one, or one for each
    browser) gives, and why not."""
    status = status[browser] if isinstance(status, dict) else status
    if status == AUTH:
        ok = reply.is_error and "asks for HTTP authentication" in reply.text
        return ok, reply.short(160)
    if status == FAILED_AGAIN:
        ok = reply.is_error and "Navigation failed:" in reply.text and "(http://127.0.0.1:" in reply.text
        return ok, reply.short(160)
    if status == NO_PAGE:
        ok = reply.is_error and "Navigation failed:" in reply.text and reply.ms <= ONWARD_LIMIT and href.endswith("/second.html")
        return ok, "%d ms, at %s: %s" % (reply.ms, href[-40:], reply.short(160))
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


# ---- onward: a page that goes on to another by script ----

# How a page goes on, once told to (`go`): before its `load`, or at it. Or
# how it stops loading, and stays.
BEFORE_LOAD = {
    "inline": "<script>go()</script>",
    "timer": "<script>setTimeout(go)</script><img src='/slow?ms=300'>",
    "form": "<form action='OTHER'></form><script>if (told()) document.forms[0].submit()</script>",
    # By way of a page that goes on too, and to one that answers late (LATE_MS).
    "chain": "<script>go()</script>",
    "slow": "<script>go()</script>",
    # Back to the page before, which the back-forward caches keep when it is a 200.
    "backwards": "<script>if (told()) history.back()</script><img src='/slow?ms=300'>",
}
AT_LOAD = {
    "load": "<script>addEventListener('load', go)</script>",
    "pageshow": "<script>addEventListener('pageshow', go)</script>",
}
STAYS = {
    "stop": "<script>if (told()) window.stop()</script>",
    "nocontent": "<script>if (told()) location.replace('/status/204')</script>",
    "application": "<script>if (told()) location.replace('no-application-takes:this')</script>",
    "data": "<script>if (told()) location.replace('data:text/html,there')</script>",
    # It does neither, but its server answers late (LATE_MS).
    "late": "",
}
# Longer than Firefox looks for a history move to end (1 s).
LATE_MS = 1500
# How it gives itself another URL, before its image has loaded.
MOVES = {
    "push": "<script>if (told()) history.pushState({}, '', '/moved')</script><img src='/slow?ms=300'>",
    "replace": "<script>if (told()) history.replaceState({}, '', '/moved')</script><img src='/slow?ms=300'>",
    "fragment": "<script>if (told()) location.hash = 'moved'</script><img src='/slow?ms=300'>",
}
# How it opens a dialog, also once it has another URL.
DIALOGS = {
    "dialog": "<script>if (told()) alert('hello')</script>",
    "moved-dialog": "<script>if (told()) { history.pushState({}, '', '/moved'); alert('hello') }</script>",
}
# How it goes on to a page that fails to load.
FAILS = {"refused": "<script>go()</script>"}
GOES = {**BEFORE_LOAD, **AT_LOAD, **STAYS, **MOVES, **DIALOGS, **FAILS}
KEPT = "/kept.html"
# Its WebSocket (refused) keeps it out of the back-forward caches: a move back
# runs its scripts again.
ONWARD_PAGE = ("<title>first</title><script>window.socket = new WebSocket('ws://' + location.host + '/no-socket');"
               " const told = () => localStorage.onward;"
               " const go = () => { if (told()) location.replace('OTHER') }</script>")
# Each cell: how the page goes on, what loads it, and the status the site
# answers it and the other with.
ONWARD = {"%s-%s-%d-to-%d" % (how, by, *sent): (how, by, sent) for how in GOES
          for by in ("navigate", "reload", "back") for sent in ((200, 404), (404, 200))
          if how not in {**DIALOGS, **FAILS} or sent[0] == 200}
# Firefox tells nothing of a link of an application once it answered the move:
# such a page is answered after 30 s.
UNTOLD = ("application-back-200-to-404", "application-back-404-to-200")
# The most the reply may take, in ms: a page that goes on or stops fires no
# `load`, and waiting for it takes 30 s.
ONWARD_LIMIT = 5000


def onward_html(how, other):
    """A page that goes on to `other` as `how` says."""
    first = other if how != "chain" else page_at(html="<script>location.replace('%s')</script>" % other)
    return (ONWARD_PAGE + {**GOES, **LATER}[how]).replace("OTHER", first)


def told_to_go_on(server, site, page, by):
    """The reply to `by` in the active tab, which loads `page`, told by then
    to go on as it does."""
    tell = lambda on: server.call("evaluate_js", {"expression": "localStorage.onward = '%s'" % on})
    tell("")
    if by != "navigate":
        server.call("navigate", {"url": site.url(page)})
        tell("yes")
    if by == "back":
        server.call("navigate", {"url": site.url("/second.html")})
        return server.call("navigate", {"history": "back"}, timeout=60)
    if by == "reload":
        return server.call("reload", {}, timeout=60)
    tell("yes")
    return server.call("navigate", {"url": site.url(page)}, timeout=60)


def goes_on(server, site, cell):
    """Runs `cell` of ONWARD in a new tab, and checks the last reply."""
    how, by, (status, other_status) = ONWARD[cell]
    other = page_at(status=other_status, ms=LATE_MS) if how == "slow" else "/status/%d" % other_status
    if how == "backwards" and other_status == 200:
        other = KEPT
    refused = refused_url()
    html = onward_html(how, refused if how in FAILS else other)
    page = page_at(status=status, html=html, ms=LATE_MS if how == "late" else 0)
    sent = {page: status, other: other_status, "/moved": status, page + "#moved": status}
    server.call("open_tab", {"url": site.url(other if how == "backwards" else "/basic.html")})
    reply = told_to_go_on(server, site, page, by)
    state = server.call("evaluate_js", {"expression": "document.readyState"})
    server.call("handle_dialog", {"accept": True})
    server.call("close_tab", {})
    if how in DIALOGS:
        ok = reply.is_error and 'dialog ("hello")' in reply.text and reply.ms <= ONWARD_LIMIT
        return ok, "%d ms: %s" % (reply.ms, reply.short(160))
    if how in FAILS:
        ok = reply.is_error and "(%s)" % refused in reply.text and reply.ms <= ONWARD_LIMIT
        return ok, "%d ms: %s" % (reply.ms, reply.short(160))
    if reply.is_error or reply.ms > ONWARD_LIMIT:
        return False, "%d ms: %s" % (reply.ms, reply.short(160))
    body = body_of(reply)
    named = body["url"].replace(site.url(""), "").rstrip("?")
    waits = how in BEFORE_LOAD
    moved = page + "#moved" if how == "fragment" else "/moved"
    if named not in ((other,) if waits else (page,) if how in STAYS else (moved,) if how in MOVES else (page, other)):
        return False, "it names %s" % named[:80]
    if how in MOVES and body_of(state).get("value") != "complete":
        return False, "answered after %d ms, before the page loaded: %s" % (reply.ms, state.short(60))
    notes = "the server answered HTTP %d" % sent[named] in (body.get("notes") or [])
    ok = body.get("status") == sent[named] and notes == (sent[named] >= 400)
    return ok, "status %s, notes %s for %s; the site sent %d" % (body.get("status"), body.get("notes"), named[:40], sent[named])


# ---- frames: an entry that a frame of the page added ----

# A page of a frame that tells the tab's page once it has loaded.
def telling(word, more=""):
    return "<script>addEventListener('load', () => top.postMessage('%s', '*'))</script>%s" % (word, more)


# Where the frame is: its window from the tab's page, and the site of the page
# it goes back to and of the one it leaves (another process when they differ).
FRAMES = {
    "own": ("f.contentWindow", "url", "url"),
    "other": ("f.contentWindow", "other_origin", "other_origin"),
    "from-other": ("f.contentWindow", "url", "other_origin"),
    "to-other": ("f.contentWindow", "other_origin", "url"),
    "nested": ("f.contentWindow.frames[0]", "url", "url"),
    "nested-other": ("f.contentWindow.frames[0]", "other_origin", "other_origin"),
}
# What the server gives the frame as the tab goes back, and what the frame has
# told the tab's page by the reply.
BACK_TO = {
    "page": (page_at(html=telling("back")), ["back"]),
    "late": (page_at(html=telling("back"), ms=LATE_MS), ["back"]),
    "image": (page_at(html=telling("back", "<img src='/slow?ms=%d'>" % LATE_MS)), ["back"]),
    "inline": (page_at(html="<script>location.replace('%s')</script>" % page_at(html=telling("other"))), ["other"]),
    "stop": (page_at(html="<script>window.stop()</script><img src='/slow?ms=%d'>" % LATE_MS), []),
    "hangup": ("/hangup", []),
    "no-content": ("/status/204", None),
    "download": ("/download", None),
}
MOVED = {"%s-%s" % (where, gives): (where, gives) for where in FRAMES for gives in BACK_TO}
# How the frame moves within its page: that is answered at once too.
WITHIN = {"push": "f.contentWindow.history.pushState({}, '', '/pushed')", "fragment": "f.contentWindow.location.hash = 'there'"}


def page_of_a_frame(server, site, where, gives):
    """Opens a page whose frame, `where` it says, was at one that `gives` what
    BACK_TO says from now on, and followed a link to another."""
    window, *origins = FRAMES[where]
    first, second = (getattr(site, origin) for origin in origins)
    urllib.request.urlopen(site.url("/turn/off"), timeout=10).read()
    frame = first(turning(BACK_TO[gives][0], telling("first")))
    if window.endswith("frames[0]"):
        frame = first(page_at(html='<iframe src="%s"></iframe>' % frame.replace("&", "&amp;")))
    page = page_at(html='<script>window.told = []; onmessage = event => told.push(event.data)</script><iframe id="f" src="%s"></iframe>'
                   % frame.replace("&", "&amp;"))
    server.call("open_tab", {"url": site.url(page)})
    server.call("evaluate_js", {"expression": "new Promise(there => { addEventListener('message', event => event.data === 'second' && there(1));"
                                " %s.location = '%s' })" % (window, second(page_at(html=telling("second"))))})
    urllib.request.urlopen(site.url("/turn/on"), timeout=10).read()
    return page


def moved(server, site, page, step, told, least=0):
    """Whether the history move `step` is answered as one of `page`, once its
    frame has told it `told`; None when nothing is to move."""
    server.call("evaluate_js", {"expression": "told.length = 0"})
    reply = server.call("navigate", {"history": step}, timeout=60)
    got = body_of(server.call("evaluate_js", {"expression": "told.join()"})).get("value")
    detail = "%d ms, told %s: %s" % (reply.ms, got, reply.short(200))
    if told is None:
        return reply.is_error and "nothing moved" in reply.text and reply.ms <= ONWARD_LIMIT and not got, detail
    if reply.is_error:
        return False, detail
    body = body_of(reply)
    named = body["url"] == site.url(page) and body.get("status") == 200 and not body.get("notes")
    return named and got == ",".join(told) and least <= reply.ms <= ONWARD_LIMIT, detail


def moves_a_frame(server, site, cell):
    """Runs `cell` of MOVED in a new tab: back, and forward when it went."""
    where, gives = MOVED[cell]
    told = BACK_TO[gives][1]
    page = page_of_a_frame(server, site, where, gives)
    ok, detail = moved(server, site, page, "back", told, LATE_MS if gives in ("late", "image") else 0)
    if ok and told is not None and gives != "inline":
        ok, detail = moved(server, site, page, "forward", ["second"])
        detail = "forward: " + detail
    server.call("close_tab", {})
    return ok, detail


# A move of the page itself: the page it goes back to, and the script that
# leaves it an entry behind (none: the tab goes to another page).
ADDS_A_FRAME = "<script>onpopstate = () => { const f = document.createElement('iframe'); f.src = '/slow?ms=60000'; document.body.append(f) }</script>"
PUSHES_AS_SHOWN = "<script>onpageshow = event => { if (event.persisted) %s }</script>"
OF_THE_PAGE = {
    "kept": ("<iframe src='/kept.html'></iframe><iframe src='%s'></iframe>", None),
    "kept-pushes": (PUSHES_AS_SHOWN % "history.pushState({}, '', '/pushed')", None),
    "kept-replaces": (PUSHES_AS_SHOWN % "history.replaceState({}, '', '/pushed')", None),
    "kept-to-fragment": (PUSHES_AS_SHOWN % "location.hash = 'there'", None),
    "push": (ADDS_A_FRAME, "history.pushState({}, '', '/pushed')"),
    "state": (ADDS_A_FRAME, "history.pushState({}, '')"),
    "fragment": (ADDS_A_FRAME, "location.hash = 'there'"),
    "trap": ("<script>onpopstate = () => history.pushState({}, '', '/pushed')</script>", "history.pushState({}, '', '/pushed')"),
}


def moves_the_page(server, site, how):
    """Runs `how` of OF_THE_PAGE in a new tab, then goes back: the reply is of
    the page, at once, and says nothing of its frames."""
    html, leaves = OF_THE_PAGE[how]
    html = html.replace("%s", site.other_origin("/kept.html"))
    server.call("open_tab", {"url": site.url("/kept.html?" + urllib.parse.urlencode({"html": html}))})
    server.call("evaluate_js", {"expression": "window.same = 1; %s; 1" % (leaves or "")})
    if not leaves:
        server.call("navigate", {"url": site.url("/second.html")})
    reply = server.call("navigate", {"history": "back"}, timeout=60)
    same, href = body_of(server.call("evaluate_js", {"expression": "[window.same, location.href]"}))["value"]
    server.call("close_tab", {})
    detail = "%d ms, the same page: %s, at %s: %s" % (reply.ms, same, href[-60:], reply.short(200))
    if reply.is_error:
        return False, detail
    body = body_of(reply)
    named = body["url"] == href and body.get("status") == 200 and not body.get("notes")
    return named and same == 1 and reply.ms <= ONWARD_LIMIT, detail


def moves_within_a_frame(server, site, how):
    """Runs `how` of WITHIN in a new tab, then goes back over it."""
    page = page_of_a_frame(server, site, "own", "page")
    server.call("evaluate_js", {"expression": WITHIN[how] + "; 1"})
    outcome = moved(server, site, page, "back", [])
    server.call("close_tab", {})
    return outcome


# ---- left: a page that gives itself another URL as the tab leaves it ----

RENAMES = {
    "timer": "let n = 0; setInterval(() => history.replaceState({}, '', '#' + n++), 50)",
    "beforeunload": "onbeforeunload = () => { history.replaceState({left: 1}, '') }",
    "pagehide": "onpagehide = () => { history.replaceState({left: 1}, '') }",
}
# What the site gives the tab for it, after LEFT_MS.
THERE = page_at(html="<title>there</title>")
LEFT_FOR = {"page": THERE, "no-content": "/status/204", "download": "/download"}
LEFT_MS = 700
LEFT = {"%s-%s-%s" % (how, by, gives): (how, by, gives) for how in RENAMES for by in ("navigate", "back", "reload")
        for gives in LEFT_FOR if by != "reload" or gives == "page"}


def leaves(server, site, cell):
    """Runs `cell` of LEFT in a new tab: the reply is of the page it goes to, or
    fails and the tab stays."""
    how, by, gives = LEFT[cell]
    there = "/after?" + urllib.parse.urlencode({"ms": LEFT_MS, "to": LEFT_FOR[gives]})
    renames = "<script>window.same = 1; %s</script>" % RENAMES[how]
    first = turning(there) if by == "back" else "/second.html"
    page = turning(there, renames) if by == "reload" else page_at(html=renames)
    urllib.request.urlopen(site.url("/turn/off"), timeout=10).read()
    server.call("open_tab", {"url": site.url(first)})
    server.call("navigate", {"url": site.url(page)})
    urllib.request.urlopen(site.url("/turn/on"), timeout=10).read()
    call, wanted = {"navigate": (("navigate", {"url": site.url(there)}), there), "back": (("navigate", {"history": "back"}), first),
                    "reload": (("reload", {}), page)}[by]
    reply = server.call(*call, timeout=60)
    same = body_of(server.call("evaluate_js", {"expression": "window.same === 1"})).get("value")
    server.call("close_tab", {})
    detail = "%d ms, %s the page left: %s" % (reply.ms, "at" if same else "not at", reply.short(200))
    if gives != "page":
        return reply.is_error and "Navigation failed:" in reply.text and same is True and reply.ms <= ONWARD_LIMIT, detail
    if reply.is_error:
        return False, detail
    body = body_of(reply)
    named = body["url"].split("#")[0] == site.url(wanted) and body.get("status") == 200 and not body.get("notes")
    return named and same is False and LEFT_MS <= reply.ms <= ONWARD_LIMIT, detail


# ---- local: with --local, a page that goes on to one that is not local ----

# A site that is not local, by http: Firefox asks a person before a page of
# 127.0.0.1 sends a form there (`unasked/`).
REMOTE = "http://remote.test"
# Each cell: how the page goes on, and what loads it.
LOCAL = {"%s-%s" % (how, by): (how, by) for how in ("inline", "timer", "form", "chain") for by in ("navigate", "reload", "back")}
# How a page goes on once it has loaded: when the call that loaded it may have
# answered, or some time later.
LATER = {
    **AT_LOAD,
    "refresh": "<script>if (told()) document.write('<meta http-equiv=refresh content=\"0;url=OTHER\">')</script>",
    "later": "<script>const asks = setInterval(() => { if (told()) { clearInterval(asks); go() } }, 100)</script>",
}
# Each cell: how the page goes on, what loads it, and the page it goes on to.
THEN = {"then-%s-%s" % (how, by): (how, by, "there") for how in LATER for by in ("navigate", "reload", "back") if how != "later"}
THEN.update({
    "then-later": ("later", "navigate", "there"),
    "then-open_tab": ("later", "open_tab", "there"),
    "then-dialog": ("later", "navigate", "<script>alert('there')</script>"),
    "then-pause": ("later", "navigate", "<script>debugger</script>there"),
})


def routed(server, there="there", **ids):
    """Has the active tab get the pages of REMOTE from here: `there`."""
    page = {"body": "<!doctype html>" + there, "content_type": "text/html"}
    server.call("mock_route", dict(ids, url_pattern=REMOTE + "/*", **page))


def goes_there(server, **ids):
    """Whether the active tab gets to REMOTE, as `list_tabs` says it."""
    for _ in range(50):
        if active_url(server, **ids) == REMOTE + "/there":
            return True
        time.sleep(0.1)
    return False


def next_leaves(server, **ids):
    """Whether the active tab gets to REMOTE by itself, and the next call on it
    leaves it on about:blank and says why."""
    went, where = goes_there(server, **ids), dict(ids, expression="location.href")
    after, last = server.call("evaluate_js", where), server.call("evaluate_js", where)
    ok = went and "--local" in after.text and REMOTE not in after.text and body_of(last).get("value") == "about:blank"
    return ok, "%s; then %s" % (after.short(300), last.short(80))


def start_tab_left(server, site, how):
    """The tab a browser starts with goes to REMOTE by a script, in another
    instance too, or by a raw command to a URL that redirects there."""
    ids = {"instance_id": "other"} if how == "instance" else {}
    if ids:
        server.call("open_instance", {"browser": server.browser, "label": "other"})
    else:
        server.call("restart_browser", {})
    routed(server, **ids)
    if how != "raw":
        server.call("evaluate_js", dict(ids, expression="setTimeout(() => { location = '%s/there' }, 100); 1" % REMOTE))
        ok, detail = next_leaves(server, **ids)
        if ids:
            server.call("close_instance", ids)
        return ok, detail
    url = site.url("/redirect?to=" + quote(REMOTE + "/there"))
    if server.browser == "chrome":
        reply = server.call("send_cdp_command", {"method": "Page.navigate", "params": {"url": url}})
    else:
        there = {"context": active_tab(server)["target_id"], "url": url, "wait": "none"}
        reply = server.call("send_bidi_command", {"method": "browsingContext.navigate", "params": there})
    if "--local" not in reply.text:
        return next_leaves(server)
    # It was there before the command was answered.
    return active_url(server) == "about:blank", reply.short(300)


def failed_input_leads_nowhere(server, site):
    """A page goes to REMOTE by itself after input calls that failed."""
    server.call("open_tab", {"url": site.url("/basic.html")})
    routed(server)
    server.call("evaluate_js", {"expression": "localStorage.onward = ''"})
    server.call("navigate", {"url": site.url(page_at(html=onward_html("later", REMOTE + "/there")))})
    failed = [server.call("press_key", {"key": "NoSuchKey"}), server.call("click_element", {"selector": "#none"})]
    server.call("evaluate_js", {"expression": "localStorage.onward = 'yes'"})
    ok, detail = next_leaves(server)
    server.call("close_tab", {})
    return ok and all(reply.is_error for reply in failed), detail


def read_at_once(server, site):
    """Calls sent with one that loads another page in a tab that went to
    REMOTE: they read nothing of it, and the load ends as it does alone."""
    server.call("open_tab", {"url": site.url("/basic.html")})
    routed(server)
    told_to_go_on(server, site, page_at(html=onward_html("later", REMOTE + "/there")), "navigate")
    went, url = goes_there(server), site.url("/slow?ms=1500")
    read = ("evaluate_js", {"expression": "location.href"})
    loaded, *reads = pipelined_matrix.at_once(server, [("navigate", {"url": url}), read, read])
    server.call("close_tab", {})
    ok = went and not loaded.is_error and body_of(loaded)["url"] == url and not any(REMOTE in reply.text for reply in reads)
    return ok, "; ".join(reply.short(160) for reply in (loaded, *reads))


# How a `navigate` does not leave a page: what it goes to, and says.
UNLEFT = {"held": ("/second.html", "beforeunload"), "no-content": ("/status/204", "ABORTED"), "download": ("/download", "is a download")}


def stays_where_a_click_led(server, site, how):
    """A page of REMOTE a click led to, and a `navigate` that does not leave it:
    it asks before it is left, or the URL has no page. The call says so, and the
    page stays."""
    path, why = UNLEFT[how]
    asks = "<script>onbeforeunload = event => event.preventDefault()</script>" if how == "held" else ""
    server.call("open_tab", {"url": site.url(page_at(html="<a href='%s/there'>go</a>" % REMOTE))})
    routed(server, asks + "<button>there</button>")
    server.call("click_element", {"selector": "a"})
    went = goes_there(server)
    # A page may ask once a person acted on it.
    server.call("click_element", {"selector": "button"})
    unleft = server.call("navigate", {"url": site.url(path)})
    if how == "held":
        server.call("handle_dialog", {"accept": False})
    after = server.call("evaluate_js", {"expression": "document.body.innerText"})
    server.call("close_tab", {})
    ok = went and unleft.is_error and why in unleft.text and body_of(after) == {"type": "string", "value": "there"}
    return ok, "%s; then %s" % (unleft.short(300), after.short(300))


def loads_again_where_a_click_led(server, site):
    """A page of REMOTE a click led to, which a `reload` loads again, and which
    opens a dialog then: the call took the tab there, so it goes back."""
    server.call("open_tab", {"url": site.url(page_at(html="<a href='%s/there'>go</a>" % REMOTE))})
    routed(server, "there<script>if (localStorage.again) alert('hello'); localStorage.again = 1</script>")
    server.call("click_element", {"selector": "a"})
    went, reply = goes_there(server), server.call("reload", {})
    href = body_of(server.call("evaluate_js", {"expression": "location.href"})).get("value")
    server.call("close_tab", {})
    ok = went and reply.is_error and "--local" in reply.text and href == "about:blank"
    return ok, "at %s: %s" % (href, reply.short(300))


def then_left(server, site, cell):
    """Runs `cell` of THEN in a new tab of a server with --local: the next call
    must leave the tab on about:blank and say why, unless the call that loaded
    the page did. It finds it there, or fails when the tab went on as it ran
    (Firefox gives no URL for a moment, as the tab changes its process)."""
    how, by, there = THEN[cell]
    page = page_at(html=onward_html(how, REMOTE + "/there"))
    server.call("open_tab", {"url": site.url("/basic.html")})
    if by == "open_tab":
        server.call("evaluate_js", {"expression": "localStorage.onward = ''"})
        reply = server.call("open_tab", {"url": site.url(page)})
        routed(server, there)
        server.call("evaluate_js", {"expression": "localStorage.onward = 'yes'"})
    else:
        routed(server, there)
        # The page's own `debugger;` pauses where the debugger is on.
        server.call("set_breakpoint", {"url": site.url("/none.js"), "line_number": 0})
        reply = told_to_go_on(server, site, page, by)
    said = "--local" in reply.text
    left = said or goes_there(server)
    where = {"expression": "location.href"}
    after, last = server.call("evaluate_js", where), server.call("evaluate_js", where)
    logs = server.call("get_network_logs", {"url_filter": REMOTE})
    server.call("close_tab", {})
    if by == "open_tab":
        server.call("close_tab", {})
    if after.is_error:
        told = "--local" in after.text and "evaluate_js ran meanwhile" in after.text
    else:
        told = body_of(after).get("value") == "about:blank" and "--local" in str(body_of(after).get("notes"))
    ok = (left and reply.is_error == said and told != said and REMOTE not in after.text
          and body_of(last) == {"type": "string", "value": "about:blank"} and REMOTE + "/there" in logs.text)
    return ok, "%s; then %s; then %s; %s" % (reply.short(160), after.short(300), last.short(80), logs.short(120))


def click_leads_there(server, site):
    """A click on a link leads to a page that is not local, and the tab stays."""
    server.call("open_tab", {"url": site.url(page_at(html="<a href='%s/there'>go</a>" % REMOTE))})
    routed(server)
    server.call("click_element", {"selector": "a"})
    went = goes_there(server)
    after = server.call("evaluate_js", {"expression": "document.body.innerText"})
    server.call("close_tab", {})
    return went and body_of(after).get("value") == "there" and "--local" not in after.text, after.short(300)


def stays_local(server, site, cell):
    """Runs `cell` of LOCAL in a new tab of a server with --local."""
    how, by = LOCAL[cell]
    server.call("open_tab", {"url": site.url("/basic.html")})
    routed(server)
    reply = told_to_go_on(server, site, page_at(html=onward_html(how, REMOTE + "/there")), by)
    href = body_of(server.call("evaluate_js", {"expression": "location.href"})).get("value")
    server.call("close_tab", {})
    ok = reply.is_error and "--local" in reply.text and REMOTE in reply.text and href == "about:blank"
    return ok, "at %s: %s" % (href, reply.short(160))


# ---- opened: what open_tab says of a page, against navigate ----

OPENED = {
    "page": page_at(html="there"),
    "error": "/status/404",
    "no-content": "/status/204",
    "download": "/download",
    "login": "/auth",
    "hangup": "/hangup",
    "goes-on": page_at(html="<script>location = '/second.html'</script>"),
    "dialog": page_at(html="<script>alert('hello')</script>"),
    "dialog-on-load": page_at(html="<script>addEventListener('load', () => alert('hello'))</script>"),
    "never-loads": page_at(html="<img src='/slow?ms=60000'>"),
}


def opens_as_navigate(server, site, way):
    """Opens a page of OPENED, behind the tab in front when `way` says so."""
    page, _, behind = way.partition("/")
    url = site.url(OPENED[page])
    # The tool's own name, and how each error ends.
    text = lambda reply: re.sub(r"\brunning (navigate|open_tab),", "running it,", reply.text).rstrip(".\n")
    server.call("open_tab", {"url": "about:blank"})
    said = server.call("navigate", {"url": url}, timeout=60)
    server.call("handle_dialog", {"accept": True})
    reply = server.call("open_tab", {"url": url, "background": bool(behind)}, timeout=60)
    tab = re.search(r"\btab-\d+\b", reply.text)
    tab = {"tab_id": tab.group(0)} if tab else {}
    server.call("handle_dialog", dict(tab, accept=True))
    server.call("close_tab", tab)
    server.call("close_tab", {})
    detail = "%d ms: %s; navigate, %d ms: %s" % (reply.ms, reply.short(220), said.ms, said.short(220))
    if page == "never-loads" and min(reply.ms, said.ms) < LOAD_WAIT:
        return False, "Firefox cut its image (NS_ERROR_ABORT): " + detail
    if reply.is_error != said.is_error or reply.ms > said.ms + ONWARD_LIMIT:
        return False, detail
    if said.is_error:
        ends = ". The tab stays open as %s (close it with close_tab)" % tab.get("tab_id")
        return text(reply) == text(said) + ends, detail
    got, wanted = body_of(reply), body_of(said)
    return all(got.get(key) == wanted.get(key) for key in ("url", "notes")), detail


# ---- silent: a server that never answers ----

SILENT = "/slow?ms=120000"
STOPS = page_at(html="<script>window.stop(); location = '%s'</script>" % SILENT)
# One that calls replaceState on a timer, and one that does so as it is left.
RENAMED_OFTEN = page_at(html="<script>setInterval(() => history.replaceState({}, ''), 50)</script>")
RENAMED_LAST = page_at(html="<script>onbeforeunload = () => { history.replaceState({}, '', '#left') }</script>")
LEFT_BY_FRAGMENT = page_at(html="<script>onhashchange = () => { location = '%s' }</script>" % SILENT)
# Each cell: the steps, the page the reply is of, and on which browsers the
# last step waits for the server.
BOTH = ("chrome", "firefox")
SILENCES = {
    "navigate": ([to("/second.html"), to(SILENT)], "/second.html", BOTH),
    "reload": ([TURN_BACK, to(turning(SILENT)), TURN, RELOAD], turning(SILENT), BOTH),
    "back": ([TURN_BACK, to(turning(SILENT)), to("/second.html"), TURN, BACK], "/second.html", BOTH),
    "renamed-navigate": ([to(RENAMED_OFTEN), to(SILENT)], RENAMED_OFTEN, BOTH),
    "renamed-back": ([TURN_BACK, to(turning(SILENT)), to(RENAMED_LAST), TURN, BACK], RENAMED_LAST + "#left", BOTH),
    "stop": ([to(STOPS)], STOPS, ("firefox",)),
    "fragment": ([to(LEFT_BY_FRAGMENT), to(LEFT_BY_FRAGMENT + "#there")], LEFT_BY_FRAGMENT + "#there", ()),
}
# What navigate waits for a page to load, and the most the reply may take
# more, in ms.
LOAD_WAIT, LOAD_SLACK = 30000, 2000


def unless_given_up(cell):
    """The outcome of `cell`, run again when Firefox gave up on a server that
    says nothing (`NS_ERROR_ABORT`): it cuts a connection without traffic 5 s
    after the machine's network changes, as another program's containers do."""
    for _ in range(3):
        ok, detail = cell()
        if ok or "NS_ERROR_ABORT" not in detail:
            break
    return ok, detail


def waits_for_it(command, way, browser):
    """Runs `way` of SILENCES in a browser and a site of its own."""
    steps, page, waiting = SILENCES[way]
    site, server = Site(), Server(command, timeout=120)
    try:
        server.call("open_tab", {"url": "about:blank"})
        for step in steps:
            (tool, arg), = step.items()
            if tool == "turn":
                urllib.request.urlopen(site.url("/turn/" + arg), timeout=10).read()
                continue
            args = {"url": site.url(arg)} if isinstance(arg, str) else arg
            reply = server.call(tool, args, timeout=60)
    finally:
        server.close()
        site.stop()
    detail = "%d ms: %s" % (reply.ms, reply.short(300))
    if reply.is_error or body_of(reply)["url"] != site.url(page):
        return False, detail
    noted = "had not fired `load`" in reply.text
    if browser in waiting:
        return noted and LOAD_WAIT <= reply.ms <= LOAD_WAIT + LOAD_SLACK, detail
    return not noted and reply.ms <= ONWARD_LIMIT, detail


def at_once(cells):
    """`cells` (each a call and its name) run together, for those that take
    long: each gives its outcome when it is asked for."""
    outcomes = {}

    def outcome(way, cell):
        try:
            outcomes[way] = cell()
        except Exception as error:
            outcomes[way] = (False, str(error)[:220])

    threads = {way: threading.Thread(target=outcome, args=(way, cell)) for way, cell in cells.items()}
    for thread in threads.values():
        thread.start()

    def join(way):
        threads[way].join()
        return outcomes[way]

    return {way: lambda way=way: join(way) for way in cells}


# ---- unasked: what a browser asks a person, in a window no tool answers ----

FORM = "<form method=%s action='%s'><input name=q value=1><button>Send</button></form>"
SENT = "<script>document.forms[0].submit()</script>"
PRINTS = "print(); document.title = 'printed'"
# Each cell: the page, the call then made on it, if any, and what the tab must
# show at once, as an expression and its value.
UNASKED = {
    "form-click": (FORM % ("get", REMOTE + "/there"), ("click_element", {"selector": "button"}), "location.href", REMOTE + "/there?q=1"),
    "form-load": (FORM % ("get", REMOTE + "/there") + SENT, None, "location.href", REMOTE + "/there?q=1"),
    "post-click": (FORM % ("post", REMOTE + "/there"), ("click_element", {"selector": "button"}), "location.href", REMOTE + "/there"),
    # Another document, which the same fields gave.
    "post-reload": (FORM % ("post", "/post") + SENT, ("reload", {}), "[window.before, fields.innerText].join()", ",q=1"),
    "print-click": ("<button onclick=\"%s\">Print</button>" % PRINTS, ("click_element", {"selector": "button"}), "document.title", "printed"),
    "print-load": ("<script>%s</script>" % PRINTS, None, "document.title", "printed"),
}


def asks_nobody(server, site, way):
    """Runs `way` of UNASKED in a new tab."""
    html, then, shows, wanted = UNASKED[way]
    server.call("open_tab", {"url": "about:blank"})
    routed(server)
    replies = [server.call("navigate", {"url": site.url(page_at(html=html))}, timeout=60)]
    if then:
        server.call("evaluate_js", {"expression": "window.before = 1"})
        replies.append(server.call(*then, timeout=60))
    for _ in range(20):  # a click is answered as the page starts to leave
        got = body_of(server.call("evaluate_js", {"expression": shows})).get("value")
        if got == wanted:
            break
        time.sleep(0.1)
    server.call("close_tab", {})
    ok = got == wanted and all(not reply.is_error and reply.ms <= ONWARD_LIMIT for reply in replies)
    return ok, "%s, then %r: %s" % ([reply.ms for reply in replies], got, replies[-1].short(120))


# ---- hurry: a call right after the reply about a page that goes on ----

# What the call goes onto fails to load. The rounds of each cell: which of the
# page's events the browser tells first changes from one to the next.
HURRY = ("back", "reload")
HURRY_ROUNDS = 12


def hurries(server, site, by):
    """The rounds of the cell `by` of HURRY that did not fail at once."""
    wrong = []
    for turn in range(HURRY_ROUNDS):
        # From another site: Firefox changes the tab's process.
        server.call("open_tab", {"url": site.url("/basic.html")})
        server.call("evaluate_js", {"expression": "localStorage.onward = 'yes'"})
        server.call("navigate", {"url": site.other_origin("/hangup") if by == "back" else site.other_origin("/basic.html")})
        html = ONWARD_PAGE + AT_LOAD["load"] if by == "back" else "<script>history.pushState({}, '', '/hangup')</script>first"
        server.call("navigate", {"url": site.url("/page?" + urllib.parse.urlencode({"html": html.replace("OTHER", "/status/404")}))})
        reply = server.call(*(("navigate", {"history": "back"}) if by == "back" else ("reload", {})), timeout=60)
        if not reply.is_error or reply.ms > ONWARD_LIMIT:
            wrong.append("round %d, %d ms: %s" % (turn, reply.ms, reply.short(90)))
        server.call("close_tab", {})
    return not wrong, "%d of %d: %s" % (len(wrong), HURRY_ROUNDS, "; ".join(wrong[:2]))


GOES_ON = page_at(html="<script>location.replace('/status/404')</script>")
# Firefox tells no request of a file.
FILE = "file://" + SITE
# What is navigated to, and the page and the HTTP status the reply is of; None
# for a URL that gives no page.
ONTO = {
    "onward": (GOES_ON, ("/status/404", 404)),
    "redirect": ("/redirect?" + urllib.parse.urlencode({"to": GOES_ON}), ("/status/404", 404)),
    "file": (FILE + "/onward.html?now=second.html", (FILE + "/second.html", None)),
    "no-content": ("/status/204", None),
}
ONTO_ROUNDS = 40


def hurries_onto(server, site, what):
    """The rounds of `navigate` onto a URL of ONTO, right after a page that
    goes on from its `load` handler, with a wrong reply."""
    def at(path):
        return path if path.startswith("file:") else site.url(path)
    onto, ends_on = ONTO[what]
    # With its connection closed, as Firefox gives the call up in some 30 of
    # the rounds then, and in one at most with it kept.
    first = page_at(html="<body onload=\"location.replace('/second.html')\">first", close=1)
    first = FILE + "/onward.html?load=basic.html" if what == "file" else first
    wrong = []
    server.call("open_tab", {"url": "about:blank"})
    for turn in range(ONTO_ROUNDS):
        server.call("navigate", {"url": at(first)})
        reply = server.call("navigate", {"url": at(onto)}, timeout=60)
        if ends_on is None:
            ok = reply.is_error and "Navigation failed:" in reply.text
        else:
            ok = not reply.is_error and (body_of(reply)["url"], body_of(reply).get("status")) == (at(ends_on[0]), ends_on[1])
        if not ok or reply.ms > ONWARD_LIMIT:
            wrong.append("round %d, %d ms: %s" % (turn, reply.ms, reply.short(90)))
    server.call("close_tab", {})
    return not wrong, "%d of %d: %s" % (len(wrong), ONTO_ROUNDS, "; ".join(wrong[:2]))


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
    add_part(parser)
    parser.add_argument("--visible", action="store_true")
    args = parser.parse_args()

    command = [args.bin, "--browser", args.browser, "--tool-groups", "perf"] + ([] if args.visible else ["--headless"])
    site = Site()
    server = Server(command, timeout=120)
    server.browser = args.browser
    failures = count = listed = 0

    def mine(cells):
        """Those of `cells` that `--part` and `--only` leave to this run."""
        nonlocal listed
        kept = {}
        for way, cell in cells.items():
            if in_part(listed, args.part) and (not args.only or args.only in (way, way.split("/")[0])):
                kept[way] = cell
            listed += 1
        return kept

    def run_cells(cells):
        nonlocal failures, count
        for way, cell in cells.items():
            count += 1
            try:
                ok, detail = cell()
            except Exception as error:  # a cell that cannot run is a failure
                ok, detail = False, str(error)[:220]
            failures += not ok
            print("%s %-22s %s" % ("PASS" if ok else "FAIL", way, "" if ok else detail), flush=True)

    cells = {way: lambda cell=cell: checked(*run(server, site, cell[0]), cell[1], args.browser) for way, cell in WAYS.items()}
    cells.update({"onward/" + cell: lambda cell=cell: goes_on(server, site, cell)
                  for cell in ONWARD if args.browser == "chrome" or cell not in UNTOLD})
    cells.update({"hurry/" + by: lambda by=by: hurries(server, site, by) for by in HURRY})
    cells.update({"hurry/" + what: lambda what=what: hurries_onto(server, site, what) for what in ONTO})
    cells.update({"opened/" + way: lambda way=way: unless_given_up(lambda: opens_as_navigate(server, site, way))
                  for page in OPENED for way in (page, page + "/behind") if way != "never-loads/behind"})
    cells.update({"frames/" + cell: lambda cell=cell: moves_a_frame(server, site, cell) for cell in MOVED})
    cells.update({"frames/" + how: lambda how=how: moves_within_a_frame(server, site, how) for how in WITHIN})
    cells.update({"frames/page-" + how: lambda how=how: moves_the_page(server, site, how) for how in OF_THE_PAGE})
    cells.update({"left/" + cell: lambda cell=cell: leaves(server, site, cell) for cell in LEFT})
    try:
        run_cells(mine(cells))
    finally:
        server.close()
    server = Server(command + ["--local", "--tool-groups", "network,raw"], timeout=120)
    server.browser = args.browser
    try:
        cells = {"local/" + cell: lambda cell=cell: stays_local(server, site, cell) for cell in LOCAL}
        cells.update({"local/" + cell: lambda cell=cell: then_left(server, site, cell) for cell in THEN})
        cells["local/click"] = lambda: click_leads_there(server, site)
        cells.update({"local/click-" + how: lambda how=how: stays_where_a_click_led(server, site, how) for how in UNLEFT})
        cells["local/click-again"] = lambda: loads_again_where_a_click_led(server, site)
        cells["local/failed-input"] = lambda: failed_input_leads_nowhere(server, site)
        cells["local/at-once"] = lambda: read_at_once(server, site)
        cells.update({"local/start-" + how: lambda how=how: start_tab_left(server, site, how) for how in ("script", "raw", "instance")})
        run_cells(mine(cells))
    finally:
        server.close()
    server = Server(command + ["--tool-groups", "network"], timeout=120)
    try:
        run_cells(mine({"unasked/" + way: lambda way=way: asks_nobody(server, site, way) for way in UNASKED
                        if not (args.visible and way.startswith("print"))}))
    finally:
        server.close()
    run_cells(at_once(mine({"silent/" + way: lambda way=way: unless_given_up(lambda: waits_for_it(command, way, args.browser))
                            for way in SILENCES})))
    proxy = ThreadingHTTPServer(("127.0.0.1", 0), Proxy)
    proxy.handle_error = lambda *_: None  # a browser that hangs up
    threading.Thread(target=proxy.serve_forever, daemon=True).start()
    port = proxy.server_address[1]
    alone = {"proxy/" + way: lambda way=way: behind_proxy(command, port, way) for way in PROXY}
    if not args.visible:
        alone.update({"prompt/" + way: lambda way=way: without_a_person(args, site, port, way) for way in PROMPT})
    run_cells(mine(alone))
    site.stop()
    print("Navigation matrix (%s): %d cells, %d failure(s)" % (args.browser, count, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
