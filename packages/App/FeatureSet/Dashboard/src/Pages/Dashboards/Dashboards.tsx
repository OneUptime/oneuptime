import LabelsElement from "Common/UI/Components/Label/Labels";
import PageComponentProps from "../PageComponentProps";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import useBulkLabelActions from "Common/UI/Components/BulkUpdate/BulkLabelActions";
import useBulkOwnerActions from "Common/UI/Components/BulkUpdate/BulkOwnerActions";
import useBulkArchiveActions from "Common/UI/Components/BulkUpdate/BulkArchiveActions";
import {
  DASHBOARD_ARCHIVE_COPY,
  ARCHIVE_INSTEAD_OF_DELETE,
} from "../../Components/Archive/ResourceArchiveCopy";
import FieldType from "Common/UI/Components/Types/FieldType";
import Navigation from "Common/UI/Utils/Navigation";
import Dashboard from "Common/Models/DatabaseModels/Dashboard";
import DashboardOwnerTeam from "Common/Models/DatabaseModels/DashboardOwnerTeam";
import DashboardOwnerUser from "Common/Models/DatabaseModels/DashboardOwnerUser";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useState,
} from "react";
import DashboardElement from "../../Components/Dashboard/DashboardElement";
import CreateDashboardModal from "../../Components/Dashboard/CreateDashboardModal";
import DuplicateModelModal from "Common/UI/Components/DuplicateModel/DuplicateModelModal";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import Route from "Common/Types/API/Route";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import PageMap from "../../Utils/PageMap";
import { getDashboardViewRoute } from "../../Components/Dashboard/DashboardCreateForm";
import OwnersCell from "../../Components/ResourceOwners/OwnersCell";
import useResourceOwners from "../../Components/ResourceOwners/useResourceOwners";
import ObjectID from "Common/Types/ObjectID";
import CreateFormAddress from "Common/UI/Utils/CreateFormAddress";
import useProductFirstRun, {
  ProductFirstRun,
} from "../../Components/ProductOnboarding/UseProductFirstRun";
import ProductShowcase from "../../Components/ProductOnboarding/ProductShowcase";
import { ProductKey } from "../../Components/ProductOnboarding/ProductOnboarding";
import ImportDashboardModal from "../../Components/ObservabilityImport/ImportDashboardModal";
import PermissionGate, { ModelAction } from "Common/UI/Utils/PermissionGate";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import { CardButtonSchema } from "Common/UI/Components/Card/Card";
import IconProp from "Common/Types/Icon/IconProp";
import ActionButtonSchema, {
  ActionButtonPlacement,
} from "Common/UI/Components/ActionButton/ActionButtonSchema";
import { VoidFunction } from "Common/Types/FunctionTypes";
import {
  getDashboardFullScreenRoute,
  openAddressInNewTab,
} from "../../Components/Dashboard/Utils/DashboardFullScreenAddress";

/*
 * Open in New Tab (issue #10409), in each row's ⋯ menu: the dashboard alone,
 * full screen, in a tab of its own - for a second screen, or to keep it
 * beside the rest of OneUptime. Whoever can see the row can open it: the
 * dashboard's page reads it as it reads it here.
 */
export const DASHBOARD_OPEN_IN_NEW_TAB_ROW_ACTION: ActionButtonSchema<Dashboard> =
  {
    title: "Open in New Tab",
    icon: IconProp.ExternalLink,
    buttonStyleType: ButtonStyleType.OUTLINE,
    // The row's one button stays View; this is first in its ⋯ menu.
    placement: ActionButtonPlacement.MoreMenu,
    onClick: (item: Dashboard, onCompleteAction: VoidFunction): void => {
      if (item._id) {
        openAddressInNewTab(
          getDashboardFullScreenRoute(
            new ObjectID(item._id.toString()),
          ).toString(),
        );
      }

      onCompleteAction();
    },
  };

/*
 * Create Dashboard opens Create a dashboard (Components/Dashboard/
 * CreateDashboardModal): how to start - from scratch, or from a template
 * picked the way Create a workflow picks one - then a name, filled in from
 * the template. Create opens the new dashboard.
 */
const Dashboards: FunctionComponent<PageComponentProps> = (): ReactElement => {
  // Until the first one, the page explains the product under the empty table.
  const firstRun: ProductFirstRun = useProductFirstRun<Dashboard>({
    modelType: Dashboard,
    query: { isArchived: false },
  });
  const [showCreateModal, setShowCreateModal] = useState<boolean>(false);
  const [showImportModal, setShowImportModal] = useState<boolean>(false);
  const [dashboardToDuplicate, setDashboardToDuplicate] =
    useState<Dashboard | null>(null);

  /*
   * Import from Grafana or Datadog (issue #7697), in the list's ⋯ beside
   * Import JSON: offered to whoever may create a dashboard, as Create is.
   */
  const importButton: CardButtonSchema | null = PermissionGate.gateCardButton(
    {
      title: "Import from Grafana or Datadog",
      buttonStyle: ButtonStyleType.OUTLINE,
      icon: IconProp.Upload,
      onClick: () => {
        setShowImportModal(true);
      },
    },
    new Dashboard(),
    ModelAction.Create,
  );

  const { bulkActions: labelBulkActions, modals: labelBulkActionModals } =
    useBulkLabelActions<Dashboard>({ modelType: Dashboard });

  const { bulkActions: ownerBulkActions, modals: ownerBulkActionModals } =
    useBulkOwnerActions<Dashboard>({
      ownerUserModelType: DashboardOwnerUser,
      ownerTeamModelType: DashboardOwnerTeam,
      resourceIdField: "dashboardId",
    });

  // Archived dashboards leave this list; they are on the Archived page.
  const { archiveBulkActions, archiveRowActions } =
    useBulkArchiveActions<Dashboard>({
      modelType: Dashboard,
      singularName: DASHBOARD_ARCHIVE_COPY.singularName,
      pluralName: DASHBOARD_ARCHIVE_COPY.pluralName,
      archiveConfirmMessage: DASHBOARD_ARCHIVE_COPY.bulkArchiveConfirmMessage,
      unarchiveConfirmMessage:
        DASHBOARD_ARCHIVE_COPY.bulkUnarchiveConfirmMessage,
    });

  const {
    getOwnersForResource,
    isLoadingOwners,
    onResourcesFetched,
    filterBar,
    emptyState: facetEmptyState,
    mergeFiltersIntoQuery,
    facetSaveState,
    restoreFacetState,
  } = useResourceOwners<Dashboard>({
    persistKey: "all-dashboards-table",
    ownerUserModelType: DashboardOwnerUser,
    ownerTeamModelType: DashboardOwnerTeam,
    resourceIdField: "dashboardId",
    showLabelsFacet: true,
  });

  return (
    <Fragment>
      {showCreateModal ? (
        <CreateDashboardModal
          onClose={() => {
            setShowCreateModal(false);
            // Opened by ?create=1: Back to the list never opens it again.
            CreateFormAddress.clear();
          }}
          onCreated={(dashboard: Dashboard) => {
            setShowCreateModal(false);
            CreateFormAddress.clear();

            /*
             * The new dashboard opens: what the template built, or a blank
             * canvas with its Add Widget button - rather than leaving the
             * user on this list to find the new row.
             */
            if (dashboard._id) {
              Navigation.navigate(
                getDashboardViewRoute(new ObjectID(dashboard._id.toString())),
              );
            }
          }}
        />
      ) : (
        <></>
      )}

      {showImportModal ? (
        <ImportDashboardModal
          onClose={() => {
            setShowImportModal(false);
          }}
          onCreated={(dashboard: Dashboard) => {
            setShowImportModal(false);

            // The imported dashboard opens, as a created one does.
            if (dashboard._id) {
              Navigation.navigate(
                getDashboardViewRoute(new ObjectID(dashboard._id.toString())),
              );
            }
          }}
        />
      ) : (
        <></>
      )}

      <ModelTable<Dashboard>
        modelType={Dashboard}
        refreshToggle={firstRun.refreshToken}
        /*
         * In each row's ⋯ menu: Open in New Tab, full screen, then Archive,
         * as in Bulk Actions.
         */
        actionButtons={[
          DASHBOARD_OPEN_IN_NEW_TAB_ROW_ACTION,
          ...archiveRowActions,
        ]}
        enableJsonImportExport={true}
        id="dashboard-table"
        userPreferencesKey="dashboards-table"
        topContent={firstRun.getTopContent(filterBar)}
        emptyState={firstRun.getEmptyState(facetEmptyState)}
        currentFacetState={facetSaveState}
        onFacetStateRestored={restoreFacetState}
        query={mergeFiltersIntoQuery({ isArchived: false })}
        onFetchSuccess={(data: Array<Dashboard>) => {
          onResourcesFetched(data);
        }}
        isDeleteable={true}
        deleteConfirmationWarning={ARCHIVE_INSTEAD_OF_DELETE}
        isEditable={false}
        isCreateable={true}
        showDuplicateButton={true}
        onDuplicate={(item: Dashboard) => {
          setDashboardToDuplicate(item);
        }}
        /*
         * Search's Create Dashboard opens this list with ?create=1, and the table
         * opens its create form from it (#7035).
         */
        opensCreateFormFromAddress={true}
        /*
         * The built-in create form is replaced by Create a dashboard, which
         * starts with the template picker, as Workflows does. Going through
         * onCreateClick rather than a cardProps button keeps the permission
         * gating on the create button: cardProps buttons are not gated.
         */
        onCreateClick={() => {
          setShowCreateModal(true);
        }}
        bulkActions={{
          buttons: [
            ...labelBulkActions,
            ...ownerBulkActions,
            ...archiveBulkActions,
          ],
        }}
        name="Dashboards"
        isViewable={true}
        cardProps={{
          title: "Dashboards",
          description:
            "Your own views of metrics, logs, traces, monitors and incidents, arranged the way your team wants them. Start from a template or an empty dashboard.",
          buttons: importButton ? [importButton] : [],
        }}
        showViewIdButton={true}
        /*
         * No formFields: this table never draws its own form. Creating goes
         * through Create a dashboard above, and a dashboard's name and
         * description are edited on its own Overview.
         */
        saveFilterProps={{
          tableId: "all-dashboards-table",
        }}
        showRefreshButton={true}
        searchableFields={["name", "description"]}
        viewPageRoute={Navigation.getCurrentRoute()}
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
              description: true,
            },
            title: "Description",
            type: FieldType.LongText,
          },
        ]}
        columns={[
          {
            field: {
              name: true,
            },
            title: "Name",
            type: FieldType.Element,
            getElement: (item: Dashboard): ReactElement => {
              return <DashboardElement dashboard={item} />;
            },
          },
          {
            field: {
              description: true,
            },
            title: "Description",
            type: FieldType.LongText,
            hideOnMobile: true,
          },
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

            getElement: (item: Dashboard): ReactElement => {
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
            getElement: (item: Dashboard): ReactElement => {
              return (
                <OwnersCell
                  owners={getOwnersForResource(item)}
                  isLoading={isLoadingOwners}
                />
              );
            },
          },
        ]}
      />
      {firstRun.isFirstRun && (
        <ProductShowcase
          product={ProductKey.Dashboards}
          // The empty table above says what the list is for.
          hidesDescription={true}
          startButton={
            firstRun.startButton && {
              ...firstRun.startButton,
              onClick: () => {
                setShowCreateModal(true);
              },
            }
          }
        />
      )}
      {dashboardToDuplicate?.id ? (
        <DuplicateModelModal<Dashboard>
          modelId={dashboardToDuplicate.id}
          modelType={Dashboard}
          fieldsToDuplicate={{
            description: true,
            labels: true,
            dashboardViewConfig: true,
          }}
          navigateToOnSuccess={RouteUtil.populateRouteParams(
            RouteMap[PageMap.DASHBOARDS] as Route,
          )}
          fieldsToChange={[
            {
              field: {
                name: true,
              },
              title: "New Dashboard Name",
              fieldType: FormFieldSchemaType.Text,
              required: true,
              placeholder: "New Dashboard Name",
              validation: {
                minLength: 2,
              },
            },
          ]}
          onClose={() => {
            setDashboardToDuplicate(null);
          }}
        />
      ) : (
        <></>
      )}
      {labelBulkActionModals}
      {ownerBulkActionModals}
    </Fragment>
  );
};

export default Dashboards;
