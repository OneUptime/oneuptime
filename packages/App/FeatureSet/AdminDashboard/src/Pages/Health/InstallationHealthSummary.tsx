import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import {
  getAddressFindings,
  getOpenedAt,
  withBrowserFindings,
} from "./BrowserHealthFindings";
import { useLiveUpdatesCheck } from "./UseLiveUpdatesCheck";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import InstallationHealthUtil, {
  INSTALLATION_HEALTH_ALL_RIGHT,
  InstallationHealthAnswer,
  InstallationHealthFinding,
  InstallationHealthLevel,
  InstallationHealthPlural,
} from "Common/Types/InstallationHealth/InstallationHealth";
import SelfHeartbeatHealthUtil, {
  InstallationHealthSelfHeartbeat,
} from "Common/Types/InstallationHealth/SelfHeartbeatHealth";
import { JSONObject } from "Common/Types/JSON";
import {
  composedValue,
  TemplateValues,
  translationKey,
} from "Common/Types/Translator";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import WhereToLookWords from "Common/UI/Components/ErrorMessage/WhereToLookWords";
import Icon, { SizeProp } from "Common/UI/Components/Icon/Icon";
import Link from "Common/UI/Components/Link/Link";
import Pill, { PillSize } from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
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
  checkedAt: string;
  fixCount: { one: string; other: string };
  warnCount: { one: string; other: string };
} = {
  title: translationKey("What needs attention"),
  description: translationKey(
    "Checked just now, worst first. On the server, npm run doctor also checks the containers, the address and the certificate.",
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
  checkedAt: translationKey("Checked {{time}}"),
  fixCount: { one: "{{count}} fix", other: "{{count}} fixes" },
  warnCount: { one: "{{count}} warning", other: "{{count}} warnings" },
};

/*
 * The description on an install that has no npm run doctor (#12793): on
 * Kubernetes, OneUptime's check is diagnose.sh; a server that cannot tell
 * how it was installed names both. Docker Compose's is the description
 * above.
 */
export const INSTALLATION_HEALTH_DESCRIPTION_ON_INSTALL: Readonly<
  Record<ServerInstallKind.Kubernetes | ServerInstallKind.Unknown, string>
> = {
  [ServerInstallKind.Kubernetes]: translationKey(
    "Checked just now, worst first. On Kubernetes, ./diagnose.sh also checks the pods, the address and the certificate.",
  ),
  [ServerInstallKind.Unknown]: translationKey(
    "Checked just now, worst first. On the server, npm run doctor (Docker Compose) or ./diagnose.sh (Kubernetes) also checks the containers, the address and the certificate.",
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
        },
      })
    : INSTALLATION_HEALTH_COPY.description;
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
 * The doctor's answer. `openedAt`, where this page was opened, lets the
 * server say an address mismatch with the fix for how it was installed.
 */
export const readInstallationHealth: (
  openedAt?: string | null,
) => Promise<InstallationHealthState> = async (
  openedAt: string | null = null,
): Promise<InstallationHealthState> => {
  try {
    const url: URL = URL.fromString(APP_API_URL.toString()).addRoute(
      INSTALLATION_HEALTH_API_ROUTE,
    );

    if (openedAt) {
      url.addQueryParam("openedAt", openedAt, true);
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

export const FindingRow: FunctionComponent<{
  finding: InstallationHealthFinding;
}> = (props: { finding: InstallationHealthFinding }): ReactElement => {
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

  /*
   * The title on a line of its own, then what is wrong, then the fix: run
   * together, "Email Not set up yet: ..." read as one sentence, in every
   * language. A word too long for the line - a migration's name, a disk's -
   * breaks rather than run out of the card on a phone.
   */
  return (
    <li
      className="flex items-start gap-3 px-4 py-3"
      data-testid={`installation-health-${finding.id}`}
      data-level={finding.level}
    >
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
      <div className="min-w-0 flex-1 space-y-1 break-words text-sm">
        <p
          className="font-semibold text-gray-900"
          data-testid="installation-health-finding-title"
        >
          {finding.adminPath && !isServerSetupFinding(finding) ? (
            <Link
              to={new Route(finding.adminPath)}
              className="text-indigo-600 hover:underline"
            >
              {title}
            </Link>
          ) : (
            title
          )}
        </p>
        <p
          className="text-gray-700"
          data-testid="installation-health-finding-words"
        >
          {translator.translateTemplate(finding.words, values)}
        </p>
        {finding.details && finding.details.length > 0 ? (
          /*
           * Release notes' own lines (#12885), as written: data, never
           * translated, each its own item.
           */
          <ul
            className="list-disc space-y-0.5 pl-5 text-gray-700"
            data-testid="installation-health-finding-details"
          >
            {finding.details.map(
              (detail: string, index: number): ReactElement => {
                return <li key={`${index}-${detail}`}>{detail}</li>;
              },
            )}
          </ul>
        ) : (
          <></>
        )}
        {fix && isServerSetupFinding(finding) ? (
          <Link
            to={RouteUtil.populateRouteParams(
              RouteMap[PageMap.SERVER_SETUP] as Route,
            )}
            className="text-indigo-600 hover:underline"
          >
            {fix}
          </Link>
        ) : fix ? (
          <p className="text-gray-600">{fix}</p>
        ) : (
          <></>
        )}
        {finding.guidePath && !isServerSetupFinding(finding) ? (
          <Link
            to={new Route(finding.guidePath)}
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

// Findings, worst first, one row each.
export const FindingList: FunctionComponent<{
  findings: Array<InstallationHealthFinding>;
}> = (props: { findings: Array<InstallationHealthFinding> }): ReactElement => {
  return (
    <ul className="divide-y divide-gray-100 rounded-md border border-gray-200">
      {props.findings.map(
        (finding: InstallationHealthFinding): ReactElement => {
          return <FindingRow key={finding.id} finding={finding} />;
        },
      )}
    </ul>
  );
};

export interface InstallationHealthSummaryProps {
  /*
   * Test live updates from this browser too (#12776): a connection held
   * open for about a minute, which the Health page's card opens.
   */
  checkLiveUpdates?: boolean | undefined;
}

const InstallationHealthSummary: FunctionComponent<
  InstallationHealthSummaryProps
> = (props: InstallationHealthSummaryProps): ReactElement => {
  const translator: Translator = useTranslator();
  const [state, setState] = useState<InstallationHealthState>({
    kind: "loading",
  });
  const [isRechecking, setIsRechecking] = useState<boolean>(false);
  // Bumped by Re-check or Try again: the card reads the answer again in place.
  const [attempt, setAttempt] = useState<number>(0);

  useEffect(() => {
    let isCurrent: boolean = true;

    readInstallationHealth(getOpenedAt())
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

  // Tested again at each Re-check, as the server's findings are read again.
  const liveUpdatesFindings: Array<InstallationHealthFinding> =
    useLiveUpdatesCheck(attempt, props.checkLiveUpdates === true);

  const handleRecheck: () => void = (): void => {
    setIsRechecking(true);
    setAttempt((count: number): number => {
      return count + 1;
    });
  };

  // The server's findings and this browser's own, worst first.
  const findings: Array<InstallationHealthFinding> = withBrowserFindings(
    state.kind === "answer" ? state.answer.findings : [],
    [...getAddressFindings(), ...liveUpdatesFindings],
  );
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
  /*
   * Info (#12885) is worth knowing, and nothing to do: listed under the
   * all-right line, never counted, and never a reason not to say it.
   */
  const infoFindings: Array<InstallationHealthFinding> = findings.filter(
    (finding: InstallationHealthFinding): boolean => {
      return !InstallationHealthUtil.needsAttention(finding);
    },
  );
  const isAllRight: boolean = findings.length === infoFindings.length;
  const checkedAtText: string | null =
    state.kind === "answer" &&
    state.answer.checkedAt &&
    !Number.isNaN(Date.parse(state.answer.checkedAt))
      ? OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
          OneUptimeDate.fromString(state.answer.checkedAt),
        )
      : null;

  return (
    <Card
      title={INSTALLATION_HEALTH_COPY.title}
      description={
        /*
         * The doctor's command drawn as one, with a copy button (#7539), in
         * the reader's language around it.
         */
        <p data-testid="installation-health-description">
          <WhereToLookWords
            text={translator.translateTemplate(
              getInstallationHealthDescription(getPageServerInstallKind()),
            )}
          />
        </p>
      }
      buttons={[
        {
          title: INSTALLATION_HEALTH_COPY.recheck,
          icon: IconProp.Refresh,
          buttonStyle: ButtonStyleType.OUTLINE,
          isLoading: isRechecking,
          disabled: state.kind === "loading" || isRechecking,
          onClick: handleRecheck,
        },
      ]}
    >
      <div data-testid="installation-health">
        {state.kind === "loading" ? (
          <div data-testid="installation-health-skeleton">
            <DetailListSkeleton fields={3} columns={1} />
          </div>
        ) : state.kind === "failed" ? (
          /*
           * What failed, then the server's own answer: why and what to do,
           * and for a failure nobody explained, its reference and where to
           * look. Try again reads it again. Below it, what this browser
           * found itself, which is often why.
           */
          <div className="space-y-3">
            <ErrorMessage
              message={state.message}
              whatFailed={translator.translateTemplate(
                INSTALLATION_HEALTH_COPY.loadFailed,
              )}
              onRefreshClick={handleRecheck}
            />
            {findings.length > 0 ? <FindingList findings={findings} /> : <></>}
          </div>
        ) : isAllRight ? (
          <div className="space-y-3">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div
                className="flex items-center gap-2 text-sm text-gray-700"
                data-testid="installation-health-all-right"
              >
                <Icon
                  icon={IconProp.CheckCircle}
                  size={SizeProp.Regular}
                  className="h-5 w-5 flex-shrink-0 text-green-500"
                />
                {translator.translateTemplate(
                  INSTALLATION_HEALTH_COPY.allRight,
                )}
              </div>
              {checkedAtText ? (
                <span
                  className="text-xs text-gray-500"
                  data-testid="installation-health-checked-at"
                >
                  {translator.translateTemplate(
                    INSTALLATION_HEALTH_COPY.checkedAt,
                    {
                      time: checkedAtText,
                    },
                  )}
                </span>
              ) : (
                <></>
              )}
            </div>
            {infoFindings.length > 0 ? (
              <FindingList findings={infoFindings} />
            ) : (
              <></>
            )}
          </div>
        ) : (
          <div className="space-y-3">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex flex-wrap items-center gap-2">
                {fixCount > 0 ? (
                  <Pill
                    tone={PillTone.Danger}
                    isDotHidden={true}
                    isUserContent={true}
                    size={PillSize.Small}
                    dataTestId="installation-health-fix-count"
                    text={translator.translatePlural(
                      INSTALLATION_HEALTH_COPY.fixCount,
                      fixCount,
                    )}
                  />
                ) : (
                  <></>
                )}
                {warnCount > 0 ? (
                  <Pill
                    tone={PillTone.Warning}
                    isDotHidden={true}
                    isUserContent={true}
                    size={PillSize.Small}
                    dataTestId="installation-health-warn-count"
                    text={translator.translatePlural(
                      INSTALLATION_HEALTH_COPY.warnCount,
                      warnCount,
                    )}
                  />
                ) : (
                  <></>
                )}
              </div>
              {checkedAtText ? (
                <span
                  className="text-xs text-gray-500"
                  data-testid="installation-health-checked-at"
                >
                  {translator.translateTemplate(
                    INSTALLATION_HEALTH_COPY.checkedAt,
                    {
                      time: checkedAtText,
                    },
                  )}
                </span>
              ) : (
                <></>
              )}
            </div>
            <FindingList findings={findings} />
          </div>
        )}
        {state.kind === "answer" && state.answer.selfHeartbeat ? (
          <SelfHeartbeatLine heartbeat={state.answer.selfHeartbeat} />
        ) : (
          <></>
        )}
      </div>
    </Card>
  );
};

export default InstallationHealthSummary;
