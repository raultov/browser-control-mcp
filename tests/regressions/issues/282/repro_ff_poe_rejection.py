import sys, subprocess, time, tempfile, os
sys.path.insert(0, 'tests/compare')
from mcp_client import Server
site = tempfile.mkdtemp()
with open(os.path.join(site, 'r.html'), 'w') as f:
    f.write('<title>R</title><script src="/r.js"></script>')
with open(os.path.join(site, 'r.js'), 'w') as f:
    f.write("window.rejected = () => { setTimeout(() => { Promise.reject(new Error('rejected-one')) }, 0); return 'r' };\n")
http = subprocess.Popen([sys.executable, '-m', 'http.server', '8853', '--bind', '127.0.0.1', '--directory', site],
                        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
time.sleep(1)
browser = sys.argv[1] if len(sys.argv) > 1 else 'firefox'
s = Server(['target/release/browser-control-mcp', '--headless', '--browser', browser, '--tool-groups', 'debug'], timeout=60)
paused = False
try:
    s.call('navigate', {'url': 'http://127.0.0.1:8853/r.html'})
    print('pause_on_exceptions:', s.call('pause_on_exceptions', {'state': 'uncaught'}).short(120))
    s.call('evaluate_js', {'expression': 'rejected()'})
    for _ in range(25):
        cs = s.call('call_stack', {})
        if not cs.is_error:
            paused = True
            print('call_stack:', cs.short(300))
            s.call('resume', {})
            break
        time.sleep(0.2)
    if not paused:
        print('call_stack after 5 s:', cs.short(120))
    print('paused on the unhandled rejection' if paused else 'BUG: no pause on the unhandled rejection')
finally:
    s.close()
    http.kill()
sys.exit(0 if paused else 1)
