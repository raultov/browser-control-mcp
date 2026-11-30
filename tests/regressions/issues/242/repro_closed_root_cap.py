"""snapshot on Chrome: buttons inside closed shadow roots are listed only for
the first 200 closed roots of a page of a few hundred elements."""
import re, sys, threading
sys.path.insert(0, 'tests/compare')
from http.server import ThreadingHTTPServer, BaseHTTPRequestHandler
from mcp_client import Server

N = int(sys.argv[1]) if len(sys.argv) > 1 else 210
PAGE = ("<!doctype html><title>closed</title><div id='many'></div><script>"
        "for(let i=1;i<=%d;i++){const s=document.createElement('span'); many.appendChild(s);"
        "const r=s.attachShadow({mode:'closed'}); r.innerHTML='<button>Item '+i+'</button>';}"
        "</script>" % N).encode()


class H(BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.send_header('Content-Type', 'text/html')
        self.send_header('Content-Length', str(len(PAGE)))
        self.end_headers()
        self.wfile.write(PAGE)

    def log_message(self, *a):
        pass


httpd = ThreadingHTTPServer(('127.0.0.1', 0), H)
threading.Thread(target=httpd.serve_forever, daemon=True).start()
s = Server(['target/release/browser-control-mcp', '--headless'])
s.call('navigate', {'url': 'http://127.0.0.1:%d/' % httpd.server_address[1]})
snap = s.call('snapshot', {}).text
count = s.call('evaluate_js', {'expression': 'document.getElementsByTagName("*").length'}).short(80)
s.close()
items = sorted(int(n) for n in re.findall(r'button "Item (\d+)"', snap))
print('elements in the page:', count)
print('closed roots:', N, '| buttons listed:', len(items), '| last:', items[-1] if items else None)
if len(items) < N:
    print('BUG: %d of %d closed-root buttons missing from the snapshot' % (N - len(items), N))
    sys.exit(1)
print('OK')
