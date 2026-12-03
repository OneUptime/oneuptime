import OnlineDdl from "../OnlineDdl";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration (issue #12215) after
 * the "notify once" flags below lost their full @Index() on the models and
 * gained, at the class, an index of the rows still to tell of:
 *
 *   - isOwnerNotified on MonitorStatusTimeline, on the state timelines of
 *     alerts, incidents, their episodes and scheduled maintenance events, on
 *     their internal notes, on the public notes of incidents and scheduled
 *     maintenance events, and on StatusPageAnnouncement;
 *   - isOwnerNotifiedOfResourceCreation on Incident, Monitor,
 *     ScheduledMaintenance and StatusPage, isOwnerNotifiedOfAlertCreation on
 *     Alert, isOwnerNotifiedOfEpisodeCreation on AlertEpisode and
 *     IncidentEpisode, and isMemberNotified on IncidentMember.
 *
 * Each flag is false from the row's write until a job tells of it, seconds
 * later, and true ever after. The job reads the rows still false, oldest
 * first, a page at a time (OwnerNotificationBacklog.forEachToNotify; Alert's
 * and Incident's "created" job, findCreatedNotificationsDue, newest first),
 * and the dispatcher that runs a job only when it has something to tell
 * looks for one of them each minute (OwnerNotificationDispatch, #12153).
 * Nothing reads a flag that is true. The full index held an entry for every
 * row ever written - all of them told but a handful - took a second entry
 * each time the job told of one, and the job still sorted what it found.
 * Each flag's index is now ("createdAt", "_id") WHERE the flag is false AND
 * "deletedAt" IS NULL: the rows still to tell of alone, a few pages however
 * many rows were told of before, in the job's order, so its page needs no
 * sort.
 *
 * isOwnerNotified on IncidentEpisodePublicNote lost its index and gained
 * none: no job tells an episode's owners of its public notes, so nothing
 * reads the flag and it stays false on every row. An index of the rows
 * still to tell of would hold every row, read by nothing.
 *
 * Online (Docs/migrations/README.md): CREATE INDEX CONCURRENTLY and DROP
 * INDEX CONCURRENTLY, outside a transaction, blocking no read or write of
 * the tables. Every new index is built before any full one goes, so each
 * job has an index to read all the while. Safe to run again after a stop
 * part way: an index already built is left as it is, one already gone is
 * left gone. The names and definitions are the generated ones, so the
 * drift check still matches.
 *
 * down() builds the full indexes again, then drops the new ones.
 */

export class IndexOnlyRowsStillToNotify1809188880000
  implements MigrationInterface
{
  public name: string = "IndexOnlyRowsStillToNotify1809188880000";

  // CREATE and DROP INDEX CONCURRENTLY run outside a transaction.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    // The rows still to tell of: built first, so each job always has an index.
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_f36df8fb34d62743d582a60647" ON "MonitorStatusTimeline" ("createdAt", "_id") WHERE "isOwnerNotified" = false AND "deletedAt" IS NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_22d1456261288b11e51d32f74a" ON "AlertStateTimeline" ("createdAt", "_id") WHERE "isOwnerNotified" = false AND "deletedAt" IS NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_d5dd661b1892e499660e077b88" ON "IncidentStateTimeline" ("createdAt", "_id") WHERE "isOwnerNotified" = false AND "deletedAt" IS NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_f980778a56820973d31d4057b5" ON "AlertEpisodeStateTimeline" ("createdAt", "_id") WHERE "isOwnerNotified" = false AND "deletedAt" IS NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_4ab59cf56062fad8236de56ce5" ON "IncidentEpisodeStateTimeline" ("createdAt", "_id") WHERE "isOwnerNotified" = false AND "deletedAt" IS NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_9bf148ae2fe3358c2c81a18fca" ON "ScheduledMaintenanceStateTimeline" ("createdAt", "_id") WHERE "isOwnerNotified" = false AND "deletedAt" IS NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_ae2b90b8deb5c5e0ff3ec5f8ad" ON "IncidentInternalNote" ("createdAt", "_id") WHERE "isOwnerNotified" = false AND "deletedAt" IS NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_ce472738c249a2cd08a2352904" ON "IncidentPublicNote" ("createdAt", "_id") WHERE "isOwnerNotified" = false AND "deletedAt" IS NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_a747f4a785b29f9d29e0640a5d" ON "AlertInternalNote" ("createdAt", "_id") WHERE "isOwnerNotified" = false AND "deletedAt" IS NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_c2e32d3930392ddb63a24b013f" ON "AlertEpisodeInternalNote" ("createdAt", "_id") WHERE "isOwnerNotified" = false AND "deletedAt" IS NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_5e1957bb6e9ed73c2a5a546b15" ON "IncidentEpisodeInternalNote" ("createdAt", "_id") WHERE "isOwnerNotified" = false AND "deletedAt" IS NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_43c53e82c6c74a5d06f5fbdc5d" ON "ScheduledMaintenanceInternalNote" ("createdAt", "_id") WHERE "isOwnerNotified" = false AND "deletedAt" IS NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_47a4e0d6ef199ff6a503f26769" ON "ScheduledMaintenancePublicNote" ("createdAt", "_id") WHERE "isOwnerNotified" = false AND "deletedAt" IS NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_469a20b2ed027480c1a7ed195a" ON "StatusPageAnnouncement" ("createdAt", "_id") WHERE "isOwnerNotified" = false AND "deletedAt" IS NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_6e8085a9c45cbae913313836a7" ON "Incident" ("createdAt", "_id") WHERE "isOwnerNotifiedOfResourceCreation" = false AND "deletedAt" IS NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_fec02ea0f707ba44b79ae1a909" ON "Monitor" ("createdAt", "_id") WHERE "isOwnerNotifiedOfResourceCreation" = false AND "deletedAt" IS NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_acabbd42b184d7cddbae8b0344" ON "ScheduledMaintenance" ("createdAt", "_id") WHERE "isOwnerNotifiedOfResourceCreation" = false AND "deletedAt" IS NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_51b0a5ab5be3c058dc54f862cb" ON "StatusPage" ("createdAt", "_id") WHERE "isOwnerNotifiedOfResourceCreation" = false AND "deletedAt" IS NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_03c0560258718e28cdea8e63a7" ON "Alert" ("createdAt", "_id") WHERE "isOwnerNotifiedOfAlertCreation" = false AND "deletedAt" IS NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_1601c9b2a6987f074cd2af25e4" ON "AlertEpisode" ("createdAt", "_id") WHERE "isOwnerNotifiedOfEpisodeCreation" = false AND "deletedAt" IS NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_3c72e9381fccb323f6ad93b4b1" ON "IncidentEpisode" ("createdAt", "_id") WHERE "isOwnerNotifiedOfEpisodeCreation" = false AND "deletedAt" IS NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_d201e3e1672e2f1834c443294c" ON "IncidentMember" ("createdAt", "_id") WHERE "isMemberNotified" = false AND "deletedAt" IS NULL`,
    );

    // The full indexes of the flags.
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_0ea6641468483b2ace63144031"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_0a79e63f3551c714f68cf74697"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_5a1a64bc4c38107b25a4bdcd17"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_fc7f8772f2daabc44003ba6550"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_084ad34d5d2dd9f6619006a061"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_58aa5722dde40c062793ede637"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_582d48a4d9cce7dd74ea1dd282"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_8bbc15605fce799ab2abf6532b"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_51d2371a3486316187d867b633"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_3a0c81b3e3e570221c5253bc14"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_a45d77147c5dfd7a913795e13f"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_2e0c6dd840bbc05b9a5117f882"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_39a27db645744ef9177d4ab7c9"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_0b7ec5df94e08afda7569ea1ff"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_3c5cbb3fcaf6be56918520501c"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_c3ad64a7aaf39c1f7885527e24"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_b4c392c3163a2a32da5b401c91"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_c8306d145e77473ee7ac859a0d"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_b8a8b32e0d7e06ed8a9a3171ab"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_d2c672ed402faa9398c77c812c"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_9a4c42288b10fe27e6cd655a0d"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_4fa4419db77dc98e15a610dbda"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_0c2358ce5ea46732d76c4cbb26"`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `CREATE INDEX "IDX_0ea6641468483b2ace63144031" ON "MonitorStatusTimeline" ("isOwnerNotified") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_0a79e63f3551c714f68cf74697" ON "AlertStateTimeline" ("isOwnerNotified") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_5a1a64bc4c38107b25a4bdcd17" ON "IncidentStateTimeline" ("isOwnerNotified") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_fc7f8772f2daabc44003ba6550" ON "AlertEpisodeStateTimeline" ("isOwnerNotified") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_084ad34d5d2dd9f6619006a061" ON "IncidentEpisodeStateTimeline" ("isOwnerNotified") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_58aa5722dde40c062793ede637" ON "ScheduledMaintenanceStateTimeline" ("isOwnerNotified") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_582d48a4d9cce7dd74ea1dd282" ON "IncidentInternalNote" ("isOwnerNotified") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_8bbc15605fce799ab2abf6532b" ON "IncidentPublicNote" ("isOwnerNotified") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_51d2371a3486316187d867b633" ON "AlertInternalNote" ("isOwnerNotified") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_3a0c81b3e3e570221c5253bc14" ON "AlertEpisodeInternalNote" ("isOwnerNotified") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_a45d77147c5dfd7a913795e13f" ON "IncidentEpisodeInternalNote" ("isOwnerNotified") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_2e0c6dd840bbc05b9a5117f882" ON "IncidentEpisodePublicNote" ("isOwnerNotified") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_39a27db645744ef9177d4ab7c9" ON "ScheduledMaintenanceInternalNote" ("isOwnerNotified") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_0b7ec5df94e08afda7569ea1ff" ON "ScheduledMaintenancePublicNote" ("isOwnerNotified") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_3c5cbb3fcaf6be56918520501c" ON "StatusPageAnnouncement" ("isOwnerNotified") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_c3ad64a7aaf39c1f7885527e24" ON "Incident" ("isOwnerNotifiedOfResourceCreation") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_b4c392c3163a2a32da5b401c91" ON "Monitor" ("isOwnerNotifiedOfResourceCreation") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_c8306d145e77473ee7ac859a0d" ON "ScheduledMaintenance" ("isOwnerNotifiedOfResourceCreation") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_b8a8b32e0d7e06ed8a9a3171ab" ON "StatusPage" ("isOwnerNotifiedOfResourceCreation") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_d2c672ed402faa9398c77c812c" ON "Alert" ("isOwnerNotifiedOfAlertCreation") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_9a4c42288b10fe27e6cd655a0d" ON "AlertEpisode" ("isOwnerNotifiedOfEpisodeCreation") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_4fa4419db77dc98e15a610dbda" ON "IncidentEpisode" ("isOwnerNotifiedOfEpisodeCreation") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_0c2358ce5ea46732d76c4cbb26" ON "IncidentMember" ("isMemberNotified") `,
    );

    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_f36df8fb34d62743d582a60647"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_22d1456261288b11e51d32f74a"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_d5dd661b1892e499660e077b88"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_f980778a56820973d31d4057b5"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_4ab59cf56062fad8236de56ce5"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_9bf148ae2fe3358c2c81a18fca"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_ae2b90b8deb5c5e0ff3ec5f8ad"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_ce472738c249a2cd08a2352904"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_a747f4a785b29f9d29e0640a5d"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_c2e32d3930392ddb63a24b013f"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_5e1957bb6e9ed73c2a5a546b15"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_43c53e82c6c74a5d06f5fbdc5d"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_47a4e0d6ef199ff6a503f26769"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_469a20b2ed027480c1a7ed195a"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_6e8085a9c45cbae913313836a7"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_fec02ea0f707ba44b79ae1a909"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_acabbd42b184d7cddbae8b0344"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_51b0a5ab5be3c058dc54f862cb"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_03c0560258718e28cdea8e63a7"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_1601c9b2a6987f074cd2af25e4"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_3c72e9381fccb323f6ad93b4b1"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_d201e3e1672e2f1834c443294c"`,
    );
  }
}
