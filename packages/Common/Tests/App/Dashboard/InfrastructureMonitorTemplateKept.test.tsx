import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from "@testing-library/react";
import React, { ReactElement } from "react";
import { MemoryRouter } from "react-router-dom";
import AlertSeverity from "../../../Models/DatabaseModels/AlertSeverity";
import IncidentSeverity from "../../../Models/DatabaseModels/IncidentSeverity";
import MonitorStatus from "../../../Models/DatabaseModels/MonitorStatus";
import { CriteriaAlert } from "../../../Types/Monitor/CriteriaAlert";
import { CriteriaIncident } from "../../../Types/Monitor/CriteriaIncident";
import {
  getKubernetesAlertTemplateById,
  getKubernetesDefaultAlertTemplateId,
  KubernetesAlertTemplate,
} from "../../../Types/Monitor/KubernetesAlertTemplates";
import MonitorCriteria from "../../../Types/Monitor/MonitorCriteria";
import MonitorCriteriaInstance from "../../../Types/Monitor/MonitorCriteriaInstance";
import MonitorStep from "../../../Types/Monitor/MonitorStep";
import MonitorSteps from "../../../Types/Monitor/MonitorSteps";
import MonitorType from "../../../Types/Monitor/MonitorType";
import ObjectID from "../../../Types/ObjectID";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "../../../UI/Utils/Project";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * A NEW INFRASTRUCTURE MONITOR STARTS ON ITS TEMPLATE'S RULE, THE SECOND OF
 * A VISIT TOO.
 *
 * An infrastructure monitor's step form - Kubernetes, Docker, Host and nine
 * more - sets a new monitor's criteria from its type's default alert
 * template when it is drawn, and its template picker names that template
 * ("A new monitor starts on Cluster Stopped Reporting"). Those forms are
 * loaded the first time a step of their type is drawn (#12633), so the
 * first such monitor of a visit draws its form a commit after the rest of
 * the step, and every later one in the same commit, its code loaded.
 *
 * The criteria's incident and alert forms handed back, when they mounted,
 * the incident or alert they were drawn with, and the rule's editor
 * (TelemetryRuleEditor) rewrote the step's criteria from the rule it was
 * drawn with on each such "change". Drawn in the same commit, that came
 * after the template, and put back the criteria from before it - "is
 * offline" - under a picker still naming the template. So only the first
 * infrastructure monitor of a visit started on its template's rule.
 *
 * Drawn here as Create Monitor draws them: the criteria form (MonitorSteps)
 * with the real step (MonitorStep) and rule editor, and in the Kubernetes
 * form's place one that does what its mount does - applies the default
 * template's monitor and criteria - loaded when drawn, as the real one is.
 */

// How many times the Kubernetes form's code has been loaded.
let mockFormLoads: number = 0;

// What MonitorStep draws the Kubernetes form with, of what its mount reads.
interface KubernetesFormProps {
  monitorStepKubernetesMonitor: {
    metricViewConfig: { queryConfigs: Array<unknown> };
  };
  onChange: (value: unknown) => void;
  onMonitorCriteriaChange: (criteria: MonitorCriteria) => void;
  onlineMonitorStatusId?: ObjectID | undefined;
  offlineMonitorStatusId?: ObjectID | undefined;
  defaultIncidentSeverityId?: ObjectID | undefined;
  defaultAlertSeverityId?: ObjectID | undefined;
  monitorName?: string | undefined;
}

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/KubernetesMonitor/KubernetesMonitorStepForm",
  () => {
    mockFormLoads += 1;

    const ReactInFactory: typeof React = jest.requireActual(
      "react",
    ) as typeof React;
    const Templates: typeof import("../../../Types/Monitor/KubernetesAlertTemplates") =
      jest.requireActual(
        "../../../Types/Monitor/KubernetesAlertTemplates",
      ) as typeof import("../../../Types/Monitor/KubernetesAlertTemplates");
    const ObjectIDInFactory: typeof ObjectID = (
      jest.requireActual("../../../Types/ObjectID") as {
        default: typeof ObjectID;
      }
    ).default;

    // What KubernetesMonitorStepForm does when a new monitor's step is drawn.
    const KubernetesForm: (props: KubernetesFormProps) => ReactElement = (
      props: KubernetesFormProps,
    ): ReactElement => {
      ReactInFactory.useEffect(() => {
        if (
          props.monitorStepKubernetesMonitor.metricViewConfig.queryConfigs
            .length > 0
        ) {
          return;
        }

        const template: KubernetesAlertTemplate =
          Templates.getKubernetesAlertTemplateById(
            Templates.getKubernetesDefaultAlertTemplateId(),
          )!;
        const templateStep: MonitorStep = template.getMonitorStep({
          clusterIdentifier: "",
          onlineMonitorStatusId:
            props.onlineMonitorStatusId || ObjectIDInFactory.generate(),
          offlineMonitorStatusId:
            props.offlineMonitorStatusId || ObjectIDInFactory.generate(),
          defaultIncidentSeverityId:
            props.defaultIncidentSeverityId || ObjectIDInFactory.generate(),
          defaultAlertSeverityId:
            props.defaultAlertSeverityId || ObjectIDInFactory.generate(),
          monitorName: props.monitorName || template.name,
        });

        props.onChange({
          ...templateStep.data!.kubernetesMonitor,
          clusterIdentifier: "",
        });
        props.onMonitorCriteriaChange(templateStep.data!.monitorCriteria);
      }, []);

      return ReactInFactory.createElement("div", {
        "data-testid": "kubernetes-step-form",
      });
    };

    return { __esModule: true, default: KubernetesForm };
  },
);

jest.mock("../../../../App/FeatureSet/Dashboard/src/Utils/Probe", () => {
  return {
    __esModule: true,
    default: {
      getAllProbes: () => {
        return Promise.resolve([]);
      },
    },
  };
});

jest.mock("../../../../App/FeatureSet/Dashboard/src/Utils/ProjectUser", () => {
  return {
    __esModule: true,
    default: {
      fetchProjectUsersAsDropdownOptions: () => {
        return Promise.resolve([]);
      },
    },
  };
});

// The custom criteria editor, the test button and the live chart need not load.
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/MonitorCriteria",
  () => {
    return {
      __esModule: true,
      default: () => {
        return null;
      },
    };
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/MonitorTest",
  () => {
    return {
      __esModule: true,
      default: () => {
        return null;
      },
    };
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/MonitorSteps/MonitorStepMetricPreview",
  () => {
    return {
      __esModule: true,
      default: () => {
        return null;
      },
    };
  },
);
jest.mock("../../../UI/Components/CodeEditor/CodeEditor", () => {
  return {
    __esModule: true,
    default: () => {
      return null;
    },
  };
});

import MonitorCriteriaAlertForm from "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/MonitorCriteriaAlertForm";
import MonitorCriteriaIncidentForm from "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/MonitorCriteriaIncidentForm";
import MonitorStepsElement from "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/MonitorSteps";

const MONITOR_NAME: string = "Production cluster health";
const ONLINE_STATUS_ID: string = "22222222-2222-4222-8222-222222222222";
const DEGRADED_STATUS_ID: string = "77777777-7777-4777-8777-777777777777";
const OFFLINE_STATUS_ID: string = "33333333-3333-4333-8333-333333333333";
const INCIDENT_SEVERITY_ID: string = "44444444-4444-4444-8444-444444444444";
const ALERT_SEVERITY_ID: string = "55555555-5555-4555-8555-555555555555";

function listOf<T>(data: Array<T>): Promise<unknown> {
  return Promise.resolve({
    data: data,
    count: data.length,
    skip: 0,
    limit: 50,
  });
}

function monitorStatus(
  id: string,
  name: string,
  state: { isOperationalState: boolean; isOfflineState: boolean },
): MonitorStatus {
  const status: MonitorStatus = new MonitorStatus();
  status._id = id;
  status.name = name;
  status.isOperationalState = state.isOperationalState;
  status.isOfflineState = state.isOfflineState;
  return status;
}

beforeEach(() => {
  jest
    .spyOn(ModelAPI, "getList")
    .mockImplementation((request: { modelType: unknown }): never => {
      if (request.modelType === MonitorStatus) {
        return listOf([
          monitorStatus(ONLINE_STATUS_ID, "Operational", {
            isOperationalState: true,
            isOfflineState: false,
          }),
          monitorStatus(DEGRADED_STATUS_ID, "Degraded", {
            isOperationalState: false,
            isOfflineState: false,
          }),
          monitorStatus(OFFLINE_STATUS_ID, "Offline", {
            isOperationalState: false,
            isOfflineState: true,
          }),
        ]) as never;
      }

      if (request.modelType === IncidentSeverity) {
        const severity: IncidentSeverity = new IncidentSeverity();
        severity._id = INCIDENT_SEVERITY_ID;
        severity.name = "Critical";
        return listOf([severity]) as never;
      }

      if (request.modelType === AlertSeverity) {
        const severity: AlertSeverity = new AlertSeverity();
        severity._id = ALERT_SEVERITY_ID;
        severity.name = "Critical";
        return listOf([severity]) as never;
      }

      return listOf([]) as never;
    });
  jest
    .spyOn(ProjectUtil, "getCurrentProjectId")
    .mockReturnValue(new ObjectID("11111111-1111-4111-8111-111111111111"));
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

interface CriteriaSummary {
  name: string | undefined;
  incidents: Array<string | undefined>;
  alerts: Array<string | undefined>;
}

// Each criteria by its name and the titles of what it opens.
function criteriaOf(
  monitorCriteria: MonitorCriteria | undefined,
): Array<CriteriaSummary> {
  return (monitorCriteria?.data?.monitorCriteriaInstanceArray || []).map(
    (instance: MonitorCriteriaInstance): CriteriaSummary => {
      return {
        name: instance.data?.name,
        incidents: (instance.data?.incidents || []).map(
          (incident: CriteriaIncident) => {
            return incident.title;
          },
        ),
        alerts: (instance.data?.alerts || []).map((alert: CriteriaAlert) => {
          return alert.title;
        }),
      };
    },
  );
}

// What the Kubernetes default template's criteria are, for this monitor.
function templateCriteria(): Array<CriteriaSummary> {
  const template: KubernetesAlertTemplate = getKubernetesAlertTemplateById(
    getKubernetesDefaultAlertTemplateId(),
  )!;

  return criteriaOf(
    template.getMonitorStep({
      clusterIdentifier: "",
      onlineMonitorStatusId: new ObjectID(ONLINE_STATUS_ID),
      offlineMonitorStatusId: new ObjectID(OFFLINE_STATUS_ID),
      defaultIncidentSeverityId: new ObjectID(INCIDENT_SEVERITY_ID),
      defaultAlertSeverityId: new ObjectID(ALERT_SEVERITY_ID),
      monitorName: MONITOR_NAME,
    }).data!.monitorCriteria,
  );
}

// Every fetch answers at once: let them, and all they set off, finish.
async function settle(): Promise<void> {
  await act(async () => {
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 100);
    });
  });
}

/*
 * A new Kubernetes monitor's criteria step, as Create Monitor draws it.
 * Returns what the step's criteria are now, as the form would save them.
 */
async function drawNewKubernetesMonitor(): Promise<
  () => Array<CriteriaSummary>
> {
  let latest: MonitorSteps | undefined;

  render(
    <MemoryRouter>
      <MonitorStepsElement
        monitorType={MonitorType.Kubernetes}
        monitorName={MONITOR_NAME}
        isCreating={true}
        onChange={(value: MonitorSteps) => {
          latest = value;
        }}
      />
    </MemoryRouter>,
  );

  await screen.findByTestId("kubernetes-step-form");
  await settle();

  return (): Array<CriteriaSummary> => {
    const steps: Array<MonitorStep> =
      latest?.data?.monitorStepsInstanceArray || [];

    expect(steps).toHaveLength(1);

    return criteriaOf(steps[0]!.data?.monitorCriteria);
  };
}

describe("a new Kubernetes monitor's criteria", () => {
  test("the first of a visit, its form's code loaded when drawn, start on the template's rule", async () => {
    const criteria: () => Array<CriteriaSummary> =
      await drawNewKubernetesMonitor();

    expect(templateCriteria()[0]!.incidents).toEqual([
      `[K8s] Cluster Stopped Reporting - ${MONITOR_NAME}`,
    ]);
    expect(criteria()).toEqual(templateCriteria());
  });

  test("a later one of the same visit, its form's code already loaded, start on the template's rule too", async () => {
    // One drawn before, in this visit: the form's code is loaded.
    await drawNewKubernetesMonitor();
    cleanup();

    const criteria: () => Array<CriteriaSummary> =
      await drawNewKubernetesMonitor();

    expect(mockFormLoads).toBe(1);
    expect(criteria()).toEqual(templateCriteria());
  });
});

describe("a rule's incident and alert forms hand back what changes", () => {
  const incident: CriteriaIncident = {
    id: "88888888-8888-4888-8888-888888888888",
    title: "Checkout API is down",
    description: "",
    incidentSeverityId: new ObjectID(INCIDENT_SEVERITY_ID),
  };
  const alert: CriteriaAlert = {
    id: "99999999-9999-4999-8999-999999999999",
    title: "Checkout API is degraded",
    description: "",
    alertSeverityId: new ObjectID(ALERT_SEVERITY_ID),
  };

  test("the incident form: nothing for the incident it was drawn with, each change once typed", async () => {
    const onChange: MockFunction = getJestMockFunction();

    render(
      <MonitorCriteriaIncidentForm
        initialValue={incident}
        incidentSeverityDropdownOptions={[]}
        userDropdownOptions={[]}
        onChange={(value: CriteriaIncident) => {
          onChange(value);
        }}
      />,
    );
    await settle();

    expect(onChange).not.toHaveBeenCalled();

    fireEvent.change(screen.getByDisplayValue("Checkout API is down"), {
      target: { value: "Checkout API is unreachable" },
    });
    await settle();

    expect(onChange).toHaveBeenCalledTimes(1);
    expect(onChange).toHaveBeenLastCalledWith({
      ...incident,
      title: "Checkout API is unreachable",
    });
  });

  test("the alert form: nothing for the alert it was drawn with, each change once typed", async () => {
    const onChange: MockFunction = getJestMockFunction();

    render(
      <MonitorCriteriaAlertForm
        initialValue={alert}
        alertSeverityDropdownOptions={[]}
        onChange={(value: CriteriaAlert) => {
          onChange(value);
        }}
      />,
    );
    await settle();

    expect(onChange).not.toHaveBeenCalled();

    fireEvent.change(screen.getByDisplayValue("Checkout API is degraded"), {
      target: { value: "Checkout API is slow" },
    });
    await settle();

    expect(onChange).toHaveBeenCalledTimes(1);
    expect(onChange).toHaveBeenLastCalledWith({
      ...alert,
      title: "Checkout API is slow",
    });
  });

  test("an incident or alert a form makes up itself, with nothing to start from, is handed back once", async () => {
    const onIncident: MockFunction = getJestMockFunction();
    const onAlert: MockFunction = getJestMockFunction();

    render(
      <>
        <MonitorCriteriaIncidentForm
          incidentSeverityDropdownOptions={[]}
          userDropdownOptions={[]}
          onChange={(value: CriteriaIncident) => {
            onIncident(value);
          }}
        />
        <MonitorCriteriaAlertForm
          alertSeverityDropdownOptions={[]}
          onChange={(value: CriteriaAlert) => {
            onAlert(value);
          }}
        />
      </>,
    );
    await settle();

    expect(onIncident).toHaveBeenCalledTimes(1);
    expect(onIncident).toHaveBeenLastCalledWith(
      expect.objectContaining({ title: "", id: expect.any(String) }),
    );
    expect(onAlert).toHaveBeenCalledTimes(1);
    expect(onAlert).toHaveBeenLastCalledWith(
      expect.objectContaining({ title: "", id: expect.any(String) }),
    );
  });
});
