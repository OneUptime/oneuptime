/*
 * A text field, long text field or code editor whose value is a template:
 * the field as it is, with its template variables one step away.
 *
 *   - Typing "{{" in it opens the variables under the cursor
 *     (useTemplateVariableTyping).
 *   - Under it, the collapsed Template variables list, where a click on a
 *     variable adds it where the cursor is (TemplateVariablesList).
 *
 * The control itself is the caller's, unchanged: this finds the textarea or
 * text input inside it and listens to it from around it. Its keys are
 * listened to in the capture phase, so while the list is open Enter picks a
 * variable instead of reaching a text field's own Enter (which submits the
 * form) and Escape closes the list instead of the dialog.
 */

import TemplateVariablesList from "./TemplateVariablesList";
import { TextControl, findTextControl } from "./TextControlUtil";
import useTemplateVariableTyping, {
  TemplateVariableTyping,
} from "./useTemplateVariableTyping";
import {
  TemplateVariableGroups,
  countTemplateVariables,
} from "../../../Types/Template/TemplateVariable";
import React, {
  FunctionComponent,
  ReactElement,
  ReactNode,
  useEffect,
  useRef,
} from "react";

export interface TemplateVariableTextControlHandlers {
  onInput: (event: React.FormEvent<HTMLDivElement>) => void;
  onKeyDownCapture: (event: React.KeyboardEvent<HTMLDivElement>) => void;
  onKeyUp: (event: React.KeyboardEvent<HTMLDivElement>) => void;
  onMouseUp: (event: React.MouseEvent<HTMLDivElement>) => void;
  onFocus: (event: React.FocusEvent<HTMLDivElement>) => void;
  onBlur: (event: React.FocusEvent<HTMLDivElement>) => void;
}

export interface TemplateVariableTextControlAttachmentProps {
  groups: TemplateVariableGroups;
  description?: string | ReactElement | undefined;
  listChildren?: ReactNode | undefined;
  wrapperRef: React.RefObject<HTMLDivElement | null>;
  handlersRef: React.MutableRefObject<TemplateVariableTextControlHandlers | null>;
}

export interface TemplateVariableTextControlProps {
  groups: TemplateVariableGroups;
  /** What the variables are filled with, at the top of the open list. */
  description?: string | ReactElement | undefined;
  /** More for the open list, after the variables. */
  listChildren?: ReactNode | undefined;
  /** The field's control: a text input, a textarea or a code editor. */
  children: ReactNode;
  dataTestId?: string | undefined;
}

// Keys that move the cursor without changing the text.
const CARET_KEYS: Array<string> = [
  "ArrowLeft",
  "ArrowRight",
  "Home",
  "End",
  "PageUp",
  "PageDown",
];

export const TemplateVariableTextControlAttachment: FunctionComponent<
  TemplateVariableTextControlAttachmentProps
> = (props: TemplateVariableTextControlAttachmentProps): ReactElement => {
  const typing: TemplateVariableTyping = useTemplateVariableTyping({
    groups: props.groups,
    getControl: (): TextControl | null => {
      return findTextControl(props.wrapperRef.current);
    },
    isEnabled: countTemplateVariables(props.groups) > 0,
  });

  // Only the field's own text control counts, not anything else inside.
  const isFromControl: (target: EventTarget | null) => boolean = (
    target: EventTarget | null,
  ): boolean => {
    return (
      Boolean(target) && target === findTextControl(props.wrapperRef.current)
    );
  };

  /*
   * Keep the wrapper's delegated handlers fresh on every render so the
   * wrapper <div> around the field's control never remounts when this lazy
   * chunk arrives.
   */
  props.handlersRef.current = {
    onInput: (event: React.FormEvent<HTMLDivElement>): void => {
      if (isFromControl(event.target)) {
        typing.handleInput();
      }
    },
    onKeyDownCapture: (event: React.KeyboardEvent<HTMLDivElement>): void => {
      if (isFromControl(event.target) && typing.handleKeyDown(event)) {
        event.stopPropagation();
      }
    },
    onKeyUp: (event: React.KeyboardEvent<HTMLDivElement>): void => {
      if (isFromControl(event.target) && CARET_KEYS.includes(event.key)) {
        typing.handleCaretMove();
      }
    },
    onMouseUp: (event: React.MouseEvent<HTMLDivElement>): void => {
      if (isFromControl(event.target)) {
        typing.handleCaretMove();
      }
    },
    onFocus: (event: React.FocusEvent<HTMLDivElement>): void => {
      if (isFromControl(event.target)) {
        typing.handleFocus();
      }
    },
    onBlur: (event: React.FocusEvent<HTMLDivElement>): void => {
      if (isFromControl(event.target)) {
        typing.handleBlur();
      }
    },
  };

  useEffect(() => {
    // If the user already focused the field before this chunk arrived, track its cursor.
    const control: TextControl | null = findTextControl(
      props.wrapperRef.current,
    );

    if (control && document.activeElement === control) {
      typing.handleFocus();
    }

    return () => {
      props.handlersRef.current = null;
    };
  }, [props.handlersRef, props.wrapperRef]);

  return (
    <>
      {typing.popup}

      <TemplateVariablesList
        groups={props.groups}
        description={props.description}
        onInsert={typing.insertAtCursor}
        supportsTyping={true}
      >
        {props.listChildren}
      </TemplateVariablesList>
    </>
  );
};

const TemplateVariableTextControl: FunctionComponent<
  TemplateVariableTextControlProps
> = (props: TemplateVariableTextControlProps): ReactElement => {
  const wrapperRef: React.MutableRefObject<HTMLDivElement | null> =
    useRef<HTMLDivElement | null>(null);
  const handlersRef: React.MutableRefObject<TemplateVariableTextControlHandlers | null> =
    useRef<TemplateVariableTextControlHandlers | null>(null);

  return (
    <>
      <div
        ref={wrapperRef}
        data-testid={props.dataTestId}
        onInput={(event: React.FormEvent<HTMLDivElement>) => {
          handlersRef.current?.onInput(event);
        }}
        onKeyDownCapture={(event: React.KeyboardEvent<HTMLDivElement>) => {
          handlersRef.current?.onKeyDownCapture(event);
        }}
        onKeyUp={(event: React.KeyboardEvent<HTMLDivElement>) => {
          handlersRef.current?.onKeyUp(event);
        }}
        onMouseUp={(event: React.MouseEvent<HTMLDivElement>) => {
          handlersRef.current?.onMouseUp(event);
        }}
        onFocus={(event: React.FocusEvent<HTMLDivElement>) => {
          handlersRef.current?.onFocus(event);
        }}
        onBlur={(event: React.FocusEvent<HTMLDivElement>) => {
          handlersRef.current?.onBlur(event);
        }}
      >
        {props.children}
      </div>

      <TemplateVariableTextControlAttachment
        groups={props.groups}
        description={props.description}
        listChildren={props.listChildren}
        wrapperRef={wrapperRef}
        handlersRef={handlersRef}
      />
    </>
  );
};

export default TemplateVariableTextControl;
