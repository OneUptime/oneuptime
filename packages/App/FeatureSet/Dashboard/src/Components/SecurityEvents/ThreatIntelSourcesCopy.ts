import ThreatIntelFeedType, {
  RECOMMENDED_THREAT_INTEL_LISTS,
  RecommendedThreatIntelList,
  THREAT_INTEL_CROWDSEC_DEFAULT_POLL_INTERVAL_IN_MINUTES,
  THREAT_INTEL_FEED_TYPE_DEFINITIONS,
  ThreatIntelFeedTypeDefinition,
  readThreatIntelFeedType,
} from "Common/Types/SecurityEvent/ThreatIntelFeedType";
import { THREAT_INTEL_DEFAULT_POLL_INTERVAL_IN_MINUTES } from "Common/Types/SecurityEvent/ThreatIntelConstants";
import { RadioButton } from "Common/UI/Components/RadioButtons/GroupRadioButtons";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import ThreatIntelFeed from "Common/Models/DatabaseModels/ThreatIntelFeed";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * The words the Threat Intel page shows for things defined in Common/Types -
 * where a feed's indicators come from, and the free lists a project adds in
 * one click - marked here so the extractor puts them in the locale files (it
 * does not read Common/Types/SecurityEvent). The English is the same text the
 * definitions carry, word for word; a test holds the two together
 * (Common/Tests/App/Dashboard/ThreatIntelSourcesUi).
 */

export interface ThreatIntelSourceText {
  title: string;
  description: string;
}

export const THREAT_INTEL_FEED_TYPE_TEXTS: Record<
  ThreatIntelFeedType,
  ThreatIntelSourceText
> = {
  [ThreatIntelFeedType.List]: {
    title: translationKey("List of indicators"),
    description: translationKey(
      "A list at an https address, one IP address or range, domain, URL or file hash a line.",
    ),
  },
  [ThreatIntelFeedType.Taxii]: {
    title: translationKey("TAXII collection"),
    description: translationKey(
      "A TAXII 2.1 collection of STIX indicators, such as MISP, OpenCTI or an ISAC.",
    ),
  },
  [ThreatIntelFeedType.GoogleSecOps]: {
    title: translationKey("Google SecOps"),
    description: translationKey(
      "The indicators Google SecOps found in your events, read through a Google SecOps connection.",
    ),
  },
  [ThreatIntelFeedType.CrowdSec]: {
    title: translationKey("CrowdSec decisions"),
    description: translationKey(
      "The addresses a CrowdSec Local API bans, its community blocklist included, read with a bouncer's API key.",
    ),
  },
};

export const RECOMMENDED_THREAT_INTEL_LIST_TEXTS: Record<
  string,
  ThreatIntelSourceText
> = {
  "feodo-tracker": {
    title: translationKey("Feodo Tracker botnet C2 servers"),
    description: translationKey(
      "Command-and-control servers of active botnets (Dridex, Emotet, QakBot and others), checked by abuse.ch. Free for any use (CC0).",
    ),
  },
  "emerging-threats-compromised": {
    title: translationKey("Emerging Threats compromised hosts"),
    description: translationKey(
      "Hosts known to be compromised and attacking others, from Proofpoint's free ET OPEN blocklists. Updated daily.",
    ),
  },
  "tor-exit-nodes": {
    title: translationKey("Tor exit nodes"),
    description: translationKey(
      "Addresses traffic leaves the Tor network from. Not malicious in itself, but a sign-in through Tor is worth a look.",
    ),
  },
};

// The source a form's values say, or a TAXII collection for a feed saved before sources.
export function getThreatIntelFeedSource(
  values: FormValues<ThreatIntelFeed> | ThreatIntelFeed,
): ThreatIntelFeedType {
  return readThreatIntelFeedType(
    (values as { feedType?: unknown } | undefined)?.feedType,
  );
}

// How often a new feed of a source is read until someone says otherwise.
export function getDefaultPollIntervalInMinutes(
  source: ThreatIntelFeedType,
): number {
  return source === ThreatIntelFeedType.CrowdSec
    ? THREAT_INTEL_CROWDSEC_DEFAULT_POLL_INTERVAL_IN_MINUTES
    : THREAT_INTEL_DEFAULT_POLL_INTERVAL_IN_MINUTES;
}

/*
 * The poll interval a new feed's form takes when its source changes: the
 * new source's default while the form still holds the old one's - a CrowdSec
 * feed reads what changed every few minutes, as its bouncers do (#11521) -
 * and null to keep an interval the person typed.
 */
export function getPollIntervalAfterSourceChange(data: {
  from: ThreatIntelFeedType;
  to: ThreatIntelFeedType;
  interval: unknown;
}): number | null {
  if (data.from === data.to) {
    return null;
  }

  const interval: number = Number(data.interval);

  if (
    data.interval !== undefined &&
    data.interval !== null &&
    data.interval !== "" &&
    interval !== getDefaultPollIntervalInMinutes(data.from)
  ) {
    return null;
  }

  return getDefaultPollIntervalInMinutes(data.to);
}

// The Source choice of a new feed, in the order the definitions give.
export function getThreatIntelSourceChoices(): Array<RadioButton> {
  return THREAT_INTEL_FEED_TYPE_DEFINITIONS.map(
    (definition: ThreatIntelFeedTypeDefinition): RadioButton => {
      return {
        value: definition.type,
        title: THREAT_INTEL_FEED_TYPE_TEXTS[definition.type].title,
        description: THREAT_INTEL_FEED_TYPE_TEXTS[definition.type].description,
      };
    },
  );
}

export function getRecommendedThreatIntelListText(
  list: RecommendedThreatIntelList,
): ThreatIntelSourceText {
  return (
    RECOMMENDED_THREAT_INTEL_LIST_TEXTS[list.id] || {
      title: list.title,
      description: list.description,
    }
  );
}

export { RECOMMENDED_THREAT_INTEL_LISTS };
