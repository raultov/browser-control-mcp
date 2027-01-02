"""evaluate_js sent as the page reaches a breakpoint: does it end at once, as the README says?
A timer of the page calls hit(), where the breakpoint is, every 350 ms. Each round: evaluate_js '1',
then, when the page is paused, resume. Stops at the first call that takes over 5 s.
usage: repro_eval_pause_race.py [chrome|firefox] [seconds]"""
import random, sys, time
from urllib.parse import urlencode
sys.path.insert(0, "tests/compare")
from mcp_client import Server
from siteserver import Site

browser = sys.argv[1] if len(sys.argv) > 1 else "chrome"
limit = float(sys.argv[2]) if len(sys.argv) > 2 else 280
html = "<title>t</title><script>\nfunction hit() {\n  return 1;\n}\nfunction next() { setTimeout(next, 350); hit(); }\n</script>"
site = Site()
url = site.url("/page?" + urlencode({"html": html}))
s = Server(["target/release/browser-control-mcp", "--headless", "--tool-groups", "debug", "--browser", browser])
calls = pauses = named = late = 0
start = time.time()
try:
    for tool, args in (("navigate", {"url": url}), ("set_breakpoint", {"url": url, "line_number": 2}),
                       ("evaluate_js", {"expression": "setTimeout(next, 200); 1"})):
        r = s.call(tool, args)
        assert not r.is_error, r.text
    while time.time() - start < limit and not late:
        r = s.call("evaluate_js", {"expression": "1"})
        calls += 1
        stack = s.call("call_stack")
        if r.ms > 5000:
            late += 1
            print(f"call {calls} took {r.ms} ms, isError={r.is_error}: {r.text.strip()}")
            print("call_stack right after it: reason", "breakpoint" if '"breakpoint"' in stack.text else stack.short(80))
        elif r.is_error:
            named += "paused in the debugger" in r.text
        if not stack.is_error:
            pauses += 1
            s.call("resume")
        time.sleep(random.random() * 0.02)
finally:
    s.close()
    site.stop()
print(f"{browser}: {calls} calls and {pauses} pauses in {time.time() - start:.0f} s; {named} calls named the pause at once, {late} waited 10 s")
print("BUG: evaluate_js met the breakpoint and waited 10 s without naming it" if late else "OK")
sys.exit(1 if late else 0)
