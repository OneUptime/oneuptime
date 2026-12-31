package com.oneuptime.pagealarm

/*
 * What a critical page plays on, and whether it is heard. Plain Kotlin with no Android in it, so the JVM tests
 * beside this module hold every rule (android/src/test).
 */

/** The channel the server names for a critical page; one more per alarm sound (Common's AndroidNotificationChannel). */
internal const val CRITICAL_CHANNEL = "oncall_critical"

/** The channel this phone plays that page on: as an alarm. */
internal const val ALARM_CHANNEL = "oncall_alarm"

/** The channel that stands in for it while the phone silences alarms (see [ringsAsAlarm]). */
internal const val RINGER_CHANNEL = "oncall_ringer"

/** Marks a notification as the preview of an alarm sound (src/notifications/criticalAlertSoundPreview.ts). */
internal const val PREVIEW_DATA_KEY = "criticalAlertSoundPreview"

/** One alarm sound: the end of its channels' ids, its name, and the file the app bundles (null: the phone's own sound). */
internal data class AlarmSound(val suffix: String, val title: String?, val file: String?) {
  val criticalChannelId = CRITICAL_CHANNEL + suffix
  val alarmChannelId = ALARM_CHANNEL + suffix
  val ringerChannelId = RINGER_CHANNEL + suffix
}

/** The sounds of src/notifications/criticalAlertSounds.ts, the system default first. */
internal val ALARM_SOUNDS = listOf(
  AlarmSound("", null, null),
  AlarmSound("_klaxon", "Klaxon", "oneuptime_klaxon"),
  AlarmSound("_siren", "Siren", "oneuptime_siren"),
  AlarmSound("_digital", "Digital alarm", "oneuptime_digital"),
  AlarmSound("_smoke_alarm", "Smoke alarm", "oneuptime_smoke_alarm"),
  AlarmSound("_rising", "Rising alarm", "oneuptime_rising")
)

/**
 * The sound of the critical page a push names a channel for, or null when it is not a critical page. A sound this
 * version of the app does not have (a newer server's) is the system default: a page is never left on a channel that
 * does not exist, which Android plays with default settings.
 */
internal fun alarmSoundFor(channelId: String?): AlarmSound? =
  when {
    channelId == null -> null
    channelId == CRITICAL_CHANNEL || channelId.startsWith("${CRITICAL_CHANNEL}_") ->
      ALARM_SOUNDS.find { it.criticalChannelId == channelId } ?: ALARM_SOUNDS.first()
    else -> null
  }

/** Where Android keeps the sounds a person chose for the whole phone: `notification_sound`, `alarm_alert`, `ringtone`. */
private const val PHONE_SOUNDS = "content://settings/system/"

/**
 * Whether a channel's successor keeps its [sound] (null: none): what the person chose, but not what the app itself had
 * given it. [canOpen] says whether the app may open that sound, since Android 9 to 13 refuse a notification with a file
 * the app may not.
 */
internal fun keepsSound(sound: String?, packageName: String, canOpen: () -> Boolean): Boolean =
  when {
    sound == null -> true
    sound == "${PHONE_SOUNDS}notification_sound" || sound.startsWith("android.resource://$packageName/") -> false
    // The phone's alarm sound, say. Android plays it for every app and lets none open it.
    sound.startsWith(PHONE_SOUNDS) -> true
    else -> canOpen()
  }

internal enum class RingerMode { SOUND, VIBRATE, MUTE }

/** Do Not Disturb as it is now. Android calls these all, priority, alarms and none. */
internal enum class DoNotDisturb { OFF, PRIORITY, ALARMS_ONLY, TOTAL_SILENCE }

/** What decides whether a notification is heard on this phone, read just before it matters. */
internal data class PhoneState(
  val notificationsOn: Boolean,
  val ringer: RingerMode,
  val doNotDisturb: DoNotDisturb,
  /** Whether Do Not Disturb lets alarms through. Android's own setting does unless somebody turned it off. */
  val alarmsAllowed: Boolean,
  val alarmVolume: Int,
  val notificationVolume: Int,
  val isSamsung: Boolean
)

/** The parts of a notification channel that decide the same. */
internal data class ChannelState(
  val isOn: Boolean,
  val makesSound: Boolean,
  /** Its sound is the phone's notification sound, and that is set to none. */
  val playsMissingSystemSound: Boolean,
  val bypassesDoNotDisturb: Boolean
)

/**
 * What keeps a critical page from ringing as an alarm now. The names are read by src/notifications/pageAlarm.ts, which
 * tells the person what to do about each.
 */
internal enum class HeldBackBy(val reason: String) {
  NOTIFICATIONS_OFF("notifications-off"),
  CHANNEL_OFF("channel-off"),
  CHANNEL_SILENT("channel-silent"),
  NO_SYSTEM_SOUND("no-system-sound"),
  TOTAL_SILENCE("total-silence"),
  SAMSUNG_MUTE("samsung-mute"),
  SAMSUNG_VIBRATE("samsung-vibrate"),
  ALARMS_SILENCED("alarms-silenced"),
  ALARM_VOLUME("alarm-volume")
}

/*
 * One UI starts no notification sound at all unless the phone is on Sound, alarms included; Android itself lets an
 * alarm sound on Vibrate and on Mute.
 */
private fun samsungStaysSilent(phone: PhoneState): Boolean =
  phone.isSamsung && phone.ringer != RingerMode.SOUND

private fun alarmIsHeard(phone: PhoneState): Boolean =
  phone.alarmVolume > 0 &&
    !samsungStaysSilent(phone) &&
    when (phone.doNotDisturb) {
      DoNotDisturb.OFF, DoNotDisturb.ALARMS_ONLY -> true
      DoNotDisturb.PRIORITY -> phone.alarmsAllowed
      DoNotDisturb.TOTAL_SILENCE -> false
    }

private fun ringerIsHeard(phone: PhoneState, channel: ChannelState): Boolean =
  phone.ringer == RingerMode.SOUND &&
    phone.notificationVolume > 0 &&
    when (phone.doNotDisturb) {
      DoNotDisturb.OFF -> true
      DoNotDisturb.PRIORITY -> channel.bypassesDoNotDisturb
      DoNotDisturb.ALARMS_ONLY, DoNotDisturb.TOTAL_SILENCE -> false
    }

/**
 * Whether a page is posted as an alarm now. Always, but for one case: the phone silences alarms (Do Not Disturb with
 * alarms turned off, or the alarm volume at zero) while a notification that may interrupt still sounds. The page then
 * rings as that notification, as it did before pages were alarms.
 */
internal fun ringsAsAlarm(phone: PhoneState, channel: ChannelState): Boolean =
  alarmIsHeard(phone) || !ringerIsHeard(phone, channel)

/**
 * What keeps a critical page on [channel] from ringing as an alarm now, or null when it rings. The stand-in is not
 * counted: where only that is heard, a page is one change of the sound mode away from silence, and the person can do
 * something about it.
 */
internal fun heldBackBy(phone: PhoneState, channel: ChannelState): HeldBackBy? =
  when {
    !phone.notificationsOn -> HeldBackBy.NOTIFICATIONS_OFF
    !channel.isOn -> HeldBackBy.CHANNEL_OFF
    channel.playsMissingSystemSound -> HeldBackBy.NO_SYSTEM_SOUND
    !channel.makesSound -> HeldBackBy.CHANNEL_SILENT
    alarmIsHeard(phone) -> null
    phone.doNotDisturb == DoNotDisturb.TOTAL_SILENCE -> HeldBackBy.TOTAL_SILENCE
    samsungStaysSilent(phone) ->
      if (phone.ringer == RingerMode.MUTE) HeldBackBy.SAMSUNG_MUTE else HeldBackBy.SAMSUNG_VIBRATE
    phone.doNotDisturb == DoNotDisturb.PRIORITY && !phone.alarmsAllowed -> HeldBackBy.ALARMS_SILENCED
    else -> HeldBackBy.ALARM_VOLUME
  }
