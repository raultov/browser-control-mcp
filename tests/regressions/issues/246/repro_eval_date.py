import json, sys
sys.path.insert(0, "tests/compare")
from mcp_client import Server
import siteserver

site = siteserver.Site()
bad = False
for extra in ([], ["--browser", "firefox"]):
    s = Server(["target/release/browser-control-mcp", "--headless"] + extra)
    try:
        s.call("navigate", {"url": site.url("/basic.html")})
        for expr in ("new URL('http://a.test/x')", "new Date(0)"):
            r = s.call("evaluate_js", {"expression": expr})
            print(extra or ["chrome"], expr, "->", r.text.strip().replace("\n", " "))
            if expr.startswith("new Date") and json.loads(r.text).get("value") != "1970-01-01T00:00:00.000Z":
                bad = True
    finally:
        s.close()
if bad:
    print("BUG: a Date's value is not its JSON form")
    sys.exit(1)
