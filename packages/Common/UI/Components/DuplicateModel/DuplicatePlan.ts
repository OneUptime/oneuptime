import BaseModel, {
  DatabaseBaseModelType,
} from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import SubscriptionPlan, {
  PlanType,
} from "../../../Types/Billing/SubscriptionPlan";
import ServerOwned from "../../../Types/Database/ServerOwned";
import { TableColumnMetadata } from "../../../Types/Database/TableColumn";
import TableColumnType from "../../../Types/Database/TableColumnType";
import { isNameTakenRefusal } from "../../../Types/Database/UniqueName";
import Dictionary from "../../../Types/Dictionary";
import { JSONObject } from "../../../Types/JSON";
import {
  getNewRecordColumns,
  getSingleRelations,
} from "../../../Utils/NewRecordColumns";
import { getAllEnvVars } from "../../Config";
import PermissionGate, { ModelAction } from "../../Utils/PermissionGate";
import ProjectUtil from "../../Utils/Project";
import type { ModelField } from "../Forms/ModelForm";
import FormFieldSchemaType from "../Forms/Types/FormFieldSchemaType";

/*
 * WHAT A DUPLICATE IS MADE OF.
 *
 * Duplicate makes a record that works as its original does, wherever it is
 * pressed: in a row's menu or on the record's Settings page. What that takes
 * is said once for each kind of record, in its plan, and both places copy by
 * it (DuplicateRecord).
 *
 * The settings are not listed. The copy is given every column that whoever
 * makes a new record can give it, so a setting added to a model is copied
 * without anyone thinking of it. A plan names the columns the copy is not
 * given, and the parts of the record that are records of their own - a
 * policy's escalation rules. What stays with the original is said before the
 * copy is made (description).
 */

// Records that belong to the one being copied, and that its copy gets of its own.
export interface DuplicatePart {
  modelType: DatabaseBaseModelType;
  // The column in which each names the record it belongs to.
  recordColumn: string;
  // The columns their copies are not given.
  leftOut?: ReadonlyArray<string> | undefined;
  // Which of the record's own are copied, when not all are.
  query?: Readonly<Dictionary<unknown>> | undefined;
  /*
   * For those OneUptime adds by itself with an earlier part - the monitors a
   * status page's rule puts on the page: the columns that tell which of the
   * copy's stands for which of the original's. That one is given the
   * original's settings; one that has none is added.
   */
  addedByItself?: { knownBy: ReadonlyArray<string> } | undefined;
  /*
   * Said, in English, to a person who may not read these or add any: they
   * stay with the original. Without it nobody gets a copy that lacks them.
   */
  staysWhenNotAllowed?: string | undefined;
}

export interface DuplicatePlan<TBaseModel extends BaseModel> {
  modelType: { new (): TBaseModel };
  // What the copy has and what stays with the original, in a sentence.
  description: string;
  // What the dialog asks for the copy: its name, and whatever else.
  fields: Array<ModelField<TBaseModel>>;
  // The columns the copy is not given: it starts as a new record does.
  leftOut: ReadonlyArray<string>;
  // In the order they are added: a part comes after those it names.
  parts: ReadonlyArray<DuplicatePart>;
  // Columns prepareCopy reads of the original beside its settings.
  alsoRead?: ReadonlyArray<string> | undefined;
  /*
   * Changes the copy before it is saved, once it has the original's settings
   * and what the dialog asked. Nothing is saved when it throws.
   */
  prepareCopy?:
    | ((copy: TBaseModel, original: TBaseModel) => void | Promise<void>)
    | undefined;
  // What the create is told beside the record's columns.
  getMiscDataProps?:
    | ((original: TBaseModel) => JSONObject | Promise<JSONObject>)
    | undefined;
}

/**
 * The field a dialog asks the copy's name with. A name another record has is
 * said under it, where it can be changed.
 */
export function getCopyNameField<TBaseModel extends BaseModel>(
  title: string,
): ModelField<TBaseModel> {
  return {
    field: { name: true },
    title: title,
    fieldType: FormFieldSchemaType.Text,
    required: true,
    placeholder: title,
    hideColumnDescription: true,
    validation: { minLength: 2 },
    ownsServerError: isNameTakenRefusal,
  } as ModelField<TBaseModel>;
}

/**
 * The columns a copy is given: all that a new record can be given, but those
 * left out. A relation to one record is given by the column that holds its
 * id. What OneUptime moves on from its first value - a monitor's status -
 * starts in the copy as it does in every new record.
 */
export function getCopiedColumns(
  modelType: DatabaseBaseModelType,
  leftOut: ReadonlyArray<string> = [],
): Array<string> {
  const model: BaseModel = new modelType();
  const singleRelations: Set<string> = new Set<string>(
    getSingleRelations(modelType).values(),
  );

  return getNewRecordColumns(modelType).filter((column: string): boolean => {
    const metadata: TableColumnMetadata = model.getTableColumnMetadata(column);

    return (
      !leftOut.includes(column) &&
      !singleRelations.has(column) &&
      metadata.type !== TableColumnType.Slug &&
      metadata.serverOwned !== ServerOwned.AfterCreate
    );
  });
}

// Whether the project's plan lets anyone read records of this kind.
function isInPlan(model: BaseModel): boolean {
  const readPlan: PlanType | null = model.getReadBillingPlan();
  const currentPlan: PlanType | null = ProjectUtil.getCurrentPlan();

  return (
    !readPlan ||
    !currentPlan ||
    SubscriptionPlan.isFeatureAccessibleOnCurrentPlan(
      readPlan,
      currentPlan,
      getAllEnvVars(),
    )
  );
}

export interface DuplicatePartsOfPerson {
  copied: Array<DuplicatePart>;
  // Those this person may not copy, each with its sentence about it.
  staying: Array<DuplicatePart>;
}

/**
 * Which of a plan's parts this person's copy gets. A kind of record that the
 * project's plan does not include cannot be read, let alone copied.
 */
export function getPartsForThisPerson(
  parts: ReadonlyArray<DuplicatePart>,
): DuplicatePartsOfPerson {
  const copied: Array<DuplicatePart> = [];
  const staying: Array<DuplicatePart> = [];

  for (const part of parts) {
    const model: BaseModel = new part.modelType();
    const isReadable: boolean = isInPlan(model);
    const isAllowed: boolean = [ModelAction.Read, ModelAction.Create].every(
      (action: ModelAction): boolean => {
        return PermissionGate.check(model, action).isAllowed;
      },
    );

    if (part.staysWhenNotAllowed && !(isReadable && isAllowed)) {
      staying.push(part);
    } else if (isReadable) {
      copied.push(part);
    }
  }

  return { copied, staying };
}
