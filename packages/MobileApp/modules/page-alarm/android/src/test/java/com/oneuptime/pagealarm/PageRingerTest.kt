package com.oneuptime.pagealarm

import android.app.Notification
import android.app.NotificationManager
import android.os.Looper
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.shadows.ShadowSystemClock
import org.robolectric.util.ReflectionHelpers
import java.time.Duration

/** Whether Android would keep [notification] silent: what it asks itself before it plays a notification's sound. */
internal fun isSilent(notification: Notification): Boolean =
  ReflectionHelpers.callInstanceMethod(notification, "suppressAlertingDueToGrouping")

internal fun repeats(notification: Notification): Boolean =
  notification.flags and Notification.FLAG_INSISTENT != 0

/**
 * A page that rings until it is answered, read by Android's own notification code. Robolectric runs that code; the
 * other unit tests have only stubs of it.
 */
@RunWith(RobolectricTestRunner::class)
// Android 15 is the newest that runs on the Java this app is built with. Our classes are named to share the test's clock.
@Config(sdk = [35], instrumentedPackages = ["com.oneuptime.pagealarm"])
class PageRingerTest {
  private val context = RuntimeEnvironment.getApplication()
  private val manager = context.getSystemService(NotificationManager::class.java)
  private val ringer = PageRinger(context)

  private fun page(): Notification =
    Notification.Builder(context, "oncall_alarm")
      .setSmallIcon(android.R.drawable.ic_dialog_alert)
      .setContentTitle("Checkout is down")
      .setCategory(Notification.CATEGORY_ALARM)
      .build()

  private fun ring(id: String): Notification =
    ringer.untilAnswered(page(), id, 0).also { manager.notify(id, 0, it) }

  /** The pages in the shade, by the id they were posted under. */
  private fun shade(): Map<String, Notification> = manager.activeNotifications.associate { it.tag to it.notification }

  /** What Android does when a page's time is up, or somebody swipes it away: the page goes, and its delete intent is sent. */
  private fun takeAway(id: String) {
    val gone = shade().getValue(id)
    manager.cancel(id, 0)
    RingLimitReceiver().onReceive(context, shadowOf(gone.deleteIntent).savedIntent)
  }

  private fun pass(time: Duration) = shadowOf(Looper.getMainLooper()).idleFor(time)

  @Test
  fun aPageThatRingsUntilItIsAnsweredMakesItsSoundAndRepeatsIt() {
    val page = ring("page-1")

    assertFalse("Android would keep the page silent", isSilent(page))
    assertTrue(repeats(page))
    assertEquals(Notification.CATEGORY_ALARM, page.category)
    assertEquals("oncall_alarm", page.channelId)
    assertTrue(ringer.isRinging())
  }

  @Test
  fun afterTenMinutesThePageIsBackInTheShadeWithoutASound() {
    val page = ring("page-1")
    assertEquals(Duration.ofMinutes(10).toMillis(), page.timeoutAfter)

    ShadowSystemClock.advanceBy(Duration.ofMinutes(10))
    takeAway("page-1")

    val back = shade().getValue("page-1")
    assertTrue(isSilent(back))
    assertFalse(repeats(back))
    assertEquals("Checkout is down", back.extras.getString(Notification.EXTRA_TITLE))
    assertEquals("no second limit", 0L, back.timeoutAfter)
    assertNull(back.deleteIntent)
    assertFalse(ringer.isRinging())
  }

  @Test
  fun aPageSwipedAwayWhileItRingsStaysAwayAndEndsTheRinging() {
    ring("page-1")
    ring("page-2")

    ShadowSystemClock.advanceBy(Duration.ofMinutes(9))
    takeAway("page-1")

    assertEquals(setOf("page-2"), shade().keys)
    assertFalse(ringer.isRinging())
  }

  @Test
  fun aPageWhoseTimeIsUpDoesNotEndTheRingingOfALaterOne() {
    ring("page-1")
    ShadowSystemClock.advanceBy(Duration.ofMinutes(5))
    ring("page-2")

    ShadowSystemClock.advanceBy(Duration.ofMinutes(5))
    takeAway("page-1")

    assertTrue(isSilent(shade().getValue("page-1")))
    assertTrue(repeats(shade().getValue("page-2")))
    assertFalse(isSilent(shade().getValue("page-2")))
  }

  @Test
  fun aButtonUnderOnePageEndsTheRingingAndLeavesEveryPageInTheShade() {
    ring("page-1")
    ring("page-2")

    ringer.silence()

    assertEquals(setOf("page-1", "page-2"), shade().keys)
    assertTrue(shade().values.all { isSilent(it) && !repeats(it) })
    assertFalse(ringer.isRinging())
  }

  @Test
  fun aTapOnAPageEndsTheRingingAndTakesOnlyThatPageAway() {
    ring("page-1")
    ring("page-2")

    ringer.silence(tapped = "page-1")

    assertEquals(setOf("page-2"), shade().keys)
    assertFalse(ringer.isRinging())
  }

  @Test
  fun somebodyWhoUsesTheAppEndsTheRinging() {
    ring("page-1")
    pass(Duration.ofSeconds(20))

    ringer.appIsUsed()
    pass(Duration.ofSeconds(1))

    assertTrue(isSilent(shade().getValue("page-1")))
    assertFalse(ringer.isRinging())
  }

  @Test
  fun aTouchDoesNotTakeAwayAPageThatHasJustAppeared() {
    ring("page-1")
    pass(Duration.ofSeconds(1))

    ringer.appIsUsed()
    pass(Duration.ofSeconds(4))
    assertTrue("its banner is still shown", ringer.isRinging())

    pass(Duration.ofSeconds(2))
    assertFalse(ringer.isRinging())
  }
}
