import PageComponentProps from "../PageComponentProps";
import React, { Fragment, FunctionComponent, ReactElement } from "react";
import AddResourceGuide, {
  ResourceGuideProps,
} from "../../Components/ResourceOnboarding/AddResourceGuide";
import KUBERNETES_CLUSTER_ONBOARDING from "../../Components/Kubernetes/KubernetesClusterOnboarding";
import KubernetesDocumentationCard from "../../Components/Kubernetes/DocumentationCard";

const KubernetesDocumentation: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  return (
    <Fragment>
      <AddResourceGuide
        onboarding={{
          ...KUBERNETES_CLUSTER_ONBOARDING,
          renderGuide: (guideProps: ResourceGuideProps): ReactElement => {
            return (
              <KubernetesDocumentationCard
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
        title="Connect a Kubernetes Cluster"
        description="Install the OneUptime Kubernetes agent with Helm. Pick where your cluster runs, then follow the steps — the cluster appears automatically once the agent connects."
      />
    </Fragment>
  );
};

export default KubernetesDocumentation;
