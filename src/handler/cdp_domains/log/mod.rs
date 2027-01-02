//! A tab's console buffer: what the page, its frames and its workers
//! logged, and the errors nothing caught. Browsers report one message over
//! several feeds (a CDP session per target; on Firefox, BiDi and the
//! debugger port's watcher), and the buffer holds three rules for them, so
//! `get_console_logs` reads the same whatever the feeds do:
//!
//! 1. **Once.** A message is listed from the feed of the target that
//!    logged it. What another feed says of it is a copy, told by what the
//!    browser states (never by its text alone) and dropped or merged: the
//!    tab's `Log` copy of a watched worker's message names the worker
//!    ([`LogState::is_watched_worker_copy`]); a worker's relay of an error
//!    one of its workers threw carries no thrown value ([`is_relayed`]);
//!    Firefox's two copies of a page error carry the same millisecond and
//!    first line, and are paired oldest first, each once
//!    ([`LogState::push_deduplicated`]); a page restored from the
//!    back-forward cache reports again what it logged, with its first
//!    stamp, level and first line ([`LogState::reported`]).
//! 2. **In order.** The buffer is sorted by the browser's timestamp,
//!    whatever order the feeds deliver in ([`LogState::place`]).
//! 3. **As thrown.** An uncaught error's text is the thrown value printed
//!    as the console prints any value ([`arg_text`]).

pub(crate) mod format;
pub mod get_console_logs;

use crate::handler::MAX_CONSOLE_MESSAGES;
use crate::util::json::{opt_string, str_field, string_or_empty};
use cdp_browser_lite::WsResponse;
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::Arc;
use tokio::sync::Mutex;

#[derive(Clone, Debug, Default, ::serde::Serialize, ::serde::Deserialize)]
pub struct ConsoleMessage {
    pub source: String,
    pub level: String,
    pub text: String,
    pub timestamp: f64,
    pub url: Option<String>,
    pub line_number: Option<i64>,
    /// Which feed reported it (for de-duplication; not part of the reply).
    #[serde(skip)]
    pub(crate) channel: Channel,
    /// The global that logged it, when the feed names it (Firefox: a BiDi
    /// realm, a watcher window id): a cross-site navigation tells the old
    /// document's late messages from the new one's first ones by it (#206).
    #[serde(skip)]
    pub(crate) document: Option<String>,
    /// Whether it reports an error the page's code threw that nothing
    /// caught (an uncaught exception, an unhandled rejection), as the feed
    /// says it: counted for the input actions that ran meanwhile (#210).
    #[serde(skip)]
    pub(crate) uncaught: bool,
    /// How many top-level documents the tab had shown when its first copy
    /// was kept: on Chrome, which reports a document shown (its contexts
    /// cleared, or its commit) before its messages, what tells the current
    /// document's messages from those of the documents before it (see
    /// [`LogState::of_current_document`], #323, #327).
    #[serde(skip)]
    pub(crate) commit: u64,
    /// The kind of target that logged it, when not the tab's page, its
    /// frames or dedicated workers: `service_worker` (Chrome, #211); its
    /// line says so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_type: Option<String>,
}

impl ConsoleMessage {
    /// Whether it is an error, by its level in either browser.
    pub(crate) fn is_error(&self) -> bool {
        self.level.eq_ignore_ascii_case("error")
    }
}

/// How many messages of each level ([`canonical_level`]) a full console left out
/// for newer ones.
#[derive(Clone, Debug, Default, PartialEq)]
struct LeftOut(std::collections::BTreeMap<String, u64>);

impl LeftOut {
    /// Counts `message`.
    fn add(&mut self, message: &ConsoleMessage) {
        *self.0.entry(canonical_level(&message.level)).or_default() += 1;
    }

    /// How many of `level`, or of every one without it.
    fn of(&self, level: Option<&str>) -> u64 {
        let counts = self.0.iter();
        let wanted = counts.filter(|(kept, _)| level.is_none_or(|level| level == *kept));
        wanted.map(|(_, count)| count).sum()
    }

    /// Forgets those of `level`, or every one: a `clear` told them.
    fn told(&mut self, level: Option<&str>) {
        self.0
            .retain(|kept, _| level.is_some_and(|level| level != kept));
    }
}

/// The feed a console message came from. Firefox reports some messages
/// on both: BiDi `log.entryAdded` and the RDP watcher.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Channel {
    /// The browser's main protocol (CDP, or BiDi on Firefox).
    #[default]
    Primary,
    /// Firefox's RDP watcher resources.
    Watcher,
    /// Both of Firefox's feeds: its two copies, merged. It pairs with no
    /// further copy.
    Both,
    /// A feed that no other reports the message on: a Firefox worker's own
    /// target (#213). It pairs with no copy.
    Sole,
}

impl Channel {
    /// The feed whose copy of a message of this one is still awaited;
    /// none once both came.
    fn other(self) -> Option<Self> {
        match self {
            Self::Primary => Some(Self::Watcher),
            Self::Watcher => Some(Self::Primary),
            Self::Both | Self::Sole => None,
        }
    }
}

/// Whether two copies of one message from Firefox's two feeds can be
/// stamped `a` and `b` (ms since the epoch): both read the stamp of the
/// one error Firefox recorded, the watcher with its microseconds and BiDi
/// cut to the millisecond (measured on Firefox 160, 700 pairs: page and
/// worker errors, rejections, rejected cookies, CORS and CSP reports, all
/// in the same millisecond). Messages with the same text stamped in
/// different milliseconds are two, and stay so (#218: a tolerance of 1 ms
/// paired an error with its neighbour's copy; one of 2 s could drop one).
fn same_instant(a: f64, b: f64) -> bool {
    a > 0.0 && a.floor().to_bits() == b.floor().to_bits()
}

/// Where in `messages` the copy of `msg` Firefox's other feed pushed first
/// is, if any still waits for it: the oldest message of that feed with its
/// stamp (see [`same_instant`]) and first line. Each feed delivers in
/// order, so the oldest copy waiting is this message's: of errors thrown in
/// one millisecond, the newest was taken, which listed them newest first
/// (#218). `messages` is sorted, so the search ends at the first older
/// message, however many came since (a lookback of 64 messages listed
/// twice an error whose first copy was further back).
fn twin_in(messages: &VecDeque<ConsoleMessage>, msg: &ConsoleMessage) -> Option<usize> {
    let other = msg.channel.other()?;
    let older =
        |m: &ConsoleMessage| m.timestamp > 0.0 && m.timestamp.floor() < msg.timestamp.floor();
    let recent = messages.iter().enumerate().rev();
    recent
        .take_while(|(_, m)| !older(m))
        .filter(|(_, m)| {
            m.channel == other
                && same_instant(m.timestamp, msg.timestamp)
                && twin_key(&m.text) == twin_key(&msg.text)
        })
        .last()
        .map(|(at, _)| at)
}

/// Puts `msg` in `messages` where its timestamp says, after the messages
/// stamped the same, and says where: the feeds of a tab (a session per
/// frame and worker; Firefox's two connections) deliver in an order of
/// their own, and the buffers are read oldest first. A message without a
/// stamp goes last, and none is put before it.
fn insert_in_order(messages: &mut VecDeque<ConsoleMessage>, msg: ConsoleMessage) -> usize {
    let later = |m: &ConsoleMessage| m.timestamp > msg.timestamp;
    let after = match msg.timestamp > 0.0 {
        true => messages.iter().rev().take_while(|m| later(m)).count(),
        false => 0,
    };
    let at = messages.len() - after;
    messages.insert(at, msg);
    at
}

/// `first` and `msg`, two feeds' copies of one message, kept once (as the
/// watcher gives it: its labels and stack say more), uncaught when either
/// says so, and pairing with no later copy.
fn merged(first: ConsoleMessage, msg: ConsoleMessage) -> ConsoleMessage {
    let uncaught = msg.uncaught || first.uncaught;
    let commit = first.commit;
    let kept = match msg.channel {
        Channel::Watcher => msg,
        _ => first,
    };
    ConsoleMessage {
        uncaught,
        commit,
        channel: Channel::Both,
        ..kept
    }
}

/// Most first copies [`LogState::awaited`] keeps: as many as the console
/// and the issues keep together.
const MAX_AWAITED: usize = MAX_CONSOLE_MESSAGES + crate::handler::issues::MAX_ISSUES;

/// A message's level and first line ([`twin_key`]), hashed: with its
/// stamp, what [`LogState::reported`] keeps of it.
fn report_key(msg: &ConsoleMessage) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::hash::DefaultHasher::new();
    (msg.level.as_str(), twin_key(&msg.text)).hash(&mut hasher);
    hasher.finish()
}

/// Most characters kept of a console message's text: a page can log
/// megabytes, which `get_console_logs` would return whole.
const CONSOLE_TEXT_MAX: usize = 10_000;

/// `msg` with its text within [`CONSOLE_TEXT_MAX`].
fn bounded(mut msg: ConsoleMessage) -> ConsoleMessage {
    msg.text = crate::util::text::capped(&msg.text, CONSOLE_TEXT_MAX);
    msg
}

/// What tells the messages of a tab's current top-level document from
/// those of the documents before it, which the buffer keeps across
/// same-site navigations and reloads (see
/// [`LogState::of_current_document`]). Of the one a navigation goes to, too,
/// whose first messages may come before its commit ([`Started::document`]).
#[derive(Default)]
struct CurrentDocument {
    /// The top-level documents the tab showed so far (see
    /// [`ConsoleMessage::commit`]).
    commits: u64,
    /// When its navigation started (ms since the epoch), when the browser
    /// says (Firefox, whose two feeds can deliver the new page's first
    /// messages before the commit).
    since: Option<f64>,
    /// The documents (see [`ConsoleMessage::document`]) of the document
    /// before it that logged before `since`: their later messages are not
    /// the current document's.
    earlier: std::collections::HashSet<String>,
    /// Its messages the full console left out.
    left_out: LeftOut,
}

/// A navigation Firefox started in a tab.
struct Started {
    /// Its id.
    navigation: String,
    /// When it started (ms since the epoch).
    at: f64,
    /// The URL it goes to.
    url: String,
    /// The document it may show.
    document: CurrentDocument,
}

impl CurrentDocument {
    /// Whether this document logged `msg` (see
    /// [`LogState::of_current_document`]).
    fn holds(&self, msg: &ConsoleMessage) -> bool {
        match self.since {
            Some(at) => {
                let earlier = |document: &String| self.earlier.contains(document);
                msg.timestamp >= at && !msg.document.as_ref().is_some_and(earlier)
            }
            None => msg.commit >= self.commits,
        }
    }
}

#[derive(Default)]
pub(crate) struct LogState {
    pub messages: VecDeque<ConsoleMessage>,
    /// The messages the full console left out since a `clear` told it, or
    /// since the tab moved to the site it is at.
    left_out: LeftOut,
    /// Site of the tab's current document (`util::url::site`), once known.
    site: Option<String>,
    /// Says what the last cross-site navigation cleared, until it is read.
    cleared_note: Option<String>,
    /// When the last cross-site document committed (ms since the epoch):
    /// messages of the old site arriving late are dropped.
    cleared_before: Option<f64>,
    /// The documents (see [`ConsoleMessage::document`]) whose messages the
    /// last cross-site navigation cleared: their late ones are dropped too,
    /// whenever they were stamped.
    old_documents: std::collections::HashSet<String>,
    /// The last navigation Firefox started in the tab, until it commits or
    /// its document is shown.
    started: Option<Started>,
    /// Firefox: the last navigation whose document the tab showed before
    /// its commit, or without one (a page restored from the back-forward
    /// cache commits nothing), and when it started, until another starts:
    /// a message stamped before then that the buffer keeps is Firefox's
    /// second report of it (#327, see [`LogState::is_replay`]).
    shown: Option<(String, f64)>,
    /// Chrome: while the tab shows a document whose commit has not come
    /// yet, the stamp of the newest message reported before (see
    /// [`LogState::on_contexts_cleared`]).
    restoring: Option<f64>,
    /// Chrome: the stamp of the newest message reported before the tab
    /// showed its current document: a message stamped no later that the
    /// tab reported already ([`Self::reported`]) is a restored page's
    /// second report of it, also once the commit came (#330: a frame of
    /// another origin reports its messages again as the server watches it
    /// anew, after the commit).
    shown_after: Option<f64>,
    /// The stamp of the newest message the tab reported (ms since the
    /// epoch).
    newest: f64,
    /// The stamp and the level and first line (hashed, [`report_key`]) of
    /// each message the tab reported, kept or dropped as the tab's copy of
    /// a watched worker's message, oldest first, at most [`MAX_AWAITED`],
    /// whatever a `clear` or the bound removed since: what tells a
    /// restored page's second report of a message, which carries its first
    /// stamp (see [`LogState::is_replay`]; #330: a worker's listed twice on
    /// Chrome, as `[log]` and `[info]`; #331: one a `clear` had removed
    /// came back on Firefox).
    reported: VecDeque<(f64, u64)>,
    /// The problems Chrome diagnosed in the tab (`Audits`, ISSUE-60).
    pub(crate) issues: crate::handler::issues::IssueBuffer,
    /// Firefox: by issue code, the time up to which `get_issues` with
    /// `clear` returned that code's issues (they are read from messages).
    pub(crate) issues_cleared_at: std::collections::BTreeMap<String, f64>,
    /// Firefox: the tab's issues are read from its messages
    /// (`issues::firefox_issues`), kept apart as they come
    /// ([`Self::issue_messages`]).
    issues_from_messages: bool,
    /// Firefox: the messages read as issues (`issues::from_firefox`), kept
    /// apart from the console as they come, oldest first, each feed's copy
    /// once: `get_issues` lists them whatever leaves the console, a
    /// `clear` (#288) or its bound (#292), as Chrome keeps its issues
    /// apart. Emptied with the old site's issues; at most
    /// `issues::MAX_ISSUES` (see [`Self::keep_issue`]).
    pub(crate) issue_messages: VecDeque<ConsoleMessage>,
    /// How many of them the full store left out for newer ones since a
    /// `clear` of `get_issues` told it, or since the tab moved to its site.
    pub(crate) issues_left_out: u64,
    /// Firefox: the first copies of the messages whose other feed's copy
    /// has not come yet (their first line, see [`twin_key`]), oldest
    /// first, at most [`MAX_AWAITED`]. A copy pairs with its first one
    /// here, whether the console and the issues still keep it or not: the
    /// stores paired them before, and a copy whose first one a `clear` or
    /// a bound had removed came back as a new message (#300, after #288
    /// and #292).
    awaited: VecDeque<ConsoleMessage>,
    /// Same-document navigations of the tab (history API, fragment) so
    /// far, and the URL the last reached, so an action can say it changed
    /// the URL (ISSUE-81).
    pub(crate) same_document: u64,
    pub(crate) same_document_url: Option<String>,
    /// Chrome's id of the tab's main frame, once a navigation named it.
    main_frame: Option<String>,
    /// The tab's current top-level document: what tells its messages
    /// from the earlier documents' (#323).
    current: CurrentDocument,
    /// Target ids of the workers watched in their own session (Chrome, see
    /// `frame_watch`): the tab's `Log` copies of their console messages are
    /// dropped. At most `frame_watch::MAX_WATCHED` (one per watched
    /// target).
    workers: Vec<String>,
    /// How many uncaught errors (see [`ConsoleMessage::uncaught`]) the tab
    /// raised so far, each counted once, whichever feeds report it: an
    /// input action says how many it saw (#210). Never lowered: a
    /// navigation or `clear` empties the buffer, not the count.
    pub(crate) uncaught: u64,
    /// Uncaught errors whose `cause` chain is being read (Chrome, see
    /// [`CauseLookup`]): `get_console_logs` waits for them, bounded. Each
    /// is counted by a [`Pending`] it carries, so the count goes down
    /// however the lookup ends.
    pub(crate) causes_pending: Arc<std::sync::atomic::AtomicUsize>,
}

impl LogState {
    /// The state of the Chrome tab of target `tab`, also the id of its page's
    /// frame.
    pub(crate) fn of_chrome(tab: &str) -> Self {
        Self {
            main_frame: Some(tab.to_string()),
            ..Self::default()
        }
    }

    /// The state of a Firefox tab, whose issues are read from its messages.
    pub(crate) fn of_firefox() -> Self {
        Self {
            issues_from_messages: true,
            ..Self::default()
        }
    }

    /// Removes the messages at `returned` (ascending indexes), which
    /// `get_console_logs` returned with `clear` (the issues among them are
    /// kept apart, see [`Self::issue_messages`]).
    pub(crate) fn clear_returned(&mut self, returned: &[usize]) {
        let messages = std::mem::take(&mut self.messages);
        self.messages = messages
            .into_iter()
            .enumerate()
            .filter(|(index, _)| returned.binary_search(index).is_err())
            .map(|(_, message)| message)
            .collect();
    }

    /// Notes a same-document navigation of the tab to `url`.
    pub(crate) fn note_same_document(&mut self, url: &str) {
        self.same_document += 1;
        self.same_document_url = Some(url.to_string());
    }

    /// Notes that the worker of target `target_id` reports its console
    /// itself.
    pub(crate) fn watch_worker(&mut self, target_id: &str) {
        self.workers.push(target_id.to_string());
    }

    /// Forgets the watch of the worker of target `target_id` (it detached).
    pub(crate) fn forget_worker(&mut self, target_id: &str) {
        if let Some(at) = self.workers.iter().position(|w| w == target_id) {
            self.workers.remove(at);
        }
    }

    /// Whether the worker of target `target_id` is watched.
    pub(crate) fn watches_worker(&self, target_id: &str) -> bool {
        self.workers.iter().any(|w| w == target_id)
    }

    /// Whether the event (`method`, `params`) is the tab's `Log` copy of a
    /// message a watched worker reports in its own session. The copy names
    /// the worker by its target id (`workerId`); its URL is the script that
    /// logged it, one the worker imported too (#207), and its text differs
    /// (objects as `[object Object]`, errors without their stack).
    fn is_watched_worker_copy(&self, method: &str, params: &Value) -> bool {
        method == "Log.entryAdded"
            && params
                .pointer("/entry/workerId")
                .and_then(Value::as_str)
                .is_some_and(|worker| self.watches_worker(worker))
    }

    pub(crate) fn push_message(&mut self, msg: ConsoleMessage) {
        let stamped = |at: &f64| msg.timestamp > 0.0 && msg.timestamp <= *at;
        if self.restoring.as_ref().is_some_and(stamped)
            || (self.shown_after.as_ref().is_some_and(stamped) && self.was_reported(&msg))
        {
            return;
        }
        let msg = bounded(msg);
        self.keep_issue(&msg);
        self.push_bounded(msg);
    }

    /// Chrome cleared the contexts of the tab's page: the document it shows
    /// now is the current one, before its commit comes. A page restored
    /// from the back-forward cache logs (`pageshow`) before Chrome reports
    /// the commit, and Chrome first reports again what it logged before it
    /// was left, with their stamps: until the commit, a message stamped no
    /// later than the newest kept is that second report, and is not kept
    /// again (#327: the error logged in `pageshow` was not counted, and the
    /// page's load error was listed twice).
    pub(crate) fn on_contexts_cleared(&mut self) {
        self.issues.note_coming();
        if self.restoring.is_none() {
            self.restoring = Some(self.newest);
            self.shown_after = Some(self.newest);
            self.current = CurrentDocument {
                commits: self.current.commits + 1,
                ..CurrentDocument::default()
            };
        }
    }

    /// Chrome told the context `id`, where the scripts of `frame` run: its issues
    /// know the tab's page by the one of its main frame (`issues::Node::page`).
    fn on_context(&mut self, frame: &str, id: &str) {
        if self.main_frame.as_deref() == Some(frame) {
            self.issues.note_page(id);
        }
    }

    /// Whether Firefox reports `msg` again: a page restored from the
    /// back-forward cache reports what it logged before it was left, with
    /// their stamps, as the navigation to it starts. Told by the stamp,
    /// the level and the first line of a message kept before
    /// ([`Self::reported`], whether the buffer still holds it or not), from
    /// before the start of the navigation under way or of the one whose
    /// document the tab showed without a commit (#327, #331).
    fn is_replay(&self, msg: &ConsoleMessage) -> bool {
        let start = self
            .started
            .as_ref()
            .map(|s| s.at)
            .or(self.shown.as_ref().map(|s| s.1));
        start.is_some_and(|at| msg.timestamp < at) && self.was_reported(msg)
    }

    /// Whether the tab reported `msg` before ([`Self::reported`]): a
    /// message of its stamp (Firefox's two feeds cut it to the
    /// millisecond, [`same_instant`]), level and first line.
    fn was_reported(&self, msg: &ConsoleMessage) -> bool {
        let key = report_key(msg);
        let same = |(stamp, k): &(f64, u64)| *k == key && same_instant(*stamp, msg.timestamp);
        self.reported.iter().any(same)
    }

    /// Notes `msg`, which the tab reported, among [`Self::reported`].
    fn note_reported(&mut self, msg: &ConsoleMessage) {
        self.newest = self.newest.max(msg.timestamp);
        self.reported.push_back((msg.timestamp, report_key(msg)));
        if self.reported.len() > MAX_AWAITED {
            self.reported.pop_front();
        }
    }

    /// Notes `msg`, a first copy, as awaiting the other feed's copy
    /// ([`Self::awaited`]) when another feed reports it.
    fn await_copy(&mut self, msg: &ConsoleMessage) {
        if msg.channel.other().is_none() {
            return;
        }
        let key = ConsoleMessage {
            text: twin_key(&msg.text).to_string(),
            ..msg.clone()
        };
        insert_in_order(&mut self.awaited, key);
        if self.awaited.len() > MAX_AWAITED {
            self.awaited.pop_front();
        }
    }

    /// `msg`, the other feed's copy of `first` ([`Self::awaited`]): merged
    /// with the first copy wherever it is still kept ([`merged`]); where it
    /// is not (a `clear`, a bound removed it), the message was listed
    /// already, and is not again.
    fn join(&mut self, first: &ConsoleMessage, msg: ConsoleMessage) {
        if let Some(kept) =
            twin_in(&self.issue_messages, &msg).and_then(|at| self.issue_messages.remove(at))
        {
            insert_in_order(&mut self.issue_messages, merged(kept, msg.clone()));
        }
        match self.twin_of(&msg).and_then(|at| self.messages.remove(at)) {
            Some(kept) => {
                let pair = self.paired(kept, msg);
                self.place(pair);
            }
            // Counted once: when the first copy said so, or now.
            None => self.uncaught += u64::from(msg.uncaught && !first.uncaught),
        }
    }

    /// Pushes a message whose text is already bounded.
    fn push_bounded(&mut self, mut msg: ConsoleMessage) {
        self.uncaught += u64::from(msg.uncaught);
        msg.commit = self.current.commits;
        self.note_reported(&msg);
        self.place(msg);
    }

    /// Whether `msg` was logged by the tab's current top-level document
    /// since it was shown, loaded or restored from the back-forward cache
    /// (all messages are, before the server saw a document shown): on
    /// Firefox, stamped from its navigation's start by a document that had
    /// not logged before it; else kept since it was shown (#323:
    /// `audit_page` counted an earlier page's errors; #327: not one a
    /// restored page logged).
    pub(crate) fn of_current_document(&self, msg: &ConsoleMessage) -> bool {
        self.current.holds(msg)
    }

    /// The documents of the messages kept (and awaited) that the current
    /// document logged before `at` (ms since the epoch): those of earlier
    /// documents are not, and a page restored from the back-forward cache
    /// logs again from a document of before (#327).
    fn documents_before(&self, at: f64) -> std::collections::HashSet<String> {
        self.messages
            .iter()
            .chain(&self.issue_messages)
            .chain(&self.awaited)
            .filter(|m| m.timestamp < at && self.current.holds(m))
            .filter_map(|m| m.document.clone())
            .collect()
    }

    /// Puts `msg` where its timestamp says ([`insert_in_order`]). One makes
    /// room past [`MAX_CONSOLE_MESSAGES`] ([`Self::room`]), and is counted.
    fn place(&mut self, msg: ConsoleMessage) {
        insert_in_order(&mut self.messages, msg);
        if self.messages.len() <= MAX_CONSOLE_MESSAGES {
            return;
        }
        let Some(gone) = self.messages.remove(self.room()) else {
            return;
        };
        self.left_out.add(&gone);
        let coming = self.started.as_mut().map(|started| &mut started.document);
        for document in coming.into_iter().chain([&mut self.current]) {
            if document.holds(&gone) {
                document.left_out.add(&gone);
            }
        }
    }

    /// Where the message a full console leaves out is: the oldest that is no
    /// error, or the oldest error when more than half of them are. A page that
    /// logs without end pushed its errors out, and `audit_page` passed it.
    fn room(&self) -> usize {
        let errors = self.messages.iter().filter(|m| m.is_error()).count();
        let error = errors > MAX_CONSOLE_MESSAGES / 2;
        let mut messages = self.messages.iter();
        messages.position(|m| m.is_error() == error).unwrap_or(0)
    }

    /// What a reply that lists the messages of `level` (every one without it)
    /// says of those the console left out; a `clear` told of them (`clear`).
    fn tell_left_out(&mut self, level: Option<&str>, clear: bool) -> Option<String> {
        let told = self.left_out.of(level);
        if clear {
            self.left_out.told(level);
            self.current.left_out.told(level);
        }
        let errors = MAX_CONSOLE_MESSAGES / 2;
        let kept = format!("{MAX_CONSOLE_MESSAGES}, the newest {errors} errors among them");
        crate::util::bounded::left_out(told, "message(s)", &kept)
    }

    /// How many errors of the tab's current document the full console left out.
    pub(crate) fn errors_left_out(&self) -> u64 {
        self.current.left_out.of(Some("error"))
    }

    /// Firefox: keeps `msg`, a first copy, apart when it reads as an issue
    /// ([`Self::issue_messages`]); one `get_issues` already cleared
    /// (`issues_cleared_at`) is not kept. A report repeated past
    /// `issues::MAX_ISSUES` makes room by its own oldest copy, else the
    /// oldest goes. The other feed's copy joins it ([`Self::join`]).
    fn keep_issue(&mut self, msg: &ConsoleMessage) {
        use crate::handler::issues::{MAX_ISSUES, from_firefox};
        let issue = self.issues_from_messages.then(|| from_firefox(msg));
        let Some(issue) = issue.flatten() else {
            return;
        };
        let cleared = self.issues_cleared_at.get(&issue.code);
        if cleared.is_some_and(|at| msg.timestamp.floor() <= at.floor()) {
            return;
        }
        let same = |m: &ConsoleMessage| m.text == msg.text && m.url == msg.url;
        let older = self.issue_messages.iter().position(same);
        let at = insert_in_order(&mut self.issue_messages, msg.clone());
        if self.issue_messages.len() > MAX_ISSUES {
            let older = older.map(|older| older + usize::from(at <= older));
            self.issue_messages.remove(older.unwrap_or(0));
            self.issues_left_out += 1;
        }
    }

    /// [`twin_in`] the buffer.
    fn twin_of(&self, msg: &ConsoleMessage) -> Option<usize> {
        twin_in(&self.messages, msg)
    }

    /// `first` and `msg`, two feeds' copies of one message ([`merged`]),
    /// counted once as uncaught.
    fn paired(&mut self, first: ConsoleMessage, msg: ConsoleMessage) -> ConsoleMessage {
        // Counted once: when the first copy said so, or now.
        self.uncaught += u64::from(msg.uncaught && !first.uncaught);
        merged(first, msg)
    }

    /// Pushes a message that another feed may report too (Firefox): the
    /// copy the other feed already pushed, still awaited
    /// ([`Self::awaited`]), takes it in ([`Self::join`]); else it is a
    /// first copy, listed in the console and, if an issue, among the
    /// issues.
    pub(crate) fn push_deduplicated(&mut self, msg: ConsoleMessage) {
        let before = self
            .cleared_before
            .is_some_and(|at| msg.timestamp > 0.0 && msg.timestamp < at);
        let old = msg
            .document
            .as_ref()
            .is_some_and(|document| self.old_documents.contains(document));
        if before || old {
            return;
        }
        let msg = bounded(msg);
        match twin_in(&self.awaited, &msg).and_then(|at| self.awaited.remove(at)) {
            Some(first) => self.join(&first, msg),
            None if self.is_replay(&msg) => {}
            None => {
                self.await_copy(&msg);
                self.keep_issue(&msg);
                self.push_bounded(msg);
            }
        }
    }

    /// Notes that Firefox started navigation `navigation` to `url` in the
    /// tab at `at` (ms since the epoch). Its start bounds the new document's
    /// messages: Firefox stamps the commit after the new page's first
    /// scripts ran, so their messages were older than it and cleared with
    /// the old site's (#206).
    pub(crate) fn on_navigation_started(&mut self, navigation: &str, at: f64, url: &str) {
        self.shown = None;
        let document = CurrentDocument {
            since: Some(at),
            earlier: self.documents_before(at),
            ..CurrentDocument::default()
        };
        self.started = Some(Started {
            navigation: navigation.to_string(),
            at,
            url: url.to_string(),
            document,
        });
    }

    /// Firefox shows a new top-level document at `url` (its debugger's
    /// watcher announced the document's target): when it is where the
    /// navigation under way goes, that document is the current one from
    /// the navigation's start, whether its commit comes after or never (a
    /// page restored from the back-forward cache commits nothing, #327: the
    /// page before stayed the current one).
    pub(crate) fn on_document_shown(&mut self, url: &str) {
        let Some(started) = self.started.take_if(|started| started.url == url) else {
            return;
        };
        self.on_document(url, Some(started.at), started.document);
        self.shown = Some((started.navigation, started.at));
    }

    /// Firefox committed navigation `navigation` at `url` (stamped
    /// `committed`): [`Self::on_document_committed`] from when it started,
    /// when that was noted, else from its commit. A navigation whose
    /// document was shown first only moves the tab to its final URL's site.
    pub(crate) fn on_navigation_committed(
        &mut self,
        url: &str,
        navigation: Option<&str>,
        committed: Option<f64>,
    ) {
        if let Some((_, at)) = self
            .shown
            .take_if(|(shown, _)| Some(shown.as_str()) == navigation)
        {
            self.moved_to(url, Some(at));
            return;
        }
        let started = self
            .started
            .take()
            .filter(|started| Some(started.navigation.as_str()) == navigation);
        match started {
            Some(started) => self.on_document(url, Some(started.at), started.document),
            None => self.on_document_committed(url, committed),
        }
    }

    /// A new top-level document committed at `url` (its navigation began at
    /// `at`, ms since the epoch, when the browser says): the current one,
    /// unless Chrome cleared its contexts first, which made it so
    /// ([`Self::on_contexts_cleared`]). Then [`Self::moved_to`] its site.
    /// Same-document navigations (fragment, history API) never get here.
    pub(crate) fn on_document_committed(&mut self, url: &str, at: Option<f64>) {
        self.on_document(url, at, CurrentDocument::default());
    }

    /// [`Self::on_document_committed`], of `document`, as it was noted when the
    /// navigation to it started.
    fn on_document(&mut self, url: &str, at: Option<f64>, mut document: CurrentDocument) {
        let shown = at.is_none() && self.restoring.take().is_some();
        if !shown {
            document.commits = self.current.commits + 1;
            document.since = at;
            let earlier = at.map(|at| self.documents_before(at));
            document.earlier.extend(earlier.unwrap_or_default());
            self.current = document;
        }
        self.moved_to(url, at);
    }

    /// The tab's current document is at `url`, whose navigation began at
    /// `at` (ms since the epoch, when the browser says). Moving to another
    /// site clears the buffer but for the current document's messages (the
    /// old site's would bury the new page's); same-site navigations and
    /// reloads keep it. With `at`, messages stamped at or after it stay
    /// (Firefox reports some over another connection, which can overtake
    /// the commit), unless a document that logged before it logged them;
    /// later ones stamped before it, or from such a document, are dropped.
    fn moved_to(&mut self, url: &str, at: Option<f64>) {
        let site = crate::util::url::site(url);
        let another = self.site.as_deref().filter(|previous| *previous != site);
        // The old site's issues too (ISSUE-60).
        self.issues.note_commit(another.is_some());
        if let Some(previous) = another {
            let before = self.messages.len();
            let current = &self.current;
            let new = |m: &ConsoleMessage| current.holds(m);
            self.messages.retain(new);
            // The new page's issues stay too, as its messages.
            self.issue_messages.retain(new);
            self.awaited.retain(new);
            self.old_documents = current.earlier.clone();
            let cleared = before - self.messages.len();
            if cleared > 0 {
                self.cleared_note = Some(format!(
                    "{cleared} console messages from {previous} were cleared when the tab moved to {site}"
                ));
            }
            self.cleared_before = at;
            self.left_out = self.current.left_out.clone();
            self.issues_left_out = 0;
        }
        self.site = Some(site);
    }

    /// The first lines of the `n` newest uncaught errors still in the
    /// buffer, oldest first, each at most `max` characters (see
    /// `get_console_logs::uncaught_headline`).
    pub(crate) fn newest_uncaught(&self, n: usize, max: usize) -> Vec<String> {
        let mut newest: Vec<String> = self
            .messages
            .iter()
            .rev()
            .filter(|m| m.uncaught)
            .take(n)
            .map(|m| get_console_logs::uncaught_headline(m, max))
            .collect();
        newest.reverse();
        newest
    }

    /// The note of the last cross-site clear, once.
    pub(crate) fn take_cleared_note(&mut self) -> Option<String> {
        self.cleared_note.take()
    }

    /// Adds `causes`, one `Caused by:` line each, to the uncaught error
    /// `lookup` was made for, when it is still in the buffer as it was
    /// pushed (a navigation may have cleared it, `clear` removed it, or it
    /// was dropped for a newer one: the causes are then dropped too).
    pub(crate) fn add_causes(&mut self, lookup: &CauseLookup, causes: &[String]) {
        let entry = self.messages.iter_mut().rev().find(|m| {
            m.source == "exception"
                && m.timestamp.to_bits() == lookup.timestamp.to_bits()
                && m.text == lookup.text
        });
        if let Some(entry) = entry {
            let lines: String = causes.iter().map(|c| format!("\n{CAUSED_BY}{c}")).collect();
            entry.text =
                crate::util::text::capped(&format!("{}{lines}", entry.text), CONSOLE_TEXT_MAX);
        }
    }
}

/// How each link of an uncaught error's `cause` chain starts, in its text.
pub(crate) const CAUSED_BY: &str = "Caused by: ";

/// Most links of a `cause` chain read: a chain may loop.
const MAX_CAUSES: usize = 10;

/// How long one cause chain is read for: a busy page answers late, and the
/// error then keeps its text without its causes.
const CAUSE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(1);

/// How long `get_console_logs` waits at most for the cause chains still
/// being read (see [`causes_read`]).
pub(crate) const CAUSES_WAIT: std::time::Duration = std::time::Duration::from_secs(1);

/// How many cause chains wait to be read: a page throwing in a loop must
/// not queue without bound (the ones over it keep their text as is).
const CAUSE_QUEUE: usize = 64;

/// The `cause` chain of the error the function is called on, as text:
/// each link's stack (an error) or a short preview (any other value), at
/// most `max` links ([`MAX_CAUSES`]), a loop ended by `[Circular]`. It reads `cause`
/// through its property descriptor, so no getter of the page runs for it
/// (a `cause` getter is shown `(...)`, as a preview shows one). It runs among
/// the page's scripts, and names nothing they may have their own of (#459).
const CAUSE_CHAIN: &str = concat!(
    "function (max) { ",
    crate::util::js::builtins!(),
    crate::util::js::slice_text!(),
    r#"
  const CHARS = 2000;
  const isObject = v => v !== null && (typeof v === 'object' || typeof v === 'function');
  const cut = s => s.length > CHARS ? bcmSlice(s, 0, CHARS) + '…' : s;
  const cause = o => {
    try { return Object.getOwnPropertyDescriptor(o, 'cause') || null; } catch (_) { return null; }
  };
  const brief = v => typeof v === 'string' ? "'" + (v.length > 100 ? bcmSlice(v, 0, 100) + '…' : v) + "'"
    : Array.isArray(v) ? 'Array(' + v.length + ')' : isObject(v) ? 'Object' : String(v);
  const text = v => {
    try {
      if (Object.prototype.toString.call(v) === '[object Error]') return String(v.stack || v);
      if (typeof v === 'string') return v;
      if (typeof v === 'function') return 'function ' + (v.name || '(anonymous)');
      if (!isObject(v)) return String(v);
      const array = Array.isArray(v), items = [];
      for (const key of Object.getOwnPropertyNames(v)) {
        const d = Object.getOwnPropertyDescriptor(v, key);
        if (!d || !d.enumerable) continue;
        if (items.length === 5) { items.push('…'); break; }
        const value = 'value' in d ? brief(d.value) : '(...)';
        items.push(array ? value : key + ': ' + value);
      }
      return array ? '[' + items.join(', ') + ']' : '{' + items.join(', ') + '}';
    } catch (_) { return '[unreadable]'; }
  };
  const chain = [], seen = [this];
  for (let at = this; isObject(at);) {
    const found = cause(at);
    if (!found) break;
    if (!('value' in found)) { chain.push('(...)'); break; }
    if (chain.length === max) { chain.push('… (the chain goes on)'); break; }
    if (seen.includes(found.value)) { chain.push('[Circular]'); break; }
    seen.push(found.value);
    chain.push(cut(text(found.value)));
    at = found.value;
  }
  return chain;
}"#
);

/// An uncaught error whose `cause` chain is to be read (Chrome): the
/// error's remote object, and how to find its entry in the buffer again.
/// V8's description of an error (its stack) leaves the cause out, and the
/// object cannot be reached once the event is gone, so the chain is read
/// as the error comes, by a task of its own: the listener's ordered stream
/// is never held up.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CauseLookup {
    object_id: String,
    text: String,
    timestamp: f64,
}

/// The lookup of `message`'s cause chain, for an uncaught error Chrome
/// gave a remote object for (`Runtime.exceptionThrown`); none for a text
/// already cut (the causes would be cut away).
fn cause_lookup(method: &str, params: &Value, message: &ConsoleMessage) -> Option<CauseLookup> {
    let exception = params.pointer("/exceptionDetails/exception")?;
    let error =
        method == "Runtime.exceptionThrown" && str_field(exception, "subtype") == Some("error");
    let fits = message.text.chars().count() <= CONSOLE_TEXT_MAX;
    let object_id = str_field(exception, "objectId").filter(|_| error && fits)?;
    Some(CauseLookup {
        object_id: object_id.to_string(),
        text: message.text.clone(),
        timestamp: message.timestamp,
    })
}

/// A lookup queued to the reader, counted in `LogState::causes_pending`
/// as long as it lives: until its causes are in, or until it is dropped
/// unread (the queue was full, or the reader stopped with it queued, as a
/// frame's listeners do when the frame goes: the tab's count, which every
/// `get_console_logs` waits on, stayed up).
struct Queued {
    lookup: CauseLookup,
    _pending: Pending,
}

/// One unit of a count while it lives.
struct Pending(Arc<std::sync::atomic::AtomicUsize>);

impl Pending {
    fn new(count: &Arc<std::sync::atomic::AtomicUsize>) -> Self {
        count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Self(count.clone())
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Reads the cause chain of each error `lookups` names in the page of
/// `target`, and adds it to its entry (see [`LogState::add_causes`]).
async fn read_causes(
    target: crate::handler::cdp_domains::cdp_target::CdpTarget,
    state: Arc<Mutex<LogState>>,
    mut lookups: tokio::sync::mpsc::Receiver<Queued>,
) {
    while let Some(queued) = lookups.recv().await {
        let lookup = &queued.lookup;
        let read = tokio::time::timeout(CAUSE_TIMEOUT, cause_chain(&target, &lookup.object_id));
        let causes = read.await.ok().flatten().unwrap_or_default();
        if !causes.is_empty() {
            state.lock().await.add_causes(lookup, &causes);
        }
        // `queued` goes here: counted out once its causes are in.
    }
}

/// The cause chain of the error `object_id` ([`CAUSE_CHAIN`]); `None` when
/// the page cannot answer (it navigated, it is paused or blocked).
async fn cause_chain(
    target: &crate::handler::cdp_domains::cdp_target::CdpTarget,
    object_id: &str,
) -> Option<Vec<String>> {
    let params = serde_json::json!({
        "objectId": object_id,
        "functionDeclaration": CAUSE_CHAIN,
        "arguments": [{"value": MAX_CAUSES}],
        "returnByValue": true,
        "silent": true,
    });
    let reply = target
        .send_raw_command("Runtime.callFunctionOn", params)
        .await
        .ok()?;
    let links = reply.result?.pointer("/result/value")?.as_array()?.clone();
    Some(
        links
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect(),
    )
}

/// Waits until no cause chain is being read in `state`, at most `wait`, so
/// a reply right after an uncaught error shows its causes (see
/// [`CauseLookup`]).
pub(crate) async fn causes_read(state: &Arc<Mutex<LogState>>, wait: std::time::Duration) {
    let deadline = tokio::time::Instant::now() + wait;
    let pending = state.lock().await.causes_pending.clone();
    while pending.load(std::sync::atomic::Ordering::SeqCst) > 0
        && tokio::time::Instant::now() < deadline
    {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

/// [`process_event`] for an event of a tab or a frame.
#[cfg(test)]
pub(crate) async fn process_log_event(
    event: &WsResponse,
    state: &Arc<Mutex<LogState>>,
) -> Option<CauseLookup> {
    process_event(event, state, &Feed::Page).await
}

/// Applies one event of the ordered stream of `feed`'s session to the
/// tab's console state. Returns the lookup of an uncaught error's cause
/// chain to read, if any (see [`CauseLookup`]).
async fn process_event(
    event: &WsResponse,
    state: &Arc<Mutex<LogState>>,
    feed: &Feed,
) -> Option<CauseLookup> {
    let (Some(method), Some(params)) = (event.method.as_deref(), &event.params) else {
        return None;
    };
    if document_event(method, params, state, feed).await {
        return None;
    }
    if method == "Audits.issueAdded" {
        if let Some(mut issue) = crate::handler::issues::from_chrome(params) {
            if !matches!(feed, Feed::Page) {
                issue.forget_nodes();
            }
            state.lock().await.issues.push(issue);
        }
    } else if let Some(mut message) = feed.console_message(method, params) {
        message.target_type =
            matches!(feed, Feed::ServiceWorker).then(|| crate::handler::SERVICE_WORKER.to_string());
        let lookup = cause_lookup(method, params, &message);
        let mut state = state.lock().await;
        if !state.is_watched_worker_copy(method, params) {
            state.push_message(message);
            return lookup;
        }
        // A restored page reports it again, told by its own stamp (#330).
        state.note_reported(&message);
    }
    None
}

/// The frame whose own scripts run in the context that a
/// `Runtime.executionContextCreated` tells, if they do, and its unique id.
fn own_context<'a>(method: &str, params: &'a Value) -> Option<(&'a str, &'a str)> {
    let told = method == "Runtime.executionContextCreated";
    let context = params.get("context").filter(|_| told)?;
    let of = context
        .get("auxData")
        .filter(|of| of["isDefault"] == true)?;
    Some((str_field(of, "frameId")?, str_field(context, "uniqueId")?))
}

/// Applies the event (`method`, `params`) of `feed`'s session to the
/// tab's console state when it says which document the tab shows: a main
/// frame's commit, the tab's contexts cleared, the context of its page, a
/// same-document navigation. Whether it was one.
async fn document_event(
    method: &str,
    params: &Value,
    state: &Arc<Mutex<LogState>>,
    feed: &Feed,
) -> bool {
    if let Some(url) = main_frame_commit(method, params) {
        let mut state = state.lock().await;
        state.main_frame = params["frame"]["id"].as_str().map(str::to_string);
        let request = params["frame"]["loaderId"].as_str();
        state.issues.note_document(request);
        state.on_document_committed(url, None);
    } else if method == "Runtime.executionContextsCleared" && matches!(feed, Feed::Page) {
        state.lock().await.on_contexts_cleared();
    } else if let Some((frame, context)) = own_context(method, params) {
        state.lock().await.on_context(frame, context);
    } else if method == "Page.navigatedWithinDocument" {
        let mut state = state.lock().await;
        let frame = params["frameId"].as_str();
        let main = state.main_frame.is_none() || state.main_frame.as_deref() == frame;
        if let (true, Some(url)) = (main, params["url"].as_str()) {
            state.note_same_document(url);
        }
    } else {
        return false;
    }
    true
}

/// A console level in the vocabulary both browsers report, lowercase:
/// Firefox's console API names `console.warn` `warn` where Chrome (and
/// Firefox's own warnings) say `warning`, so one `level_filter` works on
/// both.
pub(crate) fn canonical_level(level: &str) -> String {
    let level = level.to_lowercase();
    if level == "warn" {
        "warning".to_string()
    } else {
        level
    }
}

/// The text of a console call made without arguments, as Chrome reports
/// it: `console.trace()` is `console.trace`, as are `assert`, `group`,
/// `groupCollapsed`, `groupEnd` and `clear`. `None` for any other method
/// (`console.log()`, `console.table()`): it prints nothing, and Chrome
/// reports no message for it. Firefox reports these calls with no text
/// (#259); its counters and timers have a text of their own.
pub(crate) fn bare_call_text(method: &str) -> Option<String> {
    const NAMED: [&str; 6] = [
        "trace",
        "assert",
        "group",
        "groupCollapsed",
        "groupEnd",
        "clear",
    ];
    NAMED.contains(&method).then(|| format!("console.{method}"))
}

/// The URL of a new top-level document (`Page.frameNavigated` of the main
/// frame, which Chrome sends at commit, before the page's scripts run).
pub(crate) fn main_frame_commit<'a>(method: &str, params: &'a Value) -> Option<&'a str> {
    let frame = params
        .get("frame")
        .filter(|_| method == "Page.frameNavigated")?;
    if frame.get("parentId").is_some() {
        return None;
    }
    frame.get("url").and_then(Value::as_str)
}

/// The console message an event describes, if it is one of the three
/// console events.
fn console_message(method: &str, params: &Value) -> Option<ConsoleMessage> {
    match method {
        "Log.entryAdded" => params.get("entry").map(log_entry),
        "Runtime.consoleAPICalled" => Some(console_api_call(params)),
        "Runtime.exceptionThrown" => params
            .get("exceptionDetails")
            .map(|details| exception(params, details)),
        _ => None,
    }
}

fn timestamp(value: &Value) -> f64 {
    value
        .get("timestamp")
        .and_then(Value::as_f64)
        .unwrap_or(0.0)
}

fn log_entry(entry: &Value) -> ConsoleMessage {
    ConsoleMessage {
        source: string_or_empty(entry, "source"),
        level: string_or_empty(entry, "level"),
        text: string_or_empty(entry, "text"),
        timestamp: timestamp(entry),
        url: opt_string(entry, "url"),
        line_number: entry.get("lineNumber").and_then(Value::as_i64),
        channel: Channel::Primary,
        document: None,
        uncaught: false,
        commit: 0,
        target_type: None,
    }
}

/// Most properties or items a console preview shows.
const PREVIEW_ITEMS: usize = 10;

/// Most characters of a string inside a preview (Chrome cuts its own at 100).
const PREVIEW_STRING_CHARS: usize = 100;

/// `items` between `open` and `close` as the console previews them, with
/// `…` when there are more (`overflow`, or over [`PREVIEW_ITEMS`]).
fn listed(open: &str, close: &str, items: Vec<String>, overflow: bool) -> String {
    let more = overflow || items.len() > PREVIEW_ITEMS;
    let mut shown: Vec<String> = items.into_iter().take(PREVIEW_ITEMS).collect();
    if more {
        shown.push("…".to_string());
    }
    format!("{open}{}{close}", shown.join(", "))
}

/// An object as the console previews it: `{n: 1, s: 'x'}`.
pub(crate) fn object_preview(entries: Vec<(String, String)>, overflow: bool) -> String {
    let items = entries
        .into_iter()
        .map(|(name, value)| format!("{name}: {value}"))
        .collect();
    listed("{", "}", items, overflow)
}

/// An array as the console previews it: `[1, 2, 3]`.
pub(crate) fn array_preview(items: Vec<String>, overflow: bool) -> String {
    listed("[", "]", items, overflow)
}

/// A string inside a preview: quoted, and cut at [`PREVIEW_STRING_CHARS`].
pub(crate) fn quoted(text: &str) -> String {
    match text.char_indices().nth(PREVIEW_STRING_CHARS) {
        Some((cut, _)) => format!("'{}…'", &text[..cut]),
        None => format!("'{text}'"),
    }
}

/// A CDP object preview (`RemoteObject.preview`) as text: plain objects
/// and arrays, the rest (errors, maps, nodes...) by their description.
fn preview_text(preview: &Value) -> Option<String> {
    let properties = preview.get("properties")?.as_array()?;
    let overflow = preview.get("overflow").and_then(Value::as_bool) == Some(true);
    let value = |property: &Value| {
        let text = str_field(property, "value").unwrap_or_default();
        match str_field(property, "type") {
            Some("string") => quoted(text),
            Some("undefined") => "undefined".to_string(),
            _ => text.to_string(),
        }
    };
    let description = str_field(preview, "description").unwrap_or_default();
    match str_field(preview, "subtype") {
        Some("array") => Some(array_preview(
            properties.iter().map(value).collect(),
            overflow,
        )),
        None if str_field(preview, "type") == Some("object") => {
            let entries = properties
                .iter()
                .map(|p| {
                    (
                        str_field(p, "name").unwrap_or_default().to_string(),
                        value(p),
                    )
                })
                .collect();
            let object = object_preview(entries, overflow);
            Some(match description {
                "Object" | "" => object,
                class => format!("{class} {object}"),
            })
        }
        _ => None,
    }
}

/// A console call's message: its text as Chrome's console gives it, a
/// format substituted ([`format::call_text`], #344), except for
/// `console.dir` and `console.table`, whose arguments are listed as they
/// are.
fn console_api_call(params: &Value) -> ConsoleMessage {
    let args: Vec<format::Arg> = params
        .get("args")
        .and_then(Value::as_array)
        .map(|args| args.iter().filter_map(cdp_arg).collect())
        .unwrap_or_default();
    let text = match str_field(params, "type") {
        Some("dir" | "table") => format::joined(&args),
        _ => format::call_text(&args),
    };
    // Where the call was made; evaluated code has no URL.
    let frame = params
        .pointer("/stackTrace/callFrames/0")
        .filter(|frame| str_field(frame, "url").is_some_and(|url| !url.is_empty()));
    ConsoleMessage {
        source: "console-api".to_string(),
        level: string_or_empty(params, "type"),
        text,
        timestamp: timestamp(params),
        url: frame.and_then(|f| opt_string(f, "url")),
        line_number: frame
            .and_then(|f| f.get("lineNumber"))
            .and_then(Value::as_i64),
        channel: Channel::Primary,
        document: None,
        uncaught: false,
        commit: 0,
        target_type: None,
    }
}

/// A CDP console argument as a format reads it; `None` for one with
/// nothing to print ([`arg_text`]).
fn cdp_arg(arg: &Value) -> Option<format::Arg> {
    let shown = arg_text(arg)?;
    let kind = str_field(arg, "type");
    let string = str_field(arg, "value")
        .filter(|_| kind == Some("string"))
        .map(str::to_string);
    let number = match kind {
        Some("number") => arg
            .get("value")
            .and_then(Value::as_f64)
            .or_else(|| str_field(arg, "unserializableValue").and_then(format::special_number)),
        _ => None,
    };
    let description = str_field(arg, "description")
        .map(str::to_string)
        .or_else(|| string.clone())
        .unwrap_or_else(|| shown.clone());
    Some(format::Arg {
        shown,
        string,
        description,
        number,
    })
}

/// One `console.*` argument as text: strings as is, numbers and booleans
/// printed, objects and arrays previewed, the rest by their description.
fn arg_text(arg: &Value) -> Option<String> {
    if let Some(text) = arg.get("preview").and_then(preview_text) {
        return Some(text);
    }
    if str_field(arg, "type") == Some("undefined") {
        return Some("undefined".to_string());
    }
    let description = str_field(arg, "description").map(str::to_string);
    match arg.get("value") {
        Some(Value::String(s)) => Some(s.clone()),
        Some(val) if val.is_number() || val.is_boolean() => Some(val.to_string()),
        Some(val) => Some(description.unwrap_or_else(|| val.to_string())),
        None => description,
    }
}

/// How an unhandled promise rejection's text starts, on both browsers
/// (Chrome's `exceptionDetails.text`; Firefox's watcher flags it).
pub(crate) const IN_PROMISE: &str = "Uncaught (in promise) ";

/// What two copies of one Firefox message share: its first line without
/// [`IN_PROMISE`]. Firefox reports an uncaught error twice, only its
/// watcher knowing it is a rejection and giving its stack (#204).
fn twin_key(text: &str) -> &str {
    let text = text.strip_prefix(IN_PROMISE).unwrap_or(text);
    text.split('\n').next().unwrap_or(text)
}

/// An uncaught exception's message. Its text is the thrown value as the
/// console prints any value ([`arg_text`]): an error by its description
/// (its stack), a string or a number as it is, an object previewed (#219:
/// only a description was read, so `throw 'x'` was a bare `Uncaught`).
/// Without a thrown value, Chrome's own text.
fn exception(params: &Value, details: &Value) -> ConsoleMessage {
    let thrown = details.get("exception").and_then(arg_text);
    let rejection =
        str_field(details, "text").is_some_and(|t| t.starts_with(IN_PROMISE.trim_end()));
    let text = match thrown {
        Some(thrown) if rejection && !thrown.starts_with("Uncaught") => {
            format!("{IN_PROMISE}{thrown}")
        }
        Some(thrown) => thrown,
        None => string_or_empty(details, "text"),
    };
    ConsoleMessage {
        source: "exception".to_string(),
        level: "error".to_string(),
        text,
        timestamp: timestamp(params),
        url: opt_string(details, "url"),
        line_number: details.get("lineNumber").and_then(Value::as_i64),
        channel: Channel::Primary,
        document: None,
        uncaught: true,
        commit: 0,
        target_type: None,
    }
}

/// What the session a console listener reads belongs to.
#[derive(Clone, Default)]
pub(crate) enum Feed {
    /// A tab: its page, and its frames of its process.
    #[default]
    Page,
    /// A frame of another origin, in a session of its own.
    Frame,
    /// A dedicated worker; the flag is set once it started a worker of
    /// its own, whose uncaught errors it then relays (see [`is_relayed`]).
    Worker(Arc<std::sync::atomic::AtomicBool>),
    /// The tab's service worker: its messages say so (#211).
    ServiceWorker,
}

impl Feed {
    /// The console message the event (`method`, `params`) of this feed
    /// describes, unless the worker that threw it lists it.
    fn console_message(&self, method: &str, params: &Value) -> Option<ConsoleMessage> {
        console_message(method, params).filter(|_| !self.relays(method, params))
    }

    /// Whether the event (`method`, `params`) of this feed is a copy of
    /// what another session reports.
    fn relays(&self, method: &str, params: &Value) -> bool {
        match self {
            Self::Worker(parent) => {
                parent.load(std::sync::atomic::Ordering::Relaxed) && is_relayed(method, params)
            }
            _ => false,
        }
    }
}

/// Whether the event (`method`, `params`) of a worker's session reports an
/// error one of the worker's own workers threw (#217). Chrome fires the
/// error at the `Worker` object of the worker that started it, where
/// nothing handles it, and reports it there too, at the script that threw:
/// an exception with no thrown value (none, or `null`: the value stays in
/// the thread that threw), in each worker up the chain. The worker that
/// threw reports it itself, with its value. Told by the missing value
/// alone: the copy's script may be one the worker imported (#207), and
/// nothing else names the worker. So the `throw null` of a worker that
/// started workers reads the same, and is not listed either. Chrome relays
/// no unhandled rejection: one (`Uncaught (in promise)`) is the worker's
/// own, also with the reason `null` (#223).
pub(crate) fn is_relayed(method: &str, params: &Value) -> bool {
    let details = params.get("exceptionDetails");
    let thrown = details.and_then(|d| d.get("exception"));
    let rejection = details
        .and_then(|d| str_field(d, "text"))
        .is_some_and(|text| text.starts_with("Uncaught (in promise)"));
    method == "Runtime.exceptionThrown"
        && !rejection
        && thrown.is_none_or(|value| str_field(value, "subtype") == Some("null"))
}

/// Feeds `state` from the console of `target`, a tab.
pub(crate) fn start_log_listener(
    target: &crate::handler::cdp_domains::cdp_target::CdpTarget,
    state: Arc<Mutex<LogState>>,
) -> crate::handler::cdp_domains::event_pump::ListenerHandles {
    start_listener(target, state, Feed::Page)
}

/// Feeds `state` from the console of `target`, a frame of another origin
/// of the tab: its contexts cleared are not the tab's.
pub(crate) fn start_frame_log_listener(
    target: &crate::handler::cdp_domains::cdp_target::CdpTarget,
    state: Arc<Mutex<LogState>>,
) -> crate::handler::cdp_domains::event_pump::ListenerHandles {
    start_listener(target, state, Feed::Frame)
}

/// Feeds `state` from the console of `target`, as `feed` says: a dedicated
/// worker, or the tab's service worker.
pub(crate) fn start_worker_log_listener(
    target: &crate::handler::cdp_domains::cdp_target::CdpTarget,
    state: Arc<Mutex<LogState>>,
    feed: Feed,
) -> crate::handler::cdp_domains::event_pump::ListenerHandles {
    start_listener(target, state, feed)
}

/// Feeds `state` from the console of `target`, the session of `feed`.
fn start_listener(
    target: &crate::handler::cdp_domains::cdp_target::CdpTarget,
    state: Arc<Mutex<LogState>>,
    feed: Feed,
) -> crate::handler::cdp_domains::event_pump::ListenerHandles {
    use crate::handler::cdp_domains::event_pump::{ListenerHandles, spawn_state_listener};
    // One ordered stream of every domain (filtered in `process_event`):
    // a navigation must clear the buffer before the new page's first
    // messages, which separate per-domain tasks would not guarantee.
    let mut handles = ListenerHandles::default();
    let (lookups, queued) = tokio::sync::mpsc::channel(CAUSE_QUEUE);
    handles.push(tokio::spawn(read_causes(
        target.clone(),
        state.clone(),
        queued,
    )));
    handles.push(spawn_state_listener(
        target,
        "",
        state,
        move |event, state| {
            let (lookups, feed) = (lookups.clone(), feed.clone());
            async move {
                let Some(lookup) = process_event(&event, &state, &feed).await else {
                    return;
                };
                let count = state.lock().await.causes_pending.clone();
                // Counted before it is sent; a full queue drops it uncounted.
                let _ = lookups.try_send(Queued {
                    lookup,
                    _pending: Pending::new(&count),
                });
            }
        },
    ));
    handles
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// `Runtime.exceptionThrown` of an error `text` with remote object
    /// `object_id`.
    fn thrown(text: &str, object_id: Option<&str>, subtype: &str) -> Value {
        let mut exception = json!({"type": "object", "subtype": subtype, "description": text});
        if let Some(id) = object_id {
            exception["objectId"] = json!(id);
        }
        json!({"timestamp": 7.0, "exceptionDetails": {"text": "Uncaught", "exception": exception}})
    }

    /// #192: the cause chain is read for an uncaught error Chrome gave a
    /// remote object for; not for a thrown value that is not an error, an
    /// error without an object, a console message, nor a text already cut.
    #[test]
    fn the_causes_of_uncaught_errors_are_looked_up() {
        let message = |params: &Value| console_message("Runtime.exceptionThrown", params).unwrap();
        let error = thrown("Error: outer\n    at f (a.js:1:1)", Some("o-1"), "error");
        let lookup = cause_lookup("Runtime.exceptionThrown", &error, &message(&error));
        assert_eq!(
            lookup,
            Some(CauseLookup {
                object_id: "o-1".into(),
                text: "Error: outer\n    at f (a.js:1:1)".into(),
                timestamp: 7.0
            })
        );
        let long = thrown(&"x".repeat(CONSOLE_TEXT_MAX + 1), Some("o-2"), "error");
        for params in [
            thrown("str", Some("o-3"), "string"),
            thrown("Error: e", None, "error"),
            long,
        ] {
            assert_eq!(
                cause_lookup("Runtime.exceptionThrown", &params, &message(&params)),
                None
            );
        }
        let logged = json!({"type": "error", "timestamp": 1.0, "args": [{"type": "object", "subtype": "error", "objectId": "o-4"}]});
        let call = console_message("Runtime.consoleAPICalled", &logged).unwrap();
        assert_eq!(
            cause_lookup("Runtime.consoleAPICalled", &logged, &call),
            None
        );
    }

    /// #192: the causes read are added to the error they were read for,
    /// one `Caused by:` line each, once; an error the buffer no longer has
    /// (a navigation to another site cleared it) gets none, and a second
    /// error with the same text gets its own.
    #[test]
    fn causes_are_added_to_their_own_error() {
        let mut state = LogState::default();
        state.on_document_committed("https://a.test/", None);
        let error = thrown("Error: outer", Some("o-1"), "error");
        for _ in 0..2 {
            state.push_message(console_message("Runtime.exceptionThrown", &error).unwrap());
        }
        let message = console_message("Runtime.exceptionThrown", &error).unwrap();
        let lookup = cause_lookup("Runtime.exceptionThrown", &error, &message).unwrap();
        // When the causes of each come
        state.add_causes(
            &lookup,
            &["TypeError: inner\n    at g".into(), "'why'".into()],
        );
        state.add_causes(&lookup, &["RangeError: other".into()]);
        // Then each error has its own
        let texts: Vec<&str> = state.messages.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "Error: outer\nCaused by: RangeError: other",
                "Error: outer\nCaused by: TypeError: inner\n    at g\nCaused by: 'why'"
            ]
        );
        // And causes for an error cleared by a navigation are dropped
        state.on_document_committed("https://b.test/", None);
        state.push_message(console_message("Runtime.exceptionThrown", &error).unwrap());
        state.on_document_committed("https://c.test/", None);
        state.add_causes(&lookup, &["late".into()]);
        assert!(state.messages.iter().all(|m| !m.text.contains("late")));
        // And a long chain is cut with the message
        state.push_message(console_message("Runtime.exceptionThrown", &error).unwrap());
        state.add_causes(&lookup, &["y".repeat(2 * CONSOLE_TEXT_MAX)]);
        let last = &state.messages.back().unwrap().text;
        assert!(
            last.starts_with("Error: outer\nCaused by: yyy") && last.contains("[cut: the first")
        );
    }

    /// #192: the listener reads an uncaught error's cause chain from the
    /// page (`Runtime.callFunctionOn` on the error, by value, silent, with
    /// the chain's cap) without holding up its stream, and the error shows
    /// it; a reader waits for it, bounded.
    #[tokio::test]
    async fn the_listener_reads_the_cause_chain() {
        use crate::handler::cdp_domains::tests::spawn_recording_mock;
        // Given a page whose error has a cause
        let mock = spawn_recording_mock().await;
        mock.respond_with("Runtime.callFunctionOn", |_| {
            json!({"result": {"result": {"type": "object", "value": ["TypeError: inner\n    at g (b.js:2:2)"]}}})
        });
        let address = format!("127.0.0.1:{}", mock.http_port);
        let browser =
            cdp_browser_lite::BrowserClient::connect(&address, std::time::Duration::from_secs(2))
                .await
                .unwrap();
        let tab = browser.attach("T-page-1").await.unwrap();
        let target = crate::handler::cdp_domains::cdp_target::CdpTarget::tab(tab.clone());
        let state = Arc::new(Mutex::new(LogState::default()));
        let _listening = start_log_listener(&target, state.clone());
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        // When the page throws it uncaught
        let error = thrown("Error: outer\n    at f (a.js:1:1)", Some("o-9"), "error");
        mock.emit("Runtime.exceptionThrown", error, Some(tab.session_id()));
        for _ in 0..100 {
            if !state.lock().await.messages.is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        causes_read(&state, std::time::Duration::from_secs(2)).await;
        // Then its entry ends with its cause, read as asked
        let text = state.lock().await.messages[0].text.clone();
        assert_eq!(
            text,
            "Error: outer\n    at f (a.js:1:1)\nCaused by: TypeError: inner\n    at g (b.js:2:2)"
        );
        let call = &mock.commands_named("Runtime.callFunctionOn")[0].params;
        assert_eq!(
            (
                &call["objectId"],
                &call["returnByValue"],
                &call["silent"],
                &call["arguments"]
            ),
            (
                &json!("o-9"),
                &json!(true),
                &json!(true),
                &json!([{"value": MAX_CAUSES}])
            )
        );
        assert_eq!(call["functionDeclaration"], CAUSE_CHAIN);
        let pending = state.lock().await.causes_pending.clone();
        assert_eq!(pending.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    /// #192: a lookup is counted while it lives: a full queue drops it,
    /// and a reader that stops (a frame's listeners end) drops the ones
    /// still queued; either way the count goes back to zero, so
    /// get_console_logs does not wait for them.
    #[tokio::test]
    async fn unread_lookups_are_not_waited_for() {
        let count = LogState::default().causes_pending;
        let lookup = || CauseLookup {
            object_id: "o-1".into(),
            text: "Error: e".into(),
            timestamp: 1.0,
        };
        let queued = || Queued {
            lookup: lookup(),
            _pending: Pending::new(&count),
        };
        let (lookups, reader) = tokio::sync::mpsc::channel(1);
        lookups.try_send(queued()).ok().unwrap();
        assert!(lookups.try_send(queued()).is_err());
        assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst), 1);
        drop(reader);
        assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    /// #459: the causes are read among the page's scripts: with a `class Set`
    /// of theirs, there was none.
    #[test]
    fn causes_are_read_without_the_pages_names() {
        crate::util::js::assert_names_no_global(CAUSE_CHAIN);
    }

    /// #266: a link's text is cut between surrogate pairs.
    #[test]
    fn cause_texts_are_cut_between_pairs() {
        assert!(CAUSE_CHAIN.contains(crate::util::js::SLICE_TEXT));
        assert!(CAUSE_CHAIN.contains("bcmSlice(s, 0, CHARS)"));
        assert!(CAUSE_CHAIN.contains("bcmSlice(v, 0, 100)"));
    }

    /// #192: a reader waits for the cause chains being read, and no longer
    /// than it was told.
    #[tokio::test]
    async fn readers_wait_for_causes_a_bounded_time() {
        let state = Arc::new(Mutex::new(LogState::default()));
        let count = state.lock().await.causes_pending.clone();
        let pending = Pending::new(&count);
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(40)).await;
            drop(pending);
        });
        let started = std::time::Instant::now();
        causes_read(&state, std::time::Duration::from_secs(2)).await;
        assert!(started.elapsed() >= std::time::Duration::from_millis(40));
        let _stays = Pending::new(&count);
        let started = std::time::Instant::now();
        causes_read(&state, std::time::Duration::from_millis(60)).await;
        let waited = started.elapsed();
        assert!(
            waited >= std::time::Duration::from_millis(60)
                && waited < std::time::Duration::from_secs(1)
        );
    }

    /// ISSUE-75 / #207 (Chrome): a watched worker's console comes from its
    /// own session (with its real level); the tab's `Log` copy of it
    /// (`source: "worker"`, `console.log` as `info`), which names the worker
    /// by its target id, is dropped, also for a message of a script the
    /// worker imported (the copy's URL is that script's). Other workers'
    /// copies are kept.
    #[tokio::test]
    async fn watched_workers_are_not_logged_twice() {
        // Given a tab watching the worker of target W1, which imported lib.js
        let state = Arc::new(Mutex::new(LogState::default()));
        state.lock().await.watch_worker("W1");
        let entry = |worker: &str, url: &str| {
            json!({"method": "Log.entryAdded", "params": {"entry": {"source": "worker", "level": "info",
            "text": "obj [object Object]", "url": url, "timestamp": 1.0, "workerId": worker}}})
        };
        // When the tab reports the messages of its script, of lib.js, and of
        // an unwatched worker W2
        let copies = [
            ("W1", "http://a/w.js"),
            ("W1", "http://a/lib.js"),
            ("W2", "http://a/other.js"),
        ];
        for (worker, url) in copies {
            let event: WsResponse = serde_json::from_value(entry(worker, url)).unwrap();
            process_log_event(&event, &state).await;
        }
        // Then only the unwatched worker's is kept
        let urls: Vec<Option<String>> = state
            .lock()
            .await
            .messages
            .iter()
            .map(|m| m.url.clone())
            .collect();
        assert_eq!(urls, [Some("http://a/other.js".to_string())]);
        // And once it stops, its messages are kept again
        state.lock().await.forget_worker("W1");
        let event: WsResponse = serde_json::from_value(entry("W1", "http://a/lib.js")).unwrap();
        process_log_event(&event, &state).await;
        assert_eq!(state.lock().await.messages.len(), 2);
    }

    /// ISSUE-19: console arguments print as the console shows them (object
    /// and array previews, not "Object"), and the call's location is kept
    /// when the code has a URL (evaluated code has none).
    #[test]
    fn console_api_arguments_are_previewed() {
        let events: Value = serde_json::from_str(include_str!(
            "../../../../tests/fixtures/cdp/runtime-console-api-called.json"
        ))
        .unwrap();
        let first = console_message("Runtime.consoleAPICalled", &events[0]["params"]).unwrap();
        assert_eq!(
            first.text,
            "hello from page {n: 1, s: 'x', nested: Object} [1, 2, 3] 42 null"
        );
        assert_eq!((first.url, first.line_number), (None, None));
        let error = console_message("Runtime.consoleAPICalled", &events[2]["params"]).unwrap();
        assert!(
            error.text.starts_with("Error: boom-error"),
            "{}",
            error.text
        );
        // A call from a page script keeps its location
        let mut from_page = events[1]["params"].clone();
        from_page["stackTrace"]["callFrames"][0]["url"] = json!("http://a/app.js");
        from_page["stackTrace"]["callFrames"][0]["lineNumber"] = json!(6);
        let warn = console_message("Runtime.consoleAPICalled", &from_page).unwrap();
        assert_eq!(
            (warn.url.as_deref(), warn.line_number),
            (Some("http://a/app.js"), Some(6))
        );
    }

    /// AUD-OB-13: a huge console message is kept cut, on both feeds.
    #[test]
    fn long_console_text_is_capped() {
        let params = json!({"entry": {"source": "javascript", "level": "info", "text": "x".repeat(3_000_000), "timestamp": 1.0}});
        let mut state = LogState::default();
        state.push_message(console_message("Log.entryAdded", &params).unwrap());
        state.push_deduplicated(console_message("Log.entryAdded", &params).unwrap());
        for message in &state.messages {
            assert!(message.text.starts_with(&"x".repeat(CONSOLE_TEXT_MAX)));
            assert!(
                message
                    .text
                    .ends_with("[cut: the first 10000 of 3000000 characters]")
            );
        }
    }

    #[test]
    fn log_entry_becomes_a_console_message() {
        let params = json!({"entry": {"source": "network", "level": "error", "text": "404",
            "timestamp": 1.5, "url": "https://a/x", "lineNumber": 3}});
        let m = console_message("Log.entryAdded", &params).unwrap();
        assert_eq!(
            (m.source.as_str(), m.level.as_str(), m.text.as_str()),
            ("network", "error", "404")
        );
        assert_eq!(
            (m.timestamp, m.url.as_deref(), m.line_number),
            (1.5, Some("https://a/x"), Some(3))
        );
    }

    #[test]
    fn console_api_arguments_are_joined() {
        let params = json!({"type": "log", "timestamp": 2.0, "args": [
            {"type": "string", "value": "hi"}, {"type": "number", "value": 3},
            {"type": "object", "value": {"a": 1}, "description": "Object"},
            {"type": "object", "description": "Window"}, {"type": "undefined"}]});
        let m = console_message("Runtime.consoleAPICalled", &params).unwrap();
        assert_eq!(m.text, "hi 3 Object Window undefined");
        assert_eq!(
            (m.source.as_str(), m.level.as_str()),
            ("console-api", "log")
        );
    }

    /// #344 (Chrome): a call whose first argument is a format reads as
    /// Chrome's console shows it, its specifiers substituted (the
    /// arguments as Chrome 158 reported them: V8 converted 7.9 for `%i`).
    #[test]
    fn a_console_format_is_substituted() {
        // Given calls with a format, as Chrome reports them
        let string = |text: &str| json!({"type": "string", "value": text});
        let number = |n: i64| json!({"type": "number", "value": n, "description": n.to_string()});
        let object = json!({"type": "object", "className": "Object", "description": "Object",
            "preview": {"type": "object", "description": "Object", "overflow": false,
                "properties": [{"name": "a", "type": "number", "value": "1"}]}});
        let rows = [
            (
                json!([string("%s is %d years"), string("Bob"), number(42)]),
                "Bob is 42 years",
            ),
            (json!([string("%cstyled"), string("color:red")]), "styled"),
            (json!([string("pct %% done %i"), number(7)]), "pct % done 7"),
            (json!([string("obj %o end"), object]), "obj {a: 1} end"),
            (
                json!([string("%d"), {"type": "number", "unserializableValue": "-0", "description": "-0"}]),
                "0",
            ),
        ];
        for (args, expected) in rows {
            // When they are read
            let params = json!({"type": "log", "timestamp": 2.0, "args": args});
            let m = console_message("Runtime.consoleAPICalled", &params).unwrap();
            // Then each has the text Chrome's console gives it
            assert_eq!(m.text, expected, "{args}");
        }
        // And the same calls as Chrome 158 reported them read as its console
        let events: Value = serde_json::from_str(include_str!(
            "../../../../tests/fixtures/cdp/runtime-console-formats.json"
        ))
        .unwrap();
        let text = |i: usize| {
            console_message("Runtime.consoleAPICalled", &events[i])
                .unwrap()
                .text
        };
        assert_eq!(text(0), "{k: 'alpha7'} Map(0)");
        assert_eq!(text(2), "T2 {k1: 'alpha7', k2: 4242} Map(1) SENTINEL9");
        let formatted: Vec<String> = (5..8).map(text).collect();
        assert_eq!(formatted, ["Bob is 42 years", "obj {a: 1} end", "100%"]);
        // And console.dir and console.table read no format
        let params = json!({"type": "dir", "timestamp": 2.0, "args": [string("100%%")]});
        let m = console_message("Runtime.consoleAPICalled", &params).unwrap();
        assert_eq!(m.text, "100%%");
    }

    #[test]
    fn exception_prefers_the_exception_description() {
        let params = json!({"timestamp": 4.0, "exceptionDetails": {"text": "Uncaught",
            "url": "https://a/app.js", "lineNumber": 7,
            "exception": {"description": "TypeError: x is undefined"}}});
        let m = console_message("Runtime.exceptionThrown", &params).unwrap();
        assert_eq!(m.text, "TypeError: x is undefined");
        assert_eq!(
            (m.source.as_str(), m.level.as_str(), m.line_number),
            ("exception", "error", Some(7))
        );
        let bare = json!({"exceptionDetails": {"text": "Uncaught"}});
        assert_eq!(
            console_message("Runtime.exceptionThrown", &bare)
                .unwrap()
                .text,
            "Uncaught"
        );
        assert!(console_message("Runtime.executionContextCreated", &bare).is_none());
    }

    /// ISSUE-60 (Chrome): the tab keeps the issues Chrome reports
    /// (`Audits.issueAdded`, folded), and forgets them on another site, as
    /// its console messages.
    #[tokio::test]
    async fn issues_are_kept_until_another_site() {
        let state = Arc::new(Mutex::new(LogState::default()));
        let send = |method: &str, params: Value| WsResponse {
            method: Some(method.into()),
            params: Some(params),
            ..Default::default()
        };
        let cors = json!({"issue": {"code": "CorsIssue", "details": {"corsIssueDetails": {"corsErrorStatus": {"corsError": "MissingAllowOriginHeader"}, "request": {"url": "http://b/api"}}}}});
        let page = |url: &str| json!({"frame": {"id": "F", "url": url}});
        process_log_event(&send("Page.frameNavigated", page("http://a/")), &state).await;
        for _ in 0..2 {
            process_log_event(&send("Audits.issueAdded", cors.clone()), &state).await;
        }
        // (the same details twice are one report sent again, ISSUE-85)
        let kept = state.lock().await.issues.list();
        assert_eq!((kept.len(), kept[0].count), (1, 1));
        process_log_event(&send("Page.frameNavigated", page("http://a/other")), &state).await;
        assert_eq!(state.lock().await.issues.list().len(), 1, "same site");
        process_log_event(&send("Page.frameNavigated", page("http://c.test/")), &state).await;
        assert!(state.lock().await.issues.list().is_empty());
    }

    /// Found with #467 (Chrome): the issues of the document that comes are its own also
    /// when Chrome reports them before its commit, which it does of a cookie that its
    /// response sets and is blocked, told by the request they name: they went with those
    /// of the site left.
    #[tokio::test]
    async fn a_documents_response_has_its_issues() {
        for (url, kept) in [
            ("http://b.test/", "both/ L2 x1, first/ L2 x1, twice/b L2 x2"),
            (
                "http://a/2",
                "left/ L1 x1, both/ L2 x2, first/ L2 x1, twice/b L2 x2",
            ),
        ] {
            // Given a page with two issues
            let state = Arc::new(Mutex::new(LogState::of_chrome("F")));
            let cookie = |name: &str, path: &str, request: &str| {
                let details = json!({"cookie": {"name": name, "path": path}, "cookieUrl": "http://x/",
                    "operation": "SetCookie", "request": {"requestId": request}});
                let details = json!({ "cookieIssueDetails": details });
                let issue = json!({"code": "CookieIssue", "details": details});
                event("Audits.issueAdded", json!({ "issue": issue }))
            };
            let commit = |url: &str, loader: &str| {
                let frame = json!({"id": "F", "url": url, "loaderId": loader});
                event("Page.frameNavigated", json!({ "frame": frame }))
            };
            // When the tab goes to another, whose document has three reported before it
            // commits: one sent twice, one that the page left had too, and one of two
            // cookies
            for event in [
                commit("http://a/", "L1"),
                cookie("left", "/", "L1"),
                cookie("both", "/", "L1"),
                cookie("first", "/", "L2"),
                cookie("first", "/", "L2"),
                cookie("both", "/", "L2"),
                cookie("twice", "/", "L2"),
                event("Runtime.executionContextsCleared", json!({})),
                cookie("twice", "/b", "L2"),
                commit(url, "L2"),
            ] {
                process_log_event(&event, &state).await;
            }
            // Then it has them in order, each with its reports alone, or, at the site it
            // was at, with those of the page left, and told by those of its document
            let listed = state.lock().await.issues.list();
            let listed = listed.iter().map(|Issue { details, count, .. }| {
                let text = |pointer: &str| details.pointer(pointer).unwrap().as_str().unwrap();
                let (name, path) = (text("/cookie/name"), text("/cookie/path"));
                format!("{name}{path} {} x{count}", text("/request/requestId"))
            });
            assert_eq!(listed.collect::<Vec<_>>().join(", "), kept, "{url}");
        }
    }

    /// ISSUE-81 (Chrome): the main frame's same-document navigations
    /// (history API, fragment) are counted with the URL reached; an
    /// iframe's are not.
    #[tokio::test]
    async fn same_document_navigations_are_counted() {
        let state = Arc::new(Mutex::new(LogState::default()));
        let events = [
            (
                "Page.frameNavigated",
                json!({"frame": {"id": "F", "url": "http://a/"}}),
            ),
            (
                "Page.navigatedWithinDocument",
                json!({"frameId": "F", "url": "http://a/pushed", "navigationType": "historyApi"}),
            ),
            (
                "Page.navigatedWithinDocument",
                json!({"frameId": "C", "url": "http://a/ad#x", "navigationType": "fragment"}),
            ),
        ];
        for (method, params) in events {
            let event = WsResponse {
                method: Some(method.into()),
                params: Some(params),
                ..Default::default()
            };
            process_log_event(&event, &state).await;
        }
        let st = state.lock().await;
        assert_eq!(
            (st.same_document, st.same_document_url.as_deref()),
            (1, Some("http://a/pushed"))
        );
    }

    /// ISSUE-80 (Chrome): an unhandled rejection says `(in promise)`
    /// (Chrome's `text`), not only `Uncaught`.
    #[test]
    fn rejections_say_in_promise() {
        let params = json!({"exceptionDetails": {"text": "Uncaught (in promise)",
            "exception": {"description": "Error: rej\n    at x (http://a/:1:1)"}}});
        let m = console_message("Runtime.exceptionThrown", &params).unwrap();
        assert_eq!(
            m.text,
            "Uncaught (in promise) Error: rej\n    at x (http://a/:1:1)"
        );
    }

    use crate::handler::issues::Issue;

    fn message(text: &str) -> ConsoleMessage {
        ConsoleMessage {
            source: "console-api".into(),
            level: "log".into(),
            text: text.into(),
            timestamp: 0.0,
            url: None,
            line_number: None,
            channel: Channel::Primary,
            document: None,
            uncaught: false,
            commit: 0,
            target_type: None,
        }
    }

    fn event(method: &str, params: Value) -> WsResponse {
        WsResponse {
            method: Some(method.into()),
            params: Some(params),
            ..Default::default()
        }
    }

    fn committed(url: &str) -> WsResponse {
        event(
            "Page.frameNavigated",
            serde_json::json!({"frame": {"id": "F", "url": url}, "type": "Navigation"}),
        )
    }

    async fn texts(state: &Arc<Mutex<LogState>>) -> Vec<String> {
        let st = state.lock().await;
        st.messages.iter().map(|m| m.text.clone()).collect()
    }

    /// CON-01 / CON-02 / CON-04 (Chrome): a cross-site main-frame commit
    /// clears the buffer; subdomains of the site and reloads keep it.
    #[tokio::test]
    async fn cross_site_navigation_clears_the_console() {
        // Given a tab on www.knot.kz with one message
        let state = Arc::new(Mutex::new(LogState::default()));
        process_log_event(&committed("https://www.knot.kz/"), &state).await;
        state.lock().await.push_message(message("home"));
        // When it moves to docs.knot.kz and reloads, the message stays
        process_log_event(&committed("https://docs.knot.kz/a"), &state).await;
        process_log_event(&committed("https://docs.knot.kz/a"), &state).await;
        assert_eq!(texts(&state).await, ["home"]);
        // And an iframe navigating elsewhere changes nothing
        let iframe = event(
            "Page.frameNavigated",
            serde_json::json!({"frame": {"id": "C", "parentId": "F", "url": "https://ads.example/"}}),
        );
        process_log_event(&iframe, &state).await;
        assert_eq!(texts(&state).await, ["home"]);
        // When the tab moves to another site, the buffer is cleared, once noted
        process_log_event(&committed("https://example.com/"), &state).await;
        assert!(texts(&state).await.is_empty());
        let note = state.lock().await.take_cleared_note().unwrap();
        assert_eq!(
            note,
            "1 console messages from knot.kz were cleared when the tab moved to example.com"
        );
        assert!(state.lock().await.take_cleared_note().is_none());
    }

    /// FWS-04: a message both Firefox feeds report is kept once (the
    /// watcher's copy), the two copies stamped the same millisecond (BiDi
    /// without the watcher's fraction); repeats within one feed are all
    /// kept, and so are copies of the same text stamped apart: a page's
    /// error repeated 300 ms later, its four copies arriving out of order,
    /// is two errors, each with its own copy and stamp.
    #[test]
    fn duplicates_across_feeds_are_kept_once() {
        let at = |text: &str, ms: f64, channel: Channel| ConsoleMessage {
            timestamp: ms,
            channel,
            source: if channel == Channel::Watcher {
                "security"
            } else {
                "console-api"
            }
            .into(),
            ..message(text)
        };
        let mut state = LogState::default();
        // Watcher first, then BiDi's copy: the copy is dropped
        state.push_deduplicated(at("cookie rejected", 1000.4, Channel::Watcher));
        state.push_deduplicated(at("cookie rejected", 1000.0, Channel::Primary));
        // BiDi first, then the watcher's copy: replaced in place
        state.push_deduplicated(at("boom", 2000.0, Channel::Primary));
        state.push_deduplicated(at("boom", 2000.7, Channel::Watcher));
        // The same text twice from one feed: both kept
        state.push_deduplicated(at("tick", 3000.0, Channel::Primary));
        state.push_deduplicated(at("tick", 3001.0, Channel::Primary));
        // An error and its repeat 300 ms later: both BiDi copies first
        state.push_deduplicated(at("again", 4000.0, Channel::Primary));
        state.push_deduplicated(at("again", 4300.0, Channel::Primary));
        state.push_deduplicated(at("again", 4000.2, Channel::Watcher));
        state.push_deduplicated(at("again", 4300.9, Channel::Watcher));
        let kept: Vec<(&str, &str, f64)> = state
            .messages
            .iter()
            .map(|m| (m.text.as_str(), m.source.as_str(), m.timestamp))
            .collect();
        assert_eq!(
            kept,
            [
                ("cookie rejected", "security", 1000.4),
                ("boom", "security", 2000.7),
                ("tick", "console-api", 3000.0),
                ("tick", "console-api", 3001.0),
                ("again", "security", 4000.2),
                ("again", "security", 4300.9),
            ]
        );
    }

    /// A copy of the uncaught error `text` from `channel`, stamped `ms`.
    fn copy(text: &str, ms: f64, channel: Channel) -> ConsoleMessage {
        ConsoleMessage {
            timestamp: ms,
            channel,
            uncaught: true,
            source: "exception".into(),
            ..message(text)
        }
    }

    /// The stamps of the buffer's messages, in its order.
    fn stamps(state: &LogState) -> Vec<f64> {
        state.messages.iter().map(|m| m.timestamp).collect()
    }

    /// #218 (Firefox): of errors with the same text thrown in one
    /// millisecond, each watcher copy takes the oldest BiDi copy still
    /// waiting, so they stay oldest first, each once and counted once; a
    /// neighbour stamped in the next millisecond is never taken instead.
    #[test]
    fn a_burst_of_one_error_is_paired_oldest_first() {
        let mut state = LogState::default();
        // Given BiDi's copies of five throws, three of them in one millisecond
        for ms in [992.0, 992.0, 992.0, 993.0, 995.0] {
            state.push_deduplicated(copy("Error: burst\n    at f", ms, Channel::Primary));
        }
        // When the watcher's copies come, in the order they were thrown
        for ms in [992.522, 992.533, 992.9, 993.1, 995.7] {
            state.push_deduplicated(copy("Error: burst\n    at g", ms, Channel::Watcher));
        }
        // Then each throw is listed once, as the watcher gave it, in order
        assert_eq!(stamps(&state), [992.522, 992.533, 992.9, 993.1, 995.7]);
        assert!(state.messages.iter().all(|m| m.text.ends_with("at g")));
        assert_eq!(state.uncaught, 5);
        // And a third copy of a paired throw is another throw
        state.push_deduplicated(copy("Error: burst", 995.0, Channel::Primary));
        assert_eq!(state.messages.len(), 6);
    }

    /// #218 (Firefox): a copy finds its twin however many messages came
    /// since (BiDi can run 100 messages ahead of the watcher: a lookback
    /// of 64 listed those errors twice).
    #[test]
    fn a_copy_far_behind_finds_its_twin() {
        let mut state = LogState::default();
        for throw in 0..300_u32 {
            let ms = 1000.0 + f64::from(throw) * 3.0;
            state.push_deduplicated(copy("Error: burst", ms, Channel::Primary));
        }
        for throw in 0..300_u32 {
            let ms = 1000.4 + f64::from(throw) * 3.0;
            state.push_deduplicated(copy("Error: burst", ms, Channel::Watcher));
        }
        assert_eq!((state.messages.len(), state.uncaught), (300, 300));
        assert!(state.messages.iter().all(|m| m.channel == Channel::Both));
        let listed = stamps(&state);
        assert!(listed.is_sorted(), "{listed:?}");
    }

    /// The buffer is read oldest first whatever order the feeds deliver
    /// in: a message is put where its stamp says, after those stamped the
    /// same; one without a stamp stays where it arrived.
    #[test]
    fn messages_are_kept_in_the_order_of_their_stamps() {
        let at = |text: &str, ms: f64| ConsoleMessage {
            timestamp: ms,
            ..message(text)
        };
        let mut state = LogState::default();
        // Given a worker's messages arriving before the page's older ones
        for (text, ms) in [("worker 2", 20.5), ("page 1", 10.0), ("worker 3", 30.0)] {
            state.push_message(at(text, ms));
        }
        state.push_message(at("page 2", 20.5));
        // And one without a stamp, then an older stamped one
        state.push_message(message("unstamped"));
        state.push_message(at("late", 5.0));
        let texts: Vec<&str> = state.messages.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "page 1",
                "worker 2",
                "page 2",
                "worker 3",
                "unstamped",
                "late"
            ]
        );
    }

    /// #219 (Chrome): an uncaught value that is not an error is printed as
    /// the console prints it, a rejection after `(in promise)`; an error
    /// keeps its description.
    #[test]
    fn thrown_values_are_printed() {
        let thrown = |text: &str, exception: Value| {
            let details = json!({"text": text, "exception": exception});
            let params = json!({"timestamp": 1.0, "exceptionDetails": details});
            console_message("Runtime.exceptionThrown", &params)
                .unwrap()
                .text
        };
        let object = json!({"type": "object", "className": "Object", "description": "Object",
            "preview": {"type": "object", "description": "Object", "overflow": false,
                "properties": [{"name": "a", "type": "number", "value": "1"}]}});
        let cases = [
            (json!({"type": "string", "value": "str-boom"}), "str-boom"),
            (
                json!({"type": "number", "value": 42, "description": "42"}),
                "42",
            ),
            (json!({"type": "boolean", "value": true}), "true"),
            (
                json!({"type": "object", "subtype": "null", "value": null}),
                "null",
            ),
            (json!({"type": "undefined"}), "undefined"),
            (
                json!({"type": "bigint", "unserializableValue": "10n", "description": "10n"}),
                "10n",
            ),
            (
                json!({"type": "symbol", "description": "Symbol(s)"}),
                "Symbol(s)",
            ),
            (object, "{a: 1}"),
        ];
        for (exception, text) in cases {
            assert_eq!(thrown("Uncaught", exception), text);
        }
        let rejected = json!({"type": "string", "value": "rej-str"});
        assert_eq!(
            thrown("Uncaught (in promise)", rejected),
            "Uncaught (in promise) rej-str"
        );
        let error = json!({"type": "object", "subtype": "error", "description": "Error: boom\n    at a.js:1:7",
            "preview": {"type": "object", "subtype": "error", "description": "Error: boom", "overflow": false, "properties": []}});
        assert_eq!(thrown("Uncaught", error), "Error: boom\n    at a.js:1:7");
    }

    /// #217 (Chrome): the error a worker relays for one of its workers
    /// has no thrown value (none, or `null`); one it threw itself has one,
    /// and so has a rejection. Only a worker that started a worker relays.
    #[test]
    fn relayed_errors_have_no_thrown_value() {
        let thrown = |exception: Option<Value>| {
            let mut details =
                json!({"text": "Uncaught", "url": "http://a/inner.js", "lineNumber": 0});
            if let Some(exception) = exception {
                details["exception"] = exception;
            }
            json!({"timestamp": 1.0, "exceptionDetails": details})
        };
        let null = thrown(Some(
            json!({"type": "object", "subtype": "null", "value": null}),
        ));
        let none = thrown(None);
        let own = thrown(Some(
            json!({"type": "object", "subtype": "error", "description": "Error: boom"}),
        ));
        let string = thrown(Some(json!({"type": "string", "value": "str"})));
        let relayed = |params: &Value| is_relayed("Runtime.exceptionThrown", params);
        assert!(relayed(&null) && relayed(&none));
        assert!(!relayed(&own) && !relayed(&string));
        assert!(!is_relayed("Runtime.consoleAPICalled", &none));
        // A worker's own `throw null` is kept until it starts a worker
        let parent = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let worker = Feed::Worker(parent.clone());
        assert!(!worker.relays("Runtime.exceptionThrown", &null));
        parent.store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(worker.relays("Runtime.exceptionThrown", &null));
        assert!(!worker.relays("Runtime.exceptionThrown", &own));
        // And a page relays nothing
        assert!(!Feed::Page.relays("Runtime.exceptionThrown", &null));
    }

    /// #223 (Chrome): a worker relays its workers' uncaught errors, never
    /// their unhandled rejections, so its own `Promise.reject(null)` (an
    /// `Uncaught (in promise)` with a null value) is its own and listed.
    #[test]
    fn a_rejection_with_reason_null_is_never_a_relay() {
        // Given a worker that started a worker of its own
        let worker = Feed::Worker(Arc::new(std::sync::atomic::AtomicBool::new(true)));
        let reason = json!({"type": "object", "subtype": "null", "value": null});
        let details = |text: &str| {
            json!({"timestamp": 1.0, "exceptionDetails": {"text": text,
                "url": "http://a/outer.js", "lineNumber": 1, "exception": reason.clone()}})
        };
        // When it rejects a promise with null, and when it relays a throw
        let rejected = details("Uncaught (in promise)");
        let relayed = details("Uncaught");
        // Then the rejection is listed, and the relay is not
        assert!(!worker.relays("Runtime.exceptionThrown", &rejected));
        assert!(worker.relays("Runtime.exceptionThrown", &relayed));
        let listed = worker.console_message("Runtime.exceptionThrown", &rejected);
        assert_eq!(
            listed.map(|m| m.text),
            Some("Uncaught (in promise) null".to_string())
        );
    }

    /// REV-F11-5: with the commit time, messages the new page logged before
    /// the commit event arrived stay, and the old site's late ones go.
    #[test]
    fn commit_time_keeps_early_new_page_messages() {
        let at = |text: &str, ms: f64| ConsoleMessage {
            timestamp: ms,
            ..message(text)
        };
        let mut state = LogState::default();
        state.on_document_committed("https://a.test/", Some(0.0));
        state.push_deduplicated(at("old", 1000.0));
        state.push_deduplicated(at("new early", 2500.0));
        // When b.test commits at 2000
        state.on_document_committed("https://b.test/", Some(2000.0));
        // And a late message of a.test arrives
        state.push_deduplicated(at("old late", 1900.0));
        state.push_deduplicated(at("new", 2600.0));
        let texts: Vec<&str> = state.messages.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(texts, ["new early", "new"]);
        assert_eq!(
            state.take_cleared_note().unwrap(),
            "1 console messages from a.test were cleared when the tab moved to b.test"
        );
    }

    /// #210: each uncaught error is counted once, whichever Firefox feed
    /// reports it first, also when only one copy says it is one; console
    /// messages are not counted, and a navigation or `clear` empties the
    /// buffer without lowering the count. The newest still logged are
    /// quoted by their first line, as get_console_logs begins them.
    #[test]
    fn uncaught_errors_are_counted_once() {
        let copy = |text: &str, ms: f64, channel: Channel, uncaught: bool| ConsoleMessage {
            timestamp: ms,
            channel,
            uncaught,
            source: "exception".into(),
            ..message(text)
        };
        let mut state = LogState::default();
        state.on_document_committed("https://a.test/", None);
        // BiDi first, then the watcher; the watcher first, then BiDi
        state.push_deduplicated(copy("Error: one\n    at f", 10.0, Channel::Primary, true));
        state.push_deduplicated(copy("Error: one\n    at f", 10.3, Channel::Watcher, true));
        state.push_deduplicated(copy(
            "uncaught exception: two",
            20.6,
            Channel::Watcher,
            true,
        ));
        state.push_deduplicated(copy(
            "uncaught exception: two",
            20.0,
            Channel::Primary,
            true,
        ));
        // A twin only one copy flags, and a console message
        state.push_deduplicated(copy("SyntaxError: three", 30.0, Channel::Watcher, false));
        state.push_deduplicated(copy("SyntaxError: three", 30.1, Channel::Primary, true));
        state.push_deduplicated(message("logged"));
        assert_eq!(state.uncaught, 3);
        assert_eq!(
            state.newest_uncaught(2, 200),
            ["uncaught exception: two", "Uncaught SyntaxError: three"]
        );
        // When another site clears the buffer, the count stays
        state.on_document_committed("https://b.test/", None);
        assert_eq!(state.uncaught, 3);
        assert!(state.newest_uncaught(3, 200).is_empty());
    }

    /// #206 (Firefox): the new page's first messages, stamped after its
    /// navigation started but before Firefox stamped the commit, stay; the
    /// old document's go, also when they are stamped after the start or
    /// arrive late.
    #[test]
    fn navigation_start_keeps_the_new_page_first_messages() {
        let at = |text: &str, ms: f64, document: Option<&str>| ConsoleMessage {
            timestamp: ms,
            document: document.map(str::to_string),
            ..message(text)
        };
        // Given a tab on a.test whose document "ra" logged, and a
        // navigation to b.test started at 2000
        let mut state = LogState::default();
        state.on_navigation_committed("https://a.test/", None, Some(0.0));
        state.push_deduplicated(at("old", 1000.0, Some("ra")));
        state.on_navigation_started("n2", 2000.0, "https://b.test/");
        state.push_deduplicated(at("old unloading", 2050.0, Some("ra")));
        state.push_deduplicated(at("new before the commit", 2100.0, Some("rb")));
        // When b.test commits, stamped 2300
        state.on_navigation_committed("https://b.test/", Some("n2"), Some(2300.0));
        // And messages arrive late: the new page's, stamped before the
        // commit, the old document's, and one of no known document
        state.push_deduplicated(at("new late", 2200.0, Some("rb")));
        state.push_deduplicated(at("old late", 2250.0, Some("ra")));
        state.push_deduplicated(at("unknown before the start", 1900.0, None));
        state.push_deduplicated(at("unknown after the start", 2400.0, None));
        // Then only the new page's and the later unknown one are kept
        let texts: Vec<&str> = state.messages.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "new before the commit",
                "new late",
                "unknown after the start"
            ]
        );
        assert_eq!(
            state.take_cleared_note().unwrap(),
            "2 console messages from a.test were cleared when the tab moved to b.test"
        );
        // And a commit of another navigation than the one started counts
        // from its own time
        state.on_navigation_started("n3", 3000.0, "https://c.test/");
        state.on_navigation_committed("https://c.test/", Some("n4"), Some(3500.0));
        assert!(state.messages.is_empty());
    }

    /// The texts of the messages `state` keeps that its current document
    /// logged.
    fn current_texts(state: &LogState) -> Vec<&str> {
        let current = state
            .messages
            .iter()
            .filter(|m| state.of_current_document(m));
        current.map(|m| m.text.as_str()).collect()
    }

    /// #323 (Chrome): the buffer keeps an earlier page's messages and those
    /// of the document before a reload, but they are not the current
    /// document's: Chrome reports a commit before the new page's messages.
    #[tokio::test]
    async fn the_current_document_logged_what_came_after_its_commit() {
        // Given a tab whose page logged before the server saw a commit
        let state = Arc::new(Mutex::new(LogState::default()));
        state.lock().await.push_message(message("attached"));
        assert_eq!(current_texts(&*state.lock().await), ["attached"]);
        // When it moves to another page of the site, which logs
        process_log_event(&committed("https://a.test/err.html"), &state).await;
        state.lock().await.push_message(message("err page"));
        process_log_event(&committed("https://a.test/clean.html"), &state).await;
        // Then the buffer keeps both, and neither is the current document's
        assert_eq!(texts(&state).await, ["attached", "err page"]);
        assert!(current_texts(&*state.lock().await).is_empty());
        // And after a reload only what the reloaded document logged is
        state.lock().await.push_message(message("before reload"));
        process_log_event(&committed("https://a.test/clean.html"), &state).await;
        state.lock().await.push_message(message("after reload"));
        assert_eq!(current_texts(&*state.lock().await), ["after reload"]);
    }

    /// #323 (Firefox): the current document's messages are those stamped
    /// from its navigation's start by a document that had not logged
    /// before it, wherever its feeds deliver them: the new page's first
    /// ones can come before the commit, the old page's after it.
    #[test]
    fn the_current_document_logged_from_its_navigation_start() {
        let at = |text: &str, ms: f64, document: &str| ConsoleMessage {
            timestamp: ms,
            document: Some(document.to_string()),
            ..message(text)
        };
        // Given a page "ra" of a.test that logged, and a navigation to
        // another page of the site started at 2000
        let mut state = LogState::default();
        state.on_navigation_committed("https://a.test/err.html", None, Some(0.0));
        state.push_deduplicated(at("old", 1000.0, "ra"));
        state.on_navigation_started("n2", 2000.0, "https://a.test/clean.html");
        state.push_deduplicated(at("old unloading", 2050.0, "ra"));
        state.push_deduplicated(at("new before the commit", 2100.0, "rb"));
        // When it commits, and messages arrive late
        state.on_navigation_committed("https://a.test/clean.html", Some("n2"), Some(2300.0));
        state.push_deduplicated(at("old late", 2250.0, "ra"));
        state.push_deduplicated(at("new late", 2200.0, "rb"));
        // Then the buffer keeps them all, and the new page logged its own
        assert_eq!(state.messages.len(), 5);
        assert_eq!(current_texts(&state), ["new before the commit", "new late"]);
    }

    /// A message stamped `ms`, with `text`.
    fn stamped(text: &str, ms: f64) -> ConsoleMessage {
        ConsoleMessage {
            timestamp: ms,
            ..message(text)
        }
    }

    /// Errors, or logs, `range` of `state`, stamped with their number.
    fn push_all(state: &mut LogState, level: &str, range: std::ops::Range<u32>) {
        for n in range {
            state.push_message(ConsoleMessage {
                level: level.into(),
                ..stamped(&format!("{level} {n}"), f64::from(n) + 1.0)
            });
        }
    }

    /// How many errors `state` keeps.
    fn errors_kept(state: &LogState) -> usize {
        state.messages.iter().filter(|m| m.is_error()).count()
    }

    /// What the console of `state` says it left out, of `level`.
    fn left_out(state: &mut LogState, level: Option<&str>, clear: bool) -> String {
        state.tell_left_out(level, clear).unwrap_or_default()
    }

    /// #468: a full console makes room with its oldest message that is no
    /// error, so a page that logs without end does not push its errors out
    /// (`audit_page` passed it, and `level_filter: "error"` gave none), until
    /// more than half of them are errors. The newest message is always kept.
    #[test]
    fn a_full_console_keeps_its_errors() {
        // Given a page that logged an error, then 1000 messages
        let mut state = LogState::default();
        push_all(&mut state, "error", 0..1);
        push_all(&mut state, "log", 1..1001);
        // Then the error is kept, and what was left out is no error
        assert_eq!(state.messages.len(), MAX_CONSOLE_MESSAGES);
        assert_eq!(state.messages[0].text, "error 0");
        assert_eq!(state.messages[1].text, "log 2");
        // And when more than half are errors, the oldest of them goes
        push_all(&mut state, "error", 1001..1700);
        assert_eq!(errors_kept(&state), 500);
        push_all(&mut state, "log", 1700..1701);
        assert_eq!(errors_kept(&state), 500);
        assert_eq!(state.messages.back().unwrap().text, "log 1700");
        assert_eq!(state.errors_left_out(), 200);
    }

    /// #468: a full console says how many messages it left out, of the level asked
    /// for, until a `clear` told it.
    #[test]
    fn a_console_says_what_it_left_out() {
        // Given a console that is full, which then leaves a message out
        let mut state = LogState::default();
        push_all(&mut state, "log", 0..1000);
        assert_eq!(left_out(&mut state, None, false), "");
        push_all(&mut state, "log", 1000..1001);
        // When it is read, Then it says so, but for a level that lost none
        let note = "1 older message(s) were left out: the log keeps 1000, the newest 500 errors among them";
        assert_eq!(left_out(&mut state, None, false), note);
        assert_eq!(left_out(&mut state, Some("log"), false), note);
        for level in ["error", "warning"] {
            assert_eq!(left_out(&mut state, Some(level), true), "", "{level}");
        }
        // And given errors left out too, a `clear` of theirs tells of them alone
        push_all(&mut state, "error", 1001..1701);
        let errors = left_out(&mut state, Some("error"), true);
        assert!(errors.starts_with("200 older message(s)"), "{errors}");
        assert_eq!(left_out(&mut state, Some("error"), false), "");
        assert_eq!(state.errors_left_out(), 0);
        let others = left_out(&mut state, None, true);
        assert!(others.starts_with("501 older message(s)"), "{others}");
        assert_eq!(left_out(&mut state, None, false), "");
    }

    /// #468: what the console left out of another site's messages is not told
    /// once the tab moved, as they would have been cleared; what it left out of
    /// the page shown is, also on Firefox, where its first messages come before
    /// its commit.
    #[test]
    fn another_sites_messages_left_out_are_not_told() {
        for firefox in [false, true] {
            // Given a site that left 5 messages out
            let mut state = match firefox {
                true => LogState::of_firefox(),
                false => LogState::default(),
            };
            state.on_document_committed("http://a/", firefox.then_some(0.5));
            push_all(&mut state, "log", 0..1005);
            assert!(state.tell_left_out(None, false).is_some());
            state.issues_left_out = 3;
            // When the tab moves to another, whose page logs 1010 messages
            if firefox {
                state.on_navigation_started("n2", 2000.5, "http://b.test/");
                push_all(&mut state, "log", 2000..3010);
                state.on_navigation_committed("http://b.test/", Some("n2"), Some(3000.0));
            } else {
                state.on_contexts_cleared();
                state.on_document_committed("http://b.test/", None);
                assert_eq!(state.tell_left_out(None, false), None);
                push_all(&mut state, "log", 2000..3010);
            }
            // Then the 10 of its own are told, and counted as the page's
            let note = state.tell_left_out(None, false).unwrap();
            assert!(note.starts_with("10 older message(s)"), "{firefox}: {note}");
            assert_eq!(state.current.left_out.of(Some("log")), 10, "{firefox}");
            assert_eq!(state.issues_left_out, 0, "{firefox}");
            // And a page of the same site has left none of its own out
            state.on_document_committed("http://b.test/2", firefox.then_some(4000.0));
            assert_eq!(state.current.left_out, LeftOut::default());
            assert_eq!(state.tell_left_out(None, false), Some(note));
        }
    }

    /// #468 (Firefox): what the page that is left logs while the tab is on its way
    /// to another is its own, also what the full console left out of it: with over
    /// 500 errors, `audit_page` counted them as the new page's.
    #[test]
    fn what_a_page_logs_as_it_is_left_is_its_own() {
        let to = |url| [(url, true), (url, false)];
        for (url, commits) in ["http://a/2", "http://b.test/"].into_iter().flat_map(to) {
            // Given a page that logged an error before a navigation, and 1200 since
            let mut state = LogState::of_firefox();
            let error = |state: &mut LogState, at: u32| {
                state.push_message(ConsoleMessage {
                    level: "error".into(),
                    document: Some("left".into()),
                    ..stamped(&at.to_string(), f64::from(at))
                });
            };
            state.on_document_committed("http://a/", Some(0.5));
            error(&mut state, 1);
            state.on_navigation_started("n2", 10.0, url);
            (11..1211).for_each(|at| error(&mut state, at));
            // When the page it goes to comes, which one that is restored does without a
            // commit, Then it left nothing out, nor logged
            match commits {
                true => state.on_navigation_committed(url, Some("n2"), Some(2000.0)),
                false => state.on_document_shown(url),
            }
            assert_eq!(state.errors_left_out(), 0, "{url}");
            let own = |m: &&ConsoleMessage| state.of_current_document(m);
            assert_eq!(state.messages.iter().filter(own).count(), 0, "{url}");
            // And those of another site are not told any more
            let told = state.tell_left_out(None, false);
            assert_eq!(told.is_some(), url.starts_with("http://a/"), "{told:?}");
        }
    }

    /// #467 (Chrome): an issue's elements are of the page shown, told by its
    /// JavaScript context: Chrome gives that to a tab it connects to, and, of a page
    /// gone back to, before it reports its issues again and commits it. A frame's in a
    /// process of its own are not kept: their ids are another's there (ISSUE-85).
    #[tokio::test]
    async fn an_issues_elements_are_of_the_page_shown() {
        let state = Arc::new(Mutex::new(LogState::of_chrome("F")));
        let cleared = event("Runtime.executionContextsCleared", json!({}));
        let commit = |url: &str| {
            let frame = json!({"id": "F", "url": url});
            event("Page.frameNavigated", json!({ "frame": frame }))
        };
        let context = |id: &str, (frame, default): (&str, bool)| {
            let aux = json!({"frameId": frame, "isDefault": default, "type": "default"});
            let context = json!({"id": 1, "uniqueId": id, "auxData": aux});
            event(
                "Runtime.executionContextCreated",
                json!({ "context": context }),
            )
        };
        let issue = |kind: &str| {
            let details = json!({"errorType": kind, "violatingNodeId": 5});
            let issue =
                json!({"code": "GenericIssue", "details": {"genericIssueDetails": details}});
            event("Audits.issueAdded", json!({ "issue": issue }))
        };
        let told = async |events: &[WsResponse]| -> Vec<(u32, bool)> {
            for event in events {
                process_log_event(event, &state).await;
            }
            let listed = state.lock().await.issues.list();
            let names = |issue: &Issue| (issue.count, issue.names_elements());
            listed.iter().map(names).collect()
        };
        // Given a page open before the server connected, with an issue of its own and
        // one of a frame, and contexts that are not its main one
        let page = context("c1", ("F", true));
        told(&[
            page.clone(),
            context("w1", ("F", false)),
            context("i1", ("I", true)),
        ])
        .await;
        assert_eq!(told(&[issue("own")]).await, [(1, true)]);
        process_event(&issue("framed"), &state, &Feed::Frame).await;
        // When another page comes, Then none is named
        let goes_to = |url: &str, id: &str| {
            let context = context(id, ("F", true));
            [cleared.clone(), commit(url), context]
        };
        let away = goes_to("http://a/2", "c2");
        assert_eq!(told(&away).await, [(1, false), (1, false)]);
        // And as the tab goes back, the page's is again, and is not counted twice
        let back = [cleared.clone(), page, issue("own"), commit("http://a/")];
        assert_eq!(told(&back).await, [(1, true), (1, false)]);
        // And from a page of another site, where it had that issue too, it has its own
        told(&goes_to("http://b.test/", "c3")).await;
        assert_eq!(told(&[issue("own")]).await, [(1, true)]);
        assert_eq!(told(&back).await, [(1, true)]);
    }

    /// #327 (Chrome): a page restored from the back-forward cache logs
    /// before Chrome reports its commit, after its contexts were cleared,
    /// and Chrome first reports again what it logged before it was left:
    /// what it logs then is the current document's, and what it reports
    /// again is not listed twice.
    #[tokio::test]
    async fn a_restored_page_logs_before_its_commit() {
        // Given a tab that loaded b.html, which logged, then a.html
        let state = Arc::new(Mutex::new(LogState::default()));
        process_log_event(&committed("https://a.test/b.html"), &state).await;
        state.lock().await.push_message(stamped("b load", 2000.0));
        process_log_event(&committed("https://a.test/a.html"), &state).await;
        state.lock().await.push_message(stamped("a load", 3000.0));
        // When Chrome restores b.html: contexts cleared, its message again,
        // what it logs in `pageshow`, then the commit
        let cleared = event("Runtime.executionContextsCleared", json!({}));
        process_log_event(&cleared, &state).await;
        state.lock().await.push_message(stamped("b load", 2000.0));
        state
            .lock()
            .await
            .push_message(stamped("b restored", 4000.0));
        process_log_event(&committed("https://a.test/b.html"), &state).await;
        // Then b.html logged what came after its contexts were cleared, and
        // each message is listed once
        assert_eq!(texts(&state).await, ["b load", "a load", "b restored"]);
        assert_eq!(current_texts(&*state.lock().await), ["b restored"]);
        // And it logs on, until another document is shown
        state.lock().await.push_message(stamped("b later", 5000.0));
        assert_eq!(
            current_texts(&*state.lock().await),
            ["b restored", "b later"]
        );
        process_log_event(&cleared, &state).await;
        process_log_event(&committed("https://a.test/a.html"), &state).await;
        assert!(current_texts(&*state.lock().await).is_empty());
    }

    /// #327 (Chrome): a page restored on another site keeps what it logged
    /// before its commit, which clears the other site's messages; the
    /// contexts of a frame of another origin are not the tab's.
    #[tokio::test]
    async fn a_page_restored_on_another_site_keeps_its_messages() {
        // Given a tab that left a.test for b.test, whose frame of another
        // origin cleared its contexts
        let state = Arc::new(Mutex::new(LogState::default()));
        process_log_event(&committed("https://a.test/"), &state).await;
        process_log_event(&committed("https://b.test/"), &state).await;
        state.lock().await.push_message(stamped("b", 2000.0));
        let cleared = event("Runtime.executionContextsCleared", json!({}));
        process_event(&cleared, &state, &Feed::Frame).await;
        state.lock().await.push_message(stamped("b frame", 2500.0));
        assert_eq!(current_texts(&*state.lock().await), ["b", "b frame"]);
        // When a.test is restored and logs before its commit
        process_log_event(&cleared, &state).await;
        state
            .lock()
            .await
            .push_message(stamped("a restored", 3000.0));
        process_log_event(&committed("https://a.test/"), &state).await;
        // Then b.test's messages are cleared, and a.test's restore kept
        assert_eq!(texts(&state).await, ["a restored"]);
        assert_eq!(current_texts(&*state.lock().await), ["a restored"]);
    }

    /// #327 (Firefox): a page restored from the back-forward cache commits
    /// nothing: the document the watcher announces where the navigation
    /// under way goes is the current one from the navigation's start. What
    /// Firefox reports again of what it logged before it was left (with
    /// its stamp, from a new realm) is not listed twice, and a page that
    /// logs nothing restored counts nothing of the page before.
    #[test]
    fn a_restored_page_is_shown_without_a_commit() {
        let at = |text: &str, ms: f64, document: &str| ConsoleMessage {
            timestamp: ms,
            document: Some(document.to_string()),
            ..message(text)
        };
        // Given a tab that loaded clean.html, then show.html, which logged
        let mut state = LogState::default();
        state.on_navigation_committed("https://a.test/clean.html", None, Some(0.0));
        state.on_navigation_started("n2", 1000.0, "https://a.test/show.html");
        state.push_deduplicated(at("show load", 1010.0, "r1"));
        state.on_navigation_committed("https://a.test/show.html", Some("n2"), Some(1020.0));
        assert_eq!(current_texts(&state), ["show load"]);
        // When clean.html is restored: nothing logged, no commit
        state.on_navigation_started("n3", 2000.0, "https://a.test/clean.html");
        state.on_document_shown("https://a.test/clean.html");
        // Then the page before's messages are not the current document's
        assert!(current_texts(&state).is_empty());
        // When show.html is restored: its message again, then a new one
        state.on_navigation_started("n4", 3000.0, "https://a.test/show.html");
        state.push_deduplicated(at("show load", 1010.0, "r2"));
        state.push_deduplicated(at("show restored", 3010.0, "r2"));
        state.on_document_shown("https://a.test/show.html");
        state.push_deduplicated(at("show load", 1010.0, "r2"));
        // Then each is listed once, and the restore's is the current one's
        let texts: Vec<&str> = state.messages.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(texts, ["show load", "show restored"]);
        assert_eq!(current_texts(&state), ["show restored"]);
    }

    /// #330 (Chrome): what a restored page reports again after its commit
    /// (a frame of another origin watched anew), and the tab's copy of a
    /// watched worker's message (dropped, never kept), are told by their
    /// own stamp: not kept again. A message the tab never reported,
    /// stamped before the document was shown, is kept.
    #[tokio::test]
    async fn a_restored_page_reports_nothing_twice_after_its_commit() {
        // Given a tab on a.html, whose frame and watched worker W1 logged
        // (the tab's Log copy of the worker's message 0.02 ms after it)
        let state = Arc::new(Mutex::new(LogState::default()));
        process_log_event(&committed("https://a.test/a.html"), &state).await;
        state.lock().await.watch_worker("W1");
        state.lock().await.push_message(stamped("frame", 1000.0));
        state.lock().await.push_message(stamped("worker", 1010.0));
        let copy = event(
            "Log.entryAdded",
            json!({"entry": {"source": "worker", "level": "info", "text": "worker",
                "timestamp": 1010.02, "workerId": "W1"}}),
        );
        process_log_event(&copy, &state).await;
        // When it leaves for b.html and comes back to a.html, restored
        let cleared = event("Runtime.executionContextsCleared", json!({}));
        process_log_event(&cleared, &state).await;
        process_log_event(&committed("https://a.test/b.html"), &state).await;
        process_log_event(&cleared, &state).await;
        process_log_event(&committed("https://a.test/a.html"), &state).await;
        // And the worker's copy, unwatched now, and the frame's message are
        // reported again, then a late message of b.html never reported
        state.lock().await.forget_worker("W1");
        process_log_event(&copy, &state).await;
        state.lock().await.push_message(stamped("frame", 1000.0));
        state.lock().await.push_message(stamped("b late", 1500.0));
        // Then each is listed once
        assert_eq!(texts(&state).await, ["frame", "worker", "b late"]);
    }

    /// #331 (Firefox): what a restored page reports again is told from what
    /// the tab reported before, whatever a `clear` or the bound removed
    /// since: a message `get_console_logs` removed does not come back.
    #[test]
    fn a_restored_page_brings_back_nothing_cleared() {
        let at = |text: &str, ms: f64| ConsoleMessage {
            timestamp: ms,
            document: Some("r1".to_string()),
            ..message(text)
        };
        // Given a tab whose a.html logged, read with clear
        let mut state = LogState::default();
        state.on_navigation_started("n1", 1000.0, "https://a.test/a.html");
        state.push_deduplicated(at("a load", 1010.0));
        state.on_navigation_committed("https://a.test/a.html", Some("n1"), Some(1020.0));
        state.clear_returned(&[0]);
        // When it leaves for b.html and a.html is restored, reporting its
        // message again
        state.on_navigation_started("n2", 2000.0, "https://a.test/b.html");
        state.on_navigation_committed("https://a.test/b.html", Some("n2"), Some(2020.0));
        state.on_navigation_started("n3", 3000.0, "https://a.test/a.html");
        state.push_deduplicated(at("a load", 1010.0));
        state.on_document_shown("https://a.test/a.html");
        state.push_deduplicated(at("a load", 1010.0));
        // Then it is not listed again
        assert!(state.messages.is_empty(), "{:?}", state.messages);
    }

    /// #327 (Firefox): a document shown before its commit is the current
    /// one from its navigation's start, and its commit, which then only
    /// moves the tab to its site, does not start another; a document
    /// announced elsewhere than the navigation under way goes (a redirect)
    /// waits for the commit.
    #[test]
    fn a_document_shown_before_its_commit_is_the_current_one() {
        let at = |text: &str, ms: f64, document: &str| ConsoleMessage {
            timestamp: ms,
            document: Some(document.to_string()),
            ..message(text)
        };
        // Given a tab on a.test, and a navigation to b.test shown first
        let mut state = LogState::default();
        state.on_navigation_committed("https://a.test/", None, Some(0.0));
        state.push_deduplicated(at("a", 500.0, "ra"));
        state.on_navigation_started("n2", 1000.0, "https://b.test/");
        state.on_document_shown("https://b.test/");
        state.push_deduplicated(at("b", 1010.0, "rb"));
        // When it commits
        state.on_navigation_committed("https://b.test/", Some("n2"), Some(1020.0));
        // Then a.test's messages are cleared and b.test logged its own
        assert_eq!(current_texts(&state), ["b"]);
        assert_eq!(state.messages.len(), 1);
        // And a document announced at another URL than the navigation's
        // waits for its commit
        state.on_navigation_started("n3", 2000.0, "https://b.test/redirect");
        state.on_document_shown("https://c.test/");
        assert_eq!(current_texts(&state), ["b"]);
        state.on_navigation_committed("https://c.test/", Some("n3"), Some(2100.0));
        assert!(current_texts(&state).is_empty());
    }

    /// CON-03 / CON-07: same-document navigations keep the buffer; sibling
    /// subdomains of a public suffix are different sites.
    #[tokio::test]
    async fn hash_navigation_keeps_and_public_suffix_clears() {
        // Given a tab on a.github.io with one message
        let state = Arc::new(Mutex::new(LogState::default()));
        process_log_event(&committed("https://a.github.io/"), &state).await;
        state.lock().await.push_message(message("a"));
        // When it navigates within the document, nothing is cleared
        let hash = event(
            "Page.navigatedWithinDocument",
            serde_json::json!({"frameId": "F", "url": "https://a.github.io/#x"}),
        );
        process_log_event(&hash, &state).await;
        assert_eq!(texts(&state).await, ["a"]);
        // When it moves to b.github.io, the buffer is cleared
        process_log_event(&committed("https://b.github.io/"), &state).await;
        assert!(texts(&state).await.is_empty());
    }
}
