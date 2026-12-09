import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { act, cleanup, render, screen } from "@testing-library/react";
import React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";
import { getJestSpyOn } from "../../Spy";

/*
 * Status Page > Settings > Forms (StatusPageFormsCard, #13478): the forms a
 * status page attaches, with a notice when one of them is turned off and
 * when one asks its visitors to sign in on a page anyone can open.
 *
 * It read the attached forms through the status page with whether each takes
 * submissions and asks visitors to sign in. Neither is a column a relation
 * reads (canReadOnRelationQuery): they are the form's own, and a status page
 * role may not read forms. The server refuses such a read whole, so the
 * card showed nobody anything but "Column isEnabled on Form does not support
 * read on relation query." What is pinned: the status page is asked only
 * which forms it attaches, by id and name; the notices read the forms list,
 * read on the Form itself; and a reader the forms list is refused to still
 * sees the attached forms. The card, the picker and the notices are the
 * real ones; only the network and the permission gate are stubbed.
 *
 * Who can open the page - for the notice on a form that asks visitors to
 * sign in - came from a second read of the same status page, through
 * useStatusPageAccess. The card asks for those columns in its one read now.
 */

const getItemMock: MockFunction = getJestMockFunction();
const getListMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: (...args: Array<unknown>): unknown => {
        return getItemMock(...args);
      },
      getList: (...args: Array<unknown>): unknown => {
        return getListMock(...args);
      },
    },
  };
});

import StatusPageFormsCard from "../../../../App/FeatureSet/Dashboard/src/Components/StatusPage/StatusPageFormsCard";
import StatusPageFormsCopy, {
  STATUS_PAGE_FORMS_CARD_TEST_ID,
  STATUS_PAGE_FORMS_PICKER_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/StatusPage/StatusPageFormsCopy";
import { STATUS_PAGE_ACCESS_SELECT } from "../../../../App/FeatureSet/Dashboard/src/Components/StatusPage/useStatusPageAccess";
import Form from "../../../Models/DatabaseModels/Form";
import StatusPage from "../../../Models/DatabaseModels/StatusPage";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import PermissionGate, {
  PermissionGateResult,
} from "../../../UI/Utils/PermissionGate";

const STATUS_PAGE_ID: string = "5b5b5b5b-0000-4000-8000-0000000000dd";
const TURNED_OFF_FORM_ID: string = "6c6c6c6c-0000-4000-8000-000000000001";
const SIGN_IN_FORM_ID: string = "6c6c6c6c-0000-4000-8000-000000000002";

const DISABLED_NOTICE_TEST_ID: string = "status-page-forms-disabled-notice";
const SIGN_IN_NOTICE_TEST_ID: string = "status-page-forms-public-signin-notice";

interface FormFacts {
  id: string;
  name: string;
  isEnabled: boolean;
  requireSignIn: boolean;
}

const TURNED_OFF_FORM: FormFacts = {
  id: TURNED_OFF_FORM_ID,
  name: "Report a Problem",
  isEnabled: false,
  requireSignIn: false,
};

const SIGN_IN_FORM: FormFacts = {
  id: SIGN_IN_FORM_ID,
  name: "Request Access",
  isEnabled: true,
  requireSignIn: true,
};

// The forms the status page attaches.
let attachedForms: Array<FormFacts> = [];
// The project's forms, as the forms list reads them.
let projectForms: Array<FormFacts> = [];
// Whether the forms list is refused (no Form read, or a plan below Growth).
let isFormsListRefused: boolean = false;
// Whether anyone may open the status page, without signing in.
let isPublicStatusPage: boolean = true;

/*
 * What a relation hands back of a form: the columns the read asked for,
 * as the server returns no more than it is asked.
 */
const formAsRead: (facts: FormFacts, select: JSONObject) => Form = (
  facts: FormFacts,
  select: JSONObject,
): Form => {
  const form: Form = new Form();
  form._id = facts.id;

  if (select["name"]) {
    form.name = facts.name;
  }

  if (select["isEnabled"]) {
    form.isEnabled = facts.isEnabled;
  }

  if (select["requireSignIn"]) {
    form.requireSignIn = facts.requireSignIn;
  }

  return form;
};

beforeEach(() => {
  attachedForms = [TURNED_OFF_FORM, SIGN_IN_FORM];
  projectForms = [TURNED_OFF_FORM, SIGN_IN_FORM];
  isFormsListRefused = false;
  isPublicStatusPage = true;

  getItemMock.mockReset();
  getItemMock.mockImplementation(async (request: unknown): Promise<unknown> => {
    const select: JSONObject = (request as { select: JSONObject }).select;
    const page: StatusPage = new StatusPage();
    page._id = STATUS_PAGE_ID;

    if (select["forms"]) {
      page.forms = attachedForms.map((facts: FormFacts): Form => {
        return formAsRead(facts, select["forms"] as JSONObject);
      });
    }

    if (select["isPublicStatusPage"]) {
      page.isPublicStatusPage = isPublicStatusPage;
      page.enableMasterPassword = false;
    }

    return page;
  });

  getListMock.mockReset();
  getListMock.mockImplementation(async (request: unknown): Promise<unknown> => {
    if (isFormsListRefused) {
      throw new Error("You do not have permission to read Forms.");
    }

    const select: JSONObject = (request as { select: JSONObject }).select;
    const data: Array<Form> = projectForms.map((facts: FormFacts): Form => {
      return formAsRead(facts, select);
    });

    return { data: data, count: data.length, skip: 0, limit: data.length };
  });

  getJestSpyOn(PermissionGate, "checkColumnUpdate").mockImplementation(
    (): PermissionGateResult => {
      return { isAllowed: true };
    },
  );
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

async function flush(): Promise<void> {
  await act(async () => {
    for (let i: number = 0; i < 6; i++) {
      await Promise.resolve();
    }
  });
}

async function renderCard(): Promise<void> {
  await act(async () => {
    render(<StatusPageFormsCard statusPageId={new ObjectID(STATUS_PAGE_ID)} />);
  });
  await flush();
}

// The select of the status page read that names the attached forms.
function formsSelect(): JSONObject {
  const request: { modelType: unknown; select: JSONObject } | undefined =
    getItemMock.mock.calls
      .map(
        (call: Array<unknown>): { modelType: unknown; select: JSONObject } => {
          return call[0] as { modelType: unknown; select: JSONObject };
        },
      )
      .find(
        (candidate: { modelType: unknown; select: JSONObject }): boolean => {
          return Boolean(candidate.select["forms"]);
        },
      );

  expect(request).toBeDefined();
  expect(request!.modelType).toBe(StatusPage);

  return request!.select["forms"] as JSONObject;
}

describe("a status page's Forms card", () => {
  test("asks the status page only which forms it attaches: by id and name, which every reader of the page reads through the relation", async () => {
    await renderCard();

    const select: JSONObject = formsSelect();

    expect(select).toEqual({ _id: true, name: true });

    // Each one a column the server reads through a relation.
    for (const column of Object.keys(select)) {
      expect({
        column: column,
        isReadThroughRelations:
          column === "_id" ||
          Boolean(
            new Form().getTableColumnMetadata(column)?.canReadOnRelationQuery,
          ),
      }).toEqual({ column: column, isReadThroughRelations: true });
    }

    // Whether each form takes submissions and asks visitors to sign in: on the Form itself.
    const listRequest: { modelType: unknown; select: JSONObject } = getListMock
      .mock.calls[0]![0] as { modelType: unknown; select: JSONObject };

    expect(listRequest.modelType).toBe(Form);
    expect(listRequest.select).toEqual(
      expect.objectContaining({ isEnabled: true, requireSignIn: true }),
    );

    expect(
      screen.getByTestId(STATUS_PAGE_FORMS_PICKER_TEST_ID),
    ).toHaveTextContent("Report a Problem");
    expect(
      screen.getByTestId(STATUS_PAGE_FORMS_PICKER_TEST_ID),
    ).toHaveTextContent("Request Access");
  });

  test("reads the status page once: the forms it attaches, and who can open it, together", async () => {
    await renderCard();

    expect(getItemMock).toHaveBeenCalledTimes(1);

    const request: { modelType: unknown; id: ObjectID; select: JSONObject } =
      getItemMock.mock.calls[0]![0] as {
        modelType: unknown;
        id: ObjectID;
        select: JSONObject;
      };

    expect(request.modelType).toBe(StatusPage);
    expect(request.id.toString()).toBe(STATUS_PAGE_ID);
    expect(request.select).toEqual({
      ...(STATUS_PAGE_ACCESS_SELECT as JSONObject),
      forms: { _id: true, name: true },
    });
  });

  test("warns of an attached form that is turned off, and of one that asks visitors to sign in on a page anyone can open", async () => {
    await renderCard();

    expect(screen.getByTestId(DISABLED_NOTICE_TEST_ID)).toHaveTextContent(
      StatusPageFormsCopy.disabledFormNotice,
    );
    expect(screen.getByTestId(SIGN_IN_NOTICE_TEST_ID)).toHaveTextContent(
      StatusPageFormsCopy.publicPageSignInFormNotice,
    );
  });

  test("says nothing of forms that take submissions, nor of a sign-in form on a page its visitors sign in to", async () => {
    projectForms = [
      { ...TURNED_OFF_FORM, isEnabled: true },
      { ...SIGN_IN_FORM },
    ];
    isPublicStatusPage = false;

    await renderCard();

    expect(
      screen.getByTestId(STATUS_PAGE_FORMS_PICKER_TEST_ID),
    ).toHaveTextContent("Request Access");
    expect(screen.queryByTestId(DISABLED_NOTICE_TEST_ID)).toBeNull();
    expect(screen.queryByTestId(SIGN_IN_NOTICE_TEST_ID)).toBeNull();
  });

  test("still shows the attached forms, by name and without a notice, to a reader the forms list is refused to", async () => {
    isFormsListRefused = true;

    await renderCard();

    expect(
      screen.getByTestId(STATUS_PAGE_FORMS_CARD_TEST_ID),
    ).toHaveTextContent(StatusPageFormsCopy.pickerLabel);
    expect(
      screen.getByTestId(STATUS_PAGE_FORMS_PICKER_TEST_ID),
    ).toHaveTextContent("Report a Problem");
    expect(
      screen.getByTestId(STATUS_PAGE_FORMS_PICKER_TEST_ID),
    ).toHaveTextContent("Request Access");
    expect(screen.queryByTestId(DISABLED_NOTICE_TEST_ID)).toBeNull();
    expect(screen.queryByTestId(SIGN_IN_NOTICE_TEST_ID)).toBeNull();
  });
});
