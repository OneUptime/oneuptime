import Form from "../../../../Models/DatabaseModels/Form";
import FormSubmission from "../../../../Models/DatabaseModels/FormSubmission";
import FormSubmissionFollower from "../../../../Models/DatabaseModels/FormSubmissionFollower";
import FormSubmissionMessage from "../../../../Models/DatabaseModels/FormSubmissionMessage";
import StatusPage from "../../../../Models/DatabaseModels/StatusPage";
import URL from "../../../../Types/API/URL";
import Email from "../../../../Types/Email";
import NotFoundException from "../../../../Types/Exception/NotFoundException";
import {
  FORM_FOLLOW_UP_NOT_AVAILABLE_MESSAGE,
  FormFollowUpAuthor,
  PublicFormMyRequests,
  PublicFormRequest,
  PublicFormRequestSummary,
  PublicFormSubmissionFollowUp,
} from "../../../../Types/Form/FormFollowUp";
import FormTargetType from "../../../../Types/Form/FormTargetType";
import ObjectID from "../../../../Types/ObjectID";
import FormRateLimit from "../../../../Server/Middleware/FormRateLimit";
import FormService from "../../../../Server/Services/FormService";
import FormSubmissionFollowerService from "../../../../Server/Services/FormSubmissionFollowerService";
import FormSubmissionMessageService from "../../../../Server/Services/FormSubmissionMessageService";
import FormSubmissionService from "../../../../Server/Services/FormSubmissionService";
import MailService from "../../../../Server/Services/MailService";
import StatusPageService from "../../../../Server/Services/StatusPageService";
import FormFollowUp from "../../../../Server/Utils/Form/FormFollowUp";
import * as FormFollowUpRecords from "../../../../Server/Utils/Form/FormFollowUpRecords";
import * as FormTargets from "../../../../Server/Utils/Form/FormTargets";
import { beforeEach, describe, expect, jest, test } from "@jest/globals";

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const FORM_ID: ObjectID = new ObjectID("22222222-2222-4222-8222-222222222222");
const STATUS_PAGE_ID: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const SHARE_KEY: string = "44444444-4444-4444-8444-444444444444";
const SUB_ALICE_ID: ObjectID = new ObjectID(
  "55555555-5555-4555-8555-555555555555",
);
const SUB_BOB_ID: ObjectID = new ObjectID(
  "66666666-6666-4666-8666-666666666666",
);
const INCIDENT_ID: ObjectID = new ObjectID(
  "77777777-7777-4777-8777-777777777777",
);
const FOLLOWER_ALICE_ID: ObjectID = new ObjectID(
  "88888888-8888-4888-8888-888888888888",
);
const FOLLOWER_BOB_ID: ObjectID = new ObjectID(
  "99999999-9999-4999-8999-999999999999",
);

function makeForm(overrides: Partial<Form> = {}): Form {
  const form: Form = new Form();
  form.id = FORM_ID;
  form.projectId = PROJECT_ID;
  form.name = "Support Intake";
  form.shareKey = new ObjectID(SHARE_KEY);
  form.isEnabled = true;
  form.enableFollowUps = true;
  form.requireSignIn = true;
  form.allowSignedInVisitorsToSeeAllRequests = false;
  Object.assign(form, overrides);
  return form;
}

function makeSubmission(
  id: ObjectID,
  title: string,
  statusPageId?: ObjectID,
): FormSubmission {
  const sub: FormSubmission = new FormSubmission();
  sub.id = id;
  sub.projectId = PROJECT_ID;
  sub.formId = FORM_ID;
  sub.title = title;
  sub.targetType = FormTargetType.Incident;
  sub.incidentId = INCIDENT_ID;
  sub.statusPageId = statusPageId;
  sub.createdAt = new Date("2026-12-08T10:00:00.000Z");
  return sub;
}

function makeFollower(
  id: ObjectID,
  submissionId: ObjectID,
  email: string,
  isSubmitter: boolean,
): FormSubmissionFollower {
  const f: FormSubmissionFollower = new FormSubmissionFollower();
  f.id = id;
  f.projectId = PROJECT_ID;
  f.formId = FORM_ID;
  f.formSubmissionId = submissionId;
  f.email = new Email(email);
  f.isSubmitter = isSubmitter;
  f.accessToken = "a".repeat(64);
  return f;
}

describe("FormFollowUp shared visibility and status page links", () => {
  beforeEach(() => {
    jest.restoreAllMocks();
    jest.spyOn(FormService, "getFollowUpBranding").mockReturnValue({});
    jest
      .spyOn(FormFollowUpRecords, "getFormFollowUpRecordKind")
      .mockReturnValue({
        readFacts: jest.fn(async () => {
          return {
            reference: "INC-100",
            state: { name: "Investigating", color: "#f59e0b", isClosed: false },
          };
        }),
        readStateChanges: jest.fn(async () => {
          return [];
        }),
        readState: jest.fn(async () => {
          return { name: "Resolved", color: "#10b981", isClosed: true };
        }),
      } as unknown as ReturnType<
        typeof FormFollowUpRecords.getFormFollowUpRecordKind
      >);
  });

  test("default visibility (allowSignedInVisitorsToSeeAllRequests=false) restricts Bob to only his followed requests", async () => {
    const form: Form = makeForm({
      allowSignedInVisitorsToSeeAllRequests: false,
    });

    jest
      .spyOn(FormSubmissionFollowerService, "findOneBy")
      .mockResolvedValue(null);

    await expect(
      FormFollowUp.getRequest({
        form: form,
        shareKey: SHARE_KEY,
        verifiedVisitorEmail: "bob@client.com",
        access: { submissionId: SUB_ALICE_ID.toString() },
      }),
    ).rejects.toThrow(
      new NotFoundException(FORM_FOLLOW_UP_NOT_AVAILABLE_MESSAGE),
    );
  });

  test("when allowSignedInVisitorsToSeeAllRequests=true, signed-in Bob sees Alice's request in getMyRequests and can open and reply to it", async () => {
    const form: Form = makeForm({
      allowSignedInVisitorsToSeeAllRequests: true,
    });

    const aliceSub: FormSubmission = makeSubmission(
      SUB_ALICE_ID,
      "Checkout failing",
    );
    const bobSub: FormSubmission = makeSubmission(SUB_BOB_ID, "Search slow");
    const aliceFollower: FormSubmissionFollower = makeFollower(
      FOLLOWER_ALICE_ID,
      SUB_ALICE_ID,
      "alice@client.com",
      true,
    );
    const bobOwnFollower: FormSubmissionFollower = makeFollower(
      FOLLOWER_BOB_ID,
      SUB_BOB_ID,
      "bob@client.com",
      true,
    );

    // 1. getMyRequests returns BOTH submissions, marking isFollowing per submission
    jest
      .spyOn(FormSubmissionFollowerService, "findBy")
      .mockResolvedValue([bobOwnFollower]);
    jest
      .spyOn(FormSubmissionService, "findBy")
      .mockResolvedValue([aliceSub, bobSub]);
    jest
      .spyOn(FormSubmissionMessageService, "findOneBy")
      .mockResolvedValue(null);

    const mine: PublicFormMyRequests = await FormFollowUp.getMyRequests({
      form: form,
      shareKey: SHARE_KEY,
      verifiedVisitorEmail: "bob@client.com",
    });

    expect(mine.showsAllRequests).toBe(true);
    expect(mine.requests).toHaveLength(2);
    const aliceEntry: PublicFormRequestSummary | undefined = mine.requests.find(
      (r: PublicFormRequestSummary): boolean => {
        return r.submissionId === SUB_ALICE_ID.toString();
      },
    );
    const bobEntry: PublicFormRequestSummary | undefined = mine.requests.find(
      (r: PublicFormRequestSummary): boolean => {
        return r.submissionId === SUB_BOB_ID.toString();
      },
    );
    expect(aliceEntry?.isFollowing).toBe(false);
    expect(bobEntry?.isFollowing).toBe(true);

    // 2. Bob opens Alice's request without being a follower yet -> isFollowing: false
    jest
      .spyOn(FormSubmissionFollowerService, "findOneBy")
      .mockResolvedValue(null);
    jest.spyOn(FormSubmissionService, "findOneBy").mockResolvedValue(aliceSub);
    jest
      .spyOn(FormSubmissionService, "findOneById")
      .mockResolvedValue(aliceSub);
    jest
      .spyOn(FormSubmissionFollowerService, "findBy")
      .mockResolvedValue([aliceFollower]);
    jest.spyOn(FormSubmissionMessageService, "findBy").mockResolvedValue([]);

    const detail: PublicFormRequest = await FormFollowUp.getRequest({
      form: form,
      shareKey: SHARE_KEY,
      verifiedVisitorEmail: "bob@client.com",
      access: { submissionId: SUB_ALICE_ID.toString() },
    });

    expect(detail.isFollowing).toBe(false);
    expect(detail.you.email).toBe("bob@client.com");
    expect(detail.people).toHaveLength(1);
    expect(detail.people[0]!.email).toBe("alice@client.com");

    // 3. stopFollowing refuses when Bob is not following
    await expect(
      FormFollowUp.stopFollowing({
        form: form,
        shareKey: SHARE_KEY,
        verifiedVisitorEmail: "bob@client.com",
        access: { submissionId: SUB_ALICE_ID.toString() },
      }),
    ).rejects.toThrow(FORM_FOLLOW_UP_NOT_AVAILABLE_MESSAGE);

    // 4. Bob replies -> auto-follows Bob, records message, emails Alice (not Bob)
    const bobAutoFollower: FormSubmissionFollower = makeFollower(
      FOLLOWER_BOB_ID,
      SUB_ALICE_ID,
      "bob@client.com",
      false,
    );
    jest
      .spyOn(FormRateLimit, "reserveFormSubmission")
      .mockResolvedValue(undefined);
    jest.spyOn(FormService, "storeFormFiles").mockResolvedValue([]);
    jest
      .spyOn(FormSubmissionFollowerService, "create")
      .mockResolvedValue(bobAutoFollower);
    const createdMessage: FormSubmissionMessage = new FormSubmissionMessage();
    createdMessage.id = new ObjectID("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa");
    createdMessage.author = FormFollowUpAuthor.Requester;
    createdMessage.authorName = "bob@client.com";
    createdMessage.authorEmail = new Email("bob@client.com");
    createdMessage.formSubmissionFollowerId = FOLLOWER_BOB_ID;
    createdMessage.message = "We see this too!";
    createdMessage.createdAt = new Date("2026-12-08T10:15:00.000Z");
    jest
      .spyOn(FormSubmissionMessageService, "create")
      .mockResolvedValue(createdMessage);
    jest
      .spyOn(FormSubmissionMessageService, "findBy")
      .mockResolvedValue([createdMessage]);
    jest.spyOn(FormTargets, "getFormTargetHandler").mockReturnValue({
      addNote: jest.fn(async () => {}),
    } as unknown as ReturnType<typeof FormTargets.getFormTargetHandler>);
    jest
      .spyOn(FormSubmissionFollowerService, "findBy")
      .mockResolvedValueOnce([aliceFollower])
      .mockResolvedValueOnce([aliceFollower, bobAutoFollower])
      .mockResolvedValueOnce([aliceFollower, bobAutoFollower]);
    jest
      .spyOn(FormService, "getPublicFormUrl")
      .mockResolvedValue(`https://oneuptime.com/accounts/form/${SHARE_KEY}`);
    const sendMailSpy: jest.SpiedFunction<typeof MailService.sendMail> = jest
      .spyOn(MailService, "sendMail")
      .mockResolvedValue(undefined as never);

    const afterReply: PublicFormRequest = await FormFollowUp.reply({
      form: form,
      shareKey: SHARE_KEY,
      verifiedVisitorEmail: "bob@client.com",
      access: { submissionId: SUB_ALICE_ID.toString() },
      answers: { message: "We see this too!" },
    });

    expect(afterReply.isFollowing).toBe(true);
    expect(sendMailSpy).toHaveBeenCalledTimes(1);
    expect(sendMailSpy.mock.calls[0]![0].toEmail.toString()).toBe(
      "alice@client.com",
    );
  });

  test("anonymous public form visitors cannot list requests even when allowSignedInVisitorsToSeeAllRequests=true", async () => {
    const publicForm: Form = makeForm({
      requireSignIn: false,
      allowSignedInVisitorsToSeeAllRequests: true,
    });

    await expect(
      FormFollowUp.getMyRequests({
        form: publicForm,
        shareKey: SHARE_KEY,
      }),
    ).rejects.toThrow(FORM_FOLLOW_UP_NOT_AVAILABLE_MESSAGE);
  });

  test("submissions created from a live private status page link follow-up emails straight back to the status page Requests tab", async () => {
    const form: Form = makeForm({
      requireSignIn: false,
      enableFollowUps: true,
    });

    const follower: FormSubmissionFollower = makeFollower(
      FOLLOWER_ALICE_ID,
      SUB_ALICE_ID,
      "alice@client.com",
      true,
    );
    jest
      .spyOn(FormSubmissionFollowerService, "create")
      .mockResolvedValue(follower);

    const statusPage: StatusPage = new StatusPage();
    statusPage.id = STATUS_PAGE_ID;
    statusPage.isArchived = false;
    statusPage.isPublicStatusPage = false;
    statusPage.enableMasterPassword = false;
    statusPage.forms = [form];

    jest.spyOn(StatusPageService, "findOneById").mockResolvedValue(statusPage);
    jest
      .spyOn(StatusPageService, "getStatusPageURL")
      .mockResolvedValue(URL.fromString("https://status.client.example"));

    const sendMailSpy: jest.SpiedFunction<typeof MailService.sendMail> = jest
      .spyOn(MailService, "sendMail")
      .mockResolvedValue(undefined as never);

    const followUp: PublicFormSubmissionFollowUp | undefined =
      await FormFollowUp.startAfterSubmission({
        form: form,
        submissionId: SUB_ALICE_ID,
        title: "Storefront down",
        reference: "INC-99",
        signedInEmail: "alice@client.com",
        statusPageId: STATUS_PAGE_ID,
      });

    expect(followUp).toEqual({
      submissionId: SUB_ALICE_ID.toString(),
      emailedTo: "alice@client.com",
    });

    expect(sendMailSpy).toHaveBeenCalledTimes(1);
    const mail: Parameters<typeof MailService.sendMail>[0] =
      sendMailSpy.mock.calls[0]![0];
    expect(mail.vars?.["requestUrl"]).toBe(
      `https://status.client.example/requests?formId=${FORM_ID.toString()}&request=${SUB_ALICE_ID.toString()}`,
    );
    expect(mail.vars?.["isSignInRequired"]).toBe("true");
  });

  test("falls back to standalone form URL when status page is archived or no longer attaches the form", async () => {
    const form: Form = makeForm({
      requireSignIn: false,
      enableFollowUps: true,
    });

    const follower: FormSubmissionFollower = makeFollower(
      FOLLOWER_ALICE_ID,
      SUB_ALICE_ID,
      "alice@client.com",
      true,
    );
    jest
      .spyOn(FormSubmissionFollowerService, "create")
      .mockResolvedValue(follower);

    const detachedPage: StatusPage = new StatusPage();
    detachedPage.id = STATUS_PAGE_ID;
    detachedPage.isArchived = false;
    detachedPage.isPublicStatusPage = false;
    detachedPage.forms = [];

    jest
      .spyOn(StatusPageService, "findOneById")
      .mockResolvedValue(detachedPage);
    jest
      .spyOn(FormService, "getPublicFormUrl")
      .mockResolvedValue(`https://oneuptime.com/accounts/form/${SHARE_KEY}`);

    const sendMailSpy: jest.SpiedFunction<typeof MailService.sendMail> = jest
      .spyOn(MailService, "sendMail")
      .mockResolvedValue(undefined as never);

    await FormFollowUp.startAfterSubmission({
      form: form,
      submissionId: SUB_ALICE_ID,
      title: "Storefront down",
      submitterEmail: "alice@client.com",
      statusPageId: STATUS_PAGE_ID,
    });

    expect(sendMailSpy).toHaveBeenCalledTimes(1);
    expect(sendMailSpy.mock.calls[0]![0].vars?.["requestUrl"]).toContain(
      `https://oneuptime.com/accounts/form/${SHARE_KEY}?followUp=`,
    );
  });
});
