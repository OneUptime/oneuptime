import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, and numbered after the
 * last registered migration.
 *
 * A person's 12- or 24-hour clock, as part of their account (#10304,
 * Types/UserClock): "User"."clockFormat" is the clock OneUptime writes their
 * times on, in the Dashboard and the Admin Dashboard and in what it sends
 * them - "12-hour" or "24-hour". Nullable and with no default: everybody
 * starts with none, Automatic, which is the browser's clock in the
 * Dashboard and 12-hour in emails and messages, exactly as before. Adding a
 * nullable column without a default rewrites no row and holds the table's
 * lock for an instant (Docs/migrations/README.md).
 */
export class AddUserClockFormat1809187670304 implements MigrationInterface {
  public name: string = "AddUserClockFormat1809187670304";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "User" ADD "clockFormat" character varying(100)`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(`ALTER TABLE "User" DROP COLUMN "clockFormat"`);
  }
}
