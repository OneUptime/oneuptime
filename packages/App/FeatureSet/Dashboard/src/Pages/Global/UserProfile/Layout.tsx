import PageMap from "../../../Utils/PageMap";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import SideMenu from "./SideMenu";
import {
  SignInManagementContext,
  SignInManagementState,
  useLoadSignInManagement,
} from "../../../Components/UserProfile/SignInManagement";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import Link from "Common/Types/Link";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Page from "Common/UI/Components/Page/Page";
import Navigation from "Common/UI/Utils/Navigation";
import ProjectUtil from "Common/UI/Utils/Project";
import React, { FunctionComponent, ReactElement, Suspense } from "react";
import { Outlet, useLocation } from "react-router-dom";

interface SecondaryBreadcrumb {
  page: PageMap;
  title: string;
}

const secondaryBreadcrumbs: Array<SecondaryBreadcrumb> = [
  { page: PageMap.USER_PROFILE_PICTURE, title: "Profile Picture" },
  { page: PageMap.USER_PROFILE_PASSWORD, title: "Password Management" },
  { page: PageMap.USER_PASSKEYS, title: "Passkeys" },
  {
    page: PageMap.USER_TWO_FACTOR_AUTH,
    title: "Two-factor authentication",
  },
  {
    page: PageMap.USER_ACTIVE_SESSIONS,
    title: "Active Sessions",
  },
  { page: PageMap.USER_PROFILE_DELETE, title: "Delete Account" },
];

const normalizePath: (path: string) => string = (path: string): string => {
  return path.length > 1 ? path.replace(/\/+$/, "") : path;
};

const UserProfileLayout: FunctionComponent = (): ReactElement => {
  const location: ReturnType<typeof useLocation> = useLocation();
  /*
   * Who manages the person's sign-in (#9688), asked once for every profile
   * page: their side menu and the Security pages read it.
   */
  const signInManagement: SignInManagementState = useLoadSignInManagement();
  const breadcrumbLinks: Array<Link> = [
    {
      title: "Home",
      to: RouteUtil.populateRouteParams(RouteMap[PageMap.HOME] as Route),
    },
    {
      title: "User Profile",
      to: RouteUtil.populateRouteParams(
        RouteMap[PageMap.USER_PROFILE_OVERVIEW] as Route,
      ),
    },
  ];

  const currentBreadcrumb: SecondaryBreadcrumb | undefined =
    secondaryBreadcrumbs.find((breadcrumb: SecondaryBreadcrumb): boolean => {
      return (
        normalizePath(RouteMap[breadcrumb.page]!.toString()) ===
        normalizePath(location.pathname)
      );
    });

  if (currentBreadcrumb) {
    breadcrumbLinks.push({
      title: currentBreadcrumb.title,
      to: RouteUtil.populateRouteParams(
        RouteMap[currentBreadcrumb.page] as Route,
      ),
    });
  }

  const hasCurrentProject: boolean = Boolean(ProjectUtil.getCurrentProjectId());

  return (
    <SignInManagementContext.Provider value={signInManagement}>
      <Page
        title="User Profile"
        breadcrumbLinks={breadcrumbLinks}
        sideMenu={<SideMenu signInManagement={signInManagement} />}
        headerRight={
          hasCurrentProject ? (
            <Button
              title="My Notifications & On-Call"
              icon={IconProp.Bell}
              buttonStyle={ButtonStyleType.OUTLINE}
              buttonSize={ButtonSize.Small}
              dataTestId="user-profile-open-user-settings"
              onClick={() => {
                Navigation.navigate(
                  RouteUtil.populateRouteParams(
                    RouteMap[PageMap.USER_SETTINGS] as Route,
                  ),
                );
              }}
            />
          ) : undefined
        }
      >
        <Suspense fallback={<PageSkeleton />}>
          <Outlet />
        </Suspense>
      </Page>
    </SignInManagementContext.Provider>
  );
};

export default UserProfileLayout;
