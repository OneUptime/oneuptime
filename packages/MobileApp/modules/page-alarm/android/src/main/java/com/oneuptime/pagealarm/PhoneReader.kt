package com.oneuptime.pagealarm

import android.app.NotificationChannel
import android.app.NotificationManager
import android.content.Context
import android.media.AudioManager
import android.media.RingtoneManager
import android.os.Build
import android.provider.Settings
import androidx.annotation.RequiresApi

/** The phone as it is now: its sound mode, Do Not Disturb and volumes. None of it needs a permission. */
@RequiresApi(Build.VERSION_CODES.O)
internal fun readPhone(context: Context): PhoneState {
  val manager = context.getSystemService(NotificationManager::class.java)
  val audio = context.getSystemService(AudioManager::class.java)

  return PhoneState(
    notificationsOn = manager.areNotificationsEnabled(),
    ringer = readRinger(context, audio),
    doNotDisturb = when (manager.currentInterruptionFilter) {
      NotificationManager.INTERRUPTION_FILTER_PRIORITY -> DoNotDisturb.PRIORITY
      NotificationManager.INTERRUPTION_FILTER_ALARMS -> DoNotDisturb.ALARMS_ONLY
      NotificationManager.INTERRUPTION_FILTER_NONE -> DoNotDisturb.TOTAL_SILENCE
      else -> DoNotDisturb.OFF
    },
    alarmsAllowed = areAlarmsAllowed(manager),
    // Zero as well while Do Not Disturb or the sound mode mutes them.
    alarmVolume = audio.getStreamVolume(AudioManager.STREAM_ALARM),
    notificationVolume = audio.getStreamVolume(AudioManager.STREAM_NOTIFICATION),
    isSamsung = Build.MANUFACTURER.equals("samsung", ignoreCase = true)
  )
}

/**
 * The phone's sound mode, from the setting Android keeps it in. AudioManager.getRingerMode() answers "silent" for as
 * long as Do Not Disturb is on, whatever the mode is.
 */
private fun readRinger(context: Context, audio: AudioManager): RingerMode =
  when (Settings.Global.getInt(context.contentResolver, Settings.Global.MODE_RINGER, audio.ringerMode)) {
    AudioManager.RINGER_MODE_SILENT -> RingerMode.MUTE
    AudioManager.RINGER_MODE_VIBRATE -> RingerMode.VIBRATE
    else -> RingerMode.SOUND
  }

/** Whether Do Not Disturb lets alarms through, in everything that has it on now. True when Android does not say. */
@RequiresApi(Build.VERSION_CODES.O)
private fun areAlarmsAllowed(manager: NotificationManager): Boolean {
  // Before Android 9, Do Not Disturb had no way to silence alarms alone.
  if (Build.VERSION.SDK_INT < Build.VERSION_CODES.P) {
    return true
  }
  val policy = when {
    Build.VERSION.SDK_INT >= Build.VERSION_CODES.R -> manager.consolidatedNotificationPolicy
    manager.isNotificationPolicyAccessGranted -> manager.notificationPolicy
    else -> return true
  }
  return policy.priorityCategories and NotificationManager.Policy.PRIORITY_CATEGORY_ALARMS != 0
}

@RequiresApi(Build.VERSION_CODES.O)
internal fun readChannel(context: Context, channel: NotificationChannel): ChannelState {
  // Which of the phone's own sounds the channel plays (its notification or alarm sound), or -1 for none of them.
  val phoneSound = RingtoneManager.getDefaultType(channel.sound)
  val isSetToNone = phoneSound != -1 && RingtoneManager.getActualDefaultRingtoneUri(context, phoneSound) == null

  return ChannelState(
    isOn = channel.importance != NotificationManager.IMPORTANCE_NONE,
    makesSound = channel.importance >= NotificationManager.IMPORTANCE_DEFAULT && channel.sound != null && !isSetToNone,
    playsMissingSystemSound = isSetToNone && phoneSound == RingtoneManager.TYPE_NOTIFICATION,
    bypassesDoNotDisturb = channel.canBypassDnd()
  )
}
