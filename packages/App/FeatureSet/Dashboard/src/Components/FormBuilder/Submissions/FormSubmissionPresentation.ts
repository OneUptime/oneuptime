import FormsCopy from "../FormsCopy";
import PageMap from "../../../Utils/PageMap";
import FormSubmission from "Common/Models/DatabaseModels/FormSubmission";
import {
  CustomFieldFile,
  readCustomFieldFiles,
} from "Common/Types/CustomField/CustomFieldFile";
import OneUptimeDate from "Common/Types/Date";
import { EMPTY_VALUE_MARK } from "Common/Types/EmptyValueMark";
import {
  FormSubmissionAnswer,
  readFormSubmissionAnswers,
} from "Common/Types/Form/FormSubmissionAnswer";
import FormTargetType, {
  FORM_TARGET_TYPE_TEXT,
} from "Common/Types/Form/FormTargetType";
import ObjectID from "Common/Types/ObjectID";
import { LABEL_WITH_COLON } from "Common/UI/Utils/LabelWithColon";
import TableColumnsToCsv from "Common/UI/Utils/TableColumnsToCsv";
import {
  translatableTerm,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";

/*
 * How a submission is shown in the submissions tables: who sent it, and a
 * link to what it created. Pure, so the rules are tested without a table.
 */

export type GetFormSubmissionSubmitterFunction = (
  submission: FormSubmission,
) => { name: string; email: string };

// The name and email the submitter gave; empty strings for none.
export const getFormSubmissionSubmitter: GetFormSubmissionSubmitterFunction = (
  submission: FormSubmission,
): { name: string; email: string } => {
  return {
    name: (submission.submitterName || "").trim(),
    email: submission.submitterEmail
      ? submission.submitterEmail.toString()
      : "",
  };
};

/*
 * What a submission created: its stored target, or the record it links -
 * a maintenance event, then an alert - and an incident otherwise.
 */
export const getFormSubmissionTargetType: (
  submission: FormSubmission,
) => FormTargetType = (submission: FormSubmission): FormTargetType => {
  if (
    submission.targetType === FormTargetType.ScheduledMaintenance ||
    Boolean(
      submission.scheduledMaintenanceId || submission.scheduledMaintenance,
    )
  ) {
    return FormTargetType.ScheduledMaintenance;
  }

  if (
    submission.targetType === FormTargetType.Alert ||
    Boolean(submission.alertId || submission.alert)
  ) {
    return FormTargetType.Alert;
  }

  return FormTargetType.Incident;
};

/*
 * Whether the incident a submission created is one the reader may not see,
 * for a submission read with its incident selected (as the submissions
 * table reads it): the submission still names it, but the server read it
 * back without the incident - a private one, which only its owners, Project
 * Owners and Project Admins see (#9102). Shown as a private incident, with
 * no link to a page they cannot open. A maintenance event is never private.
 */
export const isFormSubmissionIncidentHidden: (
  submission: FormSubmission,
) => boolean = (submission: FormSubmission): boolean => {
  return (
    getFormSubmissionTargetType(submission) === FormTargetType.Incident &&
    Boolean(submission.incidentId) &&
    !submission.incident
  );
};

/*
 * The same for an alert: one a privacy rule made private after a form
 * created it is read back without the alert by a reader who may not see
 * it. Shown as a private alert, with no link.
 */
export const isFormSubmissionAlertHidden: (
  submission: FormSubmission,
) => boolean = (submission: FormSubmission): boolean => {
  return (
    getFormSubmissionTargetType(submission) === FormTargetType.Alert &&
    Boolean(submission.alertId) &&
    !submission.alert
  );
};

export interface FormSubmissionCreatedLink {
  id: ObjectID;
  // "INC-42", "#7".
  reference: string;
  pageMap:
    | PageMap.INCIDENT_VIEW
    | PageMap.ALERT_VIEW
    | PageMap.SCHEDULED_MAINTENANCE_VIEW;
  // "Incident", "Alert", "Scheduled Maintenance", to put before the reference.
  kindTitle: string;
}

type ReferenceFunction = (
  withPrefix: string | undefined,
  number: number | undefined,
) => string;

const getReference: ReferenceFunction = (
  withPrefix: string | undefined,
  number: number | undefined,
): string => {
  if (withPrefix) {
    return withPrefix;
  }

  return typeof number === "number" ? `#${number}` : "";
};

export type GetFormSubmissionCreatedLinkFunction = (
  submission: FormSubmission,
) => FormSubmissionCreatedLink | null;

/**
 * What the submission created, to link to: the incident, the alert or the
 * scheduled maintenance event, by its number - or null once it is deleted
 * (the link on the submission is cleared with it).
 */
export const getFormSubmissionCreatedLink: GetFormSubmissionCreatedLinkFunction =
  (submission: FormSubmission): FormSubmissionCreatedLink | null => {
    const targetType: FormTargetType = getFormSubmissionTargetType(submission);

    if (targetType === FormTargetType.ScheduledMaintenance) {
      const id: string | undefined =
        submission.scheduledMaintenance?._id?.toString() ||
        submission.scheduledMaintenanceId?.toString();

      if (!id) {
        return null;
      }

      return {
        id: new ObjectID(id),
        reference: getReference(
          submission.scheduledMaintenance?.scheduledMaintenanceNumberWithPrefix,
          submission.scheduledMaintenance?.scheduledMaintenanceNumber,
        ),
        pageMap: PageMap.SCHEDULED_MAINTENANCE_VIEW,
        kindTitle:
          FORM_TARGET_TYPE_TEXT[FormTargetType.ScheduledMaintenance].title,
      };
    }

    if (targetType === FormTargetType.Alert) {
      const id: string | undefined =
        submission.alert?._id?.toString() || submission.alertId?.toString();

      if (!id) {
        return null;
      }

      return {
        id: new ObjectID(id),
        reference: getReference(
          submission.alert?.alertNumberWithPrefix,
          submission.alert?.alertNumber,
        ),
        pageMap: PageMap.ALERT_VIEW,
        kindTitle: FORM_TARGET_TYPE_TEXT[FormTargetType.Alert].title,
      };
    }

    const id: string | undefined =
      submission.incident?._id?.toString() || submission.incidentId?.toString();

    if (!id) {
      return null;
    }

    return {
      id: new ObjectID(id),
      reference: getReference(
        submission.incident?.incidentNumberWithPrefix,
        submission.incident?.incidentNumber,
      ),
      pageMap: PageMap.INCIDENT_VIEW,
      kindTitle: FORM_TARGET_TYPE_TEXT[FormTargetType.Incident].title,
    };
  };

function getAnswerPlainText(answer: FormSubmissionAnswer): string {
  const files: Array<CustomFieldFile> = readCustomFieldFiles(answer.value);
  if (files.length > 0) {
    return files
      .map((file: CustomFieldFile): string => {
        return file.name;
      })
      .filter(Boolean)
      .join(", ");
  }

  return answer.displayValue || "";
}

function getCreatedRecordExportText(
  submission: FormSubmission,
  translator: Translator,
): string {
  if (isFormSubmissionIncidentHidden(submission)) {
    return (
      translator.translateText(FormsCopy.createdPrivate) ||
      FormsCopy.createdPrivate
    );
  }

  if (isFormSubmissionAlertHidden(submission)) {
    return (
      translator.translateText(FormsCopy.createdPrivateAlert) ||
      FormsCopy.createdPrivateAlert
    );
  }

  const created: FormSubmissionCreatedLink | null =
    getFormSubmissionCreatedLink(submission);

  if (!created) {
    return "";
  }

  const kind: string =
    translator.translateText(created.kindTitle) || created.kindTitle;

  return [kind, created.reference].filter(Boolean).join(" ");
}

/*
 * Formats a submission's metadata and answers into clean plain text for the
 * "Copy answers" button in the Answers modal.
 */
export function formatFormSubmissionAnswersForCopy(data: {
  submission: FormSubmission;
  translator: Translator;
}): string {
  const { submission, translator } = data;
  const lines: Array<string> = [];

  const submitter: { name: string; email: string } =
    getFormSubmissionSubmitter(submission);
  const submitterText: string =
    submitter.name && submitter.email
      ? `${submitter.name} <${submitter.email}>`
      : submitter.name ||
        submitter.email ||
        translator.translateText(FormsCopy.anonymous) ||
        FormsCopy.anonymous;

  const submittedByLabel: string = translator.translateTemplate(
    LABEL_WITH_COLON,
    { label: translatableTerm(FormsCopy.submittedBy) },
  );
  lines.push(`${submittedByLabel} ${submitterText}`);

  if (submission.createdAt) {
    const submittedAtLabel: string = translator.translateTemplate(
      LABEL_WITH_COLON,
      { label: translatableTerm(FormsCopy.submittedAt) },
    );
    lines.push(
      `${submittedAtLabel} ${OneUptimeDate.getDateAsLocalFormattedString(submission.createdAt)}`,
    );
  }

  const createdText: string = getCreatedRecordExportText(
    submission,
    translator,
  );
  if (createdText) {
    const createdLabel: string = translator.translateTemplate(
      LABEL_WITH_COLON,
      { label: translatableTerm(FormsCopy.created) },
    );
    lines.push(`${createdLabel} ${createdText}`);
  }

  const answers: Array<FormSubmissionAnswer> = readFormSubmissionAnswers(
    submission.answers,
  );

  if (answers.length > 0) {
    lines.push("");
    for (const answer of answers) {
      const valueText: string = getAnswerPlainText(answer) || EMPTY_VALUE_MARK;
      lines.push(`${answer.label}: ${valueText}`);
    }
  }

  return lines.join("\n");
}

/*
 * Flattens a list of form submissions and their dynamic question answers into
 * an RFC 4180 CSV string with spreadsheet-injection protection.
 */
export function buildFormSubmissionsAnswersCsv(data: {
  submissions: Array<FormSubmission>;
  translator: Translator;
}): string {
  const { submissions, translator } = data;

  interface QuestionColumn {
    fieldId: string;
    header: string;
  }

  const questionColumns: Array<QuestionColumn> = [];
  const columnByFieldId: Map<string, QuestionColumn> = new Map();
  const headerCounts: Map<string, number> = new Map();

  for (const submission of submissions) {
    const answers: Array<FormSubmissionAnswer> = readFormSubmissionAnswers(
      submission.answers,
    );

    for (const answer of answers) {
      if (columnByFieldId.has(answer.fieldId)) {
        continue;
      }

      const baseLabel: string = answer.label.trim() || answer.fieldId;
      const seenCount: number = (headerCounts.get(baseLabel) || 0) + 1;
      headerCounts.set(baseLabel, seenCount);

      const header: string =
        seenCount === 1 ? baseLabel : `${baseLabel} (${seenCount})`;
      const col: QuestionColumn = { fieldId: answer.fieldId, header };
      columnByFieldId.set(answer.fieldId, col);
      questionColumns.push(col);
    }
  }

  const encodeCell: (value: string) => string = (value: string): string => {
    return TableColumnsToCsv.escapeCsvValue(
      TableColumnsToCsv.sanitizeForCsvInjection(
        TableColumnsToCsv.withPlainSpaces(value),
      ),
    );
  };

  const fixedHeaders: Array<string> = [
    translator.translateText(FormsCopy.submittedAt) || FormsCopy.submittedAt,
    translator.translateText(FormsCopy.submitterName) ||
      FormsCopy.submitterName,
    translator.translateText(FormsCopy.submitterEmail) ||
      FormsCopy.submitterEmail,
    translator.translateText(FormsCopy.created) || FormsCopy.created,
  ];

  const headerRow: string = [
    ...fixedHeaders,
    ...questionColumns.map((col: QuestionColumn): string => {
      return col.header;
    }),
  ]
    .map(encodeCell)
    .join(",");

  const dataRows: Array<string> = submissions.map(
    (submission: FormSubmission): string => {
      const submitter: { name: string; email: string } =
        getFormSubmissionSubmitter(submission);
      const submittedAtText: string = submission.createdAt
        ? OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
            submission.createdAt,
            false,
          )
        : "";
      const createdText: string = getCreatedRecordExportText(
        submission,
        translator,
      );

      const answerMap: Map<string, string> = new Map();
      for (const answer of readFormSubmissionAnswers(submission.answers)) {
        answerMap.set(answer.fieldId, getAnswerPlainText(answer));
      }

      const rowValues: Array<string> = [
        submittedAtText,
        submitter.name,
        submitter.email,
        createdText,
        ...questionColumns.map((col: QuestionColumn): string => {
          return answerMap.get(col.fieldId) || "";
        }),
      ];

      return rowValues.map(encodeCell).join(",");
    },
  );

  return [headerRow, ...dataRows].join("\r\n");
}
