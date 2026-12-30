import {
  buildFormSubmissionRequest,
  formatFormRetryAfter,
  FormFailure,
  FormFailureKind,
  FormStage,
  getFormFailure,
  getFormFailureMessage,
  loadPublicForm,
  loadPublicFormOnCustomDomain,
  normalizeFormShareKey,
  submitPublicForm,
  submitPublicFormOnCustomDomain,
} from "../Utils/Form";
import FormSignInView from "../Components/FormSignIn/FormSignInView";
import FormFollowUpView from "../Components/FormFollowUp/FormFollowUpView";
import {
  FormFollowUpView as FollowUpView,
  getSubmissionFollowUpView,
  keepFormFollowUpView,
  takeFormFollowUpView,
} from "../Utils/FormFollowUp";
import { getFormDomainPageOrigin } from "../Utils/FormDomainPage";
import {
  FormSignInTarget,
  describeFormSignInError,
  exchangeFormLoginCode,
  loadFormSignInState,
  renewFormSession,
  signOutOfForm,
} from "../Utils/FormSignIn";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import {
  FORM_LOGIN_CODE_PARAMETER,
  FORM_RESET_PASSWORD_PARAMETER,
  FormSignInState,
} from "Common/Types/Form/FormPrivateUserSignIn";
import AuthPageSkeleton from "Common/UI/Components/AuthPage/AuthPageSkeleton";
import { isKnownFormMessage } from "../Utils/FormMessage";
import IconProp from "Common/Types/Icon/IconProp";
import { PublicFormImage } from "Common/Types/Form/FormBranding";
import { PublicFormRequestHeading } from "Common/Types/Form/FormFollowUp";
import {
  findPublicFormTemplate,
  getPublicFormForTemplate,
  getPublicFormStartTemplate,
  isPublicFormFileField,
  PublicForm,
  PublicFormField,
  PublicFormSubmissionRequest,
  PublicFormSubmissionResult,
  PublicFormTemplate,
} from "Common/Types/Form/FormPublic";
import {
  FORM_TEMPLATE_QUERY_PARAMETER,
  readFormTemplateIdFromSearch,
} from "Common/Types/Form/FormTemplate";
import { JSONObject } from "Common/Types/JSON";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import Button, { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Captcha from "Common/UI/Components/Captcha/Captcha";
import BasicForm from "Common/UI/Components/Forms/BasicForm";
import { CustomElementProps } from "Common/UI/Components/Forms/Types/Field";
import Fields from "Common/UI/Components/Forms/Types/Fields";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import Icon from "Common/UI/Components/Icon/Icon";
import MarkdownViewer from "Common/UI/Components/Markdown.tsx/LazyMarkdownViewer";
import { showPublicFormFavicon } from "Common/UI/Components/PublicForm/PublicFormFavicon";
import {
  buildPublicFormFields,
  getPublicFormFilesProblem,
  getPublicFormInitialValues,
} from "Common/UI/Components/PublicForm/PublicFormFields";
import PublicFormLogo from "Common/UI/Components/PublicForm/PublicFormLogo";
import PublicFormTemplatePicker from "Common/UI/Components/PublicForm/PublicFormTemplatePicker";
import { CAPTCHA_ENABLED, CAPTCHA_SITE_KEY } from "Common/UI/Config";
import Navigation from "Common/UI/Utils/Navigation";
import React, {
  FunctionComponent,
  ReactElement,
  ReactNode,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
} from "react";
import { useTranslation } from "react-i18next";
import { Params, useParams } from "react-router-dom";
import { formatReaderFigure } from "Common/Types/DateLanguage";

/*
 * The page anybody with a form's link opens to fill it in, with or without a
 * OneUptime account: /accounts/form/:shareKey (and the incident form links
 * shared before Forms replaced them, /accounts/incident-form/:shareKey,
 * which App sends here) - and the root of a form's own domain, such as
 * https://report.acme.com/ (isOnCustomDomain), where the page names no key:
 * it reads and submits the form on that domain, and the server finds the
 * form by the domain (Utils/FormDomainPage). Everything else is the same on
 * both, every check included; only the page's chrome is its owner's there -
 * the form's own logo or none, never OneUptime's.
 *
 * It reads the form's questions, asks them, and sends the answers - all
 * through FormAPI, the one client that never refreshes, signs out or
 * navigates on a refusal. Every failure is shown on this page, next to the
 * form, so a submitter never loses what they typed and a visitor who is also
 * signed in to OneUptime keeps their session.
 *
 * The questions are drawn by buildPublicFormFields, the builder the
 * dashboard's form preview draws them with, so what an admin previews is
 * what a submitter sees.
 *
 * The form's branding comes with its questions: its logo replaces the
 * OneUptime logo at the top of every screen that has the form (the form
 * and the thank-you screen), and its favicon is the tab's icon while the
 * form is open. A link that leads to no form shows OneUptime's.
 *
 * A form with templates lists them over its questions. The page opens with
 * the template its link names (?template=<id>), else the form's default,
 * else none; choosing another starts the form over from that template's
 * answers, and the address follows the choice, so the link in the address
 * bar opens the form the way it is now. A template can ask the questions its
 * own way - make one required, optional or hidden - so the page asks the
 * form as the chosen template asks it (getPublicFormForTemplate). The
 * submission names the template it started from, and the server holds it to
 * the same questions and answers the ones it was not asked from it.
 *
 * A form that takes no more submissions is not available, but the requests
 * it took are: whoever comes with a request's link, or signs in where the
 * form asks for it, opens their request here as before. There is no form to
 * go back to then, so the page is named after what the request's answer
 * says of the form.
 */

const CAPTCHA_TOKEN_KEY: string = "captchaToken";

// A locale file's whole-sentence keys contain dots and colons of their own.
const FLAT_KEY_OPTIONS: { keySeparator: false; nsSeparator: false } = {
  keySeparator: false,
  nsSeparator: false,
};

interface PageShellProps {
  // The form's name. Left out on a screen that has no form to name.
  heading?: string | undefined;
  // For the page to move focus to the heading; see FormPage.
  headingRef?: React.RefObject<HTMLHeadingElement> | undefined;
  // A card holding one short message rather than a form.
  isNarrow?: boolean | undefined;
  // The form's own logo and what it says. Without one, the OneUptime logo.
  logo?: PublicFormImage | undefined;
  logoAltText?: string | undefined;
  // On the form's own domain: the form's logo or none, never OneUptime's.
  isOnCustomDomain?: boolean | undefined;
  children: ReactNode;
}

// The layout every Accounts page shares: the logo, a heading, one card.
const PageShell: FunctionComponent<PageShellProps> = (
  props: PageShellProps,
): ReactElement => {
  const widthClassName: string = props.isNarrow ? "max-w-md" : "max-w-2xl";

  // Whether a logo is drawn above the heading: the heading leads otherwise.
  const hasLogo: boolean = !props.isOnCustomDomain || Boolean(props.logo);

  return (
    <div className="flex min-h-full flex-col justify-center px-4 py-8 sm:px-6 sm:py-12 lg:px-8">
      <div className={`mx-auto w-full ${widthClassName}`}>
        <PublicFormLogo
          logo={props.logo}
          altText={props.logoAltText}
          showProductLogo={!props.isOnCustomDomain}
        />
        {props.heading ? (
          <h1
            ref={props.headingRef}
            tabIndex={props.headingRef ? -1 : undefined}
            className={`${
              hasLogo ? "mt-5 sm:mt-6 " : ""
            }text-center text-2xl font-semibold tracking-tight text-gray-900 [overflow-wrap:anywhere] focus:outline-none sm:text-3xl`}
          >
            {props.heading}
          </h1>
        ) : (
          <></>
        )}
      </div>

      <div className={`mx-auto mt-6 w-full sm:mt-8 ${widthClassName}`}>
        <div className="rounded-xl border border-gray-200 bg-white px-4 py-6 shadow-sm sm:px-8 sm:py-8">
          {props.children}
        </div>
      </div>
    </div>
  );
};

export interface FormPageProps {
  /*
   * The form on its owner's own domain (Utils/FormDomainPage), at its root:
   * read and submitted on that domain, naming no key.
   */
  isOnCustomDomain?: boolean | undefined;
}

/*
 * A form that asks its visitors to sign in (#10249), as its sign-in state
 * says: which form the sign-in routes are for, its name, who is signed in
 * on this host - null until somebody is - and, opened from an invitation
 * or a reset link, its token; or what went wrong exchanging a single
 * sign-on code.
 */
interface FormPageSignIn {
  target: FormSignInTarget;
  name: string;
  signedInAs: string | null;
  resetToken: string | null;
  error: string | null;
}

/*
 * A parameter the page was opened with, taken out of the address - with
 * replaceState, so neither Back nor a bookmark keeps it - or null.
 */
const takeAddressParameter: (name: string) => string | null = (
  name: string,
): string | null => {
  try {
    const address: globalThis.URL = new globalThis.URL(window.location.href);
    const value: string | null = address.searchParams.get(name);

    if (value === null) {
      return null;
    }

    address.searchParams.delete(name);
    window.history.replaceState(
      window.history.state,
      "",
      `${address.pathname}${address.search}${address.hash}`,
    );

    return value || null;
  } catch {
    return null;
  }
};

// The answer a form gives a visitor it asks to sign in, until they have.
const isSignInRequiredAnswer: (error: unknown) => boolean = (
  error: unknown,
): boolean => {
  return error instanceof HTTPErrorResponse && error.statusCode === 401;
};

const FormPage: (props: FormPageProps) => JSX.Element = (
  props: FormPageProps,
) => {
  const { t, i18n } = useTranslation();
  const params: Readonly<Params<string>> = useParams();

  const isOnCustomDomain: boolean = props.isOnCustomDomain === true;

  // On the form's own domain there is no key: the domain is the form's link.
  const shareKey: string | null = isOnCustomDomain
    ? null
    : normalizeFormShareKey(params["shareKey"]);

  const [form, setForm] = useState<PublicForm | null>(null);
  const [loadFailure, setLoadFailure] = useState<FormFailure | null>(null);

  // A form that asks its visitors to sign in (#10249); null for one that does not.
  const [signIn, setSignIn] = useState<FormPageSignIn | null>(null);

  // A form that takes no more submissions: only the requests it took open.
  const [isClosed, setIsClosed] = useState<boolean>(false);

  // What such a form is called, once a request of it, or My requests, says so.
  const [requestHeading, setRequestHeading] =
    useState<PublicFormRequestHeading | null>(null);

  // Bumped by "Try again" on a form that could not be loaded.
  const [loadAttempt, setLoadAttempt] = useState<number>(0);

  const [isSubmitting, setIsSubmitting] = useState<boolean>(false);

  /*
   * How much of a submission with files has been sent, 0 to 100, while it is
   * being sent; null otherwise. Files make a submission long to send.
   */
  const [uploadPercent, setUploadPercent] = useState<number | null>(null);
  const isSubmittingRef: React.MutableRefObject<boolean> =
    useRef<boolean>(false);

  const [submitFailure, setSubmitFailure] = useState<FormFailure | null>(null);

  const [result, setResult] = useState<PublicFormSubmissionResult | null>(null);

  // Bumped by "Submit another response": a new key is a fresh, empty form.
  const [formInstance, setFormInstance] = useState<number>(0);

  // The template the form was filled in from; null for none.
  const [templateId, setTemplateId] = useState<string | null>(null);

  /*
   * The form's follow-ups (Components/FormFollowUp): the request or My
   * requests this page shows in place of the form - opened from a link's
   * address parameter, the thank-you screen or My requests, and kept for
   * this tab, so a reload or a single sign-on round trip comes back to it.
   */
  const followUpKey: string = shareKey
    ? shareKey
    : `custom-domain:${getFormDomainPageOrigin()}`;

  const [followUpView, setFollowUpView] = useState<FollowUpView | null>(
    (): FollowUpView | null => {
      return takeFormFollowUpView(followUpKey);
    },
  );

  const openFollowUpView: (view: FollowUpView | null) => void = (
    view: FollowUpView | null,
  ): void => {
    keepFormFollowUpView(followUpKey, view);
    setFollowUpView(view);
    window.scrollTo(0, 0);
  };

  /*
   * Why there is nothing to show: what went wrong, or that the form takes no
   * more submissions and the visitor did not come for a request.
   */
  const shownFailure: FormFailure | null =
    loadFailure ||
    (isClosed && !followUpView
      ? { kind: FormFailureKind.NotAvailable, retryAfterSeconds: 0 }
      : null);

  const [captchaResetSignal, setCaptchaResetSignal] = useState<number>(0);

  /*
   * Where focus goes when the page swaps one view for another. The button
   * that had it - Submit, "Submit another response", "Try again" - leaves
   * with the view it was in, and focus would fall to <body>: a screen reader
   * user would hear nothing of what replaced it - not even that the
   * submission went through, or its reference number.
   */
  const successHeadingRef: React.RefObject<HTMLHeadingElement> =
    useRef<HTMLHeadingElement>(null);
  const pageHeadingRef: React.RefObject<HTMLHeadingElement> =
    useRef<HTMLHeadingElement>(null);
  // Set by "Try again": the view that loads next takes focus on its heading.
  const focusHeadingOnLoadRef: React.MutableRefObject<boolean> =
    useRef<boolean>(false);
  const referenceId: string = useId();

  useEffect(() => {
    if (result) {
      successHeadingRef.current?.focus();
    }
  }, [result]);

  const isShownFailure: boolean = Boolean(shownFailure);

  useEffect(() => {
    if (!focusHeadingOnLoadRef.current || (!form && !isShownFailure)) {
      return;
    }

    focusHeadingOnLoadRef.current = false;
    pageHeadingRef.current?.focus();
  }, [form, isShownFailure]);

  /*
   * hCaptcha only where the server asks for it AND this install has a site
   * key to draw it with. A server that wants a captcha the page cannot show
   * refuses the submission with its own message, which is shown as it is.
   */
  const isCaptchaShown: boolean = Boolean(
    form && form.isCaptchaRequired && CAPTCHA_ENABLED && CAPTCHA_SITE_KEY,
  );

  useEffect(() => {
    /*
     * Not a key at all: say what the server would say about it, without
     * asking - see normalizeFormShareKey for why it must not be.
     */
    if (!isOnCustomDomain && !shareKey) {
      setForm(null);
      setLoadFailure({
        kind: FormFailureKind.NotAvailable,
        retryAfterSeconds: 0,
      });
      return;
    }

    // A slow answer for a link the visitor already left must not land.
    let isCurrent: boolean = true;

    setForm(null);
    setLoadFailure(null);
    setIsClosed(false);
    setRequestHeading(null);

    /*
     * The form's sign-in first (#10249): on a form that asks its visitors
     * to sign in, single sign-on's code is exchanged, a link's reset token
     * is taken, and a session whose access token ran out is renewed -
     * before the form is read, which it is only for somebody signed in, and
     * only while it takes submissions.
     */
    // Whether the form asks its visitors to sign in, once its state is read.
    let requiresSignIn: boolean = false;

    const prepareSignIn: () => Promise<boolean> =
      async (): Promise<boolean> => {
        const state: FormSignInState = await loadFormSignInState(shareKey);

        if (!state.requireSignIn || !state.formId) {
          if (isCurrent) {
            setSignIn(null);
            setIsClosed(!state.isAcceptingSubmissions);
          }
          return state.isAcceptingSubmissions;
        }

        requiresSignIn = true;

        const target: FormSignInTarget = {
          formId: state.formId,
          isOnCustomDomain: isOnCustomDomain,
        };

        let error: string | null = null;
        let signedInAs: string | null = state.signedInAs || null;

        const loginCode: string | null = takeAddressParameter(
          FORM_LOGIN_CODE_PARAMETER,
        );

        if (loginCode) {
          try {
            await exchangeFormLoginCode(target, loginCode);
            signedInAs =
              (await loadFormSignInState(shareKey)).signedInAs || null;
          } catch (err) {
            error = describeFormSignInError(err);
          }
        }

        const resetToken: string | null = takeAddressParameter(
          FORM_RESET_PASSWORD_PARAMETER,
        );

        if (!signedInAs && !resetToken) {
          signedInAs = await renewFormSession(target);
        }

        if (isCurrent) {
          setSignIn({
            target: target,
            name: state.name || "",
            signedInAs: resetToken ? null : signedInAs,
            resetToken: resetToken,
            error: error,
          });
          setIsClosed(!state.isAcceptingSubmissions);
        }

        return (
          state.isAcceptingSubmissions && Boolean(signedInAs) && !resetToken
        );
      };

    prepareSignIn()
      .then((mayRead: boolean) => {
        if (!mayRead) {
          return null;
        }

        return shareKey
          ? loadPublicForm(shareKey)
          : loadPublicFormOnCustomDomain();
      })
      .then((loadedForm: PublicForm | null) => {
        if (isCurrent && loadedForm) {
          const startTemplate: PublicFormTemplate | undefined =
            getPublicFormStartTemplate({
              form: loadedForm,
              requestedTemplateId: readFormTemplateIdFromSearch(
                Navigation.getQueryString(),
              ),
            });

          setTemplateId(startTemplate ? startTemplate.id : null);
          setForm(loadedForm);
        }
      })
      .catch((error: unknown) => {
        if (!isCurrent) {
          return;
        }

        // A session that ended between the sign-in state and the read: sign in.
        if (requiresSignIn && isSignInRequiredAnswer(error)) {
          setSignIn((previous: FormPageSignIn | null) => {
            return previous
              ? { ...previous, signedInAs: null, error: null }
              : previous;
          });
          return;
        }

        setLoadFailure(getFormFailure(error));
      });

    return () => {
      isCurrent = false;
    };
  }, [shareKey, isOnCustomDomain, loadAttempt]);

  /*
   * The form's name and branding: its own, or what a request says of a form
   * that takes no more submissions.
   */
  const heading: PublicFormRequestHeading | null = form
    ? {
        formName: form.name,
        logo: form.logo,
        logoAltText: form.logoAltText,
        favicon: form.favicon,
      }
    : isClosed
      ? requestHeading
      : null;

  /*
   * The tab is named after the form while it is open - its name and nothing
   * else, since the name is already on the page. Put back on the way out.
   */
  const formName: string = heading ? heading.formName : "";

  useEffect(() => {
    if (!formName) {
      return;
    }

    const previousTitle: string = document.title;
    document.title = formName;

    return () => {
      document.title = previousTitle;
    };
  }, [formName]);

  /*
   * The form's favicon is the tab's icon while it is open, and the page's
   * own comes back on the way out.
   */
  const favicon: PublicFormImage | undefined = heading?.favicon;

  useEffect(() => {
    if (!favicon) {
      return;
    }

    return showPublicFormFavicon({ document: document, favicon: favicon });
  }, [favicon]);

  type TranslateMessageFunction = (message: string) => string;

  // Only the sentences a locale file has are looked up; see FormMessage.
  const translateMessage: TranslateMessageFunction = (
    message: string,
  ): string => {
    if (!isKnownFormMessage(message)) {
      return message;
    }

    return t(message, { ...FLAT_KEY_OPTIONS, defaultValue: message });
  };

  type DescribeFailureFunction = (data: {
    failure: FormFailure;
    stage: FormStage;
  }) => { message: string; retryAfter: string | null };

  // What to tell the submitter, in their language, and when to come back.
  const describeFailure: DescribeFailureFunction = (data: {
    failure: FormFailure;
    stage: FormStage;
  }): { message: string; retryAfter: string | null } => {
    const when: string | null =
      data.failure.kind === FormFailureKind.RateLimited
        ? formatFormRetryAfter(
            data.failure.retryAfterSeconds,
            i18n.resolvedLanguage || i18n.language,
          )
        : null;

    return {
      message: translateMessage(getFormFailureMessage(data)),
      retryAfter: when ? t("form.retryAfter", { when: when }) : null,
    };
  };

  // The template the form is filled in from, while the form has it.
  const template: PublicFormTemplate | undefined = useMemo(():
    | PublicFormTemplate
    | undefined => {
    return form ? findPublicFormTemplate(form, templateId) : undefined;
  }, [form, templateId]);

  /*
   * The form as that template asks it: the questions it asks, each required
   * as it says. The server holds the submission to the same questions.
   */
  const askedForm: PublicForm | null = useMemo((): PublicForm | null => {
    return form ? getPublicFormForTemplate({ form, template }) : null;
  }, [form, template]);

  const fields: Fields<JSONObject> = useMemo((): Fields<JSONObject> => {
    if (!askedForm) {
      return [];
    }

    const formFields: Fields<JSONObject> = buildPublicFormFields(askedForm);

    if (isCaptchaShown) {
      formFields.push({
        field: { [CAPTCHA_TOKEN_KEY]: true },
        fieldType: FormFieldSchemaType.CustomComponent,
        title: t("captcha.title"),
        description: t("captcha.description"),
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

    return formFields;
  }, [askedForm, t, isCaptchaShown, captchaResetSignal]);

  /*
   * The option a question chooses to begin with (the form's own severity),
   * and the answers of the template the form is filled in from.
   */
  const initialValues: JSONObject = useMemo((): JSONObject => {
    return form ? getPublicFormInitialValues(form, template) : {};
  }, [form, template]);

  type ChooseTemplateFunction = (chosen: string | null) => void;

  /*
   * Another template: the form starts over from its answers - a fresh form,
   * as "Submit another response" makes one - and the address names it.
   */
  const chooseTemplate: ChooseTemplateFunction = (
    chosen: string | null,
  ): void => {
    setTemplateId(chosen);
    setSubmitFailure(null);
    setFormInstance((instance: number): number => {
      return instance + 1;
    });
    Navigation.setQueryString({ [FORM_TEMPLATE_QUERY_PARAMETER]: chosen });
  };

  type SubmitFunction = (values: JSONObject) => Promise<void>;

  const submit: SubmitFunction = async (values: JSONObject): Promise<void> => {
    if (!form || (!shareKey && !isOnCustomDomain) || isSubmittingRef.current) {
      return;
    }

    /*
     * The files of the whole response, before anything is sent: so many, and
     * so large together, at most - the server's own sentence, shown in the
     * submitter's language, and no captcha answer spent on it.
     */
    const filesProblem: string | null = askedForm
      ? getPublicFormFilesProblem({ form: askedForm, values: values })
      : null;

    if (filesProblem) {
      setSubmitFailure({
        kind: FormFailureKind.Refused,
        serverMessage: filesProblem,
        retryAfterSeconds: 0,
      });
      return;
    }

    const hasFiles: boolean = Boolean(
      askedForm &&
        askedForm.fields.some((field: PublicFormField): boolean => {
          return isPublicFormFileField(field);
        }),
    );

    isSubmittingRef.current = true;
    setIsSubmitting(true);
    setSubmitFailure(null);
    setUploadPercent(hasFiles ? 0 : null);

    try {
      const request: PublicFormSubmissionRequest = buildFormSubmissionRequest({
        form: form,
        values: values,
        captchaToken:
          isCaptchaShown && typeof values[CAPTCHA_TOKEN_KEY] === "string"
            ? (values[CAPTCHA_TOKEN_KEY] as string)
            : undefined,
        templateId: templateId,
      });

      const onProgress: ((percent: number) => void) | undefined = hasFiles
        ? (percent: number): void => {
            setUploadPercent(percent);
          }
        : undefined;

      const send: () => Promise<PublicFormSubmissionResult> =
        async (): Promise<PublicFormSubmissionResult> => {
          return shareKey
            ? await submitPublicForm(shareKey, request, onProgress)
            : await submitPublicFormOnCustomDomain(request, onProgress);
        };

      let submitted: PublicFormSubmissionResult;

      try {
        submitted = await send();
      } catch (firstError: unknown) {
        /*
         * A form that asks its visitors to sign in (#10249), whose access
         * token ran out while its visitor answered: renewed once, and sent
         * again; without a session the visitor is asked to sign in.
         */
        if (!signIn || !isSignInRequiredAnswer(firstError)) {
          throw firstError;
        }

        if (!(await renewFormSession(signIn.target))) {
          setSignIn({ ...signIn, signedInAs: null, error: null });
          throw firstError;
        }

        submitted = await send();
      }

      setResult(submitted);

      // The thank-you card is far shorter than the form it replaces.
      window.scrollTo(0, 0);
    } catch (error: unknown) {
      setSubmitFailure(getFormFailure(error));

      /*
       * A captcha answer is good for one request, and the server checks it
       * before it reads the answers - so even a submission refused for its
       * answers has spent it. A fresh challenge, every time.
       */
      if (isCaptchaShown) {
        setCaptchaResetSignal((signal: number): number => {
          return signal + 1;
        });
      }
    } finally {
      isSubmittingRef.current = false;
      setIsSubmitting(false);
      setUploadPercent(null);
    }
  };

  const startAnotherResponse: () => void = (): void => {
    setResult(null);
    setSubmitFailure(null);
    setFormInstance((instance: number): number => {
      return instance + 1;
    });
  };

  /*
   * A form that asks its visitors to sign in, and nobody has on this host
   * (#10249): its sign-in, titled with its name - nothing else of the form.
   * One that takes no more submissions asks whoever comes for a request, or
   * to choose the password they were sent a link for.
   */
  if (
    signIn &&
    !signIn.signedInAs &&
    !loadFailure &&
    (!isClosed || followUpView || signIn.resetToken)
  ) {
    return (
      <PageShell
        heading={signIn.name}
        isNarrow={true}
        isOnCustomDomain={isOnCustomDomain}
      >
        <FormSignInView
          target={signIn.target}
          resetToken={signIn.resetToken}
          initialError={signIn.error}
          onSignedIn={() => {
            setLoadAttempt((attempt: number): number => {
              return attempt + 1;
            });
          }}
        />
      </PageShell>
    );
  }

  if (shownFailure) {
    const failure: { message: string; retryAfter: string | null } =
      describeFailure({
        failure: shownFailure,
        stage: FormStage.Load,
      });

    // Worth another go: a limit that lapses, a server that comes back.
    const canTryAgain: boolean =
      shownFailure.kind === FormFailureKind.RateLimited ||
      shownFailure.kind === FormFailureKind.Unavailable;

    let icon: IconProp = IconProp.Alert;

    if (shownFailure.kind === FormFailureKind.NotAvailable) {
      icon = IconProp.ClipboardDocumentList;
    } else if (shownFailure.kind === FormFailureKind.NetworkNotAllowed) {
      icon = IconProp.Lock;
    } else if (shownFailure.kind === FormFailureKind.RateLimited) {
      icon = IconProp.Clock;
    }

    return (
      <PageShell isNarrow={true} isOnCustomDomain={isOnCustomDomain}>
        <div className="text-center" data-testid="form-load-failure">
          <div className="mx-auto flex h-12 w-12 items-center justify-center rounded-full bg-gray-100">
            <Icon icon={icon} className="h-6 w-6 text-gray-500" />
          </div>
          <h1
            ref={pageHeadingRef}
            tabIndex={-1}
            className="mt-4 text-base font-medium leading-7 text-gray-900 focus:outline-none"
          >
            {failure.message}
          </h1>
          {failure.retryAfter ? (
            <p className="mt-2 text-sm text-gray-600">{failure.retryAfter}</p>
          ) : (
            <></>
          )}
          {canTryAgain ? (
            <div className="mt-6 flex justify-center">
              <Button
                title={t("form.tryAgain")}
                isTitleTranslated={true}
                buttonStyle={ButtonStyleType.NORMAL}
                icon={IconProp.Refresh}
                dataTestId="form-try-again"
                onClick={() => {
                  focusHeadingOnLoadRef.current = true;
                  setLoadAttempt((attempt: number): number => {
                    return attempt + 1;
                  });
                }}
              />
            </div>
          ) : (
            <></>
          )}
          {isClosed && signIn && signIn.signedInAs ? (
            <div className="mt-6 flex justify-center">
              <Button
                title={t("formFollowUp.myRequests")}
                isTitleTranslated={true}
                buttonStyle={ButtonStyleType.NORMAL}
                dataTestId="form-my-requests-link"
                onClick={() => {
                  openFollowUpView({ kind: "mine" });
                }}
              />
            </div>
          ) : (
            <></>
          )}
        </div>
      </PageShell>
    );
  }

  if (followUpView && (form || isClosed)) {
    return (
      <PageShell
        heading={heading?.formName}
        logo={heading?.logo}
        logoAltText={heading?.logoAltText}
        isOnCustomDomain={isOnCustomDomain}
      >
        <FormFollowUpView
          target={{ shareKey: shareKey }}
          view={followUpView}
          isSignInForm={Boolean(signIn)}
          onOpenView={openFollowUpView}
          onHeadingLoaded={setRequestHeading}
          onBackToForm={
            isClosed
              ? undefined
              : () => {
                  openFollowUpView(null);
                  startAnotherResponse();
                }
          }
        />
      </PageShell>
    );
  }

  if (!form) {
    return <AuthPageSkeleton fields={3} />;
  }

  if (result) {
    return (
      <PageShell
        heading={form.name}
        logo={form.logo}
        logoAltText={form.logoAltText}
        isOnCustomDomain={isOnCustomDomain}
      >
        <div className="text-center" data-testid="form-success">
          <div className="mx-auto flex h-12 w-12 items-center justify-center rounded-full bg-emerald-50">
            <Icon
              icon={IconProp.CheckCircle}
              className="h-7 w-7 text-emerald-600"
            />
          </div>
          {/* Read out with the reference number, when there is one. */}
          <h2
            ref={successHeadingRef}
            tabIndex={-1}
            aria-describedby={result.reference ? referenceId : undefined}
            className="mt-4 text-lg font-semibold text-gray-900 focus:outline-none"
          >
            {t("form.successTitle")}
          </h2>
          {result.reference ? (
            <p
              id={referenceId}
              className="mt-2 text-sm text-gray-600"
              data-testid="form-reference"
            >
              {t("form.reference", {
                reference: result.reference,
              })}
            </p>
          ) : (
            <></>
          )}
        </div>
        {result.successMessage ? (
          <div
            className="mt-6 border-t border-gray-100 pt-6 text-sm text-gray-700"
            data-testid="form-success-message"
          >
            <MarkdownViewer text={result.successMessage} />
          </div>
        ) : (
          <></>
        )}
        {result.followUp ? (
          <div
            className="mt-6 border-t border-gray-100 pt-6 text-center"
            data-testid="form-follow-up"
          >
            {result.followUp.emailedTo ? (
              <p className="text-sm text-gray-700 [overflow-wrap:anywhere]">
                {t("formFollowUp.emailedLink", {
                  email: result.followUp.emailedTo,
                })}
              </p>
            ) : (
              <></>
            )}
            <div className="mt-4 flex justify-center">
              <Button
                title={t("formFollowUp.openRequest")}
                isTitleTranslated={true}
                buttonStyle={ButtonStyleType.PRIMARY}
                dataTestId="form-open-request"
                onClick={() => {
                  if (result.followUp) {
                    openFollowUpView(
                      getSubmissionFollowUpView(result.followUp),
                    );
                  }
                }}
              />
            </div>
          </div>
        ) : (
          <></>
        )}
        <div className="mt-8 flex justify-center">
          <Button
            title={t("form.submitAnother")}
            isTitleTranslated={true}
            buttonStyle={ButtonStyleType.NORMAL}
            dataTestId="form-submit-another"
            onClick={startAnotherResponse}
          />
        </div>
      </PageShell>
    );
  }

  const submitError: { message: string; retryAfter: string | null } | null =
    submitFailure
      ? describeFailure({
          failure: submitFailure,
          stage: FormStage.Submit,
        })
      : null;

  return (
    <PageShell
      heading={form.name}
      headingRef={pageHeadingRef}
      logo={form.logo}
      logoAltText={form.logoAltText}
      isOnCustomDomain={isOnCustomDomain}
    >
      {signIn && signIn.signedInAs ? (
        <div
          className="mb-6 flex flex-wrap items-center justify-between gap-2 border-b border-gray-100 pb-4 text-sm text-gray-600"
          data-testid="form-signed-in-as"
        >
          <span className="[overflow-wrap:anywhere]">
            {t("formSignIn.signedInAs", { email: signIn.signedInAs })}
          </span>
          {form.isFollowUpOn ? (
            <button
              type="button"
              className="font-medium text-indigo-600 hover:text-indigo-500"
              data-testid="form-my-requests-link"
              onClick={() => {
                openFollowUpView({ kind: "mine" });
              }}
            >
              {t("formFollowUp.myRequests")}
            </button>
          ) : (
            <></>
          )}
          <button
            type="button"
            className="font-medium text-indigo-600 hover:text-indigo-500"
            data-testid="form-sign-out"
            onClick={() => {
              const target: FormSignInTarget = signIn.target;

              void signOutOfForm(target).then(() => {
                setForm(null);
                setSignIn({
                  ...signIn,
                  signedInAs: null,
                  resetToken: null,
                  error: null,
                });
              });
            }}
          >
            {t("formSignIn.signOut")}
          </button>
        </div>
      ) : (
        <></>
      )}
      {form.description ? (
        <div
          className="mb-6 border-b border-gray-100 pb-6 text-sm text-gray-700"
          data-testid="form-about"
        >
          <MarkdownViewer text={form.description} />
        </div>
      ) : (
        <></>
      )}
      {form.templates && form.templates.length > 0 ? (
        <PublicFormTemplatePicker
          templates={form.templates}
          selectedTemplateId={templateId}
          label={t("form.templateLabel")}
          description={t("form.templateDescription")}
          emptyLabel={t("form.templateNone")}
          onChange={chooseTemplate}
          dataTestId="form-template-picker"
        />
      ) : (
        <></>
      )}
      <BasicForm
        key={formInstance}
        id="public-form"
        fields={fields}
        initialValues={initialValues}
        showAsColumns={1}
        maxPrimaryButtonWidth={true}
        /*
         * Not on arrival - the submitter reads what the form is for first -
         * but the fresh form "Submit another response" opens starts at its
         * first question.
         */
        disableAutofocus={formInstance === 0}
        isLoading={isSubmitting}
        submitButtonText={t("common.submit")}
        onSubmit={(values: FormValues<JSONObject>) => {
          void submit(values as JSONObject);
        }}
        footer={
          isSubmitting && uploadPercent !== null ? (
            <div
              className="mt-4"
              role="status"
              aria-live="polite"
              data-testid="form-upload-progress"
            >
              <div className="flex items-center justify-between text-sm text-gray-600">
                <span>{t("form.uploadingFiles")}</span>
                <span className="tabular-nums">
                  {formatReaderFigure(uploadPercent, {
                    decimals: 0,
                    isPercent: true,
                  })}
                </span>
              </div>
              <div className="mt-2 h-1.5 overflow-hidden rounded-full bg-gray-200">
                <div
                  className="h-full rounded-full bg-indigo-500 transition-all duration-300"
                  style={{ width: `${uploadPercent}%` }}
                ></div>
              </div>
            </div>
          ) : submitError ? (
            <div className="mt-4">
              <Alert
                type={AlertType.DANGER}
                dataTestId="form-submit-error"
                title={
                  /*
                   * An element, not a string: Alert would look a string up in
                   * the locale files, and the server's words can quote a
                   * question's label. translateMessage already did the
                   * looking up.
                   */
                  <span>
                    {submitError.message}
                    {submitError.retryAfter ? (
                      <span className="mt-1 block">
                        {submitError.retryAfter}
                      </span>
                    ) : (
                      <></>
                    )}
                  </span>
                }
              />
            </div>
          ) : (
            <></>
          )
        }
      />
    </PageShell>
  );
};

export default FormPage;
