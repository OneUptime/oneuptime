import { Blue500, Red500 } from "Common/Types/BrandColors";
import Color from "Common/Types/Color";
import IconProp from "Common/Types/Icon/IconProp";
import {
  doesScrubRuleHideWholeValues,
  doesScrubRuleScrubNothing,
  StoredScrubRule,
} from "Common/Types/Telemetry/ScrubRule";
import {
  readScrubRuleKeys,
  SCRUB_RULE_NAMED_KEYS_PATTERN_TYPE,
} from "Common/Types/Telemetry/ScrubRuleKeys";
import Pill from "Common/UI/Components/Pill/Pill";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * The attributes a rule names (#10366), under its pattern: the ones a
 * Named Attributes rule hides whole, or the only ones a pattern rule reads
 * - Data Security's rules name the attribute the data was found in.
 */
export const SCRUB_RULE_HIDES_KEYS: string = translationKey("Hides: {{keys}}");
export const SCRUB_RULE_ONLY_IN_KEYS: string =
  translationKey("Only in: {{keys}}");

/*
 * A scrub rule's pattern type in the rules table - and, beside it, a red
 * flag on a rule saved before the server refused such rules, until someone
 * edits it:
 *
 *   - "Scrubs nothing" for a Custom Regex rule with no pattern, a pattern
 *     type ingest does not know, or fields to scrub it does not know
 *     (Types/Telemetry/ScrubRule doesScrubRuleScrubNothing). Such a rule
 *     looked active while the data it was made for was stored in the clear.
 *   - "Hides whole values" for a Custom Regex rule whose pattern ingest
 *     cannot run (doesScrubRuleHideWholeValues): it replaces every value it
 *     reads, and nothing else would say why the records are gone (#17133).
 */

export interface ScrubRulePatternPillConfig {
  label: string;
  color: Color;
  icon: IconProp;
  tooltip: string;
}

export interface ComponentProps {
  patternType: string | undefined;
  customRegex: string | undefined;
  fieldsToScrub: string | undefined;
  // The attributes it names (#10366).
  attributeKeys?: unknown;
  // How each pattern type is drawn.
  patternTypes: Record<string, ScrubRulePatternPillConfig>;
  // The pattern types ingest scrubs with (LOG_ / TRACE_SCRUB_PATTERN_TYPES).
  knownPatternTypes: ReadonlyArray<string>;
  // The fields-to-scrub values ingest knows (LOG_ / TRACE_SCRUB_FIELDS).
  knownFieldsToScrub: ReadonlyArray<string>;
}

const ScrubRulePatternPill: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const key: string = props.patternType || "unknown";
  const keys: Array<string> = readScrubRuleKeys(props.attributeKeys);
  const config: ScrubRulePatternPillConfig = props.patternTypes[key] || {
    label: key,
    color: Blue500,
    icon: IconProp.ShieldCheck,
    tooltip: key,
  };

  const rule: StoredScrubRule = {
    patternType: props.patternType,
    customRegex: props.customRegex,
    fieldsToScrub: props.fieldsToScrub,
    attributeKeys: props.attributeKeys,
    knownPatternTypes: props.knownPatternTypes,
    knownFieldsToScrub: props.knownFieldsToScrub,
  };

  return (
    <div className="flex flex-wrap items-center gap-1.5">
      <Pill
        text={config.label}
        color={config.color}
        icon={config.icon}
        tooltip={config.tooltip}
      />
      {doesScrubRuleScrubNothing(rule) && (
        <span data-testid="scrub-rule-scrubs-nothing">
          <Pill
            text="Scrubs nothing"
            color={Red500}
            icon={IconProp.Alert}
            tooltip="This rule has no usable pattern, so it scrubs nothing. Edit it to give it one, or delete it."
          />
        </span>
      )}
      {doesScrubRuleHideWholeValues(rule) && (
        <span data-testid="scrub-rule-hides-whole-values">
          <Pill
            text="Hides whole values"
            color={Red500}
            icon={IconProp.Alert}
            tooltip="OneUptime cannot run this rule's pattern, so the rule hides every value it reads whole. Edit the pattern, or delete the rule."
          />
        </span>
      )}
      {keys.length > 0 ? (
        <span
          className="basis-full text-xs text-gray-500 break-all"
          data-testid="scrub-rule-keys"
        >
          {translator.translateTemplate(
            props.patternType === SCRUB_RULE_NAMED_KEYS_PATTERN_TYPE
              ? SCRUB_RULE_HIDES_KEYS
              : SCRUB_RULE_ONLY_IN_KEYS,
            { keys: keys.join(", ") },
          )}
        </span>
      ) : (
        <></>
      )}
    </div>
  );
};

export default ScrubRulePatternPill;
