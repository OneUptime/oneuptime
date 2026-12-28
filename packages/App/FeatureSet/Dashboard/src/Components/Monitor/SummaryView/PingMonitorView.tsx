import OneUptimeDate from "Common/Types/Date";
import PingMonitorResponse from "Common/Types/Monitor/PingMonitor/PingMonitorResponse";
import ProbeAttempt from "Common/Types/Probe/ProbeAttempt";
import ProbeMonitorResponse from "Common/Types/Probe/ProbeMonitorResponse";
import { translationKey } from "Common/Types/Translator";
import HostAddressUtil from "Common/Utils/HostAddressUtil";
import { composedValue, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { formatPercent } from "../../NetworkDevice/DeviceDiagnosticsViewModel";
import { formatMilliseconds } from "../../../Utils/Milliseconds";
import React, { FunctionComponent, ReactElement } from "react";
import NetworkPathView from "./NetworkPathView";
import PingFallbackFacts from "./PingFallbackFacts";
import ProbeAttemptsView from "./ProbeAttemptsView";
import SummaryErrorFacts from "./SummaryErrorFacts";
import { SummaryFact, SummaryFacts, SummaryView } from "./SummaryFacts";

export interface ComponentProps {
  probeMonitorResponse: ProbeMonitorResponse;
  probeName?: string | undefined;
}

const PingMonitorView: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  let responseTimeInMs: number =
    props.probeMonitorResponse?.responseTimeInMs || 0;

  if (responseTimeInMs > 0) {
    responseTimeInMs = Math.round(responseTimeInMs);
  }

  const pingResponse: PingMonitorResponse | undefined =
    props.probeMonitorResponse.pingResponse;

  const probeAttempts: Array<ProbeAttempt> =
    props.probeMonitorResponse.probeAttempts || [];
  const totalAttempts: number =
    props.probeMonitorResponse.totalAttempts ?? probeAttempts.length;
  const hadRetries: boolean = totalAttempts > 1;

  const isOnline: boolean | undefined = props.probeMonitorResponse.isOnline;
  let status: string = isOnline
    ? translationKey("Online")
    : translationKey("Offline");

  // A probe that cannot ping may have heard nothing of the host (#17751).
  if (isOnline === undefined && props.probeMonitorResponse.pingFallback) {
    status = translationKey("Unknown");
  }

  return (
    <SummaryView dataTestId="ping-monitor-summary">
      <SummaryFacts>
        <SummaryFact
          isWide={true}
          readsLeftToRight={true}
          title="Hostname or IP address"
          value={HostAddressUtil.formatHostAndPort({
            host:
              props.probeMonitorResponse.monitorDestination?.toString() || "",
            port: props.probeMonitorResponse.monitorDestinationPort?.toString(),
          })}
        />
        <SummaryFact title="Probe" value={props.probeName} />
        <SummaryFact
          title="Status"
          value={translator.translateTemplate(status)}
        />
        <SummaryFact
          title="Response Time (in ms)"
          value={
            responseTimeInMs
              ? formatMilliseconds(translator, responseTimeInMs)
              : undefined
          }
        />
        <SummaryFact
          title="Monitored At"
          value={
            props.probeMonitorResponse?.monitoredAt
              ? OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
                  props.probeMonitorResponse.monitoredAt,
                )
              : undefined
          }
        />
      </SummaryFacts>

      <SummaryErrorFacts probeMonitorResponse={props.probeMonitorResponse} />

      {/*
       * A probe that cannot ping checked it over TCP port 80: says so, and
       * why (#12955).
       */}
      <PingFallbackFacts probeMonitorResponse={props.probeMonitorResponse} />

      {pingResponse && (
        <SummaryFacts dataTestId="ping-monitor-packet-facts">
          {/*
           * The share and the pair in the sentence's digits, as a device's
           * ping drawer says it: "۴۰٪ (۳/۵ دریافت‌شده)" in Persian.
           */}
          <SummaryFact
            title="Packet Loss"
            value={translator.translateTemplate(
              "{{percent}} ({{received}}/{{sent}} received)",
              {
                percent: composedValue((sentence: Translator): string => {
                  return formatPercent(
                    pingResponse.packetLossPercent,
                    sentence.language,
                  );
                }),
                received: composedValue((sentence: Translator): string => {
                  return sentence.formatNumber(pingResponse.packetsReceived);
                }),
                sent: composedValue((sentence: Translator): string => {
                  return sentence.formatNumber(pingResponse.packetsSent);
                }),
              },
            )}
          />
          <SummaryFact
            title="Jitter"
            value={
              pingResponse.jitterInMs !== undefined
                ? formatMilliseconds(translator, pingResponse.jitterInMs)
                : undefined
            }
          />
          <SummaryFact
            title="Min RTT"
            value={
              pingResponse.minRoundTripTimeInMs !== undefined
                ? formatMilliseconds(
                    translator,
                    pingResponse.minRoundTripTimeInMs,
                  )
                : undefined
            }
          />
          <SummaryFact
            title="Max RTT"
            value={
              pingResponse.maxRoundTripTimeInMs !== undefined
                ? formatMilliseconds(
                    translator,
                    pingResponse.maxRoundTripTimeInMs,
                  )
                : undefined
            }
          />
        </SummaryFacts>
      )}

      {props.probeMonitorResponse.networkPathTrace && (
        <NetworkPathView
          networkPathTrace={props.probeMonitorResponse.networkPathTrace}
        />
      )}

      {hadRetries && (
        <ProbeAttemptsView
          attempts={probeAttempts}
          totalAttempts={totalAttempts}
        />
      )}
    </SummaryView>
  );
};

export default PingMonitorView;
