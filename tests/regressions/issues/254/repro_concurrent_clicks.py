import sys, threading, json, time
sys.path.insert(0, 'tests/compare')
from mcp_client import Server
from http.server import ThreadingHTTPServer, BaseHTTPRequestHandler
PAGE = b"<button id=b onclick='n=(window.n||0)+1'>b</button>"
class H(BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def do_GET(self):
        self.send_response(200); self.send_header('Content-Type', 'text/html')
        self.send_header('Content-Length', str(len(PAGE))); self.end_headers(); self.wfile.write(PAGE)
srv = ThreadingHTTPServer(('127.0.0.1', 0), H)
threading.Thread(target=srv.serve_forever, daemon=True).start()
N = int(sys.argv[1]) if len(sys.argv) > 1 else 20
browser = sys.argv[2] if len(sys.argv) > 2 else 'chrome'
s = Server(['target/release/browser-control-mcp', '--headless', '--browser', browser])
try:
    s.call('navigate', {'url': 'http://127.0.0.1:%d/c.html' % srv.server_port}, timeout=90)
    # N click_element requests written at once, without waiting for replies.
    for i in range(N):
        s.proc.stdin.write(json.dumps({'jsonrpc': '2.0', 'id': 1000 + i, 'method': 'tools/call',
                                       'params': {'name': 'click_element', 'arguments': {'selector': '#b'}}}) + '\n')
    s.proc.stdin.flush()
    ok = 0
    seen = set()
    deadline = time.time() + 60
    while len(seen) < N:
        line = s.readline(deadline)
        if not line:
            break
        try:
            m = json.loads(line)
        except ValueError:
            continue
        if isinstance(m.get('id'), int) and 1000 <= m['id'] < 1000 + N:
            seen.add(m['id'])
            res = m.get('result', {})
            text = ''.join(c.get('text', '') for c in res.get('content', []))
            if not res.get('isError') and text.startswith('Successfully clicked'):
                ok += 1
    time.sleep(0.5)
    r = s.call('evaluate_js', {'expression': 'window.n'}, timeout=30)
    n = json.loads(r.text).get('value')
    print('replies:', len(seen), 'successful click replies:', ok, 'clicks the page counted:', n)
    if n != ok:
        print('BUG: click_element reported %d successful clicks, the page counted %s' % (ok, n))
        sys.exit(1)
    print('OK')
finally:
    s.close(); srv.shutdown()
