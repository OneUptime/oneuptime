package com.oneuptime.pagealarm

import android.content.Intent
import android.os.Build
import android.os.Bundle
import android.util.Log
import androidx.core.app.NotificationManagerCompat
import com.google.firebase.messaging.Constants.MessageNotificationKeys
import com.google.firebase.messaging.RemoteMessage
import expo.modules.notifications.service.ExpoFirebaseMessagingService

private const val TAG = "OneUptimePageAlarm"
private const val MESSAGES_REMEMBERED = 10

/**
 * Receives the pushes from Google's push service, and shows each as it arrives ([ArrivedPush]).
 *
 * Firebase's library would draw the ones that arrive while the app is not open, and could draw a critical page only as
 * an ordinary notification ([PagePresentationDelegate]), and any page without the actions the app offers under it.
 * Everything else about a push stays Firebase's: it is told that the push has been drawn, and does the rest. A push
 * that cannot be drawn here goes on to Firebase and Expo as if this class were not there, on the channel this phone has
 * for it.
 */
class PageMessagingService : ExpoFirebaseMessagingService() {
  override fun handleIntent(intent: Intent) {
    val extras = intent.extras
    val message = extras?.let { RemoteMessage(Bundle(it)) }

    if (message != null && isDrawnHere(message)) {
      try {
        if (isNew(message.messageId)) {
          ArrivedPush.show(this, extras)
        }
        intent.putExtra(MessageNotificationKeys.NO_UI, "1")
      } catch (error: Exception) {
        Log.e(TAG, "Could not draw the push; Firebase and Expo go on with it", error)
        nameExistingChannel(intent, message)
      }
    }

    super.handleIntent(intent)
  }

  private fun isDrawnHere(message: RemoteMessage): Boolean {
    val content = message.notification
    val hasWords = !(content?.title.isNullOrEmpty() && content?.body.isNullOrEmpty())

    // Android 7 has no channels: a push says itself how it sounds there, and Firebase draws it while the app is closed.
    return hasWords && (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O || ArrivedPush.isAppOpen(this))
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
