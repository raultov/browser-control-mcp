#!/usr/bin/env bash
# E2E smoke against real Chrome and Firefox over stdio MCP (`make e2e`).
# Not a quality gate: it needs both browsers. Headless by default, so no
# window opens on the host; E2E_VISIBLE=1 shows them. Linux and macOS only.
set -uo pipefail

cd "$(dirname "$0")/.."

CHROME_PORT="${CHROME_PORT:-9333}"
FIREFOX_PORT="${FIREFOX_PORT:-9444}"
RDP_PORT="${RDP_PORT:-6100}"
export CHROME_PORT FIREFOX_PORT RDP_PORT

# The launched suites pass --headless to the server; the attach suites use
# browsers tests/chrome.sh and tests/firefox.sh start headless too.
if [ "${E2E_VISIBLE:-0}" != 1 ]; then
  export BCM_E2E_ARGS="${BCM_E2E_ARGS:-} --headless"
fi

started=()
cleanup() {
  # Only stop the browsers this script started, never ones already open.
  for script in "${started[@]}"; do
    "$script" stop > /dev/null 2>&1 || true
  done
}
trap cleanup EXIT

ensure_running() {
  local script="$1"
  if ! "$script" status > /dev/null 2>&1; then
    "$script" start || return 1
    started+=("$script")
  fi
}

echo "Building..."
cargo build --quiet || exit 1
cargo test --quiet --no-run --test e2e_mcp || exit 1

ensure_running tests/chrome.sh || exit 1
ensure_running tests/firefox.sh || exit 1

export BCM_E2E_ATTACH_CHROME="--port $CHROME_PORT"
export BCM_E2E_ATTACH_FIREFOX="--browser firefox --firefox-port $FIREFOX_PORT --firefox-rdp-port $RDP_PORT"

output=$(cargo test --quiet --test e2e_mcp -- --ignored --nocapture --test-threads=1 2>&1)
status=$?

# Differential checks on both browsers (launched, headless unless
# E2E_VISIBLE=1): the browser's own `eval` is the oracle for what
# evaluate_js answers with top-level await (fuzz_tla.py), every owner of a
# WebSocket against every way it ends must give one close line, none among
# the current navigation's once the tab left its page, and its
# frames the times of the page's clock (ws_matrix.py), every per-tab feature (console, uncaught errors, also
# from an imported script, thrown values, a burst of one error, a
# rejection with reason null, messages while a page loads after a site change, requests, redirects, mocked and
# aborted routes, and the tab's emulation and offline switch) must work in
# every kind of target a tab has, listed once (target_matrix.py), every
# way a request ends must be listed once, saying how, and a redirected
# request's final response without its hop's headers (outcome_matrix.py),
# a request still listed must give its bodies by its id after the tab
# navigated, or say why not, and a response's text in its charset
# (body_matrix.py),
# every kind of value evaluate_js returns must have the JSON form the page's
# own JSON.stringify gives, or be described (value_matrix.py), and so must
# what evaluate_on_call_frame returns in a paused frame (--paused),
# every way a tab gets its document must answer the status the server
# gave it, or fail naming the page or the proxy that asks for a login, and
# one asked for hold up no later load (navigation_matrix.py), each way evaluate_js's code navigates
# the page while it awaits must say so and run once
# (eval_navigation_matrix.py), a debugger step that leaves the outermost
# frame must leave nothing armed, and one with somewhere to stop must stop
# there (step_matrix.py), a page paused when the server leaves its browser
# must go on, a pause end with the frame its page reloads or removes, and a
# crashed page loaded again pause as before
# (pause_matrix.py), what a service worker logs must be listed in
# each tab it serves and in no other (service_worker_matrix.py), a
# breakpoint must bind on the line asked for, by the url and line
# search_scripts gives, however a script is on it, and pause there, or fail
# when the line has no code (breakpoint_matrix.py),
# every console method, with and without arguments, must be listed with
# Chrome's text or not at all (console_matrix.py),
# calls sent at once against a tab's state must each hold, and input
# actions sent at once must each act (pipelined_matrix.py), an isolated tab
# must keep its cookies, storage and cache to itself, work as any other and
# leave nothing behind (isolation_matrix.py), snapshot must
# list a button exactly when the browser lets it take the focus, wherever
# a modal dialog or `inert` makes it inert (inert_matrix.py), a control its
# own attribute or a fieldset disables must be disabled for each tool that
# looks at it (disabled_matrix.py), audit_page
# must name as a text's background the layer painted under it, wherever
# that layer is (contrast_matrix.py), a point click over a frame of
# another origin must reach the frame at the point in its viewport, wherever
# the frame is (frame_point_matrix.py), a page that opens at its right or its
# bottom edge must give the captures of the same page laid out from left to
# right (capture_matrix.py), a tool that scrolls to an element of a page that
# snaps must act on it and leave the page where it says (snap_matrix.py),
# accepting the beforeunload of a page left in any way must name the URL
# reached, and with --local fail when it is not local (leave_matrix.py),
# each input action on a tab in the background
# must act and answer within 2 s, and within 600 ms one after another on a
# tab 3 s there, the page left hidden, and open_tab in the background must
# leave the active and the shown tab as they were (background_matrix.py),
# each input action whose handler opens a dialog, in front and in the
# background, must answer within 2 s naming it, succeed when its effect
# happened and fail saying what was not done, and a page that opens one as
# an element's capture scrolls it be put back, or for what set_offline and
# emulate change have the change (dialog_matrix.py),
# each action that waits for the page must do its work within 4 s on one
# whose scripts are off, or that has a clock of its own (waits_matrix.py),
# each tool on a tab, or in a frame of another origin, that waits for a server
# must wait for its page once, then say where it goes or do without the page,
# and leave nothing to run in the page that comes (held_matrix.py),
# a tab a page shows during an action, a new one or one already open, must be
# named and leave the active tab in front (front_matrix.py),
# get_network_logs clear must remove what it returns and nothing else,
# whatever the filters (clear_matrix.py),
# a mock_route narrowed to a kind of request must take that kind alone
# (route_type_matrix.py), an init_script must run once, first, in each
# document and frame of its tab, and a route's body_file arrive byte for
# byte, as the file is then (load_matrix.py), cookies must list, replace and delete each kind
# of cookie as the page's own requests show, and select it by its domain,
# not by a part of an IP address, from another site too, and set one for a domain and its
# subdomains, or none when it has expired (cookie_matrix.py),
# wait_for must see, and snapshot list, a shown text wherever it is, and no
# hidden one (wait_text_matrix.py), a form's fields named like its
# properties must change no reply (form_names_matrix.py), nor an element
# named like a property of the document (document_names_matrix.py), the raw tools
# must give a reply or an event nested deep, or say at once that they
# cannot (deep_message_matrix.py),
# get_css_styles must leave unmarked the declaration whose value the
# browser computed, however the cascade orders it (cascade_matrix.py),
# and name each rule's sheet, however two sheets share rules, and place it
# where it is written, or nowhere for a rule a script made (sheet_matrix.py),
# each tool that reads the page's tree must find an element wherever it is
# in it (tree_matrix.py), snapshot and audit_page must name a button, a
# link or a field, by aria-labelledby, its content or its label, as the
# browser's accessibility tree does (name_matrix.py), and give a header
# or a footer its role there (role_matrix.py), and a heading its level,
# which heading-order compares (heading_matrix.py), audit_page's
# errors-in-console must count the
# errors the document a tab gets in each way logged since it was shown,
# get_console_logs list each once, and get_network_logs
# current_navigation_only that document's requests, and without it the last 3
# navigations' (document_matrix.py), each tab
# must keep its own emulation, another origin's or a page's popup, and
# hold it as it moves (emulate_matrix.py),
# an HTML5 drag must give the page the same events wherever it is in the
# tree, taken, not taken or cancelled (drag_matrix.py),
# each key of a US keyboard that types must give the page its key and code,
# with Shift the shifted one (key_matrix.py),
# credential headers sent and answered must be hidden
# and standard ones shown (headers.py), and a secret the page writes
# through its encoders must show in no reply (secrets.py). One PASS or FAIL
# line each.
# Each check launches browsers of its own and mostly waits for them, so
# E2E_JOBS of them (4) run at once; those that measure how long a reply
# takes run alone, or with others that only wait for a server, and all of them
# do when shown, as windows take each other's focus.
checks=(
  "fuzz_tla.py:top-level await"
  "ws_matrix.py:WebSocket closes"
  "target_matrix.py --part 1/3:target matrix 1/3"
  "target_matrix.py --part 2/3:target matrix 2/3"
  "target_matrix.py --part 3/3:target matrix 3/3"
  "outcome_matrix.py:request outcomes"
  "body_matrix.py:request and response bodies"
  "value_matrix.py:evaluated values"
  "value_matrix.py --paused:values in a paused frame"
  "eval_navigation_matrix.py:navigation while evaluating"
  "step_matrix.py:debugger steps"
  "pause_matrix.py:ended pauses"
  "service_worker_matrix.py:service workers' console"
  "breakpoint_matrix.py:breakpoint places"
  "console_matrix.py:console calls"
  "pipelined_matrix.py:calls sent at once"
  "isolation_matrix.py:isolated tabs"
  "inert_matrix.py:inert content"
  "disabled_matrix.py:disabled controls"
  "contrast_matrix.py:contrast backgrounds"
  "frame_point_matrix.py:point clicks in frames"
  "capture_matrix.py:captures of right-to-left pages"
  "snap_matrix.py:elements of pages that snap"
  "leave_matrix.py:leaving a beforeunload page"
  "cascade_matrix.py:cascade order"
  "clear_matrix.py:get_network_logs clear"
  "sheet_matrix.py:rules' stylesheets"
  "tree_matrix.py:places of the tree"
  "name_matrix.py:accessible names"
  "role_matrix.py:header and footer roles"
  "heading_matrix.py:heading levels"
  "document_matrix.py:current document's errors"
  "emulate_matrix.py:emulation per tab"
  "wait_text_matrix.py:shown and hidden text"
  "form_names_matrix.py:fields named as properties"
  "document_names_matrix.py:elements named as properties"
  "deep_message_matrix.py:deeply nested messages"
  "route_type_matrix.py:typed routes"
  "load_matrix.py:prepared loads"
  "cookie_matrix.py:cookie kinds"
  "drag_matrix.py:HTML5 drags"
  "key_matrix.py:typing keys"
  "headers.py:header redaction"
  "secrets.py:secret masking"
  "front_matrix.py:the tab in front"
)
timed=(
  "navigation_matrix.py:navigation status"
  "background_matrix.py:input on a background tab"
  "dialog_matrix.py:input opening a dialog"
  "waits_matrix.py:pages that settle no wait"
)
waiting=(
  "held_matrix.py --only new/:tabs just gone to a page"
  "held_matrix.py --only old/:tabs on their way to a page"
  "held_matrix.py --only frame/:frames on their way to a page"
)
visible=()
jobs="${E2E_JOBS:-4}"
if [ "${E2E_VISIBLE:-0}" = 1 ]; then
  visible=(--visible)
  jobs=1
fi
differential() {
  output+=$'\n'$(python3 -I tests/differential/run.py ${visible[@]+"${visible[@]}"} --jobs "$@") || status=1
}
differential "$jobs" "${checks[@]}"
differential 1 "${timed[@]}"
differential "$jobs" "${waiting[@]}"

echo
echo "Summary:"
# A failed step keeps the text it got (the indented line after it), so an
# intermittent failure can be diagnosed from one run (ISSUE-94).
awk '/^(PASS|FAIL|SKIP) / { print; failed = /^FAIL / ; next } failed && /^      / { print; failed = 0; next } { failed = 0 }' <<< "$output"
pass=$(grep -cE '^PASS ' <<< "$output")
fail=$(grep -cE '^FAIL ' <<< "$output")
skip=$(grep -cE '^SKIP ' <<< "$output")
echo "PASS $pass, FAIL $fail, SKIP $skip"

if [ "$status" -ne 0 ] || [ "$fail" -ne 0 ]; then
  grep -E 'panicked|failed steps' <<< "$output"
  exit 1
fi
