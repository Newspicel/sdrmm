use std::cell::{Cell, RefCell};

use cef::*;

use super::{Start, client};

const TITLE: &str = "SDRmm";
const ICON: &[u8] = include_bytes!("../../icons/128x128.png");
const SIZE: Size = Size {
    width: 1280,
    height: 800,
};

thread_local! {
    /// The one browser, owned by the UI thread that created it.
    static BROWSER: RefCell<Option<Browser>> = const { RefCell::new(None) };
    /// Whether a screen reader asked for the page, kept for a browser not created yet.
    static ACCESSIBLE: Cell<bool> = const { Cell::new(false) };
}

/// Opens the window. Its delegate switches the window controls on: cef-rs defaults every
/// delegate flag to false, where CEF defaults them to true.
pub fn open(start: &Start) {
    let mut client = Some(client::new(start));
    let url = CefString::from(start.url.as_str());
    let browser_view = browser_view_create(
        client.as_mut(),
        Some(&url),
        Some(&BrowserSettings::default()),
        None,
        None,
        None::<&mut BrowserViewDelegate>,
    );
    let mut delegate = ShellWindow::new(RefCell::new(browser_view));
    window_create_top_level(Some(&mut delegate));
}

pub fn created(browser: Option<&mut Browser>) {
    BROWSER.with_borrow_mut(|slot| *slot = browser.cloned());
    apply_accessibility();
}

/// Chromium builds the page's accessibility tree only once a screen reader asks for it.
#[cfg(target_os = "macos")]
pub fn set_accessibility(on: bool) {
    ACCESSIBLE.set(on);
    apply_accessibility();
}

fn apply_accessibility() {
    let state = if ACCESSIBLE.get() {
        State::ENABLED
    } else {
        State::DISABLED
    };
    let host = BROWSER.with_borrow(|browser| browser.as_ref().and_then(Browser::host));
    if let Some(host) = host {
        host.set_accessibility_state(state);
    }
}

pub fn closed() {
    BROWSER.with_borrow_mut(|slot| *slot = None);
    quit_message_loop();
}

/// Brings the window forward. Before it exists there is nothing to do: it opens in front.
pub fn raise() {
    let mut browser = BROWSER.with_borrow(Option::clone);
    let view = browser
        .as_mut()
        .and_then(|browser| browser_view_get_for_browser(Some(browser)));
    let Some(window) = view.and_then(|view| view.window()) else {
        return;
    };
    if window.is_minimized() == 1 {
        window.restore();
    }
    window.show();
    window.activate();
}

/// Closes the window from any thread.
pub fn close() {
    let mut task = CloseWindow::new();
    post_task(ThreadId::UI, Some(&mut task));
}

fn icon() -> Option<Image> {
    let image = image_create()?;
    (image.add_png(1.0, Some(ICON)) == 1).then_some(image)
}

wrap_task! {
    struct CloseWindow;

    impl Task {
        fn execute(&self) {
            let host = BROWSER.with_borrow(|browser| browser.as_ref().and_then(Browser::host));
            match host {
                Some(host) => host.close_browser(1),
                None => quit_message_loop(),
            }
        }
    }
}

wrap_window_delegate! {
    struct ShellWindow {
        browser_view: RefCell<Option<BrowserView>>,
    }

    impl ViewDelegate {
        fn preferred_size(&self, _view: Option<&mut View>) -> Size {
            SIZE
        }
    }

    impl PanelDelegate {}

    impl WindowDelegate {
        fn on_window_created(&self, window: Option<&mut Window>) {
            let browser_view = self.browser_view.borrow();
            let (Some(window), Some(browser_view)) = (window, browser_view.as_ref()) else {
                return;
            };
            window.add_child_view(Some(&mut View::from(browser_view)));
            window.set_title(Some(&CefString::from(TITLE)));
            if let Some(mut icon) = icon() {
                window.set_window_app_icon(Some(&mut icon));
            }
            window.show();
        }

        fn on_window_destroyed(&self, _window: Option<&mut Window>) {
            self.browser_view.borrow_mut().take();
        }

        fn with_standard_window_buttons(&self, _window: Option<&mut Window>) -> i32 {
            1
        }

        fn can_resize(&self, _window: Option<&mut Window>) -> i32 {
            1
        }

        fn can_maximize(&self, _window: Option<&mut Window>) -> i32 {
            1
        }

        fn can_minimize(&self, _window: Option<&mut Window>) -> i32 {
            1
        }

        fn can_close(&self, _window: Option<&mut Window>) -> i32 {
            let browser = self.browser_view.borrow().as_ref().and_then(BrowserView::browser);
            match browser.and_then(|browser| browser.host()) {
                Some(host) => host.try_close_browser(),
                None => 1,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_keeps_its_standard_controls() {
        let window = ShellWindow::new(RefCell::new(None));
        assert_eq!(window.with_standard_window_buttons(None), 1);
        assert_eq!(window.can_resize(None), 1);
        assert_eq!(window.can_maximize(None), 1);
        assert_eq!(window.can_minimize(None), 1);
    }
}
