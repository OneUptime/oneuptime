import { TELEMETRY_SETUP_COPY } from "../../Components/GuidedSetup/Telemetry/TelemetrySetup";
import { GUIDED_SETUP_PAGE_CLASS_NAME } from "../../Components/GuidedSetup/GuidedSetupFrame";
import loadedWhenDrawn from "../../Components/Recommendations/LoadedWhenDrawn";
import { getServiceBreadcrumbs } from "../../Utils/Breadcrumbs";
import PageMap from "../../Utils/PageMap";
import RouteMap from "../../Utils/RouteMap";
import PageComponentProps from "../PageComponentProps";
import Route from "Common/Types/API/Route";
import Page from "Common/UI/Components/Page/Page";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * The setup's steps, loaded when the page first draws them (#12704): its
 * alerts step builds monitors from the recommendation catalog, with every
 * monitor type's alert templates, and the routes that hold this page hold
 * every service page.
 */
const TelemetryGuidedSetup: typeof import("../../Components/GuidedSetup/Telemetry/TelemetryGuidedSetup").default =
  loadedWhenDrawn({
    load: () => {
      return import(
        "../../Components/GuidedSetup/Telemetry/TelemetryGuidedSetup"
      );
    },
    fallback: <PageSkeleton />,
  });

/*
 * GUIDED SETUP: SEND LOGS, METRICS AND TRACES, THEN GET ALERTED ON THEM
 * (issue #6806), at /service/setup: from the setup guide to the first data
 * and recommended alerts on the service that sent it, on one page. Under
 * Services, where telemetry lands, as a page of its own with no side menu
 * (routed beside Services' layout), like /monitors/setup. Home's checklist
 * and Search lead here.
 */
const ServicesGuidedSetup: FunctionComponent<PageComponentProps> = (
  props: PageComponentProps,
): ReactElement => {
  return (
    <Page
      className={GUIDED_SETUP_PAGE_CLASS_NAME}
      title={TELEMETRY_SETUP_COPY.pageTitle}
      description={TELEMETRY_SETUP_COPY.pageDescription}
      breadcrumbLinks={getServiceBreadcrumbs(
        (
          props.pageRoute || (RouteMap[PageMap.SERVICES_GUIDED_SETUP] as Route)
        ).toString(),
      )}
    >
      <TelemetryGuidedSetup />
    </Page>
  );
};

export default ServicesGuidedSetup;
