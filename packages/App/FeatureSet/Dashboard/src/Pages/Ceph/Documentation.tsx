import PageComponentProps from "../PageComponentProps";
import React, { Fragment, FunctionComponent, ReactElement } from "react";
import AddResourceGuide, {
  ResourceGuideProps,
} from "../../Components/ResourceOnboarding/AddResourceGuide";
import CEPH_CLUSTER_ONBOARDING from "../../Components/Ceph/CephClusterOnboarding";
import CephDocumentationCard from "../../Components/Ceph/DocumentationCard";

const CephDocumentation: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  return (
    <Fragment>
      <AddResourceGuide
        onboarding={{
          ...CEPH_CLUSTER_ONBOARDING,
          renderGuide: (guideProps: ResourceGuideProps): ReactElement => {
            return (
              <CephDocumentationCard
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
        title="Connect a Ceph Cluster"
        description="Install the OneUptime Ceph agent next to your cluster. Pick how to install it, then follow the steps — the cluster appears automatically once the agent connects."
      />
    </Fragment>
  );
};

export default CephDocumentation;
