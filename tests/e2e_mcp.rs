//! End-to-end smoke (specs 10 §4): drives the built binary over stdio MCP
//! against real browsers. Ignored in `make check`; `tests/run_all_e2e.sh`
//! runs it with `--ignored`. Pages are served on 127.0.0.1 by the test.
//!
//! Environment: `BCM_E2E_ARGS` (extra server arguments, space separated),
//! `BCM_E2E_BIN` (binary path, default `target/debug/browser-control-mcp`),
//! `BCM_E2E_ATTACH_CHROME` / `BCM_E2E_ATTACH_FIREFOX` (server arguments that
//! attach to a browser started by `tests/chrome.sh` / `tests/firefox.sh`;
//! the attach suites SKIP when unset).

// One cfg(test) module: clippy then treats the helpers as test code
// (unwrap/expect allowed), as in unit tests.
#[cfg(test)]
mod e2e {
    use serde_json::{Value, json};
    use std::time::Duration;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::process::{Child, ChildStdin, ChildStdout, Command};

    const INDEX: &str = r#"<!doctype html><html><body>
    <button id="go" onclick="window.__clicked=(window.__clicked||0)+1">go</button>
    <button id="hit" onclick="appTarget(3)">hit</button>
    <button id="ask" onclick="window.__answer = confirm('Sure?')">ask</button>
    <label><input type="checkbox" id="cb"> agree</label>
    <div id="hov" onmouseover="window.__hovered = true">hover me</div>
    <input id="pk" onkeydown="window.__keys = (window.__keys || '') + event.key + (event.ctrlKey ? '^' : '') + ';'">
    <button id="dbl" ondblclick="window.__dbl = (window.__dbl || 0) + 1" oncontextmenu="window.__ctx = true; return false">dbl</button>
    <input type="file" id="up" onchange="window.__up = this.files[0].name + ':' + this.files[0].size">
    <my-widget></my-widget><iframe id="fr" src="/frame.html" width="300" height="80"></iframe><iframe id="fr2" src="/frame.html" width="300" height="80"></iframe>
    <script>customElements.define('my-widget', class extends HTMLElement { connectedCallback() {
      const root = this.attachShadow({mode: 'open'}); root.innerHTML = '<button id="sb">shadow</button>';
      root.getElementById('sb').onclick = () => { window.__pierced = (window.__pierced || '') + 'shadow;'; }; } });</script>
    <input id="q" value="old"><div id="marker">needle-marker</div>
    <label style="position:relative;display:inline-block;width:60px;height:24px"><input type="checkbox" id="sw" style="position:absolute;left:0;top:0;width:60px;height:24px;margin:0"><span style="position:absolute;inset:0;background:#ccc"></span></label>
    <div style="position:relative;display:inline-block"><button id="covered">covered</button><div style="position:absolute;inset:0;background:#fff"></div></div>
    <div id="shot" style="width:123px;height:45px;background:#c00">shot</div>
    <button id="arm" onclick="setTimeout(() => { const b = document.createElement('button'); b.id = 'appear'; b.textContent = 'appear'; b.onclick = () => window.__late = (window.__late || 0) + 1; document.getElementById('arm').after(b); document.getElementById('soon').disabled = false; }, 700)">arm</button>
    <input id="vdate" type="date"><input id="vtime" type="time"><input id="vrange" type="range" min="0" max="100" step="5"><input id="vcolor" type="color">
    <button id="soon" disabled onclick="window.__late = (window.__late || 0) + 1">soon</button><button id="never" disabled onclick="window.__never = 1">never</button>
    <div id="custom" role="textbox" tabindex="0" aria-label="custom editor">old</div>
    <script>(() => { const ed = document.getElementById('custom'); let model = 'old', all = false; window.__custom = model;
      ed.addEventListener('keydown', e => { const mod = e.ctrlKey || e.metaKey;
        if (mod && e.key === 'a') all = true; else if (mod && (e.key === 'End' || e.key === 'ArrowDown')) all = false;
        else if (e.key === 'Backspace') { model = all ? '' : model.slice(0, -1); all = false; }
        else if (e.key.length === 1 && !mod) { model = all ? e.key : model + e.key; all = false; } else return;
        e.preventDefault(); ed.textContent = model; window.__custom = model; }); })();</script>
    <input role="combobox" aria-label="Movie" value="The Godfather"><button role="combobox" aria-label="Food">Blueberry</button>
    <span role="spinbutton" aria-label="Month" aria-valuenow="10" aria-valuetext="October" tabindex="0">10</span><div role="slider" aria-label="Volume" aria-valuenow="30" tabindex="0">|</div>
    <input id="app" value="draft"><input id="appn" type="number" value="12">
    <div id="card" style="cursor:pointer" onclick="window.__card = true"><a href="/card">card-link</a> <button id="card-btn">card-button</button></div>
    <div id="plaincard" style="cursor:pointer" onclick="window.__plain = true">plain card text</div>
    <style>.row .tool { opacity: 0; pointer-events: none; } .row:hover .tool { opacity: 1; pointer-events: auto; }</style>
    <div class="row" style="padding:8px">a message <button class="tool" id="more" onclick="window.__more = (window.__more || 0) + 1">More</button></div>
    <div id="rich" contenteditable="true">old-rich</div>
    <script>(() => { const ed = document.getElementById('rich'); let model = 'old-rich'; window.__rich = model;
      // Like CodeMirror 6 on Firefox: the editor puts its caret back at the start once focused.
      ed.addEventListener('focus', () => setTimeout(() => { const r = document.createRange(); r.setStart(ed.firstChild || ed, 0); r.collapse(true); getSelection().removeAllRanges(); getSelection().addRange(r); }, 0));
      const at = (node, off) => node === ed ? (off === 0 ? 0 : model.length) : off;
      const render = caret => { ed.textContent = model; window.__rich = model; const r = document.createRange();
        r.setStart(ed.firstChild || ed, ed.firstChild ? caret : 0); r.collapse(true); getSelection().removeAllRanges(); getSelection().addRange(r); };
      ed.addEventListener('beforeinput', e => { e.preventDefault(); const r = getSelection().rangeCount ? getSelection().getRangeAt(0) : null;
        let start = model.length, end = model.length;
        if (r && ed.contains(r.startContainer)) { start = at(r.startContainer, r.startOffset); end = at(r.endContainer, r.endOffset); }
        if (e.inputType.startsWith('delete') && start === end) start = Math.max(0, start - 1);
        const data = e.inputType === 'insertText' ? (e.data || '') : '';
        model = model.slice(0, start) + data + model.slice(end); render(start + data.length); }); })();</script>
    <button id="late" onclick="fetch('/api?late').then(r => r.text()).then(t => { document.getElementById('lateout').textContent = 'late:' + t; })">late</button><div id="lateout"></div>
    <table id="lay"><tr><td><a href="/lay">lay-link</a></td><td>lay-text</td></tr></table>
    <table id="dat"><tr><th>Name</th></tr><tr><td><a href="/dat">dat-link</a></td></tr><tr><td>dat-text <b>bold</b></td></tr></table>
    <script>console.log("hello from e2e", {n: 1});</script><script>throw new Error("boom-e2e");</script><script src="/app.js"></script></body></html>"#;
    const FRAME: &str = r#"<!doctype html><html><body>
    <button id="fb" onclick="parent.__pierced = (parent.__pierced || '') + 'frame;'">framed</button><input id="fq"></body></html>"#;
    /// ISSUE-30: an HTML5 drag source and drop target, and a knob moved by
    /// pointer events onto a zone.
    const DRAG: &str = r#"<!doctype html><html><body style="margin:0">
    <div id="src" draggable="true" style="position:absolute;left:20px;top:20px;width:80px;height:40px">src</div>
    <div id="dst" style="position:absolute;left:300px;top:20px;width:120px;height:80px">dst</div>
    <div id="knob" style="position:absolute;left:20px;top:200px;width:40px;height:40px;touch-action:none">knob</div>
    <div id="zone" style="position:absolute;left:300px;top:180px;width:120px;height:80px">zone</div>
    <script>
    src.addEventListener('dragstart', e => e.dataTransfer.setData('text/plain', 'payload'));
    dst.addEventListener('dragover', e => e.preventDefault());
    dst.addEventListener('drop', e => { e.preventDefault(); window.__html5 = 'dropped:' + e.dataTransfer.getData('text/plain'); });
    let grab = null;
    knob.addEventListener('pointerdown', e => { grab = [e.clientX - knob.offsetLeft, e.clientY - knob.offsetTop]; knob.setPointerCapture(e.pointerId); });
    knob.addEventListener('pointermove', e => { if (grab) { knob.style.left = (e.clientX - grab[0]) + 'px'; knob.style.top = (e.clientY - grab[1]) + 'px'; } });
    knob.addEventListener('pointerup', e => { grab = null; const z = zone.getBoundingClientRect();
      window.__pointer = e.clientX >= z.left && e.clientX <= z.right && e.clientY >= z.top && e.clientY <= z.bottom ? 'dropped' : 'missed'; });
    </script></body></html>"#;
    /// ISSUE-27: a page whose iframe is of another origin (`localhost`
    /// against `127.0.0.1`, same port), and that frame's page.
    const XO_TOP: &str = r#"<!doctype html><html><body><p>cross-origin host</p>
    <iframe id="xo" width="400" height="160"></iframe>
    <script>document.getElementById('xo').src = 'http://localhost:' + location.port + '/xo-inner.html';</script>
    </body></html>"#;
    /// #165: a frame of another origin whose embedder denies it
    /// `focus-without-user-activation` (Chrome 158+).
    const FOCUS_POLICY_TOP: &str = r#"<!doctype html><html><body><p>focus policy host</p>
    <iframe id="fp" width="400" height="160" allow="focus-without-user-activation 'none'"></iframe>
    <script>document.getElementById('fp').src = 'http://localhost:' + location.port + '/xo-inner.html';</script>
    </body></html>"#;
    const XO_INNER: &str = r#"<!doctype html><html><body>
    <button id="ib" onclick="document.getElementById('out').textContent = 'xo clicked'">inner button</button>
    <input id="iq" aria-label="inner field"><span id="out"></span>
    <script src="/xo-inner.js"></script><button id="ibp" onclick="document.getElementById('pout').textContent = 'xo ' + xoInner(21)">inner pause</button><span id="pout"></span>
    <script>console.log('xo inner log'); fetch('/api?from-frame');</script></body></html>"#;
    /// ISSUE-36: the script of the frame of another origin, to debug.
    const XO_INNER_JS: &str =
        "function xoInner(n) {\n  const doubled = n * 2;\n  return doubled;\n}\n";
    const APP_JS: &str = "function appTarget(x) {\n  const y = x * 2;\n  return y + 1;\n}\nwindow.appTarget = appTarget;\nfetch('/api');\nfunction appLoop(n) {\n  let s = 0;\n  for (let k = 0; k < n; k++) {\n    s += k;\n  }\n  return s;\n}\nwindow.appLoop = appLoop;\nfunction appPrice(n) {\n  return n * 2;\n}\nfunction appTotal(list) {\n  return list.map(appPrice).reduce((a, b) => a + b, 0);\n}\nfunction appBuy() {\n  const total = appTotal([1, 2]);\n  return total;\n}\nfunction appBoom() {\n  return null.x;\n}\nwindow.appBuy = appBuy; window.appBoom = appBoom;\n";

    /// The WebSocket page: sends `hello-ws` to the echo server on `port`.
    fn ws_page(port: u16) -> String {
        format!(
            "<!doctype html><html><body><script>const ws = new WebSocket('ws://127.0.0.1:{port}/'); \
             ws.onopen = () => ws.send('hello-ws'); ws.onmessage = e => console.log('ws got ' + e.data);</script></body></html>"
        )
    }

    /// Echoes the text messages of one WebSocket client.
    async fn echo(socket: tokio::net::TcpStream) {
        use futures_util::{SinkExt, StreamExt};
        let Ok(mut ws) = tokio_tungstenite::accept_async(socket).await else {
            return;
        };
        while let Some(Ok(message)) = ws.next().await {
            if message.is_text() && ws.send(message).await.is_err() {
                break;
            }
        }
    }

    /// A WebSocket echo server on 127.0.0.1; returns its port.
    async fn serve_ws() -> u16 {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                tokio::spawn(echo(socket));
            }
        });
        port
    }

    /// ISSUE-85: two fields with neither an id nor a name (Chrome reports
    /// each twice) and a synchronous XHR (a deprecation on both browsers).
    /// #284: a canvas at the viewport's corner that records its mouse
    /// events: type, point, whether trusted, Shift held.
    const CANVAS284: &str = "<!doctype html><title>canvas284</title><style>body { margin: 0 }</style>\
        <canvas id=\"c\" width=\"300\" height=\"200\" style=\"display: block\"></canvas><script>window.__ev = [];\
        for (const t of ['mousemove', 'mousedown', 'mouseup', 'click']) document.getElementById('c').addEventListener(t, \
        e => __ev.push(t + ':' + e.offsetX + ',' + e.offsetY + ':' + e.isTrusted + (e.shiftKey ? ':shift' : '')));</script>";

    /// #297: a target logging the mouse events it gets with their button
    /// and whether they are trusted; its `mouseup` is cancelled, so a side
    /// button does not move Chrome's tab in its history.
    const SIDE297: &str = "<!doctype html><title>side297</title><div id=\"s\" style=\"width: 200px; height: 100px\">side</div>\
        <script>window.__ev = []; for (const t of ['mousedown', 'mouseup', 'auxclick']) document.getElementById('s').addEventListener(t, \
        e => { __ev.push(t + ':' + e.button + ':' + e.isTrusted); if (t === 'mouseup') e.preventDefault(); });</script>";

    /// #285: file inputs reached through their `<label>`: by `for` (the
    /// input hidden), by wrapping it, a disabled one, and a label of a
    /// text field.
    const UPLOAD285: &str = "<!doctype html><title>upload285</title>\
        <label for=\"u1\" id=\"l1\">Explicit</label><input type=\"file\" id=\"u1\" hidden \
        onchange=\"window.__u1 = (window.__u1 || 0) + 1; window.__u1n = this.files[0].name\">\
        <label id=\"l2\">Wrapping <input type=\"file\" id=\"u2\" style=\"display:none\" \
        onchange=\"window.__u2 = this.files[0].name\"></label>\
        <label for=\"u3\" id=\"l3\">Disabled</label><input type=\"file\" id=\"u3\" disabled>\
        <label for=\"t4\" id=\"l4\">Text</label><input id=\"t4\">";

    const FORMS85: &str = "<!doctype html><title>forms85</title><form><input class=\"f85\"><input class=\"f85\"></form>\
        <script>const x = new XMLHttpRequest(); x.open('GET', '/api?sync85', false); x.send();</script>";

    /// ISSUE-86: an external stylesheet with a rule in a named container
    /// query.
    const CSS86: &str = ".wrap86 { container: box86 / inline-size; width: 200px; }\n@container box86 (min-width: 10px) { .k86 { color: rgb(1, 2, 3); } }\n";

    /// The scripts served (by path prefix).
    const SCRIPTS: [(&str, &str); 4] = [
        ("/app.js", APP_JS),
        ("/xo-inner.js", XO_INNER_JS),
        (
            "/worker75.js",
            "console.log('worker75-log'); fetch('/api?from=worker75').then(() => postMessage('done'));",
        ),
        (
            "/sw211.js",
            "self.addEventListener('install', e => { console.error('sw211-install-error'); \
             e.waitUntil(fetch('/api?from=sw211')); self.skipWaiting(); }); \
             self.addEventListener('message', e => { console.log('sw214-woke'); e.source.postMessage('pong'); });",
        ),
    ];

    /// #287: the frame of another origin of [`XO_TOP`], at the viewport's
    /// corner, for a click at a point of it.
    const XO_POINT: &str = r#"<!doctype html><html><head><style>body { margin: 0 }</style></head><body>
    <iframe id="xo" style="position: fixed; left: 0; top: 0; width: 300px; height: 120px; border: 0"></iframe>
    <script>document.getElementById('xo').src = 'http://localhost:' + location.port + '/xo-inner.html';</script>
    </body></html>"#;

    /// #299: a button fetching a response not to be stored, which the page
    /// never reads.
    const FETCH299: &str = "<!doctype html><title>fetch299</title>\
        <button id=\"b\" onclick=\"fetch('/nostore299')\">fetch</button>";

    /// #288: an inline script the page's Content-Security-Policy blocks
    /// (an issue on both browsers, and a console error).
    const CSP288: &str = "<!doctype html><title>csp288</title>\
        <meta http-equiv=\"Content-Security-Policy\" content=\"script-src 'none'\">\
        <script>document.title = 'ran'</script>";

    /// #286: an image without alt text and a named button, shown; and
    /// nameless images and buttons hidden from assistive technology across
    /// a shadow boundary: in the shadow root of an aria-hidden host and of
    /// an inert one, and slotted into an aria-hidden part of a shadow root.
    const AUDIT286: &str = "<!doctype html><html lang=\"en\"><title>audit286</title><h1>Audit 286</h1>\
        <img id=\"v286\" src=\"data:image/gif;base64,R0lGODlhAQABAAAAACw=\" width=\"30\" height=\"30\">\
        <button>Named</button><div aria-hidden=\"true\"><div id=\"h\"></div></div><div inert><div id=\"n\"></div></div>\
        <div id=\"s\"><img src=\"data:image/gif;base64,R0lGODlhAQABAAAAACw=\" width=\"30\" height=\"30\"><button></button></div>\
        <script>for (const id of ['h', 'n']) document.getElementById(id).attachShadow({mode: 'open'}).innerHTML = \
        '<img src=\"data:image/gif;base64,R0lGODlhAQABAAAAACw=\" width=\"30\" height=\"30\"><button></button>'; \
        document.getElementById('s').attachShadow({mode: 'open'}).innerHTML = '<div aria-hidden=\"true\"><slot></slot></div>';</script>";

    /// The pages served as they are (by path prefix): content type, body.
    /// #349: a page that registers a credential with WebAuthn and asks
    /// for an assertion of it, bounded at 3 s.
    const PASSKEY: &str = r#"<!doctype html><title>passkey</title><script>
    const b64 = buf => btoa(String.fromCharCode(...new Uint8Array(buf)));
    window.reg = async (uv, rk) => { const c = await navigator.credentials.create({publicKey: {challenge: new Uint8Array(16),
      rp: {name: 'e2e'}, user: {id: new Uint8Array([1, 2, 3]), name: 'u', displayName: 'U'},
      pubKeyCredParams: [{type: 'public-key', alg: -7}], authenticatorSelection: {residentKey: rk, userVerification: uv}}});
      window.__cred = c.rawId; return 'registered'; };
    window.auth = async uv => { const ac = new AbortController(); setTimeout(() => ac.abort(), 3000);
      try { const a = await navigator.credentials.get({signal: ac.signal, publicKey: {challenge: new Uint8Array(16),
        userVerification: uv, allowCredentials: [{type: 'public-key', id: window.__cred}]}});
        return b64(a.rawId) === b64(window.__cred) ? 'same-credential' : 'another-credential'; }
      catch (e) { return 'refused ' + e.name; } };
    </script>"#;

    const PAGES: [(&str, &str, &str); 20] = [
        ("/data.csv", "text/csv", "a,b\n1,2\n"),
        (
            "/object247.html",
            "text/html",
            "<!doctype html><title>object247</title><object data=\"/frame.html\" type=\"text/html\"></object>",
        ),
        (
            "/self-close.html",
            "text/html",
            "<!doctype html><title>closing</title><script>setTimeout(() => window.close(), 2000)</script>",
        ),
        ("/api", "application/json", "{\"ok\":true}"),
        ("/frame.html", "text/html", FRAME),
        ("/drag.html", "text/html", DRAG),
        ("/e2e86.css", "text/css", CSS86),
        ("/forms85.html", "text/html", FORMS85),
        ("/upload285.html", "text/html", UPLOAD285),
        ("/canvas284.html", "text/html", CANVAS284),
        ("/side297.html", "text/html", SIDE297),
        (
            "/close90.html",
            "text/html",
            "<!doctype html><title>close90</title><button id=\"close90\" onclick=\"window.close()\">close</button>",
        ),
        ("/xo-top.html", "text/html", XO_TOP),
        ("/focus-policy.html", "text/html", FOCUS_POLICY_TOP),
        ("/xo-inner.html", "text/html", XO_INNER),
        ("/xo-point.html", "text/html", XO_POINT),
        ("/csp288.html", "text/html", CSP288),
        ("/audit286.html", "text/html", AUDIT286),
        ("/fetch299.html", "text/html", FETCH299),
        ("/passkey.html", "text/html", PASSKEY),
    ];

    /// The content type and body served for `path`.
    fn page(path: &str, ws: &str) -> (&'static str, String) {
        if let Some((_, script)) = SCRIPTS.iter().find(|(at, _)| path.starts_with(at)) {
            return ("application/javascript", (*script).to_string());
        }
        if path.starts_with("/ws.html") {
            return ("text/html", ws.to_string());
        }
        match PAGES.iter().find(|(at, _, _)| path.starts_with(at)) {
            Some((_, kind, body)) => (kind, (*body).to_string()),
            None => ("text/html", INDEX.to_string()),
        }
    }

    /// The status line (and extra headers) answering `request` for `path`:
    /// `/auth` asks for HTTP authentication (Basic, user:pass) until it
    /// gets it; `/hop78` redirects to `/api?after-hop78` (ISSUE-78);
    /// `/nostore299` is not to be stored (#299).
    fn status_line(path: &str, request: &str) -> &'static str {
        let authorized = request
            .to_ascii_lowercase()
            .contains("authorization: basic dxnlcjpwyxnz");
        if path.starts_with("/auth") && !authorized {
            return "401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"e2e\"";
        }
        if path.starts_with("/hop78") {
            return "302 Found\r\nLocation: /api?after-hop78";
        }
        if path.starts_with("/nostore299") {
            return "200 OK\r\nCache-Control: no-store";
        }
        "200 OK"
    }

    /// Answers one HTTP request.
    async fn respond(mut socket: tokio::net::TcpStream, ws: String) {
        let mut buf = vec![0u8; 4096];
        let n = socket.read(&mut buf).await.unwrap_or(0);
        let request = String::from_utf8_lossy(&buf[..n]).to_string();
        let path = request.split_whitespace().nth(1).unwrap_or("/").to_string();
        // `/slow…` answers after 300 ms: requests stay in flight (#195).
        if path.starts_with("/slow") {
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        let (kind, body) = page(&path, &ws);
        let status = status_line(&path, &request);
        let reply = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = socket.write_all(reply.as_bytes()).await;
    }

    /// A tiny HTTP server for the test pages (and the WebSocket echo
    /// behind `/ws.html`); returns its base URL.
    async fn serve() -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let ws = ws_page(serve_ws().await);
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                tokio::spawn(respond(socket, ws.clone()));
            }
        });
        base
    }

    /// `(label, tool, arguments, expected text)`. A tool named `sleep`
    /// waits; an expected text starting with `!` expects a tool error that
    /// contains the rest; `$TAB` in the arguments is the last opened tab,
    /// `$REF` the last ref a reply showed.
    type Step = (&'static str, &'static str, Value, &'static str);

    /// One MCP client session over the child's stdio.
    struct Mcp {
        child: Child,
        stdin: ChildStdin,
        stdout: BufReader<ChildStdout>,
        next_id: u64,
        failures: Vec<String>,
        last_tab: String,
        /// The tab `open_tab` opened before the last one, which that one
        /// sent to the background (`$BEHIND`).
        behind_tab: String,
        last_ref: String,
        /// The tab the last action that opened one named (`$OPENED`).
        last_opened: String,
    }

    impl Mcp {
        async fn start(extra: &[&str]) -> Self {
            let bin = std::env::var("BCM_E2E_BIN")
                .unwrap_or_else(|_| "target/debug/browser-control-mcp".into());
            let env_args = std::env::var("BCM_E2E_ARGS").unwrap_or_default();
            let mut child = Command::new(bin)
                .args(env_args.split_whitespace())
                .args(extra)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .expect("start the server binary");
            let stdin = child.stdin.take().unwrap();
            let stdout = BufReader::new(child.stdout.take().unwrap());
            let mut mcp = Self {
                child,
                stdin,
                stdout,
                next_id: 0,
                failures: Vec::new(),
                last_tab: String::new(),
                behind_tab: String::new(),
                last_opened: String::new(),
                last_ref: String::new(),
            };
            let init = json!({"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "e2e", "version": "0"}});
            mcp.request("initialize", init).await;
            mcp.notify("notifications/initialized").await;
            mcp
        }

        async fn notify(&mut self, method: &str) {
            let line = json!({"jsonrpc": "2.0", "method": method}).to_string() + "\n";
            self.stdin.write_all(line.as_bytes()).await.unwrap();
        }

        async fn request(&mut self, method: &str, params: Value) -> Value {
            self.next_id += 1;
            let id = self.next_id;
            let line = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
                .to_string()
                + "\n";
            self.stdin.write_all(line.as_bytes()).await.unwrap();
            loop {
                let mut text = String::new();
                let read =
                    tokio::time::timeout(Duration::from_secs(90), self.stdout.read_line(&mut text))
                        .await;
                let Ok(Ok(n)) = read else {
                    return json!({"error": "no reply"});
                };
                if n == 0 {
                    return json!({"error": "server closed stdout"});
                }
                if let Ok(message) = serde_json::from_str::<Value>(&text)
                    && message["id"] == json!(id)
                {
                    return message;
                }
            }
        }

        /// Calls a tool; returns (ok, first text block or the whole reply).
        async fn call(&mut self, name: &str, arguments: Value) -> (bool, String) {
            let reply = self
                .request("tools/call", json!({"name": name, "arguments": arguments}))
                .await;
            let result = &reply["result"];
            let ok = reply.get("error").is_none() && result["isError"] != json!(true);
            let text = result["content"][0]["text"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            let text = if text.is_empty() {
                reply.to_string()
            } else {
                text
            };
            (ok, text)
        }

        /// Calls a tool; returns (ok, every text block of the reply).
        async fn call_blocks(&mut self, name: &str, arguments: Value) -> (bool, Vec<String>) {
            let reply = self
                .request("tools/call", json!({"name": name, "arguments": arguments}))
                .await;
            let result = &reply["result"];
            let ok = reply.get("error").is_none() && result["isError"] != json!(true);
            let blocks = result["content"].as_array().into_iter().flatten();
            let texts = blocks.filter_map(|block| block["text"].as_str().map(String::from));
            (ok, texts.collect())
        }

        /// Records one PASS/FAIL line, which names the test, as several run at
        /// once; the reply that failed goes with it, in one print, or the line
        /// of another test could come in between.
        fn report(&mut self, label: &str, passed: bool, text: &str) {
            let thread = std::thread::current();
            let test = thread.name().unwrap_or_default().rsplit("::").next();
            let test = test.unwrap_or_default();
            if passed {
                println!("PASS {label} ({test})");
                return;
            }
            let said: String = text.chars().take(300).collect();
            println!("FAIL {label} ({test})\n      {}", said.replace('\n', " | "));
            self.failures.push(label.to_string());
        }

        /// One step: PASS when the outcome and the text match `expected`.
        async fn step(&mut self, (label, name): (&str, &str), args: Value, expected: &str) {
            let args = args
                .to_string()
                .replace("$TAB", &self.last_tab)
                .replace("$BEHIND", &self.behind_tab)
                .replace("$OPENED", &self.last_opened)
                .replace("$REF", &self.last_ref);
            let expected = expected
                .replace("$TAB", &self.last_tab)
                .replace("$OPENED", &self.last_opened);
            let (ok, text) = self.call(name, serde_json::from_str(&args).unwrap()).await;
            let passed = match expected.strip_prefix('!') {
                Some(error) => !ok && text.contains(error),
                None => ok && text.contains(&expected),
            };
            if name == "open_tab"
                && let Ok(reply) = serde_json::from_str::<Value>(&text)
            {
                let opened = reply["tab_id"].as_str().unwrap_or_default().to_string();
                self.behind_tab = std::mem::replace(&mut self.last_tab, opened);
            }
            if let Some(start) = text.find("The action opened tab ") {
                let rest = &text[start + "The action opened tab ".len()..];
                let end = rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '-'));
                self.last_opened = rest[..end.unwrap_or(rest.len())].to_string();
            }
            if let Some(start) = text.rfind("[ref=") {
                let rest = &text[start + "[ref=".len()..];
                self.last_ref = rest[..rest.find(']').unwrap_or(0)].to_string();
            }
            self.report(label, passed, &text);
        }

        /// Runs the steps in order.
        async fn steps(&mut self, steps: Vec<Step>) {
            for (label, name, args, expected) in steps {
                if name == "sleep" {
                    tokio::time::sleep(Duration::from_millis(1500)).await;
                    continue;
                }
                self.step((label, name), args, expected).await;
            }
        }

        /// Step 1: the tool list has the expected size.
        async fn list_tools(&mut self, expected: usize) {
            let tools = self.request("tools/list", json!({})).await;
            let count = tools["result"]["tools"]
                .as_array()
                .map(Vec::len)
                .unwrap_or(0);
            let label = format!("tools/list ({count} tools)");
            self.report(&label, count == expected, "");
        }

        /// The ids of the default instance's tabs, and its active one.
        async fn tabs(&mut self) -> (Vec<String>, String) {
            let (_, text) = self.call("list_tabs", json!({})).await;
            let reply: Value = serde_json::from_str(&text).unwrap_or_default();
            let ids = reply["tabs"].as_array().into_iter().flatten();
            let ids = ids.filter_map(|t| t["tab_id"].as_str().map(String::from));
            let active = reply["active_tab_id"].as_str().unwrap_or_default();
            (ids.collect(), active.to_string())
        }

        /// ISSUE-95: with the default instance at its 16 tabs, a click that
        /// opens one more says it is not tracked, and the agent's tab stays
        /// in front (the new page closes itself 2 s after loading).
        async fn tab_cap(&mut self) {
            let (tabs, active) = self.tabs().await;
            for _ in tabs.len()..16 {
                let (ok, text) = self.call("open_tab", json!({"url": "about:blank"})).await;
                if !ok {
                    self.report("ISSUE-95 fill the instance", false, &text);
                    return;
                }
            }
            let back = json!({"tab_id": active});
            self.step(("ISSUE-95 back to the tab", "switch_tab"), back, "")
                .await;
            let link = "(() => { const a = document.createElement('a'); a.id = 'cap95'; a.href = '/self-close.html'; a.target = '_blank'; a.textContent = 'cap95'; document.body.prepend(a); return 1; })()";
            let steps = vec![
                (
                    "ISSUE-95 a link to a new tab",
                    "evaluate_js",
                    json!({"expression": link}),
                    "",
                ),
                (
                    "ISSUE-95 a tab beyond the cap is named untracked",
                    "click_element",
                    json!({"selector": "#cap95"}),
                    "opened a tab that is not tracked",
                ),
                (
                    "ISSUE-95 the agent's tab stays in front",
                    "evaluate_js",
                    json!({"expression": "document.visibilityState"}),
                    "visible",
                ),
                (
                    "ISSUE-95 remove the link",
                    "evaluate_js",
                    json!({"expression": "document.getElementById('cap95').remove(); 1"}),
                    "",
                ),
            ];
            self.steps(steps).await;
        }

        /// Closes the default instance's tabs that are neither in `keep` nor
        /// the active one, so a browser the suite attached to does not pile
        /// them up (ISSUE-95). (Its pages are registered only once a tool
        /// uses them: `keep` can be empty.)
        async fn close_tabs_but(&mut self, keep: &[String]) {
            let (tabs, active) = self.tabs().await;
            let gone = tabs.iter().filter(|t| !keep.contains(t) && **t != active);
            for tab in gone {
                let (ok, text) = self.call("close_tab", json!({"tab_id": tab})).await;
                if !ok {
                    self.report("close the suite's tabs", false, &text);
                }
            }
        }

        /// Runs `steps` on a browser the suite attached to, then the
        /// ISSUE-95 check, then closes the tabs it opened.
        async fn attached_steps(&mut self, steps: Vec<Step>) {
            let (there, _) = self.tabs().await;
            self.steps(steps).await;
            self.tab_cap().await;
            self.close_tabs_but(&there).await;
        }

        /// ISSUE-96: without --port the default instance launches a Chrome
        /// of its own on a port Chrome picks, even with one already on 9222
        /// (it attached to it); then it is stopped.
        async fn own_default_chrome(&mut self) {
            let (ok, text) = self
                .call("evaluate_js", json!({"expression": "1 + 1"}))
                .await;
            self.report("ISSUE-96 the default instance starts", ok, &text);
            let (_, text) = self.call("list_instances", json!({})).await;
            let rows: Value = text
                .split("\n\n")
                .next()
                .and_then(|rows| serde_json::from_str(rows).ok())
                .unwrap_or_default();
            let port = rows[0]["port"].as_u64().unwrap_or_default();
            let own = rows[0]["id"] == "default" && port != 0 && port != 9222;
            self.report("ISSUE-96 it runs a Chrome of its own", own, &text);
            let stop = json!({"instance_id": "default"});
            self.step(("ISSUE-96 stop it", "stop_browser"), stop, "stopped")
                .await;
        }

        /// Closes stdin and waits for the server to exit.
        async fn finish(mut self) -> Vec<String> {
            drop(self.stdin);
            let _ = tokio::time::timeout(Duration::from_secs(30), self.child.wait()).await;
            self.failures
        }
    }

    /// Instance, tab and navigation steps (launched mode).
    fn page_steps(browser: &str, base: &str) -> Vec<Step> {
        let i = json!("e2e");
        let url = format!("{base}/");
        vec![
            (
                "open_instance",
                "open_instance",
                json!({"browser": browser, "label": "e2e"}),
                "e2e",
            ),
            (
                "navigate",
                "navigate",
                json!({"instance_id": i, "url": url}),
                "Navigated to",
            ),
            (
                "reload",
                "reload",
                json!({"instance_id": i}),
                "Page reloaded",
            ),
            (
                "ISSUE-70 navigate to a hash route",
                "navigate",
                json!({"instance_id": i, "url": format!("{base}/#/e2e70")}),
                "/#/e2e70.",
            ),
            (
                "ISSUE-70 navigate to another hash route",
                "navigate",
                json!({"instance_id": i, "url": format!("{base}/#/e2e70b")}),
                "/#/e2e70b.",
            ),
            (
                "NAV-03 unknown host fails",
                "navigate",
                json!({"instance_id": i, "url": "http://nonexistent-host.invalid/"}),
                "!Navigation failed",
            ),
            (
                "WIN-04 window is 1920 wide",
                "evaluate_js",
                json!({"instance_id": i, "expression": "innerWidth >= 1880 && innerWidth <= 1920"}),
                "\"value\": true",
            ),
        ]
    }

    /// Tab steps: open the local page in a new tab and make it active.
    fn tab_steps(instance: &str, base: &str) -> Vec<Step> {
        let i = json!(instance);
        let url = format!("{base}/");
        vec![
            (
                "open_tab",
                "open_tab",
                json!({"instance_id": i, "url": url, "label": "t"}),
                "tab_id",
            ),
            (
                "list_tabs",
                "list_tabs",
                json!({"instance_id": i}),
                "\"label\":\"t\"",
            ),
            (
                "ISSUE-68 open_tab made it active, in front",
                "evaluate_js",
                json!({"instance_id": i, "expression": "document.visibilityState"}),
                "\"visible\"",
            ),
            (
                "switch_tab",
                "switch_tab",
                json!({"instance_id": i, "tab_id": "$TAB"}),
                "$TAB",
            ),
            ("wait for the page", "sleep", json!({}), ""),
        ]
    }

    /// ISSUE-91: a labelled field shows its placeholder in the snapshot
    /// (both browsers run the same outline).
    fn placeholder_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        let html = "<div id=\"w91\"><label for=\"f91\">Email91</label><input id=\"f91\" placeholder=\"you91@example.com\"><input placeholder=\"Search91\"></div>";
        let add = format!(
            "document.body.insertAdjacentHTML('afterbegin', {}); 1",
            json!(html)
        );
        vec![
            (
                "ISSUE-91 a labelled field with a placeholder",
                "evaluate_js",
                json!({"instance_id": i, "expression": add}),
                "",
            ),
            (
                "ISSUE-91 the snapshot shows its placeholder",
                "find_in_snapshot",
                json!({"instance_id": i, "text": "Email91"}),
                "textbox \"Email91\" [placeholder=\"you91@example.com\"] [ref=",
            ),
            (
                "ISSUE-91 a field named by its placeholder does not repeat it",
                "find_in_snapshot",
                json!({"instance_id": i, "text": "Search91"}),
                "textbox \"Search91\" [ref=",
            ),
            (
                "ISSUE-91 remove it",
                "evaluate_js",
                json!({"instance_id": i, "expression": "document.getElementById('w91').remove(); 1"}),
                "",
            ),
        ]
    }

    /// ISSUE-103: a javascript: URL or one without a scheme is refused
    /// before anything runs, the same on both browsers.
    fn url_check_steps(instance: &str) -> Vec<Step> {
        let go = |url: &str| json!({"instance_id": instance, "url": url});
        vec![
            (
                "ISSUE-103 a javascript: URL",
                "navigate",
                go("javascript:alert(1)"),
                "!Run the script with evaluate_js",
            ),
            (
                "ISSUE-103 a URL without a scheme",
                "navigate",
                go("not a url"),
                "!is not an absolute URL",
            ),
            (
                "ISSUE-103 a host and port without a scheme",
                "navigate",
                go("localhost:1/x"),
                "!did you mean http://localhost:1/x",
            ),
            (
                "ISSUE-103 the page answers",
                "evaluate_js",
                json!({"instance_id": instance, "expression": "1 + 1"}),
                "2",
            ),
        ]
    }

    /// ISSUE-90: a click whose page closes its own tab is a click, and the
    /// reply says the tab closed and which one is active (both browsers).
    fn self_close_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        // Opened by the page (Chrome lets a script close only such a tab)
        let link = "(() => { const a = document.createElement('a'); a.id = 'open90'; a.href = '/close90.html'; a.target = '_blank'; a.textContent = 'open90'; document.body.prepend(a); return 1; })()";
        vec![
            (
                "ISSUE-90 a link to a page that closes itself",
                "evaluate_js",
                json!({"instance_id": i, "expression": link}),
                "",
            ),
            (
                "ISSUE-90 open it",
                "click_element",
                json!({"instance_id": i, "selector": "#open90"}),
                "The action opened tab",
            ),
            (
                "ISSUE-90 act in it",
                "switch_tab",
                json!({"instance_id": i, "tab_id": "$OPENED"}),
                "$OPENED",
            ),
            (
                "ISSUE-90 its click closes its tab",
                "click_element",
                json!({"instance_id": i, "selector": "#close90"}),
                "Tab $OPENED closed during the action",
            ),
            (
                "ISSUE-90 the opener answers",
                "evaluate_js",
                json!({"instance_id": i, "expression": "document.getElementById('open90').remove(); 1"}),
                "1",
            ),
        ]
    }

    /// ISSUE-68: after open_tab and close_tab, the active tab is the one
    /// the browser shows (its page visible); then the gesture steps on the
    /// active tab and on one behind it (`chrome`: the browser is Chrome).
    fn foreground_steps(instance: &str, base: &str, chrome: bool) -> Vec<Step> {
        let i = json!(instance);
        let visible = json!({"instance_id": i, "expression": "document.visibilityState"});
        let mut steps = vec![
            (
                "ISSUE-68 open a tab to close",
                "open_tab",
                json!({"instance_id": i, "label": "closing68"}),
                "tab_id",
            ),
            (
                "ISSUE-68 close the active tab",
                "close_tab",
                json!({"instance_id": i, "tab_id": "$TAB"}),
                "active_tab_id",
            ),
            (
                "ISSUE-68 the next active tab is in front",
                "evaluate_js",
                visible.clone(),
                "\"visible\"",
            ),
            (
                "ISSUE-69 open another tab to close",
                "open_tab",
                json!({"instance_id": i, "label": "closing69"}),
                "tab_id",
            ),
            (
                "ISSUE-69 close_tab without tab_id closes the active tab",
                "close_tab",
                json!({"instance_id": i}),
                "\"closed_tab_id\":\"$TAB\"",
            ),
            (
                "ISSUE-69 the most recently active tab is back in front",
                "evaluate_js",
                visible,
                "\"visible\"",
            ),
        ];
        steps.extend(gesture_tab_steps(instance, base, chrome));
        steps
    }

    /// #228 and #238: with `user_gesture`, the active tab writes the
    /// clipboard on both browsers; a tab in the background is refused it on
    /// Chrome and granted it on Firefox (documented), and fullscreen on both.
    fn gesture_tab_steps(instance: &str, base: &str, chrome: bool) -> Vec<Step> {
        let i = json!(instance);
        let url = format!("{base}/");
        let clip = "await navigator.clipboard.writeText('qa').then(() => 'clip ok', e => 'clip ' + e.name)";
        let full = "await document.documentElement.requestFullscreen().then(() => 'full ok', e => 'full ' + e.name)";
        let on = |tab: &str, expression: &str| json!({"instance_id": i, "tab_id": tab, "expression": expression, "user_gesture": true});
        let open = |label: &str| json!({"instance_id": i, "url": url, "label": label});
        let behind = if chrome {
            "clip NotAllowedError"
        } else {
            "clip ok"
        };
        let mut steps = vec![
            (
                "#238 a tab to send behind",
                "open_tab",
                open("behind238"),
                "tab_id",
            ),
            (
                "#228 the active tab writes the clipboard",
                "evaluate_js",
                on("$TAB", clip),
                "clip ok",
            ),
            (
                "#238 a tab in front of it",
                "open_tab",
                open("front238"),
                "tab_id",
            ),
            (
                "#238 the tab behind and the clipboard",
                "evaluate_js",
                on("$BEHIND", clip),
                behind,
            ),
            (
                "#238 the tab behind is refused fullscreen",
                "evaluate_js",
                on("$BEHIND", full),
                "full TypeError",
            ),
        ];
        steps.extend(close_both_steps(instance));
        steps
    }

    /// Closes the tab `open_tab` sent behind, then the one in front of it.
    fn close_both_steps(instance: &str) -> Vec<Step> {
        let close = |tab: &str| json!({"instance_id": instance, "tab_id": tab});
        vec![
            (
                "#238 close the tab behind",
                "close_tab",
                close("$BEHIND"),
                "closed",
            ),
            (
                "#238 close the tab in front",
                "close_tab",
                close("$TAB"),
                "closed",
            ),
        ]
    }

    /// ISSUE-88, 1.1.0: values without a JSON form are described, the same
    /// on both browsers (they were `value: null` without a word, and
    /// Firefox lost an Error's message); #270: a value deeper than the
    /// protocol clients' parsers took comes back whole.
    fn preview_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        let eval = |expression: &str| json!({"instance_id": i, "expression": expression});
        vec![
            (
                "ISSUE-88 a Map is described",
                "evaluate_js",
                eval("new Map([['a', 1]])"),
                "\"description\": \"Map(1)\"",
            ),
            (
                "ISSUE-88 a cycle says what JSON.stringify threw",
                "evaluate_js",
                eval("(() => { const o = {n: 1}; o.self = o; return o; })()"),
                "Object (JSON.stringify threw: ",
            ),
            (
                "ISSUE-88 a getter that throws is named",
                "evaluate_js",
                eval("({get x() { throw new Error('g88'); }, y: 2})"),
                "g88",
            ),
            (
                "#270 a value nested 150 levels deep comes back whole",
                "evaluate_js",
                eval(
                    "(() => { let a = ['deep270']; for (let i = 1; i < 150; i++) a = [a]; return a; })()",
                ),
                "[[[[[[[[\"deep270\"]]]]]]]]",
            ),
            (
                "ISSUE-88 an Error keeps its message",
                "evaluate_js",
                eval("new TypeError('bad88')"),
                "TypeError: bad88",
            ),
            (
                "ISSUE-88 a typed array is named",
                "evaluate_js",
                eval("new Uint8Array([1, 2, 3])"),
                "Uint8Array(3)",
            ),
        ]
    }

    /// Runtime and input steps on the active page.
    fn runtime_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        let effects = "document.querySelector('#q').value + window.__clicked";
        let mut steps = user_gesture_steps(instance);
        steps.extend([
            (
                "evaluate_js",
                "evaluate_js",
                json!({"instance_id": i, "expression": "({sum: 1+2})"}),
                "\"sum\":3",
            ),
            (
                "fill_input",
                "fill_input",
                json!({"instance_id": i, "selector": "#q", "text": "typed"}),
                "Successfully",
            ),
            (
                "click_element",
                "click_element",
                json!({"instance_id": i, "selector": "#go"}),
                "clicked",
            ),
            (
                "input effects",
                "evaluate_js",
                json!({"instance_id": i, "expression": effects}),
                "typed1",
            ),
        ]);
        steps.extend(preview_steps(instance));
        steps
    }

    /// #121: `evaluate_js` gives the page user activation only with
    /// `user_gesture: true` (run first: no input action came before, and
    /// a click's activation lasts a few seconds).
    fn user_gesture_steps(instance: &str) -> Vec<Step> {
        let active = |gesture: Option<bool>| {
            let expression = "navigator.userActivation.isActive";
            json!({"instance_id": instance, "expression": expression, "user_gesture": gesture})
        };
        vec![
            (
                "#121 evaluate_js without user_gesture gives no activation",
                "evaluate_js",
                active(None),
                "\"value\": false",
            ),
            (
                "#121 evaluate_js with user_gesture gives activation",
                "evaluate_js",
                active(Some(true)),
                "\"value\": true",
            ),
        ]
    }

    /// ISSUE-11 and ISSUE-2: a click that opens a dialog, then content that
    /// arrives later, waited for.
    fn dialog_and_wait_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        let late = "setTimeout(() => document.body.insertAdjacentHTML('beforeend', '<p id=\"late\">late-arrival</p>'), 700); 1";
        let mut steps = vec![
            (
                "ISSUE-11 click that opens a dialog succeeds, noting it",
                "click_element",
                json!({"instance_id": i, "selector": "#ask"}),
                r#"confirm dialog ("Sure?")"#,
            ),
            (
                "handle_dialog",
                "handle_dialog",
                json!({"instance_id": i, "accept": true}),
                "Dialog accepted",
            ),
            (
                "dialog answer",
                "evaluate_js",
                json!({"instance_id": i, "expression": "window.__answer"}),
                "true",
            ),
            (
                "ISSUE-2 content arrives later",
                "evaluate_js",
                json!({"instance_id": i, "expression": late}),
                "\"value\": 1",
            ),
            (
                "ISSUE-2 wait_for text",
                "wait_for",
                json!({"instance_id": i, "text": "late-arrival"}),
                "Waited",
            ),
            (
                "ISSUE-2 wait_for selector",
                "wait_for",
                json!({"instance_id": i, "selector": "#late"}),
                "Waited",
            ),
            (
                "ISSUE-2 wait_for times out naming what is missing",
                "wait_for",
                json!({"instance_id": i, "text": "never-there", "timeout_ms": 300}),
                "!waiting for the text \"never-there\" to appear",
            ),
        ];
        steps.extend(console_detail_steps(instance));
        steps.extend(issue_steps(instance));
        steps
    }

    /// ISSUE-60: a cookie the browser rejects is an issue (Chrome's Issues
    /// panel; Firefox's security console message), cleared on demand.
    fn issue_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        let cookie = "document.cookie = 'nosecure60=1; SameSite=None'; 1";
        let cookies = json!({"instance_id": i, "code": "Cookie"});
        let clear = json!({"instance_id": i, "code": "Cookie", "clear": true});
        vec![
            (
                "ISSUE-60 a cookie the browser rejects",
                "evaluate_js",
                json!({"instance_id": i, "expression": cookie}),
                "",
            ),
            ("ISSUE-60 wait for the issue", "sleep", json!({}), ""),
            (
                "ISSUE-60 it is a cookie issue",
                "get_issues",
                cookies.clone(),
                "[CookieIssue]",
            ),
            (
                "ISSUE-60 naming the cookie",
                "get_issues",
                cookies.clone(),
                "nosecure60",
            ),
            ("ISSUE-60 clear them", "get_issues", clear, "nosecure60"),
            (
                "ISSUE-60 they are gone",
                "get_issues",
                cookies,
                "0 issue(s)",
            ),
        ]
    }

    /// ISSUE-85: in a tab of its own, Chrome's form issues count each field
    /// once and name them by selector and ref; Firefox reports the
    /// deprecated synchronous XHR as an issue too.
    fn form_issue_steps(instance: &str, base: &str, chrome: bool) -> Vec<Step> {
        let i = json!(instance);
        let on = |code: &str| json!({"instance_id": i, "tab_id": "$TAB", "code": code});
        let mut steps = vec![
            (
                "ISSUE-85 a page with form problems",
                "open_tab",
                json!({"instance_id": i, "url": format!("{base}/forms85.html")}),
                "tab_id",
            ),
            ("ISSUE-85 wait for its issues", "sleep", json!({}), ""),
            (
                "ISSUE-85 the deprecated sync XHR is an issue",
                "get_issues",
                on("Deprecation"),
                "[DeprecationIssue]",
            ),
        ];
        if chrome {
            steps.extend([
                (
                    "ISSUE-85 two fields, counted once each",
                    "get_issues",
                    on("Generic"),
                    "neither an id nor a name: FormEmptyIdAndNameAttributesForInputError [x2]",
                ),
                (
                    "ISSUE-85 the fields are named",
                    "get_issues",
                    on("Generic"),
                    "form > input:nth-of-type(1) [ref=e",
                ),
            ]);
        }
        steps.push((
            "ISSUE-85 close its tab",
            "close_tab",
            json!({"instance_id": i, "tab_id": "$TAB"}),
            "closed_tab_id",
        ));
        steps
    }

    /// ISSUE-80: counters keep their count, an unhandled rejection says
    /// `(in promise)`, and accepting a prompt answers its default (both
    /// browsers).
    fn console_detail_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        let logs = json!({"instance_id": i});
        let log = "console.count('counter80'); console.count('counter80'); Promise.reject(new Error('rej80')); 1";
        let ask = "setTimeout(() => { window.__p80 = prompt('Name?', 'default80'); }); 1";
        vec![
            (
                "ISSUE-80 count twice and reject",
                "evaluate_js",
                json!({"instance_id": i, "expression": log}),
                "",
            ),
            ("ISSUE-80 wait for the messages", "sleep", json!({}), ""),
            (
                "ISSUE-80 the second count",
                "get_console_logs",
                logs.clone(),
                "counter80: 2",
            ),
            (
                "ISSUE-80 the rejection says in promise",
                "get_console_logs",
                logs,
                "Uncaught (in promise) Error: rej80",
            ),
            (
                "ISSUE-80 a prompt with a default",
                "evaluate_js",
                json!({"instance_id": i, "expression": ask}),
                "",
            ),
            ("ISSUE-80 wait for the prompt", "sleep", json!({}), ""),
            (
                "ISSUE-80 accept it without text",
                "handle_dialog",
                json!({"instance_id": i, "accept": true}),
                "Dialog accepted",
            ),
            (
                "ISSUE-80 the page got the default",
                "evaluate_js",
                json!({"instance_id": i, "expression": "window.__p80"}),
                "default80",
            ),
        ]
    }

    /// ISSUE-3: the input tools reach a shadow root and a same-origin iframe
    /// through `>>>` selectors.
    fn pierce_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        let effects = "window.__pierced + document.querySelector('#fr').contentDocument.querySelector('#fq').value";
        vec![
            (
                "ISSUE-3 wait_for inside the iframe",
                "wait_for",
                json!({"instance_id": i, "selector": "#fr >>> #fb"}),
                "Waited",
            ),
            (
                "ISSUE-3 click inside a shadow root",
                "click_element",
                json!({"instance_id": i, "selector": "my-widget >>> #sb"}),
                "Successfully clicked",
            ),
            (
                "ISSUE-3 click inside an iframe",
                "click_element",
                json!({"instance_id": i, "selector": "#fr >>> #fb"}),
                "Successfully clicked",
            ),
            (
                "ISSUE-3 fill inside an iframe",
                "fill_input",
                json!({"instance_id": i, "selector": "#fr >>> #fq", "text": "in-frame"}),
                "Successfully",
            ),
            (
                "ISSUE-3 effects",
                "evaluate_js",
                json!({"instance_id": i, "expression": effects}),
                "shadow;frame;in-frame",
            ),
        ]
    }

    /// ISSUE-4: the snapshot outlines the page with refs (into the iframe),
    /// and a ref found in it works as a selector.
    fn snapshot_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        let mut steps = vec![
            (
                "ISSUE-4 snapshot",
                "snapshot",
                json!({"instance_id": i}),
                "button \"go\" [ref=",
            ),
            (
                "ISSUE-4 find_in_snapshot",
                "find_in_snapshot",
                json!({"instance_id": i, "text": "framed"}),
                "button \"framed\" [ref=",
            ),
            (
                "ISSUE-4 click by ref",
                "click_element",
                json!({"instance_id": i, "selector": "$REF"}),
                "Successfully clicked",
            ),
            (
                "ISSUE-4 effect of the click by ref",
                "evaluate_js",
                json!({"instance_id": i, "expression": "window.__pierced"}),
                "frame;frame;",
            ),
        ];
        steps.extend(a11y_state_steps(instance));
        steps.extend(css_steps(instance));
        steps.extend(css_sheet_steps(instance));
        steps
    }

    /// ISSUE-86: a rule of an external stylesheet names that sheet, and its
    /// container query keeps its name (both browsers).
    fn css_sheet_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        let html = "<div id=\"w86\"><link rel=\"stylesheet\" href=\"/e2e86.css\"><div class=\"wrap86\"><p id=\"c86\" class=\"k86\">c86</p></div></div>";
        let add = format!(
            "document.body.insertAdjacentHTML('afterbegin', {}); 1",
            json!(html)
        );
        let styles = json!({"instance_id": i, "selector": "#c86"});
        vec![
            (
                "ISSUE-86 an element styled by an external sheet",
                "evaluate_js",
                json!({"instance_id": i, "expression": add}),
                "",
            ),
            ("ISSUE-86 wait for the sheet", "sleep", json!({}), ""),
            (
                "ISSUE-86 its rule names the sheet",
                "get_css_styles",
                styles.clone(),
                "/e2e86.css\"",
            ),
            (
                "ISSUE-86 the container query keeps its name",
                "get_css_styles",
                styles,
                "@container box86 (min-width: 10px)",
            ),
            (
                "ISSUE-86 remove it",
                "evaluate_js",
                json!({"instance_id": i, "expression": "document.getElementById('w86').remove(); 1"}),
                "",
            ),
        ]
    }

    /// ISSUE-59: an element's matched rules, with the overridden and
    /// `!important` declarations marked, and its computed value (both
    /// browsers).
    fn css_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        let html = "<div id=\"w59\"><style>#c59 { color: red; } .k59 { color: green !important; }</style><p id=\"c59\" class=\"k59\">c59</p></div>";
        let add = format!(
            "document.body.insertAdjacentHTML('afterbegin', {}); 1",
            json!(html)
        );
        let styles = json!({"instance_id": i, "selector": "#c59", "properties": ["color"]});
        let seen = |name: &'static str, expected: &'static str| {
            (name, "get_css_styles", styles.clone(), expected)
        };
        vec![
            (
                "ISSUE-59 a styled element",
                "evaluate_js",
                json!({"instance_id": i, "expression": add}),
                "",
            ),
            seen(
                "ISSUE-59 its rules",
                "Styles of p#c59.k59: 2 matched rule(s)",
            ),
            seen(
                "ISSUE-59 the overridden declaration",
                "\"overridden\": true",
            ),
            seen("ISSUE-59 the important one", "\"important\": true"),
            seen(
                "ISSUE-59 the computed color",
                "\"color\": \"rgb(0, 128, 0)\"",
            ),
            (
                "ISSUE-59 remove it",
                "evaluate_js",
                json!({"instance_id": i, "expression": "document.getElementById('w59').remove(); 1"}),
                "",
            ),
        ]
    }

    /// ISSUE-79: a tree item is named by its own text, grid cells are
    /// `gridcell`, and descriptions, pressed and current states and live
    /// regions show (both browsers run the same outline).
    fn a11y_state_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        let html = r##"<div id="w79"><a href="#d79" aria-current="page">Docs79</a><button aria-describedby="h79" aria-pressed="true">Toggle79</button><span id="h79">Turns it on</span><ul role="tree" aria-label="Files79"><li role="treeitem" aria-expanded="true">src79<ul role="group"><li role="treeitem">main79</li></ul></li></ul><table role="grid" aria-label="Grid79"><tr><th>H</th></tr><tr><td>c79</td></tr></table><div aria-live="polite">said79</div></div>"##;
        let add = format!(
            "document.body.insertAdjacentHTML('afterbegin', {}); 1",
            json!(html)
        );
        let scoped = json!({"instance_id": i, "selector": "#w79"});
        let seen = |name: &'static str, expected: &'static str| {
            (name, "snapshot", scoped.clone(), expected)
        };
        vec![
            (
                "ISSUE-79 widgets with states",
                "evaluate_js",
                json!({"instance_id": i, "expression": add}),
                "",
            ),
            seen(
                "ISSUE-79 a tree item is named by its text",
                "treeitem \"src79\" [expanded=true]",
            ),
            seen("ISSUE-79 a nested tree item", "treeitem \"main79\""),
            seen(
                "ISSUE-79 a description",
                "[description=\"Turns it on\"] [pressed=true]",
            ),
            seen(
                "ISSUE-79 the current link",
                "link \"Docs79\" [current=page]",
            ),
            seen("ISSUE-79 a grid cell", "gridcell \"c79\""),
            seen("ISSUE-79 a live region", "generic [live=polite]"),
            (
                "ISSUE-79 remove the widgets",
                "evaluate_js",
                json!({"instance_id": i, "expression": "document.getElementById('w79').remove(); 1"}),
                "",
            ),
        ]
    }

    /// ISSUE-20: a layout table (no headers) leaves only its content; a
    /// data table's cell with a link is not named after it, and a cell of
    /// plain text is named by it.
    fn table_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        let scoped = |selector: &str| json!({"instance_id": i, "selector": selector});
        vec![
            (
                "ISSUE-20 a layout table leaves its content",
                "snapshot",
                scoped("#lay"),
                "\n- link \"lay-link\" [href=/lay]",
            ),
            (
                "ISSUE-20 a cell with a link is not named after it",
                "snapshot",
                scoped("#dat"),
                "- cell [ref=",
            ),
            (
                "ISSUE-20 a cell of plain text is named by it",
                "snapshot",
                scoped("#dat"),
                "- cell \"dat-text bold\" [ref=",
            ),
        ]
    }

    /// ISSUE-35: keys reach a field inside an iframe that was never
    /// clicked (the pierce steps clicked into #fr, so the top document's
    /// focus is there, not on #fr2).
    fn frame_focus_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        let value = json!({"instance_id": i, "expression": "document.querySelector('#fr2').contentDocument.querySelector('#fq').value"});
        vec![
            (
                "ISSUE-35 fill a field in another iframe",
                "fill_input",
                json!({"instance_id": i, "selector": "#fr2 >>> #fq", "text": "second-frame"}),
                "Successfully filled",
            ),
            (
                "ISSUE-35 the field holds the text",
                "evaluate_js",
                value.clone(),
                "\"value\": \"second-frame\"",
            ),
            (
                "ISSUE-35 press a key in it",
                "press_key",
                json!({"instance_id": i, "selector": "#fr2 >>> #fq", "key": "z"}),
                "Pressed z",
            ),
            (
                "ISSUE-35 the key reached it",
                "evaluate_js",
                value,
                "\"value\": \"second-framez\"",
            ),
        ]
    }

    /// ISSUE-28: an editor of its own (a focusable textbox that keeps its
    /// own model) is filled through the keys a user presses: Control+A
    /// then the text, Control+End then the appended text; the reply says
    /// the content was not checked.
    fn custom_editor_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        let model = json!({"instance_id": i, "expression": "window.__custom"});
        vec![
            (
                "ISSUE-28 fill a custom editor",
                "fill_input",
                json!({"instance_id": i, "selector": "#custom", "text": "new text"}),
                "not checked",
            ),
            (
                "ISSUE-28 its model holds the text",
                "evaluate_js",
                model.clone(),
                "\"value\": \"new text\"",
            ),
            (
                "ISSUE-28 append to a custom editor",
                "fill_input",
                json!({"instance_id": i, "selector": "#custom", "text": " more", "append": true}),
                "Successfully appended",
            ),
            (
                "ISSUE-28 its model holds both",
                "evaluate_js",
                model,
                "\"value\": \"new text more\"",
            ),
        ]
    }

    /// ISSUE-42: on Chrome the outline reaches a closed shadow root, and
    /// its button is clicked by ref; Firefox cannot see into it.
    fn closed_root_steps(instance: &str, chrome: bool) -> Vec<Step> {
        let i = json!(instance);
        let build = "const h = document.createElement('div'); h.id = 'closed42'; document.body.append(h); const r = h.attachShadow({mode: 'closed'}); r.innerHTML = '<button>closed e2e button</button>'; r.querySelector('button').onclick = () => { window.__closed = 1; }; 1";
        let run = |expression: &str| json!({"instance_id": i, "expression": expression});
        let find = json!({"instance_id": i, "text": "closed e2e button"});
        let mut steps = vec![(
            "ISSUE-42 a closed shadow root",
            "evaluate_js",
            run(build),
            "",
        )];
        if chrome {
            steps.extend([
                (
                    "ISSUE-42 the outline reaches it",
                    "find_in_snapshot",
                    find,
                    "button \"closed e2e button\" [ref=",
                ),
                (
                    "ISSUE-42 click its button by ref",
                    "click_element",
                    json!({"instance_id": i, "selector": "$REF"}),
                    "Successfully clicked",
                ),
                (
                    "ISSUE-42 its handler ran",
                    "evaluate_js",
                    run("window.__closed === 1"),
                    "true",
                ),
            ]);
        } else {
            steps.push((
                "ISSUE-42 Firefox cannot see into it",
                "find_in_snapshot",
                find,
                "No line of the snapshot",
            ));
        }
        steps.push((
            "ISSUE-42 remove it",
            "evaluate_js",
            run("document.getElementById('closed42').remove(); 1"),
            "",
        ));
        steps
    }

    /// ISSUE-41: a click that opens a tab says so (the tab closes itself).
    fn opened_tab_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        let link = "const a = document.createElement('a'); a.id = 'blank41'; a.href = '/self-close.html'; a.target = '_blank'; a.textContent = 'opens a tab'; document.body.prepend(a); 1";
        vec![
            (
                "ISSUE-41 a link to a new tab",
                "evaluate_js",
                json!({"instance_id": i, "expression": link}),
                "",
            ),
            (
                "ISSUE-41 the click says it opened a tab",
                "click_element",
                json!({"instance_id": i, "selector": "#blank41"}),
                "The action opened tab tab-",
            ),
            (
                "ISSUE-68 the opener stays in front",
                "evaluate_js",
                json!({"instance_id": i, "expression": "document.visibilityState"}),
                "\"visible\"",
            ),
            // (it closes itself 2 s after loading, once the click answered)
            ("ISSUE-41 let it close", "sleep", json!({}), ""),
            ("ISSUE-41 let it close, still", "sleep", json!({}), ""),
            (
                "ISSUE-68 the opener is in front once it closed",
                "evaluate_js",
                json!({"instance_id": i, "expression": "document.visibilityState"}),
                "\"visible\"",
            ),
            (
                "ISSUE-41 remove the link",
                "evaluate_js",
                json!({"instance_id": i, "expression": "document.getElementById('blank41').remove(); 1"}),
                "",
            ),
        ]
    }

    /// ISSUE-47: fill_input picks exactly the options of a <select multiple>
    /// named one per line; an unknown one changes nothing.
    fn multiple_select_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        let run = |expression: &str| json!({"instance_id": i, "expression": expression});
        let fill = |text: &str| json!({"instance_id": i, "selector": "#m47", "text": text});
        let build = "document.body.insertAdjacentHTML('beforeend', '<select id=\"m47\" multiple><option>M47 a</option><option selected>M47 b</option><option>M47 c</option></select>'); 1";
        let picked =
            "Array.from(document.getElementById('m47').selectedOptions).map(o => o.text).join('+')";
        vec![
            ("ISSUE-47 a multiple select", "evaluate_js", run(build), ""),
            (
                "ISSUE-47 pick two",
                "fill_input",
                fill("M47 a\nM47 c"),
                "Successfully selected 2 options",
            ),
            (
                "ISSUE-47 exactly those",
                "evaluate_js",
                run(picked),
                "M47 a+M47 c",
            ),
            (
                "ISSUE-47 an unknown one fails",
                "fill_input",
                fill("M47 a\nM47 z"),
                "!the value or label of line 2 of the text; nothing was changed",
            ),
            (
                "ISSUE-47 nothing changed",
                "evaluate_js",
                run(picked),
                "M47 a+M47 c",
            ),
            (
                "ISSUE-47 remove it",
                "evaluate_js",
                run("document.getElementById('m47').remove(); 1"),
                "",
            ),
        ]
    }

    /// ISSUE-55: audit_page finds an image without alt text and faint text,
    /// naming each element (the same checks on both browsers); #244: a
    /// text's background is what is painted under it, an ancestor or not;
    /// #290: in the shadow root it is slotted into too.
    fn audit_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        let run = |expression: &str| json!({"instance_id": i, "expression": expression});
        let build = "document.body.insertAdjacentHTML('beforeend', '<div id=\"d55\"><img id=\"i55\" src=\"data:image/gif;base64,R0lGODlhAQABAAAAACw=\" width=\"30\" height=\"30\"><p id=\"p55\" style=\"color:#bbb;background:#fff\">D55 faint</p><div style=\"position:fixed;top:0;left:0;width:300px;height:60px;background:#fff\"><div style=\"position:absolute;inset:0;background:rgba(0,0,0,0.5)\"></div><p id=\"p244\" style=\"position:absolute;margin:0;color:#fff\">D244 on a layer</p></div><div id=\"h290\"><span style=\"color:#181818\">D290 slotted</span></div></div>'); document.getElementById('h290').attachShadow({mode: 'open'}).innerHTML = '<div style=\"background:#000;padding:8px\"><slot></slot></div>'; 1";
        let audit = json!({"instance_id": i, "categories": ["accessibility"]});
        vec![
            (
                "ISSUE-55 an image without alt and faint text",
                "evaluate_js",
                run(build),
                "",
            ),
            (
                "ISSUE-55 the image is named",
                "audit_page",
                audit.clone(),
                "\"selector\": \"#i55\"",
            ),
            (
                "ISSUE-55 the faint text is named",
                "audit_page",
                audit.clone(),
                "contrast 1.92:1, needs 4.5:1 (#bbbbbb on #ffffff",
            ),
            (
                "#244 text over a layer that is its sibling has that layer's colour",
                "audit_page",
                audit.clone(),
                "contrast 3.98:1, needs 4.5:1 (#ffffff on #808080",
            ),
            (
                "#290 text slotted into a shadow root has its wrapper's colour",
                "audit_page",
                audit,
                "(#181818 on #000000",
            ),
            (
                "ISSUE-55 remove them",
                "evaluate_js",
                run("document.getElementById('d55').remove(); 1"),
                "",
            ),
        ]
    }

    /// ISSUE-48: a draggable element and a drop zone have refs in snapshot.
    fn drag_ref_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        let run = |expression: &str| json!({"instance_id": i, "expression": expression});
        let build = "document.body.insertAdjacentHTML('beforeend', '<div id=\"d48\"><div draggable=\"true\">D48 card</div><div ondragover=\"event.preventDefault()\">D48 zone</div></div>'); 1";
        let outline = json!({"instance_id": i, "selector": "#d48"});
        vec![
            (
                "ISSUE-48 a card and a drop zone",
                "evaluate_js",
                run(build),
                "",
            ),
            (
                "ISSUE-48 the card has a ref",
                "snapshot",
                outline.clone(),
                "clickable \"D48 card\" [draggable] [ref=",
            ),
            (
                "ISSUE-48 the zone has a ref",
                "snapshot",
                outline,
                "clickable \"D48 zone\" [ref=",
            ),
            (
                "ISSUE-48 remove them",
                "evaluate_js",
                run("document.getElementById('d48').remove(); 1"),
                "",
            ),
        ]
    }

    /// ISSUE-49: snapshot marks a field the page rejects [invalid], with
    /// its error message.
    fn invalid_field_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        let run = |expression: &str| json!({"instance_id": i, "expression": expression});
        let build = "const d = document.createElement('div'); d.id = 'd49'; d.innerHTML = '<input id=\"i49\" aria-label=\"I49 zip\" aria-invalid=\"true\" aria-describedby=\"e49\"><span id=\"e49\">I49 digits only</span>'; document.body.append(d); 1";
        vec![
            ("ISSUE-49 an invalid field", "evaluate_js", run(build), ""),
            (
                "ISSUE-49 it is marked with why",
                "snapshot",
                json!({"instance_id": i, "selector": "#d49"}),
                "textbox \"I49 zip\" [invalid] [error=\"I49 digits only\"]",
            ),
            (
                "ISSUE-49 remove it",
                "evaluate_js",
                run("document.getElementById('d49').remove(); 1"),
                "",
            ),
        ]
    }

    /// #314: snapshot marks `[required]` a native required field and a
    /// field whose role takes `aria-required="true"`, its own or inherited
    /// (a searchbox's), once; not `aria-required="false"`, nor a role
    /// without it (a button). find_in_snapshot gives the same line.
    fn required_field_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        let run = |expression: &str| json!({"instance_id": i, "expression": expression});
        let build = "const d = document.createElement('div'); d.id = 'd314'; d.innerHTML = '<input aria-label=\"R314 native\" required aria-required=\"true\"><div role=\"combobox\" tabindex=\"0\" aria-label=\"R314 combo\" aria-required=\"true\"></div><input type=\"search\" aria-label=\"R314 search\" aria-required=\"true\"><input aria-label=\"R314 off\" aria-required=\"false\"><button aria-required=\"true\">R314 button</button>'; document.body.append(d); 1";
        let snap = || json!({"instance_id": i, "selector": "#d314"});
        vec![
            ("#314 required fields", "evaluate_js", run(build), ""),
            (
                "#314 a native one is required, once",
                "snapshot",
                snap(),
                "textbox \"R314 native\" [required] [ref=",
            ),
            (
                "#314 an aria-required role is",
                "snapshot",
                snap(),
                "combobox \"R314 combo\" [required] [ref=",
            ),
            (
                "#314 an inherited one is",
                "snapshot",
                snap(),
                "searchbox \"R314 search\" [required] [ref=",
            ),
            (
                "#314 aria-required false is not",
                "snapshot",
                snap(),
                "textbox \"R314 off\" [ref=",
            ),
            (
                "#314 a role without it is not",
                "snapshot",
                snap(),
                "button \"R314 button\" [ref=",
            ),
            (
                "#314 the search gives the line",
                "find_in_snapshot",
                json!({"instance_id": i, "text": "R314 combo"}),
                "combobox \"R314 combo\" [required]",
            ),
            (
                "#314 remove them",
                "evaluate_js",
                run("document.getElementById('d314').remove(); 1"),
                "",
            ),
        ]
    }

    /// ISSUE-46: snapshot lists a native <select>'s options under its
    /// combobox, the first ones only on a long list, which the search reaches.
    fn select_option_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        let run = |expression: &str| json!({"instance_id": i, "expression": expression});
        let build = "const s = document.createElement('select'); s.id = 's46'; s.setAttribute('aria-label', 'S46 pick'); for (let n = 0; n < 40; n++) s.add(new Option('S46 option ' + n)); s.options[3].disabled = true; document.body.append(s); 1";
        vec![
            ("ISSUE-46 a long select", "evaluate_js", run(build), ""),
            (
                "ISSUE-46 its options are listed",
                "snapshot",
                json!({"instance_id": i, "selector": "#s46"}),
                "  - option \"S46 option 3\" [disabled]",
            ),
            (
                "ISSUE-46 then how many more",
                "snapshot",
                json!({"instance_id": i, "selector": "#s46"}),
                "… 15 more options",
            ),
            (
                "ISSUE-46 the search reaches the last",
                "find_in_snapshot",
                json!({"instance_id": i, "text": "S46 option 39"}),
                "1 matches",
            ),
            (
                "ISSUE-46 remove it",
                "evaluate_js",
                run("document.getElementById('s46').remove(); 1"),
                "",
            ),
        ]
    }

    /// ISSUE-40: snapshot shows progress bars and meters with their value
    /// and whether a details is open; with a modal dialog open only the
    /// dialog is listed, marked modal.
    fn widget_state_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        let run = |expression: &str| json!({"instance_id": i, "expression": expression});
        let build = "const w = document.createElement('div'); w.id = 'w40'; w.innerHTML = '<progress value=\\'40\\' max=\\'100\\'></progress><details><summary>W40 more</summary><p>w40 hidden</p></details><dialog id=\\'w40d\\'><button>W40 ok</button></dialog>'; document.body.append(w); document.getElementById('w40d').showModal(); 1";
        let snapshot = json!({"instance_id": i});
        vec![
            (
                "ISSUE-40 open a modal dialog over widgets",
                "evaluate_js",
                run(build),
                "",
            ),
            (
                "ISSUE-40 the modal dialog is marked",
                "snapshot",
                snapshot.clone(),
                "dialog [modal]",
            ),
            (
                "ISSUE-40 nothing behind the modal is listed",
                "find_in_snapshot",
                json!({"instance_id": i, "text": "W40 more"}),
                "No line of the snapshot",
            ),
            (
                "ISSUE-40 close the dialog",
                "evaluate_js",
                run("document.getElementById('w40d').close(); 1"),
                "",
            ),
            (
                "ISSUE-40 a progress bar shows its value",
                "snapshot",
                snapshot.clone(),
                ": \"40/100\"",
            ),
            (
                "ISSUE-40 a closed details says so",
                "snapshot",
                snapshot,
                "button \"W40 more\" [expanded=false]",
            ),
            (
                "ISSUE-40 remove the widgets",
                "evaluate_js",
                run("document.getElementById('w40').remove(); 1"),
                "",
            ),
        ]
    }

    /// #166: one second of a silent WAV made in the page (no binary in the
    /// repository) as the source of an `<audio>`, a `<video>` and a
    /// decorative video under `#m166`; answers once their metadata loaded.
    const MEDIA_166: &str = "const bcm166n = 8000, bcm166b = new ArrayBuffer(44 + bcm166n), bcm166d = new DataView(bcm166b); \
            [[0, 0x52494646], [8, 0x57415645], [12, 0x666d7420], [36, 0x64617461]].forEach(([at, v]) => bcm166d.setUint32(at, v)); \
            [[4, 36 + bcm166n], [16, 16], [24, 8000], [28, 8000], [40, bcm166n]].forEach(([at, v]) => bcm166d.setUint32(at, v, true)); \
            [[20, 1], [22, 1], [32, 1], [34, 8]].forEach(([at, v]) => bcm166d.setUint16(at, v, true)); \
            for (let k = 44; k < 44 + bcm166n; k++) bcm166d.setUint8(k, 128); \
            const bcm166url = URL.createObjectURL(new Blob([bcm166b], {type: 'audio/wav'})); \
            const bcm166m = document.createElement('div'); bcm166m.id = 'm166'; \
            bcm166m.innerHTML = '<audio controls aria-label=\\'M166 track\\'></audio><video controls width=\\'160\\' height=\\'90\\' aria-label=\\'M166 clip\\'></video><video autoplay muted loop width=\\'160\\' height=\\'90\\'></video>'; \
            document.body.append(bcm166m); const bcm166media = [...bcm166m.querySelectorAll('audio, video')]; \
            bcm166media.forEach(e => { e.src = bcm166url; }); \
            Promise.all(bcm166media.map(e => e.readyState >= 1 ? 1 : new Promise(ok => { e.onloadedmetadata = () => ok(1); })))";

    /// #166: snapshot lists `<audio>` and `<video>` with their playback
    /// state (paused with the time, then playing), named by their label,
    /// and leaves a decorative video out. The media is a silent WAV made
    /// in the page (no binary in the repository).
    fn media_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        let run = |expression: &str| json!({"instance_id": i, "expression": expression});
        let snapshot = json!({"instance_id": i, "selector": "#m166"});
        vec![
            (
                "#166 add audio and video",
                "evaluate_js",
                run(MEDIA_166),
                "",
            ),
            (
                "#166 an audio element shows its state and time",
                "snapshot",
                snapshot.clone(),
                "audio \"M166 track\" [paused] [controls] [time=0.0/1.0]",
            ),
            (
                "#166 a video element shows its state and time",
                "snapshot",
                snapshot.clone(),
                "video \"M166 clip\" [paused] [controls] [time=0.0/1.0]",
            ),
            (
                "#166 play the muted video",
                "evaluate_js",
                run(
                    "const v = document.querySelector('#m166 video'); v.muted = true; v.loop = true; v.play().then(() => 'played')",
                ),
                "played",
            ),
            (
                "#166 a playing video says so, without its time",
                "snapshot",
                snapshot.clone(),
                "video \"M166 clip\" [playing] [muted] [controls] [ref=",
            ),
            (
                "#166 a decorative video is left out",
                "find_in_snapshot",
                json!({"instance_id": i, "text": "video ["}),
                "No line of the snapshot",
            ),
            (
                "#166 remove the media",
                "evaluate_js",
                run("document.getElementById('m166').remove(); 1"),
                "",
            ),
        ]
    }

    /// ISSUE-38: date, time, range and colour inputs get their value; a
    /// range snaps it (noted), a malformed date is refused and keeps the
    /// value it had.
    fn valued_input_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        let fill = |selector: &str, text: &str| json!({"instance_id": i, "selector": selector, "text": text});
        let values = json!({"instance_id": i, "expression": "['vdate', 'vtime', 'vrange', 'vcolor'].map(id => document.getElementById(id).value).join(' ')"});
        vec![
            (
                "ISSUE-38 set a date",
                "fill_input",
                fill("#vdate", "2026-10-31"),
                "Successfully set the value",
            ),
            (
                "ISSUE-38 set a time",
                "fill_input",
                fill("#vtime", "13:45"),
                "Successfully set the value",
            ),
            (
                "ISSUE-38 set a range, snapped",
                "fill_input",
                fill("#vrange", "72"),
                "holds \"70\"",
            ),
            (
                "ISSUE-38 set a colour",
                "fill_input",
                fill("#vcolor", "#FF0000"),
                "Successfully set the value",
            ),
            (
                "ISSUE-38 a malformed date is refused",
                "fill_input",
                fill("#vdate", "31/10/2026"),
                "!it expects YYYY-MM-DD",
            ),
            (
                "ISSUE-38 the inputs hold the values",
                "evaluate_js",
                values,
                "2026-10-31 13:45 70 #ff0000",
            ),
        ]
    }

    /// ISSUE-37: a click waits for an element about to appear and for a
    /// control about to be enabled; one that stays disabled is refused and
    /// its handler never runs.
    fn late_element_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        let click = |selector: &str| json!({"instance_id": i, "selector": selector});
        let read = |expression: &str| json!({"instance_id": i, "expression": expression});
        vec![
            (
                "ISSUE-37 arm the late elements",
                "click_element",
                click("#arm"),
                "Successfully clicked",
            ),
            (
                "ISSUE-37 click an element about to appear",
                "click_element",
                click("#appear"),
                "Successfully clicked",
            ),
            (
                "ISSUE-37 click a control about to be enabled",
                "click_element",
                click("#soon"),
                "Successfully clicked",
            ),
            (
                "ISSUE-37 both handlers ran",
                "evaluate_js",
                read("window.__late"),
                "\"value\": 2",
            ),
            (
                "ISSUE-37 a disabled control is refused",
                "click_element",
                click("#never"),
                "!is disabled; nothing was clicked",
            ),
            (
                "ISSUE-37 its handler did not run",
                "evaluate_js",
                read("window.__never === undefined"),
                "true",
            ),
        ]
    }

    /// ISSUE-29: snapshot shows the value of ARIA comboboxes, spinbuttons
    /// and sliders.
    fn aria_value_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        let line = |regex: &str| json!({"instance_id": i, "regex": regex});
        vec![
            (
                "ISSUE-29 a combobox input shows its value",
                "find_in_snapshot",
                line(r#"combobox "Movie" \[ref=e\d+\]: "The Godfather""#),
                "1 matches",
            ),
            (
                "ISSUE-29 a combobox button shows its text",
                "find_in_snapshot",
                line(r#"combobox "Food" \[ref=e\d+\]: "Blueberry""#),
                "1 matches",
            ),
            (
                "ISSUE-29 a spinbutton shows its aria-valuetext",
                "find_in_snapshot",
                line(r#"spinbutton "Month" \[ref=e\d+\]: "October""#),
                "1 matches",
            ),
            (
                "ISSUE-29 a slider shows its aria-valuenow",
                "find_in_snapshot",
                line(r#"slider "Volume" \[ref=e\d+\]: "30""#),
                "1 matches",
            ),
        ]
    }

    /// ISSUE-33: a capture of one element is its size (the PNG header of
    /// a 123 x 45 px image).
    fn element_shot_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        let mut steps = vec![(
            "ISSUE-33 screenshot of one element",
            "capture_screenshot",
            json!({"instance_id": i, "selector": "#shot"}),
            "iVBORw0KGgoAAAANSUhEUgAAAHsAAAAt",
        )];
        steps.extend(scroll_shot_steps(&i));
        steps
    }

    /// ISSUE-89: element captures put the page's and the boxes' scroll
    /// back, and an element outside the page is refused (both browsers).
    fn scroll_shot_steps(i: &Value) -> Vec<Step> {
        // ISSUE-89: an element far down and one outside the page
        let add = "document.body.insertAdjacentHTML('beforeend', '<div id=\"w89\"><div style=\"height:3000px\"></div><p id=\"low89\">low</p><div id=\"box89\" style=\"height:100px;overflow:auto\"><div style=\"height:2000px\"></div><p id=\"deep89\">deep</p></div><p id=\"off89\" style=\"position:absolute;left:-500px;top:5px;width:20px;height:20px\">off</p></div>'); scrollTo(0, 0); 1";
        vec![
            (
                "ISSUE-89 elements far down and outside the page",
                "evaluate_js",
                json!({"instance_id": i, "expression": add}),
                "",
            ),
            (
                "ISSUE-89 a capture far down",
                "capture_screenshot",
                json!({"instance_id": i, "selector": "#low89"}),
                "iVBORw0KGgo",
            ),
            (
                "ISSUE-89 leaves the page where it was",
                "evaluate_js",
                json!({"instance_id": i, "expression": "scrollY"}),
                "\"value\": 0",
            ),
            (
                "ISSUE-89 a capture inside a scrolled box",
                "capture_screenshot",
                json!({"instance_id": i, "selector": "#deep89"}),
                "iVBORw0KGgo",
            ),
            (
                "ISSUE-89 leaves the box and the page where they were",
                "evaluate_js",
                json!({"instance_id": i, "expression": "document.getElementById('box89').scrollTop + scrollY"}),
                "\"value\": 0",
            ),
            (
                "ISSUE-89 an element outside the page is refused",
                "capture_screenshot",
                json!({"instance_id": i, "selector": "#off89"}),
                "!is outside the page",
            ),
            (
                "ISSUE-89 remove them",
                "evaluate_js",
                json!({"instance_id": i, "expression": "document.getElementById('w89').remove(); 1"}),
                "",
            ),
        ]
    }

    /// ISSUE-32: fill_input with append types after the content: a text
    /// field, a number field (no caret, retyped whole) and the model-driven
    /// rich text editor, which holds "rich-typed" from ISSUE-23.
    fn append_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        let append = |selector: &str, text: &str| json!({"instance_id": i, "selector": selector, "text": text, "append": true});
        let read = |expression: &str| json!({"instance_id": i, "expression": expression});
        vec![
            (
                "ISSUE-32 append to a text field",
                "fill_input",
                append("#app", " more"),
                "Successfully appended",
            ),
            (
                "ISSUE-32 the field holds both",
                "evaluate_js",
                read("document.getElementById('app').value"),
                "\"value\": \"draft more\"",
            ),
            (
                "ISSUE-32 append to a number field",
                "fill_input",
                append("#appn", "3"),
                "Successfully appended",
            ),
            (
                "ISSUE-32 the number is 123",
                "evaluate_js",
                read("document.getElementById('appn').value"),
                "\"value\": \"123\"",
            ),
            (
                "ISSUE-32 append in a rich text editor",
                "fill_input",
                append("#rich", "-more"),
                "Successfully appended",
            ),
            (
                "ISSUE-32 the editor's model holds both",
                "evaluate_js",
                read("window.__rich"),
                "\"value\": \"rich-typed-more\"",
            ),
        ]
    }

    /// ISSUE-26: a button shown only while its row is hovered is clicked.
    fn hover_reveal_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        vec![
            (
                "ISSUE-26 click a control shown on hover",
                "click_element",
                json!({"instance_id": i, "selector": "#more"}),
                "Successfully clicked",
            ),
            (
                "ISSUE-26 its handler ran",
                "evaluate_js",
                json!({"instance_id": i, "expression": "window.__more"}),
                "\"value\": 1",
            ),
        ]
    }

    /// ISSUE-25: a clickable container lists its links and buttons; a
    /// clickable with text only stays one named line.
    fn clickable_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        let scoped = |selector: &str| json!({"instance_id": i, "selector": selector});
        vec![
            (
                "ISSUE-25 a clickable container lists its contents",
                "snapshot",
                scoped("#card"),
                "\n  - link \"card-link\" [href=/card]",
            ),
            (
                "ISSUE-25 a plain clickable stays one named line",
                "snapshot",
                scoped("#plaincard"),
                "- clickable \"plain card text\" [ref=",
            ),
        ]
    }

    /// ISSUE-24: a styled checkbox under its own label's decoration is
    /// clicked; an element under something else is still refused.
    fn label_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        vec![
            (
                "ISSUE-24 click a checkbox covered by its label",
                "click_element",
                json!({"instance_id": i, "selector": "#sw"}),
                "Successfully clicked",
            ),
            (
                "ISSUE-24 the checkbox is checked",
                "evaluate_js",
                json!({"instance_id": i, "expression": "document.getElementById('sw').checked"}),
                "true",
            ),
            (
                "ISSUE-24 an element under another one is refused",
                "click_element",
                json!({"instance_id": i, "selector": "#covered"}),
                "!is covered by 'div'",
            ),
        ]
    }

    /// ISSUE-23: fill_input replaces the content of a model-driven rich
    /// text editor (its model, not only its DOM).
    fn rich_editor_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        vec![
            (
                "ISSUE-23 fill_input in a rich text editor",
                "fill_input",
                json!({"instance_id": i, "selector": "#rich", "text": "rich-typed"}),
                "Successfully",
            ),
            (
                "ISSUE-23 the editor's model holds the text",
                "evaluate_js",
                json!({"instance_id": i, "expression": "window.__rich"}),
                "\"value\": \"rich-typed\"",
            ),
        ]
    }

    /// ISSUE-21: a click whose handler fetches then updates the page waits
    /// for it, so the next read sees the update.
    fn settle_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        let read = "document.getElementById('lateout').textContent";
        vec![
            (
                "ISSUE-21 a click waits for the page to settle",
                "click_element",
                json!({"instance_id": i, "selector": "#late"}),
                "and settled after",
            ),
            (
                "ISSUE-21 the next read sees the update",
                "evaluate_js",
                json!({"instance_id": i, "expression": read}),
                "late:{",
            ),
        ]
    }

    /// A box of controls that change the page when clicked (#312): a menu
    /// inserted, a text revealed by a style, an alert after a fetch, a
    /// button that does nothing, one that opens a dialog, and a tip shown
    /// on hover.
    const CHANGES_PAGE: &str = "const d = document.createElement('div'); d.id = 'c312'; d.innerHTML = '<button id=\"m312\">C312 menu</button><button id=\"r312\">C312 reveal</button><p id=\"t312\" style=\"display:none\">C312 revealed</p><button id=\"f312\">C312 fetch</button><button id=\"n312\">C312 nothing</button><button id=\"a312\">C312 ask</button><div id=\"h312\" style=\"width:90px;height:20px\">C312 hover</div><p id=\"p312\" hidden>C312 tip</p>'; document.body.append(d); \
        const on = (id, f) => document.getElementById(id).addEventListener('click', f); \
        on('m312', () => { const m = document.createElement('ul'); m.setAttribute('role', 'menu'); m.innerHTML = '<li role=\"menuitem\">C312 rename</li>'; d.append(m); }); \
        on('r312', () => { document.getElementById('t312').style.display = 'block'; }); \
        on('f312', () => fetch(location.href).then(() => { const p = document.createElement('p'); p.setAttribute('role', 'alert'); p.textContent = 'C312 loaded'; d.append(p); })); \
        on('a312', () => alert('C312 sure?')); \
        document.getElementById('h312').addEventListener('mouseover', () => { document.getElementById('p312').hidden = false; }); 1";

    /// An action on an element: the step, the tool, the element, and what
    /// the reply must hold.
    type Action = (&'static str, &'static str, &'static str, &'static str);

    /// The actions of [`changes_steps`] on [`CHANGES_PAGE`].
    const CHANGES_CASES: [Action; 6] = [
        (
            "#312 a menu the click inserted",
            "click_element",
            "#m312",
            "- menuitem \"C312 rename\" [ref=",
        ),
        (
            "#312 a text a style revealed",
            "click_element",
            "#r312",
            "- text: C312 revealed",
        ),
        (
            "#312 an alert a fetch brought",
            "click_element",
            "#f312",
            "- text: C312 loaded",
        ),
        (
            "#312 nothing changed is said",
            "click_element",
            "#n312",
            "Outline changes observed during this call: none.",
        ),
        (
            "#312 a hover's changes too",
            "hover",
            "#h312",
            "- text: C312 tip",
        ),
        (
            "#312 a dialog leaves nothing to compare",
            "click_element",
            "#a312",
            "Outline changes observed during this call: not compared, the page does not answer",
        ),
    ];

    /// #312: with `report_changes`, a click's reply lists the outline
    /// lines that changed during the call: a menu its handler inserted, a
    /// text a style change revealed, an alert a fetch brought; `none` when
    /// nothing changed; a hover's too; and it says the outlines were not
    /// compared when the click opened a dialog.
    fn changes_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        let run = |expression: &str| json!({"instance_id": i, "expression": expression});
        let built: Step = ("#312 a changing page", "evaluate_js", run(CHANGES_PAGE), "");
        let acted = CHANGES_CASES
            .into_iter()
            .map(|(name, tool, selector, held)| {
                let args = json!({"instance_id": i, "selector": selector, "report_changes": true});
                (name, tool, args, held)
            });
        let accept = json!({"instance_id": i, "accept": true});
        let closed: Step = (
            "#312 close the dialog",
            "handle_dialog",
            accept,
            "Dialog accepted.",
        );
        let gone = run("document.getElementById('c312').remove(); 1");
        let removed: Step = ("#312 remove them", "evaluate_js", gone, "");
        std::iter::once(built)
            .chain(acted)
            .chain([closed, removed])
            .collect()
    }

    /// ISSUE-5: one fill_form call fills a text field, checks a box and
    /// fills a field inside the iframe.
    fn form_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        let fields = json!([
            {"selector": "#q", "value": "formed"},
            {"selector": "#cb", "value": "true"},
            {"selector": "#fr >>> #fq", "value": "framed-form"},
        ]);
        let effects = "document.querySelector('#q').value + document.querySelector('#cb').checked + document.querySelector('#fr').contentDocument.querySelector('#fq').value";
        vec![
            (
                "ISSUE-5 fill_form",
                "fill_form",
                json!({"instance_id": i, "fields": fields}),
                "Filled 3 fields.",
            ),
            (
                "ISSUE-5 fill_form effects",
                "evaluate_js",
                json!({"instance_id": i, "expression": effects}),
                "formedtrueframed-form",
            ),
        ]
        .into_iter()
        .chain(month_week_steps(&i))
        .chain(box_steps(&i))
        .chain(typed_tab_steps(&i))
        .collect()
    }

    /// #216: a tab in the text of fill_input is inserted as text on both
    /// browsers: the field holds it, and the page sees the keydown of the
    /// keys around it only (Firefox pressed a key named `"\t"`).
    fn typed_tab_steps(i: &Value) -> Vec<Step> {
        let add = "(() => { const e = document.createElement('textarea'); e.id = 'ta216'; window.keys216 = []; e.addEventListener('keydown', k => window.keys216.push(k.key)); document.body.append(e); return 'added'; })()";
        let read = "document.getElementById('ta216').value.replace('\\t', '<tab>') + ':' + window.keys216.join('+')";
        vec![
            (
                "#216 a textarea that records its keys",
                "evaluate_js",
                json!({"instance_id": i, "expression": add}),
                "added",
            ),
            (
                "#216 fill a text with a tab",
                "fill_input",
                json!({"instance_id": i, "selector": "#ta216", "text": "a\tb"}),
                "Successfully filled input '#ta216' with text.",
            ),
            (
                "#216 the tab is text, not a key",
                "evaluate_js",
                json!({"instance_id": i, "expression": read}),
                "a<tab>b:a+b",
            ),
        ]
    }

    /// #215: fill_form reports the state a box has after the click: a
    /// checked radio asked for `false` (not clicked) and a checkbox whose
    /// click handler cancels the change fail, instead of being reported
    /// in the wanted state.
    fn box_steps(i: &Value) -> Vec<Step> {
        let add = "document.body.insertAdjacentHTML('beforeend', '<input type=radio id=r215 checked><input type=checkbox id=c215 onclick=\"event.preventDefault()\">'); 'added'";
        let read = "'states:' + document.getElementById('r215').checked + document.getElementById('c215').checked";
        let fill = |selector: &str, value: &str| json!({"instance_id": i, "fields": [{"selector": selector, "value": value}]});
        vec![
            (
                "#215 a checked radio and a box that cancels its click",
                "evaluate_js",
                json!({"instance_id": i, "expression": add}),
                "added",
            ),
            (
                "#215 a checked radio is not clicked to uncheck it",
                "fill_form",
                fill("#r215", "false"),
                "!'#r215' is a checked radio",
            ),
            (
                "#215 a box the page keeps unchecked fails",
                "fill_form",
                fill("#c215", "true"),
                "!the page kept it unchecked",
            ),
            (
                "#215 the states the page holds",
                "evaluate_js",
                json!({"instance_id": i, "expression": read}),
                "states:truefalse",
            ),
        ]
    }

    /// #203: month and week inputs take a value in their format with one
    /// `input` and one `change` and refuse a malformed one, also on
    /// Firefox, which has no such inputs (they are text fields there).
    fn month_week_steps(i: &Value) -> Vec<Step> {
        let add = "for (const t of ['month', 'week']) { const e = document.createElement('input'); e.id = t + '203'; e.type = t; window['ev' + t] = []; for (const k of ['input', 'change']) e.addEventListener(k, () => window['ev' + t].push(k)); document.body.append(e); } 'added'";
        let read = "['month', 'week'].map(t => document.getElementById(t + '203').value + ':' + window['ev' + t].join('+')).join(' ')";
        let fill = |selector: &str, text: &str| json!({"instance_id": i, "selector": selector, "text": text});
        vec![
            (
                "#203 month and week inputs",
                "evaluate_js",
                json!({"instance_id": i, "expression": add}),
                "added",
            ),
            (
                "#203 fill a month",
                "fill_input",
                fill("#month203", "2026-10"),
                "Successfully set the value of '#month203'.",
            ),
            (
                "#203 fill a week",
                "fill_input",
                fill("#week203", "2026-W43"),
                "Successfully set the value of '#week203'.",
            ),
            (
                "#203 a malformed month is refused",
                "fill_input",
                fill("#month203", "not-a-month"),
                "!expects YYYY-MM",
            ),
            (
                "#203 a malformed week is refused",
                "fill_input",
                fill("#week203", "2026-43"),
                "!expects YYYY-Www",
            ),
            (
                "#203 values and events",
                "evaluate_js",
                json!({"instance_id": i, "expression": read}),
                "2026-10:input+change 2026-W43:input+change",
            ),
        ]
    }

    /// ISSUE-6: upload_file hands the file input a file of the repository
    /// (under the server's working directory, an upload root).
    fn upload_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        let manifest = format!("{}/Cargo.toml", env!("CARGO_MANIFEST_DIR"));
        vec![
            (
                "ISSUE-6 upload_file",
                "upload_file",
                json!({"instance_id": i, "selector": "#up", "paths": [manifest]}),
                "Set 1 file(s) on '#up': Cargo.toml.",
            ),
            (
                "ISSUE-6 the page read the file",
                "evaluate_js",
                json!({"instance_id": i, "expression": "window.__up"}),
                "Cargo.toml:",
            ),
            (
                "ISSUE-6 a file outside the roots is refused",
                "upload_file",
                json!({"instance_id": i, "selector": "#up", "paths": ["/etc/hostname"]}),
                "!",
            ),
        ]
    }

    /// #285: upload_file on a `<label>` sets the files of the file input it
    /// is for (by `for` or by wrapping it, the input hidden), which fires
    /// one change; the input's own checks apply and name the label, and a
    /// label of another kind of field keeps the plain error.
    fn upload_label_steps(instance: &str, base: &str) -> Vec<Step> {
        let i = json!(instance);
        let open = (
            "#285 a page of labelled file inputs",
            "open_tab",
            json!({"instance_id": i, "url": format!("{base}/upload285.html")}),
            "tab_id",
        );
        let close = (
            "#285 close its tab",
            "close_tab",
            json!({"instance_id": i, "tab_id": "$TAB"}),
            "closed_tab_id",
        );
        [vec![open], label_upload_steps(instance), vec![close]].concat()
    }

    /// One call of [`own_tab_steps`] ([`POINT_CALLS`], ...): (step, tool,
    /// its arguments as JSON, expected).
    type PointCall = (&'static str, &'static str, &'static str, &'static str);

    /// [`viewport_point_steps`] on its tab.
    const POINT_CALLS: [PointCall; 8] = [
        (
            "#284 click a point with Shift",
            "click_element",
            r#"{"x": 40, "y": 30, "modifiers": ["Shift"]}"#,
            "Clicked (with Shift) at the viewport point (40, 30).",
        ),
        (
            "#284 trusted events at that point",
            "evaluate_js",
            r#"{"expression": "__ev.filter(e => !e.startsWith('mousemove')).join(' ')"}"#,
            "mousedown:40,30:true:shift mouseup:40,30:true:shift click:40,30:true:shift",
        ),
        (
            "#284 hover a point",
            "hover",
            r#"{"x": 100, "y": 50}"#,
            "Moved the mouse to the viewport point (100, 50).",
        ),
        (
            "#284 the mouse is there",
            "evaluate_js",
            r#"{"expression": "__ev[__ev.length - 1] + '; ' + (window.__n = __ev.length, 'counted')"}"#,
            "mousemove:100,50:true; counted",
        ),
        (
            "#284 x without y is refused",
            "click_element",
            r#"{"x": 40}"#,
            "!x and y go together",
        ),
        (
            "#284 a point and a selector are refused",
            "hover",
            r##"{"selector": "#c", "x": 1, "y": 1}"##,
            "!not both",
        ),
        (
            "#284 a point outside the viewport is refused",
            "click_element",
            r#"{"x": 40, "y": 100000}"#,
            "!outside the viewport",
        ),
        (
            "#284 the refused calls sent nothing",
            "evaluate_js",
            r#"{"expression": "(__ev.length === window.__n) + '-same'"}"#,
            "true-same",
        ),
    ];

    /// #284: click_element and hover at a viewport point send trusted
    /// events there, on both browsers; a partial point, a point with a
    /// selector and one outside the viewport send nothing.
    fn viewport_point_steps(instance: &str, base: &str) -> Vec<Step> {
        let tab = (
            "#284 a canvas page",
            "/canvas284.html",
            "#284 close its tab",
        );
        own_tab_steps(instance, base, tab, &POINT_CALLS)
    }

    /// #287: a point over a frame of another origin clicks in the frame.
    const FRAME_POINT_CALLS: [PointCall; 2] = [
        (
            "#287 click a point over a frame of another origin",
            "click_element",
            r#"{"x": 20, "y": 15}"#,
            "Clicked at the viewport point (20, 15).",
        ),
        (
            "#287 the frame's button got it",
            "find_in_snapshot",
            r#"{"text": "xo clicked"}"#,
            "1 matches",
        ),
    ];

    /// A moment for the browser to report the script [`CSP288`] blocks:
    /// Firefox does over its debugger's connection, some ms after the page
    /// loaded on a busy machine.
    const BLOCK_REPORTED: PointCall = (
        "#288 a moment passes",
        "evaluate_js",
        r#"{"expression": "new Promise(r => setTimeout(() => r('waited'), 300))"}"#,
        "waited",
    );

    /// #288: an issue get_issues listed stays after a console `clear`,
    /// until get_issues' own; #292: and after the page logs more messages
    /// than the console keeps.
    const CONSOLE_CLEAR_CALLS: [PointCall; 8] = [
        BLOCK_REPORTED,
        (
            "#288 the blocked script is an issue",
            "get_issues",
            r#"{"code": "ContentSecurityPolicy"}"#,
            "[ContentSecurityPolicyIssue]",
        ),
        (
            "#292 the page logs 1100 messages",
            "evaluate_js",
            r#"{"expression": "for (let i = 0; i < 1100; i++) console.log('m' + i); 1"}"#,
            "",
        ),
        (
            "#292 the issue stays",
            "get_issues",
            r#"{"code": "ContentSecurityPolicy"}"#,
            "[ContentSecurityPolicyIssue]",
        ),
        (
            "#288 clear the console",
            "get_console_logs",
            r#"{"clear": true}"#,
            "console message(s)",
        ),
        (
            "#288 the issue stays",
            "get_issues",
            r#"{"code": "ContentSecurityPolicy"}"#,
            "[ContentSecurityPolicyIssue]",
        ),
        (
            "#288 get_issues clears it",
            "get_issues",
            r#"{"clear": true}"#,
            "[ContentSecurityPolicyIssue]",
        ),
        ("#288 it is gone", "get_issues", "{}", "0 issue(s)"),
    ];

    /// #299: a click whose fetch the page never reads settles once the
    /// response arrived (Chrome never says such a response finished).
    const UNREAD_FETCH_CALLS: [PointCall; 1] = [(
        "#299 a click fetching a response nobody reads settles",
        "click_element",
        r##"{"selector": "#b"}"##,
        "and settled after",
    )];

    /// #300: an issues `clear` brings back nothing a console `clear`
    /// removed: on Firefox the copies of the debugger's feed, which the
    /// first log call on the tab starts, come after both clears.
    const BOTH_CLEARS_CALLS: [PointCall; 6] = [
        BLOCK_REPORTED,
        (
            "#300 the blocked script is an issue",
            "get_issues",
            r#"{"code": "ContentSecurityPolicy"}"#,
            "[ContentSecurityPolicyIssue]",
        ),
        (
            "#300 clear the console",
            "get_console_logs",
            r#"{"clear": true}"#,
            "console message(s)",
        ),
        (
            "#300 clear the issues",
            "get_issues",
            r#"{"clear": true}"#,
            "issue(s)",
        ),
        (
            "#300 a moment passes",
            "evaluate_js",
            r#"{"expression": "new Promise(r => setTimeout(() => r('waited'), 1500))"}"#,
            "waited",
        ),
        (
            "#300 the console stays clear",
            "get_console_logs",
            "{}",
            "0 console message(s)",
        ),
    ];

    /// #286: elements hidden from assistive technology across a shadow
    /// boundary are not listed: only the shown image fails, and the named
    /// button passes.
    const AUDIT_HIDDEN_CALLS: [PointCall; 3] = [
        (
            "#286 one failing check",
            "audit_page",
            r#"{"categories": ["accessibility"]}"#,
            "1 failing check(s) (accessibility 1)",
        ),
        (
            "#286 one image without alt text",
            "audit_page",
            r#"{"categories": ["accessibility"]}"#,
            "\"count\": 1,",
        ),
        (
            "#286 the buttons pass",
            "audit_page",
            r#"{"categories": ["accessibility"]}"#,
            "\"passed\": [\n    \"button-name\",",
        ),
    ];

    /// #297: the back and forward mouse buttons reach the page as trusted
    /// events with button 3 and 4, on both browsers, and click once.
    const SIDE_BUTTON_CALLS: [PointCall; 5] = [
        (
            "#297 click with the back button",
            "click_element",
            r##"{"selector": "#s", "button": "back"}"##,
            "Successfully clicked (back button) on element '#s'",
        ),
        (
            "#297 the page got button 3",
            "evaluate_js",
            r#"{"expression": "__ev.join(' ')"}"#,
            "mousedown:3:true mouseup:3:true auxclick:3:true",
        ),
        (
            "#297 click with the forward button",
            "click_element",
            r##"{"selector": "#s", "button": "forward"}"##,
            "Successfully clicked (forward button) on element '#s'",
        ),
        (
            "#297 the page got button 4",
            "evaluate_js",
            r#"{"expression": "__ev.slice(3).join(' ')"}"#,
            "mousedown:4:true mouseup:4:true auxclick:4:true",
        ),
        (
            "#297 a side button clicks once",
            "click_element",
            r##"{"selector": "#s", "button": "back", "click_count": 2}"##,
            "!click_count must be 1 with the back and forward buttons",
        ),
    ];

    /// The tab of one group of [`frame_issue_audit_steps`]: (opening, path,
    /// closing) labels, and its calls.
    type OwnTab = (
        (&'static str, &'static str, &'static str),
        &'static [PointCall],
    );

    /// #286, #287, #288, #297, #299, #300, each in a tab of its own.
    const OWN_TABS: [OwnTab; 6] = [
        (
            (
                "#299 a page fetching on click",
                "/fetch299.html",
                "#299 close its tab",
            ),
            &UNREAD_FETCH_CALLS,
        ),
        (
            (
                "#287 a frame at the corner",
                "/xo-point.html",
                "#287 close its tab",
            ),
            &FRAME_POINT_CALLS,
        ),
        (
            (
                "#288 a page whose script is blocked",
                "/csp288.html",
                "#288 close its tab",
            ),
            &CONSOLE_CLEAR_CALLS,
        ),
        (
            (
                "#300 a page whose script is blocked",
                "/csp288.html",
                "#300 close its tab",
            ),
            &BOTH_CLEARS_CALLS,
        ),
        (
            (
                "#286 hidden shadow content",
                "/audit286.html",
                "#286 close its tab",
            ),
            &AUDIT_HIDDEN_CALLS,
        ),
        (
            (
                "#297 a target of side buttons",
                "/side297.html",
                "#297 close its tab",
            ),
            &SIDE_BUTTON_CALLS,
        ),
    ];

    /// [`OWN_TABS`], each in a tab of its own.
    fn frame_issue_audit_steps(instance: &str, base: &str) -> Vec<Step> {
        OWN_TABS
            .iter()
            .flat_map(|&(labels, calls)| own_tab_steps(instance, base, labels, calls))
            .collect()
    }

    /// `calls` in a tab of their own opened on `path` (`labels`: of the
    /// opening, the path, of the closing).
    fn own_tab_steps(
        instance: &str,
        base: &str,
        (opening, path, closing): (&'static str, &str, &'static str),
        calls: &[PointCall],
    ) -> Vec<Step> {
        let i = json!(instance);
        let open = (
            opening,
            "open_tab",
            json!({"instance_id": i, "url": format!("{base}{path}")}),
            "tab_id",
        );
        let close = (
            closing,
            "close_tab",
            json!({"instance_id": i, "tab_id": "$TAB"}),
            "closed_tab_id",
        );
        let calls = calls.iter().map(|&(label, tool, args, expected)| {
            let mut args: Value = serde_json::from_str(args).unwrap();
            args["instance_id"] = i.clone();
            args["tab_id"] = json!("$TAB");
            (label, tool, args, expected)
        });
        std::iter::once(open)
            .chain(calls)
            .chain(std::iter::once(close))
            .collect()
    }

    /// One call of [`LABEL_UPLOADS`]: (step, selector, files, expected) for
    /// `upload_file`, or (step, expression, 0, expected) for `evaluate_js`.
    type LabelUpload = (&'static str, &'static str, usize, &'static str);

    /// [`upload_label_steps`] on its tab, reading what the page got.
    const LABEL_UPLOADS: [LabelUpload; 8] = [
        (
            "#285 a label by for sets its hidden input",
            "#l1",
            1,
            "Set 1 file(s) on the file input of the <label> '#l1' (input#u1): Cargo.toml.",
        ),
        (
            "#285 its single-file input refuses two",
            "#l1",
            2,
            "!'#l1' is a <label> whose file input takes one file",
        ),
        (
            "#285 one change, the refused call changed nothing",
            "window.__u1 + ':' + window.__u1n",
            0,
            "1:Cargo.toml",
        ),
        (
            "#285 a wrapping label sets its input",
            "#l2",
            1,
            "<label> '#l2' (input#u2): Cargo.toml.",
        ),
        (
            "#285 the wrapped input got the file",
            "window.__u2",
            0,
            "Cargo.toml",
        ),
        (
            "#285 a disabled input is refused",
            "#l3",
            1,
            "!'#l3' is a <label> whose file input is disabled",
        ),
        (
            "#285 the disabled input stays empty",
            "document.getElementById('u3').files.length + '-files'",
            0,
            "0-files",
        ),
        (
            "#285 a label of a text field keeps the plain error",
            "#l4",
            1,
            "!'#l4' is not an <input type=file>",
        ),
    ];

    /// [`LABEL_UPLOADS`] as steps of `instance`.
    fn label_upload_steps(instance: &str) -> Vec<Step> {
        let manifest = format!("{}/Cargo.toml", env!("CARGO_MANIFEST_DIR"));
        let on = |key: &str, value: Value| {
            let mut args = json!({"instance_id": instance, "tab_id": "$TAB"});
            args[key] = value;
            args
        };
        let step = |&(label, target, files, expected): &LabelUpload| match files {
            0 => (
                label,
                "evaluate_js",
                on("expression", json!(target)),
                expected,
            ),
            n => {
                let mut args = on("selector", json!(target));
                args["paths"] = json!(vec![manifest.as_str(); n]);
                (label, "upload_file", args, expected)
            }
        };
        LABEL_UPLOADS.iter().map(step).collect()
    }

    /// ISSUE-13: save_pdf writes the first page to a file under the
    /// server's working directory (an upload root), and without a path
    /// returns the PDF in the reply.
    /// ISSUE-99: Chrome records a video of the tab while it changes;
    /// Firefox refuses with a capability error.
    fn video_steps(instance: &str, chrome: bool) -> Vec<Step> {
        let i = json!(instance);
        let start = json!({"instance_id": i, "action": "start", "frame_rate": 10});
        if !chrome {
            let refused = "!not available on Firefox";
            return vec![(
                "ISSUE-99 record_video on Firefox",
                "record_video",
                start,
                refused,
            )];
        }
        let path = format!("{}/target/e2e-{instance}.mp4", env!("CARGO_MANIFEST_DIR"));
        let animate = "(() => { let n = 0; window.__v99 = setInterval(() => { document.body.style.background = `hsl(${(n += 30) % 360} 80% 50%)`; }, 50); return 1; })()";
        let stop_animation = "(() => { clearInterval(window.__v99); document.body.style.background = ''; return 1; })()";
        vec![
            (
                "ISSUE-99 start recording",
                "record_video",
                start,
                "Recording the tab",
            ),
            (
                "ISSUE-99 the page changes",
                "evaluate_js",
                json!({"instance_id": i, "expression": animate}),
                "",
            ),
            ("ISSUE-99 let it record", "sleep", json!({}), ""),
            (
                "ISSUE-99 stop writes the video",
                "record_video",
                json!({"instance_id": i, "action": "stop", "path": path}),
                "(MP4) to",
            ),
            (
                "ISSUE-99 the page stops changing",
                "evaluate_js",
                json!({"instance_id": i, "expression": stop_animation}),
                "",
            ),
        ]
    }

    fn pdf_steps(instance: &str, chrome: bool) -> Vec<Step> {
        let i = json!(instance);
        // A file per browser: their suites run at once.
        let browser = if chrome { "chrome" } else { "firefox" };
        let path = format!(
            "{}/target/e2e-{instance}-{browser}.pdf",
            env!("CARGO_MANIFEST_DIR")
        );
        vec![
            (
                "ISSUE-13 save_pdf to a file",
                "save_pdf",
                json!({"instance_id": i, "path": path, "page_ranges": "1", "landscape": true}),
                "\"pages\": 1",
            ),
            (
                "ISSUE-13 save_pdf in the reply",
                "save_pdf",
                json!({"instance_id": i}),
                "-byte PDF",
            ),
        ]
    }

    /// ISSUE-7: hover, keys with modifiers, double and right clicks.
    fn key_and_pointer_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        let effects = "window.__hovered + '|' + window.__keys + '|' + document.querySelector('#pk').value + '|' + window.__dbl + ':' + window.__ctx";
        let mut steps = vec![
            (
                "ISSUE-7 hover",
                "hover",
                json!({"instance_id": i, "selector": "#hov"}),
                "Hovering over '#hov'",
            ),
            (
                "ISSUE-7 press a character",
                "press_key",
                json!({"instance_id": i, "selector": "#pk", "key": "a"}),
                "Pressed a in '#pk'.",
            ),
            (
                "ISSUE-7 press a shortcut",
                "press_key",
                json!({"instance_id": i, "key": "Enter", "modifiers": ["Control"]}),
                "Pressed Control+Enter in the focused element.",
            ),
            (
                "ISSUE-7 double click",
                "click_element",
                json!({"instance_id": i, "selector": "#dbl", "click_count": 2}),
                "2 clicks",
            ),
            (
                "ISSUE-7 right click",
                "click_element",
                json!({"instance_id": i, "selector": "#dbl", "button": "right"}),
                "right button",
            ),
            (
                "ISSUE-7 effects",
                "evaluate_js",
                json!({"instance_id": i, "expression": effects}),
                "true|a;Control^;Enter^;|a|1:true",
            ),
        ];
        steps.extend(input_effect_steps(instance));
        steps
    }

    /// ISSUE-81: the widgets of `input_effect_steps`, recording the Enter
    /// keys of the textarea and the wheel over the canvas.
    fn input_widgets_js() -> String {
        let html = r#"<div id="ie81"><textarea id="ta81"></textarea><canvas id="cv81" width="200" height="60"></canvas><input type="file" id="f81"><button id="p81" onclick="history.pushState({}, '', '/pushed81')">push81</button><button id="t210" onclick="throw new Error('thrown-210')">t210</button></div>"#;
        format!(
            "document.body.insertAdjacentHTML('afterbegin', {}); window.__url81 = location.href; window.__enter81 = 0; window.__wheel81 = 0; \
             ta81.addEventListener('keydown', e => {{ if (e.key === 'Enter') __enter81++; }}); \
             cv81.addEventListener('wheel', e => {{ __wheel81 += e.deltaY; e.preventDefault(); }}); 1",
            json!(html)
        )
    }

    /// ISSUE-81: a newline in a textarea is the Enter key, `wheel` turns
    /// the mouse wheel over a canvas, and a click that opens a file chooser
    /// or changes the URL without loading a page says so (both browsers).
    fn input_effect_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        let eval = |expression: &str| json!({"instance_id": i, "expression": expression});
        let mut steps = vec![
            (
                "ISSUE-81 input widgets",
                "evaluate_js",
                eval(&input_widgets_js()),
                "",
            ),
            (
                "ISSUE-81 a newline in a textarea",
                "fill_input",
                json!({"instance_id": i, "selector": "#ta81", "text": "l1\nl2"}),
                "Successfully filled",
            ),
            (
                "ISSUE-81 two lines, one Enter key",
                "evaluate_js",
                eval("ta81.value.split('\\n').length + ':' + __enter81"),
                "2:1",
            ),
            (
                "ISSUE-81 the wheel over a canvas",
                "scroll",
                json!({"instance_id": i, "selector": "#cv81", "wheel": true, "y": 120}),
                "Dispatched a wheel event (deltaX 0, deltaY 120)",
            ),
            (
                "ISSUE-81 the canvas got it",
                "evaluate_js",
                eval("__wheel81"),
                "120",
            ),
        ];
        steps.extend(input_note_steps(instance));
        steps
    }

    /// ISSUE-81: a click that opens a file chooser, or changes the URL
    /// without loading a page, says so; #210: so does one whose handler
    /// throws; the page's URL is put back.
    fn input_note_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        let eval = |expression: &str| json!({"instance_id": i, "expression": expression});
        let on = |selector: &str| json!({"instance_id": i, "selector": selector});
        let back =
            "history.replaceState({}, '', __url81); document.getElementById('ie81').remove(); 1";
        vec![
            (
                "ISSUE-81 a click opening a file chooser",
                "click_element",
                on("#f81"),
                "The action opened a file chooser",
            ),
            (
                "ISSUE-81 a click changing the URL",
                "click_element",
                on("#p81"),
                "The URL changed to ",
            ),
            (
                "#210 a click whose handler throws",
                "click_element",
                on("#t210"),
                "The page raised 1 uncaught error(s) while the action ran: Uncaught Error: thrown-210 (see get_console_logs).",
            ),
            (
                "ISSUE-81 back to the page's URL",
                "evaluate_js",
                eval(back),
                "",
            ),
        ]
    }

    /// ISSUE-51: a key written with its modifiers (Control+a, as agents
    /// write it) holds them: it selects the field's text, typed over next.
    fn key_combination_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        let value = "document.querySelector('#pk').value";
        vec![
            (
                "ISSUE-51 press Control+a",
                "press_key",
                json!({"instance_id": i, "selector": "#pk", "key": "Control+a"}),
                "Pressed Control+a in '#pk'.",
            ),
            (
                "ISSUE-51 type over the selection",
                "press_key",
                json!({"instance_id": i, "key": "z"}),
                "Pressed z",
            ),
            (
                "ISSUE-51 the field holds it alone",
                "evaluate_js",
                json!({"instance_id": i, "expression": value}),
                "\"value\": \"z\"",
            ),
        ]
    }

    /// ISSUE-8: a cookie and a localStorage item set, read by the page,
    /// listed and removed.
    fn storage_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        vec![
            (
                "ISSUE-8 set a cookie",
                "cookies",
                json!({"instance_id": i, "action": "set", "name": "e2e", "value": "cookie-v"}),
                "Set cookie 'e2e'",
            ),
            (
                "ISSUE-8 the page reads it",
                "evaluate_js",
                json!({"instance_id": i, "expression": "document.cookie"}),
                "e2e=cookie-v",
            ),
            (
                "ISSUE-8 get it, value hidden",
                "cookies",
                json!({"instance_id": i, "action": "get", "name": "e2e"}),
                "1 cookie(s) sent to",
            ),
            (
                "ISSUE-8 delete it",
                "cookies",
                json!({"instance_id": i, "action": "delete", "name": "e2e"}),
                "Deleted 1 cookie(s): e2e",
            ),
            (
                "ISSUE-8 set a storage item",
                "web_storage",
                json!({"instance_id": i, "action": "set", "key": "k", "value": "stored-v"}),
                "Set 'k' in the localStorage",
            ),
            (
                "ISSUE-8 get it with its value",
                "web_storage",
                json!({"instance_id": i, "action": "get", "key": "k", "show_values": true}),
                "\"value\": \"stored-v\"",
            ),
            (
                "ISSUE-8 clear the storage",
                "web_storage",
                json!({"instance_id": i, "action": "clear"}),
                "Cleared 1 item(s)",
            ),
        ]
    }

    /// ISSUE-61: the CPU performance tier the page reads (Chrome), and a
    /// capability error on Firefox, which has no navigator.cpuPerformance.
    fn cpu_tier_steps(i: &Value, chrome: bool) -> Vec<Step> {
        let read = match chrome {
            true => "\"cpu_performance\": 1",
            false => "!cpu_performance_tier not available on Firefox",
        };
        let low = json!({"instance_id": i, "cpu_performance_tier": "low"});
        vec![("ISSUE-61 a low CPU performance tier", "emulate", low, read)]
    }

    /// ISSUE-92: a phone viewport on a page without a viewport meta tag
    /// lays out at 980 px, and the reply says why (Chrome; Firefox has no
    /// mobile emulation and refuses it).
    fn mobile_layout_steps(i: &Value, chrome: bool) -> Vec<Step> {
        let phone = json!({"instance_id": i, "width": 390, "height": 844, "mobile": true});
        let expected = match chrome {
            true => "lays out at 980 px, wider than 390",
            false => "!mobile not available on Firefox",
        };
        let reset = json!({"instance_id": i, "reset": true});
        vec![
            ("ISSUE-92 a phone viewport", "emulate", phone, expected),
            ("ISSUE-92 reset", "emulate", reset, "Emulation reset"),
        ]
    }

    /// ISSUE-9: a phone-sized viewport at 2x, dark mode, throttling where
    /// the browser has it, then a reset.
    fn emulate_steps(instance: &str, chrome: bool) -> Vec<Step> {
        let i = json!(instance);
        let throttle = if chrome {
            "\"cpu_throttling\": 4.0"
        } else {
            "!cpu_throttling not available on Firefox: it cannot slow a tab's CPU. Nothing was changed."
        };
        vec![
            (
                "ISSUE-9 emulate a viewport",
                "emulate",
                json!({"instance_id": i, "width": 500, "height": 600, "device_scale_factor": 2.0}),
                "\"width\": 500",
            ),
            (
                "ISSUE-9 emulate dark mode",
                "emulate",
                json!({"instance_id": i, "color_scheme": "dark"}),
                "\"color_scheme\": \"dark\"",
            ),
            (
                "ISSUE-52 throttle CPU and network",
                "emulate",
                json!({"instance_id": i, "cpu_throttling": 4.0, "network_throttling": "fast-3g"}),
                throttle,
            ),
        ]
        .into_iter()
        .chain(cpu_tier_steps(&i, chrome))
        .chain(media_and_network_steps(&i))
        .chain(emulate_identity_steps(&i))
        .chain([(
            "ISSUE-9 reset",
            "emulate",
            json!({"instance_id": i, "reset": true}),
            "Emulation reset",
        )])
        .chain(after_reset_steps(&i))
        .chain(mobile_layout_steps(&i, chrome))
        .collect()
    }

    /// #366: reduced motion, print and the network throttling, on both
    /// browsers.
    fn media_and_network_steps(i: &Value) -> Vec<Step> {
        vec![
            (
                "#366 reduced motion, print and network throttling",
                "emulate",
                json!({"instance_id": i, "reduced_motion": true, "media": "print", "network_throttling": "fast-3g"}),
                "\"network_throttling\": \"fast-3g\"",
            ),
            (
                "#366 the page reads the media and waits the latency",
                "evaluate_js",
                json!({"instance_id": i, "expression": "const t = performance.now(); await (await fetch(location.href)).text(); [matchMedia('print').matches, matchMedia('(prefers-reduced-motion: reduce)').matches, performance.now() - t >= 562].join()"}),
                "true,true,true",
            ),
        ]
    }

    /// ISSUE-43: emulate adds to earlier calls, sets the user agent,
    /// locale, time zone and position, and refuses an unknown time zone.
    fn emulate_identity_steps(i: &Value) -> Vec<Step> {
        vec![
            (
                "ISSUE-43 a later call keeps the earlier ones",
                "emulate",
                json!({"instance_id": i, "device_scale_factor": 3.0}),
                "\"width\": 500",
            ),
            (
                "ISSUE-43 user agent, locale, time zone and position",
                "emulate",
                json!({"instance_id": i, "user_agent": "E2E-Agent/1", "locale": "fr-FR", "timezone": "Asia/Tokyo",
                    "geolocation": {"latitude": 40.4, "longitude": -3.7}}),
                "\"timezone\": \"Asia/Tokyo\"",
            ),
            (
                "ISSUE-43 the page reads the position",
                "evaluate_js",
                json!({"instance_id": i, "expression": "const p = await new Promise(r => navigator.geolocation.getCurrentPosition(r)); p.coords.latitude"}),
                "40.4",
            ),
            (
                "ISSUE-43 an unknown time zone changes nothing",
                "emulate",
                json!({"instance_id": i, "timezone": "Mars/Base"}),
                "!nothing was changed",
            ),
        ]
    }

    /// ISSUE-43: what a reset restores, and evaluate_js with top-level
    /// await and a symbol.
    fn after_reset_steps(i: &Value) -> Vec<Step> {
        vec![
            (
                "ISSUE-43 the reset restores the user agent",
                "evaluate_js",
                json!({"instance_id": i, "expression": "navigator.userAgent.includes('E2E-Agent')"}),
                "false",
            ),
            (
                "ISSUE-43 top-level await",
                "evaluate_js",
                json!({"instance_id": i, "expression": "const r = await fetch('/api'); r.json()"}),
                "\"ok\":true",
            ),
            (
                "ISSUE-43 a symbol is described",
                "evaluate_js",
                json!({"instance_id": i, "expression": "Symbol('e2e')"}),
                "Symbol(e2e)",
            ),
        ]
    }

    /// `evaluate_js` of a fetch of `url` plus a fresh suffix (never cached):
    /// its text, or `failed: <error>`.
    fn fresh_fetch(i: &Value, url: &str) -> Value {
        json!({"instance_id": i, "expression": format!(
            "fetch('{url}' + Date.now()).then(r => r.text(), e => 'failed: ' + e)")})
    }

    /// ISSUE-12: a mocked route answers a fetch, counts its hit and goes;
    /// then offline.
    /// ISSUE-75: a dedicated worker's request and console message reach
    /// the tab's logs, the message with its own level (Chrome lost the
    /// request and reported `console.log` as `info`).
    fn worker_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        let start = "new Promise(r => { const w = new Worker('/worker75.js'); w.onmessage = () => r('worker done'); })";
        vec![
            (
                "ISSUE-75 run a worker",
                "evaluate_js",
                json!({"instance_id": i, "expression": start}),
                "worker done",
            ),
            (
                "ISSUE-75 the worker's request is logged",
                "get_network_logs",
                json!({"instance_id": i, "url_filter": "from=worker75"}),
                "=> 200",
            ),
            (
                "ISSUE-75 the worker's console.log is a log",
                "get_console_logs",
                json!({"instance_id": i}),
                "[log] worker75-log",
            ),
        ]
    }

    /// The worker steps, the service worker's (Chrome: its restart too),
    /// then the error cause steps.
    fn worker_and_cause_steps(instance: &str, chrome: bool) -> Vec<Step> {
        let mut service = service_worker_steps(instance, chrome);
        if chrome {
            let unregister = service.pop();
            service.extend(service_worker_restart_steps(instance));
            service.extend(unregister);
        }
        [
            worker_steps(instance),
            service,
            error_cause_steps(instance, chrome),
        ]
        .concat()
    }

    /// #211 (Chrome), #213 (Firefox): the tab's service worker's console
    /// messages, from its install too, reach the tab's log, marked as its;
    /// on Chrome its own requests reach the network log (Firefox reports
    /// them to no protocol the server reads); it is unregistered after. Run
    /// after the #238 steps opened and closed two tabs of the tab's site:
    /// on Firefox their debuggers' unwatch ended the tab's watch of its
    /// service workers, and this console was lost.
    fn service_worker_steps(instance: &str, chrome: bool) -> Vec<Step> {
        let i = json!(instance);
        let register = "await navigator.serviceWorker.register('/sw211.js').then(r => new Promise(done => { \
            const w = r.installing || r.waiting || r.active; if (w.state === 'activated') return done('sw active'); \
            w.onstatechange = () => w.state === 'activated' && done('sw active'); }))";
        let unregister = "await navigator.serviceWorker.getRegistrations().then(all => Promise.all(all.map(r => r.unregister()))).then(() => 'unregistered')";
        let request = (
            "#211 its request is listed as its",
            "get_network_logs",
            json!({"instance_id": i, "url_filter": "from=sw211"}),
            "=> 200 OK [Fetch] [service worker]",
        );
        [
            (
                "#211 register a service worker",
                "evaluate_js",
                json!({"instance_id": i, "expression": register}),
                "sw active",
            ),
            (
                "#211 its install error is logged as its",
                "get_console_logs",
                json!({"instance_id": i}),
                "sw211-install-error @ ",
            ),
            (
                "#211 marked (service worker)",
                "get_console_logs",
                json!({"instance_id": i}),
                "sw211.js:1 (service worker)",
            ),
        ]
        .into_iter()
        .chain(chrome.then_some(request))
        .chain([(
            "#211 unregister it",
            "evaluate_js",
            json!({"instance_id": i, "expression": unregister}),
            "unregistered",
        )])
        .collect()
    }

    /// #214 (Chrome): a service worker stopped and started again (Chrome
    /// keeps its sessions and has it wait for the debugger) runs: it
    /// answers the page and its new messages are listed.
    fn service_worker_restart_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        let raw = |method: &str| json!({"instance_id": i, "method": method, "params": "{}"});
        let ping = "await new Promise(done => { navigator.serviceWorker.onmessage = e => done('sw214 ' + e.data); \
            navigator.serviceWorker.getRegistration().then(r => r.active.postMessage('ping')); \
            setTimeout(() => done('sw214 no answer'), 5000); })";
        vec![
            (
                "#214 watch the service workers",
                "send_cdp_command",
                raw("ServiceWorker.enable"),
                "",
            ),
            (
                "#214 stop them",
                "send_cdp_command",
                raw("ServiceWorker.stopAllWorkers"),
                "",
            ),
            (
                "#214 the worker starts again and answers",
                "evaluate_js",
                json!({"instance_id": i, "expression": ping}),
                "sw214 pong",
            ),
            (
                "#214 its message after the restart is listed",
                "get_console_logs",
                json!({"instance_id": i}),
                "sw214-woke @ ",
            ),
        ]
    }

    /// #192: an uncaught error's `cause` chain shows in get_console_logs on
    /// Chrome; Firefox reports the error without it (documented).
    fn error_cause_steps(instance: &str, chrome: bool) -> Vec<Step> {
        let i = json!(instance);
        let throw = "setTimeout(() => { throw new Error('outer192', {cause: new TypeError('inner192')}) }); 1";
        let expected = if chrome {
            "Caused by: TypeError: inner192"
        } else {
            "Uncaught Error: outer192"
        };
        vec![
            (
                "#192 throw an error with a cause",
                "evaluate_js",
                json!({"instance_id": i, "expression": throw}),
                "",
            ),
            ("#192 wait for the error", "sleep", json!({}), ""),
            (
                "#192 the error and its cause",
                "get_console_logs",
                json!({"instance_id": i}),
                expected,
            ),
        ]
    }

    /// ISSUE-78: a redirected request is found by its first URL and says
    /// it was redirected; a request body is kept (Firefox lost it); a CORS
    /// block names its reason (Chrome said only net::ERR_FAILED, Firefox
    /// showed 200 OK).
    fn request_detail_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        let run = "(async () => { const r = await fetch('/hop78'); await fetch('/api?post78', {method: 'POST', body: 'body-78'}); \
            let cors = 'read'; try { await fetch('http://localhost:' + location.port + '/api?cors78'); } catch (e) { cors = 'blocked'; } \
            return r.status + ' ' + cors; })()";
        let shown = json!({"instance_id": i, "url_filter": "post78", "include_details": true, "include_sensitive_headers": true});
        vec![
            (
                "ISSUE-78 a redirect, a POST and a CORS block",
                "evaluate_js",
                json!({"instance_id": i, "expression": run}),
                "200 blocked",
            ),
            (
                "ISSUE-78 the redirect is found by its first URL",
                "get_network_logs",
                json!({"instance_id": i, "url_filter": "/hop78"}),
                "after-hop78 => 200",
            ),
            (
                "ISSUE-78 the summary says it was redirected",
                "get_network_logs",
                json!({"instance_id": i, "url_filter": "/hop78"}),
                "(after 1 redirect from ",
            ),
            (
                "ISSUE-78 the request body is kept",
                "get_network_logs",
                shown,
                "\"request_post_data\": \"body-78\"",
            ),
            (
                "ISSUE-78 the CORS block names its reason",
                "get_network_logs",
                json!({"instance_id": i, "url_filter": "cors78"}),
                "blocked by CORS: ",
            ),
        ]
    }

    fn network_steps(instance: &str, chrome: bool) -> Vec<Step> {
        let i = json!(instance);
        let fetch = |url: &str| fresh_fetch(&i, url);
        let route = json!({"instance_id": i, "url_pattern": "*/api/mocked*",
            "body": "from-the-route", "content_type": "text/plain"});
        let mut steps = vec![
            (
                "ISSUE-12 mock_route",
                "mock_route",
                route,
                "Route route-1 added",
            ),
            (
                "ISSUE-12 the route answers",
                "evaluate_js",
                fetch("/api/mocked?"),
                "from-the-route",
            ),
            (
                "ISSUE-12 list_routes counts the hit",
                "list_routes",
                json!({"instance_id": i}),
                "\"hits\": 1",
            ),
            (
                "ISSUE-12 remove_route",
                "remove_route",
                json!({"instance_id": i}),
                "0 left",
            ),
        ];
        // Before remove_route: offline with the route on.
        let at = steps.len() - 1;
        steps.splice(at..at, offline_route_steps(&i, chrome));
        steps.extend(offline_steps(&i));
        steps.extend(route_answer_steps(&i));
        steps.extend(burst_route_steps(&i));
        steps.extend(abort_route_steps(&i, chrome));
        steps
    }

    /// #212: a route that aborts fails its requests with a network error:
    /// `fetch()` rejects and the network log says how, Chrome with the
    /// reason asked; Firefox refuses a reason it cannot give.
    fn abort_route_steps(i: &Value, chrome: bool) -> Vec<Step> {
        let read = "fetch('/api/abort212?' + Date.now()).then(r => 'status ' + r.status, e => 'rejected ' + e.name)";
        let (reason, added, logged, other) = match chrome {
            true => (
                "connection_refused",
                "fail with net::ERR_CONNECTION_REFUSED",
                "=> failed: net::ERR_CONNECTION_REFUSED",
                "fail with net::ERR_BLOCKED_BY_CLIENT",
            ),
            false => (
                "failed",
                "fail with a network error (NS_ERROR_ABORT)",
                "=> failed: NS_ERROR_ABORT",
                "!cannot choose why a request fails",
            ),
        };
        let route = |pattern: &str, reason: &str| json!({"instance_id": i, "url_pattern": pattern, "abort": true, "error_reason": reason});
        let on = json!({"instance_id": i});
        vec![
            (
                "#212 a route that aborts",
                "mock_route",
                route("*/api/abort212*", reason),
                added,
            ),
            (
                "#212 fetch() rejects",
                "evaluate_js",
                json!({"instance_id": i, "expression": read}),
                "rejected TypeError",
            ),
            (
                "#212 the log says how it failed",
                "get_network_logs",
                json!({"instance_id": i, "url_filter": "abort212"}),
                logged,
            ),
            (
                "#212 list_routes names the error",
                "list_routes",
                on.clone(),
                "\"error\": ",
            ),
            (
                "#212 a reason Firefox cannot give",
                "mock_route",
                route("*/x212*", "blocked_by_client"),
                other,
            ),
            ("#212 remove the routes", "remove_route", on, "0 left"),
        ]
    }

    /// #194: a mocked status without a registered reason phrase (299)
    /// reaches the page on both browsers (Chrome left the request paused).
    /// #195: removing a route with 50 requests in flight leaves none
    /// pending (Firefox kept those its intercept had blocked).
    fn route_answer_steps(i: &Value) -> Vec<Step> {
        let read = "fetch('/api/status194?' + Date.now()).then(r => 'status ' + r.status, e => 'failed: ' + e)";
        let start = "window.__settled195 = null; Promise.allSettled([...Array(50)].map((_, n) => fetch('/slow195?' + n + '-' + Date.now()))).then(all => { window.__settled195 = all.filter(r => r.status === 'fulfilled').length }); 'started'";
        let settled = "await new Promise(done => { const until = Date.now() + 8000; const check = () => window.__settled195 !== null || Date.now() > until ? done('settled ' + window.__settled195) : setTimeout(check, 100); check(); })";
        vec![
            (
                "#195 a route that matches nothing",
                "mock_route",
                json!({"instance_id": i, "url_pattern": "*/never-requested195*", "body": "m"}),
                "Route route-",
            ),
            (
                "#195 50 slow requests in flight",
                "evaluate_js",
                json!({"instance_id": i, "expression": start}),
                "started",
            ),
            (
                "#195 remove_route at once",
                "remove_route",
                json!({"instance_id": i}),
                "0 left",
            ),
            (
                "#195 every request settles",
                "evaluate_js",
                json!({"instance_id": i, "expression": settled}),
                "settled 50",
            ),
            (
                "#194 a mocked 299",
                "mock_route",
                json!({"instance_id": i, "url_pattern": "*/api/status194*", "status": 299, "body": "odd"}),
                "get 299",
            ),
            (
                "#194 the page gets the 299",
                "evaluate_js",
                json!({"instance_id": i, "expression": read}),
                "status 299",
            ),
            (
                "#194 remove the route",
                "remove_route",
                json!({"instance_id": i}),
                "0 left",
            ),
        ]
    }

    /// A burst of 3000 requests to a route is answered whole: the answering
    /// task fell behind its events past 1000 to 3000 requests and left the
    /// rest held for ever, and on Chrome, sharing the browser connection's
    /// events, later in a long session (this one) at 2000.
    fn burst_route_steps(i: &Value) -> Vec<Step> {
        let burst = "window.__burst = 0; for (let n = 0; n < 3000; n++) fetch('/api/burst?' + n).then(r => r.text()).then(() => {}, () => {}).then(() => window.__burst++); 'started'";
        let burst_settled = "await new Promise(done => { const until = Date.now() + 8000; const check = () => window.__burst === 3000 || Date.now() > until ? done('settled ' + window.__burst) : setTimeout(check, 100); check(); })";
        vec![
            (
                "burst a route",
                "mock_route",
                json!({"instance_id": i, "url_pattern": "*/api/burst*", "body": "b"}),
                "Route route-",
            ),
            (
                "burst 3000 requests at once",
                "evaluate_js",
                json!({"instance_id": i, "expression": burst}),
                "started",
            ),
            (
                "burst every request is answered",
                "evaluate_js",
                json!({"instance_id": i, "expression": burst_settled}),
                "settled 3000",
            ),
            (
                "burst remove the route",
                "remove_route",
                json!({"instance_id": i}),
                "0 left",
            ),
        ]
    }

    /// ISSUE-108: Chrome answers a mocked route while offline; Firefox
    /// fails its request too, and set_offline says so.
    fn offline_route_steps(i: &Value, chrome: bool) -> Vec<Step> {
        vec![
            (
                "ISSUE-108 offline with a route",
                "set_offline",
                json!({"instance_id": i, "offline": true}),
                if chrome {
                    "\"navigator_online\": false"
                } else {
                    "mocked routes do not answer while it is offline"
                },
            ),
            (
                "ISSUE-108 the route while offline",
                "evaluate_js",
                fresh_fetch(i, "/api/mocked?"),
                if chrome { "from-the-route" } else { "failed: " },
            ),
            (
                "ISSUE-108 back online",
                "set_offline",
                json!({"instance_id": i, "offline": false}),
                "online again",
            ),
        ]
    }

    /// ISSUE-12: offline makes an uncached fetch fail, then online again.
    fn offline_steps(i: &Value) -> Vec<Step> {
        vec![
            (
                "ISSUE-12 set_offline",
                "set_offline",
                json!({"instance_id": i, "offline": true}),
                "\"navigator_online\": false",
            ),
            (
                "ISSUE-12 offline fetch fails",
                "evaluate_js",
                fresh_fetch(i, "/api/fresh?"),
                "failed: ",
            ),
            (
                "ISSUE-12 back online",
                "set_offline",
                json!({"instance_id": i, "offline": false}),
                "online again",
            ),
        ]
    }

    /// ISSUE-57: metrics after a garbage collection (Chrome collects
    /// first; Firefox reads them and notes it cannot).
    fn memory_steps(instance: &str) -> Vec<Step> {
        vec![(
            "ISSUE-57 metrics after a garbage collection",
            "get_performance_metrics",
            json!({"instance_id": instance, "collect_garbage": true}),
            "Nodes",
        )]
    }

    /// Observation steps: console, network, screenshot, DOM.
    fn observation_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        vec![
            (
                "ISSUE-19 console log: object preview and location",
                "get_console_logs",
                json!({"instance_id": i}),
                "[log] hello from e2e {n: 1} @ http",
            ),
            (
                "ISSUE-19 console error: uncaught",
                "get_console_logs",
                json!({"instance_id": i}),
                "Uncaught Error: boom-e2e",
            ),
            (
                "ISSUE-18 network: one line per request",
                "get_network_logs",
                json!({"instance_id": i, "url_filter": "/api"}),
                "/api => 200",
            ),
            (
                "ISSUE-18 network details on demand",
                "get_network_logs",
                json!({"instance_id": i, "url_filter": "/api", "include_details": true}),
                "\"response_headers\"",
            ),
            (
                "metrics",
                "get_performance_metrics",
                json!({"instance_id": i}),
                "Nodes",
            ),
            // Base64 of the PNG signature.
            (
                "screenshot is a PNG",
                "capture_screenshot",
                json!({"instance_id": i}),
                "iVBORw0KGgo",
            ),
            (
                "inspect_dom",
                "inspect_dom",
                json!({"instance_id": i, "query": "needle"}),
                "Found",
            ),
        ]
    }

    /// FWS: the WebSocket page's frames reach get_network_logs.
    fn websocket_steps(instance: &str, base: &str) -> Vec<Step> {
        let i = json!(instance);
        vec![
            (
                "navigate to the WebSocket page",
                "navigate",
                json!({"instance_id": i, "url": format!("{base}/ws.html")}),
                "ws.html",
            ),
            ("wait for the echo", "sleep", json!({}), ""),
            (
                "websocket frames",
                "get_network_logs",
                json!({"instance_id": i, "type_filter": "websocket", "ws_content_filter": "hello-ws"}),
                "hello-ws",
            ),
            (
                "back to the test page",
                "navigate",
                json!({"instance_id": i, "url": format!("{base}/")}),
                "Navigated to",
            ),
            ("wait for the page again", "sleep", json!({}), ""),
        ]
    }

    /// ISSUE-30: drag moves an HTML5 draggable onto its drop target and a
    /// pointer-driven knob onto a zone, then the test page comes back.
    fn drag_steps(instance: &str, base: &str) -> Vec<Step> {
        let i = json!(instance);
        let drag = |from: &str, to: &str| json!({"instance_id": i, "from": from, "to": to});
        let read = |expression: &str| json!({"instance_id": i, "expression": expression});
        vec![
            (
                "ISSUE-30 open the drag page",
                "navigate",
                json!({"instance_id": i, "url": format!("{base}/drag.html")}),
                "Navigated to",
            ),
            (
                "ISSUE-30 HTML5 drag and drop",
                "drag",
                drag("#src", "#dst"),
                "Dragged '#src' onto '#dst'",
            ),
            (
                "ISSUE-30 the target got the data",
                "evaluate_js",
                read("window.__html5"),
                "dropped:payload",
            ),
            (
                "ISSUE-30 pointer drag",
                "drag",
                drag("#knob", "#zone"),
                "Dragged '#knob' onto '#zone'",
            ),
            (
                "ISSUE-30 the knob landed in the zone",
                "evaluate_js",
                read("window.__pointer"),
                "\"value\": \"dropped\"",
            ),
            (
                "ISSUE-30 back to the test page",
                "navigate",
                json!({"instance_id": i, "url": format!("{base}/")}),
                "Navigated to",
            ),
        ]
    }

    /// #247: a page with an `<object>` document still has its status in
    /// navigate's reply (on Firefox the object's request, which carries the
    /// page's navigation and is never reported answered, took its place).
    fn object_page_steps(instance: &str, base: &str) -> Vec<Step> {
        let to = |path: &str| json!({"instance_id": instance, "url": format!("{base}{path}")});
        vec![
            (
                "#247 a page with an <object> keeps its status",
                "navigate",
                to("/object247.html"),
                "\"status\": 200",
            ),
            (
                "#247 back to the test page",
                "navigate",
                to("/"),
                "Navigated to",
            ),
        ]
    }

    /// ISSUE-27: snapshot reads a frame of another origin with frame refs,
    /// and the input tools act in it through them.
    fn cross_origin_steps(instance: &str, base: &str) -> Vec<Step> {
        let i = json!(instance);
        let at = |selector: &str| json!({"instance_id": i, "selector": selector});
        vec![
            (
                "ISSUE-27 open a page with a frame of another origin",
                "navigate",
                json!({"instance_id": i, "url": format!("{base}/xo-top.html")}),
                "Navigated to",
            ),
            (
                "ISSUE-27 snapshot reads the frame",
                "snapshot",
                json!({"instance_id": i}),
                "button \"inner button\" [ref=f1e1]",
            ),
            (
                "ISSUE-27 click in the frame",
                "click_element",
                at("f1e1"),
                "Successfully clicked",
            ),
            (
                "ISSUE-27 fill a field in the frame",
                "fill_input",
                json!({"instance_id": i, "selector": "f1 >>> #iq", "text": "xo-typed"}),
                "Successfully filled",
            ),
            (
                "ISSUE-27 press a key in the frame",
                "press_key",
                json!({"instance_id": i, "selector": "f1e2", "key": "!"}),
                "Pressed !",
            ),
        ]
    }

    /// ISSUE-36: the console and requests of a frame of another origin
    /// (out of process on Chrome) are the tab's, response bodies included.
    fn frame_observation_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        let framed = json!({"instance_id": i, "url_filter": "from-frame", "include_details": true});
        vec![
            (
                "ISSUE-36 the frame's console message",
                "get_console_logs",
                json!({"instance_id": i}),
                "xo inner log",
            ),
            (
                "ISSUE-36 the frame's request and its body",
                "get_network_logs",
                framed,
                r#""response_body": "{\"ok\":true}""#,
            ),
        ]
    }

    /// ISSUE-36: the debugger reaches the script of a frame of
    /// another origin: found, a breakpoint by URL binds in it, a click in
    /// the frame pauses there, and evaluate, step and resume act there.
    fn frame_debugger_steps(instance: &str, base: &str) -> Vec<Step> {
        let i = json!(instance);
        let script = format!("{}/xo-inner.js", base.replace("127.0.0.1", "localhost"));
        let bp = json!({"instance_id": i, "url": script, "line_number": 1});
        let id = json!({"instance_id": i});
        vec![
            (
                "ISSUE-36 search the frame's script",
                "search_scripts",
                json!({"instance_id": i, "query": "const doubled"}),
                "const doubled = n * 2",
            ),
            (
                "ISSUE-36 a breakpoint binds in the frame",
                "set_breakpoint",
                bp,
                "\"resolved\": true",
            ),
            (
                "ISSUE-36 a click pauses in the frame",
                "click_element",
                json!({"instance_id": i, "selector": "f1 >>> #ibp"}),
                "paused in the debugger",
            ),
            (
                "ISSUE-36 evaluate in the frame's pause",
                "evaluate_on_call_frame",
                json!({"instance_id": i, "expression": "n * 2"}),
                "42",
            ),
            (
                "ISSUE-36 step in the frame",
                "step_over",
                id.clone(),
                "Stepped",
            ),
            ("ISSUE-36 resume the frame", "resume", id.clone(), "resumed"),
            (
                "ISSUE-36 remove the frame's breakpoint",
                "remove_breakpoint",
                json!({"instance_id": i, "breakpoint_id": "bp-1"}),
                "removed",
            ),
            (
                "ISSUE-36 the handler finished",
                "find_in_snapshot",
                json!({"instance_id": i, "text": "xo 42"}),
                "1 matches",
            ),
        ]
    }

    /// ISSUE-27: what the cross-origin steps did shows in the frame's
    /// outline and in a search; then the test page comes back.
    fn cross_origin_result_steps(instance: &str, base: &str) -> Vec<Step> {
        let i = json!(instance);
        let at = |selector: &str| json!({"instance_id": i, "selector": selector});
        vec![
            (
                "ISSUE-27 the frame holds the text",
                "snapshot",
                at("f1"),
                "textbox \"inner field\" [ref=f1e2]: \"xo-typed!\"",
            ),
            (
                "ISSUE-27 find_in_snapshot searches the frame",
                "find_in_snapshot",
                json!({"instance_id": i, "text": "xo clicked"}),
                "1 matches",
            ),
            (
                "ISSUE-27 a bare frame is no element",
                "click_element",
                at("f1"),
                "!names a frame, not an element",
            ),
            (
                "ISSUE-27 back to the test page",
                "navigate",
                json!({"instance_id": i, "url": format!("{base}/")}),
                "Navigated to",
            ),
        ]
    }

    /// Steps on pages other than the test page, form issues, then the
    /// errors agents' mistakes get, back on the test page.
    fn other_page_and_error_steps(instance: &str, base: &str, chrome: bool) -> Vec<Step> {
        [
            other_page_steps(instance, base),
            form_issue_steps(instance, base, chrome),
            upload_label_steps(instance, base),
            viewport_point_steps(instance, base),
            frame_issue_audit_steps(instance, base),
            agent_error_steps(instance, base),
        ]
        .concat()
    }

    /// Mistakes agents made in real sessions, each answered with what went
    /// wrong and what to do instead, on both browsers (back on the test
    /// page first: the steps before may have left it).
    fn agent_error_steps(instance: &str, base: &str) -> Vec<Step> {
        let i = json!(instance);
        let click = |selector: &str| json!({"instance_id": i, "selector": selector});
        let mut steps = vec![
            (
                "AUD-IN-28 back to the test page",
                "navigate",
                json!({"instance_id": i, "url": format!("{base}/")}),
                "Navigated to",
            ),
            (
                "AUD-IN-28 a Playwright selector says what it is",
                "click_element",
                click("button:has-text(\"Go\")"),
                "!':has-text' is Playwright syntax, not CSS",
            ),
            (
                "AUD-IN-28 an XPath says what it is",
                "click_element",
                click("//button"),
                "!XPath is not CSS",
            ),
        ];
        steps.extend(unreachable_steps(instance));
        steps.extend(first_match_steps(instance));
        steps.extend(evaluation_error_steps(instance, base));
        steps
    }

    /// AUD-EV-25, AUD-EV-26: code declaring a `const` runs twice, a
    /// top-level `return` runs, and code that reloads the page while it
    /// awaits says so (then back on the test page).
    fn evaluation_error_steps(instance: &str, base: &str) -> Vec<Step> {
        let i = json!(instance);
        let run = |expression: &str| json!({"instance_id": i, "expression": expression});
        let reload = "location.reload(); await new Promise(r => setTimeout(r, 2000)); 1";
        vec![
            (
                "AUD-EV-25 code declaring a const runs",
                "evaluate_js",
                run("const m25 = 1; m25 + 1"),
                "\"value\": 2",
            ),
            (
                "AUD-EV-25 the same code runs again",
                "evaluate_js",
                run("const m25 = 1; m25 + 1"),
                "\"value\": 2",
            ),
            (
                "AUD-EV-25 a top-level return",
                "evaluate_js",
                run("{ const a = 5; return a * 2 }"),
                "\"value\": 10",
            ),
            (
                "AUD-EV-26 code that reloads the page while it awaits says so",
                "evaluate_js",
                run(reload),
                "!the page navigated (or its tab closed) while the code ran",
            ),
            (
                "AUD-EV-26 back to the test page",
                "navigate",
                json!({"instance_id": i, "url": format!("{base}/")}),
                "Navigated to",
            ),
        ]
    }

    /// AUD-IN-31, AUD-IN-32: a wait_for timeout on a selector whose first
    /// match is hidden says only the first counts; 'state' with a text
    /// points to text_gone.
    fn first_match_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        let fixtures = r#"document.body.insertAdjacentHTML('beforeend', '<ul id="list31"><li style="display:none">ad</li><li>p1</li><li>p2</li></ul>'); 1"#;
        vec![
            (
                "AUD-IN-31 fixtures",
                "evaluate_js",
                json!({"instance_id": i, "expression": fixtures}),
                "\"value\": 1",
            ),
            (
                "AUD-IN-31 a timeout on several matches says only the first counts",
                "wait_for",
                json!({"instance_id": i, "selector": "#list31 li", "timeout_ms": 300}),
                "!The selector matches 3 elements and only the first counts",
            ),
            (
                "AUD-IN-32 'state' with a text points to text_gone",
                "wait_for",
                json!({"instance_id": i, "text": "p1", "state": "hidden"}),
                "!give it as 'text_gone'",
            ),
        ]
    }

    /// AUD-IN-29, AUD-IN-30: a click whose point reaches an ancestor says
    /// why, and an off-screen radio button names its visible label.
    fn unreachable_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        let click = |selector: &str| json!({"instance_id": i, "selector": selector});
        let fixtures = r#"document.body.insertAdjacentHTML('beforeend', '<style>#ov29{position:relative;display:block}#ov29::after{content:"";position:absolute;inset:0}</style><main id="pe29"><button id="b29" style="pointer-events:none">pe</button></main><main id="pa29" style="pointer-events:none"><button id="d29">inner</button></main><main id="ov29"><button id="c29">under</button></main><input type="radio" id="r30" style="position:absolute;left:-9999px"><label for="r30">r30 label</label>'); 1"#;
        vec![
            (
                "AUD-IN-29 fixtures",
                "evaluate_js",
                json!({"instance_id": i, "expression": fixtures}),
                "\"value\": 1",
            ),
            (
                "AUD-IN-29 an element without pointer events says so",
                "click_element",
                click("#b29"),
                "!it takes no pointer events (pointer-events: none), so its ancestor 'main#pe29' would",
            ),
            (
                "AUD-IN-29 the ancestor without pointer events is named",
                "click_element",
                click("#d29"),
                "!its ancestor 'main#pa29' takes no pointer events",
            ),
            (
                "AUD-IN-29 a layer the ancestor draws over it",
                "click_element",
                click("#c29"),
                "!'main#ov29' draws something over it",
            ),
            (
                "AUD-IN-30 an off-screen radio button names its visible label",
                "click_element",
                click("#r30"),
                r#"!Its label 'label[for="r30"]' ("r30 label") is visible"#,
            ),
        ]
    }

    /// The steps on widgets that need more than a plain click or typing:
    /// ARIA values, late or disabled elements, valued inputs, custom
    /// editors, iframes, appended text.
    fn widget_steps(instance: &str) -> Vec<Step> {
        [
            aria_value_steps(instance),
            widget_state_steps(instance),
            media_steps(instance),
            select_option_steps(instance),
            invalid_field_steps(instance),
            required_field_steps(instance),
            drag_ref_steps(instance),
            audit_steps(instance),
            multiple_select_steps(instance),
            opened_tab_steps(instance),
            self_close_steps(instance),
            url_check_steps(instance),
            placeholder_steps(instance),
            late_element_steps(instance),
            valued_input_steps(instance),
            custom_editor_steps(instance),
            frame_focus_steps(instance),
            append_steps(instance),
        ]
        .concat()
    }

    /// ISSUE-39: a URL the browser saves (a CSV, without
    /// Content-Disposition) fails as a download on both browsers.
    fn download_steps(instance: &str, base: &str) -> Vec<Step> {
        let i = json!(instance);
        let to = json!({"instance_id": i, "url": format!("{base}/data.csv")});
        let link = "{ const link = document.createElement('a'); link.id = 'dl77'; link.href = '/data.csv?e2e77'; link.textContent = 'save'; document.body.prepend(link); } 1";
        vec![
            (
                "ISSUE-39 a saved type is a download",
                "navigate",
                to,
                "!the URL is a download",
            ),
            // ISSUE-77: a click that downloads a file says where it went
            (
                "ISSUE-77 a download link",
                "evaluate_js",
                json!({"instance_id": i, "expression": link}),
                "",
            ),
            (
                "ISSUE-77 the click names the saved file",
                "click_element",
                json!({"instance_id": i, "selector": "#dl77"}),
                "The action downloaded data",
            ),
            (
                "ISSUE-77 list_downloads lists it",
                "list_downloads",
                json!({"instance_id": i}),
                "e2e77",
            ),
            (
                "ISSUE-77 it is complete",
                "list_downloads",
                json!({"instance_id": i}),
                "\"state\": \"completed\"",
            ),
        ]
    }

    /// ISSUE-50: a page behind HTTP authentication fails at once saying so
    /// on both browsers (Firefox waited 30 s on its prompt), and the
    /// credentials in the URL log in.
    fn auth_steps(instance: &str, base: &str) -> Vec<Step> {
        let to = |url: String| json!({"instance_id": instance, "url": url});
        let with_credentials = base.replace("http://", "http://user:pass@");
        vec![
            (
                "ISSUE-50 a page behind authentication says so",
                "navigate",
                to(format!("{base}/auth")),
                "!the page asks for HTTP authentication (Basic, realm \"e2e\")",
            ),
            (
                "ISSUE-50 credentials in the URL log in",
                "navigate",
                to(format!("{with_credentials}/auth")),
                "Navigated to",
            ),
        ]
    }

    /// The steps that leave the test page and come back to it.
    fn other_page_steps(instance: &str, base: &str) -> Vec<Step> {
        [
            download_steps(instance, base),
            auth_steps(instance, base),
            drag_steps(instance, base),
            object_page_steps(instance, base),
            cross_origin_steps(instance, base),
            frame_observation_steps(instance),
            frame_debugger_steps(instance, base),
            cross_origin_result_steps(instance, base),
            beforeunload_steps(instance, base),
            history_steps(instance, base),
        ]
        .concat()
    }

    /// ISSUE-76: a navigate right after accepting a beforeunload lands
    /// (Firefox cancelled it with "Beforeunload prompt was rejected").
    fn beforeunload_steps(instance: &str, base: &str) -> Vec<Step> {
        let i = json!(instance);
        // Armed by a click: browsers ask only after a user gesture.
        let button = "const b = document.createElement('button'); b.id = 'arm76'; b.textContent = 'arm'; b.onclick = () => { window.onbeforeunload = e => { e.preventDefault(); return ''; }; }; document.body.prepend(b); 1";
        vec![
            (
                "ISSUE-76 a button arming beforeunload",
                "evaluate_js",
                json!({"instance_id": i, "expression": button}),
                "",
            ),
            (
                "ISSUE-76 arm it",
                "click_element",
                json!({"instance_id": i, "selector": "#arm76"}),
                "Successfully",
            ),
            (
                "ISSUE-76 navigate stops at the beforeunload",
                "navigate",
                json!({"instance_id": i, "url": format!("{base}/frame.html")}),
                "!beforeunload",
            ),
            (
                "ISSUE-76 accept it",
                "handle_dialog",
                json!({"instance_id": i, "accept": true}),
                "Dialog accepted",
            ),
            (
                "ISSUE-76 navigate right after lands",
                "navigate",
                json!({"instance_id": i, "url": format!("{base}/")}),
                "Navigated to",
            ),
        ]
    }

    /// ISSUE-31: navigate moves back and forward in the tab's history and
    /// ends on the test page; past the last entry it fails without moving.
    fn history_steps(instance: &str, base: &str) -> Vec<Step> {
        let i = json!(instance);
        let step = |history: &str| json!({"instance_id": i, "history": history});
        vec![
            (
                "ISSUE-31 navigate to another page",
                "navigate",
                json!({"instance_id": i, "url": format!("{base}/frame.html")}),
                "Navigated to",
            ),
            (
                "ISSUE-31 history back",
                "navigate",
                step("back"),
                "Went back to",
            ),
            (
                "ISSUE-31 history forward",
                "navigate",
                step("forward"),
                "Went forward to",
            ),
            (
                "ISSUE-31 no next page",
                "navigate",
                step("forward"),
                "!no next page",
            ),
            (
                "ISSUE-31 back to the test page",
                "navigate",
                step("back"),
                "Went back to",
            ),
            (
                "ISSUE-31 the test page is loaded",
                "evaluate_js",
                // (says where it is when it fails: ISSUE-94)
                json!({"instance_id": i, "expression": "(document.getElementById('go') ? '[go] ' : '[no-go] ') + document.readyState + ' ' + location.pathname + ' history ' + history.length"}),
                "[go] complete /",
            ),
        ]
    }

    /// Breakpoint pause, frame evaluation, step, resume, script search.
    fn debugger_steps(instance: &str, base: &str, chrome: bool) -> Vec<Step> {
        let i = json!(instance);
        let bp = json!({"instance_id": i, "url": format!("{base}/app.js"), "line_number": 1});
        let trigger =
            json!({"instance_id": i, "expression": "setTimeout(() => appTarget(5), 50); 1"});
        let mut steps = vec![
            (
                "search_scripts",
                "search_scripts",
                json!({"instance_id": i, "query": "appTarget"}),
                "appTarget",
            ),
            (
                "ISSUE-62 search_scripts finds inline scripts",
                "search_scripts",
                json!({"instance_id": i, "query": "hello from e2e"}),
                "hello from e2e",
            ),
            ("set_breakpoint", "set_breakpoint", bp, "Breakpoint set"),
            ("trigger", "evaluate_js", trigger, ""),
            ("wait for the pause", "sleep", json!({}), ""),
            (
                "evaluate_on_call_frame",
                "evaluate_on_call_frame",
                json!({"instance_id": i, "expression": "x * 7"}),
                "35",
            ),
        ];
        steps.extend(paused_page_steps(&i));
        steps.extend(click_into_breakpoint_steps(&i));
        steps.extend(async_click_into_breakpoint_steps(&i));
        steps.extend(pause_on_navigate_steps(&i, base));
        steps.extend(loop_breakpoint_steps(&i, base));
        steps.extend(debugger_wording_steps(&i));
        steps.extend(stack_steps(&i, base, chrome));
        steps.extend(exception_pause_steps(&i));
        steps.extend(navigate_while_paused_steps(&i, base));
        steps.extend(conditional_steps(&i));
        steps
    }

    /// ISSUE-87: by the script's file name, a logpoint logs without pausing
    /// (both browsers).
    fn logpoint_steps(i: &Value) -> Vec<Step> {
        let logpoint = json!({"instance_id": i, "url": "app.js", "line_number": 9, "log": "k * 10", "condition": "k === 3"});
        vec![
            (
                "ISSUE-87 a logpoint by file name",
                "set_breakpoint",
                logpoint,
                "Logpoint set",
            ),
            (
                "ISSUE-87 the loop runs without pausing",
                "evaluate_js",
                json!({"instance_id": i, "expression": "appLoop(5)"}),
                "10",
            ),
            (
                "ISSUE-87 the logpoint logged",
                "get_console_logs",
                json!({"instance_id": i}),
                "app.js:9: 30",
            ),
            (
                "ISSUE-87 remove the logpoint",
                "remove_breakpoint",
                json!({"instance_id": i, "breakpoint_id": "bp-7"}),
                "removed",
            ),
        ]
    }

    /// ISSUE-87: a conditional breakpoint pauses on the iteration asked for
    /// (both browsers).
    fn conditional_steps(i: &Value) -> Vec<Step> {
        let on = json!({"instance_id": i});
        let breakpoint =
            json!({"instance_id": i, "url": "app.js", "line_number": 9, "condition": "k === 2"});
        let run = json!({"instance_id": i, "expression": "setTimeout(() => appLoop(5), 50); 1"});
        let mut steps = logpoint_steps(i);
        steps.extend([
            (
                "ISSUE-87 a conditional breakpoint",
                "set_breakpoint",
                breakpoint,
                "Breakpoint set",
            ),
            ("ISSUE-87 run the loop", "evaluate_js", run, ""),
            ("ISSUE-87 wait for the pause", "sleep", json!({}), ""),
            (
                "ISSUE-87 paused on the iteration asked for",
                "evaluate_on_call_frame",
                json!({"instance_id": i, "expression": "k"}),
                "\"value\": 2",
            ),
            ("ISSUE-87 resume", "resume", on, "resumed"),
            (
                "ISSUE-87 remove it",
                "remove_breakpoint",
                json!({"instance_id": i, "breakpoint_id": "bp-8"}),
                "removed",
            ),
        ]);
        steps
    }

    /// ISSUE-83: navigating while paused leaves the new page unpaused (both
    /// browsers): no stale stack, and input tools run again.
    fn navigate_while_paused_steps(i: &Value, base: &str) -> Vec<Step> {
        let bp = json!({"instance_id": i, "url": format!("{base}/app.js"), "line_number": 21});
        let trigger = json!({"instance_id": i, "expression": "setTimeout(() => appBuy(), 50); 1"});
        let on = json!({"instance_id": i});
        vec![
            (
                "ISSUE-83 a breakpoint",
                "set_breakpoint",
                bp,
                "Breakpoint set",
            ),
            ("ISSUE-83 run into it", "evaluate_js", trigger, ""),
            ("ISSUE-83 wait for the pause", "sleep", json!({}), ""),
            (
                "ISSUE-83 paused",
                "call_stack",
                on.clone(),
                "Paused (breakpoint)",
            ),
            (
                "ISSUE-83 navigate while paused",
                "navigate",
                json!({"instance_id": i, "url": format!("{base}/")}),
                "Navigated",
            ),
            (
                "ISSUE-83 no stale pause",
                "call_stack",
                on.clone(),
                "!not paused",
            ),
            (
                "ISSUE-83 input runs again",
                "click_element",
                json!({"instance_id": i, "selector": "#late"}),
                "clicked",
            ),
            (
                "ISSUE-83 remove the breakpoint",
                "remove_breakpoint",
                json!({"instance_id": i, "breakpoint_id": "bp-6"}),
                "removed",
            ),
        ]
    }

    /// ISSUE-66: search_scripts leaves out the server's own snippets (a
    /// snapshot just ran one), and the debugger tools word "not paused" the
    /// same on both browsers.
    /// ISSUE-67: the stack of a pause in nested calls, stepping into and
    /// out of a call, and evaluating in a caller's frame (both browsers);
    /// ISSUE-100: in an enclosing scope (Chrome; Firefox refuses it).
    fn stack_steps(i: &Value, base: &str, chrome: bool) -> Vec<Step> {
        let bp = json!({"instance_id": i, "url": format!("{base}/app.js"), "line_number": 21});
        let trigger = json!({"instance_id": i, "expression": "setTimeout(() => appBuy(), 50); 1"});
        let on = json!({"instance_id": i});
        let caller = json!({"instance_id": i, "expression": "typeof appTotal", "frame_index": 1});
        vec![
            (
                "ISSUE-67 a breakpoint before a call",
                "set_breakpoint",
                bp,
                "Breakpoint set",
            ),
            ("ISSUE-67 run it", "evaluate_js", trigger, ""),
            ("ISSUE-67 wait for the pause", "sleep", json!({}), ""),
            (
                "ISSUE-67 the stack",
                "call_stack",
                on.clone(),
                "\"function_name\": \"appBuy\"",
            ),
            (
                "ISSUE-67 step into the call",
                "step_into",
                on.clone(),
                "Stepped into the call",
            ),
            (
                "ISSUE-67 the callee is on top",
                "call_stack",
                on.clone(),
                "\"function_name\": \"appTotal\"",
            ),
            (
                "ISSUE-67 evaluate in the caller",
                "evaluate_on_call_frame",
                caller,
                "function",
            ),
            scope_step(i, chrome),
            (
                "ISSUE-67 step out to the caller",
                "step_out",
                on.clone(),
                "Stepped out to the caller",
            ),
            ("ISSUE-67 resume", "resume", on, "resumed"),
        ]
    }

    /// ISSUE-100: evaluating in an enclosing scope of the paused frame
    /// (Chrome; Firefox refuses it).
    fn scope_step(i: &Value, chrome: bool) -> Step {
        // `list` is appTotal's parameter: an enclosing scope has none
        let enclosing = json!({"instance_id": i, "expression": "typeof list", "scope": 1});
        let in_scope = match chrome {
            true => "\"value\": \"undefined\"",
            false => "!'scope' is not available on Firefox",
        };
        let label = "ISSUE-100 evaluate in an enclosing scope";
        (label, "evaluate_on_call_frame", enclosing, in_scope)
    }

    /// ISSUE-67: the breakpoint of `stack_steps` removed, then pausing on
    /// uncaught exceptions, the stack saying so, and turning it off (both
    /// browsers).
    fn exception_pause_steps(i: &Value) -> Vec<Step> {
        let mode = |state: &str| json!({"instance_id": i, "state": state});
        let trigger = json!({"instance_id": i, "expression": "setTimeout(() => appBoom(), 50); 1"});
        let on = json!({"instance_id": i});
        vec![
            (
                "ISSUE-67 remove the breakpoint",
                "remove_breakpoint",
                json!({"instance_id": i, "breakpoint_id": "bp-5"}),
                "removed",
            ),
            (
                "ISSUE-67 pause on uncaught exceptions",
                "pause_on_exceptions",
                mode("uncaught"),
                "uncaught exceptions",
            ),
            ("ISSUE-67 throw", "evaluate_js", trigger, ""),
            ("ISSUE-67 wait for the exception", "sleep", json!({}), ""),
            (
                "ISSUE-67 paused on it",
                "call_stack",
                on.clone(),
                "Paused (exception)",
            ),
            ("ISSUE-67 resume after it", "resume", on, "resumed"),
            (
                "ISSUE-67 stop pausing on exceptions",
                "pause_on_exceptions",
                mode("none"),
                "does not pause",
            ),
        ]
    }

    fn debugger_wording_steps(i: &Value) -> Vec<Step> {
        vec![
            (
                "ISSUE-66 run the outline",
                "snapshot",
                json!({"instance_id": i}),
                "[ref=e",
            ),
            (
                "ISSUE-66 search_scripts skips the server's snippets",
                "search_scripts",
                json!({"instance_id": i, "query": "aria-labelledby"}),
                "No matches found.",
            ),
            (
                "ISSUE-66 the debug report is JSON",
                "search_scripts",
                json!({"instance_id": i, "query": "debug"}),
                "\"source_len\":",
            ),
            (
                "ISSUE-66 resume when not paused",
                "resume",
                json!({"instance_id": i}),
                "The debugger was not paused: nothing to resume.",
            ),
            (
                "ISSUE-66 evaluate_on_call_frame when not paused",
                "evaluate_on_call_frame",
                json!({"instance_id": i, "expression": "1"}),
                "!the debugger is not paused",
            ),
        ]
    }

    /// ISSUE-63: a step or resume that stops at the same breakpoint again
    /// (the next iteration of a loop) reports the pause (Firefox answered
    /// `paused: false` after 2 s).
    fn loop_breakpoint_steps(i: &Value, base: &str) -> Vec<Step> {
        let bp = json!({"instance_id": i, "url": format!("{base}/app.js"), "line_number": 9});
        let trigger =
            json!({"instance_id": i, "expression": "setTimeout(() => appLoop(4), 50); 1"});
        vec![
            (
                "ISSUE-63 a breakpoint in a loop",
                "set_breakpoint",
                bp,
                "Breakpoint set",
            ),
            ("ISSUE-63 run the loop", "evaluate_js", trigger, ""),
            ("ISSUE-63 wait for the pause", "sleep", json!({}), ""),
            (
                "ISSUE-63 step_over in the loop stays paused",
                "step_over",
                json!({"instance_id": i}),
                "\"paused\": true",
            ),
            (
                "ISSUE-63 resume stops at the breakpoint again",
                "resume",
                json!({"instance_id": i}),
                "\"paused\": true",
            ),
            (
                "ISSUE-63 remove the breakpoint",
                "remove_breakpoint",
                json!({"instance_id": i, "breakpoint_id": "bp-4"}),
                "removed",
            ),
            (
                "ISSUE-63 resume to the end",
                "resume",
                json!({"instance_id": i}),
                "\"paused\": false",
            ),
        ]
    }

    /// Tools on the paused page answer at once (ISSUE-16, ISSUE-64), then
    /// a step and the resume.
    fn paused_page_steps(i: &Value) -> Vec<Step> {
        vec![
            (
                "ISSUE-16 evaluate_js while paused answers at once",
                "evaluate_js",
                json!({"instance_id": i, "expression": "Promise.resolve(6 * 7)"}),
                "42",
            ),
            (
                "#245 code with a top-level await runs while paused",
                "evaluate_js",
                json!({"instance_id": i, "expression": "if (false) await 0; 40 + 2"}),
                "42",
            ),
            (
                "a frame's value is read as evaluate_js reads one (a Date, more than ten items)",
                "evaluate_on_call_frame",
                json!({"instance_id": i, "expression": "({d: new Date(0), l: Array.from({length: 12}, (_, k) => 'i' + k)})"}),
                "\"i11\"",
            ),
            (
                "an error while paused is what the browser reported",
                "evaluate_js",
                json!({"instance_id": i, "expression": "0;\nnull.e2e"}),
                "!e2e",
            ),
            (
                "ISSUE-64 snapshot while paused answers at once",
                "snapshot",
                json!({"instance_id": i}),
                "[ref=e",
            ),
            (
                "ISSUE-64 find_in_snapshot while paused",
                "find_in_snapshot",
                json!({"instance_id": i, "text": "hit"}),
                "button \"hit\"",
            ),
            (
                "step_over",
                "step_over",
                json!({"instance_id": i}),
                "Stepped",
            ),
            ("resume", "resume", json!({"instance_id": i}), "resumed"),
        ]
    }

    /// ISSUE-45: a page that pauses in the debugger while it loads makes
    /// navigate fail at once naming the pause (Chrome waited 30 s).
    fn pause_on_navigate_steps(i: &Value, base: &str) -> Vec<Step> {
        let at_load = json!({"instance_id": i, "url": format!("{base}/app.js"), "line_number": 4});
        vec![
            (
                "ISSUE-45 a breakpoint in a script run at load",
                "set_breakpoint",
                at_load,
                "Breakpoint set",
            ),
            (
                "ISSUE-45 navigate stops at the pause",
                "navigate",
                json!({"instance_id": i, "url": format!("{base}/")}),
                "!while running navigate",
            ),
            (
                "ISSUE-45 resume the load",
                "resume",
                json!({"instance_id": i}),
                "resumed",
            ),
            (
                "ISSUE-45 remove the breakpoint",
                "remove_breakpoint",
                json!({"instance_id": i, "breakpoint_id": "bp-3"}),
                "removed",
            ),
        ]
    }

    /// A click whose handler hits the breakpoint, then the paused frame.
    fn click_into_breakpoint_steps(i: &Value) -> Vec<Step> {
        vec![
            (
                "ISSUE-1/11 click into a breakpoint answers at once, noting the pause",
                "click_element",
                json!({"instance_id": i, "selector": "#hit"}),
                "The page paused in the debugger at http",
            ),
            (
                "ISSUE-17 input while paused is refused at once",
                "click_element",
                json!({"instance_id": i, "selector": "#hit"}),
                "!The page is paused in the debugger at http",
            ),
            (
                "evaluate_on_call_frame after the click",
                "evaluate_on_call_frame",
                json!({"instance_id": i, "expression": "x * 7"}),
                "21",
            ),
            (
                "resume after the click",
                "resume",
                json!({"instance_id": i}),
                "resumed",
            ),
        ]
    }

    /// ISSUE-65: a click whose handler hits the breakpoint after an `await`
    /// notes the pause too (it waited 2 s and said nothing).
    fn async_click_into_breakpoint_steps(i: &Value) -> Vec<Step> {
        let button = "const b = document.createElement('button'); b.id = 'hit65'; b.textContent = 'hit later'; b.onclick = async () => { await new Promise(r => setTimeout(r, 20)); appTarget(4); }; document.body.prepend(b); 1";
        let run = |expression: &str| json!({"instance_id": i, "expression": expression});
        vec![
            (
                "ISSUE-65 a handler that awaits",
                "evaluate_js",
                run(button),
                "",
            ),
            (
                "ISSUE-65 the click notes the pause after the await",
                "click_element",
                json!({"instance_id": i, "selector": "#hit65"}),
                "The page paused in the debugger at http",
            ),
            (
                "ISSUE-65 the paused frame",
                "evaluate_on_call_frame",
                json!({"instance_id": i, "expression": "x * 7"}),
                "28",
            ),
            (
                "ISSUE-65 resume",
                "resume",
                json!({"instance_id": i}),
                "resumed",
            ),
            (
                "ISSUE-65 remove the button",
                "evaluate_js",
                run("document.getElementById('hit65').remove(); 1"),
                "",
            ),
        ]
    }

    /// ISSUE-22 / ISSUE-53: insights explain the profile: Chrome lists the
    /// render-blocking requests, Firefox notes it cannot, and both report
    /// the DOM size and interaction timing.
    fn insights_steps(browser: &str) -> Vec<Step> {
        let args = json!({"instance_id": "e2e", "duration_ms": 500, "insights": true});
        let expected = if browser == "chrome" {
            "\"render_blocking\": ["
        } else {
            "render_blocking is null: Firefox does not say"
        };
        vec![
            (
                "ISSUE-22 profile_page_performance insights",
                "profile_page_performance",
                args.clone(),
                expected,
            ),
            (
                "ISSUE-53 insights include dom_size and third_parties",
                "profile_page_performance",
                args,
                "\"dom_size\": {",
            ),
            (
                "ISSUE-54 a reload measures unused code (Chrome)",
                "profile_page_performance",
                json!({"instance_id": "e2e", "duration_ms": 1000, "action": "reload", "insights": true}),
                if browser == "chrome" {
                    "\"unused_js_bytes\":"
                } else {
                    "unused_code is null: Firefox has no code coverage"
                },
            ),
            (
                "ISSUE-56 save_path writes the trace on Chrome and fails on Firefox",
                "profile_page_performance",
                json!({
                    "instance_id": "e2e",
                    "duration_ms": 500,
                    "insights": true,
                    "save_path": std::env::temp_dir().join("e2e-trace-56.json.gz").display().to_string(),
                }),
                if browser == "chrome" {
                    "\"saved_trace\": {"
                } else {
                    "!save_path is only available on Chrome"
                },
            ),
        ]
    }

    /// ISSUE-71 (Firefox): a subscribed event the server also handles, and
    /// the event packet an RDP request starts, reach get_custom_events.
    fn firefox_custom_event_steps() -> Vec<Step> {
        let i = json!("e2e");
        let custom = |method: &str| json!({"instance_id": i, "filter_method": method});
        let subscribe = json!({"instance_id": i, "method": "session.subscribe", "params": "{\"events\": [\"browsingContext.load\"]}"});
        let evaluate = json!({"instance_id": i, "to": "console", "request_type": "evaluateJSAsync", "params": "{\"text\": \"6*7\"}"});
        vec![
            (
                "ISSUE-71 subscribe to load",
                "send_bidi_command",
                subscribe,
                "subscription",
            ),
            (
                "ISSUE-71 reload",
                "reload",
                json!({"instance_id": i}),
                "Page reloaded",
            ),
            (
                "ISSUE-71 the load is a custom event",
                "get_custom_events",
                custom("browsingContext.load"),
                "\"method\": \"browsingContext.load\"",
            ),
            (
                "ISSUE-71 an async RDP evaluation",
                "send_rdp_request",
                evaluate,
                "resultID",
            ),
            ("ISSUE-71 let its result come", "sleep", json!({}), ""),
            (
                "ISSUE-71 its evaluationResult is a custom event",
                "get_custom_events",
                custom("rdp.evaluationResult"),
                "\"method\": \"rdp.evaluationResult\"",
            ),
        ]
    }

    /// Firefox's profile steps: a reload, a cold reload bypassing the cache
    /// and a plain reload right after (ISSUE-58).
    fn firefox_profile_steps() -> Vec<Step> {
        let i = json!("e2e");
        vec![
            (
                "FPF-02 profile_page_performance",
                "profile_page_performance",
                json!({"instance_id": i, "duration_ms": 500, "action": "reload"}),
                "first_contentful_paint_ms",
            ),
            (
                "ISSUE-58 Firefox reload bypasses the cache",
                "profile_page_performance",
                json!({"instance_id": i, "duration_ms": 500, "action": "reload", "disable_cache": true}),
                "first_contentful_paint_ms",
            ),
            (
                "ISSUE-58 Firefox reload right after",
                "reload",
                json!({"instance_id": i}),
                "Page reloaded.",
            ),
        ]
    }

    /// Steps on instances of their own: the last tab closed (ISSUE-101),
    /// the page crashed (ISSUE-102), a Lighthouse-style report.
    fn own_instance_steps(browser: &str, base: &str) -> Vec<Step> {
        [
            last_tab_steps(browser, base),
            crash_steps(browser, base),
            lighthouse_steps(browser, base),
        ]
        .concat()
    }

    /// lighthouse_report scores a cold mobile load (performance from the
    /// trace on Chrome; none on Firefox, with a note), narrows to desktop
    /// SEO, and puts the tab's viewport back.
    fn lighthouse_steps(browser: &str, base: &str) -> Vec<Step> {
        let i = json!("lh");
        let open = json!({"browser": browser, "label": "lh", "headless": true});
        let url = format!("{base}/");
        let mobile = json!({"instance_id": i, "url": url});
        let desktop = json!({"instance_id": i, "device": "desktop", "categories": ["seo"]});
        let performance = match browser {
            "chrome" => "\"speed_index_ms\": {\n      \"points_lost\"",
            _ => "performance has no score",
        };
        let width = json!({"instance_id": i, "expression": "innerWidth > 800"});
        vec![
            ("LH an instance", "open_instance", open, "\"lh\""),
            (
                "LH a mobile report and its performance",
                "lighthouse_report",
                mobile,
                performance,
            ),
            (
                "LH desktop SEO of the page",
                "lighthouse_report",
                desktop,
                "(desktop, ",
            ),
            ("LH the viewport is put back", "evaluate_js", width, "true"),
            (
                "LH close the instance",
                "close_instance",
                json!({"instance_id": i}),
                "\"stopped\":true",
            ),
        ]
    }

    /// ISSUE-101: once an instance's last tab is closed, a tool says to
    /// open one, and open_tab does (it failed on Chrome).
    fn last_tab_steps(browser: &str, base: &str) -> Vec<Step> {
        let i = json!("last101");
        let open = json!({"browser": browser, "label": "last101", "headless": true});
        let url = format!("{base}/");
        vec![
            ("ISSUE-101 an instance", "open_instance", open, "last101"),
            (
                "ISSUE-101 its page",
                "navigate",
                json!({"instance_id": i, "url": url}),
                "Navigated to",
            ),
            (
                "ISSUE-101 close its last tab",
                "close_tab",
                json!({"instance_id": i}),
                "closed_tab_id",
            ),
            (
                "ISSUE-101 a tool says to open one",
                "evaluate_js",
                json!({"instance_id": i, "expression": "1"}),
                "!open one with open_tab",
            ),
            (
                "ISSUE-101 open_tab opens one",
                "open_tab",
                json!({"instance_id": i, "url": url}),
                "tab_id",
            ),
            (
                "ISSUE-101 it answers",
                "evaluate_js",
                json!({"instance_id": i, "expression": "1 + 1"}),
                "2",
            ),
            (
                "ISSUE-101 close the instance",
                "close_instance",
                json!({"instance_id": i}),
                "\"stopped\":true",
            ),
        ]
    }

    /// ISSUE-102 (Chrome): a tool on a crashed page fails at once saying
    /// so, and reload brings it back (Firefox lets no page crash on demand).
    fn crash_steps(browser: &str, base: &str) -> Vec<Step> {
        if browser != "chrome" {
            return Vec::new();
        }
        let i = json!("crash102");
        let open = json!({"browser": browser, "label": "crash102", "headless": true});
        let crash = json!({"instance_id": i, "method": "Page.crash", "params": "{}"});
        let eval = |expression: &str| json!({"instance_id": i, "expression": expression});
        vec![
            ("ISSUE-102 an instance", "open_instance", open, "crash102"),
            (
                "ISSUE-102 its page",
                "navigate",
                json!({"instance_id": i, "url": format!("{base}/")}),
                "Navigated to",
            ),
            ("ISSUE-102 crash it", "send_cdp_command", crash, "!crashed"),
            (
                "ISSUE-102 a tool says so at once",
                "evaluate_js",
                eval("1"),
                "!call reload, or navigate",
            ),
            (
                "ISSUE-102 reload brings it back",
                "reload",
                json!({"instance_id": i}),
                "Page reloaded",
            ),
            ("ISSUE-102 it answers", "evaluate_js", eval("1 + 1"), "2"),
            (
                "ISSUE-102 close the instance",
                "close_instance",
                json!({"instance_id": i}),
                "\"stopped\":true",
            ),
        ]
    }

    /// Steps 13–15: tracing and pause on load (Chrome only; Firefox
    /// answers a capability error), then close.
    fn closing_steps(browser: &str) -> Vec<Step> {
        let i = json!("e2e");
        let profile = json!({"instance_id": i, "duration_ms": 500});
        let close = (
            "close_instance",
            "close_instance",
            json!({"instance_id": i}),
            "\"stopped\":true",
        );
        if browser != "chrome" {
            let mut steps = firefox_profile_steps();
            steps.extend(firefox_custom_event_steps());
            steps.extend(insights_steps(browser));
            steps.push((
                "pause_on_load",
                "pause_on_load",
                json!({"instance_id": i}),
                "!is not available on",
            ));
            steps.push(close);
            return steps;
        }
        // ISSUE-92: nothing loads while tracing: the page's own timings
        let mut steps = vec![(
            "profile_page_performance",
            "profile_page_performance",
            profile,
            "nothing loaded while tracing",
        )];
        steps.extend(insights_steps(browser));
        steps.extend(pause_on_load_steps(&i));
        steps.extend([
            (
                "resume after load",
                "resume",
                json!({"instance_id": i}),
                "resumed",
            ),
            close,
        ]);
        steps
    }

    /// ISSUE-84: pause_on_load answers once the page paused, before its
    /// scripts ran, and the pause is named (Chrome only).
    fn pause_on_load_steps(i: &Value) -> Vec<Step> {
        vec![
            (
                "ISSUE-84 pause_on_load answers the pause",
                "pause_on_load",
                json!({"instance_id": i}),
                "paused before its first script runs",
            ),
            (
                "ISSUE-84 call_stack at once names it",
                "call_stack",
                json!({"instance_id": i}),
                "browser-control-mcp://pause_on_load",
            ),
            (
                "ISSUE-84 the page's scripts have not run",
                "evaluate_js",
                json!({"instance_id": i, "expression": "typeof appTarget"}),
                "undefined",
            ),
        ]
    }

    /// The secret the launched server masks (`--secrets`).
    const E2E_SECRET: &str = "s3cret-e2e-value";

    /// A secrets file with `E2E_PASSWORD` (under `target/`, per browser).
    fn secrets_file(browser: &str) -> String {
        let path = format!("{}/target/e2e-{browser}.env", env!("CARGO_MANIFEST_DIR"));
        std::fs::write(&path, format!("E2E_PASSWORD={E2E_SECRET}\n")).unwrap();
        path
    }

    /// ISSUE-14: fill_input types the value of `<secret:E2E_PASSWORD>`,
    /// and reading it back shows the name, not the value.
    fn secret_steps(instance: &str) -> Vec<Step> {
        let i = json!(instance);
        let read = |expression: &str| json!({"instance_id": i, "expression": expression});
        vec![
            (
                "ISSUE-14 fill_input types a secret",
                "fill_input",
                json!({"instance_id": i, "selector": "#q", "text": "<secret:E2E_PASSWORD>"}),
                "Successfully",
            ),
            (
                "ISSUE-14 the page got the value",
                "evaluate_js",
                read(&format!(
                    "document.querySelector('#q').value === '{E2E_SECRET}'"
                )),
                "true",
            ),
            (
                "ISSUE-14 reading it back is masked",
                "evaluate_js",
                read("'read: ' + document.querySelector('#q').value"),
                "read: <secret:E2E_PASSWORD>",
            ),
        ]
    }

    /// Steps 1–15 in launched mode.
    async fn smoke(browser: &str) {
        let base = serve().await;
        // Every opt-in tool group: the suite drives them all.
        let secrets = secrets_file(browser);
        let mut mcp = Mcp::start(&["--tool-groups", "all", "--secrets", &secrets]).await;
        mcp.list_tools(60).await;
        if browser == "chrome" {
            mcp.own_default_chrome().await;
        }
        let all = [
            page_steps(browser, &base),
            tab_steps("e2e", &base),
            foreground_steps("e2e", &base, browser == "chrome"),
            runtime_steps("e2e"),
            dialog_and_wait_steps("e2e"),
            pierce_steps("e2e"),
            snapshot_steps("e2e"),
            table_steps("e2e"),
            settle_steps("e2e"),
            changes_steps("e2e"),
            rich_editor_steps("e2e"),
            label_steps("e2e"),
            clickable_steps("e2e"),
            hover_reveal_steps("e2e"),
            element_shot_steps("e2e"),
            widget_steps("e2e"),
            form_steps("e2e"),
            secret_steps("e2e"),
            upload_steps("e2e"),
            pdf_steps("e2e", browser == "chrome"),
            video_steps("e2e", browser == "chrome"),
            key_and_pointer_steps("e2e"),
            key_combination_steps("e2e"),
            storage_steps("e2e"),
            emulate_steps("e2e", browser == "chrome"),
            closed_root_steps("e2e", browser == "chrome"),
            observation_steps("e2e"),
            memory_steps("e2e"),
            network_steps("e2e", browser == "chrome"),
            worker_and_cause_steps("e2e", browser == "chrome"),
            request_detail_steps("e2e"),
            websocket_steps("e2e", &base),
            other_page_and_error_steps("e2e", &base, browser == "chrome"),
            debugger_steps("e2e", &base, browser == "chrome"),
            own_instance_steps(browser, &base),
            closing_steps(browser),
        ];
        mcp.steps(all.concat()).await;
        let failures = mcp.finish().await;
        assert!(failures.is_empty(), "{browser}: failed steps {failures:?}");
    }

    /// Step 16: SIGTERM with an open instance, then a new server launches
    /// the same browser.
    async fn sigterm_then_relaunch(browser: &str) {
        let open = json!({"browser": browser, "label": "e2e"});
        let mut first = Mcp::start(&[]).await;
        first
            .step(("open_instance", "open_instance"), open.clone(), "e2e")
            .await;
        let pid = first.child.id().unwrap().to_string();
        let status = std::process::Command::new("kill")
            .args(["-TERM", &pid])
            .status();
        let exited = tokio::time::timeout(Duration::from_secs(15), first.child.wait()).await;
        let clean = status.is_ok_and(|s| s.success()) && exited.is_ok();
        first.report("SIGTERM stops the server", clean, "server did not exit");
        let mut failures = first.failures;

        let mut second = Mcp::start(&[]).await;
        second
            .step(("relaunch after SIGTERM", "open_instance"), open, "e2e")
            .await;
        let eval = json!({"instance_id": "e2e", "expression": "1 + 1"});
        second
            .step(("relaunched browser answers", "evaluate_js"), eval, "2")
            .await;
        let close = json!({"instance_id": "e2e"});
        second
            .step(
                ("close_instance", "close_instance"),
                close,
                "\"stopped\":true",
            )
            .await;
        failures.extend(second.finish().await);
        assert!(failures.is_empty(), "{browser}: failed steps {failures:?}");
    }

    /// The server arguments of the #260 checks: a 3 s `--idle-timeout`,
    /// headless (unless `BCM_E2E_ARGS` already says so), and `extra`.
    fn idle_args(extra: &str) -> Vec<String> {
        let mut args = format!("--idle-timeout 3s {extra}");
        if !std::env::var("BCM_E2E_ARGS").is_ok_and(|a| a.contains("--headless")) {
            args.push_str(" --headless");
        }
        args.split_whitespace().map(String::from).collect()
    }

    /// Longer than the 3 s of [`idle_args`], with the stop's time.
    const IDLE_WAIT: Duration = Duration::from_secs(5);

    /// The tab ids a `list_tabs` reply lists.
    fn tab_ids(reply: &str) -> Vec<String> {
        let reply: Value = serde_json::from_str(reply).unwrap_or_default();
        let tabs = reply["tabs"].as_array().cloned().unwrap_or_default();
        tabs.iter()
            .filter_map(|t| t["tab_id"].as_str().map(String::from))
            .collect()
    }

    /// The `profile_dir` of instance `id` in an `open_instance` or
    /// `list_instances` reply.
    fn profile_in(reply: &str, id: &str) -> Option<String> {
        let rows = reply.split("\n\n").next().unwrap_or_default();
        let rows: Value = serde_json::from_str(rows).unwrap_or_default();
        let row = match rows.as_array() {
            Some(rows) => rows.iter().find(|r| r["id"] == id).cloned()?,
            None => rows,
        };
        row["profile_dir"].as_str().map(String::from)
    }

    /// #260: with `--idle-timeout`, the browsers the server launched
    /// headless (the default instance and a secondary one) are closed once
    /// no tool call came for the timeout: the next call launches a new
    /// browser, with new tab ids, and the first call to reach each instance
    /// carries the note in a block of its own, once; an old tab id is
    /// refused; `list_instances` shows the new profile.
    async fn idle_relaunch(browser: &str) {
        let args = idle_args(&format!("--browser {browser}"));
        let mut mcp = Mcp::start(&args.iter().map(String::as_str).collect::<Vec<_>>()).await;
        let (before, _) = mcp.tabs().await;
        let open = json!({"browser": browser, "label": "idle", "headless": true});
        let (ok, opened) = mcp.call("open_instance", open).await;
        mcp.report("#260 open a headless instance", ok, &opened);
        let (_, first) = mcp.call("list_instances", json!({})).await;
        tokio::time::sleep(IDLE_WAIT).await;
        let (ok, blocks) = mcp.call_blocks("list_tabs", json!({})).await;
        let ids = tab_ids(blocks.first().map_or("", String::as_str));
        let fresh = !ids.is_empty() && ids.iter().all(|id| !before.contains(id));
        let text = blocks.join(" | ");
        mcp.report("#260 list_tabs relaunches, new tab ids", ok && fresh, &text);
        let note = "The browser of instance 'default' was closed after 3 seconds";
        let noted = blocks.len() == 2 && blocks[1].contains(note);
        mcp.report("#260 its reply carries the note", noted, &text);
        let old = json!({"tab_id": before.first(), "expression": "1"});
        let (ok, blocks) = mcp.call_blocks("evaluate_js", old).await;
        let once = !ok && blocks.len() == 1;
        mcp.report(
            "#260 an old tab id is refused, noted once",
            once,
            &blocks.join(" | "),
        );
        relaunched_profiles(&mut mcp, &opened, &first).await;
        let close = json!({"instance_id": "idle"});
        mcp.step(
            ("#260 close it", "close_instance"),
            close,
            "\"stopped\":true",
        )
        .await;
        let failures = mcp.finish().await;
        assert!(failures.is_empty(), "{browser}: failed steps {failures:?}");
    }

    /// #260, #265: after the relaunch the first call to the instance
    /// "idle" carries its note, and `list_instances` shows the new profile
    /// of that instance (`opened` gave its first) and of the default one
    /// (`first` listed its first).
    async fn relaunched_profiles(mcp: &mut Mcp, opened: &str, first: &str) {
        let (ok, blocks) = mcp
            .call_blocks("list_tabs", json!({"instance_id": "idle"}))
            .await;
        let noted = ok
            && blocks
                .get(1)
                .is_some_and(|n| n.contains("instance 'idle' was closed"));
        mcp.report("#260 the other instance's note", noted, &blocks.join(" | "));
        let (_, listed) = mcp.call("list_instances", json!({})).await;
        let profile = profile_in(&listed, "idle");
        let moved = profile.is_some() && profile != profile_in(opened, "idle");
        mcp.report("#260 list_instances shows its new profile", moved, &listed);
        let (before, after) = (profile_in(first, "default"), profile_in(&listed, "default"));
        let moved = before.is_some() && after.is_some() && before != after;
        mcp.report("#265 and the default instance's", moved, &listed);
    }

    /// #260: a browser the server attached to is never closed for being
    /// idle: its page keeps its state and no note comes.
    /// A tab of its own is marked: the suite leaves a page that closes
    /// itself, which an attaching server may list first.
    async fn idle_attached(args: &str) {
        let args = idle_args(args);
        let mut mcp = Mcp::start(&args.iter().map(String::as_str).collect::<Vec<_>>()).await;
        let (_, opened) = mcp.call("open_tab", json!({"url": "about:blank"})).await;
        let opened: Value = opened
            .find('{')
            .and_then(|at| serde_json::from_str(&opened[at..]).ok())
            .unwrap_or_default();
        let tab = opened["tab_id"].as_str().unwrap_or_default().to_string();
        let mark = json!({"tab_id": tab, "expression": "window.__idle260 = 260; 1"});
        mcp.step(("#260 mark the attached page", "evaluate_js"), mark, "1")
            .await;
        tokio::time::sleep(IDLE_WAIT).await;
        let read = json!({"tab_id": tab, "expression": "window.__idle260"});
        let (ok, blocks) = mcp.call_blocks("evaluate_js", read).await;
        let kept = ok && blocks.len() == 1 && blocks[0].contains("260");
        mcp.report(
            "#260 an attached browser is kept",
            kept,
            &blocks.join(" | "),
        );
        let _ = mcp.call("close_tab", json!({"tab_id": tab})).await;
        let failures = mcp.finish().await;
        assert!(failures.is_empty(), "{args:?}: failed steps {failures:?}");
    }

    /// The attach suite's steps on the default instance (`chrome`: the
    /// attached browser is Chrome).
    fn attach_steps(base: &str, chrome: bool) -> Vec<Step> {
        [
            tab_steps("default", base),
            runtime_steps("default"),
            dialog_and_wait_steps("default"),
            pierce_steps("default"),
            snapshot_steps("default"),
            table_steps("default"),
            settle_steps("default"),
            changes_steps("default"),
            rich_editor_steps("default"),
            label_steps("default"),
            clickable_steps("default"),
            hover_reveal_steps("default"),
            element_shot_steps("default"),
            widget_steps("default"),
            form_steps("default"),
            upload_steps("default"),
            pdf_steps("default", chrome),
            video_steps("default", chrome),
            key_and_pointer_steps("default"),
            key_combination_steps("default"),
            storage_steps("default"),
            emulate_steps("default", chrome),
            closed_root_steps("default", chrome),
            network_steps("default", chrome),
            worker_steps("default"),
            request_detail_steps("default"),
            other_page_steps("default", base),
            form_issue_steps("default", base, chrome),
            upload_label_steps("default", base),
            viewport_point_steps("default", base),
            debugger_steps("default", base, chrome),
        ]
        .concat()
    }

    /// Attach mode: steps 3, 5 and 11 on the default instance, then
    /// `stop_browser`; a second attach must succeed afterwards.
    async fn attach(variable: &str) {
        let Ok(args) = std::env::var(variable) else {
            println!("SKIP attach suite ({variable} not set)");
            return;
        };
        let mut args: Vec<&str> = args.split_whitespace().collect();
        args.extend(["--tool-groups", "all"]);
        let base = serve().await;
        let mut mcp = Mcp::start(&args).await;
        mcp.attached_steps(attach_steps(&base, variable.contains("CHROME")))
            .await;
        let stop = json!({"instance_id": "default"});
        mcp.step(("stop_browser", "stop_browser"), stop, "keeps running")
            .await;
        let mut failures = mcp.finish().await;

        let mut again = Mcp::start(&args).await;
        let eval = json!({"expression": "1 + 1"});
        again
            .step(("second attach answers", "evaluate_js"), eval, "2")
            .await;
        failures.extend(again.finish().await);
        assert!(failures.is_empty(), "{variable}: failed steps {failures:?}");
        idle_attached(&std::env::var(variable).unwrap_or_default()).await;
    }

    #[tokio::test]
    #[ignore = "requires a real Chrome installation"]
    async fn e2e_chrome() {
        smoke("chrome").await;
        sigterm_then_relaunch("chrome").await;
    }

    #[tokio::test]
    #[ignore = "requires a real Firefox installation"]
    async fn e2e_firefox() {
        smoke("firefox").await;
        sigterm_then_relaunch("firefox").await;
    }

    #[tokio::test]
    #[ignore = "requires real Chrome and Firefox installations"]
    async fn e2e_idle_timeout() {
        idle_relaunch("chrome").await;
        idle_relaunch("firefox").await;
    }

    /// #165: on Chrome 158+, `fill_input` and `press_key` act in a frame
    /// of another origin whose embedder denies it
    /// `focus-without-user-activation`: its `<iframe>` is handed the focus
    /// from the page. An older Chrome does not know the policy: the steps
    /// pass there without the delegation.
    #[tokio::test]
    #[ignore = "requires a real Chrome installation (158 or later to meet the policy)"]
    async fn e2e_chrome_focus_policy() {
        let base = serve().await;
        let mut mcp = Mcp::start(&[]).await;
        let i = json!("default");
        mcp.steps(vec![
            (
                "#165 open a frame denied focus without activation",
                "navigate",
                json!({"instance_id": i, "url": format!("{base}/focus-policy.html")}),
                "Navigated to",
            ),
            (
                "#165 the frame is read",
                "snapshot",
                json!({"instance_id": i}),
                "textbox \"inner field\" [ref=f1e2]",
            ),
            (
                "#165 fill a field of the frame",
                "fill_input",
                json!({"instance_id": i, "selector": "f1e2", "text": "fp-typed"}),
                "Successfully filled",
            ),
            (
                "#165 press a key in the frame",
                "press_key",
                json!({"instance_id": i, "selector": "f1e2", "key": "!"}),
                "Pressed !",
            ),
        ])
        .await;
        let failures = mcp.finish().await;
        assert!(failures.is_empty(), "failed steps {failures:?}");
    }

    /// Adds a virtual authenticator with `args` on the tab `tab` (`$TAB`:
    /// the last opened); its `authenticator_id`.
    async fn add_authenticator(mcp: &mut Mcp, label: &str, args: Value) -> String {
        let args: Value = serde_json::from_str(&args.to_string().replace("$TAB", &mcp.last_tab))
            .unwrap_or_default();
        let (added, reply) = mcp.call("virtual_authenticator", args).await;
        mcp.report(label, added, &reply);
        let body: Value =
            serde_json::from_str(&reply[reply.find('{').unwrap_or(0)..]).unwrap_or_default();
        body["authenticator_id"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    }

    /// `evaluate_js` of `expression` on `tab`.
    fn on_tab(tab: &str, expression: &str) -> Value {
        json!({"tab_id": tab, "expression": expression})
    }

    /// #349: the first tab registers a passkey and signs in with it; a
    /// second add is refused; a second tab opens on `page`.
    fn passkey_steps(page: Value) -> Vec<Step> {
        let first = |expression| on_tab("tab-1", expression);
        vec![
            (
                "#349 register a passkey",
                "evaluate_js",
                first("reg('required', 'required')"),
                "registered",
            ),
            (
                "#349 sign in with it",
                "evaluate_js",
                first("auth('required')"),
                "same-credential",
            ),
            (
                "#349 a second add is refused",
                "virtual_authenticator",
                json!({"action": "add"}),
                "!holds one at most",
            ),
            ("#349 open a second tab", "open_tab", page, "tab_id"),
        ]
    }

    /// #349: the second tab's authenticator cannot verify the user.
    fn unverified_steps() -> Vec<Step> {
        let second = |expression| on_tab("$TAB", expression);
        vec![
            (
                "#349 register without verification",
                "evaluate_js",
                second("reg('discouraged', 'discouraged')"),
                "registered",
            ),
            (
                "#349 refused when verification is required",
                "evaluate_js",
                second("auth('required')"),
                "refused NotAllowedError",
            ),
            (
                "#349 signed in when it is not",
                "evaluate_js",
                second("auth('discouraged')"),
                "same-credential",
            ),
            (
                "#349 the first tab still signs in",
                "evaluate_js",
                on_tab("tab-1", "auth('required')"),
                "same-credential",
            ),
        ]
    }

    /// #349: the first tab removes its own authenticator, not the second's.
    fn removal_steps(first: &str, second: &str) -> Vec<Step> {
        let remove =
            |id: &str| json!({"tab_id": "tab-1", "action": "remove", "authenticator_id": id});
        vec![
            (
                "#349 another tab's id is refused",
                "virtual_authenticator",
                remove(second),
                "!is not this tab's",
            ),
            (
                "#349 remove the first tab's",
                "virtual_authenticator",
                remove(first),
                "removed",
            ),
            (
                "#349 the page signs in with it no more",
                "evaluate_js",
                on_tab("tab-1", "auth('required')"),
                "refused",
            ),
        ]
    }

    /// #349: a tab with a verifying virtual authenticator registers a
    /// passkey and signs in with it (the same credential); a second tab
    /// whose authenticator cannot verify the user is refused an assertion
    /// that needs it, and given one that does not; each tab removes only
    /// its own. On `localhost`: WebAuthn refuses an IP address as the RP
    /// ID (Chrome 158: `This is an invalid domain`).
    #[tokio::test]
    #[ignore = "requires a real Chrome installation"]
    async fn e2e_chrome_virtual_authenticator() {
        let base = serve().await.replace("127.0.0.1", "localhost");
        let mut mcp = Mcp::start(&["--tool-groups", "emulation"]).await;
        let page = json!({"url": format!("{base}/passkey.html")});
        let open = ("#349 open the page", "navigate");
        mcp.step(open, page.clone(), "Navigated to").await;
        let verifying = json!({"action": "add", "transport": "internal"});
        let first = add_authenticator(&mut mcp, "#349 add a verifying one", verifying).await;
        mcp.steps(passkey_steps(page)).await;
        let cannot = json!({"tab_id": "$TAB", "action": "add", "has_user_verification": false});
        let second = add_authenticator(&mut mcp, "#349 add one that cannot verify", cannot).await;
        mcp.steps(unverified_steps()).await;
        mcp.steps(removal_steps(&first, &second)).await;
        let failures = mcp.finish().await;
        assert!(failures.is_empty(), "failed steps {failures:?}");
    }

    #[tokio::test]
    #[ignore = "requires tests/chrome.sh start"]
    async fn e2e_chrome_attach() {
        attach("BCM_E2E_ATTACH_CHROME").await;
    }

    #[tokio::test]
    #[ignore = "requires tests/firefox.sh start"]
    async fn e2e_firefox_attach() {
        attach("BCM_E2E_ATTACH_FIREFOX").await;
    }
}
