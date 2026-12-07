import PingFallback, {
  PingFallbackCause,
  PingFallbackUtil,
} from "Common/Types/Probe/PingFallback";
import ProbeMonitorResponse from "Common/Types/Probe/ProbeMonitorResponse";
import { translationKey } from "Common/Types/Translator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";
import ProbeMessageLine from "./ProbeMessageLine";
import { SummaryFact, SummaryFacts } from "./SummaryFacts";

/*
 * A PING CHECKED OVER TCP PORT 80, ON THE MONITOR'S LATEST RESULT (#12955).
 *
 * A probe that cannot send ICMP pings checks Ping and IP monitors with a
 * TCP connection to port 80. A router or a database server answers pings
 * but has nothing on port 80, so it reads Offline - and nothing said why.
 * The probe marks such a result (ProbeMonitorResponse.pingFallback), and
 * the result says: checked with a TCP connection to port 80, not a ping,
 * what the probe's ICMP self-check found, as the probe wrote it, and how to
 * give it back its pings - the words of OneUptime Health's finding for a
 * probe that cannot ping. Nothing for a real ping, or a result of a probe
 * from before it said.
 */

export const PING_FALLBACK_FACTS_TEST_ID: string = "ping-monitor-fallback";
export const PING_FALLBACK_REASON_TEST_ID: string =
  "ping-monitor-fallback-reason";

export const PING_FALLBACK_COPY: {
  title: string;
  checkedWith: string;
  fix: Record<PingFallbackCause, string>;
} = {
  title: translationKey("Checked With"),
  checkedWith: translationKey(
    "A TCP connection to port {{port}}, not a ping: this probe cannot send ICMP pings. A host that answers pings but has nothing on port {{port}} reads Offline.",
  ),
  fix: {
    [PingFallbackCause.NoIcmpOnProbe]: translationKey(
      "Grant CAP_NET_RAW or set net.ipv4.ping_group_range on the probe container so ping monitors use native ICMP.",
    ),
    [PingFallbackCause.IcmpBlockedOutbound]: translationKey(
      "ICMP is blocked on the probe's network. Allow outbound ICMP from the probe so ping monitors use native ICMP.",
    ),
  },
};

export interface ComponentProps {
  probeMonitorResponse: ProbeMonitorResponse;
}

const PingFallbackFacts: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const pingFallback: PingFallback | undefined = PingFallbackUtil.read(
    props.probeMonitorResponse.pingFallback,
  );

  if (!pingFallback) {
    return <></>;
  }

  return (
    <SummaryFacts dataTestId={PING_FALLBACK_FACTS_TEST_ID}>
      <SummaryFact
        isWide={true}
        title={PING_FALLBACK_COPY.title}
        value={
          <div className="space-y-1">
            <p>
              {translator.translateTemplate(PING_FALLBACK_COPY.checkedWith, {
                // A port is a number in no language's digits: 80, as typed.
                port: String(pingFallback.port),
              })}
            </p>
            {pingFallback.reason ? (
              <ProbeMessageLine
                message={pingFallback.reason}
                dataTestId={PING_FALLBACK_REASON_TEST_ID}
              />
            ) : (
              <></>
            )}
            <p>
              {translator.translateText(
                PING_FALLBACK_COPY.fix[pingFallback.cause],
              )}
            </p>
          </div>
        }
      />
    </SummaryFacts>
  );
};

export default PingFallbackFacts;
