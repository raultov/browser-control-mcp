import sys, time
sys.path.insert(0, "tests/compare")
from mcp_client import Server
from siteserver import Site

TAG = "[ContentSecurityPolicyIssue]"
browser = sys.argv[1] if len(sys.argv) > 1 else "firefox"
site = Site()
s = Server(["target/release/browser-control-mcp", "--headless", "--browser", browser], timeout=60)
try:
    s.call("navigate", {"url": site.url("/csp")})
    for _ in range(25):
        before = s.call("get_issues", {})
        if TAG in before.text:
            break
        time.sleep(0.2)
    s.call("get_console_logs", {"clear": True})
    after = s.call("get_issues", {})
finally:
    s.close()
    site.stop()
print("get_issues before console clear:", before.short(200))
print("get_issues after console clear:", after.short(200))
if TAG in before.text and TAG not in after.text:
    print("BUG: get_console_logs clear removed the issue get_issues had listed")
    sys.exit(1)
