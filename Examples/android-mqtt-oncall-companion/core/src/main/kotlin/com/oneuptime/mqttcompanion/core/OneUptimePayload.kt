package com.oneuptime.mqttcompanion.core

/**
 * Typed representation of OneUptime's Custom Notification Channel JSON v1 payload.
 * Mirrors `packages/Common/Types/CustomNotificationChannel/CustomNotificationChannelPayload.ts`.
 */
enum class OneUptimeEventType(val wireValue: String) {
    INCIDENT_CREATED("on-call.incident.created"),
    ALERT_CREATED("on-call.alert.created"),
    INCIDENT_EPISODE_CREATED("on-call.incidentEpisode.created"),
    ALERT_EPISODE_CREATED("on-call.alertEpisode.created"),
    NOTIFICATION("notification"),
    TEST("test"),
    UNKNOWN("unknown");

    val isOnCallPage: Boolean
        get() = this == INCIDENT_CREATED ||
            this == ALERT_CREATED ||
            this == INCIDENT_EPISODE_CREATED ||
            this == ALERT_EPISODE_CREATED

    companion object {
        fun fromWire(value: String?): OneUptimeEventType {
            return entries.firstOrNull { it.wireValue == value } ?: UNKNOWN
        }
    }
}

enum class PageAction(val jsonKey: String, val displayLabel: String) {
    ACKNOWLEDGE("acknowledge", "Acknowledge"),
    ESCALATE("escalate", "Escalate"),
    RESOLVE("resolve", "Resolve"),
}

data class NamedReference(
    val id: String,
    val name: String,
)

data class PayloadRecord(
    val id: String,
    val number: String,
    val title: String,
    val description: String,
    val severity: String,
    val state: String,
    val url: String,
)

data class PayloadActions(
    val acknowledge: String?,
    val escalate: String?,
    val resolve: String?,
) {
    fun urlFor(action: PageAction): String? = when (action) {
        PageAction.ACKNOWLEDGE -> acknowledge
        PageAction.ESCALATE -> escalate
        PageAction.RESOLVE -> resolve
    }
}

data class OneUptimePayload(
    val version: Int,
    val event: OneUptimeEventType,
    val rawEvent: String,
    val notificationId: String?,
    val sentAt: String,
    val title: String,
    val message: String,
    val channel: NamedReference?,
    val project: NamedReference?,
    val recordType: String?,
    val record: PayloadRecord?,
    val isPageAgain: Boolean,
    val isObserverPage: Boolean,
    val actions: PayloadActions?,
    val url: String?,
) {
    /**
     * Best URL to open when tapping the notification: record URL for pages,
     * else notification URL.
     */
    val openUrl: String?
        get() = record?.url?.takeIf { it.isNotBlank() } ?: url?.takeIf { it.isNotBlank() }

    /**
     * Observer pages inform a member without allowing escalation.
     */
    fun availableActions(): List<Pair<PageAction, String>> {
        val links = actions ?: return emptyList()
        val list = mutableListOf<Pair<PageAction, String>>()
        links.acknowledge?.takeIf { it.isNotBlank() }?.let { list.add(PageAction.ACKNOWLEDGE to it) }
        if (!isObserverPage) {
            links.escalate?.takeIf { it.isNotBlank() }?.let { list.add(PageAction.ESCALATE to it) }
        }
        links.resolve?.takeIf { it.isNotBlank() }?.let { list.add(PageAction.RESOLVE to it) }
        return list
    }
}
