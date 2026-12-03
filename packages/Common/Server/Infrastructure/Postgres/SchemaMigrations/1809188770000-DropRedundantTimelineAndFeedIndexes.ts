import OnlineDdl from "../OnlineDdl";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration (issue #12209) after the
 * decorators below came off the models. These sit on the tables every change
 * of an incident, alert, episode, maintenance event or monitor writes - the
 * state timelines and the activity feeds - so each cost an index entry on
 * each of those writes, for reads another index of the table serves:
 *
 *   - the parent's own index on a feed ("incidentId" on IncidentFeed, and so
 *     on for every feed) or a timeline ("monitorId" on
 *     MonitorStatusTimeline, ...), whose column leads (parent, "postedAt") or
 *     (parent, "startsAt"): Postgres reads that one for the parent alone, for
 *     the parent's rows newest first, and for the delete of the parent
 *     (ON DELETE CASCADE);
 *   - the timeline triples (parent, "projectId", "startsAt") on
 *     MonitorStatusTimeline, IncidentStateTimeline and
 *     NetworkSiteStatusTimeline: a monitor, incident or site belongs to one
 *     project, so (parent, "startsAt") serves every read that names the
 *     project too, as quickly.
 *
 * Dropped online (DROP INDEX CONCURRENTLY), outside a transaction: a plain
 * DROP INDEX takes ACCESS EXCLUSIVE on its table and queues every read and
 * write behind it. Safe to run again after a stop part way: an index already
 * gone is left gone. DropRedundantIndexesPostgres plans each read these
 * served, on Postgres, before and after; RedundantIndexesGuard keeps new
 * ones out of the models.
 */
export class DropRedundantTimelineAndFeedIndexes1809188770000
  implements MigrationInterface
{
  public name: string = "DropRedundantTimelineAndFeedIndexes1809188770000";

  // DROP INDEX CONCURRENTLY runs outside a transaction.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_bf275671ebcf8ce8f2732175ac"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_a46ee81cc7ef454701aa4c6bc3"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_a5cf6baf897801b9f421440040"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_2cb4090e0213fc3ff03d146c06"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_cf4aea7310bb855873fc40f244"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_fe2dff414a1f67260e3c518981"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_16db786b562f1db40c93d463c7"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_b08773c7902c89740c9df5146f"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_33ba947dcb717fb63951954e12"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_baf2d307e8233b40a9d8022ab8"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_8ddfc43c60bd4f1bf2a43dc2e9"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_c08a7c1ef8d511b335a991aac4"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_466d392af405ccf2e8b552eb0e"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_411146017bcfe98bbe028b8d15"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_8f241a1bd90518432352e8fa16"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_f74177b6675d92243cc0794bd3"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_375d6f86d0f3e152ddf85daea3"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_f4337e6d702257fa1d5cae352b"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_f2a5462cfe73f58878b40ad586"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_24b84143b15a609c310bbbe0a1"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_f79fece2ef9255c2714deb326b"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_83b59956e0e2b2599b9a7ac6f0"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_4eb62dc07d1a2f89eb557056b6"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_0e6aad52ba51f5093b05438183"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_d31a5e31a8725ef418a02bbed0"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_ab5b471a59190bae34a78e4900"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_d212120a2fbbb93154722d83d6"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_51f0acc8226a99082ba95ede8c"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_968b088ca1f06fe098d2c97af0"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_6225a18334f70b2ce9683ad8e3"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_27d9de66dbfa7e333745d18467"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_5ec6e25c2f7da2db4fff8e3363"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_2313cb2cfb4f7c187875a1d4a8"`,
    );
  }

  /*
   * TypeORM reverts a migration inside a transaction whatever its
   * `transaction` says, where an index cannot be built online, so each
   * build is a plain one, as generated.
   * The triples in their own column order, as 1753377161288-MigrationName
   * and 1784757142154-AddNetworkSiteHierarchyAndEndpoints built them: the
   * generator wrote ("projectId", parent, "startsAt"), as TypeORM reads an
   * index's columns in the table's order.
   */
  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `CREATE INDEX "IDX_2313cb2cfb4f7c187875a1d4a8" ON "ServiceFeed" ("serviceId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_5ec6e25c2f7da2db4fff8e3363" ON "CloudResourceFeed" ("cloudResourceId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_27d9de66dbfa7e333745d18467" ON "HostFeed" ("hostId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_6225a18334f70b2ce9683ad8e3" ON "VMwareVCenterFeed" ("vmwareVCenterId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_968b088ca1f06fe098d2c97af0" ON "OpenStackCloudFeed" ("openStackCloudId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_51f0acc8226a99082ba95ede8c" ON "ProxmoxClusterFeed" ("proxmoxClusterId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_d212120a2fbbb93154722d83d6" ON "PodmanHostFeed" ("podmanHostId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_ab5b471a59190bae34a78e4900" ON "XcpNgPoolFeed" ("xcpNgPoolId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_d31a5e31a8725ef418a02bbed0" ON "StorageArrayFeed" ("storageArrayId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_0e6aad52ba51f5093b05438183" ON "CephClusterFeed" ("cephClusterId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_4eb62dc07d1a2f89eb557056b6" ON "DockerSwarmClusterFeed" ("dockerSwarmClusterId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_83b59956e0e2b2599b9a7ac6f0" ON "DockerHostFeed" ("dockerHostId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_f79fece2ef9255c2714deb326b" ON "KubernetesClusterFeed" ("kubernetesClusterId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_24b84143b15a609c310bbbe0a1" ON "MonitorFeed" ("monitorId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_f2a5462cfe73f58878b40ad586" ON "ServiceLevelObjectiveFeed" ("serviceLevelObjectiveId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_f4337e6d702257fa1d5cae352b" ON "IncidentEpisodeStateTimeline" ("incidentEpisodeId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_375d6f86d0f3e152ddf85daea3" ON "AlertEpisodeStateTimeline" ("alertEpisodeId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_f74177b6675d92243cc0794bd3" ON "AlertFeed" ("alertId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_8f241a1bd90518432352e8fa16" ON "AlertStateTimeline" ("alertId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_411146017bcfe98bbe028b8d15" ON "ScheduledMaintenanceStateTimeline" ("scheduledMaintenanceId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_466d392af405ccf2e8b552eb0e" ON "MonitorStatusTimeline" ("monitorId", "projectId", "startsAt") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_c08a7c1ef8d511b335a991aac4" ON "MonitorStatusTimeline" ("monitorId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_8ddfc43c60bd4f1bf2a43dc2e9" ON "DataAssetFeed" ("dataAssetId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_baf2d307e8233b40a9d8022ab8" ON "DataSecurityIssueFeed" ("dataSecurityIssueId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_33ba947dcb717fb63951954e12" ON "DataStoreFeed" ("dataStoreId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_b08773c7902c89740c9df5146f" ON "SecurityCaseFeed" ("securityCaseId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_16db786b562f1db40c93d463c7" ON "IncidentStateTimeline" ("incidentId", "projectId", "startsAt") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_fe2dff414a1f67260e3c518981" ON "IncidentStateTimeline" ("incidentId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_cf4aea7310bb855873fc40f244" ON "IncidentFeed" ("incidentId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_2cb4090e0213fc3ff03d146c06" ON "DatabaseServerFeed" ("databaseServerId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_a5cf6baf897801b9f421440040" ON "CloudAccountFeed" ("cloudAccountId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_a46ee81cc7ef454701aa4c6bc3" ON "NetworkSiteStatusTimeline" ("siteId", "projectId", "startsAt") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_bf275671ebcf8ce8f2732175ac" ON "NetworkSiteStatusTimeline" ("siteId") `,
    );
  }
}
