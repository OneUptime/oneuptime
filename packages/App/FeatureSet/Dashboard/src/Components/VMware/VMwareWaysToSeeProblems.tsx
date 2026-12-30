import React, { FunctionComponent, ReactElement } from "react";
import ObjectID from "Common/Types/ObjectID";
import Link from "Common/UI/Components/Link/Link";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { VMwarePartRoutes, getVMwarePartRoutes } from "./Part/VMwarePartRoutes";

/*
 * How to find out what vCenter reports where OneUptime is not told, as one
 * sentence (#21623): only the ways that help this vCenter - a newer VMware
 * agent where it would say more, a probe where the agent collects it - and
 * always the page of the vSphere Client that lists it.
 */

const UPGRADE_AGENT_OR_PROBE: string = translationKey(
  "To see which, {{upgrade}}, {{probe}}, or look under Monitor > Issues and Alarms in the vSphere Client.",
);
const PROBE: string = translationKey(
  "To see which, {{probe}}, or look under Monitor > Issues and Alarms in the vSphere Client.",
);
const UPGRADE_PROBE: string = translationKey(
  "To see which, upgrade the probe that collects this vCenter, or look under Monitor > Issues and Alarms in the vSphere Client.",
);
const VSPHERE_CLIENT: string = translationKey(
  "To see which, look under Monitor > Issues and Alarms in the vSphere Client.",
);

const LINK_CLASS_NAME: string =
  "font-medium text-indigo-600 hover:text-indigo-700 hover:underline";

export interface ComponentProps {
  vcenterId: ObjectID;
  // A probe collects the vCenter; otherwise the VMware agent does.
  isProbe: boolean;
  // Its agent or probe already tells what it can.
  isUpToDate: boolean;
  // A newer agent is told about parts of this kind.
  isToldToAgent: boolean;
}

// The sentence, and the ways it links to: exactly the ones it holds.
function getSentence(source: Omit<ComponentProps, "vcenterId">): {
  template: string;
  ways: Array<"upgrade" | "probe">;
} {
  if (source.isProbe) {
    return {
      template: source.isUpToDate ? VSPHERE_CLIENT : UPGRADE_PROBE,
      ways: [],
    };
  }
  return source.isToldToAgent && !source.isUpToDate
    ? { template: UPGRADE_AGENT_OR_PROBE, ways: ["upgrade", "probe"] }
    : { template: PROBE, ways: ["probe"] };
}

const VMwareWaysToSeeProblems: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const routes: VMwarePartRoutes = getVMwarePartRoutes(props.vcenterId);
  const sentence: { template: string; ways: Array<"upgrade" | "probe"> } =
    getSentence({
      isProbe: props.isProbe,
      isUpToDate: props.isUpToDate,
      isToldToAgent: props.isToldToAgent,
    });

  const tx: (text: string) => string = (text: string): string => {
    return translator.translateText(text) || text;
  };

  const links: Record<"upgrade" | "probe", ReactElement> = {
    upgrade: (
      <Link to={routes.documentationRoute} className={LINK_CLASS_NAME}>
        {tx("upgrade the VMware agent")}
      </Link>
    ),
    probe: (
      <Link to={routes.settingsRoute} className={LINK_CLASS_NAME}>
        {tx("collect this vCenter with a probe")}
      </Link>
    ),
  };

  return (
    <TranslatedSentence
      template={sentence.template}
      slots={Object.fromEntries(
        sentence.ways.map(
          (way: "upgrade" | "probe"): [string, ReactElement] => {
            return [way, links[way]];
          },
        ),
      )}
    />
  );
};

export default VMwareWaysToSeeProblems;
