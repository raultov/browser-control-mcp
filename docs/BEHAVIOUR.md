# Behaviour notes

What each tool was observed to do, case by case, on the browser versions
the notes name. The [README](../README.md) states what the tools do and
their limits: that is the contract. These notes are the detail behind it:
how each browser reports a thing, what was measured, which edge cases are
known. They are kept true by the checks of `make e2e`
(`tests/differential/`), and a browser release can change what they
describe. A note that no longer holds is corrected here; it is a bug of the
server only when a sentence of the README is broken too (see the README's
"Reporting issues").

## open_instance

- the Chrome a server launches picks its own port (also the default instance's), and the server reads it from its profile. Until 1.19.1 the port was picked first and given to Chrome, and another program could take it in between: Chrome 158 then listens on `[::1]` alone, without failing, and the server drove whatever had the port on `127.0.0.1`. Of servers launched 16 at once, 3 pairs in 960 launches ended on one Chrome while Firefox was launching too, and none in 640 without it
- with `--port`, a port held by a program that does not answer as a Chrome does (`/json/version`) fails the first call, naming the port (#397: Chrome was launched on a free one, seen in `list_instances` alone). With `--user-profile` and no `--port`, 9222 is only where a running Chrome is looked for: another one is picked
- a Chrome the server launches is reached at `127.0.0.1`, whichever name of this machine `--host` has: Chrome opens its debugging port there alone. With `--host ::1` each call launched one, did not find it and said that it opened no port (#448). `--host` is for the Chrome to attach to: with `--port`, one that listens there is attached to, at `::1` too
- `--enable-automation` gives Chrome that switch and none that hides its infobar, also in the instances `open_instance` launches: `--disable-infobars` came with it, and no infobar showed (#447)
- a Chrome launched on a fresh profile does not use the desktop's keyring (`--password-store=basic` on Linux, `--use-mock-keychain` on macOS, not measured): nothing in a profile that is deleted with the browser needs it. Chrome asks the keyring for the key of its cookies as it starts, headless too, and holds every page until it has it. While the keyring is locked, as an automatic login leaves it, that is until someone answers its prompt: `navigate` answered after 30 s that the tab was on about:blank, and no request reached the site; with a keyring that answers nothing the first page took 25 s (Chrome 158, with a simulated keyring, #440). A profile with imported cookies (`copy_cookies`) and the user's own (`--user-profile`) need the key and still wait
- without a `label`, the id is the next `chrome-N` or `firefox-N` no instance has, another one's label included (#419: `Instance id 'chrome-2' already exists`, to a call that gave no id). A number is given once, also after its instance closed. An instance has its id from before its browser starts: of calls sent at once for one id, the first gets it and the others are refused without launching anything (`pipelined_matrix.py`)
- Firefox 162 picks its BiDi port itself, but its debugger port is given to it, and another Firefox may take that one first: Firefox then runs without a debugger and does not say so. The server compares the process each side names (`moz:processID`, the debugger's parent process) and, when they differ, launches again on another port, 3 times at most (#394: the debugger tools failed for as long as it ran). A port something else took fails the launch after 10 s
- a Playwright script attached to the instance's `port` with `connectOverCDP` (#385; Playwright 1.66, Chrome 158) reads the server's tabs with their cookies, and its own contexts start without any. `list_tabs` lists its pages while they are open, and the active tab stays the same. When it disconnects, or is killed, its contexts go and the server's tabs still answer
- a dialog in a server's tab is dismissed by Playwright while it is connected, unless the script handles it: `handle_dialog` then finds none
- without `noDefaults: true`, Playwright applies its own settings to the browser's own context, the server's tabs included, and they stay after it left: `color_scheme` and `reduced_motion` of `emulate` are lost until set again (size, locale and time zone are kept), and downloads go to Chrome's default folder until the instance restarts. The server then moves each file to the instance's folder when both are on one disk; else `list_downloads` gives the `path` where Chrome left it

## open_tab

- it says of the page what `navigate` says (`navigation_matrix.py` `opened/`: 10 kinds of page, in front and behind, on Chrome 158 and Firefox 162): the `notes` of one that had not loaded after 30 s, or that the server answered with an error (#437: there were none), and why it fails, at once and naming the tab, which stays open: a dialog the page opens as it loads (#429: on Chrome that took 30 s, and was answered as if the page had opened), or a download (on Firefox answered as a tab on `about:blank`)
- `isolated: true` (#384) opens the tab in a context of its own: Chrome's `Target.createBrowserContext`, Firefox's `browser.createUserContext` (what its interface calls a container). Cookies, `localStorage`, `sessionStorage`, IndexedDB, the Cache API, the HTTP cache, service workers and `BroadcastChannel` are its own, against the normal tabs and other isolated ones (`isolation_matrix.py`, Chrome 158 and Firefox 162)
- 20 loads of a local page one after another, each with nothing kept from another: an isolated tab each (`open_tab`, `close_tab`) took 2.2 s on Chrome 158 and 3.1 s on Firefox 162, an instance each (`open_instance`, `open_tab`, `close_instance`) 6.8 s and 40.5 s (headless, Linux)
- the pages it opens, also with `noopener`, are in its context, which goes when the last of them closes. One past the tab limit, which no tool can close, keeps it until the server leaves the browser
- Chrome shows each context in a window of its own, of the size of the others, headless too: so the page is visible also with `background: true`, and `switch_tab` brings its window to the front. Firefox opens it in the same window, as any tab
- a position `emulate` sets is granted, and a reset takes it back, in the tab's context alone. Downloads are saved and listed with the instance's
- behind a proxy that asks for credentials, Chrome keeps them by context: open the tab without `url`, call `enable_proxy_auth` with its `tab_id`, then `navigate`. On Firefox one call serves every tab
- it works in a browser the server attached to (`--port`, `--firefox-port`) and with `--user-profile`, where it opens in the user's own browser. With `stop_browser`, `close_instance` or the server's end its tabs close and what they kept is removed. When the server is killed, or stops after its connection to the browser was lost, Chrome removes them too, and Firefox keeps the container and its tabs
- a tab in a context someone else made (an incognito window, a container of the user's) is marked `isolated` in `list_tabs` as well, and that context is never removed
- Chrome forgets its own session cookies when its last normal tab closes, whether an isolated one is open or not (1.17.0 did so without isolated tabs)

## close_instance and stop_browser

- the server's end stops the browser of an instance still being launched too, once it has started: a `SIGTERM` during `open_instance` left its Firefox running (#457). It waits 15 s at most for one to start, then 5 s for it to stop
- a page paused at a breakpoint in a browser the server attached to goes on when the server leaves it: by either tool, by the server's exit and when it is killed (`pause_matrix.py`, Chrome 158 and Firefox 162). On Chrome with `cdp-lite` 0.3.3 it stayed frozen after both tools until the server exited: 0 requests in 5 s of a page that sends one every 100 ms, against 52 now (#389)

## navigate

- `url` must be absolute (a `javascript:` URL is refused, pointing to `evaluate_js`; `localhost:8080` or `example.com:8080` without a scheme suggests `http://`)
- `history: "back"` or `"forward"` instead of `url` moves one entry in the tab's history and waits for the page to load (also when it comes from the back-forward cache, which fires no `load`, and from the error page of a navigation that failed: `navigation_matrix.py`, on both browsers)
- a move onto the entry of a navigation that fails again (its server does not answer) fails as `navigate` does, naming the network error and the URL, as does `reload` of such a page
- at either end it fails without moving (the page a tab was created with, blank or the browser's new-tab page for the tab the instance starts with, is not an entry to go back to; on Chrome `history.length` still counts it)
- a URL the browser saves instead of opening (a download: `Content-Disposition: attachment`, or a type such as CSV) fails saying so, and the tab stays where it was
- a page behind HTTP authentication (401) fails at once naming its scheme and realm and how to log in (credentials in the URL, `http://user:password@host/path`, which the browser keeps for the session), also one a `history` move reaches (a page Chrome restores from its back-forward cache is not asked again)
- that is a 401 with a `Basic`, `Digest` or `NTLM` challenge: with only others (`Bearer`, `Negotiate`, a scheme of an API's own) it is a page with its status, as both browsers show it, and Chrome reads only the first challenge of each `WWW-Authenticate` header (`Bearer realm="api", Basic realm="c"` in one header is a page on Chrome, a login on Firefox; `navigation_matrix.py`, Chrome 158 and Firefox 162)
- a proxy that asks for credentials (407, `Basic`, `Digest` or `NTLM`) fails it naming the proxy, its scheme and realm, and `enable_proxy_auth`, for an `http://` and an `https://` URL: nobody answers it, or it rejects the credentials twice (#387). With `enable_proxy_auth` answering, the load goes on. With another scheme only (`Bearer`) an `http://` URL shows the proxy's page with its status, and an `https://` one fails with the browser's error. `navigation_matrix.py` `proxy/`: 12 cells, Chrome 158 and Firefox 162; 1.18.0 failed 7 on Chrome and 11 on Firefox
- the same goes for `reload`, a `history` move, and `open_tab` and `lighthouse_report` with a `url` (these two waited 30 s on Firefox, for a page's 401 too, then answered as done on a blank page)
- on a headless Firefox (its own word, `moz:headless`, also one the server attached to) the server cancels each login prompt as it comes, a page's 401 or a proxy's 407, as closing it does: the page gets the response, and the tab ends on the page that asked. Nobody sees one there, and `browsingContext.handleUserPrompt` refuses it (Firefox 162). Left open, it kept its request pending for ever (a `fetch` too); the next page asking for a login took 5 s; and `open_tab` failed after 10 s in 21 of 924 tries, as `browsingContext.create` waits for the tab before to be hidden, which one with a prompt may never be (0 of 994 since; `window.stop()` ends the load and leaves the prompt). One that an intercept of the agent's holds too (`send_bidi_command`, `network.addIntercept`) is left to it. A Firefox with a window shows its prompts, and the tab stays on the page before. `navigation_matrix.py` `prompt/`: 10 cells
- on a headless Chrome the server launched, a login (401) asked for by anything but the tab's own navigation (a `fetch`, an image, a script, a stylesheet, a frame, a worker) is closed as it comes, as on Firefox: the page gets the 401. Chrome 158 shows that prompt to nobody and, without the server too, held the request for ever, and loading its URL meanwhile took 20 s (#393). A Chrome with a window, or one the server attached to, keeps its prompts, and there that request stays pending until somebody answers. While `enable_proxy_auth` or the agent's own `Fetch.enable` with `handleAuthRequests` answers the logins, the server's session stays enabled for no request: Chrome 158 asks a session it disabled no more for the documents open then, so their logins were held until they loaded again (#409)
- Chrome asks for a login only a session that pauses the request, so `Fetch` is on for the whole of such a browser, on a connection of its own, and each request goes on at once: 300 requests one after another took about 0.45 ms more each, 400 images at once the same (Chrome 158). Chrome asks one session alone: the server's stands aside while `enable_proxy_auth` answers, and while the agent's own `Fetch.enable` with `handleAuthRequests` (`send_cdp_command`) is on. While the first runs (until 30 s pass without a request it pauses), a page's own request that gets a 401 is held as before
- a page that pauses at a breakpoint or opens a dialog while loading fails at once naming it (see `resume`, `handle_dialog`)
- the status of a page that asks for more than the 1000 requests kept of a navigation before its `load` is the one the page tells (its navigation timing): its own request is left out of the log by then. Up to 1.22.0 the reply on Firefox had no status, nor the note of a 404 (#469; 1200 requests, Firefox 162)
- a page may go on to another by script, and the reply is of one of the two: its URL, its status and its ids (#425: `reload` and a `history` move too gave one's URL with the other's status). When it goes on before its `load` (an inline script, a timer, a form it submits), the other is waited for and named, as is the one that goes on to in turn, and when it fails to load the call fails. When it goes on from its `load` or `pageshow` handler, or by a `<meta http-equiv="refresh">`, it has loaded, and is the one named, unless the tab shows the other by the time of the reply: it may by the next call. `wait_for` something of the last page to be on it. Firefox 162 answers its own command as soon as the first goes on, and that one was named while the tab left it: the server follows what the tab tells of its documents (a navigation starts, its request is sent, answered or aborted, its document is shown), which came before the page's own word in 1,400 loads out of 1,400, with up to three busy processes for each core. Of a page its back-forward cache kept it tells nothing when a script goes back to it (`history.back()`): the reply is then of the page the tab's URL is of. Chrome 158 says that the page left stopped, and a moment later (0.2 ms, up to 16 ms with three busy processes for each core) shows the kept one, which fires no `load`: that took 30 s. With `--local`, a page that goes on so to one that is not local fails the call, and the tab goes back to `about:blank`: on Firefox 1.20.3 left it there, naming the first (`navigation_matrix.py` `local/`: 12 of its cells on each browser, all of which it failed on Firefox). Firefox asks for the page a `load` handler goes to under the navigation of the first, so a navigation id does not tell a document: the server takes the request for the URL each document commits at. Chrome 158 refuses a `history` move and a `reload` for some milliseconds as the other page commits ("Not attached to an active page"): they are sent again every 10 ms, for at most 1 s
- with `--local`, a page that goes on to one that is not local after the reply of the call that loaded it is left by the next call on its tab (#432: every tool read that page). Each tool that takes a `tab_id` asks the browser where the tab is, before and after it runs (0.1 ms more for each call on Chrome 158, 0.2 ms on Firefox 162). From such a page the tab goes back to `about:blank`, a dialog or a pause of the page closed first, and the reply says so: among its `notes` when it is JSON, on a line of its own in any other, an error's too. When the tab is found there only after the tool ran, the call fails and what it answered is left out, as it may be of that page. Firefox gives no URL of the tab for a moment as it changes its process, so on a busy machine 2 of 216 calls made right after the page went on failed so. A call sent at once with one that loads a page in the tab (`navigate`, `reload`...) fails when it finds it there, saying to call again: to send the tab back would cancel that load
- the tab is asked, not watched: a server that sent it back on its own would cancel the navigation the agent starts next. So the page runs until the next call. `navigate`, `lighthouse_report` and `close_tab` leave it as any other page: a `history` move back starts there
- a tab is checked so from the call that loads a page in it (`navigate`, `reload`, `open_tab`, `lighthouse_report`, `handle_dialog` accepting a `beforeunload`), and the one a launched browser starts with from the start (not a page that the user's own profile opens there), to the next input action or `upload_file`, which may lead anywhere: the page a click on a link opens stays. One that fails before it does anything to the page (no such element, an unknown key), or whose page has gone on by then, changes nothing. Where the agent's own `evaluate_js` sends the page is checked as where the page's scripts do. `navigation_matrix.py` `local/then-...`: 13 cells, a page that goes on from `load`, from `pageshow`, by a `<meta http-equiv="refresh">` or some time later, loaded by `navigate`, `reload`, a move back or `open_tab`, also to one that opens a dialog or pauses (1.21.0 failed them all, on both browsers), and 10 more: `local/click...`, `failed-input`, `at-once` and `start-...`
- a call that does not leave the page a click led to, which is not local, fails with its own reason, and the page stays: it asks before it is left (`beforeunload`), or the URL is a 204 or a download. Up to 1.21.0 Firefox with `--local` said that the tab had ended on that address and sent it back to `about:blank`, or failed to after 10 s when the page asks. One that waits 30 s for a server that does not answer still says so and sends the tab back, on both browsers
- one that stops loading without its `load` (`window.stop()`, or a script that goes to a download, a 204 or a link of an application, as `mailto:`) is answered as it stops. On Chrome that took 30 s, and on Firefox the link failed the call (`NS_ERROR_UNKNOWN_PROTOCOL`, or `NS_ERROR_NO_CONTENT` when an application takes it) though the tab was on the page, whose `readyState` stays `interactive` there. `navigation_matrix.py` `onward/`: 105 cells on Chrome 158 and 103 on Firefox 162, of which 1.20.3 failed 37 and 72
- Firefox 162 tells nothing of some places a page goes on to. A URL it refuses (`data:`) is given up after 1 s. A port it blocks (`http://host:9/`) is known by its error page alone, shown some milliseconds later: a reply made before names the first page. And after a link of an application it does not say that the page stopped, unless it fails the command: a page gone on to that goes to one as it loads, one that gave itself another URL first (`pushState`) and one a `history` move reaches are answered after 30 s, with the note that they did not load
- one that gives itself another URL as it loads (`history.pushState`, `replaceState`, a fragment) is answered once it has loaded. Firefox 162 answers its own `browsingContext.navigate` at that change (after 17 ms, of a page that loads in 620 ms): the server asks the page then, until it has loaded
- Firefox 162 looks 1 s for the tab to be at the entry of a `history` move, and then answers that the history was not updated, though the tab goes on to it: its server had not answered yet, or the page has added an entry by then (`pushState` as it loads, or from its `popstate` or `pageshow` handler: such a move takes 1 s, and up to 1.21.0 one to a page already there failed). When the tab asked for a document since the call, the server waits for it, for as long as `navigate` waits for a page: to be shown, to fail, or to be saved as a download
- an entry whose server gives no page now (a 204, a download) fails, and the tab stays where it was. On Chrome 158 the move was answered as done, after 30 s: `Page.frameStoppedLoading` tells that the tab stopped, and `Page.getNavigationHistory` that it is at the entry it was. A page of the back-forward cache stops up to 1 ms before it is shown, so the history is asked and not the clock
- an entry may be a frame's: a link followed in an `<iframe>` adds one, and a move over it takes the frame back and leaves the page as it is. The reply is of the page, once the frame has loaded what its server gives it now, or with a note after 30 s (#427: on Chrome each such move took 30 s, with the note that the page had not loaded; on Firefox one whose frame's server took over 1 s failed). Chrome 158 tells which frames a move takes before it answers it (`Page.frameStartedNavigating`), a frame of another origin in its own session alone, and once when each stops loading, however that ends; past the first 50 frames of another origin, whose sessions the server does not have, the move is still answered after 30 s. Firefox 162 answers once the frame shows its page and does not tell that one which called `window.stop()` loads no more, so the frame itself is asked. A move that takes the page waits for none of its frames: those of a page the back-forward cache kept come back loaded, and Firefox tells that they go and nothing more; one that the page's `popstate` handler adds goes by itself. `navigation_matrix.py` `frames/`: 58 cells, a frame of the page's origin, of another's, going from one to the other, and nested, whose server answers late, with a slow image, a page that goes on or stops, a 204, a download or nothing, and a page with frames that is moved itself (1.21.0 failed 48 of them on Chrome 158, and 33 on Firefox 162)
- a server that takes the request and never answers it is waited for 30 s, as any page, and the reply is of the page the tab is still at, with the note. Chrome answers nothing asked of that page meanwhile (`Page.getFrameTree`, `Runtime.evaluate`), and its history names the entry a `history` move waits for: the reply took 40 s, and gave that entry's URL (#431). A page that stops, or moves within itself, before it goes to such a server is answered after 1 to 1.5 s, where it took 10 s; on Firefox one that stops is waited for as well. `navigation_matrix.py` `silent/`: 7 cells, on Chrome 158 and Firefox 162
- the page left may give itself another URL meanwhile, on a timer or as it is told that it is left (`history.replaceState` in its `beforeunload` or `pagehide` handler): the reply is of the page of the call all the same. Firefox 162 answers its own `browsingContext.navigate` and `reload` at that change, with the URL of the page left and up to 2 ms before it says that the tab goes (`browsingContext.navigationStarted`): the server then waits for that, for at most 1 s, and for the page. A move to a `#fragment` of the page is told by the navigation answered, and waits for nothing. On Chrome 158 such a change comes after the start of the navigation (`Page.frameStartedNavigating`, whose `navigationType` says that it is to another document), and a `history` move was taken for done there. `navigation_matrix.py` `left/`: 21 cells (1.21.0 failed 6 of them on Chrome 158 and 9 on Firefox 162)
- Firefox 162 cuts a connection without traffic 5 s after the machine's network changes (a VPN, a container's network; its preference `network.http.network-changed.timeout`): a page whose server has not answered by then fails with `NS_ERROR_ABORT`, and loads when it is asked for again. Told of a change 1 s after the call, 6 of 7 loads from a server that takes 9 s failed so, at 6.0 s, and none of 5 from one that takes 4 s
- a call sent right after such a page's reply, onto a page that does not load, fails at once too (`navigation_matrix.py` `hurry/`): Firefox's page for a load that failed (`about:neterror`) never fires `load` nor leaves `readyState` `interactive`, so no reply waits for it. After a `reload` that failed, though, a `history` move between two entries of one document (`pushState`) stays on that page in Firefox 162, at the entry's URL, and is answered after 30 s with the note that it did not load
- a call sent right after such a page's reply, onto a page that goes on by script too, is of the page the tab ends on. Firefox 162 gives up the page of the call then (`NS_BINDING_ABORTED`), though it showed it: the call failed, in some 80 % of the calls when the server closes its connection after each page, and in 2 % when it keeps it (#430). A URL that gives no page (a 204) is given up with the same code, and still fails (`hurry/onward`, `redirect`, `file`, `no-content`)
- a move within the page (a URL that changes only the `#fragment`) and one back to a page kept in the back-forward cache load nothing: the status is the one the page itself tells (`performance`'s navigation entry) on Firefox, where both gave none after 0.5 s, and on Chrome when the requests of the tab's last 3 navigations have none of the page (from the third move back on, 1.20.3 gave none there, after 0.5 s)
- `init_script` (also `reload`'s) runs once in each new document of the tab before the document's own scripts (Chrome `Page.addScriptToEvaluateOnNewDocument`, Firefox `script.addPreloadScript`): after a reload, a redirect, a link, a move to another site, and on a page whose CSP or Trusted Types would refuse it. What it declares at its top level is there for the page and for `evaluate_js`. It stays until another takes its place, `""` removes it or the tab closes (a crash of the page does not remove it), and each `navigate` and `reload` notes it meanwhile. A load that fails (a refused connection) has set it all the same: the next one runs it. A page restored from the back-forward cache is no new document: it keeps what it had
- it runs in the tab's frames too: of the page's origin, of another one, nested, sandboxed with `allow-scripts`, `srcdoc`, `blob:`, `data:`, an `<object>` (on Chrome in the first 50 frames of another origin, as mocked routes). A page the tab opens (a popup) is a tab of its own, without it. Firefox 162 keeps for a frame of the page's origin the window of the blank page it starts with, and runs the script there: the frame's scripts find what it declared, but its `location` was still `about:blank` as it ran. A frame whose URL at another origin redirects back to the page's own gets none on Firefox
- what it logs and throws is listed at `browser-control-mcp://init_script` and its own line, so it is not taken for the page's. One that does not compile is refused with the browser's error and its line and column, with nothing loaded and the one before kept
- its `let`, `const` and `class` are the page's as if a script of the page had declared them on Chrome (a page's script that declares the same name fails), and getters of the global object on Firefox (the page may declare the name). There the page does not see those of a script that throws midway, nor of one whose names the server cannot read (over 64 KiB, or syntax its parser does not know), which the reply says; its `var`, its functions and what it assigns to `window` it does
- the debugger pauses in it on Chrome from its first line (`set_breakpoint` with that URL, `pause_on_exceptions`, and `pause_on_load` still pauses at its own statement). Firefox 162 attaches its debugger to a document after the script ran there: it pauses only in its functions the page calls later
- setting it needs the page shown to answer: one a script keeps busy fails the call after 10 s, and on Chrome a crashed one is refused at once, to be loaded again without it first. `""` waits as long and goes on: the browser takes the script back as the page answers, before it loads another (`load_matrix.py` holds all this)

## emulate

- `emulation` group
- `width`/`height`, `device_scale_factor`, `mobile` (touch), `color_scheme`, `reduced_motion`, `forced_colors`, `media` (`print`), `user_agent`, `locale`, `timezone` (checked by the page's `Intl` first), `geolocation` (the page is granted the permission to read it; Firefox grants it per origin, so each origin the tab goes to is granted as its navigation starts, and a reset takes them all back; Chrome grants it to every origin of the browser, and a reset takes it back once no other tab of the instance emulates a position, so another tab's position stays readable: measured on Chrome 158 with two tabs of two origins), `cpu_throttling` (1–20×), `cpu_performance_tier` (`low`, `mid`, `high`, `ultra`, `unknown`, `none` to remove: what `navigator.cpuPerformance` reports, `Emulation.setCPUPerformanceOverride`), `network_throttling` (`slow-3g`, `fast-3g`, `4g`, `none`), `reset` (it leaves `set_offline`'s switch as it is)
- each call adds to the earlier ones, also when sent at once (calls sent at once that set the same option run in no set order: one of them wins, not necessarily the last sent; to choose, send them one after another)
- each tab keeps its own: one tab's call and its reset leave another tab's emulation, a tab of another origin or a popup its page opened on its site (`emulate_matrix.py`: 10 options, two relations, on Chrome 158 and Firefox 162). On Firefox a reset leaves the geolocation permission of an origin another tab still emulates a position for (a popup of the page's site was refused its position once its opener was reset; found by the matrix)
- Chrome holds one locale and one time zone per renderer process, and a page shares its process with the popups it opens on its site: the popup reads the opener's, its own is refused (the error names the tab that emulates one, instead of Chrome's `Timezone override is already in effect`), and only a reset of the tab that set them removes them, from both (#351; the popup's reset failed at the locale, Chrome refusing to remove what another tab holds, and sent nothing after it: it now goes on). A popup asked for the value the opener holds is told nothing, as Chrome refuses nothing then. `emulate_matrix.py` skips these two cells on Chrome
- Chrome (#306) grants the geolocation permission to every origin of the browser, and a reset takes it back once no other tab of the instance emulates a position
- the tab's frames of another origin are emulated too, as they attach and with each call (Chrome emulates each apart; there their `devicePixelRatio` stays the screen's). Chrome keeps a frame's time zone, locale and media for its whole renderer process, and its position for the tab, and takes them back when the session that set them ends: the server ends its session on a frame as the frame goes, and sends the tab and the frames left what the tab emulates again (#411: the session outlived the frame, kept with its page in the back-forward cache, so the next page's frame of that site was refused its own time zone and lost it 1 to 3 s later; removing one of two frames of a site took the other's media, and the tab's position). `emulate_matrix.py`: 9 changes of the frames under 8 options, on Chrome 158 and Firefox 162; 1.20.0 failed 5 options on Chrome. Firefox gives an emulated position to the tab's own origin alone (`emulation.setGeolocationOverride` takes no frame), so `getCurrentPosition` fails in a frame of another origin
- a worker already running keeps the real user agent (Firefox: a worker of a page loaded before the call, a worker another worker started, and a worker's requests always send the real `User-Agent` header)
- the tab's service worker, which serves every tab of its origin, is not emulated (Chrome still gives it the time zone and locale)
- Firefox: a frame of another origin reads no position (`POSITION_UNAVAILABLE`)
- answers what the page now sees (with the position it reads and the active throttling; a `mobile` viewport the page lays out wider than asked, a page without a viewport meta tag at a phone's 980 px, comes with a note saying why)
- Firefox (#366) refuses four options, each with its reason, before anything is changed (measured on Firefox 162): `mobile` (its touch emulation makes `(pointer: coarse)` match, but `navigator.maxTouchPoints` stays 0 and a click sends mouse events only), `forced_colors` and `cpu_throttling` (no way to set them for one tab), and `cpu_performance_tier` (no `navigator.cpuPerformance`)
- Firefox takes `color_scheme` over WebDriver BiDi (`emulation.setMediaFeaturesOverride`, Firefox 159 or later; an older one fails naming the version), and `reduced_motion`, `media` and `network_throttling` over its debugger port, on the watcher of the tab's debugger (`target-configuration` and `network-parent`, developer tools internals verified on Firefox 162). Without that port they fail naming it, and nothing of the call is applied. They end with the debugger's connection: attached to a running Firefox, when the server leaves it
- what is set, but Chrome's print media (below), holds after a reload, on another site and back and forward between them, in a frame of another origin and in the page's workers (`emulate_matrix.py`, `target_matrix.py`, on both browsers; on Chrome a worker another worker started is not throttled, as it stays online offline)
- `media: "print"` with `color_scheme: "dark"`: a page on Firefox reads light, as Firefox prints light, and the reply says so; Chrome reads both
- Chrome can lose `media: "print"` at a navigation or a reload (measured on Chrome 158, also with 1.15.0): each CDP session of a page puts its own media type back then, the last one attached wins, and one that set none puts back none. The tab an instance starts with keeps it until a route is added to it with `mock_route` (removed since or not); a tab opened with `open_tab` loses it at its first navigation. Give `media` again once the page loaded. The media features (`color_scheme`, `reduced_motion`, `forced_colors`) and the rest of the emulation hold, and on Firefox all of it does. There `save_pdf` takes `media: "print"` back (measured on Firefox 162, also with 1.21.2): give it again. No other of 21 tools changes what is set, called once or three times at once, on either browser (`emulate_matrix.py`, the `tools:` cells)
- `network_throttling` asks the same numbers of both browsers, but for the uploads of `4g` (below). Different on Firefox, whose developer tools do the throttling (#434, measured on Firefox 162): the bytes of each second go at once, as it starts, so a transfer ends up to 1 s sooner than on Chrome, which spreads them (337 500 bytes down with `fast-3g`: 1.6 s, against 2.4 s); an upload goes in whole pieces of 32 768 bytes, as many a second as reach the rate, so faster than it: 65 536 bytes a second with `slow-3g` (31 % more) and 98 304 with `fast-3g` (17 % more: 337 500 bytes up take 3.6 s, against 4.6 s on Chrome). With `4g` one piece fewer is nearer the rate and is what is asked: 163 840 bytes a second (3 % less). Also, a response from the HTTP cache is throttled (200 kB from the cache: 6.0 s, against 1 ms on Chrome), and so is a mocked one (its latency, 2.0 s, against 1 ms); with a second profile, or with `none`, an upload under way keeps the rate it started with (Chrome changes it at once), and so does a download with a second profile (`none` lets it go on at full speed). A request of the service worker is throttled on neither
- what is left with a throttled request under way (a page, a frame, or the request alone) holds nothing of what the tab asks for next, on both browsers. Firefox 162 gives the throttled responses one after another, in the order they came: the page a tab went to waited for what the one before still had to get (19 s after 1 MB at `slow-3g`; 2 s now, as on Chrome), and when the page left, or a frame, was of an origin whose process ended, the end of its response threw in that queue, which then gave the tab nothing more until `emulate` was called again (#449). The server mends the queue (`NetworkThrottleManager`, in Firefox's parent process) as it first throttles a tab: what is given up is dropped, and what throws stops nothing. A Firefox the server attached to keeps its queue mended until it closes. `emulate_matrix.py`, the `left:` cells; 1.21.2 failed its 8 on Firefox

## virtual_authenticator

- `emulation` group; Chrome's `WebAuthn` domain, which the tool enables for the authenticator it adds (`WebAuthn.enable`, then `WebAuthn.addVirtualAuthenticator`: CTAP2, the user's presence simulated) and disables once it is removed, so the page's requests are the browser's own again (with the domain on and no authenticator they wait, then fail)
- one per tab: a second `add` is refused naming the first (two authenticators on a tab made the page's requests fail on Chrome 158); a `remove` of an id that is not the tab's (another tab's, or one removed already) is refused before anything is sent; the authenticator is kept with the tab and forgotten when it closes, and one added before the tab's connection to Chrome changed went with that connection
- an `add` Chrome refuses keeps no id and disables the domain again; when that fails too, the error says the tab's state is uncertain and to use a new tab
- measured on Chrome 158 (`e2e_chrome_virtual_authenticator`): the authenticator lasts across the tab's navigations, to another site and back, and its reloads; with `is_user_verified: true` a passkey is registered and signed in with (the same credential); with `has_user_verification: false` a request that requires verification gets no assertion and one that does not gets it; with `has_user_verification: true` and `is_user_verified: false` every request is refused (`NotAllowedError`)
- WebAuthn needs a domain: on `http://127.0.0.1` the page's request fails with `SecurityError: This is an invalid domain`, on `http://localhost` it works (a secure context)
- Firefox: a capability error (WebDriver BiDi has no virtual authenticators)

## wait_for

- waits (checking every 100 ms, at most 30 s) until a visible text appears or is gone (the text of the page, of its open shadow roots, a text node of a root included, and of its same-origin iframes, an SVG image's too; the text of a hidden element is not, nor that of a hidden `<body>` or iframe, nor what a shown element hides of its contents; `wait_text_matrix.py`: 37 places, where `snapshot` must list the text exactly when it is seen, on both browsers), a selector is `visible` / `hidden` / `attached` / `detached`, or the URL contains a text
- the text and the URL are the page's whatever the `selector`: only a selector inside a frame of another origin (`f1e5`, `f1 >>> css`) is looked for in that frame (#365: the whole check ran there, so the tab's text and URL timed out, and the frame's, which `text` does not cover, were taken for them). `wait_text_matrix.py`: 9 combinations, in a frame of another port and of another host, by ref and by CSS, on Chrome 158 and Firefox 162; 1.14.0 failed all on both
- a dialog or debugger pause ends the wait at once, as does the tab closing (on Firefox also the instance closing)
- on a page that was paused before the wait it is not ended, as what is waited for may still come: another page that the tab was on its way to, what a frame of another site shows (`pause_matrix.py`, `waits/page-paused`), or on Firefox what a request brings. The timeout then names the pause of the page, or of the frame the `selector` is inside, where Firefox may name that of another frame (#466)
- a `selector` is checked by its first match, as the input tools act on it: a timeout on one that matches several elements, the first without a visible box, says so, and `state` given with a `text` and no `selector` points to `text_gone` (both measured on both browsers)
- a selector inside a frame of another origin follows the frame to its next page, as after a click on a payment frame's button: each check marks the frame's document as the one the selector names, and on Chrome the frame is entered again when a check gets no answer, as its next page may be in another process, in the page's own when it is of the page's site. A frame that the page has had none of for 1 s ends the wait. Up to 1.21.1 only the document shown as the wait began had the mark, so an element of the next one was not found, on both browsers, though a call made after the timeout found it (`held_matrix.py` `new/frame-followed...`: 7 cells, of which 5 failed there on Chrome and all on Firefox)

## get_css_styles

- why an element looks as it does: the rules that match it, highest priority first (the `style` attribute as `element.style`, then the rules), each with `selector`, `origin` (`author`, `inline-style`, `user-agent`), `stylesheet` (the sheet's URL; the page's for an inline `<style>` or a constructed sheet, #332: Chrome named none for a constructed sheet), 0-based `line_number` and `column_number` where the rule is written in that stylesheet (in an inline `<style>`'s text), `at_rules` (`@layer`, `@supports`, `@media`, `@container` with its container's name, in that order and the same on both browsers: an `@import`'s layer and media count, its `supports()` does not, `@scope` is not named, and a rule in `@starting-style` is not listed) and its declarations marked `important`, `invalid` or `overridden` (worked out by the server: `!important` declarations rank the layers the other way round, an earlier layer first and the unlayered rules last, the `style` attribute's first, and in one rule the later declaration wins; `cascade_matrix.py`: 10 ways of ordering two declarations, on both browsers, leave unmarked the one whose value the browser computed)
- the mark compares the declarations of one property: a reply that lists a shorthand and one of its longhands ends with a note naming each such pair (`'margin' and 'margin-top', 'gap' and 'row-gap' are not compared with each other`, at most 5) and pointing to `computed`. Measured on Chrome 158 and Firefox 162: `#t { margin: 0 }` over `div { margin-top: 40px }` leaves both unmarked, and the computed `margin-top` is `0px`
- which properties a shorthand sets is the page's browser's answer, not a list of the server's: each property declared or asked for is set to `initial` in a style of no document, and the longhands it lists are the shorthand's (`font` sets `line-height`, `inset` sets `top`; two shorthands that set a longhand in common, `border` and `border-color`, are a pair too). The same answer decides which declarations and computed values `properties` keeps. 1.7.0 told them by their names, and missed `border-color`, `inset`, `gap`, `font`, `place-items`, `columns` and `border-radius` (#318; `cascade_matrix.py`: 13 cells, both orders of a pair, two pairs, `outline` and `outline-offset` named alike and not noted, one property and custom properties not noted)
- `pseudo_elements`
- with `include_inherited` the ancestors' rules (`distance` 1 is the parent), whose declarations are not marked. An ancestor without rules, or without the properties asked for, is left out and the others keep their distance (#361: they were numbered as listed, so a grandparent's rule was at 1 when the parent had none). A shadow root's host is the parent of the root's children; from an element assigned to a slot Chrome's inspector goes up through the slot and the shadow root's elements to the host, as the element inherits, and Firefox's straight to the host, listing none of the rules between. `cascade_matrix.py`: 8 cells, on Chrome 158 and Firefox 162; 1.14.0 failed 7 on each
- `computed` values of the declared properties (or of `properties`, which also limits the declarations; a shorthand matches its longhands)
- user-agent rules only with `include_user_agent`
- on Chrome the inspector (`DOM`, `CSS`) of a tab is on for one call at a time, or for a profile that measures `unused_code`: of calls sent at once the first to end turned it off for the others, and up to 1.21.2 28 of 60 failed (`CSS agent was not enabled`; `pipelined_matrix.py`, `styles`). One sent during such a profile waits for its end, and reads the page it left (`styles-profile`). The inspector turns on once the page's stylesheets loaded, which a page paused in the debugger does not finish: a call fails at once there, naming the pause (up to 1.21.2 after 10 s). What Chrome runs in another process answers: a frame of another site in that page, or the page when such a frame is the one paused, but not a second frame of the site of the one paused (`pause_matrix.py`, `styles/`)
- at most `max_rules` rules (30). Chrome: the `CSS` domain, in the frame the selector names. Firefox: its inspector over the debugger port (refs, open shadow roots and frames work). In a frame of another origin every call failed: on Chrome when it has a process of its own (`DOM agent needs to be enabled first`: its `CSS` commands went to the tab), and on Firefox always (`Element not found`: it was looked for in the page, #379). Firefox gives such a frame's document a target of its own, but only to a watcher and as it starts, so these calls use a second connection to the debugger port that ends with them (some 15 ms a call on Firefox 162, the debugger's breakpoints left alone). `sheet_matrix.py` runs its 31 cells there too, and 6 ways a frame is inside others: 1.17.0 failed the 30 on Firefox
- Firefox names a rule's sheet only by an id, so the page finds the sheet holding every rule of that id the inspector lists (same selector and declarations), one sheet per id: an id only one sheet left can hold takes it first, and of sheets holding the same rules the later one goes to the id of higher priority, as the cascade ranks them. A sheet the page cannot read (another origin without CORS) is named for the one id no sheet holds when it is the only such sheet; otherwise its rules name the page's URL. #332: one rule of each sheet was looked for, so a sheet sharing a rule with an earlier one took that one's URL for every rule. `sheet_matrix.py` holds 14 ways two sheets hold the same rules (a shared rule in either order, identical sheets, an inline `<style>`, an `@import`, a constructed sheet, `@media`, a chain of three, a sheet of another origin) on Chrome 158 and Firefox 162; 1.10.0 failed 11 on Firefox and the constructed sheet on Chrome. The sheets looked in are those of every root whose rules can reach the element or what it inherits from: its own and its ancestors' open shadow roots (`:host`), those of their slots (`::slotted`), the root it is in and those of the hosts over it (`::part`), and the document (#413: only its own root and the document, so a `:host` rule was named the page's; 7 cells, of which 1.20.0 failed 5 on Firefox). The sheets of a closed shadow root are not found, and their rules name the page
- a rule written in no source has no `line_number` nor `column_number`: one the page's script added (`insertRule`, into the sheet or into a group rule) or changed (its `style`), and every rule of a constructed sheet. Chrome places a constructed sheet's rules, and those of an inline `<style>` the page changed through the CSSOM, in a text of its own, so those have none; it gives none to a rule the page added to, or changed in, a `<link>`ed sheet, and keeps the position of the sheet's other rules. Firefox gives a rule the page added the position of where its own text was parsed (`insertRule('.card { color: red; }')` at line 0, column 0, where the sheet's first rule is written) and does not say which rules of a sheet the page changed are still those of its source: it gives no position to any rule of a sheet the page changed through the CSSOM (inserted, deleted or set rules), where Chrome keeps the position of those it did not touch (#336). A `<style>` whose text the page replaced is parsed anew, and its rules have their place in the new text on both browsers. `sheet_matrix.py` checks each rule's position in its 31 cells (10 of them a sheet a script changed); 1.11.0 failed 3 on Chrome and 10 on Firefox

## snapshot

- outline of the page: role, name, states, value and a ref (`e12`) per element, through open shadow roots and same-origin iframes, and on Chrome closed shadow roots too, in the page, in an iframe and in a frame of another origin (documents up to 20 000 elements; their elements are reached by ref, not by `>>>`)
- until 1.20.2 only the page's own closed shadow roots were found, and what one held in a frame was left out without a word (#422). A node of each is handed to the outline that walks its document, as an argument resolved in that outline's own context: Chrome refuses a handle of another one, and gives none on a document of another origin, whose own outline gets it. The documents of a process are captured once for the page and its frames. Measured on Chrome 158, a page with 20 frames of another site is outlined in 76 ms instead of 57, and one with 20 of another port, in its own process, in the same time as before
- Chrome's closed shadow roots are found in `DOMSnapshot.captureSnapshot`, which is flat, whatever the depth of the page. `DOM.describeNode`, used before, nests two levels of JSON per level of the page: from some 60 levels on its reply was deeper than the 128 the protocol client parsed then, so it was dropped, each outline took 10 s and had no closed root, and at 200 Chrome itself refused it (measured on Chrome 158: 80 levels, 10 004 ms before and under 10 ms now; `tree_matrix.py` has a page 100 levels deep and closed roots 100 and 300 deep). The agent's own `send_cdp_command` gets a tree nested up to 320 levels of JSON (before `cdp-lite` 0.3.5 `DOM.getDocument` with `depth: -1` took 10 s and failed on a page 80 levels deep), and Chrome 158 refuses one over some 300 (`CBOR: stack limit exceeded`), a page some 150 levels deep: ask for `DOMSnapshot.captureSnapshot` there. An event that deep crashes the tab, in Chrome itself (`DOM.requestChildNodes` with `depth: -1`), and the reply says so (#416)
- frames of another origin are read too (at most 20, 5 deep), their iframe marked `[frame=f2]` and their refs prefixed (`f2e5`), and `selector: "f2"` outlines one
- tables without headers (`th`, `thead`, `caption`) are layout and leave only their content, and a cell is named by its text only when it holds nothing else
- comboboxes, spinbuttons and sliders built with ARIA show their value (the field's text, `aria-valuetext` or `aria-valuenow`, the option a button-like combobox shows), progress bars and meters theirs (`40/100`), and a `<details>` summary `[expanded=true|false]`
- `<video>` and `<audio>` are listed with their playback state (`[playing]`, `[paused]` or `[ended]`, `[muted]`, `[seeking]`, `[controls]`, `[buffering]`, `[stalled]`), `[time=12.3/60.0]` while paused or ended, and named by their label or their file (no query; none for `data:` and `blob:`), but a decorative video (autoplay, muted, loop, no controls, no label) is left out
- a field's placeholder shows as `[placeholder="…"]` when it is not already its name
- a name from `aria-labelledby` (and a description from `aria-describedby`) joins each element it names, walked as the browser's accessible-name computation walks it: each node's `aria-label`, an image's `alt`, an input button's value, a field's value or selected options, else its content (open shadow roots, slots and CSS generated text included; blocks spaced; hidden and `aria-hidden` parts left out), then its `title`; an element that is hidden itself (`hidden`, `display: none`, `visibility: hidden`) gives its whole text; `audit_page` names buttons and links the same way (#322: a button labelled by an `<img alt>` had no name; #326: nor one labelled by a `visibility: hidden` label or a text field). A name from an element's own content (a button, a link, a heading…) or from a field's `<label>` is walked the same way, the label without the field it holds, its text as `text-transform` shows it (#329: it was the `innerText`, without CSS generated text, `attr()` in it or an open shadow root, so an icon button named by `::before` had no name and `button-name` listed it). `name_matrix.py` holds 95 ways of naming a button, a link or a field to the name in the browser's accessibility tree, on Chrome 158 and Firefox 162 (1.10.0 failed 19 on each); the browsers differ on a hidden label's blocks (Chrome `Open now`, Firefox `Opennow`), which follow Chrome's, and on the title of an empty part of a button (`<button><i title=Open>`: Chrome no name, Firefox `Open`), which follows Firefox's
- a tree item is named by its own text (not its nested items'), the cells of a `grid` are `gridcell`, and elements show `[description="…"]` (`aria-describedby`, `aria-description`), `[pressed=true|false|mixed]`, `[current=page|…]` and `[live=polite|assertive]` (an `aria-live` element without a role is `generic`; `alert`, `status` and `log` are live regions)
- a field the page rejects (`aria-invalid`) or the browser does (`:user-invalid`, once the user changed it or tried to submit) is `[invalid]`, with `[error="..."]` from its `aria-errormessage`, `aria-describedby` or the browser's validation message
- a field is `[required]` from the native `required`, or from `aria-required="true"` on a role that takes it (`checkbox`, `combobox`, `gridcell`, `listbox`, `radiogroup`, `searchbox`, `spinbutton`, `switch`, `textbox`, `tree`, `treegrid`, `columnheader`, `rowheader`): what the page declares, not proof that its form enforces it
- a control is `[disabled]` when the browser says so (`:disabled`: its own attribute or a disabled `<fieldset>` around it, but not in the fieldset's first `<legend>`), or its `aria-disabled` does; `click_element`, `fill_input`, `fill_form` and `upload_file` refuse a control on the same `:disabled`, and `audit_page`'s target size leaves it out (#364: `upload_file` gave a file to an input its fieldset disables, `snapshot` did not mark such a control and the target size counted it, as the `disabled` property tells only the control's own attribute). `disabled_matrix.py`: 7 ways, on Chrome 158 and Firefox 162; 1.14.0 failed 3 on each
- a native `<select>` lists its options under its combobox (`[selected]`, `[disabled]`, optgroups as groups; no refs: `fill_input` picks one), the first 25 and how many more, all of them for `find_in_snapshot`, in a frame of another origin too (#412: one with less than 50 000 of the 2 000 000 characters searched left for it was searched with the first 25)
- what the page made inert is left out: `inert` subtrees (on the body or the root element, the whole page; on an `<iframe>`, its content) and, while a modal `<dialog>` is open (marked `[modal]`, also in an open shadow root), everything of its document outside it (content slotted into it stays), for a `selector` scope too
- an element that is only clickable (an `onclick` handler, as an attribute or set by script as `el.onclick`, or a pointer cursor), draggable (`draggable="true"`, marked `[draggable]`) or a drop zone (`ondrop`/`ondragover`, likewise) is one named line with a ref for `drag`, unless it holds links, buttons or fields, which are listed under it
- a listener added with `addEventListener` cannot be seen from the page, so an element with only such a listener and no pointer cursor is a `text:` line without a ref (measured on both browsers): `click_element` it by a CSS selector
- at most 50 000 characters (`selector` and `depth` narrow it); a frame at the last level `depth` shows is its `iframe` line alone, not read (#334: `depth: 0` showed its "not readable" line under it)
- an element hidden by `visibility: hidden` (or `collapse`) gives no line, nor does its text, but a child that is `visibility: visible` is listed, as the browser shows it and its accessibility tree lists it (#335: the whole subtree was left out); what has no box (`display: none`, `hidden`, in a `content-visibility: hidden` element) is left out whole
- the contents a shown element hides are left out, its own text and its `display: contents` children included: those of a closed `<details>` but its summary (listed when the page's CSS shows them through `::details-content`), and of a `content-visibility: hidden` or `hidden="until-found"` element where both browsers apply it (a block, inline-block, flex, grid or list-item box, or an iframe; not an inline element, nor a table's parts, of which Chrome 158 applies it to a cell and Firefox 162 to a caption). They name nothing, as in the browsers' accessibility trees, nor does a label inside them (#408: their text was listed, as it has a box though it is not painted; `wait_text_matrix.py`, `name_matrix.py`)
- a page or an iframe served as `application/xhtml+xml` gives the lines of an HTML one (#414: its tags are in lower case, and were compared in upper case), and an iframe whose document has no `<body>`, an SVG image, is read from its root (#415: it was marked as a frame of another origin); `tree_matrix.py` has both places
- a `<header>` or `<footer>` inside an `<article>`, `<aside>`, `<main>`, `<nav>` or `<section>` (an ancestor element, in the flat tree: a slot it is assigned to, a shadow root's host; not across a frame) is `sectionheader` or `sectionfooter`, the section's, and the page's own are `banner` and `contentinfo`, as both browsers' accessibility trees give them (#338: each card of a page of articles was a `banner`). Where the browsers disagree the snapshot follows one (Chrome 158, Firefox 162): the element counts, not its role, as on Firefox: an ancestor with only an ARIA section role (`role=main`, `article`, `navigation`, `complementary`) does not count, and an `<article role=none>` does (Chrome the other way round); a `<blockquote>` or a `<td>` is no section, and an article that is a shadow root's host, or holds the slot a header is assigned to, counts, as on Chrome (Firefox the other way round). `role_matrix.py`: 22 places and a page of articles; 1.11.0 failed 13 on Chrome and 12 on Firefox
- a heading's `[level=N]` is its `aria-level`, else for `<h1>`…`<h6>` the level the browser computes where it has `:heading()`, which `headingoffset` and `headingreset` change (Firefox 162: an `<h1>` in a `<section headingoffset=1>` is level 2, and an offset goes up to level 9), else its tag's (Chrome 158, which has neither and whose accessibility tree gives the tag's), else 2; `audit_page`'s `heading-order`, and so `lighthouse_report`'s accessibility score, compares the same levels (#339: on Firefox, a card's `<h1>` under `headingoffset` was listed as skipping a level it did not). `heading_matrix.py`: 8 pages (offsets, nested ones, a reset, a level above 6, `aria-level`, invalid offsets) checked against Chrome's accessibility tree and Firefox's levels; 1.11.0 failed 5 on Firefox
- the same JavaScript on both browsers

## save_pdf

- `files` group
- prints the tab as the browser's print does (`landscape`, `print_background`, `scale` 0.1–2, `page_ranges` like `1-3, 5`: the pages past the last one are left out, and ranges that leave none fail without printing; Firefox, which prints those as one blank page, prints the tab a second time to count its pages when a one-page print's ranges start after page 1)
- with `path` (an absolute `.pdf` under the upload roots) writes the file and answers `{path, bytes, pages}`, else returns the PDF as an embedded `application/pdf` resource (at most 5 MB)
- Chrome `Page.printToPDF`, Firefox `browsingContext.print`

## capture_screenshot

- `format` `png`, `jpeg` (or `jpg`) or `webp`, the last two at `quality` 100 unless another is given (#362: on Chrome 158 none was sent, and its own default is 80, a jpeg of 17 724 bytes instead of 55 259; Firefox 162's is 100)
- `full_page` at most 16 384 CSS pixels per side (a text note says when cut), so the image has up to that times the device pixel ratio (a page 9 050 px tall at an emulated ratio of 2 gives one image 18 100 px tall, measured on both browsers)
- `selector` captures one element (CSS, `host >>> inner` or a snapshot ref), scrolled into view for the capture and the page's scroll put back after it, whole even when taller than the viewport, cut to the page when partly outside it (with a note)
- a hidden or zero-size element is refused before anything scrolls, and one still outside the page once scrolled to is refused with the scroll put back
- a dialog the page opens as its element is scrolled to (from a `scroll` listener, a timer, an animation frame, an `IntersectionObserver`, or the `resize` that Chrome's capture causes) fails the capture on Chrome, naming it, and the scroll is put back once the dialog closes: Chrome runs nothing of the page until then, and the page stayed at the element (#423). Firefox gives the image with the dialog open. `dialog_matrix.py` `scroll-`: 16 cells for both, each from two places, Chrome 158 and Firefox 162
- on Chrome 158 a capture of an element or of `full_page` takes the scroll bars off the tab until it loads another page, so a page that was at its very end is put back 15 px before it
- a page that opens at its right or its bottom edge (`dir=rtl`, `writing-mode: vertical-rl`) overflows at negative document coordinates, and gives the images of the same page laid out from left to right, an element's and `full_page`'s (#424; `capture_matrix.py`). Chrome counts a clip from the page's left edge, not from where it opens, and one `Page.getLayoutMetrics` reply tells how far that is (its layout viewport is counted from the edge, its visual one from where the page opens). Firefox's BiDi cuts a document's capture at `(0, 0)`: a box that starts before it is captured in Firefox's parent process, by the code BiDi's own capture runs, through the debugger port (measured on Firefox 162: 128 ms for a page of 3000 × 1500, 125 ms by BiDi). Without that port it is refused, saying so; the viewport is captured wherever the page is scrolled
- on Chrome a minimized window is restored for the capture and minimized again, and a tab in the background of its window (hidden) is refused, naming `switch_tab`

## click_element

- scrolls the element into view
- `button` (left/right/middle, or the side buttons `back` and `forward`: the page gets trusted `mousedown`, `mouseup` and `auxclick` with button 3 and 4 (measured on Chrome 158 and Firefox 162); on Chrome their click also moves the tab back or forward in its history unless the page cancels its `mouseup`, on Firefox it does not, and the reply names no page reached; they click once, and `--local` refuses them: `navigate` with `history` moves checking where it lands), `click_count` (2 = double click) and `modifiers`
- fails without clicking when it is hidden, covered (its own label on top does not count: styled checkboxes and switches are clicked through it; a covered element first gets the mouse, so controls shown only on hover are revealed and clicked) or a disabled control, whose handler would never run
- when the point reaches one of its ancestors instead, the element gets the mouse first too (a control that takes pointer events only while hovered is then clicked), and if it still does not, the error says why: the element, or the ancestor it names, takes no pointer events (`pointer-events: none`), or the ancestor draws a layer over it (a `::before`/`::after`, often while the page loads)
- a hidden or off-screen control with a visible `<label>` names the label to click instead (`label[for="id"]`, or the label's `#id`) (both measured on both browsers)
- an element a CSS selector does not find yet, or a disabled control, is checked again for up to 2 s, as pages add elements and enable buttons a moment after the previous action (a ref that names nothing, a hidden or a covered element fail at once)
- the mouse then goes to the point and the element is checked there again, as a hand reaches it before pressing: an element the mouse's arrival moves (a `:hover` menu above it closes and lifts it) is followed to its new point, at most 3 times, then the click fails without a press, and one covered once the mouse is on it fails as covered (also for `hover`, `drag`'s `from` and a `scroll` wheel)
- `host >>> inner` selectors reach open shadow roots and same-origin iframes (also in `fill_input`, `scroll`, `wait_for`)
- in an iframe, the point is taken out to the page through the frame's border, padding, CSS transforms and `zoom`, its own and its ancestors', and checked from the page down as the input goes; in a frame shown so small that a pixel of the page holds several elements, the whole points around are tried (also for `hover`, `drag` and an element's `capture_screenshot`; `frame_point_matrix.py`: 16 layouts of a same-origin frame, of one inside another and of one of another origin, on both browsers, #406). A CSS perspective over the frame is not followed. Firefox 162 can leave a frame of a zoomed frame white in the picture of an element inside it
- a dialog or debugger pause the click causes is noted in a successful reply (`{dialog}` or `{paused, location}`), also when its handler blocks the page after an `await` or a timer, while one a hover handler opens as the mouse reaches the element fails the click, saying nothing was clicked (also for `drag`'s `from` and a `scroll` wheel; `dialog_matrix.py`, on both browsers), while the page is watched to settle (on Chrome 158 the `beforeunload` of a `history.back()` the click's handler calls opens only once the reply came: the next call names it)
- `report_changes: true` (also on `hover`) adds to the reply the `snapshot` lines that changed while the call ran: `+` a new line, with its ref, `-` one that is gone, `none` when nothing changed
- the two outlines are compared without refs and without any field's value
- past 20 lines or 2 000 characters it says to call `snapshot`, and it says the outlines were not compared when the page navigated, when a dialog or a pause blocks it, or when its outline is over 500 000 characters
- each outline runs what the page's elements answer with (a getter of a custom element's class). A breakpoint in it that the first one meets ends the call before the action, and would at each such call: the error names it, and says to call without `report_changes` then (#463)
- the lines are what changed during the call, whatever changed them (a timer of the page's too), in the top document, its open shadow roots and same-origin iframes (not in a frame of another origin, nor in a closed shadow root)
- the two reads take longer the larger the page is
- Firefox asks a person, in a window of its own, before a page it takes as secure (one of `127.0.0.1` too) sends a form to an `http` site, and before a `reload` sends again the form that gave the page. No tool can answer it, and headless nobody sees it: on Firefox 162 the click, and each input after it, failed after 10 s, `navigate` to a page that sends the form as it loads took 30 s, and `reload` answered `Page reloaded.` after 10 s without reloading. A Firefox the server launches has the preferences that ask set not to (`security.warn_submit_secure_to_insecure`, `dom.confirm_repost.testing.always_accept`), and does as Chrome; one it attached to keeps its own (#428, `navigation_matrix.py` `unasked/`: 6 cells)
- headless, `window.print()` returns at once and prints nothing: Chrome 158 fires `beforeprint` alone, and Firefox 162 neither event (its `print.enabled` is off; `save_pdf` prints all the same). Until 1.21.0 it asked how to print, and the page waited: the click that did it failed after 10 s. With a window Firefox still asks
- `x` and `y` instead of `selector` click that point of the top-level viewport, in whole CSS pixels (a spot in a `<canvas>`, a map, a large SVG): the mouse moves there and presses, with `button`, `click_count` and `modifiers` as for an element, the same trusted events (measured on both browsers on a canvas), and dialogs and pauses noted as for an element
- over a frame of another origin, the frame's element gets the click (Firefox sends it to the frame, at the point in its viewport; `tests/differential/frame_point_matrix.py`: 15 places of such a frame on both browsers, with a border and padding, in an open shadow root, a nested one or slotted, under a CSS scale or rotation of its own or of an ancestor, on a scrolled page or in a scrolled box, inside a same-origin frame or one of another origin, under a layer that takes no pointer events, and clicked as soon as the page loaded: on Chrome a point's input waits for the page to draw, at most 100 ms)
- nothing is checked at the point (hidden, covered, disabled), and the reply names the point, not what got the click: prefer a selector when an element exists
- a point outside the viewport (0 to `innerWidth` - 1, 0 to `innerHeight` - 1), `x` without `y`, or a point with a selector is refused before any input
- a point read from a viewport `capture_screenshot` is in image pixels, `device_scale_factor` of them per CSS pixel (divide by it: an 800 × 600 viewport `emulate`d at 2 gives a 1600 × 1200 image, measured on both browsers), and a full-page or element screenshot does not start at the viewport's corner

## fill_input

- picks `<select>` options (on a `<select multiple>`, exactly the ones named one per line; an unknown one changes nothing)
- a value no option has fails listing the first 20 options, without repeating the value: on a `<select multiple>` the error names the line by its number (#346: the value was repeated, in `fill_form` too; measured on Chrome 158 and Firefox 162)
- sets `date`, `time`, `datetime-local`, `month`, `week`, `range` and `color` inputs to the text in their own format (`2026-10-31`, `13:45`, `72`, `#ff0000`), firing `input` and `change`, noting a value the input adjusted (a range snaps to its step) and failing, without changing it, on a malformed one
- fails without typing on elements that cannot take the text
- `append: true` types after the content instead of replacing it (a number or email field, which has no caret, is retyped whole)
- an editor of its own (an element with an `EditContext` or a focusable `textbox` role, or the hidden input of a code editor such as Monaco or Ace) gets the keys a user presses: a click on the editor when its input has no visible box, Control+A (Command+A on macOS) or Control+End, then the text, and the reply says its content could not be checked
- in a contenteditable element (including rich text editors such as Slate, Lexical, ProseMirror or CodeMirror 6) it selects the content (a range, then Control+A as a user would) and types over it, so the editor records the edit
- types key by key on both (key handlers run; a newline in a textarea or contenteditable is the Enter key; a tab, and a newline in a one-line field, are inserted as text with no key event on either browser: `beforeinput` and `input` on Chrome, `input` alone on Firefox, whose editor writes a tab as spaces in a contenteditable that collapses white space), about 1 ms per character
- `change` on leaving the field, or at the end when the window has no focus
- when the page moves the focus to other fields while typing (a code split over several boxes), the reply says how many took the rest of the text, and a field that loses the focus to nothing fails
- Chrome: when a field of a frame of another origin does not take the focus (on Chrome 158+ its embedder may deny it `focus-without-user-activation`), its `<iframe>` is focused from the page and the focus tried once more, and a focus the policy still refuses fails saying to `click_element` the field first
- a dialog a handler opens (`dialog_matrix.py`, on both browsers): once an option is picked or a value set (by its `change` handler), the reply succeeds noting it
- as the field is readied (an `input` handler on emptying it), the fill fails saying nothing was typed
- while typing, the fill fails saying the field may hold only part of the text, and to read it once the dialog is closed: Chrome drops the keys sent while a dialog is open (`abc` of `abcdef` with a dialog opened by the `c` key's handler); Firefox types the rest once a dialog a key's handler opened is closed (`abcdef`), and drops the keys it sends while one a timer opened is open (`ab` of ten characters): measured on Chrome 158 and Firefox 162

## fill_form

- several fields in one call: text and `<select>` as `fill_input`, a checkbox or radio takes `true`/`false` and is clicked only when its state differs, then read again: the outcome is the state the box has, and the field fails when it is not the one asked for (a checked radio asked for `false` is not clicked: check another radio of its group; a click handler that cancels the change), while a click that opens a dialog reports `clicked, state not read`
- stops at the first failing field naming what was done, and at a field after which the page opened a dialog: noted when it was the last field, else failing with the fields not filled
- never echoes values

## scroll

- `selector` brings the element to the middle of its scroll containers and the viewport (`overflow: hidden` boxes scroll too), and `element_in_view` says whether part of its box is then shown: the box cut by the viewport and by each ancestor that clips it (`overflow` other than `visible`, `contain: paint`) and holds it in its containing-block chain, through open shadow roots and slots (an absolutely positioned element escapes a static ancestor, a fixed one every ancestor without a transform, a filter or containment); otherwise the reply says a fixed or clipped container hides it. #348: only the viewport was read, so an element an `overflow: clip` parent hid whole was in view. Measured on Chrome 158 and Firefox 162 against the page's hit test, 16 layouts; `tree_matrix.py` has the `scroll` column. A `clip-path` is not read
- on a page that snaps (`scroll-snap-type` on its root), the page is left where it snaps for the element, on both browsers. That may keep the element out of view: `element_in_view` is then false, and `click_element` fails saying that it is outside the viewport. Firefox 162 moves such a page twice for one `scrollIntoView`, at once to where it snaps and some 20 ms later to the place asked for: until 1.21.1 `scroll` gave a position the page left, a capture left the page scrolled, `drag` dropped beside its target and said that it was done, and a click went now and then to another place (#439). So there the root's own style has the snapping off while the element is scrolled to, and the page is then asked for the same place with it on. `snap_matrix.py`: 12 ways a page snaps, Chrome 158 and Firefox 162
- sideways, a box is scrolled only as far as the element needs. A carousel that snaps goes back from one on the near half of its next slide: an element still out of view is then brought to the middle of the box, as `click_element`, `hover`, `drag` and `capture_screenshot` do (#444: `element_in_view` was false, and the reply said that a container hides it; both browsers, `snap_matrix.py`)

## evaluate_js

- `await` at the top level (`const r = await fetch(u); r.json()`, also inside a template's `${...}`), as in a console, returning the last expression statement's value (trailing comments ignored; the expression is parsed with a JavaScript parser, so statements end where the browser ends them; an expression over 64 KB, or one that is not JavaScript, is not parsed: it runs once as written, as a plain script, and the browser's error is the answer, for long code with a note on the limit)
- code with a `return` outside a function, or a `let`, `const` or `class` declared at its top level, runs as a function body too, so its declarations end with the call and the same code can run again (a `var` in such code, or in code with a top-level `await`, ends with the call too, and `window.name = value` keeps a value between calls; measured on both browsers)
- an error the code raises (syntax, runtime, a rejected promise) fails the call with what the browser reports, without a line or column: the code and its errors are the agent's (see [Scope](#scope-of-the-convenience-features))
- `value` is the page's `JSON.stringify` text, handed on as it is (compact, at any depth: an array nested 500 levels deep comes back whole) and at most 100 000 characters (`truncated: true`)
- a value without a JSON form has `value: null` and a `description`, the same on both browsers: a Map, a Set, a typed array and an Error as Chrome names them (`Map(2)`, `Uint8Array(3)`, `TypeError: bad`, read through the built-in accessors, not a subclass's own `size`), and an object `JSON.stringify` throws on (a cycle, a BigInt inside, a getter that throws, a revoked `Proxy` inside) by its class and what it threw (`Object (JSON.stringify threw: TypeError: ...)`, in each browser's words): return `[...map]`, `Object.fromEntries(map)` or `e.message` for their contents
- a lone surrogate (half of a UTF-16 pair, `'\ud800'`) in a string is U+FFFD, returned alone or inside an object or array (Chrome hands no such object over), and in an error
- symbols and functions are described (a function by its source)
- a number JSON cannot hold (`NaN`, `Infinity`, `-Infinity`) has `value: null` and is described; `-0` has the value `JSON.stringify` gives it, `0`, and the description `-0` (#352: its value was `null`; `value_matrix.py`, also `--paused`, on Chrome 158 and Firefox 162)
- `user_gesture: true` runs the expression as if the user had just interacted, so it can call APIs that need it (`requestFullscreen()`, `navigator.clipboard.writeText()`, `window.open()` past the popup blocker; the first two need the page focused too: on the active tab Chrome's page is brought to the front first, a tab in the background is refused them (Firefox still lets it write the clipboard); off by default: the page gets that power, and `--local` does not check the pages it opens)
- Firefox before 160 also clears the activation an earlier `click_element` gave whenever the server evaluates script
- a promise the code returns is awaited for 10 s, or for `timeout_ms` (1 to 30 000): without its value in time the call fails saying how long it waited, and what the code started may go on in the page (measured with a 12 s timer on both browsers: the default fails after 10 s, `timeout_ms: 20000` gives the value)
- a page that pauses in the debugger while its promise is awaited ends the call naming the pause: on Firefox at once, on Chrome once it has lasted 0.2 s, so that one which a `resume` ends before leaves the code its value. So does one that paused just before, as the code was on its way: Chrome told of that pause before the call listened, and up to 1.22.0 the call waited for all its time. Of 20 calls sent at once as a timer hits a breakpoint, some did in half of the rounds (Chrome 158); in 180 rounds since, none (`pause_matrix.py`, `waits/`; #466)
- on a page that was paused before it, a promise that is pending fails at once on Chrome, which settles none there. Firefox settles some (a `fetch`, a `MessageChannel`, an animation frame, IndexedDB, and not a timer, a `postMessage`, a worker's message nor an `import()`; Firefox 162), so it is waited for, and the error then names the pause. With only a frame of another site paused, the page runs on and its promises are awaited
- Chrome awaits a thenable too, Firefox a promise only
- code that navigates the page (or closes its tab) while it awaits fails saying so as the new document commits (a page `history.back()` restores from Firefox's back-forward cache commits none: as the tab shows it), the navigation going on, and runs once (measured on both browsers with a reload, an assignment to `location.href`, a form's `submit()`, GET and POST, and `history.back()`, with and without `timeout_ms`; a frame's navigation or a `pushState` meanwhile is not one)
- Chrome stops a script after 8 s, Firefox cannot (a looping tab is closed with `close_tab`)
- on Chrome, code for a tab on its way to another page waits for that page, for `timeout_ms` when it is given (10 s from when the tab left when not), and is not run when it does not come (see "A page that cannot answer")
- on Chrome, the value of code that itself sends the tab to a server is there at once, but for an object: that is read once the server answers, for as long as the code may take, and only its description is left when a page came. When none did (a download, a 204) it is read as any other. Of code that closes its tab (`window.close()`) only the description is left too; on Firefox that call fails
- reading an object runs what it has of its own (a getter, a `toJSON`): what that throws is in the description and pauses nothing (see [pause_on_exceptions](#pause_on_exceptions)); a dialog it opens, or a breakpoint in it, fails the call, which names it

Values that cannot be handed over: An invalid `Date` has no JSON form (`"description": "Invalid Date"` on Chrome; Firefox cannot hand one over, returned or thrown: the call fails saying so, and to return it as text or as a number). A revoked `Proxy`, which throws on any use, cannot be returned on either browser: Chrome reads its `then` as `await` does, and Firefox's serialiser fails on it, so the call fails with that `TypeError` (Firefox's says the value could not be handed over); inside a returned object or array, `JSON.stringify` throws on it, and the value is described with what it threw.

## cookies

- `cookie_matrix.py`: a cookie the page's script sets, one a header sets (with a path, a `Domain`, `Max-Age`, `Secure`, `HttpOnly`, `SameSite=None`, `Partitioned`) is listed by `get`, replaced by a `set` of its name, path and attributes (the page then sends only the new value), removed by `delete` (the page sends none), listed by a `get` of the page's host as `domain`, and neither listed nor deleted by a trailing part of its IP address (`0.0.1`), and removed by a `set` whose `expires` has passed, and listed and deleted from a tab at another site by its `domain` and its `url`: 70 cells, 4 of the hosts a `set` with a `domain` reaches, and 2 of a cookie set from another site, on Chrome 158 and Firefox 162
- a `domain` selects as RFC 6265 domain-matches: the domain and its subdomains, and an IP address only whole, as it has no subdomains (#353: `0.0.1` and `1` selected, and `delete` removed, the cookies of `127.0.0.1`)
- Chrome: a Partitioned (CHIPS) cookie is deleted with the partition key Chrome reports for it (`Network.deleteCookies` without it kept the cookie, #316)
- Firefox: `set` writes to the tab's user context without the page's origin, where the page's own cookies are (`storage.setCookie` in the tab's partition, which names the origin too, added a second cookie of the same name, domain and path, and the page sent both, #317)
- Firefox: the tab's partition has the cookies of the page's own site, and what other sites keep under it (an embedded frame's), but no other cookie of theirs (Firefox 162). So `get` and `delete` ask the tab's user context, whatever the partition, for a `domain`, and the partition of that origin too for a `url`; without either, the tab's alone. 1.18.0 asked the tab's alone always: from another site `get` listed none and `delete` removed none
- Chrome: from a tab at another site, a `url` does not select a Partitioned cookie of that site, which this page would not send there; its `domain` does
- `set` with a `domain` gives the browser its leading dot, without which both keep the cookie for that host alone (#391: one of `app.localhost` was not sent to `api.app.localhost`); `get` and the reply show it (`.app.localhost`). Not when no cookie can be of its subdomains: an IP address, a public suffix (`co.uk`, `github.io`), a host of one label (`localhost`), a `__Host-` name. There Firefox 162 refuses a dot ("unable to set cookie") and Chrome 158 drops it
- `set` with an `expires` that has passed is how a server deletes a cookie: both browsers take it, keep none and remove the one of that name, domain and path; the reply says so (#390). Chrome 158 keeps one with a negative `expires` for the session, so the server sends 0
- Firefox takes `expires` in whole seconds, keeps a cookie until that one begins and refuses a fraction, which Chrome keeps to. So one with a fraction goes as the next whole second, and lasts up to a second more there. It went as the one before: it lasted up to a second less, and one later in the second under way was never kept, though the reply said that it was set (#465; `cookie_matrix.py`, `expires/`)
- `set` makes an unpartitioned cookie on both browsers: a Partitioned cookie of the same name is another cookie, and both are sent

## get_console_logs

- one line per message, oldest first (by the browser's timestamps, whichever target logged it): `[level] text @ url:line` (lines from 1), objects and arrays previewed as the console shows them (`{n: 1}`, `[1, 2, 3]`), repeats in a row folded (`[x3]`), uncaught errors marked with up to 5 stack lines indented (an unhandled rejection `Uncaught (in promise) …`; Firefox: with its debugger port), a thrown value that is not an error printed as the console prints it (`Uncaught str`, `Uncaught 42`, `Uncaught {a: 1}`; Firefox words it `uncaught exception: str`)
- on Chrome, an uncaught error's `cause` chain follows it, one `Caused by: …` line per link (an error's stack, up to 5 lines, or a short preview of another value; at most 10 links, a loop ends with `[Circular]`; `cause` is read without running a getter, which shows `(...)`), read from the page as the error comes and waited for up to 1 s by `get_console_logs` (Firefox, and `console.error(error)`, show the error without its causes), `console.count` and the timers with their count and time, and Firefox's own messages (a rejected cookie, a CSP report) not marked uncaught
- the tab's frames', workers' (those a worker starts too, each listing its own errors: on Chrome a worker that started workers does not list its own `throw null`, which Chrome reports as it reports their errors passing through it) and its service worker's messages (marked `(service worker)` after the location, `target_type: "service_worker"` in the details, its install-time messages included, and those after the browser stopped it and started it again; a service worker serves every tab of its scope, each of which lists them; Firefox: its console calls, not its uncaught errors, which Firefox reports to no protocol)
- Firefox reads the workers' console from their own targets with its debugger port, and a Firefox the server launches has the preference that keeps it there (`dom.worker.console.dispatch_events_to_main_thread` set to `false`): attached to a Firefox without it, the dedicated workers' console comes from WebDriver BiDi and the service worker's is not listed
- Firefox gives a service worker's console to one listener, the tab whose debugger began to follow it last (Firefox 162), so of two tabs of a site only the newest listed its messages (#392): the server gives what any tab hears to each tab the worker serves. Firefox also announces a worker to the tabs of its host in every container, and keeps it announced to a tab that went to another site: a message is listed in the tabs at the worker's origin, of its visitor (`service_worker_matrix.py`)
- a tab opened while a service worker runs lists on Firefox what the worker logged before, and on Chrome what it logs from then on
- a Firefox worker's object argument lists its properties by name
- a page restored from the back-forward cache reports again, with their first stamps, the messages it logged before it was left: the page's own (both browsers), its frames' of another origin (Chrome, as the server watches them anew, after the restore's commit) and the tab's copies of its workers' (Chrome, `[info]`, which the worker's own session had reported as `[log]`). A message of the stamp, level and first line of one the tab reported, stamped before the restored page was shown, is not listed again, whether `get_console_logs` still holds it or a `clear` removed it (#330: a worker's message listed twice on Chrome; #331: one a `clear` removed listed again on Firefox). `document_matrix.py` holds a worker, a same-origin frame and a frame of another origin, and a `clear` before leaving the page, on both browsers
- a call whose first argument is a string reads it as a format, as Chrome's DevTools does: `%s`, `%d` and `%i` (whole), `%f`, `%o` (the value as listed, a string quoted), `%O` (an object's class), `%c` and `%_` (nothing), `%%`, and a terminal colour sequence (`\x1b[31m`) removed; a specifier without an argument stays as written, a value `%s` brings in is read again, and the arguments the format does not use follow it (#344: Chrome listed `%s is %d years Bob 42`; `console.dir` and `console.table` read no format)
- Firefox substitutes the format itself before reporting the call, then it is read the same way (so `100%%` alone is `100%`); what Firefox substituted keeps its form (README, "Not promised"; `console_matrix.py` skips `format-object` and `format-float` on Firefox 162), and so does a worker's
- on Firefox each argument is listed on its own (#347: one that WebDriver BiDi does not serialize made the whole call Firefox's own text, `Object(1) Map(0)`): a map or a set as `Map(1)`, an error or a date as Firefox's text gives it when it is the only such argument (`{k: 'alpha7'} Error: e`), else as Chrome describes it (`Error`, the date's ISO text), and inside a preview by its kind (`{k: Map(1)}`); Chrome lists an error with its stack
- on Firefox a call with a value nested up to some 158 levels deep is listed (its event takes two levels of JSON per level of the value; `console_matrix.py` has one of 150, on both browsers): with `bidi-lite` before 0.1.10 one of 62 was lost without a word. One nested deeper still is; Chrome sends a preview of the value, so it lists any
- `include_details: true` gives the JSON with every field
- a message keeps at most 10 000 characters
- a tab keeps 1000 messages. Past them the oldest that is no error is left out, or the oldest error once over half of them are, and a reply says `N older message(s) were left out`, of the level it was asked for, until a `clear` told it or the tab moves to another site. Up to 1.22.0 the oldest was, whatever it was, and nothing said so: a page that logged an error and then 1200 messages passed `audit_page`, and `level_filter: "error"` listed none (#468; `cap_matrix.py`, on both browsers)
- Firefox: page errors, CSS warnings and platform messages need the debugger port

## get_issues

- the problems the browser diagnosed that the console hides or words vaguely, one line each, oldest first: `[code] title: summary @ url [xN]` (a cookie blocked or warned and why, a CORS or Content-Security-Policy block, mixed content, a deprecated feature...)
- `code` filters, `include_details` gives the browser's details, `clear` removes what was returned, and a `get_console_logs` `clear` leaves them, as do more console messages than `get_console_logs` keeps (measured on both browsers with a Content-Security-Policy block, and 1100 messages after it). Chrome: its DevTools Issues panel (`Audits` domain, every issue code, in the tab and its frames of another origin), cleared when the tab moves to another site. The page that comes has its own, also those that Chrome reports before it commits it: what is wrong in the response of its document, as a cookie that is blocked, and, of a page that is restored as the tab goes back to it, those that Chrome reports again (its form and Content-Security-Policy problems are, a blocked cookie and a CORS block are not). Up to 1.22.0 they were cleared with those of the site left, and none was listed (Chrome 158)
- the common codes and form problems have a title, `N` counts distinct reports (Chrome sends some twice with the same details: counted once), and the elements an issue of the tab is about follow its line as `selector [ref=eN]` (at most 10, of 100 in all that the issues of a reply share, with one each at least, then `and more` when the page has others; in `include_details`, `elements` with ref, selector and opening tag, and `more_elements`; an element of a same-origin iframe is located from the page, as `snapshot` gives it: `iframe >>> label` and a ref of the page's numbering; one in a frame of another origin of the same site, as another port, has neither, and its opening tag names it, also when the scripts of that frame have names of the browser's, as a `class Map`: up to 1.22.0 it was then left out; of a frame of another site, or a sandboxed one, which Chrome runs in a process of its own, no element is named). Firefox: no Issues panel
- those elements are the ones in the page shown, also once it was loaded again, drew them anew, or was gone back to (`cap_matrix.py`, `issues/`). Chrome gives a number for each, which another page, or the same one drawn again, gives anew: the 50 kept for an issue are the first 10 and the newest of the page shown, told by the id of its JavaScript context: as a page is gone back to, Chrome gives the one it had, and its issues again, before it commits the page. Up to 1.22.0 they were the first 10 of the tab: none was named from a page's 11th load on (#467), a field drawn 12 times was listed 10 times by nodes no longer in the page, and after a crash, as another process counts from 1, an issue named an element of the next page. A page of 100 such fields loaded twice counted 300 reports for 200 (Chrome 158)
- a tab keeps 200 issues (on Firefox the last 200 messages read as such), and a reply says how many older ones were left out
- its security console messages read as `CookieIssue`, `ContentSecurityPolicyIssue`, `MixedContentIssue`, `CorsIssue` or `SecurityIssue`, and its deprecation warnings as `DeprecationIssue` (they need the debugger port). They come over the debugger's connection, not with the page's load: on a loaded machine, 2 of 160 calls sent at once after `open_tab` came 13 and 17 ms too early to list one (Firefox 162)

## get_network_logs

- the tab's requests, its frames' and its dedicated workers' (and the workers they start), on Chrome its service worker's own (marked `[service worker]`, `target_type: "service_worker"` in the details; a page request the worker answers is the page's, listed once, and the worker's own request to answer it is listed apart; Firefox lists none of a service worker's own: it reports them to no protocol the server reads), a popup's from its first (Chrome pauses each popup until its requests are recorded; on Firefox a popup's WebSocket openings, frames and closes are recorded from the moment the debugger is attached to it, some milliseconds after it opens: Firefox cannot pause a new tab, so the opening and the frames of a socket opened at once, or a socket that opens and ends at once, are not listed)
- one line per request, oldest first (`id METHOD url => status [type]`, or `failed: <reason>` / `pending`; the type as Chrome names it, `Document`, `Script`, `Stylesheet`, `Image`, `Font`, `Media`, `Fetch`, `XHR`..., on Firefox too, which gives an `EventSource`, a beacon and a prefetch none; a redirected request says `(after N redirects from <first URL>)` (`after 1 redirect` for one), and `url_filter` matches any hop; a CORS block says `blocked by CORS: <reason>`; a request the page canceled after its response, such as a closed `EventSource`, keeps its status with `canceled by the page`; Firefox reports such a request as completed, so it reads `=> 200 OK`; it reports nothing of a request it refuses before sending it, such as one to an unsafe port like 9, which is not listed; and of the document of an `<object>` or an `<embed>` it reports the request and nothing after it, so the request stays `pending` though the document loaded; a shared worker is no target of a tab: of its script Chrome lists the request, with the status the tab is told of, and Firefox lists nothing), then one per WebSocket frame (its size, its time and a payload preview) and, after a connection's frames (also when it has none), `id closed <url>` once it closed or `id failed <url>: <error>` after a frame error, with Firefox's close code and reason (`: code 1000 bye`; Chrome gives none, and reports no close for a connection the page left open when it navigated away: it is `closed <url>: the page navigated away`, nor for a socket of a frame of another origin when the frame goes: it is `closed <url>: the frame was removed or navigated away` (also when the frame navigates within its origin); not listed with `ws_content_filter`; a `clear` that returns a connection's close does not list it again, also while frames of it are left, which another filter kept (#337: with `ws_direction_filter` the close was returned again, as long as frames of the other direction were left), and forgets the connection once none is left)
- a tab keeps the newest 1000 requests of each navigation, the newest 500 frames of each WebSocket, and 100 connections: past them the first that ended is forgotten, or the oldest when all are open, with its frames, later ones too. A reply says how many of what it lists were left out (`2 older WebSocket frame(s) of <id> were left out`), of the current navigation alone with `current_navigation_only`, until a `clear` told it. Up to 1.22.0 nothing did, and the oldest connection was forgotten though it was the one in use (#468; `cap_matrix.py`, on both browsers)
- `current_navigation_only` lists the requests since the document the tab shows was shown: Chrome starts a navigation's requests when it commits (its document's request moves with it), Firefox when it starts, and they become the current ones once Firefox reports its commit or its load, or at once when it fetches no document (a page the back-forward cache restores, which Firefox shows without a commit); a navigation that never shows a document (a link to a 204 or to a download) leaves the page current, its request listed with the page's, and takes none of the 3 navigations kept (#356: on Firefox it listed that request alone; #358: there the oldest of the 3 was dropped as such a navigation started, and is now dropped once a navigation shows its document). `document_matrix.py` holds both links, and every other way, on both browsers
- `current_navigation_only` leaves out the WebSocket frames and closes of the pages before, and a `clear` with it keeps them (#436: those of every page were returned, and removed), also those of a socket older than the server's connection to Chrome, of which it tells the frames alone. The socket of the tab's service worker (Chrome) goes on under the next page of the site: it stays open, and only its frames since are the current page's (it was listed `closed: the page navigated away`, though it went on); once the tab goes to another site, nothing tells of it any more, and it is listed closed so. `ws_matrix.py` holds each owner of a socket as the tab navigates, `clear_matrix.py` what a `clear` of the current navigation keeps
- a redirected request's headers are its last hop's: Chrome reports the headers it adds (`Cookie`, `Set-Cookie`...) in ExtraInfo events that name no hop, and each hop takes the next of each kind, in the order Chrome sent them, as Chrome's DevTools pairs them; a hop Chrome says has none (a redirect made inside the browser, a cached answer) takes none (#357: on Chrome 158 the final response of a request a page redirected as it loaded listed the 302 hop's `Location` about one time in three, as its own ExtraInfo came after its response)
- `request_id` shows one request's headers and body (also of a request of an earlier navigation still listed: on Chrome its response body then says why it is missing, `response_body_omitted`, since Chrome drops a tab's response bodies when it navigates, and Firefox keeps them; `body_matrix.py`, Chrome 158 and Firefox 162), `include_details: true` every request's as JSON (a binary body has `response_body_encoding: "base64"`; bodies at most 64 000 characters; a body over 2 MB is not fetched and `response_body_omitted` gives its size, its `Content-Length` or, for one sent in chunks without it, the size the browser reports once it finished (measured with 2 500 000 bytes in chunks: Firefox gives 2 500 000, Chrome 2 500 355, counting the chunks' framing); `redirects` lists each hop with its `status` and `location`; a WebSocket payload keeps 64 000, `payload_len` is the whole; `websocket_closes` gives each ended connection's `opened_at`, `closed_at`, `close_code`, `close_reason`, `was_clean` and `error`, when set, and `websocket_open` the `opened_at` of those still open: the listed frames', and those on which no frame came yet, which the summary does not list, nor a call whose `ws_direction_filter` or `ws_content_filter` asks for frames of a kind, nor any after a `clear` that returned them)
- a text body is given in the charset of its response: that of its byte order mark, its `Content-Type`, or an HTML or XML document's own (`<meta charset>`, `<?xml encoding>`, looked for in its first 4096 bytes), else as UTF-8 when it is, else as windows-1252 (#435). Firefox 162 answers what is not UTF-8 with a character for each byte, so every other charset read as mojibake, and Chrome 158 reads as windows-1252 the UTF-8 of a `text/plain`, `text/csv` or `text/css` that names none. A body of another type is the base64 of its bytes: Firefox gives that of its text, of other bytes when the text has a character from U+0080 to U+00FF, and the text itself, called base64, when it has one past that. `body_matrix.py` `charset-*`, each body plain and compressed. Not told: the charset that a script or a stylesheet takes from its page only (on Firefox it reads as windows-1252), and a body in another charset than its response gives, which each browser reads its own way. Nor, on Firefox, which gives no size of a compressed body, whether one of a type that is not text is in windows-1252: its base64 is that of its text in UTF-8. Firefox 162 leaves out the last bytes of a body when they start a UTF-8 character that does not end there (`a;é` in Latin-1 reads `a;`)
- the time of a WebSocket frame, an opening and a close is the browser's stamp, not when the server read it, which a burst delays (#383), in Unix ms to the tenth (`at`, `opened_at`, `closed_at`). Chrome stamps them on a monotonic clock, one for the page, its frames and its workers, which the requests and handshakes that give both clocks place in Unix time (a socket older than the server's connection to Chrome, before any of them, by the server's clock); its `opened_at` is the answer that accepts the socket (a `101`, or over HTTP/2 a `200`), and a close it does not report, of a page left or a frame gone (see above), has the server's time. Firefox stamps each frame in microseconds, and no opening nor close: a close is its stamp of the later close frame once both sides sent theirs, and otherwise the opening and the close are when the server read them, never after the first frame nor before the last. In the summary the time is counted from the start of the page the tab shows, as the page tells it (`performance.timeOrigin`): `(19 bytes, +2.61s)`, `closed <url>: +3.45s, code 1000 bye`. The connections of an earlier page have none: on Chrome an old page's socket goes on exchanging frames while the next page's answer is awaited, after that page's start, and Firefox closes it as the navigation starts. A page in a long script does not say its start on Firefox: a note tells so after half a second. `ws_matrix.py`, on Chrome 158 and Firefox 162: two frames sent 500 ms apart and a close, by six owners of a socket, have the page's own times to 50 ms, in order. A summary of 100 frames grows from 7 418 to 8 255 bytes on Chrome, 8 a line
- the browser's own requests (`chrome://`, `devtools://`, `data:`, `about:`, extensions) are not logged
- Chrome 158 closes the WebSocket some popups open as they load before it connects (`failed`, with no reason; nothing reaches the server), and does so without this server too: of same-origin popups opened one after another on 12 Chromes at once, 66 of 1200, and 3 of 600 with 500 ms between them. Opening the popup again gives it its socket
- a note counts the responses with no body because they are still loading or the page never read them (an open stream; on Chrome, a `fetch` whose body the page did not consume)
- Firefox: WebSocket frames need the debugger port, a frame's sockets (same-origin too) are listed and, as Firefox reports no close for them, `closed <url>: the frame was removed or navigated away` once the frame goes, a tab the page opens (a popup) is watched as it opens (see above for what comes before), the sockets of a document that navigated to another site are `closed <url>: the page navigated away` when Firefox reports no close for them, the socket of a terminated dedicated worker is closed once both close frames are exchanged (Firefox reports no close for it; when its server never answers the close frame it stays listed open, as on both browsers a socket the page closed does until its connection ends), a socket that fails before it opens is listed under the id of the close frame it sent (or its handshake's request id) with its handshake's URL, and one whose handshake the server refused (or that failed) as `closed <url>: the handshake was refused: HTTP 403 Forbidden` (or `the handshake failed: <error>`)

## mock_route

- `network` group
- the tab's requests (its frames' too, also of another origin, its dedicated workers', and on Chrome its service worker's own; Firefox reports a service worker's requests to no protocol the server reads) whose URL, without its `#fragment`, matches a glob (`*`, `?`, `\` escapes) get a mocked `status`, `body` (text, at most 1 MB), `content_type` and `headers` without reaching the network, or with `abort: true` fail with a network error as in an outage (`fetch()` rejects, an image or script fails, a navigation says `Navigation failed`; `get_network_logs` lists them `failed: <reason>`): Chrome takes an `error_reason` (`failed`, the default: `net::ERR_FAILED`; `connection_refused`; `blocked_by_client`), Firefox only `failed` (BiDi's `network.failRequest` takes no reason; it logs `NS_ERROR_ABORT`, and another reason is refused)
- `resource_type` narrows a route to one kind of request, as the browser tells it while it holds the request: `Image`, `Script`, or `Fetch` / `XHR`, which are one kind (Chrome calls a `fetch()` it holds `XHR`), so `{url_pattern: "*", resource_type: "Image", abort: true}` blocks the images and not the document
- a request of another kind falls through to an older matching route, or to the network (`route_type_matrix.py`, on both browsers: one URL loaded by an `<img>`, a `fetch()` and an `XMLHttpRequest`, and a script by a `<script>` and a `fetch()`)
- in a worker: a classic worker's `importScripts` is a `Script` and a worker's `fetch()` a `Fetch` on both browsers. The worker's own script (dedicated, module or shared) and a module worker's imports are a `Script` on Firefox, and on Chrome of no kind a route can be narrowed to: Chrome 158's `Fetch` domain calls them `Other` while its `Network` domain calls them `Script` (`get_network_logs` lists `[Script]`), and its paused request carries nothing else that tells them (no `Sec-Fetch-Dest` yet). A route without `resource_type` takes them (#319; `route_type_matrix.py` holds both)
- Firefox routes no request of a shared worker (it is no target of a tab), with or without `resource_type`; Chrome routes its script
- the latest matching route wins
- a response the browser refuses fails the request instead of leaving it pending, and `list_routes` shows the browser's error
- `body_file` answers with a file instead of `body`: the route keeps its path and reads it for each request, so an edit is served on the next load. The path is checked when the route is made (absolute, a file, under the upload roots once resolved, at most 10 MB) and again at each request: a file that is gone, has grown too large, or is reached by a symlink that now leaves the roots fails that request, and `list_routes` says why. At most 4 files are given to the browsers at a time, each held in memory until its browser has it: a page that asked for one of 10 MB 40 times at once had the server take 1.2 GB on Chrome and 1.8 GB on Firefox, and takes 0.4 GB. Its type is not guessed: without a `content_type` (or a `Content-Type` in `headers`) the reply says that it has none. It crosses the connection as base64 in one message: 10 MB took 0.13 s on Chrome 158 and 0.19 s on Firefox 162, and Chrome closes the connection at 100 MB, a file of about 75 (`load_matrix.py`, on both browsers: 1.1 MB of HTML in place of a page, whose scripts run, and random bytes compared by their hash)
- at most 50 routes per tab, kept until `remove_route` or the tab closes (Chrome `Fetch`, not while `enable_proxy_auth` is active; Firefox a `network` intercept)

## set_offline

- `network` group
- requests fail as without a network and `navigator.onLine` is false, until set back (Chrome `Network.emulateNetworkConditions`, Firefox `emulation.setNetworkConditions`), keeping `emulate`'s `network_throttling`, which in turn keeps the tab offline (Chrome takes both in one command, Firefox each over its own protocol)
- its frames of another origin and its workers too, except the tab's service worker, which serves every tab of its origin and keeps the network
- Chrome: a worker another worker started also keeps it
- Firefox: a worker's `navigator.onLine` stays `true` (its requests fail)
- Chrome still answers mocked routes and serves what its HTTP cache holds, as an offline browser does
- Firefox fails every request, mocked ones too (it accepts the mocked response, then fails the request), and `set_offline` and `mock_route` say so when both are on
- a page that opens a dialog on its `offline` or `online` event has the switch: on Chrome the call fails naming the dialog, as the page cannot say what it sees meanwhile, and says that its effect may have happened (#438: with a frame of another origin, which takes the switch after the page, it said that the dialog was open on the tab, to be closed first, and so did `emulate` with `network_throttling` and a `change` handler of `navigator.connection`); Firefox answers before the dialog opens. `dialog_matrix.py` `change-*`

## get_performance_metrics

- `perf` group
- Chrome's `Nodes` and `Documents` are the live ones its renderer holds (`Memory.getDOMCounters`), detached ones included until they are collected: `collect_garbage: true` collects them first
- `Frames` is counted in the page by the same snippet on both browsers (`util::js::page_frames`): the page and every window under it, at any depth, each once: the browser's own frames of each window (`window.frames`: its `<iframe>`, `<frame>`, `<object>` and `<embed>` documents, also under a frame of another origin), and the frames of the open shadow roots of each document the page can read, which `window.frames` leaves out. Not counted: the frames of closed shadow roots and of the shadow roots of a frame of another origin, and on Chrome an `<embed>` in a shadow root, which gives the page no window (no `contentWindow`, and `getSVGDocument()` is `null` for an HTML document; Firefox gives it). #333: the `<object>` and `<embed>` documents were left out, as the iframes and frames of each document were counted. Chrome's own `Frames` counts the frames of the page's renderer process: on Chrome 158 a page without frames read 2 to 5, and a frame of another origin added 2, one holding a frame 3, without `collect_garbage` (#328). A page that does not answer within 2 s (a script keeps it busy) leaves `Frames` out, with a note saying why
- Firefox reads them from the page: `Nodes` counts the nodes of the page's document and of its open shadow roots (each root too), and the same in each frame of its origin. Closed shadow roots and the content of a frame of another origin are not counted (#325: only the top document's tree and its direct child frames were, so a nested frame and 500 nodes in a shadow root changed nothing); the documents counted are those of the windows `Frames` counts. `tree_matrix.py` holds both browsers to the nodes and the one frame added in each place of the tree, to the page's frames there, to two frames more for a frame of another origin holding one, and to one more for an `<object>` and for an `<embed>` document (1.10.0 counted neither)

## profile_page_performance

- `perf` group
- on Chrome a trace in which nothing loaded (no `action: "reload"`) gives the current page's FCP, LCP, DCL and Load from the Web Performance APIs, as Firefox does, with a note
- on Chrome the timings are the main document's, counted from its navigation in the trace: an iframe's marks are left out, and a trace in which only an iframe loaded is one in which nothing loaded (#321: a reload of a page whose iframe answers after 700 ms gave the iframe's DCL, Load and FCP, about 717 ms; on Chrome 158 it gives DCL 9.6 ms and FCP 21.3 ms, and Load 717.6 ms, as the main document's load waits for its iframe)
- `total_blocking_time_ms` and `top_long_tasks` count each task once: a long event inside another of its thread is a part of it (#403: a callback of 301 ms that ran an inline script for 300 ms gave 501 ms and two tasks; the page's own `longtask` observer reports one of 301 ms)
- they, and `forced_reflows`, count the page's own: what its frames did on their thread. Chrome traces the whole browser, and those of a worker (#446), another tab (#453) or a popup on the same thread were given as the page's. A frame of another origin has a process of its own: its tasks do not block the page, and are left out
- one call at a time measures in an instance, on any of its tabs, as Chrome records one trace: a second one, or a `lighthouse_report`, waits for the first. It made that one fail on Chrome (#456), and on Firefox each interrupted the reload of the other (`pipelined_matrix.py`, `profiles`)
- a `reload` that a dialog held until the end of `duration_ms` fails naming it when it gave no timings (#455: it answered, with the advice to use `reload`); otherwise a note says it
- without a `reload`, a page that cannot answer as the profile ends (a dialog, its tab on its way to a server that does not answer) keeps what the trace gave: its own timings are `null`, its insights are those of the trace, and the notes say what holds it. Up to 1.21.2 the call failed with `insights`. One paused in the debugger answers, so nothing is missing, and a note says it
- `profile_matrix.py`: a long task and forced layouts by each of what may do them (the page, a frame of its origin and of another, a worker, another tab, a popup) against the page's own `longtask` observer, the files of the page and of its frames, a load that a dialog holds, a page that cannot answer at the end, or is held before, and 11 images (36 cells on Chrome 158, 11 on Firefox 162; 1.21.2 failed up to 20 and 4: Chrome does not always give another tab the page's thread)
- `save_path` (Chrome only) writes the raw trace (`.json` or `.json.gz`, under the upload roots) for Chrome DevTools or Perfetto
- `insights: true` adds what explains the numbers, read with the Web Performance APIs and the DOM (same JavaScript on both): the document's TTFB, server time and compression, the LCP element, its breakdown (TTFB, load delay, load, render delay) and image discovery (`lazy_loaded`, `fetch_priority`), Interaction to Next Paint (`inp`: duration, event, target and input/processing/presentation breakdown), the layout shift score and its culprits (the largest session window of shifts, 1 s apart at most and 5 s long, as web.dev and `lighthouse_report`'s metric have it, and the 5 largest shifts of that window; #359: every shift was added up), render-blocking requests, the slowest requests, the 5 longest animation frames observed in the profile window (`long_frames`: `duration_ms`, `blocking_ms`, `script_ms`, `render_ms`, `style_and_layout_ms`, and on Chrome 157+ `style_ms`, `layout_ms`, `forced_style_ms`; a part the browser does not report is left out, and the parts need not add up to `duration_ms`; a finding for a frame of 50 ms or more at least half spent on style and layout, unless `forced_reflows` already names them), the scripts of long animation frames (with `forced_style_and_layout_ms`), DOM size (`nodes`, `max_depth`, `widest_element`, `max_children`), oversized or unsized images (an oversized one by the pixels of its file and the sides of its box: `naturalWidth` is divided by the density of a `srcset` candidate, and the bounding box of a turned image is larger, #452), and third-party origins by duration and bytes (at most 5 each), plus `findings` from the web.dev and Lighthouse thresholds
- the lists hold 5 entries at most; the findings count the page's: 8 blocking stylesheets and 7 unsized images are `8 render-blocking request(s)` and `7 image(s)`, with the last of the 8 as the time the render waited until (#396: both said 5)
- on Chrome, `forced_reflows` from the trace (`Layout`/`UpdateLayoutTree` forced by a script, grouped by call site, a finding over 30 ms) and, with `action: "reload"`, `unused_code` (`unused_js_bytes`, `unused_css_bytes` and the 5 files with most unused bytes, from the `Profiler` precise coverage and `CSS` rule usage of the reload; a finding over 50 KB; without a reload it is `null`: code run before the recording would count as unused)
- `unused_code` leaves out the inline scripts of the page and of its same-origin frames, told by the URL each document was loaded from and the one it is at, without the fragment (#404: `/p#section`, and a page that calls `history.replaceState` as it loads, were listed as files, 78 KiB unused). A script or a stylesheet that the page and a frame of its origin both load is one file, and unused is what neither used (#454: it had twice its size)
- Firefox: FCP, LCP, DCL and Load
- no trace (`save_path` fails), so `total_blocking_time_ms` and `top_long_tasks` are `null`, and its insights have no layout shifts, render-blocking requests (Firefox 162 reports `renderBlockingStatus`, but calls a stylesheet and a synchronous script of the head non-blocking, which Chrome calls blocking, so it is not used), long frames, forced reflows or unused code (`null`, with notes)

## audit_page

- `perf` group
- accessibility (images without alt, fields, buttons and links without a name, `html lang`, heading order (by the levels `snapshot` gives), duplicate ids, broken `aria-labelledby`/`aria-describedby`, `tabindex` > 0, targets under 24×24 px too close to another, text contrast under WCAG AA), SEO (title, meta description, viewport, vague link text, uncrawlable links, canonical, `noindex`) and best practices (doctype and quirks mode, HTTPS, mixed content, distorted images, console errors)
- the same script on both browsers
- an element under an `aria-hidden="true"` or `inert` ancestor is not checked, also across a shadow root or a slot (measured on both browsers with images and buttons in the shadow root of such a host, and slotted into such a part of a shadow root)
- each failing check lists its first 10 elements with a snapshot ref, a selector, its start tag and a detail (the contrast ratio, the size...), then the ids that passed or did not apply; the selector names the element of the ref also in a form with fields named like its properties (#410: `children` hid the siblings; `form_names_matrix.py`)
- `errors-in-console` counts the errors the current document logged since it was shown, loaded or restored from the back-forward cache, also those that a full console left out (#468): `get_console_logs` keeps the tab's messages across same-site navigations and reloads, and those of an earlier page or of the document before a reload are left out (#323), and so are those a restored page logged before it was left (`get_console_logs` lists them). Chrome reports a document shown (its contexts cleared, then its commit) before its messages: those kept after it count; a restored page logs in `pageshow` before Chrome reports its commit (#327: that error was not counted). Firefox's feeds can deliver the new page's first messages before its commit: those stamped from its navigation's start count, unless the document before logged them; a restored page commits nothing on Firefox, and is told by the top-level document its debugger announces where the navigation goes (without a debugger port, the page before stays the current one). Both browsers report a restored page's earlier messages again: each is listed once. `document_matrix.py` holds 15 ways of getting a document (a load, a reload, another page, another site, a move back or forward to a page restored or loaded again, twice, with an error logged or thrown in `pageshow`) on Chrome 158 and Firefox 162; 1.9.0 failed 5 on each
- `categories` narrows it
- a text's background is what is painted under its middle, a layer that is not its ancestor too, and one in an open shadow root, under slotted text or under text in a shadow root (`tests/differential/contrast_matrix.py`: 12 places of the layer, on both browsers; its ancestors' alone for text scrolled out of view or under an element that takes no pointer events)
- the colours compared are those shown: an `opacity` under 1 of the text, or of an ancestor of it or of its background, fades what it holds as one layer over what is below (#445: grey text of `opacity: 0.3` passed). Text faded whole (`opacity: 0`) is not checked. The 17 `faded/` cells of `contrast_matrix.py` compare the ratio with the one of a capture's pixels; 1.21.2 failed 15 on each browser
- an image is distorted when the ratio of its content box, as laid out, is over 10% off the file's: padding, a border and a transform are left out (#398: a 200×100 image with `padding: 0 40px` was `shown 2.80, natural 2.00`, one turned 90° `shown 0.50`; measured on both browsers with both `box-sizing` values). With `object-fit` other than `fill` it is not checked
- `is-crawlable` reads the rules of a robots meta tag apart, whole and in any case: `noindex` and `none` fail it, `max-image-preview:none` does not (#399)
- not checked: text over an image, a video, a canvas, a background image or a gradient, iframes, closed shadow roots, response headers

## lighthouse_report

- `perf` group
- a cold load of `url` (default: the tab's page, loaded again) from `about:blank` in Lighthouse's conditions: `device: "mobile"` (default: 412×823 at 1.75×, touch, CPU 4× slower, Slow 4G) or `"desktop"` (1350×940, no throttling), the cache bypassed, the user agent left alone, the tab's own emulation put back afterwards and the cache re-enabled (a note names any override Chrome refused to put back)
- `scores` 0-100 for `performance`, `accessibility`, `seo` and `best_practices` (`categories` narrows them) with Lighthouse's formula: its log-normal curves for FCP, LCP, TBT, CLS and Speed Index (from the trace's screenshots) with weights 10/25/30/25/10, and its audit weights for the `audit_page` checks plus `http-status-code` (1 for `viewport` and `mixed-content`, which it does not score, and 3 for `duplicate-id`, which flags any duplicate id; `document-title` and `image-alt` count in two categories; a check that did not apply is left out)
- `metrics` gives each value, score and the points it costs, `failed` each failing check with `points_lost` per category (costliest first) and its elements with snapshot refs, then `passed` and `not_applicable` ids, `insights` as `profile_page_performance` gives them (with the load's unused JS/CSS and forced reflows on Chrome), and notes
- a page whose server has not answered after 30 s has no report: the call fails naming it, on both browsers. Up to 1.21.1 it gave the scores of `about:blank`, where the load starts (#442), as it did on Firefox for a URL the browser saves, which fails saying so now. On Chrome what the tab emulated is then set again in the page that comes, and a report asked for on a tab that waits for another server starts at once, where it took 10 s more (`held_matrix.py`, `new/report-late` and `new/stays-report`)
- Chrome: about 5-15 s
- Firefox: viewport and device pixel ratio only (no throttling, touch or trace; the tab's own `network_throttling` stays on, and `conditions` and a note name it), FCP and LCP from the Web Performance APIs, `performance` `null` with a note

## set_breakpoint

- `debug` group
- `condition` pauses only when the expression is truthy
- `log` makes a logpoint (its value goes to the console as `logpoint <url>:<line>: <value>`, and it never pauses; with `condition`, only when it holds), both as the breakpoint's condition
- a `url` without a scheme (`app.js`, `js/app.js`) names the loaded script whose URL ends with it (several: refused, naming them)
- with none loaded, Chrome binds it to each such script that loads, as it does with a `urlRegex` (measured on Chrome 158: `late.js` set before any script loaded paused in `/x/late.js`, then in `/y/late.js` loaded after it, #320), and Firefox refuses it
- Firefox: by URL only (no `script_id` / `script_hash`), and it also binds in the scripts of the tab's dedicated and service workers and pauses them (`call_stack`, `evaluate_on_call_frame`, the steps and `resume` act on the paused worker; `pause_on_exceptions` covers them too)
- The page and a frame of another origin each pause by themselves, and so does a worker on Firefox. With several paused, the tools act on the last that stopped, and on the one before once that runs again: the reply of `resume`, or of a step that found nowhere to stop, says that another one is paused, and where. A step stays in its thread, whatever stops beside it, and with nothing left to pause at it has that thread alone stop: a `debugger;` of the others' does not. 1.21.4 kept the last pause alone: once resumed it said that the tab ran, and the page, or its frame, stayed stopped for good (#463)
- A tab that stays on its page, as it moves within it (a fragment, a `pushState` entry) or goes to a download, keeps what is paused in it. On Firefox 1.21.4 forgot it, and a frame or a worker stayed stopped (#463)
- Firefox: a service worker paused as the tab goes to another page stays so, and `resume` ends it there too: 1.21.4 forgot it, and the worker answered no page any more (Firefox 162, #463)
- Firefox: `resolved` counts a script its thread lists before the watcher announces it, as the column does: right after `navigate`, about half the replies said a loaded script was not loaded (`resolved: false`), and it paused (Firefox 162, #343)
- Firefox: set before its script loads, a breakpoint pauses at that exact column or never, and its breakpoint list refuses one without a column (`Breakpoints expect to have column number`, Firefox 162): `column_number: 0` on an indented line never paused, where Chrome pauses at the first breakable column from there (#371). The reply says so, and setting it again once the script is loaded finds the column
- Chrome pauses no worker
- a line without code in a loaded script fails on both browsers; Chrome's debugger binds such a breakpoint to the next line with code (to the previous one past its script's last), so the server takes it out and names that line (#372), and one set before its script loads pauses there
- the line an inline script starts on, after its `<script>` tag: Chrome reads a missing column as 0 and binds nothing before a script's own column (`"locations": []`, Chrome 158 and 159), so the server sets it at that column, in the first script that starts on the line when no script that ends there has code on it (#381). One set before the page loads goes there as the script is parsed: code of its own that runs at once may have run by then. `breakpoint_matrix.py` had then 18 cells on Chrome (11 failed on 1.17.0) and 16 on Firefox

## evaluate_on_call_frame

- `debug` group
- `frame_index` reaches every frame of the paused stack, also past the 50 `call_stack` lists: frame 60 of an 83-frame stack on Chrome 158 and Firefox 162 (Chrome refused it, naming 50 as the stack's size, #341)
- past the stack the error names its size, and past 50 says `call_stack` lists the innermost 50
- on Chrome a `scope` past the chain of the frame fails naming that frame's scopes, for every frame `frame_index` reaches: the pause keeps each frame's id with its chain (#345: past the 50 `call_stack` lists, Chrome's own `Could not find scope with given number` came back; frame 60 of an 82-frame recursion on Chrome 158)
- Chrome keeps the frame ids of the innermost 20 000 frames of a pause, more than its stack holds (a function without arguments recursed 17 066 deep on Chrome 158); Firefox asks its debugger for the frame
- a pause ends with its document (#83, #388), also when the page of a paused frame of another origin reloads, moves or removes it. Firefox 162 then says that the thread resumed and that its target is gone, with no `thread-state`. Chrome 158 and 159, without the server too, leave the frame's process stopped with no pause to resume (`Can only perform operation while paused.`) when the new document is of the same site, and it stays blank: the server pauses it at a `debugger;` of its own, which it does not report, and resumes it, once per document until Chrome says that it goes on (of two reloads at once, Chrome drops the first one's command)
- a dedicated worker that its page ends while it is paused stays paused on Firefox until `resume`: `call_stack` still shows it

## pause_on_exceptions

- `debug` group
- `state`: `none`, `uncaught` or `all`, per tab (Chrome `Debugger.setPauseOnExceptions`, Firefox thread configuration `pauseOnExceptions`)
- Chrome's `uncaught` also pauses on an unhandled promise rejection (reason `promise_rejection`), and its `all` on every rejection
- Firefox pauses only where a value is thrown: `uncaught` on a throw nothing catches (in a `then` callback too, not inside an async function, whose promise takes it), `all` on every throw, and neither on a promise rejected without a throw (`Promise.reject()`, an executor's `reject()`), which Firefox's debugger has no pause for
- its reply says so (measured on Chrome 158 and Firefox 162)
- `none` while the page is paused leaves it there, and the steps go on stopping. On Chrome a tab with nothing left to pause at skips its pauses (`Debugger.setSkipAllPauses`), and that of a step was skipped with them: on 1.21.4 the page ran on (Chrome 158, found with #463)
- `call_stack` names what was thrown as the browser describes it; `undefined` and `null` are told apart on both (#369)
- what the server's own code throws, or is thrown by what it reads (a getter of a value, or of an element's class), pauses nothing unless the agent is stepping in it (#460; `exception_matrix.py`). On Chrome its snippets are at a URL of their own, `browser-control-mcp://snippet`, which the debugger passes over (`Debugger.setBlackboxPatterns`: a raw command with other patterns takes that away), and what reads among the page's scripts runs `silent`. Firefox has neither and pauses: the server resumes the page at once, and no tool sees it paused
- Chrome passes over those snippets only when every debugger of the tab does: with the DevTools open on it, or another client that enabled `Debugger`, a selector that is not valid still pauses it with `all`
- on Firefox the server asks the paused frame for its stack (`e.stack`), which has the functions it reads with, in the page or in an `<iframe>`. Each such pause takes some 21 ms, 2 of them for that: `snapshot` of a page with 120 elements that throw for two things each takes 5 s, and with 400 it fails after 10 s, the page not paused. Firefox tells 128 calls: what throws deeper than some 120 calls below one of those functions pauses the page, and so does a page that gives `Error.prototype` a `stack` of its own, or cuts its stacks to a few calls (`Error.stackTraceLimit`)
- a breakpoint, or a `debugger;` once something may pause the page, holds such a getter as any other code: `evaluate_js`, `snapshot` and `find_in_snapshot` fail at once naming the pause, and the agent may step in it. With `all`, a step over a line that throws stops at the throw on Firefox, and after it on Chrome
- Chrome 120, with `all`, pauses in a getter for the `message` or the `stack` of an error that the code returns: the browser reads them itself, as Chrome 158 does not

## pause_on_load

- `debug` group, Chrome only
- its `debugger;` is in every document the tab loads until its pause ends: with `resume`, or with a step that answers `paused: false` (#373: after such a step it stayed, and the next `navigate` paused there once an `evaluate_js` had run, 4 times out of 4 on Chrome 159)
- a step that stops in one of the page's scripts keeps it until then

## search_scripts

- `debug` group
- each match gives its script's `url`, which `set_breakpoint` takes with its `lineNumber` (#421: Chrome's match gave its `scriptId` and `scriptHash` only, while the README's steps ask for the URL; on Firefox `scriptHash` is the URL too)
- a script without a URL (what an `eval` or `new Function` runs, or an inline script that another inserted) has `url: null` on Chrome, where its `scriptId` sets the breakpoint. On Firefox, whose breakpoints go by URL only, it is left out, but for the text of an inserted inline script, found in the page as one the debugger no longer holds (its note to reload does not help there). One with a `sourceURL` has that one, which Firefox resolves from the page (`named.js` is `http://…/named.js` there)
- a `url` over 2 000 characters is cut to its first 200, saying so, in each match: 50 matches in a `data:` script of 200 KB made a reply of 13 MB on Firefox 162. The end of its path (`app.js`) still names the script for `set_breakpoint`, and on Chrome its `scriptId`
- a long line's preview is 100 characters on each side of the match
- every match is a row, two on one line too (#368: only the first of each script was, and nothing said so)
- past 50 rows each script keeps its first ones, as many as leave room for the others' (one script full of a text does not hide where another has it), and a note says how many; more scripts than 50 with a match keep one each
- on Chrome a page's 2000 scripts are kept, those with a URL the longest, and a search says how many older ones were left out, which it does not read: a page that ran 2000 pieces of code with `eval` pushed its own files out (#468)
- inline scripts and modules included, the server's own evaluations left out (an inline script the debugger no longer holds is found in the page's `<script>` elements, with `scriptId: null`, `lineInScript` and a note to reload before setting a breakpoint in it: Chrome releases one while its page sits in the back-forward cache, and on Firefox one that ran can be gone from the debugger too; on Firefox not while the tab is paused)
- `debug` answers `{scripts, errors}` as JSON, with `notes` of what was not searched, if any
- frames of another origin too (Chrome ids such as `2.17`)
- Firefox: the tab's workers' scripts too

## webmcp_list_tools

- an empty list on a page without the API (`document.modelContext`) says so: Chrome answers `WebMCP.enable` with the feature off too, so its WebMCP domain being on does not say that a page can register a tool (#367: the server's switch named the feature as Chrome 151 and before do, and Chrome 158 and 159 have it as `WebMCP` only)

## webmcp_invoke_tool

- a dialog that the page's tool opens, or a breakpoint it hits, before it answers ends the wait, naming it, and the invocation goes on: `webmcp_get_invocation` gives its outcome once the dialog is closed, or the page resumed. Up to 1.22.0 the call waited for all its time, and said that the tool may be waiting for the user
- on a page that is paused nothing is invoked, and the error says so. Chrome takes an invocation then, never runs the tool, and gives it as failed, without a reason, once the page resumes (Chrome 158; `pause_matrix.py`, `waits/webmcp`)

## The server's scripts in a page

The tools read a page, and do part of what they do in it, with scripts of the
server's. They run in a world of their own: on Chrome an isolated world, as an
extension's scripts have, on Firefox a sandbox. It shares the page's document,
its events and its storage, and none of its scripts' names. Up to 1.21.2 they
ran among the page's scripts, and a page with a `class Map`, a `let scrollY` or
an `Event` of its own broke 20 of the 23 tools tried
(`document_names_matrix.py`, #443).

What they keep for the next call, as the refs of `snapshot`, is in that world,
where the page's scripts do not see it. A page restored from the back-forward
cache has it still on Chrome 158, and a new one on Firefox 162: the refs given
before it was left name nothing there.

Among the page's scripts run:

- the agent's code (`evaluate_js`, an `init_script`, the raw commands) and what
  reads its value. That names nothing a page may have its own of but `JSON`, as a
  property of the window: a `let JSON` or a `class JSON` of the page's is not in its
  way, a `function JSON` is, and then no object is read;
- on Chrome, what reads the causes of an uncaught error;
- on Chrome, what only they can tell of an element: a handler set as a property
  (`el.onclick = f`), and what a custom element's class gives it (`disabled`,
  `required`, `checked`, `selected`, the message of a field it rejects). They are
  asked before the outline, by the place of each element, as two worlds share
  none. When the page added or removed elements in between, the two are asked
  again, three times at most: the outline of a page that never stops may lack
  such a handler;
- a custom element's own `focus()`, which hands the focus to the input inside it,
  before `press_key`, `fill_input` and `fill_form` type (`given_matrix.py`);
- on Chrome, the size of an image's file, which Chrome gives them at once and
  another world later;
- whether the page has WebMCP tools (`list_tools`, on Chrome).

It costs some time on a large page, more on Firefox, where each read of the
page goes through a wrapper. Measured on one of 30 000 elements: `snapshot`
takes 54 ms on Chrome 158 (40 before) and 108 on Firefox 162 (48),
`find_in_snapshot` 370 (250) and 1070 (390), and a click with `report_changes`
720 (400) and 990 (530); on one of 1500, none takes 140 ms more.

## Input actions

After `click_element`, `hover`, `drag`, `fill_input`, `fill_form` and
`press_key` the server waits for the page to settle before answering: until its DOM
stays unchanged for 50 ms (style changes, often animations, aside) and the
requests the action started finished, at most 1 s, on both browsers. A
response whose body all arrived counts as finished: Chrome never says one
the page does not read finished when it is not to be stored
(`Cache-Control: no-store`), and only its `Content-Length` tells; one of
those sent in chunks, without it, holds the wait to its 1 s on Chrome
(measured on Chrome 158; Firefox 162 settles in about 130 ms). The
browser's own requests are not the action's: its favicon, which it asks
for once a page loaded (Chrome calls it `Other`, with an initiator
`other`; Firefox gives it the destination `image` and no initiator type),
is neither counted nor waited for, though `get_network_logs` lists it
(on Firefox a click right after a navigation counted it in 3 of 8 tries,
and waited 130 to 260 ms for it).
These actions share the instance's mouse and keyboard: sent at once, they
run one after another, in the order they came, each with its own wait.
The server notes that order as it reads the requests, as it runs each
request in a task of its own (#324: ten clicks sent at once reached the
page in a different order on every run, on both browsers; on Chrome 158
and Firefox 162 they now come in order, and `pipelined_matrix.py` sends
clicks and keys mixed); actions on another instance do not wait for
them. An action nothing reacts to costs those 50 ms and keeps its reply; otherwise
the reply adds `The page reacted (the DOM changed, 1 request(s)) and settled
after 134 ms.`, or says the page was still changing after 1 s. A click that
navigates waits for the new page's requests. Use `wait_for` for anything
slower (a timer, a long request). An action that opened tabs (a
`target=_blank` link, `window.open`) says so: `The action opened tab tab-3
(https://…): call switch_tab with its tab_id to act in it.` An instance
tracks at most 16 tabs: one opened beyond that has no tab_id, and the action
says so (close tabs with `close_tab` to make room); the agent's tab stays in
front. One that has a page show a tab already open says so on Chrome: `The
action showed tab tab-2 (https://…), already open: call switch_tab with its
tab_id to act in it.` Chrome 158 brings such a tab to the front when a link or
a form names its window (`target=help`), when `window.open` does, with or
without a URL, and on `focus()`, and tells nobody: so the active tab's page is
asked after each action whether it is still shown, when the instance has other
tabs, and the active tab brought back when it is not (#417: it stayed hidden,
its timers slowed and its frames stopped). On Firefox 162 the page loads there
and the tab stays behind. Neither happens for an active tab that was not in
front (`switch_tab` with `activate: false`). Not covered: a tab shown once the
action answered (by a timer of the page, or by a handler that goes on when
`handle_dialog` closes its dialog), a window used again by a handler that then
opens a dialog (on Chrome the pages of the site answer nothing meanwhile), and
what `evaluate_js` opens or focuses. `front_matrix.py`: 8 ways a page shows a
tab, by a click, a key and an action in the background, and a tab opened
before a dialog; 1.20.2 failed 17 of its 27 cells on Chrome, and 2 on Firefox
(the dialog's, whose tab went unnamed). One during which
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

`press_key` presses the keys of a US keyboard on both browsers: Shift with a
character gives the one printed above it (`A` for `a`, `?` for `/`), in the
page's `key` too when Control is held, and each has its `code` (#402: on
Chrome 158 `Shift+a` typed `a`, and 32 of the 95 characters had no `code`).
The deprecated `keyCode` is each browser's own: 189, 187 and 186 for `-`, `=`
and `;` on Chrome, 173, 61 and 59 on Firefox.

An HTML5 `drag` on Firefox is replayed by script in the document of the
element dragged, a same-origin iframe's too, and through its open shadow
roots, with that window's own event classes and coordinates (#400: in an
iframe the page got its `dragstart` alone, in a shadow root no `dragover`).
When the page cancels the `dragstart` there is no drag, as on Chrome: the
mouse goes on to the target with the button held and is released there, and
the reply says the page cancelled it (#401: it was dropped, and the reply
said the target took it). After a replayed drag the button is released over
the target, a `mouseup` Chrome's page does not see.
The replay needs Firefox's own `dragstart`, which comes some pixels from the
press: the server looks for it once the mouse is 10 px away, however near
the target is (#407: after one move, a tenth of the way, it saw none for a
target less than 45 px away, and nothing was dropped). On Chrome the last
move is sent twice, as an element a drag enters takes it only from the next
move on: one that only the last tenth of the way reached got nothing.

## The checks of make e2e

As many run at once as half the machine's threads, 16 at most (`E2E_JOBS=<n>`
sets how many), beside the smoke; those that measure how long a reply takes run
once the others end. With `E2E_VISIBLE=1` they run one after another, as windows
take each other's focus. The whole of `make e2e` takes 7 minutes on a machine with
32 threads (40 when the smoke ran first and four checks at once). It uses a copy of
the tree and of what was built, so the tree can be edited meanwhile, and writes
what each check says to `target/e2e.log`. A check that fails as a network interface
of the machine comes or goes, as a container's does, runs again, and its line says
so: Chrome gives up every request under way then (`ERR_NETWORK_CHANGED`).
`make regressions` does the same.

The differential checks of
[tests/differential](../tests/differential), where the browser itself is the
oracle (`fuzz_tla.py`: evaluate_js with top-level `await` against the
page's own `eval` of thousands of generated statements; `--sample 0` runs
all of them), and `ws_matrix.py`: a WebSocket of the document, a same- or
cross-origin iframe, a nested iframe, a worker, a popup and, on Chrome, the
service worker, ended by the
page, the server, a dropped connection, a navigation (of its owner or of
the tab), a reload, a removal
or `terminate()`, or refused, unanswered or dropped at the handshake,
must get exactly one close line in `get_network_logs`, none of the current
navigation once the tab left its page (1.21.0 failed 11 on Chrome and 9 on
Firefox, #436), and for each owner
two frames and a close must have the times the page's own clock gave them
(`times`), those of a page left for a slow one none since the new page's
start (`slow-navigation`), and a socket that says nothing its opening
(`idle`), and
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
agent, time zone, locale, network throttling; a window's position and
media) and `set_offline` (a cell a
browser reports to no protocol the server reads, or one it does not apply
what the server sets to, is skipped, saying why), and
`outcome_matrix.py`: a request answered with a status, redirected, aborted
by the page, refused, to an unknown host or an unsafe port, blocked by
CORS, or canceled by the page after its answer (a closed `EventSource`)
must be listed once, saying how it ended, and each kind of request (the
document of an iframe, an `<object>` or an `<embed>`, a script, a
stylesheet, an image, a font, a media file, a fetch, an XHR, a worker, a
shared worker, an `EventSource`, a beacon) with its answer and the type
Chrome names it by, and 15 requests a page redirects as it loads must
each have a final response without its hop's headers (1.13.0 failed it
on Chrome, 4 of 15, #357), and
`wait_text_matrix.py`: a text shown in the page, in an element of an
open shadow root, as a text node of a root, of a nested root, of a root
in a same-origin iframe, slotted, or in an iframe must be seen by
`wait_for`, and one hidden in the page, in a hidden host or in a hidden
element of a root must not be, nor one in a closed `<details>`, in hidden
contents, or in a hidden iframe or `<body>`, and `snapshot` must list the
text exactly then (37 places; 1.20.0 failed 16 of the first 36 on each browser, #408,
#415), and a text or a URL given with a selector
in a frame of another origin must be the page's, not the frame's (18
cells; 1.14.0 failed them all on each browser, #365), and
`deep_message_matrix.py`: a reply, an event or a debugger's frame nested up
to 320 levels of JSON deep must reach the raw tools, and one deeper, or that
Chrome refuses, must fail within 3 s and leave the actor it came from
answering (4 cells on each browser; 1.20.1 failed 3 on Chrome and 4 on
Firefox, #416), and
`form_names_matrix.py`: a page, and a frame of it and two of another origin, whose
forms hold a field named like each property a form has (399 on Chrome 158, 365 on
Firefox 162) must be read by the tools as with fields of any name: what the form holds,
the form itself, one in a closed shadow root, one that is edited and dragged, the images
in one, and one as a value (33 cells; 1.21.4, each cell alone, failed 16 on Chrome and
none on Firefox, #462; 1.20.0 failed on both, #410), and
`document_names_matrix.py`: a page, a frame of it and two of another origin,
with an `<img>`, a `<form>`, an `<object>` or an `<embed>` named like each
property of `document` (an `<iframe>`, like 14 of them), which the browser gives
in the property's place, or with a script that declares each global of the
browser, with a `let` or as a function, must be read by 24 tools, and by nine of
them in each frame of another origin, as the same page without them (182 cells;
314 properties and 1232 globals on Chrome 158, 295 and 989 on Firefox 162; 1.20.3
failed 20 of the 21 it had with `<img>` on Chrome and 19 on Firefox, #426; of the 23
with a `let`, or with a function, 1.21.2 failed 20 on both, #443). `evaluate_js` and
`evaluate_on_call_frame` read there each kind of value of `value_matrix.py`, made
before the page took a name, and `get_console_logs` the causes of an error: 1.21.3
failed those 6 cells on Chrome and 4 on Firefox (#459), and
`exception_matrix.py`: with `pause_on_exceptions` `uncaught` and `all`, each tool, on a
page whose elements throw when they are asked and with a selector that is not valid,
must answer as with `none` and leave nothing paused, three of them also on another
site, after a crash, in a popup, in an isolated tab and in a frame of another origin,
while what a handler, a timer or the agent's code throws, and what an element throws to
them, must pause where it is thrown, and be in the console. An agent that steps in a
getter the server reads must keep its place, and a pause it ends before it is told must
hold nothing back (71 cells; 1.21.3 failed 29 on Chrome 158 and 18 on Firefox 162,
#460). With a breakpoint in what the elements are asked, each tool whose reply comes
with the page paused must say where within 2 s, and a click whether it reached the page
(48 cells; 1.21.4 failed 4 on Chrome and 7 on Firefox, #463), and
`blocked_input_matrix.py`: each input tool on a page that a breakpoint, or an `alert`,
blocks during the call, in a handler of each of 21 events that the tool leads to (the
scroll, the focus, the mouse's arrival, the press, the release, a key...) or in what
the handler left for later, must answer within 3 s and name what blocks the page. Once
it runs again the page must have got the whole of an action told as done and nothing of
one told as not done, no button or key be held, and the next click be one click, also
when the handler is gone through step by step. A click, or an Enter, that leads to
another page must be told as made when something blocks that page as it loads, and answer
within 3 s when its server takes 4, and the page that comes after one left in the middle
of an action must get none of it. A worker, or a frame of another origin, that is paused
must hold no read of the page, and when the page is paused too each must go on in its
turn, also once the tab moved within its page (221 cells on Chrome 158, 211 on Firefox
162; 1.21.4, each cell alone, failed 70 and 54, #463), and
`given_matrix.py`: what only a page's scripts know of an element (a handler set
as a property, a state, a message or a `focus()` that a custom element's class
gives it, one whose getter throws) must be shown by `snapshot`, and used by
`press_key` and `fill_input`, in the page, in a frame of its origin, of another
host and of another port, in an open shadow root and, on Chrome, in a closed one,
also when a dialog that `focus()` opened stopped a call before
(100 cells on Chrome, 85 on Firefox; 1.21.2, which read it in the page, failed 7
and 6 of those it had: the `<label>` of a custom element, and the getter that throws,
which failed the whole snapshot; 1.21.3 failed 7 and 10 of a page with an element that
throws for each thing it is asked, and two with a `shadowRoot` or a `localName` of
their own, #461), and
`route_type_matrix.py`: a `mock_route` narrowed to a kind of request
(`Image`, `Script`, `Fetch` or `XHR`) must fail the loads of that kind
alone, counting each, let another kind fall through to an older route,
and refuse a kind that is not offered; in workers too (a dedicated,
module or shared worker's own script, `importScripts`, a module worker's
import, a worker's `fetch()`), where the loads a browser does not tell
as the kind (Chrome: a worker's own script and a module worker's
imports; Firefox: a shared worker's script) must not be taken, and
`load_matrix.py`: an `init_script` that declares every kind of name must
have run once, before the first script, in each document a tab gets and in
each kind of frame, be replaced and removed, list what it throws at its own
URL and line and be refused, with none of it run, when it does not compile,
and a route's `body_file` must arrive byte for byte, as the file is at each
request, also to 40 at once, and fail one that cannot be read, saying why,
and
`cookie_matrix.py`: a cookie of each kind (set by the page's script, by
a header, with a path, a `Domain`, `Max-Age`, `Secure`, `HttpOnly`,
`SameSite=None`, `Partitioned`) must be listed by `cookies` `get`,
replaced by a `set` (the page then sends only the new value) and gone
after a `delete`, as the page's own requests show, and selected by a
`domain` that is its host, not by a trailing part of its IP address
(1.7.0 failed the Partitioned delete on Chrome, #316, and every `set` on
Firefox, #317; 1.13.0 a part of an IP address, #353), a `set` whose
`expires` has passed must leave none and say so (#390), one whose `expires`
has a fraction be sent until then, and not past the next whole second (3 cells;
1.22.0 failed 2 on Firefox, #465), one with a
`domain` be sent to its subdomains, when it can have some (#391), and from
a tab at another site a `domain` or a `url` must list and delete the
cookie (1.18.0 failed these 20 cells on Firefox), and
`cascade_matrix.py`: each way the cascade orders two declarations
(specificity, a later layer, unlayered rules over a layer, `!important`
in an earlier layer, in a layer over unlayered rules, in a nested or an
anonymous layer, over the `style` attribute and in it, two declarations
in one rule) must leave exactly one not marked `overridden` by
`get_css_styles`: the one whose value the browser computed; and a
shorthand declared with one of its longhands (`margin`, `border`,
`border-color`, `inset`, `gap`, `font`, `place-items`, `columns`,
`border-radius`, and two pairs at once) must be noted as not compared,
asking for the shorthand keeping the longhand and its computed value, and
two properties named alike (`outline`, `outline-offset`), one property or
custom properties not (1.7.0 failed 9 of these 13 cells on each browser,
#318); and an ancestor's rule must be listed at its distance, whichever
ancestors have none (8 cells: gaps, `properties`, a shadow root, a slot,
an iframe; 1.14.0 failed 7 on each browser, #361), and
`tree_matrix.py`: a text, a button and an image without `alt` in each
place of the page's tree (the document, an open shadow root, a nested
one, a slot, a same-origin iframe, a shadow root in one, a nested
iframe, a `visibility: visible` part of a `visibility: hidden` parent, a
page served as XHTML, an iframe showing one or an SVG image, and 100 levels
deep: 1.20.0 failed 11 cells of the XHTML and SVG ones on each browser, #414,
#415, and 2 of the deep one on Chrome)
must be found there by each tool that reads the tree (`wait_for`
by text and by selector, `inspect_dom`, `snapshot`, `find_in_snapshot`,
a click by selector and by ref, `get_css_styles`, `audit_page`,
`get_performance_metrics`, which must also count the page's frames there,
two more for a frame of another origin holding one, and one more for an
`<object>` and for an `<embed>` document), and Chrome's outline must list
them, within 3 s, in a closed shadow root (alone, in another, in an open one,
100 and 300 levels deep; 1.20.0 failed 6 of these 15; in an iframe, a nested
one, one that a closed root holds, a frame of another site and of another port,
and an iframe in each: 1.20.2 failed these 21, #422); the cells of
`audit_page` in an iframe are skipped, as it states it does not
audit them, and on Chrome those of an `<embed>` in a shadow root.
1.6.0 failed three on each browser (`wait_for` on a text node
of a shadow root, #311), 1.9.0 the seven of a frame of another origin on
Chrome (#328), 1.10.0 16 on Chrome and 19 on Firefox (the `<object>` and
`<embed>` documents, #333, and the snapshot of the visible part, #335), and
`sheet_matrix.py`: each way two sheets can hold the same rules (14) must
have every rule `get_css_styles` lists named by the sheet holding it, and
each rule placed where it is written, or not at all when it is written
nowhere (10 more cells: rules a script inserted, deleted or set, in a
`<link>`ed sheet, a group rule, an inline `<style>` and a constructed
sheet; 7 more: `:host`, `::slotted` and `::part` rules, in another root than
the element, #413), each again in a frame of another origin, and 6 places of such a
frame (another host or port, nested, through a same-origin iframe) or in it
(an iframe of its own) must give the element's rules (1.10.0 failed 11 on
Firefox and 1 on Chrome, #332; 1.11.0 3 on Chrome and 10 on Firefox, #336;
1.17.0 the 30 in a frame on Firefox, #379), and
`name_matrix.py`: a button labelled through `aria-labelledby` in 49 ways
(hidden, `aria-hidden` and generated parts, images, fields, a listbox,
titles, open shadow roots and slots), a button and a link named by their
content in 35 (CSS generated text, `attr()` and alt text in it, open
shadow roots, slots, images, hidden parts, `text-transform`) and a field
by its `<label>` in 11 must be named by `snapshot` as the
browser's accessibility tree names it, and listed by `audit_page`'s
`button-name`, `link-name` or `label` exactly when that name is empty
(1.9.0 failed 15 on each browser, #326; 1.10.0 19 on each, #329; 1.20.0
13 on each, for hidden contents, #408), and
`document_matrix.py`: each way a tab gets its document (a load, an error
logged later, another page, a reload, a `pushState`, another site, a
move back or forward to a page the back-forward cache restores or that
is loaded again, twice, with an error logged or thrown in `pageshow`, a
worker, frames, a `clear` before leaving, and a link to a 204 or to a
download, which leave the page shown: 21 ways)
must have `audit_page`'s `errors-in-console` count the errors that
document logged since it was shown, `get_console_logs` list each
message once, whatever its level, and none a `clear` removed, and
`get_network_logs` `current_navigation_only` list the document's request
when it was loaded, and no other page's (1.9.0 failed 5 on each browser,
#327; 1.10.0 3 on Chrome and 1 on Firefox, #330, #331; 1.13.0 the two
links on Firefox, #356), and without it the pages of the last 3
navigations, after those links too (7 ways more; 1.14.0 failed 3 on
Firefox, #358), and
`emulate_matrix.py`: each of 10 `emulate` options given to a tab and to a
second one, of another origin or a popup the first page opened, must
leave the other tab as it was, work on the second, and outlive the
first tab's reset (#306, #351; Chrome's locale and time zone of a popup
are skipped: one per renderer process), and hold after a reload, on
another site, and back and forward between them, and in the tab's frames of
another origin as they come and go (8 options, #411), and a download and an
upload under each network profile must take its latency and their size at its
rate, on Firefox by the whole seconds it gives them in (#366; 1.21.0 failed the
upload of `4g` there, #434), and what a throttled tab asks for after leaving a page,
a frame or a request under way must come as if it had not (#449), and all of it
must hold after each of 21 tools, and three calls of it at once, and
`role_matrix.py`: a `<header>` or `<footer>` in 22 places (the page, each
kind of section, deep in one, an ARIA role, a named region, a shadow root,
a slot) must have the role in `snapshot` that the browser's accessibility
tree gives it (7 places where the browsers disagree are skipped on one),
and a page of articles must list one `banner` and one `contentinfo`, for
`find_in_snapshot` too, and click a button of an article's header by its
ref (1.11.0 failed 13 on Chrome and 12 on Firefox, #338), and
`heading_matrix.py`: 8 pages of headings (`headingoffset`, nested
offsets, `headingreset`, a level above 6, `aria-level`, invalid offsets)
must have `snapshot` give each heading the browser's level (Chrome's
accessibility tree, Firefox's computed level), `audit_page`'s
`heading-order` list exactly the headings that skip one by those levels,
and `lighthouse_report` fail it exactly then (1.11.0 failed 5 on
Firefox, #339), and
`clear_matrix.py`: `get_network_logs` with `clear` and each filter, and
two clears one after the other (26 cells, on a page of two navigations,
scripts, a fetch, a socket it closes, one it leaves open, one that says
nothing and one of the page before), must have
the next call list what the call before it listed less what the clear
returned (1.11.0 failed 7 on each browser, a socket's close returned
with `ws_direction_filter` listed again, #337), and
`dialog_matrix.py`: each input action whose handler opens a dialog
(`click_element` by selector and by point, `hover` likewise, a click on
an element whose hover handler opens it, `press_key`, `fill_input` on a
`<select>`, a date, a field emptied and a text typed, `fill_form` at its
last field and before others, `drag`'s drop), on the tab in front and on
a tab in the background, must answer within 2 s naming the dialog,
succeed when its effect happened and fail saying what was not done, and
leave a background page hidden once the dialog is closed; and a drag and
a long text during which a timer of the page opens a dialog must fail
naming it (Firefox: the drag notes it; on a hidden Firefox page the
drag's timer fires after the drag answered, and that cell is skipped);
an element's capture whose page opens a dialog as it is scrolled, in any of 8
ways, must answer within 2 s and leave the page where it was once the dialog
is closed (16 cells, #423; 1.20.3 failed 14 on Chrome);
`set_offline` and `emulate` on a page that opens one for what they change must
not deny the change, with a frame of another origin (6 cells, #438; 1.21.0
failed 3 on Chrome);
and each dialog of a chain (an alert, a confirm and a prompt, or three
alerts of one text, one opened as the last closes) must be named by the
`handle_dialog` that closes it, with a call between them and without (6
rounds each, 20 when the handler works between two; 1.14.0 failed all 6
chains on Firefox, #363), and
`waits_matrix.py`: each action that waits for the page (`fill_input`,
`fill_form`, `click_element` and `hover` by selector and by point, a `drag`
while an animation runs, `emulate` with a size and with a position, a move
back to a page still loading) must do on a page whose scripts are off, in
such a frame and on a page with a clock of its own what it does on a plain
one, within 4 s (47 cells on Chrome, 37 on Firefox; 1.20.2 failed 26 and 2,
#418), and
`held_matrix.py`: each tool on a tab, or in a frame of another origin, that has
waited for a server for over 10 s must answer within 2 s, naming it or doing
without the page, and leave nothing to run in the page that comes; one called as
the tab leaves must wait for that page once, and act on it, whole (107 cells on
Chrome, 105 on Firefox; 1.21.1 failed 83 and 11, #442; 1.21.2 2 on Chrome, #450,
#451), and
`front_matrix.py`: a link, a form, `window.open` and `focus()` that show
another tab, a new one or one already open, by a click, by a key, in a tab in
the background and before a dialog, must leave the active tab active and in
front and be named in the reply (27 cells, #417; 1.20.2 failed 17 on Chrome
and 2 on Firefox), and
`body_matrix.py`: a POST made on a page, read by its id on the page,
after a navigation on the same site, to another site and after two, must
give its request body, and its response body or, on Chrome after a
navigation, why it is missing; and a response body in each of 14 charsets, or
in none, or of a type that is not text, plain and compressed, its text or its
bytes (62 cells, #435; 1.21.0 failed 8 on Chrome and 38 on Firefox), and
`value_matrix.py`: each kind of value `evaluate_js` can return (plain
objects, arrays, a `Date`, a `Proxy`, class instances, objects with a
`toJSON`, boxed primitives, DOM objects, lists of nodes, arrays and
objects nested 150 and 500 levels deep, a `Map`, a cycle and the values
without a JSON form) must have the `value` the page's own
`JSON.stringify` gives, or be described, with the same reply on both
browsers, from `evaluate_js`, also, with `--pausing`, on a page that pauses on
every exception, which no value may pause (69 kinds; 1.21.3 failed 40 on each
browser, #460), and, with `--paused`, from
`evaluate_on_call_frame` in a frame of a paused page (a revoked `Proxy`
inside an object, an array, a Map or a Set, an Error, a Map, a Set or a
typed array whose own getter throws, and a lone surrogate, returned
alone or inside an object or a Map), and `navigation_matrix.py`: each way a tab gets its document
(a URL, a redirect, a reload, a move back or forward, to another document,
to one the back-forward cache kept, also from before the last 3 navigations, or
within the same one, or from the error page of a navigation that
failed, a page holding an `<object>`) must answer the
status the server gave it, with the note from 400 up, a page that goes on
to another by script, or stops loading, must give the status of the page
the reply names, within 5 s, the other's when it goes on before its `load`, one
that gives itself another URL as it loads, or whose server takes 1.5 s, only
once it has loaded, one that opens a dialog fail naming it (105 cells on Chrome,
103 on Firefox, #425), one that goes on to a page that is not local fail with
`--local`, or be left by the next call when it goes there after the reply (#432),
and a call right after the first's reply, onto
a page that does not load, fail at once, a move or a reload
onto a navigation that fails again must fail as it, and each way of
reaching a page that asks for HTTP authentication (a URL, a reload, a
move back or forward, `open_tab`, `lighthouse_report`) must fail naming it,
while a 401 whose challenges ask for no login (`Bearer`, `Negotiate`) is a
page with its status, a load behind a proxy that asks for credentials must
fail naming the proxy, or succeed once `enable_proxy_auth` has the right
ones (12 cells, #387), in a headless browser a login that a load, a link,
a frame, an image or a `fetch` asked for must hold up none of the loads after
it and end with the 401, also in the pages open while an intercept of the
agent's answered the logins, and credentials in the URL or such an intercept
must log in (16 cells, #393, #409; 1.19.2 failed 7 on Chrome, 1.20.0 2,
1.18.0 8 of the first 10 on Firefox), and
whatever the way `list_tabs` must give the URL the page is at (1.17.0
failed one cell on Firefox, which announces no event for a move back from
a `#fragment` to the page without one, #375), and
`eval_navigation_matrix.py`: each way the code of `evaluate_js` navigates
the page while it awaits (a form's `submit()`, GET and POST, with and
without `timeout_ms`, `location.href`, a reload) must fail saying so and
run once, and a frame's navigation or a `pushState` must not count, and
`console_matrix.py`: each console method, called with and without
arguments, must be listed with the text Chrome's console gives it, or not
at all when it prints nothing, and
`breakpoint_matrix.py`: a breakpoint must be set on the line asked for and
pause there, also after a reload, however a script is on it (an inline
script on a line of its own, on the line of its tag, after an element,
after or before another script, a module, a file, a same- or cross-origin
iframe's, what an `eval` runs, by id or by hash, or loaded later), given the
`url` and the line that `search_scripts` finds it by, and fail, leaving
nothing set, on a line without code (21 cells on Chrome, 18 on Firefox;
1.20.2, whose matches had no `url`, failed 15 and 12, #421), and
`pause_matrix.py`: a page paused in a browser the server did not start must
go on once `close_instance`, `stop_browser`, the server's exit or a kill
leaves it (#389; 1.18.0 failed the first two on Chrome), and when its page
reloads (once, or twice at once), moves or removes a paused frame of another
origin, or moves a paused popup, nothing may stay paused, clicks must reach
the page, and the new document must load, run and pause at its breakpoints
(22 cells, #388; 1.18.0 failed 5 of these on Chrome and 15 on Firefox), and
on Chrome a page that crashed and is loaded again by `reload` (once, twice,
stopping as it loads), `navigate` or a move back must pause as before, within
5 s (5 cells, #420; 1.20.2 failed 4), and with the page paused, or its frame of
another origin, `get_css_styles` must answer in the other one, and in the one
paused too or, on Chrome, name the pause at once, as in a second frame of its
site (2 cells; 1.21.2 took 10 s), and what waits for the page must name the pause:
20 `evaluate_js` sent at once as it pauses, ten times over, each give a value or the
pause within 5 s, `evaluate_js` and `wait_for` on one that was paused already, or
whose frame alone is, say what holds them and no more, and on Chrome
`webmcp_invoke_tool` too (6 cells on Chrome and 5 on Firefox; 1.22.0 failed 4 and 2,
#466), and
`cap_matrix.py`: each log filled past its limit (the console, the requests of a
navigation, the frames of a WebSocket, the connections, the issues, the protocol
events, the scripts, the downloads) must have a reply say how many entries it left
out, until a `clear` told it, and still have what is in use: a page's errors, its HTTP
status, an open socket, the elements of its issues, also on a tab that was open before
the server connected (22 cells on Chrome, 13 on Firefox; 1.22.0 failed 20 and 11,
#467, #468, #469), and
`service_worker_matrix.py`: what a service worker logs must be listed once
and in order in each tab it serves (two or three, in the background, a
popup, whichever has it log, of two scopes, after a new worker took its
place, after one tab cleared its list), in none that is at another site
until it is back, still in those left once the newest closes (by
`close_tab`, by its page), and in a normal tab and in isolated ones only
their own worker's (17 cells, #392), and
`pipelined_matrix.py`: calls sent at once to `emulate`, `set_offline`,
`mock_route`, `remove_route`, `open_tab`, `close_tab` and `cookies` must
each answer and each hold, `close_tab` calls sent at once for one tab
must close it once (one success, the others fail), and clicks and keys
sent at once must each reach the page, and `get_css_styles` calls for five
elements of the page and five of a frame of another origin must each give their
own's, and `pause_on_exceptions` sent as soon as `open_tab` answered must hold
(1.17.0 lost it on Chrome 158 on two new tabs of three), and an `evaluate_js` awaiting past 10 s must get its
value while quick ones sent with it end, and `isolation_matrix.py`: a
normal tab and two isolated ones on one site must each see only their own
cookies, storage of every kind, cached responses and service worker, the
browser must have no context left once the last tab of one closed (by
`close_tab`, by its page, or a popup that outlived its opener) or failed to
open, downloads, mocked routes, logs, the debugger, an init script, an
emulated position, input and captures must work in an isolated tab, and in
a browser the server did not start, `stop_browser`, `close_instance` and
its exit must leave none of them behind, and a server must drive its own
browser, with its debugger, when another program takes the port it was given
(30 cells, #384; 1.19.1 failed the last one on Chrome, 1.19.2 on Firefox,
#394), and `inert_matrix.py`: `snapshot` must list a button
exactly when the browser lets it (and each `<iframe>` it is in) take the
focus, wherever a modal `<dialog>` or `inert` makes it inert (the
document, an open shadow root, a nested one, a slot, a same-origin
iframe, the `<iframe>` itself, the body, the root element, a `selector`
scope), and `disabled_matrix.py`: a button, a field, a `<select>` and a
file input disabled by their own attribute, by a `<fieldset>`, by an outer
one, in its first `<legend>` (enabled) or its second must be `[disabled]`
in `snapshot`, refused by `click_element`, `fill_input` and `upload_file`
and left out of `audit_page`'s target size exactly when the page's own
`:disabled` says so (7 ways; 1.14.0 failed 3 on each browser, #364), and
`leave_matrix.py`: a page with a `beforeunload` handler,
left by `navigate`, `reload`, a `history` move back or forward, or by its
own link, form, `location.href` or `history.back()`, must stop at the
dialog, its reply naming it (Chrome 158 was seen opening the dialog of a
click's `history.back()` after the click answered; not since 1.7.0, in 48
tries), and `handle_dialog` accepting it must name the URL the tab
reached, which `list_tabs` must give; and with `--local` one that ends on
an address that is not local (23 cells, #360; 1.14.0 failed 22 on each
browser) must fail naming it, the tab back on about:blank, and `contrast_matrix.py`: `audit_page` must name as a text's
background the colour of the layer painted under it, wherever that layer
is (an ancestor, a sibling, the shadow root the text is slotted into, a
nested one, the host, the light tree or an outer shadow root under text
in a shadow root, a translucent layer over another), and as its contrast the one
of the pixels shown, whatever fades the text or the layer (17 cells, #445), and
`profile_matrix.py`: `profile_page_performance` must give as the page's the long
tasks its own observer sees and the layouts its scripts forced, each file its size,
and an image the pixels of its file, and keep what it traced of a page that cannot
answer as it ends (36 cells on Chrome, 11 on Firefox; 1.21.2 failed up to 20 and
4, #446, #452 to #455), and
`capture_matrix.py`: a page laid out in each of 16 ways that open it at its
right or its bottom edge (`dir=rtl` on `<html>` or `<body>`, in quirks mode,
not scrollable, snapped, scrolled, at a device pixel ratio of 2, wider than a
capture may be; the vertical writing modes), or seem to, must give the image,
byte for byte, of the page laid out from left to right that looks the same,
whole, and of six elements of it, one in a frame, as png, jpeg and webp, and
an element's must leave the scroll as it was (144 cells, #424; 1.20.3 failed
106 on each browser), and
`snap_matrix.py`: on a page that scrolling snaps, each tool that scrolls to an
element (`capture_screenshot`, `scroll`, `click_element`, `hover`, `drag`, and
`fill_input` in a code editor) must leave the page where it snaps for it, or as
it was after a capture, give that place and act on the element, and leave the
root's style alone, in each of 12 ways to snap (mandatory, by proximity, on both
axes, sideways from right to left, the first screen only, scrolling smoothly, by
an `!important` rule in a layer, by its own style, under a policy, with a
carousel that snaps too, and for an element in a frame, of the page's origin and
of another) (71 cells, #439; 1.21.1 failed 64 on Firefox and none on Chrome; 1.21.2
one on each, #444), and
`frame_point_matrix.py`: `click_element` at a point over a frame of
another origin must reach the frame's button at the point in the frame's
viewport, wherever the frame is (with a border and padding, in a shadow
root, a nested one or slotted, scaled or rotated, under a scaled ancestor,
scrolled, inside a same-origin frame or one of another origin, under a
layer without pointer events), and the top document for a point on its
border, and `click_element`, `hover`, `drag` and `capture_screenshot` by
selector must act on the element named in a frame of the page's origin, of
another and inside another, plain, with a border or padding, scaled,
zoomed, turned, mirrored or skewed (169 cells, #406;
1.20.0 failed 136 on Chrome and 98 on Firefox), and `drag_matrix.py`: an HTML5 drag in each place of the tree (the
document, a shadow root, a nested one, slotted, an iframe, a nested one, a
shadow root in one), which the target takes, does not take, or the page
cancels, must give the page the same events, data and drop point (21 cells,
#400, #401; 1.19.2 failed 17 on Firefox), and so must one onto a target 12
to 60 px away, or 40 px high and up to 700 px away (42 cells, #407; 1.20.0
failed 27 on Firefox and 7 on Chrome), and `key_matrix.py`: each character of a US keyboard, pressed
alone, with Shift and with Control and Shift, must give the page the `key`
and the `code` of the keyboard, and the field the character typed or, for
the shortcut, none (95 characters; 1.19.2 failed 68 on Chrome, #402), and `headers.py`:
credential request, response and cookie headers are hidden and standard
ones shown, by default and in one request's details, and `secrets.py`:
a secret the page writes through its encoders into 34 places a tool reads
(values, errors, the console, the DOM, the snapshot, requests, storage,
the tab's URL) shows in no reply.

## A page that cannot answer

A JavaScript dialog blocks its page. A tool is refused while one is open
on its tab, naming it and `handle_dialog`. One that opens while a tool
runs:

- as a command of the tool is waiting for its answer (a click whose
  handler calls `alert()`): the tool answers at once, noting the dialog
  when its effect happened, failing when it did not (see `click_element`,
  `fill_input`, `drag` above);
- between two commands of the tool (a timer of the page): no event says
  it again. Chrome (measured on Chrome 158, with an `alert` open): it
  answers `Runtime`, `DOM`, `CSS`, `Debugger`, `Emulation`, `Network` and
  most `Page` commands once the dialog is closed. The server sends none of
  them while the tab's dialog is open: the tool fails at once with the
  error it gives when a dialog is open as it starts. What the browser
  process answers itself is still sent (the `Fetch`, `Target`, `Browser`,
  `Storage`, `IO` and `Tracing` commands, the cookies, the tab's history,
  closing the dialog): a mocked request is answered whatever the page
  shows. Firefox (measured on Firefox 162, with an `alert` a timer
  opened): it answers at once; a script runs (`script.evaluate` in 2 ms,
  its change of the title made), and a screenshot is taken: a tool's
  commands after the dialog are sent.

Both browsers drop an input for a page that a dialog, or a pause in the
debugger, blocks, and answer it at once as if it were done (#463: a click was
told as made, and the page got none). So the server sends none to such a page,
and the call fails, saying what was not done and what blocks the page.

Something may also block the page just as an input is on its way (a timer, or what a
handler left for later). On Chrome the page then says what it got: the browser counts
the presses and the releases of each window as it dispatches them
(`performance.eventCounts`), before their handlers run, and not those that a script
makes; of 240 readings on Chrome 158, also of a paused page, all agreed with what its
handlers had noted. What counts is `pointerdown`, `pointerup`, `keydown` and `keyup`, and
`drop` or `dragend` for the release that drops what an HTML5 drag holds: a page that
cancels `pointerdown`, as sliders do, gets no `mousedown` nor `mouseup`. A paused page is
asked at once. One with an open dialog answers once
it closes, and the reply does not wait for that: it goes by the order of Chrome's
messages, which tells it nearly always. With 16 browsers at once, of the inputs that
Chrome answered after it told of an `alert` 63 of 1,392 had reached the page (and all
204,590 that it answered before), and 55 of 2,119 after it told of a pause, while 138
that it answered up to 1.7 ms before a pause had not. Not promised, so: that nothing was
clicked when the reply says so, with a dialog open, of an input that was on its way as it
opened. What goes to the page afterwards is right all the same, as it is asked first,
unless the page adds, removes or reloads a frame meanwhile: the order is all there is then.

Chrome does not count the mouse's moves, a turn of the wheel or the characters that no
key types: of those, the order is all there is, and one on its way as the page pauses may
be told as missed and arrive as it runs again (`hover`, `scroll` with `wheel`). Before
each, in a tab with a breakpoint or that pauses on exceptions, the page runs what the
call led to so far (the scroll of its element into view, its focus), so that what this
pauses is known: 33 ms or so. The order is also all there is for an input that the page
passes to a frame of another origin: a click at a viewport point over it, a key with the
focus in it.

Firefox 162 says that a dialog opened up to 5 ms after it answers an input it dropped,
and from 4.5 ms after one that the page got, which tells nothing, and its counts come a
frame later. Not promised on Firefox: that an input sent just as a timer opens a dialog
is told as dropped.

A page that blocks in the middle of an action (a breakpoint or an `alert` in a
`mousedown` handler) gets the rest as it runs again: the release, and what is left
of a double click. Firefox keeps it for then by itself, and Chrome drops it, so the
server sends it then, unless the page has gone: one by one, asking the page after each,
as it may block again at once (at the next step of the debugger). The rest of a text is
not typed: the fill failed. (On Firefox a tab of it may be, one that comes right after
the keys a timer's pause kept from the page, as a script puts it in.) Nor is the rest of
a drag stopped before its drop: the button goes up where the mouse was, as Chrome took
the next click for the drop, and Firefox gave the page that click twice. An HTML5 drag on
Firefox, which a script replays, is not stopped: it goes on as the page runs again, and
the reply says that whether the target takes the drop is not known yet.

A page that `navigate` or `reload` leaves in the middle of an action gets the rest of it
too on Firefox, and runs on for that, past its breakpoints, for 1 s at most. Firefox 162
gave it to the page that came, from the press on: a click in 14 of 50 navigations from a
page paused in its `mousedown` handler, a key in 16 of 50 and its release in all. On
Chrome the page left runs on too, and no page gets the rest. A page the tab stays on
after all runs on as well, when nothing tells that before: with `history` within the
page, or a URL that is saved or has no content (a 204). To a fragment of it, it stays
paused. `blocked_input_matrix.py` holds both browsers.

A handler can open several dialogs, each as the last one closes:
`handle_dialog` names the one it closed, and waits up to 200 ms for one
when none is known to be open. #363: on Firefox the next dialog was
forgotten as the last closed, when its event was read before the answer to
`handle_dialog`, and the next call closed it saying `"dialog": null`; a call
sent at once was told that no dialog was open.
The reply also names the one open now, as `next_dialog` (#370: it read as if
the page were free). It is looked for until the handler ended, at most 1 s,
and 50 ms more, so closing a page's last dialog takes about 100 ms. That it
ended is asked of the page: Chrome runs no script meanwhile, but Firefox 162
runs one as the handler opens its next dialog, 10 to 70 ms before it
announces the dialog, and 1.20.2 took that for an answer: with a handler that
works for 300 ms between two dialogs, 5 of 72 replies did not name the second.
A promise of the page's settles only once the handler ended there, so one is
awaited instead (240 replies, all naming it, half of them on a loaded
machine), unless the handler stops in the debugger. `dialog_matrix.py` has
that handler, and one in a frame of another origin. Not promised: a dialog
opened later than that, which the next call names.

A dialog that opens while a tool reads the page ends the read at once on
Chrome, naming it, as it ends any command the page must answer. The reads
that go through the page's frames (`snapshot`, `find_in_snapshot`, and any
tool given a selector in a frame of another origin) sent theirs to the tab
itself, and waited 10 to 30 s for a page busy before its dialog, the last
then saying that the frame was not known (Chrome 158). `dialog_matrix.py`
has eleven reads of such a page. Firefox answers the read while the dialog is
open. A tool that goes on after a command the dialog stopped has its next one
refused at once too: `capture_screenshot`, whose first command only tells
whether the page is shown, sent the capture before the server had noted the
dialog, and waited 10 s for it in 15 of 60 captures (1.20.2 on Chrome 158; none
of 260 now). A command sent just after the dialog opened, of which no event tells
it, ends as soon as the server has noted the dialog: the capture of an element
whose page opens one as it scrolls waited 10 s in 9 of 50 tries on a loaded
machine (1.20.3 on Chrome 158; none of 100 now).

Accepting a `beforeunload` completes a move whose call already ended, with
the dialog as its error. With `--local` the accept checks where the tab
ends, as `navigate` and `reload` do, whoever started the move (a call, or
the page's own link): on an address that is not local it fails naming it
and the tab goes back to about:blank, a dialog or a pause of that page
closed first. It waits for the move as long as `navigate` waits for a page
(30 s, not 5 s), as a server that is slow to redirect ends it later; a
move that takes longer still is not checked. #360: the accept named the
remote page and left the tab on it. While the dialog is open the tab is
still on the page being left, though Chrome's history already gives the
entry it goes to (a move back to a remote entry was refused by that,
leaving the dialog open), and Firefox shows about:blank for a moment as a
move to another site changes the tab's process: about:blank counts as the
page reached once it lasts 2 s. `leave_matrix.py`: 24 cells with `--local`
on Chrome 158 and Firefox 162 (five ways to end remote, on a page that
opens dialogs at once, late or in a burst, or pauses; a server that takes
6 s, also for a `history` move no dialog holds; and two that end local).

A page that crashed (Chrome) answers nothing until `reload` or `navigate`
loads the tab again, and Chrome keeps the commands it is sent for the next
one. `Page.reload` is one of them, and has the session that sent it skip every
debugger pause until the document after: a tab reloaded from its own session
no longer paused at its breakpoints, on exceptions or at a `debugger;`, and
sending those settings again did not help (measured on Chrome 158, #420). A
second reload did, and `navigate` never lost them. So a crashed page is
reloaded from a session of its own, detached then, and pauses as before, also
while it loads. `navigate` waited 10 s for the crashed page to have its
requests recorded, which it was already: it takes 0.07 s now
(`pause_matrix.py`). Not covered: a `Page.reload` sent with `send_cdp_command`,
which goes from the tab's own session.

A page whose scripts are off (a CSP `sandbox` or an `<iframe sandbox>` without
`allow-scripts`, a site whose JavaScript the browser blocks,
`Emulation.setScriptExecutionDisabled`) answers, and Chrome runs there what the
server evaluates, but none of its callbacks: no timer, no frame, no listener
(measured on Chrome 158; Firefox 162 runs them). So what a tool waited for in the
page never came, and the call failed after 10 s with nothing done: what a text
field's focus queued (`fill_input`, `fill_form`), two drawn frames before a point
is used (`click_element`, `hover`), a resize or the position read (`emulate`), the
animations before a `drag`, the `load` after a move back. A page with a clock of
its own in place of its timers, as a test's fake one, held the input tools the
same way, and a `drag` on Firefox too. The server counts the time as well now, in
ticks of 100 ms: a wait the page does not end is over at the tick after the time
it is given (#418). `emulate` sets a position there and says that the page reads
none, and a click or a hover in such a frame no longer waits 1 s for a listener
to see the mouse: the frame's `:hover` tells it. `waits_matrix.py`: 10 actions on
5 kinds of page; 1.20.2 failed 26 of its 47 cells on Chrome and 2 of 37 on
Firefox.

A tab on its way to another page, whose server has not answered (a link just
clicked, a form sent), still shows the page it leaves, and Firefox 162 answers
for that one. Chrome 158 holds what is asked of it, by any session, from
`Page.frameStartedNavigating` to `Page.frameNavigated` or
`Page.frameStoppedLoading`, and runs it then: in the page that comes, or in the
one shown when none does (a 204, a download, `window.stop()`). It holds the
`Runtime`, `DOM`, `CSS`, `Emulation`, `Memory` and `Profiler` commands, those of
`Network` that act on the page, and some of `Page` and `Debugger`. What it does in
its browser process answers: input, which the page shown gets, captures, printing,
the history, the cookies, the sources of the scripts. Each command of a tool
waited 10 s for its answer, so a tool took 10 to 40 s, most then failed naming one
of them, and the code of an `evaluate_js` that had failed ran later, in the page
that came (#442).

So a tool asks the page there one thing that does nothing, and the rest once that
is answered: it acts on the page that comes, as it did with a fast server. It
waits up to 10 s from when the tab left, once for the whole call, and 250 ms on a
tab that left before; then what needs the page is refused, unsent, naming the URL,
since when it has not answered, and what to do: `wait_for`, or `reload` or
`navigate`, which end the way at once (a `history` move past the end does not, and
an `init_script` that does not compile says that it did). `press_key` without a
`selector`, `capture_screenshot` of the viewport, `save_pdf`, `cookies`,
`search_scripts`, `get_performance_metrics` and the logs do without it, on the page
still shown; those that wait for the page say where the tab goes.
`get_network_logs` gives no response body then, and says why. What sets how the tab
pauses (`set_breakpoint`, `pause_on_exceptions`) is left with Chrome, and holds in
the page that comes, though not for what that runs as it loads. Not covered: a
command that Chrome gets within some 5 ms of the start of the navigation, which
waits its 10 s.

A frame of another origin with a process of its own does the same for its own
server, as a payment's does for its bank, while the page around it answers:
`snapshot` took 20 s, `pause_on_exceptions` 30 s. What acts in the frame waits, or
is refused, as above; `snapshot` gives the page, says in the frame's place where it
goes, and `wait_for` waits for its next page. Past the first 50 such frames of a
tab the server does not know it, and each command waits its 10 s.
`held_matrix.py`: 38 calls on tabs that have waited for long, 22 on frames, and 47
cases of tabs and frames that have just left (107 cells on Chrome 158, 105 on
Firefox 162; 1.21.1 failed 83, 6 of them only as the `web_storage` it had given up
ran in the page that came, and 11).

Chrome runs what it held as soon as the page that comes has a document, before any
of it is parsed: `snapshot` gave the new URL and no element (#450), and
`evaluate_js` ran without a `document.body` (#451), in some half of the calls sent
right after a click on a link to a slow server. So a tool that comes upon a page
still being parsed waits for the whole of it, up to 1 s from when it came; one that
takes longer is read as far as it got. A page that goes on to another as soon as it
came is waited for with that one, 2 s at most.

A call that fails because the browser did not answer a command in time
(`Command <method> timed out after 10s`, on either protocol) adds what
the server knows of the tab that explains it: a dialog open on it, a
crashed page, a pause in the debugger, a page it is on its way to. It adds
nothing when it knows nothing of the kind: a script that keeps the page
busy looks the same from the server. Since the guard above no call was seen
to end this way with a dialog open: a unit test holds the wording.

## Tabs in the background

An input action with the `tab_id` of a tab in the background acts there
and leaves it in the background: on Chrome, which holds a mouse move for a
page until it draws, the page is shown to itself while the action runs (it
gets `visibilitychange` twice) and drawn by a screencast of 1 by 1 pixel,
then hidden again, once a dialog the action opened is closed; on Firefox
it stays hidden. On Chrome a shown page without the focus (its window
took none yet: a page just loaded in a headless Chrome, or after a dialog
closed) is focused the same way while the action runs, so its `focus`
events come before the input, not between the first keys. A hidden page's timers and frames come at 1 s wake-ups,
so the watch of the page settling reads the page from the server rather
than waiting with the page's own timer: an action there answers about as
fast as in front, 60 to 80 ms when nothing reacts (`background_matrix.py`,
Chrome 158 and Firefox 162: each action on a new tab in the background,
also one `open_tab` opened there, and one after another on a tab 3 s
there, within 800 ms; 1.7.0 took 1 s
for each on Firefox, and on Chrome 1 s for a click, up to 2 s for a hover
and 3.4 s for a drag).

`open_tab` with `background: true` opens a tab behind the one shown
(Chrome `Target.createTarget`, Firefox `browsingContext.create`, each with
`background`) and leaves alone both the tab the tools act on and the one
the browser shows, also when they differ (`switch_tab` with `activate:
false`): the page shown gets no `visibilitychange`, and the new page
loads hidden, which the reply's `active: false` says (#340). It is never
the instance's start tab, which is the one shown. With no tab active (the
last one closed), the new tab is the active one, `active: true`, also
when the active tab closes while it opens (a `close_tab` sent with it),
and it is then brought to the front: Firefox 162 left it hidden, no tab
shown (#342, `pipelined_matrix.py` `background-close-active`). Its
history holds its page alone, as for a tab in front: measured on Chrome
158 and Firefox 162, `history.length` is 1, 'back' finds no page before
it, and an entry the page pushed while it loaded goes back to its first
page. `background_matrix.py` runs each input action on a tab opened so
(`behind/`) and holds these (`open/`), and `pipelined_matrix.py` tabs
opened so at once: on both browsers.

