import Form from "../../../Models/DatabaseModels/Form";
import StatusPage from "../../../Models/DatabaseModels/StatusPage";
import StatusPageAPI from "../../../Server/API/StatusPageAPI";
import FormService from "../../../Server/Services/FormService";
import StatusPageFooterLinkService from "../../../Server/Services/StatusPageFooterLinkService";
import StatusPageHeaderLinkService from "../../../Server/Services/StatusPageHeaderLinkService";
import StatusPageService from "../../../Server/Services/StatusPageService";
import StatusPageSsoService from "../../../Server/Services/StatusPageSsoService";
import HashedString from "../../../Types/HashedString";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import PositiveNumber from "../../../Types/PositiveNumber";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  jest,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * A STATUS PAGE SHOWS ITS REQUESTS TAB WHERE IT ATTACHES A FORM ITS VISITORS
 * CAN REACH (#13478).
 *
 * The status page app shows the tab where the page's settings (/master-page,
 * StatusPageAPI.readMasterPage) say hasForms. StatusPageForms.hasReachableForms
 * decides it from the page's project: a form that is enabled, of that
 * project, on a plan with forms - and, on a page anyone may read or that only
 * a master password guards, one that asks no sign-in.
 *
 * The settings took the page's project off the page - its images are held to
 * it, and it is never sent (keepOwnStatusPageImages) - before they asked, so
 * the answer was always no, and no page showed the tab. They ask with the
 * page's project now, and still never send it.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "99999999-9999-4999-8999-999999999999",
);

interface StoredPage {
  forms: Array<Form>;
  isPublicStatusPage?: boolean | undefined;
  // Its master password's hash: the only way in where no one signs in.
  masterPassword?: string | undefined;
}

describe("a status page's Requests tab, as its settings (/master-page) say", () => {
  let statusPageId: ObjectID;
  let isProjectOnPlan: SpyInstance<typeof FormService.isProjectOnPlan>;

  beforeEach(() => {
    statusPageId = ObjectID.generate();

    jest
      .spyOn(StatusPageSsoService, "countBy")
      .mockResolvedValue(new PositiveNumber(0));
    jest.spyOn(StatusPageFooterLinkService, "findBy").mockResolvedValue([]);
    jest.spyOn(StatusPageHeaderLinkService, "findBy").mockResolvedValue([]);
    isProjectOnPlan = jest
      .spyOn(FormService, "isProjectOnPlan")
      .mockResolvedValue(true);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  const formOf: (data: Partial<Form>) => Form = (data: Partial<Form>): Form => {
    const form: Form = new Form();
    form.id = ObjectID.generate();
    form.projectId = PROJECT_ID;
    form.isEnabled = true;
    form.requireSignIn = false;
    Object.assign(form, data);
    return form;
  };

  // The settings of a page, read as its row holds it.
  const readSettings: (stored: StoredPage) => Promise<JSONObject> = async (
    stored: StoredPage,
  ): Promise<JSONObject> => {
    const statusPage: StatusPage = new StatusPage();
    statusPage.id = statusPageId;
    statusPage.projectId = PROJECT_ID;
    statusPage.name = "Walk Co Status";
    statusPage.isArchived = false;
    statusPage.isPublicStatusPage = stored.isPublicStatusPage ?? true;
    statusPage.forms = stored.forms;

    if (stored.masterPassword) {
      statusPage.enableMasterPassword = true;
      statusPage.masterPassword = new HashedString(stored.masterPassword, true);
    }

    jest.spyOn(StatusPageService, "findOneById").mockResolvedValue(statusPage);

    return await StatusPageAPI.readMasterPage({
      statusPageId: statusPageId,
      allowStatusPageCustomizations: false,
    });
  };

  it("a page that attaches an enabled form of its own project shows the tab, by its own project's plan", async () => {
    const settings: JSONObject = await readSettings({ forms: [formOf({})] });

    expect(settings["hasForms"]).toBe(true);
    expect(isProjectOnPlan).toHaveBeenCalledTimes(1);
    expect(isProjectOnPlan.mock.calls[0]![0].toString()).toBe(
      PROJECT_ID.toString(),
    );
  });

  it("a page with no form, or only a disabled one or another project's, shows none", async () => {
    for (const forms of [
      [],
      [formOf({ isEnabled: false })],
      [formOf({ projectId: OTHER_PROJECT_ID })],
    ]) {
      expect((await readSettings({ forms: forms }))["hasForms"]).toBe(false);
    }
  });

  it("a page whose project's plan has no forms shows none", async () => {
    isProjectOnPlan.mockResolvedValue(false);

    expect((await readSettings({ forms: [formOf({})] }))["hasForms"]).toBe(
      false,
    );
  });

  it("a form that asks its visitors to sign in shows the tab only on a page they sign in to", async () => {
    // Anyone may read the page: no one is signed in to it.
    expect(
      (await readSettings({ forms: [formOf({ requireSignIn: true })] }))[
        "hasForms"
      ],
    ).toBe(false);

    // Only a master password guards it: no visitor has an address of their own.
    expect(
      (
        await readSettings({
          forms: [formOf({ requireSignIn: true })],
          isPublicStatusPage: false,
          masterPassword: "hash-of-the-master-password",
        })
      )["hasForms"],
    ).toBe(false);

    // Its visitors sign in to it.
    expect(
      (
        await readSettings({
          forms: [formOf({ requireSignIn: true })],
          isPublicStatusPage: false,
        })
      )["hasForms"],
    ).toBe(true);
  });

  it("sends neither the page's forms nor its project", async () => {
    const form: Form = formOf({});
    const settings: JSONObject = await readSettings({ forms: [form] });
    const page: JSONObject = settings["statusPage"] as JSONObject;

    expect(settings["hasForms"]).toBe(true);
    expect(page).not.toHaveProperty("forms");
    expect(page).not.toHaveProperty("projectId");
    expect(JSON.stringify(settings)).not.toContain(form.id!.toString());
    expect(JSON.stringify(settings)).not.toContain(PROJECT_ID.toString());
  });
});
