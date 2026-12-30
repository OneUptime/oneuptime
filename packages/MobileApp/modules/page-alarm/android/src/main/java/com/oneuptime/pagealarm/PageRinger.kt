package com.oneuptime.pagealarm

import android.annotation.SuppressLint
import android.app.Notification
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.media.AudioAttributes
import android.media.AudioManager
import android.net.Uri
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.os.VibrationEffect
import android.os.Vibrator
import android.service.notification.StatusBarNotification
import androidx.annotation.RequiresApi
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.IntentCompat

/** How long a page rings that nobody answers: as long as an alarm in Android's own Clock. */
private const val LIMIT_MS = 10 * 60 * 1000L

/** How long Android shows the banner of a new page, and a little more. */
private const val BANNER_MS = 6000L

/** By then Android has taken a tapped page away. */
private const val TAPPED_PAGE_GONE_MS = 500L

/** By then Android has ended the sound of a page that went quiet. */
private const val QUIET_MS = 1000L

/** How long the app plays a sound to take it back: Android needs a moment to begin. */
private const val TAKE_BACK_MS = 1000L

private const val PREFERENCES = "oneuptime_page_alarm"
private const val RING_UNTIL_ANSWERED = "ringUntilAnswered"

private const val EXTRA_TAG = "tag"
private const val EXTRA_ID = "id"
private const val EXTRA_PAGE = "page"
private const val EXTRA_ENDS_AT = "endsAt"

/**
 * Keeps a critical page ringing until somebody answers it, for a person who turned that on in the app's settings.
 *
 * Android does the ringing: it repeats the sound and the vibration of a notification marked insistent until the
 * notification goes away or somebody opens the notification shade, with the app closed and the phone asleep. That
 * takes no service and no permission. It never gives up by itself, though, and it does not know that somebody has
 * pressed a button under the page or is using the app. Both are done here.
 */
@RequiresApi(Build.VERSION_CODES.O)
internal class PageRinger(private val context: Context) {
  private val manager = context.getSystemService(NotificationManager::class.java)
  private val preferences = context.getSharedPreferences(PREFERENCES, Context.MODE_PRIVATE)

  /** The person's choice. Kept here because a page arrives, and has to know, while the app is closed. */
  var isOn: Boolean
    get() = preferences.getBoolean(RING_UNTIL_ANSWERED, false)
    set(value) = preferences.edit().putBoolean(RING_UNTIL_ANSWERED, value).apply()

  /**
   * [page], made to ring until it is answered or the limit has passed. It is posted under [tag] and [id].
   *
   * Android takes a notification away when its time is up, and says so with its delete intent. [RingLimitReceiver]
   * then puts the page back without a sound: an unanswered page has to stay in the shade.
   */
  fun untilAnswered(page: Notification, tag: String, id: Int): Notification {
    val limit = Intent(context, RingLimitReceiver::class.java)
      // Extras do not tell two pending intents apart, and every page needs one of its own.
      .setData(Uri.fromParts("page", tag, null))
      .putExtra(EXTRA_TAG, tag)
      .putExtra(EXTRA_ID, id)
      .putExtra(EXTRA_PAGE, silenced(page))
      .putExtra(EXTRA_ENDS_AT, SystemClock.elapsedRealtime() + LIMIT_MS)

    return changed(page)
      .setTimeoutAfter(LIMIT_MS)
      .setDeleteIntent(
        PendingIntent.getBroadcast(context, 0, limit, PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE)
      )
      .build()
      .apply { flags = flags or Notification.FLAG_INSISTENT }
  }

  /** Whether a page is ringing, as far as Android tells: it does not say that somebody opened the shade meanwhile. */
  fun isRinging(): Boolean = ringingPages().isNotEmpty()

  /**
   * Ends the ringing at once and leaves the pages in the shade, except the one somebody has just [tapped]: Android
   * takes that away.
   */
  fun silence(tapped: String? = null) {
    ringingPages().forEach { silence(it, staysInShade = it.tag != tapped) }
  }

  /**
   * Somebody is using the app, which answers every page that rings now. One that has just arrived keeps ringing until
   * its banner has been shown, or a touch meant for the screen would take the page from under their finger.
   */
  fun appIsUsed() {
    ringingPages().forEach { page ->
      val bannerLeft = page.postTime + BANNER_MS - System.currentTimeMillis()

      Handler(Looper.getMainLooper()).postDelayed(
        { ringingPages().find { it.key == page.key && it.postTime == page.postTime }?.let { silence(it) } },
        bannerLeft.coerceIn(TAPPED_PAGE_GONE_MS, BANNER_MS)
      )
    }
  }

  // Taken away and put back: Android goes on ringing for a notification that is only updated to be silent.
  private fun silence(page: StatusBarNotification, staysInShade: Boolean = true) {
    manager.cancel(page.tag, page.id)
    if (staysInShade) {
      manager.notify(page.tag, page.id, silenced(page.notification))
    }
    endLeftovers(page.notification)
  }

  /**
   * Ends what [page] may have left behind when it went quiet. Android ends a sound and a vibration with the
   * notification they belong to, and another app's notification can take them over from a page without replacing them:
   * the sound during a phone call, and before Android 10 on Mute and Vibrate as well; the vibration before Android 16.
   * They would go on until somebody opens the notification shade.
   */
  fun endLeftovers(page: Notification) {
    Handler(Looper.getMainLooper()).postDelayed(
      {
        // Not when a later page rings.
        if (!isRinging()) {
          endVibration()
          if (isAlarmPlaying()) takeSoundBack(page)
        }
      },
      QUIET_MS
    )
  }

  /** An app cannot cancel a vibration of Android's. An alarm that repeats replaces it, and the app can cancel its own. */
  private fun endVibration() {
    // From Android 16 on there is nothing to end, and it would be the vibration of somebody's alarm clock.
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.BAKLAVA) {
      return
    }
    val vibrator = context.getSystemService(Vibrator::class.java)
    val still = VibrationEffect.createWaveform(longArrayOf(1000, 1000), intArrayOf(0, 0), 0)

    @Suppress("DEPRECATION") // Its successor needs Android 13.
    vibrator.vibrate(still, AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_ALARM).build())
    vibrator.cancel()
  }

  private fun isAlarmPlaying(): Boolean =
    context.getSystemService(AudioManager::class.java).activePlaybackConfigurations
      .any { it.audioAttributes.usage == AudioAttributes.USAGE_ALARM }

  /** Shows [page] once more for a moment, with its sound: that belongs to this notification then, and ends with it. */
  private fun takeSoundBack(page: Notification) {
    val brief = Notification.Builder(context, page.channelId)
      .setSmallIcon(page.smallIcon)
      .setContentTitle(page.extras.getCharSequence(Notification.EXTRA_TITLE))
      .setCategory(Notification.CATEGORY_ALARM)
      .setTimeoutAfter(TAKE_BACK_MS)
      .build()

    manager.notify("sound", 0, brief)
  }

  /** The same notification without its sound and vibration, and without a limit. */
  fun silenced(notification: Notification): Notification =
    changed(notification)
      .setTimeoutAfter(0)
      .setDeleteIntent(null)
      // How androidx silences one: its sound is left to the summary of its group, and the group has none.
      .setGroup(NotificationCompat.GROUP_KEY_SILENT)
      .setGroupAlertBehavior(Notification.GROUP_ALERT_SUMMARY)
      .build()
      .apply { flags = flags and Notification.FLAG_INSISTENT.inv() }

  // Of a copy: Android's builder changes the very notification it is given, and the page that rings would become the
  // silent one that is made from it.
  private fun changed(notification: Notification): Notification.Builder =
    Notification.Builder.recoverBuilder(context, notification.clone())

  private fun ringingPages() =
    manager.activeNotifications.filter { it.notification.flags and Notification.FLAG_INSISTENT != 0 }
}

/**
 * Hears that a ringing page has left the shade ([PageRinger.untilAnswered]). One whose time was up is put back without
 * a sound. One that somebody took away stays away, and answers every other page that rings.
 */
@RequiresApi(Build.VERSION_CODES.O)
class RingLimitReceiver : BroadcastReceiver() {
  @SuppressLint("MissingPermission")
  override fun onReceive(context: Context, intent: Intent) {
    val page = IntentCompat.getParcelableExtra(intent, EXTRA_PAGE, Notification::class.java) ?: return
    val ringer = PageRinger(context)

    if (SystemClock.elapsedRealtime() < intent.getLongExtra(EXTRA_ENDS_AT, Long.MAX_VALUE)) {
      ringer.silence()
    } else {
      NotificationManagerCompat.from(context)
        .notify(intent.getStringExtra(EXTRA_TAG), intent.getIntExtra(EXTRA_ID, 0), page)
    }
    ringer.endLeftovers(page)
  }
}
