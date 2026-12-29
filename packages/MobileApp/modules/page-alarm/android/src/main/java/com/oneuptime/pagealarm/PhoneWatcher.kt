package com.oneuptime.pagealarm

import android.app.NotificationManager
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.database.ContentObserver
import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import androidx.core.content.ContextCompat

/** The setting Android keeps the alarm volume in, one for each output: `volume_alarm_speaker`. */
private const val ALARM_VOLUME_SETTING = "volume_alarm"

/** Calls [onChange] when the phone's sound mode, alarm volume or Do Not Disturb changes, from [start] to [stop]. */
internal class PhoneWatcher(private val onChange: () -> Unit) {
  private var stopWatching: (() -> Unit)? = null

  fun start(context: Context) {
    stop()

    /*
     * The settings behind both, since no broadcast will do: the one for the sound mode is not sent for a change made
     * while Do Not Disturb is on, and there is none for a volume.
     */
    val soundMode = Settings.Global.getUriFor(Settings.Global.MODE_RINGER)
    val sound = object : ContentObserver(Handler(Looper.getMainLooper())) {
      override fun onChange(selfChange: Boolean, uri: Uri?) {
        if (uri == soundMode || uri?.lastPathSegment?.startsWith(ALARM_VOLUME_SETTING) == true) {
          this@PhoneWatcher.onChange()
        }
      }
    }
    context.contentResolver.registerContentObserver(soundMode, false, sound)
    context.contentResolver.registerContentObserver(Settings.System.CONTENT_URI, true, sound)

    val doNotDisturb = object : BroadcastReceiver() {
      override fun onReceive(context: Context, intent: Intent) = onChange()
    }
    val changes = IntentFilter(NotificationManager.ACTION_INTERRUPTION_FILTER_CHANGED).apply {
      addAction(NotificationManager.ACTION_NOTIFICATION_POLICY_CHANGED)
    }
    ContextCompat.registerReceiver(context, doNotDisturb, changes, ContextCompat.RECEIVER_NOT_EXPORTED)

    stopWatching = {
      context.contentResolver.unregisterContentObserver(sound)
      context.unregisterReceiver(doNotDisturb)
    }
  }

  fun stop() {
    stopWatching?.invoke()
    stopWatching = null
  }
}
