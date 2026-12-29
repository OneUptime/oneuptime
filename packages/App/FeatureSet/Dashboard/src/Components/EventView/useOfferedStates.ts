import AlertState from "Common/Models/DatabaseModels/AlertState";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import IncidentState from "Common/Models/DatabaseModels/IncidentState";
import Select from "Common/Types/BaseDatabase/Select";
import ObjectID from "Common/Types/ObjectID";
import { DropdownOption } from "Common/UI/Components/Dropdown/Dropdown";
import { ModelField } from "Common/UI/Components/Forms/ModelForm";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "Common/UI/Utils/Project";
import StateLabelsUtil, { RecordLabels } from "Common/Utils/StateLabels";
import { StateListType } from "Common/Utils/StateListType";
import { useCallback, useEffect, useMemo, useState } from "react";
import AlertStateUtil from "../../Utils/AlertState";
import IncidentStateUtil from "../../Utils/IncidentState";

/*
 * THE STATES A FORM OFFERS, where one is picked for an alert, an incident or
 * an episode by its name: Initial State on the forms that create one and on
 * an incident template, and the state added to a record's timeline.
 *
 * A state may be only for some labels (Common/Utils/StateLabels, #13775).
 * Initial State offers it once the labels picked in the same form include one
 * of them, and a timeline when the record has one. The dropdown goes on
 * listing the project's states itself, in their order and colours, less the
 * archived ones; this says which of them it shows (dropdownModal's
 * isOptionOffered), and a state already picked stays picked.
 *
 * Until the states and the labels are read, and when they cannot be, every
 * state is offered, as everywhere else. In a project whose states are for
 * every label a record's labels are not even asked for.
 */

type EventState = AlertState | IncidentState;

export type EventStateList =
  | StateListType.AlertState
  | StateListType.IncidentState;

// Whether a form offers a state of its dropdown, as its values stand.
export type IsStateOffered<T> = (
  option: DropdownOption,
  values: FormValues<T>,
) => boolean;

// Read with the ones the lists and the pages draw, once a minute (ModelListCache).
const READ_STATES: Record<
  EventStateList,
  (projectId: ObjectID | null) => Promise<Array<EventState>>
> = {
  [StateListType.AlertState]: async (
    projectId: ObjectID | null,
  ): Promise<Array<EventState>> => {
    return await AlertStateUtil.getAlertStatesToDraw(projectId);
  },
  [StateListType.IncidentState]: async (
    projectId: ObjectID | null,
  ): Promise<Array<EventState>> => {
    return await IncidentStateUtil.getIncidentStatesToDraw(projectId);
  },
};

const useProjectStates: (list: EventStateList) => Array<EventState> = (
  list: EventStateList,
): Array<EventState> => {
  const [states, setStates] = useState<Array<EventState>>([]);

  useEffect(() => {
    let isLeft: boolean = false;

    READ_STATES[list](ProjectUtil.getCurrentProjectId())
      .then((read: Array<EventState>): void => {
        if (!isLeft) {
          setStates(read);
        }
      })
      .catch((): void => {
        // Not read: every state the dropdown lists is offered.
      });

    return (): void => {
      isLeft = true;
    };
  }, [list]);

  return states;
};

const isStateOffered: (data: {
  states: Array<EventState>;
  option: DropdownOption;
  labels: RecordLabels;
}) => boolean = (data: {
  states: Array<EventState>;
  option: DropdownOption;
  labels: RecordLabels;
}): boolean => {
  const state: EventState | undefined = data.states.find(
    (candidate: EventState): boolean => {
      return candidate._id?.toString() === data.option.value.toString();
    },
  );

  return StateLabelsUtil.isOfferedOn({ state: state, labels: data.labels });
};

/*
 * For a form with Labels of its own: hand it to the state's dropdown as
 * isOptionOffered.
 */
export const useStatesForFormLabels: <T extends BaseModel>(
  list: EventStateList,
) => IsStateOffered<T> = <T extends BaseModel>(
  list: EventStateList,
): IsStateOffered<T> => {
  const states: Array<EventState> = useProjectStates(list);

  return useCallback(
    (option: DropdownOption, values: FormValues<T>): boolean => {
      const labels: unknown = (values as Record<string, unknown> | undefined)?.[
        "labels"
      ];

      return isStateOffered({
        states: states,
        option: option,
        // None picked yet: the record would have none.
        labels: Array.isArray(labels) ? labels : [],
      });
    },
    [states],
  );
};

/*
 * For the form that adds a state to a record's timeline: its fields, the
 * state's dropdown offering the ones for the record's labels.
 */
export const useStateTimelineFormFields: <
  TTimeline extends BaseModel,
  TRecord extends BaseModel,
>(data: {
  fields: Array<ModelField<TTimeline>>;
  list: EventStateList;
  recordType: { new (): TRecord };
  recordId: ObjectID;
}) => Array<ModelField<TTimeline>> = <
  TTimeline extends BaseModel,
  TRecord extends BaseModel,
>(data: {
  fields: Array<ModelField<TTimeline>>;
  list: EventStateList;
  recordType: { new (): TRecord };
  recordId: ObjectID;
}): Array<ModelField<TTimeline>> => {
  const { fields, recordType } = data;
  const recordId: string = data.recordId.toString();
  const states: Array<EventState> = useProjectStates(data.list);
  const [labels, setLabels] = useState<RecordLabels>(null);

  const isAnyForLabels: boolean = StateLabelsUtil.isAnyOnlyForLabels(states);

  useEffect(() => {
    if (!isAnyForLabels) {
      return;
    }

    let isLeft: boolean = false;

    ModelAPI.getItem<TRecord>({
      modelType: recordType,
      id: new ObjectID(recordId),
      select: { labels: { _id: true } } as unknown as Select<TRecord>,
    })
      .then((record: TRecord | null): void => {
        if (!isLeft && record) {
          setLabels(
            (record as unknown as { labels?: RecordLabels }).labels || [],
          );
        }
      })
      .catch((): void => {
        // Not read: every state is offered.
      });

    return (): void => {
      isLeft = true;
      setLabels(null);
    };
  }, [isAnyForLabels, recordType, recordId]);

  return useMemo((): Array<ModelField<TTimeline>> => {
    return fields.map((field: ModelField<TTimeline>): ModelField<TTimeline> => {
      return field.dropdownModal
        ? {
            ...field,
            dropdownModal: {
              ...field.dropdownModal,
              isOptionOffered: (option: DropdownOption): boolean => {
                return isStateOffered({
                  states: states,
                  option: option,
                  labels: labels,
                });
              },
            },
          }
        : field;
    });
  }, [fields, states, labels]);
};
