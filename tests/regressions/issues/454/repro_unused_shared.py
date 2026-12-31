"""unused_code of a file that a page and its same-origin iframe both load, each running one half of it."""
import json, sys, threading
sys.path.insert(0, 'tests/compare')
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from mcp_client import Server

HALF = 'window.a=1;' * 2900
LIB = 'function partA() { %s }\nfunction partB() { %s }\nif (window === top) partA(); else partB();\n' % (HALF, HALF)
PAGE = '<!doctype html><title>t</title><h1>t</h1><script src="/lib.js"></script>'
BODIES = {'/framed': ('text/html', PAGE + '<iframe src="/frame"></iframe>'), '/frame': ('text/html', PAGE),
          '/lib.js': ('text/javascript', LIB)}


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        kind, body = BODIES.get(self.path, ('text/plain', ''))
        self.send_response(200)
        self.send_header('Content-Type', kind)
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body.encode())

    def log_message(self, *args):
        pass


web = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
web.daemon_threads = True
threading.Thread(target=web.serve_forever, daemon=True).start()
s = Server(['target/release/browser-control-mcp', '--headless', '--tool-groups', 'perf'], timeout=60)
s.call('navigate', {'url': 'http://127.0.0.1:%d/framed' % web.server_port})
r = s.call('profile_page_performance', {'action': 'reload', 'duration_ms': 2000, 'insights': True})
s.close()
found = json.loads(r.text)['insights']
row = [u for u in found['unused_code']['top_unused'] if u['url'].endswith('/lib.js')]
said = [f for f in found.get('findings') or [] if 'never ran' in f and '/lib.js' in f]
print('/lib.js is', len(LIB), 'bytes; every byte of it ran, in the page or in its iframe')
print('unused_code row:', json.dumps(row))
print('findings:', said)
if said or (row and row[0]['total_bytes'] > 1.5 * len(LIB)):
    print('BUG: a file counted twice, and code that ran reported as code that never ran')
    sys.exit(1)
print('OK')
