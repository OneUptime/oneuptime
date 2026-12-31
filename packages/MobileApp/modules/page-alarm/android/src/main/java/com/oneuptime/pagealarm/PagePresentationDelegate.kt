package com.oneuptime.pagealarm

import android.annotation.SuppressLint
import android.app.NotificationChannel
import android.content.Context
import android.os.Build
import android.util.Log
import androidx.annotation.RequiresApi
import androidx.core.app.NotificationManagerCompat
import expo.modules.notifications.notifications.channels.managers.NotificationsChannelManager
import expo.modules.notifications.notifications.model.Notification
import expo.modules.notifications.notifications.model.NotificationBehaviorRecord
import expo.modules.notifications.notifications.presentation.builders.ExpoNotificationBuilder
import expo.modules.notifications.service.delegates.ExpoPresentationDelegate
import expo.modules.notifications.service.delegates.SharedPreferencesNotificationCategoriesStore
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import android.app.Notification as AndroidNotification

private const val TAG = "OneUptimePageAlarm"

/**
 * Draws every notification of the app: a critical page as an alarm, anything else as Expo does.
 *
 * The alarm channel alone is not enough. Since Android 16 a channel that plays as an alarm is played as an ordinary
 * notification, silent on Mute and Vibrate, unless the notification itself says it is an alarm - its category
 * (NotificationChannelExtractor in Android's source; One UI has the same rule). Neither a push nor Expo can set one.
 */
internal class PagePresentationDelegate(context: Context) : ExpoPresentationDelegate(context) {
  override fun presentNotification(notification: Notification, behavior: NotificationBehaviorRecord?) {
    if (behavior?.shouldPresentAlert == false) {
      super.presentNotification(notification, behavior)
      return
    }
    CoroutineScope(Dispatchers.IO).launch { present(notification, behavior) }
  }

  /** Draws [notification], unless it has been drawn already, and posts it before it returns, or throws. */
  suspend fun present(notification: Notification, behavior: NotificationBehaviorRecord?) {
    if (ArrivedPush.isDrawn(notification)) {
      return
    }
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) {
      post(notification, createNotification(notification, behavior))
      return
    }

    val ringer = PageRinger(context)
    val sound = alarmSoundFor(notification.notificationRequest.trigger?.getNotificationChannel())

    if (sound == null) {
      val drawn = createNotification(notification, behavior)
      // Android plays one notification sound at a time, and this one's would end the ringing of a page.
      post(notification, if (ringer.isRinging()) ringer.silenced(drawn) else drawn)
      return
    }

    val channels = AlarmChannels(context)
    try {
      post(notification, drawPage(notification, behavior, channels.route(sound)))
    } catch (error: SecurityException) {
      // Android 9 to 13 refuse a notification whose channel plays a file this app may no longer read: a sound the
      // person chose for the channel before this one, and has deleted since.
      Log.w(TAG, "Android refused the page on its alarm channel", error)
      post(notification, drawPage(notification, behavior, channels.standIn(sound)))
    }
  }

  @RequiresApi(Build.VERSION_CODES.O)
  private suspend fun drawPage(
    notification: Notification,
    behavior: NotificationBehaviorRecord?,
    route: PageRoute
  ): AndroidNotification {
    val page = CriticalPageBuilder(context, notification, route.channel)
      .apply { setAllowedBehavior(behavior) }
      .build()
      .apply {
        if (route.isAlarm) {
          category = AndroidNotification.CATEGORY_ALARM
        }
      }
    val ringer = PageRinger(context)
    val request = notification.notificationRequest
    // The preview of an alarm sound plays it once.
    val isPreview = request.content.body?.has(PREVIEW_DATA_KEY) == true

    return if (ringer.isOn && !isPreview) ringer.untilAnswered(page, request.identifier, getNotifyId(request)) else page
  }

  @SuppressLint("MissingPermission")
  private fun post(notification: Notification, drawn: AndroidNotification) {
    val request = notification.notificationRequest
    NotificationManagerCompat.from(context).notify(request.identifier, getNotifyId(request), drawn)
  }
}

/** Expo's builder, on the channel given to it instead of the one the page names. */
@RequiresApi(Build.VERSION_CODES.O)
private class CriticalPageBuilder(
  context: Context,
  notification: Notification,
  private val channel: NotificationChannel
) : ExpoNotificationBuilder(context, notification, SharedPreferencesNotificationCategoriesStore(context)) {
  override val notificationsChannelManager: NotificationsChannelManager
    get() {
      val channels = super.notificationsChannelManager
      return object : NotificationsChannelManager by channels {
        override fun getNotificationChannel(channelId: String) = channel
      }
    }
}
