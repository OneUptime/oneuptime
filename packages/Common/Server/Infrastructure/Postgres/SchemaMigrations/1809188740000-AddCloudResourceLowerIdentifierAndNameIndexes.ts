import OnlineDdl from "../OnlineDdl";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * A CLOUD RESOURCE FOUND BY ITS IDENTIFIER, AND A NEW ONE'S NAME CHECKED,
 * WITH AN INDEX (#12490).
 *
 * WHAT THEY SERVE
 *
 * CloudResourceService finds a cloud resource by its identifier whatever its
 * case (QueryHelper.findWithSameText):
 *
 *   WHERE "projectId" = $1 AND LOWER("resourceIdentifier") = $2
 *     AND "deletedAt" IS NULL
 *
 *   - findOrCreateMonitoredResource: metric ingest's first contact with a
 *     resource Azure Monitor, CloudWatch or Cloud Monitoring reports, and a
 *     cloud connection's read of one it does not hold; again by the side
 *     that lost a create race;
 *   - findOrCreateByResourceIdentifier: a managed-compute environment
 *     OpenTelemetry names, whose key (buildCloudEnvironmentKey) comes from
 *     raw resource attributes, in whatever case they were sent;
 *   - the create's own check that no other resource of the project has the
 *     identifier (@UniqueColumnBy, DatabaseService.checkUniqueColumnBy).
 *
 * A new resource's name is unique in its project whatever its case too: the
 * first free one of its candidates (findFreeName) and the create's check of
 * it both read
 *
 *   WHERE "projectId" = $1 AND LOWER("name") = $2 AND "deletedAt" IS NULL
 *
 * The only index on either column was the unique b-tree on ("projectId",
 * "resourceIdentifier"), on the value as written, which LOWER(...) cannot
 * use. So each of these read every row of the project and lowered its
 * identifier or name: a project holding 50,000 cloud resources read 50,000
 * rows for each, and a resource's first contact sends at least four.
 *
 * Each index holds what its lookup compares: the project, then the value in
 * lower case, of the rows in service ("deletedAt" IS NULL, which each of
 * these reads carries). A lookup is then one index probe, however many
 * resources the project holds (CloudResourceLookupPostgres reads the plans).
 *
 * B-TREE: both columns are short text (100 characters at most), far inside
 * a b-tree entry, and a b-tree holds the project first.
 *
 * NOT UNIQUE: the unique index on the value as written stays the guard
 * against two rows of one identifier. It lets two values that differ only in
 * case stand, so a project may hold such a pair today, and a unique index
 * would fail this migration on it.
 *
 * HAND-WRITTEN, as 1809186900000-AddCloudResourceProviderResourceIdIndex and
 * 1786100000000-RestoreServiceLowerNameIndex are: @Index() cannot express
 * LOWER(), so the generator can neither write nor round-trip these.
 * CloudResource declares each by name with UNSYNCHRONIZED_INDEX, so the
 * schema builder never drops them and the drift check finds nothing to make
 * again.
 *
 * ONLINE: ingest writes CloudResource all the time, so each index is built
 * CONCURRENTLY (OnlineDdl, Docs/migrations/README.md), blocking no read or
 * write, outside a transaction, and the migration is safe to run again after
 * a stop part way. A sighting's update leaves the identifier, the name and
 * "deletedAt" as they are, so it can still be HOT.
 */
export class AddCloudResourceLowerIdentifierAndNameIndexes1809188740000
  implements MigrationInterface
{
  public name: string =
    "AddCloudResourceLowerIdentifierAndNameIndexes1809188740000";

  // CREATE INDEX CONCURRENTLY runs outside a transaction.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_CLOUD_RESOURCE_PROJECT_LOWER_RESOURCE_IDENTIFIER" ON "CloudResource" ("projectId", LOWER("resourceIdentifier")) WHERE "deletedAt" IS NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_CLOUD_RESOURCE_PROJECT_LOWER_NAME" ON "CloudResource" ("projectId", LOWER("name")) WHERE "deletedAt" IS NULL`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_CLOUD_RESOURCE_PROJECT_LOWER_NAME"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_CLOUD_RESOURCE_PROJECT_LOWER_RESOURCE_IDENTIFIER"`,
    );
  }
}
