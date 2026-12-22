import CloudApp from "Common/Models/DatabaseModels/CloudApp";
import CloudResource from "Common/Models/DatabaseModels/CloudResource";
import Route from "Common/Types/API/Route";
import Includes from "Common/Types/BaseDatabase/Includes";
import Query from "Common/Types/BaseDatabase/Query";
import { CloudResourceKind } from "Common/Types/Cloud/CloudResourceKind";
import {
  CountByGroupResult,
  CountByGroupValue,
} from "Common/Types/Database/CountByGroup";
import IconProp from "Common/Types/Icon/IconProp";
import Card from "Common/UI/Components/Card/Card";
import Icon from "Common/UI/Components/Icon/Icon";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import {
  PluralTemplate,
  Translator,
  translationKey,
} from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import {
  getAppPlatformsAppsRoute,
  getAppPlatformsEnvironmentsRoute,
} from "../AppPlatforms/AppPlatformsListRoutes";
import AppLink from "../AppLink/AppLink";
import { getCloudAccountIdSpellings } from "./CloudAccountScope";

/*
 * The apps in the connected accounts: what runs on their managed app and
 * container platforms - ECS and Fargate, Cloud Run, App Service and the
 * rest - which App Platforms shows (#5511 split it out of Cloud). Cloud's
 * Overview counts the environments in the accounts its connections read,
 * and their apps, each count a link to its list there, so a reader who
 * came to Cloud for an app finds it one click away. Nothing is drawn while
 * the accounts run none, or when the count cannot be read.
 *
 * App Platforms finds an environment from its telemetry, whatever account
 * it is in, and its lists hold every one: an environment in an account no
 * connection reads is in them too. So each count opens its list with the
 * Cloud Account chip set to the accounts it counted
 * (AppPlatformsListRoutes): the list holds exactly what the card counts,
 * and the chip, which can be cleared, says why it holds no more. Before,
 * the lists opened whole, and the card had to say what else they held
 * (#5646's and #5702's reviews).
 */

export const APP_PLATFORMS_CARD_TITLE: string = translationKey("App Platforms");
export const APP_PLATFORMS_CARD_DESCRIPTION: string = translationKey(
  "The apps that run in these accounts on managed app and container platforms - ECS, Cloud Run, App Service and more.",
);
export const APP_PLATFORMS_ENVIRONMENTS: PluralTemplate = {
  one: "{{count}} environment",
  other: "{{count}} environments",
};
export const APP_PLATFORMS_APPS: PluralTemplate = {
  one: "{{count}} app",
  other: "{{count}} apps",
};
export interface CloudAppPlatformsCounts {
  // In the accounts Cloud reads.
  environments: number;
  apps: number;
  /*
   * Those accounts, as the environments' own telemetry names them - the
   * values the lists' Cloud Account chip filters by - each once.
   */
  accountIds: Array<string>;
}

// How an account is matched to an environment: its cloud and its id there.
function toAccountKey(provider: string, accountId: string): string {
  return `${(provider || "").toLowerCase()}:${(accountId || "").trim().toLowerCase()}`;
}

// A cloud of the accounts, as its environments store its name and theirs.
interface MatchedCloud {
  spellings: Set<string>;
  accountIds: Set<string>;
}

// The environments the card counts: App Platforms', archived ones left out.
function environmentsQuery(): Query<CloudResource> {
  return {
    isArchived: false,
    cloudResourceKind: CloudResourceKind.Environment,
  };
}

// One value, or any of several, as a filter on a column.
function oneOf(values: Array<string>): string | Includes {
  return values.length === 1 ? values[0]! : new Includes(values);
}

/*
 * The ids an environment of the accounts may store, each in the spellings
 * an account's resources are matched by (CloudAccountScope) - for a
 * grouped count narrowed to them.
 */
function accountIdSpellings(
  accounts: Array<{ provider: string; accountId: string }>,
): Array<string> {
  return Array.from(
    new Set<string>(
      accounts.flatMap(
        (account: { provider: string; accountId: string }): Array<string> => {
          return getCloudAccountIdSpellings(account.accountId || "");
        },
      ),
    ),
  ).sort();
}

// The environments by cloud and account, as their telemetry names them.
async function countEnvironmentsByAccount(
  query: Query<CloudResource>,
): Promise<CountByGroupResult> {
  return await ModelAPI.countByGroup<CloudResource>({
    modelType: CloudResource,
    query,
    groupBy: ["cloudProvider", "cloudAccountId"],
  });
}

/*
 * The environments of the connected accounts - an environment is one per
 * platform, account and Region, named by its own telemetry - and how many
 * apps they run.
 *
 * Counted, never listed (#12437): the environments by cloud and account in
 * one grouped count, and their apps through the environment each runs in,
 * one count a cloud. It read every environment, the first 10,000, to match
 * them here and post their ids back as an IN list to count their apps - an
 * environment past those was never counted. An account matches as before:
 * its cloud and its id, in any case, around any spaces; the counts then
 * name each matched account as its environments store it, so the apps are
 * counted on exactly those.
 *
 * A grouped count answers the 1,000 largest groups. Past that many
 * accounts' environments, it is asked again for the accounts' own ids in
 * the spellings they may be stored in (accountIdSpellings), which are few.
 */
export async function fetchCloudAppPlatformsCounts(
  accounts: Array<{ provider: string; accountId: string }>,
): Promise<CloudAppPlatformsCounts> {
  const keys: Set<string> = new Set(
    accounts.map((account: { provider: string; accountId: string }): string => {
      return toAccountKey(account.provider, account.accountId);
    }),
  );

  if (keys.size === 0) {
    return { environments: 0, apps: 0, accountIds: [] };
  }

  let grouped: CountByGroupResult =
    await countEnvironmentsByAccount(environmentsQuery());

  if (grouped.hasMore) {
    grouped = await countEnvironmentsByAccount({
      ...environmentsQuery(),
      cloudAccountId: new Includes(accountIdSpellings(accounts)),
    });
  }

  let environments: number = 0;
  // Each matched cloud, by its name in lower case.
  const byProvider: Map<string, MatchedCloud> = new Map<string, MatchedCloud>();

  for (const group of grouped.groups) {
    const provider: CountByGroupValue | undefined =
      group.values["cloudProvider"];
    const accountId: CountByGroupValue | undefined =
      group.values["cloudAccountId"];

    // An environment that names no cloud or no account is in no account.
    if (
      typeof provider !== "string" ||
      typeof accountId !== "string" ||
      !provider.trim() ||
      !accountId.trim() ||
      !keys.has(toAccountKey(provider, accountId))
    ) {
      continue;
    }

    environments += group.count;

    const cloud: string = provider.toLowerCase();
    const matched: MatchedCloud = byProvider.get(cloud) || {
      spellings: new Set<string>(),
      accountIds: new Set<string>(),
    };

    matched.spellings.add(provider);
    matched.accountIds.add(accountId);
    byProvider.set(cloud, matched);
  }

  if (environments === 0) {
    return { environments: 0, apps: 0, accountIds: [] };
  }

  // As each environment stores it, so the lists' chip matches them exactly.
  const accountIds: Array<string> = Array.from(
    new Set(
      Array.from(byProvider.values()).flatMap(
        (matched: MatchedCloud): Array<string> => {
          return Array.from(matched.accountIds).map(
            (accountId: string): string => {
              return accountId.trim();
            },
          );
        },
      ),
    ),
  ).sort();

  const appCounts: Array<number> = await Promise.all(
    Array.from(byProvider.values()).map(
      (matched: MatchedCloud): Promise<number> => {
        return ModelAPI.count<CloudApp>({
          modelType: CloudApp,
          query: {
            cloudResource: {
              ...environmentsQuery(),
              cloudProvider: oneOf(Array.from(matched.spellings).sort()),
              cloudAccountId: oneOf(Array.from(matched.accountIds).sort()),
            },
          } as Query<CloudApp>,
        });
      },
    ),
  );

  const apps: number = appCounts.reduce(
    (sum: number, count: number): number => {
      return sum + (count || 0);
    },
    0,
  );

  return { environments, apps, accountIds };
}

const CountLink: FunctionComponent<{
  to: Route;
  icon: IconProp;
  text: string;
  testId: string;
}> = (props: {
  to: Route;
  icon: IconProp;
  text: string;
  testId: string;
}): ReactElement => {
  return (
    <AppLink
      to={props.to}
      dataTestId={props.testId}
      className="flex min-w-0 items-center gap-3 rounded-lg border border-gray-200 px-4 py-3 text-sm font-medium text-gray-900 transition-colors hover:border-indigo-300 hover:bg-indigo-50/40"
    >
      <Icon icon={props.icon} className="h-4 w-4 flex-none text-indigo-500" />
      <span className="min-w-0 break-words">{props.text}</span>
    </AppLink>
  );
};

export interface ComponentProps {
  accounts: Array<{ provider: string; accountId: string }>;
}

const CloudAppPlatformsCard: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [counts, setCounts] = useState<CloudAppPlatformsCounts | null>(null);
  const accountsKey: string = props.accounts
    .map((account: { provider: string; accountId: string }): string => {
      return toAccountKey(account.provider, account.accountId);
    })
    .sort()
    .join(",");

  useEffect(() => {
    let ignore: boolean = false;

    fetchCloudAppPlatformsCounts(props.accounts)
      .then((found: CloudAppPlatformsCounts): void => {
        if (!ignore) {
          setCounts(found);
        }
      })
      .catch((): void => {
        // A count that cannot be read draws nothing: it only points elsewhere.
        if (!ignore) {
          setCounts(null);
        }
      });

    return (): void => {
      ignore = true;
    };
  }, [accountsKey]);

  if (!counts || counts.environments === 0) {
    return <></>;
  }

  return (
    <Card
      title={APP_PLATFORMS_CARD_TITLE}
      description={APP_PLATFORMS_CARD_DESCRIPTION}
    >
      <div
        className="[container-type:inline-size]"
        data-testid="cloud-app-platforms-card"
      >
        <div className="grid grid-cols-1 gap-3 [@container(min-width:28rem)]:grid-cols-2">
          <CountLink
            to={getAppPlatformsEnvironmentsRoute(counts.accountIds)}
            icon={IconProp.Cloud}
            text={translator.translatePlural(
              APP_PLATFORMS_ENVIRONMENTS,
              counts.environments,
            )}
            testId="cloud-app-platforms-environments"
          />
          <CountLink
            to={getAppPlatformsAppsRoute(counts.accountIds)}
            icon={IconProp.Squares}
            text={translator.translatePlural(APP_PLATFORMS_APPS, counts.apps)}
            testId="cloud-app-platforms-apps"
          />
        </div>
      </div>
    </Card>
  );
};

export default CloudAppPlatformsCard;
