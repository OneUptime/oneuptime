import {
  SCHEDULE_OVERRIDE_ALL_POLICIES_LABEL,
  SCHEDULE_OVERRIDE_THIS_SCHEDULE_LABEL,
  ScheduleOverrideScope,
  describeScheduleOverrideScope,
  findScheduleOverrideScope,
  getScheduleOverrideScopeKey,
} from "./ScheduleOverrideScopes";
import { UserOverridePolicy } from "./UserOverridePolicies";
import OnCallDutyPolicy from "Common/Models/DatabaseModels/OnCallDutyPolicy";
import { SharedNameKind } from "Common/Types/Database/SharedNames";
import { UserOverrideScope } from "Common/Types/OnCallDutyPolicy/UserOverrideUtil";
import Dropdown, {
  DropdownOption,
  DropdownValue,
} from "Common/UI/Components/Dropdown/Dropdown";
import FieldLabelElement from "Common/UI/Components/Forms/Fields/FieldLabel";
import { useSharedNameFacts } from "Common/UI/Utils/SharedNameFactsReads";
import { SharedNameFacts } from "Common/UI/Utils/SharedNameOptions";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement, useId } from "react";

/*
 * "APPLIES TO", OVER THE ROWS OF AN OVERRIDE ADDED FROM A SCHEDULE.
 *
 * The first thing the dialog says, because it is what people got wrong
 * (issue #16273): this schedule, unless they pick every policy or one of
 * the policies that use it - with what that changes under it in words, so
 * nobody finds out from who was paged. Each choice in the list says the
 * same of itself. Where the reader may add only one, it is said rather
 * than asked.
 */

export const SCHEDULE_OVERRIDE_APPLIES_TO_LABEL: string =
  translationKey("Applies to");

export interface ComponentProps {
  // Where the reader may add one (ScheduleOverrideScopes).
  scopes: Array<ScheduleOverrideScope>;
  selected: ScheduleOverrideScope;
  onChange: (scope: ScheduleOverrideScope) => void;
}

const ScheduleOverrideScopePicker: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const inputId: string = useId();
  const descriptionId: string = useId();

  const policies: Array<UserOverridePolicy> = props.scopes.flatMap(
    (scope: ScheduleOverrideScope): Array<UserOverridePolicy> => {
      return scope.policy ? [scope.policy] : [];
    },
  );

  /*
   * Policies named alike before names were held to one policy each
   * (#10314): the list tells them apart, read on their own, since they come
   * by their names alone.
   */
  const policyFacts: Map<string, SharedNameFacts> = useSharedNameFacts(
    OnCallDutyPolicy,
    policies,
  );

  const toOption: (scope: ScheduleOverrideScope) => DropdownOption = (
    scope: ScheduleOverrideScope,
  ): DropdownOption => {
    const says: Pick<
      DropdownOption,
      "value" | "description" | "isDescriptionUserContent"
    > = {
      value: getScheduleOverrideScopeKey(scope),
      description: describeScheduleOverrideScope(scope, translator),
      // In the reader's language already.
      isDescriptionUserContent: true,
    };

    if (scope.policy) {
      return {
        ...says,
        label: scope.policy.name,
        isUserContent: true,
        sharedName: policyFacts.get(scope.policy.id) || {
          kind: SharedNameKind.OnCallPolicy,
        },
      };
    }

    return {
      ...says,
      label:
        scope.kind === UserOverrideScope.Schedule
          ? SCHEDULE_OVERRIDE_THIS_SCHEDULE_LABEL
          : SCHEDULE_OVERRIDE_ALL_POLICIES_LABEL,
    };
  };

  const selected: DropdownOption = toOption(props.selected);

  // A choice only where there is one.
  const isChoice: boolean = props.scopes.length > 1;

  return (
    <div data-testid="schedule-override-scope-picker">
      <FieldLabelElement
        title={SCHEDULE_OVERRIDE_APPLIES_TO_LABEL}
        htmlFor={isChoice ? inputId : undefined}
        description={<>{selected.description}</>}
        descriptionId={descriptionId}
        hideOptionalLabel={true}
      />
      {isChoice ? (
        <div className="mt-2">
          <Dropdown
            inputId={inputId}
            ariaDescribedby={descriptionId}
            dataTestId="schedule-override-scope-dropdown"
            options={props.scopes.map(toOption)}
            value={selected}
            isClearable={false}
            onChange={(value: DropdownValue | Array<DropdownValue> | null) => {
              const scope: ScheduleOverrideScope | undefined =
                typeof value === "string"
                  ? findScheduleOverrideScope(props.scopes, value)
                  : undefined;

              if (scope) {
                props.onChange(scope);
              }
            }}
          />
        </div>
      ) : (
        <p
          data-testid="schedule-override-scope-only"
          className="mt-2 text-sm font-medium text-gray-900"
        >
          {selected.isUserContent
            ? selected.label
            : translator.translateText(selected.label)}
        </p>
      )}
    </div>
  );
};

export default ScheduleOverrideScopePicker;
