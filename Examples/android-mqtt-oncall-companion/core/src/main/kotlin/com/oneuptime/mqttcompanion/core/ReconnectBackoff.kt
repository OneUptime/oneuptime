package com.oneuptime.mqttcompanion.core

import kotlin.math.min
import kotlin.random.Random

/**
 * Exponential reconnect backoff with bounded jitter for persistent MQTT sockets.
 */
class ReconnectBackoff(
    private val initialDelayMs: Long = 1_000L,
    private val maxDelayMs: Long = 60_000L,
    private val jitterRatio: Double = 0.2,
    private val random: Random = Random.Default,
) {
    private var attempt: Int = 0

    init {
        require(initialDelayMs > 0) { "initialDelayMs must be positive." }
        require(maxDelayMs >= initialDelayMs) { "maxDelayMs must be >= initialDelayMs." }
        require(jitterRatio in 0.0..0.5) { "jitterRatio must be in [0.0, 0.5]." }
    }

    fun nextDelayMs(): Long {
        val shift = min(attempt, 20)
        val raw = try {
            Math.multiplyExact(initialDelayMs, 1L shl shift)
        } catch (_: ArithmeticException) {
            maxDelayMs
        }
        val capped = min(raw, maxDelayMs)
        attempt++

        if (jitterRatio == 0.0) {
            return capped
        }
        val spread = (capped * jitterRatio).toLong()
        if (spread <= 0L) {
            return capped
        }
        val delta = random.nextLong(-spread, spread + 1L)
        return (capped + delta).coerceIn(initialDelayMs, maxDelayMs)
    }

    fun reset() {
        attempt = 0
    }

    fun currentAttempt(): Int = attempt
}
