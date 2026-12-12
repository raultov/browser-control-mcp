import sys, subprocess, time
sys.path.insert(0, 'tests/compare')
from mcp_client import Server
http = subprocess.Popen([sys.executable, '-m', 'http.server', '8851', '--bind', '127.0.0.1', '--directory', 'tests'],
                        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
time.sleep(1)
s = Server(['target/release/browser-control-mcp', '--headless', '--browser', 'firefox'], timeout=60)
bug = False
try:
    print('navigate:', s.call('navigate', {'url': 'http://127.0.0.1:8851/'}).short(120))
    code = "function performance() { return 1 }\ntypeof performance"
    tool = s.call('evaluate_js', {'expression': code})
    print('evaluate_js:', tool.is_error, tool.short(300))
    after = s.call('evaluate_js', {'expression': 'location.href'})
    print('after:', after.short(120))
    bug = tool.is_error and 'navigated' in tool.text
    print('BUG: false navigation reported' if bug else 'ok')
finally:
    s.close()
    http.kill()
sys.exit(1 if bug else 0)
