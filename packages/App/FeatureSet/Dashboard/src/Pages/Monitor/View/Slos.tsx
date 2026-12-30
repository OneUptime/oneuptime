import DisabledWarning from "../../../Components/Monitor/DisabledWarning";
import PageComponentProps from "../../PageComponentProps";
import {
  getSloTableColumns,
  getSloViewRoute,
  SLO_TABLE_SELECT_MORE_FIELDS,
} from "../../Slo/Slos";
import useSloBulkActions, {
  SLO_OWNER_RESOURCE_ID_FIELD,
  SloBulkActionsResult,
} from "../../../Components/Slo/useSloBulkActions";
import OwnersCell from "../../../Components/ResourceOwners/OwnersCell";
import useResourceOwners from "../../../Components/ResourceOwners/useResourceOwners";
import ServiceLevelObjectiveOwnerTeam from "Common/Models/DatabaseModels/ServiceLevelObjectiveOwnerTeam";
import ServiceLevelObjectiveOwnerUser from "Common/Models/DatabaseModels/ServiceLevelObjectiveOwnerUser";
import LabelsElement from "Common/UI/Components/Label/Labels";
import Route from "Common/Types/API/Route";
import ObjectID from "Common/Types/ObjectID";
import Includes from "Common/Types/BaseDatabase/Includes";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import SloStatus from "Common/Types/ServiceLevelObjective/SloStatus";
import ServiceLevelObjective from "Common/Models/DatabaseModels/ServiceLevelObjective";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import FieldType from "Common/UI/Components/Types/FieldType";
import DropdownUtil from "Common/UI/Utils/Dropdown";
import Navigation from "Common/UI/Utils/Navigation";
import ProjectUtil from "Common/UI/Utils/Project";
import React, { Fragment, FunctionComponent, ReactElement } from "react";
import {
  getSloFormFields,
  SLO_CREATE_INITIAL_VALUES,
} from "../../Slo/SloFormFields";
// Draws the service hours in the create form.
import "../../../Components/ServiceHours/ServiceHoursPicker";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import SliType from "Common/Types/ServiceLevelObjective/SliType";
import { ModalType } from "Common/UI/Components/ModelTable/BaseModelTable";
import { ModelField } from "Common/UI/Components/Forms/ModelForm";

/*
 * The create form a monitor's SLOs page opens (#9124): the SLOs page's
 * Objective step - name, target, and the folded Advanced section - on one
 * page. What the SLO measures is this monitor's uptime, so that step is not
 * asked: an SLO of requests or of a metric would not be this monitor's.
 * Built where it is drawn, as the target's help is written in the reader's
 * language of the moment.
 */
export const getMonitorSloCreateFormFields: () => Array<
  ModelField<ServiceLevelObjective>
> = (): Array<ModelField<ServiceLevelObjective>> => {
  return getSloFormFields()
    .filter((field: ModelField<ServiceLevelObjective>): boolean => {
      return field.stepId === "objective";
    })
    .map(
      (
        field: ModelField<ServiceLevelObjective>,
      ): ModelField<ServiceLevelObjective> => {
        return { ...field, stepId: undefined };
      },
    );
};

/*
 * What is created from a monitor keeps the monitor: the new SLO measures its
 * uptime, with this monitor attached, so it is on this page once saved.
 */
export const measureMonitorUptime: (
  item: ServiceLevelObjective,
  monitorId: ObjectID,
) => ServiceLevelObjective = (
  item: ServiceLevelObjective,
  monitorId: ObjectID,
): ServiceLevelObjective => {
  const monitor: Monitor = new Monitor();
  monitor._id = monitorId.toString();

  item.sliType = SliType.MonitorUptime;
  item.monitors = [monitor];

  return item;
};

/**
 * The SLOs that measure this monitor.
 *
 * An SRE looking at a monitor that has been flapping needs to know which
 * reliability targets that flapping is spending — and, conversely, before
 * pausing or reconfiguring a monitor, which objectives depend on it. The
 * relationship was previously only navigable from the SLO side.
 *
 * The columns come from the SLOs list so the two surfaces cannot drift
 * apart in what they call at-risk.
 */
const MonitorSlos: FunctionComponent<PageComponentProps> = (): ReactElement => {
  const modelId: ObjectID = Navigation.getLastParamAsObjectID(1);

  /*
   * Same bulk label / owner actions as the SLOs page. Reaching several SLOs
   * at once is if anything more useful here: "everything this flapping
   * monitor measures" is exactly the set an SRE wants to re-label or hand to
   * an owner, and it is already the set this table has selected.
   */
  const { bulkActions, rowActions, modals }: SloBulkActionsResult =
    useSloBulkActions();

  const { getOwnersForResource, isLoadingOwners, onResourcesFetched } =
    useResourceOwners<ServiceLevelObjective>({
      ownerUserModelType: ServiceLevelObjectiveOwnerUser,
      ownerTeamModelType: ServiceLevelObjectiveOwnerTeam,
      resourceIdField: SLO_OWNER_RESOURCE_ID_FIELD,
    });

  return (
    <Fragment>
      <DisabledWarning monitorId={modelId} />
      <ModelTable<ServiceLevelObjective>
        modelType={ServiceLevelObjective}
        // Enable or Disable in each row's ⋯ menu: the one that changes the row.
        actionButtons={[...rowActions]}
        id="monitor-slos-table"
        userPreferencesKey="monitor-slos-table"
        name="Monitor > SLOs"
        isDeleteable={false}
        isEditable={false}
        /*
         * Create here measures this monitor's uptime: the SLOs page's
         * Objective step alone (name, target, and the folded Advanced
         * section), and the new SLO measures this monitor from the start.
         * Its own page opens next, as from the SLOs page.
         */
        isCreateable={true}
        formFields={getMonitorSloCreateFormFields()}
        createInitialValues={SLO_CREATE_INITIAL_VALUES}
        onBeforeCreate={(
          item: ServiceLevelObjective,
        ): Promise<ServiceLevelObjective> => {
          return Promise.resolve(measureMonitorUptime(item, modelId));
        }}
        onCreateSuccess={(
          item: ServiceLevelObjective,
          modalType?: ModalType,
        ): Promise<ServiceLevelObjective> => {
          if (modalType === ModalType.Create && item._id) {
            Navigation.navigate(getSloViewRoute(item));
          }

          return Promise.resolve(item);
        }}
        isViewable={true}
        showRefreshButton={true}
        sortBy="name"
        sortOrder={SortOrder.Ascending}
        query={{
          projectId: ProjectUtil.getCurrentProjectId()!,
          monitors: new Includes([modelId]),
          /*
           * Live SLOs only - the same set the SLOs list shows. An archived
           * SLO is not evaluated, so this monitor's downtime is not spending
           * its budget; it stays reachable from the SLOs Archived page.
           */
          isArchived: false,
        }}
        onFetchSuccess={(data: Array<ServiceLevelObjective>) => {
          onResourcesFetched(data);
        }}
        cardProps={{
          title: "Service Level Objectives",
          description:
            "Reliability targets that measure this monitor. Downtime on this monitor spends their error budgets.",
        }}
        noItemsMessage="No SLO measures this monitor yet. Create one to set an uptime target for it, with an error budget its downtime spends."
        filters={[
          {
            field: {
              name: true,
            },
            title: "Name",
            type: FieldType.Text,
          },
          {
            field: {
              sloStatus: true,
            },
            title: "Status",
            type: FieldType.Dropdown,
            filterDropdownOptions:
              DropdownUtil.getDropdownOptionsFromEnum(SloStatus),
          },
        ]}
        documentationLink={new Route("/docs/slo/introduction")}
        bulkActions={{
          buttons: [...bulkActions],
        }}
        columns={[
          ...getSloTableColumns(),
          /*
           * Not part of the shared column set, but this table can now
           * re-label SLOs in bulk — without a Labels column the only
           * feedback on "Add Labels" would be the progress modal closing.
           */
          {
            field: {
              labels: {
                name: true,
                color: true,
              },
            },
            title: "Labels",
            type: FieldType.EntityArray,
            hideOnMobile: true,
            getElement: (item: ServiceLevelObjective): ReactElement => {
              return <LabelsElement labels={item["labels"] || []} />;
            },
          },
          {
            field: {
              _id: true,
            },
            title: "Owners",
            type: FieldType.Element,
            hideOnMobile: true,
            getElement: (item: ServiceLevelObjective): ReactElement => {
              return (
                <OwnersCell
                  owners={getOwnersForResource(item)}
                  isLoading={isLoadingOwners}
                />
              );
            },
          },
        ]}
        selectMoreFields={SLO_TABLE_SELECT_MORE_FIELDS}
        onViewPage={(item: ServiceLevelObjective): Promise<Route> => {
          return Promise.resolve(getSloViewRoute(item));
        }}
      />
      {modals}
    </Fragment>
  );
};

export default MonitorSlos;
