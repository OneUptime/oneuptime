import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * When a new incident or alert episode's create started its on-call
 * policies (#12531, Server/Utils/OnCall/OnCallPoliciesStart), as
 * AddOnCallPoliciesStartedAt1809188590000 records it for an incident or an
 * alert. It is claimed before anything is paged, so a later run of the
 * episode's create steps - its follow-up job taking over from a server that
 * stopped part-way - pages only the policies that have not run for it.
 * Nullable, with no default and no index: adding it rewrites neither table,
 * and it is only ever read through the row's primary key.
 *
 * The statements are the ones npm run generate-postgres-migration writes.
 */
export class AddEpisodeOnCallPoliciesStartedAt1809188940000
  implements MigrationInterface
{
  public name: string = "AddEpisodeOnCallPoliciesStartedAt1809188940000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "IncidentEpisode" ADD "onCallPoliciesStartedAt" TIMESTAMP WITH TIME ZONE`,
    );
    await queryRunner.query(
      `ALTER TABLE "AlertEpisode" ADD "onCallPoliciesStartedAt" TIMESTAMP WITH TIME ZONE`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "AlertEpisode" DROP COLUMN "onCallPoliciesStartedAt"`,
    );
    await queryRunner.query(
      `ALTER TABLE "IncidentEpisode" DROP COLUMN "onCallPoliciesStartedAt"`,
    );
  }
}
