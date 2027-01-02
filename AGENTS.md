# AGENTS.md — conventions for browser-control-mcp

Rules for autonomous agents working in this repository. Specs and phase plans
(`docs/specs/`, gitignored) are local-only working documents provided by the
human; they are never committed and may be absent in a fresh clone. This file
is the standing contract.

## What this project is

An MCP server, written in Rust, that lets an LLM agent **control and debug**
real browsers: Chrome/Chromium over the Chrome DevTools Protocol, and Firefox
over WebDriver BiDi plus the Firefox Remote Debugging Protocol for the
JavaScript debugger. Its differentiator is runtime JavaScript debugging
(breakpoints, pause on load, call frames, evaluation in a paused frame,
stepping, script search) on both browsers. It is the successor of
`chrome-debug-mcp` and started from a copy of its code (not its history).

Browser lifecycle and protocol clients live in sibling crates:
`cdp-browser-lite` → `cdp-lite` (Chrome) and `bidi-browser-lite` →
`bidi-lite` (Firefox). This repo owns the browser capability model
(`BrowserKind`, `Capabilities`, `Capability`, `BackendError` in
`src/backend/mod.rs`), the Chrome handlers (`src/handler/`), the Firefox
implementation (`src/backend/bidi/`), and the MCP tool table
(`src/handler/registry.rs`). Do not translate CDP into BiDi: each browser
implementation uses its own protocol.

## Ground rules

1. **Write only inside this repository** (plus the E2E profile homes used by
   `tests/firefox.sh` and `tests/chrome.sh`: `~/snap/firefox/common/browser-control-mcp/`
   with snap Firefox, `~/.local/share/browser-control-mcp/e2e/` otherwise, or
   `$BROWSER_CONTROL_MCP_E2E_HOME`). Never write into sibling checkouts
   (`../cdp-lite`, `../cdp-browser-lite`, `../bidi-lite`, `../bidi-browser-lite`,
   `../chrome-control-mcp`); write needed changes down as requests for the human.
2. **Rust:** edition 2024, `rust-version = "1.98"`; **no `unsafe`** (denied);
   **no `#[allow]`** (`allow_attributes` is a warning and warnings are
   errors); `#[expect(..., reason = "...")]` only as a last resort and reported
   to the human. Fix clippy/dupes findings by refactoring, never by silencing.
   Never loosen `clippy.toml` or `dupes.toml`; only tighten them, recording the
   measured curve.
3. All code, comments, docs, README and CHANGELOG in **English**.
4. **Cross-platform** (Linux, macOS, Windows): no shelling out and no
   OS-specific paths in `src/`; browser launching lives in the lifecycle
   crates. `cfg(unix)` only for SIGTERM handling. Shell scripts live only in
   `tests/` and are not part of `make check`.
5. **Server hygiene:** no `unwrap`/`expect`/`panic!` outside tests (a panic
   kills the agent's session); typed errors (`BackendError`, `ManagerError`,
   and the SDK's `CallToolError`, what a tool fails with); every public item
   has `///` docs explaining the *why*; tool errors are clear messages, never
   a panic or a silent empty result.
6. **Secrets never reach logs.** Logs (tracing, stderr) carry tool names,
   instance/tab ids, protocol method names, actors, types, sizes and counts —
   never params, payloads, results, header values, cookies, `Args` or URLs
   with queries. Proxy passwords travel in `continueWithAuth`; tests assert
   they never appear in captured logs.
7. **Tests:** BDD scenarios from the specs become Rust tests inside the module
   they test (`#[cfg(test)] mod tests`), snake_case after the behaviour, with
   a `/// <ID>: <scenario>` doc line and `// Given`, `// When`, `// Then`
   comments. TDD: the failing test first (it must compile and fail for the
   expected reason). **Hermetic gate:** tests never start a browser, never
   touch the network and only bind `127.0.0.1:0` (the lifecycle crates'
   in-process mocks, `MockDevTools` and `MockFirefox`). Real traffic is
   captured once into `tests/fixtures/` (origins in
   `tests/fixtures/SOURCES.md`) and loaded with `include_str!`. Real-browser
   tests are `#[ignore]`d.
8. After every task `make check` must be green before committing, and the
   commit is conditioned on it (`make check && git add <files> && git commit`).
   User-visible change → `CHANGELOG.md` `[Unreleased]` in the same commit;
   a change of a tool's contract → `README.md`, a case observed →
   `docs/BEHAVIOUR.md`, in the same commit (rule 14); a change of the
   README's scope or of its "Reporting issues" → `docs/TESTER-BRIEF.md` too.
   Commits:
   `phaseN(FN.x): <summary>`, one per task.
9. If a spec is wrong about a protocol, an API or a path: fix the spec first,
   then the test, then the code, and log the deviation in the roadmap.
10. Git identity: `raultov <raultov@users.noreply.github.com>` (local config).
    No other e-mail in commits, files or metadata (`Cargo.toml` authors use
    `raultov@protonmail.com`).
11. Never commit `target/`, `.idea/`, `.knot/`, `docs/specs/`, `PROMPT.md` or
    scratch. Stage files explicitly (no `git add -A` / `.`). Push, merge, tag,
    `cargo publish`, npm publish or registry submissions only when the human
    explicitly asks; never push to `master`/`main` unprompted.
12. Use the knot MCP tools (`search_hybrid_context`, `find_callers`,
    `explore_file`) when reading indexed code (the sibling crates).
13. **Issue families.** The second issue of a family (the same mechanism,
    or the same kind of target or state) changes the mechanism or adds the
    matrix that covers the family (`tests/differential/`): no third patch
    to the same spot. The top-level-await parser, the header allowlist and
    the target matrix each ended a family that patches had not.
14. **A fix does not write in the README.** The README is the contract:
    what each tool does for an ordinary call, and its limits. A fix adds a
    sentence to it only when it changes that; what was measured (the
    browser, the case, the numbers) and each edge case go to
    `docs/BEHAVIOUR.md`, under the tool, and to the CHANGELOG. The
    automated tester reads every README sentence as a promise: of the 43
    bugs of #264 to #314, 27 quoted one, and 15 of the 20 sentences traced
    had been added by an earlier fix. A limit is written as a limit
    ("at most", "not promised"), never as "every", "never" or "on both
    browsers" unless a matrix holds its cell on both.
15. **What waits for a browser runs at once.** Most of the time an issue
    takes goes to checks and probes that wait for a browser (two thirds of
    2026-12-29, half of the 30th), so never one browser, version or round
    after another: `tests/differential/run.py` runs matrices and
    `tests/differential/probe.py` a function of yours on both browsers, on
    each `--bin` and `--repeat` times at once. Between fixes run the cells
    the change touches (`--only`), and reproduce the issues of a batch
    together (`tests/regressions/fetch.py --issue N`, then `run.py --issue N`).
16. **Review first, then one `make e2e`.** The full `make e2e` and
    `make regressions` run once, on the code that the review of the batch
    leaves: on 2026-12-30 three of five full runs were lost to what a review
    running beside them changed. `make e2e` uses a copy of the tree: go on
    with the next task while it runs; `target/e2e.log` holds its output so
    far.
17. **The published issues are a batch.** Asked to resolve them, follow
    [docs/RESOLVING-ISSUES.md](docs/RESOLVING-ISSUES.md), by which 15 took 5.2
    hours instead of 15: read them all before you fix one, fix together those
    that share a mechanism, close them at once, then the review, then one
    whole run. After a batch, correct there what went another way.

## Architecture

- **One tool list, many instances.** `src/handler/registry.rs` holds one tool
  table; each tool resolves the instance (`instance_id`, default `default`)
  and tab (`tab_id`, default active), checks the `Capability` it needs against
  the instance's `Capabilities`, then calls the handler for that instance's
  `BrowserKind`.
- **Shared backend types** (`src/backend/mod.rs`): exports `BrowserKind`,
  `Capabilities`, `Capability`, and `BackendError`. A missing capability
  returns an error that names the tool and the browser; nothing is sent to the
  browser.
- **An instance never changes browser.** Chrome instances run through the CDP
  handlers in `src/handler/cdp_domains/` and `src/handler/chrome_instance/`;
  Firefox instances run through `src/backend/bidi/` (one shared BiDi session,
  events routed by context id; debugger over RDP).
- **Firefox sessions are single and outlive their socket.** Every shutdown
  path (`close_instance`, `stop_browser`, stdin EOF, Ctrl-C, SIGTERM) ends
  them (`src/handler/shutdown.rs`).
- **Ids are MCP-level:** instances `default`/label/`<browser>-N`; tabs
  `tab-N` mapped to CDP target ids or BiDi context ids.
- **Bounded state:** every observation buffer has a cap; every spawned task
  is owned by a `ListenerHandles` (abort on drop) and never holds a strong
  reference to its owner.
- **The page's timers are not the server's clock.** A hidden page (a tab
  in the background) gets its timers and frames at 1 s wake-ups: a wait
  that ran in the page (a snippet's `setTimeout`) made every input action
  on a Firefox tab in the background take 1 s, and Chrome holds a mouse
  move until the page's next frame. A snippet starts what it watches and
  the server reads it (`settle::WATCH`, `settle::READ`); on Chrome an
  input action on a hidden page also has it drawn
  (`cdp_domains::input::background`). `background_matrix.py` holds both.
- **Held requests are answered without waiting.** A task that answers what
  a browser holds (paused or blocked requests, proxy challenges) queues
  each answer with `Answering` (`handler/cdp_domains/event_pump.rs`) and
  reads on: its event channel is shared with every other event of the
  connection, and a task that waited for each answer fell behind a burst
  and left the requests of the events it lost held for ever. On Chrome
  `Fetch` also runs in sessions of its own over a second browser
  connection (`mock_route::fetch_session`), whose events are only its own;
  a session whose handler stops gets `Fetch` disabled first. The one that
  closes the logins nobody sees (`fetch::unseen_logins`) stands aside
  enabled for no request instead: Chrome asks a session it disabled no more
  for the documents open then (#409).
- **A call puts back what it changed, dialog or not.** A dialog can open
  between any two commands of a call, and Chrome runs nothing of the page
  until it closes: what a tool changes for a moment (a page shown for an
  input, #305, the scroll of a capture, #423) is then put back by a command
  it queues (`CdpTarget::queue_raw_command`), or the page keeps it. A tool
  that changes the page for a moment adds its cell to
  `tests/differential/dialog_matrix.py` in the same commit.
- **A page being left answers nothing (Chrome).** From when a tab, or a
  frame of another origin, leaves for a server until that answers, Chrome
  holds what is asked of the page and runs it in the page that comes (#442).
  So `CdpTarget` asks first whether the page answers (`page_answers`), for the
  commands that `page/leaving.rs` says are held: a tool sends its own through
  a `CdpTarget`, never to the `Tab`, with `put` for what the tab's next page
  has too and for what it puts back, and `queue_raw_command` for a release. A
  tool adds its cell to `tests/differential/held_matrix.py` in the same
  commit.
- **A clear removes what it returned.** Whatever the filters, the next
  `get_network_logs` lists what the one before a `clear` listed, less
  what the `clear` returned (#337: a socket's close returned with
  `ws_direction_filter` was listed again). A filter, or a kind of entry
  the tool lists, adds its cell to `tests/differential/clear_matrix.py`
  in the same commit.
- **A full log says what it left out.** What a cap drops of a log that a tool
  lists is counted, and the reply tells it (`util::bounded::left_out`) until a
  `clear` did: unsaid, the list read as all there was (#467 to #469). What is
  in use goes last: an error, an open socket, a download in progress, a script
  with a URL. And what a reply tells of a page (its status, an issue's elements)
  does not hang on an entry that a full log may have dropped. A log that a tool
  lists, or what its caller needs of it, adds its cell to
  `tests/differential/cap_matrix.py` in the same commit.
- **Calls sent at once.** A tool that keeps state for a tab adds a case to
  `tests/differential/pipelined_matrix.py`: calls sent at once each answer,
  and those setting different things all hold. The SDK runs each request
  in a task of its own, in no set order: an order the calls must keep is
  noted as the transport reads them (`ordered_stdio.rs`, `handler::arrivals`
  for the input actions, #324).
- **What a browser keeps by context is the tab's.** An isolated tab
  (`open_tab` with `isolated`, #384) is in a browser context of its own
  (`TabEntry::context`, `FirefoxTab::user_context`), and a command that
  acts on the browser (`Browser.*`, `Storage.*`, `permissions.*`) means the
  default one unless it names another: `cookies` with `domain` listed the
  normal tabs' cookies. A tool that sends one names the tab's context
  (`BrowserSession::context_of`), or asks in the tab's own session, and adds
  its cell to `tests/differential/isolation_matrix.py` in the same commit.
- **A page has one session of the server's (Chrome).** As another one ends,
  Chrome puts the page's `media` back as if nobody emulated it, and as one lasts
  it does at the next page: so what a call turns on, as `CSS`, goes on in the
  tab's own session, for one call at a time (`CdpTarget::styles_turn`), never in
  a session of the call's (it took `media: "print"` from the page after the first
  fix of #443). `Fetch` alone has its own, with that limit in
  `docs/BEHAVIOUR.md`. A tool adds its row to `TOOLS` of
  `tests/differential/emulate_matrix.py` in the same commit.
- **One event, several feeds.** A browser reports one console message or
  request over several feeds (a CDP session per frame and worker, a parent's
  copy of its worker's messages; BiDi and the RDP watcher). A buffer lists it
  once, from the target it happened in, in the order of the browser's
  timestamps (`handler/cdp_domains/log/mod.rs` states the rules). A new feed,
  or a new kind of target, says how its copies are told: by what the browser
  states of them (an id, a missing value, a stamp both copies carry), never
  by a message's text alone, a time window or a lookback. It adds its owner
  or feature to `tests/differential/target_matrix.py` (or `ws_matrix.py`,
  or `outcome_matrix.py` for a way a request ends or a kind of request) in
  the same commit: a bug of this family is a missing cell.
- **The page's tree is walked with `util::js::COMPOSED`.** A snippet that
  goes through shadow roots, slots or the hit test uses its helpers
  (`rootsIn`, `openRoots`, `flatChildren`, `flatParent`, `deepestAt`),
  never a walk of its own: each tool had its own, and each its own bug
  (#267, #286, #290, #291, #311). It compares tags through `tagOf` (#414)
  and skips what a shown element hides of its contents through
  `shownChildren` (#408; a box or a `Range` does not tell). A tool that
  reads the tree, or a new place in it, adds its column or row to
  `tests/differential/tree_matrix.py` in the same commit.
- **A form is read past its fields (Chrome).** A field takes the place of its
  form's property of its name (`<input name=childNodes>`, #410, #462), in the
  server's world too. No snippet minds it: as each goes out,
  `util::past_fields` has it read a form's property where the browser keeps it,
  so a snippet goes out through `own_world::outgoing` alone, and is written
  as `x.name`: `x[name]`, `const { name } = x` and what is in an expression with
  `?.` are not seen. Firefox's sandbox needs none of it. What is written to run
  among the page's scripts is sent as it is, and reads with `native` what may be a
  form, as an element's parent may. A tool that reads elements adds
  its cell to `tests/differential/form_names_matrix.py` in the same commit.
- **A snippet runs apart from the page's scripts.** Every snippet of the
  server's runs in a world of its own (`util::js::WORLD`: an isolated world on
  Chrome, a sandbox on Firefox): among the page's scripts a `class Map` or a
  `let scrollY` of theirs broke most tools (#443). On Chrome it goes through
  `snippet_value` and its siblings (`CdpTarget::evaluate_own`), never a
  `Runtime.evaluate` of the tool's; on Firefox through `page::evaluate`. What
  one keeps for the next is seen in that world alone, so both run there.
  `page_value` and `page::evaluate_in_page` are for the agent's code and for
  what only the page's scripts can tell: a property they set on an element, a
  getter of a custom element's class (`outline::given`, told to the outline by
  the places of the elements, as two worlds share none); each adds its row to
  `tests/differential/given_matrix.py` in the same commit. On Chrome the world is
  asked for before each snippet and never kept, as each renderer process counts
  its own ids, and in a frame of another origin in the session that watches it,
  as Chrome 120 has a world per session (`cdp_domains/own_world.rs`). What reads
  among the page's scripts names no global of theirs (#459): it declares what it
  needs with `util::js::builtins!`, and `assert_names_no_global` holds it.
- **Nothing of the server's pauses the page.** `pause_on_exceptions` is for the
  page's code and the agent's (#460). On Chrome a snippet has the URL the debugger
  passes over (`own_world::named`, given by what runs one), and what reads something
  among the page's scripts is `silent` (`handler::page_read`); what acts there is
  not, as Chrome then lists none of the errors it leads to. Firefox pauses at both:
  `bidi/pauses.rs` resumes what was thrown to a read, which it knows by the name of one
  of the server's functions in the stack the page tells (`READER`, `ASKER`), so a new
  way to read the page's own code has such a name, and is told there. A breakpoint is
  the agent's, and holds the page whoever runs that code: a tool that reads it ends as
  the page pauses, and says where (`unless_paused`, `CdpTarget::reading`), and one that
  acts after such a read asks first whether it paused the page (#463). A tool adds its
  cell to `tests/differential/exception_matrix.py` in the same commit.
- **A blocked page is sent no input.** Both browsers drop an input for a page that
  a dialog, or a pause, blocks, and answer as if it were done (#463: a click was told
  as made). So a tool sends its own through `gesture::sent` and its siblings on
  Chrome, and `OnTab::input` on Firefox: they send none to such a page, and say that it
  missed it (`Interruption::Missed`, an error of the tool's by `gesture::unless_missed`).
  What is left on Chrome of an action that the page got a part of is owed to it, and sent as
  it runs again (`gesture::pay`); an action that is stopped leaves no button, key or drag
  held. How much it got of what was on its way is the page's to say (`util::js::inputs_got`,
  by the windows it shows: a page that the action led to got none of it, and one being left
  is not asked). Which of the two messages comes first, the answer or the word of what blocks
  the page, told it on an idle machine and not on a loaded one (`docs/BEHAVIOUR.md`, "A page
  that cannot answer"). A tool that sends an input, or a moment at which the page may block,
  adds its cell to `tests/differential/blocked_input_matrix.py` in the same commit.
- **Each thread of a tab pauses by itself.** Its page, each frame of another origin and, on
  Firefox, each worker: the tab keeps the pause of each (`EarlierPause` in
  `debugger/frames.rs`, `Pauses` in `bidi/debugger.rs`), the tools act on the last one, and
  what ends one ends that one alone. So what asks for a pause says whose: of what the call
  acts in (`paused_here`), of the thread that is stepped (`stopped_again`), or any; and a
  step has its own thread alone stop (`Stepping`, on Chrome). A tab
  that kept one forgot the others, and its page stayed stopped for good (#463). A thread
  that may pause adds its `both` and `within` cells to
  `tests/differential/blocked_input_matrix.py` in the same commit.
- **A pause may have come before the call listened (Chrome).** An event tells a pause only
  to who was subscribed: one of just before is in the tab's state alone, and Chrome settles
  no promise meanwhile (#466: `evaluate_js` waited for all its time). So what waits for the
  page's code is raced against that state too (`CdpTarget::unless_blocked`), and the error of a
  wait that timed out names the pause that held it, on both browsers. A tool that waits for
  the page adds its cell to `waits/` of `tests/differential/pause_matrix.py` in the same
  commit.
- **A document is read through `util::js::NATIVE`.** An element named like
  a property of `document` takes its place (`<img name=body>`, #426), as a
  field takes its form's (#410): a snippet reads a document, and what may
  be one (a root, a scope), with `native(node, name)`, and a node's window
  with `viewOf(node)`, which ask the prototypes. The unit test
  `documents_are_read_through_native` finds a snippet that does not. A tool
  that runs a snippet in the page adds its cell to
  `tests/differential/document_names_matrix.py`, whose pages have both elements
  and scripts that take the browser's names, in the same commit.
- **An element is scrolled to with `util::js::INTO_VIEW`.** A snippet calls
  `intoView(el, how)`, never `scrollIntoView`: on a page that snaps Firefox
  moves twice for it, and what is measured in between is of a place the page
  leaves (#439). The unit test `elements_are_scrolled_into_view_in_one_place`
  finds a snippet that does not. A tool that scrolls to an element, or a way
  a page snaps, adds its column or row to
  `tests/differential/snap_matrix.py` in the same commit.
- **No reply nests with the page.** The protocol clients read a message up
  to 320 levels of JSON deep: past that a command fails
  (`UnreadableReply`) and an event is lost, and Chrome refuses a reply over
  some 300. A command that describes a tree (`DOM.describeNode` or
  `DOM.getDocument` with a depth of -1) passes that on a page some 150
  levels deep: ask for a flat form (`DOMSnapshot.captureSnapshot`), or for
  the value as text. `tests/differential/deep_message_matrix.py` holds what
  the raw tools get.
- **Disabled is the browser's.** A snippet asks `matches(':disabled')`,
  never the `disabled` property alone, which misses a control its
  `<fieldset>` disables (#364). A tool that looks at it adds its check to
  `tests/differential/disabled_matrix.py` in the same commit.
- **A referenced name is the browser's.** What `aria-labelledby` and
  `aria-describedby` name is walked as the accessible-name computation
  walks it (`textAlternative` in `util/outline.rs`), not read from
  `innerText` (#322, #326). A way of naming adds its cell to
  `tests/differential/name_matrix.py`, whose oracle is the browser's
  accessibility tree, in the same commit; a role told by where the
  element is (a `<header>` in a section, #338) adds its cell to
  `tests/differential/role_matrix.py`, whose oracle is the same.
- **The current document is the one shown.** `audit_page` counts the
  errors a document logged since it was shown: on Chrome from when its
  contexts are cleared (a restored page logs before its commit), on
  Firefox from the top-level document its watcher announces (a restored
  page commits nothing), #323, #327. `current_navigation_only` lists
  the requests since it was shown: a navigation that shows no document
  (a 204, a download) leaves the page current (#356). A way of getting a
  document, or of keeping it, adds its cell to
  `tests/differential/document_matrix.py` in the same commit.
- **A navigation's reply is of one document.** Its URL, its HTTP status and
  its ids are read from what the tab told of the document it shows
  (`cdp_domains/page/documents.rs`, `backend/bidi/documents.rs`), never
  from two questions, nor the status by the navigation the call started: a
  page goes on to another by script, and Firefox asks for the other under
  the page's own navigation (#425). Nor is Firefox's answer the page's
  `load`: it comes at the page's own `pushState`, and as a script goes on
  to another page, which is then waited for (`Documents::finished`); and at
  the `replaceState` of the page left, before the call's own has started
  (`Documents::note_early`). A way
  of getting a document, or of leaving it, adds its cell to
  `tests/differential/navigation_matrix.py` in the same commit.
- **`--local` holds between calls.** A page a call loaded may go on to one
  that is not local after the reply (#432): with `--local` each call on the
  tab asks where it is, before and after it runs, and sends it back
  (`handler/stay_local.rs`). It asks and does not watch: a task that sent
  the tab back would cancel the agent's next navigation. A tool that loads a
  page joins `LOADS` there, and one that leads the page as a person does
  joins `is_input`, and calls `stay_local::acts` as it does it (`Input.*`
  and `input.performActions` do): one that failed before led nowhere. A way
  a page may go on adds its cell to `local/` of
  `tests/differential/navigation_matrix.py`, all in the same commit.
- **Firefox `get_issues` is under observation.** Firefox has no issues
  feed: the tool reads its security and deprecation console messages as
  issues, in a buffer of its own next to the console's, and three issues
  came of keeping the two apart (#288, #292, #300). The next issue of
  that family is not patched: the tool is removed on Firefox (a
  capability error naming `get_console_logs`, the matrix row `✗`).
- **`overridden` in `get_css_styles` is a hint.** The cascade is the
  browser's: the mark compares the declarations of one property and the
  reply says what it did not compare. An issue about what the mark does
  not read (README, "Scope of the convenience features") is answered with
  the scope, not with more cascade logic (#308 was the last patch).
  Which properties a shorthand sets is the page's answer
  (`css_styles::longhands_lookup`), never a list or a name test kept
  here (#318: the names missed `gap` and `row-gap`).
  On Firefox a rule's sheet is told by every rule of it the inspector
  lists, one sheet per id (`css_styles::sheet_lookup`), never by one
  sample rule (#332: a shared rule named the wrong sheet). A way two
  sheets can hold the same rules adds its cell to
  `tests/differential/sheet_matrix.py` in the same commit.
- **A page may start below 0.** A right-to-left page opens at 0 and
  overflows at negative document coordinates (#424): what is bounded by the
  page takes its box from `util::js::PAGE_BOX`, where the browser says it
  starts, never `0` to `scrollWidth`. A way a page may open, or a new
  capture, adds its cell to `tests/differential/capture_matrix.py` in the
  same commit.
- **A value's JSON form is the page's.** `evaluate_js` asks the page
  (`handler::evaluation::READ`) for an object's JSON form whatever its
  kind, and `evaluation::reading` is the one rule both browsers follow for
  the kinds the browser describes instead: a list of kinds kept per
  browser left a `Date` and a `Proxy` without the value `JSON.stringify`
  gives (#88, #246). The form crosses the connection as one string and
  the reply holds it as it is, never parsed into a tree (#270: the
  protocol clients' parsers stop at 320 levels). A value without a form
  is described, not previewed (1.1.0: the previews were the family of
  #252, #258, #264, and the agent's code converts a Map with `[...map]`).
  `evaluate_on_call_frame` reads a value the same way: on Firefox its
  debugger's grip only previews one (`backend/bidi/frame_value.rs`).
  A kind of value adds its cell to `tests/differential/value_matrix.py`
  (also run with `--paused`) in the same commit.

## Layout

```
src/
├── main.rs           thin binary: parse Args, call browser_control_mcp::run()
├── lib.rs            crate docs, run(): handler, stdio server, stop signals, shutdown
├── ordered_stdio.rs  the stdio transport, stamping the input actions in the order they came
├── cli.rs            Args (clap): BrowserFlags, ServerFlags, ProxyArgs (redacting Debug)
├── server_info.rs    name, title, description, instructions
├── backend/          BrowserKind, Capability/Capabilities, BackendError (+ bidi/ for Firefox)
├── handler/
│   ├── mod.rs            McpHandler, BrowserSession (Chrome), shared tool helpers
│   ├── registry.rs       the tool table: schema, flag gate, capabilities, per-browser handlers
│   ├── shutdown.rs       stop every instance on exit
│   ├── schema_compat.rs  schema normalisation for strict tool-calling engines
│   ├── cdp_domains/      Chrome tools and listeners, one dir per CDP domain + event pump
│   └── chrome_instance/  instance/tab registries, Chrome launch, cookie seeding
└── util/             url policy and redaction, JS snippets, json fields, text, locks, bounded maps
```

The Chrome (CDP) implementation lives in `handler/`; the Firefox (BiDi + RDP)
implementation in `backend/bidi/`. `handler/registry.rs` checks an
instance's capabilities before dispatching to its browser's implementation.

## Gates

```sh
make check        # fmt-check, clippy -D warnings, test, doc, dupes (0), publish-check, version-check, changelog-check
make test-lib     # fast loop, not a gate
make e2e          # real Chrome + Firefox over stdio MCP (headless; E2E_VISIBLE=1 shows them; not in make check)
python3 -I tests/differential/run.py --bin OLD --bin NEW "snap_matrix.py --only carousel"   # some cells, versions compared
make check-all    # make check + make e2e
make compare      # tests/compare: same tasks on several browser MCP servers (real browsers, npx; not a gate)
cargo clippy --all-targets --all-features --target x86_64-pc-windows-gnu -- -D warnings   # Windows cross-check
```

## Running browsers for the smoke

```sh
tests/chrome.sh start    # headless Chrome (E2E_VISIBLE=1: visible), CDP on :9333
tests/firefox.sh start   # headless Firefox (E2E_VISIBLE=1: visible), BiDi on :9444/session, RDP on ws:6100
make e2e
tests/firefox.sh stop; tests/chrome.sh stop
```

Firefox allows a single BiDi session: always stop Firefox instances. With
snap Firefox, profiles must live under `$HOME`, never `/tmp`. Firefox refuses
top-level navigation to `data:` URLs: test pages are served on `127.0.0.1`.

## Adding a tool

1. Write the BDD scenario in the spec (both browsers: supported, partial or
   capability error), then the failing tests in the module they test: the
   tool against the protocol mocks (`MockDevTools` for Chrome, `MockFirefox`
   for Firefox), asserting the exact wire params.
2. Add the handler implementation for each supported browser (`src/handler/`
   for Chrome/CDP, `src/backend/bidi/` for Firefox/BiDi+RDP) and declare any
   new `Capability` in `src/backend/capabilities.rs`.
3. Add the tool struct (`#[mcp_tool]`, `JsonSchema`) next to its Chrome
   handler in `src/handler/` (a tool of Firefox's alone, in
   `src/backend/bidi/`), and its entry in the tool table
   (`src/handler/registry.rs`) with the capabilities it needs and its flag
   gate. Its description is written for the model, which reads every listed
   tool's description on every turn: what the tool does, and what an agent
   would get wrong from its name and schema alone. Bounds and formats go to
   the README feature matrix, per-browser details to `docs/BEHAVIOUR.md`; a
   browser difference stays only when it changes what the agent should do
   next. A Chrome-only tool's description ends with
   `Chrome only (not available on Firefox).` (TOL-03). A default tool must fit
   the CTX-01 budget, which is only lowered.
4. Update `server_info` instructions only for a rule no single tool owns
   (CTX-02 budgets them), the README feature matrix (one short row: the
   contract), `docs/BEHAVIOUR.md` and CHANGELOG.

## Plans

Specs and phase plans (`docs/specs/`, gitignored) are provided by the human
for execution. Their roadmap file holds the phase order, the checklist and the
deviation log.
