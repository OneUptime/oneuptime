package com.oneuptime.pagealarm

import android.app.NotificationChannel
import android.app.NotificationManager
import android.os.Bundle
import com.google.firebase.messaging.RemoteMessage
import expo.modules.notifications.notifications.model.Notification
import expo.modules.notifications.notifications.model.NotificationRequest
import expo.modules.notifications.notifications.model.RemoteNotificationContent
import expo.modules.notifications.notifications.model.triggers.FirebaseNotificationTrigger
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import java.util.Date
import android.app.Notification as AndroidNotification

/** From a push to the notification Android is given, through Expo's builder and Android's own notification code. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], instrumentedPackages = ["com.oneuptime.pagealarm"])
class PagePresentationDelegateTest {
  private val context = RuntimeEnvironment.getApplication()
  private val manager = context.getSystemService(NotificationManager::class.java)

  @Before
  fun setUpThePhone() {
    // As Android comes: Do Not Disturb would let alarms through.
    shadowOf(manager).setConsolidatedNotificationPolicy(
      NotificationManager.Policy(NotificationManager.Policy.PRIORITY_CATEGORY_ALARMS, 0, 0)
    )
    // The app creates this one when it starts.
    manager.createNotificationChannel(NotificationChannel("oncall_high", "High", NotificationManager.IMPORTANCE_HIGH))
  }

  /** Draws a push that names [channel], as the phone does while the app is closed. */
  private fun push(id: String, channel: String): AndroidNotification {
    val message = RemoteMessage(
      Bundle().apply {
        putString("google.message_id", id)
        putString("gcm.n.e", "1")
        putString("gcm.n.title", "Checkout is down")
        putString("gcm.n.android_channel_id", channel)
      }
    )
    val request = NotificationRequest(id, RemoteNotificationContent(message), FirebaseNotificationTrigger(message))
    runBlocking { PagePresentationDelegate(context).present(Notification(request, Date()), null) }

    return manager.activeNotifications.single { it.tag == id }.notification
  }

  @Test
  fun aCriticalPageIsAnAlarmAndRingsOnce() {
    val page = push("page-1", "oncall_critical")

    assertEquals("oncall_alarm", page.channelId)
    assertEquals(AndroidNotification.CATEGORY_ALARM, page.category)
    assertFalse(isSilent(page))
    assertFalse(repeats(page))
  }

  @Test
  fun aCriticalPageRingsUntilItIsAnsweredForSomebodyWhoTurnedThatOn() {
    PageRinger(context).isOn = true

    val page = push("page-1", "oncall_critical_siren")

    assertEquals("oncall_alarm_siren", page.channelId)
    assertEquals(AndroidNotification.CATEGORY_ALARM, page.category)
    assertFalse("Android would keep the page silent", isSilent(page))
    assertTrue(repeats(page))
  }

  @Test
  fun anOrdinaryPageIsNoAlarmAndDoesNotRepeat() {
    PageRinger(context).isOn = true

    val page = push("page-1", "oncall_high")

    assertNotEquals(AndroidNotification.CATEGORY_ALARM, page.category)
    assertFalse(isSilent(page))
    assertFalse(repeats(page))
  }

  @Test
  fun anOrdinaryPageDoesNotEndTheRingingOfACriticalOne() {
    PageRinger(context).isOn = true
    push("page-1", "oncall_critical")

    val ordinary = push("page-2", "oncall_high")

    // Its sound would take the place of the one that rings.
    assertTrue(isSilent(ordinary))
    assertTrue(PageRinger(context).isRinging())
  }
}
