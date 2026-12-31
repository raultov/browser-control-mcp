use cdp_browser_lite::{BrowserConfig, LaunchMode, ProfileMode};
use rust_mcp_sdk::macros;

/// Curated Chrome capability presets an MCP client may request when restarting
/// the browser.
///
/// This is deliberately a closed enum rather than free-form command line
/// arguments: it keeps `restart_browser` from becoming an arbitrary Chrome-flag
/// injection point (`--disable-web-security`, `--load-extension`, ...).
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    ::serde::Serialize,
    ::serde::Deserialize,
    macros::JsonSchema,
)]
pub enum ChromeFeature {
    /// Software (SwiftShader) rasterization for WebGL, for GPU-less environments.
    #[serde(rename = "WEBGL_SOFTWARE")]
    WebglSoftware,
}

impl ChromeFeature {
    /// Stable client-facing name of this preset, matching the published schema.
    pub(crate) fn as_name(self) -> &'static str {
        match self {
            Self::WebglSoftware => "WEBGL_SOFTWARE",
        }
    }

    /// Chrome command line switches this preset expands to.
    pub(crate) fn switches(self) -> &'static [&'static str] {
        match self {
            Self::WebglSoftware => &[
                "--use-gl=angle",
                "--use-angle=swiftshader",
                "--enable-unsafe-swiftshader",
            ],
        }
    }
}

/// The port a Chrome is attached to when none is given and the server does
/// not launch its own (a remote `--host`, or `--user-profile`): Chrome's
/// usual debugging port.
pub(crate) const DEFAULT_PORT: u16 = 9222;

/// What `--enable-webmcp` starts Chrome with. Chrome renamed the feature:
/// Chrome 158 and 159 have `WebMCP` only, and Chrome 148 needs the older
/// names too for its DevTools side (#367). A Chrome ignores the names it
/// does not have.
const WEBMCP_SWITCH: &str = "--enable-features=WebMCP,WebMCPTesting,DevToolsWebMCPSupport";

/// What starts Chrome without the desktop's keyring, on Linux and on macOS;
/// each ignores the other's, and Windows has none to ask. Chrome asks the
/// keyring for the key of its cookies, and while it is locked (an automatic
/// login leaves it so) it opens a prompt and loads no page until someone
/// answers it, headless too (#440). Puppeteer and Playwright pass both.
const KEYRING_SWITCHES: [&str; 2] = ["--password-store=basic", "--use-mock-keychain"];

/// The page a launched Chrome's first tab opens, as on Firefox.
const START_PAGE: &str = "about:blank";

/// Where a Chrome launched here is reached, whichever name of this machine
/// `--host` has: Chrome opens its debugging port on this address (#448: with
/// `--host ::1` each call launched one and never found it).
pub(crate) const LAUNCHED_HOST: &str = "127.0.0.1";

#[derive(Debug, Clone)]
pub(crate) struct LaunchParams {
    host: String,
    /// `--port`; `None`: the default instance launches a Chrome of its own
    /// on a port Chrome picks (ISSUE-96).
    port: Option<u16>,
    pub(crate) browser: crate::cli::BrowserFlags,
    pub(crate) enable_webmcp: bool,
    pub(crate) secondary: bool,
    proxy: Option<String>,
    features: Vec<ChromeFeature>,
    seed_profile: Option<std::path::PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LaunchPlan {
    pub(crate) mode: LaunchMode,
    pub(crate) profile: ProfileMode,
    pub(crate) extra_args: Vec<String>,
}

impl LaunchParams {
    pub(crate) fn new(
        host: String,
        port: impl Into<Option<u16>>,
        browser: crate::cli::BrowserFlags,
    ) -> Self {
        // In brackets, as a URL needs it.
        let host = match host.trim() {
            "::1" => "[::1]".to_string(),
            _ => host,
        };
        Self {
            host,
            port: port.into(),
            browser,
            enable_webmcp: false,
            secondary: false,
            proxy: None,
            features: Vec::new(),
            seed_profile: None,
        }
    }

    pub(crate) fn set_enable_webmcp(&mut self, enable_webmcp: bool) {
        self.enable_webmcp = enable_webmcp;
    }

    pub(crate) fn set_seed_profile(&mut self, seed_profile: Option<std::path::PathBuf>) {
        self.seed_profile = seed_profile;
    }

    pub(crate) fn set_features(&mut self, features: Vec<ChromeFeature>) {
        self.features = features;
    }

    pub(crate) fn features(&self) -> &[ChromeFeature] {
        &self.features
    }

    pub(crate) fn set_proxy(&mut self, proxy: Option<String>) {
        self.proxy = proxy;
    }

    pub(crate) fn proxy(&self) -> Option<&str> {
        self.proxy.as_deref()
    }

    /// The host of the Chrome to attach to, or [`LAUNCHED_HOST`] when the
    /// instance launches its own.
    pub(crate) fn host(&self) -> &str {
        match self.launches_own() {
            true => LAUNCHED_HOST,
            false => &self.host,
        }
    }

    /// The port before a launch: 0 when Chrome picks it (the real one is
    /// known once it runs).
    pub(crate) fn configured_port(&self) -> u16 {
        self.resolve_port()
    }

    /// Whether this instance launches a Chrome of its own on a port Chrome
    /// picks: a secondary instance, or the default one without `--port`
    /// on the local host. Attaching to whatever Chrome ran on 9222 (another
    /// session's, visible) ignored `--headless` without a word (ISSUE-96).
    /// The user's own profile is not launched twice: their Chrome uses it.
    fn launches_own(&self) -> bool {
        self.secondary
            || (self.port.is_none() && is_local_host(&self.host) && !self.browser.user_profile)
    }

    /// The local port `--port` names, where a Chrome is attached to or
    /// launched; `None` when the operator named none, or it is another
    /// host's.
    pub(crate) fn asked_port(&self) -> Option<u16> {
        let local = !self.launches_own() && is_local_host(&self.host);
        self.port.filter(|_| local)
    }

    pub(crate) fn plan(&self) -> LaunchPlan {
        let mode = if self.launches_own() {
            LaunchMode::LaunchNew
        } else if is_local_host(&self.host) {
            LaunchMode::Auto
        } else {
            LaunchMode::AttachOnly
        };
        let profile = if let Some(dir) = &self.seed_profile {
            ProfileMode::Persistent(dir.clone())
        } else if self.browser.user_profile {
            ProfileMode::UserDefault
        } else {
            // Fresh profile per launch: no cookies, storage, or session state
            // bleed between MCP sessions, and no crash-restore bubble from a
            // previously unclean shutdown. The directory is removed when the
            // browser stops (or swept by cdp-browser-lite after an abrupt kill).
            ProfileMode::Ephemeral
        };

        // An argument of ours, not the lifecycle crate's setting, which adds
        // the switch that hides the infobar this one is for (#447).
        let infobar = match self.browser.enable_automation {
            true => "--enable-automation",
            false => "--disable-infobars",
        };
        let mut extra_args = vec![infobar.to_string()];
        // Nothing in a profile that is deleted with the browser needs the
        // keyring; the cookies of the other two are encrypted with its key.
        if profile == ProfileMode::Ephemeral {
            extra_args.extend(KEYRING_SWITCHES.map(str::to_string));
        }
        if self.enable_webmcp {
            let switch = WEBMCP_SWITCH.to_string();
            if !extra_args.contains(&switch) {
                extra_args.push(switch);
            }
        }
        // Presets may overlap, and a client may repeat one; emit each switch once.
        for switch in self.features.iter().flat_map(|f| f.switches()) {
            let switch = (*switch).to_string();
            if !extra_args.contains(&switch) {
                extra_args.push(switch);
            }
        }
        LaunchPlan {
            mode,
            profile,
            extra_args,
        }
    }

    pub(crate) fn resolve_port(&self) -> u16 {
        match (self.launches_own(), self.port) {
            (true, _) => 0,
            (false, Some(port)) => port,
            (false, None) => DEFAULT_PORT,
        }
    }

    /// The configuration of `plan`, for a Chrome reached at `host`.
    pub(crate) fn to_config(&self, plan: &LaunchPlan, host: &str) -> BrowserConfig {
        let mut builder = BrowserConfig::builder()
            .mode(plan.mode.clone())
            .host(host)
            .port(self.resolve_port())
            .headless(self.browser.headless)
            .window_size(
                self.browser.window_size.width,
                self.browser.window_size.height,
            )
            .profile(plan.profile.clone())
            .args(plan.extra_args.iter().cloned())
            .keep_alive_on_drop(false)
            .connect_timeout(std::time::Duration::from_secs(10))
            .command_timeout(std::time::Duration::from_secs(10))
            .startup_timeout(std::time::Duration::from_secs(10));
        // Without credentials: the command line is readable by any local
        // user (`ps`), and Chrome ignores them there (enable_proxy_auth
        // answers the proxy's 407 instead).
        if let Some(proxy) = &self.proxy {
            builder = builder.proxy(crate::util::url::without_userinfo(proxy));
        }
        // The URL the first tab opens, after every switch: without it, the
        // privileged New Tab page (#131). The user's own profile keeps the
        // startup pages the user chose.
        if !self.browser.user_profile {
            builder = builder.arg(START_PAGE);
        }
        // A seeded profile only works if Chrome can decrypt the imported
        // cookies, which requires access to the desktop secret store. When the
        // MCP server runs with a sanitized environment the needed session
        // variables are missing, so they are derived and injected here.
        if self.seed_profile.is_some() {
            for (key, value) in super::cookie_seed::desktop_session_env() {
                builder = builder.env_var(key, value);
            }
        }
        builder.build()
    }
}

fn is_local_host(host: &str) -> bool {
    let h = host.trim();
    matches!(h, "127.0.0.1" | "::1" | "[::1]") || h.eq_ignore_ascii_case("localhost")
}

/// What a missing Chrome adds to the lifecycle crate's message, which names
/// `CHROME_PATH` for Chrome or Chromium only (#239: checked with Brave).
const OTHER_CHROMIUM: &str =
    "CHROME_PATH may also name another Chromium-based browser, such as Edge or Brave";

/// A Chrome launch failure for the agent; when Chrome is missing it says
/// that `CHROME_PATH` may name another Chromium-based browser, and when
/// `firefox` (a discovered Firefox) exists, it suggests asking the user
/// whether to use Firefox instead.
pub(crate) fn launch_failure(error: &str, firefox: Option<&std::path::Path>) -> String {
    if !error.contains("Chrome executable not found") {
        return error.to_string();
    }
    let error = error.trim_end_matches('.');
    match firefox {
        Some(path) => format!(
            "{error}. {OTHER_CHROMIUM}. A Firefox was found at {}: ask the user whether to use it, then call open_instance with \"browser\": \"firefox\" (or restart the server with --browser firefox).",
            path.display()
        ),
        None => format!("{error}. {OTHER_CHROMIUM}."),
    }
}

/// [`launch_failure`] with this machine's Firefox discovery.
pub(crate) fn describe_launch_failure(error: &str) -> String {
    let firefox = error
        .contains("Chrome executable not found")
        .then(bidi_browser_lite::discovery::discover_default)
        .and_then(Result::ok);
    launch_failure(error, firefox.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Launch flags in the order the imported tests listed them.
    fn flags(
        enable_automation: bool,
        headless: bool,
        user_profile: bool,
    ) -> crate::cli::BrowserFlags {
        crate::cli::BrowserFlags {
            headless,
            enable_automation,
            user_profile,
            ..Default::default()
        }
    }

    fn default_params() -> LaunchParams {
        LaunchParams::new("127.0.0.1".into(), 9222, flags(false, true, false))
    }

    /// The configuration of `params`, reached where its own launch is.
    fn config_of(params: &LaunchParams) -> BrowserConfig {
        params.to_config(&params.plan(), params.host())
    }

    #[test]
    fn given_secondary_params_when_planning_then_mode_is_launch_new_with_ephemeral_port() {
        let mut params = LaunchParams::new("127.0.0.1".into(), 9222, flags(false, false, false));
        params.secondary = true;
        let plan = params.plan();
        assert_eq!(plan.mode, LaunchMode::LaunchNew);
        assert_eq!(params.resolve_port(), 0);
        assert_eq!(plan.profile, ProfileMode::Ephemeral);
    }

    /// ISSUE-96: without --port the default instance launches a Chrome of
    /// its own on a port Chrome picks; it attached to whatever Chrome was
    /// already on 9222 (another session's), ignoring --headless.
    #[test]
    fn without_a_port_the_default_instance_launches_its_own_chrome() {
        let params = LaunchParams::new("127.0.0.1".into(), None, flags(false, true, false));
        assert_eq!(params.plan().mode, LaunchMode::LaunchNew);
        assert_eq!(params.resolve_port(), 0);
        assert_eq!(config_of(&params).port(), 0);
        // An explicit port keeps attaching to the Chrome there (or launching on it)
        let given = LaunchParams::new("127.0.0.1".into(), 9333, flags(false, true, false));
        assert_eq!(given.plan().mode, LaunchMode::Auto);
        assert_eq!(given.resolve_port(), 9333);
        // The user's own profile is used by their running Chrome: still 9222
        let user = LaunchParams::new("127.0.0.1".into(), None, flags(false, false, true));
        assert_eq!(
            (user.plan().mode, user.resolve_port()),
            (LaunchMode::Auto, DEFAULT_PORT)
        );
        // A remote host is only attached to, on 9222 unless told otherwise
        let remote = LaunchParams::new("10.0.0.5".into(), None, flags(false, false, false));
        assert_eq!(
            (remote.plan().mode, remote.resolve_port()),
            (LaunchMode::AttachOnly, DEFAULT_PORT)
        );
    }

    #[test]
    fn given_primary_params_on_local_host_when_planning_then_mode_is_auto() {
        let params = LaunchParams::new("127.0.0.1".into(), 9222, flags(false, false, false));
        let plan = params.plan();
        assert_eq!(plan.mode, LaunchMode::Auto);
    }

    #[test]
    fn given_local_host_when_planning_then_mode_is_auto() {
        for host in ["127.0.0.1", "localhost", "::1", "LOCALHOST"] {
            let params = LaunchParams::new(host.into(), 9222, flags(false, false, false));
            assert_eq!(
                params.plan().mode,
                LaunchMode::Auto,
                "host {host} should map to Auto"
            );
        }
    }

    #[test]
    fn given_remote_host_when_planning_then_mode_is_attach_only() {
        for host in [
            "10.0.0.5",
            "192.168.1.1",
            "example.com",
            "host.docker.internal",
        ] {
            let params = LaunchParams::new(host.into(), 9222, flags(false, false, false));
            assert_eq!(
                params.plan().mode,
                LaunchMode::AttachOnly,
                "host {host} should map to AttachOnly"
            );
        }
    }

    #[test]
    fn given_seed_profile_when_planning_then_profile_mode_is_persistent() {
        let mut params = default_params();
        let seed_dir = std::path::PathBuf::from("/tmp/seed");
        params.set_seed_profile(Some(seed_dir.clone()));
        assert_eq!(params.plan().profile, ProfileMode::Persistent(seed_dir));
    }

    #[test]
    fn given_user_profile_when_planning_then_profile_mode_is_user_default() {
        let params = LaunchParams::new("127.0.0.1".into(), 9222, flags(false, false, true));
        assert_eq!(params.plan().profile, ProfileMode::UserDefault);
    }

    #[test]
    fn given_managed_profile_when_planning_then_profile_is_ephemeral() {
        let params = default_params();
        let plan = params.plan();
        assert_eq!(plan.profile, ProfileMode::Ephemeral);
    }

    /// The arguments of `params`' plan but [`KEYRING_SWITCHES`], which every
    /// fresh profile has.
    fn chosen_args(params: &LaunchParams) -> Vec<String> {
        let mut args = params.plan().extra_args;
        args.retain(|arg| !KEYRING_SWITCHES.contains(&arg.as_str()));
        args
    }

    #[test]
    fn given_automation_disabled_when_planning_then_disable_infobars_is_added() {
        assert_eq!(chosen_args(&default_params()), ["--disable-infobars"]);
    }

    /// #447: `--enable-automation` is for the infobar, so nothing hides it:
    /// the lifecycle crate's setting of that name adds `--disable-infobars`.
    #[test]
    fn enable_automation_shows_the_infobar() {
        let params = LaunchParams::new("127.0.0.1".into(), 9222, flags(true, false, false));
        assert_eq!(chosen_args(&params), ["--enable-automation"]);
        let config = format!("{:?}", config_of(&params));
        assert!(config.contains("enable_automation: false"), "{config}");
    }

    /// #448: a Chrome the server launches is reached at the address where
    /// Chrome opens its port, whichever name of this machine `--host` has; one
    /// it may attach to, where the operator says.
    #[test]
    fn a_launched_chrome_is_reached_where_it_listens() {
        let host = |host: &str, port: Option<u16>| {
            let params = LaunchParams::new(host.into(), port, flags(false, true, false));
            params.host().to_string()
        };
        for own in ["::1", "[::1]", " ::1 ", "localhost", "127.0.0.1"] {
            assert_eq!(host(own, None), "127.0.0.1", "{own}");
        }
        assert_eq!(host("::1", Some(9333)), "[::1]");
        assert_eq!(host("localhost", Some(9333)), "localhost");
        assert_eq!(host("10.0.0.5", None), "10.0.0.5");
    }

    /// #440: a Chrome on a fresh profile does not ask the desktop's keyring,
    /// which holds every page while it is locked; the profiles whose cookies
    /// its key encrypted still do.
    #[test]
    fn a_fresh_profile_does_not_use_the_desktops_keyring() {
        let asks_none = |params: &LaunchParams| {
            let args = params.plan().extra_args;
            KEYRING_SWITCHES.map(|switch| args.iter().filter(|arg| *arg == switch).count())
        };
        // Given the default instance and another, on profiles of their own
        let mut second = default_params();
        second.secondary = true;
        // Then Chrome is told to use no keyring, on Linux and on macOS
        assert_eq!(asks_none(&default_params()), [1, 1]);
        assert_eq!(asks_none(&second), [1, 1]);
        // But not on a profile with imported cookies, nor on the user's own
        let mut seeded = default_params();
        seeded.set_seed_profile(Some(std::path::PathBuf::from("/tmp/seed")));
        assert_eq!(asks_none(&seeded), [0, 0]);
        let own = LaunchParams::new("127.0.0.1".into(), 9222, flags(false, false, true));
        assert_eq!(asks_none(&own), [0, 0]);
    }

    #[test]
    fn given_plan_when_building_config_then_validate_succeeds() {
        let params = default_params();
        let config = config_of(&params);
        config
            .validate()
            .expect("default params + Auto + 127.0.0.1 + ephemeral chrome must validate");
    }

    /// WIN-01: a launched Chrome gets the configured window size (default
    /// 1920x1080, as Firefox).
    #[test]
    fn chrome_config_carries_window_size() {
        let mut params = default_params();
        let config = config_of(&params);
        assert!(format!("{config:?}").contains("window_size: Some((1920, 1080))"));
        params.browser.window_size = crate::cli::WindowSize::parse("1280x800").unwrap();
        let config = config_of(&params);
        assert!(format!("{config:?}").contains("window_size: Some((1280, 800))"));
    }

    /// #131: a launched Chrome starts on about:blank, as Firefox does, not on
    /// its New Tab page; the user's own profile keeps its startup pages.
    #[test]
    fn chrome_starts_on_a_blank_page() {
        // Given the launch of a Chrome of the server's own
        let params = default_params();
        // When its configuration is built
        let config = format!("{:?}", config_of(&params));
        // Then about:blank is the last argument: the URL its tab opens
        assert!(config.contains(", \"about:blank\"]"), "{config}");
        // But the user's own profile opens what the user chose
        let user = LaunchParams::new("127.0.0.1".into(), 9222, flags(false, false, true));
        let config = format!("{:?}", config_of(&user));
        assert!(!config.contains("about:blank"), "{config}");
    }

    /// AUD-LC-08: proxy credentials never reach Chrome's command line
    /// (anyone can read it with `ps`; Chrome ignores them there anyway).
    #[test]
    fn proxy_credentials_stay_off_the_command_line() {
        let mut params = default_params();
        params.set_proxy(Some("http://alice:s3cr3t@127.0.0.1:3128".to_string()));
        let config = config_of(&params);
        let text = format!("{config:?}");
        assert!(
            !text.contains("s3cr3t") && !text.contains("alice"),
            "{text}"
        );
        assert!(text.contains("http://127.0.0.1:3128"), "{text}");
    }

    #[test]
    fn given_proxy_set_when_building_config_then_port_accessor_matches_configured_port() {
        let mut params = default_params();
        params.set_proxy(Some("http://proxy.example.com:8080".to_string()));
        let config = config_of(&params);
        assert_eq!(config.port(), 9222);
    }

    /// #367: `WebMCP` is the name Chrome 158 and later know the feature by;
    /// the older ones stay for the Chromes that use them.
    #[test]
    fn given_enable_webmcp_when_planning_then_switches_are_appended() {
        let mut params = default_params();
        params.set_enable_webmcp(true);
        assert_eq!(
            chosen_args(&params),
            [
                "--disable-infobars",
                "--enable-features=WebMCP,WebMCPTesting,DevToolsWebMCPSupport",
            ]
        );
    }

    #[test]
    fn given_webgl_software_feature_when_planning_then_its_switches_are_appended() {
        let mut params = LaunchParams::new("127.0.0.1".into(), 9222, flags(true, true, false));
        params.set_features(vec![ChromeFeature::WebglSoftware]);
        assert_eq!(
            chosen_args(&params),
            [
                "--enable-automation",
                "--use-gl=angle",
                "--use-angle=swiftshader",
                "--enable-unsafe-swiftshader",
            ]
        );
    }

    #[test]
    fn given_repeated_feature_when_planning_then_switches_are_not_duplicated() {
        let mut params = default_params();
        params.set_features(vec![
            ChromeFeature::WebglSoftware,
            ChromeFeature::WebglSoftware,
        ]);
        let extra_args = params.plan().extra_args;
        let occurrences = extra_args.iter().filter(|a| *a == "--use-gl=angle").count();
        assert_eq!(occurrences, 1, "got {extra_args:?}");
    }

    #[test]
    fn given_no_features_when_planning_then_no_feature_switches_are_added() {
        assert_eq!(chosen_args(&default_params()), ["--disable-infobars"]);
    }

    #[test]
    fn given_feature_names_when_deserializing_then_screaming_snake_case_is_accepted() {
        let features: Vec<ChromeFeature> = serde_json::from_str(r#"["WEBGL_SOFTWARE"]"#).unwrap();
        assert_eq!(features, vec![ChromeFeature::WebglSoftware]);
    }

    #[test]
    fn given_unknown_feature_name_when_deserializing_then_it_is_rejected() {
        let parsed: Result<ChromeFeature, _> = serde_json::from_str(r#""DISABLE_WEB_SECURITY""#);
        assert!(parsed.is_err(), "unknown presets must not deserialize");
    }

    /// BKD-12, DEP-01: Chrome not found (cdp-browser-lite 0.4.2 wording)
    /// suggests Firefox when Firefox is installed.
    #[test]
    fn missing_chrome_suggests_installed_firefox() {
        // Given Chrome discovery failed with the lifecycle crate's own message
        let error = cdp_browser_lite::BrowserError::ExecutableNotFound {
            searched: vec!["/usr/bin/google-chrome".into(), "/usr/bin/chromium".into()],
        }
        .to_string();
        let error = error.as_str();
        // When Firefox discovery found a binary
        let firefox = std::path::Path::new("/usr/bin/firefox");
        let hint = launch_failure(error, Some(firefox));
        // Then the error keeps the searched paths and suggests asking for Firefox
        assert!(
            hint.contains("/usr/bin/google-chrome, /usr/bin/chromium"),
            "{hint}"
        );
        assert!(!hint.contains(".."), "one sentence end, not two: {hint}");
        assert!(
            hint.contains("/usr/bin/firefox") && hint.contains("\"browser\": \"firefox\""),
            "{hint}"
        );
        assert!(hint.contains("ask the user"), "{hint}");
        // And another failure gets no hint
        assert_eq!(launch_failure("port in use", Some(firefox)), "port in use");
    }

    /// #239: a missing Chrome says that CHROME_PATH may name another
    /// Chromium-based browser (Edge, Brave), with or without a Firefox.
    #[test]
    fn missing_chrome_names_other_chromium_browsers() {
        // Given Chrome discovery failed with the lifecycle crate's own message
        let error = cdp_browser_lite::BrowserError::ExecutableNotFound {
            searched: vec!["/usr/bin/google-chrome".into()],
        }
        .to_string();
        let firefox = std::path::Path::new("/usr/bin/firefox");
        for found in [None, Some(firefox)] {
            // When the failure is described, with and without a Firefox
            let hint = launch_failure(&error, found);
            // Then it names CHROME_PATH for another Chromium-based browser
            assert!(
                hint.contains("CHROME_PATH may also name another Chromium-based browser"),
                "{hint}"
            );
            assert!(hint.contains("Edge") && hint.contains("Brave"), "{hint}");
            assert!(!hint.contains(".."), "one sentence end, not two: {hint}");
            assert!(hint.ends_with('.'), "{hint}");
            // And the Firefox suggestion comes only with a Firefox
            assert_eq!(hint.contains("A Firefox was found"), found.is_some());
        }
    }
}
