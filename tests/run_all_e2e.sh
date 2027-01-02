#!/usr/bin/env bash
# E2E smoke against real Chrome and Firefox over stdio MCP (`make e2e`).
# Not a quality gate: it needs both browsers. Headless by default, so no
# window opens on the host; E2E_VISIBLE=1 shows them. Linux and macOS only.
set -uo pipefail
# In braces, so that bash reads all of it before it runs it: it reads a script
# as it goes, and an edit made meanwhile broke the run at its end.
{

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
copy=""
# The processes under the process `$1`.
under() {
  local child
  for child in $(pgrep -P "$1"); do
    echo "$child"
    under "$child"
  done
}
cleanup() {
  # What an interrupted run left going, on a copy that goes now.
  kill $(under $$) 2> /dev/null || true
  # Only stop the browsers this script started, never ones already open.
  for script in ${started[@]+"${started[@]}"}; do
    "$script" stop > /dev/null 2>&1 || true
  done
  [ -z "$copy" ] || rm -rf "$copy"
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
# Without colours, which would be in the path read from it.
built=$(CARGO_TERM_COLOR=never cargo test --no-run --test e2e_mcp 2>&1) || { echo "$built"; exit 1; }
smoke=$(sed -n 's/.*Executable .*(\(.*\))$/\1/p' <<< "$built")

ensure_running tests/chrome.sh || exit 1
ensure_running tests/firefox.sh || exit 1

# The run uses a copy of the checks and of what was built, so the working
# tree can be edited and built while it goes on.
copy=$(mktemp -d "$PWD/target/e2e.XXXXXX") || exit 1
mkdir -p "$copy/target/debug"
cp target/debug/browser-control-mcp "$copy/target/debug/" || exit 1
cp "$smoke" "$copy/smoke" || exit 1
cp -R tests README.md Cargo.toml "$copy/" || exit 1

export BCM_E2E_ATTACH_CHROME="--port $CHROME_PORT"
export BCM_E2E_ATTACH_FIREFOX="--browser firefox --firefox-port $FIREFOX_PORT --firefox-rdp-port $RDP_PORT"

# What each step says, as it goes; the summary comes at the end.
log=$PWD/target/e2e.log
: > "$log"
echo "Running (the output goes to $log)..."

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
# what evaluate_on_call_frame returns in a paused frame (--paused) and evaluate_js
# in a page that pauses on exceptions, which no read may pause (--pausing), nor any
# tool, as the page's own code and the agent's must (exception_matrix.py),
# an input tool whose page a breakpoint or a dialog blocks at any moment of the
# call must say so, and whether the page got the input, which gets the rest of it
# as it runs again (blocked_input_matrix.py),
# every way a tab gets its document must answer the status the server
# gave it, or fail naming the page or the proxy that asks for a login, and
# one asked for hold up no later load (navigation_matrix.py), each way evaluate_js's code navigates
# the page while it awaits must say so and run once
# (eval_navigation_matrix.py), a debugger step that leaves the outermost
# frame must leave nothing armed, and one with somewhere to stop must stop
# there (step_matrix.py), a page paused when the server leaves its browser
# must go on, a pause end with the frame its page reloads or removes, a
# crashed page loaded again pause as before, get_css_styles read what is
# not paused, and what waits for a paused page name the pause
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
# that layer is, and the contrast of what shows of both, however faded
# (contrast_matrix.py), profile_page_performance must count the page's own work,
# of all that Chrome traces (profile_matrix.py), a point click over a frame of
# another origin must reach the frame at the point in its viewport, wherever
# the frame is (frame_point_matrix.py), a page that opens at its right or its
# bottom edge must give the captures of the same page laid out from left to
# right (capture_matrix.py), a tool that scrolls to an element of a page that
# snaps must act on it and leave the page where it says (snap_matrix.py),
# accepting the beforeunload of a page left in any way must name the URL
# reached, and with --local fail when it is not local (leave_matrix.py),
# each input action on a tab in the background
# must act and answer within 2 s, and within 800 ms one after another on a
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
# must wait for its page once, whole, then say where it goes or do without the page,
# and leave nothing to run in the page that comes (held_matrix.py),
# a tab a page shows during an action, a new one or one already open, must be
# named and leave the active tab in front (front_matrix.py),
# get_network_logs clear must remove what it returns and nothing else,
# whatever the filters (clear_matrix.py), a reply that lists a full log must
# say how much it left out, and what is in use must still be there
# (cap_matrix.py),
# a mock_route narrowed to a kind of request must take that kind alone
# (route_type_matrix.py), an init_script must run once, first, in each
# document and frame of its tab, and a route's body_file arrive byte for
# byte, as the file is then (load_matrix.py), cookies must list, replace and delete each kind
# of cookie as the page's own requests show, and select it by its domain,
# not by a part of an IP address, from another site too, and set one for a domain and its
# subdomains, kept until it expires, or none when it has (cookie_matrix.py),
# wait_for must see, and snapshot list, a shown text wherever it is, and no
# hidden one (wait_text_matrix.py), a form's fields named like its
# properties must change no reply (form_names_matrix.py), nor an element
# named like a property of the document or a script that takes a name of the
# browser's (document_names_matrix.py), what only the page's scripts know of an
# element must be shown, and its own focus() used (given_matrix.py), the raw tools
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
# hold it as it moves, and what it left loading hold up nothing (emulate_matrix.py),
# an HTML5 drag must give the page the same events wherever it is in the
# tree, taken, not taken or cancelled (drag_matrix.py),
# each key of a US keyboard that types must give the page its key and code,
# with Shift the shifted one (key_matrix.py),
# credential headers sent and answered must be hidden
# and standard ones shown (headers.py), and a secret the page writes
# through its encoders must show in no reply (secrets.py). One PASS or FAIL
# line each.
# Each check launches browsers of its own and mostly waits for them, so
# many run at once: half the machine's threads, 16 at most, or E2E_JOBS, and
# the tests of the smoke beside them. Those that measure how long a reply
# takes run once the others end. When shown they all run one after another, as
# windows take each other's focus. The longest go first, as the last to start
# decides when a run ends.
checks=(
  "emulate_matrix.py --part 1/3 # emulation per tab 1/3"
  "emulate_matrix.py --part 2/3 # emulation per tab 2/3"
  "emulate_matrix.py --part 3/3 # emulation per tab 3/3"
  "held_matrix.py --only new/ --part 1/3 # tabs just gone to a page 1/3"
  "held_matrix.py --only new/ --part 2/3 # tabs just gone to a page 2/3"
  "held_matrix.py --only new/ --part 3/3 # tabs just gone to a page 3/3"
  "held_matrix.py --only old/ # tabs on their way to a page"
  "held_matrix.py --only frame/ # frames on their way to a page"
  "ws_matrix.py # WebSocket closes"
  "blocked_input_matrix.py --part 1/3 # input to a blocked page 1/3"
  "blocked_input_matrix.py --part 2/3 # input to a blocked page 2/3"
  "blocked_input_matrix.py --part 3/3 # input to a blocked page 3/3"
  "pause_matrix.py # ended pauses"
  "frame_point_matrix.py # point clicks in frames"
  "document_names_matrix.py # a page's own names"
  "exception_matrix.py # what an exception pauses"
  "target_matrix.py --part 1/3 # target matrix 1/3"
  "target_matrix.py --part 2/3 # target matrix 2/3"
  "target_matrix.py --part 3/3 # target matrix 3/3"
  "profile_matrix.py # the profiled page's own work"
  "snap_matrix.py # elements of pages that snap"
  "isolation_matrix.py # isolated tabs"
  "leave_matrix.py # leaving a beforeunload page"
  "breakpoint_matrix.py # breakpoint places"
  "wait_text_matrix.py # shown and hidden text"
  "fuzz_tla.py # top-level await"
  "capture_matrix.py # captures of right-to-left pages"
  "drag_matrix.py # HTML5 drags"
  "outcome_matrix.py # request outcomes"
  "step_matrix.py # debugger steps"
  "load_matrix.py # prepared loads"
  "eval_navigation_matrix.py # navigation while evaluating"
  "pipelined_matrix.py # calls sent at once"
  "clear_matrix.py # get_network_logs clear"
  "cap_matrix.py # full logs"
  "document_matrix.py # current document's errors"
  "key_matrix.py # typing keys"
  "service_worker_matrix.py # service workers' console"
  "heading_matrix.py # heading levels"
  "cookie_matrix.py # cookie kinds"
  "front_matrix.py # the tab in front"
  "disabled_matrix.py # disabled controls"
  "name_matrix.py # accessible names"
  "form_names_matrix.py # fields named as properties"
  "body_matrix.py # request and response bodies"
  "tree_matrix.py # places of the tree"
  "sheet_matrix.py # rules' stylesheets"
  "role_matrix.py # header and footer roles"
  "route_type_matrix.py # typed routes"
  "cascade_matrix.py # cascade order"
  "console_matrix.py # console calls"
  "inert_matrix.py # inert content"
  "contrast_matrix.py # contrast backgrounds"
  "deep_message_matrix.py # deeply nested messages"
  "value_matrix.py # evaluated values"
  "value_matrix.py --paused # values in a paused frame"
  "value_matrix.py --pausing # values where exceptions pause"
  "given_matrix.py # what the page's scripts give"
  "headers.py # header redaction"
  "secrets.py # secret masking"
)
timed=(
  "navigation_matrix.py --part 1/4 # navigation status 1/4"
  "navigation_matrix.py --part 2/4 # navigation status 2/4"
  "navigation_matrix.py --part 3/4 # navigation status 3/4"
  "navigation_matrix.py --part 4/4 # navigation status 4/4"
  "dialog_matrix.py # input opening a dialog"
  "waits_matrix.py # pages that settle no wait"
  "background_matrix.py # input on a background tab"
)
options=()
[ -z "${E2E_JOBS:-}" ] || options=(--jobs "$E2E_JOBS")
[ "${E2E_VISIBLE:-0}" != 1 ] || options=(--visible --jobs 1)
status=0
smoke() {
  BCM_E2E_BIN="$copy/target/debug/browser-control-mcp" "$copy/smoke" --ignored --nocapture "$@" >> "$log" 2>&1
}
differential() {
  python3 -I "$copy/tests/differential/run.py" ${options[@]+"${options[@]}"} "$@" >> "$log" 2>&1 || status=1
}
if [ "${E2E_VISIBLE:-0}" = 1 ]; then
  smoke --test-threads=1 || status=1
  differential "${checks[@]}"
else
  smoke &
  differential "${checks[@]}"
  wait $! || status=1
fi
differential "${timed[@]}"

echo
echo "Summary:"
# A failed step keeps the text it got (the indented line after it), so an
# intermittent failure can be diagnosed from one run (ISSUE-94).
awk '/^(PASS|FAIL|SKIP) / { print; failed = /^FAIL / ; next } failed && /^      / { print; failed = 0; next } { failed = 0 }' "$log"
pass=$(grep -cE '^PASS ' "$log")
fail=$(grep -cE '^FAIL ' "$log")
skip=$(grep -cE '^SKIP ' "$log")
echo "PASS $pass, FAIL $fail, SKIP $skip"

if [ "$status" -ne 0 ] || [ "$fail" -ne 0 ]; then
  grep -E 'panicked|failed steps' "$log"
  exit 1
fi
exit 0
}
