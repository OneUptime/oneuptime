import {
  StateSettingsOnlyForLabelsCopy,
  StateSettingsPageCopy,
  StateSettingsSharedCopy,
} from "./StateSettingsCopy";
import {
  getStateSettingsBuiltInColumnText,
  getStateSettingsBuiltInTooltip,
  getStateSettingsCountsAs,
  getStateSettingsOnlyForLabels,
  showsWhereStatesAreOffered,
} from "./StateSettingsRows";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Label from "Common/Models/DatabaseModels/Label";
import { Gray500 } from "Common/Types/BrandColors";
import Color from "Common/Types/Color";
import IconProp from "Common/Types/Icon/IconProp";
import StateLabelsUtil, {
  ONLY_FOR_LABELS_COLUMN,
} from "Common/Utils/StateLabels";
import { StateListDefinition, StateListType } from "Common/Utils/StateOrder";
import { isRecordNameAsWritten } from "Common/Utils/DefaultRecordNames";
import { ModelField } from "Common/UI/Components/Forms/ModelForm";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import { getAdvancedFormSection } from "Common/UI/Components/Forms/Utils/AdvancedFormSection";
import Icon from "Common/UI/Components/Icon/Icon";
import LabelsElement from "Common/UI/Components/Label/Labels";
import Columns from "Common/UI/Components/ModelTable/Columns";
import SelectEntityField from "Common/UI/Types/SelectEntityField";
import Pill from "Common/UI/Components/Pill/Pill";
import Tooltip from "Common/UI/Components/Tooltip/Tooltip";
import FieldType from "Common/UI/Components/Types/FieldType";
import useTranslateValue from "Common/UI/Utils/Translation";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * The table the six state, severity and monitor status settings pages share:
 * one compact, draggable row per state - its colour and name, what it counts
 * as (on the state pages), and its description - instead of a stack of big
 * centred cards. Each page keeps its own <ModelTable<...>> (so the
 * drag-ordered list guard can read it) and takes its columns and form from
 * here, so the six look and read the same.
 */

/*
 * The six models share these columns, but a generic table cannot name them
 * through its own field type.
 */
const selectField: <T extends BaseModel>(
  column: string,
) => SelectEntityField<T> = <T extends BaseModel>(
  column: string,
): SelectEntityField<T> => {
  return { [column]: true } as SelectEntityField<T>;
};

export interface StateSettingsNameCellProps {
  name: string;
  /*
   * The list the row is in, for how its name reads: OneUptime's default
   * names looked up, the project's own as written (DefaultRecordNames).
   */
  stateList: StateListType;
  color: Color;
  /*
   * What OneUptime does with this row, when it is a built-in one: English,
   * looked up here - unless isBuiltInTooltipTranslated says the page put it
   * in the reader's words already, and it is drawn as given (#8423).
   */
  builtInTooltip?: string | undefined;
  isBuiltInTooltipTranslated?: boolean | undefined;
}

/*
 * The row's colour dot and name, as states and severities look in every
 * other table, and - for a built-in row - a small "Built-in" tag whose
 * tooltip says what OneUptime does with it.
 */
export const StateSettingsNameCell: FunctionComponent<
  StateSettingsNameCellProps
> = (props: StateSettingsNameCellProps): ReactElement => {
  const { translateString } = useTranslateValue();

  const builtInTag: string =
    translateString(StateSettingsSharedCopy.builtInTag) ||
    StateSettingsSharedCopy.builtInTag;

  const builtInTooltip: string | undefined = props.builtInTooltip
    ? props.isBuiltInTooltipTranslated
      ? props.builtInTooltip
      : translateString(props.builtInTooltip) || props.builtInTooltip
    : undefined;

  /*
   * The tag keeps the name's line in a table row: wrapping, it fell under
   * the longer names only ("Not Started" and "Completed" but not "Draft"),
   * so the built-in rows of one page had two heights. The column makes room
   * instead. On a phone's card it may still wrap.
   */
  return (
    <div
      className="flex flex-wrap items-center gap-2 md:flex-nowrap"
      data-testid="state-settings-name"
    >
      <Pill
        isMinimal={true}
        color={props.color}
        text={props.name}
        isUserContent={isRecordNameAsWritten(props.stateList, props.name)}
      />
      {builtInTooltip ? (
        /*
         * Focusable, so the tooltip opens from the keyboard too. What it
         * says is in the tag as well, for a screen reader, which is why the
         * tooltip does not describe the tag a second time.
         */
        <Tooltip
          text={builtInTooltip}
          isTextTranslated={true}
          isTriggerAlreadyDescribed={true}
        >
          <div
            tabIndex={0}
            data-testid="state-settings-built-in"
            className="inline-flex items-center gap-1 rounded-md bg-gray-50 px-1.5 py-0.5 text-xs font-medium text-gray-600 ring-1 ring-inset ring-gray-200 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
          >
            <Icon icon={IconProp.Lock} className="h-3 w-3" />
            <span>{builtInTag}</span>
            <span className="sr-only">{builtInTooltip}</span>
          </div>
        </Tooltip>
      ) : null}
    </div>
  );
};

export interface StateSettingsTextCellProps {
  text: string | null;
  /*
   * Look the text up in the reader's language: OneUptime's own words - a
   * column's label, or the description a new project's built-in values
   * start with (a security case status's, a case priority's). Words the
   * project wrote match no entry, and read as written.
   */
  isOwnCopy?: boolean | undefined;
  /*
   * A short label ("Acknowledged") reads at the table's weight; prose (a
   * description) is set lighter, so the names stay what the eye lands on.
   */
  isProse?: boolean | undefined;
  // A value that says there is none ("None"), drawn as an empty value is.
  isMuted?: boolean | undefined;
  testId?: string | undefined;
}

export const StateSettingsTextCell: FunctionComponent<
  StateSettingsTextCellProps
> = (props: StateSettingsTextCellProps): ReactElement => {
  const { translateString } = useTranslateValue();

  if (!props.text) {
    return <></>;
  }

  return (
    <span
      className={
        props.isMuted
          ? "text-sm font-normal text-gray-500"
          : props.isProse
            ? "text-sm font-normal text-gray-600"
            : "text-sm font-medium text-gray-700"
      }
      data-testid={props.testId}
    >
      {props.isOwnCopy ? translateString(props.text) || props.text : props.text}
    </span>
  );
};

/**
 * The page's columns: the name (with its colour and, for a built-in row, the
 * Built-in tag), what a row counts as on the state pages, which records it
 * is offered on once a state is only for some labels, and the description.
 * `rows` are the rows on the page, which "Counts as" and "Offered on" are
 * worked out from. No column shows or sorts by the order: the rows are
 * dragged.
 */
export const getStateSettingsColumns: <T extends BaseModel>(data: {
  definition: StateListDefinition;
  copy: StateSettingsPageCopy;
  rows: Array<T>;
}) => Columns<T> = <T extends BaseModel>(data: {
  definition: StateListDefinition;
  copy: StateSettingsPageCopy;
  rows: Array<T>;
}): Columns<T> => {
  const columns: Columns<T> = [
    {
      field: selectField<T>("name"),
      title: StateSettingsSharedCopy.nameColumnTitle,
      type: FieldType.Text,
      isNotCustomizable: true,
      getElement: (item: T): ReactElement => {
        const record: Record<string, unknown> = item as unknown as Record<
          string,
          unknown
        >;

        return (
          <StateSettingsNameCell
            name={(record["name"] as string) || ""}
            stateList={data.definition.type}
            color={(record["color"] as Color) || Gray500}
            builtInTooltip={getStateSettingsBuiltInTooltip({
              definition: data.definition,
              copy: data.copy,
              item: item,
            })}
          />
        );
      },
    },
  ];

  if (data.copy.countsAs) {
    const countsAs: (item: T) => string = (item: T): string => {
      return (
        getStateSettingsCountsAs({
          definition: data.definition,
          copy: data.copy,
          rows: data.rows,
          item: item,
        }) || ""
      );
    };

    columns.push({
      // Worked out from where the row sits, not read off one field.
      field: selectField<T>("_id"),
      id: "counts-as",
      title: data.copy.countsAs.title,
      headerTooltip: data.copy.countsAs.tooltip,
      type: FieldType.Text,
      getExportValue: countsAs,
      getElement: (item: T): ReactElement => {
        return (
          <StateSettingsTextCell
            text={countsAs(item)}
            isOwnCopy={true}
            testId="state-settings-counts-as"
          />
        );
      },
    });
  }

  if (data.copy.builtInColumn) {
    const otherwise: string = data.copy.builtInColumn.otherwise;
    const builtInText: (item: T) => string = (item: T): string => {
      return (
        getStateSettingsBuiltInColumnText({
          definition: data.definition,
          copy: data.copy,
          item: item,
        }) || ""
      );
    };

    columns.push({
      // Read off the row's own built-in flag.
      field: selectField<T>("_id"),
      id: "built-in",
      title: data.copy.builtInColumn.title,
      headerTooltip: data.copy.builtInColumn.tooltip,
      type: FieldType.Text,
      getExportValue: builtInText,
      getElement: (item: T): ReactElement => {
        const text: string = builtInText(item);

        return (
          <StateSettingsTextCell
            text={text}
            isOwnCopy={true}
            // A row of the project's own: no detection opens a case at it.
            isMuted={text === otherwise}
            testId="state-settings-built-in-column"
          />
        );
      },
    });
  }

  if (
    data.copy.onlyForLabels &&
    showsWhereStatesAreOffered({ copy: data.copy, rows: data.rows })
  ) {
    const every: string = data.copy.onlyForLabels.every;

    columns.push({
      // Its labels, which every page of states reads with its rows.
      field: selectField<T>("_id"),
      id: "offered-on",
      title: data.copy.onlyForLabels.columnTitle,
      headerTooltip: data.copy.onlyForLabels.columnTooltip,
      type: FieldType.Text,
      getExportValue: (item: T): string => {
        return (
          getStateSettingsOnlyForLabels(item)
            .map((label: Label): string => {
              return label.name || "";
            })
            .join(", ") || every
        );
      },
      getElement: (item: T): ReactElement => {
        const labels: Array<Label> = getStateSettingsOnlyForLabels(item);

        return labels.length > 0 ? (
          <LabelsElement labels={labels} />
        ) : (
          <StateSettingsTextCell
            text={every}
            isOwnCopy={true}
            isMuted={true}
            testId="state-settings-offered-on"
          />
        );
      },
    });
  }

  columns.push({
    field: selectField<T>("description"),
    title: StateSettingsSharedCopy.descriptionColumnTitle,
    type: FieldType.LongText,
    wrapContent: true,
    hideOnMobile: true,
    getElement: (item: T): ReactElement => {
      return (
        <StateSettingsTextCell
          text={
            ((item as unknown as Record<string, unknown>)[
              "description"
            ] as string) || null
          }
          isProse={true}
          // A built-in value's description reads in the reader's language.
          isOwnCopy={true}
          testId="state-settings-description"
        />
      );
    },
  });

  return columns;
};

/**
 * The create and edit form: a name, a description and a colour - nothing
 * about the order, which is set by dragging the rows.
 */
export const getStateSettingsFormFields: <T extends BaseModel>(
  copy: StateSettingsPageCopy,
) => Array<ModelField<T>> = <T extends BaseModel>(
  copy: StateSettingsPageCopy,
): Array<ModelField<T>> => {
  return [
    {
      field: selectField<T>("name"),
      title: StateSettingsSharedCopy.nameFieldTitle,
      // In the page's own words, in the reader's language - never the column's.
      description: copy.nameDescription,
      fieldType: FormFieldSchemaType.Text,
      required: true,
      placeholder: copy.namePlaceholder,
      validation: {
        minLength: 2,
      },
    },
    {
      field: selectField<T>("description"),
      title: StateSettingsSharedCopy.descriptionFieldTitle,
      description: copy.descriptionDescription,
      fieldType: FormFieldSchemaType.LongText,
      required: false,
      placeholder: copy.descriptionPlaceholder,
    },
    {
      field: selectField<T>("color"),
      title: StateSettingsSharedCopy.colorFieldTitle,
      description: StateSettingsSharedCopy.colorFieldDescription,
      fieldType: FormFieldSchemaType.Color,
      required: true,
      placeholder: StateSettingsSharedCopy.colorFieldPlaceholder,
    },
  ];
};

/**
 * What the forms of the incident and alert states ask after those: the labels
 * a state is only for, folded. Most states are for every record, and so is
 * each one OneUptime moves records into by itself: its form has no such
 * field, told by its flags, which the pages have their edit form read too
 * (editFormAlsoReads).
 */
export const getStateOnlyForLabelsFormFields: <T extends BaseModel>(
  copy: StateSettingsPageCopy,
) => Array<ModelField<T>> = <T extends BaseModel>(
  copy: StateSettingsPageCopy,
): Array<ModelField<T>> => {
  const onlyForLabels: StateSettingsOnlyForLabelsCopy | undefined =
    copy.onlyForLabels;

  if (!onlyForLabels) {
    return [];
  }

  return [
    {
      field: selectField<T>(ONLY_FOR_LABELS_COLUMN),
      title: onlyForLabels.fieldTitle,
      description: onlyForLabels.fieldDescription,
      fieldType: FormFieldSchemaType.MultiSelectDropdown,
      dropdownModal: {
        type: Label,
        labelField: "name",
        valueField: "_id",
      },
      required: false,
      placeholder: StateSettingsSharedCopy.labelsFieldPlaceholder,
      collapsibleSection: getAdvancedFormSection<T>(),
      showIf: (values: FormValues<T>): boolean => {
        return !StateLabelsUtil.isBuiltInState(values);
      },
    },
  ];
};
