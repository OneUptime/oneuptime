import fs from "fs";
import path from "path";
import ts from "typescript";
import { describe, expect, test } from "@jest/globals";

/*
 * NO SCHEDULED JOB THAT DOES NOTHING (#12151).
 *
 * Alert, Incident and ScheduledMaintenance each had a KeepCurrentStateConsistent
 * cron whose body was all commented out. Each was still scheduled every day,
 * run at every start of every process, and paid for its queue job and its
 * lock, for nothing. They are gone. No process registers them any more, so
 * no running server claims their schedules. The first worker to get a run
 * of one retires its schedule (Queue.retireUnclaimedSchedule:
 * UnknownWorkerJobValkey.test.ts, "retires a schedule no running server
 * claims").
 *
 * This reads every RunCron call in Workers/Jobs, and in ee/Server where ee/
 * is present. It checks that none registers those names, and that no run
 * function is empty, so a job switched off by commenting it out is noticed
 * here.
 */

const APP_DIRECTORY: string = path.join(__dirname, "..", "..");
const WORKERS_DIRECTORY: string = path.join(
  APP_DIRECTORY,
  "FeatureSet",
  "Workers",
);
const EE_SERVER_DIRECTORY: string = path.join(
  APP_DIRECTORY,
  "..",
  "..",
  "ee",
  "Server",
);

const REMOVED_JOBS: Array<{ name: string; file: string }> = [
  {
    name: "Alert:KeepCurrentStateConsistent",
    file: "Jobs/Alert/KeepCurrentStateConsistent",
  },
  {
    name: "Incident:KeepCurrentStateConsistent",
    file: "Jobs/Incident/KeepCurrentStateConsistent",
  },
  {
    name: "ScheduledMaintenance:KeepCurrentStateConsistent",
    file: "Jobs/ScheduledMaintenance/KeepCurrentStateConsistent",
  },
];

interface RunCronCall {
  file: string;
  line: number;
  // The job name as written: a string literal, or the expression's text.
  nameText: string;
  // Whether the run function has nothing in its body.
  runFunctionIsEmpty: boolean;
}

function sourceFilesUnder(directory: string): Array<string> {
  const files: Array<string> = [];

  if (!fs.existsSync(directory)) {
    return files;
  }

  for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
    const fullPath: string = path.join(directory, entry.name);

    if (entry.isDirectory()) {
      if (entry.name !== "node_modules" && entry.name !== "build") {
        files.push(...sourceFilesUnder(fullPath));
      }
    } else if (
      (entry.name.endsWith(".ts") || entry.name.endsWith(".tsx")) &&
      !entry.name.endsWith(".d.ts")
    ) {
      files.push(fullPath);
    }
  }

  return files;
}

function runCronCallsIn(file: string): Array<RunCronCall> {
  const source: string = fs.readFileSync(file, "utf8");

  if (!source.includes("RunCron(")) {
    return [];
  }

  const sourceFile: ts.SourceFile = ts.createSourceFile(
    file,
    source,
    ts.ScriptTarget.Latest,
    true,
  );
  const calls: Array<RunCronCall> = [];

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    if (
      ts.isCallExpression(node) &&
      ts.isIdentifier(node.expression) &&
      node.expression.text === "RunCron" &&
      node.arguments.length >= 3
    ) {
      const nameArgument: ts.Expression = node.arguments[0]!;
      const runFunction: ts.Expression = node.arguments[2]!;
      let runFunctionIsEmpty: boolean = false;

      if (
        (ts.isArrowFunction(runFunction) ||
          ts.isFunctionExpression(runFunction)) &&
        ts.isBlock(runFunction.body)
      ) {
        runFunctionIsEmpty = runFunction.body.statements.length === 0;
      }

      calls.push({
        file: path.relative(APP_DIRECTORY, file),
        line:
          sourceFile.getLineAndCharacterOfPosition(node.getStart()).line + 1,
        nameText: ts.isStringLiteralLike(nameArgument)
          ? nameArgument.text
          : nameArgument.getText(sourceFile),
        runFunctionIsEmpty,
      });
    }

    ts.forEachChild(node, visit);
  };

  visit(sourceFile);

  return calls;
}

const RUN_CRON_CALLS: Array<RunCronCall> = [
  ...sourceFilesUnder(path.join(WORKERS_DIRECTORY, "Jobs")),
  ...sourceFilesUnder(EE_SERVER_DIRECTORY),
].flatMap(runCronCallsIn);

describe("scheduled jobs that do nothing", () => {
  test("the jobs are read", () => {
    // Every job in Workers/Jobs, and every one of ee/Server where present.
    expect(RUN_CRON_CALLS.length).toBeGreaterThan(150);
  });

  test("the three KeepCurrentStateConsistent crons that did nothing are gone", () => {
    const indexSource: string = fs.readFileSync(
      path.join(WORKERS_DIRECTORY, "Index.ts"),
      "utf8",
    );

    for (const removed of REMOVED_JOBS) {
      expect([
        removed.name,
        fs.existsSync(path.join(WORKERS_DIRECTORY, `${removed.file}.ts`)),
      ]).toEqual([removed.name, false]);
      expect(indexSource).not.toContain(`./${removed.file}"`);
      expect(
        RUN_CRON_CALLS.filter((call: RunCronCall) => {
          return call.nameText === removed.name;
        }),
      ).toEqual([]);
    }

    // Monitor's, which does the work, stays.
    expect(indexSource).toContain(
      'import "./Jobs/Monitor/KeepCurrentStateConsistent";',
    );
    expect(
      RUN_CRON_CALLS.filter((call: RunCronCall) => {
        return call.nameText === "Monitor:KeepCurrentStateConsistent";
      }),
    ).toHaveLength(1);
  });

  test("no scheduled job's run is empty", () => {
    expect(
      RUN_CRON_CALLS.filter((call: RunCronCall) => {
        return call.runFunctionIsEmpty;
      }).map((call: RunCronCall) => {
        return `${call.file}:${call.line} ${call.nameText}`;
      }),
    ).toEqual([]);
  });
});
