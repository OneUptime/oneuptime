import PageComponentProps from "../../PageComponentProps";
import DatabasePerspectiveBar from "../../../Components/DatabaseCrossLinks/DatabasePerspectiveBar";
import { isDatabaseLikeDataStoreFamily } from "../../../Components/DatabaseCrossLinks/ResolveDatabaseCrossLinks";
import EmptyFigure from "Common/UI/Components/EmptyFigure/EmptyFigure";
import DataSecurityApi from "../../../Components/DataSecurity/DataSecurityApi";
import {
  ExposurePill,
  SensitivityPill,
  SeverityPill,
} from "../../../Components/DataSecurity/DataSecurityPills";
import DeclaredStoreOverview from "../../../Components/DataSecurity/DeclaredStoreOverview";
import StoreDataPaths from "../../../Components/DataSecurity/StoreDataPaths";
import { getDataStoreEnvironmentTitle } from "../../../Components/DataSecurity/DataSecurityCatalogTerms";
import StoreDataTypeList from "../../../Components/DataSecurity/StoreDataTypeList";
import StoreNextContentScan, {
  getStoreScanNowRefusal,
  getStoreScanStopDetail,
} from "../../../Components/DataSecurity/StoreNextContentScan";
import { readDataSecuritySetting } from "../../../Components/DataSecurity/UseDataSecuritySetting";
import { getStoreProviderName } from "../../../Components/DataSecurity/StoreFieldOptions";
import { getDataSecurityIssueRoute } from "../../../Components/DataSecurity/StoreIssuesTable";
import StorePostureChecklist, {
  getPostureFactLines,
} from "../../../Components/DataSecurity/StorePostureChecklist";
import EventStatBar from "../../../Components/EventView/EventStatBar";
import EventStatTile from "../../../Components/EventView/EventStatTile";
import { ResourceOwnerEntry } from "../../../Components/ResourceOwners/OwnerEntry";
import AppLink from "../../../Components/AppLink/AppLink";
import RankedBars, {
  RankedBarItem,
} from "../../../Components/SecurityOverview/RankedBars";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import {
  DataStoreKindFacts,
  getDataStoreKindFacts,
  useDataStoreViewContext,
} from "./DataStoreViewContext";
import DataSecurityIssue from "Common/Models/DatabaseModels/DataSecurityIssue";
import DataSecuritySetting from "Common/Models/DatabaseModels/DataSecuritySetting";
import DataStore from "Common/Models/DatabaseModels/DataStore";
import DataStoreOwnerTeam from "Common/Models/DatabaseModels/DataStoreOwnerTeam";
import DataStoreOwnerUser from "Common/Models/DatabaseModels/DataStoreOwnerUser";
import Probe from "Common/Models/DatabaseModels/Probe";
import Route from "Common/Types/API/Route";
import Select from "Common/Types/BaseDatabase/Select";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import DataCategory from "Common/Types/DataSecurity/DataCategory";
import DataSecurityIssueStatus from "Common/Types/DataSecurity/DataSecurityIssueStatus";
import {
  DataStoreExposureCheck,
  getDataStoreExposureCheck,
  isDeclaredDataStoreKind,
} from "Common/Types/DataSecurity/DataStoreKind";
import {
  DataStoreExposure,
  DataStorePostureReadFrom,
  isPostureFactUnknowable,
} from "Common/Types/DataSecurity/DataStorePosture";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import SecuritySeverity from "Common/Types/SecuritySeverity";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Card, { CardButtonSchema } from "Common/UI/Components/Card/Card";
import CardGrid from "Common/UI/Components/Card/CardGrid";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import CardModelDetail from "Common/UI/Components/ModelDetail/CardModelDetail";
import FieldType from "Common/UI/Components/Types/FieldType";
import Icon from "Common/UI/Components/Icon/Icon";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import IsolatedText from "Common/UI/Components/IsolatedText/IsolatedText";
import PeopleAvatar from "Common/UI/Components/PeoplePicker/PeopleAvatar";
import { PeoplePickerKind } from "Common/UI/Components/PeoplePicker/PeoplePickerTypes";
import API from "Common/UI/Utils/API/API";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import PermissionGate, { ModelAction } from "Common/UI/Utils/PermissionGate";
import ProjectUtil from "Common/UI/Utils/Project";
import {
  PluralTemplate,
  Translator,
  translatableTerm,
  translationKey,
} from "Common/UI/Utils/TranslateTemplate";
import {
  DataStoreContentScanFacts,
  DataStoreContentScanStop,
  getDataStoreContentScanStop,
} from "Common/Utils/DataSecurity/DataStoreContentScanSchedule";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import EmptyValue from "Common/UI/Components/Detail/EmptyValue";

/*
 * ONE STORE AT A GLANCE: how sensitive it is and why, how exposed it is,
 * what is inside it, how it is set up - each fact of its configuration as a
 * line that passes, fails or could not be read - who can reach it and where
 * its data goes (StoreDataPaths), what to fix on it first, and who owns it.
 *
 * Scan Now samples its content again, and Check Now reads its configuration
 * again and runs its checks; each says what it started, and the page reads
 * the store again.
 *
 * Where OneUptime does not know how exposed a store is, it says why (#11140):
 * not checked yet - and what will check it - or not checkable for a store of
 * its kind, or not knowable from inside your network, where a store you run
 * was asked. Its Configuration card says the same, never that a cloud
 * connection will read a store no cloud lists.
 */

const SEVERITY_BAR_COLORS: Readonly<Record<SecuritySeverity, string>> = {
  [SecuritySeverity.Critical]: "#ef4444",
  [SecuritySeverity.High]: "#f97316",
  [SecuritySeverity.Medium]: "#eab308",
  [SecuritySeverity.Low]: "#3b82f6",
};

// What the Overview reads of the store.
const OVERVIEW_SELECT: Select<DataStore> = {
  _id: true,
  name: true,
  kind: true,
  family: true,
  provider: true,
  databaseServerId: true,
  tableHealthDatabaseServerId: true,
  cloudResourceId: true,
  providerResourceId: true,
  isTableHealthEnabled: true,
  sensitivity: true,
  sensitivityOverride: true,
  dataTypeIds: true,
  dataCategories: true,
  exposure: true,
  posture: true,
  estimatedRecords: true,
  isContentScanEnabled: true,
  configurationReadAt: true,
  contentScannedAt: true,
  findingCount: true,
  openIssueCount: true,
  highestIssueSeverity: true,
  riskScore: true,
  isPublicByDesign: true,
  // Whether, and when, its content is scanned next (StoreNextContentScan).
  projectId: true,
  isArchived: true,
  scanProbeId: true,
  probeConnectionVariable: true,
  nextContentScanAt: true,
  /*
   * Through the store, as the claim's join reads it: a global probe or
   * another project's comes back as what it is. These columns are readable
   * on a relation by anyone who may read the store.
   */
  scanProbe: {
    _id: true,
    name: true,
    isGlobalProbe: true,
    projectId: true,
    connectionStatus: true,
  },
};

interface StoreOverviewData {
  store: DataStore | null;
  topIssues: Array<DataSecurityIssue>;
  owners: Array<ResourceOwnerEntry>;
  // The project's Data Security settings, or null for the defaults.
  setting: DataSecuritySetting | null;
}

/*
 * The probe a store is scanned from, or undefined when it names none or the
 * read came back without it: then nothing is said of the probe. A probe
 * deleted takes its stores' scanProbeId with it.
 */
function getScanProbe(store: DataStore | null): Probe | undefined {
  return store?.scanProbeId && store.scanProbe ? store.scanProbe : undefined;
}

/*
 * How a store was found, in the reader's words: the server writes these
 * (DataSecurityDiscovery, DataStoreService), and each is looked up here.
 */
export const STORE_FOUND_FROM_TERMS: ReadonlyArray<string> = [
  translationKey("Cloud inventory"),
  translationKey("Cloud read"),
  translationKey("Database product"),
  translationKey("Service map"),
  translationKey("Telemetry"),
  translationKey("Manual"),
];

// The owners the card names before "+2 more"; the Owners page has them all.
export const STORE_OWNERS_SHOWN: number = 5;

const MORE_OWNERS: PluralTemplate = {
  one: "+{{count}} more",
  other: "+{{count}} more",
};

const SEE_FINDINGS: string = translationKey("See every finding");

/*
 * A store's owners on its Overview: each a picture and a name, one a line,
 * the way an incident's header names its owners - initials alone told
 * nobody who they were. Past five, the rest are on the Owners page.
 */
const StoreOwnersList: FunctionComponent<{
  owners: Array<ResourceOwnerEntry>;
  ownersRoute: Route;
}> = (props: {
  owners: Array<ResourceOwnerEntry>;
  ownersRoute: Route;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const shown: Array<ResourceOwnerEntry> = props.owners.slice(
    0,
    STORE_OWNERS_SHOWN,
  );
  const rest: number = props.owners.length - shown.length;

  return (
    <ul className="space-y-3" data-testid="data-store-owners-list">
      {shown.map((owner: ResourceOwnerEntry, index: number): ReactElement => {
        const isUser: boolean = owner.kind === "user";
        const name: string =
          owner.kind === "user"
            ? owner.user.name?.toString() ||
              owner.user.email?.toString() ||
              translator.translateText("User") ||
              "User"
            : owner.team.name || translator.translateText("Team") || "Team";
        const detail: string =
          owner.kind === "user"
            ? owner.user.name && owner.user.email
              ? owner.user.email.toString()
              : ""
            : translator.translateText("Team") || "Team";

        return (
          <li
            key={`${owner.kind}-${index}`}
            className="flex min-w-0 items-center gap-3"
          >
            <PeopleAvatar
              item={{
                kind: isUser ? PeoplePickerKind.User : PeoplePickerKind.Team,
                name: name,
                userId:
                  owner.kind === "user"
                    ? owner.user._id?.toString() || undefined
                    : undefined,
                hasProfilePicture:
                  owner.kind === "user" && Boolean(owner.user.profilePictureId),
              }}
              size="sm"
            />
            <div className="min-w-0">
              <div className="truncate text-sm font-medium text-gray-900">
                <IsolatedText text={name} />
              </div>
              {detail ? (
                <div className="truncate text-xs text-gray-500">
                  <IsolatedText text={detail} />
                </div>
              ) : (
                <></>
              )}
            </div>
          </li>
        );
      })}
      {rest > 0 ? (
        <li>
          <AppLink
            to={props.ownersRoute}
            className="text-sm font-medium text-indigo-600 hover:text-indigo-700 hover:underline"
          >
            <span>{translator.translatePlural(MORE_OWNERS, rest)}</span>
          </AppLink>
        </li>
      ) : (
        <></>
      )}
    </ul>
  );
};

type ActionKind = "scan" | "check";

interface ActionResult {
  type: AlertType;
  text: string;
}

async function readOwners(
  dataStoreId: ObjectID,
): Promise<Array<ResourceOwnerEntry>> {
  try {
    const [users, teams] = await Promise.all([
      ModelAPI.getList<DataStoreOwnerUser>({
        modelType: DataStoreOwnerUser,
        query: { dataStoreId: dataStoreId },
        select: {
          user: { _id: true, name: true, email: true, profilePictureId: true },
        },
        limit: 50,
        skip: 0,
        sort: {},
      }),
      ModelAPI.getList<DataStoreOwnerTeam>({
        modelType: DataStoreOwnerTeam,
        query: { dataStoreId: dataStoreId },
        select: { team: { _id: true, name: true } },
        limit: 50,
        skip: 0,
        sort: {},
      }),
    ]);

    return [
      ...(users as ListResult<DataStoreOwnerUser>).data
        .filter((owner: DataStoreOwnerUser): boolean => {
          return Boolean(owner.user);
        })
        .map((owner: DataStoreOwnerUser): ResourceOwnerEntry => {
          return { kind: "user", user: owner.user! };
        }),
      ...(teams as ListResult<DataStoreOwnerTeam>).data
        .filter((owner: DataStoreOwnerTeam): boolean => {
          return Boolean(owner.team);
        })
        .map((owner: DataStoreOwnerTeam): ResourceOwnerEntry => {
          return { kind: "team", team: owner.team! };
        }),
    ];
  } catch {
    // Someone who may not read owners sees none.
    return [];
  }
}

// The project's Data Security settings: the defaults when they cannot be read.
async function readProjectSetting(
  projectId: ObjectID | undefined,
): Promise<DataSecuritySetting | null> {
  if (!projectId) {
    return null;
  }

  try {
    return await readDataSecuritySetting(projectId);
  } catch {
    return null;
  }
}

async function readTopIssues(
  dataStoreId: ObjectID,
): Promise<Array<DataSecurityIssue>> {
  try {
    const result: ListResult<DataSecurityIssue> =
      await ModelAPI.getList<DataSecurityIssue>({
        modelType: DataSecurityIssue,
        query: {
          dataStoreId: dataStoreId,
          status: DataSecurityIssueStatus.Open,
        },
        select: { _id: true, title: true, severity: true, riskScore: true },
        sort: { riskScore: SortOrder.Descending },
        limit: 5,
        skip: 0,
      });

    return result.data;
  } catch {
    return [];
  }
}

const ScannedDataStoreOverview: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();
  const { dataStoreId, dataStore: layoutStore } = useDataStoreViewContext();
  const dataStoreIdString: string = dataStoreId.toString();

  const [data, setData] = useState<StoreOverviewData | null>(null);
  const [error, setError] = useState<string>("");
  const [readCount, setReadCount] = useState<number>(0);
  const [runningAction, setRunningAction] = useState<ActionKind | null>(null);
  const [actionResult, setActionResult] = useState<ActionResult | null>(null);

  useEffect(() => {
    let isCurrent: boolean = true;

    const load: () => Promise<void> = async (): Promise<void> => {
      try {
        const [store, topIssues, owners] = await Promise.all([
          ModelAPI.getItem<DataStore>({
            modelType: DataStore,
            id: dataStoreId,
            select: OVERVIEW_SELECT,
          }),
          readTopIssues(dataStoreId),
          readOwners(dataStoreId),
        ]);

        const setting: DataSecuritySetting | null = await readProjectSetting(
          store?.projectId || ProjectUtil.getCurrentProjectId() || undefined,
        );

        if (isCurrent) {
          setError("");
          setData({ store, topIssues, owners, setting });
        }
      } catch (err) {
        if (isCurrent) {
          setError(API.getFriendlyMessage(err));
        }
      }
    };

    void load();

    return () => {
      isCurrent = false;
    };
  }, [dataStoreIdString, readCount]);

  const readAgain: () => void = (): void => {
    setReadCount((count: number): number => {
      return count + 1;
    });
  };

  const route: (page: PageMap) => Route = (page: PageMap): Route => {
    return RouteUtil.populateRouteParams(RouteMap[page] as Route, {
      modelId: dataStoreId,
    });
  };

  const runAction: (kind: ActionKind) => Promise<void> = async (
    kind: ActionKind,
  ): Promise<void> => {
    setRunningAction(kind);
    setActionResult(null);

    // A probe's store waits for the probe to ask for work: nothing starts now.
    const isScannedFromProbe: boolean = Boolean(data?.store?.scanProbeId);
    // What Check Now reads again for its kind: a cloud's settings, or nothing (#11140).
    const checkOfKind: DataStoreExposureCheck = getDataStoreExposureCheck(
      data?.store?.kind,
    );

    try {
      if (kind === "scan") {
        await DataSecurityApi.scanNow(dataStoreId);
      } else {
        await DataSecurityApi.checkNow(dataStoreId);
      }

      setActionResult({
        type: AlertType.SUCCESS,
        text:
          kind === "scan"
            ? isScannedFromProbe
              ? translator.translateTemplate(
                  "The next time {{probe}} asks for work, it scans this store's content. What it finds shows on What's Inside when it is done.",
                  {
                    probe:
                      getScanProbe(data?.store || null)?.name ||
                      translatableTerm("its probe"),
                  },
                )
              : translator.translateText(
                  "A scan of this store's content has started. What it finds shows on What's Inside when it is done.",
                ) || ""
            : checkOfKind === DataStoreExposureCheck.CloudApi
              ? translator.translateText(
                  "This store's configuration is being read again and its checks run. Its issues update in a minute or two.",
                ) || ""
              : checkOfKind === DataStoreExposureCheck.Endpoint
                ? translator.translateText(
                    "Its checks run again now. Whether it answers without credentials is asked again with its next content scan: Scan Now runs one.",
                  ) || ""
                : translator.translateText(
                    "Its checks run again on what OneUptime knows of it. Its issues update in a minute or two.",
                  ) || "",
      });
      readAgain();
    } catch (err) {
      setActionResult({
        type: AlertType.DANGER,
        text: API.getFriendlyMessage(err),
      });
    }

    setRunningAction(null);
  };

  if (error && !data) {
    return <ErrorMessage message={error} onRefreshClick={readAgain} />;
  }

  if (!data) {
    return <PageSkeleton />;
  }

  const store: DataStore | null = data.store || layoutStore;

  if (!store) {
    return (
      <ErrorMessage
        message="This data store could not be read. It may have been deleted, or you may not have permission to see it."
        onRefreshClick={readAgain}
      />
    );
  }

  const kindFacts: DataStoreKindFacts = getDataStoreKindFacts(store.kind);
  const scanProbe: Probe | undefined = getScanProbe(store);
  // What decides whether, and when, its content is scanned next.
  const scanFacts: DataStoreContentScanFacts = {
    store: store,
    scanProbe: scanProbe,
    projectSetting: data.setting,
  };
  const scanStop: DataStoreContentScanStop | null =
    getDataStoreContentScanStop(scanFacts);
  const openIssueCount: number = store.openIssueCount || 0;
  const findingCount: number = store.findingCount || 0;
  const hasConfiguration: boolean =
    Boolean(store.posture?.readAt) &&
    getPostureFactLines(store.posture).length > 0;
  // How OneUptime learns how exposed a store of its kind is (#11140).
  const exposureCheck: DataStoreExposureCheck = getDataStoreExposureCheck(
    store.kind,
  );

  // What the Exposure tile says under its pill: where it was read, or why it was not.
  const exposureDescription: string =
    (store.isPublicByDesign
      ? translator.translateText("Public by design")
      : store.exposure === DataStoreExposure.CannotBeChecked
        ? translator.translateText(
            "OneUptime has no way to check this kind of store",
          )
        : store.exposure === DataStoreExposure.NotChecked
          ? exposureCheck === DataStoreExposureCheck.Endpoint
            ? scanStop
              ? translator.translateText(
                  "Asked with its content scans, which don't run now",
                )
              : translator.translateText("Asked with its next content scan")
            : translator.translateText(
                "Read from a cloud connection with Data Security on",
              )
          : store.exposure === DataStoreExposure.Unknown &&
              isPostureFactUnknowable(store.posture, "publicNetworkAccess")
            ? translator.translateText(
                "Can't be known from inside your network",
              )
            : translator.translateText("Who could reach it from outside")) ||
    "";

  // Where a store you run was asked without credentials, under its checklist.
  const askedFrom: string | null =
    store.posture?.readFrom === DataStorePostureReadFrom.Internet
      ? translator.translateText(
          "Asked without credentials from OneUptime's servers, over the internet, with its last content scan.",
        ) || null
      : store.posture?.readFrom === DataStorePostureReadFrom.Network
        ? scanProbe?.name
          ? translator.translateTemplate(
              "Asked without credentials from {{probe}} in your network, with its last content scan.",
              { probe: scanProbe.name },
            )
          : translator.translateText(
              "Asked without credentials from OneUptime's servers in your network, with its last content scan.",
            ) || null
        : null;

  // What the Configuration card says while it has nothing read to list.
  const configurationNotRead: string =
    (kindFacts.isTelemetry
      ? translator.translateText(
          "A service's telemetry has no configuration of its own to read. What is found in it is on What's Inside.",
        )
      : exposureCheck === DataStoreExposureCheck.Endpoint
        ? scanStop
          ? translator.translateText(
              "Not checked: whether it answers without credentials, and whether it requires TLS, is asked with its content scans, and none runs now.",
            )
          : translator.translateText(
              "Not checked yet: whether it answers without credentials, and whether it requires TLS, is asked with its first content scan.",
            )
        : exposureCheck === DataStoreExposureCheck.CloudApi
          ? translator.translateText(
              "OneUptime has not read this store's configuration yet. It is read from a cloud connection with Data Security turned on.",
            )
          : translator.translateText(
              "OneUptime has no way to read this kind of store's configuration, so its exposure reads Can't be checked. Its Settings say what is checked.",
            )) || "";

  // Scan Now and Check Now change the store: they need the right to edit it.
  const gate: (button: CardButtonSchema) => Array<CardButtonSchema> = (
    button: CardButtonSchema,
  ): Array<CardButtonSchema> => {
    const gated: CardButtonSchema | null = PermissionGate.gateCardButton(
      button,
      new DataStore(),
      ModelAction.Update,
    );

    return gated ? [gated] : [];
  };

  /*
   * Why Scan Now would scan nothing: by the rules the server scans by, so it
   * never says a scan started that will not run.
   */
  const scanDisabledReason: string | undefined = getStoreScanNowRefusal(
    scanFacts,
    translator,
    scanProbe?.name,
  );

  const scanButtons: Array<CardButtonSchema> = gate({
    title: "Scan Now",
    icon: IconProp.MagnifyingGlass,
    buttonStyle: ButtonStyleType.NORMAL,
    isLoading: runningAction === "scan",
    disabled: Boolean(scanDisabledReason) || runningAction !== null,
    ...(scanDisabledReason ? { tooltip: scanDisabledReason } : {}),
    onClick: () => {
      void runAction("scan");
    },
  });

  const checkButtons: Array<CardButtonSchema> = gate({
    title: "Check Now",
    icon: IconProp.Refresh,
    buttonStyle: ButtonStyleType.NORMAL,
    isLoading: runningAction === "check",
    disabled: runningAction !== null,
    onClick: () => {
      void runAction("check");
    },
  });

  const topIssueItems: Array<RankedBarItem> = data.topIssues.map(
    (issue: DataSecurityIssue): RankedBarItem => {
      const riskScore: number = issue.riskScore || 0;
      const severity: SecuritySeverity = issue.severity || SecuritySeverity.Low;

      return {
        key: issue._id?.toString() || issue.title || "",
        // The check's title, in the reader's language, as the issue's page has it.
        label: translator.translateText(issue.title || "") || issue.title || "",
        count: riskScore,
        fillPercent: riskScore,
        color: SEVERITY_BAR_COLORS[severity],
        badge: <SeverityPill severity={severity} />,
        to: getDataSecurityIssueRoute(issue._id!),
      };
    },
  );

  const categories: Array<DataCategory> = store.dataCategories || [];

  return (
    <div className="space-y-5">
      {isDatabaseLikeDataStoreFamily(store.family) && store._id ? (
        <DatabasePerspectiveBar
          source={{
            active: "security",
            dataStoreId: new ObjectID(store._id.toString()),
            name: store.name || "",
            kind: store.kind,
            family: store.family,
            databaseServerId: store.databaseServerId,
            tableHealthDatabaseServerId: store.tableHealthDatabaseServerId,
            cloudResourceId: store.cloudResourceId,
            providerResourceId: store.providerResourceId,
            isTableHealthEnabled: store.isTableHealthEnabled,
          }}
        />
      ) : (
        <></>
      )}
      {actionResult ? (
        <Alert
          type={actionResult.type}
          title={actionResult.text}
          onClose={() => {
            setActionResult(null);
          }}
        />
      ) : (
        <></>
      )}

      <EventStatBar
        columns={4}
        isLaidOutByOwnWidth={true}
        ariaLabel="Data store figures"
      >
        <EventStatTile
          variant="segment"
          icon={IconProp.Fingerprint}
          label="Sensitivity"
          value={
            <SensitivityPill
              sensitivity={store.sensitivityOverride || store.sensitivity}
            />
          }
          description={
            store.sensitivityOverride
              ? translator.translateTemplate(
                  "Set by hand. Its scans found {{level}}.",
                  {
                    level: translator.translateText(store.sensitivity) || "",
                  },
                )
              : translator.translateText(
                  "From the most sensitive data found in it",
                )
          }
        />
        <EventStatTile
          variant="segment"
          icon={IconProp.Globe}
          label="Exposure"
          value={<ExposurePill exposure={store.exposure} />}
          description={exposureDescription}
        />
        <EventStatTile
          variant="segment"
          icon={IconProp.ShieldExclamation}
          label="Open Issues"
          value={translator.formatNumber(openIssueCount)}
          description={
            openIssueCount > 0 && store.highestIssueSeverity
              ? translator.translateTemplate("The worst is {{severity}}", {
                  severity:
                    translator.translateText(store.highestIssueSeverity) || "",
                })
              : translator.translateText("Nothing to fix right now")
          }
        />
        <EventStatTile
          variant="segment"
          icon={IconProp.Gauge}
          label="Risk Score"
          value={translator.formatNumber(store.riskScore || 0)}
          description={translator.translateText(
            "Its worst open issue's, from 0 to 100",
          )}
        />
      </EventStatBar>

      <CardGrid columns={2}>
        <Card
          headerLayout="stacked"
          title="What's Inside"
          description="The kinds of sensitive data its scans found, from samples of its content."
          buttons={scanButtons}
        >
          <div className="space-y-4">
            {categories.length > 0 ? (
              <div className="flex flex-wrap gap-1.5">
                {categories.map((category: DataCategory): ReactElement => {
                  return (
                    <Pill
                      key={category}
                      text={category}
                      tone={PillTone.Info}
                      isDotHidden={true}
                    />
                  );
                })}
              </div>
            ) : (
              <></>
            )}
            {(store.dataTypeIds || []).length > 0 ? (
              <StoreDataTypeList
                dataTypeIds={store.dataTypeIds}
                maxVisible={8}
              />
            ) : (
              <p className="text-sm text-gray-500">
                {store.contentScannedAt
                  ? translator.translateText(
                      "Its scans found nothing sensitive.",
                    )
                  : scanStop
                    ? // Never "not scanned yet" of a store nothing will scan.
                      getStoreScanStopDetail(
                        scanStop,
                        translator,
                        scanProbe?.name,
                      )
                    : translator.translateText(
                        "Its content has not been scanned yet.",
                      )}
              </p>
            )}
            {/*
             * The two figures side by side, their numbers on one line
             * however many lines either label takes.
             */}
            <dl className="grid grid-flow-col grid-cols-2 grid-rows-[auto_auto] gap-x-4 gap-y-1 border-t border-gray-100 pt-4">
              <dt className="self-end text-xs font-medium uppercase tracking-wide text-gray-500">
                {translator.translateText("Findings")}
              </dt>
              <dd className="text-lg font-semibold text-gray-900">
                {translator.formatNumber(findingCount)}
              </dd>
              <dt className="self-end text-xs font-medium uppercase tracking-wide text-gray-500">
                {translator.translateText("Estimated Sensitive Records")}
              </dt>
              <dd className="text-lg font-semibold text-gray-900">
                {typeof store.estimatedRecords === "number" ? (
                  translator.formatNumber(store.estimatedRecords)
                ) : (
                  <EmptyFigure />
                )}
              </dd>
            </dl>
            {findingCount > 0 ? (
              <AppLink
                to={route(PageMap.DATA_SECURITY_STORE_VIEW_INSIDE)}
                className="inline-flex items-center gap-1 text-sm font-medium text-indigo-600 hover:text-indigo-700 hover:underline"
              >
                <span>{translator.translateText(SEE_FINDINGS)}</span>
                <Icon icon={IconProp.ChevronRight} className="h-4 w-4" />
              </AppLink>
            ) : (
              <></>
            )}
          </div>
        </Card>

        <Card
          headerLayout="stacked"
          title="Configuration"
          description="What its configuration says about its safety: Unknown where OneUptime could not read it, Can't be checked where nothing could from there."
          buttons={checkButtons}
        >
          {hasConfiguration ? (
            <div className="space-y-3">
              <StorePostureChecklist facts={store.posture} />
              {askedFrom ? (
                <p
                  className="text-xs text-gray-500"
                  data-testid="data-store-posture-asked-from"
                >
                  {askedFrom}
                </p>
              ) : (
                <></>
              )}
            </div>
          ) : (
            <p
              className="text-sm text-gray-500"
              data-testid="data-store-configuration-not-read"
            >
              {configurationNotRead}
            </p>
          )}
        </Card>
      </CardGrid>

      <StoreDataPaths
        dataStoreId={dataStoreId}
        store={{
          id: dataStoreIdString,
          name: store.name || "",
          kind: store.kind,
          sensitivity: store.sensitivityOverride || store.sensitivity,
          exposure: store.exposure,
        }}
        refreshToken={readCount}
      />

      <CardGrid columns={2}>
        <Card
          headerLayout="stacked"
          title="Fix These First"
          description="Its open issues with the highest risk, from 0 to 100."
          buttons={[
            {
              title: "See All Issues",
              icon: IconProp.ShieldExclamation,
              buttonStyle: ButtonStyleType.NORMAL,
              onClick: () => {
                Navigation.navigate(
                  route(PageMap.DATA_SECURITY_STORE_VIEW_ISSUES),
                );
              },
            },
          ]}
        >
          <RankedBars
            items={topIssueItems}
            total={100}
            emptyText="No open issues on this store."
          />
        </Card>
        <Card
          headerLayout="stacked"
          title="Owners"
          description="The people and teams this store's issues go to."
          buttons={[
            {
              title: "Manage Owners",
              icon: IconProp.Team,
              buttonStyle: ButtonStyleType.NORMAL,
              onClick: () => {
                Navigation.navigate(
                  route(PageMap.DATA_SECURITY_STORE_VIEW_OWNERS),
                );
              },
            },
          ]}
        >
          {data.owners.length > 0 ? (
            <StoreOwnersList
              owners={data.owners}
              ownersRoute={route(PageMap.DATA_SECURITY_STORE_VIEW_OWNERS)}
            />
          ) : (
            <p className="text-sm text-gray-500">
              {translator.translateText(
                "Nobody owns this store yet. An owner gets its issues; owner rules can name owners for every store like it.",
              )}
            </p>
          )}
        </Card>
      </CardGrid>

      <CardModelDetail<DataStore>
        name="About This Store"
        cardProps={{
          title: "About This Store",
          description:
            "Where it lives, how OneUptime found it, and when it last looked.",
        }}
        isEditable={false}
        modelDetailProps={{
          showDetailsInNumberOfColumns: 2,
          modelType: DataStore,
          id: "data-store-about",
          modelId: dataStoreId,
          fields: [
            {
              field: { kind: true },
              title: "Kind",
              fieldType: FieldType.Text,
            },
            {
              field: { provider: true },
              title: "Provider",
              fieldType: FieldType.Element,
              getElement: (item: DataStore): ReactElement => {
                const name: string = getStoreProviderName(item.provider);

                return (
                  <span className="text-sm text-gray-900">
                    {name ? translator.translateText(name) : <EmptyValue />}
                  </span>
                );
              },
            },
            {
              field: { region: true },
              title: "Region",
              fieldType: FieldType.Text,
            },
            {
              field: { cloudAccountNumber: true },
              title: "Account",
              fieldType: FieldType.Text,
            },
            {
              field: { environment: true },
              title: "Environment",
              fieldType: FieldType.Element,
              getElement: (item: DataStore): ReactElement => {
                return (
                  <span className="text-sm text-gray-900">
                    {getDataStoreEnvironmentTitle(
                      translator,
                      item.environment,
                    ) || <EmptyValue />}
                  </span>
                );
              },
            },
            {
              field: { discoveredFrom: true },
              title: "Found From",
              fieldType: FieldType.Element,
              getElement: (item: DataStore): ReactElement => {
                return (
                  <span className="text-sm text-gray-900">
                    {item.discoveredFrom ? (
                      translator.translateText(item.discoveredFrom) ||
                      item.discoveredFrom
                    ) : (
                      <EmptyValue />
                    )}
                  </span>
                );
              },
            },
            {
              field: { providerResourceId: true },
              title: "ID in Its Cloud",
              fieldType: FieldType.Text,
              opts: { isCopyable: true },
            },
            {
              field: { contentScanStatus: true },
              title: "Last Content Scan",
              fieldType: FieldType.Element,
              getElement: (item: DataStore): ReactElement => {
                return (
                  <span className="text-sm text-gray-900">
                    {item.contentScanStatus ? (
                      translator.translateText(item.contentScanStatus) ||
                      item.contentScanStatus
                    ) : (
                      <EmptyValue />
                    )}
                  </span>
                );
              },
            },
            {
              field: { configurationReadAt: true },
              title: "Configuration Read",
              fieldType: FieldType.DateTime,
            },
            {
              field: { contentScannedAt: true },
              title: "Content Scanned",
              fieldType: FieldType.DateTime,
            },
            {
              field: { nextContentScanAt: true },
              title: "Next Content Scan",
              fieldType: FieldType.Element,
              /*
               * A time only when something will scan it then: the probe's
               * claim moves a store it may not scan a quarter of an hour on,
               * again and again (StoreNextContentScan).
               */
              getElement: (): ReactElement => {
                return (
                  <StoreNextContentScan
                    facts={scanFacts}
                    probeName={scanProbe?.name}
                  />
                );
              },
            },
            {
              field: { lastActivityAt: true },
              title: "Last Activity",
              fieldType: FieldType.DateTime,
            },
            {
              field: { firstSeenAt: true },
              title: "First Found",
              fieldType: FieldType.DateTime,
            },
            {
              field: { lastSeenAt: true },
              title: "Last Found",
              fieldType: FieldType.DateTime,
            },
            {
              // The store's line: its ID, who added it and who last changed it.
              field: { _id: true },
              title: "ID",
              fieldType: FieldType.ObjectID,
            },
          ],
        }}
      />
    </div>
  );
};

/*
 * A store OneUptime declares (#10398) is no store a scan found: it has no
 * sensitivity found, exposure, checks, issues or scans, so its Overview is
 * what OneUptime declares of it (DeclaredStoreOverview).
 */
const DataStoreOverview: FunctionComponent<PageComponentProps> = (
  props: PageComponentProps,
): ReactElement => {
  const { dataStoreId, dataStore } = useDataStoreViewContext();

  if (dataStore?.kind && isDeclaredDataStoreKind(dataStore.kind)) {
    return (
      <DeclaredStoreOverview dataStoreId={dataStoreId} kind={dataStore.kind} />
    );
  }

  return <ScannedDataStoreOverview {...props} />;
};

export default DataStoreOverview;
