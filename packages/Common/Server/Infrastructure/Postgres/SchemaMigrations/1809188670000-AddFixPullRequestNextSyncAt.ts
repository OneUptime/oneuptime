import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * When AIAgent:SyncPullRequestStates next reads a pull request of OneUptime's
 * AI agent from its host (#12368). GitHub's pull request webhook says when
 * one merges or closes, so the sweep reads each open one on GitHub once a
 * day besides, and one on another host every run, as before. Empty means
 * now: every open one is read on the sweep's next run.
 *
 * A nullable column with no default: Postgres adds it without rewriting a
 * row.
 */
export class AddFixPullRequestNextSyncAt1809188670000
  implements MigrationInterface
{
  public name: string = "AddFixPullRequestNextSyncAt1809188670000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "AIAgentTaskPullRequest" ADD "nextSyncAt" TIMESTAMP WITH TIME ZONE`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "AIAgentTaskPullRequest" DROP COLUMN "nextSyncAt"`,
    );
  }
}
