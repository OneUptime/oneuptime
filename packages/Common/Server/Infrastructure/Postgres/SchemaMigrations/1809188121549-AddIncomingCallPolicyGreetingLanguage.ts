import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, and numbered after the
 * last registered migration.
 *
 * The language an incoming call policy's greetings are written in (#11549,
 * Types/IncomingCall/IncomingCallGreetingLanguage):
 * "IncomingCallPolicy"."greetingLanguage" is the language a call speaks
 * them in, with a voice of it - "de", "ja", "zh-TW". Nullable and with no
 * default: every policy starts with none, English, and so sounds exactly as
 * it did. Adding a nullable column without a default rewrites no row and
 * holds the table's lock for an instant (Docs/migrations/README.md).
 */
export class AddIncomingCallPolicyGreetingLanguage1809188121549
  implements MigrationInterface
{
  public name: string = "AddIncomingCallPolicyGreetingLanguage1809188121549";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "IncomingCallPolicy" ADD "greetingLanguage" character varying(100)`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "IncomingCallPolicy" DROP COLUMN "greetingLanguage"`,
    );
  }
}
