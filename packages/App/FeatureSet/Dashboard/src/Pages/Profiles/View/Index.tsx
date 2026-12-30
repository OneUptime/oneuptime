import PageComponentProps from "../../PageComponentProps";
import { getValueOrQuietDash } from "Common/UI/Components/Table/TableEmptyValue";
import Navigation from "Common/UI/Utils/Navigation";
import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useMemo,
  useState,
} from "react";
import Tabs from "Common/UI/Components/Tabs/Tabs";
import { Tab } from "Common/UI/Components/Tabs/Tab";
import ProfileFlamegraph from "../../../Components/Profiles/ProfileFlamegraph";
import ProfileFunctionList from "../../../Components/Profiles/ProfileFunctionList";
import ProfileTypeSelector from "../../../Components/Profiles/ProfileTypeSelector";
import DiffFlamegraphWithPresets from "../../../Components/Profiles/DiffFlamegraphWithPresets";
import FunctionFocusPanel from "../../../Components/Profiles/FunctionFocusPanel";
import ProfileUtil from "../../../Utils/ProfileUtil";
import { useNameRecordInLayout } from "../../../Utils/RecordNamedByItsPage";
import { nameTraceOrProfile } from "../../../Utils/TelemetryRecordName";
import AnalyticsModelAPI from "Common/UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI";
import Profile from "Common/Models/AnalyticsModels/Profile";
import ProjectUtil from "Common/UI/Utils/Project";
import OneUptimeDate from "Common/Types/Date";
import ObjectID from "Common/Types/ObjectID";
import ServiceType from "Common/Types/Telemetry/ServiceType";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import Link from "Common/UI/Components/Link/Link";
import Icon from "Common/UI/Components/Icon/Icon";
import IconProp from "Common/Types/Icon/IconProp";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import PageMap from "../../../Utils/PageMap";
import Route from "Common/Types/API/Route";
import { getInventoryItemRoute } from "../../../Utils/InventoryItemRoute";
import { APP_API_URL } from "Common/UI/Config";
import URL from "Common/Types/API/URL";
import { handleAuthenticatedLinkClick } from "Common/UI/Utils/OpenAuthenticatedUrl";
import { TelemetryEntityNameMap } from "Common/UI/Utils/Telemetry/TelemetryEntityNames";
import useTelemetryEntityNames from "Common/UI/Utils/Telemetry/UseTelemetryEntityNames";
import {
  ProfileEntityDisplay,
  getProfileEntityDisplay,
  isKnownProfileEntityType,
} from "../../../Utils/ProfilesEntityDisplay";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import { getReaderNumberLocale } from "Common/Types/DateLanguage";
import EmptyValue, {
  EMPTY_VALUE_MARK,
} from "Common/UI/Components/Detail/EmptyValue";

const ProfileViewPage: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const profileId: string = Navigation.getLastParamAsString(0);
  const [selectedProfileType, setSelectedProfileType] = useState<
    string | undefined
  >(undefined);
  const [profile, setProfile] = useState<Profile | null>(null);

  /*
   * The frame the user asked to focus on (callers & callees view).
   * Identified by function + file only — line numbers shift on every
   * deploy, so they are deliberately not part of the identity.
   */
  const [focusedFunction, setFocusedFunction] = useState<{
    functionName: string;
    fileName: string;
  } | null>(null);

  const handleFocusFunction: (frame: {
    functionName: string;
    fileName: string;
  }) => void = useCallback(
    (frame: { functionName: string; fileName: string }): void => {
      setFocusedFunction(frame);
    },
    [],
  );

  const handleCloseFocus: () => void = useCallback((): void => {
    setFocusedFunction(null);
  }, []);

  /*
   * Load the profile's metadata so we can show the right unit, the
   * captured-at timestamp, and — if present — the linked trace.
   */
  useEffect(() => {
    let cancelled: boolean = false;
    void (async (): Promise<void> => {
      try {
        const result: { data: Array<Profile> } =
          await AnalyticsModelAPI.getList({
            modelType: Profile,
            query: {
              projectId: ProjectUtil.getCurrentProjectId()!,
              profileId,
            },
            select: {
              profileId: true,
              profileType: true,
              primaryEntityId: true,
              primaryEntityType: true,
              startTime: true,
              endTime: true,
              durationNano: true,
              sampleCount: true,
              traceId: true,
              spanId: true,
              unit: true,
            },
            sort: {
              startTime: SortOrder.Descending,
            },
            limit: 1,
            skip: 0,
          });
        if (!cancelled && result.data.length > 0) {
          setProfile(result.data[0]!);
          if (!selectedProfileType && result.data[0]!.profileType) {
            setSelectedProfileType(result.data[0]!.profileType);
          }
        }
      } catch {
        // Metadata is best-effort; the flame graph itself still loads.
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [profileId]);

  const resolvedType: string | undefined =
    selectedProfileType || profile?.profileType || undefined;

  /*
   * The pill may hold a category (e.g. "cpu") rather than a raw type —
   * derive the unit from the first raw type it expands to, since the
   * category string itself has no unit mapping.
   */
  const queryTypesForUnit: Array<string> | undefined =
    ProfileUtil.getQueryProfileTypes(resolvedType);
  const typeDerivedUnit: string =
    queryTypesForUnit && queryTypesForUnit.length > 0
      ? ProfileUtil.getProfileTypeUnit(queryTypesForUnit[0]!)
      : "nanoseconds";

  /*
   * The profile's stored unit describes its primary type — when the
   * user picks a different type with the pill, that stored unit no
   * longer applies and the selection's unit wins.
   */
  const resolvedUnit: string =
    selectedProfileType && selectedProfileType !== profile?.profileType
      ? typeDerivedUnit
      : profile?.unit || typeDerivedUnit;

  /*
   * Memoized so re-renders don't hand DiffFlamegraph fresh object
   * identities — its load effect depends on these props and would
   * refetch on every render otherwise.
   */
  const profileStartTimeValue: string | undefined = profile?.startTime
    ? (profile.startTime as unknown as string).toString()
    : undefined;
  const profileStartTime: Date | undefined = useMemo(() => {
    return profileStartTimeValue ? new Date(profileStartTimeValue) : undefined;
  }, [profileStartTimeValue]);

  /*
   * Scope the baseline diff to the resource this profile came from and
   * anchor it at the capture time — comparing the whole project over
   * an arbitrary recent window says nothing about this profile.
   */
  const primaryEntityIdValue: string | undefined =
    profile?.primaryEntityId?.toString();
  const diffServiceIds: Array<ObjectID> | undefined = useMemo(() => {
    return primaryEntityIdValue
      ? [new ObjectID(primaryEntityIdValue)]
      : undefined;
  }, [primaryEntityIdValue]);

  const tabs: Array<Tab> = [
    {
      name: "Flame graph",
      children: (
        <div className="mt-4">
          <ExplainerCard
            title="Flame graph"
            description={
              resolvedType
                ? ProfileUtil.getProfileTypeDescription(resolvedType)
                : "Each rectangle is a function. Width = how much of the recording it accounts for. Stacked vertically = the call stack — the function on top called the one beneath it."
            }
          />
          <ProfileFlamegraph
            profileId={profileId}
            profileType={selectedProfileType}
            unit={resolvedUnit}
            onFocusFunction={handleFocusFunction}
          />
        </div>
      ),
    },
    {
      name: "Top functions",
      children: (
        <div className="mt-4">
          <ProfileFunctionList
            profileId={profileId}
            profileType={selectedProfileType}
            unit={resolvedUnit}
            onFocusFunction={handleFocusFunction}
          />
        </div>
      ),
    },
    {
      name: "Diff vs. baseline",
      children: (
        <div className="mt-4">
          <DiffFlamegraphWithPresets
            profileType={selectedProfileType}
            windowMinutes={60}
            serviceIds={diffServiceIds}
            anchorTime={profileStartTime}
          />
        </div>
      ),
    },
  ];

  const handleTabChange: (tab: Tab) => void = (_tab: Tab): void => {
    // children drive rendering
  };

  return (
    <div>
      {profile && (
        <ProfileSummaryCard profile={profile} profileId={profileId} />
      )}

      <div className="mb-4 flex items-center justify-between gap-3 flex-wrap">
        <ProfileTypeSelector
          selectedProfileType={selectedProfileType}
          onChange={setSelectedProfileType}
        />
      </div>

      <Tabs label="Profile" tabs={tabs} onTabChange={handleTabChange} />

      {focusedFunction && (
        /*
         * Scoped by profileId (times omitted) so the callers/callees
         * describe this capture specifically — a time-window scope
         * would mix in samples from other profiles of the same
         * service and misattribute weight.
         */
        <FunctionFocusPanel
          functionName={focusedFunction.functionName}
          fileName={focusedFunction.fileName}
          unit={resolvedUnit}
          profileId={profileId}
          profileType={selectedProfileType}
          onClose={handleCloseFocus}
        />
      )}
    </div>
  );
};

interface ExplainerCardProps {
  title: string;
  description: string;
}

const ExplainerCard: FunctionComponent<ExplainerCardProps> = (
  props: ExplainerCardProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  return (
    <div className="mb-4 rounded-lg border border-gray-200 bg-gray-50/50 p-3">
      <div className="flex items-start gap-2">
        <Icon
          icon={IconProp.InformationCircle}
          className="h-4 w-4 mt-0.5 text-gray-400 flex-shrink-0"
        />
        <div className="text-xs text-gray-600 leading-relaxed">
          <span className="font-medium text-gray-800">
            {translator.translateText(props.title)}.{" "}
          </span>
          {translator.translateText(props.description)}
        </div>
      </div>
    </div>
  );
};

interface ProfileSummaryCardProps {
  profile: Profile;
  profileId: string;
}

/*
 * Summary strip shown above the tabs: source resource, type, captured
 * at, duration, samples, a pprof export, and (when present) a link to
 * the linked trace.
 */
const ProfileSummaryCard: FunctionComponent<ProfileSummaryCardProps> = (
  props: ProfileSummaryCardProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const p: Profile = props.profile;
  const type: string = p.profileType || "";
  const displayName: string | undefined = translator.translateText(
    ProfileUtil.getProfileTypeDisplayName(type),
  );
  const badge: string = ProfileUtil.getProfileTypeBadgeColor(type);
  const durationLabel: string = p.durationNano
    ? ProfileUtil.formatProfileValue(Number(p.durationNano), "nanoseconds")
    : EMPTY_VALUE_MARK;

  const traceId: string | undefined = p.traceId?.toString();

  /*
   * primaryEntityId alone is ambiguous — the same column holds service,
   * host, container, cluster and RUM application ids, disambiguated by
   * primaryEntityType. The type goes in as a hint so the name comes back in
   * one targeted lookup; until it does, the card shows the type label over
   * the raw id rather than nothing.
   */
  const entityId: string = p.primaryEntityId?.toString() || "";
  const entityType: ServiceType | undefined = p.primaryEntityType;

  const entityIds: Array<string> = useMemo(() => {
    return entityId ? [entityId] : [];
  }, [entityId]);

  const entityTypeHints: Record<string, ServiceType> = useMemo(() => {
    return entityId && isKnownProfileEntityType(entityType)
      ? { [entityId]: entityType }
      : {};
  }, [entityId, entityType]);

  const entityNames: TelemetryEntityNameMap = useTelemetryEntityNames(
    entityIds,
    { typeHints: entityTypeHints },
  );

  const source: ProfileEntityDisplay = getProfileEntityDisplay({
    entityId,
    entityType,
    nameMap: entityNames,
  });

  const resolvedEntityType: ServiceType | undefined =
    entityNames[entityId]?.entityType ||
    (isKnownProfileEntityType(entityType) ? entityType : undefined);
  const entityRoute: Route | undefined = source.isResolved
    ? getInventoryItemRoute({
        entityId,
        entityType: resolvedEntityType,
      })
    : undefined;

  /*
   * The trail, the browser's tab and the top bar say which profile this is,
   * by what this card says of it: its type, its source when that has a name,
   * and when it was captured.
   */
  useNameRecordInLayout({
    recordId: p.profileId?.toString(),
    recordName: nameTraceOrProfile({
      what: type ? displayName : null,
      source:
        source.isResolved && resolvedEntityType !== ServiceType.Unknown
          ? source.primary
          : null,
      startedAt: p.startTime
        ? new Date(p.startTime as unknown as string)
        : null,
    }),
  });

  /*
   * Anchor download (same idiom as attachment downloads): auth rides on
   * the session cookie, and the tenant comes from the query param because
   * an <a> tag cannot send custom headers. The cookie lapses with the
   * 15-minute access token, so a click refreshes the session before the
   * new tab loads (see handleAuthenticatedLinkClick).
   */
  const pprofDownloadUrl: string = URL.fromURL(APP_API_URL)
    .addRoute(`/telemetry/profiles/${props.profileId}/pprof`)
    .addQueryParam(
      "tenantid",
      ProjectUtil.getCurrentProjectId()?.toString() || "",
    )
    .toString();

  return (
    <div className="mb-4 rounded-xl border border-gray-200 bg-white p-4">
      <div className="flex flex-wrap items-center gap-x-6 gap-y-2">
        {entityId && (
          <div>
            <div className="text-xs uppercase tracking-wider text-gray-500">
              {/* Its kind, a key: in the reader's words. */}
              {translator.translateText(source.typeLabel)}
            </div>
            <div
              className={`text-sm font-medium text-gray-900 mt-0.5 truncate max-w-[16rem] ${
                source.isResolved ? "" : "font-mono"
              }`}
              title={entityId}
            >
              {source.isResolved ? (
                entityRoute ? (
                  <Link
                    to={entityRoute}
                    className="text-indigo-600 hover:text-indigo-800 hover:underline"
                    dataTestId="profile-entity-link"
                  >
                    {source.primary}
                  </Link>
                ) : (
                  source.primary
                )
              ) : (
                entityId
              )}
            </div>
          </div>
        )}

        <div>
          <div className="text-xs uppercase tracking-wider text-gray-500">
            {translator.translateText("Type")}
          </div>
          <span
            className={`inline-flex items-center mt-0.5 px-2 py-0.5 rounded-full text-xs font-medium ${badge}`}
          >
            {displayName}
          </span>
        </div>

        <div>
          <div className="text-xs uppercase tracking-wider text-gray-500">
            {translator.translateText("Duration")}
          </div>
          <div className="text-sm font-medium text-gray-900 mt-0.5">
            {getValueOrQuietDash(durationLabel)}
          </div>
        </div>

        <div>
          <div className="text-xs uppercase tracking-wider text-gray-500">
            {translator.translateText("Samples")}
          </div>
          <div className="text-sm font-medium text-gray-900 mt-0.5">
            {(p.sampleCount ? Number(p.sampleCount) : 0).toLocaleString(
              getReaderNumberLocale(),
            )}
          </div>
        </div>

        <div>
          <div className="text-xs uppercase tracking-wider text-gray-500">
            {translator.translateText("Captured")}
          </div>
          <div className="text-sm font-medium text-gray-900 mt-0.5">
            {p.startTime ? (
              OneUptimeDate.getDateAsLocalFormattedString(
                new Date(p.startTime as unknown as string),
              )
            ) : (
              <EmptyValue />
            )}
          </div>
        </div>

        <div className="ml-auto flex items-center gap-2">
          <a
            href={pprofDownloadUrl}
            target="_blank"
            rel="noopener noreferrer"
            onClick={(event: React.MouseEvent<HTMLAnchorElement>): void => {
              handleAuthenticatedLinkClick(event, pprofDownloadUrl);
            }}
            className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-md text-sm font-medium text-gray-700 bg-white hover:bg-gray-50 ring-1 ring-gray-300 transition-colors"
          >
            <Icon icon={IconProp.Download} className="h-3.5 w-3.5" />
            {translator.translateText("Download pprof")}
          </a>

          {traceId && (
            <Link
              to={RouteUtil.populateRouteParams(RouteMap[PageMap.TRACE_VIEW]!, {
                modelId: traceId,
              })}
              className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-md text-sm font-medium text-indigo-700 bg-indigo-50 hover:bg-indigo-100 ring-1 ring-indigo-200 transition-colors"
            >
              <Icon icon={IconProp.Link} className="h-3.5 w-3.5" />
              {translator.translateText("Open linked trace")}
            </Link>
          )}
        </div>
      </div>
    </div>
  );
};

export default ProfileViewPage;
