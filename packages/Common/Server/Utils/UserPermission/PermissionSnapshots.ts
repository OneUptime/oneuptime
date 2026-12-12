import { ExpressRequest, ExpressResponse, OneUptimeRequest } from "../Express";
import UserPermissionUtil, { SerializedPermissionHash } from "./UserPermission";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import {
  UserGlobalAccessPermission,
  UserTenantAccessPermission,
} from "../../../Types/Permission";
import {
  GLOBAL_PERMISSIONS_HASH_HEADER,
  PermissionSnapshotAnswer,
  PermissionSnapshotWithHash,
  PROJECT_PERMISSIONS_HASH_HEADER,
} from "../../../Types/PermissionSnapshot";

/*
 * The signed-in person's permission snapshots, as a request's answers tell
 * their browser about them (Types/PermissionSnapshot says why only their
 * hashes go in a header, #13705): their global permissions, and their rows
 * in the project the request's tenantid names, each serialized once, with
 * its hash. Null for one the request has none of.
 */
export interface RequestPermissionSnapshots {
  global: SerializedPermissionHash | null;
  project: SerializedPermissionHash | null;
}

export default class PermissionSnapshots {
  /*
   * The snapshots of the person a request is from, as getUserMiddleware read
   * them onto it. None for a request no person signed in to make: an API
   * key's, or an anonymous one.
   */
  public static ofRequest(req: ExpressRequest): RequestPermissionSnapshots {
    const request: OneUptimeRequest = req as OneUptimeRequest;
    const userId: ObjectID | undefined = request.userAuthorization?.userId;

    if (!userId) {
      return { global: null, project: null };
    }

    const globalPermission: UserGlobalAccessPermission | undefined =
      request.userGlobalAccessPermission;

    const tenantId: ObjectID | undefined = request.tenantId;

    const tenantPermission: UserTenantAccessPermission | undefined = tenantId
      ? request.userTenantAccessPermission?.[tenantId.toString()]
      : undefined;

    return {
      global: globalPermission
        ? UserPermissionUtil.getSerializedGlobalPermission(
            userId,
            globalPermission,
          )
        : null,
      project:
        tenantId && tenantPermission
          ? UserPermissionUtil.getSerializedTenantPermission(
              userId,
              tenantId,
              tenantPermission,
            )
          : null,
    };
  }

  /*
   * Tells the browser which of its snapshots are out of date: the hash of
   * each one the request's own hash does not match, in the answer's header
   * of that name - never the snapshot itself, which the browser asks GET
   * /api/permission-snapshot for. Nothing while the browser's are current.
   */
  public static setHashHeaders(
    req: ExpressRequest,
    res: ExpressResponse,
  ): void {
    const snapshots: RequestPermissionSnapshots =
      PermissionSnapshots.ofRequest(req);

    PermissionSnapshots.setHashHeaderIfChanged({
      req,
      res,
      header: GLOBAL_PERMISSIONS_HASH_HEADER,
      snapshot: snapshots.global,
    });

    PermissionSnapshots.setHashHeaderIfChanged({
      req,
      res,
      header: PROJECT_PERMISSIONS_HASH_HEADER,
      snapshot: snapshots.project,
    });
  }

  /*
   * What GET /api/permission-snapshot answers: each snapshot as it was
   * hashed, byte for byte, beside its hash - the hash the browser sends back
   * with its next requests, so the server says nothing while it holds.
   */
  public static toAnswer(
    snapshots: RequestPermissionSnapshots,
  ): PermissionSnapshotAnswer {
    return {
      globalPermissions: PermissionSnapshots.toSnapshotWithHash(
        snapshots.global,
      ),
      projectPermissions: PermissionSnapshots.toSnapshotWithHash(
        snapshots.project,
      ),
    };
  }

  private static toSnapshotWithHash(
    serialized: SerializedPermissionHash | null,
  ): PermissionSnapshotWithHash | null {
    if (!serialized) {
      return null;
    }

    return {
      snapshot: JSON.parse(serialized.serializedJson) as JSONObject,
      hash: serialized.sha256Hex,
    };
  }

  private static setHashHeaderIfChanged(data: {
    req: ExpressRequest;
    res: ExpressResponse;
    header: string;
    snapshot: SerializedPermissionHash | null;
  }): void {
    if (!data.snapshot) {
      return;
    }

    const sentHash: unknown = data.req.headers?.[data.header];

    if (sentHash === data.snapshot.sha256Hex) {
      return;
    }

    data.res.set(data.header, data.snapshot.sha256Hex);
  }
}
