package dev.sonora.android

import android.Manifest
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.graphics.Color
import android.graphics.PixelFormat
import android.os.Build
import android.os.Bundle
import android.os.SystemClock
import android.view.SurfaceView
import android.view.inputmethod.EditorInfo
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.OnBackPressedCallback

/**
 * The entire Android shell: one Activity, one SurfaceView, one bridge.
 *
 * Everything visual is drawn by GPUI into the SurfaceView. There is no View hierarchy beyond
 * this — no Toolbar, no BottomNavigationView, no Compose. That is the point of the port: the
 * UI is Sonora's, not Android's.
 *
 * Lifecycle callbacks are forwarded to Rust because the GPUI fork models mobile lifecycle
 * explicitly (`AppLifecyclePhase`), and getting these wrong is how you end up with audio that
 * keeps playing after the user leaves, or a surface that is presented to after destruction.
 */
class MainActivity : ComponentActivity() {

    private lateinit var surfaceView: SurfaceView
    private lateinit var bridge: SonoraBridge
    private var backCallback: OnBackPressedCallback? = null
    private var lastBackAt = 0L
    private var backToast: Toast? = null

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        current = java.lang.ref.WeakReference(this)

        SonoraMedia.configure(this)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) !=
            PackageManager.PERMISSION_GRANTED
        ) {
            requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS), 1)
        }

        surfaceView = SurfaceView(this)
        // A translucent format keeps the layer's alpha instead of stamping
        // it opaque, so what is behind Sonora can show through when the
        // window transparency or window blur setting thins its background.
        // Rust keeps the swapchain opaque unless one of those asks, so the
        // format alone changes nothing on a phone.
        surfaceView.holder.setFormat(PixelFormat.TRANSLUCENT)
        // Sonora draws everything into the SurfaceView. Android's IME can only talk to a real
        // text editor, so a 1x1 transparent EditText sits on top and relays its text back to
        // GPUI's focused input handler.
        val textInput = EditText(this).apply {
            alpha = 0f
            isCursorVisible = false
            isSingleLine = true
            isFocusable = true
            isFocusableInTouchMode = true
            setTextColor(Color.TRANSPARENT)
            setBackgroundColor(Color.TRANSPARENT)
            inputType = android.text.InputType.TYPE_CLASS_TEXT or
                android.text.InputType.TYPE_TEXT_FLAG_CAP_SENTENCES
            imeOptions = EditorInfo.IME_ACTION_SEARCH or EditorInfo.IME_FLAG_NO_EXTRACT_UI
            importantForAutofill = android.view.View.IMPORTANT_FOR_AUTOFILL_NO
        }
        val root = FrameLayout(this)
        root.addView(surfaceView, FrameLayout.LayoutParams(
            FrameLayout.LayoutParams.MATCH_PARENT,
            FrameLayout.LayoutParams.MATCH_PARENT,
        ))
        root.addView(textInput, FrameLayout.LayoutParams(1, 1))
        setContentView(root)

        bridge = SonoraBridge(this, surfaceView, textInput)
        bridge.attach()

        // Hands the JavaVM and this Activity to Rust exactly once. Everything after this can
        // call back into Kotlin without looking up classes again.
        nativeInit(bridge, this)
        nativeOnLifecycle(NativePhase.FOREGROUND.ordinal)

        // System back goes to the app first (sheet, fullscreen, page), and only
        // at the root does it leave, on a second press. See registerBackCallback.
        registerBackCallback()
    }

    @Deprecated("SAF picker result; forwarded to the bridge")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: android.content.Intent?) {
        @Suppress("DEPRECATION")
        super.onActivityResult(requestCode, resultCode, data)
        bridge.filePromptResult(requestCode, resultCode, data)
    }

    override fun onRequestPermissionsResult(
        requestCode: Int,
        permissions: Array<String>,
        grantResults: IntArray,
    ) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        bridge.mediaPermissionResult(requestCode, grantResults)
    }

    /**
     * Back is the app's first: Rust closes an open sheet or menu, leaves the
     * fullscreen player, or steps one page back, in that order. Only at the
     * root, where nothing claims it, does back leave — and then it takes two
     * presses: the first only says so, a second inside [BACK_EXIT_WINDOW_MS]
     * finishes. The keyboard still takes the first back for itself, as Android
     * routes that through the IME before it reaches this dispatcher.
     */
    private fun registerBackCallback() {
        val callback = object : OnBackPressedCallback(true) {
            override fun handleOnBackPressed() {
                if (nativeOnBack()) {
                    lastBackAt = 0L
                    backToast?.cancel()
                    return
                }
                val now = SystemClock.elapsedRealtime()
                if (now - lastBackAt <= BACK_EXIT_WINDOW_MS) {
                    backToast?.cancel()
                    finish()
                    return
                }
                lastBackAt = now
                backToast?.cancel()
                backToast = Toast.makeText(
                    this@MainActivity,
                    "もう一度押すと終了します",
                    Toast.LENGTH_SHORT,
                ).also { it.show() }
            }
        }
        backCallback = callback
        onBackPressedDispatcher.addCallback(this, callback)
    }

    /**
     * Kept for the Rust side's `set_back_enabled`, which has no caller today. Back is
     * always the two-press exit above, so there is nothing to flip.
     */
    fun setBackEnabled(enabled: Boolean) {
    }

    // ---- lifecycle -> AppLifecyclePhase -----------------------------------

    override fun onStart() {
        super.onStart()
        nativeOnLifecycle(NativePhase.FOREGROUND.ordinal)
    }

    override fun onResume() {
        super.onResume()
        // Back in the app: the sign-in wait (if any) is over.
        SignInService.stop(this)
        nativeOnLifecycle(NativePhase.ACTIVE.ordinal)
    }

    override fun onPause() {
        // Pause playback-adjacent rendering, but do not stop audio: Android keeps AAudio
        // running and we measured it surviving a 120s screen-off at full rate.
        nativeOnLifecycle(NativePhase.INACTIVE.ordinal)
        super.onPause()
    }

    override fun onStop() {
        // Keep the process unfrozen while backgrounded: Spotify Connect commands arrive
        // over the Dealer socket, and a frozen process never answers them, which made
        // transfers to this device fail intermittently. Stopped again in onResume.
        SignInService.start(this)
        nativeOnLifecycle(NativePhase.BACKGROUND.ordinal)
        super.onStop()
    }

    override fun onDestroy() {
        // Distinguish a real teardown from a configuration change. With configChanges set in
        // the manifest the latter should not happen, but a theme change or a locale change can
        // still recreate us. A quick close-and-reopen can also create the next Activity before
        // this one is destroyed; in that case the live application belongs to the new Activity
        // and must not be shut down from here.
        val previous = current?.get()
        // Swiping Sonora out of recents destroys this Activity without finishing it.
        // While a track is playing, the foreground media service (stopWithTask=false)
        // keeps the process, so the native application must stay up with it: shutting
        // it down here is what stopped the music. Reopening creates a new Activity
        // whose nativeInit reuses the live application and adopts the new surface.
        // An explicit finish (the two-press back exit) and a swipe while paused
        // still tear everything down.
        val keepPlaying = !isFinishing && !isChangingConfigurations &&
            previous === this && SonoraMedia.shouldStayForeground()
        val shuttingDown = !isChangingConfigurations && previous === this && !keepPlaying
        if (previous === this) current = null
        if (keepPlaying) {
            nativeOnLifecycle(NativePhase.BACKGROUND.ordinal)
        } else if (shuttingDown) {
            nativeOnLifecycle(NativePhase.DISCONNECTED.ordinal)
            nativeShutdown()
        }
        super.onDestroy()
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        // Density and night mode can change without a surface change; Rust re-reads both.
        nativeOnConfigurationChanged(
            bridge.density(),
            bridge.nightMode(),
            bridge.refreshRate(),
        )
    }

    override fun onTrimMemory(level: Int) {
        super.onTrimMemory(level)
        // GPUI frees idle offscreen targets on request; at CRITICAL Android may kill us next.
        nativeOnTrimMemory(level)
    }

    // ---- native declarations ---------------------------------------------
    // Order matters: NativePhase ordinals are the contract with gpui-android/src/lifecycle.rs.

    private external fun nativeInit(bridge: SonoraBridge, context: android.content.Context)
    private external fun nativeOnLifecycle(phase: Int)
    private external fun nativeOnTrimMemory(level: Int)
    private external fun nativeOnConfigurationChanged(density: Float, night: Int, refresh: Float)
    private external fun nativeShutdown()

    /** Asks Rust to take a back press; true when it did, false at the root. */
    private external fun nativeOnBack(): Boolean

    /** Mirrors `AppLifecyclePhase` in the GPUI fork. Keep the order in sync. */
    enum class NativePhase {
        ACTIVE,
        INACTIVE,
        BACKGROUND,
        FOREGROUND,
        DISCONNECTED,
    }

    companion object {
        /** The Activity that currently owns the process-wide GPUI application. */
        private var current: java.lang.ref.WeakReference<MainActivity>? = null

        /** How soon a second back press has to follow the first to leave. */
        private const val BACK_EXIT_WINDOW_MS = 2_000L
    }
}
