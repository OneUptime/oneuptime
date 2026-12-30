package com.oneuptime.pagealarm

import android.app.NotificationManager
import android.content.ComponentName
import android.content.Intent
import android.content.IntentFilter
import androidx.core.content.IntentCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleRegistry
import androidx.lifecycle.ProcessLifecycleOwner
import expo.modules.notifications.notifications.model.Notification
import expo.modules.notifications.service.NotificationsService
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

/**
 * A push as Google Play services hands it over, with the app closed and with the app open. No JavaScript runs here, as
 * while the app opens: nobody answers whether to show the page.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], instrumentedPackages = ["com.oneuptime.pagealarm"])
class PageMessagingServiceTest {
  private val context = RuntimeEnvironment.getApplication()
  private val manager = context.getSystemService(NotificationManager::class.java)
  private val app = ProcessLifecycleOwner.get().lifecycle as LifecycleRegistry

  @Before
  fun setUpThePhone() {
    // As Android comes: Do Not Disturb would let alarms through.
    shadowOf(manager).setConsolidatedNotificationPolicy(
      NotificationManager.Policy(NotificationManager.Policy.PRIORITY_CATEGORY_ALARMS, 0, 0)
    )
    val receiver = ComponentName(context, PageNotificationsService::class.java)
    shadowOf(context.packageManager).run {
      addReceiverIfNotPresent(receiver)
      addIntentFilterForReceiver(receiver, IntentFilter(NotificationsService.NOTIFICATION_EVENT_ACTION))
    }
  }

  @After
  fun closeTheApp() {
    app.currentState = Lifecycle.State.CREATED
  }

  private fun openTheApp() {
    app.currentState = Lifecycle.State.RESUMED
  }

  private fun arrive(id: String) {
    val push = Intent("com.google.android.c2dm.intent.RECEIVE")
      .putExtra("google.message_id", id)
      .putExtra("gcm.n.e", "1")
      .putExtra("gcm.n.title", "Checkout is down")
      .putExtra("gcm.n.android_channel_id", "oncall_critical")

    Robolectric.buildService(PageMessagingService::class.java).create().get().handleIntent(push)
  }

  /** The pages in the shade, by the id of their push. */
  private fun shade(): List<String> = manager.activeNotifications.map { it.tag }

  /** The pushes Expo was told of, which it hands to JavaScript. */
  private fun toldExpo(): List<Notification> =
    shadowOf(context).broadcastIntents
      .filter { it.getStringExtra(NotificationsService.EVENT_TYPE_KEY) == "receive" }
      .mapNotNull { IntentCompat.getParcelableExtra(it, NotificationsService.NOTIFICATION_KEY, Notification::class.java) }

  @Test
  fun aPageIsDrawnWhileTheAppIsClosed() {
    arrive("closed")

    assertEquals(listOf("closed"), shade())
    assertEquals(0, toldExpo().size)
  }

  @Test
  fun aPageIsDrawnWhileTheAppOpens() {
    openTheApp()

    arrive("opening")

    assertEquals(listOf("opening"), shade())
  }

  @Test
  fun anOpenAppHearsOfAPageAndDoesNotDrawItAgain() {
    openTheApp()
    arrive("open")
    val told = toldExpo().single()
    assertEquals("open", told.notificationRequest.identifier)
    manager.cancelAll()

    // JavaScript answers that the page is to be shown.
    runBlocking { PagePresentationDelegate(context).present(told, null) }

    assertEquals(emptyList<String>(), shade())
  }

  @Test
  fun aPageThatArrivesTwiceIsDrawnOnce() {
    openTheApp()
    arrive("twice")
    manager.cancelAll()

    arrive("twice")

    assertEquals(emptyList<String>(), shade())
    assertEquals(1, toldExpo().size)
  }
}
