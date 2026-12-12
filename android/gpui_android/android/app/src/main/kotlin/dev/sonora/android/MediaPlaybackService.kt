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

    override fun onCreate() {
        super.onCreate()
        SonoraMedia.configure(this)
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            SonoraMedia.ACTION_START -> {
                val notification = SonoraMedia.buildNotification()
                if (notification == null) {
                    stopSelf()
                } else {
                    startForeground(SonoraMedia.NOTIFICATION_ID, notification)
                    SonoraMedia.onForeground()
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
            SonoraMedia.ACTION_PLAY -> SonoraMedia.command(SonoraMedia.CMD_PLAY)
            SonoraMedia.ACTION_PAUSE -> SonoraMedia.command(SonoraMedia.CMD_PAUSE)
            SonoraMedia.ACTION_TOGGLE -> SonoraMedia.command(SonoraMedia.CMD_TOGGLE)
            SonoraMedia.ACTION_NEXT -> SonoraMedia.command(SonoraMedia.CMD_NEXT)
            SonoraMedia.ACTION_PREVIOUS -> SonoraMedia.command(SonoraMedia.CMD_PREVIOUS)
            SonoraMedia.ACTION_SEEK -> SonoraMedia.command(
                SonoraMedia.CMD_SEEK,
                intent.getLongExtra(SonoraMedia.EXTRA_POSITION, 0L),
            )
        }
        return START_NOT_STICKY
    }
}
