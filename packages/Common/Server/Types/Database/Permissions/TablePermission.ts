import DatabaseRequestType from "../../BaseDatabase/DatabaseRequestType";
import BillingPermissions from "./BillingPermission";
import EditionPermissions from "./EditionPermission";
import PublicPermission from "./PublicPermission";
import BaseModel, {
  DatabaseBaseModelType,
} from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DatabaseCommonInteractionProps from "../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import { getCanonicalModelOrNew } from "../../../../Types/Database/CanonicalModelInstance";
import DatabaseCommonInteractionPropsUtil, {
  PermissionType,
} from "../../../../Types/BaseDatabase/DatabaseCommonInteractionPropsUtil";
import NotAuthorizedException from "../../../../Types/Exception/NotAuthorizedException";
import CaptureSpan from "../../../Utils/Telemetry/CaptureSpan";
import WorkflowPrincipal from "../../../Utils/Workflow/WorkflowPrincipal";
import Permission, {
  PermissionHelper,
  UserPermission,
} from "../../../../Types/Permission";
import HeldPermissionsUtil, {
  HeldPermissions,
} from "../../../../Types/HeldPermissions";

export default class TablePermission {
  @CaptureSpan()
  public static getTablePermission(
    modelType: DatabaseBaseModelType,
    type: DatabaseRequestType,
  ): Array<Permission> {
    let modelPermissions: Array<Permission> = [];
    const model: BaseModel = getCanonicalModelOrNew(modelType);

    if (type === DatabaseRequestType.Create) {
      modelPermissions = model.createRecordPermissions;
    }

    if (type === DatabaseRequestType.Update) {
      modelPermissions = model.updateRecordPermissions;
    }

    if (type === DatabaseRequestType.Delete) {
      modelPermissions = model.deleteRecordPermissions;
    }

    if (type === DatabaseRequestType.Read) {
      modelPermissions = model.readRecordPermissions;
    }

    return modelPermissions;
  }

  /*
   * `updateData` is what an update writes, for the plan check: below a
   * table's update plan, an update that only switches records off is still
   * allowed, and only the data shows whether it does (BillingPermission).
   * Without it, such an update is refused.
   */
  @CaptureSpan()
  public static checkTableLevelPermissions(
    modelType: DatabaseBaseModelType,
    props: DatabaseCommonInteractionProps,
    type: DatabaseRequestType,
    updateData?: unknown,
  ): void {
    // 1 CHECK: PUBLIC check -- Check if this is a public request and if public is allowed.
    PublicPermission.checkIfUserIsLoggedIn(modelType, props, type);

    /*
     * A workflow's step changes nobody's access: it creates, changes and
     * deletes no team, team member, team permission, role or API key
     * permission, though it acts as a Project Admin who may
     * (WorkflowPrincipal.assertDoesNotChangeAccess). Asked before anything
     * else, so the step is told this whatever its plan.
     */
    WorkflowPrincipal.assertDoesNotChangeAccess({
      modelType: modelType,
      props: props,
      type: type,
    });

    /*
     * Nor, on the default permissions, the project's secrets, where
     * OneUptime sends them or what its runbooks run: no runbook variable,
     * monitor secret, BI tool connection or threat intel feed
     * (WorkflowPrincipal.assertDoesNotChangeSecrets). Asked as early, for
     * the same reason.
     */
    WorkflowPrincipal.assertDoesNotChangeSecrets({
      modelType: modelType,
      props: props,
      type: type,
    });

    // 2nd CHECK: Is user project in active state, and on the plan this needs?
    BillingPermissions.checkBillingPermissions(
      modelType,
      props,
      type,
      type === DatabaseRequestType.Update ? updateData : undefined,
    );

    /*
     * 3rd CHECK: Is this a create of enterprise configuration that the
     * edition or the license does not allow? (Reads and deletes always pass.)
     * Updates are checked by UpdatePermission.checkUpdatePermissions instead,
     * which every update runs and which sees what the update writes: an
     * update that only tightens security (rotating a SCIM token) needs no
     * license, and this check, which is not handed the data, could only
     * refuse it.
     */
    if (type !== DatabaseRequestType.Update) {
      EditionPermissions.checkEditionPermissions(modelType, props, type);
    }

    /*
     * 4th CHECK: Does user have access to CRUD data on this model - an allow
     * row for one of its permissions, or for the operational-resource
     * wildcard (HeldPermissionsUtil). Blocks are refused in a step of their
     * own (checkTableLevelBlockPermissions).
     */
    const modelPermissions: Array<Permission> =
      TablePermission.getTablePermission(modelType, type);

    if (
      !HeldPermissionsUtil.isGrantedAny(
        TablePermission.getHeldPermissions(props),
        modelPermissions,
        { wildcard: TablePermission.getModelWildcard(modelType, type) },
      )
    ) {
      const permissions: Array<string> =
        PermissionHelper.getPermissionTitles(modelPermissions);

      if (permissions.length === 0) {
        throw new NotAuthorizedException(
          HeldPermissionsUtil.getNobodyMayRefusal({
            recordName: getCanonicalModelOrNew(modelType).singularName,
            operation: type,
          }),
        );
      }

      // What the caller may not do, and who can give them what allows it (#11058).
      throw new NotAuthorizedException(
        HeldPermissionsUtil.getMissingPermissionRefusal({
          operation: type,
          records: HeldPermissionsUtil.getRecordsInSentence(
            getCanonicalModelOrNew(modelType),
          ),
          permissions: modelPermissions,
        }),
      );
    }
  }

  /*
   * What the caller holds, read as the CRUD path reads it: the allow rows
   * and global permissions (Public among them for everyone) and the block
   * rows (DatabaseCommonInteractionPropsUtil.getPermissionRows).
   */
  public static getHeldPermissions(
    props: DatabaseCommonInteractionProps,
  ): HeldPermissions {
    return HeldPermissionsUtil.fromRows({
      rows: DatabaseCommonInteractionPropsUtil.getPermissionRows(props),
    });
  }

  /*
   * The *AllOperationalResources wildcard an operation on the model accepts
   * as well (ReadAllOperationalResources for read, EditAllOperationalResources
   * for update, ...): models marked @OperationalResource only. Scope
   * (All/Owned/Labels) on the permission row is evaluated in a later step,
   * not here.
   */
  public static getModelWildcard(
    modelType: DatabaseBaseModelType,
    type: DatabaseRequestType,
  ): Permission | null {
    return HeldPermissionsUtil.getModelWildcard({
      isOperationalResource:
        getCanonicalModelOrNew(modelType).isOperationalResource,
      operation: type,
    });
  }

  /*
   * The permissions whose allow rows grant this operation
   * (HeldPermissionsUtil.getGrantingPermissions): the model's own list, and
   * its wildcard unless a block with no labels takes the wildcard away or
   * the list is empty (nobody may do the operation). For a later step that
   * weighs the scope of the rows that grant (OwnedScopePermission), or the
   * labels they are limited to (AccessControlPermission). `held` is what the
   * caller holds when the step has read it already (getHeldPermissions).
   */
  public static getGrantingPermissions(
    modelType: DatabaseBaseModelType,
    type: DatabaseRequestType,
    props: DatabaseCommonInteractionProps,
    held?: HeldPermissions,
  ): Array<Permission> {
    return HeldPermissionsUtil.getGrantingPermissions(
      held ?? TablePermission.getHeldPermissions(props),
      {
        modelPermissions: TablePermission.getTablePermission(modelType, type),
        wildcard: TablePermission.getModelWildcard(modelType, type),
      },
    );
  }

  /*
   * Whether the caller may read the table at all, asked before a service's
   * read hook acts on it: the table half of the read the CRUD path weighs
   * after the hooks (an allow row for one of its read permissions, and no
   * block with no labels on any of them), so a hook that does work for the
   * read - asks a payment provider for the project's invoices and writes
   * them again - does it only for a caller the read would let through.
   * OneUptime itself and a master admin read every table.
   */
  @CaptureSpan()
  public static assertCallerMayReadTable(
    modelType: DatabaseBaseModelType,
    props: DatabaseCommonInteractionProps,
  ): void {
    if (props.isRoot || props.isMasterAdmin) {
      return;
    }

    TablePermission.checkTableLevelPermissions(
      modelType,
      props,
      DatabaseRequestType.Read,
    );
    TablePermission.checkTableLevelBlockPermissions(
      modelType,
      props,
      DatabaseRequestType.Read,
    );
  }

  /*
   * A WRITE NEEDS A READ. An update or a delete reaches only records the
   * caller may read (BasePermission.addRecordScopeToQuery), so a caller who
   * may read none of the table's records changes and deletes none of them:
   * one who holds none of the table's read permissions (nor its read
   * wildcard), or whose block with no labels takes one of them away. Refused
   * like a missing write permission, naming the read permissions it needs
   * (HeldPermissionsUtil.getReadForWriteRefusal - the analytics models
   * refuse with the same rule and words).
   */
  @CaptureSpan()
  public static checkTableLevelReadForWrite(
    modelType: DatabaseBaseModelType,
    props: DatabaseCommonInteractionProps,
    type: DatabaseRequestType,
  ): void {
    const refusal: string | null = HeldPermissionsUtil.getReadForWriteRefusal(
      TablePermission.getHeldPermissions(props),
      {
        readPermissions: TablePermission.getTablePermission(
          modelType,
          DatabaseRequestType.Read,
        ),
        wildcard: TablePermission.getModelWildcard(
          modelType,
          DatabaseRequestType.Read,
        ),
        recordName: getCanonicalModelOrNew(modelType).singularName,
        recordsName: HeldPermissionsUtil.getRecordsInSentence(
          getCanonicalModelOrNew(modelType),
        ),
        operation: type,
      },
    );

    if (refusal) {
      throw new NotAuthorizedException(refusal);
    }
  }

  @CaptureSpan()
  public static checkTableLevelBlockPermissions(
    modelType: DatabaseBaseModelType,
    props: DatabaseCommonInteractionProps,
    type: DatabaseRequestType,
  ): void {
    // 1 CHECK: PUBLIC check -- Check if this is a public request and if public is allowed.
    PublicPermission.checkIfUserIsLoggedIn(modelType, props, type);

    // 2nd CHECK: Does user have access to CRUD data on this model.
    const userPermissions: Array<UserPermission> =
      DatabaseCommonInteractionPropsUtil.getUserPermissions(
        props,
        PermissionType.Block,
      );

    const modelPermissions: Array<Permission> =
      TablePermission.getTablePermission(modelType, type);

    /*
     * The user gets one block row per TeamPermission across all of their
     * teams, unmerged and unordered, so the same permission can be blocked
     * both for some labels and for the whole table. A row without labels
     * blocks the whole table and must win whichever row comes first:
     * ReadPermission and AccessControlPermission only enforce the labelled
     * rows, so an unlabelled row missed here is enforced nowhere.
     */
    const tableWideBlock: UserPermission | undefined = userPermissions.find(
      (userPermission: UserPermission) => {
        return (
          modelPermissions.includes(userPermission.permission) &&
          (!userPermission.labelIds || userPermission.labelIds.length === 0)
        );
      },
    );

    if (tableWideBlock) {
      const clause: string = HeldPermissionsUtil.formatBlockRefusalClause({
        permission: tableWideBlock.permission,
        teamName: tableWideBlock.teamName,
      });

      throw new NotAuthorizedException(
        `You are not authorized to ${type} ${
          getCanonicalModelOrNew(modelType).singularName
        } because ${clause}.`,
      );
    }
  }
}
