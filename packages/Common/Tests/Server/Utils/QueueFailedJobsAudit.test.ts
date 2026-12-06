import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import InstanceHealthLog, {
  InstanceHealthLogEventType,
  InstanceHealthLogStatus,
} from "../../../Models/DatabaseModels/InstanceHealthLog";
import InstanceHealthLogService from "../../../Server/Services/InstanceHealthLogService";
import ConfigLogLevel from "../../../Server/Types/ConfigLogLevel";
import logger from "../../../Server/Utils/Logger";
import QueueFailedJobsAudit from "../../../Server/Utils/QueueFailedJobsAudit";
import { QueueFailedJobsAction } from "../../../Types/InstallationHealth/QueueFailedJobsHealth";
import {
  getInstanceHealthLogEnglish,
  parseInstanceHealthLogWords,
} from "../../../Types/InstallationHealth/InstanceHealthLogWords";
import { messageOfPrintedLine } from "../../Helpers/PrintedLogLine";

/*
 * THE AUDIT TRAIL OF FAILED JOBS RETRIED OR DISCARDED (#12933): who did it,
 * to which queue's jobs - every one, or one job's - and how many, in
 * OneUptime Health > Instance Logs and in the server's log at every
 * LOG_LEVEL but OFF.
 */

let rows: Array<InstanceHealthLog>;
let printed: Array<string>;

beforeEach(() => {
  rows = [];
  printed = [];

  jest
    .spyOn(InstanceHealthLogService, "create")
    .mockImplementation((async (data: {
      data: InstanceHealthLog;
    }): Promise<InstanceHealthLog> => {
      rows.push(data.data);
      return data.data;
    }) as never);

  jest
    .spyOn(console, "info")
    .mockImplementation((...args: Array<unknown>): void => {
      printed.push(messageOfPrintedLine(args[0]));
    });

  // An install at ERROR still says who retried which jobs.
  jest
    .spyOn(logger, "getConfiguredLogLevel")
    .mockReturnValue(ConfigLogLevel.ERROR);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("Instance Logs records", () => {
  test("a retry of every failed job of a queue: who, which queue, how many", async () => {
    await QueueFailedJobsAudit.record({
      answer: {
        queue: "AuditLogWrite",
        job: null,
        action: QueueFailedJobsAction.Retry,
        count: 12,
      },
      userId: "admin-1",
    });

    const message: string =
      "Master admin admin-1 retried 12 failed jobs of the AuditLogWrite queue: each runs once more.";

    expect(rows).toHaveLength(1);
    expect(rows[0]!.eventType).toBe(
      InstanceHealthLogEventType.FailedJobsRetried,
    );
    expect(rows[0]!.status).toBe(InstanceHealthLogStatus.Succeeded);
    expect(rows[0]!.message).toBe(message);
    expect(rows[0]!.metadata).toEqual({
      action: "retry",
      queue: "AuditLogWrite",
      job: null,
      count: 12,
      byUserId: "admin-1",
    });
    expect(rows[0]!.completedAt).toBeInstanceOf(Date);
    expect(printed).toEqual([message]);

    // The words it keeps, which Instance Logs writes in the reader's language (#12803), say the same.
    expect(
      getInstanceHealthLogEnglish(
        parseInstanceHealthLogWords(
          rows[0]!.messageTemplate,
          rows[0]!.messageValues,
        )!,
      ),
    ).toBe(message);
  });

  test("a discard of one job's failed jobs, and one job said as one", async () => {
    await QueueFailedJobsAudit.record({
      answer: {
        queue: "Workflow",
        job: "RunWorkflow:<id>",
        action: QueueFailedJobsAction.Discard,
        count: 1,
      },
      userId: "admin-2",
    });

    expect(rows).toHaveLength(1);
    expect(rows[0]!.eventType).toBe(
      InstanceHealthLogEventType.FailedJobsDiscarded,
    );
    expect(rows[0]!.message).toBe(
      "Master admin admin-2 discarded 1 failed RunWorkflow:<id> job of the Workflow queue: each was removed with its data.",
    );
    expect(rows[0]!.metadata).toEqual(
      expect.objectContaining({ job: "RunWorkflow:<id>", count: 1 }),
    );
  });

  test("a master admin whose id is not known", async () => {
    await QueueFailedJobsAudit.record({
      answer: {
        queue: "Worker",
        job: null,
        action: QueueFailedJobsAction.Discard,
        count: 3,
      },
      userId: null,
    });

    expect(rows[0]!.message).toBe(
      "A master admin discarded 3 failed jobs of the Worker queue: each was removed with its data.",
    );
    expect(rows[0]!.metadata).toEqual(
      expect.objectContaining({ byUserId: null }),
    );
  });
});
