package com.oneuptime.pagealarm

import android.app.NotificationManager
import android.content.Context
import android.os.Build
import expo.modules.kotlin.exception.Exceptions
import expo.modules.kotlin.modules.Module
import expo.modules.kotlin.modules.ModuleDefinition

private const val PHONE_CHANGE_EVENT = "phoneChange"

/**
 * What JavaScript asks of the alarm channels (src/notifications/pageAlarm.ts): that they are there, and whether a
 * critical page would be heard on this phone now. `phoneChange` says that the answer may have changed.
 */
class PageAlarmModule : Module() {
  private val watcher = PhoneWatcher { sendEvent(PHONE_CHANGE_EVENT) }

  private val context: Context
    get() = appContext.reactContext ?: throw Exceptions.ReactContextLost()

  override fun definition() = ModuleDefinition {
    Name("OneUptimePageAlarm")

    Events(PHONE_CHANGE_EVENT)

    AsyncFunction("prepareChannels") {
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
        AlarmChannels(context).prepare()
      }
    }

    /** For the channel the server names. Null when there is none to read: before Android 8, or not a critical one. */
    AsyncFunction("readPageSound") { criticalChannelId: String ->
      val sound = alarmSoundFor(criticalChannelId)

      if (sound == null || Build.VERSION.SDK_INT < Build.VERSION_CODES.O) {
        null
      } else {
        val channels = AlarmChannels(context)
        // All of them, so that the next sound the person picks already gets through Do Not Disturb.
        channels.prepare()
        val alarm = channels.alarm(sound)
        val phone = readPhone(context)
        val channel = readChannel(context, alarm)

        mapOf(
          "channelId" to alarm.id,
          "bypassesDoNotDisturb" to channel.bypassesDoNotDisturb,
          "hasDoNotDisturbAccess" to
            context.getSystemService(NotificationManager::class.java).isNotificationPolicyAccessGranted,
          "heldBackBy" to heldBackBy(phone, channel)?.reason,
          "isSamsung" to phone.isSamsung
        )
      }
    }

    /** Whether a critical page rings until it is answered. Null before Android 8, where the app plays no alarms. */
    AsyncFunction("readRingsUntilAnswered") {
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) PageRinger(context).isOn else null
    }

    AsyncFunction("setRingsUntilAnswered") { isOn: Boolean ->
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
        PageRinger(context).isOn = isOn
      }
    }

    /** Somebody opened the app, touched it or typed in it: no page has to ring for them any more. */
    AsyncFunction("appIsUsed") {
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
        PageRinger(context).appIsUsed()
      }
    }

    OnStartObserving(PHONE_CHANGE_EVENT) {
      watcher.start(context)
    }

    OnStopObserving(PHONE_CHANGE_EVENT) {
      watcher.stop()
    }

    OnDestroy {
      watcher.stop()
    }
  }
}
