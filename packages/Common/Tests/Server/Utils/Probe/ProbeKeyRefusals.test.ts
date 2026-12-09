import GlobalCache from "../../../../Server/Infrastructure/GlobalCache";
import logger from "../../../../Server/Utils/Logger";
import ProbeKeyRefusals, {
  MAX_PROBE_KEY_REFUSALS_PER_WINDOW,
  PROBE_KEY_REFUSAL_CACHE_NAMESPACE,
  PROBE_KEY_REFUSAL_RECORD_EVERY_MS,
  PROBE_KEY_RESET_CACHE_NAMESPACE,
} from "../../../../Server/Utils/Probe/ProbeKeyRefusals";
import ObjectID from "../../../../Types/ObjectID";
import ProbeKeyRefusalUtil, {
  PROBE_KEY_REFUSAL_TTL_SECONDS,
  PROBE_KEY_RESET_TTL_SECONDS,
  ProbeKeyRefusal,
  ProbeKeyRefusalReason,
} from "../../../../Types/Probe/ProbeKeyRefusal";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";

/*
 * A PROBE REFUSED FOR A WRONG KEY IS WRITTEN DOWN FOR ITS PAGE (#12958).
 *
 * The last refusal of each probe is kept for 24 hours: when, from where,
 * the release the probe said it runs, and whether the key it sent is the
 * one from before its key was last reset. Never for an id that never
 * belonged to a probe; at most once every few seconds for each probe, and
 * a bounded number of times for all of them; and a Valkey that cannot be
 * reached costs the request nothing.
 */

const PROBE_ID: ObjectID = new ObjectID("1f7e3c2a-9b4d-4e6f-8a0c-2d4b6f8a0c11");
const OLD_KEY: string = "9a1d8f0e-old-key-the-probe-still-has";
const NEW_KEY: string = "4c2b7e9d-new-key-after-the-reset";
const MISTYPED_KEY: string = "4c2b7e9d-new-key-after-the-rese";

let cache: Map<string, { value: string; expiresInSeconds: number }>;
let probeExists: Mock<() => Promise<boolean>>;
let now: number;

function at(offsetMs: number): Date {
  return new Date(now + offsetMs);
}

async function refuse(data: {
  presentedKey: string;
  offsetMs?: number;
  probeId?: ObjectID;
  sentVersion?: string | undefined;
}): Promise<boolean> {
  return ProbeKeyRefusals.recordRefusal({
    probeId: data.probeId || PROBE_ID,
    presentedKey: data.presentedKey,
    clientAddress: "203.0.113.5",
    sentVersion: "sentVersion" in data ? data.sentVersion : "10.0.1",
    probeExists: probeExists,
    now: at(data.offsetMs || 0),
  });
}

beforeEach(() => {
  ProbeKeyRefusals.resetForTests();
  cache = new Map();
  now = Date.parse("2026-12-04T10:32:00.000Z");
  probeExists = jest.fn(async (): Promise<boolean> => {
    return true;
  });

  jest.spyOn(logger, "debug").mockImplementation(() => {});

  jest
    .spyOn(GlobalCache, "setString")
    .mockImplementation(
      async (
        namespace: string,
        key: string,
        value: string,
        options: { expiresInSeconds: number },
      ): Promise<void> => {
        cache.set(`${namespace}-${key}`, {
          value: value,
          expiresInSeconds: options.expiresInSeconds,
        });
      },
    );

  jest
    .spyOn(GlobalCache, "getString")
    .mockImplementation(
      async (namespace: string, key: string): Promise<string | null> => {
        return cache.get(`${namespace}-${key}`)?.value || null;
      },
    );
});

afterEach(() => {
  ProbeKeyRefusals.resetForTests();
  jest.restoreAllMocks();
});

describe("a probe refused for a wrong key", () => {
  test("is written down for 24 hours: when, from where, and the release it said", async () => {
    expect(await refuse({ presentedKey: MISTYPED_KEY })).toBe(true);

    const stored: { value: string; expiresInSeconds: number } | undefined =
      cache.get(`${PROBE_KEY_REFUSAL_CACHE_NAMESPACE}-${PROBE_ID.toString()}`);
    expect(stored?.expiresInSeconds).toBe(PROBE_KEY_REFUSAL_TTL_SECONDS);
    expect(PROBE_KEY_REFUSAL_TTL_SECONDS).toBe(24 * 60 * 60);

    expect(await ProbeKeyRefusals.readRefusal(PROBE_ID)).toEqual({
      refusedAt: "2026-12-04T10:32:00.000Z",
      reason: ProbeKeyRefusalReason.WrongKey,
      clientAddress: "203.0.113.5",
      sentVersion: "10.0.1",
      keyResetAt: null,
    });
  });

  test("never keeps the key it sent", async () => {
    await refuse({ presentedKey: MISTYPED_KEY });

    for (const entry of cache.values()) {
      expect(entry.value).not.toContain(MISTYPED_KEY);
    }
  });

  test("an id that never belonged to a probe is written down nowhere", async () => {
    probeExists.mockResolvedValue(false);

    expect(await refuse({ presentedKey: MISTYPED_KEY })).toBe(false);
    expect(cache.size).toBe(0);
    expect(await ProbeKeyRefusals.readRefusal(PROBE_ID)).toBeNull();
  });

  /*
   * Whoever sends a wrong key says what it likes: only a release is put on
   * the probe's page, never other words a client sent.
   */
  test.each([
    ["v10.0.1", "10.0.1"],
    ["10.0.1-rc.2", "10.0.1-rc.2"],
    ["Call +1 555 0100 to fix this probe", null],
    ["unknown", null],
    [undefined, null],
  ])(
    "keeps of the release it said %p only %p",
    async (sent: string | undefined, kept: string | null) => {
      expect(
        await refuse({ presentedKey: MISTYPED_KEY, sentVersion: sent }),
      ).toBe(true);

      expect((await ProbeKeyRefusals.readRefusal(PROBE_ID))?.sentVersion).toBe(
        kept,
      );
    },
  );
});

describe("after Reset Probe Key", () => {
  test("a probe still sending its old key is refused for the reset, and says when", async () => {
    await ProbeKeyRefusals.rememberKeyReset({
      probeId: PROBE_ID,
      previousKey: OLD_KEY,
      resetAt: at(-17 * 60 * 1000),
    });

    const reset: { value: string; expiresInSeconds: number } | undefined =
      cache.get(`${PROBE_KEY_RESET_CACHE_NAMESPACE}-${PROBE_ID.toString()}`);
    expect(reset?.expiresInSeconds).toBe(PROBE_KEY_RESET_TTL_SECONDS);
    // Its digest, never the key.
    expect(reset?.value).not.toContain(OLD_KEY);

    await refuse({ presentedKey: OLD_KEY });

    const refusal: ProbeKeyRefusal | null =
      await ProbeKeyRefusals.readRefusal(PROBE_ID);
    expect(refusal?.reason).toBe(ProbeKeyRefusalReason.KeyReset);
    expect(refusal?.keyResetAt).toBe("2026-12-04T10:15:00.000Z");
  });

  test("a key that is neither the old one nor the new one is a wrong key", async () => {
    await ProbeKeyRefusals.rememberKeyReset({
      probeId: PROBE_ID,
      previousKey: OLD_KEY,
    });

    await refuse({ presentedKey: NEW_KEY.slice(0, -1) });

    expect((await ProbeKeyRefusals.readRefusal(PROBE_ID))?.reason).toBe(
      ProbeKeyRefusalReason.WrongKey,
    );
  });

  test("the probe's id is one id, whatever the case it is written in", async () => {
    const upperCase: ObjectID = new ObjectID(PROBE_ID.toString().toUpperCase());

    await ProbeKeyRefusals.rememberKeyReset({
      probeId: upperCase,
      previousKey: OLD_KEY,
    });
    await refuse({ presentedKey: OLD_KEY });

    expect((await ProbeKeyRefusals.readRefusal(upperCase))?.reason).toBe(
      ProbeKeyRefusalReason.KeyReset,
    );
  });
});

describe("what it costs", () => {
  test("a probe's refusals are written down once every few seconds, the latest one after", async () => {
    expect(await refuse({ presentedKey: MISTYPED_KEY })).toBe(true);
    expect(await refuse({ presentedKey: MISTYPED_KEY, offsetMs: 1000 })).toBe(
      false,
    );
    expect(probeExists).toHaveBeenCalledTimes(1);

    expect(
      await refuse({
        presentedKey: MISTYPED_KEY,
        offsetMs: PROBE_KEY_REFUSAL_RECORD_EVERY_MS,
      }),
    ).toBe(true);
    expect((await ProbeKeyRefusals.readRefusal(PROBE_ID))?.refusedAt).toBe(
      at(PROBE_KEY_REFUSAL_RECORD_EVERY_MS).toISOString(),
    );
  });

  test("names made up by the hundred cost at most the window's budget of lookups", async () => {
    probeExists.mockResolvedValue(false);

    for (let i: number = 0; i < 500; i++) {
      await refuse({
        presentedKey: MISTYPED_KEY,
        probeId: ObjectID.generate(),
      });
    }

    expect(probeExists).toHaveBeenCalledTimes(
      MAX_PROBE_KEY_REFUSALS_PER_WINDOW,
    );
    expect(cache.size).toBe(0);
  });

  test("a Valkey that cannot be reached is no error", async () => {
    jest
      .spyOn(GlobalCache, "setString")
      .mockRejectedValue(new Error("Cache is not connected"));
    jest
      .spyOn(GlobalCache, "getString")
      .mockRejectedValue(new Error("Cache is not connected"));

    expect(await refuse({ presentedKey: MISTYPED_KEY })).toBe(false);
    expect(await ProbeKeyRefusals.readRefusal(PROBE_ID)).toBeNull();
    await expect(
      ProbeKeyRefusals.rememberKeyReset({
        probeId: PROBE_ID,
        previousKey: OLD_KEY,
      }),
    ).resolves.toBeUndefined();
  });
});

describe("ProbeKeyRefusalUtil", () => {
  test("reads back what it writes, and nothing that is not its shape", () => {
    const refusal: ProbeKeyRefusal = {
      refusedAt: "2026-12-04T10:32:00.000Z",
      reason: ProbeKeyRefusalReason.KeyReset,
      clientAddress: "203.0.113.5",
      sentVersion: "10.0.1",
      keyResetAt: "2026-12-04T10:15:00.000Z",
    };

    expect(
      ProbeKeyRefusalUtil.fromAnswer(
        JSON.parse(JSON.stringify(ProbeKeyRefusalUtil.toAnswer(refusal))),
      ),
    ).toEqual(refusal);
    expect(ProbeKeyRefusalUtil.fromAnswer({ refusal: null })).toBeNull();
    expect(
      ProbeKeyRefusalUtil.fromJSON({
        refusedAt: "yesterday",
        reason: "wrongKey",
      }),
    ).toBeNull();
    expect(
      ProbeKeyRefusalUtil.fromJSON({
        refusedAt: "2026-12-04T10:32:00.000Z",
        reason: "stolenKey",
      }),
    ).toBeNull();
  });

  test("what a client sent is kept to one bounded line", () => {
    expect(
      ProbeKeyRefusalUtil.fromJSON({
        refusedAt: "2026-12-04T10:32:00.000Z",
        reason: "wrongKey",
        clientAddress: "203.0.113.5",
        sentVersion: "10.0.1\n<script>" + "x".repeat(500),
      })?.sentVersion,
    ).toHaveLength(100);
    expect(
      ProbeKeyRefusalUtil.fromJSON({
        refusedAt: "2026-12-04T10:32:00.000Z",
        reason: "wrongKey",
        sentVersion: "10.0.1\n",
      })?.sentVersion,
    ).toBe("10.0.1");
  });
});
