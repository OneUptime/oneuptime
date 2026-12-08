package com.oneuptime.mqttcompanion

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent

/**
 * Restarts the persistent MQTT on-call listener after device reboot or MDM app
 * upgrade whenever broker configuration is present.
 */
class BootCompletedReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val action = intent.action
        if (action != Intent.ACTION_BOOT_COMPLETED && action != Intent.ACTION_MY_PACKAGE_REPLACED) {
            return
        }
        val config = ManagedConfigReader.load(context)
        if (config.isComplete) {
            MqttOnCallForegroundService.start(context)
        }
    }
}
