import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import IconProp from "Common/Types/Icon/IconProp";
import useClipboardCopy, {
  ClipboardCopy,
} from "Common/UI/Utils/UseClipboardCopy";
import React, { FunctionComponent, ReactElement } from "react";
import { useTranslation } from "react-i18next";

export interface ComponentProps {
  code: string;
  testId: string;
  // A long one-line value, such as a token: wrapped anywhere.
  isValue?: boolean | undefined;
}

/*
 * A command, a setting or a token the license page shows as written, left
 * to right in every language, with its Copy button: "Copied" only once the
 * browser took it, "Copy failed" when it did not.
 */
const CodeSnippet: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { t } = useTranslation();
  const clipboard: ClipboardCopy = useClipboardCopy();

  let copyTitle: string = t("enterpriseLicense.copy");

  if (clipboard.isCopied) {
    copyTitle = t("enterpriseLicense.copied");
  } else if (clipboard.isFailed) {
    copyTitle = t("enterpriseLicense.copyFailed");
  }

  return (
    <div className="mt-2 flex items-start gap-2" data-testid={props.testId}>
      <pre
        dir="ltr"
        className={`min-w-0 flex-1 overflow-x-auto rounded-md border border-gray-200 bg-gray-50 px-3 py-2 text-start font-mono text-sm text-gray-900 ${
          props.isValue ? "max-h-40 whitespace-pre-wrap break-all" : ""
        }`}
      >
        <code>{props.code}</code>
      </pre>
      <Button
        title={copyTitle}
        isTitleTranslated={true}
        icon={clipboard.isCopied ? IconProp.Check : IconProp.Copy}
        buttonStyle={ButtonStyleType.NORMAL}
        buttonSize={ButtonSize.Small}
        dataTestId={`${props.testId}-copy`}
        onClick={() => {
          void clipboard.copy(props.code);
        }}
      />
    </div>
  );
};

export default CodeSnippet;
