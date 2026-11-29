import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import CrowdSecBlockDestination, {
  CROWDSEC_NETWORKS_ONLY,
  CROWDSEC_CANNOT_CHALLENGE,
  CROWDSEC_RENEW_WHEN_LEFT_IN_MS,
  CROWDSEC_UNTIL_LIFTED_IN_MS,
  getCrowdSecAllowlistReason,
  readCrowdSecDecisionAction,
  readCrowdSecDecisionValue,
} from "../../../../Server/Utils/SecurityBlocklist/Destinations/CrowdSecBlockDestination";
import { getSecurityBlockActionAt } from "../../../../Types/SecurityBlocklist/SecurityBlockChallenge";
import SecurityBlockDestination, {
  SecurityBlockEntry,
  SecurityBlockHeldItem,
  SecurityBlockSupport,
  SecurityBlockWriteResult,
} from "../../../../Server/Utils/SecurityBlocklist/SecurityBlockDestination";
import SecurityBlockDestinations from "../../../../Server/Utils/SecurityBlocklist/SecurityBlockDestinations";
import CrowdSecLapiClient from "../../../../Server/Utils/SecurityEvent/Response/CrowdSecLapiClient";
import ObjectID from "../../../../Types/ObjectID";
import {
  SecurityBlockAction,
  SecurityBlockIndicatorType,
} from "../../../../Types/SecurityBlocklist/SecurityBlock";
import { SecurityBlockDestinationProvider } from "../../../../Types/SecurityBlocklist/SecurityBlockEnforcement";
import { SecurityBlockHolder } from "../../../../Types/SecurityBlocklist/SecurityBlockHolders";
import {
  crowdSecCannotChallengeReason,
  crowdSecNetworksOnlyReason,
} from "../../../../Types/SecurityBlocklist/CrowdSecBlocking";
import {
  CROWDSEC_ENDS_WHEN_LIFTED,
  CROWDSEC_META_BLOCK,
  CROWDSEC_META_CONNECTION,
  CROWDSEC_META_ENDS,
  CROWDSEC_ONEUPTIME_SCENARIO,
  fromCrowdSecAsValue,
  toCrowdSecAsValue,
} from "../../../../Types/SecurityEvent/CrowdSec/CrowdSecDecisions";
import FakeCrowdSecLapi, {
  FakeLapiAlert,
  FakeLapiDecision,
  loopbackTransport,
} from "../SecurityEvent/Response/FakeCrowdSecLapi";

/*
 * THE BLOCKLIST IN CROWDSEC (#11158), against a Local API that answers as
 * CrowdSec v1.8.2 does (FakeCrowdSecLapi): what the destination holds and
 * refuses, how long each ban lasts and when one is renewed, how a ban's
 * end moves without a moment unbanned, and that only this connection's
 * bans are ever read or ended.
 *
 * And a challenge as a captcha decision once the connection's bouncers can
 * show one (#11516) - refused until then, made, read back as a challenge,
 * renewed, ended and lifted as a ban is, beside a ban of the same address -
 * and a whole network by its AS as a decision of scope AS (#11520), its
 * value the number a bouncer matches.
 */

const MACHINE: string = "oneuptime";
const PASSWORD: string = "Rv8n2Qw7xKp4Lm9ZtY3sB6dF";
const CONNECTION_ID: ObjectID = new ObjectID(
  "cccccccc-cccc-4ccc-8ccc-000000000001",
);
const NOW: Date = new Date("2026-11-28T10:00:00.000Z");
const HOUR: number = 60 * 60 * 1000;
const DAY: number = 24 * HOUR;

let lapi: FakeCrowdSecLapi;
let url: string;
let now: Date;

function destination(options?: {
  // Challenge with a captcha, on its connection (#11516).
  canChallenge?: boolean | undefined;
}): CrowdSecBlockDestination {
  return new CrowdSecBlockDestination({
    connectionId: CONNECTION_ID,
    name: "CrowdSec",
    client: new CrowdSecLapiClient({
      lapiUrl: url,
      machineId: MACHINE,
      password: PASSWORD,
      transport: loopbackTransport,
    }),
    canChallenge: options?.canChallenge,
    now: (): Date => {
      return now;
    },
  });
}

function advance(ms: number): void {
  now = new Date(now.getTime() + ms);
  lapi.setNow(now);
}

let nextBlock: number = 1;

// A network by its AS, as blocks write one.
const AS_VALUE: RegExp = /^AS\d+$/;

// What a value is, as blocks write it: a network by its AS ("AS64500"), a range or an address.
function kindOf(value: string): SecurityBlockIndicatorType {
  if (AS_VALUE.test(value)) {
    return SecurityBlockIndicatorType.Asn;
  }

  return value.includes("/")
    ? SecurityBlockIndicatorType.IpRange
    : SecurityBlockIndicatorType.IpAddress;
}

function entry(data: {
  value: string;
  expiresAt?: Date | null | undefined;
  action?: SecurityBlockAction | undefined;
}): SecurityBlockEntry {
  const id: number = nextBlock++;

  return {
    securityBlockId: new ObjectID(
      `bbbbbbbb-bbbb-4bbb-8bbb-${String(id).padStart(12, "0")}`,
    ),
    indicatorType: kindOf(data.value),
    value: data.value,
    action: data.action || SecurityBlockAction.Block,
    expiresAt:
      data.expiresAt === undefined
        ? new Date(now.getTime() + DAY)
        : data.expiresAt,
    comment: "OneUptime case CASE-12 until 2026-11-29 10:00 UTC",
  };
}

function supports(
  target: CrowdSecBlockDestination,
  value: string,
  data?: {
    indicatorType?: SecurityBlockIndicatorType;
    action?: SecurityBlockAction;
  },
): SecurityBlockSupport {
  return target.supports({
    indicatorType: data?.indicatorType || kindOf(value),
    action: data?.action || SecurityBlockAction.Block,
    value,
  });
}

function ours(): Array<FakeLapiDecision & { alert: FakeLapiAlert }> {
  return lapi
    .activeDecisions()
    .filter((decision: FakeLapiDecision): boolean => {
      return decision.scenario === CROWDSEC_ONEUPTIME_SCENARIO;
    });
}

beforeEach(async () => {
  now = NOW;
  nextBlock = 1;
  lapi = new FakeCrowdSecLapi();
  lapi.setNow(now);
  lapi.addMachine(MACHINE, { password: PASSWORD });
  url = await lapi.start();
});

afterEach(async () => {
  await lapi.stop();
});

describe("what CrowdSec holds", () => {
  test("bans addresses and ranges, IPv4 and IPv6", () => {
    const target: CrowdSecBlockDestination = destination();

    for (const value of [
      "35.205.11.131",
      "35.205.11.0/24",
      "2001:db8::7",
      "2001:db8::/48",
    ]) {
      expect(supports(target, value)).toEqual({ isSupported: true });
    }
  });

  test("challenges nothing until its bouncers can show a captcha, and holds no domain, URL or file", () => {
    const target: CrowdSecBlockDestination = destination();

    expect(
      supports(target, "35.205.11.131", {
        action: SecurityBlockAction.Challenge,
      }),
    ).toEqual({
      isSupported: false,
      reason: CROWDSEC_CANNOT_CHALLENGE,
      reasonSentence: crowdSecCannotChallengeReason(),
    });
    // Saying how to change it, in words the row shows.
    expect(CROWDSEC_CANNOT_CHALLENGE).toBe(
      "OneUptime challenges through CrowdSec only once its connection's Challenge with a captcha is on",
    );

    for (const indicatorType of [
      SecurityBlockIndicatorType.Domain,
      SecurityBlockIndicatorType.Url,
      SecurityBlockIndicatorType.FileSha256,
      SecurityBlockIndicatorType.FileMd5,
    ]) {
      expect(supports(target, "example.com", { indicatorType })).toEqual({
        isSupported: false,
        reason: CROWDSEC_NETWORKS_ONLY,
        reasonSentence: crowdSecNetworksOnlyReason(),
      });
    }

    // A file's block-and-quarantine is no decision either.
    expect(
      supports(target, "35.205.11.131", {
        action: SecurityBlockAction.BlockAndQuarantine,
      }).isSupported,
    ).toBe(false);
  });

  test("never an address or range CrowdSec's own allowlists hold, read each pass", async () => {
    lapi.allowlists = [
      {
        name: "office",
        items: [{ value: "198.51.100.10" }, { value: "203.0.113.0/24" }],
      },
      {
        name: "partners",
        items: [{ value: "2001:db8:42::/48" }],
      },
    ];

    const target: CrowdSecBlockDestination = destination();
    await target.prepare();

    expect(supports(target, "198.51.100.10")).toEqual({
      isSupported: false,
      reason: getCrowdSecAllowlistReason({
        value: "198.51.100.10",
        allowlist: "office",
      }),
      // As a sentence the Dashboard words in the reader's language.
      reasonSentence: {
        template: "CrowdSec's allowlist {{allowlist}} holds {{value}}",
        values: { allowlist: "office", value: "198.51.100.10" },
      },
    });
    expect(
      getCrowdSecAllowlistReason({
        value: "198.51.100.10",
        allowlist: "office",
      }),
    ).toBe("CrowdSec's allowlist office holds 198.51.100.10");
    // An address inside an allowlisted range, and a range holding an allowlisted address.
    expect(supports(target, "203.0.113.77").isSupported).toBe(false);
    expect(supports(target, "198.51.100.0/24").isSupported).toBe(false);
    expect(supports(target, "2001:db8:42::9").isSupported).toBe(false);
    // Beside them, banned.
    expect(supports(target, "198.51.100.11")).toEqual({ isSupported: true });
    expect(supports(target, "203.0.114.1")).toEqual({ isSupported: true });
  });

  test("an allowlist entry that has expired holds nothing", async () => {
    lapi.allowlists = [
      {
        name: "office",
        items: [
          { value: "198.51.100.10", expiration: new Date(NOW.getTime() - 1) },
        ],
      },
    ];

    const target: CrowdSecBlockDestination = destination();
    await target.prepare();

    expect(supports(target, "198.51.100.10")).toEqual({ isSupported: true });
  });

  test("a LAPI older than allowlists holds no allowlist, and bans as before", async () => {
    lapi.hasAllowlists = false;

    const target: CrowdSecBlockDestination = destination();
    await expect(target.prepare()).resolves.toBeUndefined();
    expect(supports(target, "198.51.100.10")).toEqual({ isSupported: true });
  });

  test("a pass that cannot sign in or read the allowlists is not ready", async () => {
    lapi.machines.delete(MACHINE);
    await expect(destination().prepare()).rejects.toThrow(
      "CrowdSec Local API login failed (HTTP 401)",
    );

    lapi.addMachine(MACHINE, { password: PASSWORD });
    lapi.failEveryRequestWith = 502;
    await expect(destination().prepare()).rejects.toThrow("HTTP 502");
  });

  test("has no limit, its destination is CrowdSec's, and it holds addresses, ranges and networks by their AS", async () => {
    const target: CrowdSecBlockDestination = destination();

    expect(await target.capacity()).toEqual({ limit: null });
    expect(target.key).toBe(`CrowdSec:${CONNECTION_ID.toString()}`);
    expect(target.provider).toBe(SecurityBlockDestinationProvider.CrowdSec);
    // It cannot challenge until told, nor enforces on every machine, as the reconciler reads the destination.
    const asDestination: SecurityBlockDestination = target;
    expect(asDestination.canChallenge).toBe(false);
    expect(asDestination.enforcesOnEveryMachine).toBeUndefined();

    const holders: Array<SecurityBlockHolder> =
      SecurityBlockDestinations.getHolders([target]);
    expect(holders[0]?.blocks).toEqual([
      SecurityBlockIndicatorType.IpAddress,
      SecurityBlockIndicatorType.IpRange,
      SecurityBlockIndicatorType.Asn,
    ]);
    expect(holders[0]?.enforcesOnEveryMachine).toBe(false);
  });
});

describe("a ban, made and read back", () => {
  test("lasts until its block's end, and says which connection, block and end it is", async () => {
    const target: CrowdSecBlockDestination = destination();
    const ban: SecurityBlockEntry = entry({
      value: "35.205.11.131",
      expiresAt: new Date(NOW.getTime() + 6 * HOUR + 500),
    });

    const results: Array<SecurityBlockWriteResult> = await target.apply([ban]);
    expect(results).toEqual([
      {
        value: "35.205.11.131",
        action: SecurityBlockAction.Block,
        isDone: true,
      },
    ]);

    const held: Array<FakeLapiDecision & { alert: FakeLapiAlert }> = ours();
    expect(held).toHaveLength(1);
    expect(held[0]?.type).toBe("ban");
    expect(held[0]?.origin).toBe("cscli");
    // Rounded up to the second, so the ban never ends before the block.
    expect(held[0]?.until.toISOString()).toBe("2026-11-28T16:00:01.000Z");
    expect(held[0]?.alert.message).toBe(ban.comment);
    expect(held[0]?.alert.meta).toEqual([
      { key: CROWDSEC_META_CONNECTION, value: CONNECTION_ID.toString() },
      { key: CROWDSEC_META_BLOCK, value: ban.securityBlockId.toString() },
      { key: CROWDSEC_META_ENDS, value: ban.expiresAt!.toISOString() },
    ]);

    const read: Array<SecurityBlockHeldItem> = await target.readBack();
    expect(read).toEqual([
      {
        value: "35.205.11.131",
        action: SecurityBlockAction.Block,
        providerRef: String(held[0]?.id),
        expiresAt: new Date("2026-11-28T16:00:01.000Z"),
      },
    ]);
  });

  test("a range is a Range decision, read back as it was written", async () => {
    const target: CrowdSecBlockDestination = destination();
    await target.apply([entry({ value: "2001:db8::/48" })]);

    expect(ours()[0]?.scope).toBe("Range");
    expect((await target.readBack())[0]?.value).toBe("2001:db8::/48");
  });

  test("lifting it ends the decision there at once", async () => {
    const target: CrowdSecBlockDestination = destination();
    await target.apply([entry({ value: "35.205.11.131" })]);

    const read: Array<SecurityBlockHeldItem> = await target.readBack();
    const removed: Array<SecurityBlockWriteResult> = await target.remove(read);

    expect(removed).toEqual([
      {
        value: "35.205.11.131",
        action: SecurityBlockAction.Block,
        isDone: true,
      },
    ]);
    expect(ours()).toEqual([]);
    expect(await target.readBack()).toEqual([]);
  });

  test("an item with no decision id is not ended, and says why", async () => {
    const removed: Array<SecurityBlockWriteResult> = await destination().remove(
      [{ value: "35.205.11.131", action: SecurityBlockAction.Block }],
    );

    expect(removed[0]?.isDone).toBe(false);
    expect(removed[0]?.error).toContain(
      "does not know which CrowdSec decision holds it",
    );
  });

  test("a batch LAPI refuses is not done, with why, on every entry of it", async () => {
    lapi.failEveryRequestWith = null;
    const target: CrowdSecBlockDestination = destination();
    await target.prepare();
    lapi.failEveryRequestWith = 500;

    const results: Array<SecurityBlockWriteResult> = await target.apply([
      entry({ value: "35.205.11.131" }),
      entry({ value: "35.205.11.132" }),
    ]);

    expect(
      results.map((result: SecurityBlockWriteResult) => {
        return result.isDone;
      }),
    ).toEqual([false, false]);
    expect(results[0]?.error).toContain(
      "CrowdSec Local API decision failed (HTTP 500)",
    );
  });

  test("a person's decision, CrowdSec's own and another connection's are never read back, nor ended", async () => {
    lapi.addDecisionAlert({
      machineId: "localhost",
      scenario: "manual 'ban' from 'localhost'",
      origin: "cscli",
      value: "35.205.11.131",
      durationInMs: DAY,
    });
    lapi.addDecisionAlert({
      machineId: "web-01",
      scenario: "crowdsecurity/ssh-bf",
      origin: "crowdsec",
      value: "35.205.11.132",
      durationInMs: 4 * HOUR,
    });
    lapi.addDecisionAlert({
      machineId: MACHINE,
      scenario: CROWDSEC_ONEUPTIME_SCENARIO,
      origin: "cscli",
      value: "35.205.11.133",
      durationInMs: DAY,
      meta: [
        {
          key: CROWDSEC_META_CONNECTION,
          value: "cccccccc-cccc-4ccc-8ccc-000000000002",
        },
      ],
    });

    expect(await destination().readBack()).toEqual([]);
    expect(lapi.activeDecisions()).toHaveLength(3);
  });

  test("a decision under OneUptime's scenario that is neither a ban nor a captcha reads as what it is, so no block wants it", async () => {
    const target: CrowdSecBlockDestination = destination();
    await target.apply([entry({ value: "35.205.11.131" })]);
    ours()[0]!.alert.decisions[0]!.type = "throttle";

    expect((await target.readBack())[0]?.action).toBe("throttle");
  });

  test("a ban changed to a captcha at CrowdSec reads as a challenge, which a block does not want", async () => {
    const target: CrowdSecBlockDestination = destination();
    await target.apply([entry({ value: "35.205.11.131" })]);
    ours()[0]!.alert.decisions[0]!.type = "captcha";

    expect((await target.readBack())[0]?.action).toBe(
      SecurityBlockAction.Challenge,
    );
  });
});

describe("a block until it is lifted", () => {
  test("is a week's ban, read back as never ending while more than three days are left", async () => {
    const target: CrowdSecBlockDestination = destination();
    await target.apply([entry({ value: "35.205.11.131", expiresAt: null })]);

    expect(ours()[0]?.until.getTime()).toBe(
      NOW.getTime() + CROWDSEC_UNTIL_LIFTED_IN_MS,
    );
    expect(ours()[0]?.alert.meta[2]).toEqual({
      key: CROWDSEC_META_ENDS,
      value: CROWDSEC_ENDS_WHEN_LIFTED,
    });
    expect((await target.readBack())[0]?.expiresAt).toBeNull();

    advance(
      CROWDSEC_UNTIL_LIFTED_IN_MS - CROWDSEC_RENEW_WHEN_LEFT_IN_MS - HOUR,
    );
    expect((await target.readBack())[0]?.expiresAt).toBeNull();
  });

  test("reads as ending once three days or less are left, so it is renewed", async () => {
    const target: CrowdSecBlockDestination = destination();
    await target.apply([entry({ value: "35.205.11.131", expiresAt: null })]);

    advance(CROWDSEC_UNTIL_LIFTED_IN_MS - CROWDSEC_RENEW_WHEN_LEFT_IN_MS);

    expect((await target.readBack())[0]?.expiresAt?.toISOString()).toBe(
      new Date(NOW.getTime() + CROWDSEC_UNTIL_LIFTED_IN_MS).toISOString(),
    );
  });
});

describe("a ban whose end moves", () => {
  test("is a new decision with the new end, and the old one ended after it: never a moment unbanned", async () => {
    const target: CrowdSecBlockDestination = destination();
    const first: SecurityBlockEntry = entry({ value: "35.205.11.131" });
    await target.apply([first]);
    const [held] = await target.readBack();

    advance(HOUR);
    const renewed: SecurityBlockEntry = {
      ...first,
      expiresAt: new Date(now.getTime() + 7 * DAY),
    };
    const results: Array<SecurityBlockWriteResult> = await target.moveEnds([
      { entry: renewed, item: held! },
    ]);

    expect(results[0]?.isDone).toBe(true);

    const order: Array<string> = lapi.requests
      .filter((request: { method: string; path: string }) => {
        return request.method !== "GET";
      })
      .map((request: { method: string; path: string }) => {
        return `${request.method} ${request.path.replace(/\d+$/, "<id>")}`;
      });
    expect(order.slice(-2)).toEqual([
      "POST /v1/alerts",
      "DELETE /v1/decisions/<id>",
    ]);

    const read: Array<SecurityBlockHeldItem> = await target.readBack();
    expect(read).toHaveLength(1);
    expect(read[0]?.expiresAt?.toISOString()).toBe(
      renewed.expiresAt!.toISOString(),
    );
  });

  test("a new decision LAPI refuses leaves the old one in force", async () => {
    const target: CrowdSecBlockDestination = destination();
    const first: SecurityBlockEntry = entry({ value: "35.205.11.131" });
    await target.apply([first]);
    const [held] = await target.readBack();
    lapi.failEveryRequestWith = 500;

    const results: Array<SecurityBlockWriteResult> = await target.moveEnds([
      { entry: { ...first, expiresAt: null }, item: held! },
    ]);

    expect(results[0]?.isDone).toBe(false);
    lapi.failEveryRequestWith = null;
    expect(ours()).toHaveLength(1);
    expect(ours()[0]?.id).toBe(Number(held!.providerRef));
  });
});

describe("a challenge, as a captcha decision (#11516)", () => {
  test("is refused while the connection's bouncers cannot show a captcha, and held once they can", () => {
    for (const value of ["35.205.11.131", "35.205.11.0/24", "AS64500"]) {
      expect(
        supports(destination(), value, {
          action: SecurityBlockAction.Challenge,
        }),
      ).toEqual({
        isSupported: false,
        reason: CROWDSEC_CANNOT_CHALLENGE,
        reasonSentence: crowdSecCannotChallengeReason(),
      });
      expect(
        supports(destination({ canChallenge: true }), value, {
          action: SecurityBlockAction.Challenge,
        }),
      ).toEqual({ isSupported: true });
    }

    expect(destination({ canChallenge: true }).canChallenge).toBe(true);
  });

  test("is a captcha decision, read back as a challenge, and lifted as a ban is", async () => {
    const target: CrowdSecBlockDestination = destination({
      canChallenge: true,
    });
    const challenge: SecurityBlockEntry = entry({
      value: "35.205.11.131",
      action: SecurityBlockAction.Challenge,
      expiresAt: new Date(NOW.getTime() + 6 * HOUR),
    });

    expect(await target.apply([challenge])).toEqual([
      {
        value: "35.205.11.131",
        action: SecurityBlockAction.Challenge,
        isDone: true,
      },
    ]);

    const held: Array<FakeLapiDecision & { alert: FakeLapiAlert }> = ours();
    expect(held).toHaveLength(1);
    expect(held[0]?.type).toBe("captcha");
    expect(held[0]?.scope).toBe("Ip");
    expect(held[0]?.origin).toBe("cscli");
    expect(held[0]?.until.toISOString()).toBe("2026-11-28T16:00:00.000Z");
    expect(held[0]?.alert.meta).toEqual([
      { key: CROWDSEC_META_CONNECTION, value: CONNECTION_ID.toString() },
      {
        key: CROWDSEC_META_BLOCK,
        value: challenge.securityBlockId.toString(),
      },
      { key: CROWDSEC_META_ENDS, value: challenge.expiresAt!.toISOString() },
    ]);

    const read: Array<SecurityBlockHeldItem> = await target.readBack();
    expect(read).toEqual([
      {
        value: "35.205.11.131",
        action: SecurityBlockAction.Challenge,
        providerRef: String(held[0]?.id),
        expiresAt: new Date("2026-11-28T16:00:00.000Z"),
      },
    ]);

    expect(await target.remove(read)).toEqual([
      {
        value: "35.205.11.131",
        action: SecurityBlockAction.Challenge,
        isDone: true,
      },
    ]);
    expect(ours()).toEqual([]);
    expect(await target.readBack()).toEqual([]);
  });

  test("ends at its block's end, by itself: past it, nothing is read back", async () => {
    const target: CrowdSecBlockDestination = destination({
      canChallenge: true,
    });
    await target.apply([
      entry({
        value: "35.205.11.0/24",
        action: SecurityBlockAction.Challenge,
        expiresAt: new Date(NOW.getTime() + HOUR),
      }),
    ]);

    expect(ours()[0]?.scope).toBe("Range");
    expect((await target.readBack())[0]?.action).toBe(
      SecurityBlockAction.Challenge,
    );

    advance(HOUR + 1000);
    expect(await target.readBack()).toEqual([]);
  });

  test("one until it is lifted is a week's captcha, renewed as a ban is: the new one first", async () => {
    const target: CrowdSecBlockDestination = destination({
      canChallenge: true,
    });
    const challenge: SecurityBlockEntry = entry({
      value: "35.205.11.131",
      action: SecurityBlockAction.Challenge,
      expiresAt: null,
    });
    await target.apply([challenge]);

    expect(ours()[0]?.until.getTime()).toBe(
      NOW.getTime() + CROWDSEC_UNTIL_LIFTED_IN_MS,
    );
    expect((await target.readBack())[0]?.expiresAt).toBeNull();

    advance(CROWDSEC_UNTIL_LIFTED_IN_MS - CROWDSEC_RENEW_WHEN_LEFT_IN_MS);
    const [due] = await target.readBack();
    expect(due?.expiresAt).not.toBeNull();

    const moved: Array<SecurityBlockWriteResult> = await target.moveEnds([
      { entry: challenge, item: due! },
    ]);
    expect(moved[0]?.isDone).toBe(true);

    const renewed: Array<FakeLapiDecision & { alert: FakeLapiAlert }> = ours();
    expect(renewed).toHaveLength(1);
    expect(renewed[0]?.type).toBe("captcha");
    expect(renewed[0]?.until.getTime()).toBe(
      now.getTime() + CROWDSEC_UNTIL_LIFTED_IN_MS,
    );
  });

  test("a ban and a challenge of the same address are two decisions, each read back as what it is, each lifted alone", async () => {
    const target: CrowdSecBlockDestination = destination({
      canChallenge: true,
    });
    await target.apply([
      entry({ value: "35.205.11.131", action: SecurityBlockAction.Block }),
      entry({ value: "35.205.11.131", action: SecurityBlockAction.Challenge }),
    ]);

    expect(
      ours()
        .map((decision: FakeLapiDecision): string => {
          return decision.type;
        })
        .sort(),
    ).toEqual(["ban", "captcha"]);

    const read: Array<SecurityBlockHeldItem> = await target.readBack();
    expect(
      read
        .map((item: SecurityBlockHeldItem): string => {
          return `${item.action} ${item.value}`;
        })
        .sort(),
    ).toEqual(["Block 35.205.11.131", "Challenge 35.205.11.131"]);

    // The challenge lifted, the ban stays.
    await target.remove(
      read.filter((item: SecurityBlockHeldItem): boolean => {
        return item.action === SecurityBlockAction.Challenge;
      }),
    );

    expect(
      ours().map((decision: FakeLapiDecision): string => {
        return decision.type;
      }),
    ).toEqual(["ban"]);
    expect(await target.readBack()).toEqual([
      expect.objectContaining({
        value: "35.205.11.131",
        action: SecurityBlockAction.Block,
      }),
    ]);
  });

  test("a policy's challenge that falls back to a block is banned while CrowdSec cannot challenge, and a captcha once it can", () => {
    const challenge: {
      action: SecurityBlockAction;
      challengeFallsBackToBlock: boolean;
    } = {
      action: SecurityBlockAction.Challenge,
      challengeFallsBackToBlock: true,
    };

    expect(getSecurityBlockActionAt(challenge, destination())).toBe(
      SecurityBlockAction.Block,
    );
    expect(
      getSecurityBlockActionAt(challenge, destination({ canChallenge: true })),
    ).toBe(SecurityBlockAction.Challenge);

    // A person's Challenge Instead never falls back: it stays a challenge, which CrowdSec refuses or holds.
    expect(
      getSecurityBlockActionAt(
        { action: SecurityBlockAction.Challenge },
        destination(),
      ),
    ).toBe(SecurityBlockAction.Challenge);
  });
});

describe("a network by its AS, as a decision of scope AS (#11520)", () => {
  test("is a ban of scope AS whose value is the number alone, as a bouncer matches a request's AS", async () => {
    const target: CrowdSecBlockDestination = destination();
    const network: SecurityBlockEntry = entry({
      value: "AS64500",
      expiresAt: new Date(NOW.getTime() + DAY),
    });

    expect(supports(target, "AS64500")).toEqual({ isSupported: true });
    expect(await target.apply([network])).toEqual([
      { value: "AS64500", action: SecurityBlockAction.Block, isDone: true },
    ]);

    const held: Array<FakeLapiDecision & { alert: FakeLapiAlert }> = ours();
    expect(held).toHaveLength(1);
    expect(held[0]?.scope).toBe("AS");
    expect(held[0]?.value).toBe("64500");
    expect(held[0]?.type).toBe("ban");
    // The alert names the network as cscli would: scope AS, its number.
    expect(held[0]?.alert.source).toEqual({
      scope: "AS",
      value: "64500",
      as_number: "64500",
    });
  });

  test("reads back as blocks write it, and is lifted", async () => {
    const target: CrowdSecBlockDestination = destination();
    await target.apply([entry({ value: "AS64500" })]);

    const read: Array<SecurityBlockHeldItem> = await target.readBack();
    expect(read).toEqual([
      expect.objectContaining({
        value: "AS64500",
        action: SecurityBlockAction.Block,
      }),
    ]);

    expect((await target.remove(read))[0]?.isDone).toBe(true);
    expect(ours()).toEqual([]);
    expect(await target.readBack()).toEqual([]);
  });

  test("until it is lifted, is a week's ban renewed as an address's is", async () => {
    const target: CrowdSecBlockDestination = destination();
    const network: SecurityBlockEntry = entry({
      value: "AS64500",
      expiresAt: null,
    });
    await target.apply([network]);

    expect((await target.readBack())[0]?.expiresAt).toBeNull();

    advance(CROWDSEC_UNTIL_LIFTED_IN_MS - CROWDSEC_RENEW_WHEN_LEFT_IN_MS);
    const [due] = await target.readBack();
    expect(due?.expiresAt).not.toBeNull();

    expect(
      (await target.moveEnds([{ entry: network, item: due! }]))[0]?.isDone,
    ).toBe(true);
    expect(ours()).toHaveLength(1);
    expect(ours()[0]?.value).toBe("64500");
    expect(ours()[0]?.until.getTime()).toBe(
      now.getTime() + CROWDSEC_UNTIL_LIFTED_IN_MS,
    );
  });

  test("a challenge of it is refused while CrowdSec cannot challenge, and a captcha of scope AS once it can", async () => {
    expect(
      supports(destination(), "AS64500", {
        action: SecurityBlockAction.Challenge,
      }).isSupported,
    ).toBe(false);

    const target: CrowdSecBlockDestination = destination({
      canChallenge: true,
    });
    await target.apply([
      entry({ value: "AS64500", action: SecurityBlockAction.Challenge }),
    ]);

    expect(ours()[0]?.scope).toBe("AS");
    expect(ours()[0]?.type).toBe("captcha");
    expect((await target.readBack())[0]).toEqual(
      expect.objectContaining({
        value: "AS64500",
        action: SecurityBlockAction.Challenge,
      }),
    );
  });

  test("a decision someone wrote with its AS prefix reads back as the same network", async () => {
    const target: CrowdSecBlockDestination = destination();
    await target.apply([entry({ value: "AS64500" })]);
    ours()[0]!.alert.decisions[0]!.value = "AS64500";

    expect((await target.readBack())[0]?.value).toBe("AS64500");
  });

  test("an AS that is no number OneUptime can read is not held", () => {
    for (const value of ["AS0", "AS4294967296", "ASX"]) {
      expect(
        supports(destination(), value, {
          indicatorType: SecurityBlockIndicatorType.Asn,
        }).isSupported,
      ).toBe(false);
    }
  });

  test("no allowlist holds an AS: one that holds every address leaves the network banned", async () => {
    lapi.allowlists = [
      { name: "office", items: [{ value: "0.0.0.0/0" }, { value: "::/0" }] },
    ];

    const target: CrowdSecBlockDestination = destination();
    await target.prepare();

    expect(supports(target, "AS64500")).toEqual({ isSupported: true });
    expect(supports(target, "35.205.11.131").isSupported).toBe(false);
  });

  test("its value is the number a bouncer matches, read back as blocks write it", () => {
    // As a request's AS is written where it is matched (the Cloudflare Worker bouncer's cf.asn).
    expect(toCrowdSecAsValue("AS64500")).toBe("64500");
    expect(toCrowdSecAsValue("as 64500")).toBe("64500");
    expect(toCrowdSecAsValue("64500")).toBe("64500");
    expect(fromCrowdSecAsValue("64500")).toBe("AS64500");
    expect(fromCrowdSecAsValue("AS64500")).toBe("AS64500");
    expect(toCrowdSecAsValue("AS0")).toBeNull();
    expect(toCrowdSecAsValue("")).toBeNull();
    expect(readCrowdSecDecisionValue({ scope: "AS", value: "64500" })).toBe(
      "AS64500",
    );
    expect(
      readCrowdSecDecisionValue({ scope: "Ip", value: "35.205.11.131" }),
    ).toBe("35.205.11.131");
    expect(
      readCrowdSecDecisionValue({ scope: "Country", value: "FR" }),
    ).toBeNull();
    expect(readCrowdSecDecisionAction("ban")).toBe(SecurityBlockAction.Block);
    expect(readCrowdSecDecisionAction("captcha")).toBe(
      SecurityBlockAction.Challenge,
    );
  });
});
