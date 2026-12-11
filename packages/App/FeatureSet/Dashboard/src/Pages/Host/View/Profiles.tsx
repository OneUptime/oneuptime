import PageComponentProps from "../../PageComponentProps";
import ObjectID from "Common/Types/ObjectID";
import Navigation from "Common/UI/Utils/Navigation";
import Host from "Common/Models/DatabaseModels/Host";
import HostCollectionMethod from "Common/Types/HostCollection/HostCollectionMethod";
import Route from "Common/Types/API/Route";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import AppLink from "../../../Components/AppLink/AppLink";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useEffect,
  useMemo,
  useState,
} from "react";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import API from "Common/UI/Utils/API/API";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import ProfileTable from "../../../Components/Profiles/ProfileTable";
import ProfilesOverview from "../../../Components/Profiles/ProfilesOverview";
import Query from "Common/Types/BaseDatabase/Query";
import Profile from "Common/Models/AnalyticsModels/Profile";
import ProjectUtil from "Common/UI/Utils/Project";
import { keyForHost } from "Common/Utils/Telemetry/EntityKey";

const HostProfiles: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();
  const modelId: ObjectID = Navigation.getLastParamAsObjectID(1);

  const [host, setHost] = useState<Host | null>(null);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");

  const fetchData: PromiseVoidFunction = async (): Promise<void> => {
    setIsLoading(true);
    setError("");
    try {
      const item: Host | null = await ModelAPI.getItem({
        modelType: Host,
        id: modelId,
        select: {
          hostIdentifier: true,
          name: true,
          collectionMethod: true,
        },
      });

      if (!item?.hostIdentifier) {
        setError("Host not found.");
        setIsLoading(false);
        return;
      }

      setHost(item);
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    }
    setIsLoading(false);
  };

  useEffect(() => {
    fetchData().catch((err: Error) => {
      setError(API.getFriendlyMessage(err));
    });
  }, []);

  const profileQuery: Query<Profile> = useMemo(() => {
    /*
     * `any` sidesteps a TS2589 deep-instantiation on Query<Profile>:
     * "entityScope" is a synthetic query key the Query generic does not
     * model — same workaround the Host/Docker logs pages use.
     */
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const q: any = {};
    /*
     * entityScope is the sole scope predicate (contract C4 — compiled by
     * StatementGenerator to hasAny(entityKeys, [...]) OR the attribute
     * equality): new rows ride the bloom-indexed `entityKeys` membership
     * column, pre-column rows (no backfill, empty array) still match via
     * the attribute fallback inside the same OR. Do not AND a separate
     * `attributes` equality on top — that collapses the OR to the
     * attribute side and turns the indexed path into dead weight. Drop
     * the attributeKey/attributeValue fallback once deploy-date + max
     * retention has passed.
     */
    if (host?.hostIdentifier) {
      q["entityScope"] = {
        entityKeys: [
          keyForHost(
            ProjectUtil.getCurrentProjectId()!.toString(),
            host.hostIdentifier,
          ),
        ],
        attributeKey: "resource.host.name",
        attributeValue: host.hostIdentifier,
      };
    }
    return q as Query<Profile>;
  }, [host?.hostIdentifier]);

  if (isLoading) {
    return <PageSkeleton shape="table" />;
  }

  if (error) {
    return <ErrorMessage message={error} />;
  }

  if (!host?.hostIdentifier) {
    return <ErrorMessage message="Host not found." />;
  }

  const isAgentless: boolean =
    host.collectionMethod === HostCollectionMethod.Probe;

  return (
    <Fragment>
      {isAgentless ? (
        <div className="mb-4">
          <Alert
            type={AlertType.INFO}
            strongTitle="This host is monitored without an agent."
            title={
              <span>
                <TranslatedSentence
                  template="Continuous eBPF profiling requires running the collector on the host. {{upgradeLink}} while keeping this host's metric history."
                  slots={{
                    upgradeLink: (
                      <AppLink
                        to={RouteUtil.populateRouteParams(
                          RouteMap[PageMap.HOST_VIEW_DOCUMENTATION] as Route,
                          { modelId },
                        )}
                        className="font-medium underline"
                      >
                        {translator.translateTemplate(
                          "Upgrade to the OpenTelemetry Collector",
                        )}
                      </AppLink>
                    ),
                  }}
                />
              </span>
            }
          />
        </div>
      ) : null}
      {/*
       * Host-level eBPF profiles (no service.name on the batch) are routed
       * to the Host row at ingest, so their primaryEntityId is this host's
       * id - what the overview reads by (OtelIngestBaseService.
       * selectPrimaryEntity). The list below also holds the profiles of
       * services running on the host, so with no host-level profile the
       * overview steps aside (isEmptyHidden) instead of saying "no profiles
       * yet" above a list that may have some - the list says it when it is
       * empty too.
       */}
      <div className="mb-6 empty:mb-0">
        <ProfilesOverview
          lockedEntityId={modelId.toString()}
          lockedEntityName={host.name || host.hostIdentifier}
          isEmptyHidden={true}
        />
      </div>
      <ProfileTable
        profileQuery={profileQuery}
        noItemsMessage="No performance profiles for this host yet."
      />
    </Fragment>
  );
};

export default HostProfiles;
