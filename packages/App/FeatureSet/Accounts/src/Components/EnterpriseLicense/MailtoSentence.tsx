import { AUTH_PAGE_LINK_CLASS } from "Common/UI/Components/AuthPage/AuthPage";
import React, { FunctionComponent, ReactElement } from "react";
import { useTranslation } from "react-i18next";

// Where a customer writes about their license.
export const SALES_EMAIL: string = "sales@oneuptime.com";

const EMAIL_SENTINEL: string = "__ONEUPTIME_EMAIL__";

export interface ComponentProps {
  // The key of a sentence with {{email}} in it, where the language puts it.
  sentence: string;
  email?: string | undefined;
  // The sentence's other values, such as a count.
  values?: Record<string, string | number> | undefined;
}

/*
 * A sentence of the license page with an email address in it, the address
 * a link to write to it, wherever the reader's language puts it.
 */
const MailtoSentence: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { t } = useTranslation();
  const email: string = props.email || SALES_EMAIL;
  const parts: Array<string> = t(props.sentence, {
    ...props.values,
    email: EMAIL_SENTINEL,
  }).split(EMAIL_SENTINEL);

  if (parts.length !== 2) {
    return <>{t(props.sentence, { ...props.values, email })}</>;
  }

  return (
    <>
      {parts[0]}
      <a
        href={`mailto:${email}`}
        className={`${AUTH_PAGE_LINK_CLASS} [overflow-wrap:anywhere]`}
      >
        <bdi>{email}</bdi>
      </a>
      {parts[1]}
    </>
  );
};

export default MailtoSentence;
