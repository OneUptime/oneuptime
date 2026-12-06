import { FLEET_COPY, FLEET_COUNTS, FleetState, readFleet } from "./Fleet";
import GlobalProbeReplicaFacts from "./GlobalProbeReplicaFacts";
import { formatHealthDateTime } from "./HealthTime";
import IconProp from "Common/Types/Icon/IconProp";
import { FleetGlobalProbe } from "Common/Types/InstallationHealth/InstallationFleet";
import { ProbeReplicaFacts } from "Common/Types/Probe/ProbeReplicaFacts";
import { PluralTemplate, translationKey } from "Common/Types/Translator";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import DetailListSkeleton from "Common/UI/Components/Skeleton/DetailListSkeleton";
import API from "Common/UI/Utils/API/API";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";

/*
 * THE REPLICAS OF EACH GLOBAL PROBE, ON HEALTH > GLOBAL PROBES (#12956).
 *
 * OneUptime Health's findings about a probe's replicas - results dropped,
 * synthetic checks or device polls waiting, stalls, ping or the browser
 * not working - send the master admin to this page, which listed each
 * global probe's name, status and version only. This card lists each
 * replica of each global probe that reported in the last 5 minutes - the
 * replicas the findings are about - with what it reported
 * (GlobalProbeReplicaFacts), the number a finding is about marked. It
 * reads GET /api/admin/health/fleet, as Health > Fleet does, on every
 * edition.
 */

export const GLOBAL_PROBE_REPLICAS_COPY: {
  title: string;
  description: string;
  noReplica: string;
  loadFailed: string;
} = {
  title: translationKey("Replicas"),
  description: translationKey(
    "Each replica of each global probe that reported in the last 5 minutes, and what it reported. What OneUptime Health finds wrong is marked.",
  ),
  noReplica: translationKey("No replica of it reported in the last 5 minutes."),
  loadFailed: translationKey("The replicas could not be read."),
};

export const GLOBAL_PROBE_REPLICAS_COUNTS: {
  replicas: PluralTemplate;
} = {
  replicas: { one: "{{count}} replica", other: "{{count}} replicas" },
};

// A name as it is typed: a pod's or a container's.
const HostName: FunctionComponent<{ text: string }> = (props: {
  text: string;
}): ReactElement => {
  return (
    <code
      className="break-all rounded bg-gray-100 px-1 py-0.5 font-mono text-xs text-gray-800"
      data-testid="global-probe-replica-host"
    >
      {props.text}
    </code>
  );
};

// One global probe: how many of its replicas reported, then each of them.
export const GlobalProbeReplicasOfProbe: FunctionComponent<{
  probe: FleetGlobalProbe;
}> = (props: { probe: FleetGlobalProbe }): ReactElement => {
  const translator: Translator = useTranslator();
  const probe: FleetGlobalProbe = props.probe;
  const inTrouble: number = probe.replicas.filter(
    (replica: ProbeReplicaFacts): boolean => {
      return replica.issues.length > 0;
    },
  ).length;

  return (
    <section
      className="space-y-2"
      data-testid={`global-probe-replicas-${probe.id}`}
    >
      <div className="flex flex-wrap items-baseline gap-x-4 gap-y-1 text-sm">
        <h3 className="font-semibold text-gray-900">{probe.name}</h3>
        {probe.replicas.length > 0 ? (
          <p className="text-gray-600" data-testid="global-probe-replica-count">
            {translator.translatePlural(
              GLOBAL_PROBE_REPLICAS_COUNTS.replicas,
              probe.replicas.length,
            )}
          </p>
        ) : (
          <></>
        )}
        {inTrouble > 0 ? (
          <p
            className="font-medium text-amber-700"
            data-testid="global-probe-replicas-in-trouble"
          >
            {translator.translatePlural(
              FLEET_COUNTS.replicasInTrouble,
              inTrouble,
            )}
          </p>
        ) : (
          <></>
        )}
      </div>
      {probe.replicas.length > 0 ? (
        <ul className="divide-y divide-gray-100 rounded-md border border-gray-200">
          {probe.replicas.map((replica: ProbeReplicaFacts): ReactElement => {
            return (
              <li
                key={replica.instanceId}
                className="space-y-2 break-words px-4 py-3 text-sm"
                data-testid={`global-probe-replica-${replica.instanceId}`}
              >
                <HostName text={replica.hostname} />
                <GlobalProbeReplicaFacts facts={replica} />
              </li>
            );
          })}
        </ul>
      ) : (
        <p className="text-sm text-gray-600">
          {translator.translateTemplate(GLOBAL_PROBE_REPLICAS_COPY.noReplica)}
        </p>
      )}
    </section>
  );
};

const GlobalProbeReplicas: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const [state, setState] = useState<FleetState>({ kind: "loading" });
  const [isRechecking, setIsRechecking] = useState<boolean>(false);
  // Bumped by Re-check or Try again: the card reads the replicas again in place.
  const [attempt, setAttempt] = useState<number>(0);

  useEffect(() => {
    let isCurrent: boolean = true;

    readFleet()
      .then((next: FleetState): void => {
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

  const recheck: () => void = (): void => {
    setIsRechecking(true);
    setAttempt((count: number): number => {
      return count + 1;
    });
  };

  // No global probe: the table above says so, and there is nothing to list.
  if (state.kind === "answer" && state.fleet.globalProbes?.length === 0) {
    return <></>;
  }

  const renderBody: () => ReactElement = (): ReactElement => {
    if (state.kind === "loading") {
      return (
        <div data-testid="global-probe-replicas-skeleton">
          <DetailListSkeleton fields={3} columns={1} />
        </div>
      );
    }

    if (state.kind === "failed") {
      return (
        <ErrorMessage
          message={state.message}
          whatFailed={translator.translateTemplate(
            GLOBAL_PROBE_REPLICAS_COPY.loadFailed,
          )}
          onRefreshClick={recheck}
        />
      );
    }

    if (!state.fleet.globalProbes) {
      return (
        <p
          className="text-sm text-amber-700"
          data-testid="global-probe-replicas-not-read"
        >
          {translator.translateTemplate(FLEET_COPY.probesNotRead)}
        </p>
      );
    }

    return (
      <div className="space-y-6" data-testid="global-probe-replicas">
        {state.fleet.globalProbes.map(
          (probe: FleetGlobalProbe): ReactElement => {
            return <GlobalProbeReplicasOfProbe key={probe.id} probe={probe} />;
          },
        )}
        <p
          className="text-xs text-gray-500"
          data-testid="global-probe-replicas-checked-at"
        >
          {translator.translateTemplate(FLEET_COPY.checkedAt, {
            time: formatHealthDateTime(state.fleet.checkedAt),
          })}
        </p>
      </div>
    );
  };

  return (
    <Card
      title={GLOBAL_PROBE_REPLICAS_COPY.title}
      description={GLOBAL_PROBE_REPLICAS_COPY.description}
      buttons={[
        {
          title: FLEET_COPY.recheck,
          icon: IconProp.Refresh,
          buttonStyle: ButtonStyleType.OUTLINE,
          isLoading: isRechecking,
          disabled: state.kind === "loading" || isRechecking,
          onClick: recheck,
        },
      ]}
    >
      {renderBody()}
    </Card>
  );
};

export default GlobalProbeReplicas;
