"""Every kind of value evaluate_js can return, on one browser.

evaluate_js answers `{value, type, subtype?, description?}`: `value` is the
JSON form of the result, what `JSON.stringify` gives, and `null` with a
description when there is none. Each browser hands a result over in its
own protocol's kinds (CDP subtypes, WebDriver BiDi types), and the issues
about them were found one kind at a time: a Map, a Set and an Error (#88),
then a Date (#246), with a Proxy and an array-like behind it. Here the page
is the oracle: for each kind with a JSON form, `value` must be what
`JSON.stringify` gives in that page, and the rest of the reply the same on
both browsers; a kind without one must be described, or previewed. A cell
a browser cannot answer is skipped, saying why (each in the README).

Usage (from the repository root):
    python3 -I tests/differential/value_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only kind]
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

EPOCH = "new Date(0)"
TOKENS = "(() => { const e = document.createElement('i'); e.className = 'a b'; return e.classList; })()"

# Each kind with a JSON form: the expression, and the reply but for its
# `value`, which must be what JSON.stringify gives in the page.
JSON_FORM = {
    "object": ("({a: 1, b: [true, null, 'x'], c: undefined})", {"type": "object"}),
    "array": ("[1, 'a', null, undefined]", {"type": "object", "subtype": "array"}),
    "date": (EPOCH, {"type": "object", "subtype": "date", "description": "Date"}),
    "date-nested": ("({d: %s, l: [%s]})" % (EPOCH, EPOCH), {"type": "object"}),
    "date-promised": ("Promise.resolve(%s)" % EPOCH, {"type": "object", "subtype": "date", "description": "Date"}),
    "proxy-object": ("new Proxy({a: 1}, {})", {"type": "object", "subtype": "proxy"}),
    "proxy-array": ("new Proxy([1, 2], {})", {"type": "object", "subtype": "proxy"}),
    "url": ("new URL('http://a.test/x')", {"type": "object", "description": "URL"}),
    "class-instance": ("new (class Q { constructor() { this.q = 1; } })()", {"type": "object", "description": "Q"}),
    "class-to-json": ("new (class P { toJSON() { return {p: 1}; } })()", {"type": "object", "description": "P"}),
    "to-json-number": ("({toJSON() { return 5; }})", {"type": "object"}),
    "boxed-number": ("Object(1)", {"type": "object", "description": "Number"}),
    "boxed-string": ("Object('s')", {"type": "object", "description": "String"}),
    "boxed-boolean": ("new Boolean(false)", {"type": "object", "description": "Boolean"}),
    "null-prototype": ("Object.assign(Object.create(null), {n: 1})", {"type": "object"}),
    "dom-rect": ("new DOMRect(1, 2, 3, 4)", {"type": "object", "description": "DOMRect"}),
    "dataset": ("document.body.dataset", {"type": "object", "description": "DOMStringMap"}),
    "headers": ("new Headers({a: 'b'})", {"type": "object", "description": "Headers"}),
    "token-list": (TOKENS, {"type": "object", "description": "DOMTokenList"}),
}

# Each kind without a JSON form: the expression and the whole reply.
OTHER = {
    "undefined": ("undefined", {"value": None, "type": "undefined"}),
    "null": ("null", {"value": None, "type": "object", "subtype": "null"}),
    "string": ("'s'", {"value": "s", "type": "string"}),
    "number": ("1.5", {"value": 1.5, "type": "number"}),
    "nan": ("NaN", {"value": None, "type": "number", "description": "NaN"}),
    "bigint": ("10n", {"value": None, "type": "bigint", "description": "10n"}),
    "symbol": ("Symbol('s')", {"value": None, "type": "symbol", "description": "Symbol(s)"}),
    "function": ("(function f(a) { return a; })",
                 {"value": None, "type": "function", "description": "function f(a) { return a; }"}),
    "to-json-nothing": ("({toJSON() {}})", {"value": None, "type": "object", "description": "Object"}),
    "date-invalid": ("new Date(NaN)",
                     {"value": None, "type": "object", "subtype": "date", "description": "Invalid Date"}),
    "regexp": ("/x/g", {"value": None, "type": "object", "subtype": "regexp", "description": "/x/g"}),
    "node": ("document.body", {"value": None, "type": "object", "subtype": "node", "description": "body"}),
    "node-list": ("document.querySelectorAll('body')",
                  {"value": None, "type": "object", "subtype": "array", "description": "NodeList(1)"}),
    "html-collection": ("document.getElementsByTagName('body')",
                        {"value": None, "type": "object", "subtype": "array", "description": "HTMLCollection(1)"}),
    "window": ("window", {"value": None, "type": "object", "description": "Window"}),
    "weak-map": ("new WeakMap()", {"value": None, "type": "object", "subtype": "weakmap", "description": "WeakMap"}),
    "map": ("new Map([[1, {a: 2}]])", {"value": [[1, {"a": 2}]], "type": "object", "subtype": "map",
                                       "description": "Map(1)", "preview": True}),
    "set": ("new Set([1, 'a'])", {"value": [1, "a"], "type": "object", "subtype": "set",
                                  "description": "Set(2)", "preview": True}),
    "typed-array": ("new Uint8Array([1, 2])", {"value": [1, 2], "type": "object", "subtype": "typedarray",
                                               "description": "Uint8Array(2)", "preview": True}),
    "cycle": ("(() => { const o = {n: 1}; o.self = o; return o; })()",
              {"value": {"n": 1, "self": "[Circular]"}, "type": "object", "description": "Object", "preview": True}),
    "bigint-inside": ("({n: 1n})", {"value": {"n": "1n"}, "type": "object", "description": "Object", "preview": True}),
}

# The cells a browser cannot answer, and why (each in the README's
# evaluate_js notes): skipped, not failed.
GAPS = {
    ("firefox", "date-invalid"): "Firefox fails to hand over an invalid Date (RangeError: invalid date)",
}


def evaluate(server, expression):
    reply = server.call("evaluate_js", {"expression": expression}, timeout=30)
    if reply.is_error:
        raise RuntimeError("evaluate_js: " + reply.short(160))
    return json.loads(reply.text)


def cells(server):
    """Each cell's expression and the reply it must get; the page's own
    JSON.stringify gives the `value` of those with a JSON form."""
    for kind, (expression, rest) in JSON_FORM.items():
        def wanted(expression=expression, rest=rest):
            oracle = evaluate(server, "JSON.stringify(await (%s))" % expression)
            return dict(rest, value=json.loads(oracle["value"]))
        yield kind, expression, wanted
    for kind, (expression, reply) in OTHER.items():
        yield kind, expression, lambda reply=reply: reply


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", help="a kind")
    parser.add_argument("--visible", action="store_true")
    args = parser.parse_args()

    command = [args.bin, "--browser", args.browser] + ([] if args.visible else ["--headless"])
    site = Site()
    server = Server(command, timeout=120)
    failures = count = 0
    try:
        server.call("navigate", {"url": site.url("/basic.html")})
        for kind, expression, wanted in cells(server):
            if args.only and args.only != kind:
                continue
            count += 1
            gap = GAPS.get((args.browser, kind))
            if gap:
                print("SKIP %-16s %s" % (kind, gap), flush=True)
                continue
            try:
                expected, got = wanted(), evaluate(server, expression)
                ok, detail = got == expected, "got %s, wanted %s" % (json.dumps(got), json.dumps(expected))
            except Exception as error:  # a cell that cannot run is a failure
                ok, detail = False, str(error)[:220]
            failures += not ok
            print("%s %-16s %s" % ("PASS" if ok else "FAIL", kind, "" if ok else detail[:300]), flush=True)
    finally:
        server.close()
        site.stop()
    print("Value matrix (%s): %d cells, %d failure(s)" % (args.browser, count, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
