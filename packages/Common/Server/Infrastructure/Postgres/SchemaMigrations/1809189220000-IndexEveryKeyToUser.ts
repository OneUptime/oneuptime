import OnlineDdl from "../OnlineDdl";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * EVERY KEY TO "USER" THAT STAYS HAS AN INDEX THE ACCOUNT'S DELETE READS
 * (#12212).
 *
 * Deleting an account runs, for each foreign key to "User", the key's own
 * statement: delete the rows that name the person (ON DELETE CASCADE) or
 * clear the column (SET NULL). With no index that leads with the column,
 * that statement reads the whole table, inside the one DELETE. The keys of
 * the columns that say who did something are gone
 * (1809189200000-DropWhoDidItKeysToUser), and the exceptions' assignee has
 * its index (1809189210000-KeepExceptionsOfADeletedAssignee). These are the
 * keys left with none - each a choice someone made, or a row that is the
 * person's own, so each keeps its key:
 *
 *   - deleted with the person: their email verification tokens, their
 *     turns in on-call schedule layers, their places on escalation rules and
 *     incoming call rules, the overrides of their time away and those that
 *     send alerts to them, the teams and runners they own, their choices in
 *     each project and their guided setups;
 *   - cleared: who is on and next on a schedule's roster, and who created
 *     the cloud resource a tag finding is about (CloudTagNotifier tells
 *     them).
 *
 * Generated with npm run generate-postgres-migration, after each column
 * gained an index on its model: a full one where every row names a person,
 * a partial one (WHERE the column IS NOT NULL) where a row may name none,
 * so such a row costs no entry; the key's statement asks for the person,
 * which implies the predicate, so it reads the partial index too. With
 * these, deleting an account reads no table that holds a row from end to
 * end (KeysToUser.test.ts holds every model to it).
 *
 * Online (Docs/migrations/README.md): CREATE INDEX CONCURRENTLY, outside a
 * transaction, blocking no read or write of the tables. Safe to run again
 * after a stop part way: an index already built is left as it is. The names
 * and definitions are the generated ones, so the drift check still matches.
 */

export class IndexEveryKeyToUser1809189220000 implements MigrationInterface {
  public name: string = "IndexEveryKeyToUser1809189220000";

  // CREATE INDEX CONCURRENTLY runs outside a transaction.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_79a0337bf4097b5b647f8a154d" ON "CloudTagFinding" ("creatorUserId") WHERE "creatorUserId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_3335556d45bbe706e099eff0a8" ON "ProjectUserPreference" ("userId") `,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_ac12afe42b9c09f68f6c050d50" ON "OnCallDutyPolicySchedule" ("nextUserIdOnRoster") WHERE "nextUserIdOnRoster" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_8a269077a22900f2513513b104" ON "OnCallDutyPolicySchedule" ("currentUserIdOnRoster") WHERE "currentUserIdOnRoster" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_0b65c7ffb685f6ed78aac195b1" ON "EmailVerificationToken" ("userId") `,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_15556d427842091edc8a3cac17" ON "OnCallDutyPolicyEscalationRuleUser" ("userId") WHERE "userId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_416e830c88f2ecfa149f4cd51c" ON "OnCallDutyPolicyScheduleLayerUser" ("userId") `,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_7f848973ef06bdaf34a4b641cf" ON "IncomingCallPolicyEscalationRule" ("userId") WHERE "userId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_0f488ad75e21cac7ed0d3eabaa" ON "GuidedSetupRun" ("userId") `,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_13a6a4b7a9eff714c666b58c27" ON "RunnerOwnerUser" ("userId") `,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_eedf75f4b2ae940c36f996b2bb" ON "TeamOwnerUser" ("userId") `,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_4b3f696aaaf327b245ebeb3d14" ON "OnCallDutyPolicyUserOverride" ("overrideUserId") `,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_dfce6c7a5f93b60359fb56a5f7" ON "OnCallDutyPolicyUserOverride" ("routeAlertsToUserId") WHERE "routeAlertsToUserId" IS NOT NULL`,
    );
  }

  // As generated: last index first.
  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `DROP INDEX "public"."IDX_dfce6c7a5f93b60359fb56a5f7"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_4b3f696aaaf327b245ebeb3d14"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_eedf75f4b2ae940c36f996b2bb"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_13a6a4b7a9eff714c666b58c27"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_0f488ad75e21cac7ed0d3eabaa"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_7f848973ef06bdaf34a4b641cf"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_416e830c88f2ecfa149f4cd51c"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_15556d427842091edc8a3cac17"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_0b65c7ffb685f6ed78aac195b1"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_8a269077a22900f2513513b104"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_ac12afe42b9c09f68f6c050d50"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_3335556d45bbe706e099eff0a8"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_79a0337bf4097b5b647f8a154d"`,
    );
  }
}
