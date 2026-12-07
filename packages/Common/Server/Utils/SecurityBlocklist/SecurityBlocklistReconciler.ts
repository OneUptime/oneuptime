import SecurityBlock from "../../../Models/DatabaseModels/SecurityBlock";
import SecurityBlockEnforcement from "../../../Models/DatabaseModels/SecurityBlockEnforcement";
import Semaphore, { SemaphoreMutex } from "../../Infrastructure/Semaphore";
import SecurityBlockEnforcementService from "../../Services/SecurityBlockEnforcementService";
import SecurityBlockService from "../../Services/SecurityBlockService";
import logger from "../Logger";
import CaptureSpan from "../Telemetry/CaptureSpan";
import SecurityBlockDestination, {
  SECURITY_BLOCKLIST_LOCK_NAMESPACE,
  SecurityBlockCapacity,
  SecurityBlockEntry,
  SecurityBlockHeldItem,
  SecurityBlockSupport,
  SecurityBlockEndMove,
  SecurityBlockWriteResult,
  isSecurityBlockForDestination,
} from "./SecurityBlockDestination";
import SecurityBlockDestinations, {
  SecurityBlockDestinationsFound,
} from "./SecurityBlockDestinations";
import SecurityBlocklistFeedProtection, {
  SecurityBlocklistFeedProtectionCheck,
} from "./SecurityBlocklistFeedProtection";
import SecurityBlocklistJobs from "./SecurityBlocklistJobs";
import SecurityBlockTimeline, {
  blockEnforcedMarkdown,
  blockNotAppliedMarkdown,
} from "./SecurityBlockTimeline";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import PartialEntity from "../../../Types/Database/PartialEntity";
import OneUptimeDate from "../../../Types/Date";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import {
  SecurityBlockAction,
  SecurityBlockIndicatorType,
  SecurityBlockState,
  SecurityBlockValue,
  getSecurityBlockValueKey,
  isSecurityBlockInForce,
  readSecurityBlockValue,
} from "../../../Types/SecurityBlocklist/SecurityBlock";
import {
  SecurityBlockChallengeDestination,
  getSecurityBlockActionAt,
} from "../../../Types/SecurityBlocklist/SecurityBlockChallenge";
import {
  SecurityBlockEnforcementState,
  getSecurityBlockEnforcementConfirmedAt,
} from "../../../Types/SecurityBlocklist/SecurityBlockEnforcement";
import { SecurityBlocklistFeedEntry } from "../../../Types/SecurityBlocklist/SecurityBlocklistFeed";
import {
  SECURITY_PROTECTED_RECORD_SOURCES,
  SecurityAddressProtection,
} from "../../../Types/SecurityBlocklist/SecurityProtectedAddress";
import {
  SECURITY_BLOCK_REASON_FRAMES,
  SecurityBlockReason,
  fillSecurityBlockReason,
  frameSecurityBlockFailure,
  frameSecurityBlockReason,
  readSecurityBlockReason,
  securityBlockHeldBackReason,
  securityBlockReason,
  toSecurityBlockReasonJson,
} from "../../../Types/SecurityBlocklist/SecurityBlockReason";

/*
 * KEEPS THE BLOCKLIST TRUE AT EVERY DESTINATION (#10338).
 *
 * The project's active blocks are what every destination should hold; the
 * reconciler makes it so, the way a Kubernetes controller keeps a resource,
 * on every pass - as soon as anything about the blocklist changes
 * (SecurityBlocklistJobs), and when something is due (#12162: a retry, a
 * read-back every five minutes, the sweep's every ten; see queueDueProjects)
 * - for each destination in turn:
 *
 *   1. it takes the destination's lock, so one reconciler at a time writes
 *      it (a destination busy with another pass is tried again a minute
 *      later);
 *   2. it reads what the destination holds of OneUptime's (readBack) and
 *      how much it holds (capacity);
 *   3. it removes what no active block wants any more - a lifted or expired
 *      block's item - and adds what the active blocks want and it does not
 *      hold: a new block, or one someone removed at the provider (drift);
 *   4. it reads the destination back, and records on each block's
 *      enforcement row what it found: Applied, with when it was confirmed;
 *      Pending; Failed, with why; Removing; Removed.
 *
 * It never touches what OneUptime did not add: it removes only what the
 * destination's readBack() returned, which is OneUptime's own lists' and
 * rules' items alone (SecurityBlockDestination).
 *
 * Nothing is dropped silently. A block a destination cannot hold says why
 * on its row ("Not applied: Azure WAF cannot challenge"), and so does one
 * that does not fit ("Not applied: the AWS WAF IP set is full (10,000)") -
 * the oldest blocks keep their place, so a full destination never trades a
 * block it holds for a newer one. A provider that refuses an entry, or is
 * down, has the rows say so and is tried again later, a minute after the
 * first failure and twice as long after each one after it, up to half an
 * hour; a block made meanwhile is tried at once.
 *
 * A case's timeline hears when a destination first holds its block and
 * when one does not apply it, once each; a pass that changes nothing writes
 * no block's row, only the destination's confirmation (#12499): when it
 * was last read back and found to hold its blocks, kept once for the
 * destination (SecurityBlockEnforcementService.confirmDestination) and
 * read as each Applied row's confirmation.
 *
 * What each destination is asked to do with a block is the block's action
 * at that destination (getSecurityBlockActionAt, #10350): an automatic
 * response policy's challenge is held as a block, for the same time, where
 * the destination cannot challenge.
 *
 * A block is held back everywhere once the address it blocks becomes
 * protected (#10640) - someone adds it to Protected Entities, a host comes
 * up on it, a probe checks in from it: it was checked when it was made, and
 * is checked again on every pass against everything the project protects,
 * as a blocklist feed checks what it serves (SecurityBlocklistFeedProtection,
 * read whole and kept a minute) - so within the five minutes of the next
 * read-back, or the sweep's ten. It is taken off every destination that
 * holds it, its rows say why ("Held back: ..."), and its case hears it
 * once. When what the project protects cannot be read, a block held back
 * stays held back and nothing else is held back new: the next pass reads
 * again.
 */

// What a held-back block's rows say first (#10640).
export const SECURITY_BLOCK_HELD_BACK_PREFIX: string = "Held back: ";

// How long one destination's lock lasts: longer than a pass over it takes.
export const SECURITY_BLOCKLIST_LOCK_TIMEOUT_IN_MS: number = 3 * 60 * 1000;

/*
 * Where a destination's lock is kept: whatever else writes a destination
 * outside a pass - setting up or taking down a cloud WAF
 * (SecurityBlockCloudWafs), taking Cloudflare's lists and rules away - takes
 * the same lock, so it and a pass never write the same provider's lists at
 * once. Kept with the destinations (SecurityBlockDestination), and said here
 * for what reads it from the reconciler.
 */
export { SECURITY_BLOCKLIST_LOCK_NAMESPACE };

// The first retry after a failure waits a minute, each after it twice as long, up to half an hour.
export const SECURITY_BLOCKLIST_FIRST_RETRY_IN_MS: number = 60 * 1000;
export const SECURITY_BLOCKLIST_LONGEST_RETRY_IN_MS: number = 30 * 60 * 1000;

/*
 * How often a destination is read back while nothing about its blocks
 * changes (#12162): to put back what someone removed at the provider, and
 * to confirm what it holds. The first every-minute pass after its
 * confirmation is this old reads it, so every five or six minutes, as the
 * pass that confirmed it ran just after its minute. Half of how long a
 * confirmation holds (SECURITY_BLOCK_CONFIRMATION_MAX_AGE_IN_MS), so a
 * block stays confirmed while its destination answers, through a failed
 * read and its retries.
 */
export const SECURITY_BLOCKLIST_READ_BACK_INTERVAL_IN_MS: number =
  5 * 60 * 1000;

/*
 * How far a destination's confirmation must move before a pass writes it
 * again (#12366, #12499): a pass a minute after the last writes nothing.
 */
export const SECURITY_BLOCKLIST_CONFIRMATION_REFRESH_IN_MS: number = 60 * 1000;

/*
 * How far a feed's last fetch may run ahead of its rows' confirmation
 * before the every-minute pass reconciles its project: a firewall that
 * fetches every minute has its blocks confirmed every three or four, well
 * within the ten a confirmation holds.
 */
export const SECURITY_BLOCKLIST_FEED_CONFIRMATION_LAG_IN_MS: number =
  3 * 60 * 1000;

/*
 * How long a row Pending or Removing is looked at every minute from when it
 * last changed: a provider that applies a write later (Front Door's
 * provisioning, a web ACL waiting for its rule) is read again each minute
 * for this long, and after it at the sweep.
 */
export const SECURITY_BLOCKLIST_PENDING_WATCH_IN_MS: number = 15 * 60 * 1000;

/*
 * Every project with something to keep gets a whole pass at least this
 * often, in minutes (the sweep): a tenth of them each minute, by project
 * id. It reads what nothing else asks about - a rule turned off at the
 * provider and back on - and a project whose reconcile was never queued.
 */
export const SECURITY_BLOCKLIST_SWEEP_MINUTES: number = 10;

// The most active blocks of one project one pass reads.
export const SECURITY_BLOCKLIST_MAX_ACTIVE_BLOCKS: number = 20000;

/*
 * Projects the every-minute pass reads and queues at once (#12379): it
 * reads page after page, to the end, so none is left out.
 */
export const SECURITY_BLOCKLIST_PROJECTS_PAGE_SIZE: number = 1000;

// A destination another pass holds is tried again this much later.
export const SECURITY_BLOCKLIST_LOCKED_RETRY_IN_MS: number = 60 * 1000;

export function getSecurityBlocklistRetryDelayInMs(
  failedAttempts: number,
): number {
  const attempts: number = Math.max(1, Math.floor(failedAttempts));

  return Math.min(
    SECURITY_BLOCKLIST_LONGEST_RETRY_IN_MS,
    SECURITY_BLOCKLIST_FIRST_RETRY_IN_MS * Math.pow(2, attempts - 1),
  );
}

// The project ids the sweep reaches in one minute: from `from`, up to and not including `to`; null is no bound.
export interface SecurityBlocklistSweepRange {
  from: string | null;
  to: string | null;
}

/*
 * This minute's tenth of the project ids, in the uuids' order, which is
 * Postgres's: each minute the next, so the sweep reaches every project once
 * in SECURITY_BLOCKLIST_SWEEP_MINUTES. Project ids are random, so each
 * tenth holds about a tenth of the projects.
 */
export function getSecurityBlocklistSweepRange(
  now: Date,
): SecurityBlocklistSweepRange {
  const slices: number = SECURITY_BLOCKLIST_SWEEP_MINUTES;
  const slice: number = Math.floor(now.getTime() / (60 * 1000)) % slices;

  const boundary: (index: number) => string | null = (
    index: number,
  ): string | null => {
    if (index <= 0 || index >= slices) {
      return null;
    }

    // The first 32 bits of the id, the rest zero: 19999999-0000-0000-0000-000000000000 for the first.
    const prefix: string = Math.floor((index * 0x100000000) / slices)
      .toString(16)
      .padStart(8, "0");

    return `${prefix}-0000-0000-0000-000000000000`;
  };

  return { from: boundary(slice), to: boundary(slice + 1) };
}

/*
 * A held item's key: its action and its value as blocks are written,
 * whatever it is - without case, so a provider that keeps a URL lower
 * cased (a domain, a hash and an address are lower case already) holds
 * the block it was given.
 */
export function getHeldItemKey(
  value: string,
  action: SecurityBlockAction,
): string {
  return `${action}|${getSecurityBlockValueKey(value).toLowerCase()}`;
}

/*
 * How far a provider's end of an entry may be from its block's before the
 * reconciler moves it (#10346): a provider keeps time to the second, and
 * one that rounds is not told the same end every pass.
 */
export const SECURITY_BLOCKLIST_EXPIRY_TOLERANCE_IN_MS: number = 60 * 1000;

/*
 * Whether a provider's end of an entry is its block's: both none, or
 * within SECURITY_BLOCKLIST_EXPIRY_TOLERANCE_IN_MS of each other.
 */
export function isHeldExpiryCurrent(data: {
  held: Date | null;
  wanted: Date | null;
}): boolean {
  if (!data.held || !data.wanted) {
    return !data.held && !data.wanted;
  }

  return (
    Math.abs(data.held.getTime() - data.wanted.getTime()) <=
    SECURITY_BLOCKLIST_EXPIRY_TOLERANCE_IN_MS
  );
}

// A block's key at one destination: its value, and what that destination does with it (#10350).
function blockKeyAt(
  block: SecurityBlock,
  destination: SecurityBlockChallengeDestination,
): string {
  return getHeldItemKey(
    block.value || "",
    getSecurityBlockActionAt(block, destination),
  );
}

/*
 * Why a block is held back now that what it blocks is protected (#10640),
 * as its rows say it in the reader's language (#10804): the record that
 * protects it is never named, since everyone who reads the blocklist reads
 * the rows, and the address is said to be one of the project's own, as a
 * block refused to a reader who may not read that record is.
 */
export function getSecurityBlockHeldBackReason(data: {
  value: string;
  protection: SecurityAddressProtection;
}): SecurityBlockReason {
  const protection: SecurityAddressProtection =
    SECURITY_PROTECTED_RECORD_SOURCES.includes(data.protection.source)
      ? {
          ...data.protection,
          name: undefined,
          kind: undefined,
          where: undefined,
        }
      : data.protection;

  return securityBlockHeldBackReason({ value: data.value, protection });
}

// The same in English, as the row's text and its case's timeline say it.
export function describeSecurityBlockHeldBack(data: {
  value: string;
  protection: SecurityAddressProtection;
}): string {
  return fillSecurityBlockReason(getSecurityBlockHeldBackReason(data));
}

/*
 * Why a block is held back: in English, as its rows' text and its case
 * say it, and as the sentence the Dashboard words in the reader's
 * language (#10804) - null for a row held back before rows kept one, which
 * then says its English until a pass that can read what is protected
 * writes it again.
 */
export interface SecurityBlockHeldBack {
  error: string;
  reason: SecurityBlockReason | null;
}

/*
 * The blocks a pass holds back because what they block is protected now
 * (#10640), by id, with why; null when what the project protects could not
 * be read, so the rows already held back stay so and nothing new is.
 * Pure, so the rule is pinned in a plain test.
 */
export function findSecurityBlocksHeldBack(data: {
  blocks: ReadonlyArray<Pick<SecurityBlock, "id" | "value">>;
  check: Pick<SecurityBlocklistFeedProtectionCheck, "isReadable" | "withheld">;
}): Map<string, SecurityBlockHeldBack> | null {
  if (!data.check.isReadable) {
    return null;
  }

  // An address can be blocked at the edge and, on its own, everywhere (#10346): both are held back.
  const idsByValue: Map<string, Array<string>> = new Map();

  for (const block of data.blocks) {
    const read: SecurityBlockValue | null = readSecurityBlockValue(
      block.value || "",
    );

    if (read && block.id) {
      idsByValue.set(read.value, [
        ...(idsByValue.get(read.value) || []),
        block.id.toString(),
      ]);
    }
  }

  const heldBack: Map<string, SecurityBlockHeldBack> = new Map();

  for (const withheld of data.check.withheld) {
    const reason: SecurityBlockReason = getSecurityBlockHeldBackReason({
      value: withheld.entry.value,
      protection: withheld.protection,
    });

    for (const id of idsByValue.get(withheld.entry.value) || []) {
      heldBack.set(id, { error: fillSecurityBlockReason(reason), reason });
    }
  }

  return heldBack;
}

// The address blocks as the protection check reads them: an entry each, by value.
export function toSecurityBlockProtectionEntries(
  blocks: ReadonlyArray<Pick<SecurityBlock, "value">>,
): Array<SecurityBlocklistFeedEntry> {
  const entries: Map<string, SecurityBlocklistFeedEntry> = new Map();

  for (const block of blocks) {
    const read: SecurityBlockValue | null = readSecurityBlockValue(
      block.value || "",
    );

    if (read && !entries.has(read.value)) {
      entries.set(read.value, {
        value: read.value,
        family: read.block.family,
        block: read.block,
        comment: "",
      });
    }
  }

  return Array.from(entries.values());
}

/*
 * Whether a destination's confirmation of a value is older than the block:
 * a feed's firewall still holding the value from an earlier block of it,
 * fetched before this one was made (#10345). That says nothing of this
 * block, which is held there only once a fetch made after it returns it.
 * A destination read now (no confirmedAt) is never older.
 */
export function isConfirmedBeforeBlock(
  item: Pick<SecurityBlockHeldItem, "confirmedAt">,
  block: Pick<SecurityBlock, "createdAt">,
): boolean {
  if (!item.confirmedAt || !block.createdAt) {
    return false;
  }

  return (
    new Date(item.confirmedAt).getTime() < new Date(block.createdAt).getTime()
  );
}

/*
 * What an entry says about itself where the provider keeps a comment:
 * "OneUptime case CASE-123 until 2026-11-21 10:42 UTC".
 */
export function getSecurityBlockEntryComment(block: SecurityBlock): string {
  const caseNumber: string = block.securityCase?.caseNumberWithPrefix || "";
  const who: string = caseNumber
    ? `OneUptime case ${caseNumber}`
    : "OneUptime blocklist";

  if (!block.expiresAt) {
    return `${who} until lifted`;
  }

  const until: string = new Date(block.expiresAt)
    .toISOString()
    .slice(0, 16)
    .replace("T", " ");

  return `${who} until ${until} UTC`;
}

// What one destination is to do in a pass, worked out from what it holds.
export interface SecurityBlocklistDestinationPlan {
  toAdd: Array<SecurityBlockEntry>;
  toRemove: Array<SecurityBlockHeldItem>;
  /*
   * Entries it holds whose end at the provider is not their block's (a
   * block renewed or made permanent since): for a destination that ends
   * what it holds by itself and can move that end (moveEnds()).
   */
  toMoveEnd: Array<SecurityBlockEndMove>;
  // Blocks it cannot hold, with why.
  unsupported: Map<string, string>;
  // Blocks held back because what they block is protected now (#10640), with why.
  heldBack: Map<string, SecurityBlockHeldBack>;
  // The same, as sentences, for a destination that words them (#10629).
  unsupportedSentences: Map<string, SecurityBlockReason>;
  // Blocks that do not fit.
  overflow: Set<string>;
  // Blocks waiting for their retry after the provider refused them.
  waiting: Set<string>;
}

/*
 * A block as an entry a destination is asked to hold: with what that
 * destination does with it (getSecurityBlockActionAt, #10350).
 */
function toEntry(
  block: SecurityBlock,
  destination: SecurityBlockChallengeDestination,
): SecurityBlockEntry {
  return {
    securityBlockId: block.id!,
    indicatorType: block.indicatorType || SecurityBlockIndicatorType.IpAddress,
    value: block.value || "",
    action: getSecurityBlockActionAt(block, destination),
    expiresAt: block.expiresAt ? new Date(block.expiresAt) : null,
    comment: getSecurityBlockEntryComment(block),
  };
}

/*
 * The plan for one destination, without touching it: what to add and what
 * to remove so it holds exactly the active blocks it can, the oldest first,
 * and - for a destination that ends what it holds by itself - whose end to
 * move to its block's. Pure, so the rules are pinned in a plain test.
 */
export function planSecurityBlocklistDestination(data: {
  destination: Pick<
    SecurityBlockDestination,
    "supports" | "canChallenge" | "moveEnds"
  >;
  // The blocks in force, the oldest first.
  blocks: Array<SecurityBlock>;
  rowsByBlock: Map<string, SecurityBlockEnforcement>;
  held: Array<SecurityBlockHeldItem>;
  capacity: SecurityBlockCapacity;
  now: Date;
  /*
   * The blocks held back because what they block is protected now, with
   * why (findSecurityBlocksHeldBack); null when that could not be read, so
   * a block whose row says it is held back stays so, saying the same.
   * Left out: none.
   */
  heldBack?: Map<string, SecurityBlockHeldBack> | null | undefined;
}): SecurityBlocklistDestinationPlan {
  const heldKeys: Set<string> = new Set(
    data.held.map((item: SecurityBlockHeldItem): string => {
      return getHeldItemKey(item.value, item.action);
    }),
  );

  const unsupported: Map<string, string> = new Map();
  const heldBack: Map<string, SecurityBlockHeldBack> = new Map();
  const unsupportedSentences: Map<string, SecurityBlockReason> = new Map();
  const desired: Array<SecurityBlock> = [];
  const keyOf: (block: SecurityBlock) => string = (
    block: SecurityBlock,
  ): string => {
    return blockKeyAt(block, data.destination);
  };

  for (const block of data.blocks) {
    const id: string = block.id!.toString();
    const row: SecurityBlockEnforcement | undefined = data.rowsByBlock.get(id);
    const rowError: string = row?.error || "";
    const heldBackReason: SecurityBlockHeldBack | undefined =
      data.heldBack === null
        ? rowError.startsWith(SECURITY_BLOCK_HELD_BACK_PREFIX)
          ? {
              error: rowError,
              reason: readSecurityBlockReason(row?.errorReason),
            }
          : undefined
        : data.heldBack?.get(id);

    // Protected now (#10640): taken off wherever it is held.
    if (heldBackReason) {
      heldBack.set(id, heldBackReason);
      continue;
    }

    const support: SecurityBlockSupport = data.destination.supports({
      indicatorType:
        block.indicatorType || SecurityBlockIndicatorType.IpAddress,
      action: getSecurityBlockActionAt(block, data.destination),
      value: block.value || "",
    });

    if (!support.isSupported) {
      unsupported.set(id, support.reason);

      if (support.reasonSentence) {
        unsupportedSentences.set(id, support.reasonSentence);
      }

      continue;
    }

    desired.push(block);
  }

  const desiredKeys: Set<string> = new Set(desired.map(keyOf));
  const heldDesired: number = desired.filter((block: SecurityBlock) => {
    return heldKeys.has(keyOf(block));
  }).length;

  const waiting: Set<string> = new Set();
  const candidates: Array<SecurityBlock> = [];

  for (const block of desired) {
    if (heldKeys.has(keyOf(block))) {
      continue;
    }

    const row: SecurityBlockEnforcement | undefined = data.rowsByBlock.get(
      block.id!.toString(),
    );

    if (
      row?.retryAt &&
      new Date(row.retryAt).getTime() > data.now.getTime() &&
      row.state === SecurityBlockEnforcementState.Failed
    ) {
      waiting.add(block.id!.toString());
      continue;
    }

    candidates.push(block);
  }

  const room: number =
    data.capacity.limit === null
      ? candidates.length
      : Math.max(0, data.capacity.limit - heldDesired);

  const overflow: Set<string> = new Set(
    candidates.slice(room).map((block: SecurityBlock): string => {
      return block.id!.toString();
    }),
  );

  /*
   * A held entry's end, when the provider says one, is its block's: moved
   * when the block was renewed, made permanent or given an end since. Not
   * while the entry's block waits for a retry, and never for a destination
   * that cannot move it.
   */
  const toMoveEnd: Array<SecurityBlockEndMove> = [];

  if (data.destination.moveEnds) {
    const heldByKey: Map<string, SecurityBlockHeldItem> = new Map(
      data.held.map(
        (item: SecurityBlockHeldItem): [string, SecurityBlockHeldItem] => {
          return [getHeldItemKey(item.value, item.action), item];
        },
      ),
    );

    for (const block of desired) {
      const item: SecurityBlockHeldItem | undefined = heldByKey.get(
        keyOf(block),
      );

      if (!item || item.expiresAt === undefined) {
        continue;
      }

      const wanted: Date | null = block.expiresAt
        ? new Date(block.expiresAt)
        : null;

      if (!isHeldExpiryCurrent({ held: item.expiresAt, wanted })) {
        toMoveEnd.push({ entry: toEntry(block, data.destination), item });
      }
    }
  }

  return {
    toAdd: candidates.slice(0, room).map((block: SecurityBlock) => {
      return toEntry(block, data.destination);
    }),
    toRemove: data.held.filter((item: SecurityBlockHeldItem): boolean => {
      return !desiredKeys.has(getHeldItemKey(item.value, item.action));
    }),
    toMoveEnd,
    unsupported,
    heldBack,
    unsupportedSentences,
    overflow,
    waiting,
  };
}

// The rows a pass confirms that had no confirmation of their own, by when they were confirmed (in ms).
type SecurityBlockConfirmations = Map<number, Array<ObjectID>>;

// What a row is to be, before it is compared with what it is.
interface RowTarget {
  state: SecurityBlockEnforcementState;
  error: string | null;
  // The error as a sentence the Dashboard words (#10629); null when the destination gave none.
  errorReason?: SecurityBlockReason | null | undefined;
  providerRef?: string | null | undefined;
  appliedAt?: Date | null | undefined;
  lastConfirmedAt?: Date | null | undefined;
  failedAttempts: number;
  retryAt: Date | null;
}

export interface SecurityBlocklistPassResult {
  destinations: number;
  // Destinations left alone this pass: locked by another pass, nothing due, or waiting for their retry.
  skipped: number;
  failed: number;
}

// What one destination's turn in a pass came to.
type SecurityBlocklistDestinationOutcome =
  | "done"
  | "skipped"
  | "failed"
  // Another pass holds its lock: tried again a minute later.
  | "locked";

export default class SecurityBlocklistReconciler {
  /*
   * The every-minute pass (#12162, #12379): queues the reconciles that are
   * due, and returns how many. Every source is read a page at a time to its
   * end, so no project is left out however many there are:
   *
   *   1. the sweep - a whole pass for this minute's tenth of the projects
   *      with something to keep (an active block, or a block's row still to
   *      settle), so each is reconciled whole every
   *      SECURITY_BLOCKLIST_SWEEP_MINUTES;
   *   2. the projects with a row due (findProjectIdsDue): a retry, a
   *      confirmation SECURITY_BLOCKLIST_READ_BACK_INTERVAL_IN_MS old, a row
   *      Pending or Removing, a feed fetched since - a pass of what is due;
   *   3. the projects whose destinations have work of their own: blocking
   *      turned on with no block yet, a setup to check, a removal to finish
   *      - a pass of what is due.
   *
   * A project in none of them is not reconciled this minute: its blocks
   * hold where they were confirmed, and a change to one queues it at once.
   * Returns how many reconciles were queued. Nothing is queued while no
   * kind of destination exists.
   */
  @CaptureSpan()
  public static async queueDueProjects(
    now: Date = OneUptimeDate.getCurrentDate(),
  ): Promise<number> {
    if (!SecurityBlockDestinations.hasSources()) {
      return 0;
    }

    const queued: Set<string> = new Set();
    const sweep: SecurityBlocklistSweepRange =
      getSecurityBlocklistSweepRange(now);
    let count: number = 0;

    count += await this.queueEveryPage({
      source: "the sweep",
      queued,
      onlyDue: false,
      readPage: (after: ObjectID | null): Promise<Array<ObjectID>> => {
        return SecurityBlockService.findProjectIdsWithWork({
          from: sweep.from,
          to: sweep.to,
          after,
          limit: SECURITY_BLOCKLIST_PROJECTS_PAGE_SIZE,
        });
      },
    });

    count += await this.queueEveryPage({
      source: "the rows due",
      queued,
      onlyDue: true,
      readPage: (after: ObjectID | null): Promise<Array<ObjectID>> => {
        return SecurityBlockEnforcementService.findProjectIdsDue({
          now,
          readBackBefore: new Date(
            now.getTime() - SECURITY_BLOCKLIST_READ_BACK_INTERVAL_IN_MS,
          ),
          pendingSince: new Date(
            now.getTime() - SECURITY_BLOCKLIST_PENDING_WATCH_IN_MS,
          ),
          feedConfirmationLagInMs:
            SECURITY_BLOCKLIST_FEED_CONFIRMATION_LAG_IN_MS,
          after,
          limit: SECURITY_BLOCKLIST_PROJECTS_PAGE_SIZE,
        });
      },
    });

    count += await this.queueEveryPage({
      source: "the destinations' own work",
      queued,
      onlyDue: true,
      readPage: (after: ObjectID | null): Promise<Array<ObjectID>> => {
        return SecurityBlockDestinations.findProjectIdsWithWork({
          after,
          limit: SECURITY_BLOCKLIST_PROJECTS_PAGE_SIZE,
          now,
        });
      },
    });

    return count;
  }

  /*
   * One source of projects, page after page by project id, each page
   * queued in one round trip; a project queued already this minute is not
   * queued again. A source that cannot be read is logged, and the next is
   * read: what it leaves out, the next minute's pass reaches. Returns how
   * many reconciles were queued.
   */
  private static async queueEveryPage(data: {
    source: string;
    queued: Set<string>;
    onlyDue: boolean;
    readPage: (after: ObjectID | null) => Promise<Array<ObjectID>>;
  }): Promise<number> {
    let after: ObjectID | null = null;
    let count: number = 0;

    try {
      for (;;) {
        const page: Array<ObjectID> = await data.readPage(after);

        const fresh: Array<ObjectID> = page.filter(
          (projectId: ObjectID): boolean => {
            return !data.queued.has(projectId.toString());
          },
        );

        for (const projectId of fresh) {
          data.queued.add(projectId.toString());
        }

        count += await SecurityBlocklistJobs.queueReconciles(fresh, {
          onlyDue: data.onlyDue,
        });

        if (page.length < SECURITY_BLOCKLIST_PROJECTS_PAGE_SIZE) {
          return count;
        }

        after = page[page.length - 1]!;
      }
    } catch (error) {
      logger.error(
        `SecurityBlocklistReconciler: could not read ${data.source} to queue its projects; the next minute's pass reads it again: ${this.errorText(error)}`,
      );
    }

    return count;
  }

  /*
   * One pass over a project's destinations. Never throws for a destination
   * that fails: its rows say why, and the next pass tries it again.
   *
   * A whole pass - as a change asks for - reads back every destination not
   * waiting for its retry. With onlyDue - as the every-minute pass and a
   * feed's fetch ask for - only those with something due are read
   * (isDue): a destination that holds what it should, and was confirmed in
   * the last SECURITY_BLOCKLIST_READ_BACK_INTERVAL_IN_MS, is left alone.
   */
  @CaptureSpan()
  public static async reconcileProject(data: {
    projectId: ObjectID;
    now?: Date | undefined;
    onlyDue?: boolean | undefined;
  }): Promise<SecurityBlocklistPassResult> {
    const now: Date = data.now || OneUptimeDate.getCurrentDate();
    const found: SecurityBlockDestinationsFound =
      await SecurityBlockDestinations.findForProject(data.projectId);

    const blocks: Array<SecurityBlock> = (
      await SecurityBlockService.findBy({
        query: {
          projectId: data.projectId,
          state: SecurityBlockState.Active,
        },
        select: {
          _id: true,
          projectId: true,
          value: true,
          indicatorType: true,
          action: true,
          challengeFallsBackToBlock: true,
          reach: true,
          state: true,
          expiresAt: true,
          createdAt: true,
          securityCaseId: true,
          securityCase: { caseNumberWithPrefix: true },
        },
        sort: { createdAt: SortOrder.Ascending },
        skip: 0,
        limit: SECURITY_BLOCKLIST_MAX_ACTIVE_BLOCKS,
        props: { isRoot: true },
      })
    ).filter((block: SecurityBlock): boolean => {
      // A block past its expiry is ended, even before the expiry worker marks it.
      return (
        Boolean(block.id && block.value) && isSecurityBlockInForce(block, now)
      );
    });

    const activeIds: Set<string> = new Set(
      blocks.map((block: SecurityBlock): string => {
        return block.id!.toString();
      }),
    );

    /*
     * The rows as they are written - each with its own confirmation - and
     * when each destination was last read back, which an Applied row's
     * confirmation is the later of (#12499).
     */
    const [rows, destinationConfirmations]: [
      Array<SecurityBlockEnforcement>,
      Map<string, Date>,
    ] = await Promise.all([
      SecurityBlockEnforcementService.findForReconcile({
        projectId: data.projectId,
        activeBlockIds: blocks.map((block: SecurityBlock): ObjectID => {
          return block.id!;
        }),
      }),
      SecurityBlockEnforcementService.findDestinationConfirmations(
        data.projectId,
      ),
    ]);

    // The ended blocks whose rows are still to settle, for their values.
    const endedIds: Array<ObjectID> = Array.from(
      new Map(
        rows
          .filter((row: SecurityBlockEnforcement): boolean => {
            return Boolean(
              row.securityBlockId &&
                !activeIds.has(row.securityBlockId.toString()),
            );
          })
          .map((row: SecurityBlockEnforcement): [string, ObjectID] => {
            return [row.securityBlockId!.toString(), row.securityBlockId!];
          }),
      ).values(),
    );

    const ended: Array<SecurityBlock> = await SecurityBlockService.findByIds({
      projectId: data.projectId,
      ids: endedIds,
    });

    const result: SecurityBlocklistPassResult = {
      destinations: found.destinations.length,
      skipped: 0,
      failed: 0,
    };

    // What is protected now holds its blocks back everywhere (#10640).
    const heldBack: Map<string, SecurityBlockHeldBack> | null =
      found.destinations.length > 0 && blocks.length > 0
        ? await this.findHeldBack({ projectId: data.projectId, blocks, now })
        : new Map();

    let isAnyLocked: boolean = false;

    for (const destination of found.destinations) {
      /*
       * Only the blocks it is asked to hold: an endpoint product holds an
       * address only when the address is blocked everywhere (#10346). An
       * ended block it holds a row for is settled there whatever it was.
       */
      const isForDestination: (block: SecurityBlock) => boolean = (
        block: SecurityBlock,
      ): boolean => {
        return isSecurityBlockForDestination({ destination, block });
      };

      const outcome: SecurityBlocklistDestinationOutcome =
        await this.reconcileDestination({
          projectId: data.projectId,
          destination,
          blocks: blocks.filter(isForDestination),
          ended,
          rows: rows.filter((row: SecurityBlockEnforcement): boolean => {
            return row.destinationKey === destination.key;
          }),
          destinationConfirmedAt:
            destinationConfirmations.get(destination.key) || null,
          now,
          heldBack,
          onlyDue: data.onlyDue,
        });

      if (outcome === "skipped" || outcome === "locked") {
        result.skipped++;
      } else if (outcome === "failed") {
        result.failed++;
      }

      isAnyLocked = isAnyLocked || outcome === "locked";
    }

    await this.settleGoneDestinations({ found, rows, now });

    // Each kind's work beside its destinations: a Cloudflare connection turned off takes its lists away.
    await SecurityBlockDestinations.settle(data.projectId, now);

    /*
     * A destination another pass held is tried again a minute later, by a
     * pass of the same kind: nothing else may come for it - a block made
     * while another project's pass held a shared lock has no row the
     * every-minute pass would find.
     */
    if (isAnyLocked) {
      await SecurityBlocklistJobs.queueReconcile(data.projectId, {
        onlyDue: data.onlyDue === true,
        delayInMs: SECURITY_BLOCKLIST_LOCKED_RETRY_IN_MS,
      });
    }

    return result;
  }

  /*
   * The project's active blocks that meet what it protects now (#10640), by
   * id, with why: as a blocklist feed holds what it serves to it, with the
   * same read, kept a minute per project. Null when what it protects could
   * not be read: the blocks held back stay so, and nothing new is.
   */
  private static async findHeldBack(data: {
    projectId: ObjectID;
    blocks: Array<SecurityBlock>;
    now: Date;
  }): Promise<Map<string, SecurityBlockHeldBack> | null> {
    try {
      const check: SecurityBlocklistFeedProtectionCheck =
        await SecurityBlocklistFeedProtection.check({
          projectId: data.projectId,
          entries: toSecurityBlockProtectionEntries(data.blocks),
          now: data.now,
        });

      if (!check.isReadable) {
        logger.warn(
          `SecurityBlocklistReconciler: what project ${data.projectId.toString()} protects could not be read; its blocks held back stay so until the next pass.`,
        );
      }

      return findSecurityBlocksHeldBack({ blocks: data.blocks, check });
    } catch (error) {
      logger.warn(
        `SecurityBlocklistReconciler: could not check project ${data.projectId.toString()}'s blocks against what it protects: ${this.errorText(error)}`,
      );
      return null;
    }
  }

  /*
   * One destination, under its lock. "skipped" when it has nothing due or
   * waits for its retry, "locked" when another pass holds it; "failed" when
   * the provider could not be read or written.
   */
  @CaptureSpan()
  public static async reconcileDestination(data: {
    projectId: ObjectID;
    destination: SecurityBlockDestination;
    blocks: Array<SecurityBlock>;
    ended: Array<SecurityBlock>;
    rows: Array<SecurityBlockEnforcement>;
    // When the destination was last read back and found to hold its blocks (#12499); null: never.
    destinationConfirmedAt?: Date | null | undefined;
    now: Date;
    // The blocks held back as protected now, with why (#10640); null: could not be read.
    heldBack?: Map<string, SecurityBlockHeldBack> | null | undefined;
    // Read back only when something is due (isDue); every destination not waiting otherwise.
    onlyDue?: boolean | undefined;
  }): Promise<SecurityBlocklistDestinationOutcome> {
    const { destination, now } = data;

    const rowsByBlock: Map<string, SecurityBlockEnforcement> = new Map();

    for (const row of data.rows) {
      if (row.securityBlockId) {
        rowsByBlock.set(row.securityBlockId.toString(), row);
      }
    }

    const endedWithRows: Array<SecurityBlock> = data.ended.filter(
      (block: SecurityBlock): boolean => {
        const row: SecurityBlockEnforcement | undefined = rowsByBlock.get(
          block.id!.toString(),
        );

        return Boolean(
          row && row.state !== SecurityBlockEnforcementState.Removed,
        );
      },
    );

    if (
      !this.isDue({
        destination,
        blocks: data.blocks,
        ended: endedWithRows,
        rowsByBlock,
        destinationConfirmedAt: data.destinationConfirmedAt,
        now,
        heldBack: data.heldBack,
        onlyDue: data.onlyDue === true,
      })
    ) {
      return "skipped";
    }

    let lock: SemaphoreMutex | null = null;

    try {
      lock = await Semaphore.lock({
        key: destination.lockKey || destination.key,
        namespace: SECURITY_BLOCKLIST_LOCK_NAMESPACE,
        lockTimeout: SECURITY_BLOCKLIST_LOCK_TIMEOUT_IN_MS,
        acquireTimeout: 1000,
        acquireAttemptsLimit: 1,
        refreshInterval: 0,
      });
    } catch (error) {
      logger.debug(
        `SecurityBlocklistReconciler: ${destination.key} is being reconciled by another pass; tried again in a minute. ${String(error)}`,
      );
      return "locked";
    }

    try {
      return await this.reconcileLocked({
        ...data,
        rowsByBlock,
        ended: endedWithRows,
      });
    } finally {
      try {
        await Semaphore.release(lock);
      } catch (error) {
        logger.warn(
          `SecurityBlocklistReconciler: could not give back the lock of ${destination.key}; it runs out by itself. ${String(error)}`,
        );
      }
    }
  }

  /*
   * Whether a destination has work this pass. In any pass: work of its own
   * (a setup to make or check), a block it has no row for yet or whose row
   * was removed (a destination that came back), an ended block it may still
   * hold. In a whole pass, any row not waiting for its retry. In a pass of
   * what is due (onlyDue), a row of an active block that is due
   * (isRowDue). A row waiting for its retry waits either way.
   *
   * What the every-minute pass finds due (findProjectIdsDue) is due here
   * too, so a project it queues has its rows brought up to date, and is not
   * queued again the next minute for the same row.
   */
  private static isDue(data: {
    destination: SecurityBlockDestination;
    blocks: Array<SecurityBlock>;
    ended: Array<SecurityBlock>;
    rowsByBlock: Map<string, SecurityBlockEnforcement>;
    destinationConfirmedAt?: Date | null | undefined;
    now: Date;
    heldBack?: Map<string, SecurityBlockHeldBack> | null | undefined;
    onlyDue: boolean;
  }): boolean {
    if (data.destination.hasWorkOfItsOwn?.(data.now)) {
      return true;
    }

    const isWaiting: (row: SecurityBlockEnforcement) => boolean = (
      row: SecurityBlockEnforcement,
    ): boolean => {
      return Boolean(
        row.retryAt && new Date(row.retryAt).getTime() > data.now.getTime(),
      );
    };

    for (const block of data.blocks) {
      const id: string = block.id!.toString();
      const row: SecurityBlockEnforcement | undefined =
        data.rowsByBlock.get(id);

      if (!row || row.state === SecurityBlockEnforcementState.Removed) {
        return true;
      }

      if (isWaiting(row)) {
        continue;
      }

      if (
        !data.onlyDue ||
        this.isRowDue({
          destination: data.destination,
          row,
          destinationConfirmedAt: data.destinationConfirmedAt,
          heldBack: data.heldBack,
          id,
          now: data.now,
        })
      ) {
        return true;
      }
    }

    for (const block of data.ended) {
      const row: SecurityBlockEnforcement | undefined = data.rowsByBlock.get(
        block.id!.toString(),
      );

      if (row && !isWaiting(row)) {
        return true;
      }
    }

    return false;
  }

  /*
   * Whether an active block's row, not waiting for a retry, asks for its
   * destination to be read back:
   *
   *   - its retry is due;
   *   - its destination is read back from OneUptime alone (a feed: what a
   *     firewall fetched last), which costs no provider a call;
   *   - it is Pending or Removing, waiting on the provider;
   *   - the block is held back now and its row does not say so, or says so
   *     and it is not (#10640) - unless what the project protects could not
   *     be read;
   *   - it is Applied, and was confirmed
   *     SECURITY_BLOCKLIST_READ_BACK_INTERVAL_IN_MS ago or more - at the
   *     later of its own confirmation and its destination's (#12499) - or
   *     never: read back, so what someone removed at the provider is put
   *     back and what holds stays confirmed.
   *
   * Not a row Failed for good - a block the destination cannot hold, does
   * not fit, or holds with its rule turned off: a change, or the sweep,
   * reads it again.
   */
  private static isRowDue(data: {
    destination: SecurityBlockDestination;
    row: SecurityBlockEnforcement;
    destinationConfirmedAt?: Date | null | undefined;
    heldBack?: Map<string, SecurityBlockHeldBack> | null | undefined;
    id: string;
    now: Date;
  }): boolean {
    const { row } = data;

    if (row.retryAt || data.destination.readsBackFromOneUptime) {
      return true;
    }

    if (
      row.state === SecurityBlockEnforcementState.Pending ||
      row.state === SecurityBlockEnforcementState.Removing
    ) {
      return true;
    }

    if (data.heldBack !== null) {
      const isHeldBack: boolean = Boolean(data.heldBack?.has(data.id));
      const saysHeldBack: boolean =
        row.state === SecurityBlockEnforcementState.Failed &&
        (row.error || "").startsWith(SECURITY_BLOCK_HELD_BACK_PREFIX);

      if (isHeldBack !== saysHeldBack) {
        return true;
      }
    }

    if (row.state !== SecurityBlockEnforcementState.Applied) {
      return false;
    }

    const confirmedAt: Date | null = getSecurityBlockEnforcementConfirmedAt({
      state: row.state,
      lastConfirmedAt: row.lastConfirmedAt,
      destinationConfirmedAt: data.destinationConfirmedAt,
    });

    return (
      !confirmedAt ||
      data.now.getTime() - confirmedAt.getTime() >=
        SECURITY_BLOCKLIST_READ_BACK_INTERVAL_IN_MS
    );
  }

  private static async reconcileLocked(data: {
    projectId: ObjectID;
    destination: SecurityBlockDestination;
    blocks: Array<SecurityBlock>;
    ended: Array<SecurityBlock>;
    rowsByBlock: Map<string, SecurityBlockEnforcement>;
    now: Date;
    heldBack?: Map<string, SecurityBlockHeldBack> | null | undefined;
  }): Promise<"done" | "failed"> {
    const { destination, now } = data;

    let capacity: SecurityBlockCapacity;
    let held: Array<SecurityBlockHeldItem>;

    // Its setup first: made when asked for, checked when due (SecurityBlockDestination.prepare).
    if (destination.prepare) {
      try {
        await destination.prepare();
      } catch (error) {
        await this.recordDestinationFailure({
          ...data,
          error: `${destination.name} is not ready to hold blocks: ${this.errorText(error)}`,
          errorReason: frameSecurityBlockFailure({
            frame: SECURITY_BLOCK_REASON_FRAMES.notReady,
            destination: destination.name,
            error,
          }),
        });
        return "failed";
      }
    }

    try {
      capacity = await destination.capacity();
      held = await destination.readBack();
    } catch (error) {
      await this.recordDestinationFailure({
        ...data,
        error: `Could not read ${destination.name}: ${this.errorText(error)}`,
        errorReason: frameSecurityBlockFailure({
          frame: SECURITY_BLOCK_REASON_FRAMES.couldNotRead,
          destination: destination.name,
          error,
        }),
      });
      return "failed";
    }

    const plan: SecurityBlocklistDestinationPlan =
      planSecurityBlocklistDestination({
        destination,
        blocks: data.blocks,
        rowsByBlock: data.rowsByBlock,
        held,
        capacity,
        now,
        heldBack: data.heldBack,
      });

    let removed: Array<SecurityBlockWriteResult> = [];
    let applied: Array<SecurityBlockWriteResult> = [];
    let endsMoved: Array<SecurityBlockWriteResult> = [];

    try {
      if (
        destination.update &&
        (plan.toAdd.length > 0 || plan.toRemove.length > 0)
      ) {
        // A provider that replaces its lists whole writes each once.
        const written: {
          applied: Array<SecurityBlockWriteResult>;
          removed: Array<SecurityBlockWriteResult>;
        } = await destination.update({
          add: plan.toAdd,
          remove: plan.toRemove,
        });

        removed = written.removed;
        applied = written.applied;
      } else {
        if (plan.toRemove.length > 0) {
          removed = await destination.remove(plan.toRemove);
        }

        if (plan.toAdd.length > 0) {
          applied = await destination.apply(plan.toAdd);
        }
      }

      if (plan.toMoveEnd.length > 0 && destination.moveEnds) {
        endsMoved = await destination.moveEnds(plan.toMoveEnd);
      }
    } catch (error) {
      await this.recordDestinationFailure({
        ...data,
        error: `Could not write to ${destination.name}: ${this.errorText(error)}`,
        errorReason: frameSecurityBlockFailure({
          frame: SECURITY_BLOCK_REASON_FRAMES.couldNotWrite,
          destination: destination.name,
          error,
        }),
      });
      return "failed";
    }

    // What it holds now, read from it: what apply said is a request, this is the fact.
    let confirmed: Array<SecurityBlockHeldItem> | null = held;
    let readBackError: string | null = null;
    let readBackReason: SecurityBlockReason | null = null;

    if (
      plan.toAdd.length > 0 ||
      plan.toRemove.length > 0 ||
      plan.toMoveEnd.length > 0
    ) {
      try {
        confirmed = await destination.readBack();
      } catch (error) {
        confirmed = null;
        readBackError = `Could not read ${destination.name} back: ${this.errorText(error)}`;
        readBackReason = frameSecurityBlockFailure({
          frame: SECURITY_BLOCK_REASON_FRAMES.couldNotReadBack,
          destination: destination.name,
          error,
        });
      }
    }

    await this.recordPass({
      ...data,
      plan,
      capacity,
      confirmed,
      readBackError,
      readBackReason,
      applied,
      removed,
      endsMoved,
    });

    return "done";
  }

  // Writes what a pass found on every row of the destination.
  private static async recordPass(data: {
    projectId: ObjectID;
    destination: SecurityBlockDestination;
    blocks: Array<SecurityBlock>;
    ended: Array<SecurityBlock>;
    rowsByBlock: Map<string, SecurityBlockEnforcement>;
    now: Date;
    plan: SecurityBlocklistDestinationPlan;
    capacity: SecurityBlockCapacity;
    confirmed: Array<SecurityBlockHeldItem> | null;
    readBackError: string | null;
    readBackReason?: SecurityBlockReason | null | undefined;
    applied: Array<SecurityBlockWriteResult>;
    removed: Array<SecurityBlockWriteResult>;
    endsMoved: Array<SecurityBlockWriteResult>;
  }): Promise<void> {
    const { destination, now, plan } = data;

    // The rows with no confirmation of their own that this read-back confirms, by when: written together at the end (#12366).
    const confirmations: SecurityBlockConfirmations = new Map();

    /*
     * The rows this read-back found and left Applied, and the earliest of
     * their confirmations: what the destination's confirmation stands for
     * (#12499).
     */
    const confirmedIds: Array<ObjectID> = [];
    let confirmedAt: Date | null = null;

    const confirmedByKey: Map<string, SecurityBlockHeldItem> = new Map(
      (data.confirmed || []).map(
        (item: SecurityBlockHeldItem): [string, SecurityBlockHeldItem] => {
          return [getHeldItemKey(item.value, item.action), item];
        },
      ),
    );

    const resultsByKey: (
      results: Array<SecurityBlockWriteResult>,
    ) => Map<string, SecurityBlockWriteResult> = (
      results: Array<SecurityBlockWriteResult>,
    ): Map<string, SecurityBlockWriteResult> => {
      return new Map(
        results.map(
          (
            result: SecurityBlockWriteResult,
          ): [string, SecurityBlockWriteResult] => {
            return [getHeldItemKey(result.value, result.action), result];
          },
        ),
      );
    };

    const appliedByKey: Map<string, SecurityBlockWriteResult> = resultsByKey(
      data.applied,
    );
    const removedByKey: Map<string, SecurityBlockWriteResult> = resultsByKey(
      data.removed,
    );
    const endsMovedByKey: Map<string, SecurityBlockWriteResult> = resultsByKey(
      data.endsMoved,
    );

    const fullReason: string =
      data.capacity.fullReason ||
      `${destination.name} is full (${data.capacity.limit ?? 0})`;

    const activeKeys: Set<string> = new Set(
      data.blocks
        .filter((block: SecurityBlock): boolean => {
          return !plan.heldBack.has(block.id!.toString());
        })
        .map((block: SecurityBlock): string => {
          return blockKeyAt(block, destination);
        }),
    );

    for (const block of data.blocks) {
      const id: string = block.id!.toString();
      const key: string = blockKeyAt(block, destination);
      const row: SecurityBlockEnforcement | undefined =
        data.rowsByBlock.get(id);

      if (plan.waiting.has(id)) {
        continue;
      }

      let target: RowTarget;

      if (plan.heldBack.has(id)) {
        /*
         * In English, as its case's timeline says it (#10640), and as the
         * sentence the Dashboard says in the reader's language (#10804).
         */
        const heldBack: SecurityBlockHeldBack = plan.heldBack.get(id)!;

        target = {
          state: SecurityBlockEnforcementState.Failed,
          error: heldBack.error,
          errorReason: heldBack.reason,
          failedAttempts: 0,
          retryAt: null,
        };
      } else if (plan.unsupported.has(id)) {
        target = {
          state: SecurityBlockEnforcementState.Failed,
          error: `Not applied: ${plan.unsupported.get(id)}`,
          errorReason: frameSecurityBlockReason(
            SECURITY_BLOCK_REASON_FRAMES.notApplied,
            plan.unsupportedSentences?.get(id),
          ),
          failedAttempts: 0,
          retryAt: null,
        };
      } else if (plan.overflow.has(id)) {
        target = {
          state: SecurityBlockEnforcementState.Failed,
          error: `Not applied: ${fullReason}`,
          errorReason: frameSecurityBlockReason(
            SECURITY_BLOCK_REASON_FRAMES.notApplied,
            data.capacity.fullSentence,
          ),
          failedAttempts: 0,
          retryAt: null,
        };
      } else if (
        confirmedByKey.has(key) &&
        !isConfirmedBeforeBlock(confirmedByKey.get(key)!, block)
      ) {
        const item: SecurityBlockHeldItem = confirmedByKey.get(key)!;
        const providerRef: string | null =
          item.providerRef ||
          appliedByKey.get(key)?.providerRef ||
          row?.providerRef ||
          null;
        /*
         * Held, but its end there was not moved to the block's: it still
         * holds, and says why until a pass moves it (#10346).
         */
        const update: SecurityBlockWriteResult | undefined =
          endsMovedByKey.get(key);
        const updateError: string | null =
          update && !update.isDone
            ? `Its end at ${destination.name} was not moved: ${update.error || `${destination.name} refused it`}`
            : null;

        target = item.notInForceReason
          ? {
              /*
               * Held, but what enforces it was turned off or deleted at the
               * provider: not enforced, and why, until someone puts it back.
               * Nothing to try again: a whole pass reads it back - after a
               * change, and the sweep's every ten minutes - or a read-back
               * of the destination's other blocks.
               */
              state: SecurityBlockEnforcementState.Failed,
              error: item.notInForceReason,
              errorReason: item.notInForceSentence || null,
              providerRef,
              failedAttempts: 0,
              retryAt: null,
            }
          : item.isPropagating
            ? {
                state: SecurityBlockEnforcementState.Pending,
                error: updateError,
                providerRef,
                failedAttempts: 0,
                retryAt: null,
              }
            : {
                state: SecurityBlockEnforcementState.Applied,
                error: updateError,
                providerRef,
                appliedAt: row?.appliedAt
                  ? new Date(row.appliedAt)
                  : item.confirmedAt || now,
                lastConfirmedAt: item.confirmedAt || now,
                failedAttempts: 0,
                retryAt: null,
              };
      } else if (appliedByKey.get(key) && !appliedByKey.get(key)!.isDone) {
        const attempts: number = (row?.failedAttempts || 0) + 1;

        target = {
          state: SecurityBlockEnforcementState.Failed,
          error: `Not applied: ${appliedByKey.get(key)!.error || `${destination.name} refused it`}`,
          errorReason: frameSecurityBlockReason(
            SECURITY_BLOCK_REASON_FRAMES.notApplied,
            appliedByKey.get(key)!.errorSentence,
          ),
          failedAttempts: attempts,
          retryAt: new Date(
            now.getTime() + getSecurityBlocklistRetryDelayInMs(attempts),
          ),
        };
      } else if (data.confirmed === null) {
        const attempts: number = (row?.failedAttempts || 0) + 1;

        target = {
          state:
            row?.state === SecurityBlockEnforcementState.Applied
              ? SecurityBlockEnforcementState.Applied
              : SecurityBlockEnforcementState.Pending,
          error: data.readBackError,
          errorReason: data.readBackReason || null,
          failedAttempts: attempts,
          retryAt: new Date(
            now.getTime() + getSecurityBlocklistRetryDelayInMs(attempts),
          ),
        };
      } else {
        // Asked for, not seen there yet: a provider that applies a write later.
        target = {
          state: SecurityBlockEnforcementState.Pending,
          error: null,
          failedAttempts: 0,
          retryAt: null,
        };
      }

      const rowId: ObjectID | null = await this.writeRow({
        projectId: data.projectId,
        destination,
        block,
        row,
        target,
        now,
        confirmations,
      });

      if (
        rowId &&
        target.state === SecurityBlockEnforcementState.Applied &&
        target.lastConfirmedAt
      ) {
        confirmedIds.push(rowId);

        if (
          !confirmedAt ||
          target.lastConfirmedAt.getTime() < confirmedAt.getTime()
        ) {
          confirmedAt = target.lastConfirmedAt;
        }
      }
    }

    for (const block of data.ended) {
      const id: string = block.id!.toString();
      const key: string = blockKeyAt(block, destination);
      const row: SecurityBlockEnforcement | undefined =
        data.rowsByBlock.get(id);

      if (!row) {
        continue;
      }

      let target: RowTarget;

      /*
       * Gone from the destination - or held for an active block of the same
       * value made since, whose item it is now.
       */
      if (
        activeKeys.has(key) ||
        (data.confirmed !== null && !confirmedByKey.has(key))
      ) {
        target = {
          state: SecurityBlockEnforcementState.Removed,
          error: null,
          failedAttempts: 0,
          retryAt: null,
        };
      } else {
        const removal: SecurityBlockWriteResult | undefined =
          removedByKey.get(key);
        const failed: boolean =
          data.confirmed === null || Boolean(removal && !removal.isDone);
        const attempts: number = failed ? (row.failedAttempts || 0) + 1 : 0;

        target = {
          state: SecurityBlockEnforcementState.Removing,
          error:
            data.confirmed === null
              ? data.readBackError
              : removal && !removal.isDone
                ? `Not removed: ${removal.error || `${destination.name} refused it`}`
                : null,
          errorReason:
            data.confirmed === null
              ? data.readBackReason || null
              : removal && !removal.isDone
                ? frameSecurityBlockReason(
                    SECURITY_BLOCK_REASON_FRAMES.notRemoved,
                    removal.errorSentence,
                  )
                : null,
          failedAttempts: attempts,
          retryAt: failed
            ? new Date(
                now.getTime() + getSecurityBlocklistRetryDelayInMs(attempts),
              )
            : null,
        };
      }

      await this.writeRow({
        projectId: data.projectId,
        destination,
        block,
        row,
        target,
        now,
        confirmations,
      });
    }

    for (const [time, ids] of confirmations) {
      await SecurityBlockEnforcementService.confirmByIds({
        ids,
        confirmedAt: new Date(time),
      });
    }

    /*
     * One row for the destination, not one per block (#12499): read back,
     * it was found holding every block whose row the pass left Applied, as
     * of the earliest of their confirmations - for a feed, the fetch they
     * were all in. Any other Applied row of it is no longer confirmed by
     * it. Last, once every row is written: a pass that stops part way
     * leaves the destination's confirmation where it was. Nothing when the
     * read failed, or found none of its blocks.
     */
    if (data.confirmed !== null && confirmedAt && confirmedIds.length > 0) {
      await SecurityBlockEnforcementService.confirmDestination({
        projectId: data.projectId,
        destinationKey: destination.key,
        confirmedIds,
        confirmedAt,
        refreshInMs: SECURITY_BLOCKLIST_CONFIRMATION_REFRESH_IN_MS,
      });
    }
  }

  /*
   * A destination that could not be read or written: every row it has,
   * and a row for every block it has none for, says why, and waits its
   * retry. A row's state stays what it was - a block applied before is
   * probably applied still - but it is not confirmed until a read says so.
   * An ended block's row is Removing, as it is when a read back fails
   * (recordPass): the block ended, and the destination may hold it still.
   * Left Applied, a lifted block would show as enforced there.
   */
  private static async recordDestinationFailure(data: {
    projectId: ObjectID;
    destination: SecurityBlockDestination;
    blocks: Array<SecurityBlock>;
    ended: Array<SecurityBlock>;
    rowsByBlock: Map<string, SecurityBlockEnforcement>;
    now: Date;
    error: string;
    errorReason?: SecurityBlockReason | null | undefined;
  }): Promise<void> {
    logger.warn(`SecurityBlocklistReconciler: ${data.error}`);

    for (const block of [...data.blocks, ...data.ended]) {
      const row: SecurityBlockEnforcement | undefined = data.rowsByBlock.get(
        block.id!.toString(),
      );
      const isEnded: boolean = !data.blocks.includes(block);

      if (isEnded && !row) {
        continue;
      }

      const attempts: number = (row?.failedAttempts || 0) + 1;

      await this.writeRow({
        projectId: data.projectId,
        destination: data.destination,
        block,
        row,
        target: {
          state: isEnded
            ? SecurityBlockEnforcementState.Removing
            : row && row.state !== SecurityBlockEnforcementState.Removed
              ? (row.state as SecurityBlockEnforcementState)
              : SecurityBlockEnforcementState.Pending,
          error: data.error,
          errorReason: data.errorReason || null,
          failedAttempts: attempts,
          retryAt: new Date(
            data.now.getTime() + getSecurityBlocklistRetryDelayInMs(attempts),
          ),
        },
        now: data.now,
      });
    }
  }

  /*
   * Rows of destinations the project no longer has - a connection deleted,
   * blocking turned off - are no longer enforced there: Removed, saying so.
   * Not while the kind they belong to could not be listed: its destinations
   * may be there still.
   */
  private static async settleGoneDestinations(data: {
    found: SecurityBlockDestinationsFound;
    rows: Array<SecurityBlockEnforcement>;
    now: Date;
  }): Promise<void> {
    const keys: Set<string> = new Set(
      data.found.destinations.map(
        (destination: SecurityBlockDestination): string => {
          return destination.key;
        },
      ),
    );
    const unlisted: Set<string> = new Set(
      data.found.failedProviders.map((failed: { provider: string }): string => {
        return failed.provider;
      }),
    );

    for (const row of data.rows) {
      if (
        !row.id ||
        !row.destinationKey ||
        keys.has(row.destinationKey) ||
        unlisted.has(row.provider || "") ||
        row.state === SecurityBlockEnforcementState.Removed
      ) {
        continue;
      }

      await SecurityBlockEnforcementService.updateColumnsByIdWithoutHooks({
        id: row.id,
        data: {
          state: SecurityBlockEnforcementState.Removed,
          error: `${row.destinationName || "The destination"} no longer enforces the blocklist.`,
          // Whatever the destination, a sentence of names alone: worded in the reader's language (#10629).
          errorReason: row.destinationName
            ? toSecurityBlockReasonJson(
                securityBlockReason(
                  SECURITY_BLOCK_REASON_FRAMES.noLongerEnforces,
                  { destination: row.destinationName },
                ),
              )
            : null,
          retryAt: null,
        } as unknown as PartialEntity<SecurityBlockEnforcement>,
      });
    }
  }

  /*
   * One row as it is to be: created when the block has none here, written
   * when anything it says changed, and the case's timeline told when the
   * destination first holds the block or first does not apply it. Its own
   * confirmation is written when it changes state or has none (#12499):
   * an Applied row that keeps its state is confirmed by its destination's
   * confirmation (recordPass), and takes a newer one of its own along only
   * when it is written anyway, once that moved by
   * SECURITY_BLOCKLIST_CONFIRMATION_REFRESH_IN_MS. A row whose only change
   * is a confirmation is handed to `confirmations`, when given, to be
   * written with the destination's other rows in one statement (#12366).
   * Returns the row's id.
   */
  private static async writeRow(data: {
    projectId: ObjectID;
    destination: SecurityBlockDestination;
    block: SecurityBlock;
    row: SecurityBlockEnforcement | undefined;
    target: RowTarget;
    now: Date;
    confirmations?: SecurityBlockConfirmations | undefined;
  }): Promise<ObjectID | null> {
    const { destination, block, row, target, now } = data;
    let rowId: ObjectID | null = row?.id || null;

    if (!row) {
      const created: SecurityBlockEnforcement = new SecurityBlockEnforcement();
      created.projectId = data.projectId;
      created.securityBlockId = block.id!;
      created.destinationKey = destination.key;
      created.destinationName = destination.name.slice(0, 100);
      created.provider = destination.provider;

      if (destination.connectionId) {
        created.connectionId = destination.connectionId;
      }

      created.state = target.state;
      created.failedAttempts = target.failedAttempts;

      if (target.error) {
        created.error = target.error.slice(0, 500);
      }

      if (target.errorReason) {
        created.errorReason = toSecurityBlockReasonJson(target.errorReason);
      }

      if (target.providerRef) {
        created.providerRef = target.providerRef.slice(0, 100);
      }

      if (target.appliedAt) {
        created.appliedAt = target.appliedAt;
      }

      if (target.lastConfirmedAt) {
        created.lastConfirmedAt = target.lastConfirmedAt;
      }

      if (target.retryAt) {
        created.retryAt = target.retryAt;
      }

      const saved: SecurityBlockEnforcement =
        await SecurityBlockEnforcementService.create({
          data: created,
          props: { isRoot: true },
        });

      rowId = saved?.id || null;
    } else {
      const changes: Record<string, unknown> = {};
      const sameTime: (
        a: Date | string | null | undefined,
        b: Date | null | undefined,
      ) => boolean = (
        a: Date | string | null | undefined,
        b: Date | null | undefined,
      ): boolean => {
        return (a ? new Date(a).getTime() : null) === (b ? b.getTime() : null);
      };

      if (row.state !== target.state) {
        changes["state"] = target.state;
      }

      if (
        (row.error || null) !==
        (target.error ? target.error.slice(0, 500) : null)
      ) {
        changes["error"] = target.error ? target.error.slice(0, 500) : null;
      }

      const reason: JSONObject | null = target.errorReason
        ? toSecurityBlockReasonJson(target.errorReason)
        : null;

      if (JSON.stringify(row.errorReason || null) !== JSON.stringify(reason)) {
        changes["errorReason"] = reason;
      }

      if (
        target.providerRef !== undefined &&
        (row.providerRef || null) !== (target.providerRef || null)
      ) {
        changes["providerRef"] = target.providerRef
          ? target.providerRef.slice(0, 100)
          : null;
      }

      if (
        target.appliedAt !== undefined &&
        !sameTime(row.appliedAt, target.appliedAt)
      ) {
        changes["appliedAt"] = target.appliedAt;
      }

      if ((row.failedAttempts || 0) !== target.failedAttempts) {
        changes["failedAttempts"] = target.failedAttempts;
      }

      if (!sameTime(row.retryAt, target.retryAt)) {
        changes["retryAt"] = target.retryAt;
      }

      if (target.lastConfirmedAt) {
        const last: number | null = row.lastConfirmedAt
          ? new Date(row.lastConfirmedAt).getTime()
          : null;

        if (
          changes["state"] !== undefined ||
          last === null ||
          (Object.keys(changes).length > 0 &&
            target.lastConfirmedAt.getTime() - last >=
              SECURITY_BLOCKLIST_CONFIRMATION_REFRESH_IN_MS)
        ) {
          changes["lastConfirmedAt"] = target.lastConfirmedAt;
        }
      }

      const changed: Array<string> = Object.keys(changes);

      if (
        data.confirmations &&
        row.id &&
        changed.length === 1 &&
        changed[0] === "lastConfirmedAt"
      ) {
        const confirmedAt: number = target.lastConfirmedAt!.getTime();
        let ids: Array<ObjectID> | undefined =
          data.confirmations.get(confirmedAt);

        if (!ids) {
          ids = [];
          data.confirmations.set(confirmedAt, ids);
        }

        ids.push(row.id);
      } else if (changed.length > 0 && row.id) {
        await SecurityBlockEnforcementService.updateColumnsByIdWithoutHooks({
          id: row.id,
          data: changes as unknown as PartialEntity<SecurityBlockEnforcement>,
        });
      }
    }

    // The case hears it once: the first time a destination holds the block, or turns it down.
    const wasApplied: boolean =
      row?.state === SecurityBlockEnforcementState.Applied;
    const wasFailed: boolean =
      row?.state === SecurityBlockEnforcementState.Failed;

    if (
      target.state === SecurityBlockEnforcementState.Applied &&
      !wasApplied &&
      !row?.appliedAt
    ) {
      await SecurityBlockTimeline.write({
        projectId: data.projectId,
        securityCaseId: block.securityCaseId,
        markdown: blockEnforcedMarkdown({
          value: block.value || "",
          destinationName: destination.name,
        }),
        color: SecurityBlockTimeline.colors.enforced,
        postedAt: now,
      });
    } else if (
      target.state === SecurityBlockEnforcementState.Failed &&
      !wasFailed &&
      block.state === SecurityBlockState.Active
    ) {
      await SecurityBlockTimeline.write({
        projectId: data.projectId,
        securityCaseId: block.securityCaseId,
        markdown: blockNotAppliedMarkdown({
          value: block.value || "",
          destinationName: destination.name,
          error: target.error || "",
        }),
        color: SecurityBlockTimeline.colors.notApplied,
        postedAt: now,
      });
    }

    return rowId;
  }

  private static errorText(error: unknown): string {
    return error instanceof Error && error.message
      ? error.message
      : String(error || "unknown error");
  }
}
