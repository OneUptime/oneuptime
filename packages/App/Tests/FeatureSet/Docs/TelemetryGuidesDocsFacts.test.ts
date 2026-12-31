import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { DOCS_LANGUAGES, readPage } from "./DocsContentSupport";
import { drawnDashboardLabel } from "./DocsDashboardLabels";

/*
 * What the telemetry guides say of examples, limits and switches, held to the
 * server and to the Dashboard in every language (#20460). What they show of
 * collector configurations is held in Tests/Ops (HostCollectorGuideExamples,
 * AgentLogOperators).
 */

const RUST_CRATES: string = path.resolve(
  __dirname,
  "../../../../../rust/crates",
);

const PERSIAN_ZERO: number = "۰".charCodeAt(0);

const PYTHON_EXAMPLE: RegExp = /^```python\n([\s\S]*?)^```$/m;

const LIST_OR_TABLE: RegExp = /^[-|]/;

// The number a constant of the server holds, such as 20 of "const MAX: usize = 20;".
function serverNumber(file: string, name: string): string {
  const source: string = fs.readFileSync(path.join(RUST_CRATES, file), "utf8");
  const found: RegExpExecArray | null = new RegExp(
    `const ${name}: \\w+ = (\\d+)(?:\\.0)?;`,
  ).exec(source);

  expect(found).not.toBeNull();

  return found![1]!;
}

// The one line of a page that `holds` finds, with its numbers in Latin digits.
function lineOf(
  language: string,
  page: string,
  holds: (line: string) => boolean,
): string {
  const lines: Array<string> = readPage(language, page)
    .split("\n")
    .filter(holds);

  expect(lines).toHaveLength(1);

  return lines[0]!.replace(/[۰-۹]/g, (digit: string): string => {
    return String(digit.charCodeAt(0) - PERSIAN_ZERO);
  });
}

function bold(language: string, label: string): string {
  return `**${drawnDashboardLabel(language, label)}**`;
}

function numbersIn(line: string): Array<string> {
  return line.match(/\d+/g) || [];
}

/*
 * The guides that have the reader create an ingestion key, each with the shot
 * of that key's page: a collector sends with a Server key, a web page with a
 * Browser key, and the browser guide says never to mix them up.
 */
const KEY_PAGE_SHOTS: ReadonlyArray<[string, string]> = [
  ["telemetry/open-telemetry", "ingestion-key-server"],
  ["telemetry/fluentd", "ingestion-key-server"],
  ["telemetry/fluentbit", "ingestion-key-server"],
  ["telemetry/serilog", "ingestion-key-server"],
  ["telemetry/profiles", "ingestion-key-server"],
  ["rum/browser-setup", "ingestion-key-browser"],
];

describe.each(DOCS_LANGUAGES)(
  "The telemetry guides, in %s",
  (language: string) => {
    test.each(KEY_PAGE_SHOTS)(
      "%s shows the page of the key it has the reader create, and where its secret waits",
      (page: string, shot: string) => {
        const picture: string = lineOf(
          language,
          page,
          (line: string): boolean => {
            return line.includes("](screen:ingestion-key-");
          },
        );

        expect(picture).toContain(`](screen:${shot})`);

        for (const label of ["Click to reveal", "Secret Key"]) {
          expect(picture).toContain(drawnDashboardLabel(language, label));
        }
      },
    );

    test("the Python device keeps its connection alive, and signs off when it ends", () => {
      const example: string = PYTHON_EXAMPLE.exec(
        readPage(language, "telemetry/iot-devices"),
      )![1]!;

      expect(example).toMatch(
        /client\.connect\([\s\S]*client\.loop_start\(\)[\s\S]*while True:[\s\S]*finally:[\s\S]*client\.disconnect\(\)/,
      );
    });

    test("the limits of an MQTT payload name those of its attributes", () => {
      const readings: string = "ou-ingest/src/secondary/mqtt/readings.rs";
      const limits: string = lineOf(
        language,
        "telemetry/iot-devices",
        (line: string): boolean => {
          return line.startsWith("- ") && line.includes("`attributes`");
        },
      );

      expect(numbersIn(limits)).toEqual(
        expect.arrayContaining([
          serverNumber(readings, "MAX_ATTRIBUTES"),
          serverNumber(readings, "MAX_ATTRIBUTE_LENGTH"),
        ]),
      );
    });

    test("a host without an agent has its top processes read once that is switched on", () => {
      const page: string = "telemetry/hosts-agentless";
      const processes: string = bold(language, "Collect top processes");
      const steps: string = lineOf(language, page, (line: string): boolean => {
        return (
          line.includes(bold(language, "More fields")) &&
          line.includes(processes)
        );
      });
      const reference: string = lineOf(
        language,
        page,
        (line: string): boolean => {
          return line.startsWith("| ") && line.includes("`maxProcesses`");
        },
      );

      expect(steps).toContain(bold(language, "Collect service states"));
      expect(reference).toContain(processes);
      expect(numbersIn(reference)).toEqual(["25", "1", "100"]);
    });

    test.each([
      "telemetry/hosts-agentless",
      "telemetry/ingestion-keys",
      "telemetry/drop-filters-and-scrub-rules",
      "telemetry/openstack",
    ])("%s calls the fold of a form More fields", (page: string) => {
      const text: string = readPage(language, page);

      expect(text).toContain(bold(language, "More fields"));
      expect(text).not.toContain(bold(language, "Advanced"));
    });

    // Eleven pages quoted it in English while the key's page drew it so (#21832).
    test("a key that is turned off reads the status its own page draws", () => {
      expect(readPage(language, "telemetry/ingestion-keys")).toContain(
        bold(language, "Disabled — telemetry refused"),
      );
    });

    test("a profile's samples are a count", () => {
      const unitOf: (type: string) => string = (type: string): string => {
        return lineOf(
          language,
          "telemetry/profiles",
          (line: string): boolean => {
            return line.startsWith("| ") && line.includes(`\`${type}\``);
          },
        )
          .split("|")[3]!
          .trim();
      };

      expect(unitOf("samples")).toBe(unitOf("goroutine"));
      expect(unitOf("cpu")).not.toBe(unitOf("samples"));
    });

    test("Fix with AI names the samples it asks for", () => {
      const rules: string = "ou-ai/src/code_fix/profile_fix.rs";
      const fix: string = lineOf(
        language,
        "telemetry/profiles",
        (line: string): boolean => {
          return (
            line.includes(bold(language, "Fix with AI")) &&
            line.includes("(/docs/ai/ai-agent)")
          );
        },
      );

      expect(numbersIn(fix)).toEqual(
        expect.arrayContaining([
          serverNumber(rules, "PROFILE_FIX_MIN_FUNCTION_SAMPLES"),
          serverNumber(rules, "PROFILE_FIX_MIN_WINDOW_SAMPLES"),
        ]),
      );
    });

    test.each([
      "telemetry/traces-explorer",
      "telemetry/metrics-explorer",
      "telemetry/profiles",
    ])("%s has the pull requests of a day as Logs has them", (page: string) => {
      const ofADay: (guide: string) => string = (guide: string): string => {
        return lineOf(language, guide, (line: string): boolean => {
          return (
            line.includes("UTC") &&
            (line.includes("5") || line.includes("۵")) &&
            !LIST_OR_TABLE.test(line)
          );
        });
      };

      expect(ofADay(page)).toBe(ofADay("telemetry/logs-explorer"));
    });
  },
);

test("Exceptions says too that the pull requests of a day are for all telemetry", () => {
  expect(readPage("en", "telemetry/exceptions")).toContain(
    "at most 5 pull requests on its own each day (UTC), for all the telemetry it fixes together,",
  );
});
