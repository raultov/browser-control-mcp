import http.server, json, subprocess, sys, threading

FILES = {
    '/': (b'<!doctype html><p>p</p>', 'text/html'),
    '/w.js': (b"postMessage('worker-ran')", 'text/javascript'),
}


class H(http.server.BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def do_GET(self):
        body, kind = FILES.get(self.path.split('?')[0], (b'', 'text/plain'))
        self.send_response(200 if body else 404)
        self.send_header('Content-Type', kind)
        self.send_header('Cache-Control', 'no-store')
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)


srv = http.server.ThreadingHTTPServer(('127.0.0.1', 0), H)
threading.Thread(target=srv.serve_forever, daemon=True).start()
base = 'http://127.0.0.1:%d' % srv.server_address[1]
browser = sys.argv[1] if len(sys.argv) > 1 else 'chrome'
p = subprocess.Popen(['target/release/browser-control-mcp', '--headless', '--tool-groups', 'network', '--browser', browser],
                     stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
n = 0


def rpc(method, params):
    global n
    n += 1
    p.stdin.write(json.dumps({'jsonrpc': '2.0', 'id': n, 'method': method, 'params': params}) + '\n')
    p.stdin.flush()
    while True:
        m = json.loads(p.stdout.readline())
        if m.get('id') == n:
            return m


def call(name, args):
    r = rpc('tools/call', {'name': name, 'arguments': args})['result']
    return ''.join(c.get('text', '') for c in r['content'])


rpc('initialize', {'protocolVersion': '2025-06-18', 'capabilities': {}, 'clientInfo': {'name': 'r', 'version': '1'}})
p.stdin.write(json.dumps({'jsonrpc': '2.0', 'method': 'notifications/initialized'}) + '\n')
p.stdin.flush()
call('navigate', {'url': base + '/'})
print(call('mock_route', {'url_pattern': '*/w.js*', 'resource_type': 'Script', 'abort': True}).splitlines()[0])
outcome = json.loads(call('evaluate_js', {'expression':
    "await new Promise(res => { const w = new Worker('/w.js?' + Date.now()); w.onmessage = e => res(e.data); "
    "w.onerror = () => res('failed'); setTimeout(() => res('timeout'), 3000); })"}))['value']
print('worker outcome:', outcome)
net = [l for l in call('get_network_logs', {'url_filter': '/w.js'}).splitlines() if '/w.js' in l]
print('get_network_logs:', net)
print('list_routes hits:', json.loads(call('list_routes', {}).split('\n', 1)[1])['routes'][0]['hits'])
p.stdin.close()
p.kill()
if outcome == 'worker-ran':
    print("BUG: a route with resource_type 'Script' did not apply to the worker's script, listed as [Script]")
    sys.exit(1)
