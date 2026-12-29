package com.oneuptime.pagealarm

import android.app.KeyguardManager
import android.content.Intent
import android.os.Build
import android.os.Bundle
import android.util.Log
import androidx.core.app.NotificationManagerCompat
import com.google.firebase.messaging.Constants.MessageNotificationKeys
import com.google.firebase.messaging.RemoteMessage
import expo.modules.notifications.notifications.model.Notification
import expo.modules.notifications.notifications.model.NotificationRequest
import expo.modules.notifications.notifications.model.RemoteNotificationContent
import expo.modules.notifications.notifications.model.triggers.FirebaseNotificationTrigger
import expo.modules.notifications.service.ExpoFirebaseMessagingService
import expo.modules.notifications.service.delegates.ExpoHandlingDelegate
import kotlinx.coroutines.runBlocking
import java.util.Date

private const val TAG = "OneUptimePageAlarm"
private const val MESSAGES_REMEMBERED = 10

/**
 * Receives the pushes, and draws the ones that arrive while the app is not open.
 *
 * Firebase's library would draw those itself, and could draw a critical page only as an ordinary notification
 * ([PagePresentationDelegate]), and any page without the actions the app offers under it. Everything else about a
 * push stays Firebase's: it is told that the push has been drawn, and does the rest. A push that cannot be drawn
 * here is drawn by Firebase, on the channel this phone has for it.
 */
class PageMessagingService : ExpoFirebaseMessagingService() {
  override fun handleIntent(intent: Intent) {
    val message = intent.extras?.let { messageToDraw(it) }

    if (message != null) {
      try {
        if (isNew(message.messageId)) {
          runBlocking { PagePresentationDelegate(this@PageMessagingService).present(toNotification(message), null) }
        }
        intent.putExtra(MessageNotificationKeys.NO_UI, "1")
      } catch (error: Exception) {
        Log.e(TAG, "Could not draw the push; Firebase draws it", error)
        nameExistingChannel(intent, message)
      }
    }

    super.handleIntent(intent)
  }

  /** The push, when it is one to show and the app is not open to show it itself. */
  private fun messageToDraw(extras: Bundle): RemoteMessage? {
    // Android 7 has no channels: a push says itself how it sounds there, and Firebase draws it.
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) {
      return null
    }
    val message = RemoteMessage(Bundle(extras))
    val content = message.notification ?: return null

    return message.takeIf {
      !(content.title.isNullOrEmpty() && content.body.isNullOrEmpty()) && !isAppOpen()
    }
  }

  private fun isAppOpen() =
    ExpoHandlingDelegate(this).isAppInForeground() &&
      !getSystemService(KeyguardManager::class.java).isKeyguardLocked

  // Named and dated as Expo does it (its FirebaseMessagingDelegate), so the app finds and dismisses it the same way.
  private fun toNotification(message: RemoteMessage): Notification {
    val identifier = message.data["tag"] ?: message.messageId ?: message.sentTime.toString()

    return Notification(
      NotificationRequest(identifier, RemoteNotificationContent(message), FirebaseNotificationTrigger(message)),
      Date(message.sentTime)
    )
  }

  private fun nameExistingChannel(intent: Intent, message: RemoteMessage) {
    val alarmChannelId = alarmSoundFor(message.notification?.channelId)?.alarmChannelId ?: return

    if (NotificationManagerCompat.from(this).getNotificationChannel(alarmChannelId) != null) {
      intent.putExtra(MessageNotificationKeys.CHANNEL, alarmChannelId)
    }
  }

  private companion object {
    // The same push can be delivered twice. Firebase remembers as many, for the pushes it draws.
    private val drawn = ArrayDeque<String>()

    private fun isNew(messageId: String?): Boolean = synchronized(drawn) {
      if (messageId == null) {
        return true
      }
      if (messageId in drawn) {
        return false
      }
      if (drawn.size >= MESSAGES_REMEMBERED) {
        drawn.removeFirst()
      }
      drawn.addLast(messageId)
      return true
    }
  }
}
