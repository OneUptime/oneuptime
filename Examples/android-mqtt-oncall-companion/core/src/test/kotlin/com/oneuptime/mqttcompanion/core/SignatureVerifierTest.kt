package com.oneuptime.mqttcompanion.core

import java.nio.charset.StandardCharsets
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class SignatureVerifierTest {

    @Test
    fun `computes and verifies standard HMAC-SHA256 vector matching OneUptime header format`() {
        // RFC 4231 / standard HMAC-SHA256("key", "The quick brown fox jumps over the lazy dog")
        val payload = "The quick brown fox jumps over the lazy dog".toByteArray(StandardCharsets.UTF_8)
        val expected = "sha256=f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8"

        assertEquals(expected, SignatureVerifier.computeHeader(payload, "key"))
        assertTrue(SignatureVerifier.verify(payload, expected, "key"))
        assertTrue(SignatureVerifier.verify(payload, expected.uppercase(), "key"))
    }

    @Test
    fun `rejects tampered payloads, wrong secrets, and malformed headers`() {
        val payload = """{"version":1,"event":"on-call.incident.created"}""".toByteArray(StandardCharsets.UTF_8)
        val secret = "super-secret-signing-key"
        val validHeader = SignatureVerifier.computeHeader(payload, secret)

        assertTrue(SignatureVerifier.verify(payload, validHeader, secret))
        assertFalse(SignatureVerifier.verify(payload + byteArrayOf(' '.code.toByte()), validHeader, secret))
        assertFalse(SignatureVerifier.verify(payload, validHeader, "wrong-secret"))
        assertFalse(SignatureVerifier.verify(payload, validHeader.removePrefix("sha256="), secret))
        assertFalse(SignatureVerifier.verify(payload, "sha256=deadbeef", secret))
        assertFalse(SignatureVerifier.verify(payload, "sha256=" + "z".repeat(64), secret))
        assertFalse(SignatureVerifier.verify(payload, null, secret))
        assertFalse(SignatureVerifier.verify(payload, "", secret))
        assertFalse(SignatureVerifier.verify(payload, validHeader, null))
        assertFalse(SignatureVerifier.verify(payload, validHeader, ""))
    }
}
