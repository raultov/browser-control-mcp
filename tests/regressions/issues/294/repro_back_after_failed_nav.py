import os, sys, socket, threading, json
from http.server import ThreadingHTTPServer, BaseHTTPRequestHandler
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "tests", "compare"))
from mcp_client import Server

class H(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def log_message(self, *a): pass
    def do_GET(self):
        body = b"<title>ok</title>ok"
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

httpd = ThreadingHTTPServer(("127.0.0.1", 0), H)
threading.Thread(target=httpd.serve_forever, daemon=True).start()
base = f"http://127.0.0.1:{httpd.server_address[1]}"
sock = socket.socket(); sock.bind(("127.0.0.1", 0)); closed = sock.getsockname()[1]; sock.close()  # nothing listens there

browser = sys.argv[1] if len(sys.argv) > 1 else "chrome"
s = Server(["target/release/browser-control-mcp", "--headless", "--browser", browser], timeout=60)
try:
    print("navigate ok:", s.call("navigate", {"url": base + "/page.html"}).short(80))
    print("navigate refused:", s.call("navigate", {"url": f"http://127.0.0.1:{closed}/"}).short(120))
    back = s.call("navigate", {"history": "back"})
    print("back:", back.is_error, back.short(200))
    where = s.call("evaluate_js", {"expression": "location.href"}).short(120)
    print("location:", where)
    ok = not back.is_error and "/page.html" in where
    if not ok:
        print("BUG: navigate history back after a failed navigation did not go back")
finally:
    s.close()
sys.exit(0 if ok else 1)
