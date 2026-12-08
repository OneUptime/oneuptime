import { describe, expect, test } from "@jest/globals";
import {
  CustomChannelTransport,
  DEFAULT_MQTT_TOPIC_TEMPLATE,
  MqttTopicTemplateContext,
  extractMqttTopicContextFromPayload,
  isCustomChannelTransport,
  isValidMqttQos,
  normalizeCustomChannelTransport,
  normalizeMqttQos,
  renderMqttTopicTemplate,
  sanitizeMqttTopicSegmentValue,
  validateMqttClientIdPrefix,
  validateMqttTopicTemplate,
} from "../../../Types/CustomNotificationChannel/CustomChannelTransport";
import {
  CustomChannelEvent,
  buildCustomChannelPagePayload,
  buildCustomChannelTestPayload,
  CustomChannelRecordType,
  CustomChannelAction,
} from "../../../Types/CustomNotificationChannel/CustomNotificationChannelPayload";
import { JSONObject } from "../../../Types/JSON";

describe("CustomChannelTransport", () => {
  test("recognizes and normalizes http and mqtt transports", () => {
    expect(isCustomChannelTransport("http")).toBe(true);
    expect(isCustomChannelTransport("mqtt")).toBe(true);
    expect(isCustomChannelTransport("amqp")).toBe(false);
    expect(isCustomChannelTransport(undefined)).toBe(false);

    expect(normalizeCustomChannelTransport("mqtt")).toBe(
      CustomChannelTransport.Mqtt,
    );
    expect(normalizeCustomChannelTransport("http")).toBe(
      CustomChannelTransport.Http,
    );
    expect(normalizeCustomChannelTransport(undefined)).toBe(
      CustomChannelTransport.Http,
    );
    expect(normalizeCustomChannelTransport("unknown")).toBe(
      CustomChannelTransport.Http,
    );
  });

  test("validates and normalizes QoS levels", () => {
    expect(isValidMqttQos(0)).toBe(true);
    expect(isValidMqttQos(1)).toBe(true);
    expect(isValidMqttQos(2)).toBe(true);
    expect(isValidMqttQos(3)).toBe(false);
    expect(isValidMqttQos(-1)).toBe(false);

    expect(normalizeMqttQos(0)).toBe(0);
    expect(normalizeMqttQos("0")).toBe(0);
    expect(normalizeMqttQos(1)).toBe(1);
    expect(normalizeMqttQos(2)).toBe(2);
    expect(normalizeMqttQos("2")).toBe(2);
    expect(normalizeMqttQos(undefined)).toBe(1);
    expect(normalizeMqttQos(99)).toBe(1);
  });

  test("renders all supported topic template tokens", () => {
    const rendered: string = renderMqttTopicTemplate(
      "org/{{project.id}}/{{channel.id}}/{{recordType}}/{{event}}/{{user.id}}/{{user.email}}",
      {
        projectId: "proj-1",
        channelId: "chan-2",
        recordType: "incident",
        event: "on-call.incident.created",
        userId: "user-3",
        userEmail: "alice@example.gov",
      },
    );

    expect(rendered).toBe(
      "org/proj-1/chan-2/incident/on-call.incident.created/user-3/alice@example.gov",
    );
  });

  test("sanitizes wildcards, slashes, backslashes, null bytes, and control chars in user values", () => {
    expect(
      sanitizeMqttTopicSegmentValue("alice+tag#evil/admin\\root\u0000\r\n"),
    ).toBe("alice_tag_evil_admin_root");

    const rendered: string = renderMqttTopicTemplate(
      DEFAULT_MQTT_TOPIC_TEMPLATE,
      {
        userEmail: "evil/../../+#\u0000\n@example.com",
      },
    );

    expect(rendered).toBe("oneuptime/pages/evil_.._..___@example.com");
    expect(rendered).not.toContain("+");
    expect(rendered).not.toContain("#");
    expect(rendered).not.toContain("\u0000");
    expect(rendered.split("/")).toHaveLength(3);
  });

  test("rejects static topic templates containing wildcards, control chars, or unknown tokens", () => {
    expect(validateMqttTopicTemplate("")).toMatch(/required/i);
    expect(validateMqttTopicTemplate("oneuptime/+/pages")).toMatch(
      /wildcards/i,
    );
    expect(validateMqttTopicTemplate("oneuptime/#")).toMatch(/wildcards/i);
    expect(validateMqttTopicTemplate("oneuptime/\u0000/pages")).toMatch(
      /wildcards|control/i,
    );
    expect(validateMqttTopicTemplate("oneuptime/{{user.secret}}")).toMatch(
      /Unsupported MQTT topic template variable/i,
    );
    expect(validateMqttTopicTemplate(DEFAULT_MQTT_TOPIC_TEMPLATE)).toBeNull();
  });

  test("rejects overly long rendered topics beyond MQTT 65535-byte limit", () => {
    const hugeEmail: string = `${"a".repeat(66000)}@example.com`;
    expect(() => {
      renderMqttTopicTemplate(DEFAULT_MQTT_TOPIC_TEMPLATE, {
        userEmail: hugeEmail,
      });
    }).toThrow(/65535/);
  });

  test("validates MQTT client ID prefix", () => {
    expect(validateMqttClientIdPrefix(undefined)).toBeNull();
    expect(validateMqttClientIdPrefix("")).toBeNull();
    expect(validateMqttClientIdPrefix("oneuptime-prod_1.0")).toBeNull();
    expect(validateMqttClientIdPrefix("bad space")).toMatch(/1 to 40/);
    expect(validateMqttClientIdPrefix("a".repeat(41))).toMatch(/1 to 40/);
    expect(validateMqttClientIdPrefix("bad/slash")).toMatch(/1 to 40/);
  });

  test("extracts topic context cleanly from canonical page and test payloads", () => {
    const pagePayload: JSONObject = buildCustomChannelPagePayload({
      event: CustomChannelEvent.IncidentCreated,
      notificationId: "notif-1",
      sentAt: new Date("2026-12-08T10:00:00.000Z"),
      channel: { id: "chan-1", name: "GovPager" },
      title: "Incident INC-7",
      message: "DB down",
      project: { id: "proj-9", name: "Defense Ops" },
      user: { id: "user-5", name: "Jane", email: "jane@agency.gov" },
      recordType: CustomChannelRecordType.Incident,
      record: {
        id: "inc-7",
        number: "INC-7",
        title: "DB down",
        description: "Primary DB unreachable",
        severity: "Critical",
        state: "Created",
        url: "https://oneuptime.internal/dashboard/proj-9/incidents/inc-7",
      },
      isPageAgain: false,
      actions: {
        [CustomChannelAction.Acknowledge]: "https://oneuptime.internal/ack",
        [CustomChannelAction.Escalate]: "https://oneuptime.internal/esc",
        [CustomChannelAction.Resolve]: "https://oneuptime.internal/res",
      },
    });

    const pageCtx: MqttTopicTemplateContext =
      extractMqttTopicContextFromPayload({
        payload: pagePayload,
        eventType: CustomChannelEvent.IncidentCreated,
        channelId: "chan-1",
      });

    expect(pageCtx).toEqual({
      userId: "user-5",
      userEmail: "jane@agency.gov",
      projectId: "proj-9",
      event: "on-call.incident.created",
      recordType: "incident",
      channelId: "chan-1",
    });

    const testPayload: JSONObject = buildCustomChannelTestPayload({
      sentAt: new Date("2026-12-08T10:00:00.000Z"),
      channel: { id: "chan-1", name: "GovPager" },
      user: { id: "user-5", name: "Jane", email: "jane@agency.gov" },
    });

    const renderedTestTopic: string = renderMqttTopicTemplate(
      "oneuptime/{{project.id}}/{{recordType}}/{{user.email}}",
      extractMqttTopicContextFromPayload({
        payload: testPayload,
        eventType: CustomChannelEvent.Test,
        channelId: "chan-1",
      }),
    );

    expect(renderedTestTopic).toBe("oneuptime/none/none/jane@agency.gov");
  });
});
