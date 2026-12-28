package com.oneuptime.mqttcompanion

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.media.AudioAttributes
import android.media.RingtoneManager
import android.net.Uri
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import com.oneuptime.mqttcompanion.core.ActionOutcome
import com.oneuptime.mqttcompanion.core.ValidatedPage

/**
 * Manages the high-importance alarm NotificationChannel for on-call pages,
 * direct Ack/Escalate/Resolve action buttons, and the low-priority foreground
 * service status notification.
 */
object OnCallNotificationHelper {
    const val CHANNEL_ONCALL_CRITICAL: String = "oneuptime_oncall_critical"
    const val CHANNEL_MQTT_SERVICE: String = "oneuptime_mqtt_service"
    const val FOREGROUND_NOTIFICATION_ID: Int = 1001

    private val ALARM_VIBRATION_PATTERN: LongArray = longArrayOf(0, 500, 250, 500, 250, 700)

    fun ensureChannels(context: Context) {
        val manager = context.getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager

        val alarmSound = RingtoneManager.getDefaultUri(RingtoneManager.TYPE_ALARM)
            ?: RingtoneManager.getDefaultUri(RingtoneManager.TYPE_NOTIFICATION)
        val audioAttributes = AudioAttributes.Builder()
            .setUsage(AudioAttributes.USAGE_ALARM)
            .setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION)
            .build()

        val criticalChannel = NotificationChannel(
            CHANNEL_ONCALL_CRITICAL,
            context.getString(R.string.channel_oncall_critical_name),
            NotificationManager.IMPORTANCE_HIGH,
        ).apply {
            description = context.getString(R.string.channel_oncall_critical_desc)
            setSound(alarmSound, audioAttributes)
            enableVibration(true)
            vibrationPattern = ALARM_VIBRATION_PATTERN
            setBypassDnd(true)
            lockscreenVisibility = Notification.VISIBILITY_PUBLIC
        }

        val serviceChannel = NotificationChannel(
            CHANNEL_MQTT_SERVICE,
            context.getString(R.string.channel_mqtt_service_name),
            NotificationManager.IMPORTANCE_LOW,
        ).apply {
            description = context.getString(R.string.channel_mqtt_service_desc)
            setShowBadge(false)
        }

        manager.createNotificationChannel(criticalChannel)
        manager.createNotificationChannel(serviceChannel)
    }

    fun buildServiceNotification(context: Context, statusText: String): Notification {
        val openMainIntent = PendingIntent.getActivity(
            context,
            0,
            Intent(context, MainActivity::class.java),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )

        return NotificationCompat.Builder(context, CHANNEL_MQTT_SERVICE)
            .setSmallIcon(android.R.drawable.stat_notify_sync_noanim)
            .setContentTitle(context.getString(R.string.app_name))
            .setContentText(statusText)
            .setOngoing(true)
            .setContentIntent(openMainIntent)
            .setCategory(NotificationCompat.CATEGORY_SERVICE)
            .build()
    }

    fun showPageNotification(
        context: Context,
        notificationId: Int,
        page: ValidatedPage,
    ) {
        ensureChannels(context)

        val payload = page.payload
        val severity = payload.record?.severity?.takeIf { it.isNotBlank() }
        val headerTitle = buildString {
            if (payload.isPageAgain) append("[Page Again] ")
            if (severity != null) append("[$severity] ")
            append(payload.title)
        }
        val bodyText = buildString {
            if (payload.message.isNotBlank()) {
                append(payload.message)
            } else if (!payload.record?.description.isNullOrBlank()) {
                append(payload.record?.description)
            }
            payload.project?.name?.takeIf { it.isNotBlank() }?.let { projectName ->
                if (isNotEmpty()) append("\n")
                append("Project: ").append(projectName)
            }
        }.ifBlank { "Open OneUptime for incident details." }

        val builder = NotificationCompat.Builder(context, CHANNEL_ONCALL_CRITICAL)
            .setSmallIcon(android.R.drawable.ic_dialog_alert)
            .setContentTitle(headerTitle)
            .setContentText(bodyText)
            .setStyle(NotificationCompat.BigTextStyle().bigText(bodyText))
            .setPriority(NotificationCompat.PRIORITY_MAX)
            .setCategory(NotificationCompat.CATEGORY_ALARM)
            .setVisibility(NotificationCompat.VISIBILITY_PUBLIC)
            .setAutoCancel(false)

        page.safeOpenUrl?.let { url ->
            val browserIntent = Intent(Intent.ACTION_VIEW, Uri.parse(url)).apply {
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            }
            val openPending = PendingIntent.getActivity(
                context,
                notificationId * 10,
                browserIntent,
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
            )
            builder.setContentIntent(openPending)
        }

        page.safeActions.forEachIndexed { index, (action, signedUrl) ->
            val actionIntent = Intent(context, PageActionReceiver::class.java).apply {
                putExtra(PageActionReceiver.EXTRA_NOTIFICATION_ID, notificationId)
                putExtra(PageActionReceiver.EXTRA_ACTION_URL, signedUrl)
                putExtra(PageActionReceiver.EXTRA_ACTION_LABEL, action.displayLabel)
                putExtra(PageActionReceiver.EXTRA_ORIGINAL_TITLE, headerTitle)
            }
            val actionPending = PendingIntent.getBroadcast(
                context,
                notificationId * 10 + index + 1,
                actionIntent,
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
            )
            builder.addAction(0, action.displayLabel, actionPending)
        }

        NotificationManagerCompat.from(context).notify(notificationId, builder.build())
    }

    fun updateNotificationAfterAction(
        context: Context,
        notificationId: Int,
        originalTitle: String,
        outcome: ActionOutcome,
    ) {
        ensureChannels(context)

        val updated = NotificationCompat.Builder(context, CHANNEL_ONCALL_CRITICAL)
            .setSmallIcon(
                if (outcome.success) android.R.drawable.checkbox_on_background
                else android.R.drawable.ic_dialog_alert,
            )
            .setContentTitle(originalTitle)
            .setContentText(outcome.displayMessage)
            .setSilent(true)
            .setAutoCancel(true)
            .setPriority(NotificationCompat.PRIORITY_DEFAULT)
            .build()

        NotificationManagerCompat.from(context).notify(notificationId, updated)
    }
}
