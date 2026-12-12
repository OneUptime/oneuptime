import CreateBy from "../Types/Database/CreateBy";
import DeleteBy from "../Types/Database/DeleteBy";
import FindBy from "../Types/Database/FindBy";
import UpdateBy from "../Types/Database/UpdateBy";
import { OnCreate, OnDelete, OnFind, OnUpdate } from "../Types/Database/Hooks";
import DatabaseService from "./DatabaseService";
import Model from "../../Models/DatabaseModels/UserTotpAuth";
import TotpAuth from "../Utils/TotpAuth";
import UserService from "./UserService";
import BadDataException from "../../Types/Exception/BadDataException";
import User from "../../Models/DatabaseModels/User";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import RelationIdUtil from "../Utils/Database/RelationIdUtil";
import SsoManagedSignIn from "../Utils/SsoManagedSignIn";
import Reauthentication from "../Utils/Reauthentication/Reauthentication";
import { ReauthenticationPurpose } from "../../Types/Accounts/Reauthentication";

export class Service extends DatabaseService<Model> {
  public constructor() {
    super(Model);
  }

  @CaptureSpan()
  protected override async onBeforeCreate(
    createBy: CreateBy<Model>,
  ): Promise<OnCreate<Model>> {
    if (!createBy.props.userId) {
      throw new BadDataException("User id is required");
    }

    /*
     * An authenticator app a person adds from their profile: refused while
     * their sign-in is managed by single sign-on (SsoManagedSignIn, #9688),
     * where it would guard a password sign-in the server refuses them. The
     * enrolment a sign-in with a password walks somebody through is a root
     * write, and that sign-in has already been refused such a person.
     */
    if (!createBy.props.isRoot) {
      await SsoManagedSignIn.assertMayChangeLocalSignIn(createBy.props.userId);

      /*
       * An authenticator app is a second step of every sign-in, and of the
       * confirmation the changes to how its person signs in ask for: one of
       * somebody else's, turned on, would keep the owner out. So the
       * session adding one has confirmed it's its person's (#10155) - asked
       * here, when the app is begun, so the person confirms before they
       * scan its code, and again when its first code finishes it
       * (UserTotpAuthAPI's /validate).
       */
      await Reauthentication.assertConfirmed(createBy.props);
    }

    // The session user's own, and no other name of it to be stored instead.
    RelationIdUtil.stamp(
      createBy.data as unknown as Record<string, unknown>,
      ["userId", "user"],
      createBy.props.userId,
    );

    const user: User | null = await UserService.findOneById({
      id: createBy.props.userId,
      props: {
        isRoot: true,
      },
      select: {
        email: true,
      },
    });

    if (!user) {
      throw new BadDataException("User not found");
    }

    if (!user.email) {
      throw new BadDataException("User email is required");
    }

    createBy.data.twoFactorSecret = TotpAuth.generateSecret();
    createBy.data.twoFactorOtpUrl = TotpAuth.generateUri({
      secret: createBy.data.twoFactorSecret,
      userEmail: user.email,
    });
    createBy.data.isVerified = false;

    return {
      createBy: createBy,
      carryForward: {},
    };
  }

  @CaptureSpan()
  protected override async onBeforeFind(
    findBy: FindBy<Model>,
  ): Promise<OnFind<Model>> {
    if (!findBy.props.isRoot && findBy.select) {
      const select: Record<string, unknown> = findBy.select as Record<
        string,
        unknown
      >;
      /*
       * Never expose the raw TOTP shared secret through non-root API queries
       * (including Master Admin sessions and the static Master API Key).
       */
      delete select["twoFactorSecret"];

      // API keys (including Master API Key) must never read TOTP otpauth URIs.
      if (findBy.props.apiKeyName || !findBy.props.userId) {
        delete select["twoFactorOtpUrl"];
      }
    }

    return { findBy, carryForward: null };
  }

  @CaptureSpan()
  protected override async onFindSuccess(
    onFind: OnFind<Model>,
    items: Array<Model>,
  ): Promise<OnFind<Model>> {
    if (!onFind.findBy.props.isRoot) {
      const callerId: string | undefined = onFind.findBy.props.userId
        ?.toString()
        .toLowerCase();
      const isApiKey: boolean = Boolean(onFind.findBy.props.apiKeyName);
      const isMasterAdmin: boolean = Boolean(onFind.findBy.props.isMasterAdmin);

      for (const item of items) {
        delete item.twoFactorSecret;

        const ownerId: string | undefined = item.userId
          ?.toString()
          .toLowerCase();
        const isOwnDevice: boolean = Boolean(
          callerId && ownerId && callerId === ownerId,
        );

        /*
         * Once verified, or when read by an API key or another user (including
         * Master Admin), never expose the plaintext otpauth:// seed URI.
         */
        if (
          item.isVerified === true ||
          isApiKey ||
          (ownerId && !isOwnDevice) ||
          (isMasterAdmin && !isOwnDevice)
        ) {
          delete item.twoFactorOtpUrl;
        }
      }
    }

    return { ...onFind, carryForward: items };
  }

  @CaptureSpan()
  protected override async onBeforeUpdate(
    updateBy: UpdateBy<Model>,
  ): Promise<OnUpdate<Model>> {
    if (!updateBy.props.isRoot) {
      const data: Record<string, unknown> = (updateBy.data ||
        {}) as unknown as Record<string, unknown>;
      const immutableFields: Array<string> = [
        "twoFactorSecret",
        "twoFactorOtpUrl",
        "isVerified",
        "userId",
        "user",
      ];

      for (const field of immutableFields) {
        if (data[field] !== undefined) {
          throw new BadDataException(
            "Authenticator app secrets and verification state cannot be updated directly.",
          );
        }
      }

      if (updateBy.props.isMasterAdmin) {
        await Reauthentication.assertConfirmed(
          updateBy.props,
          ReauthenticationPurpose.AdminChange,
        );
      }
    }

    /*
     * Clear the plaintext otpauth:// QR seed URI as soon as the authenticator
     * app is verified so it can never be fetched again by an active session.
     */
    if (updateBy.data.isVerified === true) {
      updateBy.data.twoFactorOtpUrl = "";
    }

    return { updateBy, carryForward: null };
  }

  /*
   * Removing the last second step while two factor authentication is on is
   * refused (UserService.assertTwoFactorAuthKeepsASecondStep, #9666).
   *
   * An earlier guard of this kind was taken out, and each of its reasons has
   * been answered since:
   *
   *  - its advice, "turn off two factor authentication first", could not be
   *    followed by somebody whose admin required it. Its owner turns it off
   *    from their profile now, whoever turned it on (UserService
   *    .onBeforeUpdate);
   *  - it would have made a master admin's Reset two factor authentication -
   *    the fix for a lost device - throw. A root delete is not asked;
   *  - it counted the factors that existed BEFORE the delete, once per row,
   *    so a delete of two rows passed twice and left none. The count is taken
   *    over every row the delete removes (findRowsAndHoldDeleteToThem), and
   *    only verified rows count, so an unfinished setup can always go;
   *  - "the lockout it protected against no longer exists": still true - an
   *    account required to use it with nothing set up is walked through
   *    enrolment at its next sign-in. What does exist is the profile saying
   *    "Enabled" over nothing, and anybody holding the password enrolling an
   *    app of their choosing at that sign-in. That is the state #9666
   *    reported, and removing the last app is how a person walks into it.
   *
   * UserWebAuthnService asks the same, for security keys and passkeys.
   */
  @CaptureSpan()
  protected override async onBeforeDelete(
    deleteBy: DeleteBy<Model>,
  ): Promise<OnDelete<Model>> {
    if (!deleteBy.props.isRoot) {
      const rows: Array<Model> = await this.findRowsAndHoldDeleteToThem(
        deleteBy,
        {
          _id: true,
          userId: true,
          isVerified: true,
        },
      );

      await UserService.assertTwoFactorAuthKeepsASecondStep(rows);

      /*
       * Removing an authenticator app changes how its person signs in: the
       * session has confirmed it's theirs (#10155). After the refusal of the
       * last second step, and only for an app that was set up: one whose
       * setup was never finished signs nobody in, and goes as it always did.
       */
      if (
        rows.some((row: Model): boolean => {
          return row.isVerified === true;
        })
      ) {
        await Reauthentication.assertConfirmed(deleteBy.props);
      }
    }

    return { deleteBy, carryForward: null };
  }
}

export default new Service();
