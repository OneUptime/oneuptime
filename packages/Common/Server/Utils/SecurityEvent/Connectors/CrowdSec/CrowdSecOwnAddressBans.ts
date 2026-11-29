import SecurityCase from "../../../../../Models/DatabaseModels/SecurityCase";
import { SecurityCaseFeedEventType } from "../../../../../Models/DatabaseModels/SecurityCaseFeed";
import SecurityDetection from "../../../../../Models/DatabaseModels/SecurityDetection";
import SecurityEventConnection from "../../../../../Models/DatabaseModels/SecurityEventConnection";
import { Orange500 } from "../../../../../Types/BrandColors";
import BadDataException from "../../../../../Types/Exception/BadDataException";
import { JSONObject, JSONValue } from "../../../../../Types/JSON";
import ObjectID from "../../../../../Types/ObjectID";
import SecurityDetectionSource from "../../../../../Types/SecurityCase/SecurityDetectionSource";
import {
  SecurityEntity,
  SecurityEntityType,
} from "../../../../../Types/SecurityCase/SecurityEntity";
import { SecurityBlocklistFeedEntry } from "../../../../../Types/SecurityBlocklist/SecurityBlocklistFeed";
import {
  SECURITY_PROTECTED_RECORD_SOURCES,
  SecurityAddressProtection,
  SecurityProtectedAddressSource,
  describeSecurityAddressProtection,
} from "../../../../../Types/SecurityBlocklist/SecurityProtectedAddress";
import { isBlockingTurnedOn } from "../../../../../Types/SecurityEvent/Connectors/SecurityEventConnectorCatalog";
import SecurityEventConnectorProvider from "../../../../../Types/SecurityEvent/Connectors/SecurityEventConnectorProvider";
import {
  CROWDSEC_DECISION_BAN,
  CROWDSEC_DECISION_CAPTCHA,
  CrowdSecScope,
} from "../../../../../Types/SecurityEvent/CrowdSec/CrowdSecDecisions";
import {
  CROWDSEC_OWN_ADDRESS_ATTRIBUTE,
  CROWDSEC_OWN_ADDRESS_REASON_ATTRIBUTE,
  CROWDSEC_OWN_ADDRESS_RULE_NAME,
  CROWDSEC_OWN_ADDRESS_SOURCE_ATTRIBUTE,
  getCrowdSecAllowlistAddCommand,
  getCrowdSecAllowlistCreateCommand,
  getCrowdSecLiftCommand,
} from "../../../../../Types/SecurityEvent/CrowdSec/CrowdSecOwnAddress";
import NormalizedSecurityEvent from "../../../../../Types/SecurityEvent/NormalizedSecurityEvent";
import OcsfSeverity from "../../../../../Types/SecurityEvent/OcsfSeverity";
import FeedMarkdown, {
  MarkdownText,
  MarkdownValue,
  mdText,
} from "../../../../../Utils/Markdown/FeedMarkdown";
import NetworkAddressBlockUtil, {
  NetworkAddressBlock,
} from "../../../../../Utils/NetworkTraffic/NetworkAddressBlock";
import {
  CROWDSEC_ALERT_TYPE_ATTRIBUTE,
  CrowdSecAlertType,
} from "../../../../../Utils/SecurityEvent/Connectors/CrowdSecNormalizer";
import SecurityCaseFeedService from "../../../../Services/SecurityCaseFeedService";
import SecurityCaseService from "../../../../Services/SecurityCaseService";
import SecurityDetectionService from "../../../../Services/SecurityDetectionService";
import SecurityEventConnectionService from "../../../../Services/SecurityEventConnectionService";
import DataSourceHttpFetch from "../../../DataSource/HttpFetch";
import logger from "../../../Logger";
import SecurityAutomaticResponseOwners from "../../../SecurityAutomaticResponse/SecurityAutomaticResponseOwners";
import SecurityBlocklistFeedProtection, {
  SecurityBlocklistFeedProtectionCheck,
} from "../../../SecurityBlocklist/SecurityBlocklistFeedProtection";
import SecurityCaseIngest, {
  SecurityCaseIngestResult,
  SecurityDetectionSignal,
} from "../../../SecurityCase/SecurityCaseIngest";
import { getMatchedEventsOfStoredRow } from "../../../SecurityCase/SecurityDetectionMatchedEventsReader";
import CrowdSecLapiClient, {
  CrowdSecHeldDecision,
} from "../../Response/CrowdSecLapiClient";
import { ConnectorTransport } from "../Types";
import CrowdSecConnector, { CrowdSecLapiSettings } from "./CrowdSecConnector";

/*
 * WHEN CROWDSEC BANS ONE OF THE PROJECT'S OWN ADDRESSES (#11519).
 *
 * OneUptime never blocks an address the project trusts as its own, in
 * CrowdSec or anywhere (SecurityProtectedAddresses). CrowdSec makes its own
 * decisions, though: a scenario that fires on traffic the project's own
 * proxy forwards bans the proxy's address, and every bouncer that reads its
 * Local API cuts off everyone behind it. That arrived as a Detection
 * Finding like any other, and nothing said the address was the project's.
 *
 * Now, as CrowdSec's alerts arrive (PushedConnectionAlerts):
 *
 *   - each decision in force they hold on an address or a range - not a
 *     simulated one, not OneUptime's own ban back, not the test alert - is
 *     held to everything the project protects, as a blocklist feed holds
 *     its entries (SecurityBlocklistFeedProtection: read whole, kept a
 *     minute). A range that is merely not on the internet is not the
 *     project's own: a private address is, only where one of its records
 *     names it (a Trusted Proxy, a host, a load balancer);
 *   - the finding says so plainly: its message leads with it, and its
 *     attributes name the address, what protects it and why;
 *   - a case of its own opens at once, whatever the connection's Open
 *     Cases From, High, saying what CrowdSec did, what the address is, and
 *     the fix - its Response Plan lifts the ban in one click where the
 *     connection may change CrowdSec, and gives the commands to allowlist
 *     the address there so CrowdSec never bans it again. Repeats while it
 *     is open join it (grouped on the address);
 *   - the project's security owners - its Security Admins, or its Project
 *     Owners - are emailed when such a case opens, with a link to it.
 *
 * A record that protects an address is never named, only that it is the
 * project's own (as a held-back block's row says it): everyone who reads
 * the finding or the case reads it, and may not read that record.
 *
 * Lifting the ban (lift) ends CrowdSec's decisions on exactly that address
 * or range, whoever made them, through the connection's Local API - only
 * where Block addresses with CrowdSec is on, the connection's leave to
 * change CrowdSec, and only of one of the project's own addresses.
 */

// The most decisions read of one alert.
const DECISIONS_PER_ALERT: number = 50;

// How a finding names it, first.
export const CROWDSEC_OWN_ADDRESS_MESSAGE_PREFIX: string = "CrowdSec";

// The test seam for the transport a lift signs in through.
let transport: ConnectorTransport = DataSourceHttpFetch.fetch;

export function setCrowdSecOwnAddressTransportForTests(
  replacement: ConnectorTransport,
): void {
  transport = replacement;
}

export function resetCrowdSecOwnAddressTransportForTests(): void {
  transport = DataSourceHttpFetch.fetch;
}

// One decision of an alert, as its event keeps it (CrowdSecNormalizer's crowdsec.decisions.N.*).
export interface CrowdSecEventDecision {
  type: string;
  scope: string;
  value: string;
  origin: string;
  scenario: string;
  duration: string;
}

// A decision CrowdSec holds on one of the project's own addresses.
export interface CrowdSecOwnAddressBan {
  event: NormalizedSecurityEvent;
  decision: CrowdSecEventDecision;
  // The address or range, as blocks write it.
  value: string;
  scope: CrowdSecScope.Ip | CrowdSecScope.Range;
  // What protects it, its record never named.
  protection: SecurityAddressProtection;
  // That, as a sentence: "203.0.113.10 is on your Trusted Proxies: ...".
  reason: string;
}

function attribute(event: NormalizedSecurityEvent, key: string): string {
  const value: JSONValue | undefined = (event.attributes as JSONObject)[key];

  return typeof value === "string" ? value.trim() : "";
}

// The decisions an event's alert held, as the normalizer kept them.
export function readCrowdSecEventDecisions(
  event: NormalizedSecurityEvent,
): Array<CrowdSecEventDecision> {
  const decisions: Array<CrowdSecEventDecision> = [];

  for (let index: number = 0; index < DECISIONS_PER_ALERT; index++) {
    const prefix: string = `crowdsec.decisions.${index}`;
    const value: string = attribute(event, `${prefix}.value`);
    const type: string = attribute(event, `${prefix}.type`);

    if (!value && !type) {
      break;
    }

    decisions.push({
      type,
      scope: attribute(event, `${prefix}.scope`),
      value,
      origin: attribute(event, `${prefix}.origin`),
      scenario: attribute(event, `${prefix}.scenario`),
      duration: attribute(event, `${prefix}.duration`),
    });
  }

  return decisions;
}

/*
 * The decisions of an event that hold an address or a range in force: a
 * CrowdSec alert's, not simulated, not OneUptime's own ban back nor the
 * test alert's, and not one that had ended.
 */
export function readCrowdSecDecisionsInForce(
  event: NormalizedSecurityEvent,
): Array<{
  decision: CrowdSecEventDecision;
  block: NetworkAddressBlock;
  scope: CrowdSecScope.Ip | CrowdSecScope.Range;
}> {
  const alertType: string = attribute(event, CROWDSEC_ALERT_TYPE_ATTRIBUTE);

  if (
    !alertType ||
    alertType === CrowdSecAlertType.OneUptime ||
    alertType === CrowdSecAlertType.Test ||
    attribute(event, "crowdsec.simulated") === "true"
  ) {
    return [];
  }

  const held: Array<{
    decision: CrowdSecEventDecision;
    block: NetworkAddressBlock;
    scope: CrowdSecScope.Ip | CrowdSecScope.Range;
  }> = [];

  for (const decision of readCrowdSecEventDecisions(event)) {
    const scope: string = decision.scope.toLowerCase();

    if (
      (scope !== "ip" && scope !== "range") ||
      decision.duration.startsWith("-")
    ) {
      continue;
    }

    const block: NetworkAddressBlock | null = NetworkAddressBlockUtil.parse(
      decision.value,
    );

    if (block) {
      held.push({
        decision,
        block,
        scope: scope === "ip" ? CrowdSecScope.Ip : CrowdSecScope.Range,
      });
    }
  }

  return held;
}

/*
 * What protects it, as everyone who reads the finding may read it: a
 * record's name, kind and place left out, as a held-back block's row
 * leaves them (#10640).
 */
export function withoutRecordNames(
  protection: SecurityAddressProtection,
): SecurityAddressProtection {
  return SECURITY_PROTECTED_RECORD_SOURCES.includes(protection.source)
    ? { ...protection, name: undefined, kind: undefined, where: undefined }
    : protection;
}

// What CrowdSec did, as a verb: "banned", "challenged", or what a custom type did.
export function getCrowdSecDecisionVerb(type: string): string {
  const read: string = (type || "").toLowerCase();

  if (read === CROWDSEC_DECISION_BAN) {
    return "banned";
  }

  if (read === CROWDSEC_DECISION_CAPTCHA) {
    return "challenged";
  }

  return "acted on";
}

// The case's title: "CrowdSec banned your own address 203.0.113.10".
export function getCrowdSecOwnAddressTitle(ban: {
  decision: { type: string };
  value: string;
}): string {
  return `CrowdSec ${getCrowdSecDecisionVerb(ban.decision.type)} your own address ${ban.value}`;
}

// "crowdsecurity/http-probing, for 4h" - what the decision was, as CrowdSec said it.
function describeDecision(decision: CrowdSecEventDecision): string {
  const parts: Array<string> = [];

  if (decision.scenario) {
    parts.push(decision.scenario);
  }

  if (decision.duration) {
    parts.push(`for ${decision.duration}`);
  }

  return parts.join(", ");
}

/*
 * What the case says (Markdown, as OneUptime writes a case's words): what
 * CrowdSec did, what the address is, and the fix.
 */
export function getCrowdSecOwnAddressMarkdown(data: {
  ban: CrowdSecOwnAddressBan;
  connectionName: string;
  canLift: boolean;
}): MarkdownText {
  const { ban } = data;
  const done: string = describeDecision(ban.decision);
  const lift: string | null = getCrowdSecLiftCommand(ban.value);
  const add: string | null = getCrowdSecAllowlistAddCommand(ban.value);
  const parts: Array<MarkdownValue> = [
    mdText`CrowdSec **${getCrowdSecDecisionVerb(ban.decision.type)} ${ban.value}**, one of your own addresses, and sent its alert through the connection **${data.connectionName}**${done ? mdText` (${FeedMarkdown.code(done)})` : ""}.`,
    mdText`${ban.reason}`,
    mdText`OneUptime never blocks this address, but CrowdSec makes its own decisions: every bouncer that reads its Local API turns it away until the decision ends.`,
    data.canLift
      ? mdText`**Lift the ban now** with Lift CrowdSec's Ban on this case's Response Plan, or on the CrowdSec host:`
      : mdText`**Lift the ban now** on the CrowdSec host:`,
  ];

  if (lift) {
    parts.push(FeedMarkdown.code(lift));
  }

  parts.push(
    mdText`**Keep CrowdSec from banning it again**: allowlist it on the CrowdSec host (CrowdSec 1.6.8 and later), which also lifts its decisions on it at once. Make the allowlist once, then add the address:`,
  );

  if (add) {
    parts.push(
      FeedMarkdown.join(
        [
          FeedMarkdown.code(getCrowdSecAllowlistCreateCommand()),
          FeedMarkdown.code(add),
        ],
        "\n\n",
      ),
    );
  }

  if (ban.protection.source === SecurityProtectedAddressSource.TrustedProxy) {
    parts.push(
      mdText`A proxy's address is banned when CrowdSec reads its requests as the proxy's own: have the web server behind it log each request's client address (its X-Forwarded-For), so CrowdSec judges the client.`,
    );
  }

  return FeedMarkdown.join(parts, "\n\n");
}

export default class CrowdSecOwnAddressBans {
  /*
   * The decisions in force CrowdSec's alerts hold on the project's own
   * addresses. None when what the project protects cannot be read now:
   * nothing is said rather than something wrong. Never throws.
   */
  public static async find(data: {
    projectId: ObjectID;
    events: ReadonlyArray<NormalizedSecurityEvent>;
    now?: Date | undefined;
  }): Promise<Array<CrowdSecOwnAddressBan>> {
    const held: Array<{
      event: NormalizedSecurityEvent;
      decision: CrowdSecEventDecision;
      block: NetworkAddressBlock;
      scope: CrowdSecScope.Ip | CrowdSecScope.Range;
    }> = [];
    const entries: Map<string, SecurityBlocklistFeedEntry> = new Map();

    for (const event of data.events) {
      for (const one of readCrowdSecDecisionsInForce(event)) {
        held.push({ event, ...one });

        if (!entries.has(one.block.text)) {
          entries.set(one.block.text, {
            value: one.block.text,
            family: one.block.family,
            block: one.block,
            comment: "",
          });
        }
      }
    }

    if (entries.size === 0) {
      return [];
    }

    let check: SecurityBlocklistFeedProtectionCheck;

    try {
      check = await SecurityBlocklistFeedProtection.check({
        projectId: data.projectId,
        entries: Array.from(entries.values()),
        now: data.now || new Date(),
        // Not on the internet is not the project's own: only a record of it says so.
        excludedSources: [SecurityProtectedAddressSource.LocalRange],
      });
    } catch (error) {
      logger.warn(
        `CrowdSecOwnAddressBans: could not check CrowdSec's decisions against project ${data.projectId.toString()}'s own addresses: ${String(error)}`,
      );
      return [];
    }

    if (!check.isReadable) {
      logger.warn(
        `CrowdSecOwnAddressBans: what project ${data.projectId.toString()} protects could not be read, so CrowdSec's decisions were not checked against it.`,
      );
      return [];
    }

    const protections: Map<string, SecurityAddressProtection> = new Map();

    for (const withheld of check.withheld) {
      protections.set(withheld.entry.value, withheld.protection);
    }

    const bans: Array<CrowdSecOwnAddressBan> = [];

    for (const one of held) {
      const found: SecurityAddressProtection | undefined = protections.get(
        one.block.text,
      );

      if (!found) {
        continue;
      }

      const protection: SecurityAddressProtection = withoutRecordNames(found);

      bans.push({
        event: one.event,
        decision: one.decision,
        value: one.block.text,
        scope: one.scope,
        protection,
        reason: describeSecurityAddressProtection({
          value: one.block.text,
          protection,
        }),
      });
    }

    return bans;
  }

  /*
   * Says so on each finding, before it is stored: its message leads with
   * it, and its attributes name the address, what protects it and why.
   */
  public static markFindings(bans: ReadonlyArray<CrowdSecOwnAddressBan>): void {
    const byEvent: Map<
      NormalizedSecurityEvent,
      Array<CrowdSecOwnAddressBan>
    > = new Map();

    for (const ban of bans) {
      byEvent.set(ban.event, [...(byEvent.get(ban.event) || []), ban]);
    }

    for (const [event, own] of byEvent) {
      const first: CrowdSecOwnAddressBan = own[0]!;
      const values: Array<string> = Array.from(
        new Set(
          own.map((ban: CrowdSecOwnAddressBan): string => {
            return ban.value;
          }),
        ),
      );

      event.attributes[CROWDSEC_OWN_ADDRESS_ATTRIBUTE] = values.join(",");
      event.attributes[CROWDSEC_OWN_ADDRESS_SOURCE_ATTRIBUTE] =
        first.protection.source;
      event.attributes[CROWDSEC_OWN_ADDRESS_REASON_ATTRIBUTE] = first.reason;
      event.message =
        `${getCrowdSecOwnAddressTitle(first)}. ${first.reason} ${event.message ? `(${event.message})` : ""}`.trim();
    }
  }

  // The detection that opens the address's case, or joins it while it is open.
  public static toSignal(data: {
    projectId: ObjectID;
    connection: SecurityEventConnection;
    ban: CrowdSecOwnAddressBan;
    canLift: boolean;
    storedRow?: JSONObject | undefined;
  }): SecurityDetectionSignal {
    const { ban } = data;
    const connectionId: string = data.connection.id?.toString() || "";
    const entities: Array<SecurityEntity> =
      NetworkAddressBlockUtil.isSingleAddress(
        NetworkAddressBlockUtil.parse(ban.value)!,
      )
        ? [{ type: SecurityEntityType.IpAddress, value: ban.value }]
        : [];

    return {
      projectId: data.projectId,
      source: SecurityDetectionSource.ConnectedProduct,
      // One alert's decision on one address is one detection, however often it is sent.
      fingerprint: `connection:${connectionId}:${ban.event.eventUid}:own-address:${ban.value}`,
      title: getCrowdSecOwnAddressTitle(ban),
      description: getCrowdSecOwnAddressMarkdown({
        ban,
        connectionName: data.connection.name || "CrowdSec",
        canLift: data.canLift,
      }).toString(),
      // Everyone behind the address is cut off: never left below the connection's Open Cases From.
      severity: OcsfSeverity.High,
      eventCount: 1,
      groupValue: ban.value,
      entities,
      mitreTactics: [],
      mitreTechniques: [],
      ruleName: CROWDSEC_OWN_ADDRESS_RULE_NAME,
      securityEventConnectionId: data.connection.id || undefined,
      sampleMessage: ban.event.message || undefined,
      eventUid: ban.event.eventUid,
      matchedEvents: data.storedRow
        ? getMatchedEventsOfStoredRow(data.storedRow) || undefined
        : undefined,
      seenAt: ban.event.time,
    };
  }

  /*
   * Opens (or joins) each address's case, and tells the project's security
   * owners of each case it opened. How many cases it opened. Never throws:
   * the alerts are stored already.
   */
  public static async record(data: {
    projectId: ObjectID;
    connection: SecurityEventConnection;
    bans: ReadonlyArray<CrowdSecOwnAddressBan>;
    rows: ReadonlyArray<JSONObject>;
  }): Promise<number> {
    if (data.bans.length === 0 || !data.connection.id) {
      return 0;
    }

    let opened: number = 0;

    try {
      const canLift: boolean = await this.canLiftThrough(data.connection.id);
      const rowsByUid: Map<string, JSONObject> = new Map();

      for (const row of data.rows) {
        const uid: unknown = row["eventUid"];

        if (typeof uid === "string" && !rowsByUid.has(uid)) {
          rowsByUid.set(uid, row);
        }
      }

      for (const ban of data.bans) {
        const signal: SecurityDetectionSignal = this.toSignal({
          projectId: data.projectId,
          connection: data.connection,
          ban,
          canLift,
          storedRow: rowsByUid.get(ban.event.eventUid),
        });
        const result: SecurityCaseIngestResult =
          await SecurityCaseIngest.recordDetections([signal]);

        if (result.casesOpened > 0) {
          opened += result.casesOpened;
          await this.tellOwners({
            projectId: data.projectId,
            connection: data.connection,
            ban,
            signal,
            canLift,
          });
        }
      }
    } catch (error) {
      logger.error(
        `CrowdSecOwnAddressBans: could not open the cases of connection ${data.connection.id.toString()}'s bans of the project's own addresses:`,
      );
      logger.error(error);
    }

    return opened;
  }

  /*
   * Lifts CrowdSec's ban of one of the project's own addresses (#11519):
   * ends every decision in force on exactly that address or range, whoever
   * made it, through the connection's Local API - and says so on the case,
   * when one is named. Refused, saying what to do instead, where the
   * connection may not change CrowdSec or the address is not the project's
   * own. How many decisions were ended.
   */
  public static async lift(data: {
    projectId: ObjectID;
    connectionId: ObjectID;
    value: string;
    securityCaseId?: ObjectID | undefined;
    userId?: ObjectID | undefined;
    now?: Date | undefined;
  }): Promise<{ ended: number }> {
    const block: NetworkAddressBlock | null = NetworkAddressBlockUtil.parse(
      data.value,
    );

    if (!block) {
      throw new BadDataException(
        "Name the address or range whose CrowdSec ban to lift, such as 203.0.113.10.",
      );
    }

    const byHand: string = getCrowdSecLiftCommand(block.text) || "";
    const connection: SecurityEventConnection | null =
      await SecurityEventConnectionService.findOneBy({
        query: { _id: data.connectionId, projectId: data.projectId },
        select: {
          _id: true,
          projectId: true,
          name: true,
          provider: true,
          config: true,
          secrets: true,
          alertingOnly: true,
        },
        props: { isRoot: true },
      });

    if (
      !connection ||
      connection.provider !== SecurityEventConnectorProvider.CrowdSec
    ) {
      throw new BadDataException(
        "This project has no CrowdSec connection of that ID. Lift the ban from the case of the connection that sent its alert.",
      );
    }

    if (!isBlockingTurnedOn(connection.config)) {
      throw new BadDataException(
        `OneUptime changes CrowdSec through a connection only while its Block addresses with CrowdSec is on. Turn it on, or lift the ban on the CrowdSec host: ${byHand}`,
      );
    }

    const lapi: CrowdSecLapiSettings | null =
      CrowdSecConnector.readLapiSettings(
        await SecurityEventConnectionService.getConnectorSettings(connection),
      );

    if (!lapi) {
      throw new BadDataException(
        `This CrowdSec connection has no Local API to lift the ban through. Lift it on the CrowdSec host: ${byHand}`,
      );
    }

    const check: SecurityBlocklistFeedProtectionCheck =
      await SecurityBlocklistFeedProtection.check({
        projectId: data.projectId,
        entries: [
          { value: block.text, family: block.family, block, comment: "" },
        ],
        now: data.now || new Date(),
        excludedSources: [SecurityProtectedAddressSource.LocalRange],
      });

    if (!check.isReadable) {
      throw new BadDataException(
        "OneUptime could not check that this address is one of your own, so it did not lift the ban. Try again in a minute.",
      );
    }

    if (check.withheld.length === 0) {
      throw new BadDataException(
        `OneUptime lifts CrowdSec's bans of your own addresses only, and ${block.text} is not one of them. Lift it on the CrowdSec host: ${byHand}`,
      );
    }

    const client: CrowdSecLapiClient = CrowdSecConnector.buildClientFor(
      lapi,
      transport,
    );
    const found: Array<CrowdSecHeldDecision> = await client.findDecisionsOn({
      scope: NetworkAddressBlockUtil.isSingleAddress(block)
        ? CrowdSecScope.Ip
        : CrowdSecScope.Range,
      value: block.text,
    });

    for (const decision of found) {
      await client.deleteDecision(decision.id);
    }

    if (data.securityCaseId) {
      await this.sayLifted({
        projectId: data.projectId,
        securityCaseId: data.securityCaseId,
        connection,
        value: block.text,
        ended: found.length,
        userId: data.userId,
      });
    }

    return { ended: found.length };
  }

  // Whether the connection may change CrowdSec: what lifting a ban in one click takes.
  private static async canLiftThrough(
    connectionId: ObjectID,
  ): Promise<boolean> {
    const connection: SecurityEventConnection | null =
      await SecurityEventConnectionService.findOneById({
        id: connectionId,
        select: { config: true },
        props: { isRoot: true },
      });

    return isBlockingTurnedOn(connection?.config);
  }

  private static async sayLifted(data: {
    projectId: ObjectID;
    securityCaseId: ObjectID;
    connection: SecurityEventConnection;
    value: string;
    ended: number;
    userId?: ObjectID | undefined;
  }): Promise<void> {
    const securityCase: SecurityCase | null =
      await SecurityCaseService.findOneBy({
        query: { _id: data.securityCaseId, projectId: data.projectId },
        select: { _id: true },
        props: { isRoot: true },
      });

    if (!securityCase) {
      return;
    }

    await SecurityCaseFeedService.createSecurityCaseFeedItem({
      projectId: data.projectId,
      securityCaseId: data.securityCaseId,
      feedInfoInMarkdown: (data.ended > 0
        ? mdText`Lifted CrowdSec's ban of ${FeedMarkdown.code(data.value)} through the connection **${data.connection.name || "CrowdSec"}**: ${String(data.ended)} ${data.ended === 1 ? "decision" : "decisions"} ended.`
        : mdText`CrowdSec held no decision on ${FeedMarkdown.code(data.value)} any more, through the connection **${data.connection.name || "CrowdSec"}**: nothing to lift.`
      ).toString(),
      eventType: SecurityCaseFeedEventType.ResponseAction,
      displayColor: Orange500,
      userId: data.userId,
    });
  }

  private static async tellOwners(data: {
    projectId: ObjectID;
    connection: SecurityEventConnection;
    ban: CrowdSecOwnAddressBan;
    signal: SecurityDetectionSignal;
    canLift: boolean;
  }): Promise<void> {
    const detection: SecurityDetection | null =
      await SecurityDetectionService.findOneBy({
        query: {
          projectId: data.projectId,
          fingerprint: data.signal.fingerprint,
        },
        select: { securityCaseId: true },
        props: { isRoot: true },
      });
    const caseUrl: string | null = detection?.securityCaseId
      ? (
          await SecurityCaseService.getCaseLinkInDashboard(
            data.projectId,
            detection.securityCaseId,
          )
        ).toString()
      : null;

    const parts: Array<MarkdownValue> = [
      getCrowdSecOwnAddressMarkdown({
        ban: data.ban,
        connectionName: data.connection.name || "CrowdSec",
        canLift: data.canLift,
      }),
    ];

    if (caseUrl) {
      parts.unshift(FeedMarkdown.link("Open the case", caseUrl));
    }

    await SecurityAutomaticResponseOwners.tell({
      projectId: data.projectId,
      subject: getCrowdSecOwnAddressTitle(data.ban),
      messageInMarkdown: FeedMarkdown.join(parts, "\n\n").toString(),
    });
  }
}
