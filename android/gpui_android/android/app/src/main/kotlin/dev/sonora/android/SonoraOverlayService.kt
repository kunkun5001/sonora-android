package dev.sonora.android

import android.accessibilityservice.AccessibilityService
import android.util.Log
import android.view.accessibility.AccessibilityEvent

/**
 * Hosts the now-playing pill as a `TYPE_ACCESSIBILITY_OVERLAY` window.
 *
 * The plain `TYPE_APPLICATION_OVERLAY` route took Horizon OS's single input
 * focus away from the immersive app underneath on device, even with
 * FLAG_NOT_FOCUSABLE and FLAG_NOT_TOUCHABLE set, so it cannot be used while
 * Virtual Desktop or a VR app is in front. An accessibility overlay is the
 * remaining public window type meant to float over other apps without being
 * an input target; whether Quest's shell also treats it as a focusable panel
 * is what this spike measures.
 *
 * The service itself observes nothing: it subscribes to no events it acts on
 * and cannot retrieve window content (see res/xml/sonora_overlay_service.xml).
 * It only lends its context to [SonoraOverlay], which adds and removes the
 * pill window. Enable it once over adb:
 *
 * ```
 * adb shell settings put secure enabled_accessibility_services \
 *   dev.sonora.android/dev.sonora.android.SonoraOverlayService
 * adb shell settings put secure accessibility_enabled 1
 * ```
 *
 * (append to the existing value instead of overwriting when other services
 * are enabled). Disabling it the same way removes the pill immediately.
 */
class SonoraOverlayService : AccessibilityService() {
    override fun onServiceConnected() {
        super.onServiceConnected()
        Log.i(TAG, "accessibility overlay service connected")
        SonoraOverlay.attachService(this)
    }

    override fun onUnbind(intent: android.content.Intent?): Boolean {
        SonoraOverlay.detachService(this)
        return super.onUnbind(intent)
    }

    override fun onDestroy() {
        SonoraOverlay.detachService(this)
        super.onDestroy()
    }

    /** The pill is display-only; accessibility events are never acted on. */
    override fun onAccessibilityEvent(event: AccessibilityEvent?) = Unit

    override fun onInterrupt() = Unit

    private companion object {
        const val TAG = "SonoraOverlay"
    }
}
