use std::{cell::Cell, ffi::c_void, sync::atomic::Ordering, time::Duration};

use dispatch2::{DispatchQueue, DispatchTime};
use nsh_platform_macos::{
    objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, rc::Retained},
    objc2_app_kit::{
        NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
        NSBackingStoreType, NSColor, NSEvent, NSEventPhase, NSEventType, NSFloatingWindowLevel,
        NSPanel, NSPopUpMenuWindowLevel, NSScreen, NSStatusWindowLevel, NSView,
        NSWindowCollectionBehavior, NSWindowStyleMask,
    },
    objc2_foundation::{NSArray, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString},
};

use crate::{
    ActionCallback, Surface, SurfaceKind, interface_language,
    preferences::{Id, taishen_preference_read},
};

type ScrollCallback = (ActionCallback, *mut c_void, u64);

#[derive(Default)]
pub(crate) struct PopupState {
    callback: Cell<Option<ScrollCallback>>,
    distance: Cell<f64>,
    scrolled: Cell<bool>,
    dismissal: Cell<u64>,
}

define_class!(
    #[unsafe(super(NSPanel))]
    #[name = "TaishenNshPopup"]
    #[thread_kind = MainThreadOnly]
    #[ivars = PopupState]
    pub(crate) struct Popup;

    unsafe impl NSObjectProtocol for Popup {}

    impl Popup {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key(&self) -> bool { false }

        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main(&self) -> bool { false }

        #[unsafe(method(sendEvent:))]
        fn send_event(&self, event: &NSEvent) {
            let state = self.ivars();
            let Some((callback, context, generation)) = state.callback.get().filter(|_| event.r#type() == NSEventType::ScrollWheel) else {
                unsafe { msg_send![super(self), sendEvent: event] }
                return;
            };
            if !event.momentumPhase().is_empty() {
                return;
            }
            let phase = event.phase();
            if phase.contains(NSEventPhase::Began) {
                state.distance.set(0.0);
                state.scrolled.set(false);
            }
            let delta = event.scrollingDeltaY();
            let amount = if !event.hasPreciseScrollingDeltas() || phase.is_empty() {
                delta
            } else if !state.scrolled.get() {
                let distance = state.distance.get() + delta;
                state.distance.set(distance);
                if distance.abs() < 18.0 {
                    return;
                }
                state.scrolled.set(true);
                distance
            } else {
                return;
            };
            if amount != 0.0 {
                callback(context, generation, 1, if amount > 0.0 { -1 } else { 1 });
            }
        }
    }
);

impl Popup {
    pub(crate) fn new(main: MainThreadMarker, view: &NSView, kind: SurfaceKind) -> Retained<Self> {
        let (size, level) = match kind {
            SurfaceKind::Candidate => (NSSize::new(180.0, 38.0), NSPopUpMenuWindowLevel),
            SurfaceKind::Toolbar => (NSSize::new(260.0, 38.0), NSFloatingWindowLevel),
            SurfaceKind::ModeIndicator => (NSSize::new(32.0, 32.0), NSStatusWindowLevel),
            SurfaceKind::Settings => unreachable!("settings use a standard window"),
        };
        let allocated = Self::alloc(main).set_ivars(PopupState::default());
        let popup: Retained<Self> = unsafe {
            msg_send![super(allocated), initWithContentRect: NSRect::new(NSPoint::ZERO, size),
                styleMask: NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
                backing: NSBackingStoreType::Buffered, defer: false]
        };
        unsafe { popup.setReleasedWhenClosed(false) };
        popup.setLevel(level);
        popup.setFloatingPanel(kind != SurfaceKind::ModeIndicator);
        popup.setContentView(Some(view));
        popup.setBackgroundColor(Some(&NSColor::clearColor()));
        popup.setOpaque(false);
        popup.setHasShadow(true);
        popup.setHidesOnDeactivate(false);
        popup.setIgnoresMouseEvents(kind == SurfaceKind::ModeIndicator);
        popup.setMovableByWindowBackground(kind == SurfaceKind::Toolbar);
        popup.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary,
        );
        if kind == SurfaceKind::ModeIndicator {
            popup.setTitle(&NSString::from_str("Taishen Input Mode"));
        }
        popup
    }

    pub(crate) fn hide(&self) {
        self.ivars()
            .dismissal
            .set(self.ivars().dismissal.get().wrapping_add(1));
        self.ivars().callback.set(None);
        self.orderOut(None);
    }

    pub(crate) fn candidate_dark(&self) -> bool {
        let dark = unsafe { NSAppearanceNameDarkAqua };
        let light = unsafe { NSAppearanceNameAqua };
        let forced = match taishen_preference_read(Id::Theme as i32) {
            1 => NSAppearance::appearanceNamed(dark),
            2 => NSAppearance::appearanceNamed(light),
            _ => None,
        };
        if self.appearance().as_deref() != forced.as_deref() {
            self.setAppearance(forced.as_deref());
        }
        self.effectiveAppearance()
            .bestMatchFromAppearancesWithNames(&NSArray::from_slice(&[dark, light]))
            .as_deref()
            == Some(dark)
    }

    pub(crate) fn show_candidate(
        &self,
        size: NSSize,
        caret: NSRect,
        bounds: NSRect,
        scroll: ScrollCallback,
    ) {
        self.setContentSize(size);
        self.setFrameOrigin(caret_origin(caret, bounds, size));
        self.ivars().callback.set(Some(scroll));
        if !self.isVisible() {
            set_localized_title(self, "candidate.title");
            self.orderFront(None);
        }
    }
}

fn intersects(first: NSRect, second: NSRect) -> bool {
    let (first_min, first_max, second_min, second_max) =
        (first.min(), first.max(), second.min(), second.max());
    first_min.x < second_max.x
        && second_min.x < first_max.x
        && first_min.y < second_max.y
        && second_min.y < first_max.y
}

pub(crate) fn screen_bounds(main: MainThreadMarker, caret: NSRect) -> Option<NSRect> {
    NSScreen::screens(main)
        .iter()
        .find(|screen| intersects(screen.frame(), caret))
        .or_else(|| NSScreen::mainScreen(main))
        .map(|screen| screen.visibleFrame())
}

fn caret_origin(caret: NSRect, bounds: NSRect, size: NSSize) -> NSPoint {
    let below = caret.min().y - size.height - 4.0;
    let y = if below >= bounds.min().y {
        below
    } else {
        (caret.max().y + 4.0).min(bounds.max().y - size.height)
    };
    let x = caret
        .min()
        .x
        .min(bounds.max().x - size.width)
        .max(bounds.min().x);
    NSPoint::new(x, y.max(bounds.min().y))
}

fn set_localized_title(popup: &Popup, key: &str) {
    let bundle = interface_language::bundle(interface_language::taishen_locale_saved());
    popup.setTitle(&NSString::from_str(&interface_language::text(&bundle, key)));
}

#[unsafe(no_mangle)]
pub(crate) extern "C" fn taishen_popup_toolbar(
    surface: &Surface,
    generation: u64,
    voice_active: bool,
    caret: NSRect,
) -> bool {
    let popup = surface.popup.as_ref().expect("toolbar popup");
    let items = crate::overlay_views::taishen_ui_toolbar(surface, generation, voice_active);
    if items == 0 {
        return false;
    }
    set_localized_title(popup, "preference.toolbar");
    popup.setContentSize(NSSize::new((items * 32 + 10) as f64, 38.0));
    if !popup.isVisible() {
        let Some(bounds) = screen_bounds(popup.mtm(), caret) else {
            return false;
        };
        let frame = popup.frame();
        if frame.origin == NSPoint::ZERO
            || frame.min().x < bounds.min().x
            || frame.min().y < bounds.min().y
            || frame.max().x > bounds.max().x
            || frame.max().y > bounds.max().y
        {
            popup.setFrameOrigin(NSPoint::new(
                bounds.max().x - frame.size.width - 18.0,
                bounds.min().y + 18.0,
            ));
        }
        popup.orderFrontRegardless();
    }
    true
}

#[unsafe(no_mangle)]
pub(crate) extern "C" fn taishen_popup_indicator(surface: &Surface, ascii: bool, caret: NSRect) {
    let popup = surface.popup.as_ref().expect("mode indicator popup");
    let anchor = NSRect::new(
        NSPoint::new(caret.min().x, caret.mid().y),
        NSSize::new(1.0, 1.0),
    );
    let screens = NSScreen::screens(popup.mtm());
    let Some(screen) = screens
        .iter()
        .find(|screen| intersects(screen.frame(), anchor))
    else {
        return;
    };
    if surface
        .view
        .host()
        .send("surface", serde_json::json!({"ascii": ascii}))
        .is_err()
    {
        return;
    }
    popup.setFrameOrigin(caret_origin(
        caret,
        screen.visibleFrame(),
        popup.frame().size,
    ));
    popup.orderFrontRegardless();
    let dismissal = popup.ivars().dismissal.get().wrapping_add(1);
    popup.ivars().dismissal.set(dismissal);
    let alive = surface.alive.clone();
    let address = Retained::as_ptr(popup) as usize;
    let delay = DispatchTime::try_from(Duration::from_millis(800)).unwrap();
    let _ = DispatchQueue::main().after(delay, move || {
        if alive.load(Ordering::Acquire) {
            let popup = unsafe { &*(address as *const Popup) };
            if popup.ivars().dismissal.get() == dismissal {
                popup.hide();
            }
        }
    });
}

#[unsafe(no_mangle)]
pub(crate) extern "C" fn taishen_popup_hide(surface: &mut Surface) {
    if let Some(popup) = &surface.popup {
        popup.hide();
    }
    surface.candidates = Default::default();
}
