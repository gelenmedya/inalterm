//! Android's glue that UniFFI cannot do: a Kotlin `Surface` into the `ANativeWindow` the renderer draws on.

use std::ffi::c_void;

#[link(name = "android")]
unsafe extern "C" {
    fn ANativeWindow_fromSurface(env: *mut c_void, surface: *mut c_void) -> *mut c_void;
    pub(crate) fn ANativeWindow_release(window: *mut c_void);
    fn __android_log_write(prio: i32, tag: *const std::ffi::c_char, text: *const std::ffi::c_char) -> i32;
}

/// A line in logcat (tag `inalterm`), for what the emulator and phones should tell us.
pub(crate) fn log(text: &str) {
    if let Ok(t) = std::ffi::CString::new(text.replace('\0', " ")) {
        // SAFETY: both strings are NUL-terminated and live through the call
        unsafe { __android_log_write(4, c"inalterm".as_ptr(), t.as_ptr()) };
    }
}

/// `NativeWindow.fromSurface(surface: Surface): Long` (Kotlin, `com.inalterm.remote`): the `ANativeWindow` of a
/// `Surface`, with a reference of its own (the renderer takes it over and releases it), or 0.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_inalterm_remote_NativeWindow_fromSurface(env: *mut c_void, _class: *mut c_void, surface: *mut c_void) -> i64 {
    if env.is_null() || surface.is_null() {
        return 0;
    }
    // SAFETY: the JVM passes its own environment and a live android.view.Surface
    unsafe { ANativeWindow_fromSurface(env, surface) as usize as i64 }
}
