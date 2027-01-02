"""Calls sent at once, without waiting for replies, against a tab's state.

An MCP client may pipeline its requests, and the server runs them as they
come, side by side. Each tool that keeps state for a tab (its emulation,
its offline switch, its routes, its tabs, its cookies) must then keep what
every call answered it did, and the input tools, which share the mouse and
keyboard, must each act, in the order they came, and an evaluation must
keep what it holds while others end: the issues of this family were found
one at a time (#195, #226, #231, #237, #254, #275, #324; and state composed
wrongly in #187, #190, #274, #342). So must the instances the server keeps
(#419).
Each case sends a batch at once, then checks that every call answered,
that calls setting different things all hold, and, for calls setting the
same thing, that one of them holds (README, `emulate`: calls sent at once
that set the same option run in no set order).

Usage (from the repository root):
    python3 -I tests/differential/pipelined_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only case]
Exits 1 when a case fails.
"""

import argparse
import json
import os
import re
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "tests", "compare"))

from mcp_client import Result, Server  # noqa: E402
from siteserver import Site  # noqa: E402

# How many calls a batch sends at once.
BATCH = 5


def at_once(server, calls, timeout=60, apart=0):
    """Sends every `(tool, args)` of `calls`, `apart` seconds from the last,
    before reading any reply; the replies in the order of `calls` (read as
    `Server.readline` reads)."""
    first = server.n + 1
    for tool, args in calls:
        server.n += 1
        message = {"jsonrpc": "2.0", "id": server.n, "method": "tools/call",
                   "params": {"name": tool, "arguments": args}}
        server.proc.stdin.write(json.dumps(message) + "\n")
        if apart:
            server.proc.stdin.flush()
            time.sleep(apart)
    server.proc.stdin.flush()
    replies, deadline = {}, time.time() + timeout
    while len(replies) < len(calls):
        line = server.readline(deadline)
        if not line:
            break
        message = json.loads(line)
        if first <= message.get("id", 0) < first + len(calls):
            replies[message["id"]] = message
    return [Result(tool, args, replies.get(first + k, {"error": {"message": "no reply in %d s" % timeout}}), 0)
            for k, (tool, args) in enumerate(calls)]


def value(server, expression):
    reply = server.call("evaluate_js", {"expression": expression})
    if reply.is_error:
        raise RuntimeError("evaluate_js: " + reply.short(200))
    return json.loads(reply.text[reply.text.index("{"):]).get("value")


def failed(replies):
    """The replies that are errors, shortly."""
    return [r.short(120) for r in replies if r.is_error]


def emulate_keys(server, browser, site):
    """Calls setting different options all hold (#226)."""
    replies = at_once(server, [
        ("emulate", {"user_agent": "QA-UA-keys"}),
        ("emulate", {"timezone": "Asia/Tokyo"}),
        ("emulate", {"locale": "fr-FR"}),
        ("emulate", {"geolocation": {"latitude": 10.5, "longitude": 20.25}}),
    ])
    if failed(replies):
        return False, "; ".join(failed(replies))
    seen = value(server, "(async () => { const o = Intl.DateTimeFormat().resolvedOptions();"
                         " const p = await new Promise(r => navigator.geolocation.getCurrentPosition("
                         "x => r(x.coords.latitude + ',' + x.coords.longitude), e => r('denied ' + e.code)));"
                         " return [navigator.userAgent, o.timeZone, o.locale, p].join(' | '); })()")
    return seen == "QA-UA-keys | Asia/Tokyo | fr-FR | 10.5,20.25", seen


def emulate_media(server, browser, site):
    """Media and network throttling set at once all hold, though Firefox
    takes them over two protocols (#366)."""
    replies = at_once(server, [
        ("emulate", {"color_scheme": "dark"}),
        ("emulate", {"network_throttling": "4g"}),
        ("emulate", {"reduced_motion": True}),
        ("emulate", {"timezone": "Asia/Tokyo"}),
    ])
    if failed(replies):
        return False, "; ".join(failed(replies))
    seen = value(server, "(async () => { const t = performance.now(); await (await fetch('/api/echo')).text();"
                         " return [matchMedia('(prefers-color-scheme: dark)').matches,"
                         " matchMedia('(prefers-reduced-motion: reduce)').matches,"
                         " Intl.DateTimeFormat().resolvedOptions().timeZone, performance.now() - t >= 165].join(); })()")
    listed = "4g" in server.call("emulate", {"width": 500, "height": 400}).text
    return seen == "true,true,Asia/Tokyo,true" and listed, "%s; listed: %s" % (seen, listed)


def emulate_same(server, browser, site):
    """Calls setting the same option: one of them holds, and a later call
    sent alone holds (#237: no set order among calls sent at once)."""
    sent = ["QA-UA-same-%d" % k for k in range(BATCH)]
    replies = at_once(server, [("emulate", {"user_agent": ua}) for ua in sent])
    if failed(replies):
        return False, "; ".join(failed(replies))
    seen = value(server, "navigator.userAgent")
    if seen not in sent:
        return False, "the page keeps %r, none of those sent" % seen
    server.call("emulate", {"user_agent": "QA-UA-after"})
    after = value(server, "navigator.userAgent")
    return after == "QA-UA-after", "after: %r" % after


def offline_and_throttling(server, browser, site):
    """set_offline and emulate's network throttling at once keep both
    (#231; Chrome takes them in one command)."""
    try:
        replies = at_once(server, [
            ("set_offline", {"offline": True}),
            ("emulate", {"network_throttling": "slow-3g"}),
        ])
        if failed(replies):
            return False, "; ".join(failed(replies))
        online = value(server, "navigator.onLine")
        report = server.call("emulate", {"reduced_motion": False}).text
        kept = "slow-3g" in report
        return online is False and kept, "onLine %s; throttling kept: %s" % (online, kept)
    finally:
        server.call("set_offline", {"offline": False})


def routes(server, browser, site):
    """Routes added at once all answer; removed at once, none is left."""
    added = at_once(server, [("mock_route", {"url_pattern": "*/api/echo?pipe=%d" % k, "body": "pipe-%d" % k})
                             for k in range(BATCH)])
    if failed(added):
        return False, "; ".join(failed(added))
    ids = [json.loads(r.text[r.text.index("{"):])["route_id"] for r in added]
    if len(set(ids)) != BATCH:
        return False, "route ids %s" % ids
    bodies = value(server, "Promise.all([%s].map(k => fetch('/api/echo?pipe=' + k).then(r => r.text())))"
                   " .then(all => all.join(','))" % ",".join(str(k) for k in range(BATCH)))
    wanted = ",".join("pipe-%d" % k for k in range(BATCH))
    if bodies != wanted:
        return False, "answers %r" % bodies
    removed = at_once(server, [("remove_route", {"route_id": i}) for i in ids])
    if failed(removed):
        return False, "; ".join(failed(removed))
    listed = server.call("list_routes", {}).text
    return '"routes": []' in listed.replace("\n", "").replace("  ", ""), listed.strip()[:200]


def tabs(server, browser, site):
    """Tabs opened at once are distinct and listed; closed at once, they
    are all gone (#187, #190)."""
    before = json.loads(server.call("list_tabs", {}).text)
    opened = at_once(server, [("open_tab", {"url": site.url("/basic.html")}) for _ in range(BATCH - 1)])
    if failed(opened):
        return False, "; ".join(failed(opened))
    ids = [json.loads(r.text[r.text.index("{"):])["tab_id"] for r in opened]
    listed = [t["tab_id"] for t in json.loads(server.call("list_tabs", {}).text)["tabs"]]
    if len(set(ids)) != len(ids) or not set(ids) <= set(listed):
        return False, "opened %s, listed %s" % (ids, listed)
    closed = at_once(server, [("close_tab", {"tab_id": i}) for i in ids])
    if failed(closed):
        return False, "; ".join(failed(closed))
    after = json.loads(server.call("list_tabs", {}).text)
    left = [t["tab_id"] for t in after["tabs"]]
    gone = not set(ids) & set(left)
    back = after["active_tab_id"] in [t["tab_id"] for t in before["tabs"]]
    return gone and back, "left %s, active %s" % (left, after["active_tab_id"])


def tabs_background(server, browser, site):
    """Tabs opened at once in the background are distinct and listed, and
    the tab active before stays active (#340)."""
    active = json.loads(server.call("list_tabs", {}).text)["active_tab_id"]
    opened = at_once(server, [("open_tab", {"url": site.url("/basic.html"), "background": True})
                              for _ in range(BATCH - 1)])
    if failed(opened):
        return False, "; ".join(failed(opened))
    ids = [json.loads(r.text[r.text.index("{"):])["tab_id"] for r in opened]
    listed = json.loads(server.call("list_tabs", {}).text)
    tabs_listed = [t["tab_id"] for t in listed["tabs"]]
    at_once(server, [("close_tab", {"tab_id": i}) for i in ids])
    ok = len(set(ids)) == len(ids) and set(ids) <= set(tabs_listed) and listed["active_tab_id"] == active
    return ok, "opened %s, listed %s, active %s (was %s)" % (ids, tabs_listed, listed["active_tab_id"], active)


def tabs_isolated(server, browser, site):
    """Isolated tabs opened at once each have cookies of their own, and
    closed at once they are all gone (#384)."""
    opened = at_once(server, [("open_tab", {"url": site.url("/basic.html"), "isolated": True})
                              for _ in range(BATCH - 1)])
    if failed(opened):
        return False, "; ".join(failed(opened))
    ids = [json.loads(r.text[r.text.index("{"):])["tab_id"] for r in opened]

    def each(expression):
        replies = at_once(server, [("evaluate_js", {"expression": expression % i, "tab_id": i}) for i in ids])
        return [json.loads(r.text[r.text.index("{"):]).get("value") for r in replies]
    each("document.cookie = 'who=%s'")
    seen = each("document.cookie || '%s has none'")
    closed = at_once(server, [("close_tab", {"tab_id": i}) for i in ids])
    if failed(closed):
        return False, "; ".join(failed(closed))
    left = [t["tab_id"] for t in json.loads(server.call("list_tabs", {}).text)["tabs"] if t.get("isolated")]
    return seen == ["who=" + i for i in ids] and not left, "cookies %s, left %s" % (seen, left)


def background_close_active(server, browser, site):
    """Tabs opened in the background sent with a close_tab of the active
    tab: the tab active afterwards is the one shown (#342: on Firefox the
    first of them became active but stayed hidden, no tab shown)."""
    opens = [("open_tab", {"url": site.url("/basic.html"), "background": True}) for _ in range(BATCH - 3)]
    replies = at_once(server, opens + [("close_tab", {})])
    if failed(replies):
        return False, "; ".join(failed(replies))
    listed = json.loads(server.call("list_tabs", {}).text)
    active = listed["active_tab_id"]
    shown = value(server, "document.visibilityState")
    for tab in listed["tabs"]:
        if tab["tab_id"] != active:
            server.call("close_tab", {"tab_id": tab["tab_id"]})
    return shown == "visible", "active %s reads %r, tabs %s" % (
        active, shown, [t["tab_id"] for t in listed["tabs"]])


def close_same_tab(server, browser, site):
    """close_tab calls sent at once for one tab close it once: one says
    so, the others fail (#274: on Chrome two or three reported closing it,
    within a few rounds, hence several)."""
    for _ in range(BATCH):
        opened = server.call("open_tab", {"url": site.url("/basic.html")})
        tab = json.loads(opened.text[opened.text.index("{"):])["tab_id"]
        closed = at_once(server, [("close_tab", {"tab_id": tab}) for _ in range(BATCH - 2)])
        successes = [r.short(120) for r in closed if not r.is_error]
        left = [t["tab_id"] for t in json.loads(server.call("list_tabs", {}).text)["tabs"]]
        if len(successes) != 1 or tab in left:
            return False, "successes %s, left %s" % (successes, left)
    return True, ""


def instances(server, browser, site):
    """open_instance calls without a label each open an instance, under ids
    no other one has, also beside one labelled as the next id (#419). That
    one is refused when a call without a label took the id first."""
    opened = lambda replies: [json.loads(r.text)["instance_id"] for r in replies if not r.is_error]
    ids = opened([server.call("open_instance", {"browser": browser})])
    try:
        label = "%s-%d" % (browser, int(ids[0].rsplit("-", 1)[1]) + 1)
        labelled, *others = at_once(server, [
            ("open_instance", {"browser": browser, "label": label}),
            ("open_instance", {"browser": browser}), ("open_instance", {"browser": browser})])
        ids += opened([labelled] + others)
        if failed(others):
            return False, "; ".join(failed(others))
        if labelled.is_error and ("'%s' already exists" % label not in labelled.text or label not in ids):
            return False, "the label: " + labelled.short(160)
        listed = [i["id"] for i in json.loads(server.call("list_instances").text)]
        return sorted(ids) == sorted(i for i in listed if i != "default"), "opened %s, listed %s" % (ids, listed)
    finally:
        for instance in ids:
            server.call("close_instance", {"instance_id": instance})


def debugger_on_new_tabs(server, browser, site):
    """What a debugger tool sets on a tab as soon as open_tab answered
    holds, whatever the server still does with the tab (found with #382:
    on Chrome two tabs of three were still being enabled, which ended by
    skipping every pause)."""
    for k in range(2 * BATCH):
        opened = server.call("open_tab", {"url": site.url("/basic.html")})
        tab = {"tab_id": json.loads(opened.text[opened.text.index("{"):])["tab_id"]}
        server.call("pause_on_exceptions", dict(tab, state="all"))
        throw = "setTimeout(() => { throw new Error('stop') }, 0); 1"
        server.call("evaluate_js", dict(tab, expression=throw))
        time.sleep(0.3)
        stack = server.call("call_stack", tab)
        server.call("close_tab", tab)
        if stack.is_error:
            return False, "tab %d: %s" % (k + 1, stack.short(120))
    return True, ""


def cookies(server, browser, site):
    """Cookies set at once are all kept."""
    names = ["pipe%d" % k for k in range(BATCH)]
    replies = at_once(server, [("cookies", {"action": "set", "name": n, "value": "v-" + n}) for n in names])
    if failed(replies):
        return False, "; ".join(failed(replies))
    jar = value(server, "document.cookie")
    missing = [n for n in names if "%s=v-%s" % (n, n) not in jar]
    server.call("cookies", {"action": "delete"})
    return not missing, "missing %s in %r" % (missing, jar)


def input_actions(server, browser, site):
    """Input actions sent at once each reach the page, one after another:
    every click a call answered is counted, every key typed (#254: on
    Chrome the presses of clicks sent at once interleaved, and the page
    counted fewer)."""
    value(server, "(() => { const b = document.createElement('button'); b.id = 'pipe-b'; b.textContent = 'b';"
                  " b.onclick = () => { window.pipeN = (window.pipeN || 0) + 1; };"
                  " const i = document.createElement('input'); i.id = 'pipe-i';"
                  " document.body.prepend(b, i); return true; })()")
    clicks = at_once(server, [("click_element", {"selector": "#pipe-b"}) for _ in range(BATCH * 2)])
    keys = at_once(server, [("press_key", {"selector": "#pipe-i", "key": "a"}) for _ in range(BATCH)])
    if failed(clicks + keys):
        return False, "; ".join(failed(clicks + keys))
    counted, typed = value(server, "window.pipeN"), value(server, "document.getElementById('pipe-i').value")
    ok = counted == len(clicks) and typed == "a" * len(keys)
    return ok, "%d clicks answered, the page counted %s; %d keys answered, the field holds %r" % (
        len(clicks), counted, len(keys), typed)


def input_order(server, browser, site):
    """Input actions sent at once run in the order they came (#324: each
    request runs in a task of its own, and ten clicks landed in a
    different order on every run), clicks and keys mixed."""
    value(server, "(() => { window.pipeOrder = []; const made = [];"
                  " for (let k = 0; k < %d; k++) { const b = document.createElement('button'); b.id = 'ord-' + k;"
                  " b.textContent = k; b.onclick = () => window.pipeOrder.push(k); made.push(b); }"
                  " const i = document.createElement('input'); i.id = 'ord-i';"
                  " i.onkeydown = e => window.pipeOrder.push(e.key); document.body.prepend(...made, i); return true; })()"
                  % (BATCH * 2))
    calls = []
    for k in range(BATCH * 2):
        calls.append(("click_element", {"selector": "#ord-%d" % k}))
        if k % 3 == 2:
            calls.append(("press_key", {"selector": "#ord-i", "key": chr(ord("a") + k)}))
    replies = at_once(server, calls)
    if failed(replies):
        return False, "; ".join(failed(replies))
    expected = [args["key"] if tool == "press_key" else int(args["selector"].split("-")[1]) for tool, args in calls]
    got = value(server, "window.pipeOrder")
    return got == expected, "sent %s, the page got %s" % (expected, got)


def evaluate_overlap(server, browser, site):
    """An evaluate_js awaiting its promise past one command's wait (10 s)
    gets its value while quick ones sent with it end (#275: on Chrome
    their release freed its promise, and it failed "Could not find object
    with given id" at its next wait step, 5 s later)."""
    slow = ("evaluate_js", {"expression": "await new Promise(r => setTimeout(() => r('slow'), 6000))",
                            "timeout_ms": 12000})
    quick = [("evaluate_js", {"expression": "({q: %d})" % k}) for k in range(BATCH - 1)]
    replies = at_once(server, [slow] + quick)
    if failed(replies):
        return False, "; ".join(failed(replies))
    values = [json.loads(r.text[r.text.index("{"):]).get("value") for r in replies]
    return values == ["slow"] + [{"q": k} for k in range(BATCH - 1)], "values %s" % values


def profiles(server, browser, site):
    """Loads measured at once, on a tab and on another, each give theirs
    (#456: Chrome records one trace at a time, and the call that came first
    failed, its trace lost, as the second was refused)."""
    other = server.call("open_tab", {"url": site.url("/basic.html"), "background": True})
    other = json.loads(other.text[other.text.index("{"):])["tab_id"]
    reload = {"action": "reload", "duration_ms": 1000}
    replies = at_once(server, [("profile_page_performance", reload),
                               ("profile_page_performance", dict(reload, insights=True)),
                               ("profile_page_performance", dict(reload, tab_id=other)),
                               ("lighthouse_report", {"categories": ["performance"]})])
    server.call("close_tab", {"tab_id": other})
    if failed(replies):
        return False, "; ".join(failed(replies))
    loads = [json.loads(r.text[r.text.index("{"):]).get("load_event_ms") for r in replies[:3]]
    return all(loads), "load_event_ms %s" % loads


def styles(server, browser, site):
    """The styles of elements asked for at once are each its own, in the page
    and in a frame of another origin (#443: on Firefox a call took the element
    another had just found; on Chrome one turned the inspector's CSS off for
    the others)."""
    value(server, "(() => { document.body.innerHTML = '%s<iframe src=\"%s\"></iframe>'; return true; })()" % (
        "".join("<p id=s%d style=color:rgb(%d,0,0)>s</p>" % (k, k) for k in range(BATCH)), site.other_origin("/basic.html")))
    server.call("wait_for", {"text": "basic", "timeout_ms": 1000})
    frame = "f1"
    for _ in range(20):
        shot = server.call("snapshot", {}).text
        found = re.search(r"\[frame=(f\d+)\]", shot)
        if found and "heading" in shot:
            frame = found[1]
            break
        time.sleep(0.1)
    wanted = [("#s%d" % k, "p#s%d" % k, "rgb(%d, 0, 0)" % k) for k in range(BATCH)]
    wanted += [("%s >>> %s" % (frame, tag), tag, tag) for tag in ("h1", "p", "body", "html", "title")]
    wrong = []
    for _ in range(3):
        replies = at_once(server, [("get_css_styles", {"selector": selector, "properties": ["color"]}) for selector, _, _ in wanted])
        wrong += ["%s: %s" % (selector, reply.short(120)) for (selector, element, holds), reply in zip(wanted, replies)
                  if reply.is_error or not re.match(r"Styles of %s\b" % element, reply.text) or holds not in reply.text]
    return not wrong, "; ".join(wrong[:3])


def styles_profile(server, browser, site):
    """Chrome: the styles asked for while a profile loads the page again are those
    of the page it leaves, as a profile that measures `unused_code` has the
    inspector until its end (the element was looked for before, in the page of
    then)."""
    replies = at_once(server, [("profile_page_performance", {"action": "reload", "duration_ms": 1000, "insights": True}),
                               ("get_css_styles", {"selector": "h1", "properties": ["color"]}),
                               ("get_css_styles", {"selector": "p", "properties": ["color"]})])
    if failed(replies):
        return False, "; ".join(failed(replies))
    unused = json.loads(replies[0].text[replies[0].text.index("{"):])["insights"]["unused_code"]
    return bool(unused), "unused_code %s" % unused


CASES = {
    "emulate-keys": emulate_keys,
    "emulate-media": emulate_media,
    "emulate-same": emulate_same,
    "offline-throttling": offline_and_throttling,
    "routes": routes,
    "tabs": tabs,
    "tabs-background": tabs_background,
    "tabs-isolated": tabs_isolated,
    "background-close-active": background_close_active,
    "close-same-tab": close_same_tab,
    "instances": instances,
    "debugger-on-new-tabs": debugger_on_new_tabs,
    "cookies": cookies,
    "input-actions": input_actions,
    "input-order": input_order,
    "evaluate-overlap": evaluate_overlap,
    "profiles": profiles,
    "styles": styles,
    "styles-profile": styles_profile,
}

# The cases a browser cannot run, and why: skipped, not failed.
GAPS = {("firefox", "styles-profile"): "Firefox's inspector is not one for all: the call reads the page as it loads again"}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", help="a case")
    parser.add_argument("--visible", action="store_true")
    args = parser.parse_args()

    command = [args.bin, "--browser", args.browser, "--tool-groups", "network,emulation,storage,debug,perf"]
    command += [] if args.visible else ["--headless"]
    site = Site()
    server = Server(command, timeout=120)
    failures = 0
    try:
        for name, case in CASES.items():
            if args.only and args.only != name:
                continue
            gap = GAPS.get((args.browser, name))
            if gap:
                print("SKIP %-20s %s" % (name, gap), flush=True)
                continue
            server.call("navigate", {"url": site.url("/basic.html")})
            try:
                ok, detail = case(server, args.browser, site)
            except Exception as error:  # a case that cannot run is a failure
                ok, detail = False, str(error)[:220]
            finally:
                server.call("emulate", {"reset": True})
            failures += not ok
            print("%s %-20s %s" % ("PASS" if ok else "FAIL", name, "" if ok else detail.replace("\n", " | ")),
                  flush=True)
    finally:
        server.close()
        site.stop()
    print("Pipelined matrix (%s): %d failure(s)" % (args.browser, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
