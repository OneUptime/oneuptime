package com.oneuptime.mqttcompanion.core

import kotlin.random.Random
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertThrows
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class ReconnectBackoffTest {

    @Test
    fun `doubles deterministically up to maxDelayMs and resets cleanly`() {
        val backoff = ReconnectBackoff(
            initialDelayMs = 1_000L,
            maxDelayMs = 10_000L,
            jitterRatio = 0.0,
        )

        assertEquals(1_000L, backoff.nextDelayMs())
        assertEquals(2_000L, backoff.nextDelayMs())
        assertEquals(4_000L, backoff.nextDelayMs())
        assertEquals(8_000L, backoff.nextDelayMs())
        assertEquals(10_000L, backoff.nextDelayMs())
        assertEquals(10_000L, backoff.nextDelayMs())
        assertEquals(6, backoff.currentAttempt())

        backoff.reset()
        assertEquals(0, backoff.currentAttempt())
        assertEquals(1_000L, backoff.nextDelayMs())
    }

    @Test
    fun `applies bounded jitter within configured limits`() {
        val backoff = ReconnectBackoff(
            initialDelayMs = 1_000L,
            maxDelayMs = 30_000L,
            jitterRatio = 0.2,
            random = Random(42),
        )

        repeat(20) {
            val delay = backoff.nextDelayMs()
            assertTrue(delay in 1_000L..30_000L, "Delay $delay outside [1000, 30000]")
        }
    }

    @Test
    fun `rejects invalid constructor arguments`() {
        assertThrows(IllegalArgumentException::class.java) {
            ReconnectBackoff(initialDelayMs = 0L)
        }
        assertThrows(IllegalArgumentException::class.java) {
            ReconnectBackoff(initialDelayMs = 5_000L, maxDelayMs = 1_000L)
        }
        assertThrows(IllegalArgumentException::class.java) {
            ReconnectBackoff(jitterRatio = 0.8)
        }
    }
}
