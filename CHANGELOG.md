# Changelog

All notable changes to `browser-control-mcp` are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

`browser-control-mcp` is the successor of `chrome-debug-mcp` 1.5.6 and starts
from a copy of its code: entries describe the differences from that release.

## [Unreleased]

## [1.22.1] - 2027-01-02

A log that is full says what it left out, and keeps what matters most: a page's errors,
an open WebSocket, the elements of an issue that are in the page. A call that waits for
a page which a breakpoint has stopped says where, and on Chrome `evaluate_js` does at
once. On Firefox a cookie is kept until its `expires`, and a page with over 1000
requests has its HTTP status.

### Changed

- The README says that the Linux binaries need OpenSSL 3 in the system. Most have it; a
  minimal one, as the `debian:12` container, needs `apt install libssl3`.

### Fixed

- A reply says how many older entries a full log left out (#468): past 1000 requests of a
  navigation, 500 frames of a WebSocket or 100 connections in `get_network_logs`, 1000
  messages in `get_console_logs`, and the limits of `get_custom_events`, `get_issues`,
  `list_downloads` and, on Chrome, `search_scripts`. The list read as all there was.
- A full log first leaves out what is of less use (#468). A page that logged without end
  pushed its errors out of the console, and `audit_page` passed it; an open WebSocket, or a
  download in progress, was forgotten for newer ones that had ended; and on Chrome the code
  a page runs with `eval` pushed its files out of `search_scripts`.
- On Chrome, `get_issues` names the elements of the page shown, however often it was loaded
  (#467). It kept those of the first 10 reports: none was named from the 11th load on, nor
  once a page drew its fields anew some times. On a page with over 100 of them a report
  that Chrome sends again is no longer counted twice, and after a crash an issue names no
  element of the page that came. `and more` ends the list when the page has others.
- On Chrome, `get_issues` has what Chrome reports of a page before it commits it, as the
  tab comes from another site: a blocked cookie of its document, and the issues that Chrome
  reports again of a page that the tab goes back to. They were cleared with those of the
  site left.
- On Chrome, `get_issues` names an element in a frame of another origin of the same site,
  as another port, also when the frame's scripts have names of the browser's, as a
  `class Map`: it was left out.
- On Firefox, `navigate` and `reload` give the HTTP status of a page that makes over 1000
  requests as it loads, and the note of an error one (#469).
- On Firefox, a cookie that `cookies` sets is kept until its `expires` (#465). Firefox takes
  whole seconds and was given the one before, so it ended up to a second early, and one
  that was to end within the second under way was told as set and never kept. It is now
  given the one after, so a cookie may last up to a second more.
- On Chrome, `evaluate_js` fails at once, naming the pause, when the page stops at a
  breakpoint as the code is sent (#466): it waited for 10 s, or for its `timeout_ms`, and
  did not name it.
- On a page that was paused before the call, `wait_for`, and `evaluate_js` on Firefox, say
  so as their time passes, and where (#466): they advised a longer wait, or nothing.
- On Chrome, with a frame of another site alone paused, `evaluate_js` awaits the page's
  promises and `emulate` reads its position (#466): both took the page as paused.
- `webmcp_invoke_tool` ends at once, naming it, when a dialog or a breakpoint stops the
  page's tool, and invokes nothing on a page that is paused, which Chrome would never run
  (#466): it waited for all its `timeout_ms`, and named neither.
- A release has its `dist-manifest.json` also when GitHub is slow to list it: 1.22.0 went
  out without it.

## [1.22.0] - 2027-01-02

The input tools no longer say that they acted on a page that a breakpoint or a dialog
had stopped: they fail, and name what stops it. A click or a key that is cut in its
middle ends as the page runs again. With the page, a frame and a worker stopped at
once, the debugger keeps each of them, and `resume` says where the tab still is. On
Chrome, the tools read a form whatever its fields are called.

### Changed

- The README's comparison is measured again, with this version: the server starts in
  4 ms and takes 15 MB, as 1.13.0 did, and 26 MB after four navigations (24 then).

### Fixed

- On Chrome, the tools read a form whatever its fields are called (#462). A field takes
  the place of its form's property of its name: with one named `childNodes` or
  `shadowRoot` `snapshot` left out what the form holds, with `localName` it failed, as
  `inspect_dom` did with `shadowRoot` and `scroll` with `getBoundingClientRect`, and with
  `parentElement` `scroll` and `capture_screenshot` of an element of the form never
  ended, and left the tab answering nothing.
- The input tools no longer tell as done what the page did not get (#463). A page that a
  breakpoint or a dialog blocks gets no input, though the browser answers that it did.
  When something blocked the page during the call and before the input (a handler of the
  element's `scroll`, `focus` or `mouseover`, a timer, or what `report_changes` reads),
  `click_element`, `hover`, `drag`, `press_key` and `fill_input` said that they had
  acted, or that something covered the element. They now fail, and name what blocks it.
  `report_changes` also names it when it comes after the action.
- On Chrome, a page that blocks in the middle of a click or a key gets the rest of it as
  it runs again (#463). With a breakpoint or an `alert` in a `mousedown` or a `keydown`
  handler the button or the key never went up, and the click, told as made, never came.
- A drag that something stops before its drop ends there, with the button up, and says so
  (#463). On Chrome the next click was its drop, and on Firefox the page got that click
  twice. An HTML5 drag on Firefox, which a script makes, goes on once the page runs again,
  and the reply says that. After one stopped at its press, the next could drop nothing
  there and be told as made.
- On Firefox, a page that is left while it is paused in the middle of a click or a key gets
  the rest of that first (#463): the page that came got it, a whole click in one of four
  navigations.
- On Firefox, a call that meets a breakpoint ends within a second (#463): with one in a
  handler of the mouse's arrival or of the wheel, `click_element`, `hover`, `drag` and
  `scroll` failed after 10 s, and so did `snapshot` and `find_in_snapshot` with one in
  what they read.
- A tab whose page and a frame of another origin, or on Firefox a worker, are paused at
  once keeps both pauses (#463): the first was forgotten, and nothing could resume it. A
  step stays in its thread, and `resume` says where the tab is still paused. On Firefox so
  it does for a service worker that was paused as the tab went to another page, and for
  what was paused as it moved within its page (to a fragment) or went to a download.
- On Chrome, a step stops also once `pause_on_exceptions` is set to `none` in a paused
  page without a breakpoint left: the page ran on.
- On Chrome, `snapshot` and `find_in_snapshot` read a page whose frame of another origin
  pauses meanwhile (#463): they failed.

## [1.21.4] - 2027-01-01

Fixes only. `pause_on_exceptions` pauses the page at its own code and the agent's, and
no longer at the server's. `evaluate_js` reads a value whatever names the page's
scripts use, and `snapshot` a page with an element whose `onclick` throws.

### Fixed

- `evaluate_js` and `evaluate_on_call_frame` read a value on a page whose scripts use a
  browser's name for something of their own (#459): with a `class Map`, a Map was
  described without its size, and with a `class Object` or a `class JSON` no object was
  read, and the value was `null`. On Chrome, a `class Set` also left an uncaught error
  without its causes in `get_console_logs`.
- `pause_on_exceptions` no longer pauses the page in the server's own code (#460). With
  `all`, `evaluate_js` of any array or object did: its value was `null`, or the call
  failed. So did, on Chrome, most tools given a selector that is not valid, and
  `get_performance_metrics` on a page with a frame of another origin. What a getter or a
  `toJSON` throws while the server reads a value or an element pauses nothing either:
  `snapshot`, `find_in_snapshot` and `report_changes` failed on Firefox after 10 s, with
  `uncaught` too. Everything else that the page's code and the agent's throw pauses it
  as before.
- `snapshot`, `find_in_snapshot` and `report_changes` work on a page with a custom
  element whose `onclick` throws (#461): on Firefox they failed with its error, and on
  Chrome they left out every handler and state that only the page's scripts know, of
  all its elements. So they did for one whose class has a `localName` or a
  `shadowRoot` of its own.
- On Chrome, `evaluate_js` fails when a dialog or a breakpoint keeps it from reading the
  value, naming it: the value was `null`.
- On Firefox, `evaluate_js` gives the `elements` of a form, the `options` of a list and a
  `RadioNodeList` the `subtype` they have on Chrome, `array`.

## [1.21.3] - 2026-12-31

Fixes only. The tools work on a page whose scripts use a browser's name for something
of their own, as `class Map`. `profile_page_performance` counts only what the page
did, and calls sent at once each get their answer. On Chrome, a tool called right
after a click on a link to a slow server waits for the page that comes. On Firefox, a
throttled tab keeps its network after it leaves a page that was still loading.

### Fixed

- The tools work on a page whose scripts use a browser's name for something of their
  own (`class Map`, `let scrollY`, an `Event` that is the page's bus): `snapshot`,
  `click_element` and `audit_page` failed with a `TypeError`, `fill_input` typed
  nothing, and `scroll` said that nothing moved (#443). The server's scripts run apart
  from the page's, on both browsers; `evaluate_js` runs among them, as before.
- `snapshot` names a field that is a custom element by its `<label>`, and no longer
  fails on a page with one whose `disabled` or `required` throws.
- On Chrome, `get_css_styles` calls sent at once each answer: some failed with
  `CSS agent was not enabled`. On a page paused in the debugger it says so at once: it
  failed after 10 s.
- On Chrome, a tool called right after a click on a link to a slow server waits for the
  page that comes to be parsed, 1 s at most: `snapshot` often gave its URL and no
  element (#450), and `evaluate_js` ran before it had a title or a body (#451).
- `scroll` with `selector` shows an element of a carousel that snaps: the box went
  back from it, and the reply said that a container hides it (#444).
- `audit_page` compares the colours that show: text made faint by an `opacity`, its
  own or an ancestor's, passed `color-contrast` (#445).
- `profile_page_performance`:
  - on Chrome, `total_blocking_time_ms`, `top_long_tasks` and `forced_reflows` are the
    page's alone: they counted what its workers and other tabs did (#446, #453);
  - on Chrome, a file that the page and a frame of its origin both load counts once in
    `unused_code` (#454);
  - on Chrome, a `reload` that a dialog held fails naming it: it answered with no
    timings and the advice to use `reload` (#455);
  - on Chrome, with `insights`, a page that a dialog or a slow server holds as the
    profile ends keeps what the trace gave: the call failed. The notes say what holds
    it, or that it is paused in the debugger;
  - a second call on an instance, or a `lighthouse_report`, waits for the one that is
    measuring: it made that one fail, and lose its trace on Chrome (#456);
  - its insights list an oversized image that comes from a `srcset`, and one that is
    turned by the size it shows at (#452).
- On Firefox, a tab with `network_throttling` keeps its network after it leaves a page,
  or loses a frame, that was still loading: nothing more came until `emulate` was
  called again (#449). The page that comes no longer waits for what the one before
  still had to get.
- `--enable-automation` shows Chrome's automation infobar, also in the instances
  `open_instance` launches (#447).
- With `--host ::1`, the server finds the Chrome it launches (#448).
- An `open_instance` under way when the server is told to stop leaves no browser
  running (#457): the server waits for it to start, 15 s at most, and stops it.

## [1.21.2] - 2026-12-30

Fixes only. On Chrome, a tool called while its tab waits for a slow server waits for
that page once and acts on it, or fails naming it, and leaves nothing to run later. A
launched Chrome loads its pages while the desktop's keyring is locked. On Firefox,
the tools that scroll to an element work on a page that snaps.

### Fixed

- A Chrome launched on a fresh profile loads its pages while the desktop's keyring
  is locked, as an automatic login leaves it on Linux, or does not answer: no page
  loaded until someone typed the password, and no reply said why (#440). It uses no
  keyring now, as Puppeteer and Playwright launch it. One with imported cookies
  (`copy_cookies`), and the user's own (`--user-profile`), still need it.
- On Chrome, a tool called while its tab waits for the server of the page it goes to
  (a link just clicked, a form sent) waits for that page once, up to 10 s from when
  the tab left, and acts on it (#442). When it does not come, the call fails naming
  the URL and what to do, or does without the page where it can (`press_key`,
  `capture_screenshot`, `save_pdf`, `cookies`, the logs), and on a tab that left
  before that is at once. Each command of a tool waited 10 s: most tools took 10 to
  40 s, then failed naming one of them, and the code of an `evaluate_js` that had
  failed ran later, in the page that came.
- So does a frame of another origin that waits for its own server, as a payment's
  may: `snapshot` took 20 s, and gives the page around it now, saying where the frame
  goes; `set_breakpoint` and `pause_on_exceptions` took 30 s, and answer at once.
- `lighthouse_report` of a page whose server has not answered after 30 s fails
  saying so, on both browsers, and so does a URL that Firefox saves: they gave the
  scores of `about:blank`, where the load starts. On Firefox its notes tell of an
  HTTP error status, as on Chrome.
- `wait_for` with a selector inside a frame of another origin follows the frame to
  its next page, on both browsers: after a click that took it there, it timed out
  though the element was shown.
- On Firefox, the tools that scroll to an element work on a page that snaps
  (`scroll-snap-type` on its root, as pages of full-height sections have) (#439):
  `drag` dropped beside its target and said that it was done, `click_element`
  clicked another place now and then, `scroll` gave a position the page left at
  once, and `capture_screenshot` left the page scrolled.
- The README's comparison table says that network throttling works on both browsers:
  it said on Chrome only (#441).

## [1.21.1] - 2026-12-30

Fixes, and one change for servers that run with `--local`: when a script takes a
page to an address that is not local after the call that loaded it has answered,
the next call on its tab leaves that page and says so.

The fixes: `navigate`, `open_tab` and `history` moves that took 30 s or more over a
frame, a dialog or a server that never answers, or that failed though the tab got
to the page; on Firefox, the forms that a local page sends to an `http` site, which
were never sent; and in `get_network_logs`, the text of responses in charsets other
than UTF-8, and the WebSockets of pages the tab had left.

### Added

- `docs/TESTER-BRIEF.md`, linked from the README ("Reporting issues"): what is
  a bug of this server and what is not, what to check before filing an issue,
  and its format. The automated tester works from it, and so can anyone who
  wants to help by reporting.

### Changed

- With `--local`, a page that goes on to an address that is not local after the
  reply of the call that loaded it (from its `load` handler, a timer, a
  `<meta http-equiv="refresh">`, or an `evaluate_js` that sends it there) is left by
  the next call on its tab: the tab goes back to `about:blank`, and the reply says
  so. Every tool read that page (#432). The tab that a launched browser starts with
  is checked so too. As before, where a click or another input action leads is not
  checked, nor a tab that a page opens, nor, after the reply, a browser attached to
  with `--port` or `--firefox-port`.

### Fixed

- `navigate` with `history` over an entry that a frame of the page added (a link
  followed in an `<iframe>`) answers once the frame has loaded its page. On Chrome
  it took 30 s, with the note that the page had not loaded, and on Firefox it
  failed with "History was not updated for index" when the frame's server took
  more than 1 s, though the frame got to its page (#427).
- `navigate` with `history` onto an entry whose server gives no page now (a 204, a
  download) fails on Chrome, as on Firefox: it answered that it went there, with the
  tab where it was, after 30 s, or at once when the page gave itself another URL
  meanwhile.
- `navigate` and `reload` on Firefox answer with the page of the call when the page
  they leave gives itself another URL then, on a timer or as it is left
  (`history.replaceState` in its `beforeunload` or `pagehide` handler, as to keep its
  scroll position): they answered at that change with the page left, before the tab
  had gone.
- `navigate` with `history` on Firefox answers with the page when it adds an entry
  at once as it is moved to (`pushState` in its `popstate` or `pageshow` handler):
  it failed with "History was not updated for index", though the tab had moved.
- On Firefox a form that a local page sends to an `http` site is sent, by a click
  or as the page loads. Firefox asked a person first, in a window no tool can
  answer: the click, and each input after it, failed after 10 s, and `navigate`
  took 30 s (#428).
- On Firefox `reload` sends again the form (`POST`) that gave the page, as on
  Chrome: it answered "Page reloaded." after 10 s without reloading, and headless a
  click on a page that prints (`window.print()`) failed after 10 s, both for the
  same reason.
- `open_tab` on Chrome with a page that opens a dialog as it loads fails at once,
  naming the dialog and the tab, which stays open, as on Firefox: it answered after
  30 s as if the page had opened (#429).
- `open_tab` has the `notes` that `navigate` gives of a page: it said nothing of one
  that had not loaded after 30 s, or that the server answered with an error (#437).
- `open_tab` on Firefox with a URL that is a download fails, as `navigate` does and
  as on Chrome: it answered with a tab on `about:blank`.
- `navigate`, `reload` and `open_tab` on Chrome answer after 30 s, as they say, when
  the server never answers: they took 40 s (#431). A `history` move onto such a
  server names the page the tab is still at, not the one it waits for, and a page
  that stops loading and goes to one is answered after 1 s instead of 10 s.
- With `--local` on Firefox, `navigate` and `reload` fail with their own reason when
  they do not leave a page that is not local, where a click led: a page that asks
  before it is left, a 204, a download. They said that the tab had ended on that
  address, and sent it back to `about:blank` or failed to, after 10 s.
- `navigate` on Firefox right after the reply about a page that goes on to another by
  script, onto a page that goes on too, answers with the page the tab ends on: it
  failed with `NS_BINDING_ABORTED`, though the page had been shown (#430).
- `get_network_logs` with `current_navigation_only` leaves out the WebSocket frames
  and closes of the pages before, and a `clear` with it keeps them: it returned, and
  removed, those of every page (#436).
- On Chrome the WebSocket of the tab's service worker stays open in
  `get_network_logs` when the tab goes to another page of the site: it was listed
  `closed: the page navigated away`, though it goes on.
- On Chrome a tool stopped by a dialog that the page opened since it started says that
  its effect may have happened: `set_offline`, and `emulate` with
  `network_throttling`, said that a dialog was open on the tab, to be closed first,
  when the page has a frame of another origin, though the tab was offline (#438).
- `get_network_logs` gives a response's text in the charset of the response. On
  Firefox every one but UTF-8 and Latin-1 read as mojibake (Shift_JIS,
  windows-1251, UTF-16...), and on Chrome the UTF-8 of a `text/plain`, `text/csv`
  or `text/css` that names no charset (#435).
- On Firefox a response body whose type is not text (`application/x-ndjson`, or
  none) is the base64 of its bytes, as `response_body_encoding` says: one in UTF-8
  was given as text, called base64, or as the base64 of other bytes.
- `emulate` with `network_throttling: "4g"` sends uploads at the profile's rate on
  Firefox, where they went 17 % faster (#434). With `slow-3g` and `fast-3g`
  Firefox can keep no rate nearer to theirs: `docs/BEHAVIOUR.md` says how long a
  transfer takes there, which it gave as the same as on Chrome.

## [1.21.0] - 2026-12-29

Fixes only, most of them in what `navigate`, `reload` and `history` moves answer:
the URL and the HTTP status of one page, the one the tab ends on, also when a
script goes on to another page as the first one loads. A page with an element
named like a property of `document` is read as any other, and a right-to-left page
is captured as any other.

One of them changes what a caller gets: Firefox named the page that such a script
left, and now waits for the one it goes on to, as Chrome does. `history` moves do so
on both browsers.

### Fixed

- The tools read a page with an `<img>`, `<form>`, `<iframe>`, `<embed>` or
  `<object>` named like a property of `document` as one with any other name:
  with `<img name=body>` `snapshot` answered an empty outline, with
  `querySelector` or `defaultView` the tools given a selector failed with a
  `TypeError`, and with `readyState` a move back took 30 s (#426).
- `capture_screenshot` captures a right-to-left page (`dir=rtl`, also
  `writing-mode: vertical-rl`) wider than its viewport as any other: an element to
  the left of where the page opens was refused as outside it, one in view was
  captured from another place on Chrome, and on Firefox `full_page` lacked what
  overflows (#424). On Firefox that part needs the debugger port: without it the
  capture fails saying so.
- `capture_screenshot` with a `selector` on Chrome puts the scroll back once the
  dialog that the page opens as it is scrolled closes: the page stayed at the
  element (#423). The capture no longer waits 10 s when that dialog opens between
  two of its commands (9 of 50 on a busy machine).
- `navigate` and `reload` give the URL and the HTTP status of one page when a page
  goes on to another by script: with `location.replace('/missing')` in it the
  reply had the URL of one and the status of the other, so a 404 read as 200 or a
  page that loaded as an error. On Chrome it was with a script that runs as the
  page loads, on Firefox with a `load` handler, and on both with `reload` and
  `history` moves (#425). `lighthouse_report` checks the status of the page it
  names too.
- `navigate` and `reload` on Chrome answer at once on a page that stops loading
  without its `load` event (`window.stop()`, or a script that goes to a download
  or a 204): they took 30 s.
- `navigate` with `history` on Chrome no longer fails with "Not attached to an
  active page" when the page goes on to another at that moment, and `reload` no
  longer takes 0.5 s more then.
- `navigate`, `reload` and `open_tab` on Firefox wait for a page that gives itself
  another URL as it loads (`history.pushState`, `location.hash`, as the router of
  many applications does): they answered 0.3 s after that change, however long the
  page took to load.
- `navigate`, `reload`, `open_tab` and `lighthouse_report` on Firefox wait for the
  page that a script goes on to as the first one loads (`location.replace` in it, a
  timer, a form it submits), as on Chrome: they answered with the first page while
  the tab was leaving it. So do `history` moves, on both browsers. With `--local`
  Firefox now checks that page too: when it was not local the tab stayed on it,
  unsaid.
- `navigate` and `reload` on Chrome answer at once with the page that a script goes
  back to (`history.back()`) as the first one loads, when the back-forward cache
  kept it: they took 30 s.
- `navigate` with `history` on Chrome gives the status of a page kept in the
  back-forward cache however long ago it loaded: from the third move back on it gave
  none, after 0.5 s.
- `navigate` and `reload` on Firefox answer with the page when its script goes to a
  link of an application (`mailto:`) as it loads: they failed with
  `NS_ERROR_UNKNOWN_PROTOCOL` though the tab was on the page.
- `navigate` with `history` on Firefox fails naming the URL when it ends on a port
  Firefox blocks: it answered with the address of Firefox's error page.
- `navigate` with `history` on Firefox waits for a page whose server takes more than
  1 s to answer, or that adds a history entry as it loads: it failed with "History
  was not updated for index" with the tab on its way there, and with `--local`
  nothing checked where it ended.
- `navigate` with `history` on Firefox fails at once, naming the dialog, when the
  page opens one as it loads: it took 30 s.
- `navigate` on Firefox no longer fails as a download of the URL when it is the
  page that starts one from its `load` handler. It gives the status of a URL that
  only changes the `#fragment`, and of a page kept in the back-forward cache: it
  gave none, after 0.5 s.

## [1.20.3] - 2026-12-28

Fixes only: input on pages whose scripts are off, the active tab staying in
front, dialogs that a call waited 10 s for or did not name, closed shadow roots
in frames, and a crashed page that pauses again. `search_scripts` gives the URL
that `set_breakpoint` takes.

### Fixed

- `open_instance` without a `label` opens its instance when another one's label
  is the next generated id, such as `chrome-2`: it failed naming an id the call
  never gave. It takes the next free one (#419).
- Of `open_instance` calls sent at once for one id, all but one are refused
  before their browser starts, not after.
- A tab whose page crashed on Chrome and was loaded again with `reload` pauses
  as before: its breakpoints, `pause_on_exceptions` and the page's `debugger;`
  did nothing until its next document (#420).
- `navigate` loads a page over a crashed one on Chrome at once: it took 10 s.
- `fill_input`, `fill_form`, `drag`, `emulate`, and `click_element` and `hover`
  with `x` and `y`, work on Chrome on a page whose scripts are off, such as one
  sent with a CSP `sandbox`, or in an `<iframe sandbox>`: they failed after 10 s
  with nothing done. So do the input tools on a page that replaced its timers
  with a clock of its own, `drag` on Firefox too (#418).
- `navigate` with `history` onto a page whose scripts are off no longer takes
  10 s on Chrome to say, wrongly, that it had not finished loading.
- The active tab stays in front on Chrome when an input action has its page show
  a tab already open: a link or a form whose `target` names its window,
  `window.open` with its name, or `focus()`. It was left hidden, its timers slowed
  and its frames stopped. The reply names the tab shown (#417).
- An input action whose page opens a tab and then a dialog names the tab too, and
  the active one stays in front, on both browsers.
- `snapshot` and `find_in_snapshot` on Chrome list what a closed shadow root
  holds in an iframe and in a frame of another origin, as they do in the page,
  with refs to act on: it was left out without a word (#422).
- Each match of `search_scripts` gives its script's `url`, which `set_breakpoint`
  takes, as the README's debugging steps say: on Chrome it had the script's id and
  hash only, and on Firefox the URL was called `scriptHash`, which stays (#421).
- `search_scripts` on Firefox cuts a URL over 2 000 characters: 50 matches in a
  `data:` script of 200 KB made a reply of 13 MB.
- `handle_dialog` on Firefox names the next dialog of a handler that works
  for a while before opening it: about 1 reply in 14 read as if the page were
  free. Found by the end-to-end tests of this release.
- `capture_screenshot` on Chrome fails at once when the page opens a dialog
  meanwhile, naming it, as the other tools do: 1 in 4 took 10 s.
- `click_element` and `hover` by selector in an `<iframe sandbox>` on Chrome no
  longer take 1 s more, and `emulate` with a position on a sandboxed page on
  Firefox no longer takes 3 s: it says at once that the page cannot read it.

## [1.20.2] - 2026-12-27

Messages nested deep in JSON are read: console calls on Firefox, and what the
raw tools ask for, on both browsers.

### Changed

- `cdp-browser-lite` 0.4.8 (`cdp-lite` 0.3.5) and `bidi-browser-lite` 0.1.11
  (`bidi-lite` 0.1.10).

### Fixed

- `get_console_logs` on Firefox lists a call with a value nested some 60 to 158
  levels deep: it was left out without a word (raultov/bidi-lite#4).
- `send_cdp_command`, `send_bidi_command` and `send_rdp_request` hand over a
  reply nested 128 to 320 levels of JSON deep, such as `DOM.getDocument` with
  `depth: -1` on a page 80 elements deep: they took 10 s and failed. One nested
  deeper fails at once and says why. Events that deep reach
  `get_custom_events`, such as `DOM.setChildNodes`: they were lost (#416).
- After a reply of Firefox's debugger that could not be read, its actor answers
  the next request: every later one to it timed out too.

## [1.20.1] - 2026-12-27

Fixes only: input that missed its element inside iframes, what `snapshot`
and the tools that read the page list, and what a tab keeps emulating in its
frames. `snapshot` no longer takes 10 s on a deeply nested page on Chrome.

### Fixed

- `click_element`, `hover`, `drag` and an element's `capture_screenshot` act on
  the element the selector names in a same-origin iframe with padding, a CSS
  scale, a rotation or `zoom`, of its own or of an ancestor: the click went to
  another element of the frame, or to none, and was reported as done. So do
  the first three on Chrome in such a frame of another origin (`f2e5`), and a
  click with `x` and `y` over one that is zoomed, on both browsers (#406).
- `drag` on Firefox drops on a target less than about 45 px away, such as the
  next row of a list: the page got a `dragstart` and no drop, and the reply
  said the element was dragged onto it (#407).
- `drag` on Chrome drops on a target smaller than a tenth of the way to it,
  such as one 40 px high 300 px away: the last move entered it and nothing
  took the drop, and the reply said it was dragged onto it.
- `snapshot` and `find_in_snapshot` leave out the text right inside a closed
  `<details>`, a `content-visibility: hidden` or a `hidden="until-found"`
  element: it was listed as shown. Such text names no element either (nor
  does a label inside one), as in the browsers, `audit_page` does not check
  its contrast, and the text of a hidden `<body>` is not listed (#408).
- `wait_for` no longer sees a text hidden in those ways in a shadow root, nor
  the text of a hidden iframe or `<body>`.
- The selector `audit_page` and `get_issues` give names the element of its
  ref in a form with a field named `children`, and is not longer than needed
  in one with a field named `id`; and `snapshot` no longer marks a form
  `[disabled]` or `[required]`, or leaves it out, for a field named
  `disabled`, `required` or `inert` (#410).
- `find_in_snapshot` finds every option of a `<select>` in a frame of another
  origin at the end of a very long page: it searched the first 25 (#412).
- `snapshot` and `audit_page` read a page or an iframe served as
  `application/xhtml+xml` as they read an HTML one: headings, fields and
  buttons had no role and no ref (#414).
- `snapshot` no longer marks an iframe that shows an SVG image of the page's
  own origin as a frame of another origin, and `wait_for` reads its text
  (#415).
- A headless Chrome closes the logins nobody sees again once the agent's own
  `Fetch.enable` with `handleAuthRequests` ends, in the pages already open
  too: their requests answered 401 stayed pending until a reload (#409).
- On Chrome, a frame of another origin keeps the time zone and the locale the
  tab emulates when the tab loads another page with a frame of the same site:
  it lost them some seconds later (#411). Nor does removing such a frame take
  the time zone, the locale or the emulated media from another one of its
  site, or the position from the whole tab.
- `snapshot` and `find_in_snapshot` on Chrome no longer take 10 s on a page
  nested some 60 levels deep or more, and list its closed shadow roots, which
  they left out. A page with thousands of closed roots is outlined about three
  times faster; one built whole inside a closed root, slower (10 000 elements:
  about 240 ms, up from 80).
- `get_css_styles` on Firefox names the stylesheet of a `:host` or a
  `::slotted` rule, and of a `::part` rule in a shadow root between: it named
  the page (#413).

## [1.20.0] - 2026-12-26

Eleven fixes: what the tools report, input that differs between the two
browsers, and logins and ports nobody was told about.

Two of them change what a caller may rely on: `--port` fails when another
program has the port (#397), and every request of a headless Chrome the
server launched goes through it (#393).

### Fixed

- The findings of `profile_page_performance` with `insights: true`, and of
  `lighthouse_report`, count every render-blocking request and every
  oversized or unsized image of the page: they said 5 for any larger number,
  as many as the lists show (#396).
- `audit_page` no longer calls an image distorted for its padding, its border
  or a rotation: it compares the box the picture fills (#398).
- `audit_page` no longer says a robots meta tag with `max-image-preview:none`
  keeps the page out of search results: only the rules `noindex` and `none` do
  (#399).
- `profile_page_performance` counts a long task once when the trace has it as
  one event inside another, such as a timer that runs an inline script: it
  gave 501 ms of `total_blocking_time_ms` for a task of 301 ms, and listed it
  twice (#403).
- `unused_code` no longer lists the page itself as a JavaScript file when its
  URL has a `#fragment` or a script changed it (`history.replaceState`), nor a
  same-origin frame's page (#404).
- `press_key` with Shift types the shifted character on Chrome, as on Firefox:
  `Shift+a` gives `A`, `Shift+1` `!`. And the punctuation keys have their
  `code` (`Slash`, `Minus`) and key code there, which were empty, so a page's
  shortcut that reads them runs (#402).
- `drag` drops on Firefox when both elements are inside one same-origin
  iframe or one open shadow root, as on Chrome: it dropped nothing, and in an
  iframe said nothing of it (#400).
- `drag` on Firefox no longer drops an element whose `dragstart` the page
  cancels, which nobody could drag by hand: the reply says so (#401).
- The debugger of a Firefox the server launches is its own when another
  Firefox takes the port first (two servers launching at once): it launches
  again on another port, where every debugger tool failed with `Firefox's
  debugger does not know this tab` (#394).
- In a headless Chrome the server launched, a login (401) that a page's own
  request asks for, a `fetch`, an image, a script or a frame, is closed as it
  comes, as on Firefox: the page gets the 401. Nobody sees that prompt, so the
  request stayed pending for ever, and loading its URL meanwhile took 20 s.
  Every request of such a Chrome now pauses for a moment on its way: 0.45 ms
  each, one after another, and nothing measurable for 400 at once (#393).
- `--port` with a port another program has, not a Chrome, fails saying so: the
  server launched Chrome on another port without a word, where whoever
  expected it on that one never found it (#397).

### Changed

- The homepage of the crate and of the npm package is the new website,
  <https://browsercontrol.dev>, and the README links to it.

## [1.19.2] - 2026-12-25

One fix, for who runs several servers on one machine: each drives its own
Chrome.

### Fixed

- A server that launches Chrome while another program does the same no longer
  ends up driving that program's Chrome, its tabs and cookies included. The
  port of the new Chrome was picked before launching it, and the other's could
  take it first; Chrome now picks it itself. Two servers launched at once met
  it 3 times in 960 launches on a busy machine, and none in 640 on a quiet
  one. Earlier versions, 1.18.0 checked, have it too.

### Changed

- `cdp-browser-lite` 0.4.7, which has the fix.

## [1.19.1] - 2026-12-25

The same server as 1.19.0, which is not on crates.io: its CI failed on
Windows, in two unit tests that raced with their mock. The tests are fixed,
and no tool changes.

## [1.19.0] - 2026-12-25

Ten fixes and no new tool. A page paused in the debugger goes on when the
server leaves its Chrome, and a pause ends with the frame its page reloads or
removes. `cookies` sets a domain with its subdomains, says when an expired
cookie is not kept, and on Firefox reaches the cookies of another site than
the tab's. A proxy that asks for credentials is named, and not blamed on the
page. On Firefox every tab a service worker serves lists its messages, and a
login prompt that nobody sees no longer holds up the next pages.

### Fixed

- `close_instance` and `stop_browser` (#389): a page paused in the debugger of
  a Chrome the server attached to (`--port`) goes on at once. It stayed frozen
  until the server exited, as the connection to that Chrome was kept.
- `cookies` (#391): `set` with a `domain` reaches its subdomains, as the
  description says. The cookie was kept for that host alone unless the domain
  was written with a leading dot. An IP address, a public suffix (`co.uk`,
  `localhost`) and a `__Host-` cookie have no subdomains to reach, and are set
  as before. For a cookie of one host alone give its `url`.
- `cookies` (#390): `set` with an `expires` that has passed says that no cookie
  is kept, and that one of that name and path is removed. It answered "Set
  cookie". On Chrome a negative `expires` made a session cookie; it has passed
  too, as on Firefox.
- `cookies`: on Firefox `get` and `delete` with the `domain` or the `url` of
  another site than the tab's find its cookies, as on Chrome. `get` listed
  none, even just after `set`, and `delete` answered "No cookie matched" while
  the site went on getting them. Found while fixing #391.
- `navigate`, `reload` and `open_tab` (#387), on both browsers: when it is the
  proxy that asks for credentials (407), or that rejects those of
  `enable_proxy_auth`, the call fails naming the proxy, its scheme and realm,
  and `enable_proxy_auth`. It blamed the page and advised to write the
  credentials in the URL, which go to the site; and on Chrome rejected ones
  could answer "Navigated to" with the status 407.
- `navigate`, `reload` and `history` (#387): on Firefox a load whose 407
  `enable_proxy_auth` answers succeeds. It failed as the page's authentication
  while the page loaded.
- `open_tab` and `lighthouse_report` with a `url` that asks for a login, the
  page's or the proxy's: on Firefox they fail at once saying so, as `navigate`
  does and as on Chrome. They waited 30 s, then answered a blank tab as opened
  and a report of `about:blank`. Found while fixing #387.
- Login prompts (HTTP authentication, 401 or 407) on a headless Firefox, which
  nobody sees to answer, are closed as they come: the page gets the response.
  One left open by a failed `navigate` or `open_tab`, a link, a frame or a
  `fetch` made the next page that asks for a login take 5 s, and at times the
  next `open_tab` fail after 10 s (`browsingContext.create timed out`). A
  Firefox with a window keeps its prompts, for a person to log in. After a
  `navigate` that fails so, the tab is on the page that asked, not on the one
  before. Found while fixing #387.
- `get_console_logs` (#392): on Firefox what a service worker logs is listed in
  every tab it serves, as on Chrome. Of several tabs of a site only the one
  opened last listed it. A tab no longer lists the worker of another visitor
  (an isolated tab's), nor what one logs while the tab is at another site; and
  once a page closes its tab, the others of its site go on listing.
- The debugger tools and the input tools (#388): a pause in a frame of another
  origin ends when its page reloads, moves or removes the frame. On Firefox the
  tab stayed paused for the server, which refused every click with a pause that
  `resume` could not end (a popup its opener moved, too); on Chrome the frame's
  new document stayed blank.

### Changed

- `cdp-browser-lite` 0.4.6 (`cdp-lite` 0.3.4): a connection to Chrome closes
  with its last client. Each one the server dropped left its socket and a task
  behind.

## [1.18.0] - 2026-12-24

Four additions and no new tool: `open_tab` opens an isolated tab, a new
visitor's, without starting another browser; `navigate` and `reload` take a
script that runs before the page's own; a mocked route answers with a file;
and each WebSocket frame has its time. Eight fixes: on Chrome a breakpoint on
the line an inline script starts on is set, and what a debugger tool sets as
soon as `open_tab` answers holds; on Firefox `list_tabs` gives the page's own
URL and `get_css_styles` reads an element in a frame of another origin.

### Added

- `get_network_logs` (#383): when each WebSocket frame was sent or received,
  and each socket opened and closed. The summary gives the time since the page
  shown started (`+2.61s`; none on an earlier page's), and `include_details`
  the Unix ms (`at`, `opened_at`, `closed_at`; the open connections are in
  `websocket_open`, those that said nothing yet too). They are the browser's
  own stamps, `closed_at` too, which was when the server saw the close; it
  still is where the browser gives none: a close without a closing handshake,
  and an opening, on Firefox, and on Chrome the close of a socket whose page or
  frame went away.
- `mock_route` (#382): `body_file` answers with a file under the upload roots,
  any bytes, at most 10 MB, read again for each request, so an edit is served
  on the next load. A file that cannot be read then fails the request, and
  `list_routes` says why.
- `navigate` and `reload` (#382): `init_script` is JavaScript to run before the
  scripts of each page the tab loads, from this one on, and of its frames,
  until another replaces it or `""` removes it. What it logs and throws is
  listed at its own URL, `browser-control-mcp://init_script`.
- `open_tab` (#384): `isolated: true` opens the tab as a new visitor, with
  cookies, storage, cache and service workers of its own, which go when it
  closes, without starting another browser: 20 clean loads one after another
  take 2.2 s on Chrome and 3.1 s on Firefox, against 6.8 s and 40.5 s with an
  instance each. The pages it opens share them, and `list_tabs` marks such a
  tab. On Chrome `enable_proxy_auth` needs a call with its `tab_id`.

### Changed

- `tools/list`: an optional switch that is off by default no longer says so
  (`Default: false.`), which makes room for the new arguments; one that is on
  says it (`Default: true.`).
- README, "Usage concepts" (#385, #386): how a Playwright script attaches to
  an instance's Chrome with `connectOverCDP` while the server keeps using its
  tabs, for a check repeated many times or in parallel, and the limits:
  `noDefaults: true` keeps the server's tabs as they are. The description of
  `open_instance` says so in a few words.

### Fixed

- `--help` (#377): the `perf` tool group names `lighthouse_report`, and
  `emulation` `virtual_authenticator`, as the README does.
- `restart_browser` (#380): the description of `features` says that a restart
  without it keeps the instance's presets, and that `[]` clears them; it said
  "Default: none".
- `navigate` (#376): the tabs a relaunch for `copy_cookies` would close are
  listed at the pages they show, in the order of `list_tabs`. They were listed
  at the URL each was opened with, so the user was asked to confirm closing
  blank tabs.
- `open_instance` (#378): a Firefox it launches has its debugger tools, its
  WebSocket frames and `send_rdp_request` also when the default instance is
  attached with `--firefox-port` and no `--firefox-rdp-port`. They were refused
  for want of a debugger port it has.
- `list_tabs` (#375): on Firefox a tab that went back from a `#fragment` to
  the page without one is listed at that page. The list kept the URL of the
  tab's last event, and Firefox sends none for that move; it now asks the
  browser, as on Chrome. `get_css_styles` and `lighthouse_report` (without
  `url`) read the same URL.
- `set_breakpoint` (#381): on Chrome the line an inline script starts on,
  after its `<script>` tag, takes a breakpoint without a `column_number`, by
  URL, hash or script id, as on Firefox; the call said that the line had no
  code. One set there before the page loads was said to wait for the script and
  was never bound: it is now, as the script comes. What the script runs at once
  may have run by then, on that first load.
- `get_css_styles` (#379): on Firefox it takes an element in a frame of
  another origin (`f2e5`, `f2 >>> css`), as the input tools and Chrome do. It
  said "Element not found".
- `open_tab`: on Chrome it answers once the tab's debugger is on. On about two
  tabs of three it answered before, and what a debugger tool set next
  (`pause_on_exceptions`, `set_breakpoint`, `pause_on_load`) was undone:
  nothing paused. It is kept too on a popup slow to answer.

### Development

- `AGENTS.md` (#385, #386) describes the code there is, the tool table in
  `src/handler/registry.rs` and each browser's handlers. It named a `Backend`
  trait, a `src/tools/` directory and mocks that do not exist.

## [1.17.0] - 2026-12-23

Eleven fixes and no new tool. WebMCP works again on Chrome 158 and 159,
`search_scripts` lists every match, and on Chrome `get_css_styles` reads an
element in a frame of another origin. The others are mostly replies that
said something else than what had happened: a breakpoint that could not
pause, a browser said to be stopped or restarted that was not, a dialog
nobody named.

### Fixed

- `--enable-webmcp` (#367): the Chrome it launches has WebMCP on again.
  Chrome 158 and 159 know the feature as `WebMCP`, a name the server did not
  give, so no page could register a tool. The older names stay for the
  Chromes that use them (checked on Chrome 148, 151, 158 and 159).
- `get_css_styles`: on Chrome an element in a frame of another origin
  (`f1 >>> #price`, `f1e5`) has its styles. Every such call failed with "DOM
  agent needs to be enabled first".
- `restart_browser`: a Firefox attached with `--firefox-port` is not
  restarted, as on Chrome and as its description says: the call fails and
  says how to connect again. It only connected again, dropping the tabs' ids,
  and answered "restarted successfully". Found while fixing #374.
- `search_scripts` (#368): on both browsers every match is listed, not the
  first of each script only, which nothing said. At most 50, or one
  per script when more scripts than that have one: past that each script
  keeps its first ones, as many as leave room for the others', and a note
  says that more were left out.
- `call_stack` (#369): a pause on `throw undefined` has `"exception":
  "undefined"` on both browsers. Chrome had no `exception` field, and Firefox
  said `null`, as for `throw null`.
- `set_breakpoint` (#372): on Chrome a line without code (a comment, an
  empty line) fails, as on Firefox and as its description says, and names the
  next line with code. Chrome set it there, and only the changed
  `line_number` told.
- `handle_dialog` (#370): on both browsers the reply names the dialog the
  page opened as the one before it closed, in its first line and as
  `next_dialog`; it read as if the page were free. Closing the last dialog
  now takes about 100 ms.
- `set_breakpoint` (#371): on Firefox a breakpoint set before its script
  loads says that it pauses only if `column_number` is a breakable position:
  0 on an indented line was reported as set and never paused. Firefox takes
  no breakpoint without a column, so it is said, not moved as on Chrome; the
  error for a missing column says which one to give.
- `step_over`, `step_into`, `step_out` (#373): on Chrome a step that ends
  `pause_on_load`'s pause with the page running takes its `debugger;` out of
  the tab's new documents, as `resume` does: a later `navigate` paused there.
- `stop_browser` (#374): on a Firefox attached with `--firefox-port` the
  reply says that the server only disconnected and that the browser keeps
  running, as on Chrome; it said "stopped successfully".
- `snapshot`, `find_in_snapshot` and any tool given a selector in a frame of
  another origin: on Chrome, a dialog the page opened while they read it was
  waited for 10 to 30 s, and the last said that the frame was not known. They
  now fail at once naming the dialog, as the other tools do. Found while
  fixing #370.
- `webmcp_list_tools` (#367): on a page without the WebMCP API the empty
  list says so, and why it can be missing, instead of "WebMCP is active".

## [1.16.0] - 2026-12-22

`emulate` on Firefox takes the colour scheme, reduced motion, print media
and network throttling (#366), so a test on a slow network or in the dark
theme runs on both browsers. Firefox's touch and CPU are not emulated:
those options still fail, each saying why.

### Added

- `emulate` on Firefox (#366) takes `color_scheme`, `reduced_motion`,
  `media` and `network_throttling`, as on Chrome: they were refused. The
  colour scheme goes over WebDriver BiDi (Firefox 159 or later), the other
  three over Firefox's debugger port, which a launched Firefox has. The
  three network profiles have Chrome's numbers and a download takes the
  same time on both browsers; what differs (a cached or a mocked response
  is throttled too) is in `docs/BEHAVIOUR.md`.

### Changed

- `emulate` on Firefox: `mobile`, `forced_colors`, `cpu_throttling` and
  `cpu_performance_tier` still fail, each now with its own reason. A call
  this Firefox cannot serve whole (no debugger port, a version without the
  option) fails before any of it is applied.
- `lighthouse_report` on Firefox names the tab's own `network_throttling`
  in `conditions` and in its note, as the load runs with it.
- The documentation says that Chrome can drop `emulate`'s `media` at a
  navigation, which it did before too: give it again once the page loaded.

### Fixed

- Firefox: a debugger tool whose connection was lost said that the next
  call reconnects, which it does not for the tabs already open. It now says
  what was lost with it and to open a new tab.

## [1.15.0] - 2026-12-22

The issues filed against 1.14.0 (#358 to #365), all fixed. With `--local`,
accepting the `beforeunload` that held a navigation no longer leaves the
tab on a remote page; `handle_dialog` names each dialog of a chain on
Firefox; `wait_for` checks the page's text and URL whatever frame its
`selector` is in; `get_css_styles` gives an inherited rule its ancestor's
distance; a control its `<fieldset>` disables is told disabled; the
insights' CLS is the largest session window; Chrome's `jpeg` and `webp`
captures default to quality 100; and on Firefox a link to a 204 or a
download drops none of the last 3 navigations.

### Fixed

- `--local` (#360): on both browsers `handle_dialog` accepting the
  `beforeunload` that held a `navigate`, a `reload` or a history move left
  the tab on the page it reached, though not local (after a redirect, or on
  a history entry). The accept now checks where the tab ends, as those
  calls do: it fails naming the origin and the tab goes back to
  about:blank, any dialog or pause of that page closed first. It waits up
  to 30 s for the move (5 s without `--local`): a redirect answered after
  5 s was followed unchecked too. `leave_matrix.py` adds 23 cells with
  `--local` (1.14.0 failed 22 on each browser).
- `handle_dialog`: on Firefox, accepting a `beforeunload` could name
  about:blank as the page reached, when the move was to another site, and
  after a history move `list_tabs` went on giving the page left. Both found
  by `leave_matrix.py`.
- `capture_screenshot` (#362): on Chrome a `jpeg` or `webp` capture without
  `quality` was encoded at Chrome's own default, 80, not the 100 its schema
  gives (Firefox's default). It is now asked for.
- `upload_file` (#364): on both browsers a file input disabled by an
  ancestor `<fieldset disabled>` took the file: only the input's own
  attribute was read. It is now refused, as `click_element` and
  `fill_input` refuse such a control. The same mechanism left `snapshot`
  without `[disabled]` on such a control, and on the options of such a
  `<select>`, and had `audit_page` count it as a target: both now ask the
  browser. `disabled_matrix.py` holds 7 ways of disabling a control to the
  page's `:disabled` in the five tools (1.14.0 failed 3 on each browser).
- `profile_page_performance` `insights` (#359): `cls.score` added up every
  layout shift of the page, so two shifts 1.5 s apart of 0.062 each read
  0.123 with a finding. It is now the largest session window (1 s gap, 5 s
  at most), as web.dev defines CLS, by the same code as
  `lighthouse_report`'s metric, whose insights it corrects too; `culprits`
  are that window's shifts.
- `get_css_styles` (#361): with `include_inherited` an ancestor's rules
  were numbered as listed, so a grandparent's rule had `distance` 1 when
  the parent had no rule, or none of the `properties` asked for. Each now
  has the ancestor's own distance. `cascade_matrix.py` adds 8 cells (gaps,
  a filter, a shadow root, a slot, an iframe; 1.14.0 failed 7 on each
  browser).
- `get_network_logs` (#358): on Firefox a link to a 204 or to a download
  dropped the oldest of the last 3 navigations, though it shows no
  document (#356's fix gave it back a place only once the next navigation
  started). The oldest is now dropped once a navigation shows its document.
  `document_matrix.py` adds 7 ways after three pages (1.14.0 failed 3 on
  Firefox).
- `handle_dialog` (#363): on Firefox, when a handler opens a dialog as the
  last one closes, the next was often forgotten, so the call that closed it
  answered `"dialog": null` (and a tool called meanwhile was not told of
  it), and a call sent at once answered that no dialog was open. The next
  dialog is now kept, on both browsers, and waited for up to 200 ms.
  `dialog_matrix.py` adds 6 chains (1.14.0 failed all on Firefox).
- `wait_for` (#365): on both browsers, with a `selector` in a frame of
  another origin (`f1e5`), `url`, `text` and `text_gone` were checked in
  that frame too, and the reply gave its URL. They are now the page's, and
  only the selector is looked for in the frame. `wait_text_matrix.py`
  adds 18 cells (1.14.0 failed them all on each browser).
- The test server of `outcome_matrix.py` builds its `Location` header from
  a number, not from text of the request (code scanning alert 12). Not in
  the published binary: the text was checked to be digits.

## [1.14.0] - 2026-12-20

The issues filed against 1.13.0 (#353 to #357): three fixes, and two
(#354, #355) that are the browser's text, so the README now says the
console and network logs carry what the browser reports. `cookies` no
longer matches a `domain` that is a trailing part of an IP address; on
Chrome a redirected request's hops take their own headers; and on Firefox
`current_navigation_only` keeps the page after a link to a 204 or a download.

### Changed

- README: the console and network logs carry what the browser reports
  ("Scope of the convenience features", "Reporting issues"). A message's
  text, how a value in it is written, and a request's headers, status and
  failure reason are the browser's: how they read on Chrome and on
  Firefox, or in the browser's DevTools, and what a browser reports wrong
  or incomplete, are not bugs of this server. A message or a request the
  server loses, or a field it takes from another one, still is. The README
  no longer says that a console call has the text Chrome's console gives
  it (#355 quoted it), nor that the feature matrix states each difference
  of wording.
- Dependencies: `tokio` 1.54.2, `tracing` 0.1.45, `tracing-subscriber`
  0.3.24 and `psl` 2.1.279 (Dependabot's #350).

### Fixed

- `cookies` (#353): a `domain` that is a trailing part of an IP address
  (`0.0.1`, `1`) selected the cookies of `127.0.0.1`, and `delete` removed
  them: a cookie's domain was matched by its suffix only. It is now
  matched as RFC 6265 domain-matches, and an IP address, which has no
  subdomains, only whole. `cookie_matrix.py` gets and deletes each kind of
  cookie by the page's host and by a part of its address (44 cells; a
  part of the address failed on 1.13.0).
- `get_network_logs` (#357): on Chrome the final response of a redirected
  request could list the headers of its 302 hop (`Location`), and its
  request the hop's `Cookie`: a redirect's hops share Chrome's request
  id, and the headers Chrome reports in its ExtraInfo events, which name
  no hop, were kept by request id and merged into whichever hop was
  logged. Each hop now takes the next ExtraInfo of each kind, in the order
  Chrome sent them, as Chrome's DevTools pairs them, and a hop Chrome says
  has none takes none. `outcome_matrix.py` redirects 15 requests a page
  makes as it loads (1.13.0 failed 4 of them on Chrome).
- `get_network_logs` (#356): on Firefox, after a link to a 204 or to a
  download, `current_navigation_only` listed that request alone, and no
  longer the page still shown or its requests: Firefox's requests were
  split as a navigation started, Chrome's as it commits. On Firefox a
  navigation's requests are now the current ones once its document is
  shown (its commit or its load, or at once for a page the back-forward
  cache restores, which fetches none), and one that shows no document
  leaves its request with the page's, as on Chrome, without taking one of
  the 3 navigations kept. `document_matrix.py` checks
  `current_navigation_only` in every way a tab gets its document, and two
  ways it keeps it: a link to a 204 and to a download (21 ways; 1.13.0
  failed the two on Firefox).

## [1.13.0] - 2026-12-19

The issues filed against 1.12.2 (#344 to #352), and what the new matrix
for `emulate` found: `virtual_authenticator` adds a virtual CTAP2 WebAuthn
authenticator to a Chrome tab; on both browsers `-0` has its value `0`; on
Chrome a console call's format is read as Chrome's console reads it and on
Firefox each argument is listed on its own; a scope past the chain of a
deep frame names its scopes; `scroll` cuts the element's box by the
ancestors that clip it; a `<select>`'s unknown value is not echoed; and
`emulate` keeps each tab's own, telling a Chrome popup what holds its
locale and time zone (`emulate_matrix.py`).

### Added

- `virtual_authenticator` (#349), in the `emulation` group, Chrome only: a
  virtual CTAP2 WebAuthn authenticator on the tab, so an agent can
  register a passkey on a test site and sign in with it, and check what
  the site does when the user is not verified. `action: "add"` (`transport`
  `usb` or `internal`, `has_resident_key`, `has_user_verification`,
  `is_user_verified`) returns its `authenticator_id`, `action: "remove"`
  removes it; one per tab, kept across its navigations. Firefox refuses it
  with a capability error: WebDriver BiDi has no virtual authenticators.

### Fixed

- `evaluate_js` and `evaluate_on_call_frame` (#352): `-0` had `value: null`,
  as a value without a JSON form, though `JSON.stringify(-0)` is `"0"`. Its
  value is now `0`, with the description `-0`, on both browsers.
  `value_matrix.py` has the cell, and one for `-Infinity`.
- `emulate` (#351): on Chrome a page's popup of its site reads the
  locale and time zone its opener was given and was refused its own with
  Chrome's raw `Timezone override is already in effect`, and its reset
  failed there, sending nothing after it. Chrome holds one locale and one
  time zone per renderer process, which the two tabs share: the refusal
  now says so and names the tab that emulates one, the popup's reset goes
  on past what it does not hold, and the README states the limit.
- `emulate`: on Firefox a reset took back the geolocation permission of
  an origin another tab still emulated a position for (a popup of the
  page's site), whose page was then asked again and waited. It now leaves
  it until that tab is reset. Found by the new `emulate_matrix.py`, which
  gives each of 7 options to two tabs (another origin, a popup) and checks
  that each keeps its own.
- `evaluate_on_call_frame` (#345): on Chrome a `scope` past the chain of
  a frame past the 50 `call_stack` lists failed with Chrome's raw error
  (`Could not find scope with given number`): the chains were kept for the
  listed frames only. The pause now keeps each frame's id with its chain,
  so frame 60 fails naming its scopes, as frame 10 does.
- `scroll` (#348): with a `selector`, `element_in_view` was `true` for an
  element an `overflow: clip` ancestor hid whole: only the viewport cut
  its box. The box is now cut by each ancestor that clips it too (in its
  containing-block chain, through shadow roots), and such an element is
  reported still outside the viewport. `tree_matrix.py` has a `scroll`
  column.
- `fill_input` and `fill_form` (#346): a value no option of a `<select>`
  has failed repeating it ("has the value or label 'x'"), though both
  promise never to echo the text. The error now lists the options without
  it; on a `<select multiple>` it names the line by its number.
- `get_console_logs` (#344): on Chrome a call with a format,
  `console.log('%s is %d years', 'Bob', 42)`, was listed as written with
  the values after it (`%s is %d years Bob 42`). A first argument that is
  a string is now read as Chrome's console reads it (`%s`, `%d`, `%i`,
  `%f`, `%o`, `%O`, `%c`, `%%`), by one formatter for every feed: on
  Firefox, which substitutes the format itself, what it leaves (`100%%`
  alone) reads as on Chrome, in its workers too.
- `get_console_logs` (#347): on Firefox an object logged with a value
  WebDriver BiDi does not serialize (a `Map`, an `Error`) lost its values,
  `Object(1) Map(0)`: the whole call fell back to Firefox's own text. Each
  argument is now listed on its own, `{k: 'alpha7'} Map(0)` and
  `{k: 'alpha7'} Error: e`. `console_matrix.py` has 10 new cells; Firefox
  skips two, whose format it substitutes in its own way (README).

## [1.12.2] - 2026-12-17

The issues filed against 1.12.1 (#341 to #343): three fixes.
`evaluate_on_call_frame` reaches on Chrome a frame past the 50
`call_stack` lists, as Firefox does; on Firefox `set_breakpoint` says a
breakpoint is bound when the script is loaded, also right after
`navigate`; and a tab `open_tab` opened in the background that ends up
the active one is brought to the front (`pipelined_matrix.py`
`background-close-active`).

### Fixed

- `evaluate_on_call_frame` (#341): on Chrome a `frame_index` past the 50
  frames `call_stack` lists was refused, the error naming 50 as the
  stack's size; the pause kept the ids of those 50 only. It now keeps
  those of the innermost 20 000 frames, more than Chrome's stack holds,
  so frame 60 of an 83-frame stack is evaluated as on Firefox. Past the
  stack, the error on both browsers names its size and, past 50, says
  `call_stack` lists the innermost 50.
- `set_breakpoint` (#343): on Firefox, right after `navigate`, about half
  the replies said a loaded script was not loaded (`resolved: false`, "not
  bound yet... check the URL"), and the breakpoint then paused. The
  watcher can announce a script after its thread lists it: the column
  came from the threads' lists, `resolved` from the announcements alone.
  One list of the loaded scripts now gives the URL, the column and
  `resolved`.
- `open_tab` (#342): on Firefox a tab opened with `background: true`
  while a `close_tab` sent with it closed the active tab became the
  active one (`active: true`, `list_tabs`) but stayed hidden, so no tab
  was shown. A tab that open_tab leaves active is now brought to the
  front, also one opened behind. `pipelined_matrix.py` has the case
  (`background-close-active`); 1.12.1 failed it on Firefox.

## [1.12.1] - 2026-12-16

1.12.0's code, released with the fix for the repository's two code
scanning alerts, which were in a test script. No change in behaviour from
1.12.0.

### Development

- The page server of `tests/differential/cookie_matrix.py` names the
  cookie itself (`c<n>`, from the cell's number in the URL) instead of
  writing the query's `name` into the `Set-Cookie` header, where a line
  break split the header (CodeQL `py/http-response-splitting` and
  `py/cookie-injection`). The server listens on `127.0.0.1` only while
  the matrix runs, and is not part of the crate.

## [1.12.0] - 2026-12-16

The issues filed against 1.11.0 (#336 to #340): two fixes and three
features, each with the matrix that covers its family. `get_css_styles`
gives no position to a rule written in no source (`sheet_matrix.py`, 24
cells), and a `get_network_logs` clear removes what it returns and
nothing else, whatever the filters (`clear_matrix.py`, new, 21 cells).
`snapshot` gives a section's `<header>` and `<footer>` the browser's
`sectionheader` and `sectionfooter` roles (`role_matrix.py`, new), and a
heading the level the browser computes with `headingoffset`, which
`heading-order` compares (`heading_matrix.py`, new). `open_tab` takes
`background: true` to open a tab behind the one shown.

### Added

- `open_tab` `background: true` (#340): opens a tab behind the one shown,
  and leaves the tab the tools act on and the one the browser shows as
  they were (an agent opening a page to compare used to call `switch_tab`
  after, and Chrome had hidden its tab meanwhile). The reply's `active`
  says whether the new tab is the active one: it is when no tab was. On
  Chrome its page is hidden, as any tab in the background.
  `background_matrix.py` runs each input action on a tab opened so and
  checks the tabs active and shown, the page's visibility, the history,
  and a session with no tab; `pipelined_matrix.py` opens such tabs at
  once. To keep the default tool list within its budget (now 19 593
  bytes), `close_tab`'s, `switch_tab`'s and `get_network_logs`'
  descriptions leave to their parameters what those already say.

### Changed

- `snapshot` (#338): a `<header>` or `<footer>` inside an `<article>`,
  `<aside>`, `<main>`, `<nav>` or `<section>` is `sectionheader` or
  `sectionfooter`, as both browsers' accessibility trees give it, instead
  of `banner` or `contentinfo`: a page of articles listed each card's
  header as a banner of the page. Firefox 162 gives these roles too
  (bug 1893684), and Chrome 158 does. `role_matrix.py` (new, in
  `make e2e`) checks the role of a header or footer in 22 places against
  the browser's accessibility tree, and a page of articles; 1.11.0 failed
  13 on Chrome and 12 on Firefox.
- `snapshot`, `audit_page` and `lighthouse_report` (#339): a heading's
  level is the browser's where it has `:heading()`, which `headingoffset`
  and `headingreset` change (Firefox 162: an `<h1>` in a
  `<section headingoffset=1>` is level 2, up to level 9), else its tag's
  as before (Chrome 158 has neither); `aria-level` still comes first.
  `heading-order` compares those levels: on Firefox it listed a card's
  heading under an offset as skipping a level, and missed a skip an
  offset made. `heading_matrix.py` (new, in `make e2e`): 8 pages checked
  against Chrome's accessibility tree and Firefox's levels, for
  `snapshot`, `heading-order` and `lighthouse_report`; 1.11.0 failed 5
  on Firefox.

### Fixed

- `get_css_styles` (#336, after #332): a rule the page's script added
  with `insertRule` had, on Firefox, the position of where its own text
  was parsed (`line_number: 0, column_number: 0`, where the sheet's first
  rule is written), and Chrome placed a constructed sheet's rules, and
  those of an inline `<style>` the page changed, in a text of its own. A
  rule written in no source now has no position on either browser. As
  Firefox does not say which rules of a sheet the page changed are still
  those of its source, it gives none to any rule of such a sheet.
  `sheet_matrix.py` checks each rule's position too and has 10 more cells
  (rules inserted, deleted and set, in a `<link>`ed sheet, a group rule,
  an inline `<style>` and a constructed sheet): 24 cells; 1.11.0 failed 3
  on Chrome and 10 on Firefox.
- `get_network_logs` (#337): a `clear` with `ws_direction_filter` returned
  a closed socket's `closed` line but kept it while frames of the other
  direction were left, so the next call listed it, and the next clear
  returned it, again. A close a `clear` returned is no longer listed; the
  connection is forgotten once none of its frames is left.
  `clear_matrix.py` (new, in `make e2e`) runs `clear` with each filter,
  and two clears one after the other, and wants the next call to list
  what the call before listed less what the clear returned: 21 cells;
  1.11.0 failed 7 on each browser.

## [1.11.0] - 2026-12-15

The issues filed against 1.10.0 (#329 to #335), most of them the next of
a family 1.10.0 had covered with a matrix, so each matrix grows with the
cells that missed them, and one new one covers the sheets
`get_css_styles` names. A name from an element's content or its label is
walked as the browser's accessible-name computation walks it, so
`snapshot` names change on some pages (an icon button named by `::before`,
a link holding only an image, `text-transform`) (`name_matrix.py`, 80
cells); `snapshot` lists a visible child of a `visibility: hidden` parent
and keeps to `depth` at a frame of another origin; `get_performance_metrics`
`Frames` counts `<object>` and `<embed>` documents (`tree_matrix.py`, 104
cells); Firefox's `get_css_styles` tells a rule's sheet by every rule of
it (`sheet_matrix.py`, new, 14 cells); and `get_console_logs` lists
nothing twice, nor anything a `clear` removed, after a back-forward-cache
restore (`document_matrix.py`, 19 cells).

### Fixed

- `snapshot` and `audit_page` (#329, after #322 and #326): a button,
  link or other element named by its content, and a field named by its
  `<label>`, took its `innerText`, which has no CSS generated text and
  no open shadow root: an icon button named by `::before` had no name,
  and `button-name` (or `link-name`) listed it though the browser names
  it. The content and the labels are now walked as the browser's
  accessible-name computation walks them, as `aria-labelledby` already
  was (`attr()` and alt text in generated text, images, hidden and
  `aria-hidden` parts, `text-transform`; a label without the field it
  holds). `name_matrix.py` now also names buttons and links by their
  content and fields by their labels: 80 cells; 1.10.0 failed 19 on
  each browser.
- `snapshot` (#334): with `depth`, a frame of another origin at the last
  level shown had a "not readable" line under it, one level deeper than
  `depth` allows. The frame is not read below the last level.
- `snapshot` and `find_in_snapshot` (#335): a `visibility: visible`
  element inside a `visibility: hidden` parent was left out with the
  whole subtree, though the browser shows it. An element hidden by its
  `visibility` alone now gives no line, and each child is shown or not by
  its own. `tree_matrix.py` has the place; 1.10.0 failed its snapshot
  cells on both browsers.
- `get_css_styles` (#332, after ISSUE-86): on Firefox, which names a
  rule's sheet only by an id, two sheets holding one identical rule had
  every rule of the second named after the first, as the page looked for
  one rule of each sheet. It now looks for every rule of each sheet, one
  sheet per id, and names a sheet it cannot read (another origin) when
  it is the only one. On Chrome a constructed sheet's rules named no
  sheet; they now name the element's document, as on Firefox.
  `sheet_matrix.py` (new, in `make e2e`) holds 14 ways two sheets share
  rules; 1.10.0 failed 11 on Firefox and 1 on Chrome.
- `get_console_logs` (#330, #331, after #327): a page restored from the
  back-forward cache reports again what it logged before it was left. On
  Chrome, a dedicated worker's message came back as the tab's `[info]`
  copy, and a frame of another origin's, which Chrome reports again after
  the restore's commit, was listed twice; on Firefox, a message a `clear`
  had removed came back, as the replay was told only from what the
  console still held. A message is now told from what the tab reported
  (its stamp, level and first line), whatever a `clear` or the bound
  removed since, and the tab's copy of a watched worker's message counts
  as reported. `document_matrix.py` has 4 more ways (a worker, frames, a
  `clear` before leaving) and lists a message once whatever its level;
  1.10.0 failed 3 on Chrome and 1 on Firefox.
- `get_performance_metrics` `Frames` (#333, after #328): the documents of
  `<object>` and `<embed>` elements were not counted. The page's windows
  are now walked as the browser counts them (`window.length` and
  `window[i]`), with the frames of open shadow roots, which it leaves
  out; Firefox's `Nodes` counts their documents too. `tree_matrix.py` has
  two more columns; 1.10.0 failed 13 cells on Chrome and 16 on Firefox
  there. Closed shadow roots, and on Chrome an `<embed>` in a shadow
  root, give the page no window to count.

## [1.10.0] - 2026-12-14

The issues filed against 1.9.0 (#326 to #328), each the second of a
family 1.9.0 had patched, so each now comes with the matrix that covers
it. A name from `aria-labelledby` is walked as the browser's
accessible-name computation walks it (`name_matrix.py`, 41 cells);
`audit_page` counts the console errors of the document shown, also of a
page restored from the back-forward cache, on both browsers, and
`get_console_logs` lists a restored page's messages once
(`document_matrix.py`, 15 cells); `get_performance_metrics` `Frames` on
Chrome is the page's frames, counted in the page as on Firefox, not
Chrome's counter of its renderer's frames (`tree_matrix.py` holds the
exact count).

### Fixed

- `snapshot` and `audit_page` (#326, after #322): a button labelled
  through `aria-labelledby` by a label hidden with `visibility: hidden`
  (rendered, so its `innerText` is empty), or by a text field, had no
  name, and `button-name` listed it though the browser names it. Each
  element `aria-labelledby` (or `aria-describedby`) names is now walked
  as the browser's accessible-name computation walks it: a field's value
  or selected options, CSS generated text, open shadow roots and slots,
  the hidden and `aria-hidden` parts left out, and the whole text of an
  element hidden itself. `name_matrix.py` (new, in `make e2e`) holds 41
  ways of labelling a button to the name in the browser's accessibility
  tree on both browsers; 1.9.0 failed 15 of them on each.
- `audit_page` `errors-in-console` (#327, after #323): on Chrome, the
  error a page restored from the back-forward cache logged in `pageshow`
  was not counted, as Chrome reports the restore's commit after the
  page's messages; on Firefox, which reports no commit for a restored
  page, the page before stayed the current one, so its errors were
  counted. A document is now the current one from when Chrome clears its
  contexts, and on Firefox from the top-level document its debugger
  announces; the check counts what it logged since it was shown, loaded
  or restored. Both browsers report a restored page's earlier messages
  again: `get_console_logs` listed them twice (`[x2]`), and now lists
  each once. `document_matrix.py` (new, in `make e2e`) holds 15 ways of
  getting a document on both browsers; 1.9.0 failed 5 on each.
- `get_performance_metrics` `Frames` on Chrome (#328, after #325): it was
  Chrome's counter of the frames of the page's renderer process, 2 to 5
  for a page without frames, and a frame of another origin added 2 where
  Firefox counted 1. `Frames` is now the page and every frame under it,
  counted in the page by the same snippet on both browsers; a page that
  does not answer within 2 s leaves it out, with a note.
  `tree_matrix.py` holds the exact count in each place of the tree, and a
  frame of another origin holding one: 1.9.0 failed those 7 cells on
  Chrome.

## [1.9.0] - 2026-12-13

The issues filed against 1.8.0 (#321 to #325). Input actions sent at
once run in the order they came: the stdio transport now notes each
one's place as it reads it, as the SDK runs every request in a task of
its own. `profile_page_performance` reads the main frame's timings on
Chrome, not an iframe's; `audit_page` counts the current document's
console errors only, and names a button labelled by an image as the
browser does, as `snapshot` now does too; Firefox's
`get_performance_metrics` counts every frame and the open shadow roots.
`pipelined_matrix.py` adds `input-order` and `tree_matrix.py` a column
for `get_performance_metrics`.

### Fixed

- `profile_page_performance` on Chrome (#321): on a page with an iframe
  that finished after the main document, DCL, Load and FCP were the
  iframe's (717 ms where the page's DCL was 8 ms), as every frame's marks
  were read and the last won; without a reload, the iframe's navigation
  was taken for the page's. The timings are now the main frame's, counted
  from its own navigation in the trace (as `lighthouse_report` reads
  them), and a trace in which only an iframe loaded reads the page's
  timings from the Web Performance APIs.
- `audit_page`'s `errors-in-console` (#323): the audit of a clean page
  failed with an error an earlier page of the site logged, or the
  document before a reload, as the console keeps the tab's messages
  across them. It now counts the current document's errors only, on both
  browsers; `get_console_logs` still lists them all.
- A name from `aria-labelledby` took only the text of the elements it
  names (#322): a button labelled by an `<img alt="Download">` had no
  name, and `audit_page` listed it under `button-name` though the
  browser names it. Each element named now gives its own name (its
  `aria-label`, an image's `alt`, an input button's value, its text or its
  descendants'), in `snapshot` and `find_in_snapshot` too, and so does
  `aria-describedby`.
- `get_performance_metrics` on Firefox (#325): `Frames` counted the top
  document's direct child frames only, and `Nodes` left out shadow roots
  and frames, so a nested iframe or 500 nodes in a shadow root changed
  neither, where Chrome counts both. `Frames` now counts every frame
  under the page, and `Nodes` the open shadow roots and the frames of the
  page's origin, walked as every other tool walks the tree; the README
  states what is left out. `tree_matrix.py` adds the column.
- Input actions sent at once ran one after another, but not in the order
  they came (#324, after #254): the SDK runs each request in a task of
  its own, and the tasks reached the instance's mouse and keyboard in
  whatever order the scheduler ran them, so ten clicks landed in a
  different order on every run, on both browsers. The server now notes
  each input action's place as the stdio transport reads it, and an
  action waits for those that came before it on its instance; actions on
  another instance do not wait. `pipelined_matrix.py` adds `input-order`
  (clicks and keys mixed).

## [1.8.0] - 2026-12-12

The issues filed against 1.7.0 (#316 to #320), and the findings left
from it. `cookies` deletes a Partitioned cookie on Chrome and replaces the
page's cookie on Firefox; `get_css_styles` takes a shorthand's longhands
from the browser. Input actions on a tab in the background answer as fast
as in front on both browsers, as the watch of the page settling now runs
on the server's clock, and no longer count the browser's favicon request.
`chrono` (unmaintained) left the dependencies, and `serde` moved off its
yanked release. `mock_route`'s `resource_type` on a worker's script and
`set_breakpoint`'s scheme-less url state what Chrome does. New test
matrix: `cookie_matrix.py`; `make regressions` holds the reproductions
of #274 to #320.

### Changed

- `mock_route`'s `resource_type` on Chrome (#319): a worker's own script
  (dedicated, module or shared) and a module worker's imports are of no
  kind a route can be narrowed to, as Chrome 158's `Fetch` domain calls
  them `Other` (its `Network` domain, which `get_network_logs` reads, calls
  them `Script`), so a `Script` route let them through while Firefox
  blocked them. Nothing in the paused request tells them apart, so the
  README now states it as a limit; a route without `resource_type` takes
  them. `route_type_matrix.py` adds six cells of worker loads, holding
  both browsers to what they do (`importScripts` and a worker's `fetch()`
  are taken on both).
- `set_breakpoint`'s description said a `url` without a scheme, with no
  such script loaded, bound on Chrome to the first such script that
  loads; Chrome binds it to each one, as it does any `urlRegex`
  breakpoint (#320: `/x/late.js` and then `/y/late.js` both paused). The
  description now says so.
- Dependencies: `serde` 1.0.230 (1.0.229, in the lock file, was yanked),
  `rust-mcp-sdk` 1.1.1 and `psl` 2.1.276 (Dependabot's #315).

### Fixed

- Input actions on a tab in the background answered after 1 s or more:
  a hidden page's timers and frames come at 1 s wake-ups. On Firefox every
  action took 1 s, as the watch of the page settling waited with the
  page's own timer; it is now read from the server every 10 ms. On Chrome,
  which holds a mouse move until the page's next frame, a tab some seconds
  in the background took 1 s for a click, up to 2 s for a hover and 3.4 s
  for a drag: while the action runs the page is now also drawn, by a
  screencast of 1 by 1 pixel nothing reads. Both answer in 60 to 80 ms when
  nothing reacts, as in front. `background_matrix.py` adds the seven
  actions one after another on a tab 3 s in the background, each within
  600 ms; 1.7.0 failed 7 on Firefox and 2 on Chrome.
- `fill_input` in an editor that puts its caret back with a timer once
  focused (CodeMirror) could leave the text split on Chrome (`ch-typedri`
  for `rich-typed`, in 4 of 20 fills on a page just loaded; 1.6.0 and
  1.7.0 alike): a page whose window had not the focus got it with the
  first key, and its focus handlers' timer ran between the next keys.
  An input action on such a page now focuses it first, as one on a tab in
  the background, and a fill lets the page run what its focus queued
  before typing: 0 of 60.
- An input action right after a navigation could count the browser's
  favicon request among its own and wait for it: on Firefox 162, 3 clicks
  of 8 said `The page reacted (1 request(s))` and waited 130 to 260 ms.
  The browser's own requests (Chrome: `Other` with an initiator `other`;
  Firefox: destination `image` without an initiator type) are no longer
  the action's; `get_network_logs` still lists them.
- `cookies` (#316, #317):
  - Chrome: `delete` of a Partitioned (CHIPS) cookie said it was deleted,
    but Chrome kept it and the page still sent it: `Network.deleteCookies`
    is now given the cookie's partition key.
  - Firefox: `set` of a cookie the page already had added a second one
    of the same name, domain and path, and the page sent both (`c1=old;
    c1=new`): the cookie went to the tab's partition, which names the
    page's origin, and the page's own cookies are not there. It now goes
    to the tab's user context, and replaces the page's cookie.
  - The new `tests/differential/cookie_matrix.py` (in `make e2e`) checks
    `get`, `set` and `delete` on nine kinds of cookie (set by the page's
    script, by a header, with a path, a `Domain`, `Max-Age`, `Secure`,
    `HttpOnly`, `SameSite=None`, `Partitioned`) against what the page's
    requests send: 26 cells per browser, all pass; 1.7.0 failed 1 on
    Chrome and 8 on Firefox.
- `get_css_styles` told a shorthand and its longhands by their names
  (#318): `border-color` and `border-top-color`, `inset` and `top`, `gap`
  and `row-gap`, `font` and `line-height`, `place-items`, `columns` and
  `border-radius` with theirs got no note that they were not compared,
  `properties: ["gap"]` dropped a `row-gap` declaration and its computed
  value, and `outline` with `outline-offset` was noted though they set
  nothing in common. The page's browser now says which longhands each
  property declared or asked for sets (each set to `initial` in a style
  of no document); the note names every pair, at most 5.
  `cascade_matrix.py` has 13 cells of shorthands; 1.7.0 failed 9 on each
  browser.

### Security

- `chrono` is no longer a dependency: it is unmaintained
  (RUSTSEC-2026-0543, no patched version). `get_custom_events`' event
  `timestamp` is written with `time`, which `rust-mcp-sdk` already built
  with its formatting; it is still RFC 3339 in UTC, now ending with `Z`
  instead of `+00:00`. Five crates left the build with it.

## [1.7.0] - 2026-12-12

The issues filed against 1.6.0 (#305 to #314), and the causes behind the
issues filed since 1.0.0. New: `click_element` and `hover` list the
outline lines that changed while they ran (`report_changes`),
`mock_route` narrows a route to a kind of request (`resource_type`), and
`snapshot` marks a field with `aria-required="true"` as `[required]`. An
input action whose handler opens a dialog answers at once what it did,
also on a tab in the background, and on Chrome a command the page must
answer is no longer sent while a dialog is open. `get_css_styles` ranks
`!important` declarations by layer and says what its `overridden` mark
does not compare. `wait_for` sees a text node of a shadow root, and the
snippets that read the page's tree share one walk. The README now states
each tool's contract, and the new `docs/BEHAVIOUR.md` the cases measured.
New test matrices: `dialog_matrix.py`, `cascade_matrix.py`,
`wait_text_matrix.py`, `route_type_matrix.py` and `tree_matrix.py`.

### Added

- `click_element` and `hover` take `report_changes: true` (#312): the
  reply then lists the `snapshot` lines that changed while the call ran
  (`+` a new line, with its ref; `-` one that is gone), so a menu that
  opened or a message that appeared shows without a `snapshot` call. The
  outline is read before the action and once the page settled, without
  any field's value, and compared without refs; `none` when nothing
  changed; past 20 lines or 2 000 characters it points to `snapshot`; not
  compared when the page navigated, when a dialog or a pause blocks it, or
  past 500 000 characters of outline. A call that does not ask pays
  nothing. Measured on Chrome 158 and Firefox 162: a menu a handler
  inserted, a text a style change revealed, an alert a fetch brought and
  a tooltip a hover showed are listed on both. The two reads added to a
  click, on Chrome and Firefox: 1 and 6 ms on a page of 100 paragraphs,
  14 and 50 ms on one of 3 000, 130 and 300 ms on one of 20 000; the
  instance's other input actions wait meanwhile. The default tool list
  went from 19 627 to 19 622 bytes (five texts shortened).
- `mock_route` takes `resource_type`, to narrow a route to one kind of
  request besides its URL glob (#313): `Image`, `Script`, or `Fetch` /
  `XHR`. `{url_pattern: "*", resource_type: "Image", abort: true}` blocks
  every image without failing the document. The kind is the one the
  browser tells as it holds the request; Chrome calls a `fetch()` it
  holds `XHR` (measured on Chrome 158), so `Fetch` and `XHR` are one kind
  on both browsers. A request of another kind falls through to an older
  matching route or to the network; `list_routes` shows a route's kind.
  The new `route_type_matrix.py` (in `make e2e`) checks it on both
  browsers.
- `snapshot` marks a field `[required]` also from `aria-required="true"`,
  on the roles WAI-ARIA 1.2 gives it to (a custom `combobox`, a
  `textbox`, a `searchbox`, a `checkbox`...), not only from the native
  `required` (#314). `aria-required="false"`, and a role without it (a
  button), are not marked; a field with both is marked once.

### Changed

- The README states each tool's contract (what it does for an ordinary
  call, and its limits) and no longer the cases measured: the long notes
  of 22 rows of the feature matrix, the paragraph on input actions, the
  list of the checks of `make e2e` and two passages of "Usage concepts"
  moved, whole, to the new `docs/BEHAVIOUR.md`, and each row links to its
  notes. The README went from 132 KB to 98 KB, its feature matrix from
  59 KB to 29 KB. Of the 43 bugs of #264 to #314, 27 quoted a sentence of
  the README that a rare case broke, and 15 of the 20 sentences traced
  had been written by an earlier fix. "Reporting issues" says what the
  notes are: what was observed, on the versions they name, corrected
  there when it no longer holds. "Scope of the convenience features"
  gained the outline (`snapshot`) and the audits (`audit_page`,
  `lighthouse_report`). `AGENTS.md` rule 14 now keeps a fix's
  measurements out of the README.
- `get_css_styles`: the `overridden` mark is documented as what it is, the
  server's own reading among the declarations of one property ("Scope of
  the convenience features"), and a reply that lists a shorthand and one
  of its longhands now ends with a note naming both and pointing to
  `computed`: `#t { margin: 0 }` over `div { margin-top: 40px }` left
  both unmarked, though the computed `margin-top` is `0px`. The cascade
  is the browser's to work out, and this is the family of #308: the mark
  is kept as a hint, and no shorthand table was added.
- One walk of the page's tree. The snippets that read it (the outline of
  `snapshot`, its modal finder, `wait_for`'s text, `inspect_dom`'s
  serialisation, the hit test through frames, `audit_page`'s ancestors)
  each walked the shadow roots and slots with code of their own, and five
  issues came of it (#267, #286, #290, #291, #311). They now share
  `util::js::COMPOSED` (the roots under a scope, the children and the
  parent of the flat tree, the hit test through shadow roots), and the
  new `tree_matrix.py` (in `make e2e`) puts a text, a button and an image
  in seven places of the tree for nine reads: 60 cells on each browser.
  No reply changes.

### Fixed

- `click_element`, `press_key` and the other input actions on a Chrome tab
  in the background (#305): an action whose handler opened a dialog (an
  `alert`) answered after 10 s, noting the dialog, where on the tab in
  front it answers at once. The page, shown to itself while the action
  runs (#298), was hidden again with a command the dialog kept Chrome from
  answering until the command timeout. That command is now sent without
  waiting for its answer, and Chrome runs it once the dialog closes: the
  click answers in about 20 ms and the page is hidden again after
  `handle_dialog`.
- `wait_for`: a text that is a text node of an open shadow root (not
  inside an element) was never seen, and the wait timed out (#311); and
  the text of a hidden element of a shadow root was seen (`innerText`
  gives all the text of an element that is not rendered). A root's shown
  text nodes are now read, and its elements only when rendered. The new
  `wait_text_matrix.py` (in `make e2e`) checks 10 places of a shown or
  hidden text: 1.6.0 failed 4 on each browser; all pass on both.
- `snapshot`: an element whose click handler a script set as a property
  (`el.onclick = f`) was a `text:` line without a ref; it is now
  `clickable`, as one with an `onclick` attribute (also `ondrop` and
  `ondragover`; the body's handler does not count). A listener added
  with `addEventListener` cannot be seen from the page: the README now
  says such an element, without a pointer cursor, has no ref (#310).
- README: `capture_screenshot`'s `full_page` limit is 16 384 CSS pixels
  per side, not image pixels: at a device pixel ratio of 2 the image of a
  page 9 050 px tall is 18 100 px tall, complete, with no note (#309). The
  note of a cut capture says CSS px too.
- `get_css_styles` marked the applied `!important` declaration of an
  earlier `@layer` `overridden` and a losing one applied (#308): among
  `!important` declarations the layers rank the other way round. The
  server now ranks them as CSS Cascade 5 does (an earlier layer first,
  nested and anonymous layers included, the unlayered rules last, the
  `style` attribute's first), and in one rule a later declaration of a
  property beats an earlier one (the earlier was marked applied). The new
  `cascade_matrix.py` (in `make e2e`) checks the unmarked declaration
  against the browser's computed value in 10 cases: 1.6.0 failed 5 on
  each browser; all pass on both.
- A dialog that opens between two commands of a tool (a timer of the
  page), on Chrome: no event announces it again, and the tool went on
  sending. Chrome answers what the page must answer once the dialog is
  closed, so the call waited for the 10 s command timeout; and it answers
  mouse and key events at once, dropping them, so a `drag` during which a
  timer opened a dialog answered "Dragged" for a drop the page never got.
  A command the page must answer is no longer sent while the tab's dialog
  is open: the tool fails at once, naming the dialog and `handle_dialog`,
  as when one is open as it starts. Which commands need the page was
  measured on Chrome 158 with an `alert` open; those the browser process
  answers itself (`Fetch`, `Target`, `Browser`, `Storage`, `IO`,
  `Tracing`, the cookies, the tab's history) are still sent, and no
  longer taken for interrupted when a dialog opens as they run.
  `dialog_matrix.py` gained a drag and a long text with a dialog a timer
  opens: 1.6.0 failed the drag on Chrome. Firefox 162 answers a command
  sent while a dialog is open (it runs a script, and drops a key), so
  nothing waited there and no guard was added: `docs/BEHAVIOUR.md`, "A
  page that cannot answer", has both measurements.
- A call that failed with `Command <method> timed out after 10s` (either
  protocol's wording) now adds what the server knows of the tab that
  explains it: a dialog open on it, a crashed page, a pause in the
  debugger.
- An input action whose dialog reached the tab's state a moment after the
  action answered could wait 2 s for the tab to close (seen once in 300
  runs of a key opening an `alert` on a background Chrome tab): the state
  is read again first.
- `emulate` with `reset` on one Chrome tab revoked the geolocation another
  tab was given: that tab's page then read `PERMISSION_DENIED` (#306).
  Chrome grants the permission for every origin of the browser, and a
  reset took back every permission. A reset now leaves it while another
  tab of the instance emulates a position, and takes it back once none
  does.
- Input actions whose handler opens a dialog (#307 and its family): the
  new `dialog_matrix.py` (in `make e2e`) runs each input action against a
  handler opening a dialog, on the tab in front and in the background, on
  both browsers. 1.6.0 failed 23 of its first 26 cells on Chrome and 18
  on Firefox; all 30 pass on both.
  - `fill_input` on a `<select>` or a date, time, range or colour input
    whose `change` handler opens a dialog failed saying the call did not
    finish, though the value was set (#307). It now succeeds, noting the
    dialog: the option or value is set first, and the page's events are
    sent apart. A dialog as the field is readied fails saying nothing was
    typed. One while typing fails saying the field may hold only part of
    the text: Chrome drops the keys sent while a dialog is open, and
    Firefox those it sends while one a timer opened is open.
  - `fill_form`: a field after which the page opened a dialog ends the
    form, noted at its last field, else failing with the fields not
    filled; it failed at that field saying the call did not finish.
  - `hover` whose hover handler opens a dialog: Chrome failed saying the
    call did not finish, Firefox after the 10 s command timeout. It now
    succeeds, noting the dialog. A click on such an element fails at once
    saying nothing was clicked (Firefox: 10 s), as do `drag` from it and
    a `scroll` wheel on it.
  - `drag` whose drop handler opens a dialog failed saying the call did
    not finish; it now succeeds, noting the dialog.

## [1.6.0] - 2026-12-10

The issues filed against 1.5.0 (#298 to #304). Input actions on a tab in
the background answer at once on Chrome (they took 5 to 15 s) and a
drag in about 1 s on Firefox (10 s). On Chrome, a click fetching a
`no-store` response the page never reads settles, a 401 with a `Bearer`
challenge is a page rather than a login, and `back` from a failed first
navigation fails without moving. On Firefox, a late copy of a console
message no longer comes back after a `clear`, and a request of an
earlier navigation gives its bodies (Chrome says why its response body
is gone). On an attached Chrome, the first `get_network_logs` of a tab
notes the requests it missed. On both browsers, a history move or a
reload onto a page that fails again fails as `navigate` does. New test
matrices: `body_matrix.py` and `background_matrix.py`.

### Fixed

- `navigate` with `history` and `reload` onto a page whose server does
  not answer (the entry of a navigation that failed): on Chrome `forward`
  answered "Went forward" and `reload` "Page reloaded." on the error
  page; on Firefox `forward` took 10.5 s to say "Went forward", and
  `reload` failed with an empty URL, `()`. Both now fail as `navigate`
  does, with the network error and the URL, at once: Chrome's document
  request failed without an answer (its log says so), and Firefox sends
  `network.fetchError` for the move's document before it answers the
  move. `navigation_matrix.py` gained both cells: 1.5.0 failed both on
  each browser; all 32 cells pass on both.
- `get_network_logs` on an attached Chrome (`--port`): the note that the
  requests sent before the connection are not captured came only when
  `get_network_logs` itself made the connection; after a first
  `get_console_logs` it answered `0 request(s)` with no note (#304). A
  tab whose web page loaded before the connection is now marked when it
  is registered, and its first `get_network_logs` reply carries the note,
  whichever tool connected; a blank start page, a page a tool opened, or
  a tab that navigated since, gets none.
- Input actions with the `tab_id` of a tab in the background: on Chrome
  `click_element` and `hover` answered after 5 to 7 s, `drag` after 15 s
  (#298), and on Firefox `drag` after 10 s. Chrome holds a mouse move for
  a page until the page draws, which a hidden page never does: the move
  answered after 5 s (measured on Chrome 158). On Chrome the page is now
  shown to itself while the action runs
  (`Emulation.setFocusEmulationEnabled`) and hidden again after; the tab
  stays in the background. Firefox's drag replays an HTML5 drag by
  script with a 40 ms pause between steps, which a hidden page's timers
  stretched to 1 s: on a hidden page each step now waits for a task. The
  new `background_matrix.py` runs each input action on a background tab:
  1.5.0 failed 5 of 7 cells on Chrome (5 to 15 s) and the drag on
  Firefox; all pass on both, Chrome answering in under 0.6 s and Firefox
  in about 1 s.
- Input actions on Chrome: a click that fetched a response not to be
  stored (`Cache-Control: no-store`) that the page never reads waited the
  full 1 s and said the page was still changing (#299): Chrome never
  sends `loadingFinished` for such a response (measured on Chrome 158).
  A response whose body all arrived (`Network.dataReceived` reached its
  `Content-Length`, counted as received for an encoded body) now counts
  as finished: the click settles in about 120 ms, as on Firefox. One
  sent in chunks has no length to tell, and the README says it still
  holds the wait. `make e2e` clicks such a button on both browsers.
- `get_network_logs` with `request_id` on Firefox: a request of an
  earlier navigation, still listed, gave no request body (#301), and on
  both browsers no response body, with no reason. Firefox keeps both
  across navigations (measured on Firefox 162, same site and another),
  and the server asked for the current navigation's only: it now asks
  for every listed request's. Chrome drops a tab's response bodies when
  it navigates (measured on Chrome 158), and such a request now says so
  in `response_body_omitted`. The new `body_matrix.py` reads a POST by
  its id on its page and after one, two and a cross-site navigation:
  1.5.0 failed 6 of 8 cells on each browser; all pass on both.
- `get_console_logs` and `get_issues` on Firefox: a message whose first
  copy a `clear` had removed came back when the other feed's copy came
  (BiDi's and the debugger's, which the first log call on a tab starts
  and which replays the page's messages): after a `get_console_logs`
  then a `get_issues` `clear`, the console listed a CSP report and the
  Quirks Mode warning again (#300; #288 and #292 were the same family).
  The copies now pair in a list of their own, whatever the console and
  the issues still keep: a late copy joins its first one where it is
  kept, and is listed nowhere else. A test runs every order of a
  console `clear`, an issues `clear`, the console's bound and the late
  copy, for an issue and a plain message (98 cases; 1.5.0 failed the
  plain message after a console `clear`), and `make e2e` checks both
  clears on both browsers.
- `navigate` with `history` on Chrome, from the error page of a tab's
  first navigation (an `open_tab` or `navigate` that failed): `back` went
  to the page the tab was created with and failed with a raw "Inspected
  target navigated or closed" (#302). Chrome commits its error page a
  few milliseconds after it answers the navigation, and refuses to read
  the tab's history until then ("Not attached to an active page", #294),
  so 1.5.0 moved through the page's own `history.go`, which knows no
  creation page. Now a navigation that failed answers once its error
  page stopped loading (at most 1 s), and a history move whose history
  Chrome refuses reads it again for at most 1 s: the move goes as from
  any page, and `back` there fails without moving, as on Firefox.
  `navigation_matrix.py` gained `back` after a failed first navigation
  and after a failed `open_tab`: 1.5.0 failed both on Chrome; all pass
  on both browsers.
- `navigate`, `reload` and history moves on Chrome: a page answered 401
  with a `Bearer` challenge (or `Negotiate`, or a scheme of an API's
  own) failed as asking for HTTP authentication, with advice credentials
  in the URL cannot follow, although Chrome showed the page (#303). Only
  a `Basic`, `Digest` or `NTLM` challenge asks for a login, as both
  browsers measured; Chrome reads the first challenge of each
  `WWW-Authenticate` header, Firefox every one, and the README says so.
  The error names the challenge that asks for the login, not the first
  one. `navigation_matrix.py` gained a cell per kind of challenge and the
  reload and back cells of a `Bearer` page: 1.5.0 failed 7 on Chrome; all
  pass on both browsers.

## [1.5.0] - 2026-12-09

The issues filed against 1.4.0 (#290 to #297). `click_element` takes the
side mouse buttons `back` and `forward`. On Firefox, a point click
reaches a frame of another origin in a shadow root or under a CSS
transform, `get_issues` keeps an issue past the console's bound, and
accepting the `beforeunload` of a history move names the URL reached.
On Chrome, `navigate` with `history` works from a failed navigation's
error page, a point click over a frame that just loaded reaches it, and
input actions after the last tab closed no longer wait 2 s. On both
browsers, `reload` and history moves onto a page that now asks for HTTP
authentication fail naming it. `audit_page` reads a layer painted in an
open shadow root as a text's background. Four dependencies with
advisories are updated.

### Added

- `click_element` takes the side mouse buttons, `button: "back"` and
  `"forward"` (#297): the page gets trusted `mousedown`, `mouseup` and
  `auxclick` with button 3 and 4 (CDP's `back` and `forward` buttons,
  WebDriver's 3 and 4), measured on Chrome 158 and Firefox 162. On
  Chrome their click also moves the tab in its history unless the page
  cancels its `mouseup`; on Firefox it does not. They click once
  (`click_count` over 1 is refused), and `--local` refuses them, since
  the page a history move reaches is not checked there: `navigate` with
  `history` is the way. `make e2e` checks both buttons on both browsers.

### Fixed

- `audit_page` contrast: a layer painted in an open shadow root was not
  read as a text's background, since the document's hit test names only
  the shadow host: white text slotted into a shadow root's black wrapper
  was listed as `#ffffff on #ffffff` (#290), and text in a shadow root
  had only its ancestors read. Each shadow host under the text now has
  its shadow root's own elements there read too, above it, through nested
  shadow roots. `tests/differential/contrast_matrix.py` puts a text over
  one layer in 12 places (an ancestor, a sibling, the shadow root the
  text is slotted into, a nested one, the host, the light tree or an
  outer shadow root under text in a shadow root, a translucent layer):
  1.4.0 failed 6 on both browsers; all pass.
- `click_element` and `hover` at a point (`x`, `y`) on Firefox: a frame of
  another origin in an open shadow root did not get the input, which went
  to the top document, and a frame under a CSS transform got it at the
  point in the top viewport, not in its own (#291). The frame is now found
  through open shadow roots, and the point in it is the one the browser
  maps it to, through the transforms of the frame and its ancestors.
  `tests/differential/frame_point_matrix.py` puts such a frame under a
  point in 15 places: 1.4.0 failed 6 on Firefox; all pass on both
  browsers.
- `click_element` and `hover` at a point on Chrome: over a frame of
  another origin that had just loaded, the input sometimes reached the
  top document instead (about 1 click in 10 right after `open_tab`, and
  the first click after a `navigate`; 1.4.0 too, found by `make e2e`):
  Chrome routes a point's input by what the page drew. The viewport is
  now read once the page drew two frames (at most 100 ms).
  `frame_point_matrix.py`'s `right-after-load` clicks such a frame as
  soon as `navigate` answers, in 20 fresh loads: 1.4.0 failed the first;
  all pass on both browsers.
- `get_issues` on Firefox: an issue was no longer listed once the page
  logged 1000 more console messages (#292), since Firefox's issues were
  read from the console, which keeps its newest 1000. They are now kept
  apart from the console as they come (as Chrome keeps its Issues
  panel's): neither a console `clear` (#288) nor the console's bound
  removes them, and a report repeated past the 200 kept makes room by
  its own oldest copy, not by another report.
- `handle_dialog` on Firefox: accepting the `beforeunload` that held a
  history move (`navigate` with `history`, or the page's
  `history.back()`) waited 5 s and said no navigation committed, though
  the tab had moved (#293): Firefox announces no commit for such a move.
  The move is now also seen in the tab's URL, and the reply names it at
  once.
- `click_element` on Firefox: a link or a form's submit button whose
  navigation met a `beforeunload` failed saying the dialog opened "while
  running input.releaseActions", though the click happened; it is now
  noted in a successful reply, as when the dialog opens during the click.
- Input actions: a dialog that opened after the action's last command
  answered, before the page was watched to settle, was in no reply, and
  the watch waited for its limit (Chrome, a `history.back()` meeting a
  `beforeunload`); it is now noted, once, and a page a dialog blocks is
  not watched.
- Input actions on Chrome: once `close_tab` closed the last tab, each
  input action in a tab opened afterwards waited 2 s for Chrome to
  announce that tab, which it never does on the same connection (target
  discovery was on already); a tab registered is no longer awaited.
- `navigate` with `history` on Chrome: from the error page of a
  navigation that failed (a refused connection), `back` and `forward`
  failed with a raw "Not attached to an active page" (#294), as Chrome
  does not read the history of its error page. The page's own
  `history.go` now moves the tab there, and a move that starts no
  navigation within 1 s says there is no entry. `navigation_matrix.py`
  goes back after a failed navigation: 1.4.0 failed it on Chrome; it
  passes on both browsers.
- `reload` and `navigate` with `history` onto a page that now asks for
  HTTP authentication (its session expired): on Chrome they answered
  "Page reloaded." or "Went back to" with status 401, and on Firefox a
  history move failed with a raw `browsingContext.traverseHistory`
  error (#295). They now fail naming the scheme and realm and how to log
  in, as `navigate` to a URL does: on Chrome every navigation reads the
  document's response (a 401 with a `WWW-Authenticate` challenge), and on
  Firefox a history move watches for the challenge as `navigate` and
  `reload` do. `navigation_matrix.py` reaches such a page by a URL, a
  reload and a move back or forward (the test site's `/session`, whose
  session expires): 1.4.0 failed 3 on Chrome and 2 on Firefox; all pass.
- `tests/differential/leave_matrix.py` leaves a page with a
  `beforeunload` handler in 8 ways (`navigate`, `reload`, a `history`
  move back or forward, the page's link, form, `location.href` and
  `history.back()`): accepting the dialog must name the URL reached.
  1.4.0 failed 5 on Firefox; all pass on both browsers.

### Security

- Dependencies with known advisories are updated to their fixed patch
  releases (#296): `serde_json` 1.0.157 (RUSTSEC-2026-0649, -0650 and
  -0659; `Cargo.toml` now asks for at least 1.0.157, so a `cargo install`
  without the lock file gets it too), `rustls-webpki` 0.103.16 and
  `webpki-root-certs` 1.0.10 (CVE-2026-111943), and `rustix` 1.1.6
  (RUSTSEC-2026-0486). No other package of `Cargo.lock` changes.

## [1.4.0] - 2026-12-08

The issues filed against 1.3.1 (#286 to #289). On Chrome, a debugger
step that answered `paused: false` no longer pauses the next script when
another breakpoint is set. On Firefox, `click_element` and `hover` at a
point over a frame of another origin act in that frame, and a
`get_console_logs` `clear` no longer removes the issues `get_issues`
lists. `audit_page` no longer lists elements hidden from assistive
technology across a shadow root or a slot. `pin-project-lite` 0.2.17,
yanked, is replaced by 0.2.19.

### Fixed

- `step_out`, `step_over` and `step_into` on Chrome: a step that answered
  `paused: false` left the page with nothing armed only when no other
  breakpoint was set; with one set (in code that does not run), the next
  script paused at its first line, `evaluate_js` failing with "paused in
  the debugger" (#289). Chrome keeps such a step armed: its pause, which
  no step waits for, is now resumed at once, and the tab's breakpoints
  stay on. `tests/differential/step_matrix.py` runs each way also with
  another breakpoint set: 1.3.1 failed the three ways leaving the frame on
  Chrome; all ten cells pass on both browsers.
- `click_element` and `hover` at a point (`x`, `y`) on Firefox: over a
  frame of another origin the input went to the top document, which got
  the click instead of the frame's element (#287). The input now goes to
  that frame's browsing context, at the point in its viewport, through
  same-origin frames and nested frames of another origin, as Chrome does.
- `get_issues` on Firefox: a `get_console_logs` `clear` also removed the
  issues `get_issues` listed, since Firefox's issues are read from its
  console messages (#288). The messages a console `clear` removes that
  read as issues are kept for `get_issues` until its own `clear`, or the
  tab moves to another site, as Chrome keeps its issues apart. The copy
  of such a message that Firefox's other feed sends later joins the one
  kept, not the console, and `get_issues` `clear` covers the millisecond
  of the last issue it returned: that copy, stamped with microseconds
  where the first had milliseconds, listed the issue again.
- `audit_page`: an image, button, field or link in the open shadow root
  of an `aria-hidden="true"` or `inert` host was listed as failing, as
  `closest()` stops at the shadow root (#286). The audit now goes up the
  flat tree (out of a shadow root to its host, into the slot an element
  is assigned to) for `aria-hidden`, `inert` and `aria-disabled`, and for
  the layers under a text's contrast check.

### Development

- `pin-project-lite` 0.2.17, yanked from crates.io, is updated to 0.2.19
  in `Cargo.lock`.

## [1.3.1] - 2026-12-08

1.3.0's code, released again after a CI fix: its continuous integration
run failed on macOS in a test, so 1.3.0 was not published to crates.io
(its GitHub Release, Homebrew formula and npm package are out). No change
in behaviour from 1.3.0.

### Development

- The hermetic test of a debugger step that ends running
  (`a_step_that_did_not_stop_is_ended`) waits for the `resume` it checks:
  the RDP mock's extra answer to the `interrupt` let the step return
  before the mock recorded it, which failed on macOS.

## [1.3.0] - 2026-12-08

The issues filed against 1.2.0 (#280 to #285). `click_element` and
`hover` take a viewport point (`x`, `y`) instead of a selector, for a
spot in a canvas, and `upload_file` takes the `<label>` of a file input.
On Firefox, `evaluate_js` code that declares a function named
`performance` or `String`, or opens with a hashbang, runs (1.2.0 said
the page navigated, or failed), and `history.back()` while the code
awaits is said as a navigation; a debugger step that leaves the
outermost frame no longer pauses the next script. On Chrome, a step
after the last breakpoint was removed keeps its pause.
`pause_on_exceptions` says that Firefox pauses only on thrown values,
and on Firefox 162 the performance insights leave `render_blocking`
null. Some replies change: tools/list no longer repeats the shared
`selector` description.

### Added

- `upload_file` takes the `<label>` of a file input as well as the input:
  the files go to the input the label is for (its `for`, or the input it
  wraps), as the browser associates them, so a styled label over a hidden
  input can be named as the agent sees it (a snapshot ref or a selector).
  The input's own checks apply, the errors name the label, and the reply
  names the input. A label of another kind of field keeps the error
  (#285).
- `click_element` and `hover` take `x` and `y` instead of `selector`: a
  point of the top-level viewport in CSS pixels, for a spot in a
  `<canvas>`, a map or a large SVG, or one seen in a screenshot. The mouse
  moves there and presses with the same trusted events, `button`,
  `click_count` and `modifiers` as for an element, and dialogs and pauses
  are noted as for an element. Nothing is checked at the point, and the
  reply names the point, not what got the input. A point outside the
  viewport, `x` without `y`, or a point with a selector is refused before
  any input (#284).

### Changed

- tools/list: an argument `selector` whose description only said "A
  snapshot ref (e12) or a CSS selector." (`click_element`, `fill_input`,
  `hover`, `wait_for`) no longer repeats it: the instructions' Selectors
  rule says it, and more, as for `instance_id` and `tab_id`.
  `open_instance`'s `browser` no longer names the protocols nor repeats
  the instructions' advice to prefer Chrome. The default tool list,
  with `x` and `y` added, is 19 627 bytes (was 19 649).
- `pause_on_exceptions` on Firefox: the README, the description and the
  reply now say what Firefox pauses on. Its debugger pauses only where a
  value is thrown: `uncaught` on a throw nothing catches (not one inside
  an async function), `all` on every throw, and neither on a promise
  rejected without a throw (`Promise.reject()`, an executor's
  `reject()`), which Firefox's debugger has no pause for. The README
  ticked Firefox for "`uncaught` (and unhandled rejections)", which only
  Chrome does; the Firefox column is now `partial` (#282).

### Fixed

- `evaluate_js` on Firefox: code declaring a top-level function named
  `performance` or `String` (as `function performance() {}`) failed saying
  the page navigated, and code opening with a hashbang line (`#!...`)
  failed with a `SyntaxError`. The 1.2.0 check that the code runs in the
  document it was sent to read those globals, which the code's own
  declarations replace before its first statement runs, and came before
  the hashbang, which only counts first. The check now reads the
  document's stamp from a property of `document` that is not enumerable
  (`browser-control-mcp document`), and comes after the hashbang line and
  the directive prologue. Code opening with a hashbang line also awaits
  at its top level now, on both browsers (#280).
- `evaluate_js` on Firefox: code calling `history.back()` while it awaited
  failed after 10 s saying it had not finished (with `timeout_ms`, after
  5 s saying the page navigated): Firefox restores a page from its
  back-forward cache without committing a document. Once a navigation
  starts, the call now also fails saying the page navigated as soon as
  the tab shows another document, as on Chrome (#281).
- `profile_page_performance` and `lighthouse_report` insights on
  Firefox: `render_blocking` stays `null`, with a note. Firefox 162 added
  `renderBlockingStatus`, but calls a stylesheet and a synchronous script
  of the head non-blocking, where Chrome calls them blocking, so the
  insights said nothing blocked rendering (an empty list).
- Debugger steps on Firefox: a step leaving the outermost frame (`step_out`
  from a function a timer called, `step_over` or `step_into` past its end)
  answered `paused: false`, but Firefox's debugger then paused in the next
  script to run, so the next `evaluate_js` failed saying the page paused
  at line 0. A step that does not stop within its 2 s is now ended: the
  thread is interrupted and resumed, which drops what the step armed
  (#283).
- Debugger steps on Chrome: after the tab's last breakpoint was removed
  while paused, a step's pause was resumed at once (as the page's own
  `debugger;` statements are without breakpoints): `step_over` answered
  `paused: true` with a location while the page ran on, and the next step
  said the debugger was not paused. A step's pause is now kept until
  `resume`.

## [1.2.0] - 2026-12-06

Fixes for the issues filed against 1.1.1 (#274 to #279). On Firefox,
`evaluate_js` code that navigates the page while it awaits runs once:
Firefox retried the interrupted command and ran the code again in the
next document, up to 10 times; and a form it submits is reported as a
navigation as the new document commits, as on Chrome. On Chrome, a long
`evaluate_js` keeps its promise while other calls end, and `close_tab`
calls sent at once for one tab close it once. `get_network_logs` judges a
body sent in chunks by the size the browser reports. The `evaluate_js`
description and the README now say what code run as a function body
returns and keeps. Some replies change: the extra `close_tab` calls for a
tab another call is closing now fail.

### Changed

- `evaluate_js`: the description says the value is the last expression
  statement's, as the README does. It said "the last statement", and
  code that runs as a function body (a top-level `await`, `let`, `const`,
  `class` or `return`) ending in an `if`/`else` gave `undefined`, not the
  value of the branch that ran; `return` gives it (#277). "As in a
  console" is gone from it for the same reason.
- README: a `var` (or a function declaration) in code that runs as a
  function body, with a top-level `await`, `let`, `const`, `class` or
  `return`, ends with the call, as its other declarations do; the README
  and the 1.1.1 entry said it stayed global. `window.name = value` keeps
  a value between calls (measured on both browsers, #279).

### Fixed

- `evaluate_js` on Chrome: a call awaiting its promise past 10 s
  (`timeout_ms`) failed with "CDP Error: ... Could not find object with
  given id" when another `evaluate_js` ended meanwhile: every call held
  its objects in one group, and the call that ended released it. Each
  call now has a group of its own, as have `get_issues` and the closed
  shadow roots `snapshot` reads (#275).
- `close_tab` on Chrome: calls sent at once for one tab each reported
  closing it (Chrome answers every close of a page it is closing with
  success). One call now closes it; the others fail saying another call
  is closing it, or that the tab is gone, as on Firefox (#274).
- `evaluate_js` on Firefox: code that navigated the page while it awaited
  ran again in the next document, up to 10 times: Firefox retries a
  command a navigation interrupts (`remote.retry-on-abort`, on by default
  since Firefox 132), which runs the code again in whatever document the
  tab shows (measured on Firefox 161: code assigning `location.href` ran
  11 times, the first run and the 10 retries, and code submitting a form
  3 times, the last in the page a later `navigate` loaded, which it took
  away when that page had the form too). The code now only runs in the
  document it was sent to (a guard compares that document's
  `performance.timeOrigin`, read just before), so a retry throws instead
  of running it again. And a form's `submit()` while the code awaited
  gave "no result after 10 s" (Firefox left the command unanswered): the
  call now fails as the tab's new document commits, saying the page
  navigated, as on Chrome (#276).
- `get_network_logs`: a response body over 2 MB sent in chunks, without
  `Content-Length`, was fetched on Chrome (and cut to 64 000 characters),
  and on Firefox, which keeps none that large, missing without a reason.
  Its size is now the one the browser reports once the response finished
  (Chrome's bytes past the headers, Firefox's `bodySize`): over 2 MB it is
  not fetched, and `response_body_omitted` gives that size (#278).

### Development

- `tests/differential/pipelined_matrix.py`: an `evaluate_js` awaiting
  past 10 s, sent at once with quick ones, must get its value (#275);
  `close_tab` calls sent at once for one tab must close it once (#274).
- `tests/differential/eval_navigation_matrix.py` (in `make e2e`): each
  way the code of `evaluate_js` navigates the page while it awaits must
  fail saying so and run once, on both browsers (#276).

## [1.1.1] - 2026-12-05

Fixes for the errors agents met in real sessions on both browsers.
`evaluate_js` waits up to 30 s for a promise with `timeout_ms`, and code
with a top-level `const`, `let`, `class` or `return` runs as a function
body, so the same code runs twice. Errors that left the agent guessing
now say what happened and what to do: a promise not settled in time, a
page that navigated meanwhile, a Playwright selector or an XPath, a
click whose point reaches an ancestor, a hidden control with a visible
label, a `wait_for` on a hidden first match. Raw commands take their
params as a JSON object as well as its text.

### Added

- `evaluate_js`: `timeout_ms` (1 to 30 000, default 10 000) is how long
  the promise the code returns is awaited. Past one protocol command's
  10 s the promise is awaited after the command, so a loop of fetches or
  a slow page can take up to 30 s. The description no longer says that
  Chrome stops a script after 8 s and Firefox cannot: the errors say it
  when it happens.

### Changed

- `evaluate_js`: code with a `let`, `const` or `class` declared at its
  top level, or a `return` outside a function, runs as a function body,
  as code with a top-level `await` already did. Running the same code
  twice failed with "Identifier 'm' has already been declared" (a script
  kept its declarations in the page), and a `return` with "Illegal return
  statement". Such declarations now end with the call; a `var` stays
  global, and `window.name = value` keeps a value between calls.

### Fixed

- Every tool that takes a `selector`: one the browser refuses that is
  Playwright's syntax (`button:has-text("Save")`, `text=Save`, `a >> b`)
  or an XPath (`//button`) failed with the browser's bare "is not a valid
  selector", which agents writing from Playwright's habits retried in
  other Playwright forms. The error now says which it is and to name the
  element by a ref from `snapshot` or `find_in_snapshot`, or by CSS.
- `click_element`, `hover` and `drag`: an element whose point reaches
  one of its ancestors failed as "covered by 'main'", with the advice to
  close or remove `main`. The error now says why the ancestor gets the
  pointer: the element, or the ancestor it names, takes no pointer events
  (`pointer-events: none`), or the ancestor draws a layer over it (a
  `::before` or `::after`, often while the page loads). Such an element
  gets the mouse first, as a covered one does, so a control that takes
  pointer events only while hovered is still clicked.
- `click_element`, `hover` and `drag`: a hidden or off-screen control (a
  radio button styled off-screen behind its text) with a visible
  `<label>` names the label to click instead (`label[for="id"]`, or the
  label's `#id`).
- `wait_for`: a selector is checked by its first match, as the input
  tools act on it, which an agent waiting for a list's items did not
  expect (the first `li` was an empty ad slot, the products showed, and
  the wait timed out after 15 s). A timeout on a selector that matches
  several elements, the first without a visible box, now says so. And
  `state` given with a `text` and no `selector` points to `text_gone`.
- `evaluate_js`: code that navigated the page while it awaited failed
  with the protocol's words ("CDP Error: Chrome returned an error (code
  -32000): Inspected target navigated or closed", or Firefox's "no such
  frame"). The error now says the page navigated, that what the code did
  before still happened, and how to read the new page.
- `evaluate_js`: a promise that took longer than 10 s failed with "the
  expression waits for a promise that never settles", and agents read it
  as a hang. The error now says how long it waited, that what the code
  started may go on in the page, and how to wait longer (`timeout_ms`) or
  to split the work.
- `send_cdp_command`, `send_bidi_command`, `send_rdp_request` and
  `webmcp_invoke_tool`: `params` (`input`) given as a JSON object instead
  of its text failed with `invalid type: map, expected a string`, which
  clients that do not check the schema met on every such call. The object
  is taken as it is; the schema still asks for the text, which strict
  tool-calling engines take. Params that are no object are refused naming
  the argument, before the browser is asked.
- `webmcp_invoke_tool`: `input` was listed as required though it defaults
  to `{}`; it is optional, and `null` is the empty object too.

## [1.1.0] - 2026-12-05

`evaluate_js` is simpler, and fixes for the issues filed against 1.0.5
(#270 to #273). A value's JSON form now crosses the connection as the
page's own text and is returned as it is, at any depth: a value nested
more than 124 levels deep (62 on Firefox) gave `value: null` or a
timeout. A value without a JSON form (a Map, a Set, a typed array, an
Error, a cycle) is described instead of previewed, and an error is what
the browser reported, without a line and column. A tab's ref numbering
now lives as long as the tab, and `get_issues` locates an element of a
same-origin iframe from the page. Some replies change: `value` is
compact JSON, a Map is `value: null` with `"description": "Map(2)"`,
and `preview` is gone.

### Changed

- `evaluate_js` and `evaluate_on_call_frame`: a value without a JSON form
  is described, no longer previewed. A Map, a Set, a typed array and an
  Error have `value: null` and a `description` as Chrome names them
  (`Map(2)`, `Uint8Array(3)`, `TypeError: bad`), and an object
  `JSON.stringify` throws on (a cycle, a BigInt inside, a getter that
  throws, a revoked `Proxy` inside) its class and what it threw
  (`Object (JSON.stringify threw: TypeError: ...)`). The reply no longer
  has `preview`. Return `[...map]`, `Object.fromEntries(map)` or
  `e.message` for their contents.
- `evaluate_js`: an error is what the browser reported, without the line
  and column the server added: they pointed into its own wrapper as often
  as into the code (#221, #229, #251).
- `evaluate_js` and `evaluate_on_call_frame`: `value` is the page's
  `JSON.stringify` text as it is, compact, inside the pretty reply.
- README: semantic versioning covers the fields of the replies.

### Fixed

- `evaluate_js` and `evaluate_on_call_frame`: a value nested more than
  124 levels deep on Chrome, or 62 on Firefox, gave `value: null` after
  10 s, or failed after 10 s: the protocol clients' JSON parser takes 128
  levels in a message, and Firefox's protocol spends two a level. The
  page's JSON form now crosses as one string, and the reply holds it as
  it is, at any depth (#270, #271).
- `snapshot`, and every tool that gives refs: once 64 other tabs had refs
  and closed, a tab's numbering restarted at `e1`, and a ref of its
  earlier page clicked an element of the next one. A tab's numbering, and
  its frames, now go with the tab, on every way it closes (#273).
- `get_issues` (Chrome): an element of a same-origin iframe got a ref and
  a selector that named an element of the page. It is located from the
  page, as `snapshot` gives it (`iframe >>> label`, a ref of the page's
  numbering); one in a frame of another origin is named by its opening
  tag alone (#272).

### Added

- `tests/differential/value_matrix.py` adds an array nested 150 levels
  deep and an object nested 500 levels deep, and an Error.

## [1.0.5] - 2026-12-04

Fixes for the issues filed against 1.0.4 (#261 to #268). A ref of an
earlier page no longer names an element of the next one: a tab numbers
its refs across its pages. A lone surrogate (half of a UTF-16 pair) no
longer drops Chrome's connection or times out on Firefox: it reads as
U+FFFD everywhere, through `cdp-browser-lite` 0.4.5 and
`bidi-browser-lite` 0.1.10, and text the server cuts is cut between
pairs. `snapshot` hides what a modal dialog in a shadow root, or `inert`
on the body, makes inert; `evaluate_js` previews a value whose own
getter throws; `list_instances` shows the default Chrome instance's
profile. Some replies change: refs after a navigation keep counting up
(`e7`, not `e1`), and a lone surrogate shows as U+FFFD.

### Fixed

- `click_element`, and every tool taking a ref, with a ref from the page
  before a navigation acted on another element of the new page once that
  page had a snapshot: each document numbered its refs from `e1`. A tab
  now numbers its refs across its pages (and a frame of another origin
  across its documents), so a ref of an earlier page fails as stale
  (#261).
- `snapshot` and `find_in_snapshot` failed on a text longer than its cut
  (300 characters for a paragraph, 100 for a name) when the cut fell
  inside an emoji, and `web_storage get` on a value cut at 2000: the cut
  left half of a UTF-16 pair, which drops Chrome's connection and is
  lost on Firefox's (a 10 s timeout). Every text the server cuts in the
  page (also `inspect_dom`, a function's source on Firefox, the causes of
  an error in the console, the URLs of performance insights) is cut
  between pairs (#266, #268).
- `evaluate_js`: an Error whose own `stack` getter throws, and a Map
  whose subclass's `size` getter throws, had `value: null` and no
  preview, described differently on each browser: the preview read them
  unguarded. Every read of the preview is guarded (`"[Thrown: ...]"`),
  the value's own too, and a Map, a Set or a typed array is read through
  the built-in accessors, not a subclass's own `size`, iterator or
  `length` (#264).
- `evaluate_js`: a lone surrogate (half of a UTF-16 pair) in a string
  inside a returned object, array, Map or Set is U+FFFD: Chrome answered
  `value: null`, and Firefox failed after 10 s (#262).
- A lone surrogate a page made, in a string `evaluate_js` returns alone,
  throws or rejects with, in a console message, or in page text that
  `snapshot`, `inspect_dom` or `web_storage` read, dropped Chrome's
  connection (tab ids re-assigned) and was lost on Firefox (a 10 s
  timeout): the protocol clients could not parse it. It now reads as
  U+FFFD on both browsers (#262, #263).
- `snapshot` left out what a modal `<dialog>` made inert only when the
  dialog was in the document itself: one in an open shadow root left the
  whole page listed (content slotted into it, too). `inert` on the body
  or the root element, or above a `selector` scope, was not seen either,
  nor a modal dialog of a same-origin iframe. The modal is found in
  shadow roots, and containment follows the flat tree (#267).
- `list_instances` showed no `profile_dir` for the default Chrome
  instance, before or after an `--idle-timeout` relaunch (#265).

### Changed

- `cdp-browser-lite` 0.4.5 (`cdp-lite` 0.3.3) and `bidi-browser-lite`
  0.1.10 (`bidi-lite` 0.1.9): a message holding a lone surrogate escape is
  read with U+FFFD in its place, and on Chrome a message that cannot be
  parsed is skipped instead of dropping the connection.

### Added

- `tests/differential/inert_matrix.py` (in `make e2e`): a button must be
  listed by `snapshot` exactly when the browser lets it take the focus,
  for a modal dialog or `inert` in 16 places (9 of them failed before).
- `tests/differential/value_matrix.py` adds the values whose own getters
  throw and the lone surrogates inside an object or a Map.

## [1.0.4] - 2026-12-03

`--idle-timeout` (#260): the browsers the server launched headless, on a
fresh profile, are closed after a time with no tool call and launched
again when a call needs one; the first call to reach the instance says
so. Off by default: nothing changes without the flag, except that
`list_instances` shows the current port and profile of a secondary or
Firefox instance.

### Added

- `--idle-timeout <MINUTES>` (#260, after chrome-devtools-mcp 1.15.0's
  `--idleTimeout`): a browser the server launched headless, on a fresh
  profile, is closed once no tool call came for that long (`30`, `90s`,
  `30m`, `2h`; `0`, the default, never), and the next call that needs it
  launches a new one. The first call that reaches the instance gets a
  second content block saying so, once. A call in flight keeps every
  browser and one that comes during the closing waits for it; a download
  in progress keeps its browser. Attached and headed browsers,
  `--user-profile` and imported cookies are never closed.

### Changed

- `list_instances` shows the port and profile directory a secondary
  instance, or a Firefox instance, runs with now: a browser launched again
  (`restart_browser` on Chrome, or after `--idle-timeout`) kept the ones of
  its first launch.

### Development

- `stop_browser`'s stop sequence on Chrome is shared with the idle
  timeout (`stop_chrome::stop`). Tokio's `test-util` feature (a paused
  clock) is a dev-dependency.

## [1.0.3] - 2026-12-03

Fixes for the issues filed against 1.0.2 (#254 to #259). Input actions
sent at once act one after another, and a click checks its element again
with the mouse on it, so the press reaches the element the reply names.
`drag` refuses an element of a same-origin iframe and one of the page as
two documents. In `evaluate_js`, a revoked `Proxy` inside a returned
value is `"[Thrown: ...]"` on both browsers; returned alone, the call
fails with the browser's error (documented). On Firefox a console call
made without arguments reads as on Chrome. Some replies change: a
preview holding a revoked `Proxy` on Chrome (described before), a
console call that prints nothing on Firefox (no longer listed), and a
click on an element that moved under the mouse (followed, or refused).

### Fixed

- `click_element`, and the other input tools, sent at once (an MCP client
  may pipeline its calls) act one after another, in the order they came:
  on Chrome the presses and releases of clicks sent at once interleaved,
  and the page counted fewer clicks than the calls answered (20 calls, 8
  to 11 clicks). The instance's mouse and keyboard are held by one action
  at a time, with its wait for the page to settle (#254).
- `click_element` checks the element again with the mouse on it before
  pressing: an element the mouse's arrival moved (it left a `:hover` menu
  above the element, which closed and lifted it) was missed, and the
  press reached another element or none while the reply said it was
  clicked. The mouse now follows the element to its new point, at most 3
  times, then fails without a press; an element covered once the mouse is
  on it fails as covered. The same holds for `hover`, `drag`'s `from` and
  a `scroll` wheel (#255).
- `drag` refuses a `from` and a `to` in two documents when one is in a
  same-origin iframe, reached with `>>>`, as it refuses those of frames of
  another origin: it pressed in one document and released in the other,
  and answered `Dragged` (#256).
- `evaluate_js`: a revoked `Proxy` inside a returned array, Map or Set is
  `"[Thrown: ...]"` in the preview, as inside an object, on both browsers:
  on Firefox the server's own preview code threw and the call failed, and
  on Chrome the array was described without its items (#258). On Firefox,
  a read of a value that throws in the page describes the value, as on
  Chrome, instead of failing the call.
- `get_console_logs` on Firefox: `console.trace()`, `console.assert(false)`,
  `console.group()` and `console.groupCollapsed()` without arguments read
  `console.trace` and so on, as on Chrome, instead of an empty text, and a
  call that prints nothing (`console.log()`, `console.table()`) is not
  listed, as Chrome reports none; a worker's `console.groupEnd()` reads
  `console.groupEnd` (#259).

### Changed

- README: a revoked `Proxy` cannot be returned by `evaluate_js` on either
  browser (Chrome reads its `then`, Firefox's serialiser fails on it): the
  call fails with that `TypeError`, and on Firefox the error now says the
  value could not be handed over and the code ran (#257).
- README: the console calls each browser does not report (on Firefox a
  page's `console.groupEnd()` and `console.clear()`, on Chrome
  `console.countReset()`), and the level of a call, each browser's name
  for it.

### Development

- `tests/differential/pipelined_matrix.py`: clicks and keys sent at once
  must each reach the page (#254).
- `tests/differential/value_matrix.py`: a getter that throws, a revoked
  `Proxy` alone (skipped, saying why) and inside an object, an array, a
  Map and a Set (#257, #258).
- `tests/differential/console_matrix.py` (in `make e2e`), after #75, #80
  and #259: each console method, called with and without arguments, must
  be listed with the text Chrome's console gives it, or not at all when it
  prints nothing, on both browsers.

## [1.0.2] - 2026-12-02

Fixes for the issues filed against 1.0.1 (#249 to #253). On Firefox, a
JavaScript dialog a frame of the page opens is reported at once by the
action that opened it, and a move back or forward in the history gives
the document's status, as on Chrome. In `evaluate_js`, an object inside
a preview (a `Date` in a `Map`) is its JSON form. The README now says
that an error the agent's code raises in `evaluate_js` is the agent's:
the call fails with what the browser reports, and the line and column
are a hint. `evaluate_on_call_frame` on Firefox reads values through
`bidi-browser-lite` 0.1.9. Some replies change: a history move on Firefox
has `status` and `browser.navigation`, and a preview holds the JSON form
of the objects inside it where it had their own properties.

### Fixed

- `click_element`, and the other input tools, on Firefox report a
  JavaScript dialog that a frame of the page opens (a same-origin
  `<iframe>`'s `alert()`) at once, as on Chrome: Firefox names the frame,
  not the tab, in its event, and the click waited 10 s for its protocol
  timeout, then failed though it had happened (#250).
- `evaluate_js`: an object or array inside a preview (a Map's value, a
  Set's item, a property of an object with a cycle) is its JSON form, as
  when it is returned alone: a `Date` inside a Map was `{}`, and is its ISO
  string; a `URL` its `href` (#252). One without a JSON form, or with one
  over the reply's limit, keeps its own properties, as before.
- `navigate` with `history` on Firefox gives the document's `status`, and
  the note of an error status, as on Chrome: the reply had neither, and
  its `browser` was empty. It now holds the move's `navigation` id, and a
  move within the same document (`pushState`) gives its document's status
  on both browsers (#253).

### Changed

- README: an error the code of `evaluate_js` (or `evaluate_on_call_frame`)
  raises is the agent's. The call fails with what the browser reports;
  the message's wording, and the line and column the server adds when it
  can place the error, are a hint, not a promise (#251).

### Development

- `bidi-browser-lite` 0.1.9 (with `bidi-lite` 0.1.8): `evaluate_on_call_frame`
  on Firefox reads a value through their API (an evaluation on an object,
  the read of a long string) instead of sending those RDP requests itself,
  with hermetic tests against the mock's scripted evaluations (#249).
- `tests/differential/value_matrix.py` also holds each kind with a JSON
  form as the item of a Map and of a Set (#252).
- `tests/differential/navigation_matrix.py` (in `make e2e`): each way a tab
  gets its document must answer the status the server gave it, on both
  browsers (#253).

## [1.0.1] - 2026-12-01

Fixes for the issues filed against 1.0.0 (#243 to #248) and for what they
led to. The `value` `evaluate_js` returns for an object is what the page's
`JSON.stringify` gives whatever its kind (a `Date`, a `Proxy`), by one
rule for both browsers, and `evaluate_on_call_frame` on Firefox reads a
value the same way: it answered with a preview of it, ten properties of
an object. While the page is paused in the debugger, Chrome runs code with
a top-level `await` and both browsers place an error in the code. A
malformed line of the `--secrets` file no longer has its value in the
start-up error. `navigate` on Firefox keeps the status of a page with an
`<object>` document, `audit_page` reads the background painted under a
text, and Chrome lists a shared worker's script with its status. Some
replies change: a `Date`, a `Proxy` and an array-like that `evaluate_js`
returns have a `value` where they had `null`, and `get_network_logs` on
Chrome gives a request without an answer its type.

### Fixed

- `--secrets`: the start-up error for a line whose text before its first
  `=` is not a name no longer shows that text (#243). A line with a `:`
  typo or without the `=` after the name (`API_KEY: value==`,
  `export TOKEN value=x`) had its value there, and the error wrote it to
  stderr; it now names the line only. The parser's errors can hold no text
  of the file but a valid name.
- `evaluate_js` on Chrome, while the page is paused in the debugger, runs
  code with a top-level `await` as an async function, as it does when not
  paused: it ran as a plain script, and `await Promise.resolve(5)` failed
  with a `SyntaxError` that blamed the code (#245). Chrome settles no
  promise while paused, so the code runs up to its first `await` and the
  call fails at once saying so (code whose `await` is not reached returns
  its value, and an error before it is reported); the rest runs after
  `resume`, which the error now says for any pending promise, so an agent
  does not run the same code again unawares. Firefox returns the value.
- `evaluate_js` returns a `Date` as its JSON form, its ISO string
  (`{"value": "1970-01-01T00:00:00.000Z", "subtype": "date",
  "description": "Date"}`): a `Date` the expression returned itself had
  `value: null`, with a description each browser worded its own way, while
  one inside an object was its string (#246). The cause was a list of
  kinds per browser saying which objects have a JSON form; the page is
  now asked (`JSON.stringify`) for every object but the kinds whose form
  is `{}` whatever they hold, by one rule for both browsers. The same
  holes, found with the new `value_matrix.py`: a `Proxy` had `value: null`
  on both browsers and now has its target's form (the reactive state of
  a framework is one); an array-like that is no list of nodes (a
  `DOMTokenList`) had `value: null` on Chrome and is `{"0": "a", ...}` as
  on Firefox; and an object whose `toJSON` gives nothing was returned as
  each browser serialises it, and is now described (`"description":
  "Object"`). An invalid `Date` keeps `value: null` and `Invalid Date` on
  Chrome.
- `evaluate_js` on Firefox says that the expression returned or threw an
  invalid `Date`, which Firefox cannot hand over, and to return it as text
  or as a number: Firefox 161 fails `script.evaluate` itself for one (its
  serialiser calls `toISOString`), and the reply was `Firefox (BiDi)
  protocol error in script.evaluate: ... RangeError: invalid date`, which
  read as an error of the code. It cannot be a value as on Chrome: the
  same failure answers one the code returned and one it threw.
- `evaluate_js` while the page is paused in the debugger gives an error
  the line and column it has in the code: both browsers list the stack the
  page is paused in under the evaluation's own frames, and the outermost
  of them was taken for the evaluated code, so `0;\nnull.x` was `line 1,
  column 16` on Chrome 158 and `line 1, column 11` on Firefox 161, places
  of the script that had set the timer, for `line 2`. The frames under an
  evaluation are now counted with a `throw` at the top level (silent on
  Chrome; on Firefox only after an exception) and left out.
- `evaluate_on_call_frame` on Firefox returns a value as `evaluate_js`
  does. Firefox's debugger answers with a grip, which previews an object,
  and that preview was the value: an object or an array came back with its
  first ten properties or items and no word of the rest, the objects
  inside it as `"[object Object]"`, a string over 10 000 characters as its
  start followed by `…(N chars)`; a `Date`, a `URL`, a `Proxy` and every
  other object that is no plain one had `value: null`, and a `Map` no
  preview. The page functions `evaluate_js` reads an object with now run
  on it (the debugger binds it as `_self` in a second evaluation), and a
  long string is fetched whole: 33 of the 45 kinds of `value_matrix.py`
  differed from `evaluate_js`, none does (Firefox 161). Chrome already
  read both the same way.
- `get_network_logs` on Chrome lists the script of a shared worker with
  its status (`=> 200 OK [Script]`, or `404 Not Found`): it stayed
  `pending`. Chrome reports that answer to the worker's own target, which
  is no tab's, and to the tab only the `Network.responseReceivedExtraInfo`
  of it, whose status is now read for a request its own headers say is a
  shared worker's (`Sec-Fetch-Dest: sharedworker`). Firefox reports
  nothing of it on WebDriver BiDi, and lists nothing.
- `get_network_logs` on Chrome gives a request that got no answer (`pending`,
  `failed: ...`) its type too, from the request (`=> pending [Fetch]`), as
  Firefox does: the type was read from the answer alone.
- `navigate` on Firefox reports the status of a page that holds an
  `<object>` or an `<embed>` document again, and notes an error status
  (`the server answered HTTP 404`): Firefox 161 gives the
  request of such a document the navigation of the page it is in, and the
  server took it for the page's document, whose status the reply then
  lacked (found with #247).
- `audit_page` takes a text's background from what the browser has under
  the middle of the text, a layer that is not its ancestor too: white text
  over an absolutely positioned black sibling was reported as `contrast
  1.00:1 (#ffffff on #ffffff)` (#244), since only the element's ancestors
  were read, and black text on such a layer passed. Text over an image, a
  video or a canvas is counted as not checked, as text over a background
  image is. Hit testing says what is under a point of the viewport only:
  for text scrolled out of view, in a shadow root, or under an element
  that takes no pointer events, the ancestors are read as before. The same
  result on Chrome 158 and Firefox 161.

### Changed

- `evaluate_js`: the README no longer says that Firefox describes a
  function only as `function` (it gives its source, as Chrome does, since
  0.12.0), nor lists maps among the values without a `value` (they are
  previewed).
- `get_network_logs`: the README says that on Firefox the request of an
  `<object>` or `<embed>` document stays `pending` after the document
  loaded (#247): Firefox 161 sends `network.beforeRequestSent` for it and
  no event after, on WebDriver BiDi, so the server cannot know its
  answer. And that a shared worker is no target of a tab: only its
  script's request is listed, on Chrome.
- `get_network_logs`: the README no longer says that Firefox gives a fetch
  or an XHR the type `fetch` / `xmlhttprequest` (#248). Since 1.0.0 they
  are `[Fetch]` and `[XHR]`, as on Chrome, which the same row said a few
  sentences earlier.

### Development

- `tests/differential/value_matrix.py` (in `make e2e`): each kind of value
  `evaluate_js` can return must have the `value` the page's own
  `JSON.stringify` gives, or be described or previewed, with the same
  reply on both browsers (45 kinds; an invalid `Date` is skipped on
  Firefox, saying why), from `evaluate_js` and, with `--paused`, from
  `evaluate_on_call_frame` in a frame of a paused page.
- `tests/differential/outcome_matrix.py` checks that each kind of request
  is listed with its answer, not only its type (a kind a browser reports
  no answer of passed while `pending`, #247), and has the document of an
  `<object>` and of an `<embed>`, a media file and a shared worker's
  script among its kinds; what a browser does not report is skipped,
  saying why.

## [1.0.0] - 2026-11-30

First stable release. Tools, their arguments and their replies follow
semantic versioning from now on: a change that breaks them waits for a new
major version. Since 1.0.0-rc.7: Chrome pauses the requests of mocked
routes and proxy authentication in sessions of their own, so a burst of
30 000 no longer leaves some pending, and `enable_proxy_auth` enabled
again on another tab no longer hangs the first; on Firefox, request types
and at-rules are named as on Chrome (#240) and `search_scripts` finds the
inline scripts its debugger released; `snapshot` outlines every closed
shadow root on Chrome (#242); and the README says what Firefox's network
log cannot report (#241). One reply changes: the request types
`get_network_logs` gives on Firefox.

### Fixed

- `snapshot` on Chrome outlines every closed shadow root of a page within
  its 20 000-element scan: it took only the first 200, and left the
  elements of the others out without saying so (#242). 10 000 roots take
  about a second; a long outline is still cut at 50 000 characters, saying
  so.
- `get_css_styles` on Firefox names a rule's at-rules as Chrome does, in
  its order: `@supports` with its condition (it gave a bare `@supports`,
  #240), an `@import`'s media as `@media` (it gave `@import supports(...)
  ...`), no `@scope`, and a rule in `@starting-style` is not listed (Chrome
  does not count it as matching). Checked on Chrome 158 and Firefox 161
  with every kind: the same lists on both.
- Chrome: a burst of requests to a mocked route no longer outruns the
  server in a long session. Every tab shares one browser connection, whose
  events every listener reads: with more tabs, frames and workers watched,
  the task answering paused requests fell behind sooner (2000 at once left
  some pending for ever in the E2E's long session). `mock_route` and
  `enable_proxy_auth` now pause requests in sessions of their own (the
  tab's, its frames' of another origin, its service worker's) over a second
  browser connection, opened on first use, whose events are only theirs:
  30 000 requests at once settle with the debug build. A Chrome the server
  attaches to sees that second DevTools client. Firefox allows one BiDi
  session, which its routes share, so its limit is unchanged (30 000 at
  once settle on a fresh instance).
- `enable_proxy_auth` on Chrome, enabled again without `tab_id` after the
  active tab changed (or after the first tab registered), stops pausing in
  the previous tab: its handler was stopped with `Fetch` left on there, so
  that tab's next navigation waited for ever.
- `search_scripts` on Firefox finds an inline script its debugger no
  longer holds, in the page's `<script>` elements, as Chrome has done
  since #62 (`scriptId: null`, `lineInScript` and a note to reload before
  setting a breakpoint in it): one that ran could be gone from the
  debugger's sources, and a search for code visible in the page found
  nothing (an intermittent E2E failure). Not while the tab is paused.

### Changed

- `get_network_logs` on Firefox names a request's type as Chrome does
  (`[Document]`, `[Script]`, `[Stylesheet]`, `[Image]`, `[Font]`,
  `[Media]`, `[Fetch]`, `[XHR]`, `[TextTrack]`, else `[Other]`), in its
  line and in `include_details`' `resource_type`: it gave WebDriver BiDi's
  own words (`[fetch]`, `[xmlhttprequest]`, `[style]`, `[iframe]`,
  `[video]`). Measured with one page loading each kind on Chrome 158 and
  Firefox 161: the same types, but for an `EventSource`, a beacon and a
  prefetch, which Firefox gives none.
- `get_network_logs`: the README says that Firefox reports a request the
  page canceled after its response (a closed `EventSource`) as completed,
  so it reads `=> 200 OK` without `canceled by the page`, and that it
  lists no request it refuses before
  sending it (a fetch to the unsafe port 9). WebDriver BiDi says neither:
  Firefox sends `network.responseCompleted` for the canceled channel, and
  no event for the refused one (#241).

### Development

- `tests/differential/outcome_matrix.py` (in `make e2e`): a request
  answered, redirected, aborted by the page, refused, to an unknown host
  or an unsafe port, blocked by CORS, or canceled by the page after its
  answer must be listed once, saying how it ended, and each kind of
  request with the type Chrome names it by, on both browsers; what Firefox
  reports to no protocol (#241) is skipped, saying why. The test
  site answers `/sse`, an event stream, and ignores a client that leaves.
- `tests/compare/mcp_client.py` reads the server's replies blocking, with
  an alarm for the time limit: `select()` on the pipe missed replies
  already in the reader's buffer, where lines written together land, and
  a call could report no reply. `pipelined_matrix.py` reads through it.

## [1.0.0-rc.7] - 2026-11-29

Seventh release candidate. Two losses found by new checks are fixed: a
burst of requests to a mocked route (or behind proxy authentication) no
longer leaves some pending for ever, and Firefox keeps listing a service
worker's console after other tabs of its site closed. A missing Chrome
points to `CHROME_PATH` for other Chromium-based browsers (#239), and the
README says how calls sent at once to `emulate` resolve (#237), that
Firefox lets a tab in the background write the clipboard (#238), and what
`emulate` and `set_offline` do not reach. No tool, argument or reply
shape changes.

### Fixed

- `mock_route` and `enable_proxy_auth` answer every request of a burst.
  The task that answers what the browser holds (Chrome's paused requests,
  Firefox's blocked ones, proxy challenges on both) waited for each answer
  before reading its next event; its event channel is shared with every
  other event of the tab, and past a burst it dropped events it had not
  read, whose requests then stayed pending for ever: 2000 fetches at once
  to a mocked route left 611 pending on Chrome, 3000 left 945 on Firefox.
  The answers are now queued and run 128 at a time while the task reads
  on: 30 000 fetches at once settle on both browsers (a fresh instance,
  release build). The limit remains, lower in a long session: on Chrome
  every listener of the browser connection reads every event of every
  tab, so the more tabs, frames and workers are watched, the sooner a
  burst outruns it.
- `get_console_logs` on Firefox keeps listing the tab's service worker's
  console after other tabs of its site closed. Firefox follows service
  workers by site, and the closed tabs' debuggers, detached, ended the
  remaining tab's watch: after two such tabs closed, a service worker
  registered later, or one already running, logged nothing the tab listed
  (since 1.0.0-rc.6, #213). The remaining tabs' watchers now follow their
  service workers again; what a worker sends again is listed once.

### Changed

- When no Chrome is found, the error says that `CHROME_PATH` may also name
  another Chromium-based browser, such as Edge or Brave, before naming a
  Firefox it found; the README's "Browser discovery" shows it in an MCP
  client's `env` (#239). Checked with Brave (Chromium 158); Edge and the
  others are untested, and the README says so.
- The README says what `emulate` and `set_offline` do not reach, as the
  target matrix measured it: the tab's service worker, which serves every
  tab of its origin (neither browser; Chrome still gives it the time zone
  and locale); a worker another worker started (Chrome: it still reaches
  the network offline; Firefox: it keeps the real user agent); on Firefox, a
  frame of another origin, which reads no position, and a worker's
  `navigator.onLine`, which stays `true` offline (its requests fail).
- `emulate`: the README no longer suggests that of calls sent at once
  setting the same option the last sent wins; they run in no set order,
  one of them wins, and calls sent one after another choose (#237).
- `evaluate_js`: the README says that Firefox still lets a tab in the
  background write the clipboard with `user_gesture: true`, which Chrome
  refuses; fullscreen is refused there on both (#238).

### Development

- `tests/differential/target_matrix.py` checks the tab's settings in every
  kind of target: what `emulate` sets (user agent, time zone, locale; a
  window's position), set before the owner starts, and `set_offline`
  (150 cells per browser; a cell a browser does not apply is skipped,
  saying why).
- `tests/differential/pipelined_matrix.py` (in `make e2e`): calls sent at
  once to `emulate`, `set_offline`, `mock_route`, `remove_route`,
  `open_tab`, `close_tab` and `cookies` must each answer and each hold.
- The E2E answers a burst of 1500 requests to a route, and checks
  `user_gesture` on the active tab and on one in the background.
- `AGENTS.md`: the second issue of a family changes the mechanism or adds
  its matrix, and a README sentence a fix adds says only what was measured.

## [1.0.0-rc.6] - 2026-11-28

Sixth release candidate. Firefox lists the console of the tab's service
worker (#213), and eight bugs found by automated testing are fixed
(#224-#231): `emulate` reaches Chrome's frames of another origin and
Firefox's other origins, calls sent at once and `set_offline` no longer
undo each other, `user_gesture` gets fullscreen and the clipboard on a
headless Chrome, and clicks, script search lines and error positions are
right in the edge cases reported. No tool, argument or reply shape
changes.

### Added

- `get_console_logs` on Firefox lists the console calls of the tab's
  service worker, marked `(service worker)` (`target_type:
  "service_worker"`), as on Chrome: its install-time messages too, and
  those after Firefox stopped it and started it again (#213). Firefox
  reads each worker's console from the worker's own target, through its
  debugger port: a Firefox the server launches with the debugger sets
  `dom.worker.console.dispatch_events_to_main_thread` to `false` in its
  profile, which keeps the workers' console calls there, the dedicated
  workers' included (WebDriver BiDi then no longer has them; they read as
  the page's do, but an object argument lists its properties by name).
  Each announcement of a worker's target sends again what it
  logged before: a message is listed once by the worker's id and
  Firefox's microsecond stamp. The targets send `console.count`'s count
  and a timer's time empty: the count is kept per worker and the time
  read from the stamps (`c: 2`, `t: 1.5ms - timer ended`). Not listed:
  a service worker's uncaught errors and its own requests, which Firefox
  reports to no protocol the server reads. A Firefox attached without the
  preference keeps listing its dedicated workers' console from BiDi and
  lists none of its service worker's (README).
- Firefox: a breakpoint also binds in the scripts of the tab's dedicated
  and service workers and pauses them, as the debugger now follows the
  workers; `call_stack`, `evaluate_on_call_frame`, the steps and `resume`
  act on the paused worker, and `search_scripts` lists their scripts.
  Chrome pauses no worker.

### Fixed

- `mock_route` on Chrome answers the tab's service worker's own requests
  too: they reached the network, mocked or aborted routes or not (found
  by the target matrix's new service worker owner).
- `click_element`, `hover` and `drag` use a whole pixel inside the
  element's box: a 1 px wide or tall element was checked at its rounded
  centre, on its far edge, outside it, and refused as `covered by 'body'`
  (#224).
- `search_scripts` counts lines as the debuggers do: a lone CR, U+2028
  and U+2029 end a line too (a CRLF once). A match in a script whose lines
  end with a lone CR was on line 0, where a breakpoint never paused, and
  previewed with the whole file (#230).
- `emulate` calls sent at once to a Chrome tab each add to the others:
  they merged from what the tab emulated before any of them and each sent
  its media features or device metrics without the others', so options
  reported as set were lost (#226).
- `set_offline` and `emulate`'s `network_throttling` no longer undo each
  other on Chrome, which takes both in one command: going offline and back
  dropped the throttling (and `emulate` still reported it), and throttling
  an offline tab, or resetting its emulation, brought it back online.
  Each now sends the other's part as the tab has it (#231).
- `evaluate_js` places an error thrown in a function an earlier
  evaluation or `new Function` defined at the call in the expression, as
  one a page script's function threw: it was given the function's own
  line and column (#229, a case #221 did not cover). Chrome tells the
  expression's frames by their script; Firefox, which names earlier
  evaluations and the page's inline scripts as it names the expression,
  by the expression's functions (an error thrown by an inline script's
  function was placed in the expression too).
- `emulate`'s `geolocation` on Firefox reaches the other origins the tab
  goes to: Firefox grants the permission to read it per origin, and only
  the origin of the page at the call was granted, so a page of another
  origin waited at a prompt and `getCurrentPosition` never answered. Each
  origin is now granted as the navigation starts (and where a redirect
  ended), and a reset takes every origin granted back to asking (#225).
- `emulate` and `set_offline` on Chrome reach the tab's frames of another
  origin, which Chrome emulates apart: such a frame kept the real user
  agent (in its requests too), time zone and locale, its media features,
  CPU and network throttling, and stayed online. Each gets what the tab
  emulates as it attaches, before it runs, and each call after, but the
  viewport, which Chrome takes on the page only (#227). The README names
  what still differs: such a frame's `devicePixelRatio` on Chrome, and the
  user agent of workers already running.
- `evaluate_js` with `user_gesture: true` on Chrome brings the active tab
  to the front first, as the user's interaction would: the page had the
  activation but not the focus (a headless Chrome focuses no page), so
  `requestFullscreen()` was refused (`not granted`) and
  `navigator.clipboard.writeText()` too (`Document is not focused`) (#228).

### Changed

- `bidi-browser-lite` 0.1.8 (`bidi-lite` 0.1.7: the debugger follows the
  tab's dedicated workers).

### Development

- `tests/differential/target_matrix.py` has one more owner, the tab's
  service worker: 120 cells per browser. A cell the browser reports to no
  protocol the server reads is skipped, saying why (Firefox: a service
  worker's uncaught errors and requests, 9 cells).
- The E2E service worker steps run on Firefox too (without its request).

## [1.0.0-rc.5] - 2026-11-27

Fifth release candidate. What the server puts in the model's context
before any call goes from about 7 920 to 5 450 tokens, under Playwright
MCP's 5 565: the instructions keep only the rules no tool owns and follow
the flags, the tool descriptions say what an agent would get wrong from a
tool's name and schema, and `instance_id` and `tab_id` are explained
once. No tool, argument or reply changes. A new agent eval
(`tests/compare/agent_eval`) gives Claude Code and opencode the same 13
browser tasks and checks the page afterwards; the README comparison is
measured again, with the tools each server exposes and the instructions
it sends. Five fixes: Chrome lists a worker's `Promise.reject(null)`
after the worker started one of its own (#223), `cookies` picks the
`Secure` cookies of a loopback host over http (#220), `evaluate_js` places
an error in code with a top-level `await` in that code (#221), Firefox's
`search_scripts` reads each inline script within its span of the page
(#222), and Firefox says that an iframe's unhandled rejection is one.

### Changed

- The instructions the server sends at `initialize`, which clients put in
  the model's context on every turn, keep only the rules no single tool
  owns (instances, the active tab, selectors, the wait after an input,
  Firefox's single session) and describe what this run lists: the
  debugger, cookie import, proxy and WebMCP paragraphs come only with
  their flags, and one line names the tool groups that are off. Without
  flags they go from 4 148 to 1 237 characters (about 1 040 to 310
  tokens). No tool, argument or reply changes.
- Shorter tool descriptions: each says what the tool does and what an
  agent would get wrong from its name and schema alone; the bounds,
  formats and per-browser details stay in the README's feature matrix.
  `instance_id` and `tab_id`, which mean the same on every tool, are
  explained once in the instructions instead of on each tool, and a
  selector argument says "a snapshot ref (e12) or a CSS selector". The
  default tool list goes from about 6 880 to 5 140 tokens (26 536 to
  19 664 bytes), and with the instructions from about 7 920 to 5 450:
  under Playwright MCP's 5 565. On the same 13 browser tasks, 3 runs each
  (`tests/compare/agent_eval`), Claude Code with Sonnet 5.5 and opencode
  with DeepSeek V4.1 Flash finished 39 out of 39 before and after; Claude
  Code with 145 calls instead of 152, 3 error replies instead of 9 and
  26 % fewer input tokens per task, opencode with 212 calls instead of
  224, 1 error reply instead of 2 and 20 % fewer input tokens. No tool,
  argument or reply changes.

### Fixed

- `get_console_logs` on Chrome lists an unhandled rejection whose reason
  is `null` (`Uncaught (in promise) null`) in a worker that started a
  worker of its own. It was dropped as a copy of an error of the workers
  it started, which Chrome relays to it as uncaught errors without their
  value, but never as rejections (#223).
- `cookies` `get` and `delete` pick the `Secure` cookies the browser
  sends over http to a loopback host (`127.0.0.1`, `[::1]`, `localhost`
  and its subdomains), which Chrome and Firefox treat as secure: `get`
  left them out and `delete` left them behind (#220).
- `evaluate_js` gives the line and column of an exception in code with a
  top-level `await` in the agent's code. That code runs wrapped in an
  async function: Firefox counted the wrapper's opening in the column,
  both browsers placed an error of the last expression at the `return`
  the wrapper adds, and Chrome gave an awaited rejection's position
  1-based, so positions were off or left out (#221). The place is now the
  innermost frame of the evaluated code: an error thrown in a function of
  a page script is placed at the call in the expression rather than at a
  line of that script (Firefox cannot tell the page's inline scripts from
  the expression).
- `search_scripts` on Firefox reads each inline script within its span of
  the page, as Chrome does. Firefox gives every inline script the whole
  page as its source, so text outside every script matched, and a match
  in an inline script was listed once per inline script of the page
  (#222).
- `get_console_logs` on Firefox lists an unhandled rejection in an iframe
  (or in a worker of one) as `Uncaught (in promise) …`, as in the page.
  Each iframe, same-origin too, is a target of its own whose page errors
  only it reports, and they were read from the page's target alone: the
  iframe's rejection was listed as WebDriver BiDi words it, which does not
  say it was a rejection (`uncaught exception: null` for
  `Promise.reject(null)`). An iframe's script errors and Firefox's own
  reports in it (a rejected cookie) now carry the page's labels
  (`javascript`, `security`), where they read `exception` and `other`.

### Development

- `tests/differential/target_matrix.py` has one more owner, a worker that
  started an idle worker of its own (#223), and one more feature in every
  kind of target, an unhandled rejection whose reason is `null`, listed
  as a rejection (`Uncaught (in promise)`): 108 cells per browser.

## [1.0.0-rc.4] - 2026-11-26

Fourth release candidate. `get_console_logs` lists each message once and
oldest first by construction: Firefox pairs the two copies of a page
error by the millisecond both carry, oldest first, so a burst of one
error is no longer listed newest first or doubled (#218); on Chrome a
worker no longer lists the errors of the workers it started (#217), and
a thrown value that is not an error is printed instead of a bare
`Uncaught` (#219). The README states what the console promises and what
it does not. Chrome lets a service worker run again after it stopped it
(#214); `fill_form` reports the state a checkbox or radio has after the
click (#215); `fill_input` inserts a tab as text on Firefox too (#216).
`bidi-browser-lite` 0.1.7 is adopted (#213, which stays open: Firefox
does not report a service worker's messages without taking the dedicated
workers' away). The target matrix of `make e2e` grows to 88 cells per
browser.

### Fixed

- `get_console_logs` lists each message once and oldest first by
  construction, instead of by one repair per report (#217, #218, #219,
  after #204, #206 and #207). A browser reports one message over several
  feeds (Chrome: a session per frame and worker, and the tab's own copy
  of a worker's messages; Firefox: WebDriver BiDi and its debugger port),
  and each of those issues was two feeds disagreeing. Three rules now
  hold for every feed, stated in the README's scope of the convenience
  features with what they do not promise:
  - **Once.** On Firefox the two copies of a page error are paired by
    the millisecond and first line both carry (measured on Firefox 160:
    BiDi's stamp is the watcher's cut to the millisecond, in 700 pairs
    of errors, rejections, rejected cookies, CORS and CSP reports),
    oldest waiting copy first, each copy once, however many messages
    came since. A page throwing one error several times in a millisecond
    had them listed newest first, a tolerance of a millisecond could
    pair an error with its neighbour's copy, and a copy more than 64
    messages behind its twin was listed twice (#218). On Chrome a worker
    that started a worker no longer lists the errors that worker threw:
    Chrome reports them again in each worker up the chain, as an
    exception without its value, and a nested worker's uncaught error
    was listed twice, once as a bare `Uncaught` (#217). The worker that
    threw lists it. Such a worker's own `throw null` reads the same to
    Chrome and is not listed (documented).
  - **In order.** The buffer is kept sorted by the browser's timestamps
    rather than by arrival: the feeds of a tab deliver in an order of
    their own (a worker's session ahead of the page's, Firefox's
    debugger port behind BiDi).
  - **As thrown.** On Chrome an uncaught value that is not an error is
    printed as the console prints any value: `Uncaught str-boom`,
    `Uncaught 42`, `Uncaught {a: 1}`, `Uncaught (in promise) reason`. It
    was a bare `Uncaught`, also in the note of the input actions (#219).
- Chrome: a service worker stopped and started again runs (#214). Chrome
  keeps its target and the sessions attached to it across a restart (no
  new attach, only `Inspector.targetReloadedAfterCrash`) and has it wait
  for the debugger again, as the tab's auto-attach asks of every target;
  it was never let run, so the page's requests it should answer stayed
  pending and its later messages were not listed. It is now let run on
  each restart.

- `fill_form` reports the state a checkbox or radio has after the click,
  read again from the page, on both browsers (#215); it reported the
  state it was asked for. A box the click leaves in the other state fails
  the field, saying the state the page kept (a click handler that cancels
  the change), and a checked radio asked for `false` fails without a
  click, as a click does not uncheck a radio. A click that opens a dialog
  or pauses the debugger reports `clicked, state not read`.

- `fill_input` on Firefox inserts a tab, and a newline in a one-line
  field, as text, as Chrome does (#216); it pressed a key named after the
  character, so the page got a keydown, keypress and keyup Chrome does
  not fire. The keys around it are typed as before. Firefox fires `input`
  without `beforeinput` for the inserted character, and in a
  contenteditable that collapses white space its editor writes a tab as
  spaces, as before.

### Changed

- Dependencies: `bidi-browser-lite` 0.1.7, which brings `bidi-lite`
  0.1.6 (first step of #213). On Firefox a breakpoint without a column
  no longer fails as a whole when one script with its URL is gone (its
  frame navigated), and a frame that ended is not followed again. Its
  `Debugger` can follow the tab's service workers, which the server does
  not use yet: measured by `bidi-lite` on Firefox 160, a service
  worker's console calls reach the debugger port only with the
  preference `dom.worker.console.dispatch_events_to_main_thread` set to
  `false`, which takes the console calls of dedicated workers away from
  both BiDi and the tab, and its uncaught errors and own requests reach
  no protocol. The README's `get_console_logs` row says so.

### Development

- `tests/differential/target_matrix.py` has one more owner, a worker
  that a worker started (#217), and two more features in every kind of
  target: a thrown value that is not an error, listed with the value
  (#219), and the same error thrown 30 times at once, each listed once
  and oldest first (#218): 88 cells per browser.
- `make regressions` has a `console` family (`--family console`).

## [1.0.0-rc.3] - 2026-11-25

Third release candidate. Firefox keeps the console messages a page logs
while it loads after a move to another site (#206) and pairs its two
copies of a message by their stamp; Chrome lists a worker's message from
an imported script once (#207), watches the workers a worker starts, and
no longer processes the first tab's events twice; `save_pdf` refuses
page ranges past the last page alike on both browsers (#208), and
`wait_for` on a popup that closes ends at once on Chrome (#209). Three
additions: the input actions say the uncaught errors the page raised
while they ran (#210), Chrome lists the console and the requests of the
tab's service worker (#211), and `mock_route` can fail requests with a
network error (#212). The target matrix of `make e2e` checks each cell
is listed once.

### Added

- Chrome: `get_console_logs` lists the console messages of the tab's
  service worker, those it logs while it installs included, marked
  `(service worker)`, and `get_network_logs` its own requests, marked
  `[service worker]` (#211). The tab attaches to its service worker as
  to its frames and dedicated workers, while it waits to start: its
  network is watched before it runs, and its console right after
  (`Runtime.enable` replays what it logged meanwhile); measured on Chrome
  158, a service worker whose second session had a command answered while
  it waited never ran. A page request the worker answers stays the page's,
  listed once; the worker's own request to answer it is listed apart; the
  request of its own script, which the browser fetches, is not listed. Firefox reports none of a service worker's messages or requests
  to the tab (neither BiDi nor the tab's debugger watcher delivers them);
  the README says so.

### Development

- `tests/differential/target_matrix.py` checks that each cell is listed
  exactly once (it checked presence, which a duplicate passes: #207), and
  adds four features to every kind of target: a console message and an
  uncaught error from a script the code imported (a `<script src>`,
  `importScripts`), a message the target logs while it loads right after
  the tab moved to another site (#206), and a request a route fails
  (#212). Run against 1.0.0-rc.1 it fails the cells of #199, #200 and
  #207; the issues of the console and of mocked routes were mostly such
  cells, found one at a time.

### Added

- `mock_route` can fail the requests it matches with a network error
  instead of answering them (#212): `abort: true`, with an
  `error_reason` on Chrome (`failed`, the default, `connection_refused`
  or `blocked_by_client`). `fetch()` rejects, as in an outage, which a
  mocked status never makes it do; `get_network_logs` lists the request
  `failed: net::ERR_CONNECTION_REFUSED` (Chrome) or
  `failed: NS_ERROR_ABORT` (Firefox, whose `network.failRequest` takes no
  reason: another `error_reason` is refused there), and `list_routes`
  shows the route's `error` in place of a status. It reaches the same
  requests as a mocked response (frames of another origin, workers).

- The input actions (`click_element`, `hover`, `drag`, `fill_input`,
  `fill_form`, `press_key`) say how many uncaught errors and unhandled
  rejections the page raised while they ran, in the page, its frames or
  its workers, quoting the first line of the three newest (#210): `The
  page raised 1 uncaught error(s) while the action ran: Uncaught
  TypeError: cart is undefined (see get_console_logs).` An agent whose
  click "did nothing" learns that its handler threw without calling
  `get_console_logs`. A reply with none is unchanged. Each error is
  counted once, also on Firefox, which reports some on two feeds; the
  count is a lower bound (an error reported after the page settled is
  not in it).

### Fixed

- `wait_for` on Chrome ends at once with "The tab closed while running
  wait_for" when the tab it waits on is a popup that closes (by
  `close_tab`, its opener or itself), as for any other tab and on
  Firefox (#209); it ran to its timeout. Chrome tells a popup's session
  nothing when it closes; the browser connection's word that the session
  ended now interrupts any call on the tab, as a closing tab already did.

- `save_pdf` with `page_ranges` past the document's last page fails the
  same way on both browsers, without writing a file (#208). Firefox
  printed them as one blank page and answered success; Chrome answered
  its protocol error. Both now say that the ranges select no page, and
  Firefox how many pages the document has. Firefox prints the tab a
  second time, without the ranges, to count them, only for a one-page
  print whose ranges all start after page 1.

- `get_console_logs` on Firefox pairs the two copies of a message (BiDi's
  and the debugger port's) by their stamp: both carry the time of the
  error they report, to the millisecond. They were paired by text within
  2 s, so a copy could take the place of another occurrence of the same
  error: a page throwing it every few milliseconds had its errors listed
  newest first.

- Chrome: the session-level connection to the browser's first page, which
  serves the calls made before that page is registered as a tab, no
  longer listens to it once it is one: every console message, request and
  dialog of that tab was processed twice, an uncaught error's cause chain
  read in the page twice, and Chrome kept its response bodies for both
  connections. Its domains are disabled with its debugger, which already
  was (AUD-EV-07).

- `get_console_logs` on Chrome lists once a message a dedicated worker
  logs from a script it imported (`importScripts`, a module `import`), and
  an uncaught error or rejection thrown there (#207, a regression of
  0.11.0-beta.19). The tab's copy of a watched worker's message was
  recognised by the worker's script URL, while it carries the URL of the
  script that logged it; it is recognised by the worker it names
  (`workerId`) now. The workers a worker starts are watched in their own
  session too: their console messages keep their level, and their
  requests, missing from `get_network_logs` on Chrome, are listed.
- `get_console_logs` on Firefox keeps the messages a page logs while it
  loads after `navigate` moved the tab to another site (#206). Firefox
  stamps the commit of a navigation after the new page's first scripts
  ran, so their messages looked older than the commit and were cleared
  with the old site's. The clear now counts from when the navigation
  started, and the old page's messages that arrive late, or that it
  logged after the start (a timer, a `pagehide` handler), are told apart
  by the document that logged them.

## [1.0.0-rc.2] - 2026-11-24

Second release candidate: bug fixes only. Mocked routes on Chrome reach
the tab's frames of another origin (#199, #200) and match a URL with a
`#fragment` on both browsers (#201); Firefox gives a mocked redirect's
hop its status (#198), keeps the stack of uncaught errors in the page,
its frames and its workers (#204), sets `month` and `week` inputs as
Chrome does (#203) and drops a logpoint's bogus location (#205); a popup
opened after an `open_tab` and `close_tab` is reported again (#202). The
README compares the official Selenium MCP server too, measured again on
Chrome 158.

### Changed

- README: the comparison adds the official Selenium MCP server
  (`SeleniumHQ/mcp` 0.1.0, not on npm yet) as a fourth contender, and
  every number is measured again on Chrome 158 with Playwright MCP 0.0.86
  and chrome-devtools-mcp 1.14.0. Validated with Chrome 158.0.8127.88 and
  Firefox 160.0.1.
- README: a new section, "Advantages of a native Rust binary", measured
  with the new `tests/compare/footprint.py`: 4 ms to answer `initialize`
  (129 to 587 ms for the others), 13 to 23 MB for the server process (85
  to 155 MB, plus npm under `npx` or Selenium's `chromedriver`), no
  Node.js; and what it does not change (the browser's own work). The
  comparison table fits GitHub's page width again: an unbreakable
  `net::ERR_INVALID_AUTH_CREDENTIALS` in two of its cells made it scroll
  sideways.
- README: the feature matrix's `snapshot` row is no longer cut short on
  GitHub at `[expanded=true`: the `|` inside its code spans ended the
  cell, and are escaped now.

### Development

- `tests/differential/target_matrix.py`, run by `make e2e` on both
  browsers: a console message, an uncaught error with its stack, a
  request, a redirect hop and a mocked request in each kind of target a
  tab has (the document, a same- or cross-origin iframe, a nested one, a
  worker, a worker of a cross-origin iframe, a popup) must reach the tab's
  tools. Most network-log and route issues were cells of this table found
  one by one; it found the Firefox frame and worker stacks above.
- `tests/compare` runs the official Selenium MCP server as `se`
  (`run.py`, `bench.py`, `footprint.py`) from a checkout, with its usage
  statistics off; `footprint.py` reports the memory of the WebDriver
  driver it starts apart. Playwright MCP is pinned to 0.0.86 and
  chrome-devtools-mcp to 1.14.0, and `bench.py` measures the latter with
  every optional category on.

### Fixed

- `mock_route` on Chrome answers the requests of the tab's frames of
  another origin too (#199, #200): such a frame runs in a process of its
  own and pauses its requests in its own session, which the tab's `Fetch`
  does not see, so they reached the network. The frame watcher that
  already gave those frames' console, network and debugger to the tab now
  enables the routes there before the frame runs, and for routes added
  later; Firefox, Playwright MCP and chrome-devtools-mcp mocked them.
- `mock_route` on Firefox matches a URL with a `#fragment` as Chrome does
  (#201): Firefox reports the fragment in the request's URL, Chrome
  leaves it out (it is never sent), so `*/frag.txt` let
  `/frag.txt#part` reach the network. The fragment is no longer part of
  what a route matches, on both browsers.
- `get_network_logs` on Firefox gives a mocked redirect's hop its
  `status` and `location` (#198): Firefox reports no response for a
  response a route gave, so the hop now takes them from the route.
- `get_console_logs` on Firefox shows an uncaught error's stack (#204): the
  debugger port's watcher gives it apart from the message, and only the
  message was kept. Its frames now follow the error in Chrome's form
  (`at boom (url:3:25)`), without Firefox's own frames; BiDi's copy of the
  error, without a stack, is still dropped for the watcher's.
- `get_console_logs` on Firefox shows the stack of an uncaught error of a
  frame (of the page's origin or another) and of a dedicated worker too,
  and marks a worker's error uncaught (#204): the watcher of the debugger
  port does not see a frame's errors, so their stack now comes from the
  copy BiDi reports, and a worker's error, whose category says nothing of
  JavaScript, was taken for a browser message without its stack.
- A popup a page opens on Chrome is named by the action that opened it
  and listed by `list_tabs` again after an `open_tab` and `close_tab`
  (#202): the listener of the browser's targets enabled each page's
  domains before reading the next event, and a page closed meanwhile
  (the tab `open_tab` made) never answered `Debugger.enable`, holding up
  every target event for 10 s. A page the browser opens is now
  registered at once and its domains enabled in the background.
- `fill_input` and `fill_form` on Firefox set a `month` or `week` input
  as on Chrome (#203): Firefox has no such inputs (they are text fields
  there), so the text was typed key by key, with no `change` and no check
  of its format. A field declared `type=month` or `type=week` now gets the
  value at once, with one `input` and one `change`, and a malformed one
  (not `YYYY-MM` or `YYYY-Www`) is refused, changing nothing.
- A Firefox logpoint's console line no longer ends with
  `@ debugger eval code:1` (#205): that is where Firefox runs a
  breakpoint's condition, in no page script; the line has no location, as
  on Chrome.

## [1.0.0-rc.1] - 2026-11-22

First **release candidate** for 1.0: from here to 1.0.0 only bugs are
fixed, and tools, arguments and replies change only when a fix needs it.
`mock_route` goes back to answering requests itself: `upstream` is
removed (#196, #197). A mocked response the browser refuses no longer
leaves the request pending (#194), and `remove_route` on Firefox no
longer strands the requests in flight (#195).

### Removed

- `mock_route` no longer takes `upstream` and `remove_headers` (added in
  0.25.0-beta.39): a route answers a request itself, as in Playwright MCP
  and chrome-devtools-mcp, and an agent that sends them is told they are
  unknown arguments. Rewriting the server's real response behaved
  differently in each browser: Firefox does not let a response's
  `Content-Type` change (#196), and Chrome's network log kept the headers
  the route removed (#197). To change a response, mock it whole.

### Changed

- README: mocked routes join the "Scope of the convenience features"
  (what a route promises and what it does not), and a new "Reporting
  issues" section says how to rate an issue's severity: High for a
  security boundary, a crash, a hang of the server or lost data; Medium
  for a broken promise or a wrong report in ordinary use; Low otherwise.
  The comparison now lists chrome-devtools-mcp 1.13.0's mocks.
- The Windows installer (MSI) replaces an installed release candidate of
  the same version (`1.0.0-rc.2` over `1.0.0-rc.1`, `1.0.0` over either):
  the candidate's number is a fourth version field, which Windows Installer
  does not compare. For the same reason, an older candidate installed over
  the final release replaces it too.

### Fixed

- `mock_route` on Chrome answers with a status that has no registered
  reason phrase (299, 250, 599): the mocked response now carries one
  (`Unknown` when the status has none), which Chrome requires; the request
  stayed pending for ever (#194). Firefox gets the same reason phrase
  (`statusText` was empty). On both browsers, a mocked response the
  browser still refuses fails the request instead of leaving it pending,
  and `list_routes` shows the route's `errors` and the browser's
  `last_error`.
- `remove_route` on Firefox no longer leaves requests pending: Firefox
  keeps a request blocked when the intercept that blocked it is removed,
  and the task that answered them stopped with it, so of 50 requests in
  flight, up to 47 never settled (#195). The task now outlives the
  intercept and lets through what a removed one blocked.
- A route added after the task answering a tab's mocked requests had
  ended by itself starts a new one, on both browsers: the browser kept
  pausing the matching requests (Firefox: every request of the tab), and
  nobody answered them.

## [0.25.0-beta.39] - 2026-11-21

Public **BETA**. Two features and two fixes. `mock_route` with
`upstream: true` lets a request reach the real server and changes the
status and headers of its response (#193); `get_console_logs` on Chrome
shows an uncaught error's `cause` chain (#192). `--secrets` masks a reply
of overlapping secrets under a six-times-encoded escape in milliseconds
instead of seconds (#191), and `open_tab` on Chrome no longer returns the
same tab twice after the last tab was closed (#190).

### Added

- `get_console_logs` on Chrome shows an uncaught error's `cause` chain
  (`new Error('save failed', {cause: err})`), one `Caused by: …` line per
  link after the error: V8's description of an error leaves it out, and
  the error object cannot be reached afterwards (#192). The chain is read
  from the page as the error comes, without running a `cause` getter, at
  most 10 links (a loop ends with `[Circular]`); `get_console_logs` waits
  up to 1 s for one still being read. Firefox, and `console.error(error)`,
  show the error without its causes.
- `mock_route` with `upstream: true` lets the matching requests reach the
  server and changes its response instead of mocking it (#193): `status`,
  `content_type` and `headers` replace the server's, `remove_headers`
  removes some, and the body and every other header (a repeated
  `Set-Cookie` too) are kept, so a page can be tested against a real
  backend answering 503 or without a CORS header. A redirect is followed
  and the response at its end changed (when its URL matches the pattern
  too), on both browsers. Chrome pauses
  the matching responses (`Fetch` at the response stage); Firefox, while
  a route is upstream, every response of the tab (`responseStarted`
  intercept). A normal mock on the same tab works as before;
  `list_routes` marks the upstream routes.

### Fixed

- `open_tab` on Chrome no longer takes the tab it created as the
  instance's start tab: after the last tab was closed, two `open_tab`
  calls returned the same tab (#190). A session that reconnects to a
  browser that lived on offers no start tab any more: the new connection
  cannot tell it from a tab an action opened.
- `--secrets` masks a reply where secrets overlap at every position, after
  an escape encoded six times, in about 10 ms instead of over 4 s (#191).
  Each decoded layer is searched only around the escapes it decoded (the
  rest is the same text as the layer before), and a match inside the one
  found before it is not kept.

## [0.24.0-beta.38] - 2026-11-21

Public **BETA**. States the scope of the four convenience features
(top-level `await`, `--secrets`, header redaction, WebSocket closes) and
how they compare with Playwright MCP and chrome-devtools-mcp: `--secrets`
masks whole values only (removing the cut-mark heuristic, #181-#184),
`evaluate_js` runs code over 64 KB or unparsed code once as written
(#188), `get_network_logs` matches header names by exact name only (#189)
and documents Firefox's popup WebSocket attach boundary (#185, #186), and
`open_tab` takes the untouched start tab once (#187).

### Changed

- The four features that go beyond what other browser MCP servers do
  (top-level `await` in `evaluate_js`, `--secrets`, header redaction and
  WebSocket closes in `get_network_logs`) now have a stated scope, in the
  README's "Scope of the convenience features": inside it a failure is a
  bug, outside it it is not. The README's comparison says what Playwright
  MCP 0.0.86 and chrome-devtools-mcp 1.13.0 do in each (checked in their
  sources and by running them).
- `--secrets` masks **whole** values only. The rule added in 0.23.0 that
  guessed what a tool's cut had left of a value next to a `…` or `[...]`
  mark is removed: it missed cuts without a mark and cuts inside an escape
  (#181, #182, #183), and made a reply full of marks take 15 s to mask
  (#184). A part of a value (a result cut by a size limit, a window the
  caller chose, `slice()`) is not masked, as the agent can ask for any
  part of a value anyway.
- `evaluate_js` runs code over 64 KB, or code that is not JavaScript, once
  as written: the browser's error is the answer, for long code with a
  note on the limit and how to await in it. It no longer runs the code a
  second time, as an async function, when the error says `await is only
  valid` (#188; doing the same for `await is not defined`, a runtime
  error, would have run the code before the `await` twice).
- On Firefox, `get_network_logs` documents what it cannot record of a tab
  the page opened: the WebSocket frames sent, and the sockets that end,
  before the debugger is attached to it (#185, #186). Firefox cannot
  pause a new tab; a socket still open by then is listed closed when it
  ends.

### Fixed

- `open_tab` takes a fresh instance's start tab once: after an `open_tab`
  without a label or a URL, which leaves it blank, a second `open_tab`
  took the same tab again and navigated it (#187), on Chrome and Firefox.
- `get_network_logs` shows a header's value only for an exact name on its
  allowlist. `Sec-CH-*` and `Sec-Fetch-*` were shown by prefix, so a
  server's own `Sec-Fetch-Token` response header was shown (#189); the
  fetch metadata and client hints browsers send are now listed one by one.

### Development

- `tests/regressions/fetch.py --state all` also snapshots the open
  issues' reproductions, to check a fix before closing them; the six
  issues above that are outside the stated scope are skipped by
  `make regressions`, saying why.

## [0.23.0-beta.37] - 2026-11-20

Public **BETA**. The four areas most bug reports came from are rebuilt
so a new case is handled by design, not by one more patch. `evaluate_js`
parses top-level `await` with a JavaScript parser (oxc) instead of a
hand-written scanner. `get_network_logs` shows only allowlisted standard
headers: an app's or a vendor's own header is hidden unless
`include_sensitive_headers: true` (a behaviour change). `--secrets`
decodes each reply layer by layer instead of writing out encoded forms.
And Firefox now lists a popup's WebSocket closes. New checks keep them so:
differential tests against the browsers (top-level `await`, a 43-cell
WebSocket matrix per browser, headers, secrets) in `make e2e`, and the
reproductions of 70 closed issues in `make regressions`.

### Changed

- `evaluate_js` finds a top-level `await` and the last expression statement
  with a JavaScript parser (oxc) instead of a hand-written scanner, which
  missed one construct after another (#135-#179). An expression over
  64 KB is not parsed: it runs as is, and as an async function without
  returning a value when the browser refuses its `await`.
- `get_network_logs` hides the value of every header but the standard ones
  known to carry no credential (an allowlist: content negotiation, caching,
  CORS, fetch metadata, client hints, security policies, request ids...),
  instead of hiding the names on a list of credential words, which missed a
  new one each round (#144, #149, #161, #168, #175): `X-WP-Nonce`,
  `X-JFrog-Art-Api`, `CB-ACCESS-SIGN`, `X-Ovh-Application`, `X-WSSE`,
  `X-Amzn-Oidc-Data`, `X-SID` and the like were shown. An app's own
  harmless header (`X-Build`) is hidden too; `include_sensitive_headers:
  true` shows every value. CORS, cross-origin isolation and rate-limit
  headers are listed by name, not by prefix (an app's own
  `Access-Control-Token` is hidden); only the `Sec-CH-*` and `Sec-Fetch-*`
  families, which a page cannot send, are shown by prefix. `make e2e`
  checks it end to end on both browsers (`tests/differential/headers.py`:
  53 request, response and cookie headers).
- `--secrets` finds a value by decoding each reply layer by layer (JSON and
  JavaScript string escapes, HTML character references, percent-encoding,
  up to six layers in any order) and replaces it where it was written,
  instead of writing out every encoded form of every value, which missed
  one form after another (#118, #126, #129, #137, #148, #160) and needed a
  cap on memory (#150). A probe found 8 of 16 encodings unmasked before:
  JSON four deep, JSON in a URL, a URL encoded twice, decimal and
  hexadecimal HTML references (`&#39;`, `&#x27;`), a JavaScript
  single-quoted literal, HTML in a URL and `escape()`. A very long value
  is masked in every form (no cap any more). Edge cases found while
  testing it are masked too: a value ending in `\` written before an
  attribute's closing quote (`inspect_dom`), or sharing any escape with
  the text around it; two secrets that overlap in the text (the second's
  end was shown); and what is left of a value a tool cut through (next to
  its `…` or `[...]` mark: `inspect_dom`'s context, a cut console line).
  `make e2e` checks it end to end on both browsers
  (`tests/differential/secrets.py`: 34 places a tool reads).
- `make e2e` also runs a differential check of top-level `await` on both
  browsers: the page's own `eval` is the oracle for thousands of generated
  statements (`tests/differential/fuzz_tla.py`); and a matrix of
  WebSocket closes (`tests/differential/ws_matrix.py`): 43 cells per
  browser (the document, same- and cross-origin iframes, a nested iframe,
  a worker and a popup, against the page's `close()`, the server's close,
  a dropped connection, navigations, a reload, removal and `terminate()`,
  and sockets refused, unanswered or dropped at the handshake), each of
  which must list the socket closed exactly once. All 86 pass.
- `make regressions` (also in `make check-all`) runs the reproduction
  scripts of the 70 closed GitHub issues that have one, saved in
  `tests/regressions` (`fetch.py` refreshes them): an issue fails when its
  script shows its bug again. 67 pass; #105, #108 and #116 were closed
  with a documented deviation and are skipped, saying why. The
  top-level `await` differential check also runs hand-written edge cases
  and random programs of nested statements (about 15 000 codes in all).

### Fixed

- `get_network_logs` on Firefox lists the WebSockets of a popup (a tab the
  page opens) closed: its debugger was attached only once a tool read the
  tab, so its sockets' closes were lost. Tabs the page opens are watched
  as they open; a socket that opened before takes the URL of its lone
  handshake; and the sockets of a document that navigated to another site
  are closed with `the page navigated away` when Firefox reports only the
  new document (it sends no `target-destroyed-form` for a popup's). Two
  debuggers of one tab can no longer be attached at once (detaching the
  second stopped the first's WebSocket and error reports).
- `evaluate_js` with top-level `await` keeps an HTML-like closing comment
  (`-->`, Annex B) that starts the expression a comment: the wrapper's
  opening moved it off the start of its line, a syntax error.
- `evaluate_js` with top-level `await` returns the value after a labelled
  block (`l: { } 'v'`, a syntax error before), after a labelled loop with
  `continue` and after an arrow function with a block body on the line
  before (`undefined` before), and reads a line starting with `[` as a
  member access of the line before, as the browser does; a lone labelled
  value (`l: 'v'`) is returned too.

## [0.22.2-beta.36] - 2026-11-20

Public **BETA**. Eight fixes from an automated test round. `open_tab`
uses a fresh instance's blank start tab instead of leaving it open
beside the new one (#180). WebSocket closes: Chrome closes the sockets of
a frame of another origin that navigates within its origin (#173) and
drops the frames of connections forgotten past the cap (#176); Firefox
never puts a dropped socket's close on a live one (#174) and closes a
terminated worker's socket (#178). More credential headers are redacted
(#175), top-level `await` returns the value after a do whose body is a
loop (#179), and `fill_input` succeeds on a one-time code row that moves
the focus on (#177).

### Fixed

- `open_tab` uses an instance's start tab, when it is the only tab, still
  blank and unlabelled, instead of opening a second tab beside it: a fresh
  instance no longer keeps an empty `about:blank` tab open (Chrome and
  Firefox) (#180).
- `evaluate_js` with top-level `await` returns the value after a
  braceless do-while whose body is a loop (`do while (x < 3) x++; while
  (false) 'v'`): the inner loop's `while` was taken for the `do`'s
  condition (#179).
- `get_network_logs` on Firefox closes the socket of a terminated
  dedicated worker once both close frames are exchanged, with the server's
  code and reason: Firefox reports no close for it (#178).
- `fill_input` on a field whose page moves the focus to the next fields
  while typing (a one-time code split over several boxes) succeeds, saying
  how many other fields took the rest of the text, instead of failing as
  if the field could not take the focus (#177).
- `get_network_logs` on Chrome no longer lists frames of a WebSocket
  connection forgotten past the 100 kept per tab as a socket with no URL
  that never closes: they are dropped with it (#176).
- `get_network_logs` redacts `X-GitHub-OTP`, `X-Vercel-Protection-Bypass`
  and `X-Honeycomb-Team`, any header with the word `otp`, `totp`, `hotp`,
  `mfa` or `2fa`, and any whose name contains `bypass`, `passcode`,
  `passphrase` or `signature`, unless `include_sensitive_headers: true`
  (#175).
- `get_network_logs` on Firefox: the close of a socket the server accepted
  then dropped is never put on a live socket whose opening Firefox reports
  later; it moves to the dropped socket's handshake when the live socket
  opens (#174).
- `get_network_logs` on Chrome lists the WebSocket of a frame of another
  origin closed, with `the frame was removed or navigated away`, when the
  frame navigates within its origin (its target stays), as on Firefox
  (#173).

## [0.22.1-beta.35] - 2026-11-19

Public **BETA**. Six fixes from an automated test round. Chrome lists
the WebSocket of a removed frame of another origin as closed (#167), and
Firefox closes the right socket when many are refused or dropped at the
handshake (#171) and the sockets of more than 64 removed frames (#172).
The `X-Appwrite-JWT` and `X-Firebase-AppCheck` headers are redacted
(#168), top-level `await` returns the value after `o.do`, `o.new`, `o.in`
and a same-line do-while (#169), and a field that refuses the focus
itself is no longer blamed on the frame's Permissions-Policy (#170).

### Fixed

- `get_network_logs` redacts the `X-Appwrite-JWT` session JWT and the
  `X-Firebase-AppCheck` token, and any header whose name contains `jwt` or
  `appcheck`, unless `include_sensitive_headers: true` (#168).
- `evaluate_js` with top-level `await` returns the last value after a line
  ending with a property named like a keyword (`const v = o.do`, `o.new`,
  `o.in`), and after a do-while's condition on the same line (`do { }
  while (false) 'x'`) (#169).
- `get_network_logs` on Firefox: a socket refused or dropped at the
  handshake is closed under its own URL and reason, never on a live socket
  whose opening Firefox reports later (#171); the sockets of every removed
  frame are listed closed, not only those of the 64 newest frames (#172).
- `get_network_logs` on Chrome lists the WebSocket of a frame of another
  origin closed, with `the frame was removed or navigated away`, when the
  frame is removed, navigated away or its parent removed, as for
  same-origin frames and on Firefox (#167).
- `fill_input`, `fill_form` and `press_key` no longer blame the frame's
  Permissions-Policy (and advise a click) when a field of a frame denied
  `focus-without-user-activation` refuses the focus itself (it got the
  focus and gave it away, or its frame holds the focus): they say it cannot
  take the focus. `fill_input` on a field that loses the focus while
  typing (one that blurs itself) fails instead of reporting success with
  only its first character typed (#170).

## [0.22.0-beta.34] - 2026-11-18

Public **BETA**. Two features and five fixes from an automated test
round. `snapshot` now lists `<video>` and `<audio>` with their playback
state (#166), and on Chrome a field of a frame of another origin that
does not take the focus is handed it from the page, as Chrome 158's
`focus-without-user-activation` policy requires (#165). The fixes: a
secret in a page's twice-stringified JSON inside an HTML attribute is
masked again (#160), the `DPoP` proof header is redacted (#161),
top-level `await` returns the value written after a declaration (#162),
and Firefox lists the WebSocket frames of a frame's socket and the
sockets whose handshake the server refused (#163, #164).

### Added

- `snapshot` and `find_in_snapshot` list `<video>` and `<audio>` elements
  with a ref and their playback state: `[playing]`, `[paused]` or
  `[ended]`, `[muted]`, `[seeking]`, `[controls]`, `[buffering]`,
  `[stalled]` (Chrome 158's `:buffering` and `:stalled` where supported),
  and `[time=12.3/60.0]` while paused or ended. They are named by their
  label, else by their file name (without its query; none for `data:` and
  `blob:` sources). A decorative video (autoplay, muted, loop, no controls,
  no label) is left out (#166).
- `fill_input`, `fill_form` and `press_key` on Chrome: when a field of a
  frame of another origin does not take the focus, its `<iframe>` is
  focused from the page (a parent may hand a frame the focus when its
  embedder denies it `focus-without-user-activation`, Chrome 158+) and the
  focus is tried once more, without a click. A focus the frame's
  Permissions-Policy still refuses fails with `the frame's
  Permissions-Policy denies focus-without-user-activation; click_element
  the field first` instead of "hidden or inert" (#165).

### Fixed

- `--secrets` masks a value in a page's
  `JSON.stringify(JSON.stringify(...))` held in an HTML attribute, as
  `outerHTML` and `inspect_dom` print it (#160).
- `get_network_logs` redacts the `DPoP` proof header (RFC 9449), and any
  header with the word `dpop`, unless `include_sensitive_headers: true`
  (#161).
- `evaluate_js` with top-level `await` returns a value written after a
  function or class declaration on the same line (`await 0; function f()
  { return 7 } f()`), runs an `async function` declaration before an
  `await` (`async function g() {...} await g()` failed with a
  `SyntaxError`), and a line ending with a variable named `of` ends its
  statement (#162).
- `get_network_logs` on Firefox lists the WebSocket frames of a frame's
  socket, same-origin frames included (each is a target of its own), and
  closes them with `the frame was removed or navigated away` when the
  frame goes, Firefox reporting no close for them (#163).
- `get_network_logs` on Firefox lists a WebSocket whose handshake the
  server refused, as `closed ws://…: the handshake was refused: HTTP 403
  Forbidden` (or `the handshake failed: <error>` without an answer); it
  was missing (#164).

## [0.21.0-beta.33] - 2026-11-17

Public **BETA**. Fixes for six bugs an automated test round found in
0.20.1-beta.32. `get_network_logs` now reports the WebSocket closes the
browsers leave out: Chrome's for a page that navigated away (#154), and
Firefox's for a socket that failed before it opened (#158). `evaluate_js`
with top-level `await` returns the right value for statements continued
after a trailing operator (#155) or written after a block (#156), and its
scan is linear again (#157). `profile_page_performance` insights no
longer blame the profile for long frames from the page's load (#159).

### Fixed

- `get_network_logs` on Chrome lists a WebSocket connection the page left
  open when it navigated away as `closed <url>: the page navigated away`:
  Chrome reports no close for it, so it looked open forever. The new
  page's sockets, opened after the navigation, stay open (#154).
- `evaluate_js` with top-level `await` runs a last statement continued on
  the next line after a trailing operator, `?`, `:` or a keyword such as
  `typeof` (`await f() +\n  2`, `x =\n  await f()`, a multi-line ternary);
  it was cut there and failed with a `SyntaxError` (#155).
- `evaluate_js` with top-level `await` returns a value written right after
  the `}` of a block statement (`for (...) {await 0}'done'`,
  `if (a) {await 0}'x'`, `{await 0}'blk'`) instead of `undefined`; an
  `else` after a `;` (`if (await a) b; else c`) no longer fails with a
  `SyntaxError` (#156).
- `evaluate_js` scans an expression for top-level `await` in linear time:
  a line of regular expressions that never close (`(/[` repeated) took
  13 s for 120 KB, and words deep inside brackets were quadratic too
  (#157).
- `get_network_logs` on Firefox lists a WebSocket that failed before it
  opened (`<id> closed <url>: code 1006 (not clean)`): Firefox closes it
  with the channel id 0 and no URL, so it was missing; its URL comes from
  its handshake in the log. Frames Firefox reports before their socket
  opened now carry its URL (#158).
- `profile_page_performance` insights list only the long animation frames
  (and their scripts) that ended after the profile started; frames from
  the page's load showed up seconds later. With `action: "reload"` the
  window still starts with the load (#159).

## [0.20.1-beta.32] - 2026-11-16

Public **BETA**. Fixes for four bugs an automated test round found in
0.20.0-beta.31 — two of them leak credentials or page data to the agent:
`--secrets` missed a value inside JSON held in an HTML attribute (#148),
and `get_network_logs` showed proxied authorization headers (#149). Also:
one 32 KB secret value no longer takes 3 GB of memory at start-up (#150),
and top-level `await` runs a `try`/`if` whose `catch`, `finally` or `else`
starts its own line (#151). Two additions read the upstream Chrome 157
release notes: the insights break a long animation frame down into script,
style, layout and render (#152), and `get_network_logs` reports a
WebSocket connection that closed or failed (#153).

### Added

- `profile_page_performance` and `lighthouse_report` insights list the 5
  longest animation frames of the profile window (`long_frames`) with
  their script, render and style/layout time, Chrome 157's style, layout
  and forced style split when the browser reports it (a missing part is
  left out, never 0), and each long script's
  `forced_style_and_layout_ms`. A frame of 50 ms or more at least half
  spent on style and layout is a finding when the trace has no forced
  reflows to name. Firefox: `null`, with a note (#152).
- `get_network_logs` reports WebSocket connections that closed (`id closed
  <url>`, with the close code and reason on Firefox) or had a frame error
  (`id failed <url>: <error>`, Chrome), after their frames, and
  `include_details` lists them under `websocket_closes` with `closed_at`.
  A socket that closed (for example when Chrome 157 puts the page in the
  back/forward cache) no longer looks open (#153).

### Fixed

- `--secrets`: a value inside a page's JSON held in an HTML attribute
  (`data-config='{"token":"..."}'`) is masked in `outerHTML` and
  `inspect_dom`, which write it JSON- then HTML-escaped (#148).
- `get_network_logs` redacts `X-Authorization`,
  `X-Forwarded-Authorization`, `Authentication` and the other headers with
  a word starting with `authoriz`, `authentic`, `authn` or `authz`;
  `WWW-Authenticate` stays readable (#149).
- `--secrets`: one 32 KB symbol-heavy value took over 3 GB of memory at
  start-up. The encoded forms of all the secrets are capped at 4 MB, the
  likeliest first, and never built into a DFA: start-up stays under 200 MB
  and a warning names the secrets missing rarer forms (#150).
- `evaluate_js` with top-level `await` runs a `try`/`if` whose `catch`,
  `finally` or `else` starts its own line after the `}`; it was cut there
  and failed with a `SyntaxError` (#151).

## [0.20.0-beta.31] - 2026-11-15

Public **BETA**. Fixes for eleven bugs an automated test round found in
0.19.0-beta.30. One changes behaviour on Chrome: every new page is
auto-attached paused until the server releases it, so a popup's network
log lists its document and first scripts (#141). Also: `evaluate_js`
reads top-level `await` with one linear scan that knows template
substitutions, regular expressions and trailing comments (#138, #139,
#140, #142, #146, #147), `--secrets` masks HTML-escaped values and masks
in one pass (#137, #145), `get_network_logs` redacts vendor API key
headers (#144), and Firefox `cookies` match paths by whole segments
(#143).

### Fixed

- `evaluate_js` with top-level `await` returns the last expression's value
  when it starts like a keyword (`done`, `document.title`, `format`), and
  returns nothing, without error, for a last declaration written without a
  space (`const{a}=...`, `let[b]=...`, `var<TAB>v`) (#138, #147).
- `evaluate_js` runs `await` inside a template literal's `${...}`, top-level
  `await` after a regular expression literal containing a quote, and code
  ending with a comment after its last `;` (#139, #146, #142).
- `evaluate_js` scans its expression in linear time: 200 KB of line breaks
  took about 80 s before the browser was even asked (#140).
- `--secrets`: a value with `&`, `<`, `>` or quotes is masked as HTML
  escapes it, so `inspect_dom` and `innerHTML` no longer show it (#137).
- `--secrets`: replies are masked in one pass over every form of every
  secret; a 99 KB reply with 100 symbol-heavy secrets took about 150 s
  (#145).
- `get_network_logs` redacts vendor API key headers (`X-Auth-Key`,
  `Ocp-Apim-Subscription-Key`, any header with the word `key` or `auth`,
  or containing `credential`) and treats `_` as `-` (`X-API_KEY`) (#144).
- Firefox: `cookies` get and delete match a cookie's path by whole
  segments (RFC 6265): a cookie of `/app` is no longer listed or deleted
  on `/application` (#143).
- Chrome: a popup's network log (a `target=_blank` link, `window.open`)
  lists its document and first scripts. New pages are auto-attached
  paused; a popup is released once its requests are recorded (#141).

## [0.19.0-beta.30] - 2026-11-14

Public **BETA**. Fixes for eight bugs two automated test rounds found in
0.18.1-beta.29. Two change behaviour: `--max-instances` now counts the
default instance's slot before its first use (#134), and `upload_file`
hands the browser the resolved path, so a file given through a symlink
reaches the page under its target's name (#136). Also: `--secrets` masks
`\/` and `\u00XX` JSON escapes of ASCII (#129), `evaluate_js` runs
top-level `await` written with parentheses (#135), and Chrome starts on
`about:blank` (#131), records the first navigation's requests (#133),
lists no tab once the last one closed (#130) and survives concurrent
first calls (#132).

### Fixed

- Chrome: several tool calls sent at once as the first calls of a server
  all succeed; one of them failed with "Failed to register default
  session: Instance id 'default' already exists" (#132).
- Chrome: `list_tabs` once the last tab was closed lists no tab, as
  Firefox does, instead of failing with "No tab is open in this
  instance" (#130).
- Chrome: a Chrome the server launches (fresh, relaunched after
  `stop_browser` or `restart_browser`) starts on `about:blank`, as
  Firefox does, instead of its `chrome://newtab/` page. A Chrome started
  with the user's own profile (`--user-profile`) still opens the user's
  startup pages (#131).
- `--secrets`: a value is now masked when a page returns it from a JSON
  encoder that writes `/` as `\/` (PHP's `json_encode` by default) or
  `&`, `<`, `>` (Go's `encoding/json`), also `'` and `=` (Gson), as
  `\u00XX` escapes, with lower- or uppercase hex (PHP's `JSON_HEX_*`
  flags), also inside a tool's JSON reply (#129).
- `upload_file` hands the browser the resolved path it checked against
  the upload roots, not the path given: the browser opens a file only
  when the page reads it, and a symlink repointed in between made it read
  a file outside the roots. A file given through a symlink now reaches
  the page under the name of the file it points to (#136).
- `evaluate_js`: top-level `await` followed by `(` or inside parentheses
  (`(await fetch(u)).json()`, `await (await fetch(u)).text()`,
  `await (1+2)`) now works on both browsers, as in a console; the page
  read it as a call to a function named `await` and failed with a
  `SyntaxError` or `ReferenceError`. An expression using `await` outside
  every function now runs as an async function at once, instead of
  after the browser refused it (#135).
- `--max-instances` holds the default instance's slot before its first
  use: `open_instance` is refused once only that slot is left ("Instance
  limit reached (N, the default instance included)"). Instances opened
  first filled the cap, and every later call on the default instance
  failed with "Instance limit reached" (#134).
- Chrome: `get_network_logs` after the first `navigate` of a fresh
  instance lists every request of the page (document, scripts, fetches),
  as Firefox does. The tab was navigated while its domains were still
  being enabled, so its first requests often went unrecorded; starting
  on `about:blank` (#131) made it rarer, and the navigation now enables
  the tab's Network domain first (#133).

## [0.18.1-beta.29] - 2026-11-13

Public **BETA**. Fixes for three bugs an automated test round found in
0.18.0-beta.28: `--secrets` now masks non-ASCII values returned as JSON
`\uXXXX` escapes (#126), `--downloads-dir` denies downloads into a
read-only instance folder instead of letting Firefox remove and recreate
it (#128), and `list_tabs` on a fresh Chrome instance connects to the
browser and lists its start tab as Firefox does (#127).

### Fixed

- `--secrets`: a value with characters outside ASCII is now masked when a
  page returns it from a JSON encoder that writes ASCII only (Python's
  `json.dumps`: `\u017d` for `Ž`, a surrogate pair above U+FFFF), with
  lower- or uppercase hex digits, also inside a tool's JSON reply (the
  backslashes doubled) (#126).
- `--downloads-dir`: an instance folder that exists but cannot be written
  (read-only) now denies every download, as one that cannot be created
  does, and is left as it is. Firefox canceled the first download,
  removed the folder, made it anew and completed the next downloads into
  it (#128).
- Chrome: `list_tabs` on an instance no tool has used yet (before any
  navigation, or right after `open_instance`) now lists its start tab, as
  Firefox does, instead of no tab. Like any other tool it now launches or
  connects to the instance's browser, so it also relaunches a browser
  that `stop_browser` stopped (#127).

## [0.18.0-beta.28] - 2026-11-12

Public **BETA**. Fixes for four bugs an automated test round found in
0.17.0-beta.27, and the Firefox side of one of them. With `--local`, a
redirect's remote target no longer stays readable when it stops the load:
a dialog right after `load` or in a burst, a debugger pause (Chrome and
Firefox), or a dialog during `lighthouse_report` now sends the tab back to
`about:blank` with the `--local` error. With `--downloads-dir`, downloads
never fall back to the browser's own folder. Behaviour change:
`open_instance` refuses a label whose downloads folder name would be over
255 bytes (85 characters outside `a-z0-9-_`) when `--downloads-dir` is
given.

### Fixed

- `--local` on Chrome: three ways a page that is not local stayed readable
  after a redirect to it. `lighthouse_report` failed quoting a dialog the
  page opened while loading, without the `--local` check (#122). A page
  that opened a dialog right after `load` made `navigate` take the URL it
  was given for the one the tab ended on, so it reported success; a burst
  of dialogs made sending the tab back to `about:blank` fail (#123). A
  page that paused in the debugger while loading failed `navigate` naming
  the pause, and `resume` let it load (#124). The tab's history is now
  read even while a dialog blocks the page, and `navigate` (also
  `history`), `reload` and `lighthouse_report` treat a pause like a
  dialog: on an address that is not local, the dialog is dismissed or the
  paused script ended, the tab goes back to `about:blank` (tried again if
  the page blocks it anew), and the call fails with the `--local` error.

- `--local` on Firefox: the same pause as #124 (a redirect's remote target
  stopping in the debugger while loading, with a breakpoint set or
  `pause_on_exceptions` on) failed `navigate` naming the pause, and
  `resume` let the page load. `navigate` (also `history`) and `reload` now
  resume the pause and send the tab back to `about:blank` (tried again if
  the page pauses anew), and fail with the `--local` error. A local page's
  pause still stops the call for the agent to inspect.

- `--downloads-dir`: a long or non-ASCII instance label (`'A' * 90`,
  `'数' * 30`) needed a folder name over the 255 bytes file systems take;
  the folder could not be created, and the browser saved the instance's
  downloads to `~/Downloads` without saying so. `open_instance` now
  refuses such a label, naming the length; and a downloads directory that
  cannot be created denies every download (Chrome
  `Browser.setDownloadBehavior` `deny`, Firefox `denied`) instead of
  leaving the browser's default folder in place (#125).

## [0.17.0-beta.27] - 2026-11-11

Public **BETA**. `evaluate_js` takes an opt-in `user_gesture`, so an
expression can call the APIs browsers keep for a user action (fullscreen,
clipboard writes, popups) on Chrome and Firefox. Fixes for four bugs an
automated test round found in 0.16.0-beta.26: with `--local`, a page that
is not local and opens a dialog while loading is now blanked too;
`--secrets` masks a value inside a `JSON.stringify` that the tool reply
escapes again; history back on the tab an instance starts with stops at
the agent's first page; and two `--downloads-dir` labels can no longer
share a folder. Behaviour changes: a label that is not only lowercase
letters, digits, `-` and `_` gets a new downloads folder name, and a
Firefox the server launched replaces its start tab with a new blank tab.

### Added

- `evaluate_js` `user_gesture: true` runs the expression as if the user had
  just interacted (Chrome `Runtime.evaluate` `userGesture`, Firefox
  `script.evaluate` `userActivation`), so it can call the APIs browsers
  keep for a user action: `requestFullscreen()`, clipboard writes,
  `window.open()` past the popup blocker. Off by default; the server's own
  evaluations never ask for it. Firefox 160 made the flag dependable: from
  then on, an evaluation without it keeps the activation a click gave
  (#121).

### Fixed

- `--downloads-dir`: two instance labels that cleaned to the same name and
  shared a 32-bit hash (`!@^^&!` and `!$%*!!`) still shared one downloads
  folder. A folder name now spells every byte it replaces: `~` and two hex
  digits (`a/b` is `a~2fb`, `MyLabel` is `~4dy~4cabel`), and an empty
  label or a device name Windows reserves gets a trailing `~` (`con~`,
  `instance~`). Behaviour change: a label that is not only lowercase
  letters, digits, `-` and `_` gets a new folder name; `default` and the
  generated ids (`chrome-1`) keep theirs (#120).

- `--secrets`: a value with a quote or a backslash (`Qx"y\z7731`) showed
  in full when `evaluate_js` returned a `JSON.stringify` of it: the tool's
  JSON reply escaped it a second time, and only the once-escaped form was
  masked. Every masked form of a value (as is and URL-encoded) is now also
  masked escaped inside JSON strings up to four deep (#118).

- `navigate` `history: "back"` on the tab an instance starts with went
  past the agent's first page: on Chrome to its new-tab page
  (`chrome://new-tab-page/`), on Firefox to `about:blank`, then failed
  with a protocol error (Firefox's `about:home`). As for `open_tab` tabs,
  it now fails with "There is no previous page" and stays on the first
  page. Chrome treats a first entry on its new-tab page as the tab's
  creation page; a Firefox the server launched replaces its start tab
  with a new blank tab (whose blank page the first navigation replaces)
  instead of navigating it to `about:blank` (#119).

- `--local`: a redirect to a page that is not local and opens a dialog
  while loading made `navigate` (Chrome, Firefox) and `open_tab` (Firefox)
  fail quoting the dialog, and the tab stayed there: after
  `handle_dialog`, `evaluate_js`, `snapshot` and `list_tabs` read the page.
  `navigate` (also `history`), `open_tab` and `reload` now check where the
  tab is when a dialog interrupts them (Firefox: when they fail): on an
  address that is not local the dialog is dismissed, the tab goes back to
  `about:blank`, and the call fails with the `--local` error (#117).

## [0.16.0-beta.26] - 2026-11-10

Public **BETA**. Fixes for three bugs a second automated test round
(qa-loop) found in 0.15.0-beta.25. Logs: no `RUST_LOG` level or directive
makes the WebSocket, HTTP or proxy layers log frames, payloads or proxy
credentials (a `--secrets` value reached stderr at `trace`). Output files
(`save_pdf`, `record_video`, `profile_page_performance`) are written from a
handle on their upload root, so swapping a directory for a symlink during
the call can no longer send them outside (new dependency `cap-std`).
Chrome: `open_tab` keeps the history entries a page pushes while loading.
Behaviour change: on Chrome, `navigate` `history: "back"` never moves to
the blank page a tab was created with, as on Firefox.

### Fixed

- `RUST_LOG=trace` (or `debug`) wrote every WebSocket frame to and from
  the browser to stderr, `--secrets` values typed with `fill_input`
  included (`tungstenite::protocol`), and `reqwest` logged a proxy URL
  with its credentials at `debug`. The WebSocket (`tungstenite`,
  `tokio_tungstenite`) and HTTP (`hyper`, `hyper_util`, `h2`) crates and
  `reqwest` are now capped at `info`, like the CDP client and the MCP
  transport, and a `RUST_LOG` directive that asks one of them, or one of
  their modules (`tungstenite::protocol=trace`), for more is dropped (#114).

- `save_pdf`, `record_video` and `profile_page_performance` could still
  write outside the upload roots when a directory under them was swapped
  for a symlink between the path check and the write (the #106 fix
  checked the resolved path, then wrote by name). The file is now written
  from a handle on its upload root (`cap-std`): the swapped directory
  fails the write, and no file, final or temporary, lands outside (#115).

- Chrome: `open_tab` dropped the history entries a page pushes while it
  loads (`pushState`, as SPA routers do), so `history: "back"` failed
  where Firefox went back (#116). The blank creation page is now dropped
  only when the history is exactly that page and the URL; and `navigate`
  `history: "back"` never moves to a blank first entry, so 'back' behaves
  as on Firefox also after `open_tab` without `url` and a `navigate`
  (behaviour change: it went to `about:blank`). On Chrome,
  `history.length` still counts that blank page when the page added
  entries while loading (`pushState`, a script redirect).

## [0.15.0-beta.25] - 2026-11-09

Public **BETA**. Fixes for the nine bugs an automated test round (qa-loop)
found in 0.14.0-beta.24, several of them in the security features. Output
files (`save_pdf`, `record_video`, `profile_page_performance`) can no longer
be written outside the upload roots through a symlink; `--secrets` also
masks a value the browser URL-encoded (a GET form); `--local` checks where
the tab ended, so a redirect to a remote address fails and the tab goes back
to `about:blank`. `--proxy-server host:port` works (it means `http://`).
Firefox: `wait_for` ends at once when its tab or instance closes, and the
docs no longer claim mocked routes answer while offline. Chrome: `open_tab`'s
URL is the tab's first history entry. Behaviour changes: an invalid
`--proxy-server` stops the server at start-up; a `--downloads-dir` instance
label that is not lowercase letters, digits, `-` and `_` gets a new folder
name with a hash.

### Fixed

- `--local`: a `navigate`, `open_tab` or `lighthouse_report` to a local URL
  that redirected to an address that is not local loaded that page and
  answered as if nothing happened. `navigate` (also `history` back or
  forward), `open_tab`, `reload` and `lighthouse_report` now check where the
  tab ended: on a network address that is not local they fail
  (`Navigation failed: the tab ended on an address that is not local ...
  (<origin>)`) and the tab goes back to `about:blank`, on Chrome and
  Firefox. `lighthouse_report` without `url` refuses a current page that is
  not local before loading it. The redirected request is still sent: the
  browser follows it before the server sees it. Still checked only before
  they start: the raw tools and the `enable_proxy_auth` pre-warm page; not
  checked: the reloads of `profile_page_performance` and `pause_on_load`
  (#105).
- `save_pdf`, `record_video` (`path`) and `profile_page_performance`
  (`save_path`) could write outside the upload roots through a dangling
  symlink under them: the check fell back to the unresolved path, and the
  write created the link's target wherever it pointed. A dangling symlink is
  now refused, a symlink to a file under the roots writes that file, and
  the file is written by moving a new file into place, so a symlink created
  after the check is replaced instead of followed (#106). A replaced file
  keeps its mode; writing now needs write access to the file's directory.
- Firefox: a `wait_for` whose instance was closed (`close_instance`) kept
  checking the page until its timeout (up to 30 s more) and blamed "a
  reply over 256 MB"; one whose tab was closed also ran to its timeout. It
  now ends at once: `The connection to Firefox dropped while running
  wait_for: the instance was closed ...`, or, when Firefox destroys the tab
  (`browsingContext.contextDestroyed`), `The tab closed while running
  wait_for.`, as on Chrome (#107).
- Firefox: `set_offline` documented that mocked routes still answer while
  the tab is offline, but Firefox's offline emulation fails their requests
  too (`NetworkError`). The README and the tool description now say so,
  and on Firefox `set_offline` (with routes) and `mock_route` (while
  offline) add a note to their reply (#108).
- `--secrets`: a secret typed into a form that the page submits with GET
  reached the agent URL-encoded (`p%40ss+w%26rd9`) in `list_tabs`,
  `wait_for`, `evaluate_js`, `get_network_logs` and `snapshot`. Values are
  now also masked as a form, `encodeURIComponent` and `encodeURI` encode
  them, with upper- or lowercase hex digits (#109). A value that starts or
  ends with `"` is now masked whole inside JSON; it was masked short of its
  quote, which left the reply's JSON malformed.
- `--proxy-server host:port` (no scheme) launched Chrome with
  `--proxy-server=<unparsable url>`, so every navigation failed with
  `net::ERR_NO_SUPPORTED_PROXIES`, and Firefox failed at its first tool. A
  proxy without a scheme now means `http://host:port`, also for
  `open_instance`'s `proxy` and `restart_browser`'s `proxy_server`. A value
  that is not an `http`, `https`, `socks4` or `socks5` proxy URL (or
  `direct://`) stops the server at start-up, or fails the tool, with a
  message that does not repeat it; Firefox still takes only `http` and
  `socks5`, and says so when it launches (#110).
- An unknown argument's hint listed `copy_cookies`, `source_profile` and
  `confirm_restart`, which tools/list hides without
  `--allow-cookie-import`; it now lists the arguments tools/list shows
  (#111).
- Chrome: a tab `open_tab` opened with a `url` kept the blank page it was
  created with as its first history entry, so `navigate` `history: "back"`
  from that page went to `about:blank`. The URL is now the first entry, and
  'back' fails without moving, as on Firefox (#112).
- `--downloads-dir`: instances labelled `a/b` and `a_b` (or `A` and `a`, on
  a case-insensitive file system) shared one downloads folder, so their
  files mixed and were renumbered. A label that is not already lowercase
  letters, digits, `-` and `_`, is empty, or is a device name Windows
  reserves (`con`, `nul`) now gets `~` and a hash after its cleaned name
  (`a_b~3a8e75c1`). Behaviour change: such a label's folder has a new
  name; `default` and the generated ids (`chrome-1`) keep theirs (#113).

## [0.14.0-beta.24] - 2026-11-08

Public **BETA**. A Lighthouse-style report, a smaller tool list and fixes
found by a test round on Chrome 156 and Firefox 159. `lighthouse_report`
scores a cold mobile or desktop load 0-100 for performance (FCP, LCP, TBT,
CLS and Speed Index from a Chrome trace), accessibility, SEO and best
practices, with the points each failing check costs. The default tool list
costs 26% fewer tokens: shorter descriptions after the TDQS criteria, MCP
read-only and non-destructive annotations, and the debugger in a group of
its own. Chrome: an instance whose last tab was closed can open one again,
and a crashed page is refused at once naming `reload`; `navigate` and
`open_tab` refuse `javascript:` URLs and URLs without a scheme on both
browsers; `find_in_snapshot` is fast on large pages. Behaviour changes: the
debugger tools (but `resume`) are listed only with `--tool-groups debug`;
a new tool in the `perf` group.

### Added

- MCP tool annotations: the tools that only read carry `readOnlyHint`
  (`snapshot`, `find_in_snapshot`, `inspect_dom`, `capture_screenshot`,
  `wait_for`, `audit_page`, `call_stack`, `search_scripts`, `get_css_styles`,
  `get_performance_metrics`, the `list_*` and the WebMCP list and get tools;
  not those whose `clear` removes what they read), and those whose effect is
  easy to undo
  `destructiveHint: false` (`open_tab`, `open_instance`, `switch_tab`,
  `scroll`, `hover`, `emulate`, `set_offline`, `mock_route`, `remove_route`,
  `set_breakpoint`, `remove_breakpoint`, `pause_on_exceptions`,
  `webmcp_cancel_invocation`), so clients can tell them
  apart.
- `lighthouse_report` (`perf` group): a Lighthouse-style report of a cold
  load, without the Lighthouse bundle. The page loads from `about:blank` in
  Lighthouse's mobile conditions (412×823 at 1.75×, touch, CPU 4× slower,
  Slow 4G) or its desktop ones, with the cache bypassed, and gets scores
  0-100 for performance, accessibility, SEO and best practices with
  Lighthouse's curves and weights: FCP, LCP, TBT, CLS and Speed Index (from
  the trace's screenshots) on Chrome, and the `audit_page` checks weighted
  as Lighthouse weighs its matching audits. Each failing check says how
  many points it costs in each category and lists its elements with
  snapshot refs; the insights explain the metrics. The tab's own emulation
  is put back afterwards. Firefox: partial (no throttling or trace; FCP and
  LCP only, no performance score; the other categories are scored).

### Changed

- **The debugger tools are opt-in**: `set_breakpoint`, `remove_breakpoint`,
  `step_over`, `step_into`, `step_out`, `call_stack`,
  `evaluate_on_call_frame`, `pause_on_exceptions`, `search_scripts` and
  `pause_on_load` are listed only with `--tool-groups debug` (or `all`); add
  it to the server's arguments to debug JavaScript. Called without it, they
  fail naming the flag. `resume` stays listed, so a page that paused itself
  (an older Firefox ignores the option that turns `debugger;` off) can go on.
  The default tool list drops from 41 to 31 tools.
- Tool descriptions are shorter and say when to use a sibling instead
  (`audit_page` vs `lighthouse_report`, `evaluate_js` vs
  `evaluate_on_call_frame`, `get_console_logs` vs `get_issues`...), following
  the TDQS criteria: what a parameter's own description says is no longer
  repeated (a few details moved to the parameters), and the browser limits
  and failure modes stay. Parameter descriptions are shorter too.
- With both changes the default tool list costs 6 668 tokens instead of
  8 994 (8 495 with `--tool-groups debug`).
- Built with `cdp-browser-lite` 0.4.3 (`cdp-lite` 0.3.2): a command whose
  caller stops waiting no longer leaves its reply slot behind until Chrome
  answers, and the commands `lighthouse_report` sends to a page a dialog
  blocks (to put the tab's emulation back) are written without a reply slot
  at all.

### Fixed

- Chrome: once an instance's last tab is closed, `open_tab` opens a new one;
  it failed (`No suitable Chrome target found`), as did every other tool,
  until `restart_browser`. A tool that needs a tab then says to open one
  with `open_tab`, the same on both browsers. `close_tab` answers once
  Chrome stopped listing the page (it answered before the page was gone, and
  a tool called right after could connect to the dying page) (#101).
- Chrome: when a tab's page crashes, a call in flight ends at once and the
  next ones fail at once (`The tab's page crashed ...: call reload, or
  navigate, to load it again`) until `reload` or `navigate` loads it again.
  Each one took 10 to 30 s and failed with unrelated errors (a promise that
  never settles, a command timeout, an internal error). Firefox lets no page
  crash on demand, so it is not covered (#102).
- `navigate` and `open_tab` refuse a `javascript:` URL, pointing to
  `evaluate_js`, and a URL without a scheme (suggesting `http://` for
  `localhost:8080` or `example.com:8080`), on both browsers before anything runs. Chrome answered that
  a `javascript:` navigation failed though its script ran, Firefox waited
  30 s for a `load`; a URL without a scheme was a raw protocol error on
  Chrome and a path of the current site on Firefox. Firefox words a URL it
  lets no automation open (`about:config`, `chrome://`) as a navigation
  failure instead of a raw protocol error (#103).
- `snapshot`, `find_in_snapshot` and `audit_page` read each field's labels
  from one map per document or shadow root, built once per call, on both
  browsers. Each element's `labels` scanned the whole document: the first
  `find_in_snapshot` on a page with 30 000 buttons took 7 s (now about
  0.15 s) (#104).
- Chrome: a click whose handler closes its own tab no longer waits 10 s and
  fails now and then when Chrome never answers the button's release: the
  tab's closing ends the wait (#90).

## [0.13.0-beta.23] - 2026-11-07

Public **BETA**. Uses two new Chrome 156 DevTools features and fixes found
by a test round on Chrome 156. `record_video` records a video of a Chrome
tab, and `evaluate_on_call_frame` takes `scope` to evaluate in an
enclosing scope of a paused frame, whose scopes `call_stack` now lists.
Without `--port` the default Chrome instance launches a Chrome of its own
instead of attaching to whatever Chrome ran on 9222. On an attached Chrome
with tabs, input actions no longer name the tabs already open as opened by
them, and a screenshot of a minimized window restores it for the capture.
Behaviour changes: without `--port` the server no longer attaches to a
Chrome on 9222 (pass `--port 9222` to do so); `--port 0` is refused;
`list_instances` shows the port the instance's Chrome runs on; `call_stack`
frames gain `scopes` on Chrome; a new tool in the `files` group.

### Added

- `record_video` (`files` group, Chrome 156 or later): `action: "start"`
  records the tab (`frame_rate`, `max_width`, `max_height`) while other
  tools act on it, and `action: "stop"` writes the MP4 (AV1) to `path` or a
  new temporary file and answers its path, size and duration. Firefox
  refuses it with a capability error: WebDriver BiDi has no video
  recording (#99).
- `evaluate_on_call_frame` takes `scope` on Chrome 156 or later: it
  evaluates in that scope of the frame's chain, to read a variable an inner
  one of the same name hides; `call_stack` lists each paused frame's scopes
  (`index`, `type`, `name`) on Chrome. A scope past the chain fails naming
  the frame's scopes; an older Chrome (which ignores it), or a browser whose
  version could not be read, refuses it; and Firefox refuses it: its
  debugger evaluates in the innermost scope only (#100). The E2E suite's
  Chrome now needs version 156 or later.

### Changed

- Without `--port`, the default Chrome instance launches a Chrome of its
  own on a free port, with the launch options it was given (`--headless`,
  `--window-size`, `--proxy-server`...). It attached to whatever Chrome
  was already running on 9222 (another MCP session's, visible, with its
  tabs) and ignored those options without a word. To attach to a running
  Chrome, pass its `--port` (`--port 9222`); a remote `--host` and
  `--user-profile` still attach on 9222 when no port is given.
  `list_instances` shows the port the instance's Chrome runs on (#96).

### Fixed

- Chrome: on a browser that already had tabs when the server attached, the
  first input actions no longer say they opened those tabs (`The action
  opened tabs tab-12, tab-13…`, or at the 16-tab cap `opened 3 tabs that are
  not tracked`): Chrome announces its open pages again when the server
  starts watching them, and those registered during an action were taken
  for tabs it opened. A page announced twice is counted once (#97).
- Chrome: `capture_screenshot` of a tab whose window is minimized restores
  the window for the capture and minimizes it again. It failed telling the
  agent to use `switch_tab`, which cannot restore a window (#98).

## [0.12.0-beta.22] - 2026-11-07

Public **BETA**. Fixes found by a comparison with other browser MCP
servers and by the end-to-end suite. Chrome's `navigate` waits for the
new page's own `load` (the previous page's could end the wait, and the
next navigation then cancelled the new page), and stepping, `resume` and
`pause_on_load` answer once the pause is recorded. A tab opened beyond an
instance's 16 tabs is named as not tracked instead of leaving the agent's
tab hidden, and Firefox no longer lists the copies of iframes `save_pdf`
makes as tabs. A click whose page closes its own tab is reported as done
on both browsers. Element screenshots put the page's scroll back.
Behaviour changes: `snapshot` lines of fields with a placeholder gain
`[placeholder="…"]`; Chrome's `profile_page_performance` without a reload
gives the page's own load timings (they were `null`) and `emulate` with
`mobile` may add `notes`; Firefox no longer lists DevTools windows as tabs.

### Fixed

- A tab a page opens while its instance already holds 16 tabs (the most
  it tracks) is named in the action's reply as not tracked, with how to
  make room (`close_tab`), and the agent's tab stays in front, on both
  browsers. It was dropped without a word: the new tab stayed in front and
  later actions on the agent's tab (now hidden) timed out (#95).
- Firefox: top-level contexts that are not tabs (Firefox gives them a
  numeric id) are no longer listed as tabs: `save_pdf` of a page with
  iframes left one per iframe (the copies Firefox makes to print), which
  `close_tab` could not close and which used up the instance's 16 tabs;
  a DevTools window was listed too (#95).
- `capture_screenshot` of an element puts the page's scroll back after the
  capture (and its scrollable boxes'), also when it fails; it was left
  where the element was. A hidden or zero-size element is refused before
  anything scrolls. An element outside the page fails saying so on both
  browsers (Firefox failed with a raw protocol error, Chrome answered an
  image of nothing), and one partly outside is cut to the page, with a
  note (#89).
- A click (or another input action) whose page closes its own tab
  (`window.close()`) is reported as done, with a note naming the tab that
  closed during the action and the tab now active, on both browsers. Firefox failed with a
  raw protocol error from `input.releaseActions` (the click had happened);
  Chrome said nothing of the closed tab (#90).
- `snapshot` shows a field's placeholder (`[placeholder="you@example.com"]`,
  often the format it expects) when it is not already the field's name; a
  labelled field hid it (#91).
- Chrome: `emulate` with `mobile` says why the page lays out wider than
  asked (a page without a viewport meta tag gets a phone's 980 px layout
  viewport); the width it answered was unexplained. `profile_page_performance`
  without a reload gives the current page's FCP, LCP, DCL and Load from the
  Web Performance APIs, as Firefox does, with a note saying so (or that the
  page reports none); they were all `null` without a word (#92).
- Chrome: `step_over`, `step_into`, `step_out`, `resume` and
  `pause_on_load` answer once the tab's debugger state recorded the new pause. A `call_stack` or
  `evaluate_on_call_frame` right after could still read the state before
  the pause ("the debugger is not paused") or the previous one (#94).
- Chrome: `navigate` waits for the `load` of the page it navigates to.
  The `load` of the previous page, when it was still loading, ended the
  wait early: the reply came before the new page had loaded (or even
  entered the history), and a navigation right after could cancel it, so
  `history: "back"` later went to the wrong page (#94).

## [0.12.0-beta.21] - 2026-11-05

Public **BETA**. Debugging, evaluation and diagnostics fixes found by a
comparison with other browser MCP servers. `set_breakpoint` takes a
`condition` and a `log` (logpoints) on both browsers, and a script's file
name instead of its URL. `evaluate_js` previews the values it answered as
`null` (Maps, Sets, typed arrays, Errors, cycles, getters that throw), the
same on both browsers. Chrome no longer stays stuck as paused after a
navigation while paused, and `pause_on_load` answers once the page paused.
`get_issues` counts Chrome's repeated reports once and names the elements
an issue is about; Firefox's `get_css_styles` names each rule's stylesheet
and finds every element. The schema of `emulate` and `pause_on_exceptions`
lists the values they accept. Behaviour changes: `evaluate_js` answers a
preview (`preview: true`) where it answered `value: null`;
`profile_page_performance` refuses an `action` it does not know (it
profiled without a reload); `get_issues` counts distinct reports.

### Added

- `set_breakpoint` takes `condition` (pause only when the expression is
  truthy) and `log` (a logpoint: the value goes to the console as
  `logpoint <url>:<line>: <value>` and the page never pauses; with
  `condition`, only when it holds), on both browsers. A `url` without a
  scheme (`app.js`) names the loaded script whose URL ends with it; several
  are refused, naming them. With none loaded, Chrome waits for the first
  script ending with it (it used to accept a URL that never bound, silently)
  and Firefox refuses it. A breakpoint not bound yet says so in its reply's
  first line (#87).
- `evaluate_js` previews values without a JSON form, the same on both
  browsers, with `preview: true`: a Map as `[key, value]` pairs, a Set or a
  typed array as its items, an Error as `{name, message, stack}`, a cycle as
  `"[Circular]"` and a getter that throws as `"[Thrown: message]"`; the
  `description` names it (`Map(2)`, `Uint8Array(3)`, `TypeError: bad`).
  They came back as `value: null` (#88).

### Fixed

- The input schemas of `emulate` (`cpu_performance_tier`) and
  `pause_on_exceptions` (`state`) list the values the tools accept
  (`low`, `uncaught`...). They listed the capitalized names (`Low`,
  `Uncaught`...), which the tools refused, so a client that sends only
  schema values could not use these options (#82).
- `profile_page_performance`'s `action` is an enum in the schema (`none`,
  `reload`). A value it does not list now fails the call; before, it was
  ignored and the page was profiled without a reload (#82).
- Chrome: navigating (or reloading) while the debugger is paused no longer
  leaves the tab stuck as paused. Chrome tears the paused page down
  without saying it resumed, so `click_element` and the other input tools
  kept refusing to run, `call_stack` showed the old stack and only a new
  instance got out of it. The pause is now forgotten when its page (or
  frame) goes, and when Chrome refuses a `resume` or a step as not paused;
  steps then answer "the debugger is not paused" instead of Chrome's raw
  error. Firefox: a navigation or reload of a paused tab forgets the pause
  it replaced once it answers, as the debugger can say it resumed only
  later, and input tools briefly refused to run on the new page (#83).
- Chrome: `pause_on_load` answers once the reloaded page paused, with
  where (or that it had not paused within 5 s). It answered "paused" before
  the pause, so `call_stack` right after said "not paused" and `resume`
  failed with Chrome's raw error. The pause, before the page's first
  script, is named: its frame's URL is `browser-control-mcp://pause_on_load`
  (it was an anonymous frame without a URL) and `call_stack` gives the
  reason `pause_on_load`; `search_scripts` leaves that script out. `resume`
  before the pause says it has not come yet (#84).
- `get_issues` on Chrome counts an issue once per distinct report: Chrome
  sends its form issues twice with the same details, so the counts were
  doubled (`[x4]` for two fields). The elements an issue of the tab is
  about follow its line as `selector [ref=eN]` (in `include_details`,
  `elements` with ref, selector and opening tag); before, only the first
  one's node id was in the details. The common codes and form problems
  have a title (`[GenericIssue] Form fields share an id: ...`). Firefox
  reports its deprecation warnings (a synchronous XHR...) as
  `DeprecationIssue` (#85).
- Firefox: `get_css_styles` names the stylesheet of each rule. Firefox 159
  names a rule's sheet only by an id its debugger cannot resolve here, so
  every rule was attributed to the page's URL; the page now finds the sheet
  holding a rule with the same selector and declarations (`@import`ed,
  nested, adopted and shadow-root sheets included). `@container` at-rules
  keep their container's name and query on both browsers (Firefox gave
  `@container` alone, Chrome dropped the name). The tool's description no
  longer says shadow roots and frames are out of reach on Firefox: both
  work (#86, #93).
- Firefox: `evaluate_js` describes an Error by its name and message (it
  said `Error`), a typed array by its class and length (`TypedArray`) and a
  function by its source (`function`); an object with a getter that throws
  no longer fails with a raw protocol error. On both browsers an exception
  whose position is outside the expression (Firefox's own wrapper, line
  306; where a rejected promise settled, on Chrome) is reported without it
  (#88).
- Firefox: `get_css_styles` no longer answers "Element not found" for an
  element that is there. In some Firefox instances the inspector's walker
  does not resolve the element's content DOM reference (more often for an
  element in a frame), and no retry helped; the element is then taken from
  the object the evaluation found it as (#93).
- Chrome: `reload` notices a pause in the debugger that comes right after
  Chrome answers the reload. It listened for pauses only once the reply was
  read, so such a pause was missed and the call waited 30 s for `load`
  (seen on a slow machine).

## [0.11.0-beta.20] - 2026-11-04

Public **BETA**. Deeper debugging and inspection on both browsers. The
debugger steps into and out of calls (`step_into`, `step_out`), lists the
paused stack (`call_stack`: frames, why it paused, what was thrown, and on
Chrome the async callers), evaluates in any frame (`frame_index`) and pauses
on exceptions (`pause_on_exceptions`). `get_css_styles` explains how an
element is styled (matched rules in cascade order, overridden declarations,
computed values). `get_issues` lists what the browser diagnosed that the
console hides (blocked cookies, CORS, CSP, mixed content; Chrome's Issues
panel). `emulate` takes `cpu_performance_tier` on Chrome. Behaviour changes:
Chrome enables its `Audits` domain in every tab and frame; pausing on
exceptions lets the page's `debugger;` statements pause it again, as a
breakpoint does.

### Added

- `get_css_styles` explains how an element is styled, on both browsers
  (#59): the rules that match it in cascade order, each with its selector,
  stylesheet and 0-based line and column, the at-rules around it and its
  declarations marked `important`, `invalid` or `overridden` (worked out
  the same way on both browsers); its pseudo-elements; optionally its
  ancestors' rules and the browser's own; and the computed values of what
  it declares. `properties` narrows it to some properties and `max_rules`
  bounds it. Chrome reads them with its `CSS` domain; Firefox with its
  inspector, which needs its debugger port.

- `get_issues` lists the problems the browser diagnosed in the tab that the
  console hides or words vaguely: a cookie blocked or warned and why, a CORS
  or Content-Security-Policy block, mixed content, one line each
  (`[CookieIssue] ExcludeSameSiteNoneInsecure: SetCookie cookie "a" @ …`),
  folded with their repeats, with `code`, `include_details` and `clear`. On
  Chrome they are its DevTools Issues panel (the `Audits` domain, now
  enabled in every tab and frame of another origin); Firefox has no such
  panel, and its security console messages are read as issues. (#60)

- The debugger goes deeper, on both browsers (#67): `step_into` and
  `step_out`; `call_stack` lists the paused frames (function, URL, 0-based
  line and column), why the page paused and what it threw, and on Chrome
  the async callers (`setTimeout`, promises); `evaluate_on_call_frame` takes
  `frame_index` to evaluate in a caller; `pause_on_exceptions` (`none`,
  `uncaught`, `all`) pauses on exceptions, per tab. Pausing on exceptions,
  like a breakpoint, lets the page's `debugger;` statements pause it again.

- `emulate` takes `cpu_performance_tier` (`low`, `mid`, `high`, `ultra`,
  `unknown`, or `none` to remove it) on Chrome: the tier
  `navigator.cpuPerformance` reports, so a page that picks a lighter
  experience on slow devices can be tested; it stays across calls, `reset`
  removes it, and the reply shows the tier and what the page reads
  (`cpu_performance`). Firefox has no `navigator.cpuPerformance`: the option
  fails there naming it. (#61)

## [0.11.0-beta.19] - 2026-11-03

Public **BETA**. Downloads are saved per instance and reported on both
browsers: an input action that downloads a file names the saved file,
`list_downloads` lists them, and `--downloads-dir` keeps them after the
instance closes. `get_network_logs` shows what it hid: sizes of bodies over
2 MB, redirect hops, CORS reasons, streams the page closed, and on Firefox
request types and bodies. Chrome watches dedicated workers (their requests
and console). Accepting a `beforeunload` waits for the navigation it allowed.
`snapshot` names tree items and shows descriptions, pressed, current and live
states; console counters and timers, `(in promise)` rejections and prompt
defaults behave the same on both browsers; a newline in a textarea is the
Enter key, `scroll` can turn the mouse wheel, and input actions note file
choosers and same-document URL changes. Behaviour changes: Chrome intercepts
file choosers (none opens on screen); `redirects` in `get_network_logs` are
`{url, status, location}` objects; an unset `same_site` is `null` on
Firefox too.

### Added

- Downloads are saved and reported on both browsers (#77). A click that
  downloads a file used to say only that the page reacted, and the agent
  could not find the file. Now each instance saves downloads in a directory
  of its own, the input action's reply says
  `The action downloaded data.csv (8 bytes) to <path>.` (or that the file
  is still downloading, or was canceled), and the new `list_downloads` tool
  lists them with their state, sizes and tab. The directory is
  `--downloads-dir <DIR>/<instance id>` (new flag), else a `downloads`
  folder inside the instance's temporary profile (deleted with it), else a
  new folder in the system temp directory (an attached browser, or
  `--user-profile`). A file is never replaced: Chrome saves each download
  under its guid, then the server names it `data.csv`, `data (1).csv`...;
  Firefox numbers them itself (`data(1).csv`).

### Fixed

- Chrome: `search_scripts` finds an inline script the debugger no longer
  holds. One that had already run could be released while its page sat in
  the back-forward cache, and Chrome does not announce it again when the
  page comes back, so a search for code visible in the page found nothing
  (an intermittent E2E failure). The page's `<script>` elements are now
  searched too: such a match has `scriptId: null`, `lineInScript` and a note
  to reload the page before setting a breakpoint in it. (#62)
- Input actions miss fewer effects (#81), the same on both browsers: in a
  textarea or contenteditable, `fill_input` types a newline as the Enter key
  (Chrome inserted it as text with no key; Firefox sent a key named `\n`),
  and a contenteditable whose new line is a block no longer reads as
  reformatted. `scroll` with `wheel: true` dispatches a real mouse wheel
  event at an element or the viewport's centre, for a canvas or map that
  listens to `wheel`. An action that opens a file chooser says so (Chrome
  now intercepts file choosers: none opens on screen; `upload_file` sets
  the files), and one that changes the URL without loading a page
  (`history.pushState`, a `#fragment`) names the new URL; on Firefox,
  `list_tabs` follows such URL changes too.
- Console and dialog details (#80). On Firefox, `console.count` and the
  timers keep their count and time (`counter: 2`, not `counter [x2]`), and
  its own messages (a rejected cookie, a CSP report) no longer read
  `Uncaught`. An unhandled rejection reads `Uncaught (in promise) …` on
  both browsers (Firefox: with its debugger port). Accepting a `prompt`
  without `prompt_text` answers its default, as a user pressing OK does (it
  answered `""`). A cookie without `SameSite` has `same_site: null` on both
  browsers (Firefox said `"Default"`).
- `snapshot` shows more of what assistive technology reads (#79), the same
  on both browsers: a tree item is named by its own text (`treeitem "src"`,
  not its nested items' text; it had no name), the cells of a `grid` are
  `gridcell`, and elements show `[description="…"]` (`aria-describedby`,
  `aria-description`), `[pressed=…]`, `[current=page]` and `[live=polite]`
  (an `aria-live` element without a role is now listed, as `generic`;
  `alert`, `status` and `log` are live regions).
- Accepting a `beforeunload` with `handle_dialog` returns once the
  navigation it allowed committed, and the reply names the URL reached
  (both browsers). A `navigate` right after used to race it: on Chrome it
  met the dialog again and the tab stayed blocked; on Firefox it failed with
  `Beforeunload prompt was rejected` while the tab ended on the page the
  dialog let it go to. (#76)
- Chrome: what a dedicated worker does reaches the tab's logs. Its
  requests were missing from `get_network_logs` and its script stayed
  `pending`; its `console.log` read as `info` (Chrome's `Log` domain has no
  `log` level). Each worker is now attached like a frame of another origin
  (its own session, `Runtime` and `Network`; within the 50 watched targets
  per tab), and the tab's copies of its console messages are dropped. (#75)
- `get_network_logs` shows what it used to hide (#78):
  - A response body over 2 MB has `response_body_omitted` with its size,
    instead of a bare `null`.
  - A redirected request is still one line, but it says
    `(after N redirects from <first URL>)` and `url_filter` matches any
    hop. Its `redirects` are now `{url, status, location}` objects instead
    of bare URLs.
  - A CORS block names its reason: Chrome
    `net::ERR_FAILED (blocked by CORS: MissingAllowOriginHeader)`. Firefox
    showed the response as `200 OK`; the request now fails with
    `blocked by CORS: <reason>`, read from Firefox's console error.
  - On Chrome, a request the page canceled after its response arrived (an
    `EventSource` it closed) keeps its status, with
    `canceled_by_page: true`, instead of `failed: net::ERR_ABORTED`.
  - Firefox: fetches and XHRs have a `resource_type` (`fetch`,
    `xmlhttprequest`), and request bodies are kept (`request_post_data`, with
    `request_post_data_encoding: "base64"` for a binary one).

## [0.11.0-beta.18] - 2026-11-03

Public **BETA**. Consistency fixes on both browsers. `webmcp_cancel_invocation`
cancels a pending WebMCP invocation; `webmcp_invoke_tool` waits 10 s by
default (`timeout_ms`), takes no `frameId` when one frame has the tool, and
`webmcp_list_tools` is compact. Tab tools behave the same on Chrome and
Firefox (`close_tab` defaults to the active tab, one rule for the next active
tab, `list_tabs` in tab order, Chrome registers its first tab after
`restart_browser`). Chrome `search_scripts` no longer counts or searches the
server's snippets or a previous page's scripts; `resume` and the other
debugger tools word "not paused" the same on both browsers. Chrome `emulate`
measures the page once a resize landed. Behaviour changes: `webmcp_list_tools`
answers `{frameId, tools}`; `webmcp_invoke_tool` waits 10 s instead of 30 s.

### Added

- `webmcp_cancel_invocation` (`--enable-webmcp`, Chrome) cancels a pending
  WebMCP invocation with `WebMCP.cancelInvocation`; one Chrome no longer
  knows (its page navigated away) is marked `Canceled`. (#73)

### Fixed

- Chrome: `emulate` measures what the page sees once a resize (or a reset)
  landed: the next `resize` event or two animation frames, at most 500 ms.
  Chrome answers the override before the renderer resizes, so the reply
  could hold the previous size on a fresh instance. (#74)
- Debugger tools no longer leak internals (#66):
  - Chrome: `search_scripts` neither counts nor searches the server's own
    snippets nor the scripts of a page the tab left. Its script list was
    never cleared on navigation: after a change of process Chrome reuses
    script ids, so a stale entry named the server's outline snippet, and a
    page with 5 scripts counted 38. The list is now cleared when the page's
    contexts are, and scripts created over the protocol (no URL and no
    stack) are left out; a page's own `eval` stays.
  - `search_scripts` with `debug` answers JSON (`{scripts, errors}`), not
    Rust's `Debug` format.
  - Chrome `evaluate_on_call_frame` on a page that is not paused fails with
    `the debugger is not paused`, as on Firefox and as `step_over`.
  - `resume` on a page that is not paused answers `The debugger was not
    paused: nothing to resume.` with `{paused: false}` on both browsers
    (Firefox failed with `wrongState`, Chrome answered either way).
  - Firefox RDP failures say `Firefox (RDP) protocol error in <request>`;
    they were labelled BiDi.
- Tab tools behave the same on both browsers (#69):
  - `close_tab` without `tab_id` closes the active tab, as every other tool
    omitting it acts on it (it failed with `missing field \`tab_id\``).
  - Closing the active tab activates the most recently active tab still
    open, else the newest one (by number: `tab-10` after `tab-9`). Chrome
    picked an arbitrary tab when none had been active, Firefox the highest
    id as text.
  - `list_tabs` lists the tabs by number on both browsers.
  - After `restart_browser`, Chrome registers the new browser's first tab
    (it listed none until the next call), as Firefox does.
- WebMCP tools are easier to drive (#73):
  - `webmcp_invoke_tool` waits 10 s by default (it blocked 30 s), or
    `timeout_ms` (at most 60 000); the pending reply says how to poll or
    cancel the invocation. `frameId` is optional when one frame registers
    the tool (a clear error names the frames otherwise).
  - A pending invocation whose page navigated away carries a `note` in
    `webmcp_get_invocation` and `webmcp_list_invocations` (it showed
    `Pending` forever).
  - `webmcp_list_invocations` takes `status` in any case.
  - `webmcp_list_tools` is compact JSON: `{frameId, tools}` with the frame
    once when shared, no empty `required` and no false annotations (on
    knot.kz, 789 tokens instead of ~1700).

## [0.11.0-beta.17] - 2026-11-02

Public **BETA**. Fixes found probing the debugger, tab and raw protocol tools
on both browsers. The browser's front tab now stays on the active tab (pages
in background tabs were hidden, with `requestAnimationFrame` stopped and
Chrome screenshots timing out); a click whose handler pauses or opens a
dialog after an `await` is noted at once; Chrome `snapshot`,
`find_in_snapshot` and `emulate` answer on a paused page; Firefox
`search_scripts` sees inline scripts and modules, `step_over` and `resume`
report a breakpoint hit again in a loop, and `get_custom_events` keeps every
subscribed event and RDP event packets; Chrome `navigate` to a hash route
reports the new URL; `webmcp_invoke_tool` passes a page tool's error and
blocks through. Behaviour changes: `open_tab` makes the new tab active.

### Changed

- `open_tab` makes the new tab the active one (the tools that omit `tab_id`
  act on it), as the browser shows it, Playwright MCP's `browser_tabs` and
  chrome-devtools-mcp's `new_page` do. Before, the previous tab stayed
  active while the browser showed the new one. (#68)

### Fixed

- Firefox: `profile_page_performance` with `action: "reload"` and
  `disable_cache: true` no longer fails with `Argument "ignoreCache" is
  not supported yet`: it bypasses the cache with `network.setCacheBehavior`
  (restored on every exit path). A reload Firefox aborts with
  `NS_BINDING_ABORTED` right after navigating to a page that mounts frames
  during hydration (as MDN does) is retried once after 50 ms instead of
  failing. `forced_reflows.total_ms` no longer serializes `-0.0` when there
  are none. (#58)
- Firefox: `search_scripts` finds every script of the page, not only the
  first one Firefox announced: inline scripts, modules and scripts loaded
  later were missing (`Total cached scripts: 1` on a page with five). Each
  thread is now asked for its `sources`, merged with the announced ones;
  pause locations and breakable columns use the same list. (#62)
- The browser's front tab is kept on the active tab. After a click that
  opened a tab (`target=_blank`, a popup, `window.open`), after
  `close_tab` and after a page or the user closed a tab, the active tab was
  left in the background: its page was `hidden`, `requestAnimationFrame`
  stopped (Chrome) or ran at about 1 s (Firefox), and on Chrome an element
  screenshot hung 10 s before a raw CDP timeout. On Chrome,
  `capture_screenshot` of a tab still in the background now fails at once,
  naming `switch_tab`. On Chrome, a click whose reply came before the new
  tab was registered no longer misses the "opened tab" note: it waits (at
  most 2 s) for the pages Chrome announced. (#68)
- Chrome: `snapshot`, `find_in_snapshot` and `emulate` answer at once on a
  page paused in the debugger, instead of failing after 10 s with
  `CDP Error: Command Runtime.evaluate timed out after 10s`: their
  synchronous snippets are no longer awaited (Chrome runs no microtask while
  paused). `emulate` with `geolocation` on a paused page says the position
  is read once the page resumes. (#64)
- An input action (`click_element`, `press_key`, `fill_form`, `drag`,
  `hover`) whose handler pauses in the debugger or opens a dialog after an
  async step (an `await`, a timer, a fetch) no longer waits 2 s and answers
  a plain success: the watch of the page settling ends at once and the
  reply notes `{paused, location}` or `{dialog}`, as for a handler that
  blocks right away. Both browsers. (#65)
- Chrome: `navigate` to another fragment of the current page (a hash route
  such as `#/contact`) answers the new URL; it often answered the previous
  one, read from a history entry Chrome had not updated yet. The URL now
  comes from the page's `Page.navigatedWithinDocument`. (#70)
- Firefox: `step_over` and `resume` that stop at the same place again (a
  breakpoint in a loop, hit on the next iteration) report the pause with
  its location, instead of waiting 2 s and answering `paused: false` while
  the page was paused. (#63)
- `webmcp_invoke_tool` maps a page tool's MCP-shaped result
  (`{content: [...], isError}`) to its own reply: the page's text and image
  blocks as they are, and `isError: true` as a tool error. Before, a failed
  page tool answered as a success with its error buried in the text, and
  its output came as JSON escaped inside a string. (#72)
- Firefox: `get_custom_events` gets every event the agent subscribed to
  with `send_bidi_command`, also those the server handles itself
  (`browsingContext.load`, `contextCreated`, `log.entryAdded`,
  `network.*`...), which were silently dropped. A tab opening or closing,
  and an event without a context (`script.realmDestroyed`), go to the
  active tab. The event packets an actor sends after a `send_rdp_request`
  to it (`evaluationResult` after `evaluateJSAsync`, `pageError` after
  `startListeners`) are kept too, as `rdp.<type>` (at most 16 actors
  watched). Firefox itself sends `script.realmCreated` only for a new
  tab's first document. (#71)

## [0.11.0-beta.16] - 2026-11-02

Public **BETA**. `audit_page` (`perf` group) audits the rendered page for
accessibility, SEO and best-practice problems on Chrome and Firefox, with the
same script and no Lighthouse bundle (each failing check lists its first 10
elements with their snapshot refs); `emulate` gains `cpu_throttling` and
`network_throttling` on Chrome; `profile_page_performance` adds INP, LCP image
discovery, DOM size, oversized/unsized images and third-party weight on both
browsers, and on Chrome extracts `forced_reflows` from the trace, measures
`unused_code` (JavaScript and CSS) on a reload and saves the raw trace with
`save_path`; `get_performance_metrics` takes `collect_garbage: true` and reads
`Memory.getDOMCounters` on Chrome. Behaviour changes: `get_performance_metrics`
sorts its metrics by name.

### Added

- `emulate` gains `cpu_throttling` (`1` to `20`, e.g. `4` for a 4× slowdown)
  and `network_throttling` (`slow-3g`, `fast-3g`, `4g` or `none`; Chrome
  DevTools names such as `Slow 3G` and `Fast 3G` are accepted too) on Chrome,
  kept in the tab's emulation state across calls, reported in the reply and
  cleared by `reset: true`. On Firefox, where WebDriver BiDi has no CPU or
  bandwidth/latency throttling, they fail naming them. (#52)
- `profile_page_performance` with `insights: true` adds Interaction to Next
  Paint (`inp`: worst interaction, target and input/processing/presentation
  breakdown), LCP image discovery (`lazy_loaded`, `fetch_priority`), DOM
  size (`nodes`, `max_depth`, `widest_element`, `max_children`), oversized
  or unsized images (`images`) and third-party origins (`third_parties`),
  with findings when they cross the web.dev and Lighthouse thresholds, on
  both Chrome and Firefox. (#53)
- `audit_page` (`perf` group) audits the rendered page for accessibility
  (images without alt text; fields, buttons and links without a name;
  `html lang`; heading order; duplicate ids; broken `aria-labelledby` and
  `aria-describedby`; `tabindex` above 0; targets under 24×24 px too close
  to another; text contrast under WCAG AA), SEO (title, meta description,
  viewport, vague link text, uncrawlable links, canonical, `noindex`) and
  best practices (doctype and quirks mode, HTTPS, mixed content, distorted
  images, console errors), with the same script on Chrome and Firefox and
  no Lighthouse bundle. Each failing check lists its first 10 elements with
  a snapshot ref, a selector, its start tag and a detail; `categories`
  narrows it. (#55)
- `get_performance_metrics` takes `collect_garbage: true`, which collects
  garbage before reading on Chrome (`HeapProfiler.collectGarbage`), and adds
  the live `Documents`, `Nodes` and `JSEventListeners` of
  `Memory.getDOMCounters`, so reads after repeating an action show what it
  leaked; its metrics are sorted by name. On Firefox, where WebDriver BiDi
  cannot force a collection, a note says so. (#57)
- `profile_page_performance` with `insights: true` and `action: "reload"`
  adds `unused_code` on Chrome: the bytes of JavaScript that never ran and
  of CSS that matched nothing during the load (`Profiler` precise coverage
  and `CSS` rule usage, as Lighthouse's "Reduce unused JavaScript / CSS"),
  with the 5 files that waste most and a finding over 50 KB. Without a
  reload, and on Firefox (no coverage over WebDriver BiDi), it is `null`
  with a note saying why. (#54)
- `profile_page_performance` on Chrome extracts `forced_reflows` from the
  trace when `insights: true` (`Layout` and `UpdateLayoutTree` events with a
  JavaScript stack, grouped by call site, with a finding over 30 ms; `null`
  with a note on Firefox) and takes `save_path` (`.json` or `.json.gz` under
  the upload roots) to write the raw trace for Chrome DevTools or Perfetto
  (refused on Firefox before running). (#56)

### Fixed

- `snapshot` names an element by the text slotted into its shadow tree
  (a web component's button labelled by a `<span><slot></span>`):
  `innerText` does not see slotted nodes, so it had no name. (#55)

## [0.10.0-beta.15] - 2026-11-02

Public **BETA**. Fixes from a comparison round against Playwright MCP,
chrome-devtools-mcp and a Puppeteer MCP (now repeatable with
`make compare`): `snapshot` lists a native `<select>`'s options, marks
rejected fields `[invalid]` with their error, and gives refs to draggable
elements and drop zones; `fill_input` picks several options of a
`<select multiple>`; `press_key` takes `Control+a`; `navigate` and `reload`
name HTTP authentication (Firefox waited 30 s on its prompt). Behaviour
changes: on a `<select multiple>`, `fill_input` selects exactly the options
its text names (it added one); the error for a missing option names it.

### Fixed

- `snapshot` and `find_in_snapshot` list the options of a native `<select>`
  under its combobox, with `[selected]` and `[disabled]` and optgroups as
  groups: only the chosen one showed, so an agent had to guess a label to
  learn the choices. `snapshot` lists the first 25 and says how many more;
  `find_in_snapshot` searches them all. Options have no ref: `fill_input`
  picks one by its label or value. (#46)
- `navigate` and `reload` to a page behind HTTP authentication (401) fail at
  once saying so, with the scheme and realm of its challenge and how to log
  in (the credentials in the URL, which the browser keeps for the session):
  Chrome only said `net::ERR_INVALID_AUTH_CREDENTIALS`, and Firefox showed
  its prompt while the call waited 30 s and answered the previous page.
  (#50)
- `press_key` takes a key written with its modifiers, `Control+a`,
  `Shift+Tab` or `ControlOrMeta+c` (Meta on macOS, Control elsewhere), as
  agents write it after Playwright; they add to `modifiers`. It failed with
  `Unknown key 'Control+a'`. (#51)
- `get_network_logs`' note on responses without a body says they are still
  loading or were never read by the page: Chrome never finishes a `fetch`
  whose body the page did not consume, and the old wording (an open event
  stream, no body until it ends) suggested that waiting would help. (#51)
- `snapshot` marks a field the page or the browser rejects `[invalid]`
  (`aria-invalid`, or `:user-invalid` once the user changed it or tried to
  submit), with `[error="..."]` from its `aria-errormessage`,
  `aria-describedby` or the browser's validation message: after a submit an
  agent could not tell which fields were rejected. (#49)
- `snapshot` gives a ref to an element made draggable (`draggable="true"`,
  marked `[draggable]`) and to a drop zone (an `ondrop` or `ondragover`
  attribute): both were plain text, so `drag` needed CSS selectors. (#48)
- `fill_input` (and `fill_form`) on a `<select multiple>` selects exactly
  the options named one per line of `text` (none for an empty one), firing
  `input` and `change` once; an unknown line fails naming it, with nothing
  changed. It could only add one option at a time. (#47)

## [0.10.0-beta.14] - 2026-11-01

Public **BETA**. `emulate` gains `user_agent`, `locale`, `timezone` and
`geolocation` on both browsers, and each call now adds to the earlier ones;
input actions say when they opened a tab; `evaluate_js` takes top-level
`await`; Chrome's snapshot reads closed shadow roots. Behaviour changes:
`navigate` and `reload` fail at once when the page pauses at a breakpoint or
opens a dialog while loading (Chrome waited 30 s); with a modal `<dialog>`
open, `snapshot` lists only the dialog; on Firefox a navigation that becomes
a download fails, as on Chrome; `emulate`'s reply has `user_agent`, `locale`
and `timezone`.

### Fixed

- Chrome: `snapshot` and `find_in_snapshot` read closed shadow roots (some
  design systems and third-party widgets), whose elements were invisible:
  Chrome finds them (`DOM.describeNode` with `pierce`) and hands them to
  the outline for that call only, so the page's own scripts never get them;
  their elements are then reached by ref like any other. Pages up to 20 000
  elements; `host >>> inner` selectors still stop at a closed root. Firefox
  has no equivalent: there they stay out of reach. (#42)
- Firefox: `navigate` to a URL Firefox saves rather than opens (a type such
  as CSV, without `Content-Disposition: attachment`) answered "Navigated
  to" the previous page; it now fails as a download, as on Chrome, from
  Firefox's `browsingContext.downloadWillBegin`. (#39)
- `evaluate_js` takes `await` at the top level (`const r = await
  fetch(u); r.json()`), answering the last statement's value as a console
  does: it failed with a SyntaxError on both browsers. A symbol is described
  as `Symbol(x)` on both (Firefox answered an empty object), and a function
  on Chrome by its code (it answered `{}`). (#43)
- `emulate`: each call adds to the earlier ones, for every option (Chrome
  kept an earlier viewport but dropped the earlier media settings), and it
  emulates `user_agent`, `locale`, `timezone` and `geolocation` on both
  browsers (the page is granted the geolocation permission, and the reply
  says the position it reads). An unknown time zone or locale fails without
  changing anything (Chrome kept the old zone silently). (#43)
- `click_element`, `press_key` and the other input tools say when the
  action opened tabs (a `target=_blank` link, `window.open`), naming each
  with its URL: the new tab was registered, but nothing told the agent to
  look at it. (#41)
- `snapshot` and `find_in_snapshot` show `<progress>` and `<meter>`
  (`progressbar`, `meter`, with their value as `40/100`), say whether a
  `<details>` summary is expanded, mark an open modal `<dialog>` `[modal]`,
  and leave out what the page made inert: `inert` subtrees and, while a
  modal dialog is open, everything outside it (it was listed, and clicking
  it failed as covered). (#40)
- Chrome: `navigate` and `reload` to a page that pauses at a breakpoint
  while it loads (in the page or in a frame of another origin) waited the
  whole 30 s, then answered as if the page were slow. They now fail at once
  naming where it paused, as on Firefox; `resume` lets the page finish
  loading. A page opening a dialog while it loads (`alert()` in an inline
  script) fails at once too, pointing to `handle_dialog`. (#45)

## [0.9.0-beta.13] - 2026-11-01

Public **BETA**. Frames of another origin are now observed and debugged, not
only read and acted in: on Chrome their console messages and requests (bodies
included) join the tab's logs, and on both browsers the debugger searches their
scripts, binds breakpoints in them and pauses, steps and resumes there.
Behaviour changes: a click on a disabled control now fails instead of reporting
success, a pointer action waits up to 2 s for its element to appear or be
enabled, date, time, range and colour inputs get their value set rather than
typed, and on Chrome the scripts of such frames have ids naming the frame
(`2.17`).

### Fixed

- Chrome: `get_console_logs` and `get_network_logs` now include the
  console messages and requests of frames of another origin (payment forms,
  widgets, ads), which run in a process of their own and were missing:
  each tab attaches to its frames as they appear, before their scripts run,
  and feeds their messages and requests to the tab's logs (at most 50
  frames per tab). Their response bodies are read from the frame. Firefox
  already reported them. (#36)
- Chrome: the debugger now reaches the scripts of frames of another
  origin. `search_scripts` finds them (their ids name the frame, `2.17`,
  as each frame numbers its scripts like the page), `set_breakpoint` by URL
  or hash binds in every frame (also frames that load later, before their
  scripts run) and by script id in its frame, and a pause in a frame is
  reported to the call that caused it, inspected, stepped and resumed
  there. A frame's own `debugger;` statements are skipped without
  breakpoints, as the page's. (#36)
- Firefox: the debugger reaches the scripts of frames of another origin too
  (Firefox runs them in their own process, with their own thread):
  `search_scripts` finds them, `set_breakpoint` by URL binds in them, and a
  pause in a frame is inspected, stepped and resumed in its thread. Needs
  `bidi-lite` 0.1.5 through `bidi-browser-lite` 0.1.6. (#36)
- Chrome: a click (or any mouse action) into a frame of another origin
  right after the page loaded was sometimes lost while reported as done:
  Chrome routes input to such an out-of-process frame only once it has
  registered it, and until then the parent page got the event on the
  `<iframe>`. Before the first mouse event into such a frame, the mouse now
  moves to the point until the frame sees it (at most about 1 s). (#44)
- `fill_input` and `fill_form` set `date`, `time`, `datetime-local`,
  `month`, `week`, `range` and `color` inputs: the text was typed into the
  date's segments (Chrome held `61031-02-02` for `2026-10-31`; Firefox left
  it empty), and range and colour inputs were refused. The value is now set
  through the input's native setter, with `input` and `change` events, in
  the format each type expects (`YYYY-MM-DD`, `HH:MM`, a number,
  `#rrggbb`); a range that snaps the value to its step or bounds is noted,
  and a malformed value fails naming the format, leaving the old one. (#38)
- `click_element`, `drag` and the checkboxes of `fill_form` no longer
  report success on a disabled control: its click handler never runs, so
  they now fail with "is disabled; nothing was clicked" and send no input.
  They also wait up to 2 s for an element a CSS selector does not find yet,
  or a control that is disabled, as pages add elements and enable buttons a
  moment after the previous action; the error says how long it waited. A
  ref that names nothing, a hidden or a covered element still fail at once,
  and `hover` on a disabled control works as before. (#37)

## [0.8.0-beta.12] - 2026-10-31

Public **BETA**. Reaches into frames of another origin (payment forms,
embedded editors, playgrounds, widgets), which Playwright MCP already did:
`snapshot` reads them in place with frame refs (`f2e5`), and the input tools
act in them through those refs, on Chrome and Firefox. Behaviour changes:
`snapshot` and `find_in_snapshot` now show the content of such frames
instead of a "not readable" line, iframes read get a `[frame=f2]` mark, and
selectors starting with `f` and a number (`f2e5`, `f2 >>> css`) name
elements of those frames.

### Added

- Frames of another origin (payment forms, embedded editors and playgrounds,
  widgets): `snapshot` and `find_in_snapshot` read them in place, at most 20
  and 5 deep, marking each iframe with its frame number (`[frame=f2]`) and
  prefixing its refs (`f2e5`); `snapshot` with `selector: "f2"` outlines one
  frame. Every selector argument takes those refs and `f2 >>> css`:
  `click_element`, `hover`, `drag`, `fill_input`, `fill_form`, `press_key`,
  `scroll`, `wait_for` and `upload_file` check and act in the frame. Chrome
  reaches an out-of-process frame through its own target (attached for the
  call) and an in-process one through its document, and sends mouse events
  to the tab offset by where the frame shows; Firefox acts in the frame's
  browsing context. Before, such a frame was a "not readable" line and
  nothing inside it could be reached. `evaluate_js` still runs in the page,
  and `capture_screenshot` refuses an element inside such a frame. (#27)

## [0.7.0-beta.11] - 2026-10-31

Public **BETA**. Closes gaps with Playwright MCP and chrome-devtools-mcp and
fixes editors found in real pages: a new `drag` tool (sortable lists,
boards, sliders, HTML5 drag and drop), `navigate` back and forward in the
tab's history, `fill_input` with `append`, and `capture_screenshot` of one
element; `fill_input` now types into Monaco, CodeMirror 6 on Firefox and
TinyMCE on Firefox, and `snapshot` shows the value of ARIA comboboxes,
spinbuttons and sliders. Behaviour changes: the default tool list has one
more tool (about 390 more tokens), `navigate`'s `url` is optional (pass it
or `history`), and `fill_input` on an editor whose content the page does
not expose answers that the text was not checked.

### Added

- `drag` tool: drags an element onto another with the mouse. It waits for
  running animations to end (a sortable list animating its last
  reordering starts no drag), presses on `from` (checked like
  `click_element`), moves in 10 steps 40 ms apart to the centre of `to` and
  releases, so pointer-driven libraries (sortable lists, boards, sliders)
  and HTML5 drag and drop both work. Chrome does both natively; Firefox's
  WebDriver input starts a native HTML5 drag but never drops it, leaving the
  page stuck mid-drag, so there the native `dragstart` is cancelled and the
  drag replayed by script along the path (the reply says so). Checked on
  SortableJS and the-internet's drag and drop on both browsers. (#30)
- `fill_input` takes `append: true`: the text is typed at the end of what
  the field already holds instead of replacing it, in text fields,
  textareas and contenteditable elements, rich text editors included (the
  caret goes to the end of their last text, so the editor records the
  edit). A number, email or date field, which has no caret to move, is
  emptied and retyped whole. The reply says `appended`; a field that did
  not change is an error. Adding to a draft took one `press_key` per
  character before. (#32)
- `navigate` takes `history: "back"` or `"forward"` instead of `url`: it
  moves one entry in the tab's history and waits for that page to load,
  answering like a URL navigation (`Went back to <url>.`). A page restored
  from the back-forward cache, or an entry of the same document
  (`pushState`), answers at once; at either end of the history it fails
  without moving. Before, going back took `evaluate_js` with
  `history.back()`, which answered before the page loaded. (#31)
- `capture_screenshot` takes a `selector` and captures only that element
  (CSS, `host >>> inner` into shadow roots and iframes, or a snapshot ref):
  scrolled into view, clipped to its box, whole even when taller than the
  viewport (at most 16 384 px per side, with a note). Checking one component
  no longer costs a whole viewport image. (#33)

### Fixed

- On Firefox, `fill_input`, `fill_form` and `press_key` type into an
  element inside an iframe (TinyMCE): its script focus left the top
  document's focus on its `<body>`, where Firefox sent the keys, so nothing
  reached the editor and `fill_input` reported that the field held
  "something other than the text". Each iframe the element is in is now
  focused first. (#35)
- `fill_input` replaces the content of CodeMirror 6 on Firefox: the text
  was typed before the old content, because CodeMirror puts its own caret
  back once focused and drops the selection #23 made with a DOM range. A
  contenteditable element now also gets the keys a user presses after the
  range: Control+A (Command+A on macOS) to replace, Control+End with
  `append`. Checked with CodeMirror 6, ProseMirror, Lexical and the test
  page's editor on both browsers. (#34)
- `fill_input` types into editors of their own, such as Monaco (VS Code
  for the web): the snapshot named Monaco's input `textbox "JavaScript
  Input"`, but `fill_input` refused it (not an input, textarea or
  contenteditable element) on Chrome, where it is an `EditContext`
  element, and on Firefox, where it is a hidden textarea, reported success
  while the editor never got the text. Such an editor (an `EditContext`,
  a focusable `textbox` role, or a text field without a visible box) now
  gets a click on its visible container when its input has none, Control+A
  (Command+A on macOS) or, with `append`, Control+End, then the text; its
  content cannot be read back, so the reply says it was not checked. (#28)
- `snapshot` and `find_in_snapshot` show the value of ARIA widgets: an
  `<input role="combobox">` its text (MUI Autocomplete after a pick), a
  spinbutton or slider its `aria-valuetext` or `aria-valuenow` (MUI X
  DatePicker sections), and a button-like combobox the option it shows
  (Radix Select). Before, only text fields, sliders and `<select>` had one,
  so the agent could not see that a pick took. (#29)

## [0.6.0-beta.10] - 2026-10-31

Public **BETA**. Fixes four input and snapshot bugs found while driving a
real web app (Discord): `fill_input` now types into rich text editors
(Slate, Lexical, ProseMirror) so the editor records the edit, styled
checkboxes covered by their own label are clicked, controls shown only on
hover are revealed and clicked, and `snapshot` lists the links and buttons
inside a clickable container. Behaviour change: a covered element now gets
a mouse move before the click is refused.

### Fixed

- `click_element`, `hover` and `fill_form` reach controls shown only while
  the mouse is over something (a message's actions, a row's toolbar): a
  covered element now gets the mouse first and is checked again 100 ms
  later. Discord's message "More" button failed with "covered by
  'div.message…'". An element that stays covered still fails, naming what
  covers it, without a click. (#26)
- `snapshot` and `find_in_snapshot` list what a clickable container holds:
  an element without a role that has a click handler or a pointer cursor
  was a leaf named from its whole text, so a container that sets
  `cursor: pointer` hid every link and button inside it (Discord's whole
  channel list was one line). A clickable that holds interactive elements
  now lists them; one with text only is still one named line. (#25)
- `click_element`, `hover` and `fill_form` click a control covered by its
  own label (or the element its `aria-labelledby` names), as styled
  checkboxes and switches are: they failed with "covered by 'span…'". An
  element under anything else still fails, naming it. (#24)
- `fill_input` and `fill_form` work in rich text editors (Slate, Lexical,
  ProseMirror, Draft.js): a contenteditable element was emptied with
  `textContent = ''`, which removed the nodes the editor renders from its
  own model, so the typed text showed in the page but the editor did not
  record it (Discord's channel topic was never saved), and the tool
  reported success. The content is now selected and the first typed key
  replaces it, as when a user selects all and types; an empty text deletes
  it through the editing commands. (#23)

## [0.6.0-beta.9] - 2026-10-31

Public **BETA**. Spends fewer tokens and answers what the agent needs, after
a side-by-side study with Playwright MCP and chrome-devtools-mcp (now in the
README): `get_network_logs` and `get_console_logs` answer one line per entry
(details on demand), `snapshot` no longer repeats table text, input actions
wait for the page to settle, and `profile_page_performance` explains its
numbers with `insights`. Behaviour changes: the two log tools answer text
instead of JSON unless `include_details: true`, layout tables leave only
their content in `snapshot`, and input actions take ~50 ms more when the
page does not react.

### Added

- `profile_page_performance` takes `insights: true`: what explains the
  numbers, read in the page with the Web Performance APIs on both browsers:
  the document's TTFB, server time and compression, the LCP element with
  its breakdown (TTFB, load delay, load, render delay), layout-shift
  culprits, render-blocking requests, the slowest requests and the scripts
  of long animation frames (at most 5 each), and `findings` from the web.dev
  thresholds (LCP over 2.5 s, CLS over 0.1, a slow server, an uncompressed
  document, render-blocking requests). Firefox reports no layout shifts,
  render-blocking status or long frames: those are `null`, with notes. The
  reply grows from ~60 to ~600-700 tokens on Wikipedia. (#22)

### Changed

- `click_element`, `hover`, `fill_input`, `fill_form` and `press_key` wait
  for the page to settle before answering: until the DOM stays unchanged for
  50 ms (style changes aside) and the requests the action started finished,
  at most 1 s, on both browsers. They answered in 1-2 ms, before the page
  reacted, so a read right after a click that fetches data saw the old page.
  An action nothing reacts to now takes ~50 ms and keeps its reply; one the
  page reacts to adds how (`The page reacted (the DOM changed, 1 request(s))
  and settled after 134 ms.`), or that it was still changing after 1 s. Not
  done when the action left a dialog open or the page paused. (#21)
- `snapshot` and `find_in_snapshot` no longer print a table's text two or
  three times. A table without headers (`th`, `thead`, `caption`,
  `summary`) and without a role is layout: its `table`, `row` and `cell`
  lines are left out and only their content stays, as in Chrome's
  accessibility tree. A cell is named by its content only when that content
  is plain text (folded into the name, up to 100 characters); a cell with
  links or controls keeps them as children, unnamed. Hacker News went from
  ~8 500 to ~4 500 tokens. (#20)
- `get_console_logs` answers one line per message by default: `[level]
  text @ url:line` (lines from 1), repeats in a row folded (`[x3]`),
  uncaught errors marked (`Uncaught ...`) with up to 5 stack lines
  indented; `include_details: true` keeps the previous JSON. A page with
  six messages went from ~550 to ~150 tokens. (#19)
- `get_network_logs` answers one line per request by default (`id METHOD
  url => status [type]`, oldest first), then one per WebSocket frame with a
  payload preview: ~100 tokens for a page of four requests instead of ~2 250.
  The new `request_id` shows one request's headers and body;
  `include_details: true` (now off by default) keeps the previous JSON with
  every request's details. (#18)

### Fixed

- `get_console_logs` previews objects and arrays as the console shows
  them (`hello {n: 1, s: 'x'} [1, 2, 3]`): Chrome printed `Object`, Firefox
  `Object(3) Array(3)`. On Chrome a `console.*` call keeps its location
  (`url`, `line_number`), which was always empty, and `undefined`
  arguments are printed. (#19)
- `get_network_logs` no longer lists the browser's own requests: a freshly
  launched Chrome logged its new-tab page (`chrome://resources/...`, `data:`
  images) before the first navigation. `chrome://`, `devtools://`, `data:`,
  `about:` and extension URLs are not logged. (#18)

## [0.5.0-beta.8] - 2026-10-31

Public **BETA**. Closes the rest of the Playwright MCP comparison: the new
`network` tool group mocks requests (`mock_route`, `list_routes`,
`remove_route`) and takes a tab offline (`set_offline`), `save_pdf` prints
a tab to PDF, and `--secrets` keeps known values out of what the agent
reads. Debugging a paused page works better: `evaluate_js` answers at once
on Chrome, a pause names its script, and the input tools fail at once
naming the pause instead of reporting a click or a text that has not
happened (a behaviour change: they used to "succeed").

### Added

- `--secrets <file>` (dotenv): every tool result and error shows the
  file's values as `<secret:NAME>` (as is or escaped in JSON), and
  `fill_input` / `fill_form` type the value of a `<secret:NAME>` they are
  given, so the agent can fill a password without reading it. A
  convenience, not a security boundary: images are not masked and a page
  can transform a value. Values never reach the logs. (#14)
- `save_pdf`, in the `files` tool group: prints the tab to PDF
  (`landscape`, `print_background`, `scale`, `page_ranges`) and writes it to
  `path`, an absolute `.pdf` under the upload roots, answering `{path,
  bytes, pages}`; without `path` the PDF comes back as an embedded
  `application/pdf` resource (at most 5 MB). Chrome `Page.printToPDF`,
  Firefox `browsingContext.print`. (#13)
- `mock_route`, `list_routes`, `remove_route` and `set_offline`, in the new
  `network` tool group (`--tool-groups network`). A route answers the tab's
  requests whose URL matches a glob with a mocked status, body, content
  type and headers, without reaching the network; the latest matching
  route wins and `list_routes` counts its hits. Chrome uses the `Fetch`
  domain (not while `enable_proxy_auth` is active), Firefox a
  `beforeRequestSent` network intercept. `set_offline` takes the tab
  offline or back online (Chrome still serves its HTTP cache). (#12)

### Fixed

- The input tools (`click_element`, `hover`, `fill_input`, `fill_form`,
  `press_key`) fail at once, naming the pause, when the page is already
  paused in the debugger, and send nothing: the page handles input events
  only once it resumes. Chrome reported a click or a key as done, and
  both browsers blamed the field ("rejected the text") or, on Firefox, a
  covering `html` element. (#17)
- On Chrome `evaluate_js` answers at once while the page is paused in the
  debugger: it waited 10 s and failed with "no result after 10 s", even
  for `1 + 1`, because Chrome cannot await an evaluation while no
  microtask runs. It now evaluates without awaiting, reads a settled promise from
  its state, and fails at once on a pending one, saying to `resume` or use
  `evaluate_on_call_frame`. (#16)
- On Chrome a pause's location names its script: `resume`, `step_over`,
  the `{paused, location}` of `click_element` and `press_key`, and the
  "The page paused in the debugger at ..." message of an interrupted call
  gave `url: null`, because Chrome leaves the deprecated
  `callFrames[].url` empty. The URL now comes from the tab's parsed
  scripts, and the location also carries `script_id` (what
  `set_breakpoint` takes). (#10)

### Changed

- The package description (crates.io, npm, Homebrew `desc`) is 79
  characters instead of 213, within Homebrew's 80, so `brew style` no
  longer flags the formula's `desc` line as too long.

## [0.4.0-beta.7] - 2026-10-31

Public **BETA**. Closes the gaps a comparison with Playwright MCP showed:
`snapshot` and `find_in_snapshot` outline the page with refs every
selector accepts, selectors reach into shadow roots and iframes with `>>>`,
and new tools wait for content (`wait_for`), fill forms (`fill_form`),
upload files, press keys, hover, read and change cookies and web storage,
and emulate viewports. A click into a breakpoint or a dialog answers at once.
Some behaviour changes: the `raw`, `perf`, `storage`, `files` and
`emulation` tools are listed only with the new `--tool-groups` (start the
server with `--tool-groups raw,perf` or `all` to keep `send_cdp_command`,
`get_custom_events` and the performance tools), tool descriptions are about
half as long, and `click_element` succeeds (noting it) when the click opens
a dialog or hits a breakpoint.

### Added

- `--tool-groups` lists opt-in tool groups, comma separated: `storage`
  (`cookies`, `web_storage`), `files` (`upload_file`), `raw`
  (`send_cdp_command`, `send_bidi_command`, `send_rdp_request`,
  `get_custom_events`), `perf` (`get_performance_metrics`,
  `profile_page_performance`), `emulation` (`emulate`), or `all`. A tool of
  a group that is off fails naming the flag. The tool list stays fixed for
  the server's life (MCP 2026-07-28 forbids it to change as a side effect of
  a call), so there is no tool to switch groups on during a session.

- `emulate`: the tab's viewport (`width`, `height`, `device_scale_factor`,
  and on Chrome `mobile` with touch) and, on Chrome, CSS media features
  (`color_scheme`, `reduced_motion`, `forced_colors`, `media: print`);
  `reset` removes them. It answers what the page now sees, measured in it
  (size, pixel ratio, media queries). Firefox emulates the viewport and
  pixel ratio through `browsingContext.setViewport`; its WebDriver BiDi has
  no media or touch emulation yet, so those options fail there naming
  them. Responsive and dark-mode checks needed raw protocol commands. (#9)

- `cookies` and `web_storage` (Chrome and Firefox). `cookies` gets, sets
  and deletes cookies: those the page's URL (or `url`) would be sent, or
  those of a `domain`, optionally by `name` (Chrome `Network.*Cookie*`,
  Firefox BiDi `storage.*` in the tab's partition, with the same filters
  and replies). `web_storage` gets, sets, deletes and clears the page's
  `localStorage` or `sessionStorage`. Both hide values (often session
  tokens), giving their length, unless `show_values: true`. Cookies could
  only be imported from your Chrome before. (#8)

- `press_key` and `hover` (Chrome and Firefox), and `button`,
  `click_count` and `modifiers` for `click_element`. `press_key` presses
  one key (a character, Enter, Tab, Escape, Backspace, Delete, the arrows,
  Home, End, PageUp, PageDown, Insert, Space, F1 to F12) with Control,
  Shift, Alt or Meta held, in `selector` (focused first) or the focused
  element, as a user (Chrome `Input.dispatchKeyEvent`, Firefox key
  actions); a shortcut types nothing, and a dialog or debugger pause the key
  causes is noted like for a click. `hover` moves the mouse over an element
  after the same visibility checks as `click_element`. A right click opens
  context menus and `click_count: 2` double-clicks. These needed raw
  protocol commands or synthetic JavaScript events, which many pages
  ignore. (#7)

- `upload_file` (Chrome and Firefox): sets the files of an
  `<input type=file>` as a user picking them (Chrome
  `DOM.setFileInputFiles`, Firefox `input.setFiles`); the page gets `input`
  and `change`. Only files under the upload roots are accepted: the
  server's working directory and the system temp directory, or the
  directories of the new repeatable `--upload-root` flag, checked once `..`
  and symlinks are resolved, so the agent cannot hand a page any file of
  the machine. Uploads needed three raw CDP commands, on Chrome only. (#6)

- `fill_form` (Chrome and Firefox): fills several fields in one call, in
  order. Text fields, textareas, contenteditable elements and `<select>`s
  go through `fill_input`; a checkbox or radio takes `true` or `false` and
  is clicked only when its state differs. It answers
  `Filled N fields.` with each field's outcome (`filled`, `selected`,
  `checked`, `unchecked`, `unchanged`), never the values, and stops at the
  first field that fails, naming it and what was done before. A login form
  took one call per field. (#5)

- `snapshot` and `find_in_snapshot` (Chrome and Firefox): an outline of the
  page with one line per element with a role (`button "Sign in" [ref=e7]`,
  `textbox "Username" [ref=e3]`, `heading "Cart" [level=2] [ref=e1]`...),
  its name, states and value, indented under its parent, through open
  shadow roots and same-origin iframes, hidden elements left out; and a
  search over that outline that returns only the matching lines under their
  ancestors (a 1500-row page: 143 characters to find a button instead of a
  50 000-character snapshot). The `selector` of `click_element`,
  `fill_input`, `scroll` and `wait_for` accepts the refs, so agents no
  longer write CSS from raw HTML. Computed in the page with the same
  JavaScript on both browsers (one outline, refs that resolve the same
  way); refs are kept per element while it is in the page and end when the
  page navigates; password values are never shown. (#4)

- Selectors of `click_element`, `fill_input`, `scroll` and `wait_for` reach
  into open shadow roots and same-origin iframes with `>>>`
  (`my-widget >>> button`, `#frame >>> #email`, chainable), on both
  browsers. `inspect_dom` showed those elements but no tool could act on
  them. A click inside iframes is checked for overlays in each document and
  lands at the right point of the top window; a part that is neither an
  open shadow host nor a same-origin iframe fails naming it. `fill_input`
  also recognises fields of another frame (they failed as "not an input").
  (#3)

- `wait_for` (Chrome and Firefox): waits until the page's visible text
  contains `text` or no longer contains `text_gone`, the first element
  matching `selector` is `visible`, `hidden`, `attached` or `detached`
  (`state`), and/or the tab's URL contains `url`, checking every 100 ms up
  to `timeout_ms` (default 5000, at most 30000). It answers
  `Waited N ms for ...` with `{elapsed_ms, url}`, or fails naming what is
  still missing and where the page is. Text includes open shadow roots and
  same-origin iframes; a check the page did not answer (a navigation) is
  retried; a JavaScript dialog or a debugger pause ends the wait at once.
  Agents no longer have to write polling promises in `evaluate_js`. (#2)

### Changed

- The `raw`, `perf`, `storage`, `files` and `emulation` tools are no longer
  listed by default: 33 tools are (plus `enable_proxy_auth` and the WebMCP
  tools behind their flags). Start the server with `--tool-groups raw,perf`
  (or `all`) to keep `send_cdp_command`, `get_custom_events` and the
  performance tools.
- Tool and argument descriptions are about half as long (the tool list of
  every tool went from 72 986 to 35 568 characters, about 18 000 to 9 000
  tokens; the 33 default tools take 23 555), and `instance_id` / `tab_id` no longer say "Chrome".

- `click_element` succeeds when the click opens a JavaScript dialog or its
  handler pauses in the debugger: the click happened, so the reply says so
  (`... The page opened a JavaScript confirm dialog ("Delete?"), which
  blocks it: call handle_dialog ...`), followed by `{"dialog": {...}}` or
  `{"paused": true, "location": ...}`. It was an error, which invited
  agents to click again. Calls whose answer is missing (`evaluate_js`) or
  that may have stopped half way (`fill_input`) still fail. (#11)

### Fixed

- A call whose own code hits a breakpoint (`click_element` on a button whose
  handler has one, `fill_input`, `scroll`, `evaluate_js`, `navigate`,
  `reload`) fails at once on both browsers with where the page paused and
  how to go on (`evaluate_on_call_frame`, `resume`, `step_over`). It waited
  for the 10 s command timeout and failed with `Input.dispatchMouseEvent`
  (Chrome) or `input.performActions` (Firefox) "timed out". On Chrome a
  pause must last 200 ms to count, so a page's own `debugger;` the server
  resumes does not fail the call. A Chrome click interrupted on the press
  still sends the release, so the button is not left held. (#1)

## [0.3.6-beta.6] - 2026-10-29

Public **BETA**. `fill_input` types the same way on both browsers,
`evaluate_js` gives objects the same value and names their class,
`inspect_dom` reads shadow roots and same-origin iframes, network logs
carry cookies and no longer wait on open streams, and raw commands that
would break the server's capture are refused. Some behaviour changes:
`fill_input` presses a key per character (about 1 ms each on Chrome),
`evaluate_js` values are their `JSON.stringify` form, `inspect_dom`
returns more HTML, and `send_cdp_command` refuses `*.disable` of the
captured domains and `Browser.close`.

### Fixed

- `set_breakpoint` on Chrome fails for a line with no code at or after it
  in the loaded script with that URL, saying where the script ends, and
  sets nothing (as Firefox does). It answered `resolved: false`, which the
  description explains as "until a script with that URL loads", for a
  script that was loaded already: the breakpoint never fired.

- `inspect_dom` includes open shadow roots (as `<template
  shadowrootmode="open">`) and the documents of same-origin iframes (each
  after an `<!-- iframe <src>: -->` comment), and notes the cross-origin
  iframes it cannot read. Text inside a web component or an iframe was
  reported as not found.

- `get_network_logs` asks for a response body only once the response
  finished loading, and the reply notes the ones still loading (an open
  event stream). On Firefox an open server-sent events stream made every
  call wait 10 s for its body; now it answers at once. Each body waits at
  most 2 s.

- `get_network_logs` on Chrome returns the `Cookie` and `Set-Cookie`
  headers (redacted unless `include_sensitive_headers: true`): Chrome
  reports them only in its ExtraInfo events, which were ignored, so they
  were missing even when asked for. On Firefox a repeated header (several
  `Set-Cookie`) keeps every value, joined by newlines as on Chrome; only
  the last one was kept.

- `capture_screenshot` checks `format` before capturing: `png`, `jpeg`
  (or `jpg`) and `webp`, any case; anything else fails saying so. Firefox
  answered a PNG labelled `image/gif` (or `image/jpg`), and Chrome a raw
  `Invalid image format`. The reply's MIME type is the one of the image's
  bytes.

- `send_cdp_command` refuses the commands that silently stopped what the
  server captures (`Network.disable`, `Page.disable`, `Runtime.disable`,
  `Log.disable`, `Debugger.disable`) or closed the browser
  (`Browser.close`), saying what depends on them; `Network.disable` used to
  leave `get_network_logs` empty without a word. `Fetch.enable` is sent with
  a note that requests now pause until answered.

- `evaluate_js` (and `evaluate_on_call_frame`) gives an object or array the
  same `value` on both browsers: what `JSON.stringify` gives (`toJSON`
  counts, functions drop out), and an object that is not a plain one has
  its class in `description`. `navigator` and `new URL(...)` answered `{}`
  without a word; now `{"value": {}, "description": "Navigator"}` and
  `{"value": "<href>", "description": "URL"}`. Nested functions were `{}`
  on Chrome and `{"type": "function"}` on Firefox, and `location` was `{}`
  on Firefox.

- `fill_input` types the same way on both browsers: Chrome now presses a
  key per character, as Firefox did, so the page's keydown and keyup
  handlers run and can cancel a key (a field refusing `a` got `abc` on
  Chrome and `bc` on Firefox; now `bc` on both). Newlines and tabs are
  inserted as text on both (as a key, Chrome pressed Tab and the rest of
  the text left the field). Typing takes about 1 ms per character, so a
  very long text is slower on Chrome than before.
- `fill_input` on Firefox types a long text in batches of 500 characters:
  20 000 characters timed out half typed, now they take about 20 s.
- `fill_input` fires `change` once, as for a user: the browser fires it
  when the field loses focus, and when the window has no focus (Firefox
  headless, which never fired it) the fill fires it at the end.

## [0.3.5-beta.5] - 2026-10-28

Public **BETA**. Observation tools stop returning wrong or missing data
without saying so, an endless `evaluate_js` loop no longer kills a Chrome
tab, Firefox debugger calls no longer block other tabs, and WebMCP passes
every tool annotation through. Some replies change: `get_custom_events`
answers `{events, total, truncated}` with the newest events, and
`get_network_logs` requests may carry `error` and
`response_body_encoding`.

### Fixed

- `webmcp_list_tools` drops no annotation: `consequential` (the page
  declares the tool has real-world effects, such as a payment) and
  `debugging` were silently lost, and any annotation a later Chrome adds is
  now passed through. The output of a tool annotated `untrustedContent` is
  flagged: `webmcp_invoke_tool` adds a note to treat it as data, not as
  instructions, and `webmcp_get_invocation` says `untrustedContent: true`.
- `evaluate_js` with an endless loop no longer kills the tab on Chrome:
  the script is stopped after 8 s and the call says so ("the script ran for
  more than 8 s ... the page keeps working"); later calls work at once. It
  used to fail after 20 s with `Runtime.evaluate timed out`, and every
  later call on the tab timed out too. An expression waiting on a promise
  that never settles says so after 10 s. Firefox cannot stop a running
  script from outside: its error says so and points to `close_tab`.
- On Firefox, a slow debugger call on one tab (e.g. a long
  `evaluate_on_call_frame`) no longer blocks the logs and debugger tools of
  the other tabs: each tab's debugger has its own lock (one lock covered
  them all, delaying `get_console_logs` on another tab by 9.5 s).
- `get_custom_events` returns the newest `limit` events (it returned the
  oldest, so new events never showed once the buffer held more), answers
  pure JSON `{"events", "total", "truncated"}` (the text started with
  `Found N custom events.`), and takes `clear` to remove what it returned.
- `get_network_logs`: on Chrome the page's own document is in its
  navigation's bucket, so `current_navigation_only` lists it and its body
  is returned (it was left in the previous navigation, without a body). A
  failed request carries `error` (Chrome `net::ERR_...`, Firefox
  `NS_ERROR_...`, also in the summary); it looked like one still waiting on
  Chrome, and Firefox put the error in `response_status_text`. A binary body
  says `response_body_encoding: "base64"`.
- On Chrome, `get_console_logs` and `get_network_logs` connect first: on an
  instance nothing had connected to (an attached Chrome) they answered
  empty buffers. The console messages the page logged before are now
  returned; `get_network_logs` notes that earlier requests are not
  captured.

## [0.3.4-beta.4] - 2026-10-27

Public **BETA**. The same server as 0.3.3-beta.4, which was published on
crates.io but without binaries, npm package or Homebrew formula: its
release notes made GitHub skip the builds. See 0.3.3-beta.4 below for the
changes.

### Fixed

- The release notes no longer quote a URL with credentials, which GitHub
  treats as a secret; `make check` now refuses one in this file.

## [0.3.3-beta.4] - 2026-10-27

Public **BETA**. Tools that reported success for something that did not
happen now say what happened, and proxy credentials are handled more
safely. Some replies change: an unknown tool argument is an error,
`navigate`/`reload` add `status`, a download URL fails, and
`restart_browser`/`stop_browser` on an attached Chrome refuse or only
disconnect.

### Fixed

- `open_instance` without `headless` follows the server's `--headless` flag.
  It always opened a window, even on a server started with `--headless`
  (where there may be no display, as in the Docker image).
- Credentials written in a proxy URL (a user and password before the host,
  from `--proxy-server`, `open_instance`'s `proxy` or `restart_browser`)
  no longer reach the browser: Chrome got them on its command line, readable
  by any local user with `ps` (and ignored them), and Firefox refused to
  launch. `enable_proxy_auth` now falls back to the credentials of
  `--proxy-server`.
- `enable_proxy_auth` with wrong credentials no longer loops: a request the
  proxy challenges again after two answers is cancelled. Firefox re-raised
  the same request forever (about 50 challenges a second, each carrying the
  password); Chrome retried tens of times. On Firefox, calling the tool
  again also removes the previous intercept (each call added one more).
- On Chrome, an instance attached to a browser that was already running on
  its port (not launched by the server) no longer reports a restart or stop
  that did not happen. `restart_browser` (and a `copy_cookies` relaunch)
  fails saying the server cannot relaunch it, and nothing is changed;
  `stop_browser` disconnects and says the browser keeps running. Both said
  "successfully" while the same process kept running without the presets.
- `navigate` and `reload` report the document's HTTP status (`"status":
  404`), and an error status (400 and up) adds a note. A 404 used to look
  like any success, and an error with an empty body failed on Chrome
  (`ERR_HTTP_RESPONSE_CODE_FAILURE`) but succeeded on Firefox: it is now a
  success with its status on both.
- `navigate` to a URL the browser downloads fails with `Navigation failed:
  the URL is a download...` on both browsers. Firefox answered "Navigated
  to" the previous page; Chrome failed with `net::ERR_ABORTED`.
- A tool call with an argument the tool does not have now fails before
  anything runs, naming the argument it was probably meant to be (`tabId`
  answers "did you mean `tab_id`?"). Unknown arguments were ignored, so a
  `tabId` typo ran on the active tab.

## [0.3.2-beta.3] - 2026-10-25

Public **BETA**. Replies up to 256 MB no longer drop the browser connection
(new `cdp-lite` and `bidi-lite` releases).

### Fixed

- Replies up to 256 MB no longer drop the connection: built with `cdp-lite`
  0.3.1 and `bidi-lite` 0.1.4, which accept WebSocket messages up to 256 MiB
  (the WebSocket library's default closed the connection on a frame over
  16 MiB, e.g. an `evaluate_js` string of 20 MB). The lost-connection error
  now names the 256 MB limit.

## [0.3.1-beta.3] - 2026-10-25

Public **BETA**. Size limits: large pages, results, scripts, logs and
screenshots no longer flood the agent or drop the browser connection, and
Chrome reconnects by itself when a reply over 16 MB drops it. Some replies
change (cut texts end with a `[cut: ...]` or `[Truncated: ...]` note,
`evaluate_js` may say `truncated: true`, `inspect_dom` positions are
characters).

### Fixed

- `capture_screenshot` with `full_page` captures at most 16 384 CSS pixels
  per side, from the top left, and then adds a text note naming the
  document's size (a 30 000 px page came back whole).
- Observation buffers keep a bounded copy of each item: a console message
  keeps 10 000 characters, a WebSocket payload 64 000 (`payload_len` is
  the whole length), custom event params over 64 000 characters of JSON
  become `{"truncated": true, "characters": N}`, and `get_network_logs`
  shows at most 64 000 characters of a request or response body. Each cut
  text ends with `… [cut: the first N of M characters]`. Chrome no longer
  fetches a response body whose `Content-Length` is over 2 MB (Firefox
  keeps none larger). Two 3 MB console messages made a 6 MB reply.
- `search_scripts` previews a long line (minified code) as the match with
  100 characters on each side, `…` where it was cut: one hit in a 1.6 MB
  one-line script returned the whole line.
- `evaluate_js` returns at most 100 000 characters of `value`: a longer
  string is cut, and an object or array whose JSON form is longer is
  measured in the page and only described ("too large to return (N
  characters of JSON)"), so it never crosses the connection; the reply
  says `"truncated": true`. A 3-million-element array used to time out on
  Firefox and a 20 MB object to drop the connection. A string result over
  16 MB still drops it (the next call reconnects).
- `inspect_dom` searches and cuts in the page, so a large document no
  longer crosses the connection (a 20 MB page used to drop it on Chrome).
  Without `query` it returns at most 100 000 characters, after a
  `[Truncated: ...]` note naming the total; `before`/`after` are capped at
  10 000. Positions are characters (they were bytes). On Chrome an
  exception in the page is an error (it was an empty success).
- A reply over 16 MB (a huge `evaluate_js` result, a 20 MB page in
  `inspect_dom`) makes the browser close the DevTools connection. Chrome
  then answered `CDP Error: Connection lost` to every later call until
  `restart_browser`; now the next call reconnects by itself (tab ids are
  re-assigned). The failing call explains what happened on both browsers.

## [0.3.0-beta.3] - 2026-10-25

Public **BETA**. Result of a tool-by-tool audit on real Chrome and Firefox:
tools that reported success for an action that did not happen now fail or
say what happened, secrets no longer leak into logs or replies, and a new
`handle_dialog` tool closes JavaScript dialogs. Some replies change (marked
in the entries below: `scroll`, `fill_input`, `click_element` errors,
Chrome `open_tab` ids).

### Added

- `handle_dialog` (both browsers): accepts or dismisses the JavaScript
  dialog (`alert`, `confirm`, `prompt` with `prompt_text`, `beforeunload`)
  open on a tab, and replies with its type and message.

### Changed

- Chrome: when the first call on an instance is `open_tab`, the browser's
  own first page is now registered too (as on Firefox), so the new tab is
  `tab-2` and stays inactive until `switch_tab`; before, it was `tab-1` and
  active.

### Fixed

- Chrome tracks popups (`window.open`) and tabs closed by the page or the
  user when the first call on an instance is `open_tab`; it only did after
  a call that used the instance's default page.
- `navigate` and `reload` keep their 30 s budget on slow pages (both
  browsers). A server slow to answer, or a page slow to fire `load`, hit
  the 10 s protocol command timeout and failed although the navigation went
  on; now the call waits for `load` up to 30 s from its start and answers
  then, with the not-loaded note when it did not come.
- `get_network_logs` `clear: true` removes only the requests and frames it
  returned (with `url_filter`, `type_filter` or `current_navigation_only`
  it used to empty everything, also what was never returned), as
  `get_console_logs` does. WebSocket connections keep their URL after a
  clear (later frames used to have `url: ""`).
- Chrome `pause_on_load` no longer leaves its `debugger;` script injected
  (after which every later load paused): calling it again replaces the
  previous script, and a `resume` Chrome refuses because the reload has not
  paused yet keeps the script pending, so the next `resume` removes it.
- JavaScript dialogs no longer hang the tools. A call during which the page
  opens a dialog (`evaluate_js` running `alert()`, a `click_element` on a
  button that asks `confirm()`, a `navigate` stopped by `beforeunload`)
  fails at once quoting the dialog instead of after a 10–20 s timeout, and
  while a dialog is open the page tools fail naming it and pointing to
  `handle_dialog`. On Chrome the tab used to stay blocked until a raw
  `Page.handleJavaScriptDialog`. Chrome errors are worded with the
  protocol's message instead of Rust debug output (`Timeout { method: ...
  }`).

- Security: with `RUST_LOG=trace` the MCP transport logged every incoming
  tool call in full, including the `enable_proxy_auth` password and raw
  protocol params. Its logs are now capped at `info`, like `cdp-lite`'s.
- Security: copies of the user's cookies (`copy_cookies`) could stay in the
  temp directory: when a launch failed, when a seed was replaced before
  use, when a browser failed to stop, when a partial copy failed, and at
  shutdown after the seeded Chrome had crashed. The seeded profile now
  deletes itself whenever it is dropped, and shutdown drops the seed of an
  instance that is no longer running.
- Security: `get_network_logs` returned request bodies (login forms with
  passwords, token exchanges) and API-key headers such as `X-Api-Key` in
  full by default. Request bodies and every header whose name contains
  `token`, `secret`, `api-key`, `apikey`, `password`, `session`, `csrf` or
  `xsrf` are now `<redacted>` unless `include_sensitive_headers: true`.
- `search_scripts` positions are right, so they can be passed to
  `set_breakpoint` as they are. A match at the start of a line was reported
  at the end of the previous line (both browsers); matches in inline scripts
  were counted from the script, not the page (Chrome); columns now count
  UTF-16 units, as the browsers do, instead of bytes.
- Firefox `set_breakpoint` no longer sets breakpoints that never fire. A
  `column_number` Firefox cannot break on (it ignores those silently) moves
  to the next breakable column of the line once the script is loaded, as on
  Chrome, and the reply says where; a column past every breakable one is an
  error. A second breakpoint at the same location is refused naming the
  first: Firefox keeps one per location, so removing either id used to
  remove both.
- Firefox `evaluate_js` no longer changes the type of nested values: `NaN`
  and `±Infinity` inside objects and arrays were strings (`"NaN"`), `-0`
  was `"-0"`, a BigInt was a string of digits, `undefined` was `null` in
  objects and a cycle was `{}`. Nested values now follow JSON as on Chrome
  (`null`, `0`, `undefined` left out); an object holding a BigInt or a
  cycle has no JSON form and is described (`"Object"`, `value: null`), and
  an object reached twice without a cycle is serialised both times.
- `webmcp_list_tools` no longer hides page tools registered without an
  `inputSchema` (optional in WebMCP); they are listed without one and can
  be invoked.
- Chrome `restart_browser` without `proxy_server` keeps the instance's own
  proxy (the one given to `open_instance` or the previous restart), as on
  Firefox; it used to fall back to `--proxy-server`, or none, silently.
- `get_console_logs`: `console.warn` is level `warning` on Firefox too (it
  was `warn`, so `level_filter: "warning"` found nothing there and `"warn"`
  nothing on Chrome); `level_filter` accepts `warn` as an alias.
- Chrome: the first call on a fresh instance (usually `navigate`) waits
  for the browser's page to register as a tab and uses it. It used to run
  on a session-level connection whose captured state stopped being read
  once the tab registered a moment later, so the first page's network
  requests were missing from `get_network_logs` and `search_scripts` found
  nothing right after it.
- Chrome `enable_proxy_auth` no longer stops answering after falling behind
  a burst of events (it left request interception on with nobody
  continuing the tab's requests, so they hung); whatever ends the handler
  turns interception off. It also subscribes before enabling interception,
  so a request paused right away is not missed.
- A browser that crashed or was killed from outside is reported: every call
  on that instance answers "The browser of this instance closed or crashed
  ... Call 'restart_browser'", its dead tabs are forgotten, and nothing is
  relaunched behind the agent's back. Chrome used to answer `CDP Error:
  Disconnected` forever while silently starting an unused new Chrome (and
  leaking the dead one's pool entry); Firefox answered "the browser was
  stopped" forever. `restart_browser`, `stop_browser` and `close_instance`
  work as usual afterwards. Chrome `open_tab` checks `--local` before it
  starts a browser.
- A page's own `debugger;` statements no longer pause it while the tab has
  no breakpoint (and, on Chrome, no `pause_on_load`). The debugger is
  always attached, so anti-debugging pages (`setInterval(() => {debugger})`)
  and a stray `debugger;` froze every tool on the tab until a timeout. The
  first breakpoint turns them back on, removing the last one turns them off
  (Chrome `Debugger.setSkipAllPauses`, re-applied after cross-process
  navigations; Firefox `shouldPauseOnDebuggerStatement`). Chrome's
  session-level connection drops its debugger once the page is a
  registered tab, so it no longer resumes the tab's pauses.
- `fill_input` no longer types into the wrong element or reports a fill
  that did not happen (both browsers). An element that cannot take the text
  (a plain element, disabled, read-only, a non-text input such as a
  checkbox, or one that cannot take focus) fails with the reason and nothing
  is typed; before, the text went to whichever element had focus. A
  `<select>` gets the option whose value or label equals the text (it used
  to be emptied on Chrome). After typing, a field left empty (it rejected the
  text, e.g. letters in a number field) is an error, and a field holding
  something else (a mask, `maxlength`) succeeds with a note; the text is
  never echoed back. The field is emptied through the native `value` setter,
  which React-controlled inputs observe. On Chrome, an invalid selector
  reports its `SyntaxError` instead of "Element not found". The description
  no longer promises a `change` event: it fires when the field loses focus,
  as for a user.
- `click_element` no longer reports a click that hit another element or
  nothing (both browsers). The element is scrolled into view first (Chrome
  used to click off-screen coordinates into the void; Firefox failed with
  "move target out of bounds"), and the call fails without clicking when it
  has no visible box (Chrome used to click the page corner at (0, 0)) or
  when another element covers the point, naming it (an overlay used to get
  the click on both). Both browsers click the same checked viewport point;
  Firefox no longer leaves the pointer pressed when its actions fail.
- `scroll` no longer reports success when nothing moved (both browsers). The
  reply adds the window positions as JSON `{before, after}` (plus
  `element_in_view` for a selector) after its first line, which says why the
  window did not move when it did not (at the edge, or the page scrolls an
  inner element). Scrolling to a hidden element fails. `x` is no longer
  dropped when scrolling by `pages`.

## [0.2.0-beta.2] - 2026-10-14

Public **BETA**. Firefox debugger internals only; tool replies are the same
as in 0.2.0-beta.1.

### Changed

- `bidi-browser-lite` 0.1.5 (`bidi-lite` 0.1.3). Firefox tabs are attached to
  their debugger with `Debugger::attach_to_context`: Firefox's Remote Agent
  maps each BiDi context to its RDP tab, replacing the match by position in
  the tab lists. Tabs on the same URL, several windows and error pages are
  told apart, and a debugger tool never activates a tab any more (a tab
  Firefox cannot map is an error, not a guess).
- Firefox `set_breakpoint` uses bidi-lite's `set_breakpoint_resolved`: the
  bound column comes from the library (every inline script with the URL is
  searched). A column-less breakpoint for a script not loaded yet fails with
  an argument error asking for `column_number`, as before.

## [0.2.0-beta.1] - 2026-10-13

Public **BETA**. Chrome and Firefox now answer the same replies; several are
incompatible with 0.1.x (marked **Breaking**; see the README's "Migration
from 0.1.x to 0.2.0").

### Changed

- **Breaking:** `navigate` and `reload` answer the same shape on Chrome and
  Firefox once the page fired `load` (at most 30 s): `{url, tab_id, browser,
  notes?}`, `url` being the final URL after redirects and `browser` the
  protocol's ids (Chrome used to answer the raw `Page.navigate` reply without
  waiting, and `{}` on reload). `open_tab` reports the final URL too, and on
  Firefox it now creates the tab blank and navigates once it is registered,
  as on Chrome, so the page's first events are captured.
- **Breaking:** a network error fails `navigate` and `open_tab` on both
  browsers with `Navigation failed: <browser's code> (<url>)` (Chrome used to
  report success with `errorText` inside, or a tab on `chrome-error://`); from
  `open_tab` the error names the tab, which stays open.
- **Breaking:** `evaluate_js` answers `{value, type, subtype?, description?}`
  on both browsers (Chrome used to wrap the value in the CDP `RemoteObject`,
  Firefox to return the bare value). Values without a JSON form (functions,
  DOM nodes, symbols, `NaN`, bigints, maps...) have `value: null` and a
  `description`; on Chrome they no longer fail with "Object couldn't be
  returned by value" or answer `{}` (array-likes such as `NodeList` are
  described, e.g. `NodeList(6)`, as on Firefox). A thrown exception fails
  with the same wording on both: what was thrown plus its 1-based line and
  column.
- **Breaking:** the debugger tools answer the same shapes on both browsers,
  with 0-based lines everywhere: `set_breakpoint` returns an MCP id
  (`bp-N`, also on Chrome instead of the CDP id) with the bound location and
  `resolved`; `remove_breakpoint` takes that id and answers `{removed}`;
  `step_over` and `resume` answer `{paused, location}` (Firefox's step
  location was 1-based; Chrome reported none); `evaluate_on_call_frame`
  answers the `evaluate_js` shape, and an exception in the frame is an error
  on Chrome too (`Evaluation threw: ...`; it used to be a success carrying
  `exceptionDetails`). `step_over` without a pause fails with "the debugger
  is not paused" on both.
- **Breaking:** `get_console_logs` answers `{messages, total, truncated,
  notes?}` instead of a bare array, returns at most `limit` messages (new
  argument, default 200, the most recent ones), and `clear` removes only the
  returned messages (it used to empty the whole buffer, even messages a
  `level_filter` had hidden).

### Added

- Partial `get_performance_metrics` and `profile_page_performance` on
  Firefox, from the standard Web Performance APIs: `Nodes`, `Frames`,
  `Resources` and `TransferSize`; FCP, LCP, DCL and Load (optionally after a
  reload, cache bypassed with `disable_cache`). What Firefox cannot give (JS
  heap, layout counts, long tasks, total blocking time) is `null` or listed
  in a note, never a silent empty value.
- Firefox WebSocket frames in `get_network_logs`, and the console messages
  WebDriver BiDi does not report (script errors with file and line, cookie
  and security warnings, CSS warnings, platform messages) in
  `get_console_logs`, from the RDP watcher of each tab's debugger, in the
  same shapes as Chrome. Each tab's debugger is attached when the session
  starts, when `open_tab` creates the tab, or at the first log call on a tab
  the page opened, matched by its position in BiDi's and RDP's tab lists
  (checked against their URLs), without bringing it to the front. Needs the
  Firefox debugger port (default for a launched Firefox). Messages both feeds report are kept once; console
  `source` labels say what a Firefox message is (`javascript`, `css`,
  `security`, `network`, `other`).
- `--window-size <W>x<H>` (default `1920x1080`): launched Chrome and Firefox
  get the same window size, headless too (they used to pick 921x648 and
  1280x887). Attached browsers keep their window.
- A tab's console buffer is cleared when the tab moves to another site
  (registrable domain, via the `psl` crate's embedded Public Suffix List)
  and kept across subdomains of one site, reloads and same-page
  navigations; the next `get_console_logs` says what was cleared.

- Lifecycle crates bumped: `cdp-browser-lite` 0.4.2 and `bidi-browser-lite`
  0.1.4 (`bidi-lite` 0.1.2). Their mocks now record wire parameters, so the
  Firefox page, input, network and debugger tools and the Chrome domain
  setup are covered by hermetic tests instead of only by the E2E smoke.

### Fixed

- Chrome `get_performance_metrics` returned `{}`: every tab now enables the
  Performance domain when it is registered, the tool enables it on a session
  that missed it, and an empty metric list is an error instead of `{}`.
- The "Chrome not found, use Firefox?" hint no longer ends the library's
  sentence with two periods.

## [0.1.1-beta.1] - 2026-10-12

Public **BETA**: known bugs and Chrome/Firefox differences are listed in the
README ("Limitations and TODO"). The GitHub Release, the shell/PowerShell
installers, the MSI and the npm package start with this version (0.1.0 was
only published to crates.io).

### Changed
- README: per-platform installation section (shell and PowerShell
  installers, npm/npx, Homebrew, MSI, Cargo/binstall, manual download,
  Docker, source) and a one-prompt install for AI agents.
- Releases of beta versions are published as the latest GitHub Release and
  with the npm `latest` tag, so `releases/latest/download/...` installers
  and `npm install -g @raultov/browser-control-mcp` get them.

### Fixed
- A Windows-only unit test failure (path separator in the cookie-import
  error assertion).

## [0.1.0] - 2026-10-12

First public release, **BETA**: known bugs and Chrome/Firefox differences are
listed in the README ("Limitations and TODO").

### Added
- When Chrome is not installed and a Firefox is, the launch error says so
  and tells the agent to ask the user before using `"browser": "firefox"`.
- E2E smoke over stdio MCP against real, visible Chrome and Firefox
  (`make e2e`: launched and attach modes, SIGTERM and relaunch), with
  `tests/chrome.sh` and `tests/firefox.sh` for dedicated test browsers.
- Project scaffolding: quality gates (`make check`: format, clippy with
  warnings as errors, tests, docs, duplication, packaging and version
  consistency), CI on Linux, macOS and Windows, `AGENTS.md`, MIT licence.
- The server code of chrome-debug-mcp 1.5.6 (35 tools, Chrome over CDP),
  copied without its history and renamed: crate and binary
  `browser-control-mcp`, server title "Browser Control MCP".

- `--browser <chrome|firefox>` selects the browser of the default instance
  and `open_instance` takes a `browser` argument (Firefox lands in later
  tasks; until then a Firefox instance answers "not implemented yet").
- Every tool declares what it needs; a tool an instance's browser cannot
  serve fails with an error naming the tool and the browser, before anything
  is sent. `list_instances` shows each instance's `browser` and
  `capabilities`.
- On exit (end of stdin, Ctrl-C, SIGTERM on Unix) the server stops every
  browser it started; the exit code reports instances that did not stop.

- **Firefox support** over WebDriver BiDi (`--browser firefox`, or
  `open_instance` with `browser: "firefox"`): tabs, `navigate`, `reload`,
  `evaluate_js` (values as plain JSON), `inspect_dom`, `scroll`,
  `click_element` (real pointer input), `fill_input` (real key input),
  `capture_screenshot`, `get_console_logs`, `get_network_logs` (with response
  bodies; no WebSocket frames) and `get_custom_events`; instance tools
  (`open_instance`, `close_instance`, `restart_browser`, `stop_browser`,
  `list_instances` with the Firefox version). Events of iframes are kept with
  their tab. Firefox instances are launched with an ephemeral profile, or
  attached with `--firefox-port`.
- **JavaScript debugging on Firefox** over the Firefox Remote Debugging
  Protocol: `set_breakpoint` (by `url`), `remove_breakpoint`, `resume`,
  `step_over` (reports the new location), `evaluate_on_call_frame` and
  `search_scripts`. The debugger port is on by default for launched Firefox
  instances; `--no-firefox-debugger` turns it off. `pause_on_load` is Chrome
  only for now.
- Firefox flags: `--firefox-path`, `--firefox-port`, `--firefox-rdp-port`,
  `--no-firefox-debugger`. `--enable-automation` is reported as ignored on
  Firefox instances by `list_instances`.

- `send_bidi_command` (raw WebDriver BiDi; refuses `session.new`,
  `session.end`, `browser.close` and removing the server's own subscription;
  its `session.subscribe` events feed `get_custom_events`) and
  `send_rdp_request` (raw Firefox RDP, with `thread`/`console`/`root`
  shortcuts). Firefox only.
- `enable_proxy_auth` on Firefox (`network.authRequired` →
  `network.continueWithAuth`, credentials only for 407). **Untested against a
  real authenticating proxy.**

- Distribution: cargo-dist release workflow (shell, PowerShell, npm
  `@raultov/browser-control-mcp`, Homebrew, MSI with its own GUIDs) behind a
  preflight that refuses a tag not matching `Cargo.toml`/`package.json` or
  without a CHANGELOG section; release notes are that section. Docker image
  with Google Chrome and Firefox (amd64). glama.json exposes `--browser`.

### Changed
- `cdp-browser-lite`'s test mocks are no longer linked into the binary.
- Dependencies updated to their latest releases; unused test dependencies
  (`hyper`, `hyper-util`, `http-body-util`, `futures-util`,
  `tokio-tungstenite`) removed.
- `rust-mcp-sdk` stays on 1.x (MCP 2025-11-25) with only its `server`,
  `macros` and `stdio` features: the binary no longer links the SDK's HTTP,
  SSE and OAuth client stack.

- `navigate`, `reload`, `evaluate_js`, `evaluate_on_call_frame`,
  `set_breakpoint`, `remove_breakpoint` and `send_cdp_command` return the
  protocol reply as pretty JSON after their usual prefix, instead of the Rust
  `Debug` of the whole message (`WsResponse { .. }`).

- **Renamed tools:** `restart_chrome` → `restart_browser`, `stop_chrome` →
  `stop_browser`. Calling an old name returns an error naming the new one.
- Generated instance ids carry the browser name (`chrome-2`, `firefox-3`).
- Server title "Browser Control MCP"; new description and instructions that
  cover both browsers.

- Tool descriptions say which tools are Chrome only and no longer mention
  tools that do not exist (`pause_on_exceptions`, `step_out`);
  `remove_breakpoint` no longer claims the page must be paused.

### Fixed
- `stop_browser` / `restart_browser` on Chrome could deadlock with a tool
  making the instance's first connection (two locks taken in opposite order).
- Chrome `open_instance` checks the instance limit and the label before
  launching: a refused instance no longer leaves an untracked Chrome running.
- No instance can take the id `default` (it hijacked the default instance).
- `open_tab` checks the tab limit and the label before creating the page,
  keeps labels unique when target discovery registered the page first, and
  closes the page if it still cannot register it (Chrome and Firefox).
- `close_tab` forgets a tab only once the browser closed it (Chrome and
  Firefox).
- Firefox: a lost WebSocket no longer leaves a dead event pump (empty console
  and network logs): the next tool starts a new session.
- Firefox: tab ids are not reused after `restart_browser`; the iframe map
  forgets a destroyed context's whole subtree; debuggers of tabs closed by the
  page are dropped.
- Firefox `enable_proxy_auth` subscribes to `network.authRequired` before the
  intercept exists, so no challenge is missed (and lags are logged).
- Firefox `set_breakpoint` with `line_number` 4294967295 is an argument error
  instead of an overflow.
- Shutdown: tool calls are refused once the server is stopping, and a
  debugger tool in flight no longer delays stopping Firefox past its budget.
- The server exits on SIGTERM/Ctrl-C: it used to stop its browsers and then
  hang, waiting for a stdin read that only returns on input.
- Chrome `profile_page_performance` no longer times out at random on tabs
  opened with `open_tab`: when target discovery and `open_tab` both attached
  the page, the second registration replaced the tab's listeners with ones on
  a session nobody sent commands to.
- Chrome `open_tab` with a URL records the page's first requests: the tab is
  created blank and navigated once its domains are enabled.
- `profile_page_performance` reports a failed `Tracing.end` instead of a
  timeout.
- `reload` right after `navigate` on Chrome no longer fails with "Not attached
  to an active page": the transient error is retried once after 500 ms.
- `inspect_dom` no longer crashes the server when the context window around a
  match falls inside a multi-byte character.

- The server can no longer panic on a poisoned lock or an unexpected value:
  every `unwrap`/`expect` outside tests was removed; the instance registry
  uses a single lock (two locks taken in different orders could deadlock).
- Custom-domain listeners started by `send_cdp_command` on a tab are stopped
  when the tab closes (a reference cycle kept them running forever), and no
  longer leak one static string per domain name.
- Per-tab state fed by the browser is bounded: at most 2,000 parsed scripts,
  100 WebSocket connections (with their frames) and 1,000 WebMCP
  invocations; the oldest are forgotten first.

- `search_scripts` / script cache: Chrome's numeric `startLine`/`startColumn`
  were read as strings and always stored as 0.
- `evaluate_on_call_frame` no longer uses a stale frame after the page
  resumed (`Debugger.resumed` clears it).
- `pause_on_load` pauses once: the injected `debugger;` script is removed on
  the next `resume` instead of pausing every later navigation.
- `get_custom_events` with `limit: 0` returns every event (it returned none).
- `get_network_logs`: a redirect keeps one entry per request id, with the
  final URL and a `redirects` list.
- `profile_page_performance` restores the cache and its completion channel
  when tracing fails or times out, and keeps the top 5 long tasks its
  description promises (it kept 10).
- `fill_input` replaces the field's content, as its description says.
- Closing the active tab activates the most recently used tab (it picked an
  arbitrary one); `list_tabs` reports each tab's current URL; a tab opened
  with `open_tab` can no longer be registered twice.
- The session-level WebMCP listener starts before `WebMCP.enable`, so the
  initial tool list is not missed.

- A Firefox launched by the server no longer starts on `about:home`, where
  BiDi refuses page scripts: its first tab is moved to `about:blank`.

### Security
- `--local` treats `192.168.x.x` only as an IP address: a domain name such
  as `192.168.attacker.com` is no longer accepted as local.
- `--local` also covers RDP `navigateTo` in `send_rdp_request`.
- `send_bidi_command` refuses `session.unsubscribe` of the events the server
  listens to (by event or module name), not only of its subscription id.
- The start-up log no longer prints the proxy password, username or a
  `user:pass@` embedded in `--proxy-server` (chrome-debug-mcp printed every
  argument). Logs now go through `tracing` to stderr (`RUST_LOG`, default
  `info`) and carry ids, method names and error kinds, never payloads;
  `cdp-lite`'s payload logging is capped at `info` whatever `RUST_LOG` says.
- `enable_proxy_auth` answers only proxy (407) challenges; a site's 401 gets
  the browser's default handling instead of the proxy credentials.
- `enable_proxy_auth` checks the credentials and `--local` (pre-warm URL)
  before enabling Fetch, so a refused call no longer leaves every request
  paused; enabling it again replaces the previous handler instead of stacking
  a second one; the pre-warm URL is logged as scheme and host only.
- `scroll`, `click_element` and `fill_input` embed the CSS selector as a JSON
  string literal; a selector with a backslash could break out of the
  JavaScript string before.
- `--local` also blocks `Target.createTarget` sent through `send_cdp_command`
  (only `Page.navigate` was checked).
- Cookie import refuses a `source_profile` that is not a single profile
  directory name (`../..` could read outside the browser's user-data root).
- `get_network_logs` returns `Authorization`, `Proxy-Authorization`, `Cookie`
  and `Set-Cookie` header values as `<redacted>` unless the new
  `include_sensitive_headers: true` is passed.

