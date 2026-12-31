"""audit_page's color-contrast on black text shown at opacity .3 (painted #b3b3b3 on white, 2.1:1)."""
import json, sys, threading
sys.path.insert(0, 'tests/compare')
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from mcp_client import Server

TEXTS = {
    '/colour': '<p id=t style="color:#b3b3b3">Text</p>',
    '/opacity': '<p id=t style="color:#000;opacity:.3">Text</p>',
    '/parent': '<div style="opacity:.3"><p id=t style="color:#000">Text</p></div>',
}


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        body = ('<!doctype html><html lang=en><title>t</title><body style="background:#fff">' + TEXTS.get(self.path, '')).encode()
        self.send_response(200)
        self.send_header('Content-Type', 'text/html')
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass


web = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
web.daemon_threads = True
threading.Thread(target=web.serve_forever, daemon=True).start()
s = Server(['target/release/browser-control-mcp', '--headless', '--tool-groups', 'perf'], timeout=60)
passed = {}
for page in TEXTS:
    s.call('navigate', {'url': 'http://127.0.0.1:%d%s' % (web.server_port, page)})
    r = s.call('audit_page', {'categories': ['accessibility']})
    found = json.loads(r.text[r.text.index('{'):])
    details = [e['detail'] for f in found['failed'] if f['id'] == 'color-contrast' for e in f['elements']]
    passed[page] = 'color-contrast' in found['passed']
    print(page, '| color-contrast', 'passed' if passed[page] else 'not passed', details, '| notes:', found.get('notes'))
s.close()
if passed['/colour']:
    print('INCONCLUSIVE: the control passed')
    sys.exit(2)
if passed['/opacity'] or passed['/parent']:
    print('BUG: text painted at 2.1:1 through opacity passes color-contrast')
    sys.exit(1)
print('OK')
