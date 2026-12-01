import ObjectID from "../../../Types/ObjectID";
import Permission, {
  UserGlobalAccessPermission,
  UserPermission,
  UserTenantAccessPermission,
} from "../../../Types/Permission";
import ApiKeyPermissionService, {
  ApiKeyPermissionRow,
} from "../../Services/ApiKeyPermissionService";
import CaptureSpan from "../Telemetry/CaptureSpan";
import UserPermissionUtil from "../UserPermission/UserPermission";

/*
 * Permission.AuthenticatedRequest is a marker, not a capability. It says "some
 * authenticated principal made this call" - its own definition names API keys
 * first - and unlike every other entry in these lists it has no PermissionProps,
 * so it never appears in the admin picker and nobody can grant or revoke it per
 * key. File and FileModel are the only models that name it, which is what bounds
 * what including it here can widen.
 *
 * It is in the list because of TenantPermission.isAccessGrantedOnlyByCurrentUser.
 * That predicate asks whether the ONLY thing letting a caller through a model's
 * gate is the auto-granted CurrentUser - i.e. whether they are here as nothing
 * more than some logged-in user - and when it says yes the caller is held to
 * rows they own, which an API key can never satisfy because it has no userId.
 * Without AuthenticatedRequest an API key intersects File's create list down to
 * CurrentUser alone and answers yes to that question, which is simply the wrong
 * description of a key: it is not a user acting on their own rows.
 *
 * On File as it stands today the wrong answer is harmless - File declares no
 * user column, so the ownership branch returns before it can bite. The grant is
 * here so that stays a fact about File's schema rather than the only thing
 * holding API-key file access up.
 */
export default class APIKeyAccessPermission {
  @CaptureSpan()
  public static async getDefaultApiGlobalPermission(
    projectId: ObjectID,
  ): Promise<UserGlobalAccessPermission> {
    return {
      projectIds: [projectId],
      globalPermissions: [
        Permission.Public,
        Permission.User,
        Permission.CurrentUser,
        Permission.AuthenticatedRequest,
      ],
      _type: "UserGlobalAccessPermission",
    };
  }

  @CaptureSpan()
  public static async getMasterKeyApiGlobalPermission(
    projectId: ObjectID,
  ): Promise<UserGlobalAccessPermission> {
    return {
      projectIds: [projectId],
      globalPermissions: [
        Permission.Public,
        Permission.User,
        Permission.CurrentUser,
        Permission.AuthenticatedRequest,
        Permission.ProjectOwner,
      ],
      _type: "UserGlobalAccessPermission",
    };
  }

  @CaptureSpan()
  public static async getMasterApiTenantAccessPermission(
    projectId: ObjectID,
  ): Promise<UserTenantAccessPermission> {
    const userPermissions: Array<UserPermission> = [];

    userPermissions.push({
      permission: Permission.ProjectOwner,
      labelIds: [],
      isBlockPermission: false,
      _type: "UserPermission",
    });

    return APIKeyAccessPermission.withApiKeyDefaults(
      projectId,
      userPermissions,
    );
  }

  @CaptureSpan()
  public static async getApiTenantAccessPermission(
    projectId: ObjectID,
    apiKeyId: ObjectID,
  ): Promise<UserTenantAccessPermission> {
    // Get only this key's permissions in this project (cached by both ids).
    const apiKeyPermissionRows: Array<ApiKeyPermissionRow> =
      await ApiKeyPermissionService.findPermissionsByApiKeyId(
        apiKeyId,
        projectId,
      );

    const userPermissions: Array<UserPermission> = apiKeyPermissionRows.map(
      (row: ApiKeyPermissionRow): UserPermission => {
        return {
          permission: row.permission,
          labelIds: row.labelIds,
          isBlockPermission: row.isBlockPermission,
          _type: "UserPermission",
        };
      },
    );

    return APIKeyAccessPermission.withApiKeyDefaults(
      projectId,
      userPermissions,
    );
  }

  /*
   * A key's set in its project: the rows every caller's set starts with
   * (UserPermissionUtil.getDefaultUserTenantAccessPermission), Project API
   * Key, and the key's own rows.
   *
   * Project API Key is what every member's Project User is to the key
   * (#11653). The project's settings, and its SSO providers' names, were
   * read by every caller through the SSO marker the default rows hold - the
   * one a session that has not signed in with the SSO its project requires
   * holds too. Their lists name Project User and Project API Key instead
   * now, so a key reads them as it did, whatever permissions it was given:
   * SSO does not apply to a key.
   */
  public static withApiKeyDefaults(
    projectId: ObjectID,
    keyPermissions: Array<UserPermission>,
  ): UserTenantAccessPermission {
    const permission: UserTenantAccessPermission =
      UserPermissionUtil.getDefaultUserTenantAccessPermission(projectId);

    permission.permissions = [
      ...permission.permissions,
      {
        permission: Permission.ProjectApiKey,
        labelIds: [],
        isBlockPermission: false,
        _type: "UserPermission",
      },
      ...keyPermissions,
    ];

    return permission;
  }
}
