import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import ts from "typescript";

/*
 * A JOB'S findAllBy HAS A LIMIT, OR READS IN THE ORDER OF THE PRIMARY KEY
 * (#12192).
 *
 * findAllBy reads every row a query matches, 10,000 at a time. In the order
 * of the primary key alone (`sort: { _id }`) each page after the first is
 * read past the last id of the one before. In any other order - and with
 * none, newest first - each page is read past an OFFSET: Postgres reads
 * again, and drops, every row before it, so N rows past 10,000 cost
 * N^2 / 20,000 row visits, every time the job runs. A job reads on its own
 * clock, however large the server has grown.
 *
 * Read from the syntax trees of the code that runs on a schedule: the App's
 * Workers jobs, nginx's jobs, ee/Server's (where ee/ is checked out), and
 * the Common modules below that a job runs. Each findAllBy call there names
 * a `limit`, or sorts by `_id` alone - or its file is listed below with how
 * many such calls it had when this was written. A job whose order matters
 * to it pages by its own key; one that need not hold every row at once
 * streams them (forEachBatchByKeyset).
 *
 * The list only shrinks: a file with fewer such calls than listed fails
 * until its number is lowered.
 */

const APP_DIRECTORY: string = path.join(__dirname, "..", "..");
const REPOSITORY_DIRECTORY: string = path.join(APP_DIRECTORY, "..", "..");
const HAS_EE: boolean = fs.existsSync(path.join(REPOSITORY_DIRECTORY, "ee"));

// Every file of these runs on a schedule.
const JOB_DIRECTORIES: Array<string> = [
  "packages/App/FeatureSet/Workers/Jobs",
  "packages/Nginx/Jobs",
];

// ee/Server's files that register a job, or sit in a Jobs directory.
const EE_SERVER_DIRECTORY: string = "ee/Server";

// Common modules a job runs, each read on its own schedule.
const COMMON_MODULES_JOBS_RUN: Array<string> = [
  "packages/Common/Server/Utils/OnCall/OnCallShiftReminderRunner.ts",
];

/*
 * Files with findAllBy calls that name no limit and sort by more than
 * `_id`, and how many, when #12192 was done.
 */
const UNBOUNDED_READS_WHEN_WRITTEN: Record<string, number> = {
  "packages/App/FeatureSet/Workers/Jobs/Announcement/SendNotificationToSubscribers.ts": 3,
  "packages/App/FeatureSet/Workers/Jobs/DataObservability/DataObservabilityJobs.ts": 1,
  "packages/App/FeatureSet/Workers/Jobs/Incident/SendNotificationToSubscribers.ts": 2,
  "packages/App/FeatureSet/Workers/Jobs/Incident/SendPostmortemNotificationToSubscribers.ts": 1,
  "packages/App/FeatureSet/Workers/Jobs/IncidentEpisode/SendNotificationToSubscribers.ts": 2,
  "packages/App/FeatureSet/Workers/Jobs/NetworkDeviceDiscovery/RequeueRecurringScans.ts": 4,
  "packages/App/FeatureSet/Workers/Jobs/OnCallDutyPolicy/BackfillNotificationRulesForNewSeverities.ts": 4,
  "packages/App/FeatureSet/Workers/Jobs/ScheduledMaintenance/ScheduleRecurringEvents.ts": 2,
  "packages/App/FeatureSet/Workers/Jobs/ScheduledMaintenance/SendNotificationToSubscribers.ts": 2,
  "packages/App/FeatureSet/Workers/Jobs/ScheduledMaintenance/SendSubscriberRemindersOnEventScheduled.ts": 1,
  "packages/App/FeatureSet/Workers/Jobs/ScheduledMaintenancePublicNote/SendNotificationToSubscribers.ts": 2,
  "packages/App/FeatureSet/Workers/Jobs/ScheduledMaintenanceStateTimeline/SendNotificationToSubscribers.ts": 1,
  "packages/App/FeatureSet/Workers/Jobs/StatusPage/SendReportsToSubscribers.ts": 1,
  "packages/Nginx/Jobs/AcmeWriteCertificates.ts": 3,
  "packages/Nginx/Jobs/WriteCustomCertsToDisk.ts": 3,
  "ee/Server/Billing/Jobs/PopulatePlanNameInProject.ts": 1,
  "ee/Server/Billing/Jobs/SendDailyEmailsToOwnersIfSubscriptionIsOverdue.ts": 2,
  "ee/Server/Billing/Jobs/UpdateTeamMembersIfNull.ts": 1,
};

const SKIPPED_DIRECTORIES: Array<string> = [
  "node_modules",
  "build",
  "dist",
  "Tests",
];

function codeFiles(directory: string): Array<string> {
  if (!fs.existsSync(directory)) {
    return [];
  }

  return fs
    .readdirSync(directory, { withFileTypes: true })
    .flatMap((entry: fs.Dirent): Array<string> => {
      const full: string = path.join(directory, entry.name);

      if (entry.isDirectory()) {
        return SKIPPED_DIRECTORIES.includes(entry.name) ? [] : codeFiles(full);
      }

      return entry.name.endsWith(".ts") ? [full] : [];
    });
}

function relative(file: string): string {
  return path.relative(REPOSITORY_DIRECTORY, file).split(path.sep).join("/");
}

function propertyNamed(
  options: ts.ObjectLiteralExpression,
  name: string,
): ts.ObjectLiteralElementLike | undefined {
  return options.properties.find(
    (property: ts.ObjectLiteralElementLike): boolean => {
      return (
        property.name !== undefined &&
        (ts.isIdentifier(property.name) || ts.isStringLiteral(property.name)) &&
        property.name.text === name
      );
    },
  );
}

// Whether a sort orders by the primary key alone: `{ _id: ... }`.
function sortsByKeyAlone(
  sort: ts.ObjectLiteralElementLike | undefined,
): boolean {
  if (
    !sort ||
    !ts.isPropertyAssignment(sort) ||
    !ts.isObjectLiteralExpression(sort.initializer)
  ) {
    return false;
  }

  const properties: ts.NodeArray<ts.ObjectLiteralElementLike> =
    sort.initializer.properties;

  return (
    properties.length === 1 &&
    properties[0]!.name !== undefined &&
    (ts.isIdentifier(properties[0]!.name) ||
      ts.isStringLiteral(properties[0]!.name)) &&
    properties[0]!.name.text === "_id"
  );
}

interface FindAllByCall {
  line: number;
  // Names a limit, or sorts by the primary key alone.
  isBounded: boolean;
}

interface ReadFile {
  file: string;
  registersJob: boolean;
  findAllByCalls: Array<FindAllByCall>;
}

function readFile(file: string): ReadFile {
  const sourceFile: ts.SourceFile = ts.createSourceFile(
    file,
    fs.readFileSync(file, "utf8"),
    ts.ScriptTarget.Latest,
    true,
  );
  const findAllByCalls: Array<FindAllByCall> = [];
  let registersJob: boolean = false;

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    if (ts.isCallExpression(node)) {
      const callee: ts.Expression = node.expression;

      if (
        ts.isIdentifier(callee) &&
        (callee.text === "RunCron" || callee.text === "BasicCron")
      ) {
        registersJob = true;
      }

      if (
        ts.isPropertyAccessExpression(callee) &&
        callee.name.text === "findAllBy"
      ) {
        const options: ts.Expression | undefined = node.arguments[0];

        // Options the reader cannot see are taken as unbounded.
        const isBounded: boolean =
          options !== undefined &&
          ts.isObjectLiteralExpression(options) &&
          (propertyNamed(options, "limit") !== undefined ||
            sortsByKeyAlone(propertyNamed(options, "sort")));

        findAllByCalls.push({
          line:
            sourceFile.getLineAndCharacterOfPosition(node.getStart()).line + 1,
          isBounded,
        });
      }
    }

    ts.forEachChild(node, visit);
  };

  visit(sourceFile);

  return { file: relative(file), registersJob, findAllByCalls };
}

function jobFiles(): Array<ReadFile> {
  const files: Array<ReadFile> = [
    ...JOB_DIRECTORIES.flatMap((directory: string): Array<string> => {
      return codeFiles(path.join(REPOSITORY_DIRECTORY, directory));
    }).map(readFile),
    ...COMMON_MODULES_JOBS_RUN.map((file: string): ReadFile => {
      return readFile(path.join(REPOSITORY_DIRECTORY, file));
    }),
  ];

  if (HAS_EE) {
    files.push(
      ...codeFiles(path.join(REPOSITORY_DIRECTORY, EE_SERVER_DIRECTORY))
        .map(readFile)
        .filter((read: ReadFile): boolean => {
          return read.registersJob || read.file.split("/").includes("Jobs");
        }),
    );
  }

  return files;
}

const FILES: Array<ReadFile> = jobFiles();

function unboundedCallsOf(read: ReadFile): Array<FindAllByCall> {
  return read.findAllByCalls.filter((call: FindAllByCall): boolean => {
    return !call.isBounded;
  });
}

describe("a job's findAllBy has a limit, or reads in the order of the primary key (#12192)", () => {
  test("the jobs are read", () => {
    // About 300 files when this was written (with ee/).
    expect(FILES.length).toBeGreaterThan(HAS_EE ? 290 : 270);

    expect(
      FILES.some((read: ReadFile): boolean => {
        return read.file.endsWith("Nginx/Jobs/AcmeWriteCertificates.ts");
      }),
    ).toBe(true);

    // The reads #12192 moved to the order of the key are seen as bounded.
    for (const file of [
      "packages/App/FeatureSet/Workers/Jobs/OnCallDutyPolicy/WeeklyReadinessDigest.ts",
      "packages/Common/Server/Utils/OnCall/OnCallShiftReminderRunner.ts",
    ]) {
      const read: ReadFile | undefined = FILES.find((candidate: ReadFile) => {
        return candidate.file === file;
      });

      expect(read).toBeDefined();
      expect(read!.findAllByCalls.length).toBeGreaterThan(0);
      expect(unboundedCallsOf(read!)).toEqual([]);
    }
  });

  test("a findAllBy in a job names a limit or sorts by `_id` alone, or its file is listed", () => {
    const offenders: Array<string> = FILES.flatMap(
      (read: ReadFile): Array<string> => {
        const unbounded: Array<FindAllByCall> = unboundedCallsOf(read);
        const allowed: number = UNBOUNDED_READS_WHEN_WRITTEN[read.file] || 0;

        if (unbounded.length <= allowed) {
          return [];
        }

        return [
          `${read.file}: ${unbounded.length} findAllBy call(s) with no limit and not sorted by _id alone (lines ${unbounded
            .map((call: FindAllByCall): number => {
              return call.line;
            })
            .join(", ")}), ${allowed} allowed`,
        ];
      },
    );

    expect(offenders).toEqual([]);
  });

  test("the list holds each file's number as it is now: it only shrinks", () => {
    const stale: Array<string> = Object.entries(
      UNBOUNDED_READS_WHEN_WRITTEN,
    ).flatMap(([file, allowed]: [string, number]): Array<string> => {
      if (file.startsWith("ee/") && !HAS_EE) {
        return [];
      }

      const read: ReadFile | undefined = FILES.find((candidate: ReadFile) => {
        return candidate.file === file;
      });
      const unbounded: number = read ? unboundedCallsOf(read).length : 0;

      return unbounded < allowed
        ? [`${file}: listed with ${allowed}, now ${unbounded}`]
        : [];
    });

    expect(stale).toEqual([]);
  });
});
