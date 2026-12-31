package com.oneuptime.unifiedpush

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.ActivityInfo
import android.net.Uri
import android.os.Looper
import android.util.Base64
import com.google.crypto.tink.apps.fixed_webpush.WebPushHybridEncrypt
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withContext
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.unifiedpush.android.connector.data.PublicKeySet
import org.unifiedpush.android.connector.data.PushEndpoint
import org.unifiedpush.android.connector.data.PushMessage
import java.security.Security

private const val PUSH_APP = "io.heckel.ntfy"
private const val TO_PUSH_APP = "org.unifiedpush.android.distributor"
private const val FROM_PUSH_APP = "org.unifiedpush.android.connector"
private const val ADDRESS = "https://ntfy.example.com/upaBcDeFgHiJkL?up=1"
private const val PAGE = """{"title":"Checkout is down","body":"Incident 7","data":{},"channelId":"oncall_critical"}"""
private const val LOST = "Pages no longer reach this phone"

/** This phone, as its push app and the server see it. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], instrumentedPackages = ["com.oneuptime.pagealarm"])
class PagePushReceiverTest {
  private val context = RuntimeEnvironment.getApplication()
  private val manager = context.getSystemService(NotificationManager::class.java)

  @Before
  fun setUpThePhone() {
    Security.addProvider(FakeAndroidKeyStore())
    // As Android comes: Do Not Disturb would let alarms through.
    shadowOf(manager).setConsolidatedNotificationPolicy(
      NotificationManager.Policy(NotificationManager.Policy.PRIORITY_CATEGORY_ALARMS, 0, 0)
    )
    // The app creates this one when it starts.
    manager.createNotificationChannel(NotificationChannel("oncall_high", "High", NotificationManager.IMPORTANCE_HIGH))

    val heard = IntentFilter()
    listOf("MESSAGE", "NEW_ENDPOINT", "REGISTRATION_FAILED", "UNREGISTERED")
      .forEach { heard.addAction("$FROM_PUSH_APP.$it") }
    context.registerReceiver(PagePushReceiver(), heard, Context.RECEIVER_EXPORTED)
    val removed = IntentFilter(Intent.ACTION_PACKAGE_FULLY_REMOVED).apply { addDataScheme("package") }
    context.registerReceiver(PagePushReceiver(), removed, Context.RECEIVER_EXPORTED)
  }

  private fun shade(): List<String> = manager.activeNotifications.map {
    it.notification.extras.getString(Notification.EXTRA_TITLE).orEmpty()
  }

  private fun installPushApp() = shadowOf(context.packageManager).run {
    val receiver = ActivityInfo().apply {
      packageName = PUSH_APP
      name = "Receiver"
      exported = true
    }
    addOrUpdateReceiver(receiver)
    addIntentFilterForReceiver(ComponentName(PUSH_APP, "Receiver"), IntentFilter("$TO_PUSH_APP.REGISTER"))
  }

  private fun removePushApp() {
    shadowOf(context.packageManager).removeReceiver(ComponentName(PUSH_APP, "Receiver"))
    deliver(Intent(Intent.ACTION_PACKAGE_FULLY_REMOVED, Uri.parse("package:$PUSH_APP")))
  }

  private fun deliver(intent: Intent) {
    context.sendBroadcast(intent)
    // Twice, since the library sends a broadcast of its own when the push app is gone.
    repeat(2) {
      shadowOf(Looper.getMainLooper()).idle()
      // Until the registration's thread, where the receiver works, is done with it.
      runBlocking { withContext(Registration.thread) {} }
    }
  }

  /** The secret token the app last registered with, which every message of the push app carries. */
  private fun secret(): String? = shadowOf(context).broadcastIntents
    .lastOrNull { it.action == "$TO_PUSH_APP.REGISTER" && it.`package` == PUSH_APP }
    ?.getStringExtra("token")

  private fun fromPushApp(action: String, secret: String, fill: Intent.() -> Unit = {}) {
    val intent = Intent("$FROM_PUSH_APP.$action").setPackage(context.packageName).putExtra("token", secret)
    deliver(intent.apply(fill))
  }

  /** Registers, with a push app that gives [address], and returns the token for the server. */
  private fun register(address: String): JSONObject = runBlocking {
    shadowOf(context).clearBroadcastIntents()
    val request = async(Dispatchers.IO) { Registration.request(context, null) }
    repeat(500) { if (secret() == null) Thread.sleep(20) }
    fromPushApp("NEW_ENDPOINT", secret()!!) { putExtra("endpoint", address) }

    JSONObject(request.await()!!)
  }

  /** As the server does it, with the keys of the token it was given. */
  private fun encrypt(page: String, keys: JSONObject): ByteArray {
    fun bytes(name: String) = Base64.decode(keys.getString(name), Base64.URL_SAFE)

    return WebPushHybridEncrypt.Builder()
      .withAuthSecret(bytes("auth"))
      .withRecipientPublicKey(bytes("p256dh"))
      .build()
      .encrypt(page.toByteArray(), null)
  }

  // One test, because the library keeps its database open for as long as the process lives.
  @Test
  fun aPhoneIsPagedFromItsRegistrationUntilThePushAppEndsItOrIsRemoved() {
    var timesLost = 0
    Registration.onLost = { timesLost++ }
    assertNull("There is no push app", runBlocking { Registration.request(context, null) })

    installPushApp()
    val token = register(ADDRESS)
    assertEquals(ADDRESS, token.getString("endpoint"))

    val keys = token.getJSONObject("keys")
    fromPushApp("MESSAGE", secret()!!) { putExtra("bytesMessage", encrypt(PAGE, keys)) }
    assertEquals(listOf("Checkout is down"), shade())
    assertEquals("oncall_alarm", manager.activeNotifications.single().notification.channelId)

    assertEquals(token.toString(), register(ADDRESS).toString())
    assertEquals(0, timesLost)

    fromPushApp("UNREGISTERED", secret()!!)
    assertEquals(setOf("Checkout is down", LOST), shade().toSet())
    assertEquals(1, timesLost)

    val next = register("$ADDRESS&next")
    assertEquals(listOf("Checkout is down"), shade())
    assertNotEquals(keys.getString("auth"), next.getJSONObject("keys").getString("auth"))

    removePushApp()
    assertEquals(setOf("Checkout is down", LOST), shade().toSet())
    assertEquals(2, timesLost)
  }

  @Test
  fun whatWasNotEncryptedForThisPhoneIsNotShown() {
    val message = PushMessage(PAGE.toByteArray(), decrypted = false)

    PagePushReceiver().onMessage(context, message, "default")

    assertEquals(emptyList<String>(), shade())
  }

  @Test
  fun anAddressThatChangesUnaskedIsSaidOnce() {
    val moved = PushEndpoint("https://ntfy.example.com/upElsewhere?up=1", PublicKeySet("p256dh", "auth"), false)

    PagePushReceiver().onNewEndpoint(context, moved, "default")
    assertEquals(listOf(LOST), shade())
    manager.cancelAll()

    PagePushReceiver().onNewEndpoint(context, moved, "default")
    assertEquals(emptyList<String>(), shade())
  }
}
