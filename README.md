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

> **Status: stable (1.6.0).** Tools, their arguments and the fields of
> their replies follow semantic versioning: a change that breaks them
> waits for a new major version. Differences between Chrome and Firefox are
> in [Limitations and TODO](#limitations-and-todo); what has not been
> verified, in [Untested](#untested). Please report problems in the
> [issues](https://github.com/raultov/browser-control-mcp/issues), as
> [Reporting issues](#reporting-issues) says.

💬 Questions, ideas or feedback: join us on [Discord](https://discord.gg/JDfcmD73A), where every release is announced in #announcements.

## Comparison with Playwright MCP, chrome-devtools-mcp and Selenium MCP

Measured on 2026-11-27 with browser-control-mcp 1.0.0-rc.5 built from
the current sources, `@playwright/mcp` 0.0.86,
`chrome-devtools-mcp` 1.14.0 (the latest of both on npm that day) and the
official Selenium MCP server (`SeleniumHQ/mcp` 0.1.0, "v1 in progress",
not on npm yet: a checkout of commit `ae86da8`), driven by the
same stdio client through the same tasks on Chrome 158.0.8127.88
(headless, Linux) with `tests/compare/bench.py`. Every outcome was checked
in the page, not taken from the reply. Tokens are estimated as characters
/ 4 for every server. The HTTP authentication row comes from the
`tests/compare` scenarios. The rows on secrets, top-level `await`,
credential headers and WebSockets were checked on 2026-11-21, and the
mocks row on 2026-11-22, in the sources and by running them, against
`@playwright/mcp` 0.0.86 and `chrome-devtools-mcp` 1.13.0 (the mocks row
again against 1.14.0, and every Selenium MCP cell on 2026-11-24); what
browser-control promises there, and what it does not, is in
[Scope of the convenience features](#scope-of-the-convenience-features).

**What each one can do**

| | browser-control-mcp | Playwright MCP | chrome-devtools-mcp | Selenium MCP |
| --- | --- | --- | --- | --- |
| JavaScript debugger (breakpoints, call frames, stepping, script search) | **✓ Chrome and Firefox** (pause on load: Chrome; `--tool-groups debug`) | ✗ | ✗ | ✗ |
| Firefox | **✓ next to Chrome, same tools** | ✓ one browser per server | ✗ | `--browser firefox`, "not yet tested" (its README) |
| Several browsers and instances at once | **✓** | ✗ | ✗ | ✗ |
| Selectors | CSS, snapshot refs, `host >>> inner` into shadow roots and iframes | CSS, snapshot refs | snapshot refs only | snapshot refs only |
| Frames of another origin (payment forms, embedded editors) | ✓ in the snapshot, refs `f2e5` for every input tool, their console and network in the tab's logs | ✓ refs `f1e5` | ✗ | ✓ refs `f5e1` |
| Snapshot of a long page | **bounded at 50 000 characters**, `find_in_snapshot` searches the rest | unbounded | unbounded | unbounded; controls and headings only unless `all: true` |
| Waits for the page to react after an action | ✓ ~50 ms when nothing reacts | ✓ ~500 ms | ✓ ~200 ms | ✗ answers at once: a request the click starts is not waited for |
| Clicking a covered or hidden element | **fails at once, naming the overlay** | fails after a 5 s timeout | reports success (the overlay gets the click) | fails after about 1 s, naming the overlay |
| Page behind HTTP authentication (401) | **fails at once naming its scheme and realm and how to log in** (credentials in the URL), on Chrome and Firefox | fails with Chrome's invalid-credentials network error | reports success, with the same error and the console's 401 in the text | reports success, with an empty page |
| Mock requests, offline mode | ✓ | ✓ | ✓ with `--categoryNetworkMocks`: a local file (status 200), another URL's response or an abort; offline | ✗ |
| PDF | ✓ file or inline | ✓ file | ✗ | ✓ file (`--caps pdf`) |
| Cookies and web storage | ✓ values hidden unless asked | ✓ values shown | ✗ | ✓ values shown (`--caps storage`) |
| Secrets masked in output (`--secrets`) | **✓ a whole value, as written and JSON-, HTML- or URL-encoded** (up to six layers) | ✓ the literal text only: a value with `"` or `&` shows once the reply is JSON-, HTML- or URL-encoded | ✗ | ✗ (password fields' values are never shown) |
| `await` at the top level of evaluated code | **✓ statements as in a console** (`const r = await fetch(u); r.status`), the last expression's value returned | ✗ takes a function (`async () => { ... }`) | ✗ takes a function; `format: "script"` runs statements, without `await` | ✗ takes a function, only with `--allow-evaluate` |
| Credential headers in a request's details (`Authorization`, `Cookie`, `X-Api-Key`...) | **hidden by default**: only the standard headers on an allowlist of exact names show their value | shown | shown; `--redactNetworkHeaders` (off by default) hides them the same way | no request details: method, URL and status only |
| WebSocket frames and closes | **✓ per connection**: the document's, its frames', its workers' and its popups' (a Firefox popup's from when the debugger attaches) | ✗ not listed | ✗ not listed | ✗ not listed |
| Performance | vitals + insights (INP, LCP breakdown and discovery, layout shifts, render-blocking, long scripts, DOM size, images, third parties; on Chrome: forced reflows, unused JS/CSS, trace export `.json`/`.gz`, DOM/listener counters after GC); CPU and network throttling on Chrome | trace file | trace + insights; CPU and network throttling | ✗ |
| Page audit (accessibility, SEO, best practices) | ✓ `audit_page`, on Chrome and Firefox: failing elements with snapshot refs, no bundle; `lighthouse_report`: Lighthouse-style 0-100 scores of a cold mobile or desktop load (performance from a trace, with Speed Index, on Chrome) and the points each failing check costs | ✗ | Lighthouse, Chrome only: scores, failing elements with selectors, reports saved to disk | ✗ |
| Heap snapshots, CSS styles, screencast | ✗ | video, tracing | ✓ | ✗ |
| Generates Playwright test code | ✗ | ✓ | ✗ | ✗ |
| Telemetry | **none** | none found | usage statistics on by default; traced URLs sent to CrUX | Selenium Manager's usage statistics, daily, on by default (`SE_AVOID_STATS`) |
| Single native binary (no Node.js) | **✓** | ✗ | ✗ | ✗ (Node.js, plus a `chromedriver` it downloads) |

**Measured**

| Task | browser-control-mcp | Playwright MCP | chrome-devtools-mcp | Selenium MCP |
| --- | --- | --- | --- | --- |
| MCP tools exposed | 31 by default; 41 with the debugger (`--tool-groups debug`); 59 with every group | 25 by default; 72 with every `--caps` | 33 by default; 63 with every category flag | 24 by default (5 of them for Selenium Grid); 47 with `--allow-evaluate --caps pdf,storage,vision` |
| Tool list in context, default tools | **5 141 tokens** (6 766 with the debugger) | 5 565 tokens | 8 672 tokens | 2 082 tokens |
| Server instructions in context (Claude Code and opencode put them in the system prompt) | 309 tokens (427 with the debugger) | none | none | 96 tokens |
| Tool list in context, every opt-in tool on | **11 535 tokens** | 12 326 tokens | 16 940 tokens | 3 868 tokens |
| Snapshot of Hacker News | **4 020 tokens** | 10 941 tokens | 6 062 tokens | 1 535 tokens, controls and headings only; 6 540 with the text (`all: true`) |
| Snapshot of Wikipedia "Web browser" | **12 547 tokens** (cut, searchable) | 34 475 tokens | 27 590 tokens | 3 620 tokens, controls and headings only; 14 677 with the text |
| Snapshot of MDN `<input>` | **12 543 tokens** (cut, searchable) | 158 434 tokens | 76 077 tokens | 18 986 tokens, controls and headings only; 73 416 with the text. Its navigation there fails ("Cannot find context"), though the page loads |
| Log in step by step (8 calls) | **296 tokens, 0.6 s** | 626 tokens, 1.2 s | 411 tokens, 1.4 s | 686 tokens, 0.7 s |
| Log in with `fill_form` (5 calls) | **319 tokens, 0.4 s** | 433 tokens, 0.6 s | 355 tokens, 0.8 s | 429 tokens, 0.7 s |
| Click, median | 52 ms | 516 ms | 233 ms | **25 ms** (it does not wait for the page to react) |
| Evaluate JavaScript, median | **0 ms** | 502 ms | 202 ms | 1 ms |
| Navigate (local page), median | **46 ms** | 55 ms | 110 ms | 59 ms |
| Full-page screenshot of a 31 700 px page | cut at 16 384 px, with a note | 0.6 MB image in the reply, also saved to a file | saved to a file, with a warning that content past 16 384 px may repeat or be corrupted | ✗ the viewport only |
| Navigation to an unknown host | error | error | success with the error in the text | error |
| Navigate, then read the console (log, warning, errors) | 218 tokens (keeps the same site's earlier messages, here a favicon 404) | 190 tokens | 160 tokens | 70 tokens: no locations or stack, the logged object as `Object(1)` |
| Navigate, then read the network log (3 requests) | 193 tokens (also lists the documents of the 2 pages before) | 115 tokens | 116 tokens | 81 tokens: the 2 requests the page fetched stay `pending` |

## Advantages of a native Rust binary

browser-control-mcp is one compiled program; Playwright MCP,
chrome-devtools-mcp and Selenium MCP run on Node.js. Measured on
2026-11-24 with `tests/compare/footprint.py` (median of 5 runs, Linux,
Chrome 158 headless): browser-control-mcp 1.0.0-rc.2, `@playwright/mcp`
0.0.86 and `chrome-devtools-mcp` 1.14.0, each started with `npx` as its
README shows, and with `node` directly; Selenium MCP 0.1.0 with `node`
from a checkout, since it is not on npm yet.

| | browser-control-mcp | Playwright MCP | chrome-devtools-mcp | Selenium MCP |
| --- | --- | --- | --- | --- |
| Needs at run time | **nothing else** | Node.js | Node.js | Node.js and `chromedriver` |
| Installed | **one 30 MB file** (a 6.7 MB download on Linux x64) | 19 MB of npm packages, plus Node.js | 13 MB of npm packages, plus Node.js | 55 MB of npm packages, plus Node.js and a 28 MB `chromedriver` |
| Start, until it answers MCP `initialize` | **4 ms** | 195 ms; 492 ms with `npx` | 291 ms; 587 ms with `npx` | 129 ms |
| Memory of the server, idle (browser left out) | **13 MB** | 117 MB | 148 MB | 85 MB |
| Memory of the server after 4 navigations | **23 MB** | 133 MB | 155 MB | 90 MB |
| Extra process | none | npm under `npx`, 108 MB | npm under `npx`, 108 MB | `chromedriver`, 22 MB |

- **It starts at once.** A client that starts a server for each session or
  each subagent waits 4 ms instead of about 0.1 to 0.6 s. The
  `npx ...@latest` command the other READMEs give also asks the npm
  registry for the latest version each time it starts (checked with
  `npx --loglevel=http`), and downloads it when there is a new one;
  browser-control runs what was installed, also offline.
- **It uses 4 to 11 times less memory.** 13 to 23 MB against 85 to 155
  MB (plus 22 MB for Selenium's `chromedriver`, or about 108 MB for npm
  under `npx`), so many agents, each with its own server, fit on one
  machine. The browsers themselves use the same memory whatever drives
  them.
- **Nothing else to install.** No Node.js (its `node` binary alone is
  150 MB in v26.13.0 on Linux), npm, `node_modules` or WebDriver driver,
  and no clash with the Node.js version a project pins: one file from
  Homebrew, npm (which downloads the binary), the GitHub release, the MSI
  or `cargo install`.
- **Work on each reply is cheap.** `--secrets` masks a 100 000-character
  reply with 100 overlapping secrets in about 10 ms, and top-level `await`
  is found by a native JavaScript parser, in the server's own process.
- **A bug fails one call, not the session.** `unsafe` code is denied, and
  `unwrap`, `expect` and `panic!` are lint errors outside tests: an
  unexpected case comes back as a tool error, and the agent's session goes
  on.

What it does not change: the browser's own work. Launching Chrome and
loading a page take the same time whatever drives it (the first
navigation, which launches Chrome, took 215 to 329 ms with the four
servers; Selenium MCP also starts `chromedriver` then). The faster clicks
and evaluations in [Measured](#comparison-with-playwright-mcp-chrome-devtools-mcp-and-selenium-mcp)
come mostly from how long each server waits after an action for the page
to react (about 50 ms here when nothing reacts, 500 ms in Playwright MCP,
200 ms in chrome-devtools-mcp, none in Selenium MCP), not from the
language.

## Supported browsers

| Browser | Protocol | Validated with |
| --- | --- | --- |
| Chrome / Chromium | Chrome DevTools Protocol | Google Chrome 158.0.8127.88 (Linux) |
| Firefox | WebDriver BiDi, plus the Firefox Remote Debugging Protocol (RDP) for the JavaScript debugger | Firefox 160.0.1 (Linux, snap) |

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
| `emulation` | `emulate` | niche |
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
| `restart_browser` | ✓ | ✓ | was `restart_chrome`; refused on a Chrome already running on the port (attached, not launched by the server); the new browser's first page is registered as a tab |
| `stop_browser` | ✓ | ✓ | was `stop_chrome`; on an attached Chrome or Firefox it only disconnects (Firefox: ends the session), the browser keeps running and the reply says so |
| `open_tab` | ✓ | ✓ | the new tab becomes the active one, in front; an instance's start tab still blank and unlabelled, when it is the only tab, is used, once, instead of opening a second tab beside it (the next `open_tab` opens its own; on Chrome, never after the session reconnected to the browser, as it does once the last tab was closed); with `url`, that page is the tab's first history entry (on Chrome, `history.length` still counts the blank creation page when the page adds entries while loading: `pushState`, a script redirect) |
| `close_tab` | ✓ | ✓ | `tab_id` defaults to the active tab; the most recently active open tab (else the newest) becomes active and is brought to the front; it answers once the browser no longer lists the page (Chrome: at most 2 s), so the next tool never reaches the closed one |
| `list_tabs` | ✓ | ✓ | tabs in the order they were opened (`tab-2` before `tab-10`); like any other tool it launches or connects to the instance's browser, so a fresh instance lists its start tab (`about:blank`) |
| `list_downloads` | ✓ | ✓ | the files the instance's pages downloaded, oldest first (`id`, `url`, `file_name`, `path` once complete, `state` `in_progress` / `completed` / `canceled`, sizes, `tab_id`), and the `directory` they are saved in; an input action that starts a download says where the file went. Chrome: saved under its guid (`Browser.setDownloadBehavior` `allowAndName`), then given its name without replacing a file (`data (1).csv`); Firefox: `browser.setDownloadBehavior`, numbered by Firefox (`data(1).csv`), sizes read from the saved file |
| `switch_tab` | ✓ | ✓ | |
| `navigate` | ✓ | ✓ | `url` must be absolute (a `javascript:` URL is refused, pointing to `evaluate_js`; `localhost:8080` or `example.com:8080` without a scheme suggests `http://`); `history: "back"` or `"forward"` instead of `url` moves one entry in the tab's history and waits for the page to load (also when it comes from the back-forward cache, which fires no `load`, and from the error page of a navigation that failed: `navigation_matrix.py`, on both browsers); a move onto the entry of a navigation that fails again (its server does not answer) fails as `navigate` does, naming the network error and the URL, as does `reload` of such a page; at either end it fails without moving (the page a tab was created with, blank or the browser's new-tab page for the tab the instance starts with, is not an entry to go back to; on Chrome `history.length` still counts it); a URL the browser saves instead of opening (a download: `Content-Disposition: attachment`, or a type such as CSV) fails saying so, and the tab stays where it was; a page behind HTTP authentication (401) fails at once naming its scheme and realm and how to log in (credentials in the URL, `http://user:password@host/path`, which the browser keeps for the session), also one a `history` move reaches (a page Chrome restores from its back-forward cache is not asked again); that is a 401 with a `Basic`, `Digest` or `NTLM` challenge: with only others (`Bearer`, `Negotiate`, a scheme of an API's own) it is a page with its status, as both browsers show it, and Chrome reads only the first challenge of each `WWW-Authenticate` header (`Bearer realm="api", Basic realm="c"` in one header is a page on Chrome, a login on Firefox; `navigation_matrix.py`, Chrome 158 and Firefox 162); a page that pauses at a breakpoint or opens a dialog while loading fails at once naming it (see `resume`, `handle_dialog`) |
| `reload` | ✓ | ✓ | a pause, a dialog or HTTP authentication while loading fails at once, as with `navigate` (`navigation_matrix.py`, on both browsers: a page whose session expired, reloaded or reached by a `history` move) |
| `scroll` | ✓ | ✓ | reports the window positions before and after; `wheel: true` dispatches a real mouse wheel event instead (`x`/`y` pixels, default 100 down) at `selector` or the viewport's centre, for a canvas or map listening to `wheel` (Chrome `Input.dispatchMouseEvent` `mouseWheel`, Firefox a BiDi `wheel` action) |
| `emulate` | ✓ | partial | `emulation` group; `width`/`height`, `device_scale_factor`, `mobile` (touch), `color_scheme`, `reduced_motion`, `forced_colors`, `media` (`print`), `user_agent`, `locale`, `timezone` (checked by the page's `Intl` first), `geolocation` (the page is granted the permission to read it; Firefox grants it per origin, so each origin the tab goes to is granted as its navigation starts, and a reset takes them all back; Chrome grants it to every origin of the browser, and a reset takes it back once no other tab of the instance emulates a position, so another tab's position stays readable: measured on Chrome 158 with two tabs of two origins), `cpu_throttling` (1–20×), `cpu_performance_tier` (`low`, `mid`, `high`, `ultra`, `unknown`, `none` to remove: what `navigator.cpuPerformance` reports, `Emulation.setCPUPerformanceOverride`), `network_throttling` (`slow-3g`, `fast-3g`, `4g`, `none`), `reset` (it leaves `set_offline`'s switch as it is); each call adds to the earlier ones, also when sent at once (calls sent at once that set the same option run in no set order: one of them wins, not necessarily the last sent; to choose, send them one after another); the tab's frames of another origin are emulated too, as they attach and with each call (Chrome emulates each apart; there their `devicePixelRatio` stays the screen's); a worker already running keeps the real user agent (Firefox: a worker of a page loaded before the call, a worker another worker started, and a worker's requests always send the real `User-Agent` header); the tab's service worker, which serves every tab of its origin, is not emulated (Chrome still gives it the time zone and locale); Firefox: a frame of another origin reads no position (`POSITION_UNAVAILABLE`); answers what the page now sees (with the position it reads and the active throttling; a `mobile` viewport the page lays out wider than asked, a page without a viewport meta tag at a phone's 980 px, comes with a note saying why); Firefox: no `mobile`, media, throttling or `cpu_performance_tier` options (BiDi has no media, touch or throttling emulation yet, and Firefox no `navigator.cpuPerformance`; they fail naming them) |
| `wait_for` | ✓ | ✓ | waits (checking every 100 ms, at most 30 s) until a visible text appears or is gone (the text of the page, of its open shadow roots, a text node of a root included, and of its same-origin iframes; the text of a hidden element is not; `wait_text_matrix.py`: 10 places, on both browsers), a selector is `visible` / `hidden` / `attached` / `detached`, or the URL contains a text; a dialog or debugger pause ends the wait at once, as does the tab closing (on Firefox also the instance closing); a `selector` is checked by its first match, as the input tools act on it: a timeout on one that matches several elements, the first without a visible box, says so, and `state` given with a `text` and no `selector` points to `text_gone` (both measured on both browsers) |
| `inspect_dom` | ✓ | ✓ | includes open shadow roots and same-origin iframes (cross-origin ones are noted); at most 100 000 characters without `query` (cut in the page) |
| `get_css_styles` | ✓ | ✓ | why an element looks as it does: the rules that match it, highest priority first (the `style` attribute as `element.style`, then the rules), each with `selector`, `origin` (`author`, `inline-style`, `user-agent`), `stylesheet` (the sheet's URL; the page's for an inline `<style>`), 0-based `line_number` and `column_number` in that stylesheet, `at_rules` (`@layer`, `@supports`, `@media`, `@container` with its container's name, in that order and the same on both browsers: an `@import`'s layer and media count, its `supports()` does not, `@scope` is not named, and a rule in `@starting-style` is not listed) and its declarations marked `important`, `invalid` or `overridden` (worked out by the server: `!important` declarations rank the layers the other way round, an earlier layer first and the unlayered rules last, the `style` attribute's first, and in one rule the later declaration wins; `cascade_matrix.py`: 10 ways of ordering two declarations, on both browsers, leave unmarked the one whose value the browser computed); `pseudo_elements`; with `include_inherited` the ancestors' rules (`distance` 1 is the parent); `computed` values of the declared properties (or of `properties`, which also limits the declarations; a shorthand matches its longhands); user-agent rules only with `include_user_agent`; at most `max_rules` rules (30). Chrome: the `CSS` domain, in the frame the selector names. Firefox: its inspector over the debugger port (refs, open shadow roots and same-origin frames work); Firefox names a rule's sheet only by an id, so the page finds the sheet holding a rule with the same selector and declarations (the page's URL when none is found) |
| `snapshot` | ✓ | ✓ | outline of the page: role, name, states, value and a ref (`e12`) per element, through open shadow roots and same-origin iframes, and on Chrome closed shadow roots too (pages up to 20 000 elements; their elements are reached by ref, not by `>>>`); frames of another origin are read too (at most 20, 5 deep), their iframe marked `[frame=f2]` and their refs prefixed (`f2e5`), and `selector: "f2"` outlines one; tables without headers (`th`, `thead`, `caption`) are layout and leave only their content, and a cell is named by its text only when it holds nothing else; comboboxes, spinbuttons and sliders built with ARIA show their value (the field's text, `aria-valuetext` or `aria-valuenow`, the option a button-like combobox shows), progress bars and meters theirs (`40/100`), and a `<details>` summary `[expanded=true\|false]`; `<video>` and `<audio>` are listed with their playback state (`[playing]`, `[paused]` or `[ended]`, `[muted]`, `[seeking]`, `[controls]`, `[buffering]`, `[stalled]`), `[time=12.3/60.0]` while paused or ended, and named by their label or their file (no query; none for `data:` and `blob:`), but a decorative video (autoplay, muted, loop, no controls, no label) is left out; a field's placeholder shows as `[placeholder="…"]` when it is not already its name; a tree item is named by its own text (not its nested items'), the cells of a `grid` are `gridcell`, and elements show `[description="…"]` (`aria-describedby`, `aria-description`), `[pressed=true\|false\|mixed]`, `[current=page\|…]` and `[live=polite\|assertive]` (an `aria-live` element without a role is `generic`; `alert`, `status` and `log` are live regions); a field the page rejects (`aria-invalid`) or the browser does (`:user-invalid`, once the user changed it or tried to submit) is `[invalid]`, with `[error="..."]` from its `aria-errormessage`, `aria-describedby` or the browser's validation message; a field is `[required]` from the native `required`, or from `aria-required="true"` on a role that takes it (`checkbox`, `combobox`, `gridcell`, `listbox`, `radiogroup`, `searchbox`, `spinbutton`, `switch`, `textbox`, `tree`, `treegrid`, `columnheader`, `rowheader`): what the page declares, not proof that its form enforces it; a native `<select>` lists its options under its combobox (`[selected]`, `[disabled]`, optgroups as groups; no refs: `fill_input` picks one), the first 25 and how many more, all of them for `find_in_snapshot`; what the page made inert is left out: `inert` subtrees (on the body or the root element, the whole page; on an `<iframe>`, its content) and, while a modal `<dialog>` is open (marked `[modal]`, also in an open shadow root), everything of its document outside it (content slotted into it stays), for a `selector` scope too; an element that is only clickable (an `onclick` handler, as an attribute or set by script as `el.onclick`, or a pointer cursor), draggable (`draggable="true"`, marked `[draggable]`) or a drop zone (`ondrop`/`ondragover`, likewise) is one named line with a ref for `drag`, unless it holds links, buttons or fields, which are listed under it; a listener added with `addEventListener` cannot be seen from the page, so an element with only such a listener and no pointer cursor is a `text:` line without a ref (measured on both browsers): `click_element` it by a CSS selector; at most 50 000 characters (`selector` and `depth` narrow it); the same JavaScript on both browsers |
| `find_in_snapshot` | ✓ | ✓ | `text` (case-insensitive) or `regex` over the whole outline; matching lines under their ancestors, at most 20 |
| `record_video` | ✓ | ✗ | `files` group; Chrome 156 or later (`Page.startScreenRecording`; WebDriver BiDi has no video recording); `action: "start"` (optional `frame_rate` 1–60, `max_width`, `max_height`), then `action: "stop"` writes an MP4 (AV1) to `path` (an absolute `.mp4` under the upload roots) or to a new file in the temp directory and returns `{path, bytes, duration_s}`; at most 256 MB; a hidden tab draws no frames |
| `save_pdf` | ✓ | ✓ | `files` group; prints the tab as the browser's print does (`landscape`, `print_background`, `scale` 0.1–2, `page_ranges` like `1-3, 5`: the pages past the last one are left out, and ranges that leave none fail without printing; Firefox, which prints those as one blank page, prints the tab a second time to count its pages when a one-page print's ranges start after page 1); with `path` (an absolute `.pdf` under the upload roots) writes the file and answers `{path, bytes, pages}`, else returns the PDF as an embedded `application/pdf` resource (at most 5 MB); Chrome `Page.printToPDF`, Firefox `browsingContext.print` |
| `capture_screenshot` | ✓ | ✓ | `format` `png`, `jpeg` (or `jpg`) or `webp`; `full_page` at most 16 384 CSS pixels per side (a text note says when cut), so the image has up to that times the device pixel ratio (a page 9 050 px tall at an emulated ratio of 2 gives one image 18 100 px tall, measured on both browsers); `selector` captures one element (CSS, `host >>> inner` or a snapshot ref), scrolled into view for the capture and the page's scroll put back after it, whole even when taller than the viewport, cut to the page when partly outside it (with a note); a hidden or zero-size element is refused before anything scrolls, and one still outside the page once scrolled to is refused with the scroll put back; on Chrome a minimized window is restored for the capture and minimized again, and a tab in the background of its window (hidden) is refused, naming `switch_tab` |
| `click_element` | ✓ | ✓ | scrolls the element into view; `button` (left/right/middle, or the side buttons `back` and `forward`: the page gets trusted `mousedown`, `mouseup` and `auxclick` with button 3 and 4 (measured on Chrome 158 and Firefox 162); on Chrome their click also moves the tab back or forward in its history unless the page cancels its `mouseup`, on Firefox it does not, and the reply names no page reached; they click once, and `--local` refuses them: `navigate` with `history` moves checking where it lands), `click_count` (2 = double click) and `modifiers`; fails without clicking when it is hidden, covered (its own label on top does not count: styled checkboxes and switches are clicked through it; a covered element first gets the mouse, so controls shown only on hover are revealed and clicked) or a disabled control, whose handler would never run; when the point reaches one of its ancestors instead, the element gets the mouse first too (a control that takes pointer events only while hovered is then clicked), and if it still does not, the error says why: the element, or the ancestor it names, takes no pointer events (`pointer-events: none`), or the ancestor draws a layer over it (a `::before`/`::after`, often while the page loads); a hidden or off-screen control with a visible `<label>` names the label to click instead (`label[for="id"]`, or the label's `#id`) (both measured on both browsers); an element a CSS selector does not find yet, or a disabled control, is checked again for up to 2 s, as pages add elements and enable buttons a moment after the previous action (a ref that names nothing, a hidden or a covered element fail at once); the mouse then goes to the point and the element is checked there again, as a hand reaches it before pressing: an element the mouse's arrival moves (a `:hover` menu above it closes and lifts it) is followed to its new point, at most 3 times, then the click fails without a press, and one covered once the mouse is on it fails as covered (also for `hover`, `drag`'s `from` and a `scroll` wheel); `host >>> inner` selectors reach open shadow roots and same-origin iframes (also in `fill_input`, `scroll`, `wait_for`); a dialog or debugger pause the click causes is noted in a successful reply (`{dialog}` or `{paused, location}`), also when its handler blocks the page after an `await` or a timer, while one a hover handler opens as the mouse reaches the element fails the click, saying nothing was clicked (also for `drag`'s `from` and a `scroll` wheel; `dialog_matrix.py`, on both browsers), while the page is watched to settle (on Chrome 158 the `beforeunload` of a `history.back()` the click's handler calls opens only once the reply came: the next call names it); `report_changes: true` (also on `hover`) adds to the reply the `snapshot` lines that changed while the call ran: `+` a new line, with its ref, `-` one that is gone, `none` when nothing changed; the two outlines are compared without refs and without any field's value; past 20 lines or 2 000 characters it says to call `snapshot`, and it says the outlines were not compared when the page navigated, when a dialog or a pause blocks it, or when its outline is over 500 000 characters; the lines are what changed during the call, whatever changed them (a timer of the page's too), in the top document, its open shadow roots and same-origin iframes (not in a frame of another origin, nor in a closed shadow root); the two reads take longer the larger the page is; `x` and `y` instead of `selector` click that point of the top-level viewport, in whole CSS pixels (a spot in a `<canvas>`, a map, a large SVG): the mouse moves there and presses, with `button`, `click_count` and `modifiers` as for an element, the same trusted events (measured on both browsers on a canvas), and dialogs and pauses noted as for an element; over a frame of another origin, the frame's element gets the click (Firefox sends it to the frame, at the point in its viewport; `tests/differential/frame_point_matrix.py`: 15 places of such a frame on both browsers, with a border and padding, in an open shadow root, a nested one or slotted, under a CSS scale or rotation of its own or of an ancestor, on a scrolled page or in a scrolled box, inside a same-origin frame or one of another origin, under a layer that takes no pointer events, and clicked as soon as the page loaded: on Chrome a point's input waits for the page to draw, at most 100 ms); nothing is checked at the point (hidden, covered, disabled), and the reply names the point, not what got the click: prefer a selector when an element exists; a point outside the viewport (0 to `innerWidth` - 1, 0 to `innerHeight` - 1), `x` without `y`, or a point with a selector is refused before any input; a point read from a viewport `capture_screenshot` is in image pixels, `device_scale_factor` of them per CSS pixel (divide by it: an 800 × 600 viewport `emulate`d at 2 gives a 1600 × 1200 image, measured on both browsers), and a full-page or element screenshot does not start at the viewport's corner |
| `fill_input` | ✓ | ✓ | picks `<select>` options (on a `<select multiple>`, exactly the ones named one per line; an unknown one changes nothing); sets `date`, `time`, `datetime-local`, `month`, `week`, `range` and `color` inputs to the text in their own format (`2026-10-31`, `13:45`, `72`, `#ff0000`), firing `input` and `change`, noting a value the input adjusted (a range snaps to its step) and failing, without changing it, on a malformed one; fails without typing on elements that cannot take the text; `append: true` types after the content instead of replacing it (a number or email field, which has no caret, is retyped whole); an editor of its own (an element with an `EditContext` or a focusable `textbox` role, or the hidden input of a code editor such as Monaco or Ace) gets the keys a user presses: a click on the editor when its input has no visible box, Control+A (Command+A on macOS) or Control+End, then the text, and the reply says its content could not be checked; in a contenteditable element (including rich text editors such as Slate, Lexical, ProseMirror or CodeMirror 6) it selects the content (a range, then Control+A as a user would) and types over it, so the editor records the edit; types key by key on both (key handlers run; a newline in a textarea or contenteditable is the Enter key; a tab, and a newline in a one-line field, are inserted as text with no key event on either browser: `beforeinput` and `input` on Chrome, `input` alone on Firefox, whose editor writes a tab as spaces in a contenteditable that collapses white space), about 1 ms per character; `change` on leaving the field, or at the end when the window has no focus; when the page moves the focus to other fields while typing (a code split over several boxes), the reply says how many took the rest of the text, and a field that loses the focus to nothing fails; Chrome: when a field of a frame of another origin does not take the focus (on Chrome 158+ its embedder may deny it `focus-without-user-activation`), its `<iframe>` is focused from the page and the focus tried once more, and a focus the policy still refuses fails saying to `click_element` the field first; a dialog a handler opens (`dialog_matrix.py`, on both browsers): once an option is picked or a value set (by its `change` handler), the reply succeeds noting it; as the field is readied (an `input` handler on emptying it), the fill fails saying nothing was typed; while typing, on Chrome the keys after it are dropped (Chrome drops input sent while a dialog is open) and the fill fails saying the field gets only the start of the text, while Firefox types the rest of the text once the dialog is closed (measured on a short text) and the reply succeeds noting the dialog |
| `press_key` | ✓ | ✓ | one key (a character, Enter, Tab, Escape, arrows, F1–F12...) with Control / Shift / Alt / Meta held (in `modifiers`, or written before the key as `Control+a`, `Shift+Tab` or `ControlOrMeta+c`: Meta on macOS, Control elsewhere), in `selector` (focused first, handed down from the page into a frame of another origin as `fill_input` does on Chrome) or the focused element; a shortcut types nothing |
| `hover` | ✓ | ✓ | moves the mouse over the element (scrolled into view; fails when hidden or covered); or, with `x` and `y` instead of `selector`, to that point of the viewport in CSS pixels, checked as `click_element`'s; a dialog its hover handler opens is noted in a successful reply, as for a click; `report_changes` as `click_element`'s |
| `drag` | ✓ | ✓ | presses on `from` (checked like `click_element`), moves in steps to the centre of `to` (which must then be in the viewport) and releases: sortable lists, boards, sliders; a `from` and a `to` in two documents (a same-origin iframe's element, reached with `>>>`, and the page's) are refused before anything moves, as those of frames of another origin are; HTML5 drag and drop is real on Chrome and simulated with script events on Firefox (its WebDriver input starts a native drag but never drops it), and the reply says so; a dialog the drop handler opens is noted in a successful reply |
| `fill_form` | ✓ | ✓ | several fields in one call: text and `<select>` as `fill_input`, a checkbox or radio takes `true`/`false` and is clicked only when its state differs, then read again: the outcome is the state the box has, and the field fails when it is not the one asked for (a checked radio asked for `false` is not clicked: check another radio of its group; a click handler that cancels the change), while a click that opens a dialog reports `clicked, state not read`; stops at the first failing field naming what was done, and at a field after which the page opened a dialog: noted when it was the last field, else failing with the fields not filled; never echoes values |
| `upload_file` | ✓ | ✓ | `files` group; sets the files of an `<input type=file>` (Chrome `DOM.setFileInputFiles`, Firefox `input.setFiles`), or of the file input a `<label>` is for (its `for`, or the input it wraps; hidden inputs too, measured on both browsers): the input's checks apply (disabled, one file without `multiple`) and the reply names it; a label of another kind of field is refused as not a file input; files must be under the upload roots (`--upload-root`, default the working and temp directories) |
| `handle_dialog` | ✓ | ✓ | accepts or dismisses the open `alert` / `confirm` / `prompt` / `beforeunload` dialog; accepting a `beforeunload` waits (at most 5 s) for the navigation it allowed and names the URL reached (`tests/differential/leave_matrix.py`, on both browsers: the page left by `navigate`, `reload`, a `history` move back or forward, and by its own link, form, `location.href` and `history.back()`); accepting a `prompt` without `prompt_text` answers its default, as a user pressing OK does |
| `evaluate_js` | ✓ | ✓ | `await` at the top level (`const r = await fetch(u); r.json()`, also inside a template's `${...}`), as in a console, returning the last expression statement's value (trailing comments ignored; the expression is parsed with a JavaScript parser, so statements end where the browser ends them; an expression over 64 KB, or one that is not JavaScript, is not parsed: it runs once as written, as a plain script, and the browser's error is the answer, for long code with a note on the limit); code with a `return` outside a function, or a `let`, `const` or `class` declared at its top level, runs as a function body too, so its declarations end with the call and the same code can run again (a `var` in such code, or in code with a top-level `await`, ends with the call too, and `window.name = value` keeps a value between calls; measured on both browsers); an error the code raises (syntax, runtime, a rejected promise) fails the call with what the browser reports, without a line or column: the code and its errors are the agent's (see [Scope](#scope-of-the-convenience-features)); `value` is the page's `JSON.stringify` text, handed on as it is (compact, at any depth: an array nested 500 levels deep comes back whole) and at most 100 000 characters (`truncated: true`); a value without a JSON form has `value: null` and a `description`, the same on both browsers: a Map, a Set, a typed array and an Error as Chrome names them (`Map(2)`, `Uint8Array(3)`, `TypeError: bad`, read through the built-in accessors, not a subclass's own `size`), and an object `JSON.stringify` throws on (a cycle, a BigInt inside, a getter that throws, a revoked `Proxy` inside) by its class and what it threw (`Object (JSON.stringify threw: TypeError: ...)`, in each browser's words): return `[...map]`, `Object.fromEntries(map)` or `e.message` for their contents; a lone surrogate (half of a UTF-16 pair, `'\ud800'`) in a string is U+FFFD, returned alone or inside an object or array (Chrome hands no such object over), and in an error; symbols and functions are described (a function by its source); `user_gesture: true` runs the expression as if the user had just interacted, so it can call APIs that need it (`requestFullscreen()`, `navigator.clipboard.writeText()`, `window.open()` past the popup blocker; the first two need the page focused too: on the active tab Chrome's page is brought to the front first, a tab in the background is refused them (Firefox still lets it write the clipboard); off by default: the page gets that power, and `--local` does not check the pages it opens); Firefox before 160 also clears the activation an earlier `click_element` gave whenever the server evaluates script; a promise the code returns is awaited for 10 s, or for `timeout_ms` (1 to 30 000): without its value in time the call fails saying how long it waited, and what the code started may go on in the page (measured with a 12 s timer on both browsers: the default fails after 10 s, `timeout_ms: 20000` gives the value); Chrome awaits a thenable too, Firefox a promise only; code that navigates the page (or closes its tab) while it awaits fails saying so as the new document commits (a page `history.back()` restores from Firefox's back-forward cache commits none: as the tab shows it), the navigation going on, and runs once (measured on both browsers with a reload, an assignment to `location.href`, a form's `submit()`, GET and POST, and `history.back()`, with and without `timeout_ms`; a frame's navigation or a `pushState` meanwhile is not one); Chrome stops a script after 8 s, Firefox cannot (a looping tab is closed with `close_tab`) |
| `cookies` | ✓ | ✓ | `storage` group; `get` / `set` / `delete`: the cookies sent to the page (or `url`; a cookie's path matches whole segments, `/app` is not sent to `/application`; a `Secure` cookie goes over https, and over http to a loopback host: `127.0.0.1`, `[::1]`, `localhost` and its subdomains) or of a `domain`; values hidden unless `show_values: true`; a cookie without `SameSite` has `same_site: null` (Chrome `Network.*Cookie*`, Firefox BiDi `storage.*` in the tab's partition) |
| `web_storage` | ✓ | ✓ | `storage` group; `get` / `set` / `delete` / `clear` on the page's `localStorage` or `sessionStorage`; values hidden unless `show_values: true` |
| `get_console_logs` | ✓ | ✓ | one line per message, oldest first (by the browser's timestamps, whichever target logged it): `[level] text @ url:line` (lines from 1), objects and arrays previewed as the console shows them (`{n: 1}`, `[1, 2, 3]`), repeats in a row folded (`[x3]`), uncaught errors marked with up to 5 stack lines indented (an unhandled rejection `Uncaught (in promise) …`; Firefox: with its debugger port), a thrown value that is not an error printed as the console prints it (`Uncaught str`, `Uncaught 42`, `Uncaught {a: 1}`; Firefox words it `uncaught exception: str`); on Chrome, an uncaught error's `cause` chain follows it, one `Caused by: …` line per link (an error's stack, up to 5 lines, or a short preview of another value; at most 10 links, a loop ends with `[Circular]`; `cause` is read without running a getter, which shows `(...)`), read from the page as the error comes and waited for up to 1 s by `get_console_logs` (Firefox, and `console.error(error)`, show the error without its causes), `console.count` and the timers with their count and time, and Firefox's own messages (a rejected cookie, a CSP report) not marked uncaught; the tab's frames', workers' (those a worker starts too, each listing its own errors: on Chrome a worker that started workers does not list its own `throw null`, which Chrome reports as it reports their errors passing through it) and its service worker's messages (marked `(service worker)` after the location, `target_type: "service_worker"` in the details, its install-time messages included, and those after the browser stopped it and started it again; a service worker serves every tab of its scope, each of which lists them; Firefox: its console calls, not its uncaught errors, which Firefox reports to no protocol); Firefox reads the workers' console from their own targets with its debugger port, and a Firefox the server launches has the preference that keeps it there (`dom.worker.console.dispatch_events_to_main_thread` set to `false`): attached to a Firefox without it, the dedicated workers' console comes from WebDriver BiDi and the service worker's is not listed; a Firefox worker's object argument lists its properties by name; `include_details: true` gives the JSON with every field; a message keeps at most 10 000 characters; Firefox: page errors, CSS warnings and platform messages need the debugger port |
| `get_issues` | ✓ | partial | the problems the browser diagnosed that the console hides or words vaguely, one line each, oldest first: `[code] title: summary @ url [xN]` (a cookie blocked or warned and why, a CORS or Content-Security-Policy block, mixed content, a deprecated feature...); `code` filters, `include_details` gives the browser's details, `clear` removes what was returned, and a `get_console_logs` `clear` leaves them, as do more console messages than `get_console_logs` keeps (measured on both browsers with a Content-Security-Policy block, and 1100 messages after it). Chrome: its DevTools Issues panel (`Audits` domain, every issue code, in the tab and its frames of another origin), cleared when the tab moves to another site; the common codes and form problems have a title, `N` counts distinct reports (Chrome sends some twice with the same details: counted once), and the elements an issue of the tab is about follow its line as `selector [ref=eN]` (at most 10; in `include_details`, `elements` with ref, selector and opening tag; an element of a same-origin iframe is located from the page, as `snapshot` gives it: `iframe >>> label` and a ref of the page's numbering; one in a frame of another origin has neither, and its opening tag names it). Firefox: no Issues panel; its security console messages read as `CookieIssue`, `ContentSecurityPolicyIssue`, `MixedContentIssue`, `CorsIssue` or `SecurityIssue`, and its deprecation warnings as `DeprecationIssue` (they need the debugger port) |
| `get_network_logs` | ✓ | ✓ | the tab's requests, its frames' and its dedicated workers' (and the workers they start), on Chrome its service worker's own (marked `[service worker]`, `target_type: "service_worker"` in the details; a page request the worker answers is the page's, listed once, and the worker's own request to answer it is listed apart; Firefox lists none of a service worker's own: it reports them to no protocol the server reads), a popup's from its first (Chrome pauses each popup until its requests are recorded; on Firefox a popup's WebSocket frames and closes are recorded from the moment the debugger is attached to it, some milliseconds after it opens: Firefox cannot pause a new tab, so the frames of a socket opened at once, or a socket that opens and ends at once, are not listed); one line per request, oldest first (`id METHOD url => status [type]`, or `failed: <reason>` / `pending`; the type as Chrome names it, `Document`, `Script`, `Stylesheet`, `Image`, `Font`, `Media`, `Fetch`, `XHR`..., on Firefox too, which gives an `EventSource`, a beacon and a prefetch none; a redirected request says `(after N redirects from <first URL>)` (`after 1 redirect` for one), and `url_filter` matches any hop; a CORS block says `blocked by CORS: <reason>`; a request the page canceled after its response, such as a closed `EventSource`, keeps its status with `canceled by the page`; Firefox reports such a request as completed, so it reads `=> 200 OK`; it reports nothing of a request it refuses before sending it, such as one to an unsafe port like 9, which is not listed; and of the document of an `<object>` or an `<embed>` it reports the request and nothing after it, so the request stays `pending` though the document loaded; a shared worker is no target of a tab: of its script Chrome lists the request, with the status the tab is told of, and Firefox lists nothing), then one per WebSocket frame (payload preview) and, after a connection's frames (also when it has none), `id closed <url>` once it closed or `id failed <url>: <error>` after a frame error, with Firefox's close code and reason (`: code 1000 bye`; Chrome gives none, and reports no close for a connection the page left open when it navigated away: it is `closed <url>: the page navigated away`, nor for a socket of a frame of another origin when the frame goes: it is `closed <url>: the frame was removed or navigated away` (also when the frame navigates within its origin); not listed with `ws_content_filter`; `clear` forgets a closed connection with no frame left; the 100 newest connections of a tab are kept, and the frames of an older one, forgotten, are dropped with it, later ones too); `request_id` shows one request's headers and body (also of a request of an earlier navigation still listed: on Chrome its response body then says why it is missing, `response_body_omitted`, since Chrome drops a tab's response bodies when it navigates, and Firefox keeps them; `body_matrix.py`, Chrome 158 and Firefox 162), `include_details: true` every request's as JSON (a binary body has `response_body_encoding: "base64"`; bodies at most 64 000 characters; a body over 2 MB is not fetched and `response_body_omitted` gives its size, its `Content-Length` or, for one sent in chunks without it, the size the browser reports once it finished (measured with 2 500 000 bytes in chunks: Firefox gives 2 500 000, Chrome 2 500 355, counting the chunks' framing); `redirects` lists each hop with its `status` and `location`; a WebSocket payload keeps 64 000, `payload_len` is the whole; `websocket_closes` gives each ended connection's `closed_at` (Unix ms, when the server saw it), `close_code`, `close_reason`, `was_clean` and `error`, when set); the browser's own requests (`chrome://`, `devtools://`, `data:`, `about:`, extensions) are not logged; a note counts the responses with no body because they are still loading or the page never read them (an open stream; on Chrome, a `fetch` whose body the page did not consume); Firefox: WebSocket frames need the debugger port, a frame's sockets (same-origin too) are listed and, as Firefox reports no close for them, `closed <url>: the frame was removed or navigated away` once the frame goes, a tab the page opens (a popup) is watched as it opens (see above for what comes before), the sockets of a document that navigated to another site are `closed <url>: the page navigated away` when Firefox reports no close for them, the socket of a terminated dedicated worker is closed once both close frames are exchanged (Firefox reports no close for it; when its server never answers the close frame it stays listed open, as on both browsers a socket the page closed does until its connection ends), a socket that fails before it opens is listed under the id of the close frame it sent (or its handshake's request id) with its handshake's URL, and one whose handshake the server refused (or that failed) as `closed <url>: the handshake was refused: HTTP 403 Forbidden` (or `the handshake failed: <error>`) |
| `mock_route` | ✓ | ✓ | `network` group; the tab's requests (its frames' too, also of another origin, its dedicated workers', and on Chrome its service worker's own; Firefox reports a service worker's requests to no protocol the server reads) whose URL, without its `#fragment`, matches a glob (`*`, `?`, `\` escapes) get a mocked `status`, `body` (text, at most 1 MB), `content_type` and `headers` without reaching the network, or with `abort: true` fail with a network error as in an outage (`fetch()` rejects, an image or script fails, a navigation says `Navigation failed`; `get_network_logs` lists them `failed: <reason>`): Chrome takes an `error_reason` (`failed`, the default: `net::ERR_FAILED`; `connection_refused`; `blocked_by_client`), Firefox only `failed` (BiDi's `network.failRequest` takes no reason; it logs `NS_ERROR_ABORT`, and another reason is refused); `resource_type` narrows a route to one kind of request, as the browser tells it while it holds the request: `Image`, `Script`, or `Fetch` / `XHR`, which are one kind (Chrome calls a `fetch()` it holds `XHR`), so `{url_pattern: "*", resource_type: "Image", abort: true}` blocks the images and not the document; a request of another kind falls through to an older matching route, or to the network (`route_type_matrix.py`, on both browsers: one URL loaded by an `<img>`, a `fetch()` and an `XMLHttpRequest`, and a script by a `<script>` and a `fetch()`); the latest matching route wins; a response the browser refuses fails the request instead of leaving it pending, and `list_routes` shows the browser's error; at most 50 routes per tab, kept until `remove_route` or the tab closes (Chrome `Fetch`, not while `enable_proxy_auth` is active; Firefox a `network` intercept) |
| `list_routes` | ✓ | ✓ | `network` group; the tab's routes (each with its `status`, or `error` for one that aborts) with the requests each matched (`hits`), and, once the browser refused a route's response, how many of them failed (`errors`) and the browser's `last_error` (at most 300 characters) |
| `remove_route` | ✓ | ✓ | `network` group; one route by id, or all |
| `set_offline` | ✓ | ✓ | `network` group; requests fail as without a network and `navigator.onLine` is false, until set back (Chrome `Network.emulateNetworkConditions`, Firefox `emulation.setNetworkConditions`), keeping `emulate`'s `network_throttling`, which in turn keeps the tab offline; its frames of another origin and its workers too, except the tab's service worker, which serves every tab of its origin and keeps the network; Chrome: a worker another worker started also keeps it; Firefox: a worker's `navigator.onLine` stays `true` (its requests fail); Chrome still answers mocked routes and serves what its HTTP cache holds, as an offline browser does; Firefox fails every request, mocked ones too (it accepts the mocked response, then fails the request), and `set_offline` and `mock_route` say so when both are on |
| `get_custom_events` | ✓ | ✓ | `raw` group; `{events, total, truncated}`, the newest `limit` events; `clear` removes the returned ones; params over 64 000 characters of JSON are replaced by `{truncated, characters}`; Firefox: events of the modules subscribed with `send_bidi_command` (also those the server handles, such as `browsingContext.load`; a tab opening or closing, or an event without a context, goes to the active tab) and the event packets of actors addressed with `send_rdp_request` (`rdp.<type>`, e.g. `rdp.evaluationResult`) |
| `get_performance_metrics` | ✓ | partial | `perf` group; Chrome's metrics sorted by name, with the live `Documents`, `Nodes` and `JSEventListeners` of `Memory.getDOMCounters`; `collect_garbage: true` collects garbage first (`HeapProfiler.collectGarbage`), so reads after repeating an action show what it leaked; Firefox: `Nodes`, `Frames`, `Resources`, `TransferSize` from the Web Performance APIs (no Performance domain) and no garbage collection (WebDriver BiDi has none), plus notes |
| `profile_page_performance` | ✓ | partial | `perf` group; on Chrome a trace in which nothing loaded (no `action: "reload"`) gives the current page's FCP, LCP, DCL and Load from the Web Performance APIs, as Firefox does, with a note; `save_path` (Chrome only) writes the raw trace (`.json` or `.json.gz`, under the upload roots) for Chrome DevTools or Perfetto; `insights: true` adds what explains the numbers, read with the Web Performance APIs and the DOM (same JavaScript on both): the document's TTFB, server time and compression, the LCP element, its breakdown (TTFB, load delay, load, render delay) and image discovery (`lazy_loaded`, `fetch_priority`), Interaction to Next Paint (`inp`: duration, event, target and input/processing/presentation breakdown), layout-shift culprits, render-blocking requests, the slowest requests, the 5 longest animation frames observed in the profile window (`long_frames`: `duration_ms`, `blocking_ms`, `script_ms`, `render_ms`, `style_and_layout_ms`, and on Chrome 157+ `style_ms`, `layout_ms`, `forced_style_ms`; a part the browser does not report is left out, and the parts need not add up to `duration_ms`; a finding for a frame of 50 ms or more at least half spent on style and layout, unless `forced_reflows` already names them), the scripts of long animation frames (with `forced_style_and_layout_ms`), DOM size (`nodes`, `max_depth`, `widest_element`, `max_children`), oversized or unsized images, and third-party origins by duration and bytes (at most 5 each), plus `findings` from the web.dev and Lighthouse thresholds; on Chrome, `forced_reflows` from the trace (`Layout`/`UpdateLayoutTree` forced by a script, grouped by call site, a finding over 30 ms) and, with `action: "reload"`, `unused_code` (`unused_js_bytes`, `unused_css_bytes` and the 5 files with most unused bytes, from the `Profiler` precise coverage and `CSS` rule usage of the reload; a finding over 50 KB; without a reload it is `null`: code run before the recording would count as unused); Firefox: FCP, LCP, DCL and Load; no trace (`save_path` fails), so `total_blocking_time_ms` and `top_long_tasks` are `null`, and its insights have no layout shifts, render-blocking requests (Firefox 162 reports `renderBlockingStatus`, but calls a stylesheet and a synchronous script of the head non-blocking, which Chrome calls blocking, so it is not used), long frames, forced reflows or unused code (`null`, with notes) |
| `audit_page` | ✓ | ✓ | `perf` group; accessibility (images without alt, fields, buttons and links without a name, `html lang`, heading order, duplicate ids, broken `aria-labelledby`/`aria-describedby`, `tabindex` > 0, targets under 24×24 px too close to another, text contrast under WCAG AA), SEO (title, meta description, viewport, vague link text, uncrawlable links, canonical, `noindex`) and best practices (doctype and quirks mode, HTTPS, mixed content, distorted images, console errors); the same script on both browsers; an element under an `aria-hidden="true"` or `inert` ancestor is not checked, also across a shadow root or a slot (measured on both browsers with images and buttons in the shadow root of such a host, and slotted into such a part of a shadow root); each failing check lists its first 10 elements with a snapshot ref, a selector, its start tag and a detail (the contrast ratio, the size...), then the ids that passed or did not apply; `categories` narrows it; a text's background is what is painted under its middle, a layer that is not its ancestor too, and one in an open shadow root, under slotted text or under text in a shadow root (`tests/differential/contrast_matrix.py`: 12 places of the layer, on both browsers; its ancestors' alone for text scrolled out of view or under an element that takes no pointer events); not checked: text over an image, a video, a canvas, a background image or a gradient, iframes, closed shadow roots, response headers |
| `lighthouse_report` | ✓ | partial | `perf` group; a cold load of `url` (default: the tab's page, loaded again) from `about:blank` in Lighthouse's conditions: `device: "mobile"` (default: 412×823 at 1.75×, touch, CPU 4× slower, Slow 4G) or `"desktop"` (1350×940, no throttling), the cache bypassed, the user agent left alone, the tab's own emulation put back afterwards and the cache re-enabled (a note names any override Chrome refused to put back); `scores` 0-100 for `performance`, `accessibility`, `seo` and `best_practices` (`categories` narrows them) with Lighthouse's formula: its log-normal curves for FCP, LCP, TBT, CLS and Speed Index (from the trace's screenshots) with weights 10/25/30/25/10, and its audit weights for the `audit_page` checks plus `http-status-code` (1 for `viewport` and `mixed-content`, which it does not score, and 3 for `duplicate-id`, which flags any duplicate id; `document-title` and `image-alt` count in two categories; a check that did not apply is left out); `metrics` gives each value, score and the points it costs, `failed` each failing check with `points_lost` per category (costliest first) and its elements with snapshot refs, then `passed` and `not_applicable` ids, `insights` as `profile_page_performance` gives them (with the load's unused JS/CSS and forced reflows on Chrome), and notes; Chrome: about 5-15 s; Firefox: viewport and device pixel ratio only (no throttling, touch or trace), FCP and LCP from the Web Performance APIs, `performance` `null` with a note |
| `set_breakpoint` | ✓ | partial | `debug` group; `condition` pauses only when the expression is truthy; `log` makes a logpoint (its value goes to the console as `logpoint <url>:<line>: <value>`, and it never pauses; with `condition`, only when it holds), both as the breakpoint's condition; a `url` without a scheme (`app.js`, `js/app.js`) names the loaded script whose URL ends with it (several: refused, naming them); with none loaded, Chrome binds it to the first such script that loads (`urlRegex`) and Firefox refuses it; Firefox: by URL only (no `script_id` / `script_hash`), and it also binds in the scripts of the tab's dedicated and service workers and pauses them (`call_stack`, `evaluate_on_call_frame`, the steps and `resume` act on the paused worker; `pause_on_exceptions` covers them too); Chrome pauses no worker |
| `remove_breakpoint` | ✓ | ✓ | `debug` group |
| `resume` | ✓ | ✓ | always listed (a page can pause itself); on a page that is not paused: `The debugger was not paused: nothing to resume.` with `{paused: false}` |
| `step_over` | ✓ | ✓ | `debug` group |
| `step_into` | ✓ | ✓ | `debug` group; enters the call on the paused line (Chrome `Debugger.stepInto`, Firefox `resumeLimit: step`) |
| `step_out` | ✓ | ✓ | `debug` group; runs to the caller (Chrome `Debugger.stepOut`, Firefox `resumeLimit: finish`); `paused: false` when no caller stops, and then the page runs with nothing armed: the next script does not pause (measured on both browsers with `step_out` from a function a timer called, and `step_over` and `step_into` past its end, each also with another breakpoint set) |
| `call_stack` | ✓ | ✓ | `debug` group; the paused stack, innermost first (at most 50 frames): `index`, `function_name`, `url`, 0-based `line_number` and `column_number`, `reason` (`breakpoint`, `step`, `exception`...) and the `exception` thrown; Chrome also lists each paused frame's `scopes` (`index`, `type`: `local`, `closure`, `block`, `script`, `global`...; `name`) and `async_callers` (`setTimeout`, promises; recorded only while the tab is debugged); Firefox gives no scopes and no async callers |
| `pause_on_exceptions` | ✓ | partial | `debug` group; `state`: `none`, `uncaught` or `all`, per tab (Chrome `Debugger.setPauseOnExceptions`, Firefox thread configuration `pauseOnExceptions`); Chrome's `uncaught` also pauses on an unhandled promise rejection (reason `promise_rejection`), and its `all` on every rejection; Firefox pauses only where a value is thrown: `uncaught` on a throw nothing catches (in a `then` callback too, not inside an async function, whose promise takes it), `all` on every throw, and neither on a promise rejected without a throw (`Promise.reject()`, an executor's `reject()`), which Firefox's debugger has no pause for; its reply says so (measured on Chrome 158 and Firefox 162) |
| `evaluate_on_call_frame` | ✓ | ✓ | `debug` group; a value is returned as `evaluate_js` returns one (an object's JSON form, or its description), but a promise, which is not awaited; `frame_index` (from `call_stack`) evaluates in a caller's frame; past the stack it fails naming its size; on Chrome 156 or later `scope` evaluates in an enclosing scope of the frame (as `call_stack` numbers them) to read a variable an inner one hides, and past the chain it fails naming its scopes (an older Chrome, or one whose version could not be read, refuses it); Firefox refuses `scope` (its debugger evaluates in the innermost scope only) |
| `search_scripts` | ✓ | ✓ | `debug` group; a long line's preview is 100 characters on each side of the match; inline scripts and modules included, the server's own evaluations left out (an inline script the debugger no longer holds is found in the page's `<script>` elements, with `scriptId: null`, `lineInScript` and a note to reload before setting a breakpoint in it: Chrome releases one while its page sits in the back-forward cache, and on Firefox one that ran can be gone from the debugger too; on Firefox not while the tab is paused); `debug` answers `{scripts, errors}` as JSON; frames of another origin too (Chrome ids such as `2.17`); Firefox: the tab's workers' scripts too |
| `pause_on_load` | ✓ | ✗ | `debug` group; TODO on Firefox, see [Limitations and TODO](#limitations-and-todo) |
| `enable_proxy_auth` | ✓ | partial | needs `--proxy-server`; a request the proxy rejects twice is cancelled; enabled again without `tab_id` once another tab is active, it moves to that tab and stops pausing the first one's requests; untested on Firefox against a real proxy |
| `send_cdp_command` | ✓ | ✗ | `raw` group; raw Chrome DevTools Protocol; `params` is the JSON object's text (the object itself is taken too, as clients that do not check the schema send it); refuses `Network`/`Page`/`Runtime`/`Log`/`Debugger.disable` and `Browser.close`; `Fetch.enable` comes with a note |
| `send_bidi_command` | ✗ | ✓ | `raw` group; raw WebDriver BiDi; `params` as for `send_cdp_command`; refuses `session.new`, `session.end`, `browser.close` |
| `send_rdp_request` | ✗ | ✓ | `raw` group; raw Firefox RDP request to an actor (`thread`, `console`, `root` shortcuts); `params` as for `send_cdp_command`; the event packets that actor sends afterwards go to `get_custom_events` (at most 16 actors watched) |
| `webmcp_list_tools` | ✓ | ✗ | needs `--enable-webmcp`; WebMCP is a Chrome testing feature; every annotation Chrome reports is listed (`readOnly`, `consequential`, `untrustedContent`, `debugging`, `autosubmit`, newer ones as they are); compact JSON `{frameId, tools}` (`frameId` once when the tools share it), without empty `required` or false annotations |
| `webmcp_invoke_tool` | ✓ | ✗ | needs `--enable-webmcp`; `frameId` optional when one frame registers the tool; `input` optional (default `{}`), the JSON object's text or the object itself; waits `timeout_ms` (default 10 000, at most 60 000) for the answer, then says how to poll or cancel it; a tool answering in MCP shape (`{content, isError}`) gives its own text and image blocks, and its `isError` makes the reply an error; other output comes as JSON; the output of an `untrustedContent` tool comes with a note to treat it as data |
| `webmcp_get_invocation` | ✓ | ✗ | needs `--enable-webmcp`; a pending invocation whose page navigated away carries a `note` |
| `webmcp_list_invocations` | ✓ | ✗ | needs `--enable-webmcp`; `status` in any case |
| `webmcp_cancel_invocation` | ✓ | ✗ | needs `--enable-webmcp`; cancels a pending invocation (`WebMCP.cancelInvocation`); one Chrome no longer knows (its page is gone) is marked `Canceled` |

After `click_element`, `hover`, `drag`, `fill_input`, `fill_form` and
`press_key` the server waits for the page to settle before answering: until its DOM
stays unchanged for 50 ms (style changes, often animations, aside) and the
requests the action started finished, at most 1 s, on both browsers. A
response whose body all arrived counts as finished: Chrome never says one
the page does not read finished when it is not to be stored
(`Cache-Control: no-store`), and only its `Content-Length` tells; one of
those sent in chunks, without it, holds the wait to its 1 s on Chrome
(measured on Chrome 158; Firefox 162 settles in about 130 ms).
These actions share the instance's mouse and keyboard: sent at once, they
run one after another, in the order they came, each with its own wait. An
action nothing reacts to costs those 50 ms and keeps its reply; otherwise
the reply adds `The page reacted (the DOM changed, 1 request(s)) and settled
after 134 ms.`, or says the page was still changing after 1 s. A click that
navigates waits for the new page's requests. Use `wait_for` for anything
slower (a timer, a long request). An action that opened tabs (a
`target=_blank` link, `window.open`) says so: `The action opened tab tab-3
(https://…): call switch_tab with its tab_id to act in it.` An instance
tracks at most 16 tabs: one opened beyond that has no tab_id, and the action
says so (close tabs with `close_tab` to make room); the agent's tab stays in
front. One during which
a tab closed (a page calling `window.close()`) names it and the tab now
active. So
does one that downloaded a file (`The action downloaded data.csv (8 bytes) to …`),
opened a file chooser (`set its files with upload_file`; Chrome intercepts
file choosers, so none opens on screen) or changed the URL without loading
a page (`history.pushState`, a `#fragment`). One during which the page
raised uncaught errors or unhandled rejections (in the page, its frames or
its workers) counts them and quotes the first line of the three newest:
`The page raised 1 uncaught error(s) while the action ran: Uncaught
TypeError: cart is undefined (see get_console_logs).` They were raised
while the action ran, not necessarily by it (a timer's error in the same
second counts too), and the count is a lower bound: an error the browser
reports after the page settled is not in it (on Firefox, the debugger
port's copy of an error can come later, and a rejection may be quoted
without `(in promise)`). In a textarea or contenteditable, `fill_input`
types a newline as the Enter key.

The JavaScript debugger tools on Firefox need its debugger (RDP) port: on by
default for a launched Firefox, `--firefox-rdp-port` for an attached one. The
same port gives Firefox's WebSocket frames and the console messages BiDi does
not report (script errors with their file and line, cookie and security
warnings, CSS warnings, platform messages), in the same shapes as Chrome.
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
The Linux binaries require glibc >= 2.35 (Ubuntu 22.04+, Debian 12+, Fedora 36+).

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
- **Tabs.** `open_tab`, `list_tabs`, `switch_tab`, `close_tab`. Every tool
  takes `instance_id` and `tab_id`; without them it targets the default
  instance and its active tab. The active tab is the one the browser shows:
  `open_tab` makes its new tab active, `close_tab` brings the next one to
  the front, and after a page opens or closes a tab (a `target=_blank`
  link, a popup, `window.close()`) the active tab is brought back to the
  front. Once the last tab is closed, a tool says to open one, and
  `open_tab` does. On Chrome a tab whose page crashed is refused at once,
  naming `reload`. Background tabs are hidden to their pages (no
  `requestAnimationFrame`, throttled timers). An input action with the
  `tab_id` of a tab in the background acts there and leaves it in the
  background: on Chrome, which holds a mouse move for a page until it
  draws, the page is shown to itself while the action runs (it gets
  `visibilitychange` twice) and hidden again, once a dialog the action
  opened is closed; on Firefox it stays hidden
  and the action answers after about 1 s, its timers' wait
  (`background_matrix.py`, Chrome 158 and Firefox 162). An argument a tool does not have fails the
  call before anything runs (a `tabId` typo answers "did you mean
  `tab_id`?"), so a typo never falls back to the active tab.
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
  final URL. A network error (unknown host, refused connection...) fails with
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
  `{"value": {}, "description": "Navigator"}`). An invalid `Date` has no
  JSON form (`"description": "Invalid Date"` on Chrome; Firefox cannot
  hand one over, returned or thrown: the call fails saying so, and to
  return it as text or as a number). A revoked `Proxy`, which throws on
  any use, cannot be returned on either browser: Chrome reads its `then`
  as `await` does, and Firefox's serialiser fails on it, so the call fails
  with that `TypeError` (Firefox's says the value could not be handed
  over); inside a returned object or array, `JSON.stringify` throws on it,
  and the value is described with what it threw. A Map, a Set, a typed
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
  events are kept per tab, in bounded buffers. A tab's console buffer (last
  1000 messages) is cleared when the tab moves to another site (registrable
  domain from the Public Suffix List: `www.knot.kz` and `docs.knot.kz` are
  one site, `a.github.io` and `b.github.io` two) and kept across reloads and
  same-page navigations. `get_console_logs` answers
  `{"messages": [...], "total", "truncated", "notes"?}`: at most `limit`
  (default 200) of the most recent matching messages, oldest first; `clear`
  removes only the returned ones; a note says when a site change cleared
  messages. `get_custom_events` answers `{"events", "total", "truncated"}`
  the same way. On Chrome both log tools connect first, so on an attached
  browser the first call already sees the page's console messages (Chrome
  replays them; network requests sent before the connection are not
  captured, and the first `get_network_logs` reply of a tab whose web page
  loaded before it says so, whichever tool connected).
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
| `--port <PORT>` | none (launch) | without it the default instance launches a Chrome of its own on a free port (`list_instances` shows it); with it, it attaches to the Chrome already running on that port, or launches one there (a remote `--host`, or `--user-profile`, attach on 9222 when no port is given) | ignored (use `--firefox-port`) |
| `--max-instances <N>` | `8` | instance cap, the default instance included (its slot is held before its first use) | shared with Chrome |
| `--idle-timeout <MINUTES>` | `0` (never) | closes the browsers the server launched headless, on a fresh profile, once no tool call came for that long: minutes (`30`), or `90s`, `30m`, `2h`, at most 30 days (see [Idle timeout](#idle-timeout)) | same |
| `--enable-automation` | off | shows the automation infobar | ignored; `list_instances` shows a warning |
| `--user-profile` | off | your default profile (no `--user-data-dir`) | only with `--firefox-port` (attach to your running Firefox) |
| `--allow-cookie-import` | off | exposes `copy_cookies` | capability error |
| `--secrets <FILE>` | none | dotenv file (`NAME=value`, at least 4 characters per value) whose values every tool result and error shows as `<secret:NAME>`; `fill_input` and `fill_form` type the value of a `<secret:NAME>`. Whole values only (see [Scope of the convenience features](#scope-of-the-convenience-features) and [Security notes](#security-notes)) | same |
| `--tool-groups <GROUPS>` | none | lists the opt-in tool groups, comma separated: `debug`, `storage`, `files`, `raw`, `perf`, `emulation`, `network` or `all` (see [Tool groups](#tool-groups)) | same |
| `--upload-root <DIR>` | working + temp dir | directory `upload_file` may read files from and `save_pdf` may write PDFs to (repeatable; replaces the defaults) | same |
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
event of the browser: 30 000 requests at once to a route all settle. A
Chrome the server attaches to (`--port`) sees that second DevTools client.
Firefox allows one BiDi session, which its routes share with everything
else.

## Debugging JavaScript

The debugger tools are listed with `--tool-groups debug` (or `all`): add it
to the server's arguments in the MCP client configuration (`resume` is
always listed, so a page that paused itself can go on). Chrome and
Firefox take the same calls:

1. `navigate` to the page (or `open_tab`).
2. `search_scripts` with a needle to find the script URL and line.
3. `set_breakpoint` with `url` and `line_number` (0-based).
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
   at once naming the pause and do nothing: the page would handle their
   events only after `resume`. `evaluate_js` still answers
   while paused, in the page's global scope. A promise it returns cannot
   always settle meanwhile: Chrome reads a settled one and fails at once on
   a pending one; Firefox settles it when its microtasks can run. Code with
   a top-level `await` is the same: on Chrome it runs up to its first
   `await` and fails saying so, and the rest of it runs after `resume`.
6. `remove_breakpoint` with the id `set_breakpoint` returned.

Both browsers answer the same replies, with 0-based lines everywhere:

| Tool | Reply |
| --- | --- |
| `set_breakpoint` | `{"breakpoint_id": "bp-N", "url", "line_number", "column_number", "resolved", "condition"?, "log"?}`: where the browser bound it; `resolved` is false until a script with that URL loads, and the first line then says it is not bound yet |
| `remove_breakpoint` | `{"removed": "bp-N"}`; an unknown id fails listing the tab's ids |
| `step_over`, `step_into`, `step_out`, `resume` | `{"paused", "location": {"url", "script_id"?, "line_number", "column_number"} \| null}`: where the thread stopped next (`script_id` on Chrome, for `set_breakpoint`) (`step_over` waits up to 2 s; `resume` reports a pause only if one follows within 250 ms) |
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
page's URL), and needs the script loaded; the debugger needs the RDP port.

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

Six things this server does go beyond passing the agent's request to the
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
  when the browser refuses the response (`list_routes` then shows the
  browser's error); removing a route lets through what it held.
  `get_network_logs` shows what the browser reported. Not promised: a
  request the page starts while a route is being added or removed may or
  may not be matched.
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
  announces a worker), never by a message's text alone. A console call
  has the text Chrome's console gives it: made without arguments,
  `console.trace()`, `console.assert(false)`, `console.group()` and
  `console.groupCollapsed()` read `console.trace` and so on, and one that
  prints nothing (`console.log()`, `console.table()`) is no message and is
  not listed (Chrome reports none); `console.log('')` is listed with the
  empty text it logged. Not promised:
  - the same words on both browsers. Each words its own messages
    (`Uncaught str` and `uncaught exception: str`, a `TypeError`'s text,
    the names in a stack), and only Chrome gives an error's `cause`
    chain. The feature matrix states the differences known;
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
version and a reproduction. Severity:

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

A page request a tool leaves pending is a bug, but not a hang of the
server while every tool still answers: rate it by how often an agent meets
it. For the six convenience features, what is outside their stated
[scope](#scope-of-the-convenience-features) is not a bug. For
`evaluate_js` and `evaluate_on_call_frame`, an error the agent's code
raises is the agent's: the call failing with it is the answer, whatever
the message says or where it places the error. For the console,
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
- `lighthouse_report` is partial on Firefox: WebDriver BiDi has no CPU or
  network throttling, touch emulation or trace, so the load runs at full
  speed, FCP and LCP come from the Web Performance APIs, TBT, CLS and Speed
  Index are `null` and performance has no score (the other three categories
  are scored). On both browsers it is Lighthouse-style, not Lighthouse:
  throttling is applied (Lighthouse simulates it by default), TBT runs to
  the end of the trace instead of Time to Interactive, and the other
  categories weigh the `audit_page` checks, fewer than Lighthouse's audits.
- Firefox WebSocket frames and page errors need the Firefox debugger port
  (WebDriver BiDi has no WebSocket frame events); binary frames are reported
  as Firefox gives them, not base64 as on Chrome.
- `webmcp_list_tools`, `webmcp_invoke_tool`, `webmcp_get_invocation`,
  `webmcp_list_invocations` and `webmcp_cancel_invocation` are Chrome only
  (a Chrome testing feature).
- `record_video` is Chrome only (156 or later): WebDriver BiDi has no video
  recording.
- `send_cdp_command` is Chrome only; `send_bidi_command` and
  `send_rdp_request` are Firefox only.
- Cookie import (`--allow-cookie-import`) and launch presets (`features`) are
  Chrome only.
- Firefox breakpoints are set by URL only.
- `--local` checks the URLs the server navigates to and the known navigation
  methods of the raw tools. `navigate` (also `history` back or forward),
  `open_tab`, `reload` and `lighthouse_report` also check where the tab
  ended: on a network address that is not local (after a redirect, say)
  they fail naming its origin, and the tab goes back to `about:blank` (the
  error says if that failed), also when that page opened a dialog while
  loading or right after (the dialog is dismissed first) or paused in the
  debugger (the pause is resumed first; Chrome also ends the paused
  script). The browser follows a redirect before the server sees it, so
  that request was already sent.
  `lighthouse_report` without `url` refuses a current page that is not
  local before loading it. The raw tools and the `enable_proxy_auth`
  pre-warm page are checked only before they start; the reloads of
  `profile_page_performance` and `pause_on_load` are not checked.
  JavaScript running in the page can still navigate anywhere, and the
  page's own requests (images, scripts, `fetch`) are not restricted.
- Firefox: after a lost connection a launched Firefox gets a new session on
  the next tool call; an attached Firefox keeps its orphan session, so
  restart that Firefox.
- Firefox debugger: tabs are mapped to the debugger through Firefox's Remote
  Agent (verified on Firefox 157 to 159); a Firefox without it answers the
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
oracle (`fuzz_tla.py`: evaluate_js with top-level `await` against the
page's own `eval` of thousands of generated statements; `--sample 0` runs
all of them), and `ws_matrix.py`: a WebSocket of the document, a same- or
cross-origin iframe, a nested iframe, a worker and a popup, ended by the
page, the server, a dropped connection, a navigation, a reload, a removal
or `terminate()`, or refused, unanswered or dropped at the handshake,
must get exactly one close line in `get_network_logs`, and
`target_matrix.py`: a console message and an uncaught error with its
stack, each also from a script the code imported, a thrown value that is
not an error, the same error thrown 30 times at once (each listed, oldest
first), an unhandled rejection whose reason is null, a message logged
while the page loads right after the tab moved to another site, a
request, a redirect hop, a mocked request and one a route fails, in the
document, a same- or cross-origin iframe, a nested iframe, a worker, a
worker that worker started, a worker that started one, a worker of a
cross-origin iframe, a popup and the tab's service worker must each reach
the tab's tools exactly once, and each must see what `emulate` set (user
agent, time zone, locale; a window's position) and `set_offline` (a cell a
browser reports to no protocol the server reads, or one it does not apply
what the server sets to, is skipped, saying why), and
`outcome_matrix.py`: a request answered with a status, redirected, aborted
by the page, refused, to an unknown host or an unsafe port, blocked by
CORS, or canceled by the page after its answer (a closed `EventSource`)
must be listed once, saying how it ended, and each kind of request (the
document of an iframe, an `<object>` or an `<embed>`, a script, a
stylesheet, an image, a font, a media file, a fetch, an XHR, a worker, a
shared worker, an `EventSource`, a beacon) with its answer and the type
Chrome names it by, and
`wait_text_matrix.py`: a text shown in the page, in an element of an
open shadow root, as a text node of a root, of a nested root, of a root
in a same-origin iframe, slotted, or in an iframe must be seen by
`wait_for`, and one hidden in the page, in a hidden host or in a hidden
element of a root must not be, and
`route_type_matrix.py`: a `mock_route` narrowed to a kind of request
(`Image`, `Script`, `Fetch` or `XHR`) must fail the loads of that kind
alone, counting each, let another kind fall through to an older route,
and refuse a kind that is not offered, and
`cascade_matrix.py`: each way the cascade orders two declarations
(specificity, a later layer, unlayered rules over a layer, `!important`
in an earlier layer, in a layer over unlayered rules, in a nested or an
anonymous layer, over the `style` attribute and in it, two declarations
in one rule) must leave exactly one not marked `overridden` by
`get_css_styles`: the one whose value the browser computed, and
`dialog_matrix.py`: each input action whose handler opens a dialog
(`click_element` by selector and by point, `hover` likewise, a click on
an element whose hover handler opens it, `press_key`, `fill_input` on a
`<select>`, a date, a field emptied and a text typed, `fill_form` at its
last field and before others, `drag`'s drop), on the tab in front and on
a tab in the background, must answer within 2 s naming the dialog,
succeed when its effect happened and fail saying what was not done, and
leave a background page hidden once the dialog is closed, and
`body_matrix.py`: a POST made on a page, read by its id on the page,
after a navigation on the same site, to another site and after two, must
give its request body, and its response body or, on Chrome after a
navigation, why it is missing, and
`value_matrix.py`: each kind of value `evaluate_js` can return (plain
objects, arrays, a `Date`, a `Proxy`, class instances, objects with a
`toJSON`, boxed primitives, DOM objects, lists of nodes, arrays and
objects nested 150 and 500 levels deep, a `Map`, a cycle and the values
without a JSON form) must have the `value` the page's own
`JSON.stringify` gives, or be described, with the same reply on both
browsers, from `evaluate_js` and, with `--paused`, from
`evaluate_on_call_frame` in a frame of a paused page (a revoked `Proxy`
inside an object, an array, a Map or a Set, an Error, a Map, a Set or a
typed array whose own getter throws, and a lone surrogate, returned
alone or inside an object or a Map), and `navigation_matrix.py`: each way a tab gets its document
(a URL, a redirect, a reload, a move back or forward, to another document
or within the same one, or from the error page of a navigation that
failed, a page holding an `<object>`) must answer the
status the server gave it, with the note from 400 up, a move or a reload
onto a navigation that fails again must fail as it, and each way of
reaching a page that asks for HTTP authentication (a URL, a reload, a
move back or forward) must fail naming it, while a 401 whose challenges
ask for no login (`Bearer`, `Negotiate`) is a page with its status, and
`eval_navigation_matrix.py`: each way the code of `evaluate_js` navigates
the page while it awaits (a form's `submit()`, GET and POST, with and
without `timeout_ms`, `location.href`, a reload) must fail saying so and
run once, and a frame's navigation or a `pushState` must not count, and
`console_matrix.py`: each console method, called with and without
arguments, must be listed with the text Chrome's console gives it, or not
at all when it prints nothing, and
`pipelined_matrix.py`: calls sent at once to `emulate`, `set_offline`,
`mock_route`, `remove_route`, `open_tab`, `close_tab` and `cookies` must
each answer and each hold, `close_tab` calls sent at once for one tab
must close it once (one success, the others fail), and clicks and keys
sent at once must each reach the page, and an `evaluate_js` awaiting past 10 s must get its
value while quick ones sent with it end, and `inert_matrix.py`: `snapshot` must list a button
exactly when the browser lets it (and each `<iframe>` it is in) take the
focus, wherever a modal `<dialog>` or `inert` makes it inert (the
document, an open shadow root, a nested one, a slot, a same-origin
iframe, the `<iframe>` itself, the body, the root element, a `selector`
scope), and `leave_matrix.py`: a page with a `beforeunload` handler,
left by `navigate`, `reload`, a `history` move back or forward, or by its
own link, form, `location.href` or `history.back()`, must stop at the
dialog, and `handle_dialog` accepting it must name the URL the tab
reached, and `contrast_matrix.py`: `audit_page` must name as a text's
background the colour of the layer painted under it, wherever that layer
is (an ancestor, a sibling, the shadow root the text is slotted into, a
nested one, the host, the light tree or an outer shadow root under text
in a shadow root, a translucent layer over another), and
`frame_point_matrix.py`: `click_element` at a point over a frame of
another origin must reach the frame's button at the point in the frame's
viewport, wherever the frame is (with a border and padding, in a shadow
root, a nested one or slotted, scaled or rotated, under a scaled ancestor,
scrolled, inside a same-origin frame or one of another origin, under a
layer without pointer events), and the top document for a point on its
border, and `headers.py`:
credential request, response and cookie headers are hidden and standard
ones shown, by default and in one request's details, and `secrets.py`:
a secret the page writes through its encoders into 34 places a tool reads
(values, errors, the console, the DOM, the snapshot, requests, storage,
the tab's URL) shows in no reply. `make regressions`
runs the reproduction scripts of the closed GitHub issues, saved in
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
