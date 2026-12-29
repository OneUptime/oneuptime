import PageComponentProps from "../../PageComponentProps";
import MonitorsTable from "../../../Components/Monitor/MonitorTable";
import AddMonitorsToSiteModal from "../../../Components/NetworkSite/AddMonitorsToSiteModal";
import {
  ADD_SITE_MONITORS_ACTION,
  CREATE_SITE_MONITOR_ACTION,
  REMOVE_FROM_SITE_ACTION,
  REMOVE_FROM_SITE_DESCRIPTION,
  SITE_MONITORS_DESCRIPTION,
  SITE_MONITORS_EMPTY,
  SITE_MONITORS_TITLE,
  getCreateMonitorAtSiteRoute,
} from "../../../Components/NetworkSite/SiteMonitors";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import Query from "Common/Types/BaseDatabase/Query";
import { ErrorFunction, VoidFunction } from "Common/Types/FunctionTypes";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import {
  RowActionConfirmation,
  RowActionContext,
} from "Common/UI/Components/ActionButton/ActionButtonSchema";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import { CardButtonSchema } from "Common/UI/Components/Card/Card";
import { TableEmptyStateAction } from "Common/UI/Components/Table/TableEmptyState";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import PermissionGate, {
  ModelAction,
  PermissionGateResult,
} from "Common/UI/Utils/PermissionGate";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useMemo,
  useState,
} from "react";

/*
 * The monitors at this site (#22009): the Monitors list, of this site alone.
 * One that is added or removed here is only moved, never deleted, and the
 * site's health is worked out again with it.
 */
const NetworkSiteMonitors: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();
  // One object for as long as the page is open: the table reads again on another.
  const modelId: ObjectID = useMemo((): ObjectID => {
    return Navigation.getLastParamAsObjectID(1);
  }, []);
  const monitorsAtSite: Query<Monitor> = useMemo((): Query<Monitor> => {
    return { siteId: modelId, isArchived: false };
  }, [modelId]);

  const [refreshToggle, setRefreshToggle] = useState<string>("");
  const [isAddingMonitors, setIsAddingMonitors] = useState<boolean>(false);

  const moveGate: PermissionGateResult = PermissionGate.checkColumnUpdate(
    new Monitor(),
    "siteId",
  );

  const removeMonitor: (
    monitor: Monitor,
    onCompleteAction: VoidFunction,
    onError: ErrorFunction,
    context?: RowActionContext | undefined,
  ) => Promise<void> = async (
    monitor: Monitor,
    onCompleteAction: VoidFunction,
    onError: ErrorFunction,
    context?: RowActionContext | undefined,
  ): Promise<void> => {
    try {
      await ModelAPI.updateById<Monitor>({
        modelType: Monitor,
        id: new ObjectID(monitor._id!.toString()),
        data: { siteId: null } as JSONObject,
      });
      onCompleteAction();
      context?.refresh();
    } catch (err) {
      onError(err as Error);
    }
  };

  const addButton: CardButtonSchema | null = PermissionGate.gateCardButton(
    {
      title: ADD_SITE_MONITORS_ACTION,
      buttonStyle: ButtonStyleType.NORMAL,
      icon: IconProp.Link,
      onClick: (): void => {
        setIsAddingMonitors(true);
      },
    },
    new Monitor(),
    ModelAction.Update,
  );

  const createButton: CardButtonSchema | null = PermissionGate.gateCardButton(
    {
      title: CREATE_SITE_MONITOR_ACTION,
      buttonStyle: ButtonStyleType.PRIMARY,
      icon: IconProp.Add,
      onClick: (): void => {
        Navigation.navigate(getCreateMonitorAtSiteRoute(modelId));
      },
    },
    new Monitor(),
    ModelAction.Create,
  );

  const cardButtons: Array<CardButtonSchema> = [
    ...(addButton ? [addButton] : []),
    ...(createButton ? [createButton] : []),
  ];

  /*
   * At a site with none yet, both ways to its first one. The monitors there
   * are come first: a store's server is mostly watched already, and creating
   * it here would watch it twice.
   */
  const waysToTheFirst: Array<TableEmptyStateAction> = cardButtons
    .filter((button: CardButtonSchema): boolean => {
      return !button.disabled;
    })
    .map((button: CardButtonSchema): TableEmptyStateAction => {
      return {
        title: button.title,
        icon: button.icon,
        onClick: button.onClick,
      };
    });

  return (
    <Fragment>
      <MonitorsTable
        query={monitorsAtSite}
        refreshToggle={refreshToggle}
        disableCreate={true}
        isDeleteable={false}
        title={SITE_MONITORS_TITLE}
        description={SITE_MONITORS_DESCRIPTION}
        noItemsMessage={SITE_MONITORS_EMPTY}
        emptyState={{ hideCreateButton: true, actions: waysToTheFirst }}
        cardButtons={cardButtons}
        actionButtons={[
          {
            title: REMOVE_FROM_SITE_ACTION,
            buttonStyleType: ButtonStyleType.DANGER_OUTLINE,
            icon: IconProp.Close,
            disabled: !moveGate.isAllowed,
            tooltip: moveGate.disabledReason,
            getConfirmation: (monitor: Monitor): RowActionConfirmation => {
              return {
                title: REMOVE_FROM_SITE_ACTION,
                description: translator.translateTemplate(
                  REMOVE_FROM_SITE_DESCRIPTION,
                  { monitorName: monitor.name || "" },
                ),
                submitButtonText: REMOVE_FROM_SITE_ACTION,
                submitButtonType: ButtonStyleType.DANGER,
              };
            },
            onClick: removeMonitor,
          },
        ]}
      />

      {isAddingMonitors ? (
        <AddMonitorsToSiteModal
          siteId={modelId}
          onAdded={(): void => {
            setRefreshToggle(String(Date.now()));
          }}
          onClose={(): void => {
            setIsAddingMonitors(false);
          }}
        />
      ) : (
        <></>
      )}
    </Fragment>
  );
};

export default NetworkSiteMonitors;
