import DataMigrationBase from "./DataMigrationBase";
import NetworkDeviceRole from "Common/Models/DatabaseModels/NetworkDeviceRole";
import NetworkDeviceRoleService from "Common/Server/Services/NetworkDeviceRoleService";
import Query from "Common/Types/BaseDatabase/Query";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import logger from "Common/Server/Utils/Logger";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import LIMIT_MAX from "Common/Types/Database/LimitMax";
import ObjectID from "Common/Types/ObjectID";
import { startingIconForRole } from "Common/Types/NetworkDevice/DefaultNetworkDeviceRole";
import { NetworkDeviceRoleIcon } from "Common/Types/NetworkDevice/NetworkDeviceRoleIcon";

/*
 * Device roles can carry an icon, drawn inside their shape on the network map
 * (#12555). A new project's roles are seeded with theirs; this gives every
 * role that existed before the column the icon it would have started with:
 * the one its name suggests ("Kiosk", "UPS", "Badge Reader"), or else the
 * built-in role's (a "Wireless AP" renamed after its maker keeps the access
 * point). A role neither says anything about, such as Host, stays without
 * one and is drawn as its shape alone, exactly as before.
 *
 * Only the roles without an icon are read, in id order from where the last
 * page ended, so a role this fills - which drops out of the query - moves no
 * page under it, and one it leaves empty is read once. Each write is held to
 * "still has no icon", so an icon somebody picked while this ran is never
 * replaced, and two processes running it at once write the same icon twice
 * at worst.
 *
 * A failed write is logged and left: the role keeps no icon, which draws the
 * map it drew yesterday, and the migrations queued behind this one must not
 * wait on a picture. A failed read fails the run, so the runner tries again.
 */
export default class AddIconsToNetworkDeviceRoles extends DataMigrationBase {
  public constructor() {
    super("AddIconsToNetworkDeviceRoles");
  }

  public override async migrate(): Promise<void> {
    let cursor: ObjectID | null = null;

    while (true) {
      const query: Query<NetworkDeviceRole> = {
        topologyIcon: QueryHelper.isNull(),
      };

      if (cursor) {
        (query as unknown as Record<string, unknown>)["_id"] =
          QueryHelper.greaterThan(cursor);
      }

      const roles: Array<NetworkDeviceRole> =
        await NetworkDeviceRoleService.findBy({
          query: query,
          select: {
            _id: true,
            key: true,
            name: true,
            topologyIcon: true,
          },
          sort: {
            _id: SortOrder.Ascending,
          },
          skip: 0,
          limit: LIMIT_MAX,
          props: {
            isRoot: true,
          },
        });

      let lastIdOfPage: ObjectID | null = null;

      for (const role of roles) {
        if (!role.id) {
          continue;
        }

        lastIdOfPage = role.id;
        await this.addIconToRole(role);
      }

      // The last page, or one with no id to read on from: nothing is left.
      if (roles.length < LIMIT_MAX || !lastIdOfPage) {
        return;
      }

      cursor = lastIdOfPage;
    }
  }

  private async addIconToRole(role: NetworkDeviceRole): Promise<void> {
    if (!role.id || role.topologyIcon) {
      return;
    }

    const icon: NetworkDeviceRoleIcon | undefined = startingIconForRole({
      key: role.key,
      name: role.name,
    });

    if (!icon) {
      return;
    }

    try {
      await NetworkDeviceRoleService.updateOneBy({
        query: {
          _id: role.id,
          topologyIcon: QueryHelper.isNull(),
        },
        data: {
          topologyIcon: icon,
        },
        props: {
          isRoot: true,
        },
      });
    } catch (err) {
      logger.error(
        `Failed to add an icon to network device role ${role.id.toString()}:`,
      );
      logger.error(err);
    }
  }

  public override async rollback(): Promise<void> {
    return;
  }
}
