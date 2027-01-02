"""A WebSocket of 502 frames (251 sent, 251 echoed): does get_network_logs list
them all, or say that it left some out?  usage: repro_ws_500_frames.py [chrome|firefox]"""
import json, re, sys, time
sys.path[:0] = ["tests/compare", "tests/differential"]
from mcp_client import Server
from siteserver import Site
import ws_server

browser = sys.argv[1] if len(sys.argv) > 1 else "chrome"
port, site = ws_server.start(), Site()
s = Server(["target/release/browser-control-mcp", "--headless", "--browser", browser])
bad = False
try:
    r = s.call("navigate", {"url": site.url("/basic.html")})
    assert not r.is_error, r.text
    for messages in (250, 251):
        r = s.call("evaluate_js", {"timeout_ms": 30000, "expression": """await new Promise((res, rej) => {
          const w = new WebSocket('ws://127.0.0.1:%d/echo%d'); let n = 0;
          w.onopen = () => w.send('m-0'); w.onerror = () => rej(new Error('ws'));
          w.onmessage = () => ++n < %d ? w.send('m-' + n) : w.close(); w.onclose = () => res(n); })""" % (port, messages, messages)})
        assert not r.is_error and '"value": %d' % messages in r.text, r.text
        time.sleep(1)
        args = {"type_filter": "websocket", "url_filter": "/echo%d" % messages}
        text = s.call("get_network_logs", args).text
        details = json.loads(s.call("get_network_logs", {**args, "include_details": True}).text)
        listed = len(re.findall(r"bytes, .*: m-\d+", text))
        detailed = sum(len(f) for f in details["websocket_frames"].values())
        other = [l for l in text.strip().split("\n") if not re.search(r"bytes, .*: m-\d+", l)]
        print(f"{browser}: {2 * messages} frames made, {listed} listed, {detailed} in the details; other lines: {other}; notes: {details.get('notes')}")
        told = re.search(r"left out|omitted|dropped|older|only the|last 500|truncated|not listed|not kept", " ".join(other) + json.dumps(details.get("notes")))
        bad |= (listed < 2 * messages or detailed < 2 * messages) and not told
finally:
    s.close()
    site.stop()
print("BUG: frames are missing and no reply says so" if bad else "OK")
sys.exit(1 if bad else 0)
