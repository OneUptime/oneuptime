package com.oneuptime.pagealarm

import android.content.Context
import android.os.Bundle
import com.google.firebase.messaging.RemoteMessage
import expo.modules.notifications.notifications.model.Notification
import expo.modules.notifications.notifications.model.NotificationRequest
import expo.modules.notifications.notifications.model.RemoteNotificationContent
import expo.modules.notifications.notifications.model.triggers.FirebaseNotificationTrigger
import expo.modules.notifications.service.delegates.ExpoHandlingDelegate
import expo.modules.notifications.service.delegates.FirebaseMessagingDelegate
import kotlinx.coroutines.runBlocking
import java.util.Date

/** Marks the copy of a push that Expo is told of once the push has been drawn. */
private const val DRAWN = "oneuptimeDrawn"

/**
 * Shows a push the moment it arrives, whatever the app is doing.
 *
 * Expo would leave a push that arrives while the app is open to JavaScript, which is not there yet while the app opens
 * and may be busy later: Expo drops the push when nobody answers within 3 seconds. The answer would be to show it, so
 * nobody is asked. Expo is told all the same, for the screens that list what has just arrived.
 */
object ArrivedPush {
  /**
   * Draws the push in [extras], which are the ones Firebase delivers, and posts it before this returns, or throws.
   * modules/unified-push brings its pages here in the same form.
   */
  fun show(context: Context, extras: Bundle) {
    val push = RemoteMessage(Bundle(extras))
    runBlocking { PagePresentationDelegate(context).present(toNotification(push), null) }

    if (isAppOpen(context)) {
      val drawn = Bundle(extras).apply { putString(DRAWN, "1") }
      FirebaseMessagingDelegate(context).onMessageReceived(RemoteMessage(drawn))
    }
  }

  /** Takes away the push that was shown as [id], if it is still there. */
  fun dismiss(context: Context, id: String) = PagePresentationDelegate(context).dismissNotifications(listOf(id))

  fun isAppOpen(context: Context): Boolean = ExpoHandlingDelegate(context).isAppInForeground()

  /** Whether [notification], which JavaScript answered to show, is a push that has been drawn already. */
  internal fun isDrawn(notification: Notification): Boolean {
    val trigger = notification.notificationRequest.trigger as? FirebaseNotificationTrigger

    return trigger?.remoteMessage?.data?.containsKey(DRAWN) == true
  }

  // Named and dated as Expo does it (its FirebaseMessagingDelegate), so the app finds and dismisses it the same way.
  private fun toNotification(push: RemoteMessage): Notification {
    val identifier = push.data["tag"] ?: push.messageId ?: push.sentTime.toString()

    return Notification(
      NotificationRequest(identifier, RemoteNotificationContent(push), FirebaseNotificationTrigger(push)),
      Date(push.sentTime)
    )
  }
}
