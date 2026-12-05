import json, re, sys, threading, time
from http.server import ThreadingHTTPServer, BaseHTTPRequestHandler
sys.path.insert(0, "tests/compare")
from mcp_client import Server

PAGES = {
    "/i1": '<label data-qa=top for=nope1 onclick="document.title=\'page-label\'">Ghost</label>'
           '<input id=dup><input id=dup><iframe id=fr src=/f width=300 height=100></iframe>',
    "/f": '<label data-qa=inner for=nope2 onclick="parent.document.title=\'frame-label\'">FrameGhost</label>'
          '<input id=d2><input id=d2>',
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
s = Server(["target/release/browser-control-mcp", "--headless"], timeout=60)
bad = False
try:
    s.call("navigate", {"url": base + "/i1"})
    inner = None
    for _ in range(40):
        r = s.call("get_issues", {"include_details": True})
        for issue in json.loads(r.text).get("issues", []):
            for e in issue.get("elements", []):
                if 'data-qa="inner"' in e["snippet"]:
                    inner = e
        if inner:
            break
        time.sleep(0.25)
    print("get_issues lists the iframe's label as:", inner)
    if not inner:
        print("the iframe's label is not listed")
        sys.exit(2)
    for arg in (inner["ref"], inner["selector"]):
        s.call("evaluate_js", {"expression": "document.title=''"})
        c = s.call("click_element", {"selector": arg})
        t = json.loads(s.call("evaluate_js", {"expression": "document.title"}).text)["value"]
        print(f"click_element {arg!r}: isError={c.is_error} {c.short(120)!r} -> document.title={t!r}")
        if not c.is_error and t != "frame-label":
            bad = True
    if bad:
        print("BUG: the locator get_issues gives for the iframe's label pressed another element")
finally:
    s.close()
sys.exit(1 if bad else 0)
