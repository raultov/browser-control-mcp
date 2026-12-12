import json, sys, threading, http.server
sys.path.insert(0, 'tests/compare')
from mcp_client import Server
class H(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200); self.send_header('Content-Type', 'text/html'); self.end_headers(); self.wfile.write(b'<p>g</p>')
    def log_message(self, *a): pass
servers = []
for _ in range(2):
    httpd = http.server.ThreadingHTTPServer(('127.0.0.1', 0), H)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    servers.append('http://127.0.0.1:%d/' % httpd.server_port)
READ = ("await new Promise(r => navigator.geolocation.getCurrentPosition(p => r([p.coords.latitude, p.coords.longitude]),"
        " e => r('err ' + e.code), {maximumAge: 0, timeout: 3000}))")
browser = sys.argv[1] if len(sys.argv) > 1 else 'chrome'
s = Server(['target/release/browser-control-mcp', '--headless', '--tool-groups', 'emulation', '--browser', browser])
try:
    a = json.loads(s.call('open_tab', {'url': servers[0]}).text)['tab_id']
    b = json.loads(s.call('open_tab', {'url': servers[1]}).text)['tab_id']
    s.call('emulate', {'tab_id': b, 'geolocation': {'latitude': -33.9, 'longitude': 151.2}})
    before = json.loads(s.call('evaluate_js', {'tab_id': b, 'expression': READ}).text)['value']
    reset = s.call('emulate', {'tab_id': a, 'reset': True})
    after = json.loads(s.call('evaluate_js', {'tab_id': b, 'expression': READ}).text)['value']
    print('tab %s position before: %s' % (b, before))
    print('emulate {tab_id: %s, reset: true}: isError=%s' % (a, reset.is_error))
    print('tab %s position after:  %s' % (b, after))
    if before == [-33.9, 151.2] and after != before:
        print("BUG: resetting one tab's emulation removed another tab's geolocation")
        sys.exit(1)
    print('OK')
finally:
    s.close()
