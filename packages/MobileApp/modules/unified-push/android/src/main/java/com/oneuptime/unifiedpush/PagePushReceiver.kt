package com.oneuptime.unifiedpush

import android.content.Context
import android.content.Intent
import android.util.Log
import com.oneuptime.pagealarm.ArrivedPush
import org.unifiedpush.android.connector.FailedReason
import org.unifiedpush.android.connector.MessagingReceiver
import org.unifiedpush.android.connector.UnifiedPush
import org.unifiedpush.android.connector.data.PushEndpoint
import org.unifiedpush.android.connector.data.PushMessage

private const val TAG = "OneUptimeUnifiedPush"

/**
 * Hears from the push app: a page has arrived, or this phone's [Registration] has changed. And from Android: an app was
 * removed, which may have been the push app.
 *
 * The library would hand a page on to a service, once its own receiver is done and nothing keeps the phone awake. This
 * receiver is done, and says so to the push app, when the page is in the shade.
 */
class PagePushReceiver : MessagingReceiver() {
  override fun onReceive(context: Context, intent: Intent) {
    val delivery = goAsync()

    Registration.thread.executor.execute {
      try {
        if (intent.action == Intent.ACTION_PACKAGE_FULLY_REMOVED) {
          // Looks whether the push app is still there, and has onUnregistered called if it is not.
          UnifiedPush.getSavedDistributor(context)
        } else {
          super.onReceive(context, intent)
        }
      } catch (error: Exception) {
        Log.e(TAG, "Could not handle ${intent.action}", error)
      } finally {
        delivery.finish()
      }
    }
  }

  override fun onMessage(context: Context, message: PushMessage, instance: String) {
    // Anybody who learns the address can send something there. Only the server has the keys to encrypt it with.
    if (message.decrypted) {
      ArrivedPush.show(context, readPage(message.content.decodeToString()))
    }
  }

  override fun onNewEndpoint(context: Context, endpoint: PushEndpoint, instance: String) =
    Registration.granted(context, endpoint)

  override fun onRegistrationFailed(context: Context, reason: FailedReason, instance: String) {
    Log.w(TAG, "The push app refused the registration: $reason")
    Registration.refused()
  }

  override fun onUnregistered(context: Context, instance: String) = Registration.lost(context)
}
