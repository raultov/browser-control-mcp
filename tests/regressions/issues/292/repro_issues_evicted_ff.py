import os, sys, threading, time
from http.server import ThreadingHTTPServer, BaseHTTPRequestHandler
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "tests", "compare"))
from mcp_client import Server

PAGE = (b"<!doctype html><meta http-equiv=\"Content-Security-Policy\" content=\"script-src 'self'\">"
        b"<script>document.title='inline ran'</script><p>csp</p>")

class H(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def log_message(self, *a): pass
    def do_GET(self):
        self.send_response(200)
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(PAGE)))
        self.end_headers()
        self.wfile.write(PAGE)

httpd = ThreadingHTTPServer(("127.0.0.1", 0), H)
threading.Thread(target=httpd.serve_forever, daemon=True).start()
base = f"http://127.0.0.1:{httpd.server_address[1]}"
browser = sys.argv[1] if len(sys.argv) > 1 else "firefox"
s = Server(["target/release/browser-control-mcp", "--headless", "--browser", browser], timeout=60)
try:
    s.call("navigate", {"url": base + "/csp.html"})
    for _ in range(10):
        before = s.call("get_issues", {"code": "ContentSecurityPolicyIssue"})
        if "[ContentSecurityPolicyIssue]" in before.text:
            break
        time.sleep(0.5)
    print("before:", before.short(160))
    # The page logs 1100 messages: the console buffer (last 1000) drops its oldest.
    s.call("evaluate_js", {"expression": "for (let i = 0; i < 1100; i++) console.log('m' + i); 0"})
    time.sleep(1)
    after = s.call("get_issues", {"code": "ContentSecurityPolicyIssue"})
    print("after:", after.short(160))
    ok = "[ContentSecurityPolicyIssue]" in after.text
    if "[ContentSecurityPolicyIssue]" not in before.text:
        print("setup: no CSP issue listed at first"); ok = True
    elif not ok:
        print("BUG: the CSP issue is gone after 1100 console messages")
finally:
    s.close()
sys.exit(0 if ok else 1)
