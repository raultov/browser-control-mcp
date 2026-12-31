//! The media and the network throttling `emulate` sets on Firefox (#366).
//!
//! WebDriver BiDi has the colour scheme only. Reduced motion, print media
//! and the throttling go over the debugger (RDP), to two actors of the
//! watcher the tab's debugger already has (a second debugger of the tab
//! would share it, and detaching one stops the other's resources):
//! `target-configuration` for the media, and `network-parent` for the
//! throttling, which Firefox applies only while the watcher watches the
//! network events. Firefox keeps both across the tab's navigations and in
//! its frames, and drops them with the debugger's connection.

use super::debugger::{TabDebugger, with_debugger};
use super::session::{FirefoxSession, FirefoxTab};
use super::{page, protocol_error, rdp_protocol_error};
use crate::backend::error::BackendError;
use crate::handler::cdp_domains::page::emulate::{EmulateTool, Emulation, NetworkThrottling};
use bidi_browser_lite::bidi_lite::error::codes;
use bidi_browser_lite::{BidiError, Debugger, Tab};
use serde_json::{Map, Value, json};
use std::time::Duration;
use tokio::sync::MutexGuard;

/// The watcher resource Firefox throttles with. Nothing reads its packets:
/// the tab's requests are listed from WebDriver BiDi's.
const NETWORK_EVENT: &str = "network-event";

/// Mends the queue in which Firefox's developer tools hold the throttled
/// responses (`NetworkThrottleManager`, as Firefox 162 has it), for as long as
/// that Firefox runs, once. It gives them in their order, and:
/// - the end of one whose page is gone with its process, as the tab left for
///   another origin, throws; the queue then takes itself for busy for ever,
///   and nothing of the tab came any more, the page it went to first (#449);
/// - what a page that was left had not got yet took its time still, before
///   the page that comes: 19 s for 1 MB at `slow-3g`. Chrome drops it.
const MEND_QUEUE: &str = r#"(() => {
  const { prototype } = ChromeUtils.importESModule(
    "resource://devtools/shared/network-observer/NetworkThrottleManager.sys.mjs",
    { global: "devtools" }).NetworkThrottleManager;
  const { manage } = prototype;
  if (!manage.mended) prototype.manage = Object.assign(function (channel) {
    const response = manage.call(this, channel), send = response?.sendSomeData;
    if (send) response.sendSomeData = permitted => {
      const left = !Components.isSuccessCode(channel.status);
      try {
        const { length, done } = send.call(response, left ? Infinity : permitted);
        return { length: left ? 0 : length, done };
      } catch {
        return { length: 0, done: true };
      }
    };
    return response;
  }, { mended: true });
  return "mended";
})()"#;

/// How long that may take.
const MENDING: Duration = Duration::from_secs(5);

/// What Firefox takes of an upload at a time, in bytes. Each second it takes
/// whole pieces until their bytes reach the rate, and so go past it.
const UPLOAD_PIECE: f64 = 32_768.0;

/// The actors a tab's emulation goes to, each from the first call that needs
/// it.
#[derive(Default)]
pub(crate) struct EmulationActors {
    configuration: Option<Configuration>,
    /// `network-parent`.
    network: Option<String>,
}

/// The `target-configuration` actor.
struct Configuration {
    actor: String,
    /// The options this Firefox takes: it ignores the others without a word.
    supported: Value,
}

/// What tab `id` emulates, held until dropped: without what Firefox took
/// over the tab's debugger once that connection is lost.
pub(crate) async fn state<'a>(
    session: &FirefoxSession,
    (id, tab): (&str, &'a FirefoxTab),
) -> MutexGuard<'a, Emulation> {
    let mut emulated = tab.emulation.lock().await;
    let found = session.debuggers.lock().await.get(id).cloned();
    if let Some(shared) = found
        && !shared.lock().await.debugger.client().is_connected()
    {
        emulated.forget_over_debugger();
    }
    emulated
}

/// Sets the media and the network throttling `args` gives on tab `id`, or
/// removes them on a reset. What this Firefox lacks fails first, before
/// anything is changed.
pub(crate) async fn media_and_network(
    session: &FirefoxSession,
    (id, tab): (&str, &Tab),
    args: &EmulateTool,
) -> Result<(), BackendError> {
    prepare(session, id, args).await?;
    color_scheme(tab, args).await?;
    apply(session, id, args).await
}

/// Sets the colour scheme `args` gives, or removes it on a reset, which a
/// Firefox without the command has nothing of.
async fn color_scheme(tab: &Tab, args: &EmulateTool) -> Result<(), BackendError> {
    let Some(params) = args.bidi_color_scheme(tab.context_id()) else {
        return Ok(());
    };
    let method = "emulation.setMediaFeaturesOverride";
    let sent = page::unless_prompt(tab, method, tab.send_raw_command(method, params)).await?;
    match sent {
        Ok(_) => Ok(()),
        Err(BidiError::ProtocolError { error, .. }) if error == codes::UNKNOWN_COMMAND => {
            if args.resets() {
                return Ok(());
            }
            Err(BackendError::InvalidArgument(
                "color_scheme needs Firefox 159 or later (this one has no emulation.setMediaFeaturesOverride). Nothing was changed.".into(),
            ))
        }
        Err(error) => Err(protocol_error(method, &error)),
    }
}

/// Checks that Firefox can take what `args` sets over the debugger of tab
/// `id`, so that a call that cannot be served whole changes nothing.
async fn prepare(
    session: &FirefoxSession,
    id: &str,
    args: &EmulateTool,
) -> Result<(), BackendError> {
    let options = args.over_debugger().join(", ");
    if options.is_empty() {
        return Ok(());
    }
    if !session.has_debugger() {
        return Err(BackendError::InvalidArgument(format!(
            "{options}: Firefox takes this over its debugger port, which is not available (--no-firefox-debugger, or an attached Firefox without --firefox-rdp-port). Nothing was changed."
        )));
    }
    with_debugger(session, Some(id), async |entry| {
        let wanted = args.rdp_configuration();
        if !wanted.is_empty() {
            find_configuration(entry, &wanted).await?;
        }
        if args.throttles().is_some() && entry.emulation.network.is_none() {
            let form = watcher_actor(&entry.debugger, "getNetworkParentActor", "network").await?;
            // One of another version is throttled as it is.
            let mended = super::parent::text(entry.debugger.client(), MEND_QUEUE, MENDING).await;
            if !matches!(&mended, Ok(Some(said)) if said == "mended") {
                tracing::warn!("Firefox's throttling was not mended: leaving a page may stop it");
            }
            entry.emulation.network = Some(form.0);
        }
        Ok(())
    })
    .await
}

/// Finds the tab's `target-configuration` actor, which must take every
/// option of `wanted`.
async fn find_configuration(
    entry: &mut TabDebugger,
    wanted: &Map<String, Value>,
) -> Result<(), BackendError> {
    if entry.emulation.configuration.is_none() {
        let request = "getTargetConfigurationActor";
        let (actor, form) = watcher_actor(&entry.debugger, request, "configuration").await?;
        let supported = form["traits"]["supportedOptions"].clone();
        entry.emulation.configuration = Some(Configuration { actor, supported });
    }
    let supported = entry.emulation.configuration.as_ref().map(|c| &c.supported);
    let unknown = |option: &&String| supported.is_none_or(|s| s[option.as_str()] != true);
    match wanted.keys().find(unknown) {
        Some(option) => Err(BackendError::InvalidArgument(format!(
            "this Firefox's debugger does not take '{option}' (verified on Firefox 162). Nothing was changed."
        ))),
        None => Ok(()),
    }
}

/// The actor `request` asks the tab's watcher for, and its form, which the
/// reply holds under `key`.
async fn watcher_actor(
    debugger: &Debugger,
    request: &str,
    key: &str,
) -> Result<(String, Value), BackendError> {
    let reply = ask(debugger, debugger.watcher(), (request, json!({}))).await?;
    let form = reply[key].clone();
    match form["actor"].as_str() {
        Some(actor) => Ok((actor.to_string(), form)),
        None => Err(BackendError::RdpProtocol {
            request: request.to_string(),
            message: "Firefox named no actor (verified on Firefox 162)".into(),
        }),
    }
}

/// Sends `request` (its type and parameters) to `actor`; its reply.
async fn ask(
    debugger: &Debugger,
    actor: &str,
    (request, params): (&str, Value),
) -> Result<Value, BackendError> {
    let reply = debugger.client().request(actor, request, params).await;
    reply
        .map(|packet| packet.body)
        .map_err(|e| rdp_protocol_error(request, &e))
}

/// Sets what `args` gives over the debugger of tab `id` ([`prepare`]d), or
/// removes it all on a reset.
async fn apply(session: &FirefoxSession, id: &str, args: &EmulateTool) -> Result<(), BackendError> {
    if args.resets() {
        return reset(session, id, args).await;
    }
    if args.over_debugger().is_empty() {
        return Ok(());
    }
    with_debugger(session, Some(id), async |entry| {
        configure(entry, args.rdp_configuration()).await?;
        match (args.network_throttling, args.throttles()) {
            (_, Some(profile)) => throttle(entry, profile).await,
            (Some(_), None) => unthrottle(entry).await,
            (None, None) => Ok(()),
        }
    })
    .await
}

/// Removes what the debugger of tab `id` emulates. Without a debugger, or
/// once its connection is gone, Firefox emulates nothing over it.
async fn reset(session: &FirefoxSession, id: &str, args: &EmulateTool) -> Result<(), BackendError> {
    let found = session.debuggers.lock().await.get(id).cloned();
    let Some(shared) = found else {
        return Ok(());
    };
    let entry = shared.lock().await;
    if !entry.debugger.client().is_connected() {
        return Ok(());
    }
    configure(&entry, args.rdp_configuration()).await?;
    unthrottle(&entry).await
}

/// Sets `options` on the tab's `target-configuration`, if it was needed.
async fn configure(entry: &TabDebugger, options: Map<String, Value>) -> Result<(), BackendError> {
    let Some(found) = &entry.emulation.configuration else {
        return Ok(());
    };
    if options.is_empty() {
        return Ok(());
    }
    let update = ("updateConfiguration", json!({"configuration": options}));
    ask(&entry.debugger, &found.actor, update).await?;
    Ok(())
}

/// Throttles the tab's network to `profile`, without Firefox keeping the
/// bodies of the requests it watches for it.
async fn throttle(entry: &TabDebugger, profile: NetworkThrottling) -> Result<(), BackendError> {
    let debugger = &entry.debugger;
    let Some(actor) = &entry.emulation.network else {
        return Ok(());
    };
    let watching = debugger.watch_resources(&[NETWORK_EVENT]).await;
    watching.map_err(|e| rdp_protocol_error("watchResources", &e))?;
    let bodies = ("setSaveRequestAndResponseBodies", json!({"save": false}));
    if let Err(error) = ask(debugger, actor, bodies).await {
        tracing::debug!(%error, "Firefox keeps the bodies of throttled requests");
    }
    let mut options = profile.conditions();
    let rate = options["uploadThroughput"].as_f64();
    options["uploadThroughput"] = json!(rate.map(upload_rate));
    let conditions = json!({"options": options});
    ask(debugger, actor, ("setNetworkThrottling", conditions)).await?;
    Ok(())
}

/// The rate to ask of Firefox for uploads of `rate` bytes a second: that of a
/// piece fewer than it would take, where that is nearer (`4g`, which went
/// 17 % faster than its rate, #434).
fn upload_rate(rate: f64) -> f64 {
    let fewer = (rate / UPLOAD_PIECE).floor() * UPLOAD_PIECE;
    let nearer = rate - fewer < UPLOAD_PIECE / 2.0;
    if fewer > 0.0 && nearer { fewer } else { rate }
}

/// Removes the tab's network throttling, if any: first the throttling, so
/// that the requests it holds go on at once, then the watch.
async fn unthrottle(entry: &TabDebugger) -> Result<(), BackendError> {
    let debugger = &entry.debugger;
    let watched = debugger.watched_resources();
    let Some(actor) = &entry.emulation.network else {
        return Ok(());
    };
    if !watched.iter().any(|kind| kind == NETWORK_EVENT) {
        return Ok(());
    }
    ask(debugger, actor, ("clearNetworkThrottling", json!({}))).await?;
    let unwatched = debugger.unwatch_resources(&[NETWORK_EVENT]);
    unwatched.map_err(|e| rdp_protocol_error("unwatchResources", &e))
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{self as ts, call, evaluate_success};
    use super::super::tools::emulate;
    use super::*;
    use crate::handler::McpHandler;
    use bidi_browser_lite::test_support::{MockFirefox, MockRdp, RecordedRdpRequest};

    /// A page that reads `{}` whatever is emulated.
    fn page(mock: &MockFirefox) {
        mock.bidi().respond_with("script.evaluate", |_| {
            evaluate_success(ts::remote(&json!({})))
        });
    }

    /// A handler on a mock Firefox whose tab is attached, and the RDP mock.
    async fn attached(mock: &MockFirefox) -> (McpHandler, &MockRdp) {
        page(mock);
        let handler = ts::handler(mock);
        let session = handler.firefox(None).await.unwrap();
        session.browser().await.unwrap();
        (handler, mock.rdp().unwrap())
    }

    /// Has the tab's watcher answer `request` with `form` under `key`.
    fn watcher_answers(rdp: &MockRdp, request: &str, key: &str, form: Value) {
        let watching = named(rdp, "watchResources");
        let watcher = watching.first().unwrap().to.clone();
        rdp.emit_before_reply(request, json!({"from": watcher, key: form}));
    }

    /// The requests of type `request` the RDP mock got.
    fn named(rdp: &MockRdp, request: &str) -> Vec<RecordedRdpRequest> {
        let all = rdp.requests().into_iter();
        all.filter(|r| r.request_type == request).collect()
    }

    /// The `configuration` of each `updateConfiguration` sent to `actor`.
    fn configured(rdp: &MockRdp, actor: &str) -> Vec<Value> {
        let updates = named(rdp, "updateConfiguration").into_iter();
        updates
            .filter(|r| r.to == actor)
            .map(|r| r.params["configuration"].clone())
            .collect()
    }

    /// #366: without the debugger port, an option that needs it fails naming
    /// it and the port, and the rest of the call is not applied; a call
    /// without one, and a reset, need no port.
    #[tokio::test]
    async fn without_the_debugger_port_nothing_is_half_applied() {
        // Given a Firefox without its debugger port
        let mock = MockFirefox::start(false).await.unwrap();
        page(&mock);
        let handler = ts::handler(&mock);
        // When throttling and a viewport are asked in one call
        let args = json!({"network_throttling": "slow-3g", "reduced_motion": true, "width": 400, "height": 300});
        let error = emulate(call("emulate", args), &handler).await.unwrap_err();
        // Then it fails naming the options and the port, the viewport left alone
        let error = error.to_string();
        assert!(
            error.starts_with("reduced_motion, network_throttling: ")
                && error.contains("--firefox-rdp-port"),
            "{error}"
        );
        assert_eq!(mock.bidi().count("browsingContext.setViewport"), 0);
        // And the viewport alone is not refused
        mock.bidi()
            .respond_with("browsingContext.setViewport", |_| json!({}));
        let size = json!({"width": 400, "height": 300});
        emulate(call("emulate", size), &handler).await.unwrap();
        ts::stop(&handler).await;
    }

    /// #366: a Firefox before 159 has no command for the colour scheme: the
    /// call fails naming the version, before the rest of it, and a reset,
    /// which has nothing to remove there, goes on.
    #[tokio::test]
    async fn an_older_firefox_has_no_color_scheme() {
        // Given a Firefox that does not know the command
        let mock = MockFirefox::start(false).await.unwrap();
        page(&mock);
        mock.bidi().respond_with(
            "emulation.setMediaFeaturesOverride",
            |_| json!({"type": "error", "error": "unknown command", "message": "no such command"}),
        );
        let handler = ts::handler(&mock);
        // When dark and a viewport are asked in one call
        let args = json!({"color_scheme": "dark", "width": 400, "height": 300});
        let error = emulate(call("emulate", args), &handler).await.unwrap_err();
        // Then it names the version, and nothing was changed
        assert!(error.to_string().contains("Firefox 159"), "{error}");
        assert_eq!(mock.bidi().count("browsingContext.setViewport"), 0);
        // And a reset removes the rest
        for method in [
            "browsingContext.setViewport",
            "emulation.setUserAgentOverride",
            "emulation.setLocaleOverride",
            "emulation.setTimezoneOverride",
            "emulation.setGeolocationOverride",
        ] {
            mock.bidi().respond_with(method, |_| json!({}));
        }
        let reset = call("emulate", json!({"reset": true}));
        emulate(reset, &handler).await.unwrap();
        assert_eq!(mock.bidi().count("browsingContext.setViewport"), 1);
        ts::stop(&handler).await;
    }

    /// #366: throttling watches the tab's network events, without which
    /// Firefox refuses it, and sends Chrome's numbers; `none` clears it
    /// first, so that held requests go on, then ends the watch. The reply of
    /// a later call still names the profile.
    #[tokio::test]
    async fn throttling_watches_the_network_while_it_lasts() {
        // Given a tab whose debugger is attached
        let mock = ts::firefox_with_debugger().await;
        let (handler, rdp) = attached(&mock).await;
        watcher_answers(
            rdp,
            "getNetworkParentActor",
            "network",
            json!({"actor": "net1"}),
        );
        // When it is throttled
        let slow = json!({"network_throttling": "slow-3g"});
        let reply = emulate(call("emulate", slow), &handler).await.unwrap();
        // Then the network is watched and throttled as on Chrome
        assert_eq!(ts::json_of(&reply)["network_throttling"], "slow-3g");
        assert!(rdp.watched_resources().contains(&NETWORK_EVENT.to_string()));
        let sent = rdp.requests_to("net1");
        let types: Vec<&str> = sent.iter().map(|r| r.request_type.as_str()).collect();
        assert_eq!(
            types,
            ["setSaveRequestAndResponseBodies", "setNetworkThrottling"]
        );
        assert_eq!(
            sent[1].params["options"],
            json!({"latency": 2000.0, "downloadThroughput": 50_000.0, "uploadThroughput": 50_000.0})
        );
        // And a second profile asks for no second actor
        let faster = json!({"network_throttling": "4g"});
        emulate(call("emulate", faster), &handler).await.unwrap();
        assert_eq!(named(rdp, "getNetworkParentActor").len(), 1);
        // And its upload rate is one Firefox can keep (#434)
        let sent = named(rdp, "setNetworkThrottling");
        assert_eq!(
            sent[1].params["options"],
            json!({"latency": 165.0, "downloadThroughput": 1_012_500.0, "uploadThroughput": 163_840.0})
        );
        // When it is removed
        let none = json!({"network_throttling": "none"});
        let reply = emulate(call("emulate", none), &handler).await.unwrap();
        // Then it is cleared, and the watch ended after it
        assert_eq!(ts::json_of(&reply)["network_throttling"], "none");
        let unwatched = rdp.wait_for_request("unwatchResources", ts::WAIT).await;
        assert_eq!(unwatched.unwrap().params["resourceTypes"][0], NETWORK_EVENT);
        let all = rdp.requests();
        let at = |kind: &str| all.iter().position(|r| r.request_type == kind);
        assert!(at("clearNetworkThrottling") < at("unwatchResources"));
        assert!(at("clearNetworkThrottling").is_some());
        ts::stop(&handler).await;
    }

    /// #449: the queue Firefox throttles with is mended in its parent process
    /// before the tab is first throttled, and once; one that does not take it
    /// is throttled all the same.
    #[tokio::test]
    async fn the_queue_is_mended_before_the_first_throttling() {
        for answer in [json!("mended"), json!({"type": "undefined"})] {
            // Given a tab whose Firefox answers what mends it with `answer`
            let mock = ts::firefox_with_debugger().await;
            let (handler, rdp) = attached(&mock).await;
            let form = json!({"actor": "net1"});
            watcher_answers(rdp, "getNetworkParentActor", "network", form);
            let session = handler.firefox(None).await.unwrap();
            ts::parent_answers(&mock, &session, &answer).await;
            // When it is throttled, then again
            for profile in ["slow-3g", "4g"] {
                let args = json!({"network_throttling": profile});
                emulate(call("emulate", args), &handler).await.unwrap();
            }
            // Then its queue is mended once, first
            let all = rdp.requests().into_iter().enumerate();
            let mends = |r: &RecordedRdpRequest| r.params["text"] == MEND_QUEUE;
            let mended: Vec<usize> = all.filter(|(_, r)| mends(r)).map(|(at, _)| at).collect();
            let kinds: Vec<String> = rdp.requests().into_iter().map(|r| r.request_type).collect();
            let throttled = kinds.iter().position(|kind| kind == "setNetworkThrottling");
            assert_eq!(mended.len(), 1, "{kinds:?}");
            assert!(mended.first().copied() < throttled, "{kinds:?}");
            assert_eq!(named(rdp, "setNetworkThrottling").len(), 2, "{answer}");
            ts::stop(&handler).await;
        }
    }

    /// #434: Firefox takes an upload in whole pieces of 32 768 bytes, until a
    /// second's reach the rate: a rate nearer to one piece fewer is given as
    /// that, and the others as they are.
    #[test]
    fn an_upload_rate_is_the_nearest_firefox_can_keep() {
        for (profile, given, kept) in [
            (NetworkThrottling::Slow3g, 50_000.0, 2.0),
            (NetworkThrottling::Fast3g, 84_375.0, 3.0),
            (NetworkThrottling::FourG, 163_840.0, 5.0),
        ] {
            // Given the rate of a profile
            let rate = profile.conditions()["uploadThroughput"].as_f64().unwrap();
            // When it is asked of Firefox, Then it keeps the nearest it can
            assert_eq!(upload_rate(rate), given);
            let pieces = (upload_rate(rate) / UPLOAD_PIECE).ceil();
            assert_eq!(pieces, kept, "{profile:?}");
            assert!((pieces * UPLOAD_PIECE - rate).abs() <= UPLOAD_PIECE / 2.0);
        }
        // And a rate of less than a piece is not taken for no upload at all
        assert_eq!(upload_rate(1_000.0), 1_000.0);
    }

    /// #366: reduced motion and print go to the tab's
    /// `target-configuration` actor, asked for once; a reset removes both.
    #[tokio::test]
    async fn media_go_to_the_target_configuration() {
        // Given a tab whose Firefox takes both options
        let mock = ts::firefox_with_debugger().await;
        let (handler, rdp) = attached(&mock).await;
        let takes = json!({"reducedMotionEmulation": true, "printSimulationEnabled": true});
        let form = json!({"actor": "conf1", "traits": {"supportedOptions": takes}});
        watcher_answers(rdp, "getTargetConfigurationActor", "configuration", form);
        // When each is asked in its own call, then a reset
        for method in [
            "browsingContext.setViewport",
            "emulation.setUserAgentOverride",
            "emulation.setLocaleOverride",
            "emulation.setTimezoneOverride",
            "emulation.setGeolocationOverride",
        ] {
            mock.bidi().respond_with(method, |_| json!({}));
        }
        for args in [
            json!({"reduced_motion": true}),
            json!({"media": "print"}),
            json!({"reset": true}),
        ] {
            emulate(call("emulate", args), &handler).await.unwrap();
        }
        // Then the actor got each, then both removed
        assert_eq!(
            configured(rdp, "conf1"),
            [
                json!({"reducedMotionEmulation": "reduce"}),
                json!({"printSimulationEnabled": true}),
                json!({"reducedMotionEmulation": null, "printSimulationEnabled": false}),
            ]
        );
        assert_eq!(named(rdp, "getTargetConfigurationActor").len(), 1);
        // And nothing was throttled, so nothing is cleared
        assert!(named(rdp, "clearNetworkThrottling").is_empty());
        ts::stop(&handler).await;
    }

    /// #366: Firefox ignores an option it does not know without a word: one
    /// its actor does not list fails, and the call changes nothing.
    #[tokio::test]
    async fn an_option_this_firefox_does_not_take_fails() {
        // Given a Firefox whose debugger has print but no reduced motion
        let mock = ts::firefox_with_debugger().await;
        let (handler, rdp) = attached(&mock).await;
        let takes = json!({"printSimulationEnabled": true});
        let form = json!({"actor": "conf1", "traits": {"supportedOptions": takes}});
        watcher_answers(rdp, "getTargetConfigurationActor", "configuration", form);
        // When both are asked in one call
        let args = json!({"media": "print", "reduced_motion": true});
        let error = emulate(call("emulate", args), &handler).await.unwrap_err();
        // Then it fails naming the one missing, and neither was sent
        assert!(
            error.to_string().contains("'reducedMotionEmulation'"),
            "{error}"
        );
        assert!(configured(rdp, "conf1").is_empty());
        ts::stop(&handler).await;
    }
}
