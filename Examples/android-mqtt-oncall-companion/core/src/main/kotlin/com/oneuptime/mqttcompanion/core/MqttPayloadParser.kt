package com.oneuptime.mqttcompanion.core

/**
 * Parses OneUptime Custom Notification Channel v1 JSON payloads received over MQTT.
 */
object MqttPayloadParser {
    const val SUPPORTED_VERSION: Int = 1

    fun parse(rawJson: String): OneUptimePayload {
        val root = MinimalJson.parseObject(rawJson)
        val versionNum = (root["version"] as? Number)?.toInt()
            ?: throw IllegalArgumentException("Payload is missing integer 'version' field.")
        if (versionNum != SUPPORTED_VERSION) {
            throw IllegalArgumentException("Unsupported payload version: $versionNum (expected $SUPPORTED_VERSION).")
        }

        val rawEvent = root.stringOrNull("event")
            ?: throw IllegalArgumentException("Payload is missing 'event' field.")
        val eventType = OneUptimeEventType.fromWire(rawEvent)

        val recordObj = root.objectOrNull("record")
        val record = recordObj?.let {
            PayloadRecord(
                id = it.stringOrEmpty("id"),
                number = it.stringOrEmpty("number"),
                title = it.stringOrEmpty("title"),
                description = it.stringOrEmpty("description"),
                severity = it.stringOrEmpty("severity"),
                state = it.stringOrEmpty("state"),
                url = it.stringOrEmpty("url"),
            )
        }

        val actionsObj = root.objectOrNull("actions")
        val actions = actionsObj?.let {
            PayloadActions(
                acknowledge = it.stringOrNull("acknowledge"),
                escalate = it.stringOrNull("escalate"),
                resolve = it.stringOrNull("resolve"),
            )
        }

        val title = root.stringOrNull("title")?.takeIf { it.isNotBlank() }
            ?: record?.title?.takeIf { it.isNotBlank() }
            ?: "OneUptime On-Call Notification"

        return OneUptimePayload(
            version = versionNum,
            event = eventType,
            rawEvent = rawEvent,
            notificationId = root.stringOrNull("notificationId"),
            sentAt = root.stringOrEmpty("sentAt"),
            title = title,
            message = root.stringOrEmpty("message"),
            channel = root.referenceOrNull("channel"),
            project = root.referenceOrNull("project"),
            recordType = root.stringOrNull("recordType"),
            record = record,
            isPageAgain = root["isPageAgain"] as? Boolean ?: false,
            isObserverPage = root["isObserverPage"] as? Boolean ?: false,
            actions = actions,
            url = root.stringOrNull("url"),
        )
    }

    @Suppress("UNCHECKED_CAST")
    private fun Map<String, Any?>.objectOrNull(key: String): Map<String, Any?>? {
        return this[key] as? Map<String, Any?>
    }

    private fun Map<String, Any?>.stringOrNull(key: String): String? {
        return this[key] as? String
    }

    private fun Map<String, Any?>.stringOrEmpty(key: String): String {
        return (this[key] as? String) ?: ""
    }

    private fun Map<String, Any?>.referenceOrNull(key: String): NamedReference? {
        val obj = objectOrNull(key) ?: return null
        return NamedReference(
            id = obj.stringOrEmpty("id"),
            name = obj.stringOrEmpty("name"),
        )
    }
}
