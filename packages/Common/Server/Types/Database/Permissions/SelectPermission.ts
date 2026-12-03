import DatabaseRequestType from "../../BaseDatabase/DatabaseRequestType";
import Select from "../Select";
import ColumnPermissions from "./ColumnPermission";
import ColumnRefusalMessage from "./ColumnRefusalMessage";
import BaseModel, {
  DatabaseBaseModelType,
} from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DatabaseCommonInteractionProps from "../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import { getCanonicalModelOrNew } from "../../../../Types/Database/CanonicalModelInstance";
import Columns from "../../../../Types/Database/Columns";
import { getTableColumnNames } from "../../../../Types/Database/TableColumn";
import BadDataException from "../../../../Types/Exception/BadDataException";
import NotAuthorizedException from "../../../../Types/Exception/NotAuthorizedException";
import CaptureSpan from "../../../Utils/Telemetry/CaptureSpan";

export default class SelectPermission {
  @CaptureSpan()
  public static checkSelectPermission<TBaseModel extends BaseModel>(
    modelType: DatabaseBaseModelType,
    select: Select<TBaseModel>,
    props: DatabaseCommonInteractionProps,
  ): void {
    const model: BaseModel = getCanonicalModelOrNew(modelType);

    const canReadOnTheseColumns: Columns =
      ColumnPermissions.getModelColumnsByPermissions(
        modelType,
        ColumnPermissions.getColumnCheckRows(props),
        DatabaseRequestType.Read,
      );

    const tableColumns: ReadonlyArray<string> = getTableColumnNames(model).all;

    const excludedColumnNames: Array<string> =
      ColumnPermissions.getExcludedColumnNamesForRead(props);

    for (const key in select) {
      if (excludedColumnNames.includes(key)) {
        continue;
      }

      if (!canReadOnTheseColumns.columns.includes(key)) {
        if (!tableColumns.includes(key)) {
          throw new BadDataException(
            `Invalid select clause. Cannot select on "${key}". This column does not exist on ${
              model.singularName
            }. Here are the columns you can select on instead: ${tableColumns.join(
              ", ",
            )}`,
          );
        }

        // Who may read it, or that nobody may (ColumnRefusalMessage).
        throw new NotAuthorizedException(
          ColumnRefusalMessage.getSelectRefusal({
            column: key,
            permissions: model.getColumnAccessControlFor(key)?.read || [],
          }),
        );
      }
    }
  }

  /*
   * The select without the columns this caller may not read (#12183), for a
   * read that asks for what its caller may read rather than a refusal at the
   * first column it may not (BaseAPI.readsOnlyReadableColumns) - the MCP
   * server's tools, which select every column of a table. They are the
   * columns checkSelectPermission refuses for want of a permission: one the
   * table does not have is kept, and refused as before. A new select; the
   * one handed in is left as it was.
   *
   * Only for a read in one project, as checkSelectPermission checks it
   * there. A root or master admin read is never checked, and a read across
   * projects is checked in each project with that project's permissions
   * (TenantPermission.addTenantScopeToQuery), which the props of the request
   * do not hold: either select is left whole.
   */
  public static withoutUnreadableColumns<TBaseModel extends BaseModel>(
    modelType: DatabaseBaseModelType,
    select: Select<TBaseModel>,
    props: DatabaseCommonInteractionProps,
  ): Select<TBaseModel> {
    if (
      props.isRoot ||
      props.isMasterAdmin ||
      !props.tenantId ||
      props.isMultiTenantRequest
    ) {
      return { ...select };
    }

    const model: BaseModel = getCanonicalModelOrNew(modelType);

    const canReadOnTheseColumns: Columns =
      ColumnPermissions.getModelColumnsByPermissions(
        modelType,
        ColumnPermissions.getColumnCheckRows(props),
        DatabaseRequestType.Read,
      );

    const tableColumns: ReadonlyArray<string> = getTableColumnNames(model).all;

    const excludedColumnNames: Array<string> =
      ColumnPermissions.getExcludedColumnNamesForRead(props);

    const readable: Record<string, unknown> = {};

    for (const key in select) {
      const isRefusedForPermission: boolean =
        !excludedColumnNames.includes(key) &&
        !canReadOnTheseColumns.columns.includes(key) &&
        tableColumns.includes(key);

      if (!isRefusedForPermission) {
        readable[key] = (select as Record<string, unknown>)[key];
      }
    }

    return readable as Select<TBaseModel>;
  }
}
