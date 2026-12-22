import LabelsElement from "Common/UI/Components/Label/Labels";
import GlossaryTerm from "Common/Types/Docs/GlossaryTerm";
import ProjectUtil from "Common/UI/Utils/Project";
import PageComponentProps from "../PageComponentProps";
import URL from "Common/Types/API/URL";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import IncludesNone from "Common/Types/BaseDatabase/IncludesNone";
import { PlanType } from "Common/Types/Billing/SubscriptionPlan";
import OneUptimeDate from "Common/Types/Date";
import WorkflowPlan from "Common/Types/Workflow/WorkflowPlan";
import { WORKFLOW_STATUSES_THAT_ARE_NOT_RUNS } from "Common/Types/Workflow/WorkflowStatus";
import ModelProgress from "Common/UI/Components/ModelProgress/ModelProgress";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import useBulkLabelActions from "Common/UI/Components/BulkUpdate/BulkLabelActions";
import useBulkOwnerActions from "Common/UI/Components/BulkUpdate/BulkOwnerActions";
import useBulkArchiveActions from "Common/UI/Components/BulkUpdate/BulkArchiveActions";
import {
  SwitchActionsResult,
  useSwitchActions,
} from "Common/UI/Components/BulkUpdate/BulkSwitchActions";
import {
  WORKFLOW_ARCHIVE_COPY,
  ARCHIVE_INSTEAD_OF_DELETE,
} from "../../Components/Archive/ResourceArchiveCopy";
import FieldType from "Common/UI/Components/Types/FieldType";
import Navigation from "Common/UI/Utils/Navigation";
import Workflow from "Common/Models/DatabaseModels/Workflow";
import WorkflowLog from "Common/Models/DatabaseModels/WorkflowLog";
import WorkflowOwnerTeam from "Common/Models/DatabaseModels/WorkflowOwnerTeam";
import WorkflowOwnerUser from "Common/Models/DatabaseModels/WorkflowOwnerUser";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useState,
} from "react";
import ObjectID from "Common/Types/ObjectID";
import CreateFormAddress from "Common/UI/Utils/CreateFormAddress";
import Route from "Common/Types/API/Route";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import PageMap from "../../Utils/PageMap";
import CreateWorkflowModal from "../../Components/Workflow/CreateWorkflowModal";
import DuplicateModelModal from "Common/UI/Components/DuplicateModel/DuplicateModelModal";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import WorkflowPlanNotice from "../../Components/Workflow/WorkflowPlanNotice";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import Pill from "Common/UI/Components/Pill/Pill";
import { Green500 } from "Common/Types/BrandColors";
import WorkflowElement from "../../Components/Workflow/WorkflowElement";
import OwnersCell from "../../Components/ResourceOwners/OwnersCell";
import useResourceOwners, {
  ResourceFacet,
  buildBooleanFacetQuery,
} from "../../Components/ResourceOwners/useResourceOwners";
import { FilterOperator } from "../../Components/ResourceOwners/FilterChipDropdown";
import IconProp from "Common/Types/Icon/IconProp";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useProductFirstRun, {
  ProductFirstRun,
} from "../../Components/ProductOnboarding/UseProductFirstRun";
import ProductShowcase from "../../Components/ProductOnboarding/ProductShowcase";
import { ProductKey } from "../../Components/ProductOnboarding/ProductOnboarding";

const Workflows: FunctionComponent<PageComponentProps> = (): ReactElement => {
  // Until the first one, the page explains the product under the empty table.
  const firstRun: ProductFirstRun = useProductFirstRun<Workflow>({
    modelType: Workflow,
    query: { isArchived: false },
  });
  const translator: Translator = useTranslator();
  const [showCreateModal, setShowCreateModal] = useState<boolean>(false);
  const [workflowToDuplicate, setWorkflowToDuplicate] =
    useState<Workflow | null>(null);

  const startDate: Date = OneUptimeDate.getSomeDaysAgo(30);
  const endDate: Date = OneUptimeDate.getCurrentDate();
  const plan: PlanType | null = ProjectUtil.getCurrentPlan();

  const { bulkActions: labelBulkActions, modals: labelBulkActionModals } =
    useBulkLabelActions<Workflow>({ modelType: Workflow });

  const { bulkActions: ownerBulkActions, modals: ownerBulkActionModals } =
    useBulkOwnerActions<Workflow>({
      ownerUserModelType: WorkflowOwnerUser,
      ownerTeamModelType: WorkflowOwnerTeam,
      resourceIdField: "workflowId",
    });

  // Archived workflows leave this list; they are on the Archived page.
  const { archiveBulkActions, archiveRowActions } =
    useBulkArchiveActions<Workflow>({
      modelType: Workflow,
      singularName: WORKFLOW_ARCHIVE_COPY.singularName,
      pluralName: WORKFLOW_ARCHIVE_COPY.pluralName,
      archiveConfirmMessage: WORKFLOW_ARCHIVE_COPY.bulkArchiveConfirmMessage,
      unarchiveConfirmMessage:
        WORKFLOW_ARCHIVE_COPY.bulkUnarchiveConfirmMessage,
    });

  /*
   * Enable and Disable: pausing a set of workflows (during an incident, or
   * while a connected tool is being changed) and starting them again.
   */
  const {
    bulkActions: switchBulkActions,
    rowActions: switchRowActions,
  }: SwitchActionsResult<Workflow> = useSwitchActions<Workflow>({
    modelType: Workflow,
    column: "isEnabled",
  });

  const workflowExtraFacets: Array<ResourceFacet> = [
    {
      key: "isEnabled",
      label: "Enabled",
      icon: IconProp.Power,
      isMultiSelect: false,
      options: [
        { value: "true", label: "Enabled" },
        { value: "false", label: "Disabled" },
      ],
      supportedOperators: ["is", "is_not"],
      toQueryValue: (
        values: Array<string>,
        operator: FilterOperator,
      ): unknown => {
        return buildBooleanFacetQuery(values, operator);
      },
    },
  ];

  const {
    getOwnersForResource,
    isLoadingOwners,
    onResourcesFetched,
    filterBar,
    emptyState: facetEmptyState,
    mergeFiltersIntoQuery,
    facetSaveState,
    restoreFacetState,
  } = useResourceOwners<Workflow>({
    persistKey: "workflows-table",
    ownerUserModelType: WorkflowOwnerUser,
    ownerTeamModelType: WorkflowOwnerTeam,
    resourceIdField: "workflowId",
    showLabelsFacet: true,
    extraFacets: workflowExtraFacets,
  });

  return (
    <Fragment>
      <>
        {/*
         * A plan that runs no workflows (Free) says so above the list, as
         * the Builder does: building one there would wait for runs that
         * never come.
         */}
        <WorkflowPlanNotice className="mb-5" />

        {plan && (plan === PlanType.Growth || plan === PlanType.Scale) && (
          <ModelProgress<WorkflowLog>
            totalCount={WorkflowPlan[plan]}
            modelType={WorkflowLog}
            countQuery={{
              createdAt: new InBetween(startDate, endDate),
              /*
               * The runs the plan counts: not a run refused for it, nor a
               * schedule that could not be set (#12482).
               */
              workflowStatus: new IncludesNone([
                ...WORKFLOW_STATUSES_THAT_ARE_NOT_RUNS,
              ]),
            }}
            title="Workflow Runs"
            description={translator.translateTemplate(
              "Workflow runs in the last 30 days. Your current plan is {{plan}}. It currently supports {{runs}} runs in the last 30 days.",
              { plan: plan, runs: WorkflowPlan[plan] },
            )}
          />
        )}

        <ModelTable<Workflow>
          modelType={Workflow}
          refreshToggle={firstRun.refreshToken}
          // Each row's ⋯ menu: Enable or Disable (the one that changes the row), then Archive.
          actionButtons={[...switchRowActions, ...archiveRowActions]}
          enableJsonImportExport={true}
          id="workflows-table"
          userPreferencesKey="workflow-table"
          topContent={firstRun.getTopContent(filterBar)}
          emptyState={firstRun.getEmptyState(facetEmptyState)}
          currentFacetState={facetSaveState}
          onFacetStateRestored={restoreFacetState}
          query={mergeFiltersIntoQuery({ isArchived: false })}
          onFetchSuccess={(data: Array<Workflow>) => {
            onResourcesFetched(data);
          }}
          saveFilterProps={{
            tableId: "workflows-table",
          }}
          isDeleteable={true}
          deleteConfirmationWarning={ARCHIVE_INSTEAD_OF_DELETE}
          isEditable={false}
          isCreateable={true}
          showDuplicateButton={true}
          onDuplicate={(item: Workflow) => {
            setWorkflowToDuplicate(item);
          }}
          /*
           * Search's Create Workflow opens this list with ?create=1, and the
           * table opens the wizard from it (#7035).
           */
          opensCreateFormFromAddress={true}
          /*
           * The built-in create form is replaced by the wizard, which starts
           * with a template picker. Going through onCreateClick rather than a
           * cardProps button keeps the permission gating on the create button
           * — cardProps buttons are not gated.
           */
          onCreateClick={() => {
            setShowCreateModal(true);
          }}
          bulkActions={{
            buttons: [
              ...switchBulkActions,
              ...labelBulkActions,
              ...ownerBulkActions,
              ...archiveBulkActions,
            ],
          }}
          // Whether each row is on, for Enable and Disable to count.
          selectMoreFields={{
            isEnabled: true,
          }}
          name="Workflows"
          isViewable={true}
          showViewIdButton={true}
          cardProps={{
            title: "Workflows",
            description:
              "No-code automations that run when something happens, such as posting to Slack when an incident is created. Start from a template or build your own.",
            titleGlossaryTerm: GlossaryTerm.Workflow,
          }}
          videoLink={URL.fromString("https://youtu.be/z-b7_KQcUDY")}
          /*
           * No formFields: this table never draws its own form. Creating goes
           * through the template wizard above (CreateWorkflowModal), and a
           * workflow's name, description and labels are edited on its own
           * page. A field list here was never shown, and once carried a
           * Labels step of its own.
           */
          showRefreshButton={true}
          searchableFields={["name", "description"]}
          viewPageRoute={Navigation.getCurrentRoute()}
          filters={[
            {
              title: "Name",
              type: FieldType.Text,
              field: {
                name: true,
              },
            },
            {
              title: "Description",
              type: FieldType.Text,
              field: {
                description: true,
              },
            },
          ]}
          columns={[
            {
              field: {
                name: true,
              },
              title: "Name",
              type: FieldType.Element,
              getElement: (item: Workflow): ReactElement => {
                return <WorkflowElement workflow={item} />;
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
                isEnabled: true,
              },
              title: "Enabled",
              type: FieldType.Element,
              getElement: (item: Workflow): ReactElement => {
                if (item.isEnabled) {
                  return (
                    <Pill text="Enabled" color={Green500} isMinimal={true} />
                  );
                }
                return (
                  <Pill
                    text="Disabled"
                    tone={PillTone.Paused}
                    isMinimal={true}
                  />
                );
              },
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
              getElement: (item: Workflow): ReactElement => {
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
              getElement: (item: Workflow): ReactElement => {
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
            product={ProductKey.Workflows}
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
        {showCreateModal ? (
          <CreateWorkflowModal
            onClose={() => {
              setShowCreateModal(false);
              // Opened by ?create=1: Back to the list never opens it again.
              CreateFormAddress.clear();
            }}
            onCreated={(workflow: Workflow) => {
              setShowCreateModal(false);
              CreateFormAddress.clear();
              /*
               * Straight to the builder rather than the overview: the point of
               * starting from a template is to read the graph it made.
               */
              Navigation.navigate(
                RouteUtil.populateRouteParams(
                  RouteMap[PageMap.WORKFLOW_BUILDER] as Route,
                  { modelId: workflow.id as ObjectID },
                ),
              );
            }}
          />
        ) : (
          <></>
        )}

        {workflowToDuplicate?.id ? (
          <DuplicateModelModal<Workflow>
            modelId={workflowToDuplicate.id}
            modelType={Workflow}
            fieldsToDuplicate={{
              description: true,
              graph: true,
              labels: true,
            }}
            navigateToOnSuccess={RouteUtil.populateRouteParams(
              new Route(RouteMap[PageMap.WORKFLOWS]?.toString()),
            )}
            fieldsToChange={[
              {
                field: {
                  name: true,
                },
                title: "New Workflow Name",
                fieldType: FormFieldSchemaType.Text,
                required: true,
                placeholder: "New Workflow Name",
                validation: {
                  minLength: 2,
                },
              },
            ]}
            onClose={() => {
              setWorkflowToDuplicate(null);
            }}
          />
        ) : (
          <></>
        )}

        {labelBulkActionModals}
        {ownerBulkActionModals}
      </>
    </Fragment>
  );
};

export default Workflows;
