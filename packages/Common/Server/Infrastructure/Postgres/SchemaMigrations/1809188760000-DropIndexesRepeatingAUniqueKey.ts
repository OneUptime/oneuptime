import OnlineDdl from "../OnlineDdl";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration (issue #12209) after the
 * decorators below came off the models. Each index repeats a unique key on
 * the same column, whose own index serves every read it served:
 *
 *   - an @Index() beside `unique: true` - the slug of Project, User, Team,
 *     StatusPage, Incident, MonitorGroup, MonitorTemplate, IncidentTemplate,
 *     ScheduledMaintenance, ScheduledMaintenanceTemplate, OnCallDutyPolicy,
 *     OnCallDutyPolicySchedule, ServiceLevelObjective, IncomingCallPolicy and
 *     CustomRole, and EmailVerificationToken's token: a plain index on the
 *     column the unique key (UQ_...) indexes already;
 *   - an @Index({ unique: true }) beside `unique: true` - the refresh token of
 *     UserSession, DashboardPrivateUserSession, FormPrivateUserSession and
 *     StatusPagePrivateUserSession, and EnterpriseLicense's key: two unique
 *     indexes on one column, each checked on every insert. The unique key
 *     stays.
 *
 * Each cost an index entry on every insert and every update that is not HOT
 * (a session's refresh token changes at every refresh), and its own vacuum
 * and memory.
 *
 * Dropped online (DROP INDEX CONCURRENTLY), outside a transaction: a plain
 * DROP INDEX takes ACCESS EXCLUSIVE on its table and queues every read and
 * write behind it. Safe to run again after a stop part way: an index already
 * gone is left gone. DropRedundantIndexesPostgres plans each read these
 * served, on Postgres, before and after; RedundantIndexesGuard keeps new
 * ones out of the models.
 */
export class DropIndexesRepeatingAUniqueKey1809188760000
  implements MigrationInterface
{
  public name: string = "DropIndexesRepeatingAUniqueKey1809188760000";

  // DROP INDEX CONCURRENTLY runs outside a transaction.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_70f42c60b74c0e931f0d599f03"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_38f5c1d2bf0743a868288fc8e6"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_fcdfc85e8e6b0a1f8128ce572a"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_68884a658e2c47f67c9b2dd9af"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_44d0705ce05869f58c0cca1976"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_4cf5977515ca677e569942fb09"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_ba02350ab59adf11ab31bfba09"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_eb410c8eb2e2eadfa5880936fe"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_0b9be65878363ad07f47bd31d4"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_e0d4bcb3e28628a47b8b55ead8"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_f2f09fcba2e6eabe61d16aa242"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_0817e87f2e8de1019a09b1eb60"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_d4275b95dc55a9d348c42936cc"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_9fe9e55006c2a1f26727e479ab"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_04092730e7f93ee58b544f484c"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_5242e2cffd7f4050e6189e569d"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_d35e76999092d8a16a66e84c17"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_12ce827a16d121bf6719260b8a"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_d66bd8342b0005c7192bdb17ef"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_389395798bdc01f66af7f579a9"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_1130eb9f1840da135a643bf809"`,
    );
  }

  /*
   * TypeORM reverts a migration inside a transaction whatever its
   * `transaction` says, where an index cannot be built online, so each
   * build is a plain one, as generated.
   */
  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `CREATE UNIQUE INDEX "IDX_1130eb9f1840da135a643bf809" ON "DashboardPrivateUserSession" ("refreshToken") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_389395798bdc01f66af7f579a9" ON "ScheduledMaintenanceTemplate" ("slug") `,
    );
    await queryRunner.query(
      `CREATE UNIQUE INDEX "IDX_d66bd8342b0005c7192bdb17ef" ON "UserSession" ("refreshToken") `,
    );
    await queryRunner.query(
      `CREATE UNIQUE INDEX "IDX_12ce827a16d121bf6719260b8a" ON "StatusPagePrivateUserSession" ("refreshToken") `,
    );
    await queryRunner.query(
      `CREATE UNIQUE INDEX "IDX_d35e76999092d8a16a66e84c17" ON "EnterpriseLicense" ("licenseKey") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_5242e2cffd7f4050e6189e569d" ON "IncomingCallPolicy" ("slug") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_04092730e7f93ee58b544f484c" ON "MonitorGroup" ("slug") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_9fe9e55006c2a1f26727e479ab" ON "IncidentTemplate" ("slug") `,
    );
    await queryRunner.query(
      `CREATE UNIQUE INDEX "IDX_d4275b95dc55a9d348c42936cc" ON "FormPrivateUserSession" ("refreshToken") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_0817e87f2e8de1019a09b1eb60" ON "EmailVerificationToken" ("token") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_f2f09fcba2e6eabe61d16aa242" ON "OnCallDutyPolicySchedule" ("slug") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_e0d4bcb3e28628a47b8b55ead8" ON "ScheduledMaintenance" ("slug") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_0b9be65878363ad07f47bd31d4" ON "CustomRole" ("slug") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_eb410c8eb2e2eadfa5880936fe" ON "Incident" ("slug") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_ba02350ab59adf11ab31bfba09" ON "ServiceLevelObjective" ("slug") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_4cf5977515ca677e569942fb09" ON "StatusPage" ("slug") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_44d0705ce05869f58c0cca1976" ON "MonitorTemplate" ("slug") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_68884a658e2c47f67c9b2dd9af" ON "OnCallDutyPolicy" ("slug") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_fcdfc85e8e6b0a1f8128ce572a" ON "Team" ("slug") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_38f5c1d2bf0743a868288fc8e6" ON "Project" ("slug") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_70f42c60b74c0e931f0d599f03" ON "User" ("slug") `,
    );
  }
}
