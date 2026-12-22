package com.inalterm.remote

import android.view.Surface

/** The one JNI call the core needs: a `Surface` into the `ANativeWindow` its renderer draws on (see android.rs). */
object NativeWindow {
    init {
        System.loadLibrary("inal_mobile")
    }

    /** The window with a reference of its own (the renderer takes it over and releases it), or 0. */
    @JvmStatic
    external fun fromSurface(surface: Surface): Long
}
