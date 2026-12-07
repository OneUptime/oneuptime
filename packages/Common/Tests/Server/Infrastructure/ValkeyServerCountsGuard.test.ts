import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * NO TEST READS OR RESETS VALKEY'S SERVER-WIDE COMMAND COUNTS (#13119).
 *
 * Common's tests run two Jest workers against one Valkey (`npm test` passes
 * --maxWorkers=2, and each shard of test.common.yaml starts one Valkey), and
 * more than a dozen suites use it. Valkey's command counts are the whole
 * server's: INFO's commandstats section counts every client's commands, and
 * CONFIG RESETSTAT resets them for every client. QueueDeduplicatedAddsValkey
 * and SecurityScreensQueueValkey asserted exact counts there, and failed
 * whenever a BullMQ suite ran in the other worker (its HGETALLs were
 * counted) or the other suite reset the counts while one counted (977
 * HGETALLs seen of the 1,000 made). A suite counts what it sends with
 * countQueueCommands (QueueCommandCounts.ts) instead.
 *
 * This reads every test source under packages/Common/Tests and fails on a
 * call that resets the counts or reads them, with its file and line.
 */

const TESTS: string = path.resolve(__dirname, "..", "..");

const SKIPPED_FOLDERS: ReadonlySet<string> = new Set(["node_modules", "build"]);

const TYPESCRIPT_FILE: RegExp = /\.tsx?$/;

// The calls, as ioredis writes them: client.config("RESETSTAT"), client.info("commandstats"), client.call("CONFIG", "RESETSTAT").
const SERVER_COUNTS_CALLS: ReadonlyArray<RegExp> = [
  /\bconfig\s*\(\s*["'`]resetstat["'`]/i,
  /["'`]config["'`]\s*,\s*\[?\s*["'`]resetstat["'`]/i,
  /\binfo\s*\(\s*["'`]commandstats["'`]/i,
  /["'`]info["'`]\s*,\s*\[?\s*["'`]commandstats["'`]/i,
];

// A file that might hold one: it names either.
const MIGHT_HOLD_ONE: RegExp = /resetstat|commandstats/i;

function sourceFiles(folder: string): Array<string> {
  const files: Array<string> = [];

  for (const entry of fs.readdirSync(folder, { withFileTypes: true })) {
    if (entry.isDirectory()) {
      if (!SKIPPED_FOLDERS.has(entry.name)) {
        files.push(...sourceFiles(path.join(folder, entry.name)));
      }
    } else if (TYPESCRIPT_FILE.test(entry.name)) {
      files.push(path.join(folder, entry.name));
    }
  }

  return files;
}

// Each line of the text that makes one of the calls, as "<line>: <text>".
function serverCountsCalls(text: string): Array<string> {
  if (!MIGHT_HOLD_ONE.test(text)) {
    return [];
  }

  const found: Array<string> = [];

  text.split("\n").forEach((line: string, index: number) => {
    if (
      SERVER_COUNTS_CALLS.some((call: RegExp): boolean => {
        return call.test(line);
      })
    ) {
      found.push(`${index + 1}: ${line.trim()}`);
    }
  });

  return found;
}

describe("Valkey's server-wide command counts", () => {
  test("the rule finds each way of resetting or reading them, and not a count of the suite's own", () => {
    expect(serverCountsCalls('await client().config("RESETSTAT");')).toEqual([
      '1: await client().config("RESETSTAT");',
    ]);
    expect(
      serverCountsCalls(
        'const info: string = (await client().info("commandstats")) as string;',
      ),
    ).toHaveLength(1);
    expect(
      serverCountsCalls("await other.call('CONFIG', 'resetstat');"),
    ).toHaveLength(1);
    expect(
      serverCountsCalls('await other.call("INFO", ["commandstats"]);'),
    ).toHaveLength(1);

    expect(
      serverCountsCalls(
        [
          "// Valkey's own counts (INFO commandstats) are the whole server's.",
          "const { counts } = await countQueueCommands(QueueName.Worker, work);",
          'await client().info("memory");',
        ].join("\n"),
      ),
    ).toEqual([]);
  });

  test("no test under packages/Common/Tests resets or reads them", () => {
    const files: Array<string> = sourceFiles(TESTS);
    const found: Array<string> = [];

    for (const file of files) {
      if (file === __filename) {
        continue;
      }

      for (const call of serverCountsCalls(fs.readFileSync(file, "utf8"))) {
        found.push(`${path.relative(TESTS, file)}:${call}`);
      }
    }

    // The walk reached the suites that count (the check above is not vacuous).
    expect(
      files.some((file: string): boolean => {
        return file.endsWith("QueueDeduplicatedAddsValkey.test.ts");
      }),
    ).toBe(true);
    expect(found).toEqual([]);
  });
});
