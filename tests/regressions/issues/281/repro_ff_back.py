import sys, subprocess, time, tempfile, os
sys.path.insert(0, 'tests/compare')
from mcp_client import Server
site = tempfile.mkdtemp()
for name in ('a', 'b'):
    with open(os.path.join(site, name + '.html'), 'w') as f:
        f.write('<title>%s</title>%s' % (name.upper(), name))
http = subprocess.Popen([sys.executable, '-m', 'http.server', '8852', '--bind', '127.0.0.1', '--directory', site],
                        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
time.sleep(1)
browser = sys.argv[1] if len(sys.argv) > 1 else 'firefox'
s = Server(['target/release/browser-control-mcp', '--headless', '--browser', browser], timeout=60)
bug = False
try:
    s.call('navigate', {'url': 'http://127.0.0.1:8852/a.html'})
    s.call('navigate', {'url': 'http://127.0.0.1:8852/b.html'})
    r = s.call('evaluate_js', {'expression': 'setTimeout(() => history.back(), 300); await new Promise(() => {})'})
    print('evaluate_js:', r.is_error, '%d ms' % r.ms, r.short(200))
    print('now at:', s.call('evaluate_js', {'expression': 'location.pathname'}).short(80))
    bug = 'navigated' not in r.text
    print('BUG: no navigation reported' if bug else 'ok')
finally:
    s.close()
    http.kill()
sys.exit(1 if bug else 0)
