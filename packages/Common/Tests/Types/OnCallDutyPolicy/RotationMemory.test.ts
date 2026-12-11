import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import moment from "moment-timezone";
import StartAndEndTime from "../../../Types/Time/StartAndEndTime";
import RotationMemory, {
  MAX_CHECKPOINTS_PER_ROTATION,
  MAX_REMEMBERED_CUTS,
  MAX_REMEMBERED_RESTRICTIONS,
  MAX_REMEMBERED_ROTATIONS,
  RotationCheckpoint,
} from "../../../Types/OnCallDutyPolicy/RotationMemory";
import {
  resetMomentDefaultZone,
  setMomentDefaultZone,
} from "../../Helpers/MomentDefaultZone";

/*
 * RotationMemory (#13532): where a layer's rotation had got to, and what its
 * restriction times leave of a turn, remembered between expansions - found
 * only by everything they were made from, and never more of them than the
 * bounds say.
 */

const HOUR: number = 60 * 60 * 1000;

function checkpoint(
  iterations: number,
  overrides?: Partial<RotationCheckpoint>,
): RotationCheckpoint {
  return {
    iterations: iterations,
    simulatedTime: iterations * HOUR,
    simulatedHandOff: (iterations + 1) * HOUR,
    currentUserIndex: iterations % 3,
    latestPassedStart: (iterations - 1) * HOUR,
    latestPassedHandOff: iterations * HOUR,
    ...overrides,
  };
}

function always(): boolean {
  return true;
}

beforeEach(() => {
  RotationMemory.setEnabled(true);
  RotationMemory.clear();
});

afterEach(() => {
  RotationMemory.setEnabled(true);
  RotationMemory.clear();
  resetMomentDefaultZone();
  jest.restoreAllMocks();
});

describe("RotationMemory.keyOf: the same key for the same data, and only for it", () => {
  test("dates by the millisecond", () => {
    expect(RotationMemory.keyOf(new Date(1000))).toBe(
      RotationMemory.keyOf(new Date(1000)),
    );
    expect(RotationMemory.keyOf(new Date(1000))).not.toBe(
      RotationMemory.keyOf(new Date(1001)),
    );
    expect(RotationMemory.keyOf(new Date(Number.NaN))).toBe(
      RotationMemory.keyOf(new Date(Number.NaN)),
    );
    expect(RotationMemory.keyOf(new Date(0))).not.toBe(
      RotationMemory.keyOf(new Date(Number.NaN)),
    );
  });

  test("a date is not the text or the number of its time", () => {
    const date: Date = new Date("2026-01-05T09:00:00.000Z");

    expect(RotationMemory.keyOf(date)).not.toBe(
      RotationMemory.keyOf(date.toISOString()),
    );
    expect(RotationMemory.keyOf(date)).not.toBe(
      RotationMemory.keyOf(date.getTime()),
    );
  });

  test("values of different kinds never share a key", () => {
    const values: Array<unknown> = [
      undefined,
      null,
      0,
      -0,
      1,
      Number.NaN,
      Number.POSITIVE_INFINITY,
      "",
      "0",
      "1",
      "true",
      "null",
      "undefined",
      true,
      false,
      [],
      [undefined],
      [null],
      new Array(1),
      {},
      { a: undefined },
      { a: null },
      [1, 2],
      ["1,2"],
      ["1", "2"],
      [[1], 2],
      [1, [2]],
      { a: 1, b: 2 },
      { "a:1,b": 2 },
      { a: "1,b:2" },
      { a: [1] },
      { a: 1 },
    ];

    const keys: Array<string | null> = values.map((value: unknown) => {
      return RotationMemory.keyOf(value);
    });

    for (const key of keys) {
      expect(key).not.toBeNull();
    }

    expect(new Set(keys).size).toBe(values.length);
  });

  test("an object's keys in any order", () => {
    expect(RotationMemory.keyOf({ a: 1, b: { c: 2, d: 3 } })).toBe(
      RotationMemory.keyOf({ b: { d: 3, c: 2 }, a: 1 }),
    );
    expect(RotationMemory.keyOf(Object.create(null))).toBe(
      RotationMemory.keyOf({}),
    );
  });

  test("anything but plain data is no key: it is never remembered", () => {
    class Window {
      public start: number = 1;
    }

    expect(RotationMemory.keyOf(new Window())).toBeNull();
    expect(RotationMemory.keyOf({ window: new Window() })).toBeNull();
    expect(RotationMemory.keyOf([new Map<string, string>()])).toBeNull();
    expect(
      RotationMemory.keyOf((): number => {
        return 1;
      }),
    ).toBeNull();
    expect(RotationMemory.keyOf(Symbol("a"))).toBeNull();
    expect(RotationMemory.keyOf(BigInt(1))).toBeNull();
    expect(RotationMemory.keyOf(moment("2026-01-05T09:00:00Z"))).toBeNull();
  });

  test("data nested deeper than it is read is no key", () => {
    let deep: unknown = 1;

    for (let level: number = 0; level < 40; level++) {
      deep = [deep];
    }

    expect(RotationMemory.keyOf(deep)).toBeNull();
    expect(RotationMemory.keyOf([[[[1]]]])).not.toBeNull();
  });
});

describe("RotationMemory.getRestrictionId: one number for each set of restriction times", () => {
  test("the same key, the same number; another key, another", () => {
    const first: number = RotationMemory.getRestrictionId("a");

    expect(RotationMemory.getRestrictionId("a")).toBe(first);
    expect(RotationMemory.getRestrictionId("b")).not.toBe(first);
  });

  test("a number is never handed out twice, even for restriction times forgotten and met again", () => {
    const first: number = RotationMemory.getRestrictionId("first");
    const handedOut: Set<number> = new Set<number>([first]);

    for (let index: number = 0; index < MAX_REMEMBERED_RESTRICTIONS; index++) {
      handedOut.add(RotationMemory.getRestrictionId(`other-${index}`));
    }

    expect(RotationMemory.getSizes().restrictions).toBe(
      MAX_REMEMBERED_RESTRICTIONS,
    );

    // "first" was the least recently used: forgotten, so a new number.
    const again: number = RotationMemory.getRestrictionId("first");

    expect(handedOut.has(again)).toBe(false);
  });

  test("the restriction times used most recently are the last forgotten", () => {
    const kept: number = RotationMemory.getRestrictionId("kept");

    for (
      let index: number = 0;
      index < MAX_REMEMBERED_RESTRICTIONS + 5;
      index++
    ) {
      RotationMemory.getRestrictionId("kept");
      RotationMemory.getRestrictionId(`other-${index}`);
    }

    expect(RotationMemory.getRestrictionId("kept")).toBe(kept);
  });

  test("clear forgets them, and their numbers are not handed out again", () => {
    const first: number = RotationMemory.getRestrictionId("a");

    RotationMemory.clear();

    expect(RotationMemory.getRestrictionId("a")).not.toBe(first);
  });
});

describe("RotationMemory checkpoints: where a layer's walk had got to", () => {
  test("the latest one the walk passes through, as a copy", () => {
    RotationMemory.rememberCheckpoint("layer", checkpoint(10));
    RotationMemory.rememberCheckpoint("layer", checkpoint(30));
    RotationMemory.rememberCheckpoint("layer", checkpoint(20));

    const found: RotationCheckpoint | null = RotationMemory.findCheckpoint(
      "layer",
      (candidate: RotationCheckpoint): boolean => {
        return candidate.iterations <= 25;
      },
    );

    expect(found).toEqual(checkpoint(20));

    // Changing what was handed back changes nothing remembered.
    found!.currentUserIndex = 99;

    expect(RotationMemory.findCheckpoint("layer", always)).toEqual(
      checkpoint(30),
    );
  });

  test("none when the walk passes through none, or the layer is unknown", () => {
    RotationMemory.rememberCheckpoint("layer", checkpoint(10));

    expect(
      RotationMemory.findCheckpoint("layer", (): boolean => {
        return false;
      }),
    ).toBeNull();
    expect(RotationMemory.findCheckpoint("another layer", always)).toBeNull();
  });

  test("one layer's checkpoints are never another's", () => {
    RotationMemory.rememberCheckpoint("layer a", checkpoint(10));

    expect(RotationMemory.findCheckpoint("layer b", always)).toBeNull();
    expect(RotationMemory.findCheckpoint("layer a", always)).toEqual(
      checkpoint(10),
    );
  });

  test("the same turn is remembered once", () => {
    RotationMemory.rememberCheckpoint("layer", checkpoint(10));
    RotationMemory.rememberCheckpoint("layer", checkpoint(10));

    expect(RotationMemory.getSizes().checkpoints).toBe(1);
  });

  test("a state holding anything but finite numbers is not remembered", () => {
    const broken: Array<RotationCheckpoint> = [
      checkpoint(0),
      checkpoint(-1),
      checkpoint(1.5),
      checkpoint(5, { simulatedTime: Number.NaN }),
      checkpoint(5, { simulatedHandOff: Number.POSITIVE_INFINITY }),
      checkpoint(5, { latestPassedStart: Number.NaN }),
      checkpoint(5, { latestPassedHandOff: Number.NEGATIVE_INFINITY }),
      checkpoint(5, { currentUserIndex: Number.NaN }),
    ];

    for (const state of broken) {
      RotationMemory.rememberCheckpoint("layer", state);
    }

    expect(RotationMemory.getSizes().checkpoints).toBe(0);
    expect(RotationMemory.findCheckpoint("layer", always)).toBeNull();
  });

  test(`at most ${MAX_CHECKPOINTS_PER_ROTATION} of a layer, the least recently used forgotten first`, () => {
    RotationMemory.rememberCheckpoint("layer", checkpoint(1));

    for (
      let iterations: number = 2;
      iterations <= MAX_CHECKPOINTS_PER_ROTATION + 4;
      iterations++
    ) {
      // The first one is used before each new one is remembered.
      expect(
        RotationMemory.findCheckpoint(
          "layer",
          (candidate: RotationCheckpoint): boolean => {
            return candidate.iterations === 1;
          },
        ),
      ).toEqual(checkpoint(1));

      RotationMemory.rememberCheckpoint("layer", checkpoint(iterations));
    }

    expect(RotationMemory.getSizes().checkpoints).toBe(
      MAX_CHECKPOINTS_PER_ROTATION,
    );

    // Kept, as it was used last; the oldest of the others went.
    expect(
      RotationMemory.findCheckpoint(
        "layer",
        (candidate: RotationCheckpoint): boolean => {
          return candidate.iterations === 1;
        },
      ),
    ).toEqual(checkpoint(1));
    expect(
      RotationMemory.findCheckpoint(
        "layer",
        (candidate: RotationCheckpoint): boolean => {
          return candidate.iterations === 2;
        },
      ),
    ).toBeNull();
    expect(RotationMemory.findCheckpoint("layer", always)).toEqual(
      checkpoint(MAX_CHECKPOINTS_PER_ROTATION + 4),
    );
  });

  test(`at most ${MAX_REMEMBERED_ROTATIONS} layers, the least recently used forgotten first`, () => {
    RotationMemory.rememberCheckpoint("kept", checkpoint(1));
    RotationMemory.rememberCheckpoint("forgotten", checkpoint(1));

    for (let index: number = 0; index < MAX_REMEMBERED_ROTATIONS; index++) {
      if (index % 100 === 0) {
        RotationMemory.findCheckpoint("kept", always);
      }

      RotationMemory.rememberCheckpoint(`layer-${index}`, checkpoint(1));
    }

    expect(RotationMemory.getSizes().rotations).toBe(MAX_REMEMBERED_ROTATIONS);
    expect(RotationMemory.findCheckpoint("kept", always)).toEqual(
      checkpoint(1),
    );
    expect(RotationMemory.findCheckpoint("forgotten", always)).toBeNull();
  });
});

describe("RotationMemory cuts: what restriction times leave of a turn", () => {
  const start: number = Date.UTC(2026, 0, 5, 9);
  const end: number = Date.UTC(2026, 0, 6, 9);

  const cut: Array<StartAndEndTime> = [
    {
      startTime: new Date(Date.UTC(2026, 0, 5, 9)),
      endTime: new Date(Date.UTC(2026, 0, 5, 17)),
    },
    {
      startTime: new Date(Date.UTC(2026, 0, 6, 8)),
      endTime: new Date(Date.UTC(2026, 0, 6, 9)),
    },
  ];

  test("handed back as new dates of the same times", () => {
    RotationMemory.rememberCut(1, start, end, cut);

    const first: Array<StartAndEndTime> | null = RotationMemory.getCut(
      1,
      start,
      end,
    );

    expect(first).toEqual(cut);
    expect(first![0]!.startTime).not.toBe(cut[0]!.startTime);

    // What a caller does with what it was handed changes nothing remembered.
    first![0]!.startTime.setTime(0);
    first!.pop();

    expect(RotationMemory.getCut(1, start, end)).toEqual(cut);

    // Nor does what is done to the dates it was given.
    cut[0]!.startTime.setTime(0);

    expect(RotationMemory.getCut(1, start, end)![0]!.startTime.getTime()).toBe(
      Date.UTC(2026, 0, 5, 9),
    );

    cut[0]!.startTime.setTime(Date.UTC(2026, 0, 5, 9));
  });

  test("a turn the restriction times leave nothing of is remembered as nothing", () => {
    expect(RotationMemory.getCut(1, start, end)).toBeNull();

    RotationMemory.rememberCut(1, start, end, []);

    expect(RotationMemory.getCut(1, start, end)).toEqual([]);
  });

  test("found by the restriction times' number and the turn's exact start and end", () => {
    RotationMemory.rememberCut(1, start, end, cut);

    expect(RotationMemory.getCut(2, start, end)).toBeNull();
    expect(RotationMemory.getCut(1, start + 1, end)).toBeNull();
    expect(RotationMemory.getCut(1, start, end - 1)).toBeNull();
  });

  test("a cut holding anything but dates is not remembered", () => {
    RotationMemory.rememberCut(1, start, end, [
      {
        startTime: "2026-01-05T09:00:00.000Z" as unknown as Date,
        endTime: new Date(Date.UTC(2026, 0, 5, 17)),
      },
    ]);

    expect(RotationMemory.getCut(1, start, end)).toBeNull();
  });

  test("the cut of a turn that is no instants is not remembered", () => {
    RotationMemory.rememberCut(1, Number.NaN, end, cut);
    RotationMemory.rememberCut(1, start, Number.POSITIVE_INFINITY, cut);

    expect(RotationMemory.getSizes().cuts).toBe(0);
    expect(RotationMemory.getCut(1, Number.NaN, end)).toBeNull();
    expect(
      RotationMemory.getCut(1, start, Number.POSITIVE_INFINITY),
    ).toBeNull();
  });

  test(`at most ${MAX_REMEMBERED_CUTS}, the least recently used forgotten first`, () => {
    RotationMemory.rememberCut(1, start, end, cut);
    RotationMemory.rememberCut(1, start, end + 1, cut);

    for (let index: number = 0; index < MAX_REMEMBERED_CUTS; index++) {
      if (index % 1000 === 0) {
        RotationMemory.getCut(1, start, end);
      }

      RotationMemory.rememberCut(2, index, index + 1, []);
    }

    expect(RotationMemory.getSizes().cuts).toBe(MAX_REMEMBERED_CUTS);
    expect(RotationMemory.getCut(1, start, end)).toEqual(cut);
    expect(RotationMemory.getCut(1, start, end + 1)).toBeNull();
  });
});

describe("RotationMemory: on, off and cleared", () => {
  test("on unless turned off; turning it off and on again keeps what it remembered", () => {
    expect(RotationMemory.isEnabled()).toBe(true);

    RotationMemory.rememberCheckpoint("layer", checkpoint(3));
    RotationMemory.setEnabled(false);

    expect(RotationMemory.isEnabled()).toBe(false);

    RotationMemory.setEnabled(true);

    expect(RotationMemory.findCheckpoint("layer", always)).toEqual(
      checkpoint(3),
    );
  });

  test("clear forgets everything", () => {
    RotationMemory.rememberCheckpoint("layer", checkpoint(3));
    RotationMemory.rememberCut(1, 0, 1, []);
    RotationMemory.getRestrictionId("a");

    RotationMemory.clear();

    expect(RotationMemory.getSizes()).toEqual({
      rotations: 0,
      checkpoints: 0,
      cuts: 0,
      restrictions: 0,
    });
  });
});

describe("RotationMemory.getClockKey: the clock the process reckons by", () => {
  test("names the process's zone", () => {
    const zone: string = Intl.DateTimeFormat().resolvedOptions().timeZone;

    expect(RotationMemory.getClockKey()).toContain(zone);
    expect(RotationMemory.getClockKey()).toBe(RotationMemory.getClockKey());
  });

  test("changes with moment's default zone", () => {
    const before: string | null = RotationMemory.getClockKey();

    setMomentDefaultZone("Pacific/Chatham");

    const inChatham: string | null = RotationMemory.getClockKey();

    expect(inChatham).not.toBe(before);
    expect(inChatham).toContain("Pacific/Chatham");

    resetMomentDefaultZone();

    expect(RotationMemory.getClockKey()).toBe(before);
  });

  test("changes with moment's locale and the day its weeks start on", () => {
    const before: string | null = RotationMemory.getClockKey();
    const locale: string = moment.locale();

    try {
      moment.defineLocale("x-rotation-memory", {
        parentLocale: locale,
        week: { dow: 0, doy: 6 },
      });
      moment.locale("x-rotation-memory");

      expect(RotationMemory.getClockKey()).not.toBe(before);
    } finally {
      moment.locale(locale);
      moment.defineLocale("x-rotation-memory", null);
    }

    expect(RotationMemory.getClockKey()).toBe(before);
  });

  test("changes with the zones' rules moment reckons by", () => {
    const before: string | null = RotationMemory.getClockKey();
    const zones: { dataVersion: string } = moment.tz as unknown as {
      dataVersion: string;
    };
    const version: string = zones.dataVersion;

    expect(before).toContain(version);

    try {
      zones.dataVersion = `${version}-other`;

      expect(RotationMemory.getClockKey()).not.toBe(before);
    } finally {
      zones.dataVersion = version;
    }

    expect(RotationMemory.getClockKey()).toBe(before);
  });

  test("none when the process's zone cannot be read: nothing is remembered then", () => {
    jest.spyOn(Intl, "DateTimeFormat").mockImplementation((() => {
      throw new Error("no time zone data");
    }) as never);

    expect(RotationMemory.getClockKey()).toBeNull();
  });
});
