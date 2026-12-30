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

`charset-...` (#435): a response body in each charset, given by its header, its
byte order mark or the document itself, must be given as its text, and one that
nothing gives as UTF-8 when it is; one of a type that is not text as the base64
of its bytes; sent as it is, and compressed. Firefox answers what is not UTF-8
with a character for each byte, and the base64 of the text of what is; Chrome
reads as windows-1252 a `text/plain` whose charset nothing gives.

Usage (from the repository root):
    python3 -I tests/differential/body_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only cell]
Exits 1 when a cell fails.
"""

import argparse
import base64
import json
import os
import sys
import urllib.parse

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


def bodies():
    """The bodies of the `charset-` cells: the type each is sent with, its
    bytes, and what is to be given: its text, or for bytes their base64."""
    japanese, cyrillic, mixed = "日本語", "Привет", "é 日本 €"
    found = {}
    for charset, text in {"shift_jis": japanese, "euc-jp": japanese, "iso-2022-jp": japanese, "gb18030": "中文",
                          "big5": "中文", "euc-kr": "한국어", "windows-1251": cyrillic, "koi8-r": cyrillic,
                          "windows-1252": "“€” é", "iso-8859-1": "é ñ", "iso-8859-2": "Łódź", "iso-8859-15": "€ é",
                          "utf-16le": japanese, "utf-8": mixed}.items():
        found[charset] = ("text/plain; charset=" + charset, text.encode(charset), text)
    for charset, text in {"shift_jis": japanese, "windows-1251": cyrillic}.items():
        page = "<!doctype html><meta charset=%s><p>%s" % (charset, text)
        found["meta-" + charset] = ("text/html", page.encode(charset), page)
    feed = '<?xml version="1.0" encoding="windows-1251"?><a>%s</a>' % cyrillic
    found["xml-declaration"] = ("text/xml", feed.encode("windows-1251"), feed)
    found["mark-utf-16"] = ("text/plain", b"\xff\xfe" + japanese.encode("utf-16le"), japanese)
    for kind in ("text/plain", "text/csv", "text/css", "text/html", "text/javascript", "application/json"):
        found["none-" + kind.replace("/", "-")] = (kind, mixed.encode(), mixed)
    found["none-latin-1"] = ("text/plain", "é ñ".encode("latin-1"), "é ñ")
    # UTF-8 read as windows-1252 and written as UTF-8 again: a bug to be seen.
    found["none-twice"] = ("text/plain", "Ã©".encode(), "Ã©")
    for name, body in {"ascii": b"plain", "latin": "a: é".encode(), "utf-8": mixed.encode(),
                       "bytes": bytes([0, 1, 255, 254])}.items():
        found["other-type-" + name] = ("application/x-ndjson", body, body)
    found["untyped"] = ("", mixed.encode(), mixed.encode())
    return found


def run_charset(server, site, sent, zipped):
    """Whether the reply gives the body `sent` as it is."""
    kind, body, wanted = sent
    query = {"type": kind, "hex": body.hex(), **({"gzip": 1} if zipped else {})}
    path = "/raw?" + urllib.parse.urlencode(query)
    server.call("navigate", {"url": site.url("/basic.html")})
    server.call("evaluate_js", {"expression": "await (await fetch(%s)).arrayBuffer(); 1" % json.dumps(path)})
    listing = server.call("get_network_logs", {"url_filter": "/raw?"}).text
    ids = [line.split()[0] for line in listing.splitlines() if "/raw?" in line]
    one = json.loads(server.call("get_network_logs", {"request_id": ids[-1]}).text)
    given, encoding = one.get("response_body"), one.get("response_body_encoding")
    if isinstance(wanted, bytes):
        ok = encoding == "base64" and given == base64.b64encode(wanted).decode()
    else:
        ok = encoding is None and given == wanted
    return ok, "%s of %r, encoding %s" % (ascii(given)[:80], body[:24], encoding)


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
        for name, sent in bodies().items():
            for zipped in (False, True):
                cell = "charset-" + name + ("-gzip" if zipped else "")
                if args.only and args.only not in (cell, "charset"):
                    continue
                count += 1
                try:
                    ok, detail = run_charset(server, site, sent, zipped)
                except Exception as error:  # a cell that cannot run is a failure
                    ok, detail = False, str(error)[:220]
                failures += not ok
                print("%s %-34s %s" % ("PASS" if ok else "FAIL", cell, "" if ok else detail), flush=True)
    finally:
        server.close()
        site.stop()
    print("Body matrix (%s): %d cells, %d failure(s)" % (args.browser, count, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
