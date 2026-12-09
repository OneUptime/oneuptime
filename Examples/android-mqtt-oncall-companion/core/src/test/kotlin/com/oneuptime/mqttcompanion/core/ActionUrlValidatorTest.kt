package com.oneuptime.mqttcompanion.core

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertThrows
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class ActionUrlValidatorTest {

    private val base = "https://oneuptime.corp.internal"

    @Test
    fun `allows HTTPS action URLs matching configured host and effective port`() {
        val uri = ActionUrlValidator.validate(
            "https://oneuptime.corp.internal/api/notification/custom-channel/action/token-123",
            base,
        )
        assertEquals("oneuptime.corp.internal", uri.host)

        assertTrue(
            ActionUrlValidator.isAllowed(
                "https://ONEUPTIME.CORP.INTERNAL:443/dashboard/p1/incidents/i1",
                base,
            ),
        )
        assertTrue(
            ActionUrlValidator.isAllowed(
                "https://oneuptime.corp.internal:8443/action/ack",
                "https://oneuptime.corp.internal:8443",
            ),
        )
    }

    @Test
    fun `rejects HTTP downgrade, host spoofing, port mismatch, and embedded credentials`() {
        assertThrows(SecurityException::class.java) {
            ActionUrlValidator.validate("http://oneuptime.corp.internal/action/ack", base)
        }
        assertThrows(SecurityException::class.java) {
            ActionUrlValidator.validate("https://evil.example.com/action/ack", base)
        }
        assertThrows(SecurityException::class.java) {
            ActionUrlValidator.validate("https://oneuptime.corp.internal.evil.com/action/ack", base)
        }
        assertThrows(SecurityException::class.java) {
            ActionUrlValidator.validate("https://oneuptime.corp.internal:8443/action/ack", base)
        }
        assertThrows(SecurityException::class.java) {
            ActionUrlValidator.validate("https://user:pass@oneuptime.corp.internal/action/ack", base)
        }
        assertFalse(ActionUrlValidator.isAllowed("javascript:alert(1)", base))
        assertFalse(ActionUrlValidator.isAllowed("", base))
        assertFalse(ActionUrlValidator.isAllowed(null, base))
    }

    @Test
    fun `permits HTTP only when explicitly enabled and matching configured base scheme`() {
        assertTrue(
            ActionUrlValidator.isAllowed(
                "http://127.0.0.1:9000/action/ack",
                "http://127.0.0.1:9000",
                allowInsecureHttp = true,
            ),
        )
        assertFalse(
            ActionUrlValidator.isAllowed(
                "http://127.0.0.1:9000/action/ack",
                "https://127.0.0.1:9000",
                allowInsecureHttp = true,
            ),
        )
    }
}
