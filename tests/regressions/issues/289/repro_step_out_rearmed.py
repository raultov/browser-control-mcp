import sys, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
sys.path.insert(0, "tests/compare")
from mcp_client import Server

FILES = {
    "/st.html": (b'<!doctype html><title>ST</title><script src="/st.js"></script>', "text/html"),
    "/st.js": (b"function outer() {\n  window.r = 3;\n}\nfunction other() {\n  window.o = 1;\n}\n", "text/javascript"),
}


class H(BaseHTTPRequestHandler):
    def do_GET(self):
        body, kind = FILES.get(self.path, (b"", "text/plain"))
        self.send_response(200 if body else 404)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *a):
        pass


httpd = ThreadingHTTPServer(("127.0.0.1", 0), H)
threading.Thread(target=httpd.serve_forever, daemon=True).start()
base = "http://127.0.0.1:%d" % httpd.server_port
browser = sys.argv[1] if len(sys.argv) > 1 else "chrome"
keep_other = "--no-other" not in sys.argv
s = Server(["target/release/browser-control-mcp", "--headless", "--browser", browser, "--tool-groups", "debug"], timeout=60)
try:
    s.call("navigate", {"url": base + "/st.html"})
    s.call("set_breakpoint", {"url": base + "/st.js", "line_number": 1})
    if keep_other:
        # another breakpoint, in a function that never runs here
        s.call("set_breakpoint", {"url": base + "/st.js", "line_number": 4})
    s.call("evaluate_js", {"expression": "setTimeout(outer, 50); 0"})
    for _ in range(25):
        if not s.call("call_stack").is_error:
            break
        time.sleep(0.2)
    s.call("remove_breakpoint", {"breakpoint_id": "bp-1"})
    so = s.call("step_out")
    print("step_out:", so.short(120))
    ev = s.call("evaluate_js", {"expression": "1 + 1"})
    print("evaluate_js 1 + 1:", ev.short(200))
finally:
    s.close()
    httpd.shutdown()
if '"paused": false' in so.text and ev.is_error and "paused in the debugger" in ev.text:
    print("BUG: after step_out answered paused: false, the next evaluate_js paused")
    sys.exit(1)
