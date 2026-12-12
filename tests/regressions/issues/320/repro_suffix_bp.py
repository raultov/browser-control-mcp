import http.server, json, subprocess, sys, threading

FILES = {
    '/x/late.js': (b"function lx() {\n  window.xran = true;\n  return 'x';\n}\n", 'text/javascript'),
    '/y/late.js': (b"function ly() {\n  window.yran = true;\n  return 'y';\n}\n", 'text/javascript'),
    '/blank.html': (b'<!doctype html><button id=x onclick=lx()>x</button><button id=y onclick=ly()>y</button>', 'text/html'),
}


class H(http.server.BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def do_GET(self):
        body, kind = FILES.get(self.path, (b'', 'text/plain'))
        self.send_response(200 if body else 404)
        self.send_header('Content-Type', kind)
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)


srv = http.server.ThreadingHTTPServer(('127.0.0.1', 0), H)
threading.Thread(target=srv.serve_forever, daemon=True).start()
base = 'http://127.0.0.1:%d' % srv.server_address[1]
p = subprocess.Popen(['target/release/browser-control-mcp', '--headless', '--tool-groups', 'debug', '--browser', 'chrome'],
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


def add(u):
    call('evaluate_js', {'expression': "await new Promise((r,j) => { const s = document.createElement('script'); s.src = '"
                         + u + "'; s.onload = r; s.onerror = j; document.head.append(s); }); 1"})


rpc('initialize', {'protocolVersion': '2025-06-18', 'capabilities': {}, 'clientInfo': {'name': 'r', 'version': '1'}})
p.stdin.write(json.dumps({'jsonrpc': '2.0', 'method': 'notifications/initialized'}) + '\n')
p.stdin.flush()
call('navigate', {'url': base + '/blank.html'})
print('set_breakpoint:', call('set_breakpoint', {'url': 'late.js', 'line_number': 1}).splitlines()[0])
add('/x/late.js')
print('click #x:', call('click_element', {'selector': '#x'}).splitlines()[0])
call('resume', {})
add('/y/late.js')
second = call('click_element', {'selector': '#y'}).splitlines()[0]
print('click #y:', second)
call('resume', {})
p.stdin.close()
p.kill()
if '/y/late.js' in second:
    print('BUG: the breakpoint also paused in the second script that loaded')
    sys.exit(1)
sys.exit(0)
