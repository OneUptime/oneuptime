import OldestKeyMap from "Common/Utils/OldestKeyMap";
import CaptureSpan from "Common/Server/Utils/Telemetry/CaptureSpan";
import {
  SendGridConfig,
  getEmailServerType,
  getGlobalEmailProviderServer,
  getGlobalSMTPConfig,
  getSendgridConfig,
} from "../Config";
import FileAttachments from "./MailProviders/FileAttachments";
import InlineImageAttachments from "./MailProviders/InlineImageAttachments";
import InlineImageRefusal from "./MailProviders/InlineImageRefusal";
import MicrosoftGraphMailProvider from "./MailProviders/MicrosoftGraphMailProvider";
import SendGridMailProvider from "./MailProviders/SendGridMailProvider";
import AmazonSesMailProvider from "./MailProviders/AmazonSesMailProvider";
import MailgunMailProvider from "./MailProviders/MailgunMailProvider";
import PostmarkMailProvider from "./MailProviders/PostmarkMailProvider";
import ResendMailProvider from "./MailProviders/ResendMailProvider";
import MailProviderMessageId from "./MailProviders/MailProviderMessageId";
import { toOneLine } from "./MailProviders/MailboxAddress";
import SMTPOAuthService from "./SMTPOAuthService";
import Hostname from "Common/Types/API/Hostname";
import URL from "Common/Types/API/URL";
import OneUptimeDate from "Common/Types/Date";
import Dictionary from "Common/Types/Dictionary";
import Email from "Common/Types/Email";
import EmailMessage, { EmailEnvelope } from "Common/Types/Email/EmailMessage";
import {
  getCcAddresses,
  getReplyToAddress,
} from "Common/Types/Email/EmailRecipients";
import EmailServer from "Common/Types/Email/EmailServer";
import EmailTemplateType from "Common/Types/Email/EmailTemplateType";
import MailTransportType, {
  isApiKeyMailTransport,
  toMailTransportType,
} from "Common/Types/Email/MailTransportType";
import { isMailgunDomain } from "Common/Types/Email/MailgunDomain";
import { toMailgunRegion } from "Common/Types/Email/MailgunRegion";
import { isAwsRegion } from "Common/Types/Cloud/AwsRegionCode";
import OAuthProviderType from "Common/Types/Email/OAuthProviderType";
import SMTPAuthenticationType from "Common/Types/Email/SMTPAuthenticationType";
import BadDataException from "Common/Types/Exception/BadDataException";
import { JSONObject } from "Common/Types/JSON";
import MailStatus from "Common/Types/Mail/MailStatus";
import ObjectID from "Common/Types/ObjectID";
import Port from "Common/Types/Port";
import StatusPageSubscriberUnsubscribe from "Common/Types/StatusPage/StatusPageSubscriberUnsubscribe";
import { IsDevelopment } from "Common/Server/EnvironmentConfig";
import EmailLogService from "Common/Server/Services/EmailLogService";
import ProjectSendingOutcomes from "Common/Server/Utils/ProjectSending/ProjectSendingOutcomes";
import { recordSendResult } from "Common/Server/Utils/OnCall/OnCallNotificationStatus";
import logger, { EXTERNAL_FAULT } from "Common/Server/Utils/Logger";
import DataSourceEgressGuard, {
  ResolvedAddress,
} from "Common/Server/Utils/DataSource/EgressGuard";
import PinnedSmtpSocket, {
  SmtpSocketCallback,
} from "Common/Server/Utils/Mail/PinnedSmtpSocket";
import EmailCarriedLogos, {
  CarriedLogo,
  CarriedLogoReader,
  EmailWithCarriedLogos,
} from "Common/Server/Utils/Mail/EmailCarriedLogos";
import EmailInlineImages, {
  EmailInlineImage,
} from "Common/Server/Utils/Mail/EmailInlineImages";
import EmailPlainText from "Common/Server/Utils/Mail/EmailPlainText";
import EmailSize, {
  EmailWithinLimit,
  MAX_EMAIL_BYTES,
} from "Common/Server/Utils/Mail/EmailSize";
import NotificationDeliveryMetrics, {
  NotificationDeliveryChannel,
  NotificationDeliveryProvider,
  NotificationDispatch,
  NotificationProviderConfig,
} from "Common/Server/Utils/Telemetry/NotificationDeliveryMetrics";
import ServerSendingOutcomes from "Common/Server/Utils/ServerSending/ServerSendingOutcomes";
import ServerEmailLogRecorder from "Common/Server/Utils/ServerSending/ServerEmailLogRecorder";
import { ServerSendingChannel } from "Common/Types/ServerSending/ServerSendingStatus";
import EmailSendFailure from "Common/Types/Email/EmailSendFailure";
import { SERVER_EMAIL_NOT_SET_UP_MESSAGE } from "Common/Types/ServerSending/ServerSendingWords";
import EmailLog from "Common/Models/DatabaseModels/EmailLog";
import ColumnLength from "Common/Types/Database/ColumnLength";
import { EmailServerType } from "Common/Models/DatabaseModels/GlobalConfig";
import { createHash } from "crypto";
import fsp from "fs/promises";
import Handlebars from "handlebars";
import nodemailer, {
  type SMTPSentMessageInfo,
  type SMTPTransportOptions,
  type Transporter,
} from "nodemailer";
import SMTPTransport from "nodemailer/lib/smtp-transport";
import Path from "path";
import * as tls from "tls";
import {
  BRAND_VARIABLE_NAMES,
  ONEUPTIME_LOGO_VARIABLE_NAME,
  getCarriedProductLogo,
  getCurrentEmailBrandingVariables,
  withBrandedSubject,
} from "../Utils/EmailBranding";
import {
  SERVER_KIND_VARIABLE_NAMES,
  getCurrentEmailServerKindVariables,
  isCurrentServerSelfHosted,
} from "../Utils/EmailServerKind";
import {
  EMAIL_SENT_STATUS_MESSAGE,
  getSentWithoutImagesStatusMessage,
  toEmailStatusMessage,
} from "../Utils/EmailStatusMessage";
import HandlebarsText from "../Utils/HandlebarsText";
import {
  EMAIL_LANGUAGE_VARIABLE_NAMES,
  getEmailLanguageVariables,
} from "../Utils/EmailLanguage";

// An email as it is sent: its final subject and HTML body.
export interface RenderedEmail {
  subject: string;
  body: string;
}

/*
 * Reads the server's own support address, or null where it has none
 * (MailService.nameServerSupportAddressWith, #10941).
 */
export type ServerSupportEmailReader = () => Promise<string | null>;

interface PooledTransporter {
  transporter: Transporter<SMTPSentMessageInfo>;
  lastUsedAt: number; // Unix timestamp in milliseconds

  /*
   * The pool is keyed more finely than the semaphore (see getPoolKey), so an
   * entry has to remember which remote server it belongs to. Eviction and the
   * idle clock are per-server questions and ask through this.
   */
  connectionKey: string;
  /*
   * For OAuth transporters pooled by (poolKey, tokenHash), record the base
   * poolKey so a rotated access token immediately evicts & closes the stale
   * transporter for that same config.
   */
  oauthPoolKey?: string | undefined;
}

interface ValidatedHostCacheEntry {
  addresses: Array<ResolvedAddress>;
  expiresAt: number;
}

/*
 * Connection pool for email transporters
 * Exported so the SSRF guard on tenant-supplied SMTP hosts can be tested.
 */
export class TransporterPool {
  private static pools: Map<string, PooledTransporter> = new Map();
  private static semaphore: Map<string, number> = new Map();
  private static semaphoreWaiters: Map<
    string,
    Array<{ wake: () => void; cancel: () => void }>
  > = new Map();
  private static validatedHostCache: OldestKeyMap<
    string,
    ValidatedHostCacheEntry
  > = new OldestKeyMap();
  private static readonly MAX_CONCURRENT_CONNECTIONS = 100;
  public static readonly DEFAULT_SMTP_GREETING_TIMEOUT_MS: number = 30_000;
  public static readonly DEFAULT_SMTP_SOCKET_TIMEOUT_MS: number = 60_000;
  public static readonly ACQUIRE_CONNECTION_TIMEOUT_MS: number = 30_000;
  private static readonly DEFAULT_MAX_POOLS: number = 500;
  private static readonly DNS_VALIDATION_CACHE_TTL_MS: number = 60 * 1000;
  private static readonly MAX_DNS_CACHE_ENTRIES: number = 1000;

  /*
   * A pooled transporter that nothing has used for this long is closed and
   * dropped. Every credential is part of the pool key, so once a config is
   * edited or deleted its old transporter can no longer be reached. This
   * closes its authenticated connections instead of keeping them open for
   * the life of the process.
   */
  private static readonly IDLE_TTL_MS: number = 10 * 60 * 1000;

  private static getMaxPools(): number {
    const raw: string | undefined = process.env["SMTP_MAX_TRANSPORTER_POOLS"];

    if (raw) {
      const parsed: number = Number.parseInt(raw, 10);

      if (Number.isFinite(parsed) && parsed > 0) {
        return parsed;
      }
    }

    return this.DEFAULT_MAX_POOLS;
  }

  public static getPoolSize(): number {
    return this.pools.size;
  }

  private static touchPoolEntry(key: string, pooled: PooledTransporter): void {
    pooled.lastUsedAt = Date.now();
    // Re-insert so Map iteration order stays strict LRU (oldest first).
    this.pools.delete(key);
    this.pools.set(key, pooled);
  }

  private static evictLruIfFull(): void {
    const maxPools: number = this.getMaxPools();

    if (this.pools.size < maxPools) {
      return;
    }

    for (const [key, pooled] of this.pools) {
      if (this.pools.size < maxPools) {
        break;
      }

      if ((this.semaphore.get(pooled.connectionKey) || 0) > 0) {
        continue;
      }

      this.pools.delete(key);
      pooled.transporter.close();
    }
  }

  private static getCachedValidatedAddresses(
    hostname: string,
  ): Array<ResolvedAddress> | null {
    const key: string = hostname.trim().toLowerCase();
    const cached: ValidatedHostCacheEntry | undefined =
      this.validatedHostCache.get(key);

    if (!cached) {
      return null;
    }

    if (Date.now() >= cached.expiresAt) {
      this.validatedHostCache.delete(key);
      return null;
    }

    return cached.addresses;
  }

  private static setCachedValidatedAddresses(
    hostname: string,
    addresses: Array<ResolvedAddress>,
  ): void {
    const key: string = hostname.trim().toLowerCase();

    if (
      !this.validatedHostCache.has(key) &&
      this.validatedHostCache.size >= this.MAX_DNS_CACHE_ENTRIES
    ) {
      const oldestKey: string | undefined = this.validatedHostCache.oldestKey();

      if (oldestKey !== undefined) {
        this.validatedHostCache.delete(oldestKey);
      }
    }

    this.validatedHostCache.delete(key);
    this.validatedHostCache.set(key, {
      addresses: addresses,
      expiresAt: Date.now() + this.DNS_VALIDATION_CACHE_TTL_MS,
    });
  }

  private static resolveConnectionSettings(emailServer: EmailServer): {
    portNumber: number;
    wantsSecureConnection: boolean;
    secureConnection: boolean;
    requireTLS: boolean;
    mode: "implicit-tls" | "starttls" | "plain";
  } {
    /*
     * host/port/secure are optional on EmailServer to support HTTP-API
     * transports. This pool only handles SMTP — callers must have routed
     * non-SMTP transports elsewhere before reaching here.
     */
    if (!emailServer.host || !emailServer.port) {
      throw new BadDataException(
        "SMTP transport requires Hostname and Port. " +
          "If you intended to use Microsoft Graph, set Transport to 'Microsoft Graph'.",
      );
    }

    const portNumber: number = emailServer.port.toNumber();
    const wantsSecureConnection: boolean = Boolean(emailServer.secure);
    const isImplicitTLSPort: boolean = portNumber === 465;

    const secureConnection: boolean = isImplicitTLSPort;
    const requireTLS: boolean = wantsSecureConnection && !isImplicitTLSPort;

    let mode: "implicit-tls" | "starttls" | "plain" = "plain";

    if (secureConnection) {
      mode = "implicit-tls";
    } else if (requireTLS) {
      mode = "starttls";
    }

    return {
      portNumber,
      wantsSecureConnection,
      secureConnection,
      requireTLS,
      mode,
    };
  }

  /*
   * WHICH REMOTE SERVER, as which principal - the identity two requests must
   * share before they may share anything at all. getPoolKey builds on this,
   * and the concurrency semaphore uses it directly.
   *
   * A pooled transporter holds an SMTP session that is already
   * authenticated, and a key hit hands it out without authenticating again.
   * So the key has to cover the credentials themselves, not only the account
   * they log in to. Host, port and username are not secret: SendGrid's
   * username is "apikey" for every customer, and an O365 or Gmail username
   * is the sender address printed on every email. With only those in the
   * key, a project that copied them and gave any password was sent through
   * another project's authenticated connection.
   *
   * The key also carries the ProjectSmtpConfig id (null for the operator's
   * global settings), so two configs never share a connection even when
   * their credentials match. It also carries the requested secure flag,
   * which decides whether the certificate is verified.
   *
   * The tuple is JSON-encoded, so a separator inside a tenant-supplied value
   * cannot make two different tuples encode the same. It is then hashed, so
   * the key holds no plaintext password.
   */
  private static getConnectionKey(emailServer: EmailServer): string {
    const { portNumber, wantsSecureConnection, mode } =
      this.resolveConnectionSettings(emailServer);

    return createHash("sha256")
      .update(
        JSON.stringify([
          emailServer.id ? emailServer.id.toString() : null,
          // resolveConnectionSettings has already guarded that host is defined.
          emailServer.host!.toString(),
          portNumber,
          mode,
          wantsSecureConnection,
          emailServer.authType || SMTPAuthenticationType.UsernamePassword,
          emailServer.username || null,
          emailServer.password || null,
          emailServer.clientId || null,
          emailServer.clientSecret || null,
          emailServer.tokenUrl ? emailServer.tokenUrl.toString() : null,
          emailServer.scope || null,
          emailServer.oauthProviderType || null,
        ]),
      )
      .digest("hex");
  }

  /*
   * Which CACHED TRANSPORTER a request may be handed, as opposed to which
   * remote server it is talking to.
   *
   * These are not the same question, because createTransporter bakes
   * `connectionTimeout` into the nodemailer transport it builds and
   * getTransporter hands a key hit straight back, unchanged - a later
   * caller's timeout is simply ignored. Two callers ask for different
   * timeouts: "Send Test Email" wants to fail fast (SMTPConfig.ts passes
   * 4000) and every real send wants the 60s default. Keyed together, whichever
   * ran first decided for both.
   *
   * Both directions were wrong, and the second one badly. A test that ran
   * after a real send silently got the 60s transporter and never failed fast.
   * A test that ran FIRST left that project's config pinned to
   * connectionTimeout=4000 for every subsequent alert email - and because
   * getTransporter restamps lastUsedAt on each hit, an actively-used config
   * never idles out of the pool, so one click on a test button could drop
   * real mail to a healthy-but-slow SMTP server indefinitely.
   *
   * The timeout therefore belongs in the pool key. It deliberately does NOT
   * belong in the connection key: the semaphore below caps how many sockets
   * we open to one server at once, which is a property of that server and not
   * of who asked.
   */
  private static getPoolKey(
    emailServer: EmailServer,
    options: { timeout?: number | undefined },
  ): string {
    return createHash("sha256")
      .update(
        JSON.stringify([
          this.getConnectionKey(emailServer),
          options.timeout || null,
        ]),
      )
      .digest("hex");
  }

  /*
   * Close and drop pooled transporters that nothing has used for
   * IDLE_TTL_MS. A transporter with a send in flight (a held semaphore slot)
   * is never evicted. getTransporter stamps lastUsedAt before it returns, so
   * the one it just handed out cannot be idle either.
   */
  private static evictIdleTransporters(): void {
    const now: number = Date.now();

    for (const [key, pooled] of this.pools) {
      if ((this.semaphore.get(pooled.connectionKey) || 0) > 0) {
        continue;
      }

      if (now - pooled.lastUsedAt < this.IDLE_TTL_MS) {
        continue;
      }

      this.pools.delete(key);
      pooled.transporter.close();
    }
  }

  /*
   * Validate the SMTP host of a PROJECT-supplied mail server before dialing
   * it, and return the addresses that passed.
   *
   * hostname/port on ProjectSmtpConfig are free text, and nodemailer reports
   * what it found on the socket — "Invalid greeting. response=<raw bytes>" —
   * which MailService stores in EmailLog.statusMessage and shows to the
   * project. That turns "send a test email" into an internal port scanner
   * with banner disclosure, so it has to be checked on every connection
   * rather than on write: rows configured before this existed are still in
   * the database.
   *
   * The GLOBAL mail server is exempt, and gets null: nodemailer dials it by
   * name as it always has. It is operator-configured, not tenant-configured
   * (EmailServer.id is set only for project configs), and pointing it at an
   * internal relay is a normal self-hosted deployment.
   */
  private static async assertMailServerHostIsAllowed(
    emailServer: EmailServer,
  ): Promise<Array<ResolvedAddress> | null> {
    if (!emailServer.id) {
      return null;
    }

    if (!emailServer.host) {
      return null;
    }

    return await this.validateMailServerHost(emailServer.host);
  }

  private static async validateMailServerHost(
    host: Hostname,
  ): Promise<Array<ResolvedAddress>> {
    /*
     * .hostname, not .toString(): the latter re-appends the port, and the
     * guard resolves what it is given.
     */
    return await DataSourceEgressGuard.assertHostnameAllowed(host.hostname, {
      targetLabel: "SMTP server",
    });
  }

  /*
   * nodemailer's getSocket hook for a project mail server: every connection
   * the transporter opens goes to an address the egress guard has just
   * validated, and nodemailer is handed the connected socket.
   *
   * Validating the name and then giving it to nodemailer is not enough.
   * nodemailer resolves it again on its own (dns.resolve4/6, then a
   * process-wide cache kept for five minutes whatever the TTL), so a DNS
   * server that answers the guard with a public address and nodemailer with
   * 127.0.0.1 or 169.254.169.254 would walk straight around the check.
   *
   * getSocket runs once per connection, not once per transporter. That
   * matters for the pooled transporter, which lives for as long as the
   * config keeps sending and opens new connections by itself (after an
   * idle close, after maxMessages, when concurrent sends need another one).
   * Each of those validates the host again and pins what it found, so a
   * resolution change can never be reached through a transporter built
   * before it. The first connection uses the addresses getTransporter has
   * just validated rather than resolving a second time.
   */
  private static createPinnedSocketProvider(data: {
    host: Hostname;
    port: number;
    validatedAddresses: Array<ResolvedAddress>;
    timeoutInMs: number;
  }): (options: unknown, callback: SmtpSocketCallback) => void {
    let unusedAddresses: Array<ResolvedAddress> | null =
      data.validatedAddresses;

    return (_options: unknown, callback: SmtpSocketCallback): void => {
      const addresses: Promise<Array<ResolvedAddress>> = unusedAddresses
        ? Promise.resolve(unusedAddresses)
        : this.validateMailServerHost(data.host);

      unusedAddresses = null;

      addresses.then(
        (validated: Array<ResolvedAddress>) => {
          try {
            PinnedSmtpSocket.connect({
              // Bare, so an IPv6 literal is dialed rather than looked up.
              host: data.host.hostname.replace(/^\[|\]$/g, ""),
              port: data.port,
              addresses: validated,
              timeoutInMs: data.timeoutInMs,
              onDone: callback,
            });
          } catch (error) {
            callback(error as Error);
          }
        },
        (error: Error) => {
          // Refused or unresolvable now: the send fails with the guard's reason.
          callback(error);
        },
      );
    };
  }

  public static async getTransporter(
    emailServer: EmailServer,
    options: { timeout?: number | undefined },
  ): Promise<Transporter<SMTPSentMessageInfo>> {
    this.evictIdleTransporters();

    const poolKey: string = this.getPoolKey(emailServer, options);

    /*
     * For OAuth, pool transporters keyed by (poolKey, sha256(accessToken)) so
     * concurrent/sequential sends during a token's lifetime reuse the
     * transporter instead of leaking unclosed nodemailer instances per email,
     * while a rotated token immediately closes and replaces the prior entry.
     */
    if (emailServer.authType === SMTPAuthenticationType.OAuth) {
      return await this.getOrCreateOAuthTransporter(
        emailServer,
        options,
        poolKey,
      );
    }

    let pooled: PooledTransporter | undefined = this.pools.get(poolKey);

    if (pooled) {
      /*
       * Reusing an existing pooled transporter: skip redundant per-email DNS
       * lookups within the DNS validation TTL window (60s). Every NEW TCP
       * socket opened by nodemailer still calls validateMailServerHost directly
       * inside getSocket (uncached), preserving full DNS-rebinding protection.
       */
      if (emailServer.id && emailServer.host) {
        const cachedAddresses: Array<ResolvedAddress> | null =
          this.getCachedValidatedAddresses(emailServer.host.hostname);

        if (!cachedAddresses) {
          const freshAddresses: Array<ResolvedAddress> | null =
            await this.assertMailServerHostIsAllowed(emailServer);

          if (freshAddresses) {
            this.setCachedValidatedAddresses(
              emailServer.host.hostname,
              freshAddresses,
            );
          }
        }
      }

      this.touchPoolEntry(poolKey, pooled);

      return pooled.transporter;
    }

    const validatedAddresses: Array<ResolvedAddress> | null =
      await this.assertMailServerHostIsAllowed(emailServer);

    if (validatedAddresses && emailServer.host) {
      this.setCachedValidatedAddresses(
        emailServer.host.hostname,
        validatedAddresses,
      );
    }

    this.evictLruIfFull();

    pooled = {
      transporter: this.createTransporter(
        emailServer,
        options,
        validatedAddresses,
      ),
      lastUsedAt: Date.now(),
      connectionKey: this.getConnectionKey(emailServer),
    };
    this.pools.set(poolKey, pooled);

    return pooled.transporter;
  }

  private static async getOrCreateOAuthTransporter(
    emailServer: EmailServer,
    options: { timeout?: number | undefined },
    poolKey: string,
  ): Promise<Transporter<SMTPSentMessageInfo>> {
    if (
      !emailServer.clientId ||
      !emailServer.clientSecret ||
      !emailServer.tokenUrl ||
      !emailServer.scope
    ) {
      // Fields the tenant left blank in SMTP settings, not a defect.
      throw new BadDataException(
        "OAuth configuration is incomplete. Please provide Client ID, Client Secret, Token URL, and Scope.",
      ).asUserError();
    }

    if (!emailServer.username) {
      // Field the tenant left blank in SMTP settings, not a defect.
      throw new BadDataException(
        "Username (email address) is required for OAuth authentication.",
      ).asUserError();
    }

    const accessToken: string = await SMTPOAuthService.getAccessToken({
      configId: emailServer.id ? emailServer.id.toString() : undefined,
      clientId: emailServer.clientId,
      clientSecret: emailServer.clientSecret,
      tokenUrl: emailServer.tokenUrl,
      scope: emailServer.scope,
      username: emailServer.username, // Required for JWT Bearer (user to impersonate)
      providerType:
        emailServer.oauthProviderType || OAuthProviderType.ClientCredentials,
    });

    const oauthCacheKey: string = createHash("sha256")
      .update(JSON.stringify([poolKey, accessToken]))
      .digest("hex");

    const existing: PooledTransporter | undefined =
      this.pools.get(oauthCacheKey);

    if (existing) {
      if (emailServer.id && emailServer.host) {
        const cachedAddresses: Array<ResolvedAddress> | null =
          this.getCachedValidatedAddresses(emailServer.host.hostname);

        if (!cachedAddresses) {
          const freshAddresses: Array<ResolvedAddress> | null =
            await this.assertMailServerHostIsAllowed(emailServer);

          if (freshAddresses) {
            this.setCachedValidatedAddresses(
              emailServer.host.hostname,
              freshAddresses,
            );
          }
        }
      }

      this.touchPoolEntry(oauthCacheKey, existing);
      return existing.transporter;
    }

    const validatedAddresses: Array<ResolvedAddress> | null =
      await this.assertMailServerHostIsAllowed(emailServer);

    if (validatedAddresses && emailServer.host) {
      this.setCachedValidatedAddresses(
        emailServer.host.hostname,
        validatedAddresses,
      );
    }

    // Close any superseded OAuth transporter for this same config before creating the new one.
    for (const [entryKey, entry] of this.pools) {
      if (
        entry.oauthPoolKey === poolKey &&
        (this.semaphore.get(entry.connectionKey) || 0) === 0
      ) {
        this.pools.delete(entryKey);
        entry.transporter.close();
      }
    }

    this.evictLruIfFull();

    const transporter: Transporter<SMTPSentMessageInfo> =
      this.createOAuthTransporterWithToken(
        emailServer,
        options,
        validatedAddresses,
        accessToken,
      );

    this.pools.set(oauthCacheKey, {
      transporter: transporter,
      lastUsedAt: Date.now(),
      connectionKey: this.getConnectionKey(emailServer),
      oauthPoolKey: poolKey,
    });

    return transporter;
  }

  /*
   * What pins a transporter: a getSocket hook for a project mail server,
   * nothing for the exempt global one (validatedAddresses is null), which
   * nodemailer keeps resolving and dialing by name.
   */
  private static getSocketOptions(
    emailServer: EmailServer,
    options: {
      portNumber: number;
      timeoutInMs: number;
      validatedAddresses: Array<ResolvedAddress> | null;
    },
  ): Pick<SMTPTransportOptions, "getSocket"> {
    if (!options.validatedAddresses || !emailServer.host) {
      return {};
    }

    return {
      getSocket: this.createPinnedSocketProvider({
        host: emailServer.host,
        port: options.portNumber,
        validatedAddresses: options.validatedAddresses,
        timeoutInMs: options.timeoutInMs,
      }) as SMTPTransportOptions["getSocket"],
    };
  }

  private static createOAuthTransporterWithToken(
    emailServer: EmailServer,
    options: { timeout?: number | undefined },
    validatedAddresses: Array<ResolvedAddress> | null,
    accessToken: string,
  ): Transporter<SMTPSentMessageInfo> {
    const { portNumber, wantsSecureConnection, secureConnection, requireTLS } =
      this.resolveConnectionSettings(emailServer);

    let tlsOptions: tls.ConnectionOptions | undefined = undefined;

    if (!wantsSecureConnection) {
      tlsOptions = {
        rejectUnauthorized: false,
      };
    }

    logger.debug("Creating OAuth transporter for SMTP");
    logger.debug(`OAuth token obtained for user: ${emailServer.username}`);

    const connectionTimeout: number = options.timeout || 60_000;
    const greetingTimeout: number = Math.min(
      connectionTimeout,
      this.DEFAULT_SMTP_GREETING_TIMEOUT_MS,
    );
    const socketTimeout: number =
      options.timeout || this.DEFAULT_SMTP_SOCKET_TIMEOUT_MS;

    // Use nodemailer's built-in XOAUTH2 support
    return nodemailer.createTransport({
      host: emailServer.host!.toString(),
      port: portNumber,
      secure: secureConnection,
      requireTLS,
      tls: tlsOptions,
      authMethod: "XOAUTH2",
      auth: {
        type: "OAuth2",
        user: emailServer.username,
        accessToken: accessToken,
      },
      connectionTimeout,
      greetingTimeout,
      socketTimeout,
      ...this.getSocketOptions(emailServer, {
        portNumber,
        timeoutInMs: connectionTimeout,
        validatedAddresses,
      }),
    } as SMTPTransportOptions);
  }

  private static createTransporter(
    emailServer: EmailServer,
    options: { timeout?: number | undefined },
    validatedAddresses: Array<ResolvedAddress> | null,
  ): Transporter<SMTPSentMessageInfo> {
    const { portNumber, wantsSecureConnection, secureConnection, requireTLS } =
      this.resolveConnectionSettings(emailServer);

    let tlsOptions: tls.ConnectionOptions | undefined = undefined;

    if (!wantsSecureConnection) {
      tlsOptions = {
        rejectUnauthorized: false,
      };
    }

    // Determine auth configuration based on auth type
    let auth: SMTPTransport.Options["auth"] | undefined = undefined;

    const authType: SMTPAuthenticationType =
      emailServer.authType || SMTPAuthenticationType.UsernamePassword;

    if (authType === SMTPAuthenticationType.UsernamePassword) {
      if (emailServer.username && emailServer.password) {
        auth = {
          user: emailServer.username,
          pass: emailServer.password,
        };
      }
    }
    // For SMTPAuthenticationType.None, auth remains undefined

    const connectionTimeout: number = options.timeout || 60_000;
    const greetingTimeout: number = Math.min(
      connectionTimeout,
      this.DEFAULT_SMTP_GREETING_TIMEOUT_MS,
    );
    const socketTimeout: number =
      options.timeout || this.DEFAULT_SMTP_SOCKET_TIMEOUT_MS;

    return nodemailer.createTransport({
      host: emailServer.host!.toString(),
      port: portNumber,
      secure: secureConnection,
      requireTLS,
      tls: tlsOptions,
      auth,
      connectionTimeout,
      greetingTimeout,
      socketTimeout,
      pool: true, // Enable connection pooling
      maxConnections: this.MAX_CONCURRENT_CONNECTIONS,
      ...this.getSocketOptions(emailServer, {
        portNumber,
        timeoutInMs: connectionTimeout,
        validatedAddresses,
      }),
    });
  }

  public static async acquireConnection(
    emailServer: EmailServer,
    timeoutMs: number = this.ACQUIRE_CONNECTION_TIMEOUT_MS,
  ): Promise<void> {
    const key: string = this.getConnectionKey(emailServer);
    const active: number = this.semaphore.get(key) || 0;

    if (active < this.MAX_CONCURRENT_CONNECTIONS) {
      this.semaphore.set(key, active + 1);
      return;
    }

    /*
     * Event-driven FIFO queue with bounded wait so a stalled SMTP server cannot
     * pile up unbounded waiter promises in memory.
     */
    await new Promise<void>(
      (resolve: () => void, reject: (err: Error) => void) => {
        let settled: boolean = false;

        const waiterEntry: { wake: () => void; cancel: () => void } = {
          wake: (): void => {
            if (settled) {
              return;
            }
            settled = true;
            clearTimeout(timer);
            resolve();
          },
          cancel: (): void => {
            if (settled) {
              return;
            }
            settled = true;
            clearTimeout(timer);
            reject(
              new Error(
                "SMTP connection pool was shut down while waiting for an available connection slot.",
              ),
            );
          },
        };

        const timer: ReturnType<typeof setTimeout> = setTimeout(() => {
          if (settled) {
            return;
          }
          settled = true;

          const currentQueue:
            | Array<{ wake: () => void; cancel: () => void }>
            | undefined = this.semaphoreWaiters.get(key);

          if (currentQueue) {
            const idx: number = currentQueue.indexOf(waiterEntry);
            if (idx >= 0) {
              currentQueue.splice(idx, 1);
            }
            if (currentQueue.length === 0) {
              this.semaphoreWaiters.delete(key);
            }
          }

          reject(
            new Error(
              `Timed out after ${timeoutMs}ms waiting for an available SMTP connection slot (max ${this.MAX_CONCURRENT_CONNECTIONS} concurrent connections). Check SMTP server responsiveness or increase capacity.`,
            ),
          );
        }, timeoutMs);

        if (typeof timer.unref === "function") {
          timer.unref();
        }

        const queue: Array<{ wake: () => void; cancel: () => void }> =
          this.semaphoreWaiters.get(key) || [];
        queue.push(waiterEntry);
        this.semaphoreWaiters.set(key, queue);
      },
    );
  }

  public static releaseConnection(emailServer: EmailServer): void {
    const key: string = this.getConnectionKey(emailServer);
    const queue: Array<{ wake: () => void; cancel: () => void }> | undefined =
      this.semaphoreWaiters.get(key);

    if (queue && queue.length > 0) {
      const nextWaiter: { wake: () => void; cancel: () => void } | undefined =
        queue.shift();

      if (queue.length === 0) {
        this.semaphoreWaiters.delete(key);
      }

      if (nextWaiter) {
        // Transfer the active semaphore slot directly to the next queued waiter.
        nextWaiter.wake();
        return;
      }
    }

    const next: number = Math.max(0, (this.semaphore.get(key) || 0) - 1);

    /*
     * acquireConnection reads a missing key as 0, so drop the entry rather
     * than keep a 0 for every config that has ever sent mail.
     */
    if (next === 0) {
      this.semaphore.delete(key);
    } else {
      this.semaphore.set(key, next);
    }

    /*
     * The idle clock starts when the last send finishes, not when it began.
     * One server can hold more than one pooled transporter (one per requested
     * timeout), and releaseConnection is only told which SERVER finished, so
     * stamp every entry that belongs to it.
     */
    for (const pooled of this.pools.values()) {
      if (pooled.connectionKey === key) {
        pooled.lastUsedAt = Date.now();
      }
    }
  }

  public static async cleanup(): Promise<void> {
    const closePromises: Promise<void>[] = [];

    for (const [, pooled] of this.pools) {
      closePromises.push(
        new Promise<void>((resolve: () => void) => {
          pooled.transporter.close();
          resolve();
        }),
      );
    }

    await Promise.all(closePromises);

    for (const waiters of this.semaphoreWaiters.values()) {
      for (const waiter of waiters) {
        waiter.cancel();
      }
    }

    this.pools.clear();
    this.semaphore.clear();
    this.semaphoreWaiters.clear();
    this.validatedHostCache.clear();
  }
}

export default class MailService {
  public static isSMTPConfigValid(obj: JSONObject): boolean {
    /*
     * SMTP_TRANSPORT_TYPE is optional. Absent → 'SMTP' (back-compat: existing
     * callers that don't send this key get identical behavior to before).
     */
    const transportType: MailTransportType = toMailTransportType(
      obj["SMTP_TRANSPORT_TYPE"],
    );

    /*
     * Every branch below reports a field the operator did not fill in (or
     * filled in wrongly) in Global/Project email settings. Telling them which
     * one is the product working, so these are stamped external and never open
     * an Issue.
     */
    if (!obj["SMTP_EMAIL"]) {
      logger.error("SMTP_EMAIL env var not found", EXTERNAL_FAULT);
      return false;
    }

    if (!Email.isValid(obj["SMTP_EMAIL"].toString())) {
      logger.error(
        "SMTP_EMAIL env var " + obj["SMTP_EMAIL"] + " is not a valid email",
        EXTERNAL_FAULT,
      );
      return false;
    }

    if (!obj["SMTP_FROM_NAME"]) {
      logger.error("SMTP_FROM_NAME env var not found", EXTERNAL_FAULT);
      return false;
    }

    /*
     * A provider with an HTTP API of its own needs its own key alone: no
     * host, port, sign-in or OAuth app.
     */
    if (isApiKeyMailTransport(transportType)) {
      return this.isApiProviderConfigValid(obj, transportType);
    }

    /*
     * Host/port are SMTP-only. Microsoft Graph posts to graph.microsoft.com
     * directly and uses OAuth credentials, not SMTP AUTH.
     */
    if (transportType === MailTransportType.SMTP) {
      if (!obj["SMTP_PORT"]) {
        logger.error("SMTP_PORT env var not found", EXTERNAL_FAULT);
        return false;
      }

      if (!Port.isValid(obj["SMTP_PORT"].toString())) {
        logger.error(
          "SMTP_PORT " + obj["SMTP_HOST"] + " env var not valid",
          EXTERNAL_FAULT,
        );
        return false;
      }

      if (!obj["SMTP_HOST"]) {
        logger.error("SMTP_HOST env var not found", EXTERNAL_FAULT);
        return false;
      }

      if (!Hostname.isValid(obj["SMTP_HOST"].toString())) {
        logger.error(
          "SMTP_HOST env var " + obj["SMTP_HOST"] + "  not valid",
          EXTERNAL_FAULT,
        );
        return false;
      }
    }

    /*
     * Microsoft Graph always uses OAuth (Client Credentials). For SMTP, the
     * auth type is configurable.
     */
    const authType: SMTPAuthenticationType =
      transportType === MailTransportType.MicrosoftGraph
        ? SMTPAuthenticationType.OAuth
        : (obj["SMTP_AUTH_TYPE"] as SMTPAuthenticationType) ||
          SMTPAuthenticationType.UsernamePassword;

    /*
     * The username is who an SMTP server is signed in to as: with a
     * password, or the mailbox OAuth signs in as. A relay that needs no
     * sign-in has none - ProjectSmtpConfigService.toEmailServer hands it on
     * without one - and Microsoft Graph sends as the From Email (#7833).
     */
    if (
      transportType === MailTransportType.SMTP &&
      authType !== SMTPAuthenticationType.None &&
      !obj["SMTP_USERNAME"]
    ) {
      logger.error("SMTP_USERNAME env var not found", EXTERNAL_FAULT);
      return false;
    }

    if (authType === SMTPAuthenticationType.UsernamePassword) {
      if (!obj["SMTP_PASSWORD"]) {
        logger.error("SMTP_PASSWORD env var not found", EXTERNAL_FAULT);
        return false;
      }
    } else if (authType === SMTPAuthenticationType.OAuth) {
      if (!obj["SMTP_CLIENT_ID"]) {
        logger.error(
          "SMTP_CLIENT_ID env var not found for OAuth",
          EXTERNAL_FAULT,
        );
        return false;
      }

      if (!obj["SMTP_CLIENT_SECRET"]) {
        logger.error(
          "SMTP_CLIENT_SECRET env var not found for OAuth",
          EXTERNAL_FAULT,
        );
        return false;
      }

      if (!obj["SMTP_TOKEN_URL"]) {
        logger.error(
          "SMTP_TOKEN_URL env var not found for OAuth",
          EXTERNAL_FAULT,
        );
        return false;
      }

      if (!obj["SMTP_SCOPE"]) {
        logger.error("SMTP_SCOPE env var not found for OAuth", EXTERNAL_FAULT);
        return false;
      }
    }

    return true;
  }

  /*
   * The keys each HTTP API provider is sent with, as
   * Common/Server/Services/MailService writes them: an AWS access key and
   * Region for Amazon SES, an API key for the others, and Mailgun's sending
   * domain. Each refusal is stamped external, as above: it names a field the
   * tenant left blank.
   */
  private static isApiProviderConfigValid(
    obj: JSONObject,
    transportType: MailTransportType,
  ): boolean {
    if (transportType === MailTransportType.AmazonSES) {
      /*
       * A project's config signs in with an access key, or with an IAM role
       * in its own AWS account (#7378): the role's ARN, with the config and
       * its project - the external id is derived from that project alone.
       */
      const signsInWithRole: boolean = Boolean(obj["SMTP_AWS_ROLE_ARN"]);

      for (const key of signsInWithRole
        ? [
            "SMTP_AWS_ROLE_ARN",
            "SMTP_AWS_ROLE_PROJECT_ID",
            "SMTP_ID",
            "SMTP_AWS_REGION",
          ]
        : [
            "SMTP_AWS_ACCESS_KEY_ID",
            "SMTP_AWS_SECRET_ACCESS_KEY",
            "SMTP_AWS_REGION",
          ]) {
        if (!obj[key]) {
          logger.error(`${key} not found for Amazon SES`, EXTERNAL_FAULT);
          return false;
        }
      }

      if (!isAwsRegion(String(obj["SMTP_AWS_REGION"]))) {
        logger.error(
          "SMTP_AWS_REGION is not an AWS Region code such as us-east-1",
          EXTERNAL_FAULT,
        );
        return false;
      }

      return true;
    }

    if (!obj["SMTP_API_KEY"]) {
      logger.error(
        `SMTP_API_KEY not found for ${transportType}`,
        EXTERNAL_FAULT,
      );
      return false;
    }

    if (
      transportType === MailTransportType.Mailgun &&
      !isMailgunDomain(obj["SMTP_MAILGUN_DOMAIN"])
    ) {
      logger.error(
        "SMTP_MAILGUN_DOMAIN not found, or not a domain, for Mailgun",
        EXTERNAL_FAULT,
      );
      return false;
    }

    return true;
  }

  public static getEmailServer(obj: JSONObject): EmailServer {
    if (!this.isSMTPConfigValid(obj)) {
      // isSMTPConfigValid has already logged which field is wrong.
      throw new BadDataException("SMTP Config is not valid").asUserError();
    }

    const transportType: MailTransportType = toMailTransportType(
      obj["SMTP_TRANSPORT_TYPE"],
    );

    // An HTTP API provider is sent with its own key, and nothing else.
    if (isApiKeyMailTransport(transportType)) {
      return {
        id:
          obj && obj["SMTP_ID"]
            ? new ObjectID(obj["SMTP_ID"].toString())
            : undefined,
        transportType: transportType,
        username: undefined,
        password: undefined,
        fromEmail: new Email(obj["SMTP_EMAIL"]?.toString() as string),
        fromName: obj["SMTP_FROM_NAME"]?.toString() as string,
        apiKey: obj["SMTP_API_KEY"]?.toString() || undefined,
        awsAccessKeyId: obj["SMTP_AWS_ACCESS_KEY_ID"]?.toString() || undefined,
        awsSecretAccessKey:
          obj["SMTP_AWS_SECRET_ACCESS_KEY"]?.toString() || undefined,
        awsRegion:
          obj["SMTP_AWS_REGION"]?.toString().trim().toLowerCase() || undefined,
        // A project's Amazon SES role: read for Amazon SES alone.
        awsRoleArn:
          transportType === MailTransportType.AmazonSES
            ? obj["SMTP_AWS_ROLE_ARN"]?.toString().trim() || undefined
            : undefined,
        awsRoleProjectId:
          transportType === MailTransportType.AmazonSES
            ? obj["SMTP_AWS_ROLE_PROJECT_ID"]?.toString().trim() || undefined
            : undefined,
        mailgunDomain:
          obj["SMTP_MAILGUN_DOMAIN"]?.toString().trim().toLowerCase() ||
          undefined,
        mailgunRegion:
          transportType === MailTransportType.Mailgun
            ? toMailgunRegion(obj["SMTP_MAILGUN_REGION"])
            : undefined,
      };
    }

    const authType: SMTPAuthenticationType =
      transportType === MailTransportType.MicrosoftGraph
        ? SMTPAuthenticationType.OAuth
        : (obj["SMTP_AUTH_TYPE"] as SMTPAuthenticationType) ||
          SMTPAuthenticationType.UsernamePassword;

    return {
      id:
        obj && obj["SMTP_ID"]
          ? new ObjectID(obj["SMTP_ID"].toString())
          : undefined,
      transportType: transportType,
      username: obj["SMTP_USERNAME"]?.toString() || undefined,
      password: obj["SMTP_PASSWORD"]?.toString() || undefined,
      host: obj["SMTP_HOST"]
        ? new Hostname(obj["SMTP_HOST"].toString())
        : undefined,
      port: obj["SMTP_PORT"]
        ? new Port(obj["SMTP_PORT"].toString())
        : undefined,
      fromEmail: new Email(obj["SMTP_EMAIL"]?.toString() as string),
      fromName: obj["SMTP_FROM_NAME"]?.toString() as string,
      secure:
        obj["SMTP_IS_SECURE"] === "true" || obj["SMTP_IS_SECURE"] === true,
      authType: authType,
      clientId: obj["SMTP_CLIENT_ID"]?.toString() || undefined,
      clientSecret: obj["SMTP_CLIENT_SECRET"]?.toString() || undefined,
      tokenUrl: obj["SMTP_TOKEN_URL"]
        ? URL.fromString(obj["SMTP_TOKEN_URL"].toString())
        : undefined,
      scope: obj["SMTP_SCOPE"]?.toString() || undefined,
      oauthProviderType:
        (obj["SMTP_OAUTH_PROVIDER_TYPE"] as OAuthProviderType) || undefined,
    };
  }

  /*
   * The transport an Email Server Type sends through when it is a provider
   * with an HTTP API of its own: Amazon SES, Mailgun, Postmark or Resend.
   * Null for Custom SMTP and SendGrid, which have paths of their own, and
   * for anything that is not an Email Server Type.
   */
  public static getGlobalProviderTransport(
    emailServerType: unknown,
  ): MailTransportType | null {
    if (typeof emailServerType !== "string" || !emailServerType) {
      return null;
    }

    const providers: Array<[EmailServerType, MailTransportType]> = [
      [EmailServerType.AmazonSES, MailTransportType.AmazonSES],
      [EmailServerType.Mailgun, MailTransportType.Mailgun],
      [EmailServerType.Postmark, MailTransportType.Postmark],
      [EmailServerType.Resend, MailTransportType.Resend],
    ];

    for (const [serverType, transport] of providers) {
      if (serverType && serverType === emailServerType) {
        return transport;
      }
    }

    return null;
  }

  public static async getGlobalFromEmail(): Promise<Email> {
    const emailServer: EmailServer | null = await this.getGlobalSmtpSettings();

    if (!emailServer) {
      // Email was never set up on this instance.
      throw new BadDataException("Global SMTP Config not found").asUserError();
    }

    return emailServer.fromEmail;
  }

  private static async getGlobalSmtpSettings(): Promise<EmailServer | null> {
    return await getGlobalSMTPConfig();
  }

  /*
   * The server's own mail server or provider, as its settings name it - or,
   * while they are missing or left incomplete, the refusal everyone reads
   * (SERVER_EMAIL_NOT_SET_UP_MESSAGE): the project owner in the Email Log,
   * whoever waits on the on-call log, and the caller. What exactly is
   * missing goes to the server's log, and to its admin in the Admin
   * Dashboard (ServerChannelSetup).
   */
  private static async getServerEmailServer(
    read: () => Promise<EmailServer | null>,
  ): Promise<EmailServer> {
    let emailServer: EmailServer | null = null;

    try {
      emailServer = await read();
    } catch (err) {
      // A setting left blank. Anything else - the database - is not that.
      if (!(err instanceof BadDataException)) {
        throw err;
      }

      logger.warn(
        `This server's email settings are incomplete: ${(err as Error)?.message || err}`,
      );
    }

    if (!emailServer) {
      throw new BadDataException(SERVER_EMAIL_NOT_SET_UP_MESSAGE).asUserError();
    }

    return emailServer;
  }

  /*
   * Written only while the page's timeline entry still says Sending
   * (OnCallNotificationStatus): the person may have acknowledged the page,
   * or escalated it, meanwhile - from another of its messages.
   */
  private static async updateUserNotificationLogTimelineAsSent(
    timelineId: ObjectID,
    statusMessage: string,
  ): Promise<void> {
    if (timelineId) {
      await recordSendResult({
        userOnCallLogTimelineId: timelineId,
        isSent: true,
        statusMessage: statusMessage,
      });
    }
  }

  /*
   * Key is the raw template-name string (not the enum) because the
   * notification API casts unvalidated strings into EmailTemplateType.
   */
  private static compiledEmailTemplates: Map<
    string,
    Handlebars.TemplateDelegate
  > = new Map();

  private static async compileEmailBody(
    emailTemplateType: EmailTemplateType,
    vars: Dictionary<string | JSONObject>,
  ): Promise<string> {
    /*
     * Cache the compiled delegate so Handlebars parse/codegen runs once per
     * template per process. In development, re-read and recompile on every
     * call so template edits hot-reload.
     */
    let compiledTemplate: Handlebars.TemplateDelegate | undefined =
      this.compiledEmailTemplates.get(emailTemplateType);

    if (!compiledTemplate || IsDevelopment) {
      const templateData: string = await fsp.readFile(
        Path.resolve(
          process.cwd(),
          "FeatureSet",
          "Notification",
          "Templates",
          `${emailTemplateType}`,
        ),
        { encoding: "utf8", flag: "r" },
      );

      compiledTemplate = Handlebars.compile(templateData);
      this.compiledEmailTemplates.set(emailTemplateType, compiledTemplate);
    }

    return compiledTemplate(vars).toString();
  }

  /*
   * A body or a subject of the sender's own, as a template: its long runs of
   * plain text are never read by Handlebars, which runs out of stack on
   * megabytes of them (HandlebarsText).
   */
  private static compileText(
    text: string,
    vars: Dictionary<string | JSONObject>,
  ): string {
    return HandlebarsText.render(text, vars);
  }

  /**
   * The subject and HTML body an email is sent with, exactly as send()
   * sends them: its template (or its body, when it names none) compiled
   * with its variables and the defaults every email gets, and its subject
   * compiled too unless it is literal.
   *
   * send() renders through this, so anything that shows an email before it
   * goes out - the status page subscriber notification preview - shows
   * byte for byte what a recipient gets. Nothing is sent or logged, and the
   * envelope is not changed.
   *
   * The one step send() takes after this: an inline image (a screenshot in
   * a description, and OneUptime's logo in the header) stays a data: URL
   * here, which a browser shows, and is sent as an attachment the HTML
   * points at by Content-ID, which every mail client shows (see
   * EmailInlineImages and EmailLogo). A logo an operator uploaded stays
   * its address here, and goes out the same way, in the address's place,
   * when the email can carry it (EmailCarriedLogos).
   */
  public static async render(mail: EmailEnvelope): Promise<RenderedEmail> {
    return await this.renderEmail(mail, { withOneUptimeLogo: true });
  }

  /*
   * Where send() reads a status page's logo to carry it inside an email
   * that shows it by its address (StatusPageCarriedLogo.readAddress): set
   * by the notification service, or a worker, when it starts
   * (Notification/ProcessHooks.ts), because the read needs the database,
   * which MailService never imports. Unset, a status page's logo stays its
   * address, as it always was.
   */
  private static statusPageLogoReader: CarriedLogoReader | null = null;

  public static carryStatusPageLogosWith(
    reader: CarriedLogoReader | null,
  ): void {
    this.statusPageLogoReader = reader;
  }

  /*
   * Where render() reads the server's own support address (#10941, Admin
   * Dashboard > Settings > Help and Support > Support Email), for an
   * account email to name it: set by the notification service, or a
   * worker, when it starts (Notification/ProcessHooks.ts), for the same
   * reason as the logos' reader. Unset, or answering null, an email says
   * what it always did.
   */
  private static serverSupportEmailReader: ServerSupportEmailReader | null =
    null;

  public static nameServerSupportAddressWith(
    reader: ServerSupportEmailReader | null,
  ): void {
    this.serverSupportEmailReader = reader;
  }

  /*
   * The server's own support address, on a self-hosted server that set one:
   * never read on OneUptime Cloud, whose emails name OneUptime's support.
   * An email is never held up by it: a read that fails names no address,
   * and the email says what it always did.
   */
  private static async readServerSupportEmail(): Promise<string | null> {
    if (!this.serverSupportEmailReader || !isCurrentServerSelfHosted()) {
      return null;
    }

    try {
      return (await this.serverSupportEmailReader()) || null;
    } catch (err) {
      logger.warn(
        "Could not read this server's own support address; the email names its admin instead.",
      );
      logger.warn(err);
      return null;
    }
  }

  /*
   * The logo an image's address shows, as the email carries it inside
   * itself: the installation's own (EmailBranding), or a status page's -
   * or null, and the image keeps its address.
   */
  private static async readCarriedLogo(
    address: string,
  ): Promise<CarriedLogo | null> {
    const productLogo: CarriedLogo | null =
      await getCarriedProductLogo(address);

    if (productLogo) {
      return productLogo;
    }

    if (!this.statusPageLogoReader) {
      return null;
    }

    return await this.statusPageLogoReader(address);
  }

  /*
   * render(), or the same email without OneUptime's logo - what an email is
   * sent as when a mail service would not take its images
   * (sendEvenWithoutImages). Its header then shows the name alone, as it
   * does when the logo's file cannot be read.
   */
  private static async renderEmail(
    mail: EmailEnvelope,
    options: { withOneUptimeLogo: boolean },
  ): Promise<RenderedEmail> {
    // The defaults every email gets.
    const vars: Dictionary<string | JSONObject> = { ...(mail.vars || {}) };

    if (!vars["year"]) {
      vars["year"] = OneUptimeDate.getCurrentYear().toString();
    }

    /*
     * How the installation names and shows itself (EmailBranding.ts). These
     * names are reserved for it: whatever a sender put there is replaced.
     */
    for (const name of BRAND_VARIABLE_NAMES) {
      delete vars[name];
    }

    const brandVariables: Dictionary<string> =
      getCurrentEmailBrandingVariables();

    if (!options.withOneUptimeLogo) {
      delete brandVariables[ONEUPTIME_LOGO_VARIABLE_NAME];
    }

    Object.assign(vars, brandVariables);

    /*
     * Whether this is a self-hosted server, whose people ask its admin for
     * help, not OneUptime's support (EmailServerKind.ts, #8190). Reserved
     * like the brand's.
     */
    for (const name of SERVER_KIND_VARIABLE_NAMES) {
      delete vars[name];
    }

    Object.assign(
      vars,
      getCurrentEmailServerKindVariables(await this.readServerSupportEmail()),
    );

    /*
     * The language the email's own words are in, and the way it reads
     * (EmailLanguage.ts): none for English. Reserved like the brand's.
     */
    for (const name of EMAIL_LANGUAGE_VARIABLE_NAMES) {
      delete vars[name];
    }

    Object.assign(vars, getEmailLanguageVariables(mail.language));

    const compiledBody: string = mail.templateType
      ? await this.compileEmailBody(mail.templateType, vars)
      : this.compileText(mail.body || "", vars);

    /*
     * A text too long for an email was cut, and ends with a note that the
     * full text is in OneUptime: the note links to what the email is about
     * (EmailSize.getRecordLink), where the email has a link to it.
     */
    const body: string = EmailSize.linkTruncatedTextNotes(
      compiledBody,
      EmailSize.getRecordLink(vars),
    );

    /*
     * A literal subject was rendered by the sender, often from user-authored
     * text; compiling it again would read any "{{" in that text as template
     * syntax. A subject template's own words name the installation's product
     * (withBrandedSubject); a literal subject is left exactly as it is.
     */
    const subject: string = mail.isSubjectLiteral
      ? mail.subject
      : this.compileText(
          withBrandedSubject(mail.subject, brandVariables),
          vars,
        );

    return {
      subject: subject,
      body: body,
    };
  }

  private static async createMailer(
    emailServer: EmailServer,
    options: {
      timeout?: number | undefined;
    },
  ): Promise<Transporter<SMTPSentMessageInfo>> {
    return await TransporterPool.getTransporter(emailServer, options);
  }

  /*
   * Sends the email, and answers the id the mail service gave it, when it
   * says one (MailProviderMessageId, #12950): what its events name it by.
   */
  private static async transportMail(
    mail: EmailMessage,
    options: {
      emailServer: EmailServer;
      projectId?: ObjectID | undefined;
      timeout?: number | undefined;
      inlineImages?: Array<EmailInlineImage> | undefined;
    },
  ): Promise<string | null> {
    const inlineImages: Array<EmailInlineImage> = options.inlineImages || [];

    /*
     * Dispatch on transport type. HTTP-API transports (Microsoft Graph,
     * Amazon SES, SendGrid, Mailgun, Postmark, Resend) bypass nodemailer and
     * the SMTP connection pool — they are stateless HTTPS, and each provider
     * owns its retries (honouring the provider's Retry-After), its deadline
     * (the caller's timeout, for every try together) and a gate of the
     * config's own (HttpMailApi). No second retry loop is wrapped around
     * them here: it would multiply attempts and ignore Retry-After.
     */
    switch (toMailTransportType(options.emailServer.transportType)) {
      case MailTransportType.MicrosoftGraph:
        await this.transportViaMicrosoftGraph(
          mail,
          options.emailServer,
          options.timeout,
          inlineImages,
        );
        // Microsoft Graph's sendMail answers no id, and posts no events.
        return null;
      case MailTransportType.AmazonSES:
        return await new AmazonSesMailProvider().send(
          mail,
          options.emailServer,
          {
            timeoutMs: options.timeout,
            inlineImages: inlineImages,
          },
        );
      case MailTransportType.Mailgun:
        return await new MailgunMailProvider().send(mail, options.emailServer, {
          timeoutMs: options.timeout,
          inlineImages: inlineImages,
        });
      case MailTransportType.Postmark:
        return await new PostmarkMailProvider().send(
          mail,
          options.emailServer,
          {
            timeoutMs: options.timeout,
            inlineImages: inlineImages,
          },
        );
      case MailTransportType.Resend:
        return await new ResendMailProvider().send(mail, options.emailServer, {
          timeoutMs: options.timeout,
          inlineImages: inlineImages,
        });
      case MailTransportType.SendGrid:
        return await this.transportViaProjectSendGrid(
          mail,
          options.emailServer,
          options.timeout,
          inlineImages,
        );
      default:
        break;
    }

    const mailer: Transporter<SMTPSentMessageInfo> = await this.createMailer(
      options.emailServer,
      {
        timeout: options.timeout,
      },
    );

    let lastError: any;
    const maxRetries: number = 3;

    /*
     * The same email as text, sent beside the HTML: nodemailer sends both
     * as multipart/alternative (EmailPlainText). Written once, for every
     * attempt.
     */
    const text: string = EmailPlainText.fromHtml(mail.body);

    /*
     * Who is copied and where a reply goes (Give Feedback, #8893), as every
     * transport reads them (EmailRecipients). nodemailer sends to the Cc
     * addresses too, and writes both headers.
     */
    const ccAddresses: Array<string> = getCcAddresses(mail);
    const replyToAddress: string | null = getReplyToAddress(mail);

    // Acquire connection slot to prevent overwhelming the server
    await TransporterPool.acquireConnection(options.emailServer);

    try {
      for (let attempt: number = 1; attempt <= maxRetries; attempt++) {
        try {
          const sendMailResponse: SMTPTransport.SentMessageInfo =
            await mailer.sendMail({
              /*
               * The sender as nodemailer's { name, address }, which it quotes
               * and encodes (RFC 5322, RFC 2047) as the From header needs.
               * Handed as one "Name <address>" text, it was read back as an
               * address list: a quote or an angle bracket in the name cut the
               * name short or was taken for the address (#13847). A line
               * break in a name is a space, as every other transport has it.
               */
              from: {
                name: toOneLine(options.emailServer.fromName.toString()),
                address: options.emailServer.fromEmail.toString(),
              },
              to: mail.toEmail.toString(),
              ...(ccAddresses.length > 0 ? { cc: ccAddresses } : {}),
              ...(replyToAddress ? { replyTo: replyToAddress } : {}),
              subject: mail.subject,
              text: text,
              html: mail.body,
              /*
               * An attachment with a cid is "related" to the HTML: nodemailer
               * sends both in one multipart/related part. The files the email
               * carries (a cost report's CSV, FileAttachments) have none, and
               * go as attachments of their own.
               */
              ...(inlineImages.length > 0 || FileAttachments.of(mail).length > 0
                ? {
                    attachments: [
                      ...InlineImageAttachments.forSmtp(inlineImages),
                      ...FileAttachments.forSmtp(FileAttachments.of(mail)),
                    ],
                  }
                : {}),
            });

          logger.debug("SMTP Email Provider Response:");
          logger.debug(JSON.stringify(sendMailResponse, null, 2));

          // Success: the id the server's answer names the email by, else its Message-ID.
          return MailProviderMessageId.fromSmtpAnswer(sendMailResponse);
        } catch (error) {
          lastError = error;
          /*
           * Everything nodemailer can raise here belongs to the tenant's mail
           * server: connection refused, AUTH rejected, TLS mismatch, recipient
           * bounced, greylisted. Stamped external because this loop runs three
           * times, so an undeliverable email would otherwise file SIX
           * ERROR records for one tenant misconfiguration.
           */
          logger.error(`Email send attempt ${attempt} failed:`, EXTERNAL_FAULT);
          logger.error(error, EXTERNAL_FAULT);

          /*
           * The server will not take the message for its size or its parts
           * (InlineImageRefusal): it would refuse the same message again.
           * sendEvenWithoutImages sends it once more without its images.
           */
          if (
            inlineImages.length > 0 &&
            InlineImageRefusal.isSmtpRefusal(error)
          ) {
            break;
          }

          if (attempt === maxRetries) {
            break; // Don't wait after the last attempt
          }

          // Wait before retrying with jitter to prevent thundering herd
          const baseWaitTime: number = Math.pow(2, attempt - 1) * 1000;
          const jitter: number = Math.random() * 1000; // Add up to 1 second of jitter
          const waitTime: number = baseWaitTime + jitter;

          await new Promise<void>((resolve: (value: void) => void) => {
            setTimeout(resolve, waitTime);
          });
        }
      }

      // If we reach here, all retries failed
      throw lastError;
    } finally {
      // Always release the connection slot
      TransporterPool.releaseConnection(options.emailServer);
    }
  }

  /*
   * A project's SendGrid config: its own client, never the shared one the
   * server's own SendGrid settings use (SendGridMailProvider).
   */
  private static async transportViaProjectSendGrid(
    mail: EmailMessage,
    emailServer: EmailServer,
    timeout: number | undefined,
    inlineImages: Array<EmailInlineImage>,
  ): Promise<string | null> {
    if (!emailServer.apiKey) {
      throw new BadDataException("SendGrid needs an API Key.").asUserError();
    }

    return await new SendGridMailProvider().sendWithOwnClient(
      mail,
      {
        apiKey: emailServer.apiKey,
        fromEmail: emailServer.fromEmail,
        fromName: emailServer.fromName,
      },
      {
        timeoutMs: timeout,
        inlineImages: inlineImages,
        configId: emailServer.id?.toString(),
      },
    );
  }

  private static async transportViaMicrosoftGraph(
    mail: EmailMessage,
    emailServer: EmailServer,
    timeout: number | undefined,
    inlineImages: Array<EmailInlineImage>,
  ): Promise<void> {
    const provider: MicrosoftGraphMailProvider =
      new MicrosoftGraphMailProvider();

    /*
     * The provider owns throttling concerns for Graph: a per-mailbox
     * concurrency gate (to stay under Graph's MailboxConcurrency limit) and a
     * Retry-After-aware retry loop. We intentionally do NOT wrap another retry
     * loop here — that would multiply attempts and ignore Graph's Retry-After.
     *
     * The caller's timeout becomes a total deadline for the whole retry loop, so
     * fast-failing callers (e.g. the "Test mail config" endpoint) don't hang for
     * minutes on a throttled or unreachable mailbox.
     */
    await provider.send(mail, emailServer, {
      timeoutMs: timeout,
      inlineImages: inlineImages,
    });
  }

  /*
   * Sends `mail` with its inline images and, when the mail service refuses
   * the email for them (InlineImageRefusal: an attachment field it does not
   * read, a message too big with them), once more without them - rendered
   * again from `envelope` without OneUptime's logo, its header showing the
   * name alone, and with each screenshot a short note
   * (EmailInlineImages.leaveOut). An email is worth more than its images: a
   * password reset or an on-call page refused for the logo in its header
   * would otherwise be lost for a picture.
   *
   * Returns the refusal when the email went without its images, for the
   * Email Log to say so, or null when it went as it was. Any other failure,
   * and any failure of an email that has no images, is thrown as it is:
   * leaving the images out would not change it. So is a failure of the
   * email without them.
   */
  private static async sendEvenWithoutImages(data: {
    mail: EmailMessage;
    envelope: EmailEnvelope;
    inlineImages: Array<EmailInlineImage>;
    // Whether the service is the tenant's own (an SMTP server), not ours to fix.
    isServiceExternal: boolean;
    send: (
      mail: EmailMessage,
      inlineImages: Array<EmailInlineImage>,
    ) => Promise<void>;
  }): Promise<Error | null> {
    try {
      await data.send(data.mail, data.inlineImages);
      return null;
    } catch (err) {
      if (
        data.inlineImages.length === 0 ||
        !InlineImageRefusal.isRefusalOfInlineImages(err)
      ) {
        throw err;
      }

      const refusal: Error =
        err instanceof Error ? err : new Error(String(err));

      /*
       * Our own attachments refused by SendGrid or Microsoft Graph are
       * OneUptime's to fix, as issue #5308 was; an SMTP server's limits are
       * the tenant's.
       */
      logger.error(
        `The mail service refused an email for its inline images, so it is sent again without them: ${refusal.message}`,
        data.isServiceExternal ? EXTERNAL_FAULT : undefined,
      );

      data.mail.body = await this.renderWithoutImages(data.envelope);
      await data.send(data.mail, []);

      return refusal;
    }
  }

  /*
   * The HTML of the email `envelope` asks for, with no image to attach: no
   * OneUptime logo, each screenshot a note, and the whole held to
   * MAX_EMAIL_BYTES as any email is (EmailSize).
   */
  private static async renderWithoutImages(
    envelope: EmailEnvelope,
  ): Promise<string> {
    const rendered: RenderedEmail = await this.renderEmail(envelope, {
      withOneUptimeLogo: false,
    });

    const html: string = EmailInlineImages.leaveOut(rendered.body);
    const fitted: string = EmailSize.cutHtml(html, MAX_EMAIL_BYTES);

    return fitted === html
      ? html
      : EmailSize.linkTruncatedTextNotes(
          fitted,
          EmailSize.getRecordLink(envelope.vars),
        );
  }

  @CaptureSpan()
  public static async send(
    mail: EmailMessage,
    options?:
      | {
          projectId?: ObjectID | undefined;
          emailServer?: EmailServer | undefined;
          userOnCallLogTimelineId?: ObjectID | undefined;
          timeout?: number | undefined;
          incidentId?: ObjectID | undefined;
          alertId?: ObjectID | undefined;
          monitorId?: ObjectID | undefined;
          scheduledMaintenanceId?: ObjectID | undefined;
          statusPageId?: ObjectID | undefined;
          statusPageAnnouncementId?: ObjectID | undefined;
          userId?: ObjectID | undefined;
          // On-call policy related fields
          onCallPolicyId?: ObjectID | undefined;
          onCallPolicyEscalationRuleId?: ObjectID | undefined;
          onCallDutyPolicyExecutionLogTimelineId?: ObjectID | undefined;
          onCallScheduleId?: ObjectID | undefined;
          teamId?: ObjectID | undefined;
        }
      | undefined,
  ): Promise<void> {
    // How it went, for the platform's operator (NotificationDeliveryMetrics).
    await NotificationDeliveryMetrics.measureDispatch(
      {
        channel: NotificationDeliveryChannel.Email,
        isOnCallPage: Boolean(options?.userOnCallLogTimelineId),
        // How many projects a failure affects (NotificationDeliveryLedger).
        projectId: options?.projectId,
      },
      async (dispatch: NotificationDispatch): Promise<void> => {
        /*
         * One message goes to one mailbox. An address read back from a row
         * stored before every address was held to one mailbox can still hold a
         * list or a display name (Email keeps such a value readable but marks
         * it); it is refused here rather than handed to a transport, which
         * would deliver to every address in it.
         */
        if (!Email.isValid(mail.toEmail.toString())) {
          throw new BadDataException(
            `Email ${mail.toEmail.toString()} is not in valid format.`,
          );
        }

        await this.sendInternal(mail, options, dispatch);
      },
    );
  }

  private static async sendInternal(
    mail: EmailMessage,
    options:
      | {
          projectId?: ObjectID | undefined;
          emailServer?: EmailServer | undefined;
          userOnCallLogTimelineId?: ObjectID | undefined;
          timeout?: number | undefined;
          incidentId?: ObjectID | undefined;
          alertId?: ObjectID | undefined;
          monitorId?: ObjectID | undefined;
          scheduledMaintenanceId?: ObjectID | undefined;
          statusPageId?: ObjectID | undefined;
          statusPageAnnouncementId?: ObjectID | undefined;
          userId?: ObjectID | undefined;
          // On-call policy related fields
          onCallPolicyId?: ObjectID | undefined;
          onCallPolicyEscalationRuleId?: ObjectID | undefined;
          onCallDutyPolicyExecutionLogTimelineId?: ObjectID | undefined;
          onCallScheduleId?: ObjectID | undefined;
          teamId?: ObjectID | undefined;
        }
      | undefined,
    dispatch: NotificationDispatch,
  ): Promise<void> {
    let emailLog: EmailLog | undefined = undefined;

    /*
     * A mail server the caller handed over is a project's own (its SMTP
     * config, a status page's); the server's own settings are filled in
     * below when there is none.
     */
    const providerConfig: NotificationProviderConfig = options?.emailServer
      ? NotificationProviderConfig.Project
      : NotificationProviderConfig.Global;

    /*
     * Set once the email is handed to a mail server or provider: a failure
     * after this is the mail service's, before it the settings' or
     * OneUptime's own (rendering the template).
     */
    let hasReachedMailService: boolean = false;

    /*
     * The id the mail service gave the email (#12950), kept on its Email Log
     * row when it went through the server's own settings: their mail
     * service's events, which the server reads (EmailEvents), name it by
     * this. Not a project's own mail server's: the server reads none of its
     * events.
     */
    let providerMessageId: string | null = null;

    /*
     * The address it is sent from, once known: what tells an Amazon SES
     * "not verified" about the sender apart from one about the recipient
     * (EmailSendFailure).
     */
    let sentFrom: string | undefined = undefined;

    /*
     * The server's own email log (#6878): every email through the server's
     * own settings that belongs to no project, and every one of a project's
     * those settings failed to send - who to, its subject or template, and
     * how it went. Never the message (ServerEmailLogRecorder). The subject
     * is the one sent, once it is rendered.
     */
    const projectIdForServerEmailLog: ObjectID | undefined = options?.projectId;
    let subjectForServerEmailLog: string = mail.subject;

    const recordInServerEmailLog: (
      isSent: boolean,
      statusMessage: string,
    ) => Promise<void> = async (
      isSent: boolean,
      statusMessage: string,
    ): Promise<void> => {
      await ServerEmailLogRecorder.record({
        isServerSettings: providerConfig === NotificationProviderConfig.Global,
        toEmail: mail.toEmail,
        subject: subjectForServerEmailLog,
        templateType: mail.templateType,
        projectId: projectIdForServerEmailLog,
        isSent: isSent,
        statusMessage: statusMessage,
      });
    };

    if (options && options.projectId) {
      emailLog = new EmailLog();
      emailLog.projectId = options.projectId;
      emailLog.toEmail = mail.toEmail;
      /*
       * A status page's custom subject template can put {{unsubscribeUrl}}
       * in the subject, and the token in that link lets whoever holds it
       * cancel the subscription without signing in. The email log is
       * readable by project members who may not touch subscribers, so it
       * keeps the link with its token redacted (see
       * StatusPageSubscriberUnsubscribe.redactCredentials).
       *
       * And the subject the sender gave for the log, when it gave one
       * (EmailEnvelope.projectLogSubject): an invitation written in the
       * invitee's own language is logged in the inviter's, so the log does
       * not say which addresses had an account, nor what they read (#9897).
       * The server's own email log keeps the subject sent.
       */
      emailLog.subject = StatusPageSubscriberUnsubscribe.redactCredentials(
        MailService.getProjectLogSubject(mail),
      );

      /*
       * Which of OneUptime's emails it was, as the server's email log keeps
       * it (ServerEmailLogWriter): the Users list finds a person's
       * invitation emails by it, to say when the latest was not sent
       * (#9511).
       */
      if (mail.templateType) {
        emailLog.templateType = mail.templateType.slice(
          0,
          ColumnLength.ShortText,
        );
      }

      if (options.emailServer?.id) {
        emailLog.projectSmtpConfigId = options.emailServer?.id;
      }

      if (options.incidentId) {
        emailLog.incidentId = options.incidentId;
      }

      if (options.alertId) {
        emailLog.alertId = options.alertId;
      }

      if (options.monitorId) {
        emailLog.monitorId = options.monitorId;
      }

      if (options.scheduledMaintenanceId) {
        emailLog.scheduledMaintenanceId = options.scheduledMaintenanceId;
      }

      if (options.statusPageId) {
        emailLog.statusPageId = options.statusPageId;
      }

      if (options.statusPageAnnouncementId) {
        emailLog.statusPageAnnouncementId = options.statusPageAnnouncementId;
      }

      if (options.userId) {
        emailLog.userId = options.userId;
      }

      if (options.teamId) {
        emailLog.teamId = options.teamId;
      }

      // Set OnCall-related fields
      if (options.onCallPolicyId) {
        emailLog.onCallDutyPolicyId = options.onCallPolicyId;
      }

      if (options.onCallPolicyEscalationRuleId) {
        emailLog.onCallDutyPolicyEscalationRuleId =
          options.onCallPolicyEscalationRuleId;
      }

      if (options.onCallScheduleId) {
        emailLog.onCallDutyPolicyScheduleId = options.onCallScheduleId;
      }

      /*
       * The on-call page's notification it is sent for, as an SMS's log
       * keeps it: a bounce the server's mail service reports later is
       * written back onto the page (EmailEventRecorder, #13086).
       */
      if (options.userOnCallLogTimelineId) {
        emailLog.userOnCallLogTimelineId = options.userOnCallLogTimelineId;
      }
    }

    // default vars, on the message itself as they always were.
    if (!mail.vars) {
      mail.vars = {};
    }

    if (!mail.vars["year"]) {
      mail.vars["year"] = OneUptimeDate.getCurrentYear().toString();
    }

    try {
      const emailServerType: EmailServerType = await getEmailServerType();

      /*
       * The email as it was asked for, before its body and subject below
       * are the rendered ones: what it is rendered from again, without its
       * images, should a mail service refuse them (sendEvenWithoutImages).
       */
      const envelope: EmailEnvelope = { ...mail };

      /*
       * Rendered as render() renders it, so a preview of an email shows what
       * this sends.
       */
      const rendered: RenderedEmail = await this.render(mail);

      /*
       * A logo an operator uploaded - the installation's own, a status
       * page's - that the email shows by its address goes inside the email
       * in its place (EmailCarriedLogos), made into an image every mail
       * client draws, sized for the header, when it is not one already
       * (EmailLogoImage); a logo that cannot be made stays its address.
       */
      const carried: EmailWithCarriedLogos = await EmailCarriedLogos.carry(
        rendered.body,
        (address: string): Promise<CarriedLogo | null> => {
          return this.readCarriedLogo(address);
        },
      );

      /*
       * Inline images (a screenshot in a description, OneUptime's logo in
       * the header, a logo the email carries) go out as attachments the
       * HTML points at by Content-ID, on every transport below; an email
       * with none is sent exactly as rendered. The whole of it is held to
       * what every mail server takes (EmailSize): screenshots that do not
       * fit are left out, each with a note, and HTML too big on its own is
       * cut, with a note. The logos are never left out.
       */
      const attached: EmailWithinLimit = EmailSize.attachWithinLimit(
        carried.html,
        MAX_EMAIL_BYTES,
        carried.logos,
      );
      const inlineImages: Array<EmailInlineImage> = attached.inlineImages;

      if (attached.wasFitted) {
        logger.warn(
          `An email was more than ${MAX_EMAIL_BYTES} bytes with its images (${rendered.body.length} characters of HTML), and was cut to fit.`,
        );
      }

      mail.body = attached.wasFitted
        ? EmailSize.linkTruncatedTextNotes(
            attached.html,
            EmailSize.getRecordLink(mail.vars),
          )
        : attached.html;
      mail.subject = rendered.subject;
      subjectForServerEmailLog = rendered.subject;

      if (
        (!options || !options.emailServer) &&
        emailServerType === EmailServerType.Sendgrid
      ) {
        dispatch.setProvider(
          NotificationDeliveryProvider.SendGrid,
          NotificationProviderConfig.Global,
        );

        const sendgridConfig: SendGridConfig | null = await getSendgridConfig();

        /*
         * SendGrid picked, and its key, sender or name left blank: nothing
         * can go out. The Email Log row a project's owners read, the on-call
         * log and the error all say so in their words (catch, below) - the
         * server's admin reads what is missing in the Admin Dashboard
         * (ServerChannelSetup).
         */
        if (
          !sendgridConfig ||
          !sendgridConfig.apiKey ||
          !sendgridConfig.fromEmail ||
          !sendgridConfig.fromName
        ) {
          logger.warn(
            "Email is set to go out through SendGrid, but its API key, From Email or From Name is not set in the Admin Dashboard.",
          );

          throw new BadDataException(
            SERVER_EMAIL_NOT_SET_UP_MESSAGE,
          ).asUserError();
        }

        if (emailLog) {
          emailLog.fromEmail = sendgridConfig.fromEmail;
        }

        sentFrom = sendgridConfig.fromEmail.toString();

        const config: SendGridConfig = sendgridConfig;

        hasReachedMailService = true;

        const imagesRefused: Error | null = await this.sendEvenWithoutImages({
          mail: mail,
          envelope: envelope,
          inlineImages: inlineImages,
          isServiceExternal: false,
          send: async (
            message: EmailMessage,
            images: Array<EmailInlineImage>,
          ): Promise<void> => {
            providerMessageId = await new SendGridMailProvider().send(
              message,
              config,
              {
                inlineImages: images,
              },
            );
          },
        });

        dispatch.markSucceeded();

        // The server's own email went out (ServerSendingStatus).
        await ServerSendingOutcomes.recordSucceeded(
          ServerSendingChannel.Email,
          mail.toEmail.toString(),
        );

        await recordInServerEmailLog(
          true,
          this.getSentStatusMessage(imagesRefused),
        );

        await this.recordSent({
          emailLog: emailLog,
          userOnCallLogTimelineId: options?.userOnCallLogTimelineId,
          imagesRefused: imagesRefused,
          providerMessageId: providerMessageId,
        });

        return;
      }

      /*
       * The server's own settings for a provider with an HTTP API of its own
       * (Email Server Type: Amazon SES, Mailgun, Postmark or Resend): sent as
       * a project's config of that provider is, below. Settings left
       * incomplete refuse the email with the field to fill in, and its
       * Email Log row says so.
       */
      const globalProviderTransport: MailTransportType | null =
        this.getGlobalProviderTransport(emailServerType);

      if ((!options || !options.emailServer) && globalProviderTransport) {
        if (!options) {
          options = {};
        }

        options.emailServer = await this.getServerEmailServer(async () => {
          return await getGlobalEmailProviderServer(globalProviderTransport);
        });
      }

      if (
        (!options || !options.emailServer) &&
        emailServerType === EmailServerType.CustomSMTP
      ) {
        if (!options) {
          options = {};
        }

        /*
         * The server's Custom SMTP settings, which nobody may have filled in
         * yet: a fresh self-hosted server has no mail server. The catch
         * below writes the Email Log row in a project owner's words, and the
         * authoritative tag on the error keeps its log line out of the
         * Issues list.
         */
        options.emailServer = await this.getServerEmailServer(
          async (): Promise<EmailServer | null> => {
            return await this.getGlobalSmtpSettings();
          },
        );
      }

      if (options && options.emailServer && emailLog) {
        emailLog.fromEmail = options.emailServer.fromEmail;
      }

      if (!options || !options.emailServer) {
        throw new BadDataException("Email server not found");
      }

      const emailServer: EmailServer = options.emailServer;

      sentFrom = emailServer.fromEmail?.toString();
      const projectId: ObjectID | undefined = options.projectId;
      const timeout: number | undefined = options.timeout;

      dispatch.setProvider(
        NotificationDeliveryMetrics.getMailProvider(
          toMailTransportType(emailServer.transportType),
        ),
        providerConfig,
      );

      hasReachedMailService = true;

      const imagesRefused: Error | null = await this.sendEvenWithoutImages({
        mail: mail,
        envelope: envelope,
        inlineImages: inlineImages,
        /*
         * An SMTP server's limits are the tenant's; what an HTTP API refuses
         * of the attachments OneUptime writes is OneUptime's to fix.
         */
        isServiceExternal:
          toMailTransportType(emailServer.transportType) ===
          MailTransportType.SMTP,
        send: async (
          message: EmailMessage,
          images: Array<EmailInlineImage>,
        ): Promise<void> => {
          providerMessageId = await this.transportMail(message, {
            emailServer: emailServer,
            projectId: projectId,
            timeout: timeout,
            inlineImages: images,
          });
        },
      });

      dispatch.markSucceeded();

      // The server's own email went out (ServerSendingStatus).
      if (providerConfig === NotificationProviderConfig.Global) {
        await ServerSendingOutcomes.recordSucceeded(
          ServerSendingChannel.Email,
          mail.toEmail.toString(),
        );
      }

      // Or the project's own mail server took it (ProjectSendingStatus, #12937).
      if (providerConfig === NotificationProviderConfig.Project) {
        await ProjectSendingOutcomes.recordEmailSucceeded({
          projectId: projectId,
          smtpConfigId: emailServer.id,
        });
      }

      await recordInServerEmailLog(
        true,
        this.getSentStatusMessage(imagesRefused),
      );

      await this.recordSent({
        emailLog: emailLog,
        userOnCallLogTimelineId: options.userOnCallLogTimelineId,
        imagesRefused: imagesRefused,
        providerMessageId:
          providerConfig === NotificationProviderConfig.Global
            ? providerMessageId
            : null,
      });
    } catch (err: any) {
      let message: string | undefined = err.message;

      if (message === "Unexpected socket close") {
        message =
          "Email failed to send. Unexpected socket close. This could mean various things, such as your SMTP server is unreachble, username and password is incorrect, your SMTP server is not configured to accept connections from this IP address, or TLS/SSL is not configured correctly, or ports are not configured correctly.";
      }

      if (!message) {
        message = "Email failed to send. Unknown error.";
      }

      /*
       * What the mail service said, as the log rows hold it
       * (EmailStatusMessage): a longer message would be refused by the
       * database, and the refusal would be lost with the row. The error
       * itself is thrown as it is.
       */
      const statusMessage: string = toEmailStatusMessage(message);

      /*
       * The server's own mail server or provider refused it, or was not
       * reached: the server's email is failing (ServerSendingStatus), and
       * its admin is told. Never for a project's own mail server, whose
       * failures are the project's, nor for an email that never got that
       * far - settings left blank are "not set up", read from the settings.
       */
      if (
        hasReachedMailService &&
        providerConfig === NotificationProviderConfig.Global
      ) {
        /*
         * Whose problem it is (#9217): one recipient's - an address that
         * does not exist, one an Amazon SES sandbox has not verified - is
         * kept with that recipient, and the server's email is not said to
         * fail for it; the settings', the connection's or the sender's is.
         */
        const recipient: string = mail.toEmail.toString();

        await ServerSendingOutcomes.recordFailed(
          ServerSendingChannel.Email,
          statusMessage,
          {
            scope: EmailSendFailure.classify(
              EmailSendFailure.readError(err, {
                fromEmail: sentFrom,
                toEmail: recipient,
              }),
            ),
            recipient: recipient,
          },
        );
      }

      /*
       * The project's own mail server or provider refused it, or was not
       * reached: written on that config, for its owners
       * (ProjectSendingStatus, #12937), whose problem it is worked out as
       * for the server's - an address that does not exist is not the
       * config's.
       */
      if (
        hasReachedMailService &&
        providerConfig === NotificationProviderConfig.Project
      ) {
        await ProjectSendingOutcomes.recordEmailFailed({
          projectId: options?.projectId,
          smtpConfigId: options?.emailServer?.id,
          reason: statusMessage,
          scope: EmailSendFailure.classify(
            EmailSendFailure.readError(err, {
              fromEmail: sentFrom,
              toEmail: mail.toEmail.toString(),
            }),
          ),
        });
      }

      logger.error(err);
      // Over Sending only, as the email that went is (recordSendResult).
      if (options?.userOnCallLogTimelineId) {
        await recordSendResult({
          userOnCallLogTimelineId: options.userOnCallLogTimelineId,
          isSent: false,
          statusMessage: statusMessage,
        });
      }

      await recordInServerEmailLog(false, statusMessage);

      if (emailLog) {
        emailLog.status = MailStatus.Error;
        emailLog.statusMessage = statusMessage;

        await EmailLogService.create({
          data: emailLog,
          props: {
            isRoot: true,
          },
        });
      }

      throw err;
    }
  }

  /*
   * The subject a project's email log keeps of an email (before its
   * credentials are redacted): the one its sender gave for the log
   * (EmailEnvelope.projectLogSubject, #9897), else the one sent.
   */
  public static getProjectLogSubject(mail: EmailEnvelope): string {
    const projectLogSubject: string | undefined = mail.projectLogSubject;

    return typeof projectLogSubject === "string" && projectLogSubject.trim()
      ? projectLogSubject
      : mail.subject;
  }

  // What an email that went says of itself, with or without its images.
  private static getSentStatusMessage(imagesRefused: Error | null): string {
    return imagesRefused
      ? getSentWithoutImagesStatusMessage(imagesRefused.message)
      : EMAIL_SENT_STATUS_MESSAGE;
  }

  /*
   * An email that went: its Email Log row and its on-call timeline entry say
   * so - and, when it went without its images, that it did and why.
   */
  private static async recordSent(data: {
    emailLog: EmailLog | undefined;
    userOnCallLogTimelineId: ObjectID | undefined;
    imagesRefused: Error | null;
    // The id the server's own mail service gave the email (#12950).
    providerMessageId: string | null;
  }): Promise<void> {
    const statusMessage: string = this.getSentStatusMessage(data.imagesRefused);

    if (data.emailLog) {
      data.emailLog.status = MailStatus.Success;
      data.emailLog.statusMessage = statusMessage;

      if (data.providerMessageId) {
        data.emailLog.providerMessageId = data.providerMessageId;
      }

      await EmailLogService.create({
        data: data.emailLog,
        props: {
          isRoot: true,
        },
      });
    }

    if (data.userOnCallLogTimelineId) {
      await this.updateUserNotificationLogTimelineAsSent(
        data.userOnCallLogTimelineId,
        statusMessage,
      );
    }
  }

  public static async cleanup(): Promise<void> {
    await TransporterPool.cleanup();
  }
}
