import { afterEach, describe, expect, jest, test } from "@jest/globals";
import Alert from "../../../Models/DatabaseModels/Alert";
import AlertGroupingRule from "../../../Models/DatabaseModels/AlertGroupingRule";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentGroupingRule from "../../../Models/DatabaseModels/IncidentGroupingRule";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import ObjectID from "../../../Types/ObjectID";
import AlertGroupingEngineService from "../../../Server/Services/AlertGroupingEngineService";
import IncidentGroupingEngineService from "../../../Server/Services/IncidentGroupingEngineService";
import AffectedResourceGroupingKey from "../../../Server/Utils/Rules/AffectedResourceGroupingKey";

describe("Grouping engines groupByAffectedResource", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("AlertGroupingEngineService builds identical grouping keys for alerts on different monitors affecting the same network device", async () => {
    const projectId: ObjectID = ObjectID.generate();
    const deviceId: ObjectID = ObjectID.generate();
    const keyPart: string = `resources:NetworkDevice:${deviceId.toString().toLowerCase()}`;

    const rule: AlertGroupingRule = new AlertGroupingRule();
    rule.name = "Group by device";
    rule.groupByAffectedResource = true;

    const alertA: Alert = new Alert();
    alertA._id = ObjectID.generate().toString();
    alertA.projectId = projectId;
    alertA.monitorId = ObjectID.generate();
    alertA.title = "ICMP Ping failed";

    const alertB: Alert = new Alert();
    alertB._id = ObjectID.generate().toString();
    alertB.projectId = projectId;
    alertB.monitorId = ObjectID.generate();
    alertB.title = "SNMP Interface Gi0/1 down";

    jest
      .spyOn(AffectedResourceGroupingKey, "getKeyPartForAlert")
      .mockResolvedValue(keyPart);

    const buildKey: (alert: Alert, r: AlertGroupingRule) => Promise<string> = (
      AlertGroupingEngineService as unknown as {
        buildGroupingKey: (
          alert: Alert,
          r: AlertGroupingRule,
        ) => Promise<string>;
      }
    ).buildGroupingKey.bind(AlertGroupingEngineService);

    const keyA: string = await buildKey(alertA, rule);
    const keyB: string = await buildKey(alertB, rule);

    expect(keyA).toBe(keyPart);
    expect(keyB).toBe(keyPart);

    const getCreatedByRuleEntry: (
      alert: Alert,
      r: AlertGroupingRule,
      groupingKey: string,
    ) => { moreInformationInMarkdown: string } = (
      AlertGroupingEngineService as unknown as {
        getCreatedByRuleEntry: (
          alert: Alert,
          r: AlertGroupingRule,
          groupingKey: string,
        ) => { moreInformationInMarkdown: string };
      }
    ).getCreatedByRuleEntry.bind(AlertGroupingEngineService);

    const entry: { moreInformationInMarkdown: string } = getCreatedByRuleEntry(
      alertA,
      rule,
      keyA,
    );
    expect(entry.moreInformationInMarkdown).toContain(
      "Grouping by: Affected Resource",
    );
  });

  test("IncidentGroupingEngineService builds identical grouping keys for incidents on different monitors affecting the same host", async () => {
    const projectId: ObjectID = ObjectID.generate();
    const hostId: ObjectID = ObjectID.generate();
    const keyPart: string = `resources:Host:${hostId.toString().toLowerCase()}`;

    const rule: IncidentGroupingRule = new IncidentGroupingRule();
    rule.name = "Group incidents by affected resource";
    rule.groupByAffectedResource = true;

    const monA: Monitor = new Monitor();
    monA._id = ObjectID.generate().toString();
    const monB: Monitor = new Monitor();
    monB._id = ObjectID.generate().toString();

    const incA: Incident = new Incident();
    incA._id = ObjectID.generate().toString();
    incA.projectId = projectId;
    incA.monitors = [monA];
    incA.title = "CPU saturation";

    const incB: Incident = new Incident();
    incB._id = ObjectID.generate().toString();
    incB.projectId = projectId;
    incB.monitors = [monB];
    incB.title = "Disk full";

    jest
      .spyOn(AffectedResourceGroupingKey, "getKeyPartForIncident")
      .mockResolvedValue(keyPart);

    const buildKey: (
      incident: Incident,
      r: IncidentGroupingRule,
    ) => Promise<string> = (
      IncidentGroupingEngineService as unknown as {
        buildGroupingKey: (
          incident: Incident,
          r: IncidentGroupingRule,
        ) => Promise<string>;
      }
    ).buildGroupingKey.bind(IncidentGroupingEngineService);

    const keyA: string = await buildKey(incA, rule);
    const keyB: string = await buildKey(incB, rule);

    expect(keyA).toBe(keyPart);
    expect(keyB).toBe(keyPart);

    const getCreatedByRuleEntry: (
      incident: Incident,
      r: IncidentGroupingRule,
      groupingKey: string,
    ) => { moreInformationInMarkdown: string } = (
      IncidentGroupingEngineService as unknown as {
        getCreatedByRuleEntry: (
          incident: Incident,
          r: IncidentGroupingRule,
          groupingKey: string,
        ) => { moreInformationInMarkdown: string };
      }
    ).getCreatedByRuleEntry.bind(IncidentGroupingEngineService);

    const entry: { moreInformationInMarkdown: string } = getCreatedByRuleEntry(
      incA,
      rule,
      keyA,
    );
    expect(entry.moreInformationInMarkdown).toContain(
      "Grouping by: Affected Resource",
    );
  });
});
