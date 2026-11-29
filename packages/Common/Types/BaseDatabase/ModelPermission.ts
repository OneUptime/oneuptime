import HeldPermissionsUtil, { HeldPermissions } from "../HeldPermissions";
import Permission, {
  PermissionHelper,
  UserPermission,
  UserTenantAccessPermission,
  instanceOfUserTenantAccessPermission,
} from "../Permission";

interface CachedHeldPermissions {
  length: number;
  held: HeldPermissions;
}

const heldPermissionsByRowsCache: WeakMap<
  ReadonlyArray<UserPermission>,
  CachedHeldPermissions
> = new WeakMap();

export default class ModelPermission {
  /*
   * Whether a caller holds one of `modelPermissions`.
   *
   * Given their permission rows in a project, the rows are read by the one
   * rule (HeldPermissionsUtil): an allow row grants, a block row never does,
   * and a block with no labels on any of `modelPermissions` refuses. Given a
   * flat list, the list is taken as the permissions they hold - the
   * dashboard's PermissionUtil.getAllPermissions, which already leaves out
   * what a block takes away.
   */
  public static hasPermissions(
    userProjectPermissions: UserTenantAccessPermission | Array<Permission>,
    modelPermissions: Array<Permission>,
  ): boolean {
    if (instanceOfUserTenantAccessPermission(userProjectPermissions)) {
      const rows: ReadonlyArray<UserPermission> =
        userProjectPermissions.permissions;
      let held: HeldPermissions;

      if (Array.isArray(rows)) {
        const cached: CachedHeldPermissions | undefined =
          heldPermissionsByRowsCache.get(rows);

        if (cached && cached.length === rows.length) {
          held = cached.held;
        } else {
          held = HeldPermissionsUtil.fromRows({ rows });
          heldPermissionsByRowsCache.set(rows, {
            length: rows.length,
            held,
          });
        }
      } else {
        held = HeldPermissionsUtil.fromRows({ rows });
      }

      return HeldPermissionsUtil.holdsAnyOf(held, modelPermissions || []);
    }

    const userPermissions: Array<Permission> =
      userProjectPermissions as Array<Permission>;

    return Boolean(
      userPermissions &&
        PermissionHelper.doesPermissionsIntersect(
          modelPermissions,
          userPermissions,
        ),
    );
  }
}
