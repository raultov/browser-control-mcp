"""emulate calls sent at once to one Chrome tab, each setting only user_agent:
the page should end on the user agent of the last call sent (and the last
reply's report), as when the same calls are sent one by one."""
import json, re, select, sys, time

sys.path.insert(0, "tests/compare")
from mcp_client import Server

N = int(sys.argv[1]) if len(sys.argv) > 1 else 10
s = Server(["target/release/browser-control-mcp", "--headless", "--tool-groups", "emulation"])
bad = 0
try:
    s.call("navigate", {"url": "data:text/html,<p>x</p>"})
    for rnd in range(3):
        for k in range(1, N + 1):
            s.proc.stdin.write(json.dumps({"jsonrpc": "2.0", "id": 1000 * (rnd + 1) + k, "method": "tools/call",
                                           "params": {"name": "emulate", "arguments": {"user_agent": f"QA-UA-{rnd}-{k}"}}}) + "\n")
        s.proc.stdin.flush()
        order, t0 = [], time.time()
        while len(order) < N and time.time() - t0 < 60:
            if select.select([s.proc.stdout], [], [], 1)[0]:
                m = json.loads(s.proc.stdout.readline())
                if m.get("id", 0) >= 1000:
                    txt = "".join(b.get("text", "") for b in m.get("result", {}).get("content", []))
                    ua = re.search(r"QA-UA-\d+-\d+", txt)
                    order.append((m["id"] % 1000, bool(m.get("result", {}).get("isError")), ua.group(0) if ua else None))
        page = json.loads(s.call("evaluate_js", {"expression": "navigator.userAgent"}).text)["value"]
        want = f"QA-UA-{rnd}-{N}"
        print(f"round {rnd}: last reply {order[-1] if order else None}; page userAgent={page!r} "
              f"{'ok' if page == want else 'WRONG, expected ' + want}")
        bad += page != want
finally:
    s.close()
print(f"WRONG in {bad} of 3 rounds" if bad else "ALL OK")
sys.exit(1 if bad else 0)
