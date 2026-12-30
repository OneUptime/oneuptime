import { getProfilesBreadcrumbs } from "../../../Utils/Breadcrumbs";
import { NamedRecord } from "../../../Utils/RecordNamedByItsPage";
import { RouteUtil } from "../../../Utils/RouteMap";
import PageComponentProps from "../../PageComponentProps";
import Page from "Common/UI/Components/Page/Page";
import { nameRecordInTrail } from "Common/UI/Components/Page/RecordNameInTrail";
import Navigation from "Common/UI/Utils/Navigation";
import React, { FunctionComponent, ReactElement, useState } from "react";
import { Outlet } from "react-router-dom";

const ProfilesViewLayout: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const path: string = Navigation.getRoutePath(RouteUtil.getRoutes());
  // What the profile is called, once the page inside has read it.
  const [named, setNamed] = useState<NamedRecord | null>(null);

  return (
    <Page
      title="Profile"
      breadcrumbLinks={nameRecordInTrail({
        links: getProfilesBreadcrumbs(path),
        recordId: named?.recordId || "",
        recordName: named?.recordName,
      })}
    >
      <Outlet context={setNamed} />
    </Page>
  );
};

export default ProfilesViewLayout;
