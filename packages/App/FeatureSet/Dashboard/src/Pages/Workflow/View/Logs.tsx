import PageComponentProps from "../../PageComponentProps";
import WorkflowPendingApprovals from "../../../Components/Workflow/WorkflowPendingApprovals";
import {
  getWorkflowRunListCopy,
  WorkflowRunListCopy,
} from "../WorkflowRunListCopy";
import OneUptimeDate from "Common/Types/Date";
import BadDataException from "Common/Types/Exception/BadDataException";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import WorkflowStatus from "Common/Types/Workflow/WorkflowStatus";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import { getWorkflowRunAgainAction } from "Common/UI/Components/Workflow/RunAgain/RunAgainAction";
import WorkflowRunWindow, {
  OpenWorkflowRun,
} from "Common/UI/Components/Workflow/RunAgain/WorkflowRunWindow";
import { getWorkflowRunDownloadActions } from "Common/UI/Components/Workflow/DownloadWorkflowRun";
import {
  getWorkflowRunExportFromWorkflowLog,
  getWorkflowRunStartedBy,
} from "Common/UI/Components/Workflow/WorkflowRunExport";
import { WORKFLOW_RUN_RAN_AS_SELECT } from "Common/UI/Components/Workflow/WorkflowRunRanAs";
import FieldType from "Common/UI/Components/Types/FieldType";
import WorkflowStatusElement, {
  getWorkflowStatusFilterOptions,
} from "Common/UI/Components/Workflow/WorkflowStatus";
import Navigation from "Common/UI/Utils/Navigation";
import ProjectUtil from "Common/UI/Utils/Project";
import { BILLING_ENABLED } from "Common/UI/Config";
import WorkflowLogs from "Common/Models/DatabaseModels/WorkflowLog";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useState,
} from "react";

const Delete: FunctionComponent<PageComponentProps> = (): ReactElement => {
  const modelId: ObjectID = Navigation.getLastParamAsObjectID(1);

  // The run open in the modal: what it shows, and what Download saves.
  const [openRun, setOpenRun] = useState<OpenWorkflowRun | null>(null);
  // Changed when a run starts or goes on from this page, so the list shows it.
  const [refreshToggle, setRefreshToggle] = useState<string>("");
  // The last 30 days on OneUptime Cloud; as long as this server keeps run logs elsewhere.
  const listCopy: WorkflowRunListCopy = getWorkflowRunListCopy(BILLING_ENABLED);

  const readRunsAgain: VoidFunction = (): void => {
    setRefreshToggle(OneUptimeDate.getCurrentDate().toString());
  };

  return (
    <Fragment>
      <>
        <WorkflowPendingApprovals
          workflowId={modelId}
          onDecided={readRunsAgain}
        />

        <ModelTable<WorkflowLogs>
          modelType={WorkflowLogs}
          id="workflow-logs-table"
          saveFilterProps={{
            tableId: "workflow-view-logs-table",
          }}
          isDeleteable={false}
          isEditable={false}
          userPreferencesKey="workflow-logs-table"
          isCreateable={false}
          name="Workflow Logs"
          /*
           * The menu calls this page Runs (in its Logs section), so the card
           * and the row count say runs too, not "Workflow Logs".
           */
          singularName="Workflow Run"
          pluralName="Workflow Runs"
          query={{
            workflowId: modelId,
            projectId: ProjectUtil.getCurrentProjectId()!,
          }}
          /*
           * The log and the steps are what View Logs shows and the downloads
           * save. The workflow's name and id name a downloaded run and head
           * its log; this list has no column that asks for them. A test run
           * is marked beside its status, with who started it.
           */
          selectMoreFields={{
            logs: true,
            stepTrace: true,
            workflowId: true,
            workflow: {
              name: true,
            },
            isTestRun: true,
            startedByUser: {
              name: true,
              email: true,
            },
            // What it ran as, when more than Default (#9695).
            ...WORKFLOW_RUN_RAN_AS_SELECT,
            // Whether the row and the run's window offer Run again.
            canRunAgain: true,
          }}
          actionButtons={[
            {
              title: "View Logs",
              buttonStyleType: ButtonStyleType.NORMAL,
              icon: IconProp.List,
              onClick: async (
                item: WorkflowLogs,
                onCompleteAction: VoidFunction,
              ) => {
                setOpenRun({ run: getWorkflowRunExportFromWorkflowLog(item) });

                onCompleteAction();
              },
            },
            // Run again, in the row's ⋯ menu, on a run that can be.
            getWorkflowRunAgainAction({
              onStarted: (run: WorkflowLogs) => {
                setOpenRun({
                  run: getWorkflowRunExportFromWorkflowLog(run),
                  isNewRun: true,
                });
              },
            }),
            // Download log and Download run as JSON, in the row's ⋯ menu.
            ...getWorkflowRunDownloadActions(),
          ]}
          isViewable={false}
          cardProps={{
            title: "Runs",
            description: listCopy.description,
          }}
          noItemsMessage={listCopy.noItemsMessage}
          showRefreshButton={true}
          refreshToggle={refreshToggle}
          viewPageRoute={Navigation.getCurrentRoute()}
          filters={[
            {
              field: {
                _id: true,
              },
              title: "Run ID",
              type: FieldType.ObjectID,
            },
            {
              field: {
                workflowStatus: true,
              },
              title: "Workflow Status",
              type: FieldType.Dropdown,
              // Each status in the words its pill draws: "Executed", never "Success".
              filterDropdownOptions: getWorkflowStatusFilterOptions(),
            },
            {
              field: {
                isTestRun: true,
              },
              title: "Test Run",
              type: FieldType.Boolean,
            },
            {
              field: {
                createdAt: true,
              },
              title: "Scheduled At",
              type: FieldType.Date,
            },
            {
              field: {
                startedAt: true,
              },
              title: "Started At",
              type: FieldType.Date,
            },
            {
              field: {
                completedAt: true,
              },
              title: "Completed At",
              type: FieldType.Date,
            },
          ]}
          columns={[
            {
              field: {
                _id: true,
              },
              title: "Run ID",
              type: FieldType.ObjectID,
            },
            {
              field: {
                workflowStatus: true,
              },

              title: "Workflow Status",
              type: FieldType.Text,
              getElement: (item: WorkflowLogs): ReactElement => {
                if (!item["workflowStatus"]) {
                  throw new BadDataException("Workflow Status not found");
                }

                /*
                 * A person ran it from the Builder while the workflow was
                 * off: marked beside its status, so it is not read as a run
                 * its trigger started.
                 */
                return (
                  <WorkflowStatusElement
                    status={item["workflowStatus"] as WorkflowStatus}
                    isTestRun={item.isTestRun === true}
                    testRunStartedBy={getWorkflowRunStartedBy(
                      item.startedByUser,
                    )}
                  />
                );
              },
            },
            {
              field: {
                createdAt: true,
              },
              title: "Scheduled At",
              type: FieldType.DateTime,
            },
            {
              field: {
                startedAt: true,
              },
              title: "Started At",
              type: FieldType.DateTime,
            },
            {
              field: {
                completedAt: true,
              },
              title: "Completed At",
              type: FieldType.DateTime,
            },
          ]}
        />

        {openRun && (
          <WorkflowRunWindow
            openRun={openRun}
            onRunStarted={readRunsAgain}
            onClose={() => {
              setOpenRun(null);
            }}
          />
        )}
      </>
    </Fragment>
  );
};

export default Delete;
