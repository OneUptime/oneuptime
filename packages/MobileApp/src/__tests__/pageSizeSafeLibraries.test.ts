import { describe, expect, test } from "@jest/globals";
import { execFileSync } from "node:child_process";
import path from "node:path";

/*
 * Every native library in the Android build is built with NDK r27 or later
 * (plugins/withPageSizeSafeLibraries.js). On 17 November 2026 Play Console
 * warned that some of the app's libraries were compiled with an older NDK,
 * which can still crash on devices with 16 KB memory pages. In 1.8.0 that
 * was libdatastore_shared_counter.so, NDK r25c: androidx.datastore 1.1.7,
 * which expo-notifications brings through firebase-messaging and
 * firebase-common. DataStore 1.3.0 is the first stable release that builds
 * it with NDK r27, so the app's build.gradle constrains DataStore to it.
 */

/* eslint-disable @typescript-eslint/no-var-requires, @typescript-eslint/no-require-imports */
interface PageSizeSafeLibrary {
  module: string;
  version: string;
  nativeLibrary: string;
}

const plugin: {
  PAGE_SIZE_SAFE_LIBRARIES: Array<PageSizeSafeLibrary>;
  withPageSizeSafeConstraints: (buildGradle: string) => string;
} = require("../../plugins/withPageSizeSafeLibraries.js");

const appJson: {
  expo: { plugins: Array<unknown> };
} = require("../../app.json");

const APP_ROOT: string = path.resolve(__dirname, "..", "..");

const DATASTORE_CONSTRAINT: string =
  'implementation("androidx.datastore:datastore-core-android:1.3.0")';

/* The shape of the app/build.gradle in Expo's template, cut short. */
const BUILD_GRADLE: string = [
  'apply plugin: "com.android.application"',
  "",
  "android {",
  "    namespace 'com.oneuptime.oncall'",
  "}",
  "",
  "dependencies {",
  '    implementation("com.facebook.react:react-android")',
  "}",
  "",
  "apply plugin: 'com.google.gms.google-services'",
].join("\n");

function occurrences(text: string, part: string): number {
  return text.split(part).length - 1;
}

describe("Every native library is built with NDK r27 or later, for 16 KB pages", () => {
  test("the plugin is applied", () => {
    expect(appJson.expo.plugins).toContain(
      "./plugins/withPageSizeSafeLibraries",
    );
  });

  test("DataStore goes to 1.3.0, the first stable release whose shared counter is built with NDK r27", () => {
    expect(plugin.PAGE_SIZE_SAFE_LIBRARIES).toEqual([
      {
        module: "androidx.datastore:datastore-core-android",
        version: "1.3.0",
        nativeLibrary: "libdatastore_shared_counter.so",
      },
    ]);
  });

  test("each library is a stable release, named the same way in Groovy and Kotlin DSL", () => {
    for (const library of plugin.PAGE_SIZE_SAFE_LIBRARIES) {
      expect(library.module).toMatch(/^[\w.-]+:[\w.-]+$/);
      expect(library.version).toMatch(/^\d+\.\d+\.\d+$/);
      expect(library.nativeLibrary).toMatch(/^lib[\w-]+\.so$/);
    }
  });

  test("the app's build.gradle gets the constraint and keeps everything it had", () => {
    const result: string = plugin.withPageSizeSafeConstraints(BUILD_GRADLE);
    expect(result.startsWith(BUILD_GRADLE)).toBe(true);
    expect(result).toContain(
      `dependencies {\n    constraints {\n        ${DATASTORE_CONSTRAINT} {\n`,
    );
    expect(occurrences(result, DATASTORE_CONSTRAINT)).toBe(1);
  });

  test("applying it twice changes nothing more", () => {
    const once: string = plugin.withPageSizeSafeConstraints(BUILD_GRADLE);
    expect(plugin.withPageSizeSafeConstraints(once)).toBe(once);
  });

  test("an earlier prebuild's block is replaced, not repeated", () => {
    const current: string = plugin.withPageSizeSafeConstraints(BUILD_GRADLE);
    const earlier: string = current.split("1.3.0").join("1.1.7");
    expect(earlier).not.toContain(DATASTORE_CONSTRAINT);
    expect(plugin.withPageSizeSafeConstraints(earlier)).toBe(current);
  });

  test("Expo's generated build.gradle constrains DataStore to 1.3.0", async () => {
    const { getPrebuildConfigAsync } = require("@expo/prebuild-config") as {
      getPrebuildConfigAsync: (
        projectRoot: string,
        options: { platforms: Array<string> },
      ) => Promise<{
        exp: {
          mods: {
            android: {
              appBuildGradle: (
                config: Record<string, unknown>,
              ) => Promise<{ modResults: { contents: string } }>;
            };
          };
        };
      }>;
    };
    /*
     * Expo's introspection leaves build.gradle out, so this runs every
     * plugin's build.gradle mod, in prebuild's order, over the template's
     * own build.gradle.
     */
    const template: string = execFileSync(
      "tar",
      [
        "-xzOf",
        require.resolve("expo/template.tgz"),
        "package/android/app/build.gradle",
      ],
      { encoding: "utf8" },
    );
    expect(template).toContain("dependencies {");

    const { exp } = await getPrebuildConfigAsync(APP_ROOT, {
      platforms: ["android"],
    });
    const result: { modResults: { contents: string } } =
      await exp.mods.android.appBuildGradle({
        ...exp,
        modResults: {
          path: path.join(APP_ROOT, "android", "app", "build.gradle"),
          language: "groovy",
          contents: template,
        },
        modRequest: {
          projectRoot: APP_ROOT,
          platformProjectRoot: path.join(APP_ROOT, "android"),
          modName: "appBuildGradle",
          platform: "android",
          introspect: true,
        },
      });
    expect(occurrences(result.modResults.contents, DATASTORE_CONSTRAINT)).toBe(
      1,
    );
    expect(result.modResults.contents).toContain(
      'implementation("com.facebook.react:react-android")',
    );
  }, 300000);
});
