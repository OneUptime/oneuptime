package com.oneuptime.pagealarm

import android.app.NotificationChannel
import android.app.NotificationManager
import android.content.ContentResolver
import android.content.Context
import android.graphics.Color
import android.media.AudioAttributes
import android.net.Uri
import android.os.Build
import android.provider.Settings
import android.util.Log
import androidx.annotation.RequiresApi

private const val TAG = "OneUptimePageAlarm"
private val VIBRATION = longArrayOf(0, 500, 250, 500, 250, 500)

/** The channel a page is posted on now, and whether it is posted as an alarm. */
internal class PageRoute(val channel: NotificationChannel, val isAlarm: Boolean)

/**
 * The channels critical pages play on.
 *
 * The server names `oncall_critical…` in a push, and always has. Up to 1.8.0 the app made those channels itself, and
 * a silenced phone silenced them: their audio attributes asked for enforced audibility, which moves the sound from
 * the alarm volume to a system one that follows the ringer - and Android never lets an app change a channel's sound,
 * not even by deleting the channel and making it again. So each has a successor under an id of its own
 * (`oncall_alarm…`), made here rather than in JavaScript: the first page after an update can arrive before the app is
 * opened, and has to find it.
 */
@RequiresApi(Build.VERSION_CODES.O)
internal class AlarmChannels(private val context: Context) {
  private val manager = context.getSystemService(NotificationManager::class.java)

  /** Every alarm channel, made or brought up to date. Safe to call at any time, any number of times. */
  fun prepare() {
    ALARM_SOUNDS.forEach { alarm(it) }
  }

  /**
   * The channel that plays [sound] as an alarm. What a person changed on the channel it succeeds is kept, and that
   * channel is taken away once this one is there - but never while a page is showing on it, which Android would take
   * away with it.
   *
   * It is written every time because Android settles a channel's Do Not Disturb bypass when the app writes it: that
   * is what turns the bypass on after somebody granted Do Not Disturb access. Everything else a person changed on it
   * stays as they left it.
   */
  fun alarm(sound: AlarmSound): NotificationChannel = synchronized(lock) {
    val predecessor = manager.getNotificationChannel(sound.criticalChannelId)
    val isNew = manager.getNotificationChannel(sound.alarmChannelId) == null

    val channel = write(sound, isNew, predecessor)

    if (predecessor != null && !isShowingPage(predecessor)) {
      manager.deleteNotificationChannel(predecessor.id)
    }
    channel
  }

  /** Where a page with [sound] goes, with the phone as it is now ([ringsAsAlarm]). */
  fun route(sound: AlarmSound): PageRoute {
    val alarm = alarm(sound)

    return if (ringsAsAlarm(readPhone(context), readChannel(context, alarm))) {
      PageRoute(alarm, isAlarm = true)
    } else {
      standIn(sound)
    }
  }

  /**
   * Where a page goes that cannot go to the alarm channel now: the same page as an ordinary notification that may
   * interrupt Do Not Disturb. Its channel is made the first time it is needed, so most phones never have one, and
   * plays the app's own sound, which Android can never refuse.
   */
  fun standIn(sound: AlarmSound): PageRoute = synchronized(lock) {
    val alarm = manager.getNotificationChannel(sound.alarmChannelId)
    val channel = define(sound.ringerChannelId, "${channelName(sound)} (while alarms are silenced)").apply {
      description = "Used only while your phone silences alarms, so that on-call pages still make a sound."
      setSound(soundUri(sound), attributes(AudioAttributes.USAGE_NOTIFICATION))
      if (alarm != null) {
        keepSettings(alarm)
      }
    }
    PageRoute(create(channel), isAlarm = false)
  }

  private fun write(sound: AlarmSound, isNew: Boolean, predecessor: NotificationChannel?): NotificationChannel {
    val channel = define(sound.alarmChannelId, channelName(sound)).apply {
      description = "Urgent on-call pages. They play as an alarm, at your phone's alarm volume."
      setSound(soundUri(sound), attributes(AudioAttributes.USAGE_ALARM))
    }

    if (isNew && predecessor != null) {
      channel.keepSettings(predecessor)
      channel.keepSound(predecessor)
    }
    return create(channel)
  }

  private fun create(channel: NotificationChannel): NotificationChannel {
    manager.createNotificationChannel(channel)
    return manager.getNotificationChannel(channel.id) ?: channel
  }

  private fun define(id: String, name: String) =
    NotificationChannel(id, name, NotificationManager.IMPORTANCE_MAX).apply {
      setBypassDnd(true)
      vibrationPattern = VIBRATION
      enableLights(true)
      lightColor = Color.RED
      setShowBadge(true)
    }

  private fun channelName(sound: AlarmSound) =
    if (sound.title == null) "Critical On-Call Alerts" else "Critical On-Call Alerts: ${sound.title}"

  /*
   * No flags: FLAG_AUDIBILITY_ENFORCED would take the sound off the alarm volume again.
   */
  private fun attributes(usage: Int) =
    AudioAttributes.Builder()
      .setUsage(usage)
      .setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION)
      .build()

  private fun soundUri(sound: AlarmSound): Uri =
    if (sound.file == null) {
      Settings.System.DEFAULT_NOTIFICATION_URI
    } else {
      // By name, not by resource id: a channel keeps this address for good, and ids change with every build.
      Uri.Builder()
        .scheme(ContentResolver.SCHEME_ANDROID_RESOURCE)
        .authority(context.packageName)
        .appendPath("raw")
        .appendPath(sound.file)
        .build()
    }

  /*
   * Channels are made at the highest importance, vibrating and with a badge: anything else is what the person chose in
   * the phone's settings, "silent" and "off" included.
   *
   * Not whether it interrupts Do Not Disturb. A channel changed before the app had Do Not Disturb access could never be
   * given it, and the switch in the app is where a person says that pages may interrupt.
   */
  private fun NotificationChannel.keepSettings(other: NotificationChannel) {
    importance = other.importance
    enableVibration(other.shouldVibrate())
    setShowBadge(other.canShowBadge())
  }

  /* The sound too, when it is not one of the app's own: none, or a file of the person's that this app may play. */
  private fun NotificationChannel.keepSound(other: NotificationChannel) {
    val chosen = other.sound
    val isAppSound = chosen == Settings.System.DEFAULT_NOTIFICATION_URI || chosen?.authority == context.packageName

    if (chosen == null || (!isAppSound && canPlay(chosen))) {
      setSound(chosen, attributes(AudioAttributes.USAGE_ALARM))
    }
  }

  private fun canPlay(sound: Uri): Boolean =
    try {
      context.contentResolver.openAssetFileDescriptor(sound, "r").use { it != null }
    } catch (error: Exception) {
      Log.w(TAG, "Could not keep the sound $sound", error)
      false
    }

  private fun isShowingPage(channel: NotificationChannel) =
    manager.activeNotifications.any { it.notification.channelId == channel.id }

  private companion object {
    // A page and the app itself may both be preparing the channels.
    val lock = Any()
  }
}
