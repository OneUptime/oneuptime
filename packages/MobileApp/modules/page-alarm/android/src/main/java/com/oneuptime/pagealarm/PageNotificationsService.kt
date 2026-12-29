package com.oneuptime.pagealarm

import android.content.Context
import expo.modules.notifications.service.NotificationsService
import expo.modules.notifications.service.interfaces.PresentationDelegate

/**
 * Expo's notification service, drawing with [PagePresentationDelegate]: the pages JavaScript posts itself - one that
 * arrived while the app was open, one from UnifiedPush, the preview of an alarm sound - ring as every other page does.
 */
class PageNotificationsService : NotificationsService() {
  override fun getPresentationDelegate(context: Context): PresentationDelegate =
    PagePresentationDelegate(context)
}
