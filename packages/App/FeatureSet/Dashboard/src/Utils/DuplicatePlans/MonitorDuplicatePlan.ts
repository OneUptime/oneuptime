import Monitor from "Common/Models/DatabaseModels/Monitor";
import MonitorProbe from "Common/Models/DatabaseModels/MonitorProbe";
import ListResult from "Common/Types/BaseDatabase/ListResult";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import { JSONObject } from "Common/Types/JSON";
import {
  DuplicatePlan,
  getCopyNameField,
} from "Common/UI/Components/DuplicateModel/DuplicatePlan";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * The probes the original is checked from. They are given to the copy with
 * its own create, each on or off as there: a monitor made without them is
 * checked from the ones every new monitor starts with.
 */
async function getProbes(original: Monitor): Promise<JSONObject> {
  const probes: ListResult<MonitorProbe> = await ModelAPI.getList<MonitorProbe>(
    {
      modelType: MonitorProbe,
      query: { monitorId: original.id! },
      select: { probeId: true, isEnabled: true },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      sort: {},
    },
  );

  const getProbeIds: (isEnabled: boolean) => Array<string> = (
    isEnabled: boolean,
  ): Array<string> => {
    return probes.data
      .filter((probe: MonitorProbe): boolean => {
        return Boolean(probe.probeId) && Boolean(probe.isEnabled) === isEnabled;
      })
      .map((probe: MonitorProbe): string => {
        return probe.probeId!.toString();
      });
  };

  return {
    probes: getProbeIds(true),
    probesTurnedOff: getProbeIds(false),
  };
}

const MonitorDuplicatePlan: DuplicatePlan<Monitor> = {
  modelType: Monitor,
  description: translationKey(
    "The copy has this monitor's settings, probes and dependencies. Owners, its template link and access to secrets stay with the original.",
  ),
  fields: [
    getCopyNameField<Monitor>(translationKey("New Monitor Name")),
    {
      field: {
        disableActiveMonitoring: true,
      },
      /*
       * On by default: a copy checks what the original checks, so it would
       * otherwise alert on the same problem twice. Named for what "on" does,
       * so it reads right either way.
       */
      title: "Start with monitoring off",
      description:
        "So the copy does not alert twice for the same problem. Turn monitoring on later from its Settings.",
      fieldType: FormFieldSchemaType.Toggle,
      defaultValue: true,
      required: false,
    },
  ],
  leftOut: [
    // A template changes the monitors linked to it: the copy is its own.
    "monitorTemplateId",
    // An address that mail arrives at belongs to one monitor.
    "incomingEmailCustomLocalPart",
  ],
  parts: [],
  getMiscDataProps: getProbes,
};

export default MonitorDuplicatePlan;
