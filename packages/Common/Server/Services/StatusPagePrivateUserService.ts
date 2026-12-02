import { PROJECT_SMTP_CONFIG_SEND_SELECT } from "../Utils/Mail/ProjectSmtpConfigSelect";
import crypto from "crypto";
import DatabaseConfig from "../DatabaseConfig";
import { EncryptionSecret } from "../EnvironmentConfig";
import CreateBy from "../Types/Database/CreateBy";
import UpdateBy from "../Types/Database/UpdateBy";
import { OnCreate, OnUpdate } from "../Types/Database/Hooks";
import logger from "../Utils/Logger";
import RelationIdUtil from "../Utils/Database/RelationIdUtil";
import NewPasswordRule from "../Utils/NewPasswordRule";
import QueryHelper from "../Types/Database/QueryHelper";
import ProjectReferencesService from "./ProjectReferencesService";
import MailService from "./MailService";
import ProjectSMTPConfigService from "./ProjectSmtpConfigService";
import StatusPagePrivateUserSessionService from "./StatusPagePrivateUserSessionService";
import StatusPageService from "./StatusPageService";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import Hostname from "../../Types/API/Hostname";
import Protocol from "../../Types/API/Protocol";
import URL from "../../Types/API/URL";
import OneUptimeDate from "../../Types/Date";
import EmailTemplateType from "../../Types/Email/EmailTemplateType";
import Email from "../../Types/Email";
import HashedString from "../../Types/HashedString";
import ObjectID from "../../Types/ObjectID";
import BadDataException from "../../Types/Exception/BadDataException";
import StatusPage from "../../Models/DatabaseModels/StatusPage";
import Model from "../../Models/DatabaseModels/StatusPagePrivateUser";
import { STATUS_PAGE_SESSION_PASSWORD_CHANGED_REASON } from "../../Types/AuditLog/AuditLogStatusPageSession";
import StatusPageEmailLogo, {
  STATUS_PAGE_EMAIL_LOGO_SELECT,
} from "../Utils/StatusPage/StatusPageEmailLogo";
import PublicMessageRateLimit, {
  PublicMessageSendPermit,
  TeamMessageKind,
} from "../Utils/RateLimit/PublicMessageRateLimit";
import InvitationEmailWindow, {
  InvitationEmailWindowClaim,
} from "../Utils/TeamMember/InvitationEmailWindow";
import Exception from "../../Types/Exception/Exception";
import { StatementContext } from "../Utils/Database/StatementOutcome";
import PrivateUserEmailAddressChangedNotice from "../Utils/StatusPage/PrivateUserEmailAddressChangedNotice";
import { EMAIL_ADDRESS_CHANGED_BY_KEY } from "../../Types/Accounts/EmailAddressChangedEmail";
import {
  getPrivateUserEmailAddressChanger,
  PrivateUserEmailAddressChangedBy,
} from "../../Types/StatusPage/PrivateUserEmailAddressChangedEmail";
import { IsNull, MoreThan, UpdateResult } from "typeorm";

// The status page's two names, ID column first: a write may use either.
const STATUS_PAGE_KEYS: Array<string> = ["statusPageId", "statusPage"];

/*
 * What a private user's create carries from its hooks to the next: the
 * count of the invitation it emails (onCreatePermitted), given back when the
 * create ends before the email is sent (onCreateError).
 */
interface PrivateUserCreateCarryForward {
  invitationPermit: PublicMessageSendPermit | null;
  // The status page's hourly email window for this address (#10259).
  invitationWindow: InvitationEmailWindowClaim | null;
  // Set as onCreateSuccess starts: from then on the email may have gone out.
  isSending: boolean;
}

/*
 * A private user whose address an update changes, as onBeforeUpdate read
 * them: the address they had is told once the update is through (#10156).
 */
interface PrivateUserAddressChange {
  privateUserId: ObjectID;
  statusPageId: ObjectID;
  previousEmail: Email;
}

export class Service extends ProjectReferencesService<Model> {
  public constructor() {
    super(Model);
  }

  @CaptureSpan()
  protected override async onBeforeCreate(
    createBy: CreateBy<Model>,
  ): Promise<OnCreate<Model>> {
    await super.onBeforeCreate(createBy);

    // The one password rule, for a password a new private user starts with.
    NewPasswordRule.assertMet(createBy.data.password);

    /*
     * The status page under either of its names, kept in the ID column for
     * the check below and for onCreateSuccess, which mails the invitation
     * from the page the saved row names.
     */
    const statusPageId: ObjectID | null = RelationIdUtil.readIntoIdColumn(
      createBy.data as unknown as Record<string, unknown>,
      STATUS_PAGE_KEYS,
      "Status Page",
    );

    // check if this user is already invited.
    if (statusPageId && createBy.data.email) {
      const statusPageUser: Model | null = await this.findOneBy({
        query: {
          email: createBy.data.email,
          statusPageId: statusPageId,
        },
        props: {
          isRoot: true,
        },
        select: {
          _id: true,
        },
      });

      if (statusPageUser) {
        throw new BadDataException(
          "This user is already invited to this status page.",
        );
      }
    }

    const carryForward: PrivateUserCreateCarryForward = {
      invitationPermit: null,
      invitationWindow: null,
      isSending: false,
    };

    return {
      createBy: createBy,
      carryForward: carryForward,
    };
  }

  /*
   * A private user the team adds - on the dashboard, with an API key, by a
   * workflow or by SCIM - is emailed an invitation to the status page, from
   * this installation's mail server unless the page has its own. Each
   * invited address is counted in the page's project, with the project's
   * own invitations (PublicMessageRateLimit.assertTeamMaySend, #10179), so
   * the project sends one address a bounded number of invitations an hour:
   * past its limit the create is refused with 429, before anything is
   * written - and past the cap on every project's invitations to the
   * address together, with a 503 that names nobody else's. The team is
   * never counted, so adding many readers at once goes on. Only an
   * invitation that is sent counts: a user who signs in with SSO, or one of
   * a page that takes only SSO, is sent none (onCreateSuccess).
   */
  @CaptureSpan()
  protected override async onCreatePermitted(
    onCreate: OnCreate<Model>,
  ): Promise<void> {
    await super.onCreatePermitted(onCreate);

    const carryForward: PrivateUserCreateCarryForward | null =
      onCreate.carryForward as PrivateUserCreateCarryForward | null;
    const user: Model = onCreate.createBy.data;

    // The page under either of its names (onBeforeCreate wrote the ID column).
    const statusPageId: ObjectID | null = RelationIdUtil.readConsistent(
      user as unknown as Record<string, unknown>,
      STATUS_PAGE_KEYS,
      "Status Page",
    );

    if (!carryForward || user.isSsoUser || !user.email || !statusPageId) {
      return;
    }

    const statusPage: StatusPage | null = await StatusPageService.findOneById({
      id: statusPageId,
      select: {
        _id: true,
        projectId: true,
        requireSsoForLogin: true,
      },
      props: {
        isRoot: true,
        ignoreHooks: true,
      },
    });

    if (!statusPage || statusPage.requireSsoForLogin || !statusPage.projectId) {
      return;
    }

    /*
     * One invitation email per status page and address per hour (#10259): a
     * SCIM create-delete-create loop creates the private user each time, but
     * emails them only once per window. Within the window nothing is sent, so
     * nothing is counted against the project's hourly limit.
     */
    const invitationWindow: InvitationEmailWindowClaim =
      await InvitationEmailWindow.claimForStatusPage({
        statusPageId: statusPageId,
        email: user.email,
      });
    carryForward.invitationWindow = invitationWindow;

    if (!invitationWindow.isClaimed) {
      return;
    }

    try {
      carryForward.invitationPermit =
        await PublicMessageRateLimit.assertTeamMaySend({
          kind: TeamMessageKind.Invitation,
          projectId: statusPage.projectId,
          contacts: [PublicMessageRateLimit.forEmail(user.email)],
        });
    } catch (err) {
      await invitationWindow.release();
      throw err;
    }
  }

  /*
   * A create that failed before onCreateSuccess began sent no invitation:
   * the address gets its count back and the window closes.
   */
  @CaptureSpan()
  protected override async onCreateError(
    error: Exception,
    onCreate?: OnCreate<Model> | undefined,
    failedStatement?: StatementContext | undefined,
  ): Promise<Exception> {
    const carryForward: PrivateUserCreateCarryForward | null | undefined =
      onCreate?.carryForward as
        | PrivateUserCreateCarryForward
        | null
        | undefined;

    if (carryForward && !carryForward.isSending) {
      if (carryForward.invitationPermit) {
        await carryForward.invitationPermit.giveBack();
      }

      if (carryForward.invitationWindow) {
        await carryForward.invitationWindow.release();
      }
    }

    return await super.onCreateError(error, onCreate, failedStatement);
  }

  /**
   * Kill any outstanding password-reset link, and sign-in link, for a
   * status page user whose email address is about to change.
   *
   * Same invariant, and the same reasoning, as
   * `UserService.expirePasswordResetTokensForEmailChange`: the link is a
   * bearer credential addressed to one mailbox, and `/status-page-api/
   * reset-password` finds the row by token hash and status page alone, never
   * by the address the link was mailed to. Left unexpired, a link sent to the
   * old address keeps working against the account at its new one.
   *
   * This path is worth closing even though a status page user cannot edit
   * their own email: project admins can (the column carries `update` for
   * ProjectAdmin and StatusPageAdmin), and `StatusPageSCIM.ts` rewrites it
   * from the directory. "Move this subscriber to their new address" is the
   * same rescue action, done by somebody else on the user's behalf, and it has
   * to invalidate old links for the same reason.
   *
   * Cleared before the write, and only for rows whose address actually
   * changes, so a SCIM push that re-sends an unchanged address does not
   * invalidate a reset link the user is part-way through using.
   *
   * A sign-in link (Types/StatusPage/StatusPageMagicLink) is found the same
   * way - by its token's hash and the status page - and signs the account
   * in outright, so it goes with the reset link.
   */
  @CaptureSpan()
  protected override async onBeforeUpdate(
    updateBy: UpdateBy<Model>,
  ): Promise<OnUpdate<Model>> {
    await super.onBeforeUpdate(updateBy);

    /*
     * The one password rule, for a new password however it came: the status
     * page's reset link or the API (Utils/NewPasswordRule).
     */
    NewPasswordRule.assertMet(updateBy.data.password);

    // The users whose address this write changes, for the email to the old one (#10156).
    const addressesChanging: Array<PrivateUserAddressChange> = [];

    if (updateBy.data.email) {
      const newEmail: string = (updateBy.data.email as Email)
        .toString()
        .toLowerCase();

      const existingUsers: Array<Model> =
        await this.findRowsAndHoldUpdateToThem(updateBy, {
          _id: true,
          email: true,
          statusPageId: true,
        });

      for (const user of existingUsers) {
        if (!user.id) {
          continue;
        }

        /*
         * A row with no `email` stored is treated as changed: on a
         * credential the safe assumption is the one that expires the token.
         */
        const currentEmail: string | undefined = user.email
          ?.toString()
          .toLowerCase();

        if (currentEmail === newEmail) {
          continue;
        }

        if (user.email && user.statusPageId) {
          addressesChanging.push({
            privateUserId: user.id,
            statusPageId: user.statusPageId,
            previousEmail: user.email,
          });
        }

        await this.updateOneById({
          id: user.id,
          data: {
            resetPasswordToken: null!,
            resetPasswordExpires: null!,
            magicLinkToken: null!,
            magicLinkExpires: null!,
          },
          props: {
            isRoot: true,
            ignoreHooks: true,
          },
        });
      }
    }

    return {
      updateBy: updateBy,
      carryForward: addressesChanging,
    };
  }

  /*
   * A new password ends the links already sent for this private user, however
   * it is set: their reset link's page, or a teammate writing it through the
   * API. A reader sets one because somebody else may have the old password or
   * may be reading their mail, and each link is a bearer credential found by its
   * token's hash and the status page alone:
   *
   *   - a sign-in link (Types/StatusPage/StatusPageMagicLink) stands in for the
   *     password, and signs in outright;
   *   - a reset link replaces the password. Whoever holds one could otherwise
   *     set another, for up to a day, undoing this one.
   *
   * Written here, after every permission check, and never in onBeforeUpdate:
   * the links' columns are OneUptime's (update: []), and DatabaseService holds
   * what onBeforeUpdate leaves to the caller's column permissions - so written
   * there, they would refuse a teammate's write.
   *
   * And in the password's own UPDATE: there is no instant at which the new
   * password is stored and a link still works, a link sent while the write is on
   * its way is on the row for it to clear, and a write that fails leaves the
   * password and the links as they were.
   *
   * A hook-free write skips this and onUpdateSuccess below: any new caller that
   * writes `password` with `ignoreHooks: true` has to do what they do itself.
   * The upgrade of a legacy hash (verifyHashedColumnValue) is hook-free and stays
   * so: it stores the same password.
   */
  @CaptureSpan()
  protected override async onUpdatePermitted(
    updateBy: UpdateBy<Model>,
  ): Promise<void> {
    await super.onUpdatePermitted(updateBy);

    if (!updateBy.data.password) {
      return;
    }

    updateBy.data.resetPasswordToken = null!;
    updateBy.data.resetPasswordExpires = null!;
    updateBy.data.magicLinkToken = null!;
    updateBy.data.magicLinkExpires = null!;
  }

  /*
   * And it ends their sessions, and with them any SSO login code not yet
   * exchanged: a session otherwise goes on for as long as it is used, so a reader
   * who resets their password to lock somebody out would not have locked them
   * out. Every read of a session asks whether it was revoked
   * (StatusPageService.findSignedInSession), so it ends at their next request,
   * not when an access token runs out.
   */
  @CaptureSpan()
  protected override async onUpdateSuccess(
    onUpdate: OnUpdate<Model>,
    updatedItemIds: Array<ObjectID>,
  ): Promise<OnUpdate<Model>> {
    if (onUpdate.updateBy.data.password) {
      for (const userId of updatedItemIds) {
        await StatusPagePrivateUserSessionService.revokeAllSessionsByPrivateUserId(
          userId,
          { reason: STATUS_PAGE_SESSION_PASSWORD_CHANGED_REASON },
        );
      }
    }

    if (onUpdate.updateBy.data.email) {
      this.tellPreviousAddressesOfChange(onUpdate, updatedItemIds);
    }

    return onUpdate;
  }

  /*
   * EVERY ADDRESS A PRIVATE USER LEAVES IS TOLD (#10156).
   *
   * A private user whose address this write changed is emailed at the
   * address they had (Utils/StatusPage/PrivateUserEmailAddressChangedNotice):
   * that it changed, to which address (masked), when, and who changed it by
   * role - the status page's team, or its identity provider through SCIM
   * (which names itself in miscDataProps; honoured on a root write only,
   * getPrivateUserEmailAddressChanger). Once per user the write reached
   * whose address it changed, as onBeforeUpdate read them: a write of the
   * address a user already has - SCIM sends it again with every push -
   * sends nothing.
   *
   * Never awaited: the answer does not wait on an email, and the sender
   * never throws. A write made with `ignoreHooks: true` skips this, as it
   * skips the links the change ends (onBeforeUpdate).
   */
  private tellPreviousAddressesOfChange(
    onUpdate: OnUpdate<Model>,
    updatedItemIds: Array<ObjectID>,
  ): void {
    const changes: Array<PrivateUserAddressChange> = Array.isArray(
      onUpdate.carryForward,
    )
      ? (onUpdate.carryForward as Array<PrivateUserAddressChange>)
      : [];

    if (changes.length === 0) {
      return;
    }

    const newEmail: Email = new Email(String(onUpdate.updateBy.data.email));
    const written: Set<string> = new Set<string>(
      updatedItemIds.map((id: ObjectID): string => {
        return id.toString().toLowerCase();
      }),
    );
    const changedBy: PrivateUserEmailAddressChangedBy =
      getPrivateUserEmailAddressChanger({
        isRoot: onUpdate.updateBy.props.isRoot === true,
        namedChanger:
          onUpdate.updateBy.miscDataProps?.[EMAIL_ADDRESS_CHANGED_BY_KEY],
      });

    for (const change of changes) {
      if (
        !written.has(change.privateUserId.toString().toLowerCase()) ||
        change.previousEmail.toString().toLowerCase() ===
          newEmail.toString().toLowerCase()
      ) {
        continue;
      }

      void PrivateUserEmailAddressChangedNotice.send({
        privateUserId: change.privateUserId,
        statusPageId: change.statusPageId,
        previousEmail: change.previousEmail,
        newEmail: newEmail,
        changedBy: changedBy,
        at: OneUptimeDate.getCurrentDate(),
      });
    }
  }

  @CaptureSpan()
  protected override async onCreateSuccess(
    onCreate: OnCreate<Model>,
    createdItem: Model,
  ): Promise<Model> {
    // From here on the invitation may have gone out (onCreateError).
    const carryForward: PrivateUserCreateCarryForward | null =
      onCreate.carryForward as PrivateUserCreateCarryForward | null;

    if (carryForward) {
      carryForward.isSending = true;
    }

    if (createdItem.isSsoUser) {
      return createdItem;
    }

    /*
     * Already emailed for this status page within the window (#10259): keep
     * the newly created private user without sending another welcome email.
     */
    if (
      carryForward?.invitationWindow &&
      !carryForward.invitationWindow.isClaimed
    ) {
      return createdItem;
    }

    const statusPage: StatusPage | null = await StatusPageService.findOneById({
      id: createdItem.statusPageId!,
      props: {
        isRoot: true,
        ignoreHooks: true,
      },
      select: {
        _id: true,
        name: true,
        pageTitle: true,
        ...STATUS_PAGE_EMAIL_LOGO_SELECT,
        projectId: true,
        requireSsoForLogin: true,
        smtpConfig: PROJECT_SMTP_CONFIG_SEND_SELECT,
      },
    });

    if (!statusPage) {
      throw new BadDataException("Status Page not found");
    }

    /*
     * SCIM and admin-created users must follow the page's login policy too.
     * Do not create a password-reset credential when only SSO can be used.
     */
    if (statusPage.requireSsoForLogin) {
      return createdItem;
    }

    /*
     * The invite link doubles as this user's first password-reset link, so the
     * column has to hold what `/status-page-api/reset-password` looks rows up
     * by: the SHA-256 of the token, never the token itself. That endpoint
     * hashes whatever the link carried and queries by the digest, so a raw
     * token stored here matches nothing and the welcome link is dead on
     * arrival -- and it would also leave a working bearer credential sitting
     * in the database in plaintext.
     *
     * Same split as `/status-page-api/forgot-password`: the digest is
     * persisted, the raw token is only ever mailed.
     */
    // A bearer secret: from the CSPRNG, never ObjectID's non-crypto fallback.
    const token: string = crypto.randomUUID();
    const hashedToken: string = await HashedString.hashValue(
      token,
      EncryptionSecret,
    );
    await this.updateOneById({
      id: createdItem.id!,
      data: {
        resetPasswordToken: hashedToken,
        resetPasswordExpires: OneUptimeDate.getOneDayAfter(),
      },
      props: {
        isRoot: true,
        ignoreHooks: true,
      },
    });

    const statusPageName: string | undefined =
      statusPage.pageTitle || statusPage.name;

    const statusPageURL: string = await StatusPageService.getStatusPageURL(
      statusPage.id!,
    );

    const host: Hostname = await DatabaseConfig.getHost();

    const httpProtocol: Protocol = await DatabaseConfig.getHttpProtocol();

    MailService.sendMail(
      {
        toEmail: createdItem.email!,
        subject: "You have been invited to " + statusPageName,
        isSubjectLiteral: true,
        templateType: EmailTemplateType.StatusPageWelcomeEmail,
        vars: {
          statusPageName: statusPageName!,
          statusPageUrl: statusPageURL,
          logoUrl: StatusPageEmailLogo.getLogoUrl({
            statusPage: statusPage,
            host: host,
            httpProtocol: httpProtocol,
          }),
          homeURL: statusPageURL,
          tokenVerifyUrl: URL.fromString(statusPageURL)
            .addRoute("/reset-password/" + token)
            .toString(),
        },
      },
      {
        projectId: statusPage.projectId,
        mailServer: ProjectSMTPConfigService.toEmailServer(
          statusPage.smtpConfig,
        ),
        statusPageId: statusPage.id!,
      },
    ).catch((err: Error) => {
      logger.error(err);
    });

    return createdItem;
  }

  /*
   * Spend a sign-in link (Types/StatusPage/StatusPageMagicLink): the private
   * user of this status page whose latest link carries this token, or null
   * - no such link, one that expired, a newer link replaced it, the user was
   * removed, or another request spent it first. The link is cleared by the
   * same write that checks it, with the token's hash, the page, the expiry
   * and the user not being removed all in the UPDATE's predicate, so of two
   * requests that carry one link only one finds it there.
   */
  @CaptureSpan()
  public async consumeMagicLinkToken(data: {
    statusPageId: ObjectID;
    token: string;
  }): Promise<Model | null> {
    // An empty value hashes to "" (HashedString), which no link is.
    if (!data.token) {
      return null;
    }

    const hashedToken: string = await HashedString.hashValue(
      data.token,
      EncryptionSecret,
    );

    const user: Model | null = await this.findOneBy({
      query: {
        statusPageId: data.statusPageId,
        magicLinkToken: hashedToken,
      },
      select: {
        _id: true,
        email: true,
        statusPageId: true,
        projectId: true,
        magicLinkExpires: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (
      !user?.id ||
      !user.magicLinkExpires ||
      OneUptimeDate.hasExpired(user.magicLinkExpires)
    ) {
      return null;
    }

    const updateResult: UpdateResult = await this.getRepository().update(
      {
        _id: user.id.toString(),
        statusPageId: data.statusPageId,
        magicLinkToken: hashedToken,
        magicLinkExpires: MoreThan(OneUptimeDate.getCurrentDate()),
        deletedAt: IsNull(),
      } as any,
      {
        magicLinkToken: null,
        magicLinkExpires: null,
      } as any,
    );

    if (updateResult.affected !== 1) {
      return null;
    }

    delete user.magicLinkExpires;

    return user;
  }

  /*
   * Whether an email address is a private user of this status page now: who
   * may be its subscriber when Only Private Users Can Subscribe is on
   * (Types/StatusPage/SubscriberRestrictions). Compared trimmed and
   * lower-cased; private users the page no longer has - removed by SCIM or
   * by hand - are not.
   */
  @CaptureSpan()
  public async isPrivateUserEmail(data: {
    statusPageId: ObjectID;
    email: string;
  }): Promise<boolean> {
    const email: string = data.email.trim().toLowerCase();

    if (!email) {
      return false;
    }

    const privateUser: Model | null = await this.findOneBy({
      query: {
        statusPageId: data.statusPageId,
        email: QueryHelper.findWithSameText(email),
      },
      select: {
        _id: true,
      },
      props: {
        isRoot: true,
      },
    });

    return Boolean(privateUser);
  }
}
export default new Service();
