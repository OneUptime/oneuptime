import FormsCopy from "../FormsCopy";
import {
  buildFormSubmissionsAnswersCsv,
  formatFormSubmissionAnswersForCopy,
  FormSubmissionCreatedLink,
  getFormSubmissionCreatedLink,
  getFormSubmissionSubmitter,
  isFormSubmissionAlertHidden,
  isFormSubmissionIncidentHidden,
} from "./FormSubmissionPresentation";
import AppLink from "../../AppLink/AppLink";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import FormSubmission from "Common/Models/DatabaseModels/FormSubmission";
import Route from "Common/Types/API/Route";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import {
  CustomFieldFile,
  readCustomFieldFiles,
} from "Common/Types/CustomField/CustomFieldFile";
import OneUptimeDate from "Common/Types/Date";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import {
  FormSubmissionAnswer,
  readFormSubmissionAnswers,
} from "Common/Types/Form/FormSubmissionAnswer";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import ActionButtonSchema, {
  ActionButtonPlacement,
} from "Common/UI/Components/ActionButton/ActionButtonSchema";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import CopyTextButton from "Common/UI/Components/CopyTextButton/CopyTextButton";
import CustomFieldFileList from "Common/UI/Components/CustomFields/CustomFieldFileList";
import EmptyValue from "Common/UI/Components/Detail/EmptyValue";
import Link from "Common/UI/Components/Link/Link";
import Modal, { ModalWidth } from "Common/UI/Components/Modal/Modal";
import { DeleteConfirmation } from "Common/UI/Components/ModelTable/BaseModelTable";
import Columns from "Common/UI/Components/ModelTable/Columns";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";
import FieldType from "Common/UI/Components/Types/FieldType";
import API from "Common/UI/Utils/API/API";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "Common/UI/Utils/Project";
import TableColumnsToCsv from "Common/UI/Utils/TableColumnsToCsv";
import Toast from "Common/UI/Utils/Toast";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslateValue from "Common/UI/Utils/Translation";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useMemo,
  useState,
} from "react";

/*
 * The submissions made through one form (on the form's Submissions page) or
 * through every form (Forms > Submissions): when, who as far as they said,
 * and what each one created - linked, while it still exists. View Answers
 * shows every answer, worded as the form asked it when it was submitted,
 * with a metadata header, Copy answers, Previous/Next stepping (and arrow
 * keys), and per-form Export Answers (CSV).
 */

export interface ComponentProps {
  // One form's submissions; every form's when left out.
  formId?: ObjectID | undefined;
}

function isEditableElement(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) {
    return false;
  }

  const tag: string = target.tagName;
  if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT") {
    return true;
  }

  return Boolean(target.isContentEditable);
}

const FormSubmissionsTable: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { translateString } = useTranslateValue();
  const translator: Translator = useTranslator();

  const tx: (text: string) => string = (text: string): string => {
    return translateString(text) || text;
  };

  const [answersOf, setAnswersOf] = useState<FormSubmission | null>(null);
  const [loadedSubmissions, setLoadedSubmissions] = useState<
    Array<FormSubmission>
  >([]);
  const [isExportingCsv, setIsExportingCsv] = useState<boolean>(false);

  const isAllForms: boolean = !props.formId;

  const exportAnswersCsv: () => Promise<void> = async (): Promise<void> => {
    if (!props.formId) {
      return;
    }

    const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();
    if (!projectId) {
      return;
    }

    setIsExportingCsv(true);

    try {
      const result: ListResult<FormSubmission> =
        await ModelAPI.getList<FormSubmission>({
          modelType: FormSubmission,
          query: {
            formId: props.formId,
            projectId: projectId,
          },
          select: {
            _id: true,
            createdAt: true,
            submitterName: true,
            submitterEmail: true,
            answers: true,
            targetType: true,
            incidentId: true,
            incident: {
              _id: true,
              incidentNumber: true,
              incidentNumberWithPrefix: true,
            },
            scheduledMaintenanceId: true,
            scheduledMaintenance: {
              _id: true,
              scheduledMaintenanceNumber: true,
              scheduledMaintenanceNumberWithPrefix: true,
            },
            alertId: true,
            alert: {
              _id: true,
              alertNumber: true,
              alertNumberWithPrefix: true,
            },
          },
          sort: {
            createdAt: SortOrder.Descending,
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
        });

      const rowsToExport: Array<FormSubmission> =
        result.data.length > 0 ? result.data : loadedSubmissions;

      const csv: string = buildFormSubmissionsAnswersCsv({
        submissions: rowsToExport,
        translator,
      });

      TableColumnsToCsv.downloadCsv({
        csv,
        filename: TableColumnsToCsv.getExportFilename(
          "form-submissions-answers",
        ),
      });
    } catch (err) {
      Toast.error(API.getFriendlyMessage(err));
    } finally {
      setIsExportingCsv(false);
    }
  };

  const columns: Columns<FormSubmission> = [
    {
      field: {
        createdAt: true,
      },
      title: FormsCopy.submittedAt,
      type: FieldType.DateTime,
    },
  ];

  if (isAllForms) {
    columns.push({
      field: {
        form: {
          _id: true,
          name: true,
        },
      },
      title: "Form",
      type: FieldType.Element,
      getElement: (item: FormSubmission): ReactElement => {
        const formId: string | undefined =
          item.form?._id?.toString() || item.formId?.toString();

        if (!formId) {
          return <TableEmptyValue />;
        }

        return (
          <Link
            className="font-medium text-indigo-600 hover:text-indigo-500"
            to={RouteUtil.populateRouteParams(
              RouteMap[PageMap.FORM_VIEW] as Route,
              { modelId: new ObjectID(formId) },
            )}
          >
            {item.form?.name || formId}
          </Link>
        );
      },
      getExportValue: (item: FormSubmission): string => {
        return item.form?.name || "";
      },
    });
  }

  columns.push(
    {
      field: {
        submitterName: true,
      },
      title: FormsCopy.submittedBy,
      type: FieldType.Element,
      getElement: (item: FormSubmission): ReactElement => {
        const submitter: { name: string; email: string } =
          getFormSubmissionSubmitter(item);

        if (!submitter.name && !submitter.email) {
          return (
            <span className="text-sm text-gray-500">
              {tx(FormsCopy.anonymous)}
            </span>
          );
        }

        return (
          <div className="min-w-0 text-sm">
            {submitter.name ? (
              <p className="font-medium text-gray-900 [overflow-wrap:anywhere]">
                {submitter.name}
              </p>
            ) : (
              <></>
            )}
            {submitter.email ? (
              <p className="text-gray-500 [overflow-wrap:anywhere]">
                {submitter.email}
              </p>
            ) : (
              <></>
            )}
          </div>
        );
      },
      getExportValue: (item: FormSubmission): string => {
        const submitter: { name: string; email: string } =
          getFormSubmissionSubmitter(item);

        return [submitter.name, submitter.email].filter(Boolean).join(" ");
      },
    },
    {
      field: {
        incident: {
          _id: true,
          incidentNumber: true,
          incidentNumberWithPrefix: true,
        },
        scheduledMaintenance: {
          _id: true,
          scheduledMaintenanceNumber: true,
          scheduledMaintenanceNumberWithPrefix: true,
        },
        alert: {
          _id: true,
          alertNumber: true,
          alertNumberWithPrefix: true,
        },
      },
      title: FormsCopy.created,
      type: FieldType.Element,
      getElement: (item: FormSubmission): ReactElement => {
        if (isFormSubmissionIncidentHidden(item)) {
          return (
            <span className="text-sm text-gray-500">
              {tx(FormsCopy.createdPrivate)}
            </span>
          );
        }

        if (isFormSubmissionAlertHidden(item)) {
          return (
            <span className="text-sm text-gray-500">
              {tx(FormsCopy.createdPrivateAlert)}
            </span>
          );
        }

        const created: FormSubmissionCreatedLink | null =
          getFormSubmissionCreatedLink(item);

        if (!created) {
          return (
            <span className="text-sm text-gray-500">
              {tx(FormsCopy.createdDeleted)}
            </span>
          );
        }

        return (
          <Link
            className="font-medium text-indigo-600 hover:text-indigo-500"
            to={RouteUtil.populateRouteParams(
              RouteMap[created.pageMap] as Route,
              {
                modelId: created.id,
              },
            )}
          >
            {tx(created.kindTitle)} {created.reference}
          </Link>
        );
      },
      getExportValue: (item: FormSubmission): string => {
        if (isFormSubmissionIncidentHidden(item)) {
          return FormsCopy.createdPrivate;
        }

        if (isFormSubmissionAlertHidden(item)) {
          return FormsCopy.createdPrivateAlert;
        }

        const created: FormSubmissionCreatedLink | null =
          getFormSubmissionCreatedLink(item);

        return created ? created.reference : "";
      },
    },
  );

  return (
    <>
      <ModelTable<FormSubmission>
        modelType={FormSubmission}
        id={
          isAllForms ? "all-form-submissions-table" : "form-submissions-table"
        }
        userPreferencesKey={
          isAllForms ? "all-form-submissions-table" : "form-submissions-table"
        }
        name={isAllForms ? "Forms > Submissions" : "Form > Submissions"}
        isDeleteable={true}
        isEditable={false}
        isCreateable={false}
        isViewable={false}
        singularName={FormsCopy.submission}
        pluralName={FormsCopy.submissionsTitle}
        query={
          props.formId
            ? {
                formId: props.formId,
                projectId: ProjectUtil.getCurrentProjectId()!,
              }
            : {
                projectId: ProjectUtil.getCurrentProjectId()!,
              }
        }
        selectMoreFields={{
          formId: true,
          answers: true,
          submitterEmail: true,
          targetType: true,
          incidentId: true,
          scheduledMaintenanceId: true,
          alertId: true,
        }}
        sortBy="createdAt"
        sortOrder={SortOrder.Descending}
        onFetchSuccess={(items: Array<FormSubmission>) => {
          setLoadedSubmissions(items);
        }}
        cardProps={{
          title: FormsCopy.submissionsTitle,
          description: isAllForms
            ? FormsCopy.allSubmissionsDescription
            : FormsCopy.submissionsDescription,
          buttons: !isAllForms
            ? [
                {
                  title: FormsCopy.exportAnswersCsv,
                  icon: IconProp.Download,
                  buttonStyle: ButtonStyleType.OUTLINE,
                  disabled: isExportingCsv || loadedSubmissions.length === 0,
                  isLoading: isExportingCsv,
                  onClick: () => {
                    void exportAnswersCsv();
                  },
                },
              ]
            : undefined,
        }}
        noItemsMessage={FormsCopy.submissionsEmpty}
        showRefreshButton={true}
        getDeleteConfirmation={async (): Promise<DeleteConfirmation> => {
          return {
            title: FormsCopy.deleteSubmissionTitle,
            description: FormsCopy.deleteSubmissionDescription,
            submitButtonText: "Delete",
          };
        }}
        actionButtons={[
          {
            title: FormsCopy.viewAnswers,
            icon: IconProp.Eye,
            buttonStyleType: ButtonStyleType.OUTLINE,
            placement: ActionButtonPlacement.Primary,
            onClick: (item: FormSubmission, onCompleteAction: () => void) => {
              setAnswersOf(item);
              onCompleteAction();
            },
          } as ActionButtonSchema<FormSubmission>,
        ]}
        filters={[
          {
            field: {
              createdAt: true,
            },
            title: FormsCopy.submittedAt,
            type: FieldType.Date,
          },
          {
            field: {
              submitterName: true,
            },
            title: FormsCopy.submitterName,
            type: FieldType.Text,
          },
          {
            field: {
              submitterEmail: true,
            },
            title: FormsCopy.submitterEmail,
            type: FieldType.Email,
          },
        ]}
        columns={columns}
      />

      {answersOf ? (
        <FormSubmissionAnswersModal
          submission={answersOf}
          submissions={loadedSubmissions}
          onSelectSubmission={(next: FormSubmission) => {
            setAnswersOf(next);
          }}
          onClose={() => {
            setAnswersOf(null);
          }}
        />
      ) : (
        <></>
      )}
    </>
  );
};

export interface AnswersModalProps {
  submission: FormSubmission;
  submissions: Array<FormSubmission>;
  onSelectSubmission: (submission: FormSubmission) => void;
  onClose: () => void;
}

export const FormSubmissionAnswersModal: FunctionComponent<
  AnswersModalProps
> = (props: AnswersModalProps): ReactElement => {
  const { translateString } = useTranslateValue();
  const translator: Translator = useTranslator();

  const tx: (text: string) => string = (text: string): string => {
    return translateString(text) || text;
  };

  const currentIndex: number = useMemo((): number => {
    const currentId: string | undefined = props.submission._id?.toString();
    if (!currentId) {
      return -1;
    }
    return props.submissions.findIndex((item: FormSubmission): boolean => {
      return item._id?.toString() === currentId;
    });
  }, [props.submission, props.submissions]);

  const hasPrevious: boolean = currentIndex > 0;
  const hasNext: boolean =
    currentIndex >= 0 && currentIndex < props.submissions.length - 1;

  const goToPrevious: () => void = useCallback((): void => {
    if (hasPrevious) {
      const prev: FormSubmission | undefined =
        props.submissions[currentIndex - 1];
      if (prev) {
        props.onSelectSubmission(prev);
      }
    }
  }, [hasPrevious, props.submissions, currentIndex, props.onSelectSubmission]);

  const goToNext: () => void = useCallback((): void => {
    if (hasNext) {
      const next: FormSubmission | undefined =
        props.submissions[currentIndex + 1];
      if (next) {
        props.onSelectSubmission(next);
      }
    }
  }, [hasNext, props.submissions, currentIndex, props.onSelectSubmission]);

  useEffect(() => {
    const handleKeyDown: (event: KeyboardEvent) => void = (
      event: KeyboardEvent,
    ): void => {
      if (
        event.metaKey ||
        event.ctrlKey ||
        event.altKey ||
        event.shiftKey ||
        isEditableElement(event.target)
      ) {
        return;
      }

      if (event.key === "ArrowLeft" && hasPrevious) {
        event.preventDefault();
        goToPrevious();
      } else if (event.key === "ArrowRight" && hasNext) {
        event.preventDefault();
        goToNext();
      }
    };

    window.addEventListener("keydown", handleKeyDown);
    return () => {
      window.removeEventListener("keydown", handleKeyDown);
    };
  }, [hasPrevious, hasNext, goToPrevious, goToNext]);

  const submitter: { name: string; email: string } = getFormSubmissionSubmitter(
    props.submission,
  );
  const createdLink: FormSubmissionCreatedLink | null =
    getFormSubmissionCreatedLink(props.submission);
  const isIncidentHidden: boolean = isFormSubmissionIncidentHidden(
    props.submission,
  );
  const isAlertHidden: boolean = isFormSubmissionAlertHidden(props.submission);

  const copyText: string = useMemo((): string => {
    return formatFormSubmissionAnswersForCopy({
      submission: props.submission,
      translator,
    });
  }, [props.submission, translator]);

  return (
    <Modal
      title={FormsCopy.answersTitle}
      modalWidth={ModalWidth.Large}
      closeButtonText="Close"
      onClose={props.onClose}
      rightElement={
        <div className="flex flex-wrap items-center gap-2">
          <CopyTextButton
            textToBeCopied={copyText}
            label={FormsCopy.copyAnswers}
            size="sm"
            variant="soft"
            dataTestId="form-submission-copy-answers"
          />
          {props.submissions.length > 1 && currentIndex >= 0 ? (
            <div
              className="flex items-center gap-1.5"
              data-testid="form-submission-stepper"
            >
              <span
                className="text-xs text-gray-500 tabular-nums"
                data-testid="form-submission-position"
              >
                {translator.translateTemplate("{{current}} of {{total}}", {
                  current: translator.formatNumber(currentIndex + 1),
                  total: translator.formatNumber(props.submissions.length),
                })}
              </span>
              <Button
                title="Previous"
                icon={IconProp.ChevronLeft}
                buttonStyle={ButtonStyleType.OUTLINE}
                buttonSize={ButtonSize.Small}
                disabled={!hasPrevious}
                dataTestId="form-submission-prev"
                onClick={goToPrevious}
              />
              <Button
                title="Next"
                icon={IconProp.ChevronRight}
                buttonStyle={ButtonStyleType.OUTLINE}
                buttonSize={ButtonSize.Small}
                disabled={!hasNext}
                dataTestId="form-submission-next"
                onClick={goToNext}
              />
            </div>
          ) : (
            <></>
          )}
        </div>
      }
    >
      <div>
        <div
          className="mb-4 grid grid-cols-1 gap-3 rounded-lg border border-gray-200 bg-gray-50 px-4 py-3 sm:grid-cols-3"
          data-testid="form-submission-metadata"
        >
          <div className="min-w-0">
            <div className="text-xs font-medium uppercase tracking-wide text-gray-500">
              {tx(FormsCopy.submittedBy)}
            </div>
            <div className="mt-1 text-sm text-gray-900 [overflow-wrap:anywhere]">
              {!submitter.name && !submitter.email ? (
                <span className="text-gray-500">{tx(FormsCopy.anonymous)}</span>
              ) : (
                <div>
                  {submitter.name ? (
                    <div className="font-medium">{submitter.name}</div>
                  ) : null}
                  {submitter.email ? (
                    <div className="text-xs text-gray-600">
                      {submitter.email}
                    </div>
                  ) : null}
                </div>
              )}
            </div>
          </div>

          <div className="min-w-0">
            <div className="text-xs font-medium uppercase tracking-wide text-gray-500">
              {tx(FormsCopy.submittedAt)}
            </div>
            <div
              className="mt-1 text-sm text-gray-900"
              data-testid="form-submission-submitted-at"
            >
              {props.submission.createdAt ? (
                OneUptimeDate.getDateAsLocalFormattedString(
                  props.submission.createdAt,
                )
              ) : (
                <EmptyValue />
              )}
            </div>
          </div>

          <div className="min-w-0">
            <div className="text-xs font-medium uppercase tracking-wide text-gray-500">
              {tx(FormsCopy.created)}
            </div>
            <div
              className="mt-1 text-sm"
              data-testid="form-submission-created-record"
            >
              {isIncidentHidden ? (
                <span className="text-gray-500">
                  {tx(FormsCopy.createdPrivate)}
                </span>
              ) : isAlertHidden ? (
                <span className="text-gray-500">
                  {tx(FormsCopy.createdPrivateAlert)}
                </span>
              ) : createdLink ? (
                <AppLink
                  className="font-medium text-indigo-600 hover:text-indigo-500 hover:underline"
                  to={RouteUtil.populateRouteParams(
                    RouteMap[createdLink.pageMap] as Route,
                    { modelId: createdLink.id },
                  )}
                >
                  <span className="inline-flex items-center gap-1">
                    <span>{tx(createdLink.kindTitle)}</span>
                    <span>{createdLink.reference}</span>
                  </span>
                </AppLink>
              ) : (
                <span className="text-gray-500">
                  {tx(FormsCopy.createdDeleted)}
                </span>
              )}
            </div>
          </div>
        </div>

        <FormSubmissionAnswersList submission={props.submission} />
      </div>
    </Modal>
  );
};

interface AnswersListProps {
  submission: FormSubmission;
}

// Every answer, under the question it answered.
export const FormSubmissionAnswersList: FunctionComponent<AnswersListProps> = (
  props: AnswersListProps,
): ReactElement => {
  const { translateString } = useTranslateValue();

  const answers: Array<FormSubmissionAnswer> = readFormSubmissionAnswers(
    props.submission.answers,
  );

  if (answers.length === 0) {
    return (
      <p
        className="text-sm text-gray-500"
        data-testid="form-submission-no-answers"
      >
        {translateString(FormsCopy.noAnswers) || FormsCopy.noAnswers}
      </p>
    );
  }

  return (
    <dl
      className="divide-y divide-gray-100"
      data-testid="form-submission-answers"
    >
      {answers.map(
        (answer: FormSubmissionAnswer, index: number): ReactElement => {
          /*
           * A file question's answer is the files stored for it: listed as
           * the Custom Fields card lists files - each with its kind and its
           * size - rather than as their names in a sentence. They download
           * from the record the submission created (its file field, or its
           * private note), so here they are listed, not linked.
           */
          const files: Array<CustomFieldFile> = readCustomFieldFiles(
            answer.value,
          );

          return (
            <div key={`${answer.fieldId}-${index}`} className="py-3">
              <dt className="text-sm font-medium text-gray-900 [overflow-wrap:anywhere]">
                {answer.label}
              </dt>
              {files.length > 0 ? (
                <dd className="mt-2">
                  <CustomFieldFileList
                    files={files}
                    dataTestId={`form-submission-files-${answer.fieldId}`}
                  />
                </dd>
              ) : (
                <dd className="mt-1 whitespace-pre-wrap text-sm text-gray-700 [overflow-wrap:anywhere]">
                  {answer.displayValue || <EmptyValue />}
                </dd>
              )}
            </div>
          );
        },
      )}
    </dl>
  );
};

export default FormSubmissionsTable;
