"""What cookies get, set and delete do to each kind of cookie, on one browser.

`cookies` reads and changes the cookies sent to the page. Each browser
keeps more than a name, a domain and a path: #316 found a Partitioned
(CHIPS) cookie that Chrome kept after a reported delete, as its delete
needs the cookie's partition, and #317 a cookie set on Firefox that went
to the page's partition of its own origin, next to the page's cookie of
the same name. Here the page gets one cookie of each kind (from its
script, from a header, with a path, Secure, HttpOnly, Partitioned...),
and the page's own requests must show what each action did: `get` lists
the cookie the page sends, `set` leaves only the new value sent, `delete`
leaves none. A `domain` selects the cookies of that domain: the page's
host lists the cookie, and a trailing part of its IP address (`0.0.1`,
#353) neither lists nor deletes it. `expired`: a `set` whose `expires` has
passed leaves none, and says so (#390). `expires/...`: one with a fraction of
a second is kept until it, and until the next whole second at most, which is
all Firefox takes: later in the second under way, none was kept (#465).
`reach/...`: a `set` with a
`domain` is sent to that host and its subdomains (#391), and to the host
alone when it can have none. `elsewhere-...`: from a tab at another site, a
`domain` or a `url` lists and deletes the cookie all the same (Firefox
listed none, and deleted none).

Usage (from the repository root):
    python3 -I tests/differential/cookie_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only cell]
Exits 1 when a cell fails.
"""

import argparse
import json
import os
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlsplit

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "tests", "compare"))

from mcp_client import Server  # noqa: E402

# Each kind: the page's path, the Set-Cookie attributes its response gives
# NAME=old (None: the page's script sets it), and the arguments `set`
# takes to name the same cookie.
KINDS = {
    "script": ("/", None, {}),
    "header": ("/", "Path=/", {}),
    "domain-attribute": ("/", "Path=/; Domain=127.0.0.1", {}),
    "path": ("/app/", "Path=/app", {"path": "/app"}),
    "persistent": ("/", "Path=/; Max-Age=3600", {}),
    "secure": ("/", "Path=/; Secure", {"secure": True}),
    "http-only": ("/", "Path=/; HttpOnly", {"http_only": True}),
    "same-site-none": ("/", "Path=/; Secure; SameSite=None", {"secure": True, "same_site": "None"}),
    "partitioned": ("/", "Path=/; Secure; SameSite=None; Partitioned", None),
}

# `set` makes a cookie without a partition: a Partitioned cookie is
# another cookie than the one it sets (both browsers keep the two).
# `domain` gets by the page's host; `ip-suffix` gets and deletes by a
# trailing part of its address, which is no parent domain of an address.
# `expired` is a `set` too. `elsewhere-...` lists, then deletes, by a
# `domain` or a `url` from a tab at another site.
ACTIONS = ["get", "set", "delete", "domain", "ip-suffix", "expired", "elsewhere-domain", "elsewhere-url"]
# Each `domain` a cookie is set with, and the hosts it must be sent to and
# must not.
REACH = {
    "app.localhost": (["app.localhost", "api.app.localhost"], ["localhost", "other.localhost"]),
    ".app.localhost": (["app.localhost", "api.app.localhost"], ["localhost"]),
    "localhost": (["localhost"], ["app.localhost"]),
    "127.0.0.1": (["127.0.0.1"], ["localhost"]),
}
CELLS = ["%s/%s" % (kind, action) for kind in KINDS for action in ACTIONS
         if not (action in ("set", "expired") and KINDS[kind][2] is None)]
CELLS += ["reach/" + domain for domain in REACH]
# When each `expires` is, from the start of the second under way.
EXPIRES = {"this-second": 0.9, "next-second": 1.6, "passed": 0.01}
CELLS += ["expires/" + when for when in EXPIRES]
CELLS += ["set-elsewhere/domain", "set-elsewhere/url"]
# Chrome lists for a `url` the cookies this page would send there: not one
# partitioned under that site, which a `domain` lists.
SKIPPED = {"chrome": ["partitioned/elsewhere-url"]}


def serve():
    """The page (setting the cookie of the query's cell number, c<n>) and
    /echo, which answers the Cookie header it got, under / and /app/. The
    name is built here, never read from the query: a query's line break
    would have split the Set-Cookie header (CodeQL #10, #11)."""
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            url = urlsplit(self.path)
            query = {k: v[0] for k, v in parse_qs(url.query).items()}
            number = query.get("n", "")
            name = "c%d" % int(number) if number.isdecimal() else "c"
            if url.path.endswith("/echo"):
                body, kind = (self.headers.get("Cookie") or "").encode(), "text/plain"
            else:
                attributes = KINDS.get(query.get("kind", ""), (None, None))[1]
                script = "" if attributes else "<script>document.cookie = %s</script>" % json.dumps(name + "=old; path=/")
                body, kind = ("<!doctype html><link rel=icon href=data:,><p>cookies</p>" + script).encode(), "text/html"
            self.send_response(200)
            self.send_header("Content-Type", kind)
            self.send_header("Cache-Control", "no-store")
            if not url.path.endswith("/echo") and query.get("kind") in KINDS and KINDS[query["kind"]][1]:
                self.send_header("Set-Cookie", "%s=old; %s" % (name, KINDS[query["kind"]][1]))
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    return httpd


def sent(server, name):
    """The values of `name` the page's next request carries, in order."""
    reply = server.call("evaluate_js", {"expression": "await (await fetch('echo', {cache: 'no-store'})).text()"})
    header = json.loads(reply.text)["value"]
    pairs = [p.strip().split("=", 1) for p in header.split(";") if p.strip()]
    return [p[1] for p in pairs if p[0] == name and len(p) == 2]


def listed(server, name, domain=None):
    """How many cookies named `name` get lists for the page (or `domain`)."""
    reply = server.call("cookies", dict({"action": "get", "name": name}, **({"domain": domain} if domain else {})))
    return int(reply.text.split(" ", 1)[0]) if not reply.is_error else reply.short(120)


def reach(server, base, domain, number):
    """A cookie set with `domain` must be sent to its hosts alone."""
    port, name = base.rsplit(":", 1)[1], "c%d" % number
    hosts, others = REACH[domain]
    server.call("navigate", {"url": "http://%s:%s/" % (hosts[0], port)})
    reply = server.call("cookies", {"action": "set", "name": name, "value": "new", "domain": domain})
    got = {}
    for host in hosts + others:
        server.call("navigate", {"url": "http://%s:%s/" % (host, port)})
        got[host] = sent(server, name)
    wanted = {host: ["new"] if host in hosts else [] for host in hosts + others}
    return got == wanted, "set: %s; sent: %s" % (reply.short(80), got)


def expiring(server, base, when, number):
    """A cookie is sent until its `expires`, and not after the next whole second.
    Asked again when this machine was too slow to ask before it."""
    server.call("navigate", {"url": "%s/page.html?kind=header&n=%d" % (base, number)})
    for attempt in range(5):
        name = "c%d-%d" % (number, attempt)
        while not 0.05 < time.time() % 1 < 0.15:
            time.sleep(0.01)
        second = time.time() // 1
        expires = second + EXPIRES[when]
        reply = server.call("cookies", {"action": "set", "name": name, "value": "new", "expires": expires})
        time.sleep(max(0, expires - 0.3 - time.time()))
        until = sent(server, name)
        if when == "passed" or time.time() < expires:
            break
    time.sleep(max(0, second + int(EXPIRES[when]) + 1.05 - time.time()))
    after = sent(server, name)
    if when == "passed":
        ok = reply.text.startswith("No cookie '%s' is kept" % name) and until == after == []
    else:
        ok = reply.text.startswith("Set cookie") and until == ["new"] and after == []
    return ok, "set: %s; the page sends %s, then %s" % (reply.short(80), until, after)


def elsewhere(server, base, kind, by, number):
    """From a page at localhost, the cookie of 127.0.0.1 is listed (once),
    then deleted, by its `domain` or its `url`. Without a `kind`, it is one
    that page sets by the same argument."""
    port, name = base.rsplit(":", 1)[1], "c%d" % number
    path = KINDS[kind][0] if kind else "/"
    chosen = {"name": name, by: "127.0.0.1" if by == "domain" else base + path}
    server.call("navigate", {"url": "http://localhost:%s/echo" % port})
    if not kind:
        server.call("cookies", {"action": "set", "value": "old", **chosen})
    count = server.call("cookies", {"action": "get", **chosen}).text.split(" ", 1)[0]
    # /echo sets nothing.
    server.call("navigate", {"url": base + path + "echo"})
    before = sent(server, name)
    server.call("navigate", {"url": "http://localhost:%s/echo" % port})
    deleted = server.call("cookies", {"action": "delete", **chosen})
    server.call("navigate", {"url": base + path + "echo"})
    after = sent(server, name)
    ok = (count, before, after) == ("1", ["old"], []) and deleted.text.startswith("Deleted 1 cookie(s)")
    return ok, "get lists %s; its site sends %s; delete: %s; then %s" % (count, before, deleted.short(80), after)


def run_cell(server, base, cell, number):
    kind, action = cell.split("/")
    if kind == "set-elsewhere":
        return elsewhere(server, base, None, action, number)
    if kind == "reach":
        return reach(server, base, action, number)
    if kind == "expires":
        return expiring(server, base, action, number)
    path, _, same = KINDS[kind]
    name = "c%d" % number
    server.call("navigate", {"url": "%s%spage.html?kind=%s&n=%d" % (base, path, kind, number)})
    before = sent(server, name)
    if before != ["old"]:
        return False, "the page sends %s before the call" % before
    if action.startswith("elsewhere-"):
        return elsewhere(server, base, kind, action.split("-")[1], number)
    if action == "get":
        count = listed(server, name)
        return count == 1, "get lists %s" % count
    if action == "domain":
        count = listed(server, name, "127.0.0.1")
        return count == 1, "get by domain 127.0.0.1 lists %s" % count
    if action == "ip-suffix":
        count = listed(server, name, "0.0.1")
        reply = server.call("cookies", {"action": "delete", "name": name, "domain": "0.0.1"})
        after = sent(server, name)
        ok = count == 0 and reply.text.startswith("No cookie matched") and after == ["old"]
        return ok, "get by domain 0.0.1 lists %s; delete: %s; the page sends %s" % (count, reply.short(80), after)
    if action == "set":
        reply = server.call("cookies", dict({"action": "set", "name": name, "value": "new"}, **same))
        after, count = sent(server, name), listed(server, name)
        ok = not reply.is_error and after == ["new"] and count == 1
        return ok, "set: %s; the page sends %s; get lists %s" % (reply.short(80), after, count)
    if action == "expired":
        reply = server.call("cookies", dict({"action": "set", "name": name, "value": "new", "expires": 1}, **same))
        after, count = sent(server, name), listed(server, name)
        ok = reply.text.startswith("No cookie '%s' is kept" % name) and after == [] and count == 0
        return ok, "set: %s; the page sends %s; get lists %s" % (reply.short(80), after, count)
    reply = server.call("cookies", {"action": "delete", "name": name})
    after, count = sent(server, name), listed(server, name)
    ok = reply.text.startswith("Deleted 1 cookie(s)") and after == [] and count == 0
    return ok, "delete: %s; the page sends %s; get lists %s" % (reply.short(80), after, count)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", help="a cell, e.g. partitioned/delete")
    parser.add_argument("--visible", action="store_true")
    args = parser.parse_args()

    command = [args.bin, "--browser", args.browser, "--tool-groups", "storage"] + ([] if args.visible else ["--headless"])
    httpd = serve()
    base = "http://127.0.0.1:%d" % httpd.server_port
    server = Server(command, timeout=120)
    failures = count = 0
    try:
        for number, cell in enumerate(CELLS):
            if args.only and args.only != cell or cell in SKIPPED.get(args.browser, []):
                continue
            count += 1
            try:
                ok, detail = run_cell(server, base, cell, number)
            except Exception as error:  # a cell that cannot run is a failure
                ok, detail = False, str(error)[:220]
            failures += not ok
            print("%s %-34s %s" % ("PASS" if ok else "FAIL", cell, "" if ok else detail), flush=True)
    finally:
        server.close()
        httpd.shutdown()
    print("Cookie matrix (%s): %d cells, %d failure(s)" % (args.browser, count, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
