import OwnedScopePermission, {
  OwnedRecords,
  ParentLinks,
} from "../../../Server/Types/Database/Permissions/OwnedScopePermission";
import QueryHelper from "../../../Server/Types/Database/QueryHelper";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import { FindWhereProperty } from "../../../Types/BaseDatabase/Query";
import ObjectID from "../../../Types/ObjectID";

type OwnedIdsLookup = (
  modelType: { new (): BaseModel },
  props: DatabaseCommonInteractionProps,
  teamIds: ReadonlyArray<ObjectID>,
) => Promise<Array<ObjectID>>;

/*
 * THE RECORDS THE OWNED SCOPE REACHES, AS LISTS OF IDS, for a test without a
 * database. A query the scope narrows reads who owns what in its own
 * statement, by a subquery over the owner tables (#12191), which no table
 * kept in memory can answer. Here it keeps instead to the ids
 * getAllowedResourceIds lists - as the test stubs it (and counted by its spy
 * on it), or from the owner services' reads the test stubs - on the column
 * the scope narrows (QueryHelper.any, or inOrNull for rows that may name no
 * parent), or through the join table linking a record to its parents
 * (anyOfEntitiesInManyToMany): the lists the scope narrowed by before.
 *
 * The two are held to the same records on Postgres, where this runs over the
 * real owner tables as the code was
 * (Tests/Server/Services/OwnedRecordsInOneStatementPostgres).
 */
export default function readOwnedRecordsAsLists(): jest.SpyInstance {
  return jest
    .spyOn(OwnedScopePermission as never, "getOwnedRecords")
    .mockImplementation((async (
      modelType: { new (): BaseModel },
      props: DatabaseCommonInteractionProps,
      teamIds: ReadonlyArray<ObjectID>,
    ): Promise<OwnedRecords> => {
      const getAllowedResourceIds: OwnedIdsLookup = (
        OwnedScopePermission as unknown as {
          getAllowedResourceIds: OwnedIdsLookup;
        }
      ).getAllowedResourceIds.bind(OwnedScopePermission);

      const ids: Array<ObjectID> = await getAllowedResourceIds(
        modelType,
        props,
        teamIds,
      );

      return {
        onColumn: (options: { orNull: boolean }): FindWhereProperty<any> => {
          return options.orNull
            ? QueryHelper.inOrNull(ids)
            : QueryHelper.any(ids);
        },
        linkedThrough: (parentLinks: ParentLinks): FindWhereProperty<any> => {
          return QueryHelper.anyOfEntitiesInManyToMany({
            values: ids,
            ...parentLinks,
          });
        },
      };
    }) as never);
}
