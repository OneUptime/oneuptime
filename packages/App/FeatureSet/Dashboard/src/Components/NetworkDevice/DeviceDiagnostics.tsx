import TracerouteHopsTable from "./TracerouteHopsTable";
import DetailListSkeleton from "Common/UI/Components/Skeleton/DetailListSkeleton";
import { getValueOrQuietDash } from "Common/UI/Components/Table/TableEmptyValue";
import ProbeMessageLine from "../Monitor/SummaryView/ProbeMessageLine";
import {
  DiagnosticRow,
  PingResultSummary,
  PingResultTone,
  TraceRouteSummary,
  describePingResult,
  describeTraceRoute,
  diagnosticTimeoutMessage,
} from "./DeviceDiagnosticsViewModel";
import useDeviceDiagnostics, {
  DeviceDiagnosticsState,
  DiagnosticOutcome,
} from "./useDeviceDiagnostics";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import NetworkDevice from "Common/Models/DatabaseModels/NetworkDevice";
import NetworkDeviceDiagnostic from "Common/Models/DatabaseModels/NetworkDeviceDiagnostic";
import Route from "Common/Types/API/Route";
import NetworkDeviceDiagnosticType from "Common/Types/NetworkDevice/NetworkDeviceDiagnosticType";
import { NetworkDeviceMonitoringMethodUtil } from "Common/Types/NetworkDevice/NetworkDeviceMonitoringMethod";
import ObjectID from "Common/Types/ObjectID";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Link from "Common/UI/Components/Link/Link";
import Loader, { LoaderType } from "Common/UI/Components/Loader/Loader";
import WordsWithInfoTooltip from "Common/UI/Components/Tooltip/WordsWithInfoTooltip";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import useTranslateValue from "Common/UI/Utils/Translation";
import React, { FunctionComponent, ReactElement } from "react";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";
import { ErrorInSentence } from "Common/UI/Components/ErrorMessage/ErrorSentence";

export interface ComponentProps {
  networkDeviceId: ObjectID;
  /*
   * Test seam, the same one ModelTable and ModelDetail expose: the real
   * ModelAPI reads `window` at import and talks to the network, and a test
   * of "what does the drawer show while the probe works" needs neither.
   */
  modelAPI?: typeof ModelAPI | undefined;
}

const NO_PROBE_MESSAGE: string = translationKey(
  "This device has no probe assigned, so there is nothing to ping or trace it from.",
);

/*
 * A device a bound monitor reports on is polled by nothing, and its
 * Settings ask for no probe: the Polling card is locked until its
 * Monitoring Method is Probe. "Assign a probe in Settings" sent the
 * operator to a card they could not edit.
 */
const MONITOR_BACKED_NO_PROBE_MESSAGE: string = translationKey(
  "This device is checked by its bound monitor and has no probe, so there is nothing to ping or trace it from.",
);

const TONE_CLASS_NAMES: Record<PingResultTone, string> = {
  up: "text-green-700",
  down: "text-red-700",
  degraded: "text-amber-700",
};

export interface DeviceDiagnosticOutcomeProps {
  outcome: DiagnosticOutcome;
  // The device's read, for the labels a row may not carry.
  device: NetworkDevice | null;
}

/*
 * What a run came to, in words: a ping's verdict and statistics, a
 * traceroute's hops, the probe's reason it could not run, the wait that
 * ran out, or why the run could not be read. The drawer and the device
 * Overview draw a run the same way.
 */
export const DeviceDiagnosticOutcome: FunctionComponent<
  DeviceDiagnosticOutcomeProps
> = (props: DeviceDiagnosticOutcomeProps): ReactElement => {
  const { translateString } = useTranslateValue();

  type GetPingResultElementFunction = (
    row: NetworkDeviceDiagnostic,
  ) => ReactElement;

  const getPingResultElement: GetPingResultElementFunction = (
    row: NetworkDeviceDiagnostic,
  ): ReactElement => {
    if (!row.pingResult) {
      return (
        <p className="text-sm text-gray-500">
          {translateString("The probe reported no ping statistics.")}
        </p>
      );
    }

    // The row's own hostname wins: it is what the probe actually pinged.
    const summary: PingResultSummary = describePingResult(
      row.pingResult,
      row.hostname || props.device?.hostname,
    );

    return (
      <div>
        <p
          className={`text-sm font-semibold ${TONE_CLASS_NAMES[summary.tone]}`}
        >
          {translateString(summary.headline) || summary.headline}
        </p>
        <dl className="mt-2 space-y-1 text-sm text-gray-600">
          {summary.rows.map(
            (diagnosticRow: DiagnosticRow, index: number): ReactElement => {
              const label: string =
                translateString(diagnosticRow.label) || diagnosticRow.label;

              return (
                <div key={index} className="flex justify-between gap-4">
                  {/*
                   * The statistic rows carry a description; Host and Reason
                   * do not, and draw their words alone. The (i) follows the
                   * term's last word (#7348, #8044).
                   */}
                  <dt className="min-w-0">
                    <WordsWithInfoTooltip
                      text={label}
                      label={diagnosticRow.label}
                      description={diagnosticRow.description}
                    />
                  </dt>
                  <dd className="font-medium text-right break-all">
                    {diagnosticRow.isProbeMessage ? (
                      <ProbeMessageLine message={diagnosticRow.value} />
                    ) : (
                      getValueOrQuietDash(diagnosticRow.value)
                    )}
                  </dd>
                </div>
              );
            },
          )}
        </dl>
      </div>
    );
  };

  type GetTraceRouteResultElementFunction = (
    row: NetworkDeviceDiagnostic,
  ) => ReactElement;

  const getTraceRouteResultElement: GetTraceRouteResultElementFunction = (
    row: NetworkDeviceDiagnostic,
  ): ReactElement => {
    if (!row.traceRouteResult) {
      return (
        <p className="text-sm text-gray-500">
          {translateString("The probe reported no path.")}
        </p>
      );
    }

    const summary: TraceRouteSummary = describeTraceRoute(row.traceRouteResult);

    return (
      <div>
        <p className="text-sm font-semibold text-gray-900">
          {summary.headline}
        </p>
        {summary.dnsLine ? (
          <p className="mt-1 text-xs text-gray-500">
            <span className="font-medium">{translateString("DNS:")}</span>{" "}
            {summary.dnsLine}
          </p>
        ) : (
          <></>
        )}
        {/*
         * The trace's own message, as the probe stored it: OneUptime's own
         * sentence ("Traceroute could not run: ...") in the reader's words,
         * any other in a line of its own direction (#8675).
         */}
        {summary.note ? (
          <p className="mt-1 text-xs text-gray-500">
            <ProbeMessageLine message={summary.note} />
          </p>
        ) : (
          <></>
        )}
        <div className="mt-2">
          <TracerouteHopsTable hops={summary.hops} />
        </div>
      </div>
    );
  };

  const result: DiagnosticOutcome = props.outcome;

  if (result.kind === "timeout") {
    return (
      <p className="text-sm text-amber-700">
        {diagnosticTimeoutMessage(result.type, props.device?.probe?.name)}
      </p>
    );
  }

  if (result.kind === "error") {
    return (
      <p className="text-sm text-red-700">
        <ErrorInSentence
          message={
            result.message ||
            translateString("The diagnostic could not be started.")
          }
          showWhereToLook={true}
        />
      </p>
    );
  }

  if (result.kind === "failed") {
    return (
      <p className="text-sm text-red-700">
        {result.row?.statusMessage ||
          translateString("The probe could not run this diagnostic.")}
      </p>
    );
  }

  if (!result.row) {
    return <></>;
  }

  return result.type === NetworkDeviceDiagnosticType.Traceroute
    ? getTraceRouteResultElement(result.row)
    : getPingResultElement(result.row);
};

export interface DeviceDiagnosticResultProps
  extends DeviceDiagnosticOutcomeProps {
  className?: string | undefined;
}

/*
 * A run's outcome in its panel. A live region: the result lands seconds
 * after the click, when a screen-reader user's focus is still on the
 * button.
 */
export const DeviceDiagnosticResult: FunctionComponent<
  DeviceDiagnosticResultProps
> = (props: DeviceDiagnosticResultProps): ReactElement => {
  return (
    <div
      className={`rounded-md border border-gray-100 bg-gray-50 p-3 ${props.className || ""}`.trim()}
      data-testid="network-device-diagnostic-result"
      role="status"
      aria-live="polite"
    >
      <DeviceDiagnosticOutcome outcome={props.outcome} device={props.device} />
    </div>
  );
};

export interface DeviceDiagnosticWaitingProps {
  className?: string | undefined;
}

// While the probe has not answered yet.
export const DeviceDiagnosticWaiting: FunctionComponent<
  DeviceDiagnosticWaitingProps
> = (props: DeviceDiagnosticWaitingProps): ReactElement => {
  const { translateString } = useTranslateValue();

  return (
    <div
      className={`flex items-center gap-3 text-sm text-gray-500 ${props.className || ""}`.trim()}
      data-testid="network-device-diagnostic-running"
    >
      <Loader loaderType={LoaderType.Beats} size={8} />
      <span>{translateString("Waiting for the probe…")}</span>
    </div>
  );
};

export interface DeviceDiagnosticsNoProbeProps {
  networkDeviceId: ObjectID;
  device: NetworkDevice | null;
}

/*
 * A device with no probe has nothing to run from, and every press would
 * fail with the same sentence. The note says so before the click, and
 * points at where a probe is given: the Polling card for a device a probe
 * polls, its Monitoring Method for one a bound monitor reports on.
 */
export const DeviceDiagnosticsNoProbe: FunctionComponent<
  DeviceDiagnosticsNoProbeProps
> = (props: DeviceDiagnosticsNoProbeProps): ReactElement => {
  const { translateString } = useTranslateValue();

  const settingsRoute: Route = RouteUtil.populateRouteParams(
    RouteMap[PageMap.NETWORK_DEVICE_VIEW_SETTINGS] as Route,
    { modelId: props.networkDeviceId },
  );

  const isMonitorBacked: boolean =
    NetworkDeviceMonitoringMethodUtil.isMonitorBacked(
      props.device?.monitoringMethod,
    );

  const message: string = isMonitorBacked
    ? MONITOR_BACKED_NO_PROBE_MESSAGE
    : NO_PROBE_MESSAGE;

  return (
    <div
      className="rounded-md bg-gray-50 p-3 text-sm text-gray-600"
      data-testid="network-device-diagnostics-no-probe"
    >
      <p>{translateString(message) || message}</p>
      <div className="mt-2">
        <Link
          to={settingsRoute}
          className="text-sm font-medium text-indigo-600 hover:text-indigo-800"
        >
          {isMonitorBacked
            ? translateString("Switch to Probe monitoring in Settings")
            : translateString("Assign a probe in Settings")}
        </Link>
      </div>
    </div>
  );
};

/*
 * Ping / Traceroute on demand, from the device's own probe (issue #3745),
 * in the topology drawer: two buttons, the wait, and the run's outcome
 * under them. useDeviceDiagnostics runs it; the device Overview's
 * Connectivity card draws the same run with its buttons in its header.
 *
 * The device is read once per device and nothing else is requested before
 * a button is pressed - the drawer mounts this for every managed device it
 * opens, and a drawer that fired a ping on open would run one per click
 * across the map. A device with no probe gets a note pointing at Settings
 * instead of two buttons whose every press would fail with the same
 * sentence.
 */
const DeviceDiagnostics: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { translateString } = useTranslateValue();

  const diagnostics: DeviceDiagnosticsState = useDeviceDiagnostics({
    networkDeviceId: props.networkDeviceId,
    modelAPI: props.modelAPI,
  });

  type GetToolsElementFunction = () => ReactElement;

  const getToolsElement: GetToolsElementFunction = (): ReactElement => {
    return (
      <>
        <div className="flex flex-wrap items-center gap-2">
          <Button
            title="Ping"
            buttonSize={ButtonSize.Small}
            buttonStyle={ButtonStyleType.OUTLINE}
            dataTestId="network-device-diagnostic-ping"
            disabled={diagnostics.isRunning}
            onClick={() => {
              diagnostics.run(NetworkDeviceDiagnosticType.Ping);
            }}
          />
          <Button
            title="Traceroute"
            buttonSize={ButtonSize.Small}
            buttonStyle={ButtonStyleType.OUTLINE}
            dataTestId="network-device-diagnostic-traceroute"
            disabled={diagnostics.isRunning}
            onClick={() => {
              diagnostics.run(NetworkDeviceDiagnosticType.Traceroute);
            }}
          />
        </div>

        {!diagnostics.isRunning && !diagnostics.outcome ? (
          <p className="mt-2 text-xs text-gray-500">
            {translateString("Runs from this device's probe.")}
          </p>
        ) : (
          <></>
        )}

        {diagnostics.isRunning ? (
          <DeviceDiagnosticWaiting className="mt-3" />
        ) : (
          <></>
        )}

        {diagnostics.outcome ? (
          <DeviceDiagnosticResult
            className="mt-3"
            outcome={diagnostics.outcome}
            device={diagnostics.device}
          />
        ) : (
          <></>
        )}
      </>
    );
  };

  type GetBodyElementFunction = () => ReactElement;

  const getBodyElement: GetBodyElementFunction = (): ReactElement => {
    if (diagnostics.isDeviceLoading) {
      return <DetailListSkeleton fields={3} columns={1} />;
    }

    if (diagnostics.deviceError) {
      return (
        <p
          className="text-sm text-red-700"
          data-testid="network-device-diagnostics-error"
        >
          <ErrorInSentence
            message={diagnostics.deviceError}
            showWhereToLook={true}
          />
        </p>
      );
    }

    if (!diagnostics.device?.probeId) {
      return (
        <DeviceDiagnosticsNoProbe
          networkDeviceId={props.networkDeviceId}
          device={diagnostics.device}
        />
      );
    }

    return getToolsElement();
  };

  return (
    <div
      data-testid="network-device-diagnostics"
      aria-busy={diagnostics.isRunning}
    >
      {getBodyElement()}
    </div>
  );
};

export default DeviceDiagnostics;
