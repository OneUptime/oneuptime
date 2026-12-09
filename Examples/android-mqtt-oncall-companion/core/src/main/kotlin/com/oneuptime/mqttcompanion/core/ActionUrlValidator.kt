package com.oneuptime.mqttcompanion.core

import java.net.URI

/**
 * Validates that signed 1-tap action URLs (`actions.acknowledge`, `actions.escalate`,
 * `actions.resolve`) and `record.url` links strictly match the MDM-configured
 * OneUptime origin before the companion sends any HTTP POST or opens a browser.
 */
object ActionUrlValidator {
    fun validate(
        candidateUrl: String?,
        configuredBaseUrl: String?,
        allowInsecureHttp: Boolean = false,
    ): URI {
        val candidate = parseStrictUri(candidateUrl, "Action URL")
        val base = parseStrictUri(configuredBaseUrl, "Configured OneUptime base URL")

        val scheme = candidate.scheme.lowercase()
        val baseScheme = base.scheme.lowercase()

        if (scheme != "https" && !(allowInsecureHttp && scheme == "http")) {
            throw SecurityException("Action URL must use HTTPS (got '$scheme').")
        }
        if (scheme != baseScheme) {
            throw SecurityException("Action URL scheme '$scheme' does not match configured base URL scheme '$baseScheme'.")
        }

        if (!candidate.userInfo.isNullOrEmpty() || !base.userInfo.isNullOrEmpty()) {
            throw SecurityException("URLs with embedded credentials are not allowed.")
        }

        val candidateHost = candidate.host.lowercase()
        val baseHost = base.host.lowercase()
        if (candidateHost != baseHost) {
            throw SecurityException("Action URL host '$candidateHost' does not match configured OneUptime host '$baseHost'.")
        }

        if (effectivePort(candidate) != effectivePort(base)) {
            throw SecurityException("Action URL port does not match configured OneUptime base URL port.")
        }

        return candidate
    }

    fun isAllowed(
        candidateUrl: String?,
        configuredBaseUrl: String?,
        allowInsecureHttp: Boolean = false,
    ): Boolean {
        return try {
            validate(candidateUrl, configuredBaseUrl, allowInsecureHttp)
            true
        } catch (_: Exception) {
            false
        }
    }

    private fun parseStrictUri(raw: String?, label: String): URI {
        val trimmed = raw?.trim().orEmpty()
        if (trimmed.isEmpty()) {
            throw SecurityException("$label is empty.")
        }
        val uri = try {
            URI(trimmed)
        } catch (ex: Exception) {
            throw SecurityException("$label is malformed: ${ex.message}")
        }
        if (uri.scheme.isNullOrBlank() || uri.host.isNullOrBlank()) {
            throw SecurityException("$label must include a valid scheme and host.")
        }
        return uri
    }

    private fun effectivePort(uri: URI): Int {
        if (uri.port != -1) return uri.port
        return when (uri.scheme.lowercase()) {
            "https" -> 443
            "http" -> 80
            else -> -1
        }
    }
}
