import PageComponentProps from "../PageComponentProps";
import React, { Fragment, FunctionComponent, ReactElement } from "react";
import AddResourceGuide, {
  ResourceGuideProps,
} from "../../Components/ResourceOnboarding/AddResourceGuide";
import PROXMOX_CLUSTER_ONBOARDING from "../../Components/Proxmox/ProxmoxClusterOnboarding";
import ProxmoxDocumentationCard from "../../Components/Proxmox/DocumentationCard";

const ProxmoxDocumentation: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  return (
    <Fragment>
      <AddResourceGuide
        onboarding={{
          ...PROXMOX_CLUSTER_ONBOARDING,
          renderGuide: (guideProps: ResourceGuideProps): ReactElement => {
            return (
              <ProxmoxDocumentationCard
                title={guideProps.title}
                description={guideProps.description}
                clusterName={guideProps.name}
                isBare={guideProps.isBare}
                inputs={guideProps.inputs}
                lastStep={guideProps.lastStep}
              />
            );
          },
        }}
        title="Connect a Proxmox Cluster"
        description="Install the OneUptime Proxmox agent, or let Proxmox VE 9+ push its metrics itself. Pick how to connect, then follow the steps — the cluster appears automatically once data arrives."
      />
    </Fragment>
  );
};

export default ProxmoxDocumentation;
