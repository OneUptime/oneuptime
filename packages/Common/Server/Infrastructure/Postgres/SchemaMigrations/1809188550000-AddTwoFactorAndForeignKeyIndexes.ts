import OnlineDdl from "../OnlineDdl";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Indexes for reads that went through whole tables (issue #12206):
 *
 *   - "UserTotpAuth" and "UserWebAuthn" by "userId". Each sign-in with
 *     two-factor authentication reads the person's authenticators, as do
 *     re-authentication and the clearing of sign-in settings, and deleting a
 *     user deletes theirs (ON DELETE CASCADE). Each table had its primary
 *     key alone. ("UserTwoFactorBackupCode" has ("userId", "codeHash").)
 *   - "UserOnCallLog" by ("userId", "createdAt"): a person's On-Call Logs,
 *     newest first, and deleting a user.
 *   - The foreign keys into growing logs that the database clears when the
 *     row they name is deleted (ON DELETE SET NULL): a team, an on-call
 *     schedule, a monitor, an exception, an escalation rule, a threat
 *     intelligence feed, a security event connection or a playbook run.
 *     Without an index each such delete read the whole table, inside the
 *     delete. Partial (WHERE ... IS NOT NULL): the database's own query for
 *     them, `$1 = "column"`, only ever matches a row that names one, so a
 *     row that names none costs no entry.
 *
 * Every table already holds data, and the on-call logs are written with
 * each page sent, so each index is built online (CREATE INDEX CONCURRENTLY
 * via OnlineDdl), outside a transaction, exactly as TypeORM generated it.
 * down() keeps the generated DROP INDEX: TypeORM reverts a migration in a
 * transaction whatever it says.
 */
export class AddTwoFactorAndForeignKeyIndexes1809188550000
  implements MigrationInterface
{
  public name: string = "AddTwoFactorAndForeignKeyIndexes1809188550000";

  // CREATE INDEX CONCURRENTLY cannot run inside a transaction.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    // Two-factor sign-in.
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_8c94bc539b77568f698068160a" ON "UserTotpAuth" ("userId") `,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_e7a7d2869a90899c5f76ec997c" ON "UserWebAuthn" ("userId") `,
    );

    // A person's On-Call Logs.
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_dcf65f8a3ef4b100b1df62b318" ON "UserOnCallLog" ("userId", "createdAt") `,
    );

    // A team or an on-call schedule deleted.
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_b8fbf144b2bbfa1c7e402fcc05" ON "UserOnCallLog" ("userBelongsToTeamId") WHERE "userBelongsToTeamId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_d14288d35f9086642c4871cc6f" ON "UserOnCallLog" ("onCallDutyScheduleId") WHERE "onCallDutyScheduleId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_f38e7bc678da783f06e009e3ed" ON "UserOnCallLogTimeline" ("userBelongsToTeamId") WHERE "userBelongsToTeamId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_326a53d5625296c7218797592a" ON "OnCallDutyPolicyExecutionLog" ("acknowledgedByTeamId") WHERE "acknowledgedByTeamId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_035b71c3b6da2e153e52271f7e" ON "OnCallDutyPolicyExecutionLogTimeline" ("userBelongsToTeamId") WHERE "userBelongsToTeamId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_84ebdf902c6f62dadf18e16c8a" ON "OnCallDutyPolicyExecutionLogTimeline" ("onCallDutyScheduleId") WHERE "onCallDutyScheduleId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_2ca0e8f1a16a20be5d84296ba8" ON "TelemetryExceptionActivity" ("assigneeTeamId") WHERE "assigneeTeamId" IS NOT NULL`,
    );

    // An exception deleted.
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_009e49a14c2ab2a89266a37dc5" ON "TelemetryExceptionActivity" ("relatedTelemetryExceptionId") WHERE "relatedTelemetryExceptionId" IS NOT NULL`,
    );

    // An incoming call policy's escalation rule deleted.
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_905dd4b6f626b46450042090bc" ON "IncomingCallLogItem" ("incomingCallPolicyEscalationRuleId") WHERE "incomingCallPolicyEscalationRuleId" IS NOT NULL`,
    );

    // A threat intelligence feed, a security event connection or a playbook run deleted.
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_f7aae7e792012dbdce9a06a054" ON "SecurityDetection" ("threatIntelFeedId") WHERE "threatIntelFeedId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_1729bcd26dbddbe8568f95e9dd" ON "SecurityDetection" ("securityEventConnectionId") WHERE "securityEventConnectionId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_a9c64dd418798c6f5a47e6a057" ON "SecurityBlock" ("securityPlaybookRunId") WHERE "securityPlaybookRunId" IS NOT NULL`,
    );

    // A monitor deleted.
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_3f4c3963de330e775c13cfd177" ON "NetworkDeviceLink" ("monitorId") WHERE "monitorId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_5861a01e82c29a5adc64d4603f" ON "NetworkSiteLink" ("monitorId") WHERE "monitorId" IS NOT NULL`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `DROP INDEX "public"."IDX_009e49a14c2ab2a89266a37dc5"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_2ca0e8f1a16a20be5d84296ba8"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_e7a7d2869a90899c5f76ec997c"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_8c94bc539b77568f698068160a"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_905dd4b6f626b46450042090bc"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_a9c64dd418798c6f5a47e6a057"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_f7aae7e792012dbdce9a06a054"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_1729bcd26dbddbe8568f95e9dd"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_f38e7bc678da783f06e009e3ed"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_dcf65f8a3ef4b100b1df62b318"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_b8fbf144b2bbfa1c7e402fcc05"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_d14288d35f9086642c4871cc6f"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_035b71c3b6da2e153e52271f7e"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_84ebdf902c6f62dadf18e16c8a"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_326a53d5625296c7218797592a"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_3f4c3963de330e775c13cfd177"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_5861a01e82c29a5adc64d4603f"`,
    );
  }
}
