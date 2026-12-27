"use strict";

/**
 * THE LOG EXAMPLES OF THE GUIDE "HOST OPENTELEMETRY COLLECTOR".
 *
 * People paste them into their collector as they stand, so what they say has
 * to fit the lines they are for (issues #20463, #20460). The guide is read in
 * every language: an example is the same in all of them.
 */

const fs = require("fs");
const path = require("path");
const yaml = require("js-yaml");

const {
  compileRe2AsJs,
  oneUptimeLogSeverity,
  resolveSeverityNumber,
  timeLayoutAsJs,
} = require("./Utils/StanzaSeverity.js");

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

describe.each(LANGUAGES)("a log file, in %s", (language) => {
  const receiver = receiverOf(language, "filelog/app");
  const [parser, ...others] = receiver.operators;
  const level = compileRe2AsJs(parser.regex);
  const severityOf = (entry) => {
    const read = level.exec(entry);

    return read
      ? oneUptimeLogSeverity(
          resolveSeverityNumber(read.groups.level, parser.severity),
        )
      : "none";
  };

  // OneUptime looks for a stack trace in entries of these two levels only.
  test("an entry's level is read, so an error with its stack trace is an exception", () => {
    expect(others).toEqual([]);
    expect(parser.severity.parse_from).toBe("attributes.level");
    expect(
      severityOf(
        "2026-11-26 12:00:01 ERROR [main] App - failed\njava.lang.IllegalStateException: no connection\n\tat App.run(App.java:42)",
      ),
    ).toBe("Error");
    expect(severityOf("2026-11-26 12:00:02 CRITICAL no disk left")).toBe(
      "Fatal",
    );
    expect(severityOf("2026-11-26 12:00:03 WARNING retry after ERROR")).toBe(
      "Warning",
    );
    expect(severityOf("2026-11-26 12:00:04 INFO started")).toBe("Information");
  });

  test("an entry whose first line names no level is sent as it is, with no error in the collector's log", () => {
    expect(severityOf("2026-11-26 12:00:05 started\nERROR below it")).toBe(
      "none",
    );
    expect(parser.on_error).toBe("send_quiet");
  });

  test("a new entry starts with a time, so a stack trace stays with its line", () => {
    const start = compileRe2AsJs(receiver.multiline.line_start_pattern);

    expect("2026-11-26 12:00:01 ERROR failed").toMatch(start);
    expect("\tat App.run(App.java:42)").not.toMatch(start);
  });
});
