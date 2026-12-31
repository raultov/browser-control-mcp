"""SIGTERM to the server while open_instance launches a Firefox: is that Firefox left? (Linux: reads /proc)"""
import json, os, signal, sys, time, uuid
sys.path.insert(0, 'tests/compare')
from mcp_client import Server


def left(run):
    """The processes of the round `run`, told by a variable in their environment."""
    found = []
    for pid in filter(str.isdigit, os.listdir('/proc')):
        try:
            if ('QA_RUN=' + run).encode() in open('/proc/%s/environ' % pid, 'rb').read():
                if open('/proc/%s/stat' % pid).read().rsplit(')', 1)[1].split()[0] != 'Z':
                    found.append((int(pid), open('/proc/%s/cmdline' % pid).read().replace('\0', ' ')[:90]))
        except OSError:
            pass
    return found


for step in range(18):
    delay = 0.25 + 0.05 * step
    run = str(uuid.uuid4())
    s = Server(['target/release/browser-control-mcp', '--headless'], env={**os.environ, 'QA_RUN': run})
    s.proc.stdin.write(json.dumps({'jsonrpc': '2.0', 'id': 99, 'method': 'tools/call', 'params': {
        'name': 'open_instance', 'arguments': {'browser': 'firefox'}}}) + '\n')
    s.proc.stdin.flush()
    time.sleep(delay)
    began = time.time()
    os.kill(s.proc.pid, signal.SIGTERM)
    code = s.proc.wait(20)
    took = time.time() - began
    time.sleep(3)
    rest = left(run)
    if rest:
        time.sleep(12)
        rest = left(run)
    print('SIGTERM %.2f s after open_instance: the server exits with %s after %.1f s | processes left: %d %s'
          % (delay, code, took, len(rest), rest[:1]), flush=True)
    for pid, _ in rest:
        try:
            os.kill(pid, signal.SIGKILL)
        except OSError:
            pass
    if rest:
        print('BUG: the Firefox it was launching still runs 15 s after the server exited')
        sys.exit(1)
print('OK')
