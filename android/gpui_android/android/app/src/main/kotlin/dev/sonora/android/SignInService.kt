package dev.sonora.android

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.Service
import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.IBinder

/**
 * Keeps the process unfrozen while a browser sign-in is in flight.
 *
 * Spotify/Tidal/scrobble sign-in opens the system browser and waits for the
 * OAuth redirect on a localhost listener (127.0.0.1:8989). Once the browser
 * is foreground, Android's cached-app freezer (aggressive on Samsung)
 * freezes this process: the kernel still completes the TCP handshake, but
 * nobody accepts or answers, so the redirect times out in the browser.
 * A foreground service exempts the process from freezing until the user
 * returns to the app, which stops the service from `MainActivity.onResume`.
 */
class SignInService : Service() {
    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val manager = getSystemService(NotificationManager::class.java)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            manager.createNotificationChannel(
                NotificationChannel(CHANNEL, "Sign-in", NotificationManager.IMPORTANCE_LOW)
            )
        }
        val notification = Notification.Builder(this, CHANNEL)
            .setContentTitle("Sonora")
            .setContentText("Ready for Spotify Connect")
            .setSmallIcon(android.R.drawable.ic_dialog_info)
            .setOngoing(true)
            .build()
        startForeground(NOTIFICATION_ID, notification)
        return START_NOT_STICKY
    }

    companion object {
        private const val CHANNEL = "sign-in"
        private const val NOTIFICATION_ID = 8989

        fun start(context: Context) {
            // Starting a foreground service from the background is restricted on newer
            // Android; if it is refused the app simply behaves as before.
            try {
                val intent = Intent(context, SignInService::class.java)
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                    context.startForegroundService(intent)
                } else {
                    context.startService(intent)
                }
            } catch (error: Exception) {
                android.util.Log.w("Sonora", "keep-alive service refused: $error")
            }
        }

        fun stop(context: Context) {
            context.stopService(Intent(context, SignInService::class.java))
        }
    }
}
