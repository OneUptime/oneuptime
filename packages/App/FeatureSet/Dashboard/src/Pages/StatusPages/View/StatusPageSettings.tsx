import PageComponentProps from "../../PageComponentProps";
import ObjectID from "Common/Types/ObjectID";
import ExportModelCard from "Common/UI/Components/ImportExport/ExportModelCard";
import Navigation from "Common/UI/Utils/Navigation";
import StatusPage from "Common/Models/DatabaseModels/StatusPage";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useState,
} from "react";
import StatusPageDisplaySettingsCard from "../../../Components/StatusPage/StatusPageDisplaySettingsCard";
import StatusPageFormsCard from "../../../Components/StatusPage/StatusPageFormsCard";
import StatusPagePoweredBySettings from "../../../Components/StatusPage/StatusPagePoweredBySettings";
import { getPoweredByFoldedItem } from "../../../Components/StatusPage/StatusPagePoweredByCopy";
import ServiceHoursCard, {
  getServiceHoursFoldedItem,
} from "../../../Components/ServiceHours/ServiceHoursCard";
import AdvancedPageSection from "Common/UI/Components/AdvancedPageSection/AdvancedPageSection";
import { ServiceHoursOfRecord } from "Common/Utils/ServiceHours";
import ArchiveResourceCard from "../../../Components/TelemetryResource/ArchiveResourceCard";
import { STATUS_PAGE_ARCHIVE_COPY } from "../../../Components/Archive/ResourceArchiveCopy";
import { UsedByImpactForRecord } from "../../../Components/UsedBy/UsedByImpact";
import { UsedByRecordKind } from "Common/Types/UsedBy/UsedBy";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import Route from "Common/Types/API/Route";

/*
 * Advanced -> Settings: what the status page shows, then the things
 * done to the page as a whole - export and archive - as on a monitor's, a
 * workflow's, a dashboard's or an on-call policy's Settings page.
 *
 * What the page shows was six cards here, each behind its own Edit button
 * (and the incidents one a two-step dialog), and two more for its uptime
 * (the overall uptime percent, and which statuses count as downtime); it is
 * one card now, whose switches, numbers and picks save as they are changed.
 * Whether the page shows a Subscribe link, and which channels visitors can
 * use there, are switched in one place: the Channels card on Subscribers ->
 * Subscriber Settings.
 *
 * What few pages use waits folded under More settings, between what the page
 * shows and what is done to the page as a whole: measuring its uptime during
 * service hours (#1599), and hiding the Powered by OneUptime line, an
 * Enterprise feature. The folded header names the hours, and says "Off"
 * while the line is hidden; a link to #powered-by-oneuptime opens it there.
 * Open, the fold says nothing of its own: each card says what it is.
 */
export const STATUS_PAGE_SETTINGS_MORE_TEST_ID: string =
  "status-page-settings-more";

const StatusPageSettings: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const modelId: ObjectID = Navigation.getLastParamAsObjectID(1);

  // The hours the page's uptime is measured over, once read: null until then.
  const [serviceHours, setServiceHours] = useState<ServiceHoursOfRecord | null>(
    null,
  );

  // Whether visitors see the Powered by OneUptime line, once read: null until then.
  const [isPoweredByShown, setIsPoweredByShown] = useState<boolean | null>(
    null,
  );

  return (
    <Fragment>
      <StatusPageDisplaySettingsCard statusPageId={modelId} />

      <StatusPageFormsCard statusPageId={modelId} />

      {/*
       * Under what the page shows, what few pages change: the hours its
       * uptime is measured over, and the Powered by OneUptime line, which an
       * Enterprise project may hide.
       */}
      <AdvancedPageSection
        items={[
          getServiceHoursFoldedItem(serviceHours),
          getPoweredByFoldedItem(isPoweredByShown),
        ]}
        dataTestId={STATUS_PAGE_SETTINGS_MORE_TEST_ID}
      >
        <ServiceHoursCard<StatusPage>
          modelType={StatusPage}
          modelId={modelId}
          name="Status Page Service Hours"
          onRead={setServiceHours}
        />
        <StatusPagePoweredBySettings
          statusPageId={modelId}
          onPoweredByChange={(isShown: boolean) => {
            setIsPoweredByShown(isShown);
          }}
        />
      </AdvancedPageSection>

      {/*
       * The page's JSON export lived on a page no menu linked to. The status
       * page list can export several at once; this is the one-page export
       * every other resource keeps on its Settings page.
       */}
      <ExportModelCard modelId={modelId} modelType={StatusPage} />

      {/*
       * Last on the page: taking the page offline is a decision about the
       * page as a whole, not one more thing it shows.
       */}
      <ArchiveResourceCard<StatusPage>
        modelType={StatusPage}
        modelId={modelId}
        singularName={STATUS_PAGE_ARCHIVE_COPY.singularName}
        listRoute={RouteUtil.populateRouteParams(
          RouteMap[PageMap.STATUS_PAGES] as Route,
        )}
        archiveCardDescription={STATUS_PAGE_ARCHIVE_COPY.archiveCardDescription}
        unarchiveCardDescription={
          STATUS_PAGE_ARCHIVE_COPY.unarchiveCardDescription
        }
        archiveConfirmMessage={STATUS_PAGE_ARCHIVE_COPY.archiveConfirmMessage}
        unarchiveConfirmMessage={
          STATUS_PAGE_ARCHIVE_COPY.unarchiveConfirmMessage
        }
        archiveConfirmationContent={
          <UsedByImpactForRecord
            recordKind={UsedByRecordKind.StatusPage}
            recordId={modelId}
          />
        }
      />
    </Fragment>
  );
};

export default StatusPageSettings;
