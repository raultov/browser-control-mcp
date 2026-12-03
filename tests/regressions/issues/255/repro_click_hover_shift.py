import sys, threading, json, time
sys.path.insert(0, 'tests/compare')
from mcp_client import Server
from http.server import ThreadingHTTPServer, BaseHTTPRequestHandler
# A menu that opens on :hover and pushes the buttons below it down by 40 px.
PAGE = b"""<style>.menu .sub{display:none;height:40px}.menu:hover .sub{display:block}</style>
<div class=menu><button id=acc>Account</button><div class=sub>Settings</div></div>
<button id=target onclick="hits.push('target')">Target</button>
<button id=other onclick="hits.push('other')" style="display:block;height:40px">Other</button>
<script>window.hits=[]</script>"""
class H(BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def do_GET(self):
        self.send_response(200); self.send_header('Content-Type', 'text/html')
        self.send_header('Content-Length', str(len(PAGE))); self.end_headers(); self.wfile.write(PAGE)
srv = ThreadingHTTPServer(('127.0.0.1', 0), H)
threading.Thread(target=srv.serve_forever, daemon=True).start()
browser = sys.argv[1] if len(sys.argv) > 1 else 'firefox'
s = Server(['target/release/browser-control-mcp', '--headless', '--browser', browser])
try:
    s.call('navigate', {'url': 'http://127.0.0.1:%d/m.html' % srv.server_port}, timeout=90)
    # The mouse now rests on the menu, so it is open.
    r0 = s.call('click_element', {'selector': '#acc'}, timeout=60)
    print('click #acc:', r0.short(150))
    r = s.call('click_element', {'selector': '#target'}, timeout=60)
    print('click #target:', 'isError =', r.is_error, '|', r.short(200))
    time.sleep(0.5)
    v = json.loads(s.call('evaluate_js', {'expression': 'hits'}, timeout=30).text).get('value')
    print('elements the page saw clicked:', v)
    if not r.is_error and v != ['target']:
        print('BUG: click_element reported clicking #target, but the click reached %s' % v)
        sys.exit(1)
    print('OK')
finally:
    s.close(); srv.shutdown()
