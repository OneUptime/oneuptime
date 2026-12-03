import OnlineDdl from "../OnlineDdl";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then renumbered after
 * the last registered migration, with each CREATE INDEX handed to OnlineDdl
 * (Docs/migrations/README.md, "Indexes and foreign keys on existing tables").
 *
 * The project that holds a Stripe subscription, or a Stripe customer, is
 * looked up by its id: by Stripe's webhook, for every subscription and
 * invoice event, to keep the project's subscription statuses in step
 * (SubscriptionStatusSync), to email an invoice and to report a first
 * payment; and by the daily reconciliation of subscription statuses, once a
 * page of a hundred subscriptions (#12352). Without these indexes each
 * lookup read the whole Project table.
 *
 * Built CONCURRENTLY, outside a transaction: "Project" is read and written
 * on every request, and a plain CREATE INDEX would hold its writers for the
 * whole build.
 */
export class AddProjectPaymentProviderIdIndexes1809188460000
  implements MigrationInterface
{
  public name: string = "AddProjectPaymentProviderIdIndexes1809188460000";

  // CREATE / DROP INDEX CONCURRENTLY cannot run inside a transaction.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_15cbf10e04c9ca5417ad5f0531" ON "Project" ("paymentProviderSubscriptionId") `,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_08af102668b3c1482992343c0c" ON "Project" ("paymentProviderMeteredSubscriptionId") `,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_83a4cda784dcab56327c6193d8" ON "Project" ("paymentProviderCustomerId") `,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_83a4cda784dcab56327c6193d8"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_08af102668b3c1482992343c0c"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_15cbf10e04c9ca5417ad5f0531"`,
    );
  }
}
