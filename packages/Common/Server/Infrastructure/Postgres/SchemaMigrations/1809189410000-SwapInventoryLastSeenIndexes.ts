import OnlineDdl from "../OnlineDdl";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration (issue #12217) after
 * the prune's indexes of InventoryItem and InventoryItemRelationship moved
 * from lastSeenAt to coarseLastSeenAt, and lastSeenAt lost its own index on
 * each.
 *
 * The entity registry bumps the lastSeenAt of every item and relationship
 * telemetry still reports, once in each five-minute window, and an update
 * that changes a column any index names cannot be HOT: it writes an entry
 * into every index of the table - eight on the items, five on the
 * relationships - and leaves a dead one in each for vacuum. lastSeenAt was
 * the only indexed column a bump moves, in its own index on each table,
 * which only the prune of what telemetry stopped reporting
 * (InventoryItem:PruneStaleEntities) reads, and it needs no more than the
 * day: its time to live is a day or more. So the prune reads
 *
 *   - ("entityType", "coarseLastSeenAt") of discovered items: each run
 *     sweeps one type, of every project;
 *   - ("coarseLastSeenAt") of discovered relationships;
 *
 * narrowed by the coarse copy and decided by lastSeenAt on the row
 * (InventoryLastSeen). Partial, to the rows the prune is for: the rows
 * mirrored from inventory and made by hand, whose lastSeenAt nothing moves,
 * were most of what a read of ("lastSeenAt") before a cutoff walked through.
 *
 * Online, outside a transaction: the registry writes both tables all the
 * time. The new indexes are built before the old ones go, so the prune
 * always has one. Safe to run again after a stop part way.
 */
export class SwapInventoryLastSeenIndexes1809189410000
  implements MigrationInterface
{
  public name: string = "SwapInventoryLastSeenIndexes1809189410000";

  // CREATE / DROP INDEX CONCURRENTLY run outside a transaction.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_b140d8433367b4777ccdc7b4f8" ON "InventoryItem" ("entityType", "coarseLastSeenAt") WHERE "source" = 'discovered'`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_0e23cedf8c8b956ffa7bc262d3" ON "InventoryItemRelationship" ("coarseLastSeenAt") WHERE "source" = 'discovered'`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_f624a34cbb01fafd0bada7ae34"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_5ff147fc0c3c2d8c1c3cd4a945"`,
    );
  }

  /*
   * TypeORM reverts a migration inside a transaction whatever its
   * `transaction` says, where an index cannot be built online, so the
   * builds are plain ones. The old indexes come back before the new ones
   * go.
   */
  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `CREATE INDEX "IDX_5ff147fc0c3c2d8c1c3cd4a945" ON "InventoryItemRelationship" ("lastSeenAt") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_f624a34cbb01fafd0bada7ae34" ON "InventoryItem" ("lastSeenAt") `,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_0e23cedf8c8b956ffa7bc262d3"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_b140d8433367b4777ccdc7b4f8"`,
    );
  }
}
