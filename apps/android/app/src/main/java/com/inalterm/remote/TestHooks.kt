package com.inalterm.remote

import android.content.Context
import android.content.Intent
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlinx.coroutines.delay

/**
 * Emulator runs without anyone to tap (debug builds only), set as intent extras of `adb shell am start`:
 * `inal_computer 1` opens the first paired computer, `inal_pin <pin>` signs in with it (and remembers it), `inal_open 1`
 * opens the first terminal.
 */
object TestHooks {
    var pin: String? = null
    var openFirst by mutableStateOf(false)

    suspend fun run(context: Context, model: AppModel, intent: Intent?) {
        if (!BuildConfig.DEBUG || intent == null) return
        pin = intent.getStringExtra("inal_pin")
        openFirst = intent.getStringExtra("inal_open") == "1"
        if (intent.getStringExtra("inal_computer") == "1" && model.current == null) {
            model.computers.firstOrNull()?.let { model.open(it) }
        }
        delay(0)
    }
}
