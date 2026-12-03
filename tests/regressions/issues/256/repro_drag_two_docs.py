import sys, threading
sys.path.insert(0, 'tests/compare')
from mcp_client import Server
from http.server import ThreadingHTTPServer, BaseHTTPRequestHandler
PAGE = ("<iframe id=fr srcdoc=\"<div id=x draggable=true style='width:60px;height:30px'>X</div>"
        "<script>window.ev=[];for(const t of ['mousedown','dragstart'])addEventListener(t,e=>ev.push(t),true)</script>\"></iframe>"
        "<div id=dst style='width:160px;height:80px;background:#afa'>D</div>")
class H(BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def do_GET(self):
        b = PAGE.encode()
        self.send_response(200); self.send_header('Content-Type', 'text/html')
        self.send_header('Content-Length', str(len(b))); self.end_headers(); self.wfile.write(b)
srv = ThreadingHTTPServer(('127.0.0.1', 0), H)
threading.Thread(target=srv.serve_forever, daemon=True).start()
browser = sys.argv[1] if len(sys.argv) > 1 else 'chrome'
s = Server(['target/release/browser-control-mcp', '--headless', '--browser', browser])
try:
    s.call('navigate', {'url': 'http://127.0.0.1:%d/d.html' % srv.server_port}, timeout=60)
    r = s.call('drag', {'from': '#fr >>> #x', 'to': '#dst'}, timeout=60)
    print('drag:', 'isError =', r.is_error, '|', r.short(300))
    e = s.call('evaluate_js', {'expression': 'fr.contentWindow.ev'}, timeout=30)
    print('iframe events:', e.short(300))
    if not r.is_error:
        print('BUG: drag accepted selectors of two documents (same-origin iframe and top page)')
        sys.exit(1)
    print('OK')
finally:
    s.close(); srv.shutdown()
