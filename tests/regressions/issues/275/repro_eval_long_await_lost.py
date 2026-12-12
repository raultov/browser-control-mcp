import sys, json, time
sys.path.insert(0, 'tests/compare')
from mcp_client import Server

s = Server(['target/release/browser-control-mcp', '--headless'] + sys.argv[1:], timeout=60)

def send(rid, expression, **extra):
    args = dict(expression=expression, **extra)
    s.proc.stdin.write(json.dumps({'jsonrpc': '2.0', 'id': rid, 'method': 'tools/call',
                                   'params': {'name': 'evaluate_js', 'arguments': args}}) + '\n')
    s.proc.stdin.flush()

try:
    s.call('evaluate_js', {'expression': '1'})
    start = time.time()
    send(1001, "await new Promise(r => setTimeout(() => r('done'), 12000))", timeout_ms=20000)
    time.sleep(1)
    send(1002, '({q: 1})')
    replies = {}
    while len(replies) < 2:
        line = s.readline(start + 40)
        if not line:
            break
        msg = json.loads(line)
        if msg.get('id') in (1001, 1002):
            replies[msg['id']] = msg
            text = ''.join(c.get('text', '') for c in msg.get('result', {}).get('content', []))
            print('reply %d after %.1f s:' % (msg['id'], time.time() - start), text.replace('\n', ' ')[:200])
    long_text = json.dumps(replies.get(1001, {}))
    if replies.get(1001, {}).get('result', {}).get('isError') or 'done' not in long_text:
        print('BUG: the long evaluate_js lost its value after a quick evaluate_js ran meanwhile')
        sys.exit(1)
finally:
    s.close()
