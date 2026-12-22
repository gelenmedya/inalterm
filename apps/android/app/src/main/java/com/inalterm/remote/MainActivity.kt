package com.inalterm.remote

import android.content.Intent
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import android.graphics.Color
import androidx.activity.SystemBarStyle
import androidx.activity.enableEdgeToEdge
import androidx.compose.runtime.LaunchedEffect
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleResumeEffect
import androidx.lifecycle.lifecycleScope
import kotlinx.coroutines.launch

class MainActivity : ComponentActivity() {
    private lateinit var model: AppModel

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge(
            statusBarStyle = SystemBarStyle.dark(Color.TRANSPARENT),
            navigationBarStyle = SystemBarStyle.dark(Color.TRANSPARENT),
        )
        model = (application as InalApp).model
        handle(intent)
        setContent {
            InalTheme {
                Root(model)
                // reconnect when the app comes back to the front
                LifecycleResumeEffect(Unit) {
                    lifecycleScope.launch { model.reconnectIfNeeded() }
                    onPauseOrDispose {}
                }
                LaunchedEffect(Unit) { TestHooks.run(this@MainActivity, model, intent) }
            }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        handle(intent)
    }

    /** The camera app (or any link) opens inalterm://pair/… */
    private fun handle(i: Intent?) {
        val d = i?.dataString ?: return
        if (d.lowercase().startsWith("inalterm://pair/")) model.pendingLink = d
    }
}
