use cef::*;

use super::{Start, window};

/// Chromium switches for the browser process. Audio starts without a click, as a desktop app's
/// does. The one page needs no spare renderer kept warm, no renderer for a component extension's
/// background page and no network process of its own: about 57 MB less. Neither macOS Keychain
/// nor a Linux wallet is asked for access, since nothing here stores a password. Linux picks
/// Wayland or X11 by the session instead of always X11. Skia Graphite stays on: on macOS it is
/// Chromium's only GPU backend, and without it the GPU, WebGL2 and the waterfall are gone.
const SWITCHES: &[(&str, &str)] = &[
    ("autoplay-policy", "no-user-gesture-required"),
    ("disable-features", "SpareRendererForSitePerProcess"),
    ("enable-features", "NetworkServiceInProcess2"),
    ("disable-component-extensions-with-background-pages", ""),
    #[cfg(target_os = "macos")]
    ("use-mock-keychain", ""),
    #[cfg(target_os = "linux")]
    ("password-store", "basic"),
    #[cfg(target_os = "linux")]
    ("ozone-platform-hint", "auto"),
];

/// Switches that hold a list CEF fills with its own entries. Ours join them: replacing CEF's
/// `disable-features` crashes the browser as it opens the window.
const LISTS: &[&str] = &["disable-features", "enable-features"];

wrap_app! {
    pub struct ShellApp {
        start: Option<Start>,
    }

    impl App {
        fn on_before_command_line_processing(
            &self,
            process_type: Option<&CefString>,
            command_line: Option<&mut CommandLine>,
        ) {
            let browser = process_type.is_none_or(|kind| kind.to_string().is_empty());
            let Some(command_line) = command_line.filter(|_| browser) else {
                return;
            };
            for (name, value) in SWITCHES {
                let switch = CefString::from(*name);
                if value.is_empty() {
                    command_line.append_switch(Some(&switch));
                    continue;
                }
                let held = (LISTS.contains(name) && command_line.has_switch(Some(&switch)) == 1)
                    .then(|| CefString::from(&command_line.switch_value(Some(&switch))).to_string());
                let value = CefString::from(joined(held.as_deref(), value).as_str());
                command_line.append_switch_with_value(Some(&switch), Some(&value));
            }
        }

        fn browser_process_handler(&self) -> Option<BrowserProcessHandler> {
            self.start.clone().map(ShellProcess::new)
        }
    }
}

wrap_browser_process_handler! {
    struct ShellProcess {
        start: Start,
    }

    impl BrowserProcessHandler {
        fn on_context_initialized(&self) {
            name_audio_outputs(&self.start);
            window::open(&self.start);
        }

        fn on_already_running_app_relaunch(
            &self,
            _command_line: Option<&mut CommandLine>,
            _current_directory: Option<&CefString>,
        ) -> i32 {
            window::raise();
            1
        }
    }
}

fn joined(held: Option<&str>, value: &str) -> String {
    match held {
        Some(held) if !held.is_empty() => format!("{held},{value}"),
        _ => value.to_owned(),
    }
}

/// Chromium names audio output devices only to a page that may use the microphone. Granting it
/// to the app's own origin lets each Speaker list its outputs by name without opening a mic.
fn name_audio_outputs(start: &Start) {
    let Some(context) = request_context_get_global_context() else {
        tracing::warn!("no browser context: audio outputs stay unnamed");
        return;
    };
    let origin = CefString::from(start.url.origin().ascii_serialization().as_str());
    context.set_content_setting(
        Some(&origin),
        Some(&origin),
        ContentSettingTypes::MEDIASTREAM_MIC,
        ContentSettingValues::ALLOW,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_gpu_backend_stays_on() {
        let mut disabled = SWITCHES
            .iter()
            .filter(|(name, _)| *name == "disable-features")
            .flat_map(|(_, features)| features.split(','));
        assert!(disabled.all(|feature| feature != "SkiaGraphite"));
    }

    #[test]
    fn only_the_page_runs_beside_the_browser() {
        assert!(SWITCHES.contains(&("enable-features", "NetworkServiceInProcess2")));
        assert!(SWITCHES.contains(&("disable-component-extensions-with-background-pages", "")));
        assert!(LISTS.contains(&"enable-features"));
    }

    #[test]
    fn no_os_password_store_is_asked() {
        #[cfg(target_os = "macos")]
        let switch = ("use-mock-keychain", "");
        #[cfg(target_os = "linux")]
        let switch = ("password-store", "basic");
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        assert!(SWITCHES.contains(&switch));
    }

    #[test]
    fn a_second_launch_opens_no_window_of_its_own() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let process = ShellProcess::new(Start {
            url: url::Url::parse("http://127.0.0.1:1").unwrap(),
            runtime: runtime.handle().clone(),
        });
        assert_eq!(process.on_already_running_app_relaunch(None, None), 1);
    }

    #[test]
    fn a_feature_list_keeps_what_cef_put_there() {
        assert_eq!(joined(Some("LensOverlay"), "Spare"), "LensOverlay,Spare");
        assert_eq!(joined(Some(""), "Spare"), "Spare");
        assert_eq!(joined(None, "Spare"), "Spare");
    }
}
