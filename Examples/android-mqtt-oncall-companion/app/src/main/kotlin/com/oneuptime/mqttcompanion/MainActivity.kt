package com.oneuptime.mqttcompanion

import android.Manifest
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.PowerManager
import android.provider.Settings
import android.text.InputType
import android.view.ViewGroup
import android.widget.Button
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import androidx.appcompat.app.AppCompatActivity
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat

/**
 * Minimal, auditable status & onboarding screen:
 * - Displays MDM-provisioned broker, topic, and live MQTT connection status.
 * - Prompts for Android 13+ notification permission and Android Doze
 *   "Unrestricted" battery exemption so the persistent MQTT socket stays alive.
 * - Falls back to local configuration inputs only when not MDM-managed.
 */
class MainActivity : AppCompatActivity() {

    private lateinit var statusView: TextView
    private lateinit var mdmBadgeView: TextView
    private lateinit var batteryButton: Button
    private lateinit var brokerInput: EditText
    private lateinit var topicInput: EditText
    private lateinit var baseUrlInput: EditText
    private lateinit var usernameInput: EditText
    private lateinit var passwordInput: EditText
    private lateinit var hmacSecretInput: EditText

    private val statusReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context?, intent: Intent?) {
            val text = intent?.getStringExtra(MqttOnCallForegroundService.EXTRA_STATUS_TEXT)
            if (text != null) {
                statusView.text = "Status: $text"
            }
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        OnCallNotificationHelper.ensureChannels(this)
        buildUi()
        requestNotificationPermissionIfNeeded()

        val config = ManagedConfigReader.load(this)
        if (config.isComplete) {
            MqttOnCallForegroundService.start(this)
        }
    }

    override fun onResume() {
        super.onResume()
        ContextCompat.registerReceiver(
            this,
            statusReceiver,
            IntentFilter(MqttOnCallForegroundService.ACTION_STATUS_CHANGED),
            ContextCompat.RECEIVER_NOT_EXPORTED,
        )
        refreshView()
    }

    override fun onPause() {
        try {
            unregisterReceiver(statusReceiver)
        } catch (_: Exception) {
            // Already unregistered.
        }
        super.onPause()
    }

    private fun buildUi() {
        val pad = (16 * resources.displayMetrics.density).toInt()
        val container = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(pad, pad, pad, pad)
        }

        statusView = TextView(this).apply { textSize = 16f }
        mdmBadgeView = TextView(this).apply { textSize = 13f }
        batteryButton = Button(this).apply {
            text = "Allow Unrestricted Background Activity (Recommended)"
            setOnClickListener { promptBatteryOptimizationExemption() }
        }

        container.addView(statusView)
        container.addView(mdmBadgeView)
        container.addView(batteryButton)

        brokerInput = addLabeledInput(container, "MQTT Broker URL (mqtts://...)", false)
        topicInput = addLabeledInput(container, "MQTT Topic (oneuptime/pages/...)", false)
        baseUrlInput = addLabeledInput(container, "OneUptime Base URL (https://...)", false)
        usernameInput = addLabeledInput(container, "MQTT Username (optional)", false)
        passwordInput = addLabeledInput(container, "MQTT Password (optional)", true)
        hmacSecretInput = addLabeledInput(container, "HMAC-SHA256 Signing Secret (optional)", true)

        val saveAndConnectBtn = Button(this).apply {
            text = "Save & Reconnect"
            setOnClickListener {
                val existing = ManagedConfigReader.load(this@MainActivity)
                if (!existing.isManagedByMdm) {
                    ManagedConfigReader.saveLocalFallback(
                        context = this@MainActivity,
                        brokerUrl = brokerInput.text.toString(),
                        topic = topicInput.text.toString(),
                        oneUptimeBaseUrl = baseUrlInput.text.toString(),
                        username = usernameInput.text.toString(),
                        password = passwordInput.text.toString(),
                        hmacSecret = hmacSecretInput.text.toString(),
                    )
                }
                MqttOnCallForegroundService.reload(this@MainActivity)
            }
        }
        container.addView(saveAndConnectBtn)

        val scroll = ScrollView(this).apply {
            layoutParams = ViewGroup.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT,
            )
            addView(container)
        }
        setContentView(scroll)
    }

    private fun addLabeledInput(
        parent: LinearLayout,
        label: String,
        isSecret: Boolean,
    ): EditText {
        val labelView = TextView(this).apply { text = label }
        val input = EditText(this).apply {
            isSingleLine = true
            inputType = if (isSecret) {
                InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD
            } else {
                InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_URI
            }
        }
        parent.addView(labelView)
        parent.addView(input)
        return input
    }

    private fun refreshView() {
        val config = ManagedConfigReader.load(this)
        statusView.text = "Status: ${MqttOnCallForegroundService.currentStatus}"
        mdmBadgeView.text = if (config.isManagedByMdm) {
            "Configuration managed by enterprise MDM (app_restrictions.xml)."
        } else {
            "Local configuration mode (not MDM-managed)."
        }

        brokerInput.setText(config.brokerUrl)
        topicInput.setText(config.topic)
        baseUrlInput.setText(config.oneUptimeBaseUrl)
        usernameInput.setText(config.username.orEmpty())
        passwordInput.setText(config.password.orEmpty())
        hmacSecretInput.setText(config.hmacSecret.orEmpty())

        val editable = !config.isManagedByMdm
        listOf(brokerInput, topicInput, baseUrlInput, usernameInput, passwordInput, hmacSecretInput)
            .forEach { it.isEnabled = editable }

        val pm = getSystemService(Context.POWER_SERVICE) as? PowerManager
        val exempt = pm?.isIgnoringBatteryOptimizations(packageName) == true
        batteryButton.text = if (exempt) {
            "Background Activity: Unrestricted"
        } else {
            "Allow Unrestricted Background Activity (Recommended)"
        }
        batteryButton.isEnabled = !exempt
    }

    private fun requestNotificationPermissionIfNeeded() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            val granted = ContextCompat.checkSelfPermission(
                this,
                Manifest.permission.POST_NOTIFICATIONS,
            ) == PackageManager.PERMISSION_GRANTED
            if (!granted) {
                ActivityCompat.requestPermissions(
                    this,
                    arrayOf(Manifest.permission.POST_NOTIFICATIONS),
                    100,
                )
            }
        }
    }

    private fun promptBatteryOptimizationExemption() {
        val pm = getSystemService(Context.POWER_SERVICE) as? PowerManager ?: return
        if (!pm.isIgnoringBatteryOptimizations(packageName)) {
            val intent = Intent(
                Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS,
                Uri.parse("package:$packageName"),
            )
            startActivity(intent)
        }
    }
}
