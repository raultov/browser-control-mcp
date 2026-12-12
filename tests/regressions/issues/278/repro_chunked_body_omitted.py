import sys, json, threading, time
sys.path.insert(0, 'tests/compare')
from mcp_client import Server
from http.server import ThreadingHTTPServer, BaseHTTPRequestHandler

SIZE = 2500000

class H(BaseHTTPRequestHandler):
    protocol_version = 'HTTP/1.1'
    def log_message(self, *a): pass
    def do_GET(self):
        if self.path == '/big':
            self.send_response(200); self.send_header('Content-Type', 'text/plain')
            self.send_header('Transfer-Encoding', 'chunked'); self.end_headers()
            for i in range(0, SIZE, 65536):
                n = min(65536, SIZE - i)
                self.wfile.write(b'%x\r\n' % n + b'a' * n + b'\r\n')
            self.wfile.write(b'0\r\n\r\n')
            return
        body = b"<script>fetch('/big').then(r => r.text()).then(t => document.title = 'got ' + t.length)</script>"
        self.send_response(200); self.send_header('Content-Type', 'text/html')
        self.send_header('Content-Length', str(len(body))); self.end_headers(); self.wfile.write(body)

srv = ThreadingHTTPServer(('127.0.0.1', 0), H)
threading.Thread(target=srv.serve_forever, daemon=True).start()
base = 'http://127.0.0.1:%d' % srv.server_address[1]
s = Server(['target/release/browser-control-mcp', '--headless'] + sys.argv[1:], timeout=60)
try:
    s.call('navigate', {'url': base + '/p'})
    for _ in range(40):
        title = json.loads(s.call('evaluate_js', {'expression': 'document.title'}).text).get('value')
        if title == 'got %d' % SIZE:
            break
        time.sleep(0.5)
    print('page read the body:', title)
    reply = s.call('get_network_logs', {'include_details': True}).text
    requests = json.loads(reply[reply.index('{'):])['requests']
    big = [e for e in requests.values() if e.get('url') == base + '/big'][0]
    body = big.get('response_body')
    print('response_body:', None if body is None else '%d characters' % len(body))
    print('response_body_omitted:', big.get('response_body_omitted'))
    if not big.get('response_body_omitted'):
        print('BUG: a chunked body of %d bytes has no response_body_omitted' % SIZE)
        sys.exit(1)
finally:
    s.close()
