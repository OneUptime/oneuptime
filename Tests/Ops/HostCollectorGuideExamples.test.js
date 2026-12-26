"use strict";

/**
 * THE LOG EXAMPLES OF THE GUIDE "HOST OPENTELEMETRY COLLECTOR".
 *
 * People paste them into their collector as they stand, so what they say has
 * to fit the lines they are for (issue #20463). The guide is read in every
 * language: an example is the same in all of them.
 */

const fs = require("fs");
const path = require("path");
const yaml = require("js-yaml");

const { timeLayoutAsJs } = require("./Utils/StanzaSeverity.js");

const CONTENT = path.resolve(
  __dirname,
  "../../packages/App/FeatureSet/Docs/Content",
);

const LANGUAGES = fs.readdirSync(CONTENT).filter((language) => {
  return fs.existsSync(
    path.join(CONTENT, language, "telemetry/host-otel-collector.md"),
  );
});

/** The receiver of this name, as the guide's example of it configures it. */
function receiverOf(language, name) {
  const page = fs.readFileSync(
    path.join(CONTENT, language, "telemetry/host-otel-collector.md"),
    "utf8",
  );
  const examples = [...page.matchAll(/^```yaml\n([\s\S]*?)^```$/gm)]
    .map((fence) => {
      return fence[1];
    })
    .filter((example) => {
      return example.includes(`  ${name}:\n    include:`);
    });

  expect(examples).toHaveLength(1);

  return yaml.load(examples[0]).receivers[name];
}

test("the guide is read in every language", () => {
  expect(LANGUAGES).toHaveLength(17);
});

describe.each(LANGUAGES)("the Apple Unified Log, in %s", (language) => {
  const [parser, ...others] = receiverOf(
    language,
    "filelog/apple-unified",
  ).operators;

  test("a line's time is read as macOS writes it", () => {
    expect(others).toEqual([]);
    expect(parser.type).toBe("json_parser");
    expect(parser.timestamp.parse_from).toBe("attributes.timestamp");

    for (const time of [
      "2026-11-26 12:00:00.123456-0700",
      "2026-11-26 19:00:00.123456+0000",
      "2026-11-27 00:45:00.123456+0545",
    ]) {
      expect(time).toMatch(timeLayoutAsJs(parser.timestamp.layout));
    }
  });

  test("the line that log stream begins with, which is not JSON, is left as it is", () => {
    expect(parser.if).toBe(`body startsWith "{"`);
  });
});
