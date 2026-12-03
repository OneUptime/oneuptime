import OnlineDdl from "../OnlineDdl";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Every project's alerts by age (issue #12203): how the hourly
 * Monitor:TrimAgedStoredChecks finds the alerts whose check has been kept in
 * full long enough (AgedStoredChecks), from where its last run stopped,
 * without reading the whole table. "Alert" had an index on ("projectId",
 * "createdAt") only, which serves one project's alerts.
 *
 * Built online (CREATE INDEX CONCURRENTLY via OnlineDdl), outside a
 * transaction, so alerts are opened and changed while it builds. down()
 * keeps the generated DROP INDEX: TypeORM reverts a migration in a
 * transaction whatever it says.
 */
export class AddAlertCreatedAtIndex1809188520000 implements MigrationInterface {
  public name: string = "AddAlertCreatedAtIndex1809188520000";

  // CREATE INDEX CONCURRENTLY cannot run inside a transaction.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_c995c4c2ae4e76938782735439" ON "Alert" ("createdAt") `,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `DROP INDEX "public"."IDX_c995c4c2ae4e76938782735439"`,
    );
  }
}
