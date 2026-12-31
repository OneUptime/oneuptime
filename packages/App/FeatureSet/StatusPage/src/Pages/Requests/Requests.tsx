import Page from "../../Components/Page/Page";
import { EventListSkeleton } from "../../Components/Skeleton/PageSkeletons";
import API from "../../Utils/API";
import StatusPageUtil from "../../Utils/StatusPage";
import {
  addPersonToStatusPageFollowUpRequest,
  keepStatusPageRequestDeepLink,
  loadStatusPageFollowUpRequest,
  loadStatusPageForm,
  loadStatusPageFormsList,
  mergeStatusPageRequestConversation,
  replyToStatusPageFollowUpRequest,
  StatusPageRequestConversationEntry,
  StatusPageRequestDeepLink,
  stopFollowingStatusPageRequest,
  submitStatusPageForm,
  takeStatusPageRequestDeepLink,
} from "../../Utils/StatusPageForms";
import { translateStatusName } from "../../Utils/StatusTranslation";
import PageComponentProps from "../PageComponentProps";
import Color from "Common/Types/Color";
import OneUptimeDate from "Common/Types/Date";
import {
  filterFormRequests,
  FORM_FOLLOW_UP_EMAIL_MAX_LENGTH,
  FORM_FOLLOW_UP_FILES_FIELD_ID,
  FORM_FOLLOW_UP_MESSAGE_FIELD_ID,
  FORM_FOLLOW_UP_NAME_MAX_LENGTH,
  FormFollowUpAuthor,
  FormFollowUpStateList,
  FormRequestFilter,
  getFormFollowUpReplyFields,
  PublicFormRequest,
  PublicFormRequestAccess,
  PublicFormRequestAnswer,
  PublicFormRequestFile,
  PublicFormRequestMessage,
  PublicFormRequestPerson,
  PublicFormRequestState,
} from "Common/Types/Form/FormFollowUp";
import {
  findPublicFormTemplate,
  getPublicFormForTemplate,
  PublicForm,
  PublicFormField,
  PublicFormSubmissionRequest,
  PublicFormSubmissionResult,
  PublicFormTemplate,
} from "Common/Types/Form/FormPublic";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import {
  StatusPageAttachedFormSummary,
  StatusPageFormRequestSummary,
  StatusPageFormsListResponse,
} from "Common/Types/StatusPage/StatusPageForms";
import { StateListType } from "Common/Utils/StateOrder";
import { isDefaultRecordName } from "Common/Utils/DefaultRecordNames";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import Button, { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Captcha from "Common/UI/Components/Captcha/Captcha";
import EmptyState from "Common/UI/Components/EmptyState/EmptyState";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import BasicForm from "Common/UI/Components/Forms/BasicForm";
import { CustomElementProps } from "Common/UI/Components/Forms/Types/Field";
import Fields from "Common/UI/Components/Forms/Types/Fields";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import Icon from "Common/UI/Components/Icon/Icon";
import InlineSeparator from "Common/UI/Components/InlineSeparator/InlineSeparator";
import MarkdownViewer from "Common/UI/Components/Markdown.tsx/LazyMarkdownViewer";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import {
  buildPublicFormFields,
  getPublicFormFilesProblem,
  getPublicFormInitialValues,
  packPublicFormAnswers,
} from "Common/UI/Components/PublicForm/PublicFormFields";
import PublicFormTemplatePicker from "Common/UI/Components/PublicForm/PublicFormTemplatePicker";
import { CAPTCHA_ENABLED, CAPTCHA_SITE_KEY } from "Common/UI/Config";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { useTranslation } from "react-i18next";

/*
 * Status Page -> Requests tab: lets visitors submit requests through forms
 * attached to this status page and follow up on open/past requests — all
 * inside the status page shell, reusing the visitor's existing private status
 * page sign-in and SSO session with no second login. A form that takes no more
 * submissions is not offered, but the requests it took still open here: from
 * their link, and from the list of whoever is signed in.
 */

const CAPTCHA_TOKEN_KEY: string = "captchaToken";
const PERSON_EMAIL_KEY: string = "personEmail";
const PERSON_NAME_KEY: string = "personName";

type RequestsView =
  | { kind: "list" }
  | { kind: "new"; formId: string }
  | { kind: "detail"; formId: string; access: PublicFormRequestAccess };

/*
 * Whether a visitor has a list of requests here: signed in, where a form has
 * follow-ups, or has requests of theirs that it took before it was turned off.
 */
const hasRequestsList: (data: StatusPageFormsListResponse) => boolean = (
  data: StatusPageFormsListResponse,
): boolean => {
  return Boolean(
    data.signedInAs &&
      (data.requests.length > 0 ||
        data.forms.some((item: StatusPageAttachedFormSummary): boolean => {
          return item.enableFollowUps;
        })),
  );
};

/*
 * A state's name in the status page's words, handed the list it is of as
 * the page's other pages hand it (Utils/StatusTranslation): an incident's
 * state, or a scheduled maintenance event's.
 */
const translateIncidentStateName: (incidentStateName: string) => string = (
  incidentStateName: string,
): string => {
  return translateStatusName(StateListType.IncidentState, incidentStateName);
};

const translateScheduledMaintenanceStateName: (
  scheduledMaintenanceStateName: string,
) => string = (scheduledMaintenanceStateName: string): string => {
  return translateStatusName(
    StateListType.ScheduledMaintenanceState,
    scheduledMaintenanceStateName,
  );
};

/*
 * A request's state as its reader reads it: one of OneUptime's names for
 * its own list in the reader's language, any other as written. A request
 * creates an incident, an alert or a scheduled maintenance event. An
 * alert's states start with an incident's names (DEFAULT_ALERT_STATE_NAMES),
 * so a name of theirs reads as the incident state of that name.
 */
const translateRequestStateName: (
  list: FormFollowUpStateList | undefined,
  name: string,
) => string = (
  list: FormFollowUpStateList | undefined,
  name: string,
): string => {
  if (!list || !isDefaultRecordName(list, name)) {
    return name;
  }

  return list === StateListType.ScheduledMaintenanceState
    ? translateScheduledMaintenanceStateName(name)
    : translateIncidentStateName(name);
};

/*
 * When something happened to a request - it was sent, a message, a state
 * change, its last activity - written as the status page's other pages
 * write a moment (OneUptimeDate): in the reader's language, on their clock
 * and in their zone, which it names. A value that is no date reads as sent.
 */
const writeRequestTime: (iso: string) => string = (iso: string): string => {
  const date: Date = new Date(iso);

  if (Number.isNaN(date.getTime())) {
    return iso;
  }

  return OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(date);
};

const StateBadge: FunctionComponent<{
  state: PublicFormRequestState | null;
}> = (props: { state: PublicFormRequestState | null }): ReactElement => {
  const { t } = useTranslation();

  const label: string = props.state
    ? translateRequestStateName(props.state.list, props.state.name)
    : t("requests.closed");

  return (
    <Pill
      text={label}
      // The state's name, or "Closed", already in the reader's words.
      isUserContent={true}
      /*
       * The state's own colour. A state without one, and a request whose
       * record is gone ("Closed"), are Neutral.
       */
      color={props.state?.color ? new Color(props.state.color) : undefined}
      tone={PillTone.Neutral}
      className="shrink-0"
      dataTestId="status-page-request-state"
    />
  );
};

interface SubmitFormViewProps {
  statusPageId: ObjectID;
  forms: Array<StatusPageAttachedFormSummary>;
  selectedFormId: string;
  signedInAs?: string | undefined;
  canReturnToList: boolean;
  onSelectForm: (formId: string) => void;
  onBackToList: () => void;
  onOpenRequest: (formId: string, access: PublicFormRequestAccess) => void;
  onSubmitted: () => void;
}

const SubmitFormView: FunctionComponent<SubmitFormViewProps> = (
  props: SubmitFormViewProps,
): ReactElement => {
  const { t } = useTranslation();

  const [form, setForm] = useState<PublicForm | null>(null);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [loadError, setLoadError] = useState<string>("");
  const [templateId, setTemplateId] = useState<string | null>(null);
  const [formInstance, setFormInstance] = useState<number>(0);
  const [isSubmitting, setIsSubmitting] = useState<boolean>(false);
  const [submitError, setSubmitError] = useState<string>("");
  const [result, setResult] = useState<PublicFormSubmissionResult | null>(null);
  const [captchaResetSignal, setCaptchaResetSignal] = useState<number>(0);
  const isSubmittingRef: React.MutableRefObject<boolean> = useRef(false);

  useEffect(() => {
    let isCurrent: boolean = true;

    setIsLoading(true);
    setLoadError("");
    setForm(null);
    setResult(null);
    setSubmitError("");
    setTemplateId(null);

    loadStatusPageForm(props.statusPageId, props.selectedFormId)
      .then((loaded: PublicForm) => {
        if (!isCurrent) {
          return;
        }

        setForm(loaded);
        const defaultTemplate: PublicFormTemplate | undefined =
          loaded.templates?.find((item: PublicFormTemplate): boolean => {
            return item.isDefault === true;
          });
        setTemplateId(defaultTemplate ? defaultTemplate.id : null);
        setFormInstance((value: number): number => {
          return value + 1;
        });
      })
      .catch((err: unknown) => {
        if (isCurrent) {
          setLoadError(API.getFriendlyMessage(err));
        }
      })
      .finally(() => {
        if (isCurrent) {
          setIsLoading(false);
        }
      });

    return () => {
      isCurrent = false;
    };
  }, [props.statusPageId.toString(), props.selectedFormId]);

  const template: PublicFormTemplate | undefined = useMemo(():
    | PublicFormTemplate
    | undefined => {
    return form ? findPublicFormTemplate(form, templateId) : undefined;
  }, [form, templateId]);

  const askedForm: PublicForm | null = useMemo((): PublicForm | null => {
    return form ? getPublicFormForTemplate({ form, template }) : null;
  }, [form, template]);

  const isCaptchaShown: boolean = Boolean(
    form && form.isCaptchaRequired && CAPTCHA_ENABLED && CAPTCHA_SITE_KEY,
  );

  const fields: Fields<JSONObject> = useMemo((): Fields<JSONObject> => {
    if (!askedForm) {
      return [];
    }

    const built: Fields<JSONObject> = buildPublicFormFields(askedForm);

    if (isCaptchaShown) {
      built.push({
        field: { [CAPTCHA_TOKEN_KEY]: true },
        fieldType: FormFieldSchemaType.CustomComponent,
        title: t("requests.captchaTitle"),
        description: t("requests.captchaDescription"),
        required: true,
        spanFullRow: true,
        getCustomElement: (
          _values: FormValues<JSONObject>,
          customProps: CustomElementProps,
        ): ReactElement => {
          return (
            <Captcha
              siteKey={CAPTCHA_SITE_KEY}
              resetSignal={captchaResetSignal}
              error={customProps.error}
              onTokenChange={(token: string) => {
                customProps.onChange?.(token);
              }}
              onBlur={customProps.onBlur}
            />
          );
        },
      });
    }

    return built;
  }, [askedForm, isCaptchaShown, captchaResetSignal, t]);

  const initialValues: JSONObject = useMemo((): JSONObject => {
    return form ? getPublicFormInitialValues(form, template) : {};
  }, [form, template]);

  const submit: (values: JSONObject) => Promise<void> = async (
    values: JSONObject,
  ): Promise<void> => {
    if (!form || !askedForm || isSubmittingRef.current) {
      return;
    }

    const filesProblem: string | null = getPublicFormFilesProblem({
      form: askedForm,
      values: values,
    });

    if (filesProblem) {
      setSubmitError(filesProblem);
      return;
    }

    isSubmittingRef.current = true;
    setIsSubmitting(true);
    setSubmitError("");

    try {
      const payload: PublicFormSubmissionRequest = {
        data: {
          answers: packPublicFormAnswers({
            form: askedForm,
            values: values,
          }),
        },
      };

      if (template) {
        payload.data.templateId = template.id;
      }

      if (isCaptchaShown && typeof values[CAPTCHA_TOKEN_KEY] === "string") {
        payload.captchaToken = values[CAPTCHA_TOKEN_KEY] as string;
      }

      const submitted: PublicFormSubmissionResult = await submitStatusPageForm(
        props.statusPageId,
        props.selectedFormId,
        payload,
      );

      setResult(submitted);
      props.onSubmitted();
      window.scrollTo(0, 0);
    } catch (err: unknown) {
      setSubmitError(API.getFriendlyMessage(err));

      if (isCaptchaShown) {
        setCaptchaResetSignal((signal: number): number => {
          return signal + 1;
        });
      }
    } finally {
      isSubmittingRef.current = false;
      setIsSubmitting(false);
    }
  };

  return (
    <div
      className="rounded-xl border border-gray-200 bg-white p-6 shadow-sm"
      data-testid="status-page-new-request"
    >
      <div className="mb-6 flex flex-wrap items-center justify-between gap-3 border-b border-gray-100 pb-4">
        <div className="min-w-0">
          {props.canReturnToList ? (
            <button
              type="button"
              onClick={props.onBackToList}
              data-testid="status-page-back-to-requests"
              className="mb-2 inline-flex items-center gap-1 text-sm font-medium text-gray-900 hover:text-gray-700"
            >
              <Icon icon={IconProp.ChevronLeft} className="h-4 w-4" />
              {t("requests.backToRequests")}
            </button>
          ) : (
            <></>
          )}
          <h2 className="text-lg font-semibold text-gray-900">
            {form?.name || t("requests.newRequest")}
          </h2>
          {props.signedInAs ? (
            <p className="mt-0.5 text-xs text-gray-500">
              {t("requests.signedInAs", { email: props.signedInAs })}
            </p>
          ) : (
            <></>
          )}
        </div>
      </div>

      {props.forms.length > 1 ? (
        <div
          className="mb-6 flex flex-wrap gap-2"
          data-testid="status-page-form-selector"
        >
          {props.forms.map(
            (item: StatusPageAttachedFormSummary): ReactElement => {
              const isSelected: boolean = item.formId === props.selectedFormId;

              return (
                <button
                  key={item.formId}
                  type="button"
                  data-testid={`status-page-select-form-${item.formId}`}
                  onClick={() => {
                    props.onSelectForm(item.formId);
                  }}
                  className={
                    isSelected
                      ? "rounded-lg border border-gray-900 bg-gray-100 px-3 py-1.5 text-sm font-medium text-gray-900"
                      : "rounded-lg border border-gray-200 bg-white px-3 py-1.5 text-sm font-medium text-gray-700 hover:bg-gray-50"
                  }
                >
                  {item.name}
                </button>
              );
            },
          )}
        </div>
      ) : (
        <></>
      )}

      {isLoading ? (
        <EventListSkeleton />
      ) : loadError || !form ? (
        <ErrorMessage message={loadError || t("requests.loadFormFailed")} />
      ) : result ? (
        <div
          className="space-y-4 py-4 text-center"
          data-testid="status-page-form-submitted"
        >
          <div className="mx-auto flex h-12 w-12 items-center justify-center rounded-full bg-emerald-50 text-emerald-600">
            <Icon icon={IconProp.CheckCircle} className="h-7 w-7" />
          </div>
          <div>
            <h3 className="text-lg font-semibold text-gray-900">
              {t("requests.submittedTitle")}
            </h3>
            {result.reference ? (
              <p className="mt-1 text-sm font-medium text-gray-600">
                {result.reference}
              </p>
            ) : (
              <></>
            )}
            {result.successMessage ? (
              <div className="mt-3 text-sm text-gray-600">
                <MarkdownViewer text={result.successMessage} />
              </div>
            ) : (
              <p className="mt-2 text-sm text-gray-600">
                {t("requests.submittedDefaultMessage")}
              </p>
            )}
          </div>
          <div className="flex flex-wrap justify-center gap-3 pt-2">
            {result.followUp &&
            (result.followUp.submissionId || result.followUp.credential) ? (
              <Button
                title={t("requests.openYourRequest")}
                isTitleTranslated={true}
                buttonStyle={ButtonStyleType.PRIMARY}
                dataTestId="status-page-open-submitted-request"
                onClick={() => {
                  const access: PublicFormRequestAccess = result.followUp
                    ?.submissionId
                    ? { submissionId: result.followUp.submissionId }
                    : { credential: result.followUp?.credential };
                  props.onOpenRequest(props.selectedFormId, access);
                }}
              />
            ) : (
              <></>
            )}
            {props.canReturnToList ? (
              <Button
                title={t("requests.backToRequests")}
                isTitleTranslated={true}
                buttonStyle={ButtonStyleType.NORMAL}
                onClick={props.onBackToList}
              />
            ) : (
              <></>
            )}
            <Button
              title={t("requests.submitAnother")}
              isTitleTranslated={true}
              buttonStyle={ButtonStyleType.NORMAL}
              onClick={() => {
                setResult(null);
                setSubmitError("");
                setFormInstance((value: number): number => {
                  return value + 1;
                });
              }}
            />
          </div>
        </div>
      ) : (
        <div>
          {form.description ? (
            <div className="mb-6 text-sm text-gray-600">
              <MarkdownViewer text={form.description} />
            </div>
          ) : (
            <></>
          )}

          {form.templates && form.templates.length > 0 ? (
            <PublicFormTemplatePicker
              templates={form.templates}
              selectedTemplateId={template?.id || null}
              label={t("requests.templateLabel")}
              description={t("requests.templateDescription")}
              emptyLabel={t("requests.templateEmpty")}
              onChange={(chosen: string | null) => {
                setTemplateId(chosen);
                setSubmitError("");
                setFormInstance((value: number): number => {
                  return value + 1;
                });
              }}
            />
          ) : (
            <></>
          )}

          {/*
           * One id for every form picked, which the key starts afresh: the
           * long form guard names this form by it (UNCOUNTABLE_FORMS).
           */}
          <BasicForm
            key={`${props.selectedFormId}-${formInstance}`}
            id="status-page-new-request-form"
            fields={fields}
            initialValues={initialValues}
            showAsColumns={1}
            disableAutofocus={true}
            isLoading={isSubmitting}
            submitButtonText={t("common.submit")}
            onSubmit={(values: FormValues<JSONObject>) => {
              void submit(values as JSONObject);
            }}
            footer={
              submitError ? (
                <div className="mt-4">
                  <Alert
                    type={AlertType.DANGER}
                    title={submitError}
                    dataTestId="status-page-form-submit-error"
                  />
                </div>
              ) : (
                <></>
              )
            }
          />
        </div>
      )}
    </div>
  );
};

interface RequestDetailViewProps {
  statusPageId: ObjectID;
  formId: string;
  access: PublicFormRequestAccess;
  canReturnToList: boolean;
  // Left out when there is no list and no form to go back to.
  onBack: (() => void) | undefined;
  onUpdated: () => void;
}

const RequestDetailView: FunctionComponent<RequestDetailViewProps> = (
  props: RequestDetailViewProps,
): ReactElement => {
  const { t } = useTranslation();

  const [request, setRequest] = useState<PublicFormRequest | null>(null);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [loadError, setLoadError] = useState<string>("");

  const [replyError, setReplyError] = useState<string>("");
  const [isSending, setIsSending] = useState<boolean>(false);
  const [replyInstance, setReplyInstance] = useState<number>(0);

  const [isAddingPerson, setIsAddingPerson] = useState<boolean>(false);
  const [personError, setPersonError] = useState<string>("");
  const [isSavingPerson, setIsSavingPerson] = useState<boolean>(false);

  const [isConfirmingStop, setIsConfirmingStop] = useState<boolean>(false);
  const [stopError, setStopError] = useState<string>("");
  const [isStopping, setIsStopping] = useState<boolean>(false);
  const [hasStopped, setHasStopped] = useState<boolean>(false);

  useEffect(() => {
    let isCurrent: boolean = true;

    setIsLoading(true);
    setLoadError("");

    loadStatusPageFollowUpRequest(
      props.statusPageId,
      props.formId,
      props.access,
    )
      .then((loaded: PublicFormRequest) => {
        if (isCurrent) {
          setRequest(loaded);
        }
      })
      .catch((err: unknown) => {
        if (isCurrent) {
          setLoadError(API.getFriendlyMessage(err));
        }
      })
      .finally(() => {
        if (isCurrent) {
          setIsLoading(false);
        }
      });

    return () => {
      isCurrent = false;
    };
  }, [
    props.statusPageId.toString(),
    props.formId,
    props.access.submissionId,
    props.access.credential,
  ]);

  const replyForm: PublicForm = useMemo((): PublicForm => {
    return {
      name: "",
      isCaptchaRequired: false,
      fields: getFormFollowUpReplyFields().map(
        (field: PublicFormField): PublicFormField => {
          return {
            ...field,
            label:
              field.id === FORM_FOLLOW_UP_MESSAGE_FIELD_ID
                ? t("requests.messageLabel")
                : t("requests.filesLabel"),
          };
        },
      ),
    };
  }, [t]);

  const replyFields: Fields<JSONObject> = useMemo((): Fields<JSONObject> => {
    return buildPublicFormFields(replyForm);
  }, [replyForm]);

  const personFields: Fields<JSONObject> = useMemo((): Fields<JSONObject> => {
    return [
      {
        field: { [PERSON_EMAIL_KEY]: true },
        title: t("requests.personEmail"),
        fieldType: FormFieldSchemaType.Email,
        required: true,
        spanFullRow: true,
        validation: { maxLength: FORM_FOLLOW_UP_EMAIL_MAX_LENGTH },
      },
      {
        field: { [PERSON_NAME_KEY]: true },
        title: t("requests.personName"),
        fieldType: FormFieldSchemaType.Text,
        required: false,
        spanFullRow: true,
        validation: { maxLength: FORM_FOLLOW_UP_NAME_MAX_LENGTH },
      },
    ];
  }, [t]);

  const sendReply: (values: JSONObject) => Promise<void> = async (
    values: JSONObject,
  ): Promise<void> => {
    const filesProblem: string | null = getPublicFormFilesProblem({
      form: replyForm,
      values: values,
    });

    if (filesProblem) {
      setReplyError(filesProblem);
      return;
    }

    setIsSending(true);
    setReplyError("");

    try {
      const updated: PublicFormRequest = await replyToStatusPageFollowUpRequest(
        {
          statusPageId: props.statusPageId,
          formId: props.formId,
          access: props.access,
          answers: packPublicFormAnswers({ form: replyForm, values: values }),
        },
      );

      setRequest(updated);
      setReplyInstance((n: number): number => {
        return n + 1;
      });
      props.onUpdated();
    } catch (err: unknown) {
      setReplyError(API.getFriendlyMessage(err));
    } finally {
      setIsSending(false);
    }
  };

  const addPerson: (values: JSONObject) => Promise<void> = async (
    values: JSONObject,
  ): Promise<void> => {
    setIsSavingPerson(true);
    setPersonError("");

    try {
      const email: string = String(values[PERSON_EMAIL_KEY] || "").trim();
      const name: string = String(values[PERSON_NAME_KEY] || "").trim();

      const updated: PublicFormRequest =
        await addPersonToStatusPageFollowUpRequest({
          statusPageId: props.statusPageId,
          formId: props.formId,
          access: props.access,
          email: email,
          ...(name ? { name: name } : {}),
        });

      setRequest(updated);
      setIsAddingPerson(false);
    } catch (err: unknown) {
      setPersonError(API.getFriendlyMessage(err));
    } finally {
      setIsSavingPerson(false);
    }
  };

  const stopFollowing: () => Promise<void> = async (): Promise<void> => {
    setIsStopping(true);
    setStopError("");

    try {
      await stopFollowingStatusPageRequest({
        statusPageId: props.statusPageId,
        formId: props.formId,
        access: props.access,
      });

      setHasStopped(true);
      props.onUpdated();
    } catch (err: unknown) {
      setStopError(API.getFriendlyMessage(err));
    } finally {
      setIsStopping(false);
    }
  };

  if (isLoading) {
    return <EventListSkeleton />;
  }

  if (loadError || !request) {
    return (
      <div className="rounded-xl border border-gray-200 bg-white p-6 shadow-sm">
        <ErrorMessage message={loadError || t("requests.loadRequestFailed")} />
        {props.onBack ? (
          <div className="mt-4">
            <Button
              title={
                props.canReturnToList
                  ? t("requests.backToRequests")
                  : t("requests.newRequest")
              }
              isTitleTranslated={true}
              buttonStyle={ButtonStyleType.NORMAL}
              onClick={props.onBack}
            />
          </div>
        ) : (
          <></>
        )}
      </div>
    );
  }

  if (hasStopped) {
    return (
      <div
        className="rounded-xl border border-gray-200 bg-white p-6 text-center shadow-sm"
        data-testid="status-page-request-stopped"
      >
        <p className="text-sm text-gray-700">
          {t("requests.stoppedFollowing")}
        </p>
        {props.onBack ? (
          <div className="mt-4 flex justify-center">
            <Button
              title={
                props.canReturnToList
                  ? t("requests.backToRequests")
                  : t("requests.newRequest")
              }
              isTitleTranslated={true}
              buttonStyle={ButtonStyleType.NORMAL}
              onClick={props.onBack}
            />
          </div>
        ) : (
          <></>
        )}
      </div>
    );
  }

  const conversation: Array<StatusPageRequestConversationEntry> =
    mergeStatusPageRequestConversation(request);

  return (
    <div
      className="rounded-xl border border-gray-200 bg-white p-6 shadow-sm"
      data-testid="status-page-request-detail"
    >
      {props.onBack ? (
        <button
          type="button"
          onClick={props.onBack}
          data-testid="status-page-request-back"
          className="mb-4 inline-flex items-center gap-1 text-sm font-medium text-gray-900 hover:text-gray-700"
        >
          <Icon icon={IconProp.ChevronLeft} className="h-4 w-4" />
          {props.canReturnToList
            ? t("requests.backToRequests")
            : t("requests.newRequest")}
        </button>
      ) : (
        <></>
      )}

      <div className="flex flex-wrap items-start justify-between gap-3 border-b border-gray-100 pb-4">
        <div className="min-w-0">
          {request.reference ? (
            <p className="text-xs font-medium text-gray-500">
              {request.reference}
            </p>
          ) : (
            <></>
          )}
          <h2 className="text-lg font-semibold text-gray-900 [overflow-wrap:anywhere]">
            {request.title}
          </h2>
          <p className="mt-1 text-xs text-gray-500">
            {t("requests.submittedOn", {
              when: writeRequestTime(request.submittedAt),
            })}
          </p>
        </div>
        <StateBadge state={request.state} />
      </div>

      {/* Conversation */}
      <section className="mt-6" data-testid="status-page-request-conversation">
        <h3 className="text-sm font-semibold text-gray-900">
          {t("requests.conversation")}
        </h3>

        {conversation.length === 0 ? (
          <p className="mt-3 text-sm text-gray-500">
            {t("requests.noMessages")}
          </p>
        ) : (
          <div className="mt-3 space-y-3">
            {conversation.map(
              (entry: StatusPageRequestConversationEntry): ReactElement => {
                if (entry.kind === "stateChange") {
                  const stateLabel: string = translateRequestStateName(
                    entry.change.list,
                    entry.change.name,
                  );

                  return (
                    <div
                      key={`state-${entry.change.id}`}
                      className="flex items-center gap-2 py-1 text-xs text-gray-500"
                    >
                      <span
                        className="h-2 w-2 rounded-full bg-gray-300"
                        style={
                          entry.change.color
                            ? { backgroundColor: entry.change.color }
                            : {}
                        }
                      />
                      <span>
                        {t("requests.stateChanged", { state: stateLabel })}
                      </span>
                      <span>
                        <InlineSeparator markOnly />
                      </span>
                      <span>{writeRequestTime(entry.change.changedAt)}</span>
                    </div>
                  );
                }

                const message: PublicFormRequestMessage = entry.message;
                const authorLabel: string =
                  message.author === FormFollowUpAuthor.Team
                    ? message.authorName || t("requests.theTeam")
                    : message.isYou
                      ? t("requests.you")
                      : message.authorName;

                return (
                  <div
                    key={message.id}
                    className={
                      message.author === FormFollowUpAuthor.Team
                        ? "rounded-lg border border-gray-200 bg-gray-50 p-4"
                        : "rounded-lg border border-gray-200 bg-white p-4"
                    }
                  >
                    <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-gray-500">
                      <span className="font-medium text-gray-900">
                        {authorLabel}
                      </span>
                      <span>{writeRequestTime(message.createdAt)}</span>
                    </div>
                    {message.text ? (
                      <div className="mt-2 text-sm text-gray-800">
                        <MarkdownViewer text={message.text} />
                      </div>
                    ) : (
                      <></>
                    )}
                    {message.files.length > 0 ? (
                      <ul className="mt-2 flex flex-wrap gap-1.5">
                        {message.files.map(
                          (file: PublicFormRequestFile, idx: number) => {
                            return (
                              <li
                                key={`${file.name}-${idx}`}
                                className="rounded border border-gray-200 bg-white px-2 py-0.5 text-xs text-gray-700"
                              >
                                {file.name}
                              </li>
                            );
                          },
                        )}
                      </ul>
                    ) : (
                      <></>
                    )}
                  </div>
                );
              },
            )}
          </div>
        )}

        {/* Reply box */}
        {request.state ? (
          <div className="mt-6" data-testid="status-page-request-reply-box">
            <BasicForm
              key={replyInstance}
              id="status-page-request-reply-form"
              fields={replyFields}
              initialValues={{
                [FORM_FOLLOW_UP_MESSAGE_FIELD_ID]: "",
                [FORM_FOLLOW_UP_FILES_FIELD_ID]: [],
              }}
              showAsColumns={1}
              disableAutofocus={true}
              isLoading={isSending}
              submitButtonText={t("requests.sendReply")}
              onSubmit={(values: FormValues<JSONObject>) => {
                void sendReply(values as JSONObject);
              }}
              footer={
                replyError ? (
                  <div className="mt-3">
                    <Alert
                      type={AlertType.DANGER}
                      title={replyError}
                      dataTestId="status-page-request-reply-error"
                    />
                  </div>
                ) : (
                  <></>
                )
              }
            />
          </div>
        ) : (
          <></>
        )}
      </section>

      {/* People following */}
      <section className="mt-8 border-t border-gray-100 pt-6">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h3 className="text-sm font-semibold text-gray-900">
            {t("requests.peopleFollowing")}
          </h3>
          {request.canAddPeople && !isAddingPerson ? (
            <Button
              title={t("requests.addPerson")}
              isTitleTranslated={true}
              buttonStyle={ButtonStyleType.NORMAL}
              icon={IconProp.Add}
              dataTestId="status-page-request-add-person"
              onClick={() => {
                setIsAddingPerson(true);
                setPersonError("");
              }}
            />
          ) : (
            <></>
          )}
        </div>

        <ul className="mt-3 space-y-2 text-sm">
          {request.people.map(
            (person: PublicFormRequestPerson): ReactElement => {
              return (
                <li
                  key={person.id}
                  className="flex flex-wrap items-center gap-2 text-gray-800"
                >
                  <span>
                    {person.name
                      ? `${person.name} (${person.email})`
                      : person.email}
                  </span>
                  {person.isYou ? (
                    <span className="rounded-full bg-gray-100 px-2 py-0.5 text-xs text-gray-700">
                      {t("requests.you")}
                    </span>
                  ) : (
                    <></>
                  )}
                  {person.isSubmitter ? (
                    <span className="rounded-full bg-gray-100 px-2 py-0.5 text-xs text-gray-700">
                      {t("requests.submitter")}
                    </span>
                  ) : (
                    <></>
                  )}
                </li>
              );
            },
          )}
        </ul>

        {isAddingPerson ? (
          <div className="mt-4 rounded-lg border border-gray-200 p-4">
            <BasicForm
              id="status-page-request-add-person-form"
              fields={personFields}
              initialValues={{}}
              showAsColumns={1}
              disableAutofocus={false}
              isLoading={isSavingPerson}
              submitButtonText={t("requests.add")}
              cancelButtonText={t("common.cancel")}
              onCancel={() => {
                setIsAddingPerson(false);
                setPersonError("");
              }}
              onSubmit={(values: FormValues<JSONObject>) => {
                void addPerson(values as JSONObject);
              }}
              footer={
                personError ? (
                  <div className="mt-3">
                    <Alert type={AlertType.DANGER} title={personError} />
                  </div>
                ) : (
                  <></>
                )
              }
            />
          </div>
        ) : (
          <></>
        )}
      </section>

      {/* Submitted answers */}
      {request.answers.length > 0 ? (
        <details className="mt-8 border-t border-gray-100 pt-6">
          <summary className="cursor-pointer text-sm font-semibold text-gray-900">
            {t("requests.whatWasSent")}
          </summary>
          <dl className="mt-3 divide-y divide-gray-100">
            {request.answers.map(
              (
                answer: PublicFormRequestAnswer,
                index: number,
              ): ReactElement => {
                return (
                  <div key={`${answer.label}-${index}`} className="py-2">
                    <dt className="text-xs font-medium text-gray-500">
                      {answer.label}
                    </dt>
                    <dd className="mt-0.5 whitespace-pre-wrap text-sm text-gray-900 [overflow-wrap:anywhere]">
                      {answer.value}
                    </dd>
                  </div>
                );
              },
            )}
          </dl>
        </details>
      ) : (
        <></>
      )}

      {/* Stop following (only if the reader is following) */}
      {request.isFollowing !== false ? (
        <div className="mt-8 border-t border-gray-100 pt-6">
          {isConfirmingStop ? (
            <div className="rounded-lg border border-gray-200 p-4">
              <p className="text-sm font-medium text-gray-900">
                {t("requests.stopTitle")}
              </p>
              <p className="mt-1 text-sm text-gray-600">
                {t("requests.stopDescription")}
              </p>
              {stopError ? (
                <div className="mt-3">
                  <Alert type={AlertType.DANGER} title={stopError} />
                </div>
              ) : (
                <></>
              )}
              <div className="mt-4 flex flex-wrap gap-2">
                <Button
                  title={t("requests.stopFollowing")}
                  isTitleTranslated={true}
                  buttonStyle={ButtonStyleType.DANGER}
                  isLoading={isStopping}
                  onClick={() => {
                    void stopFollowing();
                  }}
                />
                <Button
                  title={t("common.cancel")}
                  isTitleTranslated={true}
                  buttonStyle={ButtonStyleType.NORMAL}
                  onClick={() => {
                    setIsConfirmingStop(false);
                    setStopError("");
                  }}
                />
              </div>
            </div>
          ) : (
            <button
              type="button"
              className="text-sm font-medium text-gray-600 hover:text-gray-900"
              data-testid="status-page-request-stop"
              onClick={() => {
                setIsConfirmingStop(true);
              }}
            >
              {t("requests.stopFollowing")}
            </button>
          )}
        </div>
      ) : (
        <></>
      )}
    </div>
  );
};

const RequestsPage: FunctionComponent<PageComponentProps> = (
  props: PageComponentProps,
): ReactElement => {
  const { t } = useTranslation();

  const statusPageId: ObjectID | null = StatusPageUtil.getStatusPageId();
  const statusPageIdStr: string = statusPageId?.toString() || "";

  // Capture any deep link from email BEFORE any private-page login redirect.
  const initialDeepLinkRef: React.MutableRefObject<StatusPageRequestDeepLink | null> =
    useRef<StatusPageRequestDeepLink | null>(
      statusPageIdStr ? takeStatusPageRequestDeepLink(statusPageIdStr) : null,
    );
  const hasFollowUpCredentialRef: React.MutableRefObject<boolean> =
    useRef<boolean>(
      Boolean(
        initialDeepLinkRef.current &&
          "credential" in initialDeepLinkRef.current.access,
      ),
    );

  StatusPageUtil.checkIfUserHasLoggedIn();

  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");
  const [data, setData] = useState<StatusPageFormsListResponse | null>(null);
  const [view, setView] = useState<RequestsView | null>(null);
  const [filter, setFilter] = useState<FormRequestFilter>(
    FormRequestFilter.All,
  );
  const [refreshCounter, setRefreshCounter] = useState<number>(0);

  useEffect(() => {
    let isCurrent: boolean = true;

    if (!statusPageId) {
      return;
    }

    setIsLoading(true);
    setError("");

    loadStatusPageFormsList(statusPageId)
      .then((loaded: StatusPageFormsListResponse) => {
        if (!isCurrent) {
          return;
        }

        setData(loaded);

        const deepLink: StatusPageRequestDeepLink | null =
          initialDeepLinkRef.current;

        if (deepLink) {
          initialDeepLinkRef.current = null;
          keepStatusPageRequestDeepLink(statusPageId.toString(), null);
          setView({
            kind: "detail",
            formId: deepLink.formId,
            access: deepLink.access,
          });
        } else if (!view) {
          if (hasRequestsList(loaded)) {
            setView({ kind: "list" });
          } else if (loaded.forms.length > 0) {
            setView({ kind: "new", formId: loaded.forms[0]!.formId });
          } else {
            setView({ kind: "list" });
          }
        }

        if (!hasFollowUpCredentialRef.current) {
          props.onLoadComplete();
        }
      })
      .catch((err: unknown) => {
        if (isCurrent) {
          keepStatusPageRequestDeepLink(statusPageId.toString(), null);
          setError(API.getFriendlyMessage(err));
          if (!hasFollowUpCredentialRef.current) {
            props.onLoadComplete();
          }
        }
      })
      .finally(() => {
        if (isCurrent) {
          setIsLoading(false);
        }
      });

    return () => {
      isCurrent = false;
    };
  }, [statusPageIdStr, refreshCounter]);

  const refreshList: () => void = (): void => {
    setRefreshCounter((count: number): number => {
      return count + 1;
    });
  };

  const renderContent: () => ReactElement = (): ReactElement => {
    if (isLoading && !data) {
      return <EventListSkeleton />;
    }

    if (error) {
      return <ErrorMessage message={error} />;
    }

    const canShowList: boolean = Boolean(data && hasRequestsList(data));

    // Opens a new request; there is none to open once no form takes any.
    const formToOpen: StatusPageAttachedFormSummary | undefined =
      data?.forms[0];
    const openNewRequest: (() => void) | undefined = formToOpen
      ? (): void => {
          setView({ kind: "new", formId: formToOpen.formId });
        }
      : undefined;

    if (statusPageId && view?.kind === "detail") {
      return (
        <RequestDetailView
          statusPageId={statusPageId}
          formId={view.formId}
          access={view.access}
          canReturnToList={canShowList}
          onBack={
            canShowList
              ? (): void => {
                  setView({ kind: "list" });
                  refreshList();
                }
              : openNewRequest
          }
          onUpdated={refreshList}
        />
      );
    }

    if (!statusPageId || !data || (!openNewRequest && !canShowList)) {
      return (
        <EmptyState
          id="status-page-no-forms"
          title={t("requests.noFormsTitle")}
          description={t("requests.noFormsDescription")}
          icon={IconProp.ClipboardDocumentCheck}
        />
      );
    }

    if (view?.kind === "new") {
      return (
        <SubmitFormView
          statusPageId={statusPageId}
          forms={data.forms}
          selectedFormId={view.formId}
          signedInAs={data.signedInAs}
          canReturnToList={canShowList}
          onSelectForm={(formId: string) => {
            setView({ kind: "new", formId: formId });
          }}
          onBackToList={() => {
            setView({ kind: "list" });
            refreshList();
          }}
          onOpenRequest={(formId: string, access: PublicFormRequestAccess) => {
            setView({ kind: "detail", formId: formId, access: access });
          }}
          onSubmitted={refreshList}
        />
      );
    }

    const allCount: number = data.requests.length;
    const openCount: number = filterFormRequests(
      data.requests,
      FormRequestFilter.Open,
    ).length;
    const closedCount: number = filterFormRequests(
      data.requests,
      FormRequestFilter.Closed,
    ).length;
    const visibleRequests: Array<StatusPageFormRequestSummary> =
      filterFormRequests(data.requests, filter);
    const formIds: Set<string> = new Set<string>(
      [...data.forms, ...data.requests].map(
        (
          item: StatusPageAttachedFormSummary | StatusPageFormRequestSummary,
        ): string => {
          return item.formId;
        },
      ),
    );
    const hasMultipleForms: boolean = formIds.size > 1;

    return (
      <div
        className="rounded-xl border border-gray-200 bg-white p-6 shadow-sm"
        data-testid="status-page-requests-list"
      >
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div className="min-w-0">
            <h2 className="text-lg font-semibold text-gray-900">
              {data.includesSharedRequests
                ? t("requests.allRequestsTitle")
                : t("requests.title")}
            </h2>
            {data.signedInAs ? (
              <p className="mt-1 text-sm text-gray-600 [overflow-wrap:anywhere]">
                {t("requests.signedInAs", { email: data.signedInAs })}
              </p>
            ) : (
              <></>
            )}
          </div>
          {openNewRequest ? (
            <Button
              title={t("requests.newRequest")}
              isTitleTranslated={true}
              buttonStyle={ButtonStyleType.PRIMARY}
              icon={IconProp.Add}
              dataTestId="status-page-new-request-button"
              onClick={openNewRequest}
            />
          ) : (
            <></>
          )}
        </div>

        {allCount > 0 ? (
          <div
            className="mt-4 flex flex-wrap gap-1.5"
            role="group"
            data-testid="status-page-requests-filters"
          >
            {(
              [
                {
                  key: FormRequestFilter.All,
                  label: t("requests.filterAll", { count: allCount }),
                },
                {
                  key: FormRequestFilter.Open,
                  label: t("requests.filterOpen", { count: openCount }),
                },
                {
                  key: FormRequestFilter.Closed,
                  label: t("requests.filterClosed", { count: closedCount }),
                },
              ] as Array<{ key: FormRequestFilter; label: string }>
            ).map(
              (item: {
                key: FormRequestFilter;
                label: string;
              }): ReactElement => {
                const isSelected: boolean = filter === item.key;

                return (
                  <button
                    key={item.key}
                    type="button"
                    data-testid={`status-page-requests-filter-${item.key}`}
                    onClick={() => {
                      setFilter(item.key);
                    }}
                    className={
                      isSelected
                        ? "status-page-filter-selected rounded-full bg-gray-900 px-3 py-1 text-xs font-medium text-white"
                        : "rounded-full bg-gray-100 px-3 py-1 text-xs font-medium text-gray-700 hover:bg-gray-200"
                    }
                  >
                    {item.label}
                  </button>
                );
              },
            )}
          </div>
        ) : (
          <></>
        )}

        {data.hasOlderRequests ? (
          <p
            className="mt-4 text-sm text-gray-600"
            data-testid="status-page-requests-older"
          >
            {t("requests.onlyNewest")}
          </p>
        ) : (
          <></>
        )}

        <div className="mt-6">
          {allCount === 0 ? (
            <div
              className="rounded-lg border border-dashed border-gray-300 px-4 py-10 text-center"
              data-testid="status-page-requests-empty"
            >
              <p className="text-sm text-gray-600">
                {t("requests.noRequests")}
              </p>
              {openNewRequest ? (
                <div className="mt-4 flex justify-center">
                  <Button
                    title={t("requests.newRequest")}
                    isTitleTranslated={true}
                    buttonStyle={ButtonStyleType.PRIMARY}
                    icon={IconProp.Add}
                    onClick={openNewRequest}
                  />
                </div>
              ) : (
                <></>
              )}
            </div>
          ) : visibleRequests.length === 0 ? (
            <p
              className="rounded-lg border border-dashed border-gray-300 px-4 py-8 text-center text-sm text-gray-600"
              data-testid="status-page-requests-filter-empty"
            >
              {t("requests.noMatchingRequests")}
            </p>
          ) : (
            <ul className="divide-y divide-gray-100 rounded-lg border border-gray-200">
              {visibleRequests.map(
                (request: StatusPageFormRequestSummary): ReactElement => {
                  return (
                    <li key={request.submissionId}>
                      <button
                        type="button"
                        className="flex w-full items-start justify-between gap-3 px-4 py-3 text-left hover:bg-gray-50 focus:outline-none focus-visible:ring-2 focus-visible:ring-gray-500"
                        data-testid={`status-page-request-row-${request.submissionId}`}
                        onClick={() => {
                          setView({
                            kind: "detail",
                            formId: request.formId,
                            access: { submissionId: request.submissionId },
                          });
                        }}
                      >
                        <span className="min-w-0">
                          <span className="flex flex-wrap items-center gap-2 text-xs text-gray-500">
                            {request.reference ? (
                              <span className="font-medium">
                                {request.reference}
                              </span>
                            ) : (
                              <></>
                            )}
                            {hasMultipleForms && request.formName ? (
                              <span className="rounded bg-gray-100 px-1.5 py-0.5 text-xs text-gray-700">
                                {request.formName}
                              </span>
                            ) : (
                              <></>
                            )}
                          </span>
                          <span className="mt-0.5 block text-sm font-medium text-gray-900 [overflow-wrap:anywhere]">
                            {request.title}
                          </span>
                          <span className="mt-0.5 block text-xs text-gray-500">
                            {t("requests.lastActivity", {
                              when: writeRequestTime(request.lastActivityAt),
                            })}
                          </span>
                        </span>
                        <StateBadge state={request.state} />
                      </button>
                    </li>
                  );
                },
              )}
            </ul>
          )}
        </div>
      </div>
    );
  };

  return (
    <Page title={t("nav.requests")} isTitleTranslated={true}>
      {renderContent()}
    </Page>
  );
};

export default RequestsPage;
