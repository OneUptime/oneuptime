import { describe, expect, test } from "@jest/globals";
import NotificationSettingEventType from "../../../Types/NotificationSetting/NotificationSettingEventType";
import WhatsAppTemplateMessages, {
  WhatsAppTemplateId,
  WhatsAppTemplateIds,
  WhatsAppTemplateLanguage,
} from "../../../Types/WhatsApp/WhatsAppTemplates";
import {
  WHATSAPP_TEMPLATE_BY_EVENT_TYPE,
  getWhatsAppTemplateIdOfEvent,
  hasWhatsAppTemplate,
  isNotificationChannelOfferedForEvent,
} from "../../../Types/WhatsApp/WhatsAppEventTemplates";
import {
  createWhatsAppMessageFromTemplate,
  getWhatsAppTemplateIdForEventType,
} from "../../../Server/Utils/WhatsAppTemplateUtil";

/*
 * WHICH NOTIFICATION SETTINGS WHATSAPP CAN SEND (#9715).
 *
 * WhatsApp delivers only messages made from a template Meta has approved.
 * Notification Settings offered a WhatsApp switch for every event, and for
 * 24 of them nothing could be sent: four senders handed over a plain body,
 * which the notification service refused (a failed WhatsApp log each time),
 * and the rest handed over nothing. One map now says which events WhatsApp
 * can send, and through which approved template; the senders build their
 * messages from it and the page offers WhatsApp from it.
 */

const E: typeof NotificationSettingEventType = NotificationSettingEventType;

// Every event the issue named, with the seven owner-added events #9731 added to it.
const NO_APPROVED_TEMPLATE: ReadonlyArray<NotificationSettingEventType> = [
  E.SEND_SLO_OWNER_STATUS_CHANGE_NOTIFICATION,
  E.SEND_SLO_OWNER_ADDED_NOTIFICATION,
  E.SEND_DATA_ASSET_OWNER_ADDED_NOTIFICATION,
  E.SEND_DATA_PIPELINE_OWNER_ADDED_NOTIFICATION,
  E.SEND_DATA_STORE_OWNER_ADDED_NOTIFICATION,
  E.SEND_INCOMING_CALL_MISSED_OWNER_NOTIFICATION,
  E.SEND_EXCEPTION_ASSIGNED_NOTIFICATION,
  // A mention in a postmortem (#12074): no approved template either.
  E.SEND_POSTMORTEM_MENTION_NOTIFICATION,
  E.SEND_SECURITY_CASE_OPENED_NOTIFICATION,
  E.SEND_SECURITY_CASE_ASSIGNED_NOTIFICATION,
  E.SEND_SECURITY_PLAYBOOK_APPROVAL_NOTIFICATION,
  E.SEND_SECURITY_CASE_TARGET_NOTIFICATION,
  E.SEND_SECURITY_CASE_TASK_ASSIGNED_NOTIFICATION,
  // A step of a security case that stopped holding (#10340): security cases send no WhatsApp.
  E.SEND_SECURITY_CASE_STEP_REGRESSED_NOTIFICATION,
  // OneUptime AI handing a security case to people (#10352): nor does this one.
  E.SEND_SECURITY_CASE_AI_HANDED_OFF_NOTIFICATION,
  E.SEND_SECURITY_HUNT_FOUND_NOTIFICATION,
  E.SEND_PUBLIC_NOTE_APPROVAL_REQUESTED_NOTIFICATION,
  E.SEND_PUBLIC_NOTE_APPROVAL_DECIDED_NOTIFICATION,
  E.SEND_WHEN_USER_ON_CALL_SHIFT_IS_REASSIGNED,
  E.SEND_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED_NOTIFICATION,
  E.SEND_DASHBOARD_OWNER_ADDED_NOTIFICATION,
  E.SEND_WORKFLOW_OWNER_ADDED_NOTIFICATION,
  E.SEND_RUNBOOK_OWNER_ADDED_NOTIFICATION,
  E.SEND_ON_CALL_POLICY_OWNER_ADDED_NOTIFICATION,
  E.SEND_ON_CALL_SCHEDULE_OWNER_ADDED_NOTIFICATION,
  E.SEND_INCOMING_CALL_POLICY_OWNER_ADDED_NOTIFICATION,
  // And the monitor group's and the Runner's new owners (#9758).
  E.SEND_MONITOR_GROUP_OWNER_ADDED_NOTIFICATION,
  E.SEND_RUNNER_OWNER_ADDED_NOTIFICATION,
  /*
   * And a Runner going offline, and coming back (#12963): no approved
   * template's words are true of it, so it goes by email, SMS, a call and
   * push (Workers Runner:UpdateLiveStatus).
   */
  E.SEND_RUNNER_STATUS_CHANGED_OWNER_NOTIFICATION,
  /*
   * And a cloud budget's thresholds (#11221) and its cost reports (#11229),
   * which go by email and chat only, never paged (CloudBudgetNotices,
   * CloudCostReportSender).
   */
  E.SEND_CLOUD_BUDGET_THRESHOLD_NOTIFICATION,
  E.SEND_CLOUD_COST_REPORT_NOTIFICATION,
  /*
   * And an XCP-ng connection's API token about to expire (#11316): no
   * approved template's words are true of it, so it goes by email, SMS, a
   * call and push (XcpNgApiTokenExpiryNotice).
   */
  E.SEND_XCP_NG_API_TOKEN_EXPIRING_NOTIFICATION,
];

const EVERY_EVENT: Array<NotificationSettingEventType> = Object.values(
  NotificationSettingEventType,
);

const CHANNELS: ReadonlyArray<string> = [
  "alertByEmail",
  "alertBySMS",
  "alertByCall",
  "alertByPush",
  "alertByWhatsApp",
  "alertByTelegram",
  "alertBySlack",
  "alertByMicrosoftTeams",
  "alertByMattermost",
  "alertByWebhook",
  "alertByCustomChannel",
];

describe("the events WhatsApp can send", () => {
  test("are every event but those with no approved template", () => {
    const withTemplate: Array<NotificationSettingEventType> =
      EVERY_EVENT.filter(hasWhatsAppTemplate);

    expect([...withTemplate].sort()).toEqual(
      EVERY_EVENT.filter((eventType: NotificationSettingEventType): boolean => {
        return !NO_APPROVED_TEMPLATE.includes(eventType);
      }).sort(),
    );
    expect(withTemplate.length + NO_APPROVED_TEMPLATE.length).toBe(
      EVERY_EVENT.length,
    );
  });

  test.each(NO_APPROVED_TEMPLATE)(
    "%s has none: it is never sent on WhatsApp",
    (eventType: NotificationSettingEventType) => {
      expect(hasWhatsAppTemplate(eventType)).toBe(false);
      expect(getWhatsAppTemplateIdOfEvent(eventType)).toBeNull();
      expect(WHATSAPP_TEMPLATE_BY_EVENT_TYPE[eventType]).toBeUndefined();
      // The senders' builder refuses it, so no sender can hand one over.
      expect(() => {
        return createWhatsAppMessageFromTemplate({ eventType: eventType });
      }).toThrow("WhatsApp template is not defined for event type");
    },
  );

  test.each(
    EVERY_EVENT.filter((eventType: NotificationSettingEventType): boolean => {
      return hasWhatsAppTemplate(eventType);
    }),
  )(
    "%s goes through a template the code knows, in a language it names",
    (eventType: NotificationSettingEventType) => {
      const templateId: WhatsAppTemplateId =
        getWhatsAppTemplateIdOfEvent(eventType)!;

      expect(Object.values(WhatsAppTemplateIds)).toContain(templateId);
      expect(WhatsAppTemplateMessages[templateId]).toBeTruthy();
      expect(WhatsAppTemplateLanguage[templateId]).toBe("en");
      // The server reads the same map.
      expect(getWhatsAppTemplateIdForEventType(eventType)).toBe(templateId);
    },
  );

  test("a reminder that a shift starts soon goes through the approved 'you are next on-call' template", () => {
    expect(
      getWhatsAppTemplateIdOfEvent(E.SEND_BEFORE_USER_ON_CALL_SHIFT_STARTS),
    ).toBe(WhatsAppTemplateIds.OnCallUserIsNextNotification);
  });

  /*
   * A probe a major release behind (#9977) has a template of its own
   * (#10913): the probe status template's "Probe X status is Y" is not true
   * of it - a probe's status is Connected, Disconnected or Behind on its
   * checks - so none is reused.
   */
  test("a probe a major release behind goes through a template of its own, never the probe status one", () => {
    expect(
      getWhatsAppTemplateIdOfEvent(
        E.SEND_PROBE_MAJOR_RELEASE_BEHIND_OWNER_NOTIFICATION,
      ),
    ).toBe(WhatsAppTemplateIds.ProbeMajorReleaseBehindOwnerNotification);
    expect(WhatsAppTemplateIds.ProbeMajorReleaseBehindOwnerNotification).toBe(
      "oneuptime_probe_major_release_behind_owner_notification",
    );
    expect(
      getWhatsAppTemplateIdOfEvent(
        E.SEND_PROBE_MAJOR_RELEASE_BEHIND_OWNER_NOTIFICATION,
      ),
    ).not.toBe(WhatsAppTemplateIds.ProbeStatusChangedOwnerNotification);
    expect(
      isNotificationChannelOfferedForEvent({
        channel: "alertByWhatsApp",
        eventType: E.SEND_PROBE_MAJOR_RELEASE_BEHIND_OWNER_NOTIFICATION,
      }),
    ).toBe(true);
  });

  test("its template's words: which probe, its version and OneUptime's, how far behind, and its page", () => {
    expect(
      WhatsAppTemplateMessages[
        WhatsAppTemplateIds.ProbeMajorReleaseBehindOwnerNotification
      ],
    ).toBe(
      "Probe {{probe_name}} runs {{probe_version}}, {{major_releases_behind}} behind OneUptime {{server_version}}, which it reports to. See what it misses and how to update it using {{probe_link}} on the OneUptime dashboard.",
    );
    expect(
      WhatsAppTemplateLanguage[
        WhatsAppTemplateIds.ProbeMajorReleaseBehindOwnerNotification
      ],
    ).toBe("en");
  });

  /*
   * Shaped like the probe templates Meta has approved: it opens and closes
   * with words of its own, never a variable, and its link is the probe's
   * page on the dashboard, as theirs is.
   */
  test("its template opens and closes with words, and links the probe as the other probe templates do", () => {
    const text: string =
      WhatsAppTemplateMessages[
        WhatsAppTemplateIds.ProbeMajorReleaseBehindOwnerNotification
      ];

    expect(text.startsWith("Probe ")).toBe(true);
    expect(text.endsWith("on the OneUptime dashboard.")).toBe(true);
    expect(text).toContain("using {{probe_link}} on the OneUptime dashboard");
    expect(
      WhatsAppTemplateMessages[WhatsAppTemplateIds.ProbeOwnerAddedNotification],
    ).toContain("using {{probe_link}} on the OneUptime dashboard");
  });

  test("an SLA breach goes through the approved 'still open' reminder", () => {
    expect(
      getWhatsAppTemplateIdOfEvent(
        E.SEND_INCIDENT_SLA_BREACHED_OWNER_NOTIFICATION,
      ),
    ).toBe(WhatsAppTemplateIds.IncidentReminderOwnerNotification);
  });

  test("the map cannot be changed at run time", () => {
    expect(Object.isFrozen(WHATSAPP_TEMPLATE_BY_EVENT_TYPE)).toBe(true);
  });

  test("names only real events", () => {
    for (const eventType of Object.keys(WHATSAPP_TEMPLATE_BY_EVENT_TYPE)) {
      expect(EVERY_EVENT).toContain(eventType);
    }
  });

  test("is never a verification code or a test message, which no notification setting sends", () => {
    const used: Array<WhatsAppTemplateId> = Object.values(
      WHATSAPP_TEMPLATE_BY_EVENT_TYPE,
    ) as Array<WhatsAppTemplateId>;

    expect(used).not.toContain(WhatsAppTemplateIds.VerificationCode);
    expect(used).not.toContain(WhatsAppTemplateIds.TestNotification);
  });
});

describe("whether a channel is offered for an event", () => {
  test.each(
    CHANNELS.filter((channel: string): boolean => {
      return channel !== "alertByWhatsApp";
    }),
  )("%s is offered for every event", (channel: string) => {
    for (const eventType of EVERY_EVENT) {
      expect(
        isNotificationChannelOfferedForEvent({
          channel: channel,
          eventType: eventType,
        }),
      ).toBe(true);
    }
  });

  test("WhatsApp is offered exactly for the events it has an approved template for", () => {
    for (const eventType of EVERY_EVENT) {
      expect({
        eventType,
        offered: isNotificationChannelOfferedForEvent({
          channel: "alertByWhatsApp",
          eventType: eventType,
        }),
      }).toEqual({ eventType, offered: hasWhatsAppTemplate(eventType) });
    }
  });
});
