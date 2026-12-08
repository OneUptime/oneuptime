import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import Includes from "Common/Types/BaseDatabase/Includes";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import PageComponentProps from "../../PageComponentProps";
import ObjectID from "Common/Types/ObjectID";
import Navigation from "Common/UI/Utils/Navigation";
import ProjectUtil from "Common/UI/Utils/Project";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import {
  DeleteConfirmation,
  ModalTableBulkDefaultActions,
} from "Common/UI/Components/ModelTable/BaseModelTable";
import IncidentAlert from "Common/Models/DatabaseModels/IncidentAlert";
import Alert from "Common/Models/DatabaseModels/Alert";
import AlertSeverity from "Common/Models/DatabaseModels/AlertSeverity";
import AlertState from "Common/Models/DatabaseModels/AlertState";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import FieldType from "Common/UI/Components/Types/FieldType";
import AlertElement from "../../../Components/Alert/Alert";
import MonitorElement from "../../../Components/Monitor/Monitor";
import UserElement from "../../../Components/User/User";
import OneUptimeDate from "Common/Types/Date";
import {
  createIncidentAlertLink,
  fetchAlertLinkOptions,
  lockUnlessAllowed,
} from "../../../Components/IncidentAlert/IncidentAlertLink";
import LinkIncidentAlertModal from "../../../Components/IncidentAlert/LinkIncidentAlertModal";
import Pill from "Common/UI/Components/Pill/Pill";
import { isRecordNameAsWritten } from "Common/Utils/DefaultRecordNames";
import { StateListType } from "Common/Utils/StateOrder";
import { Black } from "Common/Types/BrandColors";
import ActionButtonSchema from "Common/UI/Components/ActionButton/ActionButtonSchema";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import { CardButtonSchema } from "Common/UI/Components/Card/Card";
import IconProp from "Common/Types/Icon/IconProp";
import PermissionGate, {
  ModelAction,
  PermissionGateOptions,
} from "Common/UI/Utils/PermissionGate";
import { usePrivateRecordGate } from "Common/UI/Utils/PrivateRecordScope";
import Route from "Common/Types/API/Route";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";

/*
 * The alerts linked to an incident (IncidentAlert rows). Linking creates a
 * row and unlinking deletes it; the alert itself is never touched.
 */
const IncidentViewAlerts: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  /*
   * On a private record's page, what the reader holds on it: a change of it
   * or of a part of it - a link, a member, a role - is offered only when a
   * team of theirs that owns it may make it (PrivateRecordScope).
   */
  const privateRecordGate: (
    model: BaseModel,
  ) => PermissionGateOptions | undefined = usePrivateRecordGate();
  const modelId: ObjectID = Navigation.getLastParamAsObjectID(1);

  const [showLinkModal, setShowLinkModal] = useState<boolean>(false);
  const [refreshToggle, setRefreshToggle] = useState<boolean>(false);

  /*
   * Relations are only joined one level deep, so an alert's current state,
   * severity and monitor cannot be selected through the link row - they are
   * looked up here by id.
   */
  const [alertStates, setAlertStates] = useState<AlertState[]>([]);
  const [alertSeverities, setAlertSeverities] = useState<AlertSeverity[]>([]);
  const [monitorsById, setMonitorsById] = useState<Record<string, Monitor>>({});

  useEffect(() => {
    const fetchLookups: () => Promise<void> = async (): Promise<void> => {
      const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

      if (!projectId) {
        return;
      }

      const [statesResult, severitiesResult]: [
        ListResult<AlertState> | null,
        ListResult<AlertSeverity> | null,
      ] = await Promise.all([
        ModelAPI.getList<AlertState>({
          modelType: AlertState,
          query: {
            projectId: projectId,
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            _id: true,
            name: true,
            color: true,
            order: true,
          },
          sort: {
            order: SortOrder.Ascending,
          },
        }).catch(() => {
          return null;
        }),
        ModelAPI.getList<AlertSeverity>({
          modelType: AlertSeverity,
          query: {
            projectId: projectId,
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            _id: true,
            name: true,
            color: true,
            order: true,
          },
          sort: {
            order: SortOrder.Ascending,
          },
        }).catch(() => {
          return null;
        }),
      ]);

      if (statesResult) {
        setAlertStates(statesResult.data);
      }
      if (severitiesResult) {
        setAlertSeverities(severitiesResult.data);
      }
    };

    void fetchLookups();
  }, []);

  const getStateById: (
    stateId: ObjectID | string | undefined,
  ) => AlertState | undefined = (
    stateId: ObjectID | string | undefined,
  ): AlertState | undefined => {
    if (!stateId) {
      return undefined;
    }
    const stateIdStr: string = stateId.toString();
    return alertStates.find((state: AlertState) => {
      return state._id?.toString() === stateIdStr;
    });
  };

  const getSeverityById: (
    severityId: ObjectID | string | undefined,
  ) => AlertSeverity | undefined = (
    severityId: ObjectID | string | undefined,
  ): AlertSeverity | undefined => {
    if (!severityId) {
      return undefined;
    }
    const severityIdStr: string = severityId.toString();
    return alertSeverities.find((severity: AlertSeverity) => {
      return severity._id?.toString() === severityIdStr;
    });
  };

  const loadMonitorsForLinks: (links: Array<IncidentAlert>) => void = (
    links: Array<IncidentAlert>,
  ): void => {
    const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

    if (!projectId) {
      return;
    }

    const ids: Array<ObjectID> = [];
    const seen: Set<string> = new Set<string>();

    for (const link of links) {
      const idStr: string = link.alert?.monitorId?.toString() || "";
      if (idStr && !seen.has(idStr)) {
        seen.add(idStr);
        ids.push(new ObjectID(idStr));
      }
    }

    if (ids.length === 0) {
      return;
    }

    ModelAPI.getList<Monitor>({
      modelType: Monitor,
      query: {
        projectId: projectId,
        _id: new Includes(ids),
      },
      limit: ids.length,
      skip: 0,
      select: {
        _id: true,
        name: true,
      },
      sort: {},
    })
      .then((result: ListResult<Monitor>) => {
        const next: Record<string, Monitor> = {};
        for (const monitor of result.data) {
          if (monitor._id) {
            next[monitor._id.toString()] = monitor;
          }
        }
        setMonitorsById(next);
      })
      .catch(() => {
        // Silently ignore if caller lacks monitor read permission.
      });
  };

  const getAlertNumber: (item: IncidentAlert) => string = (
    item: IncidentAlert,
  ): string => {
    if (!item.alert?.alertNumber) {
      return "";
    }

    return item.alert.alertNumberWithPrefix || `#${item.alert.alertNumber}`;
  };

  /*
   * Linking opens a dialog of its own rather than the table's create form:
   * it lists recent alerts by number, since alerts from the same monitor
   * share titles. Being a card button, it is gated here - on creating the
   * link, and on reading alerts, since only an alert the user can see can be
   * linked (and the dialog could not list any).
   */
  const linkAlertButton: CardButtonSchema | null = lockUnlessAllowed(
    PermissionGate.gateCardButton(
      {
        title: "Link Alert",
        buttonStyle: ButtonStyleType.NORMAL,
        icon: IconProp.Link,
        onClick: () => {
          setShowLinkModal(true);
        },
      },
      new IncidentAlert(),
      ModelAction.Create,
      privateRecordGate(new IncidentAlert()),
    ),
    PermissionGate.check(new Alert(), ModelAction.Read),
  );

  return (
    <Fragment>
      <ModelTable<IncidentAlert>
        modelType={IncidentAlert}
        name="Incident Linked Alerts"
        id="incident-linked-alerts-table"
        userPreferencesKey="incident-linked-alerts-table"
        isDeleteable={true}
        isEditable={false}
        isCreateable={false}
        isViewable={false}
        singularName="Alert"
        pluralName="Alerts"
        deleteButtonText="Unlink"
        refreshToggle={refreshToggle.toString()}
        getDeleteConfirmation={async (): Promise<DeleteConfirmation> => {
          return {
            title: "Unlink Alert",
            description:
              "Unlink this alert from the incident? The alert itself is not deleted, and it stays linked to any other incidents.",
            submitButtonText: "Unlink",
          };
        }}
        query={{
          incidentId: modelId,
          projectId: ProjectUtil.getCurrentProjectId()!,
        }}
        bulkActions={{
          buttons: [ModalTableBulkDefaultActions.Delete],
          deleteVerb: "Unlink",
          deleteIcon: IconProp.LinkSlash,
          deleteConfirmationWarning:
            "Only the links are removed: the alerts themselves are not deleted, and they stay linked to any other incidents.",
        }}
        filters={[]}
        cardProps={{
          title: "Linked Alerts",
          description:
            "Alerts linked to this incident. Link the alerts this incident is responding to so the whole response is tracked in one place.",
          buttons: linkAlertButton ? [linkAlertButton] : [],
        }}
        noItemsMessage="No alerts are linked to this incident."
        showRefreshButton={true}
        onFetchSuccess={(data: Array<IncidentAlert>) => {
          loadMonitorsForLinks(data);
        }}
        actionButtons={[
          {
            title: "View Alert",
            /*
             * On the row, View alone, as every list's own View: the row names
             * the record, the card's title its kind (rowButtonTitle).
             */
            rowButtonTitle: "View",
            icon: IconProp.Eye,
            buttonStyleType: ButtonStyleType.OUTLINE,
            onClick: (item: IncidentAlert, onCompleteAction: () => void) => {
              if (item.alert?._id) {
                Navigation.navigate(
                  RouteUtil.populateRouteParams(
                    RouteMap[PageMap.ALERT_VIEW] as Route,
                    { modelId: new ObjectID(item.alert._id.toString()) },
                  ),
                );
              }
              onCompleteAction();
            },
          } as ActionButtonSchema<IncidentAlert>,
        ]}
        columns={[
          {
            field: {
              alert: {
                alertNumber: true,
                alertNumberWithPrefix: true,
              },
            },
            title: "Alert #",
            type: FieldType.Text,
            getElement: (item: IncidentAlert): ReactElement => {
              return <>{getAlertNumber(item) || <TableEmptyValue />}</>;
            },
            getExportValue: (item: IncidentAlert): string => {
              return getAlertNumber(item);
            },
          },
          {
            field: {
              alert: {
                title: true,
                _id: true,
                currentAlertStateId: true,
              },
            },
            title: "Title",
            type: FieldType.Element,
            getElement: (item: IncidentAlert): ReactElement => {
              if (!item.alert) {
                return <TableEmptyValue />;
              }
              return <AlertElement alert={item.alert} />;
            },
            getExportValue: (item: IncidentAlert): string => {
              return item.alert?.title || "";
            },
          },
          {
            field: {
              alert: {
                currentAlertStateId: true,
              },
            },
            title: "Current State",
            type: FieldType.Element,
            getElement: (item: IncidentAlert): ReactElement => {
              const state: AlertState | undefined = getStateById(
                item.alert?.currentAlertStateId,
              );
              if (!state) {
                return <TableEmptyValue />;
              }
              return (
                <Pill
                  isMinimal={true}
                  color={state.color || Black}
                  text={state.name || "Unknown"}
                  isUserContent={isRecordNameAsWritten(
                    StateListType.AlertState,
                    state.name,
                  )}
                />
              );
            },
            getExportValue: (item: IncidentAlert): string => {
              return getStateById(item.alert?.currentAlertStateId)?.name || "";
            },
          },
          {
            field: {
              alert: {
                alertSeverityId: true,
              },
            },
            title: "Severity",
            type: FieldType.Element,
            getElement: (item: IncidentAlert): ReactElement => {
              const severity: AlertSeverity | undefined = getSeverityById(
                item.alert?.alertSeverityId,
              );
              if (!severity) {
                return <TableEmptyValue />;
              }
              return (
                <Pill
                  isMinimal={true}
                  color={severity.color || Black}
                  text={severity.name || "Unknown"}
                  isUserContent={isRecordNameAsWritten(
                    StateListType.AlertSeverity,
                    severity.name,
                  )}
                />
              );
            },
            getExportValue: (item: IncidentAlert): string => {
              return getSeverityById(item.alert?.alertSeverityId)?.name || "";
            },
          },
          {
            field: {
              alert: {
                monitorId: true,
              },
            },
            title: "Monitor",
            type: FieldType.Element,
            getElement: (item: IncidentAlert): ReactElement => {
              const monitorId: string = item.alert?.monitorId?.toString() || "";
              const monitor: Monitor | undefined = monitorId
                ? monitorsById[monitorId]
                : undefined;
              if (!monitor) {
                return <TableEmptyValue />;
              }
              return <MonitorElement monitor={monitor} />;
            },
            getExportValue: (item: IncidentAlert): string => {
              const monitorId: string = item.alert?.monitorId?.toString() || "";
              return (monitorId && monitorsById[monitorId]?.name) || "";
            },
          },
          {
            field: {
              alert: {
                createdAt: true,
              },
            },
            title: "Alert Created",
            type: FieldType.Element,
            getElement: (item: IncidentAlert): ReactElement => {
              if (!item.alert?.createdAt) {
                return <TableEmptyValue />;
              }
              return (
                <>
                  {OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
                    item.alert.createdAt,
                  )}
                </>
              );
            },
            getExportValue: (item: IncidentAlert): string => {
              return item.alert?.createdAt
                ? OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
                    item.alert.createdAt,
                  )
                : "";
            },
          },
          {
            field: {
              createdAt: true,
            },
            title: "Linked At",
            type: FieldType.DateTime,
          },
          {
            field: {
              createdByUser: {
                name: true,
                email: true,
                profilePictureId: true,
              },
            },
            title: "Linked By",
            type: FieldType.Element,
            getElement: (item: IncidentAlert): ReactElement => {
              if (!item.createdByUser) {
                return <TableEmptyValue />;
              }
              return <UserElement user={item.createdByUser} />;
            },
            getExportValue: (item: IncidentAlert): string => {
              return (
                item.createdByUser?.name?.toString() ||
                item.createdByUser?.email?.toString() ||
                ""
              );
            },
          },
        ]}
      />

      {showLinkModal && (
        <LinkIncidentAlertModal
          title="Link Alert"
          description="Select an alert to link to this incident."
          submitButtonText="Link Alert"
          fieldTitle="Alert"
          fieldDescription="Recent alerts are listed with their number. Type to search every alert by title."
          placeholder="Select an alert"
          modelType={Alert}
          loadOptions={fetchAlertLinkOptions}
          onClose={() => {
            setShowLinkModal(false);
          }}
          onSubmit={async (alertId: string): Promise<void> => {
            await createIncidentAlertLink({
              incidentId: modelId,
              alertId: new ObjectID(alertId),
            });

            setShowLinkModal(false);
            setRefreshToggle((previous: boolean): boolean => {
              return !previous;
            });
          }}
        />
      )}
    </Fragment>
  );
};

export default IncidentViewAlerts;
