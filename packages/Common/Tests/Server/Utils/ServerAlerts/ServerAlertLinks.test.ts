jest.mock("../../../../Server/EnvironmentConfig", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../../Server/EnvironmentConfig",
  ) as Record<string, unknown>;

  return {
    ...actual,
    __esModule: true,
    Host: "oneuptime.acme.io",
    HttpProtocol: "https://",
    IsEnterpriseEdition: false,
  };
});

import ServerAlertLinks from "../../../../Server/Utils/ServerAlerts/ServerAlertLinks";
import {
  FindingAlertChange,
  FindingAlertItem,
  FindingAlertMessage,
} from "../../../../Types/ServerSending/FindingAlerts";
import { afterEach, describe, expect, test } from "@jest/globals";

/*
 * WHERE OUTAGE NOTIFICATIONS TAKE THE ADMIN (#12790).
 *
 * A push opened /admin, which lands on Users; SMS, push and email bodies
 * said to see OneUptime Health with no address. Now a push opens OneUptime
 * Health, or the page of the one finding it tells of, and the words carry
 * OneUptime Health's address - on a server that has one.
 */

// The settings the links read, as the mock above holds them.
const environment: { Host: string } = jest.requireMock(
  "../../../../Server/EnvironmentConfig",
);

const item: (data: Partial<FindingAlertItem>) => FindingAlertItem = (
  data: Partial<FindingAlertItem>,
): FindingAlertItem => {
  return {
    findingKey: "migration-failed",
    kind: "migration-failed",
    title: "Migrations",
    sentence: "The migration AddMonitorIndex failed.",
    openedAt: "2026-12-05T10:00:00.000Z",
    since: "2026-12-05T10:00:00.000Z",
    clearedAt: null,
    ...data,
  };
};

const message: (items: Array<FindingAlertItem>) => FindingAlertMessage = (
  items: Array<FindingAlertItem>,
): FindingAlertMessage => {
  return { change: FindingAlertChange.Opened, items: items, channels: [] };
};

afterEach(() => {
  environment.Host = "oneuptime.acme.io";
});

describe("where a push opens", () => {
  test("the one finding's own page", () => {
    expect(
      ServerAlertLinks.getFindingsPath(
        message([item({ adminPath: "/admin/settings/migrations" })]),
      ),
    ).toBe("/admin/settings/migrations");
  });

  test("OneUptime Health for several, or for one with no page of its own", () => {
    expect(
      ServerAlertLinks.getFindingsPath(
        message([
          item({ adminPath: "/admin/settings/migrations" }),
          item({ findingKey: "valkey-memory", adminPath: null }),
        ]),
      ),
    ).toBe("/admin/health");
    expect(
      ServerAlertLinks.getFindingsPath(message([item({ adminPath: null })])),
    ).toBe("/admin/health");
    expect(ServerAlertLinks.getHealthPath()).toBe("/admin/health");
  });
});

describe("the address the words give", () => {
  test("OneUptime Health on this server's HOST", () => {
    expect(ServerAlertLinks.getHealthUrlForText()).toBe(
      "https://oneuptime.acme.io/admin/health",
    );
  });

  test("none on a server with no HOST: the words say where it is instead", () => {
    environment.Host = "";

    expect(ServerAlertLinks.getHealthUrlForText()).toBeUndefined();
  });
});
