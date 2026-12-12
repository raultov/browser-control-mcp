import sys, subprocess, time, tempfile, os
sys.path.insert(0, 'tests/compare')
from mcp_client import Server
site = tempfile.mkdtemp()
with open(os.path.join(site, 's.html'), 'w') as f:
    f.write('<title>S</title><script src="/s.js"></script>')
with open(os.path.join(site, 's.js'), 'w') as f:
    f.write("function outer() {\n  const a = 1;\n  window.result = a + 2;\n}\n")
http = subprocess.Popen([sys.executable, '-m', 'http.server', '8854', '--bind', '127.0.0.1', '--directory', site],
                        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
time.sleep(1)
browser = sys.argv[1] if len(sys.argv) > 1 else 'firefox'
s = Server(['target/release/browser-control-mcp', '--headless', '--browser', browser, '--tool-groups', 'debug'], timeout=60)
bug = False
try:
    s.call('navigate', {'url': 'http://127.0.0.1:8854/s.html'})
    time.sleep(0.5)
    bp = s.call('set_breakpoint', {'url': 'http://127.0.0.1:8854/s.js', 'line_number': 1})
    print('set_breakpoint:', bp.short(160))
    s.call('evaluate_js', {'expression': 'setTimeout(outer, 50); 0'})
    for _ in range(25):
        cs = s.call('call_stack', {})
        if not cs.is_error:
            break
        time.sleep(0.2)
    print('call_stack:', cs.short(200))
    s.call('remove_breakpoint', {'breakpoint_id': 'bp-1'})
    so = s.call('step_out', {})
    print('step_out:', so.short(200))
    print('call_stack:', s.call('call_stack', {}).short(120))
    r = s.call('evaluate_js', {'expression': 'window.result'})
    print('evaluate_js window.result:', r.is_error, r.short(250))
    bug = r.is_error and 'paused' in r.text
    print('BUG: evaluate_js paused after step_out answered paused false' if bug else 'ok')
finally:
    s.close()
    http.kill()
sys.exit(1 if bug else 0)
