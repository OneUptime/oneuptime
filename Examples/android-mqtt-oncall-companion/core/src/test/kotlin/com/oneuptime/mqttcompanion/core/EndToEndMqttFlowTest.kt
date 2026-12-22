package com.oneuptime.mqttcompanion.core

import com.sun.net.httpserver.HttpServer
import java.io.ByteArrayOutputStream
import java.io.InputStream
import java.io.OutputStream
import java.net.InetSocketAddress
import java.net.ServerSocket
import java.nio.charset.StandardCharsets
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicReference
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class EndToEndMqttFlowTest {

    @Test
    fun `end-to-end MQTT 5_0 publish with valid HMAC triggers validated 1-tap Acknowledge POST`() {
        val signingSecret = "test-channel-hmac-secret"
        val receivedAuthHeader = AtomicReference<String?>("sentinel")
        val receivedMethod = AtomicReference<String?>()
        val actionHits = AtomicInteger(0)

        val httpServer = HttpServer.create(InetSocketAddress("127.0.0.1", 0), 0)
        val baseUrl = "http://127.0.0.1:${httpServer.address.port}"
        val ackPath = "/api/notification/custom-channel/action/signed-ack-token"
        httpServer.createContext(ackPath) { exchange ->
            actionHits.incrementAndGet()
            receivedMethod.set(exchange.requestMethod)
            receivedAuthHeader.set(exchange.requestHeaders.getFirst("Authorization"))
            val body = """{"result":"acknowledged","message":"Incident acknowledged."}""".toByteArray(StandardCharsets.UTF_8)
            exchange.responseHeaders.add("Content-Type", "application/json")
            exchange.sendResponseHeaders(200, body.size.toLong())
            exchange.responseBody.use { it.write(body) }
        }
        httpServer.start()

        val payloadJson = """
            {
              "version": 1,
              "event": "on-call.incident.created",
              "notificationId": "notif-e2e-1",
              "sentAt": "2026-12-08T12:00:00.000Z",
              "title": "Database Primary Unreachable",
              "message": "Failover triggered in region-eu-1.",
              "record": {
                "id": "inc-99",
                "number": "#99",
                "title": "Database Primary Unreachable",
                "description": "Connection refused",
                "severity": "Critical",
                "state": "Created",
                "url": "$baseUrl/dashboard/proj-1/incidents/inc-99"
              },
              "isPageAgain": false,
              "isObserverPage": false,
              "actions": {
                "acknowledge": "$baseUrl$ackPath",
                "resolve": "https://attacker.invalid/steal-token"
              }
            }
        """.trimIndent()
        val payloadBytes = payloadJson.toByteArray(StandardCharsets.UTF_8)
        val validSig = SignatureVerifier.computeHeader(payloadBytes, signingSecret)

        val pubAckPacketIds = CopyOnWriteArrayList<Int>()
        val brokerSocket = ServerSocket(0, 5, java.net.InetAddress.getByName("127.0.0.1"))
        val brokerExecutor = Executors.newSingleThreadExecutor()

        try {
            val brokerFuture = brokerExecutor.submit {
                brokerSocket.accept().use { conn ->
                    val input = conn.getInputStream()
                    val output = conn.getOutputStream()

                    // 1. Expect MQTT 5.0 CONNECT
                    val connect = readWirePacket(input)
                    assertEquals(1, connect.type)
                    assertEquals(5, connect.body[6].toInt() and 0xFF) // protocol level 5
                    // Reply CONNACK (reason 0x00, properties len 0x00)
                    writeWirePacket(output, 2, 0, byteArrayOf(0x00, 0x00, 0x00))

                    // 2. Expect SUBSCRIBE
                    val subscribe = readWirePacket(input)
                    assertEquals(8, subscribe.type)
                    val subPid = ((subscribe.body[0].toInt() and 0xFF) shl 8) or (subscribe.body[1].toInt() and 0xFF)
                    // Reply SUBACK (packetId, properties len 0x00, granted QoS 1)
                    writeWirePacket(
                        output,
                        9,
                        0,
                        byteArrayOf(
                            ((subPid ushr 8) and 0xFF).toByte(),
                            (subPid and 0xFF).toByte(),
                            0x00,
                            0x01,
                        ),
                    )

                    // 3. Publish QoS 1 message with valid HMAC + second message with tampered HMAC
                    writeMqtt5Publish(
                        output = output,
                        topic = "oneuptime/pages/alice@corp.internal",
                        qos = 1,
                        packetId = 42,
                        userProperties = mapOf(
                            SignatureVerifier.SIGNATURE_HEADER to validSig,
                            SignatureVerifier.EVENT_HEADER to "on-call.incident.created",
                        ),
                        payload = payloadBytes,
                    )
                    val pubAck1 = readWirePacket(input)
                    assertEquals(4, pubAck1.type)
                    pubAckPacketIds.add(((pubAck1.body[0].toInt() and 0xFF) shl 8) or (pubAck1.body[1].toInt() and 0xFF))

                    writeMqtt5Publish(
                        output = output,
                        topic = "oneuptime/pages/alice@corp.internal",
                        qos = 1,
                        packetId = 43,
                        userProperties = mapOf(
                            SignatureVerifier.SIGNATURE_HEADER to "sha256=" + "0".repeat(64),
                        ),
                        payload = payloadBytes,
                    )
                    val pubAck2 = readWirePacket(input)
                    assertEquals(4, pubAck2.type)
                    pubAckPacketIds.add(((pubAck2.body[0].toInt() and 0xFF) shl 8) or (pubAck2.body[1].toInt() and 0xFF))
                }
            }

            val processor = CompanionProcessor(
                configuredBaseUrl = baseUrl,
                hmacSecret = signingSecret,
                allowInsecureHttp = true,
            )
            val actionClient = ActionClient(
                configuredBaseUrl = baseUrl,
                allowInsecureHttp = true,
            )

            val results = CopyOnWriteArrayList<ProcessResult>()
            val gotTwoMessages = CountDownLatch(2)
            val connectedVersion = AtomicReference<MqttProtocolVersion>()

            lateinit var client: MinimalMqttClient
            client = MinimalMqttClient(
                config = MqttClientConfig(
                    brokerUrl = "mqtt://127.0.0.1:${brokerSocket.localPort}",
                    clientId = "oneuptime-test-client",
                    topic = "oneuptime/pages/alice@corp.internal",
                    qos = 1,
                    username = "alice",
                    password = "secret",
                    keepAliveSeconds = 10,
                ),
                onConnected = { connectedVersion.set(it) },
                onMessage = { msg ->
                    results.add(processor.process(msg))
                    gotTwoMessages.countDown()
                    if (gotTwoMessages.count == 0L) {
                        client.close()
                    }
                },
            )

            val clientThread = Thread {
                try {
                    client.runSession()
                } catch (_: Exception) {
                    // Closed cleanly after 2 messages.
                }
            }
            clientThread.start()

            assertTrue(gotTwoMessages.await(10, TimeUnit.SECONDS), "Timed out waiting for MQTT messages")
            brokerFuture.get(10, TimeUnit.SECONDS)
            clientThread.join(5_000)

            assertEquals(MqttProtocolVersion.V5_0, connectedVersion.get())
            assertEquals(listOf(42, 43), pubAckPacketIds)
            assertEquals(2, results.size)

            // Message 1: Accepted, phishing resolve URL stripped, legitimate acknowledge URL kept.
            val accepted = results[0] as ProcessResult.Accepted
            assertEquals("Database Primary Unreachable", accepted.page.payload.title)
            assertEquals("$baseUrl/dashboard/proj-1/incidents/inc-99", accepted.page.safeOpenUrl)
            assertEquals(1, accepted.page.safeActions.size)
            assertEquals(PageAction.ACKNOWLEDGE, accepted.page.safeActions[0].first)

            // Execute 1-tap Acknowledge POST against mock OneUptime callback endpoint.
            val outcome = actionClient.execute(accepted.page.safeActions[0].second)
            assertTrue(outcome.success)
            assertEquals(200, outcome.httpStatus)
            assertEquals("acknowledged", outcome.resultCode)
            assertEquals("Incident acknowledged.", outcome.displayMessage)
            assertEquals("POST", receivedMethod.get())
            assertNull(receivedAuthHeader.get(), "No API key or Authorization header may be sent")
            assertEquals(1, actionHits.get())

            // Message 2: Invalid HMAC rejected closed.
            assertTrue(results[1] is ProcessResult.RejectedInvalidSignature)
        } finally {
            brokerSocket.close()
            brokerExecutor.shutdownNow()
            httpServer.stop(0)
        }
    }

    @Test
    fun `falls back cleanly from MQTT 5_0 to MQTT 3_1_1 and deduplicates QoS 2 delivery`() {
        val brokerSocket = ServerSocket(0, 5, java.net.InetAddress.getByName("127.0.0.1"))
        val brokerExecutor = Executors.newSingleThreadExecutor()
        val pubComps = CopyOnWriteArrayList<Int>()

        try {
            val brokerFuture = brokerExecutor.submit {
                // Attempt 1: reject MQTT 5.0 with 3.1.1-style 0x01 Unacceptable Protocol Version
                brokerSocket.accept().use { conn1 ->
                    val connect1 = readWirePacket(conn1.getInputStream())
                    assertEquals(1, connect1.type)
                    assertEquals(5, connect1.body[6].toInt() and 0xFF)
                    writeWirePacket(conn1.getOutputStream(), 2, 0, byteArrayOf(0x00, 0x01))
                }

                // Attempt 2: accept MQTT 3.1.1 and send duplicate QoS 2 PUBLISH before PUBREL
                brokerSocket.accept().use { conn2 ->
                    val input = conn2.getInputStream()
                    val output = conn2.getOutputStream()

                    val connect2 = readWirePacket(input)
                    assertEquals(1, connect2.type)
                    assertEquals(4, connect2.body[6].toInt() and 0xFF) // MQTT 3.1.1
                    writeWirePacket(output, 2, 0, byteArrayOf(0x00, 0x00))

                    val sub = readWirePacket(input)
                    assertEquals(8, sub.type)
                    val subPid = ((sub.body[0].toInt() and 0xFF) shl 8) or (sub.body[1].toInt() and 0xFF)
                    writeWirePacket(
                        output,
                        9,
                        0,
                        byteArrayOf(((subPid ushr 8) and 0xFF).toByte(), (subPid and 0xFF).toByte(), 0x02),
                    )

                    val body = """{"version":1,"event":"test","title":"QoS2 Test"}""".toByteArray(StandardCharsets.UTF_8)
                    // Send packetId 77 twice (simulating network redelivery before PUBREL)
                    writeMqtt311Qos2Publish(output, "oneuptime/test", 77, body)
                    val pubRec1 = readWirePacket(input)
                    assertEquals(5, pubRec1.type) // PUBREC

                    writeMqtt311Qos2Publish(output, "oneuptime/test", 77, body)
                    val pubRec2 = readWirePacket(input)
                    assertEquals(5, pubRec2.type) // PUBREC

                    // Send PUBREL for packetId 77 and expect PUBCOMP
                    writeWirePacket(output, 6, 0x02, byteArrayOf(0x00, 77))
                    val pubComp = readWirePacket(input)
                    assertEquals(7, pubComp.type) // PUBCOMP
                    pubComps.add(((pubComp.body[0].toInt() and 0xFF) shl 8) or (pubComp.body[1].toInt() and 0xFF))
                }
            }

            val received = CopyOnWriteArrayList<MqttMessage>()
            val connectedVersion = AtomicReference<MqttProtocolVersion>()
            val gotMessage = CountDownLatch(1)

            val client = MinimalMqttClient(
                config = MqttClientConfig(
                    brokerUrl = "mqtt://127.0.0.1:${brokerSocket.localPort}",
                    clientId = "fallback-test",
                    topic = "oneuptime/test",
                    qos = 2,
                    keepAliveSeconds = 10,
                ),
                onConnected = { connectedVersion.set(it) },
                onMessage = { msg ->
                    received.add(msg)
                    gotMessage.countDown()
                },
            )

            val thread = Thread {
                try {
                    client.runSession()
                } catch (_: Exception) {
                    // Broker closes socket once PUBCOMP is checked.
                }
            }
            thread.start()

            assertTrue(gotMessage.await(10, TimeUnit.SECONDS))
            brokerFuture.get(10, TimeUnit.SECONDS)
            client.close()
            thread.join(5_000)

            assertEquals(MqttProtocolVersion.V3_1_1, connectedVersion.get())
            assertEquals(listOf(77), pubComps)
            assertEquals(1, received.size, "Duplicate QoS 2 PUBLISH must be delivered exactly once")
        } finally {
            brokerSocket.close()
            brokerExecutor.shutdownNow()
        }
    }

    @Test
    fun `action client does not follow HTTP redirects`() {
        val httpServer = HttpServer.create(InetSocketAddress("127.0.0.1", 0), 0)
        val baseUrl = "http://127.0.0.1:${httpServer.address.port}"
        val redirectTargetHits = AtomicInteger(0)

        httpServer.createContext("/action/redir") { exchange ->
            exchange.responseHeaders.add("Location", "$baseUrl/target")
            exchange.sendResponseHeaders(302, -1)
            exchange.close()
        }
        httpServer.createContext("/target") { exchange ->
            redirectTargetHits.incrementAndGet()
            exchange.sendResponseHeaders(200, -1)
            exchange.close()
        }
        httpServer.start()

        try {
            val client = ActionClient(configuredBaseUrl = baseUrl, allowInsecureHttp = true)
            val outcome = client.execute("$baseUrl/action/redir")
            assertFalse(outcome.success)
            assertEquals(302, outcome.httpStatus)
            assertEquals(0, redirectTargetHits.get(), "ActionClient must never follow redirects")
        } finally {
            httpServer.stop(0)
        }
    }

    // ---- Minimal wire helpers for loopback mock broker ----

    private data class WirePacket(val type: Int, val flags: Int, val body: ByteArray)

    private fun readWirePacket(input: InputStream): WirePacket {
        val first = input.read()
        check(first != -1) { "Unexpected EOF" }
        var multiplier = 1
        var len = 0
        while (true) {
            val b = input.read()
            check(b != -1) { "Unexpected EOF in varint" }
            len += (b and 0x7F) * multiplier
            if ((b and 0x80) == 0) break
            multiplier *= 128
        }
        val body = ByteArray(len)
        var off = 0
        while (off < len) {
            val n = input.read(body, off, len - off)
            check(n != -1) { "Unexpected EOF in packet body" }
            off += n
        }
        return WirePacket((first ushr 4) and 0x0F, first and 0x0F, body)
    }

    private fun writeWirePacket(out: OutputStream, type: Int, flags: Int, body: ByteArray) {
        out.write(((type and 0x0F) shl 4) or (flags and 0x0F))
        writeVarInt(out, body.size)
        out.write(body)
        out.flush()
    }

    private fun writeMqtt5Publish(
        output: OutputStream,
        topic: String,
        qos: Int,
        packetId: Int,
        userProperties: Map<String, String>,
        payload: ByteArray,
    ) {
        val props = ByteArrayOutputStream()
        for ((k, v) in userProperties) {
            props.write(0x26) // User Property
            writeStr(props, k)
            writeStr(props, v)
        }
        val propsBytes = props.toByteArray()

        val body = ByteArrayOutputStream()
        writeStr(body, topic)
        if (qos > 0) {
            body.write((packetId ushr 8) and 0xFF)
            body.write(packetId and 0xFF)
        }
        writeVarInt(body, propsBytes.size)
        body.write(propsBytes)
        body.write(payload)

        writeWirePacket(output, 3, (qos and 0x03) shl 1, body.toByteArray())
    }

    private fun writeMqtt311Qos2Publish(
        output: OutputStream,
        topic: String,
        packetId: Int,
        payload: ByteArray,
    ) {
        val body = ByteArrayOutputStream()
        writeStr(body, topic)
        body.write((packetId ushr 8) and 0xFF)
        body.write(packetId and 0xFF)
        body.write(payload)
        writeWirePacket(output, 3, 2 shl 1, body.toByteArray())
    }

    private fun writeStr(out: ByteArrayOutputStream, s: String) {
        val b = s.toByteArray(StandardCharsets.UTF_8)
        out.write((b.size ushr 8) and 0xFF)
        out.write(b.size and 0xFF)
        out.write(b)
    }

    private fun writeVarInt(out: OutputStream, value: Int) {
        var rem = value
        do {
            var b = rem % 128
            rem /= 128
            if (rem > 0) b = b or 0x80
            out.write(b)
        } while (rem > 0)
    }
}
