import sys, threading
from http.server import ThreadingHTTPServer, BaseHTTPRequestHandler
sys.path.insert(0, "tests/compare")
from mcp_client import Server

PAGES = {
    "/a": '<button>Keep</button><button>Delete account</button>',
    "/b": '<button onclick="document.title=\'pressed Subscribe\'">Subscribe</button>'
          '<button onclick="document.title=\'pressed Unsubscribe\'">Unsubscribe</button>',
}


class H(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def do_GET(self):
        body = PAGES.get(self.path, "").encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


httpd = ThreadingHTTPServer(("127.0.0.1", 0), H)
threading.Thread(target=httpd.serve_forever, daemon=True).start()
base = f"http://127.0.0.1:{httpd.server_address[1]}"
args = ["target/release/browser-control-mcp", "--headless"] + sys.argv[1:]
s = Server(args, timeout=60)
try:
    s.call("navigate", {"url": base + "/a"})
    a = s.call("snapshot", {})
    line = [l for l in a.text.splitlines() if '"Delete account"' in l][0]
    ref = line.split("[ref=")[1].split("]")[0]
    print("ref of 'Delete account' on /a:", ref)
    s.call("navigate", {"url": base + "/b"})
    print(s.call("snapshot", {}).short(300))
    c = s.call("click_element", {"selector": ref})
    print("click_element with the /a ref after navigating:", c.is_error, c.short())
    t = s.call("evaluate_js", {"expression": "document.title"})
    print("document.title on /b:", t.short())
    bad = (not c.is_error) or "pressed" in t.text
    if bad:
        print("BUG: a ref taken before navigation clicked an element of the new page")
    sys.exit(1 if bad else 0)
finally:
    s.close()
