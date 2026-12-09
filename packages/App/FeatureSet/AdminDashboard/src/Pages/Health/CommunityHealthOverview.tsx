import BackgroundJobFailuresSummary from "./BackgroundJobFailuresSummary";
import ClickhouseCapacitySummary from "./ClickhouseCapacitySummary";
import MonitorOneUptimeCard from "./MonitorOneUptimeCard";
import ReceivingHistorySummary from "./ReceivingHistorySummary";
import {
  InstallationHealthFindingsState,
  isFindingListed,
  useInstallationHealthFindings,
} from "../../Utils/InstallationHealthFindings";
import VisitorAddressesSummary from "./VisitorAddressesSummary";
import { InstallationHealthFindingId } from "Common/Types/InstallationHealth/InstallationHealth";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * Whether the landing page shows the visitor-address card (#12795): not
 * while What needs attention lists the same thing, whose row then says
 * what the card would; nor while the findings are read, so the two never
 * show at once. When they could not be read, or outside the landing page,
 * the card is the one to say it.
 */
export const isVisitorAddressesCardShown: (
  state: InstallationHealthFindingsState | null,
) => boolean = (state: InstallationHealthFindingsState | null): boolean => {
  if (state && state.kind === "loading") {
    return false;
  }

  return (
    isFindingListed({
      state: state,
      findingId: InstallationHealthFindingId.SharedVisitorAddresses,
    }) !== true
  );
};

/*
 * The part of the Health landing page every edition gets, under What needs
 * attention (and, on the Enterprise Edition, its live cluster health):
 * ClickHouse capacity at a glance, and when OneUptime was not receiving and
 * the telemetry it lost in the last week (ReceivingHistorySummary, #12761).
 * Above them, only when OneUptime sees several people at one private
 * address and What needs attention does not say so already, the card that
 * says what to set (VisitorAddressesSummary), and only when background jobs
 * failed in the last hour, the card that says which and why
 * (BackgroundJobFailuresSummary, #12932). At its foot, the card that opens
 * the docs page on watching OneUptime from outside it (MonitorOneUptimeCard,
 * #12832).
 *
 * It links no other OneUptime Health page: the side menu lists every one,
 * and a grid of the same links here was a second menu (#12795).
 */
const CommunityHealthOverview: FunctionComponent = (): ReactElement => {
  const findings: InstallationHealthFindingsState | null =
    useInstallationHealthFindings();

  return (
    <div>
      {isVisitorAddressesCardShown(findings) ? (
        <VisitorAddressesSummary />
      ) : (
        <></>
      )}

      <BackgroundJobFailuresSummary />

      <ClickhouseCapacitySummary />

      <ReceivingHistorySummary />

      <MonitorOneUptimeCard />
    </div>
  );
};

export default CommunityHealthOverview;
