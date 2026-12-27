import FieldError, { getFieldErrorClassName } from "../Forms/Fields/FieldError";
import ErrorSentence from "../ErrorMessage/ErrorSentence";
import { Translator } from "../../Utils/TranslateTemplate";
import useTranslator from "../../Utils/UseTranslator";
import {
  FailedImageUpload,
  getImagesRefusedMessage,
  IMAGE_NOT_UPLOADED_SENTENCE,
  MARKDOWN_EDITOR_IMAGE_NOT_UPLOADED_TEST_ID,
  MARKDOWN_EDITOR_IMAGES_REFUSED_TEST_ID,
  MarkdownImagesLeftOut,
} from "./MarkdownImageUploads";
import React, { FunctionComponent, ReactElement } from "react";

export interface ComponentProps {
  leftOut: MarkdownImagesLeftOut;
}

/*
 * What the last paste, drop or pick of images left out, and why, under the
 * editor as the file picker says it under its zone (#10974): the files
 * refused in the picker's own sentences, then each upload that failed. Said
 * at once to a screen reader, in the reader's language, and never written
 * into the text.
 */
const MarkdownImagesLeftOutLines: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  // Worded as it is drawn, so it follows a change of language.
  const refusedMessage: string = getImagesRefusedMessage(
    translator,
    props.leftOut.refused,
  );

  return (
    <>
      {refusedMessage ? (
        <FieldError
          message={refusedMessage}
          dataTestId={MARKDOWN_EDITOR_IMAGES_REFUSED_TEST_ID}
        />
      ) : null}
      {props.leftOut.failed.map(
        (failure: FailedImageUpload, index: number): ReactElement => {
          return (
            <p
              key={`${index}-${failure.fileName}`}
              role="alert"
              data-testid={MARKDOWN_EDITOR_IMAGE_NOT_UPLOADED_TEST_ID}
              className={getFieldErrorClassName()}
            >
              <ErrorSentence
                template={IMAGE_NOT_UPLOADED_SENTENCE}
                values={{ fileName: failure.fileName }}
                error={failure.error}
              />
            </p>
          );
        },
      )}
    </>
  );
};

export default MarkdownImagesLeftOutLines;
