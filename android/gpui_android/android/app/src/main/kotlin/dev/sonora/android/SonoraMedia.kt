package dev.sonora.android

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.media.MediaMetadata
import android.media.session.MediaSession
import android.media.session.PlaybackState
import android.net.Uri
import android.os.Build
import android.os.SystemClock
import android.util.Log

/**
 * The system's view of what Sonora is playing: a MediaSession for lock-screen, Bluetooth and
 * headset controls, and the MediaStyle notification drawn from the same state.
 *
 * Rust publishes through `SonoraBridge.mediaDescribe` / `mediaPlayback`; the session's
 * callbacks come back through `nativeMediaCommand`. The notification is owned by
 * [MediaPlaybackService] while playback is running so Android treats it as an ongoing media
 * notification and does not kill the process behind it.
 */
object SonoraMedia {
    private const val TAG = "SonoraMedia"
    private const val CHANNEL = "sonora-playback"
    const val NOTIFICATION_ID = 0x534f

    // Command ids understood by nativeMediaCommand on the Rust side.
    const val CMD_PLAY = 0
    const val CMD_PAUSE = 1
    const val CMD_TOGGLE = 2
    const val CMD_NEXT = 3
    const val CMD_PREVIOUS = 4
    const val CMD_SEEK = 5

    // PendingIntent actions handled by MediaPlaybackService.
    const val ACTION_START = "dev.sonora.android.media.START"
    const val ACTION_DETACH = "dev.sonora.android.media.DETACH"
    const val ACTION_STOP = "dev.sonora.android.media.STOP"
    const val ACTION_PLAY = "dev.sonora.android.media.PLAY"
    const val ACTION_PAUSE = "dev.sonora.android.media.PAUSE"
    const val ACTION_TOGGLE = "dev.sonora.android.media.TOGGLE"
    const val ACTION_NEXT = "dev.sonora.android.media.NEXT"
    const val ACTION_PREVIOUS = "dev.sonora.android.media.PREVIOUS"
    const val ACTION_SEEK = "dev.sonora.android.media.SEEK"
    const val EXTRA_POSITION = "position"

    private var context: Context? = null
    private var session: MediaSession? = null
    private var title: String? = null
    private var artist: String? = null
    private var album: String? = null
    private var durationMs = 0L
    private var positionMs = 0L
    private var playing = false
    private var stopped = true
    private var artwork: Bitmap? = null
    private var artworkKey: String? = null
    private var foreground = false
    private var foregroundPending = false
    private var foregroundPendingSince = 0L

    /** Creates the channel and session. Safe to call again when a new Activity appears. */
    fun configure(context: Context) {
        val app = context.applicationContext
        this.context = app
        if (session != null) return

        val manager = app.getSystemService(NotificationManager::class.java)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val channel = NotificationChannel(
                CHANNEL,
                "Playback",
                NotificationManager.IMPORTANCE_LOW,
            ).apply {
                description = "What Sonora is playing, and its transport controls"
                setShowBadge(false)
                lockscreenVisibility = Notification.VISIBILITY_PUBLIC
            }
            manager.createNotificationChannel(channel)
        }

        val created = MediaSession(app, "Sonora").apply {
            setCallback(object : MediaSession.Callback() {
                override fun onPlay() { command(CMD_PLAY) }
                override fun onPause() { command(CMD_PAUSE) }
                override fun onStop() { command(CMD_PAUSE) }
                override fun onSkipToNext() { command(CMD_NEXT) }
                override fun onSkipToPrevious() { command(CMD_PREVIOUS) }
                override fun onSeekTo(pos: Long) { command(CMD_SEEK, pos) }
            })
        }
        session = created
    }

    /** The fields Rust publishes for the track on show. */
    fun describe(
        title: String?,
        artist: String?,
        album: String?,
        durationMs: Long,
        cover: String?,
    ) {
        this.title = title?.takeIf { it.isNotBlank() }
        this.artist = artist?.takeIf { it.isNotBlank() }
        this.album = album?.takeIf { it.isNotBlank() }
        this.durationMs = durationMs.coerceAtLeast(0)
        stopped = this.title == null
        if (cover != artworkKey) {
            artworkKey = cover
            artwork = decodeCover(cover)
        }
        updateSession()
        publish()
        context?.let { SonoraOverlay.onTrack(it, this.title, this.artist, artwork, stopped) }
    }

    /** Playback moved. `stopped` means there is no track to show at all. */
    fun playback(playing: Boolean, stopped: Boolean, positionMs: Long) {
        this.playing = playing
        this.stopped = stopped
        this.positionMs = positionMs.coerceAtLeast(0)
        updateSession()
        publish()
        context?.let { SonoraOverlay.onPlayback(it, stopped) }
    }

    /**
     * Hands a transport command to Rust. Answers false when the native library is not loaded
     * in this process: after an update (or a process kill) a leftover notification action can
     * start [MediaPlaybackService] on its own, before any Activity has loaded the library
     * through `SonoraBridge`. Nothing can be playing in such a process, so the command is
     * dropped instead of crashing on the unresolved native method.
     */
    fun command(action: Int, position: Long = 0L): Boolean =
        try {
            nativeMediaCommand(action, position.coerceAtLeast(0))
            true
        } catch (error: UnsatisfiedLinkError) {
            Log.w(TAG, "dropping media command $action; native library not loaded", error)
            false
        }

    /** MediaPlaybackService asks for the current notification when it goes foreground. */
    fun buildNotification(): Notification? {
        val app = context ?: return null
        val mediaSession = session ?: return null
        if (stopped || title == null) return null

        val content = PendingIntent.getActivity(
            app,
            0,
            Intent(app, MainActivity::class.java).apply {
                flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
            },
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )

        val builder = Notification.Builder(app, CHANNEL)
            .setSmallIcon(R.drawable.ic_notification)
            .setContentTitle(title)
            .setContentText(artist ?: "")
            .setContentIntent(content)
            .setDeleteIntent(serviceIntent(app, ACTION_PAUSE, 1))
            .setCategory(Notification.CATEGORY_TRANSPORT)
            .setVisibility(Notification.VISIBILITY_PUBLIC)
            .setOnlyAlertOnce(true)
            .setShowWhen(false)
            .setOngoing(playing)
            .setStyle(
                Notification.MediaStyle()
                    .setMediaSession(mediaSession.sessionToken)
                    .setShowActionsInCompactView(0, 1, 2),
            )

        album?.let(builder::setSubText)
        artwork?.let(builder::setLargeIcon)

        builder.addAction(
            Notification.Action.Builder(
                android.R.drawable.ic_media_previous,
                "Previous",
                serviceIntent(app, ACTION_PREVIOUS, 10),
            ).build(),
        )
        if (playing) {
            builder.addAction(
                Notification.Action.Builder(
                    android.R.drawable.ic_media_pause,
                    "Pause",
                    serviceIntent(app, ACTION_PAUSE, 11),
                ).build(),
            )
        } else {
            builder.addAction(
                Notification.Action.Builder(
                    android.R.drawable.ic_media_play,
                    "Play",
                    serviceIntent(app, ACTION_PLAY, 11),
                ).build(),
            )
        }
        builder.addAction(
            Notification.Action.Builder(
                android.R.drawable.ic_media_next,
                "Next",
                serviceIntent(app, ACTION_NEXT, 12),
            ).build(),
        )
        return builder.build()
    }

    /**
     * A bare notification for answering a foreground-service start whose track has already
     * gone away. Android requires startForeground() within a few seconds of the start
     * request and kills the process otherwise, so the service posts this and stops at once.
     */
    fun fallbackNotification(context: Context): Notification =
        Notification.Builder(context, CHANNEL)
            .setSmallIcon(R.drawable.ic_notification)
            .setContentTitle("Sonora")
            .setCategory(Notification.CATEGORY_TRANSPORT)
            .setVisibility(Notification.VISIBILITY_PUBLIC)
            .setOnlyAlertOnce(true)
            .setShowWhen(false)
            .build()

    /** Whether there is a track to keep a notification for. */
    fun hasTrack(): Boolean = !stopped && title != null

    /** Whether playback still wants the service in the foreground. */
    fun shouldStayForeground(): Boolean = playing && hasTrack()

    fun onForeground() {
        foreground = true
        foregroundPending = false
    }

    fun onDetached() {
        foreground = false
        foregroundPending = false
    }

    fun onStoppedService() {
        foreground = false
        foregroundPending = false
    }

    private fun publish() {
        val app = context ?: return
        val mediaSession = session ?: return
        val manager = app.getSystemService(NotificationManager::class.java)

        if (stopped || title == null) {
            manager.cancel(NOTIFICATION_ID)
            mediaSession.isActive = false
            if (foreground) {
                app.startService(
                    Intent(app, MediaPlaybackService::class.java).setAction(ACTION_STOP),
                )
            }
            return
        }

        mediaSession.isActive = true
        updateSession()
        val notification = buildNotification() ?: return
        manager.notify(NOTIFICATION_ID, notification)

        // A start request that is still waiting for the service to go foreground must not be
        // issued again: on a heavy cold start each repeat queues another start the service
        // has to answer inside Android's few-second deadline. The pending flag clears when
        // the service reports back, and goes stale after ten seconds in case it never does.
        if (foregroundPending &&
            SystemClock.elapsedRealtime() - foregroundPendingSince > 10_000L
        ) {
            foregroundPending = false
        }

        when {
            playing && !foreground && !foregroundPending -> {
                val intent = Intent(app, MediaPlaybackService::class.java).setAction(ACTION_START)
                foregroundPending = true
                foregroundPendingSince = SystemClock.elapsedRealtime()
                try {
                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                        app.startForegroundService(intent)
                    } else {
                        app.startService(intent)
                    }
                } catch (error: Exception) {
                    foregroundPending = false
                    Log.w(TAG, "cannot start the playback service", error)
                }
            }
            !playing && foreground -> {
                app.startService(
                    Intent(app, MediaPlaybackService::class.java).setAction(ACTION_DETACH),
                )
            }
        }
    }

    private fun updateSession() {
        val mediaSession = session ?: return
        val metadata = MediaMetadata.Builder()
            .putString(MediaMetadata.METADATA_KEY_TITLE, title ?: "Sonora")
            .putString(MediaMetadata.METADATA_KEY_ARTIST, artist)
            .putString(MediaMetadata.METADATA_KEY_ALBUM, album)
            .putLong(MediaMetadata.METADATA_KEY_DURATION, durationMs)
            .apply { artwork?.let { putBitmap(MediaMetadata.METADATA_KEY_ALBUM_ART, it) } }
            .build()
        mediaSession.setMetadata(metadata)

        val state = when {
            stopped -> PlaybackState.STATE_STOPPED
            playing -> PlaybackState.STATE_PLAYING
            else -> PlaybackState.STATE_PAUSED
        }
        val actions = PlaybackState.ACTION_PLAY or
            PlaybackState.ACTION_PAUSE or
            PlaybackState.ACTION_PLAY_PAUSE or
            PlaybackState.ACTION_STOP or
            PlaybackState.ACTION_SKIP_TO_NEXT or
            PlaybackState.ACTION_SKIP_TO_PREVIOUS or
            PlaybackState.ACTION_SEEK_TO
        val playback = PlaybackState.Builder()
            .setActions(actions)
            .setState(state, positionMs, if (playing) 1f else 0f, SystemClock.elapsedRealtime())
            .build()
        mediaSession.setPlaybackState(playback)
    }

    private fun serviceIntent(app: Context, action: String, request: Int): PendingIntent {
        val intent = Intent(app, MediaPlaybackService::class.java).setAction(action)
        return PendingIntent.getService(
            app,
            request,
            intent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
    }

    private fun decodeCover(cover: String?): Bitmap? {
        if (cover.isNullOrBlank()) return null
        val path = when {
            cover.startsWith("file://") -> Uri.parse(cover).path
            cover.startsWith('/') -> cover
            else -> return null
        } ?: return null
        return try {
            val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
            BitmapFactory.decodeFile(path, bounds)
            var sample = 1
            while (bounds.outWidth / sample > 512 || bounds.outHeight / sample > 512) {
                sample *= 2
            }
            val options = BitmapFactory.Options().apply { inSampleSize = sample }
            BitmapFactory.decodeFile(path, options)
        } catch (error: Exception) {
            Log.w(TAG, "cannot decode the cover at $path", error)
            null
        }
    }

    private external fun nativeMediaCommand(action: Int, position: Long)
}
