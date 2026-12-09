import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then renamed and
 * numbered.
 *
 * When the certificate uploaded for a status page's, a dashboard's or a
 * form's custom domain expires (#12972): kept on every write that saves
 * one, so the domain's Status column, the project's Setup health and Admin
 * Health say so before it runs out. Nullable with no default, so Postgres
 * adds it without rewriting the tables; the data migration of the same name
 * reads it from the certificates saved before.
 */
export class AddCustomCertificateExpiresAt1809330000000
  implements MigrationInterface
{
  public name: string = "AddCustomCertificateExpiresAt1809330000000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "FormDomain" ADD "customCertificateExpiresAt" TIMESTAMP WITH TIME ZONE`,
    );
    await queryRunner.query(
      `ALTER TABLE "StatusPageDomain" ADD "customCertificateExpiresAt" TIMESTAMP WITH TIME ZONE`,
    );
    await queryRunner.query(
      `ALTER TABLE "DashboardDomain" ADD "customCertificateExpiresAt" TIMESTAMP WITH TIME ZONE`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "DashboardDomain" DROP COLUMN "customCertificateExpiresAt"`,
    );
    await queryRunner.query(
      `ALTER TABLE "StatusPageDomain" DROP COLUMN "customCertificateExpiresAt"`,
    );
    await queryRunner.query(
      `ALTER TABLE "FormDomain" DROP COLUMN "customCertificateExpiresAt"`,
    );
  }
}
