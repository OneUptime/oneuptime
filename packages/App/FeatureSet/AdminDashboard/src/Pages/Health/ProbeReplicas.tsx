import GlobalProbeReplicaFacts from "./GlobalProbeReplicaFacts";
import { formatHealthDateTime } from "./HealthTime";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import { ONEUPTIME_HEALTH_GUIDES } from "Common/Types/InstallationHealth/InstallationHealthGuides";
import {
  PROBE_REPLICA_ISSUE_LABELS,
  ProbeReplicaRow,
  ProbeReplicasAnswer,
  ProbeReplicasOfProbe,
  parseProbeReplicasAnswer,
} from "Common/Types/InstallationHealth/ProbeReplicas";
import { JSONObject } from "Common/Types/JSON";
import { ProbeReplicaIssueKind } from "Common/Types/Probe/ProbeReplicaDiagnostics";
import { translationKey } from "Common/Types/Translator";
import Card from "Common/UI/Components/Card/Card";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import Link from "Common/UI/Components/Link/Link";
import DetailListSkeleton from "Common/UI/Components/Skeleton/DetailListSkeleton";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";
import API from "Common/UI/Utils/API/API";
import { APP_API_URL } from "Common/UI/Config";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";

/*
 * Probe replicas, on the Global Probes page of every edition (#12791).
 *
 * A probe can run as several copies, and OneUptime Health's findings about
 * them name each by its hostname: one dropped results, one has synthetic
 * checks waiting, one stalls. The list above shows each probe's name,
 * status and version only. This card lists each copy of each connected
 * probe that reported in the last 5 minutes: its hostname, the version it
 * runs, when it last reported, and what is wrong with it - and under it,
 * what it reported, the number a finding is about marked
 * (GlobalProbeReplicaFacts, #12956).
 */

export const PROBE_REPLICAS_API_ROUTE: string = "/admin/health/probe-replicas";

export const PROBE_REPLICAS_COPY: {
  title: string;
  description: string;
  guide: string;
  notChecked: string;
  loadError: string;
  loadFailed: string;
  none: string;
  noReplicas: string;
  version: string;
  lastReport: string;
  noIssue: string;
} = {
  title: translationKey("Probe replicas"),
  description: translationKey(
    "Each copy of each connected probe that reported in the last 5 minutes, and what is wrong with it.",
  ),
  guide: translationKey("Read the guide"),
  notChecked: translationKey(
    "PostgreSQL or Valkey does not answer, so the probes' copies could not be read.",
  ),
  // What a page that is not the server's answer (a proxy's, say) is said as.
  loadError: translationKey(
    "The probes' copies could not be read. Reload the page to try again.",
  ),
  // What failed, first, when the server's own answer explains why.
  loadFailed: translationKey("The probes' copies could not be read."),
  none: translationKey("No probe is connected."),
  noReplicas: translationKey("No copy of it reported in the last 5 minutes."),
  version: translationKey("Version {{version}}"),
  lastReport: translationKey("Last report {{time}}"),
  noIssue: translationKey("Nothing wrong"),
};

type ProbeReplicasState =
  | { kind: "loading" }
  | { kind: "answer"; answer: ProbeReplicasAnswer }
  | { kind: "failed"; message: string };

export const readProbeReplicasState: () => Promise<ProbeReplicasState> =
  async (): Promise<ProbeReplicasState> => {
    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.get<JSONObject>({
          url: URL.fromString(APP_API_URL.toString()).addRoute(
            PROBE_REPLICAS_API_ROUTE,
          ),
        });

      if (response instanceof HTTPErrorResponse) {
        return { kind: "failed", message: API.getFriendlyMessage(response) };
      }

      const answer: ProbeReplicasAnswer | null = parseProbeReplicasAnswer(
        response.data,
      );

      return answer
        ? { kind: "answer", answer: answer }
        : { kind: "failed", message: PROBE_REPLICAS_COPY.loadError };
    } catch (err) {
      return { kind: "failed", message: API.getFriendlyMessage(err) };
    }
  };

const ReplicaRow: FunctionComponent<{ replica: ProbeReplicaRow }> = (props: {
  replica: ProbeReplicaRow;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const replica: ProbeReplicaRow = props.replica;

  return (
    <li
      className="flex flex-wrap items-start justify-between gap-x-4 gap-y-1 px-4 py-3 text-sm"
      data-testid="probe-replica"
    >
      <div className="min-w-0 space-y-1">
        <p className="break-all font-mono text-gray-900">{replica.hostname}</p>
        <p className="flex flex-wrap gap-x-3 text-gray-600">
          <span data-testid="probe-replica-version">
            {replica.version ? (
              translator.translateTemplate(PROBE_REPLICAS_COPY.version, {
                version: replica.version,
              })
            ) : (
              <TableEmptyValue />
            )}
          </span>
          {replica.reportedAt ? (
            <span>
              {translator.translateTemplate(PROBE_REPLICAS_COPY.lastReport, {
                time: formatHealthDateTime(replica.reportedAt),
              })}
            </span>
          ) : (
            <></>
          )}
        </p>
      </div>
      <ul className="flex flex-wrap gap-2" data-testid="probe-replica-issues">
        {replica.issues.length > 0 ? (
          replica.issues.map((kind: ProbeReplicaIssueKind): ReactElement => {
            return (
              <li
                key={kind}
                className="rounded-full bg-amber-50 px-2 py-0.5 text-xs font-medium text-amber-800"
              >
                {translator.translateTemplate(PROBE_REPLICA_ISSUE_LABELS[kind])}
              </li>
            );
          })
        ) : (
          <li className="rounded-full bg-green-50 px-2 py-0.5 text-xs font-medium text-green-800">
            {translator.translateTemplate(PROBE_REPLICAS_COPY.noIssue)}
          </li>
        )}
      </ul>
      {/* What it reported, on a line of its own (#12956). */}
      {replica.facts ? (
        <div className="basis-full pt-1">
          <GlobalProbeReplicaFacts facts={replica.facts} />
        </div>
      ) : (
        <></>
      )}
    </li>
  );
};

export const ProbeReplicasBody: FunctionComponent<{
  answer: ProbeReplicasAnswer;
}> = (props: { answer: ProbeReplicasAnswer }): ReactElement => {
  const translator: Translator = useTranslator();
  const answer: ProbeReplicasAnswer = props.answer;

  if (!answer.checked) {
    return (
      <p
        className="text-sm text-gray-600"
        data-testid="probe-replicas-not-checked"
      >
        {translator.translateTemplate(PROBE_REPLICAS_COPY.notChecked)}
      </p>
    );
  }

  if (answer.probes.length === 0) {
    return (
      <p className="text-sm text-gray-600" data-testid="probe-replicas-none">
        {translator.translateTemplate(PROBE_REPLICAS_COPY.none)}
      </p>
    );
  }

  return (
    <div className="space-y-4" data-testid="probe-replicas">
      {answer.probes.map((probe: ProbeReplicasOfProbe): ReactElement => {
        return (
          <section
            key={probe.probeId}
            className="space-y-2"
            data-testid="probe-replicas-probe"
          >
            <h3 className="text-sm font-semibold text-gray-900">
              {probe.probeName}
            </h3>
            {probe.replicas.length > 0 ? (
              <ul className="divide-y divide-gray-100 rounded-md border border-gray-200">
                {probe.replicas.map(
                  (replica: ProbeReplicaRow): ReactElement => {
                    return (
                      <ReplicaRow key={replica.instanceId} replica={replica} />
                    );
                  },
                )}
              </ul>
            ) : (
              <p className="text-sm text-gray-600">
                {translator.translateTemplate(PROBE_REPLICAS_COPY.noReplicas)}
              </p>
            )}
          </section>
        );
      })}
    </div>
  );
};

const ProbeReplicas: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const [state, setState] = useState<ProbeReplicasState>({
    kind: "loading",
  });
  // Bumped by Try again: the card reads the copies again in place.
  const [attempt, setAttempt] = useState<number>(0);

  useEffect(() => {
    let isCurrent: boolean = true;

    readProbeReplicasState()
      .then((next: ProbeReplicasState): void => {
        if (isCurrent) {
          setState(next);
        }
      })
      .catch((err: unknown): void => {
        if (isCurrent) {
          setState({ kind: "failed", message: API.getFriendlyMessage(err) });
        }
      });

    return (): void => {
      isCurrent = false;
    };
  }, [attempt]);

  const renderBody: () => ReactElement = (): ReactElement => {
    if (state.kind === "loading") {
      return (
        <div data-testid="probe-replicas-skeleton">
          <DetailListSkeleton fields={3} columns={1} />
        </div>
      );
    }

    if (state.kind === "failed") {
      return (
        <ErrorMessage
          message={state.message}
          whatFailed={translator.translateTemplate(
            PROBE_REPLICAS_COPY.loadFailed,
          )}
          onRefreshClick={() => {
            setState({ kind: "loading" });
            setAttempt((count: number): number => {
              return count + 1;
            });
          }}
        />
      );
    }

    return <ProbeReplicasBody answer={state.answer} />;
  };

  return (
    <Card
      title={PROBE_REPLICAS_COPY.title}
      description={PROBE_REPLICAS_COPY.description}
      rightElement={
        <Link
          to={new Route(ONEUPTIME_HEALTH_GUIDES.probeReplicaHealth)}
          openInNewTab={true}
          className="text-sm text-indigo-600 hover:underline"
        >
          {translator.translateTemplate(PROBE_REPLICAS_COPY.guide)}
        </Link>
      }
    >
      {renderBody()}
    </Card>
  );
};

export default ProbeReplicas;
