import http.server, json, subprocess, sys, threading

PAGE = b"<!doctype html><script>document.cookie='c1=old; path=/'</script><p>x</p>"


class H(http.server.BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def do_GET(self):
        self.send_response(200)
        self.send_header('Content-Type', 'text/html')
        self.send_header('Content-Length', str(len(PAGE)))
        self.end_headers()
        self.wfile.write(PAGE)


srv = http.server.ThreadingHTTPServer(('127.0.0.1', 0), H)
threading.Thread(target=srv.serve_forever, daemon=True).start()
base = 'http://127.0.0.1:%d/' % srv.server_address[1]
p = subprocess.Popen(['target/release/browser-control-mcp', '--headless', '--tool-groups', 'storage',
                      '--browser', sys.argv[1] if len(sys.argv) > 1 else 'firefox'],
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
call('navigate', {'url': base})
print(call('cookies', {'action': 'set', 'name': 'c1', 'value': 'new'}))
cookie = json.loads(call('evaluate_js', {'expression': 'document.cookie'}))['value']
print('document.cookie after set:', repr(cookie))
print(call('cookies', {'action': 'get', 'show_values': True}).splitlines()[0])
p.stdin.close()
p.wait(timeout=30)  # it closes its Firefox first; killed, it left it running
sys.exit(0 if cookie == 'c1=new' else 1)
