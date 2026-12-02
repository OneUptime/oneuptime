import { AccountsRoute } from "Common/ServiceRoute";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import Hostname from "Common/Types/API/Hostname";
import Protocol from "Common/Types/API/Protocol";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import OneUptimeDate from "Common/Types/Date";
import Email from "Common/Types/Email";
import EmailTemplateType from "Common/Types/Email/EmailTemplateType";
import ServiceUnavailableException from "Common/Types/Exception/ServiceUnavailableException";
import ObjectID from "Common/Types/ObjectID";
import DatabaseConfig from "Common/Server/DatabaseConfig";
import { VERIFICATION_EMAIL_RESEND_UNAVAILABLE_MESSAGE } from "Common/Server/Middleware/IdentityRateLimit";
import EmailVerificationTokenService from "Common/Server/Services/EmailVerificationTokenService";
import MailService from "Common/Server/Services/MailService";
import ProductBrandingText from "Common/Server/Utils/ProductBrandingText";
import RequestOriginUtil, {
  DEFAULT_EMAIL_TIMEZONE,
} from "Common/Server/Utils/RequestOrigin/RequestOriginUtil";
import logger from "Common/Server/Utils/Logger";
import TwoFactorBackupCodeNotification, {
  BackupCodeUse,
} from "Common/Server/Utils/TwoFactorBackupCodeNotification";
import RequestOrigin from "Common/Types/RequestOrigin";
import UserRegistrationToken, {
  REGISTRATION_TOKEN_EXPIRY_IN_DAYS,
} from "Common/Server/Utils/UserRegistrationToken";
import EmailVerificationToken from "Common/Models/DatabaseModels/EmailVerificationToken";
import User from "Common/Models/DatabaseModels/User";

export default class AuthenticationEmail {
  /*
   * Mints a fresh verification token for the account and mails its link to
   * the address stored on the account.
   *
   * By default the mail is fire-and-forget: sign-in answers "we have sent you
   * a link" whether or not SMTP is reachable, as it always has.
   *
   * `awaitDelivery` is for /resend-verification-email, whose reply says in
   * so many words that a mail went out, and whose caps count every token row
   * as a mail sent. There a send that fails has to fail the request -- so the
   * page does not claim a mail nobody will receive -- and has to take its
   * token row with it, so an outage cannot spend a user's resends on mail
   * that never left.
   */
  public static async sendVerificationEmail(
    user: User,
    options?: { awaitDelivery?: boolean | undefined } | undefined,
  ): Promise<void> {
    const generatedToken: ObjectID = ObjectID.generate();

    const emailVerificationToken: EmailVerificationToken =
      new EmailVerificationToken();
    emailVerificationToken.userId = user?.id as ObjectID;
    emailVerificationToken.email = user?.email as Email;
    emailVerificationToken.token = generatedToken;
    emailVerificationToken.expires = OneUptimeDate.getOneDayAfter();

    await EmailVerificationTokenService.create({
      data: emailVerificationToken,
      props: {
        isRoot: true,
      },
    });

    const host: Hostname = await DatabaseConfig.getHost();
    const httpProtocol: Protocol = await DatabaseConfig.getHttpProtocol();

    logger.debug("Sending verification email", {
      userId: user.id?.toString(),
      service: "identity",
    });

    const sendingMail: Promise<unknown> = MailService.sendMail({
      toEmail: user.email!,
      subject: "Please verify email.",
      isSubjectLiteral: true,
      templateType: EmailTemplateType.SignupWelcomeEmail,
      vars: {
        name: user.name?.toString() || "",
        tokenVerifyUrl: new URL(
          httpProtocol,
          host,
          new Route(AccountsRoute.toString()).addRoute(
            "/verify-email/" + generatedToken.toString(),
          ),
        ).toString(),
        homeUrl: new URL(httpProtocol, host).toString(),
      },
    });

    if (options?.awaitDelivery) {
      /*
       * Two ways a send fails: the call throws (no answer from the
       * notification service at all), or it resolves with an
       * HTTPErrorResponse -- the shared API client returns error statuses
       * rather than throwing them, so awaiting alone would miss every
       * refusal the mail service actually sends back.
       */
      let didDeliveryFail: boolean = false;
      let deliveryError: unknown = null;

      try {
        const response: unknown = await sendingMail;

        if (response instanceof HTTPErrorResponse) {
          didDeliveryFail = true;
          deliveryError = response;
        }
      } catch (err) {
        /*
         * The fact of the rejection, not its value: a send rejected with
         * nothing (or anything falsy) still sent nothing.
         */
        didDeliveryFail = true;
        deliveryError = err;
      }

      if (didDeliveryFail) {
        logger.error(deliveryError, {
          userId: user.id?.toString(),
          service: "identity",
        });

        /*
         * The link in this row was never delivered. Removed so it counts
         * toward no cooldown or cap; if removing it fails as well, the
         * caller still learns the mail did not go out.
         */
        await EmailVerificationTokenService.deleteOneBy({
          query: { token: generatedToken },
          props: {
            isRoot: true,
          },
        }).catch((deleteErr: Error) => {
          logger.error(deleteErr, {
            userId: user.id?.toString(),
            service: "identity",
          });
        });

        /*
         * One fixed message whatever went wrong: the mail service's own
         * error text is for the log above, not for an anonymous caller.
         */
        throw new ServiceUnavailableException(
          VERIFICATION_EMAIL_RESEND_UNAVAILABLE_MESSAGE,
        );
      }

      logger.debug("Verification email sent", {
        userId: user.id?.toString(),
        service: "identity",
      });

      return;
    }

    sendingMail
      .then(() => {
        logger.debug("Verification email sent", {
          userId: user.id?.toString(),
          service: "identity",
        });
      })
      .catch((err: Error) => {
        logger.debug("Error sending verification email", {
          userId: user.id?.toString(),
          service: "identity",
        });
        logger.error(err, { userId: user.id?.toString(), service: "identity" });
      });
  }

  /**
   * Tell a user that one of their two factor backup codes was just spent to
   * sign in.
   *
   * THIS IS THE COMPENSATING CONTROL FOR THE WHOLE FEATURE. A backup code
   * turns "password plus a device you are holding" into "password plus a
   * string somebody could have photographed", so the account owner has to
   * learn about it through a channel the person who used the code does not
   * control: the address on the account, not the page that just signed in.
   *
   * The email itself - its words in the owner's language, the count that is
   * left and the advice that goes with it, where the code was spent from -
   * is Common's (Utils/TwoFactorBackupCodeNotification.sendCodeUsedEmail),
   * which Confirm It's You sends too when a backup code confirms it's them
   * (#10219). This is the sign-in's way to it, the one the sign-in route
   * calls, once per code spent.
   *
   * Never awaited by the login path, and never allowed to fail it. The user
   * has already proved the password and spent a real code by the time this is
   * called; refusing the session because SMTP is unreachable would lock them
   * out with the notification that says they are not locked out.
   */
  public static async sendTwoFactorBackupCodeUsedEmail(data: {
    user: User;
    remainingCodeCount: number;
    // The sign-in's request: where the code was spent from.
    origin?: RequestOrigin | undefined;
  }): Promise<void> {
    if (!data.user.id) {
      return;
    }

    await TwoFactorBackupCodeNotification.sendCodeUsedEmail({
      userId: data.user.id,
      remainingCodeCount: data.remainingCodeCount,
      usedFor: BackupCodeUse.SignIn,
      origin: data.origin,
    });
  }

  /**
   * Tell a user that wrong two factor codes are being entered for their
   * account: the second step's waits have begun for it (TwoFactorWrongCodes).
   * Sent at most once a day, by the sign-in route.
   *
   * To the address on the account, not to the browser that entered the
   * codes: whoever entered them got past the first step, with the password
   * or a sign-in link (Types/Accounts/MagicLink), and only the owner can say
   * whether that was them. The mail says what to do either way - a phone
   * clock that has drifted is the honest cause, somebody else holding the
   * password or reading the mailbox the other one - and its button is the way
   * out of the second: a new password, which also ends the wait and any link
   * already sent.
   *
   * That way out is not enough for a mailbox somebody else reads: they can
   * ask for another link, and a reset has just forgotten the wrong codes. So
   * the mail is told what the last wrong code's sign-in began with
   * (isMagicLinkSignIn), and has that owner secure the mailbox first. Wrong
   * codes are counted for the account, so earlier ones may have followed the
   * other first step; like the request's origin, this describes the last one.
   *
   * Never awaited by the sign-in route, and never allowed to fail it.
   */
  public static async sendTwoFactorWrongCodesEmail(data: {
    user: User;
    wrongCodesInARow: number;
    // Whether the last wrong code followed a sign-in link, not the password.
    isMagicLinkSignIn: boolean;
    // The request with the last wrong code: where the codes are coming from.
    origin?: RequestOrigin | undefined;
  }): Promise<void> {
    if (!data.user.email) {
      return;
    }

    const host: Hostname = await DatabaseConfig.getHost();
    const httpProtocol: Protocol = await DatabaseConfig.getHttpProtocol();

    await MailService.sendMail({
      toEmail: data.user.email,
      subject: `Wrong two factor codes were entered for your ${ProductBrandingText.getProductName()} account`,
      isSubjectLiteral: true,
      templateType: EmailTemplateType.TwoFactorWrongCodes,
      vars: {
        /*
         * In the account's own zone and on its own clock (#10304), as the
         * request's time beside it: the server's zone said another hour.
         */
        enteredAt: OneUptimeDate.getDateAsFormattedStringInTimezone({
          date: OneUptimeDate.getCurrentDate(),
          timezone: data.user.timezone || DEFAULT_EMAIL_TIMEZONE,
          use12HourFormat: OneUptimeDate.getPrefers12HourFormatFor(data.user),
        }),
        wrongCodeCount: data.wrongCodesInARow.toString(),
        isMagicLinkSignIn: data.isMagicLinkSignIn ? "true" : "false",
        forgotPasswordUrl: new URL(
          httpProtocol,
          host,
          new Route(AccountsRoute.toString()).addRoute("/forgot-password"),
        ).toString(),
        homeUrl: new URL(httpProtocol, host).toString(),
        /*
         * Which address, place and device the last wrong code came from:
         * whoever entered it got past the first step, and this is how the
         * owner tells a phone of their own from somebody else's.
         */
        ...RequestOriginUtil.getEmailVars({
          origin: data.origin,
          timezone: data.user.timezone,
          clockFormat: data.user.clockFormat,
        }),
      },
    });
  }

  /*
   * Sent when someone tries to register an address that already has an
   * unclaimed invitation behind it, without the token that proves they own the
   * mailbox -- an invitation that predates registration tokens, a link that has
   * expired, or somebody who is not the invited person at all.
   *
   * The three cases are deliberately indistinguishable to whoever made the
   * request. This mail is the only thing that goes out, it goes to the invited
   * address rather than to the requester, and the caller is told the same
   * "check your email" either way. That is what makes guessing a colleague's
   * address useless: the link lands in their inbox, not yours.
   */
  public static async sendCompleteRegistrationEmail(data: {
    userId: ObjectID;
    email: Email;
    /*
     * For /resend-verification-email, whose reply says a mail went out: a
     * send that fails throws, as sendVerificationEmail's does. A sign-up
     * sends this after it has answered (#9816), and swallows a failure.
     */
    awaitDelivery?: boolean | undefined;
  }): Promise<void> {
    const registrationLink: URL =
      await UserRegistrationToken.generateRegistrationLink({
        userId: data.userId,
        email: data.email,
      });

    const host: Hostname = await DatabaseConfig.getHost();
    const httpProtocol: Protocol = await DatabaseConfig.getHttpProtocol();

    logger.debug("Sending complete-registration email", {
      userId: data.userId.toString(),
      service: "identity",
    });

    const isDelivered: boolean = await AuthenticationEmail.isDelivered(
      MailService.sendMail({
        toEmail: data.email,
        subject: `Finish setting up your ${ProductBrandingText.getProductName()} account`,
        isSubjectLiteral: true,
        templateType: EmailTemplateType.CompleteRegistration,
        vars: {
          registrationLink: registrationLink.toString(),
          expiryNote:
            "<strong>Note:</strong> This link expires in " +
            REGISTRATION_TOKEN_EXPIRY_IN_DAYS.toString() +
            " days, and can only be used once.",
          homeUrl: new URL(httpProtocol, host).toString(),
        },
      }),
      data.userId,
    );

    /*
     * Otherwise swallowed on purpose: whoever typed the address must not be
     * able to tell, from a mail that failed, that it had an invitation
     * waiting - the thing this whole path exists to hide.
     */
    if (!isDelivered && data.awaitDelivery) {
      throw new ServiceUnavailableException(
        VERIFICATION_EMAIL_RESEND_UNAVAILABLE_MESSAGE,
      );
    }
  }

  /*
   * Sent when a sign-up names an address that already has an account
   * (#9816). The sign-up page tells whoever typed the address to check
   * their email, as it tells everybody, so it says nothing about whether
   * the address has an account; this email, to the address itself, is the
   * only place that is said. Nothing was created or changed, and the email
   * says so, with a way to sign in and a way to reset the password - the
   * likeliest reason somebody signs up again is that they forgot they had
   * an account, or its password - and when, from where and on which device
   * the sign-up came, so the owner can tell their own from a stranger's.
   *
   * `awaitDelivery` as for sendCompleteRegistrationEmail: the resend route
   * says a mail went out, and fails when it did not.
   */
  public static async sendAccountAlreadyExistsEmail(data: {
    user: User;
    origin?: RequestOrigin | undefined;
    awaitDelivery?: boolean | undefined;
  }): Promise<void> {
    if (!data.user.email) {
      return;
    }

    const host: Hostname = await DatabaseConfig.getHost();
    const httpProtocol: Protocol = await DatabaseConfig.getHttpProtocol();

    const isDelivered: boolean = await AuthenticationEmail.isDelivered(
      MailService.sendMail({
        toEmail: data.user.email,
        subject: `You already have a ${ProductBrandingText.getProductName()} account`,
        isSubjectLiteral: true,
        templateType: EmailTemplateType.AccountAlreadyExists,
        vars: {
          signInLink: new URL(
            httpProtocol,
            host,
            new Route(AccountsRoute.toString()).addRoute("/login"),
          ).toString(),
          forgotPasswordUrl: new URL(
            httpProtocol,
            host,
            new Route(AccountsRoute.toString()).addRoute("/forgot-password"),
          ).toString(),
          homeURL: new URL(httpProtocol, host).toString(),
          ...RequestOriginUtil.getEmailVars({
            origin: data.origin,
            timezone: data.user.timezone,
            clockFormat: data.user.clockFormat,
          }),
        },
      }),
      data.user.id || undefined,
    );

    if (!isDelivered && data.awaitDelivery) {
      throw new ServiceUnavailableException(
        VERIFICATION_EMAIL_RESEND_UNAVAILABLE_MESSAGE,
      );
    }
  }

  /*
   * Whether a send went out: it neither threw nor came back as an
   * HTTPErrorResponse - the shared API client returns error statuses rather
   * than throwing them, so awaiting alone would miss every refusal the mail
   * service sends back. A failure is logged here, never thrown.
   */
  private static async isDelivered(
    sending: Promise<unknown>,
    userId: ObjectID | undefined,
  ): Promise<boolean> {
    try {
      const response: unknown = await sending;

      if (response instanceof HTTPErrorResponse) {
        logger.error(response, {
          userId: userId?.toString(),
          service: "identity",
        });

        return false;
      }

      return true;
    } catch (err) {
      logger.error(err, {
        userId: userId?.toString(),
        service: "identity",
      });

      return false;
    }
  }
}
