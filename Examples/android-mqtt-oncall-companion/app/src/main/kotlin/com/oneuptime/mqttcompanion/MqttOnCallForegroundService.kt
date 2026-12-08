package com.oneuptime.mqttcompanion

import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.ServiceInfo
import android.net.ConnectivityManager
import android.net.Network
import android.os.Build
import android.os.IBinder
import android.util.Log
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat
import com.oneuptime.mqttcompanion.core.CompanionProcessor
import com.oneuptime.mqttcompanion.core.MinimalMqttClient
import com.oneuptime.mqttcompanion.core.ProcessResult
import com.oneuptime.mqttcompanion.core.ReconnectBackoff
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger

/**
 * Persistent foreground service maintaining an authenticated TLS/mTLS MQTT
 * session to the internal broker with exponential backoff and MDM hot-reload.
 */
class MqttOnCallForegroundService : Service() {

    companion object {
        private const val TAG = "OneUptimeMqttService"
        const val ACTION_STATUS_CHANGED = "com.oneuptime.mqttcompanion.STATUS_CHANGED"
        const val EXTRA_STATUS_TEXT = "status_text"
        const val ACTION_RELOAD = "com.oneuptime.mqttcompanion.RELOAD"

        @Volatile
        var currentStatus: String = "Stopped"
            private set

        private val notificationSeq = AtomicInteger(2000)

        fun start(context: Context) {
            val intent = Intent(context, MqttOnCallForegroundService::class.java)
            ContextCompat.startForegroundService(context, intent)
        }

        fun reload(context: Context) {
            val intent = Intent(context, MqttOnCallForegroundService::class.java).apply {
                action = ACTION_RELOAD
            }
            ContextCompat.startForegroundService(context, intent)
        }
    }

    private val running = AtomicBoolean(false)
    private val wakeLockMonitor = Object()
    @Volatile
    private var activeClient: MinimalMqttClient? = null
    private var workerThread: Thread? = null
    private var networkCallback: ConnectivityManager.NetworkCallback? = null

    private val restrictionsReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context?, intent: Intent?) {
            if (intent?.action == Intent.ACTION_APPLICATION_RESTRICTIONS_CHANGED) {
                Log.i(TAG, "MDM managed configuration changed; reconnecting MQTT client.")
                triggerReconnect()
            }
        }
    }

    override fun onCreate() {
        super.onCreate()
        OnCallNotificationHelper.ensureChannels(this)
        ContextCompat.registerReceiver(
            this,
            restrictionsReceiver,
            IntentFilter(Intent.ACTION_APPLICATION_RESTRICTIONS_CHANGED),
            ContextCompat.RECEIVER_NOT_EXPORTED,
        )
        registerNetworkCallback()
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        promoteToForeground("Starting MQTT on-call listener...")

        if (intent?.action == ACTION_RELOAD) {
            triggerReconnect()
        }

        if (running.compareAndSet(false, true)) {
            workerThread = Thread(::runLoop, "oneuptime-mqtt-loop").apply {
                isDaemon = true
                start()
            }
        }
        return START_STICKY
    }

    override fun onDestroy() {
        running.set(false)
        triggerReconnect()
        unregisterNetworkCallback()
        try {
            unregisterReceiver(restrictionsReceiver)
        } catch (_: Exception) {
            // Receiver already unregistered.
        }
        updateStatus("Stopped")
        super.onDestroy()
    }

    override fun onBind(intent: Intent?): IBinder? = null

    private fun promoteToForeground(statusText: String) {
        val notification = OnCallNotificationHelper.buildServiceNotification(this, statusText)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            startForeground(
                OnCallNotificationHelper.FOREGROUND_NOTIFICATION_ID,
                notification,
                ServiceInfo.FOREGROUND_SERVICE_TYPE_REMOTE_MESSAGING,
            )
        } else {
            startForeground(OnCallNotificationHelper.FOREGROUND_NOTIFICATION_ID, notification)
        }
        updateStatus(statusText)
    }

    private fun runLoop() {
        val backoff = ReconnectBackoff(initialDelayMs = 1_000L, maxDelayMs = 60_000L)

        while (running.get()) {
            val config = ManagedConfigReader.load(this)
            if (!config.isComplete) {
                updateStatus("Waiting for MDM or local broker configuration.")
                sleepInterruptibly(15_000L)
                continue
            }

            val processor = CompanionProcessor(
                configuredBaseUrl = config.oneUptimeBaseUrl,
                hmacSecret = config.hmacSecret,
            )

            val client = MinimalMqttClient(
                config = config.toMqttClientConfig(),
                onConnected = { protocol ->
                    backoff.reset()
                    updateStatus("Connected (${protocol.name.replace('_', '.')}) to ${config.topic}")
                },
                onMessage = { message ->
                    when (val result = processor.process(message)) {
                        is ProcessResult.Accepted -> {
                            val id = notificationSeq.incrementAndGet()
                            OnCallNotificationHelper.showPageNotification(this, id, result.page)
                        }
                        is ProcessResult.RejectedInvalidSignature -> {
                            Log.w(TAG, "Dropped MQTT message: ${result.reason}")
                        }
                        is ProcessResult.RejectedInvalidPayload -> {
                            Log.w(TAG, "Ignored invalid MQTT payload: ${result.reason}")
                        }
                    }
                },
            )
            activeClient = client

            try {
                updateStatus("Connecting to ${config.brokerUrl}...")
                client.runSession()
            } catch (ex: Exception) {
                Log.w(TAG, "MQTT session interrupted: ${ex.message}")
            } finally {
                activeClient = null
                client.close()
            }

            if (!running.get()) break
            val delayMs = backoff.nextDelayMs()
            updateStatus("Reconnecting in ${delayMs / 1000}s...")
            sleepInterruptibly(delayMs)
        }
    }

    private fun triggerReconnect() {
        activeClient?.close()
        synchronized(wakeLockMonitor) {
            wakeLockMonitor.notifyAll()
        }
    }

    private fun sleepInterruptibly(delayMs: Long) {
        synchronized(wakeLockMonitor) {
            try {
                wakeLockMonitor.wait(delayMs)
            } catch (_: InterruptedException) {
                // Woken up intentionally.
            }
        }
    }

    private fun updateStatus(statusText: String) {
        currentStatus = statusText
        val notification = OnCallNotificationHelper.buildServiceNotification(this, statusText)
        try {
            NotificationManagerCompat.from(this)
                .notify(OnCallNotificationHelper.FOREGROUND_NOTIFICATION_ID, notification)
        } catch (_: SecurityException) {
            // Notification permission not yet granted on Android 13+.
        }
        sendBroadcast(
            Intent(ACTION_STATUS_CHANGED)
                .setPackage(packageName)
                .putExtra(EXTRA_STATUS_TEXT, statusText),
        )
    }

    private fun registerNetworkCallback() {
        val cm = getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager ?: return
        val callback = object : ConnectivityManager.NetworkCallback() {
            override fun onAvailable(network: Network) {
                synchronized(wakeLockMonitor) {
                    wakeLockMonitor.notifyAll()
                }
            }
        }
        networkCallback = callback
        try {
            cm.registerDefaultNetworkCallback(callback)
        } catch (_: Exception) {
            networkCallback = null
        }
    }

    private fun unregisterNetworkCallback() {
        val cm = getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager ?: return
        networkCallback?.let { cb ->
            try {
                cm.unregisterNetworkCallback(cb)
            } catch (_: Exception) {
                // Ignore if already unregistered.
            }
        }
        networkCallback = null
    }
}
