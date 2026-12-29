import { OverrideScopeDescription } from "./OverridePresentation";
import IconProp from "Common/Types/Icon/IconProp";
import { UserOverrideScope } from "Common/Types/OnCallDutyPolicy/UserOverrideUtil";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * WHERE AN OVERRIDE APPLIES, AS ONE PILL (OverridePresentation).
 *
 * The answer to "will this cover the page I care about", drawn alike on
 * every schedule screen: its Overrides page, its active overrides and the
 * shifts an override changes. One for this schedule or for every policy
 * covers every page that comes through here and is drawn neutrally. One for
 * a policy is the narrow, surprising case and is drawn in amber: a reader
 * who assumes it covers them all will be paged by every OTHER policy that
 * escalates here.
 */

const ICONS: Readonly<Record<UserOverrideScope, IconProp>> = {
  [UserOverrideScope.Schedule]: IconProp.Calendar,
  [UserOverrideScope.Policy]: IconProp.Alert,
  [UserOverrideScope.Global]: IconProp.Globe,
};

export interface ComponentProps {
  scope: OverrideScopeDescription;
}

const OverrideScopePill: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  return (
    <Pill
      text={props.scope.label}
      isUserContent={true}
      tone={
        props.scope.kind === UserOverrideScope.Policy
          ? PillTone.Warning
          : PillTone.Neutral
      }
      icon={ICONS[props.scope.kind]}
      tooltip={props.scope.detail}
      isTooltipUserContent={true}
      dataTestId="override-scope-pill"
    />
  );
};

export default OverrideScopePill;
