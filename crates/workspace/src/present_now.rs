// EXTERNAL(gpui): GPUI normally draws on display-link ticks (~1 refresh later), whereas macOS's displayLayer: triggers GPUI's synchronous draw-and-present path.

use gpui_kit::Window;

#[derive(Clone, Copy)]
pub(crate) struct NativeView(#[allow(dead_code)] *mut std::ffi::c_void);

impl NativeView {
    pub(crate) fn of(window: &Window) -> Option<Self> {
        #[cfg(target_os = "macos")]
        {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            match HasWindowHandle::window_handle(window).ok()?.as_raw() {
                RawWindowHandle::AppKit(handle) => Some(Self(handle.ns_view.as_ptr())),
                _ => None,
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = window;
            None
        }
    }
}

// EXTERNAL(gpui): displayLayer: invokes GPUI's frame callback, which updates App, so callers must run this outside entity or window updates on an open window.
pub(crate) fn present(view: NativeView) {
    #[cfg(target_os = "macos")]
    // SAFETY: `view` is the GPUI view of an open window, which implements
    // `displayLayer:` and ignores the layer argument.
    unsafe {
        use objc2::msg_send;
        use objc2::runtime::AnyObject;
        let view = view.0.cast::<AnyObject>();
        let _: () = msg_send![view, displayLayer: std::ptr::null_mut::<AnyObject>()];
    }
    #[cfg(not(target_os = "macos"))]
    let _ = view;
}
