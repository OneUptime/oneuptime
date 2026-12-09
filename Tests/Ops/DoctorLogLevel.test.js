"use strict";

/*
 * `npm run doctor` on an install whose config.env keeps warnings out of
 * OneUptime's logs (#12762): config.example.env shipped LOG_LEVEL=ERROR
 * until then, and `npm run update` keeps the value an install has. The
 * doctor says what that hides and how to show it, once, as a note: never
 * counted, and not said by `npm start`.
 */

const fs = require("fs");
const path = require("path");
const {
  configFindings,
  finding,
  linesOf,
  summaryOf,
} = require("../../Scripts/Install/Doctor");
const {
  LOG_LEVELS,
  logLevelFindings,
  logLevelOf,
} = require("../../Scripts/Install/LogLevel");
const {
  readSettings,
} = require("../../Scripts/Install/ReplacePlaceholderSecrets");

const REPO_ROOT = path.resolve(__dirname, "../..");
const TEMPLATE = fs.readFileSync(
  path.join(REPO_ROOT, "config.example.env"),
  "utf8",
);
const CONFIG_LOG_LEVEL_SOURCE = fs.readFileSync(
  path.join(REPO_ROOT, "packages/Common/Server/Types/ConfigLogLevel.ts"),
  "utf8",
);

const settingsOf = (lines) => {
  return readSettings(lines.join("\n"));
};

const notesOf = (lines) => {
  return logLevelFindings(settingsOf(lines), finding);
};

describe("LOG_LEVEL, read as the server reads it", () => {
  test.each([
    ["ERROR", "ERROR"],
    ["error", "ERROR"],
    [" Error ", "ERROR"],
    ["warning", "WARN"],
    ["Info", "INFO"],
    ["debug", "DEBUG"],
    ["off", "OFF"],
    ["", "INFO"],
    [undefined, "INFO"],
  ])("%p is %p", (value, level) => {
    expect(logLevelOf(value)).toBe(level);
  });

  test("a value the server does not know is null: the server's own answer names it", () => {
    expect(logLevelOf("verbose")).toBeNull();
    expect(logLevelOf("trace")).toBeNull();
  });

  test("the levels are the server's, in its order", () => {
    expect(CONFIG_LOG_LEVEL_SOURCE).toContain(
      "export const CONFIG_LOG_LEVELS: ReadonlyArray<ConfigLogLevel> = [\n  ConfigLogLevel.DEBUG,\n  ConfigLogLevel.INFO,\n  ConfigLogLevel.WARN,\n  ConfigLogLevel.ERROR,\n  ConfigLogLevel.OFF,\n];",
    );
    expect(LOG_LEVELS).toEqual(["DEBUG", "INFO", "WARN", "ERROR", "OFF"]);
  });
});

describe("the doctor's note", () => {
  test("LOG_LEVEL=ERROR: one note, naming LOG_LEVEL, what it hides and how to show it", () => {
    const notes = notesOf(["LOG_LEVEL=ERROR"]);

    expect(notes).toHaveLength(1);
    expect(notes[0].level).toBe("note");
    expect(notes[0].message).toContain("LOG_LEVEL=ERROR in config.env");
    expect(notes[0].message).toContain("its warnings");
    expect(notes[0].message).toContain("are not in docker compose logs");
    expect(notes[0].message).toContain(
      "the support bundle on OneUptime Health still keeps the latest",
    );
    expect(notes[0].message).toContain(
      "set LOG_LEVEL=INFO, as config.example.env and the Helm chart do",
    );
    expect(notes[0].message).toContain("then run npm start");
  });

  test("lower case, or with spaces, is ERROR too, and the note quotes it as written", () => {
    const notes = notesOf(["LOG_LEVEL= error "]);

    expect(notes).toHaveLength(1);
    expect(notes[0].message).toContain("LOG_LEVEL=error in config.env");
  });

  test("LOG_LEVEL=OFF: a note that nothing is logged, a crash included", () => {
    const notes = notesOf(["LOG_LEVEL=OFF"]);

    expect(notes).toHaveLength(1);
    expect(notes[0].level).toBe("note");
    expect(notes[0].message).toContain("logs nothing at all");
    expect(notes[0].message).toContain("not even a crash");
    expect(notes[0].message).toContain("set LOG_LEVEL=INFO");
  });

  test.each([
    [["LOG_LEVEL=INFO"]],
    [["LOG_LEVEL=WARN"]],
    [["LOG_LEVEL=warning"]],
    [["LOG_LEVEL=DEBUG"]],
    [["LOG_LEVEL="]],
    [["LOG_LEVEL=verbose"]],
    [[]],
  ])("nothing for %p", (lines) => {
    expect(notesOf(lines)).toEqual([]);
  });

  test("the later of two lines wins, as Docker Compose reads config.env", () => {
    expect(notesOf(["LOG_LEVEL=ERROR", "LOG_LEVEL=INFO"])).toEqual([]);
    expect(notesOf(["LOG_LEVEL=INFO", "LOG_LEVEL=ERROR"])).toHaveLength(1);
  });

  test("it is among the config.env findings, is not counted, and is printed with the note's mark", () => {
    const findings = configFindings(
      settingsOf(["HOST=oneuptime.example.com", "LOG_LEVEL=ERROR"]),
      {},
    );
    const notes = findings.filter((entry) => {
      return entry.message.indexOf("LOG_LEVEL") !== -1;
    });

    expect(notes).toHaveLength(1);
    expect(notes[0].level).toBe("note");
    expect(notes[0].isReminder).toBeUndefined();
    expect(summaryOf(notes)).toBe("Everything looks right.");
    expect(linesOf(notes[0])[0]).toMatch(/^ {2}• OneUptime logs its errors/);
  });

  test("config.example.env ships INFO, so a new install gets no note", () => {
    const settings = readSettings(TEMPLATE);

    expect(logLevelOf(settings.get("LOG_LEVEL"))).toBe("INFO");
    expect(logLevelFindings(settings, finding)).toEqual([]);
  });
});
