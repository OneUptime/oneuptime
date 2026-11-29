import BaseModel from "../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import { TableColumnMetadata } from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import Dictionary from "../../Types/Dictionary";
import LabelAccess from "../../Types/LabelAccess/LabelAccess";
import PermissionGate from "./PermissionGate";
import { OtherRecordOfRow, PartRowLock } from "./RecordAccessScope";
import { getRecordLabelIds } from "./RecordLocks";
import RecordsById from "./RecordsById";
import React from "react";

/*
 * THE LABELS OF THE OTHER RECORDS A PART'S ROWS NAME (#11510), for a list
 * of the part on its record's page: a monitor's probes list reads each
 * probe's labels, a status page's resources list each monitor's and
 * monitor group's, so that each row's change and delete is weighed by the
 * labels of every record it names (RecordAccessScope.getPartRowLock), as
 * the server weighs it.
 *
 * Read once for the rows on screen, one request per kind, and only for a
 * reader the part's row lock is for - one whose grants of the part are
 * limited to labels or blocked on some. A record that cannot be read - its
 * kind's read is not the reader's - is not known: its rows stay locked by
 * the record's labels and owners alone, and the server keeps the last word.
 */

// One relation naming the rows' other records, as the list reads it.
interface OtherRecordRelation {
  relation: string;
  isList: boolean;
  relatedModel: BaseModel;
  labelsColumn: string;
}

export interface PartRowLabels {
  // Whether the labels have been read for the rows given.
  isRead: boolean;
  // By relation, then by the related record's id in lower case: its labels' ids.
  labelsByRelation: Map<string, Map<string, Array<string>>>;
}

/*
 * The relations of `lock` the list can read: each a relation of `model` to
 * a kind that carries labels, which the reader may read on the part and on
 * that kind - or null when one of them cannot be, and the rows are left to
 * the record's labels and owners alone.
 */
export function getReadableOtherRecordRelations(
  model: BaseModel,
  lock: PartRowLock | undefined,
): Array<OtherRecordRelation> | null {
  if (!lock || lock.relations.length === 0) {
    return null;
  }

  const relations: Array<OtherRecordRelation> = [];

  for (const relation of lock.relations) {
    const metadata: TableColumnMetadata | undefined =
      model.getTableColumnMetadata(relation);

    if (
      !metadata ||
      typeof metadata.modelType !== "function" ||
      (metadata.type !== TableColumnType.Entity &&
        metadata.type !== TableColumnType.EntityArray)
    ) {
      return null;
    }

    const relatedModel: BaseModel = new (metadata.modelType as {
      new (): BaseModel;
    })();
    const labelsColumn: string | null = relatedModel.getAccessControlColumn();

    if (
      !labelsColumn ||
      !PermissionGate.canReadColumn(model, relation) ||
      !PermissionGate.canReadColumn(relatedModel, labelsColumn)
    ) {
      return null;
    }

    relations.push({
      relation: relation,
      isList: metadata.type === TableColumnType.EntityArray,
      relatedModel: relatedModel,
      labelsColumn: labelsColumn,
    });
  }

  return relations;
}

/*
 * What a list of the part reads of each row beyond its columns: the id of
 * every record each relation names, beside what the list reads of it.
 */
export function getOtherRecordSelect(
  relations: ReadonlyArray<OtherRecordRelation>,
  select: Dictionary<unknown>,
): Dictionary<unknown> {
  const withIds: Dictionary<unknown> = { ...select };

  for (const relation of relations) {
    const selected: unknown = withIds[relation.relation];

    withIds[relation.relation] = {
      ...(selected && typeof selected === "object"
        ? (selected as Dictionary<unknown>)
        : {}),
      _id: true,
    };
  }

  return withIds;
}

// The ids, in lower case, of the records `row` names through `relation`.
export function getOtherRecordIds(
  row: unknown,
  relation: OtherRecordRelation,
): Array<string> {
  const value: unknown = (row as Dictionary<unknown> | null)?.[
    relation.relation
  ];
  const records: Array<unknown> = Array.isArray(value) ? value : [value];
  const ids: Array<string> = [];

  for (const record of records) {
    const id: string = LabelAccess.readId(
      record && typeof record === "object"
        ? (record as { _id?: unknown; id?: unknown })._id ||
            (record as { _id?: unknown; id?: unknown }).id
        : record,
    );

    if (id && !ids.includes(id)) {
      ids.push(id);
    }
  }

  return ids;
}

/*
 * The other records `row` names, with their labels - or null while one of
 * them is not known: the labels are not read yet, or the record could not
 * be read.
 */
export function getOthersOfRow(data: {
  row: unknown;
  relations: ReadonlyArray<OtherRecordRelation>;
  labels: PartRowLabels;
}): Array<OtherRecordOfRow> | null {
  if (!data.labels.isRead) {
    return null;
  }

  const others: Array<OtherRecordOfRow> = [];

  for (const relation of data.relations) {
    const known: Map<string, Array<string>> | undefined =
      data.labels.labelsByRelation.get(relation.relation);

    for (const id of getOtherRecordIds(data.row, relation)) {
      const labelIds: Array<string> | undefined = known?.get(id);

      if (!labelIds) {
        return null;
      }

      others.push({
        labelIds: labelIds,
        singularName: relation.relatedModel.singularName || "",
        pluralName: relation.relatedModel.pluralName || "",
      });
    }
  }

  return others;
}

/*
 * Reads the labels of the other records `rows` name through `relations`
 * (getReadableOtherRecordRelations), for the rows given: nothing is read
 * without relations or rows. Read again when the rows' records change.
 */
export function usePartRowLabels(data: {
  relations: ReadonlyArray<OtherRecordRelation> | null;
  rows: ReadonlyArray<unknown>;
}): PartRowLabels {
  const idsByRelation: Array<[string, Array<string>]> = (
    data.relations || []
  ).map((relation: OtherRecordRelation): [string, Array<string>] => {
    const ids: Set<string> = new Set<string>();

    for (const row of data.rows) {
      for (const id of getOtherRecordIds(row, relation)) {
        ids.add(id);
      }
    }

    return [relation.relation, Array.from(ids).sort()];
  });

  const key: string = JSON.stringify(idsByRelation);

  const [labels, setLabels] = React.useState<PartRowLabels>({
    isRead: false,
    labelsByRelation: new Map<string, Map<string, Array<string>>>(),
  });

  React.useEffect(() => {
    const relations: ReadonlyArray<OtherRecordRelation> = data.relations || [];

    if (relations.length === 0) {
      setLabels({ isRead: false, labelsByRelation: new Map() });
      return undefined;
    }

    let isCurrent: boolean = true;

    const read: () => Promise<void> = async (): Promise<void> => {
      const labelsByRelation: Map<string, Map<string, Array<string>>> = new Map<
        string,
        Map<string, Array<string>>
      >();

      for (const [relationName, ids] of idsByRelation) {
        const relation: OtherRecordRelation | undefined = relations.find(
          (each: OtherRecordRelation): boolean => {
            return each.relation === relationName;
          },
        );
        const known: Map<string, Array<string>> = new Map<
          string,
          Array<string>
        >();

        labelsByRelation.set(relationName, known);

        if (!relation || ids.length === 0) {
          continue;
        }

        try {
          const records: Array<BaseModel> = await RecordsById.read<BaseModel>({
            modelType: relation.relatedModel.constructor as {
              new (): BaseModel;
            },
            ids: ids,
            select: { [relation.labelsColumn]: { _id: true } } as never,
          });

          for (const record of records) {
            const labelIds: Array<string> | null = getRecordLabelIds(
              record,
              relation.labelsColumn,
            );

            if (labelIds) {
              known.set(LabelAccess.readId(record._id || record.id), labelIds);
            }
          }
        } catch {
          // Not known: the rows naming them stay with the record's locks.
        }
      }

      if (isCurrent) {
        setLabels({ isRead: true, labelsByRelation: labelsByRelation });
      }
    };

    read().catch(() => {
      // Each kind's read says nothing on its own: see above.
    });

    return () => {
      isCurrent = false;
    };
  }, [key]);

  return labels;
}
