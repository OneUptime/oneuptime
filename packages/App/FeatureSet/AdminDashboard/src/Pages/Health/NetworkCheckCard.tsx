import { formatHealthDateTime } from "./HealthTime";
import URL from "Common/Types/API/URL";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import IconProp from "Common/Types/Icon/IconProp";
import { INSTALLATION_HEALTH_NETWORK_SERVICE_TITLES } from "Common/Types/InstallationHealth/InstallationHealth";
import NetworkCheckUtil, {
  NetworkCheckHostResult,
  NetworkCheckOutcome,
  NetworkCheckResult,
} from "Common/Types/InstallationHealth/NetworkCheck";
import { JSONObject } from "Common/Types/JSON";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import API from "Common/UI/Utils/API/API";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { APP_API_URL } from "Common/UI/Config";
import { formatMilliseconds } from "Common/Utils/Milliseconds";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";

/*
 * THE NETWORK CHECK, ON THE HEALTH LANDING PAGE OF EVERY EDITION (#12778).
 *
 * Whether OneUptime's server can look up and reach each host its settings
 * use - the mail server or provider, Twilio or the SMS gateway, the chat
 * apps, Let's Encrypt, the update server, the LLM providers, the license
 * server - and, for each it cannot, what stopped it: a name that does not
 * resolve, a connection refused or dropped, a certificate it does not
 * trust (with who issued it), the outbound proxy.
 *
 * Loading the page reads what the last check found, kept for a day
 * (GET /admin/health/network); only the button runs a check (POST). What
 * it finds is also on What needs attention, for a feature that is set up.
 */

export const NETWORK_CHECK_API_ROUTE: string = "/admin/health/network";

export const NETWORK_CHECK_COPY: {
  title: string;
  description: string;
  check: string;
  notChecked: string;
  nothingToCheck: string;
  checkedAt: string;
  resolvers: string;
  via: string;
  issuer: string;
  outcomes: Record<NetworkCheckOutcome, string>;
} = {
  title: "Network",
  description:
    "Whether OneUptime's server can look up and connect to the services its settings use. The check runs only when you ask.",
  check: "Check network",
  notChecked: "Not checked in the last day.",
  nothingToCheck:
    "Nothing to check: no feature that connects outside this server is set up.",
  checkedAt: "Checked {{time}}.",
  resolvers: "DNS servers: {{resolvers}}",
  via: "Through the proxy {{proxy}}",
  issuer: "Certificate issued by {{issuer}}",
  outcomes: {
    [NetworkCheckOutcome.Reachable]: "Reachable",
    [NetworkCheckOutcome.DnsFailed]: "Name does not resolve",
    [NetworkCheckOutcome.Refused]: "Connection refused",
    [NetworkCheckOutcome.TimedOut]: "No answer",
    [NetworkCheckOutcome.NoRoute]: "No route",
    [NetworkCheckOutcome.TlsFailed]: "TLS failed",
    [NetworkCheckOutcome.ProxyFailed]: "Proxy did not connect",
    [NetworkCheckOutcome.Failed]: "Could not connect",
    [NetworkCheckOutcome.NotChecked]: "Not checked",
  },
};

// The API's answer: what the check found, or null when none ran in the last day.
export const readNetworkCheckAnswer: (
  data: JSONObject | null | undefined,
) => NetworkCheckResult | null = (
  data: JSONObject | null | undefined,
): NetworkCheckResult | null => {
  return NetworkCheckUtil.parse(data ? data["result"] : null);
};

const outcomeClass: (outcome: NetworkCheckOutcome) => string = (
  outcome: NetworkCheckOutcome,
): string => {
  if (outcome === NetworkCheckOutcome.Reachable) {
    return "text-green-700";
  }

  return NetworkCheckUtil.isFailure(outcome) ? "text-red-700" : "text-gray-500";
};

const Code: FunctionComponent<{ text: string }> = (props: {
  text: string;
}): ReactElement => {
  return (
    <code
      className="rounded bg-gray-100 px-1 py-0.5 font-mono text-xs text-gray-800"
      dir="ltr"
    >
      {props.text}
    </code>
  );
};

const HostRow: FunctionComponent<{ host: NetworkCheckHostResult }> = (props: {
  host: NetworkCheckHostResult;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const host: NetworkCheckHostResult = props.host;

  return (
    <li className="space-y-1 px-3 py-2" data-testid="network-check-host">
      <div className="flex flex-wrap items-baseline justify-between gap-2">
        <div className="min-w-0">
          <div className="text-sm font-medium text-gray-900">
            {translator.translateText(
              INSTALLATION_HEALTH_NETWORK_SERVICE_TITLES[host.service],
            )}
          </div>
          <div
            className="truncate font-mono text-xs text-gray-600"
            dir="ltr"
            title={`${host.host}:${host.port}`}
          >
            {`${host.host}:${host.port}`}
          </div>
        </div>
        <div className="flex shrink-0 items-baseline gap-2 text-sm">
          <span className={outcomeClass(host.outcome)}>
            {translator.translateText(
              NETWORK_CHECK_COPY.outcomes[host.outcome],
            )}
          </span>
          {host.outcome === NetworkCheckOutcome.Reachable &&
          host.latencyMs !== null ? (
            <span className="text-gray-500">
              {formatMilliseconds(translator, host.latencyMs, {
                maximumFractionDigits: 0,
              })}
            </span>
          ) : (
            <></>
          )}
        </div>
      </div>
      {host.error || host.via || host.issuer ? (
        <div className="flex flex-wrap gap-x-3 gap-y-1 text-xs text-gray-500">
          {host.error ? <Code text={host.error} /> : <></>}
          {host.issuer && host.outcome === NetworkCheckOutcome.TlsFailed ? (
            <span>
              {translator.translateTemplate(
                NETWORK_CHECK_COPY.issuer,
                { issuer: host.issuer },
                { setsValuesApart: true },
              )}
            </span>
          ) : (
            <></>
          )}
          {host.via ? (
            <span>
              {translator.translateTemplate(
                NETWORK_CHECK_COPY.via,
                { proxy: host.via },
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
    </li>
  );
};

const NetworkCheckCard: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const [result, setResult] = useState<NetworkCheckResult | null>(null);
  const [isChecking, setIsChecking] = useState<boolean>(false);
  const [error, setError] = useState<string>("");

  const url: URL = URL.fromString(APP_API_URL.toString()).addRoute(
    NETWORK_CHECK_API_ROUTE,
  );

  // What the last check found: never a new one.
  useEffect(() => {
    const load: () => Promise<void> = async (): Promise<void> => {
      try {
        const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
          await API.get<JSONObject>({ url: url });

        if (response instanceof HTTPErrorResponse) {
          return;
        }

        setResult(readNetworkCheckAnswer(response.data));
      } catch {
        // Nothing found to show: the button still runs a check.
      }
    };

    load().catch(() => {
      // handled above
    });
  }, []);

  const check: () => Promise<void> = async (): Promise<void> => {
    setIsChecking(true);
    setError("");

    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.post<JSONObject>({ url: url, data: {} });

      if (response instanceof HTTPErrorResponse || response.isFailure()) {
        setError(API.getFriendlyMessage(response));
      } else {
        setResult(readNetworkCheckAnswer(response.data));
      }
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    }

    setIsChecking(false);
  };

  const renderBody: () => ReactElement = (): ReactElement => {
    if (!result) {
      return (
        <p className="text-sm text-gray-600">
          {translator.translateText(NETWORK_CHECK_COPY.notChecked)}
        </p>
      );
    }

    return (
      <div className="space-y-3">
        {result.hosts.length === 0 ? (
          <p className="text-sm text-gray-600">
            {translator.translateText(NETWORK_CHECK_COPY.nothingToCheck)}
          </p>
        ) : (
          <ul
            className="divide-y divide-gray-100 rounded-md border border-gray-200"
            data-testid="network-check-hosts"
          >
            {result.hosts.map((host: NetworkCheckHostResult): ReactElement => {
              return (
                <HostRow
                  key={`${host.service}-${host.host}-${host.port}`}
                  host={host}
                />
              );
            })}
          </ul>
        )}
        <div className="flex flex-wrap gap-x-3 gap-y-1 text-xs text-gray-500">
          <span>
            {translator.translateTemplate(
              NETWORK_CHECK_COPY.checkedAt,
              { time: formatHealthDateTime(result.checkedAt) },
              { setsValuesApart: true },
            )}
          </span>
          {result.resolvers.length > 0 ? (
            <span>
              {translator.translateTemplate(
                NETWORK_CHECK_COPY.resolvers,
                { resolvers: result.resolvers.join(", ") },
                { setsValuesApart: true },
              )}
            </span>
          ) : (
            <></>
          )}
        </div>
      </div>
    );
  };

  return (
    <Card
      title={NETWORK_CHECK_COPY.title}
      description={NETWORK_CHECK_COPY.description}
      buttons={[
        {
          title: NETWORK_CHECK_COPY.check,
          icon: IconProp.Refresh,
          buttonStyle: ButtonStyleType.NORMAL,
          isLoading: isChecking,
          disabled: isChecking,
          onClick: () => {
            check().catch(() => {
              // handled in check
            });
          },
        },
      ]}
    >
      <div className="space-y-3" data-testid="network-check">
        {error ? <Alert type={AlertType.DANGER} title={error} /> : <></>}
        {renderBody()}
      </div>
    </Card>
  );
};

export default NetworkCheckCard;
