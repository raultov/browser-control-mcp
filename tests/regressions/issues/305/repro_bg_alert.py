import json, sys, threading, http.server
sys.path.insert(0, 'tests/compare')
from mcp_client import Server
PAGE = b"""<!doctype html><button id=al onclick="alert('hi')">a</button>"""
class H(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200); self.send_header('Content-Type', 'text/html'); self.end_headers(); self.wfile.write(PAGE)
    def log_message(self, *a): pass
httpd = http.server.ThreadingHTTPServer(('127.0.0.1', 0), H)
threading.Thread(target=httpd.serve_forever, daemon=True).start()
url = 'http://127.0.0.1:%d/' % httpd.server_port
browser = sys.argv[1] if len(sys.argv) > 1 else 'chrome'
s = Server(['target/release/browser-control-mcp', '--headless', '--browser', browser])
try:
    a = json.loads(s.call('open_tab', {'url': url}).text)['tab_id']
    fg = s.call('click_element', {'tab_id': a, 'selector': '#al'})
    print('active tab:     %5d ms  %s' % (fg.ms, fg.short(120)))
    s.call('handle_dialog', {'tab_id': a, 'accept': True})
    s.call('open_tab', {'url': url + '?other'})  # tab a is now in the background
    bg = s.call('click_element', {'tab_id': a, 'selector': '#al'})
    print('background tab: %5d ms  %s' % (bg.ms, bg.short(120)))
    s.call('handle_dialog', {'tab_id': a, 'accept': True})
    if bg.ms >= 5000:
        print('BUG: a click opening an alert on a background tab took %d ms to answer' % bg.ms)
        sys.exit(1)
    print('OK')
finally:
    s.close()
