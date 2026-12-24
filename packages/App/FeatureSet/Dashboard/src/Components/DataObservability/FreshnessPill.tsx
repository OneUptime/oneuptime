import { formatOverdue } from "./DataObservabilityFormat";
import { Gray500, Green500, Red500 } from "Common/Types/BrandColors";
import DataAssetKind from "Common/Types/DataObservability/DataAssetKind";
import {
  DataAssetFreshness,
  DataAssetFreshnessResult,
  getDataAssetFreshness,
} from "Common/Types/DataObservability/DataAssetFreshness";
import OneUptimeDate from "Common/Types/Date";
import Pill from "Common/UI/Components/Pill/Pill";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";

export interface ComponentProps {
  kind: DataAssetKind | undefined;
  // When its database last read it: empty while the database is not watched.
  lastCollectedAt: Date | undefined;
  lastChangedAt: Date | undefined;
  updateIntervalInSeconds: number | undefined;
}

// In place of a table's freshness, while nobody reads its database.
export const NotWatchedPill: FunctionComponent = (): ReactElement => {
  return (
    <Pill
      text="Not watched"
      color={Gray500}
      tooltip="Its database is not watched, or has not been read since it is watched again, so OneUptime cannot say whether the table is fresh."
    />
  );
};

/*
 * A table's freshness at a glance: Fresh in green, Late (and by how much) in
 * red, Learning in grey while OneUptime has not yet seen it change twice, Not
 * watched while nobody reads its database, and nothing for a view, which holds
 * no rows of its own.
 */
const FreshnessPill: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const result: DataAssetFreshnessResult = getDataAssetFreshness({
    kind: props.kind,
    lastCollectedAt: props.lastCollectedAt || null,
    lastChangedAt: props.lastChangedAt
      ? OneUptimeDate.fromString(props.lastChangedAt)
      : null,
    updateIntervalInSeconds: props.updateIntervalInSeconds,
    now: OneUptimeDate.getCurrentDate(),
  });

  switch (result.freshness) {
    case DataAssetFreshness.Fresh:
      return <Pill text="Fresh" color={Green500} />;
    case DataAssetFreshness.Late:
      return (
        <Pill
          text={formatOverdue(translator, result.overdueBySeconds)}
          isUserContent={true}
          color={Red500}
        />
      );
    case DataAssetFreshness.NotWatched:
      return <NotWatchedPill />;
    case DataAssetFreshness.Unknown:
      return (
        <Pill
          text="Learning"
          color={Gray500}
          tooltip="OneUptime learns how often a table changes from the changes it sees. It needs to see this one change twice."
        />
      );
    default:
      return <TableEmptyValue />;
  }
};

export default FreshnessPill;
