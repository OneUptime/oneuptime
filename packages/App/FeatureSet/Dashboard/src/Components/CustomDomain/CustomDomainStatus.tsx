import {
  CUSTOM_DOMAIN_STATUS,
  CustomDomainState,
  CustomDomainStateInput,
  getCustomDomainCertificateError,
  getCustomDomainState,
  getUploadedCertificateExpiry,
  STATUS_TEST_IDS,
  UPLOADED_CERTIFICATE_EXPIRY_NOTE,
} from "./CustomDomainCopy";
import { getCustomDomainInstallation } from "./CustomDomainKinds";
import { CustomDomainCertificate } from "Common/Types/CustomDomain/CustomDomainCertificates";
import OneUptimeDate from "Common/Types/Date";
import { withDateDisplayLanguage } from "Common/Types/DateLanguage";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * A custom domain's Status cell, a status page's, a dashboard's or a form's:
 * where the domain is on its way to HTTPS, with a clear inline status icon
 * and semantic colour, and - when an order failed - why, in the words the
 * order failed with, highlighted directly underneath.
 *
 * Uses inline <svg> rather than a <div>-wrapped Icon so the component stays
 * valid phrasing content even when rendered inside a <p>.
 */

export interface ComponentProps {
  domain: CustomDomainStateInput;
  // The domain's certificate, when the page has it.
  certificate?: CustomDomainCertificate | undefined;
}

type StatusIconKind = "healthy" | "issuing" | "warning" | "danger";

interface CustomDomainStateLook {
  iconKind: StatusIconKind;
  iconClassName: string;
  textClassName: string;
  errorClassName: string;
}

const HEALTHY_LOOK: CustomDomainStateLook = {
  iconKind: "healthy",
  iconClassName: "text-emerald-600",
  textClassName: "text-gray-700",
  errorClassName: "border-gray-200 bg-gray-50 text-gray-600",
};

const ISSUING_LOOK: CustomDomainStateLook = {
  iconKind: "issuing",
  iconClassName: "text-indigo-500",
  textClassName: "text-gray-700",
  errorClassName: "border-gray-200 bg-gray-50 text-gray-600",
};

const WARNING_LOOK: CustomDomainStateLook = {
  iconKind: "warning",
  iconClassName: "text-amber-500",
  textClassName: "font-medium text-amber-700",
  errorClassName: "border-amber-200 bg-amber-50 text-amber-700",
};

const DANGER_LOOK: CustomDomainStateLook = {
  iconKind: "danger",
  iconClassName: "text-red-500",
  textClassName: "font-medium text-red-700",
  errorClassName: "border-red-200 bg-red-50 text-red-700",
};

const STATE_LOOK: Readonly<Record<CustomDomainState, CustomDomainStateLook>> = {
  [CustomDomainState.CertificateIssued]: HEALTHY_LOOK,
  [CustomDomainState.UsesUploadedCertificate]: HEALTHY_LOOK,
  [CustomDomainState.VerifiedWithoutFreeCertificate]: HEALTHY_LOOK,
  [CustomDomainState.IssuingCertificate]: ISSUING_LOOK,
  [CustomDomainState.WaitingForDns]: WARNING_LOOK,
  [CustomDomainState.RenewalFailed]: WARNING_LOOK,
  // An uploaded certificate the project has to renew (#12972).
  [CustomDomainState.UploadedCertificateExpiring]: WARNING_LOOK,
  [CustomDomainState.UploadedCertificateExpired]: DANGER_LOOK,
  [CustomDomainState.CertificateExpired]: DANGER_LOOK,
  [CustomDomainState.CertificateFailed]: DANGER_LOOK,
};

function renderStatusIcon(
  kind: StatusIconKind,
  className: string,
): ReactElement {
  if (kind === "healthy") {
    return (
      <svg
        viewBox="0 0 20 20"
        fill="currentColor"
        aria-hidden="true"
        className={`mt-0.5 h-4 w-4 flex-none ${className}`}
      >
        <path
          fillRule="evenodd"
          d="M10 18a8 8 0 1 0 0-16 8 8 0 0 0 0 16Zm3.857-9.809a.75.75 0 0 0-1.214-.882l-3.483 4.79-1.88-1.88a.75.75 0 1 0-1.06 1.061l2.5 2.5a.75.75 0 0 0 1.137-.089l4-5.5Z"
          clipRule="evenodd"
        />
      </svg>
    );
  }

  if (kind === "issuing") {
    return (
      <svg
        viewBox="0 0 20 20"
        fill="currentColor"
        aria-hidden="true"
        className={`mt-0.5 h-4 w-4 flex-none ${className}`}
      >
        <path
          fillRule="evenodd"
          d="M10 18a8 8 0 1 0 0-16 8 8 0 0 0 0 16Zm.75-13a.75.75 0 0 0-1.5 0v5c0 .414.336.75.75.75h4a.75.75 0 0 0 0-1.5h-3.25V5Z"
          clipRule="evenodd"
        />
      </svg>
    );
  }

  if (kind === "warning") {
    return (
      <svg
        viewBox="0 0 20 20"
        fill="currentColor"
        aria-hidden="true"
        className={`mt-0.5 h-4 w-4 flex-none ${className}`}
      >
        <path
          fillRule="evenodd"
          d="M8.485 2.495c.673-1.167 2.357-1.167 3.03 0l6.28 10.875c.673 1.167-.17 2.625-1.516 2.625H3.72c-1.347 0-2.189-1.458-1.515-2.625L8.485 2.495ZM10 5a.75.75 0 0 1 .75.75v3.5a.75.75 0 0 1-1.5 0v-3.5A.75.75 0 0 1 10 5Zm0 9a1 1 0 1 0 0-2 1 1 0 0 0 0 2Z"
          clipRule="evenodd"
        />
      </svg>
    );
  }

  return (
    <svg
      viewBox="0 0 20 20"
      fill="currentColor"
      aria-hidden="true"
      className={`mt-0.5 h-4 w-4 flex-none ${className}`}
    >
      <path
        fillRule="evenodd"
        d="M10 18a8 8 0 1 0 0-16 8 8 0 0 0 0 16ZM8.28 7.22a.75.75 0 0 0-1.06 1.06L8.94 10l-1.72 1.72a.75.75 0 1 0 1.06 1.06L10 11.06l1.72 1.72a.75.75 0 1 0 1.06-1.06L11.06 10l1.72-1.72a.75.75 0 0 0-1.06-1.06L10 8.94 8.28 7.22Z"
        clipRule="evenodd"
      />
    </svg>
  );
}

const CustomDomainStatus: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  const state: CustomDomainState = getCustomDomainState(
    props.domain,
    props.certificate,
    undefined,
    getCustomDomainInstallation(),
  );

  const certificateError: string | undefined = getCustomDomainCertificateError(
    state,
    props.certificate,
  );

  // When an uploaded certificate that expires soon, or has, expires (#12972).
  const uploadedExpiry: Date | undefined = getUploadedCertificateExpiry(
    state,
    props.domain,
  );

  const look: CustomDomainStateLook = STATE_LOOK[state];

  return (
    <span
      className="block"
      data-testid={STATUS_TEST_IDS.status}
      data-state={state}
    >
      <span className="inline-flex items-start gap-1.5">
        {renderStatusIcon(look.iconKind, look.iconClassName)}
        <span className={look.textClassName}>
          {translator.translateText(CUSTOM_DOMAIN_STATUS[state])}
        </span>
      </span>
      {certificateError ? (
        <span
          className={`mt-1.5 block break-words rounded-md border px-2.5 py-1.5 text-xs ${look.errorClassName}`}
          data-testid={STATUS_TEST_IDS.certificateError}
        >
          {certificateError}
        </span>
      ) : (
        <></>
      )}
      {uploadedExpiry ? (
        <span
          className="mt-1 block break-words text-xs text-gray-500"
          data-testid={STATUS_TEST_IDS.uploadedCertificateExpiry}
        >
          {translator.translateTemplate(
            state === CustomDomainState.UploadedCertificateExpired
              ? UPLOADED_CERTIFICATE_EXPIRY_NOTE.expired
              : UPLOADED_CERTIFICATE_EXPIRY_NOTE.expiring,
            {
              date: withDateDisplayLanguage(translator.language, (): string => {
                return OneUptimeDate.getDateAsLocalFormattedString(
                  uploadedExpiry,
                  true,
                );
              }),
            },
          )}
        </span>
      ) : (
        <></>
      )}
    </span>
  );
};

export default CustomDomainStatus;
