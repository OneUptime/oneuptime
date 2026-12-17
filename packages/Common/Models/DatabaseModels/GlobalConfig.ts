import GlobalConfigModel from "../../Models/DatabaseModels/DatabaseBaseModel/GlobalConfig";
import Hostname from "../../Types/API/Hostname";
import Route from "../../Types/API/Route";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import ColumnLength from "../../Types/Database/ColumnLength";
import ColumnType from "../../Types/Database/ColumnType";
import { getDecimalDatabaseTransformer } from "../../Types/Database/DecimalColumnTransformer";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import Email from "../../Types/Email";
import AmazonSesAuthenticationType from "../../Types/Email/AmazonSesAuthenticationType";
import MailgunRegion from "../../Types/Email/MailgunRegion";
import MailTransportType from "../../Types/Email/MailTransportType";
import OAuthProviderType from "../../Types/Email/OAuthProviderType";
import SMTPAuthenticationType from "../../Types/Email/SMTPAuthenticationType";
import EnterpriseLicenseInstanceSummary from "../../Types/EnterpriseLicense/EnterpriseLicenseInstanceSummary";
import IconProp from "../../Types/Icon/IconProp";
import HashedString from "../../Types/HashedString";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import Phone from "../../Types/Phone";
import Port from "../../Types/Port";
import { CALL_VOICE_VALUES } from "../../Types/Call/CallVoice";
import {
  DEFAULT_TWILIO_CONFIG_USE,
  TwilioConfigUse,
} from "../../Types/CallAndSMS/TwilioConfigUse";
import {
  CallAndSmsProvider,
  DEFAULT_CALL_AND_SMS_PROVIDER,
} from "../../Types/CallAndSMS/CallAndSmsProvider";
import { CallAndSmsProviderType } from "../../Types/CallAndSMS/CallAndSmsProviderType";
import { Column, Entity } from "typeorm";

/*
 * How the OneUptime server sends its own email (Admin Dashboard > Settings >
 * Email): its Custom SMTP settings (an SMTP server, or Microsoft Graph), or
 * a provider's HTTP API with the settings named for it below. Never set, it
 * sends through Custom SMTP.
 */
export enum EmailServerType {
  Sendgrid = "Sendgrid",
  CustomSMTP = "Custom SMTP",
  AmazonSES = "Amazon SES",
  Mailgun = "Mailgun",
  Postmark = "Postmark",
  Resend = "Resend",
}

@TableMetadata({
  tableName: "GlobalConfig",
  singularName: "Global Config",
  pluralName: "Global Configs",
  icon: IconProp.Settings,
  tableDescription: "Settings for OneUptime Server",
})
@Entity({
  name: "GlobalConfig",
})
@CrudApiEndpoint(new Route("/global-config"))
@TableAccessControl({
  create: [],
  read: [],
  delete: [],
  update: [],
})
export default class GlobalConfig extends GlobalConfigModel {
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    computed: true,
    title: "Instance ID",
    description:
      "Unique identifier for this OneUptime instance. Auto-generated when the instance is installed.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    unique: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public instanceId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Boolean,
    title: "Disable Signup",
    description: "Should we disable new user sign up to this server?",
    defaultValue: false,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: true,
    default: false,
    unique: true,
  })
  public disableSignup?: boolean = undefined;

  /*
   * Email domains a master admin keeps from signing up (Settings >
   * Authentication), as the admin typed them: one a line, or separated by
   * commas. Server/Utils/EmailDomainBlocklist reads it.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.VeryLongText,
    title: "Blocked Email Domains",
    description:
      "Email domains that cannot sign up to this server, one per line. A subdomain of a listed domain is blocked too.",
  })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: true,
    unique: false,
  })
  public blockedEmailDomains?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Boolean,
    title: "Require SSO to Sign In",
    description:
      "When enabled, all users must sign in with SSO to access any project on this server. Master admins are exempt so they can always recover from a misconfigured SSO. A project's own SSO settings still apply on top of this.",
    defaultValue: false,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: true,
    default: false,
  })
  public requireSsoForLogin?: boolean = undefined;

  /*
   * Whether people may sign in with a link emailed to them (Types/Accounts/
   * MagicLink): they may while this is false, as on every server until a
   * master admin turns sign-in links off on Admin Dashboard > Settings >
   * Authentication. Turned off, links already sent stop working too.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Boolean,
    title: "Disable Sign-In Links",
    description:
      "When enabled, people can no longer ask for a link emailed to them to sign in without their password, and links already sent stop working. They sign in with their password, a passkey or single sign-on instead.",
    defaultValue: false,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: true,
    default: false,
  })
  public disableMagicLinkLogin?: boolean = undefined;

  /*
   * Whether signing in as a master admin requires two-factor authentication
   * (#13125, Types/Accounts/MasterAdminTwoFactorRequirement): off, as on
   * every server until a master admin turns it on in Admin Dashboard >
   * Settings > Authentication. On, a master admin's sign-in with a password
   * or an emailed link asks for a second step, as Require Two-Factor
   * Authentication does for one user, and one with none set up sets one up
   * before it is let in. Accounts single sign-on made are left out.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Boolean,
    title: "Require Two-Factor Authentication for Master Admins",
    description:
      "When enabled, master admins who sign in with a password or an emailed link must use two-factor authentication, and one with none set up sets it up while signing in. Accounts single sign-on made are left out.",
    defaultValue: false,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: true,
    default: false,
  })
  public requireTwoFactorAuthForMasterAdmins?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Boolean,
    title: "Disable User Project Creation",
    description: "Only master admins can create projects when enabled.",
    defaultValue: false,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: true,
    default: false,
    unique: true,
  })
  public disableUserProjectCreation?: boolean = undefined;

  /*
   * Whether an invitation's email box suggests every account on this
   * server, marked "Not in this project yet", to anyone who may invite
   * people to the project (Project Owner, Project Admin, Invite New
   * Members), not to its master admins alone (#9744,
   * Server/Utils/Team/InviteSuggestions). False until a master admin turns
   * it on in Admin Dashboard > Settings > Authentication: on a server that
   * hosts several organizations, an MSP's customers say, it would show one
   * organization's people to another. Never applies on OneUptime Cloud,
   * whatever it says.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Boolean,
    title: "Suggest Every Account When Inviting",
    description:
      "When enabled, anyone who may invite people to a project is shown every account on this server, by name and email, as they type an address. Never applies on OneUptime Cloud.",
    defaultValue: false,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: true,
    default: false,
  })
  public suggestServerAccountsWhenInviting?: boolean = undefined;

  /*
   * How long a sign-in lasts (Types/UserSession/SessionLength.ts): the
   * session length ("Sign people out after", in whole minutes from the
   * sign-in, however active the person is; empty for no limit) and the idle
   * timeout ("Sign people out after inactivity", in whole minutes without
   * use; empty for 30 days, the longest a session lasts without use anyway).
   * They apply to every sign-in, unless useSeparateSsoSessionLengths gives
   * SSO sign-ins the two SSO columns instead. Set on Admin Dashboard >
   * Settings > Session Length. An Enterprise Edition setting
   * (EnterpriseFeature.SessionLength): only the Enterprise module hands them
   * to the server's session checks, so the Community Edition keeps every
   * sign-in as it always was.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    title: "Session Length (Minutes)",
    description:
      "Sign people out this many minutes after they sign in, however active they are. Empty for no limit.",
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
  })
  public sessionLengthInMinutes?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    title: "Session Idle Timeout (Minutes)",
    description:
      "Sign people out after this many minutes without using OneUptime. Empty for 30 days.",
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
  })
  public sessionIdleTimeoutInMinutes?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Boolean,
    title: "Separate Session Lengths for SSO",
    description:
      "Give SSO sign-ins their own session length and idle timeout. Off: they follow the same ones as every other sign-in.",
    defaultValue: false,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: true,
    default: false,
  })
  public useSeparateSsoSessionLengths?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    title: "SSO Session Length (Minutes)",
    description:
      "With separate SSO lengths: sign people out this many minutes after an SSO sign-in, however active they are. Empty for no limit.",
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
  })
  public ssoSessionLengthInMinutes?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    title: "SSO Session Idle Timeout (Minutes)",
    description:
      "With separate SSO lengths: sign SSO sign-ins out after this many minutes without using OneUptime. Empty for 30 days.",
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
  })
  public ssoSessionIdleTimeoutInMinutes?: number = undefined;

  /*
   * Push notifications for the whole server: when on, nothing is sent to a
   * phone or browser through OneUptime's apps - through Expo, the push
   * relay, or a browser's push service - and no device can be registered
   * for them. For installations whose rules let nothing leave through
   * those services: they reach people through a custom channel instead
   * (CustomNotificationChannel). A push not sent says why on the person's
   * on-call log (PushNotificationService).
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Boolean,
    title: "Disable Push Notifications",
    description:
      "When enabled, OneUptime sends no push notifications to phones or browsers, and no device can be registered for them.",
    defaultValue: false,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: true,
    default: false,
  })
  public disablePushNotifications?: boolean = undefined;

  // SMTP Settings.

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Boolean,
    title: "Is SMTP Secure",
    description: "Is this SMTP server hosted with SSL/TLS?",
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: true,
    unique: true,
  })
  public isSMTPSecure?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.LongText,
    title: "SMTP Username",
    description: "Username for your SMTP Server",
  })
  @Column({
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
    nullable: true,
    unique: true,
  })
  public smtpUsername?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  /*
   * Stored encrypted, as every credential column of this row is (#7739):
   * DatabaseService encrypts it on write and decrypts it on read, so every
   * reader gets the password as it was written. Not unique, as none of
   * them is: each write stores a different ciphertext, and the
   * EncryptGlobalConfigCredentials data migration encrypts a value stored
   * before. Tests/Models/DatabaseModels/GlobalConfigCredentialColumns
   * holds the full list, and the columns left as they are with why.
   */
  @TableColumn({
    type: TableColumnType.VeryLongText,
    encrypted: true,
    title: "SMTP Password",
    description: "Password for your SMTP Server",
  })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: true,
  })
  public smtpPassword?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    title: "SMTP Port",
    description: "Port for your SMTP Server",
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
    unique: true,
    transformer: Port.getDatabaseTransformer(),
  })
  public smtpPort?: Port = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    title: "SMTP Host",
    description: "Host for your SMTP Server",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
    unique: true,
    transformer: Hostname.getDatabaseTransformer(),
  })
  public smtpHost?: Hostname = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Email,
    title: "SMTP From Email",
    description: "Which email should we send mail from?",
  })
  @Column({
    type: ColumnType.Email,
    length: ColumnLength.Email,
    nullable: true,
    unique: true,
    transformer: Email.getDatabaseTransformer(),
  })
  public smtpFromEmail?: Email = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    title: "SMTP From Name",
    description: "Which name should we send emails from?",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
    unique: true,
  })
  public smtpFromName?: string = undefined;

  /*
   * Transport selection for the global SMTP. Defaults to SMTP for backwards
   * compatibility. 'Microsoft Graph' bypasses SMTP entirely and posts to
   * https://graph.microsoft.com/v1.0/users/{from}/sendMail — useful for tenants
   * that have SMTP AUTH disabled.
   */

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    allowedValues: Object.values(MailTransportType),
    title: "SMTP Transport",
    description:
      "How OneUptime delivers mail using the global SMTP config. 'SMTP' uses the host/port. 'Microsoft Graph' sends via the Microsoft Graph REST API. Any other value is read as 'SMTP': the providers with an HTTP API of their own are Email Server Types, each with its own settings.",
    defaultValue: MailTransportType.SMTP,
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
    default: MailTransportType.SMTP,
  })
  public smtpTransportType?: MailTransportType = undefined;

  // SMTP OAuth 2.0 Settings.

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    allowedValues: Object.values(SMTPAuthenticationType),
    title: "SMTP Authentication Type",
    description:
      "The type of authentication to use for this SMTP server. Options: Username and Password, OAuth, or None.",
    defaultValue: SMTPAuthenticationType.UsernamePassword,
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
    default: SMTPAuthenticationType.UsernamePassword,
  })
  public smtpAuthType?: SMTPAuthenticationType = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    title: "SMTP OAuth Client ID",
    description:
      "The Client ID from your OAuth application registration. Required for OAuth authentication.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public smtpClientId?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.VeryLongText,
    encrypted: true,
    title: "SMTP OAuth Client Secret",
    description:
      "The Client Secret from your OAuth application registration. Required for OAuth authentication. For Google service accounts, this is the private key from the JSON key file.",
  })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: true,
  })
  public smtpClientSecret?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.LongURL,
    title: "SMTP OAuth Token URL",
    description:
      "The OAuth token endpoint URL. For Microsoft 365: https://login.microsoftonline.com/{tenant-id}/oauth2/v2.0/token. For Google: https://oauth2.googleapis.com/token",
  })
  @Column({
    type: ColumnType.LongURL,
    nullable: true,
  })
  public smtpTokenUrl?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.LongText,
    title: "SMTP OAuth Scope",
    description:
      "The OAuth scope(s) required for SMTP access. For Microsoft 365: https://outlook.office365.com/.default. For Google: https://mail.google.com/",
  })
  @Column({
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
    nullable: true,
  })
  public smtpScope?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    allowedValues: Object.values(OAuthProviderType),
    title: "SMTP OAuth Provider Type",
    description:
      "The OAuth grant type to use. 'Client Credentials' for Microsoft 365 and most providers. 'JWT Bearer' for Google Workspace service accounts.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public smtpOAuthProviderType?: OAuthProviderType = undefined;

  // Twilio config.

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    title: "Twilio Account SID",
    description: "Account SID for your Twilio Account",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
    unique: true,
  })
  public twilioAccountSID?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.VeryLongText,
    encrypted: true,
    title: "Twilio Auth Token",
    description: "Auth Token for your Twilio Account",
  })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: true,
  })
  public twilioAuthToken?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Phone,
    title: "Twilio Primary Phone Number",
    description: "Secondary Phone Number for your Twilio account",
  })
  @Column({
    type: ColumnType.Phone,
    length: ColumnLength.Phone,
    nullable: true,
    unique: false,
    transformer: Phone.getDatabaseTransformer(),
  })
  public twilioPrimaryPhoneNumber?: Phone = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.LongText,
    title: "Twilio Secondary Phone Numbers",
    description: "Secondary Phone Number for your Twilio account",
  })
  @Column({
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
    nullable: true,
    unique: false,
  })
  public twilioSecondaryPhoneNumbers?: string = undefined; // phone numbers separated by comma

  /*
   * The numbers SMS go out from, as on a project's Twilio config
   * (ProjectCallSMSConfig): for numbers that can only make calls - in
   * Singapore, national numbers are voice-only and SMS need a mobile number.
   * Once set, every SMS goes out from one of them: the one in the
   * recipient's country, or else the first. Empty - as on every
   * installation before them - SMS go out from the numbers calls do
   * (Types/CallAndSMS/TwilioPhoneNumbers).
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.LongText,
    title: "Twilio SMS Phone Numbers",
    description:
      "Comma-separated numbers to send SMS from, for phone numbers that can only make calls. Once set, every SMS goes out from the one in the recipient's country, or else the first. Leave it empty to send SMS from the same numbers as calls.",
  })
  @Column({
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
    nullable: true,
    unique: false,
  })
  public twilioSmsPhoneNumbers?: string = undefined; // phone numbers separated by comma

  /*
   * What the server's Twilio account is used for, as a project's Twilio
   * config says it (ProjectCallSMSConfig.usedFor,
   * Types/CallAndSMS/TwilioConfigUse): calls and SMS - what every
   * installation's account was, and what the column starts with - SMS only,
   * or calls only. An account used for SMS only needs no number to make
   * calls from and makes no calls: then only projects with a Twilio config
   * of their own that makes calls can make them, and likewise for SMS.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    isDefaultValueColumn: true,
    required: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(TwilioConfigUse),
    title: "Twilio Used For",
    description:
      'What the server\'s Twilio account sends: "Calls and SMS", "SMS only" or "Calls only".',
    defaultValue: DEFAULT_TWILIO_CONFIG_USE,
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: false,
    unique: false,
    default: DEFAULT_TWILIO_CONFIG_USE,
  })
  public twilioUsedFor?: TwilioConfigUse = undefined;

  /*
   * THE VOICE THE SERVER'S CALLS SPEAK WITH (#10948): one of OneUptime's
   * short list of neural Amazon Polly and Google voices
   * (Types/Call/CallVoice), for every call through the server's own Twilio
   * account - a project's own Twilio config has its own. Empty - as on every
   * installation before it - calls speak with the account's default voice
   * in the Twilio Console: Twilio's Basic voice, unless its owner picked
   * another. Not one of the account's columns (SERVER_TWILIO_ACCOUNT_COLUMNS):
   * it is chosen in the Admin Dashboard even while the GLOBAL_TWILIO_
   * environment variables set the account - unless GLOBAL_TWILIO_CALL_VOICE
   * sets the voice too (#11064): this one is then not used, and
   * GlobalConfigService refuses a write to it. GlobalConfigService refuses a
   * voice the list does not hold.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    title: "Twilio Call Voice",
    description:
      "The voice calls through the server's Twilio account speak with: a neural Amazon Polly or Google voice, which Twilio charges for. Leave it empty for the voice the account uses by default (Twilio's free Basic voice unless you changed it in the Twilio Console).",
    allowedValues: CALL_VOICE_VALUES,
    example: "Polly.Joanna-Neural",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
    unique: false,
  })
  public twilioCallVoice?: string = undefined;

  /*
   * WHETHER PROJECTS CHOOSE THE VOICE OF THEIR CALLS THROUGH THE SERVER'S
   * TWILIO ACCOUNT (#11065, Types/Call/ProjectCallVoice). Off - as on every
   * server until its master admin turns it on - every project's calls
   * through it speak with the server's voice. On, a project owner or admin
   * chooses theirs (Project.callVoice), and Twilio charges the server's
   * account for it: the owner's consent to that. Never on OneUptime Cloud,
   * whose account OneUptime pays for: GlobalConfigService refuses it there,
   * and calls read it as off.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Boolean,
    title: "Let Projects Choose Their Call Voice",
    description:
      "When on, Project Owners and Project Admins choose the voice their project's calls speak with through this server's Twilio account, which Twilio charges the account for. Not offered on OneUptime Cloud.",
    defaultValue: false,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: true,
    default: false,
  })
  public letProjectsChooseCallVoice?: boolean = undefined;

  /*
   * What carries the server's SMS and calls (Types/CallAndSMS/
   * CallAndSmsProvider): its Twilio account above - what every installation
   * sent through, and what the column starts with - or the installation's
   * own gateway, a URL each SMS and call is posted to, signed with the
   * secret below (CallAndSmsGatewayPayload). A project with a Twilio config
   * of its own still sends through that config.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    isDefaultValueColumn: true,
    required: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(CallAndSmsProvider),
    title: "Send SMS and Calls Through",
    description:
      'What carries the server\'s SMS and calls: "Twilio" (its Twilio account) or "Gateway" (your own gateway, at the Gateway URL).',
    defaultValue: DEFAULT_CALL_AND_SMS_PROVIDER,
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: false,
    unique: false,
    default: DEFAULT_CALL_AND_SMS_PROVIDER,
  })
  public callAndSmsProvider?: CallAndSmsProvider = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.LongText,
    title: "Gateway URL",
    description:
      "Where OneUptime posts each SMS and call when it sends them through your own gateway.",
  })
  @Column({
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
    nullable: true,
    unique: false,
  })
  public callAndSmsGatewayUrl?: string = undefined;

  /*
   * Made for the admin when the gateway is first saved, and again when it
   * is cleared (GlobalConfigService): the gateway checks each request's
   * X-OneUptime-Signature with it, as a custom channel's service does.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.VeryLongText,
    encrypted: true,
    title: "Gateway Signing Secret",
    description:
      "The secret each request to your gateway is signed with, in the X-OneUptime-Signature header.",
  })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: true,
  })
  public callAndSmsGatewaySecret?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    /*
     * The providers that send SMS (SMS_CAPABLE_PROVIDER_TYPES): every one
     * but the SIP Voice Gateway, which only places calls.
     */
    allowedValues: [
      CallAndSmsProviderType.Twilio,
      CallAndSmsProviderType.AwsEndUserMessaging,
      CallAndSmsProviderType.AmazonSns,
      CallAndSmsProviderType.Telnyx,
      CallAndSmsProviderType.Vonage,
      CallAndSmsProviderType.Plivo,
      CallAndSmsProviderType.AzureCommunicationServices,
      CallAndSmsProviderType.Sinch,
      CallAndSmsProviderType.Gateway,
      CallAndSmsProviderType.HttpTemplate,
      CallAndSmsProviderType.Smpp,
      CallAndSmsProviderType.Snpp,
    ],
    title: "SMS Provider",
    description:
      "Independent provider used to send server SMS messages. When unset, falls back to Send SMS and Calls Through.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
    unique: false,
  })
  public smsProvider?: CallAndSmsProviderType = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    /*
     * The providers that place calls (CALL_CAPABLE_PROVIDER_TYPES): every
     * one but Amazon SNS, SMPP and SNPP, which only send SMS.
     */
    allowedValues: [
      CallAndSmsProviderType.Twilio,
      CallAndSmsProviderType.AwsEndUserMessaging,
      CallAndSmsProviderType.Telnyx,
      CallAndSmsProviderType.Vonage,
      CallAndSmsProviderType.Plivo,
      CallAndSmsProviderType.AzureCommunicationServices,
      CallAndSmsProviderType.Sinch,
      CallAndSmsProviderType.Gateway,
      CallAndSmsProviderType.HttpTemplate,
      CallAndSmsProviderType.SipVoiceGateway,
    ],
    title: "Call Provider",
    description:
      "Independent provider used to place server voice calls. When unset, falls back to Send SMS and Calls Through.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
    unique: false,
  })
  public callProvider?: CallAndSmsProviderType = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "SMS Provider Configuration",
    description:
      "Non-secret settings for the configured server SMS providers, keyed by provider type.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public smsProviderConfig?: JSONObject = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.VeryLongText,
    encrypted: true,
    title: "SMS Provider Secrets",
    description:
      "Encrypted credentials for the configured server SMS providers, keyed by provider type.",
  })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: true,
  })
  public smsProviderSecrets?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "Call Provider Configuration",
    description:
      "Non-secret settings for the configured server voice call providers, keyed by provider type.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public callProviderConfig?: JSONObject = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.VeryLongText,
    encrypted: true,
    title: "Call Provider Secrets",
    description:
      "Encrypted credentials for the configured server voice call providers, keyed by provider type.",
  })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: true,
  })
  public callProviderSecrets?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.VeryLongText,
    encrypted: true,
    title: "Meta WhatsApp Access Token",
    description:
      "Access token generated from Meta for sending WhatsApp messages.",
  })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: true,
  })
  public metaWhatsAppAccessToken?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    title: "Meta WhatsApp Phone Number ID",
    description: "The WhatsApp Business phone number ID from Meta.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
    unique: true,
  })
  public metaWhatsAppPhoneNumberId?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    title: "Meta WhatsApp Business Account ID",
    description: "Business account ID associated with your WhatsApp setup.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
    unique: true,
  })
  public metaWhatsAppBusinessAccountId?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    title: "Meta WhatsApp App ID",
    description:
      "Facebook App ID used for the WhatsApp Business Platform integration.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
    unique: true,
  })
  public metaWhatsAppAppId?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.VeryLongText,
    encrypted: true,
    title: "Meta WhatsApp App Secret",
    description: "Facebook App Secret for the WhatsApp Business Platform.",
  })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: true,
  })
  public metaWhatsAppAppSecret?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.VeryLongText,
    encrypted: true,
    title: "Meta WhatsApp Webhook Verify Token",
    description:
      "Verify token configured in Meta to validate webhook subscriptions.",
  })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: true,
  })
  public metaWhatsAppWebhookVerifyToken?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.VeryLongText,
    encrypted: true,
    title: "Telegram Bot Token",
    description:
      "Bot token issued by @BotFather for sending Telegram messages.",
  })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: true,
  })
  public telegramBotToken?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    title: "Telegram Bot Username",
    description:
      "Username of your OneUptime Telegram bot (without the leading @). Used to build verification deep links.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
    unique: true,
  })
  public telegramBotUsername?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.VeryLongText,
    encrypted: true,
    title: "Telegram Webhook Secret Token",
    description:
      "Secret token passed to Telegram setWebhook. Telegram sends it back in the X-Telegram-Bot-Api-Secret-Token header.",
  })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: true,
  })
  public telegramWebhookSecretToken?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Boolean,
    title: "Poll Telegram for Messages",
    description:
      "When enabled, OneUptime fetches the bot's messages from Telegram over outbound HTTPS instead of waiting for Telegram to call its webhook. For servers Telegram cannot reach, such as one behind a VPN or firewall.",
    defaultValue: false,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: true,
    default: false,
  })
  public telegramPollForUpdates?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    allowedValues: Object.values(EmailServerType),
    title: "Email Server Type",
    description:
      "How the server sends its own email: through its Custom SMTP settings (an SMTP server, or Microsoft Graph), or through SendGrid, Amazon SES, Mailgun, Postmark or Resend with the settings named for it. Custom SMTP when not set.",
  })
  @Column({
    type: ColumnType.ShortText,
    nullable: true,
    unique: true,
  })
  public emailServerType?: EmailServerType = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.VeryLongText,
    encrypted: true,
    title: "Sendgrid API Key",
    description: "Sendgrid API Key",
  })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: true,
  })
  public sendgridApiKey?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Email,
    title: "Sendgrid From Email",
    description: "Sendgrid From Email",
  })
  @Column({
    type: ColumnType.Email,
    nullable: true,
    unique: true,
  })
  public sendgridFromEmail?: Email = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    title: "Sendgrid From Name",
    description: "Sendgrid From Name",
  })
  @Column({
    type: ColumnType.ShortText,
    nullable: true,
    unique: true,
  })
  public sendgridFromName?: string = undefined;

  /*
   * THE PROVIDERS THE SERVER CAN SEND ITS OWN EMAIL THROUGH BY THEIR HTTP
   * API (Email Server Type: Amazon SES, Mailgun, Postmark or Resend), each
   * with its own key and its own sender, as SendGrid's above: switching the
   * Email Server Type keeps each provider's settings as they were. Every
   * key is encrypted at rest.
   */

  /*
   * How the server signs in to Amazon SES: with the access key below, or
   * as the IAM role AWS gives the server itself (#7000), when no key is
   * stored at all. Never set, it signs in with the access key, as every
   * server did before there was a choice. Saving the IAM role clears the
   * access key (GlobalConfigService).
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    allowedValues: Object.values(AmazonSesAuthenticationType),
    title: "Amazon SES Authentication Type",
    description:
      "How the server signs in to Amazon SES: with an IAM user's access key, or as the IAM role AWS gives the server (IAM roles for service accounts or EKS Pod Identity, an ECS task role, an EC2 instance profile), with no key stored. Access Key when not set.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public amazonSesAuthenticationType?: AmazonSesAuthenticationType = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    title: "Amazon SES Access Key ID",
    description:
      "The access key ID of an IAM user or role allowed to send with Amazon SES (ses:SendEmail).",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public amazonSesAccessKeyId?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.VeryLongText,
    encrypted: true,
    title: "Amazon SES Secret Access Key",
    description:
      "The secret access key that goes with the Amazon SES access key ID. Encrypted at rest.",
  })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: true,
  })
  public amazonSesSecretAccessKey?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    title: "Amazon SES Region",
    description:
      "The AWS Region the sender identity is verified in, such as us-east-1.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public amazonSesRegion?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Email,
    title: "Amazon SES From Email",
    description:
      "The address emails sent through Amazon SES come from: a verified identity, or an address at a verified domain.",
  })
  @Column({
    type: ColumnType.Email,
    length: ColumnLength.Email,
    nullable: true,
    transformer: Email.getDatabaseTransformer(),
  })
  public amazonSesFromEmail?: Email = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    title: "Amazon SES From Name",
    description: "The name emails sent through Amazon SES come from.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public amazonSesFromName?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.VeryLongText,
    encrypted: true,
    title: "Mailgun API Key",
    description:
      "A Mailgun API key, or a sending API key for the domain. Encrypted at rest.",
  })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: true,
  })
  public mailgunApiKey?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    title: "Mailgun Domain",
    description:
      "The Mailgun sending domain mail goes out from, such as mg.example.com.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public mailgunDomain?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    allowedValues: Object.values(MailgunRegion),
    title: "Mailgun Region",
    description:
      "The region the Mailgun domain was created in: US or EU. US when not set.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public mailgunRegion?: MailgunRegion = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Email,
    title: "Mailgun From Email",
    description:
      "The address emails sent through Mailgun come from, at the Mailgun domain.",
  })
  @Column({
    type: ColumnType.Email,
    length: ColumnLength.Email,
    nullable: true,
    transformer: Email.getDatabaseTransformer(),
  })
  public mailgunFromEmail?: Email = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    title: "Mailgun From Name",
    description: "The name emails sent through Mailgun come from.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public mailgunFromName?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.VeryLongText,
    encrypted: true,
    title: "Postmark Server API Token",
    description:
      "The API token of the Postmark server that sends, from its API Tokens tab. Encrypted at rest.",
  })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: true,
  })
  public postmarkServerToken?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Email,
    title: "Postmark From Email",
    description:
      "The address emails sent through Postmark come from: a confirmed sender signature, or an address at a verified domain.",
  })
  @Column({
    type: ColumnType.Email,
    length: ColumnLength.Email,
    nullable: true,
    transformer: Email.getDatabaseTransformer(),
  })
  public postmarkFromEmail?: Email = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    title: "Postmark From Name",
    description: "The name emails sent through Postmark come from.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public postmarkFromName?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.VeryLongText,
    encrypted: true,
    title: "Resend API Key",
    description: "A Resend API key with sending access. Encrypted at rest.",
  })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: true,
  })
  public resendApiKey?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Email,
    title: "Resend From Email",
    description:
      "The address emails sent through Resend come from, at a domain verified in Resend.",
  })
  @Column({
    type: ColumnType.Email,
    length: ColumnLength.Email,
    nullable: true,
    transformer: Email.getDatabaseTransformer(),
  })
  public resendFromEmail?: Email = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    title: "Resend From Name",
    description: "The name emails sent through Resend come from.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public resendFromName?: string = undefined;

  /*
   * WHAT THE MAIL SERVICE'S EVENTS ARE SIGNED WITH (#12950): bounces, spam
   * complaints and deliveries, posted to /notification/email/events/<mail
   * service> (EmailEvents). An event that is not signed with what is saved
   * here is refused, and a mail service with nothing saved has its events
   * refused. Each secret is encrypted at rest; SendGrid's verification key
   * is a public key, and an SNS topic's ARN names a topic.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.VeryLongText,
    title: "SendGrid Event Webhook Verification Key",
    description:
      "The public key SendGrid signs its Event Webhook's events with, from its Mail Settings.",
  })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: true,
  })
  public sendgridEventWebhookVerificationKey?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.VeryLongText,
    encrypted: true,
    title: "Mailgun Webhook Signing Key",
    description:
      "The HTTP webhook signing key Mailgun signs its events with. Encrypted at rest.",
  })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: true,
  })
  public mailgunWebhookSigningKey?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    title: "Postmark Webhook Username",
    description:
      "The username of the basic auth Postmark sends with its webhooks' events.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public postmarkWebhookUsername?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.VeryLongText,
    encrypted: true,
    title: "Postmark Webhook Password",
    description:
      "The password of the basic auth Postmark sends with its webhooks' events. Encrypted at rest.",
  })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: true,
  })
  public postmarkWebhookPassword?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.VeryLongText,
    encrypted: true,
    title: "Resend Webhook Signing Secret",
    description:
      'The signing secret of the Resend webhook, starting with "whsec_". Encrypted at rest.',
  })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: true,
  })
  public resendWebhookSigningSecret?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.VeryLongText,
    title: "Amazon SNS Topic ARNs",
    description:
      "The Amazon SNS topics Amazon SES sends bounces, complaints and deliveries to, one a line.",
  })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: true,
  })
  public amazonSesEventTopicArns?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Boolean,
    title: "Is Master API Key Enabled",
    description: "Is Master API Key Enabled?",
    defaultValue: false,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: true,
    unique: true,
    default: false,
  })
  public isMasterApiKeyEnabled?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  /*
   * The master API key, hashed (#7901): the SHA-256 of the key with the
   * server's ENCRYPTION_SECRET (Common/Server/Utils/MasterApiKey), as the
   * server's other minted tokens are kept. Not encrypted as the
   * credentials above are: a request names the key, and it is matched by
   * hash (ProjectAuthorization.isMasterApiKey), which no ciphertext could
   * be. So the key itself is shown once, when it is made
   * (GlobalConfigService.createMasterApiKey), and never again. Neither it
   * nor its hash is read or written through the API: the generic API
   * drops the column (ROOT_ONLY_MASTER_API_KEY_COLUMNS).
   *
   * A value stored before it was hashed is a uuid, until the
   * HashMasterApiKey data migration hashes it; the lookup takes that too.
   */
  @TableColumn({
    type: TableColumnType.HashedString,
    computed: true,
    title: "Master API Key",
    description:
      "SHA-256 of the API key that has root access to every project on this server.",
    hideColumnInDocumentation: true,
  })
  @Column({
    type: ColumnType.HashedString,
    length: ColumnLength.HashedString,
    nullable: true,
    unique: true,
    transformer: HashedString.getDatabaseTransformer(),
  })
  public masterApiKey?: HashedString = undefined;

  /*
   * WHICH MASTER API KEY IS SET (#8903). The key is stored as its hash and
   * shown once, so Admin Dashboard > Settings > API Key says, in its place,
   * when the key was made, by whom and how it ends: "A key is set, made by
   * Ada Lovelace on 16 Nov 2026 · ends in 2b34". A master admin matches the
   * key they hold against it, and sees whether someone reset it since.
   *
   * Written with the key's hash by GlobalConfigService.createMasterApiKey.
   * A key hashed by the HashMasterApiKey data migration has its hint, but
   * no time or person: nobody recorded them when it was made. Read by
   * OneUptime alone, as the key is (ROOT_ONLY_MASTER_API_KEY_COLUMNS), and
   * answered by GET /global-config/master-api-key.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Date,
    computed: true,
    title: "Master API Key Created At",
    description: "When the master API key was made.",
    hideColumnInDocumentation: true,
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public masterApiKeyCreatedAt?: Date = undefined;

  /*
   * The master admin who made the key (Create Key, Reset Key): a user's id,
   * read by OneUptime alone. No relation: the settings row outlives any one
   * admin, and a key whose maker was deleted is said to be made, not by
   * whom.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    computed: true,
    title: "Master API Key Created By User ID",
    description: "The master admin who made the master API key.",
    hideColumnInDocumentation: true,
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public masterApiKeyCreatedByUserId?: ObjectID = undefined;

  /*
   * The key's last four characters (Utils/APIKey/HashedApiKey.getHint),
   * written with its hash. Never enough to use the key.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    computed: true,
    title: "Master API Key Hint",
    description:
      "The master API key's last four characters, to match it against the key you hold. Never enough to use the key.",
    hideColumnInDocumentation: true,
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public masterApiKeyHint?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Email,
    title: "Admin Notification Email",
    description:
      "Where OneUptime emails about this server, such as a probe that goes offline, a new version, or an outage notification about anything but email.",
  })
  @Column({
    type: ColumnType.Email,
    length: ColumnLength.Email,
    nullable: true,
    unique: true,
    transformer: Email.getDatabaseTransformer(),
  })
  public adminNotificationEmail?: Email = undefined;

  /*
   * Where OneUptime texts the master admins when something on the server
   * stops working - each subject of Types/ServerSending/ServerAlerts: its
   * email, its other channels, its probes, its background work, its
   * datastores, its backups, what OneUptime Health finds to fix - and when
   * it works again (#6879, #12804). Null: no SMS. A master admin's choice,
   * on Settings > Emails.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Phone,
    title: "Server Alert Phone Number",
    description:
      "Where OneUptime texts master admins when something on this server stops working, such as its email, probes or backups, and when it works again.",
  })
  @Column({
    type: ColumnType.Phone,
    length: ColumnLength.Phone,
    nullable: true,
    transformer: Phone.getDatabaseTransformer(),
  })
  public serverAlertPhoneNumber?: Phone = undefined;

  /*
   * Whether those alerts go to the master admins' own devices as push
   * notifications. Null, as on every server until a master admin chooses:
   * yes on a self-hosted server, no on OneUptime Cloud
   * (isServerAlertPushOnByDefault).
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Boolean,
    title: "Server Alerts by Push",
    description:
      "Whether master admins get a push on their own devices when something on this server stops working, such as its email, probes or backups.",
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: true,
  })
  public isServerAlertPushOn?: boolean = undefined;

  /*
   * What the server-alerts job last told the master admins, and when
   * (Types/ServerSending/ServerAlerts): written by that job only, as
   * OneUptime (ROOT_ONLY_SERVER_ALERT_COLUMNS), and only when it changes.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.JSON,
    title: "Server Alert State",
    description:
      "What OneUptime last told master admins about each thing on this server that can stop working, and when.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public serverAlertState?: JSONObject = undefined;

  /*
   * Where those alerts go beside the master admins (#12789, Types/
   * ServerSending/ServerAlertDestinations): webhooks, Slack, Microsoft
   * Teams, PagerDuty, Opsgenie and OneUptime projects, with the secrets
   * and keys each is sent with. Stored encrypted as a whole, as every
   * credential column of this row is, and written only by the routes that
   * check each (ROOT_ONLY_SERVER_ALERT_DESTINATION_COLUMNS).
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.VeryLongText,
    encrypted: true,
    title: "Server Alert Destinations",
    description:
      "Where OneUptime sends its alerts about this server beside the master admins: webhooks, Slack, Microsoft Teams, PagerDuty, Opsgenie and OneUptime projects.",
  })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: true,
  })
  public serverAlertDestinations?: string = undefined;

  /*
   * Whether the master admins and the Admin Notification Email are emailed
   * the week of OneUptime Health on Monday mornings (#12801, Workers'
   * InstanceHealth:WeeklyHealthDigest). Null, as on every server until a
   * master admin chooses: yes on a self-hosted server, no on OneUptime
   * Cloud (isWeeklyHealthDigestOnByDefault).
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Boolean,
    title: "Weekly Health Digest",
    description:
      "Whether master admins and the Admin Notification Email are emailed the week of OneUptime Health on Monday mornings, when there is something to say.",
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: true,
  })
  public isWeeklyHealthDigestOn?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    title: "Enterprise Company Name",
    description:
      "Company name associated with the validated enterprise license.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
    unique: true,
  })
  public enterpriseCompanyName?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.VeryLongText,
    encrypted: true,
    title: "Enterprise License Key",
    description: "Enterprise license key stored after successful validation.",
  })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: true,
  })
  public enterpriseLicenseKey?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Date,
    title: "Enterprise License Expires At",
    description: "Expiration date of the validated enterprise license.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
    unique: true,
  })
  public enterpriseLicenseExpiresAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.VeryLongText,
    encrypted: true,
    title: "Enterprise License Token",
    description: "Signed JWT returned from license validation.",
  })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: true,
  })
  public enterpriseLicenseToken?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Boolean,
    title: "Enterprise License Is Evaluation",
    description:
      "True when the validated enterprise license is an evaluation/testing license. Drives the evaluation notice shown in the edition modal.",
    defaultValue: false,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: true,
    default: false,
  })
  public enterpriseLicenseIsEvaluation?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    title: "Enterprise License User Limit",
    description:
      "Maximum number of users permitted under the validated enterprise license.",
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
  })
  public enterpriseLicenseUserLimit?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    title: "Enterprise License Current User Count",
    description:
      "User count last reported to OneUptime for the validated enterprise license.",
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
  })
  public enterpriseLicenseCurrentUserCount?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Date,
    title: "Enterprise License User Count Updated At",
    description:
      "Timestamp of the most recent user count report sent to OneUptime for the validated enterprise license.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public enterpriseLicenseUserCountUpdatedAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.JSON,
    title: "Enterprise License Instances",
    description:
      "Instances (staging, production, etc.) that share the validated enterprise license, as last reported by OneUptime. Users are counted uniquely across all of them.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public enterpriseLicenseInstances?: Array<EnterpriseLicenseInstanceSummary> =
    undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Email,
    title: "Enterprise License Notification Email",
    description:
      "OneUptime email address CC'd on enterprise license notifications sent to customers (expiry reminders, seat-limit breaches). Only used on the hosted oneuptime.com (billing enabled).",
  })
  @Column({
    type: ColumnType.Email,
    length: ColumnLength.Email,
    nullable: true,
    transformer: Email.getDatabaseTransformer(),
  })
  public enterpriseLicenseNotificationEmail?: Email = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    title: "Enterprise License Expiry Reminder Days",
    description:
      "How many days before an enterprise license expires that expiry reminder emails start going out to the customer's master admins. Defaults to 45. Only used on the hosted oneuptime.com (billing enabled).",
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
  })
  public enterpriseLicenseExpiryReminderDays?: number = undefined;

  /*
   * Set once, by the enterprise module, the first time this installation boots
   * the Enterprise Edition. An Enterprise install with no license at all gets
   * a 14-day evaluation trial counted from here (also the transition for
   * installs that ran the Enterprise Edition on the IS_ENTERPRISE_EDITION
   * variable alone). Written only by the server itself (isRoot).
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Date,
    title: "Enterprise Edition First Seen At",
    description:
      "When this installation first booted the OneUptime Enterprise Edition. An unlicensed Enterprise installation gets a 14-day trial counted from this moment.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public enterpriseEditionFirstSeenAt?: Date = undefined;

  /*
   * How a self-hosted Enterprise installation bought on a cloud marketplace
   * bills its users there, by the user-hour: the hourly reports the
   * marketplace has not taken yet, the last one it took, and when it last
   * confirmed (or refused) the subscription. An accepted report is what
   * licenses such an installation without a license key, so this is a
   * license column (GlobalConfigService.ROOT_ONLY_LICENSE_COLUMNS), written
   * only by the Enterprise Edition's usage job (isRoot). The shape is
   * Types/EnterpriseLicense/EnterpriseMarketplaceBilling.ts.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.JSON,
    title: "Enterprise Marketplace Billing",
    description:
      "How this self-hosted Enterprise installation bills its users through the cloud marketplace it was bought on: the hourly reports not taken yet, the last one taken, and when the marketplace last confirmed or refused the subscription.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public enterpriseMarketplaceBilling?: JSONObject = undefined;

  /*
   * The installation's own branding: the name it goes by and its logos, in
   * place of OneUptime's (Types/Branding/ProductBranding.ts). Written and read
   * only by OneUptime itself - the enterprise module, which decides whether
   * they apply - never through the generic API (GlobalConfigService,
   * ROOT_ONLY_BRANDING_COLUMNS). Null keeps OneUptime's own. Each image is a
   * data: URL, checked before it is stored, and served from its own route,
   * so no File row and no file id is involved.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    title: "Branding Product Name",
    description: "The name this installation goes by.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public brandingProductName?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.LongText,
    title: "Branding Website URL",
    description: "Where a 'Powered by' line links to.",
  })
  @Column({
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
    nullable: true,
  })
  public brandingWebsiteUrl?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.VeryLongText,
    title: "Branding Logo",
    description: "The logo for light backgrounds, as a data: URL.",
  })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: true,
  })
  public brandingLogo?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.VeryLongText,
    title: "Branding Dark Logo",
    description: "The logo for dark backgrounds, as a data: URL.",
  })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: true,
  })
  public brandingDarkLogo?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.VeryLongText,
    title: "Branding Favicon",
    description: "The browser tab icon, as a data: URL.",
  })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: true,
  })
  public brandingFavicon?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Date,
    title: "Branding Updated At",
    description:
      "When the branding last changed. Part of every branding image's address, so browsers and mail clients fetch a changed image again.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public brandingUpdatedAt?: Date = undefined;

  /*
   * The four latestRelease* columns cache the daily GitHub release check
   * (Workers/Jobs/InstanceUpdate/CheckForNewVersion). They are a cache, not
   * configuration: an air-gapped installation simply leaves them null and no
   * update prompt is ever shown.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    title: "Latest Release Version",
    description:
      "Latest OneUptime version published on GitHub, for example 11.6.0, as of the last update check. Null until the first successful check.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public latestReleaseVersion?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Date,
    title: "Latest Release Published At",
    description: "When the latest OneUptime version was published on GitHub.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public latestReleasePublishedAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Date,
    title: "Latest Release Checked At",
    description:
      "When this installation last successfully checked GitHub for a newer OneUptime release.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public latestReleaseCheckedAt?: Date = undefined;

  /*
   * The release channel latestReleaseVersion is the newest release of
   * (#12895, Types/UpdateCheck/ReleaseChannel.ts): "stable" on an
   * installation that follows the stable channel (UPDATE_CHANNEL), else
   * "release". A version read for the other channel - the channel changed
   * since - is no answer, and the check reads it again. Null, as for a
   * version read before there were channels, is the release channel.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    title: "Latest Release Channel",
    description:
      "The release channel the latest release version is the newest release of: release or stable. Null for the release channel.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public latestReleaseChannel?: string = undefined;

  /*
   * The releases above the version this installation ran when the update
   * check last read them, with the breaking changes each one's notes list
   * (#12885, Types/UpdateCheck/NewerReleases.ts): a cache, like the
   * latestRelease* columns, written only by the worker
   * (GlobalConfigService.ROOT_ONLY_UPDATE_CHECK_COLUMNS). What lies between
   * the version that runs and the latest is worked out when it is read, so
   * an upgrade shortens the list at once.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.JSON,
    title: "Newer Releases",
    description:
      "The OneUptime releases newer than the version this installation ran at the last update check, as GitHub listed them: each one's version, when it came out and the breaking changes its release notes list.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public newerReleases?: JSONObject = undefined;

  /*
   * The newest version whose migrations completed here (#12864), written by
   * OneUptime itself once the data migrations are done; an older version
   * finishing them later leaves it. The migrate Job refuses an upgrade that
   * skips a major version from it (Server/Utils/Database/MigratedVersion.ts).
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    title: "Last Migrated Version",
    description:
      "The newest OneUptime version whose database migrations completed on this installation, for example 18.3.0. An upgrade that skips a major version from it is refused. Null until a version that records it has migrated.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public lastMigratedVersion?: string = undefined;

  /*
   * The security advisories OneUptime published on GitHub, as of the last
   * update check that read them (Types/UpdateCheck/SecurityAdvisory.ts):
   * a cache, like the latestRelease* columns, written only by the worker
   * (GlobalConfigService.ROOT_ONLY_UPDATE_CHECK_COLUMNS). Whether one
   * affects this installation is worked out when it is read, against the
   * version that runs then, so an upgrade clears the notice at once.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.JSON,
    title: "Security Advisories",
    description:
      "The security advisories OneUptime published on GitHub, as of the last update check: each one's identifier, summary, severity and the versions it affects and that fix it.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public securityAdvisories?: Array<JSONObject> = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Date,
    title: "Security Advisories Checked At",
    description:
      "When this installation last read OneUptime's published security advisories from GitHub.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public securityAdvisoriesCheckedAt?: Date = undefined;

  /*
   * The advisories this installation's owners were emailed about, as each
   * one's GHSA id and when (ISO). Each advisory is emailed once: the daily
   * check that finds it again sends nothing.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.JSON,
    title: "Security Advisories Emailed",
    description:
      "The security advisories this installation's master admins were emailed about, and when. Each advisory is emailed once.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public securityAdvisoriesEmailed?: JSONObject = undefined;

  /*
   * When the update check last asked GitHub, answered or not. A check that
   * asked within the last hour does not ask again, so a worker that restarts
   * in a loop, or GitHub's rate limit, never turns into a stream of requests.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Date,
    title: "Update Check Last Attempted At",
    description:
      "When this installation last asked GitHub for the latest OneUptime release and its security advisories, whether or not GitHub answered.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public updateCheckLastAttemptAt?: Date = undefined;

  // Why that attempt failed (Types/UpdateCheck/UpdateCheckFailure.ts); null when it did not.
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    title: "Update Check Last Failure",
    description:
      "Why the last update check could not read GitHub: rate-limited, unreachable, timed-out, http-error or malformed-response. Empty when it could.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public updateCheckLastFailure?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    title: "Monitor Log Retention Days",
    description:
      "Number of days to retain monitor logs. Monitor logs older than this will be automatically deleted. Default is 1 day.",
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
    unique: true,
  })
  public monitorLogRetentionInDays?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    title: "Monitor Metric Retention Days",
    description:
      "Number of days to retain monitor metrics, the oneuptime.slo.* metrics SLO evaluations post and the oneuptime.rum.session.replay.budget.* metrics the session replay budget sweep posts. Metrics older than this will be automatically deleted. Default is 30 days.",
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
    unique: true,
  })
  public monitorMetricRetentionInDays?: number = undefined;

  /*
   * How long the daily telemetry usage rows (TelemetryUsageBilling) are kept,
   * with billing on or off. Empty is 120 days; whatever is saved is held to
   * 30 days and more, up to three years (getTelemetryUsageRetentionInDays in
   * Common/Types/Telemetry/TelemetryUsage), so a day still inside metering's
   * one-week catch-up is never deleted and counted again.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    title: "Telemetry Usage Retention Days",
    description:
      "Number of days to keep the daily telemetry usage of every project (Project Settings > Telemetry & APM > Usage). Usage older than this is deleted. From 30 to 1095; default is 120 days.",
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
  })
  public telemetryUsageRetentionInDays?: number = undefined;

  /*
   * The server's limits on how long projects keep resolved incidents and
   * alerts (issue #6941, Admin Dashboard > Settings > Data Retention; Types/
   * Retention/ResolvedRecordRetention): the longest any project keeps one -
   * a project set to Never, or to longer, is held to it - and where a new
   * project starts. Each one of the project choices (30, 60, 90, 180, 365,
   * 730 or 1095 days), or empty: no maximum, and new projects at Never,
   * where every server starts. Written only by master admins, checked by
   * GlobalConfigService.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    title: "Maximum Incident Retention Days",
    description:
      "The longest any project keeps a resolved incident: 30, 60, 90, 180, 365, 730 or 1095 days. A project set to Never, or to a longer length, deletes resolved incidents after this. Empty (the default) is no maximum.",
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
  })
  public maxIncidentRetentionInDays?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    title: "Maximum Alert Retention Days",
    description:
      "The longest any project keeps a resolved alert: 30, 60, 90, 180, 365, 730 or 1095 days. A project set to Never, or to a longer length, deletes resolved alerts after this. Empty (the default) is no maximum.",
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
  })
  public maxAlertRetentionInDays?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    title: "Default Incident Retention Days",
    description:
      "How long a new project keeps a resolved incident until its owners change it: 30, 60, 90, 180, 365, 730 or 1095 days. Empty (the default) is Never. Projects that exist keep their own setting.",
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
  })
  public defaultIncidentRetentionInDays?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    title: "Default Alert Retention Days",
    description:
      "How long a new project keeps a resolved alert until its owners change it: 30, 60, 90, 180, 365, 730 or 1095 days. Empty (the default) is Never. Projects that exist keep their own setting.",
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
  })
  public defaultAlertRetentionInDays?: number = undefined;

  /*
   * The server's limits on how long projects keep telemetry data (issue
   * #11838, Admin Dashboard > Settings > Data Retention; Types/Telemetry/
   * TelemetryRetentionLimits): the longest any project may keep logs, traces,
   * metrics, profiles and security events (capped at ingest even for projects
   * already set higher, unless the instance admin gave a project its own
   * Project.maxTelemetryRetentionInDays exception), and where a new project
   * starts (otherwise 15 days). Empty is no maximum, and 15 days for new
   * projects. Written only by master admins, checked by GlobalConfigService.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    title: "Maximum Telemetry Retention (Days)",
    description:
      "The longest any project may keep telemetry (logs, traces, metrics, profiles and security events), in days, from 1 to 3,650. Projects set higher are held to this on ingest unless given a per-project exception. Empty (the default) is no maximum.",
    example: 30,
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
  })
  public maxTelemetryRetentionInDays?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    title: "Default Telemetry Retention (Days)",
    description:
      "How many days new projects start keeping telemetry for, from 1 to 3,650. Cannot exceed the maximum telemetry retention. Empty (the default) is 15 days. Existing projects keep their own setting.",
    example: 15,
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
  })
  public defaultTelemetryRetentionInDays?: number = undefined;

  /*
   * How long a self-hosted server keeps its notification logs and its run
   * logs (issue #12202, Admin Dashboard > Settings > Data Retention; Types/
   * Retention/LogRetention): one of each kind's choices, or empty to keep
   * every log of the kind. A server starts at 30 and 90 days, an upgraded one
   * too (the columns' defaults). The daily purge by age deletes the older ones
   * where billing is off (OlderRowsPurge, ServerLogRetention). Written only by
   * master admins, checked by GlobalConfigService.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    title: "Notification Log Retention (Days)",
    description:
      "How long this self-hosted server keeps every email, SMS, call, push notification, WhatsApp, Telegram, webhook and workspace message log: 7, 14, 30, 60, 90, 180 or 365 days. Empty keeps every one. Default is 30 days.",
    example: 30,
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
    default: 30,
  })
  public notificationLogRetentionInDays?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    title: "Run Log Retention (Days)",
    description:
      "How long this self-hosted server keeps workflow runs, on-call policy runs and the pages they sent, data pipeline runs and AI Logs: 90, 180, 365, 730 or 1095 days. Empty keeps every one. Default is 90 days.",
    example: 90,
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
    default: 90,
  })
  public runLogRetentionInDays?: number = undefined;

  /*
   * How long a self-hosted server keeps OneUptime AI's history (issue
   * #12205, Admin Dashboard > Settings > Data Retention; Types/Retention/
   * LogRetention): its Code tasks, investigations and chats, with every step
   * AI took. One of the choices, or empty to keep all of it. A server starts
   * at 90 days, an upgraded one too (the column's default). The daily purge
   * by age deletes the older history where billing is off (OlderRowsPurge,
   * ServerLogRetention). Written only by master admins, checked by
   * GlobalConfigService.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    title: "AI History Retention (Days)",
    description:
      "How long this self-hosted server keeps OneUptime AI's Code tasks, investigations and chats, with every step AI took: 30, 90, 180, 365, 730 or 1095 days. A task or a chat that is still going, and a task whose pull request is open, stays. Empty keeps every one. Default is 90 days.",
    example: 90,
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
    default: 90,
  })
  public aiHistoryRetentionInDays?: number = undefined;

  /*
   * How long a self-hosted server's incidents, alerts and monitor status
   * changes keep their check in full (issue #12203, Admin Dashboard >
   * Settings > Data Retention; Types/Retention/StoredCheckRetention): one of
   * the choices, or empty to keep every check in full. A server starts at 90
   * days, an upgraded one too (the column's default). After it, a check keeps
   * only its summary (AgedStoredChecks), where billing is off. Written only by
   * master admins, checked by GlobalConfigService.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    title: "Full Check Retention (Days)",
    description:
      "How long this self-hosted server's incidents, alerts and monitor status changes keep the check behind them in full: 30, 90, 180, 365 or 730 days. Then each keeps the check's summary only. Empty keeps every check in full. Default is 90 days.",
    example: 90,
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
    default: 90,
  })
  public fullCheckRetentionInDays?: number = undefined;

  /*
   * How long every monitor's status changes and feed are kept (issue
   * #12211, Admin Dashboard > Settings > Data Retention; Types/Retention/
   * MonitorStatusHistoryRetention): one of the choices, or empty to keep
   * all of them, where every server starts and stays until its master admin
   * picks one. Uptime, status pages and SLOs are worked out from these rows,
   * so the shortest choice is longer than any SLO looks back. The daily
   * purge by age (OlderRowsPurge) applies it on every installation,
   * OneUptime Cloud included. Written only by master admins, checked by
   * GlobalConfigService.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    title: "Monitor Status History Retention (Days)",
    description:
      "How long every monitor's status changes and feed are kept: 400, 730, 1095 or 1825 days. A monitor's current status and its changes of the last 90 days always stay. Empty (the default) keeps every one.",
    example: 730,
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
  })
  public monitorStatusHistoryRetentionInDays?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  /*
   * On by default, as every other capacity check is (#12783): a server says
   * it is running out of room unasked. Turned off, ClickHouse's disk sends
   * no email and no Master Admin Alert.
   */
  @TableColumn({
    type: TableColumnType.Boolean,
    title: "ClickHouse Capacity Notifications",
    description:
      "Notify master administrators when ClickHouse capacity rises above the configured threshold.",
    defaultValue: true,
    isDefaultValueColumn: true,
    required: true,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    default: true,
  })
  public clickhouseCapacityNotificationEnabled?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    title: "ClickHouse Capacity Notification Threshold (%)",
    description:
      "Notify master administrators when ClickHouse capacity rises above this percentage.",
    defaultValue: 80,
    isDefaultValueColumn: true,
    required: true,
  })
  @Column({
    type: ColumnType.Number,
    nullable: false,
    default: 80,
  })
  public clickhouseCapacityNotificationThresholdPercent?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Boolean,
    title: "ClickHouse Data Pruning",
    description:
      "Automatically prune ClickHouse data when capacity rises above the configured threshold.",
    defaultValue: false,
    isDefaultValueColumn: true,
    required: true,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    default: false,
  })
  public clickhouseDataPruningEnabled?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    title: "ClickHouse Data Pruning Threshold (%)",
    description:
      "Start pruning ClickHouse data when capacity rises above this percentage.",
    defaultValue: 90,
    isDefaultValueColumn: true,
    required: true,
  })
  @Column({
    type: ColumnType.Number,
    nullable: false,
    default: 90,
  })
  public clickhouseDataPruningThresholdPercent?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    title: "ClickHouse Data Pruning Target (%)",
    description:
      "Continue pruning ClickHouse data until capacity reaches this percentage.",
    defaultValue: 80,
    isDefaultValueColumn: true,
    required: true,
  })
  @Column({
    type: ColumnType.Number,
    nullable: false,
    default: 80,
  })
  public clickhouseDataPruningTargetPercent?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Boolean,
    title: "Valkey Memory Notifications",
    description:
      "Notify master administrators when Valkey memory usage rises above the configured threshold.",
    defaultValue: false,
    isDefaultValueColumn: true,
    required: true,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    default: false,
  })
  public redisMemoryNotificationEnabled?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    title: "Valkey Memory Notification Threshold (%)",
    description:
      "Notify master administrators when Valkey memory usage rises above this percentage of maxmemory.",
    defaultValue: 80,
    isDefaultValueColumn: true,
    required: true,
  })
  @Column({
    type: ColumnType.Number,
    nullable: false,
    default: 80,
  })
  public redisMemoryNotificationThresholdPercent?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Boolean,
    title: "Valkey Connection Saturation Notifications",
    description:
      "Notify master administrators when Valkey client connections approach the maxclients limit or connections are being rejected.",
    defaultValue: false,
    isDefaultValueColumn: true,
    required: true,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    default: false,
  })
  public redisConnectionNotificationEnabled?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    title: "Valkey Connection Notification Threshold (%)",
    description:
      "Notify master administrators when connected Valkey clients rise above this percentage of maxclients.",
    defaultValue: 80,
    isDefaultValueColumn: true,
    required: true,
  })
  @Column({
    type: ColumnType.Number,
    nullable: false,
    default: 80,
  })
  public redisConnectionNotificationThresholdPercent?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Boolean,
    title: "Valkey Key Eviction Notifications",
    description:
      "Notify master administrators when Valkey evicts keys because it reached its memory limit.",
    defaultValue: false,
    isDefaultValueColumn: true,
    required: true,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    default: false,
  })
  public redisKeyEvictionNotificationEnabled?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Boolean,
    title: "Valkey Persistence Failure Notifications",
    description:
      "Notify master administrators when a Valkey RDB snapshot or AOF write fails.",
    defaultValue: false,
    isDefaultValueColumn: true,
    required: true,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    default: false,
  })
  public redisPersistenceFailureNotificationEnabled?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Boolean,
    title: "Postgres Storage Notifications",
    description:
      "Notify master administrators when the Postgres database size rises above the configured share of its storage limit.",
    defaultValue: false,
    isDefaultValueColumn: true,
    required: true,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    default: false,
  })
  public postgresStorageNotificationEnabled?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    title: "Postgres Storage Limit (GB)",
    description:
      "Size of the volume backing Postgres, in gigabytes. Postgres cannot report filesystem free space over SQL, so this is supplied by the administrator.",
    required: false,
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
  })
  public postgresStorageLimitInGb?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    title: "Postgres Storage Notification Threshold (%)",
    description:
      "Notify master administrators when the Postgres database size rises above this percentage of the configured storage limit.",
    defaultValue: 80,
    isDefaultValueColumn: true,
    required: true,
  })
  @Column({
    type: ColumnType.Number,
    nullable: false,
    default: 80,
  })
  public postgresStorageNotificationThresholdPercent?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Boolean,
    title: "Postgres Connection Saturation Notifications",
    description:
      "Notify master administrators when Postgres client backends approach the max_connections limit.",
    defaultValue: false,
    isDefaultValueColumn: true,
    required: true,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    default: false,
  })
  public postgresConnectionNotificationEnabled?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    title: "Postgres Connection Notification Threshold (%)",
    description:
      "Notify master administrators when Postgres client backends rise above this percentage of max_connections.",
    defaultValue: 80,
    isDefaultValueColumn: true,
    required: true,
  })
  @Column({
    type: ColumnType.Number,
    nullable: false,
    default: 80,
  })
  public postgresConnectionNotificationThresholdPercent?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Boolean,
    title: "Postgres Transaction ID Wraparound Notifications",
    description:
      "Notify master administrators when Postgres transaction-ID age approaches the wraparound ceiling at which Postgres refuses writes.",
    defaultValue: false,
    isDefaultValueColumn: true,
    required: true,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    default: false,
  })
  public postgresWraparoundNotificationEnabled?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    title: "Postgres Wraparound Notification Threshold (%)",
    description:
      "Notify master administrators when transaction-ID age rises above this percentage of the wraparound ceiling.",
    defaultValue: 50,
    isDefaultValueColumn: true,
    required: true,
  })
  @Column({
    type: ColumnType.Number,
    nullable: false,
    default: 50,
  })
  public postgresWraparoundNotificationThresholdPercent?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Boolean,
    title: "Postgres Replication Slot Notifications",
    description:
      "Notify master administrators when a Postgres replication slot retains too much WAL or has lost its WAL segments.",
    defaultValue: false,
    isDefaultValueColumn: true,
    required: true,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    default: false,
  })
  public postgresReplicationSlotNotificationEnabled?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    title: "Postgres Retained WAL Limit (GB)",
    description:
      "Notify master administrators when a single replication slot retains more than this many gigabytes of WAL.",
    defaultValue: 10,
    isDefaultValueColumn: true,
    required: true,
  })
  @Column({
    type: ColumnType.Number,
    nullable: false,
    default: 10,
  })
  public postgresRetainedWalLimitInGb?: number = undefined;

  /*
   * Telemetry ingestion budgets: the default every project gets, across all
   * signals combined (total) and per signal (TelemetryIngestionBudget). A
   * project's own budget, set by the master admin on the project, wins over
   * these; project admins can split a daily total by signal on their Usage
   * page, and ingestion key, team and label budgets subdivide it further.
   * Empty is no limit, which is how every installation starts. Read by the
   * ingest path through TelemetryIngestionBudgetSettings' one-minute cache.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Default Total Daily Budget (GB)",
    description:
      "The most telemetry across all signals combined each project may send in a budget day, in GB, counted decompressed as it arrives. A project's own total budget, set on its page, wins over this. Leave empty for no limit.",
    example: 50,
  })
  @Column({
    type: ColumnType.Decimal,
    nullable: true,
    transformer: getDecimalDatabaseTransformer(),
  })
  public totalDailyIngestionBudgetInGB?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Default Total Rate Limit (MB per second)",
    description:
      "The fastest each project may send telemetry across all signals combined, in MB per second. Faster requests are answered 429 with Retry-After, so senders retry them. A project's own limit wins over this. Leave empty for no limit.",
    example: 20,
  })
  @Column({
    type: ColumnType.Decimal,
    nullable: true,
    transformer: getDecimalDatabaseTransformer(),
  })
  public totalIngestionRateLimitInMBPerSecond?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Default Logs Daily Budget (GB)",
    description:
      "The most logs each project may send in a budget day, in GB, counted decompressed as they arrive. A project's own budget, set on its page, wins over this. Leave empty for no limit.",
    example: 50,
  })
  @Column({
    type: ColumnType.Decimal,
    nullable: true,
    transformer: getDecimalDatabaseTransformer(),
  })
  public logsDailyIngestionBudgetInGB?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Default Traces Daily Budget (GB)",
    description:
      "The most traces each project may send in a budget day, in GB, counted decompressed as they arrive. A project's own budget, set on its page, wins over this. Leave empty for no limit.",
    example: 50,
  })
  @Column({
    type: ColumnType.Decimal,
    nullable: true,
    transformer: getDecimalDatabaseTransformer(),
  })
  public tracesDailyIngestionBudgetInGB?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Default Metrics Daily Budget (GB)",
    description:
      "The most metrics each project may send in a budget day, in GB, counted decompressed as they arrive. A project's own budget, set on its page, wins over this. Leave empty for no limit.",
    example: 50,
  })
  @Column({
    type: ColumnType.Decimal,
    nullable: true,
    transformer: getDecimalDatabaseTransformer(),
  })
  public metricsDailyIngestionBudgetInGB?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Default Profiles Daily Budget (GB)",
    description:
      "The most profiles each project may send in a budget day, in GB, counted decompressed as they arrive. A project's own budget, set on its page, wins over this. Leave empty for no limit.",
    example: 50,
  })
  @Column({
    type: ColumnType.Decimal,
    nullable: true,
    transformer: getDecimalDatabaseTransformer(),
  })
  public profilesDailyIngestionBudgetInGB?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Default Security Events Daily Budget (GB)",
    description:
      "The most security events each project may send in a budget day, in GB, counted decompressed as they arrive. A project's own budget, set on its page, wins over this. Leave empty for no limit.",
    example: 50,
  })
  @Column({
    type: ColumnType.Decimal,
    nullable: true,
    transformer: getDecimalDatabaseTransformer(),
  })
  public securityEventsDailyIngestionBudgetInGB?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Default Logs Rate Limit (MB per second)",
    description:
      "The fastest each project may send logs, in MB per second. Faster requests are answered 429 with Retry-After, so senders retry them. A project's own limit wins over this. Leave empty for no limit.",
    example: 20,
  })
  @Column({
    type: ColumnType.Decimal,
    nullable: true,
    transformer: getDecimalDatabaseTransformer(),
  })
  public logsIngestionRateLimitInMBPerSecond?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Default Traces Rate Limit (MB per second)",
    description:
      "The fastest each project may send traces, in MB per second. Faster requests are answered 429 with Retry-After, so senders retry them. A project's own limit wins over this. Leave empty for no limit.",
    example: 20,
  })
  @Column({
    type: ColumnType.Decimal,
    nullable: true,
    transformer: getDecimalDatabaseTransformer(),
  })
  public tracesIngestionRateLimitInMBPerSecond?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Default Metrics Rate Limit (MB per second)",
    description:
      "The fastest each project may send metrics, in MB per second. Faster requests are answered 429 with Retry-After, so senders retry them. A project's own limit wins over this. Leave empty for no limit.",
    example: 20,
  })
  @Column({
    type: ColumnType.Decimal,
    nullable: true,
    transformer: getDecimalDatabaseTransformer(),
  })
  public metricsIngestionRateLimitInMBPerSecond?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Default Profiles Rate Limit (MB per second)",
    description:
      "The fastest each project may send profiles, in MB per second. Faster requests are answered 429 with Retry-After, so senders retry them. A project's own limit wins over this. Leave empty for no limit.",
    example: 20,
  })
  @Column({
    type: ColumnType.Decimal,
    nullable: true,
    transformer: getDecimalDatabaseTransformer(),
  })
  public profilesIngestionRateLimitInMBPerSecond?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Default Security Events Rate Limit (MB per second)",
    description:
      "The fastest each project may send security events, in MB per second. Faster requests are answered 429 with Retry-After, so senders retry them. A project's own limit wins over this. Leave empty for no limit.",
    example: 20,
  })
  @Column({
    type: ColumnType.Decimal,
    nullable: true,
    transformer: getDecimalDatabaseTransformer(),
  })
  public securityEventsIngestionRateLimitInMBPerSecond?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Ingestion Budget Warning Threshold (%)",
    description:
      "Projects are warned when they have used this percent of a daily ingestion budget, from 1 to 99. Leave empty for 80.",
    example: 80,
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
  })
  public telemetryIngestionBudgetWarningPercent?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Ingestion Budget Reset Time",
    description:
      "When each budget day starts again, as HH:MM on the 24-hour clock in the reset time zone. Leave empty for 00:00.",
    example: "00:00",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public telemetryIngestionBudgetResetTime?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Ingestion Budget Reset Time Zone",
    description:
      "The IANA time zone of the reset time, for example UTC, Europe/Berlin or America/New_York. Leave empty for UTC.",
    example: "UTC",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public telemetryIngestionBudgetResetTimezone?: string = undefined;

  /*
   * What the server remembers of its own last sends, per channel (email,
   * SMS, calls, push): when one last went out, when one last failed, since
   * when they have been failing and why (Types/ServerSending/
   * ServerSendingStatus). Written by the senders as it changes, and started
   * again when a channel's settings are saved; read for whether the server
   * can send (ServerSendingStatus). Written by OneUptime only (isRoot):
   * GlobalConfigService refuses a master admin's write through the CRUD API.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.JSON,
    title: "Server Sending Health",
    description:
      "What this server remembers of its own last emails, SMS, calls and push notifications: when one last went out, when one last failed, since when they have been failing and why.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public serverSendingHealth?: JSONObject = undefined;

  /*
   * What the server remembers of the Slack app it runs with (#12944, Types/
   * Workspace/WorkspaceAppHealth): when Slack's last request was accepted,
   * since when its requests are refused for their signature, and how the
   * last token exchanges with the app's client ID and secret went. Written
   * by OneUptime only (isRoot), as Slack is used: GlobalConfigService
   * refuses a write through the CRUD API.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.JSON,
    title: "Slack App Health",
    description:
      "What this server remembers of the Slack app it runs with: when Slack's last request was accepted, since when its requests are refused for their signature, and how its last token exchanges went.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public slackAppHealth?: JSONObject = undefined;

  /*
   * What the server remembers of the Microsoft Teams app it runs with
   * (#12944): when Microsoft Entra ID last gave the bot a token, since when
   * it refuses the app's sign-in and its error (an expired client secret:
   * AADSTS7000222), and the server's own last check. Written by OneUptime
   * only (isRoot), as the bot signs in.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.JSON,
    title: "Microsoft Teams App Health",
    description:
      "What this server remembers of the Microsoft Teams app it runs with: when Microsoft Entra ID last signed it in, since when it refuses the app's sign-in and why, and when the server last checked it.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public microsoftTeamsAppHealth?: JSONObject = undefined;

  /*
   * What the server's admins chose on its setup checklist (Types/ServerSetup/
   * ServerSetupChecklist): a check the server does without ("We will use
   * email and push only"), one done some way the server cannot see ("This
   * server is backed up"), with who chose it and when, and each admin's
   * "Hide" of the card. Everything else on the checklist is worked out from
   * the server's real state. Written by OneUptime only (isRoot), through the
   * checklist's own routes: GlobalConfigService refuses a write through the
   * CRUD API.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.JSON,
    title: "Server Setup Choices",
    description:
      "What this server's admins chose on its setup checklist: checks it does without, checks done some way the server cannot see, and who hid the checklist's card.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public serverSetupChoices?: JSONObject = undefined;

  /*
   * The last run of `npm run backup` (Types/Backup/BackupScriptRun, issue
   * #7026): { at, succeeded, sizeInBytes }, which the setup checklist's
   * Backups check reads. Null until the script first tells the server, and
   * on every server whose script is older. Written by OneUptime only
   * (isRoot), from POST /api/admin/health/backup-run, which takes the
   * server's cluster key from the script: GlobalConfigService refuses a
   * write through the CRUD API, so no session marks a server as backed up.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.JSON,
    title: "Backup Script Last Run",
    description:
      "When npm run backup last told this server it ran, whether it succeeded, and the size of the dump it wrote.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public backupScriptLastRun?: JSONObject = undefined;

  /*
   * What the scheduled doctor last reported (Types/InstallationHealth/
   * HostChecks, issue #12820): the last report of `npm run doctor` on the
   * Docker Compose server ("host") and of the Helm chart's doctor CronJob
   * ("cluster"), each with when it came - the findings' ids, levels,
   * words and fixes, never a log line. Null until a doctor first reports.
   * Written by OneUptime only (isRoot), from POST
   * /api/admin/health/host-checks, which takes the server's cluster key:
   * GlobalConfigService refuses a write through the CRUD API, so no session
   * can clear what the host or the cluster said.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.JSON,
    title: "Host Checks",
    description:
      "The last report of the scheduled doctor from the host and from the cluster: what each found, and when it reported.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public hostChecks?: JSONObject = undefined;

  /*
   * Whether OneUptime asks people how things went (issue #6832): the
   * question at the end of a guided setup, Was this clear? and the
   * first-week check-in, and whether Give feedback is in Help. On unless
   * a master admin turns it off (Admin Dashboard > Feedback): the answers
   * stay on this server either way (ProductFeedback). Off, nothing asks,
   * nothing is offered, and ProductFeedbackAPI takes no answer.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Boolean,
    title: "Disable Product Feedback",
    description:
      "When enabled, OneUptime asks nobody how things went and offers no Give feedback: no question at the end of a guided setup, no Was this clear?, no first-week check-in.",
    defaultValue: false,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: true,
    default: false,
  })
  public disableProductFeedback?: boolean = undefined;

  /*
   * Whether the docs on this server keep "Was this page helpful?" answers
   * for its master admins (issue #7209, Admin Dashboard > Feedback). Off by
   * default: the docs page then posts nothing, and a no offers the GitHub
   * issue, already written, as it always did. On, each answer - the page,
   * its language, yes or no and for a no what went wrong - is kept in
   * ProductFeedback on this server, and never sent anywhere else.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Boolean,
    title: "Keep Docs Feedback",
    description:
      "When enabled, the docs on this server keep each Was this page helpful? answer for its master admins: the page, yes or no, and what went wrong. Nothing is sent anywhere else.",
    defaultValue: false,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: true,
    default: false,
  })
  public keepDocsFeedback?: boolean = undefined;

  /*
   * The products switched off for every project on this server (issue
   * #6815, Types/Product/ServerProducts): { off: [product keys], changedAt,
   * changedByUserId }. Null until a master admin saves Admin Dashboard >
   * Settings > Products; until then SERVER_PRODUCTS (config.env, Helm
   * products.onThisServer) gives the starting value, and unset every product
   * is on. Written by OneUptime only (isRoot), through the page's own route,
   * which records who changed it: GlobalConfigService refuses a write
   * through the CRUD API.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.JSON,
    title: "Server Products",
    description:
      "The products switched off for every project on this server, and who switched them off and when. Empty until an admin saves Admin Dashboard > Settings > Products.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public serverProducts?: JSONObject = undefined;

  /*
   * Where this server sends its people for help (issues #10864, #10865,
   * #10866, Types/HelpAndSupport/HelpAndSupport): Help's Support Email, Chat
   * and Request Demo, the footer's Help and Support link, where Give feedback
   * goes, the single sign-on screen's message for someone who needs an
   * invitation, the Get the mobile app prompts and OneUptime's GitHub links.
   * { [item]: { choice, value } }, holding only the items an admin moved off
   * their default. Null until a master admin saves Admin Dashboard >
   * Settings > Help and Support; until then every item shows what OneUptime
   * always has. Written by OneUptime only (isRoot), through the page's own
   * route, which checks every link and address: GlobalConfigService refuses
   * a write through the CRUD API.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.JSON,
    title: "Help and Support",
    description:
      "Where this server sends people for help: its own support address, chat, help page, mobile app page and sign-in message, or OneUptime's. Empty until an admin saves Admin Dashboard > Settings > Help and Support.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public helpAndSupport?: JSONObject = undefined;

  /*
   * Whether this OneUptime sends its own metrics, traces and logs to a
   * project of its own (issue #12833, Types/SelfMonitoring/SelfMonitoring):
   * { enabled, projectId, telemetryIngestionKeyId, dashboardId, monitorIds,
   * changedAt, changedByUserId }. Null until a master admin turns on Admin
   * Dashboard > Settings > Monitor This OneUptime; what was made is kept
   * while it is off. The App's services read it every minute, and tell the
   * global probes. Written by OneUptime only (isRoot), through the page's
   * own route, which makes the project, its key, dashboard and monitors:
   * GlobalConfigService refuses a write through the CRUD API.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.JSON,
    title: "Self Monitoring",
    description:
      "Whether this OneUptime sends its own metrics, traces and logs to a project of its own, which project, and who turned it on or off.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public selfMonitoring?: JSONObject = undefined;

  /*
   * Self-hosted opt-in (issue #11265): whether SMS and voice call notifications
   * may be delivered to phone numbers added by an administrator before the
   * recipient completes OTP verification. Never enabled on OneUptime Cloud
   * (IsBillingEnabled), and off by default everywhere. Unverified numbers are
   * never marked isVerified = true; they remain visibly labeled as unverified
   * and admin-provided until confirmed by the user.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Allow Unverified Admin Phone Notifications",
    description:
      "On self-hosted instances, allow on-call SMS and call notifications to phone numbers added by an administrator before the user verifies them. Unverified numbers stay labeled as unverified until confirmed.",
    defaultValue: false,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    default: false,
  })
  public allowUnverifiedAdminPhoneNotifications?: boolean = undefined;
}
