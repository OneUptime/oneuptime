import InstallationHealthUtil, {
  INSTALLATION_HEALTH_ADMIN_PATHS,
  INSTALLATION_HEALTH_GUIDES,
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import QueueFailedJobsHealthUtil, {
  AUDIT_LOG_WRITE_QUEUE_NAME,
  getQueueFailedJobsActionRoute,
  INSTALLATION_HEALTH_AUDIT_LOG_ENTRIES,
  parseQueueFailedJobsActionAnswer,
  QueueFailedJobsAction,
} from "../../../Types/InstallationHealth/QueueFailedJobsHealth";
import { InstallationHealthQueue } from "../../../Types/InstallationHealth/QueueWorkersHealth";
import { QueueName } from "../../../Server/Infrastructure/Queue";
import { slugifyMarkdownHeading } from "../../../Server/Types/MarkdownSlugify";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * #12933: a failed audit log write holds entries ClickHouse never stored,
 * kept nowhere else. While the audit log's queue keeps any, the doctor says
 * how many entries at least - each job holds one or more - and to retry
 * them once ClickHouse accepts inserts, on the first page of OneUptime
 * Health, where the finding offers Retry and Discard.
 */

function queue(
  name: string,
  failed: number | null | undefined,
): InstallationHealthQueue {
  return {
    name,
    waiting: 0,
    workers: 2,
    overdue: 0,
    ...(failed !== undefined ? { failed: failed } : {}),
  };
}

function facts(
  queues: Array<InstallationHealthQueue>,
  overrides: Partial<InstallationHealthFacts> = {},
): InstallationHealthFacts {
  return {
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: true,
    migrations: { pending: 0, failure: null },
    clickhouseDisks: [],
    queues,
    version: {
      current: "14.0.108",
      latest: "14.0.108",
      isUpdateAvailable: false,
      isUpdateCheckDisabled: false,
    },
    serverSetup: null,
    ...overrides,
  };
}

describe("the audit log entries ClickHouse could not store", () => {
  test("are named while the audit log's queue keeps failed jobs, with how many at least", () => {
    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.evaluate(
        facts([queue("Worker", 40), queue(AUDIT_LOG_WRITE_QUEUE_NAME, 12)]),
      );

    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatchObject({
      id: InstallationHealthFindingId.AuditLogEntriesNotStored,
      level: InstallationHealthLevel.Warn,
      title: "Audit log",
      words:
        INSTALLATION_HEALTH_WORDS[
          InstallationHealthFindingId.AuditLogEntriesNotStored
        ].words,
      sentence:
        "At least 12 audit log entries could not be stored in ClickHouse. Each is kept until it is retried or discarded.",
      fixSentence:
        "Once ClickHouse accepts inserts, retry them on the first page of OneUptime Health.",
      guidePath: INSTALLATION_HEALTH_GUIDES.auditLogEntriesNotStored,
      // Where the server did not say its edition, the queues page.
      adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.queues,
    });
    expect(findings[0]?.plurals?.["entries"]).toEqual({
      count: 12,
      ...INSTALLATION_HEALTH_AUDIT_LOG_ENTRIES,
    });
  });

  test("one entry is said as one", () => {
    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.evaluate(
        facts([queue(AUDIT_LOG_WRITE_QUEUE_NAME, 1)]),
      );

    expect(findings[0]?.sentence).toBe(
      "At least 1 audit log entry could not be stored in ClickHouse. Each is kept until it is retried or discarded.",
    );
  });

  test("say nothing while it keeps none, when its count was not read, or to a reader that does not count them", () => {
    for (const failed of [0, null, undefined]) {
      expect(
        InstallationHealthUtil.evaluate(
          facts([queue(AUDIT_LOG_WRITE_QUEUE_NAME, failed)]),
        ),
      ).toEqual([]);
    }

    // Another queue's failed jobs are the failures card's.
    expect(
      InstallationHealthUtil.evaluate(facts([queue("Worker", 90)])),
    ).toEqual([]);
  });

  test("link to the page whose finding offers Retry on the Community Edition, and to Background Queues on the Enterprise Edition", () => {
    const adminPath: (isEnterpriseEdition: boolean) => string | null = (
      isEnterpriseEdition: boolean,
    ): string | null => {
      return (
        InstallationHealthUtil.evaluate(
          facts([queue(AUDIT_LOG_WRITE_QUEUE_NAME, 3)], {
            isEnterpriseEdition: isEnterpriseEdition,
          }),
        )[0]?.adminPath || null
      );
    };

    expect(adminPath(false)).toBe(INSTALLATION_HEALTH_ADMIN_PATHS.overview);
    expect(adminPath(true)).toBe(INSTALLATION_HEALTH_ADMIN_PATHS.queues);
  });

  test("are read from the audit log's queue, as the server names it", () => {
    expect(AUDIT_LOG_WRITE_QUEUE_NAME).toBe(QueueName.AuditLogWrite);
    expect(
      QueueFailedJobsHealthUtil.getAuditLogWritesKept([
        { name: "Worker", failed: 7 },
        { name: AUDIT_LOG_WRITE_QUEUE_NAME, failed: 4.9 },
      ]),
    ).toBe(4);
  });

  test("the guide is a heading of the English docs page it names, which every edition serves", () => {
    // A Markdown heading: one to six #, then a space.
    const HEADING: RegExp = /^#{1,6} /;
    const [page, anchor] = INSTALLATION_HEALTH_GUIDES.auditLogEntriesNotStored
      .replace("/docs/", "")
      .split("#") as [string, string];
    const markdown: string = fs.readFileSync(
      path.resolve(
        __dirname,
        "../../../../App/FeatureSet/Docs/Content/en",
        `${page}.md`,
      ),
      "utf8",
    );
    const anchors: Array<string> = markdown
      .split("\n")
      .filter((line: string): boolean => {
        return HEADING.test(line);
      })
      .map((line: string): string => {
        return slugifyMarkdownHeading(line.replace(HEADING, ""));
      });

    expect(anchors).toContain(anchor);
  });
});

describe("what the retry and discard routes answer", () => {
  test("is read as the server sent it", () => {
    expect(
      parseQueueFailedJobsActionAnswer({
        queue: "AuditLogWrite",
        job: null,
        action: "retry",
        count: 12,
      }),
    ).toEqual({
      queue: "AuditLogWrite",
      job: null,
      action: QueueFailedJobsAction.Retry,
      count: 12,
    });
    expect(
      parseQueueFailedJobsActionAnswer({
        queue: "Workflow",
        job: "RunWorkflow:<id>",
        action: "discard",
        count: "3",
      }),
    ).toEqual({
      queue: "Workflow",
      job: "RunWorkflow:<id>",
      action: QueueFailedJobsAction.Discard,
      count: 3,
    });
  });

  test("is no answer without a queue or an action it knows, and a count that is none is 0", () => {
    expect(parseQueueFailedJobsActionAnswer(null)).toBeNull();
    expect(parseQueueFailedJobsActionAnswer([])).toBeNull();
    expect(
      parseQueueFailedJobsActionAnswer({ queue: "Worker", action: "delete" }),
    ).toBeNull();
    expect(
      parseQueueFailedJobsActionAnswer({ action: "retry", count: 1 }),
    ).toBeNull();
    expect(
      parseQueueFailedJobsActionAnswer({
        queue: "Worker",
        job: "",
        action: "retry",
        count: -2,
      }),
    ).toEqual({
      queue: "Worker",
      job: null,
      action: QueueFailedJobsAction.Retry,
      count: 0,
    });
  });

  test("the route names the queue, its letters kept as they are", () => {
    expect(
      getQueueFailedJobsActionRoute(
        "AuditLogWrite",
        QueueFailedJobsAction.Retry,
      ),
    ).toBe("/admin/health/queues/AuditLogWrite/failed-jobs/retry");
    expect(
      getQueueFailedJobsActionRoute("a b/c", QueueFailedJobsAction.Discard),
    ).toBe("/admin/health/queues/a%20b%2Fc/failed-jobs/discard");
  });
});
