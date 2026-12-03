import OnlineDdl from "../OnlineDdl";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated for the model (TypeORM's migration:generate statement): the
 * index of the GitHub runs still owed their answer, by when they finished.
 * AIAgent:ReportGitHubRunOutcomes reads them every minute, the longest
 * waiting first (#12369, GitHubRunReply.findRunsAwaitingReport).
 *
 * Without it, that read went through every code run in AIRun to find the
 * few still waiting. With it, it reads those few: a run leaves the index
 * when its thread is answered or marked unanswerable, so the index holds
 * the runs in flight and the ones not yet answered, whatever the number
 * answered before. Production reviews carry a GitHub context too, but are
 * not answered this way: the task types keep them out.
 *
 * AIRun already holds data, so the index is built online
 * (Docs/migrations/README.md): CONCURRENTLY, blocking no read or write. The
 * name and definition are the generated ones, so the drift check still
 * matches.
 */
export class AddGitHubRunsAwaitingReportIndex1809188680000
  implements MigrationInterface
{
  public name: string = "AddGitHubRunsAwaitingReportIndex1809188680000";

  // CREATE INDEX CONCURRENTLY runs outside a transaction.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_9fbe9136e250ffab4db732267b" ON "AIRun" ("completedAt") WHERE "codeFixTaskType" IN ('GitHubIssueFix', 'GitHubPullRequestRevision', 'GitHubPullRequestReview') AND ("taskContext" -> 'github') IS NOT NULL AND ("taskContext" #>> '{github,reportedToGitHubAt}') IS NULL AND "deletedAt" IS NULL`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_9fbe9136e250ffab4db732267b"`,
    );
  }
}
