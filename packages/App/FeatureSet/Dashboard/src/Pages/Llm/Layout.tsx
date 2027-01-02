import { getLlmBreadcrumbs } from "../../Utils/Breadcrumbs/LlmBreadcrumbs";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import PageComponentProps from "../PageComponentProps";
import LlmNavTabs, { LlmTabKey } from "../../Components/AI/LlmNavTabs";
import RulesLeftOutNotice, {
  RuleList,
} from "../../Components/Telemetry/RulesLeftOut/RulesLeftOutNotice";
import Page from "Common/UI/Components/Page/Page";
import Navigation from "Common/UI/Utils/Navigation";
import React, { FunctionComponent, ReactElement } from "react";
import { Outlet } from "react-router-dom";
import ProductAboutButton from "../../Components/ProductOnboarding/ProductAboutButton";
import { ProductKey } from "../../Components/ProductOnboarding/ProductOnboarding";

/*
 * Which tab a page belongs to, from its route pattern. A conversation's own
 * page belongs to Conversations; anything unknown does too, since that is
 * the product's home.
 */
export const getActiveLlmTab: (path: string) => LlmTabKey = (
  path: string,
): LlmTabKey => {
  if (path.includes("/llm/usage")) {
    return "usage";
  }
  if (path.includes("/llm/calls")) {
    return "calls";
  }
  if (path.includes("/llm/alerts")) {
    return "alerts";
  }
  if (path.includes("/llm/budgets")) {
    return "budgets";
  }
  if (path.includes("/llm/pricing")) {
    return "pricing";
  }
  if (path.includes("/llm/connect") || path.includes("/llm/documentation")) {
    return "connect";
  }
  return "conversations";
};

const PRICES: ReadonlyArray<RuleList> = [
  { table: "LlmModelPrice", title: "Custom LLM Pricing" },
];

const LlmLayout: FunctionComponent<PageComponentProps> = (): ReactElement => {
  const path: string = Navigation.getRoutePath(RouteUtil.getRoutes());

  if (path.endsWith("llm") || path.endsWith("llm/*")) {
    Navigation.navigate(
      RouteUtil.populateRouteParams(RouteMap[PageMap.LLM_CONVERSATIONS]!),
    );

    return <></>;
  }

  return (
    <Page
      /*
       * The product's name, as the products menu and the trail say it:
       * LLM Observability (#11669), distinct from OneUptime's own AI features.
       */
      title="LLM Observability"
      titleRight={<ProductAboutButton product={ProductKey.Llm} />}
      breadcrumbLinks={getLlmBreadcrumbs(path)}
      headerRight={<LlmNavTabs active={getActiveLlmTab(path)} />}
    >
      {getActiveLlmTab(path) === "pricing" ? (
        <RulesLeftOutNotice lists={PRICES} className="mb-5" />
      ) : (
        <></>
      )}
      <Outlet />
    </Page>
  );
};

export default LlmLayout;
