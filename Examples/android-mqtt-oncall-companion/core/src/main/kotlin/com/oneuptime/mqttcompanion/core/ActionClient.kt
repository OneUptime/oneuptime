package com.oneuptime.mqttcompanion.core

import java.io.BufferedReader
import java.io.InputStreamReader
import java.net.HttpURLConnection
import java.nio.charset.StandardCharsets
import javax.net.ssl.HttpsURLConnection

data class ActionOutcome(
    val success: Boolean,
    val resultCode: String?,
    val displayMessage: String,
    val httpStatus: Int,
)

/**
 * Executes 1-tap signed OneUptime action POST requests (`acknowledge`, `escalate`,
 * `resolve`) directly against the MDM-configured OneUptime server with zero
 * long-lived API keys stored on the device.
 */
class ActionClient(
    private val configuredBaseUrl: String,
    private val customCaPem: String? = null,
    private val allowInsecureHttp: Boolean = false,
    private val connectTimeoutMs: Int = 10_000,
    private val readTimeoutMs: Int = 15_000,
) {
    fun execute(actionUrl: String): ActionOutcome {
        val validatedUri = ActionUrlValidator.validate(
            candidateUrl = actionUrl,
            configuredBaseUrl = configuredBaseUrl,
            allowInsecureHttp = allowInsecureHttp,
        )

        val connection = validatedUri.toURL().openConnection() as HttpURLConnection
        try {
            connection.requestMethod = "POST"
            connection.instanceFollowRedirects = false
            connection.connectTimeout = connectTimeoutMs
            connection.readTimeout = readTimeoutMs
            connection.doOutput = true
            connection.setRequestProperty("Accept", "application/json")
            connection.setRequestProperty("Content-Type", "application/json")
            connection.setRequestProperty("User-Agent", "OneUptime-Android-MQTT-Companion/1.0")

            if (connection is HttpsURLConnection && !customCaPem.isNullOrBlank()) {
                val tls = TlsContextFactory.create(customCaPem = customCaPem)
                connection.sslSocketFactory = tls.socketFactory
            }

            connection.outputStream.use { out ->
                out.write("{}".toByteArray(StandardCharsets.UTF_8))
                out.flush()
            }

            val status = connection.responseCode
            val stream = if (status in 200..299) connection.inputStream else connection.errorStream
            val body = stream?.use { input ->
                BufferedReader(InputStreamReader(input, StandardCharsets.UTF_8)).readText()
            }.orEmpty()

            return parseResponse(status, body)
        } finally {
            connection.disconnect()
        }
    }

    internal fun parseResponse(httpStatus: Int, body: String): ActionOutcome {
        val parsed = try {
            if (body.isNotBlank()) MinimalJson.parseObject(body) else emptyMap()
        } catch (_: Exception) {
            emptyMap()
        }
        val resultCode = parsed["result"] as? String
        val serverMessage = (parsed["message"] as? String)?.takeIf { it.isNotBlank() }

        val mappedMessage = when (resultCode) {
            "acknowledged" -> "Acknowledged."
            "alreadyAcknowledged" -> "Already acknowledged."
            "escalated" -> "Escalated."
            "notEscalated" -> "Not escalated."
            "resolved" -> "Resolved."
            "alreadyResolved" -> "Already resolved."
            else -> serverMessage
                ?: if (httpStatus in 200..299) "Action completed." else "Action failed (HTTP $httpStatus)."
        }

        return ActionOutcome(
            success = httpStatus in 200..299,
            resultCode = resultCode,
            displayMessage = serverMessage ?: mappedMessage,
            httpStatus = httpStatus,
        )
    }
}
