import { formatHealthDateTime } from "./HealthTime";
import { getFailedJobRowActions } from "../../Components/FailedJobs/FailedJobActions";
import URL from "Common/Types/API/URL";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { JSONObject } from "Common/Types/JSON";
import {
  QueueJobFailureGroup,
  QueueJobFailuresAnswer,
} from "Common/Types/InstallationHealth/QueueJobFailuresHealth";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import Card from "Common/UI/Components/Card/Card";
import ErrorSentence from "Common/UI/Components/ErrorMessage/ErrorSentence";
import Table from "Common/UI/Components/Table/Table";
import { drawsItsOwnLines } from "Common/UI/Components/Table/ColumnLineText";
import { getValueOrQuietDash } from "Common/UI/Components/Table/TableEmptyValue";
import Column from "Common/UI/Components/Table/Types/Column";
import FieldType from "Common/UI/Components/Types/FieldType";
import { APP_API_URL } from "Common/UI/Config";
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
 * THE BACKGROUND JOBS THAT FAILED IN THE LAST HOUR, on the Background Queues
 * page of every edition (#12932), above why the queues' kept jobs failed. It
 * was on the landing page, under the finding that says the same (#13558).
 *
 * Each job that failed for good, by queue and name - a job that removes
 * itself when done too, which leaves no failed job to read - with how many
 * times it failed in the last 15 minutes and the hour, when it first and
 * last did, and why it last did, under its row. Read from the count each
 * failure leaves in Valkey (GET /admin/health/job-failures), so the
 * Community Edition can say why jobs fail without the support bundle.
 * Never a job's data. The doctor's finding about failing jobs links here
 * on every edition.
 *
 * A job whose queue keeps failed jobs of it - one that does not remove
 * itself when done - can be retried or discarded from its row (#12933,
 * FailedJobActions): every failed job of it the queue keeps, however old.
 *
 * Nothing at all while no job failed in the hour; a word when the counts
 * could not be read, never that none failed.
 */

export const JOB_FAILURES_API_ROUTE: string = "/admin/health/job-failures";

export const JOB_FAILURES_COPY: {
  title: string;
  description: string;
  notChecked: string;
} = {
  title: "Background jobs that failed",
  description:
    "The background jobs that failed in the last hour, the most failures in the last 15 minutes first, and why each last failed.",
  notChecked:
    "PostgreSQL, which keeps the jobs that fail, could not be read. Check that PostgreSQL is running, then refresh.",
};

const BackgroundJobFailuresSummary: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const [answer, setAnswer] = useState<QueueJobFailuresAnswer | null>(null);
  const [error, setError] = useState<string>("");
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [refreshCount, setRefreshCount] = useState<number>(0);

  useEffect(() => {
    setIsLoading(true);

    API.get<JSONObject>({
      url: URL.fromString(APP_API_URL.toString()).addRoute(
        JOB_FAILURES_API_ROUTE,
      ),
    })
      .then((response: HTTPResponse<JSONObject> | HTTPErrorResponse) => {
        if (response instanceof HTTPErrorResponse) {
          throw response;
        }

        setAnswer(response.data as unknown as QueueJobFailuresAnswer);
        setError("");
      })
      .catch((err: unknown) => {
        setError(API.getFriendlyMessage(err));
      })
      .finally(() => {
        setIsLoading(false);
      });
  }, [refreshCount]);

  const jobs: Array<QueueJobFailureGroup> = Array.isArray(answer?.jobs)
    ? (answer?.jobs as Array<QueueJobFailureGroup>)
    : [];

  if (answer && !answer.isChecked) {
    return (
      <Card
        title={JOB_FAILURES_COPY.title}
        description={JOB_FAILURES_COPY.description}
      >
        <Alert
          type={AlertType.WARNING}
          title={translator.translateText(JOB_FAILURES_COPY.notChecked) || ""}
          dataTestId="admin-health-job-failures-not-checked"
        />
      </Card>
    );
  }

  // Nothing to say while no job failed in the hour, or before the first answer.
  if (!error && jobs.length === 0) {
    return <></>;
  }

  const columns: Array<Column<QueueJobFailureGroup>> = [
    {
      id: "job",
      key: "job",
      title: "Job",
      type: FieldType.Element,
      disableSort: true,
      // The job's name reads left to right on a line of its own, its queue's line the page's way.
      getLineText: drawsItsOwnLines,
      getElement: (job: QueueJobFailureGroup): ReactElement => {
        return (
          <div className="min-w-0">
            <p className="break-all font-mono text-sm text-gray-900" dir="ltr">
              {job.job}
            </p>
            <p className="text-xs text-gray-500">
              {translator.translateTemplate(
                "{{queue}} queue",
                { queue: job.queue },
                { setsValuesApart: true },
              )}
            </p>
          </div>
        );
      },
    },
    {
      id: "lastFifteenMinutes",
      key: "lastFifteenMinutes",
      title: "Last 15 Minutes",
      type: FieldType.Element,
      disableSort: true,
      getElement: (job: QueueJobFailureGroup): ReactElement => {
        return <span>{translator.formatNumber(job.lastFifteenMinutes)}</span>;
      },
    },
    {
      id: "lastHour",
      key: "lastHour",
      title: "Last Hour",
      type: FieldType.Element,
      disableSort: true,
      hideOnMobile: true,
      getElement: (job: QueueJobFailureGroup): ReactElement => {
        return <span>{translator.formatNumber(job.lastHour)}</span>;
      },
    },
    {
      id: "lastAt",
      key: "lastAt",
      title: "Last Failed",
      type: FieldType.Element,
      disableSort: true,
      getElement: (job: QueueJobFailureGroup): ReactElement => {
        return (
          <span className="whitespace-nowrap">
            {getValueOrQuietDash(formatHealthDateTime(job.lastAt))}
          </span>
        );
      },
    },
    {
      id: "firstAt",
      key: "firstAt",
      title: "First Failed",
      type: FieldType.Element,
      disableSort: true,
      hideBelowLargeScreen: true,
      foldInto: "lastAt",
      getElement: (job: QueueJobFailureGroup): ReactElement => {
        return (
          <span className="whitespace-nowrap">
            {getValueOrQuietDash(formatHealthDateTime(job.firstAt))}
          </span>
        );
      },
    },
    // Where the table draws each row's Retry and Discard (actionButtons, #12933).
    {
      title: "Actions",
      type: FieldType.Actions,
    },
  ];

  return (
    <Card
      title={JOB_FAILURES_COPY.title}
      description={JOB_FAILURES_COPY.description}
    >
      <Table<QueueJobFailureGroup>
        id="admin-health-job-failures"
        columnWidthsKey="admin-health-job-failures"
        data={jobs}
        columns={columns}
        singularLabel="Failed Job"
        pluralLabel="Failed Jobs"
        currentPageNumber={1}
        totalItemsCount={jobs.length}
        itemsOnPage={Math.max(jobs.length, 1)}
        disablePagination={true}
        error={error}
        isLoading={isLoading}
        noItemsMessage="No failed jobs"
        onNavigateToPage={() => {
          // Every job is on one page.
        }}
        sortBy={null}
        sortOrder={SortOrder.Ascending}
        onSortChanged={() => {
          // The server's order: the most failures in the last 15 minutes first.
        }}
        onRefreshClick={() => {
          setRefreshCount(refreshCount + 1);
        }}
        actionButtons={getFailedJobRowActions({
          translator: translator,
          onDone: (): void => {
            setRefreshCount((count: number): number => {
              return count + 1;
            });
          },
        })}
        getRowNote={(job: QueueJobFailureGroup): ReactElement | null => {
          if (!job.reason) {
            return null;
          }

          return (
            <p
              className="break-words text-xs text-red-700"
              data-testid="admin-health-job-failure-reason"
            >
              <ErrorSentence
                template="Last error: {{error}}"
                error={job.reason}
              />
            </p>
          );
        }}
      />
    </Card>
  );
};

export default BackgroundJobFailuresSummary;
