import NewerReleasesUtil, {
  MAX_NEWER_RELEASES,
  NewerReleases,
  ReleaseRange,
} from "../../../Types/UpdateCheck/NewerReleases";
import { JSONObject } from "../../../Types/JSON";
import { describe, expect, test } from "@jest/globals";

/*
 * THE RELEASES BETWEEN THE ONE THAT RUNS AND THE LATEST (#12885).
 *
 * What the daily update check stores of the releases above the version that
 * ran (GlobalConfig.newerReleases), read back without trusting it; what lies
 * between the version that runs now and the latest, as far as it says - an
 * unknown range never reads as an empty one; and when to read them again.
 */

// Read with 18.0.0 running, when 18.4.0 was the latest.
const READ: NewerReleases = {
  readAbove: "18.0.0",
  newestRead: "18.4.0",
  isComplete: true,
  releases: [
    {
      version: "18.4.0",
      publishedAt: "2026-12-05T00:00:00.000Z",
      breakingChanges: [
        "Retention: Notification logs are deleted after 30 days (48cce9c)",
        "Helm: The small scale profile no longer runs the telemetry writer (#12141)",
      ],
    },
    {
      version: "18.3.0",
      publishedAt: "2026-12-03T12:02:55.000Z",
      breakingChanges: [],
    },
    {
      version: "18.2.1",
      publishedAt: "2026-12-02T11:22:01.000Z",
      breakingChanges: [],
    },
    {
      version: "18.1.0",
      publishedAt: "2026-12-01T19:34:29.000Z",
      breakingChanges: [
        "Docker Compose: The ingress listens on 127.0.0.1 (#12207)",
      ],
    },
  ],
};

const STORED: JSONObject = NewerReleasesUtil.toJSON(READ);

const rangeOf: (
  current: string,
  latest: string,
  stored?: unknown,
) => ReleaseRange = (
  current: string,
  latest: string,
  stored: unknown = STORED,
): ReleaseRange => {
  return NewerReleasesUtil.getRange({
    stored: stored,
    current: current,
    latest: latest,
  });
};

describe("what the update check stored", () => {
  test("round-trips", () => {
    expect(NewerReleasesUtil.fromJSON(STORED)).toEqual(READ);
    expect(
      NewerReleasesUtil.fromJSON(JSON.parse(JSON.stringify(STORED))),
    ).toEqual(READ);
  });

  test("is nothing when it is not a read", () => {
    for (const value of [
      null,
      undefined,
      "18.0.0",
      [STORED],
      {},
      { ...STORED, readAbove: "unknown" },
      { ...STORED, releases: "18.4.0" },
    ]) {
      expect(NewerReleasesUtil.fromJSON(value)).toBeNull();
    }
  });

  test("keeps each release once, newest first, and none that is not one", () => {
    const read: NewerReleases | null = NewerReleasesUtil.fromJSON({
      readAbove: "v18.0.0",
      newestRead: "nonsense",
      isComplete: "true",
      releases: [
        { version: "18.1.0", publishedAt: "yesterday", breakingChanges: "x" },
        "18.2.0",
        { version: "next" },
        { version: "18.4.0", breakingChanges: ["  One  ", 2, "", null] },
        { version: "v18.4.0", breakingChanges: ["Again"] },
      ],
    });

    expect(read).toEqual({
      readAbove: "18.0.0",
      newestRead: null,
      isComplete: false,
      releases: [
        { version: "18.4.0", publishedAt: null, breakingChanges: ["One"] },
        { version: "18.1.0", publishedAt: null, breakingChanges: [] },
      ],
    });
  });

  test(`keeps at most ${MAX_NEWER_RELEASES} releases`, () => {
    const read: NewerReleases | null = NewerReleasesUtil.fromJSON({
      ...STORED,
      releases: Array.from(
        { length: MAX_NEWER_RELEASES + 50 },
        (_value: unknown, index: number): JSONObject => {
          return { version: `19.0.${index}`, breakingChanges: [] };
        },
      ),
    });

    expect(read?.releases).toHaveLength(MAX_NEWER_RELEASES);
  });
});

describe("what lies between the version that runs and the latest", () => {
  test("the breaking changes, newest release first, with how many and since when", () => {
    expect(rangeOf("18.0.0", "18.4.0")).toEqual({
      breakingChanges: [
        {
          version: "18.4.0",
          breakingChanges: [
            "Retention: Notification logs are deleted after 30 days (48cce9c)",
            "Helm: The small scale profile no longer runs the telemetry writer (#12141)",
          ],
        },
        {
          version: "18.1.0",
          breakingChanges: [
            "Docker Compose: The ingress listens on 127.0.0.1 (#12207)",
          ],
        },
      ],
      breakingChangeCount: 3,
      isKnown: true,
      newerSince: "2026-12-01T19:34:29.000Z",
    });
  });

  test("after an upgrade, only what is still above it", () => {
    expect(rangeOf("18.1.0", "18.4.0")).toMatchObject({
      breakingChangeCount: 2,
      isKnown: true,
      newerSince: "2026-12-02T11:22:01.000Z",
    });
    expect(rangeOf("18.2.1", "18.3.0")).toEqual({
      breakingChanges: [],
      breakingChangeCount: 0,
      isKnown: true,
      newerSince: "2026-12-03T12:02:55.000Z",
    });
  });

  test("never more than up to the latest", () => {
    expect(rangeOf("18.0.0", "18.3.0").breakingChangeCount).toBe(1);
  });

  test("unknown, never empty, when the read does not cover it", () => {
    const unknown: Array<[string, string, unknown]> = [
      // Nothing read yet.
      ["18.0.0", "18.4.0", null],
      ["18.0.0", "18.4.0", "nonsense"],
      // A newer release than the read saw.
      ["18.0.0", "18.5.0", STORED],
      // Read above a newer version, before a rollback.
      ["17.3.0", "18.4.0", STORED],
      // Cut short.
      ["18.0.0", "18.4.0", { ...STORED, isComplete: false }],
      // GitHub listed none.
      ["18.0.0", "18.4.0", { ...STORED, newestRead: null, releases: [] }],
    ];

    for (const [current, latest, stored] of unknown) {
      const range: ReleaseRange = rangeOf(current, latest, stored);

      expect({ current, latest, isKnown: range.isKnown }).toEqual({
        current,
        latest,
        isKnown: false,
      });
      expect(range.newerSince).toBeNull();
    }

    // What it did read is still listed.
    expect(rangeOf("18.0.0", "18.5.0").breakingChangeCount).toBe(3);
  });

  test("nothing to say with no update, or a version that is not one", () => {
    for (const [current, latest] of [
      ["18.4.0", "18.4.0"],
      ["18.5.0", "18.4.0"],
      ["unknown", "18.4.0"],
      ["18.0.0", ""],
    ]) {
      expect(rangeOf(current!, latest!)).toEqual({
        breakingChanges: [],
        breakingChangeCount: 0,
        isKnown: true,
        newerSince: null,
      });
    }
  });
});

describe("when to read them again", () => {
  const isDue: (
    current: string,
    latest: string | null,
    stored: unknown,
  ) => boolean = (
    current: string,
    latest: string | null,
    stored: unknown,
  ): boolean => {
    return NewerReleasesUtil.isReadDue({
      stored: stored,
      current: current,
      latest: latest,
    });
  };

  test("never with no update to take", () => {
    expect(isDue("18.4.0", "18.4.0", null)).toBe(false);
    expect(isDue("18.4.0", null, null)).toBe(false);
    expect(isDue("unknown", "18.4.0", null)).toBe(false);
  });

  test("when nothing is stored, or what is stored is not a read", () => {
    expect(isDue("18.0.0", "18.4.0", null)).toBe(true);
    expect(isDue("18.0.0", "18.4.0", undefined)).toBe(true);
    expect(isDue("18.0.0", "18.4.0", "nonsense")).toBe(true);
  });

  test("not while what is stored covers the range, after an upgrade too", () => {
    expect(isDue("18.0.0", "18.4.0", STORED)).toBe(false);
    expect(isDue("18.2.1", "18.4.0", STORED)).toBe(false);
  });

  test("once a newer release is out, or after a rollback below what was read", () => {
    expect(isDue("18.0.0", "18.5.0", STORED)).toBe(true);
    expect(isDue("17.3.0", "18.4.0", STORED)).toBe(true);
  });

  test("a read cut short is not read again until a newer release is out", () => {
    const cutShort: JSONObject = { ...STORED, isComplete: false };

    expect(isDue("18.0.0", "18.4.0", cutShort)).toBe(false);
    expect(isDue("18.0.0", "18.5.0", cutShort)).toBe(true);
  });

  test("a read that saw no release is read again", () => {
    expect(
      isDue("18.0.0", "18.4.0", { ...STORED, newestRead: null, releases: [] }),
    ).toBe(true);
  });
});

describe("a reader's list, as sent", () => {
  test("keeps each release with a breaking change, at most as many as asked", () => {
    expect(
      NewerReleasesUtil.readReleaseBreakingChanges(
        [
          { version: "18.4.0", breakingChanges: ["One", "Two"] },
          { version: "18.3.0", breakingChanges: [] },
          { version: "<b>", breakingChanges: ["Three"] },
          "18.1.0",
          { version: "18.1.0", breakingChanges: ["Four"] },
        ],
        2,
      ),
    ).toEqual([{ version: "18.4.0", breakingChanges: ["One", "Two"] }]);
    expect(NewerReleasesUtil.readReleaseBreakingChanges("x")).toEqual([]);
  });
});
