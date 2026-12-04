import GlobalCache from "../../../../Server/Infrastructure/GlobalCache";
import {
  getInstallationHealthAnswerAgeInSeconds,
  getInstallationHealthAnswerForReader,
  readStoredInstallationHealthAnswer,
  storeInstallationHealthAnswer,
} from "../../../../Server/Utils/InstanceHealth/StoredInstallationHealthAnswer";
import {
  InstallationHealthAnswer,
  InstallationHealthCheck,
  InstallationHealthLevel,
} from "../../../../Types/InstallationHealth/InstallationHealth";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock, SpyInstance } from "jest-mock";

/*
 * THE DOCTOR'S LATEST ANSWER, KEPT (#12786).
 *
 * The Workers keep the answer they check every 5 minutes; the Admin
 * Dashboard's GET serves it while it is younger than 5 minutes, so loading
 * OneUptime Health does not ask ClickHouse, PostgreSQL and every queue
 * again. Re-check asks for a live answer, unless one is seconds old. An
 * answer older than that is never served: the doctor checks live, so an old
 * all-clear is never shown as today's.
 */

const NOW: Date = new Date("2026-12-04T12:00:00.000Z");

function answerCheckedAt(
  checkedAt: string,
  data: { addressProof?: string | null } = {},
): InstallationHealthAnswer {
  return {
    findings: [
      {
        id: "clickhouse-disk",
        level: InstallationHealthLevel.Warn,
        title: "ClickHouse disk",
        words: "ClickHouse's disk is {{percent}}% full.",
        fix: null,
        values: { percent: "81" },
        adminPath: null,
        guidePath: null,
        sentence: "ClickHouse's disk is 81% full.",
        fixSentence: null,
      },
    ],
    checked: Object.values(InstallationHealthCheck),
    version: {
      current: "18.1.0",
      latest: null,
      isUpdateAvailable: false,
      isUpdateCheckDisabled: false,
    },
    products: null,
    addressProof: data.addressProof ?? null,
    checkedAt: checkedAt,
  };
}

function secondsBefore(seconds: number): string {
  return new Date(NOW.getTime() - seconds * 1000).toISOString();
}

let kept: string | null = null;
let getString: SpyInstance<typeof GlobalCache.getString>;
let setString: SpyInstance<typeof GlobalCache.setString>;

beforeEach(() => {
  kept = null;
  getString = jest
    .spyOn(GlobalCache, "getString")
    .mockImplementation(async (): Promise<string | null> => {
      return kept;
    });
  setString = jest
    .spyOn(GlobalCache, "setString")
    .mockImplementation(
      async (
        _namespace: string,
        _key: string,
        value: string,
      ): Promise<void> => {
        kept = value;
      },
    );
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("keeping the answer", () => {
  test("keeps it for an hour, without its address proof", async () => {
    await storeInstallationHealthAnswer(
      answerCheckedAt(secondsBefore(10), { addressProof: "proof" }),
    );

    expect(setString).toHaveBeenCalledWith(
      "instance-health",
      "latest-doctor-answer",
      expect.any(String),
      { expiresInSeconds: 3600 },
    );
    expect(JSON.parse(kept as string)).toMatchObject({ addressProof: null });
    expect(await readStoredInstallationHealthAnswer()).toEqual(
      answerCheckedAt(secondsBefore(10)),
    );
  });

  test("never fails the check when Valkey does not answer", async () => {
    setString.mockRejectedValue(new Error("Valkey is not connected"));
    getString.mockRejectedValue(new Error("Valkey is not connected"));

    await expect(
      storeInstallationHealthAnswer(answerCheckedAt(secondsBefore(10))),
    ).resolves.toBeUndefined();
    expect(await readStoredInstallationHealthAnswer()).toBeNull();
  });

  test("a kept value that is not an answer is none", async () => {
    kept = "{not json";
    expect(await readStoredInstallationHealthAnswer()).toBeNull();

    kept = JSON.stringify({ findings: "none" });
    expect(await readStoredInstallationHealthAnswer()).toBeNull();
  });

  test("its age is from when it was checked", () => {
    expect(
      getInstallationHealthAnswerAgeInSeconds({
        answer: answerCheckedAt(secondsBefore(90)),
        now: NOW,
      }),
    ).toBe(90);
    expect(
      getInstallationHealthAnswerAgeInSeconds({
        answer: answerCheckedAt("not a time"),
        now: NOW,
      }),
    ).toBeNull();
  });
});

describe("the answer the Admin Dashboard's GET serves", () => {
  const live: InstallationHealthAnswer = answerCheckedAt(NOW.toISOString());

  const ask: (data: {
    isLiveAsked: boolean;
    checkLive: () => Promise<InstallationHealthAnswer>;
  }) => Promise<InstallationHealthAnswer> = (data: {
    isLiveAsked: boolean;
    checkLive: () => Promise<InstallationHealthAnswer>;
  }): Promise<InstallationHealthAnswer> => {
    return getInstallationHealthAnswerForReader({
      ...data,
      now: (): Date => {
        return NOW;
      },
    });
  };

  test("the kept one while it is younger than 5 minutes: no datastore is asked", async () => {
    kept = JSON.stringify(answerCheckedAt(secondsBefore(4 * 60)));
    const checkLive: Mock<() => Promise<InstallationHealthAnswer>> = jest.fn(
      async (): Promise<InstallationHealthAnswer> => {
        return live;
      },
    );

    expect(await ask({ isLiveAsked: false, checkLive: checkLive })).toEqual(
      answerCheckedAt(secondsBefore(4 * 60)),
    );
    expect(checkLive).not.toHaveBeenCalled();
  });

  test("older than 5 minutes - the Workers stopped - it checks live, and keeps that", async () => {
    kept = JSON.stringify(answerCheckedAt(secondsBefore(5 * 60 + 1)));
    const checkLive: Mock<() => Promise<InstallationHealthAnswer>> = jest.fn(
      async (): Promise<InstallationHealthAnswer> => {
        return live;
      },
    );

    expect(await ask({ isLiveAsked: false, checkLive: checkLive })).toBe(live);
    expect(checkLive).toHaveBeenCalledTimes(1);
    expect(JSON.parse(kept as string)).toMatchObject({
      checkedAt: NOW.toISOString(),
    });
  });

  test("none kept, or Valkey not answering: it checks live", async () => {
    const checkLive: Mock<() => Promise<InstallationHealthAnswer>> = jest.fn(
      async (): Promise<InstallationHealthAnswer> => {
        return live;
      },
    );

    expect(await ask({ isLiveAsked: false, checkLive: checkLive })).toBe(live);

    getString.mockRejectedValue(new Error("Valkey is not connected"));
    setString.mockRejectedValue(new Error("Valkey is not connected"));

    expect(await ask({ isLiveAsked: false, checkLive: checkLive })).toBe(live);
    expect(checkLive).toHaveBeenCalledTimes(2);
  });

  test("Re-check checks live, unless an answer is only seconds old", async () => {
    const checkLive: Mock<() => Promise<InstallationHealthAnswer>> = jest.fn(
      async (): Promise<InstallationHealthAnswer> => {
        return live;
      },
    );

    kept = JSON.stringify(answerCheckedAt(secondsBefore(10)));
    expect(await ask({ isLiveAsked: true, checkLive: checkLive })).toEqual(
      answerCheckedAt(secondsBefore(10)),
    );
    expect(checkLive).not.toHaveBeenCalled();

    kept = JSON.stringify(answerCheckedAt(secondsBefore(20)));
    expect(await ask({ isLiveAsked: true, checkLive: checkLive })).toBe(live);
    expect(checkLive).toHaveBeenCalledTimes(1);
  });

  test("an answer from a server whose clock is a little ahead is fresh; far ahead, it is checked again", async () => {
    const checkLive: Mock<() => Promise<InstallationHealthAnswer>> = jest.fn(
      async (): Promise<InstallationHealthAnswer> => {
        return live;
      },
    );

    kept = JSON.stringify(answerCheckedAt(secondsBefore(-30)));
    expect(await ask({ isLiveAsked: false, checkLive: checkLive })).toEqual(
      answerCheckedAt(secondsBefore(-30)),
    );

    kept = JSON.stringify(answerCheckedAt(secondsBefore(-10 * 60)));
    expect(await ask({ isLiveAsked: false, checkLive: checkLive })).toBe(live);
    expect(checkLive).toHaveBeenCalledTimes(1);
  });

  test("asks at the same time share one live check", async () => {
    let finish: (answer: InstallationHealthAnswer) => void = (): void => {};
    const checkLive: Mock<() => Promise<InstallationHealthAnswer>> = jest.fn(
      (): Promise<InstallationHealthAnswer> => {
        return new Promise<InstallationHealthAnswer>(
          (resolve: (answer: InstallationHealthAnswer) => void): void => {
            finish = resolve;
          },
        );
      },
    );

    const first: Promise<InstallationHealthAnswer> = ask({
      isLiveAsked: true,
      checkLive: checkLive,
    });
    const second: Promise<InstallationHealthAnswer> = ask({
      isLiveAsked: true,
      checkLive: checkLive,
    });

    // Both have read the (empty) kept answer before the check began.
    await new Promise<void>((resolve: () => void): void => {
      setTimeout(resolve, 0);
    });
    finish(live);

    expect(await first).toBe(live);
    expect(await second).toBe(live);
    expect(checkLive).toHaveBeenCalledTimes(1);

    // Once it is over, the next ask runs its own.
    getString.mockResolvedValue(null);
    checkLive.mockImplementation(
      async (): Promise<InstallationHealthAnswer> => {
        return live;
      },
    );
    expect(await ask({ isLiveAsked: true, checkLive: checkLive })).toBe(live);
    expect(checkLive).toHaveBeenCalledTimes(2);
  });

  test("a live check that fails fails the ask, and the next ask tries again", async () => {
    const checkLive: Mock<() => Promise<InstallationHealthAnswer>> = jest
      .fn<() => Promise<InstallationHealthAnswer>>()
      .mockRejectedValueOnce(new Error("PostgreSQL went away"))
      .mockResolvedValue(live);

    await expect(
      ask({ isLiveAsked: false, checkLive: checkLive }),
    ).rejects.toThrow("PostgreSQL went away");
    expect(await ask({ isLiveAsked: false, checkLive: checkLive })).toBe(live);
  });
});
