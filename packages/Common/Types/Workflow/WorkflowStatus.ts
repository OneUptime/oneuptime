enum WorkflowStatus {
  Scheduled = "Scheduled",
  Running = "Running",
  Waiting = "Waiting",
  Success = "Success",
  Error = "Error",
  Timeout = "Timeout",
  WorkflowCountExceeded = "Workflow Count Exceeded",
  /*
   * A scheduled workflow whose schedule could not be set when it was saved:
   * its cron, or a variable it names, does not resolve to a valid one. The
   * row's log says why. It is not a run, and it was written as an Error
   * before #12482.
   */
  NotScheduled = "Not Scheduled",
}

/*
 * The rows of a workflow's runs that are not runs: one refused because the
 * plan's runs were used up or the subscription is unpaid, and a schedule
 * that could not be set. Nothing was queued for either, so neither counts
 * towards the runs a plan allows in 30 days (#12482). They used to count:
 * a project at its limit whose webhooks kept firing added a row for each
 * refusal, and stayed at its limit for as long as they kept firing.
 */
export const WORKFLOW_STATUSES_THAT_ARE_NOT_RUNS: ReadonlyArray<WorkflowStatus> =
  [WorkflowStatus.WorkflowCountExceeded, WorkflowStatus.NotScheduled];

/*
 * Marks an English text as a key of the Dashboard's locales - the same
 * marker as Common/UI/Utils/TranslateTemplate's translationKey, kept here
 * so this file stays free of the UI. It returns the text unchanged.
 */
const translationKey: (text: string) => string = (text: string): string => {
  return text;
};

/*
 * A run's status in the words the dashboard shows it in. Two of them read
 * differently from their stored value: a run that worked is "Executed", and a
 * run the plan did not allow is "Execution Exceeded Current Plan". The status
 * pill, the runs' Status filter and a downloaded run all read from here, so a
 * log someone downloads says what the list they downloaded it from said. Each
 * is a key of the Dashboard's locales (its extractor reads this file as a
 * "keys" root): the pill and the filter look it up in the reader's language,
 * while a downloaded run keeps the English.
 */
const WORKFLOW_STATUS_LABELS: Record<WorkflowStatus, string> = {
  [WorkflowStatus.Scheduled]: translationKey("Scheduled"),
  [WorkflowStatus.Running]: translationKey("Running"),
  [WorkflowStatus.Waiting]: translationKey("Waiting"),
  [WorkflowStatus.Success]: translationKey("Executed"),
  [WorkflowStatus.Error]: translationKey("Error"),
  [WorkflowStatus.Timeout]: translationKey("Timeout"),
  [WorkflowStatus.WorkflowCountExceeded]: translationKey(
    "Execution Exceeded Current Plan",
  ),
  [WorkflowStatus.NotScheduled]: translationKey("Not Scheduled"),
};

export const UNKNOWN_WORKFLOW_STATUS_LABEL: string = translationKey("Unknown");

export type GetWorkflowStatusLabelFunction = (
  status: WorkflowStatus | string | null | undefined,
) => string;

export const getWorkflowStatusLabel: GetWorkflowStatusLabelFunction = (
  status: WorkflowStatus | string | null | undefined,
): string => {
  if (!status) {
    return UNKNOWN_WORKFLOW_STATUS_LABEL;
  }

  return (
    WORKFLOW_STATUS_LABELS[status as WorkflowStatus] ||
    UNKNOWN_WORKFLOW_STATUS_LABEL
  );
};

export default WorkflowStatus;
