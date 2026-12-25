import http.server, json, subprocess, sys, threading

# Each element declares a shorthand in one rule and one of its longhands in another.
PAIRS = [('margin', 'margin-top'), ('border-color', 'border-top-color'), ('inset', 'top'),
         ('gap', 'row-gap'), ('font', 'line-height')]
CSS = ('div.k{margin-top:40px;border-top-color:red;top:3px;row-gap:5px;line-height:30px}'
       '#p0{margin:0}#p1{border-color:blue}#p2{position:relative;inset:0}#p3{display:grid;gap:0}#p4{font:12px serif}')
PAGE = ('<!doctype html><style>%s</style>' % CSS + ''.join('<div class=k id=p%d>%d</div>' % (i, i) for i in range(5))).encode()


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
p = subprocess.Popen(['target/release/browser-control-mcp', '--headless',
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


rpc('initialize', {'protocolVersion': '2025-06-18', 'capabilities': {}, 'clientInfo': {'name': 'r', 'version': '1'}})
p.stdin.write(json.dumps({'jsonrpc': '2.0', 'method': 'notifications/initialized'}) + '\n')
p.stdin.flush()
call('navigate', {'url': base})
missing = []
for i, (short, long) in enumerate(PAIRS):
    text = call('get_css_styles', {'selector': '#p%d' % i})
    noted = any("'%s'" % short in l and "'%s'" % long in l for l in text.splitlines() if l.startswith('Note'))
    print('%s + %s declared: note %s' % (short, long, 'present' if noted else 'MISSING'))
    if not noted:
        missing.append(short)
p.stdin.close()
p.wait(timeout=30)  # it closes its Chrome first; killed, it left it running
if missing:
    print('BUG: no shorthand note for ' + ', '.join(missing))
    sys.exit(1)
