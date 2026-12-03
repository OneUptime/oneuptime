import { ServerLogRetentionOfTable } from "../../../Server/Services/DatabaseService";
import { LogRetentionKind } from "../../../Types/Retention/LogRetention";
import { describe, expect, jest, test } from "@jest/globals";
import { FindOperator } from "typeorm";

/*
 * THE LOG SERVICES LOAD OVER A FAKE OF DATABASESERVICE (#12202).
 *
 * Suites that test without a database replace DatabaseService with a fake
 * of their own, and every service they import is built over that fake as
 * its module loads. The log services' constructors used to call two hooks
 * of DatabaseService that such fakes did not have
 * (hardDeleteItemsOlderThanServerLogRetention, onlyPurgeByAgeRowsWhere),
 * and every suite whose imports reached one failed before it ran a test.
 * They override a getter and a method instead (serverLogRetention,
 * getRowsPurgedByAge), so a fake that answers only the hooks a constructor
 * may call (DatabaseServiceFakesGuard) builds every one of them - and they
 * still say what they hold, since an override needs nothing of the class
 * beneath it.
 */
jest.mock("../../../Server/Services/DatabaseService", () => {
  return {
    __esModule: true,
    // Only the hooks a service's constructor may call.
    default: class DatabaseServiceFake {
      public hardDeleteItemsOlderThanInDays(): void {}
      public keepRowsOnDeleteByQuery(): void {}
      public setDoNotAllowDelete(): void {}
    },
  };
});

// A query on the log's columns, as getRowsPurgedByAge returns it.
type RowsQuery = Record<string, unknown>;

interface LogService {
  serverLogRetention: ServerLogRetentionOfTable | null;
  getRowsPurgedByAge?: () => RowsQuery | null;
}

// Each log service, by its module, and the kind of log its table holds.
const LOG_SERVICES: Array<[string, LogRetentionKind]> = [
  ["CallLogService", LogRetentionKind.NotificationLogs],
  ["EmailLogService", LogRetentionKind.NotificationLogs],
  ["PushNotificationLogService", LogRetentionKind.NotificationLogs],
  ["SmsLogService", LogRetentionKind.NotificationLogs],
  ["TelegramLogService", LogRetentionKind.NotificationLogs],
  ["WebhookLogService", LogRetentionKind.NotificationLogs],
  ["WhatsAppLogService", LogRetentionKind.NotificationLogs],
  ["WorkspaceNotificationLogService", LogRetentionKind.NotificationLogs],
  ["DataPipelineRunService", LogRetentionKind.RunLogs],
  ["LlmLogService", LogRetentionKind.RunLogs],
  ["OnCallDutyPolicyExecutionLogService", LogRetentionKind.RunLogs],
  ["UserOnCallLogService", LogRetentionKind.RunLogs],
  ["WorkflowLogService", LogRetentionKind.RunLogs],
];

async function loadService(module: string): Promise<LogService> {
  const loaded: { default: LogService } = (await import(
    `../../../Server/Services/${module}`
  )) as { default: LogService };

  return loaded.default;
}

// The values a QueryHelper.notInOrNull operator leaves out.
function leftOut(query: RowsQuery | null, column: string): Array<string> {
  const operator: FindOperator<unknown> = (
    query as Record<string, FindOperator<unknown>>
  )[column]!;

  return Object.values(operator.objectLiteralParameters!)[0] as Array<string>;
}

describe("the log services over a fake of DatabaseService", () => {
  test.each(LOG_SERVICES)(
    "%s loads, and says its table holds %s",
    async (module: string, kind: LogRetentionKind) => {
      const service: LogService = await loadService(module);

      expect(service.serverLogRetention).toEqual({
        kind: kind,
        columnName: "createdAt",
      });
    },
  );

  test("the workflow runs and on-call runs still say which rows the purge may take", async () => {
    const workflowRuns: LogService = await loadService("WorkflowLogService");
    const onCallRuns: LogService = await loadService(
      "OnCallDutyPolicyExecutionLogService",
    );

    expect(
      leftOut(workflowRuns.getRowsPurgedByAge!(), "workflowStatus"),
    ).toEqual(["Scheduled", "Running", "Waiting"]);
    expect(leftOut(onCallRuns.getRowsPurgedByAge!(), "status")).toEqual([
      "Waiting",
      "Scheduled",
      "Started",
      "Executing",
    ]);
  });
});
