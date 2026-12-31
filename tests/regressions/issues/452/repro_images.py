"""The same 2000 px file in the same 300 px box: through src, and through srcset with a width."""
import json, struct, sys, threading, zlib
sys.path.insert(0, 'tests/compare')
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from mcp_client import Server


def chunk(kind, data):
    return struct.pack('>I', len(data)) + kind + data + struct.pack('>I', zlib.crc32(kind + data))


N = 2000
PNG = (b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', N, N, 8, 2, 0, 0, 0)) +
       chunk(b'IDAT', zlib.compress((b'\0' + b'\x20\x60\xa0' * N) * N)) + chunk(b'IEND', b''))
PAGES = {'/src': 'src="/2000.png"', '/srcset': 'srcset="/2000.png 2000w" sizes="300px"'}


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        kind, body = 'image/png', PNG
        if self.path in PAGES:
            kind = 'text/html'
            body = ('<!doctype html><title>t</title><img id=i width=300 height=300 %s>' % PAGES[self.path]).encode()
        self.send_response(200)
        self.send_header('Content-Type', kind)
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass


web = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
web.daemon_threads = True
threading.Thread(target=web.serve_forever, daemon=True).start()
s = Server(['target/release/browser-control-mcp', '--headless', '--tool-groups', 'perf'], timeout=60)
listed = {}
for page in PAGES:
    s.call('navigate', {'url': 'http://127.0.0.1:%d%s' % (web.server_port, page)})
    seen = s.call('evaluate_js', {'expression': "await i.decode(); [i.currentSrc.split('/').pop(), i.offsetWidth, i.offsetHeight, devicePixelRatio]"})
    r = s.call('profile_page_performance', {'duration_ms': 500, 'insights': True})
    images = json.loads(r.text)['insights']['images']
    listed[page] = any(i['oversized'] for i in images)
    print(page, 'file, box, DPR:', json.loads(seen.text)['value'], '| insights.images:', json.dumps(images))
s.close()
if listed['/src'] and not listed['/srcset']:
    print('BUG: the oversized file is listed through src and not through srcset')
    sys.exit(1)
print('OK' if listed['/src'] else 'INCONCLUSIVE')
sys.exit(0 if listed['/src'] else 2)
