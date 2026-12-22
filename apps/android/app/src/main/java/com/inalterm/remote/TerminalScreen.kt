package com.inalterm.remote

import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.sizeIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import uniffi.inal_mobile.GridSize
import uniffi.inal_mobile.RemoteTerminal
import uniffi.inal_mobile.Terminal
import uniffi.inal_mobile.TerminalListener

/** The open terminal and what the screen needs of it; the core calls the listener on its own threads. */
@Stable
class TerminalSession {
    var title by mutableStateOf("")
    var ended by mutableStateOf<String?>(null)

    /** Sticky modifiers from the key row: they apply to the next key or letter, then let go. */
    var ctrl by mutableStateOf(false)
    var alt by mutableStateOf(false)

    @Volatile var terminal: Terminal? = null
    var view: TerminalSurfaceView? = null

    suspend fun open(info: RemoteTerminal, model: AppModel) {
        ended = null
        // the size the view fits now (or the computer's until the view is laid out)
        val size = view?.awaitGrid() ?: GridSize(info.cols, info.rows)
        try {
            val t = model.openTerminal(info, size.cols, size.rows, object : TerminalListener {
                override fun onUpdate() {}
                override fun onSize(cols: UShort, rows: UShort) {}
                override fun onTitle(title: String) { this@TerminalSession.title = title }
                override fun onExit(code: UInt?) { exited(code) }
            })
            terminal = t
            view?.show(t)
        } catch (e: Exception) {
            ended = AppModel.describe(e)
        }
    }

    fun close() {
        terminal?.stop()
        terminal = null
        view?.show(null)
    }

    fun failed(message: String) { ended = message }

    private fun exited(code: UInt?) {
        ended = code?.let { "The shell ended (exit code $it)." } ?: "The terminal closed."
        terminal = null
        view?.post { view?.show(null) }
    }

    /** A key from the key row or a keyboard, with the sticky modifiers applied. */
    fun key(name: String, ctrl: Boolean = false, alt: Boolean = false, shift: Boolean = false, text: String? = null) {
        terminal?.key(name, ctrl || this.ctrl, alt || this.alt, shift, text)
        this.ctrl = false
        this.alt = false
    }

    /** Committed text from the keyboard. With Ctrl or Alt held from the key row, its first letter becomes a chord. */
    fun type(text: String) {
        val t = terminal ?: return
        if (text.isEmpty()) return
        if (ctrl || alt) {
            val first = String(Character.toChars(text.codePointAt(0)))
            t.key(first.lowercase(), ctrl, alt, false, first)
            ctrl = false
            alt = false
            val rest = text.substring(first.length)
            if (rest.isNotEmpty()) t.text(rest)
            return
        }
        t.text(text)
    }
}

/** One terminal of the computer, full screen: the grid drawn by the core, the system keyboard and a row of keys it lacks. */
@Composable
fun TerminalScreen(model: AppModel, info: RemoteTerminal, onBack: () -> Unit) {
    val session = remember { TerminalSession() }
    val scope = rememberCoroutineScope()
    val context = LocalContext.current
    DisposableEffect(Unit) { onDispose { session.close() } }
    LaunchedEffect(Unit) { session.open(info, model) }
    Column(Modifier.fillMaxSize().background(TerminalBg).navigationBarsPadding().imePadding()) {
        GlassBar(session.title.ifEmpty { info.tabName ?: info.title.ifEmpty { info.shell } }, onBack = onBack)
        Box(Modifier.weight(1f).fillMaxWidth()) {
            AndroidView(
                modifier = Modifier.fillMaxSize(),
                factory = { ctx -> TerminalSurfaceView(ctx, session).also { session.view = it } },
            )
            session.ended?.let { message ->
                Column(
                    Modifier.align(Alignment.Center).padding(24.dp).glass().padding(24.dp),
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    Text(message, style = MaterialTheme.typography.titleMedium, textAlign = TextAlign.Center)
                    GlassButton("Open again") { scope.launch { session.open(info, model) } }
                }
            }
        }
        KeyRow(session)
    }
}

/** Keys a phone keyboard lacks, on glass above it. Ctrl and Alt are sticky: they hold for the next key. */
@Composable
fun KeyRow(session: TerminalSession) {
    Row(
        Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).padding(horizontal = 8.dp, vertical = 6.dp),
        horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        Key("esc") { session.key("escape") }
        Key("tab") { session.key("tab") }
        Key("⇧tab") { session.key("tab", shift = true) }
        Key("ctrl", on = session.ctrl) { session.ctrl = !session.ctrl }
        Key("alt", on = session.alt) { session.alt = !session.alt }
        Key("←") { session.key("left") }
        Key("↑") { session.key("up") }
        Key("↓") { session.key("down") }
        Key("→") { session.key("right") }
        Key("/") { session.type("/") }
        Key("|") { session.type("|") }
        Key("~") { session.type("~") }
        Key("-") { session.type("-") }
    }
}

@Composable
private fun Key(label: String, on: Boolean = false, onClick: () -> Unit) {
    val shape = RoundedCornerShape(12.dp)
    Box(
        Modifier.sizeIn(minWidth = 42.dp, minHeight = 40.dp)
            .glass(shape, tint = if (on) Accent else Color.White, alpha = if (on) 0.45f else 0.10f)
            .clickable(onClick = onClick)
            .padding(horizontal = 10.dp),
        contentAlignment = Alignment.Center,
    ) {
        Text(label, fontFamily = FontFamily.Monospace, fontWeight = FontWeight.Medium, fontSize = 15.sp, color = if (on) Color.White else Color(0xFFE8E8EC))
    }
}
