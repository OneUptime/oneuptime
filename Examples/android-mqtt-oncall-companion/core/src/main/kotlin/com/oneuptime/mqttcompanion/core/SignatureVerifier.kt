package com.oneuptime.mqttcompanion.core

import java.nio.charset.StandardCharsets
import java.security.MessageDigest
import javax.crypto.Mac
import javax.crypto.spec.SecretKeySpec

/**
 * Constant-time HMAC-SHA256 verification for OneUptime's `X-OneUptime-Signature`
 * header / MQTT 5.0 User Property (`sha256=<lowercase hex>`).
 */
object SignatureVerifier {
    const val SIGNATURE_HEADER: String = "X-OneUptime-Signature"
    const val EVENT_HEADER: String = "X-OneUptime-Event"
    private const val PREFIX: String = "sha256="
    private const val HMAC_ALGORITHM: String = "HmacSHA256"

    fun computeHeader(payloadBytes: ByteArray, secret: String): String {
        val mac = Mac.getInstance(HMAC_ALGORITHM)
        mac.init(SecretKeySpec(secret.toByteArray(StandardCharsets.UTF_8), HMAC_ALGORITHM))
        val digest = mac.doFinal(payloadBytes)
        return PREFIX + toLowerHex(digest)
    }

    fun verify(payloadBytes: ByteArray, signatureHeader: String?, secret: String?): Boolean {
        if (secret.isNullOrEmpty() || signatureHeader.isNullOrBlank()) {
            return false
        }
        val trimmed = signatureHeader.trim()
        if (!trimmed.startsWith(PREFIX, ignoreCase = true)) {
            return false
        }
        val providedHex = trimmed.substring(PREFIX.length).lowercase()
        val providedBytes = fromHexOrNull(providedHex) ?: return false
        if (providedBytes.size != 32) {
            return false
        }

        val mac = Mac.getInstance(HMAC_ALGORITHM)
        mac.init(SecretKeySpec(secret.toByteArray(StandardCharsets.UTF_8), HMAC_ALGORITHM))
        val expectedBytes = mac.doFinal(payloadBytes)
        return MessageDigest.isEqual(expectedBytes, providedBytes)
    }

    private fun toLowerHex(bytes: ByteArray): String {
        val hexChars = CharArray(bytes.size * 2)
        val digits = "0123456789abcdef"
        for (i in bytes.indices) {
            val v = bytes[i].toInt() and 0xFF
            hexChars[i * 2] = digits[v ushr 4]
            hexChars[i * 2 + 1] = digits[v and 0x0F]
        }
        return String(hexChars)
    }

    private fun fromHexOrNull(hex: String): ByteArray? {
        if (hex.length % 2 != 0) return null
        val out = ByteArray(hex.length / 2)
        for (i in out.indices) {
            val hi = Character.digit(hex[i * 2], 16)
            val lo = Character.digit(hex[i * 2 + 1], 16)
            if (hi == -1 || lo == -1) return null
            out[i] = ((hi shl 4) or lo).toByte()
        }
        return out
    }
}
