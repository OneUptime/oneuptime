package com.oneuptime.mqttcompanion.core

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertThrows
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class MqttPayloadParserTest {

    @Test
    fun `parses v1 on-call incident created payload with all action links`() {
        val raw = """
            {
              "version": 1,
              "event": "on-call.incident.created",
              "notificationId": "notif-123",
              "sentAt": "2026-12-08T10:15:00.000Z",
              "channel": { "id": "chan-1", "name": "Ops MQTT" },
              "title": "Critical: Core Router Down",
              "message": "Primary BGP session dropped in DC-West.",
              "project": { "id": "proj-1", "name": "Sovereign Core" },
              "recordType": "incident",
              "record": {
                "id": "inc-42",
                "number": "#42",
                "title": "Core Router Down",
                "description": "Packet loss 100%",
                "severity": "Critical",
                "state": "Created",
                "url": "https://oneuptime.corp.internal/dashboard/proj-1/incidents/inc-42"
              },
              "isPageAgain": true,
              "isObserverPage": false,
              "actions": {
                "acknowledge": "https://oneuptime.corp.internal/api/notification/custom-channel/action/ack-token",
                "escalate": "https://oneuptime.corp.internal/api/notification/custom-channel/action/esc-token",
                "resolve": "https://oneuptime.corp.internal/api/notification/custom-channel/action/res-token"
              }
            }
        """.trimIndent()

        val payload = MqttPayloadParser.parse(raw)

        assertEquals(1, payload.version)
        assertEquals(OneUptimeEventType.INCIDENT_CREATED, payload.event)
        assertTrue(payload.event.isOnCallPage)
        assertEquals("notif-123", payload.notificationId)
        assertEquals("Critical: Core Router Down", payload.title)
        assertEquals("Primary BGP session dropped in DC-West.", payload.message)
        assertEquals("Ops MQTT", payload.channel?.name)
        assertEquals("Sovereign Core", payload.project?.name)
        assertEquals("inc-42", payload.record?.id)
        assertEquals("Critical", payload.record?.severity)
        assertTrue(payload.isPageAgain)
        assertFalse(payload.isObserverPage)
        assertEquals(
            "https://oneuptime.corp.internal/dashboard/proj-1/incidents/inc-42",
            payload.openUrl,
        )
        assertEquals(
            listOf(PageAction.ACKNOWLEDGE, PageAction.ESCALATE, PageAction.RESOLVE),
            payload.availableActions().map { it.first },
        )
    }

    @Test
    fun `observer page omits escalate action`() {
        val raw = """
            {
              "version": 1,
              "event": "on-call.alert.created",
              "title": "Observer Alert",
              "message": "FYI only",
              "isObserverPage": true,
              "actions": {
                "acknowledge": "https://oneuptime.corp.internal/action/ack",
                "escalate": "https://oneuptime.corp.internal/action/esc",
                "resolve": "https://oneuptime.corp.internal/action/res"
              }
            }
        """.trimIndent()

        val payload = MqttPayloadParser.parse(raw)

        assertEquals(OneUptimeEventType.ALERT_CREATED, payload.event)
        assertTrue(payload.isObserverPage)
        assertEquals(
            listOf(PageAction.ACKNOWLEDGE, PageAction.RESOLVE),
            payload.availableActions().map { it.first },
        )
    }

    @Test
    fun `parses incident episode, alert episode, notification, and test events`() {
        val incEp = MqttPayloadParser.parse("""{"version":1,"event":"on-call.incidentEpisode.created","title":"Ep 1"}""")
        assertEquals(OneUptimeEventType.INCIDENT_EPISODE_CREATED, incEp.event)
        assertTrue(incEp.event.isOnCallPage)

        val alertEp = MqttPayloadParser.parse("""{"version":1,"event":"on-call.alertEpisode.created","title":"Ep 2"}""")
        assertEquals(OneUptimeEventType.ALERT_EPISODE_CREATED, alertEp.event)
        assertTrue(alertEp.event.isOnCallPage)

        val testEvt = MqttPayloadParser.parse(
            """{"version":1,"event":"test","title":"Test Channel","message":"Hello \u2713","url":"https://oneuptime.corp.internal/settings"}""",
        )
        assertEquals(OneUptimeEventType.TEST, testEvt.event)
        assertFalse(testEvt.event.isOnCallPage)
        assertEquals("Hello \u2713", testEvt.message)
        assertEquals("https://oneuptime.corp.internal/settings", testEvt.openUrl)
        assertTrue(testEvt.availableActions().isEmpty())

        val notifEvt = MqttPayloadParser.parse("""{"version":1,"event":"notification","title":"General"}""")
        assertEquals(OneUptimeEventType.NOTIFICATION, notifEvt.event)
        assertNull(notifEvt.openUrl)
    }

    @Test
    fun `rejects unsupported version, missing fields, malformed JSON, and excessive nesting`() {
        assertThrows(IllegalArgumentException::class.java) {
            MqttPayloadParser.parse("""{"version":2,"event":"test"}""")
        }
        assertThrows(IllegalArgumentException::class.java) {
            MqttPayloadParser.parse("""{"event":"test"}""")
        }
        assertThrows(IllegalArgumentException::class.java) {
            MqttPayloadParser.parse("""{"version":1}""")
        }
        assertThrows(IllegalArgumentException::class.java) {
            MqttPayloadParser.parse("""not json""")
        }
        assertThrows(IllegalArgumentException::class.java) {
            MqttPayloadParser.parse("""[1, 2, 3]""")
        }

        val deep = "{\"a\":".repeat(40) + "1" + "}".repeat(40)
        assertThrows(IllegalArgumentException::class.java) {
            MqttPayloadParser.parse(deep)
        }
    }
}
