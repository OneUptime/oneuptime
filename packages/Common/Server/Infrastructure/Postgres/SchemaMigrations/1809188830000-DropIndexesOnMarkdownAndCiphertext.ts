import OnlineDdl from "../OnlineDdl";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration (issue #12210) after the
 * decorators below changed on the models:
 *
 *   - the B-trees on eight Markdown columns go: the root cause of
 *     AlertStateTimeline, AlertEpisodeStateTimeline and
 *     IncidentEpisodeStateTimeline, the note of AlertNoteTemplate,
 *     IncidentNoteTemplate and ScheduledMaintenanceNoteTemplate,
 *     IncidentPostmortemTemplate's postmortem note and StatusPage's overview
 *     description. Nothing reads them by their value (a search is ILIKE
 *     '%...%', which no B-tree serves), and a B-tree entry holds at most
 *     2,704 bytes once compressed: a longer root cause, template or
 *     description failed its write (SQLSTATE 54000);
 *   - the B-trees on two keys kept encrypted go: IoTDeviceCredential's secret
 *     and StatusPage's embed token. Each is checked on the record its id
 *     names, and nothing finds a ciphertext by its value;
 *   - the B-trees on Monitor's three secret keys and TelemetryIngestionKey's
 *     key become partial: only the keys stored as written, before their
 *     column was encrypted, which DatabaseService.findOneByPresentedKey finds
 *     by their value while one may be stored so - no ciphertext, no empty
 *     key, and nothing once every key is protected at rest. Each partial
 *     index is built before the full one goes, so that lookup has an index
 *     all the while.
 *
 * Online (Docs/migrations/README.md): CREATE INDEX CONCURRENTLY and DROP
 * INDEX CONCURRENTLY, outside a transaction, blocking no read or write of
 * Monitor or the others. Safe to run again after a stop part way: an index
 * already built is left as it is, one already gone is left gone. The names
 * and definitions are the generated ones, so the drift check still matches.
 *
 * down() builds the full indexes again, then drops the partial ones. A
 * Markdown index cannot be built again while a value too long for it is
 * stored, as such a value could not be written before.
 */
export class DropIndexesOnMarkdownAndCiphertext1809188830000
  implements MigrationInterface
{
  public name: string = "DropIndexesOnMarkdownAndCiphertext1809188830000";

  // CREATE and DROP INDEX CONCURRENTLY run outside a transaction.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    // The keys stored as written: built first, so their lookup always has an index.
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_fc48f5a141e5a46cc78dd86b96" ON "Monitor" ("serverMonitorSecretKey") WHERE "serverMonitorSecretKey" NOT LIKE 'U2FsdGVkX1%'`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_35a5dbb8b02b2f74a9acfe2fd0" ON "Monitor" ("incomingRequestSecretKey") WHERE "incomingRequestSecretKey" NOT LIKE 'U2FsdGVkX1%'`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_5c412572a418f3a6564202e837" ON "Monitor" ("incomingEmailSecretKey") WHERE "incomingEmailSecretKey" NOT LIKE 'U2FsdGVkX1%'`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_b779beedd75b548fb9e6e41c95" ON "TelemetryIngestionKey" ("secretKey") WHERE "secretKey" NOT LIKE 'U2FsdGVkX1%'`,
    );

    // The full indexes of those keys.
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_899a35fe28dd2661f9c999c130"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_2fb8ee83943588b9c5f3358570"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_94ee326d2c07251b662b431fac"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_eb6b4532687f175cedf383f4e7"`,
    );

    // The keys nothing reads by their value.
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_350d2250fb17e0dc10663de72a"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_fa0f6f56456520a0b0eda73a7e"`,
    );

    // The Markdown columns.
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_b5138c4c7dc1c36ef592af784f"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_7904e01f4867510e9cb3ba09cd"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_c791fe4d7179b57064ace561c3"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_49d4245d0066dc1e14a63a4234"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_c3ec412714adf41d1c4e2f8953"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_77f48204935c346470fde06b81"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_d5b9ab34c48f20d8f25e5897b3"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_94984e02c00e02654a0977a51e"`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `CREATE INDEX "IDX_94984e02c00e02654a0977a51e" ON "IncidentEpisodeStateTimeline" ("rootCause") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_d5b9ab34c48f20d8f25e5897b3" ON "AlertEpisodeStateTimeline" ("rootCause") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_77f48204935c346470fde06b81" ON "AlertNoteTemplate" ("note") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_c3ec412714adf41d1c4e2f8953" ON "AlertStateTimeline" ("rootCause") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_eb6b4532687f175cedf383f4e7" ON "TelemetryIngestionKey" ("secretKey") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_49d4245d0066dc1e14a63a4234" ON "ScheduledMaintenanceNoteTemplate" ("note") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_c791fe4d7179b57064ace561c3" ON "IncidentPostmortemTemplate" ("postmortemNote") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_7904e01f4867510e9cb3ba09cd" ON "IncidentNoteTemplate" ("note") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_fa0f6f56456520a0b0eda73a7e" ON "IoTDeviceCredential" ("secretKey") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_350d2250fb17e0dc10663de72a" ON "StatusPage" ("embeddedOverallStatusToken") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_b5138c4c7dc1c36ef592af784f" ON "StatusPage" ("overviewPageDescription") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_94ee326d2c07251b662b431fac" ON "Monitor" ("incomingEmailSecretKey") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_2fb8ee83943588b9c5f3358570" ON "Monitor" ("incomingRequestSecretKey") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_899a35fe28dd2661f9c999c130" ON "Monitor" ("serverMonitorSecretKey") `,
    );

    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_b779beedd75b548fb9e6e41c95"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_5c412572a418f3a6564202e837"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_35a5dbb8b02b2f74a9acfe2fd0"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_fc48f5a141e5a46cc78dd86b96"`,
    );
  }
}
