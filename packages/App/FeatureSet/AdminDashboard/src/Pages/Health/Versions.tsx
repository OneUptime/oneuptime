import PageMap from "../../Utils/PageMap";
import RouteMap from "../../Utils/RouteMap";
import HealthPage from "./HealthPage";
import { formatHealthDateTime } from "./HealthTime";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import IconProp from "Common/Types/Icon/IconProp";
import ComponentVersionsUtil, {
  ComponentDatastoreVersion,
  ComponentProbeReplicaVersion,
  ComponentProbeVersion,
  ComponentProcessVersion,
  ComponentRelease,
  ComponentRunnerVersion,
  InstallationVersions,
} from "Common/Types/InstallationHealth/ComponentVersions";
import ProcessHealthUtil from "Common/Types/InstallationHealth/ProcessHealth";
import { JSONObject } from "Common/Types/JSON";
import { translationKey } from "Common/Types/Translator";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import Pill, { PillSize } from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import DetailListSkeleton from "Common/UI/Components/Skeleton/DetailListSkeleton";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";

/*
 * ONEUPTIME HEALTH > VERSIONS (#12772).
 *
 * Every part of OneUptime and the release it runs, in one place: this
 * server, every server process (from what each writes to Valkey), every
 * global probe and its replicas, every global Runner, and each datastore
 * with its version. A part of OneUptime on a release other than this
 * server's is marked, with how to update it for this install - the probe
 * on an old image, the Runner, the pod of the last ReplicaSet that did not
 * follow an upgrade. Read from GET /admin/health/versions, on every
 * edition. What could not be read says so, never that there is none.
 */

export const VERSIONS_API_ROUTE: string = "/admin/health/versions";

export const VERSIONS_COPY: {
  title: string;
  description: string;
  server: string;
  release: string;
  build: string;
  edition: string;
  processes: string;
  processesNone: string;
  processesNotRead: string;
  globalProbes: string;
  globalProbesNone: string;
  globalRunners: string;
  globalRunnersNone: string;
  notRead: string;
  datastores: string;
  didNotAnswer: string;
  noRelease: string;
  disconnected: string;
  loadFailed: string;
  recheck: string;
  checkedAt: string;
} = {
  title: translationKey("Versions"),
  description: translationKey(
    "Every part of OneUptime and the release it runs. A part on another release than this server is marked, with how to update it.",
  ),
  server: translationKey("This server"),
  release: translationKey("Release"),
  build: translationKey("Build"),
  edition: translationKey("Edition"),
  processes: translationKey("Server processes"),
  processesNone: translationKey(
    "No process has reported yet. Each reports within 10 seconds of starting.",
  ),
  processesNotRead: translationKey(
    "Valkey could not be read, so the server's processes cannot be listed: each process reports to it.",
  ),
  globalProbes: translationKey("Global probes"),
  globalProbesNone: translationKey("No global probe yet."),
  globalRunners: translationKey("Global Runners"),
  globalRunnersNone: translationKey("No global Runner yet."),
  notRead: translationKey(
    "PostgreSQL could not be read, so these cannot be listed.",
  ),
  datastores: translationKey("Datastores"),
  didNotAnswer: translationKey("Did not answer"),
  noRelease: translationKey("No release reported"),
  disconnected: translationKey("Disconnected"),
  loadFailed: translationKey("The versions could not be read."),
  recheck: translationKey("Re-check"),
  checkedAt: translationKey("Checked {{time}}"),
};

// How a part's release stands against this server's, as its chip says it.
export const RELEASE_WORDS: Readonly<
  Record<ComponentRelease.Older | ComponentRelease.Newer, string>
> = {
  [ComponentRelease.Older]: translationKey("Older release"),
  [ComponentRelease.Newer]: translationKey("Newer release"),
};

export type VersionsState =
  | { kind: "loading" }
  | { kind: "answer"; versions: InstallationVersions }
  | { kind: "failed"; message: string };

export const readVersions: () => Promise<VersionsState> =
  async (): Promise<VersionsState> => {
    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.get<JSONObject>({
          url: URL.fromString(APP_API_URL.toString()).addRoute(
            VERSIONS_API_ROUTE,
          ),
        });

      if (response instanceof HTTPErrorResponse) {
        return { kind: "failed", message: API.getFriendlyMessage(response) };
      }

      const versions: InstallationVersions | null =
        ComponentVersionsUtil.readVersions(response.data);

      return versions
        ? { kind: "answer", versions: versions }
        : { kind: "failed", message: VERSIONS_COPY.loadFailed };
    } catch (err) {
      return { kind: "failed", message: API.getFriendlyMessage(err) };
    }
  };

// A name as it is typed: a pod's, a container's, a replica's.
const Name: FunctionComponent<{ text: string; testId: string }> = (props: {
  text: string;
  testId: string;
}): ReactElement => {
  return (
    <code
      className="rounded bg-gray-100 px-1 py-0.5 font-mono text-xs text-gray-800"
      data-testid={props.testId}
    >
      {props.text}
    </code>
  );
};

/*
 * One part's release, marked when it is not this server's, with how to
 * update it under the line.
 */
export const ReleaseLine: FunctionComponent<{
  serverVersion: string;
  version: string | null;
  fix: string;
  testId: string;
}> = (props: {
  serverVersion: string;
  version: string | null;
  fix: string;
  testId: string;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const release: ComponentRelease = ComponentVersionsUtil.getRelease(
    props.serverVersion,
    props.version,
  );
  const isMarked: boolean =
    release === ComponentRelease.Older || release === ComponentRelease.Newer;

  return (
    <div
      className="space-y-1"
      data-testid={props.testId}
      data-release={release}
    >
      <div className="flex flex-wrap items-center gap-2">
        <span className="text-gray-900" data-testid="version-text">
          {props.version ||
            translator.translateTemplate(VERSIONS_COPY.noRelease)}
        </span>
        {isMarked ? (
          /*
           * The mark's English name, which the pill looks up in the
           * reader's language (#8067).
           */
          <Pill
            text={
              RELEASE_WORDS[
                release as ComponentRelease.Older | ComponentRelease.Newer
              ]
            }
            tone={PillTone.Warning}
            size={PillSize.Small}
            isDotHidden={true}
            dataTestId="version-mark"
          />
        ) : (
          <></>
        )}
      </div>
      {isMarked ? (
        <p className="text-xs text-gray-700" data-testid="version-fix">
          {translator.translateTemplate(props.fix, {
            serverRelease:
              ComponentVersionsUtil.getServerRelease(props.serverVersion) ||
              props.serverVersion,
          })}
        </p>
      ) : (
        <></>
      )}
    </div>
  );
};

// A list of parts, or what to say when there is none or it could not be read.
const Section: FunctionComponent<{
  title: string;
  testId: string;
  isRead: boolean;
  notRead: string;
  none: string;
  children: Array<ReactElement>;
}> = (props: {
  title: string;
  testId: string;
  isRead: boolean;
  notRead: string;
  none: string;
  children: Array<ReactElement>;
}): ReactElement => {
  const translator: Translator = useTranslator();

  return (
    <section className="space-y-2" data-testid={props.testId}>
      <h3 className="text-sm font-semibold text-gray-900">
        {translator.translateTemplate(props.title)}
      </h3>
      {!props.isRead ? (
        <p
          className="text-sm text-gray-600"
          data-testid={`${props.testId}-not-read`}
        >
          {translator.translateTemplate(props.notRead)}
        </p>
      ) : props.children.length === 0 ? (
        <p
          className="text-sm text-gray-600"
          data-testid={`${props.testId}-none`}
        >
          {translator.translateTemplate(props.none)}
        </p>
      ) : (
        <ul className="divide-y divide-gray-100 rounded-md border border-gray-200">
          {props.children}
        </ul>
      )}
    </section>
  );
};

export const VersionsList: FunctionComponent<{
  versions: InstallationVersions;
}> = (props: { versions: InstallationVersions }): ReactElement => {
  const translator: Translator = useTranslator();
  const versions: InstallationVersions = props.versions;
  const serverVersion: string = versions.server.version;
  const processFix: string = ProcessHealthUtil.getMixedVersionsFix(
    versions.installKind,
  );
  const probeFix: string = ComponentVersionsUtil.getGlobalProbeReleaseFix(
    versions.installKind,
  );
  // The standalone quickstart updates its global-runner with its own steps (#13059).
  const runnerFix: string = ComponentVersionsUtil.getGlobalRunnerReleaseFix(
    versions.installKind,
  );

  return (
    <div className="space-y-6">
      <section className="space-y-2" data-testid="versions-server">
        <h3 className="text-sm font-semibold text-gray-900">
          {translator.translateTemplate(VERSIONS_COPY.server)}
        </h3>
        <dl className="grid grid-cols-1 gap-x-6 gap-y-1 text-sm sm:grid-cols-3">
          <div data-testid="versions-server-release">
            <dt className="text-gray-500">
              {translator.translateTemplate(VERSIONS_COPY.release)}
            </dt>
            <dd className="text-gray-900">{serverVersion}</dd>
          </div>
          {versions.server.build ? (
            <div data-testid="versions-server-build">
              <dt className="text-gray-500">
                {translator.translateTemplate(VERSIONS_COPY.build)}
              </dt>
              <dd className="break-all font-mono text-xs text-gray-900">
                {versions.server.build}
              </dd>
            </div>
          ) : (
            <></>
          )}
          {versions.server.edition ? (
            <div data-testid="versions-server-edition">
              <dt className="text-gray-500">
                {translator.translateTemplate(VERSIONS_COPY.edition)}
              </dt>
              <dd className="text-gray-900">{versions.server.edition}</dd>
            </div>
          ) : (
            <></>
          )}
        </dl>
      </section>
      <Section
        title={VERSIONS_COPY.processes}
        testId="versions-processes"
        isRead={versions.processes !== null}
        notRead={VERSIONS_COPY.processesNotRead}
        none={VERSIONS_COPY.processesNone}
      >
        {(versions.processes || []).map(
          (process: ComponentProcessVersion): ReactElement => {
            return (
              <li
                key={`${process.hostname}|${process.role}`}
                className="space-y-1 break-words px-4 py-3 text-sm"
                data-testid={`version-process-${process.role}-${process.hostname}`}
              >
                <div className="flex flex-wrap items-center gap-2">
                  <span className="font-semibold text-gray-900">
                    {ProcessHealthUtil.getRoleName(process.role)}
                  </span>
                  <Name text={process.hostname} testId="version-host" />
                </div>
                <ReleaseLine
                  serverVersion={serverVersion}
                  version={process.version}
                  fix={processFix}
                  testId="version-release"
                />
              </li>
            );
          },
        )}
      </Section>
      <Section
        title={VERSIONS_COPY.globalProbes}
        testId="versions-probes"
        isRead={versions.globalProbes !== null}
        notRead={VERSIONS_COPY.notRead}
        none={VERSIONS_COPY.globalProbesNone}
      >
        {(versions.globalProbes || []).map(
          (probe: ComponentProbeVersion): ReactElement => {
            return (
              <li
                key={probe.id}
                className="space-y-1 break-words px-4 py-3 text-sm"
                data-testid={`version-probe-${probe.id}`}
              >
                <div className="flex flex-wrap items-center gap-2">
                  <span className="font-semibold text-gray-900">
                    {probe.name}
                  </span>
                  {!probe.isConnected ? (
                    <Pill
                      text={VERSIONS_COPY.disconnected}
                      tone={PillTone.Neutral}
                      size={PillSize.Small}
                      isDotHidden={true}
                      dataTestId="version-disconnected"
                    />
                  ) : (
                    <></>
                  )}
                </div>
                <ReleaseLine
                  serverVersion={serverVersion}
                  version={probe.version}
                  fix={probeFix}
                  testId="version-release"
                />
                {probe.replicas.length > 1 ? (
                  <ul className="space-y-1 pl-4" data-testid="version-replicas">
                    {probe.replicas.map(
                      (replica: ComponentProbeReplicaVersion): ReactElement => {
                        return (
                          <li
                            key={replica.hostname}
                            className="flex flex-wrap items-start gap-2"
                            data-testid={`version-replica-${replica.hostname}`}
                          >
                            <Name
                              text={replica.hostname}
                              testId="version-host"
                            />
                            <ReleaseLine
                              serverVersion={serverVersion}
                              version={replica.version}
                              fix={probeFix}
                              testId="version-release"
                            />
                          </li>
                        );
                      },
                    )}
                  </ul>
                ) : (
                  <></>
                )}
              </li>
            );
          },
        )}
      </Section>
      <Section
        title={VERSIONS_COPY.globalRunners}
        testId="versions-runners"
        isRead={versions.globalRunners !== null}
        notRead={VERSIONS_COPY.notRead}
        none={VERSIONS_COPY.globalRunnersNone}
      >
        {(versions.globalRunners || []).map(
          (runner: ComponentRunnerVersion): ReactElement => {
            return (
              <li
                key={runner.id}
                className="space-y-1 break-words px-4 py-3 text-sm"
                data-testid={`version-runner-${runner.id}`}
              >
                <div className="flex flex-wrap items-center gap-2">
                  <span className="font-semibold text-gray-900">
                    {runner.name}
                  </span>
                  {!runner.isConnected ? (
                    <Pill
                      text={VERSIONS_COPY.disconnected}
                      tone={PillTone.Neutral}
                      size={PillSize.Small}
                      isDotHidden={true}
                      dataTestId="version-disconnected"
                    />
                  ) : (
                    <></>
                  )}
                </div>
                <ReleaseLine
                  serverVersion={serverVersion}
                  version={runner.version}
                  fix={runnerFix}
                  testId="version-release"
                />
              </li>
            );
          },
        )}
      </Section>
      <Section
        title={VERSIONS_COPY.datastores}
        testId="versions-datastores"
        isRead={true}
        notRead={VERSIONS_COPY.didNotAnswer}
        none={VERSIONS_COPY.didNotAnswer}
      >
        {versions.datastores.map(
          (datastore: ComponentDatastoreVersion): ReactElement => {
            return (
              <li
                key={datastore.name}
                className="flex flex-wrap items-center gap-2 px-4 py-3 text-sm"
                data-testid={`version-datastore-${datastore.name}`}
              >
                <span className="font-semibold text-gray-900">
                  {datastore.name}
                </span>
                <span className="text-gray-900" data-testid="version-text">
                  {datastore.version ||
                    translator.translateTemplate(VERSIONS_COPY.didNotAnswer)}
                </span>
              </li>
            );
          },
        )}
      </Section>
      <p className="text-xs text-gray-500" data-testid="versions-checked-at">
        {translator.translateTemplate(VERSIONS_COPY.checkedAt, {
          time: formatHealthDateTime(versions.checkedAt),
        })}
      </p>
    </div>
  );
};

export const VersionsCard: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const [state, setState] = useState<VersionsState>({ kind: "loading" });
  const [isRechecking, setIsRechecking] = useState<boolean>(false);
  // Bumped by Re-check or Try again: the card reads the versions again in place.
  const [attempt, setAttempt] = useState<number>(0);

  useEffect(() => {
    let isCurrent: boolean = true;

    readVersions()
      .then((next: VersionsState): void => {
        if (isCurrent) {
          setState(next);
          setIsRechecking(false);
        }
      })
      .catch((err: unknown): void => {
        if (isCurrent) {
          setState({ kind: "failed", message: API.getFriendlyMessage(err) });
          setIsRechecking(false);
        }
      });

    return (): void => {
      isCurrent = false;
    };
  }, [attempt]);

  const handleRecheck: () => void = (): void => {
    setIsRechecking(true);
    setAttempt((count: number): number => {
      return count + 1;
    });
  };

  return (
    <Card
      title={VERSIONS_COPY.title}
      description={VERSIONS_COPY.description}
      buttons={[
        {
          title: VERSIONS_COPY.recheck,
          icon: IconProp.Refresh,
          buttonStyle: ButtonStyleType.OUTLINE,
          isLoading: isRechecking,
          disabled: state.kind === "loading" || isRechecking,
          onClick: handleRecheck,
        },
      ]}
    >
      <div data-testid="versions">
        {state.kind === "loading" ? (
          <div data-testid="versions-skeleton">
            <DetailListSkeleton fields={4} columns={1} />
          </div>
        ) : state.kind === "failed" ? (
          <ErrorMessage
            message={state.message}
            whatFailed={translator.translateTemplate(VERSIONS_COPY.loadFailed)}
            onRefreshClick={handleRecheck}
          />
        ) : (
          <VersionsList versions={state.versions} />
        )}
      </div>
    </Card>
  );
};

const HealthVersions: FunctionComponent = (): ReactElement => {
  return (
    <HealthPage
      title="Versions"
      currentRoute={RouteMap[PageMap.HEALTH_VERSIONS] as Route}
    >
      <VersionsCard />
    </HealthPage>
  );
};

export default HealthVersions;
