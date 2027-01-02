# browser-control-mcp

[![Discord](https://img.shields.io/discord/1566088811354656778?label=Discord&logo=discord)](https://discord.gg/JDfcmD73A)
[![npm downloads](https://img.shields.io/npm/d18m/@raultov/browser-control-mcp?label=npm%20downloads&logo=npm)](https://www.npmjs.com/package/@raultov/browser-control-mcp)
[![Glama](https://glama.ai/mcp/servers/raultov/browser-control-mcp/badges/score.svg)](https://glama.ai/mcp/servers/raultov/browser-control-mcp)

**Browser Control MCP** lets an AI agent control **and debug** real browsers
at runtime: breakpoints, pause on load, call frames, evaluation in a paused
frame, stepping and script search on **Chrome (CDP)** and **Firefox
(WebDriver BiDi + Firefox RDP)**, plus navigation, DOM, input, screenshots,
console and network capture.

It is the successor of
[chrome-debug-mcp](https://github.com/raultov/chrome-debug-mcp) (it starts
from a copy of its code) and complements Playwright MCP or
chrome-devtools-mcp with runtime JavaScript debugging on both browsers.

> **Status: stable (1.22.0).** Tools, their arguments and the fields of
> their replies follow semantic versioning: a change that breaks them
> waits for a new major version. Differences between Chrome and Firefox are
> in [Limitations and TODO](#limitations-and-todo); what has not been
> verified, in [Untested](#untested). Please report problems in the
> [issues](https://github.com/raultov/browser-control-mcp/issues), as
> [Reporting issues](#reporting-issues) says.

🌐 Website: [browsercontrol.dev](https://browsercontrol.dev), with a debugging session to step through and the install commands for each system.

💬 Questions, ideas or feedback: join us on [Discord](https://discord.gg/JDfcmD73A), where every release is announced in #announcements.

## Comparison with Playwright MCP, chrome-devtools-mcp and Selenium MCP

Measured on 2027-01-02 with browser-control-mcp 1.22.0 built from
the current sources, `@playwright/mcp` 0.0.88,
`chrome-devtools-mcp` 1.17.0 (the latest of both on npm that day) and the
official Selenium MCP server (`SeleniumHQ/mcp` 0.1.0, "v1 in progress",
not on npm yet: a checkout of commit `655396f`), driven by the
same stdio client through the same tasks on Chrome 158.0.8127.107
(headless, Linux) with `tests/compare/bench.py`. Every outcome was checked
in the page, not taken from the reply. Tokens are estimated as characters
/ 4 for every server. Every cell of "What each one can do" was checked
on 2026-12-20, with browser-control-mcp 1.13.0 and those versions of the
others, in their sources and by running them (the `tests/compare`
scenarios for frames of another origin, HTTP authentication, top-level
`await`, mocks, offline mode, PDF, cookies and web storage; a covered
element, a cross-origin iframe's snapshot and the credential headers by
hand); what browser-control promises there, and what it does not, is in
[Scope of the convenience features](#scope-of-the-convenience-features).

**What each one can do**

| | browser-control-mcp | Playwright MCP | chrome-devtools-mcp | Selenium MCP |
| --- | --- | --- | --- | --- |
| JavaScript debugger (breakpoints, call frames, stepping, script search) | **✓ Chrome and Firefox** (pause on load: Chrome; `--tool-groups debug`) | ✗ | ✗ (logpoints, which log and never pause) | ✗ |
| Firefox | **✓ next to Chrome, same tools** | ✓ one browser per server | ✗ | ✓ one browser per server (`--browser firefox`, or `edge`) |
| Several browsers and instances at once | **✓** | ✗ | ✗ | ✗ |
| Selectors | CSS, snapshot refs, `host >>> inner` into shadow roots and iframes | CSS and Playwright selectors and locators (`getByRole(...)`), snapshot refs | snapshot refs only | snapshot refs only |
| Frames of another origin (payment forms, embedded editors) | ✓ in the snapshot, refs `f2e5` for every input tool, their console and network in the tab's logs | ✓ refs `f1e5` | ✓ refs `2_4` | ✓ refs `f5e1` |
| Snapshot of a long page | **bounded at 50 000 characters**, `find_in_snapshot` searches the rest | unbounded | unbounded | unbounded; controls, headings, alerts, dialogs and frames only unless `all: true` |
| Waits for the page to react after an action | ✓ ~50 ms when nothing reacts | ✓ ~500 ms | ✓ ~200 ms | ✗ answers at once: a request the click starts is not waited for |
| Clicking a covered or hidden element | **fails at once, naming the overlay** | fails after a 5 s timeout | fails after a 5 s timeout, not naming the overlay | fails after about 1 s, naming the overlay |
| Page behind HTTP authentication (401) | **fails at once naming its scheme and realm and how to log in** (credentials in the URL), on Chrome and Firefox | fails with Chrome's invalid-credentials network error | reports success, with the same error and the console's 401 in the text | reports success, with an empty page |
| Mock requests, offline mode | ✓ | ✓ | ✓ with `--categoryNetworkMocks`: a local file (status 200), another URL's response or an abort; offline | ✗ |
| PDF | ✓ file or inline | ✓ file (Chromium only) | ✗ | ✓ file (`--caps pdf`) |
| Cookies and web storage | ✓ values hidden unless asked | ✓ values shown | ✗ | ✓ values shown (`--caps storage`) |
| Secrets masked in output (`--secrets`) | **✓ a whole value, as written and JSON-, HTML- or URL-encoded** (up to six layers) | ✓ the literal text only: a value with `"` or `&` shows once the reply is JSON-, HTML- or URL-encoded | ✗ | ✗ (password fields' values are never shown) |
| `await` at the top level of evaluated code | **✓ statements as in a console** (`const r = await fetch(u); r.status`), the last expression's value returned | ✗ takes a function (`async () => { ... }`) or an expression | ✗ takes a function; `format: "script"` runs statements, without `await` | ✗ takes a function, only with `--allow-evaluate` |
| Credential headers in a request's details (`Authorization`, `Cookie`, `X-Api-Key`...) | **hidden by default**: only the standard headers on an allowlist of exact names show their value | shown (Playwright leaves out `Cookie` and `Set-Cookie`) | shown; `--redactNetworkHeaders` (off by default) hides them the same way | no request details: method, URL and status only |
| WebSocket frames and closes | **✓ per connection**: the document's, its frames', its workers' and its popups' (a Firefox popup's from when the debugger attaches) | ✗ not listed | ✗ not listed | ✗ not listed |
| Performance | vitals + insights (INP, LCP breakdown and discovery, layout shifts, render-blocking, long scripts, DOM size, images, third parties; on Chrome: forced reflows, unused JS/CSS, trace export `.json`/`.gz`, DOM/listener counters after GC); network throttling; CPU throttling on Chrome | trace file | trace + insights; CPU and network throttling | ✗ |
| Page audit (accessibility, SEO, best practices) | ✓ `audit_page`, on Chrome and Firefox: failing elements with snapshot refs, no bundle; `lighthouse_report`: Lighthouse-style 0-100 scores of a cold mobile or desktop load (performance from a trace, with Speed Index, on Chrome) and the points each failing check costs | ✗ | Lighthouse, Chrome only: scores, failing elements with selectors, reports saved to disk | ✗ |
| Heap snapshots, CSS styles, screencast | CSS styles (`get_css_styles`, Chrome and Firefox), screencast (`record_video`, Chrome); no heap snapshots | video, tracing | ✓ (heap analysis with `--memoryDebugging`) | ✗ |
| Virtual WebAuthn authenticator (passkeys) | ✓ `virtual_authenticator`, Chrome (`--tool-groups emulation`) | ✗ | ✓ with `--categoryWebauthn` | ✗ |
| Generates Playwright test code | ✗ | ✓ | ✗ | ✗ |
| Telemetry | **none** | none found | usage statistics on by default; traced URLs sent to CrUX; an npm update check | Selenium Manager's usage statistics, daily, on by default (`SE_AVOID_STATS`) |
| Single native binary (no Node.js) | **✓** | ✗ | ✗ | ✗ (Node.js, plus the WebDriver driver Selenium Manager downloads: `chromedriver`, `geckodriver` or `msedgedriver`) |

**Measured**

| Task | browser-control-mcp | Playwright MCP | chrome-devtools-mcp | Selenium MCP |
| --- | --- | --- | --- | --- |
| MCP tools exposed | 31 by default; 41 with the debugger (`--tool-groups debug`); 60 with every group | 25 by default; 72 with every `--caps` | 38 by default; 68 with every category flag | 24 by default (5 of them for Selenium Grid); 47 with `--allow-evaluate --caps pdf,storage,vision` |
| Tool list in context, default tools | **5 124 tokens** (6 752 with the debugger) | 5 733 tokens | 9 997 tokens | 2 082 tokens |
| Server instructions in context (Claude Code and opencode put them in the system prompt) | 309 tokens (427 with the debugger) | none | none | 96 tokens |
| Tool list in context, every opt-in tool on | **11 906 tokens** | 12 867 tokens | 18 314 tokens | 3 868 tokens |
| Snapshot of Hacker News | **3 864 tokens** | 10 428 tokens | 5 769 tokens | 1 468 tokens without the text; 6 326 with it (`all: true`) |
| Snapshot of Wikipedia "Web browser" | **12 565 tokens** (cut, searchable) | 33 174 tokens | 27 580 tokens | 3 615 tokens without the text; 14 672 with it |
| Snapshot of MDN `<input>` | **12 545 tokens** (cut, searchable) | 160 296 tokens | 76 122 tokens | 18 995 tokens without the text; 73 437 with it. Its navigation there fails ("Cannot find context"), though the page loads |
| Log in step by step (8 calls) | **305 tokens, 0.7 s** | 937 tokens, 1.1 s | 411 tokens, 1.4 s | 686 tokens, 0.7 s |
| Log in with `fill_form` (5 calls) | **328 tokens, 0.5 s** | 447 tokens, 0.6 s | 355 tokens, 0.8 s | 429 tokens, 0.6 s |
| Click, median | 66 ms | 516 ms | 233 ms | **25 ms** (it does not wait for the page to react) |
| Evaluate JavaScript, median | **0 ms** | 501 ms | 202 ms | 1 ms |
| Navigate (local page), median | **46 ms** | 56 ms | 110 ms | 59 ms |
| Full-page screenshot of a 31 700 px page | cut at 16 384 px, with a note | 0.6 MB image in the reply, also saved to a file | saved to a file, with a warning that content past 16 384 px may repeat or be corrupted | ✗ the viewport only |
| Navigation to an unknown host | error | error | success with the error in the text | error |
| Navigate, then read the console (log, warning, errors) | 218 tokens (keeps the same site's earlier messages, here a favicon 404) | 191 tokens | 160 tokens | 70 tokens: no locations or stack, the logged object as `Object(1)` |
| Navigate, then read the network log (3 requests) | 193 tokens (also lists the documents of the 2 pages before) | 116 tokens | 116 tokens | 81 tokens: the 2 requests the page fetched stay `pending` |

## Advantages of a native Rust binary

browser-control-mcp is one compiled program; Playwright MCP,
chrome-devtools-mcp and Selenium MCP run on Node.js. Measured on
2027-01-02 with `tests/compare/footprint.py` (median of 5 runs, Linux,
Chrome 158 headless): browser-control-mcp 1.22.0, `@playwright/mcp`
0.0.88 and `chrome-devtools-mcp` 1.17.0, each started with `npx` as its
README shows, and with `node` directly; Selenium MCP 0.1.0 (commit
`655396f`) with `node` from a checkout, since it is not on npm yet.

| | browser-control-mcp | Playwright MCP | chrome-devtools-mcp | Selenium MCP |
| --- | --- | --- | --- | --- |
| Needs at run time | **nothing else**; on Linux, OpenSSL 3, which most systems have | Node.js | Node.js | Node.js and `chromedriver` (for Chrome) |
| Installed | **one 37 MB file** (an 8.3 MB download on Linux x64) | 20 MB of npm packages, plus Node.js | 11 MB of npm packages, plus Node.js | 55 MB of npm packages, plus Node.js and a 30 MB `chromedriver` |
| Start, until it answers MCP `initialize` | **4 ms** | 180 ms; 423 ms with `npx` | 127 ms; 362 ms with `npx` | 126 ms |
| Memory of the server, idle (browser left out) | **15 MB** | 118 MB | 86 MB | 87 MB |
| Memory of the server after 4 navigations | **26 MB** | 125 MB | 156 MB | 94 MB |
| Extra process | none | npm under `npx`, 105 MB | npm under `npx`, 104 MB | `chromedriver`, 20 MB |

- **It starts at once.** A client that starts a server for each session or
  each subagent waits 4 ms instead of about 0.1 to 0.4 s. The
  `npx ...@latest` command the other READMEs give also asks the npm
  registry for the latest version each time it starts (checked with
  `npx --loglevel=http`), and downloads it when there is a new one;
  browser-control runs what was installed, also offline.
- **It uses 4 to 8 times less memory.** 15 to 26 MB against 86 to 156
  MB (plus 20 MB for Selenium's `chromedriver`, or about 105 MB for npm
  under `npx`), so many agents, each with its own server, fit on one
  machine. The browsers themselves use the same memory whatever drives
  them.
- **Nothing else to install.** No Node.js (its `node` binary alone is
  150 MB in v26.13.0 on Linux), npm, `node_modules` or WebDriver driver,
  and no clash with the Node.js version a project pins: one file from
  Homebrew, npm (which downloads the binary), the GitHub release, the MSI
  or `cargo install`. On Linux it uses the system's OpenSSL 3, which a
  minimal system or container may lack ([Linux](#linux)).
- **Work on each reply is cheap.** `--secrets` masks a 100 000-character
  reply with 100 overlapping secrets in about 10 ms, and top-level `await`
  is found by a native JavaScript parser, in the server's own process.
- **A bug fails one call, not the session.** `unsafe` code is denied, and
  `unwrap`, `expect` and `panic!` are lint errors outside tests: an
  unexpected case comes back as a tool error, and the agent's session goes
  on.

What it does not change: the browser's own work. Launching Chrome and
loading a page take the same time whatever drives it (the first
navigation, which launches Chrome, took 188 to 417 ms with the four
servers; Selenium MCP also starts `chromedriver` then). The faster clicks
and evaluations in [Measured](#comparison-with-playwright-mcp-chrome-devtools-mcp-and-selenium-mcp)
come mostly from how long each server waits after an action for the page
to react (about 50 ms here when nothing reacts, 500 ms in Playwright MCP,
200 ms in chrome-devtools-mcp, none in Selenium MCP), not from the
language.

## Supported browsers

| Browser | Protocol | Validated with |
| --- | --- | --- |
| Chrome / Chromium | Chrome DevTools Protocol | Google Chrome 158.0.8127.107 (Linux) |
| Firefox | WebDriver BiDi, plus the Firefox Remote Debugging Protocol (RDP) for the JavaScript debugger | Firefox 162.0 (Linux, snap) |

The default browser is Chrome. Every instance runs one browser for its whole
life: start the server with `--browser firefox`, or pass
`"browser": "firefox"` to `open_instance`. If Chrome is not installed but Firefox
is, the launch error says so and tells the agent to ask you before switching.

## Tool groups

Every tool listed costs the agent context on every turn, so niche and risky
tools are off by default and listed only with `--tool-groups`:

| Group | Tools | Why it is opt-in |
| --- | --- | --- |
| `debug` | `set_breakpoint`, `remove_breakpoint`, `step_over`, `step_into`, `step_out`, `call_stack`, `evaluate_on_call_frame`, `pause_on_exceptions`, `search_scripts`, `pause_on_load` | the JavaScript debugger: 10 tools only a debugging session needs (`resume` is always listed, so a page that paused itself can go on) |
| `storage` | `cookies`, `web_storage` | reads and changes session tokens |
| `files` | `upload_file`, `save_pdf`, `record_video` | reads and writes files of the machine |
| `raw` | `send_cdp_command`, `send_bidi_command`, `send_rdp_request`, `get_custom_events` | anything the protocol allows |
| `perf` | `get_performance_metrics`, `profile_page_performance`, `audit_page`, `lighthouse_report` | niche |
| `emulation` | `emulate`, `virtual_authenticator` | niche |
| `network` | `mock_route`, `list_routes`, `remove_route`, `set_offline` | changes what the page receives |

`--tool-groups all` lists every group. The page, input and observation
tools and `resume` are always listed (31 tools), plus `enable_proxy_auth` with
`--proxy-server` and the WebMCP tools with `--enable-webmcp`. A tool of a
group that is off fails naming the flag, and the server's instructions name
the groups that are off, so the agent can tell the user which flag a task
needs; they describe only what the run lists (the debugger, cookie import,
proxy and WebMCP paragraphs come with their flags). The list is fixed for the server's
life: it never changes during a session, so clients can cache it. Tools
that only read (`snapshot`, `find_in_snapshot`, `inspect_dom`,
`capture_screenshot`, `wait_for`, `audit_page`, `call_stack`,
`search_scripts`, `get_css_styles`, `get_performance_metrics`, the `list_*`
and WebMCP list/get tools) carry the MCP annotation `readOnlyHint` (not
those whose `clear` removes what they read), and those whose effect is easy to undo
(`open_tab`, `emulate`, `set_breakpoint`, `mock_route`...)
`destructiveHint: false`; the others keep the protocol's defaults.

## Feature matrix

✓ supported, ✗ not available (the tool answers a capability error naming the
tool, the browser and the reason; nothing is sent to the browser), partial:
see the note.

| Tool | Chrome | Firefox | Notes |
| --- | --- | --- | --- |
| `open_instance` | ✓ | partial | `features`, `copy_cookies` and `source_profile` are Chrome only |
| `close_instance` | ✓ | ✓ | |
| `list_instances` | ✓ | ✓ | each instance reports its `browser` and `capabilities` |
| `restart_browser` | ✓ | ✓ | was `restart_chrome`; refused on a Chrome or Firefox the server attached to (not launched by it); the new browser's first page is registered as a tab |
| `stop_browser` | ✓ | ✓ | was `stop_chrome`; on an attached Chrome or Firefox it only disconnects (Firefox: ends the session), the browser keeps running and the reply says so |
| `open_tab` | ✓ | ✓ | the new tab becomes the active one, in front; with `background: true` it opens behind them, and the tab active and the one shown stay so (the new one is reached by its `tab_id`; on Chrome its page is hidden: `capture_screenshot` and `record_video` need `switch_tab`), unless no tab was active; an instance's start tab still blank and unlabelled, when it is the only tab, is used, once, instead of opening a second tab beside it (the next `open_tab` opens its own; on Chrome, never after the session reconnected to the browser, as it does once the last tab was closed); with `url`, that page is the tab's first history entry (on Chrome, `history.length` still counts the blank creation page when the page adds entries while loading: `pushState`, a script redirect); with `isolated: true` it is a new visitor's: cookies, storage, cache and service workers of its own, empty at first, which only the pages it opens share and which go once the last of them closes; `emulate` and the other tools act there as in any tab; never the start tab ([details](docs/BEHAVIOUR.md#open_tab)) |
| `close_tab` | ✓ | ✓ | `tab_id` defaults to the active tab; the most recently active open tab (else the newest) becomes active and is brought to the front; it answers once the browser no longer lists the page (Chrome: at most 2 s), so the next tool never reaches the closed one |
| `list_tabs` | ✓ | ✓ | tabs in the order they were opened (`tab-2` before `tab-10`); like any other tool it launches or connects to the instance's browser, so a fresh instance lists its start tab (`about:blank`); `isolated: true` on one whose cookies are not the instance's |
| `list_downloads` | ✓ | ✓ | the files the instance's pages downloaded (at most 100), oldest first (`id`, `url`, `file_name`, `path` once complete, `state` `in_progress` / `completed` / `canceled`, sizes, `tab_id`), and the `directory` they are saved in; an input action that starts a download says where the file went. Chrome: saved under its guid (`Browser.setDownloadBehavior` `allowAndName`), then given its name without replacing a file (`data (1).csv`); Firefox: `browser.setDownloadBehavior`, numbered by Firefox (`data(1).csv`), sizes read from the saved file |
| `switch_tab` | ✓ | ✓ | |
| `navigate` | ✓ | ✓ | `url` must be absolute (`http`, `https` or `file`; a `javascript:` URL is refused, pointing to `evaluate_js`), or `history: "back"` / `"forward"` moves one entry of the tab's history; waits for the page to load (at most 30 s, else with a note) and answers the final URL and the HTTP status; fails saying why on a network error, on a URL the browser downloads instead of opening, on a page that asks for an HTTP login (a 401 with a `Basic`, `Digest` or `NTLM` challenge: log in with `http://user:password@host/path`), on a dialog or a debugger pause while loading, and at either end of the history; `init_script` is JavaScript to run before the scripts of each page the tab loads, from this one on, and of its frames, until another replaces it (`""` removes it; the replies say while one is set), and fails with nothing loaded when it does not compile ([details](docs/BEHAVIOUR.md#navigate)) |
| `reload` | ✓ | ✓ | `init_script` as `navigate`'s; a pause, a dialog or HTTP authentication while loading fails at once, as with `navigate` (`navigation_matrix.py`, on both browsers: a page whose session expired, reloaded or reached by a `history` move) |
| `scroll` | ✓ | ✓ | reports the window positions before and after; `wheel: true` dispatches a real mouse wheel event instead (`x`/`y` pixels, default 100 down) at `selector` or the viewport's centre, for a canvas or map listening to `wheel` (Chrome `Input.dispatchMouseEvent` `mouseWheel`, Firefox a BiDi `wheel` action) |
| `emulate` | ✓ | partial | `emulation` group; viewport (`width`/`height`, `device_scale_factor`, `mobile`), media (`color_scheme`, `reduced_motion`, `forced_colors`, `media`), `user_agent`, `locale`, `timezone`, `geolocation` (with the permission to read it), `cpu_throttling` (1–20×), `cpu_performance_tier`, `network_throttling` (`slow-3g`, `fast-3g`, `4g`, `none`); each call adds to the earlier ones, `reset` removes them (not `set_offline`'s switch); answers what the page now sees; the tab's frames of another origin are emulated too (Firefox: not the position). Firefox: no `mobile`, `forced_colors`, `cpu_throttling` or `cpu_performance_tier` (each fails saying why); `color_scheme` needs Firefox 159 or later, and `reduced_motion`, `media` and `network_throttling` its debugger port. Chrome can drop `media` at a navigation: give it again then. Not emulated: the tab's service worker, and a worker already running keeps the real user agent. Chrome holds one locale and one time zone per renderer process: a page and the popups it opens on its site share them, and a tab refused its own is told which tab holds them ([details](docs/BEHAVIOUR.md#emulate)) |
| `virtual_authenticator` | ✓ | ✗ | `emulation` group; Chrome's `WebAuthn` domain (WebDriver BiDi has no virtual authenticators); `action: "add"` adds a CTAP2 authenticator whose user's presence is simulated (`transport` `usb` or `internal`; `has_resident_key`, `has_user_verification` and `is_user_verified`, true by default, fixed when added) and returns its `authenticator_id`, `action: "remove"` removes it; one per tab, kept across its navigations and forgotten when it closes; WebAuthn needs a domain: `localhost` works, an IP address such as `127.0.0.1` does not ([details](docs/BEHAVIOUR.md#virtual_authenticator)) |
| `wait_for` | ✓ | ✓ | waits (checking every 100 ms, at most 30 s) until every condition given holds: a visible `text` appears or `text_gone` disappears (in the page, its open shadow roots and same-origin iframes), the first match of `selector` is `visible` / `hidden` / `attached` / `detached`, or the URL contains `url`; a dialog, a debugger pause that comes meanwhile or the tab closing ends the wait at once; on timeout it fails naming what is missing, and the pause of a page that was paused before ([details](docs/BEHAVIOUR.md#wait_for)) |
| `inspect_dom` | ✓ | ✓ | includes open shadow roots and same-origin iframes (cross-origin ones are noted); at most 100 000 characters without `query` (cut in the page) |
| `get_css_styles` | ✓ | ✓ | why an element looks as it does: the rules that match it, highest priority first (the `style` attribute as `element.style`), each with `selector`, `origin` (`author`, `inline-style`, `user-agent`), `stylesheet`, 0-based `line_number` and `column_number` where it is written (not given for a constructed sheet's rules, nor for every rule of a sheet a script changed), `at_rules` (`@layer`, `@supports`, `@media`, `@container`) and its declarations marked `important`, `invalid` or `overridden` (the server's reading: see the [scope](#scope-of-the-convenience-features)); `pseudo_elements`; `include_inherited` adds the ancestors' rules, `include_user_agent` the browser's, `properties` narrows the declarations, `max_rules` (30, at most 200); `computed` values of what is declared. Chrome: the `CSS` domain; Firefox: its inspector over the debugger port ([details](docs/BEHAVIOUR.md#get_css_styles)) |
| `snapshot` | ✓ | ✓ | outline of the page to act on it: one line per element that has a role, with its name, states (`[checked]`, `[disabled]`, `[required]`, `[invalid]`, `[expanded=…]`…), value and a ref (`e12`) that every selector argument takes until the page navigates; through open shadow roots and same-origin iframes (Chrome: closed shadow roots too); a frame of another origin is `[frame=f2]` with its refs prefixed (`f2e5`; at most 20 frames, 5 deep); hidden and inert content is left out; a native `<select>` lists its options; `selector` and `depth` narrow it; at most 50 000 characters (`find_in_snapshot` searches the rest). Roles and names are computed in the page by the same script on both browsers and approximate the accessibility tree (see the [scope](#scope-of-the-convenience-features)) ([details](docs/BEHAVIOUR.md#snapshot)) |
| `find_in_snapshot` | ✓ | ✓ | `text` (case-insensitive) or `regex` over the whole outline; matching lines under their ancestors, at most 20 |
| `record_video` | ✓ | ✗ | `files` group; Chrome 156 or later (`Page.startScreenRecording`; WebDriver BiDi has no video recording); `action: "start"` (optional `frame_rate` 1–60, `max_width`, `max_height`), then `action: "stop"` writes an MP4 (AV1) to `path` (an absolute `.mp4` under the upload roots) or to a new file in the temp directory and returns `{path, bytes, duration_s}`; at most 256 MB; a hidden tab draws no frames |
| `save_pdf` | ✓ | ✓ | `files` group; prints the tab as the browser's print does (`landscape`, `print_background`, `scale` 0.1–2, `page_ranges` like `1-3, 5`; ranges that leave no page fail); with `path` (an absolute `.pdf` under the upload roots) writes the file and answers `{path, bytes, pages}`, else returns the PDF as an embedded `application/pdf` resource (at most 5 MB) ([details](docs/BEHAVIOUR.md#save_pdf)) |
| `capture_screenshot` | ✓ | ✓ | `format` `png`, `jpeg` (or `jpg`) or `webp`, with `quality`; `full_page` captures the whole page, at most 16 384 CSS pixels per side (a note says when it is cut; the image has that times the device pixel ratio); `selector` captures one element (CSS, `host >>> inner` or a snapshot ref), scrolled into view for the capture and the scroll put back; a hidden or zero-size element is refused. Chrome: a tab in the background of its window is refused, naming `switch_tab` ([details](docs/BEHAVIOUR.md#capture_screenshot)) |
| `click_element` | ✓ | ✓ | scrolls the element into view, moves the mouse onto it and clicks with real mouse input; `button` (`left`, `right`, `middle`, or the side buttons `back` and `forward`), `click_count` (2 = double click) and `modifiers`; fails without clicking when the element is hidden, covered (a control shown only on hover is revealed first) or a disabled control; an element a CSS selector does not find yet, or a disabled control, is checked again for up to 2 s; `host >>> inner` selectors reach open shadow roots and same-origin iframes (also in `fill_input`, `scroll`, `wait_for`); `x` and `y` instead of `selector` click that point of the viewport, in CSS pixels, with nothing checked there; a dialog or a debugger pause the click causes is noted in a successful reply; `report_changes: true` (also on `hover`) adds the `snapshot` lines that changed during the call (`+` new, `-` gone; at most 20 lines; not across a navigation) ([details](docs/BEHAVIOUR.md#click_element)) |
| `fill_input` | ✓ | ✓ | types into a text field, textarea or contenteditable, replacing its content (`append: true`: after it), key by key so the page's handlers run; picks `<select>` options by value or label (on a `<select multiple>`, exactly the ones named one per line); sets `date`, `time`, `datetime-local`, `month`, `week`, `range` and `color` inputs to the text in their own format (`2026-10-31`, `13:45`, `72`, `#ff0000`); fails without typing on an element that cannot take the text; the reply says when the field ended with something else than the text, and never repeats the text; a dialog a handler opens is noted once the value is in, and fails the fill when it opened before that, or while the text was typed ([details](docs/BEHAVIOUR.md#fill_input)) |
| `press_key` | ✓ | ✓ | one key (a character, Enter, Tab, Escape, arrows, F1–F12...) with Control / Shift / Alt / Meta held (in `modifiers`, or written before the key as `Control+a`, `Shift+Tab` or `ControlOrMeta+c`: Meta on macOS, Control elsewhere), in `selector` (focused first, handed down from the page into a frame of another origin as `fill_input` does on Chrome) or the focused element; a shortcut types nothing |
| `hover` | ✓ | ✓ | moves the mouse over the element (scrolled into view; fails when hidden or covered); or, with `x` and `y` instead of `selector`, to that point of the viewport in CSS pixels, checked as `click_element`'s; a dialog its hover handler opens is noted in a successful reply, as for a click; `report_changes` as `click_element`'s |
| `drag` | ✓ | ✓ | presses on `from` (checked like `click_element`), moves in steps to the centre of `to` (which must then be in the viewport) and releases: sortable lists, boards, sliders; a `from` and a `to` in two documents (a same-origin iframe's element, reached with `>>>`, and the page's) are refused before anything moves, as those of frames of another origin are; HTML5 drag and drop is real on Chrome and simulated with script events on Firefox (its WebDriver input starts a native drag but never drops it), and the reply says so; a dialog the drop handler opens is noted in a successful reply |
| `fill_form` | ✓ | ✓ | several fields in one call, in order: text and `<select>` as `fill_input`, a checkbox or radio takes `true`/`false` and is clicked only when its state differs; answers each field's outcome; stops at the first field that fails, or after which the page opened a dialog, naming what was done and what was not; never echoes values ([details](docs/BEHAVIOUR.md#fill_form)) |
| `upload_file` | ✓ | ✓ | `files` group; sets the files of an `<input type=file>` (Chrome `DOM.setFileInputFiles`, Firefox `input.setFiles`), or of the file input a `<label>` is for (its `for`, or the input it wraps; hidden inputs too, measured on both browsers): the input's checks apply (disabled, one file without `multiple`) and the reply names it; a label of another kind of field is refused as not a file input; files must be under the upload roots (`--upload-root`, default the working and temp directories) |
| `handle_dialog` | ✓ | ✓ | accepts or dismisses the open `alert` / `confirm` / `prompt` / `beforeunload` dialog; accepting a `beforeunload` waits (at most 5 s, 30 s with `--local`) for the navigation it allowed and names the URL reached (`tests/differential/leave_matrix.py`, on both browsers: the page left by `navigate`, `reload`, a `history` move back or forward, and by its own link, form, `location.href` and `history.back()`); accepting a `prompt` without `prompt_text` answers its default, as a user pressing OK does; `next_dialog` is the dialog the page opened as this one closed, if any |
| `evaluate_js` | ✓ | ✓ | runs JavaScript in the page and answers its value as the page's `JSON.stringify` gives it (at most 100 000 characters, then `truncated: true`); a value without a JSON form (a Map, a Set, an Error, a cycle, a function, a symbol) has `value: null` and a `description`; `await` works at the top level, and the last expression statement's value is returned; a promise the code returns is awaited for 10 s, or `timeout_ms` (1 to 30 000); `user_gesture: true` runs it as if the user had just interacted; an error the code raises fails the call with what the browser reports: the code and its errors are the agent's (see the [scope](#scope-of-the-convenience-features)); code that navigates the page while it awaits fails saying so ([details](docs/BEHAVIOUR.md#evaluate_js)) |
| `cookies` | ✓ | ✓ | `storage` group; `get` / `set` / `delete`: the cookies sent to the page (or `url`; a cookie's path matches whole segments, `/app` is not sent to `/application`; a `Secure` cookie goes over https, and over http to a loopback host: `127.0.0.1`, `[::1]`, `localhost` and its subdomains) or of a `domain`; values hidden unless `show_values: true`; a cookie without `SameSite` has `same_site: null` (Chrome `Network.*Cookie*`, Firefox BiDi `storage.*`) |
| `web_storage` | ✓ | ✓ | `storage` group; `get` / `set` / `delete` / `clear` on the page's `localStorage` or `sessionStorage`; values hidden unless `show_values: true` |
| `get_console_logs` | ✓ | ✓ | one line per message, oldest first: `[level] text @ url:line`, repeats in a row folded (`[x3]`), uncaught errors and unhandled rejections with up to 5 stack lines; the tab's frames', workers' and service worker's messages too (see the [scope](#scope-of-the-convenience-features)); `level_filter`, `limit` (200, at most 1000), `clear`, and `include_details: true` for the JSON with every field; a message keeps at most 10 000 characters; cleared when the tab moves to another site. Firefox: page errors, CSS warnings and platform messages need the debugger port ([details](docs/BEHAVIOUR.md#get_console_logs)) |
| `get_issues` | ✓ | partial | the problems the browser diagnosed that the console hides or words vaguely, one line each, oldest first: `[code] title: summary @ url [xN]` (a cookie blocked or warned and why, a CORS or Content-Security-Policy block, mixed content, a deprecated feature…); `code` filters, `include_details` gives the browser's details, `clear` removes what was returned. Chrome: its DevTools Issues panel (`Audits` domain), with the elements an issue is about as refs, cleared when the tab moves to another site. Firefox has no Issues panel: its security and deprecation console messages are read as issues (they need the debugger port) ([details](docs/BEHAVIOUR.md#get_issues)) |
| `get_network_logs` | ✓ | ✓ | the tab's requests over its last 3 navigations (at most 1000 of each), its frames' and its workers' too, one line each, oldest first (`id METHOD url => status [type]`, or `failed: <reason>` / `pending`; the type as Chrome names it), then its WebSocket frames and closes, with the time since the page shown started (`+2.61s`; none on an earlier page's); `url_filter`, `type_filter`, `current_navigation_only`, `ws_content_filter`, `ws_direction_filter`, `clear`; `request_id` gives one request's headers and bodies, `include_details: true` every request's as JSON (bodies at most 64 000 characters; a body over 2 MB is not fetched and `response_body_omitted` says so; Chrome drops a tab's response bodies when it navigates) and the time of each WebSocket frame (`at`), opening (`opened_at`) and close (`closed_at`), in Unix ms by the browser's own stamp, or by the server's clock where it gives none (Firefox: an opening, and a close without a closing handshake; Chrome: the close of a socket whose page or frame went away); credential headers and request bodies are redacted unless `include_sensitive_headers` (see the [scope](#scope-of-the-convenience-features)). Not listed: the browser's own requests (`chrome://`, `devtools://`, `data:`, `about:`, extensions). Firefox: WebSocket frames need the debugger port, and a service worker's own requests are not listed ([details](docs/BEHAVIOUR.md#get_network_logs)) |
| `mock_route` | ✓ | ✓ | `network` group; the tab's requests whose URL, without its `#fragment`, matches a glob (`*`, `?`, `\` escapes) get a mocked `status`, `body` (text, at most 1 MB) or `body_file` (the absolute path of a file under the upload roots: any bytes, at most 10 MB, read again for each request), `content_type` and `headers` without reaching the network, or with `abort: true` fail with a network error (Chrome takes an `error_reason`; Firefox only `failed`); `resource_type` narrows a route to one kind of request: `Image`, `Script`, or `Fetch` / `XHR`, which are one kind (on Chrome a worker's own script and a module worker's imports are of no kind: Chrome calls them `Other`); the latest matching route wins; at most 50 routes per tab, kept until `remove_route` or the tab closes (see the [scope](#scope-of-the-convenience-features)). Chrome: not while `enable_proxy_auth` is active ([details](docs/BEHAVIOUR.md#mock_route)) |
| `list_routes` | ✓ | ✓ | `network` group; the tab's routes (each with its `status`, or `error` for one that aborts) with the requests each matched (`hits`), and, once the browser refused a route's response or its `body_file` could not be read, how many of them failed (`errors`) and why (`last_error`, at most 300 characters) |
| `remove_route` | ✓ | ✓ | `network` group; one route by id, or all |
| `set_offline` | ✓ | ✓ | `network` group; the tab's requests fail as without a network and `navigator.onLine` is false, until set back; it keeps `emulate`'s `network_throttling`; the tab's frames of another origin and workers too, not its service worker. Chrome still answers mocked routes and what its HTTP cache holds; Firefox fails mocked requests too, and both tools say so when both are on ([details](docs/BEHAVIOUR.md#set_offline)) |
| `get_custom_events` | ✓ | ✓ | `raw` group; `{events, total, truncated}`, the newest `limit` events; `clear` removes the returned ones; params over 64 000 characters of JSON are replaced by `{truncated, characters}`; Firefox: events of the modules subscribed with `send_bidi_command` (also those the server handles, such as `browsingContext.load`; a tab opening or closing, or an event without a context, goes to the active tab) and the event packets of actors addressed with `send_rdp_request` (`rdp.<type>`, e.g. `rdp.evaluationResult`) |
| `get_performance_metrics` | ✓ | partial | `perf` group; Chrome's metrics sorted by name, with the live `Documents`, `Nodes` and `JSEventListeners` of `Memory.getDOMCounters`; `Frames` is the page and the frames under it (`<iframe>`, `<frame>`, `<object>` and `<embed>` documents), counted in the page on both browsers (not those in closed shadow roots or in the shadow roots of a frame of another origin, nor, on Chrome, an `<embed>` in a shadow root; left out, with a note, when the page does not answer within 2 s); `collect_garbage: true` collects garbage first (`HeapProfiler.collectGarbage`), so reads after repeating an action show what it leaked; Firefox: `Nodes`, `Frames`, `Resources`, `TransferSize` from the Web Performance APIs and the DOM (no Performance domain; `Nodes` without closed shadow roots or the content of frames of another origin) and no garbage collection (WebDriver BiDi has none), plus notes ([details](docs/BEHAVIOUR.md#get_performance_metrics)) |
| `profile_page_performance` | ✓ | partial | `perf` group; the page's FCP, LCP, DCL and Load, of the current page or of a reload (`action: "reload"`); `insights: true` adds what explains them (the document's TTFB, the LCP element and its breakdown, INP, layout shifts, render-blocking and slow requests, long animation frames, DOM size, images, third parties) with `findings` from the web.dev and Lighthouse thresholds. Chrome: from a trace, which `save_path` writes (`.json` or `.json.gz`, under the upload roots), with forced reflows and, on a reload, unused JS and CSS. Firefox: from the Web Performance APIs only; what it does not report is `null`, with notes ([details](docs/BEHAVIOUR.md#profile_page_performance)) |
| `audit_page` | ✓ | ✓ | `perf` group; accessibility, SEO and best-practices checks, run in the page by the same script on both browsers (images without alt, fields, buttons and links without a name, heading order, duplicate ids, text contrast under WCAG AA, title, meta description, viewport, canonical, doctype, HTTPS, mixed content, console errors…); each failing check lists its first 10 elements with a snapshot ref, a selector and a detail, then the ids that passed or did not apply; `categories` narrows it. The checks are the server's own (see the [scope](#scope-of-the-convenience-features)). Not checked: text over an image, a video, a canvas, a background image or a gradient, iframes, closed shadow roots, response headers ([details](docs/BEHAVIOUR.md#audit_page)) |
| `lighthouse_report` | ✓ | partial | `perf` group; a cold load of `url` (default: the tab's page, loaded again) in Lighthouse's conditions (`device: "mobile"`, the default, or `"desktop"`), scored 0–100 for `performance`, `accessibility`, `seo` and `best_practices` (`categories` narrows them) with Lighthouse's formula over this server's own metrics and `audit_page` checks: an estimate of a Lighthouse report, not one; `metrics`, the `failed` checks with the points they cost, `insights` and notes; the tab's own emulation is put back afterwards. Chrome: about 5–15 s. Firefox: no throttling, touch or trace, so `performance` is `null`, with a note ([details](docs/BEHAVIOUR.md#lighthouse_report)) |
| `set_breakpoint` | ✓ | partial | `debug` group; by `url` and line (Chrome also by `script_id` or `script_hash`); `condition` pauses only when the expression is truthy; `log` makes a logpoint, which writes its value to the console and never pauses; a `url` without a scheme (`app.js`) names the loaded script whose URL ends with it (several: refused, naming them). Firefox: by URL only, and it also binds in the tab's workers and pauses them; Chrome pauses no worker ([details](docs/BEHAVIOUR.md#set_breakpoint)) |
| `remove_breakpoint` | ✓ | ✓ | `debug` group |
| `resume` | ✓ | ✓ | always listed (a page can pause itself); on a page that is not paused: `The debugger was not paused: nothing to resume.` with `{paused: false}` |
| `step_over` | ✓ | ✓ | `debug` group |
| `step_into` | ✓ | ✓ | `debug` group; enters the call on the paused line (Chrome `Debugger.stepInto`, Firefox `resumeLimit: step`) |
| `step_out` | ✓ | ✓ | `debug` group; runs to the caller (Chrome `Debugger.stepOut`, Firefox `resumeLimit: finish`); `paused: false` when no caller stops, and then the page runs with nothing armed: the next script does not pause (measured on both browsers with `step_out` from a function a timer called, and `step_over` and `step_into` past its end, each also with another breakpoint set) |
| `call_stack` | ✓ | ✓ | `debug` group; the paused stack, innermost first (at most 50 frames): `index`, `function_name`, `url`, 0-based `line_number` and `column_number`, `reason` (`breakpoint`, `step`, `exception`...) and the `exception` thrown; Chrome also lists each paused frame's `scopes` (`index`, `type`: `local`, `closure`, `block`, `script`, `global`...; `name`) and `async_callers` (`setTimeout`, promises; recorded only while the tab is debugged); Firefox gives no scopes and no async callers |
| `pause_on_exceptions` | ✓ | partial | `debug` group; `state`: `none`, `uncaught` or `all`, per tab. Chrome's `uncaught` also pauses on an unhandled promise rejection; Firefox pauses only where a value is thrown, not on a promise rejected without a throw, and its reply says so ([details](docs/BEHAVIOUR.md#pause_on_exceptions)) |
| `evaluate_on_call_frame` | ✓ | ✓ | `debug` group; a value is returned as `evaluate_js` returns one (an object's JSON form, or its description), but a promise, which is not awaited; `frame_index` (from `call_stack`) evaluates in a caller's frame; past the stack it fails naming its size; on Chrome 156 or later `scope` evaluates in an enclosing scope of the frame (as `call_stack` numbers them) to read a variable an inner one hides, and past the chain it fails naming its scopes (an older Chrome, or one whose version could not be read, refuses it); Firefox refuses `scope` (its debugger evaluates in the innermost scope only) |
| `search_scripts` | ✓ | ✓ | `debug` group; searches the tab's scripts (inline scripts and modules included, frames of another origin too; Firefox: its workers' scripts too) and answers each match with its script's `url` (`null` when it has none, cut past 2 000 characters) and 100 characters on each side, at most 50 shared among the scripts, or one each when more scripts than that have one (a note says when more were left out); the server's own evaluations are left out; an inline script the debugger no longer holds is found in the page, with `scriptId: null` and a note to reload before setting a breakpoint in it ([details](docs/BEHAVIOUR.md#search_scripts)) |
| `pause_on_load` | ✓ | ✗ | `debug` group; TODO on Firefox, see [Limitations and TODO](#limitations-and-todo) |
| `enable_proxy_auth` | ✓ | partial | needs `--proxy-server`; a request the proxy rejects twice is cancelled; enabled again without `tab_id` once another tab is active, it moves to that tab and stops pausing the first one's requests; on Chrome an isolated tab needs a call with its own `tab_id`; untested on Firefox against a real proxy |
| `send_cdp_command` | ✓ | ✗ | `raw` group; raw Chrome DevTools Protocol; `params` is the JSON object's text (the object itself is taken too, as clients that do not check the schema send it); refuses `Network`/`Page`/`Runtime`/`Log`/`Debugger.disable` and `Browser.close`; `Fetch.enable` comes with a note |
| `send_bidi_command` | ✗ | ✓ | `raw` group; raw WebDriver BiDi; `params` as for `send_cdp_command`; refuses `session.new`, `session.end`, `browser.close` |
| `send_rdp_request` | ✗ | ✓ | `raw` group; raw Firefox RDP request to an actor (`thread`, `console`, `root` shortcuts); `params` as for `send_cdp_command`; the event packets that actor sends afterwards go to `get_custom_events` (at most 16 actors watched) |
| `webmcp_list_tools` | ✓ | ✗ | needs `--enable-webmcp`; WebMCP is a Chrome testing feature; every annotation Chrome reports is listed (`readOnly`, `consequential`, `untrustedContent`, `debugging`, `autosubmit`, newer ones as they are); compact JSON `{frameId, tools}` (`frameId` once when the tools share it), without empty `required` or false annotations |
| `webmcp_invoke_tool` | ✓ | ✗ | needs `--enable-webmcp`; `frameId` optional when one frame registers the tool; `input` optional (default `{}`), the JSON object's text or the object itself; waits `timeout_ms` (default 10 000, at most 60 000) for the answer, or until a dialog or a debugger pause blocks the page, then says how to poll or cancel it; invokes nothing on a page that is paused; a tool answering in MCP shape (`{content, isError}`) gives its own text and image blocks, and its `isError` makes the reply an error; other output comes as JSON; the output of an `untrustedContent` tool comes with a note to treat it as data |
| `webmcp_get_invocation` | ✓ | ✗ | needs `--enable-webmcp`; a pending invocation whose page navigated away carries a `note` |
| `webmcp_list_invocations` | ✓ | ✗ | needs `--enable-webmcp`; `status` in any case |
| `webmcp_cancel_invocation` | ✓ | ✗ | needs `--enable-webmcp`; cancels a pending invocation (`WebMCP.cancelInvocation`); one Chrome no longer knows (its page is gone) is marked `Canceled` |

After `click_element`, `hover`, `drag`, `fill_input`, `fill_form` and
`press_key` the server watches the page before answering: until its DOM
stays unchanged for 50 ms and the requests the action started have ended,
for at most 1 s. That second bounds the watch, not the call: reaching the
element, typing and what the browser needs to deliver the input take their
own time. The reply then says how the page reacted (`The page reacted (the
DOM changed, 1 request(s)) and settled after 134 ms.`, or that it was still
changing), and notes what happened meanwhile: a tab the action opened or
that closed, a file it downloaded, a file chooser, a URL changed without a
load, a dialog or a debugger pause, the uncaught errors the page raised.
These notes say what happened while the action ran, not that the action
caused it. Use `wait_for` for anything slower (a timer, a long request).
These actions share the instance's mouse and keyboard: sent at once, they
run one after another, in the order they came
([details](docs/BEHAVIOUR.md#input-actions)).

The JavaScript debugger tools on Firefox need its debugger (RDP) port: on by
default for a launched Firefox, `--firefox-rdp-port` for an attached one. The
same port gives Firefox's WebSocket frames and the console messages BiDi does
not report (script errors with their file and line, cookie and security
warnings, CSS warnings, platform messages), in the same shapes as Chrome,
and takes three options of `emulate`.
Each tab's debugger watches them: the session's first tabs are attached when
the session starts and `open_tab` attaches its tab before loading the URL; a
tab the page opened is attached by the first `get_console_logs` or
`get_network_logs` on it. Firefox itself says which RDP tab shows a BiDi
tab (its Remote Agent maps the BiDi context to the tab's `browserId`), so
tabs on the same URL, several windows and error pages are told apart, and a
tab is never activated or brought to the front to attach it. Frames are
captured from the moment a tab is attached.

## 📦 Installation

Every method installs the **same pre-compiled binaries** published on each
[GitHub Release](https://github.com/raultov/browser-control-mcp/releases); a Rust toolchain is only needed for the Cargo and
source routes. The npm package is a small wrapper whose `postinstall` fetches
the pre-compiled binary for your platform from GitHub Releases: no compiling,
no Rust toolchain. Install Chrome and/or Firefox yourself: the server launches
them, it does not ship them (except the Docker image).

> ⚠️ **Always use the scoped npm name `@raultov/browser-control-mcp`.** The
> unscoped `browser-control-mcp` on npm is a different, unrelated project.

Prefer zero effort? The one-prompt route below lets your AI agent do all of
it. Otherwise, methods are grouped by platform and ordered by popularity.

### 🤖 One-Prompt Install (any platform)

Paste this prompt into any AI coding agent's chat (Claude Code, opencode,
Cursor, Codex CLI, Copilot, ...) and let it install the server and register
it with every MCP-capable client it detects on your machine:

```text
Install and set up the browser-control-mcp MCP server on this machine. Do not launch Chrome or Firefox yourself: the server launches and manages them.

1. Install the server binary with the first method that works on this OS:
   - Homebrew available (macOS/Linux): brew install raultov/tap/browser-control-mcp
   - Node.js >= 14 available (any OS): npm install -g @raultov/browser-control-mcp
   - macOS/Linux fallback: curl --proto '=https' --tlsv1.2 -LsSf https://github.com/raultov/browser-control-mcp/releases/latest/download/browser-control-mcp-installer.sh | sh
   - Windows fallback: download and run the .msi from https://github.com/raultov/browser-control-mcp/releases/latest
   Verify with: browser-control-mcp --version (add the install dir to PATH if it is not found).

2. Register the MCP server with every AI client you detect on this machine:
   - Claude Code: claude mcp add --scope user browser-control-mcp browser-control-mcp
   - opencode: merge into ~/.config/opencode/opencode.json —
     "mcp": { "browser-control-mcp": { "type": "local", "command": ["browser-control-mcp"] } }
   - Codex CLI: append to ~/.codex/config.toml —
     [mcp_servers.browser-control-mcp]
     command = "browser-control-mcp"
   - Any other MCP-capable client (Cursor, Windsurf, VS Code, ...): add it with its own MCP settings, command "browser-control-mcp" with no arguments.

3. Report what you installed and which clients you configured, and remind me to restart each client so the MCP server loads. Do not enable --user-profile or --allow-cookie-import unless I ask for them.
```

### macOS

**1. Homebrew**, the natural option on macOS:
```bash
brew install raultov/tap/browser-control-mcp
```
The formula fetches the pre-compiled binary (Apple Silicon and Intel) from
GitHub Releases, and `brew upgrade` keeps you current.

**2. npm / npx**, the MCP-client convention (requires Node.js >= 14):
```bash
npm install -g @raultov/browser-control-mcp   # installs the `browser-control-mcp` command
npx -y @raultov/browser-control-mcp           # ...or just run it once, nothing to install
```

**3. Shell installer**, a one-liner that installs to `~/.cargo/bin`:
```bash
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/raultov/browser-control-mcp/releases/latest/download/browser-control-mcp-installer.sh | sh
```

**4. Cargo**, if you already have Rust:
```bash
cargo install browser-control-mcp    # compiles from crates.io
cargo binstall browser-control-mcp    # with cargo-binstall: fetches the pre-compiled binary, no compile
```

**5. Manual download**: the `aarch64-apple-darwin` or `x86_64-apple-darwin`
`.tar.xz` archive from the [Releases](https://github.com/raultov/browser-control-mcp/releases) page.

### Linux

**1. npm / npx** (requires Node.js >= 14):
```bash
npm install -g @raultov/browser-control-mcp   # installs the `browser-control-mcp` command
npx -y @raultov/browser-control-mcp           # ...or just run it once, nothing to install
```

**2. Shell installer**, a one-liner that installs to `~/.cargo/bin`:
```bash
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/raultov/browser-control-mcp/releases/latest/download/browser-control-mcp-installer.sh | sh
```
The Linux binaries, however they are installed, require glibc >= 2.35 (Ubuntu
22.04+, Debian 12+, Fedora 36+) and OpenSSL 3 (`libssl.so.3`). Most systems have
it; a minimal one may not, as the `debian:12` container: `apt install libssl3`.

**3. Homebrew (Linuxbrew)**, if you already use
[Homebrew on Linux](https://docs.brew.sh/Homebrew-on-Linux):
```bash
brew install raultov/tap/browser-control-mcp
```

**4. Cargo**, if you already have Rust:
```bash
cargo install browser-control-mcp    # compiles from crates.io
cargo binstall browser-control-mcp    # with cargo-binstall: fetches the pre-compiled binary, no compile
```
Compiling needs `pkg-config` and OpenSSL's headers: `apt install pkg-config libssl-dev`
on Debian and Ubuntu.

**5. Manual download**: the `x86_64-unknown-linux-gnu` or
`aarch64-unknown-linux-gnu` `.tar.xz` archive from the [Releases](https://github.com/raultov/browser-control-mcp/releases) page.

### Windows

**1. npm / npx** (requires Node.js >= 14):
```powershell
npm install -g @raultov/browser-control-mcp   # installs the `browser-control-mcp` command
npx -y @raultov/browser-control-mcp           # ...or just run it once, nothing to install
```

**2. MSI installer**, the native Windows experience: download
`browser-control-mcp-x86_64-pc-windows-msvc.msi` from the [Releases](https://github.com/raultov/browser-control-mcp/releases)
page and double-click it.

**3. PowerShell installer**, a one-liner:
```powershell
powershell -ExecutionPolicy Bypass -c "irm https://github.com/raultov/browser-control-mcp/releases/latest/download/browser-control-mcp-installer.ps1 | iex"
```

**4. Cargo**, if you already have Rust:
```powershell
cargo install browser-control-mcp    # compiles from crates.io
cargo binstall browser-control-mcp    # with cargo-binstall: fetches the pre-compiled binary, no compile
```

**5. Manual download**: the `x86_64-pc-windows-msvc` `.zip` archive from the
[Releases](https://github.com/raultov/browser-control-mcp/releases) page.

### Docker (amd64)

```bash
docker build -t browser-control-mcp .
docker run -i --rm browser-control-mcp --headless   # Chrome and Firefox inside
```

### From source

```bash
git clone https://github.com/raultov/browser-control-mcp && cd browser-control-mcp
make install   # release build copied to ~/.cargo/bin (or cargo install --path . --locked)
```

### Browser discovery

`CHROME_PATH`, then `google-chrome`, `chromium` and the usual install paths;
`--firefox-path`, then `FIREFOX_PATH`, then `firefox` and the usual install
paths.

`CHROME_PATH` may also name another Chromium-based browser, for a machine
without Chrome (checked with Brave; Edge, Vivaldi and others are untested).
It goes in the server's environment, which the MCP client sets:

```json
{
  "mcpServers": {
    "browser-control-mcp": {
      "command": "browser-control-mcp",
      "env": { "CHROME_PATH": "/usr/bin/brave-browser" }
    }
  }
}
```

When no Chrome is found, the error says that `CHROME_PATH` may name
another Chromium-based browser, and names a Firefox it found.

## MCP client configuration

Universal JSON:

```json
{
  "mcpServers": {
    "browser-control-mcp": { "command": "browser-control-mcp", "args": [] },
    "browser-control-firefox": {
      "command": "browser-control-mcp",
      "args": ["--browser", "firefox"]
    },
    "browser-control-docker": {
      "command": "docker",
      "args": ["run", "-i", "--rm", "browser-control-mcp", "--headless"]
    }
  }
}
```

Claude Code:

```bash
claude mcp add browser-control-mcp browser-control-mcp
claude mcp add browser-control-firefox -- browser-control-mcp --browser firefox
claude mcp add browser-control-mcp -- npx -y @raultov/browser-control-mcp
```

To debug JavaScript, add `--tool-groups debug` (see [Tool groups](#tool-groups)):
`claude mcp add browser-control-mcp -- browser-control-mcp --tool-groups debug`.

## Usage concepts

- **Instances.** A `default` instance always exists and uses the `--browser`
  flag. `open_instance` with a `label` starts another one (its id is the
  label), with `browser` to pick Chrome or Firefox. Browsers are launched
  lazily, on the first tool that needs them, with an ephemeral profile.
- **Attaching a Playwright script.** `open_instance` and `list_instances`
  report a Chrome instance's debugging `port`. Playwright can attach to that
  same Chrome for repeated or parallel checks in a single script while the
  server keeps using its own tabs:

  ```js
  // check.mjs, run with: node check.mjs <port>
  import { chromium } from 'playwright';
  const browser = await chromium.connectOverCDP(`http://127.0.0.1:${process.argv[2]}`, {
    noDefaults: true, // leave the server's tabs as they are (Playwright 1.60 or later)
  });
  const context = await browser.newContext(); // its own cookies and storage
  const page = await context.newPage();
  await page.goto('https://example.com');
  console.log(await page.title());
  await context.close();
  await browser.close(); // only disconnects: the instance keeps running
  ```

  While its pages are open, `list_tabs` lists them too (`isolated: true`);
  the active tab stays the same. Limits:
  - **Chrome only.** `connectOverCDP` does not attach to Firefox.
  - **Server protections do not apply to the script.** It talks to Chrome
    directly, so `--local` does not limit where it goes and `--secrets`
    masks nothing it prints.
  - **Playwright reaches the server's tabs too.** While it is connected it
    dismisses the dialogs they open. Without `noDefaults` it also undoes
    colours and motion set with `emulate`, and changes where their downloads
    go ([details](docs/BEHAVIOUR.md#open_instance)).
  - **Close what the script opens** (its context and connection), and leave
    browser-control's own tabs alone.
- **Tabs.** `open_tab`, `list_tabs`, `switch_tab`, `close_tab`. Every tool
  takes `instance_id` and `tab_id`; without them it targets the default
  instance and its active tab. The active tab is the one the browser shows:
  `open_tab` makes its new tab active, `close_tab` brings the next one to
  the front, and when a tab closes, or an input action has a page open one
  or show another (a `target=_blank` link, a popup, a window it uses again
  or focuses), the active tab is brought back to the front. One a page shows
  at another time (from `evaluate_js`, a timer, or once a dialog is closed)
  stays there until `switch_tab`. Once the last tab is closed, a tool says
  to open one, and `open_tab` does. On Chrome a tab whose page crashed is
  refused at once, naming `reload`. Background tabs are hidden to their pages (no
  `requestAnimationFrame`, throttled timers). An input action with the
  `tab_id` of a tab in the background acts there and leaves it in the
  background ([details](docs/BEHAVIOUR.md#tabs-in-the-background)). An
  argument a tool does not have fails the call before anything runs (a
  `tabId` typo answers "did you mean `tab_id`?"), so a typo does not fall
  back to the active tab.
- **Same replies on both browsers.** `navigate` and `reload` answer once the
  page fired `load` (at most 30 s, else with a note): a first line
  (`Navigated to <final URL>.` / `Page reloaded.`), then
  `{"url": "<final URL, after redirects>", "tab_id": "tab-N", "browser": {...}}`,
  where `browser` holds the protocol's ids (CDP `frameId`/`loaderId`, BiDi
  `navigation`), plus `"status"`, the document's HTTP status, for http(s)
  pages (an error status, 400 and up, also adds a note; an error page with
  an empty body is reported the same way on both browsers). A URL the
  browser downloads fails with `Navigation failed: the URL is a
  download...`; the file is still saved (see `list_downloads`). `open_tab` answers `{tab_id, target_id, url, label}` with the
  final URL, and the same `notes`. A network error (unknown host, refused connection...) fails with
  `Navigation failed: <browser's code> (<url>)`, e.g.
  `net::ERR_NAME_NOT_RESOLVED` on Chrome and `NS_ERROR_UNKNOWN_HOST` on
  Firefox; from `open_tab` the error names the tab, which stays open.
  `evaluate_js` answers `{"value", "type", "subtype"?, "description"?}`:
  `type` is JavaScript's `typeof`, `subtype` refines objects (`array`,
  `null`, `node`, `date`, `map`...), `value` is the JSON form and is `null`
  when there is none (functions, DOM nodes and lists of them, symbols,
  `NaN`, bigints, regular expressions...), `description` then says what it
  was (a function by its source). An object or array's
  `value` is what `JSON.stringify` gives, on both browsers (`toJSON` counts:
  a `URL` is its `href`, a `Date` its ISO string; a `Proxy` has its
  target's form; nested functions drop out), and an object that is
  not a plain one has its class in `description` (`navigator`:
  `{"value": {}, "description": "Navigator"}`). A Map, a Set, a typed
  array and an Error have no JSON form either (theirs is `{}` whatever
  they hold): they are described (`"description": "Map(2)"`), and the
  agent's code returns their contents (`[...map]`, `e.message`).
  A thrown exception or a
  rejected promise fails the call with what was thrown, as the browser
  words it, e.g. `ReferenceError: x is not defined`: the code is the
  agent's, and so are its errors (see
  [Scope](#scope-of-the-convenience-features)).
  A `value` over 100 000 characters is not returned whole: a string keeps
  its first 100 000, an object or array is measured in the page and only
  described; the reply then carries `"truncated": true`.
- **Acting on elements.** `snapshot` outlines the page, one line per
  element with a role, e.g. `textbox "Username" [ref=e3]`,
  `button "Sign in" [ref=e7]`, `iframe [ref=e9]` with the frame's elements
  under it; `find_in_snapshot` returns only the lines that match, under
  their ancestors. The `selector` of `click_element`, `fill_input`,
  `scroll` and `wait_for` takes such a ref, a CSS selector, or
  `host >>> inner` to reach into an open shadow root or a same-origin
  iframe (`#checkout >>> #card-number`, chainable). A selector the
  browser refuses that is Playwright's syntax (`:has-text()`, `text=`,
  `a >> b`) or an XPath (`//a`) fails with the browser's error, saying
  which it is and to give a ref or CSS instead (measured on both
  browsers). A frame of another
  origin (a payment form, an embedded editor) is read as well, through its
  own target on Chrome and its own browsing context on Firefox: its iframe
  line says `[frame=f2]` and its elements have refs such as `f2e5`, which
  every selector argument takes, as does `f2 >>> css`; the input tools then
  check and act in that frame (one call acts in one document: `fill_form`
  refuses fields of two frames of another origin, or of one and the page,
  and `drag` a `from` and a `to` in two documents, a same-origin iframe's
  reached with `>>>` too). An element keeps its ref
  in later snapshots while it is in the page; refs end when the page
  navigates (a stale ref fails saying so). A tab numbers refs across its
  pages (a frame of another origin, across its documents): the next
  page's refs continue after the last page's, so a ref of an earlier page
  is never found on a later one, however many other tabs opened and
  closed meanwhile. Roles and names are computed in
  the page, an approximation of the browser's accessibility tree that is
  the same on both browsers; password values never appear.
- **Per-tab state.** Console logs, network traffic, breakpoints and custom
  events are kept per tab, in bounded buffers: `get_console_logs`,
  `get_network_logs` and `get_custom_events` say how many older entries a
  full one left out. A tab's console buffer (1000 messages, the newest 500
  errors among them) is cleared when the tab moves to another site
  (registrable domain from the Public Suffix List: `www.knot.kz` and
  `docs.knot.kz` are one site, `a.github.io` and `b.github.io` two) and kept
  across reloads and same-page navigations. `get_console_logs` answers
  `{"messages": [...], "total", "truncated", "notes"?}`: at most `limit`
  (default 200) of the most recent matching messages, oldest first; `clear`
  removes only the returned ones; a note says when a site change cleared
  messages. `get_custom_events` answers
  `{"events", "total", "truncated", "notes"?}` the same way. On Chrome both
  log tools connect first, so on an attached browser the first call already
  sees the page's console messages (Chrome replays them; network requests
  sent before the connection are not captured, and the first
  `get_network_logs` reply of a tab whose web page loaded before it says so,
  whichever tool connected).
- **Firefox allows a single automation session.** Each Firefox instance holds
  one WebDriver BiDi session shared by its tabs; `close_instance`,
  `stop_browser` and every server shutdown path end it, so the next run can
  attach again.

### Idle timeout

MCP clients keep the server running for a whole session, often long after
the last browser task. With `--idle-timeout`, a browser the server launched
headless, on a fresh profile, is closed once no tool call came for that
long, and the next call that needs it launches a new one, as on first use.
The first call that reaches the instance (the one its `instance_id` names,
or the default instance) gets a second content block saying so, once; its
first block is the usual reply, or the usual error (an old tab id is
refused: tab ids are never reused).

- **What is lost** with the browser: its tabs and their ids, refs, console
  and network logs, mocks, emulation, breakpoints, the cookies of its
  profile and the downloads saved in it (those in `--downloads-dir` stay).
  A relaunched instance gets another port and profile directory;
  `list_instances` shows the current ones.
- **What counts as activity**: tool calls only. A call in flight, however
  long, keeps every browser; a call that comes while browsers are being
  closed waits until they are, then runs as a first call does. A browser
  with a download in progress is kept until the download ends. A paused
  debugger or an open dialog counts as idle.
- **Never closed**: a browser attached with `--port` (one already running
  there) or `--firefox-port`, a headed one (without `--headless`, or
  `open_instance` with `headless: false`), `--user-profile`, and an
  instance with imported cookies (`copy_cookies`), which a relaunch would
  not bring back. These keep their memory and CPU until `stop_browser`,
  `close_instance` or the end of the server. How much memory a closed
  browser frees was not measured.

## CLI flags

| Flag | Default | Chrome | Firefox |
| --- | --- | --- | --- |
| `--browser <chrome\|firefox>` | `chrome` | browser of the default instance | browser of the default instance |
| `--local` | off | navigation limited to local addresses | same |
| `--headless` | off | headless Chrome (also the default of `open_instance`'s `headless`) | headless Firefox (same) |
| `--window-size <W>x<H>` | `1920x1080` | window of launched Chrome (`--window-size`) | window of launched Firefox (`--width`/`--height`) |
| `--host <HOST>` | `127.0.0.1` | debugging host | debugging host |
| `--port <PORT>` | none (launch) | without it the default instance launches a Chrome of its own on a free port (`list_instances` shows it); with it, it attaches to the Chrome already running on that port, or launches one there, and fails when another program has it (a remote `--host`, or `--user-profile`, attach on 9222 when no port is given) | ignored (use `--firefox-port`) |
| `--max-instances <N>` | `8` | instance cap, the default instance included (its slot is held before its first use) | shared with Chrome |
| `--idle-timeout <MINUTES>` | `0` (never) | closes the browsers the server launched headless, on a fresh profile, once no tool call came for that long: minutes (`30`), or `90s`, `30m`, `2h`, at most 30 days (see [Idle timeout](#idle-timeout)) | same |
| `--enable-automation` | off | shows the automation infobar | ignored; `list_instances` shows a warning |
| `--user-profile` | off | your default profile (no `--user-data-dir`) | only with `--firefox-port` (attach to your running Firefox) |
| `--allow-cookie-import` | off | exposes `copy_cookies` | capability error |
| `--secrets <FILE>` | none | dotenv file (`NAME=value`, at least 4 characters per value) whose values every tool result and error shows as `<secret:NAME>`; `fill_input` and `fill_form` type the value of a `<secret:NAME>`. Whole values only (see [Scope of the convenience features](#scope-of-the-convenience-features) and [Security notes](#security-notes)) | same |
| `--tool-groups <GROUPS>` | none | lists the opt-in tool groups, comma separated: `debug`, `storage`, `files`, `raw`, `perf`, `emulation`, `network` or `all` (see [Tool groups](#tool-groups)) | same |
| `--upload-root <DIR>` | working + temp dir | directory `upload_file` and the `body_file` of `mock_route` may read files from and `save_pdf` may write PDFs to (repeatable; replaces the defaults) | same |
| `--downloads-dir <DIR>` | inside the instance's profile | each instance saves downloads in a folder of `<DIR>` named after its id (see [Security notes](#security-notes); kept after the instance closes); without it, in a `downloads` folder of the instance's temporary profile (deleted with it), or a new folder in the system temp directory for an attached browser or `--user-profile` | same; snap Firefox can only write to non-hidden folders of `$HOME` (not `~/.local/...`): it cancels the download otherwise |
| `--enable-webmcp` | off | WebMCP switches and `webmcp_*` tools | capability error |
| `--proxy-server <URL>` | none | proxy for every instance (`host:port` alone means `http://host:port`; a value that is not a proxy URL stops the server at start-up); exposes `enable_proxy_auth` | `http://` and `socks5://` proxies |
| `--proxy-username <USER>` | none | answers proxy (407) challenges | same (untested) |
| `--proxy-password <PASS>` | none | never logged | same |
| `--firefox-path <PATH>` | discovered | — | Firefox binary to launch |
| `--firefox-port <PORT>` | none (launch) | — | attach to a running Firefox's BiDi port |
| `--firefox-rdp-port <PORT>` | none | — | debugger port of the attached Firefox (needs `--firefox-port`) |
| `--no-firefox-debugger` | off | — | launch Firefox without its debugger port (no debugger tools) |

Credentials written in a proxy URL (`http://user:pass@host:port`) never reach
the browser's command line; `enable_proxy_auth` uses those of `--proxy-server`
when neither its arguments nor `--proxy-username`/`--proxy-password` give
them.

`--proxy` and `--webmcp` are aliases. To attach to your own Chrome, start it
with `--remote-debugging-port <port>` and pass `--port <port>`. To attach to
your own Firefox, start it
with `--remote-debugging-port <port>` (and `--start-debugger-server ws:<rdp>`
plus `devtools.debugger.remote-enabled` and `devtools.chrome.enabled` for the
debugger), then pass `--browser firefox --firefox-port <port>
--firefox-rdp-port <rdp>`.

## Architecture

```
 MCP client (agent)
     │  JSON-RPC over stdio (tools/list, tools/call)
     ▼
 browser-control-mcp ── tool table: flag gate → capability check → per-browser handler
     │                                   │
     │ Chrome instance                   │ Firefox instance
     ▼                                   ▼
 cdp-browser-lite / cdp-lite         bidi-browser-lite / bidi-lite
 (launch, ports, profiles,           (launch, prefs, one BiDi session,
  CDP over WebSocket)                 RDP client for the debugger)
     │  CDP commands/events              │  BiDi commands/events   │  RDP packets
     ▼                                   ▼                         ▼
   Chrome                              Firefox ◄───────────────────┘
```

A tool call resolves the instance (`instance_id`, default `default`) and the
tab (`tab_id`, default active), checks the instance can serve it, then runs
the implementation for that instance's browser. Events are pumped into
per-tab state: on Chrome, one listener per CDP domain and tab; on Firefox,
one subscription per session, routed by browsing context id.

On Chrome every tab shares one browser-level connection, whose events every
listener reads. Mocked routes and proxy authentication pause requests
(`Fetch`) in sessions of their own over a second browser connection, opened
on first use, so a burst of paused requests is not read behind every other
event of the browser: 30 000 requests at once to a route all settle. In a
headless Chrome the server launched, every request goes through a third
one, which closes the logins nobody would see. A Chrome the server attaches
to (`--port`) sees that second DevTools client.
Firefox allows one BiDi session, which its routes share with everything
else.

## Debugging JavaScript

The debugger tools are listed with `--tool-groups debug` (or `all`): add it
to the server's arguments in the MCP client configuration (`resume` is
always listed, so a page that paused itself can go on). Chrome and
Firefox take the same calls:

1. `navigate` to the page (or `open_tab`).
2. `search_scripts` with a needle to find the script's `url` and
   `lineNumber`.
3. `set_breakpoint` with that `url` and `line_number` (0-based). On Chrome a
   script without a URL, such as one an `eval` runs, has `url: null`: give
   its `scriptId` as `script_id`.
4. Trigger the code (`click_element`, `evaluate_js` with a `setTimeout`, a
   reload...). The page pauses. A `click_element` whose handler hits the
   breakpoint answers at once, as a success: the click happened, and the
   reply adds `The page paused in the debugger at <url> line N, column M
   (0-based)` (the URL when the browser gives it) and
   `{"paused": true, "location": ...}`. Any other call the pause leaves
   unfinished (`evaluate_js`, `fill_input`, `navigate`...) fails at once
   with that location.
5. `call_stack` lists the paused frames and why the page paused;
   `evaluate_on_call_frame` reads locals of the paused frame (or of a
   caller, with `frame_index`); `step_over` moves one statement,
   `step_into` enters a call, `step_out` returns to the caller; `resume`
   continues. While paused, the input tools
   (`click_element`, `hover`, `drag`, `fill_input`, `fill_form`, `press_key`) fail
   at once naming the pause and do nothing: a paused page gets no input.
   `evaluate_js` still answers
   while paused, in the page's global scope. A promise it returns cannot
   always settle meanwhile: Chrome reads a settled one and fails at once on
   a pending one; Firefox waits for it, as it settles some there (a `fetch`,
   not a timer). Code with
   a top-level `await` is the same: on Chrome it runs up to its first
   `await` and fails saying so, and the rest of it runs after `resume`.
6. `remove_breakpoint` with the id `set_breakpoint` returned.

Both browsers answer the same replies, with 0-based lines everywhere:

| Tool | Reply |
| --- | --- |
| `set_breakpoint` | `{"breakpoint_id": "bp-N", "url", "line_number", "column_number", "resolved", "condition"?, "log"?}`: where the browser bound it; `resolved` is false until a script with that URL loads, and the first line then says it is not bound yet |
| `remove_breakpoint` | `{"removed": "bp-N"}`; an unknown id fails listing the tab's ids |
| `step_over`, `step_into`, `step_out`, `resume` | `{"paused", "location": {"url", "script_id"?, "line_number", "column_number"} \| null}`: where the thread stopped next, or where another one of the tab is paused (`script_id` on Chrome, for `set_breakpoint`) (`step_over` waits up to 2 s; `resume` reports a pause only if one follows within 250 ms) |
| `evaluate_on_call_frame` | the `evaluate_js` shape; an exception fails with `Evaluation threw: <what was thrown>` |
| `call_stack` | `{"reason", "exception"?, "frames": [{"index", "function_name", "url", "line_number", "column_number", "scopes"?}], "async_callers"?}` |
| `pause_on_exceptions` | `{"pause_on_exceptions": "none" \| "uncaught" \| "all"}` |

Breakpoint ids are per tab and MCP-level (`bp-1`, `bp-2`...), like tab ids.

While a tab has no breakpoint, does not pause on exceptions (and, on
Chrome, has no pending `pause_on_load`), the page's own `debugger;`
statements do not pause it: the debugger is always attached, and
anti-debugging pages loop on `debugger;` to freeze every tool. The first
breakpoint, or `pause_on_exceptions`, turns them back on.

Chrome also offers `pause_on_load`: it reloads the tab and answers once the
page paused before any of its scripts runs, at a `debugger;` statement it
injects (`browser-control-mcp://pause_on_load`, reason `pause_on_load` in
`call_stack`), so breakpoints can be set in the page's scripts before they
run; `resume` continues the load. Firefox notes: breakpoints by URL only; without `column_number` the
breakpoint binds to the first breakable column of the line, in whichever of
the page's scripts with that URL has one (inline `<script>` blocks share the
page's URL), and needs the script loaded; before that it needs `column_number`,
and pauses only if that exact column is a breakable one; the debugger needs
the RDP port.

## Migration from chrome-debug-mcp

| chrome-debug-mcp 1.5.6 | browser-control-mcp |
| --- | --- |
| binary / crate `chrome-debug-mcp` | `browser-control-mcp` |
| npm `@raultov/chrome-debug-mcp` | `@raultov/browser-control-mcp` |
| tool `restart_chrome` | `restart_browser` |
| tool `stop_chrome` | `stop_browser` |
| replies printed as Rust `Debug` (`WsResponse { .. }`) | prefix + pretty JSON of the reply |
| `get_network_logs` returned credential headers | `<redacted>` unless `include_sensitive_headers: true` |
| `enable_proxy_auth` answered every auth challenge | answers proxy (407) challenges only |

All command-line flags are kept; `--browser`, `--firefox-path`,
`--firefox-port`, `--firefox-rdp-port` and `--no-firefox-debugger` are new.
In client configurations replace the command `chrome-debug-mcp` with
`browser-control-mcp` (or the npm package name). The old tool names answer an
error that names the new ones.

### Migration from 0.1.x to 0.2.0

0.2.0 makes the replies the same on Chrome and Firefox; these changes are
incompatible:

| Tool | 0.1.x | 0.2.0 |
| --- | --- | --- |
| `navigate`, `reload` | Chrome: raw `Page.navigate` reply (`frameId`, `loaderId`, `errorText`) without waiting, `{}` on reload; Firefox: `{navigation, url}` | `{url, tab_id, browser, status?, notes?}` after `load`; `url` is the final URL; protocol ids under `browser`; `status` is the document's HTTP status |
| `navigate`, `open_tab` to an unreachable host | Chrome: success (`errorText` inside, or a `chrome-error://` tab) | error `Navigation failed: <code> (<url>)`; `open_tab` names the tab, which stays open |
| `evaluate_js` | Chrome: `{"result": {type, value, ...}}`; Firefox: the bare value | `{value, type, subtype?, description?, truncated?}` |
| `set_breakpoint` | Chrome: CDP id (`1:3:0:http://…`) and `locations`; Firefox: `{breakpointId, url, lineNumber, columnNumber}` | `{breakpoint_id: "bp-N", url, line_number, column_number, resolved}` |
| `remove_breakpoint` | Chrome: CDP id, reply `{}` | `bp-N` id, reply `{removed}` |
| `step_over`, `resume` | Chrome: text only; Firefox `step_over`: `{paused, location: {line (1-based), column}}` | `{paused, location: {url, line_number, column_number} \| null}`, 0-based |
| `evaluate_on_call_frame` | Chrome: raw `RemoteObject` (exceptions as success); Firefox: bare value | the `evaluate_js` shape; exceptions are errors (`Evaluation threw: ...`) |
| `get_custom_events` | `Found N custom events. Captured events: [...]`, the oldest events | `{events, total, truncated}`, the newest `limit` events; `clear` removes the returned ones |
| `get_console_logs` | a JSON array; `clear` emptied the whole buffer | `{messages, total, truncated, notes?}`, at most `limit` (200) messages; `clear` removes the returned ones; the buffer is cleared on cross-site navigation |

## Scope of the convenience features

Some things this server does go beyond passing the agent's request to the
browser (see the [comparison](#comparison-with-playwright-mcp-chrome-devtools-mcp-and-selenium-mcp)).
Each is a convenience with a stated scope. Inside it, a failure is a bug;
outside it, it is not.

- **`evaluate_js` runs the agent's code, and its errors are the agent's.**
  A syntax error, a runtime error or a rejected promise in the code fails
  the call with what the browser reports, and that is all that is
  promised: the message's wording and the stack differ between browsers
  and between ways of running the code, and are not bugs; no line or
  column is added. The same holds for `evaluate_on_call_frame`. Top-level `await`
  works for code of up to 64 KB that parses as JavaScript: it runs inside
  an async function, as does code with a top-level `return`, `let`,
  `const` or `class` (so its `var` and function declarations are not
  globals), and the last expression statement's value is returned. Longer
  code, and code the parser refuses, runs once as written; nothing is
  retried on what an error says. Code may open with a hashbang line
  (`#!...`), as a script may. On Firefox the code runs behind a check that
  the tab still shows the document it was sent to (Firefox retries a
  command a navigation interrupted, in the next document): for that the
  first call in a document gives `document` a property that is not
  enumerable, `browser-control-mcp document`.
- **`--secrets` masks whole values.** A value of 4 characters or more that
  appears whole in a tool's result or error, as written or under the
  encodings listed in the [security notes](#security-notes) (up to six
  layers), is shown as `<secret:NAME>`; masking a reply of 100 000
  characters adds under 3 seconds. Not masked: a part of a value (a
  result cut by a size limit, the window `inspect_dom` was asked for,
  `slice()`, a value split across elements, requests or replies); a value
  transformed any other way (base64, hex, reversed, another case, hashed,
  an encoding not listed, more than six layers); what is not text
  (screenshots, PDFs, videos, saved files). It keeps known values from
  reaching the agent by accident; it is not a security boundary.
- **Header redaction in `get_network_logs` goes by name.** A header's value
  is shown only when its exact name is on the allowlist; every other
  value is replaced unless `include_sensitive_headers: true`. A harmless
  header that is not on the list is hidden too. What the value of a listed
  header holds (a token a server puts in a `Location` URL) is not looked
  at: URLs and response bodies are returned as they are, and `--secrets`
  masks a known value in them.
- **WebSocket frames and closes in `get_network_logs`.** For a socket of a
  tab the server already watches (its document, its frames, its dedicated
  workers): its frames, and one `closed` or `failed` line once it ends. On
  Firefox, what happens in a tab the page opened (a popup) before the
  debugger is attached to it is not recorded (the first frames of a
  socket opened at once, a handshake refused at once): Firefox cannot
  pause a new tab. A socket still open by then is listed closed when it
  ends.
- **Mocked routes answer requests.** A route (`mock_route`) answers the
  requests its glob matches, before they reach the network; it does not
  change a response the server sent. Every request the browser holds for
  a route is answered: with the route's response, let through, or failed
  when the browser refuses the response or its `body_file` cannot be read
  (`list_routes` then shows why); removing a route lets through what it
  held.
  `get_network_logs` shows what the browser reported. Not promised: a
  request the page starts while a route is being added or removed may or
  may not be matched.
- **The outline approximates the accessibility tree.** `snapshot` and
  `find_in_snapshot` compute roles, names and states in the page, with the
  same script on both browsers: what an agent needs to find an element
  and act on it, not the browser's accessibility tree. It reads the
  rendered tree of the top document, its open shadow roots and its
  same-origin iframes (Chrome: closed shadow roots too; frames of another
  origin through their own targets). An element is `clickable` when the
  page shows it is (an `onclick` handler set as an attribute or a
  property, a `tabindex`, a pointer cursor): a listener added with
  `addEventListener` cannot be seen from the page, and such an element is
  a `text:` line, clicked by a CSS selector. Not promised: the role, the
  name or a state the browser's own accessibility tree would give where
  they differ.
- **`overridden` in `get_css_styles` is this server's reading.** The
  rules, their order and `computed` are the browser's. The mark is worked
  out here, among the declarations of one property in the rules that
  match the element: from `!important`, the origin, the layers, the order
  of the rules and the order in a rule. It is a hint of which declaration
  to look at, and `computed` is what applies. Not compared: a shorthand
  with its longhands (`margin` and `margin-top`: the reply says so when
  both are declared), a logical property with a physical one, the rules
  of the ancestors (not marked), and what a value does (`revert`,
  `revert-layer`, a `var()` that is not valid).
- **The page's tree is read as the page shows it, as far as the page's
  script can.** The tools that read it (`snapshot`, `find_in_snapshot`,
  `wait_for`, `inspect_dom`, selectors and refs, `get_css_styles`) reach
  the top document, its open shadow roots, slotted content and its
  same-origin iframes, nested ones included. A closed shadow root is read
  by the outline on Chrome only; a frame of another origin through its own
  target, where a tool says it does; `audit_page` does not audit the
  content of iframes.
- **`audit_page` and `lighthouse_report` are this server's own checks.**
  The checks are written here, run in the page, and take Lighthouse's
  ids, thresholds and scoring formula; they are not Lighthouse, and a
  score is an estimate of the one Lighthouse would give. A check reads
  what the page states (attributes, computed styles, what is painted
  under a text's middle), in the top document and its open shadow roots.
- **The console and network logs carry what the browser reports.** The
  server records what a browser reports of a watched target, each console
  message once and in order and each request with what was reported of
  it, and filters, folds, cuts and redacts it as the tools say. The
  content is the browser's: a message's text and wording, how a value in
  it is written (a number's notation, an object, an error, a stack), a
  request's headers, status and failure reason. Not promised: that it
  reads the same on both browsers or as in the browser's DevTools, nor
  that it is right or complete where the browser reports it wrong or
  incomplete. Such differences are the browsers' to fix, not this
  server's: the agents that read the logs read either form.
- **The console lists each message once, oldest first.** For a target the
  tab watches (its document, its frames, its dedicated workers and the
  workers they start, its service worker; Firefox: the service worker's
  console calls, not its uncaught errors): each console message
  and each uncaught error or unhandled rejection is listed once, in the
  order of the browser's own timestamps (two stamped alike: as they
  came), an uncaught error with the value that was thrown. A browser
  reports one message over several feeds (Chrome: a session per frame
  and worker, and the tab's own copy of a worker's messages; Firefox:
  WebDriver BiDi and its debugger port). The server lists the one of the
  target that logged it and merges the others by what the browser states
  of them (the worker a copy names, an exception without its value, the
  millisecond and first line Firefox stamps on both its copies, the
  worker and microsecond stamp of what Firefox sends again each time it
  announces a worker), never by a message's text alone. Made without
  arguments, `console.trace()`, `console.assert(false)`, `console.group()`
  and `console.groupCollapsed()` read `console.trace` and so on, and a
  console call that prints nothing (`console.log()`, `console.table()`) is
  no message and is not listed (Chrome reports none); `console.log('')` is
  listed with the empty text it logged. Not promised:
  - the same words on both browsers. Each words its own messages
    (`Uncaught str` and `uncaught exception: str`, a `TypeError`'s text,
    the names in a stack), and only Chrome gives an error's `cause`
    chain;
  - on Firefox, the format of a call as Firefox substitutes it before
    reporting it: `%o` and `%O` set the value apart with a space on each
    side (`obj  {a: 1}  end`), `%o` leaves a string unquoted, `%f` writes
    six decimals (`1.500000`), and a text read by `%d` or `%f` is `0` or
    `NaN` where Chrome reads the number it starts with;
  - the same level: it is each browser's name for the call (Chrome's
    `startgroup` is Firefox's `group`, and Chrome's `log` for
    `console.timeLog` Firefox's `timelog`);
  - a call a browser does not report: on Firefox, a page's
    `console.groupEnd()` and `console.clear()` (its workers' are listed);
    on Chrome, `console.countReset()`;
  - on Firefox, a message's final form while its second copy is on its
    way: for some milliseconds after an error it can read without
    `(in promise)`, with BiDi's stack and a whole-millisecond timestamp.
    BiDi stamps whole milliseconds, so of messages of one millisecond
    those only BiDi reports (console calls) are listed first;
  - on Chrome, the `throw null` of a worker that started workers, and
    an error a worker throws as it closes itself (`self.close()`: Chrome
    ends the worker's session without reporting the error there);
  - what is past a stated limit: 1000 messages per tab, 10 000
    characters per message, 50 watched frames and workers per tab on
    Chrome; what Firefox reports only through its debugger port, when
    that port is off (`--no-firefox-debugger`).

## Reporting issues

Please report problems in the
[issues](https://github.com/raultov/browser-control-mcp/issues), with the
version and a reproduction. To test the server and report what you find, the
[testing brief](docs/TESTER-BRIEF.md) says what is a bug and what is not, what
to check before filing, and the format of an issue. Severity:

- **High**: a security boundary fails (`--local`, the file path
  restrictions, the tool-group and cookie-import gates, a secret written to
  the logs), the server panics, exits or deadlocks, a tool does not answer
  within its documented timeout, or the server loses data it had recorded.
- **Medium**: in ordinary use (a tool's main purpose, with arguments an
  agent would send, on a normal page), a sentence of this README or of a
  tool's description is broken, or a tool reports something that did not
  happen. An opt-in tool group is ordinary use too.
- **Low**: anything else, including what needs a rare input value, a race,
  load (tens of concurrent requests), an input at a documented limit, or a
  secondary option on one browser.

The [behaviour notes](docs/BEHAVIOUR.md) describe what was observed, case
by case, on the browser versions they name. They are not this README: a
note that no longer holds is corrected there, and is a bug of the server
only when a sentence of this README or of a tool's description is broken
too.

A page request a tool leaves pending is a bug, but not a hang of the
server while every tool still answers: rate it by how often an agent meets
it. For the convenience features, what is outside their stated
[scope](#scope-of-the-convenience-features) is not a bug. For
`evaluate_js` and `evaluate_on_call_frame`, an error the agent's code
raises is the agent's: the call failing with it is the answer, whatever
the message says or where it places the error. For the console and
network logs, the content is the browser's: a message's text, a value's
notation or a header that differs between Chrome and Firefox, or from the
browser's DevTools, is not a bug of this server; a message or a request
the server lost, or a field it took from another one, is. For the console,
that leaves three things to report: a message listed twice, one listed
before an older one, and a message or uncaught error of a watched target
that is missing or has no text.

## Limitations and TODO

- **TODO** Default window size from the screen size: launched browsers use
  `--window-size` (default 1920x1080 on both); reading the screen size needs
  native APIs per OS, left out of the server.
- **TODO** `pause_on_load` on Firefox: neither a preload `debugger;`
  statement nor an RDP interrupt pauses a reloading page (spike verdict).
- **TODO** `rust-mcp-sdk` 2.0: the server stays on 1.1.0 (MCP protocol
  2025-11-25). 2.0 moves to the stateless MCP protocol (2026-07-28), which
  today's MCP clients probably do not speak yet; upgrade once the clients do.
- On Firefox, a reload with `disable_cache: true` bypasses the cache with
  `network.setCacheBehavior` (Firefox rejects `ignoreCache` on
  `browsingContext.reload`); a reload Firefox aborts with
  `NS_BINDING_ABORTED` is retried once after 50 ms.
- `get_performance_metrics` and `profile_page_performance` are partial on
  Firefox: it has no Performance or Tracing domain, so they read what the
  Web Performance APIs give and say what is missing (JS heap, layout and
  style counts, long tasks, total blocking time).
- `lighthouse_report` is partial on Firefox: it has no CPU or network
  throttling, touch emulation or trace there, so the load runs at full speed
  (or with the `network_throttling` `emulate` gave the tab), FCP and LCP
  come from the Web Performance APIs, TBT, CLS and Speed Index are `null`
  and performance has no score (the other three categories are scored). On
  both browsers it is Lighthouse-style, not Lighthouse: throttling is
  applied (Lighthouse simulates it by default), TBT runs to the end of the
  trace instead of Time to Interactive, and the other categories weigh the
  `audit_page` checks, fewer than Lighthouse's audits.
- Firefox WebSocket frames and page errors need the Firefox debugger port
  (WebDriver BiDi has no WebSocket frame events); binary frames are reported
  as Firefox gives them, not base64 as on Chrome.
- `webmcp_list_tools`, `webmcp_invoke_tool`, `webmcp_get_invocation`,
  `webmcp_list_invocations` and `webmcp_cancel_invocation` are Chrome only
  (a Chrome testing feature).
- `record_video` is Chrome only (156 or later): WebDriver BiDi has no video
  recording.
- `virtual_authenticator` is Chrome only: WebDriver BiDi has no virtual
  authenticators (Firefox has them in classic WebDriver only). It adds one
  CTAP2 authenticator per tab; U2F, changing its user verification once
  added and listing its credentials are not offered. `send_cdp_command`
  reaches the `WebAuthn` domain with its replies and events unfiltered.
- `send_cdp_command` is Chrome only; `send_bidi_command` and
  `send_rdp_request` are Firefox only.
- Cookie import (`--allow-cookie-import`) and launch presets (`features`) are
  Chrome only.
- Firefox breakpoints are set by URL only.
- `--local` checks the URLs the server navigates to and the known navigation
  methods of the raw tools. `navigate` (also `history` back or forward),
  `open_tab`, `reload`, `lighthouse_report` and `handle_dialog` accepting a
  `beforeunload` also check where the tab
  ended: on a network address that is not local (after a redirect, say)
  they fail naming its origin, and the tab goes back to `about:blank` (the
  error says if that failed), also when that page opened a dialog while
  loading or right after (the dialog is dismissed first) or paused in the
  debugger (the pause is resumed first; Chrome also ends the paused
  script). The browser follows a redirect before the server sees it, so
  that request was already sent.
  `lighthouse_report` without `url` refuses a current page that is not
  local before loading it.
  The page one of those calls loaded may go on to such an address after the
  reply (a script, a `<meta http-equiv="refresh">`). The next call on that
  tab, of a tool that takes a `tab_id`, sends the tab back to `about:blank`
  first and says so; if the page goes on while the call runs, the call fails
  and its answer is left out. `navigate`, `lighthouse_report` and `close_tab`
  just leave that page. Until that call the tab stays there, its page
  running, and `list_tabs` gives its URL.
  Not checked: where an input tool or `upload_file` leads the page (a link, a
  form), and what the page does from then until one of those calls loads
  another; the tabs a page opens; and, after the reply, a browser attached to
  with `--port` or `--firefox-port`. The raw tools and the
  `enable_proxy_auth` pre-warm page are checked before they start; where they
  end, and where the reloads of `profile_page_performance` and
  `pause_on_load` do, is checked as a page that goes on. The page's own
  requests (images, scripts, `fetch`) are not restricted, nor is the one for
  the page it goes on to.
- Firefox: after a lost connection a launched Firefox gets a new session on
  the next tool call; an attached Firefox keeps its orphan session, so
  restart that Firefox.
- An attached Firefox keeps its own preferences: it asks a person, in a window
  no tool can answer, before it sends a form of a local page to an `http` site,
  or one again at a `reload`. A launched one does not ask.
- Firefox debugger: tabs are mapped to the debugger through Firefox's Remote
  Agent (verified on Firefox 157 to 162); a Firefox without it answers the
  debugger tools with an error instead of guessing a tab.
- `get_network_logs` with `include_details: true` has no total size limit (each
  Firefox body is capped at 2 MB): use `url_filter` on busy pages.
- The Docker image is amd64 only.
- Frames of another origin: `evaluate_js` runs in the page only, and
  `capture_screenshot` cannot clip to an element inside such a frame (pass
  the iframe's ref instead); `snapshot` reads at most 20 of them, 5 deep;
  the coordinates in the replies of the input tools are the frame's. On
  Chrome, the console and network of at most 50 of them per tab are
  logged, and the debugger reaches their scripts (ids such as `2.17`:
  frame 2's script 17), as it does on Firefox; `pause_on_load` pauses the
  page only.

## Untested

- Proxy authentication on Firefox against a real proxy.
- macOS and Windows with real browsers (CI builds and unit-tests them; the
  E2E smoke ran on Linux only).
- Firefox ESR.
- The Docker image on arm64.
- The Windows clippy cross-check (`make clippy-windows`) on a machine with
  mingw.

## Security notes

- `--allow-cookie-import` copies your real Chrome cookies into an isolated
  profile; the agent must ask you before using `copy_cookies`.
- `cookies` and `web_storage` hide values (often session tokens) unless
  `show_values: true`; values never reach the logs.
- Downloads are written only to the instance's downloads directory (see
  `--downloads-dir`): a suggested name keeps only its file name, an
  instance's folder only lowercase letters, digits, `-`, `_` and `~` (any
  other byte of the label is written `~` and two hex digits, `a/b` as
  `a~2fb` and `A` as `~41`, and an empty label or a device name Windows
  reserves gets a trailing `~`, so two instances never share a folder),
  and an existing file is never replaced. `open_instance` refuses a label
  whose folder name would be longer than the 255 bytes file systems take
  (85 characters outside `a-z0-9-_`), and a downloads directory that
  cannot be created or written (a read-only folder) denies every download:
  the browser never saves to its own default folder instead, and the
  folder is left as it is.
- `upload_file` hands the page a file's contents: it only reads files under
  the upload roots (the server's working directory and the system temp
  directory, or the `--upload-root` directories), resolved so `..` and
  symlinks cannot leave them. The browser gets the resolved path, so a
  symlink repointed after the check cannot lead it out (the page sees the
  name of the file a symlink points to). Paths are never logged.
- The `body_file` of a `mock_route` hands a page a file's contents too. It
  is held to the same roots when the route is made and again at each
  request, and read from a handle on its root: a symlink repointed, or a
  directory swapped for one, cannot lead it out.
- `--secrets <file>` keeps known values (test passwords, API keys) out of
  what the agent reads: every tool result and error (text, embedded text,
  structured content) shows them as `<secret:NAME>`, as they are and
  under up to six layers, nested in any order, of JSON and JavaScript
  string escapes (`\"`, `\\`, `\/`, `\'`, `\n`, `\uXXXX` in lower- or
  uppercase and as surrogate pairs, `\u{...}`, `\xXX`: `JSON.stringify`,
  Python's `json.dumps`, PHP, Go, Gson), HTML character references
  (`&amp;`, `&lt;`, `&gt;`, `&quot;`, `&apos;`, `&nbsp;`, decimal and
  hexadecimal: an `inspect_dom`, an `innerHTML`, a server's escaper) and
  percent-encoding (a form with `+` for a space, `encodeURIComponent`,
  `encodeURI`, `escape()`, upper- or lowercase hex): the server decodes the
  reply layer by layer and replaces each value where it was written, also
  when the value shares an escape with the text around it (a trailing `\`
  before an attribute's closing quote) and when two secrets overlap. Only a
  **whole** value is masked: see
  [Scope of the convenience features](#scope-of-the-convenience-features)
  for what is not. And
  `fill_input` / `fill_form` type the value of a `<secret:NAME>` they are
  given, so the agent can log in without seeing the password. It is a
  convenience, not a security boundary: a part of a value (a result cut by
  a size limit, a window the caller chose, `slice()`), a value the page
  encodes otherwise (base64, a hash) or transforms (splits it, changes its
  case) is not masked, nor are images (screenshots, PDFs); and the server
  stops at
  start-up if the file has a malformed line, a value shorter than 4
  characters or a name defined twice (the error names the line, never a
  value). Values never reach the logs.
- `save_pdf` writes only `.pdf` files, under the same upload roots and
  resolved the same way; it overwrites an existing `.pdf` there. The same
  holds for the `.mp4` of `record_video` and the `save_path` of
  `profile_page_performance`. A path that is a symlink is followed only to
  an existing file under the roots (a dangling one is refused). The file
  is written from a handle on its upload root, never by its whole path
  again: a directory swapped for a symlink after the check fails the
  write, and a symlink created at the file is replaced, not followed (a
  new file is moved into place).
- The proxy password is never logged and is given only to proxy (407)
  challenges, never to a site's own authentication.
- The Firefox debugger port needs `devtools.chrome.enabled`: any local
  process that reaches that port gets chrome (privileged) access to the
  browser. Use `--no-firefox-debugger` when you do not need the debugger.
- Header values are shown only for the standard headers known to carry
  no credential, each by its exact name, never by how a name starts
  (the list is `SHOWN` in [src/util/headers.rs](src/util/headers.rs):
  content negotiation, caching, the CORS `Access-Control-*` headers, the
  fetch metadata and client hints browsers send, security
  policies, `Location`, `Origin`, `Referer`, `User-Agent`, request ids such
  as `X-Request-Id` and `traceparent`, the `WWW-Authenticate` challenge...;
  `_` counts as `-`). Every other header's value (`Authorization`,
  `Cookie`, `Set-Cookie`, an app's or a vendor's own header such as
  `X-Api-Key`, `X-WP-Nonce` or `CB-ACCESS-SIGN`, and
  `Sec-WebSocket-Protocol`, where apps put tokens) and request bodies are
  redacted in `get_network_logs` unless `include_sensitive_headers: true`.
  URLs and response bodies are returned as they are.
- Logs carry tool names, ids, protocol method names and sizes, never
  payloads, cookies or URLs with queries, whatever `RUST_LOG` asks for:
  the libraries that log protocol payloads, proxy URLs or wire frames (the
  CDP client, the MCP transport, `reqwest`, the WebSocket and HTTP crates)
  are capped at `info`, also when `RUST_LOG` names one of their modules.

## Development

```sh
make check        # fmt, clippy -D warnings, tests, docs, duplication, packaging, version
make e2e          # E2E smoke against real Chrome and Firefox, headless (E2E_VISIBLE=1 shows them; Linux, macOS)
make regressions  # the reproductions of the closed GitHub issues (tests/regressions)
make check-all    # all three
make compare      # the same tasks on this and other browser MCP servers (tests/compare)
```

`make check` is hermetic: it never starts a browser or touches the network.
`make e2e` runs `tests/run_all_e2e.sh`: the launched-mode smoke for both
browsers (`--idle-timeout` closing and relaunching them, keeping attached
ones), then the attach mode against browsers started by `tests/chrome.sh`
and `tests/firefox.sh` (Chrome 156 or later: it records a video and
evaluates in an enclosing scope), then the differential checks of
[tests/differential](tests/differential), where the browser itself is the
oracle: each script runs one tool against every case of a family (the
owners of a WebSocket, the kinds of target, the ways a request ends, the
kinds of value, the ways a tab gets its document...) on both browsers,
and says in its first lines what must hold. Many run at once
(`E2E_JOBS=1`: one after another). The
[behaviour notes](docs/BEHAVIOUR.md#the-checks-of-make-e2e) list them.
`make regressions` runs the reproduction scripts of the closed GitHub issues, saved in
[tests/regressions](tests/regressions) by its `fetch.py`: an issue fails
when its script shows its bug again (the issues closed with a documented
deviation are skipped, saying why). `make compare` runs the scenarios of
[tests/compare](tests/compare/README.md) (from common tasks to rare ones, each
with a check) on browser-control and on Playwright MCP, chrome-devtools-mcp
and a Puppeteer MCP, and compares the outcome, calls and tokens with a saved
baseline. See [AGENTS.md](AGENTS.md) for the conventions.

## Releasing

For the maintainer: a version is `X.Y.Z`, or `X.Y.Z-rc.N` for a release
candidate (with the dot: the MSI installer turns `N` into its fourth
version field, and `wix/main.wxs` lets a candidate replace the one before
it). Bump it in `Cargo.toml`, `package.json` and `Cargo.lock` (`cargo
check`), and in this README's status line (for a release candidate also in
its `cargo install` lines, as `--version X.Y.Z-rc.N`: cargo installs no
prerelease without it); close the `[Unreleased]` section of `CHANGELOG.md`, run
`make check-all`, tag `vX.Y.Z` (or `vX.Y.Z-rc.N`) and push the tag (the
release workflow builds the installers and publishes npm and Homebrew; it
needs the `NPM_TOKEN` and `HOMEBREW_TAP_TOKEN` secrets), then
`cargo publish` by hand.

## License

MIT, see [LICENSE](LICENSE).
