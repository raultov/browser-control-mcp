"""The bodies of a request get_network_logs gives by its id, while the tab
keeps it listed, on one browser.

The tab's log keeps its last 3 navigations, and `request_id` gives one
request's headers and bodies. Each browser keeps the bodies its own way
(Chrome reports a request's body with the request and drops the response
bodies when the tab navigates; Firefox keeps both, read with
`network.getData`), and #301 found Firefox's request body gone once the
page navigated, the server having asked for the current navigation's
only. Here a request made on the first page must give its request body
on the page, after a navigation on the same site, after one to another
site and after two: and its response body too, except on Chrome after a
navigation, where `response_body_omitted` says why.

Usage (from the repository root):
    python3 -I tests/differential/body_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only cell]
Exits 1 when a cell fails.
"""

import argparse
import json
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "tests", "compare"))

from mcp_client import Server  # noqa: E402
from siteserver import Site  # noqa: E402

# The requests: the page's code (`%s` the URL), the request body it sends,
# and the response body the site gives it.
REQUESTS = {
    "post-text": ("fetch(%s, {method: 'POST', body: 'payload-xyz'})", "payload-xyz"),
    "post-json": ("fetch(%s, {method: 'POST', headers: {'Content-Type': 'application/json'}, "
                  "body: JSON.stringify({a: 1})})", '{"a":1}'),
}

# Where the tab goes after the request: the paths of its navigations
# (`other:` on the site's other origin).
MOVES = {
    "same-page": [],
    "same-site": ["/second.html"],
    "other-site": ["other:/second.html"],
    "two-navigations": ["/second.html", "/basic.html"],
}

# The response body of the site's /api/echo for a POST.
ECHOED = '"method": "POST"'


def run_cell(server, site, make, sent, moves):
    """Makes the request on a fresh page, moves the tab, then reads the
    request by its id: whether it gave its bodies, and why not."""
    server.call("navigate", {"url": site.url("/basic.html")})
    url = site.url("/api/echo?cell=%d" % id(moves))
    code = "await (await %s).text()" % (make % json.dumps(url))
    page = server.call("evaluate_js", {"expression": code}, timeout=30)
    if page.is_error:
        return False, "evaluate_js: " + page.short(160)
    listing = server.call("get_network_logs", {"url_filter": "/api/echo"}).text
    ids = [line.split()[0] for line in listing.splitlines() if "/api/echo" in line and "POST" in line]
    if not ids:
        return False, "not listed: " + listing[:160]
    for path in moves:
        target = site.other_origin(path[6:]) if path.startswith("other:") else site.url(path)
        moved = server.call("navigate", {"url": target}, timeout=60)
        if moved.is_error:
            return False, "navigate: " + moved.short(160)
    reply = server.call("get_network_logs", {"request_id": ids[-1], "include_sensitive_headers": True})
    if reply.is_error:
        return False, reply.short(160)
    one = json.loads(reply.text)
    request_ok = one.get("request_post_data") == sent
    body = one.get("response_body") or ""
    if ECHOED in body:
        response_ok, response = True, "response body"
    else:
        omitted = one.get("response_body_omitted") or ""
        response_ok = bool(moves) and server.browser == "chrome" and "earlier navigations" in omitted
        response = "omitted: %s" % omitted if omitted else "no response body"
    detail = "request body %r, %s" % (one.get("request_post_data"), response)
    return request_ok and response_ok, detail[:220]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", help="a cell")
    parser.add_argument("--visible", action="store_true")
    args = parser.parse_args()

    command = [args.bin, "--browser", args.browser] + ([] if args.visible else ["--headless"])
    site = Site()
    server = Server(command, timeout=120)
    server.browser = args.browser
    failures = count = 0
    try:
        for request, (make, sent) in REQUESTS.items():
            for move, paths in MOVES.items():
                cell = "%s-%s" % (request, move)
                if args.only and args.only != cell:
                    continue
                count += 1
                try:
                    ok, detail = run_cell(server, site, make, sent, paths)
                except Exception as error:  # a cell that cannot run is a failure
                    ok, detail = False, str(error)[:220]
                failures += not ok
                print("%s %-28s %s" % ("PASS" if ok else "FAIL", cell, "" if ok else detail), flush=True)
    finally:
        server.close()
        site.stop()
    print("Body matrix (%s): %d cells, %d failure(s)" % (args.browser, count, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
