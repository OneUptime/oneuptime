import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then renamed and
 * numbered.
 *
 * What the daily run last found about to stop a status page's, a
 * dashboard's or a form's custom domain opening over HTTPS, and when it
 * emailed the project's owners of it (#12983, CustomDomainCertificateNotices),
 * so they are told once for each domain and each change. Nullable with no
 * default, so Postgres adds it without rewriting the tables; nothing is
 * backfilled: the first run fills it in.
 */
export class AddCustomDomainCertificateNotice1809330010000
  implements MigrationInterface
{
  public name: string = "AddCustomDomainCertificateNotice1809330010000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "FormDomain" ADD "certificateNotice" jsonb`,
    );
    await queryRunner.query(
      `ALTER TABLE "StatusPageDomain" ADD "certificateNotice" jsonb`,
    );
    await queryRunner.query(
      `ALTER TABLE "DashboardDomain" ADD "certificateNotice" jsonb`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "DashboardDomain" DROP COLUMN "certificateNotice"`,
    );
    await queryRunner.query(
      `ALTER TABLE "StatusPageDomain" DROP COLUMN "certificateNotice"`,
    );
    await queryRunner.query(
      `ALTER TABLE "FormDomain" DROP COLUMN "certificateNotice"`,
    );
  }
}
