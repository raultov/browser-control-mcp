import sys, threading, http.server
sys.path.insert(0, 'tests/compare')
from mcp_client import Server
PAGE = b"""<!doctype html><title>Dlg</title>
<select id=s onchange="window.r1=confirm('sel?');document.title='sel:'+window.r1"><option>a</option><option>b</option></select>
<input id=k onkeydown="if(event.key==='Enter'){alert('key')}">"""
class H(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200); self.send_header('Content-Type', 'text/html'); self.end_headers(); self.wfile.write(PAGE)
    def log_message(self, *a): pass
httpd = http.server.HTTPServer(('127.0.0.1', 0), H)
threading.Thread(target=httpd.serve_forever, daemon=True).start()
browser = sys.argv[1] if len(sys.argv) > 1 else 'chrome'
s = Server(['target/release/browser-control-mcp', '--headless', '--browser', browser])
try:
    s.call('navigate', {'url': 'http://127.0.0.1:%d/' % httpd.server_port})
    key = s.call('press_key', {'selector': '#k', 'key': 'Enter'})
    print('press_key  isError=%s: %s' % (key.is_error, key.short(200)))
    s.call('handle_dialog', {'accept': True})
    fill = s.call('fill_input', {'selector': '#s', 'text': 'b'})
    print('fill_input isError=%s: %s' % (fill.is_error, fill.short(300)))
    s.call('handle_dialog', {'accept': True})
    state = s.call('evaluate_js', {'expression': "[document.getElementById('s').value, document.title]"})
    print('page after accepting:', state.short())
    if fill.is_error and 'sel:true' in state.text:
        print('BUG: fill_input reports an error for a selection that happened (it opened a dialog)')
        sys.exit(1)
    print('OK')
finally:
    s.close()
