import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration (issue #12217) after
 * InventoryItem and InventoryItemRelationship gained coarseLastSeenAt:
 * lastSeenAt a day at a time, which the prune of what telemetry stopped
 * reporting finds its candidates by, so that lastSeenAt can leave every
 * index and the entity registry's bump of it can be a HOT update (see
 * InventoryLastSeen). The index statements went to
 * SwapInventoryLastSeenIndexes1809189410000, which builds and drops them
 * online.
 *
 * Nullable, with no default: adding it rewrites nothing. The registry writes
 * it from a row's next bump on, and the data migration
 * BackfillInventoryCoarseLastSeenAt copies lastSeenAt into it for the rest.
 */
export class AddInventoryCoarseLastSeenAt1809189400000
  implements MigrationInterface
{
  public name: string = "AddInventoryCoarseLastSeenAt1809189400000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "InventoryItem" ADD "coarseLastSeenAt" TIMESTAMP WITH TIME ZONE`,
    );
    await queryRunner.query(
      `ALTER TABLE "InventoryItemRelationship" ADD "coarseLastSeenAt" TIMESTAMP WITH TIME ZONE`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "InventoryItemRelationship" DROP COLUMN "coarseLastSeenAt"`,
    );
    await queryRunner.query(
      `ALTER TABLE "InventoryItem" DROP COLUMN "coarseLastSeenAt"`,
    );
  }
}
