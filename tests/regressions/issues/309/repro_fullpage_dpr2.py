import base64, struct, sys, threading, http.server
sys.path.insert(0, 'tests/compare')
from mcp_client import Server
PAGE = (b'<!doctype html><html><body style="margin:0"><div style="height:100px;background:#0f0">TOP</div>'
        b'<div style="height:8850px;background:#fff"></div><div style="height:100px;background:#f00">END</div></body></html>')
class H(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200); self.send_header('Content-Type', 'text/html'); self.end_headers(); self.wfile.write(PAGE)
    def log_message(self, *a): pass
httpd = http.server.ThreadingHTTPServer(('127.0.0.1', 0), H)
threading.Thread(target=httpd.serve_forever, daemon=True).start()
browser = sys.argv[1] if len(sys.argv) > 1 else 'chrome'
s = Server(['target/release/browser-control-mcp', '--headless', '--tool-groups', 'emulation', '--browser', browser])
try:
    s.call('emulate', {'width': 800, 'height': 600, 'device_scale_factor': 2})
    s.call('navigate', {'url': 'http://127.0.0.1:%d/' % httpd.server_port})
    msg = s.request('tools/call', {'name': 'capture_screenshot', 'arguments': {'full_page': True}}, 120)
    content = msg['result']['content']
    texts = [b['text'] for b in content if b['type'] == 'text']
    png = base64.b64decode([b['data'] for b in content if b['type'] == 'image'][0])
    width, height = struct.unpack('>II', png[16:24])
    print('image %dx%d, text notes: %r' % (width, height, texts))
    if max(width, height) > 16384 and not texts:
        print('BUG: full_page image is over 16 384 px on a side, with no note')
        sys.exit(1)
    print('OK')
finally:
    s.close()
