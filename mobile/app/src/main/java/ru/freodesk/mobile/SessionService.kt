package ru.freodesk.mobile

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.IBinder

/**
 * Держит сеанс живым, когда приложение свёрнуто.
 *
 * Android усыпляет и выгружает фоновые приложения; пока показывается уведомление
 * активного сеанса (foreground service), система не «замораживает» процесс,
 * поэтому подключение к компьютеру не рвётся, а экран продолжает обновляться.
 */
class SessionService : Service() {

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val peer = intent?.getStringExtra(EXTRA_PEER) ?: "компьютер"
        startForeground(NOTIFICATION_ID, buildNotification(peer))
        return START_NOT_STICKY
    }

    private fun buildNotification(peer: String): Notification {
        val manager = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val channel = NotificationChannel(
                CHANNEL_ID,
                "Активный сеанс",
                NotificationManager.IMPORTANCE_LOW
            )
            channel.description = "Показывается, пока Free-Desk подключён к компьютеру"
            manager.createNotificationChannel(channel)
        }
        val open = PendingIntent.getActivity(
            this,
            0,
            Intent(this, MainActivity::class.java),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        )
        val builder = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            Notification.Builder(this, CHANNEL_ID)
        } else {
            @Suppress("DEPRECATION")
            Notification.Builder(this)
        }
        return builder
            .setContentTitle("Free-Desk: сеанс активен")
            .setContentText("Подключено к «$peer». Нажмите, чтобы вернуться.")
            .setSmallIcon(android.R.drawable.stat_notify_sync)
            .setContentIntent(open)
            .setOngoing(true)
            .build()
    }

    companion object {
        const val CHANNEL_ID = "freodesk_session"
        const val NOTIFICATION_ID = 4712
        const val EXTRA_PEER = "peer"

        /** Запустить удержание сеанса (вызывается из активного окна). */
        fun start(context: Context, peer: String) {
            val intent = Intent(context, SessionService::class.java).putExtra(EXTRA_PEER, peer)
            try {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                    context.startForegroundService(intent)
                } else {
                    context.startService(intent)
                }
            } catch (t: Throwable) {
                // Без разрешения на уведомления система может отказать —
                // работаем как обычное приложение.
            }
        }

        fun stop(context: Context) {
            try {
                context.stopService(Intent(context, SessionService::class.java))
            } catch (t: Throwable) {
                // сервис уже остановлен
            }
        }
    }
}
