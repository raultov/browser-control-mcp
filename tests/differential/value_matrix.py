"""Every kind of value evaluate_js can return, on one browser.

evaluate_js answers `{value, type, subtype?, description?}`: `value` is the
JSON form of the result, what `JSON.stringify` gives, and `null` with a
description when there is none. Each browser hands a result over in its
own protocol's kinds (CDP subtypes, WebDriver BiDi types), and the issues
about them were found one kind at a time: a Map, a Set and an Error (#88),
then a Date (#246), with a Proxy and an array-like behind it, then the
previews of 1.0 (#252, #258, #264: a Map, a Set, a typed array, an Error
or a cycle was previewed until 1.1.0, and is described since), a lone
surrogate (half of a pair), which Chrome refuses to hand over inside an
object and the protocol clients could not read at all (#262), and a value
nested deeper than their parsers took (#270). Here the page is the oracle:
for each kind with a JSON form, `value` must be what `JSON.stringify`
gives in that page, and the rest of the reply the same on both browsers;
a kind without one must be described, with the same words on both but
for what `JSON.stringify` threw (each browser words its own errors). A
cell a browser cannot answer is skipped, saying why (each in the
README).

With --paused the same kinds are returned by evaluate_on_call_frame, in a
frame of a page paused on a breakpoint: Firefox answers it on another
protocol (its debugger's grips, which preview an object: ten properties, a
long string's start), where the same kinds had `value: null` or a part of
the value.

With --pausing the page has pause_on_exceptions `all`: what reads a value is the
server's, so nothing it throws or is thrown (by a getter of the value's, by
`JSON.stringify`) may pause the page, nor change the reply. Any array or object
did (#460).

Usage (from the repository root):
    python3 -I tests/differential/value_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only kind] [--paused | --pausing]
Exits 1 when a cell fails.
"""

import argparse
import json
import os
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "tests", "compare"))

from mcp_client import Server  # noqa: E402
from siteserver import Site  # noqa: E402

EPOCH = "new Date(0)"
REVOKED = "(() => { const r = Proxy.revocable({}, {}); r.revoke(); return r.proxy; })()"
TOKENS = "(() => { const e = document.createElement('i'); e.className = 'a b'; return e.classList; })()"
FORM = "(() => { const f = document.createElement('form'); f.innerHTML = '<input type=radio name=r><input type=radio name=r>'; return f.elements; })()"
OPTIONS = "(() => { const s = document.createElement('select'); s.innerHTML = '<option>a<option>b'; return s.options; })()"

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
    "node-list-by-tag-alone": ("({length: 3, [Symbol.toStringTag]: 'NodeList'})", {"type": "object"}),
    "node-list-of-the-page": ("new (class Poses { items = [1, 2]; get length() { return 2; } get [Symbol.toStringTag]() { return 'NodeList'; } })()",
                              {"type": "object", "description": "Poses"}),
    # Past what a debugger's grip previews of an object: ten properties, ten
    # items, the objects inside as their class, a long string's start.
    "many-keys": ("Object.fromEntries(Array.from({length: 40}, (_, i) => ['k' + i, i]))", {"type": "object"}),
    "many-items": ("Array.from({length: 40}, (_, i) => i)", {"type": "object", "subtype": "array"}),
    "nested": ("({a: {b: {c: [1, {d: 2}]}}})", {"type": "object"}),
    "long-string-inside": ("({s: 'x'.repeat(30000)})", {"type": "object"}),
    # Deeper than the protocol clients' parsers took (#270: 125 levels on
    # Chrome, 63 on Firefox); this client's own parser takes about 1000.
    "deep-array": ("(() => { let a = [7]; for (let i = 1; i < 150; i++) a = [a]; return a; })()",
                   {"type": "object", "subtype": "array"}),
    "deep-object": ("(() => { let o = {v: 7}; for (let i = 1; i < 500; i++) o = {c: o}; return o; })()",
                    {"type": "object"}),
}

# Each kind without a JSON form: the expression and the whole reply.
OTHER = {
    "undefined": ("undefined", {"value": None, "type": "undefined"}),
    "null": ("null", {"value": None, "type": "object", "subtype": "null"}),
    "string": ("'s'", {"value": "s", "type": "string"}),
    "long-string": ("'ab'.repeat(15000)", {"value": "ab" * 15000, "type": "string"}),
    "number": ("1.5", {"value": 1.5, "type": "number"}),
    "nan": ("NaN", {"value": None, "type": "number", "description": "NaN"}),
    "infinity": ("-Infinity", {"value": None, "type": "number", "description": "-Infinity"}),
    # JSON.stringify(-0) is "0" (#352: the value was null).
    "negative-zero": ("-0", {"value": 0, "type": "number", "description": "-0"}),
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
    "form-controls": (FORM, {"value": None, "type": "object", "subtype": "array",
                             "description": "HTMLFormControlsCollection(2)"}),
    "radio-node-list": (FORM + ".r", {"value": None, "type": "object", "subtype": "array",
                                      "description": "RadioNodeList(2)"}),
    "options": (OPTIONS, {"value": None, "type": "object", "subtype": "array",
                          "description": "HTMLOptionsCollection(2)"}),
    "window": ("window", {"value": None, "type": "object", "description": "Window"}),
    "weak-map": ("new WeakMap()", {"value": None, "type": "object", "subtype": "weakmap", "description": "WeakMap"}),
    "map": ("new Map([[1, {a: 2}]])", {"value": None, "type": "object", "subtype": "map", "description": "Map(1)"}),
    "set": ("new Set([1, 'a'])", {"value": None, "type": "object", "subtype": "set", "description": "Set(2)"}),
    "typed-array": ("new Uint8Array([1, 2])", {"value": None, "type": "object", "subtype": "typedarray",
                                               "description": "Uint8Array(2)"}),
    "error": ("new TypeError('bad')", {"value": None, "type": "object", "subtype": "error",
                                       "description": "TypeError: bad"}),
    # What JSON.stringify throws on is described with what it threw
    # (compared as "(JSON.stringify threw)": each browser words its own).
    "cycle": ("(() => { const o = {n: 1}; o.self = o; return o; })()",
              {"value": None, "type": "object", "description": "Object (JSON.stringify threw)"}),
    "bigint-inside": ("({n: 1n})", {"value": None, "type": "object", "description": "Object (JSON.stringify threw)"}),
    "getter-throws": ("({get g() { throw new Error('no'); }})",
                      {"value": None, "type": "object", "description": "Object (JSON.stringify threw)"}),
    "revoked-proxy": (REVOKED, {"value": None, "type": "object", "subtype": "proxy",
                                "description": "Proxy (JSON.stringify threw)"}),
    "revoked-in-object": ("({p: %s})" % REVOKED,
                          {"value": None, "type": "object", "description": "Object (JSON.stringify threw)"}),
    "revoked-in-array": ("[%s]" % REVOKED, {"value": None, "type": "object", "subtype": "array",
                                            "description": "Array(1) (JSON.stringify threw)"}),
    "revoked-in-map": ("new Map([['p', %s]])" % REVOKED,
                       {"value": None, "type": "object", "subtype": "map", "description": "Map(1)"}),
    "revoked-in-set": ("new Set([%s])" % REVOKED,
                       {"value": None, "type": "object", "subtype": "set", "description": "Set(1)"}),
    # A getter of the value itself that throws (#264): the description is
    # read through the built-in accessors, and a read that throws gives
    # the class alone.
    "error-stack-throws": ("(() => { const e = new Error('m'); Object.defineProperty(e, 'stack', "
                           "{get() { throw new Error('st'); }}); return e; })()",
                           {"value": None, "type": "object", "subtype": "error", "description": "Error: m"}),
    "error-message-throws": ("(() => { const e = new Error('m'); Object.defineProperty(e, 'message', "
                             "{get() { throw new Error('mm'); }}); return e; })()",
                             {"value": None, "type": "object", "subtype": "error", "description": "Error"}),
    "map-size-throws": ("(() => { class M extends Map { get size() { throw new Error('sz'); } } "
                        "return new M([[1, 2]]); })()",
                        {"value": None, "type": "object", "subtype": "map", "description": "Map(1)"}),
    "set-iterator-throws": ("(() => { class S extends Set { [Symbol.iterator]() { throw new Error('it'); } } "
                            "return new S([1]); })()",
                            {"value": None, "type": "object", "subtype": "set", "description": "Set(1)"}),
    "typed-length-throws": ("(() => { class U extends Uint8Array { get length() { throw new Error('ln'); } } "
                            "return new U([1, 2]); })()",
                            {"value": None, "type": "object", "subtype": "typedarray", "description": "U(2)"}),
    "constructor-throws": ("({a: 1n, get constructor() { throw new Error('c'); }})",
                           {"value": None, "type": "object", "description": "Object (JSON.stringify threw)"}),
    # A lone surrogate is U+FFFD, inside an object and alone (#262).
    "lone-surrogate-inside": ("['x\\ud83dy', {k: 'p\\udfffq'}]",
                              {"value": ["x\ufffdy", {"k": "p\ufffdq"}], "type": "object", "subtype": "array"}),
    "lone-surrogate": ("'a\\ud800b'", {"value": "a\ufffdb", "type": "string"}),
}

# The cells a browser cannot answer, and why (each in the README's
# evaluate_js notes): skipped, not failed.
GAPS = {
    ("firefox", "date-invalid"): "Firefox cannot hand over an invalid Date: the call fails saying so",
    ("chrome", "revoked-proxy"): "a revoked Proxy cannot be returned: Chrome reads its `then`, which throws (#257)",
    ("firefox", "revoked-proxy"): "a revoked Proxy cannot be returned: Firefox's serialiser throws on it (#257)",
}

# The cells evaluate_on_call_frame cannot answer as evaluate_js does (on
# every browser, or on one).
PAUSED_GAPS = {
    "date-promised": "an evaluation in a frame awaits no promise",
}

# Where --paused stops: in probeLib.log of the test site's probe-lib.js.
BREAK_LINE = 5


def thrown(reply):
    """`reply` with what JSON.stringify threw left out of its description."""
    description = reply.get("description")
    if isinstance(description, str) and " (JSON.stringify threw: " in description:
        return dict(reply, description=description.split(" (JSON.stringify threw: ")[0] + " (JSON.stringify threw)")
    return reply


def left_paused(server):
    """Whether the page is paused; it goes on then."""
    left = not server.call("call_stack").is_error
    while left and "was not paused" not in server.call("resume").text:
        pass
    return left


def evaluate(server, expression, tool="evaluate_js"):
    reply = server.call(tool, {"expression": expression}, timeout=30)
    if reply.is_error:
        raise RuntimeError(tool + ": " + reply.short(160))
    return json.loads(reply.text)


def pause(server, site):
    """Stops the page in a function of probe-lib.js, a timer called."""
    server.call("navigate", {"url": site.url("/probe.html")})
    set_at = server.call("set_breakpoint", {"url": site.url("/probe-lib.js"), "line_number": BREAK_LINE})
    server.call("evaluate_js", {"expression": "setTimeout(() => probeLib.log('value-matrix'), 0); 1"})
    for _ in range(40):
        time.sleep(0.25)
        stack = server.call("call_stack")
        if not stack.is_error and stack.text.startswith("Paused"):
            return
    raise RuntimeError("the page did not pause (set_breakpoint: %s)" % set_at.short(120))


def cells(server, tool):
    """Each cell's expression and the reply it must get; the page's own
    JSON.stringify gives the `value` of those with a JSON form."""
    oracle = "JSON.stringify(await (%s))" if tool == "evaluate_js" else "JSON.stringify(%s)"
    for kind, (expression, rest) in JSON_FORM.items():
        def wanted(expression=expression, rest=rest):
            said = evaluate(server, oracle % expression, tool)
            return dict(rest, value=json.loads(said["value"]))
        yield kind, expression, wanted
    for kind, (expression, reply) in OTHER.items():
        yield kind, expression, lambda reply=reply: reply


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", help="a kind")
    parser.add_argument("--paused", action="store_true", help="through evaluate_on_call_frame, on a paused page")
    parser.add_argument("--pausing", action="store_true", help="on a page that pauses on every exception")
    parser.add_argument("--visible", action="store_true")
    args = parser.parse_args()

    command = [args.bin, "--browser", args.browser] + ([] if args.visible else ["--headless"])
    tool = "evaluate_on_call_frame" if args.paused else "evaluate_js"
    site = Site()
    server = Server(command + (["--tool-groups", "debug"] if args.paused or args.pausing else []), timeout=120)
    failures = count = 0
    try:
        if args.paused:
            pause(server, site)
        else:
            server.call("navigate", {"url": site.url("/basic.html")})
        if args.pausing:
            server.call("pause_on_exceptions", {"state": "all"})
            server.call("evaluate_js", {"expression": "nope"})
            if not left_paused(server):
                raise RuntimeError("the page does not pause on exceptions")
        for kind, expression, wanted in cells(server, tool):
            if args.only and args.only != kind:
                continue
            count += 1
            gap = (PAUSED_GAPS.get(kind) or PAUSED_GAPS.get((args.browser, kind))) if args.paused \
                else GAPS.get((args.browser, kind))
            if gap:
                print("SKIP %-26s %s" % (kind, gap), flush=True)
                continue
            try:
                expected, got = wanted(), evaluate(server, expression, tool)
                ok, detail = thrown(got) == expected, "got %s, wanted %s" % (json.dumps(got)[:260], json.dumps(expected)[:260])
            except Exception as error:  # a cell that cannot run is a failure
                ok, detail = False, str(error)[:220]
            if args.pausing and left_paused(server):
                ok, detail = False, "the page was paused; " + detail
            failures += not ok
            print("%s %-26s %s" % ("PASS" if ok else "FAIL", kind, "" if ok else detail), flush=True)
        if args.paused:
            server.call("resume")
    finally:
        server.close()
        site.stop()
    print("Value matrix (%s, %s%s): %d cells, %d failure(s)" % (
        args.browser, tool, ", pausing" if args.pausing else "", count, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
