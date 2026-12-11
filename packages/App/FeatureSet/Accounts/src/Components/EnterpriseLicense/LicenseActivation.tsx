import { ENTERPRISE_LICENSE_PAGE_OFFLINE_TOKEN_API_URL } from "../../Utils/ApiPaths";
import {
  ActivationSnippets,
  LICENSE_TOKEN_FILE_NAME,
  canCreateTokenFor,
  parseOfflineToken,
} from "../../Utils/EnterpriseLicensePage";
import { isKnownEnterpriseLicensePageMessage } from "../../Utils/EnterpriseLicensePageMessage";
import CodeSnippet from "./CodeSnippet";
import LicenseSection from "./LicenseSection";
import MailtoSentence from "./MailtoSentence";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import OneUptimeDate from "Common/Types/Date";
import {
  EnterpriseLicensePageDetails,
  EnterpriseLicensePageOfflineToken,
} from "Common/Types/EnterpriseLicense/EnterpriseLicensePage";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import Button, { ButtonStyleType } from "Common/UI/Components/Button/Button";
import BasicForm from "Common/UI/Components/Forms/BasicForm";
import Fields from "Common/UI/Components/Forms/Types/Fields";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import { Tab } from "Common/UI/Components/Tabs/Tab";
import Tabs from "Common/UI/Components/Tabs/Tabs";
import API from "Common/UI/Utils/API/API";
import downloadFile from "Common/UI/Utils/DownloadFile";
import React, {
  FunctionComponent,
  ReactElement,
  ReactNode,
  useMemo,
  useState,
} from "react";
import { useTranslation } from "react-i18next";

export const LICENSE_ACTIVATION_TEST_ID: string =
  "enterprise-license-activation";
export const OFFLINE_TOKEN_FORM_TEST_ID: string =
  "enterprise-license-offline-token-form";
export const OFFLINE_TOKEN_TEST_ID: string = "enterprise-license-offline-token";
export const OFFLINE_TOKEN_UNAVAILABLE_TEST_ID: string =
  "enterprise-license-offline-token-unavailable";

// An installation's instance ID: a UUID, as Settings > License shows it.
const INSTANCE_ID_PATTERN: RegExp =
  /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;

const FLAT_KEY_OPTIONS: { keySeparator: false; nsSeparator: false } = {
  keySeparator: false,
  nsSeparator: false,
};

export interface ComponentProps {
  details: EnterpriseLicensePageDetails;
  token: string;
  // A token was issued: the page reads the license's installations again.
  onOfflineTokenIssued: () => void;
}

interface StepProps {
  number: number;
  title: string;
  children: ReactNode;
  testId: string;
}

// One numbered step, its number in a circle at the start of its line.
const Step: FunctionComponent<StepProps> = (
  props: StepProps,
): ReactElement => {
  return (
    <li className="flex gap-3 sm:gap-4" data-testid={props.testId}>
      <span
        aria-hidden="true"
        className="flex h-7 w-7 flex-shrink-0 items-center justify-center rounded-full bg-indigo-50 text-sm font-semibold text-indigo-700"
      >
        {props.number}
      </span>
      <div className="min-w-0 flex-1">
        <h3 className="text-sm font-semibold text-gray-900 sm:text-base">
          {props.title}
        </h3>
        <div className="mt-1 text-sm text-gray-600">{props.children}</div>
      </div>
    </li>
  );
};

/*
 * How to apply the license, in three steps: run the Enterprise Edition
 * image, activate the license - online with the key, or offline with a
 * token made here for one installation - and see the installation report
 * in. The commands and settings are the docs' own
 * (Docs/Content/en/self-hosted/enterprise.md).
 */
const LicenseActivation: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { t } = useTranslation();

  const [isCreating, setIsCreating] = useState<boolean>(false);
  const [tokenError, setTokenError] = useState<string>("");
  const [issued, setIssued] =
    useState<EnterpriseLicensePageOfflineToken | null>(null);
  const [formKey, setFormKey] = useState<number>(0);

  const details: EnterpriseLicensePageDetails = props.details;

  const tokenFields: Fields<JSONObject> = useMemo((): Fields<JSONObject> => {
    return [
      {
        field: { instanceId: true },
        title: t("enterpriseLicense.instanceId"),
        fieldType: FormFieldSchemaType.Text,
        required: true,
        disableSpellCheck: true,
        placeholder: "00000000-0000-0000-0000-000000000000",
        isPlaceholderTranslated: true,
        dataTestId: "enterprise-license-instance-id",
      },
      {
        field: { isNonProduction: true },
        title: t("enterpriseLicense.nonProduction"),
        description: t("enterpriseLicense.nonProductionHelp"),
        fieldType: FormFieldSchemaType.Checkbox,
        required: false,
        dataTestId: "enterprise-license-non-production",
      },
    ];
  }, [t]);

  const createToken: (values: JSONObject) => Promise<void> = async (
    values: JSONObject,
  ): Promise<void> => {
    if (isCreating) {
      return;
    }

    const instanceId: string = String(values["instanceId"] || "")
      .trim()
      .toLowerCase();

    if (!INSTANCE_ID_PATTERN.test(instanceId)) {
      setTokenError(t("enterpriseLicense.instanceIdNotValid"));
      return;
    }

    if (!canCreateTokenFor(details, instanceId)) {
      setTokenError(
        t("enterpriseLicense.noMoreInstallations", {
          email: "sales@oneuptime.com",
        }),
      );
      return;
    }

    setIsCreating(true);
    setTokenError("");

    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.post<JSONObject>({
          url: URL.fromURL(ENTERPRISE_LICENSE_PAGE_OFFLINE_TOKEN_API_URL),
          data: {
            token: props.token,
            instanceId: instanceId,
            ...(values["isNonProduction"] === true
              ? { environment: "non-production" }
              : {}),
          },
        });

      if (response instanceof HTTPErrorResponse || response.isFailure()) {
        const message: string = API.getFriendlyMessage(response);

        setTokenError(
          isKnownEnterpriseLicensePageMessage(message)
            ? t(message, { ...FLAT_KEY_OPTIONS, defaultValue: message })
            : message,
        );
        return;
      }

      const token: EnterpriseLicensePageOfflineToken | null =
        parseOfflineToken(response.data);

      if (!token) {
        setTokenError(t("enterpriseLicense.tokenCouldNotBeRead"));
        return;
      }

      setIssued(token);
      props.onOfflineTokenIssued();
    } catch (err) {
      setTokenError(API.getFriendlyMessage(err));
    } finally {
      setIsCreating(false);
    }
  };

  const imageTabs: Array<Tab> = [
    {
      name: "Docker Compose",
      isName: true,
      children: (
        <div className="pt-3">
          <p>{t("enterpriseLicense.composeImageStep")}</p>
          <CodeSnippet
            code={ActivationSnippets.composeImage}
            testId="enterprise-license-compose-image"
          />
          <p className="mt-3">{t("enterpriseLicense.composeUpdateStep")}</p>
          <CodeSnippet
            code={ActivationSnippets.composeUpdate}
            testId="enterprise-license-compose-update"
          />
        </div>
      ),
    },
    {
      name: "Kubernetes",
      isName: true,
      children: (
        <div className="pt-3">
          <p>{t("enterpriseLicense.helmImageStep")}</p>
          <CodeSnippet
            code={ActivationSnippets.helmImage}
            testId="enterprise-license-helm-image"
          />
          <p className="mt-3">{t("enterpriseLicense.helmUpgradeStep")}</p>
          <CodeSnippet
            code={ActivationSnippets.helmUpgrade}
            testId="enterprise-license-helm-upgrade"
          />
        </div>
      ),
    },
  ];

  const renderIssuedToken: (
    token: EnterpriseLicensePageOfflineToken,
  ) => ReactElement = (
    token: EnterpriseLicensePageOfflineToken,
  ): ReactElement => {
    return (
      <div
        className="mt-3 rounded-lg border border-emerald-200 bg-emerald-50 p-3 sm:p-4"
        data-testid={OFFLINE_TOKEN_TEST_ID}
        role="status"
      >
        <p className="font-medium text-emerald-800">
          {t("enterpriseLicense.tokenReady", {
            instanceId: token.instanceId,
            date: OneUptimeDate.getDateAsLocalFormattedString(
              token.expiresAt,
              true,
            ),
          })}
        </p>
        <CodeSnippet
          code={token.token}
          isValue={true}
          testId="enterprise-license-offline-token-value"
        />
        <div className="mt-3 flex flex-wrap gap-2">
          <Button
            title={t("enterpriseLicense.downloadToken")}
            isTitleTranslated={true}
            icon={IconProp.Download}
            buttonStyle={ButtonStyleType.NORMAL}
            dataTestId="enterprise-license-offline-token-download"
            onClick={() => {
              downloadFile({
                content: `${token.token}\n`,
                filename: LICENSE_TOKEN_FILE_NAME,
              });
            }}
          />
          <Button
            title={t("enterpriseLicense.createAnotherToken")}
            isTitleTranslated={true}
            buttonStyle={ButtonStyleType.OUTLINE}
            dataTestId="enterprise-license-offline-token-another"
            onClick={() => {
              setIssued(null);
              setTokenError("");
              setFormKey(formKey + 1);
            }}
          />
        </div>
      </div>
    );
  };

  let tokenMaker: ReactElement;

  if (!details.canIssueOfflineTokens) {
    tokenMaker = (
      <p
        className="mt-3 text-sm text-gray-600"
        data-testid={OFFLINE_TOKEN_UNAVAILABLE_TEST_ID}
      >
        <MailtoSentence sentence="enterpriseLicense.tokensUnavailable" />
      </p>
    );
  } else if (issued) {
    tokenMaker = renderIssuedToken(issued);
  } else {
    tokenMaker = (
      <div className="mt-3" data-testid={OFFLINE_TOKEN_FORM_TEST_ID}>
        {details.offlineInstallationsLeft === 0 ? (
          <p
            className="mb-3 text-sm text-gray-600"
            data-testid="enterprise-license-offline-token-limit"
          >
            <MailtoSentence
              sentence="enterpriseLicense.installationLimitReached"
              values={{ count: details.offlineInstallations.length }}
            />
          </p>
        ) : (
          <></>
        )}
        <BasicForm
          key={formKey}
          id="enterprise-license-offline-token"
          name="Offline License Token"
          fields={tokenFields}
          initialValues={{}}
          showAsColumns={1}
          disableAutofocus={true}
          isLoading={isCreating}
          error={tokenError || undefined}
          submitButtonText={t("enterpriseLicense.createToken")}
          onSubmit={(values: FormValues<JSONObject>) => {
            void createToken(values as JSONObject);
          }}
          footer={<></>}
        />
      </div>
    );
  }

  const activationTabs: Array<Tab> = [
    {
      name: t("enterpriseLicense.online"),
      isName: true,
      children: (
        <div className="pt-3" data-testid="enterprise-license-online">
          <p>{t("enterpriseLicense.onlineStep")}</p>
          <p className="mt-2 text-xs text-gray-500">
            {t("enterpriseLicense.onlineNeeds")}
          </p>
        </div>
      ),
    },
    {
      name: t("enterpriseLicense.offline"),
      isName: true,
      children: (
        <div className="pt-3" data-testid="enterprise-license-offline">
          <ol className="list-decimal space-y-2 ps-5">
            <li>{t("enterpriseLicense.offlineInstanceIdStep")}</li>
            <li>
              {t("enterpriseLicense.offlineCreateStep")}
              {tokenMaker}
            </li>
            <li>{t("enterpriseLicense.offlinePasteStep")}</li>
          </ol>
          <details className="mt-4 rounded-lg border border-gray-200 px-3 py-2">
            <summary className="cursor-pointer text-sm font-medium text-gray-900">
              {t("enterpriseLicense.gitOpsTitle")}
            </summary>
            <div className="pb-2">
              <p className="mt-3">{t("enterpriseLicense.gitOpsKubernetes")}</p>
              <CodeSnippet
                code={ActivationSnippets.kubernetesSecret}
                testId="enterprise-license-gitops-secret"
              />
              <CodeSnippet
                code={ActivationSnippets.helmOfflineToken}
                testId="enterprise-license-gitops-values"
              />
              <p className="mt-3">{t("enterpriseLicense.gitOpsCompose")}</p>
              <CodeSnippet
                code={ActivationSnippets.composeTokenFile}
                testId="enterprise-license-gitops-compose"
              />
            </div>
          </details>
        </div>
      ),
    },
  ];

  return (
    <LicenseSection
      title={t("enterpriseLicense.activationTitle")}
      description={t("enterpriseLicense.activationDescription")}
      testId={LICENSE_ACTIVATION_TEST_ID}
    >
      <ol className="space-y-6">
        <Step
          number={1}
          title={t("enterpriseLicense.imageStepTitle")}
          testId="enterprise-license-step-image"
        >
          <p>{t("enterpriseLicense.imageStep")}</p>
          <Tabs
            tabs={imageTabs}
            label={t("enterpriseLicense.imageTabsLabel")}
            urlParamKey={false}
            onTabChange={() => {
              return undefined;
            }}
          />
        </Step>
        <Step
          number={2}
          title={t("enterpriseLicense.activateStepTitle")}
          testId="enterprise-license-step-activate"
        >
          <Tabs
            tabs={activationTabs}
            label={t("enterpriseLicense.activateTabsLabel")}
            urlParamKey={false}
            onTabChange={() => {
              return undefined;
            }}
          />
        </Step>
        <Step
          number={3}
          title={t("enterpriseLicense.checkStepTitle")}
          testId="enterprise-license-step-check"
        >
          <p>{t("enterpriseLicense.checkStep")}</p>
        </Step>
      </ol>
    </LicenseSection>
  );
};

export default LicenseActivation;
