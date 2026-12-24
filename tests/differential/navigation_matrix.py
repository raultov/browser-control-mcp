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
forward) must fail naming it, as `navigate` does, while a 401 whose
challenges ask for no login (#303: Bearer) is a page with its status.
Whatever the way, `list_tabs` gives the URL the page is at (#375: Firefox
announces no event for a move back from a `#fragment` to the page without
one, and the list kept the URL the tab had left).

Usage (from the repository root):
    python3 -I tests/differential/navigation_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only way]
Exits 1 when a cell fails.
"""

import argparse
import json
import os
import socket
import sys
import urllib.request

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
        if tool == "navigate" and isinstance(arg, str):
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


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", help="a way")
    parser.add_argument("--visible", action="store_true")
    args = parser.parse_args()

    command = [args.bin, "--browser", args.browser] + ([] if args.visible else ["--headless"])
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
        site.stop()
    print("Navigation matrix (%s): %d cells, %d failure(s)" % (args.browser, count, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
