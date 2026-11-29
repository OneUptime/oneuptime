import API from "../../Utils/API/API";
import ModelAPI from "../../Utils/ModelAPI/ModelAPI";
import User from "../../Utils/User";
import Detail, { DetailStyle } from "../Detail/Detail";
import { isRecordIdField } from "../Detail/DetailRecordId";
import { isRecordTimeField } from "../Detail/DetailRecordTime";
import {
  getRecordActivitySelect,
  RecordActivity,
} from "../Detail/DetailRecordActivity";
import RecordHistoryContext, {
  GetRecordHistoryRoute,
} from "../Detail/RecordHistoryContext";
import useRecordActivity from "../Detail/UseRecordActivity";
import Route from "../../../Types/API/Route";
import DetailSkeleton from "../Detail/DetailSkeleton";
import DetailField from "../Detail/Field";
import ErrorMessage from "../ErrorMessage/ErrorMessage";
import Field from "./Field";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Dictionary from "../../../Types/Dictionary";
import { PromiseVoidFunction } from "../../../Types/FunctionTypes";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import React, {
  ReactElement,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { useAsyncEffect } from "use-async-effect";
import Select from "../../../Types/BaseDatabase/Select";
import {
  translatableTerm,
  Translator,
  translationKey,
} from "../../Utils/TranslateTemplate";
import useTranslator from "../../Utils/UseTranslator";
import PermissionGate from "../../Utils/PermissionGate";
import { HeldPermissions } from "../../../Types/HeldPermissions";

export interface ComponentProps<TBaseModel extends BaseModel> {
  modelType: { new (): TBaseModel };
  id: string;
  fields: Array<Field<TBaseModel>>;
  onLoadingChange?: undefined | ((isLoading: boolean) => void);
  modelId: ObjectID;
  modelAPI?: typeof ModelAPI | undefined;
  onError?: ((error: string) => void) | undefined;
  onItemLoaded?: ((item: TBaseModel) => void) | undefined;
  /*
   * The record is read again whenever this changes. A boolean flipped, or a
   * count that only goes up: CardModelDetail counts, because two flips that
   * land in one render cancel out and read nothing, where two counts still
   * make a change.
   */
  refresher?: undefined | boolean | number;
  showDetailsInNumberOfColumns?: number | undefined;
  onBeforeFetch?: (() => Promise<JSONObject>) | undefined;
  selectMoreFields?: Select<TBaseModel>;
  // Forwarded to Detail. Leave unset for the default layout.
  style?: DetailStyle | undefined;
  /*
   * Forwarded to Detail: the one line it says when none of the fields has
   * anything to show.
   */
  emptyMessage?: string | undefined;
  /*
   * Forwarded to Detail: optional wrapper around each rendered field value
   * (used by CardModelDetail's opt-in inline scalar edit).
   */
  renderFieldValue?:
    | ((
        field: DetailField<TBaseModel>,
        renderedValue: ReactElement,
      ) => ReactElement)
    | undefined;
}

const ModelDetail: <TBaseModel extends BaseModel>(
  props: ComponentProps<TBaseModel>,
) => ReactElement = <TBaseModel extends BaseModel>(
  props: ComponentProps<TBaseModel>,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");
  const [item, setItem] = useState<TBaseModel | null>(null);
  /*
   * What the read of `item` asked for of who made it and who last modified
   * it (getRecordActivitySelect), kept with it: a person it did not ask for
   * is not named, rather than read as gone.
   */
  const [itemActivitySelect, setItemActivitySelect] = useState<
    Select<BaseModel> | undefined
  >(undefined);

  const [onBeforeFetchData, setOnBeforeFetchData] = useState<
    JSONObject | undefined
  >(undefined);

  /*
   * Bumped by every fetch (and on unmount). A response only lands if no newer
   * fetch has started since, so a slow earlier request can never overwrite
   * the item - or call onItemLoaded with - what a later one already loaded.
   */
  const fetchGenerationRef: React.MutableRefObject<number> = useRef<number>(0);

  useEffect(() => {
    return () => {
      fetchGenerationRef.current++;
    };
  }, []);

  type HasPermissionToReadFieldFunction = (fieldName: string) => boolean;

  /*
   * The server rejects the WHOLE get-item request when the select names a
   * single column the caller cannot read (SelectPermission.checkSelectPermission
   * throws NotAuthorizedException), which blanks the entire card instead of
   * hiding one row. setDetailFields() below already drops unreadable fields
   * from the render, so the fetch has to drop them too - the same thing
   * BaseModelTable does for its selectMoreFields.
   */
  // What the user holds, read once per draw: every field is weighed against it.
  const heldPermissions: HeldPermissions = PermissionGate.getHeldPermissions();

  const hasPermissionToReadField: HasPermissionToReadFieldFunction = (
    fieldName: string,
  ): boolean => {
    // The one rule for what a select may name (PermissionGate.canReadColumn).
    return PermissionGate.canReadColumn(new props.modelType(), fieldName, {
      held: heldPermissions,
    });
  };

  type GetSelectFields = () => Select<TBaseModel>;

  const getSelectFields: GetSelectFields = (): Select<TBaseModel> => {
    const select: Select<TBaseModel> = {};

    /*
     * _id is never a declared field on most cards, but CardModelDetail needs
     * it to know which record its edit modal is updating. It is exempt from
     * select permission checks server-side, so it is always safe to ask for.
     */
    (select as Dictionary<boolean>)["_id"] = true;

    for (const field of props.fields) {
      if (!field.field) {
        continue;
      }
      for (const key of Object.keys(field.field)) {
        if (!hasPermissionToReadField(key)) {
          continue;
        }
        select[key as keyof TBaseModel] = true;
      }
    }

    for (const field of Object.keys(props.selectMoreFields || {})) {
      const keyofField: keyof TBaseModel = field as keyof TBaseModel;
      if (
        typeof field === "string" &&
        field &&
        props.selectMoreFields &&
        (props.selectMoreFields as Select<TBaseModel>)[keyofField] &&
        hasPermissionToReadField(field)
      ) {
        select[keyofField] = props.selectMoreFields[keyofField] as JSONObject;
      }
    }

    return select;
  };

  type GetRelationSelectFunction = () => Select<TBaseModel>;

  const getRelationSelect: GetRelationSelectFunction =
    (): Select<TBaseModel> => {
      const relationSelect: Select<TBaseModel> = {};
      const model: BaseModel = new props.modelType();

      for (const field of props.fields || []) {
        if (!field.field) {
          continue;
        }
        for (const key of Object.keys(field.field)) {
          if (!hasPermissionToReadField(key)) {
            continue;
          }

          if (model.isFileColumn(key)) {
            (relationSelect as JSONObject)[key] = {
              file: true,
              _id: true,
              fileType: true,
              name: true,
            };
          } else if (model.isEntityColumn(key)) {
            (relationSelect as JSONObject)[key] = (field.field as any)[key];
          }
        }
      }

      return relationSelect;
    };

  /*
   * Whether the card ends with the record's line - its ID, or when it was
   * created or last updated (Detail's record line) - and so says who created
   * the record and who last modified it there too (#10290).
   */
  const drawsRecordLine: boolean = props.fields.some(
    (field: Field<TBaseModel>): boolean => {
      const key: string | undefined = Object.keys(field.field || {})[0];

      if (!key) {
        return false;
      }

      const detailField: Field<TBaseModel> & { key: string } = {
        ...field,
        key: key,
      };

      return isRecordIdField(detailField) || isRecordTimeField(detailField);
    },
  );

  /*
   * What the read asks for that line, of the columns the reader may read:
   * the server refuses a whole read that names one they may not. The page's
   * own fields win where both name a column.
   */
  type GetRecordActivitySelectFunction = () => Select<TBaseModel>;

  const getActivitySelect: GetRecordActivitySelectFunction =
    (): Select<TBaseModel> => {
      if (!drawsRecordLine) {
        return {};
      }

      return getRecordActivitySelect(
        new props.modelType(),
        hasPermissionToReadField,
      ) as Select<TBaseModel>;
    };

  const recordActivity: RecordActivity | null = useRecordActivity({
    item: item,
    select: itemActivitySelect,
    isEnabled: drawsRecordLine,
  });

  // Where the record's history is, for a reader who may open it.
  const getRecordHistoryRoute: GetRecordHistoryRoute | null =
    useContext(RecordHistoryContext);
  const modelIdText: string = props.modelId ? props.modelId.toString() : "";

  const recordHistoryRoute: Route | null = useMemo(() => {
    if (!drawsRecordLine || !getRecordHistoryRoute || !modelIdText) {
      return null;
    }

    return getRecordHistoryRoute({
      modelType: props.modelType,
      modelId: new ObjectID(modelIdText),
    });
  }, [drawsRecordLine, getRecordHistoryRoute, props.modelType, modelIdText]);

  type GetDetailFieldsFunction = () => Array<DetailField<TBaseModel>>;

  /*
   * Derived on every render rather than stored once at mount. A getElement
   * usually closes over the page's state and props (a resend handler, a
   * translation function, a field set that depends on data the page loads
   * later), and a copy captured at mount keeps rendering - and calling back
   * with - those first values forever.
   */
  const getDetailFields: GetDetailFieldsFunction = (): Array<
    DetailField<TBaseModel>
  > => {
    const model: BaseModel = new props.modelType();

    const fieldsToSet: Array<DetailField<TBaseModel>> = [];

    for (const field of props.fields) {
      const keys: Array<string> = Object.keys(field.field ? field.field : {});

      if (keys.length > 0) {
        const key: keyof TBaseModel = keys[0] as keyof TBaseModel;

        // Shown when it may be read, by the rule the select follows.
        const hasPermissions: boolean = PermissionGate.canReadColumn(
          model,
          key as string,
          { held: heldPermissions },
        );

        if (hasPermissions || User.isMasterAdmin()) {
          fieldsToSet.push({
            ...field,
            key: key,
            getElement: field.getElement
              ? (item: TBaseModel): ReactElement => {
                  return field.getElement!(item, onBeforeFetchData, fetchItem);
                }
              : undefined,
          });
        }
      } else {
        fieldsToSet.push({
          ...field,
          key: null,
          getElement: field.getElement
            ? (item: TBaseModel): ReactElement => {
                return field.getElement!(item, onBeforeFetchData, fetchItem);
              }
            : undefined,
        });
      }
    }

    return fieldsToSet;
  };

  type GetSkeletonSpansFunction = () => Array<number | undefined>;

  /*
   * One skeleton cell for each field the grid will draw: not a field without
   * a column (it draws nothing), nor one its reader may not read (the grid
   * leaves it out), nor the record's ID or its created and updated times
   * (they go on the line under the fields).
   */
  const getSkeletonSpans: GetSkeletonSpansFunction = (): Array<
    number | undefined
  > => {
    const spans: Array<number | undefined> = [];

    for (const field of props.fields) {
      const key: string | undefined = Object.keys(field.field || {})[0];

      if (!key) {
        continue;
      }

      if (!hasPermissionToReadField(key) && !User.isMasterAdmin()) {
        continue;
      }

      // The field as Detail will see it: keyed on its column.
      const detailField: Field<TBaseModel> & { key: string } = {
        ...field,
        key: key,
      };

      if (isRecordIdField(detailField) || isRecordTimeField(detailField)) {
        continue;
      }

      spans.push(field.colSpan);
    }

    return spans;
  };

  const fetchItem: PromiseVoidFunction = async (): Promise<void> => {
    fetchGenerationRef.current++;
    const generation: number = fetchGenerationRef.current;

    type IsStaleFunction = () => boolean;

    const isStale: IsStaleFunction = (): boolean => {
      return generation !== fetchGenerationRef.current;
    };

    // get item.
    setIsLoading(true);
    props.onLoadingChange?.(true);
    setError("");
    try {
      if (props.onBeforeFetch) {
        const model: JSONObject = await props.onBeforeFetch();

        if (isStale()) {
          return;
        }

        setOnBeforeFetchData(model);
      }

      const modelAPI: typeof ModelAPI = props.modelAPI || ModelAPI;

      const activitySelect: Select<TBaseModel> = getActivitySelect();

      const item: TBaseModel | null = await modelAPI.getItem({
        modelType: props.modelType,
        id: props.modelId,
        select: {
          ...activitySelect,
          ...getSelectFields(),
          ...getRelationSelect(),
        },
      });

      if (isStale()) {
        return;
      }

      if (!item) {
        setError(
          translator.translateTemplate(
            "Cannot load {{itemName}}. It could be because you don't have enough permissions to read this {{itemName}}.",
            {
              itemName: translatableTerm(
                new props.modelType()?.singularName || translationKey("Item"),
                { inSentence: true },
              ),
            },
          ),
        );
      }

      if (props.onItemLoaded && item) {
        props.onItemLoaded(item);
      }

      setItemActivitySelect(activitySelect as Select<BaseModel>);
      setItem(item);
    } catch (err) {
      if (isStale()) {
        return;
      }

      setError(API.getFriendlyMessage(err));
      props.onError?.(API.getFriendlyMessage(err));
    }
    setIsLoading(false);
    props.onLoadingChange?.(false);
  };

  /*
   * Keyed on the id's string, not the ObjectID. Pages build that ObjectID
   * inline (Navigation.getLastParamAsObjectID(), ObjectID.getZeroObjectID(),
   * ProjectUtil.getCurrentProjectId()), each of which returns a new instance
   * per call - so keying on identity refetched, and flashed the loader, on
   * every parent re-render, and looped forever on a page whose onItemLoaded
   * set state. A page that needs fresh data has to say so through refresher.
   */
  useAsyncEffect(async () => {
    if (props.modelId && props.modelType) {
      await fetchItem();
    }
  }, [props.modelId?.toString(), props.refresher, props.modelType]);

  /*
   * A read of the record already on screen - after a save, or a field's own
   * action asking for it - keeps it there until the new one lands, instead
   * of blanking the card behind a loader and redrawing it. A first read, or
   * a read of another record, shows the skeleton: the fields' rows in the
   * shape they will fill, so the card does not jump when they arrive.
   */
  const isShowingThisRecord: boolean = Boolean(
    item &&
      props.modelId &&
      item.id?.toString().toLowerCase() ===
        props.modelId.toString().toLowerCase(),
  );

  if (error) {
    return (
      <div data-testid="model-detail-error">
        <ErrorMessage
          message={error}
          onRefreshClick={async () => {
            await fetchItem();
          }}
        />
      </div>
    );
  }

  if (isLoading && !isShowingThisRecord) {
    return (
      <DetailSkeleton
        spans={getSkeletonSpans()}
        columns={props.showDetailsInNumberOfColumns}
        isCompact={props.style === DetailStyle.Compact}
      />
    );
  }

  if (!item) {
    return <ErrorMessage message="Item not found" />;
  }

  return (
    <Detail
      id={props.id}
      item={item}
      fields={getDetailFields()}
      showDetailsInNumberOfColumns={props.showDetailsInNumberOfColumns}
      style={props.style}
      emptyMessage={props.emptyMessage}
      recordActivity={recordActivity}
      recordHistoryRoute={recordHistoryRoute}
      renderFieldValue={props.renderFieldValue}
    />
  );
};

export default ModelDetail;
