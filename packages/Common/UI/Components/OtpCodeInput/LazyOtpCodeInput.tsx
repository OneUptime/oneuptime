// Type-only on purpose: the one place the OTP input is loaded is the import() below.
import type { ComponentProps as OtpCodeInputProps } from "./OtpCodeInput";
import React, {
  ComponentType,
  FunctionComponent,
  lazy,
  ReactElement,
  Suspense,
} from "react";

/*
 * The 6-digit OTP input drawn on the sign-in page's second-step verification
 * and forced two-factor enrolment screens. Most visitors do not reach those
 * screens until after submitting their password, so the segmented code input
 * lives in its own chunk and loads only when drawn
 * (packages/Common/Scripts/first-load-budgets.js). Until it arrives, its
 * fallback reserves the input's height so the form does not jump.
 */
const OtpCodeInput: React.LazyExoticComponent<
  ComponentType<OtpCodeInputProps>
> = lazy(() => {
  return import("./OtpCodeInput");
});

const LazyOtpCodeInput: FunctionComponent<OtpCodeInputProps> = (
  props: OtpCodeInputProps,
): ReactElement => {
  return (
    <Suspense fallback={<div className="h-12 w-full" aria-hidden="true" />}>
      <OtpCodeInput {...props} />
    </Suspense>
  );
};

export default LazyOtpCodeInput;
