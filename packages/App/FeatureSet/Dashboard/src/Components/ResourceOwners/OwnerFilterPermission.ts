import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import PermissionGate, { ModelAction } from "Common/UI/Utils/PermissionGate";

/*
 * Whether the signed-in user may filter a kind of record by its owners.
 *
 * The Owner chip filters by what a kind's owner tables hold - its people in
 * <Kind>OwnerUser, its teams in <Kind>OwnerTeam - and the server holds that
 * filter to a read of them (QueryPermission): someone who may read the
 * records but not who owns them - a custom role - is refused it (403). A
 * page asks this before it offers the chip, so such a person never meets a
 * chip that turns what they read into an error.
 *
 * Until the permission snapshot has landed nobody is known to be refused:
 * the server decides, as it does for every other read.
 */

// A kind's owner tables, and the column of each that names the record.
export interface OwnerTables {
  ownerUserModelType: { new (): BaseModel };
  ownerTeamModelType: { new (): BaseModel };
  // "incidentId", "monitorId": the record each owner row belongs to.
  resourceIdField: string;
}

export const isOwnerFilterRefused: (tables: OwnerTables) => boolean = (
  tables: OwnerTables,
): boolean => {
  if (!PermissionGate.hasPermissionSnapshot()) {
    return false;
  }

  const ownerTables: Array<{
    modelType: { new (): BaseModel };
    ownerColumn: string;
  }> = [
    { modelType: tables.ownerUserModelType, ownerColumn: "userId" },
    { modelType: tables.ownerTeamModelType, ownerColumn: "teamId" },
  ];

  return ownerTables.some(
    (table: { modelType: { new (): BaseModel }; ownerColumn: string }) => {
      const ownerTable: BaseModel = new table.modelType();

      return (
        !PermissionGate.check(ownerTable, ModelAction.Read).isAllowed ||
        !PermissionGate.canReadColumn(ownerTable, tables.resourceIdField) ||
        !PermissionGate.canReadColumn(ownerTable, table.ownerColumn)
      );
    },
  );
};

// Whether any of these kinds refuses the filter: one refusal is enough.
export const isOwnerFilterRefusedForAny: (
  kinds: ReadonlyArray<OwnerTables>,
) => boolean = (kinds: ReadonlyArray<OwnerTables>): boolean => {
  return kinds.some((tables: OwnerTables): boolean => {
    return isOwnerFilterRefused(tables);
  });
};
