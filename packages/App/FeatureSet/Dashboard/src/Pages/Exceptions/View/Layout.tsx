import { getExceptionsBreadcrumbs } from "../../../Utils/Breadcrumbs";
import { NamedRecord } from "../../../Utils/RecordNamedByItsPage";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import PageComponentProps from "../../PageComponentProps";
import Page from "Common/UI/Components/Page/Page";
import { nameRecordInTrail } from "Common/UI/Components/Page/RecordNameInTrail";
import Navigation from "Common/UI/Utils/Navigation";
import ObjectID from "Common/Types/ObjectID";
import React, { FunctionComponent, ReactElement, useState } from "react";
import { Outlet, useParams } from "react-router-dom";
import PageMap from "../../../Utils/PageMap";
import SideMenu from "./SideMenu";

const ExceptionViewLayout: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const { id } = useParams();
  const modelId: ObjectID = new ObjectID(id || "");
  const path: string = Navigation.getRoutePath(RouteUtil.getRoutes());
  // What the exception is called, once the page inside has read it.
  const [named, setNamed] = useState<NamedRecord | null>(null);

  if (path.endsWith("exceptions")) {
    Navigation.navigate(
      RouteUtil.populateRouteParams(RouteMap[PageMap.EXCEPTIONS]!),
    );

    return <></>;
  }

  return (
    /*
     * The exception says what it is in its own header (ExceptionSummary),
     * as an incident's page does: no line of words over it that says what
     * every exception page is for.
     */
    <Page
      title="Exception"
      breadcrumbLinks={nameRecordInTrail({
        links: getExceptionsBreadcrumbs(path),
        recordId: named?.recordId || "",
        recordName: named?.recordName,
      })}
      sideMenu={<SideMenu modelId={modelId} />}
    >
      <Outlet context={setNamed} />
    </Page>
  );
};

export default ExceptionViewLayout;
