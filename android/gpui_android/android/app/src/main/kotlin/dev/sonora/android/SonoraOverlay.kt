package dev.sonora.android

import android.animation.ValueAnimator
import android.content.Context
import android.graphics.Bitmap
import android.graphics.Color
import android.graphics.Outline
import android.graphics.PixelFormat
import android.graphics.drawable.GradientDrawable
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import android.text.TextUtils
import android.util.Log
import android.view.Gravity
import android.view.View
import android.view.ViewOutlineProvider
import android.view.WindowManager
import android.view.animation.DecelerateInterpolator
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.TextView

/**
 * A display-only now-playing pill floating over other apps, Dynamic Island style:
 * a small cover-only capsule at the top center that widens to show the title and
 * artist for a few seconds when the track changes, then shrinks back.
 *
 * This is a spike for one question: does a `TYPE_APPLICATION_OVERLAY` window show
 * while Virtual Desktop or an immersive app owns the Quest display, and does the
 * top-center placement sit well in the field of view? It takes no input
 * ([WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE]), so it can never steal a
 * laser click from whatever is underneath.
 *
 * Quest only for now. The same pill is meant to be reusable on a phone (shown
 * briefly on track change over the status area), but the phone behavior is a
 * later decision, so non-Quest devices never add the window. Drawing over other
 * apps needs the SYSTEM_ALERT_WINDOW app-op, granted once over adb
 * (`appops set --uid dev.sonora.android SYSTEM_ALERT_WINDOW allow`); without it
 * this quietly does nothing.
 *
 * State arrives from [SonoraMedia], which already holds the title, artist, cover
 * and playback state Rust publishes for the notification. The pill shows whenever
 * a track exists, including over Sonora's own panel: for the spike, seeing it at
 * all matters more than hiding it from ourselves.
 */
object SonoraOverlay {
    private const val TAG = "SonoraOverlay"

    /** How long the pill stays widened after a track change. */
    private const val EXPANDED_MS = 4_500L

    private val handler = Handler(Looper.getMainLooper())

    private var windowManager: WindowManager? = null
    private var root: LinearLayout? = null
    private var params: WindowManager.LayoutParams? = null
    private var coverView: ImageView? = null
    private var titleView: TextView? = null
    private var artistView: TextView? = null
    private var animator: ValueAnimator? = null
    private var loggedNoPermission = false

    private var trackKey: String? = null
    private var title: String? = null
    private var artist: String? = null
    private var artwork: Bitmap? = null
    private var hasTrack = false

    private val collapse = Runnable { setExpanded(false) }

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
            refresh(context.applicationContext)
            if (changed && hasTrack) expandBriefly()
        }
    }

    /** Playback moved without a track change. Called from [SonoraMedia]. */
    fun onPlayback(context: Context, stopped: Boolean) {
        handler.post {
            if (stopped) {
                hasTrack = false
                trackKey = null
            }
            refresh(context.applicationContext)
        }
    }

    private fun refresh(context: Context) {
        if (!hasTrack || !SonoraBridge.isQuestDevice(context)) {
            hide()
            return
        }
        if (!Settings.canDrawOverlays(context)) {
            if (!loggedNoPermission) {
                loggedNoPermission = true
                Log.i(TAG, "overlay permission not granted; pill stays hidden")
            }
            hide()
            return
        }
        loggedNoPermission = false
        ensureView(context)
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

    private fun expandBriefly() {
        setExpanded(true)
        handler.removeCallbacks(collapse)
        handler.postDelayed(collapse, EXPANDED_MS)
    }

    private fun setExpanded(expanded: Boolean) {
        val view = root ?: return
        val layout = params ?: return
        val manager = windowManager ?: return
        val density = view.resources.displayMetrics.density
        val target = ((if (expanded) EXPANDED_WIDTH_DP else COLLAPSED_WIDTH_DP) * density).toInt()
        if (layout.width == target) return
        animator?.cancel()
        animator = ValueAnimator.ofInt(layout.width, target).apply {
            duration = 380L
            interpolator = DecelerateInterpolator()
            addUpdateListener { animation ->
                layout.width = animation.animatedValue as Int
                try {
                    manager.updateViewLayout(view, layout)
                } catch (error: Exception) {
                    Log.w(TAG, "cannot resize the overlay pill", error)
                }
            }
            start()
        }
    }

    private fun hide() {
        handler.removeCallbacks(collapse)
        animator?.cancel()
        animator = null
        val view = root ?: return
        try {
            windowManager?.removeView(view)
        } catch (error: Exception) {
            Log.w(TAG, "cannot remove the overlay pill", error)
        }
        root = null
        params = null
        coverView = null
        titleView = null
        artistView = null
    }

    private fun ensureView(context: Context) {
        if (root != null) return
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
            // Fixed text width: the window itself animates between the collapsed
            // and expanded widths and clips the text while it travels.
            addView(textBox, LinearLayout.LayoutParams(dp(268), LinearLayout.LayoutParams.WRAP_CONTENT))
        }

        val layout = WindowManager.LayoutParams(
            dp(COLLAPSED_WIDTH_DP),
            dp(56),
            WindowManager.LayoutParams.TYPE_APPLICATION_OVERLAY,
            WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE or
                WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE or
                WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN,
            PixelFormat.TRANSLUCENT,
        ).apply {
            gravity = Gravity.TOP or Gravity.CENTER_HORIZONTAL
            y = dp(28)
        }

        val manager = context.getSystemService(WindowManager::class.java)
        try {
            manager.addView(pill, layout)
        } catch (error: Exception) {
            Log.w(TAG, "cannot add the overlay pill", error)
            return
        }
        Log.i(TAG, "overlay pill added")
        windowManager = manager
        root = pill
        params = layout
        coverView = cover
        titleView = titleText
        artistView = artistText
    }

    private const val COLLAPSED_WIDTH_DP = 56
    private const val EXPANDED_WIDTH_DP = 340
}
