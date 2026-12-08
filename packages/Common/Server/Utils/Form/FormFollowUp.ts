import { FormSessionReader } from "../../Services/FormPrivateUserSessionService";
import FormService, { FormFileToStore } from "../../Services/FormService";
import FormSubmissionFollowerService from "../../Services/FormSubmissionFollowerService";
import FormSubmissionMessageService from "../../Services/FormSubmissionMessageService";
import FormSubmissionService from "../../Services/FormSubmissionService";
import MailService from "../../Services/MailService";
import StatusPageService from "../../Services/StatusPageService";
import UserService from "../../Services/UserService";
import Markdown, { MarkdownContentType } from "../../Types/Markdown";
import FormRateLimit from "../../Middleware/FormRateLimit";
import PostgresAppInstance from "../../Infrastructure/PostgresDatabase";
import logger, { LogAttributes } from "../Logger";
import ServerProducts from "../ServerProducts/ServerProducts";
import CaptureSpan from "../Telemetry/CaptureSpan";
import FormFollowUpToken from "./FormFollowUpToken";
import {
  FormFollowUpRecordFacts,
  FormFollowUpRecordKind,
  getFormFollowUpRecordKind,
} from "./FormFollowUpRecords";
import {
  getFormFollowUpNote,
  getFormFollowUpReplyNote,
} from "./FormSubmissionNote";
import { getFormTargetHandler } from "./FormTargets";
import Form from "../../../Models/DatabaseModels/Form";
import FormSubmission from "../../../Models/DatabaseModels/FormSubmission";
import FormSubmissionFollower from "../../../Models/DatabaseModels/FormSubmissionFollower";
import FormSubmissionMessage from "../../../Models/DatabaseModels/FormSubmissionMessage";
import StatusPage from "../../../Models/DatabaseModels/StatusPage";
import User from "../../../Models/DatabaseModels/User";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import {
  CustomFieldFile,
  readCustomFieldFiles,
} from "../../../Types/CustomField/CustomFieldFile";
import Dictionary from "../../../Types/Dictionary";
import { JSONArray } from "../../../Types/JSON";
import Email from "../../../Types/Email";
import EmailMessage from "../../../Types/Email/EmailMessage";
import EmailTemplateType from "../../../Types/Email/EmailTemplateType";
import BadDataException from "../../../Types/Exception/BadDataException";
import NotAuthenticatedException from "../../../Types/Exception/NotAuthenticatedException";
import NotAuthorizedException from "../../../Types/Exception/NotAuthorizedException";
import NotFoundException from "../../../Types/Exception/NotFoundException";
import { PublicFormBranding } from "../../../Types/Form/FormBranding";
import {
  cleanFormFollowUpName,
  FORM_FOLLOW_UP_ALREADY_FOLLOWING_MESSAGE,
  FORM_FOLLOW_UP_EMAIL_MESSAGE,
  FORM_FOLLOW_UP_FILES_FIELD_ID,
  FORM_FOLLOW_UP_MAX_PEOPLE,
  FORM_FOLLOW_UP_MESSAGE_FIELD_ID,
  FORM_FOLLOW_UP_MESSAGE_MAX_LENGTH,
  FORM_FOLLOW_UP_MESSAGE_REQUIRED_MESSAGE,
  FORM_FOLLOW_UP_MESSAGE_TOO_LONG_MESSAGE,
  FORM_FOLLOW_UP_NO_SUBMISSION_MESSAGE,
  FORM_FOLLOW_UP_NOT_AVAILABLE_MESSAGE,
  FORM_FOLLOW_UP_OFF_MESSAGE,
  FORM_FOLLOW_UP_PARAMETER,
  FORM_FOLLOW_UP_RECORD_GONE_MESSAGE,
  FORM_FOLLOW_UP_TOO_MANY_PEOPLE_MESSAGE,
  FORM_REQUEST_PARAMETER,
  FormFollowUpAuthor,
  FormFollowUpRecordFile,
  FormFollowUpRecordMessage,
  FormFollowUpRecordPerson,
  FormFollowUpRecordView,
  formatFormFollowUpCredential,
  getFormFollowUpPersonLabel,
  getFormFollowUpReplyFields,
  PublicFormMyRequests,
  PublicFormRequest,
  PublicFormRequestAccess,
  PublicFormRequestAnswer,
  PublicFormRequestMessage,
  PublicFormRequestPerson,
  PublicFormRequestState,
  PublicFormRequestStateChange,
  PublicFormRequestSummary,
  readFormFollowUpCredential,
  readFormFollowUpEmail,
} from "../../../Types/Form/FormFollowUp";
import { FORM_SIGN_IN_REQUIRED_MESSAGE } from "../../../Types/Form/FormPrivateUserSignIn";
import {
  formatFormSubmissionErrors,
  getFormFileAnswerFiles,
  PublicFormField,
  PublicFormSubmissionFollowUp,
  validateFormAnswer,
} from "../../../Types/Form/FormPublic";
import { FormFileAnswer } from "../../../Types/Form/FormFileAnswer";
import {
  FormSubmissionAnswer,
  readFormSubmissionAnswers,
} from "../../../Types/Form/FormSubmissionAnswer";
import FormTargetType, {
  readFormTargetType,
} from "../../../Types/Form/FormTargetType";
import { isStatusPageMasterPasswordRequired } from "../../../Types/StatusPage/StatusPageAccess";
import { STATUS_PAGE_FORM_ID_PARAMETER } from "../../../Types/StatusPage/StatusPageForms";
import ObjectID from "../../../Types/ObjectID";
import ProductKey from "../../../Types/Product/ProductKey";
import EmailColorUtil from "../../../Utils/Email/EmailColorUtil";
import FeedMarkdown from "../../../Utils/Markdown/FeedMarkdown";
import QueryHelper from "../../Types/Database/QueryHelper";

/*
 * FOLLOWING UP ON A FORM SUBMISSION (Common/Types/Form/FormFollowUp).
 *
 * On a form with follow-ups on, the person who submits is added to the
 * people following the submission (FormSubmissionFollower) and emailed a
 * link to it. From the form's own page they - and anybody added since -
 * read its state and its conversation with the team, write to the team,
 * add others and stop following. A responder answers from the page of the
 * record the submission created, and everybody following is emailed.
 *
 * WHO MAY OPEN A REQUEST
 *
 *  - On a form anybody can open: whoever holds a link's credential - the
 *    person's id and their token, compared in constant time. The same
 *    answer for every link that opens nothing.
 *  - On a form that asks its visitors to sign in: only a signed-in visitor
 *    whose address is one of the people following it. A link's token is
 *    not enough there.
 *
 * Every public route reads the form first through FormService, held to
 * every check a visit to it is - on, on its plan, inside its IP allowlist -
 * and refuses every request of a form whose follow-ups are off.
 *
 * WHAT THE TEAM SEES
 *
 * Everything the people following write is also a private note on the
 * record, written as OneUptime with the person's name and address - which
 * alerts the record's owners and posts to its channels as every private
 * note does. A responder's reply is a private note written as the
 * responder, so replying takes what writing a private note on the record
 * takes; reading the conversation on the record's page takes reading its
 * private notes. The submission's answers are on the record already, on the
 * private note the submission left.
 *
 * WHEN THE RECORD MOVES
 *
 * Every time the record moves into another state - acknowledged, resolved,
 * reopened, a state of the project's own - everybody following is emailed
 * its new state (tellOfStateChange), and the move shows in the request's
 * conversation, read from the record's own state timeline. The state the
 * record is created in is no move, and neither is a row filled in back in
 * its timeline: the timeline services ask only for a move of the record's
 * current state, as they refresh its chat announcement. Nobody is emailed
 * with follow-ups off, with the form's project below the plan that
 * includes forms, or with Forms off on this server. A form that is not
 * accepting submissions still tells: it takes no new requests, but the
 * people following the ones it took hear how they end.
 *
 * Emails are best-effort: one that cannot be sent is logged and the request
 * stands, so nobody is invited to send the same message again.
 */

// The most messages a request shows: far past any real conversation.
const MESSAGE_LIMIT: number = 500;

// The most requests My requests lists.
const MY_REQUESTS_LIMIT: number = 100;

// What a follower is read with, everywhere here.
const FOLLOWER_SELECT: {
  _id: true;
  projectId: true;
  formId: true;
  formSubmissionId: true;
  email: true;
  name: true;
  isSubmitter: true;
  createdAt: true;
} = {
  _id: true,
  projectId: true,
  formId: true,
  formSubmissionId: true,
  email: true,
  name: true,
  isSubmitter: true,
  createdAt: true,
};

// What a submission is read with for a follow-up.
const SUBMISSION_SELECT: {
  _id: true;
  projectId: true;
  formId: true;
  title: true;
  answers: true;
  submitterName: true;
  submitterEmail: true;
  targetType: true;
  incidentId: true;
  alertId: true;
  scheduledMaintenanceId: true;
  statusPageId: true;
  createdAt: true;
} = {
  _id: true,
  projectId: true,
  formId: true,
  title: true,
  answers: true,
  submitterName: true,
  submitterEmail: true,
  targetType: true,
  incidentId: true,
  alertId: true,
  scheduledMaintenanceId: true,
  statusPageId: true,
  createdAt: true,
};

// The person reading a request on the form's page or a status page.
interface FormFollowUpReader {
  submissionId: ObjectID;
  // Null when viewing another person's request via allowSignedInVisitorsToSeeAllRequests without following yet.
  follower: FormSubmissionFollower | null;
  // On a form that asks its visitors to sign in, or a private status page: the address signed in.
  signedInAs?: string | undefined;
  isFollowing: boolean;
}

// What every public route hands over: the form, already read and checked.
export interface FormFollowUpPublicRequest {
  // Read with FormService.getFormForFollowUp.
  form: Form;
  // The form's link key, which its hourly ceilings are counted by.
  shareKey: string;
  formSession?: FormSessionReader | undefined;
  // Verified email from an authenticated StatusPagePrivateUser session.
  verifiedVisitorEmail?: string | null | undefined;
}

// Who wrote a message the people following are emailed about.
interface FormFollowUpMessageAuthor {
  name: string;
  // The person following who wrote it, who is not emailed about it.
  followerId?: ObjectID | undefined;
  // Lowercase email of the requester author, excluded from self-email even if not following.
  email?: string | undefined;
}

/*
 * A record that moved into another state, as its state timeline service
 * tells: what it is, its project, and the state it moved into.
 */
export interface FormFollowUpStateChange {
  recordType: FormTargetType;
  recordId: ObjectID;
  projectId: ObjectID;
  stateId: ObjectID;
}

export default class FormFollowUp {
  /**
   * After a submission, on a form with follow-ups on: the submitter
   * follows it - by the address they signed in with, on a form that asks
   * its visitors to sign in, else the address they gave - and is emailed a
   * link to it. What the thank-you screen is told, or nothing when there is
   * nobody to follow it (no address given). Never throws: the submission
   * stands whatever happens here.
   */
  @CaptureSpan()
  public static async startAfterSubmission(data: {
    form: Form;
    submissionId: ObjectID;
    title?: string | undefined;
    reference?: string | undefined;
    submitterName?: string | undefined;
    submitterEmail?: string | undefined;
    signedInEmail?: string | null | undefined;
    statusPageId?: ObjectID | undefined;
  }): Promise<PublicFormSubmissionFollowUp | undefined> {
    try {
      const verifiedSignedInEmail: string | null = readFormFollowUpEmail(
        data.signedInEmail,
      );

      const email: string | null = data.form.requireSignIn
        ? verifiedSignedInEmail
        : verifiedSignedInEmail || readFormFollowUpEmail(data.submitterEmail);

      if (!email) {
        return undefined;
      }

      const follower: FormSubmissionFollower = await this.addFollower({
        form: data.form,
        submissionId: data.submissionId,
        email: email,
        name: cleanFormFollowUpName(data.submitterName).name,
        isSubmitter: true,
      });

      const linkInfo: { url: string; isSignInRequired: boolean } =
        await this.getLinkWithContext({
          form: data.form,
          follower: follower,
          statusPageId: data.statusPageId,
        });

      await this.sendEmail({
        form: data.form,
        to: email,
        subject: `Your request: ${this.getSubjectTitle({
          title: data.title,
          reference: data.reference,
        })}`,
        templateType: EmailTemplateType.FormFollowUpStarted,
        vars: {
          formName: this.getFormName(data.form),
          requestTitle: this.getTitleText({
            title: data.title,
            reference: data.reference,
          }),
          requestUrl: linkInfo.url,
          isSignInRequired: linkInfo.isSignInRequired ? "true" : "",
        },
      });

      if (data.form.requireSignIn || Boolean(verifiedSignedInEmail)) {
        return {
          submissionId: data.submissionId.toString(),
          emailedTo: email,
        };
      }

      return {
        credential: formatFormFollowUpCredential({
          followerId: follower.id!.toString(),
          token: follower.accessToken!,
        }),
        emailedTo: email,
      };
    } catch (err) {
      logger.error(
        `FormFollowUp: could not start following submission ${data.submissionId.toString()} of form ${data.form.id?.toString()}. The submission stands.`,
        this.getLogAttributes(data.form),
      );
      logger.error(err, this.getLogAttributes(data.form));

      return undefined;
    }
  }

  /*
   * ---------------------------------------------------------------------
   * The form's page.
   * ---------------------------------------------------------------------
   */

  // One request, for the person the access names.
  @CaptureSpan()
  public static async getRequest(
    data: FormFollowUpPublicRequest & { access: PublicFormRequestAccess },
  ): Promise<PublicFormRequest> {
    const reader: FormFollowUpReader = await this.findReader(data);

    return await this.buildRequest({ form: data.form, reader: reader });
  }

  /**
   * A message from the person the access names: text, files or both,
   * checked as a form's own Markdown and file questions are. Kept with the
   * submission, written on the record as a private note with its files -
   * which tells the record's owners - and emailed to everybody else
   * following. Counted against the form's hourly ceiling, as a submission
   * is: each one reaches the team.
   */
  @CaptureSpan()
  public static async reply(
    data: FormFollowUpPublicRequest & {
      access: PublicFormRequestAccess;
      answers: unknown;
    },
  ): Promise<PublicFormRequest> {
    const reader: FormFollowUpReader = await this.findReader(data);

    const reply: { message: string; files: Array<FormFileAnswer> } =
      this.readReply(data.answers);

    const submission: FormSubmission = await this.getSubmission(
      reader.submissionId,
    );

    const target: { type: FormTargetType; id: ObjectID } | null =
      this.getTarget(submission);

    // A record deleted: nobody would read the message.
    if (!target || !(await this.readFacts(submission))) {
      throw new BadDataException(FORM_FOLLOW_UP_RECORD_GONE_MESSAGE);
    }

    await FormRateLimit.reserveFormSubmission({ shareKey: data.shareKey });

    const files: Array<CustomFieldFile> = await FormService.storeFormFiles({
      form: data.form,
      shareKey: data.shareKey,
      files: reply.files.map((file: FormFileAnswer): FormFileToStore => {
        return { label: "Files", file: file };
      }),
      context: "a form's follow-up message",
    });

    /*
     * When a signed-in visitor replies to a teammate's request visible via
     * allowSignedInVisitorsToSeeAllRequests, add them as a follower if there
     * is room so they hear back on subsequent team replies and state changes.
     */
    let activeFollower: FormSubmissionFollower | null = reader.follower;

    if (!activeFollower && reader.signedInAs) {
      try {
        const people: Array<FormSubmissionFollower> = await this.getPeople(
          submission.id!,
        );

        const existing: FormSubmissionFollower | undefined = people.find(
          (person: FormSubmissionFollower): boolean => {
            return (
              person.email?.toString().toLowerCase() === reader.signedInAs
            );
          },
        );

        if (existing) {
          activeFollower = existing;
        } else if (people.length < FORM_FOLLOW_UP_MAX_PEOPLE) {
          activeFollower = await this.addFollower({
            form: data.form,
            submissionId: submission.id!,
            email: reader.signedInAs,
            isSubmitter: false,
          });
        }
      } catch (err) {
        logger.error(
          `FormFollowUp: could not auto-follow submission ${submission.id?.toString()} on reply.`,
          this.getLogAttributes(data.form),
        );
        logger.error(err, this.getLogAttributes(data.form));
      }
    }

    const authorEmailText: string =
      activeFollower?.email?.toString() || reader.signedInAs || "";
    const authorName: string = getFormFollowUpPersonLabel({
      name: activeFollower?.name,
      email: authorEmailText,
    });

    // Made inert where it is shown: on the page, in emails, on the note.
    const message: string = reply.message
      ? FeedMarkdown.writtenOutside(reply.message).toString()
      : "";

    try {
      const created: FormSubmissionMessage = new FormSubmissionMessage();
      created.projectId = data.form.projectId!;
      created.formId = data.form.id!;
      created.formSubmissionId = submission.id!;
      created.author = FormFollowUpAuthor.Requester;

      if (activeFollower?.id) {
        created.formSubmissionFollowerId = activeFollower.id;
      }

      created.authorName = authorName;

      if (activeFollower?.email) {
        created.authorEmail = activeFollower.email;
      } else if (authorEmailText) {
        created.authorEmail = new Email(authorEmailText);
      }

      created.message = message;
      created.files = files as unknown as JSONArray;

      await FormSubmissionMessageService.create({
        data: created,
        props: { isRoot: true },
      });
    } catch (err) {
      await FormService.deleteStoredFormFiles({
        form: data.form,
        files: files,
      });

      throw err;
    }

    // The team reads it on the record, with its files.
    try {
      await getFormTargetHandler(target.type).addNote({
        form: data.form,
        createdId: target.id,
        note: getFormFollowUpNote({
          formName: data.form.name,
          authorName: activeFollower?.name,
          authorEmail: authorEmailText,
          message: reply.message,
        }),
        attachments: files,
      });
    } catch (err) {
      logger.error(
        `FormFollowUp: could not write a follow-up message of submission ${submission.id?.toString()} on its record. The message is kept.`,
        this.getLogAttributes(data.form),
      );
      logger.error(err, this.getLogAttributes(data.form));
    }

    await this.emailPeopleFollowing({
      form: data.form,
      submission: submission,
      author: {
        name: authorName,
        followerId: activeFollower?.id,
        email: authorEmailText ? authorEmailText.toLowerCase() : undefined,
      },
      message: message,
      fileNames: files.map((file: CustomFieldFile): string => {
        return file.name;
      }),
    });

    return await this.buildRequest({
      form: data.form,
      reader: {
        ...reader,
        follower: activeFollower,
        isFollowing: Boolean(activeFollower),
      },
    });
  }

  /**
   * Somebody added by a person following the request: emailed a link of
   * their own. At most FORM_FOLLOW_UP_MAX_PEOPLE follow one request.
   */
  @CaptureSpan()
  public static async addPerson(
    data: FormFollowUpPublicRequest & {
      access: PublicFormRequestAccess;
      email: unknown;
      name: unknown;
    },
  ): Promise<PublicFormRequest> {
    const reader: FormFollowUpReader = await this.findReader(data);

    const person: { email: string; name?: string | undefined } =
      this.readPerson({ email: data.email, name: data.name });

    const submission: FormSubmission = await this.getSubmission(
      reader.submissionId,
    );

    await FormRateLimit.reserveFormSubmission({ shareKey: data.shareKey });

    await this.addPersonTo({
      form: data.form,
      submission: submission,
      email: person.email,
      name: person.name,
      addedBy: getFormFollowUpPersonLabel({
        name: reader.follower?.name,
        email: reader.follower?.email?.toString() || reader.signedInAs,
      }),
    });

    return await this.buildRequest({ form: data.form, reader: reader });
  }

  // The person the access names stops following: their link stops working.
  @CaptureSpan()
  public static async stopFollowing(
    data: FormFollowUpPublicRequest & { access: PublicFormRequestAccess },
  ): Promise<void> {
    const reader: FormFollowUpReader = await this.findReader(data);

    if (!reader.follower) {
      throw new NotFoundException(FORM_FOLLOW_UP_NOT_AVAILABLE_MESSAGE);
    }

    await FormSubmissionFollowerService.deleteOneById({
      id: reader.follower.id!,
      props: { isRoot: true },
    });
  }

  /**
   * My requests: on a form that asks its visitors to sign in, or when accessed
   * by an authenticated private status page visitor, every request of the form
   * the signed-in visitor may view (those their address follows, or all
   * requests of the form when allowSignedInVisitorsToSeeAllRequests is on),
   * newest activity first.
   */
  @CaptureSpan()
  public static async getMyRequests(
    data: FormFollowUpPublicRequest,
  ): Promise<PublicFormMyRequests> {
    this.assertFollowUpsOn(data.form);

    const hasVerifiedVisitor: boolean = Boolean(
      readFormFollowUpEmail(data.verifiedVisitorEmail),
    );

    if (!data.form.requireSignIn && !hasVerifiedVisitor) {
      throw new NotFoundException(FORM_FOLLOW_UP_NOT_AVAILABLE_MESSAGE);
    }

    const signedInAs: string = await this.getSignedInEmail(data);
    const showsAllRequests: boolean =
      data.form.allowSignedInVisitorsToSeeAllRequests === true;

    const following: Array<FormSubmissionFollower> =
      await FormSubmissionFollowerService.findBy({
        query: {
          formId: data.form.id!,
          email: new Email(signedInAs),
        },
        select: { formSubmissionId: true },
        sort: { createdAt: SortOrder.Descending },
        limit: MY_REQUESTS_LIMIT,
        skip: 0,
        props: { isRoot: true },
      });

    const followedSubmissionIds: Set<string> = new Set(
      following
        .map((follower: FormSubmissionFollower): string => {
          return follower.formSubmissionId?.toString() || "";
        })
        .filter(Boolean),
    );

    let submissions: Array<FormSubmission> = [];

    if (showsAllRequests) {
      submissions = await FormSubmissionService.findBy({
        query: {
          formId: data.form.id!,
        },
        select: SUBMISSION_SELECT,
        sort: { createdAt: SortOrder.Descending },
        limit: MY_REQUESTS_LIMIT,
        skip: 0,
        props: { isRoot: true },
      });
    } else if (followedSubmissionIds.size > 0) {
      submissions = await FormSubmissionService.findBy({
        query: {
          _id: QueryHelper.any(Array.from(followedSubmissionIds)),
          formId: data.form.id!,
        },
        select: SUBMISSION_SELECT,
        limit: MY_REQUESTS_LIMIT,
        skip: 0,
        props: { isRoot: true },
      });
    }

    const requests: Array<PublicFormRequestSummary> = [];

    for (const submission of submissions) {
      const lastMessage: FormSubmissionMessage | null =
        await FormSubmissionMessageService.findOneBy({
          query: { formSubmissionId: submission.id! },
          select: { createdAt: true },
          sort: { createdAt: SortOrder.Descending },
          props: { isRoot: true },
        });

      const submittedAt: Date = submission.createdAt || new Date();
      const facts: FormFollowUpRecordFacts | null =
        await this.readFacts(submission);

      const summary: PublicFormRequestSummary = {
        submissionId: submission.id!.toString(),
        title: this.getRequestTitle({ form: data.form, submission }),
        submittedAt: submittedAt.toISOString(),
        lastActivityAt: (lastMessage?.createdAt || submittedAt).toISOString(),
        state: facts?.state || null,
        isFollowing: followedSubmissionIds.has(submission.id!.toString()),
      };

      if (facts?.reference) {
        summary.reference = facts.reference;
      }

      requests.push(summary);
    }

    requests.sort(
      (a: PublicFormRequestSummary, b: PublicFormRequestSummary): number => {
        return b.lastActivityAt.localeCompare(a.lastActivityAt);
      },
    );

    const branding: PublicFormBranding = FormService.getFollowUpBranding(
      data.form,
    );

    return {
      formName: this.getFormName(data.form),
      ...branding,
      signedInAs: signedInAs,
      showsAllRequests: showsAllRequests,
      requests: requests,
    };
  }

  /*
   * ---------------------------------------------------------------------
   * The record's page in the dashboard.
   * ---------------------------------------------------------------------
   */

  /**
   * The follow-up of the record a submission created, for somebody who may
   * read the record and its private notes: who sent it, who follows it,
   * the conversation, and whether the reader may reply - who may edit the
   * record may. Null for a record no submission created - most records,
   * whose page asks all the same - and NotFound for one the reader may not
   * read.
   */
  @CaptureSpan()
  public static async getForRecord(data: {
    recordType: FormTargetType;
    recordId: ObjectID;
    props: DatabaseCommonInteractionProps;
  }): Promise<FormFollowUpRecordView | null> {
    const kind: FormFollowUpRecordKind = getFormFollowUpRecordKind(
      data.recordType,
    );

    const record: { id?: ObjectID | null | undefined } | null =
      await kind.findReadable({ id: data.recordId, props: data.props });

    if (!record) {
      throw new NotFoundException(FORM_FOLLOW_UP_NO_SUBMISSION_MESSAGE);
    }

    await kind.assertMayReadNotes({ id: data.recordId, props: data.props });

    const submission: FormSubmission | null = await this.findSubmissionOf({
      recordType: data.recordType,
      recordId: data.recordId,
    });

    if (!submission) {
      return null;
    }

    const form: Form | null = await FormService.findOneById({
      id: submission.formId!,
      select: { _id: true, name: true, enableFollowUps: true },
      props: { isRoot: true },
    });

    const canReply: boolean = await this.mayEditRecord({
      kind: kind,
      recordId: data.recordId,
      props: data.props,
    });

    const people: Array<FormSubmissionFollower> = await this.getPeople(
      submission.id!,
    );

    const messages: Array<FormSubmissionMessage> = await this.getMessages(
      submission.id!,
    );

    const view: FormFollowUpRecordView = {
      submissionId: submission.id!.toString(),
      formId: submission.formId!.toString(),
      formName: (form?.name || "").trim(),
      isFollowUpOn: Boolean(form?.enableFollowUps),
      submittedAt: (submission.createdAt || new Date()).toISOString(),
      people: people.map(
        (person: FormSubmissionFollower): FormFollowUpRecordPerson => {
          return {
            id: person.id!.toString(),
            ...(person.name ? { name: person.name } : {}),
            email: person.email?.toString() || "",
            isSubmitter: Boolean(person.isSubmitter),
            addedAt: (person.createdAt || new Date()).toISOString(),
          };
        },
      ),
      messages: messages.map(
        (message: FormSubmissionMessage): FormFollowUpRecordMessage => {
          return {
            id: message.id!.toString(),
            createdAt: (message.createdAt || new Date()).toISOString(),
            author: this.readAuthor(message.author),
            authorName: (message.authorName || "").trim(),
            ...(message.authorEmail
              ? { authorEmail: message.authorEmail.toString() }
              : {}),
            text: message.message || "",
            files: readCustomFieldFiles(message.files).map(
              (file: CustomFieldFile): FormFollowUpRecordFile => {
                return {
                  fileId: file.fileId,
                  name: file.name,
                  fileType: file.fileType,
                  size: file.size,
                };
              },
            ),
          };
        },
      ),
      canReply: canReply && Boolean(form?.enableFollowUps),
      maxPeople: FORM_FOLLOW_UP_MAX_PEOPLE,
    };

    if (submission.submitterName) {
      view.submitterName = submission.submitterName;
    }

    if (submission.submitterEmail) {
      view.submitterEmail = submission.submitterEmail.toString();
    }

    return view;
  }

  // The record's follow-up after a change made to it, which it has.
  private static async getChangedRecordView(data: {
    recordType: FormTargetType;
    recordId: ObjectID;
    props: DatabaseCommonInteractionProps;
  }): Promise<FormFollowUpRecordView> {
    const view: FormFollowUpRecordView | null = await this.getForRecord(data);

    if (!view) {
      throw new NotFoundException(FORM_FOLLOW_UP_NO_SUBMISSION_MESSAGE);
    }

    return view;
  }

  /**
   * A responder's reply, from the record's page: a private note on the
   * record, written as the responder - held to every rule a note written
   * there is - then kept with the submission and emailed to everybody
   * following it.
   */
  @CaptureSpan()
  public static async replyFromRecord(data: {
    recordType: FormTargetType;
    recordId: ObjectID;
    message: unknown;
    props: DatabaseCommonInteractionProps;
  }): Promise<FormFollowUpRecordView> {
    const message: string = this.readTeamMessage(data.message);

    const context: {
      kind: FormFollowUpRecordKind;
      submission: FormSubmission;
      form: Form;
    } = await this.getRecordForChange(data);

    await context.kind.addNoteAs({
      id: data.recordId,
      projectId: context.submission.projectId!,
      note: getFormFollowUpReplyNote({ message: message }),
      props: data.props,
    });

    const authorName: string = await this.getUserName(data.props.userId);

    const created: FormSubmissionMessage = new FormSubmissionMessage();
    created.projectId = context.submission.projectId!;
    created.formId = context.submission.formId!;
    created.formSubmissionId = context.submission.id!;
    created.author = FormFollowUpAuthor.Team;
    created.authorName = authorName;
    created.message = message;

    if (data.props.userId) {
      created.createdByUserId = data.props.userId;
    }

    await FormSubmissionMessageService.create({
      data: created,
      props: { isRoot: true },
    });

    await this.emailPeopleFollowing({
      form: context.form,
      submission: context.submission,
      author: { name: authorName },
      message: message,
      fileNames: [],
    });

    return await this.getChangedRecordView(data);
  }

  // Somebody added from the record's page, by somebody who may edit it.
  @CaptureSpan()
  public static async addPersonFromRecord(data: {
    recordType: FormTargetType;
    recordId: ObjectID;
    email: unknown;
    name: unknown;
    props: DatabaseCommonInteractionProps;
  }): Promise<FormFollowUpRecordView> {
    const person: { email: string; name?: string | undefined } =
      this.readPerson({ email: data.email, name: data.name });

    const context: {
      kind: FormFollowUpRecordKind;
      submission: FormSubmission;
      form: Form;
    } = await this.getRecordForChange(data);

    await this.addPersonTo({
      form: context.form,
      submission: context.submission,
      email: person.email,
      name: person.name,
      addedBy: (await this.getUserName(data.props.userId)) || "The team",
    });

    return await this.getChangedRecordView(data);
  }

  // Somebody taken off the request from the record's page.
  @CaptureSpan()
  public static async removePersonFromRecord(data: {
    recordType: FormTargetType;
    recordId: ObjectID;
    followerId: ObjectID;
    props: DatabaseCommonInteractionProps;
  }): Promise<FormFollowUpRecordView> {
    const context: {
      kind: FormFollowUpRecordKind;
      submission: FormSubmission;
      form: Form;
    } = await this.getRecordForChange(data);

    const follower: FormSubmissionFollower | null =
      await FormSubmissionFollowerService.findOneBy({
        query: {
          _id: data.followerId.toString(),
          formSubmissionId: context.submission.id!,
        },
        select: { _id: true },
        props: { isRoot: true },
      });

    if (!follower) {
      throw new NotFoundException("That person is not following this request.");
    }

    await FormSubmissionFollowerService.deleteOneById({
      id: follower.id!,
      props: { isRoot: true },
    });

    return await this.getChangedRecordView(data);
  }

  /*
   * ---------------------------------------------------------------------
   * The record moved into another state.
   * ---------------------------------------------------------------------
   */

  /**
   * What a state timeline service calls once a record's current state
   * moved - never for the state it is created in, nor for a row filled in
   * back in its timeline: tellOfStateChange, in the background, so the
   * change never waits for an email and never fails for one. Without a
   * database (a unit test of a service) nothing is read, and nobody told.
   */
  public static tellOfStateChangeInBackground(
    data: FormFollowUpStateChange,
  ): void {
    if (!PostgresAppInstance?.isConnected?.()) {
      return;
    }

    this.tellOfStateChange(data).catch((err: Error) => {
      const attributes: LogAttributes = {
        projectId: data.projectId.toString(),
      };

      logger.error(
        `FormFollowUp: could not tell the people following the request of ${data.recordType} ${data.recordId.toString()} of its new state.`,
        attributes,
      );
      logger.error(err, attributes);
    });
  }

  /**
   * Everybody following the request a record was created by is emailed the
   * state the record moved into, each with their own link. Nobody, for a
   * record no submission created - most of them - and nobody with the
   * form's follow-ups off, its project below the plan that includes forms,
   * or Forms off on this server. How many were emailed.
   */
  @CaptureSpan()
  public static async tellOfStateChange(
    data: FormFollowUpStateChange,
  ): Promise<number> {
    const submission: FormSubmission | null = await this.findSubmissionOf({
      recordType: data.recordType,
      recordId: data.recordId,
    });

    if (
      !submission ||
      !submission.formId ||
      submission.projectId?.toString() !== data.projectId.toString()
    ) {
      return 0;
    }

    /*
     * Its follow-ups switch, not its Accepting Submissions one: a form that
     * takes no new requests still has the ones it took, and the people
     * following them hear how they end, as they hear the team's replies.
     */
    const form: Form | null = await FormService.findOneById({
      id: submission.formId,
      select: {
        _id: true,
        projectId: true,
        name: true,
        requireSignIn: true,
        enableFollowUps: true,
      },
      props: { isRoot: true },
    });

    if (!form || !form.enableFollowUps) {
      return 0;
    }

    const people: Array<FormSubmissionFollower> =
      await FormSubmissionFollowerService.findBy({
        query: { formSubmissionId: submission.id! },
        select: { ...FOLLOWER_SELECT, accessToken: true },
        sort: { createdAt: SortOrder.Ascending },
        limit: FORM_FOLLOW_UP_MAX_PEOPLE + 1,
        skip: 0,
        props: { isRoot: true },
      });

    if (people.length === 0) {
      return 0;
    }

    if (await ServerProducts.getOffReasonOfServerWork(ProductKey.Forms)) {
      return 0;
    }

    if (!(await FormService.isProjectOnPlan(data.projectId))) {
      return 0;
    }

    const kind: FormFollowUpRecordKind = getFormFollowUpRecordKind(
      data.recordType,
    );

    const state: PublicFormRequestState | null = await kind.readState({
      projectId: data.projectId,
      stateId: data.stateId,
    });

    // The record's number - and null once the record is gone.
    const facts: FormFollowUpRecordFacts | null =
      await this.readFacts(submission);

    if (!state || !facts) {
      return 0;
    }

    const requestTitle: string = this.getTitleText({
      title: this.getRequestTitle({ form: form, submission: submission }),
      reference: facts.reference,
    });

    let emailed: number = 0;

    for (const person of people) {
      const email: string = person.email?.toString() || "";

      if (!email) {
        continue;
      }

      try {
        const linkInfo: { url: string; isSignInRequired: boolean } =
          await this.getLinkWithContext({
            form: form,
            follower: person,
            statusPageId: submission.statusPageId,
          });

        await this.sendEmail({
          form: form,
          to: email,
          subject: `Your request is now ${state.name}: ${requestTitle}`,
          templateType: EmailTemplateType.FormFollowUpStateChanged,
          vars: {
            formName: this.getFormName(form),
            requestTitle: requestTitle,
            currentState: state.name,
            // The state's colour, as the email may draw it: #rrggbb or nothing.
            ...EmailColorUtil.getTemplateVariables("currentState", state.color),
            isClosed: state.isClosed ? "true" : "",
            requestUrl: linkInfo.url,
            isSignInRequired: linkInfo.isSignInRequired ? "true" : "",
          },
        });

        emailed++;
      } catch (err) {
        logger.error(
          `FormFollowUp: could not tell a person following submission ${submission.id?.toString()} of its record's new state.`,
          this.getLogAttributes(form),
        );
        logger.error(err, this.getLogAttributes(form));
      }
    }

    return emailed;
  }

  /*
   * ---------------------------------------------------------------------
   * Reading who is asking.
   * ---------------------------------------------------------------------
   */

  /*
   * The person following a request the access names, on the form the route
   * read - or the one answer every request they may not open gets.
   */
  private static async findReader(
    data: FormFollowUpPublicRequest & { access: PublicFormRequestAccess },
  ): Promise<FormFollowUpReader> {
    this.assertFollowUpsOn(data.form);

    const access: PublicFormRequestAccess = data.access || {};

    const hasVerifiedVisitor: boolean = Boolean(
      readFormFollowUpEmail(data.verifiedVisitorEmail),
    );

    if (data.form.requireSignIn || (hasVerifiedVisitor && !access.credential)) {
      const signedInAs: string = await this.getSignedInEmail(data);

      const submissionId: ObjectID | null = await this.getSubmissionIdOfAccess({
        form: data.form,
        access: access,
      });

      if (!submissionId) {
        throw new NotFoundException(FORM_FOLLOW_UP_NOT_AVAILABLE_MESSAGE);
      }

      const follower: FormSubmissionFollower | null =
        await FormSubmissionFollowerService.findOneBy({
          query: {
            formId: data.form.id!,
            formSubmissionId: submissionId,
            email: new Email(signedInAs),
          },
          select: FOLLOWER_SELECT,
          props: { isRoot: true },
        });

      if (follower) {
        return {
          submissionId: submissionId,
          follower: follower,
          signedInAs: signedInAs,
          isFollowing: true,
        };
      }

      if (data.form.allowSignedInVisitorsToSeeAllRequests === true) {
        const submission: FormSubmission | null =
          await FormSubmissionService.findOneBy({
            query: {
              _id: submissionId.toString(),
              formId: data.form.id!,
            },
            select: { _id: true },
            props: { isRoot: true },
          });

        if (submission) {
          return {
            submissionId: submissionId,
            follower: null,
            signedInAs: signedInAs,
            isFollowing: false,
          };
        }
      }

      throw new NotFoundException(FORM_FOLLOW_UP_NOT_AVAILABLE_MESSAGE);
    }

    const credential: { followerId: string; token: string } | null =
      readFormFollowUpCredential(access.credential);

    const follower: FormSubmissionFollower | null = credential
      ? await FormSubmissionFollowerService.findOneBy({
          query: {
            _id: credential.followerId,
            formId: data.form.id!,
          },
          select: { ...FOLLOWER_SELECT, accessToken: true },
          props: { isRoot: true },
        })
      : null;

    // Compared whatever was found, so every refusal takes the same path.
    const isOwnLink: boolean = FormFollowUpToken.matches({
      stored: follower?.accessToken,
      presented: credential?.token,
    });

    if (!follower || !isOwnLink) {
      throw new NotFoundException(FORM_FOLLOW_UP_NOT_AVAILABLE_MESSAGE);
    }

    return {
      submissionId: follower.formSubmissionId!,
      follower: follower,
      isFollowing: true,
    };
  }

  /*
   * The submission a signed-in visitor asks for: by its id, or by the
   * person a link of theirs names (a link emailed before the form asked its
   * visitors to sign in still opens the right request, for its person).
   */
  private static async getSubmissionIdOfAccess(data: {
    form: Form;
    access: PublicFormRequestAccess;
  }): Promise<ObjectID | null> {
    const submissionId: string = String(data.access.submissionId || "")
      .trim()
      .toLowerCase();

    if (submissionId && ObjectID.isValidUUID(submissionId)) {
      return new ObjectID(submissionId);
    }

    const credential: { followerId: string; token: string } | null =
      readFormFollowUpCredential(data.access.credential);

    if (!credential) {
      return null;
    }

    const follower: FormSubmissionFollower | null =
      await FormSubmissionFollowerService.findOneBy({
        query: { _id: credential.followerId, formId: data.form.id! },
        select: { formSubmissionId: true },
        props: { isRoot: true },
      });

    return follower?.formSubmissionId || null;
  }

  private static async getSignedInEmail(
    data: FormFollowUpPublicRequest,
  ): Promise<string> {
    const verifiedVisitor: string | null = readFormFollowUpEmail(
      data.verifiedVisitorEmail,
    );

    if (verifiedVisitor) {
      return verifiedVisitor;
    }

    const signedInAs: string | null = await FormService.findSignedInEmail({
      form: data.form,
      formSession: data.formSession,
    });

    if (!signedInAs) {
      throw new NotAuthenticatedException(FORM_SIGN_IN_REQUIRED_MESSAGE);
    }

    return signedInAs;
  }

  private static assertFollowUpsOn(form: Form): void {
    if (!form.enableFollowUps) {
      throw new NotFoundException(FORM_FOLLOW_UP_NOT_AVAILABLE_MESSAGE);
    }
  }

  /*
   * The submission a record's page asks about, and the record itself, for
   * somebody who may change its follow-up: who may edit the record, on a
   * form whose follow-ups are on.
   */
  private static async getRecordForChange(data: {
    recordType: FormTargetType;
    recordId: ObjectID;
    props: DatabaseCommonInteractionProps;
  }): Promise<{
    kind: FormFollowUpRecordKind;
    submission: FormSubmission;
    form: Form;
  }> {
    const kind: FormFollowUpRecordKind = getFormFollowUpRecordKind(
      data.recordType,
    );

    const record: { id?: ObjectID | null | undefined } | null =
      await kind.findReadable({ id: data.recordId, props: data.props });

    if (!record) {
      throw new NotFoundException(FORM_FOLLOW_UP_NO_SUBMISSION_MESSAGE);
    }

    if (
      !(await this.mayEditRecord({
        kind: kind,
        recordId: data.recordId,
        props: data.props,
      }))
    ) {
      throw new NotAuthorizedException(
        "Only people who may edit this record can reply to the people following its request, or change who follows it.",
      );
    }

    const submission: FormSubmission | null = await this.findSubmissionOf({
      recordType: data.recordType,
      recordId: data.recordId,
    });

    if (!submission) {
      throw new NotFoundException(FORM_FOLLOW_UP_NO_SUBMISSION_MESSAGE);
    }

    const form: Form | null = await FormService.findOneById({
      id: submission.formId!,
      select: {
        _id: true,
        projectId: true,
        name: true,
        shareKey: true,
        requireSignIn: true,
        enableFollowUps: true,
      },
      props: { isRoot: true },
    });

    if (!form) {
      throw new NotFoundException(FORM_FOLLOW_UP_NO_SUBMISSION_MESSAGE);
    }

    if (!form.enableFollowUps) {
      throw new BadDataException(FORM_FOLLOW_UP_OFF_MESSAGE);
    }

    return { kind: kind, submission: submission, form: form };
  }

  // Whether the caller may edit the record: asked as an update would be.
  private static async mayEditRecord(data: {
    kind: FormFollowUpRecordKind;
    recordId: ObjectID;
    props: DatabaseCommonInteractionProps;
  }): Promise<boolean> {
    if (!data.props.userId && !data.props.isRoot) {
      return false;
    }

    try {
      return Boolean(
        await data.kind.findUpdatable({
          id: data.recordId,
          props: data.props,
        }),
      );
    } catch (err) {
      if (!(err instanceof NotAuthorizedException)) {
        logger.error(err);
      }

      return false;
    }
  }

  private static async findSubmissionOf(data: {
    recordType: FormTargetType;
    recordId: ObjectID;
  }): Promise<FormSubmission | null> {
    const column: "incidentId" | "alertId" | "scheduledMaintenanceId" =
      data.recordType === FormTargetType.Alert
        ? "alertId"
        : data.recordType === FormTargetType.ScheduledMaintenance
          ? "scheduledMaintenanceId"
          : "incidentId";

    return await FormSubmissionService.findOneBy({
      query: { [column]: data.recordId },
      select: SUBMISSION_SELECT,
      props: { isRoot: true },
    });
  }

  /*
   * ---------------------------------------------------------------------
   * Reading what is asked for.
   * ---------------------------------------------------------------------
   */

  /*
   * A reply's text and files, checked as a form's own Markdown and file
   * questions are (validateFormAnswer): at least one of them, the text at
   * most FORM_FOLLOW_UP_MESSAGE_MAX_LENGTH characters.
   */
  private static readReply(answers: unknown): {
    message: string;
    files: Array<FormFileAnswer>;
  } {
    const values: Record<string, unknown> =
      answers && typeof answers === "object" && !Array.isArray(answers)
        ? (answers as Record<string, unknown>)
        : {};

    const fields: Array<PublicFormField> = getFormFollowUpReplyFields();
    const messageField: PublicFormField = fields.find(
      (field: PublicFormField): boolean => {
        return field.id === FORM_FOLLOW_UP_MESSAGE_FIELD_ID;
      },
    )!;
    const filesField: PublicFormField = fields.find(
      (field: PublicFormField): boolean => {
        return field.id === FORM_FOLLOW_UP_FILES_FIELD_ID;
      },
    )!;

    const errors: Array<string> = [];

    const messageAnswer: ReturnType<typeof validateFormAnswer> =
      validateFormAnswer({
        field: messageField,
        answer: values[FORM_FOLLOW_UP_MESSAGE_FIELD_ID],
      });

    const filesAnswer: ReturnType<typeof validateFormAnswer> =
      validateFormAnswer({
        field: filesField,
        answer: values[FORM_FOLLOW_UP_FILES_FIELD_ID],
      });

    if (!messageAnswer.isValid) {
      errors.push(...messageAnswer.errors);
    }

    if (!filesAnswer.isValid) {
      errors.push(...filesAnswer.errors);
    }

    if (errors.length > 0) {
      throw new BadDataException(formatFormSubmissionErrors(errors));
    }

    const message: string =
      messageAnswer.isValid && typeof messageAnswer.value === "string"
        ? messageAnswer.value
        : "";

    const files: Array<FormFileAnswer> =
      filesAnswer.isValid && filesAnswer.value !== undefined
        ? getFormFileAnswerFiles(filesAnswer.value)
        : [];

    if (!message.trim() && files.length === 0) {
      throw new BadDataException(FORM_FOLLOW_UP_MESSAGE_REQUIRED_MESSAGE);
    }

    return { message: message, files: files };
  }

  // A responder's reply: Markdown, at most FORM_FOLLOW_UP_MESSAGE_MAX_LENGTH.
  private static readTeamMessage(value: unknown): string {
    const message: string = typeof value === "string" ? value.trim() : "";

    if (!message) {
      throw new BadDataException("Write a reply before sending it.");
    }

    if (message.length > FORM_FOLLOW_UP_MESSAGE_MAX_LENGTH) {
      throw new BadDataException(FORM_FOLLOW_UP_MESSAGE_TOO_LONG_MESSAGE);
    }

    return message;
  }

  private static readPerson(data: { email: unknown; name: unknown }): {
    email: string;
    name?: string | undefined;
  } {
    const email: string | null = readFormFollowUpEmail(data.email);

    if (!email) {
      throw new BadDataException(FORM_FOLLOW_UP_EMAIL_MESSAGE);
    }

    const name: { name?: string | undefined; error?: string | undefined } =
      cleanFormFollowUpName(data.name);

    if (name.error) {
      throw new BadDataException(name.error);
    }

    return name.name ? { email: email, name: name.name } : { email: email };
  }

  /*
   * ---------------------------------------------------------------------
   * Changing who follows.
   * ---------------------------------------------------------------------
   */

  private static async addPersonTo(data: {
    form: Form;
    submission: FormSubmission;
    email: string;
    name?: string | undefined;
    addedBy: string;
  }): Promise<void> {
    const people: Array<FormSubmissionFollower> = await this.getPeople(
      data.submission.id!,
    );

    if (
      people.some((person: FormSubmissionFollower): boolean => {
        return person.email?.toString().toLowerCase() === data.email;
      })
    ) {
      throw new BadDataException(FORM_FOLLOW_UP_ALREADY_FOLLOWING_MESSAGE);
    }

    if (people.length >= FORM_FOLLOW_UP_MAX_PEOPLE) {
      throw new BadDataException(FORM_FOLLOW_UP_TOO_MANY_PEOPLE_MESSAGE);
    }

    const follower: FormSubmissionFollower = await this.addFollower({
      form: data.form,
      submissionId: data.submission.id!,
      email: data.email,
      name: data.name,
      isSubmitter: false,
    });

    const linkInfo: { url: string; isSignInRequired: boolean } =
      await this.getLinkWithContext({
        form: data.form,
        follower: follower,
        statusPageId: data.submission.statusPageId,
      });

    const title: string = this.getRequestTitle({
      form: data.form,
      submission: data.submission,
    });

    await this.sendEmail({
      form: data.form,
      to: data.email,
      subject: `You were added to a request: ${title}`,
      templateType: EmailTemplateType.FormFollowUpPersonAdded,
      vars: {
        formName: this.getFormName(data.form),
        requestTitle: title,
        addedBy: data.addedBy,
        requestUrl: linkInfo.url,
        isSignInRequired: linkInfo.isSignInRequired ? "true" : "",
      },
    });
  }

  private static async addFollower(data: {
    form: Form;
    submissionId: ObjectID;
    email: string;
    name?: string | undefined;
    isSubmitter: boolean;
  }): Promise<FormSubmissionFollower> {
    const follower: FormSubmissionFollower = new FormSubmissionFollower();
    follower.projectId = data.form.projectId!;
    follower.formId = data.form.id!;
    follower.formSubmissionId = data.submissionId;
    follower.email = new Email(data.email);
    follower.isSubmitter = data.isSubmitter;
    follower.accessToken = FormFollowUpToken.generate();

    if (data.name) {
      follower.name = data.name;
    }

    const created: FormSubmissionFollower =
      await FormSubmissionFollowerService.create({
        data: follower,
        props: { isRoot: true },
      });

    // The token minted here, which a create does not hand back.
    created.accessToken = follower.accessToken;

    return created;
  }

  /*
   * ---------------------------------------------------------------------
   * Building what is shown.
   * ---------------------------------------------------------------------
   */

  private static async buildRequest(data: {
    form: Form;
    reader: FormFollowUpReader;
  }): Promise<PublicFormRequest> {
    const submission: FormSubmission = await this.getSubmission(
      data.reader.submissionId,
    );

    const people: Array<FormSubmissionFollower> = await this.getPeople(
      submission.id!,
    );

    const messages: Array<FormSubmissionMessage> = await this.getMessages(
      submission.id!,
    );

    const readerId: string = data.reader.follower?.id?.toString() || "";
    const readerEmailLower: string = (
      data.reader.follower?.email?.toString() ||
      data.reader.signedInAs ||
      ""
    ).toLowerCase();

    const toPerson: (
      person: FormSubmissionFollower,
    ) => PublicFormRequestPerson = (
      person: FormSubmissionFollower,
    ): PublicFormRequestPerson => {
      const shown: PublicFormRequestPerson = {
        id: person.id!.toString(),
        email: person.email?.toString() || "",
        isSubmitter: Boolean(person.isSubmitter),
        isYou: Boolean(readerId) && person.id!.toString() === readerId,
      };

      if (person.name) {
        shown.name = person.name;
      }

      return shown;
    };

    const youPerson: PublicFormRequestPerson = data.reader.follower
      ? toPerson(data.reader.follower)
      : {
          id: "",
          email: data.reader.signedInAs || "",
          isSubmitter: false,
          isYou: true,
        };

    const branding: PublicFormBranding = FormService.getFollowUpBranding(
      data.form,
    );

    const facts: FormFollowUpRecordFacts | null =
      await this.readFacts(submission);

    const stateChanges: Array<PublicFormRequestStateChange> =
      await this.readStateChanges(submission);

    const request: PublicFormRequest = {
      submissionId: submission.id!.toString(),
      formName: this.getFormName(data.form),
      ...branding,
      title: this.getRequestTitle({ form: data.form, submission }),
      submittedAt: (submission.createdAt || new Date()).toISOString(),
      state: facts?.state || null,
      answers: readFormSubmissionAnswers(submission.answers).map(
        (answer: FormSubmissionAnswer): PublicFormRequestAnswer => {
          return { label: answer.label, value: this.getAnswerText(answer) };
        },
      ),
      messages: messages.map(
        (message: FormSubmissionMessage): PublicFormRequestMessage => {
          const isYouMessage: boolean = Boolean(
            (readerId &&
              message.formSubmissionFollowerId &&
              message.formSubmissionFollowerId.toString() === readerId) ||
              (!readerId &&
                readerEmailLower &&
                message.authorEmail?.toString().toLowerCase() ===
                  readerEmailLower),
          );

          return {
            id: message.id!.toString(),
            createdAt: (message.createdAt || new Date()).toISOString(),
            author: this.readAuthor(message.author),
            authorName: (message.authorName || "").trim(),
            isYou: isYouMessage,
            text: message.message || "",
            files: readCustomFieldFiles(message.files).map(
              (file: CustomFieldFile): { name: string; size: number } => {
                return { name: file.name, size: file.size };
              },
            ),
          };
        },
      ),
      stateChanges: stateChanges,
      people: people.map(toPerson),
      you: youPerson,
      isFollowing: data.reader.isFollowing,
      canAddPeople: people.length < FORM_FOLLOW_UP_MAX_PEOPLE,
    };

    if (facts?.reference) {
      request.reference = facts.reference;
    }

    if (data.reader.signedInAs) {
      request.signedInAs = data.reader.signedInAs;
    }

    return request;
  }

  private static async getSubmission(
    submissionId: ObjectID,
  ): Promise<FormSubmission> {
    const submission: FormSubmission | null =
      await FormSubmissionService.findOneById({
        id: submissionId,
        select: SUBMISSION_SELECT,
        props: { isRoot: true },
      });

    if (!submission) {
      throw new NotFoundException(FORM_FOLLOW_UP_NOT_AVAILABLE_MESSAGE);
    }

    return submission;
  }

  private static async getPeople(
    submissionId: ObjectID,
  ): Promise<Array<FormSubmissionFollower>> {
    return await FormSubmissionFollowerService.findBy({
      query: { formSubmissionId: submissionId },
      select: FOLLOWER_SELECT,
      sort: { createdAt: SortOrder.Ascending },
      limit: FORM_FOLLOW_UP_MAX_PEOPLE + 1,
      skip: 0,
      props: { isRoot: true },
    });
  }

  private static async getMessages(
    submissionId: ObjectID,
  ): Promise<Array<FormSubmissionMessage>> {
    return await FormSubmissionMessageService.findBy({
      query: { formSubmissionId: submissionId },
      select: {
        _id: true,
        author: true,
        authorName: true,
        authorEmail: true,
        formSubmissionFollowerId: true,
        message: true,
        files: true,
        createdAt: true,
      },
      sort: { createdAt: SortOrder.Ascending },
      limit: MESSAGE_LIMIT,
      skip: 0,
      props: { isRoot: true },
    });
  }

  private static getTarget(
    submission: FormSubmission,
  ): { type: FormTargetType; id: ObjectID } | null {
    const type: FormTargetType = readFormTargetType(submission.targetType);

    const id: ObjectID | undefined =
      type === FormTargetType.Alert
        ? submission.alertId
        : type === FormTargetType.ScheduledMaintenance
          ? submission.scheduledMaintenanceId
          : submission.incidentId;

    return id ? { type: type, id: id } : null;
  }

  /*
   * The record's state and number; null once it is gone, or while it
   * cannot be read.
   */
  private static async readFacts(
    submission: FormSubmission,
  ): Promise<FormFollowUpRecordFacts | null> {
    const target: { type: FormTargetType; id: ObjectID } | null =
      this.getTarget(submission);

    if (!target) {
      return null;
    }

    try {
      return await getFormFollowUpRecordKind(target.type).readFacts(target.id);
    } catch (err) {
      logger.error(
        `FormFollowUp: could not read the state of the record of submission ${submission.id?.toString()}.`,
      );
      logger.error(err);

      return null;
    }
  }

  /*
   * The record's moves into another state, oldest first; none once it is
   * gone, or while they cannot be read - the request is shown without them.
   */
  private static async readStateChanges(
    submission: FormSubmission,
  ): Promise<Array<PublicFormRequestStateChange>> {
    const target: { type: FormTargetType; id: ObjectID } | null =
      this.getTarget(submission);

    if (!target) {
      return [];
    }

    try {
      return await getFormFollowUpRecordKind(target.type).readStateChanges(
        target.id,
      );
    } catch (err) {
      logger.error(
        `FormFollowUp: could not read the state changes of the record of submission ${submission.id?.toString()}.`,
      );
      logger.error(err);

      return [];
    }
  }

  private static readAuthor(value: unknown): FormFollowUpAuthor {
    return value === FormFollowUpAuthor.Team
      ? FormFollowUpAuthor.Team
      : FormFollowUpAuthor.Requester;
  }

  /*
   * What a request is called: the title it was created with, else its
   * first answer, else the form's name.
   */
  private static getRequestTitle(data: {
    form: Form;
    submission: FormSubmission;
  }): string {
    const title: string = (data.submission.title || "").trim();

    if (title) {
      return title;
    }

    const first: FormSubmissionAnswer | undefined = readFormSubmissionAnswers(
      data.submission.answers,
    )[0];

    const answer: string = first ? this.getAnswerText(first).trim() : "";

    if (answer) {
      return answer.length > 200 ? `${answer.slice(0, 199)}…` : answer;
    }

    return this.getFormName(data.form) || "Your request";
  }

  // An answer as its sender reads it: files by their names.
  private static getAnswerText(answer: FormSubmissionAnswer): string {
    const files: Array<CustomFieldFile> = readCustomFieldFiles(answer.value);

    if (files.length > 0) {
      return files
        .map((file: CustomFieldFile): string => {
          return file.name;
        })
        .join(", ");
    }

    return answer.displayValue || "";
  }

  private static getFormName(form: Form): string {
    return (form.name || "").trim();
  }

  // The subject's words for a request: its number and title, or its title.
  private static getSubjectTitle(data: {
    title?: string | undefined;
    reference?: string | undefined;
  }): string {
    return this.getTitleText(data);
  }

  private static getTitleText(data: {
    title?: string | undefined;
    reference?: string | undefined;
  }): string {
    const title: string = (data.title || "").trim();
    const reference: string = (data.reference || "").trim();

    if (title && reference) {
      return `${reference}: ${title}`;
    }

    return title || reference || "Your request";
  }

  private static async getUserName(
    userId: ObjectID | undefined,
  ): Promise<string> {
    if (!userId) {
      return "";
    }

    const user: User | null = await UserService.findOneById({
      id: userId,
      select: { name: true },
      props: { isRoot: true },
    });

    return (user?.name?.toString() || "").trim();
  }

  /*
   * ---------------------------------------------------------------------
   * Emails.
   * ---------------------------------------------------------------------
   */

  /*
   * A person's link to the request: when the submission came through a status
   * page that is still live and still attaches this form, links straight back
   * to that status page's Requests tab (so private status page visitors reuse
   * their status page SSO/session with no second sign-in); otherwise links to
   * the form's own public address.
   */
  private static async getLinkWithContext(data: {
    form: Form;
    follower: FormSubmissionFollower;
    statusPageId?: ObjectID | null | undefined;
  }): Promise<{ url: string; isSignInRequired: boolean }> {
    if (data.statusPageId && data.form.id) {
      try {
        const statusPage: StatusPage | null =
          await StatusPageService.findOneById({
            id: data.statusPageId,
            select: {
              _id: true,
              isArchived: true,
              isPublicStatusPage: true,
              enableMasterPassword: true,
              masterPassword: true,
              forms: {
                _id: true,
              },
            },
            props: {
              isRoot: true,
              ignoreHooks: true,
            },
          });

        const isStillAttached: boolean = Boolean(
          statusPage &&
            !statusPage.isArchived &&
            statusPage.forms?.some((attached: Form): boolean => {
              return attached.id?.toString() === data.form.id?.toString();
            }),
        );

        if (statusPage && isStillAttached) {
          const baseUrl: string = (
            await StatusPageService.getStatusPageURL(statusPage.id!)
          ).toString();
          const link: globalThis.URL = new globalThis.URL(baseUrl);
          link.pathname = `${link.pathname.replace(/\/$/, "")}/requests`;
          link.searchParams.set(
            STATUS_PAGE_FORM_ID_PARAMETER,
            data.form.id.toString(),
          );

          const isMasterPasswordOnly: boolean = Boolean(
            !statusPage.isPublicStatusPage &&
              isStatusPageMasterPasswordRequired({
                isPublicStatusPage: false,
                enableMasterPassword: statusPage.enableMasterPassword,
                hasMasterPassword: Boolean(statusPage.masterPassword),
              }),
          );

          const usesIndividualSignIn: boolean = Boolean(
            data.form.requireSignIn ||
              (!statusPage.isPublicStatusPage && !isMasterPasswordOnly),
          );

          if (usesIndividualSignIn) {
            link.searchParams.set(
              FORM_REQUEST_PARAMETER,
              data.follower.formSubmissionId!.toString(),
            );
          } else {
            link.searchParams.set(
              FORM_FOLLOW_UP_PARAMETER,
              formatFormFollowUpCredential({
                followerId: data.follower.id!.toString(),
                token: data.follower.accessToken!,
              }),
            );
          }

          return {
            url: link.toString(),
            isSignInRequired: usesIndividualSignIn,
          };
        }
      } catch (err) {
        logger.error(
          `FormFollowUp: could not build status page link for status page ${data.statusPageId.toString()}; falling back to form link.`,
          this.getLogAttributes(data.form),
        );
        logger.error(err, this.getLogAttributes(data.form));
      }
    }

    const link: globalThis.URL = new globalThis.URL(
      await FormService.getPublicFormUrl(data.form.id!),
    );

    if (data.form.requireSignIn) {
      link.searchParams.set(
        FORM_REQUEST_PARAMETER,
        data.follower.formSubmissionId!.toString(),
      );
    } else {
      link.searchParams.set(
        FORM_FOLLOW_UP_PARAMETER,
        formatFormFollowUpCredential({
          followerId: data.follower.id!.toString(),
          token: data.follower.accessToken!,
        }),
      );
    }

    return {
      url: link.toString(),
      isSignInRequired: Boolean(data.form.requireSignIn),
    };
  }

  // Everybody following a request but the author, told about a message.
  private static async emailPeopleFollowing(data: {
    form: Form;
    submission: FormSubmission;
    author: FormFollowUpMessageAuthor;
    message: string;
    fileNames: Array<string>;
  }): Promise<void> {
    const people: Array<FormSubmissionFollower> =
      await FormSubmissionFollowerService.findBy({
        query: { formSubmissionId: data.submission.id! },
        select: { ...FOLLOWER_SELECT, accessToken: true },
        sort: { createdAt: SortOrder.Ascending },
        limit: FORM_FOLLOW_UP_MAX_PEOPLE + 1,
        skip: 0,
        props: { isRoot: true },
      });

    const title: string = this.getRequestTitle({
      form: data.form,
      submission: data.submission,
    });

    const messageHtml: string = data.message
      ? await Markdown.convertToHTML(data.message, MarkdownContentType.Email)
      : "";

    for (const person of people) {
      if (
        data.author.followerId &&
        person.id?.toString() === data.author.followerId.toString()
      ) {
        continue;
      }

      const email: string = person.email?.toString() || "";

      if (!email) {
        continue;
      }

      if (
        data.author.email &&
        email.toLowerCase() === data.author.email.toLowerCase()
      ) {
        continue;
      }

      try {
        const linkInfo: { url: string; isSignInRequired: boolean } =
          await this.getLinkWithContext({
            form: data.form,
            follower: person,
            statusPageId: data.submission.statusPageId,
          });

        await this.sendEmail({
          form: data.form,
          to: email,
          subject: `New message on your request: ${title}`,
          templateType: EmailTemplateType.FormFollowUpMessage,
          vars: {
            formName: this.getFormName(data.form),
            requestTitle: title,
            authorName: data.author.name || "The team",
            message: messageHtml,
            fileNames: data.fileNames.join(", "),
            requestUrl: linkInfo.url,
            isSignInRequired: linkInfo.isSignInRequired ? "true" : "",
          },
        });
      } catch (err) {
        logger.error(
          `FormFollowUp: could not email a person following submission ${data.submission.id?.toString()}.`,
          this.getLogAttributes(data.form),
        );
        logger.error(err, this.getLogAttributes(data.form));
      }
    }
  }

  private static async sendEmail(data: {
    form: Form;
    to: string;
    subject: string;
    templateType: EmailTemplateType;
    vars: Dictionary<string>;
  }): Promise<void> {
    const mail: EmailMessage = {
      toEmail: new Email(data.to),
      subject: data.subject,
      isSubjectLiteral: true,
      templateType: data.templateType,
      vars: data.vars,
    };

    MailService.sendMail(mail, {
      projectId: data.form.projectId,
    }).catch((err: Error) => {
      logger.error(err, this.getLogAttributes(data.form));
    });
  }

  private static getLogAttributes(form: Form): LogAttributes {
    return {
      projectId: form.projectId?.toString(),
      formId: form.id?.toString(),
    };
  }
}
