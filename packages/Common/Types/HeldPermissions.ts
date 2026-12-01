import PermissionScope from "./Database/AccessControl/PermissionScope";
import ObjectID from "./ObjectID";
import Permission, { PermissionHelper, UserPermission } from "./Permission";
import { toSentenceTerm } from "./Translator";

/*
 * WHAT A CALLER HOLDS: the one rule behind every "may they do this?" check,
 * on the server and in the dashboard alike.
 *
 * A caller's permissions in a project are rows - one for each permission on
 * each of their teams, or on their API key - and every row is an allow or a
 * block, limited to some labels or not, granted at a scope. The CRUD path
 * reads them like this (TablePermission, AccessControlPermission), and so
 * does everything else that asks whether the caller holds something:
 *
 *   - Only an allow row grants. A block row (isBlockPermission true) names a
 *     permission in order to take it away, so holding one is never holding
 *     the permission. Every stored row says which it is (the column is never
 *     empty); a row built without the flag reads as an allow, here and on
 *     the CRUD path (DatabaseCommonInteractionPropsUtil.getUserPermissions).
 *   - A block with no labels takes the permission away outright: anything
 *     that accepts it is refused, whatever else the caller holds, and a
 *     block on one team wins over an allow on another.
 *   - A block with labels takes the permission away only for records that
 *     carry one of those labels. A check that looks at no record - a route
 *     guard, a button, a realtime room that carries only the ids of records
 *     that changed - is not refused by it: the records are checked when they
 *     are read or written through the CRUD path. A check that hands out or
 *     acts on records the CRUD path does not filter - an AI tool's own
 *     query, a credential's name, a record placed in a notification -
 *     counts it as a refusal (labelledBlocksRefuse).
 *   - An operation on an operational resource (a monitor, an incident, a
 *     dashboard, ...) also accepts the matching *AllOperationalResources
 *     wildcard, as the CRUD path's table check does - unless the wildcard is
 *     blocked itself. The wildcard never opens an operation nobody may do
 *     (an empty list).
 *
 * The server reads the rows from the request (Server/Utils/Permission
 * /CallerPermission), the dashboard from its permission snapshot
 * (UI/Utils/PermissionGate). Both hand them to this file and nothing else
 * decides.
 */

export interface HeldPermissions {
  /*
   * Every permission an allow row grants, whatever its scope or labels, and
   * the caller's global ones.
   */
  allowed: Array<Permission>;
  /*
   * The part of `allowed` that reaches the whole project: granted at scope
   * All, or with no labels and not limited to owned records. A role that
   * cannot be scoped (Project Owner, Project Admin) reaches the whole project
   * whatever scope its row carries, as the read checks treat it.
   */
  allowedProjectWide: Array<Permission>;
  // What a block with no labels takes away outright.
  blocked: Array<Permission>;
  // What a block with labels takes away from the records carrying them.
  blockedForSomeLabels: Array<Permission>;
  /*
   * The team names that carry a table-wide block on each permission, when
   * present on the permission rows (UserPermission.teamName). Omitted when
   * no block row names a team.
   */
  blockedTeamNames?: Partial<Record<Permission, Array<string>>> | undefined;
}

export interface HeldPermissionsOptions {
  /*
   * The *AllOperationalResources wildcard that is accepted as well. Pass it
   * only when the list is an operational resource's own list for the
   * operation (getOperationalWildcard / getColumnWildcard): a list somebody
   * chose by hand is exactly as wide as it says.
   */
  wildcard?: Permission | null | undefined;
  /*
   * Count only grants that reach the whole project: for an action that
   * touches every record of the project, which a grant limited to some
   * labels or to owned records does not reach.
   */
  projectWideOnly?: boolean | undefined;
  /*
   * Count a block with labels as a refusal too: for a check that decides
   * about records whose labels it does not look at.
   */
  labelledBlocksRefuse?: boolean | undefined;
}

// The four operations a list of permissions can stand for.
export type PermissionOperation = "create" | "read" | "update" | "delete";

// One team that gives a permission (HeldPermissionsUtil.getTeamGrants).
export interface TeamGrant {
  // The team's id, in lower case.
  teamId: string;
  // Whether one of the team's rows of it reaches the whole project.
  isProjectWide: boolean;
}

// Every team that gives a permission, and whether a row no team grants holds it too.
export interface TeamGrants {
  teams: Array<TeamGrant>;
  isGrantedByNoTeam: boolean;
}

/*
 * The columns every select may name, whatever the caller holds: the server
 * never checks them (ColumnPermissions.getExcludedColumnNames).
 */
export const ALWAYS_SELECTABLE_COLUMNS: ReadonlyArray<string> = [
  "_id",
  "createdAt",
  "updatedAt",
  "deletedAt",
  "version",
];

interface CachedHeldPermissions {
  length: number;
  held: HeldPermissions;
}

const heldPermissionsByRowsCache: WeakMap<
  ReadonlyArray<UserPermission>,
  CachedHeldPermissions
> = new WeakMap();

export default class HeldPermissionsUtil {
  // A row takes a permission away only when it says it is a block.
  public static isBlockRow(row: UserPermission): boolean {
    return row.isBlockPermission === true;
  }

  // Every other row grants.
  public static isAllowRow(row: UserPermission): boolean {
    return !HeldPermissionsUtil.isBlockRow(row);
  }

  public static hasLabels(row: UserPermission): boolean {
    return Boolean(row.labelIds && row.labelIds.length > 0);
  }

  /*
   * Whether an allow row reaches every record of the project: a row with no
   * labels on it, at scope All or Labels (or a legacy row without a scope),
   * and an All row of a role that cannot be scoped. Labels narrow every
   * other row, one stored as All too (PermissionHelper.isLimitedToLabels).
   * An Owned row reaches only owned records - except on a role that cannot
   * be scoped, which the read checks treat as project-wide whatever its row
   * says.
   */
  public static isProjectWideRow(row: UserPermission): boolean {
    if (row.scope === PermissionScope.Owned) {
      return !PermissionHelper.isScopeApplicable(row.permission);
    }

    return !PermissionHelper.isLimitedToLabels(row);
  }

  /*
   * The teams `rows` are granted on (UserPermission.teamId), each once, in
   * the order the rows name them: the teams whose records an Owned row
   * reaches, beside the caller's own - each team's grant reaching what that
   * team owns, never what only another team of the caller's owns. A row no
   * team grants names none.
   */
  public static getTeamIdsOfRows(
    rows: ReadonlyArray<UserPermission>,
  ): Array<ObjectID> {
    const seen: Set<string> = new Set<string>();
    const teamIds: Array<ObjectID> = [];

    for (const row of rows) {
      if (!row || !row.teamId) {
        continue;
      }

      const key: string = row.teamId.toString().toLowerCase();

      if (seen.has(key)) {
        continue;
      }

      seen.add(key);
      teamIds.push(new ObjectID(row.teamId.toString()));
    }

    return teamIds;
  }

  /*
   * THE TEAMS THAT GIVE A PERMISSION: for a permission that reaches the
   * people of the team it is given to, never anyone else (Manage On-Call
   * Policy User Overrides for Own Team, Types/OnCallDutyPolicy
   * /UserOverrideTeamAccess). Read from `rows` - a caller's rows in one
   * project, as the server's request or the dashboard's snapshot carries
   * them - the allow rows of `permission`, by the team each is granted on
   * (UserPermission.teamId): each team once, in the order the rows name
   * them, with whether one of its rows reaches the whole project
   * (isProjectWideRow) rather than only some labels or owned records.
   * Blocks are the rule's other functions' to weigh (holdsAnyOf); none
   * grants. An allow row no team grants - an API key's, a workflow's - is
   * counted apart (isGrantedByNoTeam): it reaches no team's people.
   */
  public static getTeamGrants(
    rows: ReadonlyArray<UserPermission> | null | undefined,
    permission: Permission,
  ): TeamGrants {
    const grants: TeamGrants = { teams: [], isGrantedByNoTeam: false };
    const byTeam: Map<string, TeamGrant> = new Map<string, TeamGrant>();

    for (const row of Array.isArray(rows) ? rows : []) {
      if (
        !row ||
        row.permission !== permission ||
        HeldPermissionsUtil.isBlockRow(row)
      ) {
        continue;
      }

      const teamId: string | null = HeldPermissionsUtil.readTeamId(row.teamId);

      if (!teamId) {
        grants.isGrantedByNoTeam = true;
        continue;
      }

      const isProjectWide: boolean = HeldPermissionsUtil.isProjectWideRow(row);
      const known: TeamGrant | undefined = byTeam.get(teamId);

      if (known) {
        known.isProjectWide = known.isProjectWide || isProjectWide;
        continue;
      }

      const grant: TeamGrant = { teamId: teamId, isProjectWide: isProjectWide };
      byTeam.set(teamId, grant);
      grants.teams.push(grant);
    }

    return grants;
  }

  /*
   * A row's team as the server's request or the dashboard's snapshot holds
   * it - an ObjectID, its text, or the object it was stored as - in lower
   * case, as ids are compared; null for none.
   */
  public static readTeamId(value: unknown): string | null {
    if (!value) {
      return null;
    }

    let text: string = "";

    if (typeof value === "string") {
      text = value;
    } else if (
      typeof value === "object" &&
      typeof (value as { value?: unknown }).value === "string"
    ) {
      text = (value as { value: string }).value;
    } else {
      text = String(value);
    }

    text = text.trim().toLowerCase();

    return text && text !== "[object object]" ? text : null;
  }

  /*
   * What `rows` (a caller's permission rows in one project) and
   * `globalPermissions` (theirs everywhere, held without labels or scope)
   * hold.
   */
  public static fromRows(data: {
    rows?: ReadonlyArray<UserPermission> | null | undefined;
    globalPermissions?: ReadonlyArray<Permission> | null | undefined;
  }): HeldPermissions {
    const hasGlobalPermissions: boolean = Boolean(
      data.globalPermissions && data.globalPermissions.length > 0,
    );

    if (!hasGlobalPermissions && Array.isArray(data.rows)) {
      const cached: CachedHeldPermissions | undefined =
        heldPermissionsByRowsCache.get(data.rows);

      if (cached && cached.length === data.rows.length) {
        return cached.held;
      }
    }

    const allowedSet: Set<Permission> = new Set<Permission>();
    const allowedProjectWideSet: Set<Permission> = new Set<Permission>();
    const blockedSet: Set<Permission> = new Set<Permission>();
    const blockedForSomeLabelsSet: Set<Permission> = new Set<Permission>();
    const blockedTeamNamesMap: Partial<Record<Permission, Array<string>>> = {};
    let hasBlockedTeamNames: boolean = false;

    for (const permission of data.globalPermissions || []) {
      allowedSet.add(permission);
      allowedProjectWideSet.add(permission);
    }

    // Rows straight from a request or a stored snapshot: anything else is none.
    const rows: ReadonlyArray<UserPermission> = Array.isArray(data.rows)
      ? data.rows
      : [];

    for (const row of rows) {
      if (!row || !row.permission) {
        continue;
      }

      if (HeldPermissionsUtil.isBlockRow(row)) {
        if (HeldPermissionsUtil.hasLabels(row)) {
          blockedForSomeLabelsSet.add(row.permission);
        } else {
          blockedSet.add(row.permission);

          const teamName: string =
            typeof row.teamName === "string" ? row.teamName.trim() : "";

          if (teamName) {
            const existing: Array<string> =
              blockedTeamNamesMap[row.permission] || [];

            if (!existing.includes(teamName)) {
              existing.push(teamName);
              blockedTeamNamesMap[row.permission] = existing;
              hasBlockedTeamNames = true;
            }
          }
        }
        continue;
      }

      allowedSet.add(row.permission);

      if (HeldPermissionsUtil.isProjectWideRow(row)) {
        allowedProjectWideSet.add(row.permission);
      }
    }

    const result: HeldPermissions = {
      allowed: Array.from(allowedSet),
      allowedProjectWide: Array.from(allowedProjectWideSet),
      blocked: Array.from(blockedSet),
      blockedForSomeLabels: Array.from(blockedForSomeLabelsSet),
      ...(hasBlockedTeamNames ? { blockedTeamNames: blockedTeamNamesMap } : {}),
    };

    if (!hasGlobalPermissions && Array.isArray(data.rows)) {
      heldPermissionsByRowsCache.set(data.rows, {
        length: data.rows.length,
        held: result,
      });
    }

    return result;
  }

  /*
   * Whether `held` is a snapshot at all: anything in it, a block included -
   * a member whose every row is a block has one, and it refuses. An empty
   * one has not been read yet (the dashboard's arrives on a response
   * header).
   */
  public static isLoaded(held: HeldPermissions): boolean {
    return (
      held.allowed.length > 0 ||
      held.blocked.length > 0 ||
      held.blockedForSomeLabels.length > 0
    );
  }

  /*
   * A flat list of permissions taken as held - grants that reach the whole
   * project, nothing blocked. For a caller that was handed the list rather
   * than the rows (PermissionUtil.getAllPermissions, which already leaves
   * out what a block takes away).
   */
  public static fromPermissions(
    permissions: ReadonlyArray<Permission> | null | undefined,
  ): HeldPermissions {
    const allowed: Array<Permission> = [...new Set(permissions || [])];

    return {
      allowed: allowed,
      allowedProjectWide: [...allowed],
      blocked: [],
      blockedForSomeLabels: [],
    };
  }

  /*
   * Held as plain grants: what the allow rows give, less what a block with
   * no labels takes away. For a caller that only has a flat list of
   * permissions to compare against (PermissionUtil.getAllPermissions).
   */
  public static getUnblockedPermissions(
    held: HeldPermissions,
  ): Array<Permission> {
    return held.allowed.filter((permission: Permission): boolean => {
      return !held.blocked.includes(permission);
    });
  }

  // The blocks that refuse, given the options.
  public static getRefusingBlocks(
    held: HeldPermissions,
    options?: HeldPermissionsOptions | undefined,
  ): Array<Permission> {
    if (!options?.labelledBlocksRefuse) {
      return held.blocked;
    }

    return [...held.blocked, ...held.blockedForSomeLabels];
  }

  /*
   * Whether a block refuses an operation that accepts `accepted`: a block
   * (with no labels, or any block with labelledBlocksRefuse) on any one of
   * them. The wildcard is not in this list, as on the CRUD path: a block on
   * the wildcard takes away the wildcard, not the operation.
   */
  public static isBlockedFromAny(
    held: HeldPermissions,
    accepted: ReadonlyArray<Permission>,
    options?: HeldPermissionsOptions | undefined,
  ): boolean {
    const blocks: Array<Permission> = HeldPermissionsUtil.getRefusingBlocks(
      held,
      options,
    );

    return accepted.some((permission: Permission): boolean => {
      return blocks.includes(permission);
    });
  }

  /*
   * The allow half alone: an allow row for one of `accepted`, or for the
   * wildcard when one is given, the list is not empty and the wildcard is
   * not blocked itself. For the table check, which refuses blocks in a step
   * of its own (TablePermission.checkTableLevelBlockPermissions).
   */
  public static isGrantedAny(
    held: HeldPermissions,
    accepted: ReadonlyArray<Permission>,
    options?: HeldPermissionsOptions | undefined,
  ): boolean {
    if (accepted.length === 0) {
      return false;
    }

    const grants: Array<Permission> = options?.projectWideOnly
      ? held.allowedProjectWide
      : held.allowed;

    if (
      accepted.some((permission: Permission): boolean => {
        return grants.includes(permission);
      })
    ) {
      return true;
    }

    const wildcard: Permission | null | undefined = options?.wildcard;

    return Boolean(
      wildcard &&
        grants.includes(wildcard) &&
        !HeldPermissionsUtil.getRefusingBlocks(held, options).includes(
          wildcard,
        ),
    );
  }

  /*
   * THE RULE: whether the caller holds one of `accepted` - an allow row for
   * one of them (or for the wildcard), and no block on any of them. An empty
   * list is held by nobody.
   */
  public static holdsAnyOf(
    held: HeldPermissions,
    accepted: ReadonlyArray<Permission>,
    options?: HeldPermissionsOptions | undefined,
  ): boolean {
    if (HeldPermissionsUtil.isBlockedFromAny(held, accepted, options)) {
      return false;
    }

    return HeldPermissionsUtil.isGrantedAny(held, accepted, options);
  }

  /*
   * Whether `held` lets the caller do an operation on a model: an allow row
   * for one of the model's own permissions for it - or, on an operational
   * resource, for the operation's wildcard - and no block with no labels on
   * any of them. The table half of what the CRUD path asks: labels and owned
   * scope are about records, and the records are weighed when they are read
   * or written.
   */
  public static holdsModelPermission(
    held: HeldPermissions,
    data: {
      isOperationalResource: boolean | undefined;
      operation: PermissionOperation | string;
      modelPermissions: ReadonlyArray<Permission>;
    },
    options?: HeldPermissionsOptions | undefined,
  ): boolean {
    return HeldPermissionsUtil.holdsAnyOf(held, data.modelPermissions, {
      ...options,
      wildcard: HeldPermissionsUtil.getModelWildcard({
        isOperationalResource: data.isOperationalResource,
        operation: data.operation,
      }),
    });
  }

  /*
   * Whether `held` lets the caller read, create or update one column, as the
   * server's column check decides it (ColumnPermission): an allow row for
   * one of the column's permissions for the operation - Public counts for
   * everyone, as the server adds it to every caller - no block with no
   * labels on any of them, and the table's wildcard for a column that lets
   * in everyone its table does (getColumnWildcard). A column that names no
   * permission for the operation is closed to everyone.
   */
  public static holdsColumnPermission(
    held: HeldPermissions,
    data: {
      isOperationalResource: boolean | undefined;
      operation: PermissionOperation | string;
      tablePermissions: ReadonlyArray<Permission>;
      columnPermissions: ReadonlyArray<Permission>;
    },
  ): boolean {
    if (data.columnPermissions.length === 0) {
      return false;
    }

    const withPublic: HeldPermissions = held.allowed.includes(Permission.Public)
      ? held
      : {
          ...held,
          allowed: [...held.allowed, Permission.Public],
          allowedProjectWide: [...held.allowedProjectWide, Permission.Public],
        };

    return HeldPermissionsUtil.holdsAnyOf(withPublic, data.columnPermissions, {
      wildcard: HeldPermissionsUtil.getColumnWildcard({
        isOperationalResource: data.isOperationalResource,
        operation: data.operation,
        tablePermissions: data.tablePermissions,
        columnPermissions: data.columnPermissions,
      }),
    });
  }

  /*
   * Whether a select may name a column: a column the server never checks
   * (ALWAYS_SELECTABLE_COLUMNS) when the model declares no read rule for it,
   * and every other column - those too when the model declares one, as a
   * database model does with its own read list - by the permissions it
   * declares for reading (holdsColumnPermission), as the server's column
   * check asks. A column that declares none is closed, as the server's
   * select check closes it.
   */
  public static canSelectColumn(
    held: HeldPermissions,
    data: {
      column: string;
      isOperationalResource: boolean | undefined;
      tablePermissions: ReadonlyArray<Permission>;
      readPermissions: ReadonlyArray<Permission> | null | undefined;
    },
  ): boolean {
    if (
      !data.readPermissions &&
      ALWAYS_SELECTABLE_COLUMNS.includes(data.column)
    ) {
      return true;
    }

    return HeldPermissionsUtil.holdsColumnPermission(held, {
      isOperationalResource: data.isOperationalResource,
      operation: "read",
      tablePermissions: data.tablePermissions,
      columnPermissions: data.readPermissions || [],
    });
  }

  /*
   * The permissions whose allow rows grant an operation, as the CRUD path's
   * table check counts them: the model's own list, and its wildcard unless
   * the list is empty (nobody may do the operation), already names it, or a
   * block with no labels takes the wildcard away. For a later step that
   * weighs the scope of the rows that grant (OwnedScopePermission, and the
   * analytics twin of the table check).
   */
  public static getGrantingPermissions(
    held: HeldPermissions,
    data: {
      modelPermissions: ReadonlyArray<Permission>;
      wildcard: Permission | null | undefined;
    },
  ): Array<Permission> {
    const granting: Array<Permission> = [...data.modelPermissions];

    if (
      !data.wildcard ||
      granting.length === 0 ||
      granting.includes(data.wildcard) ||
      held.blocked.includes(data.wildcard)
    ) {
      return granting;
    }

    return [...granting, data.wildcard];
  }

  /*
   * The permissions whose blocks WITH LABELS narrow an operation's records,
   * as the record rule weighs them (ReadPermission.getLabelledBlockRows, the
   * analytics read scope): the model's own list - a block with labels on one
   * of them takes the records carrying those labels away from the operation
   * - and its wildcard, whose block with labels takes away what the wildcard
   * grants. That is the operation's records too unless the model's own list
   * reaches them anyway, so the wildcard's blocks count only while the
   * wildcard grants (an allow row for it, not blocked outright) and none of
   * the model's own permissions reaches the whole project. A caller who
   * holds the wildcard and a model permission limited to labels as well
   * loses the records carrying both a label of that permission and a label
   * the wildcard's block takes away: the narrower answer, never a wider one.
   */
  public static getLabelBlockingPermissions(
    held: HeldPermissions,
    data: {
      modelPermissions: ReadonlyArray<Permission>;
      wildcard: Permission | null | undefined;
    },
  ): Array<Permission> {
    const blocking: Array<Permission> = [...data.modelPermissions];
    const wildcard: Permission | null | undefined = data.wildcard;

    if (
      !wildcard ||
      blocking.length === 0 ||
      blocking.includes(wildcard) ||
      !held.allowed.includes(wildcard) ||
      held.blocked.includes(wildcard)
    ) {
      return blocking;
    }

    const isOwnListProjectWide: boolean = data.modelPermissions.some(
      (permission: Permission): boolean => {
        return held.allowedProjectWide.includes(permission);
      },
    );

    return isOwnListProjectWide ? blocking : [...blocking, wildcard];
  }

  /*
   * Human-readable permission title for refusal messages: never leak raw enum
   * keys like "ReadProjectIncident" to end users. Falls back to the enum value
   * only when PermissionHelper has no title for it.
   */
  public static getPermissionDisplayTitle(permission: Permission): string {
    return PermissionHelper.getPermissionTitles([permission])[0] || permission;
  }

  /*
   * Plain-language block refusal clause naming the permission by its title
   * (never a raw enum identifier) and naming the blocking team when known.
   */
  public static formatBlockRefusalClause(data: {
    permission: Permission;
    teamNames?: ReadonlyArray<string> | undefined;
    teamName?: string | undefined;
  }): string {
    const title: string = HeldPermissionsUtil.getPermissionDisplayTitle(
      data.permission,
    );
    const names: Array<string> = [];

    for (const candidate of [data.teamName, ...(data.teamNames || [])]) {
      const trimmed: string =
        typeof candidate === "string" ? candidate.trim() : "";

      if (trimmed && !names.includes(trimmed)) {
        names.push(trimmed);
      }
    }

    if (names.length === 1) {
      return `${title} is in the "${names[0]}" team's permission block list`;
    }

    if (names.length > 1) {
      return `${title} is in the ${names
        .map((name: string): string => {
          return `"${name}"`;
        })
        .join(", ")} teams' permission block list`;
    }

    return `${title} is in your team's permission block list`;
  }

  /*
   * Same clause when multiple candidate block rows could be responsible.
   */
  public static formatMultipleBlockRefusalClause(data: {
    permissions: ReadonlyArray<Permission>;
    teamNames?: ReadonlyArray<string> | undefined;
  }): string {
    const titles: Array<string> = Array.from(
      new Set<string>(
        data.permissions.map((permission: Permission): string => {
          return HeldPermissionsUtil.getPermissionDisplayTitle(permission);
        }),
      ),
    );
    const subject: string =
      titles.length === 1 ? titles[0]! : `one of ${titles.join(", ")}`;

    const names: Array<string> = Array.from(
      new Set<string>(
        (data.teamNames || [])
          .map((name: string): string => {
            return name.trim();
          })
          .filter(Boolean),
      ),
    );

    if (names.length === 1) {
      return `${subject} is in the "${names[0]}" team's permission block list`;
    }

    if (names.length > 1) {
      return `${subject} is in the ${names
        .map((name: string): string => {
          return `"${name}"`;
        })
        .join(", ")} teams' permission block list`;
    }

    return `${subject} is in your team's permission block list`;
  }

  /*
   * A WRITE NEEDS A READ, on the table: why a caller may change or delete
   * none of a table's records because they may read none of them - one of
   * its read permissions taken away by a block with no labels, or none of
   * them (nor the read wildcard) held - or null when they may read it. The
   * one rule, and the one wording, the database models
   * (TablePermission.checkTableLevelReadForWrite) and the analytics models
   * (AnalyticsDatabase/ModelPermission) refuse a write with - for the
   * analytics models a create of telemetry too, which writes rows only for
   * the resources its caller may read.
   */
  public static getReadForWriteRefusal(
    held: HeldPermissions,
    data: {
      readPermissions: ReadonlyArray<Permission>;
      wildcard: Permission | null | undefined;
      // The record's name, as the refusal names it (the model's singularName).
      recordName: string | null | undefined;
      /*
       * The records, as a sentence that names them all writes them
       * (getRecordsInSentence): "workflows". The record's name otherwise.
       */
      recordsName?: string | undefined;
      // The write: "create", "update", "delete".
      operation: string;
    },
  ): string | null {
    const blockedReadPermission: Permission | undefined =
      data.readPermissions.find((permission: Permission): boolean => {
        return held.blocked.includes(permission);
      });

    if (blockedReadPermission) {
      const clause: string = HeldPermissionsUtil.formatBlockRefusalClause({
        permission: blockedReadPermission,
        teamNames: held.blockedTeamNames?.[blockedReadPermission],
      });

      return `You are not authorized to ${data.operation} ${data.recordName} because you may not read it: ${clause}.`;
    }

    if (
      HeldPermissionsUtil.isGrantedAny(held, data.readPermissions, {
        wildcard: data.wildcard,
      })
    ) {
      return null;
    }

    const titles: Array<string> = PermissionHelper.getPermissionTitles([
      ...data.readPermissions,
    ]);

    if (titles.length === 0) {
      return `${data.recordName || "These"} records cannot be ${HeldPermissionsUtil.getOperationPastParticiple(
        data.operation,
      )} by anyone, because nobody may read them.`;
    }

    return HeldPermissionsUtil.getMissingPermissionRefusal({
      operation: data.operation,
      records: data.recordsName || data.recordName || "these records",
      permissions: data.readPermissions,
      because: `${
        data.operation === "create" ? "creating" : "changing or deleting"
      } a record needs permission to read it too`,
    });
  }

  /*
   * A MISSING PERMISSION, AS A REFUSAL SAYS IT (#11058): what the caller
   * may not do, then who can give them a permission that allows it, and
   * which. It read "You do not have permissions to read Workflow. You need
   * one of these permissions: Project Owner, Project Admin, Read Workflow",
   * with no full stop, "permissions" where one is meant, and nothing about
   * who can give one. The database models (TablePermission), the analytics
   * models (AnalyticsDatabase/ModelPermission) and a write that needs a read
   * (getReadForWriteRefusal) refuse in these words.
   *
   * Who: a Project Owner gives any permission; a Project Admin only those
   * it holds itself, Project Admin among them (the grant ceiling,
   * TeamPermissionService.assertCanGrantPermission). So a list that holds
   * Project Admin - most do - names both, and one that does not names the
   * owner alone. "You", not "your team": an API key's permissions are given
   * on the key, a person's on their team.
   */
  public static getMissingPermissionRefusal(data: {
    // "read", "create", "update", "delete".
    operation: string;
    /*
     * The records, as the middle of a sentence writes them: "workflows",
     * "API keys" (getRecordsInSentence).
     */
    records: string;
    // The permissions any one of which allows it.
    permissions: ReadonlyArray<Permission>;
    // Why these permissions, after a colon: "creating a record needs ...".
    because?: string | undefined;
  }): string {
    const titles: Array<string> = PermissionHelper.getPermissionTitles([
      ...data.permissions,
    ]);

    const who: string = data.permissions.includes(Permission.ProjectAdmin)
      ? "a Project Owner or Project Admin"
      : "a Project Owner";

    const ask: string =
      titles.length === 1
        ? `Ask ${who} to give you this permission: ${titles[0]}.`
        : `Ask ${who} to give you one of these permissions: ${titles.join(", ")}.`;

    return `You do not have permission to ${data.operation} ${data.records}${
      data.because ? `: ${data.because}` : ""
    }. ${ask}`;
  }

  /*
   * A model's records as the middle of a sentence names them, in English:
   * its plural name, lowered where English lowers it ("Workflows" is
   * "workflows", "API Keys" is "API keys", "On-Call Policies" is "on-call
   * policies").
   */
  public static getRecordsInSentence(model: {
    pluralName?: string | null | undefined;
    singularName?: string | null | undefined;
  }): string {
    const name: string = model.pluralName || model.singularName || "";

    return name ? toSentenceTerm(name) : "these records";
  }

  // An operation as a refusal says it was not done: "created", "updated".
  public static getOperationPastParticiple(operation: string): string {
    switch (operation) {
      case "create":
        return "created";
      case "read":
        return "read";
      case "update":
        return "updated";
      case "delete":
        return "deleted";
      default:
        return `${operation}d`;
    }
  }

  /*
   * An operation no permission allows on a table (#7276): its permission
   * list for the operation is empty, so nobody may do it through the
   * Dashboard or the API - OneUptime keeps such records itself (an alert's
   * feed, an invoice). The database models (TablePermission) and the
   * analytics models (AnalyticsDatabase/ModelPermission) refuse it in these
   * words. It read "update on Alert Feed is not allowed.", the operation in
   * lower case first.
   */
  public static getNobodyMayRefusal(data: {
    recordName: string | null | undefined;
    operation: string;
  }): string {
    return `${data.recordName || "These"} records cannot be ${HeldPermissionsUtil.getOperationPastParticiple(
      data.operation,
    )} through the Dashboard or the API: OneUptime keeps them itself.`;
  }

  // The *AllOperationalResources wildcard for an operation.
  public static getOperationalWildcard(
    operation: PermissionOperation | string,
  ): Permission | null {
    switch (operation) {
      case "create":
        return Permission.CreateAllOperationalResources;
      case "read":
        return Permission.ReadAllOperationalResources;
      case "update":
        return Permission.EditAllOperationalResources;
      case "delete":
        return Permission.DeleteAllOperationalResources;
      default:
        return null;
    }
  }

  /*
   * The wildcard an operation on a model accepts: its operation's wildcard
   * when the model is an operational resource, else none.
   */
  public static getModelWildcard(data: {
    isOperationalResource: boolean | undefined;
    operation: PermissionOperation | string;
  }): Permission | null {
    if (!data.isOperationalResource) {
      return null;
    }

    return HeldPermissionsUtil.getOperationalWildcard(data.operation);
  }

  /*
   * The wildcard a COLUMN of a model accepts: the model's, when the column
   * lets in everyone the table does for the operation - every permission of
   * the table's list is on the column's. A column that is narrower than its
   * table on purpose (a secret only editors read, a value the server alone
   * writes) keeps exactly the list it names.
   */
  public static getColumnWildcard(data: {
    isOperationalResource: boolean | undefined;
    operation: PermissionOperation | string;
    tablePermissions: ReadonlyArray<Permission>;
    columnPermissions: ReadonlyArray<Permission>;
  }): Permission | null {
    if (data.tablePermissions.length === 0) {
      return null;
    }

    const coversTable: boolean = data.tablePermissions.every(
      (permission: Permission): boolean => {
        return data.columnPermissions.includes(permission);
      },
    );

    if (!coversTable) {
      return null;
    }

    return HeldPermissionsUtil.getModelWildcard({
      isOperationalResource: data.isOperationalResource,
      operation: data.operation,
    });
  }
}
