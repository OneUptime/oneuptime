import CreateBy from "../Types/Database/CreateBy";
import DeleteBy from "../Types/Database/DeleteBy";
import { OnCreate, OnDelete, OnUpdate } from "../Types/Database/Hooks";
import QueryHelper from "../Types/Database/QueryHelper";
import ModelPermission from "../Types/Database/Permissions/Index";
import UpdateBy from "../Types/Database/UpdateBy";
import ApiKeyService from "./ApiKeyService";
import ProjectReferencesService from "./ProjectReferencesService";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import DatabaseCommonInteractionPropsUtil, {
  PermissionType,
} from "../../Types/BaseDatabase/DatabaseCommonInteractionPropsUtil";
import PermissionScope from "../../Types/Database/AccessControl/PermissionScope";
import LIMIT_MAX from "../../Types/Database/LimitMax";
import BadDataException from "../../Types/Exception/BadDataException";
import ValueTakenException from "../../Types/Exception/ValueTakenException";
import Exception from "../../Types/Exception/Exception";
import NotAuthorizedException from "../../Types/Exception/NotAuthorizedException";
import Model from "../../Models/DatabaseModels/ApiKeyPermission";
import Label from "../../Models/DatabaseModels/Label";
import ObjectID from "../../Types/ObjectID";
import Permission, { UserPermission } from "../../Types/Permission";
import { PermissionHelper } from "../../Types/PermissionHelper";
import {
  getApiKeyRoleCopyChangeRefusedMessage,
  getPermissionTitleForSentence,
  getTenantPermissionProblem,
  PermissionHolder,
} from "../../Types/Team/CustomRole";
import RelationIdUtil from "../Utils/Database/RelationIdUtil";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import CacheGenerations from "../Infrastructure/CacheGenerations";
import InMemoryTTLCache from "../Infrastructure/InMemoryTTLCache";

/*
 * How long a key's permission rows are kept in a process, at most. A change
 * to them - to a key's own permissions, or to a custom role a key is given
 * (CustomRoleSync) - starts a new generation of its project's cached rows:
 * in this process at once, and in every other process within
 * CacheGenerations.SHARED_READ_TTL_MS, through Redis. While Redis cannot be
 * reached, this TTL is the upper bound for other processes.
 */
const PERMISSIONS_TTL_MS: number = 60 * 1000;

// The Redis namespace of the generations, and how long one is kept there.
export const API_KEY_PERMISSIONS_GENERATION_NAMESPACE: string =
  "api-key-permissions-generation";
const GENERATION_TTL_SECONDS: number = 24 * 60 * 60;

/*
 * Why someone may not reset an API key (assertCallerCanTakeKey): the key's
 * new value would give them a permission they could not give it themselves.
 */
export const getApiKeyTakeRefusedMessage: (data: {
  apiKeyName: string;
  permission: Permission;
}) => string = (data: {
  apiKeyName: string;
  permission: Permission;
}): string => {
  const key: string = data.apiKeyName
    ? `the API key "${data.apiKeyName}"`
    : "this API key";

  return `You can't reset ${key}: it has ${getPermissionTitleForSentence(data.permission)}, and your own access doesn't include that permission at the same or a broader scope. Resetting a key hands you everything it can do, so ask someone who has all of its permissions, such as a Project Owner, to reset it.`;
};

const API_KEY_REFERENCE_KEYS: Array<string> = ["apiKeyId", "apiKey"];
const PROJECT_REFERENCE_KEYS: Array<string> = ["projectId", "project"];

interface CachedApiKeyPermissionRow {
  permission: Permission;
  labelIds: Array<string>;
  isBlockPermission: boolean | undefined;
}

export interface ApiKeyPermissionRow {
  permission: Permission;
  labelIds: Array<ObjectID>;
  isBlockPermission: boolean | undefined;
}

export class Service extends ProjectReferencesService<Model> {
  /*
   * Cache of `(projectId, apiKeyId, generation) -> permission rows`. Project
   * is part of the key and the database query deliberately: even a malformed
   * legacy row that points at another project's API key must never become
   * authority in the project currently being authenticated.
   */
  private permissionCache: InMemoryTTLCache<Array<CachedApiKeyPermissionRow>> =
    new InMemoryTTLCache(10_000);
  private permissionCacheGeneration: number = 0;

  /*
   * Each project's generation of cached key permissions: the shared one,
   * from Redis, and this process's own (CacheGenerations). A change to what
   * a project's keys may do starts a new one (forgetPermissionsOfProjects),
   * so nothing read before it is served again - here at once, and in every
   * other process within a second.
   */
  private generations: CacheGenerations = new CacheGenerations({
    namespace: API_KEY_PERMISSIONS_GENERATION_NAMESPACE,
    ttlSeconds: GENERATION_TTL_SECONDS,
    maxKeys: 10_000,
    description: "API key permissions",
  });

  public constructor() {
    super(Model);
  }

  // Drops every key's cached permissions in this process.
  public clearCache(): void {
    this.permissionCacheGeneration++;
    this.permissionCache.clear();
  }

  /*
   * After what the keys of these projects may do changed - a key's own
   * permission, or a custom role a key is given (CustomRoleSync,
   * ApiKeyCustomRoleService): drops every key's cached permissions here,
   * and starts a new generation of these projects' in every other process,
   * through Redis. Never throws (CacheGenerations).
   */
  @CaptureSpan()
  public async forgetPermissionsOfProjects(
    projectIds: Array<ObjectID | string | undefined | null>,
  ): Promise<void> {
    this.clearCache();

    const keys: Array<string> = projectIds
      .map((projectId: ObjectID | string | undefined | null): string => {
        return projectId ? projectId.toString().toLowerCase() : "";
      })
      .filter((key: string): boolean => {
        return Boolean(key);
      });

    if (keys.length === 0) {
      return;
    }

    await this.generations.bump(keys);
  }

  /**
   * Resolves the permission rows granted to an API key, with a short-lived
   * in-process cache. Returns freshly built objects on every call (hit or
   * miss), so callers never share mutable state with the cache. Use this from
   * the auth hot path instead of calling `findBy` directly.
   */
  @CaptureSpan()
  public async findPermissionsByApiKeyId(
    apiKeyId: ObjectID,
    projectId: ObjectID,
  ): Promise<Array<ApiKeyPermissionRow>> {
    // The project's generation as it stands before the read: never throws.
    const generation: string = await this.generations.get(
      projectId.toString().toLowerCase(),
    );
    const cacheKey: string = `${projectId.toString()}:${apiKeyId.toString()}|${generation}`;

    let cachedRows: Array<CachedApiKeyPermissionRow> | undefined =
      this.permissionCache.get(cacheKey);

    if (cachedRows === undefined) {
      const queryGeneration: number = this.permissionCacheGeneration;
      const rows: Array<Model> = await this.findBy({
        query: {
          apiKeyId: apiKeyId,
          projectId: projectId,
        },
        select: {
          permission: true,
          labels: {
            _id: true,
          },
          isBlockPermission: true,
        },
        limit: LIMIT_MAX,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

      cachedRows = rows.map((row: Model): CachedApiKeyPermissionRow => {
        return {
          permission: row.permission!,
          labelIds: (row.labels ?? []).map((label: Label) => {
            return label.id!.toString();
          }),
          isBlockPermission: row.isBlockPermission,
        };
      });

      /*
       * A permission mutation can commit while this database read is in
       * flight. The success hook increments the generation after commit; do
       * not let a pre-commit result repopulate the cache after that clear.
       */
      if (queryGeneration === this.permissionCacheGeneration) {
        this.permissionCache.set(cacheKey, cachedRows, PERMISSIONS_TTL_MS);
      }
    }

    return cachedRows.map(
      (row: CachedApiKeyPermissionRow): ApiKeyPermissionRow => {
        return {
          permission: row.permission,
          labelIds: row.labelIds.map((id: string) => {
            return new ObjectID(id);
          }),
          isBlockPermission: row.isBlockPermission,
        };
      },
    );
  }

  /**
   * A request tenant is authoritative. Normalize both scalar and relation
   * spellings before any lookup so the IDs we validate are exactly the IDs
   * TypeORM can persist.
   */
  private normalizeReferencesForCreate(createBy: CreateBy<Model>): {
    apiKeyId: ObjectID;
    projectId: ObjectID;
  } {
    const createData: Record<string, unknown> =
      createBy.data as unknown as Record<string, unknown>;
    const requestProjectId: ObjectID | undefined = createBy.props.tenantId;
    const dataProjectId: ObjectID | null = RelationIdUtil.readConsistent(
      createData,
      PROJECT_REFERENCE_KEYS,
      "Project",
    );
    const projectId: ObjectID | undefined =
      requestProjectId || dataProjectId || undefined;
    const apiKeyId: ObjectID | null = RelationIdUtil.readConsistent(
      createData,
      API_KEY_REFERENCE_KEYS,
      "API Key",
    );

    if (!apiKeyId) {
      throw new BadDataException("API Key ID is required to create permission");
    }

    if (!projectId) {
      throw new BadDataException("Project Id is required to create permission");
    }

    if (
      requestProjectId &&
      dataProjectId &&
      requestProjectId.toString() !== dataProjectId.toString()
    ) {
      throw new BadDataException("Invalid API Key ID for this project");
    }

    /*
     * Both relation properties map to the same database columns as their ID
     * siblings. TypeORM gives the relation object persistence significance of
     * its own, so validation of only the scalar IDs is not sufficient: two
     * conflicting values can otherwise pass the hook and the relation can win
     * during save. From here onward the validated scalar IDs are the only
     * persistence source of truth.
     */
    RelationIdUtil.stamp(
      createBy.data as unknown as Record<string, unknown>,
      ["apiKeyId", "apiKey"],
      apiKeyId,
    );
    createBy.data.projectId = projectId;
    delete createBy.data.project;

    return { apiKeyId, projectId };
  }

  /**
   * Resolve the relation by both id and tenant in one root query. Looking up
   * the id alone and trusting the permission row's projectId creates a
   * cross-tenant foreign-key confused-deputy: the database FK proves the key
   * exists, but not that the key belongs to this project.
   */
  private async assertApiKeyBelongsToProject(
    apiKeyId: ObjectID,
    projectId: ObjectID,
  ): Promise<void> {
    const apiKey: unknown = await ApiKeyService.findOneBy({
      query: {
        _id: apiKeyId,
        projectId: projectId,
      },
      select: {
        _id: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!apiKey) {
      throw new BadDataException("Invalid API Key ID for this project");
    }
  }

  private getLabelIds(labels: Array<Label> | undefined): Array<ObjectID> {
    const labelIds: Array<ObjectID> = [];

    for (const label of labels || []) {
      const labelReference: Label & {
        _id?: string | ObjectID | undefined;
      } = label;
      const labelId: string | ObjectID | undefined =
        labelReference.id || labelReference._id;

      if (!labelId) {
        throw new BadDataException(
          "Every API key permission label must have an ID",
        );
      }

      labelIds.push(
        labelId instanceof ObjectID ? labelId : new ObjectID(labelId),
      );
    }

    return labelIds;
  }

  /*
   * A row that reaches the whole project: neither its owners nor its labels
   * narrow it - labels narrow a row whatever scope it is stored with, All
   * included (PermissionHelper.isLimitedToLabels).
   */
  private hasUnrestrictedPermission(
    permissions: Array<UserPermission>,
  ): boolean {
    return permissions.some((permission: UserPermission): boolean => {
      return (
        permission.scope !== PermissionScope.Owned &&
        !PermissionHelper.isLimitedToLabels(permission)
      );
    });
  }

  /**
   * Return true only if the caller holds the requested permission over the
   * entire scope they are trying to delegate. Label-scoped authority can be
   * delegated only to a subset of those labels; an Owned scope cannot be
   * transferred to an API key because API keys have no user/team ownership
   * identity.
   */
  private isPermissionWithinCallerAuthority(data: {
    allowPermissions: Array<UserPermission>;
    blockPermissions: Array<UserPermission>;
    permission: Permission;
    requestedLabelIds: Array<ObjectID>;
  }): boolean {
    const matchingAllows: Array<UserPermission> = data.allowPermissions.filter(
      (permission: UserPermission): boolean => {
        return (
          permission.permission === data.permission &&
          permission.scope !== PermissionScope.Owned
        );
      },
    );
    const matchingBlocks: Array<UserPermission> = data.blockPermissions.filter(
      (permission: UserPermission): boolean => {
        return permission.permission === data.permission;
      },
    );

    const requestedLabels: Array<string> = data.requestedLabelIds.map(
      (labelId: ObjectID): string => {
        return labelId.toString();
      },
    );

    let isAllowed: boolean = this.hasUnrestrictedPermission(matchingAllows);

    if (!isAllowed && requestedLabels.length > 0) {
      const allowedLabelIds: Set<string> = new Set<string>();
      for (const permission of matchingAllows) {
        for (const labelId of permission.labelIds) {
          allowedLabelIds.add(labelId.toString());
        }
      }
      isAllowed = requestedLabels.every((labelId: string): boolean => {
        return allowedLabelIds.has(labelId);
      });
    }

    if (!isAllowed) {
      return false;
    }

    if (matchingBlocks.length === 0) {
      return true;
    }

    if (
      this.hasUnrestrictedPermission(matchingBlocks) ||
      matchingBlocks.some((permission: UserPermission): boolean => {
        return permission.scope === PermissionScope.Owned;
      })
    ) {
      return false;
    }

    /*
     * An unscoped API-key grant includes every label, including any scope the
     * caller is blocked from, so even one scoped block makes it too broad.
     */
    if (requestedLabels.length === 0) {
      return false;
    }

    const blockedLabelIds: Set<string> = new Set<string>();
    for (const permission of matchingBlocks) {
      for (const labelId of permission.labelIds) {
        blockedLabelIds.add(labelId.toString());
      }
    }

    return requestedLabels.every((labelId: string): boolean => {
      return !blockedLabelIds.has(labelId);
    });
  }

  /*
   * A key's copy of a custom role's permission (CustomRoleSync) is the
   * role's: it is changed and removed through the role - or by taking the
   * role from the key - never on its own, or the key would no longer hold
   * what the role gives. Only OneUptime's own writes touch one.
   */
  private assertNoRoleCopies(
    rows: Array<Model>,
    props: DatabaseCommonInteractionProps,
  ): void {
    if (props.isRoot) {
      return;
    }

    const copy: Model | undefined = rows.find((row: Model): boolean => {
      return Boolean(row.apiKeyCustomRoleId || row.customRoleId);
    });

    if (copy) {
      throw new BadDataException(
        getApiKeyRoleCopyChangeRefusedMessage({
          roleName: copy.customRole?.name,
          permission: copy.permission!,
        }),
      );
    }
  }

  /*
   * A key is given only what the permission picker offers
   * (getTenantPermissionProblem), allow or block, by everyone - a project
   * owner and a master admin too, whom the grant ceiling lets give
   * anything. The rest are OneUptime's own to give (every key already holds
   * Logged in User, User and Public), retired, or no permission at all. Only
   * OneUptime's own writes (root: data migrations) are trusted with what
   * they write; the copies of a custom role's rows are written without
   * hooks (CustomRoleSync), and a role holds only what a team may be given.
   * A row already stored is still deleted as any other.
   */
  private assertApiKeyMayBeGiven(
    permission: unknown,
    props: DatabaseCommonInteractionProps,
  ): void {
    if (props.isRoot) {
      return;
    }

    const problem: string | null = getTenantPermissionProblem({
      permission: permission,
      holder: PermissionHolder.ApiKey,
    });

    if (problem) {
      throw new BadDataException(problem);
    }
  }

  // The projects of these rows, each once.
  private getProjectIdsOf(rows: Array<Model>): Array<ObjectID> {
    const projectIds: Map<string, ObjectID> = new Map<string, ObjectID>();

    for (const row of rows) {
      if (row.projectId) {
        projectIds.set(row.projectId.toString().toLowerCase(), row.projectId);
      }
    }

    return Array.from(projectIds.values());
  }

  /**
   * Permission-management is delegation, not a role minting primitive.
   * Owners may delegate anything. A project admin nothing blocks may
   * delegate what Project Admin already does
   * (PermissionHelper.isCoveredByProjectAdmin): ProjectAdmin is not an
   * implication of every permission, as destructive and billing permissions
   * intentionally exclude it in their model ACLs. Every other editor must
   * themselves hold the exact permission and every label scope they place
   * on the API key.
   *
   * Giving a key a custom role is held to it for every permission of the
   * role the key would hold (ApiKeyCustomRoleService), and so is putting a
   * permission into a role a key is given (CustomRolePermissionService).
   */
  public assertCallerCanGrantPermission(data: {
    permission: Permission;
    labels: Array<Label> | undefined;
    projectId: ObjectID;
    props: DatabaseCommonInteractionProps;
  }): void {
    if (data.props.isRoot || data.props.isMasterAdmin) {
      return;
    }

    const scopedProps: DatabaseCommonInteractionProps = {
      ...data.props,
      tenantId: data.projectId,
    };
    const allowPermissions: Array<UserPermission> =
      DatabaseCommonInteractionPropsUtil.getUserPermissions(
        scopedProps,
        PermissionType.Allow,
      );
    const blockPermissions: Array<UserPermission> =
      DatabaseCommonInteractionPropsUtil.getUserPermissions(
        scopedProps,
        PermissionType.Block,
      );

    const hasProjectOwner: boolean = this.isPermissionWithinCallerAuthority({
      allowPermissions,
      blockPermissions,
      permission: Permission.ProjectOwner,
      requestedLabelIds: [],
    });

    if (hasProjectOwner) {
      return;
    }

    // Any block takes part of what Project Admin does away from the caller.
    if (
      PermissionHelper.isCoveredByProjectAdmin(data.permission) &&
      blockPermissions.length === 0 &&
      this.isPermissionWithinCallerAuthority({
        allowPermissions,
        blockPermissions,
        permission: Permission.ProjectAdmin,
        requestedLabelIds: [],
      })
    ) {
      return;
    }

    if (
      !this.isPermissionWithinCallerAuthority({
        allowPermissions,
        blockPermissions,
        permission: data.permission,
        requestedLabelIds: this.getLabelIds(data.labels),
      })
    ) {
      throw new NotAuthorizedException(
        "You cannot grant an API key permission beyond your own authority",
      );
    }
  }

  /*
   * Refuses `props` taking the key `apiKeyId` - resetting it, which answers
   * them its new value (ApiKeyService.onUpdatePermitted) - unless they
   * could give it every permission it allows: its own and its custom
   * roles' copies alike, at their labels, as when each was given
   * (assertCallerCanGrantPermission). Its blocks only take away, and ask
   * nothing. The refusal names the key and the first permission they lack.
   */
  @CaptureSpan()
  public async assertCallerCanTakeKey(data: {
    apiKeyId: ObjectID;
    apiKeyName: string;
    projectId: ObjectID;
    props: DatabaseCommonInteractionProps;
  }): Promise<void> {
    if (data.props.isRoot || data.props.isMasterAdmin) {
      return;
    }

    const allows: Array<Model> = await this.findBy({
      query: {
        apiKeyId: data.apiKeyId,
        projectId: data.projectId,
        isBlockPermission: false,
      },
      select: {
        permission: true,
        labels: {
          _id: true,
        },
      },
      limit: LIMIT_MAX,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    for (const allow of allows) {
      if (!allow.permission) {
        continue;
      }

      try {
        this.assertCallerCanGrantPermission({
          permission: allow.permission,
          labels: allow.labels,
          projectId: data.projectId,
          props: data.props,
        });
      } catch (err) {
        if (err instanceof NotAuthorizedException) {
          throw new NotAuthorizedException(
            getApiKeyTakeRefusedMessage({
              apiKeyName: data.apiKeyName,
              permission: allow.permission,
            }),
          );
        }

        throw err;
      }
    }
  }

  @CaptureSpan()
  protected override async onBeforeCreate(
    createBy: CreateBy<Model>,
  ): Promise<OnCreate<Model>> {
    await super.onBeforeCreate(createBy);

    this.clearCache();

    if (!createBy.data.permission) {
      throw new BadDataException("Permission is required to create permission");
    }

    // Refused before anything is read: whatever the key, it may not hold it.
    this.assertApiKeyMayBeGiven(createBy.data.permission, createBy.props);

    const references: { apiKeyId: ObjectID; projectId: ObjectID } =
      this.normalizeReferencesForCreate(createBy);

    await this.assertApiKeyBelongsToProject(
      references.apiKeyId,
      references.projectId,
    );
    this.assertCallerCanGrantPermission({
      permission: createBy.data.permission,
      labels: createBy.data.labels,
      projectId: references.projectId,
      props: createBy.props,
    });

    const isBlockPermission: boolean = createBy.data.isBlockPermission || false;

    /*
     * Only the key's own rows count: a copy of a custom role's permission is
     * the role's (CustomRoleSync), and the key may hold the same permission
     * of its own beside it - kept when the role is taken away.
     */
    const existingPermission: Model | null = await this.findOneBy({
      query: {
        apiKeyId: references.apiKeyId,
        projectId: references.projectId,
        permission: createBy.data.permission,
        isBlockPermission: isBlockPermission,
        apiKeyCustomRoleId: QueryHelper.isNull(),
      },
      select: {
        _id: true,
      },
      props: {
        isRoot: true,
      },
    });

    // With the code a program tells a taken value by (#10319).
    if (existingPermission) {
      throw new ValueTakenException(
        "This permission is already assigned to this API Key",
        { field: "permission" },
      );
    }

    if (createBy.data.labels && createBy.data.labels.length > 0) {
      // check if the

      const existingPermission: Model | null = await this.findOneBy({
        query: {
          apiKeyId: references.apiKeyId,
          projectId: references.projectId,
          permission: createBy.data.permission,
          isBlockPermission: !isBlockPermission,
          apiKeyCustomRoleId: QueryHelper.isNull(),
        },
        select: {
          _id: true,
          isBlockPermission: true,
          labels: true,
        },
        props: {
          isRoot: true,
        },
      });

      if (existingPermission && (existingPermission.labels?.length || 0) > 0) {
        // if the permission in another block has labels, this permission cannot have labels.

        const blockName: string = existingPermission.isBlockPermission
          ? "block"
          : "allow";

        throw new BadDataException(
          `Restriction labels are already assigned to this permission in the ${blockName} permission list. To assign restriction labels to this permission, remove the restriction labels from the ${blockName} permission`,
        );
      }
    }

    return { createBy, carryForward: null };
  }

  @CaptureSpan()
  protected override async onBeforeUpdate(
    updateBy: UpdateBy<Model>,
  ): Promise<OnUpdate<Model>> {
    await super.onBeforeUpdate(updateBy);

    /*
     * We don't know which keys are being updated without a query; updates
     * are rare so clearing is cheap.
     */
    this.clearCache();

    updateBy.query = await ModelPermission.checkUpdateQueryPermissions(
      Model,
      updateBy.query,
      updateBy.data,
      updateBy.props,
    );
    /*
     * The permissions the update writes, with the update held to them
     * (findRowsAndHoldUpdateToThem) - their labels read whole, so a label
     * filter cannot hide part of a saved block's scope.
     */
    const existingPermissions: Array<Model> =
      await this.findRowsAndHoldUpdateToThem(updateBy, {
        _id: true,
        labels: {
          _id: true,
        },
        isBlockPermission: true,
        projectId: true,
        apiKeyId: true,
        permission: true,
        apiKeyCustomRoleId: true,
        customRoleId: true,
        customRole: {
          name: true,
        },
      });

    this.assertNoRoleCopies(existingPermissions, updateBy.props);

    const rawUpdatedPermission: unknown = updateBy.data.permission;
    if (
      rawUpdatedPermission !== undefined &&
      typeof rawUpdatedPermission !== "string"
    ) {
      throw new BadDataException("Invalid API Key permission");
    }
    const updatedPermission: Permission | undefined = rawUpdatedPermission as
      | Permission
      | undefined;

    const isLabelsUpdateRequested: boolean = updateBy.data.labels !== undefined;
    if (
      isLabelsUpdateRequested &&
      updateBy.data.labels !== null &&
      !Array.isArray(updateBy.data.labels)
    ) {
      throw new BadDataException("Invalid API Key permission labels");
    }
    const updatedLabels: Array<Label> | undefined =
      updateBy.data.labels === null
        ? []
        : Array.isArray(updateBy.data.labels)
          ? (updateBy.data.labels as unknown as Array<Label>)
          : undefined;

    const rawUpdatedIsBlockPermission: unknown =
      updateBy.data.isBlockPermission;
    if (
      rawUpdatedIsBlockPermission !== undefined &&
      typeof rawUpdatedIsBlockPermission !== "boolean"
    ) {
      throw new BadDataException("Invalid API Key block permission value");
    }
    const updatedIsBlockPermission: boolean | undefined =
      rawUpdatedIsBlockPermission as boolean | undefined;

    for (const existingPermission of existingPermissions) {
      const projectId: ObjectID | undefined = existingPermission.projectId;
      const apiKeyId: ObjectID | undefined = existingPermission.apiKeyId;
      // What the row holds once the change is written, whatever it changes.
      const permission: Permission | undefined =
        updatedPermission === undefined
          ? existingPermission.permission
          : updatedPermission;

      this.assertApiKeyMayBeGiven(permission, updateBy.props);

      if (!projectId || !apiKeyId || !permission) {
        throw new BadDataException("Invalid API Key permission");
      }

      if (
        updateBy.props.tenantId &&
        updateBy.props.tenantId.toString() !== projectId.toString()
      ) {
        throw new BadDataException("Invalid API Key ID for this project");
      }

      await this.assertApiKeyBelongsToProject(apiKeyId, projectId);
      // Changing a block's permission or labels can restore its old scope.
      if (existingPermission.isBlockPermission) {
        this.assertCallerCanGrantPermission({
          permission: existingPermission.permission!,
          labels: existingPermission.labels,
          projectId,
          props: updateBy.props,
        });
      }
      this.assertCallerCanGrantPermission({
        permission,
        labels: isLabelsUpdateRequested
          ? updatedLabels
          : existingPermission.labels,
        projectId,
        props: updateBy.props,
      });

      if (
        updatedPermission !== undefined ||
        updatedIsBlockPermission !== undefined
      ) {
        const duplicatePermission: Model | null = await this.findOneBy({
          query: {
            _id: QueryHelper.notEquals(existingPermission.id!),
            apiKeyId,
            projectId,
            permission,
            isBlockPermission:
              updatedIsBlockPermission === undefined
                ? existingPermission.isBlockPermission || false
                : updatedIsBlockPermission,
            apiKeyCustomRoleId: QueryHelper.isNull(),
          },
          select: {
            _id: true,
          },
          props: {
            isRoot: true,
          },
        });

        // With the code a program tells a taken value by (#10319).
        if (duplicatePermission) {
          throw new ValueTakenException(
            "This permission is already assigned to this API Key",
            { field: "permission" },
          );
        }
      }
    }

    if (updateBy.data.labels && updateBy.data.labels.length > 0) {
      for (const alreadySavedPermission of existingPermissions) {
        // check if the

        const isBlockPermission: boolean =
          alreadySavedPermission.isBlockPermission || false;

        const existingPermission: Model | null = await this.findOneBy({
          query: {
            apiKeyId: alreadySavedPermission.apiKeyId!,
            projectId: alreadySavedPermission.projectId!,
            permission: alreadySavedPermission.permission!,
            isBlockPermission: !isBlockPermission,
            apiKeyCustomRoleId: QueryHelper.isNull(),
          },
          select: {
            _id: true,
            isBlockPermission: true,
            labels: true,
            permission: true,
          },
          props: {
            isRoot: true,
          },
        });

        if (
          existingPermission &&
          (existingPermission.labels?.length || 0) > 0
        ) {
          // if the permission in another block has labels, this permission cannot have labels.

          const blockName: string = existingPermission.isBlockPermission
            ? "block"
            : "allow";

          throw new BadDataException(
            `Restriction labels are already assigned to ${existingPermission.permission} in the ${blockName} permission list. To assign restriction labels to this permission, remove the restriction labels from the ${blockName} list.`,
          );
        }
      }
    }

    // The projects whose keys' cached permissions go once the change is in.
    return {
      updateBy,
      carryForward: this.getProjectIdsOf(existingPermissions),
    };
  }

  @CaptureSpan()
  protected override async onBeforeDelete(
    deleteBy: DeleteBy<Model>,
  ): Promise<OnDelete<Model>> {
    this.clearCache();

    let projectIds: Array<ObjectID> = [];

    if (!deleteBy.props.isRoot && !deleteBy.props.isMasterAdmin) {
      /*
       * The permissions the delete removes - the ones the caller may delete,
       * in the delete's own window - and the delete held to them. A relation
       * filter may select a row, but does not trim its saved labels: those
       * are read by the rows' ids alone.
       */
      const permissions: Array<Model> = await this.findRowsAndHoldDeleteToThem(
        deleteBy,
        {
          _id: true,
          projectId: true,
          permission: true,
          labels: { _id: true },
          isBlockPermission: true,
          apiKeyCustomRoleId: true,
          customRoleId: true,
          customRole: {
            name: true,
          },
        },
      );

      this.assertNoRoleCopies(permissions, deleteBy.props);

      projectIds = this.getProjectIdsOf(permissions);

      for (const permission of permissions) {
        /*
         * Revoking an allow cannot expand access. Removing a deny can expose
         * an existing allow, so it requires authority over the entire deny.
         */
        if (permission.isBlockPermission) {
          if (!permission.projectId || !permission.permission) {
            throw new BadDataException("Invalid API Key permission");
          }
          if (
            !deleteBy.props.tenantId ||
            deleteBy.props.tenantId.toString() !==
              permission.projectId.toString()
          ) {
            throw new BadDataException("Invalid API Key ID for this project");
          }
          this.assertCallerCanGrantPermission({
            permission: permission.permission,
            labels: permission.labels,
            projectId: permission.projectId,
            props: deleteBy.props,
          });
        }
      }
    }

    // The projects whose keys' cached permissions go once the delete is in.
    return { deleteBy, carryForward: projectIds };
  }

  @CaptureSpan()
  protected override async onCreateSuccess(
    _onCreate: OnCreate<Model>,
    createdItem: Model,
  ): Promise<Model> {
    await this.forgetPermissionsOfProjects([createdItem.projectId]);
    return createdItem;
  }

  @CaptureSpan()
  protected override async onUpdateSuccess(
    onUpdate: OnUpdate<Model>,
    _updatedItemIds: Array<ObjectID>,
  ): Promise<OnUpdate<Model>> {
    await this.forgetPermissionsOfProjects(
      (onUpdate.carryForward as Array<ObjectID> | null) || [],
    );
    return onUpdate;
  }

  @CaptureSpan()
  protected override async onDeleteSuccess(
    onDelete: OnDelete<Model>,
    _itemIdsBeforeDelete: Array<ObjectID>,
  ): Promise<OnDelete<Model>> {
    // The rows' projects, and the request's own when it names one.
    await this.forgetPermissionsOfProjects([
      ...((onDelete.carryForward as Array<ObjectID> | null) || []),
      onDelete.deleteBy?.props?.tenantId,
    ]);
    return onDelete;
  }

  protected override async onCreateError(error: Exception): Promise<Exception> {
    this.clearCache();
    return error;
  }

  protected override async onUpdateError(error: Exception): Promise<Exception> {
    this.clearCache();
    return error;
  }

  protected override async onDeleteError(error: Exception): Promise<Exception> {
    this.clearCache();
    return error;
  }
}

export default new Service();
