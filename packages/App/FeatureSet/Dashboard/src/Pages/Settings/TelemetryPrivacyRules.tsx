import React, { FunctionComponent, ReactElement } from "react";
import PageComponentProps from "../PageComponentProps";
import TelemetryPrivacyRulesHub from "../../Components/Telemetry/TelemetryPrivacyRulesHub";

const SettingsTelemetryPrivacyRules: FunctionComponent<PageComponentProps> = (
  props: PageComponentProps,
): ReactElement => {
  return <TelemetryPrivacyRulesHub {...props} />;
};

export default SettingsTelemetryPrivacyRules;
