import DocsNav, { NavGroup, NavLink } from "../../../FeatureSet/Docs/Utils/Nav";
import {
  SUPPORTED_DOCS_LANGUAGE_CODES,
  getLocalizedNav,
} from "../../../FeatureSet/Docs/Utils/I18n";
import OnCallDutyPolicySchedule from "Common/Models/DatabaseModels/OnCallDutyPolicySchedule";
import OnCallDutyPolicyScheduleLayer from "Common/Models/DatabaseModels/OnCallDutyPolicyScheduleLayer";
import OnCallDutyPolicyScheduleLayerUser from "Common/Models/DatabaseModels/OnCallDutyPolicyScheduleLayerUser";
import OnCallDutyPolicyUserOverride from "Common/Models/DatabaseModels/OnCallDutyPolicyUserOverride";
import Holiday from "Common/Models/DatabaseModels/Holiday";
import HolidayCalendar from "Common/Models/DatabaseModels/HolidayCalendar";
import EventInterval from "Common/Types/Events/EventInterval";
import {
  SCHEDULE_FIRST_LAYER_ROTATION_KEY,
  SCHEDULE_FIRST_LAYER_USERS_KEY,
} from "Common/Types/OnCallDutyPolicy/ScheduleFirstLayer";
import {
  DEFAULT_LAYER_ROTATION_INTERVAL_COUNT,
  DEFAULT_LAYER_ROTATION_INTERVAL_TYPE,
  getDefaultLayerRotation,
  getLayerName,
} from "Common/Types/OnCallDutyPolicy/ScheduleLayerDefaults";
import { MORE_FIELDS_SECTION_TITLE } from "Common/UI/Components/Forms/Utils/AdvancedFormSection";
import ScheduleLayerChanges from "Common/Server/Utils/OnCall/ScheduleLayerChanges";
import { ON_CALL_HOURS_LOOKAHEAD_DAYS } from "Common/Types/OnCallDutyPolicy/ScheduleOnCallHours";
import {
  SCHEDULE_LAYERS_READ_ROUTE,
  SCHEDULE_LAYERS_SAVE_ROUTE,
} from "Common/Types/OnCallDutyPolicy/ScheduleLayersSave";
import {
  menuSections,
  sectionByTitle,
  startsCollapsed,
} from "./DocsDashboardMenus";
import { drawnDashboardLabel } from "./DocsDashboardLabels";
import { describe, expect, it } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * The "On-Call Schedules" docs page against the form, the server and the API
 * it describes.
 *
 * Creating an on-call schedule asks who takes turns, and the people picked
 * become the schedule's first layer. Markdown is not compiled, so nothing
 * else notices when the form's titles, the turn lengths, the "Layer N" name,
 * the side menu entry, the misc data keys or the API routes change. These
 * tests read the sources of truth - the nav, the create form's module, the
 * schedules page, the side menus, the shared layer defaults, the server's
 * keys, the models' routes - and check every language's page still tells the
 * same story, with the words that language's dashboard shows.
 */

const REPO_ROOT: string = path.resolve(__dirname, "../../../..");

const CONTENT_DIR: string = path.resolve(
  __dirname,
  "../../../FeatureSet/Docs/Content",
);

const DOCS_LOCALES_DIR: string = path.resolve(
  __dirname,
  "../../../FeatureSet/Docs/Locales",
);

const DASHBOARD_LOCALES_DIR: string = path.resolve(
  __dirname,
  "../../../FeatureSet/Dashboard/src/Locales",
);

const NAV_GROUP_TITLE: string = "On-Call";
const PAGE_TITLE: string = "On-Call Schedules";
const PAGE_RELATIVE_PATH: string = "on-call/schedules";
const PAGE_URL: string = `/docs/${PAGE_RELATIVE_PATH}`;

const CREATE_FORM_FILE: string =
  "App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleCreateForm.ts";
const SCHEDULES_PAGE_FILE: string =
  "App/FeatureSet/Dashboard/src/Pages/OnCallDuty/OnCallDutySchedules.tsx";
const ON_CALL_SIDE_MENU_FILE: string =
  "App/FeatureSet/Dashboard/src/Pages/OnCallDuty/SideMenu.tsx";
const SCHEDULE_SIDE_MENU_FILE: string =
  "App/FeatureSet/Dashboard/src/Pages/OnCallDuty/OnCallDutySchedule/SideMenu.tsx";
const LAYERS_FILE: string =
  "App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/Layers.tsx";
const PERSON_COLORS_FILE: string =
  "App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/LayerUserColors.ts";
const TIMELINE_MODEL_FILE: string =
  "App/FeatureSet/Dashboard/src/Components/OnCallPolicy/ScheduleTimeline/TimelineModel.ts";
const TIMELINE_PAGE_TITLE: string = "Schedule Timeline";

/*
 * "When someone is away": Skip until... on a person in a layer, the user
 * override form it opens, and what the layer card says when everyone in a
 * layer is away (task oncall-skip-user-until).
 */
const LAYER_USER_FILE: string =
  "App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/LayerUser.tsx";
const LAYER_CARD_FILE: string =
  "App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/LayerCard.tsx";
const SKIP_MODAL_FILE: string =
  "App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/SkipLayerUserModal.tsx";
const OVERRIDE_FORM_FILE: string =
  "App/FeatureSet/Dashboard/src/Components/OnCallPolicy/UserOverrides/UserOverrideForm.ts";

const SKIP_BUTTON: string = "Skip until…";
const ROTATION_COVERS: string = "Next person in the rotation";
const EVERYONE_AWAY: string = "Everyone in this layer is away right now";

// What every language's away section names, by the dashboard's words.
const AWAY_LABELS: Array<string> = [
  "Layers",
  SKIP_BUTTON,
  "Who is away?",
  ROTATION_COVERS,
  "Who covers?",
  "Starts",
  "Ends",
  EVERYONE_AWAY,
  "Schedule Timeline",
  "On-Call",
  "Schedules",
  "User Overrides",
  // Its overlap, said beside the times (#7898), and End Now (#7899).
  "Edit that override",
  "End Now",
];

/*
 * "Layers": changes to who takes turns wait on the page until Save changes
 * (issue #7575) - each label with the file that draws it, so a renamed
 * button fails here rather than leaving the docs naming one nobody sees.
 */
// The question leaving the page asks, every editor's (#7973).
const LEAVE_QUESTION_FILE: string =
  "App/FeatureSet/Dashboard/src/Components/UnsavedChanges/LeaveWithoutSavingQuestion.tsx";
const SAVE_BAR_FILE: string =
  "App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/LayersSaveBar.tsx";

const HELD_CHANGES_LABELS: Array<{ label: string; drawnBy: Array<string> }> = [
  {
    label: "Move layer up (higher priority)",
    drawnBy: [LAYER_CARD_FILE, 'label: "Move layer up (higher priority)"'],
  },
  {
    label: "Move layer down (lower priority)",
    drawnBy: [LAYER_CARD_FILE, 'label: "Move layer down (lower priority)"'],
  },
  { label: "New", drawnBy: [LAYER_USER_FILE, 'text="New"'] },
  { label: "Moved", drawnBy: [LAYER_USER_FILE, 'text="Moved"'] },
  {
    label: "Removed when you save",
    drawnBy: [LAYER_USER_FILE, 'translateText("Removed when you save")'],
  },
  { label: "Undo", drawnBy: [LAYER_USER_FILE, 'translateText("Undo")'] },
  {
    label: "Includes unsaved changes",
    drawnBy: [LAYERS_FILE, 'text="Includes unsaved changes"'],
  },
  { label: "Save changes", drawnBy: [SAVE_BAR_FILE, '"Save changes"'] },
  { label: "Discard", drawnBy: [SAVE_BAR_FILE, 'title="Discard"'] },
  // Saves as the bar does, then leaves (#7402).
  {
    label: "Save Changes",
    drawnBy: [
      LEAVE_QUESTION_FILE,
      'submitButtonText={isSaving ? "Saving..." : "Save Changes"}',
    ],
  },
  {
    label: "Keep Editing",
    drawnBy: [LEAVE_QUESTION_FILE, 'closeButtonText={"Keep Editing"}'],
  },
  {
    label: "Discard Changes",
    drawnBy: [LEAVE_QUESTION_FILE, 'title="Discard Changes"'],
  },
  { label: "Reload layers", drawnBy: [SAVE_BAR_FILE, 'title="Reload layers"'] },
  { label: "Add Layer", drawnBy: [LAYERS_FILE, 'title="Add Layer"'] },
];

const QUESTION: string = "Who takes turns?";
const TURN_LENGTH: string = "Each turn lasts";
const TURN_LENGTHS: Array<string> = ["1 day", "1 week", "2 weeks", "1 month"];

// What every language's first section names, by the dashboard's words.
const FORM_LABELS: Array<string> = [
  PAGE_TITLE,
  "Name",
  QUESTION,
  "Add user",
  "Layers",
  MORE_FIELDS_SECTION_TITLE,
  TURN_LENGTH,
  ...TURN_LENGTHS,
  "Timezone",
  "Description",
  "Labels",
];

/*
 * "Holidays" (#12639): a team's holidays kept once, in a holiday calendar on
 * its own page under On-Call, and picked in a layer - each label with the
 * file that draws it, so a renamed button fails here rather than leaving the
 * docs naming one nobody sees.
 */
const HOLIDAY_CALENDARS_PAGE_FILE: string =
  "App/FeatureSet/Dashboard/src/Pages/OnCallDuty/HolidayCalendars.tsx";
const HOLIDAY_CALENDAR_PAGE_FILE: string =
  "App/FeatureSet/Dashboard/src/Pages/OnCallDuty/HolidayCalendarView.tsx";
const HOLIDAY_LINK_CARD_FILE: string =
  "App/FeatureSet/Dashboard/src/Components/OnCallPolicy/HolidayCalendar/HolidayCalendarLinkCard.tsx";
const LAYER_HOLIDAYS_FIELD_FILE: string =
  "App/FeatureSet/Dashboard/src/Components/OnCallPolicy/HolidayCalendar/LayerHolidaysField.tsx";

const HOLIDAY_LABELS: Array<{ label: string; drawnBy: Array<string> }> = [
  {
    label: "Holiday Calendars",
    drawnBy: [ON_CALL_SIDE_MENU_FILE, 'title: "Holiday Calendars"'],
  },
  {
    label: "Name",
    drawnBy: [HOLIDAY_CALENDARS_PAGE_FILE, 'title: "Name"'],
  },
  {
    label: "First day",
    drawnBy: [HOLIDAY_CALENDAR_PAGE_FILE, 'title: "First day"'],
  },
  {
    label: "Final day",
    drawnBy: [HOLIDAY_CALENDAR_PAGE_FILE, 'title: "Final day"'],
  },
  {
    label: "Calendar Link",
    drawnBy: [HOLIDAY_LINK_CARD_FILE, 'title="Calendar Link"'],
  },
  { label: "Add link", drawnBy: [HOLIDAY_LINK_CARD_FILE, 'title: "Add link"'] },
  {
    label: "Holidays",
    drawnBy: [LAYER_HOLIDAYS_FIELD_FILE, 'translationKey("Holidays")'],
  },
  { label: "Layers", drawnBy: [SCHEDULE_SIDE_MENU_FILE, 'title: "Layers"'] },
  // A layer's settings are saved with the rest, by the bar's Save changes.
  { label: "Save changes", drawnBy: [SAVE_BAR_FILE, '"Save changes"'] },
  {
    label: TIMELINE_PAGE_TITLE,
    drawnBy: [ON_CALL_SIDE_MENU_FILE, `title: "${TIMELINE_PAGE_TITLE}"`],
  },
];

/*
 * The two create buttons the section names: drawn by their tables from the
 * name each gives its rows, "Create" the calendars' and "Add" the holidays'.
 */
const HOLIDAY_CREATE_BUTTONS: Array<{
  label: string;
  drawnBy: Array<string>;
}> = [
  {
    label: "Create Holiday Calendar",
    drawnBy: [HOLIDAY_CALENDARS_PAGE_FILE, 'singularName="Holiday Calendar"'],
  },
  {
    label: "Add Holiday",
    drawnBy: [HOLIDAY_CALENDAR_PAGE_FILE, 'createVerb="Add"'],
  },
];

// The API facts of the Holidays section, in every language.
const HOLIDAY_API_FACTS: Array<string> = [
  apiRoute(new HolidayCalendar().crudApiPath?.toString()),
  apiRoute(new Holiday().crudApiPath?.toString()),
  "`startsOn`",
  "`endsOn`",
  "`2026-12-25`",
  "`calendarUrl`",
  "`holidayCalendarId`",
  "`null`",
];

// The example every language gives: the issue's own, a Danish Christmas.
const HOLIDAY_EXAMPLE_FACTS: Array<string> = [
  "08:00",
  "16:00",
  "Europe/Copenhagen",
  "25",
  "2026",
  "28",
  "(.ics)",
];

/*
 * "On-call hours" (#12654): a schedule that has somebody on call only
 * during its layers' active hours, said by one switch on its Overview - each
 * label with the file that draws it, so a renamed switch or pill fails here
 * rather than leaving the docs naming one nobody sees.
 */
const SCHEDULE_OVERVIEW_FILE: string =
  "App/FeatureSet/Dashboard/src/Pages/OnCallDuty/OnCallDutySchedule/Index.tsx";
const ON_CALL_HOURS_COPY_FILE: string =
  "App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/ScheduleOnCallHoursCopy.ts";
const FINAL_SCHEDULE_SUMMARY_FILE: string =
  "App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/FinalScheduleSummary.tsx";
const TIMELINE_ROW_FILE: string =
  "App/FeatureSet/Dashboard/src/Components/OnCallPolicy/ScheduleTimeline/TimelineRow.tsx";
const WAITING_RUN_LINE_FILE: string =
  "App/FeatureSet/Dashboard/src/Components/OnCallPolicy/ExecutionLogs/WaitingRunLine.tsx";
const LAYER_CONFIG_FORM_FILE: string =
  "App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/LayerConfigForm.tsx";
const RUN_STATUS_FILE: string =
  "Common/Types/OnCallDutyPolicy/OnCallDutyPolicyStatus.ts";
const RESTRICTION_FIELD_FILE: string =
  "App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/RestrictionTimesFieldElement.tsx";

/*
 * A layer's fields, as its form draws them (#13777): the table named fields
 * the form no longer has (Rotation starts at, First hand-off time) and the
 * radios Active hours lost (No Restrictions). The choices of Active hours
 * are one row: 24/7, the presets and Custom, which opens the times of the
 * day or of the week.
 */
const LAYER_FIELD_LABELS: Array<{ label: string; drawnBy: Array<string> }> = [
  {
    label: "Layer name",
    drawnBy: [LAYER_CONFIG_FORM_FILE, 'title="Layer name"'],
  },
  { label: "Cadence", drawnBy: [LAYER_CONFIG_FORM_FILE, 'title="Cadence"'] },
  {
    label: "Daily",
    drawnBy: [LAYER_CONFIG_FORM_FILE, 'translationKey("Daily")'],
  },
  {
    label: "Weekly",
    drawnBy: [LAYER_CONFIG_FORM_FILE, 'translationKey("Weekly")'],
  },
  {
    label: "Custom",
    drawnBy: [LAYER_CONFIG_FORM_FILE, 'translationKey("Custom")'],
  },
  {
    label: "Rotate every",
    drawnBy: [LAYER_CONFIG_FORM_FILE, 'title="Rotate every"'],
  },
  {
    label: "Handoff day and time",
    drawnBy: [
      LAYER_CONFIG_FORM_FILE,
      'title={showHandOffDay ? "Handoff day and time" : "Handoff time"}',
    ],
  },
  {
    label: "Handoff time",
    drawnBy: [
      LAYER_CONFIG_FORM_FILE,
      'title={showHandOffDay ? "Handoff day and time" : "Handoff time"}',
    ],
  },
  {
    label: "Active hours",
    drawnBy: [
      LAYER_CONFIG_FORM_FILE,
      'translator.translateText("Active hours")',
    ],
  },
  {
    label: "24/7",
    drawnBy: [RESTRICTION_FIELD_FILE, 'translationKey("24/7")'],
  },
  {
    label: "Business hours (Mon–Fri, 9:00–17:00)",
    drawnBy: [
      RESTRICTION_FIELD_FILE,
      'translationKey("Business hours (Mon–Fri, 9:00–17:00)")',
    ],
  },
  {
    label: "Weeknights & weekends",
    drawnBy: [
      RESTRICTION_FIELD_FILE,
      'translationKey("Weeknights & weekends")',
    ],
  },
  {
    label: "Weekdays only",
    drawnBy: [RESTRICTION_FIELD_FILE, 'translationKey("Weekdays only")'],
  },
  {
    label: "Specific Times of the Day",
    drawnBy: [
      RESTRICTION_FIELD_FILE,
      'translator.translateText("Specific Times of the Day")',
    ],
  },
  {
    label: "Specific Times of the Week",
    drawnBy: [
      RESTRICTION_FIELD_FILE,
      'translator.translateText("Specific Times of the Week")',
    ],
  },
  {
    label: "Effective from",
    drawnBy: [LAYER_CONFIG_FORM_FILE, 'title="Effective from"'],
  },
];

// Names the layer form no longer draws.
const RETIRED_LAYER_FIELD_LABELS: Array<string> = [
  "Rotation starts at",
  "First hand-off time",
  "Restrictions",
  "No Restrictions",
];

const ON_CALL_HOURS_LABELS: Array<{ label: string; drawnBy: Array<string> }> = [
  {
    label: "Overview",
    drawnBy: [SCHEDULE_SIDE_MENU_FILE, 'title: "Overview"'],
  },
  {
    label: "Only during the layers' active hours",
    drawnBy: [
      ON_CALL_HOURS_COPY_FILE,
      `switchTitle: translationKey("Only during the layers' active hours")`,
    ],
  },
  {
    label: "On-Call Hours",
    drawnBy: [
      ON_CALL_HOURS_COPY_FILE,
      'cardTitle: translationKey("On-Call Hours")',
    ],
  },
  {
    label: "Active hours",
    drawnBy: [
      LAYER_CONFIG_FORM_FILE,
      'translator.translateText("Active hours")',
    ],
  },
  {
    label: "Holidays",
    drawnBy: [LAYER_HOLIDAYS_FIELD_FILE, 'translationKey("Holidays")'],
  },
  {
    label: "Off hours",
    drawnBy: [
      FINAL_SCHEDULE_SUMMARY_FILE,
      'translator.translateText("Off hours")',
    ],
  },
  {
    label: TIMELINE_PAGE_TITLE,
    drawnBy: [ON_CALL_SIDE_MENU_FILE, `title: "${TIMELINE_PAGE_TITLE}"`],
  },
  {
    label: PAGE_TITLE,
    drawnBy: [ON_CALL_SIDE_MENU_FILE, `title: "${PAGE_TITLE}"`],
  },
  { label: "Waiting", drawnBy: [RUN_STATUS_FILE, 'Waiting = "Waiting"'] },
  { label: "Layers", drawnBy: [SCHEDULE_SIDE_MENU_FILE, 'title: "Layers"'] },
];

// The sections the tests read by place: the new one before the API's.
const ON_CALL_HOURS_SECTION: number = 4;
const API_SECTION: number = 5;

// The office of the issue, in every language.
const ON_CALL_HOURS_EXAMPLE_FACTS: Array<string> = [
  "08:00",
  "16:00",
  String(ON_CALL_HOURS_LOOKAHEAD_DAYS),
];

// The API of a schedule's on-call hours, in every language.
const ON_CALL_HOURS_API_FACTS: Array<string> = [
  "`coversOnlyActiveHours`",
  "`false`",
  "`true`",
  "`rosterOffHoursUntil`",
];

// Persian pages write their numbers in Persian digits: read them as Latin ones.
function withLatinDigits(text: string): string {
  return text.replace(/[\u06F0-\u06F9]/g, (digit: string): string => {
    return String(digit.charCodeAt(0) - 0x06f0);
  });
}

const ROTATION_EXAMPLE: string =
  '`{"_type": "Recurring", "value": {"intervalType": "Week", "intervalCount": 1}}`';

function readRepoFile(relative: string): string {
  return fs.readFileSync(path.join(REPO_ROOT, relative), "utf8");
}

function readPage(lang: string): string {
  return fs.readFileSync(
    path.join(CONTENT_DIR, lang, `${PAGE_RELATIVE_PATH}.md`),
    "utf8",
  );
}

function readDocsLocale(lang: string): { navLinks: Record<string, string> } {
  return JSON.parse(
    fs.readFileSync(path.join(DOCS_LOCALES_DIR, `${lang}.json`), "utf8"),
  );
}

// The words a language's dashboard shows: English where it has none.
function readDashboardLocale(lang: string): Record<string, string> {
  const locale: Record<string, string> = JSON.parse(
    fs.readFileSync(path.join(DASHBOARD_LOCALES_DIR, `${lang}.json`), "utf8"),
  );

  return new Proxy(locale, {
    get: (target: Record<string, string>, key: string): string => {
      return target[key] || key;
    },
  });
}

// The page's "## " sections, by heading, with their text.
function sections(markdown: string): Array<{ heading: string; body: string }> {
  const found: Array<{ heading: string; body: string }> = [];

  for (const part of markdown.split(/^## /m).slice(1)) {
    const newline: number = part.indexOf("\n");

    found.push({
      heading: part.slice(0, newline).trim(),
      body: part.slice(newline + 1),
    });
  }

  return found;
}

function apiRoute(path: string | undefined): string {
  return `\`/api${String(path)}\``;
}

const SCHEDULES_ROUTE: string = apiRoute(
  new OnCallDutyPolicySchedule().crudApiPath?.toString(),
);
const LAYERS_ROUTE: string = apiRoute(
  new OnCallDutyPolicyScheduleLayer().crudApiPath?.toString(),
);
const LAYER_USERS_ROUTE: string = apiRoute(
  new OnCallDutyPolicyScheduleLayerUser().crudApiPath?.toString(),
);
const USER_OVERRIDES_ROUTE: string = apiRoute(
  new OnCallDutyPolicyUserOverride().crudApiPath?.toString(),
);

/*
 * Saving a schedule's layers in one call (#9038): the read that answers the
 * layers as a save that changes nothing, and the save, under the schedule's
 * own path.
 */
const SCHEDULE_ROUTE_FOR_ID: (route: string) => string = (
  route: string,
): string => {
  return `\`${String(new OnCallDutyPolicySchedule().crudApiPath?.toString())}${route.replace(":id", "<schedule-id>")}\``;
};
const LAYERS_READ_ROUTE: string = SCHEDULE_ROUTE_FOR_ID(
  SCHEDULE_LAYERS_READ_ROUTE,
).replace("`", "`GET /api");
const LAYERS_SAVE_ROUTE: string = SCHEDULE_ROUTE_FOR_ID(
  SCHEDULE_LAYERS_SAVE_ROUTE,
).replace("`", "`POST /api");
const SAVE_LAYERS_FACTS: Array<string> = [
  LAYERS_READ_ROUTE,
  LAYERS_SAVE_ROUTE,
  "`layerUserId`",
  "`userId`",
  "`deletedLayerIds`",
  "`basedOnVersion`",
  "409",
  "`oneuptime_on_call_schedule_layers`",
];

// The API facts of the away section: a user override with nobody to cover.
const AWAY_API_FACTS: Array<string> = [
  USER_OVERRIDES_ROUTE,
  "`routeAlertsToUserId`",
  "`overrideUserId`",
  "`startsAt`",
  "`endsAt`",
];

/*
 * A weekly window is on call on the days it names (#11455): the API facts of
 * it, in every language - its keys, the refusal's status, the weekly example
 * as code, the time zone change's keys and the year restictionType in
 * answers ends (#11456).
 */
const WEEKLY_WINDOW_API_FACTS: Array<string> = [
  "`startDay`",
  "`endDay`",
  "`startTime`",
  "`endTime`",
  "`400`",
  "`timezone`",
  "`startsAt`",
  "`handOffTime`",
  "`restictionType`",
  "2027",
  '"weeklyRestrictionTimes": [{',
  '"startDay": "Monday",',
  '"endDay": "Friday",',
];

/*
 * The labels the Layers section names a window to check by, as the
 * dashboard draws them: the pill on its card and the button that saves it,
 * the Layers page's Save changes (a layer has no Save Layer button of its
 * own since the page saves every change at once).
 */
const WEEKLY_WINDOW_LABELS: Array<string> = [
  "Specific Times of the Week",
  "Active hours to check",
  "Save changes",
];

const ENGLISH: string = readPage("en");

function onCallGroup(): NavGroup {
  const group: NavGroup | undefined = DocsNav.find((candidate: NavGroup) => {
    return candidate.title === NAV_GROUP_TITLE;
  });

  if (!group) {
    throw new Error("No On Call nav group");
  }

  return group;
}

describe("the On-Call Schedules docs page", () => {
  describe("in the nav", () => {
    it("is linked from the On Call group, right after the escalation rules", () => {
      const links: Array<NavLink> = onCallGroup().links;

      // The overview, the policies and their escalation rules come first.
      expect(links[0]?.title).toBe("On-Call Overview");
      expect(links[1]?.title).toBe("On-Call Policies");
      expect(links[2]?.title).toBe("Escalation Rules");
      expect(links[3]).toEqual({ title: PAGE_TITLE, url: PAGE_URL });
      expect(
        links.filter((link: NavLink): boolean => {
          return link.url === PAGE_URL;
        }),
      ).toHaveLength(1);
    });

    it.each(SUPPORTED_DOCS_LANGUAGE_CODES)(
      "is named in %s, and the page is titled as its link",
      (lang: string) => {
        const title: string | undefined =
          readDocsLocale(lang).navLinks[PAGE_TITLE];

        expect(typeof title).toBe("string");
        expect(title!.trim().length).toBeGreaterThan(0);

        if (lang !== "en") {
          expect(title).not.toBe(PAGE_TITLE);
        }

        // As the dashboard's side menu names the page in that language.
        expect(title).toBe(readDashboardLocale(lang)[PAGE_TITLE]);

        const localized: Array<string> = getLocalizedNav(lang).flatMap(
          (group: { links: Array<{ title: string; url: string }> }) => {
            return group.links
              .filter((link: { url: string }): boolean => {
                return link.url.endsWith(PAGE_RELATIVE_PATH);
              })
              .map((link: { title: string }): string => {
                return link.title;
              });
          },
        );

        expect(localized).toEqual([title]);
        expect(readPage(lang).split("\n")[0]).toBe(`# ${title}`);
      },
    );
  });

  describe("in English", () => {
    const pageSections: Array<{ heading: string; body: string }> =
      sections(ENGLISH);

    it("has its six sections and its next steps, in order", () => {
      expect(
        pageSections.map((section: { heading: string }): string => {
          return section.heading;
        }),
      ).toEqual([
        "Who takes turns",
        "Layers",
        "When someone is away",
        "Holidays",
        "On-call hours",
        "Creating schedules with the API or Terraform",
        "Next steps",
      ]);
    });

    it("names the question and the fields the create form draws", () => {
      const form: string = readRepoFile(CREATE_FORM_FILE);
      const first: string = pageSections[0]!.body;

      for (const title of [
        "Name",
        QUESTION,
        TURN_LENGTH,
        "Timezone",
        "Description",
      ]) {
        expect(form).toContain(`title: "${title}"`);
        expect(first).toContain(`**${title}**`);
      }

      expect(form).toContain('translationKey("Add user")');
      expect(first).toContain("**Add user**");

      for (const length of TURN_LENGTHS) {
        expect(form).toContain(`translationKey("${length}")`);
        expect(first).toContain(`**${length}**`);
      }

      expect(first).toContain("**Labels**");
      expect(first).toContain(`**${MORE_FIELDS_SECTION_TITLE}**`);
    });

    it("sends readers to the side menu entries the dashboard really has", () => {
      expect(readRepoFile(ON_CALL_SIDE_MENU_FILE)).toContain(
        `title: "${PAGE_TITLE}"`,
      );
      expect(readRepoFile(SCHEDULE_SIDE_MENU_FILE)).toContain(
        'title: "Layers"',
      );
      expect(pageSections[0]!.body).toContain(`**${PAGE_TITLE}** page`);
      expect(pageSections[0]!.body).toContain("**Layers** page");
    });

    it("states the first layer the server makes: Layer 1, a week per person, around the clock", () => {
      const first: string = pageSections[0]!.body;

      expect(getLayerName(1)).toBe("Layer 1");
      expect(first).toContain(`**${getLayerName(1)}**`);
      expect(first).toContain("on call around the clock");

      expect(DEFAULT_LAYER_ROTATION_INTERVAL_TYPE).toBe(EventInterval.Week);
      expect(DEFAULT_LAYER_ROTATION_INTERVAL_COUNT).toBe(1);
      expect(first).toContain("**1 week** unless you change it");
      expect(first).toContain(
        "each person is on call for a week, then the next one takes over",
      );
    });

    it("says where a new schedule opens, as the schedules page sends it there", () => {
      expect(readRepoFile(SCHEDULES_PAGE_FILE)).toContain(
        "PageMap.ON_CALL_DUTY_SCHEDULE_VIEW_LAYERS",
      );
      expect(pageSections[0]!.body).toContain(
        "The new schedule then opens on its **Layers** page",
      );
    });

    it("says the question is optional, and what an empty one means", () => {
      const first: string = pageSections[0]!.body;

      expect(first).toContain(`**${QUESTION}** is optional`);
      expect(first).toContain("puts nobody on call until you add a layer");
    });

    it("names a layer's fields as its form draws them (#13777)", () => {
      const layers: string = pageSections[1]!.body;

      for (const entry of LAYER_FIELD_LABELS) {
        expect({
          label: entry.label,
          named: layers.includes(`**${entry.label}**`),
          drawn: readRepoFile(entry.drawnBy[0]!).includes(entry.drawnBy[1]!),
        }).toEqual({ label: entry.label, named: true, drawn: true });
      }

      for (const retired of RETIRED_LAYER_FIELD_LABELS) {
        expect({ retired, named: layers.includes(`**${retired}**`) }).toEqual({
          retired,
          named: false,
        });
      }

      // The radio for around the clock is gone; 24/7 is that choice.
      expect(readRepoFile(RESTRICTION_FIELD_FILE)).not.toContain(
        'translateText("No Restrictions")',
      );
    });

    it("says a schedule with no layers opens on Layer 1, saved only by Save changes (#13777)", () => {
      const first: string = pageSections[0]!.body;

      expect(first).toContain(
        `That page opens with **${getLayerName(1)}** ready to fill in, and nothing is saved until you click **Save changes**.`,
      );

      // Staged in the page's draft, and left out of Save while untouched.
      const layersSource: string = readRepoFile(LAYERS_FILE);
      expect(layersSource).toContain("stageStarterLayer(saved.timezone)");
      expect(layersSource).toContain("untouchedStarterLayerId");
    });

    it("says Add Layer starts a layer the same way", () => {
      expect(readRepoFile(LAYERS_FILE)).toContain('title="Add Layer"');
      expect(pageSections[1]!.body).toContain(
        "**Add Layer** adds a layer that starts the way the first one does: on call from now, each person for a week, around the clock.",
      );
    });

    it("says changes to who takes turns wait for Save changes, with the controls the page draws", () => {
      const layers: string = pageSections[1]!.body;

      for (const entry of HELD_CHANGES_LABELS) {
        expect({
          label: entry.label,
          named: layers.includes(`**${entry.label}**`),
          drawn: readRepoFile(entry.drawnBy[0]!).includes(entry.drawnBy[1]!),
        }).toEqual({ label: entry.label, named: true, drawn: true });
      }

      // The arrows are on the layer's card, not in a menu.
      expect(layers).toContain("use the arrows on a layer's card");
      expect(layers).not.toContain("in a layer's menu");

      for (const sentence of [
        "Changes to who takes turns wait until you save them",
        "**Save changes** saves every change at once.",
        "Who is on call is then worked out once, for the layers as saved",
        "**Discard** puts the layers back as they were last saved.",
        "Leaving the page before you save asks first",
        "If someone else changed the layers after you opened the page, your changes are not saved over theirs.",
        "A layer added with **Add Layer**, and a change to a layer's settings, wait for **Save changes** too.",
      ]) {
        expect(layers).toContain(sentence);
      }

      // A new layer is in the draft until Save changes, as every other change is.
      expect(layers).not.toContain("adds its layer at once");
    });

    it("says each person has a colour of their own, as the layer cards and the timeline both draw it", () => {
      const layers: string = pageSections[1]!.body;

      expect(layers).toContain(
        "Each person has a colour of their own, so you can follow them at a glance",
      );
      expect(layers).toContain(`**${TIMELINE_PAGE_TITLE}**`);
      expect(layers).toContain(
        "On a schedule of up to eight people, no two share a colour, and adding someone to it never changes anyone else's.",
      );
      expect(layers).not.toContain("keeps one colour everywhere");

      /*
       * One colour rule, that colours a page's people together from eight
       * colours, by who joined first (#13789) - and the timeline asks it too.
       */
      const personColors: string = readRepoFile(PERSON_COLORS_FILE);

      expect(personColors).toMatch(
        /export const ON_CALL_PERSON_COLORS: ReadonlyArray<PersonColor> = \[(\s*\{ color: "#[0-9a-f]{6}", ink: \w+ \},){8}\s*\];/,
      );
      expect(personColors).toContain(
        "public extend(request: PersonColorRequest)",
      );
      expect(readRepoFile(TIMELINE_MODEL_FILE)).toContain(
        "OnCallScheduleLayer/LayerUserColors",
      );
    });

    it("says how to skip someone who is away, with the button and the form the layer draws", () => {
      const away: string = pageSections[2]!.body;

      // The button on a person's row in a layer, and the dialog it opens.
      expect(readRepoFile(LAYER_USER_FILE)).toContain(
        `translateText("${SKIP_BUTTON}")`,
      );
      expect(readRepoFile(SKIP_MODAL_FILE)).toContain(
        "getUserOverrideFormFields",
      );
      expect(away).toContain(`click **${SKIP_BUTTON}** beside their name`);

      // The form's questions, with the rotation covering until someone is picked.
      const form: string = readRepoFile(OVERRIDE_FORM_FILE);
      for (const title of ["Who is away?", "Who covers?", "Starts", "Ends"]) {
        expect(form).toContain(`"${title}"`);
        expect(away).toContain(`**${title}**`);
      }
      // What the cover picker says while nobody is picked.
      expect(form).toContain(`"${ROTATION_COVERS}"`);
      expect(form).toContain("whenNobodyPicked");
      expect(away).toContain(
        `**${ROTATION_COVERS}** under **Who covers?** and **Starts** at now`,
      );

      // What the layer card says when nobody in a layer is left.
      expect(readRepoFile(LAYER_CARD_FILE)).toContain(`"${EVERYONE_AWAY}"`);
      expect(away).toContain(`**${EVERYONE_AWAY}**`);

      // The rotation does not move, and lower layers take over.
      expect(away).toContain("Nobody else's turns move");
      expect(away).toContain("the layers below it take over");

      /*
       * Where it is listed - in On-Call's Schedules section since #9701,
       * which is open, named in the path so the reader finds it beside the
       * schedules - and that it reaches every policy.
       */
      const sideMenu: string = readRepoFile(ON_CALL_SIDE_MENU_FILE);
      expect(
        sectionByTitle(menuSections(sideMenu), "Schedules").items,
      ).toContain("User Overrides");
      expect(
        sectionByTitle(menuSections(sideMenu), "Advanced").items,
      ).not.toContain("User Overrides");
      expect(startsCollapsed(sideMenu, "Schedules")).toBe(false);
      expect(away).toContain(
        "**On-Call** > **Schedules** > **User Overrides**",
      );
      expect(away).toContain("applies to every on-call policy");
    });

    it("gives the API of a skip: a user override created without anyone to cover", () => {
      const away: string = pageSections[2]!.body;

      for (const fact of AWAY_API_FACTS) {
        expect({ fact, found: away.includes(fact) }).toEqual({
          fact,
          found: true,
        });
      }

      // Nobody to cover is allowed: the column is optional.
      const column: { required?: boolean | undefined } =
        new OnCallDutyPolicyUserOverride().getTableColumnMetadata(
          "routeAlertsToUserId",
        );
      expect(column.required).toBe(false);
    });

    it("gives the API: the routes, the misc data keys the server reads and the rotation's shape", () => {
      const api: string = pageSections[API_SECTION]!.body;

      for (const fact of [
        SCHEDULES_ROUTE,
        LAYERS_ROUTE,
        LAYER_USERS_ROUTE,
        "`miscDataProps`",
        `\`${SCHEDULE_FIRST_LAYER_USERS_KEY}\``,
        `\`${SCHEDULE_FIRST_LAYER_ROTATION_KEY}\``,
        "`rotation`",
        ROTATION_EXAMPLE,
        "Terraform's schedule resource does not send them",
        // As OnCallDutyPolicyScheduleLayerService gives a layer sent without one.
        "hands off every week",
        // A layer's active hours, under either spelling of its type (#11269).
        "`restrictionType`",
        "`restictionType`",
        "is refused with a `400` that names the key",
      ]) {
        expect({ fact, found: api.includes(fact) }).toEqual({
          fact,
          found: true,
        });
      }

      // The example is the default rotation, as it is written down.
      expect(ROTATION_EXAMPLE).toContain(
        `"intervalType": "${getDefaultLayerRotation().intervalType}"`,
      );
      expect(ROTATION_EXAMPLE).toContain(
        `"intervalCount": ${getDefaultLayerRotation().intervalCount.toNumber()}`,
      );
    });

    /*
     * A change written row by row through the API is told once its writes
     * are quiet (#7813): the page says how long, as the server waits it.
     */
    it("gives the API that saves a schedule's layers in one call, all or nothing, held to the version read", () => {
      const api: string = pageSections[API_SECTION]!.body;

      for (const fact of SAVE_LAYERS_FACTS) {
        expect({ fact, found: api.includes(fact) }).toEqual({
          fact,
          found: true,
        });
      }

      expect(LAYERS_READ_ROUTE).toBe(
        "`GET /api/on-call-duty-policy-schedule/<schedule-id>/layers`",
      );
      expect(LAYERS_SAVE_ROUTE).toBe(
        "`POST /api/on-call-duty-policy-schedule/<schedule-id>/save-layers`",
      );
      expect(api).toContain("A save is written all or nothing");
      expect(api).toContain("as the **Layers** page's **Save changes** does");
      // The example sends what the read answers, changed.
      for (const key of [
        '"basedOnVersion"',
        '"layers"',
        '"layerId"',
        '"users"',
        '"layerUserId"',
        '"deletedLayerIds"',
      ]) {
        expect(api).toContain(key);
      }
    });

    it("says End Now brings someone back early, and that the form says an overlap as the times are picked", () => {
      const away: string = pageSections[2]!.body;

      expect(away).toContain(
        "the form says so beside the times as you pick them, with **Edit that override** to change that one instead",
      );
      expect(readRepoFile(SKIP_MODAL_FILE)).toContain(
        "<UserOverrideOverlapNotice",
      );
      expect(away).toContain(
        "and with the schedule's user overrides on its **Layers** page, where **End Now** brings them back early",
      );
      expect(
        readRepoFile(
          "App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/ActiveOverridesCard.tsx",
        ),
      ).toContain("title={USER_OVERRIDE_END_NOW_ACTION}");
    });

    it("REGRESSION #11455: says a weekly window is on call on the days it names, and what a write, the upgrade and a new time zone do", () => {
      const layers: string = pageSections[1]!.body;
      const api: string = pageSections[API_SECTION]!.body;

      expect(layers).toContain("the days it shows are the days it is on call");
      expect(layers).toContain(
        "is marked **Active hours to check** on its layer",
      );
      expect(layers).toContain("**Save changes** keeps it there");
      // No layer has a Save Layer button: a new layer and its settings wait for Save changes.
      expect(layers).not.toContain("**Save Layer**");
      expect(layers).toContain(
        "A layer added with **Add Layer**, and a change to a layer's settings, wait for **Save changes** too.",
      );

      for (const fact of [
        ...WEEKLY_WINDOW_API_FACTS,
        "is on call on the days it names: its `startTime` and `endTime` must fall on its `startDay` and `endDay` in the schedule's time zone",
        "is refused with a `400` that names the window",
        "A day left out is the day its time falls on.",
        "A window sent back exactly as the layer holds it is not judged again",
        "a time is refused only when it falls on its day in no time zone",
        "onto the days it names at the same time of day",
        "is left as it pages and marked **Active hours to check**",
        "moves its layers' `startsAt`, `handOffTime` and `restrictionTimes` to the new zone's clock",
        "keeps the moments as they are",
      ]) {
        expect({ fact, found: api.includes(fact) }).toEqual({
          fact,
          found: true,
        });
      }
    });

    it("REGRESSION #11456: says restictionType in answers is deprecated, and when answers stop carrying it", () => {
      const api: string = pageSections[API_SECTION]!.body;

      expect(api).toContain(
        "`restictionType` in answers is deprecated: answers carry it until the first major version released on or after 1 June 2027, and writes will always read it. Write `restrictionType`.",
      );
      // The date the code's deprecation names.
      expect(
        readRepoFile("Common/Types/OnCallDutyPolicy/RestrictionTimes.ts"),
      ).toContain("The first major version released on or after 1 June 2027");
    });

    it("says changing the time zone keeps every time as it reads, as the server does", () => {
      const first: string = pageSections[0]!.body;

      expect(first).toContain(
        "Changing it later keeps every time as it reads: a 09:00 hand-off stays at 09:00, and a window on Monday stays on Monday.",
      );
      expect(
        readRepoFile(
          "Common/Server/Services/OnCallDutyPolicyScheduleService.ts",
        ),
      ).toContain("A NEW TIME ZONE KEEPS EVERY TIME ON THE CLOCK (#11455).");
    });

    it("says how to keep a team's holidays once, with the menu, the buttons and the fields the pages draw (#12639)", () => {
      const holidays: string = pageSections[3]!.body;

      for (const entry of [...HOLIDAY_LABELS, ...HOLIDAY_CREATE_BUTTONS]) {
        expect(readRepoFile(entry.drawnBy[0]!)).toContain(entry.drawnBy[1]!);
        expect({
          label: entry.label,
          found: holidays.includes(`**${entry.label}**`),
        }).toEqual({ label: entry.label, found: true });
      }

      // Its page is in On-Call's open Schedules section, beside the schedules.
      const sideMenu: string = readRepoFile(ON_CALL_SIDE_MENU_FILE);
      expect(
        sectionByTitle(menuSections(sideMenu), "Schedules").items,
      ).toContain("Holiday Calendars");
      expect(startsCollapsed(sideMenu, "Schedules")).toBe(false);
      expect(holidays).toContain("Go to **On-Call** > **Holiday Calendars**");

      // The layer's choice of none, as its menu draws it, in the Layers table.
      expect(readRepoFile(LAYER_HOLIDAYS_FIELD_FILE)).toContain(
        'translationKey("None: on call on holidays too")',
      );
      expect(pageSections[1]!.body).toContain(
        "| **Holidays** | A holiday calendar whose holidays the layer is off on, or **None: on call on holidays too**.",
      );

      // What a holiday does, as the engine does it (LayerUtilHolidays).
      expect(holidays).toContain(
        "from the start of the day to its end on the schedule's clock, nobody in the layer is on call",
      );
      expect(holidays).toContain("The layers below it take over");
      expect(holidays).toContain("a holiday moves nobody's turn");
      expect(holidays).toContain(
        "Someone who joins the layer later is off on the holidays at once",
      );
      expect(holidays).toContain(
        "OneUptime reads it at once and every day after that",
      );
      expect(holidays).toContain("never shown again");

      // The issue's example, which the engine's tests work through.
      expect(holidays).toContain(
        "a layer on call Monday to Friday from 08:00 to 16:00 in Europe/Copenhagen, off on a calendar with 25 December in it, has nobody on call on Friday 25 December 2026, and is on call again from 08:00 on Monday 28 December",
      );
      expect(holidays).toContain("(/docs/alerts/settings)");
      expect(holidays).toContain("(/docs/incidents/settings)");
    });

    it("gives the API of holiday calendars: their routes, a holiday's dates, the write-only link and a layer's calendar (#12639)", () => {
      const api: string = pageSections[API_SECTION]!.body;

      for (const fact of HOLIDAY_API_FACTS) {
        expect({ fact, found: api.includes(fact) }).toEqual({
          fact,
          found: true,
        });
      }

      expect(new HolidayCalendar().crudApiPath?.toString()).toBe(
        "/holiday-calendar",
      );
      expect(new Holiday().crudApiPath?.toString()).toBe("/holiday");

      // The link is written, and never read back: no one may read the column.
      expect(
        new HolidayCalendar().getColumnAccessControlFor("calendarUrl")?.read,
      ).toEqual([]);
      expect(api).toContain("can be written but is never read back");

      // A layer's calendar is optional: null puts it on call on holidays again.
      expect(
        new OnCallDutyPolicyScheduleLayer().getTableColumnMetadata(
          "holidayCalendarId",
        ).required,
      ).toBe(false);
    });

    it("says a change made through the API is told once, after the quiet period the server waits", () => {
      const api: string = pageSections[API_SECTION]!.body;

      expect(api).toContain(
        "is told as one change: who is on call is worked out once the layers have had no change for half a minute",
      );
      expect(api).toContain("hears it once, not once for each layer or person");
      expect(api).toContain(
        "Pages go to whoever the layers put on call as soon as each change is saved.",
      );
      expect(ScheduleLayerChanges.QUIET_PERIOD_IN_SECONDS).toBe(30);
    });

    it("REGRESSION #12654: says how a schedule covers only its layers' active hours, with the switch the Overview draws", () => {
      const hours: string = pageSections[ON_CALL_HOURS_SECTION]!.body;

      for (const entry of ON_CALL_HOURS_LABELS) {
        expect(readRepoFile(entry.drawnBy[0]!)).toContain(entry.drawnBy[1]!);
        expect({
          label: entry.label,
          found: hours.includes(`**${entry.label}**`),
        }).toEqual({ label: entry.label, found: true });
      }

      // The card and its switch are the schedule's Overview's.
      const overview: string = readRepoFile(SCHEDULE_OVERVIEW_FILE);
      expect(overview).toContain(
        "cardTitle={ScheduleOnCallHoursCopy.cardTitle}",
      );
      expect(overview).toContain("title={ScheduleOnCallHoursCopy.switchTitle}");

      // Off hours, as the timeline's row and the schedules list say it too.
      expect(readRepoFile(TIMELINE_ROW_FILE)).toContain(
        'translator.translateText("Off hours")',
      );
      expect(readRepoFile(SCHEDULES_PAGE_FILE)).toContain('text="Off hours"');

      // The issue's office: every evening and weekend was called a gap.
      expect(hours).toContain(
        "whose layers are active Monday to Friday from 08:00 to 16:00, that makes every evening and weekend a gap",
      );

      // Off for every schedule there is, and saved when it is switched.
      expect(
        new OnCallDutyPolicySchedule().getTableColumnMetadata(
          "coversOnlyActiveHours",
        ).defaultValue,
      ).toBe(false);
      expect(hours).toContain(
        "it is off for every schedule until you turn it on",
      );
      expect(hours).toContain("It is saved as soon as you switch it");

      // What the hours are: the layers' windows, from their start, off their holidays.
      expect(hours).toContain(
        "the hours at least one of its layers is active: each layer's **Active hours**, from when the layer starts, leaving out its **Holidays**",
      );

      // A gap inside the hours is still one.
      expect(hours).toContain(
        "A gap inside the on-call hours is still a gap, and is warned of as before.",
      );
    });

    it("REGRESSION #12654: says a page that reaches nobody in off hours waits for the hours, and pages from the first rule", () => {
      const hours: string = pageSections[ON_CALL_HOURS_SECTION]!.body;

      expect(hours).toContain("No page is dropped because of off hours.");
      expect(hours).toContain(
        "its run waits as **Waiting**, says when paging starts, and pages again from the first escalation rule when the schedule's on-call hours begin",
      );
      expect(hours).toContain(
        "If the incident or alert is acknowledged or resolved first, the run ends without paging.",
      );
      expect(hours).toContain("A test page does not wait");

      // The run's status line, as the Execution Logs draw it.
      expect(readRepoFile(WAITING_RUN_LINE_FILE)).toContain(
        '"Waiting for on-call hours. Paging starts {{time}}."',
      );

      // Hours further off than paging looks are no off hours.
      expect(hours).toContain(
        `On-call hours that do not begin again within ${ON_CALL_HOURS_LOOKAHEAD_DAYS} days are not off hours`,
      );
    });

    it("REGRESSION #12654: gives the API of a schedule's on-call hours: the switch's column, and the read-only moment they begin", () => {
      const api: string = pageSections[API_SECTION]!.body;

      for (const fact of ON_CALL_HOURS_API_FACTS) {
        expect({ fact, found: api.includes(fact) }).toEqual({
          fact,
          found: true,
        });
      }

      // The moment the hours begin is written by OneUptime only.
      const access: { create: Array<unknown>; update: Array<unknown> } =
        new OnCallDutyPolicySchedule().getColumnAccessControlFor(
          "rosterOffHoursUntil",
        ) as { create: Array<unknown>; update: Array<unknown> };

      expect(access.create).toEqual([]);
      expect(access.update).toEqual([]);
      expect(api).toContain("`rosterOffHoursUntil` is read-only");
    });
  });

  /*
   * Each translation has the same six sections, names the form, the away
   * section's, the holidays section's and the on-call hours section's
   * controls with the words that language's dashboard shows, and gives the
   * same API facts.
   */
  describe("in every docs language", () => {
    it("is mirrored in every docs language", () => {
      for (const lang of SUPPORTED_DOCS_LANGUAGE_CODES) {
        expect({
          lang,
          exists: fs.existsSync(
            path.join(CONTENT_DIR, lang, `${PAGE_RELATIVE_PATH}.md`),
          ),
        }).toEqual({ lang, exists: true });
      }
    });

    it.each(SUPPORTED_DOCS_LANGUAGE_CODES)(
      "%s tells the same story",
      (lang: string) => {
        const page: string = readPage(lang);
        const dashboard: Record<string, string> = readDashboardLocale(lang);
        const pageSections: Array<{ heading: string; body: string }> =
          sections(page);

        expect(pageSections).toHaveLength(7);

        // One title, six sections and the next steps, nothing deeper.
        expect(page.match(/^# /gm)).toHaveLength(1);
        expect(page.match(/^### /gm)).toBeNull();

        const first: string = pageSections[0]!.body;
        const layers: string = pageSections[1]!.body;
        const away: string = pageSections[2]!.body;
        const holidays: string = pageSections[3]!.body;
        const hours: string = pageSections[ON_CALL_HOURS_SECTION]!.body;
        const api: string = pageSections[API_SECTION]!.body;

        // On-call hours (#12654): the switch, its card, and what off hours look like.
        for (const entry of ON_CALL_HOURS_LABELS) {
          expect({
            lang,
            label: entry.label,
            found: hours.includes(`**${dashboard[entry.label]}**`),
          }).toEqual({ lang, label: entry.label, found: true });
        }

        for (const fact of ON_CALL_HOURS_EXAMPLE_FACTS) {
          expect({
            lang,
            fact,
            found: withLatinDigits(hours).includes(fact),
          }).toEqual({ lang, fact, found: true });
        }

        for (const fact of ON_CALL_HOURS_API_FACTS) {
          expect({ lang, fact, found: api.includes(fact) }).toEqual({
            lang,
            fact,
            found: true,
          });
        }

        // Holidays (#12639): the menu, the pages' buttons and fields, the layer's choice.
        for (const entry of HOLIDAY_LABELS) {
          expect({
            lang,
            label: entry.label,
            found: holidays.includes(`**${dashboard[entry.label]}**`),
          }).toEqual({ lang, label: entry.label, found: true });
        }

        for (const entry of HOLIDAY_CREATE_BUTTONS) {
          expect({
            lang,
            label: entry.label,
            found: holidays.includes(
              `**${drawnDashboardLabel(lang, entry.label)}**`,
            ),
          }).toEqual({ lang, label: entry.label, found: true });
        }

        expect({
          lang,
          found: holidays.includes(
            `**${dashboard["On-Call"]}** > **${dashboard["Holiday Calendars"]}**`,
          ),
        }).toEqual({ lang, found: true });

        expect({
          lang,
          found: layers.includes(
            `**${dashboard["None: on call on holidays too"]}**`,
          ),
        }).toEqual({ lang, found: true });

        for (const fact of HOLIDAY_EXAMPLE_FACTS) {
          expect({
            lang,
            fact,
            found: withLatinDigits(holidays).includes(fact),
          }).toEqual({
            lang,
            fact,
            found: true,
          });
        }

        for (const fact of HOLIDAY_API_FACTS) {
          expect({ lang, fact, found: api.includes(fact) }).toEqual({
            lang,
            fact,
            found: true,
          });
        }

        // When someone is away: Skip until..., the form, the layer card.
        for (const label of AWAY_LABELS) {
          expect({
            lang,
            label,
            found: away.includes(`**${dashboard[label]}**`),
          }).toEqual({
            lang,
            label,
            found: true,
          });
        }

        for (const fact of AWAY_API_FACTS) {
          expect({ lang, fact, found: away.includes(fact) }).toEqual({
            lang,
            fact,
            found: true,
          });
        }

        for (const label of FORM_LABELS) {
          expect({
            lang,
            label,
            found: first.includes(`**${dashboard[label]}**`),
          }).toEqual({
            lang,
            label,
            found: true,
          });
        }

        expect({
          lang,
          found: first.includes(`**${getLayerName(1)}**`),
        }).toEqual({ lang, found: true });

        // The staged first layer waits for Save changes (#13777).
        expect({
          lang,
          found: first.includes(`**${dashboard["Save changes"]}**`),
        }).toEqual({ lang, found: true });

        // A layer's fields, as the form draws them in that language.
        for (const entry of LAYER_FIELD_LABELS) {
          expect({
            lang,
            label: entry.label,
            found: layers.includes(`**${dashboard[entry.label]}**`),
          }).toEqual({ lang, label: entry.label, found: true });
        }

        expect({
          lang,
          found: layers.includes(`**${dashboard["Add Layer"]}**`),
        }).toEqual({ lang, found: true });

        // Changes held until Save changes, named as the dashboard draws them.
        for (const entry of HELD_CHANGES_LABELS) {
          expect({
            lang,
            label: entry.label,
            found: layers.includes(`**${dashboard[entry.label]}**`),
          }).toEqual({ lang, label: entry.label, found: true });
        }

        /*
         * Each person's one colour, on the timeline: named as the
         * dashboard's side menu names that page (the docs' own title for it
         * differs in Spanish).
         */
        expect({
          lang,
          found: layers.includes(`**${dashboard[TIMELINE_PAGE_TITLE]}**`),
        }).toEqual({ lang, found: true });

        // A window to check, named as the dashboard draws it (#11455).
        for (const label of WEEKLY_WINDOW_LABELS) {
          expect({
            lang,
            label,
            found: layers.includes(`**${dashboard[label]}**`),
          }).toEqual({ lang, label, found: true });
        }

        expect({
          lang,
          found: api.includes(`**${dashboard["Active hours to check"]}**`),
        }).toEqual({ lang, found: true });

        for (const fact of [
          SCHEDULES_ROUTE,
          LAYERS_ROUTE,
          LAYER_USERS_ROUTE,
          "`miscDataProps`",
          `\`${SCHEDULE_FIRST_LAYER_USERS_KEY}\``,
          `\`${SCHEDULE_FIRST_LAYER_ROTATION_KEY}\``,
          "`rotation`",
          ROTATION_EXAMPLE,
          `**${getLayerName(1)}**`,
          ...SAVE_LAYERS_FACTS,
          ...WEEKLY_WINDOW_API_FACTS,
        ]) {
          expect({ lang, fact, found: api.includes(fact) }).toEqual({
            lang,
            fact,
            found: true,
          });
        }
      },
    );
  });
});
