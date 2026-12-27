import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import DashboardDuplicatePlan from "../../../Utils/DuplicatePlans/DashboardDuplicatePlan";
import PageComponentProps from "../../PageComponentProps";
import Route from "Common/Types/API/Route";
import ObjectID from "Common/Types/ObjectID";
import Navigation from "Common/UI/Utils/Navigation";
import Dashboard from "Common/Models/DatabaseModels/Dashboard";
import ArchiveResourceCard from "../../../Components/TelemetryResource/ArchiveResourceCard";
import { DASHBOARD_ARCHIVE_COPY } from "../../../Components/Archive/ResourceArchiveCopy";
import React, { Fragment, FunctionComponent, ReactElement } from "react";
import DuplicateModel from "Common/UI/Components/DuplicateModel/DuplicateModel";
import ExportModelCard from "Common/UI/Components/ImportExport/ExportModelCard";

/*
 * Dashboards -> a dashboard -> Advanced -> Settings: duplicate, export and
 * archive the dashboard. Deleting it is on its own page (Delete.tsx).
 */
const DashboardSettings: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const modelId: ObjectID = Navigation.getLastParamAsObjectID(1);

  return (
    <Fragment>
      <div className="mt-5">
        <DuplicateModel<Dashboard>
          plan={DashboardDuplicatePlan}
          modelId={modelId}
          navigateToOnSuccess={RouteUtil.populateRouteParams(
            RouteMap[PageMap.DASHBOARDS] as Route,
          )}
        />
      </div>
      <div className="mt-5">
        <ExportModelCard modelId={modelId} modelType={Dashboard} />
      </div>
      <div className="mt-5">
        <ArchiveResourceCard<Dashboard>
          modelType={Dashboard}
          modelId={modelId}
          singularName={DASHBOARD_ARCHIVE_COPY.singularName}
          listRoute={RouteUtil.populateRouteParams(
            RouteMap[PageMap.DASHBOARDS] as Route,
          )}
          archiveCardDescription={DASHBOARD_ARCHIVE_COPY.archiveCardDescription}
          unarchiveCardDescription={
            DASHBOARD_ARCHIVE_COPY.unarchiveCardDescription
          }
          archiveConfirmMessage={DASHBOARD_ARCHIVE_COPY.archiveConfirmMessage}
          unarchiveConfirmMessage={
            DASHBOARD_ARCHIVE_COPY.unarchiveConfirmMessage
          }
        />
      </div>
    </Fragment>
  );
};

export default DashboardSettings;
