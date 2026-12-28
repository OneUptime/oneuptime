/*
 * Keeps every native library in the Android build on NDK r27 or later, safe
 * on devices with 16 KB memory pages.
 *
 * Google Play checks each native library (.so) in a bundle: every LOAD
 * segment aligned to 16 KB, and the library built with a recent NDK. On
 * 17 November 2026 Play Console told OneUptime On-Call: "Your app is
 * compiled for 16 KB devices, but some of its libraries were compiled using
 * an older Android NDK version that can still cause crashes". In 1.8.0
 * (version code 11) every library was 16 KB-aligned and its
 * .note.android.ident named NDK r27 or r27b, except
 * libdatastore_shared_counter.so: NDK r25c.
 *
 * That library is androidx.datastore's, which the app never asks for:
 * expo-notifications brings firebase-messaging, whose firebase-common
 * depends on androidx.datastore:datastore-preferences 1.1.7 (as
 * firebase-common 23.0.0, the newest on 4 December 2026, still does).
 * DataStore 1.1.0 to 1.1.7 build the library with NDK r25c, 1.2.0 and 1.2.1
 * with NDK r20, and 1.3.0 (21 October 2026) is the first stable release
 * that builds it with NDK r27.
 *
 * So the app's build.gradle constrains DataStore to 1.3.0. A constraint
 * only ever raises a version: it adds nothing the app does not already
 * depend on, and a library that asks for a newer DataStore still gets it.
 * DataStore's modules require one another at the same version, so all of
 * them move together. The block reads the same in Groovy and Kotlin DSL.
 */

const { withAppBuildGradle } = require("expo/config-plugins");

/*
 * Each library the app ships through another one, and the first stable
 * version of it whose native library is 16 KB-aligned and built with NDK r27
 * or later. A library a release's check names again goes here.
 */
const PAGE_SIZE_SAFE_LIBRARIES = [
  {
    module: "androidx.datastore:datastore-core-android",
    version: "1.3.0",
    nativeLibrary: "libdatastore_shared_counter.so",
  },
];

const BLOCK_START =
  "// @generated begin withPageSizeSafeLibraries - expo prebuild (DO NOT MODIFY)";
const BLOCK_END = "// @generated end withPageSizeSafeLibraries";

function constraintsBlock() {
  const constraints = PAGE_SIZE_SAFE_LIBRARIES.map((library) => {
    return [
      `        implementation("${library.module}:${library.version}") {`,
      `            because("${library.nativeLibrary} is built with NDK r27 or later from ${library.version}, for 16 KB pages")`,
      "        }",
    ].join("\n");
  });

  return [
    BLOCK_START,
    "dependencies {",
    "    constraints {",
    ...constraints,
    "    }",
    "}",
    BLOCK_END,
  ].join("\n");
}

/*
 * Appends the constraints to the app's build.gradle, in place of the block
 * an earlier prebuild wrote, so the file never holds two. Returns the new
 * contents.
 */
function withPageSizeSafeConstraints(buildGradle) {
  let contents = buildGradle;
  const start = contents.indexOf(BLOCK_START);
  const end = start === -1 ? -1 : contents.indexOf(BLOCK_END, start);
  if (end !== -1) {
    contents =
      contents.slice(0, start) + contents.slice(end + BLOCK_END.length);
  }

  return `${contents.trimEnd()}\n\n${constraintsBlock()}\n`;
}

function withPageSizeSafeLibraries(config) {
  return withAppBuildGradle(config, (modConfig) => {
    modConfig.modResults.contents = withPageSizeSafeConstraints(
      modConfig.modResults.contents,
    );
    return modConfig;
  });
}

module.exports = withPageSizeSafeLibraries;
module.exports.PAGE_SIZE_SAFE_LIBRARIES = PAGE_SIZE_SAFE_LIBRARIES;
module.exports.withPageSizeSafeConstraints = withPageSizeSafeConstraints;
