use crate::handler::McpHandler;
use crate::handler::cdp_domains::cdp_target::CdpTarget;
use crate::handler::page_wait;
use rust_mcp_sdk::{
    macros,
    schema::{CallToolError, CallToolRequestParams, CallToolResult},
};
use serde_json::{Value, json};

#[macros::mcp_tool(
    name = "emulate",
    description = "Emulates a device and environment in the tab: viewport, device pixel ratio, mobile with touch, CSS media features, user agent, locale, time zone, geolocation (permission granted), CPU and network throttling, CPU performance tier. Each call adds to the earlier ones; 'reset' removes them all. Returns what the page now sees. For offline use set_offline. Firefox has no mobile, forced_colors, cpu_throttling or cpu_performance_tier: they fail there.",
    destructive_hint = false
)]
#[derive(Debug, ::serde::Deserialize, ::serde::Serialize, macros::JsonSchema)]
pub struct EmulateTool {
    /// Default: 'default'.
    pub instance_id: Option<String>,
    /// Default: the active tab.
    pub tab_id: Option<String>,
    /// Viewport width in CSS pixels (with 'height'), 1 to 10000.
    pub width: Option<u32>,
    /// Viewport height in CSS pixels (with 'width'), 1 to 10000.
    pub height: Option<u32>,
    /// devicePixelRatio, 0.5 to 5.
    pub device_scale_factor: Option<f64>,
    /// Mobile viewport and touch events (Chrome only).
    pub mobile: Option<bool>,
    /// prefers-color-scheme.
    pub color_scheme: Option<ColorScheme>,
    /// true = prefers-reduced-motion: reduce.
    pub reduced_motion: Option<bool>,
    /// true = forced-colors: active (Chrome only).
    pub forced_colors: Option<bool>,
    /// CSS media type.
    pub media: Option<MediaType>,
    /// navigator.userAgent and the User-Agent header.
    pub user_agent: Option<String>,
    /// Locale of Intl formatting (dates, numbers), e.g. 'fr-FR'; Firefox also changes navigator.language.
    pub locale: Option<String>,
    /// IANA time zone, e.g. 'Asia/Tokyo'.
    pub timezone: Option<String>,
    /// The position navigator.geolocation reports.
    pub geolocation: Option<Geolocation>,
    /// CPU slowdown factor, 1 to 20 (4 = 4x slower, 1 = no throttling; Chrome only).
    pub cpu_throttling: Option<f64>,
    /// The tier navigator.cpuPerformance reports; 'none' removes it (Chrome only).
    pub cpu_performance_tier: Option<CpuPerformanceTier>,
    /// Network preset; 'none' removes it (for offline use set_offline).
    pub network_throttling: Option<NetworkThrottling>,
    /// Remove every emulation; takes no other option.
    pub reset: Option<bool>,
}

/// `geolocation`.
#[derive(
    Debug, Clone, Copy, PartialEq, ::serde::Deserialize, ::serde::Serialize, macros::JsonSchema,
)]
pub struct Geolocation {
    /// -90 to 90.
    pub latitude: f64,
    /// -180 to 180.
    pub longitude: f64,
    /// In metres. Default: 1.
    pub accuracy: Option<f64>,
}

impl Geolocation {
    /// Whether the position is on Earth, with a sensible accuracy.
    fn check(&self) -> Result<(), String> {
        let accuracy = self.accuracy.unwrap_or(1.0);
        if !(-90.0..=90.0).contains(&self.latitude) {
            return Err(format!("latitude must be -90 to 90, got {}", self.latitude));
        }
        if !(-180.0..=180.0).contains(&self.longitude) {
            return Err(format!(
                "longitude must be -180 to 180, got {}",
                self.longitude
            ));
        }
        if accuracy < 0.0 {
            return Err(format!("accuracy must be 0 or more metres, got {accuracy}"));
        }
        Ok(())
    }
}

/// The viewport, media and throttling a tab emulates, as every call so
/// far set them: Chrome replaces its device metrics and its media features
/// as a whole, so a call that gives some of them sends the others again.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct Emulation {
    width: Option<u32>,
    height: Option<u32>,
    device_scale_factor: Option<f64>,
    mobile: Option<bool>,
    color_scheme: Option<ColorScheme>,
    reduced_motion: Option<bool>,
    forced_colors: Option<bool>,
    media: Option<MediaType>,
    cpu_throttling: Option<f64>,
    cpu_performance_tier: Option<CpuPerformanceTier>,
    network_throttling: Option<NetworkThrottling>,
    /// Whether `set_offline` took the tab offline: Chrome takes it and the
    /// network throttling in one command (#231). A reset keeps it.
    offline: bool,
    /// The user agent, locale, time zone and position: kept for the frames
    /// of another origin that attach later (#227).
    identity: Identity,
}

/// The user agent, locale, time zone and position a tab emulates (or a
/// call gives).
#[derive(Debug, Default, Clone, PartialEq)]
struct Identity {
    user_agent: Option<String>,
    locale: Option<String>,
    timezone: Option<String>,
    geolocation: Option<Geolocation>,
}

impl Identity {
    /// What `args` gives.
    fn of(args: &EmulateTool) -> Self {
        Self {
            user_agent: args.user_agent.clone(),
            locale: args.locale.clone(),
            timezone: args.timezone.clone(),
            geolocation: args.geolocation,
        }
    }

    /// This identity with what `args` gives.
    fn merged(&self, args: &EmulateTool) -> Self {
        let given = Self::of(args);
        Self {
            user_agent: given.user_agent.or_else(|| self.user_agent.clone()),
            locale: given.locale.or_else(|| self.locale.clone()),
            timezone: given.timezone.or_else(|| self.timezone.clone()),
            geolocation: given.geolocation.or(self.geolocation),
        }
    }

    /// Its CDP overrides, each target's own.
    fn cdp_commands(&self) -> Vec<(&'static str, Value)> {
        let mut commands = Vec::new();
        if let Some(agent) = &self.user_agent {
            commands.push((
                "Emulation.setUserAgentOverride",
                json!({"userAgent": agent}),
            ));
        }
        if let Some(locale) = &self.locale {
            commands.push(("Emulation.setLocaleOverride", json!({"locale": locale})));
        }
        if let Some(zone) = &self.timezone {
            commands.push(("Emulation.setTimezoneOverride", json!({"timezoneId": zone})));
        }
        if let Some(place) = self.geolocation {
            let accuracy = place.accuracy.unwrap_or(1.0);
            let position = json!({"latitude": place.latitude, "longitude": place.longitude, "accuracy": accuracy});
            commands.push(("Emulation.setGeolocationOverride", position));
        }
        commands
    }
}

/// The commands of `commands` (a call's) that also go to the tab's frames
/// of another origin, each a target Chrome emulates apart (#227): all but
/// the viewport, which Chrome takes on the page only (the frames lay out
/// in it), and the browser's permissions, which are not a target's.
pub(crate) fn frame_part(commands: &[(&'static str, Value)]) -> Vec<(&'static str, Value)> {
    let page_only = |method: &str| {
        method.starts_with("Browser.")
            || matches!(
                method,
                "Emulation.setDeviceMetricsOverride"
                    | "Emulation.clearDeviceMetricsOverride"
                    | "Emulation.setTouchEmulationEnabled"
            )
    };
    commands
        .iter()
        .filter(|(method, _)| !page_only(method))
        .cloned()
        .collect()
}

/// Sends `commands` to each of the tab's frames of another origin
/// (`frames`), best effort: a frame may be gone already.
pub(crate) async fn to_frames(
    frames: &[crate::handler::cdp_domains::debugger::frames::DebuggedFrame],
    commands: &[(&'static str, Value)],
) {
    for frame in frames.iter().map(|frame| frame.target()) {
        for (method, params) in commands {
            frame.put(method, params.clone()).await;
        }
    }
}

impl Emulation {
    /// `Emulation.setDeviceMetricsOverride` and touch for the viewport this
    /// emulation sets (0 leaves a size or scale as the window has it).
    fn device_metrics(&self) -> [(&'static str, Value); 2] {
        let mobile = self.mobile.unwrap_or(false);
        [
            (
                "Emulation.setDeviceMetricsOverride",
                json!({"width": self.width.unwrap_or(0), "height": self.height.unwrap_or(0),
                       "deviceScaleFactor": self.device_scale_factor.unwrap_or(0.0), "mobile": mobile}),
            ),
            (
                "Emulation.setTouchEmulationEnabled",
                json!({"enabled": mobile}),
            ),
        ]
    }

    /// The CDP commands that put this emulation's viewport back, after a
    /// tool emulated another one for a while (`lighthouse_report`): its
    /// overrides, or none when it sets no viewport.
    pub(crate) fn viewport_commands(&self) -> Vec<(&'static str, Value)> {
        let sets = self.width.is_some()
            || self.height.is_some()
            || self.device_scale_factor.is_some()
            || self.mobile.is_some();
        if sets {
            return self.device_metrics().to_vec();
        }
        vec![
            ("Emulation.clearDeviceMetricsOverride", json!({})),
            (
                "Emulation.setTouchEmulationEnabled",
                json!({"enabled": false}),
            ),
        ]
    }

    /// The CDP commands that put this emulation's CPU and network
    /// throttling back (none when it sets none), and its offline switch.
    pub(crate) fn throttling_commands(&self) -> Vec<(&'static str, Value)> {
        vec![
            (
                "Emulation.setCPUThrottlingRate",
                json!({"rate": self.cpu_throttling.unwrap_or(1.0)}),
            ),
            (
                "Network.emulateNetworkConditions",
                self.network_conditions(),
            ),
        ]
    }

    /// `Network.emulateNetworkConditions` for this emulation's network
    /// throttling and offline switch: Chrome replaces both with each such
    /// command, so `emulate` and `set_offline` each send the other's part
    /// again (#231: either undid the other).
    pub(crate) fn network_conditions(&self) -> Value {
        let throttling = self.network_throttling.unwrap_or(NetworkThrottling::None);
        let mut conditions = throttling.cdp_conditions();
        conditions["offline"] = json!(self.offline);
        conditions
    }

    /// This emulation with the tab taken offline or back online.
    pub(crate) fn with_offline(&self, offline: bool) -> Self {
        Self {
            offline,
            ..self.clone()
        }
    }

    /// The commands that put this emulation on a frame of another origin
    /// attaching (#227): all of it but the viewport ([`frame_part`]).
    pub(crate) fn frame_commands(&self) -> Vec<(&'static str, Value)> {
        let mut commands = self.identity.cdp_commands();
        let media = [
            self.color_scheme.is_some(),
            self.reduced_motion.is_some(),
            self.forced_colors.is_some(),
            self.media.is_some(),
        ];
        if media.contains(&true) {
            commands.push(("Emulation.setEmulatedMedia", cdp_media(self)));
        }
        if let Some(rate) = self.cpu_throttling {
            commands.push(("Emulation.setCPUThrottlingRate", json!({"rate": rate})));
        }
        if let Some(tier) = self.cpu_performance_tier {
            commands.push(("Emulation.setCPUPerformanceOverride", tier.cdp_override()));
        }
        if self.network_throttling.is_some() || self.offline {
            commands.push((
                "Network.emulateNetworkConditions",
                self.network_conditions(),
            ));
        }
        commands
    }

    /// This emulation with what `args` gives (nothing after a reset but
    /// the offline switch, which is `set_offline`'s; `1` for
    /// `cpu_throttling` and `"none"` for `network_throttling` clear them).
    pub(crate) fn merged(&self, args: &EmulateTool) -> Self {
        if args.resets() {
            return Self::default().with_offline(self.offline);
        }
        Self {
            offline: self.offline,
            identity: self.identity.merged(args),
            width: args.width.or(self.width),
            height: args.height.or(self.height),
            device_scale_factor: args.device_scale_factor.or(self.device_scale_factor),
            mobile: args.mobile.or(self.mobile),
            color_scheme: args.color_scheme.or(self.color_scheme),
            reduced_motion: args.reduced_motion.or(self.reduced_motion),
            forced_colors: args.forced_colors.or(self.forced_colors),
            media: args.media.or(self.media),
            cpu_throttling: args
                .cpu_throttling
                .or(self.cpu_throttling)
                .filter(|&rate| rate > 1.0),
            cpu_performance_tier: args
                .cpu_performance_tier
                .or(self.cpu_performance_tier)
                .filter(|&tier| tier != CpuPerformanceTier::None),
            network_throttling: args
                .network_throttling
                .or(self.network_throttling)
                .filter(|&net| net != NetworkThrottling::None),
        }
    }

    /// The network throttling, if any.
    pub(crate) fn network_throttling(&self) -> Option<NetworkThrottling> {
        self.network_throttling
    }

    /// Forgets what Firefox takes over its debugger, whose connection was
    /// lost: Firefox dropped it then.
    pub(crate) fn forget_over_debugger(&mut self) {
        self.reduced_motion = None;
        self.media = None;
        self.network_throttling = None;
    }

    /// [`Self::annotate`] on Firefox, where print media is light whatever
    /// the colour scheme set (Chrome shows the one set).
    pub(crate) fn annotate_on_firefox(&self, args: &EmulateTool, seen: &mut Value) {
        self.annotate(args, seen);
        let dark_print =
            self.media == Some(MediaType::Print) && self.color_scheme == Some(ColorScheme::Dark);
        if dark_print && (args.media.is_some() || args.color_scheme.is_some()) {
            seen["notes"] = json!([
                "color_scheme: Firefox prints light, so the page reads 'light' while media is 'print'; it reads 'dark' again with media 'screen'"
            ]);
        }
    }

    /// Adds the active CPU and network throttling and CPU performance tier
    /// (or the values `args` just cleared them to) to `seen`, as the page
    /// cannot read them (it reads the tier as a number).
    pub(crate) fn annotate(&self, args: &EmulateTool, seen: &mut Value) {
        if let Some(rate) = self.cpu_throttling.or(args.cpu_throttling) {
            seen["cpu_throttling"] = json!(rate);
        }
        if let Some(tier) = self.cpu_performance_tier.or(args.cpu_performance_tier) {
            seen["cpu_performance_tier"] = json!(tier);
        }
        if let Some(net) = self.network_throttling.or(args.network_throttling) {
            seen["network_throttling"] = json!(net.as_str());
        }
        let laid_out = seen["width"].as_u64();
        let mobile = self.mobile == Some(true) && args.sets_viewport();
        if let (true, Some(asked), Some(width)) = (mobile, self.width, laid_out)
            && width > u64::from(asked)
        {
            seen["notes"] = json!([format!(
                "mobile: the page lays out at {width} px, wider than {asked}: like a phone, a page without <meta name=\"viewport\" content=\"width=device-width\"> (the usual cause) gets a wide layout viewport, 980 px by default; its screen is still {asked} px wide"
            )]);
        }
    }
}

/// `network_throttling` (Chrome DevTools presets; DevTools names such as
/// `'Slow 3G'`, `'Fast 3G'` and `'Fast 4G'` are accepted as aliases).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, ::serde::Deserialize, ::serde::Serialize, macros::JsonSchema,
)]
pub enum NetworkThrottling {
    /// Slow 3G (2000 ms latency, 400 kbps up/down).
    #[serde(rename = "slow-3g", alias = "Slow 3G")]
    Slow3g,
    /// Fast 3G / Slow 4G (562.5 ms latency, 1.44 Mbps down, 675 kbps up).
    #[serde(
        rename = "fast-3g",
        alias = "Fast 3G",
        alias = "slow-4g",
        alias = "Slow 4G"
    )]
    Fast3g,
    /// Fast 4G (165 ms latency, 8.1 Mbps down, 1.35 Mbps up).
    #[serde(rename = "4g", alias = "fast-4g", alias = "Fast 4G")]
    FourG,
    /// No network throttling.
    #[serde(rename = "none", alias = "No throttling")]
    None,
}

impl NetworkThrottling {
    /// Its canonical name in the reply.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Slow3g => "slow-3g",
            Self::Fast3g => "fast-3g",
            Self::FourG => "4g",
            Self::None => "none",
        }
    }

    /// Its `Network.emulateNetworkConditions` parameters.
    pub(crate) fn cdp_conditions(self) -> Value {
        let mut conditions = self.conditions();
        conditions["offline"] = json!(false);
        conditions
    }

    /// Its latency (ms) and throughputs (bytes/s), under the names both
    /// Chrome's `Network.emulateNetworkConditions` and Firefox's
    /// `setNetworkThrottling` (RDP) take.
    pub(crate) fn conditions(self) -> Value {
        let (latency, down, up) = match self {
            Self::Slow3g => (2000.0, 50_000.0, 50_000.0),
            Self::Fast3g => (562.5, 180_000.0, 84_375.0),
            Self::FourG => (165.0, 1_012_500.0, 168_750.0),
            Self::None => (0.0, -1.0, -1.0),
        };
        json!({
            "latency": latency,
            "downloadThroughput": down,
            "uploadThroughput": up,
        })
    }
}

/// `cpu_performance_tier` (Chrome's `Emulation.setCPUPerformanceOverride`;
/// the page reads 0 for `unknown`, 1 for `low` ... 4 for `ultra`, ISSUE-61).
/// Each variant is renamed on its own: the schema derive ignores
/// `rename_all` and would list the Rust names (ISSUE-82).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, ::serde::Deserialize, ::serde::Serialize, macros::JsonSchema,
)]
pub enum CpuPerformanceTier {
    /// Unknown (navigator.cpuPerformance 0).
    #[serde(rename = "unknown")]
    Unknown,
    /// Low (1).
    #[serde(rename = "low")]
    Low,
    /// Mid (2).
    #[serde(rename = "mid")]
    Mid,
    /// High (3).
    #[serde(rename = "high")]
    High,
    /// Ultra (4).
    #[serde(rename = "ultra")]
    Ultra,
    /// No override: the host's tier.
    #[serde(rename = "none")]
    None,
}

impl CpuPerformanceTier {
    /// Its `Emulation.setCPUPerformanceOverride` parameters (none removes
    /// the override).
    fn cdp_override(self) -> Value {
        match self {
            Self::None => json!({}),
            // Its serde name is CDP's (`low`, `mid`...).
            tier => json!({"performanceTier": tier}),
        }
    }
}

/// The CDP command a reset sends that older Chrome versions lack
/// (experimental): its failure does not fail the reset.
const BEST_EFFORT_ON_RESET: &str = "Emulation.setCPUPerformanceOverride";

/// `color_scheme`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, ::serde::Deserialize, ::serde::Serialize, macros::JsonSchema,
)]
pub enum ColorScheme {
    /// Light.
    #[serde(rename = "light")]
    Light,
    /// Dark.
    #[serde(rename = "dark")]
    Dark,
}

/// `media`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, ::serde::Deserialize, ::serde::Serialize, macros::JsonSchema,
)]
pub enum MediaType {
    /// On screen.
    #[serde(rename = "screen")]
    Screen,
    /// Printing.
    #[serde(rename = "print")]
    Print,
}

/// The `target-configuration` option (RDP) of Firefox's reduced motion.
const REDUCED_MOTION: &str = "reducedMotionEmulation";

/// The `target-configuration` option (RDP) of Firefox's print media.
const PRINT: &str = "printSimulationEnabled";

/// What the page sees after an emulation.
/// What the reply says of the position on a page paused in the debugger.
const PAUSED_POSITION: &str =
    "not read: the page is paused in the debugger (set; it reads it once resumed)";

const EMULATED: &str = "({ width: innerWidth, height: innerHeight, device_pixel_ratio: devicePixelRatio, \
    color_scheme: matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light', \
    reduced_motion: matchMedia('(prefers-reduced-motion: reduce)').matches, \
    forced_colors: matchMedia('(forced-colors: active)').matches, \
    print: matchMedia('print').matches, touch: navigator.maxTouchPoints > 0, user_agent: navigator.userAgent, \
    locale: Intl.DateTimeFormat().resolvedOptions().locale, timezone: Intl.DateTimeFormat().resolvedOptions().timeZone, \
    ...('cpuPerformance' in navigator ? { cpu_performance: navigator.cpuPerformance } : {}) })";

/// `measure` (an expression, maybe a promise) once a resize has landed: the
/// next `resize` event or two animation frames, at most 500 ms (a tab in
/// the background runs no frames).
fn after_resize(measure: &str) -> String {
    let landed = "await until(500, done => { addEventListener('resize', done, { once: true }); \
         requestAnimationFrame(() => requestAnimationFrame(done)); })";
    crate::util::js::waiting(landed, &format!("await ({measure})"))
}

/// The position the page reads (`{latitude, longitude, accuracy}`, or
/// `{error}`), at most 3 s: none where its scripts are off.
fn geolocated() -> String {
    let scripts_off = crate::util::js::SCRIPTS_OFF;
    crate::util::js::waiting(
        &format!(
            "if ({scripts_off}) return {{ error: \"not read: the page's scripts are off (it is set)\" }}; \
             const position = await until(3000, done => navigator.geolocation.getCurrentPosition( \
                 p => done({{ latitude: p.coords.latitude, longitude: p.coords.longitude, accuracy: p.coords.accuracy }}), \
                 e => done({{ error: e.message }}), {{ maximumAge: 0, timeout: 2000 }}))"
        ),
        "position || { error: 'no position within 3 s' }",
    )
}

/// The names of the `options` given.
fn given(options: &[(bool, &'static str)]) -> Vec<&'static str> {
    let given = options.iter().filter(|(given, _)| *given);
    given.map(|(_, name)| *name).collect()
}

impl EmulateTool {
    /// Whether a reset was asked for.
    pub(crate) fn resets(&self) -> bool {
        self.reset == Some(true)
    }

    /// Whether viewport options were given.
    pub(crate) fn sets_viewport(&self) -> bool {
        self.width.is_some() || self.device_scale_factor.is_some() || self.mobile.is_some()
    }

    /// The media options given (`media` and CDP media features).
    fn media_options(&self) -> Vec<&'static str> {
        given(&[
            (self.color_scheme.is_some(), "color_scheme"),
            (self.reduced_motion.is_some(), "reduced_motion"),
            (self.forced_colors.is_some(), "forced_colors"),
            (self.media.is_some(), "media"),
        ])
    }

    /// The user agent, locale, time zone and geolocation options given.
    fn identity_options(&self) -> Vec<&'static str> {
        given(&[
            (self.user_agent.is_some(), "user_agent"),
            (self.locale.is_some(), "locale"),
            (self.timezone.is_some(), "timezone"),
            (self.geolocation.is_some(), "geolocation"),
        ])
    }

    /// Refuses the options Firefox cannot emulate (#366), each with why
    /// (measured on Firefox 162).
    pub(crate) fn check_on_firefox(&self) -> Result<(), CallToolError> {
        let options = [
            (
                self.mobile.is_some(),
                "mobile",
                "its touch emulation leaves navigator.maxTouchPoints at 0 and clicks send no touch events (width, height and device_scale_factor work)",
            ),
            (
                self.forced_colors.is_some(),
                "forced_colors",
                "it cannot set it for one tab",
            ),
            (
                self.cpu_throttling.is_some(),
                "cpu_throttling",
                "it cannot slow a tab's CPU",
            ),
            (
                self.cpu_performance_tier.is_some(),
                "cpu_performance_tier",
                "it has no navigator.cpuPerformance",
            ),
        ];
        let refused: Vec<String> = options
            .iter()
            .filter(|(given, ..)| *given)
            .map(|(_, name, why)| format!("{name} not available on Firefox: {why}"))
            .collect();
        if refused.is_empty() {
            return Ok(());
        }
        Err(CallToolError::from_message(format!(
            "{}. Nothing was changed.",
            refused.join("; ")
        )))
    }

    /// The options given that Firefox takes over its debugger (RDP), which
    /// WebDriver BiDi has not (#366).
    pub(crate) fn over_debugger(&self) -> Vec<&'static str> {
        given(&[
            (self.reduced_motion.is_some(), "reduced_motion"),
            (self.media.is_some(), "media"),
            (self.network_throttling.is_some(), "network_throttling"),
        ])
    }

    /// The network profile the call throttles to (`none` throttles nothing).
    pub(crate) fn throttles(&self) -> Option<NetworkThrottling> {
        self.network_throttling
            .filter(|&profile| profile != NetworkThrottling::None)
    }

    /// The options of Firefox's `target-configuration` (RDP) the call sets,
    /// both removed on a reset.
    pub(crate) fn rdp_configuration(&self) -> serde_json::Map<String, Value> {
        let mut options = serde_json::Map::new();
        if self.resets() {
            options.insert(REDUCED_MOTION.into(), Value::Null);
            options.insert(PRINT.into(), json!(false));
        }
        if let Some(reduce) = self.reduced_motion {
            let value = if reduce { "reduce" } else { "no-preference" };
            options.insert(REDUCED_MOTION.into(), json!(value));
        }
        if let Some(media) = self.media {
            options.insert(PRINT.into(), json!(media == MediaType::Print));
        }
        options
    }

    /// `emulation.setMediaFeaturesOverride` (WebDriver BiDi, Firefox 159 or
    /// later) for the colour scheme of the call, removed on a reset.
    pub(crate) fn bidi_color_scheme(&self, context: &str) -> Option<Value> {
        let features = match self.color_scheme {
            Some(scheme) => json!({"prefers-color-scheme": scheme}),
            None if self.resets() => Value::Null,
            None => return None,
        };
        Some(json!({"features": features, "contexts": [context]}))
    }

    /// Checks the arguments (before any browser work).
    pub(crate) fn check_arguments(&self) -> Result<(), CallToolError> {
        let fail = |message: String| Err(CallToolError::from_message(message));
        let anything = self.sets_viewport()
            || self.height.is_some()
            || !self.media_options().is_empty()
            || !self.identity_options().is_empty()
            || self.cpu_throttling.is_some()
            || self.cpu_performance_tier.is_some()
            || self.network_throttling.is_some();
        if self.resets() {
            return if anything {
                fail("'reset' takes no other option".into())
            } else {
                Ok(())
            };
        }
        if !anything {
            return fail("emulate needs a viewport, media, user_agent, locale, timezone, geolocation, cpu_throttling, cpu_performance_tier or network_throttling option, or 'reset'".into());
        }
        self.check_texts().map_err(CallToolError::from_message)?;
        if let Some(place) = self.geolocation {
            place.check().map_err(CallToolError::from_message)?;
        }
        if let Some(rate) = self.cpu_throttling
            && !(1.0..=20.0).contains(&rate)
        {
            return fail(format!("cpu_throttling must be 1 to 20, got {rate}"));
        }
        if self.width.is_some() != self.height.is_some() {
            return fail("'width' and 'height' go together".into());
        }
        for side in [self.width, self.height].into_iter().flatten() {
            if !(1..=10_000).contains(&side) {
                return fail(format!("width and height must be 1 to 10000, got {side}"));
            }
        }
        match self.device_scale_factor {
            Some(f) if !(0.5..=5.0).contains(&f) => {
                fail(format!("device_scale_factor must be 0.5 to 5, got {f}"))
            }
            _ => Ok(()),
        }
    }

    /// An empty `user_agent`, `locale` or `timezone` is refused: `reset`
    /// removes an emulation.
    fn check_texts(&self) -> Result<(), String> {
        let texts = [
            ("user_agent", &self.user_agent),
            ("locale", &self.locale),
            ("timezone", &self.timezone),
        ];
        let empty = |text: &Option<String>| text.as_ref().is_some_and(|t| t.trim().is_empty());
        match texts.iter().find(|(_, text)| empty(text)) {
            Some((name, _)) => Err(format!("{name} is empty: 'reset' removes every emulation")),
            None => Ok(()),
        }
    }

    /// `browsingContext.setViewport` for `context` (WebDriver BiDi), when
    /// the call sets or resets the viewport: absent fields stay as they are.
    pub(crate) fn bidi_viewport(&self, context: &str) -> Option<Value> {
        if !self.resets() && !self.sets_viewport() {
            return None;
        }
        let mut viewport = json!({"context": context});
        if self.resets() {
            viewport["viewport"] = Value::Null;
            viewport["devicePixelRatio"] = Value::Null;
        }
        if let (Some(width), Some(height)) = (self.width, self.height) {
            viewport["viewport"] = json!({"width": width, "height": height});
        }
        if let Some(ratio) = self.device_scale_factor {
            viewport["devicePixelRatio"] = json!(ratio);
        }
        Some(viewport)
    }

    /// The JavaScript that checks `timezone` and `locale` with the page's
    /// Intl before anything is set: Chrome takes an unknown time zone
    /// without a word and keeps the old one. `null`, or the error.
    pub(crate) fn names_check(&self) -> Option<String> {
        if self.timezone.is_none() && self.locale.is_none() {
            return None;
        }
        let literal = |text: &Option<String>| {
            text.as_deref()
                .map_or_else(|| "null".to_string(), crate::util::js::string_literal)
        };
        let (zone, locale) = (literal(&self.timezone), literal(&self.locale));
        Some(format!(
            "(() => {{ try {{ const zone = {zone}, locale = {locale}; \
             if (zone !== null) new Intl.DateTimeFormat('en', {{ timeZone: zone }}); \
             if (locale !== null) Intl.getCanonicalLocales(locale); return null; }} \
             catch (e) {{ return e.message; }} }})()"
        ))
    }

    /// The error of a failed [`Self::names_check`], if it failed.
    pub(crate) fn names_error(checked: &Value) -> Result<(), CallToolError> {
        match checked.as_str() {
            Some(message) => Err(CallToolError::from_message(format!(
                "emulate: {message} (timezone takes an IANA name such as 'Asia/Tokyo', locale a tag such as 'fr-FR'); nothing was changed."
            ))),
            None => Ok(()),
        }
    }

    /// The JavaScript that reads what the page sees (shared by every
    /// browser), with the position it reads when the call set one.
    pub(crate) fn measure(&self) -> String {
        match self.geolocation {
            Some(_) => format!(
                "(async () => Object.assign({EMULATED}, {{ geolocation: await {} }}))()",
                geolocated()
            ),
            None => EMULATED.to_string(),
        }
    }

    /// The reply from what the page sees (shared by every browser).
    pub(crate) fn reply(&self, seen: &Value) -> CallToolResult {
        let first = if self.resets() {
            "Emulation reset; the page sees:".to_string()
        } else {
            "Emulating; the page sees:".to_string()
        };
        let body = serde_json::to_string_pretty(seen).unwrap_or_default();
        CallToolResult::text_content(vec![format!("{first}\n{body}").into()])
    }

    /// The CDP commands of the call, in order, the viewport and media ones
    /// with `state`, what the tab emulates with this call merged in.
    pub(crate) fn cdp_commands(&self, state: &Emulation) -> Vec<(&'static str, Value)> {
        if self.resets() {
            return reset_commands(state);
        }
        let mut commands = Vec::new();
        if self.sets_viewport() {
            commands.extend(state.device_metrics());
        }
        if !self.media_options().is_empty() {
            commands.push(("Emulation.setEmulatedMedia", cdp_media(state)));
        }
        commands.extend(self.cdp_identity());
        if let Some(rate) = self.cpu_throttling {
            commands.push(("Emulation.setCPUThrottlingRate", json!({"rate": rate})));
        }
        if let Some(tier) = self.cpu_performance_tier {
            let method = "Emulation.setCPUPerformanceOverride";
            commands.push((method, tier.cdp_override()));
        }
        if self.network_throttling.is_some() {
            let conditions = state.network_conditions();
            commands.push(("Network.emulateNetworkConditions", conditions));
        }
        commands
    }

    /// The user agent, locale, time zone and geolocation overrides given;
    /// a position also grants the permission to read it (the page is
    /// refused it otherwise).
    fn cdp_identity(&self) -> Vec<(&'static str, Value)> {
        let mut commands = Identity::of(self).cdp_commands();
        if self.geolocation.is_some() {
            commands.push((
                "Browser.grantPermissions",
                json!({"permissions": ["geolocation"]}),
            ));
        }
        commands
    }

    /// The WebDriver BiDi overrides of the call for `context` (user agent,
    /// locale, time zone, geolocation), all cleared on a reset.
    pub(crate) fn bidi_overrides(&self, context: &str) -> Vec<(&'static str, Value)> {
        let reset = self.resets();
        let place = self.geolocation.map(|place| {
            json!({"latitude": place.latitude, "longitude": place.longitude, "accuracy": place.accuracy.unwrap_or(1.0)})
        });
        let overrides = [
            (
                "emulation.setUserAgentOverride",
                "userAgent",
                self.user_agent.as_ref().map(|a| json!(a)),
            ),
            (
                "emulation.setLocaleOverride",
                "locale",
                self.locale.as_ref().map(|l| json!(l)),
            ),
            (
                "emulation.setTimezoneOverride",
                "timezone",
                self.timezone.as_ref().map(|z| json!(z)),
            ),
            ("emulation.setGeolocationOverride", "coordinates", place),
        ];
        overrides
            .into_iter()
            .filter(|(_, _, value)| reset || value.is_some())
            .map(|(method, key, value)| {
                (
                    method,
                    json!({key: value.unwrap_or(Value::Null), "contexts": [context]}),
                )
            })
            .collect()
    }
}

/// The command of a reset that takes back the permissions `emulate`
/// granted: those of the browser context, every origin's
/// (`Browser.grantPermissions` without an origin), so a reset sends it only
/// when no other tab of it emulates a position
/// ([`position_emulated_elsewhere`]).
const RESET_PERMISSIONS: &str = "Browser.resetPermissions";

/// Names `context`, an isolated tab's (#384), in the commands that change
/// the permissions of a browser context: the browser's own otherwise.
fn in_context(commands: &mut [(&'static str, Value)], context: Option<&str>) {
    let Some(context) = context else {
        return;
    };
    for (method, params) in commands {
        if method.starts_with("Browser.") {
            params["browserContextId"] = json!(context);
        }
    }
}

/// Whether a tab of `session` other than the one whose emulation is `own`
/// emulates a position in the browser context `context`: the geolocation
/// permission Chrome grants for one is the context's, and a reset of
/// another tab took it back from it (#306: its page was refused its
/// position).
async fn position_emulated_elsewhere(
    session: &crate::handler::BrowserSession,
    context: Option<&str>,
    own: &std::sync::Arc<tokio::sync::Mutex<Emulation>>,
) -> bool {
    let states: Vec<_> = {
        let tabs = crate::util::sync::read(&session.tabs);
        let tabs = tabs.tabs.values();
        let sharing = tabs.filter(|tab| tab.context.as_deref() == context);
        let sharing = sharing.map(|tab| tab.emulation_state.clone());
        let page = context.is_none().then(|| session.emulation_state.clone());
        sharing.chain(page).collect()
    };
    for state in states {
        if !std::sync::Arc::ptr_eq(&state, own) && state.lock().await.identity.geolocation.is_some()
        {
            return true;
        }
    }
    false
}

/// The overrides Chrome holds once per renderer process, not per tab, by
/// their command (#351): a page and the popups it opens on its site share
/// one process, so the first tab's locale or time zone is the others' too;
/// Chrome refuses another tab's, and refuses to remove from a tab what
/// another holds.
const PER_PROCESS: [(&str, &str); 2] = [
    ("Emulation.setLocaleOverride", "locale"),
    ("Emulation.setTimezoneOverride", "time zone"),
];

/// What a per-process command overrides ([`PER_PROCESS`]).
fn per_process(method: &str) -> Option<&'static str> {
    PER_PROCESS
        .iter()
        .find(|(command, _)| *command == method)
        .map(|(_, what)| *what)
}

/// The other tabs of an instance that emulate a locale or a time zone, as
/// `tab-1 emulates 'fr-FR'`: whom a refusal names (#351).
#[derive(Debug, Default)]
pub(crate) struct Elsewhere {
    locale: Vec<String>,
    timezone: Vec<String>,
}

impl Elsewhere {
    /// [`Self::of`] for a call that gives a locale or a time zone (none
    /// else can be refused so).
    async fn for_call(
        args: &EmulateTool,
        session: &crate::handler::BrowserSession,
        own: &std::sync::Arc<tokio::sync::Mutex<Emulation>>,
    ) -> Self {
        if args.locale.is_none() && args.timezone.is_none() {
            return Self::default();
        }
        Self::of(session, own).await
    }

    /// The tabs of `session` other than the one whose emulation is `own`
    /// that emulate a locale or a time zone, in tab order.
    async fn of(
        session: &crate::handler::BrowserSession,
        own: &std::sync::Arc<tokio::sync::Mutex<Emulation>>,
    ) -> Self {
        let mut states: Vec<_> = {
            let tabs = crate::util::sync::read(&session.tabs);
            let tabs = tabs.tabs.iter();
            tabs.map(|(id, tab)| (id.clone(), tab.emulation_state.clone()))
                .collect()
        };
        states.sort_by_key(|(id, _)| (id.len(), id.clone()));
        let mut elsewhere = Self::default();
        for (id, state) in states {
            if std::sync::Arc::ptr_eq(&state, own) {
                continue;
            }
            let identity = state.lock().await.identity.clone();
            let named = |value: String| format!("{id} emulates '{value}'");
            elsewhere.locale.extend(identity.locale.map(named));
            elsewhere.timezone.extend(identity.timezone.map(named));
        }
        elsewhere
    }

    /// The error of a `what` (locale, time zone) Chrome refused: another
    /// tab of the tab's renderer process holds one.
    fn refusal(&self, what: &str) -> String {
        let holders = match what {
            "locale" => &self.locale,
            _ => &self.timezone,
        };
        let named = match holders.as_slice() {
            [] => String::new(),
            some => format!("; {}", some.join(", ")),
        };
        format!(
            "Chrome refused the {what}: it keeps one {what} per renderer process, and another tab of this tab's process holds one, which this tab reads (a page and the popups it opens on its site share a process{named}). Emulate the {what} on the tab that set it, which changes both, or reset that tab first. The call stopped there."
        )
    }
}

/// The CDP commands of a reset: every emulation removed, the offline
/// switch of `state` (the tab reset) kept.
fn reset_commands(state: &Emulation) -> Vec<(&'static str, Value)> {
    vec![
        ("Emulation.clearDeviceMetricsOverride", json!({})),
        (
            "Emulation.setTouchEmulationEnabled",
            json!({"enabled": false}),
        ),
        (
            "Emulation.setEmulatedMedia",
            json!({"media": "", "features": []}),
        ),
        ("Emulation.setUserAgentOverride", json!({"userAgent": ""})),
        ("Emulation.setLocaleOverride", json!({})),
        ("Emulation.setTimezoneOverride", json!({"timezoneId": ""})),
        ("Emulation.clearGeolocationOverride", json!({})),
        (RESET_PERMISSIONS, json!({})),
        ("Emulation.setCPUThrottlingRate", json!({"rate": 1})),
        (BEST_EFFORT_ON_RESET, json!({})),
        (
            "Network.emulateNetworkConditions",
            state.network_conditions(),
        ),
    ]
}

/// `Emulation.setEmulatedMedia` for the media `state` emulates.
fn cdp_media(state: &Emulation) -> Value {
    {
        let mut features = Vec::new();
        if let Some(scheme) = state.color_scheme {
            let value = if scheme == ColorScheme::Dark {
                "dark"
            } else {
                "light"
            };
            features.push(json!({"name": "prefers-color-scheme", "value": value}));
        }
        if let Some(reduce) = state.reduced_motion {
            let value = if reduce { "reduce" } else { "no-preference" };
            features.push(json!({"name": "prefers-reduced-motion", "value": value}));
        }
        if let Some(active) = state.forced_colors {
            let value = if active { "active" } else { "none" };
            features.push(json!({"name": "forced-colors", "value": value}));
        }
        let media = match state.media {
            Some(MediaType::Print) => "print",
            Some(MediaType::Screen) => "screen",
            None => "",
        };
        json!({"media": media, "features": features})
    }
}

impl EmulateTool {
    pub async fn handle(
        params: CallToolRequestParams,
        handler: &McpHandler,
    ) -> Result<CallToolResult, CallToolError> {
        let args: EmulateTool = crate::handler::parse_args(params)?;
        args.check_arguments()?;
        let session = handler.session(args.instance_id.clone()).await?;
        let target =
            crate::handler::resolve_target(handler, args.instance_id.clone(), args.tab_id.clone())
                .await?;
        if let Some(check) = args.names_check() {
            Self::names_error(&crate::handler::snippet_value(&target, &check).await?)?;
        }
        let own = session.emulation_state(args.tab_id.clone())?;
        let context = session.context_of(&target);
        let shared =
            args.resets() && position_emulated_elsewhere(&session, context.as_deref(), &own).await;
        let elsewhere = Elsewhere::for_call(&args, &session, &own).await;
        let merged = change(&session, args.tab_id.clone(), &target, |emulated| {
            let next = emulated.merged(&args);
            let mut commands = args.cdp_commands(&next);
            commands.retain(|(method, _)| !(shared && *method == RESET_PERMISSIONS));
            in_context(&mut commands, context.as_deref());
            Change {
                next,
                commands,
                reset: args.resets(),
                elsewhere,
            }
        })
        .await?;
        let mut seen = args.seen(&target).await?;
        merged.annotate(&args, &mut seen);
        Ok(args.reply(&seen))
    }

    /// What the Chrome page `target` sees after the call. The position it
    /// reads comes in a promise, awaited; Chrome runs no microtask while the
    /// page is paused in the debugger, so it is left out then (ISSUE-64), but
    /// not while a frame of another origin alone is (#466).
    async fn seen(&self, target: &CdpTarget) -> Result<Value, CallToolError> {
        if target.paused_here().await.is_some() {
            let mut seen = crate::handler::snippet_value(target, EMULATED).await?;
            if self.geolocation.is_some() {
                seen["geolocation"] = json!(PAUSED_POSITION);
            }
            return Ok(seen);
        }
        // Chrome answers the override before the renderer resized: the page
        // is measured once it did (ISSUE-74).
        let resized = self.sets_viewport() || self.resets();
        let measure = match (resized, self.geolocation.is_some()) {
            (true, _) => after_resize(&self.measure()),
            (false, true) => self.measure(),
            (false, false) => return crate::handler::snippet_value(target, EMULATED).await,
        };
        page_wait::value(target, &measure).await
    }
}

/// What a call changes in a tab's emulation (see [`change`]).
pub(crate) struct Change {
    /// The emulation after the call.
    pub(crate) next: Emulation,
    /// The commands that have Chrome take it.
    pub(crate) commands: Vec<(&'static str, Value)>,
    /// Whether the call resets it ([`apply`]).
    pub(crate) reset: bool,
    /// The other tabs that emulate a locale or a time zone, which a
    /// refusal of Chrome's names (#351).
    pub(crate) elsewhere: Elsewhere,
}

/// Changes the emulation of `session`'s tab `tab_id` (its CDP target
/// `target`) as `make` says from the one before, in the tab and then in
/// its frames of another origin, each emulated apart (#227, best effort);
/// held from the read until it is kept, so a call sent at once changes it
/// after, not what both started from (#226). The emulation after.
pub(crate) async fn change(
    session: &crate::handler::BrowserSession,
    tab_id: Option<String>,
    target: &CdpTarget,
    make: impl FnOnce(&Emulation) -> Change + Send,
) -> Result<Emulation, CallToolError> {
    let state = session.emulation_state(tab_id.clone())?;
    let mut emulated = state.lock().await;
    let planned = make(&emulated);
    apply(target, &planned).await?;
    *emulated = planned.next.clone();
    let debugger = session.debugger_state(tab_id)?;
    let frames = debugger.lock().await.debugged_frames();
    to_frames(&frames, &frame_part(&planned.commands)).await;
    Ok(planned.next)
}

/// Sends the commands of `change` in order, failing at the first refused
/// one, except, on a reset, [`BEST_EFFORT_ON_RESET`], which an older
/// Chrome does not know, and a locale or time zone another tab of the
/// process holds, which is not the tab's to remove (#351: the popup's
/// reset failed, and stopped there). A locale or time zone refused
/// otherwise fails naming why ([`Elsewhere::refusal`]).
async fn apply(target: &CdpTarget, change: &Change) -> Result<(), CallToolError> {
    for (method, params) in &change.commands {
        let sent = crate::handler::send_or(target, method, params.clone(), "CDP Error").await;
        let shared = per_process(method);
        match (sent, shared) {
            (Err(_), _) if change.reset && *method == BEST_EFFORT_ON_RESET => {}
            (Err(_), Some(_)) if change.reset => {}
            (Err(_), Some(what)) => {
                return Err(CallToolError::from_message(change.elsewhere.refusal(what)));
            }
            (other, _) => {
                other?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(args: Value) -> EmulateTool {
        serde_json::from_value(args).unwrap()
    }

    /// LH-EMU-01: what a tab emulates is put back after a tool emulated
    /// something else: its viewport and throttling, or none of them.
    #[test]
    fn an_emulation_is_put_back() {
        // Given a tab that emulates nothing, and one with a phone on 3G
        let none = Emulation::default();
        let args = tool(
            json!({"width": 390, "height": 844, "mobile": true, "network_throttling": "slow-3g"}),
        );
        let phone = none.merged(&args);
        // When their commands are asked for
        let (blank, viewport) = (none.viewport_commands(), phone.viewport_commands());
        // Then nothing set clears the overrides, a set one comes again
        assert_eq!(blank[0].0, "Emulation.clearDeviceMetricsOverride");
        assert_eq!(viewport[0].1["width"], 390);
        assert_eq!(viewport[1].1["enabled"], true);
        assert_eq!(none.throttling_commands()[0].1["rate"], 1.0);
        let network = &phone.throttling_commands()[1].1;
        assert_eq!(network["latency"], 2000.0);
    }

    /// ISSUE-92: a mobile viewport the page lays out wider than asked (no
    /// viewport meta tag: a phone's 980 px) says why; one at the width
    /// asked, or a desktop one, says nothing.
    #[test]
    fn a_mobile_layout_wider_than_asked_is_explained() {
        let phone = tool(json!({"width": 390, "height": 844, "mobile": true}));
        let state = Emulation::default().merged(&phone);
        let mut seen = json!({"width": 980});
        state.annotate(&phone, &mut seen);
        let note = seen["notes"][0].as_str().unwrap();
        assert!(
            note.contains("980 px") && note.contains("390") && note.contains("viewport"),
            "{note}"
        );
        let mut fits = json!({"width": 390});
        state.annotate(&phone, &mut fits);
        assert!(fits.get("notes").is_none());
        // A narrower layout (a viewport meta tag with a fixed width) is not
        // explained by a missing tag; nor is a later call that set no viewport
        let mut narrower = json!({"width": 375});
        state.annotate(&phone, &mut narrower);
        assert!(narrower.get("notes").is_none());
        let dark = tool(json!({"color_scheme": "dark"}));
        let mut later = json!({"width": 980});
        state.merged(&dark).annotate(&dark, &mut later);
        assert!(later.get("notes").is_none());
        let desktop = tool(json!({"width": 390, "height": 844}));
        let mut seen = json!({"width": 980});
        Emulation::default()
            .merged(&desktop)
            .annotate(&desktop, &mut seen);
        assert!(seen.get("notes").is_none());
    }

    /// ISSUE-64 (Chrome): on a page paused in the debugger, what the page
    /// sees is read without awaiting a promise (Chrome runs no microtask
    /// then, so the call waited for the 10 s timeout); the position it
    /// would read from a promise is left out, saying so. #466: not when a
    /// frame of another origin alone is paused.
    #[tokio::test]
    async fn paused_page_is_measured_without_awaiting() {
        use crate::handler::cdp_domains::frame_scope::tests::with_a_watched_frame;
        use crate::handler::cdp_domains::tests::{call, reply_text, spawn_recording_mock};
        for framed in [false, true] {
            // Given a tab whose page, or a frame of it alone, is paused in the debugger
            let mock = spawn_recording_mock().await;
            let (handler, frame) = with_a_watched_frame(mock).await;
            mock.respond_with(
                "Runtime.evaluate",
                |_| json!({"result": {"result": {"type": "object", "value": {"width": 800}}}}),
            );
            let session = handler.session(None).await.unwrap();
            let debugger = session.debugger_state(None).unwrap();
            let mut paused = debugger.lock().await;
            paused.paused_call_frame_id = Some("f1".into());
            paused.paused_frame = framed.then_some(frame);
            drop(paused);
            // When emulate sets a position
            let args = json!({"geolocation": {"latitude": 1.0, "longitude": 2.0}});
            let reply = EmulateTool::handle(call("emulate", args), &handler).await;
            let text = reply_text(&reply.unwrap());
            // Then nothing was awaited in the one paused, and the reply says why the
            // position is missing
            let reads = mock.commands_named("Runtime.evaluate");
            let awaited = reads.iter().any(|c| c.params["awaitPromise"] == true);
            assert_eq!(awaited, framed, "{text}");
            assert_eq!(!text.contains("paused in the debugger"), framed, "{text}");
        }
    }

    /// ISSUE-74 (Chrome): a call that resizes the viewport (or resets it)
    /// measures what the page sees once the resize landed: Chrome answers
    /// the override before the renderer resized, so the reply could hold
    /// the previous size. Other options are measured at once.
    #[tokio::test]
    async fn a_resize_is_measured_once_it_landed() {
        use crate::handler::cdp_domains::tests::{call, mock_handler, spawn_recording_mock};
        for (args, waits) in [
            (json!({"width": 400, "height": 300}), true),
            (json!({"reset": true}), true),
            (json!({"color_scheme": "dark"}), false),
        ] {
            // Given a Chrome tab
            let mock = spawn_recording_mock().await;
            mock.respond_with(
                "Runtime.evaluate",
                |_| json!({"result": {"result": {"type": "object", "value": {"width": 400}}}}),
            );
            let handler = mock_handler(mock.http_port);
            // When emulate runs
            EmulateTool::handle(call("emulate", args.clone()), &handler)
                .await
                .unwrap();
            // Then the measure waits for the resize only when it resized
            let reads = mock.commands_named("Runtime.evaluate");
            let read = &reads.last().unwrap().params;
            let expression = read["expression"].as_str().unwrap();
            assert_eq!(
                expression.contains("requestAnimationFrame"),
                waits,
                "{args}"
            );
            assert_eq!(read["awaitPromise"] == json!(true), waits, "{args}");
        }
    }

    /// #226 (Chrome): calls sent at once to a tab each add to the others:
    /// each merges what the tab emulates once the call before it was sent,
    /// so none resends the media features or device metrics without
    /// another's.
    #[tokio::test]
    async fn calls_at_once_add_to_each_other() {
        use crate::handler::cdp_domains::tests::{call, mock_handler, spawn_recording_mock};
        // Given a Chrome tab
        let mock = spawn_recording_mock().await;
        mock.respond_with(
            "Runtime.evaluate",
            |_| json!({"result": {"result": {"type": "object", "value": {}}}}),
        );
        let handler = mock_handler(mock.http_port);
        // When two media options and two viewport options are asked at once
        let calls = [
            json!({"color_scheme": "dark"}),
            json!({"reduced_motion": true}),
            json!({"device_scale_factor": 2.0}),
            json!({"width": 480, "height": 600}),
        ];
        let replies = futures_util::future::join_all(
            calls
                .into_iter()
                .map(|args| EmulateTool::handle(call("emulate", args), &handler)),
        )
        .await;
        assert!(replies.iter().all(Result::is_ok));
        // Then the last media and metrics Chrome got hold both options of each
        let media = mock.commands_named("Emulation.setEmulatedMedia");
        let features = &media.last().unwrap().params["features"];
        assert_eq!(features.as_array().unwrap().len(), 2, "{features}");
        let metrics = mock.commands_named("Emulation.setDeviceMetricsOverride");
        let last = &metrics.last().unwrap().params;
        assert_eq!(
            (&last["width"], &last["deviceScaleFactor"]),
            (&json!(480), &json!(2.0)),
            "{last}"
        );
    }

    /// #306 (Chrome): the geolocation permission Chrome grants for a
    /// position is the browser's: a reset of one tab leaves it while
    /// another tab emulates a position (the other tab's page was refused
    /// its position), and takes it back once none does.
    #[tokio::test]
    async fn a_reset_leaves_the_permission_another_tab_needs() {
        use crate::handler::cdp_domains::tests::{call, mock_handler, spawn_recording_mock};
        // Given two tabs, the second emulating a position
        let mock = spawn_recording_mock().await;
        mock.respond_with(
            "Runtime.evaluate",
            |_| json!({"result": {"result": {"type": "object", "value": {}}}}),
        );
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        let tab = |id| {
            crate::handler::cdp_domains::tests::register_target_on(&session, mock.http_port, id)
        };
        let (first, other) = (tab("T-page-1").await, tab("T-page-2").await);
        let emulate = |args: Value| EmulateTool::handle(call("emulate", args), &handler);
        let place = json!({"latitude": -33.9, "longitude": 151.2});
        emulate(json!({"tab_id": other, "geolocation": place}))
            .await
            .unwrap();
        // When the first tab is reset, Then the permission stays
        emulate(json!({"tab_id": first, "reset": true}))
            .await
            .unwrap();
        assert!(mock.commands_named("Browser.resetPermissions").is_empty());
        assert_eq!(
            mock.commands_named("Emulation.clearGeolocationOverride")
                .len(),
            1
        );
        // When the second one is reset too, Then it is taken back
        emulate(json!({"tab_id": other, "reset": true}))
            .await
            .unwrap();
        assert_eq!(mock.commands_named("Browser.resetPermissions").len(), 1);
    }

    /// #384 (Chrome): the permission of an isolated tab's position is
    /// granted in its browser context, and taken back there though a tab of
    /// another one emulates a position too.
    #[tokio::test]
    async fn a_position_is_granted_in_the_context_of_the_tab() {
        use crate::handler::cdp_domains::tests::{call, mock_handler, spawn_recording_mock};
        // Given a tab, and an isolated one
        let mock = spawn_recording_mock().await;
        mock.respond_with(
            "Runtime.evaluate",
            |_| json!({"result": {"result": {"type": "object", "value": {}}}}),
        );
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        let tab = |id| {
            crate::handler::cdp_domains::tests::register_target_on(&session, mock.http_port, id)
        };
        let (normal, isolated) = (tab("T-page-1").await, tab("T-page-2").await);
        if let Some(entry) = crate::util::sync::write(&session.tabs)
            .tabs
            .get_mut(&isolated)
        {
            entry.context = Some("C1".into());
        }
        // When both emulate a position, and the isolated one is reset
        let emulate = |args: Value| EmulateTool::handle(call("emulate", args), &handler);
        let place = json!({"latitude": -33.9, "longitude": 151.2});
        for tab in [&normal, &isolated] {
            emulate(json!({"tab_id": tab, "geolocation": place}))
                .await
                .unwrap();
        }
        emulate(json!({"tab_id": isolated, "reset": true}))
            .await
            .unwrap();
        // Then each was granted in its context, and that one taken back
        let contexts = |method: &str| -> Vec<Value> {
            let sent = mock.commands_named(method).into_iter();
            sent.map(|c| c.params["browserContextId"].clone()).collect()
        };
        assert_eq!(
            contexts("Browser.grantPermissions"),
            [Value::Null, json!("C1")]
        );
        assert_eq!(contexts(RESET_PERMISSIONS), [json!("C1")]);
    }

    /// #351 (Chrome): a locale and a time zone are a renderer process's: a
    /// tab whose process another tab's override holds (a page's popup of
    /// its site) is refused its own, the error naming the tab that holds
    /// one; its reset goes on past the overrides it does not hold (it
    /// stopped there, failing).
    #[tokio::test]
    async fn a_locale_or_time_zone_another_tab_holds_is_explained() {
        use crate::handler::cdp_domains::tests::{call, mock_handler, spawn_recording_mock};
        // Given a tab emulating Tokyo, and Chrome holding it for the process
        let mock = spawn_recording_mock().await;
        mock.respond_with(
            "Runtime.evaluate",
            |_| json!({"result": {"result": {"type": "object", "value": {}}}}),
        );
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        let tab = |id| {
            crate::handler::cdp_domains::tests::register_target_on(&session, mock.http_port, id)
        };
        let (opener, popup) = (tab("T-page-1").await, tab("T-page-2").await);
        let emulate = |args: Value| EmulateTool::handle(call("emulate", args), &handler);
        emulate(json!({"tab_id": opener, "timezone": "Asia/Tokyo"}))
            .await
            .unwrap();
        let held = |_: &Value| json!({"error": {"code": -32000, "message": "Timezone override is already in effect"}});
        mock.respond_with("Emulation.setTimezoneOverride", held);
        mock.respond_with("Emulation.setLocaleOverride", |_| json!({"error": {"code": -32000, "message": "Another locale override is already in effect"}}));
        // When the popup asks for its own, Then the error says why and names the opener
        let args = json!({"tab_id": popup, "timezone": "America/New_York", "geolocation": {"latitude": 1.0, "longitude": 2.0}});
        let error = emulate(args).await.unwrap_err().to_string();
        assert!(
            error.starts_with(
                "Chrome refused the time zone: it keeps one time zone per renderer process"
            ),
            "{error}"
        );
        assert!(
            error.contains(&format!("{opener} emulates 'Asia/Tokyo'")),
            "{error}"
        );
        assert!(!error.contains("CDP Error"), "{error}");
        // And the call stopped there
        assert!(
            mock.commands_named("Emulation.setGeolocationOverride")
                .is_empty()
        );
        // When the popup is reset, Then it goes on past the overrides it does not hold
        emulate(json!({"tab_id": popup, "reset": true}))
            .await
            .unwrap();
        assert_eq!(
            mock.commands_named("Emulation.setCPUThrottlingRate").len(),
            1
        );
    }

    /// #231 (Chrome): the network throttling and `set_offline`'s switch go
    /// in one command, so each sends the other's part again: throttling an
    /// offline tab keeps it offline, and a reset keeps it offline too
    /// (`set_offline` lasts until set again).
    #[test]
    fn throttling_keeps_the_tab_offline() {
        // Given an offline tab
        let offline = Emulation::default().with_offline(true);
        // When it is throttled
        let throttle = tool(json!({"network_throttling": "4g"}));
        let state = offline.merged(&throttle);
        let commands = throttle.cdp_commands(&state);
        // Then Chrome gets the throttling with the tab still offline
        let conditions = json!({"offline": true, "latency": 165.0,
            "downloadThroughput": 1_012_500.0, "uploadThroughput": 168_750.0});
        assert_eq!(
            commands,
            [("Network.emulateNetworkConditions", conditions.clone())]
        );
        // And taken back online, it keeps the throttling
        let online = state.with_offline(false).network_conditions();
        assert_eq!(online["offline"], false);
        assert_eq!(online["latency"], 165.0);
        // And a reset removes the throttling, not the offline switch
        let reset = tool(json!({"reset": true}));
        let state = state.merged(&reset);
        let commands = reset.cdp_commands(&state);
        let (method, sent) = commands.last().unwrap();
        assert_eq!(*method, "Network.emulateNetworkConditions");
        assert_eq!(
            *sent,
            json!({"offline": true, "latency": 0.0, "downloadThroughput": -1.0, "uploadThroughput": -1.0})
        );
    }

    /// #227 (Chrome): a frame of another origin is a target of its own,
    /// which Chrome emulates apart: it gets what the tab emulates but the
    /// viewport (it lays out in the page's) and the browser's permission,
    /// when it attaches and with each call after.
    #[test]
    fn frames_of_another_origin_get_all_but_the_viewport() {
        // Given a tab emulating an identity, media, throttling, and offline
        let args = tool(
            json!({"user_agent": "UA", "locale": "fr-FR", "timezone": "Asia/Tokyo",
            "geolocation": {"latitude": 1.0, "longitude": 2.0}, "color_scheme": "dark",
            "width": 400, "height": 300, "cpu_throttling": 4.0, "network_throttling": "4g"}),
        );
        let state = Emulation::default().merged(&args).with_offline(true);
        // When a frame of another origin attaches, Then it gets all but the viewport
        let methods = |commands: Vec<(&'static str, Value)>| -> Vec<&'static str> {
            commands.into_iter().map(|(method, _)| method).collect()
        };
        let replayed = state.frame_commands();
        assert_eq!(
            methods(replayed.clone()),
            [
                "Emulation.setUserAgentOverride",
                "Emulation.setLocaleOverride",
                "Emulation.setTimezoneOverride",
                "Emulation.setGeolocationOverride",
                "Emulation.setEmulatedMedia",
                "Emulation.setCPUThrottlingRate",
                "Network.emulateNetworkConditions",
            ]
        );
        assert_eq!(replayed[6].1["offline"], true);
        // And a call's own commands reach it but the viewport and the permission
        let sent = frame_part(&args.cdp_commands(&state));
        assert!(
            !methods(sent.clone())
                .iter()
                .any(|m| m.contains("DeviceMetrics")
                    || m.contains("Touch")
                    || m.starts_with("Browser."))
        );
        assert_eq!(sent.len(), 7, "{sent:?}");
        // And a reset clears all it emulated there, the viewport left alone
        let reset = tool(json!({"reset": true}));
        let cleared = frame_part(&reset.cdp_commands(&state.merged(&reset)));
        assert!(methods(cleared.clone()).contains(&"Emulation.setUserAgentOverride"));
        assert!(!methods(cleared).contains(&"Emulation.clearDeviceMetricsOverride"));
        // And an emulation that sets nothing replays nothing
        assert!(Emulation::default().frame_commands().is_empty());
    }

    /// #227 (Chrome): a call reaches the tab's watched frames of another
    /// origin too, in their own sessions.
    #[tokio::test]
    async fn a_call_reaches_the_frames_of_another_origin() {
        use crate::handler::cdp_domains::tests::{call, mock_handler, spawn_recording_mock};
        // Given a tab with a watched frame of another origin
        let mock = spawn_recording_mock().await;
        mock.respond_with(
            "Runtime.evaluate",
            |_| json!({"result": {"result": {"type": "object", "value": {}}}}),
        );
        let handler = mock_handler(mock.http_port);
        let address = format!("127.0.0.1:{}", mock.http_port);
        let browser =
            cdp_browser_lite::BrowserClient::connect(&address, std::time::Duration::from_secs(2))
                .await
                .unwrap();
        let frame = browser.attach("T-frame").await.unwrap();
        let session = handler.session(None).await.unwrap();
        let debugger = session.debugger_state(None).unwrap();
        debugger
            .lock()
            .await
            .register_frame("T-frame", frame.clone());
        // When the user agent is emulated
        EmulateTool::handle(call("emulate", json!({"user_agent": "QA-UA"})), &handler)
            .await
            .unwrap();
        // Then the frame got it in its session too
        let sessions: Vec<Option<String>> = mock
            .commands_named("Emulation.setUserAgentOverride")
            .into_iter()
            .map(|c| c.session_id)
            .collect();
        assert!(
            sessions.contains(&Some(frame.session_id().to_string())),
            "{sessions:?}"
        );
        assert_eq!(sessions.len(), 2);
    }

    /// ISSUE-9: options that make no sense are refused before any browser
    /// work.
    #[test]
    fn senseless_options_are_refused() {
        let error = |args: Value| tool(args).check_arguments().unwrap_err().to_string();
        assert!(error(json!({})).contains("emulate needs a viewport, media, user_agent"));
        assert!(error(json!({"width": 400})).contains("go together"));
        assert!(error(json!({"width": 0, "height": 10})).contains("got 0"));
        assert!(error(json!({"device_scale_factor": 9.0})).contains("0.5 to 5"));
        assert!(error(json!({"reset": true, "color_scheme": "dark"})).contains("no other option"));
        let far = json!({"geolocation": {"latitude": 100.0, "longitude": 0.0}});
        assert!(error(far).contains("latitude must be -90 to 90"));
        assert!(error(json!({"user_agent": " "})).contains("'reset'"));
        assert!(
            tool(json!({"color_scheme": "dark"}))
                .check_arguments()
                .is_ok()
        );
    }

    /// ISSUE-9 (Chrome): a mobile viewport sets the metrics and touch; media
    /// options become one setEmulatedMedia with only the given features;
    /// reset clears all three.
    #[test]
    fn options_become_cdp_commands() {
        let phone = tool(
            json!({"width": 375, "height": 667, "device_scale_factor": 2.0, "mobile": true, "color_scheme": "dark", "media": "print"}),
        );
        let commands = phone.cdp_commands(&Emulation::default().merged(&phone));
        let methods: Vec<&str> = commands.iter().map(|(m, _)| *m).collect();
        assert_eq!(
            methods,
            [
                "Emulation.setDeviceMetricsOverride",
                "Emulation.setTouchEmulationEnabled",
                "Emulation.setEmulatedMedia"
            ]
        );
        assert_eq!(
            commands[0].1,
            json!({"width": 375, "height": 667, "deviceScaleFactor": 2.0, "mobile": true})
        );
        assert_eq!(
            commands[2].1,
            json!({"media": "print", "features": [{"name": "prefers-color-scheme", "value": "dark"}]})
        );
        let reset = tool(json!({"reset": true}));
        assert_eq!(reset.cdp_commands(&Emulation::default()).len(), 11);
    }

    /// ISSUE-43: each call adds to the earlier ones: Chrome replaces its
    /// device metrics and its media features as a whole, so they are sent
    /// again with what earlier calls set.
    #[test]
    fn calls_add_to_earlier_ones() {
        // Given a dark phone viewport
        let first = tool(
            json!({"color_scheme": "dark", "width": 390, "height": 844, "device_scale_factor": 3.0}),
        );
        let state = Emulation::default().merged(&first);
        // When only reduced motion is asked, Then the colour scheme stays
        let motion = tool(json!({"reduced_motion": true}));
        let state = state.merged(&motion);
        let commands = motion.cdp_commands(&state);
        assert_eq!(commands.len(), 1);
        let features = &commands[0].1["features"];
        assert_eq!(features.as_array().unwrap().len(), 2, "{features}");
        // When only the device scale factor is asked, Then the size stays
        let ratio = tool(json!({"device_scale_factor": 2.0}));
        let commands = ratio.cdp_commands(&state.merged(&ratio));
        assert_eq!(
            commands[0].1,
            json!({"width": 390, "height": 844, "deviceScaleFactor": 2.0, "mobile": false})
        );
    }

    /// ISSUE-43: the time zone and locale are checked by the page's Intl
    /// first (Chrome takes an unknown zone silently); the error says what
    /// both take.
    #[test]
    fn names_are_checked_first() {
        let check = tool(json!({"timezone": "Mars/Base"}))
            .names_check()
            .unwrap();
        assert!(
            check.contains("const zone = \"Mars/Base\", locale = null;"),
            "{check}"
        );
        assert!(
            check.contains("new Intl.DateTimeFormat('en', { timeZone: zone })"),
            "{check}"
        );
        assert!(
            tool(json!({"width": 1, "height": 1}))
                .names_check()
                .is_none()
        );
        let error = EmulateTool::names_error(&json!("Invalid time zone specified: Mars/Base"))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("IANA name such as 'Asia/Tokyo'")
                && error.contains("nothing was changed"),
            "{error}"
        );
        assert!(EmulateTool::names_error(&Value::Null).is_ok());
    }

    /// ISSUE-43: user agent, locale, time zone and geolocation become
    /// their Chrome overrides (geolocation also grants the permission the
    /// page needs to read it) and WebDriver BiDi's on Firefox.
    #[test]
    fn identity_and_place_overrides() {
        let args = tool(
            json!({"user_agent": "Agent/1", "locale": "fr-FR", "timezone": "Asia/Tokyo",
            "geolocation": {"latitude": 40.4, "longitude": -3.7}}),
        );
        let commands = args.cdp_commands(&Emulation::default());
        let methods: Vec<&str> = commands.iter().map(|(m, _)| *m).collect();
        assert_eq!(
            methods,
            [
                "Emulation.setUserAgentOverride",
                "Emulation.setLocaleOverride",
                "Emulation.setTimezoneOverride",
                "Emulation.setGeolocationOverride",
                "Browser.grantPermissions"
            ]
        );
        assert_eq!(
            commands[3].1,
            json!({"latitude": 40.4, "longitude": -3.7, "accuracy": 1.0})
        );
        let bidi = args.bidi_overrides("C1");
        let methods: Vec<&str> = bidi.iter().map(|(m, _)| *m).collect();
        assert_eq!(
            methods,
            [
                "emulation.setUserAgentOverride",
                "emulation.setLocaleOverride",
                "emulation.setTimezoneOverride",
                "emulation.setGeolocationOverride"
            ]
        );
        assert_eq!(
            bidi[2].1,
            json!({"timezone": "Asia/Tokyo", "contexts": ["C1"]})
        );
        let cleared = tool(json!({"reset": true})).bidi_overrides("C1");
        assert_eq!(cleared[0].1, json!({"userAgent": null, "contexts": ["C1"]}));
        assert_eq!(
            cleared[3].1,
            json!({"coordinates": null, "contexts": ["C1"]})
        );
    }

    /// ISSUE-61 (Chrome): the CPU performance tier becomes
    /// `Emulation.setCPUPerformanceOverride`, stays across calls, shows in
    /// the reply, is cleared by `none` (no tier: the override is removed) and
    /// by `reset`, and is refused on Firefox (no `navigator.cpuPerformance`).
    #[test]
    fn cpu_performance_tier() {
        let args = tool(json!({"cpu_performance_tier": "low"}));
        args.check_arguments().unwrap();
        let refused = args.check_on_firefox().unwrap_err().to_string();
        assert!(refused.contains("no navigator.cpuPerformance"), "{refused}");
        let state = Emulation::default().merged(&args);
        assert_eq!(
            args.cdp_commands(&state),
            [(
                "Emulation.setCPUPerformanceOverride",
                json!({"performanceTier": "low"})
            )]
        );
        let later = tool(json!({"color_scheme": "dark"}));
        let state = state.merged(&later);
        let mut seen = json!({});
        state.annotate(&later, &mut seen);
        assert_eq!(seen["cpu_performance_tier"], "low");
        let clear = tool(json!({"cpu_performance_tier": "none"}));
        let cleared = state.merged(&clear);
        assert_eq!(
            clear.cdp_commands(&cleared),
            [("Emulation.setCPUPerformanceOverride", json!({}))]
        );
        let mut seen = json!({});
        cleared.annotate(&clear, &mut seen);
        assert_eq!(seen["cpu_performance_tier"], "none");
        let reset = tool(json!({"reset": true}));
        let commands = reset.cdp_commands(&Emulation::default());
        assert!(commands.contains(&("Emulation.setCPUPerformanceOverride", json!({}))));
        assert!(
            EMULATED.contains("cpu_performance: navigator.cpuPerformance"),
            "{EMULATED}"
        );
    }

    /// #366 (Firefox): each option it cannot emulate is refused with its own
    /// reason, those it can are not named; one it can alone is not refused.
    #[test]
    fn firefox_refuses_each_option_with_its_reason() {
        // Given a call with every option Firefox refuses, and some it takes
        let args = tool(
            json!({"mobile": true, "forced_colors": true, "cpu_throttling": 2.0,
            "cpu_performance_tier": "low", "color_scheme": "dark", "network_throttling": "4g"}),
        );
        // When it is checked for Firefox, Then each refused one says why
        let error = args.check_on_firefox().unwrap_err().to_string();
        for (option, why) in [
            ("mobile", "navigator.maxTouchPoints"),
            ("forced_colors", "for one tab"),
            ("cpu_throttling", "slow a tab's CPU"),
            ("cpu_performance_tier", "no navigator.cpuPerformance"),
        ] {
            let named = format!("{option} not available on Firefox: ");
            let reason = error.split_once(&named).map(|(_, rest)| rest);
            assert!(
                reason.is_some_and(|r| r.split("; ").next().unwrap().contains(why)),
                "{option}: {error}"
            );
        }
        assert!(!error.contains("color_scheme") && !error.contains("network_throttling"));
        assert!(error.ends_with("Nothing was changed."), "{error}");
        // And the options it takes are not refused
        let taken = tool(
            json!({"color_scheme": "dark", "reduced_motion": true, "media": "print",
            "network_throttling": "slow-3g", "width": 390, "height": 844}),
        );
        assert!(taken.check_on_firefox().is_ok());
    }

    /// #366 (Firefox): the colour scheme goes over WebDriver BiDi, reduced
    /// motion and print over the debugger's `target-configuration`; a
    /// reset removes the three, and a call sends only what it gives.
    #[test]
    fn media_become_firefox_overrides() {
        // Given a call with the three, When it is translated
        let args = tool(json!({"color_scheme": "dark", "reduced_motion": true, "media": "print"}));
        // Then each goes where Firefox takes it
        assert_eq!(
            args.bidi_color_scheme("C1"),
            Some(json!({"features": {"prefers-color-scheme": "dark"}, "contexts": ["C1"]}))
        );
        assert_eq!(args.over_debugger(), ["reduced_motion", "media"]);
        let set = json!({"reducedMotionEmulation": "reduce", "printSimulationEnabled": true});
        assert_eq!(Value::Object(args.rdp_configuration()), set);
        // And their other values override too
        let back = tool(json!({"reduced_motion": false, "media": "screen"}));
        let off =
            json!({"reducedMotionEmulation": "no-preference", "printSimulationEnabled": false});
        assert_eq!(Value::Object(back.rdp_configuration()), off);
        assert!(back.bidi_color_scheme("C1").is_none());
        // And a reset removes them
        let reset = tool(json!({"reset": true}));
        assert_eq!(
            reset.bidi_color_scheme("C1"),
            Some(json!({"features": null, "contexts": ["C1"]}))
        );
        let removed = json!({"reducedMotionEmulation": null, "printSimulationEnabled": false});
        assert_eq!(Value::Object(reset.rdp_configuration()), removed);
        // And a viewport touches none of them
        let size = tool(json!({"width": 400, "height": 300}));
        assert!(size.rdp_configuration().is_empty() && size.over_debugger().is_empty());
    }

    /// #366 (Firefox): dark and print together read light there, and the
    /// reply says so; either alone, or a later call about neither, does not.
    #[test]
    fn dark_print_is_explained_on_firefox() {
        let notes = |state: &Emulation, args: &EmulateTool| {
            let mut seen = json!({});
            state.annotate_on_firefox(args, &mut seen);
            seen["notes"][0].as_str().map(str::to_string)
        };
        let (dark, print) = (
            tool(json!({"color_scheme": "dark"})),
            tool(json!({"media": "print"})),
        );
        let state = Emulation::default().merged(&dark);
        assert_eq!(notes(&state, &dark), None);
        let both = state.merged(&print);
        assert!(notes(&both, &print).unwrap().contains("prints light"));
        let slow = tool(json!({"network_throttling": "4g"}));
        assert_eq!(notes(&both.merged(&slow), &slow), None);
    }

    /// ISSUE-52: CPU and network throttling become their Chrome CDP
    /// commands, stay in the tab's emulation state across calls, appear in
    /// the reply, and are refused when out of range.
    #[test]
    fn cpu_and_network_throttling() {
        let error = |args: Value| tool(args).check_arguments().unwrap_err().to_string();
        assert!(error(json!({"cpu_throttling": 0.5})).contains("1 to 20"));
        assert!(error(json!({"cpu_throttling": 25.0})).contains("1 to 20"));
        // Given 4x CPU slowdown and Fast 3G (also accepted by its DevTools name)
        let args = tool(json!({"cpu_throttling": 4.0, "network_throttling": "Fast 3G"}));
        args.check_arguments().unwrap();
        let state = Emulation::default().merged(&args);
        let commands = args.cdp_commands(&state);
        assert_eq!(
            commands,
            [
                ("Emulation.setCPUThrottlingRate", json!({"rate": 4.0})),
                (
                    "Network.emulateNetworkConditions",
                    json!({"offline": false, "latency": 562.5, "downloadThroughput": 180_000.0, "uploadThroughput": 84_375.0})
                )
            ]
        );
        // When a later call only changes the colour scheme, Then the reply still shows the active throttling
        let later = tool(json!({"color_scheme": "dark"}));
        let state = state.merged(&later);
        let mut seen = json!({"width": 800});
        state.annotate(&later, &mut seen);
        assert_eq!(
            (
                seen["cpu_throttling"].clone(),
                seen["network_throttling"].clone()
            ),
            (json!(4.0), json!("fast-3g"))
        );
        // And setting 1 and "none" clears them in the state while confirming them in that call's reply
        let clear = tool(json!({"cpu_throttling": 1.0, "network_throttling": "none"}));
        let state = state.merged(&clear);
        assert_eq!(
            (state.cpu_throttling, state.network_throttling),
            (None, None)
        );
        let mut seen = json!({});
        state.annotate(&clear, &mut seen);
        assert_eq!(
            (
                seen["cpu_throttling"].clone(),
                seen["network_throttling"].clone()
            ),
            (json!(1.0), json!("none"))
        );
    }
}
