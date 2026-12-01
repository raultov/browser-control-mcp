import os, re, sys, time
sys.path.insert(0, "tests/compare")
from mcp_client import Server
import siteserver

site = siteserver.Site()
s = Server(["target/release/browser-control-mcp", "--headless", "--browser", "firefox"])
try:
    s.call("navigate", {"url": site.url("/basic.html")})
    s.call("evaluate_js", {"expression": "await fetch('/api/echo?tf=1'); 'ok'"})
    line = ""
    for _ in range(40):
        t = s.call("get_network_logs", {"url_filter": "/api/echo?tf"}).text
        line = next((l for l in t.splitlines() if "=> 200" in l), "")
        if line:
            break
        time.sleep(0.25)
finally:
    s.close()
print("Firefox fetch line:", line)
readme = open("README.md").read()
old = "a fetch or XHR has the type `fetch` / `xmlhttprequest`" in readme
print("README still says fetch/XHR have type `fetch` / `xmlhttprequest` on Firefox:", old)
if line.endswith("[Fetch]") and old:
    print("MISMATCH: Firefox lists [Fetch] but README says `fetch`")
    sys.exit(1)
