import "@testing-library/jest-dom";
import { afterEach, describe, expect, test } from "@jest/globals";
import { cleanup, render, RenderResult } from "@testing-library/react";
import * as React from "react";
import DnssecMonitorView from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/SummaryView/DnssecMonitorView";
import { SUMMARY_FACT_TEST_ID } from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/SummaryView/SummaryFacts";
import DnssecMonitorResponse from "../../../Types/Monitor/DnssecMonitor/DnssecMonitorResponse";
import ObjectID from "../../../Types/ObjectID";
import ProbeMonitorResponse from "../../../Types/Probe/ProbeMonitorResponse";

/*
 * https://github.com/OneUptime/oneuptime/issues/18774
 *
 * The Monitor Test Result of a DNSSEC check that failed, as one does that ran
 * out of time. It read "Zone Signed: No" and "Nameservers Consistent: Yes" of
 * a zone that the check had not read.
 */

const ZONE_FACTS: Array<string> = [
  "Chain Valid",
  "Zone Signed",
  "DS at Parent",
  "Resolver Consensus (AD)",
  "Nameservers Consistent",
];

const failedCheck: DnssecMonitorResponse = {
  isOnline: false,
  responseTimeInMs: 1200,
  failureCause:
    "DNSSEC check did not finish within its overall budget of 1200ms.",
  domainName: "example.com",
  isTimeout: true,
  isZoneSigned: false,
  dnskeys: [],
  parentDsRecords: [],
  isParentDsPresent: false,
  rrsigs: [],
  resolverChecks: [
    {
      resolver: "192.0.2.53",
      adFlag: false,
      servfailWhenValidating: false,
      error: "DNS transport error: DNS UDP query timed out",
    },
  ],
  resolverConsensusAd: false,
  nameserverChecks: [],
  isNameserverConsistent: true,
  isChainValid: false,
};

type RenderViewFunction = (response: DnssecMonitorResponse) => RenderResult;

const renderView: RenderViewFunction = (
  response: DnssecMonitorResponse,
): RenderResult => {
  return render(
    <DnssecMonitorView
      probeMonitorResponse={
        {
          projectId: ObjectID.generate(),
          monitorStepId: ObjectID.generate(),
          monitorId: ObjectID.generate(),
          probeId: ObjectID.generate(),
          isOnline: response.isOnline,
          failureCause: response.failureCause,
          monitoredAt: new Date("2026-12-25T12:00:00.000Z"),
          dnssecResponse: response,
        } as ProbeMonitorResponse
      }
      probeName="Probe 1"
    />,
  );
};

type FactsOfZoneFunction = (view: RenderResult) => Array<string>;

// What the view says of the zone, a fact after the other: "Zone SignedYes".
const factsOfZone: FactsOfZoneFunction = (
  view: RenderResult,
): Array<string> => {
  const facts: Array<string> = view
    .getAllByTestId(SUMMARY_FACT_TEST_ID)
    .map((fact: HTMLElement) => {
      return fact.textContent || "";
    });

  return ZONE_FACTS.map((title: string) => {
    return (
      facts.find((fact: string) => {
        return fact.startsWith(title);
      }) || `${title} is not there`
    );
  });
};

describe("the summary of a DNSSEC check", () => {
  afterEach(() => {
    cleanup();
  });

  test("says nothing of a zone that a failed check has not read, and why it failed", () => {
    const view: RenderResult = renderView(failedCheck);

    for (const fact of factsOfZone(view)) {
      expect(fact).not.toMatch(/(Yes|No|is not there)$/);
    }

    expect(view.getByText(failedCheck.failureCause)).toBeInTheDocument();
    // Who was asked, and did not answer.
    expect(view.getByText("192.0.2.53")).toBeInTheDocument();
  });

  test("says what a zone lacks that the check has read", () => {
    const view: RenderResult = renderView({
      ...failedCheck,
      isOnline: true,
      isTimeout: false,
      failureCause: "DNSSEC chain validation failed.",
      isZoneSigned: true,
    });

    expect(factsOfZone(view)).toEqual([
      "Chain ValidNo",
      "Zone SignedYes",
      "DS at ParentNo",
      "Resolver Consensus (AD)No",
      "Nameservers ConsistentYes",
    ]);
  });
});
