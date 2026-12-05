import CustomNotificationChannelService from "../../../../Server/Services/CustomNotificationChannelService";
import CustomChannelHealthReader from "../../../../Server/Utils/Notification/CustomChannelHealthReader";
import CustomNotificationChannel from "../../../../Models/DatabaseModels/CustomNotificationChannel";
import CustomChannelHealthUtil, {
  CustomChannelFailure,
  CustomChannelHealthFact,
  CustomChannelHealthState,
} from "../../../../Types/CustomNotificationChannel/CustomChannelHealth";
import LIMIT_MAX from "../../../../Types/Database/LimitMax";
import ObjectID from "../../../../Types/ObjectID";
import {
  installFakeEnterpriseModule,
  uninstallEnterpriseModule,
} from "../../Enterprise/FakeEnterpriseModule";
import { setTestBillingEnabled } from "../../Enterprise/TestBillingFlag";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * THE CUSTOM CHANNELS THAT ARE ON, AND HOW THEIR PAGES GO (#12943):
 * CustomChannelHealthReader, read by OneUptime Health and the Outage
 * Notifications.
 *
 *   - null while custom channels are not active: nothing is sent to them,
 *     so how their pages last went is not news, and nothing is read;
 *   - the channels that are on, as root, with their names, whether they
 *     page everyone and how their pages went - never a URL or a secret.
 *
 * Billing and the edition are pinned in every test (CI's config.env sets
 * BILLING_ENABLED=true).
 */

jest.mock("../../../../Server/EnvironmentConfig", () => {
  const billingFlag: typeof import("../../Enterprise/TestBillingFlag") =
    jest.requireActual(
      "../../Enterprise/TestBillingFlag",
    ) as typeof import("../../Enterprise/TestBillingFlag");

  return billingFlag.withLiveBillingFlag(
    jest.requireActual("../../../../Server/EnvironmentConfig") as Record<
      string,
      unknown
    >,
  );
});

jest.mock("../../../../Server/Utils/Logger");

const NOW: Date = new Date("2026-12-04T09:00:00.000Z");

function row(data: {
  name: string;
  pageEveryoneByDefault?: boolean;
  deliveryHealth?: unknown;
}): CustomNotificationChannel {
  const channel: CustomNotificationChannel = new CustomNotificationChannel();
  channel._id = ObjectID.generate().toString();
  channel.name = data.name;

  if (data.pageEveryoneByDefault !== undefined) {
    channel.pageEveryoneByDefault = data.pageEveryoneByDefault;
  }

  Object.assign(channel, { deliveryHealth: data.deliveryHealth });

  return channel;
}

let findBy: jest.SpyInstance;

beforeEach(() => {
  setTestBillingEnabled(false);
  findBy = jest
    .spyOn(CustomNotificationChannelService, "findBy")
    .mockResolvedValue([]);
});

afterEach(() => {
  uninstallEnterpriseModule();
  setTestBillingEnabled(false);
  jest.restoreAllMocks();
});

describe("CustomChannelHealthReader", () => {
  test("null while custom channels are not active, with nothing read", async () => {
    expect(await CustomChannelHealthReader.readChannelsThatAreOn()).toBeNull();
    expect(findBy).not.toHaveBeenCalled();
  });

  test("the channels that are on, as root, never their URL or secret", async () => {
    installFakeEnterpriseModule();

    await CustomChannelHealthReader.readChannelsThatAreOn();

    expect(findBy).toHaveBeenCalledTimes(1);

    const call: Record<string, unknown> = findBy.mock.calls[0]![0] as never;

    expect(call["query"]).toEqual({ isEnabled: true });
    expect(call["select"]).toEqual({
      _id: true,
      name: true,
      pageEveryoneByDefault: true,
      deliveryHealth: true,
    });
    expect(call["limit"]).toBe(LIMIT_MAX);
    expect(call["props"]).toEqual({ isRoot: true });
  });

  test("each where it stands: failing with its reason, working, untested; paging everyone unless set not to", async () => {
    installFakeEnterpriseModule();

    const failing: CustomNotificationChannel = row({
      name: " CorpoApp ",
      deliveryHealth: CustomChannelHealthUtil.toJSON(
        CustomChannelHealthUtil.withOutcome(
          CustomChannelHealthUtil.readEntry(null),
          {
            isDelivered: false,
            failure: CustomChannelFailure.HttpStatus,
            statusCode: 503,
            attempts: 3,
          },
          NOW,
        ),
      ),
    });
    const working: CustomNotificationChannel = row({
      name: "Pager",
      pageEveryoneByDefault: false,
      deliveryHealth: CustomChannelHealthUtil.toJSON(
        CustomChannelHealthUtil.withOutcome(
          CustomChannelHealthUtil.readEntry(null),
          { isDelivered: true },
          NOW,
        ),
      ),
    });
    const untested: CustomNotificationChannel = row({
      name: "New",
      deliveryHealth: null,
    });

    findBy.mockResolvedValue([failing, working, untested]);

    const facts: Array<CustomChannelHealthFact> | null =
      await CustomChannelHealthReader.readChannelsThatAreOn();

    expect(facts).toEqual([
      {
        id: failing.id!.toString(),
        name: "CorpoApp",
        pagesEveryone: true,
        state: CustomChannelHealthState.Failing,
        lastDeliveredAt: null,
        failingSince: NOW.toISOString(),
        failure: CustomChannelFailure.HttpStatus,
        statusCode: 503,
        reason: "HTTP 503",
      },
      {
        id: working.id!.toString(),
        name: "Pager",
        pagesEveryone: false,
        state: CustomChannelHealthState.Working,
        lastDeliveredAt: NOW.toISOString(),
        failingSince: null,
        failure: null,
        statusCode: null,
        reason: null,
      },
      {
        id: untested.id!.toString(),
        name: "New",
        pagesEveryone: true,
        state: CustomChannelHealthState.Untested,
        lastDeliveredAt: null,
        failingSince: null,
        failure: null,
        statusCode: null,
        reason: null,
      },
    ]);
  });
});
