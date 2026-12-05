import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import ObjectID from "Common/Types/ObjectID";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import OneUptimeDate from "Common/Types/Date";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import LocalTable from "Common/UI/Components/Table/LocalTable";
import User from "Common/Models/DatabaseModels/User";
import FieldType from "Common/UI/Components/Types/FieldType";
import UserElement from "../../User/User";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import Card from "Common/UI/Components/Card/Card";
import RangeStartAndEndDateView from "Common/UI/Components/Date/RangeStartAndEndDateView";
import RangeStartAndEndDateTime, {
  RangeStartAndEndDateTimeUtil,
} from "Common/Types/Time/RangeStartAndEndDateTime";
import TimeRange from "Common/Types/Time/TimeRange";
import BaseAPI from "Common/UI/Utils/API/API";
import OnCallTimeByUserApi, { OnCallTimeOfUser } from "./OnCallTimeByUserApi";

export interface ComponentProps {
  projectId: ObjectID;
}

export interface TableDataItem {
  user: User;
  totalTimeInMinutesOnCall: number;
}

const OnCallPolicyLogTable: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const [startAndEndDate, setStartAndEndDate] =
    useState<RangeStartAndEndDateTime>({
      range: TimeRange.PAST_ONE_MONTH,
    });

  const [error, setError] = React.useState<string | null>(null);
  const [loading, setLoading] = React.useState<boolean>(false);
  const [tableDataItems, setTableDataItems] = React.useState<TableDataItem[]>(
    [],
  );

  const loadItems: PromiseVoidFunction = async () => {
    setLoading(true);
    setError(null);
    try {
      const pickedStartAndEndDate: InBetween<Date> =
        RangeStartAndEndDateTimeUtil.getStartAndEndDate(startAndEndDate);

      /*
       * Each person's time on call in the range, added up on the server
       * (#12444): each stint cut to the range, one still going on counted up
       * to now, overlapping stints counted once. One entry a person, where
       * the page read every stint of the range, each joined to its person,
       * to add them up here.
       */
      const minutesByUser: Array<OnCallTimeOfUser> =
        await OnCallTimeByUserApi.fetchMinutesByUser({
          projectId: props.projectId,
          range: {
            startsAt: pickedStartAndEndDate.startValue,
            endsAt: pickedStartAndEndDate.endValue,
          },
        });

      setTableDataItems(
        minutesByUser.map((entry: OnCallTimeOfUser): TableDataItem => {
          return {
            user: entry.user,
            totalTimeInMinutesOnCall: entry.minutes,
          };
        }),
      );
    } catch (error: unknown) {
      setError(BaseAPI.getFriendlyErrorMessage(error as Error));
    }
    setLoading(false);
  };

  /*
   * On open, and again for each range picked: an effect runs on mount too,
   * so the report is read once as it opens (it was read twice, #12444).
   */
  useEffect(() => {
    loadItems().catch((error: Error) => {
      setError(error.message);
    });
  }, [startAndEndDate]);

  if (error) {
    return <ErrorMessage message={error} />;
  }

  if (loading) {
    return <PageSkeleton />;
  }

  return (
    <div>
      <Card
        title={"On-Call Time Log for Users"}
        description={"This table shows the time logs for users on call duty."}
        rightElement={
          <RangeStartAndEndDateView
            dashboardStartAndEndDate={startAndEndDate}
            onChange={(startAndEndDate: RangeStartAndEndDateTime) => {
              setStartAndEndDate(startAndEndDate);
            }}
          />
        }
      >
        <LocalTable
          singularLabel="On-Call Policy Time Log"
          pluralLabel="On-Call Policy Time Logs"
          data={tableDataItems}
          id="on-call-policy-log-table"
          columns={[
            {
              title: "User",
              type: FieldType.Element,
              key: "user",
              getElement: (item: TableDataItem) => {
                return <UserElement user={item.user} />;
              },
            },
            {
              title: "Time user was on call",
              type: FieldType.Minutes,
              key: "totalTimeInMinutesOnCall",
              getElement: (item: TableDataItem) => {
                return (
                  <span>
                    {OneUptimeDate.getHoursAndMinutesFromMinutes(
                      item.totalTimeInMinutesOnCall,
                    )}
                  </span>
                );
              },
            },
          ]}
        />
      </Card>
    </div>
  );
};

export default OnCallPolicyLogTable;
