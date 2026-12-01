import sys, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
sys.path.insert(0, "tests/compare")
from mcp_client import Server

FILES = {"/": b"<!doctype html><object data=/obj.html type=text/html></object>",
         "/obj.html": b"<!doctype html><p>x"}
served = []


class H(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def do_GET(self):
        served.append(self.path)
        body = FILES.get(self.path, b"")
        self.send_response(200 if body else 404)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


httpd = ThreadingHTTPServer(("127.0.0.1", 0), H)
threading.Thread(target=httpd.serve_forever, daemon=True).start()
s = Server(["target/release/browser-control-mcp", "--headless", "--browser", "firefox"])
try:
    s.call("navigate", {"url": f"http://127.0.0.1:{httpd.server_address[1]}/"})
    time.sleep(6)
    print("loaded in page:", s.call("evaluate_js", {"expression": "document.querySelector('object').contentDocument.body.textContent"}).short())
    text = s.call("get_network_logs", {"url_filter": "/obj.html"}).text
finally:
    s.close()
print("served:", served)
print(text)
if "/obj.html" in served and "pending" in text:
    print("BUG: the <object> document was answered 200 but is listed as pending")
    sys.exit(1)
