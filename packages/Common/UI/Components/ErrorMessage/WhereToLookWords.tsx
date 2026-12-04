import CopyTextButton from "../CopyTextButton/CopyTextButton";
import {
  WhereToLookParts,
  splitAtWhereToLookCommand,
} from "../../../Types/Exception/UnexplainedError";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * Where a self-hosted server's admin looks, in the reader's language, with
 * the command in it drawn as a command (#7539): `npm run doctor -- --logs`
 * in one box of code that never breaks across lines, left to right in every
 * script (on an Arabic or Persian page too), with a copy button beside it,
 * as ErrorInSentence draws a reference. The words around it are the
 * sentence's own; a sentence with no command in it is drawn as it is, and
 * one with two - each install's, when the server cannot tell which it is
 * (#12793) - draws each.
 *
 * Given the failure's reference, the logs command is drawn and copied with
 * it, `npm run doctor -- --logs --reference 1a2b3c4d`, which prints the
 * lines the services logged around it (#12824).
 *
 * ErrorExplanation draws it in its block, and ErrorWhereToLook on the line
 * after a card's own sentence.
 */
export interface ComponentProps {
  // The where-to-look sentence, already in the reader's language.
  text: string;
  // The reference of the failure the sentence is about, when it has one.
  reference?: string | null | undefined;
}

const WhereToLookWords: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const parts: WhereToLookParts | null = splitAtWhereToLookCommand(
    props.text,
    props.reference,
  );

  if (!parts) {
    return <>{props.text}</>;
  }

  return (
    <>
      {parts.before}
      <span
        className="inline-flex max-w-full items-center gap-1 whitespace-nowrap align-middle"
        data-testid="error-where-to-look-command"
      >
        <code
          dir="ltr"
          className="min-w-0 overflow-x-auto rounded bg-gray-100 px-1 py-0.5 font-mono text-xs text-gray-900"
        >
          {parts.command}
        </code>
        <CopyTextButton
          textToBeCopied={parts.command}
          size="xs"
          iconOnly={true}
        />
      </span>
      <WhereToLookWords text={parts.after} />
    </>
  );
};

export default WhereToLookWords;
