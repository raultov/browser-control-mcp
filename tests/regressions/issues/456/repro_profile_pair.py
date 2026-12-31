"""Two profile_page_performance calls sent at once to one tab."""
import json, sys, time
sys.path.insert(0, 'tests/compare')
from mcp_client import Server

s = Server(['target/release/browser-control-mcp', '--headless', '--tool-groups', 'perf'], timeout=60)
s.call('navigate', {'url': 'about:blank'})
control = s.call('profile_page_performance', {'duration_ms': 1000})
print('alone:', 'isError' if control.is_error else 'ok', control.ms, 'ms')
if control.is_error:
    print('INCONCLUSIVE')
    sys.exit(2)
lost = 0
for n in range(3):
    ids = [9000 + 2 * n, 9001 + 2 * n]
    began = time.time()
    for i in ids:
        s.proc.stdin.write(json.dumps({'jsonrpc': '2.0', 'id': i, 'method': 'tools/call', 'params': {
            'name': 'profile_page_performance', 'arguments': {'duration_ms': 1000}}}) + '\n')
    s.proc.stdin.flush()
    ok = 0
    while ids:
        line = s.readline(began + 60)
        if not line:
            break
        msg = json.loads(line)
        if msg.get('id') not in ids:
            continue
        ids.remove(msg['id'])
        result = msg.get('result', {})
        failed = 'error' in msg or bool(result.get('isError'))
        ok += not failed
        text = ' '.join(c.get('text', '') for c in result.get('content', []))
        print('round', n + 1, 'after %.2f s:' % (time.time() - began), text[:170].replace('\n', ' ') if failed else 'ok')
    lost += ok == 0
    began = time.time()
    while s.call('profile_page_performance', {'duration_ms': 500}).is_error and time.time() - began < 30:
        time.sleep(0.2)
    print('   the tab can be profiled again after %.1f s' % (time.time() - began))
s.close()
if lost:
    print('BUG: both calls failed in %d of 3 rounds: the trace that ran lost its result' % lost)
    sys.exit(1)
print('OK: at least one call of each round gave its result')
