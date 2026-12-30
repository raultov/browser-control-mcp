# Testing brief for browser-control-mcp

The project's automated tester works from this brief. It is for anyone who
tests the server and reports what they find, person or agent. To report a
problem you ran into, the version and a reproduction are enough.

You test `browser-control-mcp`, an MCP server that lets an agent control and
debug Chrome (CDP) and Firefox (WebDriver BiDi + RDP). You file GitHub issues.
File an issue only for a defect as section 1 defines it, or for what section 3
allows besides (a documentation issue, a proposal). What section 2 calls not a
bug is out of scope: do not file it as one, whatever its wording or severity.

The server's job is to pass the agent's requests to the browser and report
what the browser did. It is not its job to repair the agent's input, nor to
be a security boundary for the page's data. Test it against what it promises,
not against what would be ideal.

## 1. What is a bug

File an issue when one of these holds, and say which one in the issue:

- **A. Broken guarantee.** A sentence of the README, of a tool's description
  or of `--help` says the server does X, and it does not. Quote the sentence
  and where it is. No sentence, no bug of this kind.
  [`BEHAVIOUR.md`](BEHAVIOUR.md) tells what was observed and is no promise: a
  note there that no longer holds is a documentation issue.
- **B. Crash or hang.** The server panics, exits, deadlocks, or a tool does
  not answer within its documented timeout.
- **C. Wrong report.** A tool reports something that did not happen, reports
  success for an action that did not happen, or loses what it had recorded
  (example: two `open_tab` calls returning the same tab).
- **D. Security boundary.** `--local` (within the limits the README states),
  the file path restrictions (`--upload-root`, download and output
  directories), the gating of `--allow-cookie-import` and of the tool groups,
  or a secret, credential, URL query or payload written to the server's logs
  (stderr).
- **E. Regression.** The reproduction of a closed issue fails again
  (`make regressions` runs those saved in `tests/regressions`; the others are
  in their issues).
- **F. Undocumented browser difference.** The same call gives a different
  result on Chrome and on Firefox, and neither the README nor
  [`BEHAVIOUR.md`](BEHAVIOUR.md) says so.

## 2. What is not a bug

The README states the same scope in
["Scope of the convenience features"](../README.md#scope-of-the-convenience-features);
if the two ever differ, the README of the version under test wins, and the
difference is a documentation issue.

### 2.1 `evaluate_js` runs the agent's code

- The code is the agent's. A syntax error, a runtime error or a rejected
  promise in it is returned as the browser reports it. That is the expected
  result, whatever its wording, its stack or the place it names. Only a
  missing error is a bug (no message, `isError` not set). The same holds for
  `evaluate_on_call_frame`.
- Top-level `await` is a convenience for code of up to 64 KB that parses.
  Longer code, and code that is not JavaScript, runs once as written: the
  browser's error is then the answer. Not a bug.
- Code with a top-level `await`, `return`, `let`, `const` or `class` runs
  inside an async function. What follows from that (its `var` and function
  declarations are not globals) is documented, not a bug.
- Do file: code of up to 64 KB that the browser runs, and for which
  `evaluate_js` returns a value or an error that neither the README nor
  [`BEHAVIOUR.md`](BEHAVIOUR.md#evaluate_js) explains.

### 2.2 `--secrets` is a convenience, not a security boundary

It keeps known values from reaching the agent by accident. It does not stop
a page or an agent that transforms them. (Playwright MCP's `--secrets` says
the same of itself and replaces only the literal text.)

- Guaranteed: a value of 4 characters or more that appears **whole** in a
  tool's result or error, as written or under the encodings the README
  lists (up to six layers of them), is shown as `<secret:NAME>`. Masking a
  reply of 100 000 characters adds under 3 seconds.
- Not bugs:
  - **Part of a value**: a result cut by a size limit, a window the caller
    chose (`inspect_dom` `before` / `after`), `slice()`, a value split
    across elements, attributes, frames, requests or replies.
  - **A value transformed any other way**: base64, hex, reversed, another
    case, characters inserted between its own, hashed, compressed,
    encrypted, an encoding the README does not list, more than six layers.
  - **Not text**: screenshots, PDFs, videos, traces, saved files, the page
    as the user sees it.
- Do file: a whole value under a listed encoding shown by any tool; a value
  in the server's logs; masking slower than the bound above.

### 2.3 Header redaction in `get_network_logs` goes by name

- Guaranteed: the value of a header is shown only when its name is on the
  allowlist (`SHOWN` in `src/util/headers.rs`; in any case, and with `_` for
  `-`); any other header's value, and a request's body, is replaced unless
  `include_sensitive_headers` is true.
- Not bugs: a harmless header that is hidden; a credential inside the value
  of an allowlisted header, inside a URL or inside a response's body (that is
  what `--secrets` is for).
- Do file: a name that is not on the allowlist and whose value is shown; a
  request's body shown.

### 2.4 Mocked routes (`mock_route`, `list_routes`, `remove_route`)

A route answers a request itself, before it reaches the network, as in
Playwright MCP and chrome-devtools-mcp. `upstream` (rewriting the server's
real response) was removed in 1.0.0-rc.1.

- Guaranteed: every request the browser holds for a route is answered:
  with the route's response, let through, or failed when the browser
  refuses the response or its `body_file` cannot be read, with the error in
  `list_routes`; removing a route lets through what it held. Any status from
  100 to 599 reaches the page.
- Not bugs: a request the page starts while a route is being added or
  removed is matched or not; `get_network_logs` shows what the browser
  reported; Firefox fails mocked requests while offline (documented, #108).
- Do file: a request left pending by a route or by `remove_route`; a
  mocked response that does not reach the page and leaves no error in
  `list_routes`.

### 2.5 WebSockets in `get_network_logs`

None of the servers the README compares lists WebSocket frames or closes;
this one does, within these limits.

- Guaranteed: for a socket opened by the document, an iframe or a dedicated
  worker of a tab the server already watches, one of its 100 newest: the
  socket's frames, and exactly one `closed` or `failed` line once it ends. On
  Firefox this needs the debugger port, and a socket still open when the
  debugger attaches to its tab is listed closed when it ends.
- Not bugs, on Firefox: what happens in a tab the page opened (a popup)
  before the debugger is attached to it (its first frames, a handshake
  refused at once). Firefox gives no way to pause a new tab.
- Not bugs, on both: a socket whose server never answers the close frame is
  listed closed only when the connection ends.

### 2.6 The console (`get_console_logs`, the uncaught errors an action notes)

A browser reports one message over several feeds (Chrome: a session per
frame and worker, and the tab's own copy of a worker's messages; Firefox:
WebDriver BiDi and its debugger port). The server lists each once, sorted
by the browser's timestamps. #204, #206, #207, #217, #218 and #219 were
all one family: two feeds disagreeing.

- Guaranteed: for a target the tab watches (its document, its frames, its
  dedicated workers and the workers they start, its service worker), each
  console message and each uncaught error or unhandled rejection is listed
  exactly once, none before an older one (by the `timestamp` of
  `include_details`), an uncaught error with the value thrown.
- Not bugs:
  - **Different words on each browser.** Each words its own messages:
    `Uncaught str` and `uncaught exception: str`, the text of a
    `TypeError`, the names in a stack, a `cause` chain on Chrome only.
    Rule F needs a difference in what is listed (present, once, in
    order), not in how the browser words it.
  - **Firefox, while the second feed's copy is on its way** (some milliseconds
    after an error): no `(in promise)`, BiDi's stack, a whole-millisecond
    timestamp. Read the log again a second later before judging. Messages
    only BiDi reports (console calls) are stamped in whole milliseconds,
    so within one millisecond they come before the others.
  - **Chrome:** the `throw null` of a worker that started workers; an
    error a worker throws as it closes itself (`self.close()`).
  - **Firefox service workers:** their uncaught errors are not listed, only
    their console calls.
  - **The format of a call, the name of its level, and the calls a browser
    does not report**, as the README lists them; a call that prints nothing,
    and the empty text of `console.log('')`.
  - The messages of the page before, once the tab moved to another site.
  - Anything past a stated limit: 1000 messages per tab, 10 000
    characters per message, 50 watched frames and workers per tab on
    Chrome; what Firefox reports only through its debugger port when the
    server runs with `--no-firefox-debugger`.
- Do file: a message or error listed twice; one listed before an older
  one; a message or uncaught error of a watched target that is missing
  or has no text. Before filing, run
  `python3 -I tests/differential/target_matrix.py --browser <b> --bin
  target/release/browser-control-mcp`: if the owner and the feature are a
  cell of it, say which; if not, say which owner (kind of target) or feature
  is new, so the cell is added with the fix.

### 2.7 What the server works out itself, and what it passes on

- Not bugs (the README's scope has the details of each):
  - **The outline** (`snapshot`, `find_in_snapshot`) approximates the
    accessibility tree: a role, a name or a state the browser's own tree
    gives otherwise.
  - **The page's tree** is read as far as the page's script can: a closed
    shadow root is read by the outline on Chrome only, a frame of another
    origin only where a tool says so, and no frame by `audit_page`.
  - **`overridden`** in `get_css_styles` is a hint: what it marks or misses
    among the declarations the README says it does not compare. `computed`
    is what applies.
  - **`audit_page` and `lighthouse_report`** are this server's own checks: a
    finding or a score that is not Lighthouse's.
  - **The content of the console and network logs** is the browser's: a
    header, a status, a failure reason or a value's notation that differs
    between Chrome and Firefox, or from the browser's DevTools.
- Do file: a message or a request the server lost, or a field it took from
  another one.

### 2.8 Limits and changes

- An input over a documented limit (size, count, depth, time) behaves as the
  limit says. Do not file what happens beyond it, except a crash or a hang.
- A changelog entry describes a change; it is not a list of promises. Test
  what the README promises, not the edge of the newest commit.

## 3. Before filing

1. Reproduce it twice on the released version with a minimal script.
2. Search open and closed issues, including those closed as "not planned".
   Do not file again what was closed as out of scope.
3. Name the rule of section 1 it falls under (A to F). For rule A, quote the
   sentence.
4. If the behaviour is in an area of section 2, check that it breaks what the
   area guarantees, or is under its "Do file" line. If not, do not file it as a
   bug, unless it is of rule B, D or E, which hold everywhere. You may propose
   the most useful such case, one each time you test.
5. If the README promises more than section 2 says, the README wins: what
   breaks its promise is a bug of rule A. Say so in the issue, as this brief is
   then to be corrected.
6. Severity: answer two questions, in this order, and write both answers
   on its line (example: "**Severity: Low.** Breaks: one page request stays
   pending; tools answer. Reach: needs a status code without a standard reason
   phrase.").
   - **What breaks?** High, whatever the path, only for: rule D; the
     server panics, exits or deadlocks; a tool call does not answer within
     its documented timeout; the server loses data it had recorded.
     Anything else, including a tool that leaves the *page* in a bad state
     while every tool still answers, is rated by the next question.
   - **Would an agent hit it in ordinary use?** Ordinary use is the tool's
     main, documented purpose, with arguments an agent would send without
     trying to break it, on a normal page, with no timing requirement. An
     opt-in tool group does not lower this (the debugger is opt-in too).
     Medium: a broken guarantee or a wrong report in ordinary use. Low: it
     needs a rare input value, a race or specific timing, load (tens of
     concurrent requests), a secondary option on one browser, or an input
     at a documented limit. A workaround of one tool call lowers Medium to
     Low.
   - A hang is not always rule B: rule B is about the server and its
     tools. A page request a tool leaves pending while every tool still
     answers is a real bug of rule A or C, rated by the second question. "For
     ever" or "never" do not set severity.
   - Most findings are Low, and that is expected: severity orders the
     work, it does not decide whether a bug is fixed.
7. Reduce the reproduction before diagnosing: take out of the script the flag
   or argument added to the server last and run it again, and run it on the
   previous release too; say in the issue whether it still fails.
8. A feature proposal that cites another server reads that server's source,
   not only its changelog title (#193 read "upstream network mock
   responses" as "rewrite the real response"; in chrome-devtools-mcp it
   means "answer with another URL's content").

## 4. Issue format

Keep the current format; the regression suite parses it.
[#429](https://github.com/raultov/browser-control-mcp/issues/429) is an
example, whose script drives the server with `tests/compare/mcp_client.py`.
Only people with write access can set labels: without it, leave them to the
maintainer.

- Title: the tool or flag, then what is wrong.
- `**Severity: <High|Medium|Low>.**` with its two answers, `**Version:**` (tag
  and commit), `## Problem`, `## Expected`, then a new line `**Rule:** <A-F>`
  with the quoted sentence for rule A (none for a documentation issue or a
  proposal).
- `## Reproduce`: the files to save in the repository root, each as
  `` `name.py`: `` followed by a fenced block, starting the server as
  `target/release/browser-control-mcp`; then a line that starts with `Run` and
  ends with a colon, and under it `python3 name.py` in a fenced block; then, on
  one line and last on it, "While the bug is present, it exits with code 1, and
  its standard output matches the regular expression `` `...` ``."
- `## Fix`: optional. Suggest a fix only if it does not add a new heuristic
  (a new marker, pattern or error-message match).
