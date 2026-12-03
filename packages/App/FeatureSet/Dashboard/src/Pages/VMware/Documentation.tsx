import PageComponentProps from "../PageComponentProps";
import React, { Fragment, FunctionComponent, ReactElement } from "react";
import AddResourceGuide, {
  ResourceGuideProps,
} from "../../Components/ResourceOnboarding/AddResourceGuide";
import VMWARE_VCENTER_ONBOARDING from "../../Components/VMware/VMwareVCenterOnboarding";
import VMwareDocumentationCard from "../../Components/VMware/DocumentationCard";

const VMwareDocumentation: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  return (
    <Fragment>
      <AddResourceGuide
        onboarding={{
          ...VMWARE_VCENTER_ONBOARDING,
          renderGuide: (guideProps: ResourceGuideProps): ReactElement => {
            return (
              <VMwareDocumentationCard
                title={guideProps.title}
                description={guideProps.description}
                vcenterName={guideProps.name}
                isBare={guideProps.isBare}
                inputs={guideProps.inputs}
                lastStep={guideProps.lastStep}
              />
            );
          },
        }}
        title="Connect a vCenter"
        description="Install the OneUptime VMware agent to connect a vCenter Server (or a standalone ESXi host). Pick how to install it, then follow the steps — the vCenter appears automatically after its first collection."
      />
    </Fragment>
  );
};

export default VMwareDocumentation;
