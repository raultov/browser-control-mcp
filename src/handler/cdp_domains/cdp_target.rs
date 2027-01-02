use crate::handler::DebuggerState;
use crate::handler::cdp_domains::debugger::frames::DebuggedFrame;
use crate::handler::cdp_domains::debugger::with_script_url;
use crate::handler::cdp_domains::own_world::{self, LastWorld};
use crate::handler::cdp_domains::page::leaving::{self, Leaving};
use crate::handler::cdp_domains::told::{Sessions, Told};
use crate::handler::debugging::{PauseLocation, Paused};
use crate::handler::dialogs::{Asked, DialogState, OpenDialog, unless_blocked};
use crate::handler::interruption::Interruption;
use cdp_browser_lite::{BrowserClient, CdpClient, CdpResult, EventFilter, Tab, WsResponse};
use rust_mcp_sdk::schema::CallToolError;
use serde::Serialize;
use serde_json::{Value, json};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast::Receiver;
use tokio::sync::{Mutex, OwnedMutexGuard};
use tokio::time::Instant;
use tokio_stream::{Stream, StreamExt};

/// Where a call's CDP commands go: a tab's session, or the browser
/// connection when no tab is registered.
#[derive(Clone)]
pub(crate) struct CdpTarget {
    connection: Connection,
    /// The debugger state of the tab (its parsed scripts), to name the
    /// script a pause stopped in: Chrome leaves `callFrames[].url` empty.
    debugger: Option<Arc<Mutex<DebuggerState>>>,
    /// The frame of another origin the call acts in, if any (see
    /// `frame_scope`).
    frame: Option<Arc<super::frame_scope::FrameRoute>>,
    /// The tab's dialog, kept from Chrome's events: a command the page
    /// must answer is not sent while one is open ([`Self::guarding`]), nor
    /// one Chrome holds while the tab is on its way to another page
    /// ([`Self::page_answers`]).
    dialog: Option<Arc<Mutex<DialogState>>>,
    /// The world its last snippet ran in ([`Self::put_snippet`]).
    world: Arc<LastWorld>,
    /// What its connection tells since its first input ([`Self::sent_input`]).
    told: Arc<Told>,
}

#[derive(Clone)]
enum Connection {
    Client(CdpClient),
    Tab(Tab),
}

impl std::fmt::Debug for CdpTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.connection {
            Connection::Client(_) => f.write_str("CdpTarget::Client"),
            Connection::Tab(t) => write!(
                f,
                "CdpTarget::Tab(target_id: {}, in_frame: {})",
                t.target_id(),
                self.frame.is_some()
            ),
        }
    }
}

impl CdpTarget {
    /// The browser connection.
    pub(crate) fn client(client: CdpClient) -> Self {
        Self::through(Connection::Client(client))
    }

    /// A tab's session.
    pub(crate) fn tab(tab: Tab) -> Self {
        Self::through(Connection::Tab(tab))
    }

    fn through(connection: Connection) -> Self {
        Self {
            connection,
            debugger: None,
            frame: None,
            dialog: None,
            world: Arc::default(),
            told: Arc::default(),
        }
    }

    /// The target with its tab's debugger state, so pauses that interrupt a
    /// call name their script.
    pub(crate) fn with_debugger(mut self, state: Arc<Mutex<DebuggerState>>) -> Self {
        self.debugger = Some(state);
        self
    }

    /// The debugger state of its tab.
    pub(crate) fn debugger(&self) -> Option<Arc<Mutex<DebuggerState>>> {
        self.debugger.clone()
    }

    /// The target without that state, for one that the state itself holds, and without
    /// what its connection told, which keeps its events.
    pub(crate) fn apart(mut self) -> Self {
        self.debugger = None;
        self.told = Arc::default();
        self
    }

    /// The target refusing, while `dialog` says a JavaScript dialog is open
    /// on the tab, the commands its page must answer
    /// ([`needs_the_page`]): a tool is refused before it starts while one
    /// is open (`BrowserSession::target`), and this refuses the commands
    /// it sends once a dialog opened between two of them (a page's timer:
    /// no event announces it again). Chrome answers such a command once
    /// the dialog closes (the call waited for the 10 s command timeout),
    /// or at once for input, which it drops (measured on Chrome 158: a
    /// drag then reported a drop the page never got).
    pub(crate) fn guarding(mut self, dialog: Arc<Mutex<DialogState>>) -> Self {
        self.dialog = Some(dialog);
        self
    }

    /// The target sending its commands whatever the tab's dialog state
    /// says: for a flow that closes what blocks the page itself, before
    /// the tab's listeners saw it closed (`--local` sending a page that is
    /// not local back to about:blank).
    pub(crate) fn unguarded(&self) -> Self {
        Self {
            dialog: None,
            ..self.clone()
        }
    }

    /// The dialog open on the tab, when the target guards against one.
    pub(crate) async fn open_dialog(&self) -> Option<OpenDialog> {
        self.dialog.as_ref()?.lock().await.open.clone()
    }

    /// Where the tab goes, when it is on its way to another page.
    pub(crate) async fn leaving(&self) -> Option<Leaving> {
        self.dialog.as_ref()?.lock().await.leaves.clone()
    }

    /// Waits for the page to answer, when the tab is on its way to another
    /// ([`leaving`]): the one that comes, once it is parsed, or the one shown
    /// when none does. For as long as a call does ([`Leaving::until`]), or until
    /// `limit`; then where the tab goes, and nothing may be asked of the page.
    pub(crate) async fn page_answers(&self, limit: Option<Instant>) -> Result<(), Leaving> {
        self.page_comes(limit).await?;
        self.page_parsed(limit).await;
        Ok(())
    }

    /// Waits for the page that has just come to be parsed, until `limit` and
    /// for [`leaving::PARSED`] at most: it is asked, as its events may be read
    /// later than its answer. One that comes meanwhile is waited for as well,
    /// as a page may go on to another at once, for as long as two take at most.
    async fn page_parsed(&self, limit: Option<Instant>) {
        let Some(state) = self.dialog.as_ref().filter(|_| self.frame.is_none()) else {
            return;
        };
        let last = Instant::now() + 2 * leaving::PARSED;
        let limit = limit.map_or(last, |limit| limit.min(last));
        while Instant::now() < limit {
            let (since, blocked) = {
                let state = state.lock().await;
                (state.parsing, state.open.is_some())
            };
            let Some(since) = since.filter(|_| !blocked) else {
                return;
            };
            let over = since + leaving::PARSED;
            // Paused in the debugger as it loads, it is parsed no further.
            let done = self.is_paused().await
                || self.answers_by(limit.min(over)).await == Some(false)
                || Instant::now() >= over;
            let mut state = state.lock().await;
            if done && state.parsing == Some(since) {
                state.parsing = None;
                return;
            }
            drop(state);
            tokio::time::sleep(PARSE_POLL).await;
        }
    }

    /// Waits for the tab's way to another page to end, or for `limit`.
    async fn page_comes(&self, limit: Option<Instant>) -> Result<(), Leaving> {
        let (mut limit, mut unanswered) = (limit, false);
        // Again when it has gone on to another meanwhile.
        while let Some(leaving) = self.leaving().await {
            let until = *limit.get_or_insert_with(|| leaving.until());
            if Instant::now() >= until {
                // Of a question asked: a call that asks over and over would
                // else keep the page from being asked ever again.
                if unanswered {
                    self.asked(&leaving, None).await;
                }
                return Err(leaving);
            }
            let answered = tokio::select! {
                biased;
                answered = self.answers_by(until) => answered,
                () = self.over(&leaving) => continue,
            };
            // A frame of another process says nothing of the tab's.
            if answered.is_some() && self.frame.is_some() {
                return Ok(());
            }
            unanswered = answered.is_none();
            if !unanswered {
                self.asked(&leaving, answered).await;
            }
        }
        Ok(())
    }

    /// Whether the page that answers by `until` is still being parsed; `None`
    /// when none does.
    async fn answers_by(&self, until: Instant) -> Option<bool> {
        let question = json!({"expression": leaving::ASK, "silent": true});
        let ask = self.routed(EVALUATE, question);
        match tokio::time::timeout_at(until, ask).await {
            Err(_) | Ok(Err(cdp_browser_lite::CdpError::Timeout { .. })) => None,
            Ok(answer) => {
                let state = answer.ok().and_then(|reply| reply.result);
                Some(state.is_some_and(|state| state["result"]["value"] == leaving::PARSING))
            }
        }
    }

    /// Waits until the tab is on the way `leaving` tells no more, as its events
    /// tell: Chrome answers nothing in the session of a frame that is gone.
    async fn over(&self, leaving: &Leaving) {
        while self.leaving().await.is_some_and(|now| now.is(leaving)) {
            tokio::time::sleep(LEFT_POLL).await;
        }
    }

    /// [`Self::page_answers`] before `method`, if Chrome holds that: the error of
    /// one that is not sent.
    pub(crate) async fn page_first(&self, method: &str) -> CdpResult<()> {
        if !leaving::holds(method) {
            return Ok(());
        }
        // On the heap, as it asks a page of a frame through this again.
        let answers = Box::pin(self.page_answers(None)).await;
        let stopped = format!("the call stopped before {method}, which");
        answers.map_err(|leaving| unsent(leaving.unsent(&stopped)))
    }

    /// The tab's frame of another origin `frame_id`, when the server watches it.
    pub(crate) async fn watched_frame(&self, frame_id: &str) -> Option<DebuggedFrame> {
        let frames = self.debugger.as_ref()?.lock().await.debugged_frames();
        frames.into_iter().find(|frame| frame.target_id == frame_id)
    }

    /// The tab's frame of another origin the server watches in `session`.
    pub(crate) async fn frame_in(&self, session: &str) -> Option<Self> {
        let frames = self.debugger.as_ref()?.lock().await.debugged_frames();
        let frame = frames
            .iter()
            .find(|frame| frame.tab.session_id() == session);
        frame.map(|frame| frame.target())
    }

    /// Keeps whether a page answered on a tab that was `leaving`, and is still
    /// being parsed ([`Self::answers_by`]): the tab is then on its way no more,
    /// though no event told.
    async fn asked(&self, leaving: &Leaving, answered: Option<bool>) {
        let Some(state) = &self.dialog else { return };
        let mut state = state.lock().await;
        let Some(now) = state.leaves.as_mut().filter(|now| now.is(leaving)) else {
            return;
        };
        match answered {
            Some(parsing) => {
                (state.leaves, state.parsing) = (None, parsing.then(Instant::now));
            }
            None => now.unanswered(),
        }
    }

    /// Runs `work`, which asks the page something, unless the tab is on its way
    /// to another for `patience` meanwhile: Chrome may hold what it asked.
    pub(crate) async fn unless_left<T>(
        &self,
        patience: Duration,
        work: impl Future<Output = T>,
    ) -> Result<T, Leaving> {
        let left = async {
            loop {
                match self.leaving().await {
                    Some(leaving) if leaving.elapsed() >= patience => return leaving,
                    _ => tokio::time::sleep(LEFT_POLL).await,
                }
            }
        };
        unless(left, work).await
    }

    /// `error`, of a call the page did not answer in time, with what explains
    /// it when the tab, or one of `frames` (ids of frames of another origin in
    /// its page), is on its way to another page.
    pub(crate) async fn explained(&self, error: String, frames: &[String]) -> String {
        let mut leaving = self.leaving().await;
        for frame in frames {
            if leaving.is_none()
                && let Some(frame) = self.watched_frame(frame).await
            {
                leaving = frame.page.lock().await.leaves.clone();
            }
        }
        match leaving {
            Some(leaving) => leaving.explaining(error),
            None => error,
        }
    }

    /// Stops the tab's way to another page, for a call that has it leave
    /// anyway: the page it shows then answers what the call sets first. Where
    /// it went, for one that fails after this; `None` when it stopped none, as
    /// one that shows a dialog.
    pub(crate) async fn stay(&self) -> Option<Leaving> {
        let leaving = self.leaving().await?;
        let stop = self.send_raw_command("Page.stopLoading", json!({}));
        stop.await.ok()?;
        // Its events may come later, and a question of before stands no more.
        if let Some(state) = &self.dialog
            && let Some(now) = &mut state.lock().await.leaves
        {
            now.may_answer();
        }
        Some(leaving)
    }

    /// The target acting in a frame of another origin of its tab: script
    /// runs there, mouse events land there (see `frame_scope`).
    pub(crate) fn in_frame(mut self, route: super::frame_scope::FrameRoute) -> Self {
        self.frame = Some(Arc::new(route));
        self.world = Arc::default();
        self.told = Arc::default();
        self
    }

    /// The turn of a call that turns on `DOM` and `CSS` in the tab, or in a
    /// frame of it, to hold until it turned them off: of two calls sent at once
    /// one did for the other, and Chrome announces the stylesheets only as `CSS`
    /// goes on. Not a session of the call's own: as one ends, Chrome puts back
    /// the CSS media type the tab emulates.
    pub(crate) async fn styles_turn(&self) -> Option<OwnedMutexGuard<()>> {
        let turn = self.debugger.as_ref()?.lock().await.reading_styles.clone();
        Some(turn.lock_owned().await)
    }

    /// Focuses each `<iframe>` from the page down to the frame of another
    /// origin the target acts in, in its parent, as a parent may hand the
    /// focus to a frame (#165). `false` when the target acts in no such
    /// frame: nothing was done.
    pub(crate) async fn focus_frame_owners(&self) -> bool {
        match &self.frame {
            Some(route) => {
                route.focus_owners().await;
                true
            }
            None => false,
        }
    }

    /// The tab's session (`None` for the browser connection).
    pub(crate) fn page_tab(&self) -> Option<&Tab> {
        match &self.connection {
            Connection::Tab(t) => Some(t),
            Connection::Client(_) => None,
        }
    }

    /// Whether the tab's page crashed and none was loaded since: its
    /// renderer answers nothing until then.
    pub(crate) async fn is_crashed(&self) -> bool {
        match &self.dialog {
            Some(dialog) => dialog.lock().await.crashed,
            None => false,
        }
    }

    /// Whether something may pause the tab: a breakpoint, an exception, a step.
    pub(crate) async fn may_pause(&self) -> bool {
        match &self.debugger {
            Some(state) => state.lock().await.may_pause(),
            None => false,
        }
    }

    /// Whether the tab is paused in the debugger (a pause it keeps; the
    /// ones the debugger listener skips are never recorded).
    pub(crate) async fn is_paused(&self) -> bool {
        self.paused().await.is_some()
    }

    /// Where the tab is stopped in the debugger, if it is (its script
    /// named from the tab's parsed scripts).
    pub(crate) async fn paused(&self) -> Option<Paused> {
        let state = self.debugger.as_ref()?.lock().await;
        state.paused_call_frame_id.as_ref()?;
        let location = state.paused_at.clone();
        Some(Paused(location.map(|at| with_script_url(at, &state))))
    }

    /// Where what the target acts in is stopped in the debugger, if it is: the page,
    /// or a frame of another origin. Each runs on while the other is paused, unless
    /// Chrome has both in one process, as it does two frames of a site.
    pub(crate) async fn paused_here(&self) -> Option<Paused> {
        let (_, paused) = self.pause_here().await?;
        Some(paused)
    }

    /// [`Self::paused_here`], with the number of that pause.
    async fn pause_here(&self) -> Option<(u64, Paused)> {
        let state = self.debugger.as_ref()?;
        let tab = Self {
            frame: None,
            ..self.clone()
        };
        let mut threads = state.lock().await.paused_threads(&tab);
        if threads.is_empty() {
            return None;
        }
        let own = self.scripts_in();
        // Its own thread: nothing to ask Chrome.
        if let Some(own) = threads.iter().position(|(it, ..)| it.scripts_in() == own) {
            let (_, number, paused) = threads.swap_remove(own);
            return Some((number, paused));
        }
        // On the heap, as each is a command.
        let here = Box::pin(self.isolate()).await?;
        for (thread, number, paused) in threads {
            if Box::pin(thread.isolate()).await.as_ref() == Some(&here) {
                return Some((number, paused));
            }
        }
        None
    }

    /// The id of the JavaScript isolate the target acts in, one for each process
    /// of Chrome's; `None` when it does not say it within [`ISOLATE_WAIT`], as a page
    /// on its way to a slow server, which answers nothing meanwhile.
    async fn isolate(&self) -> Option<String> {
        let said = self.send_raw_command("Runtime.getIsolateId", json!({}));
        let said = tokio::time::timeout(ISOLATE_WAIT, said).await.ok()?;
        let id = said.ok()?.result?.get("id")?.as_str()?.to_string();
        Some(id)
    }

    /// Where a pause of the tab is resumed: the frame of another origin its
    /// state says paused, else the tab itself.
    pub(crate) async fn paused_target(&self) -> Self {
        match &self.debugger {
            Some(state) => state.lock().await.paused_target(self),
            None => self.clone(),
        }
    }

    /// The tab's CDP target id, also the id of the frame of its page (`None`
    /// for the browser connection).
    pub(crate) fn tab_target_id(&self) -> Option<&str> {
        self.page_tab().map(Tab::target_id)
    }

    /// The sessions of the tab: its own, and those of its watched frames of
    /// another origin.
    pub(crate) async fn sessions(&self) -> Vec<String> {
        let frames = match &self.debugger {
            Some(state) => state.lock().await.debugged_frames(),
            None => Vec::new(),
        };
        let tabs = self.page_tab().into_iter();
        let tabs = tabs.chain(frames.iter().map(|frame| &frame.tab));
        tabs.map(|tab| tab.session_id().to_string()).collect()
    }

    /// Sends a command. A JavaScript dialog the page opens meanwhile, or a
    /// debugger pause its code hits, blocks the page, so the command would
    /// wait for a timeout: it fails at once instead, with a `ProtocolError`
    /// under `dialogs::INTERRUPTED_ERROR_CODE` whose message says why.
    pub(crate) async fn send_raw_command<P: Serialize>(
        &self,
        method: &str,
        params: P,
    ) -> CdpResult<WsResponse> {
        self.send_interruptible(method, params)
            .await
            .unwrap_or_else(|interruption| Err(interrupted_error(&interruption, method)))
    }

    /// Evaluates a snippet of the server's (`params` as `Runtime.evaluate`
    /// takes them) in the world the server has in the page ([`own_world`]),
    /// where none of the page's names is seen, as [`Self::send_raw_command`]
    /// sends a command. A `Runtime.evaluate` sent by that one runs among the
    /// page's scripts: only the agent's code does, with what reads its value and
    /// the little that only they know (`frame_scope::outlined`). So does a
    /// snippet on the browser connection, while no tab is registered: nothing
    /// says which frame its page is.
    pub(crate) async fn evaluate_own(&self, params: Value) -> CdpResult<WsResponse> {
        let evaluated = self.evaluate_own_interruptible(params).await;
        evaluated.unwrap_or_else(|stopped| Err(interrupted_error(&stopped, EVALUATE)))
    }

    /// [`Self::evaluate_own`], or what interrupted it, as
    /// [`Self::send_interruptible`]. A page that is paused answers a snippet, but
    /// for one that waits for what the page runs: that one is stopped then also by
    /// a pause of before, which no event tells.
    pub(crate) async fn evaluate_own_interruptible(
        &self,
        params: Value,
    ) -> Result<CdpResult<WsResponse>, Interruption> {
        let waits = params["awaitPromise"] == true;
        let evaluated = self.evaluate_own_once(params);
        if !waits {
            return evaluated.await;
        }
        // On the heap: what waits is most of it, and few snippets do.
        let evaluated = Box::pin(unless(self.until_held(Duration::ZERO), evaluated)).await;
        evaluated.unwrap_or_else(|Paused(at)| Err(Interruption::Paused(at)))
    }

    /// Runs `work`, which waits for what the page runs, unless a dialog blocks it, or a
    /// pause has held it for [`PAUSE_SETTLE`], by the tab's state. A command is stopped
    /// by what comes from when it listens on ([`Self::send_raw_command`]): a pause of
    /// just before is known by that state alone, and Chrome settles no promise
    /// meanwhile, so what awaited one waited for all its time (#466).
    pub(crate) async fn unless_blocked<T>(
        &self,
        work: impl Future<Output = T>,
    ) -> Result<T, Interruption> {
        let blocked = async {
            tokio::select! {
                Paused(at) = self.until_held(PAUSE_SETTLE) => Interruption::Paused(at),
                open = self.until_dialog() => Interruption::Dialog(open),
            }
        };
        // On the heap, as in `send_interruptible`.
        unless(blocked, Box::pin(work)).await
    }

    /// Waits until a dialog is open on the tab, by its state.
    async fn until_dialog(&self) -> OpenDialog {
        loop {
            if let Some(open) = self.open_dialog().await {
                return open;
            }
            tokio::time::sleep(HELD_POLL).await;
        }
    }

    /// Waits until one pause has held what the target acts in for `lasting`, by the
    /// tab's state.
    async fn until_held(&self, lasting: Duration) -> Paused {
        let mut held: Option<(u64, Instant)> = None;
        loop {
            let now = self.pause_here().await;
            let number = now.as_ref().map(|(number, _)| *number);
            let same = held.filter(|(held, _)| Some(*held) == number);
            held = same.or_else(|| Some((number?, Instant::now())));
            if let Some((_, paused)) = now
                && held.is_some_and(|(_, since)| since.elapsed() >= lasting)
            {
                return paused;
            }
            tokio::time::sleep(HELD_POLL).await;
        }
    }

    /// [`Self::evaluate_own_interruptible`], stopped by what comes from now on.
    async fn evaluate_own_once(
        &self,
        params: Value,
    ) -> Result<CdpResult<WsResponse>, Interruption> {
        let evaluate = Box::pin(async {
            match (&self.connection, &self.frame) {
                (Connection::Client(c), _) => {
                    let snippet = own_world::of_a_snippet(params);
                    c.send_raw_command(EVALUATE, snippet).await
                }
                (Connection::Tab(t), None) => {
                    own_world::evaluate(t, t.target_id(), params, &self.world).await
                }
                (Connection::Tab(_), Some(frame)) => frame.evaluate_own(params, &self.world).await,
            }
        });
        self.interruptible(EVALUATE, evaluate).await
    }

    /// The id of the world the server's snippets run in ([`own_world`]) in the
    /// tab's page, for a command that takes it; `None` when the page does not
    /// say it.
    pub(crate) async fn own_world(&self) -> Option<u64> {
        let tab = self.page_tab()?;
        let world = Box::pin(own_world::id(tab, tab.target_id()));
        let asked = self.interruptible("Page.createIsolatedWorld", world);
        asked.await.ok()?.ok()
    }

    /// Runs `expression`, a snippet that puts back what an earlier one of the
    /// call changed in the page ([`Self::put`]): in the world that one ran in,
    /// when the page cannot answer now.
    pub(crate) async fn put_snippet(&self, expression: &str) {
        let params = json!({ "expression": expression });
        if self.leaving().await.is_none() {
            let done = self.evaluate_own(params.clone()).await;
            if !done.is_err_and(|error| crate::handler::dialogs::interrupted(&error)) {
                return;
            }
        }
        let mut params = own_world::of_a_snippet(params);
        match (&self.connection, self.world.id()) {
            // No snippet ran, so none changed anything.
            (Connection::Tab(_), None) => return,
            (_, Some(world)) => params["contextId"] = json!(world),
            (Connection::Client(_), None) => {}
        }
        self.queue_raw_command(EVALUATE, params);
    }

    /// Writes `method` without waiting for its reply, for a page that
    /// cannot answer now (a dialog or a debugger pause blocks it, or its tab
    /// is on its way to another), or may not by when Chrome gets it: Chrome
    /// runs it once a page answers again. No reply slot is kept, so a page
    /// that stays blocked leaks nothing (cdp-lite 0.3.2). Best effort: a
    /// closed connection has nothing to put back.
    pub(crate) fn queue_raw_command(&self, method: &str, params: Value) {
        let _ = match (&self.connection, &self.frame) {
            (Connection::Client(c), _) => c.send_raw_command_no_reply(method, params),
            (Connection::Tab(t), None) => t.send_raw_command_no_reply(method, params),
            (Connection::Tab(t), Some(frame)) => {
                let session = frame.session_of(t, method);
                session.send_raw_command_no_reply(method, params)
            }
        };
    }

    /// Sends what a call leaves for the tab's next pages too, or puts back,
    /// whose answer nobody reads. It is waited for, as what comes next may
    /// need it, unless a dialog blocks the page or the tab is on its way to
    /// another: Chrome then keeps it until a page answers. Whether it is done,
    /// or kept: `false` when Chrome refused it.
    pub(crate) async fn put(&self, method: &str, params: Value) -> bool {
        if self.leaving().await.is_none() {
            match self.send_raw_command(method, params.clone()).await {
                Ok(_) => return true,
                Err(error) if !crate::handler::dialogs::interrupted(&error) => return false,
                Err(_) => {}
            }
        }
        self.queue_raw_command(method, params);
        true
    }

    /// Sends a command to the session it is for: the tab's, or that of the
    /// frame the call acts in.
    async fn routed<P: Serialize>(&self, method: &str, params: P) -> CdpResult<WsResponse> {
        match (&self.connection, &self.frame) {
            (Connection::Client(c), _) => c.send_raw_command(method, params).await,
            (Connection::Tab(t), None) => t.send_raw_command(method, params).await,
            (Connection::Tab(t), Some(frame)) => {
                let params = serde_json::to_value(params)?;
                frame.send(t, method, params).await
            }
        }
    }

    /// Sends a command, or says what interrupted it (see `send_raw_command`),
    /// for input actions whose effect happened anyway. One Chrome would hold,
    /// as the tab is on its way to another page, goes once a page answers, or
    /// is refused, unsent ([`Self::page_answers`]). So is an input while something
    /// blocks the page ([`Self::sent_input`]).
    pub(crate) async fn send_interruptible<P: Serialize>(
        &self,
        method: &str,
        params: P,
    ) -> Result<CdpResult<WsResponse>, Interruption> {
        // On the heap: what waits for it below holds it several times over, and
        // so did the call of every tool, once per command it sends.
        let send = Box::pin(async {
            if is_input(method) {
                crate::handler::stay_local::acts().await;
            }
            self.routed(method, params).await
        });
        self.interruptible(method, send).await
    }

    /// Runs `send`, which sends `method`, as [`Self::send_interruptible`] says.
    async fn interruptible<T>(
        &self,
        method: &str,
        send: impl Future<Output = CdpResult<T>>,
    ) -> Result<CdpResult<T>, Interruption> {
        if !needs_the_page(method) {
            return Ok(send.await);
        }
        // Listening first: a dialog that opens from here on is an event.
        let events = self.interruptions().await;
        let send = async {
            self.page_first(method).await?;
            send.await
        };
        if dropped_while_blocked(method) {
            return self.sent_input(method, send, events).await;
        }
        if let Some(open) = self.open_dialog().await {
            return Ok(Err(interrupted_error(&Interruption::Dialog(open), method)));
        }
        self.raced_guarding(method, send, events).await
    }

    /// Runs `send`, which sends the page the input `method`, unless a dialog is open
    /// or the tab is paused, as one is that blocked since the call began: Chrome
    /// answers it at once then, as if it were done, and drops it
    /// ([`Interruption::Missed`]). What the connection tells from the first input of the
    /// call on says whether it did, nearly always, in its order ([`Told`]), and the tab's
    /// state what came just before that, also once it is answered, as the task that keeps
    /// it may have had yet to read that.
    async fn sent_input<T>(
        &self,
        method: &str,
        send: impl Future<Output = CdpResult<T>>,
        events: EventStream,
    ) -> Result<CdpResult<T>, Interruption> {
        let of = self.told_by();
        self.told.listen(|| self.events());
        if let Some(by) = self.told.so_far(of) {
            return Err(self.missed(by).await);
        }
        self.unblocked().await?;
        let answered = self.raced(method, self.told.noting(send), events).await?;
        if answered.is_err() {
            return Ok(answered);
        }
        if let Some(by) = self.told.at_the_answer(of) {
            return Err(self.missed(by).await);
        }
        let state = self.unblocked().await;
        match self.told.so_far(of) {
            // It came after the answer: the page got the input.
            Some(_) => Ok(answered),
            None => state.map(|()| answered),
        }
    }

    /// The events of every session of its connection, from now on.
    fn events(&self) -> Receiver<WsResponse> {
        match &self.connection {
            Connection::Client(client) => client.subscribe(),
            Connection::Tab(tab) => tab.client().subscribe(),
        }
    }

    /// The sessions that tell what blocks what the target acts in.
    fn told_by(&self) -> Sessions<'_> {
        Sessions {
            dialogs: self.page_tab().map(Tab::session_id),
            pauses: self.scripts_in(),
        }
    }

    /// The session that the scripts of what the target acts in run in: its tab's, or
    /// that of a frame of another origin.
    pub(crate) fn scripts_in(&self) -> Option<&str> {
        let tab = self.page_tab()?;
        let frame = self.frame.as_deref();
        let session = frame.map_or(tab, |frame| frame.session_of(tab, EVALUATE));
        Some(session.session_id())
    }

    /// That the page missed an input as it was blocked `by` something: a pause as the
    /// tab's state has it, which names the script of a frame's too.
    async fn missed(&self, by: Interruption) -> Interruption {
        let by = match (self.kept(by).await, self.paused().await) {
            (Interruption::Paused(_), Some(Paused(at))) => Interruption::Paused(at),
            (by, _) => by,
        };
        Interruption::Missed(Box::new(by))
    }

    /// What blocks what the target acts in, by the tab's state: a dialog, or a pause.
    pub(crate) async fn blocked_by(&self) -> Option<Interruption> {
        if let Some(open) = self.open_dialog().await {
            return Some(Interruption::Dialog(open));
        }
        // On the heap: it asks Chrome by a command of its own.
        let Paused(at) = Box::pin(self.paused_here()).await?;
        Some(Interruption::Paused(at))
    }

    /// Fails when something blocks what the target acts in ([`Self::blocked_by`]).
    async fn unblocked(&self) -> Result<(), Interruption> {
        let by = self.blocked_by().await;
        by.map_or(Ok(()), |by| Err(Interruption::Missed(Box::new(by))))
    }

    /// Runs `work` (one command, or a `call` made of several such as a
    /// wait) unless the page opens a dialog or pauses in the debugger
    /// meanwhile, also between its commands: then what interrupted it.
    pub(crate) async fn race_interruptions<T>(
        &self,
        call: &str,
        work: impl Future<Output = T>,
    ) -> Result<T, Interruption> {
        // On the heap, as in `send_interruptible`: a wait holds a whole call.
        let work = Box::pin(work);
        let events = self.interruptions().await;
        self.raced(call, work, events).await
    }

    /// Runs `work`, a `call` that sends its commands to the tab's session
    /// itself and not through this target (the frames' reads, `frame_scope`),
    /// failing as a command sent here does: at once, naming what blocks the
    /// page. A dialog that opened meanwhile was waited for until the command
    /// timeout, up to three times (30 s). A tab on its way to another page is
    /// waited for once.
    pub(crate) async fn reading<T>(
        &self,
        call: &str,
        work: impl Future<Output = Result<T, CallToolError>>,
    ) -> Result<T, CallToolError> {
        // Listening first: a dialog that opens from here on is an event.
        let events = self.interruptions().await;
        if let Some(open) = self.open_dialog().await {
            return Err(CallToolError::from_message(open.opened_during(call)));
        }
        let work = Box::pin(work);
        let work = async {
            let unread = |leaving: Leaving| CallToolError::from_message(leaving.unsent(call));
            Box::pin(self.page_answers(None)).await.map_err(unread)?;
            self.unless_left(leaving::WAIT, work)
                .await
                .map_err(unread)?
        };
        let outcome = self.raced_guarding(call, work, events).await;
        outcome.unwrap_or_else(|stopped| Err(CallToolError::from_message(stopped.during(call))))
    }

    /// The events that say the page stopped answering, from now on: a
    /// dialog, a debugger pause, a crash, its tab closing.
    async fn interruptions(&self) -> EventStream {
        let frames = match &self.debugger {
            Some(state) => state.lock().await.frame_events.subscribe(),
            None => tokio::sync::broadcast::channel(1).1,
        };
        // The frames' too: a call can make a frame of another origin pause.
        let debugger = super::debugger::frames::debugger_events(self, frames);
        // `Inspector`: the page crashed, or its tab closed (ISSUE-102).
        let events = self
            .on_domain("Page")
            .merge(debugger)
            .merge(self.on_domain("Inspector"))
            .merge(self.detached());
        Box::pin(events)
    }

    /// [`Self::race_interruptions`] against `events`, listened to since
    /// before `work` was sent.
    async fn raced<T>(
        &self,
        call: &str,
        work: impl Future<Output = T>,
        events: EventStream,
    ) -> Result<T, Interruption> {
        // The outcome is not held across the await below: a tool's error (a
        // possible `T`) is not `Send`.
        let stopped = match unless_interrupted(work, events, call).await {
            Ok(outcome) => return Ok(outcome),
            Err(stopped) => stopped,
        };
        Err(self.kept(stopped).await)
    }

    /// [`Self::raced`] for a `call` refused while a dialog is open: also
    /// unless the tab's state tells of one late. A dialog announced just
    /// before the call listened is in none of its `events`, nor in the state
    /// it read first when the task that keeps that is behind: the capture of
    /// an element whose page opens one as it scrolls waited 10 s for the
    /// command timeout (1 in 4 on a debug build).
    async fn raced_guarding<T>(
        &self,
        call: &str,
        work: impl Future<Output = T>,
        events: EventStream,
    ) -> Result<T, Interruption> {
        let told_late = async {
            if let Some(state) = &self.dialog
                && let Some(open) = Asked::read(state).await.dialog
            {
                return open;
            }
            std::future::pending().await
        };
        let raced = unless(told_late, self.raced(call, work, events)).await;
        raced.unwrap_or_else(|open| Err(Interruption::Dialog(open)))
    }

    /// `stopped` once the tab has it: a pause, with its script's URL, and a
    /// dialog in the tab's state, which refuses the next command. The task
    /// that keeps that state reads the same event, and a tool that goes on
    /// after a command a dialog stopped (`capture_screenshot`, whose first one
    /// only tells whether the page is shown) sent its next one before it did
    /// 1 time in 4, to wait 10 s for the command timeout.
    async fn kept(&self, stopped: Interruption) -> Interruption {
        match stopped {
            Interruption::Paused(location) => Interruption::Paused(self.recorded(location).await),
            Interruption::Dialog(opened) => {
                if let Some(state) = &self.dialog {
                    Asked::read(state).await;
                }
                Interruption::Dialog(opened)
            }
            other => other,
        }
    }

    /// `location`, where the tab is pausing, with its script's URL from the tab's
    /// parsed scripts, once the tab's state has the pause ([`RECORD_WAIT`] at most),
    /// unless it drops it.
    async fn recorded(&self, location: Option<PauseLocation>) -> Option<PauseLocation> {
        let Some(state) = &self.debugger else {
            return location;
        };
        let deadline = Instant::now() + RECORD_WAIT;
        loop {
            {
                let state = state.lock().await;
                let has = state.paused_call_frame_id.is_some() || !state.may_pause();
                if has || Instant::now() >= deadline {
                    return location.map(|at| with_script_url(at, &state));
                }
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// The browser connection's `Target.detachedFromTarget` of the tab's own
    /// session: a page another page opened (a popup) gets no
    /// `Inspector.detached` when it closes, and this is then the only word
    /// that it did (#209). None for the browser connection.
    fn detached(&self) -> EventStream {
        let Connection::Tab(tab) = &self.connection else {
            return Box::pin(tokio_stream::empty());
        };
        let session = tab.session_id().to_string();
        let ours = move |event: &CdpResult<WsResponse>| {
            event.as_ref().is_ok_and(|event| {
                let params = event.params.as_ref();
                event.session_id.is_none()
                    && event.method.as_deref() == Some(SESSION_DETACHED)
                    && params.and_then(|p| p["sessionId"].as_str()) == Some(session.as_str())
            })
        };
        Box::pin(tab.client().on_domain("Target").filter(ours))
    }

    /// The events of `domain` of every session of the browser connection, the
    /// tab's and any other's: each says its own.
    pub(crate) fn on_domain_of_all(&self, domain: &'static str) -> EventFilter {
        match &self.connection {
            Connection::Client(client) => client.on_domain(domain),
            Connection::Tab(tab) => tab.client().on_domain(domain),
        }
    }

    /// The events of `domain`, from where its commands go: in a frame of
    /// another origin its document's are the frame's, the others the tab's.
    pub(crate) fn on_domain(&self, domain: &'static str) -> EventFilter {
        let frame = self.frame.as_ref();
        if let Some(events) = frame.and_then(|frame| frame.on_domain(domain)) {
            return events;
        }
        match &self.connection {
            Connection::Client(c) => c.on_domain(domain),
            Connection::Tab(t) => t.on_domain(domain),
        }
    }
}

/// The command that evaluates a script.
const EVALUATE: &str = "Runtime.evaluate";

/// A session of a target attached for a call: detached when dropped, so
/// calls do not pile up sessions in the browser.
pub(crate) struct Attached(Tab);

impl Attached {
    /// Attaches one to `target_id`, over the connection of `tab`.
    pub(crate) async fn to(target_id: &str, tab: &Tab) -> CdpResult<Self> {
        let browser = BrowserClient::from_client(tab.client().clone());
        browser.attach(target_id).await.map(Self)
    }

    /// The session.
    pub(crate) fn session(&self) -> &Tab {
        &self.0
    }
}

impl Drop for Attached {
    fn drop(&mut self) {
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let tab = self.0.clone();
            runtime.spawn(async move {
                let _ = tab.detach().await;
            });
        }
    }
}

/// The domains Chrome's browser process answers itself, also while a
/// dialog or a debugger pause blocks the page ([`needs_the_page`]).
const BROWSER_DOMAINS: [&str; 6] = [
    "Browser.", "Fetch.", "IO.", "Storage.", "Target.", "Tracing.",
];

/// The commands of the other domains the browser process answers itself:
/// closing a dialog, reading the tab's history (where it committed),
/// bringing the tab to the front, the cookies and the emulated position.
const BROWSER_COMMANDS: [&str; 10] = [
    "Emulation.clearGeolocationOverride",
    "Emulation.setGeolocationOverride",
    "Network.deleteCookies",
    "Network.getAllCookies",
    "Network.getCookies",
    "Network.setCookie",
    "Page.bringToFront",
    "Page.getNavigationHistory",
    "Page.handleJavaScriptDialog",
    "Page.resetNavigationHistory",
];

/// Whether Chrome needs the page to answer `method`: it then answers once
/// a dialog that blocks the page is closed. The others (measured on
/// Chrome 158 with an `alert` open, each answering within 3 ms) the
/// browser process answers itself: nothing interrupts them and an open
/// dialog does not refuse them. A dialog that opened just after `load`
/// interrupted the history read, and `navigate` then took the URL it was
/// given for the one the tab ended on, so `--local` let a redirect's
/// remote target stay (#123); and a mocked request must be answered
/// whatever the page shows. `Page.navigate` and `Page.reload` answer too,
/// but the dialog they open (a `beforeunload`) is theirs to report, and
/// mouse and key events answer because Chrome drops them: all need the
/// page.
fn needs_the_page(method: &str) -> bool {
    !BROWSER_COMMANDS.contains(&method)
        && !BROWSER_DOMAINS
            .iter()
            .any(|domain| method.starts_with(domain))
}

/// Whether `method` acts on the page as a person does.
fn is_input(method: &str) -> bool {
    method.starts_with("Input.") || method == "DOM.setFileInputFiles"
}

/// Whether Chrome drops `method`, answering at once as if it were done, when a dialog
/// is open or the page is paused in the debugger: the mouse, the keys, the text and
/// the wheel (measured on Chrome 158).
fn dropped_while_blocked(method: &str) -> bool {
    method.starts_with("Input.")
}

/// How long an input has to be answered once a dialog opened: one that Chrome dropped
/// for it is at once (0.1 ms, measured on Chrome 158), and one whose handler opened it
/// only as it closes.
#[cfg(not(test))]
const DROPPED_WAIT: Duration = Duration::from_millis(50);
/// Long, as the tests' browser shares their thread, and a busy machine has both wait.
#[cfg(test)]
const DROPPED_WAIT: Duration = Duration::from_secs(1);

/// How long a command that a pause stopped waits for the tab's state to have it.
const RECORD_WAIT: Duration = Duration::from_millis(100);

/// How long a pause must last to interrupt a command: the debugger listener
/// resumes the pauses a tab does not keep (a page's own `debugger;` while it
/// has no breakpoint, see `debugger::start_debugger_listener`) within a
/// round trip or two, and the command then answers.
const PAUSE_SETTLE: Duration = Duration::from_millis(200);

/// What an event of the target says about a pending command.
enum Blocker {
    /// A JavaScript dialog opened.
    Dialog(OpenDialog),
    /// The page paused in the debugger (where, when the event says).
    Paused(Option<PauseLocation>),
    /// The page runs again.
    Resumed,
    /// The page crashed, or its tab closed: the command will not answer.
    Gone(Interruption),
}

/// A stream of CDP events, of whichever kind.
type EventStream = std::pin::Pin<Box<dyn Stream<Item = CdpResult<WsResponse>> + Send>>;

/// What the browser connection says when a session ends with its target.
const SESSION_DETACHED: &str = "Target.detachedFromTarget";

/// The `Inspector.detached` reason of a page whose renderer went away: Chrome
/// 156 sends it for a page closing itself, and for a renderer that died.
pub(crate) const RENDERER_GONE: &str = "Render process gone.";

/// Whether an `Inspector.detached` (its `params`) means the page is gone:
/// its tab closed (`target_closed`, or `Render process gone.`, which Chrome
/// 156 sends for a page closing itself), not another client taking the
/// inspector over (`replaced_with_devtools`, `canceled_by_user`).
pub(crate) fn detached_for_good(params: Option<&Value>) -> bool {
    let reason = params
        .and_then(|p| p["reason"].as_str())
        .unwrap_or_default();
    !matches!(reason, "replaced_with_devtools" | "canceled_by_user")
}

/// The blocker `event` announces; pauses and resumes only when `pauses`.
fn blocker(event: &CdpResult<WsResponse>, pauses: bool) -> Option<Blocker> {
    let event = event.as_ref().ok()?;
    let params = event.params.as_ref();
    match event.method.as_deref()? {
        "Page.javascriptDialogOpening" => {
            params.map(|p| Blocker::Dialog(OpenDialog::from_chrome(p)))
        }
        "Debugger.paused" if pauses => Some(Blocker::Paused(
            params.and_then(super::debugger::pause_location),
        )),
        "Debugger.resumed" if pauses => Some(Blocker::Resumed),
        "Inspector.targetCrashed" => Some(Blocker::Gone(Interruption::Crashed)),
        "Inspector.detached" if detached_for_good(params) => {
            Some(Blocker::Gone(Interruption::Closed))
        }
        // Only the tab's own session's (see `CdpTarget::detached`).
        SESSION_DETACHED if event.session_id.is_none() => Some(Blocker::Gone(Interruption::Closed)),
        _ => None,
    }
}

/// How long `call`, a CDP method or a tool's whole call, has to end once the page
/// paused. A page that is paused answers what is asked of it, unless it is what was
/// asked that it is paused in: an outline, which takes longer on a long page, so
/// ends though a frame, or what a timer left, pauses meanwhile.
fn pause_settle(call: &str) -> Duration {
    match call {
        "snapshot" | "find_in_snapshot" => Duration::from_secs(1),
        _ => PAUSE_SETTLE,
    }
}

/// Runs `command` (CDP `method`, or a tool's whole `call`) unless `events`
/// (the `Page` and `Debugger` events of its target) announce a dialog, or a
/// debugger pause that is still there after [`pause_settle`], first: then
/// that is returned. An input that is answered all the same may have been dropped, which
/// [`CdpTarget::sent_input`] tells.
async fn unless_interrupted<T>(
    command: impl Future<Output = T>,
    mut events: impl Stream<Item = CdpResult<WsResponse>> + Unpin,
    method: &str,
) -> Result<T, Interruption> {
    // Debugger commands answer while paused, and a step pauses on purpose.
    let pauses = !method.starts_with("Debugger.");
    tokio::pin!(command);
    loop {
        let input = dropped_while_blocked(method);
        let (by, more) = match unless_blocked(&mut command, &mut events, |e| blocker(e, pauses))
            .await
        {
            Ok(reply) => return Ok(reply),
            Err(Blocker::Dialog(opened)) if input => (Interruption::Dialog(opened), DROPPED_WAIT),
            Err(Blocker::Dialog(opened)) => return Err(Interruption::Dialog(opened)),
            Err(Blocker::Gone(gone)) => return Err(gone),
            Err(Blocker::Resumed) => continue,
            Err(Blocker::Paused(at)) => (Interruption::Paused(at), pause_settle(method)),
        };
        let settle = tokio::time::timeout(more, &mut command);
        return match unless_blocked(settle, &mut events, |e| blocker(e, true)).await {
            Ok(Ok(reply)) => Ok(reply),
            Err(Blocker::Dialog(opened)) => Err(Interruption::Dialog(opened)),
            Err(Blocker::Gone(gone)) => Err(gone),
            Err(Blocker::Resumed) => continue,
            Err(Blocker::Paused(next)) => Err(Interruption::Paused(next)),
            Ok(Err(_elapsed)) => Err(by),
        };
    }
}

/// What `work` gives, unless `stopped` is done first.
async fn unless<T, S>(
    stopped: impl Future<Output = S>,
    work: impl Future<Output = T>,
) -> Result<T, S> {
    tokio::select! {
        biased;
        done = work => Ok(done),
        why = stopped => Err(why),
    }
}

/// How often a tab is asked whether it paused, or opened a dialog, while a call
/// waits for what its page runs.
const HELD_POLL: Duration = Duration::from_millis(50);

/// How long a page is waited for to say which process it is in, to tell whether a
/// pause of another one holds it.
const ISOLATE_WAIT: Duration = Duration::from_secs(1);

/// How often a tab is asked whether it left while a call reads its page, or
/// has got there.
const LEFT_POLL: Duration = Duration::from_millis(50);

/// How often a page that has just come is asked whether it is parsed.
const PARSE_POLL: Duration = Duration::from_millis(10);

/// The error of CDP `method`, which `interruption` left unfinished, or unsent:
/// a dialog open by then opened since the tool started, which one open before
/// refuses, and what the tool did may be why (#438: `set_offline` was answered
/// as if the dialog had been open before it, and nothing done).
fn interrupted_error(interruption: &Interruption, method: &str) -> cdp_browser_lite::CdpError {
    unsent(interruption.during(method))
}

/// The error of a command the page cannot answer now, which `message` says
/// whole.
fn unsent(message: String) -> cdp_browser_lite::CdpError {
    cdp_browser_lite::CdpError::ProtocolError {
        code: crate::handler::dialogs::INTERRUPTED_ERROR_CODE,
        message,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handler::cdp_domains::tests::make_event;

    /// `Debugger.paused` at 0-based line 3, column 2 of script 35, without
    /// a URL in the call frame (Chrome 156 leaves it empty).
    fn paused() -> CdpResult<WsResponse> {
        let frame = json!({"callFrameId": "f1", "url": "", "location": {"scriptId": "35", "lineNumber": 3, "columnNumber": 2}});
        Ok(make_event(
            "Debugger.paused",
            json!({"reason": "other", "hitBreakpoints": ["bp"], "callFrames": [frame]}),
        ))
    }

    fn resumed() -> CdpResult<WsResponse> {
        Ok(make_event("Debugger.resumed", json!({})))
    }

    /// The error text `send_raw_command` gives an interrupted command.
    fn message(outcome: Result<CdpResult<u32>, Interruption>) -> String {
        let Err(interruption) = outcome else {
            panic!("expected an interruption, got {outcome:?}");
        };
        let error = interrupted_error(&interruption, "Input.dispatchMouseEvent");
        assert!(crate::handler::dialogs::interrupted(&error));
        let cdp_browser_lite::CdpError::ProtocolError { message, .. } = error else {
            unreachable!("an interruption is a protocol error");
        };
        message
    }

    /// The reply of a command nothing interrupted.
    fn answered(outcome: Result<CdpResult<u32>, Interruption>) -> Option<u32> {
        outcome.ok().and_then(Result::ok)
    }

    /// A dialog that opened between two commands of a tool (a page's
    /// timer: the tool started with none open) refuses the commands the
    /// page must answer, at once and unsent, naming the dialog: Chrome
    /// answered them once the dialog closed (the call waited for the 10 s
    /// command timeout), or dropped them and answered (a key, a mouse
    /// move: the tool reported an input the page never got). What the
    /// browser process answers itself is still sent.
    #[tokio::test]
    async fn a_dialog_already_open_refuses_what_the_page_must_answer() {
        use crate::handler::cdp_domains::tests::{mock_handler, spawn_recording_mock};
        // Given a tool's target, then a dialog a page's timer opened
        let mock = spawn_recording_mock().await;
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        let target = session.target(None).await.unwrap();
        let alert = json!({"type": "alert", "message": "late"});
        let dialog = session.dialog_state(None).unwrap();
        dialog.lock().await.open = Some(OpenDialog::from_chrome(&alert));
        mock.clear_commands();
        // When the tool sends a key, an evaluation and a history read
        let key = json!({"type": "keyDown", "key": "a"});
        let key = target.send_raw_command("Input.dispatchKeyEvent", key).await;
        let evaluated = target.send_interruptible("Runtime.evaluate", json!({"expression": "1"}));
        let evaluated = evaluated.await;
        let history = target.send_raw_command("Page.getNavigationHistory", json!({}));
        let history = history.await;
        // Then the first two are refused naming the dialog, which opened since
        // the tool started (#438), and were not sent
        let open = Interruption::Dialog(OpenDialog::from_chrome(&alert));
        for (refused, says) in [
            (
                key,
                Interruption::Missed(Box::new(open.clone())).during("Input.dispatchKeyEvent"),
            ),
            (evaluated.unwrap(), open.during("Runtime.evaluate")),
        ] {
            let error = refused.unwrap_err();
            assert!(crate::handler::dialogs::interrupted(&error));
            assert_eq!(crate::handler::cdp_failure("CDP Error", &error), says);
        }
        assert!(mock.commands_named("Input.dispatchKeyEvent").is_empty());
        assert!(mock.commands_named("Runtime.evaluate").is_empty());
        // And the history, which the browser process answers, is read
        assert!(history.is_ok());
        assert_eq!(mock.commands_named("Page.getNavigationHistory").len(), 1);
        // And once the dialog is closed the page's commands go again
        dialog.lock().await.open = None;
        let key = json!({"type": "keyUp", "key": "a"});
        assert!(
            target
                .send_raw_command("Input.dispatchKeyEvent", key)
                .await
                .is_ok()
        );
    }

    /// #443: a snippet of the server's runs in its own world of the page, what
    /// only the page's scripts can say among them, as the agent's code does. A
    /// dialog refuses the snippet as it does a command, naming the evaluation.
    #[tokio::test]
    async fn snippets_run_apart_from_the_pages_scripts() {
        use crate::handler::cdp_domains::tests::{
            OWN_WORLD, mock_handler, register_tab_on, spawn_recording_mock,
        };
        // Given a tab
        let mock = spawn_recording_mock().await;
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        register_tab_on(&session, mock.http_port).await;
        let target = session.target(None).await.unwrap();
        mock.clear_commands();
        // When a snippet and a question to the page's scripts are evaluated
        crate::handler::snippet_value(&target, "1").await.unwrap();
        crate::handler::page_value(&target, "2").await.unwrap();
        // Then only the first is in the server's world
        let sent = mock.commands_named("Runtime.evaluate");
        let named = own_world::named("1");
        let own = json!({"expression": named, "returnByValue": true, "contextId": OWN_WORLD});
        let page = json!({"expression": "2", "returnByValue": true, "silent": true});
        assert_eq!([&sent[0].params, &sent[1].params], [&own, &page]);
        // And with a dialog open neither is sent, nor is the world asked for
        let alert = json!({"type": "alert", "message": "late"});
        let dialog = session.dialog_state(None).unwrap();
        dialog.lock().await.open = Some(OpenDialog::from_chrome(&alert));
        mock.clear_commands();
        let refused = crate::handler::snippet_value(&target, "1").await;
        let refused = refused.unwrap_err().to_string();
        let opened = OpenDialog::from_chrome(&alert).opened_during("Runtime.evaluate");
        assert_eq!(refused, opened);
        assert_eq!(target.own_world().await, None);
        assert!(mock.commands().is_empty(), "{:?}", mock.commands());
    }

    /// #432: an input event and the files of an upload act on the page (what
    /// `--local` checks of it ends), a script does not, nor what is refused as
    /// a dialog is open.
    #[tokio::test]
    async fn input_acts_on_the_page_unless_refused() {
        use crate::handler::cdp_domains::tests::{mock_handler, spawn_recording_mock};
        use crate::handler::stay_local::tests::acted;
        let mock = spawn_recording_mock().await;
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        let target = session.target(None).await.unwrap();
        let send = |method: &'static str| target.send_raw_command(method, json!({}));
        assert!(acted(send("Input.dispatchKeyEvent")).await);
        assert!(acted(send("DOM.setFileInputFiles")).await);
        assert!(!acted(send("Runtime.evaluate")).await);
        let alert = json!({"type": "alert", "message": "late"});
        let dialog = session.dialog_state(None).unwrap();
        dialog.lock().await.open = Some(OpenDialog::from_chrome(&alert));
        assert!(!acted(send("Input.dispatchKeyEvent")).await);
    }

    /// The commands the browser process answers itself are the measured
    /// ones: a mocked request is answered and the cookies read whatever
    /// the page shows; input, script and emulation need the page.
    #[test]
    fn only_the_browsers_own_commands_do_not_need_the_page() {
        for method in [
            "Fetch.fulfillRequest",
            "Fetch.continueRequest",
            "Target.closeTarget",
            "Browser.grantPermissions",
            "Network.getCookies",
            "Page.handleJavaScriptDialog",
            "Page.getNavigationHistory",
            "IO.read",
        ] {
            assert!(!needs_the_page(method), "{method}");
        }
        for method in [
            "Runtime.evaluate",
            "Input.dispatchMouseEvent",
            "Input.dispatchKeyEvent",
            "Emulation.setFocusEmulationEnabled",
            "Network.getResponseBody",
            "Network.enable",
            "Page.navigate",
            "Page.captureScreenshot",
            "Debugger.resume",
            "DOM.describeNode",
        ] {
            assert!(needs_the_page(method), "{method}");
        }
    }

    /// ISSUE-1: a pause the command's own code hits (a click on a button
    /// whose handler has a breakpoint) fails the command at once, saying
    /// where the page stopped, instead of after the 10 s command timeout.
    #[tokio::test]
    async fn pause_interrupts_a_blocked_command() {
        // Given a command Chrome will not answer and a pause that stays
        let blocked = std::future::pending::<CdpResult<u32>>();
        let events = tokio_stream::iter([paused()]);
        // When it runs
        let run = unless_interrupted(blocked, events, "Input.dispatchMouseEvent");
        let outcome = tokio::time::timeout(std::time::Duration::from_secs(2), run).await;
        // Then it fails within the settle window, naming the location
        let message = message(outcome.expect("the command waited for the pause"));
        assert!(
            message.starts_with("The page paused in the debugger at script 35 line 3, column 2 (0-based) while running Input.dispatchMouseEvent:"),
            "{message}"
        );
    }

    /// What a pause at [`paused`], and an alert, stop a command with.
    fn stoppers() -> [(WsResponse, Interruption); 2] {
        let alert = json!({"type": "alert", "message": "7"});
        let dialog = Interruption::Dialog(OpenDialog::from_chrome(&alert));
        let pause = paused().unwrap();
        let at = super::super::debugger::pause_location(pause.params.as_ref().unwrap());
        [
            (pause, Interruption::Paused(at)),
            (make_event("Page.javascriptDialogOpening", alert), dialog),
        ]
    }

    /// #463: Chrome answers at once, as if it were done, the input that it drops as the
    /// page is blocked, and says first what blocks it. The next one is not sent, until the
    /// page runs again. What blocks a frame of another origin drops no input of the page.
    #[tokio::test]
    async fn an_input_answered_by_a_blocked_page_was_dropped() {
        let ends = ["Debugger.resumed", "Page.javascriptDialogClosed"];
        for ((told, stopper), end) in stoppers().into_iter().zip(ends) {
            let missed = Interruption::Missed(Box::new(stopper));
            two_inputs(&told, end, (None, Err(missed))).await;
            two_inputs(&told, end, (Some("FRAME"), Ok(()))).await;
        }
    }

    /// Of two inputs whose page is blocked while the first is on its way, as the session
    /// `from` (`None`: the page's) has `told` before its answer, each has this `outcome`,
    /// and one that comes after the event `end` is made.
    async fn two_inputs(
        told: &WsResponse,
        end: &str,
        (from, outcome): (Option<&str>, Result<(), Interruption>),
    ) {
        use crate::handler::cdp_domains::tests::{
            mock_handler, register_tab_on, spawn_recording_mock,
        };
        const INPUT: &str = "Input.dispatchMouseEvent";
        // Given a page that is blocked as an input is on its way
        let mock = spawn_recording_mock().await;
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        register_tab_on(&session, mock.http_port).await;
        let target = session.target(None).await.unwrap();
        let input = async || {
            let answered = target.send_interruptible(INPUT, json!({})).await;
            answered.map(|answered| assert!(answered.is_ok()))
        };
        let (method, params) = (told.method.as_deref(), told.params.clone());
        let from = from.or(target.page_tab().map(Tab::session_id));
        mock.emit(method.unwrap(), params.unwrap(), from);
        // When it is sent two, Then it got both, or missed them and the second did not go
        let outcomes = (input().await, input().await);
        assert_eq!(outcomes, (outcome.clone(), outcome.clone()), "{told:?}");
        let sent = if outcome.is_ok() { 2 } else { 1 };
        assert_eq!(mock.commands_named(INPUT).len(), sent, "{told:?}");
        // And it gets those that come once it runs again
        mock.emit(end, json!({}), from);
        let again = async {
            while input().await.is_err() {
                tokio::task::yield_now().await;
            }
        };
        let again = tokio::time::timeout(Duration::from_secs(2), again).await;
        assert!(again.is_ok(), "{told:?}");
    }

    /// #463: an input that is not answered is what blocked the page, and a page answers
    /// the other commands while it is paused.
    #[tokio::test]
    async fn an_input_that_is_not_answered_blocked_the_page() {
        for (told, stopper) in stoppers() {
            let events = tokio_stream::iter([Ok(told)]);
            let held = std::future::pending::<CdpResult<u32>>();
            let run = unless_interrupted(held, events, "Input.dispatchMouseEvent").await;
            assert_eq!(run.unwrap_err(), stopper);
        }
        let later = async {
            tokio::time::sleep(Duration::from_millis(10)).await;
            Ok(7)
        };
        let run = unless_interrupted(later, tokio_stream::iter([paused()]), EVALUATE).await;
        assert_eq!(answered(run), Some(7));
    }

    /// #463: what waits for the page to run (for its next frame) is stopped by a pause of
    /// before too, which no event tells: the tab's state does.
    #[tokio::test]
    async fn a_pause_of_before_stops_a_wait() {
        use crate::handler::cdp_domains::tests::{mock_handler, spawn_recording_mock};
        // Given a tab that runs, which stops no wait
        let mock = spawn_recording_mock().await;
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        let target = session.target(None).await.unwrap();
        let held =
            |within: Duration| tokio::time::timeout(within, target.until_held(Duration::ZERO));
        assert!(held(HELD_POLL * 3).await.is_err());
        // When it is paused, Then it stops them
        let state = session.debugger_state(None).unwrap();
        state.lock().await.paused_call_frame_id = Some("f1".into());
        assert_eq!(held(Duration::from_secs(2)).await, Ok(Paused(None)));
    }

    /// #466: a pause of a frame is not told of the page when Chrome does not say which
    /// process each is in, and it is asked no longer than [`ISOLATE_WAIT`], as a page that
    /// leaves for a slow server answers nothing.
    #[tokio::test]
    async fn a_process_that_is_not_told_is_no_match() {
        use crate::handler::cdp_domains::frame_scope::tests::with_a_watched_frame;
        use crate::handler::cdp_domains::tests::on_own_runtime;
        use cdp_browser_lite::test_support::mock_devtools::{MockDevTools, MockWsBehavior};
        // Given a page whose frame of another origin alone is paused
        let mock = on_own_runtime(|| MockDevTools::start(MockWsBehavior::StayOpen));
        let (handler, frame) = with_a_watched_frame(mock).await;
        let session = handler.session(None).await.unwrap();
        let target = session.target(None).await.unwrap();
        let state = session.debugger_state(None).unwrap();
        let mut paused = state.lock().await;
        paused.paused_call_frame_id = Some("c1".into());
        paused.paused_frame = Some(frame);
        drop(paused);
        assert!(target.is_paused().await);
        assert!(target.paused_here().await.is_none());
        // When Chrome tells the process of neither, Then the page is not taken as paused
        mock.respond_with("Runtime.getIsolateId", |_| json!({}));
        assert!(target.paused_here().await.is_none());
        // And when it does not answer, that is known in time
        mock.respond_with("Runtime.getIsolateId", |_| {
            std::thread::sleep(ISOLATE_WAIT * 4);
            json!({"id": "1"})
        });
        let asked = tokio::time::timeout(ISOLATE_WAIT * 2, target.paused_here());
        assert!(asked.await.expect("known in time").is_none());
    }

    /// ISSUE-102 / ISSUE-90 (Chrome): a command whose page crashes, or
    /// whose tab closes, ends at once saying so (it waited for the 10 s
    /// command timeout).
    #[tokio::test]
    async fn a_crash_or_a_closing_ends_a_blocked_command() {
        let cases = [
            (
                make_event("Inspector.targetCrashed", json!({})),
                Interruption::Crashed,
            ),
            (
                make_event(
                    "Inspector.detached",
                    json!({"reason": "Render process gone."}),
                ),
                Interruption::Closed,
            ),
            (
                make_event(SESSION_DETACHED, json!({"sessionId": "S", "targetId": "T"})),
                Interruption::Closed,
            ),
        ];
        for (event, expected) in cases {
            let blocked = std::future::pending::<CdpResult<u32>>();
            let run =
                unless_interrupted(blocked, tokio_stream::iter([Ok(event)]), "Runtime.evaluate");
            let outcome = tokio::time::timeout(std::time::Duration::from_secs(1), run).await;
            assert_eq!(outcome.expect("ended at once").unwrap_err(), expected);
        }
        // Another client taking the inspector over does not end it
        let taken = make_event(
            "Inspector.detached",
            json!({"reason": "replaced_with_devtools"}),
        );
        let later = async {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            Ok(7)
        };
        let outcome =
            unless_interrupted(later, tokio_stream::iter([Ok(taken)]), "Runtime.evaluate").await;
        assert_eq!(answered(outcome), Some(7));
        let crashed = Interruption::Crashed.during("Runtime.evaluate");
        assert!(
            crashed.contains("crashed") && crashed.contains("reload"),
            "{crashed}"
        );
    }

    /// #209 (Chrome): a call on a popup ends at once when the popup closes,
    /// Chrome saying so only on the browser connection (its session ends);
    /// another session ending (a frame's, another tab's) does not end it.
    #[tokio::test]
    async fn a_closing_popup_ends_a_call_on_it() {
        use crate::handler::cdp_domains::tests::spawn_recording_mock;
        // Given a call on a tab that will not answer
        let mock = spawn_recording_mock().await;
        let address = format!("127.0.0.1:{}", mock.http_port);
        let browser =
            cdp_browser_lite::BrowserClient::connect(&address, std::time::Duration::from_secs(2))
                .await
                .unwrap();
        let tab = browser.attach("T-popup").await.unwrap();
        let session = tab.session_id().to_string();
        let target = CdpTarget::tab(tab);
        let blocked = std::future::pending::<()>();
        let run = target.race_interruptions("wait_for", blocked);
        // When another session ends, then the tab's own
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            let other = json!({"sessionId": "OTHER", "targetId": "T-frame"});
            mock.emit(SESSION_DETACHED, other, None);
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            let ours = json!({"sessionId": session, "targetId": "T-popup"});
            mock.emit(SESSION_DETACHED, ours, None);
        });
        let started = std::time::Instant::now();
        let outcome = tokio::time::timeout(std::time::Duration::from_secs(2), run).await;
        // Then the call ends then, saying the tab closed
        assert_eq!(outcome.expect("ended at once"), Err(Interruption::Closed));
        assert!(started.elapsed() >= std::time::Duration::from_millis(150));
    }

    /// ISSUE-1: a pause the debugger listener resumes at once (a page's own
    /// `debugger;` while the tab has no breakpoint) does not fail the
    /// command, which answers once the page runs again.
    #[tokio::test]
    async fn resumed_pause_keeps_the_command() {
        // Given a pause followed by its resume, and a command answering later
        let events = tokio_stream::iter([paused(), resumed()]);
        let later = async {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            Ok(7)
        };
        // When it runs
        let outcome = unless_interrupted(later, events, "Input.dispatchMouseEvent").await;
        // Then its result is kept
        assert_eq!(answered(outcome), Some(7));
    }

    /// #123: Chrome answers the tab's history while a dialog blocks the
    /// page, so a dialog opening meanwhile does not fail the read of where
    /// the tab committed (navigate then took the URL it was given for the
    /// one the tab ended on, and --local let a remote page stay).
    #[tokio::test]
    async fn dialogs_do_not_interrupt_the_history_read() {
        use crate::handler::cdp_domains::tests::{
            committed_url, mock_handler, spawn_recording_mock,
        };
        use std::sync::atomic::{AtomicBool, Ordering};
        // Given a tab whose page keeps opening dialogs
        let mock = spawn_recording_mock().await;
        committed_url(mock, "http://127.0.0.2:8/late.html");
        let handler = mock_handler(mock.http_port);
        let target = handler.session(None).await.unwrap();
        let target = target.target(None).await.unwrap();
        let _ = target.send_raw_command("Page.enable", json!({})).await;
        let enabled = mock.commands_named("Page.enable");
        let session = enabled.last().and_then(|c| c.session_id.clone());
        let stop = Arc::new(AtomicBool::new(false));
        let flooding = stop.clone();
        let alert =
            json!({"type": "alert", "message": "late", "url": "http://127.0.0.2:8/late.html"});
        tokio::spawn(async move {
            while !flooding.load(Ordering::SeqCst) {
                mock.emit(
                    "Page.javascriptDialogOpening",
                    alert.clone(),
                    session.as_deref(),
                );
                tokio::task::yield_now().await;
            }
        });
        // When the history is read again and again
        let mut failed = Vec::new();
        for _ in 0..50 {
            let read = target.send_raw_command("Page.getNavigationHistory", json!({}));
            if let Err(error) = read.await {
                failed.push(error.to_string());
            }
        }
        stop.store(true, Ordering::SeqCst);
        // Then every read answered
        assert!(
            failed.is_empty(),
            "{} failed: {:?}",
            failed.len(),
            failed.first()
        );
    }

    /// ISSUE-1: debugger commands are not interrupted by a pause (a step
    /// pauses on purpose; `step_over` waits for it itself).
    #[tokio::test]
    async fn debugger_commands_ignore_pauses() {
        let events = tokio_stream::iter([paused()]);
        let later = async {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            Ok(7)
        };
        let outcome = unless_interrupted(later, events, "Debugger.stepOver").await;
        assert_eq!(answered(outcome), Some(7));
    }

    /// ISSUE-10: a pause that interrupts a call names its script from the
    /// tab's parsed scripts (Chrome leaves the frame's URL empty).
    #[tokio::test]
    async fn interrupting_pause_names_its_script() {
        // Given a tab that parsed script 35 from http://a/cart.js
        let mock = crate::handler::cdp_domains::tests::spawn_recording_mock().await;
        let handler = crate::handler::cdp_domains::tests::mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        let target = session.target(None).await.unwrap();
        let parsed = json!({"scriptId": "35", "hash": "h", "url": "http://a/cart.js"});
        let state = session.debugger_state(None).unwrap();
        crate::handler::cdp_domains::debugger::process_debugger_event(
            &make_event("Debugger.scriptParsed", parsed),
            &state,
        )
        .await;
        // When a call the page will not answer is interrupted by a pause in it
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            let paused = paused().unwrap().params.unwrap();
            mock.emit("Debugger.paused", paused, None);
        });
        let blocked = std::future::pending::<()>();
        let run = target.race_interruptions("click_element", blocked);
        let outcome = tokio::time::timeout(std::time::Duration::from_secs(2), run).await;
        // Then the pause has the script's URL and id
        let Ok(Err(Interruption::Paused(Some(at)))) = outcome else {
            panic!("expected a pause, got {outcome:?}");
        };
        assert_eq!(at.url.as_deref(), Some("http://a/cart.js"));
        assert_eq!(at.script_id.as_deref(), Some("35"));
    }

    /// A read that goes to the tab's session itself (`snapshot`, a frame's
    /// lookup) ends at once when the page opens a dialog, naming it (it
    /// waited 30 s), is not started while one is open, and else answers.
    #[tokio::test]
    async fn a_dialog_ends_a_read_of_the_frames() {
        use crate::handler::cdp_domains::tests::{mock_handler, spawn_recording_mock};
        // Given a tab, and a read its page will not answer
        let mock = spawn_recording_mock().await;
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        let target = session.target(None).await.unwrap();
        let answered = target.reading("snapshot", async { Ok(7) }).await;
        assert_eq!(answered.unwrap(), 7);
        let blocked = || std::future::pending::<Result<u32, CallToolError>>();
        // When the page opens a dialog meanwhile
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let opening = json!({"type": "confirm", "message": "late"});
            mock.emit("Page.javascriptDialogOpening", opening, None);
        });
        let run = target.reading("snapshot", blocked());
        let outcome = tokio::time::timeout(Duration::from_secs(2), run).await;
        // Then it fails then, naming the dialog and the tool
        let error = outcome.expect("ended at once").unwrap_err().to_string();
        assert!(
            error.starts_with(
                "The page opened a JavaScript confirm dialog (\"late\") while running snapshot"
            ),
            "{error}"
        );
        // And with the dialog still open the next one is refused unsent
        let state = session.dialog_state(None).unwrap();
        for _ in 0..100 {
            if state.lock().await.open.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let run = target.reading("snapshot", blocked());
        let outcome = tokio::time::timeout(Duration::from_secs(2), run).await;
        let error = outcome.expect("refused at once").unwrap_err().to_string();
        assert!(
            error.starts_with(
                "The page opened a JavaScript confirm dialog (\"late\") while running snapshot"
            ),
            "{error}"
        );
    }

    /// A command a dialog stopped ends once the tab's state has the dialog,
    /// so the one a tool sends next is refused at once, unsent: sent before
    /// that, `capture_screenshot`'s waited 10 s for its timeout.
    #[tokio::test]
    async fn the_command_after_one_a_dialog_stopped_is_refused() {
        use crate::handler::cdp_domains::tests::{mock_handler, spawn_recording_mock};
        // Given a page that opens a dialog, and a state that has it 50 ms
        // after its event
        let mock = spawn_recording_mock().await;
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        let state = Arc::new(Mutex::new(DialogState::default()));
        let target = session.target(None).await.unwrap();
        let target = target.guarding(state.clone());
        tokio::spawn(async move {
            let opening = json!({"type": "alert", "message": "late"});
            let opened = Some(OpenDialog::from_chrome(&opening));
            tokio::time::sleep(Duration::from_millis(50)).await;
            mock.emit("Page.javascriptDialogOpening", opening, None);
            tokio::time::sleep(Duration::from_millis(50)).await;
            state.lock().await.announced(opened);
        });
        // When a tool goes on after the command the dialog stopped
        let blocked = std::future::pending::<()>();
        let stopped = target.race_interruptions("a look", blocked).await;
        assert!(matches!(stopped, Err(Interruption::Dialog(_))));
        mock.clear_commands();
        let next = target.send_raw_command("Page.captureScreenshot", json!({}));
        let next = next.await.unwrap_err().to_string();
        // Then its next one names the dialog, and was not sent
        assert!(
            next.contains("alert dialog (\"late\") while running"),
            "{next}"
        );
        assert!(mock.commands_named("Page.captureScreenshot").is_empty());
    }

    /// A dialog that opened between two commands of a tool ends the second as
    /// soon as the tab's state has it, naming it: no event says it again, and
    /// the capture of an element whose page opens one as it scrolls waited
    /// 10 s for the command timeout. So it ends a read of the frames.
    #[tokio::test]
    async fn a_dialog_the_state_tells_late_ends_the_command() {
        use crate::handler::cdp_domains::tests::{mock_handler, on_own_runtime};
        use cdp_browser_lite::test_support::mock_devtools::{MockDevTools, MockWsBehavior};
        // Given a page that answers after 3 s, and the state of its tab, told
        // of a dialog 50 ms after a command is sent
        let mock = on_own_runtime(|| MockDevTools::start(MockWsBehavior::StayOpen));
        mock.respond_with("Page.captureScreenshot", |_| {
            std::thread::sleep(Duration::from_secs(3));
            json!({})
        });
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        let target = session.target(None).await.unwrap();
        let state = session.dialog_state(None).unwrap();
        let told = async || {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let opening = json!({"type": "alert", "message": "scrolled"});
            let opened = Some(OpenDialog::from_chrome(&opening));
            state.lock().await.announced(opened);
        };
        let started = std::time::Instant::now();
        // When a tool waits for a capture, or for what the frames say
        let capture = target.send_raw_command("Page.captureScreenshot", json!({}));
        let (capture, ()) = tokio::join!(capture, told());
        state.lock().await.announced(None);
        let read = async {
            tokio::time::sleep(Duration::from_secs(3)).await;
            Ok(7)
        };
        let (read, ()) = tokio::join!(target.reading("snapshot", read), told());
        // Then both end, naming the dialog
        assert!(started.elapsed() < Duration::from_secs(2));
        let opened = "The page opened a JavaScript alert dialog (\"scrolled\") while running";
        for (ended, call) in [
            (capture.unwrap_err().to_string(), "Page.captureScreenshot"),
            (read.unwrap_err().to_string(), "snapshot"),
        ] {
            assert!(ended.contains(&format!("{opened} {call}")), "{ended}");
        }
    }

    /// AUD-EV-05: a dialog still interrupts a command, quoting it.
    #[tokio::test]
    async fn dialog_still_interrupts_a_command() {
        let blocked = std::future::pending::<CdpResult<u32>>();
        let dialog = make_event(
            "Page.javascriptDialogOpening",
            json!({"type": "confirm", "message": "Delete?"}),
        );
        let events = tokio_stream::iter([Ok(dialog)]);
        let outcome = unless_interrupted(blocked, events, "Input.dispatchMouseEvent").await;
        assert!(message(outcome).contains("confirm dialog (\"Delete?\")"));
    }
}
