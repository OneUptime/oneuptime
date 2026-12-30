import ModelAPI, { RequestOptions } from "../../Utils/ModelAPI/ModelAPI";
import FormValues from "../Forms/Types/FormValues";
import {
  fetchDuplicateValues,
  getDuplicateFormFields,
} from "./DuplicateRowValues";
import { DuplicatePlan } from "../DuplicateModel/DuplicatePlan";
import useDuplicateDialog, {
  DuplicateDialog,
  getCopyRouteInList,
} from "../DuplicateModel/useDuplicateDialog";
import ModelImportExportUtil, {
  ImportResult,
} from "../../Utils/ModelImportExport";
import PermissionGate, {
  ModelAction,
  PermissionGateResult,
  PermissionGateOptions,
} from "../../Utils/PermissionGate";
import RecordLocks, {
  LabelLockAction,
  ModelRecordLock,
} from "../../Utils/RecordLocks";
import { usePrivateRecordGateOptions } from "../../Utils/PrivateRecordScope";
import {
  getRecordLabelIds,
  getRecordLabelRefusal,
  useLabelNames,
} from "../../Utils/RecordLabelLock";
import {
  OtherRecordOfRow,
  PartRowLock,
  RecordAccessScope,
  useRecordAccessScope,
} from "../../Utils/RecordAccessScope";
import {
  getOtherRecordSelect,
  getOthersOfRow,
  getReadableOtherRecordRelations,
  PartRowLabels,
  usePartRowLabels,
} from "../../Utils/PartRowLabels";
import {
  getRecordOwnershipFacts,
  isRecordOwnershipWanted,
  RecordOwnershipState,
  useRecordOwnership,
} from "../../Utils/RecordOwnershipRead";
import LabelAccess from "../../../Types/LabelAccess/LabelAccess";
import {
  FormType,
  ModelField,
  ModelFormOnBeforeCreate,
  ModelFormOnBeforeUpdate,
} from "../Forms/ModelForm";
import ModelFormModal from "../ModelFormModal/ModelFormModal";
import PartialEditForm, {
  getPartialEditFormFields,
  getStepsWithFields,
} from "./PartialEditForm";
import { getTwinRenameField } from "./TwinMarks";
import BaseModelTable, {
  BaseTableProps,
  BulkActionProps,
  ModalType,
  ModelTableRead,
  translateCreateAction,
} from "./BaseModelTable";
import {
  BulkActionButtonSchema,
  BulkActionOnClickProps,
} from "../BulkUpdate/BulkUpdateForm";
import {
  BULK_ACTION_CONCURRENCY,
  runBulkAction,
} from "../BulkUpdate/BulkActionRunner";
import ActionButtonSchema from "../ActionButton/ActionButtonSchema";
import { ActionMenuGroup } from "../ActionButton/ActionMenuGroup";
import {
  BulkSwitchActionsConfig,
  buildSwitchActions,
} from "../BulkUpdate/BulkSwitchActions";
import { ButtonStyleType } from "../Button/Button";
import { ComponentProps as CardComponentProps } from "../Card/Card";
import { AnalyticsBaseModelType } from "../../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import BaseModel, {
  DatabaseBaseModelType,
} from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Dictionary from "../../../Types/Dictionary";
import IconProp from "../../../Types/Icon/IconProp";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import {
  translatableTerm,
  translateNamedAction,
  translationKey,
  Translator,
} from "../../Utils/TranslateTemplate";
import useTranslator from "../../Utils/UseTranslator";
import React, {
  lazy,
  ReactElement,
  Suspense,
  useEffect,
  useState,
} from "react";

/*
 * Import JSON's dialog downloads when it is opened (#12634). Imported with
 * the table, its code editor and the YAML reader the editor checks with
 * (js-yaml) came with every page that draws a table: some 82 KB before
 * compression of a project's monitors list, for a dialog few open.
 */
const ImportModelsModal: React.LazyExoticComponent<
  typeof import("../ImportExport/ImportModelsModal").default
> = lazy(() => {
  return import("../ImportExport/ImportModelsModal");
});

/*
 * The create dialog's title. A table's own verb ("Add", "Invite") gets its
 * own phrase, so a locale can word each one; an unlisted verb goes through
 * the verb-and-noun template.
 */
const CREATE_NEW_TEMPLATES: Record<string, string> = {
  Add: translationKey("Add New {{itemName}}"),
  // Connecting another product makes nothing new: "Connect vCenter".
  Connect: translationKey("Connect {{itemName}}"),
  Create: translationKey("Create New {{itemName}}"),
  Declare: translationKey("Declare New {{itemName}}"),
  Invite: translationKey("Invite New {{itemName}}"),
  Link: translationKey("Link New {{itemName}}"),
};

const CREATE_NEW_TEMPLATE: string = translationKey(
  "{{action}} New {{itemName}}",
);
import Query from "../../../Types/BaseDatabase/Query";
import GroupBy from "../../../Types/BaseDatabase/GroupBy";
import Sort from "../../../Types/BaseDatabase/Sort";
import Select from "../../../Types/BaseDatabase/Select";
import {
  getRuleCriteriaTableConfiguration,
  RuleCriteriaTableConfiguration,
} from "../RuleCriteria/RuleCriteriaModelTable";
import { RuleCriteriaSubject } from "../../../Types/Rules/RuleCriteriaSubject";
import { shouldUseRuleCriteriaBuilder } from "../RuleCriteria/RuleCriteriaLegacyFields";
import { loadRuleCriteriaModelForm } from "../RuleCriteria/LazyRuleCriteriaModelForm";
import ruleCriteriaTableLibrary, {
  RuleCriteriaTableLibrary,
} from "../RuleCriteria/LazyRuleCriteriaTable";
import { useLazyLibrary } from "../../Utils/LazyLibrary";
import {
  RULE_EMPTIED_LIMITS_COLUMN,
  withRuleEmptiedLimitsMarker,
} from "../RuleCriteria/RuleEmptiedLimitsNote";
import RuleBaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/RuleBaseModel";

/**
 * The columns of the fields an Edit form leaves out (doNotShowWhenEditing):
 * a choice made once, when the record is added. The fields it shows may
 * still read them - a secret variable has no plain Value, a Power BI
 * connection no address - so the Edit form reads what they hold, without
 * showing or sending it (ModelForm's alsoReadColumns). A column a field the
 * Edit form does show is read already, and left out here.
 */
export const getColumnsLeftOffEditForm: <TBaseModel extends BaseModel>(
  formFields: Array<ModelField<TBaseModel>> | undefined,
) => Array<string> = <TBaseModel extends BaseModel>(
  formFields: Array<ModelField<TBaseModel>> | undefined,
): Array<string> => {
  const columnOf: (field: ModelField<TBaseModel>) => string | undefined = (
    field: ModelField<TBaseModel>,
  ): string | undefined => {
    return field.field ? Object.keys(field.field)[0] : undefined;
  };

  const shownOnEdit: Set<string> = new Set<string>();

  for (const field of formFields || []) {
    const column: string | undefined = columnOf(field);

    if (column && !field.doNotShowWhenEditing) {
      shownOnEdit.add(column);
    }
  }

  const columns: Array<string> = [];

  for (const field of formFields || []) {
    const column: string | undefined = columnOf(field);

    if (
      column &&
      field.doNotShowWhenEditing &&
      !shownOnEdit.has(column) &&
      !columns.includes(column)
    ) {
      columns.push(column);
    }
  }

  return columns;
};

export interface ComponentProps<TBaseModel extends BaseModel>
  extends BaseTableProps<TBaseModel> {
  modelAPI?: typeof ModelAPI | undefined;
  enableJsonImportExport?: boolean | undefined;
  /*
   * What a table of rules about several kinds of record holds - the AI and
   * runbook rules, one table per kind (RuleCriteriaSubject): its form asks
   * "All incidents" or "Only incidents that match conditions", and a rule
   * with no conditions reads "All incidents" in its Match Criteria column.
   * Every other rule table is named by its model.
   */
  ruleCriteriaSubject?: RuleCriteriaSubject | undefined;
  /*
   * The everyday switch of a list of records that are turned on and off -
   * a rule, a connection, a key: Enable or Disable in each row's ⋯ menu,
   * the one that changes the row, from the shared switch
   * (BulkUpdate/BulkSwitchActions), with its permission lock and, where the
   * change has something to say, its question. The column is read with the
   * rows. A list that also turns its rows in bulk takes useSwitchActions
   * instead, which gives both.
   */
  rowSwitch?:
    | Omit<BulkSwitchActionsConfig<TBaseModel>, "modelType" | "modelAPI">
    | undefined;
  /*
   * Duplicate in each row's menu, for records that are more than one form: a
   * dialog asks the copy's name, says what stays with the original, and
   * opens the copy, made by the plan the record's Settings page copies by.
   */
  duplicatePlan?: DuplicatePlan<TBaseModel> | undefined;
}

const ModelTable: <TBaseModel extends BaseModel>(
  props: ComponentProps<TBaseModel>,
) => ReactElement = <TBaseModel extends BaseModel>(
  props: ComponentProps<TBaseModel>,
): ReactElement => {
  const modelAPI: typeof ModelAPI = props.modelAPI || ModelAPI;
  const model: TBaseModel = new props.modelType();

  /*
   * What the table's forms are named and found by: its table's name. A
   * class's own name is what the bundler left of it (#12419).
   */
  const formKey: string = model.tableName || "";

  /*
   * On a private incident, alert or episode's page, what the reader holds
   * on it: its changes are offered only when a team of theirs that owns it
   * may make them (PrivateRecordScope).
   */
  const privateRecordOptions: PermissionGateOptions | undefined =
    usePrivateRecordGateOptions(model);
  const translator: Translator = useTranslator();

  const duplicateDialog: DuplicateDialog = useDuplicateDialog<TBaseModel>({
    plan: props.duplicatePlan,
    // As the table opens any of its records.
    getCopyRoute:
      props.onViewPage || getCopyRouteInList<TBaseModel>(props.viewPageRoute),
  });

  /*
   * WHAT EACH ROW'S LABELS LOCK (#11259). A reader whose permission to
   * change or delete records of this kind is limited to some labels, or
   * blocked on some, sees each row's Edit, Delete and switch locked where
   * the server would refuse it on that row, with why: "You do not have
   * permission to delete this monitor. Your permission is limited to
   * monitors labelled Payments." Bulk Delete leaves such a row out and says
   * why (BaseModelTable's runBulkAction reads the same reason). The rows
   * are read with their labels' ids for it - nothing more for anyone else -
   * and a row read without them is left to the server.
   *
   * AND WHO OWNS EACH ROW (#11436): for a reader with a grant scoped to
   * Owned - or beside their labels - on a kind with owner tables, the list
   * asks the server once for the rows on screen who owns each
   * (RecordOwnershipRead), and locks the changes of a row neither they nor
   * those grants' teams own: "Your permission is limited to monitors you or
   * your teams own." Until it lands, the rows are offered as before, and
   * the server keeps the last word.
   */
  const recordLock: ModelRecordLock | null = RecordLocks.getRecordLock(model);
  const rowLabelLock: ModelRecordLock | null =
    recordLock &&
    (!recordLock.labelsColumn ||
      PermissionGate.canReadColumn(model, recordLock.labelsColumn))
      ? recordLock
      : null;
  const rowLabelNames: ReadonlyMap<string, string> = useLabelNames(
    rowLabelLock ? rowLabelLock.labelIds : [],
  );

  const isRowOwnershipWanted: boolean = Boolean(
    rowLabelLock?.isDecidedByOwners && isRecordOwnershipWanted(props.modelType),
  );
  const [rowIds, setRowIds] = useState<Array<string>>([]);
  const rowOwnership: RecordOwnershipState = useRecordOwnership({
    modelType: props.modelType,
    ids: rowIds,
    isWanted: isRowOwnershipWanted,
  });

  const getRowLabelLock: (
    item: TBaseModel,
    action: LabelLockAction,
  ) => string | undefined = (
    item: TBaseModel,
    action: LabelLockAction,
  ): string | undefined => {
    if (!rowLabelLock) {
      return undefined;
    }

    const rowId: string = LabelAccess.readId(
      (item as BaseModel)._id || (item as BaseModel).id,
    );

    const reason: string | null = getRecordLabelRefusal({
      lock: rowLabelLock,
      action: action,
      recordLabelIds: rowLabelLock.labelsColumn
        ? getRecordLabelIds(item, rowLabelLock.labelsColumn)
        : [],
      nouns: {
        singularName: props.singularName || model.singularName || "",
        pluralName: props.pluralName || model.pluralName || "",
      },
      labelNames: rowLabelNames,
      translator: translator,
      ownership: getRecordOwnershipFacts(rowOwnership.result, rowId),
    });

    if (!reason) {
      return undefined;
    }

    return PermissionGate.getRefusedOnRecordReason({
      model: model,
      action: action,
      reason: reason,
      options: {
        singularName: props.singularName || undefined,
        verb:
          action === ModelAction.Delete
            ? props.bulkActions?.deleteVerb?.trim() || undefined
            : undefined,
      },
    });
  };

  /*
   * A PART OF THE RECORD THE PAGE IS OPEN ON WHOSE ROWS NAME ANOTHER
   * LABELLED RECORD TOO (#11510): a monitor's probes, a status page's
   * resources. A grant limited to labels reaches such a row through any
   * record it names, and a block with labels takes it away through any of
   * them, as the server weighs it. For a reader whose grants of the part are
   * limited to labels or blocked on some, the list reads the labels of the
   * other records its rows name and locks each row's Edit and Delete by all
   * of them, with why. Until they land, or where one cannot be read, a row
   * is locked by the record's labels and owners alone, and the server keeps
   * the last word.
   */
  const recordAccessScope: RecordAccessScope | null = useRecordAccessScope();
  const partRowLock: PartRowLock | undefined =
    recordAccessScope?.getPartRowLock?.(model);
  const partRowRelations: ReturnType<typeof getReadableOtherRecordRelations> =
    getReadableOtherRecordRelations(model, partRowLock);
  const [partRows, setPartRows] = useState<Array<TBaseModel>>([]);
  const partRowLabels: PartRowLabels = usePartRowLabels({
    relations: partRowRelations,
    rows: partRows,
  });

  const getRowPartLock: (
    item: TBaseModel,
    action: ModelAction.Update | ModelAction.Delete,
  ) => string | undefined = (
    item: TBaseModel,
    action: ModelAction.Update | ModelAction.Delete,
  ): string | undefined => {
    if (!partRowLock || !partRowRelations) {
      return undefined;
    }

    const others: Array<OtherRecordOfRow> | null = getOthersOfRow({
      row: item,
      relations: partRowRelations,
      labels: partRowLabels,
    });

    if (!others) {
      return undefined;
    }

    const reason: string | null = partRowLock.getRefusal(
      action === ModelAction.Update ? "update" : "delete",
      others,
    );

    if (!reason) {
      return undefined;
    }

    return PermissionGate.getRefusedOnRecordReason({
      model: model,
      action: action,
      reason: reason,
      options: {
        singularName: props.singularName || undefined,
        verb:
          action === ModelAction.Delete
            ? props.bulkActions?.deleteVerb?.trim() || undefined
            : undefined,
      },
    });
  };

  // The list's own reason first, then the row's labels', then those of the records it names.
  const getEditDisabledReason:
    | ((item: TBaseModel) => string | undefined)
    | undefined =
    rowLabelLock || partRowRelations || props.getEditDisabledReason
      ? (item: TBaseModel): string | undefined => {
          return (
            props.getEditDisabledReason?.(item) ||
            getRowLabelLock(item, ModelAction.Update) ||
            getRowPartLock(item, ModelAction.Update)
          );
        }
      : undefined;

  const getDeleteDisabledReason:
    | ((item: TBaseModel) => string | undefined)
    | undefined =
    rowLabelLock || partRowRelations || props.getDeleteDisabledReason
      ? (item: TBaseModel): string | undefined => {
          return (
            props.getDeleteDisabledReason?.(item) ||
            getRowLabelLock(item, ModelAction.Delete) ||
            getRowPartLock(item, ModelAction.Delete)
          );
        }
      : undefined;

  const [showImportModal, setShowImportModal] = useState<boolean>(false);
  const [importRefreshCounter, setImportRefreshCounter] = useState<number>(0);

  /*
   * A table of rules opens a rule's form, which draws the match fields as
   * one condition builder, a file of its own (LazyRuleCriteriaModelForm).
   * Asked for as the table draws, it is there when the form opens, which
   * then draws its fields at once; a file that does not arrive is said by
   * the form, which asks again.
   */
  const isRuleTable: boolean = shouldUseRuleCriteriaBuilder(
    model,
    props.formFields || [],
  );

  useEffect(() => {
    if (isRuleTable) {
      loadRuleCriteriaModelForm().catch((): void => {
        // ModelForm says so, where the builder would be.
      });
    }
  }, [isRuleTable]);

  /*
   * What such a table says of its rules is another file, asked for beside
   * its rows: each rule's conditions, and its help on them
   * (LazyRuleCriteriaTable). Until it is there, the help is the page's own.
   */
  const ruleCriteriaWords: RuleCriteriaTableLibrary | null = useLazyLibrary(
    ruleCriteriaTableLibrary,
    isRuleTable,
  );

  type GetExportBulkActionFunction = () => BulkActionButtonSchema<TBaseModel>;

  const getExportBulkAction: GetExportBulkActionFunction =
    (): BulkActionButtonSchema<TBaseModel> => {
      return {
        title: "Export JSON",
        buttonStyleType: ButtonStyleType.NORMAL,
        icon: IconProp.Download,
        // Beside Export CSV, in a run of its own (ActionMenuGroup).
        menuGroup: ActionMenuGroup.Export,
        /*
         * Each row read in full for the file, several at once (runBulkAction),
         * and written in the order they were selected. Not stoppable: a read
         * changes nothing, and a file of part of the selection would read as
         * all of it.
         */
        onClick: async (actionProps: BulkActionOnClickProps<TBaseModel>) => {
          const fetchedByItem: Map<TBaseModel, TBaseModel> = new Map<
            TBaseModel,
            TBaseModel
          >();

          await runBulkAction<TBaseModel>({
            actionProps: actionProps,
            concurrency: BULK_ACTION_CONCURRENCY,
            isStoppable: false,
            step: async (item: TBaseModel): Promise<void> => {
              if (!item.id) {
                throw new Error(
                  `${model.singularName || "Item"} id not found.`,
                );
              }

              const fetchedItem: TBaseModel =
                await ModelImportExportUtil.fetchItemForExport<TBaseModel>({
                  modelType: props.modelType,
                  modelId: item.id,
                  modelAPI: modelAPI,
                });

              fetchedByItem.set(item, fetchedItem);
            },
          });

          const itemsToExport: Array<TBaseModel> = actionProps.items
            .filter((item: TBaseModel) => {
              return fetchedByItem.has(item);
            })
            .map((item: TBaseModel) => {
              return fetchedByItem.get(item)!;
            });

          if (itemsToExport.length > 0) {
            ModelImportExportUtil.downloadExportFile({
              modelType: props.modelType,
              items: itemsToExport,
            });
          }
        },
      };
    };

  /*
   * The row switch (rowSwitch) goes first in each row's ⋯ menu, ahead of
   * the list's own actions, and its column is read with the rows.
   */
  const rowSwitchActions: Array<ActionButtonSchema<TBaseModel>> =
    props.rowSwitch
      ? buildSwitchActions<TBaseModel>(
          {
            ...props.rowSwitch,
            modelType: props.modelType,
            modelAPI: props.modelAPI,
            singularName: props.rowSwitch.singularName || props.singularName,
            pluralName: props.rowSwitch.pluralName || props.pluralName,
            getItemName: props.rowSwitch.getItemName || props.getItemName,
          },
          translator,
        ).rowActions.map(
          (
            action: ActionButtonSchema<TBaseModel>,
          ): ActionButtonSchema<TBaseModel> => {
            /*
             * A row the reader may not change (getEditDisabledReason, its
             * labels' lock among it) keeps its switch locked, with the same
             * reason as its Edit.
             */
            if (!getEditDisabledReason) {
              return action;
            }

            const ownReason:
              | ((item: TBaseModel) => string | undefined)
              | undefined = action.getDisabledReason;

            return {
              ...action,
              getDisabledReason: (item: TBaseModel): string | undefined => {
                return getEditDisabledReason(item) || ownReason?.(item);
              },
            };
          },
        )
      : [];

  let bulkActions: BulkActionProps<TBaseModel> | undefined = props.bulkActions;
  let cardProps: CardComponentProps | undefined = props.cardProps;
  let refreshToggle: string | undefined = props.refreshToggle;
  const ruleCriteriaTable: RuleCriteriaTableConfiguration<TBaseModel> =
    getRuleCriteriaTableConfiguration({
      model: model,
      formFields: props.formFields,
      columns: props.columns,
      filters: props.filters,
      selectMoreFields: props.selectMoreFields,
      subject: props.ruleCriteriaSubject,
    });
  const helpContent: ComponentProps<TBaseModel>["helpContent"] =
    ruleCriteriaWords
      ? ruleCriteriaWords.getRuleCriteriaTableHelpContent({
          model: model,
          formFields: props.formFields,
          helpContent: props.helpContent,
          subject: props.ruleCriteriaSubject,
        })
      : props.helpContent;

  /*
   * A rule OneUptime switched off because every record a list of it was
   * limited to was deleted (#9066) says so beside its status, and its Edit
   * form says so above what it applies to (RuleEmptiedLimitsNote). The note
   * is read with the rules: everyone who may read a rule may read it.
   */
  const isRule: boolean = model instanceof RuleBaseModel;

  /*
   * What the Edit form, and a copy's, reads beside its fields: what the page
   * asks for, and why OneUptime switched the rule off, if it did.
   */
  const editFormAlsoReads: Array<string> = [
    ...(props.editFormAlsoReads || []),
    ...(isRule ? [RULE_EMPTIED_LIMITS_COLUMN] : []),
  ];

  const columns: typeof ruleCriteriaTable.columns = isRule
    ? withRuleEmptiedLimitsMarker(model, ruleCriteriaTable.columns)
    : ruleCriteriaTable.columns;

  const baseSelectMoreFields: Select<TBaseModel> | undefined = isRule
    ? ({
        ...((ruleCriteriaTable.selectMoreFields ||
          props.selectMoreFields ||
          {}) as Select<TBaseModel>),
        [RULE_EMPTIED_LIMITS_COLUMN]: true,
      } as Select<TBaseModel>)
    : ruleCriteriaTable.selectMoreFields;

  /*
   * What the rows are read with beyond their columns: the row switch's
   * column, and - for a reader whose changes the rows' labels may lock - the
   * ids of each row's labels, beside whatever a Labels column reads of them.
   */
  let rowSelectMoreFields: Select<TBaseModel> | undefined =
    baseSelectMoreFields;

  if (props.rowSwitch) {
    rowSelectMoreFields = {
      ...((baseSelectMoreFields ||
        props.selectMoreFields ||
        {}) as Select<TBaseModel>),
      [props.rowSwitch.column]: true,
    } as Select<TBaseModel>;
  }

  if (rowLabelLock?.labelsColumn) {
    const labelsColumn: string = rowLabelLock.labelsColumn;
    const selected: Dictionary<unknown> =
      ((rowSelectMoreFields ||
        props.selectMoreFields ||
        {}) as Dictionary<unknown>) || {};
    const labelsSelect: unknown = selected[labelsColumn];

    rowSelectMoreFields = {
      ...selected,
      [labelsColumn]: {
        ...(labelsSelect && typeof labelsSelect === "object"
          ? (labelsSelect as Dictionary<unknown>)
          : {}),
        _id: true,
      },
    } as Select<TBaseModel>;
  }

  // And the id of every other record a part's rows name, for their labels (#11510).
  if (partRowRelations) {
    rowSelectMoreFields = getOtherRecordSelect(
      partRowRelations,
      (rowSelectMoreFields ||
        props.selectMoreFields ||
        {}) as Dictionary<unknown>,
    ) as Select<TBaseModel>;
  }

  /*
   * What the rows' locks are worked out from that lands after the rows: the
   * names of the labels a reason names, who owns each row, the labels of
   * the other records a part's rows name, and what the page's own reasons
   * are worked out from (its rowLocksKey). The list draws its rows'
   * actions again when it changes (BaseModelTable's rowLocksKey), so a
   * row's menu says what its lock says now.
   */
  const rowLocksKey: string =
    rowLabelLock || partRowRelations || props.rowLocksKey
      ? JSON.stringify([
          props.rowLocksKey,
          Array.from(rowLabelNames.entries()),
          rowOwnership.isRead,
          rowOwnership.result,
          partRowLabels.isRead,
          Array.from(partRowLabels.labelsByRelation.entries()).map(
            ([relation, known]: [string, Map<string, Array<string>>]) => {
              return [relation, Array.from(known.entries())];
            },
          ),
        ])
      : "";

  /*
   * The rows on screen, for who owns them (#11436): kept only for a reader
   * whose rows' owners may lock something, so nobody else's list draws
   * again for it.
   */
  const onFetchSuccess: (
    data: Array<TBaseModel>,
    totalCount: number,
    read?: ModelTableRead | undefined,
  ) => void = (
    data: Array<TBaseModel>,
    totalCount: number,
    read?: ModelTableRead | undefined,
  ): void => {
    if (isRowOwnershipWanted) {
      setRowIds(
        data
          .map((item: TBaseModel): string => {
            return LabelAccess.readId(item._id || item.id);
          })
          .filter(Boolean),
      );
    }

    // The rows whose other records' labels the part's row lock reads (#11510).
    if (partRowRelations) {
      setPartRows(data);
    }

    props.onFetchSuccess?.(data, totalCount, read);
  };

  if (props.enableJsonImportExport) {
    bulkActions = {
      ...(props.bulkActions || {}),
      buttons: [...(props.bulkActions?.buttons || []), getExportBulkAction()],
    };

    /* Importing writes new records, so it is gated on create permission. */
    const createGate: PermissionGateResult = PermissionGate.check(
      model,
      ModelAction.Create,
      privateRecordOptions,
    );

    if (createGate.isAllowed || createGate.disabledReason) {
      cardProps = {
        ...(props.cardProps || {}),
        buttons: [
          ...(props.cardProps?.buttons || []),
          {
            title: "Import JSON",
            buttonStyle: ButtonStyleType.OUTLINE,
            icon: IconProp.Upload,
            disabled: !createGate.isAllowed,
            tooltip: createGate.disabledReason,
            onClick: () => {
              if (!createGate.isAllowed) {
                return;
              }

              setShowImportModal(true);
            },
          },
        ],
      };
    }

    refreshToggle = `${props.refreshToggle || ""}-import-${importRefreshCounter}`;
  }

  return (
    <>
      {showImportModal && (
        /*
         * Nothing shows while the dialog's code downloads, as nothing does
         * before it opens; a download that fails reaches the page's error
         * boundary, which moves a tab a deploy left behind onto the new
         * version (ChunkLoadRecovery).
         */
        <Suspense fallback={<></>}>
          <ImportModelsModal
            modelType={props.modelType as { new (): TBaseModel }}
            modelAPI={modelAPI}
            onClose={() => {
              setShowImportModal(false);
            }}
            onImportComplete={(result: ImportResult) => {
              if (result.successCount > 0) {
                setImportRefreshCounter((counter: number) => {
                  return counter + 1;
                });
              }
            }}
          />
        </Suspense>
      )}
      {duplicateDialog.element}
      <BaseModelTable
        {...props}
        {...(props.duplicatePlan
          ? {
              onDuplicate: async (item: TBaseModel): Promise<void> => {
                await duplicateDialog.open(item.id as ObjectID);
              },
            }
          : {})}
        columns={columns}
        filters={ruleCriteriaTable.filters}
        {...(rowSelectMoreFields
          ? { selectMoreFields: rowSelectMoreFields }
          : {})}
        {...(props.rowSwitch
          ? {
              actionButtons: [
                ...rowSwitchActions,
                ...(props.actionButtons || []),
              ],
            }
          : {})}
        getEditDisabledReason={getEditDisabledReason}
        getDeleteDisabledReason={getDeleteDisabledReason}
        rowLocksKey={rowLocksKey}
        onFetchSuccess={onFetchSuccess}
        helpContent={helpContent}
        bulkActions={bulkActions}
        cardProps={cardProps}
        refreshToggle={refreshToggle}
        callbacks={{
          getJSONFromModel: (item: TBaseModel): JSONObject => {
            return BaseModel.toJSONObject(item, props.modelType);
          },

          updateById: async (args: { id: ObjectID; data: JSONObject }) => {
            const { id, data } = args;

            await modelAPI.updateById({
              modelType: props.modelType,
              id: new ObjectID(id),
              data: data,
            });
          },

          // A drop in a list people drag into order: a move, not a write.
          moveInList: async (args: { id: ObjectID; placeOfId: ObjectID }) => {
            await modelAPI.moveInList({
              modelType: props.modelType,
              id: args.id,
              placeOfId: args.placeOfId,
            });
          },

          toJSONArray: (items: TBaseModel[]): JSONObject[] => {
            return BaseModel.toJSONObjectArray(items, props.modelType);
          },

          getList: async (data: {
            modelType: DatabaseBaseModelType | AnalyticsBaseModelType;
            query: Query<TBaseModel>;
            groupBy?: GroupBy<TBaseModel> | undefined;
            limit: number;
            skip: number;
            sort: Sort<TBaseModel>;
            select: Select<TBaseModel>;
            requestOptions?: RequestOptions | undefined;
            countUpTo?: number | undefined;
          }) => {
            return await modelAPI.getList<TBaseModel>({
              modelType: data.modelType as { new (): TBaseModel },
              query: data.query,
              limit: data.limit,
              groupBy: data.groupBy,
              skip: data.skip,
              sort: data.sort,
              select: data.select,
              requestOptions: data.requestOptions,
              countUpTo: data.countUpTo,
            });
          },

          addSlugToSelect: (select: Select<TBaseModel>): Select<TBaseModel> => {
            const slugifyColumn: string | null = (
              model as BaseModel
            ).getSlugifyColumn();

            if (slugifyColumn) {
              (select as Dictionary<boolean>)[slugifyColumn] = true;
            }

            return select;
          },

          getDuplicateValues: async (
            item: TBaseModel,
          ): Promise<FormValues<TBaseModel>> => {
            return await fetchDuplicateValues<TBaseModel>({
              modelType: props.modelType,
              modelAPI: modelAPI,
              recordId: item.id as ObjectID,
              formFields: getDuplicateFormFields(props.formFields || []),
              alsoReadColumns: editFormAlsoReads,
              onItemFetched: props.onEditFormItemFetched,
            });
          },

          showCreateEditModal: (data: {
            modalType: ModalType;
            modelIdToEdit?: ObjectID | undefined;
            onBeforeCreate?: ModelFormOnBeforeCreate<TBaseModel> | undefined;
            onBeforeUpdate?: ModelFormOnBeforeUpdate<TBaseModel> | undefined;
            onSuccess?: ((item: TBaseModel) => void) | undefined;
            onClose?: (() => void) | undefined;
            existingItems?: Array<TBaseModel> | undefined;
            editFormTitle?: string | undefined;
            duplicateValues?: FormValues<TBaseModel> | undefined;
            partialEditForm?: PartialEditForm | undefined;
          }): ReactElement => {
            const {
              modalType,
              modelIdToEdit,
              onBeforeCreate,
              onBeforeUpdate,
              onSuccess,
              onClose,
              existingItems,
              editFormTitle,
              duplicateValues,
              partialEditForm,
            } = data;

            // The copy's form says what it does: "Duplicate Incident Owner Rule".
            const duplicateTitle: string | undefined = duplicateValues
              ? translateNamedAction(translator, {
                  template: "Duplicate {{itemName}}",
                  itemName: props.singularName || model.singularName || "",
                })
              : undefined;

            const formFields: Array<ModelField<TBaseModel>> = partialEditForm
              ? getPartialEditFormFields(
                  props.formFields || [],
                  partialEditForm.columnsLeftOut,
                )
              : props.formFields || [];

            const shownFormFields: Array<ModelField<TBaseModel>> =
              duplicateValues
                ? getDuplicateFormFields(formFields)
                : formFields.filter((field: ModelField<TBaseModel>) => {
                    /*
                     * On the modal's own type, which is what these two flags
                     * are about, rather than on modelIdToEdit - every other
                     * branch in this function already reads modalType, and
                     * an id that outlived the edit it belonged to used to be
                     * enough to make a create form hide its create-only
                     * fields.
                     */
                    return modalType === ModalType.Create
                      ? !field.doNotShowWhenCreating
                      : !field.doNotShowWhenEditing;
                  });

            return (
              <ModelFormModal<TBaseModel>
                modelAPI={props.modelAPI}
                title={
                  duplicateTitle ||
                  (modalType === ModalType.Create && props.createFormTitle
                    ? translator.translateText(props.createFormTitle) ||
                      props.createFormTitle
                    : modalType === ModalType.Edit && editFormTitle
                      ? translator.translateText(editFormTitle) || editFormTitle
                      : translateNamedAction(translator, {
                          template:
                            modalType === ModalType.Create
                              ? CREATE_NEW_TEMPLATES[
                                  props.createVerb || "Create"
                                ] || CREATE_NEW_TEMPLATE
                              : "Edit {{itemName}}",
                          itemName:
                            props.singularName || model.singularName || "",
                          values: {
                            action: translatableTerm(props.createVerb || ""),
                          },
                        }))
                }
                isTitleTranslated={true}
                description={
                  duplicateValues
                    ? props.duplicateFormDescription
                    : modalType === ModalType.Create
                      ? props.createFormDescription
                      : partialEditForm?.description
                }
                submitButtonStyleType={
                  modalType === ModalType.Create
                    ? props.createFormSubmitButtonStyle
                    : undefined
                }
                formRef={props.createEditFromRef}
                modalWidth={props.createEditModalWidth}
                name={
                  modalType === ModalType.Create
                    ? `${props.name} > ${props.createVerb || "Create"} New ${
                        props.singularName || model.singularName
                      }`
                    : `${props.name} > Edit ${
                        props.singularName || model.singularName
                      }`
                }
                initialValues={
                  duplicateValues
                    ? { ...props.createInitialValues, ...duplicateValues }
                    : modalType === ModalType.Create
                      ? props.createInitialValues
                      : undefined
                }
                onClose={onClose}
                submitButtonText={
                  duplicateTitle ||
                  (modalType === ModalType.Create
                    ? props.createFormSubmitButtonText ||
                      translateCreateAction(translator, {
                        verb: props.createVerb,
                        itemName:
                          props.singularName || model.singularName || "",
                      })
                    : `Save Changes`)
                }
                onSuccess={onSuccess}
                onBeforeCreate={onBeforeCreate}
                onBeforeUpdate={onBeforeUpdate}
                modelType={props.modelType}
                formProps={{
                  summary: props.formSummary,
                  name: `create-${formKey}-from`,
                  modelType: props.modelType,
                  id: `create-${formKey}-from`,
                  fields: shownFormFields,
                  steps: partialEditForm
                    ? getStepsWithFields(props.formSteps || [], shownFormFields)
                    : props.formSteps || [],
                  formType:
                    modalType === ModalType.Create
                      ? FormType.Create
                      : FormType.Update,
                  // A colour picked for a new row is one no row uses yet.
                  existingItems:
                    modalType === ModalType.Create ? existingItems : undefined,
                  ruleCriteriaSubject: props.ruleCriteriaSubject,
                  // The Edit form's fields that are no columns, filled in.
                  onItemFetched:
                    modalType === ModalType.Edit
                      ? props.onEditFormItemFetched
                      : undefined,
                  /*
                   * What the fields the Edit form leaves out hold, read but
                   * not sent: the fields it shows open on the record's own
                   * choices - a secret variable as a secret, a Power BI
                   * connection with no address to ask for - not as if they
                   * were unset (ModelForm's alsoReadColumns).
                   */
                  alsoReadColumns:
                    modalType === ModalType.Edit
                      ? [
                          ...getColumnsLeftOffEditForm(formFields),
                          ...editFormAlsoReads,
                        ]
                      : undefined,
                }}
                modelIdToEdit={modelIdToEdit}
              />
            );
          },

          /*
           * A marked row's Rename (#11398): the kind's name alone, through
           * the list's own API, a taken name said under the field
           * (getTwinRenameField). Its one button renames: "Rename Monitor".
           */
          showRenameModal: (data: {
            modelIdToEdit: ObjectID;
            title: string;
            description: string;
            onSuccess: (item: TBaseModel) => void;
            onClose: () => void;
          }): ReactElement => {
            const nameField: ModelField<TBaseModel> | null =
              getTwinRenameField<TBaseModel>(model);

            return (
              <ModelFormModal<TBaseModel>
                modelAPI={props.modelAPI}
                title={data.title}
                isTitleTranslated={true}
                description={data.description}
                name={`${props.name} > Rename ${
                  props.singularName || model.singularName
                }`}
                submitButtonText={data.title}
                onClose={data.onClose}
                onSuccess={data.onSuccess}
                modelType={props.modelType}
                formProps={{
                  name: `rename-${formKey}-form`,
                  modelType: props.modelType,
                  id: `rename-${formKey}-form`,
                  fields: nameField ? [nameField] : [],
                  steps: [],
                  formType: FormType.Update,
                }}
                modelIdToEdit={data.modelIdToEdit}
              />
            );
          },

          getModelFromJSON: (item: JSONObject): TBaseModel => {
            return BaseModel.fromJSON(item, props.modelType) as TBaseModel;
          },

          deleteItem: async (
            item: TBaseModel,
            miscDataProps?: JSONObject | undefined,
          ) => {
            await modelAPI.deleteItem({
              modelType: props.modelType,
              id: item.id as ObjectID,
              requestOptions: props.deleteRequestOptions,
              ...(miscDataProps ? { miscDataProps: miscDataProps } : {}),
            });
          },
        }}
      />
    </>
  );
};

export default ModelTable;
