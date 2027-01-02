"""navigate to a page that makes N requests before its load: is its HTTP status told?
usage: repro_status_1200_requests.py [firefox|chrome]"""
import json, sys
from urllib.parse import urlencode
sys.path.insert(0, "tests/compare")
from mcp_client import Server
import siteserver

browser = sys.argv[1] if len(sys.argv) > 1 else "firefox"
siteserver.Handler.disable_nagle_algorithm = True
site = siteserver.Site()
s = Server(["target/release/browser-control-mcp", "--headless", "--browser", browser])
bad = False
try:
    for n, status in ((900, 404), (1200, 200), (1200, 404)):
        html = ("<title>many</title><link rel=icon href=data:,><script>for (let i = 0; i < %d; i++) {"
                "const x = new XMLHttpRequest(); x.open('GET', '/api/echo?i=' + i, false); x.send() } window.done = %d</script>" % (n, n))
        r = s.call("navigate", {"url": site.url("/page?" + urlencode({"status": status, "html": html}))})
        assert not r.is_error, r.text
        reply = json.loads(r.text[r.text.index("{"):])
        done = s.call("evaluate_js", {"expression": "window.done"}).text
        assert '"value": %d' % n in done, done
        print(f"{browser}: {n} requests, HTTP {status}: navigate says status={reply.get('status')} notes={reply.get('notes')}")
        bad |= reply.get("status") != status
finally:
    s.close()
    site.stop()
print("BUG: navigate does not tell the page's HTTP status" if bad else "OK")
sys.exit(1 if bad else 0)
