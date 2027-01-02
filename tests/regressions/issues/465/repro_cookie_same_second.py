"""cookies set with an 'expires' later in the current second: does the reply agree
with what the browser kept?  usage: repro_cookie_same_second.py [firefox|chrome]"""
import json, math, sys, time
sys.path.insert(0, "tests/compare")
from mcp_client import Server
from siteserver import Site

browser = sys.argv[1] if len(sys.argv) > 1 else "firefox"
site = Site()
s = Server(["target/release/browser-control-mcp", "--headless", "--tool-groups", "storage", "--browser", browser])
wrong = valid = 0
try:
    r = s.call("navigate", {"url": site.url("/basic.html")})
    assert not r.is_error, r.text
    for i in range(20):
        now = time.time()
        time.sleep(math.ceil(now) - now + 0.002)
        expires = math.floor(time.time()) + 0.9
        reply = s.call("cookies", {"action": "set", "name": f"c{i}", "value": "v", "expires": expires})
        got = s.call("cookies", {"action": "get", "name": f"c{i}"})
        if time.time() >= expires:
            continue  # too slow: the cookie may have expired by itself
        valid += 1
        kept = len(json.loads(got.text[got.text.index("{"):])["cookies"])
        print(f"{browser}: expires in {expires - time.time():.2f} s; set says: {reply.text.strip()} | get lists {kept}")
        wrong += reply.text.startswith("Set cookie") and kept == 0
        if valid == 5:
            break
finally:
    s.close()
    site.stop()
print(f"BUG: {wrong} of {valid} replies say 'Set cookie' for a cookie the browser did not keep" if wrong > 1 else "OK")
sys.exit(1 if wrong > 1 else 0)
