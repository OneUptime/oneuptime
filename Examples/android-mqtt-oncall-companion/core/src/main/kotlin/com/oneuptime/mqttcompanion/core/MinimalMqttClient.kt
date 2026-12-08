package com.oneuptime.mqttcompanion.core

import java.io.BufferedInputStream
import java.io.BufferedOutputStream
import java.io.ByteArrayOutputStream
import java.io.Closeable
import java.io.EOFException
import java.io.IOException
import java.io.InputStream
import java.net.InetSocketAddress
import java.net.Socket
import java.net.SocketTimeoutException
import java.net.URI
import java.nio.charset.StandardCharsets
import java.util.concurrent.atomic.AtomicBoolean
import javax.net.ssl.SNIHostName
import javax.net.ssl.SSLSocket

data class MqttBrokerEndpoint(
    val host: String,
    val port: Int,
    val useTls: Boolean,
) {
    companion object {
        fun parse(brokerUrl: String): MqttBrokerEndpoint {
            val trimmed = brokerUrl.trim()
            if (trimmed.isEmpty()) {
                throw IllegalArgumentException("MQTT broker URL must not be empty.")
            }
            val uri = try {
                URI(trimmed)
            } catch (ex: Exception) {
                throw IllegalArgumentException("Malformed MQTT broker URL: ${ex.message}")
            }
            val scheme = uri.scheme?.lowercase()
                ?: throw IllegalArgumentException("MQTT broker URL must include scheme mqtt:// or mqtts://.")
            val useTls = when (scheme) {
                "mqtts" -> true
                "mqtt" -> false
                else -> throw IllegalArgumentException("Unsupported MQTT scheme '$scheme' (expected mqtt or mqtts).")
            }
            val host = uri.host?.takeIf { it.isNotBlank() }
                ?: throw IllegalArgumentException("MQTT broker URL must include a host.")
            val port = if (uri.port != -1) uri.port else if (useTls) 8883 else 1883
            if (port !in 1..65535) {
                throw IllegalArgumentException("MQTT broker port out of range: $port.")
            }
            return MqttBrokerEndpoint(host = host, port = port, useTls = useTls)
        }
    }
}

enum class MqttProtocolVersion(val wireLevel: Int) {
    V5_0(5),
    V3_1_1(4),
}

data class MqttClientConfig(
    val brokerUrl: String,
    val clientId: String,
    val topic: String,
    val qos: Int = 1,
    val username: String? = null,
    val password: String? = null,
    val keepAliveSeconds: Int = 45,
    val connectTimeoutMs: Int = 15_000,
    val customCaPem: String? = null,
    val clientCertPem: String? = null,
    val clientKeyPem: String? = null,
    val preferredProtocol: MqttProtocolVersion = MqttProtocolVersion.V5_0,
    val allowProtocolFallbackToV311: Boolean = true,
) {
    init {
        require(clientId.isNotBlank()) { "MQTT clientId must not be blank." }
        require(topic.isNotBlank()) { "MQTT topic must not be blank." }
        require(qos in 0..2) { "MQTT QoS must be 0, 1, or 2." }
        require(keepAliveSeconds in 5..65535) { "keepAliveSeconds must be between 5 and 65535." }
    }
}

data class MqttMessage(
    val topic: String,
    val payload: ByteArray,
    val qos: Int,
    val retain: Boolean,
    val userProperties: Map<String, String> = emptyMap(),
) {
    fun headerCaseInsensitive(name: String): String? {
        return userProperties.entries.firstOrNull { it.key.equals(name, ignoreCase = true) }?.value
    }

    override fun equals(other: Any?): Boolean {
        if (this === other) return true
        if (other !is MqttMessage) return false
        return topic == other.topic &&
            payload.contentEquals(other.payload) &&
            qos == other.qos &&
            retain == other.retain &&
            userProperties == other.userProperties
    }

    override fun hashCode(): Int {
        var result = topic.hashCode()
        result = 31 * result + payload.contentHashCode()
        result = 31 * result + qos
        result = 31 * result + retain.hashCode()
        result = 31 * result + userProperties.hashCode()
        return result
    }
}

/**
 * Auditable, zero-dependency pure-Kotlin MQTT 5.0 / 3.1.1 subscriber client.
 * Supports TCP (`mqtt://`), TLS with custom internal CA and mTLS (`mqtts://`),
 * MQTT 5.0 User Properties (`X-OneUptime-Signature`), QoS 0/1/2, keep-alive
 * PINGREQ/PINGRESP liveness detection, and automatic fallback to MQTT 3.1.1.
 */
class MinimalMqttClient(
    private val config: MqttClientConfig,
    private val onConnected: (MqttProtocolVersion) -> Unit = {},
    private val onMessage: (MqttMessage) -> Unit,
) : Closeable {

    companion object {
        private const val MAX_PACKET_LENGTH: Int = 512 * 1024
        private const val PACKET_CONNECT: Int = 1
        private const val PACKET_CONNACK: Int = 2
        private const val PACKET_PUBLISH: Int = 3
        private const val PACKET_PUBACK: Int = 4
        private const val PACKET_PUBREC: Int = 5
        private const val PACKET_PUBREL: Int = 6
        private const val PACKET_PUBCOMP: Int = 7
        private const val PACKET_SUBSCRIBE: Int = 8
        private const val PACKET_SUBACK: Int = 9
        private const val PACKET_PINGREQ: Int = 12
        private const val PACKET_PINGRESP: Int = 13
        private const val PACKET_DISCONNECT: Int = 14
    }

    private val closed = AtomicBoolean(false)
    @Volatile
    private var activeSocket: Socket? = null
    private var nextPacketId: Int = 1

    /**
     * Connects, subscribes to [MqttClientConfig.topic], and reads incoming
     * packets until [close] is called or the connection terminates.
     */
    fun runSession() {
        val endpoint = MqttBrokerEndpoint.parse(config.brokerUrl)
        val initialProtocol = config.preferredProtocol

        try {
            runSessionWithProtocol(endpoint, initialProtocol)
        } catch (ex: UnsupportedProtocolVersionException) {
            if (initialProtocol == MqttProtocolVersion.V5_0 && config.allowProtocolFallbackToV311 && !closed.get()) {
                runSessionWithProtocol(endpoint, MqttProtocolVersion.V3_1_1)
            } else {
                throw ex
            }
        }
    }

    private fun runSessionWithProtocol(
        endpoint: MqttBrokerEndpoint,
        protocol: MqttProtocolVersion,
    ) {
        val socket = openSocket(endpoint)
        activeSocket = socket
        try {
            val input = BufferedInputStream(socket.getInputStream())
            val output = BufferedOutputStream(socket.getOutputStream())

            sendConnect(output, protocol)
            val connAck = readPacket(input)
            if (connAck.type != PACKET_CONNACK) {
                throw IOException("Expected CONNACK from broker, got packet type ${connAck.type}.")
            }
            val reasonCode = parseConnAckReasonCode(connAck.body)
            if (reasonCode != 0) {
                if (protocol == MqttProtocolVersion.V5_0 && (reasonCode == 0x84 || reasonCode == 0x01)) {
                    throw UnsupportedProtocolVersionException(reasonCode)
                }
                throw IOException("MQTT broker rejected CONNECT with reason code 0x${reasonCode.toString(16)}.")
            }

            val subPacketId = allocatePacketId()
            sendSubscribe(output, protocol, subPacketId, config.topic, config.qos)
            val subAck = readPacket(input)
            if (subAck.type != PACKET_SUBACK) {
                throw IOException("Expected SUBACK from broker, got packet type ${subAck.type}.")
            }
            validateSubAck(subAck.body, protocol, subPacketId)

            onConnected(protocol)

            val readTimeoutMs = (config.keepAliveSeconds * 1000 / 2).coerceAtLeast(1_000)
            socket.soTimeout = readTimeoutMs

            var awaitingPingResp = false
            var lastPacketSentAtMs = System.currentTimeMillis()
            val inflightQos2 = HashSet<Int>()

            while (!closed.get()) {
                val packet = try {
                    readPacket(input)
                } catch (_: SocketTimeoutException) {
                    val now = System.currentTimeMillis()
                    if (awaitingPingResp && now - lastPacketSentAtMs >= config.keepAliveSeconds * 1000L) {
                        throw IOException("MQTT broker did not respond to PINGREQ within keep-alive window.")
                    }
                    if (!awaitingPingResp && now - lastPacketSentAtMs >= (config.keepAliveSeconds * 1000L) / 2) {
                        sendRawPacket(output, PACKET_PINGREQ, 0, ByteArray(0))
                        awaitingPingResp = true
                        lastPacketSentAtMs = now
                    }
                    continue
                }

                when (packet.type) {
                    PACKET_PUBLISH -> {
                        val parsed = parsePublish(packet.flags, packet.body, protocol)
                        when (parsed.qos) {
                            1 -> {
                                sendPacketIdAck(output, PACKET_PUBACK, 0, parsed.packetId!!)
                                lastPacketSentAtMs = System.currentTimeMillis()
                                onMessage(parsed.message)
                            }
                            2 -> {
                                val pid = parsed.packetId!!
                                val isNew = inflightQos2.add(pid)
                                sendPacketIdAck(output, PACKET_PUBREC, 0, pid)
                                lastPacketSentAtMs = System.currentTimeMillis()
                                if (isNew) {
                                    onMessage(parsed.message)
                                }
                            }
                            else -> onMessage(parsed.message)
                        }
                    }
                    PACKET_PUBREL -> {
                        if (packet.body.size >= 2) {
                            val pid = readUint16(packet.body, 0)
                            inflightQos2.remove(pid)
                            sendPacketIdAck(output, PACKET_PUBCOMP, 0, pid)
                            lastPacketSentAtMs = System.currentTimeMillis()
                        }
                    }
                    PACKET_PINGRESP -> {
                        awaitingPingResp = false
                    }
                    PACKET_DISCONNECT -> {
                        break
                    }
                    else -> {
                        // Ignore non-applicable control packets safely.
                    }
                }
            }

            if (closed.get()) {
                try {
                    sendRawPacket(output, PACKET_DISCONNECT, 0, ByteArray(0))
                } catch (_: Exception) {
                    // Best-effort clean disconnect.
                }
            }
        } finally {
            activeSocket = null
            try {
                socket.close()
            } catch (_: Exception) {
                // Ignore close failures.
            }
        }
    }

    override fun close() {
        closed.set(true)
        try {
            activeSocket?.close()
        } catch (_: Exception) {
            // Ignore close failures.
        }
    }

    private fun openSocket(endpoint: MqttBrokerEndpoint): Socket {
        val rawSocket: Socket = if (endpoint.useTls) {
            val tls = TlsContextFactory.create(
                customCaPem = config.customCaPem,
                clientCertPem = config.clientCertPem,
                clientKeyPem = config.clientKeyPem,
            )
            val sslSocket = tls.socketFactory.createSocket() as SSLSocket
            val sslParams = sslSocket.sslParameters
            sslParams.endpointIdentificationAlgorithm = "HTTPS"
            if (!isIpLiteral(endpoint.host)) {
                sslParams.serverNames = listOf(SNIHostName(endpoint.host))
            }
            sslSocket.sslParameters = sslParams
            sslSocket.connect(InetSocketAddress(endpoint.host, endpoint.port), config.connectTimeoutMs)
            sslSocket.soTimeout = config.connectTimeoutMs
            sslSocket.startHandshake()
            sslSocket
        } else {
            val plain = Socket()
            plain.connect(InetSocketAddress(endpoint.host, endpoint.port), config.connectTimeoutMs)
            plain.soTimeout = config.connectTimeoutMs
            plain
        }
        return rawSocket
    }

    private fun sendConnect(output: BufferedOutputStream, protocol: MqttProtocolVersion) {
        val body = ByteArrayOutputStream()
        writeMqttString(body, "MQTT")
        body.write(protocol.wireLevel)

        var connectFlags = 0x02 // Clean Start / Clean Session
        if (!config.username.isNullOrEmpty()) connectFlags = connectFlags or 0x80
        if (!config.password.isNullOrEmpty()) connectFlags = connectFlags or 0x40
        body.write(connectFlags)

        writeUint16(body, config.keepAliveSeconds)
        if (protocol == MqttProtocolVersion.V5_0) {
            writeVarInt(body, 0) // Properties length = 0
        }

        writeMqttString(body, config.clientId)
        if (!config.username.isNullOrEmpty()) {
            writeMqttString(body, config.username)
        }
        if (!config.password.isNullOrEmpty()) {
            writeMqttString(body, config.password)
        }

        sendRawPacket(output, PACKET_CONNECT, 0, body.toByteArray())
    }

    private fun sendSubscribe(
        output: BufferedOutputStream,
        protocol: MqttProtocolVersion,
        packetId: Int,
        topic: String,
        qos: Int,
    ) {
        val body = ByteArrayOutputStream()
        writeUint16(body, packetId)
        if (protocol == MqttProtocolVersion.V5_0) {
            writeVarInt(body, 0) // Properties length = 0
        }
        writeMqttString(body, topic)
        body.write(qos and 0x03)
        sendRawPacket(output, PACKET_SUBSCRIBE, 0x02, body.toByteArray())
    }

    private fun sendPacketIdAck(
        output: BufferedOutputStream,
        packetType: Int,
        flags: Int,
        packetId: Int,
    ) {
        val body = ByteArray(2)
        body[0] = ((packetId ushr 8) and 0xFF).toByte()
        body[1] = (packetId and 0xFF).toByte()
        sendRawPacket(output, packetType, flags, body)
    }

    private fun sendRawPacket(
        output: BufferedOutputStream,
        packetType: Int,
        flags: Int,
        body: ByteArray,
    ) {
        val headerByte = ((packetType and 0x0F) shl 4) or (flags and 0x0F)
        output.write(headerByte)
        writeVarInt(output, body.size)
        output.write(body)
        output.flush()
    }

    private data class RawPacket(val type: Int, val flags: Int, val body: ByteArray)

    private fun readPacket(input: InputStream): RawPacket {
        val first = input.read()
        if (first == -1) {
            throw EOFException("MQTT broker closed the connection.")
        }
        val packetType = (first ushr 4) and 0x0F
        val flags = first and 0x0F
        val remainingLength = readVarInt(input)
        if (remainingLength < 0 || remainingLength > MAX_PACKET_LENGTH) {
            throw IOException("MQTT packet length $remainingLength exceeds safety limit $MAX_PACKET_LENGTH.")
        }
        val body = ByteArray(remainingLength)
        readFully(input, body)
        return RawPacket(type = packetType, flags = flags, body = body)
    }

    private fun parseConnAckReasonCode(body: ByteArray): Int {
        if (body.size < 2) {
            throw IOException("Truncated CONNACK packet.")
        }
        return body[1].toInt() and 0xFF
    }

    private fun validateSubAck(body: ByteArray, protocol: MqttProtocolVersion, expectedPacketId: Int) {
        if (body.size < 3) {
            throw IOException("Truncated SUBACK packet.")
        }
        val packetId = readUint16(body, 0)
        if (packetId != expectedPacketId) {
            throw IOException("SUBACK packet ID mismatch: expected $expectedPacketId, got $packetId.")
        }
        var offset = 2
        if (protocol == MqttProtocolVersion.V5_0) {
            val (propLen, nextOffset) = readVarIntFromArray(body, offset)
            offset = nextOffset + propLen
        }
        if (offset >= body.size) {
            throw IOException("SUBACK missing granted QoS reason code.")
        }
        val reason = body[offset].toInt() and 0xFF
        if (reason >= 0x80) {
            throw IOException("MQTT broker rejected SUBSCRIBE with reason code 0x${reason.toString(16)}.")
        }
    }

    private data class ParsedPublish(
        val message: MqttMessage,
        val qos: Int,
        val packetId: Int?,
    )

    private fun parsePublish(
        flags: Int,
        body: ByteArray,
        protocol: MqttProtocolVersion,
    ): ParsedPublish {
        val retain = (flags and 0x01) != 0
        val qos = (flags ushr 1) and 0x03

        var offset = 0
        val (topic, afterTopic) = readMqttString(body, offset)
        offset = afterTopic

        val packetId = if (qos > 0) {
            if (offset + 2 > body.size) {
                throw IOException("Truncated PUBLISH packet identifier.")
            }
            val pid = readUint16(body, offset)
            offset += 2
            pid
        } else {
            null
        }

        val userProperties = LinkedHashMap<String, String>()
        if (protocol == MqttProtocolVersion.V5_0) {
            val (propLen, propStart) = readVarIntFromArray(body, offset)
            val propEnd = propStart + propLen
            if (propEnd > body.size) {
                throw IOException("Truncated MQTT 5.0 PUBLISH properties.")
            }
            offset = propStart
            while (offset < propEnd) {
                val propId = body[offset++].toInt() and 0xFF
                when (propId) {
                    0x01 -> offset += 1 // Payload Format Indicator
                    0x02 -> offset += 4 // Message Expiry Interval
                    0x23 -> offset += 2 // Topic Alias
                    0x03, 0x08 -> { // Content Type, Response Topic
                        val (_, next) = readMqttString(body, offset)
                        offset = next
                    }
                    0x09 -> { // Correlation Data (binary)
                        if (offset + 2 > propEnd) throw IOException("Truncated Correlation Data.")
                        val len = readUint16(body, offset)
                        offset += 2 + len
                    }
                    0x0B -> { // Subscription Identifier (varint)
                        val (_, next) = readVarIntFromArray(body, offset)
                        offset = next
                    }
                    0x26 -> { // User Property (UTF-8 string pair)
                        val (key, afterKey) = readMqttString(body, offset)
                        val (value, afterVal) = readMqttString(body, afterKey)
                        userProperties[key] = value
                        offset = afterVal
                    }
                    else -> {
                        // Unknown property ID: jump cleanly to end of properties section.
                        offset = propEnd
                    }
                }
            }
            offset = propEnd
        }

        val payload = body.copyOfRange(offset, body.size)
        return ParsedPublish(
            message = MqttMessage(
                topic = topic,
                payload = payload,
                qos = qos,
                retain = retain,
                userProperties = userProperties,
            ),
            qos = qos,
            packetId = packetId,
        )
    }

    private fun allocatePacketId(): Int {
        val current = nextPacketId
        nextPacketId = if (current >= 65535) 1 else current + 1
        return current
    }

    private fun writeMqttString(out: ByteArrayOutputStream, value: String) {
        val bytes = value.toByteArray(StandardCharsets.UTF_8)
        if (bytes.size > 65535) {
            throw IllegalArgumentException("MQTT UTF-8 string exceeds 65535 bytes.")
        }
        writeUint16(out, bytes.size)
        out.write(bytes)
    }

    private fun readMqttString(data: ByteArray, offset: Int): Pair<String, Int> {
        if (offset + 2 > data.size) {
            throw IOException("Truncated MQTT string length.")
        }
        val len = readUint16(data, offset)
        val end = offset + 2 + len
        if (end > data.size) {
            throw IOException("Truncated MQTT string bytes.")
        }
        val value = String(data, offset + 2, len, StandardCharsets.UTF_8)
        return value to end
    }

    private fun writeUint16(out: ByteArrayOutputStream, value: Int) {
        out.write((value ushr 8) and 0xFF)
        out.write(value and 0xFF)
    }

    private fun readUint16(data: ByteArray, offset: Int): Int {
        return ((data[offset].toInt() and 0xFF) shl 8) or (data[offset + 1].toInt() and 0xFF)
    }

    private fun writeVarInt(out: java.io.OutputStream, value: Int) {
        var remaining = value
        do {
            var encodedByte = remaining % 128
            remaining /= 128
            if (remaining > 0) {
                encodedByte = encodedByte or 0x80
            }
            out.write(encodedByte)
        } while (remaining > 0)
    }

    private fun readVarInt(input: InputStream): Int {
        var multiplier = 1
        var value = 0
        var count = 0
        while (true) {
            val encodedByte = input.read()
            if (encodedByte == -1) {
                throw EOFException("Unexpected EOF while reading MQTT variable byte integer.")
            }
            value += (encodedByte and 0x7F) * multiplier
            if ((encodedByte and 0x80) == 0) {
                return value
            }
            multiplier *= 128
            count++
            if (count > 4) {
                throw IOException("Malformed MQTT variable byte integer.")
            }
        }
    }

    private fun readVarIntFromArray(data: ByteArray, startOffset: Int): Pair<Int, Int> {
        var offset = startOffset
        var multiplier = 1
        var value = 0
        var count = 0
        while (true) {
            if (offset >= data.size) {
                throw IOException("Truncated MQTT variable byte integer.")
            }
            val encodedByte = data[offset++].toInt() and 0xFF
            value += (encodedByte and 0x7F) * multiplier
            if ((encodedByte and 0x80) == 0) {
                return value to offset
            }
            multiplier *= 128
            count++
            if (count > 4) {
                throw IOException("Malformed MQTT variable byte integer.")
            }
        }
    }

    private fun readFully(input: InputStream, dest: ByteArray) {
        var readSoFar = 0
        while (readSoFar < dest.size) {
            val count = input.read(dest, readSoFar, dest.size - readSoFar)
            if (count == -1) {
                throw EOFException("Unexpected EOF reading MQTT packet body.")
            }
            readSoFar += count
        }
    }

    private fun isIpLiteral(host: String): Boolean {
        val ipv4 = Regex("^\\d{1,3}(\\.\\d{1,3}){3}$")
        return ipv4.matches(host) || host.contains(':')
    }

    private class UnsupportedProtocolVersionException(val reasonCode: Int) :
        IOException("Broker rejected MQTT 5.0 with code 0x${reasonCode.toString(16)}.")
}
