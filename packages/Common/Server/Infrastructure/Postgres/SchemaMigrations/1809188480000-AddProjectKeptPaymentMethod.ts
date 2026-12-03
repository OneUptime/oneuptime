import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then renumbered after
 * the last registered migration.
 *
 * Project.paymentProviderHasPaymentMethod and
 * Project.paymentProviderPaymentMethodReadAt: the payment provider's last
 * answer to "has this project's customer a payment method on file?", and
 * when the read that gave it started. The telemetry admission check answers
 * a Free project from them, where every ingest server used to ask Stripe
 * again every minute (PayAsYouGoBillingService, #12353).
 *
 * Both nullable with no default, and nothing is backfilled: every project
 * starts with none, and the next read of its payment methods keeps one.
 * Adding a nullable column with no default rewrites nothing.
 */
export class AddProjectKeptPaymentMethod1809188480000
  implements MigrationInterface
{
  public name: string = "AddProjectKeptPaymentMethod1809188480000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "Project" ADD "paymentProviderHasPaymentMethod" boolean`,
    );
    await queryRunner.query(
      `ALTER TABLE "Project" ADD "paymentProviderPaymentMethodReadAt" TIMESTAMP WITH TIME ZONE`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "Project" DROP COLUMN "paymentProviderPaymentMethodReadAt"`,
    );
    await queryRunner.query(
      `ALTER TABLE "Project" DROP COLUMN "paymentProviderHasPaymentMethod"`,
    );
  }
}
