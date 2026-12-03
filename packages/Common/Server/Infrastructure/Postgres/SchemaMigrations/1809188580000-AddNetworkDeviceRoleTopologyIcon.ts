import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then renumbered after
 * the last registered migration.
 *
 * NetworkDeviceRole.topologyIcon: the icon a device role's devices are drawn
 * with inside their shape on the network map (#12555), as the key of one of
 * the icons the map draws ("kiosk", "ups"). Text, as topologyShape is, so a
 * new icon needs no migration.
 *
 * Nullable with no default: a role without one is drawn as its shape alone,
 * as every role was before. The AddIconsToNetworkDeviceRoles data migration
 * then gives the roles that already exist the icon their name or built-in
 * key suggests. Adding a nullable column with no default rewrites nothing.
 */
export class AddNetworkDeviceRoleTopologyIcon1809188580000
  implements MigrationInterface
{
  public name: string = "AddNetworkDeviceRoleTopologyIcon1809188580000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "NetworkDeviceRole" ADD "topologyIcon" character varying(100)`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "NetworkDeviceRole" DROP COLUMN "topologyIcon"`,
    );
  }
}
