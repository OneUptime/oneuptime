import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * When a new incident's or alert's create started its on-call policies
 * (#12323, Server/Utils/OnCall/OnCallPoliciesStart). It is claimed before
 * anything is paged, so a later run of the record's create steps - the
 * follow-up job taking over from a server that stopped part-way - pages
 * only the policies that have not run for it. Nullable, with no default and
 * no index: adding it rewrites neither table, and it is only ever read
 * through the row's primary key.
 */
export class AddOnCallPoliciesStartedAt1809188590000
  implements MigrationInterface
{
  public name: string = "AddOnCallPoliciesStartedAt1809188590000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "Incident" ADD "onCallPoliciesStartedAt" TIMESTAMP WITH TIME ZONE`,
    );
    await queryRunner.query(
      `ALTER TABLE "Alert" ADD "onCallPoliciesStartedAt" TIMESTAMP WITH TIME ZONE`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "Alert" DROP COLUMN "onCallPoliciesStartedAt"`,
    );
    await queryRunner.query(
      `ALTER TABLE "Incident" DROP COLUMN "onCallPoliciesStartedAt"`,
    );
  }
}
