import DatabaseRequestType from "../../BaseDatabase/DatabaseRequestType";
import OwnedByFilter from "../OwnedByFilter";
import Query from "../Query";
import AccessControlUtil from "./AccessControlPermission";
import BasePermission from "./BasePermission";
import PermissionUtil from "./PermissionsUtil";
import TablePermission from "./TablePermission";
import TenantPermission from "./TenantPermission";
import BaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DatabaseCommonInteractionProps from "../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";

export default class DeletePermission {
  public static async checkDeletePermissionByModel<
    TBaseModel extends BaseModel,
  >(data: {
    fetchModelWithAccessControlIds: () => Promise<TBaseModel | null>;
    isRecordFound?: (query: Query<TBaseModel>) => Promise<boolean>;
    modelType: { new (): TBaseModel };
    props: DatabaseCommonInteractionProps;
  }): Promise<void> {
    // The team's blocks, then the grants limited to labels, on one read.
    await AccessControlUtil.checkRecordByModel<TBaseModel>({
      ...data,
      type: DatabaseRequestType.Delete,
    });
  }

  public static async checkDeletePermission<TBaseModel extends BaseModel>(
    modelType: { new (): TBaseModel },
    query: Query<TBaseModel>,
    props: DatabaseCommonInteractionProps,
  ): Promise<Query<TBaseModel>> {
    query = { ...query };

    // Me and My teams name this caller, as a read's do (BasePermission).
    query = OwnedByFilter.readForCaller(query, props);

    if (props.isRoot || props.isMasterAdmin) {
      query = await PermissionUtil.addTenantScopeToQueryAsRoot(
        modelType,
        query,
        props,
      );
    }

    if (!props.isRoot && !props.isMasterAdmin) {
      // Does the user have permission to delete the object in this table? If no, then throw an error.
      TablePermission.checkTableLevelPermissions(
        modelType,
        props,
        DatabaseRequestType.Delete,
      );

      // Add tenant scope to query.
      query = await TenantPermission.addTenantScopeToQuery(
        modelType,
        query,
        null,
        props,
        DatabaseRequestType.Delete,
      );

      /*
       * The records a delete reaches, by the rule a read and an update
       * follow: label grants, owned records, the record a model is read
       * through, and the label rule with the team's blocks
       * (BasePermission.addRecordScopeToQuery). A delete is made in one
       * project at a time - the tenant scope refuses one that names no
       * project or asks across projects - so this is one project's query.
       */
      query = await BasePermission.addRecordScopeToQuery(
        modelType,
        query,
        null,
        props,
        DatabaseRequestType.Delete,
      );
    }

    return query;
  }
}
