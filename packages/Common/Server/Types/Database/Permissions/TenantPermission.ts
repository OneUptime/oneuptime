import DatabaseRequestType from "../../BaseDatabase/DatabaseRequestType";
import Query from "../Query";
import Select from "../Select";
import BasePermission, {
  CheckPermissionBaseInterface,
  RecordScopeOptions,
} from "./BasePermission";
import TablePermission from "./TablePermission";
import BaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import EqualTo from "../../../../Types/BaseDatabase/EqualTo";
import EqualToOrNull from "../../../../Types/BaseDatabase/EqualToOrNull";
import Includes from "../../../../Types/BaseDatabase/Includes";
import IncludesAll from "../../../../Types/BaseDatabase/IncludesAll";
import IncludesNone from "../../../../Types/BaseDatabase/IncludesNone";
import IncludesNoneOrNull from "../../../../Types/BaseDatabase/IncludesNoneOrNull";
import IsNull from "../../../../Types/BaseDatabase/IsNull";
import NotEqual from "../../../../Types/BaseDatabase/NotEqual";
import NotEqualOrNull from "../../../../Types/BaseDatabase/NotEqualOrNull";
import NotNull from "../../../../Types/BaseDatabase/NotNull";
import DatabaseCommonInteractionProps from "../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import DatabaseCommonInteractionPropsUtil, {
  PermissionType,
} from "../../../../Types/BaseDatabase/DatabaseCommonInteractionPropsUtil";
import BadDataException from "../../../../Types/Exception/BadDataException";
import NotAuthorizedException from "../../../../Types/Exception/NotAuthorizedException";
import ObjectID from "../../../../Types/ObjectID";
import Permission from "../../../../Types/Permission";
import CaptureSpan from "../../../Utils/Telemetry/CaptureSpan";
import CallerPlan from "../../../Utils/Billing/CallerPlan";
import ArrayUtil from "../../../../Utils/Array";

/*
 * Permissions auto-granted to every logged-in tenant user. Holding only these
 * (without an actual role permission) does not signal admin authority and so
 * should not unlock cross-row access on models that scope by user.
 *
 * `Permission.ProjectUser` is auto-granted too (AccessTokenService adds it for
 * every project member) but is deliberately NOT listed here. These are
 * granted to callers a model never opted into: any logged-in user, anyone at
 * all, anyone mid-SSO, any API key. `ProjectUser` is different - a model only sees it if it
 * wrote `Permission.ProjectUser` into its own access list, and that is an
 * explicit statement that the whole project may read the table, rows and all.
 * Treating it as auto-granted would silently re-narrow those tables to the
 * caller's own rows and put the shared owner and label pickers back to empty,
 * which is the bug this permission exists to fix.
 */
const AUTO_GRANTED_TENANT_PERMISSIONS: ReadonlyArray<Permission> = [
  Permission.CurrentUser,
  Permission.Public,
  Permission.UnAuthorizedSsoUser,
  /*
   * Every API key holds it in its project, whatever it was given
   * (APIKeyAccessPermission): it stands where the SSO marker above stood
   * for keys (#11653), so it signals no more authority than that did.
   */
  Permission.ProjectApiKey,
];

export default class TenantPermission {
  /*
   * How many of the caller's projects a request across projects works out
   * at the same time: each project's check may look up the records the
   * caller owns there (OwnedScopePermission), and the projects do not wait
   * on one another, but they are read a few at a time rather than all at
   * once on the shared database pool.
   */
  public static readonly PROJECT_CONCURRENCY: number = 4;

  /*
   * Why an update or a delete that names no project - or asks across
   * projects - is refused (addTenantScopeToQuery), and what to do instead.
   */
  public static getWriteAcrossProjectsMessage(model: BaseModel): string {
    const records: string = (model.pluralName || "records").toLowerCase();

    return `Changes to ${records} are made in one project at a time. Please pass the project ID in the 'tenantid' header.`;
  }

  // Why a read across projects with a filter on the project it cannot work out is refused.
  public static getReadAcrossProjectsFilterMessage(model: BaseModel): string {
    const records: string = (model.pluralName || "records").toLowerCase();

    return `A read of ${records} across projects can filter the project only by its ID or a list of IDs. Please pass the project ID in the 'tenantid' header to read one project.`;
  }

  /*
   * THE PROJECTS A READ ACROSS PROJECTS ASKS FOR, of those its caller
   * belongs to (`projectIds`). Such a read is answered with a query per
   * project, and each names its project in the tenant column - which would
   * replace whatever the read asked of that column. So the read's own
   * filter on the column (`filter`) is worked out here, on each project's
   * ID, as the database works it out on the column, and only the projects
   * it keeps are asked. It only ever narrows: a read of a project the
   * caller is not in asks no project at all. It never asks the caller's
   * own instead - for Project, whose tenant column is its _id, "read
   * project A" was answered with one of the caller's projects, which let
   * someone outside A pass a check that read A as them.
   *
   * IncludesAll on a column of one ID keeps any of its IDs, EqualToOrNull
   * its one ID, NotEqualOrNull every other and IncludesNoneOrNull every one
   * but its IDs, as QueryUtil writes them for the database; no record's
   * tenant column is empty, so the "or empty" half never adds a project. A
   * filter that cannot be worked out on an ID - a text search, a range - is
   * refused, never dropped.
   */
  public static getProjectsTheFilterKeeps(data: {
    filter: unknown;
    projectIds: Array<ObjectID>;
    model: BaseModel;
  }): Array<ObjectID> {
    const filter: unknown = data.filter;

    if (filter === undefined || filter instanceof NotNull) {
      return data.projectIds;
    }

    if (filter === null || filter instanceof IsNull) {
      return [];
    }

    let ids: Array<unknown> | null = null;
    let isExcluded: boolean = false;

    if (typeof filter === "string" || filter instanceof ObjectID) {
      ids = [filter];
    } else if (filter instanceof EqualTo || filter instanceof EqualToOrNull) {
      ids = [filter.value];
    } else if (filter instanceof NotEqual || filter instanceof NotEqualOrNull) {
      ids = [filter.value];
      isExcluded = true;
    } else if (filter instanceof Includes || filter instanceof IncludesAll) {
      ids = filter.values;
    } else if (
      filter instanceof IncludesNone ||
      filter instanceof IncludesNoneOrNull
    ) {
      ids = filter.values;
      isExcluded = true;
    }

    const idKeys: Array<string | null> = (ids || []).map((id: unknown) => {
      return TenantPermission.getProjectIdKey(id);
    });

    if (!ids || idKeys.includes(null)) {
      throw new BadDataException(
        TenantPermission.getReadAcrossProjectsFilterMessage(data.model),
      );
    }

    return data.projectIds.filter((projectId: ObjectID) => {
      return (
        idKeys.includes(TenantPermission.getProjectIdKey(projectId)) !==
        isExcluded
      );
    });
  }

  /*
   * An ID as the database compares it: a uuid, whatever its case. Null for
   * a value that is not an ID.
   */
  private static getProjectIdKey(value: unknown): string | null {
    if (typeof value === "string" || value instanceof ObjectID) {
      return value.toString().toLowerCase();
    }

    return null;
  }

  /*
   * `updateData` is what an update writes, handed on to each project's own
   * permission check in a multi-tenant request: below a table's update plan
   * only an update that switches records off passes (BillingPermission).
   */
  /*
   * `sort`: a read's order, held in each project as its select is (#8839).
   * `options`: how each project's record rule treats the select
   * (RecordScopeOptions) - a read across projects that leaves its columns
   * kept to labels out of the rows their grants do not reach (#11438).
   */
  @CaptureSpan()
  public static async addTenantScopeToQuery<TBaseModel extends BaseModel>(
    modelType: { new (): TBaseModel },
    query: Query<TBaseModel>,
    select: Select<TBaseModel> | null,
    props: DatabaseCommonInteractionProps,
    type: DatabaseRequestType,
    updateData?: unknown,
    sort?: unknown,
    options?: RecordScopeOptions,
  ): Promise<Query<TBaseModel>> {
    const model: BaseModel = new modelType();

    const tenantColumn: string | null = model.getTenantColumn();

    if (props.isMultiTenantRequest && !model.canQueryMultiTenant()) {
      throw new BadDataException(
        `isMultiTenantRequest not allowed on ${model.singularName}`,
      );
    }

    const isAccessGrantedOnlyByCurrentUser: boolean =
      TenantPermission.isAccessGrantedOnlyByCurrentUser(modelType, props, type);
    const userColumn: string | null = model.getUserColumn();

    /*
     * CurrentUser is an auto-granted permission, not a tenant-wide role. A
     * query operation that relies on it must declare an ownership column so
     * the permission can be converted into a row predicate.
     */
    if (
      isAccessGrantedOnlyByCurrentUser &&
      type !== DatabaseRequestType.Create &&
      !userColumn
    ) {
      throw new NotAuthorizedException(
        `Current user scope is not configured for ${model.singularName}.`,
      );
    }

    const shouldScopeQueryByCurrentUser: boolean =
      isAccessGrantedOnlyByCurrentUser && Boolean(userColumn);

    /*
     * API keys and other non-user callers can carry the auto-granted
     * CurrentUser permission without having a userId. Such a grant can never
     * be converted into an ownership filter, so reject it instead of running
     * the caller's query without a user scope.
     */
    if (shouldScopeQueryByCurrentUser && !props.userId) {
      throw new NotAuthorizedException(
        `A user session is required to ${type} ${model.singularName}.`,
      );
    }

    // If this model has a tenantColumn, and request has tenantId, and is multiTenantQuery null then add tenantId to query.
    if (tenantColumn && props.tenantId && !props.isMultiTenantRequest) {
      (query as any)[tenantColumn] = props.tenantId;

      /*
       * If Permission.CurrentUser is the only thing letting the user through
       * for this model+operation, also restrict the query to records they own.
       * Otherwise the tenant filter alone leaves the user able to act on any
       * row in the project (CVE-class issue when CurrentUser appears in a
       * model's delete/update list alongside admin permissions).
       */
      if (shouldScopeQueryByCurrentUser) {
        TenantPermission.addCurrentUserScopeToQuery(
          model,
          query,
          props.userId as ObjectID,
        );
      }
    }
    // if model allows user query without tenant, and user column is present, and userId is present, then add userId to query.
    else if (
      model.isUserQueryWithoutTenantAllowed() &&
      model.getUserColumn() &&
      props.userId
    ) {
      TenantPermission.addCurrentUserScopeToQuery(model, query, props.userId);
    } else if (
      tenantColumn &&
      props.userGlobalAccessPermission &&
      (!props.tenantId || props.isMultiTenantRequest)
    ) {
      /*
       * A CHANGE IS MADE IN ONE PROJECT AT A TIME. A read across projects is
       * answered below with a query per project, each checked with its own
       * project's permissions. An update or a delete would have to read its
       * rows by such a query before it writes them, and no read takes one
       * (findBy turns a list into one object), so a write that names no
       * project - or asks across projects - is refused here, before anything
       * is read, in words that say what to do.
       */
      if (
        type === DatabaseRequestType.Update ||
        type === DatabaseRequestType.Delete
      ) {
        throw new BadDataException(
          TenantPermission.getWriteAcrossProjectsMessage(model),
        );
      }

      /*
       * for each of these projectIds,
       * check if they have valid permissions for these projects
       * and if they do, include them in the query.
       */

      const queries: Array<Query<TBaseModel>> = [];

      let projectIDs: Array<ObjectID> = [];

      if (
        props.userGlobalAccessPermission &&
        props.userGlobalAccessPermission.projectIds
      ) {
        projectIDs = props.userGlobalAccessPermission?.projectIds;
      }

      /*
       * The read's own filter on the tenant column chooses among the
       * caller's projects, and is then left to each project's query, which
       * names its project in that column (getProjectsTheFilterKeeps).
       */
      if ((query as any)[tenantColumn] !== undefined) {
        projectIDs = TenantPermission.getProjectsTheFilterKeeps({
          filter: (query as any)[tenantColumn],
          projectIds: projectIDs,
          model: model,
        });

        delete (query as any)[tenantColumn];
      }

      let lastException: Error | null = null;
      const queryForEachProject: Query<TBaseModel> = { ...query };

      /*
       * Each project is checked on its own plan - never on the plan of the
       * project the request named - read when a plan decides the operation
       * (CallerPlan), and with its own permission rows: its grants and
       * blocks narrow its own rows, exactly as a request in that one project
       * is narrowed (BasePermission.addRecordScopeToQuery). A few projects
       * are worked out at a time (PROJECT_CONCURRENCY), however many the
       * caller belongs to. A project whose plan cannot be read, or whose
       * grants refuse the operation, is left out, as one the caller may not
       * reach is.
       */
      const queryByProject: Array<Query<TBaseModel> | Error> = props.userId
        ? await ArrayUtil.mapWithConcurrency(
            projectIDs,
            TenantPermission.PROJECT_CONCURRENCY,
            async (projectId: ObjectID): Promise<Query<TBaseModel> | Error> => {
              try {
                const projectProps: DatabaseCommonInteractionProps =
                  await CallerPlan.withPlanFor({
                    props: CallerPlan.inProjectWithoutPlan(props, projectId),
                    modelType: modelType,
                    type: type,
                    data: updateData,
                  });

                const checkBasePermissions: CheckPermissionBaseInterface<TBaseModel> =
                  await BasePermission.checkPermissions(
                    modelType,
                    { ...queryForEachProject },
                    select,
                    projectProps,
                    type,
                    updateData,
                    sort,
                    options,
                  );

                return { ...checkBasePermissions.query };
              } catch (error) {
                return error instanceof Error
                  ? error
                  : new Error(String(error));
              }
            },
          )
        : [];

      for (const projectQuery of queryByProject) {
        if (projectQuery instanceof Error) {
          // do nothing here. Ignore.
          lastException = projectQuery;
          continue;
        }

        queries.push(projectQuery);
      }

      if (queries.length === 0) {
        throw new NotAuthorizedException(
          lastException?.message ||
            "Does not have permission to read " + model.singularName,
        );
      }

      return queries as any;
    }

    /*
     * A model that relies on CurrentUser must resolve that permission to the
     * requester's exact ownership column. This catches missing decorators and
     * prevents a future model misconfiguration from silently becoming an
     * instance-wide query.
     */
    if (shouldScopeQueryByCurrentUser) {
      const scopedUserId: unknown = (query as any)[userColumn as string];

      if (
        !TenantPermission.isExactUserScope(scopedUserId) ||
        scopedUserId.toString() !== (props.userId as ObjectID).toString()
      ) {
        throw new NotAuthorizedException(
          `Current user scope could not be applied to ${model.singularName}.`,
        );
      }
    }

    return query;
  }

  /*
   * A write keeps to the rows its caller may read. A caller who reads a
   * table only through the automatic CurrentUser permission reads their own
   * rows, so an update or a delete keeps to their own rows too, whatever
   * wider permission lets them write (a role that may repair other
   * members' notification rules, but not read them). Root and master admin
   * callers are left alone, as is a caller with a read grant of their own.
   */
  public static addCurrentUserReadScopeToQuery<TBaseModel extends BaseModel>(
    modelType: { new (): TBaseModel },
    query: Query<TBaseModel>,
    props: DatabaseCommonInteractionProps,
    type: DatabaseRequestType,
  ): Query<TBaseModel> {
    if (
      props.isRoot ||
      props.isMasterAdmin ||
      !TenantPermission.isAccessGrantedOnlyByCurrentUser(
        modelType,
        props,
        DatabaseRequestType.Read,
      )
    ) {
      return query;
    }

    const model: BaseModel = new modelType();

    if (!model.getUserColumn()) {
      throw new NotAuthorizedException(
        `Current user scope is not configured for ${model.singularName}.`,
      );
    }

    if (!props.userId) {
      throw new NotAuthorizedException(
        `A user session is required to ${type} ${model.singularName}.`,
      );
    }

    TenantPermission.addCurrentUserScopeToQuery(model, query, props.userId);

    return query;
  }

  /**
   * Add the authenticated user's ownership predicate without redirecting an
   * operation that explicitly targeted another user. Rejecting a conflict is
   * important because service hooks run before the final permission check;
   * silently replacing the target would let a hook inspect one row and the
   * database operation mutate a different one.
   */
  private static addCurrentUserScopeToQuery<TBaseModel extends BaseModel>(
    model: BaseModel,
    query: Query<TBaseModel>,
    userId: ObjectID,
  ): void {
    const userColumn: string = model.getUserColumn() as string;
    const existingUserScope: unknown = (query as any)[userColumn];

    if (
      existingUserScope !== undefined &&
      (!TenantPermission.isExactUserScope(existingUserScope) ||
        existingUserScope.toString() !== userId.toString())
    ) {
      throw new NotAuthorizedException(
        `You do not have permission to access another user's ${model.singularName}.`,
      );
    }

    (query as any)[userColumn] = userId;
  }

  /**
   * Ownership filters must be exact scalar ids. Query operators such as
   * NotEqual stringify to their wrapped id as well, so comparing only their
   * string value would allow a broad hook query to masquerade as an exact
   * current-user predicate.
   */
  private static isExactUserScope(value: unknown): value is string | ObjectID {
    return typeof value === "string" || value instanceof ObjectID;
  }

  /**
   * True if the only permission letting this user through the table-level
   * check for this op is Permission.CurrentUser. In that case the query must
   * be restricted to rows the user owns (via the model's user column).
   *
   * Public because CreatePermission needs exactly this predicate. Create never
   * reaches addTenantScopeToQuery (see the `type !== DatabaseRequestType.Create`
   * carve-out above), so it enforces ownership on the DATA rather than on a
   * query — but it must decide "is this caller here purely as some logged-in
   * user, or do they hold a real role permission" identically, or the two paths
   * would disagree about who may act on whose rows.
   */
  public static isAccessGrantedOnlyByCurrentUser<TBaseModel extends BaseModel>(
    modelType: { new (): TBaseModel },
    props: DatabaseCommonInteractionProps,
    type: DatabaseRequestType,
  ): boolean {
    const modelPermissions: Array<Permission> =
      TablePermission.getTablePermission(modelType, type);

    if (!modelPermissions.includes(Permission.CurrentUser)) {
      return false;
    }

    const userPermissions: Array<Permission> =
      DatabaseCommonInteractionPropsUtil.getUserPermissions(
        props,
        PermissionType.Allow,
      ).map((up: { permission: Permission }) => {
        return up.permission;
      });

    const intersection: Array<Permission> = userPermissions.filter(
      (p: Permission) => {
        return modelPermissions.includes(p);
      },
    );

    if (!intersection.includes(Permission.CurrentUser)) {
      return false;
    }

    const adminMatch: Array<Permission> = intersection.filter(
      (p: Permission) => {
        return !AUTO_GRANTED_TENANT_PERMISSIONS.includes(p);
      },
    );

    return adminMatch.length === 0;
  }
}
