import Columns from "./Columns";
import ModelTableColumn from "./Column";
import {
  CREATED_BY_FILTER_KEY,
  CREATED_BY_KIND_OPTIONS,
  namesCreator,
} from "./CreatedByFilter";
import {
  isPersonRelation,
  readRecordActivity,
  RecordActivityActor,
  RecordActivityEvent,
} from "../Detail/DetailRecordActivity";
import { getRecordActorText } from "../Detail/DetailRecordLine";
import FilterOperator from "../Filters/Types/FilterOperator";
import Filter from "../ModelFilter/Filter";
import RecordActorValue, {
  getRecordActorName,
} from "../RecordActor/RecordActorValue";
import { isNameFieldKey } from "../Table/ColumnLineText";
import {
  useIsTableColumnDrawn,
  useIsTableColumnFolded,
} from "../Table/TableCellContext";
import TableDate from "../Table/TableDate";
import TableEmptyValue from "../Table/TableEmptyValue";
import TranslatedSentence from "../TranslatedSentence/TranslatedSentence";
import FieldType from "../Types/FieldType";
import ModelAPI from "../../Utils/ModelAPI/ModelAPI";
import { useWriteDatesInSentenceLanguage } from "../../Utils/SentenceLanguage";
import { translationKey, Translator } from "../../Utils/TranslateTemplate";
import useTranslator from "../../Utils/UseTranslator";
import AnalyticsBaseModel from "../../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import User from "../../../Models/DatabaseModels/User";
import Select from "../../../Types/BaseDatabase/Select";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import Dictionary from "../../../Types/Dictionary";
import { JSONObject } from "../../../Types/JSON";
import {
  CREATED_BY_ACTOR_ID_COLUMN,
  CREATED_BY_ACTOR_TYPE_COLUMN,
} from "../../../Types/Database/RecordActor";
import { CREATED_BY_USER_COLUMN } from "../../../Types/Database/UserAttribution";
import OneUptimeDate from "../../../Types/Date";
import GenericObject from "../../../Types/GenericObject";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * WHO CREATED A RECORD, AND WHEN, IN ANY LIST OF RECORDS (#22020).
 *
 * Every record says who created it on its own page; a list did not, so
 * whoever wanted to know which monitors a colleague added, or what
 * Terraform had made, opened them one by one. Every list whose records keep
 * their creator offers two more columns in its column picker, "Created By"
 * and "Created", and a "Created By" filter in its Filter dialog. The shared
 * table adds them, so no page declares them, and a new list has them too.
 *
 *   - Both columns are off until someone switches them on: for themselves,
 *     in a saved view, or for everyone in the project.
 *   - A list with a column of its own for either keeps that one alone.
 *   - A list of what nobody can create - a Kubernetes cluster's pods, a
 *     backup that ran - is not asked who created it: it would read
 *     "OneUptime" on every row.
 *   - What the reader may not read of a record is not offered, as with any
 *     column (BaseModelTable's own check).
 *   - Their values are read only while they are shown (isReadOnDemand): a
 *     list that does not show them asks the server for nothing more.
 *   - Where the list has no room for them they go under other values
 *     (TableFit): two more columns in a list that filled its card. On a
 *     1280px laptop, beside the side menu, the Monitors list ran 140px past
 *     its card for "Created By" alone, and that was the column out of sight.
 *     "Created" goes first, under the name of who created the record; then
 *     both go under the record's own name, as one small line: "Created Oct
 *     14 by Ada Lovelace". In a list that folds columns of its own both go
 *     there at once, before those do: none of them folds for these two.
 */
export const CREATED_BY_COLUMN_TITLE: string = translationKey("Created By");
export const CREATED_COLUMN_TITLE: string = translationKey("Created");
export const CREATED_AT_TEMPLATE: string = translationKey("Created {{time}}");
export const CREATED_BY_TEMPLATE: string = translationKey(
  "Created by {{actor}}",
);
export const CREATED_ON_TEMPLATE: string = translationKey("Created {{date}}");
export const CREATED_ON_BY_TEMPLATE: string = translationKey(
  "Created {{date}} by {{actor}}",
);
export const CREATOR_NOT_RECORDED: string = translationKey("Not recorded");

// A person is told by these, in the filter as in the column.
const PERSON_NAME_COLUMN: string = "name";
const PERSON_EMAIL_COLUMN: string = "email";

// The day a record was created.
const CREATED_AT_COLUMN: string = "createdAt";

// What the Created By column reads of a record, to draw it.
const CREATOR_FIELD: Dictionary<boolean | JSONObject> = {
  [CREATED_BY_USER_COLUMN]: {
    _id: true,
    [PERSON_NAME_COLUMN]: true,
    [PERSON_EMAIL_COLUMN]: true,
    profilePictureId: true,
  },
  [CREATED_BY_ACTOR_TYPE_COLUMN]: true,
  [CREATED_BY_ACTOR_ID_COLUMN]: true,
  [CREATED_AT_COLUMN]: true,
};

/*
 * Whether a model's records say who created them: they keep the person, and
 * someone may create one - a member with a permission for it, or a server
 * admin, who may create any.
 */
export const isCreatorKept: (
  model: BaseModel | AnalyticsBaseModel,
  isMasterAdmin: boolean,
) => boolean = (
  model: BaseModel | AnalyticsBaseModel,
  isMasterAdmin: boolean,
): boolean => {
  return (
    model instanceof BaseModel &&
    isPersonRelation(model, CREATED_BY_USER_COLUMN) &&
    (isMasterAdmin || (model.getCreatePermissions() || []).length > 0)
  );
};

export interface RecordCreator extends RecordActivityEvent {
  // The person's, for their picture.
  userId?: string | undefined;
  hasProfilePicture: boolean;
}

/*
 * Who created a row, as its record's own line reads it
 * (DetailRecordActivity), with an API key's or a workflow's name where it
 * is known.
 */
export const readRecordCreator: (
  item: BaseModel | AnalyticsBaseModel,
  getActorName?: ((actorId: string) => string | undefined) | undefined,
) => RecordCreator = (
  item: BaseModel | AnalyticsBaseModel,
  getActorName?: ((actorId: string) => string | undefined) | undefined,
): RecordCreator => {
  const created: RecordActivityEvent | null = readRecordActivity(
    item,
    CREATOR_FIELD,
  ).created;
  const person: User | undefined = (
    item as unknown as Record<string, User | undefined>
  )[CREATED_BY_USER_COLUMN];
  const by: RecordActivityActor | null = created?.by || null;

  return {
    at: created?.at || null,
    by:
      by && by.actorId ? { ...by, actorName: getActorName?.(by.actorId) } : by,
    userId: person?._id?.toString(),
    hasProfilePicture: Boolean(person?.profilePictureId),
  };
};

// A day in a sentence: "Oct 14", with its year when it is not this one.
const SentenceDay: FunctionComponent<{ date: Date }> = (props: {
  date: Date;
}): ReactElement => {
  const write: <T>(writeDate: () => T) => T = useWriteDatesInSentenceLanguage();

  return (
    <time dateTime={props.date.toISOString()}>
      {write((): string => {
        return OneUptimeDate.getDateAsCompactLocalString(props.date, {
          onlyShowDate: true,
        });
      })}
    </time>
  );
};

/*
 * What stands under a record's name where the list has no room for the
 * columns, in the reader's words: "Created Oct 14 by Ada Lovelace", or what
 * is shown of the two. One small line, that wraps rather than widen the
 * name's column.
 */
interface RecordCreatedLineProps {
  by: RecordActivityActor | null;
  at: Date | null;
}

const RecordCreatedLine: FunctionComponent<RecordCreatedLineProps> = (
  props: RecordCreatedLineProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const slots: Record<string, ReactElement> = {};
  let template: string = CREATED_ON_TEMPLATE;

  if (props.at) {
    slots["date"] = <SentenceDay date={props.at} />;
  }

  if (props.by) {
    template = props.at ? CREATED_ON_BY_TEMPLATE : CREATED_BY_TEMPLATE;
    slots["actor"] = (
      <span data-testid="record-creator-name">
        {getRecordActorName(props.by, translator)}
      </span>
    );
  }

  return (
    <span className="line-clamp-3 text-xs leading-5 [overflow-wrap:anywhere]">
      <TranslatedSentence template={template} slots={slots} />
    </span>
  );
};

/*
 * Who created a record, where that is known: a picture and a name in a
 * column, and the small line above under the record's name.
 */
interface RecordCreatorValueProps {
  creator: RecordCreator;
  by: RecordActivityActor;
  // Whether "Created" is ours too: a list's own column for the day says it.
  isDayOffered: boolean;
}

const RecordCreatorValue: FunctionComponent<RecordCreatorValueProps> = (
  props: RecordCreatorValueProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const isUnderName: boolean = useIsTableColumnFolded(CREATED_BY_USER_COLUMN);
  const isDayFolded: boolean = useIsTableColumnFolded(CREATED_AT_COLUMN);
  const at: Date | null = props.creator.at;

  return (
    <RecordActorValue
      actor={props.by}
      userId={props.creator.userId}
      hasProfilePicture={props.creator.hasProfilePicture}
      time={
        at
          ? translator.translateTemplate(CREATED_AT_TEMPLATE, {
              time: OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(at),
            })
          : undefined
      }
      dataTestId="record-creator"
    >
      {isUnderName ? (
        <RecordCreatedLine
          by={props.by}
          at={isDayFolded && props.isDayOffered ? at : null}
        />
      ) : undefined}
    </RecordActorValue>
  );
};

/*
 * When a record was created: as any date in a list, and as that under the
 * name of who created it. Under the record's name it is in the line that
 * says who, and in one of its own where nobody is known.
 */
interface RecordCreatedValueProps {
  at: Date;
  isCreatorKnown: boolean;
  // Whether the day goes under who created the record first (CreatorFold).
  isDayUnderCreator: boolean;
}

const RecordCreatedValue: FunctionComponent<RecordCreatedValueProps> = (
  props: RecordCreatedValueProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const isFolded: boolean = useIsTableColumnFolded(CREATED_AT_COLUMN);
  const isCreatorDrawn: boolean = useIsTableColumnDrawn(CREATED_BY_USER_COLUMN);
  const isCreatorFolded: boolean = useIsTableColumnFolded(
    CREATED_BY_USER_COLUMN,
  );

  if (!isFolded) {
    return <TableDate value={props.at} />;
  }

  if (isCreatorDrawn && props.isDayUnderCreator) {
    // Whole on its line, as in a column: also under a dash, narrower than it.
    return (
      <span className="whitespace-nowrap">
        <span className="sr-only">
          {translator.translateText(CREATED_COLUMN_TITLE)}
        </span>
        <TableDate value={props.at} />
      </span>
    );
  }

  if (isCreatorFolded && props.isCreatorKnown) {
    return <></>;
  }

  return (
    <span
      title={OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(props.at)}
    >
      <RecordCreatedLine by={null} at={props.at} />
    </span>
  );
};

/*
 * The cell. A record from before OneUptime kept who created it is the quiet
 * dash, which says so - never a guess. The dash is handed back itself
 * rather than in an element that draws one: a phone's card leaves such a
 * field out (isEmptyValueElement).
 */
const getRecordCreatorElement: (data: {
  creator: RecordCreator;
  isDayOffered: boolean;
  translator: Translator;
}) => ReactElement = (data: {
  creator: RecordCreator;
  isDayOffered: boolean;
  translator: Translator;
}): ReactElement => {
  const creator: RecordCreator = data.creator;

  if (!creator.by) {
    return (
      <TableEmptyValue
        screenReaderText={CREATOR_NOT_RECORDED}
        title={data.translator.translateText(CREATOR_NOT_RECORDED)}
      />
    );
  }

  return (
    <RecordCreatorValue
      creator={creator}
      by={creator.by}
      isDayOffered={data.isDayOffered}
    />
  );
};

/*
 * How the two fold (above): into which column, and whether the day may stand
 * under who created the record. Not in a list that opens with something
 * other than its records' name, a number: a day whose column's place is
 * taken goes under a list's first column.
 */
interface CreatorFold {
  nameColumn: string;
  isDayUnderCreator: boolean;
}

const getCreatorFold: <TBaseModel extends BaseModel | AnalyticsBaseModel>(
  columns: Columns<TBaseModel>,
) => CreatorFold = <TBaseModel extends BaseModel | AnalyticsBaseModel>(
  columns: Columns<TBaseModel>,
): CreatorFold => {
  const keys: Array<string> = columns.flatMap(
    (column: ModelTableColumn<TBaseModel>): Array<string> => {
      return Object.keys(column.field || {}).slice(0, 1);
    },
  );
  const nameColumn: string = keys.find(isNameFieldKey) || keys[0] || "";

  return {
    nameColumn: nameColumn,
    isDayUnderCreator:
      nameColumn === keys[0] &&
      !columns.some((column: ModelTableColumn<TBaseModel>): boolean => {
        return Boolean(column.hideBelowLargeScreen);
      }),
  };
};

/*
 * The columns a list is given besides its own: "Created By" and "Created",
 * each unless the list has one for it already - or reads who created a
 * record for a cell that says so ("Added by Ada Lovelace"). A list of
 * telemetry has neither, nor one that declares no columns: these two start
 * hidden, and a list with nothing else to show would show them.
 */
export const getRecordCreatorColumns: <
  TBaseModel extends BaseModel | AnalyticsBaseModel,
>(data: {
  model: TBaseModel;
  // The list's own, and what else it reads for its cells.
  columns: Columns<TBaseModel>;
  selectMoreFields?: Select<TBaseModel> | undefined;
  isMasterAdmin: boolean;
  getActorName: (actorId: string) => string | undefined;
  // The reader's, as a cell is drawn or exported.
  getTranslator: () => Translator;
}) => Columns<TBaseModel> = <
  TBaseModel extends BaseModel | AnalyticsBaseModel,
>(data: {
  model: TBaseModel;
  columns: Columns<TBaseModel>;
  selectMoreFields?: Select<TBaseModel> | undefined;
  isMasterAdmin: boolean;
  getActorName: (actorId: string) => string | undefined;
  getTranslator: () => Translator;
}): Columns<TBaseModel> => {
  const columns: Columns<TBaseModel> = [];

  if (!(data.model instanceof BaseModel) || data.columns.length === 0) {
    return columns;
  }

  const fold: CreatorFold = getCreatorFold<TBaseModel>(data.columns);
  const isDayOffered: boolean = !data.columns.some(
    (column: ModelTableColumn<TBaseModel>): boolean => {
      return CREATED_AT_COLUMN in (column.field || {});
    },
  );

  if (
    isCreatorKept(data.model, data.isMasterAdmin) &&
    !namesCreator(data.selectMoreFields) &&
    !data.columns.some((column: ModelTableColumn<TBaseModel>): boolean => {
      return namesCreator(column.field);
    })
  ) {
    columns.push({
      field: CREATOR_FIELD as unknown as ModelTableColumn<TBaseModel>["field"],
      title: CREATED_BY_COLUMN_TITLE,
      type: FieldType.Element,
      isHiddenByDefault: true,
      isReadOnDemand: true,
      hideBelowLargeScreen: true,
      foldInto: fold.nameColumn,
      foldsFirst: !fold.isDayUnderCreator,
      foldsBeforeNamesBreak: true,
      isTitleInFoldedValue: true,
      getElement: (item: TBaseModel): ReactElement => {
        return getRecordCreatorElement({
          creator: readRecordCreator(item, data.getActorName),
          isDayOffered: isDayOffered,
          translator: data.getTranslator(),
        });
      },
      getExportValue: (item: TBaseModel): string => {
        const by: RecordActivityActor | null = readRecordCreator(
          item,
          data.getActorName,
        ).by;

        return by ? getRecordActorText(by, data.getTranslator()) : "";
      },
    });
  }

  if (isDayOffered) {
    columns.push({
      field: {
        [CREATED_AT_COLUMN]: true,
      } as unknown as ModelTableColumn<TBaseModel>["field"],
      title: CREATED_COLUMN_TITLE,
      type: FieldType.DateTime,
      isHiddenByDefault: true,
      isReadOnDemand: true,
      hideBelowLargeScreen: true,
      foldInto: fold.isDayUnderCreator
        ? CREATED_BY_USER_COLUMN
        : fold.nameColumn,
      foldsFirst: true,
      foldsBeforeNamesBreak: true,
      isTitleInFoldedValue: true,
      getElement: (item: TBaseModel): ReactElement => {
        const creator: RecordCreator = readRecordCreator(item);

        return creator.at ? (
          <RecordCreatedValue
            at={creator.at}
            isCreatorKnown={creator.by !== null}
            isDayUnderCreator={fold.isDayUnderCreator}
          />
        ) : (
          <TableEmptyValue />
        );
      },
    });
  }

  return columns;
};

/*
 * THE "CREATED BY" FILTER OF A LIST'S FILTER DIALOG (CreatedByFilter), last
 * of the list's own: a project's people beside what else can create a
 * record. Null for a list that has no Filter dialog to put it in, one
 * outside a project - it has no people - and one that is about a creator
 * already, by its own query or by a filter of its own.
 */
export const getCreatedByFilter: <
  TBaseModel extends BaseModel | AnalyticsBaseModel,
>(data: {
  model: TBaseModel;
  // The list's own.
  filters: Array<Filter<TBaseModel>>;
  // Its page lists what someone created, by a query of its own.
  isAboutACreator: boolean;
  hasProject: boolean;
  isMasterAdmin: boolean;
  // How the project's people are read (RecordCreatorsAPI).
  peopleAPI: typeof ModelAPI;
}) => Filter<TBaseModel> | null = <
  TBaseModel extends BaseModel | AnalyticsBaseModel,
>(data: {
  model: TBaseModel;
  filters: Array<Filter<TBaseModel>>;
  isAboutACreator: boolean;
  hasProject: boolean;
  isMasterAdmin: boolean;
  peopleAPI: typeof ModelAPI;
}): Filter<TBaseModel> | null => {
  if (
    data.filters.length === 0 ||
    !data.hasProject ||
    !isCreatorKept(data.model, data.isMasterAdmin) ||
    data.isAboutACreator ||
    data.filters.some((filter: Filter<TBaseModel>): boolean => {
      return namesCreator(filter.field);
    })
  ) {
    return null;
  }

  return {
    title: CREATED_BY_COLUMN_TITLE,
    type: FieldType.Entity,
    field: {
      [CREATED_BY_FILTER_KEY]: true,
    } as unknown as Filter<TBaseModel>["field"],
    filterEntityType: User,
    filterDropdownField: {
      label: PERSON_NAME_COLUMN,
      value: "_id",
      description: PERSON_EMAIL_COLUMN,
    },
    filterDropdownOptions: [...CREATED_BY_KIND_OPTIONS],
    filterModelAPI: data.peopleAPI,
    isMultiSelect: true,
    // Every record was created by someone: there is no "is empty".
    operators: [FilterOperator.Is, FilterOperator.IsNot],
  };
};

/*
 * A list sorted by who created its records: the people by name, and then
 * what is no person, a kind at a time. All of those come after the people,
 * as rows without a name do, and stood there in no order: a key's records
 * between a workflow's and OneUptime's own.
 */
export const withCreatorKindSort: <TSort extends GenericObject>(
  sort: TSort,
) => TSort = <TSort extends GenericObject>(sort: TSort): TSort => {
  if (Object.keys(sort)[0] !== CREATED_BY_USER_COLUMN) {
    return sort;
  }

  return {
    ...sort,
    [CREATED_BY_ACTOR_TYPE_COLUMN]: SortOrder.Ascending,
  };
};
