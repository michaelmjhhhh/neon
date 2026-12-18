// EXTERNAL(macos): Carbon TIS switches off non-ASCII IMEs so letter keys reach Vim Normal mode instead of IME composition.

#[cfg(target_os = "macos")]
mod macos {
    use std::cell::Cell;
    use std::ffi::c_void;

    type CFTypeRef = *const c_void;

    #[link(name = "Carbon", kind = "framework")]
    unsafe extern "C" {
        fn TISCopyCurrentKeyboardInputSource() -> CFTypeRef;
        fn TISCopyCurrentASCIICapableKeyboardInputSource() -> CFTypeRef;
        fn TISSelectInputSource(source: CFTypeRef) -> i32;
        fn TISGetInputSourceProperty(source: CFTypeRef, key: CFTypeRef) -> CFTypeRef;
        static kTISPropertyInputSourceID: CFTypeRef;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(cf: CFTypeRef);
        fn CFEqual(a: CFTypeRef, b: CFTypeRef) -> u8;
    }

    thread_local! {
        static SAVED_INPUT_SOURCE: Cell<CFTypeRef> = const { Cell::new(std::ptr::null()) };
    }

    pub(crate) fn use_ascii() {
        // SAFETY: the Copy functions return owned references or null, each
        // released once below or kept in `SAVED_INPUT_SOURCE`; the IDs they are compared
        // by are borrowed from sources that outlive the comparison.
        unsafe {
            let current = TISCopyCurrentKeyboardInputSource();
            if current.is_null() {
                return;
            }
            let ascii = TISCopyCurrentASCIICapableKeyboardInputSource();
            if ascii.is_null() {
                CFRelease(current);
                return;
            }
            let current_id = TISGetInputSourceProperty(current, kTISPropertyInputSourceID);
            let ascii_id = TISGetInputSourceProperty(ascii, kTISPropertyInputSourceID);
            let same =
                !current_id.is_null() && !ascii_id.is_null() && CFEqual(current_id, ascii_id) != 0;
            if same || TISSelectInputSource(ascii) != 0 {
                CFRelease(current);
            } else {
                let replaced = SAVED_INPUT_SOURCE.with(|saved| saved.replace(current));
                if !replaced.is_null() {
                    CFRelease(replaced);
                }
            }
            CFRelease(ascii);
        }
    }

    pub(crate) fn restore() {
        let saved = SAVED_INPUT_SOURCE.with(|saved| saved.replace(std::ptr::null()));
        if saved.is_null() {
            return;
        }
        // SAFETY: `saved` was retained by `use_ascii` and is released once.
        unsafe {
            TISSelectInputSource(saved);
            CFRelease(saved);
        }
    }
}

pub(crate) fn use_ascii() {
    #[cfg(target_os = "macos")]
    macos::use_ascii();
}

pub(crate) fn restore() {
    #[cfg(target_os = "macos")]
    macos::restore();
}
