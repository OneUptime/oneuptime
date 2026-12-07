import HeadRequestRefusals, {
  HEAD_REFUSAL_REMEMBERED_FOR_MS,
  HEAD_REFUSALS_KEPT,
} from "../../../Utils/Monitors/HeadRequestRefusals";
import ObjectID from "Common/Types/ObjectID";
import { afterEach, describe, expect, test } from "@jest/globals";

/*
 * A target that answered HEAD with 405 or 501 is asked with GET straight
 * away for an hour (#12305): per monitor and address, in this probe's
 * memory, at most HEAD_REFUSALS_KEPT at a time.
 */

const URL_ONE: string = "https://example.com/login";
const URL_TWO: string = "https://example.com/account";
const NOW: number = Date.UTC(2026, 11, 3, 12, 0, 0);

describe("HeadRequestRefusals", () => {
  afterEach(() => {
    HeadRequestRefusals.clearForTests();
  });

  test("only 405 and 501 say a server does not do HEAD", () => {
    const refusals: Array<number> = [];

    for (let statusCode: number = 100; statusCode < 600; statusCode++) {
      if (HeadRequestRefusals.isRefusalStatus(statusCode)) {
        refusals.push(statusCode);
      }
    }

    expect(refusals).toEqual([405, 501]);
    expect(HeadRequestRefusals.isRefusalStatus(undefined)).toBe(false);
  });

  test("a refusal noted is remembered for its monitor and address alone", () => {
    const monitorId: ObjectID = ObjectID.generate();

    HeadRequestRefusals.note({ monitorId, url: URL_ONE, now: NOW });

    expect(
      HeadRequestRefusals.isRefused({ monitorId, url: URL_ONE, now: NOW }),
    ).toBe(true);
    // The same monitor's other address, and another monitor's same address, still ask with HEAD.
    expect(
      HeadRequestRefusals.isRefused({ monitorId, url: URL_TWO, now: NOW }),
    ).toBe(false);
    expect(
      HeadRequestRefusals.isRefused({
        monitorId: ObjectID.generate(),
        url: URL_ONE,
        now: NOW,
      }),
    ).toBe(false);
    // The same monitor, its id written anew, is the same monitor.
    expect(
      HeadRequestRefusals.isRefused({
        monitorId: new ObjectID(monitorId.toString()),
        url: URL_ONE,
        now: NOW,
      }),
    ).toBe(true);
  });

  test("for an hour, then HEAD once more - and noted again, for another hour", () => {
    const monitorId: ObjectID = ObjectID.generate();

    HeadRequestRefusals.note({ monitorId, url: URL_ONE, now: NOW });

    expect(
      HeadRequestRefusals.isRefused({
        monitorId,
        url: URL_ONE,
        now: NOW + HEAD_REFUSAL_REMEMBERED_FOR_MS - 1,
      }),
    ).toBe(true);
    expect(
      HeadRequestRefusals.isRefused({
        monitorId,
        url: URL_ONE,
        now: NOW + HEAD_REFUSAL_REMEMBERED_FOR_MS,
      }),
    ).toBe(false);
    // Let go once it has passed: it holds no memory.
    expect(HeadRequestRefusals.countRemembered()).toBe(0);

    const later: number = NOW + HEAD_REFUSAL_REMEMBERED_FOR_MS;
    HeadRequestRefusals.note({ monitorId, url: URL_ONE, now: later });

    expect(
      HeadRequestRefusals.isRefused({
        monitorId,
        url: URL_ONE,
        now: later + HEAD_REFUSAL_REMEMBERED_FOR_MS - 1,
      }),
    ).toBe(true);
    expect(HEAD_REFUSAL_REMEMBERED_FOR_MS).toBe(60 * 60 * 1000);
  });

  test("a check with no monitor - a probe's own online check - remembers nothing", () => {
    HeadRequestRefusals.note({ monitorId: undefined, url: URL_ONE, now: NOW });

    expect(
      HeadRequestRefusals.isRefused({
        monitorId: undefined,
        url: URL_ONE,
        now: NOW,
      }),
    ).toBe(false);
    expect(HeadRequestRefusals.countRemembered()).toBe(0);
  });

  test("never keeps the address itself: the server filled the monitor's secrets into it", () => {
    const monitorId: ObjectID = ObjectID.generate();
    const secretUrl: string = "https://example.com/health?token=s3cr3t-value";

    HeadRequestRefusals.note({ monitorId, url: secretUrl, now: NOW });

    const kept: Map<string, number> = (
      HeadRequestRefusals as unknown as { refusedUntil: Map<string, number> }
    ).refusedUntil;
    const keys: Array<string> = Array.from(kept.keys());

    expect(keys).toHaveLength(1);
    expect(keys[0]).toMatch(/^[0-9a-f]{64}$/);
    expect(keys[0]).not.toContain("s3cr3t");
    expect(keys[0]).not.toContain(monitorId.toString());
  });

  test(`keeps at most ${HEAD_REFUSALS_KEPT}, the one noted longest ago let go first`, () => {
    const monitorIds: Array<ObjectID> = Array.from(
      { length: HEAD_REFUSALS_KEPT + 2 },
      (): ObjectID => {
        return ObjectID.generate();
      },
    );

    for (const monitorId of monitorIds.slice(0, HEAD_REFUSALS_KEPT)) {
      HeadRequestRefusals.note({ monitorId, url: URL_ONE, now: NOW });
    }

    expect(HeadRequestRefusals.countRemembered()).toBe(HEAD_REFUSALS_KEPT);

    // Noted again, the first is the newest: the second goes first.
    HeadRequestRefusals.note({
      monitorId: monitorIds[0]!,
      url: URL_ONE,
      now: NOW + 1,
    });
    HeadRequestRefusals.note({
      monitorId: monitorIds[HEAD_REFUSALS_KEPT]!,
      url: URL_ONE,
      now: NOW + 2,
    });

    expect(HeadRequestRefusals.countRemembered()).toBe(HEAD_REFUSALS_KEPT);
    expect({
      first: HeadRequestRefusals.isRefused({
        monitorId: monitorIds[0]!,
        url: URL_ONE,
        now: NOW + 3,
      }),
      second: HeadRequestRefusals.isRefused({
        monitorId: monitorIds[1]!,
        url: URL_ONE,
        now: NOW + 3,
      }),
      third: HeadRequestRefusals.isRefused({
        monitorId: monitorIds[2]!,
        url: URL_ONE,
        now: NOW + 3,
      }),
      newest: HeadRequestRefusals.isRefused({
        monitorId: monitorIds[HEAD_REFUSALS_KEPT]!,
        url: URL_ONE,
        now: NOW + 3,
      }),
    }).toEqual({ first: true, second: false, third: true, newest: true });

    HeadRequestRefusals.note({
      monitorId: monitorIds[HEAD_REFUSALS_KEPT + 1]!,
      url: URL_ONE,
      now: NOW + 4,
    });

    expect(HeadRequestRefusals.countRemembered()).toBe(HEAD_REFUSALS_KEPT);
    expect(
      HeadRequestRefusals.isRefused({
        monitorId: monitorIds[2]!,
        url: URL_ONE,
        now: NOW + 5,
      }),
    ).toBe(false);
  });
});
