import MonitorProbe from "Common/Models/DatabaseModels/MonitorProbe";
import MonitorSecret from "Common/Models/DatabaseModels/MonitorSecret";
import Probe from "Common/Models/DatabaseModels/Probe";
import URL from "Common/Types/API/URL";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import IconProp from "Common/Types/Icon/IconProp";
import MonitorSecretType from "Common/Types/Monitor/MonitorSecretType";
import MonitorSteps from "Common/Types/Monitor/MonitorSteps";
import MonitorType from "Common/Types/Monitor/MonitorType";
import ObjectID from "Common/Types/ObjectID";
import { ProbeFeature } from "Common/Types/Probe/ProbeReportedVersion";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import Icon from "Common/UI/Components/Icon/Icon";
import Link from "Common/UI/Components/Link/Link";
import { APP_API_URL, DOCS_URL } from "Common/UI/Config";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import PermissionGate from "Common/UI/Utils/PermissionGate";
import ProjectUtil from "Common/UI/Utils/Project";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import {
  PROBES_TOO_OLD_COPY,
  PROBES_TOO_OLD_FOR_FEATURE_COPY,
  PROBES_TOO_OLD_WARNING_TEST_ID,
  ProbeRead,
  UPDATE_A_PROBE_DOCS_PATH,
  getFeaturesStepsMayNeed,
  getNeededFeatures,
  getProbesTooOldFor,
} from "./ProbesTooOld";

export interface ComponentProps {
  // The monitor's steps as the form holds them now.
  monitorSteps: MonitorSteps | undefined | null;
  monitorType: MonitorType | undefined;
  /*
   * The probes that check the monitor: the ones the form picked, or - for a
   * monitor that exists - read here from its probes that are switched on.
   */
  probeIds?: Array<string> | undefined;
  monitorId?: ObjectID | undefined;
  // Changed when the monitor's probes may have changed, to read them again.
  refreshToggle?: string | undefined;
}

/*
 * Says which probes are too old for what a monitor's steps need (OneUptime
 * issues #9759, #10788, #13123, #14359): a one-time code, an API step's
 * request body that is a JSON array, a single value or text, or the LDAP
 * answer that a Port step requires (ProbesTooOld). A probe (custom or
 * global) too old for one fails such a check, with a sentence saying to
 * update it. Drawn where probes are picked and where the steps
 * are written, and only when both hold: a step needs the feature, and a
 * probe that checks the monitor is too old for it - one list of probes for
 * each feature, then how to update a probe. A global probe that reports no
 * release is Unknown (never TooOld) and is not named.
 *
 * What a step needs is read as the server reads it, from the steps as the
 * form holds them: a script that asks oneuptime.getTotpCode always needs a
 * code, and a reference does when it names a one-time code secret, which a
 * reader who may not list the project's secrets cannot tell; a body needs
 * a newer probe as it is written, its {{monitorSecrets.NAME}} standing for
 * a value. A probe's release is read only by whoever may read it (Probe's
 * readers); anyone else is told nothing rather than something wrong.
 */
const ProbesTooOldWarning: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  const mayNeed: Array<ProbeFeature> = getFeaturesStepsMayNeed({
    monitorSteps: props.monitorSteps,
    monitorType: props.monitorType,
  });
  const mayNeedAny: boolean = mayNeed.length > 0;
  const mayNeedCodes: boolean = mayNeed.includes(ProbeFeature.OneTimeCodes);

  // The project's one-time code secrets' names: null until read, or unreadable.
  const [totpSecretNames, setTotpSecretNames] = useState<Array<string> | null>(
    null,
  );
  const [probes, setProbes] = useState<Array<ProbeRead> | null>(null);
  const [monitorProbeIds, setMonitorProbeIds] = useState<Array<string>>([]);

  const canReadVersions: boolean = PermissionGate.canReadColumn(
    new Probe(),
    "reportedVersion",
  );

  // The project's and global probes are read once, and only for a monitor that may need a newer one.
  useEffect(() => {
    if (!mayNeedAny || !canReadVersions || probes) {
      return;
    }

    const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

    if (!projectId) {
      return;
    }

    let isCurrent: boolean = true;

    const projectProbesRead: Promise<Array<ProbeRead>> =
      ModelAPI.getList<Probe>({
        modelType: Probe,
        query: { projectId: projectId },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        select: {
          _id: true,
          name: true,
          reportedVersion: true,
          lastAlive: true,
        },
        sort: {},
      })
        .then((list: { data: Array<Probe> }): Array<ProbeRead> => {
          return list.data.map((item: Probe): ProbeRead => {
            return {
              _id: item.id?.toString() || item._id?.toString() || "",
              name: item.name || "",
              isGlobalProbe: false,
              reportedVersion: item.reportedVersion || null,
              lastAlive: item.lastAlive || null,
            };
          });
        })
        .catch((): Array<ProbeRead> => {
          // Nothing to say without them: the check's result still says why.
          return [];
        });

    /*
     * Global probes are not project rows, so they come from their own route;
     * every row it returns is global by definition, so a global probe that
     * reports no release is read as Unknown rather than TooOld (#13123).
     */
    const globalProbesRead: Promise<Array<ProbeRead>> = ModelAPI.getList<Probe>(
      {
        modelType: Probe,
        query: {},
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        select: {
          _id: true,
          name: true,
          reportedVersion: true,
          lastAlive: true,
        },
        sort: {},
        requestOptions: {
          overrideRequestUrl: URL.fromString(APP_API_URL.toString()).addRoute(
            "/probe/global-probes",
          ),
        },
      },
    )
      .then((list: { data: Array<Probe> }): Array<ProbeRead> => {
        return list.data.map((item: Probe): ProbeRead => {
          return {
            _id: item.id?.toString() || item._id?.toString() || "",
            name: item.name || "",
            isGlobalProbe: true,
            reportedVersion: item.reportedVersion || null,
            lastAlive: item.lastAlive || null,
          };
        });
      })
      .catch((): Array<ProbeRead> => {
        return [];
      });

    Promise.all([projectProbesRead, globalProbesRead])
      .then(
        ([projectList, globalList]: [
          Array<ProbeRead>,
          Array<ProbeRead>,
        ]): void => {
          if (isCurrent) {
            setProbes([...projectList, ...globalList]);
          }
        },
      )
      .catch(() => {
        // Nothing to say without them: the check's result still says why.
      });

    return () => {
      isCurrent = false;
    };
  }, [mayNeedAny, canReadVersions]);

  // The one-time code secrets' names, once, and only when a step may need a code.
  useEffect(() => {
    if (!mayNeedCodes || !canReadVersions || totpSecretNames) {
      return;
    }

    const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

    if (
      !projectId ||
      !PermissionGate.canReadColumn(new MonitorSecret(), "name") ||
      !PermissionGate.canReadColumn(new MonitorSecret(), "secretType")
    ) {
      return;
    }

    let isCurrent: boolean = true;

    ModelAPI.getList<MonitorSecret>({
      modelType: MonitorSecret,
      query: {
        projectId: projectId,
        secretType: MonitorSecretType.TOTP,
      },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      select: {
        name: true,
      },
      sort: {},
    })
      .then((list: { data: Array<MonitorSecret> }) => {
        if (isCurrent) {
          setTotpSecretNames(
            list.data
              .map((secret: MonitorSecret): string => {
                return secret.name || "";
              })
              .filter(Boolean),
          );
        }
      })
      .catch(() => {
        // A reference alone then says nothing: only a script's ask does.
      });

    return () => {
      isCurrent = false;
    };
  }, [mayNeedCodes, canReadVersions]);

  // A monitor that exists: the probes switched on to check it.
  useEffect(() => {
    if (!mayNeedAny || !canReadVersions || !props.monitorId) {
      return;
    }

    let isCurrent: boolean = true;

    ModelAPI.getList<MonitorProbe>({
      modelType: MonitorProbe,
      query: {
        projectId: ProjectUtil.getCurrentProjectId()!,
        monitorId: props.monitorId,
        isEnabled: true,
      },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      select: {
        probeId: true,
      },
      sort: {},
    })
      .then((list: { data: Array<MonitorProbe> }) => {
        if (isCurrent) {
          setMonitorProbeIds(
            list.data
              .map((monitorProbe: MonitorProbe): string => {
                return monitorProbe.probeId?.toString() || "";
              })
              .filter(Boolean),
          );
        }
      })
      .catch(() => {
        // Nothing to say without them.
      });

    return () => {
      isCurrent = false;
    };
  }, [
    mayNeedAny,
    canReadVersions,
    props.monitorId?.toString(),
    props.refreshToggle,
  ]);

  if (!mayNeedAny || !canReadVersions || !probes) {
    return <></>;
  }

  const probeIds: Array<string> = props.monitorId
    ? monitorProbeIds
    : props.probeIds || [];

  const lists: Array<{
    feature: ProbeFeature;
    probes: Array<{ id: string; name: string }>;
  }> = getNeededFeatures({
    monitorSteps: props.monitorSteps,
    monitorType: props.monitorType,
    totpSecretNames: totpSecretNames,
  })
    .map((feature: ProbeFeature) => {
      return {
        feature: feature,
        probes: getProbesTooOldFor({
          probes: probes,
          probeIds: probeIds,
          feature: feature,
        }),
      };
    })
    .filter((list: { probes: Array<unknown> }): boolean => {
      return list.probes.length > 0;
    });

  if (lists.length === 0) {
    return <></>;
  }

  return (
    <Alert
      type={AlertType.WARNING}
      dataTestId={PROBES_TOO_OLD_WARNING_TEST_ID}
      className="mb-4"
      title={
        <div className="space-y-2">
          {lists.map(
            (list: {
              feature: ProbeFeature;
              probes: Array<{ id: string; name: string }>;
            }) => {
              return (
                <div
                  key={list.feature}
                  className="space-y-1"
                  data-testid={`${PROBES_TOO_OLD_WARNING_TEST_ID}-${list.feature}`}
                >
                  <p>
                    {translator.translateText(
                      PROBES_TOO_OLD_FOR_FEATURE_COPY[list.feature],
                    )}
                  </p>
                  <ul
                    className="list-disc space-y-0.5 ps-5 font-medium"
                    data-testid={`${PROBES_TOO_OLD_WARNING_TEST_ID}-${list.feature}-probes`}
                  >
                    {list.probes.map((probe: { id: string; name: string }) => {
                      // A probe's name is its owner's, drawn as written.
                      return (
                        <li key={probe.id} dir="auto">
                          {probe.name}
                        </li>
                      );
                    })}
                  </ul>
                </div>
              );
            },
          )}
          <p>{translator.translateText(PROBES_TOO_OLD_COPY.howToUpdate)}</p>
          <Link
            to={URL.fromString(
              `${DOCS_URL.toString()}${UPDATE_A_PROBE_DOCS_PATH}`,
            )}
            openInNewTab={true}
            className="inline-flex items-center gap-1 font-medium underline"
            dataTestId={`${PROBES_TOO_OLD_WARNING_TEST_ID}-docs`}
          >
            {translator.translateText(PROBES_TOO_OLD_COPY.updateLink)}
            <Icon icon={IconProp.ExternalLink} className="h-3.5 w-3.5" />
          </Link>
        </div>
      }
    />
  );
};

export default ProbesTooOldWarning;
