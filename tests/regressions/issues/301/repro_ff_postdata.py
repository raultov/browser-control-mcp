import sys, json, threading
sys.path.insert(0, 'tests/compare')
from mcp_client import Server
from http.server import ThreadingHTTPServer, BaseHTTPRequestHandler


class H(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def reply(self, body):
        self.rfile.read(int(self.headers.get('Content-Length') or 0))
        self.send_response(200)
        self.send_header('Content-Type', 'text/html')
        self.send_header('Cache-Control', 'no-store')
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)
    do_GET = do_POST = lambda self: self.reply(b'<p>x</p>')


httpd = ThreadingHTTPServer(('127.0.0.1', 0), H)
threading.Thread(target=httpd.serve_forever, daemon=True).start()
base = 'http://127.0.0.1:%d' % httpd.server_address[1]
browser = sys.argv[1] if len(sys.argv) > 1 else 'firefox'
s = Server(['target/release/browser-control-mcp', '--headless', '--browser', browser], timeout=60)
try:
    s.call('navigate', {'url': base + '/one.html'})
    s.call('evaluate_js', {'expression': "await (await fetch('/api/post',{method:'POST',body:'payload-xyz'})).text()"})
    rid = [l for l in s.call('get_network_logs', {'url_filter': '/api/post'}).text.splitlines() if '/api/post' in l][0].split()[0]
    before = json.loads(s.call('get_network_logs', {'request_id': rid, 'include_sensitive_headers': True}).text)['request_post_data']
    s.call('navigate', {'url': base + '/two.html'})
    after = json.loads(s.call('get_network_logs', {'request_id': rid, 'include_sensitive_headers': True}).text)['request_post_data']
    print('before navigation: %r, after navigation: %r' % (before, after))
    sys.exit(1 if before == 'payload-xyz' and after != 'payload-xyz' else 0)
finally:
    s.close()
