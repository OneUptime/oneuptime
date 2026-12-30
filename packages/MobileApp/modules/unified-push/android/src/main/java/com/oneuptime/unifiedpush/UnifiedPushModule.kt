package com.oneuptime.unifiedpush

import android.content.Context
import android.content.pm.PackageManager
import com.oneuptime.pagealarm.ArrivedPush
import expo.modules.kotlin.exception.Exceptions
import expo.modules.kotlin.functions.Coroutine
import expo.modules.kotlin.modules.Module
import expo.modules.kotlin.modules.ModuleDefinition
import org.unifiedpush.android.connector.UnifiedPush

private const val REGISTRATION_LOST_EVENT = "registrationLost"

/**
 * What JavaScript asks of UnifiedPush (src/notifications/unifiedPush.ts): whether this phone needs it, and to register
 * and unregister. `registrationLost` says that it has to register again. The pages do not come through here.
 */
class UnifiedPushModule : Module() {
  private val context: Context
    get() = appContext.reactContext ?: throw Exceptions.ReactContextLost()

  override fun definition() = ModuleDefinition {
    Name("OneUptimeUnifiedPush")

    Events(REGISTRATION_LOST_EVENT)

    /** Whether Google's push service is on this phone, asked as Firebase asks before it registers one. */
    AsyncFunction("hasGooglePush") {
      context.packageManager.checkPermission(
        "com.google.android.c2dm.permission.SEND",
        "com.google.android.gms"
      ) == PackageManager.PERMISSION_GRANTED
    }

    AsyncFunction("hasPushApp") {
      UnifiedPush.getDistributors(context).isNotEmpty()
    }

    /** [mayAsk]: whether to have the person choose a push app when there is more than one. */
    AsyncFunction("register") Coroutine { mayAsk: Boolean ->
      // Android asks over an app that is on the screen, and nowhere else.
      val activity = appContext.currentActivity.takeIf { mayAsk && ArrivedPush.isAppOpen(context) }
      Registration.request(context, activity)
    }

    AsyncFunction("unregister") Coroutine { ->
      Registration.end(context)
    }

    OnStartObserving(REGISTRATION_LOST_EVENT) {
      Registration.onLost = { sendEvent(REGISTRATION_LOST_EVENT) }
    }

    OnStopObserving(REGISTRATION_LOST_EVENT) {
      Registration.onLost = null
    }

    OnDestroy {
      Registration.onLost = null
    }
  }
}
