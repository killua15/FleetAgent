//! The bubble's window: a small transparent panel under the menu-bar icon.
//!
//! A plain Tauri window never shows over another app's full-screen Space, so
//! the webview lives in a non-activating `NSPanel` of our own. Only the
//! webview moves: the Tauri window stays behind, hidden, with its content view
//! in place, because tao unwraps it and panics if it's gone.

use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSAutoresizingMaskOptions, NSBackingStoreType, NSColor, NSPanel, NSScreen, NSWindow, NSWindowCollectionBehavior, NSWindowStyleMask};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use std::cell::RefCell;
use std::time::Duration;
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};

pub const LABEL: &str = "voice-bubble";
pub const WIDTH: f64 = 360.0;
const MIN_HEIGHT: f64 = 60.0;
const MAX_HEIGHT: f64 = 560.0;
/// `NSStatusWindowLevel`: above normal windows and full-screen apps.
const LEVEL: isize = 25;

thread_local! {
    // Main thread only, like everything AppKit.
    static PANEL: RefCell<Option<Retained<NSPanel>>> = const { RefCell::new(None) };
}

/// Runs on the main thread and waits for the answer. Never call it from the
/// main thread while something it needs is locked there.
fn on_main<T: Send + 'static>(app: &AppHandle, f: impl FnOnce(&AppHandle, MainThreadMarker) -> T + Send + 'static) -> Result<T, String> {
    let (tx, rx) = std::sync::mpsc::channel();
    let handle = app.clone();
    app.run_on_main_thread(move || {
        if let Some(mtm) = MainThreadMarker::new() {
            let _ = tx.send(f(&handle, mtm));
        }
    })
    .map_err(|e| e.to_string())?;
    rx.recv_timeout(Duration::from_secs(5)).map_err(|_| "the main thread didn't answer".to_string())
}

pub fn show(app: &AppHandle) -> Result<(), String> {
    on_main(app, |app, mtm| {
        if PANEL.with_borrow(|p| p.is_none()) {
            let panel = create(app, mtm)?;
            PANEL.set(Some(panel));
        }
        PANEL.with_borrow(|p| {
            if let Some(panel) = p {
                panel.setFrame_display(frame(app, mtm, panel.frame().size.height), true);
                panel.orderFrontRegardless();
            }
        });
        Ok(())
    })?
}

pub fn hide(app: &AppHandle) -> Result<(), String> {
    on_main(app, |_, _| {
        PANEL.with_borrow(|p| {
            if let Some(panel) = p {
                panel.orderOut(None);
            }
        })
    })
}

/// As tall as what it shows: empty panel would swallow clicks meant for the
/// app behind it. It hangs from the menu bar, so the top edge stays put.
pub fn resize(app: &AppHandle, height: f64) -> Result<(), String> {
    if !height.is_finite() {
        return Err("height must be a number".to_string());
    }
    let height = height.clamp(MIN_HEIGHT, MAX_HEIGHT);
    on_main(app, move |_, _| {
        PANEL.with_borrow(|p| {
            if let Some(panel) = p {
                let f = panel.frame();
                panel.setFrame_display(NSRect::new(NSPoint::new(f.origin.x, f.origin.y + f.size.height - height), NSSize::new(WIDTH, height)), true);
            }
        })
    })
}

#[cfg(debug_assertions)]
pub fn is_visible(app: &AppHandle) -> Result<bool, String> {
    on_main(app, |_, _| PANEL.with_borrow(|p| p.as_ref().is_some_and(|p| p.isVisible())))
}

/// Closing the main window to quit has to take this one along: hidden as it
/// is, it would keep the process alive with nothing on screen.
pub fn exists(app: &AppHandle) -> bool {
    app.get_webview_window(LABEL).is_some()
}

fn create(app: &AppHandle, mtm: MainThreadMarker) -> Result<Retained<NSPanel>, String> {
    let window = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("voice.html".into()))
        .title("Hangar")
        .inner_size(WIDTH, 220.0)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .resizable(false)
        .skip_taskbar(true)
        .focusable(false)
        .focused(false)
        // The first click has to count: the panel never becomes active.
        .accept_first_mouse(true)
        .visible(false)
        .build()
        .map_err(|e| e.to_string())?;

    let ptr = window.ns_window().map_err(|e| e.to_string())? as *const NSWindow;
    // SAFETY: tao keeps the NSWindow alive as long as `window`, which the app
    // holds until it is destroyed, and this is the main thread.
    let host = unsafe { ptr.as_ref() }.ok_or("the bubble has no native window")?;
    let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
        NSPanel::alloc(mtm),
        host.frame(),
        NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
        NSBackingStoreType::Buffered,
        false,
    );
    // SAFETY: the panel is owned by `Retained`; AppKit must not release it too.
    unsafe { panel.setReleasedWhenClosed(false) };
    panel.setOpaque(false);
    panel.setHasShadow(false);
    panel.setHidesOnDeactivate(false);
    panel.setBackgroundColor(Some(&NSColor::clearColor()));
    panel.setCollectionBehavior(NSWindowCollectionBehavior::CanJoinAllSpaces | NSWindowCollectionBehavior::FullScreenAuxiliary | NSWindowCollectionBehavior::Stationary);
    panel.setLevel(LEVEL);

    let (Some(from), Some(to)) = (host.contentView(), panel.contentView()) else {
        return Err("the bubble has no content view".to_string());
    };
    for view in from.subviews().iter() {
        to.addSubview(&view);
        view.setFrame(to.bounds());
        view.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable);
    }
    Ok(panel)
}

/// A screen in AppKit's coordinates: points, measured from the bottom left of
/// the primary one.
#[derive(Debug, Clone, Copy)]
struct Screen {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    scale: f64,
}

/// The bubble's origin, centred under the icon and kept on its screen.
///
/// The icon's rect comes in physical pixels of *its* screen, measured from the
/// top of the primary one, without saying which screen that is. With screens
/// of different densities the only way back to points is to try each scale
/// and keep the one that lands on a screen of that scale.
fn place(icon: Option<(f64, f64, f64, f64)>, screens: &[Screen], height: f64) -> Option<(f64, f64)> {
    let primary = screens.first()?;
    let at = icon.and_then(|(x, y, w, h)| {
        screens.iter().find_map(|s| {
            let (center, bottom) = ((x + w / 2.0) / s.scale, primary.h - (y + h) / s.scale);
            (center >= s.x && center < s.x + s.w && bottom >= s.y && bottom <= s.y + s.h + 1.0).then_some((*s, center, bottom))
        })
    });
    // No icon to hang from: the top right corner, where it would be.
    let (screen, center, top) = at.unwrap_or((*primary, primary.x + primary.w - WIDTH / 2.0 - 8.0, primary.y + primary.h - 34.0));
    let x = (center - WIDTH / 2.0).clamp(screen.x + 8.0, (screen.x + screen.w - WIDTH - 8.0).max(screen.x + 8.0));
    Some((x, top - height))
}

fn frame(app: &AppHandle, mtm: MainThreadMarker, height: f64) -> NSRect {
    let screens: Vec<Screen> = NSScreen::screens(mtm)
        .iter()
        .map(|s| {
            let f = s.frame();
            Screen { x: f.origin.x, y: f.origin.y, w: f.size.width, h: f.size.height, scale: s.backingScaleFactor() }
        })
        .collect();
    let icon = crate::tray::icon_rect(app);
    let (x, y) = place(icon, &screens, height).unwrap_or((0.0, 0.0));
    NSRect::new(NSPoint::new(x, y), NSSize::new(WIDTH, height))
}

#[cfg(test)]
mod tests {
    use super::*;

    // The user's desk: a notebook and a monitor to its left.
    const LAPTOP: Screen = Screen { x: 0.0, y: 0.0, w: 1512.0, h: 982.0, scale: 2.0 };
    const LEFT: Screen = Screen { x: -1920.0, y: -98.0, w: 1920.0, h: 1080.0, scale: 2.0 };

    #[test]
    fn it_hangs_centred_under_the_icon() {
        let (x, y) = place(Some((1710.0, 0.0, 68.0, 66.0)), &[LAPTOP, LEFT], 200.0).unwrap();
        assert_eq!((x, y), (872.0 - 180.0, 982.0 - 33.0 - 200.0));
    }

    #[test]
    fn it_follows_the_icon_to_another_screen() {
        let (x, y) = place(Some((-1376.0, -2.0, 68.0, 66.0)), &[LAPTOP, LEFT], 200.0).unwrap();
        assert_eq!((x, y), (-671.0 - 180.0, 982.0 - 32.0 - 200.0));
    }

    #[test]
    fn it_stays_on_screen_when_the_icon_is_at_the_edge() {
        let (x, _) = place(Some((2980.0, 0.0, 40.0, 66.0)), &[LAPTOP], 200.0).unwrap();
        assert_eq!(x, 1512.0 - WIDTH - 8.0);
    }

    #[test]
    fn a_screen_of_another_density_is_read_at_its_own_scale() {
        let low = Screen { x: 1512.0, y: 0.0, w: 1920.0, h: 1080.0, scale: 1.0 };
        // On the 1x screen pixels are points: 1512 + 1000.
        let (x, _) = place(Some((2512.0, -98.0, 30.0, 24.0)), &[Screen { w: 1200.0, ..LAPTOP }, low], 100.0).unwrap();
        assert_eq!(x, 2527.0 - 180.0);
    }

    #[test]
    fn without_an_icon_it_goes_to_the_top_right() {
        let (x, y) = place(None, &[LAPTOP], 100.0).unwrap();
        assert_eq!((x, y), (1512.0 - WIDTH - 8.0, 982.0 - 34.0 - 100.0));
        assert!(place(None, &[], 100.0).is_none());
    }
}
