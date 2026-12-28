package com.oneuptime.mqttcompanion.core

import java.nio.charset.StandardCharsets

data class ValidatedPage(
    val payload: OneUptimePayload,
    val safeOpenUrl: String?,
    val safeActions: List<Pair<PageAction, String>>,
)

sealed class ProcessResult {
    data class Accepted(val page: ValidatedPage) : ProcessResult()
    data class RejectedInvalidSignature(val reason: String) : ProcessResult()
    data class RejectedInvalidPayload(val reason: String) : ProcessResult()
}

/**
 * End-to-end incoming MQTT message security gate:
 * 1. Verifies `X-OneUptime-Signature` HMAC-SHA256 when a signing secret is configured (fails closed).
 * 2. Parses OneUptime Custom Notification Channel v1 JSON.
 * 3. Strips any action URL or deep link whose scheme/host/port does not match the MDM-configured OneUptime base URL.
 */
class CompanionProcessor(
    private val configuredBaseUrl: String,
    private val hmacSecret: String? = null,
    private val allowInsecureHttp: Boolean = false,
) {
    fun process(message: MqttMessage): ProcessResult {
        val secret = hmacSecret?.takeIf { it.isNotEmpty() }
        if (secret != null) {
            val signature = message.headerCaseInsensitive(SignatureVerifier.SIGNATURE_HEADER)
            if (!SignatureVerifier.verify(message.payload, signature, secret)) {
                return ProcessResult.RejectedInvalidSignature(
                    if (signature.isNullOrBlank()) {
                        "Missing ${SignatureVerifier.SIGNATURE_HEADER} MQTT user property."
                    } else {
                        "Invalid ${SignatureVerifier.SIGNATURE_HEADER} HMAC-SHA256 digest."
                    },
                )
            }
        }

        val rawJson = String(message.payload, StandardCharsets.UTF_8)
        val payload = try {
            MqttPayloadParser.parse(rawJson)
        } catch (ex: Exception) {
            return ProcessResult.RejectedInvalidPayload(ex.message ?: "Malformed JSON payload.")
        }

        val safeOpenUrl = payload.openUrl?.takeIf {
            ActionUrlValidator.isAllowed(it, configuredBaseUrl, allowInsecureHttp)
        }
        val safeActions = payload.availableActions().filter { (_, url) ->
            ActionUrlValidator.isAllowed(url, configuredBaseUrl, allowInsecureHttp)
        }

        return ProcessResult.Accepted(
            ValidatedPage(
                payload = payload,
                safeOpenUrl = safeOpenUrl,
                safeActions = safeActions,
            ),
        )
    }
}
