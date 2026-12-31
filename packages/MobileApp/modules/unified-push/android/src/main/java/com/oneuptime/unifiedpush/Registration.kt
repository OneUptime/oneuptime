package com.oneuptime.unifiedpush

import android.app.Activity
import android.content.Context
import androidx.core.content.edit
import com.oneuptime.pagealarm.ArrivedPush
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExecutorCoroutineDispatcher
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import org.json.JSONObject
import org.unifiedpush.android.connector.UnifiedPush
import org.unifiedpush.android.connector.data.PushEndpoint
import org.unifiedpush.android.connector.data.ResolvedDistributor
import java.util.concurrent.Executors

/** ntfy answers at once. A push app that asks its server first takes longer. */
private const val ANSWER_LIMIT_MS = 15_000L

private const val STORE = "unified_push"
private const val ENDPOINT = "endpoint"
private const val LOST_NOTICE = "unified-push-lost"

/**
 * This phone's registration with the push app: the address the server sends pages to, and the keys it encrypts them
 * with. What the app asks for and what [PagePushReceiver] hears is done on one [thread], one after the other.
 */
internal object Registration {
  val thread: ExecutorCoroutineDispatcher = Executors.newSingleThreadExecutor().asCoroutineDispatcher()

  /** Has the app register again. */
  var onLost: (() -> Unit)? = null

  private var answer: CompletableDeferred<String?>? = null

  /**
   * Registers with the push app, or makes sure that this phone still is, and returns the token the server pages it
   * with. Null without a push app, or when it does not do it. With more than one, Android asks the person which to use,
   * over the app's [activity].
   */
  suspend fun request(context: Context, activity: Activity?): String? {
    val asked = CompletableDeferred<String?>()

    withContext(thread) {
      if (choosePushApp(context, activity)) {
        answer = asked
        UnifiedPush.register(context)
      } else {
        asked.complete(null)
      }
    }

    // Cancelled, so that an answer after this time counts as news and not as the answer.
    return withTimeoutOrNull(ANSWER_LIMIT_MS) { asked.await() }.also { asked.cancel() }
  }

  suspend fun end(context: Context) = withContext(thread) {
    UnifiedPush.unregister(context)
    store(context).edit { clear() }
    ArrivedPush.dismiss(context, LOST_NOTICE)
  }

  /** The push app says where the server reaches this phone. */
  fun granted(context: Context, endpoint: PushEndpoint) {
    val keys = endpoint.pubKeySet

    if (keys == null) {
      // Android has lost the key that protects them. Without a registration the next request makes new ones.
      UnifiedPush.unregister(context)
      lost(context)
      return
    }

    val token = JSONObject()
      .put("endpoint", endpoint.url)
      .put("keys", JSONObject().put("p256dh", keys.pubKey).put("auth", keys.auth))
      .toString()
    val isNew = store(context).getString(ENDPOINT, null) != endpoint.url
    store(context).edit { putString(ENDPOINT, endpoint.url) }

    if (answer?.complete(token) == true) {
      ArrivedPush.dismiss(context, LOST_NOTICE)
    } else if (isNew) {
      lost(context)
    }
  }

  fun refused() {
    answer?.complete(null)
  }

  /**
   * The push app has ended the registration or moved it to another address, or is gone. The server does not notice, and
   * goes on sending pages to where nobody is. So the person is told, until the app has registered again.
   */
  fun lost(context: Context) {
    val whatToDo = if (UnifiedPush.getDistributors(context).isEmpty()) {
      "Install a push app, such as ntfy, then open OneUptime On-Call."
    } else {
      "Open OneUptime On-Call to connect it to your push app again."
    }

    ArrivedPush.show(context, push(id = LOST_NOTICE, title = "Pages no longer reach this phone", text = whatToDo))
    onLost?.invoke()
  }

  private suspend fun choosePushApp(context: Context, activity: Activity?): Boolean {
    if (UnifiedPush.getSavedDistributor(context) != null) {
      return true
    }

    return when (val found = UnifiedPush.resolveDefaultDistributor(context)) {
      is ResolvedDistributor.Found -> {
        UnifiedPush.saveDistributor(context, found.packageName)
        true
      }
      ResolvedDistributor.ToSelect -> activity != null && askForPushApp(activity)
      ResolvedDistributor.NoneAvailable -> false
    }
  }

  private suspend fun askForPushApp(activity: Activity): Boolean {
    val chosen = CompletableDeferred<Boolean>()
    UnifiedPush.tryUseDefaultDistributor(activity) { chosen.complete(it) }
    return chosen.await()
  }

  private fun store(context: Context) = context.getSharedPreferences(STORE, Context.MODE_PRIVATE)
}
