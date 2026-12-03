use futures::channel::mpsc;
use gpui::Window;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{
    AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel,
};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSEvent, NSEventMask, NSImage, NSStatusBar,
    NSStatusBarButton, NSStatusItem, NSVariableStatusItemLength, NSView,
};
use objc2_foundation::{NSData, NSObject, NSPoint, NSRect, NSSize, NSString};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::ptr::NonNull;

pub struct Anchor {
    pub button: NSRect,
    pub visible: NSRect,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = mpsc::UnboundedSender<Anchor>]
    struct Target;

    impl Target {
        #[unsafe(method(toggle:))]
        fn toggle(&self, button: &NSStatusBarButton) {
            let Some(window) = button.window() else { return };
            let Some(screen) = window.screen() else { return };
            let frame = button.convertRect_toView(button.bounds(), None);
            let _ = self.ivars().unbounded_send(Anchor {
                button: window.convertRectToScreen(frame),
                visible: screen.visibleFrame(),
            });
        }
    }
);

pub struct StatusItem {
    item: Retained<NSStatusItem>,
    _target: Retained<Target>,
}

impl StatusItem {
    pub fn new(tx: mpsc::UnboundedSender<Anchor>) -> Option<Self> {
        let mtm = MainThreadMarker::new()?;
        let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
        let button = item.button(mtm)?;
        let target = Target::alloc(mtm).set_ivars(tx);
        // SAFETY: initialize the allocated NSObject subclass before installing it as the target.
        let target: Retained<Target> = unsafe { msg_send![super(target), init] };
        let data = NSData::with_bytes(include_bytes!("../../tokenwhor-app/assets/step.png"));
        if let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) {
            image.setSize(NSSize::new(18.0, 18.0));
            image.setTemplate(false);
            button.setImage(Some(&image));
        } else {
            button.setTitle(&NSString::from_str("Tokenwhor"));
        }
        button.setToolTip(Some(&NSString::from_str("Tokenwhor usage")));
        // SAFETY: the selector is implemented by Target and StatusItem retains the target
        // until the status item is removed.
        unsafe {
            let _: () =
                msg_send![&*button, setTarget: &*target as *const Target as *const AnyObject];
            let _: () = msg_send![&*button, setAction: sel!(toggle:)];
        }
        Some(Self {
            item,
            _target: target,
        })
    }
}

impl Drop for StatusItem {
    fn drop(&mut self) {
        NSStatusBar::systemStatusBar().removeStatusItem(&self.item);
    }
}

/// Dismiss a nonactivating panel when a click goes to another application.
pub struct OutsideClick(Retained<AnyObject>);

impl OutsideClick {
    pub fn new(dismiss: impl Fn() + 'static) -> Option<Self> {
        let mask =
            NSEventMask::LeftMouseDown | NSEventMask::RightMouseDown | NSEventMask::OtherMouseDown;
        let handler = block2::RcBlock::new(move |_: NonNull<NSEvent>| dismiss());
        NSEvent::addGlobalMonitorForEventsMatchingMask_handler(mask, &handler).map(Self)
    }
}

impl Drop for OutsideClick {
    fn drop(&mut self) {
        // SAFETY: this is the monitor token returned for this panel, removed once on its UI thread.
        unsafe { NSEvent::removeMonitor(&self.0) };
    }
}

pub fn set_accessory(accessory: bool) {
    if let Some(mtm) = MainThreadMarker::new() {
        NSApplication::sharedApplication(mtm).setActivationPolicy(if accessory {
            NSApplicationActivationPolicy::Accessory
        } else {
            NSApplicationActivationPolicy::Regular
        });
    }
}

/// Ask AppKit for a frame even when the accessory panel is not the key window.
pub fn request_frame(window: &Window) {
    if let Some(view) = native_view(window) {
        view.setNeedsDisplay(true);
    }
}

fn native_view(window: &Window) -> Option<&NSView> {
    let handle = HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return None;
    };
    // SAFETY: GPUI provides an NSView pointer valid for the borrowed window.
    Some(unsafe { handle.ns_view.cast::<NSView>().as_ref() })
}

pub fn position_panel(window: &Window, anchor: &Anchor, width: f64) {
    if let Some(panel) = native_view(window).and_then(NSView::window) {
        let right = anchor.visible.origin.x + (anchor.visible.size.width - width).max(0.0);
        let x = (anchor.button.origin.x + (anchor.button.size.width - width) / 2.0)
            .clamp(anchor.visible.origin.x, right);
        panel.setFrameTopLeftPoint(NSPoint::new(x, anchor.button.origin.y - 5.0));
        panel.orderFrontRegardless();
    }
}
