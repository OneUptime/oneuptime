import GlobalCache from "../../../../Server/Infrastructure/GlobalCache";
import logger from "../../../../Server/Utils/Logger";
import ProbeOfflineReport, {
  GLOBAL_PROBE_OFFLINE_EMAIL_REASON,
  PROBE_OFFLINE_EMAIL_CACHE_NAMESPACE,
  PROBE_OFFLINE_EMAIL_EVERY_SECONDS,
  PROJECT_PROBE_OFFLINE_EMAIL_REASON,
  ProbeOfflineChecks,
} from "../../../../Server/Utils/Probe/ProbeOfflineReport";
import ObjectID from "../../../../Types/ObjectID";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * WHAT A PROBE'S OFFLINE REPORT SAYS, AND WHETHER ANYBODY IS EMAILED (#12968).
 *
 * A probe that only cannot ping checks ping monitors over TCP port 80: it
 * is worth no email. One that cannot reach websites or ports is, with a
 * subject that says what is wrong, at most once a day for each probe.
 */

const PROBE_ID: ObjectID = new ObjectID("1f7e3c2a-9b4d-4e6f-8a0c-2d4b6f8a0c11");

const PING_ONLY: ProbeOfflineChecks = {
  isWebsiteCheckOffline: false,
  isPingCheckOffline: true,
  isPortCheckOffline: false,
};

const NO_INTERNET: ProbeOfflineChecks = {
  isWebsiteCheckOffline: true,
  isPingCheckOffline: true,
  isPortCheckOffline: true,
};

const NO_WEBSITES: ProbeOfflineChecks = {
  isWebsiteCheckOffline: true,
  isPingCheckOffline: false,
  isPortCheckOffline: false,
};

const NO_PORT_80: ProbeOfflineChecks = {
  isWebsiteCheckOffline: false,
  isPingCheckOffline: false,
  isPortCheckOffline: true,
};

beforeEach(() => {
  jest.spyOn(logger, "error").mockImplementation(() => {});
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("ProbeOfflineReport.readChecks", () => {
  test("reads what the probe says failed", () => {
    expect(
      ProbeOfflineReport.readChecks({
        isWebsiteCheckOffline: true,
        isPingCheckOffline: true,
        isPortCheckOffline: false,
        hostname: "office",
      }),
    ).toEqual({
      isWebsiteCheckOffline: true,
      isPingCheckOffline: true,
      isPortCheckOffline: false,
    });
  });

  test("a check the report does not name worked", () => {
    expect(ProbeOfflineReport.readChecks({ isPingCheckOffline: true })).toEqual(
      PING_ONLY,
    );
    expect(ProbeOfflineReport.readChecks(null)).toEqual({
      isWebsiteCheckOffline: false,
      isPingCheckOffline: false,
      isPortCheckOffline: false,
    });
  });
});

describe("ProbeOfflineReport.needsEmail", () => {
  test("a probe that only cannot ping is worth no email", () => {
    expect(ProbeOfflineReport.needsEmail(PING_ONLY)).toBe(false);
  });

  test("a probe that cannot reach websites or ports is", () => {
    expect(ProbeOfflineReport.needsEmail(NO_WEBSITES)).toBe(true);
    expect(ProbeOfflineReport.needsEmail(NO_PORT_80)).toBe(true);
    expect(ProbeOfflineReport.needsEmail(NO_INTERNET)).toBe(true);
  });
});

describe("ProbeOfflineReport.getSubject", () => {
  test("names the probe and what is wrong", () => {
    expect(
      ProbeOfflineReport.getSubject({
        probeName: "Frankfurt",
        checks: NO_INTERNET,
      }),
    ).toBe("ACTION REQUIRED: Probe Frankfurt cannot reach the internet");
    expect(
      ProbeOfflineReport.getSubject({
        probeName: "Frankfurt",
        checks: NO_WEBSITES,
      }),
    ).toBe("ACTION REQUIRED: Probe Frankfurt cannot reach websites");
    expect(
      ProbeOfflineReport.getSubject({
        probeName: "Frankfurt",
        checks: NO_PORT_80,
      }),
    ).toBe("ACTION REQUIRED: Probe Frankfurt cannot connect on port 80");
  });

  test("a probe with no name is a probe", () => {
    expect(
      ProbeOfflineReport.getSubject({ probeName: " ", checks: NO_INTERNET }),
    ).toBe("ACTION REQUIRED: A probe cannot reach the internet");
  });

  test("never says the probe is offline", () => {
    for (const checks of [NO_INTERNET, NO_WEBSITES, NO_PORT_80]) {
      expect(
        ProbeOfflineReport.getSubject({ probeName: "Frankfurt", checks }),
      ).not.toMatch(/offline/i);
    }
  });
});

describe("ProbeOfflineReport.describeIssue", () => {
  test("says what failed and what it means for the probe's monitors", () => {
    expect(ProbeOfflineReport.describeIssue(NO_INTERNET)).toBe(
      "This probe could not reach well-known websites over HTTPS, so its website and API monitors may report sites offline that are up. This probe could not connect to well-known servers on port 80, so its port monitors may report servers offline that are up. It cannot ping either, so its ping monitors may report hosts offline that are up.",
    );
  });

  test("a probe that only cannot ping checks ping monitors over TCP port 80", () => {
    expect(ProbeOfflineReport.describeIssue(PING_ONLY)).toBe(
      "This probe cannot ping, so it checks ping monitors over TCP port 80 instead.",
    );
  });
});

describe("ProbeOfflineReport.getEmailVars", () => {
  test("hands the template the probe, what is wrong and why the reader was told", () => {
    const projectId: ObjectID = ObjectID.generate();

    expect(
      ProbeOfflineReport.getEmailVars({
        probeName: "Office",
        probeDescription: "The office network",
        projectId: projectId,
        probeId: PROBE_ID,
        hostname: "office-1",
        emailReason: PROJECT_PROBE_OFFLINE_EMAIL_REASON,
        checks: NO_WEBSITES,
      }),
    ).toEqual({
      probeName: "Office",
      probeDescription: "The office network",
      projectId: projectId.toString(),
      probeId: PROBE_ID.toString(),
      hostname: "office-1",
      emailReason: PROJECT_PROBE_OFFLINE_EMAIL_REASON,
      problem: "cannot reach websites",
      issue:
        "This probe could not reach well-known websites over HTTPS, so its website and API monitors may report sites offline that are up.",
    });
  });

  test("the reasons are spelled right", () => {
    expect(GLOBAL_PROBE_OFFLINE_EMAIL_REASON).toContain("because");
    expect(GLOBAL_PROBE_OFFLINE_EMAIL_REASON).toContain("Admin Dashboard");
    expect(GLOBAL_PROBE_OFFLINE_EMAIL_REASON).not.toMatch(/becuse|Dashobard/);
    expect(PROJECT_PROBE_OFFLINE_EMAIL_REASON).not.toMatch(/becuse|Dashobard/);
  });
});

describe("ProbeOfflineReport.claimTodaysEmail", () => {
  test("the first report of the day claims the email, and the others do not", async () => {
    const written: Set<string> = new Set();

    const claim: SpyInstance<typeof GlobalCache.setStringIfNotExists> = jest
      .spyOn(GlobalCache, "setStringIfNotExists")
      .mockImplementation(
        async (namespace: string, key: string): Promise<boolean> => {
          const at: string = `${namespace}-${key}`;

          if (written.has(at)) {
            return false;
          }

          written.add(at);
          return true;
        },
      );

    const claims: Array<boolean> = [];

    // Five replicas start, and each reports.
    for (let start: number = 0; start < 5; start++) {
      claims.push(await ProbeOfflineReport.claimTodaysEmail(PROBE_ID));
    }

    expect(claims).toEqual([true, false, false, false, false]);
    expect(claim).toHaveBeenCalledWith(
      PROBE_OFFLINE_EMAIL_CACHE_NAMESPACE,
      PROBE_ID.toString(),
      expect.any(String),
      { expiresInSeconds: PROBE_OFFLINE_EMAIL_EVERY_SECONDS },
    );
    expect(PROBE_OFFLINE_EMAIL_EVERY_SECONDS).toBe(24 * 60 * 60);

    // Another probe has its own day.
    expect(await ProbeOfflineReport.claimTodaysEmail(ObjectID.generate())).toBe(
      true,
    );
  });

  test("when the cache cannot be reached, the email is sent", async () => {
    jest
      .spyOn(GlobalCache, "setStringIfNotExists")
      .mockRejectedValue(new Error("Cache is not connected"));

    expect(await ProbeOfflineReport.claimTodaysEmail(PROBE_ID)).toBe(true);
    expect(logger.error).toHaveBeenCalled();
  });
});
