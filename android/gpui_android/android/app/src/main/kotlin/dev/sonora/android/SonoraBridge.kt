package dev.sonora.android

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.content.res.Configuration
import android.os.Build
import android.util.Log
import android.text.Editable
import android.text.TextWatcher
import android.os.Handler
import android.os.Looper
import android.view.Choreographer
import android.view.HapticFeedbackConstants
import android.view.InputDevice
import android.view.MotionEvent
import android.view.ViewConfiguration
import android.view.Surface
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.View
import android.view.WindowInsetsController
import android.view.WindowManager
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputMethodManager
import android.widget.EditText
import androidx.core.view.OnApplyWindowInsetsListener
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import java.util.concurrent.atomic.AtomicBoolean

/**
 * The only Java the platform layer needs.
 *
 * Everything here exists to answer a question Rust cannot ask from native code: what are the
 * insets, what is the density, hide the keyboard, finish the Activity. The methods are
 * deliberately coarse — a JNI call per frame would wreck the frame budget, so each one returns
 * something the Rust side caches until the next configuration change.
 *
 * Lifecycle events are forwarded to `nativeOnLifecycle(phase)` on the Rust side, where they
 * become `AppLifecyclePhase` values. The mapping is in `gpui-android/src/lifecycle.rs`.
 */
class SonoraBridge(
    private val context: Context,
    private val surfaceView: SurfaceView,
    private val textInput: EditText,
) : SurfaceHolder.Callback,
    OnApplyWindowInsetsListener,
    View.OnLayoutChangeListener {

    /** Last insets seen, in physical pixels. Read by Rust through `nativeInsets()`. */
    @Volatile
    private var systemLeft = 0f
    @Volatile
    private var systemTop = 0f
    @Volatile
    private var systemRight = 0f
    @Volatile
    private var systemBottom = 0f
    @Volatile
    private var imeBottom = 0f

    // Foreground tasks coalesce into one posted drain; frames coalesce into one
    // Choreographer callback. Both run on the UI thread, where GPUI's App lives.
    private val handler = Handler(Looper.getMainLooper())
    private val choreographer = Choreographer.getInstance()
    private val drainPosted = AtomicBoolean(false)
    private val framePosted = AtomicBoolean(false)
    private var updatingText = false

    /**
     * Pointers currently down, id -> last position. GPUI's recognizer only
     * accepts a new touch while idle, so a single lost ACTION_UP (laser
     * sliding off the Quest panel mid-press, focus change, ...) would wedge
     * it and silently eat every later tap. Tracking actives here lets us
     * synthesize the missing cancel and keep the stream well-formed.
     */
    private val activePointers = mutableMapOf<Int, Pair<Float, Float>>()

    /**
     * A held touch means a right click, as on the desktop: after [LONG_PRESS_MS] without
     * moving past the slop, the touch is cancelled (so its release cannot also tap) and a
     * right press is dispatched where the finger is. [longPressed] pointers stay swallowed
     * until they lift.
     */
    private var longPressTimer: Runnable? = null
    private var longPressOrigin: Pair<Float, Float>? = null
    private val longPressed = mutableSetOf<Int>()

    private fun armLongPress(id: Int, x: Float, y: Float) {
        disarmLongPress()
        longPressOrigin = x to y
        val timer = Runnable {
            longPressTimer = null
            val pos = activePointers[id] ?: return@Runnable
            if (activePointers.size != 1) return@Runnable
            longPressed.add(id)
            activePointers.remove(id)
            nativeTouch(id.toLong(), 3, pos.first, pos.second, 0f)
            surfaceView.performHapticFeedback(HapticFeedbackConstants.LONG_PRESS)
            Log.i("SonoraIME", "long press id=$id x=${pos.first} y=${pos.second}")
            nativeRightClick(pos.first, pos.second)
        }
        longPressTimer = timer
        handler.postDelayed(timer, LONG_PRESS_MS)
    }

    private fun disarmLongPress() {
        longPressTimer?.let { handler.removeCallbacks(it) }
        longPressTimer = null
        longPressOrigin = null
    }
    private val drainRunnable = Runnable {
        drainPosted.set(false)
        nativeDrainMainThread()
    }
    private val frameCallback = Choreographer.FrameCallback {
        framePosted.set(false)
        nativeFrame()
    }

    fun postDrain() {
        if (drainPosted.compareAndSet(false, true)) {
            handler.post(drainRunnable)
        }
    }

    fun postFrame() {
        if (framePosted.compareAndSet(false, true)) {
            choreographer.postFrameCallback(frameCallback)
        }
    }

    fun attach() {
        surfaceView.holder.addCallback(this)
        ViewCompat.setOnApplyWindowInsetsListener(surfaceView, this)
        surfaceView.addOnLayoutChangeListener(this)
        // Edge-to-edge: content draws under the system bars, which is what the insets are for.
        // Without this, Android letterboxes us above the status bar and the insets read zero.
        surfaceView.systemUiVisibility = 0
        surfaceView.setOnTouchListener { _, event -> dispatchTouch(event) }
        // Wheel and thumbstick scrolling never reaches the touch listener: Android
        // delivers ACTION_SCROLL as a generic motion event. On Quest the controller
        // thumbstick over a 2D panel is exactly that, same as a mouse wheel.
        surfaceView.setOnGenericMotionListener { _, event -> dispatchGenericMotion(event) }
        surfaceView.viewTreeObserver.addOnWindowFocusChangeListener { hasFocus ->
            if (!hasFocus) cancelActivePointers("window focus lost")
        }
        textInput.addTextChangedListener(object : TextWatcher {
            override fun beforeTextChanged(s: CharSequence?, start: Int, count: Int, after: Int) {}
            override fun onTextChanged(s: CharSequence?, start: Int, before: Int, count: Int) {}
            override fun afterTextChanged(s: Editable?) {
                if (updatingText) return
                // Let the editor finish updating its selection before reading it.
                textInput.post {
                    val value = textInput.text.toString()
                    val start = textInput.selectionStart.coerceIn(0, value.length)
                    val end = textInput.selectionEnd.coerceIn(0, value.length)
                    Log.i("SonoraIME", "text changed len=${value.length} sel=$start..$end")
                    nativeTextChanged(value, start, end)
                }
            }
        })
        textInput.setOnEditorActionListener { _, actionId, event ->
            when {
                actionId == EditorInfo.IME_ACTION_SEARCH ||
                    actionId == EditorInfo.IME_ACTION_DONE ||
                    (event?.keyCode == android.view.KeyEvent.KEYCODE_ENTER &&
                        event.action == android.view.KeyEvent.ACTION_DOWN) -> {
                    nativeKey(1)
                    true
                }
                else -> false
            }
        }
        textInput.setOnKeyListener { _, keyCode, event ->
            if (event.action == android.view.KeyEvent.ACTION_DOWN) {
                Log.i("SonoraIME", "key $keyCode len=${textInput.text.length}")
            }
            if (event.action == android.view.KeyEvent.ACTION_DOWN &&
                keyCode == android.view.KeyEvent.KEYCODE_DEL &&
                textInput.text.isEmpty()
            ) {
                nativeKey(0)
                true
            } else {
                false
            }
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            surfaceView.windowInsetsController?.let { controller ->
                controller.systemBarsBehavior =
                    WindowInsetsController.BEHAVIOR_DEFAULT
            }
        }
    }

    /** End every tracked pointer as cancelled; see [activePointers]. */
    private fun cancelActivePointers(reason: String) {
        disarmLongPress()
        if (activePointers.isEmpty()) return
        Log.i("SonoraIME", "touch cancel-all ($reason): ${activePointers.keys}")
        for ((id, pos) in activePointers) {
            nativeTouch(id.toLong(), 3, pos.first, pos.second, 0f)
        }
        activePointers.clear()
    }

    private fun dispatchTouch(event: MotionEvent): Boolean {
        val index = event.actionIndex
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                // A fresh primary down while pointers are still tracked
                // means their UP/CANCEL never arrived. Cancel them first,
                // or GPUI's recognizer stays non-idle and drops this tap.
                cancelActivePointers("stale pointer before DOWN")
                val id = event.getPointerId(index)
                activePointers[id] = event.getX(index) to event.getY(index)
                Log.i(
                    "SonoraIME",
                    "touch down id=$id tool=${event.getToolType(index)} " +
                        "x=${event.getX(index)} y=${event.getY(index)}",
                )
                val claimed = nativeTouch(
                    id.toLong(), 0, event.getX(index), event.getY(index),
                    event.getPressure(index),
                )
                // A touch a drag listener already claimed (mini swipe, cover
                // pull, scrubber) is a gesture, not a held press: arming the
                // timer would cancel it into a right click if the finger
                // rests a beat before moving, which read as swipes randomly
                // not firing. The mini player opens its own menu on a held
                // release, so nothing is lost there.
                if (!claimed) {
                    armLongPress(id, event.getX(index), event.getY(index))
                }
            }
            MotionEvent.ACTION_POINTER_DOWN -> {
                disarmLongPress()
                val id = event.getPointerId(index)
                activePointers[id] = event.getX(index) to event.getY(index)
                nativeTouch(
                    id.toLong(), 0, event.getX(index), event.getY(index),
                    event.getPressure(index),
                )
            }
            MotionEvent.ACTION_MOVE -> {
                // Every pointer, not just actionIndex (which is 0 for MOVE).
                // No per-move logging: a laser pointer emits moves at panel
                // refresh rate and Log.i here is pure jank.
                longPressOrigin?.let { origin ->
                    val dx = event.getX(0) - origin.first
                    val dy = event.getY(0) - origin.second
                    if (dx * dx + dy * dy > LONG_PRESS_SLOP_PX * LONG_PRESS_SLOP_PX) {
                        disarmLongPress()
                    }
                }
                for (i in 0 until event.pointerCount) {
                    val id = event.getPointerId(i)
                    if (id !in activePointers) continue
                    activePointers[id] = event.getX(i) to event.getY(i)
                    nativeTouch(
                        id.toLong(), 1, event.getX(i), event.getY(i),
                        event.getPressure(i),
                    )
                }
            }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_POINTER_UP -> {
                disarmLongPress()
                val id = event.getPointerId(index)
                if (longPressed.remove(id)) {
                    if (event.actionMasked == MotionEvent.ACTION_UP) {
                        cancelActivePointers("leftover after long-press UP")
                    }
                    return true
                }
                if (activePointers.remove(id) != null) {
                    nativeTouch(
                        id.toLong(), 2, event.getX(index), event.getY(index),
                        event.getPressure(index),
                    )
                } else if (activePointers.isNotEmpty()) {
                    // UP for an untracked id while a pointer is down: end
                    // the tracked one at this position rather than leaving
                    // the recognizer wedged.
                    val stale = activePointers.keys.first()
                    activePointers.remove(stale)
                    Log.i("SonoraIME", "touch up id mismatch: up=$id ending=$stale")
                    nativeTouch(
                        stale.toLong(), 2, event.getX(index), event.getY(index), 0f,
                    )
                }
                if (event.actionMasked == MotionEvent.ACTION_UP) {
                    // Primary up ends the gesture; anything left is stale.
                    cancelActivePointers("leftover after UP")
                }
            }
            MotionEvent.ACTION_CANCEL, MotionEvent.ACTION_OUTSIDE -> {
                disarmLongPress()
                longPressed.clear()
                cancelActivePointers("action=${event.actionMasked}")
            }
            else -> {
                // Hover enter/move/exit, button press: a Quest laser reports
                // hover continuously, but GPUI touch has no hover phase and
                // the trigger itself arrives as DOWN/UP. Swallow quietly
                // instead of logging every sample. Scrolling is not here;
                // it arrives as generic motion, see dispatchGenericMotion.
            }
        }
        return true
    }

    /**
     * Mouse wheel and Quest thumbstick scrolling, as `ACTION_SCROLL` generic
     * motion. The axes are in scroll units (one wheel notch is 1.0, a held
     * thumbstick reports a stream of fractions), so they are scaled by the
     * platform scroll factors into physical pixels here, the same conversion
     * Android's own scrolling widgets apply. Positive vertical means wheel
     * up / stick pushed away, which is also GPUI's sign for scrolling up.
     */
    private fun dispatchGenericMotion(event: MotionEvent): Boolean {
        if (event.actionMasked != MotionEvent.ACTION_SCROLL) {
            // A joystick-source stream that is not ACTION_SCROLL would mean
            // the thumbstick arrives as raw axes instead; log it so that is
            // visible in logcat rather than silently dead. Hover from the
            // laser is pointer-source and stays unlogged.
            if (event.source and InputDevice.SOURCE_JOYSTICK != 0) {
                Log.i(
                    "SonoraIME",
                    "generic motion action=${event.actionMasked} source=${event.source} " +
                        "x=${event.getAxisValue(MotionEvent.AXIS_X)} " +
                        "y=${event.getAxisValue(MotionEvent.AXIS_Y)}",
                )
            }
            return false
        }
        val config = ViewConfiguration.get(context)
        val dx = event.getAxisValue(MotionEvent.AXIS_HSCROLL) *
            config.scaledHorizontalScrollFactor
        val dy = event.getAxisValue(MotionEvent.AXIS_VSCROLL) *
            config.scaledVerticalScrollFactor
        if (dx == 0f && dy == 0f) return true
        nativeScroll(event.x, event.y, dx, dy)
        return true
    }

    // ---- SurfaceHolder.Callback -------------------------------------------
    // These three are the contract that gpui-android/src/surface.rs documents.
    // Rotation calls destroy -> create in that order, and drawing must stop in between.

    override fun surfaceCreated(holder: SurfaceHolder) {
        nativeSurfaceCreated(holder.surface)
    }

    override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {
        // Density is read here, not cached from onCreate: it changes with display size
        // settings and with some foldable states.
        val density = context.resources.displayMetrics.density
        nativeSurfaceChanged(holder.surface, width, height, density)
    }

    override fun surfaceDestroyed(holder: SurfaceHolder) {
        nativeSurfaceDestroyed()
    }

    // ---- insets -----------------------------------------------------------
    // API 30+ reports IME insets separately, which is the only correct way to know how much
    // of the window the keyboard covers. Below 30 there is no IME inset at all.

    override fun onApplyWindowInsets(v: View, insets: WindowInsetsCompat): WindowInsetsCompat {
        val bars = insets.getInsets(
            WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout()
        )
        val ime = insets.getInsets(WindowInsetsCompat.Type.ime())

        systemLeft = bars.left.toFloat()
        systemTop = bars.top.toFloat()
        systemRight = bars.right.toFloat()
        systemBottom = bars.bottom.toFloat()
        imeBottom = ime.bottom.toFloat()

        nativeInsets(systemLeft, systemTop, systemRight, systemBottom, imeBottom)
        return insets
    }

    // ---- geometry ---------------------------------------------------------

    override fun onLayoutChange(
        v: View, left: Int, top: Int, right: Int, bottom: Int,
        oldLeft: Int, oldTop: Int, oldRight: Int, oldBottom: Int,
    ) {
        if (right - left != oldRight - oldLeft || bottom - top != oldBottom - oldTop) {
            surfaceChanged(surfaceView.holder, 0, right - left, bottom - top)
        }
    }

    // ---- queried by Rust --------------------------------------------------

    fun context(): Context = context
    fun filesDir(): String = context.filesDir.absolutePath
    fun cacheDir(): String = context.cacheDir.absolutePath

    fun mediaDescribe(
        title: String?,
        artist: String?,
        album: String?,
        durationMs: Long,
        cover: String?,
    ) {
        SonoraMedia.describe(title, artist, album, durationMs, cover)
    }

    fun mediaPlayback(playing: Boolean, stopped: Boolean, positionMs: Long) {
        SonoraMedia.playback(playing, stopped, positionMs)
    }

    /** The name other devices should see: the user's device name, else the model. */
    fun deviceName(): String {
        val named = try {
            android.provider.Settings.Global.getString(
                context.contentResolver,
                android.provider.Settings.Global.DEVICE_NAME,
            )
        } catch (e: Exception) {
            null
        }
        return named?.takeIf { it.isNotBlank() } ?: android.os.Build.MODEL ?: "Sonora"
    }

    /**
     * Whether this device is a Meta Quest, as Rust reads it: 1 for Quest, 0
     * otherwise. Only there may the window carry alpha, so the panel can
     * show the room behind Sonora; on a phone the same wiring would expose
     * the app behind it, which the transparency setting never promised.
     */
    fun isQuest(): Int = if (isQuestDevice(context)) 1 else 0

    /**
     * Whether the platform can blur what is behind Sonora's window: 1 when
     * Android 12+'s cross-window blur is available and enabled, else 0.
     * Horizon OS may report either way; where it says no, the blur setting
     * stays hidden and a blurred ask degrades to plain transparency.
     */
    fun backgroundBlurSupported(): Int {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S) return 0
        val manager = context.getSystemService(Context.WINDOW_SERVICE) as? WindowManager
        return if (manager?.isCrossWindowBlurEnabled == true) 1 else 0
    }

    /** Asks the compositor to blur behind the window, or stops asking. */
    fun setBackgroundBlur(radius: Int) {
        handler.post {
            val activity = context as? android.app.Activity ?: return@post
            val window = activity.window
            val attributes = window.attributes
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                attributes.blurBehindRadius = radius
            }
            if (radius > 0) {
                window.addFlags(WindowManager.LayoutParams.FLAG_BLUR_BEHIND)
            } else {
                window.clearFlags(WindowManager.LayoutParams.FLAG_BLUR_BEHIND)
            }
            window.attributes = attributes
        }
    }

    fun density(): Float = context.resources.displayMetrics.density
    fun refreshRate(): Float = surfaceView.display?.refreshRate ?: 60f
    /**
     * The system's night mode as Rust reads it: 2 for night, 1 for day, 0
     * when the system does not say. Horizon OS may leave it undefined,
     * which is not the same as day: Rust falls back to dark there, the
     * Quest shell's own look, instead of forcing the light theme.
     */
    fun nightMode(): Int =
        when (context.resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK) {
            Configuration.UI_MODE_NIGHT_YES -> 2
            Configuration.UI_MODE_NIGHT_NO -> 1
            else -> 0
        }

    private fun imeVisible(): Boolean =
        ViewCompat.getRootWindowInsets(textInput)?.isVisible(WindowInsetsCompat.Type.ime()) == true

    private fun showIme(attempt: Int = 4) {
        val imm = context.getSystemService(Context.INPUT_METHOD_SERVICE) as InputMethodManager
        val shown = imm.showSoftInput(textInput, InputMethodManager.SHOW_FORCED)
        Log.i(
            "SonoraIME",
            "showIme attempt=$attempt shown=$shown focused=${textInput.isFocused} active=${imm.isActive(textInput)} visible=${imeVisible()}",
        )
        if (!imeVisible() && attempt > 0) {
            textInput.postDelayed({ showIme(attempt - 1) }, 100)
        }
    }

    /** Seed the hidden editor with GPUI's field state and bring up the IME. */
    fun beginTextInput(text: String, start: Int, end: Int) {
        Log.i("SonoraIME", "beginTextInput len=${text.length} sel=$start..$end")
        val safeStart = start.coerceIn(0, text.length)
        val safeEnd = end.coerceIn(0, text.length)
        updatingText = true
        textInput.setText(text)
        textInput.setSelection(safeStart, safeEnd)
        updatingText = false
        textInput.requestFocus()
        textInput.post { showIme() }
    }

    fun showKeyboard() {
        Log.i("SonoraIME", "showKeyboard focused=${textInput.isFocused}")
        textInput.post {
            if (!nativeSeedTextInput()) {
                updatingText = true
                textInput.setText("")
                textInput.setSelection(0)
                updatingText = false
                textInput.requestFocus()
                showIme()
            }
        }
    }

    fun hideKeyboard() {
        Log.i("SonoraIME", "hideKeyboard")
        val imm = context.getSystemService(Context.INPUT_METHOD_SERVICE) as InputMethodManager
        imm.hideSoftInputFromWindow(textInput.windowToken, 0)
        updatingText = true
        textInput.setText("")
        textInput.setSelection(0)
        updatingText = false
        textInput.clearFocus()
    }

    fun openUrl(url: String) {
        try {
            // Sign-in redirects land on a localhost listener in this process;
            // keep it unfrozen while the browser is foreground.
            SignInService.start(context)
            val intent = Intent(Intent.ACTION_VIEW, Uri.parse(url))
            intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            context.startActivity(intent)
        } catch (e: Exception) {
            Log.w("SonoraBridge", "openUrl failed: $e")
        }
    }

    /** Returns from the browser after a sign-in redirect: front the existing task. */
    fun bringToFront() {
        try {
            SignInService.stop(context)
            val intent = Intent(context, MainActivity::class.java)
            intent.addFlags(
                Intent.FLAG_ACTIVITY_NEW_TASK or
                    Intent.FLAG_ACTIVITY_CLEAR_TOP or
                    Intent.FLAG_ACTIVITY_SINGLE_TOP
            )
            context.startActivity(intent)
        } catch (e: Exception) {
            Log.w("SonoraBridge", "bringToFront failed: $e")
        }
    }

    // ---- sign-in WebView (the `webview` crate's Android backend) ---------

    fun webViewOpen(
        url: String,
        title: String,
        script: String?,
        style: String?,
        shown: Boolean,
        clear: Boolean,
    ): Boolean = SonoraWebView.open(context, url, title, script, style, shown, clear)

    fun webViewClosed(): Boolean = SonoraWebView.isClosed()

    fun webViewHost(): String? = SonoraWebView.host()

    fun webViewCookies(url: String): String? = SonoraWebView.cookies(url)

    fun webViewLoad(url: String) = SonoraWebView.load(url)

    fun webViewRun(script: String) = SonoraWebView.run(script)

    fun webViewClose() = SonoraWebView.close()

    // ---- SAF file prompts (GPUI prompt_for_paths) ------------------------

    fun filePromptStart(mode: Int, multiple: Boolean, name: String?): Boolean =
        SonoraFiles.start(context as? android.app.Activity, mode, multiple, name)

    fun filePromptTake(): String? = SonoraFiles.take()

    fun filePromptResult(request: Int, code: Int, data: Intent?): Boolean {
        val activity = context as? android.app.Activity ?: return false
        return SonoraFiles.onResult(activity, request, code, data)
    }

    fun mediaPermissionResult(request: Int, grants: IntArray): Boolean =
        SonoraFiles.onPermission(request, grants)

    /** Device music paths from MediaStore, newline-joined; "" without permission. */
    fun mediaAudioPaths(): String = SonoraFiles.mediaPaths(context as? android.app.Activity)

    fun setClipboard(text: String) {
        try {
            val clipboard =
                context.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
            clipboard.setPrimaryClip(ClipData.newPlainText("Sonora", text))
        } catch (e: Exception) {
            Log.w("SonoraBridge", "setClipboard failed: $e")
        }
    }

    fun moveTaskToBack() {
        (context as? android.app.Activity)?.moveTaskToBack(true)
    }

    fun finishActivity() {
        (context as? android.app.Activity)?.finish()
    }

    // ---- native declarations ---------------------------------------------
    // Signatures must match the JNI exports in gpui-android/src/lib.rs exactly.

    private external fun nativeSurfaceCreated(surface: Surface)
    private external fun nativeSurfaceChanged(surface: Surface, width: Int, height: Int, density: Float)
    private external fun nativeSurfaceDestroyed()
    private external fun nativeInsets(l: Float, t: Float, r: Float, b: Float, ime: Float)
    /** Answers whether a drag listener claimed the touch at its start. */
    private external fun nativeTouch(id: Long, phase: Int, x: Float, y: Float, force: Float): Boolean
    private external fun nativeRightClick(x: Float, y: Float)
    private external fun nativeScroll(x: Float, y: Float, dx: Float, dy: Float)
    private external fun nativeSeedTextInput(): Boolean
    private external fun nativeTextChanged(text: String, start: Int, end: Int)
    private external fun nativeKey(key: Int)
    private external fun nativeDrainMainThread()
    private external fun nativeFrame()

    companion object {
        /**
         * Quest detection from the build identity and system features.
         * Horizon OS reports an Oculus/Meta brand and a Quest model; the
         * hand-tracking and VR head-tracking features back that up on units
         * whose build strings differ. Any one signal is enough, and no
         * phone carries any of them.
         */
        fun isQuestDevice(context: Context): Boolean {
            val identity = listOf(Build.MANUFACTURER, Build.BRAND, Build.MODEL, Build.DEVICE)
                .joinToString(" ")
                .lowercase()
            if ("oculus" in identity || "quest" in identity) return true
            val features = context.packageManager
            return features.hasSystemFeature("oculus.software.handtracking") ||
                features.hasSystemFeature("android.hardware.vr.headtracking")
        }

        private const val LONG_PRESS_MS = 450L
        private const val LONG_PRESS_SLOP_PX = 48f

        init {
            System.loadLibrary("gpui_android")
        }
    }
}
