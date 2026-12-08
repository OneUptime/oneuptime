import Form from "../../../Models/DatabaseModels/Form";
import StatusPage from "../../../Models/DatabaseModels/StatusPage";
import BadDataException from "../../../Types/Exception/BadDataException";
import NotAuthenticatedException from "../../../Types/Exception/NotAuthenticatedException";
import NotFoundException from "../../../Types/Exception/NotFoundException";
import {
  FORM_FOLLOW_UP_EMAIL_MESSAGE,
  PublicFormMyRequests,
  PublicFormRequest,
  PublicFormRequestAccess,
  PublicFormRequestSummary,
  readFormFollowUpEmail,
} from "../../../Types/Form/FormFollowUp";
import { FORM_SIGN_IN_REQUIRED_MESSAGE } from "../../../Types/Form/FormPrivateUserSignIn";
import {
  PublicForm,
  PublicFormSubmissionRequest,
  PublicFormSubmissionResult,
} from "../../../Types/Form/FormPublic";
import { isStatusPageMasterPasswordRequired } from "../../../Types/StatusPage/StatusPageAccess";
import { STATUS_PAGE_NOT_FOUND_MESSAGE } from "../../../Types/StatusPage/StatusPageArchive";
import {
  StatusPageAttachedFormSummary,
  StatusPageFormRequestSummary,
  StatusPageFormsListResponse,
} from "../../../Types/StatusPage/StatusPageForms";
import ObjectID from "../../../Types/ObjectID";
import PublicMessageRateLimit, {
  PublicMessageKind,
  PublicMessageSendPermit,
} from "../RateLimit/PublicMessageRateLimit";
import FormService, {
  FORM_NOT_AVAILABLE_MESSAGE,
} from "../../Services/FormService";
import StatusPageService from "../../Services/StatusPageService";
import { ExpressRequest } from "../Express";
import FormFollowUp from "../Form/FormFollowUp";
import CaptureSpan from "../Telemetry/CaptureSpan";

/*
 * FORMS ATTACHED TO A STATUS PAGE.
 *
 * Lets a status page serve the forms attached to it (StatusPage.forms) under
 * the status page's own access rules and private-user session:
 *
 *   - Every route checks StatusPageService.hasReadAccess first.
 *   - On a private status page with individual users (SSO, OIDC, password or
 *     magic link), the verified StatusPagePrivateUser email carries straight
 *     into the attached form and its follow-ups — no second login, no second
 *     SSO configuration.
 *   - On a public status page, or a master-password-only private page (which
 *     has no per-person identity), forms with requireSignIn are never exposed
 *     and follow-up access requires the per-request link credential.
 *   - Every attached form is still held to its own enabled switch, project
 *     ownership, plan gate (Growth), IP allowlist, rate limits and captcha.
 */

export interface ResolvedStatusPageForm {
  statusPage: StatusPage;
  form: Form;
  shareKey: string;
  verifiedVisitorEmail: string | null;
}

export default class StatusPageForms {
  /*
   * Whether the status page should show the Requests navigation tab in its
   * master-page payload. Never exposes form names, ids or questions before
   * sign-in.
   */
  @CaptureSpan()
  public static async hasReachableForms(data: {
    projectId: ObjectID | undefined;
    isPublicStatusPage: boolean;
    enableMasterPassword?: boolean | undefined;
    hasMasterPassword?: boolean | undefined;
    forms?: Array<Form> | undefined;
  }): Promise<boolean> {
    if (!data.projectId || !data.forms || data.forms.length === 0) {
      return false;
    }

    const isMasterPasswordOnly: boolean = Boolean(
      !data.isPublicStatusPage &&
        isStatusPageMasterPasswordRequired({
          isPublicStatusPage: false,
          enableMasterPassword: data.enableMasterPassword,
          hasMasterPassword: Boolean(data.hasMasterPassword),
        }),
    );

    const requiresAnonymousCompatibleForm: boolean =
      data.isPublicStatusPage || isMasterPasswordOnly;

    const projectIdStr: string = data.projectId.toString();

    const candidateForms: Array<Form> = data.forms.filter(
      (form: Form): boolean => {
        if (form.isEnabled !== true) {
          return false;
        }

        if (form.projectId && form.projectId.toString() !== projectIdStr) {
          return false;
        }

        if (requiresAnonymousCompatibleForm && form.requireSignIn) {
          return false;
        }

        return true;
      },
    );

    if (candidateForms.length === 0) {
      return false;
    }

    return await FormService.isProjectOnPlan(data.projectId);
  }

  /*
   * Lists the enabled, reachable forms attached to this status page and —
   * when the visitor is signed in as a StatusPagePrivateUser — all requests
   * they can view across those forms (newest activity first).
   */
  @CaptureSpan()
  public static async listFormsAndRequests(data: {
    statusPageId: ObjectID;
    req: ExpressRequest;
    clientIp: string | undefined;
  }): Promise<StatusPageFormsListResponse> {
    await this.assertStatusPageReadAccess(data);

    const verifiedVisitorEmail: string | null =
      await this.getVerifiedEmail(data);

    const statusPage: StatusPage | null = await StatusPageService.findOneById({
      id: data.statusPageId,
      select: {
        _id: true,
        projectId: true,
        isArchived: true,
        isPublicStatusPage: true,
        /*
         * What the list and the visitor's requests read of each form, and
         * never its logo or favicon: the list shows no images. A form's
         * images go only with the form itself (getForm) and its requests,
         * read there by FormService, which keeps only files of the form's
         * own project (FileOwnership.keepProjectFile).
         */
        forms: {
          _id: true,
          projectId: true,
          name: true,
          description: true,
          shareKey: true,
          isEnabled: true,
          ipWhitelist: true,
          requireSignIn: true,
          requireSsoForLogin: true,
          enableFollowUps: true,
          allowSignedInVisitorsToSeeAllRequests: true,
        },
      },
      props: {
        isRoot: true,
      },
    });

    /*
     * Gone since its access check let the visitor in: the answer that check
     * gives an archived page, as every public route does (StatusPageArchive).
     */
    if (!statusPage || statusPage.isArchived || !statusPage.projectId) {
      throw new NotFoundException(STATUS_PAGE_NOT_FOUND_MESSAGE);
    }

    const attachedForms: Array<Form> = statusPage.forms || [];

    if (
      attachedForms.length === 0 ||
      !(await FormService.isProjectOnPlan(statusPage.projectId))
    ) {
      return {
        forms: [],
        ...(verifiedVisitorEmail ? { signedInAs: verifiedVisitorEmail } : {}),
        requests: [],
      };
    }

    const projectIdStr: string = statusPage.projectId.toString();

    const reachableForms: Array<Form> = attachedForms.filter(
      (form: Form): boolean => {
        if (
          !form.id ||
          !form.shareKey ||
          form.isEnabled !== true ||
          form.projectId?.toString() !== projectIdStr
        ) {
          return false;
        }

        if (form.requireSignIn && !verifiedVisitorEmail) {
          return false;
        }

        if (
          !FormService.isClientIpAllowed({
            ipWhitelist: form.ipWhitelist,
            clientIp: data.clientIp,
          })
        ) {
          return false;
        }

        return true;
      },
    );

    const forms: Array<StatusPageAttachedFormSummary> = reachableForms.map(
      (form: Form): StatusPageAttachedFormSummary => {
        const summary: StatusPageAttachedFormSummary = {
          formId: form.id!.toString(),
          name: (form.name || "").trim(),
          enableFollowUps: form.enableFollowUps === true,
          allowSignedInVisitorsToSeeAllRequests:
            form.allowSignedInVisitorsToSeeAllRequests === true,
          requireSignIn: form.requireSignIn === true,
        };

        if (form.description && form.description.trim()) {
          summary.description = form.description.trim();
        }

        return summary;
      },
    );

    const requests: Array<StatusPageFormRequestSummary> = [];
    let includesSharedRequests: boolean = false;

    if (verifiedVisitorEmail) {
      for (const form of reachableForms) {
        if (form.enableFollowUps !== true) {
          continue;
        }

        const mine: PublicFormMyRequests = await FormFollowUp.getMyRequests({
          form: form,
          shareKey: form.shareKey!.toString(),
          verifiedVisitorEmail: verifiedVisitorEmail,
        });

        if (mine.showsAllRequests) {
          includesSharedRequests = true;
        }

        const formIdStr: string = form.id!.toString();
        const formName: string = (form.name || "").trim();

        for (const reqSummary of mine.requests) {
          requests.push({
            ...reqSummary,
            formId: formIdStr,
            formName: formName,
            isFollowing: reqSummary.isFollowing !== false,
          });
        }
      }

      requests.sort(
        (a: PublicFormRequestSummary, b: PublicFormRequestSummary): number => {
          return b.lastActivityAt.localeCompare(a.lastActivityAt);
        },
      );
    }

    const response: StatusPageFormsListResponse = {
      forms: forms,
      requests: requests,
    };

    if (verifiedVisitorEmail) {
      response.signedInAs = verifiedVisitorEmail;
    }

    if (includesSharedRequests) {
      response.includesSharedRequests = true;
    }

    return response;
  }

  /*
   * Loads one attached form's questions, templates and branding for the status
   * page's Requests tab.
   */
  @CaptureSpan()
  public static async getForm(data: {
    statusPageId: ObjectID;
    formId: ObjectID;
    req: ExpressRequest;
    clientIp: string | undefined;
  }): Promise<PublicForm> {
    const resolved: ResolvedStatusPageForm =
      await this.resolveAttachedForm(data);

    return await FormService.getPublicForm({
      shareKey: resolved.shareKey,
      clientIp: data.clientIp,
      verifiedVisitorEmail: resolved.verifiedVisitorEmail,
    });
  }

  /*
   * Submits an attached form from the status page, recording statusPageId on
   * FormSubmission and reusing the visitor's verified StatusPagePrivateUser
   * email for follow-ups when signed in.
   */
  @CaptureSpan()
  public static async submitForm(data: {
    statusPageId: ObjectID;
    formId: ObjectID;
    req: ExpressRequest;
    request: PublicFormSubmissionRequest;
    clientIp: string | undefined;
    captchaRemoteIp?: string | undefined;
  }): Promise<PublicFormSubmissionResult> {
    const resolved: ResolvedStatusPageForm =
      await this.resolveAttachedForm(data);

    return await FormService.submitPublicForm({
      shareKey: resolved.shareKey,
      request: data.request,
      clientIp: data.clientIp,
      captchaRemoteIp: data.captchaRemoteIp,
      verifiedVisitorEmail: resolved.verifiedVisitorEmail,
      statusPageId: data.statusPageId,
    });
  }

  // Loads one follow-up request on an attached form.
  @CaptureSpan()
  public static async getFollowUpRequest(data: {
    statusPageId: ObjectID;
    formId: ObjectID;
    req: ExpressRequest;
    clientIp: string | undefined;
    access: PublicFormRequestAccess;
  }): Promise<PublicFormRequest> {
    const resolved: ResolvedStatusPageForm =
      await this.resolveAttachedForm(data);

    const form: Form = await FormService.getFormForFollowUp({
      shareKey: resolved.shareKey,
      clientIp: data.clientIp,
    });

    return await FormFollowUp.getRequest({
      form: form,
      shareKey: resolved.shareKey,
      verifiedVisitorEmail: resolved.verifiedVisitorEmail,
      access: data.access,
    });
  }

  // Posts a follow-up reply (text and/or files) on an attached form's request.
  @CaptureSpan()
  public static async replyToFollowUpRequest(data: {
    statusPageId: ObjectID;
    formId: ObjectID;
    req: ExpressRequest;
    clientIp: string | undefined;
    access: PublicFormRequestAccess;
    answers: unknown;
  }): Promise<PublicFormRequest> {
    const resolved: ResolvedStatusPageForm =
      await this.resolveAttachedForm(data);

    const form: Form = await FormService.getFormForFollowUp({
      shareKey: resolved.shareKey,
      clientIp: data.clientIp,
    });

    return await FormFollowUp.reply({
      form: form,
      shareKey: resolved.shareKey,
      verifiedVisitorEmail: resolved.verifiedVisitorEmail,
      access: data.access,
      answers: data.answers,
    });
  }

  // Adds another follower by email on an attached form's request.
  @CaptureSpan()
  public static async addFollowUpPerson(data: {
    statusPageId: ObjectID;
    formId: ObjectID;
    req: ExpressRequest;
    clientIp: string | undefined;
    access: PublicFormRequestAccess;
    email: unknown;
    name: unknown;
  }): Promise<PublicFormRequest> {
    const email: string | null = readFormFollowUpEmail(data.email);

    if (!email) {
      throw new BadDataException(FORM_FOLLOW_UP_EMAIL_MESSAGE);
    }

    const permit: PublicMessageSendPermit =
      await PublicMessageRateLimit.assertMaySend({
        req: data.req,
        kind: PublicMessageKind.FormFollowUpInvite,
        contacts: [PublicMessageRateLimit.forEmail(email)],
      });

    try {
      const resolved: ResolvedStatusPageForm =
        await this.resolveAttachedForm(data);

      const form: Form = await FormService.getFormForFollowUp({
        shareKey: resolved.shareKey,
        clientIp: data.clientIp,
      });

      return await FormFollowUp.addPerson({
        form: form,
        shareKey: resolved.shareKey,
        verifiedVisitorEmail: resolved.verifiedVisitorEmail,
        access: data.access,
        email: email,
        name: data.name,
      });
    } catch (err) {
      await permit.giveBack();
      throw err;
    }
  }

  // Stops following an attached form's request.
  @CaptureSpan()
  public static async stopFollowingRequest(data: {
    statusPageId: ObjectID;
    formId: ObjectID;
    req: ExpressRequest;
    clientIp: string | undefined;
    access: PublicFormRequestAccess;
  }): Promise<void> {
    const resolved: ResolvedStatusPageForm =
      await this.resolveAttachedForm(data);

    const form: Form = await FormService.getFormForFollowUp({
      shareKey: resolved.shareKey,
      clientIp: data.clientIp,
    });

    await FormFollowUp.stopFollowing({
      form: form,
      shareKey: resolved.shareKey,
      verifiedVisitorEmail: resolved.verifiedVisitorEmail,
      access: data.access,
    });
  }

  /*
   * Resolves and verifies that the requested form is attached to this status
   * page, belongs to the same project, is enabled, and — if the form requires
   * sign-in — that the visitor holds a verified StatusPagePrivateUser session.
   */
  public static async resolveAttachedForm(data: {
    statusPageId: ObjectID;
    formId: ObjectID;
    req: ExpressRequest;
    clientIp: string | undefined;
  }): Promise<ResolvedStatusPageForm> {
    await this.assertStatusPageReadAccess(data);

    const verifiedVisitorEmail: string | null =
      await this.getVerifiedEmail(data);

    const statusPage: StatusPage | null = await StatusPageService.findOneById({
      id: data.statusPageId,
      select: {
        _id: true,
        projectId: true,
        isArchived: true,
        isPublicStatusPage: true,
        forms: {
          _id: true,
          projectId: true,
          shareKey: true,
          isEnabled: true,
          requireSignIn: true,
        },
      },
      props: {
        isRoot: true,
      },
    });

    if (!statusPage || statusPage.isArchived || !statusPage.projectId) {
      throw new NotFoundException(FORM_NOT_AVAILABLE_MESSAGE);
    }

    const formIdStr: string = data.formId.toString().toLowerCase();
    const projectIdStr: string = statusPage.projectId.toString().toLowerCase();

    const attached: Form | undefined = (statusPage.forms || []).find(
      (form: Form): boolean => {
        return (
          Boolean(form.id) &&
          form.id!.toString().toLowerCase() === formIdStr &&
          Boolean(form.projectId) &&
          form.projectId!.toString().toLowerCase() === projectIdStr
        );
      },
    );

    if (!attached || !attached.shareKey || attached.isEnabled !== true) {
      throw new NotFoundException(FORM_NOT_AVAILABLE_MESSAGE);
    }

    if (attached.requireSignIn && !verifiedVisitorEmail) {
      throw new NotAuthenticatedException(FORM_SIGN_IN_REQUIRED_MESSAGE);
    }

    return {
      statusPage: statusPage,
      form: attached,
      shareKey: attached.shareKey.toString(),
      verifiedVisitorEmail: verifiedVisitorEmail,
    };
  }

  private static async assertStatusPageReadAccess(data: {
    statusPageId: ObjectID;
    req: ExpressRequest;
  }): Promise<void> {
    const accessResult: {
      hasReadAccess: boolean;
      error?: NotAuthenticatedException | Error | undefined;
    } = await StatusPageService.hasReadAccess({
      statusPageId: data.statusPageId,
      req: data.req,
    });

    if (!accessResult.hasReadAccess) {
      throw (
        accessResult.error ||
        new NotAuthenticatedException(
          "You need to sign in to view this status page.",
        )
      );
    }
  }

  private static async getVerifiedEmail(data: {
    statusPageId: ObjectID;
    req: ExpressRequest;
  }): Promise<string | null> {
    const rawEmail: string | null =
      await StatusPageService.getSignedInPrivateUserEmail({
        statusPageId: data.statusPageId,
        req: data.req,
      });

    return readFormFollowUpEmail(rawEmail);
  }
}
