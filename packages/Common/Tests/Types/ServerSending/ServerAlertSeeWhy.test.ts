import {
  getServerAlertSeeWhyAt,
  linkServerAlertSeeWhy,
  SERVER_ALERT_SEE_WHY,
} from "../../../Types/ServerSending/ServerAlertSeeWhy";
import FindingAlertsUtil, {
  FindingAlertChange,
  FindingAlertMessage,
} from "../../../Types/ServerSending/FindingAlerts";
import ServerAlertsUtil, {
  ServerAlertCondition,
  ServerAlertSubject,
} from "../../../Types/ServerSending/ServerAlerts";
import { describe, expect, test } from "@jest/globals";

/*
 * WHERE AN OUTAGE NOTIFICATION SAYS TO LOOK, BY ITS ADDRESS (#12790).
 *
 * SMS, push and email bodies ended with "See OneUptime Health in the Admin
 * Dashboard." and no link. The job puts OneUptime Health's own address in
 * its place, last, with no full stop a phone would take into the link; the
 * words of a server with no address are as they were.
 */

const HEALTH_URL: string = "https://oneuptime.acme.io/admin/health";

describe("the sentence that says where to look", () => {
  test("carries OneUptime Health's address, last, short enough for an SMS", () => {
    expect(getServerAlertSeeWhyAt(HEALTH_URL)).toBe(
      "See OneUptime Health: https://oneuptime.acme.io/admin/health",
    );
    expect(getServerAlertSeeWhyAt(HEALTH_URL).length).toBeLessThan(80);
  });

  test("takes the place of the old one wherever a body says it", () => {
    const text: { title: string; body: string } = ServerAlertsUtil.getText({
      message: {
        subject: ServerAlertSubject.ClickhouseBackpressure,
        condition: ServerAlertCondition.Failing,
        channels: [],
      },
      serverName: "oneuptime.acme.io",
      probes: null,
    });

    expect(text.body.endsWith(SERVER_ALERT_SEE_WHY)).toBe(true);

    const linked: { title: string; body: string } = linkServerAlertSeeWhy(
      text,
      HEALTH_URL,
    );

    expect(linked.title).toBe(text.title);
    expect(linked.body).toBe(
      "ClickHouse on oneuptime.acme.io is under insert backpressure and telemetry ingestion is paused. See OneUptime Health: https://oneuptime.acme.io/admin/health",
    );
  });

  test("a finding's words get it too", () => {
    const message: FindingAlertMessage = {
      change: FindingAlertChange.Opened,
      items: [
        {
          findingKey: "migration-failed",
          kind: "migration-failed",
          title: "Migrations",
          sentence: "The migration AddMonitorIndex failed.",
          openedAt: "2026-12-05T10:00:00.000Z",
          since: "2026-12-05T10:00:00.000Z",
          clearedAt: null,
        },
      ],
      channels: [],
    };

    expect(
      linkServerAlertSeeWhy(
        FindingAlertsUtil.getText({
          message: message,
          serverName: "oneuptime.acme.io",
          now: new Date("2026-12-05T10:05:00.000Z"),
        }),
        HEALTH_URL,
      ).body,
    ).toBe(
      "On oneuptime.acme.io: The migration AddMonitorIndex failed. See OneUptime Health: https://oneuptime.acme.io/admin/health",
    );
  });

  test("words that say nothing of it, and a server with no address, are as they were", () => {
    const cleared: { title: string; body: string } = {
      title: "Email from oneuptime.acme.io works again",
      body: "Email from oneuptime.acme.io works again.",
    };

    expect(linkServerAlertSeeWhy(cleared, HEALTH_URL)).toEqual(cleared);

    const said: { title: string; body: string } = {
      title: "To fix",
      body: `Something. ${SERVER_ALERT_SEE_WHY}`,
    };

    expect(linkServerAlertSeeWhy(said, null)).toEqual(said);
    expect(linkServerAlertSeeWhy(said, "")).toEqual(said);
  });
});
