import { describe, expect, test } from "@jest/globals";
import { readFileSync } from "node:fs";
import path from "node:path";
import { inflateSync } from "node:zlib";

/*
 * Critical alerts on iOS require Apple's critical-alerts entitlement, granted
 * per Apple team by application. A provisioning profile cannot carry an
 * entitlement the team has not been granted, and a build that declares one it
 * cannot carry FAILS TO SIGN.
 *
 * So the entitlement is opt-in via an environment variable rather than
 * committed into app.json. That is not a stylistic choice: committing it would
 * break the iOS build for this repo's release pipeline, every fork, and every
 * self-hoster on the day it merged, months before Apple answered anybody's
 * request.
 *
 * These tests pin both halves - that it is OFF by default, and that it is
 * actually applied when switched on - because either half silently wrong
 * produces a confusing failure a long way from here.
 *
 * Apple has since granted the entitlement to the team that publishes the
 * official OneUptime On-Call app, so eas.json's production profile switches it
 * on for store builds. That is pinned too: a store build without it signs,
 * uploads and passes review just fine, and iOS then quietly declines every
 * critical page it is sent.
 */

/* eslint-disable @typescript-eslint/no-var-requires, @typescript-eslint/no-require-imports */
const appConfig: {
  IOS_CRITICAL_ALERTS_ENTITLEMENT: string;
  isCriticalAlertsEntitlementEnabled: (env: unknown) => boolean;
  withCriticalAlertsEntitlement: (
    config: Record<string, unknown>,
    env: unknown,
  ) => Record<string, unknown>;
  isDeGoogledAndroidEnabled: (env: unknown) => boolean;
  withAndroidDeGoogledVariant: (
    config: Record<string, unknown>,
    env: unknown,
  ) => Record<string, unknown>;
} = require("../../app.config.js");

const ENTITLEMENT: string = appConfig.IOS_CRITICAL_ALERTS_ENTITLEMENT;

interface SplashDefinition {
  backgroundColor: string;
  image: string;
  imageWidth?: number;
  ios?: SplashDefinition;
  android?: SplashDefinition;
}

const staticApp: {
  userInterfaceStyle: string;
  ios: { bundleIdentifier: string; icon?: string };
  android: {
    package: string;
    adaptiveIcon: { foregroundImage: string; backgroundColor: string };
  };
  icon: string;
  scheme: string;
  plugins: Array<string | [string, Record<string, unknown>]>;
  extra: { eas: { projectId: string } };
} = require("../../app.json").expo;

function splashPluginOptions(): SplashDefinition {
  const plugin: string | [string, Record<string, unknown>] | undefined =
    staticApp.plugins.find(
      (item: string | [string, Record<string, unknown>]): boolean => {
        return Array.isArray(item) && item[0] === "expo-splash-screen";
      },
    );
  if (!Array.isArray(plugin)) {
    throw new Error("expo-splash-screen plugin is not configured");
  }
  return plugin[1] as unknown as SplashDefinition;
}

function notificationPluginOptions(): Record<string, unknown> {
  const plugin: string | [string, Record<string, unknown>] | undefined =
    staticApp.plugins.find(
      (item: string | [string, Record<string, unknown>]): boolean => {
        return Array.isArray(item) && item[0] === "expo-notifications";
      },
    );
  if (!Array.isArray(plugin)) {
    throw new Error("expo-notifications plugin is not configured");
  }
  return plugin[1];
}

// The size of an 8-bit RGBA picture, and the four bytes of each of its pixels.
function readPicture(png: Buffer): {
  width: number;
  height: number;
  pixels: Array<Buffer>;
} {
  const width: number = png.readUInt32BE(16);
  const height: number = png.readUInt32BE(20);
  expect([png[24], png[25], png[28]]).toEqual([8, 6, 0]);

  const compressed: Array<Buffer> = [];
  for (let at: number = 8; at < png.length; at += png.readUInt32BE(at) + 12) {
    if (png.toString("latin1", at + 4, at + 8) === "IDAT") {
      compressed.push(png.subarray(at + 8, at + 8 + png.readUInt32BE(at)));
    }
  }
  const filtered: Buffer = inflateSync(Buffer.concat(compressed));

  // Each byte is stored as what it adds to its neighbours: left, up, both, or the nearest of three.
  const row: number = width * 4;
  const bytes: Buffer = Buffer.alloc(row * height);
  for (let at: number = 0; at < bytes.length; at++) {
    const x: number = at % row;
    const start: number = Math.floor(at / row) * (row + 1);
    const left: number = x < 4 ? 0 : bytes[at - 4]!;
    const up: number = at < row ? 0 : bytes[at - row]!;
    const corner: number = x < 4 || at < row ? 0 : bytes[at - row - 4]!;
    const nearest: number = [left, up, corner].sort(
      (a: number, b: number): number => {
        const wanted: number = left + up - corner;
        return Math.abs(wanted - a) - Math.abs(wanted - b);
      },
    )[0]!;
    bytes[at] =
      filtered[start + 1 + x]! +
      [0, left, up, Math.floor((left + up) / 2), nearest][filtered[start]!]!;
  }

  return {
    width,
    height,
    pixels: Array.from({ length: width * height }, (_: unknown, at: number) => {
      return bytes.subarray(at * 4, at * 4 + 4);
    }),
  };
}

function baseConfig(): Record<string, unknown> {
  return {
    name: "OneUptime On-Call",
    ios: {
      bundleIdentifier: "com.oneuptime.oncall",
      infoPlist: { UIBackgroundModes: ["remote-notification"] },
    },
  };
}

function iosEntitlements(
  config: Record<string, unknown>,
): Record<string, unknown> | undefined {
  return (config["ios"] as { entitlements?: Record<string, unknown> })
    ?.entitlements;
}

describe("The iOS critical alerts entitlement is off by default", () => {
  test("an empty environment does not enable it", () => {
    expect(appConfig.isCriticalAlertsEntitlementEnabled({})).toBe(false);
  });

  test("an undefined environment does not enable it", () => {
    expect(appConfig.isCriticalAlertsEntitlementEnabled(undefined)).toBe(false);
  });

  test.each([
    ["false", "false"],
    ["an empty string", ""],
    ['"1"', "1"],
    ['"yes"', "yes"],
    ['"TRUE"', "TRUE"],
  ])("%s does not enable it", (_label: string, value: string) => {
    expect(
      appConfig.isCriticalAlertsEntitlementEnabled({
        EXPO_IOS_CRITICAL_ALERTS_ENTITLEMENT: value,
      }),
    ).toBe(false);
  });

  test("the config is returned untouched when it is off", () => {
    const config: Record<string, unknown> = baseConfig();
    const result: Record<string, unknown> =
      appConfig.withCriticalAlertsEntitlement(config, {});

    expect(result).toBe(config);
    expect(iosEntitlements(result)).toBeUndefined();
  });
});

describe("The entitlement is applied when explicitly switched on", () => {
  const env: Record<string, string> = {
    EXPO_IOS_CRITICAL_ALERTS_ENTITLEMENT: "true",
  };

  test('the exact string "true" enables it', () => {
    expect(appConfig.isCriticalAlertsEntitlementEnabled(env)).toBe(true);
  });

  test("the entitlement Apple actually looks for is the one declared", () => {
    expect(ENTITLEMENT).toBe(
      "com.apple.developer.usernotifications.critical-alerts",
    );
  });

  test("it lands under ios.entitlements where prebuild reads it", () => {
    const result: Record<string, unknown> =
      appConfig.withCriticalAlertsEntitlement(baseConfig(), env);

    expect(iosEntitlements(result)?.[ENTITLEMENT]).toBe(true);
  });

  test("the rest of the iOS config survives", () => {
    /*
     * A spread that replaced `ios` wholesale would drop the bundle identifier
     * and the background modes push notifications depend on - a much bigger
     * outage than the feature being added.
     */
    const result: Record<string, unknown> =
      appConfig.withCriticalAlertsEntitlement(baseConfig(), env);

    const ios: { bundleIdentifier?: string; infoPlist?: unknown } = result[
      "ios"
    ] as { bundleIdentifier?: string; infoPlist?: unknown };

    expect(ios.bundleIdentifier).toBe("com.oneuptime.oncall");
    expect(ios.infoPlist).toEqual({
      UIBackgroundModes: ["remote-notification"],
    });
  });

  test("the rest of the app config survives", () => {
    const result: Record<string, unknown> =
      appConfig.withCriticalAlertsEntitlement(baseConfig(), env);

    expect(result["name"]).toBe("OneUptime On-Call");
  });

  test("entitlements a fork already declared are preserved", () => {
    const config: Record<string, unknown> = {
      ios: {
        entitlements: { "com.apple.developer.something-else": true },
      },
    };

    const result: Record<string, unknown> =
      appConfig.withCriticalAlertsEntitlement(config, env);

    expect(iosEntitlements(result)).toEqual({
      "com.apple.developer.something-else": true,
      [ENTITLEMENT]: true,
    });
  });

  test("a config with no ios section at all still works", () => {
    const result: Record<string, unknown> =
      appConfig.withCriticalAlertsEntitlement({ name: "x" }, env);

    expect(iosEntitlements(result)?.[ENTITLEMENT]).toBe(true);
  });

  test("the original config object is not mutated", () => {
    /*
     * Expo hands the same object to more than one plugin. Mutating it makes
     * the resulting config depend on plugin ordering.
     */
    const config: Record<string, unknown> = baseConfig();

    appConfig.withCriticalAlertsEntitlement(config, env);

    expect(iosEntitlements(config)).toBeUndefined();
  });
});

describe("Store builds carry the critical alerts entitlement", () => {
  const easBuildProfiles: Record<string, { env?: Record<string, string> }> =
    require("../../eas.json").build;

  test("the production EAS profile switches it on", () => {
    /*
     * The exact string matters: the switch accepts "true" and nothing else, so
     * a JSON boolean or "1" here would build a store binary without it.
     */
    expect(
      easBuildProfiles["production"]?.env?.[
        "EXPO_IOS_CRITICAL_ALERTS_ENTITLEMENT"
      ],
    ).toBe("true");
  });

  test("the production profile's environment really declares the entitlement", () => {
    const result: Record<string, unknown> =
      appConfig.withCriticalAlertsEntitlement(
        baseConfig(),
        easBuildProfiles["production"]?.env,
      );

    expect(iosEntitlements(result)?.[ENTITLEMENT]).toBe(true);
  });
});

describe("The native launch screen matches the app", () => {
  test("the app follows the device appearance so dark mode reaches native controls", () => {
    /*
     * "light" pinned every native surface - alerts, the keyboard, pickers - to
     * the light appearance even while the app itself rendered its dark theme.
     */
    expect(staticApp.userInterfaceStyle).toBe("automatic");
  });

  test("every iOS and Android splash declaration uses the same light canvas and wordmark", () => {
    const options: SplashDefinition = splashPluginOptions();
    for (const splash of [options, options.ios, options.android]) {
      expect(splash).toMatchObject({
        backgroundColor: "#F3F4F7",
        image: "./assets/splash-light.png",
      });
    }
    expect(options.imageWidth).toBe(200);
    expect(options.ios?.imageWidth).toBe(200);
    expect(options.android?.imageWidth).toBe(200);
  });

  test("uses the Expo 57 plugin schema instead of removed legacy fields", () => {
    expect("newArchEnabled" in staticApp).toBe(false);
    expect("splash" in staticApp).toBe(false);
    expect("splash" in staticApp.ios).toBe(false);
    expect("edgeToEdgeEnabled" in staticApp.android).toBe(false);
  });

  test("the checked-in launch artwork is a transparent-capable PNG at the wordmark's aspect ratio", () => {
    const options: SplashDefinition = splashPluginOptions();
    const artwork: Buffer = readFileSync(
      path.resolve(__dirname, "../..", options.image),
    );
    expect(artwork.subarray(0, 8)).toEqual(
      Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]),
    );
    expect(artwork.readUInt32BE(16)).toBe(1000);
    expect(artwork.readUInt32BE(20)).toBe(200);
    expect(artwork[25]).toBe(6); // PNG color type 6 is RGBA, not an opaque launch tile.
  });

  test("the redesign preserves installed app identity, launcher icons, and notifications", () => {
    expect(staticApp.scheme).toBe("oneuptime");
    expect(staticApp.ios.bundleIdentifier).toBe("com.oneuptime.oncall");
    expect(staticApp.android.package).toBe("com.oneuptime.oncall");
    expect(staticApp.extra.eas.projectId).toBe(
      "d9f87edc-1c3e-466f-b032-1ced7621aa8a",
    );
    expect(staticApp.icon).toBe("./assets/icon.png");
    /*
     * iOS takes the shared icon above: Expo uses `icon` wherever `ios.icon`
     * is not set. SDK 57's config schema reads `ios.icon` as an Icon Composer
     * `.icon` folder, so a PNG there fails expo-doctor's schema check.
     */
    expect(staticApp.ios.icon).toBeUndefined();
    expect(staticApp.android.adaptiveIcon).toEqual({
      foregroundImage: "./assets/adaptive-icon.png",
      backgroundColor: "#000000",
    });
    expect(staticApp.plugins).toContainEqual([
      "expo-notifications",
      expect.objectContaining({ color: "#58A6FF" }),
    ]);
  });

  test("bundles every alarm sound a critical page can name, and nothing else", () => {
    /*
     * iOS plays a custom sound only from the app bundle and Android only from
     * res/raw; the expo-notifications plugin's `sounds` list is what copies
     * the files into both. A sound missing here plays the default sound on
     * iOS and, on an Android channel created with it, nothing at all.
     */
    expect(notificationPluginOptions()["sounds"]).toEqual([
      "./assets/sounds/oneuptime_klaxon.wav",
      "./assets/sounds/oneuptime_siren.wav",
      "./assets/sounds/oneuptime_digital.wav",
      "./assets/sounds/oneuptime_smoke_alarm.wav",
      "./assets/sounds/oneuptime_rising.wav",
    ]);
  });
});

/*
 * Android draws a notification's icon in a colour of its own, wherever the
 * picture is not transparent. Without an icon it takes the app's, which has no
 * transparent part: every page was a blank square in the status bar (#22236).
 */
test("a notification's icon on Android is the mark, white on nothing", () => {
  const icon: unknown = notificationPluginOptions()["icon"];
  expect(icon).toBe("./assets/notification-icon.png");

  const { width, height, pixels } = readPicture(
    readFileSync(path.resolve(__dirname, "../..", icon as string)),
  );
  expect([width, height]).toEqual([96, 96]);

  const drawn: Array<Buffer> = pixels.filter((pixel: Buffer): boolean => {
    return pixel[3] !== 0;
  });
  expect(
    drawn.every((pixel: Buffer): boolean => {
      return pixel.subarray(0, 3).toString("hex") === "ffffff";
    }),
  ).toBe(true);

  const share: number = drawn.length / pixels.length;
  expect(share).toBeGreaterThan(0.1);
  expect(share).toBeLessThan(0.5);
});

describe("De-Googled Android MDM build variant", () => {
  test("is off by default and returns config untouched", () => {
    const config: Record<string, unknown> = {
      android: {
        package: "com.oneuptime.oncall",
        googleServicesFile: "./google-services.json",
      },
    };
    expect(appConfig.isDeGoogledAndroidEnabled({})).toBe(false);
    expect(appConfig.withAndroidDeGoogledVariant(config, {})).toBe(config);
  });

  test("strips googleServicesFile and marks unifiedPushPreferred without mutating input when enabled", () => {
    const config: Record<string, unknown> = {
      android: {
        package: "com.oneuptime.oncall",
        googleServicesFile: "./google-services.json",
      },
      extra: { existing: true },
    };

    const result: Record<string, unknown> =
      appConfig.withAndroidDeGoogledVariant(config, {
        EXPO_ANDROID_DEGOOGLED: "true",
      });

    expect(
      (result["android"] as Record<string, unknown>)["googleServicesFile"],
    ).toBeUndefined();
    expect((result["android"] as Record<string, unknown>)["package"]).toBe(
      "com.oneuptime.oncall",
    );
    expect(result["extra"]).toEqual({
      existing: true,
      unifiedPushPreferred: true,
    });
    expect(
      (config["android"] as Record<string, unknown>)["googleServicesFile"],
    ).toBe("./google-services.json");
  });
});
