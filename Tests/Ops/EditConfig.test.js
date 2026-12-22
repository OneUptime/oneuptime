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

  /*
   * #13070: a config.env saved on Windows ends each line with CRLF. A line
   * added with a bare LF left it with mixed line endings, which editors and
   * diff tools on Windows flag or rewrite.
   */
  test.each([
    ["with a final line ending", "HOST=x\r\nPORT=1\r\n"],
    ["without one", "HOST=x\r\nPORT=1"],
    ["with half of one", "HOST=x\r\nPORT=1\r"],
    ["of one line, with half of one", "PORT=1\r"],
  ])(
    "a setting added to a config.env saved with Windows line endings, %s, ends as its lines do",
    (_case, contents) => {
      const changed = setSetting(contents, "APP_TAG", "18.3.0");

      expect(changed.startsWith(contents)).toBe(true);
      expect(changed.endsWith("PORT=1\r\nAPP_TAG=18.3.0\r\n")).toBe(true);
      // Every line ends with CRLF: no bare LF, and no CR alone.
      expect(changed.replace(/\r\n/g, "")).not.toMatch(/[\r\n]/);
      expect(readSettings(changed).get("APP_TAG")).toBe("18.3.0");
      expect(readSettings(changed).get("PORT")).toBe("1");
    },
  );

  test("a setting changed in a config.env with Windows line endings keeps them, and the file stays as it was around it", () => {
    expect(
      setSetting("APP_TAG=release\r\nHOST=x\r\n", "APP_TAG", "18.3.0"),
    ).toBe("APP_TAG=18.3.0\r\nHOST=x\r\n");
  });

  test("a name that only starts the same is another setting", () => {
    expect(setSetting("APP_TAG_EXTRA=1\n", "APP_TAG", "18.3.0")).toBe(
      "APP_TAG_EXTRA=1\nAPP_TAG=18.3.0\n",
    );
  });
});
