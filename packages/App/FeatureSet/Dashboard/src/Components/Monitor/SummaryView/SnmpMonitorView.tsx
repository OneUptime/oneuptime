import OneUptimeDate from "Common/Types/Date";
import PingMonitorResponse from "Common/Types/Monitor/PingMonitor/PingMonitorResponse";
import ProbeAttempt from "Common/Types/Probe/ProbeAttempt";
import ProbeMonitorResponse from "Common/Types/Probe/ProbeMonitorResponse";
import { translationKey } from "Common/Types/Translator";
import SnmpMonitorResponse, {
  SnmpOidResponse,
} from "Common/Types/Monitor/SnmpMonitor/SnmpMonitorResponse";
import React, { Fragment, FunctionComponent, ReactElement } from "react";
import useResizableColumns, {
  ResizableColumns,
} from "Common/UI/Components/Table/ColumnResize/useResizableColumns";
import ResizableHeaderCell from "Common/UI/Components/Table/ColumnResize/ResizableHeaderCell";
import { ColumnWidthKind } from "Common/UI/Components/Table/ColumnResize/ColumnWidths";
import PingFallbackFacts from "./PingFallbackFacts";
import ProbeAttemptsView from "./ProbeAttemptsView";
import ProbeMessageLine from "./ProbeMessageLine";
import SnmpInterfacesView from "./SnmpInterfacesView";
import {
  SUMMARY_TABLE_FRAME_CLASS_NAME,
  SUMMARY_TABLE_TEXT_CLASS_NAME,
  SUMMARY_TABLE_VALUE_CLASS_NAME,
  SummaryFact,
  SummaryFacts,
  SummaryView,
} from "./SummaryFacts";
import { composedValue, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { formatPercent } from "../../NetworkDevice/DeviceDiagnosticsViewModel";
import { formatMilliseconds } from "../../../Utils/Milliseconds";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";

export interface ComponentProps {
  probeMonitorResponse: ProbeMonitorResponse;
  probeName?: string | undefined;
}

/*
 * An OID that may wrap after any of its dots, and only there: a long one
 * breaks at a dot rather than inside a number (or not at all, which left
 * the value beside it a sliver of the table), and still copies whole.
 */
export const OidBreakingAtDots: FunctionComponent<{ oid: string }> = (props: {
  oid: string;
}): ReactElement => {
  const parts: Array<string> = props.oid.split(".");

  return (
    <>
      {parts.map((part: string, index: number): ReactElement => {
        return (
          <Fragment key={index}>
            {part}
            {index < parts.length - 1 ? (
              <>
                .<wbr />
              </>
            ) : (
              <></>
            )}
          </Fragment>
        );
      })}
    </>
  );
};

const SnmpMonitorView: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const snmpResponse: SnmpMonitorResponse | undefined =
    props.probeMonitorResponse?.snmpResponse;
  const pingResponse: PingMonitorResponse | undefined =
    props.probeMonitorResponse?.pingResponse;

  /*
   * The values' columns as wide as a person makes them (Common's
   * Table/ColumnResize): an OID, a name or a value gives way, a type never.
   */
  const valueColumns: ResizableColumns = useResizableColumns({
    tableKey: "snmp-monitor-values-table",
    columns: [
      { id: "oid", cellNumber: 1 },
      { id: "name", cellNumber: 2 },
      { id: "value", cellNumber: 3 },
      { id: "type", cellNumber: 4 },
    ],
  });

  const isOnline: boolean | undefined = props.probeMonitorResponse.isOnline;
  let status: string = isOnline
    ? translationKey("Online")
    : translationKey("Offline");

  // A probe that cannot ping may have heard nothing of the device (#17751).
  if (isOnline === undefined && props.probeMonitorResponse.pingFallback) {
    status = translationKey("Unknown");
  }

  let responseTimeInMs: number = snmpResponse?.responseTimeInMs || 0;

  if (responseTimeInMs > 0) {
    responseTimeInMs = Math.round(responseTimeInMs);
  }

  /*
   * Mirrors SnmpMonitorCriteria.isIcmpReachable: the probe's own ping verdict
   * when present, otherwise packet loss short of 100%.
   */
  const isPingReachable: boolean | undefined = pingResponse
    ? typeof pingResponse.isReachable === "boolean"
      ? pingResponse.isReachable
      : typeof pingResponse.packetLossPercent === "number" &&
        pingResponse.packetLossPercent < 100
    : undefined;

  const topLevelFailureCause: string = (
    props.probeMonitorResponse.failureCause || ""
  ).trim();
  const pingFailureCause: string = (pingResponse?.failureCause || "").trim();
  const showPingError: boolean = Boolean(
    pingFailureCause && pingFailureCause !== topLevelFailureCause,
  );

  const probeAttempts: Array<ProbeAttempt> =
    props.probeMonitorResponse.probeAttempts || [];
  const totalAttempts: number =
    props.probeMonitorResponse.totalAttempts ?? probeAttempts.length;
  const hadRetries: boolean = totalAttempts > 1;

  const pingPacketLossValue: string | undefined =
    pingResponse &&
    typeof pingResponse.packetLossPercent === "number" &&
    Number.isFinite(pingResponse.packetLossPercent)
      ? pingResponse.packetsSent > 0
        ? translator.translateTemplate(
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
          )
        : formatPercent(pingResponse.packetLossPercent, translator.language)
      : undefined;

  return (
    <SummaryView dataTestId="snmp-monitor-summary">
      <SummaryFacts>
        <SummaryFact title="Probe" value={props.probeName} />
        <SummaryFact
          title="Status"
          value={translator.translateTemplate(status)}
        />
        <SummaryFact
          title="Response Time"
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
        {props.probeMonitorResponse.failureCause ? (
          <SummaryFact
            isWide={true}
            title="Error"
            value={
              <ProbeMessageLine
                message={props.probeMonitorResponse.failureCause.toString()}
              />
            }
          />
        ) : (
          <></>
        )}
      </SummaryFacts>

      {/* Its probe cannot ping it: says so, and why (#17751). */}
      <PingFallbackFacts probeMonitorResponse={props.probeMonitorResponse} />

      {pingResponse && (
        <SummaryFacts dataTestId="snmp-monitor-ping-facts">
          <SummaryFact
            title="ICMP Reachability"
            value={translator.translateTemplate(
              isPingReachable ? "Reachable" : "Unreachable",
            )}
          />
          <SummaryFact
            title="ICMP Response Time"
            value={
              isPingReachable &&
              typeof pingResponse.avgRoundTripTimeInMs === "number" &&
              Number.isFinite(pingResponse.avgRoundTripTimeInMs)
                ? formatMilliseconds(
                    translator,
                    pingResponse.avgRoundTripTimeInMs,
                  )
                : undefined
            }
          />
          <SummaryFact title="Packet Loss" value={pingPacketLossValue} />
          {showPingError ? (
            <SummaryFact
              isWide={true}
              title="Ping Error"
              value={<ProbeMessageLine message={pingFailureCause} />}
            />
          ) : (
            <></>
          )}
        </SummaryFacts>
      )}

      {(snmpResponse?.interfaces || snmpResponse?.interfaceWalkFailure) && (
        <SnmpInterfacesView
          interfaces={snmpResponse?.interfaces || []}
          interfaceWalkFailure={snmpResponse?.interfaceWalkFailure}
        />
      )}

      {/* OID Responses Section */}
      {snmpResponse?.oidResponses && snmpResponse.oidResponses.length > 0 && (
        <div className="space-y-3">
          <h3 className="text-sm font-medium text-gray-700">
            {translator.translateText("OID Responses")}
          </h3>
          <div className={SUMMARY_TABLE_FRAME_CLASS_NAME}>
            {valueColumns.styles}
            <table
              className={`${valueColumns.getTableWidthClassName("min-w-full")} divide-y divide-gray-200`}
              {...valueColumns.tableAttributes}
            >
              <thead className="bg-gray-50">
                <tr>
                  <ResizableHeaderCell
                    className="px-4 py-2 text-left text-xs font-medium text-gray-500 uppercase tracking-wider"
                    resize={valueColumns.getResize(
                      "oid",
                      translator.translateText("OID") || "OID",
                      ColumnWidthKind.Text,
                    )}
                  >
                    <span>{translator.translateText("OID")}</span>
                  </ResizableHeaderCell>
                  <ResizableHeaderCell
                    className="px-4 py-2 text-left text-xs font-medium text-gray-500 uppercase tracking-wider"
                    resize={valueColumns.getResize(
                      "name",
                      translator.translateText("Name") || "Name",
                      ColumnWidthKind.Name,
                    )}
                  >
                    <span>{translator.translateText("Name")}</span>
                  </ResizableHeaderCell>
                  <ResizableHeaderCell
                    className="px-4 py-2 text-left text-xs font-medium text-gray-500 uppercase tracking-wider"
                    resize={valueColumns.getResize(
                      "value",
                      translator.translateText("Value") || "Value",
                      ColumnWidthKind.Prose,
                    )}
                  >
                    <span>{translator.translateText("Value")}</span>
                  </ResizableHeaderCell>
                  <ResizableHeaderCell
                    className="px-4 py-2 text-left text-xs font-medium text-gray-500 uppercase tracking-wider"
                    resize={valueColumns.getResize(
                      "type",
                      translator.translateText("Type") || "Type",
                      ColumnWidthKind.Whole,
                    )}
                  >
                    <span>{translator.translateText("Type")}</span>
                  </ResizableHeaderCell>
                </tr>
              </thead>
              <tbody className="bg-white divide-y divide-gray-200">
                {snmpResponse.oidResponses.map(
                  (oidResponse: SnmpOidResponse, index: number) => {
                    return (
                      <tr key={index}>
                        <td
                          className={`px-4 py-2 text-sm text-gray-900 font-mono ${SUMMARY_TABLE_TEXT_CLASS_NAME}`}
                        >
                          <OidBreakingAtDots oid={oidResponse.oid} />
                        </td>
                        <td className="px-4 py-2 text-sm text-gray-500">
                          {oidResponse.name || <TableEmptyValue />}
                        </td>
                        <td
                          className={`px-4 py-2 text-sm text-gray-900 ${SUMMARY_TABLE_VALUE_CLASS_NAME}`}
                        >
                          {oidResponse.value !== null ? (
                            String(oidResponse.value)
                          ) : (
                            <TableEmptyValue />
                          )}
                        </td>
                        <td className="px-4 py-2 text-sm text-gray-500">
                          {oidResponse.type}
                        </td>
                      </tr>
                    );
                  },
                )}
              </tbody>
            </table>
          </div>
        </div>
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

export default SnmpMonitorView;
