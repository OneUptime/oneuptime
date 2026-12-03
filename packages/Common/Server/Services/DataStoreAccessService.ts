import DatabaseService from "./DatabaseService";
import Model from "../../Models/DatabaseModels/DataStoreAccess";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import ObjectID from "../../Types/ObjectID";

// The most rows one markSeen or markUsed statement writes.
export const ACCESS_BULK_WRITE_BATCH_SIZE: number = 1000;

/*
 * markUsed's statement: each named entry of the project, not deleted, gets
 * its own last use, from the list beside its id, and is marked seen.
 */
export const MARK_USED_SQL: string = `UPDATE "DataStoreAccess" AS "access"
SET "lastUsedAt" = "used"."lastUsedAt",
  "lastSeenAt" = $4,
  "updatedAt" = CURRENT_TIMESTAMP
FROM unnest($2::uuid[], $3::timestamptz[]) AS "used"("_id", "lastUsedAt")
WHERE "access"."_id" = "used"."_id"
  AND "access"."projectId" = $1
  AND "access"."deletedAt" IS NULL`;

export class Service extends DatabaseService<Model> {
  public constructor() {
    super(Model);
  }

  /*
   * Access entries a cloud data-security read reported exactly as their
   * rows say: only marked seen, and only those not marked since
   * `notSeenSince` - so a grant read again every hour is written twice a
   * day, not on every read (DataSecurityDiscovery.recordCloudReads, #12363)
   * - in one statement per thousand rows, pinned to the project. lastSeenAt
   * never moves back, and updatedAt stays: a sighting changes nothing
   * anybody set. Raw SQL on purpose: a sighting is a reading, not an edit.
   */
  @CaptureSpan()
  public async markSeen(data: {
    projectId: ObjectID;
    dataStoreAccessIds: Array<ObjectID>;
    seenAt: Date;
    notSeenSince: Date;
  }): Promise<void> {
    for (
      let start: number = 0;
      start < data.dataStoreAccessIds.length;
      start += ACCESS_BULK_WRITE_BATCH_SIZE
    ) {
      await this.getRepository().manager.query(
        `UPDATE "DataStoreAccess"
          SET "lastSeenAt" = $3
          WHERE "projectId" = $1
            AND "_id" = ANY($2::uuid[])
            AND "deletedAt" IS NULL
            AND ("lastSeenAt" IS NULL OR "lastSeenAt" < $4)`,
        [
          data.projectId.toString(),
          data.dataStoreAccessIds
            .slice(start, start + ACCESS_BULK_WRITE_BATCH_SIZE)
            .map((id: ObjectID): string => {
              return id.toString();
            }),
          data.seenAt,
          data.notSeenSince,
        ],
      );
    }
  }

  /*
   * Access entries traces saw used again, each an hour or more from when it
   * was last used (DataSecurityTracedAccess, #12492): each one's own last
   * use, and marked seen, in one statement per thousand rows, pinned to the
   * project (MARK_USED_SQL). updatedAt moves, as when each one's last use
   * was written by itself. Raw SQL on purpose, as markSeen's.
   */
  @CaptureSpan()
  public async markUsed(data: {
    projectId: ObjectID;
    uses: Array<{ dataStoreAccessId: ObjectID; lastUsedAt: Date }>;
    seenAt: Date;
  }): Promise<void> {
    for (
      let start: number = 0;
      start < data.uses.length;
      start += ACCESS_BULK_WRITE_BATCH_SIZE
    ) {
      const uses: Array<{ dataStoreAccessId: ObjectID; lastUsedAt: Date }> =
        data.uses.slice(start, start + ACCESS_BULK_WRITE_BATCH_SIZE);

      await this.getRepository().manager.query(MARK_USED_SQL, [
        data.projectId.toString(),
        uses.map(
          (use: { dataStoreAccessId: ObjectID; lastUsedAt: Date }): string => {
            return use.dataStoreAccessId.toString();
          },
        ),
        uses.map(
          (use: { dataStoreAccessId: ObjectID; lastUsedAt: Date }): string => {
            return use.lastUsedAt.toISOString();
          },
        ),
        data.seenAt,
      ]);
    }
  }
}

export default new Service();
