import NetworkDevice from "../../Models/DatabaseModels/NetworkDevice";
import NetworkDeviceAutoImportRule from "../../Models/DatabaseModels/NetworkDeviceAutoImportRule";
import NetworkDeviceDiscoveryScan, {
  DiscoveredNetworkDevice,
} from "../../Models/DatabaseModels/NetworkDeviceDiscoveryScan";
import Monitor from "../../Models/DatabaseModels/Monitor";
import MonitorTemplate from "../../Models/DatabaseModels/MonitorTemplate";
import NetworkDeviceAutoImportRuleService from "./NetworkDeviceAutoImportRuleService";
import NetworkDeviceDiscoveryScanService from "./NetworkDeviceDiscoveryScanService";
import NetworkDeviceService from "./NetworkDeviceService";
import MonitorService from "./MonitorService";
import MonitorTemplateService from "./MonitorTemplateService";
import BadDataException from "../../Types/Exception/BadDataException";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import { JSONObject } from "../../Types/JSON";
import LIMIT_MAX from "../../Types/Database/LimitMax";
import ObjectID from "../../Types/ObjectID";
import OneUptimeDate from "../../Types/Date";
import QueryDeepPartialEntity from "../../Types/Database/PartialEntity";
import SortOrder from "../../Types/BaseDatabase/SortOrder";
import MonitorType from "../../Types/Monitor/MonitorType";
import {
  AutoImportRuleRunResult,
  MAX_MATCHED_IP_SAMPLE,
  MAX_RUN_FAILURE_REASON_LENGTH,
  MAX_RUN_FAILURE_REASONS,
} from "../../Types/NetworkAutomation/RuleRunResult";
import AutoImportRuleMatcher, {
  AutoImportHostEvaluation,
  AutoImportRuleCandidate,
} from "../../Utils/NetworkDiscovery/AutoImportRuleMatcher";
import {
  buildFallbackDeviceName,
  buildNetworkDeviceFromDiscoveredHost,
} from "../../Utils/NetworkDiscovery/DiscoveredDeviceBuilder";
import { normalizeDiscoveredHosts } from "../../Utils/NetworkDiscovery/DiscoveredHostUtil";
import {
  DISCOVERY_SCAN_IMPORTABLE_STATUSES,
  DISCOVERY_SCAN_STARTED_MESSAGE,
  DiscoveryScanStatus,
  isDiscoveryScanWaitingForFirstReport,
} from "../../Utils/NetworkDiscovery/DiscoveryScanStatus";
import {
  RunImportedDeviceRow,
  getNamedHostsByAddress,
  planRunImportedDeviceRenames,
} from "../../Utils/NetworkDiscovery/RunImportedDeviceNaming";
import {
  BestNamedHost,
  DiscoveredNameDeviceRow,
  IMPROVABLE_DEVICE_NAME_SOURCES,
  getBestNamedHostsByAddress,
  listImprovableAddresses,
  planDiscoveredNameUpgrades,
} from "../../Utils/NetworkDiscovery/DiscoveredNameUpgrade";
import { DeviceNameSource } from "../../Types/NetworkDevice/DeviceNameSource";
import {
  DiscoveredAddressFindings,
  DiscoveredDetailsDeviceRow,
  DiscoveredDetailsPatch,
  getDiscoveredAddressFindings,
  planDiscoveredDetails,
} from "../../Utils/NetworkDiscovery/DiscoveredDetailsPlan";
import { NetworkDeviceMonitoringMethodUtil } from "../../Types/NetworkDevice/NetworkDeviceMonitoringMethod";
import { isDiscoveryImportPollingInterval } from "../../Types/NetworkDevice/DiscoveryImport";
import NetworkDeviceMonitorTemplateUtil from "../../Utils/Monitor/NetworkDeviceMonitorTemplateUtil";
import DeviceMonitorTemplateUtil, {
  DEVICE_MONITOR_TEMPLATE_TYPES,
  isDeviceTargetMonitorType,
} from "../../Utils/Monitor/DeviceMonitorTemplateUtil";
import {
  DeviceMonitorFacts,
  findDuplicateDeviceMonitor,
  getTemplatesOfDeviceMonitor,
  toDeviceMonitorCandidate,
} from "../../Utils/Monitor/DeviceMonitorDuplicates";
import DeviceMonitorDuplicateCheck from "../Utils/NetworkDevice/DeviceMonitorDuplicateCheck";
import Semaphore, { SemaphoreMutex } from "../Infrastructure/Semaphore";
import QueryHelper from "../Types/Database/QueryHelper";
import Query from "../Types/Database/Query";
import Select from "../Types/Database/Select";
import NetworkDeviceHydrationUtil from "../Utils/Monitor/NetworkDeviceHydrationUtil";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import logger, { LogAttributes } from "../Utils/Logger";
import RuleRecordScope from "../Utils/Rules/RuleRecordScope";
import { RuleRunWriteProps } from "../Utils/Rules/RuleRun/RuleApplication";
import NetworkDeviceNamingRuleEngineService, {
  ImportNaming,
  ImportNamingSession,
  nameDeviceByRule,
} from "./NetworkDeviceNamingRuleEngineService";
import Label from "../../Models/DatabaseModels/Label";
import { RuleEvaluation } from "../Utils/PatternWorkScope";
import {
  WhenReachUnknown,
  toIdKey,
} from "../../Utils/NetworkDevice/DeviceAddressScope";

/*
 * Where the running map of devices files a scan's host: by the probe the
 * scan looked from, then the address. Two sites can each have a 10.0.0.5
 * (issue #9677), so a device one probe's scan met at an address says nothing
 * of the host another probe's scan finds there in the same sweep; two scans
 * of one probe share what they meet, which keeps overlapping scans and
 * duplicate rows idempotent.
 */
export function getExistingDeviceKey(
  scan: Pick<NetworkDeviceDiscoveryScan, "probeId">,
  ipAddress: string,
): string {
  return `${toIdKey(scan.probeId)}|${ipAddress}`;
}

// What a re-check after a failed create finds at the host's address.
interface RegisteredMeanwhile {
  device: NetworkDevice | null;
  // Devices there that the scan's probe cannot tell apart.
  isAmbiguous: boolean;
}

/*
 * The engine behind network device auto-import rules (issue #3378): reads a
 * discovery scan's results — finished or still arriving from a running sweep,
 * see DISCOVERY_SCAN_IMPORTABLE_STATUSES — asks the project's rules which hosts
 * import, and creates the Network Devices the manual Review dialog would
 * have — through the same builder, so a rule-imported host and a
 * hand-imported host are the same device. Site assignment, owners and labels
 * then apply themselves through NetworkDeviceService.onCreateSuccess's
 * existing rule chain, exactly as they do for a manual import.
 *
 * Three entry points, the first two mirroring the label-rule engine:
 *
 *   - processCompletedScan: the automatic path, called by the
 *     NetworkDeviceDiscovery worker for each Completed scan whose
 *     autoImportProcessedAt marker is NULL.
 *   - applyRuleToCompletedScans: the manual "Run Now" (and its dry run),
 *     applying ONE rule to the project's existing completed scans.
 *   - rearmRecentScansForRuleChange: called when a rule is written, it
 *     imports nothing itself — it clears the marker on the project's recent
 *     results so the automatic path above evaluates them against the rule
 *     that just changed, instead of the operator having to press Run Now
 *     (issue #3487).
 *
 * Everything here is idempotent by construction: a device exists per
 * (project, address), recurring scans re-report the same hosts every
 * interval, and both paths reuse hosts whose address is already registered.
 * Existing devices are still reconciled for a selected template monitor,
 * while provenance keys prevent the same monitor from being created twice.
 *
 * Who the devices and monitors are by (issue #6323). Both paths write as
 * root - who may run a rule is asked at its route - but Run Now names who
 * ran it, and every device and monitor it creates is written on their behalf
 * (RuleRunWriteProps): the audit log records them as that person's, kept
 * whether or not the project stores system events, and each record's
 * creator is them. What the automatic path imports names nobody and stays
 * OneUptime's own, a system event. HookFreeWritesAreRecorded.test.ts holds
 * every write Run Now reaches to this.
 */

/*
 * The scan columns an import copies onto an SNMP device — the same set the
 * probe claim endpoint selects, and for the same reason: an unselected
 * credential column arrives undefined and would be silently NOT copied,
 * leaving the device unable to poll forever. Exported so a test can pin this
 * list against the builder's DiscoveredDeviceScanSource shape.
 */
export const AUTO_IMPORT_SCAN_CREDENTIAL_SELECT: {
  [key: string]: boolean;
} = {
  probeId: true,
  /*
   * The ordered credential list, so an imported device is built with the
   * config that ACTUALLY answered its address rather than with the scan's
   * first one. The flattened columns below are what a scan written out of
   * band carries, and are the fallback SnmpScanConfigUtil resolves to.
   */
  snmpConfigs: true,
  snmpVersion: true,
  snmpCommunityString: true,
  snmpPort: true,
  snmpV3SecurityLevel: true,
  snmpV3Username: true,
  snmpV3AuthProtocol: true,
  snmpV3AuthKey: true,
  snmpV3PrivProtocol: true,
  snmpV3PrivKey: true,
};

/*
 * Every scan column the device builder reads — the credentials above, plus
 * the scan's naming choice (issue #3678). Both engine reads of a scan select
 * THIS, never the credential list alone.
 *
 * Kept as a superset rather than folded into the credential select because
 * the two answer different questions. The credential select is pinned key for
 * key against what the probe claim endpoint sweeps with
 * (AutoImportScanCredentialSelect.test.ts): a credential the probe uses and
 * the device lacks is a device that can never poll. `useShortDeviceNames`
 * decides nothing about the sweep, so the probe has no business being handed
 * it — but the builder does read it, and an unselected column arrives
 * undefined, which the builder reads as "off". A scan that asked for short
 * names would then import every host under its full FQDN, silently, on the
 * one path where nobody reviews the result. Same failure mode as a dropped
 * credential, one column over, which is why the same test pins this set
 * against the builder's DiscoveredDeviceScanSource.
 */
export const AUTO_IMPORT_SCAN_BUILDER_SELECT: {
  [key: string]: boolean;
} = {
  ...AUTO_IMPORT_SCAN_CREDENTIAL_SELECT,
  useShortDeviceNames: true,
  /*
   * Which scan read the host, under what name, and when: what an imported
   * device's discovered details say they came from (issue #5185). Not one of
   * them changes what is created, only what its details credit.
   */
  _id: true,
  name: true,
  cidr: true,
  completedAt: true,
  startedAt: true,
};

/*
 * Devices one pass will create from one scan. Deliberately conservative:
 * every create runs the full service pipeline plus a detached
 * label/owner/site rule chain, so hundreds per pass is already a burst of
 * thousands of queries. The cap loses nothing — a truncated pass leaves the
 * scan's marker unstamped, the next worker tick resumes, and idempotency
 * skips what this pass already created — but it turns "a typo'd rule meets a
 * /16" from an outage into a few paced ticks an operator can catch.
 */
export const MAX_DEVICES_PER_AUTO_IMPORT_RUN: number = 500;

/*
 * Monitor creates run an even broader service pipeline than device creates:
 * plan limits, operational status, labels, owners, SLOs and status pages all
 * participate. Keep a separate cap so reconciling an existing /16 cannot
 * bypass the device cap merely because all devices are already registered.
 * A truncated automatic pass leaves its marker NULL whenever it made
 * progress, and the next sweep resumes from the queryable provenance keys.
 */
export const MAX_MONITORS_PER_AUTO_IMPORT_RUN: number = 500;

// Scans one manual "Run Now" will read, oldest results last.
export const MAX_SCANS_PER_AUTO_IMPORT_RULE_RUN: number = 100;

/*
 * Scans one rule write re-arms — see rearmRecentScansForRuleChange. The same
 * ceiling as a manual run's, because it feeds the same work: a project whose
 * subnets are swept by more fresh scans than this has its newest results
 * re-armed and the rest left to "Run Now", rather than a rule save turning
 * into an unbounded burst of writes.
 */
export const MAX_SCANS_REARMED_PER_RULE_WRITE: number = 100;

/*
 * How many monitor creates may fail IDENTICALLY, back to back with no success
 * between them, before the run stops attempting any more.
 *
 * A monitor create fails for one of two kinds of reason. Per host — this
 * device's name collides, this one raced another writer — where the next host
 * is unaffected and trying it is right. Or systemic: the template's criteria
 * name a monitor status that no longer exists, the plan's monitor limit is
 * reached, the database is refusing writes. Those fail for the FIRST device
 * and for all 500 after it, and the old engine could not tell the difference:
 * it spent the whole per-run monitor budget re-proving one broken thing, then
 * reported "Stopped at the run cap — run again to continue", which is an
 * instruction to do it all again. That is OneUptime/oneuptime#3643.
 *
 * Ten consecutive failures carrying the SAME message, with no create
 * succeeding in between, is not a run of bad luck. Any success resets it, so a
 * genuinely per-host fault never trips this.
 */
export const MAX_CONSECUTIVE_MONITOR_CREATE_FAILURES: number = 10;

/*
 * Results older than this are stamped processed WITHOUT importing. A late
 * result can land on a reaper-Failed scan hours after its sweep ran (the
 * ingest endpoint accepts it as the truth about that run), and a worker
 * outage can leave a backlog — in both cases silently auto-importing an
 * hours-old host list is the wrong surprise. The operator can still reach
 * old results deliberately, through "Run Now".
 */
export const MAX_RESULT_AGE_IN_HOURS: number = 24;

/*
 * Devices one pass will rename after a Completed result finds better names for
 * devices discovery named (see improveDiscoveredDeviceNames). Every rename is
 * a full update pipeline — a site-assignment re-evaluation among other things
 * — plus up to two name-collision counts, so an unbounded pass over a /16 that
 * was imported mid-sweep would be tens of thousands of writes inside one
 * worker tick. Higher than the create cap because an update is a fraction of
 * a create's work. What the cap leaves over is logged, not retried: the
 * result is stamped processed as usual, and those devices keep the name they
 * have until a later scan names them, or someone renames them.
 */
export const MAX_DEVICE_RENAMES_PER_SCAN_PASS: number = 2000;

/*
 * One rename the pass will try: what both planners — the improvement of a
 * name discovery chose (DiscoveredNameUpgrade.ts) and the naming of a device
 * a run imported by address (RunImportedDeviceNaming.ts) — hand the loop that
 * does the writes.
 */
interface DiscoveredDeviceRenamePlan {
  deviceId: string;
  hostname: string;
  candidateNames: Array<string>;
  discoveredNameSource?: DeviceNameSource | undefined;
  dnsName?: string | undefined;
}

/*
 * Addresses per "which devices this run imported sit at these addresses"
 * query — the same bound, for the same reason, as NetworkDeviceService's
 * HOSTNAME_LOOKUP_CHUNK_SIZE: the list is rendered into the statement as a
 * literal IN. Kept as its own constant rather than imported so a module-level
 * service mock in a test cannot turn it into undefined and the loop into a
 * single empty chunk.
 */
export const RUN_IMPORTED_DEVICE_LOOKUP_CHUNK_SIZE: number = 500;

/*
 * Devices per read of the monitors made for them (primeExistingMonitors):
 * the ids are rendered into the statement, so a scan's devices are cut into
 * lists of this many, as its addresses are above.
 */
export const MONITORS_MADE_FOR_DEVICES_CHUNK_SIZE: number = 500;

/*
 * The Redis lock every path that CREATES devices from scan results runs
 * under — the worker sweep and the manual Run Now alike. The engine's
 * idempotency is check-then-create with no DB backstop (device names are
 * app-level unique, addresses not unique at all), so two concurrent passes
 * over the same results can both pass the check and both insert. The worker
 * holds this lock for its whole sweep; a real (non-dry) manual run takes
 * the SAME lock, so manual-vs-sweep and manual-vs-manual can never
 * interleave. Defined here, imported by the worker, so the two can never
 * drift onto different locks.
 */
export const AUTO_IMPORT_SWEEP_LOCK_KEY: string =
  "NetworkDeviceDiscovery:ProcessAutoImportRules";
export const AUTO_IMPORT_SWEEP_LOCK_NAMESPACE: string = "Workers.Cron";
export const AUTO_IMPORT_SWEEP_LOCK_TIMEOUT_MS: number = 11 * 60 * 1000;

/*
 * Hostname sets shared across one worker sweep, keyed by project id. One
 * sweep can process several scans of the same project (overlapping subnets
 * on different probes are normal), and a device created from scan A must
 * read as registered when scan B reports the same address seconds later —
 * before any re-read of the device table would show it.
 */
export type ExistingHostnamesByProjectId = Map<
  string,
  Map<string, NetworkDevice>
>;

export interface ExistingMonitorProvisioningState {
  /*
   * (device, template) pairs that have the template's monitor: from the
   * monitors made for the devices the run's scans found
   * (primeExistingMonitors), and from what this run made. The fast path that
   * settles an established fleet without reading each device's monitors; a
   * pair not here is asked of the device's own monitors
   * (DeviceMonitorDuplicateCheck) before anything is made.
   */
  autoProvisionedKeys: Set<string>;
  /*
   * The devices whose monitors are in autoProvisionedKeys already, ids
   * lower-cased: read once per sweep (or Run Now) for the first scan that
   * found them, or created by this run, when nothing was made for them yet.
   * A later scan of the same devices reads nothing again.
   */
  primedDeviceIds: Set<string>;
  attemptedProvisioningKeys: Set<string>;
  /*
   * Monitor template ids this run has already proved it cannot resolve —
   * deleted, moved to another project, or no longer of type Network Device.
   * That is a property of the RULE, settled the first time a host needs the
   * template, and re-deciding it per host costs one wasted monitor budget slot
   * and one log line per device in the estate.
   */
  unresolvableTemplateIds: Set<string>;
  /*
   * Consecutive monitor creates that failed with the same message and no
   * success since — see MAX_CONSECUTIVE_MONITOR_CREATE_FAILURES.
   */
  consecutiveCreateFailures: number;
  lastCreateFailureReason: string;
  /*
   * Whether this run has EVER provisioned a monitor (or lost a race to
   * somebody who did). One success is proof the create pipeline works, which
   * is what disarms the systemic-failure guard for good.
   */
  hasProvisionedAnyMonitor: boolean;
  // Set once this run gives up on provisioning monitors at all.
  isProvisioningHalted: boolean;
  /*
   * The Ping, IP, Port, NTP, Website, API and SSL Certificate monitors this
   * run made - or, in a dry run, would have made - per device id. A second
   * such template a host's rules pick is asked against these as well as the
   * database, so a dry run predicts the duplicate its real run would skip
   * (issues #9510, #9546).
   */
  runAddressMonitorsByDeviceId: Map<string, Array<DeviceMonitorFacts>>;
}

export type ExistingMonitorsByProjectId = Map<
  string,
  ExistingMonitorProvisioningState
>;

/*
 * How many imports one run has attempted, shared across every scan the run
 * touches. Real runs count creates and failures; dry runs count the imports
 * they WOULD have attempted — so a dry run over a /16 is bounded by the same
 * cap as the real run it predicts, instead of walking unbounded work inside
 * an API request.
 */
export interface ImportAttemptBudget {
  deviceCount: number;
  monitorCount: number;
}

export type ImportAttemptBudgetsByProjectId = Map<string, ImportAttemptBudget>;

class NetworkDeviceAutoImportRuleEngineServiceClass {
  /**
   * The automatic path: apply the project's enabled rules to one scan's
   * stored results, then stamp the scan's autoImportProcessedAt marker.
   *
   * The scan may still be SWEEPING — see
   * DISCOVERY_SCAN_IMPORTABLE_STATUSES. Its partial results are as real as
   * a finished scan's (the probe found those hosts; it simply has more of the
   * range to cover), and waiting for the whole sweep is what left 527
   * discovered switches unimportable for a day in OneUptime issue #3599. The
   * name is kept because it is the automatic path's identity across the
   * worker, its tests and its logs.
   *
   * Returns null when there was nothing to do (scan gone, superseded,
   * already processed, no import rules, or results too old) and the run's
   * counters otherwise. Throws only on unexpected failures — the caller
   * (the worker sweep) isolates those per scan.
   *
   * The marker protocol, and why every stamp is a compare-and-set on the run
   * state this pass read: the ingest endpoint clears the marker in the same
   * write that stores new results — partial uploads included — so "marker is
   * NULL" always means "the results now on the row have not been processed".
   * If new results land while this pass is reading the old ones, the CAS
   * misses, the marker stays NULL, and the next tick processes the new upload
   * — the stamp can never retire results it did not see. The hosts
   * themselves are never written back (issue #9906). A truncated pass that
   * created something stamps nothing on purpose: the NULL marker is what
   * makes the next tick resume. (A truncated pass where every create FAILED stamps anyway — see
   * the zero-progress note at the stamp below.)
   */
  @CaptureSpan()
  public async processCompletedScan(data: {
    scanId: ObjectID;
    existingHostnamesByProjectId: ExistingHostnamesByProjectId;
    existingMonitorsByProjectId?: ExistingMonitorsByProjectId;
    attemptBudgetsByProjectId?: ImportAttemptBudgetsByProjectId;
  }): Promise<AutoImportRuleRunResult | null> {
    const scan: NetworkDeviceDiscoveryScan | null =
      await NetworkDeviceDiscoveryScanService.findOneBy({
        query: {
          _id: data.scanId,
          status: QueryHelper.any(DISCOVERY_SCAN_IMPORTABLE_STATUSES),
        },
        select: {
          _id: true,
          projectId: true,
          status: true,
          completedAt: true,
          /*
           * What a running scan's uploads of hosts move: its version, and
           * the count of hosts that responded. They are not read for
           * anything; they are the token stampScan's compare-and-set uses to
           * tell "the results I evaluated" from "the results that landed
           * while I was evaluating".
           */
          version: true,
          respondedHostCount: true,
          autoImportProcessedAt: true,
          /*
           * The claim marker, which says the hosts on the row are still the
           * run before's (isDiscoveryScanWaitingForFirstReport).
           */
          statusMessage: true,
          /*
           * When this run was claimed — the line improveDiscoveredDeviceNames
           * draws between devices this run imported by address and devices
           * that were already there.
           */
          startedAt: true,
          discoveredDevices: true,
          // Credentials AND naming — see AUTO_IMPORT_SCAN_BUILDER_SELECT.
          ...AUTO_IMPORT_SCAN_BUILDER_SELECT,
        },
        props: {
          isRoot: true,
          /*
           * The hosts as stored: the engine checks live inventory itself
           * before evaluating them, so the read's registration lookup
           * would only be asked twice.
           */
          ignoreHooks: true,
        },
      });

    /*
     * Re-checked on this fresh read even though the sweep query already
     * filtered: the sweep's snapshot ages while earlier scans in it are
     * processed, and a scan can complete a new run (or be re-queued) in
     * that window.
     */
    if (!scan || !scan.projectId || scan.autoImportProcessedAt) {
      return null;
    }

    /*
     * A run its probe has claimed and not reported on yet: the hosts on the
     * row are the run BEFORE's (isDiscoveryScanWaitingForFirstReport) - the
     * claim keeps them, the run's first report replaces them - and that run
     * may have failed, or ended days ago. Its completedAt was cleared when
     * the scan was queued again, so read as this run's they would pass for
     * fresh: a scan run again a fortnight after its last run failed
     * (issue #10334) would have its failed run's hosts imported without
     * anyone deciding to, and their details credited to a reading taken
     * now. So nothing is imported, renamed or recorded from them.
     *
     * Stamped rather than left for the next tick, so the sweep does not
     * read a multi-megabyte host list every minute for as long as the probe
     * stays silent - and only while the row still carries the claim marker:
     * the run's first report replaces the marker as it clears this stamp,
     * so a stamp racing that report misses rather than retiring its hosts.
     */
    if (isDiscoveryScanWaitingForFirstReport(scan)) {
      await this.stampScan({ scan: scan, isWaitingForFirstReport: true });
      return null;
    }

    const projectId: ObjectID = scan.projectId;

    /*
     * Decided once, up front, because two steps below depend on it and must
     * agree: the renames (which an old result must not trigger) and the
     * too-old early exit itself.
     */
    const isTooOldToAutoImport: boolean = this.isTooOldToAutoImport(scan);

    /*
     * Give the devices discovery named the better names this result found
     * for them — devices a running sweep imported by address before its names
     * were known (issue #3677), and devices whose name a better source now
     * beats (issue #4518) — see improveDiscoveredDeviceNames.
     *
     * Placed here, ahead of both early exits below, and gated on the age check
     * by hand. It has to run BEFORE the "no import rules" exit, because the
     * devices it fixes are just as often the ones an operator imported from
     * the Review dialog while the scan was still sweeping, in a project with
     * no rules at all. And it must NOT run for a result that is too old to
     * auto-import: that guard exists so a late or backlogged result never
     * makes surprising changes to the estate, and a wave of renames is such a
     * change. The two exits used to be ordered "no rules" then "too old" and
     * still are, so a rule-less project stamps an old result without the
     * too-old warning it has never logged.
     *
     * Also ahead of the import: the import re-reads the devices at these
     * addresses, so a monitor provisioned onto one of them in this same pass
     * is built from the device's new name rather than its address.
     *
     * Runs once per result, because this path runs once per result: the
     * result is stamped processed below. A pass that leaves the marker NULL to
     * resume a capped import runs it again next tick, which finds nothing
     * left to rename. The step never throws.
     */
    if (!isTooOldToAutoImport) {
      await this.improveDiscoveredDeviceNames({ scan: scan });
    }

    /*
     * Record what this result read about the devices already at its
     * addresses (OneUptime issue #5185) - see recordDiscoveredDetails. After
     * the renames, so a device named better a moment ago is matched under
     * its new name's identity, and ahead of both early exits, because the
     * devices it fills in are as often in a project with no rules at all.
     *
     * Not gated on the result's age, unlike the renames: it changes nothing
     * about the estate, only what its details credit, and a result never
     * replaces anything recorded from a newer reading than its own. A
     * device this pass imports below carries the same values from its
     * builder. Never throws.
     */
    await this.recordDiscoveredDetails({ scan: scan });

    const rules: Array<NetworkDeviceAutoImportRule> =
      await this.loadEnabledRules(projectId);

    const hasImportRules: boolean = rules.some(
      (rule: NetworkDeviceAutoImportRule) => {
        return !rule.isExclusion;
      },
    );

    if (!hasImportRules) {
      // Nothing can import; retire these results so they never accumulate.
      await this.stampScan({ scan: scan });
      return null;
    }

    if (isTooOldToAutoImport) {
      logger.warn(
        `Auto-import: scan ${scan.id?.toString()} completed more than ${MAX_RESULT_AGE_IN_HOURS} hours ago; stamping it processed without importing. Use the rule's Run Now to import old results deliberately.`,
        { projectId: projectId.toString() } as LogAttributes,
      );
      await this.stampScan({ scan: scan });
      return null;
    }

    const existingDevices: Map<string, NetworkDevice> = this.getExistingDevices(
      {
        projectId: projectId,
        cache: data.existingHostnamesByProjectId,
      },
    );

    const hasMonitorProvisioningRules: boolean =
      this.canProvisionMonitors(rules);

    /*
     * Reads nothing: the monitors of the devices at this scan's addresses
     * are read into it by importHostsFromScan (primeExistingMonitors).
     */
    const existingMonitors: ExistingMonitorProvisioningState =
      hasMonitorProvisioningRules
        ? this.getExistingMonitors({
            projectId: projectId,
            cache: data.existingMonitorsByProjectId || new Map(),
          })
        : this.emptyExistingMonitorProvisioningState();

    const monitorTemplates: Map<string, MonitorTemplate> =
      hasMonitorProvisioningRules
        ? await this.loadMonitorTemplates({ projectId, rules })
        : new Map();

    const result: AutoImportRuleRunResult = this.emptyResult(false);
    const projectBudgetKey: string = projectId.toString();
    const attempts: ImportAttemptBudget = data.attemptBudgetsByProjectId
      ? data.attemptBudgetsByProjectId.get(projectBudgetKey) || {
          deviceCount: 0,
          monitorCount: 0,
        }
      : { deviceCount: 0, monitorCount: 0 };

    /*
     * A project budget is shared across every scan in one worker sweep. Keep
     * the starting values so a scan reached after an earlier scan consumed
     * the budget can be distinguished from a scan whose own create attempts
     * all failed. The former must remain unprocessed for the next sweep; the
     * latter is deliberately retired to avoid an infinite retry loop.
     */
    const attemptsAtStart: ImportAttemptBudget = { ...attempts };

    data.attemptBudgetsByProjectId?.set(projectBudgetKey, attempts);

    /*
     * Names nobody: what the sweep imports from a new result is OneUptime's
     * own, a system event, as a rule applied to a new record is.
     */
    await this.importHostsFromScan({
      scan: scan,
      rules: rules,
      existingDevices: existingDevices,
      existingMonitors: existingMonitors,
      monitorTemplates: monitorTemplates,
      result: result,
      attempts: attempts,
      isDryRun: false,
    });

    /*
     * A truncated pass that made progress leaves the marker NULL so the
     * next tick resumes where the cap stopped it. A truncated pass that
     * created NOTHING — every attempt failed — is stamped anyway: resuming
     * it would repeat the identical doomed pass every minute forever, and
     * the sub-cap case already retires all-failing hosts un-imported in one
     * pass, so stamping keeps the two consistent. Run Now remains the
     * deliberate way back into a stamped scan.
     */
    const inheritedBudget: boolean =
      result.isTruncated &&
      (attemptsAtStart.deviceCount > 0 || attemptsAtStart.monitorCount > 0);

    const shouldResume: boolean =
      result.isTruncated &&
      (result.devicesCreated > 0 ||
        result.monitorsCreated > 0 ||
        inheritedBudget);

    if (
      result.isTruncated &&
      result.devicesCreated === 0 &&
      result.monitorsCreated === 0 &&
      !inheritedBudget
    ) {
      logger.error(
        `Auto-import: scan ${scan.id?.toString()} hit a per-pass cap without making progress (${result.devicesFailed} device failure(s), ${result.monitorsFailed} monitor failure(s)); stamping it processed so the sweep does not retry it forever. Inspect the failures and use the rule's Run Now to retry deliberately.`,
        { projectId: projectId.toString() } as LogAttributes,
      );
    }

    await this.stampScan({
      scan: scan,
      leaveMarkerUnstamped: shouldResume,
    });

    return result;
  }

  /*
   * The third way stored results become importable, alongside a new upload
   * and a manual "Run Now": the RULES changed.
   *
   * The sweep is driven entirely by the marker — it looks only at scans whose
   * autoImportProcessedAt is NULL — so results the engine has already
   * evaluated are, as far as the worker is concerned, finished with. That is
   * right for results evaluated against the rules the project HAS, and wrong
   * the moment somebody writes a new one: the rule an operator just authored
   * has nothing left to apply to until a scan reports again. In a project
   * whose scans are one-shot, that is never — so a brand-new rule appears to
   * do nothing at all and the operator is left pressing Run Now by hand,
   * which is what OneUptime issue #3487 reported as "auto import rules have
   * no schedule".
   *
   * Clearing the marker on the project's recent results hands them back to
   * the sweep, which applies the FULL rule set to them within a minute —
   * same pass, same lock, same idempotency as any other tick. Nothing is
   * imported here: this method writes one column and no devices, so a rule
   * save stays a rule save and the minutes of paced import work stay in the
   * worker where a crash is resumable.
   *
   * Bounded to results still inside the engine's own freshness horizon
   * (MAX_RESULT_AGE_IN_HOURS), which preserves exactly the guarantee that
   * stamping rule-less projects exists to give: a first rule can never
   * mass-import an estate discovered months ago. Older results remain Run
   * Now's business, where "import these old hosts" is a deliberate click.
   *
   * Returns how many scans were re-armed. It may throw — the callers are rule
   * writes, and they catch and log rather than fail an operator's save over a
   * re-arm that can be had again from the next scan result or from Run Now.
   */
  @CaptureSpan()
  public async rearmRecentScansForRuleChange(data: {
    projectId: ObjectID;
  }): Promise<number> {
    const scanStubs: Array<NetworkDeviceDiscoveryScan> =
      await NetworkDeviceDiscoveryScanService.findBy({
        query: {
          projectId: data.projectId,
          /*
           * A scan that is still sweeping counts, for the reason its partial
           * results are importable at all: those hosts have been found.
           */
          status: QueryHelper.any(DISCOVERY_SCAN_IMPORTABLE_STATUSES),
          /*
           * Only STAMPED scans need re-arming. One whose marker is already
           * NULL is queued for the next tick as it stands, and clearing it
           * again would be a write that changes nothing.
           */
          autoImportProcessedAt: QueryHelper.notNull(),
          /*
           * Fresh results only — the horizon processCompletedScan enforces
           * anyway, applied here so a rule save does not re-arm scans the
           * sweep would only retire again (one pointless write per scan, and
           * a "too old to auto-import" warning per scan in the log).
           * completedAt is NULL while a scan is still sweeping, and those
           * results are the freshest the project has.
           */
          completedAt: QueryHelper.greaterThanEqualToOrNull(
            OneUptimeDate.getSomeHoursAgo(MAX_RESULT_AGE_IN_HOURS),
          ),
        },
        select: {
          _id: true,
        },
        // Newest results first, so a capped re-arm keeps the ones that matter.
        sort: {
          completedAt: SortOrder.Descending,
        },
        limit: MAX_SCANS_REARMED_PER_RULE_WRITE,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

    for (const scanStub of scanStubs) {
      /*
       * The same hook-free single statement the ingest endpoint clears this
       * marker with, and for the same reasons (see stampScan) — but
       * deliberately WITHOUT refreshing updatedAt. On an In Progress scan
       * that column is the "has this probe gone silent" clock the stale-scan
       * reaper reads (Workers/Jobs/NetworkDeviceDiscovery/
       * RequeueRecurringScans.ts); a rule save is not the probe saying
       * something, and bumping it would postpone the rescue of a scan whose
       * probe had already died.
       *
       * No compare-and-set, because the query above already excludes the row
       * every racing writer is interested in: the sweep only ever reads scans
       * whose marker is NULL, and these are the ones whose marker is set. The
       * one interleaving left is ingest clearing the marker between the read
       * and this write and a sweep consuming those new results — and that
       * sweep loads its rules after the rule write that brought us here, so
       * it applies them. Re-clearing behind it costs one more pass over
       * results whose devices already exist.
       */
      await NetworkDeviceDiscoveryScanService.updateColumnsByIdWithoutHooks({
        id: scanStub.id!,
        // Cast: the model's JSON column makes DeepPartial recursion blow up.
        data: {
          autoImportProcessedAt: null,
        } as unknown as QueryDeepPartialEntity<NetworkDeviceDiscoveryScan>,
        skipUpdateDateColumn: true,
      });
    }

    if (scanStubs.length > 0) {
      logger.info(
        `Auto-import: rules changed, so ${scanStubs.length} recent discovery scan result(s) were re-armed; the next sweep will apply the project's rules to them.`,
        { projectId: data.projectId.toString() } as LogAttributes,
      );
    }

    return scanStubs.length;
  }

  /*
   * The manual path: apply ONE rule to the project's completed scans, newest
   * first — or, as a dry run, evaluate everything and write nothing. The
   * project's enabled exclusion rules always ride along: "Run Now" must not
   * be a way around a veto.
   *
   * Markers are deliberately not stamped here. They belong to the automatic
   * path's bookkeeping, and a manual run of one rule has not done what the
   * full rule set would.
   *
   * The devices and monitors a real run creates are written on the behalf of
   * whoever ran it (`props`, from the route), so the audit log credits them,
   * not System. A dry run writes nothing at all.
   */
  @CaptureSpan()
  public async applyRuleToCompletedScans(data: {
    ruleId: ObjectID;
    projectId: ObjectID;
    isDryRun: boolean;
    expectedMonitorTemplateId?: ObjectID | null;
    // Who ran it: their props, from the route.
    props?: DatabaseCommonInteractionProps | undefined;
  }): Promise<AutoImportRuleRunResult> {
    const rule: NetworkDeviceAutoImportRule | null =
      await NetworkDeviceAutoImportRuleService.findOneBy({
        query: {
          _id: data.ruleId,
          projectId: data.projectId,
        },
        select: {
          _id: true,
          name: true,
          isEnabled: true,
          isExclusion: true,
          criteria: true,
          ipMatchTarget: true,
          sysNamePattern: true,
          sysDescrPattern: true,
          sysObjectIdPattern: true,
          includePingOnlyHosts: true,
          monitorTemplateId: true,
          oidTemplateId: true,
          pollingIntervalInMinutes: true,
        },
        props: { isRoot: true },
      });

    if (!rule) {
      throw new BadDataException("Auto-import rule not found.");
    }

    if (data.expectedMonitorTemplateId !== undefined) {
      const expectedTemplateId: string =
        data.expectedMonitorTemplateId?.toString() || "";
      const currentTemplateId: string =
        rule.monitorTemplateId?.toString() || "";

      if (expectedTemplateId !== currentTemplateId) {
        throw new BadDataException(
          "This auto-import rule changed while the run was being authorized. Review it and run it again.",
        );
      }
    }

    /*
     * A DISABLED rule can still be dry-run — that is the point of the dry
     * run: answer "what would this rule import" BEFORE enabling it against
     * live scans. Only a real run of a disabled rule contradicts the toggle
     * the user can see next to the button.
     */
    if (!rule.isEnabled && !data.isDryRun) {
      throw new BadDataException(
        "This auto-import rule is disabled. Enable it before running it, or use Dry Run to preview what it would import.",
      );
    }

    if (rule.isExclusion) {
      throw new BadDataException(
        "An exclusion rule only vetoes other rules and imports nothing by itself, so running it alone would do nothing. Run one of the import rules it applies to instead.",
      );
    }

    /*
     * A real run creates devices, so it must hold the same lock the worker
     * sweep holds (see AUTO_IMPORT_SWEEP_LOCK_KEY): without it, a Run Now
     * clicked while the every-minute sweep is processing the same
     * marker-NULL scan races the check-then-create idempotency and both
     * paths insert the same host. A dry run writes nothing and skips the
     * lock.
     */
    let mutex: SemaphoreMutex | null = null;

    if (!data.isDryRun) {
      try {
        mutex = await Semaphore.lock({
          key: AUTO_IMPORT_SWEEP_LOCK_KEY,
          namespace: AUTO_IMPORT_SWEEP_LOCK_NAMESPACE,
          lockTimeout: AUTO_IMPORT_SWEEP_LOCK_TIMEOUT_MS,
          acquireAttemptsLimit: 3,
        });
      } catch (err) {
        logger.debug(
          `Auto-import Run Now: could not acquire the sweep lock: ${err}`,
        );
        throw new BadDataException(
          "An automatic import sweep is currently running. Try again in a minute — hosts it imports are skipped by your run anyway.",
        );
      }
    }

    try {
      return await this.runRuleAgainstCompletedScans({
        rule: rule,
        projectId: data.projectId,
        isDryRun: data.isDryRun,
        props: data.props,
      });
    } finally {
      if (mutex) {
        try {
          await Semaphore.release(mutex);
        } catch (err) {
          logger.error(
            `Auto-import Run Now: error releasing the sweep lock: ${err}`,
          );
        }
      }
    }
  }

  private async runRuleAgainstCompletedScans(data: {
    rule: NetworkDeviceAutoImportRule;
    projectId: ObjectID;
    isDryRun: boolean;
    // Who ran it - see applyRuleToCompletedScans.
    props?: DatabaseCommonInteractionProps | undefined;
  }): Promise<AutoImportRuleRunResult> {
    const exclusionRules: Array<NetworkDeviceAutoImportRule> = (
      await this.loadEnabledRules(data.projectId)
    ).filter((candidate: NetworkDeviceAutoImportRule) => {
      return Boolean(candidate.isExclusion);
    });

    const rules: Array<NetworkDeviceAutoImportRule> = [
      data.rule,
      ...exclusionRules,
    ];

    /*
     * Starts empty and is primed per scan from the addresses that scan found.
     * See getExistingDevices.
     */
    const existingDevices: Map<string, NetworkDevice> = new Map<
      string,
      NetworkDevice
    >();
    const hasMonitorProvisioningRule: boolean = Boolean(
      data.rule.monitorTemplateId,
    );
    /*
     * Starts empty too, and is primed per scan with the monitors of the
     * devices that scan found. See primeExistingMonitors.
     */
    const existingMonitors: ExistingMonitorProvisioningState =
      this.emptyExistingMonitorProvisioningState();
    const monitorTemplates: Map<string, MonitorTemplate> =
      hasMonitorProvisioningRule
        ? await this.loadMonitorTemplates({
            projectId: data.projectId,
            rules: rules,
          })
        : new Map();

    const result: AutoImportRuleRunResult = this.emptyResult(data.isDryRun);
    const attempts: ImportAttemptBudget = { deviceCount: 0, monitorCount: 0 };

    /*
     * Newest results first: a manual run is "bring the estate up to date",
     * and the newest scan of a subnet supersedes its older runs — with
     * idempotency, whichever result mentions a host first imports it and
     * later mentions skip. Minimal columns only — the full row, with its
     * multi-megabyte discoveredDevices jsonb, is re-read one scan at a time
     * inside the loop so only one result set is ever resident (the same
     * two-phase shape the worker sweep uses, for the same reason).
     */
    const scanStubs: Array<NetworkDeviceDiscoveryScan> =
      await NetworkDeviceDiscoveryScanService.findBy({
        query: {
          projectId: data.projectId,
          /*
           * A scan that is still sweeping counts too: its partial results are
           * already on the row, and "Run Now found 25 hosts while 527 sat in
           * the Devices list" was exactly the report (OneUptime issue #3599).
           */
          status: QueryHelper.any(DISCOVERY_SCAN_IMPORTABLE_STATUSES),
        },
        select: {
          _id: true,
        },
        /*
         * Newest results first. An in-progress scan has no completedAt, and
         * Postgres orders NULLs first under DESC — which is the right place
         * for it: its results are the freshest the project has.
         */
        sort: {
          completedAt: SortOrder.Descending,
        },
        limit: MAX_SCANS_PER_AUTO_IMPORT_RULE_RUN + 1,
        skip: 0,
        props: { isRoot: true },
      });

    // One extra row settles "were there more scans" honestly.
    result.hasMoreScans = scanStubs.length > MAX_SCANS_PER_AUTO_IMPORT_RULE_RUN;

    if (result.hasMoreScans) {
      scanStubs.pop();
    }

    for (let index: number = 0; index < scanStubs.length; index++) {
      const scanStub: NetworkDeviceDiscoveryScan = scanStubs[index]!;
      const scan: NetworkDeviceDiscoveryScan | null =
        await NetworkDeviceDiscoveryScanService.findOneBy({
          query: {
            _id: scanStub.id!,
            projectId: data.projectId,
            status: QueryHelper.any(DISCOVERY_SCAN_IMPORTABLE_STATUSES),
          },
          select: {
            _id: true,
            projectId: true,
            status: true,
            completedAt: true,
            // The token stampScan's compare-and-set uses; see there.
            version: true,
            respondedHostCount: true,
            // The claim marker: see the skip below.
            statusMessage: true,
            discoveredDevices: true,
            /*
             * The same builder select as the automatic path, so a dry run
             * previews — and a real run imports — the names the scan asked
             * for, not the full FQDNs an unselected naming column falls
             * back to.
             */
            ...AUTO_IMPORT_SCAN_BUILDER_SELECT,
          },
          // The hosts as stored: the run checks live inventory itself.
          props: { isRoot: true, ignoreHooks: true },
        });

      // Re-queued or deleted since the stub query — nothing to evaluate.
      if (!scan) {
        continue;
      }

      /*
       * Claimed for a new run and not reported on yet: its hosts are the
       * run before's, which Review Results will not import either
       * (DiscoveryImportRunner) - that run may have failed, and a failed
       * run's hosts are not imported from here. The run's first report
       * puts this run's hosts on the row.
       */
      if (isDiscoveryScanWaitingForFirstReport(scan)) {
        continue;
      }

      /*
       * Nothing is written back to the scan (issue #9906): Review Results
       * reads each host's registration from the inventory, so a host this
       * run imported reads as Already added from then on, and the marker is
       * the automatic path's to stamp, not a manual run of one rule's.
       */
      await this.importHostsFromScan({
        scan: scan,
        rules: rules,
        existingDevices: existingDevices,
        existingMonitors: existingMonitors,
        monitorTemplates: monitorTemplates,
        result: result,
        attempts: attempts,
        isDryRun: data.isDryRun,
        props: data.props,
      });

      /*
       * The caps are shared across the whole run, dry or real. Stop OPENING
       * further scans once they are spent — each one is a multi-megabyte
       * jsonb read whose hosts this pass could not act on anyway — but say
       * that scans were left unread, so the pending counters below are
       * reported as a floor rather than as the estate's total.
       */
      if (result.isTruncated) {
        result.hasUnevaluatedScans = index < scanStubs.length - 1;
        break;
      }

      /*
       * Yield the event loop between scans: this runs inside an API request
       * handler, and evaluating scan after scan of jsonb back-to-back would
       * starve every other request the process is serving. setTimeout
       * rather than setImmediate because the latter is a bare Node global
       * that the jsdom-based test environment does not define.
       */
      await new Promise<void>((resolve: () => void) => {
        setTimeout(resolve, 0);
      });
    }

    return result;
  }

  /*
   * ------------------------------------------------------------------
   * Internals
   * ------------------------------------------------------------------
   */

  private emptyResult(isDryRun: boolean): AutoImportRuleRunResult {
    return {
      hostsEvaluated: 0,
      hostsMatched: 0,
      hostsExcluded: 0,
      hostsSkippedAlreadyRegistered: 0,
      devicesCreated: 0,
      devicesFailed: 0,
      monitorsWouldCreate: 0,
      monitorsCreated: 0,
      monitorsSkippedAlreadyExisting: 0,
      monitorsSkippedUnsupportedHost: 0,
      monitorsFailed: 0,
      deviceFailureReasons: [],
      monitorFailureReasons: [],
      monitorProvisioningHalted: false,
      isTruncated: false,
      hostsPendingImport: 0,
      monitorsPendingCreation: 0,
      hasUnevaluatedScans: false,
      hasMoreScans: false,
      isDryRun: isDryRun,
      matchedIpAddressSample: [],
    };
  }

  /*
   * Keep the reason a create failed, so the run can say WHY it created
   * nothing instead of pointing at server logs the operator of a self-hosted
   * install may not be able to read. Deduplicated (500 identical failures are
   * one reason) and capped, in both count and length, because this string
   * ends up in a modal.
   */
  private recordFailureReason(reasons: Array<string>, error: unknown): void {
    const message: string = this.describeError(error);

    if (!message) {
      return;
    }

    const trimmed: string = message.substring(0, MAX_RUN_FAILURE_REASON_LENGTH);

    if (reasons.includes(trimmed)) {
      return;
    }

    if (reasons.length >= MAX_RUN_FAILURE_REASONS) {
      return;
    }

    reasons.push(trimmed);
  }

  /*
   * The message an operator should see. Exception extends Error, so one arm
   * covers both; anything else is stringified rather than dropped, because a
   * thrown non-Error is exactly the case where the reason matters most.
   */
  private describeError(error: unknown): string {
    if (error instanceof Error) {
      return (error.message || "").replace(/\s+/g, " ").trim();
    }

    return String(error).replace(/\s+/g, " ").trim();
  }

  private emptyExistingMonitorProvisioningState(): ExistingMonitorProvisioningState {
    return {
      autoProvisionedKeys: new Set(),
      primedDeviceIds: new Set(),
      attemptedProvisioningKeys: new Set(),
      unresolvableTemplateIds: new Set(),
      consecutiveCreateFailures: 0,
      lastCreateFailureReason: "",
      hasProvisionedAnyMonitor: false,
      isProvisioningHalted: false,
      runAddressMonitorsByDeviceId: new Map(),
    };
  }

  // Whether any of these rules gives the hosts it imports a monitor.
  private canProvisionMonitors(
    rules: Array<NetworkDeviceAutoImportRule>,
  ): boolean {
    return rules.some((rule: NetworkDeviceAutoImportRule): boolean => {
      return !rule.isExclusion && Boolean(rule.monitorTemplateId);
    });
  }

  /*
   * ALL enabled rules of the project, paged to completeness — never a capped
   * subset. The label/owner engines cap their fetch at 100 and a dropped
   * rule there merely adds nothing; here a dropped EXCLUSION rule fails
   * OPEN, importing the exact hosts the operator vetoed, nondeterministically
   * (an uncapped unsorted fetch returns Postgres's choice of rows). Rule
   * rows are a handful of scalar columns, so completeness is one query in
   * any realistic project.
   */
  /*
   * The devices a run of `rule` reaches (issue #11451): those at the
   * addresses of the hosts the rule imports - its conditions met, no enabled
   * exclusion rule vetoing - in the project's scans a run reads, each found
   * as the scan's probe sees its address, exactly as a run finds a host's
   * device (primeExistingDevices). Their monitors from the rule's template
   * are the ones the rule would give a second monitor beside, were it
   * pointed at another template without moving them. Writes nothing. Ids
   * lower-cased. One evaluation of the project's rules over every host of
   * its scans, so its questions of their patterns share one allowance
   * (@RuleEvaluation), as a run's do.
   */
  @CaptureSpan()
  @RuleEvaluation()
  public async findDeviceIdsTheRuleReaches(data: {
    projectId: ObjectID;
    rule: AutoImportRuleCandidate;
  }): Promise<Set<string>> {
    const deviceIds: Set<string> = new Set<string>();

    if (data.rule.isExclusion) {
      return deviceIds;
    }

    const exclusionRules: Array<NetworkDeviceAutoImportRule> = (
      await this.loadEnabledRules(data.projectId)
    ).filter((candidate: NetworkDeviceAutoImportRule): boolean => {
      return Boolean(candidate.isExclusion);
    });

    const rules: Array<AutoImportRuleCandidate> = [
      data.rule,
      ...exclusionRules,
    ];

    // The scans a run reads, newest first (applyRuleToCompletedScans).
    const scanStubs: Array<NetworkDeviceDiscoveryScan> =
      await NetworkDeviceDiscoveryScanService.findBy({
        query: {
          projectId: data.projectId,
          status: QueryHelper.any(DISCOVERY_SCAN_IMPORTABLE_STATUSES),
        },
        select: {
          _id: true,
        },
        sort: {
          completedAt: SortOrder.Descending,
        },
        limit: MAX_SCANS_PER_AUTO_IMPORT_RULE_RUN,
        skip: 0,
        props: { isRoot: true },
      });

    for (const scanStub of scanStubs) {
      const scan: NetworkDeviceDiscoveryScan | null =
        await NetworkDeviceDiscoveryScanService.findOneBy({
          query: {
            _id: scanStub.id!,
            projectId: data.projectId,
            status: QueryHelper.any(DISCOVERY_SCAN_IMPORTABLE_STATUSES),
          },
          select: {
            _id: true,
            projectId: true,
            probeId: true,
            status: true,
            statusMessage: true,
            discoveredDevices: true,
          },
          props: { isRoot: true, ignoreHooks: true },
        });

      if (!scan || isDiscoveryScanWaitingForFirstReport(scan)) {
        continue;
      }

      const hostnames: Array<string> = normalizeDiscoveredHosts(
        (scan.discoveredDevices as Array<DiscoveredNetworkDevice>) || [],
      )
        .filter((host: DiscoveredNetworkDevice): boolean => {
          const evaluation: AutoImportHostEvaluation =
            AutoImportRuleMatcher.evaluateHost(rules, host);

          return (
            evaluation.shouldImport &&
            evaluation.matchedRules.includes(data.rule)
          );
        })
        .map((host: DiscoveredNetworkDevice): string => {
          return host.ipAddress || "";
        })
        .filter((hostname: string): boolean => {
          return Boolean(hostname);
        });

      if (hostnames.length === 0) {
        continue;
      }

      const found: Map<string, NetworkDevice> = await this.loadExistingDevices({
        projectId: data.projectId,
        scan: scan,
        hostnames: hostnames,
        // A device the scan's probe cannot tell apart is no host's.
        ambiguousInto: new Set<string>(),
      });

      for (const device of found.values()) {
        if (device.id) {
          deviceIds.add(device.id.toString().toLowerCase());
        }
      }
    }

    return deviceIds;
  }

  private async loadEnabledRules(
    projectId: ObjectID,
  ): Promise<Array<NetworkDeviceAutoImportRule>> {
    const rules: Array<NetworkDeviceAutoImportRule> = [];

    for (let skip: number = 0; ; skip += LIMIT_MAX) {
      const page: Array<NetworkDeviceAutoImportRule> =
        await NetworkDeviceAutoImportRuleService.findBy({
          query: {
            projectId: projectId,
            isEnabled: true,
          },
          select: {
            _id: true,
            name: true,
            isExclusion: true,
            criteria: true,
            ipMatchTarget: true,
            sysNamePattern: true,
            sysDescrPattern: true,
            sysObjectIdPattern: true,
            includePingOnlyHosts: true,
            monitorTemplateId: true,
            oidTemplateId: true,
            pollingIntervalInMinutes: true,
          },
          sort: {
            createdAt: SortOrder.Ascending,
          },
          limit: LIMIT_MAX,
          skip: skip,
          props: { isRoot: true },
        });

      rules.push(...page);

      if (page.length < LIMIT_MAX) {
        break;
      }
    }

    return rules;
  }

  /*
   * Give the devices discovery named the better names a Completed result
   * found for them (OneUptime issues #3677 and #4518).
   *
   * Two kinds of device, planned by two pure planners and renamed by one loop:
   *
   *   - A device that records how discovery named it
   *     (NetworkDevice.discoveredNameSource, every discovery import since
   *     #4518) and is still called exactly that name, when this result names
   *     its host from a strictly better source: its own name (SNMP, then
   *     NetBIOS) over its DNS name, either over its address. Any later scan,
   *     not only the run that imported it — a NetBIOS reply lost on one run is
   *     answered on the next — as long as the result still reports the DNS
   *     name the device has, so a DHCP lease that moved to another machine
   *     does not hand the device that machine's name. A name a person typed
   *     never qualifies: typing it is what makes it differ from the
   *     discovered name. Decided by planDiscoveredNameUpgrades, whose header
   *     explains each condition.
   *
   *   - A device that records nothing — imported mid-run by an older
   *     dashboard or engine — still named by its bare address, created during
   *     THIS run, the case #3677 fixed: a running sweep's partial snapshots
   *     carry no names (reverse DNS and NetBIOS run after the sweep), so a host
   *     imported from one is named by its address until the Completed result
   *     names it. Only devices created during the run (startedAt <= createdAt
   *     <= completedAt): a long-standing device someone deliberately named by
   *     its address is not this bug, and renaming all of those on the first
   *     scan after an upgrade would be a silent mass edit on the one path
   *     nobody reviews. Decided by planRunImportedDeviceRenames.
   *
   * Devices imported before #4518 that are named by a DNS name or a NetBIOS
   * name carry no source and fit neither, so an upgrade renames none of them.
   *
   * Only for a scan whose status is exactly Completed. An In Progress scan's
   * rows have no names yet by construction, and a Failed scan never reaches
   * this path (it is not importable); checking the status here rather than
   * trusting the caller keeps a future change to the importable statuses
   * from turning this on for results that cannot name anything.
   *
   * WHAT A RENAME IS. The name the import would choose now (buildDeviceName
   * under the scan's naming choice), or the import's own address-suffixed
   * fallback when another device already has that name, or nothing when both
   * are taken — the import's collision protocol, with the same
   * case-insensitive check the create-time uniqueness guard runs
   * (DatabaseService.checkUniqueColumnBy), because an update does not enforce
   * name uniqueness and so this has to. The device's own current name never
   * counts against it, and names taken earlier in this same pass do. The new
   * name is recorded as the discovered name with its source, so the device
   * can be improved again; the PTR name is filled into dnsName when the device
   * has none. The write goes through updateOneById so the normal update hooks
   * run: a name is an identity column for site-assignment rules, and
   * re-evaluating them on the new name is exactly what should happen.
   *
   * Never throws. A failed lookup or write is logged per device and the rest
   * carry on, and a failure of the step as a whole is logged and swallowed:
   * a device left with a worse name is a cosmetic fault, and must not cost
   * the scan its import or its processed stamp.
   *
   * Returns how many devices were renamed.
   */
  private async improveDiscoveredDeviceNames(data: {
    scan: NetworkDeviceDiscoveryScan;
  }): Promise<number> {
    const scan: NetworkDeviceDiscoveryScan = data.scan;

    if (scan.status !== DiscoveryScanStatus.Completed) {
      return 0;
    }

    if (!scan.projectId) {
      return 0;
    }

    const projectId: ObjectID = scan.projectId;
    const logAttributes: LogAttributes = {
      projectId: projectId.toString(),
    } as LogAttributes;

    try {
      /*
       * The two planners read different devices (one those that record a
       * source, the other those that do not) and share nothing but the scan,
       * so their lookups run side by side. Upgrades go first in the loop.
       */
      const [upgradePlans, runImportedPlans]: [
        Array<DiscoveredDeviceRenamePlan>,
        Array<DiscoveredDeviceRenamePlan>,
      ] = await Promise.all([
        this.planDiscoveredNameUpgradesForScan({
          scan: scan,
          projectId: projectId,
        }),
        this.planRunImportedDeviceRenamesForScan({
          scan: scan,
          projectId: projectId,
        }),
      ]);

      const plans: Array<DiscoveredDeviceRenamePlan> = [
        ...upgradePlans,
        ...runImportedPlans,
      ];

      // Lower-cased names this pass has already given to a device.
      const namesTakenThisPass: Set<string> = new Set<string>();
      const renamedDeviceIds: Set<string> = new Set<string>();
      let renamedCount: number = 0;
      let attemptedCount: number = 0;
      let skippedCount: number = 0;

      for (let index: number = 0; index < plans.length; index++) {
        const plan: DiscoveredDeviceRenamePlan = plans[index]!;

        // The two planners never share a device; this keeps it that way.
        if (renamedDeviceIds.has(plan.deviceId)) {
          continue;
        }

        if (attemptedCount >= MAX_DEVICE_RENAMES_PER_SCAN_PASS) {
          logger.warn(
            `Auto-import: scan ${scan.id?.toString()} reached the cap of ${MAX_DEVICE_RENAMES_PER_SCAN_PASS} device renames in one pass; ${plans.length - index} device(s) keep the name they have until a later scan names them. Rename them from the Devices list.`,
            logAttributes,
          );
          break;
        }

        renamedDeviceIds.add(plan.deviceId);

        try {
          const newName: string | null = await this.pickFreeDeviceName({
            projectId: projectId,
            deviceId: plan.deviceId,
            candidateNames: plan.candidateNames,
            namesTakenThisPass: namesTakenThisPass,
          });

          if (!newName) {
            skippedCount++;
            logger.debug(
              `Auto-import: not renaming Network Device ${plan.deviceId} (${plan.hostname}); every name it could take (${plan.candidateNames.join(", ")}) already belongs to another device.`,
              logAttributes,
            );
            continue;
          }

          attemptedCount++;

          const update: JSONObject = { name: newName };

          /*
           * Recorded with the name, so the device stays one discovery named:
           * a later scan with a better name still improves it, and a person
           * who renames it still takes it over.
           */
          if (plan.discoveredNameSource) {
            update["discoveredName"] = newName;
            update["discoveredNameSource"] = plan.discoveredNameSource;
          }

          if (plan.dnsName) {
            update["dnsName"] = plan.dnsName;
          }

          await NetworkDeviceService.updateOneById({
            id: new ObjectID(plan.deviceId),
            data: update as unknown as QueryDeepPartialEntity<NetworkDevice>,
            props: { isRoot: true },
          });

          namesTakenThisPass.add(newName.toLowerCase());
          renamedCount++;
        } catch (error) {
          logger.error(
            `Auto-import: could not rename Network Device ${plan.deviceId} (${plan.hostname}) after scan ${scan.id?.toString()} found a better name for it: ${error}`,
            logAttributes,
          );
        }
      }

      if (renamedCount > 0 || skippedCount > 0) {
        logger.info(
          `Auto-import: scan ${scan.id?.toString()} named ${renamedCount} device(s) by a better name than the one discovery had given them (their own name instead of a DNS name or address)${skippedCount > 0 ? `; ${skippedCount} kept their address or name because every name they could take was already in use` : ""}.`,
          logAttributes,
        );
      }

      return renamedCount;
    } catch (error) {
      logger.error(
        `Auto-import: could not give the devices scan ${scan.id?.toString()} named better names; continuing with the import: ${error}`,
        logAttributes,
      );
      return 0;
    }
  }

  /*
   * Record what a Completed result read about the devices already registered
   * at its addresses (OneUptime issue #5185): the SNMP system group, the
   * reverse-DNS name and the NetBIOS name the scan found at each device's
   * address, and that the scan found it there - or, when what it found there
   * contradicts what the device says it is, only that another machine
   * answers at the address. Planned by planDiscoveredDetails, whose header
   * says how a result is matched to a device and why nothing newer is ever
   * replaced; written in batches by NetworkDeviceService.mergeDiscoveredDetails
   * into the device's discovered details, never into its own columns.
   *
   * Only for a scan whose status is exactly Completed: a running scan's
   * partial results carry no names yet, and its final result is a minute
   * away. Archived devices are left as they are, as the ARP learner leaves
   * them.
   *
   * Never throws. A failure is logged and the scan's import and processed
   * stamp go ahead: a detail left unrecorded is filled by the next run.
   *
   * Returns how many devices it recorded something for.
   */
  private async recordDiscoveredDetails(data: {
    scan: NetworkDeviceDiscoveryScan;
  }): Promise<number> {
    const scan: NetworkDeviceDiscoveryScan = data.scan;

    if (
      scan.status !== DiscoveryScanStatus.Completed ||
      !scan.projectId ||
      !scan.id
    ) {
      return 0;
    }

    const projectId: ObjectID = scan.projectId;
    const logAttributes: LogAttributes = {
      projectId: projectId.toString(),
    } as LogAttributes;

    try {
      const findings: Map<string, DiscoveredAddressFindings> =
        getDiscoveredAddressFindings(scan.discoveredDevices);

      if (findings.size === 0) {
        return 0;
      }

      const devices: Array<DiscoveredDetailsDeviceRow> =
        await this.readDevicesForDiscoveredDetails({
          projectId: projectId,
          addresses: Array.from(findings.keys()),
        });

      if (devices.length === 0) {
        return 0;
      }

      const patches: Array<DiscoveredDetailsPatch> = planDiscoveredDetails({
        projectId: projectId.toString(),
        scan: {
          id: scan.id.toString(),
          name: scan.name,
          cidr: scan.cidr,
          completedAt: scan.completedAt,
        },
        hosts: undefined,
        findings: findings,
        devices: devices,
      });

      if (patches.length === 0) {
        return 0;
      }

      await NetworkDeviceService.mergeDiscoveredDetails({
        projectId: projectId,
        patches: patches,
      });

      logger.debug(
        `Discovery: scan ${scan.id.toString()} recorded what it read about ${patches.length} device(s) already at its addresses.`,
        logAttributes,
      );

      return patches.length;
    } catch (error) {
      logger.error(
        `Discovery: could not record what scan ${scan.id.toString()} read about the devices at its addresses; continuing with the import: ${error}`,
        logAttributes,
      );
      return 0;
    }
  }

  /*
   * The project's live devices at these addresses, with what the discovered
   * details plan reads: what each says it is, and what discovery recorded
   * for it already. In chunks of RUN_IMPORTED_DEVICE_LOOKUP_CHUNK_SIZE
   * addresses, each an index lookup on the hostname.
   */
  private async readDevicesForDiscoveredDetails(data: {
    projectId: ObjectID;
    addresses: Array<string>;
  }): Promise<Array<DiscoveredDetailsDeviceRow>> {
    const rows: Array<DiscoveredDetailsDeviceRow> = [];

    for (
      let offset: number = 0;
      offset < data.addresses.length;
      offset += RUN_IMPORTED_DEVICE_LOOKUP_CHUNK_SIZE
    ) {
      const chunk: Array<string> = data.addresses.slice(
        offset,
        offset + RUN_IMPORTED_DEVICE_LOOKUP_CHUNK_SIZE,
      );

      const devices: Array<NetworkDevice> = await NetworkDeviceService.findBy({
        query: {
          projectId: data.projectId,
          hostname: QueryHelper.any(chunk),
          isArchived: false,
        },
        select: {
          _id: true,
          projectId: true,
          hostname: true,
          sysName: true,
          sysObjectId: true,
          dnsName: true,
          discoveredName: true,
          discoveredNameSource: true,
          discoveredDetails: true,
        },
        sort: {},
        limit: LIMIT_MAX,
        skip: 0,
        props: { isRoot: true },
      });

      for (const device of devices) {
        if (!device.id) {
          continue;
        }

        rows.push({
          deviceId: device.id.toString(),
          projectId: device.projectId?.toString(),
          hostname: device.hostname,
          sysName: device.sysName,
          sysObjectId: device.sysObjectId,
          dnsName: device.dnsName,
          discoveredName: device.discoveredName,
          discoveredNameSource: device.discoveredNameSource,
          discoveredDetails: device.discoveredDetails,
        });
      }
    }

    return rows;
  }

  /*
   * The devices at the addresses this result names that discovery named from
   * a source the result can beat, and what to rename them to (issue #4518).
   * Only devices whose recorded source is improvable are read: an estate of
   * SNMP-named devices returns no rows.
   */
  private async planDiscoveredNameUpgradesForScan(data: {
    scan: NetworkDeviceDiscoveryScan;
    projectId: ObjectID;
  }): Promise<Array<DiscoveredDeviceRenamePlan>> {
    // Read once, for the lookup and for the plan.
    const bestHosts: Map<string, BestNamedHost> = getBestNamedHostsByAddress(
      data.scan.discoveredDevices,
    );

    const addresses: Array<string> = listImprovableAddresses(bestHosts);

    if (addresses.length === 0) {
      return [];
    }

    const rows: Array<DiscoveredNameDeviceRow> =
      await this.readDevicesAtAddresses({
        projectId: data.projectId,
        addresses: addresses,
        query: {
          discoveredNameSource: QueryHelper.any([
            ...IMPROVABLE_DEVICE_NAME_SOURCES,
          ]),
        },
        select: {
          _id: true,
          projectId: true,
          name: true,
          hostname: true,
          dnsName: true,
          discoveredName: true,
          discoveredNameSource: true,
          ruleAssignedName: true,
          createdAt: true,
        },
      });

    return planDiscoveredNameUpgrades({
      projectId: data.projectId.toString(),
      hosts: data.scan.discoveredDevices,
      bestHosts: bestHosts,
      devices: rows,
      scan: data.scan,
    });
  }

  /*
   * The project's devices at these addresses that also match `query`, read
   * with `select` in chunks of RUN_IMPORTED_DEVICE_LOOKUP_CHUNK_SIZE
   * addresses, as the rows both rename planners read. A column left out of
   * `select` arrives undefined, which both planners read as "do not rename".
   */
  private async readDevicesAtAddresses(data: {
    projectId: ObjectID;
    addresses: Array<string>;
    query: Query<NetworkDevice>;
    select: Select<NetworkDevice>;
  }): Promise<Array<DiscoveredNameDeviceRow>> {
    const rows: Array<DiscoveredNameDeviceRow> = [];

    for (
      let offset: number = 0;
      offset < data.addresses.length;
      offset += RUN_IMPORTED_DEVICE_LOOKUP_CHUNK_SIZE
    ) {
      const chunk: Array<string> = data.addresses.slice(
        offset,
        offset + RUN_IMPORTED_DEVICE_LOOKUP_CHUNK_SIZE,
      );

      const devices: Array<NetworkDevice> = await NetworkDeviceService.findBy({
        query: {
          ...data.query,
          projectId: data.projectId,
          hostname: QueryHelper.any(chunk),
        },
        select: data.select,
        sort: {},
        limit: LIMIT_MAX,
        skip: 0,
        props: { isRoot: true },
      });

      for (const device of devices) {
        if (!device.id) {
          continue;
        }

        rows.push({
          deviceId: device.id.toString(),
          projectId: device.projectId?.toString(),
          name: device.name,
          hostname: device.hostname,
          dnsName: device.dnsName,
          discoveredName: device.discoveredName,
          discoveredNameSource: device.discoveredNameSource,
          ruleAssignedName: device.ruleAssignedName,
          createdAt: device.createdAt,
        });
      }
    }

    return rows;
  }

  /*
   * The devices THIS run imported by their bare address without recording how
   * they were named, and what to rename them to (issue #3677). Needs both ends
   * of the run: a scan with no startedAt or completedAt renames nothing here.
   */
  private async planRunImportedDeviceRenamesForScan(data: {
    scan: NetworkDeviceDiscoveryScan;
    projectId: ObjectID;
  }): Promise<Array<DiscoveredDeviceRenamePlan>> {
    const scan: NetworkDeviceDiscoveryScan = data.scan;

    if (!scan.startedAt || !scan.completedAt) {
      return [];
    }

    const runStartedAt: Date = OneUptimeDate.fromString(scan.startedAt);

    if (Number.isNaN(runStartedAt.getTime())) {
      return [];
    }

    // Read once, for the lookup and for the plan.
    const namedHosts: Map<string, DiscoveredNetworkDevice> =
      getNamedHostsByAddress(scan.discoveredDevices, scan);

    if (namedHosts.size === 0) {
      return [];
    }

    const rows: Array<RunImportedDeviceRow> = await this.readDevicesAtAddresses(
      {
        projectId: data.projectId,
        addresses: Array.from(namedHosts.keys()),
        query: {
          /*
           * Condition (d) in the query too, so an established estate
           * returns no rows here rather than every device the scan
           * re-reported. The planner checks it again regardless.
           */
          createdAt: QueryHelper.greaterThanEqualTo(runStartedAt),
        },
        select: {
          _id: true,
          projectId: true,
          name: true,
          hostname: true,
          dnsName: true,
          createdAt: true,
          // A device that records it belongs to the upgrade planner.
          discoveredNameSource: true,
        },
      },
    );

    return planRunImportedDeviceRenames({
      projectId: data.projectId.toString(),
      hosts: scan.discoveredDevices,
      namedHosts: namedHosts,
      devices: rows,
      scan: scan,
      runStartedAt: runStartedAt,
      runCompletedAt: scan.completedAt,
    });
  }

  /*
   * The first candidate no OTHER device in the project already holds —
   * compared the way DatabaseService.checkUniqueColumnBy compares at create
   * (case-insensitive, trimmed), and counting names this pass has already
   * handed out, which the database may not show yet. The device being renamed
   * is left out of the count: its own name is not a collision, which is what
   * lets a rename that only changes the case of a name go through. Null when
   * all are taken.
   */
  private async pickFreeDeviceName(data: {
    projectId: ObjectID;
    deviceId: string;
    candidateNames: Array<string>;
    namesTakenThisPass: Set<string>;
  }): Promise<string | null> {
    for (const candidate of data.candidateNames) {
      if (data.namesTakenThisPass.has(candidate.toLowerCase())) {
        continue;
      }

      const holders: number = (
        await NetworkDeviceService.countBy({
          query: {
            projectId: data.projectId,
            name: QueryHelper.findWithSameText(candidate),
            _id: QueryHelper.notEquals(data.deviceId),
          },
          props: { isRoot: true },
        })
      ).toNumber();

      if (holders === 0) {
        return candidate;
      }
    }

    return null;
  }

  private isTooOldToAutoImport(scan: NetworkDeviceDiscoveryScan): boolean {
    if (!scan.completedAt) {
      return false;
    }

    return OneUptimeDate.isBefore(
      OneUptimeDate.fromString(scan.completedAt),
      OneUptimeDate.getSomeHoursAgo(MAX_RESULT_AGE_IN_HOURS),
    );
  }

  /*
   * The project's running map of "this address already has a device", shared
   * across every scan in one sweep.
   *
   * It starts EMPTY and is filled per scan by `primeExistingDevices`, from the
   * addresses that scan actually found. It used to start full — every device
   * in the project, paged out of the database — which was both a full-table
   * read per sweep and, on a fleet whose devices share one `createdAt` (what a
   * bulk import produces), an unstable page walk that SKIPPED hostnames and
   * let this engine create duplicates. See loadExistingDevices.
   */
  private getExistingDevices(data: {
    projectId: ObjectID;
    cache: ExistingHostnamesByProjectId;
  }): Map<string, NetworkDevice> {
    const key: string = data.projectId.toString();

    const cached: Map<string, NetworkDevice> | undefined = data.cache.get(key);

    if (cached) {
      return cached;
    }

    const fresh: Map<string, NetworkDevice> = new Map<string, NetworkDevice>();
    data.cache.set(key, fresh);

    return fresh;
  }

  /*
   * Fills the running map with whatever of THESE addresses already has a
   * device. Only what is found is recorded, so an address that is not
   * registered is looked up again if a later scan in the same sweep carries it
   * — one indexed lookup, and recording absence would go stale the moment this
   * run creates the device.
   *
   * Found as the scan's probe sees each address, and filed under that probe
   * (getExistingDeviceKey): two sites can each have a 10.0.0.5 (issue
   * #9677), and another site's device there is not this scan's host. Returns
   * the addresses whose devices the probe cannot tell apart: a device is
   * there, so none is created, but none is this host's either.
   */
  private async primeExistingDevices(data: {
    projectId: ObjectID;
    scan: Pick<NetworkDeviceDiscoveryScan, "probeId">;
    hostnames: Array<string>;
    into: Map<string, NetworkDevice>;
  }): Promise<Set<string>> {
    const ambiguous: Set<string> = new Set<string>();

    const found: Map<string, NetworkDevice> = await this.loadExistingDevices({
      projectId: data.projectId,
      scan: data.scan,
      hostnames: data.hostnames,
      ambiguousInto: ambiguous,
    });

    for (const [hostname, device] of found) {
      data.into.set(getExistingDeviceKey(data.scan, hostname), device);
    }

    return ambiguous;
  }

  /*
   * The devices already at these addresses, keyed by hostname.
   *
   * This used to load EVERY device in the project, paging `ORDER BY
   * createdAt` — and a bulk discovery import stamps every device it creates
   * with the same `createdAt`, so on a large fleet the sort key is
   * single-valued and `LIMIT/OFFSET` over it returns an arbitrary,
   * non-deterministic slice per call. Pages overlapped and skipped, and a
   * skipped hostname reads as "not registered", which CREATES A DUPLICATE
   * DEVICE — the exact failure the paging was added to prevent. It also cost
   * a full table scan per page.
   *
   * Asking about the addresses the scans actually carry is both correct and
   * an indexed lookup. See NetworkDeviceService.getDevicesByHostnames.
   *
   * Each address is the device the scan's probe sees there (issue #9677):
   * the device it polls, else the one in a site it looks into, never another
   * site's at the same address. Where the probe's site cannot be known, the
   * one device at the address is the host's, as before, so a rule never
   * adds a box twice; devices it cannot tell apart go to `ambiguousInto`.
   */
  private async loadExistingDevices(data: {
    projectId: ObjectID;
    scan: Pick<NetworkDeviceDiscoveryScan, "probeId">;
    hostnames: Array<string>;
    ambiguousInto: Set<string>;
  }): Promise<Map<string, NetworkDevice>> {
    return NetworkDeviceService.getDevicesByHostnames({
      projectId: data.projectId,
      hostnames: data.hostnames,
      seenFrom: {
        probeIds: data.scan.probeId ? [data.scan.probeId] : [],
        whenReachUnknown: WhenReachUnknown.OnlyDeviceAnywhere,
      },
      ambiguousHostnames: data.ambiguousInto,
      select: {
        _id: true,
        projectId: true,
        name: true,
        hostname: true,
        monitoringMethod: true,
        /*
         * What a Ping, IP, Port, NTP, Website, API or SSL Certificate
         * template's monitor needs of a device that already exists (issues
         * #9510, #9546): the probe that polls it, which the monitor runs on,
         * and the monitor bound to it, which a second monitor checking the
         * same thing would duplicate (DeviceMonitorDuplicateCheck).
         */
        probeId: true,
        monitorId: true,
      },
      props: {
        isRoot: true,
      },
    });
  }

  private static monitorProvisioningKey(
    networkDeviceId: ObjectID | string,
    monitorTemplateId: ObjectID | string,
  ): string {
    return `${networkDeviceId.toString()}:${monitorTemplateId.toString()}`;
  }

  /*
   * The project's running record of which devices have which templates'
   * monitors, shared across every scan in one sweep. It starts EMPTY and
   * reads nothing here: each scan adds the devices it found
   * (primeExistingMonitors), as getExistingDevices does for addresses.
   */
  private getExistingMonitors(data: {
    projectId: ObjectID;
    cache: ExistingMonitorsByProjectId;
  }): ExistingMonitorProvisioningState {
    const key: string = data.projectId.toString();
    const cached: ExistingMonitorProvisioningState | undefined =
      data.cache.get(key);

    if (cached) {
      return cached;
    }

    const fresh: ExistingMonitorProvisioningState =
      this.emptyExistingMonitorProvisioningState();
    data.cache.set(key, fresh);
    return fresh;
  }

  /*
   * Records which templates' monitors these devices have already: the
   * monitors made for them (Monitor.autoProvisionedNetworkDeviceId), each
   * its device's monitor from the template it is linked to and from the one
   * it was created from, when a person has linked it to another since or
   * unlinked it (issues #11260, #11266, getTemplatesOfDeviceMonitor). Of any
   * kind, whatever its steps watch now: the device's own read before a
   * create (DeviceMonitorDuplicateCheck) reads the monitors made for the
   * device, and calls one from the same template a duplicate whatever it
   * watches, so every pair settled here is one that read would settle. Only
   * those reads are saved.
   *
   * Each device once per sweep, or per Run Now: a device read for an earlier
   * scan, or created by this run, is not read again. Up to
   * MONITORS_MADE_FOR_DEVICES_CHUNK_SIZE devices a statement, each one
   * lookup on the index of the monitors made for a device, paged by id. Only
   * the columns the pairs need, never a monitor's steps.
   *
   * It replaced a read of every Network Device monitor of the project, steps
   * included, paged by OFFSET over createdAt, on every pass that could give
   * a device a monitor: about 40 MB a minute for a project with 10,000 of
   * them while one of its scans is sweeping (#12376). That read took only
   * Network Device monitors, so the devices of a Ping, Port or web template
   * had their own monitors read again on every pass.
   */
  private async primeExistingMonitors(data: {
    projectId: ObjectID;
    deviceIds: Array<string>;
    state: ExistingMonitorProvisioningState;
  }): Promise<void> {
    const unread: Array<string> = Array.from(
      new Set<string>(
        data.deviceIds.map((deviceId: string): string => {
          return deviceId.toLowerCase();
        }),
      ),
    ).filter((deviceId: string): boolean => {
      return Boolean(deviceId) && !data.state.primedDeviceIds.has(deviceId);
    });

    for (
      let offset: number = 0;
      offset < unread.length;
      offset += MONITORS_MADE_FOR_DEVICES_CHUNK_SIZE
    ) {
      const chunk: Array<string> = unread.slice(
        offset,
        offset + MONITORS_MADE_FOR_DEVICES_CHUNK_SIZE,
      );

      let afterId: ObjectID | undefined = undefined;

      for (;;) {
        const monitors: Array<Monitor> = await MonitorService.findBy({
          query: {
            projectId: data.projectId,
            autoProvisionedNetworkDeviceId: QueryHelper.any(chunk),
            ...(afterId ? { _id: QueryHelper.greaterThan(afterId) } : {}),
          },
          select: {
            _id: true,
            monitorTemplateId: true,
            createdFromMonitorTemplateId: true,
            autoProvisionedNetworkDeviceId: true,
          },
          sort: {
            _id: SortOrder.Ascending,
          },
          limit: LIMIT_MAX,
          skip: 0,
          props: { isRoot: true },
        });

        for (const monitor of monitors) {
          this.recordMonitorMadeForDevice(data.state, monitor);
        }

        const lastId: ObjectID | null | undefined =
          monitors[monitors.length - 1]?.id;

        if (monitors.length < LIMIT_MAX || !lastId) {
          break;
        }

        afterId = lastId;
      }

      // Only once read: a read that failed leaves them to the next scan.
      for (const deviceId of chunk) {
        data.state.primedDeviceIds.add(deviceId);
      }
    }
  }

  // One monitor made for a device: its device's monitor from its templates.
  private recordMonitorMadeForDevice(
    state: ExistingMonitorProvisioningState,
    monitor: Monitor,
  ): void {
    const deviceId: string =
      monitor.autoProvisionedNetworkDeviceId?.toString() || "";

    if (!deviceId) {
      return;
    }

    for (const templateId of getTemplatesOfDeviceMonitor({
      monitorTemplateId: monitor.monitorTemplateId?.toString(),
      createdFromMonitorTemplateId:
        monitor.createdFromMonitorTemplateId?.toString(),
    })) {
      state.autoProvisionedKeys.add(
        NetworkDeviceAutoImportRuleEngineServiceClass.monitorProvisioningKey(
          deviceId,
          templateId,
        ),
      );
    }
  }

  /*
   * After a create lost to another writer: the winner's (device, template)
   * pairs, recorded only while it still watches exactly the device it was
   * made for. A winner a person has since pointed at another device is a
   * conflict the run reports as a failure rather than calling the device
   * monitored - the unique (device, template) index keeps the rule from
   * making it the monitor it is missing.
   */
  private recordExistingMonitor(
    state: ExistingMonitorProvisioningState,
    monitor: Monitor,
  ): void {
    const referencedDeviceIds: Set<string> = new Set(
      NetworkDeviceHydrationUtil.getReferencedNetworkDeviceIds([monitor]),
    );
    const provenanceDeviceId: string =
      monitor.autoProvisionedNetworkDeviceId?.toString() || "";

    if (
      !provenanceDeviceId ||
      referencedDeviceIds.size !== 1 ||
      !referencedDeviceIds.has(provenanceDeviceId)
    ) {
      return;
    }

    for (const templateId of getTemplatesOfDeviceMonitor({
      monitorTemplateId: monitor.monitorTemplateId?.toString(),
      createdFromMonitorTemplateId:
        monitor.createdFromMonitorTemplateId?.toString(),
    })) {
      state.autoProvisionedKeys.add(
        NetworkDeviceAutoImportRuleEngineServiceClass.monitorProvisioningKey(
          provenanceDeviceId,
          templateId,
        ),
      );
    }
  }

  private async loadMonitorTemplates(data: {
    projectId: ObjectID;
    rules: Array<NetworkDeviceAutoImportRule>;
  }): Promise<Map<string, MonitorTemplate>> {
    const ids: Array<ObjectID | string> = Array.from(
      new Map<string, ObjectID | string>(
        data.rules
          .filter((rule: NetworkDeviceAutoImportRule): boolean => {
            return Boolean(rule.monitorTemplateId);
          })
          .map((rule: NetworkDeviceAutoImportRule) => {
            const id: ObjectID | string = rule.monitorTemplateId!;
            return [id.toString(), id];
          }),
      ).values(),
    );

    const templatesById: Map<string, MonitorTemplate> = new Map();
    if (ids.length === 0) {
      return templatesById;
    }

    for (let skip: number = 0; ; skip += LIMIT_MAX) {
      /*
       * Every kind a device's monitor can be made from (issues #9510,
       * #9546): a Network Device template's monitor reads the device's
       * polls, a Ping, IP, Port or NTP template's checks its address, and a
       * Website, API or SSL Certificate template's checks a URL on it - the
       * same kinds Review Results offers (DEVICE_MONITOR_TEMPLATE_TYPES). A
       * rule left pointing at any other kind loads nothing, and its run says
       * why.
       */
      const templates: Array<MonitorTemplate> =
        await MonitorTemplateService.findBy({
          query: {
            _id: QueryHelper.any(ids),
            projectId: data.projectId,
            monitorType: QueryHelper.any([...DEVICE_MONITOR_TEMPLATE_TYPES]),
          },
          select: {
            _id: true,
            projectId: true,
            monitorName: true,
            monitorDescription: true,
            monitorType: true,
            monitorSteps: true,
            monitoringInterval: true,
            minimumProbeAgreement: true,
            customFields: true,
            labels: { _id: true },
          },
          sort: { createdAt: SortOrder.Ascending },
          limit: LIMIT_MAX,
          skip: skip,
          props: { isRoot: true },
        });

      for (const template of templates) {
        if (template.id) {
          /*
           * The monitors this creates carry the template's labels, and
           * MonitorService takes only the project's own. A template saved
           * before its labels were checked can still name another project's
           * label: leave that one out rather than fail every monitor.
           */
          template.labels = await RuleRecordScope.keepRecordsInProject({
            projectId: data.projectId,
            records: template.labels,
            modelType: Label,
            description: `labels of monitor template ${template.id.toString()}`,
            logAttributes: {
              projectId: data.projectId.toString(),
            } as LogAttributes,
          });

          templatesById.set(template.id.toString(), template);
        }
      }

      if (templates.length < LIMIT_MAX) {
        break;
      }
    }

    return templatesById;
  }

  /*
   * The core loop: evaluate every discovered host of one scan against the
   * rule set, create what should import, reconcile selected template monitors,
   * and account for every host in the shared result. Mutates
   * `existingDevices` as it creates, which is what makes duplicate rows,
   * overlapping scans in one sweep, and repeat runs idempotent.
   */
  @RuleEvaluation()
  private async importHostsFromScan(data: {
    scan: NetworkDeviceDiscoveryScan;
    rules: Array<NetworkDeviceAutoImportRule>;
    existingDevices: Map<string, NetworkDevice>;
    existingMonitors: ExistingMonitorProvisioningState;
    monitorTemplates: Map<string, MonitorTemplate>;
    result: AutoImportRuleRunResult;
    attempts: ImportAttemptBudget;
    isDryRun: boolean;
    // Who ran the rule (Run Now); none for the automatic path.
    props?: DatabaseCommonInteractionProps | undefined;
  }): Promise<void> {
    const scan: NetworkDeviceDiscoveryScan = data.scan;
    const result: AutoImportRuleRunResult = data.result;

    if (!scan.projectId) {
      return;
    }

    /*
     * The jsonb is the probe's payload stored verbatim; normalisation fixes
     * the null rows, non-string addresses and duplicate-row flags the
     * Review dialog already learned to survive. See DiscoveredHostUtil.
     */
    const hosts: Array<DiscoveredNetworkDevice> = normalizeDiscoveredHosts(
      (scan.discoveredDevices as Array<DiscoveredNetworkDevice>) || [],
    );

    /*
     * Ask the database about THESE addresses, once, before the loop — rather
     * than having loaded every device in the project up front.
     */
    const ambiguousAddresses: Set<string> = await this.primeExistingDevices({
      projectId: scan.projectId,
      scan: scan,
      hostnames: hosts.map((host: DiscoveredNetworkDevice): string => {
        return host.ipAddress || "";
      }),
      into: data.existingDevices,
    });

    /*
     * And which templates' monitors the devices at those addresses have,
     * once, before the loop - rather than every monitor of the project.
     */
    if (this.canProvisionMonitors(data.rules)) {
      await this.primeExistingMonitors({
        projectId: scan.projectId,
        deviceIds: hosts
          .map((host: DiscoveredNetworkDevice): string => {
            return host.ipAddress
              ? data.existingDevices
                  .get(getExistingDeviceKey(scan, host.ipAddress))
                  ?.id?.toString() || ""
              : "";
          })
          .filter((deviceId: string): boolean => {
            return Boolean(deviceId);
          }),
        state: data.existingMonitors,
      });
    }

    /*
     * The project's naming rules (issue #6619), read the first time this
     * pass creates a device: an auto-imported device is named by them as one
     * imported from Review Results is. Undefined until then; null when the
     * project has none, or they could not be read - its devices are then
     * created under their discovered names, as before.
     */
    let naming: ImportNamingSession | null | undefined = undefined;

    const getNaming: () => Promise<ImportNamingSession | null> =
      async (): Promise<ImportNamingSession | null> => {
        if (naming !== undefined) {
          return naming;
        }

        try {
          naming =
            await NetworkDeviceNamingRuleEngineService.startImportSession(
              scan.projectId!,
            );
        } catch (error) {
          logger.error(
            `Auto-import: could not read the naming rules, so devices are created under their discovered names: ${error}`,
            { projectId: scan.projectId?.toString() } as LogAttributes,
          );
          naming = null;
        }

        return naming;
      };

    /*
     * What this pass counted as still-to-do, deduplicated.
     *
     * A stored result can list the same address twice (duplicate rows are
     * normal enough that normalisation preserves them and the import path
     * treats the second as already-registered), so counting rows rather than
     * distinct work would report a remainder larger than the work that
     * actually remains — in a number whose whole purpose is to be trusted.
     */
    const pendingImportAddresses: Set<string> = new Set<string>();
    const pendingProvisioningKeys: Set<string> = new Set<string>();

    for (const host of hosts) {
      /*
       * The address becomes the device's varchar(100) hostname, on which
       * the create THROWS rather than truncates — and no real address is
       * anywhere near that long, so an over-long "address" is junk that
       * would fail identically on every pass. Refusing it here (instead of
       * counting a devicesFailed per pass forever) is what keeps a
       * pathological scan from failing the same way every worker tick.
       */
      if (!host.ipAddress || host.ipAddress.length > 100) {
        continue;
      }

      result.hostsEvaluated++;

      const evaluation: AutoImportHostEvaluation =
        AutoImportRuleMatcher.evaluateHost(data.rules, host);

      if (evaluation.excludedByRule) {
        result.hostsExcluded++;
        continue;
      }

      if (!evaluation.shouldImport) {
        continue;
      }

      result.hostsMatched++;

      const templateIds: Array<string> = Array.from(
        new Set(
          evaluation.matchedRules
            .map((matchedRule: AutoImportRuleCandidate): string => {
              return matchedRule.monitorTemplateId?.toString() || "";
            })
            .filter((id: string): boolean => {
              return Boolean(id);
            }),
        ),
      );

      /*
       * The OID Collection Template the imported device is LINKED to.
       *
       * A device carries at most one, so unlike the monitor templates above
       * this is not a set: the first matching rule that names one wins, and
       * rules are already in a deterministic order. Linking here is what
       * makes the template a device TYPE rather than a shortcut - without it
       * every scan would import devices that somebody has to go back and
       * bulk-assign by hand, which is the chore issue #3507 is about.
       */
      const oidTemplateIdForHost: ObjectID | undefined = (():
        | ObjectID
        | undefined => {
        for (const matchedRule of evaluation.matchedRules) {
          const candidateId: string =
            matchedRule.oidTemplateId?.toString() || "";

          if (candidateId) {
            return new ObjectID(candidateId);
          }
        }

        return undefined;
      })();

      /*
       * How often the device is polled: the first matching rule that says,
       * in the same deterministic order as the OID template above. A rule
       * that says nothing leaves the device's own default (5 minutes) - and
       * so does a value the rule form could never have written.
       */
      const pollingIntervalForHost: number | undefined = (():
        | number
        | undefined => {
        for (const matchedRule of evaluation.matchedRules) {
          const minutes: unknown = matchedRule.pollingIntervalInMinutes;

          if (isDiscoveryImportPollingInterval(minutes)) {
            return minutes as number;
          }
        }

        return undefined;
      })();

      let networkDevice: NetworkDevice | undefined = data.existingDevices.get(
        getExistingDeviceKey(scan, host.ipAddress),
      );

      /*
       * Devices at the address that the scan's probe cannot tell apart
       * (issue #9677): the host is a device, so none is created - but which
       * one it is cannot be known, so none is given the rule's monitors.
       */
      const isAmbiguous: boolean =
        !networkDevice && ambiguousAddresses.has(host.ipAddress);

      /*
       * Current inventory is authoritative: an isAlreadyRegistered stored
       * by an older server can outlive a deleted device and must not veto
       * re-importing it (none is stored since issue #9906). The map also
       * includes devices created during this run, keeping duplicate rows
       * and overlapping scans idempotent.
       */
      if (networkDevice || isAmbiguous) {
        result.hostsSkippedAlreadyRegistered++;
      }

      if (result.matchedIpAddressSample.length < MAX_MATCHED_IP_SAMPLE) {
        if (!result.matchedIpAddressSample.includes(host.ipAddress)) {
          result.matchedIpAddressSample.push(host.ipAddress);
        }
      }

      if (isAmbiguous) {
        continue;
      }

      if (!networkDevice) {
        if (data.attempts.deviceCount >= MAX_DEVICES_PER_AUTO_IMPORT_RUN) {
          /*
           * Budget spent — stop WRITING, keep COUNTING. The rest of this
           * loop is pure matching over a jsonb array that is already in
           * memory against addresses primeExistingDevices already resolved,
           * so finishing the scan costs nothing the cap exists to prevent,
           * and it is the difference between "imported 500" and "imported
           * 500 of 909, 409 still to go". A run that stopped mid-count
           * reported the truncated numbers as if they were the estate,
           * which is what OneUptime issue #3642 experienced as the
           * remainder being silently dropped.
           */
          result.isTruncated = true;

          if (!pendingImportAddresses.has(host.ipAddress)) {
            pendingImportAddresses.add(host.ipAddress);
            result.hostsPendingImport++;
          }

          continue;
        }

        if (data.isDryRun) {
          /*
           * Add a fully-shaped in-memory device to simulate the create. Its
           * generated id never leaves this process; it merely lets monitor
           * reconciliation deduplicate the same host across duplicate rows
           * and overlapping scans exactly as a real run would.
           */
          data.attempts.deviceCount++;
          networkDevice = buildNetworkDeviceFromDiscoveredHost({
            projectId: scan.projectId,
            host: host,
            scan: scan,
            autoApplyVendorHealthTemplate: true,
            ...(oidTemplateIdForHost
              ? { oidTemplateId: oidTemplateIdForHost }
              : {}),
            ...(pollingIntervalForHost
              ? { pollingIntervalInMinutes: pollingIntervalForHost }
              : {}),
          });
          networkDevice.id = ObjectID.generate();
          data.existingDevices.set(
            getExistingDeviceKey(scan, host.ipAddress),
            networkDevice,
          );
          // Nothing in the database is made for it.
          data.existingMonitors.primedDeviceIds.add(
            networkDevice.id.toString().toLowerCase(),
          );
        } else {
          const createResult: {
            device: NetworkDevice | null;
            wasCreated: boolean;
          } = await this.createDeviceForHost({
            projectId: scan.projectId,
            scan: scan,
            host: host,
            existingDevices: data.existingDevices,
            result: result,
            attempts: data.attempts,
            props: data.props,
            naming: await getNaming(),
            ...(oidTemplateIdForHost
              ? { oidTemplateId: oidTemplateIdForHost }
              : {}),
            ...(pollingIntervalForHost
              ? { pollingIntervalInMinutes: pollingIntervalForHost }
              : {}),
          });

          networkDevice = createResult.device || undefined;

          if (!networkDevice) {
            continue;
          }

          /*
           * New, so nothing was made for it to read. A monitor another
           * path gives it meanwhile is found by the device's own read
           * before any create; a device registered meanwhile is not new.
           */
          if (createResult.wasCreated && networkDevice.id) {
            data.existingMonitors.primedDeviceIds.add(
              networkDevice.id.toString().toLowerCase(),
            );
          }
        }
      }

      if (templateIds.length === 0) {
        continue;
      }

      const monitorsLeftPending: Array<string> =
        await this.ensureMonitorsForDevice({
          projectId: scan.projectId,
          scan: scan,
          host: host,
          networkDevice: networkDevice,
          templateIds: templateIds,
          monitorTemplates: data.monitorTemplates,
          existingMonitors: data.existingMonitors,
          result: result,
          attempts: data.attempts,
          isDryRun: data.isDryRun,
          props: data.props,
        });

      /*
       * Same protocol as the device cap above: the monitor budget stops the
       * creates, not the accounting. It also has its OWN cap, so an estate
       * that is fully imported but unmonitored — the shape of issue #3642 —
       * runs out of monitor budget with nothing pending on the device side,
       * and the operator needs to be told how many devices are still
       * waiting for a monitor.
       */
      for (const templateId of monitorsLeftPending) {
        result.isTruncated = true;

        const pendingKey: string =
          NetworkDeviceAutoImportRuleEngineServiceClass.monitorProvisioningKey(
            networkDevice.id!,
            templateId,
          );

        if (!pendingProvisioningKeys.has(pendingKey)) {
          pendingProvisioningKeys.add(pendingKey);
          result.monitorsPendingCreation++;
        }
      }
    }
  }

  /*
   * Reconcile one device against the templates the matched rules selected.
   *
   * Returns the template ids the run's budget left UNATTEMPTED — empty when
   * every requested monitor was settled, whether created, failed, or skipped
   * because monitoring already existed. A non-empty answer is what makes the
   * run report itself truncated; the ids (rather than a bare count) are what
   * let the caller count one device's leftover work once, however many
   * duplicate rows the scan lists that host under.
   *
   * Two kinds of template, settled two ways (issue #9510). A Network Device
   * template's monitor reads the device's polls, and is reconciled as it
   * always was (ensureNetworkDeviceMonitorsForDevice). A target template's
   * monitor - Ping, IP, Port, NTP, or since issue #9546 Website, API or SSL
   * Certificate - checks the device from a probe, at its address, and is
   * made unless the device already has one it would duplicate - from
   * another template, bound to the device, tied to it, or made by an import
   * - under the device's lock (ensureAddressMonitorsForDevice). A template
   * this run could not load is the first kind's to report, as before.
   */
  private async ensureMonitorsForDevice(data: {
    projectId: ObjectID;
    scan: NetworkDeviceDiscoveryScan;
    host: DiscoveredNetworkDevice;
    networkDevice: NetworkDevice;
    templateIds: Array<string>;
    monitorTemplates: Map<string, MonitorTemplate>;
    existingMonitors: ExistingMonitorProvisioningState;
    result: AutoImportRuleRunResult;
    attempts: ImportAttemptBudget;
    isDryRun: boolean;
    // Who ran the rule (Run Now); none for the automatic path.
    props?: DatabaseCommonInteractionProps | undefined;
  }): Promise<Array<string>> {
    const addressTemplateIds: Array<string> = data.templateIds.filter(
      (templateId: string): boolean => {
        return isDeviceTargetMonitorType(
          data.monitorTemplates.get(templateId)?.monitorType,
        );
      },
    );
    const pollTemplateIds: Array<string> = data.templateIds.filter(
      (templateId: string): boolean => {
        return !addressTemplateIds.includes(templateId);
      },
    );

    const pending: Array<string> = [];

    if (pollTemplateIds.length > 0) {
      pending.push(
        ...(await this.ensureNetworkDeviceMonitorsForDevice({
          ...data,
          templateIds: pollTemplateIds,
          props: data.props,
        })),
      );
    }

    if (addressTemplateIds.length > 0) {
      pending.push(
        ...(await this.ensureAddressMonitorsForDevice({
          ...data,
          templateIds: addressTemplateIds,
          props: data.props,
        })),
      );
    }

    return pending;
  }

  /*
   * A target template's monitor for one device (issues #9510, #9546): the
   * template's criteria, interval, probe agreement, labels and custom field
   * defaults, every step checking the device's own address - or, for a
   * Website, API or SSL Certificate template, the step's URL with the
   * device's address as its host (DeviceMonitorTemplateUtil) - run by the
   * probe that polls the device or else the scan's - the one that just
   * found it.
   *
   * Never a second of its kind (issue #9509): a device that already has a
   * monitor this one would duplicate - from the same template, or of the
   * same kind checking the same thing, whether another template, an import
   * or a person made it, or it is the monitor bound to the device - is
   * counted as already monitored. The check and the create run under the
   * device's lock, which every path that gives a device a monitor holds
   * (DeviceMonitorDuplicateCheck), so an import of the same host in the same
   * second cannot add a twin. A dry run asks the same question of the
   * database and of what it would have made, and writes nothing.
   *
   * Same budget, halting and per-run bookkeeping as the Network Device
   * monitors: one attempt per (device, template) per run.
   */
  private async ensureAddressMonitorsForDevice(data: {
    projectId: ObjectID;
    scan: NetworkDeviceDiscoveryScan;
    host: DiscoveredNetworkDevice;
    networkDevice: NetworkDevice;
    templateIds: Array<string>;
    monitorTemplates: Map<string, MonitorTemplate>;
    existingMonitors: ExistingMonitorProvisioningState;
    result: AutoImportRuleRunResult;
    attempts: ImportAttemptBudget;
    isDryRun: boolean;
    props?: DatabaseCommonInteractionProps | undefined;
  }): Promise<Array<string>> {
    if (!data.networkDevice.id) {
      data.result.monitorsFailed += data.templateIds.length;
      logger.error(
        `Auto-import: cannot provision monitor(s) for ${data.host.ipAddress} because the Network Device has no id.`,
        { projectId: data.projectId.toString() } as LogAttributes,
      );
      return [];
    }

    const networkDeviceId: ObjectID = data.networkDevice.id;

    for (let index: number = 0; index < data.templateIds.length; index++) {
      const templateId: string = data.templateIds[index]!;
      const key: string =
        NetworkDeviceAutoImportRuleEngineServiceClass.monitorProvisioningKey(
          networkDeviceId,
          templateId,
        );

      if (data.existingMonitors.autoProvisionedKeys.has(key)) {
        data.result.monitorsSkippedAlreadyExisting++;
        continue;
      }

      if (data.existingMonitors.attemptedProvisioningKeys.has(key)) {
        continue;
      }

      if (data.existingMonitors.isProvisioningHalted) {
        data.existingMonitors.attemptedProvisioningKeys.add(key);
        data.result.monitorsFailed++;
        data.result.monitorProvisioningHalted = true;
        continue;
      }

      if (data.attempts.monitorCount >= MAX_MONITORS_PER_AUTO_IMPORT_RUN) {
        return data.templateIds.slice(index);
      }

      const template: MonitorTemplate = data.monitorTemplates.get(templateId)!;

      if (
        await this.hasAddressMonitorDuplicate({
          projectId: data.projectId,
          networkDevice: data.networkDevice,
          template: template,
          state: data.existingMonitors,
        })
      ) {
        /*
         * Settled for this run: the device is monitored already, and no
         * other host row or scan of the same device needs to ask again.
         */
        data.existingMonitors.attemptedProvisioningKeys.add(key);
        data.result.monitorsSkippedAlreadyExisting++;
        continue;
      }

      data.attempts.monitorCount++;
      data.existingMonitors.attemptedProvisioningKeys.add(key);

      if (data.isDryRun) {
        data.result.monitorsWouldCreate++;
        data.existingMonitors.autoProvisionedKeys.add(key);
        this.recordRunAddressMonitor({
          state: data.existingMonitors,
          networkDeviceId: networkDeviceId,
          template: template,
        });
        continue;
      }

      try {
        const monitor: Monitor = DeviceMonitorTemplateUtil.buildMonitor({
          template: template,
          networkDevice: data.networkDevice,
        });

        const settled: { isCreated: boolean } =
          await DeviceMonitorDuplicateCheck.underDeviceLock(
            {
              deviceId: networkDeviceId,
              monitorType: template.monitorType,
            },
            async (): Promise<{ isCreated: boolean }> => {
              const meanwhile: DeviceMonitorFacts | null =
                await DeviceMonitorDuplicateCheck.findDuplicate({
                  projectId: data.projectId,
                  device: data.networkDevice,
                  template: template,
                });

              if (meanwhile) {
                return { isCreated: false };
              }

              await this.createAddressMonitor({
                projectId: data.projectId,
                scan: data.scan,
                networkDevice: data.networkDevice,
                monitor: monitor,
                props: data.props,
              });

              return { isCreated: true };
            },
          );

        if (!settled.isCreated) {
          data.result.monitorsSkippedAlreadyExisting++;
          continue;
        }

        data.existingMonitors.autoProvisionedKeys.add(key);
        this.recordRunAddressMonitor({
          state: data.existingMonitors,
          networkDeviceId: networkDeviceId,
          template: template,
        });
        data.result.monitorsCreated++;
        this.recordMonitorCreateSuccess(data.existingMonitors);
      } catch (error) {
        /*
         * Lost a race - the unique (device, template) pair, or another path
         * held the device until it had made its own monitor - reads as
         * already monitored, and proves the create pipeline works.
         */
        let createdMeanwhile: DeviceMonitorFacts | null = null;

        try {
          createdMeanwhile = await DeviceMonitorDuplicateCheck.findDuplicate({
            projectId: data.projectId,
            device: data.networkDevice,
            template: template,
          });
        } catch {
          // The failure below is the one to report.
        }

        if (createdMeanwhile) {
          data.result.monitorsSkippedAlreadyExisting++;
          this.recordMonitorCreateSuccess(data.existingMonitors);
          continue;
        }

        data.result.monitorsFailed++;
        this.recordFailureReason(data.result.monitorFailureReasons, error);
        logger.error(
          `Auto-import: could not create monitor from template ${templateId} for Network Device ${networkDeviceId.toString()} (${data.host.ipAddress}): ${error}`,
          { projectId: data.projectId.toString() } as LogAttributes,
        );
        this.recordMonitorCreateFailure({
          state: data.existingMonitors,
          result: data.result,
          projectId: data.projectId,
          error: error,
        });
      }
    }

    return [];
  }

  /*
   * One target monitor (Ping, IP, Port, NTP, Website, API or SSL
   * Certificate), written in the device's project on
   * the behalf of whoever ran the rule - as a Network Device template's
   * monitor is - and run by the probe that polls the device, else the
   * scan's (DeviceMonitorDuplicateCheck.getAddressMonitorProbes).
   */
  private async createAddressMonitor(data: {
    projectId: ObjectID;
    scan: NetworkDeviceDiscoveryScan;
    networkDevice: NetworkDevice;
    monitor: Monitor;
    // Who ran the rule (Run Now); none for the automatic path.
    props?: DatabaseCommonInteractionProps | undefined;
  }): Promise<void> {
    await MonitorService.create({
      data: data.monitor,
      miscDataProps: DeviceMonitorDuplicateCheck.getAddressMonitorProbes({
        device: data.networkDevice,
        scan: data.scan,
      }),
      props: RuleRunWriteProps.getInProject(data.props, data.projectId),
    });
  }

  /*
   * Whether the device already has a monitor the template's would duplicate
   * (DeviceMonitorDuplicates): one in the database - made for the device,
   * or bound to it - or one this run made or, dry, would have made.
   */
  private async hasAddressMonitorDuplicate(data: {
    projectId: ObjectID;
    networkDevice: NetworkDevice;
    template: MonitorTemplate;
    state: ExistingMonitorProvisioningState;
  }): Promise<boolean> {
    const fromThisRun: Array<DeviceMonitorFacts> =
      data.state.runAddressMonitorsByDeviceId.get(
        data.networkDevice.id!.toString(),
      ) || [];

    const inDatabase: Array<DeviceMonitorFacts> =
      await DeviceMonitorDuplicateCheck.readDeviceMonitors({
        projectId: data.projectId,
        device: data.networkDevice,
      });

    return Boolean(
      findDuplicateDeviceMonitor({
        candidate: toDeviceMonitorCandidate({
          monitorType: data.template.monitorType,
          monitorTemplateId: data.template.id,
          monitorSteps: data.template.monitorSteps,
        }),
        monitors: [...inDatabase, ...fromThisRun],
      }),
    );
  }

  // A target monitor this run made, or would have made, for a device.
  private recordRunAddressMonitor(data: {
    state: ExistingMonitorProvisioningState;
    networkDeviceId: ObjectID;
    template: MonitorTemplate;
  }): void {
    const deviceKey: string = data.networkDeviceId.toString();
    const candidate: ReturnType<typeof toDeviceMonitorCandidate> =
      toDeviceMonitorCandidate({
        monitorType: data.template.monitorType,
        monitorTemplateId: data.template.id,
        monitorSteps: data.template.monitorSteps,
      });

    const monitors: Array<DeviceMonitorFacts> =
      data.state.runAddressMonitorsByDeviceId.get(deviceKey) || [];

    monitors.push({
      id: "",
      name: "",
      monitorType: candidate.monitorType,
      monitorTemplateId: candidate.monitorTemplateId,
      checkKeys: candidate.checkKeys,
    });

    data.state.runAddressMonitorsByDeviceId.set(deviceKey, monitors);
  }

  /*
   * The Network Device templates' half of ensureMonitorsForDevice: what it
   * always did, for monitors that read the device's polls.
   */
  private async ensureNetworkDeviceMonitorsForDevice(data: {
    projectId: ObjectID;
    host: DiscoveredNetworkDevice;
    networkDevice: NetworkDevice;
    templateIds: Array<string>;
    monitorTemplates: Map<string, MonitorTemplate>;
    existingMonitors: ExistingMonitorProvisioningState;
    result: AutoImportRuleRunResult;
    attempts: ImportAttemptBudget;
    isDryRun: boolean;
    // Who ran the rule (Run Now); none for the automatic path.
    props?: DatabaseCommonInteractionProps | undefined;
  }): Promise<Array<string>> {
    /*
     * A Network Device monitor is fed by the device's polls, and nothing
     * polls a monitor-backed device — its bound monitor's status IS its
     * status — so a monitor provisioned onto one could only ever sit inert.
     * The DEVICE's method is the whole test. A ping-only host is no longer
     * a reason to skip: it imports as a Probe device, pinged on schedule,
     * and its monitor evaluates reachability from that ping while the OID
     * and interface criteria stay unevaluated (null) until credentials
     * arrive and a walk runs — see SnmpMonitorCriteria.
     */
    if (
      NetworkDeviceMonitoringMethodUtil.isMonitorBacked(
        data.networkDevice.monitoringMethod,
      )
    ) {
      data.result.monitorsSkippedUnsupportedHost += data.templateIds.length;
      return [];
    }

    if (!data.networkDevice.id) {
      data.result.monitorsFailed += data.templateIds.length;
      logger.error(
        `Auto-import: cannot provision monitor(s) for ${data.host.ipAddress} because the Network Device has no id.`,
        { projectId: data.projectId.toString() } as LogAttributes,
      );
      return [];
    }

    const networkDeviceId: ObjectID = data.networkDevice.id;
    const pendingTemplateIds: Array<string> = [];

    /*
     * The monitors made for the scan's devices were read before the loop
     * (primeExistingMonitors). Settle everything they already cover before
     * reading this device's own; an established fleet whose monitors are
     * already reconciled must not read every discovered device's monitors on
     * every scan.
     */
    for (const templateId of data.templateIds) {
      const key: string =
        NetworkDeviceAutoImportRuleEngineServiceClass.monitorProvisioningKey(
          networkDeviceId,
          templateId,
        );

      if (data.existingMonitors.autoProvisionedKeys.has(key)) {
        data.result.monitorsSkippedAlreadyExisting++;
        continue;
      }

      if (data.existingMonitors.attemptedProvisioningKeys.has(key)) {
        continue;
      }

      pendingTemplateIds.push(templateId);
    }

    if (pendingTemplateIds.length === 0) {
      return [];
    }

    /*
     * Everything below here costs the run something — a monitor budget slot, a
     * per-device search of the unindexed monitor step payload, a create round
     * trip. None of it is worth spending on work this run has already proved
     * cannot succeed, so the two systemic verdicts are settled next: a
     * template this run could not load, and a create pipeline that has failed
     * identically for every device it tried.
     *
     * Both still COUNT the monitors that are missing. "0 created, and here is
     * why" is the answer; quietly reporting fewer missing monitors than there
     * are would trade one confusing dialog for another.
     */
    const resolvableTemplateIds: Array<string> = [];

    for (const templateId of pendingTemplateIds) {
      if (
        !data.existingMonitors.isProvisioningHalted &&
        !data.existingMonitors.unresolvableTemplateIds.has(templateId)
      ) {
        resolvableTemplateIds.push(templateId);
        continue;
      }

      /*
       * Counted once and then settled. Marking the (device, template) key
       * attempted is what keeps a host carried by two overlapping scans in the
       * same run from being counted as two missing monitors — the same
       * bookkeeping a real attempt does, for the same reason.
       */
      data.existingMonitors.attemptedProvisioningKeys.add(
        NetworkDeviceAutoImportRuleEngineServiceClass.monitorProvisioningKey(
          networkDeviceId,
          templateId,
        ),
      );
      data.result.monitorsFailed++;
      data.result.monitorProvisioningHalted = true;
    }

    if (resolvableTemplateIds.length === 0) {
      return [];
    }

    /*
     * Do not read the device's monitors after this run's monitor-work budget
     * is already exhausted. The device remains unreconciled and the
     * truncated marker protocol brings it back on the next bounded pass —
     * counted, so the operator is told how many devices are still waiting
     * rather than left to infer it from a total that stopped early.
     */
    if (data.attempts.monitorCount >= MAX_MONITORS_PER_AUTO_IMPORT_RUN) {
      return resolvableTemplateIds;
    }

    /*
     * WHETHER THE DEVICE HAS THIS TEMPLATE'S MONITOR ALREADY (issue #10990),
     * asked of the device's own monitors, as every other path asks it
     * (DeviceMonitorDuplicateCheck): the ones made for it, tied to it,
     * watching it in their steps, and the one bound to it. Read once for the
     * device, as it is now - a monitor a person made a moment ago is seen -
     * and on a dry run too, so the dry run predicts the skips its real run
     * makes.
     *
     * This used to be "does ANY Network Device monitor watch the device that
     * an import did not make" - and if one did, every template was skipped:
     * a device with a hand-made monitor for one OID, or with the monitor of a
     * template since deleted (deleting a template unlinks its monitors), was
     * never given the rule's template's monitor, and the run counted it as
     * already monitored. The shared rule (DeviceMonitorDuplicates) says what
     * a duplicate is: for a Network Device template, a monitor from the same
     * template. Two Network Device monitors from two templates are two alert
     * sets, as an alert policy gives a device one per policy that covers it.
     */
    const isAnyTemplateLoaded: boolean = resolvableTemplateIds.some(
      (templateId: string): boolean => {
        return data.monitorTemplates.has(templateId);
      },
    );

    // A template that did not load is settled below; nothing to ask for it.
    const deviceMonitors: Array<DeviceMonitorFacts> = isAnyTemplateLoaded
      ? await DeviceMonitorDuplicateCheck.readDeviceMonitors({
          projectId: data.projectId,
          device: data.networkDevice,
        })
      : [];

    for (let index: number = 0; index < resolvableTemplateIds.length; index++) {
      const templateId: string = resolvableTemplateIds[index]!;
      const key: string =
        NetworkDeviceAutoImportRuleEngineServiceClass.monitorProvisioningKey(
          networkDeviceId,
          templateId,
        );

      /*
       * A create earlier in THIS device's loop can be the one that trips the
       * systemic verdict. The rest of its templates are then in exactly the
       * position of every device after it.
       */
      if (data.existingMonitors.isProvisioningHalted) {
        data.existingMonitors.attemptedProvisioningKeys.add(key);
        data.result.monitorsFailed++;
        data.result.monitorProvisioningHalted = true;
        continue;
      }

      /* Made by this run already, for another row of the same device. */
      if (data.existingMonitors.autoProvisionedKeys.has(key)) {
        data.result.monitorsSkippedAlreadyExisting++;
        continue;
      }

      const knownTemplate: MonitorTemplate | undefined =
        data.monitorTemplates.get(templateId);

      /*
       * The device has this template's monitor already, however it came to
       * have it (see deviceMonitors above): settled for this run, and no
       * budget spent on it.
       */
      if (
        knownTemplate &&
        findDuplicateDeviceMonitor({
          candidate: toDeviceMonitorCandidate({
            monitorType: knownTemplate.monitorType,
            monitorTemplateId: knownTemplate.id,
            monitorSteps: knownTemplate.monitorSteps,
          }),
          monitors: deviceMonitors,
        })
      ) {
        data.existingMonitors.attemptedProvisioningKeys.add(key);
        data.result.monitorsSkippedAlreadyExisting++;
        continue;
      }

      /*
       * Budget spent mid-device. Everything from here on is untouched, so
       * that is exactly what is left pending for this device.
       */
      if (data.attempts.monitorCount >= MAX_MONITORS_PER_AUTO_IMPORT_RUN) {
        return resolvableTemplateIds.slice(index);
      }

      data.attempts.monitorCount++;
      data.existingMonitors.attemptedProvisioningKeys.add(key);

      /*
       * A template the run could not load is a fault in the RULE, not in this
       * host: the rule points at a template that has been deleted, moved to
       * another project, or changed to a different monitor type since the rule
       * was saved (the rule form validates all three, but only at save time).
       * It will be just as unloadable for every other device, so the verdict is
       * recorded once and every later host short-circuits above — instead of
       * spending the run's whole monitor budget re-proving it, which is what
       * turned this into "500 monitors failed, stopped at the run cap, run
       * again to continue" in issue #3643.
       */
      const template: MonitorTemplate | undefined =
        data.monitorTemplates.get(templateId);

      if (!template) {
        data.existingMonitors.unresolvableTemplateIds.add(templateId);
        data.result.monitorsFailed++;
        data.result.monitorProvisioningHalted = true;
        this.recordFailureReason(
          data.result.monitorFailureReasons,
          new Error(
            "This rule's Monitor Template could not be loaded. It may have been deleted, moved to another project, or changed to a kind of monitor that cannot check a device. Edit the rule and pick a Network Device, Ping, IP, Port, NTP, Website, API or SSL Certificate template.",
          ),
        );
        logger.error(
          `Auto-import: monitor template ${templateId} is missing, deleted, or not a template that can check a device in project ${data.projectId.toString()}. No monitors will be provisioned from it for the rest of this run.`,
          { projectId: data.projectId.toString() } as LogAttributes,
        );
        continue;
      }

      if (data.isDryRun) {
        data.result.monitorsWouldCreate++;
        data.existingMonitors.autoProvisionedKeys.add(key);
        continue;
      }

      try {
        const monitor: Monitor = NetworkDeviceMonitorTemplateUtil.buildMonitor({
          template: template,
          networkDevice: data.networkDevice,
        });

        /*
         * In the device's project: MonitorService creates a monitor only in
         * the project on the request. On the behalf of whoever ran the rule,
         * so the monitor is theirs in the audit log and they are its creator.
         */
        await MonitorService.create({
          data: monitor,
          props: RuleRunWriteProps.getInProject(data.props, data.projectId),
        });

        data.existingMonitors.autoProvisionedKeys.add(key);
        data.result.monitorsCreated++;
        this.recordMonitorCreateSuccess(data.existingMonitors);
      } catch (error) {
        /*
         * The partial unique index is the final race backstop. If another
         * writer won between our cache read and create, classify that as an
         * idempotent skip; otherwise expose a real provisioning failure and
         * leave the key absent so a later scan or Run Now can retry it.
         */
        const createdMeanwhile: Monitor | null = await MonitorService.findOneBy(
          {
            query: {
              projectId: data.projectId,
              monitorType: MonitorType.NetworkDevice,
              monitorTemplateId: new ObjectID(templateId),
              autoProvisionedNetworkDeviceId: networkDeviceId,
            },
            select: {
              _id: true,
              monitorType: true,
              monitorSteps: true,
              monitorTemplateId: true,
              autoProvisionedNetworkDeviceId: true,
            },
            props: { isRoot: true },
          },
        );

        if (createdMeanwhile) {
          this.recordExistingMonitor(data.existingMonitors, createdMeanwhile);

          if (data.existingMonitors.autoProvisionedKeys.has(key)) {
            data.result.monitorsSkippedAlreadyExisting++;
            /*
             * Losing this race proves the create pipeline works — somebody
             * else just used it — so it is not evidence of a systemic fault.
             */
            this.recordMonitorCreateSuccess(data.existingMonitors);
            continue;
          }
        }

        data.result.monitorsFailed++;
        this.recordFailureReason(data.result.monitorFailureReasons, error);
        logger.error(
          `Auto-import: could not create monitor from template ${templateId} for Network Device ${networkDeviceId.toString()} (${data.host.ipAddress}): ${error}`,
          { projectId: data.projectId.toString() } as LogAttributes,
        );
        this.recordMonitorCreateFailure({
          state: data.existingMonitors,
          result: data.result,
          projectId: data.projectId,
          error: error,
        });
      }
    }

    return [];
  }

  /*
   * A create succeeded (or lost a race to another writer, which proves the
   * same thing): whatever the last failures were, they were not systemic, and
   * this run has now seen the create pipeline work at least once.
   */
  private recordMonitorCreateSuccess(
    state: ExistingMonitorProvisioningState,
  ): void {
    state.consecutiveCreateFailures = 0;
    state.lastCreateFailureReason = "";
    state.hasProvisionedAnyMonitor = true;
  }

  /*
   * Decide whether one monitor create failure is this host's problem or the
   * whole run's. The bar is deliberately high, because giving up early on a
   * per-host fault would silently cost an estate its monitors — the failure
   * this fix exists to make visible. All three must hold: the run has never
   * created a monitor, the last MAX_CONSECUTIVE_MONITOR_CREATE_FAILURES
   * attempts all failed, and they all failed with the SAME message.
   */
  private recordMonitorCreateFailure(data: {
    state: ExistingMonitorProvisioningState;
    result: AutoImportRuleRunResult;
    projectId: ObjectID;
    error: unknown;
  }): void {
    const reason: string = this.describeError(data.error);

    if (reason && reason === data.state.lastCreateFailureReason) {
      data.state.consecutiveCreateFailures++;
    } else {
      data.state.lastCreateFailureReason = reason;
      data.state.consecutiveCreateFailures = 1;
    }

    if (data.state.hasProvisionedAnyMonitor) {
      return;
    }

    if (
      data.state.consecutiveCreateFailures <
      MAX_CONSECUTIVE_MONITOR_CREATE_FAILURES
    ) {
      return;
    }

    data.state.isProvisioningHalted = true;
    data.result.monitorProvisioningHalted = true;

    logger.error(
      `Auto-import: ${MAX_CONSECUTIVE_MONITOR_CREATE_FAILURES} Network Device monitor creates failed identically for project ${data.projectId.toString()} with none succeeding ("${reason}"). Treating this as a systemic failure and provisioning no further monitors this run.`,
      { projectId: data.projectId.toString() } as LogAttributes,
    );
  }

  /*
   * One host -> one device, with the collision protocol the estate needs:
   *
   * Device names are unique per project (an app-level check, not a DB
   * constraint) while addresses are not unique at all, so the failure modes
   * split. A create that fails re-checks the ADDRESS first — losing a race
   * to a concurrent import of the same host must read as "already
   * registered", not spawn a renamed twin. Only when the address is still
   * free is the name the problem (two hosts legitimately sharing a sysName),
   * and one retry under the address-suffixed fallback name settles it.
   */
  private async createDeviceForHost(data: {
    oidTemplateId?: ObjectID | undefined;
    pollingIntervalInMinutes?: number | undefined;
    projectId: ObjectID;
    scan: NetworkDeviceDiscoveryScan;
    host: DiscoveredNetworkDevice;
    existingDevices: Map<string, NetworkDevice>;
    result: AutoImportRuleRunResult;
    attempts: ImportAttemptBudget;
    // Who ran the rule (Run Now); none for the automatic path.
    props?: DatabaseCommonInteractionProps | undefined;
    // The project's naming rules for this pass, when it has any (issue #6619).
    naming?: ImportNamingSession | null | undefined;
  }): Promise<{ device: NetworkDevice | null; wasCreated: boolean }> {
    data.attempts.deviceCount++;

    const ruleNaming: ImportNaming | null = data.naming
      ? data.naming.nameScanHost(data.host, data.scan)
      : null;

    const attemptCreate: (
      name?: string,
      byRule?: ImportNaming,
    ) => Promise<NetworkDevice> = async (
      name?: string,
      byRule?: ImportNaming,
    ): Promise<NetworkDevice> => {
      const built: NetworkDevice = buildNetworkDeviceFromDiscoveredHost({
        projectId: data.projectId,
        host: data.host,
        scan: data.scan,
        name: name,
        /*
         * Zero-touch all the way down: nobody reviews an auto-imported
         * device, so nobody would ever click the vendor-template banner.
         * The first poll that fingerprints the vendor seeds the Health
         * OIDs instead (NetworkInventoryUtil).
         */
        autoApplyVendorHealthTemplate: true,
        ...(data.oidTemplateId ? { oidTemplateId: data.oidTemplateId } : {}),
        ...(data.pollingIntervalInMinutes
          ? { pollingIntervalInMinutes: data.pollingIntervalInMinutes }
          : {}),
      });
      const device: NetworkDevice = byRule
        ? nameDeviceByRule({
            device: built,
            naming: byRule,
            address: data.host.ipAddress,
            isDiscoveredDevice: false,
          })
        : built;

      // On the behalf of whoever ran the rule: theirs in the audit log.
      const created: NetworkDevice = await NetworkDeviceService.create({
        data: device,
        props: RuleRunWriteProps.get(data.props),
      });

      // Held, so a later host's rule name never takes it.
      data.naming?.hold((created || device).name);

      return created || device;
    };

    let createdDevice: NetworkDevice;

    /*
     * Named by the naming rules first, when they name the host. A create
     * under the rule's name that fails is tried under the discovered name,
     * then its address-suffixed fallback, exactly as an import without
     * naming rules - unless the address was registered meanwhile.
     */
    if (ruleNaming?.name) {
      try {
        createdDevice = await attemptCreate(ruleNaming.name, ruleNaming);
        data.result.devicesCreated++;
        data.existingDevices.set(
          getExistingDeviceKey(data.scan, data.host.ipAddress),
          createdDevice,
        );

        return { device: createdDevice, wasCreated: true };
      } catch (ruleNameError) {
        const registered: RegisteredMeanwhile =
          await this.findRegisteredMeanwhile(data);

        if (registered.device) {
          data.result.hostsSkippedAlreadyRegistered++;
          data.existingDevices.set(
            getExistingDeviceKey(data.scan, data.host.ipAddress),
            registered.device,
          );
          return { device: registered.device, wasCreated: false };
        }

        if (registered.isAmbiguous) {
          data.result.hostsSkippedAlreadyRegistered++;
          return { device: null, wasCreated: false };
        }

        logger.debug(
          `Auto-import: ${data.host.ipAddress} could not be created under its naming rule's name "${ruleNaming.name}", so it is created under its discovered name: ${ruleNameError}`,
        );
      }
    }

    try {
      createdDevice = await attemptCreate();
    } catch (firstError) {
      const registeredMeanwhile: RegisteredMeanwhile =
        await this.findRegisteredMeanwhile(data);

      if (registeredMeanwhile.device) {
        // Skipped is a sub-bucket of matched, same as the other run results.
        data.result.hostsSkippedAlreadyRegistered++;
        data.existingDevices.set(
          getExistingDeviceKey(data.scan, data.host.ipAddress),
          registeredMeanwhile.device,
        );
        return { device: registeredMeanwhile.device, wasCreated: false };
      }

      if (registeredMeanwhile.isAmbiguous) {
        data.result.hostsSkippedAlreadyRegistered++;
        return { device: null, wasCreated: false };
      }

      try {
        /*
         * Named under the SAME naming choice as the first attempt. The
         * fallback is the first attempt's name plus the address, so a scan
         * with short names on retries "web (10.0.0.5)" — not
         * "web.corp.example.com (10.0.0.5)", which would be a device named by
         * the FQDN the operator asked to drop, and only for the hosts that
         * happened to collide.
         */
        createdDevice = await attemptCreate(
          buildFallbackDeviceName(data.host, data.scan),
        );
      } catch (secondError) {
        data.result.devicesFailed++;
        this.recordFailureReason(data.result.deviceFailureReasons, secondError);
        logger.error(
          `Auto-import: could not create a device for ${data.host.ipAddress} (scan ${data.scan.id?.toString()}): ${firstError} / retry: ${secondError}`,
          { projectId: data.projectId.toString() } as LogAttributes,
        );
        return { device: null, wasCreated: false };
      }
    }

    data.result.devicesCreated++;
    data.existingDevices.set(
      getExistingDeviceKey(data.scan, data.host.ipAddress),
      createdDevice,
    );

    return { device: createdDevice, wasCreated: true };
  }

  /*
   * After a create failed: whether the host's address was registered
   * meanwhile - another import, a rule or a person got there first - or the
   * name was the problem. Asked as the scan's probe sees the address (issue
   * #9677): two branches' routers can share a name and a 10.0.0.5, and the
   * other branch's is no reason to leave this one out.
   */
  private async findRegisteredMeanwhile(data: {
    projectId: ObjectID;
    scan: NetworkDeviceDiscoveryScan;
    host: DiscoveredNetworkDevice;
  }): Promise<RegisteredMeanwhile> {
    const ambiguous: Set<string> = new Set<string>();

    const found: Map<string, NetworkDevice> = await this.loadExistingDevices({
      projectId: data.projectId,
      scan: data.scan,
      hostnames: [data.host.ipAddress],
      ambiguousInto: ambiguous,
    });

    return {
      device: found.get(data.host.ipAddress) || null,
      isAmbiguous: ambiguous.has(data.host.ipAddress),
    };
  }

  /*
   * The one write this engine makes to the scan row: stamp the processed
   * marker, in a single hook-free compare-and-set on the run state that was
   * read, for the reasons on processCompletedScan. The claim endpoint's
   * hook-free contract is why this must never go through updateOneById: the
   * scan service deliberately has no update-success hooks to piggyback on,
   * and this write must not fire the full pipeline on every worker tick.
   *
   * The stored hosts are left exactly as the probe reported them (issue
   * #9906). This used to flip isAlreadyRegistered on the rows it imported,
   * so the Review dialog would stop offering them; every read now works out
   * which hosts are devices from the inventory itself, per site, so the flip
   * only left a copy of the answer in the column that went stale the moment
   * a device was deleted (DiscoveredHostRegistration).
   *
   * The CAS defends against exactly one concurrent writer — the ingest
   * endpoint, which rewrites completedAt with a final upload, and moves the
   * row's version on with every partial upload that carries hosts.
   */
  private async stampScan(data: {
    scan: NetworkDeviceDiscoveryScan;
    leaveMarkerUnstamped?: boolean;
    /*
     * The scan is waiting for its run's first report (processCompletedScan):
     * stamp only while it still carries the claim marker, which that report
     * replaces in the same breath as it clears this stamp - so a report
     * racing the stamp always wins, even one whose counts match the run
     * before's, as a re-run of the same range's can.
     */
    isWaitingForFirstReport?: boolean;
  }): Promise<void> {
    if (data.leaveMarkerUnstamped) {
      return;
    }

    const payload: JSONObject = {
      autoImportProcessedAt: OneUptimeDate.getCurrentDate(),
    };

    await NetworkDeviceDiscoveryScanService.updateColumnsByIdWithoutHooks({
      id: data.scan.id!,
      // Cast: the model's JSON column makes DeepPartial recursion blow up.
      data: payload as unknown as QueryDeepPartialEntity<NetworkDeviceDiscoveryScan>,
      expectedData: {
        /*
         * The scan's own status, not the literal "Completed" this used to
         * pin. A scan that is still sweeping is importable now (issue
         * #3599), and its status is exactly the thing that changes when its
         * run ends — so reading it off the row keeps the guard doing what it
         * always did rather than making an In Progress stamp always miss.
         */
        status: data.scan.status ?? null,
        completedAt: data.scan.completedAt || null,
        /*
         * What a running scan's uploads of hosts move, so hosts landing
         * between the read and this write are caught the way a completion
         * is: the stamp misses, the marker stays NULL, and the next tick
         * processes the newer host list.
         *
         * The version, moved on by every partial upload that carries hosts
         * and by nothing a sweep sends without them (issue #12375). This
         * used to be the two host counts, and the swept-address count moves
         * with every progress report. A report of progress alone, which
         * changes no host and clears no marker, therefore made the stamp
         * miss, and the pass ran again a minute later over the same hosts.
         * And two host lists with the same counts (a host whose hardware
         * identity arrived, the ICMP-filtered fallback pass) slipped past
         * them, to wait for the next upload. A version slips past neither.
         */
        version: data.scan.version ?? null,
        respondedHostCount: data.scan.respondedHostCount ?? null,
        ...(data.isWaitingForFirstReport
          ? { statusMessage: DISCOVERY_SCAN_STARTED_MESSAGE }
          : {}),
      } as unknown as QueryDeepPartialEntity<NetworkDeviceDiscoveryScan>,
    });
  }
}

export default new NetworkDeviceAutoImportRuleEngineServiceClass();
