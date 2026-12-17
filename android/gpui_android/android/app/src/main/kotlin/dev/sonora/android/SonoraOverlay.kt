package dev.sonora.android

import android.content.Context
import android.graphics.Bitmap
import android.hardware.display.DisplayManager
import android.os.Build
import android.view.Display
import android.graphics.Color
import android.graphics.Outline
import android.graphics.PixelFormat
import android.graphics.drawable.GradientDrawable
import android.os.Handler
import android.os.Looper
import android.text.TextUtils
import android.util.Log
import android.view.Gravity
import android.view.View
import android.view.ViewOutlineProvider
import android.view.WindowManager
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.TextView

/**
 * A display-only now-playing pill floating over other apps, Dynamic Island style:
 * it appears at the top center showing the cover, title and artist for a few
 * seconds when the track changes, then removes itself.
 *
 * The window is a `TYPE_ACCESSIBILITY_OVERLAY` hosted by
 * [SonoraOverlayService]. The plain `TYPE_APPLICATION_OVERLAY` route took
 * Horizon OS's single input focus away from the immersive app underneath on
 * device, even with FLAG_NOT_FOCUSABLE and FLAG_NOT_TOUCHABLE set: the app
 * kept rendering but no controller input reached it. An accessibility
 * overlay is the remaining public window type meant to float over other apps
 * without being an input target; whether Quest's shell honors that is what
 * this spike measures. There is deliberately no SYSTEM_ALERT_WINDOW
 * fallback, so the pill can never fall back to the focus-stealing window.
 *
 * Until that is confirmed on device the window still exists only briefly
 * around a track change and always removes itself on a timer, which bounds
 * any focus loss to those few seconds and guarantees recovery without adb.
 * The first track described after process start never shows it, so launching
 * Sonora cannot pop it up. If the accessibility service is not enabled,
 * this quietly does nothing.
 *
 * Quest only for now. The same pill is meant to be reusable on a phone (shown
 * briefly on track change over the status area), but the phone behavior is a
 * later decision, so non-Quest devices never add the window.
 *
 * State arrives from [SonoraMedia], which already holds the title, artist, cover
 * and playback state Rust publishes for the notification.
 */
object SonoraOverlay {
    private const val TAG = "SonoraOverlay"

    /**
     * How long the pill stays up after a track change before removing itself.
     * Diagnostic build: 30s instead of 4.5s so the window can be caught in
     * dumpsys while it is up; restore 4_500L once visibility is settled.
     */
    private const val SHOW_MS = 30_000L

    private val handler = Handler(Looper.getMainLooper())

    private var windowManager: WindowManager? = null
    private var root: LinearLayout? = null
    private var coverView: ImageView? = null
    private var titleView: TextView? = null
    private var artistView: TextView? = null
    private var service: SonoraOverlayService? = null
    private var loggedNoService = false

    private var trackKey: String? = null
    private var title: String? = null
    private var artist: String? = null
    private var artwork: Bitmap? = null
    private var hasTrack = false

    /** The first track after process start is the state sync, not a change. */
    private var seenFirstTrack = false

    private val autoHide = Runnable { hide() }

    /** The accessibility service connected; it can now host the pill window. */
    fun attachService(service: SonoraOverlayService) {
        handler.post {
            this.service = service
            loggedNoService = false
        }
    }

    /** The accessibility service went away; the pill window goes with it. */
    fun detachService(service: SonoraOverlayService) {
        handler.post {
            if (this.service === service) {
                this.service = null
                hide()
            }
        }
    }

    /** The track on show changed (or was re-described). Called from [SonoraMedia]. */
    fun onTrack(
        context: Context,
        title: String?,
        artist: String?,
        artwork: Bitmap?,
        stopped: Boolean,
    ) {
        handler.post {
            val key = if (stopped || title == null) null else "$title\n${artist ?: ""}"
            val changed = key != trackKey
            trackKey = key
            this.title = title
            this.artist = artist
            this.artwork = artwork
            hasTrack = key != null
            if (!hasTrack) {
                hide()
            } else if (changed && seenFirstTrack) {
                showBriefly(context.applicationContext)
            } else if (root != null) {
                // Already up (artwork arriving late for the same track): refresh
                // the contents without extending the auto-hide deadline.
                refresh(context.applicationContext)
            }
            if (hasTrack) seenFirstTrack = true
        }
    }

    /** Playback moved without a track change. Called from [SonoraMedia]. */
    fun onPlayback(context: Context, stopped: Boolean) {
        handler.post {
            if (stopped) {
                hasTrack = false
                trackKey = null
                hide()
            }
        }
    }

    /** Put the pill up and arm the timer that always takes it back down. */
    private fun showBriefly(context: Context) {
        refresh(context)
        if (root == null) return
        handler.removeCallbacks(autoHide)
        handler.postDelayed(autoHide, SHOW_MS)
    }

    private fun refresh(context: Context) {
        if (!hasTrack || !SonoraBridge.isQuestDevice(context)) {
            hide()
            return
        }
        val host = service
        if (host == null) {
            if (!loggedNoService) {
                loggedNoService = true
                Log.i(TAG, "accessibility overlay service not enabled; pill stays hidden")
            }
            hide()
            return
        }
        loggedNoService = false
        ensureView(host)
        titleView?.text = title ?: ""
        artistView?.text = artist ?: ""
        artistView?.visibility = if (artist.isNullOrBlank()) View.GONE else View.VISIBLE
        val cover = coverView ?: return
        if (artwork != null) {
            cover.setImageBitmap(artwork)
        } else {
            cover.setImageDrawable(null)
        }
    }

    private fun hide() {
        handler.removeCallbacks(autoHide)
        val view = root ?: return
        try {
            windowManager?.removeView(view)
        } catch (error: Exception) {
            Log.w(TAG, "cannot remove the overlay pill", error)
        }
        root = null
        coverView = null
        titleView = null
        artistView = null
    }

    private fun ensureView(serviceContext: Context) {
        if (root != null) return
        // Diagnostic build: build and add the pill through a
        // DEFAULT_DISPLAY context (see defaultDisplayContext).
        val context = defaultDisplayContext(serviceContext)
        val density = context.resources.displayMetrics.density
        fun dp(value: Int): Int = (value * density).toInt()

        val cover = ImageView(context).apply {
            scaleType = ImageView.ScaleType.CENTER_CROP
            background = GradientDrawable().apply {
                cornerRadius = dp(10).toFloat()
                setColor(Color.rgb(0x2A, 0x2A, 0x30))
            }
            clipToOutline = true
            outlineProvider = object : ViewOutlineProvider() {
                override fun getOutline(view: View, outline: Outline) {
                    outline.setRoundRect(0, 0, view.width, view.height, dp(10).toFloat())
                }
            }
        }
        val titleText = TextView(context).apply {
            setTextColor(Color.WHITE)
            textSize = 15f
            maxLines = 1
            ellipsize = TextUtils.TruncateAt.END
            typeface = android.graphics.Typeface.DEFAULT_BOLD
        }
        val artistText = TextView(context).apply {
            setTextColor(Color.rgb(0xB8, 0xB8, 0xC0))
            textSize = 12.5f
            maxLines = 1
            ellipsize = TextUtils.TruncateAt.END
        }
        val textBox = LinearLayout(context).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(dp(10), 0, dp(6), 0)
            addView(titleText)
            addView(artistText)
        }
        val pill = LinearLayout(context).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            clipChildren = true
            setPadding(dp(8), dp(8), dp(8), dp(8))
            background = GradientDrawable().apply {
                cornerRadius = dp(28).toFloat()
                setColor(Color.argb(0xE6, 0x12, 0x12, 0x16))
                setStroke(dp(1), Color.argb(0x33, 0xFF, 0xFF, 0xFF))
            }
            addView(cover, LinearLayout.LayoutParams(dp(40), dp(40)))
            // Fixed text width inside the fixed-width pill.
            addView(textBox, LinearLayout.LayoutParams(dp(268), LinearLayout.LayoutParams.WRAP_CONTENT))
        }

        // Diagnostic build: mirror the Android CTS AccessibilityOverlayTest
        // shape (FLAG_LAYOUT_INSET_DECOR, a window title, explicit alpha) and
        // add through a DEFAULT_DISPLAY context, logging where the window
        // actually lands. On device the pill logged as added but was never
        // seen in VD or Home, so which display Horizon OS puts it on (if
        // any) is the open question.
        val layout = WindowManager.LayoutParams(
            dp(PILL_WIDTH_DP),
            dp(56),
            WindowManager.LayoutParams.TYPE_ACCESSIBILITY_OVERLAY,
            WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE or
                WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE or
                WindowManager.LayoutParams.FLAG_NOT_TOUCH_MODAL or
                WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN or
                WindowManager.LayoutParams.FLAG_LAYOUT_INSET_DECOR,
            PixelFormat.TRANSLUCENT,
        ).apply {
            gravity = Gravity.TOP or Gravity.CENTER_HORIZONTAL
            y = dp(28)
            alpha = 1.0f
            setTitle("SonoraOverlayPill")
        }

        val manager = context.getSystemService(WindowManager::class.java)
        logDiagnostic {
            "overlay pill adding: serviceDisplay=${displayIdOf(serviceContext)} " +
                "hostDisplay=${displayIdOf(context)} density=$density " +
                "width=${layout.width} height=${layout.height} " +
                "gravity=${layout.gravity} x=${layout.x} y=${layout.y} " +
                "flags=${layout.flags} type=${layout.type} alpha=${layout.alpha}"
        }
        try {
            manager.addView(pill, layout)
        } catch (error: Exception) {
            Log.w(TAG, "cannot add the overlay pill", error)
            return
        }
        logDiagnostic {
            "overlay pill added: token=${pill.windowToken} " +
                "attached=${pill.isAttachedToWindow} visibility=${pill.visibility} " +
                "size=${pill.width}x${pill.height}"
        }
        pill.post {
            logDiagnostic {
                "overlay pill post: token=${pill.windowToken} " +
                    "attached=${pill.isAttachedToWindow} visibility=${pill.visibility} " +
                    "size=${pill.width}x${pill.height} shown=${pill.isShown}"
            }
        }
        windowManager = manager
        root = pill
        coverView = cover
        titleView = titleText
        artistView = artistText
    }

    /**
     * A context bound to [Display.DEFAULT_DISPLAY], so the pill window is
     * added to the default display rather than whatever display the service
     * context happens to carry. Falls back to [context] (with a log) when
     * the default display cannot be resolved.
     */
    private fun defaultDisplayContext(context: Context): Context {
        val display = try {
            context.getSystemService(DisplayManager::class.java)
                ?.getDisplay(Display.DEFAULT_DISPLAY)
        } catch (error: Exception) {
            Log.w(TAG, "cannot resolve default display; using service context", error)
            null
        }
        if (display == null) {
            Log.i(TAG, "no default display; using service context for the pill")
            return context
        }
        logDiagnostic { "default display id=${display.displayId} name=${display.name}" }
        return try {
            context.createDisplayContext(display)
        } catch (error: Exception) {
            Log.w(TAG, "createDisplayContext failed; using service context", error)
            context
        }
    }

    /**
     * The display [context] is bound to, or -1 when it has none. A service
     * context is not associated with a display, and asking it for one
     * throws [UnsupportedOperationException] on device, so this never
     * propagates: diagnostics must not crash playback.
     */
    private fun displayIdOf(context: Context): Int =
        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                context.display?.displayId ?: -1
            } else {
                @Suppress("DEPRECATION")
                context.getSystemService(WindowManager::class.java)
                    ?.defaultDisplay?.displayId ?: -1
            }
        } catch (error: Exception) {
            Log.i(TAG, "context has no display (${error.javaClass.simpleName}); logging -1")
            -1
        }

    /** Diagnostic logging that can never take the app down with it. */
    private fun logDiagnostic(message: () -> String) {
        try {
            Log.i(TAG, message())
        } catch (error: Exception) {
            Log.w(TAG, "diagnostic log failed", error)
        }
    }

    private const val PILL_WIDTH_DP = 340
}
