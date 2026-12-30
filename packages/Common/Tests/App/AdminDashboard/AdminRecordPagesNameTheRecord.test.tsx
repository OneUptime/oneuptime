import "@testing-library/jest-dom";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { act, cleanup, render, screen, within } from "@testing-library/react";
import fs from "fs";
import { createInstance, i18n } from "i18next";
import path from "path";
import React, { FunctionComponent } from "react";
import { I18nextProvider } from "react-i18next";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * WHOSE PAGE IT IS, IN THE ADMIN DASHBOARD'S TRAILS AND TABS.
 *
 * The Overview and the Delete page of a project, and of a user, said
 * "Projects > Project" and "Users > User" whichever one was open: the crumb
 * for the record led to "/admin/projects/:id", which is no record's address,
 * so the page could not name it there (nameRecordInTrail) - and drew it as a
 * link that led nowhere. Their other pages named it.
 *
 * The real pages, ModelPage, Page and trail run here.
 */

const mockGetItem: MockFunction = getJestMockFunction();

jest.mock(
  "../../../../App/FeatureSet/AdminDashboard/src/Utils/ModelAPI",
  () => {
    return {
      __esModule: true,
      default: {
        getItem: (...args: Array<unknown>): unknown => {
          return mockGetItem(...args);
        },
      },
    };
  },
);

function mockNothing(): { __esModule: true; default: () => null } {
  return {
    __esModule: true,
    default: (): null => {
      return null;
    },
  };
}

// What the pages show under their trail is not what is tested.
jest.mock("../../../UI/Components/ModelDetail/CardModelDetail", () => {
  return mockNothing();
});
jest.mock("../../../UI/Components/ModelDelete/ModelDelete", () => {
  return mockNothing();
});
jest.mock(
  "../../../../App/FeatureSet/AdminDashboard/src/Components/ProjectMilestones/ProjectMilestonesCard",
  () => {
    return mockNothing();
  },
);
jest.mock(
  "../../../../App/FeatureSet/AdminDashboard/src/Pages/Projects/View/SideMenu",
  () => {
    return mockNothing();
  },
);
jest.mock(
  "../../../../App/FeatureSet/AdminDashboard/src/Pages/Users/View/SideMenu",
  () => {
    return mockNothing();
  },
);

import ProjectDelete from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Projects/View/Delete";
import ProjectOverview from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Projects/View/Index";
import UserDelete from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Users/View/Delete";
import UserOverview from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Users/View/Index";
import Project from "../../../Models/DatabaseModels/Project";
import User from "../../../Models/DatabaseModels/User";
import Email from "../../../Types/Email";
import ObjectID from "../../../Types/ObjectID";

const RECORD_ID: string = "65f00000-0000-4000-8000-00000000aaaa";

async function english(): Promise<i18n> {
  const instance: i18n = createInstance();
  await instance.init({
    lng: "en",
    fallbackLng: "en",
    interpolation: { escapeValue: false },
    resources: {
      en: {
        translation: JSON.parse(
          fs.readFileSync(
            path.join(
              __dirname,
              "../../../../App/FeatureSet/AdminDashboard/src/Locales/en.json",
            ),
            "utf8",
          ),
        ),
      },
    },
  });
  return instance;
}

function project(): Project {
  const record: Project = new Project();
  record.id = new ObjectID(RECORD_ID);
  record.name = "Acme";
  return record;
}

function user(): User {
  const record: User = new User();
  record.id = new ObjectID(RECORD_ID);
  record.email = new Email("priya@acme.example");
  return record;
}

interface RecordPage {
  what: string;
  RecordPage: FunctionComponent;
  address: string;
  record: () => Project | User;
  trail: Array<string>;
  tab: string;
}

const PROJECT_ADDRESS: string = `/admin/projects/${RECORD_ID}`;
const USER_ADDRESS: string = `/admin/users/${RECORD_ID}`;

const PAGES: Array<RecordPage> = [
  {
    what: "a project's Overview",
    RecordPage: ProjectOverview,
    address: PROJECT_ADDRESS,
    record: project,
    trail: ["Admin Dashboard", "Projects", "Acme"],
    tab: "Acme | Projects | Admin Dashboard | OneUptime",
  },
  {
    what: "a project's Delete page",
    RecordPage: ProjectDelete,
    address: `${PROJECT_ADDRESS}/delete`,
    record: project,
    trail: ["Admin Dashboard", "Projects", "Acme", "Delete Project"],
    tab: "Acme | Delete Project | Projects | Admin Dashboard | OneUptime",
  },
  {
    what: "a user's Overview",
    RecordPage: UserOverview,
    address: USER_ADDRESS,
    record: user,
    trail: ["Admin Dashboard", "Users", "priya@acme.example"],
    tab: "priya@acme.example | Users | Admin Dashboard | OneUptime",
  },
  {
    what: "a user's Delete page",
    RecordPage: UserDelete,
    address: `${USER_ADDRESS}/delete`,
    record: user,
    trail: ["Admin Dashboard", "Users", "priya@acme.example", "Delete User"],
    tab: "priya@acme.example | Delete User | Users | Admin Dashboard | OneUptime",
  },
];

afterEach(() => {
  cleanup();
  mockGetItem.mockReset();
  window.history.replaceState(null, "", "/");
});

describe("the Admin Dashboard's pages of one record name it", () => {
  test.each(PAGES)(
    "$what, in its trail and first in its tab",
    async ({ RecordPage, address, record, trail, tab }: RecordPage) => {
      mockGetItem.mockResolvedValue(record());
      window.history.replaceState(null, "", address);
      const translation: i18n = await english();

      await act(async () => {
        render(
          <I18nextProvider i18n={translation}>
            <RecordPage />
          </I18nextProvider>,
        );
      });

      const crumbs: Array<HTMLElement> = within(
        screen.getByRole("navigation", { name: "Breadcrumb" }),
      ).getAllByRole("listitem");

      expect(
        crumbs.map((crumb: HTMLElement): string => {
          return (crumb.textContent || "").trim();
        }),
      ).toEqual(trail);

      // The page on screen is text; the record's own page, from below it, a link.
      expect(within(crumbs[crumbs.length - 1]!).queryByRole("link")).toBeNull();
      if (trail.length > 3) {
        expect(within(crumbs[2]!).getByRole("link")).toHaveAttribute(
          "href",
          address.replace("/delete", ""),
        );
      }

      expect(document.title).toBe(tab);
    },
  );
});
