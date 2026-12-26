import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import {
  readUndeliveredReport,
  UndeliveredReport,
} from "Common/Types/StatusPage/UndeliveredReport";
import Timezone from "Common/Types/Timezone";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import ErrorLine from "Common/UI/Components/ErrorMessage/ErrorLine";
import ErrorSentence from "Common/UI/Components/ErrorMessage/ErrorSentence";
import { STATUS_PAGE_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import {
  STATUS_PAGE_UNDELIVERED_REPORT_TEST_ID,
  StatusPageReportsCopy,
} from "./StatusPageReportsCopy";

export interface ComponentProps {
  statusPageId: ObjectID;
  // The timezone the card writes its dates in.
  timezone: Timezone;
}

/*
 * On the Email Reports card, above the schedule: the last report that did
 * not reach every subscriber, why, and whether OneUptime still tries
 * (#17781). Nothing while every report reached all of them.
 */
const StatusPageUndeliveredReport: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [report, setReport] = useState<UndeliveredReport | null>(null);
  const [error, setError] = useState<string>("");

  const statusPageIdString: string = props.statusPageId.toString();

  useEffect(() => {
    // An answer for a page the card has moved on from is dropped.
    let isCurrent: boolean = true;

    const read: () => Promise<void> = async (): Promise<void> => {
      try {
        const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
          await API.get<JSONObject>({
            url: URL.fromString(STATUS_PAGE_API_URL.toString()).addRoute(
              `/undelivered-report/${statusPageIdString}`,
            ),
            headers: ModelAPI.getCommonHeaders(),
          });

        if (response instanceof HTTPErrorResponse) {
          throw response;
        }

        if (isCurrent) {
          setReport(readUndeliveredReport(response.data));
        }
      } catch (err) {
        if (isCurrent) {
          setError(API.getFriendlyMessage(err));
        }
      }
    };

    setReport(null);
    setError("");
    void read();

    return () => {
      isCurrent = false;
    };
  }, [statusPageIdString]);

  if (error) {
    return (
      <p
        className="mb-4 text-sm text-gray-500"
        data-testid={STATUS_PAGE_UNDELIVERED_REPORT_TEST_ID}
      >
        <ErrorSentence
          template={StatusPageReportsCopy.undeliveredUnknown}
          error={error}
        />
      </p>
    );
  }

  if (!report) {
    return <></>;
  }

  return (
    <Alert
      type={AlertType.WARNING}
      className="mb-4"
      dataTestId={STATUS_PAGE_UNDELIVERED_REPORT_TEST_ID}
      strongTitle={StatusPageReportsCopy.undeliveredTitle}
      title={
        <div className="space-y-1">
          <p>
            {translator.translateTemplate(
              report.isGivenUp
                ? StatusPageReportsCopy.undeliveredGivenUp
                : StatusPageReportsCopy.undeliveredTriedAgain,
              {
                date: OneUptimeDate.getDateAsFormattedStringInTimezone({
                  date: OneUptimeDate.fromString(report.dueAt),
                  timezone: props.timezone,
                  showWeekday: true,
                }),
              },
            )}
          </p>
          <ErrorLine message={report.problem} />
        </div>
      }
    />
  );
};

export default StatusPageUndeliveredReport;
