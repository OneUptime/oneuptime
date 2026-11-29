import type DatabaseService from "../../Services/DatabaseService";
import Query from "../../Types/Database/Query";
import Select from "../../Types/Database/Select";
import Sort from "../../Types/Database/Sort";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import { NameHolder } from "../../../Types/Exception/NameTakenException";
import ObjectID from "../../../Types/ObjectID";
import { ARCHIVED_COLUMN } from "../../../Utils/ArchivableValues";

/*
 * THE RECORD A REFUSED NAME IS TAKEN BY, AS ITS REFUSAL MAY NAME IT
 * (#11019, #11397).
 *
 * A refusal of a name another record of its kind has (NameTakenException)
 * carries that record's id beside its code (TAKEN_BY_ID_FIELD,
 * "takenById"), so a program can open the record rather than search for
 * it: the Terraform provider names it, with the exact `terraform import`
 * line that brings it under the configuration. Every check that refuses a
 * taken name hands its holder here - a kind's own (teams, labels, custom
 * roles, variables, custom fields, watchlists, projects), the base
 * service's (@UniqueColumnBy), a project's Require Unique Names, a
 * discovered resource's and a unique index's.
 *
 * Only a record the caller may read is named. It is read once more, by its
 * id, with the caller's own props - on the refusal's path alone, never on a
 * write that goes through. Of a record they may not read (the kind's
 * permissions, its labels or its owners keep it from them) the refusal says
 * only that the name is taken, as it always did. OneUptime's own writes
 * (isRoot) read every record.
 */

// A record's id, as a row, a model or an id holds it.
const readId: (
  record: BaseModel | ObjectID | string | null | undefined,
) => ObjectID | null = (
  record: BaseModel | ObjectID | string | null | undefined,
): ObjectID | null => {
  if (!record) {
    return null;
  }

  if (record instanceof ObjectID) {
    return record;
  }

  if (typeof record === "string") {
    return ObjectID.isValidUUID(record) ? new ObjectID(record) : null;
  }

  const id: unknown =
    (record as unknown as Record<string, unknown>)["_id"] ?? record.id;

  if (id instanceof ObjectID) {
    return id;
  }

  return typeof id === "string" && ObjectID.isValidUUID(id)
    ? new ObjectID(id)
    : null;
};

export default class NameTakenBy {
  // Whether the caller may read a record: only then is it named to them.
  public static async mayRead<TBaseModel extends BaseModel>(data: {
    service: DatabaseService<TBaseModel>;
    id: ObjectID;
    props: DatabaseCommonInteractionProps;
  }): Promise<boolean> {
    if (data.props.isRoot) {
      return true;
    }

    try {
      const record: TBaseModel | null = await data.service.findOneBy({
        query: { _id: data.id.toString() } as unknown as Query<TBaseModel>,
        select: { _id: true } as Select<TBaseModel>,
        props: data.props,
      });

      return Boolean(record);
    } catch {
      // Not allowed to read the kind at all.
      return false;
    }
  }

  /*
   * What a refusal says of the record a check found with the name: whether
   * it is archived, and its id where the caller may read it.
   */
  public static async getHolder<TBaseModel extends BaseModel>(data: {
    service: DatabaseService<TBaseModel>;
    // The record that has the name, as the check read it, or its id.
    record: BaseModel | ObjectID | string | null | undefined;
    isArchived?: boolean | undefined;
    props: DatabaseCommonInteractionProps;
  }): Promise<NameHolder> {
    const id: ObjectID | null = readId(data.record);

    const isReadable: boolean = id
      ? await NameTakenBy.mayRead({
          service: data.service,
          id: id,
          props: data.props,
        })
      : false;

    return {
      isArchived: Boolean(data.isArchived),
      ...(isReadable && id ? { id: id.toString() } : {}),
    };
  }

  /*
   * For a check that only counted the records with the name: the one its
   * refusal speaks of, read as OneUptime by the check's own query - one in
   * service before an archived one, so it is archived only when every one
   * is - and what the refusal says of it (getHolder). Nothing found (the
   * record went in between), or a read that fails, names nothing: naming
   * the record only helps, and the refusal stands without it.
   */
  public static async find<TBaseModel extends BaseModel>(data: {
    service: DatabaseService<TBaseModel>;
    query: Query<TBaseModel>;
    props: DatabaseCommonInteractionProps;
  }): Promise<NameHolder> {
    const isArchivable: boolean = data.service
      .getModel()
      .hasColumn(ARCHIVED_COLUMN);

    let record: TBaseModel | null = null;

    try {
      record = await data.service.findOneBy({
        query: data.query,
        select: {
          _id: true,
          ...(isArchivable ? { [ARCHIVED_COLUMN]: true } : {}),
        } as Select<TBaseModel>,
        ...(isArchivable
          ? {
              sort: {
                [ARCHIVED_COLUMN]: SortOrder.Ascending,
              } as Sort<TBaseModel>,
            }
          : {}),
        props: {
          isRoot: true,
        },
      });
    } catch {
      return { isArchived: false };
    }

    return await NameTakenBy.getHolder({
      service: data.service,
      record: record,
      isArchived:
        isArchivable &&
        (record as unknown as Record<string, unknown> | null)?.[
          ARCHIVED_COLUMN
        ] === true,
      props: data.props,
    });
  }
}
