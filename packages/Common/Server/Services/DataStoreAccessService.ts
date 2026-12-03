import DatabaseService from "./DatabaseService";
import Model from "../../Models/DatabaseModels/DataStoreAccess";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import ObjectID from "../../Types/ObjectID";

// The most rows one markSeen statement writes.
export const ACCESS_BULK_WRITE_BATCH_SIZE: number = 1000;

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
}

export default new Service();
