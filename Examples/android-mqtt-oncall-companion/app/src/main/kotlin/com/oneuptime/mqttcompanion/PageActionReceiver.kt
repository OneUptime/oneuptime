package com.oneuptime.mqttcompanion

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.util.Log
import com.oneuptime.mqttcompanion.core.ActionClient
import com.oneuptime.mqttcompanion.core.ActionOutcome
import java.util.concurrent.Executors

/**
 * Handles 1-tap Acknowledge, Escalate, and Resolve notification button presses
 * by POSTing to the 7-day signed OneUptime action URL validated against the
 * MDM-configured base URL.
 */
class PageActionReceiver : BroadcastReceiver() {

    companion object {
        private const val TAG = "OneUptimePageAction"
        const val EXTRA_NOTIFICATION_ID = "notification_id"
        const val EXTRA_ACTION_URL = "action_url"
        const val EXTRA_ACTION_LABEL = "action_label"
        const val EXTRA_ORIGINAL_TITLE = "original_title"

        private val executor = Executors.newSingleThreadExecutor()
    }

    override fun onReceive(context: Context, intent: Intent) {
        val notificationId = intent.getIntExtra(EXTRA_NOTIFICATION_ID, -1)
        val actionUrl = intent.getStringExtra(EXTRA_ACTION_URL)
        val actionLabel = intent.getStringExtra(EXTRA_ACTION_LABEL) ?: "Action"
        val originalTitle = intent.getStringExtra(EXTRA_ORIGINAL_TITLE) ?: "OneUptime On-Call"

        if (notificationId == -1 || actionUrl.isNullOrBlank()) {
            return
        }

        val pendingResult = goAsync()
        val appContext = context.applicationContext

        executor.execute {
            try {
                val config = ManagedConfigReader.load(appContext)
                val client = ActionClient(
                    configuredBaseUrl = config.oneUptimeBaseUrl,
                    customCaPem = config.customCaPem,
                )
                val outcome = client.execute(actionUrl)
                OnCallNotificationHelper.updateNotificationAfterAction(
                    context = appContext,
                    notificationId = notificationId,
                    originalTitle = originalTitle,
                    outcome = outcome,
                )
            } catch (ex: Exception) {
                Log.e(TAG, "Failed to execute $actionLabel action: ${ex.message}")
                OnCallNotificationHelper.updateNotificationAfterAction(
                    context = appContext,
                    notificationId = notificationId,
                    originalTitle = originalTitle,
                    outcome = ActionOutcome(
                        success = false,
                        resultCode = null,
                        displayMessage = "$actionLabel failed: ${ex.message ?: "network error"}",
                        httpStatus = 0,
                    ),
                )
            } finally {
                pendingResult.finish()
            }
        }
    }
}
