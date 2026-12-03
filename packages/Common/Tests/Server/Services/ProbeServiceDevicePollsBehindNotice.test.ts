/*
 * While a probe is behind on its network device polls, the devices waiting
 * in its queue keep their monitors' last status rather than being called
 * offline (NetworkDeviceStalePoll), and the probe's owners are told once a
 * spell (NetworkDeviceProbeBehindNotice) through the probe's own status
 * notification: a probe's status is Connected, Disconnected or Behind. This
 * pins what they are told, on every channel, and that a connection status
 * change still says what it always did.
 *
 * Everything below the service boundary is spied - no database.
 */

import ProbeService, {
  ProbeDevicePollsBehind,
  Service as ProbeServiceClass,
} from "../../../Server/Services/ProbeService";
import UserNotificationSettingService from "../../../Server/Services/UserNotificationSettingService";
import DatabaseConfig from "../../../Server/DatabaseConfig";
import Probe, {
  ProbeConnectionStatus,
} from "../../../Models/DatabaseModels/Probe";
import Project from "../../../Models/DatabaseModels/Project";
import User from "../../../Models/DatabaseModels/User";
import URL from "../../../Types/API/URL";
import OneUptimeDate from "../../../Types/Date";
import EmailTemplateType from "../../../Types/Email/EmailTemplateType";
import NotificationSettingEventType from "../../../Types/NotificationSetting/NotificationSettingEventType";
import ObjectID from "../../../Types/ObjectID";
import { getJestSpyOn } from "../../Spy";
import { afterEach, beforeEach, describe, expect, it } from "@jest/globals";

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const PROBE_ID: ObjectID = new ObjectID("22222222-2222-4222-8222-222222222222");
const OWNER_ID: ObjectID = new ObjectID("33333333-3333-4333-8333-333333333333");

const DASHBOARD_URL: string = "https://oneuptime.example.com/dashboard";
const PROBE_NAME: string = "Frankfurt probe";
const BEHIND_SINCE: Date = new Date("2026-12-03T09:15:00.000Z");
const LAST_ALIVE: Date = new Date("2026-12-03T11:59:30.000Z");

type SentNotification = Parameters<
  typeof UserNotificationSettingService.sendUserNotification
>[0];

const BEHIND: ProbeDevicePollsBehind = {
  behindSince: BEHIND_SINCE,
  behindBy: "21 minutes",
  waitingDeviceCount: 37,
};

// A time as the owner, who set no timezone, reads it in the email.
function formattedForOwner(date: Date): string {
  const owner: User = new User();
  owner.id = OWNER_ID;

  return OneUptimeDate.getDateAsFormattedHTMLInMultipleTimezones({
    date: date,
    timezones: [],
    use12HourFormat: OneUptimeDate.getPrefers12HourFormatFor(owner),
  });
}

describe("telling a probe's owners it is Behind on its network device polls", () => {
  let sent: Array<SentNotification> = [];

  beforeEach(() => {
    sent = [];

    getJestSpyOn(DatabaseConfig, "getDashboardUrl").mockImplementation(
      async (): Promise<URL> => {
        return URL.fromString(DASHBOARD_URL);
      },
    );

    const project: Project = new Project();
    project.name = "Acme Corp";

    const probe: Probe = new Probe();
    probe.id = PROBE_ID;
    probe.projectId = PROJECT_ID;
    probe.project = project;
    probe.name = PROBE_NAME;
    probe.connectionStatus = ProbeConnectionStatus.Connected;
    probe.isGlobalProbe = false;
    probe.lastAlive = LAST_ALIVE;

    getJestSpyOn(ProbeService, "findOneById").mockImplementation(
      async (): Promise<Probe | null> => {
        return probe;
      },
    );

    getJestSpyOn(ProbeService, "getOwners").mockImplementation(
      async (): Promise<Array<User>> => {
        const owner: User = new User();
        owner.id = OWNER_ID;
        return [owner];
      },
    );

    getJestSpyOn(
      UserNotificationSettingService,
      "sendUserNotification",
    ).mockImplementation(async (data: SentNotification): Promise<void> => {
      sent.push(data);
    });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("says the probe is Behind, under the probe's status setting, on the probe status email", async () => {
    await ProbeService.notifyOwnersOnStatusChange({
      probeId: PROBE_ID,
      devicePollsBehind: BEHIND,
    });

    expect(sent).toHaveLength(1);
    const notification: SentNotification = sent[0]!;

    expect(notification.userId.toString()).toBe(OWNER_ID.toString());
    expect(notification.eventType).toBe(
      NotificationSettingEventType.SEND_PROBE_STATUS_CHANGED_OWNER_NOTIFICATION,
    );
    expect(notification.emailEnvelope.templateType).toBe(
      EmailTemplateType.ProbeConnectionStatusChange,
    );
    expect(notification.emailEnvelope.subject).toBe(
      `[Probe Behind] ${PROBE_NAME}`,
    );
    expect(notification.emailEnvelope.vars["title"]).toBe(
      `${PROBE_NAME} is Behind`,
    );
    expect(notification.emailEnvelope.vars["probeStatus"]).toBe("Behind");
  });

  it("says why its devices' monitors keep their status, how many wait, and where to read what lets it catch up", async () => {
    await ProbeService.notifyOwnersOnStatusChange({
      probeId: PROBE_ID,
      devicePollsBehind: BEHIND,
    });

    const details: string | undefined = sent[0]!.emailEnvelope.vars[
      "statusDetails"
    ] as string | undefined;

    expect(details).toBe(ProbeServiceClass.getDevicePollsBehindDetails(BEHIND));
    expect(details).toBe(
      "37 of its network devices have gone longer than three polling intervals without a poll because the probe is behind by 21 minutes. Their Network Device monitors keep the status of their last poll until the probe polls them, rather than saying the devices are offline, and a device that is down opens its incident when its poll comes. The probe's page says what lets it catch up.",
    );
  });

  it("dates the status from when the probe fell behind, not from its last check-in", async () => {
    await ProbeService.notifyOwnersOnStatusChange({
      probeId: PROBE_ID,
      devicePollsBehind: BEHIND,
    });

    expect(sent[0]!.emailEnvelope.vars["lastAlive"]).toBe(
      formattedForOwner(BEHIND_SINCE),
    );
    expect(sent[0]!.emailEnvelope.vars["lastAlive"]).not.toBe(
      formattedForOwner(LAST_ALIVE),
    );
  });

  it("says it by SMS, call, push and WhatsApp too", async () => {
    await ProbeService.notifyOwnersOnStatusChange({
      probeId: PROBE_ID,
      devicePollsBehind: BEHIND,
    });

    const notification: SentNotification = sent[0]!;

    expect(notification.smsMessage.message).toContain(
      `Probe ${PROBE_NAME} is Behind on its network device polls. The monitors of 37 of its devices keep their last status until it polls them.`,
    );
    expect(JSON.stringify(notification.callRequestMessage.data)).toContain(
      `Probe ${PROBE_NAME} is Behind. The monitors of its network devices keep their last status until it polls them.`,
    );
    expect(notification.pushNotificationMessage.title).toBe(
      `Probe Behind: ${PROBE_NAME}`,
    );
    expect(notification.whatsAppMessage?.templateVariables).toMatchObject({
      probe_name: PROBE_NAME,
      probe_status: "Behind",
    });
  });

  it("a connection status change says what it always did, with nothing about polls", async () => {
    await ProbeService.notifyOwnersOnStatusChange({ probeId: PROBE_ID });

    const notification: SentNotification = sent[0]!;

    expect(notification.emailEnvelope.subject).toBe(
      `[Probe Connected] ${PROBE_NAME}`,
    );
    expect(notification.emailEnvelope.vars["probeStatus"]).toBe("Connected");
    expect(notification.emailEnvelope.vars["statusDetails"]).toBeUndefined();
    expect(notification.emailEnvelope.vars["lastAlive"]).toBe(
      formattedForOwner(LAST_ALIVE),
    );
    expect(notification.smsMessage.message).toContain(
      `Probe ${PROBE_NAME} is Connected.`,
    );
    expect(notification.smsMessage.message).not.toContain("network device");
  });
});

describe("what a Behind notice says of the devices that wait", () => {
  it("one device reads in the singular", () => {
    expect(
      ProbeServiceClass.getDevicePollsBehindDetails({
        behindSince: BEHIND_SINCE,
        behindBy: "16 minutes",
        waitingDeviceCount: 1,
      }),
    ).toMatch(
      /^1 of its network devices has gone longer than three polling intervals without a poll because the probe is behind by 16 minutes\./,
    );
  });

  it("how far behind is left out when it is not known", () => {
    expect(
      ProbeServiceClass.getDevicePollsBehindDetails({
        behindSince: BEHIND_SINCE,
        waitingDeviceCount: 4,
      }),
    ).toMatch(
      /^4 of its network devices have gone longer than three polling intervals without a poll because the probe is behind\. /,
    );
  });
});
