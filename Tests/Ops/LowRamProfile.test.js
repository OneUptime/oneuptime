"use strict";

/**
 * Scripts/Install/LowRamProfile.js: the low-RAM profile as one setting in
 * config.env, ONEUPTIME_COMPOSE_OVERLAY=low-ram with
 * SERVER_PRODUCTS=monitoring-and-status-pages, which npm start offers below
 * 8 GB on a terminal and writes there, and what npm start and the doctor
 * say to turn it on (#12848). Preflight.test.js runs the offer through npm
 * start's checks; these hold its parts.
 */

const fs = require("fs");
const path = require("path");
const { writtenWhole } = require("./Utils/ConfigFileSystems");
const {
  QUESTION,
  answerOf,
  answeredContents,
  isOnIn,
  isUndecided,
  offerLowRamProfile,
  outOfMemoryAdvice,
} = require("../../Scripts/Install/LowRamProfile");
const {
  readSettings,
} = require("../../Scripts/Install/ReplacePlaceholderSecrets");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const TEMPLATE = fs.readFileSync(
  path.join(REPO_ROOT, "config.example.env"),
  "utf8",
);
const LOW_RAM = "docker-compose.yml:docker-compose.low-ram.yml";

describe("the answer", () => {
  test.each([
    ["", "yes"],
    ["  ", "yes"],
    ["y", "yes"],
    ["Yes", "yes"],
    ["n", "no"],
    [" NO ", "no"],
    ["maybe", null],
    ["yes please", null],
    [null, null],
    [undefined, null],
  ])("%j is %j", (typed, answer) => {
    expect(answerOf(typed)).toBe(answer);
  });
});

describe("what is written to config.env", () => {
  test("yes: the overlay and the products, on config.example.env's own lines", () => {
    const result = answeredContents(TEMPLATE, "yes");
    const settings = readSettings(result.contents);

    expect(result.written).toEqual([
      { setting: "ONEUPTIME_COMPOSE_OVERLAY", value: "low-ram" },
      { setting: "SERVER_PRODUCTS", value: "monitoring-and-status-pages" },
    ]);
    expect(settings.get("ONEUPTIME_COMPOSE_OVERLAY")).toBe("low-ram");
    expect(settings.get("SERVER_PRODUCTS")).toBe("monitoring-and-status-pages");
    expect(result.contents.split("\n").length).toBe(
      TEMPLATE.split("\n").length,
    );
  });

  test("yes: a config.env from before the setting gets it at its end, with its comments, quotes and line endings kept", () => {
    const contents =
      '# mine\r\nHOST=oneuptime.example.com\r\nSERVER_PRODUCTS="everything"\r\n';
    const result = answeredContents(contents, "yes");

    expect(result.contents).toBe(
      '# mine\r\nHOST=oneuptime.example.com\r\nSERVER_PRODUCTS="monitoring-and-status-pages"\r\nONEUPTIME_COMPOSE_OVERLAY=low-ram\r\n',
    );
  });

  test("yes: a SERVER_PRODUCTS someone chose is theirs, and stays", () => {
    for (const products of [
      "incident-response",
      "monitors,incidents,status-pages",
    ]) {
      const result = answeredContents(`SERVER_PRODUCTS=${products}\n`, "yes");

      expect(result.written).toEqual([
        { setting: "ONEUPTIME_COMPOSE_OVERLAY", value: "low-ram" },
      ]);
      expect(readSettings(result.contents).get("SERVER_PRODUCTS")).toBe(
        products,
      );
    }
  });

  test("no: none, and nothing else", () => {
    const result = answeredContents(TEMPLATE, "no");

    expect(result.written).toEqual([
      { setting: "ONEUPTIME_COMPOSE_OVERLAY", value: "none" },
    ]);
    expect(readSettings(result.contents).get("SERVER_PRODUCTS")).toBe(
      "everything",
    );
  });
});

describe("whether config.env has answered", () => {
  test("not while the setting is empty and COMPOSE_FILE leaves the overlay out", () => {
    expect(isUndecided({ ONEUPTIME_COMPOSE_OVERLAY: "" }, undefined)).toBe(
      true,
    );
    expect(isUndecided({}, "docker-compose.yml:docker-compose.scale.yml")).toBe(
      true,
    );
  });

  test("yes, no, another value, or COMPOSE_FILE naming the overlay are answers", () => {
    for (const value of ["low-ram", "none", "lowram"]) {
      expect(isUndecided({ ONEUPTIME_COMPOSE_OVERLAY: value })).toBe(false);
    }
    expect(isUndecided({}, LOW_RAM)).toBe(false);
    expect(
      isUndecided({}, "docker-compose.yml;docker-compose.low-ram.yml", ";"),
    ).toBe(false);
  });
});

describe("what the doctor says to a container the kernel killed for its memory", () => {
  test("without the profile: the one setting that turns it on", () => {
    for (const settings of [undefined, readSettings(TEMPLATE)]) {
      expect(isOnIn(settings)).toBe(false);
      expect(outOfMemoryAdvice(settings)).toBe(
        "Give Docker more RAM, or turn on the low-RAM profile, which runs monitoring, status pages, incidents and on-call in 4 to 8 GB, without telemetry: set ONEUPTIME_COMPOSE_OVERLAY=low-ram and SERVER_PRODUCTS=monitoring-and-status-pages in config.env, then run npm start.",
      );
    }
  });

  test("with it, by the setting or by COMPOSE_FILE: the container's own limit", () => {
    for (const line of [
      "ONEUPTIME_COMPOSE_OVERLAY=low-ram",
      `COMPOSE_FILE=${LOW_RAM}`,
    ]) {
      expect(isOnIn(readSettings(`${line}\n`))).toBe(true);
      expect(outOfMemoryAdvice(readSettings(`${line}\n`))).toContain(
        "The low-RAM profile is on",
      );
    }
  });
});

describe("the offer", () => {
  // A config.env in memory, and what was written to it.
  function memoryFileSystem(contents, failure) {
    const files = { "/config.env": contents };

    return {
      files: files,
      // Written as WriteConfig.js writes config.env (#13029).
      fileSystem: writtenWhole({
        readFileSync: (file) => {
          return files[file];
        },
        writeFileSync: (file, text) => {
          if (failure) {
            throw new Error(failure);
          }
          files[file] = text;
        },
      }),
    };
  }

  test("asks the question once, and writes the answer", async () => {
    const asked = [];
    const disk = memoryFileSystem(TEMPLATE);
    const offer = await offerLowRamProfile({
      path: "/config.env",
      fileSystem: disk.fileSystem,
      ask: (question) => {
        asked.push(question);
        return Promise.resolve("");
      },
    });

    expect(asked).toEqual([QUESTION]);
    expect(offer.answer).toBe("yes");
    expect(offer.settings.get("ONEUPTIME_COMPOSE_OVERLAY")).toBe("low-ram");
    expect(readSettings(disk.files["/config.env"]).get("SERVER_PRODUCTS")).toBe(
      "monitoring-and-status-pages",
    );
  });

  test("a config.env it cannot write is said, with what to set by hand, and the full stack starts", async () => {
    const disk = memoryFileSystem(TEMPLATE, "EACCES: permission denied");
    const offer = await offerLowRamProfile({
      path: "/config.env",
      fileSystem: disk.fileSystem,
      ask: () => {
        return Promise.resolve("y");
      },
    });

    expect(offer.settings).toBeNull();
    expect(disk.files["/config.env"]).toBe(TEMPLATE);
    expect(offer.findings).toEqual([
      {
        level: "warn",
        message:
          "Could not write your answer to config.env (EACCES: permission denied), so the full stack starts. To run the low-RAM profile, set ONEUPTIME_COMPOSE_OVERLAY=low-ram and SERVER_PRODUCTS=monitoring-and-status-pages there, then run npm start again.",
      },
    ]);
  });

  test("an ask that fails is no answer", async () => {
    const disk = memoryFileSystem(TEMPLATE);
    const offer = await offerLowRamProfile({
      path: "/config.env",
      fileSystem: disk.fileSystem,
      ask: () => {
        return Promise.reject(new Error("no terminal"));
      },
    });

    expect(offer.answer).toBeNull();
    expect(disk.files["/config.env"]).toBe(TEMPLATE);
    expect(offer.findings[0].message).toMatch(
      /^No answer, so config.env did not change/,
    );
  });
});
