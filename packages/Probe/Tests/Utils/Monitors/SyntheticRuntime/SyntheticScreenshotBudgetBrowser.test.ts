// Set required env vars before importing modules that pull in Config.ts.
process.env["ONEUPTIME_URL"] = "https://oneuptime.example.test";
process.env["PROBE_KEY"] = "test-probe-key";
delete process.env["PROBE_SYNTHETIC_MONITOR_MAX_SCREENSHOT_BYTES_PER_CHECK"];

import { PROBE_SYNTHETIC_MONITOR_MAX_SCREENSHOT_BYTES_PER_CHECK } from "../../../../Config";
import SyntheticMonitor from "../../../../Utils/Monitors/MonitorTypes/SyntheticMonitor";
import BrowserType from "Common/Types/Monitor/SyntheticMonitors/BrowserType";
import ScreenSizeType from "Common/Types/Monitor/SyntheticMonitors/ScreenSizeType";
import SyntheticMonitorResponse from "Common/Types/Monitor/SyntheticMonitors/SyntheticMonitorResponse";
import { describe, expect, jest, test } from "@jest/globals";

/*
 * A CHECK THAT TAKES MORE SCREENSHOTS THAN ONEUPTIME TAKES, IN REAL
 * BROWSERS (#12310).
 *
 * The probe's own code from SyntheticMonitor down, in Chromium and Firefox
 * at all three screen sizes: six runs, each taking a screenshot of 320x480
 * pixels of noise (about 460 KB, as PNG compresses none of it) and keeping
 * it under 20 names. That is 9 MB a run and 55 MB a check, 74 MB as the
 * base64 the result carries: more than the 50 MiB OneUptime takes from a
 * probe, so the whole check used to be refused, and lost. Now the check
 * keeps 8 MiB of them, shared among its runs, each run keeping its latest.
 */

jest.setTimeout(600_000);

const MIB: number = 1024 * 1024;
const NAMES: number = 20;

const SCRIPT: string = `
  await page.setContent('<canvas id="noise" width="320" height="480"></canvas>');
  await page.evaluate(() => {
    const canvas = document.getElementById("noise");
    const context = canvas.getContext("2d");
    const image = context.createImageData(320, 480);
    // Noise, which no image format compresses: a screenshot as large as its pixels.
    const bytes = new Uint8Array(image.data.length);
    for (let offset = 0; offset < bytes.length; offset += 65536) {
      crypto.getRandomValues(bytes.subarray(offset, offset + 65536));
    }
    for (let index = 0; index < bytes.length; index++) {
      image.data[index] = index % 4 === 3 ? 255 : bytes[index];
    }
    context.putImageData(image, 0, 0);
  });
  const shot = await page.screenshot({
    clip: { x: 0, y: 0, width: 320, height: 480 },
  });
  for (let index = 1; index <= ${NAMES}; index++) {
    screenshots["shot-" + index] = shot;
  }
  return { data: "done" };
`;

function bytesOf(response: SyntheticMonitorResponse): Array<number> {
  return Object.values(response.screenshots || {}).map(
    (screenshot: string): number => {
      return Buffer.from(screenshot, "base64").byteLength;
    },
  );
}

function sum(values: Array<number>): number {
  return values.reduce((total: number, value: number): number => {
    return total + value;
  }, 0);
}

describe("a synthetic check's screenshots in real browsers", () => {
  test("keeps 8 MiB of the 55 MB a 2x3 check took, each run its latest, and the result fits what OneUptime takes", async () => {
    expect(PROBE_SYNTHETIC_MONITOR_MAX_SCREENSHOT_BYTES_PER_CHECK).toBe(
      8 * MIB,
    );

    const responses: Array<SyntheticMonitorResponse> =
      (await SyntheticMonitor.execute({
        script: SCRIPT,
        browserTypes: [BrowserType.Chromium, BrowserType.Firefox],
        screenSizeTypes: [
          ScreenSizeType.Desktop,
          ScreenSizeType.Mobile,
          ScreenSizeType.Tablet,
        ],
      })) || [];

    expect(
      responses.map((response: SyntheticMonitorResponse): unknown => {
        return [
          response.browserType,
          response.screenSizeType,
          response.scriptError,
        ];
      }),
    ).toEqual([
      [BrowserType.Chromium, ScreenSizeType.Desktop, undefined],
      [BrowserType.Chromium, ScreenSizeType.Mobile, undefined],
      [BrowserType.Chromium, ScreenSizeType.Tablet, undefined],
      [BrowserType.Firefox, ScreenSizeType.Desktop, undefined],
      [BrowserType.Firefox, ScreenSizeType.Mobile, undefined],
      [BrowserType.Firefox, ScreenSizeType.Tablet, undefined],
    ]);

    // What the script took: one screenshot, under every name, in each run.
    const shotBytes: number = Math.max(...responses.flatMap(bytesOf));
    expect(shotBytes).toBeGreaterThan(400_000);
    const taken: number = shotBytes * NAMES * responses.length;
    expect(Math.ceil(taken / 3) * 4).toBeGreaterThan(50 * MIB);

    const kept: Array<number> = responses.flatMap(bytesOf);
    expect(sum(kept)).toBeLessThanOrEqual(8 * MIB);

    for (const response of responses) {
      const names: Array<string> = Object.keys(response.screenshots || {});
      // Every run kept some, and the ones it kept are its latest.
      expect(names.length).toBeGreaterThanOrEqual(1);
      expect(names.length).toBeLessThan(NAMES);
      expect(names).toEqual(
        Array.from({ length: names.length }, (_: unknown, index: number) => {
          return `shot-${NAMES - names.length + 1 + index}`;
        }),
      );
      // And its log names the ones it left out, the first of them first.
      expect(
        response.logMessages.find((message: string): boolean => {
          return message.startsWith('Screenshot(s) not kept: "shot-1", ');
        }),
      ).toBeDefined();
    }

    // The check's result, as the probe sends it: well within 50 MiB.
    const sent: number = Buffer.byteLength(JSON.stringify(responses), "utf8");
    expect(sent).toBeLessThan(Math.ceil((8 * MIB) / 3) * 4 + MIB);
  });
});
