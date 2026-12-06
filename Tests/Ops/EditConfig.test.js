"use strict";

/**
 * Scripts/Install/EditConfig.js: npm run update changes one setting of
 * config.env the way an operator would by hand - the line that sets it last,
 * which wins, with its "export " and its quotes - and nothing else.
 */

const {
  lastAssignmentOf,
  withValue,
  setSetting,
} = require("../../Scripts/Install/EditConfig");
const {
  readSettings,
} = require("../../Scripts/Install/ReplacePlaceholderSecrets");

describe("one setting of config.env", () => {
  test("the line that sets it last is the one that changes, as the last one wins", () => {
    const contents =
      "APP_TAG=release\n# APP_TAG=18.0.0\nHOST=x\nAPP_TAG=17.0.0\n";

    expect(lastAssignmentOf(contents.split("\n"), "APP_TAG")).toBe(3);
    expect(setSetting(contents, "APP_TAG", "18.3.0")).toBe(
      "APP_TAG=release\n# APP_TAG=18.0.0\nHOST=x\nAPP_TAG=18.3.0\n",
    );
  });

  test.each([
    ["export APP_TAG=release", "export APP_TAG=18.3.0"],
    ['APP_TAG="release"', 'APP_TAG="18.3.0"'],
    ["APP_TAG = 'release'", "APP_TAG = '18.3.0'"],
    ["APP_TAG=release\r", "APP_TAG=18.3.0\r"],
    ["APP_TAG=", "APP_TAG=18.3.0"],
  ])("%j keeps its shape: %j", (line, changed) => {
    expect(withValue(line, "18.3.0")).toBe(changed);
    expect(readSettings(withValue(line, "18.3.0")).get("APP_TAG")).toBe(
      "18.3.0",
    );
  });

  test("a setting no line sets is added at the end", () => {
    expect(setSetting("HOST=x\n", "APP_TAG", "18.3.0")).toBe(
      "HOST=x\nAPP_TAG=18.3.0\n",
    );
    expect(setSetting("HOST=x", "APP_TAG", "18.3.0")).toBe(
      "HOST=x\nAPP_TAG=18.3.0\n",
    );
    expect(setSetting("", "APP_TAG", "18.3.0")).toBe("APP_TAG=18.3.0\n");
  });

  test("a name that only starts the same is another setting", () => {
    expect(setSetting("APP_TAG_EXTRA=1\n", "APP_TAG", "18.3.0")).toBe(
      "APP_TAG_EXTRA=1\nAPP_TAG=18.3.0\n",
    );
  });
});
