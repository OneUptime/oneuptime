import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * The wiring of On-Call -> Settings -> SMS & Call Limits (issue #14381),
 * read from source (an App test must not import a React module). The card
 * itself is drawn in Common/Tests/App/Dashboard/OnCallMessageLimitsCard.
 *
 * What only the source shows: the page has its key, its address, its route,
 * its menu entry, its breadcrumbs and its place in the search - so whoever
 * looks for it in the middle of an alert storm finds it by what they would
 * call it.
 */

const DASHBOARD_SRC: string = path.join(
  __dirname,
  "../../FeatureSet/Dashboard/src",
);
const PAGE_KEY: string = "ON_CALL_DUTY_SETTINGS_MESSAGE_LIMITS";
const PAGE_TITLE: string = "SMS & Call Limits";

function read(relative: string): string {
  return fs.readFileSync(path.join(DASHBOARD_SRC, relative), "utf8");
}

// Source without whitespace, for exact matching.
function dense(relative: string): string {
  return read(relative).replace(/\s+/g, "");
}

describe("On-Call -> Settings -> SMS & Call Limits", () => {
  test("has a page key of its own", () => {
    expect(dense("Utils/PageMap.ts")).toContain(`${PAGE_KEY}="${PAGE_KEY}",`);
  });

  test("lives at settings/sms-and-call-limits, under on-call's own address", () => {
    const routeMap: string = dense("Utils/RouteMap.ts");

    expect(routeMap).toContain(
      `[PageMap.${PAGE_KEY}]:"settings/sms-and-call-limits",`,
    );
    expect(routeMap).toContain(
      `[PageMap.${PAGE_KEY}]:newRoute(\`/dashboard/\${RouteParams.ProjectID}/on-call-duty/\${OnCallDutyRoutePath[PageMap.${PAGE_KEY}]}\`,),`,
    );
  });

  test("its route draws its page, with its own address", () => {
    const routes: string = dense("Routes/OnCallDutyRoutes.tsx");

    expect(routes).toContain(
      `importOnCallDutySettingsMessageLimitsfrom"../Pages/OnCallDuty/Settings/MessageLimits";`,
    );
    expect(routes).toContain(
      `<PageRoutepath={OnCallDutyRoutePath[PageMap.${PAGE_KEY}]||""}element={<OnCallDutySettingsMessageLimits{...props}pageRoute={RouteMap[PageMap.${PAGE_KEY}]asRoute}/>}/>`,
    );
  });

  test("the page draws the card, for the current project", () => {
    const page: string = dense("Pages/OnCallDuty/Settings/MessageLimits.tsx");

    expect(page).toContain("ProjectUtil.getCurrentProjectId()");
    expect(page).toContain("<OnCallMessageLimitsCardprojectId={projectId}/>");
  });

  test("the side menu lists it last under Settings, by the page's name", () => {
    const menu: string = dense("Pages/OnCallDuty/SideMenu.tsx");
    const settings: string = menu.slice(menu.indexOf(`title:"Settings"`));
    const entry: number = settings.indexOf(
      `{link:{title:"SMS&CallLimits",to:RouteUtil.populateRouteParams(RouteMap[PageMap.${PAGE_KEY}]asRoute,),},icon:IconProp.Gauge,},`,
    );

    expect(menu.indexOf(`title:"Settings"`)).toBeGreaterThan(-1);
    expect(entry).toBeGreaterThan(settings.indexOf(`title:"OwnerRules"`));
  });

  test("its breadcrumbs lead back through on-call's settings", () => {
    expect(dense("Utils/Breadcrumbs/OnCallDutyBreadcrumbs.ts")).toContain(
      `...BuildBreadcrumbLinksByTitles(PageMap.${PAGE_KEY},["Project","On-Call","Settings","SMS&CallLimits"],),`,
    );
  });

  test("the search finds it by what people call it, and by its settings", () => {
    const search: string = read("Components/CommandPalette/PageSearchIndex.ts");
    const at: number = search.indexOf(`page: PageMap.${PAGE_KEY},`);

    expect(at).toBeGreaterThan(-1);

    const entry: string = search.slice(
      at,
      search.indexOf("},", search.indexOf("settings:", at)),
    );

    expect(entry).toContain(`title: "${PAGE_TITLE}"`);
    expect(entry).toContain("icon: IconProp.Gauge");

    for (const keyword of [
      "alert storm",
      "too many sms",
      "too many calls",
      "rate limit",
    ]) {
      expect(entry).toContain(`"${keyword}"`);
    }

    for (const setting of [
      "Limit SMS and calls per person",
      "Severities that always get through",
    ]) {
      expect(entry).toContain(`"${setting}"`);
    }
  });
});
