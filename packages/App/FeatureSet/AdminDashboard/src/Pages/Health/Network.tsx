import PageMap from "../../Utils/PageMap";
import RouteMap from "../../Utils/RouteMap";
import HealthPage from "./HealthPage";
import { formatHealthDateTime } from "./HealthTime";
import { FindingRow } from "./InstallationHealthSummary";
import {
  NETWORK_CHECK_API_ROUTE,
  NETWORK_CHECK_COPY,
} from "./NetworkCheckWords";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import IconProp from "Common/Types/Icon/IconProp";
import NetworkPageUtil, {
  NETWORK_PAGE_ANSWER_WORDS,
  NETWORK_PAGE_FAILURE_CAUSE_TITLES,
  NETWORK_PAGE_NO_ANSWER,
  NETWORK_PAGE_PROXY_NAMES,
  NetworkPageAnswer,
  NetworkPageCustomDomains,
  NetworkPageFailureReason,
  NetworkPageRow,
  NetworkPageRowState,
  NetworkPageWords,
} from "Common/Types/InstallationHealth/NetworkPage";
import { JSONObject } from "Common/Types/JSON";
import { translationKey } from "Common/Types/Translator";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import Button, { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import Icon, { SizeProp } from "Common/UI/Components/Icon/Icon";
import TableSkeleton from "Common/UI/Components/Skeleton/TableSkeleton";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import Clipboard from "Common/UI/Utils/Clipboard";
import { TemplateValues, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { formatMilliseconds } from "Common/Utils/Milliseconds";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useRef,
  useState,
} from "react";
import { formatReaderNumber } from "Common/Types/DateLanguage";

/*
 * ONEUPTIME HEALTH > NETWORK & DOMAINS (#12982), ON EVERY EDITION.
 *
 * Whether the network around OneUptime is right, in four cards:
 *
 *   - Your address: HTTP_PROTOCOL://HOST opened from the server the way
 *     visitors open it (#12976) - the name, reaching this OneUptime, the
 *     host name and scheme it arrives with, WebSockets, a 50 MB request,
 *     OTLP over gRPC, HSTS - and the certificate people get there.
 *   - Visitor addresses: TRUSTED_PROXY_HOPS, what X-Forwarded-For held,
 *     and private addresses several people sign in from.
 *   - Custom domains: every project's, counted, with why their free
 *     certificates fail. Counts only: each domain's project's Setup health
 *     says what is wrong with it (#13012).
 *   - Outbound: each host the server's settings use, directly or through
 *     the outbound proxy (#12778).
 *
 * A row that failed carries its finding: the words and the fix `npm run
 * doctor` and diagnose.sh say, for the proxy the check named. Opening the
 * page reads what the checks last found (GET /admin/health/network); when
 * none ran in the last day it runs them, and Run again runs them now (POST,
 * with the address check). Copy for support copies all of it.
 */

export const NETWORK_PAGE_COPY: {
  title: string;
  runAgain: string;
  copyForSupport: string;
  copied: string;
  copyFailed: string;
  checking: string;
  readAt: string;
  loadFailed: string;
  addressTitle: string;
  addressDescription: string;
  proxyInFront: string;
  visitorsTitle: string;
  visitorsDescription: string;
  customDomainsTitle: string;
  customDomainsDescription: string;
  noCustomDomains: string;
  customDomainsNotRead: string;
  reasons: string;
  outboundTitle: string;
  outboundDescription: string;
  counts: Record<keyof Omit<NetworkPageCustomDomains, "reasons">, string>;
  states: Record<NetworkPageRowState, string>;
} = {
  title: translationKey("Network & domains"),
  runAgain: translationKey("Run again"),
  copyForSupport: translationKey("Copy for support"),
  copied: translationKey(
    "Copied. Paste it into your support request: the Support Bundle carries the same.",
  ),
  copyFailed: translationKey(
    "This browser did not let the page copy. Download the Support Bundle instead: it carries the same.",
  ),
  checking: translationKey(
    "Checking your address and the services OneUptime uses. This takes up to a minute.",
  ),
  readAt: translationKey("Read {{time}}."),
  loadFailed: translationKey("Network & domains could not be read."),
  addressTitle: translationKey("Your address"),
  addressDescription: translationKey(
    "Your address opened from this server the way visitors open it, through whatever stands in front of OneUptime.",
  ),
  proxyInFront: translationKey("In front of OneUptime: {{proxy}}"),
  visitorsTitle: translationKey("Visitor addresses"),
  visitorsDescription: translationKey(
    "How OneUptime tells the people who use it apart, behind the proxies in front of it.",
  ),
  customDomainsTitle: translationKey("Custom domains"),
  customDomainsDescription: translationKey(
    "The custom domains of every project's status pages, dashboards and forms, and their certificates.",
  ),
  noCustomDomains: translationKey("No project has a custom domain."),
  customDomainsNotRead: translationKey("The custom domains could not be read."),
  reasons: translationKey("Why renewals fail"),
  outboundTitle: translationKey("Outbound"),
  outboundDescription: translationKey(
    "Each service this server's settings use, reached the way OneUptime's own requests reach it: directly or through the outbound proxy.",
  ),
  counts: {
    total: translationKey("Custom domains"),
    verified: translationKey("CNAME verified"),
    issued: translationKey("Free certificate"),
    uploaded: translationKey("Uploaded certificate"),
    failing: translationKey("Failing to renew"),
    expiring: translationKey("Expiring"),
    uploadedExpiring: translationKey("Uploaded, expiring"),
  },
  states: {
    [NetworkPageRowState.Ok]: translationKey("OK"),
    [NetworkPageRowState.Failed]: translationKey("Failed"),
    [NetworkPageRowState.Warn]: translationKey("Worth a look"),
    [NetworkPageRowState.Info]: translationKey("Worth knowing"),
    [NetworkPageRowState.NotChecked]: translationKey("Not checked"),
  },
};

// The order the counts are shown in.
const COUNT_KEYS: ReadonlyArray<
  keyof Omit<NetworkPageCustomDomains, "reasons">
> = [
  "total",
  "verified",
  "issued",
  "uploaded",
  "failing",
  "expiring",
  "uploadedExpiring",
];

// The counts that are a problem when not zero.
const PROBLEM_COUNTS: ReadonlyArray<string> = [
  "failing",
  "expiring",
  "uploadedExpiring",
];

// The API's answer: the page, or null when the server sent none.
export const readNetworkPage: (
  data: JSONObject | null | undefined,
) => NetworkPageAnswer | null = (
  data: JSONObject | null | undefined,
): NetworkPageAnswer | null => {
  return NetworkPageUtil.parse(data ? data["page"] : null);
};

// Whether the page was read with nothing checked in the last day: the checks run then.
export const isNothingChecked: (page: NetworkPageAnswer) => boolean = (
  page: NetworkPageAnswer,
): boolean => {
  return !page.address && !page.network;
};

const STATE_ICONS: Record<
  NetworkPageRowState,
  { icon: IconProp; className: string }
> = {
  [NetworkPageRowState.Ok]: {
    icon: IconProp.CheckCircle,
    className: "text-green-600",
  },
  [NetworkPageRowState.Failed]: {
    icon: IconProp.CircleClose,
    className: "text-red-600",
  },
  [NetworkPageRowState.Warn]: {
    icon: IconProp.ExclaimationCircle,
    className: "text-amber-500",
  },
  [NetworkPageRowState.Info]: {
    icon: IconProp.InformationCircle,
    className: "text-blue-500",
  },
  [NetworkPageRowState.NotChecked]: {
    icon: IconProp.MinusCircle,
    className: "text-gray-400",
  },
};

/*
 * A row's words, filled: what the address answered ("connection refused")
 * in the reader's words too.
 */
const fill: (translator: Translator, words: NetworkPageWords) => string = (
  translator: Translator,
  words: NetworkPageWords,
): string => {
  const values: TemplateValues = { ...words.values };
  const answer: string | undefined = words.values["answer"];

  if (
    answer &&
    (Object.values(NETWORK_PAGE_ANSWER_WORDS).includes(answer) ||
      answer === NETWORK_PAGE_NO_ANSWER)
  ) {
    values["answer"] = translator.translateText(answer) || answer;
  }

  return translator.translateTemplate(words.words, values, {
    setsValuesApart: true,
  });
};

const StateLabel: FunctionComponent<{ state: NetworkPageRowState }> = (props: {
  state: NetworkPageRowState;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const look: { icon: IconProp; className: string } = STATE_ICONS[props.state];

  return (
    <span
      className={`inline-flex shrink-0 items-center gap-1 text-sm ${look.className}`}
      data-testid="network-row-state"
    >
      <Icon icon={look.icon} size={SizeProp.Small} className="h-4 w-4" />
      {translator.translateText(NETWORK_PAGE_COPY.states[props.state])}
    </span>
  );
};

export const NetworkRow: FunctionComponent<{
  part: string;
  row: NetworkPageRow;
}> = (props: { part: string; row: NetworkPageRow }): ReactElement => {
  const translator: Translator = useTranslator();
  const row: NetworkPageRow = props.row;

  return (
    <li
      className="space-y-1 px-3 py-2"
      data-testid={`network-row-${props.part}-${row.key}`}
      data-state={row.state}
    >
      <div className="flex flex-wrap items-start justify-between gap-2">
        <div className="min-w-0 space-y-0.5">
          <p className="text-sm font-medium text-gray-900">
            {translator.translateText(row.title)}
          </p>
          {row.target ? (
            <p
              className="truncate font-mono text-xs text-gray-600"
              dir="ltr"
              title={row.target}
            >
              {row.target}
            </p>
          ) : (
            <></>
          )}
          {row.route ? (
            <p
              className="text-xs text-gray-500"
              data-testid="network-row-route"
            >
              {fill(translator, row.route)}
            </p>
          ) : (
            <></>
          )}
        </div>
        <div className="flex shrink-0 items-baseline gap-2">
          {row.latencyMs !== null && row.latencyMs !== undefined ? (
            <span className="text-xs text-gray-500">
              {formatMilliseconds(translator, row.latencyMs, {
                maximumFractionDigits: 0,
              })}
            </span>
          ) : (
            <></>
          )}
          <StateLabel state={row.state} />
        </div>
      </div>
      {row.detail ? (
        <p
          className="break-words text-sm text-gray-700"
          data-testid="network-row-detail"
        >
          {fill(translator, row.detail)}
        </p>
      ) : (
        <></>
      )}
      {row.fix ? (
        <p
          className="break-words text-sm text-gray-600"
          data-testid="network-row-fix"
        >
          {translator.translateText(row.fix)}
        </p>
      ) : (
        <></>
      )}
      {row.finding ? (
        <ul
          className="rounded-md border border-gray-200"
          data-testid="network-row-finding"
        >
          {/*
           * Under the check it is about, whose fix is what the row is read
           * for: open from the start (#13560).
           */}
          <FindingRow finding={row.finding} isFoldOpen={true} />
        </ul>
      ) : (
        <></>
      )}
    </li>
  );
};

const RowList: FunctionComponent<{
  part: string;
  rows: Array<NetworkPageRow>;
}> = (props: { part: string; rows: Array<NetworkPageRow> }): ReactElement => {
  return (
    <ul
      className="divide-y divide-gray-100 rounded-md border border-gray-200"
      data-testid={`network-rows-${props.part}`}
    >
      {props.rows.map((row: NetworkPageRow): ReactElement => {
        return <NetworkRow key={row.key} part={props.part} row={row} />;
      })}
    </ul>
  );
};

const AddressCard: FunctionComponent<{ page: NetworkPageAnswer }> = (props: {
  page: NetworkPageAnswer;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const proxyName: string | null =
    props.page.address && props.page.address.proxy
      ? NETWORK_PAGE_PROXY_NAMES[props.page.address.proxy]
      : null;
  const proxy: string | null = proxyName
    ? translator.translateText(proxyName) || proxyName
    : props.page.address && props.page.address.server
      ? props.page.address.server
      : null;
  const address: string | null =
    props.page.publicAddress ||
    (props.page.address ? props.page.address.address : null);

  return (
    <Card
      title={NETWORK_PAGE_COPY.addressTitle}
      description={NETWORK_PAGE_COPY.addressDescription}
    >
      <div className="space-y-3" data-testid="network-address">
        {address ? (
          <p className="break-words text-sm text-gray-700" dir="ltr">
            <code className="font-mono">{address}</code>
          </p>
        ) : (
          <></>
        )}
        {proxy ? (
          <p className="text-sm text-gray-600" data-testid="network-proxy">
            {translator.translateTemplate(
              NETWORK_PAGE_COPY.proxyInFront,
              { proxy: proxy },
              { setsValuesApart: true },
            )}
          </p>
        ) : (
          <></>
        )}
        <RowList
          part="address"
          rows={NetworkPageUtil.getAddressRows(props.page)}
        />
        {props.page.address ? (
          <p className="text-xs text-gray-500">
            {translator.translateTemplate(
              NETWORK_CHECK_COPY.checkedAt,
              { time: formatHealthDateTime(props.page.address.checkedAt) },
              { setsValuesApart: true },
            )}
          </p>
        ) : (
          <></>
        )}
      </div>
    </Card>
  );
};

const VisitorsCard: FunctionComponent<{ page: NetworkPageAnswer }> = (props: {
  page: NetworkPageAnswer;
}): ReactElement => {
  return (
    <Card
      title={NETWORK_PAGE_COPY.visitorsTitle}
      description={NETWORK_PAGE_COPY.visitorsDescription}
    >
      <div data-testid="network-visitors">
        <RowList
          part="visitors"
          rows={NetworkPageUtil.getVisitorRows(props.page)}
        />
      </div>
    </Card>
  );
};

const CustomDomainsCard: FunctionComponent<{
  page: NetworkPageAnswer;
}> = (props: { page: NetworkPageAnswer }): ReactElement => {
  const translator: Translator = useTranslator();
  const domains: NetworkPageCustomDomains | null = props.page.customDomains;

  return (
    <Card
      title={NETWORK_PAGE_COPY.customDomainsTitle}
      description={NETWORK_PAGE_COPY.customDomainsDescription}
    >
      <div className="space-y-4" data-testid="network-custom-domains">
        {!domains ? (
          <p className="text-sm text-gray-600">
            {translator.translateText(NETWORK_PAGE_COPY.customDomainsNotRead)}
          </p>
        ) : domains.total === 0 ? (
          <p className="text-sm text-gray-600">
            {translator.translateText(NETWORK_PAGE_COPY.noCustomDomains)}
          </p>
        ) : (
          <dl className="grid grid-cols-2 gap-3 sm:grid-cols-4 lg:grid-cols-7">
            {COUNT_KEYS.map(
              (
                key: keyof Omit<NetworkPageCustomDomains, "reasons">,
              ): ReactElement => {
                const count: number = domains[key];
                const isProblem: boolean =
                  PROBLEM_COUNTS.includes(key) && count > 0;

                return (
                  <div
                    key={key}
                    className="rounded-md border border-gray-200 px-3 py-2"
                    data-testid={`network-custom-domains-${key}`}
                  >
                    <dt className="text-xs text-gray-500">
                      {translator.translateText(NETWORK_PAGE_COPY.counts[key])}
                    </dt>
                    <dd
                      className={`text-lg font-semibold ${isProblem ? "text-red-600" : "text-gray-900"}`}
                    >
                      {formatReaderNumber(count)}
                    </dd>
                  </div>
                );
              },
            )}
          </dl>
        )}
        {domains && domains.reasons.length > 0 ? (
          <div
            className="space-y-1"
            data-testid="network-custom-domains-reasons"
          >
            <p className="text-sm font-medium text-gray-900">
              {translator.translateText(NETWORK_PAGE_COPY.reasons)}
            </p>
            <ul className="divide-y divide-gray-100 rounded-md border border-gray-200">
              {domains.reasons.map(
                (reason: NetworkPageFailureReason): ReactElement => {
                  return (
                    <li
                      key={reason.cause}
                      className="flex justify-between gap-3 px-3 py-2 text-sm"
                    >
                      <span className="text-gray-700">
                        {translator.translateText(
                          NETWORK_PAGE_FAILURE_CAUSE_TITLES[reason.cause],
                        )}
                      </span>
                      <span className="font-medium text-gray-900">
                        {reason.domains}
                      </span>
                    </li>
                  );
                },
              )}
            </ul>
          </div>
        ) : (
          <></>
        )}
      </div>
    </Card>
  );
};

const OutboundCard: FunctionComponent<{ page: NetworkPageAnswer }> = (props: {
  page: NetworkPageAnswer;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const rows: Array<NetworkPageRow> = NetworkPageUtil.getOutboundRows(
    props.page,
  );

  return (
    <Card
      title={NETWORK_PAGE_COPY.outboundTitle}
      description={NETWORK_PAGE_COPY.outboundDescription}
    >
      <div className="space-y-3" data-testid="network-outbound">
        {!props.page.network ? (
          <p className="text-sm text-gray-600">
            {translator.translateText(NETWORK_CHECK_COPY.notChecked)}
          </p>
        ) : rows.length === 0 ? (
          <p className="text-sm text-gray-600">
            {translator.translateText(NETWORK_CHECK_COPY.nothingToCheck)}
          </p>
        ) : (
          <RowList part="outbound" rows={rows} />
        )}
        {props.page.network ? (
          <div className="flex flex-wrap gap-x-3 gap-y-1 text-xs text-gray-500">
            <span>
              {translator.translateTemplate(
                NETWORK_CHECK_COPY.checkedAt,
                { time: formatHealthDateTime(props.page.network.checkedAt) },
                { setsValuesApart: true },
              )}
            </span>
            {props.page.network.resolvers.length > 0 ? (
              <span>
                {translator.translateTemplate(
                  NETWORK_CHECK_COPY.resolvers,
                  { resolvers: props.page.network.resolvers.join(", ") },
                  { setsValuesApart: true },
                )}
              </span>
            ) : (
              <></>
            )}
          </div>
        ) : (
          <></>
        )}
      </div>
    </Card>
  );
};

type NetworkPageState =
  | { kind: "loading" }
  | { kind: "failed"; message: string }
  | { kind: "answer"; page: NetworkPageAnswer };

const PAGE_URL: () => URL = (): URL => {
  return URL.fromString(APP_API_URL.toString()).addRoute(
    NETWORK_CHECK_API_ROUTE,
  );
};

export const NetworkAndDomains: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const [state, setState] = useState<NetworkPageState>({ kind: "loading" });
  const [isRunning, setIsRunning] = useState<boolean>(false);
  const [runError, setRunError] = useState<string>("");
  const [copyNote, setCopyNote] = useState<string>("");
  // Whether this visit ran the checks on its own already: once at most.
  const hasRunOnOpen: React.MutableRefObject<boolean> = useRef<boolean>(false);

  const run: () => Promise<void> = async (): Promise<void> => {
    setIsRunning(true);
    setRunError("");
    setCopyNote("");

    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.post<JSONObject>({
          url: PAGE_URL(),
          data: { address: true },
        });

      const page: NetworkPageAnswer | null =
        response instanceof HTTPErrorResponse || response.isFailure()
          ? null
          : readNetworkPage(response.data);

      if (!page) {
        setRunError(API.getFriendlyMessage(response));
      } else {
        setState({ kind: "answer", page: page });
      }
    } catch (err) {
      setRunError(API.getFriendlyMessage(err));
    }

    setIsRunning(false);
  };

  useEffect(() => {
    let isCurrent: boolean = true;

    const load: () => Promise<void> = async (): Promise<void> => {
      try {
        const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
          await API.get<JSONObject>({ url: PAGE_URL() });
        const page: NetworkPageAnswer | null =
          response instanceof HTTPErrorResponse
            ? null
            : readNetworkPage(response.data);

        if (!isCurrent) {
          return;
        }

        if (!page) {
          setState({
            kind: "failed",
            message: API.getFriendlyMessage(response),
          });
          return;
        }

        setState({ kind: "answer", page: page });

        // Nothing checked in the last day: opening the page asks for it, once.
        if (isNothingChecked(page) && !hasRunOnOpen.current) {
          hasRunOnOpen.current = true;
          await run();
        }
      } catch (err) {
        if (isCurrent) {
          setState({ kind: "failed", message: API.getFriendlyMessage(err) });
        }
      }
    };

    load().catch(() => {
      // handled above
    });

    return (): void => {
      isCurrent = false;
    };
  }, []);

  const copy: (page: NetworkPageAnswer) => Promise<void> = async (
    page: NetworkPageAnswer,
  ): Promise<void> => {
    const isCopied: boolean = await Clipboard.copyToClipboard(
      NetworkPageUtil.toSupportText(page),
    );

    setCopyNote(
      isCopied ? NETWORK_PAGE_COPY.copied : NETWORK_PAGE_COPY.copyFailed,
    );
  };

  if (state.kind === "loading") {
    return (
      <div data-testid="network-skeleton">
        <TableSkeleton rows={4} />
      </div>
    );
  }

  if (state.kind === "failed") {
    return (
      <ErrorMessage
        message={state.message}
        whatFailed={translator.translateText(NETWORK_PAGE_COPY.loadFailed)}
        onRefreshClick={() => {
          window.location.reload();
        }}
      />
    );
  }

  const page: NetworkPageAnswer = state.page;

  return (
    <div className="space-y-6" data-testid="network-and-domains">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <p className="text-sm text-gray-500" data-testid="network-read-at">
          {isRunning
            ? translator.translateText(NETWORK_PAGE_COPY.checking)
            : translator.translateTemplate(
                NETWORK_PAGE_COPY.readAt,
                { time: formatHealthDateTime(page.readAt) },
                { setsValuesApart: true },
              )}
        </p>
        <div className="flex flex-wrap gap-2">
          <Button
            title={NETWORK_PAGE_COPY.copyForSupport}
            icon={IconProp.Copy}
            buttonStyle={ButtonStyleType.OUTLINE}
            dataTestId="network-copy-for-support"
            onClick={() => {
              copy(page).catch(() => {
                // handled in copy
              });
            }}
          />
          <Button
            title={NETWORK_PAGE_COPY.runAgain}
            icon={IconProp.Refresh}
            buttonStyle={ButtonStyleType.NORMAL}
            isLoading={isRunning}
            disabled={isRunning}
            dataTestId="network-run-again"
            onClick={() => {
              run().catch(() => {
                // handled in run
              });
            }}
          />
        </div>
      </div>
      {runError ? <Alert type={AlertType.DANGER} title={runError} /> : <></>}
      {copyNote ? (
        <p className="text-sm text-gray-600" data-testid="network-copy-note">
          {translator.translateText(copyNote)}
        </p>
      ) : (
        <></>
      )}
      <AddressCard page={page} />
      <VisitorsCard page={page} />
      <CustomDomainsCard page={page} />
      <OutboundCard page={page} />
    </div>
  );
};

const HealthNetwork: FunctionComponent = (): ReactElement => {
  return (
    <HealthPage
      title={NETWORK_PAGE_COPY.title}
      currentRoute={RouteMap[PageMap.HEALTH_NETWORK] as Route}
    >
      <NetworkAndDomains />
    </HealthPage>
  );
};

export default HealthNetwork;
