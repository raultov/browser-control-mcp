//! How a Firefox instance is launched or attached (specs D15–D17).

use crate::cli::{BrowserFlags, FirefoxArgs};
use bidi_browser_lite::{BrowserConfig, LaunchMode, ProfileMode};

/// Everything needed to start (or attach to) one Firefox instance.
#[derive(Debug, Clone, Default)]
pub(crate) struct FirefoxSpec {
    /// Headless / user-profile flags (automation infobar does not exist on Firefox).
    pub(crate) browser: BrowserFlags,
    /// Proxy URL (`http://` or `socks5://`, no credentials).
    pub(crate) proxy: Option<String>,
    /// Firefox-only command-line settings.
    pub(crate) firefox: FirefoxArgs,
    /// Where this instance saves downloads (`--downloads-dir/<instance id>`);
    /// `None`: inside its profile (#77).
    pub(crate) downloads_dir: Option<std::path::PathBuf>,
}

/// The Firefox preference that keeps a worker's console calls in the
/// worker, set to `false` in a profile launched with the debugger (#213):
/// each worker's target then reports them, where the debugger reads them
/// (a service worker's reach no other feed). By default Firefox hands them
/// to the main thread of the worker's process: a dedicated worker's reach
/// WebDriver BiDi with the page's, a service worker's are lost. A launch
/// without the debugger keeps the default, or its workers would log to no
/// feed the server reads.
pub(crate) const WORKER_CONSOLE_PREF: &str = "dom.worker.console.dispatch_events_to_main_thread";

/// What Firefox asks in a window of its own before it goes on (#428): no tool
/// can answer it, headless nobody sees it, and what waited for it (a click, a
/// `reload`) timed out. A launched Firefox does as Chrome, which asks neither
/// of a page a debugger drives.
const UNASKED_PREFS: [(&str, bool); 2] = [
    // Whether to send a form of a secure page, one of `127.0.0.1` too, to an
    // `http` URL.
    ("security.warn_submit_secure_to_insecure", false),
    // Whether a reload is to send the form the page answered again.
    ("dom.confirm_repost.testing.always_accept", true),
];

/// Whether `window.print()` asks how to print, and the page waits for the
/// answer: `false` when headless, where Chrome does nothing either. What
/// `save_pdf` sends prints as before.
const PRINT_PREF: &str = "print.enabled";

impl FirefoxSpec {
    /// Whether the debugger (RDP) port will be available.
    pub(crate) fn has_debugger(&self) -> bool {
        match self.firefox.firefox_port {
            Some(_) => self.firefox.firefox_rdp_port.is_some(),
            None => !self.firefox.no_firefox_debugger,
        }
    }

    /// The lifecycle configuration, or why it cannot be built.
    pub(crate) fn config(&self) -> Result<BrowserConfig, String> {
        let size = self.browser.window_size;
        let mut builder = BrowserConfig::builder()
            .headless(self.browser.headless)
            .window_size(size.width, size.height);
        builder = match self.firefox.firefox_port {
            Some(port) => {
                let mut b = builder.mode(LaunchMode::AttachOnly).port(port);
                if let Some(rdp) = self.firefox.firefox_rdp_port {
                    b = b.rdp_port(rdp);
                }
                if self.browser.user_profile {
                    b = b.profile(ProfileMode::UserDefault);
                }
                b
            }
            None if self.browser.user_profile => {
                return Err("--user-profile on Firefox needs --firefox-port: attach to your running Firefox (started with --remote-debugging-port) instead of launching one".into());
            }
            None => {
                let mut launched = builder
                    .mode(LaunchMode::LaunchNew)
                    .profile(ProfileMode::Ephemeral)
                    .port(0)
                    .rdp(self.has_debugger())
                    .prefs(UNASKED_PREFS);
                if self.has_debugger() {
                    launched = launched.pref(WORKER_CONSOLE_PREF, false);
                }
                if self.browser.headless {
                    launched = launched.pref(PRINT_PREF, false);
                }
                launched
            }
        };
        // bidi-browser-lite refuses a proxy URL with credentials;
        // enable_proxy_auth reads them from --proxy-server instead.
        if let Some(proxy) = &self.proxy {
            builder = builder.proxy(crate::util::url::without_userinfo(proxy));
        }
        if let Some(path) = &self.firefox.firefox_path {
            builder = builder.firefox_path(path.clone());
        }
        Ok(builder.build())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// BID-01: A launched Firefox gets the agreed configuration.
    #[test]
    fn launched_firefox_config() {
        let config = FirefoxSpec::default().config().unwrap();
        assert_eq!(config.mode(), LaunchMode::LaunchNew);
        assert!(matches!(config.profile(), ProfileMode::Ephemeral));
        assert_eq!(config.port(), 0);
        assert_eq!(
            config.rdp_port(),
            Some(0),
            "rdp enabled with an allocated port"
        );
        assert!(!config.headless());
    }

    /// WIN-02: a launched Firefox gets the configured window size.
    #[test]
    fn firefox_config_carries_window_size() {
        let mut spec = FirefoxSpec::default();
        assert!(
            format!("{:?}", spec.config().unwrap()).contains("window_size: Some((1920, 1080))")
        );
        spec.browser.window_size = crate::cli::WindowSize::parse("1280x800").unwrap();
        assert!(format!("{:?}", spec.config().unwrap()).contains("window_size: Some((1280, 800))"));
    }

    /// BID-02: Attach mode maps the CLI ports.
    #[test]
    fn attach_mode_maps_cli_ports() {
        let mut spec = FirefoxSpec::default();
        spec.firefox.firefox_port = Some(9333);
        spec.firefox.firefox_rdp_port = Some(6001);
        let config = spec.config().unwrap();
        assert_eq!(config.mode(), LaunchMode::AttachOnly);
        assert_eq!((config.port(), config.rdp_port()), (9333, Some(6001)));
        assert!(spec.has_debugger());
    }

    /// CLI-04: Firefox flags reach the Firefox configuration.
    #[test]
    fn firefox_flags_reach_instance_spec() {
        let mut spec = FirefoxSpec {
            proxy: Some("http://p:3128".into()),
            ..Default::default()
        };
        spec.browser.headless = true;
        spec.firefox.firefox_path = Some("/opt/ff".into());
        let config = spec.config().unwrap();
        assert!(config.headless());
        assert_eq!(config.mode(), LaunchMode::LaunchNew);
        assert!(spec.has_debugger());
        let text = format!("{config:?}");
        assert!(
            text.contains("/opt/ff") && text.contains("proxy: Some"),
            "{text}"
        );
    }

    /// AUD-LC-08 (Firefox): a proxy URL with credentials launches (they are
    /// left to enable_proxy_auth; bidi-browser-lite refused the URL).
    #[test]
    fn proxy_url_with_credentials_launches() {
        let spec = FirefoxSpec {
            proxy: Some("http://alice:s3cr3t@127.0.0.1:3128".into()),
            ..Default::default()
        };
        let config = spec.config().unwrap();
        assert!(config.validate().is_ok());
    }

    /// #213: a Firefox launched with its debugger has its workers report
    /// their console to their own targets (where the debugger reads it,
    /// the service worker's included); without the debugger, or attached,
    /// the profile keeps Firefox's default (the page's feed has them).
    #[test]
    fn workers_report_their_console_to_their_targets_with_the_debugger() {
        // Given a launched Firefox with and without its debugger, and an
        // attached one
        let with = FirefoxSpec::default();
        let mut without = FirefoxSpec::default();
        without.firefox.no_firefox_debugger = true;
        let mut attached = FirefoxSpec::default();
        attached.firefox.firefox_port = Some(9333);
        attached.firefox.firefox_rdp_port = Some(6001);
        let prefs = |spec: &FirefoxSpec| format!("{:?}", spec.config().unwrap());
        // Then only the first sets the preference
        assert!(
            prefs(&with).contains(WORKER_CONSOLE_PREF),
            "{}",
            prefs(&with)
        );
        assert!(!prefs(&without).contains(WORKER_CONSOLE_PREF));
        assert!(!prefs(&attached).contains(WORKER_CONSOLE_PREF));
    }

    /// #428: a launched Firefox asks nothing that no tool can answer: before
    /// it sends a form of a secure page to an `http` URL, or one again at a
    /// reload, nor, headless, how to print. With a window a person can
    /// answer the last one, and an attached Firefox is its owner's.
    #[test]
    fn a_launched_firefox_asks_nothing_no_tool_answers() {
        // Given a Firefox launched with its debugger and without, headless
        // and with a window, and an attached one
        let mut spec = FirefoxSpec::default();
        for (debugger, headless) in [(true, true), (true, false), (false, true), (false, false)] {
            spec.firefox.no_firefox_debugger = !debugger;
            spec.browser.headless = headless;
            // Then each launched one is told not to ask
            let config = format!("{:?}", spec.config().unwrap());
            for (name, _) in UNASKED_PREFS {
                assert!(config.contains(name), "{name}: {config}");
            }
            assert_eq!(config.contains(PRINT_PREF), headless, "{config}");
        }
        spec.firefox.firefox_port = Some(9333);
        spec.browser.headless = true;
        let config = format!("{:?}", spec.config().unwrap());
        for name in UNASKED_PREFS
            .map(|(name, _)| name)
            .iter()
            .chain([&PRINT_PREF])
        {
            assert!(!config.contains(name), "{name}: {config}");
        }
    }

    /// CLI-06: --user-profile with a launched Firefox fails clearly.
    #[test]
    fn user_profile_on_launched_firefox_fails() {
        let mut spec = FirefoxSpec::default();
        spec.browser.user_profile = true;
        let err = spec.config().unwrap_err();
        assert!(err.contains("--firefox-port"), "{err}");
    }
}
