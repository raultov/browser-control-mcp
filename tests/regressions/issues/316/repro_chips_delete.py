import http.server, json, subprocess, sys, threading


class H(http.server.BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def do_GET(self):
        if self.path.startswith('/echo'):
            body = (self.headers.get('Cookie') or '').encode()
            self.send_response(200)
            self.send_header('Content-Type', 'text/plain')
            self.send_header('Cache-Control', 'no-store')
        else:
            body = b'<p>c</p>'
            self.send_response(200)
            self.send_header('Content-Type', 'text/html')
            self.send_header('Set-Cookie', 'chip=1; Path=/; Secure; SameSite=None; Partitioned')
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)


srv = http.server.ThreadingHTTPServer(('127.0.0.1', 0), H)
threading.Thread(target=srv.serve_forever, daemon=True).start()
base = 'http://127.0.0.1:%d/' % srv.server_address[1]
p = subprocess.Popen(['target/release/browser-control-mcp', '--headless', '--tool-groups', 'storage',
                      '--browser', sys.argv[1] if len(sys.argv) > 1 else 'chrome'],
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


def sent():
    r = call('evaluate_js', {'expression': "await (await fetch('/echo',{cache:'no-store'})).text()"})
    return json.loads(r)['value']


rpc('initialize', {'protocolVersion': '2025-06-18', 'capabilities': {}, 'clientInfo': {'name': 'r', 'version': '1'}})
p.stdin.write(json.dumps({'jsonrpc': '2.0', 'method': 'notifications/initialized'}) + '\n')
p.stdin.flush()
call('navigate', {'url': base + 'page.html'})
print('sent before delete:', repr(sent()))
print('delete reply:', call('cookies', {'action': 'delete', 'name': 'chip'}))
after = sent()
print('sent after delete:', repr(after))
print('get after delete:', call('cookies', {'action': 'get'}).splitlines()[0])
p.stdin.close()
p.wait(timeout=30)  # it closes its Chrome first; killed, it left it running
sys.exit(1 if 'chip=1' in after else 0)
