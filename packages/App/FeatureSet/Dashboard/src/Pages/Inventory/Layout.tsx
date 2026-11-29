import GlossaryTerm from "Common/Types/Docs/GlossaryTerm";
import PageMap from "../../Utils/PageMap";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import { getInventoryBreadcrumbs } from "../../Utils/Breadcrumbs";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import LayoutPageComponentProps from "../LayoutPageComponentProps";
import SideMenu from "./SideMenu";
import Page from "Common/UI/Components/Page/Page";
import Navigation from "Common/UI/Utils/Navigation";
import React, { FunctionComponent, ReactElement, Suspense } from "react";
import { Location, matchPath, Outlet, useLocation } from "react-router-dom";
import ProductAboutButton from "../../Components/ProductOnboarding/ProductAboutButton";
import { ProductKey } from "../../Components/ProductOnboarding/ProductOnboarding";

const InventoryLayout: FunctionComponent<LayoutPageComponentProps> = (
  _props: LayoutPageComponentProps,
): ReactElement => {
  const location: Location = useLocation();
  const path: string = Navigation.getRoutePath(RouteUtil.getRoutes());
  const isTopology: boolean = Boolean(
    matchPath(
      RouteMap[PageMap.TOPOLOGY_ROOT]?.toString() || "",
      location.pathname,
    ),
  );
  const isInventoryItemView: boolean = Boolean(
    matchPath(
      `${RouteMap[PageMap.INVENTORY_VIEW_ROOT]?.toString() || ""}/*`,
      location.pathname,
    ),
  );

  const content: ReactElement = (
    <Suspense fallback={<PageSkeleton />}>
      <Outlet />
    </Suspense>
  );

  // Item detail pages have their own model-specific menu and Page shell.
  if (isInventoryItemView) {
    return content;
  }

  if (isTopology) {
    return (
      <Page
        title="Topology"
        titleGlossaryTerm={GlossaryTerm.Topology}
        titleRight={<ProductAboutButton product={ProductKey.Topology} />}
        description="Understand how your services, infrastructure, and network connect."
        sideMenu={<SideMenu />}
        breadcrumbLinks={getInventoryBreadcrumbs(path)}
      >
        {content}
      </Page>
    );
  }

  return (
    <Page
      title="Inventory"
      titleRight={<ProductAboutButton product={ProductKey.Inventory} />}
      sideMenu={<SideMenu />}
      breadcrumbLinks={getInventoryBreadcrumbs(path)}
    >
      {content}
    </Page>
  );
};

export default InventoryLayout;
