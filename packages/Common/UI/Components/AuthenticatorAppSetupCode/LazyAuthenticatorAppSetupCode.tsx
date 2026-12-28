// Type-only on purpose: the one place the setup code is loaded is the import() below.
import type { ComponentProps as AuthenticatorAppSetupCodeProps } from "./AuthenticatorAppSetupCode";
import React, {
  ComponentType,
  FunctionComponent,
  lazy,
  ReactElement,
  Suspense,
} from "react";

/*
 * The QR code and manual setup key drawn during forced two-factor enrolment on
 * the sign-in page. Visitors only reach that screen after signing in when an
 * administrator requires two-factor authentication and the account has none
 * configured, so it loads on demand rather than on every sign-in page's first
 * load (packages/Common/Scripts/first-load-budgets.js).
 */
const AuthenticatorAppSetupCode: React.LazyExoticComponent<
  ComponentType<AuthenticatorAppSetupCodeProps>
> = lazy(() => {
  return import("./AuthenticatorAppSetupCode");
});

const LazyAuthenticatorAppSetupCode: FunctionComponent<
  AuthenticatorAppSetupCodeProps
> = (props: AuthenticatorAppSetupCodeProps): ReactElement => {
  return (
    <Suspense fallback={<div className="min-h-48 w-full" aria-hidden="true" />}>
      <AuthenticatorAppSetupCode {...props} />
    </Suspense>
  );
};

export default LazyAuthenticatorAppSetupCode;
