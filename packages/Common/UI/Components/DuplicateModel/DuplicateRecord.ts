import BaseModel, {
  DatabaseBaseModelType,
  DbTypes,
} from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import ListResult from "../../../Types/BaseDatabase/ListResult";
import Query from "../../../Types/BaseDatabase/Query";
import Select from "../../../Types/BaseDatabase/Select";
import Sort from "../../../Types/BaseDatabase/Sort";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "../../../Types/Database/LimitMax";
import { TableColumnMetadata } from "../../../Types/Database/TableColumn";
import Dictionary from "../../../Types/Dictionary";
import BadDataException from "../../../Types/Exception/BadDataException";
import NotAuthorizedException from "../../../Types/Exception/NotAuthorizedException";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { getSingleRelations } from "../../../Utils/NewRecordColumns";
import ArchivedValuePicker from "../../Utils/ArchivedValuePicker";
import ModelAPI from "../../Utils/ModelAPI/ModelAPI";
import PermissionGate, {
  ModelAction,
  PermissionGateResult,
} from "../../Utils/PermissionGate";
import {
  DuplicatePart,
  DuplicatePlan,
  getCopiedColumns,
  getPartsForThisPerson,
} from "./DuplicatePlan";

/*
 * THE COPY OF A RECORD, MADE BY ITS PLAN (DuplicatePlan).
 *
 * All that the copy needs is read first, and whether this person may add
 * each part is asked first: most of what can go wrong does so before there is
 * a copy. The record is made next, then its parts, one after another in the
 * original's order. The parts name one another by id - a rule's people the
 * rule, a group the group it is in - and in the copy each names the copy's.
 *
 * A copy without all of its parts looks whole and is not. So when a part
 * cannot be added the copy is taken away again, and who made it is told what
 * could not be added, and why (DuplicateStoppedError).
 */

/*
 * The copy was made and a part of it was refused. The copy is gone again,
 * unless `unfinishedCopy` holds it: it could not be deleted either.
 */
export class DuplicateStoppedError extends Error {
  public constructor(
    // What the part's records are called: "Escalation Rules".
    public readonly partName: string,
    // Why it could not be added, as it was thrown.
    public readonly reason: unknown,
    public readonly unfinishedCopy: BaseModel | null,
  ) {
    super(`The copy's ${partName} could not be added.`);
  }
}

// A part of the original, read whole.
interface OriginalPart {
  part: DuplicatePart;
  columns: Array<string>;
  records: Array<BaseModel>;
}

// The copy's ids, by the original's they stand for.
type CopyIds = Map<string, ObjectID>;

function getIdKey(id: unknown): string {
  return id ? id.toString().toLowerCase() : "";
}

function getNotFoundMessage(model: BaseModel): string {
  return `${model.singularName || "Item"} not found. It may have been deleted.`;
}

// Columns as they are asked for: a list of records by their ids.
function getSelect(
  modelType: DatabaseBaseModelType,
  columns: ReadonlyArray<string>,
): Dictionary<unknown> {
  const model: BaseModel = new modelType();
  const select: Dictionary<unknown> = { _id: true };

  for (const column of columns) {
    select[column] = model.isEntityColumn(column) ? { _id: true } : true;
  }

  return select;
}

/*
 * The labels a record wears are the one pick its copy goes without where one
 * is archived: a new record is never given it. Anything else archived - a
 * status that counts as downtime - decides how the record works: the server
 * refuses the copy, naming what to unarchive.
 */
function getLabelSelect(
  modelType: DatabaseBaseModelType,
  columns: ReadonlyArray<string>,
): Select<BaseModel> {
  return ArchivedValuePicker.getCopySelect(
    modelType,
    (columns.includes("labels") ? { labels: true } : {}) as Select<BaseModel>,
  );
}

async function readOriginal<TBaseModel extends BaseModel>(
  plan: DuplicatePlan<TBaseModel>,
  recordId: ObjectID,
  columns: ReadonlyArray<string>,
): Promise<TBaseModel> {
  const labelSelect: Select<BaseModel> = getLabelSelect(
    plan.modelType,
    columns,
  );

  const original: TBaseModel | null = await ModelAPI.getItem<TBaseModel>({
    modelType: plan.modelType,
    id: recordId,
    select: {
      ...getSelect(plan.modelType, [...columns, ...(plan.alsoRead || [])]),
      ...labelSelect,
    } as Select<TBaseModel>,
  });

  if (!original) {
    throw new BadDataException(getNotFoundMessage(new plan.modelType()));
  }

  return ArchivedValuePicker.withoutArchivedValues<TBaseModel>(
    original,
    labelSelect as Select<TBaseModel>,
  );
}

// The records of a part that belong to `recordId`, all of them, oldest first.
async function readPart(
  part: DuplicatePart,
  recordId: ObjectID,
  columns: ReadonlyArray<string>,
): Promise<Array<BaseModel>> {
  const records: Array<BaseModel> = [];
  let hasMore: boolean = true;

  while (hasMore) {
    const page: ListResult<BaseModel> = await ModelAPI.getList<BaseModel>({
      modelType: part.modelType,
      query: {
        ...part.query,
        [part.recordColumn]: recordId,
      } as unknown as Query<BaseModel>,
      select: getSelect(part.modelType, [
        ...columns,
        ...(part.addedByItself?.knownBy || []),
      ]) as Select<BaseModel>,
      limit: LIMIT_PER_PROJECT,
      skip: records.length,
      sort: { createdAt: SortOrder.Ascending } as Sort<BaseModel>,
    });

    records.push(...page.data);
    hasMore = page.data.length > 0 && records.length < page.count;
  }

  return records;
}

/*
 * Records that can be in one another - a status page's groups - each after
 * the one it is in, so that one is there to be named.
 */
function getOutermostFirst(
  modelType: DatabaseBaseModelType,
  records: ReadonlyArray<BaseModel>,
): Array<BaseModel> {
  const model: BaseModel = new modelType();
  const holderColumns: Array<string> = [...getSingleRelations(modelType)]
    .filter(([, relation]: [string, string]): boolean => {
      const metadata: TableColumnMetadata =
        model.getTableColumnMetadata(relation);
      return metadata.modelType === modelType;
    })
    .map(([idColumn]: [string, string]): string => {
      return idColumn;
    });

  const recordsById: Map<string, BaseModel> = new Map<string, BaseModel>(
    records.map((record: BaseModel): [string, BaseModel] => {
      return [getIdKey(record.id), record];
    }),
  );
  const sorted: Set<BaseModel> = new Set<BaseModel>();

  const add: (record: BaseModel, inside: Array<BaseModel>) => void = (
    record: BaseModel,
    inside: Array<BaseModel>,
  ): void => {
    for (const column of holderColumns) {
      const holder: BaseModel | undefined = recordsById.get(
        getIdKey(record.getValue(column)),
      );

      if (holder && !sorted.has(holder) && !inside.includes(holder)) {
        add(holder, [...inside, record]);
      }
    }

    sorted.add(record);
  };

  for (const record of records) {
    add(record, []);
  }

  return [...sorted];
}

/*
 * Stops a copy whose parts this person may not add before it is made. Until
 * the permissions are known there is no reason to give: the server decides.
 */
function refusePartsNotAllowed(parts: ReadonlyArray<OriginalPart>): void {
  for (const { part, records } of parts) {
    const gate: PermissionGateResult = PermissionGate.check(
      new part.modelType(),
      ModelAction.Create,
    );

    if (records.length > 0 && !gate.isAllowed && gate.disabledReason) {
      throw new NotAuthorizedException(gate.disabledReason);
    }
  }
}

// A new record with these columns of `original`, naming the copy's own records.
function getCopyOf<TBaseModel extends BaseModel>(
  modelType: { new (): TBaseModel },
  original: TBaseModel,
  columns: ReadonlyArray<string>,
  copyIds: CopyIds,
): TBaseModel {
  const copy: TBaseModel = new modelType();
  const singleRelations: Map<string, string> = getSingleRelations(modelType);

  for (const column of columns) {
    const value: DbTypes | undefined = original.getValue<DbTypes>(column);
    const copyId: ObjectID | undefined = singleRelations.has(column)
      ? copyIds.get(getIdKey(value))
      : undefined;

    if (value !== undefined) {
      copy.setValue(column, copyId || value);
    }
  }

  return copy;
}

interface CreatedRecord<TBaseModel extends BaseModel> {
  id: ObjectID;
  record: TBaseModel;
}

async function create<TBaseModel extends BaseModel>(
  modelType: { new (): TBaseModel },
  model: TBaseModel,
  miscDataProps?: JSONObject | undefined,
): Promise<CreatedRecord<TBaseModel>> {
  const response: HTTPResponse<TBaseModel> = (await ModelAPI.create<TBaseModel>(
    { model, modelType, miscDataProps },
  )) as HTTPResponse<TBaseModel>;
  const id: ObjectID | null = response?.data?.id || null;

  if (!id) {
    throw new BadDataException(
      `Could not create ${new modelType().singularName}.`,
    );
  }

  return { id: id, record: response.data };
}

/*
 * Gives a record OneUptime added to the copy the settings of the one it
 * stands for, as far as they can be changed once it is there.
 */
async function giveSettings(
  modelType: DatabaseBaseModelType,
  id: ObjectID,
  copy: BaseModel,
): Promise<void> {
  const settings: JSONObject = BaseModel.toJSON(copy, modelType);

  for (const column of Object.keys(settings)) {
    if (!copy.getColumnAccessControlFor(column)?.update.length) {
      delete settings[column];
    }
  }

  await ModelAPI.updateById({ modelType, id, data: settings });
}

async function addPart(
  original: OriginalPart,
  copyId: ObjectID,
  copyIds: CopyIds,
): Promise<void> {
  const { part, columns, records } = original;

  if (records.length === 0) {
    return;
  }

  const knownBy: ReadonlyArray<string> = part.addedByItself?.knownBy || [];

  const getKnownBy: (record: BaseModel) => string = (
    record: BaseModel,
  ): string => {
    return knownBy
      .map((column: string): string => {
        return getIdKey(record.getValue(column));
      })
      .join(" ");
  };

  const added: Map<string, ObjectID | null> = new Map<
    string,
    ObjectID | null
  >();

  if (part.addedByItself) {
    for (const record of await readPart(part, copyId, columns)) {
      added.set(getKnownBy(record), record.id);
    }
  }

  for (const record of getOutermostFirst(part.modelType, records)) {
    const copy: BaseModel = getCopyOf(part.modelType, record, columns, copyIds);
    const addedId: ObjectID | null | undefined = added.get(
      getKnownBy(getCopyOf(part.modelType, record, knownBy, copyIds)),
    );

    if (addedId) {
      await giveSettings(part.modelType, addedId, copy);
      copyIds.set(getIdKey(record.id), addedId);
      continue;
    }

    copyIds.set(getIdKey(record.id), (await create(part.modelType, copy)).id);
  }
}

// Deletes a copy that could not be finished: null once it is gone.
async function takeAway<TBaseModel extends BaseModel>(
  modelType: { new (): TBaseModel },
  copy: CreatedRecord<TBaseModel>,
): Promise<TBaseModel | null> {
  try {
    await ModelAPI.deleteItem<TBaseModel>({ modelType, id: copy.id });
    return null;
  } catch {
    return copy.record;
  }
}

/**
 * Makes the copy of a record: `answers` is what the dialog asked for it. What
 * is thrown says why there is none; a DuplicateStoppedError, that one was
 * begun.
 */
export async function duplicateRecord<TBaseModel extends BaseModel>(data: {
  plan: DuplicatePlan<TBaseModel>;
  recordId: ObjectID;
  answers: Readonly<Dictionary<unknown>>;
}): Promise<TBaseModel> {
  const { plan, recordId } = data;
  const columns: Array<string> = getCopiedColumns(plan.modelType, plan.leftOut);
  const original: TBaseModel = await readOriginal(plan, recordId, columns);

  const parts: Array<OriginalPart> = await Promise.all(
    getPartsForThisPerson(plan.parts).copied.map(
      async (part: DuplicatePart): Promise<OriginalPart> => {
        const partColumns: Array<string> = getCopiedColumns(
          part.modelType,
          part.leftOut,
        );

        return {
          part: part,
          columns: partColumns,
          records: await readPart(part, recordId, partColumns),
        };
      },
    ),
  );

  refusePartsNotAllowed(parts);

  const copyIds: CopyIds = new Map<string, ObjectID>();
  const copy: TBaseModel = getCopyOf(
    plan.modelType,
    original,
    columns,
    copyIds,
  );

  for (const [column, answer] of Object.entries(data.answers)) {
    copy.setValue(column, answer as DbTypes);
  }

  await plan.prepareCopy?.(copy, original);

  const created: CreatedRecord<TBaseModel> = await create(
    plan.modelType,
    copy,
    await plan.getMiscDataProps?.(original),
  );

  copyIds.set(getIdKey(recordId), created.id);

  for (const part of parts) {
    try {
      await addPart(part, created.id, copyIds);
    } catch (reason) {
      throw new DuplicateStoppedError(
        new part.part.modelType().pluralName || "",
        reason,
        await takeAway(plan.modelType, created),
      );
    }
  }

  return created.record;
}
