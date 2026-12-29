import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import { readTableThresholdNumber } from "Common/Utils/Dashboard/TableThresholds";
import Input, { InputType } from "Common/UI/Components/Input/Input";

export interface ComponentProps {
  value: number | undefined;
  // Undefined while what is typed is no number.
  onChange: (value: number | undefined) => void;
  dataTestId: string;
  id?: string | undefined;
  // English; looked up by the input.
  placeholder?: string | undefined;
  // In the reader's words, for a box with no label of its own.
  ariaLabel?: string | undefined;
  ariaDescribedby?: string | undefined;
  outerDivClassName?: string | undefined;
}

/*
 * A number in a widget's settings: a threshold, an end of a value mapping's
 * range. What is typed is kept as typed while it is not yet a number -
 * "99." on the way to "99.9" - and only a number is stored: the stored
 * value read back would otherwise drop the point under the caret. A change
 * made elsewhere (the preset when thresholds are turned on) is shown as soon
 * as it differs from what is typed.
 */
const SettingNumberInput: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const [text, setText] = useState<string>(
    props.value === undefined ? "" : String(props.value),
  );

  useEffect(() => {
    if (readTableThresholdNumber(text) !== props.value) {
      setText(props.value === undefined ? "" : String(props.value));
    }
  }, [props.value]);

  return (
    <Input
      id={props.id}
      type={InputType.NUMBER}
      value={text}
      placeholder={props.placeholder}
      dataTestId={props.dataTestId}
      outerDivClassName={props.outerDivClassName}
      ariaLabel={props.ariaLabel}
      ariaDescribedby={props.ariaDescribedby}
      onChange={(value: string): void => {
        setText(value);
        props.onChange(readTableThresholdNumber(value));
      }}
    />
  );
};

export default SettingNumberInput;
