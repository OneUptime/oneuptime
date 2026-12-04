import { describe, expect, test } from "@jest/globals";
import { SeededRandom, seededRandom } from "Common/Tests/Helpers/SeededRandom";
import { JSONObject } from "Common/Types/JSON";
import ProbeIngestScreenshots, {
  ScreenshotsPutBack,
  ScreenshotsTakenOut,
  StagedScreenshotsOfRun,
} from "../../FeatureSet/Telemetry/Utils/ProbeIngestScreenshots";

/*
 * A Synthetic monitor check's screenshots out of its queued job and back
 * (#12681): taken out as the image bytes they are, put back as the very
 * text the probe sent, in their order and under their names. Text that
 * would not come back the same stays in the job, with the rest of its
 * run's screenshots. A body that is gone, or not what the job says, puts
 * nothing back, and each run says it left its screenshots out.
 */

const random: SeededRandom = seededRandom(12681);

// An image of so many bytes: a PNG's signature, then bytes no codec shrinks.
const image: (bytes: number) => Buffer = (bytes: number): Buffer => {
  const signature: Buffer = Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]);
  const buffer: Buffer = Buffer.alloc(Math.max(bytes, signature.length));

  signature.copy(buffer, 0);

  for (let at: number = signature.length; at < buffer.length; at++) {
    buffer[at] = random(256);
  }

  return buffer;
};

// A screenshot as a probe sends it: base64 text.
const screenshot: (bytes: number) => string = (bytes: number): string => {
  return image(bytes).toString("base64");
};

// A Synthetic monitor's check as it comes off the wire.
const syntheticCheck: (runs: Array<JSONObject>) => JSONObject = (
  runs: Array<JSONObject>,
): JSONObject => {
  return {
    monitorId: {
      _type: "ObjectID",
      value: "6a1d2f9e-0c3b-4e7a-9b8d-1f2e3d4c5b6a",
    },
    probeId: {
      _type: "ObjectID",
      value: "0e9d8c7b-6a5f-4e3d-8c2b-1a0f9e8d7c6b",
    },
    isOnline: true,
    monitoredAt: { _type: "DateTime", value: "2026-12-04T02:00:00.000Z" },
    syntheticMonitorResponse: runs,
  };
};

const run: (data: {
  browser: string;
  size: string;
  screenshots?: JSONObject | undefined;
}) => JSONObject = (data: {
  browser: string;
  size: string;
  screenshots?: JSONObject | undefined;
}): JSONObject => {
  return {
    browserType: data.browser,
    screenSizeType: data.size,
    logMessages: ["Opened the page", "Signed in"],
    result: { status: "ok" },
    executionTimeInMS: 1834,
    ...(data.screenshots !== undefined
      ? { screenshots: data.screenshots }
      : {}),
  };
};

// Every base64 text in a value, wherever it is.
const textOf: (value: unknown) => string = (value: unknown): string => {
  return JSON.stringify(value);
};

const takeOut: (
  checks: Array<JSONObject | undefined>,
) => ScreenshotsTakenOut = (
  checks: Array<JSONObject | undefined>,
): ScreenshotsTakenOut => {
  const takenOut: ScreenshotsTakenOut | null =
    ProbeIngestScreenshots.takeOut(checks);

  expect(takenOut).not.toBeNull();

  return takenOut!;
};

describe("a check's screenshots come out of its job as their bytes", () => {
  test("the check keeps everything but its screenshots, and the body holds their images, one after another", () => {
    const login: string = screenshot(40_000);
    const cart: string = screenshot(25_000);
    const mobileLogin: string = screenshot(9_000);
    const check: JSONObject = syntheticCheck([
      run({
        browser: "Chromium",
        size: "Desktop",
        screenshots: { login: login, cart: cart },
      }),
      run({
        browser: "Chromium",
        size: "Mobile",
        screenshots: { login: mobileLogin },
      }),
    ]);

    const takenOut: ScreenshotsTakenOut = takeOut([check]);
    const runs: Array<JSONObject> = takenOut.checks[0]![
      "syntheticMonitorResponse"
    ] as Array<JSONObject>;

    for (const text of [login, cart, mobileLogin]) {
      expect(textOf(takenOut.checks)).not.toContain(text);
    }

    expect(runs[0]).not.toHaveProperty("screenshots");
    expect(runs[1]).not.toHaveProperty("screenshots");
    expect(runs[0]!["logMessages"]).toEqual(["Opened the page", "Signed in"]);
    expect(takenOut.checks[0]!["isOnline"]).toBe(true);

    expect(takenOut.runs).toEqual([
      {
        check: 0,
        run: 0,
        screenshots: [
          { name: "login", bytes: 40_000 },
          { name: "cart", bytes: 25_000 },
        ],
      },
      { check: 0, run: 1, screenshots: [{ name: "login", bytes: 9_000 }] },
    ]);

    expect(
      takenOut.body.equals(
        Buffer.concat([
          Buffer.from(login, "base64"),
          Buffer.from(cart, "base64"),
          Buffer.from(mobileLogin, "base64"),
        ]),
      ),
    ).toBe(true);
  });

  test("the body is the images' bytes: a quarter smaller than the text the probe sent", () => {
    const texts: Array<string> = [screenshot(300_000), screenshot(120_001)];
    const takenOut: ScreenshotsTakenOut = takeOut([
      syntheticCheck([
        run({
          browser: "Firefox",
          size: "Desktop",
          screenshots: { home: texts[0]!, search: texts[1]! },
        }),
      ]),
    ]);

    const textBytes: number = texts[0]!.length + texts[1]!.length;

    expect(takenOut.body.length).toBe(420_001);
    expect(takenOut.body.length).toBeLessThanOrEqual(textBytes * 0.75);
  });

  test("the checks given are left as they were, and what did not change is not copied", () => {
    const login: string = screenshot(2_000);
    const plain: JSONObject = run({ browser: "Chromium", size: "Tablet" });
    const check: JSONObject = syntheticCheck([
      run({ browser: "Chromium", size: "Desktop", screenshots: { login } }),
      plain,
    ]);
    const before: string = JSON.stringify(check);

    const takenOut: ScreenshotsTakenOut = takeOut([check]);

    expect(JSON.stringify(check)).toBe(before);
    expect(takenOut.checks[0]).not.toBe(check);
    expect(
      (takenOut.checks[0]!["syntheticMonitorResponse"] as Array<JSONObject>)[1],
    ).toBe(plain);
    expect(takenOut.checks[0]!["monitorId"]).toBe(check["monitorId"]);
  });

  test("a batch: each check's runs are taken out of their own check, and checks without screenshots are the same objects", () => {
    const first: string = screenshot(1_500);
    const second: string = screenshot(2_500);
    const httpCheck: JSONObject = {
      monitorId: {
        _type: "ObjectID",
        value: "1f2e3d4c-5b6a-4978-8695-a4b3c2d1e0f9",
      },
      responseCode: 200,
      responseBody: "screenshots",
    };
    const checks: Array<JSONObject> = [
      syntheticCheck([
        run({
          browser: "Chromium",
          size: "Desktop",
          screenshots: { a: first },
        }),
      ]),
      httpCheck,
      syntheticCheck([
        run({ browser: "Webkit", size: "Mobile", screenshots: { b: second } }),
      ]),
    ];

    const takenOut: ScreenshotsTakenOut = takeOut(checks);

    expect(takenOut.checks[1]).toBe(httpCheck);
    expect(
      takenOut.runs.map((staged: StagedScreenshotsOfRun) => {
        return [staged.check, staged.run];
      }),
    ).toEqual([
      [0, 0],
      [2, 0],
    ]);
    expect(takenOut.body.length).toBe(4_000);
  });

  test("checks with no screenshot to take out: nothing is", () => {
    expect(ProbeIngestScreenshots.takeOut([])).toBeNull();
    expect(
      ProbeIngestScreenshots.takeOut([
        undefined,
        { responseCode: 200 },
        syntheticCheck([]),
        syntheticCheck([
          run({ browser: "Chromium", size: "Desktop" }),
          run({ browser: "Chromium", size: "Mobile", screenshots: {} }),
          // Not one byte to keep out of the job.
          run({
            browser: "Chromium",
            size: "Tablet",
            screenshots: { blank: "" },
          }),
        ]),
        { syntheticMonitorResponse: "not runs" },
        { syntheticMonitorResponse: [null, 7, "run", ["run"]] },
      ] as Array<JSONObject | undefined>),
    ).toBeNull();
  });

  test.each([
    [
      "missing its padding",
      (text: string): string => {
        return text.replace(/[=]+$/, "");
      },
    ],
    [
      "in base64url's alphabet",
      (text: string): string => {
        return text.replace(/\+/g, "-").replace(/\//g, "_");
      },
    ],
    [
      "broken into lines",
      (text: string): string => {
        return `${text.slice(0, 76)}\n${text.slice(76)}`;
      },
    ],
    [
      "carrying bits after its last byte",
      (text: string): string => {
        /*
         * The character before "==" holds the last byte's two low bits and
         * four that must be 0: "B" sets one of those, which Node drops.
         */
        return `${text.slice(0, -3)}B==`;
      },
    ],
    [
      "not base64 at all",
      (): string => {
        return "not an image, just words";
      },
    ],
  ])(
    "a screenshot whose text is %s stays in the job, and so does the rest of its run",
    (_name: string, change: (text: string) => string) => {
      const odd: string = change(screenshot(1_000));
      const fine: string = screenshot(1_200);
      const other: string = screenshot(1_300);
      const check: JSONObject = syntheticCheck([
        run({
          browser: "Chromium",
          size: "Desktop",
          screenshots: { odd: odd, fine: fine },
        }),
        run({ browser: "Chromium", size: "Mobile", screenshots: { other } }),
      ]);

      const takenOut: ScreenshotsTakenOut = takeOut([check]);
      const runs: Array<JSONObject> = takenOut.checks[0]![
        "syntheticMonitorResponse"
      ] as Array<JSONObject>;

      expect(runs[0]!["screenshots"]).toEqual({ odd: odd, fine: fine });
      expect(runs[1]).not.toHaveProperty("screenshots");
      expect(takenOut.runs).toEqual([
        { check: 0, run: 1, screenshots: [{ name: "other", bytes: 1_300 }] },
      ]);
      expect(takenOut.body.equals(Buffer.from(other, "base64"))).toBe(true);
    },
  );

  test("a run with a screenshot that is not text keeps all of its screenshots", () => {
    const check: JSONObject = syntheticCheck([
      run({
        browser: "Chromium",
        size: "Desktop",
        screenshots: { login: screenshot(500), broken: { bytes: 12 } },
      }),
    ]);

    expect(ProbeIngestScreenshots.takeOut([check])).toBeNull();
  });
});

describe("the screenshots go back as the text the probe sent", () => {
  const roundTrip: (
    checks: Array<JSONObject | undefined>,
  ) => ScreenshotsPutBack = (
    checks: Array<JSONObject | undefined>,
  ): ScreenshotsPutBack => {
    const takenOut: ScreenshotsTakenOut = takeOut(checks);

    // As the job and its body come back from Valkey: JSON, and bytes.
    const queued: {
      checks: Array<JSONObject | undefined>;
      runs: Array<StagedScreenshotsOfRun>;
    } = JSON.parse(
      JSON.stringify({ checks: takenOut.checks, runs: takenOut.runs }),
    );

    return ProbeIngestScreenshots.putBack({
      checks: queued.checks,
      runs: queued.runs,
      body: Buffer.from(takenOut.body),
    });
  };

  test("every check comes back as the probe sent it, character for character", () => {
    const checks: Array<JSONObject> = [
      syntheticCheck([
        run({
          browser: "Chromium",
          size: "Desktop",
          screenshots: {
            login: screenshot(31_337),
            cart: screenshot(1),
            empty: "",
            "timed-out-page": screenshot(4_096),
          },
        }),
        run({ browser: "Chromium", size: "Mobile" }),
        run({
          browser: "Firefox",
          size: "Tablet",
          screenshots: { login: screenshot(77) },
        }),
      ]),
      { responseCode: 503, responseBody: "down" },
      syntheticCheck([
        run({
          browser: "Webkit",
          size: "Desktop",
          screenshots: { checkout: screenshot(65_536) },
        }),
      ]),
    ];

    const putBack: ScreenshotsPutBack = roundTrip(checks);

    expect(putBack.isComplete).toBe(true);
    expect(JSON.stringify(putBack.checks)).toBe(JSON.stringify(checks));
  });

  test('screenshots keep their order, and a name the script chose is a name, "__proto__" too', () => {
    const names: Array<string> = [
      "z-last",
      "__proto__",
      "constructor",
      "1",
      "a",
    ];
    const screenshots: JSONObject = {};

    for (const name of names) {
      Object.defineProperty(screenshots, name, {
        value: screenshot(100 + name.length),
        enumerable: true,
        writable: true,
        configurable: true,
      });
    }

    // As the probe's JSON reaches OneUptime.
    const check: JSONObject = JSON.parse(
      JSON.stringify(
        syntheticCheck([
          run({ browser: "Chromium", size: "Desktop", screenshots }),
        ]),
      ),
    );
    const sent: JSONObject = (
      check["syntheticMonitorResponse"] as Array<JSONObject>
    )[0]!["screenshots"] as JSONObject;

    const putBack: ScreenshotsPutBack = roundTrip([check]);
    const back: JSONObject = (
      putBack.checks[0]!["syntheticMonitorResponse"] as Array<JSONObject>
    )[0]!["screenshots"] as JSONObject;

    expect(Object.keys(back)).toEqual(Object.keys(sent));
    expect(Object.getPrototypeOf(back)).toBe(Object.prototype);
    expect(Object.prototype.hasOwnProperty.call(back, "__proto__")).toBe(true);
    expect(back["__proto__"]).toBe(sent["__proto__"]);
    expect(JSON.stringify(back)).toBe(JSON.stringify(sent));
  });

  test("the checks given back are not changed", () => {
    const takenOut: ScreenshotsTakenOut = takeOut([
      syntheticCheck([
        run({
          browser: "Chromium",
          size: "Desktop",
          screenshots: { a: screenshot(10) },
        }),
      ]),
    ]);
    const before: string = JSON.stringify(takenOut.checks);

    ProbeIngestScreenshots.putBack({
      checks: takenOut.checks,
      runs: takenOut.runs,
      body: takenOut.body,
    });

    expect(JSON.stringify(takenOut.checks)).toBe(before);
  });
});

describe("a body that is gone, or not what the job says", () => {
  const staged: () => ScreenshotsTakenOut = (): ScreenshotsTakenOut => {
    return takeOut([
      syntheticCheck([
        run({
          browser: "Chromium",
          size: "Desktop",
          screenshots: { login: screenshot(800), cart: screenshot(600) },
        }),
        run({
          browser: "Chromium",
          size: "Mobile",
          screenshots: { login: screenshot(300) },
        }),
      ]),
    ]);
  };

  const omitted: (putBack: ScreenshotsPutBack) => Array<JSONObject> = (
    putBack: ScreenshotsPutBack,
  ): Array<JSONObject> => {
    return putBack.checks[0]!["syntheticMonitorResponse"] as Array<JSONObject>;
  };

  test("gone: the check is read without its screenshots, and each run says it left them out", () => {
    const takenOut: ScreenshotsTakenOut = staged();
    const putBack: ScreenshotsPutBack = ProbeIngestScreenshots.putBack({
      checks: takenOut.checks,
      runs: takenOut.runs,
      body: null,
    });

    expect(putBack.isComplete).toBe(false);

    for (const backRun of omitted(putBack)) {
      expect(backRun).not.toHaveProperty("screenshots");
      expect(backRun["areScreenshotsOmitted"]).toBe(true);
      expect(backRun["logMessages"]).toEqual(["Opened the page", "Signed in"]);
    }
  });

  test.each([
    [
      "a byte short",
      (body: Buffer): Buffer => {
        return body.subarray(0, body.length - 1);
      },
    ],
    [
      "a byte long",
      (body: Buffer): Buffer => {
        return Buffer.concat([body, Buffer.from([0])]);
      },
    ],
  ])(
    "%s: no screenshot is put back, rather than one cut or shifted",
    (_name: string, change: (body: Buffer) => Buffer) => {
      const takenOut: ScreenshotsTakenOut = staged();
      const putBack: ScreenshotsPutBack = ProbeIngestScreenshots.putBack({
        checks: takenOut.checks,
        runs: takenOut.runs,
        body: change(takenOut.body),
      });

      expect(putBack.isComplete).toBe(false);

      for (const backRun of omitted(putBack)) {
        expect(backRun).not.toHaveProperty("screenshots");
        expect(backRun["areScreenshotsOmitted"]).toBe(true);
      }
    },
  );

  test("runs a job places where its checks have none: nothing is put back, and the check is still read", () => {
    const takenOut: ScreenshotsTakenOut = staged();
    const putBack: ScreenshotsPutBack = ProbeIngestScreenshots.putBack({
      checks: takenOut.checks,
      runs: [
        ...takenOut.runs,
        { check: 4, run: 0, screenshots: [{ name: "x", bytes: 0 }] },
        { check: 0, run: -1, screenshots: [] } as StagedScreenshotsOfRun,
      ],
      body: takenOut.body,
    });

    expect(putBack.isComplete).toBe(false);
    expect(putBack.checks).toHaveLength(1);

    for (const backRun of omitted(putBack)) {
      expect(backRun["areScreenshotsOmitted"]).toBe(true);
    }
  });
});
