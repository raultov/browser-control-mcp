import sys, time, threading
sys.path.insert(0, 'tests/compare')
from mcp_client import Server
from http.server import ThreadingHTTPServer, BaseHTTPRequestHandler

PAGES = {
    '/csp.html': ('text/html', b'<p>csp</p><script src="/ok.js"></script>'),
    '/ok.js': ('application/javascript',
               b"window.addInline=()=>{const s=document.createElement('script');s.textContent='1';document.head.append(s)}"),
}


class H(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def do_GET(self):
        ctype, body = PAGES.get(self.path, ('text/plain', b'nf'))
        self.send_response(200 if self.path in PAGES else 404)
        self.send_header('Content-Type', ctype)
        self.send_header('Content-Security-Policy', "script-src 'self'")
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)


httpd = ThreadingHTTPServer(('127.0.0.1', 0), H)
threading.Thread(target=httpd.serve_forever, daemon=True).start()
browser = sys.argv[1] if len(sys.argv) > 1 else 'firefox'
s = Server(['target/release/browser-control-mcp', '--headless', '--browser', browser], timeout=60)
try:
    s.call('navigate', {'url': 'http://127.0.0.1:%d/csp.html' % httpd.server_address[1]})
    s.call('evaluate_js', {'expression': "addInline(); 'ok'"})
    for _ in range(20):
        if 'inline' in s.call('get_issues', {'code': 'ContentSecurityPolicyIssue'}).text:
            break
        time.sleep(0.5)
    print('console clear:', s.call('get_console_logs', {'clear': True}).text.splitlines()[0])
    print('issues clear:', s.call('get_issues', {'code': 'ContentSecurityPolicyIssue', 'clear': True}).text.splitlines()[0])
    time.sleep(1.5)
    after = s.call('get_console_logs', {}).text
    print('after get_issues clear:', after)
    sys.exit(1 if 'inline script' in after else 0)
finally:
    s.close()
