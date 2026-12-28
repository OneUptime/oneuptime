package com.oneuptime.mqttcompanion

import android.content.Context
import android.content.RestrictionsManager
import android.os.Bundle
import com.oneuptime.mqttcompanion.core.MqttClientConfig
import java.util.UUID

data class CompanionConfig(
    val brokerUrl: String,
    val topic: String,
    val qos: Int,
    val clientId: String,
    val username: String?,
    val password: String?,
    val keepAliveSeconds: Int,
    val oneUptimeBaseUrl: String,
    val hmacSecret: String?,
    val customCaPem: String?,
    val clientCertPem: String?,
    val clientKeyPem: String?,
    val isManagedByMdm: Boolean,
) {
    val isComplete: Boolean
        get() = brokerUrl.isNotBlank() && topic.isNotBlank() && oneUptimeBaseUrl.isNotBlank()

    fun toMqttClientConfig(): MqttClientConfig {
        return MqttClientConfig(
            brokerUrl = brokerUrl,
            clientId = clientId,
            topic = topic,
            qos = qos.coerceIn(0, 2),
            username = username?.takeIf { it.isNotEmpty() },
            password = password?.takeIf { it.isNotEmpty() },
            keepAliveSeconds = keepAliveSeconds.coerceIn(10, 300),
            customCaPem = customCaPem?.takeIf { it.isNotBlank() },
            clientCertPem = clientCertPem?.takeIf { it.isNotBlank() },
            clientKeyPem = clientKeyPem?.takeIf { it.isNotBlank() },
        )
    }
}

/**
 * Reads Android Enterprise MDM Managed Configurations (`RestrictionsManager`)
 * with strict precedence over local SharedPreferences fallback.
 */
object ManagedConfigReader {
    private const val PREFS_NAME = "oneuptime_mqtt_companion"
    private const val KEY_GENERATED_CLIENT_ID = "generated_client_id"

    const val KEY_BROKER_URL = "broker_url"
    const val KEY_MQTT_TOPIC = "mqtt_topic"
    const val KEY_MQTT_QOS = "mqtt_qos"
    const val KEY_MQTT_CLIENT_ID = "mqtt_client_id"
    const val KEY_MQTT_USERNAME = "mqtt_username"
    const val KEY_MQTT_PASSWORD = "mqtt_password"
    const val KEY_MQTT_KEEP_ALIVE = "mqtt_keep_alive_seconds"
    const val KEY_ONEUPTIME_BASE_URL = "oneuptime_base_url"
    const val KEY_HMAC_SECRET = "hmac_secret"
    const val KEY_CUSTOM_CA_PEM = "custom_ca_pem"
    const val KEY_CLIENT_CERT_PEM = "client_cert_pem"
    const val KEY_CLIENT_KEY_PEM = "client_key_pem"

    fun load(context: Context): CompanionConfig {
        val restrictionsManager =
            context.getSystemService(Context.RESTRICTIONS_SERVICE) as? RestrictionsManager
        val mdm: Bundle = restrictionsManager?.applicationRestrictions ?: Bundle.EMPTY
        val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)

        val mdmBroker = mdm.getString(KEY_BROKER_URL)?.trim().orEmpty()
        val mdmTopic = mdm.getString(KEY_MQTT_TOPIC)?.trim().orEmpty()
        val mdmBaseUrl = mdm.getString(KEY_ONEUPTIME_BASE_URL)?.trim().orEmpty()
        val isManaged = mdmBroker.isNotEmpty() || mdmTopic.isNotEmpty() || mdmBaseUrl.isNotEmpty()

        fun stringValue(key: String): String {
            val fromMdm = mdm.getString(key)?.trim().orEmpty()
            if (fromMdm.isNotEmpty()) return fromMdm
            return prefs.getString(key, "").orEmpty().trim()
        }

        fun intValue(key: String, defaultVal: Int): Int {
            if (mdm.containsKey(key)) {
                return mdm.getInt(key, defaultVal)
            }
            return prefs.getInt(key, defaultVal)
        }

        val explicitClientId = stringValue(KEY_MQTT_CLIENT_ID)
        val clientId = explicitClientId.ifEmpty {
            prefs.getString(KEY_GENERATED_CLIENT_ID, null) ?: run {
                val created = "oneuptime-android-${UUID.randomUUID().toString().take(12)}"
                prefs.edit().putString(KEY_GENERATED_CLIENT_ID, created).apply()
                created
            }
        }

        return CompanionConfig(
            brokerUrl = stringValue(KEY_BROKER_URL),
            topic = stringValue(KEY_MQTT_TOPIC),
            qos = intValue(KEY_MQTT_QOS, 1),
            clientId = clientId,
            username = stringValue(KEY_MQTT_USERNAME).ifEmpty { null },
            password = stringValue(KEY_MQTT_PASSWORD).ifEmpty { null },
            keepAliveSeconds = intValue(KEY_MQTT_KEEP_ALIVE, 45),
            oneUptimeBaseUrl = stringValue(KEY_ONEUPTIME_BASE_URL),
            hmacSecret = stringValue(KEY_HMAC_SECRET).ifEmpty { null },
            customCaPem = stringValue(KEY_CUSTOM_CA_PEM).ifEmpty { null },
            clientCertPem = stringValue(KEY_CLIENT_CERT_PEM).ifEmpty { null },
            clientKeyPem = stringValue(KEY_CLIENT_KEY_PEM).ifEmpty { null },
            isManagedByMdm = isManaged,
        )
    }

    fun saveLocalFallback(
        context: Context,
        brokerUrl: String,
        topic: String,
        oneUptimeBaseUrl: String,
        username: String,
        password: String,
        hmacSecret: String,
    ) {
        val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        prefs.edit()
            .putString(KEY_BROKER_URL, brokerUrl.trim())
            .putString(KEY_MQTT_TOPIC, topic.trim())
            .putString(KEY_ONEUPTIME_BASE_URL, oneUptimeBaseUrl.trim())
            .putString(KEY_MQTT_USERNAME, username.trim())
            .putString(KEY_MQTT_PASSWORD, password)
            .putString(KEY_HMAC_SECRET, hmacSecret.trim())
            .apply()
    }
}
