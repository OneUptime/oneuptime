import LabelsElement from "Common/UI/Components/Label/Labels";
import PageComponentProps from "../../PageComponentProps";
import ObjectID from "Common/Types/ObjectID";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import CardModelDetail from "Common/UI/Components/ModelDetail/CardModelDetail";
import FieldType from "Common/UI/Components/Types/FieldType";
import Navigation from "Common/UI/Utils/Navigation";
import getLabelsFormField from "../../../Utils/Form/LabelsFormField";
import OnCallDutySchedule from "Common/Models/DatabaseModels/OnCallDutyPolicySchedule";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
} from "react";
import FinalPreview from "../../../Components/OnCallPolicy/OnCallScheduleLayer/FinalPreview";
import ModelSwitchCard from "Common/UI/Components/ModelSwitch/ModelSwitchCard";
import {
  SCHEDULE_ON_CALL_HOURS_COLUMN,
  SCHEDULE_ON_CALL_HOURS_PLACE,
  SCHEDULE_ON_CALL_HOURS_TEST_ID,
  ScheduleOnCallHoursCopy,
} from "../../../Components/OnCallPolicy/OnCallScheduleLayer/ScheduleOnCallHoursCopy";
import {
  bringPageAnchorIntoView,
  getPageAnchor,
  markPageAnchorLanded,
} from "Common/UI/Utils/PageAnchor";
import ProjectUtil from "Common/UI/Utils/Project";
import ScheduleSubscribeCard from "../../../Components/OnCallPolicy/CalendarFeed/ScheduleSubscribeCard";
import ScheduleUserGroupsCard from "../../../Components/OnCallPolicy/UserGroups/ScheduleUserGroupsCard";
import PersonColors from "../../../Components/OnCallPolicy/OnCallScheduleLayer/LayerUserColors";
import PersonColorScope from "../../../Components/OnCallPolicy/OnCallScheduleLayer/PersonColorScope";
import { SCHEDULE_EDIT_BUTTON_TEXT } from "../../../Components/OnCallPolicy/OnCallScheduleLayer/ScheduleOverviewCopy";
import UsedByCard from "../../../Components/UsedBy/UsedByCard";
import { UsedByRecordKind } from "Common/Types/UsedBy/UsedBy";
import { isNameTakenRefusal } from "Common/Types/Database/UniqueName";

/*
 * A schedule's Overview: its details, then who is on call now and next, with
 * every layer, override and coverage gap applied (FinalPreview's Final
 * Schedule), then the ways to follow it elsewhere - Slack user groups and
 * Teams tags, and calendar links.
 *
 * It used to open with a banner of its own about "the roster" - "Bob Rivera
 * is currently on the roster for this schedule. This user has been on the
 * roster since ..." - above the Final Schedule, which says who is on call
 * now and next in its first two tiles, overrides included. Two answers to
 * one question on one page; the Final Schedule's is the one kept. A schedule
 * with nobody to take turns yet said it in red, and below two calendar cards
 * offering links to shifts nobody has: it now shows one step instead - add
 * the people who take turns on its Layers page - and the cards that follow
 * a schedule's shifts wait until it has some.
 *
 * Last, how the schedule is meant to be read: its On-Call Hours, one switch
 * that says whether somebody is meant to be on call only during its layers'
 * active hours (#12654). The Final Schedule above reads the schedule again
 * the moment the switch moves.
 */
const OnCallDutyScheduleView: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const modelId: ObjectID = Navigation.getLastParamAsObjectID();

  const [onCallSchedule, setOnCallSchedule] =
    React.useState<OnCallDutySchedule | null>(null);

  // How many layers the schedule has, once FinalPreview has read them.
  const [layerCount, setLayerCount] = React.useState<number | null>(null);
  /*
   * Everyone's colours on the Final Schedule, so the user groups below show
   * the people on call in the same colours as the calendar.
   */
  const [personColors, setPersonColors] = React.useState<PersonColors>(
    PersonColors.NOBODY,
  );

  // Nothing to follow before anybody takes turns.
  const hasLayers: boolean = layerCount !== null && layerCount > 0;

  /*
   * Whether the schedule covers only its layers' active hours, as the
   * switch has it now (undefined until it has read the schedule): the
   * Final Schedule follows it before the save is back.
   */
  const [coversOnlyActiveHours, setCoversOnlyActiveHours] = React.useState<
    boolean | undefined
  >(undefined);

  // The On-Call Hours card, brought into view and marked for a moment.
  const showOnCallHoursSwitch: (options?: {
    takesFocusFrom?: Element | null;
  }) => (() => void) | null = useCallback(
    (options?: { takesFocusFrom?: Element | null }): (() => void) | null => {
      const element: HTMLElement | null = document.getElementById(
        SCHEDULE_ON_CALL_HOURS_PLACE,
      );

      if (!element) {
        return null;
      }

      const stopBringingIntoView: () => void = bringPageAnchorIntoView(element);
      const unmark: () => void = markPageAnchorLanded(element, {
        takesFocusFrom: options?.takesFocusFrom,
      });

      return (): void => {
        stopBringingIntoView();
        unmark();
      };
    },
    [],
  );

  /*
   * Opened at the On-Call Hours card (#on-call-hours) - from the Layers
   * page's suggestion to cover only the layers' active hours: brought into
   * view once it is drawn, which is once the layers are read.
   */
  useEffect(() => {
    if (!hasLayers || getPageAnchor() !== SCHEDULE_ON_CALL_HOURS_PLACE) {
      return undefined;
    }

    const stop: (() => void) | null = showOnCallHoursSwitch();

    return (): void => {
      stop?.();
    };
  }, [hasLayers]);

  return (
    <Fragment>
      {/* OnCallDutySchedule View  */}
      <CardModelDetail<OnCallDutySchedule>
        name="On-Call Schedule > On-Call Schedule Details"
        /*
         * The model is named for its table (On-Call Policy Schedule), which
         * made this "Edit On-Call Policy Schedule" on a page every menu calls
         * an On-Call Schedule.
         */
        editButtonText={SCHEDULE_EDIT_BUTTON_TEXT}
        editModalTitle={SCHEDULE_EDIT_BUTTON_TEXT}
        cardProps={{
          title: "On-Call Schedule Details",
        }}
        isEditable={true}
        formFields={[
          {
            field: {
              name: true,
            },
            title: "Name",
            fieldType: FormFieldSchemaType.Text,
            required: true,
            placeholder: "e.g., Platform primary",
            hideColumnDescription: true,
            validation: {
              minLength: 2,
            },
            // Another schedule's name, said under the field (#9742).
            ownsServerError: isNameTakenRefusal,
          },
          {
            field: {
              description: true,
            },
            title: "Description",
            fieldType: FormFieldSchemaType.LongText,
            required: false,
            placeholder: "Description",
            hideColumnDescription: true,
          },
          getLabelsFormField<OnCallDutySchedule>(),
        ]}
        modelDetailProps={{
          showDetailsInNumberOfColumns: 2,
          modelType: OnCallDutySchedule,
          id: "model-detail-monitors",
          selectMoreFields: {
            timezone: true,
          },
          onItemLoaded: (item: OnCallDutySchedule): void => {
            if (!onCallSchedule) {
              setOnCallSchedule(item);
            }
          },
          fields: [
            {
              field: {
                _id: true,
              },
              title: "On-Call Schedule ID",
              fieldType: FieldType.ObjectID,
            },
            {
              field: {
                name: true,
              },
              title: "Name",
            },
            {
              field: {
                labels: {
                  name: true,
                  color: true,
                },
              },
              title: "Labels",
              fieldType: FieldType.Element,
              getElement: (item: OnCallDutySchedule): ReactElement => {
                return <LabelsElement labels={item["labels"] || []} />;
              },
            },
            {
              field: {
                description: true,
              },
              title: "Description",
            },
          ],
          modelId: modelId,
        }}
      />

      <FinalPreview
        onCallDutyPolicyScheduleId={modelId}
        projectId={ProjectUtil.getCurrentProjectId() as ObjectID}
        onLayersLoaded={(count: number): void => {
          setLayerCount(count);
        }}
        coversOnlyActiveHours={coversOnlyActiveHours}
        onShowOnCallHoursSwitch={(): void => {
          showOnCallHoursSwitch({ takesFocusFrom: document.activeElement });
        }}
        onPersonColorsChange={setPersonColors}
      />

      {/*
       * "Used by" (#6813): the on-call policies that page this schedule,
       * and their escalation rules that do - or, when none does, that
       * nobody on it is paged yet and where to add it.
       */}
      <UsedByCard
        recordKind={UsedByRecordKind.OnCallSchedule}
        recordId={modelId}
      />

      {hasLayers ? (
        <Fragment>
          {/*
           * The Slack user groups and Microsoft Teams tags that hold whoever
           * is on call here: beside the roster they mirror.
           */}
          <PersonColorScope colors={personColors}>
            <ScheduleUserGroupsCard
              scheduleId={modelId}
              scheduleName={onCallSchedule?.name?.toString() || ""}
            />
          </PersonColorScope>

          <ScheduleSubscribeCard
            scheduleId={modelId}
            scheduleTimezone={
              onCallSchedule
                ? onCallSchedule.timezone?.toString() || null
                : undefined
            }
          />

          {/*
           * When somebody is meant to be on call (#12654): around the
           * clock, or only during the layers' active hours, with nobody
           * meant to be on call - and no gap - outside them. Saved when
           * flipped.
           */}
          <ModelSwitchCard<OnCallDutySchedule>
            modelType={OnCallDutySchedule}
            modelId={modelId}
            column={SCHEDULE_ON_CALL_HOURS_COLUMN}
            cardTitle={ScheduleOnCallHoursCopy.cardTitle}
            cardDescription={ScheduleOnCallHoursCopy.cardDescription}
            title={ScheduleOnCallHoursCopy.switchTitle}
            getDescription={(isOn: boolean): string => {
              return isOn
                ? ScheduleOnCallHoursCopy.switchOnDescription
                : ScheduleOnCallHoursCopy.switchOffDescription;
            }}
            onChange={(isOn: boolean): void => {
              setCoversOnlyActiveHours(isOn);
            }}
            dataTestId={SCHEDULE_ON_CALL_HOURS_TEST_ID}
            cardId={SCHEDULE_ON_CALL_HOURS_PLACE}
          />
        </Fragment>
      ) : (
        <></>
      )}
    </Fragment>
  );
};

export default OnCallDutyScheduleView;
