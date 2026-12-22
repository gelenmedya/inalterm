package com.inalterm.remote

import android.annotation.SuppressLint
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.os.Build
import android.text.InputType
import android.view.Choreographer
import android.view.GestureDetector
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.ScaleGestureDetector
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.inputmethod.BaseInputConnection
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputConnection
import android.view.inputmethod.InputMethodManager
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.withTimeoutOrNull
import uniffi.inal_mobile.GridSize
import uniffi.inal_mobile.Renderer
import kotlin.math.roundToInt

/**
 * The surface the core's renderer draws on, the keyboard connection and the gestures: tap shows or hides the keyboard,
 * pinch changes the font size, a vertical drag scrolls through the history.
 */
@SuppressLint("ViewConstructor")
class TerminalSurfaceView(context: Context, private val session: TerminalSession) : SurfaceView(context), SurfaceHolder.Callback, Choreographer.FrameCallback {
    private var renderer: Renderer? = null
    private val density = resources.displayMetrics.density
    private val prefs = context.getSharedPreferences("app", Context.MODE_PRIVATE)
    private var fontPt = prefs.getFloat("fontPt", 12f)
    private var running = false
    private var ready = CompletableDeferred<GridSize>()
    private var scrollRest = 0f
    private var pinchStart = 12f
    private val debugInput = TermInputConnection(this, session)
    private var debugReceiver: BroadcastReceiver? = null

    private val scale = ScaleGestureDetector(context, object : ScaleGestureDetector.SimpleOnScaleGestureListener() {
        override fun onScaleBegin(d: ScaleGestureDetector): Boolean {
            pinchStart = renderer?.fontSize() ?: fontPt
            return true
        }

        override fun onScale(d: ScaleGestureDetector): Boolean {
            renderer?.setFont(((pinchStart * d.scaleFactor * 2).roundToInt() / 2f))
            return true
        }

        override fun onScaleEnd(d: ScaleGestureDetector) {
            renderer?.let {
                fontPt = it.fontSize()
                prefs.edit().putFloat("fontPt", fontPt).apply()
            }
        }
    })

    private val gestures = GestureDetector(context, object : GestureDetector.SimpleOnGestureListener() {
        override fun onDown(e: MotionEvent) = true

        override fun onSingleTapUp(e: MotionEvent): Boolean {
            if (keyboardShown()) hideKeyboard() else showKeyboard()
            return true
        }

        override fun onScroll(e1: MotionEvent?, e2: MotionEvent, dx: Float, dy: Float): Boolean {
            if (scale.isInProgress) return false
            val r = renderer ?: return false
            val cell = r.cellHeight() * density
            // a drag down (negative distance) shows what came before
            scrollRest += -dy
            val lines = (scrollRest / cell).toInt()
            if (lines != 0) {
                scrollRest -= lines * cell
                session.terminal?.scroll(lines)
            }
            return true
        }
    })

    init {
        holder.addCallback(this)
        // the grid is opaque: the compositor must not read the surface's alpha (it added the colours to what is behind)
        holder.setFormat(android.graphics.PixelFormat.OPAQUE)
        isFocusable = true
        isFocusableInTouchMode = true
    }

    // ---- the surface ---------------------------------------------------------------------------------------------

    override fun surfaceCreated(holder: SurfaceHolder) {}

    override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {
        if (width <= 0 || height <= 0) return
        val r = renderer
        val size: GridSize
        if (r == null) {
            val window = NativeWindow.fromSurface(holder.surface)
            try {
                val made = Renderer(window.toULong(), width.toUInt(), height.toUInt(), density, fontPt, CanvasEmoji())
                renderer = made
                size = made.attach(session.terminal)
            } catch (e: Exception) {
                session.failed("The terminal cannot be drawn: ${e.message}")
                return
            }
        } else {
            size = r.resize(width.toUInt(), height.toUInt())
        }
        if (!ready.isCompleted) ready.complete(size)
        start()
    }

    override fun surfaceDestroyed(holder: SurfaceHolder) {
        running = false
        // the renderer goes before its surface does
        renderer?.attach(null)
        renderer?.close()
        renderer = null
        ready = CompletableDeferred()
    }

    /** The grid that fits the view, once the surface exists. */
    suspend fun awaitGrid(): GridSize? = withTimeoutOrNull(4000) { ready.await() }

    fun show(t: uniffi.inal_mobile.Terminal?) {
        renderer?.attach(t)
        if (t != null) showKeyboard()
    }

    private fun start() {
        if (running) return
        running = true
        Choreographer.getInstance().postFrameCallback(this)
    }

    override fun doFrame(frameTimeNanos: Long) {
        if (!running) return
        renderer?.render()
        Choreographer.getInstance().postFrameCallback(this)
    }

    // ---- the keyboard --------------------------------------------------------------------------------------------

    private fun imm() = context.getSystemService(Context.INPUT_METHOD_SERVICE) as InputMethodManager

    private fun keyboardShown() = ViewCompat.getRootWindowInsets(this)?.isVisible(WindowInsetsCompat.Type.ime()) == true

    fun showKeyboard() {
        requestFocus()
        post { imm().showSoftInput(this, 0) }
    }

    fun hideKeyboard() {
        imm().hideSoftInputFromWindow(windowToken, 0)
    }

    override fun onCheckIsTextEditor() = true

    override fun onCreateInputConnection(outAttrs: EditorInfo): InputConnection {
        // text, no suggestions or autocorrect, no extract UI; Enter arrives as a key. Composition (Turkish accents,
        // Chinese, Japanese, Korean, voice typing) is the keyboard's own and reaches TermInputConnection.
        outAttrs.inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS or InputType.TYPE_TEXT_FLAG_MULTI_LINE
        outAttrs.imeOptions = EditorInfo.IME_FLAG_NO_FULLSCREEN or EditorInfo.IME_FLAG_NO_EXTRACT_UI or EditorInfo.IME_ACTION_NONE or EditorInfo.IME_FLAG_NO_ENTER_ACTION
        return TermInputConnection(this, session)
    }

    override fun onKeyDown(keyCode: Int, event: KeyEvent): Boolean = handleKey(session, event) || super.onKeyDown(keyCode, event)

    override fun onKeyMultiple(keyCode: Int, repeatCount: Int, event: KeyEvent): Boolean = handleKey(session, event)

    // ---- touch ---------------------------------------------------------------------------------------------------

    @SuppressLint("ClickableViewAccessibility")
    override fun onTouchEvent(e: MotionEvent): Boolean {
        scale.onTouchEvent(e)
        gestures.onTouchEvent(e)
        if (e.actionMasked == MotionEvent.ACTION_DOWN) scrollRest = 0f
        return true
    }

    override fun onAttachedToWindow() {
        super.onAttachedToWindow()
        if (BuildConfig.DEBUG) {
            // emulator runs: adb shell am broadcast -a com.inalterm.remote.DEBUG_COMMIT --es text "çğış"
            // commits text through the same input connection a keyboard uses
            val r = object : BroadcastReceiver() {
                override fun onReceive(c: Context, i: Intent) {
                    i.getStringExtra("text")?.let { debugInput.commitText(it, 1) }
                }
            }
            debugReceiver = r
            val f = IntentFilter("com.inalterm.remote.DEBUG_COMMIT")
            if (Build.VERSION.SDK_INT >= 33) context.registerReceiver(r, f, Context.RECEIVER_EXPORTED) else context.registerReceiver(r, f)
        }
    }

    override fun onDetachedFromWindow() {
        debugReceiver?.let { context.unregisterReceiver(it) }
        debugReceiver = null
        hideKeyboard()
        super.onDetachedFromWindow()
    }
}

/** The keys the Android keyboards and hardware keyboards send as key events, named as the core names them. */
private fun keyName(code: Int): String? = when (code) {
    KeyEvent.KEYCODE_ESCAPE -> "escape"
    KeyEvent.KEYCODE_TAB -> "tab"
    KeyEvent.KEYCODE_DPAD_UP -> "up"
    KeyEvent.KEYCODE_DPAD_DOWN -> "down"
    KeyEvent.KEYCODE_DPAD_LEFT -> "left"
    KeyEvent.KEYCODE_DPAD_RIGHT -> "right"
    KeyEvent.KEYCODE_MOVE_HOME -> "home"
    KeyEvent.KEYCODE_MOVE_END -> "end"
    KeyEvent.KEYCODE_PAGE_UP -> "pageup"
    KeyEvent.KEYCODE_PAGE_DOWN -> "pagedown"
    KeyEvent.KEYCODE_FORWARD_DEL -> "delete"
    KeyEvent.KEYCODE_DEL -> "backspace"
    KeyEvent.KEYCODE_ENTER, KeyEvent.KEYCODE_NUMPAD_ENTER -> "enter"
    in KeyEvent.KEYCODE_F1..KeyEvent.KEYCODE_F12 -> "f" + (code - KeyEvent.KEYCODE_F1 + 1)
    else -> null
}

/** A key event from the keyboard (soft or hardware) into the terminal; true when it was ours. */
fun handleKey(session: TerminalSession, e: KeyEvent): Boolean {
    if (e.action == KeyEvent.ACTION_UP) return keyName(e.keyCode) != null
    if (e.action == KeyEvent.ACTION_MULTIPLE && e.keyCode == KeyEvent.KEYCODE_UNKNOWN) {
        e.characters?.let { session.type(it) }
        return true
    }
    val code = e.keyCode
    val name = keyName(code)
    if (name != null) {
        session.key(name, ctrl = e.isCtrlPressed, alt = e.isAltPressed, shift = e.isShiftPressed)
        return true
    }
    if (code == KeyEvent.KEYCODE_SHIFT_LEFT || code == KeyEvent.KEYCODE_SHIFT_RIGHT || code == KeyEvent.KEYCODE_CTRL_LEFT ||
        code == KeyEvent.KEYCODE_CTRL_RIGHT || code == KeyEvent.KEYCODE_ALT_LEFT || code == KeyEvent.KEYCODE_ALT_RIGHT ||
        code == KeyEvent.KEYCODE_META_LEFT || code == KeyEvent.KEYCODE_META_RIGHT || code == KeyEvent.KEYCODE_CAPS_LOCK
    ) {
        return true
    }
    // Ctrl or Alt held on a hardware keyboard: a chord on the key's own letter
    if (e.isCtrlPressed || e.isAltPressed) {
        val c = e.getUnicodeChar(0)
        if (c > 0) {
            val s = String(Character.toChars(c)).lowercase()
            session.key(s, ctrl = e.isCtrlPressed, alt = e.isAltPressed, shift = e.isShiftPressed, text = String(Character.toChars(e.getUnicodeChar())))
            return true
        }
    }
    val c = e.unicodeChar
    if (c > 0 && (c and KeyCharacterMapCombining) == 0) {
        session.type(String(Character.toChars(c)))
        return true
    }
    return false
}

private const val KeyCharacterMapCombining = 0x80000000.toInt()

/**
 * What the keyboard's text connection does with the terminal: committed text is typed, backspaces and Enter are keys.
 * Latin typing shows as it is typed (the keyboard's composing text is sent as it changes, corrected with backspaces);
 * Chinese, Japanese and Korean keyboards compose in their own candidate bar and send the word once it is chosen
 * (their composing text is not a thing a program should see).
 */
class TermInputConnection(private val view: android.view.View, private val session: TerminalSession) : BaseInputConnection(view, false) {
    /** What the current composition has already put on the terminal (Latin keyboards). */
    private var sent = ""
    private var composing = ""

    private fun composesApart(): Boolean {
        val lang = (view.context.getSystemService(Context.INPUT_METHOD_SERVICE) as InputMethodManager).currentInputMethodSubtype?.languageTag
            ?: view.resources.configuration.locales.get(0)?.toLanguageTag() ?: return false
        return listOf("zh", "ja", "ko", "yue").any { lang.startsWith(it) }
    }

    /** Puts `target` where `sent` is on the terminal: backspaces for what differs, then the new tail. */
    private fun replaceSent(target: String) {
        val common = sent.commonPrefixWith(target).length
        repeat(sent.codePointCount(common, sent.length)) { session.key("backspace") }
        if (target.length > common) session.type(target.substring(common))
        sent = target
    }

    override fun setComposingText(text: CharSequence, newCursorPosition: Int): Boolean {
        composing = text.toString()
        if (!composesApart()) replaceSent(composing)
        return true
    }

    override fun commitText(text: CharSequence, newCursorPosition: Int): Boolean {
        val t = text.toString()
        if (composesApart()) {
            sent = ""
            session.type(t)
        } else {
            replaceSent(t)
        }
        sent = ""
        composing = ""
        return true
    }

    override fun finishComposingText(): Boolean {
        if (composing.isNotEmpty() && composesApart()) session.type(composing)
        sent = ""
        composing = ""
        return true
    }

    override fun deleteSurroundingText(beforeLength: Int, afterLength: Int): Boolean {
        if (composing.isNotEmpty() && sent.isNotEmpty()) {
            // the keyboard trims its own composition: keep the terminal in step with it
            val keep = composing.dropLast(beforeLength.coerceAtMost(composing.length))
            composing = keep
            if (!composesApart()) replaceSent(keep)
            return true
        }
        repeat(beforeLength.coerceAtLeast(1)) { session.key("backspace") }
        return true
    }

    override fun deleteSurroundingTextInCodePoints(beforeLength: Int, afterLength: Int) = deleteSurroundingText(beforeLength, afterLength)

    override fun sendKeyEvent(event: KeyEvent): Boolean {
        sent = ""
        composing = ""
        return handleKey(session, event)
    }

    override fun performEditorAction(actionCode: Int): Boolean {
        session.key("enter")
        return true
    }

    override fun getTextBeforeCursor(n: Int, flags: Int): CharSequence = ""

    override fun getTextAfterCursor(n: Int, flags: Int): CharSequence = ""

    override fun getSelectedText(flags: Int): CharSequence? = null
}
