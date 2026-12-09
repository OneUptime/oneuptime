import OnlineDdl from "../OnlineDdl";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration alongside
 * AddEmailEvents1809314000000, and moved into a migration of its own:
 * "EmailLog" holds every email of every project, and is written on every
 * send, so the index is built online, without blocking its readers or
 * writers (Docs/migrations/README.md).
 *
 * The index a mail service's event finds its email by (#12950,
 * EmailEventRecorder): the id the mail service gave it. Partial, so it
 * holds only the emails sent through the server's own settings since,
 * the only ones that keep an id.
 *
 * The name is TypeORM's own, so the drift check finds nothing to change.
 * Safe to run again after a stop part way.
 */
export class IndexEmailLogProviderMessageId1809314010000
  implements MigrationInterface
{
  public name: string = "IndexEmailLogProviderMessageId1809314010000";

  // CREATE INDEX CONCURRENTLY runs outside a transaction.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_b0d536a046c7536ebd7fcbfd43" ON "EmailLog" ("providerMessageId") WHERE "providerMessageId" IS NOT NULL`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_b0d536a046c7536ebd7fcbfd43"`,
    );
  }
}
