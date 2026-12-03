import { IsBillingEnabled } from "../EnvironmentConfig";
import { LogRetentionKind } from "../../Types/Retention/LogRetention";
import DatabaseService, { ServerLogRetentionOfTable } from "./DatabaseService";
import Model from "../../Models/DatabaseModels/WorkflowLog";
import ObjectID from "../../Types/ObjectID";
import WorkflowStatus from "../../Types/Workflow/WorkflowStatus";
import Query from "../Types/Database/Query";
import QueryHelper from "../Types/Database/QueryHelper";
import { UpdateQueryBuilder } from "typeorm";

/*
 * A run still in flight: Scheduled to run, Running, or Waiting for a Sleep to
 * resume it. Resuming a run reads its row (RunWorkflow), and Sleeps in a row
 * keep a run waiting longer than any retention, so the purge by age leaves it
 * however old it is. Workflow:TimeoutJobs ends a run stuck in any of them.
 */
export const WORKFLOW_RUN_IN_FLIGHT_STATUSES: ReadonlyArray<WorkflowStatus> = [
  WorkflowStatus.Scheduled,
  WorkflowStatus.Running,
  WorkflowStatus.Waiting,
];

export class Service extends DatabaseService<Model> {
  public constructor() {
    super(Model);
    if (IsBillingEnabled) {
      this.hardDeleteItemsOlderThanInDays("createdAt", 30);
    }
  }

  // A self-hosted server keeps them as long as its admin sets for run logs (#12202).
  public override get serverLogRetention(): ServerLogRetentionOfTable {
    return {
      kind: LogRetentionKind.RunLogs,
      columnName: "createdAt",
    };
  }

  // A run still in flight stays, however old (WORKFLOW_RUN_IN_FLIGHT_STATUSES).
  public override getRowsPurgedByAge(): Query<Model> {
    return {
      workflowStatus: QueryHelper.notInOrNull([
        ...WORKFLOW_RUN_IN_FLIGHT_STATUSES,
      ]),
    };
  }

  /*
   * Atomically mark a timed-out WorkflowLog as Error and append a single line
   * to `logs` in Postgres without selecting potentially multi-megabyte `logs`
   * TEXT blobs into worker memory.
   */
  public async markTimedOutWithoutSelectingLogs(data: {
    id: ObjectID;
    logLine: string;
    completedAt?: Date | undefined;
    clearResumeState?: boolean | undefined;
    expectedStatus?: WorkflowStatus | undefined;
  }): Promise<void> {
    const setValues: Record<string, unknown> = {
      workflowStatus: WorkflowStatus.Error,
      logs: (): string => {
        return `COALESCE("logs", '') || :logSuffix`;
      },
    };

    if (data.completedAt) {
      setValues["completedAt"] = data.completedAt;
    }

    if (data.clearResumeState) {
      setValues["resumeData"] = null;
      setValues["resumeAt"] = null;
    }

    const queryBuilder: UpdateQueryBuilder<Model> = this.getRepository()
      .createQueryBuilder()
      .update(Model)
      .set(setValues as never)
      .where("_id = :id", {
        id: data.id.toString(),
        logSuffix: data.logLine,
      });

    if (data.expectedStatus) {
      queryBuilder.andWhere('"workflowStatus" = :expectedStatus', {
        expectedStatus: data.expectedStatus,
      });
    }

    await queryBuilder.execute();
  }
}
export default new Service();
