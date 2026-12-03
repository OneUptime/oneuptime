import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * WHAT THE TWO WORKFLOW RUN LISTS SAY THEY COVER (issue #12500): Workflows >
 * Runs, every run of the project's workflows, and a workflow's own Runs
 * tab. Neither filters by date: each shows every run the server still
 * keeps. OneUptime Cloud (billing on) deletes a run after 30 days, so there
 * the lists cover the last 30 days. A self-hosted server keeps runs as long
 * as it keeps run logs - 90 days unless its admin chose another length, or
 * forever, under Admin Dashboard > Settings > Data Retention (#12202) - a
 * setting a project's members cannot read, so there the lists say that,
 * and no number of days.
 *
 * Every string is a whole sentence, wrapped in translationKey() and worded
 * in each of the Dashboard's locale files.
 */

export interface WorkflowRunListCopy {
  description: string;
  noItemsMessage: string;
}

// Workflows > Runs: every run of every workflow in the project.
export const getProjectWorkflowRunListCopy: (
  isBillingEnabled: boolean,
) => WorkflowRunListCopy = (isBillingEnabled: boolean): WorkflowRunListCopy => {
  if (isBillingEnabled) {
    return {
      description: translationKey(
        "Every run of every workflow in this project, from the last 30 days.",
      ),
      noItemsMessage: translationKey(
        "Looks like no workflow ran so far in the last 30 days.",
      ),
    };
  }

  return {
    description: translationKey(
      "Every run of every workflow in this project, for as long as this server keeps run logs.",
    ),
    noItemsMessage: translationKey(
      "Looks like no workflow ran in the time this server keeps run logs.",
    ),
  };
};

// A workflow's Runs tab: every run of that workflow.
export const getWorkflowRunListCopy: (
  isBillingEnabled: boolean,
) => WorkflowRunListCopy = (isBillingEnabled: boolean): WorkflowRunListCopy => {
  if (isBillingEnabled) {
    return {
      description: translationKey(
        "Every run of this workflow, from the last 30 days.",
      ),
      noItemsMessage: translationKey(
        "Looks like this workflow did not run so far in the last 30 days.",
      ),
    };
  }

  return {
    description: translationKey(
      "Every run of this workflow, for as long as this server keeps run logs.",
    ),
    noItemsMessage: translationKey(
      "Looks like this workflow did not run in the time this server keeps run logs.",
    ),
  };
};
