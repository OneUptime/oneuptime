import AppLink from "../AppLink/AppLink";
import TableSkeleton from "Common/UI/Components/Skeleton/TableSkeleton";
import { SensitivityPill } from "./DataSecurityPills";
import FindingOccurrences from "./FindingOccurrences";
import { getTelemetryStoreOwnerRoute } from "./FindingOccurrenceLinks";
import { DataTypeNamer, useDataTypeNamer } from "./IssueDataTypes";
import {
  DROP_METRIC,
  DROP_NOTICE,
  DROPPED,
  DROPPED_TOOLTIP,
  DropMetricState,
  getDropMetricState,
  getPrivacyRulesHubRoute,
  getScrubItGates,
  getScrubItState,
  SCRUB_IT,
  SCRUB_NOTICES,
  SCRUB_UNAVAILABLE_SENTENCES,
  ScrubItGates,
  ScrubItState,
} from "./TelemetryScrubIt";
import TelemetryRuleNotice from "./TelemetryRuleNotice";
import DropMetricModal from "./DropMetricModal";
import ScrubItModal from "./ScrubItModal";
import HashInsteadNotice from "../Telemetry/HashInstead/HashInsteadNotice";
import {
  ScrubRulesHidingAddressesState,
  useScrubRulesHidingAddresses,
} from "../Telemetry/HashInstead/UseScrubRulesHidingAddresses";
import {
  findHidingRuleOfRecords,
  ScrubRuleHidingAddresses,
} from "Common/Types/Telemetry/ScrubRuleAddresses";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import DataSecurityIssue from "Common/Models/DatabaseModels/DataSecurityIssue";
import DataStore from "Common/Models/DatabaseModels/DataStore";
import DataStoreFinding from "Common/Models/DatabaseModels/DataStoreFinding";
import Route from "Common/Types/API/Route";
import GreaterThanOrEqual from "Common/Types/BaseDatabase/GreaterThanOrEqual";
import Select from "Common/Types/BaseDatabase/Select";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { Green500, Yellow500 } from "Common/Types/BrandColors";
import DataSecurityIssueResolution from "Common/Types/DataSecurity/DataSecurityIssueResolution";
import { RESOLUTION_LABELS } from "./IssueResolutionCopy";
import {
  DataSecurityDropMetricResult,
  DataSecurityScrubResult,
  DataSecurityScrubSignal,
} from "Common/Types/DataSecurity/DataSecurityApiTypes";
import {
  getScrubTarget,
  isMetricNameFinding,
  ScrubTarget,
} from "Common/Types/DataSecurity/TelemetryScrubTarget";
import {
  FINDING_FRESHNESS_IN_DAYS,
  getTelemetryCheckIdOfDataType,
  isUnscrubbedTelemetryFinding,
  isFindingCounted,
} from "Common/Types/DataSecurity/DataSecurityCheckCatalog";
import DataConfidence from "Common/Types/DataSecurity/DataConfidence";
import {
  DataStoreKind,
  getDataStoreKindInfo,
} from "Common/Types/DataSecurity/DataStoreKind";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import Button, { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import Icon from "Common/UI/Components/Icon/Icon";
import Pill from "Common/UI/Components/Pill/Pill";
import API from "Common/UI/Utils/API/API";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import PermissionGate from "Common/UI/Utils/PermissionGate";
import {
  PluralTemplate,
  Translator,
  translatableTerm,
  translationKey,
} from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";

/*
 * WHAT A TELEMETRY ISSUE FOUND, WHERE, AND THE RECORDS IT WAS IN.
 *
 * "Please tell me what kind data it is, where is it coming from. Show me
 * actual data like traces / logs" (issue #5594), and "show maybe actual
 * log lines where things are found and highlight sections" (issue #9549).
 * The findings behind a telemetry issue, by the rules its check counts
 * them with (isUnscrubbedTelemetryFinding): each data type and the place
 * it sits - an attribute, a log's body, a prompt - with how many sampled
 * values matched, when a scan last saw it, Scrub It, and the records it
 * was found in (FindingOccurrences): each log line, span, exception, AI
 * call or session with its time and service, the line itself with the data
 * marked and every sensitive value masked, opening in the logs explorer,
 * the trace view, the exception or the session replay. Folded, a finding
 * shows its masked samples instead. The first finding left to scrub shows
 * its records when the page opens. A finding a scrub rule already masks
 * stays on the list, marked, so a person sees what is left.
 *
 * Masked samples and the records they were seen in are evidence about
 * real records: only a reader who may read the masked samples is asked
 * for them (DataStoreFinding's restricted columns) - a Security Viewer
 * reads what was found and where, and is told why the rest is not shown.
 */

export const ISSUE_TELEMETRY_FINDINGS_TEST_ID: string =
  "data-security-issue-findings";

// The most findings of one store the card reads.
export const MAX_ISSUE_FINDINGS_READ: number = 100;

const WHERE_IT_IS: string = translationKey("In the {{signal}} of {{owner}}");
const VALUES_MATCHED: string = translationKey(
  "{{matches}} of {{sampled}} sampled values matched",
);
const MATCHES_ONLY: PluralTemplate = {
  one: "{{count}} sampled value matched",
  other: "{{count}} sampled values matched",
};
const CONFIRMED_BY_A_PERSON: string = translationKey("Confirmed by a person");
const LAST_SEEN: string = translationKey("Last seen {{time}}");
const MASKED_SAMPLES: string = translationKey("Masked samples");
const SHOW_RECORDS: string = translationKey("Show the records it was seen in");
const HIDE_RECORDS: string = translationKey("Hide the records");
const SCRUBBED: string = translationKey("Scrubbed");
export const SCRUBBED_TOOLTIP: string = translationKey(
  "A scrub rule hides this data at ingest, but the code still writes it: contained, not fixed. What was stored before keeps it until its retention ends.",
);
// A finding a verified code fix stopped (#10368).
export const FIXED_IN_CODE_TOOLTIP: string = translationKey(
  "A code fix stopped it: the service's new version no longer writes this data. What was stored before keeps it until its retention ends.",
);
const RESOLVES_WHEN_SCRUBBED: string = translationKey(
  "Scrubbing every finding here contains the issue at ingest. It counts as fixed once the code stops writing the data.",
);
const NO_SAMPLES_FOR_ROLE: string = translationKey(
  "Your role does not show masked samples, or the records they were seen in.",
);
export const NOTHING_LEFT: string = translationKey(
  "Nothing is left to scrub: every finding behind this issue is hidden at ingest, or no longer seen.",
);
const MORE_IN_STORE: string = translationKey(
  "See everything found in this store",
);

interface ScrubNotice {
  ruleName: string;
  signal: DataSecurityScrubSignal;
  // A Drop rule Drop This Metric made, rather than Scrub It's rule.
  isDrop?: boolean | undefined;
}

// The data type an IP Address rule hides (#10396).
const IP_ADDRESS_DATA_TYPE: string = "ip-address";

export interface ComponentProps {
  issue: DataSecurityIssue;
  store: DataStore | undefined;
  // The issue changed: its page reads it again.
  onChanged: () => void;
}

// What the card reads of each finding: the masked samples only for a reader who may.
export function getIssueFindingsSelect(
  canReadSamples: boolean,
): Select<DataStoreFinding> {
  return {
    _id: true,
    dataTypeId: true,
    dataTypeName: true,
    sensitivity: true,
    location: true,
    locationKind: true,
    confidence: true,
    matchCount: true,
    valueCount: true,
    isScrubbed: true,
    isSuppressed: true,
    isConfirmed: true,
    isAiSuggested: true,
    lastSeenAt: true,
    // Stopped by a verified code fix (#10368).
    fixedAt: true,
    ...(canReadSamples ? { maskedSamples: true } : {}),
  };
}

/*
 * The findings behind an issue of one of the telemetry checks: those that
 * count, at least Medium sure, of the check's data types (secrets for the
 * one, everything else for the other) - the ones no scrub rule masks yet
 * first, then those already scrubbed. The read is newest-matched first.
 */
export function getFindingsBehindIssue(
  checkId: string | undefined,
  findings: ReadonlyArray<DataStoreFinding>,
): Array<DataStoreFinding> {
  const behind: Array<DataStoreFinding> = findings.filter(
    (finding: DataStoreFinding): boolean => {
      return (
        Boolean(finding.dataTypeId) &&
        isFindingCounted(finding) &&
        finding.confidence !== DataConfidence.Low &&
        getTelemetryCheckIdOfDataType(finding.dataTypeId || "") === checkId
      );
    },
  );

  return [
    ...behind.filter(isUnscrubbedTelemetryFinding),
    ...behind.filter((finding: DataStoreFinding): boolean => {
      return !isUnscrubbedTelemetryFinding(finding);
    }),
  ];
}

// What a telemetry store's owner line and its records read of the store.
export interface TelemetryStoreOfFindings {
  kind?: string | null | undefined;
  name?: string | null | undefined;
  serviceId?: ObjectID | string | null | undefined;
  storeKey?: string | null | undefined;
}

/*
 * The service or RUM application a telemetry store's data is sent under:
 * its name is the first part of the store's ("checkout · Logs").
 */
export function getTelemetryStoreOwnerName(
  store: TelemetryStoreOfFindings | undefined,
): string {
  return (store?.name || "").split(" · ")[0] || "";
}

/*
 * "In the traces of checkout": the store's signal, named mid-sentence,
 * and its owner, opening the owner at that signal when it can be named.
 */
export const TelemetryStoreOwnerLine: FunctionComponent<{
  store: TelemetryStoreOfFindings | undefined;
}> = (props: { store: TelemetryStoreOfFindings | undefined }): ReactElement => {
  const translator: Translator = useTranslator();
  const signal: string = props.store?.kind || "";
  const ownerName: string = getTelemetryStoreOwnerName(props.store);
  const ownerRoute: Route | null = props.store
    ? getTelemetryStoreOwnerRoute(props.store)
    : null;

  if (!signal || !ownerName) {
    return <></>;
  }

  const whereItIs: string = translator.translateTemplate(WHERE_IT_IS, {
    signal: translatableTerm(signal, { inSentence: true }),
    owner: ownerName,
  });

  return (
    <div
      className="flex flex-wrap items-center gap-1.5 text-sm text-gray-600"
      data-testid="data-security-issue-findings-owner"
    >
      <Icon
        icon={getDataStoreKindInfo(signal)?.icon || IconProp.Logs}
        className="h-4 w-4 shrink-0 text-gray-400"
      />
      {ownerRoute ? (
        <AppLink
          className="font-medium text-indigo-600 hover:underline [overflow-wrap:anywhere]"
          to={ownerRoute}
        >
          {whereItIs}
        </AppLink>
      ) : (
        <span className="[overflow-wrap:anywhere]">{whereItIs}</span>
      )}
    </div>
  );
};

// A finding's masked samples, read defensively from its column.
export function getMaskedSamples(finding: DataStoreFinding): Array<string> {
  return Array.isArray(finding.maskedSamples)
    ? finding.maskedSamples.filter((sample: unknown): sample is string => {
        return typeof sample === "string" && sample.length > 0;
      })
    : [];
}

/*
 * Why Scrub It cannot hide a finding, where the button would be: no rule
 * of ingest reaches its place (TelemetryScrubIt).
 */
export const ScrubUnavailableNote: FunctionComponent<{
  scrubIt: ScrubItState;
}> = (props: { scrubIt: ScrubItState }): ReactElement => {
  const translator: Translator = useTranslator();

  if (!props.scrubIt.unavailableReason) {
    return <></>;
  }

  const sentence: string =
    SCRUB_UNAVAILABLE_SENTENCES[props.scrubIt.unavailableReason];

  // A div: the icon draws one, which a paragraph cannot hold.
  return (
    <div
      className="flex items-start gap-1.5 text-xs text-gray-600"
      data-testid="data-security-finding-scrub-unavailable"
    >
      <Icon
        icon={IconProp.Info}
        className="mt-px h-4 w-4 shrink-0 text-gray-400"
      />
      <span>{translator.translateText(sentence) || sentence}</span>
    </div>
  );
};

// A finding's masked samples, in a line of their own.
export const MaskedSamples: FunctionComponent<{
  samples: Array<string>;
}> = (props: { samples: Array<string> }): ReactElement => {
  const translator: Translator = useTranslator();

  return (
    <div data-testid="data-security-issue-finding-samples">
      <div className="text-xs font-medium uppercase tracking-wide text-gray-500">
        {translator.translateText(MASKED_SAMPLES)}
      </div>
      <div className="mt-1 flex flex-wrap gap-1.5">
        {props.samples.map((sample: string): ReactElement => {
          return (
            <code
              key={sample}
              className="rounded bg-gray-100 px-1.5 py-0.5 font-mono text-xs text-gray-800 [overflow-wrap:anywhere]"
              data-testid="data-security-issue-finding-sample"
            >
              {sample}
            </code>
          );
        })}
      </div>
    </div>
  );
};

/*
 * What a finding is and where it sits: its data type with its sensitivity
 * (and Scrubbed, once a rule hides it - Dropped, once a Drop rule keeps the
 * metrics named with it from being stored), its location and its kind, how
 * many sampled values matched and when a scan last saw it. An issue's
 * finding and In Your Telemetry's records panel draw it alike.
 */
export const FindingSummary: FunctionComponent<{
  finding: DataStoreFinding;
  namer: DataTypeNamer;
  // The kind of the store it is in: a metric's name is dropped, not scrubbed.
  storeKind?: string | null | undefined;
}> = (props: {
  finding: DataStoreFinding;
  namer: DataTypeNamer;
  storeKind?: string | null | undefined;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const finding: DataStoreFinding = props.finding;
  const matches: number = finding.matchCount || 0;
  const sampled: number = finding.valueCount || 0;
  const isDropped: boolean = isMetricNameFinding(
    props.storeKind,
    finding.location,
  );

  return (
    <div className="min-w-0 flex-1">
      <div className="flex flex-wrap items-center gap-2">
        <span
          className="text-sm font-semibold text-gray-900 [overflow-wrap:anywhere]"
          data-testid="data-security-issue-finding-type"
        >
          {props.namer(finding.dataTypeId || "", finding.dataTypeName)}
        </span>
        {finding.sensitivity ? (
          <SensitivityPill sensitivity={finding.sensitivity} />
        ) : (
          <></>
        )}
        {finding.fixedAt ? (
          <Pill
            text={RESOLUTION_LABELS[DataSecurityIssueResolution.FixedInCode]}
            color={Green500}
            tooltip={FIXED_IN_CODE_TOOLTIP}
          />
        ) : finding.isScrubbed ? (
          /*
           * Hidden or dropped at ingest is contained, not fixed (#10368):
           * amber, as the issue's resolution says it - the code still
           * writes the data.
           */
          <Pill
            text={isDropped ? DROPPED : SCRUBBED}
            color={Yellow500}
            tooltip={isDropped ? DROPPED_TOOLTIP : SCRUBBED_TOOLTIP}
          />
        ) : (
          <></>
        )}
      </div>
      <div className="mt-1.5 flex flex-wrap items-center gap-x-2 gap-y-1 text-sm text-gray-600">
        <code
          className="rounded bg-gray-100 px-1.5 py-0.5 font-mono text-xs text-gray-800 [overflow-wrap:anywhere] [box-decoration-break:clone]"
          data-testid="data-security-issue-finding-location"
        >
          {finding.location || ""}
        </code>
        {finding.locationKind ? (
          <span className="text-xs text-gray-500">
            {translator.translateText(finding.locationKind) ||
              finding.locationKind}
          </span>
        ) : (
          <></>
        )}
      </div>
      <div className="mt-1.5 flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-gray-500">
        <span>
          {matches > 0 && sampled > 0
            ? translator.translateTemplate(VALUES_MATCHED, {
                matches: translator.formatNumber(matches),
                sampled: translator.formatNumber(sampled),
              })
            : matches > 0
              ? translator.translatePlural(MATCHES_ONLY, matches)
              : translator.translateText(CONFIRMED_BY_A_PERSON)}
        </span>
        {finding.lastSeenAt ? (
          <span
            title={OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
              finding.lastSeenAt,
            )}
          >
            {translator.translateTemplate(LAST_SEEN, {
              time: OneUptimeDate.fromNow(finding.lastSeenAt),
            })}
          </span>
        ) : (
          <></>
        )}
      </div>
    </div>
  );
};

const FindingBlock: FunctionComponent<{
  finding: DataStoreFinding;
  namer: DataTypeNamer;
  canReadSamples: boolean;
  isOpen: boolean;
  onToggle: () => void;
  // Scrub It on this finding: the rule it takes, and whether the reader may.
  scrubIt: ScrubItState;
  isScrubbing: boolean;
  onScrub: () => void;
  // Drop This Metric on a finding in a metric's name, and whether the reader may.
  dropMetric: DropMetricState;
  onDropMetric: () => void;
  // The kind of the store the finding is in.
  storeKind?: string | null | undefined;
  // The service or RUM application the store's telemetry is sent under.
  ownerName: string;
  /*
   * The IP Address rule that hides this finding's addresses from Security
   * Events too, when one does (#10396): said under it, with Hash Instead.
   */
  addressRule?: ScrubRuleHidingAddresses | undefined;
  onAddressRuleSwitched?: (() => void) | undefined;
}> = (props: {
  finding: DataStoreFinding;
  namer: DataTypeNamer;
  canReadSamples: boolean;
  isOpen: boolean;
  onToggle: () => void;
  scrubIt: ScrubItState;
  isScrubbing: boolean;
  onScrub: () => void;
  dropMetric: DropMetricState;
  onDropMetric: () => void;
  storeKind?: string | null | undefined;
  ownerName: string;
  addressRule?: ScrubRuleHidingAddresses | undefined;
  onAddressRuleSwitched?: (() => void) | undefined;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const finding: DataStoreFinding = props.finding;
  const findingId: string = finding._id?.toString() || "";
  const samples: Array<string> = getMaskedSamples(finding);
  const showScrub: boolean = !finding.isScrubbed && props.scrubIt.isShown;
  const showDrop: boolean = !finding.isScrubbed && props.dropMetric.isShown;

  return (
    <li
      className={`rounded-md border p-4 ${
        finding.isScrubbed
          ? "border-gray-200 bg-gray-50"
          : "border-gray-200 bg-white"
      }`}
      data-testid="data-security-issue-finding"
    >
      <div className="flex flex-wrap items-start justify-between gap-3">
        <FindingSummary
          finding={finding}
          namer={props.namer}
          storeKind={props.storeKind}
        />
        {showScrub ? (
          <Button
            title={SCRUB_IT}
            icon={IconProp.EyeSlash}
            buttonStyle={ButtonStyleType.OUTLINE}
            isLoading={props.isScrubbing}
            disabled={!props.scrubIt.isAllowed || props.isScrubbing}
            tooltip={
              props.scrubIt.isAllowed ? undefined : props.scrubIt.disabledReason
            }
            dataTestId="data-security-issue-finding-scrub"
            onClick={props.onScrub}
          />
        ) : (
          <></>
        )}
        {/*
         * A metric's name: no rule scrubs it, but its metrics can be dropped
         * - which loses their data, so the dialog says what first.
         */}
        {showDrop ? (
          <Button
            title={DROP_METRIC}
            icon={IconProp.Trash}
            buttonStyle={ButtonStyleType.DANGER_OUTLINE}
            disabled={!props.dropMetric.isAllowed}
            tooltip={
              props.dropMetric.isAllowed
                ? undefined
                : props.dropMetric.disabledReason
            }
            dataTestId="data-security-issue-finding-drop-metric"
            onClick={props.onDropMetric}
          />
        ) : (
          <></>
        )}
      </div>

      {/*
       * Scrubbed by an IP Address rule that redacts or masks where Security
       * Events reads the addresses: it says so, with Hash Instead (#10396).
       */}
      {finding.isScrubbed && props.addressRule ? (
        <div className="mt-2">
          <HashInsteadNotice
            rule={props.addressRule}
            namesRule={true}
            onSwitched={() => {
              props.onAddressRuleSwitched?.();
            }}
            dataTestId="data-security-issue-finding-hash-instead"
          />
        </div>
      ) : (
        <></>
      )}

      {/*
       * No rule reaches this place - a metric's name, a session's own
       * details: why, and what to do, where the button would be.
       */}
      {!finding.isScrubbed && props.scrubIt.unavailableReason ? (
        <div className="mt-2">
          <ScrubUnavailableNote scrubIt={props.scrubIt} />
        </div>
      ) : (
        <></>
      )}

      {/*
       * The samples while the records are folded; open, the records show
       * the same masked values in their lines, and the samples only when
       * there is no record to show.
       */}
      {props.canReadSamples && samples.length > 0 && !props.isOpen ? (
        <div className="mt-3">
          <MaskedSamples samples={samples} />
        </div>
      ) : (
        <></>
      )}

      {props.canReadSamples && findingId ? (
        <div className="mt-3">
          <button
            type="button"
            className="inline-flex items-center gap-1 text-sm font-medium text-indigo-600 hover:underline"
            aria-expanded={props.isOpen}
            data-testid="data-security-issue-finding-records-toggle"
            onClick={props.onToggle}
          >
            <Icon
              icon={props.isOpen ? IconProp.ChevronDown : IconProp.ChevronRight}
              className="h-4 w-4"
            />
            <span>
              {translator.translateText(
                props.isOpen ? HIDE_RECORDS : SHOW_RECORDS,
              )}
            </span>
          </button>
          {props.isOpen ? (
            <div className="mt-2">
              <FindingOccurrences
                findingId={new ObjectID(findingId)}
                ownerName={props.ownerName}
                fallback={
                  samples.length > 0 ? (
                    <MaskedSamples samples={samples} />
                  ) : undefined
                }
              />
            </div>
          ) : (
            <></>
          )}
        </div>
      ) : (
        <></>
      )}
    </li>
  );
};

const IssueTelemetryFindings: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const namer: DataTypeNamer = useDataTypeNamer();
  const storeId: string =
    props.issue.dataStoreId?.toString() || props.store?._id?.toString() || "";
  const checkId: string = props.issue.checkId || "";
  const canReadSamples: boolean = PermissionGate.canReadColumn(
    new DataStoreFinding(),
    "maskedSamples",
  );
  // Who may make each kind of rule Scrub It makes.
  const scrubGates: ScrubItGates = getScrubItGates();

  const [findings, setFindings] = useState<Array<DataStoreFinding> | null>(
    null,
  );
  const [error, setError] = useState<string>("");
  const [readCount, setReadCount] = useState<number>(0);
  // Which findings show their records: the first one, until a person says otherwise.
  const [openIds, setOpenIds] = useState<Set<string> | null>(null);
  // The finding Scrub It's dialog is open on (ScrubItModal, #10433).
  const [scrubbing, setScrubbing] = useState<DataStoreFinding | null>(null);
  const [notice, setNotice] = useState<ScrubNotice | null>(null);
  // The finding in a metric's name whose metrics the reader is asked about dropping.
  const [dropping, setDropping] = useState<DataStoreFinding | null>(null);
  /*
   * The IP Address rules that keep Security Events from naming the
   * addresses they hide (#10396): read for a store of logs or traces only.
   */
  const addressRules: ScrubRulesHidingAddressesState =
    useScrubRulesHidingAddresses({
      isEnabled:
        props.store?.kind === DataStoreKind.TelemetryLogs ||
        props.store?.kind === DataStoreKind.TelemetryTraces,
    });
  const addressRuleOf: (
    finding: DataStoreFinding,
  ) => ScrubRuleHidingAddresses | undefined = (
    finding: DataStoreFinding,
  ): ScrubRuleHidingAddresses | undefined => {
    const target: ScrubTarget | null = getScrubTarget(
      props.store?.kind,
      (finding.location || "").trim(),
    );

    if (
      finding.dataTypeId !== IP_ADDRESS_DATA_TYPE ||
      !target ||
      (target.signal !== "log" && target.signal !== "trace")
    ) {
      return undefined;
    }

    return (
      findHidingRuleOfRecords(addressRules.rules, {
        signal: target.signal,
        serviceId: props.store?.serviceId?.toString() || null,
      }) || undefined
    );
  };

  useEffect(() => {
    let isCurrent: boolean = true;

    if (!storeId) {
      setFindings([]);
      return;
    }

    setError("");

    ModelAPI.getList<DataStoreFinding>({
      modelType: DataStoreFinding,
      query: {
        dataStoreId: new ObjectID(storeId),
        isSuppressed: false,
        lastSeenAt: new GreaterThanOrEqual<Date>(
          OneUptimeDate.addRemoveDays(
            OneUptimeDate.getCurrentDate(),
            -FINDING_FRESHNESS_IN_DAYS,
          ),
        ),
      },
      limit: MAX_ISSUE_FINDINGS_READ,
      skip: 0,
      select: getIssueFindingsSelect(canReadSamples),
      sort: { matchCount: SortOrder.Descending },
    })
      .then((result: ListResult<DataStoreFinding>) => {
        if (isCurrent) {
          setFindings(getFindingsBehindIssue(checkId, result.data));
        }
      })
      .catch((err: unknown) => {
        if (isCurrent) {
          setError(API.getFriendlyMessage(err));
        }
      });

    return () => {
      isCurrent = false;
    };
  }, [storeId, checkId, canReadSamples, readCount]);

  const firstUnscrubbedId: string =
    findings
      ?.find((finding: DataStoreFinding): boolean => {
        return !finding.isScrubbed;
      })
      ?._id?.toString() || "";
  const isOpen: (findingId: string) => boolean = (
    findingId: string,
  ): boolean => {
    return openIds ? openIds.has(findingId) : findingId === firstUnscrubbedId;
  };
  const toggle: (findingId: string) => void = (findingId: string): void => {
    const next: Set<string> = new Set(
      openIds || (firstUnscrubbedId ? [firstUnscrubbedId] : []),
    );

    if (next.has(findingId)) {
      next.delete(findingId);
    } else {
      next.add(findingId);
    }

    setOpenIds(next);
  };

  // Scrub It made, or found, the rule: said on the page, the findings read again.
  const onScrubbed: (result: DataSecurityScrubResult) => void = (
    result: DataSecurityScrubResult,
  ): void => {
    setNotice({ ruleName: result.scrubRuleName, signal: result.signal });
    setScrubbing(null);
    setReadCount((count: number): number => {
      return count + 1;
    });
    props.onChanged();
  };

  const ownerName: string = getTelemetryStoreOwnerName(props.store);
  const unscrubbed: number = (findings || []).filter(
    (finding: DataStoreFinding): boolean => {
      return !finding.isScrubbed;
    },
  ).length;

  let body: ReactElement;

  if (error) {
    body = (
      <ErrorMessage
        message={error}
        onRefreshClick={() => {
          setFindings(null);
          setReadCount((count: number): number => {
            return count + 1;
          });
        }}
      />
    );
  } else if (!findings) {
    body = <TableSkeleton rows={3} />;
  } else if (findings.length === 0) {
    body = (
      <p className="text-sm text-gray-600">
        {translator.translateText(NOTHING_LEFT)}
      </p>
    );
  } else {
    body = (
      <ul className="space-y-3">
        {findings.map((finding: DataStoreFinding): ReactElement => {
          const findingId: string = finding._id?.toString() || "";

          return (
            <FindingBlock
              key={findingId}
              finding={finding}
              namer={namer}
              canReadSamples={canReadSamples}
              isOpen={isOpen(findingId)}
              onToggle={() => {
                toggle(findingId);
              }}
              scrubIt={getScrubItState({
                kind: props.store?.kind,
                location: finding.location,
                gates: scrubGates,
              })}
              isScrubbing={false}
              onScrub={() => {
                setScrubbing(finding);
              }}
              dropMetric={getDropMetricState({
                kind: props.store?.kind,
                location: finding.location,
                gates: scrubGates,
              })}
              onDropMetric={() => {
                setDropping(finding);
              }}
              storeKind={props.store?.kind}
              ownerName={ownerName}
              addressRule={addressRuleOf(finding)}
              onAddressRuleSwitched={() => {
                addressRules.reload();
                setReadCount((count: number): number => {
                  return count + 1;
                });
              }}
            />
          );
        })}
      </ul>
    );
  }

  return (
    <Card
      title="Where It Was Found"
      description="Each kind of data the check found, where it sits, and the records it was found in."
    >
      <div className="space-y-4" data-testid={ISSUE_TELEMETRY_FINDINGS_TEST_ID}>
        {notice ? (
          <TelemetryRuleNotice
            template={
              notice.isDrop
                ? DROP_NOTICE
                : SCRUB_NOTICES[notice.signal] || SCRUB_NOTICES.log
            }
            ruleName={notice.ruleName}
            rulesRoute={getPrivacyRulesHubRoute(notice.signal)}
            dataTestId={
              notice.isDrop
                ? "data-security-issue-findings-drop-notice"
                : "data-security-issue-findings-scrub-notice"
            }
            onClose={() => {
              setNotice(null);
            }}
          />
        ) : (
          <></>
        )}

        <TelemetryStoreOwnerLine store={props.store} />

        {body}

        {findings && findings.length > 0 && !canReadSamples ? (
          <p className="text-xs text-gray-500">
            {translator.translateText(NO_SAMPLES_FOR_ROLE)}
          </p>
        ) : (
          <></>
        )}

        {findings && unscrubbed > 0 ? (
          <p className="text-xs text-gray-500">
            {translator.translateText(RESOLVES_WHEN_SCRUBBED)}
          </p>
        ) : (
          <></>
        )}

        {storeId ? (
          <AppLink
            className="inline-flex items-center gap-1 text-sm font-medium text-indigo-600 hover:underline"
            to={RouteUtil.populateRouteParams(
              RouteMap[PageMap.DATA_SECURITY_STORE_VIEW_INSIDE] as Route,
              { modelId: new ObjectID(storeId) },
            )}
          >
            <span>{translator.translateText(MORE_IN_STORE)}</span>
            <Icon icon={IconProp.ChevronRight} className="h-4 w-4" />
          </AppLink>
        ) : (
          <></>
        )}
      </div>

      {/*
       * What the rule does, whose records it changes and what reads the
       * data it would hide, before it is made (#10433).
       */}
      {scrubbing?._id ? (
        <ScrubItModal
          findingId={new ObjectID(scrubbing._id.toString())}
          onClose={() => {
            setScrubbing(null);
          }}
          onScrubbed={onScrubbed}
        />
      ) : (
        <></>
      )}

      {dropping?._id ? (
        <DropMetricModal
          findingId={new ObjectID(dropping._id.toString())}
          dataTypeName={namer(dropping.dataTypeId || "", dropping.dataTypeName)}
          serviceName={ownerName}
          onClose={() => {
            setDropping(null);
          }}
          onDropped={(result: DataSecurityDropMetricResult) => {
            setNotice({
              ruleName: result.ruleName,
              signal: "metric",
              isDrop: true,
            });
            setDropping(null);
            setReadCount((count: number): number => {
              return count + 1;
            });
            props.onChanged();
          }}
        />
      ) : (
        <></>
      )}
    </Card>
  );
};

export default IssueTelemetryFindings;
