package com.oneuptime.pagealarm

import android.content.Context
import android.content.Intent
import android.os.Build
import expo.modules.notifications.notifications.model.NotificationResponse
import expo.modules.notifications.service.NotificationsService
import expo.modules.notifications.service.interfaces.PresentationDelegate

/**
 * Expo's notification service, drawing with [PagePresentationDelegate]: the pages JavaScript posts itself - one that
 * arrived while the app was open, one from UnifiedPush, the preview of an alarm sound - ring as every other page does.
 */
class PageNotificationsService : NotificationsService() {
  override fun getPresentationDelegate(context: Context): PresentationDelegate =
    PagePresentationDelegate(context)

  /** Somebody tapped a page, or a button under it: they are awake, and whatever rings goes quiet at once. */
  override fun onReceiveNotificationResponse(context: Context, intent: Intent) {
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
      val response = getNotificationResponseFromBroadcastIntent(intent)
      val isTap = response.actionIdentifier == NotificationResponse.DEFAULT_ACTION_IDENTIFIER
      PageRinger(context).silence(tapped = response.notification.notificationRequest.identifier.takeIf { isTap })
    }
    super.onReceiveNotificationResponse(context, intent)
  }
}
