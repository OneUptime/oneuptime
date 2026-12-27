import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import WorkflowDuplicatePlan from "../../../Utils/DuplicatePlans/WorkflowDuplicatePlan";
import PageComponentProps from "../../PageComponentProps";
import Route from "Common/Types/API/Route";
import ObjectID from "Common/Types/ObjectID";
import DuplicateModel from "Common/UI/Components/DuplicateModel/DuplicateModel";
import ExportModelCard from "Common/UI/Components/ImportExport/ExportModelCard";
import Navigation from "Common/UI/Utils/Navigation";
import Workflow from "Common/Models/DatabaseModels/Workflow";
import ArchiveResourceCard from "../../../Components/TelemetryResource/ArchiveResourceCard";
import { WORKFLOW_ARCHIVE_COPY } from "../../../Components/Archive/ResourceArchiveCopy";
import WorkflowRunAsCard, {
  WORKFLOW_RUN_AS_PLACE,
  WorkflowRunAsCardCopy,
  WorkflowRunAsSummary,
} from "../../../Components/Workflow/WorkflowRunAsCard";
import AdvancedPageSection from "Common/UI/Components/AdvancedPageSection/AdvancedPageSection";
import { foldedSectionItem } from "Common/UI/Components/FoldedSection/FoldedSectionItem";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useState,
} from "react";

// The test id of the page's More settings, which holds Run As.
export const WORKFLOW_SETTINGS_MORE_TEST_ID: string =
  "workflow-settings-more-settings";

/*
 * Duplicate, export and archive: things done to the workflow as a whole.
 * Then, folded under More settings since most workflows never need it, what
 * the workflow's steps run as (#9695) - its folded header says when it is
 * more than Default. Archive, which stops the workflow, comes last.
 *
 * The webhook secret key used to be a card here too. It is the secret part of
 * the Webhook trigger's URL, so it now lives with that trigger: open the
 * Webhook step in the Builder to show, copy or reset the URL
 * (Common/UI/Components/Workflow/WebhookTriggerPanel.tsx).
 */
const Settings: FunctionComponent<PageComponentProps> = (): ReactElement => {
  const modelId: ObjectID = Navigation.getLastParamAsObjectID(1);

  const [runAs, setRunAs] = useState<WorkflowRunAsSummary>({
    isRaised: false,
    value: "",
  });

  return (
    <Fragment>
      <DuplicateModel<Workflow>
        plan={WorkflowDuplicatePlan}
        modelId={modelId}
        navigateToOnSuccess={RouteUtil.populateRouteParams(
          new Route(RouteMap[PageMap.WORKFLOWS]?.toString()),
        )}
      />

      <div className="mt-5">
        <ExportModelCard modelId={modelId} modelType={Workflow} />
      </div>

      <AdvancedPageSection
        description="What this workflow's steps can do in the project, if not the default."
        items={[
          foldedSectionItem(WorkflowRunAsCardCopy.title, {
            key: WORKFLOW_RUN_AS_PLACE,
            isSet: runAs.isRaised,
            value: runAs.value,
          }),
        ]}
        dataTestId={WORKFLOW_SETTINGS_MORE_TEST_ID}
      >
        <WorkflowRunAsCard
          workflowId={modelId}
          onRunAsChange={(summary: WorkflowRunAsSummary): void => {
            setRunAs(summary);
          }}
        />
      </AdvancedPageSection>

      <div className="mt-5">
        <ArchiveResourceCard<Workflow>
          modelType={Workflow}
          modelId={modelId}
          singularName={WORKFLOW_ARCHIVE_COPY.singularName}
          listRoute={RouteUtil.populateRouteParams(
            RouteMap[PageMap.WORKFLOWS] as Route,
          )}
          archiveCardDescription={WORKFLOW_ARCHIVE_COPY.archiveCardDescription}
          unarchiveCardDescription={
            WORKFLOW_ARCHIVE_COPY.unarchiveCardDescription
          }
          archiveConfirmMessage={WORKFLOW_ARCHIVE_COPY.archiveConfirmMessage}
          unarchiveConfirmMessage={
            WORKFLOW_ARCHIVE_COPY.unarchiveConfirmMessage
          }
        />
      </div>
    </Fragment>
  );
};

export default Settings;
