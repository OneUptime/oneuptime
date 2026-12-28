#!/usr/bin/env bash
# OneUptime's maintainers' deploys of the Helm chart to their own GKE
# clusters, moved out of package.json's scripts (#12840): those are the
# commands of a server that runs OneUptime, and these are not.
#
#   bash Scripts/Dev/Deploy.sh auth-test | auth-prod | deploy-test | deploy-prod | template-deploy-test
set -euo pipefail

cd "$(dirname "$0")/../.."

case "${1:-}" in
    auth-test)
        gcloud container clusters get-credentials gke-test-cluster --zone us-central1-a --project oneuptime-k8s
        ;;
    auth-prod)
        gcloud container clusters get-credentials gke-prod-cluster --zone us-central1-a --project oneuptime-k8s
        ;;
    deploy-test)
        gcloud container clusters get-credentials gke-test-cluster --zone us-central1-a --project oneuptime-k8s
        kubectl config use-context gke_oneuptime-k8s_us-central1-a_gke-test-cluster
        helm upgrade oneuptime ./HelmChart/Public/oneuptime -f ./HelmChart/Public/oneuptime/values.yaml -f ./HelmChart/Values/test.values.yaml
        ;;
    deploy-prod)
        gcloud container clusters get-credentials gke-prod-cluster --zone us-central1-a --project oneuptime-k8s
        kubectl config use-context gke_oneuptime-k8s_us-central1-a_gke-prod-cluster
        helm upgrade oneuptime ./HelmChart/Public/oneuptime -f ./HelmChart/Public/oneuptime/values.yaml -f ./HelmChart/Values/gke.prod.values.yaml
        ;;
    template-deploy-test)
        kubectl config use-context oneuptime-test
        helm template oneuptime ./HelmChart/Public/oneuptime -f ./HelmChart/Public/oneuptime/values.yaml -f ./HelmChart/Values/test.values.yaml --debug
        ;;
    *)
        echo "Usage: bash Scripts/Dev/Deploy.sh auth-test | auth-prod | deploy-test | deploy-prod | template-deploy-test" >&2
        exit 2
        ;;
esac
