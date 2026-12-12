import sys, json
sys.path.insert(0, 'tests/compare')
from mcp_client import Server, Result
import threading
from http.server import ThreadingHTTPServer, BaseHTTPRequestHandler

class H(BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def do_GET(self):
        body = b'<title>t</title>t'
        self.send_response(200); self.send_header('Content-Type', 'text/html')
        self.send_header('Content-Length', str(len(body))); self.end_headers(); self.wfile.write(body)

srv = ThreadingHTTPServer(('127.0.0.1', 0), H)
threading.Thread(target=srv.serve_forever, daemon=True).start()
URL = 'http://127.0.0.1:%d/t' % srv.server_address[1]

N = 3
s = Server(['target/release/browser-control-mcp', '--headless'] + sys.argv[1:], timeout=60)
try:
    s.call('open_tab', {'url': URL})
    bad = 0
    for attempt in range(20):
        t = json.loads(s.call('open_tab', {'url': URL}).text)['tab_id']
        first = s.n + 1
        for _ in range(N):
            s.n += 1
            s.proc.stdin.write(json.dumps({'jsonrpc': '2.0', 'id': s.n, 'method': 'tools/call',
                                           'params': {'name': 'close_tab', 'arguments': {'tab_id': t}}}) + '\n')
        s.proc.stdin.flush()
        replies = {}
        while len(replies) < N:
            line = s.readline(__import__('time').time() + 30)
            if not line:
                break
            msg = json.loads(line)
            if msg.get('id', 0) >= first:
                replies[msg['id']] = msg
        results = [Result('close_tab', {}, replies.get(first + k, {}), 0) for k in range(N)]
        ok = [r.short(100) for r in results if not r.is_error]
        print('close_tab %s sent N times at once, successes:' % t, ok)
        if len(ok) > 1:
            bad += 1
            break
    if bad:
        print('BUG: two close_tab calls both report closing the same tab (attempt %d)' % (attempt + 1))
        sys.exit(1)
finally:
    s.close()
