import InlineSeparator from "Common/UI/Components/InlineSeparator/InlineSeparator";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import { UncheckedRows, UncheckedSummary } from "./UncheckedChecks";
import {
  FINDINGS_HISTORY_COPY,
  FindingsHistoryState,
  formatHistoryDuration,
  formatHistoryMoment,
  readFindingsHistory,
} from "./FindingsHistoryData";
import HealthVerdictBand, { HealthVerdictTone } from "./HealthVerdictBand";
import HistoryPeriodRow from "./HistoryPeriodRow";
import { ChangedShortlyBefore } from "./InstanceChangeWords";
import { InstallationHealthFindingsState } from "../../Utils/InstallationHealthFindings";
import { VisitorAddressesInFinding } from "./VisitorAddressesSummary";
import { AuditLogEntriesActions } from "../../Components/FailedJobs/FailedJobActions";
import InstallationHealthActionButton from "../../Components/HealthActions/InstallationHealthActionButton";
import {
  getAddressFindings,
  getOpenedAt,
  withBrowserFindings,
} from "./BrowserHealthFindings";
import { useLiveUpdatesCheck } from "./UseLiveUpdatesCheck";
import {
  HostChecksFindings,
  HostChecksGroups,
  splitHostChecksFindings,
} from "./HostChecksGroup";
import { EnterpriseHealthPagePlugin, getFindingLinkPath } from "./FindingLink";
import { isEnterprisePluginShown } from "../../Enterprise/EnterprisePluginPage";
import { getAdminDashboardPlugins } from "../../Enterprise/Plugins";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import InstallationHealthUtil, {
  INSTALLATION_HEALTH_ALL_RIGHT,
  InstallationHealthAnswer,
  InstallationHealthCheck,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
  InstallationHealthLink,
  InstallationHealthPlural,
  InstallationHealthUnchecked,
} from "Common/Types/InstallationHealth/InstallationHealth";
import {
  countInstallationHealthEarlierPeriods,
  getInstallationHealthClearedRecently,
  getInstallationHealthOpenPeriod,
  InstallationHealthHistoryAnswer,
  InstallationHealthHistoryPeriod,
  INSTALLATION_HEALTH_ALSO_SEEN_DAYS,
} from "Common/Types/InstallationHealth/InstallationHealthHistory";
import {
  getInstanceChangesShortlyBefore,
  InstanceChange,
} from "Common/Types/InstallationHealth/InstanceChanges";
import SelfHeartbeatHealthUtil, {
  InstallationHealthSelfHeartbeat,
} from "Common/Types/InstallationHealth/SelfHeartbeatHealth";
import { InstallationHealthHostChecksLine } from "Common/Types/InstallationHealth/HostChecks";
import { JSONObject } from "Common/Types/JSON";
import {
  composedValue,
  formatList,
  TemplateValues,
  translationKey,
} from "Common/Types/Translator";
import Button, { ButtonStyleType } from "Common/UI/Components/Button/Button";
import ErrorMessageText from "Common/UI/Components/ErrorMessage/ErrorMessageText";
import WhereToLookWords from "Common/UI/Components/ErrorMessage/WhereToLookWords";
import Icon, { SizeProp } from "Common/UI/Components/Icon/Icon";
import Link from "Common/UI/Components/Link/Link";
import DetailListSkeleton from "Common/UI/Components/Skeleton/DetailListSkeleton";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { getPageServerInstallKind } from "Common/UI/Utils/ServerInstallKind";
import { getInstallKindWords } from "Common/Types/InstallationHealth/InstallKindWords";
import { ServerInstallKind } from "Common/Types/ServerSetup/ServerSetupChecklist";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useId,
  useMemo,
  useState,
} from "react";

/*
 * WHAT NEEDS ATTENTION ON THIS SERVER, AT THE TOP OF ONEUPTIME HEALTH (#6826).
 *
 * The same findings `npm run doctor` prints and diagnose.sh prints on
 * Kubernetes (Common/Types/InstallationHealth): PostgreSQL, ClickHouse and
 * Valkey, the migrations, ClickHouse's disk, the queues, the version, and the
 * server setup checklist's open steps, worst first, each with its fix. This
 * card reads them with a GET of /admin/health/doctor, as a master admin; those
 * two ask with a POST and the cluster key. Every edition: the yes/no answers
 * and their fixes are not an upsell; the live charts and the deep pages below
 * keep their edition rules.
 *
 * The checklist's steps are said in its own words and fixed on its own page
 * (/admin/setup): this card does not become a second checklist.
 *
 * A finding's counts and times are written the reader's way here
 * (getReaderValues): "behind by 11 hours" in their language, "since" in
 * their zone and on their clock. The terminals read the server's English.
 *
 * The answer is the one the Workers checked in the last 5 minutes, and
 * Re-check asks for a live one (#12786). The Workers' record says since
 * when each finding has been there, how often it was there in the last 7
 * days, and what cleared in the last 24 hours, so a finding that came and
 * went overnight is still on the page in the morning.
 *
 * The verdict opens the card, in a band of its colour (#13559,
 * HealthVerdictBand): red while something needs fixing, amber while
 * something is to watch or a check could not run, green when all is
 * well, grey before the first answer or when none came. The doctor's
 * command is at the foot of the page (InstallationHealthDoctorLine).
 *
 * Beside the server's findings, the ones only this browser can make
 * (BrowserHealthFindings): where the page was opened, against HOST and
 * HTTP_PROTOCOL (#12777), and, on the Health page, whether live updates
 * reach this browser through the proxies in front of OneUptime (#12776,
 * UseLiveUpdatesCheck). They are said even when the server's answer could
 * not be read, which they often explain.
 */

export const INSTALLATION_HEALTH_API_ROUTE: string = "/admin/health/doctor";

export const INSTALLATION_HEALTH_COPY: {
  title: string;
  description: string;
  allRight: string;
  loadError: string;
  loadFailed: string;
  readTheGuide: string;
  recheck: string;
  tryAgain: string;
  checkedAt: string;
  needFixing: { one: string; other: string };
  toWatch: { one: string; other: string };
  worthKnowing: string;
} = {
  // The card's name, said by a screen reader: its band says the verdict (#13559).
  title: translationKey("What needs attention"),
  description: translationKey(
    "Checked every 5 minutes, worst first. On the server, npm run doctor also checks the containers, the address and the certificate.",
  ),
  allRight: INSTALLATION_HEALTH_ALL_RIGHT,
  // What a page that is not the doctor's answer (a proxy's, say) is said as.
  loadError: translationKey(
    "What needs attention could not be read. Reload the page to try again.",
  ),
  // What failed, first, when the server's own answer explains why.
  loadFailed: translationKey("What needs attention could not be read."),
  readTheGuide: translationKey("Read the guide"),
  recheck: translationKey("Re-check"),
  // Reads it again, when the answer could not be read.
  tryAgain: translationKey("Try again"),
  checkedAt: translationKey("Checked {{time}}"),
  /*
   * The verdict, the band's headline when something is listed (#12795,
   * #13559): "2 need fixing · 1 to watch".
   */
  needFixing: {
    one: "{{count}} needs fixing",
    other: "{{count}} need fixing",
  },
  toWatch: { one: "{{count}} to watch", other: "{{count}} to watch" },
  // What is worth knowing and needs no fixing, apart under the problems (#13560).
  worthKnowing: translationKey("Worth knowing"),
};

/*
 * The description on an install that has no npm run doctor (#12793): on
 * Kubernetes, OneUptime's check is diagnose.sh; on the standalone
 * quickstart, its own doctor service (#13059); a server that cannot tell
 * how it was installed names both. Docker Compose's is the description
 * above.
 */
export const INSTALLATION_HEALTH_DESCRIPTION_ON_INSTALL: Readonly<
  Record<
    | ServerInstallKind.Kubernetes
    | ServerInstallKind.DockerComposeQuickstart
    | ServerInstallKind.Unknown,
    string
  >
> = {
  [ServerInstallKind.Kubernetes]: translationKey(
    "Checked every 5 minutes, worst first. On Kubernetes, ./diagnose.sh also checks the pods, the address and the certificate.",
  ),
  [ServerInstallKind.DockerComposeQuickstart]: translationKey(
    "Checked every 5 minutes, worst first. On the server, docker compose -f compose.quickstart.yml run --rm doctor also checks the databases and the app.",
  ),
  [ServerInstallKind.Unknown]: translationKey(
    "Checked every 5 minutes, worst first. On the server, npm run doctor (Docker Compose) or ./diagnose.sh (Kubernetes) also checks the containers, the address and the certificate.",
  ),
};

// The description for the install the page's server says it is; undefined: Docker Compose's.
export const getInstallationHealthDescription: (
  installKind: ServerInstallKind | undefined,
) => string = (installKind: ServerInstallKind | undefined): string => {
  return installKind
    ? getInstallKindWords({
        installKind: installKind,
        both: INSTALLATION_HEALTH_DESCRIPTION_ON_INSTALL[
          ServerInstallKind.Unknown
        ],
        byInstallKind: {
          [ServerInstallKind.DockerCompose]:
            INSTALLATION_HEALTH_COPY.description,
          [ServerInstallKind.Kubernetes]:
            INSTALLATION_HEALTH_DESCRIPTION_ON_INSTALL[
              ServerInstallKind.Kubernetes
            ],
          [ServerInstallKind.DockerComposeQuickstart]:
            INSTALLATION_HEALTH_DESCRIPTION_ON_INSTALL[
              ServerInstallKind.DockerComposeQuickstart
            ],
        },
      })
    : INSTALLATION_HEALTH_COPY.description;
};

/*
 * How What needs attention is checked, and the command that checks the
 * server from its shell (#12793): a hint for a day the Admin Dashboard
 * will not open, so at the foot of the page, under everything that says
 * how this server is doing (#13559). The command is drawn as one, with a
 * copy button (#7539), in the reader's language around it.
 */
export const InstallationHealthDoctorLine: FunctionComponent =
  (): ReactElement => {
    const translator: Translator = useTranslator();

    return (
      <p
        className="break-words text-sm text-gray-500"
        data-testid="installation-health-description"
      >
        <WhereToLookWords
          text={translator.translateTemplate(
            getInstallationHealthDescription(getPageServerInstallKind()),
          )}
        />
      </p>
    );
  };

/*
 * The card's state: still loading, the answer, or a read that failed, with
 * what to say: the server's answer as API.getFriendlyMessage words it, so a
 * failure nobody explained gives its reference and, on a self-hosted
 * server, where to look (ErrorExplanation).
 */
export type InstallationHealthState =
  | { kind: "loading" }
  | { kind: "answer"; answer: InstallationHealthAnswer }
  | { kind: "failed"; message: string };

/*
 * The doctor's answer: the one the Workers checked in the last 5 minutes,
 * and with `live` a new one (Re-check), unless an answer is only seconds
 * old (#12786). `openedAt`, where this page was opened, lets the server say
 * an address mismatch with the fix for how it was installed (#12777).
 */
export const readInstallationHealth: (options?: {
  openedAt?: string | null | undefined;
  live?: boolean | undefined;
}) => Promise<InstallationHealthState> = async (options?: {
  openedAt?: string | null | undefined;
  live?: boolean | undefined;
}): Promise<InstallationHealthState> => {
  try {
    const url: URL = URL.fromString(APP_API_URL.toString()).addRoute(
      INSTALLATION_HEALTH_API_ROUTE,
    );

    if (options?.openedAt) {
      url.addQueryParam("openedAt", options.openedAt, true);
    }

    if (options?.live) {
      url.addQueryParam("live", "true");
    }

    const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
      await API.get<JSONObject>({
        url: url,
      });

    if (response instanceof HTTPErrorResponse) {
      return { kind: "failed", message: API.getFriendlyMessage(response) };
    }

    const answer: InstallationHealthAnswer | null =
      InstallationHealthUtil.parseAnswer(response.data);

    return answer
      ? { kind: "answer", answer: answer }
      : { kind: "failed", message: INSTALLATION_HEALTH_COPY.loadError };
  } catch (err) {
    return { kind: "failed", message: API.getFriendlyMessage(err) };
  }
};

// A step of the server setup checklist: fixed on its page.
export const isServerSetupFinding: (
  finding: InstallationHealthFinding,
) => boolean = (finding: InstallationHealthFinding): boolean => {
  return finding.id.startsWith("setup-");
};

/*
 * A finding's values as its reader reads them: a count in their language's
 * plural ("seit 11 Stunden", #11543), a time in their zone and on their
 * clock (#10304), and every other value as the server wrote it. A count is
 * worded with the translator its sentence is filled with, so a sentence
 * still in English says its count in English too.
 */
export const getReaderValues: (
  finding: InstallationHealthFinding,
) => TemplateValues = (finding: InstallationHealthFinding): TemplateValues => {
  const values: TemplateValues = { ...finding.values };

  for (const [key, plural] of Object.entries(finding.plurals || {})) {
    const count: InstallationHealthPlural = plural;

    values[key] = composedValue((sentence: Translator): string => {
      return sentence.translatePlural(
        { one: count.one, other: count.other },
        count.count,
      );
    });
  }

  for (const [key, time] of Object.entries(finding.times || {})) {
    values[key] = OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
      OneUptimeDate.fromString(time),
    );
  }

  return values;
};

/*
 * What the Workers' record says of a finding listed now (#12786): since
 * when it has been there, and how many other times it was there in the
 * last 7 days. And what changed on the server in the 2 hours before it
 * began (#12800): the version, the server settings, the migrations.
 */
export interface FindingRowHistory {
  openedAt: string;
  seconds: number;
  alsoSeenCount: number;
  changesBefore: Array<InstanceChange>;
}

export const getFindingRowHistory: (data: {
  history: InstallationHealthHistoryAnswer | null;
  findingKey: string;
  now: Date;
}) => FindingRowHistory | null = (data: {
  history: InstallationHealthHistoryAnswer | null;
  findingKey: string;
  now: Date;
}): FindingRowHistory | null => {
  if (!data.history) {
    return null;
  }

  const period: InstallationHealthHistoryPeriod | null =
    getInstallationHealthOpenPeriod({
      history: data.history,
      findingKey: data.findingKey,
    });

  if (!period) {
    return null;
  }

  return {
    openedAt: period.openedAt,
    // Seen now: it lasts until now, whatever the record's last check said.
    seconds: Math.max(
      0,
      Math.floor((data.now.getTime() - Date.parse(period.openedAt)) / 1000),
    ),
    alsoSeenCount: countInstallationHealthEarlierPeriods({
      history: data.history,
      findingKey: data.findingKey,
      now: data.now,
      days: INSTALLATION_HEALTH_ALSO_SEEN_DAYS,
    }),
    changesBefore: getInstanceChangesShortlyBefore({
      changes: data.history.changes,
      at: period.openedAt,
    }),
  };
};

/*
 * The words of a finding's fold (#13560). A finding reads as one sentence,
 * what is wrong; its fix and all else the row knows wait behind one
 * control. Worth knowing (Info) needs no fixing, so its fold says what to
 * do instead.
 */
export const FINDING_ROW_COPY: {
  howToFix: string;
  whatToDo: string;
} = {
  howToFix: translationKey("How to fix"),
  whatToDo: translationKey("What to do"),
};

export const FindingRow: FunctionComponent<{
  finding: InstallationHealthFinding;
  history?: FindingRowHistory | null | undefined;
  /*
   * Once what the finding offers is done - its audit log entries retried
   * or discarded (#12933), its fix run (#12802) - so the card checks again.
   */
  onActed?: (() => void) | undefined;
  /*
   * Its fold open from the start: on the page of the finding's own check
   * (Network & domains), where the fix is what the row is read for.
   */
  isFoldOpen?: boolean | undefined;
}> = (props: {
  finding: InstallationHealthFinding;
  history?: FindingRowHistory | null | undefined;
  onActed?: (() => void) | undefined;
  isFoldOpen?: boolean | undefined;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const finding: InstallationHealthFinding = props.finding;
  const isFix: boolean = finding.level === InstallationHealthLevel.Fix;
  // Worth knowing, nothing to fix (#12885): calm, as the all-right line is.
  const isInfo: boolean = finding.level === InstallationHealthLevel.Info;
  const title: string = translator.translateTemplate(finding.title);
  const values: TemplateValues = getReaderValues(finding);
  const fix: string | null = finding.fix
    ? translator.translateTemplate(finding.fix, values)
    : null;
  const [isFoldOpen, setIsFoldOpen] = useState<boolean>(
    props.isFoldOpen === true,
  );
  const titleId: string = useId();
  const foldId: string = useId();
  /*
   * The page its title links, never one that draws only an upsell for
   * it here (FindingLink, #12785).
   */
  const linkPath: string | null = isServerSetupFinding(finding)
    ? null
    : getFindingLinkPath({
        finding: finding,
        isPluginShown: (plugin: EnterpriseHealthPagePlugin): boolean => {
          return isEnterprisePluginShown({
            plugin: getAdminDashboardPlugins()[plugin],
          });
        },
      });
  // Since when it has been there: on the row's end on hover, and in the fold.
  const since: string | null = props.history
    ? translator.translateTemplate(FINDINGS_HISTORY_COPY.since, {
        time: formatHistoryMoment(props.history.openedAt),
        duration: formatHistoryDuration(props.history.seconds),
      })
    : null;

  const fixElement: ReactElement | null =
    fix && isServerSetupFinding(finding) ? (
      <Link
        to={RouteUtil.populateRouteParams(
          RouteMap[PageMap.SERVER_SETUP] as Route,
        )}
        className="text-indigo-600 hover:underline"
      >
        {fix}
      </Link>
    ) : finding.id === InstallationHealthFindingId.SharedVisitorAddresses ? (
      /*
       * Its addresses and what to set, as the card that steps aside while
       * it is listed said them (#12795); its own fix until they are read.
       */
      <VisitorAddressesInFinding>
        {fix ? <p className="text-gray-600">{fix}</p> : <></>}
      </VisitorAddressesInFinding>
    ) : fix ? (
      <p className="text-gray-600">{fix}</p>
    ) : null;
  const hasDetails: boolean = Boolean(
    finding.details && finding.details.length > 0,
  );
  const hasGuide: boolean = Boolean(
    finding.guidePath && !isServerSetupFinding(finding),
  );
  const hasLinks: boolean = Boolean(finding.links && finding.links.length > 0);
  const hasFold: boolean =
    hasDetails ||
    fixElement !== null ||
    hasGuide ||
    hasLinks ||
    Boolean(props.history);

  /*
   * What OneUptime does itself, where this server can: one step, so on
   * the row, outside the fold (#13560). The audit log's entries retried or
   * discarded on every edition (#12933): they are stored nowhere else. A
   * finding's own fix asks first, and the card checks again once it ran
   * (#12802).
   */
  const actions: Array<ReactElement> = [];

  if (finding.id === InstallationHealthFindingId.AuditLogEntriesNotStored) {
    actions.push(
      <AuditLogEntriesActions
        key="audit-log-entries"
        count={finding.plurals?.["entries"]?.count || 0}
        onDone={props.onActed}
      />,
    );
  }

  if (finding.action) {
    actions.push(
      <div key="action" data-testid="installation-health-finding-action">
        <InstallationHealthActionButton
          action={finding.action}
          onActed={props.onActed}
        />
      </div>,
    );
  }

  /*
   * The title, how long it has lasted at the line's end, then what is
   * wrong: run together, "Email Not set up yet: ..." read as one sentence,
   * in every language. A word too long for the line - a migration's name,
   * a disk's - breaks rather than run out of the card on a phone.
   */
  return (
    <li
      className="px-4 py-3"
      data-testid={`installation-health-${finding.id}`}
      data-level={finding.level}
    >
      <div className="flex items-start gap-3">
        <Icon
          icon={
            isFix
              ? IconProp.CircleClose
              : isInfo
                ? IconProp.InformationCircle
                : IconProp.ExclaimationCircle
          }
          size={SizeProp.Regular}
          className={`mt-0.5 h-5 w-5 flex-shrink-0 ${
            isFix ? "text-red-500" : isInfo ? "text-blue-500" : "text-amber-500"
          }`}
        />
        <div className="min-w-0 flex-1 break-words text-sm">
          <div className="flex flex-wrap items-baseline justify-between gap-x-3">
            <p
              id={titleId}
              className="min-w-0 font-semibold text-gray-900"
              data-testid="installation-health-finding-title"
            >
              {linkPath ? (
                <Link
                  to={new Route(linkPath)}
                  className="text-indigo-600 hover:underline"
                >
                  {title}
                </Link>
              ) : (
                title
              )}
            </p>
            {props.history ? (
              <span
                className="flex-none text-xs text-gray-500"
                title={since || undefined}
                data-testid="installation-health-finding-lasted"
              >
                {formatHistoryDuration(props.history.seconds)}
              </span>
            ) : (
              <></>
            )}
          </div>
          <p
            className="mt-0.5 text-gray-700"
            data-testid="installation-health-finding-words"
          >
            {translator.translateTemplate(finding.words, values)}
          </p>
          {actions.length > 0 || hasFold ? (
            <div className="mt-2 flex flex-wrap items-center gap-x-4 gap-y-2">
              {actions}
              {hasFold ? (
                /*
                 * One control, the same words both ways: its arrow and
                 * aria-expanded say which way it is. Described by the
                 * finding's title, for a reader that lists the buttons.
                 */
                <button
                  type="button"
                  aria-expanded={isFoldOpen}
                  aria-controls={foldId}
                  aria-describedby={titleId}
                  onClick={(): void => {
                    setIsFoldOpen(!isFoldOpen);
                  }}
                  className="inline-flex items-center gap-1 rounded text-sm font-medium text-indigo-600 hover:text-indigo-700 hover:underline focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
                  data-testid="installation-health-finding-fold-toggle"
                >
                  <Icon
                    icon={
                      isFoldOpen ? IconProp.ChevronUp : IconProp.ChevronDown
                    }
                    className="h-4 w-4 flex-none"
                  />
                  {translator.translateTemplate(
                    isInfo
                      ? FINDING_ROW_COPY.whatToDo
                      : FINDING_ROW_COPY.howToFix,
                  )}
                </button>
              ) : (
                <></>
              )}
            </div>
          ) : (
            <></>
          )}
          {hasFold ? (
            /*
             * Everything else the finding says, nothing left out (#13560):
             * still drawn while folded, so its words are the reader's too.
             * No display class here: it would show what `hidden` folds.
             */
            <div
              id={foldId}
              hidden={!isFoldOpen}
              className="mt-2 space-y-1 border-s-2 border-gray-100 ps-3"
              data-testid="installation-health-finding-fold"
            >
              {hasDetails ? (
                /*
                 * Release notes' own lines (#12885), as written: data, never
                 * translated, each its own item.
                 */
                <ul
                  className="list-disc space-y-0.5 pl-5 text-gray-700"
                  data-testid="installation-health-finding-details"
                >
                  {(finding.details || []).map(
                    (detail: string, index: number): ReactElement => {
                      return <li key={`${index}-${detail}`}>{detail}</li>;
                    },
                  )}
                </ul>
              ) : (
                <></>
              )}
              {fixElement || <></>}
              {hasGuide ? (
                <Link
                  to={new Route(finding.guidePath || "")}
                  openInNewTab={true}
                  className="block text-indigo-600 hover:underline"
                >
                  {translator.translateTemplate(
                    INSTALLATION_HEALTH_COPY.readTheGuide,
                  )}
                </Link>
              ) : (
                <></>
              )}
              {/*
               * Pages of its own, named as written: each setting's row in
               * Settings > Configuration a finding names (#12880).
               */}
              {hasLinks ? (
                <p
                  className="flex flex-wrap gap-x-3 gap-y-1"
                  data-testid="installation-health-finding-links"
                >
                  {(finding.links || []).map(
                    (
                      link: InstallationHealthLink,
                      index: number,
                    ): ReactElement => {
                      return (
                        <Link
                          key={`${index}-${link.adminPath}`}
                          to={new Route(link.adminPath)}
                          className="text-indigo-600 hover:underline"
                        >
                          {link.text}
                        </Link>
                      );
                    },
                  )}
                </p>
              ) : (
                <></>
              )}
              {props.history ? (
                <p
                  className="text-xs text-gray-500"
                  data-testid="installation-health-finding-since"
                >
                  {since}
                  {props.history.alsoSeenCount > 0 ? (
                    <span data-testid="installation-health-finding-also-seen">
                      <InlineSeparator />
                      {translator.translatePlural(
                        FINDINGS_HISTORY_COPY.alsoSeen,
                        props.history.alsoSeenCount,
                      )}
                    </span>
                  ) : (
                    <></>
                  )}
                </p>
              ) : (
                <></>
              )}
              {props.history ? (
                <ChangedShortlyBefore changes={props.history.changesBefore} />
              ) : (
                <></>
              )}
            </div>
          ) : (
            <></>
          )}
        </div>
      </div>
    </li>
  );
};

/*
 * The heartbeat someone outside watches (#12784), under what needs
 * attention: when the last was sent, to which host, and the HTTP status it
 * answered with - never the URL, which holds the monitor's key. Only on a
 * server that sends one. A heartbeat the URL did not take is a finding too.
 */
export const SelfHeartbeatLine: FunctionComponent<{
  heartbeat: InstallationHealthSelfHeartbeat;
}> = (props: { heartbeat: InstallationHealthSelfHeartbeat }): ReactElement => {
  const translator: Translator = useTranslator();
  const line: {
    words: string;
    values: Record<string, string>;
    time: string | null;
  } = SelfHeartbeatHealthUtil.getLine(props.heartbeat);
  const values: TemplateValues = { ...line.values };

  if (line.time) {
    values["time"] = OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
      OneUptimeDate.fromString(line.time),
    );
  }

  return (
    <p
      className="mt-3 break-words text-xs text-gray-500"
      data-testid="installation-health-heartbeat"
    >
      {translator.translateTemplate(line.words, values)}
    </p>
  );
};

/*
 * Findings, worst first, one row each, with what the Workers' record says
 * of each (#12786) when it was read. Then `after`: the checks that could
 * not run (#12759), in the same list.
 */
export const FindingList: FunctionComponent<{
  findings: Array<InstallationHealthFinding>;
  history?: InstallationHealthHistoryAnswer | null | undefined;
  now?: Date | undefined;
  after?: ReactElement | undefined;
  // Once what a finding offers is done (FindingRow's onActed).
  onActed?: (() => void) | undefined;
  /*
   * Drawn calmer: what is only worth knowing, under what needs attention
   * (#13560).
   */
  isCalm?: boolean | undefined;
}> = (props: {
  findings: Array<InstallationHealthFinding>;
  history?: InstallationHealthHistoryAnswer | null | undefined;
  now?: Date | undefined;
  after?: ReactElement | undefined;
  onActed?: (() => void) | undefined;
  isCalm?: boolean | undefined;
}): ReactElement => {
  const now: Date = props.now || OneUptimeDate.getCurrentDate();

  return (
    <ul
      className={`divide-y divide-gray-100 rounded-md border ${
        props.isCalm ? "border-gray-100 bg-gray-50" : "border-gray-200"
      }`}
    >
      {props.findings.map(
        (finding: InstallationHealthFinding): ReactElement => {
          return (
            <FindingRow
              key={finding.id}
              finding={finding}
              history={getFindingRowHistory({
                history: props.history || null,
                findingKey: finding.id,
                now: now,
              })}
              onActed={props.onActed}
            />
          );
        },
      )}
      {props.after}
    </ul>
  );
};

/*
 * What is only worth knowing (Info, #12885), apart from what needs
 * attention and calmer, under its own heading (#13560).
 */
const WorthKnowingList: FunctionComponent<{
  findings: Array<InstallationHealthFinding>;
  history?: InstallationHealthHistoryAnswer | null | undefined;
  now?: Date | undefined;
}> = (props: {
  findings: Array<InstallationHealthFinding>;
  history?: InstallationHealthHistoryAnswer | null | undefined;
  now?: Date | undefined;
}): ReactElement => {
  const translator: Translator = useTranslator();

  return (
    <div
      className="mt-4 first:mt-0"
      data-testid="installation-health-worth-knowing"
    >
      <h3 className="mb-2 text-sm font-medium text-gray-500">
        {translator.translateTemplate(INSTALLATION_HEALTH_COPY.worthKnowing)}
      </h3>
      <FindingList
        findings={props.findings}
        history={props.history}
        now={props.now}
        isCalm={true}
      />
    </div>
  );
};

export interface InstallationHealthSummaryProps {
  /*
   * Test live updates from this browser too (#12776): a connection held
   * open for about a minute, which the Health page's card opens.
   */
  checkLiveUpdates?: boolean | undefined;
  /*
   * What it found, for the cards under it on the landing page (#12795):
   * told on every answer, and when a read fails.
   */
  onFindings?: ((state: InstallationHealthFindingsState) => void) | undefined;
}

const InstallationHealthSummary: FunctionComponent<
  InstallationHealthSummaryProps
> = (props: InstallationHealthSummaryProps): ReactElement => {
  const translator: Translator = useTranslator();
  const [state, setState] = useState<InstallationHealthState>({
    kind: "loading",
  });
  const [isRechecking, setIsRechecking] = useState<boolean>(false);
  // Bumped by Re-check or Try again: the card checks again, live, in place.
  const [attempt, setAttempt] = useState<number>(0);
  // What cleared in the last 24 hours: one line, which opens its list (#13560).
  const [isClearedOpen, setIsClearedOpen] = useState<boolean>(false);
  const clearedListId: string = useId();
  /*
   * The Workers' record of the last 7 days (#12786): read once, as Re-check
   * records nothing. A record that cannot be read leaves the card as it was.
   */
  const [history, setHistory] = useState<FindingsHistoryState>({
    kind: "loading",
  });

  useEffect(() => {
    let isCurrent: boolean = true;

    readInstallationHealth({ openedAt: getOpenedAt(), live: attempt > 0 })
      .then((next: InstallationHealthState): void => {
        if (isCurrent) {
          setState(next);
          setIsRechecking(false);
        }
      })
      .catch((err: unknown): void => {
        if (isCurrent) {
          setState({ kind: "failed", message: API.getFriendlyMessage(err) });
          setIsRechecking(false);
        }
      });

    return (): void => {
      isCurrent = false;
    };
  }, [attempt]);

  useEffect(() => {
    let isCurrent: boolean = true;

    // Today and the 7 days before it: a whole 7 times 24 hours back.
    readFindingsHistory(INSTALLATION_HEALTH_ALSO_SEEN_DAYS + 1)
      .then((next: FindingsHistoryState): void => {
        if (isCurrent) {
          setHistory(next);
        }
      })
      .catch((err: unknown): void => {
        if (isCurrent) {
          setHistory({ kind: "failed", message: API.getFriendlyMessage(err) });
        }
      });

    return (): void => {
      isCurrent = false;
    };
  }, []);

  // Tested again at each Re-check, as the server's findings are read again.
  const liveUpdatesFindings: Array<InstallationHealthFinding> =
    useLiveUpdatesCheck(attempt, props.checkLiveUpdates === true);

  // The server's findings and this browser's own, worst first.
  const findings: Array<InstallationHealthFinding> =
    useMemo((): Array<InstallationHealthFinding> => {
      return withBrowserFindings(
        state.kind === "answer" ? state.answer.findings : [],
        [...getAddressFindings(), ...liveUpdatesFindings],
      );
    }, [state, liveUpdatesFindings]);

  /*
   * The scheduled doctor's findings under their own headings, Seen from
   * the host and Seen from the cluster, with when each last reported
   * (#12820, HostChecksGroup). The verdict counts them still.
   */
  const hostChecksLines: Array<InstallationHealthHostChecksLine> =
    state.kind === "answer" ? state.answer.hostChecks || [] : [];
  const listed: HostChecksFindings = splitHostChecksFindings({
    findings: findings,
    lines: hostChecksLines,
  });
  /*
   * The card's own findings apart (#13560): what needs attention, worst
   * first, then what is only worth knowing, calmer, under its own heading.
   */
  const ownProblems: Array<InstallationHealthFinding> = listed.own.filter(
    (finding: InstallationHealthFinding): boolean => {
      return InstallationHealthUtil.needsAttention(finding);
    },
  );
  const ownWorthKnowing: Array<InstallationHealthFinding> = listed.own.filter(
    (finding: InstallationHealthFinding): boolean => {
      return !InstallationHealthUtil.needsAttention(finding);
    },
  );

  const onFindings:
    | ((state: InstallationHealthFindingsState) => void)
    | undefined = props.onFindings;

  useEffect(() => {
    if (!onFindings) {
      return;
    }

    /*
     * What the card lists, this browser's findings too, and the checks that
     * could not run, for the tiles' Not checked (#13561). A Re-check keeps
     * the answer it replaces until the new one comes, and says which check
     * answered, for what reads again with each.
     */
    if (state.kind === "answer") {
      onFindings({
        kind: "answer",
        findings: findings,
        unchecked: (state.answer.unchecked || []).map(
          (unchecked: InstallationHealthUnchecked): InstallationHealthCheck => {
            return unchecked.check;
          },
        ),
        isWithoutValkey: state.answer.isWithoutValkey,
        check: attempt,
      });
    } else if (state.kind === "failed") {
      onFindings({ kind: "failed", check: attempt });
    }
    // Not on `attempt`: a Re-check is told when its own answer comes.
  }, [state, findings, onFindings]);

  const handleRecheck: () => void = (): void => {
    setIsRechecking(true);
    setAttempt((count: number): number => {
      return count + 1;
    });
  };

  const fixCount: number = findings.filter(
    (finding: InstallationHealthFinding): boolean => {
      return finding.level === InstallationHealthLevel.Fix;
    },
  ).length;
  const warnCount: number = findings.filter(
    (finding: InstallationHealthFinding): boolean => {
      return finding.level === InstallationHealthLevel.Warn;
    },
  ).length;
  const now: Date = OneUptimeDate.getCurrentDate();
  const record: InstallationHealthHistoryAnswer | null =
    history.kind === "answer" ? history.history : null;
  // What was there in the last 24 hours and is not now: newest end first.
  const clearedRecently: Array<InstallationHealthHistoryPeriod> =
    record && state.kind === "answer"
      ? getInstallationHealthClearedRecently({
          history: record,
          listedKeys: findings.map(
            (finding: InstallationHealthFinding): string => {
              return finding.id;
            },
          ),
          now: now,
        })
      : [];
  // The Workers stopped recording: say since when, never an old all-clear.
  const notRecordedSince: string | null =
    record && !record.isRecording && record.lastCheckAt
      ? record.lastCheckAt
      : null;
  /*
   * Since when something has needed attention: the first of the listed
   * findings the record saw open (#12786), for the verdict (#12795).
   */
  const firstOpenedAt: string | null =
    state.kind === "answer" && record
      ? findings.reduce(
          (
            first: string | null,
            finding: InstallationHealthFinding,
          ): string | null => {
            const openedAt: string | undefined = getFindingRowHistory({
              history: record,
              findingKey: finding.id,
              now: now,
            })?.openedAt;

            return openedAt &&
              (!first || Date.parse(openedAt) < Date.parse(first))
              ? openedAt
              : first;
          },
          null,
        )
      : null;
  /*
   * Info (#12885) is worth knowing, and nothing to do: listed under the
   * all-right line, never counted, and never a reason not to say it. A check
   * that could not run is (#12759).
   */
  const infoFindings: Array<InstallationHealthFinding> = findings.filter(
    (finding: InstallationHealthFinding): boolean => {
      return !InstallationHealthUtil.needsAttention(finding);
    },
  );
  const isAllRight: boolean =
    findings.length === infoFindings.length &&
    state.kind === "answer" &&
    (state.answer.unchecked || []).length === 0;
  const checkedAtText: string | null =
    state.kind === "answer" &&
    state.answer.checkedAt &&
    !Number.isNaN(Date.parse(state.answer.checkedAt))
      ? OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
          OneUptimeDate.fromString(state.answer.checkedAt),
        )
      : null;

  // The verdict's colour: red for what is broken only (#13559).
  const tone: HealthVerdictTone =
    state.kind !== "answer"
      ? HealthVerdictTone.Unknown
      : fixCount > 0
        ? HealthVerdictTone.NeedsFixing
        : isAllRight
          ? HealthVerdictTone.AllRight
          : HealthVerdictTone.ToWatch;

  const recheckButton: ReactElement = (
    <Button
      title={INSTALLATION_HEALTH_COPY.recheck}
      icon={IconProp.Refresh}
      buttonStyle={ButtonStyleType.OUTLINE}
      isLoading={isRechecking}
      disabled={state.kind === "loading" || isRechecking}
      onClick={handleRecheck}
      dataTestId="installation-health-recheck"
    />
  );

  // When the answer was checked, then Re-check: at the verdict's end.
  const checkedAndRecheck: ReactElement = (
    <>
      {checkedAtText ? (
        <span data-testid="installation-health-checked-at">
          {translator.translateTemplate(INSTALLATION_HEALTH_COPY.checkedAt, {
            time: checkedAtText,
          })}
        </span>
      ) : (
        <></>
      )}
      {recheckButton}
    </>
  );

  const getVerdictBand: () => ReactElement = (): ReactElement => {
    if (state.kind === "loading") {
      /*
       * The verdict's shape, and Re-check, which waits for the first answer:
       * the same button as once it came.
       */
      return (
        <HealthVerdictBand
          tone={HealthVerdictTone.Unknown}
          aside={checkedAndRecheck}
        />
      );
    }

    if (state.kind === "failed") {
      /*
       * What failed, then the server's own answer: why and what to do, and
       * for a failure nobody explained, its reference and where to look.
       * Try again reads it again. A page that was no answer at all (a
       * proxy's) is said by the headline alone. Below the band, what this
       * browser found itself, which is often why.
       */
      return (
        <HealthVerdictBand
          tone={HealthVerdictTone.Unknown}
          headline={
            <span data-testid="installation-health-load-failed">
              {translator.translateTemplate(
                INSTALLATION_HEALTH_COPY.loadFailed,
              )}
            </span>
          }
        >
          {state.message === INSTALLATION_HEALTH_COPY.loadError ? (
            <></>
          ) : (
            <ErrorMessageText message={state.message} hideWhatFailed={true} />
          )}
          <div className="mt-3">
            <Button
              title={INSTALLATION_HEALTH_COPY.tryAgain}
              icon={IconProp.Refresh}
              buttonStyle={ButtonStyleType.OUTLINE}
              onClick={handleRecheck}
              dataTestId="refresh-button"
            />
          </div>
        </HealthVerdictBand>
      );
    }

    if (isAllRight) {
      return (
        <HealthVerdictBand
          tone={HealthVerdictTone.AllRight}
          headline={
            <span data-testid="installation-health-all-right">
              {translator.translateTemplate(INSTALLATION_HEALTH_COPY.allRight)}
            </span>
          }
          aside={checkedAndRecheck}
        />
      );
    }

    /*
     * The verdict (#12795): how many need fixing and how many to watch, and
     * under it since when something has. Nothing found while some checks
     * could not run says so instead (#12759).
     */
    return (
      <HealthVerdictBand
        tone={tone}
        dataTestId="installation-health-verdict"
        dataLevel={
          fixCount > 0
            ? InstallationHealthLevel.Fix
            : InstallationHealthLevel.Warn
        }
        headline={
          fixCount + warnCount === 0 ? (
            <UncheckedSummary answer={state.answer} />
          ) : (
            /*
             * Each count wraps as one piece on a phone, never "3 to" then
             * "watch". The spaces either side of the mark are read, so a
             * screen reader says the counts apart; the mark is not.
             */
            <>
              {fixCount > 0 ? (
                <span
                  className="inline-block text-red-700"
                  data-testid="installation-health-fix-count"
                >
                  {translator.translatePlural(
                    INSTALLATION_HEALTH_COPY.needFixing,
                    fixCount,
                  )}
                </span>
              ) : (
                <></>
              )}
              {fixCount > 0 && warnCount > 0 ? (
                <>
                  {" "}
                  <span
                    aria-hidden="true"
                    className="font-normal text-gray-400"
                  >
                    <InlineSeparator markOnly={true} />
                  </span>{" "}
                </>
              ) : (
                <></>
              )}
              {warnCount > 0 ? (
                <span
                  className="inline-block text-amber-700"
                  data-testid="installation-health-warn-count"
                >
                  {translator.translatePlural(
                    INSTALLATION_HEALTH_COPY.toWatch,
                    warnCount,
                  )}
                </span>
              ) : (
                <></>
              )}
            </>
          )
        }
        aside={checkedAndRecheck}
      >
        {firstOpenedAt ? (
          <span data-testid="installation-health-verdict-since">
            {translator.translateTemplate(FINDINGS_HISTORY_COPY.since, {
              time: formatHistoryMoment(firstOpenedAt),
              duration: formatHistoryDuration(
                Math.max(
                  0,
                  Math.floor(
                    (now.getTime() - Date.parse(firstOpenedAt)) / 1000,
                  ),
                ),
              ),
            })}
          </span>
        ) : null}
      </HealthVerdictBand>
    );
  };

  /*
   * What is under the verdict: the findings, worst first, then what the
   * scheduled doctor found, what cleared in the last 24 hours and the way
   * to the last 30 days. A failed read with nothing this browser found has
   * nothing under it.
   */
  const hasBody: boolean = state.kind !== "failed" || findings.length > 0;

  return (
    <section
      className="mb-5 overflow-hidden rounded-xl border border-gray-200 bg-white shadow-sm"
      aria-label={translator.translateTemplate(INSTALLATION_HEALTH_COPY.title)}
      aria-busy={state.kind === "loading" || isRechecking}
      data-testid="installation-health"
    >
      {getVerdictBand()}
      {hasBody ? (
        <div className="px-5 py-5 md:px-6">
          {state.kind === "loading" ? (
            <div data-testid="installation-health-skeleton">
              <DetailListSkeleton fields={3} columns={1} />
            </div>
          ) : state.kind === "failed" ? (
            <FindingList findings={findings} onActed={handleRecheck} />
          ) : isAllRight ? (
            infoFindings.length > 0 ? (
              <WorthKnowingList findings={infoFindings} />
            ) : (
              <></>
            )
          ) : (
            /* What only the scheduled doctor found is listed under its views, below. */
            <>
              {ownProblems.length > 0 ||
              (state.answer.unchecked || []).length > 0 ? (
                <FindingList
                  findings={ownProblems}
                  history={record}
                  now={now}
                  after={<UncheckedRows answer={state.answer} />}
                  onActed={handleRecheck}
                />
              ) : (
                <></>
              )}
              {ownWorthKnowing.length > 0 ? (
                <WorthKnowingList
                  findings={ownWorthKnowing}
                  history={record}
                  now={now}
                />
              ) : (
                <></>
              )}
            </>
          )}
          {state.kind === "answer" && state.answer.selfHeartbeat ? (
            <SelfHeartbeatLine heartbeat={state.answer.selfHeartbeat} />
          ) : (
            <></>
          )}
          <HostChecksGroups
            lines={hostChecksLines}
            bySource={listed.bySource}
            renderFindings={(
              viewFindings: Array<InstallationHealthFinding>,
            ): ReactElement => {
              return (
                <FindingList
                  findings={viewFindings}
                  history={record}
                  now={now}
                  onActed={handleRecheck}
                />
              );
            }}
          />
          {clearedRecently.length > 0 ? (
            <div
              className="mt-4 border-t border-gray-100 pt-4"
              data-testid="installation-health-cleared"
            >
              {/*
               * One line, which names what cleared and opens their list: its
               * arrow and aria-expanded say which way it is (#13560).
               */}
              <h3 className="text-sm font-semibold text-gray-900">
                <button
                  type="button"
                  aria-expanded={isClearedOpen}
                  aria-controls={clearedListId}
                  onClick={(): void => {
                    setIsClearedOpen(!isClearedOpen);
                  }}
                  className="inline-flex items-start gap-1 rounded text-start hover:text-gray-700 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
                  data-testid="installation-health-cleared-toggle"
                >
                  <Icon
                    icon={
                      isClearedOpen ? IconProp.ChevronUp : IconProp.ChevronDown
                    }
                    className="mt-0.5 h-4 w-4 flex-none text-gray-500"
                  />
                  <span>
                    {translator.translateTemplate(
                      FINDINGS_HISTORY_COPY.clearedRecently,
                    )}
                    <span
                      className="font-normal text-gray-500"
                      data-testid="installation-health-cleared-names"
                    >
                      <InlineSeparator />
                      {formatList(
                        clearedRecently.map(
                          (period: InstallationHealthHistoryPeriod): string => {
                            return translator.translateTemplate(
                              period.worstFinding.title,
                            );
                          },
                        ),
                        translator,
                      )}
                    </span>
                  </span>
                </button>
              </h3>
              {/* No display class here: it would show what `hidden` folds. */}
              <ul
                id={clearedListId}
                hidden={!isClearedOpen}
                className="mt-2 divide-y divide-gray-100 rounded-md border border-gray-200"
              >
                {clearedRecently.map(
                  (period: InstallationHealthHistoryPeriod): ReactElement => {
                    return (
                      <HistoryPeriodRow
                        key={`${period.findingKey}-${period.openedAt}`}
                        period={period}
                        now={now}
                        words={translator.translateTemplate(
                          period.worstFinding.words,
                          getReaderValues(period.worstFinding),
                        )}
                        dataTestId="installation-health-cleared-period"
                      >
                        <ChangedShortlyBefore
                          changes={
                            record
                              ? getInstanceChangesShortlyBefore({
                                  changes: record.changes,
                                  at: period.openedAt,
                                })
                              : []
                          }
                        />
                      </HistoryPeriodRow>
                    );
                  },
                )}
              </ul>
            </div>
          ) : (
            <></>
          )}
          {state.kind === "answer" ? (
            <div className="mt-4 flex flex-wrap items-center justify-between gap-2">
              {notRecordedSince ? (
                <p
                  className="text-xs text-amber-700"
                  data-testid="installation-health-not-recorded"
                >
                  {translator.translateTemplate(
                    FINDINGS_HISTORY_COPY.notRecordedSince,
                    { time: formatHistoryMoment(notRecordedSince) },
                  )}
                </p>
              ) : (
                <span />
              )}
              <Link
                to={RouteUtil.populateRouteParams(
                  RouteMap[PageMap.HEALTH_HISTORY] as Route,
                )}
                className="text-sm text-indigo-600 hover:underline"
                dataTestId="installation-health-see-history"
              >
                {translator.translateTemplate(FINDINGS_HISTORY_COPY.seeHistory)}
              </Link>
            </div>
          ) : (
            <></>
          )}
        </div>
      ) : (
        <></>
      )}
    </section>
  );
};

export default InstallationHealthSummary;
