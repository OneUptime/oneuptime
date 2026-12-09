import Form from "../../../../Models/DatabaseModels/Form";
import StatusPage from "../../../../Models/DatabaseModels/StatusPage";
import BadDataException from "../../../../Types/Exception/BadDataException";
import NotAuthenticatedException from "../../../../Types/Exception/NotAuthenticatedException";
import NotFoundException from "../../../../Types/Exception/NotFoundException";
import { FORM_SIGN_IN_REQUIRED_MESSAGE } from "../../../../Types/Form/FormPrivateUserSignIn";
import { PublicFormMyRequests } from "../../../../Types/Form/FormFollowUp";
import { PublicFormSubmissionResult } from "../../../../Types/Form/FormPublic";
import {
  StatusPageAttachedFormSummary,
  StatusPageFormRequestSummary,
  StatusPageFormsListResponse,
} from "../../../../Types/StatusPage/StatusPageForms";
import ObjectID from "../../../../Types/ObjectID";
import PublicMessageRateLimit from "../../../../Server/Utils/RateLimit/PublicMessageRateLimit";
import FormService, {
  FORM_NOT_AVAILABLE_MESSAGE,
} from "../../../../Server/Services/FormService";
import StatusPageService from "../../../../Server/Services/StatusPageService";
import { ExpressRequest } from "../../../../Server/Utils/Express";
import FormFollowUp from "../../../../Server/Utils/Form/FormFollowUp";
import StatusPageForms from "../../../../Server/Utils/StatusPage/StatusPageForms";
import { beforeEach, describe, expect, jest, test } from "@jest/globals";
import type { Mock, SpyInstance } from "jest-mock";

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "99999999-9999-4999-8999-999999999999",
);
const STATUS_PAGE_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const FORM_ID_A: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const FORM_ID_B: ObjectID = new ObjectID(
  "44444444-4444-4444-8444-444444444444",
);
const SHARE_KEY_A: ObjectID = new ObjectID(
  "55555555-5555-4555-8555-555555555555",
);
const SHARE_KEY_B: ObjectID = new ObjectID(
  "66666666-6666-4666-8666-666666666666",
);

const fakeReq: ExpressRequest = {} as ExpressRequest;

function makeForm(overrides: Partial<Form> = {}): Form {
  const form: Form = new Form();
  form.id = FORM_ID_A;
  form.projectId = PROJECT_ID;
  form.name = "Report an Issue";
  form.shareKey = SHARE_KEY_A;
  form.isEnabled = true;
  form.requireSignIn = false;
  form.enableFollowUps = true;
  form.allowSignedInVisitorsToSeeAllRequests = false;
  Object.assign(form, overrides);
  return form;
}

function makeStatusPage(overrides: Partial<StatusPage> = {}): StatusPage {
  const page: StatusPage = new StatusPage();
  page.id = STATUS_PAGE_ID;
  page.projectId = PROJECT_ID;
  page.isArchived = false;
  page.isPublicStatusPage = false;
  page.forms = [makeForm()];
  Object.assign(page, overrides);
  return page;
}

describe("StatusPageForms", () => {
  beforeEach(() => {
    jest.restoreAllMocks();
  });

  describe("hasReachableForms", () => {
    test("returns false when no forms are attached or project is below plan", async () => {
      jest.spyOn(FormService, "isProjectOnPlan").mockResolvedValue(true);

      expect(
        await StatusPageForms.hasReachableForms({
          projectId: PROJECT_ID,
          isPublicStatusPage: true,
          forms: [],
        }),
      ).toBe(false);

      jest.spyOn(FormService, "isProjectOnPlan").mockResolvedValue(false);

      expect(
        await StatusPageForms.hasReachableForms({
          projectId: PROJECT_ID,
          isPublicStatusPage: false,
          forms: [makeForm()],
        }),
      ).toBe(false);
    });

    test("hides requireSignIn forms on public and master-password-only status pages", async () => {
      jest.spyOn(FormService, "isProjectOnPlan").mockResolvedValue(true);

      const signInOnlyForm: Form = makeForm({ requireSignIn: true });

      expect(
        await StatusPageForms.hasReachableForms({
          projectId: PROJECT_ID,
          isPublicStatusPage: true,
          forms: [signInOnlyForm],
        }),
      ).toBe(false);

      expect(
        await StatusPageForms.hasReachableForms({
          projectId: PROJECT_ID,
          isPublicStatusPage: false,
          enableMasterPassword: true,
          hasMasterPassword: true,
          forms: [signInOnlyForm],
        }),
      ).toBe(false);

      // Private status page with individual users DOES expose requireSignIn forms.
      expect(
        await StatusPageForms.hasReachableForms({
          projectId: PROJECT_ID,
          isPublicStatusPage: false,
          enableMasterPassword: false,
          hasMasterPassword: false,
          forms: [signInOnlyForm],
        }),
      ).toBe(true);
    });

    test("ignores disabled forms and forms from another project", async () => {
      jest.spyOn(FormService, "isProjectOnPlan").mockResolvedValue(true);

      expect(
        await StatusPageForms.hasReachableForms({
          projectId: PROJECT_ID,
          isPublicStatusPage: true,
          forms: [
            makeForm({ isEnabled: false }),
            makeForm({ projectId: OTHER_PROJECT_ID }),
          ],
        }),
      ).toBe(false);
    });
  });

  describe("resolveAttachedForm", () => {
    test("propagates StatusPageService.hasReadAccess denial before reading anything", async () => {
      const authError: NotAuthenticatedException =
        new NotAuthenticatedException("Sign in required.");
      jest.spyOn(StatusPageService, "hasReadAccess").mockResolvedValue({
        hasReadAccess: false,
        error: authError,
      });
      const findSpy: SpyInstance<typeof StatusPageService.findOneById> =
        jest.spyOn(StatusPageService, "findOneById");

      await expect(
        StatusPageForms.resolveAttachedForm({
          statusPageId: STATUS_PAGE_ID,
          formId: FORM_ID_A,
          req: fakeReq,
          clientIp: "203.0.113.10",
        }),
      ).rejects.toThrow("Sign in required.");

      expect(findSpy).not.toHaveBeenCalled();
    });

    test("refuses forms not attached to the status page, disabled, archived, or from another project", async () => {
      jest.spyOn(StatusPageService, "hasReadAccess").mockResolvedValue({
        hasReadAccess: true,
      });
      jest
        .spyOn(StatusPageService, "getSignedInPrivateUserEmail")
        .mockResolvedValue("alice@client.com");

      // Unattached form id
      jest
        .spyOn(StatusPageService, "findOneById")
        .mockResolvedValue(makeStatusPage({ forms: [makeForm()] }));

      await expect(
        StatusPageForms.resolveAttachedForm({
          statusPageId: STATUS_PAGE_ID,
          formId: FORM_ID_B,
          req: fakeReq,
          clientIp: "203.0.113.10",
        }),
      ).rejects.toThrow(new NotFoundException(FORM_NOT_AVAILABLE_MESSAGE));

      // Disabled form
      jest
        .spyOn(StatusPageService, "findOneById")
        .mockResolvedValue(
          makeStatusPage({ forms: [makeForm({ isEnabled: false })] }),
        );

      await expect(
        StatusPageForms.resolveAttachedForm({
          statusPageId: STATUS_PAGE_ID,
          formId: FORM_ID_A,
          req: fakeReq,
          clientIp: "203.0.113.10",
        }),
      ).rejects.toThrow(FORM_NOT_AVAILABLE_MESSAGE);

      // Cross-project form
      jest.spyOn(StatusPageService, "findOneById").mockResolvedValue(
        makeStatusPage({
          forms: [makeForm({ projectId: OTHER_PROJECT_ID })],
        }),
      );

      await expect(
        StatusPageForms.resolveAttachedForm({
          statusPageId: STATUS_PAGE_ID,
          formId: FORM_ID_A,
          req: fakeReq,
          clientIp: "203.0.113.10",
        }),
      ).rejects.toThrow(FORM_NOT_AVAILABLE_MESSAGE);
    });

    test("refuses requireSignIn form when visitor is anonymous or master-password-only, and allows verified StatusPagePrivateUser", async () => {
      jest.spyOn(StatusPageService, "hasReadAccess").mockResolvedValue({
        hasReadAccess: true,
      });
      jest
        .spyOn(StatusPageService, "findOneById")
        .mockResolvedValue(
          makeStatusPage({ forms: [makeForm({ requireSignIn: true })] }),
        );

      // Anonymous / master-password visitor has no email identity
      jest
        .spyOn(StatusPageService, "getSignedInPrivateUserEmail")
        .mockResolvedValue(null);

      await expect(
        StatusPageForms.resolveAttachedForm({
          statusPageId: STATUS_PAGE_ID,
          formId: FORM_ID_A,
          req: fakeReq,
          clientIp: "203.0.113.10",
        }),
      ).rejects.toThrow(
        new NotAuthenticatedException(FORM_SIGN_IN_REQUIRED_MESSAGE),
      );

      // Verified private status page user carries straight through without a second sign-in
      jest
        .spyOn(StatusPageService, "getSignedInPrivateUserEmail")
        .mockResolvedValue("Alice@Client.com");

      const resolved: Awaited<
        ReturnType<typeof StatusPageForms.resolveAttachedForm>
      > = await StatusPageForms.resolveAttachedForm({
        statusPageId: STATUS_PAGE_ID,
        formId: FORM_ID_A,
        req: fakeReq,
        clientIp: "203.0.113.10",
      });

      expect(resolved.shareKey).toBe(SHARE_KEY_A.toString());
      expect(resolved.verifiedVisitorEmail).toBe("alice@client.com");
    });
  });

  describe("listFormsAndRequests", () => {
    test("aggregates requests across attached follow-up forms newest first for signed-in status page user", async () => {
      const formA: Form = makeForm({
        id: FORM_ID_A,
        name: "Production Outage",
        shareKey: SHARE_KEY_A,
        requireSignIn: true,
        enableFollowUps: true,
        allowSignedInVisitorsToSeeAllRequests: true,
      });
      const formB: Form = makeForm({
        id: FORM_ID_B,
        name: "Change Request",
        shareKey: SHARE_KEY_B,
        requireSignIn: false,
        enableFollowUps: true,
        allowSignedInVisitorsToSeeAllRequests: false,
      });

      jest.spyOn(StatusPageService, "hasReadAccess").mockResolvedValue({
        hasReadAccess: true,
      });
      jest
        .spyOn(StatusPageService, "getSignedInPrivateUserEmail")
        .mockResolvedValue("alice@client.com");
      jest
        .spyOn(StatusPageService, "findOneById")
        .mockResolvedValue(makeStatusPage({ forms: [formA, formB] }));
      jest.spyOn(FormService, "isProjectOnPlan").mockResolvedValue(true);

      jest
        .spyOn(FormFollowUp, "getMyRequests")
        .mockImplementation(
          async (
            data: Parameters<typeof FormFollowUp.getMyRequests>[0],
          ): Promise<PublicFormMyRequests> => {
            if (data.form.id?.toString() === FORM_ID_A.toString()) {
              return {
                formName: "Production Outage",
                signedInAs: "alice@client.com",
                showsAllRequests: true,
                requests: [
                  {
                    submissionId: "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
                    title: "Checkout 500",
                    reference: "INC-10",
                    submittedAt: "2026-12-08T10:00:00.000Z",
                    lastActivityAt: "2026-12-08T10:30:00.000Z",
                    state: { name: "Investigating", isClosed: false },
                    isFollowing: false,
                  },
                ],
              };
            }

            return {
              formName: "Change Request",
              signedInAs: "alice@client.com",
              showsAllRequests: false,
              requests: [
                {
                  submissionId: "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb",
                  title: "Add CDN header",
                  reference: "INC-11",
                  submittedAt: "2026-12-08T11:00:00.000Z",
                  lastActivityAt: "2026-12-08T12:00:00.000Z",
                  state: { name: "Resolved", isClosed: true },
                  isFollowing: true,
                },
              ],
            };
          },
        );

      const list: StatusPageFormsListResponse =
        await StatusPageForms.listFormsAndRequests({
          statusPageId: STATUS_PAGE_ID,
          req: fakeReq,
          clientIp: "203.0.113.10",
        });

      expect(list.signedInAs).toBe("alice@client.com");
      expect(list.includesSharedRequests).toBe(true);
      expect(
        list.forms.map((f: StatusPageAttachedFormSummary): string => {
          return f.formId;
        }),
      ).toEqual([FORM_ID_A.toString(), FORM_ID_B.toString()]);
      expect(
        list.requests.map(
          (
            r: StatusPageFormRequestSummary,
          ): { id: string; formId: string; isFollowing: boolean } => {
            return {
              id: r.submissionId,
              formId: r.formId,
              isFollowing: r.isFollowing,
            };
          },
        ),
      ).toEqual([
        {
          id: "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb",
          formId: FORM_ID_B.toString(),
          isFollowing: true,
        },
        {
          id: "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
          formId: FORM_ID_A.toString(),
          isFollowing: false,
        },
      ]);
    });

    test("filters out forms outside IP allowlist and requireSignIn forms for unauthenticated visitors", async () => {
      const publicAllowed: Form = makeForm({
        id: FORM_ID_A,
        requireSignIn: false,
        ipWhitelist: "203.0.113.0/24",
      });
      const signInRequired: Form = makeForm({
        id: FORM_ID_B,
        requireSignIn: true,
      });

      jest.spyOn(StatusPageService, "hasReadAccess").mockResolvedValue({
        hasReadAccess: true,
      });
      jest
        .spyOn(StatusPageService, "getSignedInPrivateUserEmail")
        .mockResolvedValue(null);
      jest.spyOn(StatusPageService, "findOneById").mockResolvedValue(
        makeStatusPage({
          isPublicStatusPage: true,
          forms: [publicAllowed, signInRequired],
        }),
      );
      jest.spyOn(FormService, "isProjectOnPlan").mockResolvedValue(true);

      const allowedList: StatusPageFormsListResponse =
        await StatusPageForms.listFormsAndRequests({
          statusPageId: STATUS_PAGE_ID,
          req: fakeReq,
          clientIp: "203.0.113.42",
        });
      expect(allowedList.forms).toHaveLength(1);
      expect(allowedList.forms[0]!.formId).toBe(FORM_ID_A.toString());
      expect(allowedList.signedInAs).toBeUndefined();
      expect(allowedList.requests).toEqual([]);

      const blockedIpList: StatusPageFormsListResponse =
        await StatusPageForms.listFormsAndRequests({
          statusPageId: STATUS_PAGE_ID,
          req: fakeReq,
          clientIp: "198.51.100.1",
        });
      expect(blockedIpList.forms).toEqual([]);
    });
  });

  describe("submitForm and addFollowUpPerson delegation", () => {
    test("submitForm passes verifiedVisitorEmail and statusPageId to FormService.submitPublicForm", async () => {
      jest.spyOn(StatusPageService, "hasReadAccess").mockResolvedValue({
        hasReadAccess: true,
      });
      jest
        .spyOn(StatusPageService, "getSignedInPrivateUserEmail")
        .mockResolvedValue("alice@client.com");
      jest
        .spyOn(StatusPageService, "findOneById")
        .mockResolvedValue(makeStatusPage());

      const submitSpy: SpyInstance<typeof FormService.submitPublicForm> = jest
        .spyOn(FormService, "submitPublicForm")
        .mockResolvedValue({ reference: "INC-42" });

      const result: PublicFormSubmissionResult =
        await StatusPageForms.submitForm({
          statusPageId: STATUS_PAGE_ID,
          formId: FORM_ID_A,
          req: fakeReq,
          request: { data: { answers: { title: "Outage" } } },
          clientIp: "203.0.113.10",
          captchaRemoteIp: "203.0.113.10",
        });

      expect(result).toEqual({ reference: "INC-42" });
      expect(submitSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          shareKey: SHARE_KEY_A.toString(),
          verifiedVisitorEmail: "alice@client.com",
          statusPageId: STATUS_PAGE_ID,
        }),
      );
    });

    test("addFollowUpPerson rejects invalid email before taking rate limit permit and gives back permit on failure", async () => {
      const assertMaySendSpy: SpyInstance<
        typeof PublicMessageRateLimit.assertMaySend
      > = jest.spyOn(PublicMessageRateLimit, "assertMaySend");

      await expect(
        StatusPageForms.addFollowUpPerson({
          statusPageId: STATUS_PAGE_ID,
          formId: FORM_ID_A,
          req: fakeReq,
          clientIp: "203.0.113.10",
          access: { submissionId: "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa" },
          email: "not-an-email",
          name: "Bob",
        }),
      ).rejects.toThrow(BadDataException);

      expect(assertMaySendSpy).not.toHaveBeenCalled();

      const giveBack: Mock<() => Promise<void>> = jest.fn(async () => {});
      assertMaySendSpy.mockResolvedValue({ giveBack });
      jest.spyOn(StatusPageService, "hasReadAccess").mockResolvedValue({
        hasReadAccess: false,
        error: new NotAuthenticatedException("Sign in required."),
      });

      await expect(
        StatusPageForms.addFollowUpPerson({
          statusPageId: STATUS_PAGE_ID,
          formId: FORM_ID_A,
          req: fakeReq,
          clientIp: "203.0.113.10",
          access: { submissionId: "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa" },
          email: "bob@client.com",
          name: "Bob",
        }),
      ).rejects.toThrow(NotAuthenticatedException);

      expect(giveBack).toHaveBeenCalledTimes(1);
    });
  });
});
