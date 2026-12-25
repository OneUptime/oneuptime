import PageMap from "../../Utils/PageMap";
import RouteMap from "../../Utils/RouteMap";
import HealthPage from "./HealthPage";
import { formatHealthDateTime } from "./HealthTime";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { Gray500, Green, Red, Yellow } from "Common/Types/BrandColors";
import Color from "Common/Types/Color";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import {
  ScheduledJobOutcome,
  ScheduledJobState,
  ScheduledJobsAnswer,
  ScheduledJobsAnswerJob,
  ScheduledJobsNotCheckedReason,
} from "Common/Types/InstallationHealth/ScheduledJobsHealth";
import { describeCronSchedule } from "Common/Utils/CronScheduleText";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import Card from "Common/UI/Components/Card/Card";
import ErrorSentence from "Common/UI/Components/ErrorMessage/ErrorSentence";
import Statusbubble from "Common/UI/Components/StatusBubble/StatusBubble";
import Table from "Common/UI/Components/Table/Table";
import { drawsItsOwnLines } from "Common/UI/Components/Table/ColumnLineText";
import TableEmptyValue, {
  getValueOrQuietDash,
} from "Common/UI/Components/Table/TableEmptyValue";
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
 * ONEUPTIME HEALTH > SCHEDULED JOBS (#12929), on every edition.
 *
 * Every scheduled job this server runs - on-call escalations, heartbeat
 * checks, retention, certificate renewal, backups - with its schedule, its
 * last run, how that ended, how long it took and how many runs in a row
 * failed, the ones that need a look first. Read from the record each run
 * leaves in PostgreSQL (GET /api/admin/health/scheduled-jobs), so it needs no
 * OpenTelemetry exporter. A job that keeps failing has its last error
 * under its row. The doctor's findings about scheduled jobs link here.
 */

// What a job's state is called, and its colour.
const STATE_LABELS: Record<ScheduledJobState, { text: string; color: Color }> =
  {
    [ScheduledJobState.NotRunning]: { text: "Not running", color: Red },
    [ScheduledJobState.Failing]: { text: "Failing", color: Red },
    [ScheduledJobState.Skipped]: { text: "Skipped", color: Yellow },
    [ScheduledJobState.NoRunYet]: { text: "No run yet", color: Gray500 },
    [ScheduledJobState.Ok]: { text: "Succeeded", color: Green },
  };

// How a job's last run ended, for a job whose state says nothing worse.
const OUTCOME_LABELS: Record<
  ScheduledJobOutcome,
  { text: string; color: Color }
> = {
  [ScheduledJobOutcome.Success]: { text: "Succeeded", color: Green },
  [ScheduledJobOutcome.Failed]: { text: "Failed", color: Yellow },
  [ScheduledJobOutcome.TimedOut]: { text: "Timed out", color: Yellow },
  [ScheduledJobOutcome.Skipped]: { text: "Skipped", color: Gray500 },
};

// Why the jobs could not be listed.
const NOT_CHECKED_WORDS: Record<ScheduledJobsNotCheckedReason, string> = {
  [ScheduledJobsNotCheckedReason.NoJobsHere]:
    "The server that answered does not run the background jobs' code, so it cannot list them. Open OneUptime Health on a server that runs every feature, such as the app.",
  [ScheduledJobsNotCheckedReason.RecordsUnreadable]:
    "PostgreSQL, which keeps the record of each run, could not be read. Check that PostgreSQL is running, then refresh.",
};

export const getScheduledJobStatus: (job: ScheduledJobsAnswerJob) => {
  text: string;
  color: Color;
} = (job: ScheduledJobsAnswerJob): { text: string; color: Color } => {
  if (job.state === ScheduledJobState.Ok && job.record?.outcome) {
    return OUTCOME_LABELS[job.record.outcome];
  }

  return STATE_LABELS[job.state];
};

// The job's schedule in the reader's words, or what runs it.
export const describeScheduledJobSchedule: (
  job: ScheduledJobsAnswerJob,
  translator: Translator,
) => string = (job: ScheduledJobsAnswerJob, translator: Translator): string => {
  if (job.dispatchedBy) {
    return translator.translateTemplate("When {{job}} finds work for it", {
      job: job.dispatchedBy,
    });
  }

  return describeCronSchedule(job.schedule, translator) || job.schedule;
};

const ScheduledJobsList: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const [answer, setAnswer] = useState<ScheduledJobsAnswer | null>(null);
  const [error, setError] = useState<string>("");
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [refreshCount, setRefreshCount] = useState<number>(0);

  useEffect(() => {
    setIsLoading(true);

    API.get<JSONObject>({
      url: URL.fromString(APP_API_URL.toString()).addRoute(
        "/admin/health/scheduled-jobs",
      ),
    })
      .then((response: HTTPResponse<JSONObject> | HTTPErrorResponse) => {
        if (response instanceof HTTPErrorResponse) {
          throw response;
        }

        setAnswer(response.data as unknown as ScheduledJobsAnswer);
        setError("");
      })
      .catch((err: unknown) => {
        setError(API.getFriendlyMessage(err));
      })
      .finally(() => {
        setIsLoading(false);
      });
  }, [refreshCount]);

  const jobs: Array<ScheduledJobsAnswerJob> = answer?.jobs || [];

  const columns: Array<Column<ScheduledJobsAnswerJob>> = [
    {
      id: "job",
      key: "name",
      title: "Job",
      type: FieldType.Element,
      disableSort: true,
      // The job's name reads left to right on a line of its own, its queue's line the page's way.
      getLineText: drawsItsOwnLines,
      getElement: (job: ScheduledJobsAnswerJob): ReactElement => {
        return (
          <div className="min-w-0">
            <p className="break-all font-mono text-sm text-gray-900" dir="ltr">
              {job.name}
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
      id: "schedule",
      key: "schedule",
      title: "Schedule",
      type: FieldType.Element,
      disableSort: true,
      hideBelowLargeScreen: true,
      foldInto: "job",
      getElement: (job: ScheduledJobsAnswerJob): ReactElement => {
        return <span>{describeScheduledJobSchedule(job, translator)}</span>;
      },
    },
    {
      id: "lastRun",
      key: null,
      title: "Last Run",
      type: FieldType.Element,
      disableSort: true,
      getElement: (job: ScheduledJobsAnswerJob): ReactElement => {
        if (!job.record?.attemptedAt) {
          return <TableEmptyValue />;
        }

        return (
          <span className="whitespace-nowrap">
            {getValueOrQuietDash(formatHealthDateTime(job.record.attemptedAt))}
          </span>
        );
      },
    },
    {
      id: "outcome",
      key: "state",
      title: "Outcome",
      type: FieldType.Element,
      disableSort: true,
      getElement: (job: ScheduledJobsAnswerJob): ReactElement => {
        const status: { text: string; color: Color } =
          getScheduledJobStatus(job);

        return (
          <Statusbubble
            text={status.text}
            color={status.color}
            shouldAnimate={false}
          />
        );
      },
    },
    {
      id: "duration",
      key: null,
      title: "Took",
      type: FieldType.Element,
      disableSort: true,
      hideOnMobile: true,
      getElement: (job: ScheduledJobsAnswerJob): ReactElement => {
        const durationMs: number | null | undefined = job.record?.durationMs;

        if (typeof durationMs !== "number") {
          return <TableEmptyValue />;
        }

        return (
          <span className="whitespace-nowrap">
            {OneUptimeDate.getHumanizedDurationFromNanoseconds({
              nanoseconds: durationMs * 1000 * 1000,
              maxParts: 2,
              translator: translator,
            })}
          </span>
        );
      },
    },
    {
      id: "failures",
      key: null,
      title: "Failures in a Row",
      type: FieldType.Element,
      disableSort: true,
      hideOnMobile: true,
      getElement: (job: ScheduledJobsAnswerJob): ReactElement => {
        return (
          <span>
            {translator.formatNumber(job.record?.failuresInARow || 0)}
          </span>
        );
      },
    },
  ];

  if (answer && !answer.isChecked) {
    return (
      <Card
        title="Scheduled jobs"
        description="Every job this server runs on a schedule, and how its last run went."
      >
        <Alert
          type={AlertType.WARNING}
          title={
            translator.translateText(
              NOT_CHECKED_WORDS[
                answer.reason || ScheduledJobsNotCheckedReason.RecordsUnreadable
              ],
            ) || ""
          }
          dataTestId="admin-health-scheduled-jobs-not-checked"
        />
      </Card>
    );
  }

  return (
    <Card
      title="Scheduled jobs"
      description="Every job this server runs on a schedule, and how its last run went. The jobs that need a look come first."
    >
      <Table<ScheduledJobsAnswerJob>
        id="admin-health-scheduled-jobs"
        columnWidthsKey="admin-health-scheduled-jobs"
        data={jobs}
        columns={columns}
        singularLabel="Scheduled Job"
        pluralLabel="Scheduled Jobs"
        currentPageNumber={1}
        totalItemsCount={jobs.length}
        itemsOnPage={Math.max(jobs.length, 1)}
        disablePagination={true}
        error={error}
        isLoading={isLoading}
        noItemsMessage="No scheduled jobs yet."
        onNavigateToPage={() => {
          // Every job is on one page.
        }}
        sortBy={null}
        sortOrder={SortOrder.Ascending}
        onSortChanged={() => {
          // The server's order: the jobs that need a look first.
        }}
        onRefreshClick={() => {
          setRefreshCount(refreshCount + 1);
        }}
        getRowNote={(job: ScheduledJobsAnswerJob): ReactElement | null => {
          if (!job.record?.error || !job.record.failuresInARow) {
            return null;
          }

          return (
            <p
              className="break-words text-xs text-red-700"
              data-testid="admin-health-scheduled-job-error"
            >
              <ErrorSentence
                template="Last error, {{time}}: {{error}}"
                values={{ time: formatHealthDateTime(job.record.failedAt) }}
                error={job.record.error}
              />
            </p>
          );
        }}
      />
    </Card>
  );
};

const HealthScheduledJobs: FunctionComponent = (): ReactElement => {
  return (
    <HealthPage
      title="Scheduled Jobs"
      currentRoute={RouteMap[PageMap.HEALTH_SCHEDULED_JOBS] as Route}
    >
      <ScheduledJobsList />
    </HealthPage>
  );
};

export default HealthScheduledJobs;
