import React, { ReactElement } from "react";
import VMwareVCenter from "Common/Models/DatabaseModels/VMwareVCenter";
import { MonitorRecommendationResourceType } from "Common/Types/Monitor/Recommendation/MonitorRecommendationTypes";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";
import {
  ResourceGuideProps,
  ResourceOnboarding,
} from "../ResourceOnboarding/AddResourceGuide";
import VMwareDocumentationCard from "./DocumentationCard";
import PageMap from "../../Utils/PageMap";
import { VMWARE_EXAMPLE_VCENTER_NAME } from "../../Pages/VMware/Utils/DocumentationMarkdown";

/*
 * Adding a vCenter: name it, pick how the agent is installed and a key,
 * start the agent, and the guide's last step says when the first collection
 * arrives.
 */
const VMWARE_VCENTER_ONBOARDING: ResourceOnboarding = {
  modelType: VMwareVCenter,
  resourceType: MonitorRecommendationResourceType.VMware,
  addTitle: translationKey("Connect a vCenter"),
  addDescription: translationKey(
    "Install the OneUptime VMware agent to connect a vCenter Server (or a standalone ESXi host). Pick how to install it, then follow the steps — the vCenter appears automatically after its first collection.",
  ),
  viewText: translationKey("View vCenter"),
  viewPage: PageMap.VMWARE_VCENTER_VIEW,
  name: {
    label: translationKey("vCenter name"),
    field: "name",
    example: VMWARE_EXAMPLE_VCENTER_NAME,
  },
  renderGuide: (props: ResourceGuideProps): ReactElement => {
    return (
      <VMwareDocumentationCard
        title={props.title}
        description={props.description}
        vcenterName={props.name}
        isBare={props.isBare}
        inputs={props.inputs}
        lastStep={props.lastStep}
      />
    );
  },
};

export default VMWARE_VCENTER_ONBOARDING;
