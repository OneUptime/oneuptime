import DuplicateRowMerge, {
  DuplicateRowMergeOptions,
} from "../DuplicateRowMerge";
import OnlineDdl from "../OnlineDdl";
import logger from "../../../Utils/Logger";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * ONE ROW PER METRIC NAME IN A PROJECT (#12213): MetricType gets a unique
 * index on ("projectId", "name"), once the copies a project already has are
 * merged, in place of its indexes on ("projectId") and on ("name").
 *
 * WHY
 *
 * Ingest creates a metric's row in the catalog the first time a batch names
 * it (TelemetryUtil.reconcileMetricType): it looks the name up, and creates
 * the row when nothing answers. Only the application held that to one row
 * (@UniqueColumnBy's count before the insert), so two batches that named a
 * new metric at once could both create it - two services sending one
 * metric, whose batches the metric type fence does not hold apart, or any
 * two while the cache is down. The copies split the metric's services
 * between them, and the metric is listed twice wherever the catalog is read.
 *
 * Every read of the catalog names its project, and most a name or a few:
 * ("projectId") found the whole of a project's catalog to filter, and
 * ("name") found the name in every project that sends it - one row per
 * project for a standard OpenTelemetry or Kubernetes metric. The unique
 * index finds the one row, finds a project's rows alone for the reads of
 * its whole catalog (PromQL's catalog, the metric explorer) as ("projectId")
 * did, and serves the foreign key's delete of a deleted project's metrics;
 * and each new metric writes one index entry, not two.
 *
 * WHAT IT DOES
 *
 *   1. Merges the copies (DuplicateRowMerge): rows of one project with the
 *      same name - exactly the same, as the lookup compares it. The oldest
 *      is kept, and the services linked to the others are linked to it
 *      (MetricTypeService, and any other table with a foreign key to
 *      MetricType, read from the catalog when it runs), each service once.
 *      It takes the counter semantics ingest reports - whether the metric is
 *      monotonic, its aggregation temporality - from the copy written last,
 *      and a description or unit it has none of from the copy written last
 *      that has one. Then the copies are deleted.
 *   2. Builds the unique index online (OnlineDdl.createIndex: CREATE UNIQUE
 *      INDEX CONCURRENTLY), so ingest keeps writing metric types while it
 *      builds. A worker of the version before this one can create a copy in
 *      between - the build fails with unique_violation (23505), and the
 *      merge and the build run again, up to MAX_ATTEMPTS times.
 *   3. Drops ("projectId") and ("name") online (OnlineDdl.dropIndex), once
 *      the unique index is there to serve what they served. The one read by
 *      a name alone, in every project, is RecordContainerPercentMetricUnits,
 *      a data migration that runs once.
 *
 * From then on the database refuses the second row: the create that loses
 * the race fails, and reconcileMetricType reads the row that won.
 *
 * A MetricType row is deleted, never marked deleted, so every row takes part
 * in the merge, as every row is held to the index.
 *
 * `transaction = false`: CREATE and DROP INDEX CONCURRENTLY cannot run in a
 * transaction, and each group of copies is merged in a transaction of its
 * own. Safe to run again from the start: merged groups are gone, an index
 * already valid is left as it is, and one already dropped stays so.
 *
 * down() builds ("name") and ("projectId") again, then drops the unique
 * index. The merged rows stay merged.
 */

export const MAX_ATTEMPTS: number = 5;

export const UNIQUE_NAME_INDEX: string = "IDX_ec9ab273ef86103f8d59c2aad7";

// How MetricType's copies are found and merged.
export const METRIC_TYPE_MERGE: DuplicateRowMergeOptions = {
  table: "MetricType",
  // What the unique index compares.
  duplicateKey: `"projectId", "name"`,
  // Deleted rows are gone, not marked: every row is held to the index.
  where: "TRUE",
  // Only foreign keys refer to a metric type, and the merge reads those itself.
  columnsWithoutForeignKey: [],
  // What ingest reports of a metric's counter semantics: from the copy written last.
  latestOf: ["isMonotonic", "aggregationTemporality"],
  keptOrFirstOf: [],
  /*
   * Its description and unit: the kept row's own, else those of the copy
   * written last that has one - a metric's first batch writes an empty one
   * when its producer says none.
   */
  takenTogether: [
    { columns: ["description"], where: `member."description" <> ''` },
    { columns: ["unit"], where: `member."unit" <> ''` },
  ],
  latestBy: "updatedAt",
};

const UNIQUE_VIOLATION: string = "23505";

export class MergeDuplicateMetricTypesAndAddUniqueName1809188870000
  implements MigrationInterface
{
  public name: string =
    "MergeDuplicateMetricTypesAndAddUniqueName1809188870000";

  // CREATE and DROP INDEX CONCURRENTLY cannot run in a transaction; each merge has its own.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    for (let attempt: number = 1; ; attempt++) {
      await DuplicateRowMerge.merge(queryRunner, METRIC_TYPE_MERGE);

      try {
        await OnlineDdl.createIndex(
          queryRunner,
          `CREATE UNIQUE INDEX "IDX_ec9ab273ef86103f8d59c2aad7" ON "MetricType" ("projectId", "name") `,
        );
        break;
      } catch (error) {
        if (
          getErrorCode(error) !== UNIQUE_VIOLATION ||
          attempt >= MAX_ATTEMPTS
        ) {
          throw error;
        }

        logger.warn(
          `MetricType: a metric type was created twice while its unique index was being built; merging again (attempt ${attempt + 1} of ${MAX_ATTEMPTS}).`,
        );
      }
    }

    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_d25bfc3fab2ebac8e977d88593"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_2dfba2253270684804431fd3c8"`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `CREATE INDEX "IDX_2dfba2253270684804431fd3c8" ON "MetricType" ("name") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_d25bfc3fab2ebac8e977d88593" ON "MetricType" ("projectId") `,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_ec9ab273ef86103f8d59c2aad7"`,
    );
  }
}

function getErrorCode(error: unknown): string | undefined {
  const code: unknown =
    (error as { code?: unknown } | null)?.code ??
    (error as { driverError?: { code?: unknown } } | null)?.driverError?.code;

  return typeof code === "string" ? code : undefined;
}
