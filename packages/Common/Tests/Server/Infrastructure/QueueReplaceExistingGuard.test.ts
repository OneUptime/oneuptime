import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import ts from "typescript";

/*
 * GUARD: a job added again under an id that may still be stored, and that
 * must run again, says so with replaceExisting (#12156).
 *
 * Queue.addJob used to look for a stored job with the job's id before
 * every add, and remove it: two round trips to Valkey for each job. A job
 * with `deduplication` no longer does, unless it passes replaceExisting:
 * its deduplication id already keeps a second job from waiting, and nearly
 * every such job has an id of its own (a fresh ObjectID), which nothing is
 * ever stored under. An id that IS still stored - the job done, failed or
 * waiting - is then left to BullMQ, which keeps the job it has and adds
 * nothing. So a deduplicated add whose id repeats, and whose work must run
 * again, passes replaceExisting: true, and is listed here with why. Every
 * other deduplicated add has an id that never repeats: a fresh one, or one
 * listed here with why it never repeats.
 */

const COMMON_DIR: string = path.resolve(__dirname, "../../..");
const REPO_DIR: string = path.resolve(COMMON_DIR, "../..");

// Where code that queues jobs lives, relative to the repository.
const SOURCE_ROOTS: ReadonlyArray<string> = ["packages", "ee"];

/*
 * Files whose deduplicated adds re-add an id that may still be stored, and
 * whose work must run again: each such add passes replaceExisting: true.
 */
const REPLACES_A_STORED_JOB: Readonly<Record<string, string>> = {
  "packages/Common/Server/Services/CustomNotificationChannelService.ts":
    "a channel's own id, added again each time the channel is saved to page everyone: its last run is still stored",
  "packages/Common/Server/Utils/CloudConnection/CloudConnectionScheduler.ts":
    "Read now: the minute's read of the connection, still stored when it is done or failed",
  "packages/Common/Server/Utils/DeviceManagement/DeviceManagementScheduler.ts":
    "Read now: the minute's read of the connection, still stored when it is done or failed",
  "packages/Common/Server/Utils/LlmObservability/LlmConnectionScheduler.ts":
    "Read now: the minute's read of the connection, still stored when it is done or failed",
  "packages/Common/Server/Utils/NetworkController/NetworkControllerScheduler.ts":
    "Read now, and the read after a device is added or refreshed: the minute's read of the controller, still stored when it is done or failed",
};

/*
 * Files whose deduplicated adds have an id that is not made fresh in the
 * call, but never repeats: each named with why.
 */
const IDS_THAT_NEVER_REPEAT: Readonly<Record<string, string>> = {
  "packages/Common/Server/Services/IncidentSeverityService.ts":
    "the new severity's id: its backfill is queued once, when it is created",
  "packages/Common/Server/Services/AlertSeverityService.ts":
    "the new severity's id: its backfill is queued once, when it is created",
};

/*
 * Files whose adds take options built elsewhere that never carry a
 * deduplication id: each named with what builds them.
 */
const OPTIONS_BUILT_WITHOUT_DEDUPLICATION: Readonly<Record<string, string>> = {
  "packages/App/FeatureSet/Workers/Utils/Cron.ts":
    "startupRunOptions: a cron's run at startup, queued once per rollout (onceWithin); it replaces the run a rollout before left stored",
};

// What makes a job id fresh where it is built.
const FRESH_ID: RegExp = /ObjectID\.generate\(\)|Date\.now\(\)/;

interface QueuedAdd {
  file: string;
  line: number;
  jobId: string;
  // Its options name a deduplication id.
  deduplicates: boolean;
  // Its options, or some of them, are built elsewhere: they may name one.
  optionsBuiltElsewhere: boolean;
  replacesAStoredJob: boolean;
  // Never looks for a stored job: skipExistenceCheck, or a schedule.
  neverChecks: boolean;
}

// Deduplicated, as far as the call shows.
function mayDeduplicate(add: QueuedAdd): boolean {
  return (
    add.deduplicates ||
    (add.optionsBuiltElsewhere &&
      !OPTIONS_BUILT_WITHOUT_DEDUPLICATION[add.file])
  );
}

// Every .ts file under a directory, but node_modules, builds and tests.
function sourceFiles(directory: string): Array<string> {
  const files: Array<string> = [];

  if (!fs.existsSync(directory)) {
    return files;
  }

  for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
    if (
      entry.name === "node_modules" ||
      entry.name === "build" ||
      entry.name === "dist" ||
      entry.name === "Tests" ||
      entry.name.startsWith(".")
    ) {
      continue;
    }

    const fullPath: string = path.join(directory, entry.name);

    if (entry.isDirectory()) {
      files.push(...sourceFiles(fullPath));
    } else if (
      entry.name.endsWith(".ts") &&
      !entry.name.endsWith(".d.ts") &&
      !entry.name.endsWith(".test.ts")
    ) {
      files.push(fullPath);
    }
  }

  return files;
}

function isTrue(expression: ts.Expression): boolean {
  return expression.kind === ts.SyntaxKind.TrueKeyword;
}

type OptionsRead = Pick<
  QueuedAdd,
  | "deduplicates"
  | "optionsBuiltElsewhere"
  | "replacesAStoredJob"
  | "neverChecks"
>;

// What a call's options say, read from its object literal.
function readOptions(options: ts.Expression | undefined): OptionsRead {
  const read: OptionsRead = {
    deduplicates: false,
    optionsBuiltElsewhere: false,
    replacesAStoredJob: false,
    neverChecks: false,
  };

  if (!options) {
    return read;
  }

  if (!ts.isObjectLiteralExpression(options)) {
    return { ...read, optionsBuiltElsewhere: true };
  }

  for (const property of options.properties) {
    if (ts.isSpreadAssignment(property)) {
      read.optionsBuiltElsewhere = true;
      continue;
    }

    if (
      !ts.isPropertyAssignment(property) &&
      !ts.isShorthandPropertyAssignment(property)
    ) {
      continue;
    }

    const name: string = property.name.getText();
    const isSetToTrue: boolean =
      ts.isPropertyAssignment(property) && isTrue(property.initializer);

    if (name === "deduplication") {
      read.deduplicates = true;
    } else if (name === "replaceExisting" && isSetToTrue) {
      read.replacesAStoredJob = true;
    } else if (
      (name === "skipExistenceCheck" && isSetToTrue) ||
      name === "scheduleAt"
    ) {
      read.neverChecks = true;
    }
  }

  return read;
}

// Every Queue.addJob call in a file.
function queuedAddsIn(fullPath: string): Array<QueuedAdd> {
  const text: string = fs.readFileSync(fullPath, "utf8");

  if (!text.includes("Queue.addJob(")) {
    return [];
  }

  const file: string = path
    .relative(REPO_DIR, fullPath)
    .split(path.sep)
    .join("/");
  const sourceFile: ts.SourceFile = ts.createSourceFile(
    fullPath,
    text,
    ts.ScriptTarget.Latest,
    true,
  );
  const adds: Array<QueuedAdd> = [];

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    if (
      ts.isCallExpression(node) &&
      ts.isPropertyAccessExpression(node.expression) &&
      node.expression.name.text === "addJob" &&
      node.expression.expression.getText() === "Queue"
    ) {
      const jobId: ts.Expression | undefined = node.arguments[1];

      adds.push({
        file,
        line:
          sourceFile.getLineAndCharacterOfPosition(node.getStart()).line + 1,
        jobId: jobId ? jobId.getText() : "",
        ...readOptions(node.arguments[4]),
      });
    }

    ts.forEachChild(node, visit);
  };

  visit(sourceFile);

  return adds;
}

const ADDS: ReadonlyArray<QueuedAdd> = SOURCE_ROOTS.flatMap(
  (root: string): Array<QueuedAdd> => {
    return sourceFiles(path.join(REPO_DIR, root)).flatMap(
      (fullPath: string): Array<QueuedAdd> => {
        return queuedAddsIn(fullPath);
      },
    );
  },
);

function where(add: QueuedAdd): string {
  return `${add.file}:${add.line} (${add.jobId})`;
}

describe("GUARD: a job added again under a stored id says whether it replaces it", () => {
  test("the scanner reads the queue's callers, and what their options say", () => {
    // Every caller across the packages, not a handful.
    expect(ADDS.length).toBeGreaterThan(30);

    expect(
      ADDS.find((add: QueuedAdd) => {
        return add.file.endsWith("CustomNotificationChannelService.ts");
      }),
    ).toMatchObject({
      deduplicates: true,
      optionsBuiltElsewhere: false,
      replacesAStoredJob: true,
      neverChecks: false,
    });

    // "Read now": the sweep's options spread in, and replaceExisting.
    expect(
      ADDS.find((add: QueuedAdd) => {
        return add.file.endsWith("CloudConnectionScheduler.ts");
      }),
    ).toMatchObject({
      deduplicates: false,
      optionsBuiltElsewhere: true,
      replacesAStoredJob: true,
    });

    // A fresh id: an ObjectID made in the call.
    expect(
      ADDS.filter((add: QueuedAdd) => {
        return (
          add.file.endsWith(
            "Utils/DataObservability/DataObservabilityJobs.ts",
          ) &&
          add.deduplicates &&
          FRESH_ID.test(add.jobId)
        );
      }),
    ).toHaveLength(2);

    // A schedule never looks for a stored job, written shorthand or not.
    expect(
      ADDS.find((add: QueuedAdd) => {
        return add.file.endsWith("Workers/Utils/Cron.ts") && add.neverChecks;
      }),
    ).toBeDefined();

    // Telemetry's ids never repeat, and it says so with skipExistenceCheck.
    expect(
      ADDS.filter((add: QueuedAdd) => {
        return add.file.endsWith("TelemetryQueueService.ts");
      }).every((add: QueuedAdd) => {
        return add.neverChecks;
      }),
    ).toBe(true);
  });

  test("an add that replaces a stored job is in a file listed with why", () => {
    expect(
      ADDS.filter((add: QueuedAdd) => {
        return add.replacesAStoredJob && !REPLACES_A_STORED_JOB[add.file];
      }).map(where),
    ).toEqual([]);
  });

  test("a deduplicated add in a file listed as replacing passes replaceExisting: true", () => {
    expect(
      ADDS.filter((add: QueuedAdd) => {
        return (
          Boolean(REPLACES_A_STORED_JOB[add.file]) &&
          mayDeduplicate(add) &&
          !add.neverChecks &&
          !add.replacesAStoredJob
        );
      }).map(where),
    ).toEqual([]);
  });

  test("every other deduplicated add has an id that never repeats: fresh where it is built, or listed with why", () => {
    expect(
      ADDS.filter((add: QueuedAdd) => {
        return (
          mayDeduplicate(add) &&
          !add.neverChecks &&
          !add.replacesAStoredJob &&
          !FRESH_ID.test(add.jobId) &&
          !IDS_THAT_NEVER_REPEAT[add.file]
        );
      }).map(where),
    ).toEqual([]);
  });

  test("every listed file is still as it is listed", () => {
    const stale: Array<string> = [
      ...Object.keys(REPLACES_A_STORED_JOB).filter((file: string) => {
        return !ADDS.some((add: QueuedAdd) => {
          return add.file === file && add.replacesAStoredJob;
        });
      }),
      ...Object.keys(IDS_THAT_NEVER_REPEAT).filter((file: string) => {
        return !ADDS.some((add: QueuedAdd) => {
          return (
            add.file === file &&
            mayDeduplicate(add) &&
            !add.neverChecks &&
            !add.replacesAStoredJob &&
            !FRESH_ID.test(add.jobId)
          );
        });
      }),
      ...Object.keys(OPTIONS_BUILT_WITHOUT_DEDUPLICATION).filter(
        (file: string) => {
          return !ADDS.some((add: QueuedAdd) => {
            return add.file === file && add.optionsBuiltElsewhere;
          });
        },
      ),
    ];

    expect(stale).toEqual([]);
  });
});
