import { HERO_ICON_BUTTON_CLASS_NAME } from "./MonitorOverviewHeroButton";
import { getMonitorOverviewRoute } from "./MonitorOverviewLinks";
import { getTurnOffMonitoringConfirmation } from "../MonitoringCard";
import { MONITORING_SWITCH_COLUMN } from "../MonitoringSwitchCopy";
import {
  CreatedRecordKind,
  CreateFromRecordKind,
  getCreateFromRecordQuery,
} from "../../CreateFromRecord/CreateFromRecord";
import PageMap from "../../../Utils/PageMap";
import { RouteUtil } from "../../../Utils/RouteMap";
import Incident from "Common/Models/DatabaseModels/Incident";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import ErrorLine from "Common/UI/Components/ErrorMessage/ErrorLine";
import Icon from "Common/UI/Components/Icon/Icon";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import { announceModelSwitchSaved } from "Common/UI/Components/ModelSwitch/ModelSwitchEvents";
import { ModelSwitchConfirmation } from "Common/UI/Components/ModelSwitch/ModelSwitchRow";
import MoreMenu from "Common/UI/Components/MoreMenu/MoreMenu";
import MoreMenuItem from "Common/UI/Components/MoreMenu/MoreMenuItem";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import PermissionGate, {
  ModelAction,
  PermissionGateResult,
} from "Common/UI/Utils/PermissionGate";
import Toast from "Common/UI/Utils/Toast";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { MonitorOverviewMoreActionKey } from "Common/Utils/Monitor/MonitorOverviewPresentationUtil";
import React, {
  FunctionComponent,
  MutableRefObject,
  ReactElement,
  useMemo,
  useRef,
  useState,
} from "react";

/*
 * The hero's More actions (⋯) menu on an automated monitor, beside Refresh.
 *
 * Offers the operational actions an operator reaches for during triage without
 * leaving the hero: pausing or resuming monitoring (through the same column
 * write, confirmation, and switch event as MonitoringCard), declaring an
 * incident pre-filled with this monitor (CreateFromRecord), and jumping to
 * Criteria settings.
 */

export const MONITOR_QUICK_ACTIONS_MENU_TEST_ID: string =
  "monitor-overview-more-actions";
export const MONITOR_PAUSE_ACTION_TEST_ID: string =
  "monitor-overview-pause-monitoring";
export const MONITOR_RESUME_ACTION_TEST_ID: string =
  "monitor-overview-resume-monitoring";
export const MONITOR_DECLARE_INCIDENT_ACTION_TEST_ID: string =
  "monitor-overview-declare-incident";
export const MONITOR_EDIT_CRITERIA_ACTION_TEST_ID: string =
  "monitor-overview-edit-criteria";
export const MONITOR_QUICK_ACTIONS_ANNOUNCEMENT_TEST_ID: string =
  "monitor-overview-quick-actions-announcement";

export interface ComponentProps {
  monitorId: ObjectID;
  moreActions: Array<MonitorOverviewMoreActionKey>;
  onMonitoringChanged?: (() => void) | undefined;
}

const MonitorQuickActionsMenu: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [showPauseConfirm, setShowPauseConfirm] = useState<boolean>(false);
  const [isSavingMonitoring, setIsSavingMonitoring] = useState<boolean>(false);
  const [saveError, setSaveError] = useState<string>("");
  const [announcement, setAnnouncement] = useState<string>("");

  const isSavingRef: MutableRefObject<boolean> = useRef<boolean>(false);

  const monitorIdString: string = props.monitorId.toString();

  const monitor: Monitor = useMemo((): Monitor => {
    return new Monitor();
  }, []);

  const incident: Incident = useMemo((): Incident => {
    return new Incident();
  }, []);

  const monitoringGate: PermissionGateResult = PermissionGate.checkColumnUpdate(
    monitor,
    MONITORING_SWITCH_COLUMN,
  );

  const incidentGate: PermissionGateResult = PermissionGate.check(
    incident,
    ModelAction.Create,
  );

  const pauseConfirmation: ModelSwitchConfirmation | undefined =
    getTurnOffMonitoringConfirmation(false);

  const closePauseConfirm: () => void = (): void => {
    if (isSavingRef.current) {
      return;
    }

    setShowPauseConfirm(false);
    setSaveError("");
  };

  const pauseMonitoring: () => void = (): void => {
    if (isSavingRef.current || !monitoringGate.isAllowed) {
      return;
    }

    isSavingRef.current = true;
    setIsSavingMonitoring(true);
    setSaveError("");
    setAnnouncement("");

    const targetMonitorId: ObjectID = new ObjectID(monitorIdString);

    const save: () => Promise<void> = async (): Promise<void> => {
      try {
        await ModelAPI.updateById<Monitor>({
          modelType: Monitor,
          id: targetMonitorId,
          data: {
            [MONITORING_SWITCH_COLUMN]: true,
          },
        });

        announceModelSwitchSaved({
          modelType: Monitor,
          modelId: targetMonitorId,
          column: MONITORING_SWITCH_COLUMN,
          value: true,
        });

        const message: string =
          translator.translateText("Monitoring paused.") ||
          "Monitoring paused.";

        isSavingRef.current = false;
        setIsSavingMonitoring(false);
        setShowPauseConfirm(false);
        setAnnouncement(message);
        Toast.success(message);
        props.onMonitoringChanged?.();
      } catch (err) {
        isSavingRef.current = false;
        setIsSavingMonitoring(false);
        setSaveError(API.getFriendlyMessage(err));
      }
    };

    void save();
  };

  const resumeMonitoring: () => void = (): void => {
    if (isSavingRef.current || !monitoringGate.isAllowed) {
      return;
    }

    isSavingRef.current = true;
    setIsSavingMonitoring(true);
    setAnnouncement("");

    const targetMonitorId: ObjectID = new ObjectID(monitorIdString);

    const save: () => Promise<void> = async (): Promise<void> => {
      try {
        await ModelAPI.updateById<Monitor>({
          modelType: Monitor,
          id: targetMonitorId,
          data: {
            [MONITORING_SWITCH_COLUMN]: false,
          },
        });

        announceModelSwitchSaved({
          modelType: Monitor,
          modelId: targetMonitorId,
          column: MONITORING_SWITCH_COLUMN,
          value: false,
        });

        const message: string =
          translator.translateText("Monitoring resumed.") ||
          "Monitoring resumed.";

        isSavingRef.current = false;
        setIsSavingMonitoring(false);
        setAnnouncement(message);
        Toast.success(message);
        props.onMonitoringChanged?.();
      } catch (err) {
        isSavingRef.current = false;
        setIsSavingMonitoring(false);
        Toast.error(
          translator.translateText("Could not resume monitoring") ||
            "Could not resume monitoring",
          {
            description: <ErrorLine message={API.getFriendlyMessage(err)} />,
          },
        );
      }
    };

    void save();
  };

  const menuItems: Array<ReactElement> = [];

  if (
    props.moreActions.includes("pauseMonitoring") &&
    (monitoringGate.isAllowed || monitoringGate.disabledReason)
  ) {
    menuItems.push(
      <MoreMenuItem
        key="pause-monitoring"
        icon={IconProp.Pause}
        text="Pause Monitoring"
        isDisabled={!monitoringGate.isAllowed || isSavingMonitoring}
        tooltip={
          monitoringGate.isAllowed ? undefined : monitoringGate.disabledReason
        }
        isTooltipTranslated={true}
        dataTestId={MONITOR_PAUSE_ACTION_TEST_ID}
        onClick={() => {
          setSaveError("");
          setShowPauseConfirm(true);
        }}
      />,
    );
  }

  if (
    props.moreActions.includes("resumeMonitoring") &&
    (monitoringGate.isAllowed || monitoringGate.disabledReason)
  ) {
    menuItems.push(
      <MoreMenuItem
        key="resume-monitoring"
        icon={IconProp.Play}
        text="Resume Monitoring"
        isDisabled={!monitoringGate.isAllowed || isSavingMonitoring}
        tooltip={
          monitoringGate.isAllowed ? undefined : monitoringGate.disabledReason
        }
        isTooltipTranslated={true}
        dataTestId={MONITOR_RESUME_ACTION_TEST_ID}
        onClick={resumeMonitoring}
      />,
    );
  }

  if (
    props.moreActions.includes("declareIncident") &&
    (incidentGate.isAllowed || incidentGate.disabledReason)
  ) {
    menuItems.push(
      <MoreMenuItem
        key="declare-incident"
        icon={IconProp.Alert}
        text="Declare Incident"
        isDisabled={!incidentGate.isAllowed}
        tooltip={
          incidentGate.isAllowed ? undefined : incidentGate.disabledReason
        }
        isTooltipTranslated={true}
        dataTestId={MONITOR_DECLARE_INCIDENT_ACTION_TEST_ID}
        onClick={() => {
          Navigation.navigate(
            RouteUtil.getPageRoute(PageMap.INCIDENT_CREATE, {
              query: getCreateFromRecordQuery(CreatedRecordKind.Incident, {
                kind: CreateFromRecordKind.Monitor,
                id: new ObjectID(monitorIdString),
              }),
            }),
          );
        }}
      />,
    );
  }

  if (props.moreActions.includes("editCriteria")) {
    menuItems.push(
      <MoreMenuItem
        key="edit-criteria"
        icon={IconProp.Criteria}
        text="Edit Criteria"
        dataTestId={MONITOR_EDIT_CRITERIA_ACTION_TEST_ID}
        onClick={() => {
          Navigation.navigate(
            getMonitorOverviewRoute({
              key: "criteria",
              monitorId: new ObjectID(monitorIdString),
            }),
          );
        }}
      />,
    );
  }

  if (menuItems.length === 0) {
    return <></>;
  }

  return (
    <>
      <MoreMenu
        text="More actions"
        dataTestId={MONITOR_QUICK_ACTIONS_MENU_TEST_ID}
        elementToBeShownInsteadOfButton={
          <Icon icon={IconProp.EllipsisHorizontal} className="h-4 w-4" />
        }
        triggerClassName={`${HERO_ICON_BUTTON_CLASS_NAME} cursor-pointer`}
      >
        {menuItems}
      </MoreMenu>

      {showPauseConfirm && pauseConfirmation ? (
        <ConfirmModal
          title={pauseConfirmation.title}
          description={pauseConfirmation.description}
          submitButtonText={pauseConfirmation.submitButtonText}
          submitButtonType={pauseConfirmation.submitButtonType}
          onSubmit={pauseMonitoring}
          onClose={closePauseConfirm}
          isLoading={isSavingMonitoring}
          error={saveError || undefined}
        />
      ) : (
        <></>
      )}

      <span
        role="status"
        className="sr-only"
        data-testid={MONITOR_QUICK_ACTIONS_ANNOUNCEMENT_TEST_ID}
      >
        {announcement}
      </span>
    </>
  );
};

export default MonitorQuickActionsMenu;
