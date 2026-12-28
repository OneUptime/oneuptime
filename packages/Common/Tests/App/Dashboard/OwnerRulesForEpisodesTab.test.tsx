import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { cleanup, render, screen } from "@testing-library/react";
import React, { ReactElement } from "react";
import { MemoryRouter } from "react-router-dom";
import { PROJECT_ID, goTo } from "./SideMenuHarness";

/*
 * THE OWNER RULES FOR EPISODES, OPENED BY A LINK (#20122).
 *
 * Owner Rules keeps the rules for episodes on a tab of its own, beside the
 * rules for incidents or for alerts that it opens on. "When this goes down"
 * and Setup Health link an episode's owner to that tab, so the page opened
 * by their link shows the rules for episodes.
 */

jest.mock("../../../UI/Components/RuleRun/RuleTable", () => {
  return {
    __esModule: true,
    default: (props: { id: string }): ReactElement => {
      return <div data-testid="rules">{props.id}</div>;
    },
  };
});

import AlertOwnerRulesPage from "../../../../App/FeatureSet/Dashboard/src/Pages/Alerts/Settings/AlertOwnerRules";
import IncidentOwnerRulesPage from "../../../../App/FeatureSet/Dashboard/src/Pages/Incidents/Settings/IncidentOwnerRules";
import { EPISODE_RULES_TAB_QUERY } from "../../../../App/FeatureSet/Dashboard/src/Components/Rules/EpisodeRulesTabQuery";
import PageMap from "../../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import { RouteUtil } from "../../../../App/FeatureSet/Dashboard/src/Utils/RouteMap";
import Dictionary from "../../../Types/Dictionary";
import Route from "../../../Types/API/Route";
import { resetTabUrlStateForTests } from "../../../UI/Components/Tabs/Tabs";

type OwnerRulesPage = typeof AlertOwnerRulesPage;

function open(
  Page: OwnerRulesPage,
  pageMap: PageMap,
  query?: Dictionary<string>,
): void {
  const route: Route = RouteUtil.getPageRoute(pageMap, { query });

  goTo(route.toString());
  render(
    <MemoryRouter initialEntries={[route.toString()]}>
      <Page pageRoute={route} currentProject={null} hasPaymentMethod={true} />
    </MemoryRouter>,
  );
}

beforeEach(() => {
  goTo(`/dashboard/${PROJECT_ID}`);
});

afterEach(() => {
  cleanup();
  resetTabUrlStateForTests();
});

describe("Owner Rules, opened by the link of an episode's owner", () => {
  test.each([
    [
      "incidents",
      IncidentOwnerRulesPage,
      PageMap.INCIDENTS_SETTINGS_OWNER_RULES,
      "incident-owner-rules-table",
      "incident-episode-owner-rules-table",
    ],
    [
      "alerts",
      AlertOwnerRulesPage,
      PageMap.ALERTS_SETTINGS_OWNER_RULES,
      "alert-owner-rules-table",
      "alert-episode-owner-rules-table",
    ],
  ])(
    "of %s: shows the rules for episodes; without it, the page's first tab",
    (
      _of: string,
      Page: OwnerRulesPage,
      pageMap: PageMap,
      records: string,
      episodes: string,
    ) => {
      open(Page, pageMap, EPISODE_RULES_TAB_QUERY);

      expect(screen.getByRole("tab", { selected: true })).toHaveTextContent(
        "Episode Rules",
      );
      expect(screen.getByTestId("rules")).toHaveTextContent(episodes);

      cleanup();
      resetTabUrlStateForTests();
      open(Page, pageMap);

      expect(screen.getByRole("tab", { selected: true })).not.toHaveTextContent(
        "Episode Rules",
      );
      expect(screen.getByTestId("rules")).toHaveTextContent(records);
    },
  );
});
