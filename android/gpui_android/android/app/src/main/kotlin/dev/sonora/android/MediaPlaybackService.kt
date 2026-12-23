package dev.sonora.android

import android.app.Service
import android.content.Intent
import android.os.IBinder

/**
 * Keeps Sonora's MediaStyle notification in the foreground while something is playing, and
 * routes the notification's action buttons back to the Rust media controls.
 *
 * It owns no playback state: `SonoraMedia` does. The service exists so Android sees an ongoing
 * media playback notification and does not evict the process the audio lives in.
 */
class MediaPlaybackService : Service() {
    override fun onBind(intent: Intent?): IBinder? = null

    /**
     * The user swiped Sonora out of recents. The manifest's stopWithTask=false already
     * keeps this service (and the process the audio lives in) alive; re-assert the
     * foreground notification so the system keeps treating playback as ongoing.
     * MainActivity.onDestroy likewise leaves the native application running while a
     * track is playing.
     */
    override fun onTaskRemoved(rootIntent: Intent?) {
        if (SonoraMedia.shouldStayForeground()) {
            SonoraMedia.buildNotification()?.let {
                startForeground(SonoraMedia.NOTIFICATION_ID, it)
            }
        }
        super.onTaskRemoved(rootIntent)
    }

    override fun onCreate() {
        super.onCreate()
        SonoraMedia.configure(this)
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            SonoraMedia.ACTION_START -> {
                // Android kills the process if a foreground-service start is not answered with
                // startForeground() within a few seconds, so answer even when the track that
                // asked for it has already gone away, then stop right away.
                startForeground(
                    SonoraMedia.NOTIFICATION_ID,
                    SonoraMedia.buildNotification() ?: SonoraMedia.fallbackNotification(this),
                )
                when {
                    SonoraMedia.shouldStayForeground() -> SonoraMedia.onForeground()
                    SonoraMedia.hasTrack() -> {
                        // Paused while the start was in flight: keep the notification, drop
                        // the foreground state, as ACTION_DETACH would have.
                        stopForeground(STOP_FOREGROUND_DETACH)
                        SonoraMedia.onDetached()
                        stopSelf()
                    }
                    else -> {
                        stopForeground(STOP_FOREGROUND_REMOVE)
                        SonoraMedia.onStoppedService()
                        stopSelf()
                    }
                }
            }
            SonoraMedia.ACTION_DETACH -> {
                stopForeground(STOP_FOREGROUND_DETACH)
                SonoraMedia.onDetached()
            }
            SonoraMedia.ACTION_STOP -> {
                stopForeground(STOP_FOREGROUND_REMOVE)
                SonoraMedia.onStoppedService()
                stopSelf()
            }
            SonoraMedia.ACTION_PLAY -> transport(SonoraMedia.CMD_PLAY)
            SonoraMedia.ACTION_PAUSE -> transport(SonoraMedia.CMD_PAUSE)
            SonoraMedia.ACTION_TOGGLE -> transport(SonoraMedia.CMD_TOGGLE)
            SonoraMedia.ACTION_NEXT -> transport(SonoraMedia.CMD_NEXT)
            SonoraMedia.ACTION_PREVIOUS -> transport(SonoraMedia.CMD_PREVIOUS)
            SonoraMedia.ACTION_SEEK -> transport(
                SonoraMedia.CMD_SEEK,
                intent.getLongExtra(SonoraMedia.EXTRA_POSITION, 0L),
            )
        }
        return START_NOT_STICKY
    }

    /**
     * A command the native side could not take means this process was started by a leftover
     * notification action alone (after an update, say) and holds no playback, so the service
     * stops instead of lingering.
     */
    private fun transport(action: Int, position: Long = 0L) {
        if (!SonoraMedia.command(action, position)) stopSelf()
    }
}
