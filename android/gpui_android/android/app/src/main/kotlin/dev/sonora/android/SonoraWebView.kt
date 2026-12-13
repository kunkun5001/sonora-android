package dev.sonora.android

import android.annotation.SuppressLint
import android.app.Activity
import android.content.Context
import android.content.Intent
import android.graphics.Color
import android.net.Uri
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.util.Log
import android.view.Gravity
import android.view.ViewGroup
import android.webkit.CookieManager
import android.webkit.WebChromeClient
import android.webkit.WebResourceRequest
import android.webkit.WebSettings
import android.webkit.WebStorage
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.Button
import android.widget.LinearLayout
import android.widget.TextView
import androidx.activity.ComponentActivity
import androidx.activity.OnBackPressedCallback

/**
 * The Android side of the `webview` crate: one WebView window at a time.
 *
 * A shown window is [WebViewActivity]; a scripted one is an offscreen WebView that only
 * runs its script and leaves the answer in a cookie. Rust polls [closed], [host] and
 * [cookies] a few times a second, so those read volatile state the WebViewClient keeps
 * current rather than touching the WebView itself.
 *
 * CookieManager is a single store for the whole app, so a sign-in clears it before the
 * page loads: the desktop backends get a throwaway store per window, and without the
 * clear a previous session's proof cookies would end the sign-in before it starts.
 */
object SonoraWebView {

    /**
     * Google refuses sign-in from a WebView whose agent carries the `; wv` marker
     * ("this browser or app may not be secure"), so present as Chrome on Android.
     * The agent a provider asks for names the desktop engine it was tuned against
     * (WebKit), which would mismatch the Chromium engine actually running here,
     * so it is ignored on Android.
     */
    private const val AGENT =
        "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 " +
            "(KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36"

    private val handler = Handler(Looper.getMainLooper())

    @Volatile
    private var closed = true

    @Volatile
    private var host: String? = null

    @Volatile
    private var shown = false

    /** A sign-in window hands its cookies over only once the user taps 完了, after
     * picking the account/channel: proof cookies land before that choice is made,
     * so closing on their arrival would capture the wrong account. */
    @Volatile
    private var signIn = false

    @Volatile
    private var completed = false

    private var activity: WebViewActivity? = null
    private var offscreen: WebView? = null
    private var script: String? = null
    private var style: String? = null

    /**
     * Opens the window. Returns false when a shown window is already up and this one is
     * scripted: the sign-in the user is looking at wins, and the scripted caller (a
     * proof-of-origin token) has a fallback for going without.
     */
    fun open(
        context: Context,
        url: String,
        title: String,
        script: String?,
        style: String?,
        shown: Boolean,
        clear: Boolean,
    ): Boolean {
        if (!closed && this.shown && !shown) return false
        // Mark open before the Activity exists so Rust's first poll does not read the
        // previous window's closed state and cancel the sign-in at once.
        closed = false
        host = null
        this.shown = shown
        this.signIn = clear
        this.completed = false
        this.script = script
        this.style = style
        handler.post {
            closeLocked()
            closed = false
            if (clear) {
                CookieManager.getInstance().removeAllCookies(null)
                CookieManager.getInstance().flush()
                WebStorage.getInstance().deleteAllData()
            }
            if (shown) {
                val intent = Intent(context, WebViewActivity::class.java)
                intent.putExtra("url", url)
                intent.putExtra("title", title)
                intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                try {
                    context.startActivity(intent)
                } catch (e: Exception) {
                    Log.w("SonoraWebView", "cannot open sign-in window: $e")
                    closed = true
                }
            } else {
                val view = makeWebView(context.applicationContext)
                offscreen = view
                view.loadUrl(url)
            }
        }
        return true
    }

    fun isClosed(): Boolean = closed

    fun host(): String? = host

    /** The Cookie header the store would send to [url], or null when it holds none.
     * A sign-in window answers only after 完了, and only once per tap, so a tap made
     * before the session is ready does not end the sign-in. */
    fun cookies(url: String): String? {
        if (signIn && shown && !completed) return null
        completed = false
        return try {
            CookieManager.getInstance().getCookie(url)
        } catch (e: Exception) {
            Log.w("SonoraWebView", "getCookie failed: $e")
            null
        }
    }

    /** The 完了 button: capture the cookies as they stand now. */
    internal fun complete() {
        completed = true
    }

    fun load(url: String) {
        handler.post { current()?.loadUrl(url) }
    }

    fun run(script: String) {
        handler.post { current()?.evaluateJavascript(script, null) }
    }

    fun close() {
        handler.post { closeLocked() }
    }

    private fun current(): WebView? = activity?.webView ?: offscreen

    /** UI thread only. */
    private fun closeLocked() {
        activity?.let {
            activity = null
            it.finish()
        }
        offscreen?.let {
            offscreen = null
            it.stopLoading()
            it.destroy()
        }
        closed = true
        host = null
    }

    internal fun attach(activity: WebViewActivity) {
        this.activity = activity
    }

    internal fun detach(activity: WebViewActivity) {
        if (this.activity === activity) {
            this.activity = null
            // The user backed out of the window: that is the cancel signal Rust polls for.
            closed = true
            host = null
        }
    }

    @SuppressLint("SetJavaScriptEnabled")
    internal fun makeWebView(context: Context): WebView {
        val view = WebView(context)
        view.settings.apply {
            javaScriptEnabled = true
            domStorageEnabled = true
            databaseEnabled = true
            userAgentString = AGENT
            loadWithOverviewMode = true
            useWideViewPort = true
            setSupportMultipleWindows(true)
            javaScriptCanOpenWindowsAutomatically = true
            mediaPlaybackRequiresUserGesture = false
            cacheMode = WebSettings.LOAD_DEFAULT
        }
        CookieManager.getInstance().setAcceptCookie(true)
        CookieManager.getInstance().setAcceptThirdPartyCookies(view, true)
        view.webViewClient = object : WebViewClient() {
            override fun onPageStarted(view: WebView, url: String?, favicon: android.graphics.Bitmap?) {
                host = url?.let { Uri.parse(it).host }
                // Before the page's own scripts get far: the scripted windows and the
                // style overlay both expect to be in place early.
                script?.let { view.evaluateJavascript(it, null) }
                style?.let { view.evaluateJavascript(it, null) }
            }

            override fun onPageFinished(view: WebView, url: String?) {
                host = url?.let { Uri.parse(it).host }
                CookieManager.getInstance().flush()
            }

            override fun shouldOverrideUrlLoading(
                view: WebView,
                request: WebResourceRequest,
            ): Boolean {
                val scheme = request.url.scheme
                if (scheme == "http" || scheme == "https") return false
                // intent:// and app links have nowhere to go inside a sign-in window;
                // swallowing them keeps the flow on the page.
                Log.i("SonoraWebView", "swallowing $scheme link in sign-in window")
                return true
            }
        }
        view.webChromeClient = object : WebChromeClient() {
            override fun onCreateWindow(
                view: WebView,
                isDialog: Boolean,
                isUserGesture: Boolean,
                resultMsg: android.os.Message?,
            ): Boolean {
                // Account providers sometimes finish in a popup; keep it in this window
                // so its cookies land in the same store Rust reads.
                val transport = resultMsg?.obj as? WebView.WebViewTransport ?: return false
                transport.webView = view
                resultMsg.sendToTarget()
                return true
            }
        }
        return view
    }
}

/** The shown sign-in window: a header with the title and a close button over the page. */
class WebViewActivity : ComponentActivity() {

    lateinit var webView: WebView
        private set

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        SonoraWebView.attach(this)

        webView = SonoraWebView.makeWebView(this)
        val title = TextView(this).apply {
            text = intent.getStringExtra("title") ?: ""
            setTextColor(Color.WHITE)
            textSize = 16f
            gravity = Gravity.CENTER_VERTICAL
            setPadding(32, 0, 0, 0)
        }
        val done = Button(this).apply {
            text = "完了"
            setTextColor(Color.WHITE)
            setBackgroundColor(Color.rgb(38, 92, 64))
            setOnClickListener { SonoraWebView.complete() }
        }
        val close = Button(this).apply {
            text = "✕"
            setTextColor(Color.WHITE)
            setBackgroundColor(Color.TRANSPARENT)
            setOnClickListener { finish() }
        }
        val header = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            setBackgroundColor(Color.rgb(24, 24, 28))
            addView(
                title,
                LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.MATCH_PARENT, 1f),
            )
            addView(
                done,
                LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.WRAP_CONTENT,
                    ViewGroup.LayoutParams.MATCH_PARENT,
                ),
            )
            addView(
                close,
                LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.WRAP_CONTENT,
                    ViewGroup.LayoutParams.MATCH_PARENT,
                ),
            )
        }
        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            addView(
                header,
                LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 128),
            )
            addView(
                webView,
                LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f),
            )
        }
        setContentView(root)

        onBackPressedDispatcher.addCallback(this, object : OnBackPressedCallback(true) {
            override fun handleOnBackPressed() {
                if (webView.canGoBack()) webView.goBack() else finish()
            }
        })

        intent.getStringExtra("url")?.let { webView.loadUrl(it) }
    }

    override fun onDestroy() {
        SonoraWebView.detach(this)
        webView.stopLoading()
        webView.destroy()
        super.onDestroy()
    }
}
