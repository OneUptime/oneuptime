# Kubernetes-agent

OneUptime Kubernetes-agenten er et Helm-chart, der indsamler din klynges metrikker, hændelser og pod-logs og, med eBPF, traces, request-metrikker, servicegraf og netværksflows for hver pod, uden kodeændringer og uden SDK'er. Den kører også [Kubernetes-AI-agenten](#kubernetes-ai-agent), som lader OneUptime AI køre skrivebeskyttet `kubectl`, mens den undersøger en hændelse eller advarsel. Ét `helm install` sætter den på plads; [Kubernetes-monitorer](/docs/monitor/kubernetes-monitor) advarer ud fra det, den sender.

> [!NOTE]
> Denne side er den fulde hovedreference for OneUptime Kubernetes Agent Helm-chartet. Installerer du det for første gang? [Kubernetes-agent (Helm-installation)](/docs/monitor/kubernetes-agent) gennemgår det samme chart trin for trin med en forudindstilling til din platform.

:::cards
- [Installer agenten](#installer-agenten): Fire trin med Helm.
- [Installer som Amazon EKS-tilføjelse](#installer-som-amazon-eks-tilføjelse): Fra EKS-konsollen, uden Helm.
- [OpenShift](#openshift): Presettet, de security context constraints, det opretter, og OpenShifts egne advarsler.
- [Klyngehærdning](#klyngehærdning): Vurdering efter Pod-sikkerhedsstandarderne, CIS Benchmark og NSA/CISA Hardening Guide, kube-benchs tjek af noderne samt agentens egne tilladelser.
- [Konfigurationsmuligheder](#konfigurationsmuligheder): Filtre, sampling, kontrolplan, service mesh, omkostninger og etiketter.
- [Kubernetes-AI-agent](#kubernetes-ai-agent): Skrivebeskyttet `kubectl` til OneUptime AI og rettelser, når du tillader dem.
- [Send mindre](#reducering-af-den-indsamlede-datamængde): Håndtagene, i rækkefølge efter effekt.
:::

## Sådan virker det

Chartet kører nogle få workloads i sit eget namespace. Hver af dem sender det, den indsamler, til din OneUptime-URL over OTLP med den indtagelsesnøgle, du giver den, og klyngen registrerer sig under det navn, du giver den i `clusterName`.

```mermaid title="Fra din klynge til OneUptime"
flowchart TB
    nodes["Hver Linux-node:<br/>node-collector, eBPF"] -->|"logs, metrikker,<br/>traces"| oneuptime["OneUptime"]
    collector["Klynge-collector"] -->|"metrikker,<br/>hændelser"| oneuptime
    oneuptime <-->|"skrivebeskyttet<br/>kubectl"| ai["Kubernetes-AI-agent"]
```

| Workload | Type | Hvad den gør | Kører |
| --- | --- | --- | --- |
| Klynge-collector | Deployment | Klyngemetrikker, Kubernetes-hændelser og specifikationerne for pods, noder og workloads, fra Kubernetes-API'et. | Altid |
| Node-collector | DaemonSet | Pod-logs fra `/var/log/pods`, kubelet-metrikker og, når du slår dem til, cAdvisor-metrikker og nodens OS-metrikker. | Overalt undtagen på EKS Fargate |
| eBPF-instrumentering (OBI) | DaemonSet | HTTP-, gRPC-, SQL- og Redis-traces og request-metrikker fra hver pod samt servicekortet. | Som standard, undtagen på GKE Autopilot og EKS Fargate |
| Kubernetes-AI-agent | Deployment | Skrivebeskyttet `kubectl` til OneUptime AI, mens den undersøger en hændelse eller advarsel. | Som standard |
| Log-tailer | Deployment | Pod-logs gennem Kubernetes-API'et, hvor node-collectoren ikke kan læse dem. | Med presets `gke-autopilot`, `eks-fargate` og `openshift-restricted` |
| Omkostningsmotor og poller | Deployments | Forbrug pr. namespace, workload og pod. | Som standard, undtagen på GKE Autopilot og EKS Fargate |

Alle agentens images er kun til Linux, så alle workloads er fastlåst til Linux-noder.

## Før du begynder

- En Kubernetes-klynge med v1.23 eller nyere og `kubectl` konfigureret til at nå den.
- Helm 3. Opgraderinger bruger `--reset-then-reuse-values`, som kræver Helm 3.14 eller nyere.
- En indtagelsesnøgle. Opret en under **Projektindstillinger → Telemetri og APM → Indtagelsesnøgler**. Agenten sender den som headeren `x-oneuptime-token`, så en projekt-API-nøgle virker ikke her.
- Et navn til klyngen, unikt i dit projekt og stabilt, såsom `prod-us-east-1`: klyngen vises i OneUptime under det.
- Udgående HTTPS fra klyngen til din OneUptime-URL.

## Installer agenten

:::steps
### Tilføj Helm-repositoriet

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com
helm repo update
```

### Installer chartet

Erstat `YOUR_ONEUPTIME_URL`, `YOUR_ONEUPTIME_API_KEY` (indtagelsesnøglen) og klyngenavnet med dine værdier, og vælg fanen for din platform (se [Vælg et preset](#vælg-et-preset)).

:::tabs
@tab Standard
Selvadministrerede klynger, EKS on EC2, GKE Standard, AKS, minikube, kind og k3s:

```bash
helm install kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --create-namespace \
  --set oneuptime.url="YOUR_ONEUPTIME_URL" \
  --set oneuptime.ingestionKey="<YOUR_INGESTION_KEY>" \
  --set clusterName="my-cluster" \
  --set aiAgent.enabled=true
```
@tab GKE Autopilot
```bash
helm install kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --create-namespace \
  --set oneuptime.url="YOUR_ONEUPTIME_URL" \
  --set oneuptime.ingestionKey="<YOUR_INGESTION_KEY>" \
  --set clusterName="my-cluster" \
  --set aiAgent.enabled=true \
  --set preset=gke-autopilot
```
@tab EKS Fargate
```bash
helm install kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --create-namespace \
  --set oneuptime.url="YOUR_ONEUPTIME_URL" \
  --set oneuptime.ingestionKey="<YOUR_INGESTION_KEY>" \
  --set clusterName="my-cluster" \
  --set aiAgent.enabled=true \
  --set preset=eks-fargate
```
@tab OpenShift
```bash
helm install kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --create-namespace \
  --set oneuptime.url="YOUR_ONEUPTIME_URL" \
  --set oneuptime.ingestionKey="<YOUR_INGESTION_KEY>" \
  --set clusterName="my-cluster" \
  --set aiAgent.enabled=true \
  --set preset=openshift
```
:::

**Hver kommando slår AI-undersøgelser til.** `aiAgent.enabled=true` kører [Kubernetes-AI-agenten](#kubernetes-ai-agent) ved siden af collectoren: når en hændelse eller advarsel rejses på denne klynge, undersøger OneUptime AI den med skrivebeskyttet `kubectl` (`get`, `describe`, `logs`, `events`, `top`) og ændrer intet. Rettelser forbliver slået fra, indtil du tillader dem. Chartet lader AI-agenten være slået fra, medmindre `aiAgent.enabled` er sat: For at installere uden den skal du i stedet bruge `--set aiAgent.enabled=false`.

### Kontrollér, at pods kører

```bash
kubectl get pods -n oneuptime-agent
```

Hver pod bør nå `Running` inden for et minut eller to:

:::tabs
@tab Standard
Klynge-collectoren, AI-agenten og på hver node en node-collector og en eBPF-pod:

```text
NAME                                          READY   STATUS    RESTARTS   AGE
kubernetes-agent-xxxxxxxxxx-xxxxx             1/1     Running   0          1m
kubernetes-agent-ai-agent-xxxxxxxxxx-xxxxx    1/1     Running   0          1m
kubernetes-agent-ebpf-xxxxx                   1/1     Running   0          1m
kubernetes-agent-logs-xxxxx                   1/1     Running   0          1m
```
@tab GKE Autopilot
Node-collectoren kører stadig og læser kubelet-metrikker uden `hostPath`, og et log-tailer-Deployment læser pod-logs gennem Kubernetes-API'et:

```text
NAME                                          READY   STATUS    RESTARTS   AGE
kubernetes-agent-xxxxxxxxxx-xxxxx             1/1     Running   0          1m
kubernetes-agent-ai-agent-xxxxxxxxxx-xxxxx    1/1     Running   0          1m
kubernetes-agent-logs-yyyyyyyyyy-yyyyy        1/1     Running   0          1m
kubernetes-agent-logs-xxxxx                   1/1     Running   0          1m
```
@tab EKS Fargate
Tre Deployments og intet DaemonSet: Fargate giver hver pod sin egen mikro-VM og planlægger aldrig DaemonSets, så nodemetrikker er ikke tilgængelige der:

```text
NAME                                          READY   STATUS    RESTARTS   AGE
kubernetes-agent-xxxxxxxxxx-xxxxx             1/1     Running   0          1m
kubernetes-agent-ai-agent-xxxxxxxxxx-xxxxx    1/1     Running   0          1m
kubernetes-agent-logs-yyyyyyyyyy-yyyyy        1/1     Running   0          1m
```
:::

### Find klyngen i OneUptime

Åbn **Produkter → Infrastruktur → Kubernetes → Alle klynger**. Klyngen vises under sit `clusterName` inden for nogle få minutter, og dens noder, pods og workloads udfyldes. Kubernetes-AI-agenten vises som forbundet på klyngens side **Agent** under **AI**. Klyngens side **Topologi** tegner dens navnerum, arbejdsbelastninger, pods og noder på ét kort og markerer det, der kræver opmærksomhed: se [Topologi](/docs/telemetry/topology#åbn-en-ressources-eget-kort).
:::

## Installer som Amazon EKS-tilføjelse

På Amazon EKS kan du også tilføje agenten fra EKS-konsollen, hvor den er en af tilføjelserne fra AWS Marketplace. Den koster intet, og EKS installerer, opgraderer og fjerner den for dig. Tilføjelsen er dette chart, sat op på den måde, en tilføjelse kræver:

- Den sender til OneUptime Cloud, `https://oneuptime.com`, medmindre du giver den URL'en til din egen OneUptime.
- Den læser indtagelsesnøglen fra en Kubernetes-Secret, du opretter, aldrig fra tilføjelsens konfiguration, som EKS viser i klartekst.
- Den rapporterer klyngen til OneUptime under dens EKS-navn.
- Den kører i namespacet `oneuptime-agent`.

:::steps
### Læg din indtagelsesnøgle i en Secret

```bash
kubectl create namespace oneuptime-agent
kubectl create secret generic oneuptime-ingestion-key \
  --namespace oneuptime-agent \
  --from-literal=api-key="YOUR_ONEUPTIME_API_KEY"
```

### Tilføj tilføjelsen

Åbn din klynge i EKS-konsollen, klik på **Add-ons** og derefter på **Get more add-ons**, og vælg OneUptime Kubernetes-agenten blandt tilføjelserne fra AWS Marketplace. Abonnér på den, hvilket er gratis, og opret den. Eller med AWS CLI:

```bash
aws eks create-addon --cluster-name my-cluster --addon-name oneuptime_kubernetes-agent
```

### Kontrollér, at tilføjelsen kører

```bash
aws eks describe-addon --cluster-name my-cluster --addon-name oneuptime_kubernetes-agent --query addon.status
kubectl get pods -n oneuptime-agent
```

Tilføjelsen er `ACTIVE`, så snart dens pods kører, og klyngen vises i OneUptime under sit EKS-navn inden for nogle få minutter. En pod, der bliver hængende i `CreateContainerConfigError`, kan ikke finde sin Secret: opret den som i første trin, i namespacet `oneuptime-agent`.
:::

### Tilføjelsens konfigurationsværdier

Sæt dem under **Optional configuration settings** i EKS-konsollen, eller med `--configuration-values`, når du opretter eller opdaterer tilføjelsen. Alle er valgfrie:

- `oneuptime.url`: adressen på din OneUptime. Standarden er `https://oneuptime.com`.
- `oneuptime.existingSecretName`: den Secret, der indeholder indtagelsesnøglen under `api-key`. Standarden er `oneuptime-ingestion-key`.
- `oneuptime.labels`: projektetiketter for alt, hvad denne klynge sender, såsom `{"team": "payments"}`.
- `preset`: `eks-fargate` for en klynge, der kun kører på Fargate, ellers `standard`, som er standarden.
- `logs.enabled`, `ebpf.enabled` og `aiAgent.enabled`: pod-logs, eBPF-traces og [Kubernetes-AI-agenten](#kubernetes-ai-agent), alle tre slået til som standard.
- `kubeStateMetrics.enabled`: kube-state-metrics, slået fra som standard.
- `cost.enabled`: [omkostningsobservability](/docs/telemetry/kubernetes-cost), `auto` som standard: slået til, undtagen med presettet `eks-fargate`.
- `kubeletstats.nodesProxy`: om agentens ClusterRole giver `nodes/proxy`, som giver adgang til hele kubelet-API'et og ikke består CIS 5.1.10. `auto`, standarden, giver det på EKS 1.34 og 1.35, hvis noder kan køre kubelets, der er ældre end 1.33. Sæt `false`, når hver node kører 1.33 eller nyere (`kubectl get nodes` viser hver nodes version): en node, hvis kubelet er ældre, sender så ingen af de node-, pod-, container- og volumenmetrikker, som dens kubelet melder.

```bash
aws eks update-addon --cluster-name my-cluster --addon-name oneuptime_kubernetes-agent \
  --configuration-values '{"oneuptime": {"url": "https://oneuptime.example.com"}, "kubeStateMetrics": {"enabled": true}}'
```

En opdatering erstatter hele konfigurationen: en værdi, du udelader, går tilbage til sin standard. Resten af chartets indstillinger, såsom profileren, OneUptime AI's rettelser og namespace-filtre, kræver [Helm-installationen](#installer-agenten). For at flytte en klynge fra Helm-installationen til tilføjelsen skal du først afinstallere Helm-releasen.

## Vælg et preset

`preset` vælger de standarder, der virker på din platform: om pod-logs læses fra noden gennem `hostPath` eller gennem Kubernetes-API'et, og hvilke workloads der må køre privilegeret.

| `preset` | Bruges til | Pod-logs | Nodemetrikker |
| --- | --- | --- | --- |
| `standard` (standard) | Selvadministrerede klynger, **EKS on EC2**, **GKE Standard**, **AKS**, minikube, kind, k3s | Node-collectoren læser `/var/log/pods` gennem `hostPath` (laveste overhead) | Kubelet-metrikker, og cAdvisor og nodens OS-metrikker, når de er slået til |
| `gke-autopilot` | **GKE Autopilot** | Log-taileren læser dem gennem Kubernetes-API'et (ingen `hostPath`, ingen værtsadgang) | Kubelet-metrikker, og cAdvisor, når den er slået til, uden `hostPath` |
| `eks-fargate` | **EKS Fargate** | Log-taileren læser dem gennem Kubernetes-API'et (ingen `hostPath`, ingen værtsadgang) | Ingen: Fargate kører ingen DaemonSets |
| `openshift` | **OpenShift**: OpenShift Container Platform, ROSA, ARO, OKD | Node-collectoren læser `/var/log/pods` gennem `hostPath` under en security context constraint, som chartet opretter til den | Kubelet-metrikker, og cAdvisor og nodens OS-metrikker, når de er slået til |
| `openshift-restricted` | **OpenShift**, hvis en administrator ikke vil tilføje en SCC | Log-taileren læser dem gennem Kubernetes-API'et (ingen `hostPath`, ingen værtsadgang) | Kubelet-metrikker, og cAdvisor, når den er slået til, uden `hostPath` |

Er du i tvivl, så start med `standard`. Hvis installationen fejler med en Pod Security-fejl, der nævner `hostPath`, så installer igen med `preset=gke-autopilot` (eller `eks-fargate` på Fargate). GKE Autopilot og EKS Fargate afviser også privilegerede pods, som eBPF og profileren har brug for, så de to presets udelader begge. På OpenShift skal du bruge `openshift`, eller `openshift-restricted`, hvis en administrator ikke vil tilføje en SCC: se [OpenShift](#openshift).

## OpenShift

Installer med `--set preset=openshift`, som fanen **OpenShift** ovenfor gør. OpenShift tillader kun en pod under en security context constraint (SCC), som dens serviceaccount må bruge, og indtil en administrator giver mere, er det `restricted-v2` (OpenShift 4.11 og nyere): ingen `hostPath`-volumener, ingen privilegerede containere og et bruger-id fra namespacets eget interval. Derfor gør presettet følgende:

- Det opretter to SCC'er, som hver kun bruges af den serviceaccount, dens egne pods kører med:
  - én til node-collectoren: skrivebeskyttede `hostPath`-monteringer, som root med SELinux-typen `spc_t`, uprivilegeret, med alle capabilities fjernet;
  - én til eBPF-instrumenteringen og profileren: privilegeret, i værtens PID-namespace. Kun mens en af dem er slået til.
- Det lader OpenShift vælge bruger-id'et for alle andre pods, som kører under `restricted-v2`.
- Det stempler agentens telemetri med `oneuptime.kubernetes.distribution=openshift`, så klyngens **Platform** viser **OpenShift**, og tilføjer den cloud, klyngen kører i (`cloud.provider`, `cloud.platform`), hvis der er en.

Det kræver cluster-admin-rettigheder at oprette SCC'erne. Uden presettet installeres releasen, men OpenShift starter aldrig agentens node-collector- og eBPF-pods, og installationsnoterne siger det.

**Hvis en administrator ikke vil tilføje en SCC,** så installer i stedet med `--set preset=openshift-restricted`. Chartet opretter så ingen SCC, og hver pod kører under `restricted-v2`, som med `gke-autopilot`. Klyngen vises stadig som OpenShift. Til gengæld mister du:

- Pod-logs fra noderne: log-taileren læser dem gennem Kubernetes-API'et med én langvarig forbindelse pr. container.
- Nodens OS-metrikker. Node-, pod- og container-metrikker bliver: node-collectoren læser kubelet over netværket.
- eBPF-traces og profileren, uanset hvad `ebpf.enabled` og `profiling.enabled` siger. Send traces fra dine tjenester med et OpenTelemetry SDK for at trace dem.
- Audit-logs, som læses fra noden.

For at få dem tilbage skal du skifte til `openshift` med `--set preset=openshift` ved en opgradering, som cluster-admin.

**Det ser du i OneUptime.** Agenten læser også OpenShifts egne objekter, kun med læseadgang, og viser dem på klyngens sider:

- Klyngens **Oversigt** indledes med kortet **OpenShift**: den version, den kører, om en opdatering kører eller fejler, og hvor mange af dens klyngeoperatorer der er sunde, med det, hver af de andre rapporterer. En utilgængelig operator gør klyngen **Usund**, og en forringet operator eller en fejlende opdatering gør den **Forringet**.
- **Ruter** og **Tjenester** under **Netværk**: hvor hver Route svarer, hvordan den afslutter TLS, hvilke tjenester den sender trafik til og med hvilken andel, og hvorfor en router afviste den. En Routes TLS-nøgle forlader aldrig klyngen: agenten erstatter den, før den sender Routen.
- **DeploymentConfigs** under **Arbejdsbelastninger** vises ligesom Deployments: deres udrulninger, deres pods' CPU og hukommelse og hændelserne fra de ReplicationControllers og pods, de kører.

**Advarsler om operatorer og opdateringer.** Siden **Anbefalinger** for en OpenShift-klynge tilbyder **Cluster Operator Unavailable**, **Cluster Operator Degraded** og **Cluster Update Failing**. Hver af dem er en logmonitor på de snapshots, agenten sender hvert `resourceSpecs.interval`. Den giver en advarsel, når to snapshots siger det, så en operator, der skifter et øjeblik under en opdatering, ikke udløser noget, og den lukker advarslen, når et snapshot siger, at problemet er overstået, aldrig fordi agenten holdt op med at sende.

**OpenShifts egne advarsler.** OpenShift leveres med Prometheus og Alertmanager og advarsler for sine operatorer, etcd og noder. For at oprette en hændelse i OneUptime for hver af dem skal du tilføje en webhook-modtager til OneUptime under **Administration → Cluster Settings → Configuration → Alertmanager** i webkonsollen, som [Prometheus Alertmanager](/docs/integrations/prometheus-alertmanager) beskriver.

**Traces fra din kode.** eBPF-instrumenteringen tracer HTTP, gRPC og SQL uden kodeændringer. For at sende traces fra OpenTelemetry-SDK'er eller fra Red Hat build of OpenTelemetry skal du pege deres OTLP-exporter mod OneUptime, som [OpenTelemetry](/docs/telemetry/open-telemetry) beskriver.

## Hvad der indsamles

| Kategori | Data |
| --- | --- |
| Nodemetrikker | CPU-, hukommelses-, filsystem- og netværksforbrug |
| Pod-metrikker | CPU, hukommelse, netværk og genstarter |
| Containermetrikker | CPU og hukommelse pr. container |
| Klyngemetrikker | Nodetilstande, allokerbare ressourcer, antal pods |
| Kubernetes-hændelser | Hver hændelse, Warning og Normal, fra hvert namespace og hver slags objekt: se [Kubernetes-hændelser](#kubernetes-hændelser) |
| Pod-logs | stdout og stderr fra hver container (gennem `hostPath` på standardklynger, gennem Kubernetes-API'et på Autopilot og Fargate) |
| OpenShift-objekter (OpenShift-presets) | ClusterOperators, ClusterVersion, Routes, DeploymentConfigs og Services: se [OpenShift](#openshift) |
| RBAC, tjenestekonti og NetworkPolicies | Roles, ClusterRoles og deres bindinger, ServiceAccounts og NetworkPolicies, kun med læseadgang, hver ændring, når den sker, og dem alle hvert `resourceSpecs.watchResyncInterval`, for at vurdere klyngens hærdning: se [Klyngehærdning](#klyngehærdning). Der læses aldrig en Secret |
| Applikationstraces (eBPF, slået fra som standard) | HTTP-, gRPC-, SQL- og Redis-spans fra hver pod, uden SDK og uden kodeændringer |
| HTTP RED-metrikker (eBPF) | `http.server.request.duration` samt størrelser på request- og response-bodies, pr. tjeneste |
| Servicegraf (eBPF) | Request-rate, latens og fejlkanter fra kalder til kaldt, som tegner servicekortet |
| Netværksflowmetrikker (eBPF) | TCP- og UDP-tællere for bytes og pakker fra pod til pod, med Kubernetes-metadata |
| TCP-statistik (eBPF) | Tællere for round-trip-tid, mislykkede forbindelser og retransmissioner pr. node |
| Workload-omkostninger (slået fra som standard) | Forbrug pr. namespace, workload og pod, med tomgang og effektivitet, også som metrikker at advare på, samt timeomkostninger for noder og volumener: se [Observability for Kubernetes-omkostninger](/docs/telemetry/kubernetes-cost) |

## Kubernetes-hændelser

Agenten sender hver Kubernetes-hændelse i klyngen til OneUptime: fra hvert namespace, også systemnamespaces som `kube-system` og `aks-istio-system`, om hver slags objekt, noder og autoscalere lige så vel som pods, Warning og Normal ens. Ingen indstilling i agenten filtrerer dem. Kubernetes gemmer en hændelse i omkring en time; OneUptime gemmer den som en log, så længe din [dataopbevaring](/docs/telemetry/data-retention) gemmer logs.

### Find advarsler

- Klyngens side **Begivenheder**, under **Telemetri**, viser alle hændelser med de nyeste først og åbner på advarslerne, når der er nogen: en `OOMKilling` på en node, en `BackOff` på en pod, en `FailedGetResourceMetric` på en HPA. Afgræns efter namespace, type eller årsag, og vælg et tidsrum for at se længere tilbage, end klyngen gemmer hændelser.
- Hver side for en node, pod, arbejdsbelastning, autoscaler, diskenhed og namespace har en fane **Begivenheder**, hvis navn viser antallet af advarsler. Fanen for en arbejdsbelastning indeholder hændelserne for dens pods, hvor crash-loops og mislykkede mounts rapporteres.
- Klyngens **Oversigt** viser de nyeste advarsler under **Seneste advarsler**, én linje for hver årsag og hvert objekt.

### Hvad en hændelse viser

| Kolonne | Hvad den viser |
| --- | --- |
| Begivenhed | Årsagen, Warning eller Normal, beskeden, og hvem der rapporterede den: `kernel-monitor` på en node, `kubelet`, `horizontal-pod-autoscaler` |
| Objekt | Hvad den handler om, med et link til dens side i OneUptime, og ved siden af navnet det namespace, hændelsen ligger i; en nodes hændelser ligger i `default`, som `kubectl get events` viser dem |
| Antal | Hvor mange gange den skete: en gentagelse øger antallet i stedet for at tilføje en række |
| Sidst set | Hvornår den sidst skete; hold markøren over for at se, hvornår den skete første gang |

På en skærm, der er smallere end 1024 pixels, viser kolonnen **Begivenhed** også **Antal** og **Sidst set**, som ikke har deres egne kolonner der.

### Søg i hændelser og få besked

Hver hændelse er også en log. En advarsel gemmes med alvorligheden **Advarsel**, og det, hændelsen siger, står i dens attributter:

| Attribut | Eksempel |
| --- | --- |
| `k8s.event.type` | `Warning` |
| `k8s.event.reason` | `OOMKilling` |
| `k8s.event.message` | `Memory cgroup out of memory: Killed process 318623 (MainThread)` |
| `k8s.event.count` | `2` |
| `k8s.event.reporting_controller` | `kernel-monitor` |
| `k8s.object.kind` | `Node` |
| `k8s.object.name` | `aks-userpool-11935137-vmss00000o` |
| `k8s.namespace.name` | `default` |

Søg i dem under **Protokoller**, eller drop dem, du ikke vil have, med et drop-filter. For at få besked, når en sker, skal du slå **Warning Events** til på klyngens side **Anbefalinger** eller vælge **Slå underretninger om advarsler til** nederst på dens side **Begivenheder**: en [logmonitor](/docs/monitor/logs-monitor) på klyngens Warning-begivenheder, der giver én advarsel for hvert objekt og hver årsag og lukker den, når der er gået 5 minutter uden en ny Warning-begivenhed om det. For kun at få besked om nogle årsager skal du føje `k8s.event.reason` til dens filter.

## Klyngehærdning

En klynges side **Overholdelse**, under **Sikkerhed**, vurderer selve klyngen efter fire rammer i sektionen **Klyngehærdning**. Den læser det, agenten allerede sender: klyngens pods og namespaces og, for CIS Benchmark og NSA/CISA-vejledningen, dens RBAC, tjenestekonti og NetworkPolicies. Med kube-bench slået til vurderer den også det, som kun noderne kan svare på: se [Kontroller for noder og kontrolplan](#kontroller-for-noder-og-kontrolplan). Klyngens menu viser siden, så snart agenten rapporterer klyngens pods, uanset om klyngen kører en database eller ej.

| Ramme | Hvad den vurderer |
| --- | --- |
| **Pod-sikkerhedsstandarder: Baseline** | Alle workloads, der kører på klyngen, i forhold til Baseline-politikken for klyngens Kubernetes-version: privilegerede containere, værtens namespaces, porte og stier, tilføjede funktioner og alle andre felter, som politikken nævner, læst fra hver pods specifikation |
| **Pod-sikkerhedsstandarder: Restricted** | De samme workloads, i forhold til Restricted-politikken: Baselines kontroller og kun de volumentyper, den tillader, kørsel som en anden bruger end root, ingen rettighedseskalering, en seccomp-profil og alle funktioner fjernet |
| **CIS Kubernetes Benchmark v2.0** | De 27 kontroller i afsnit 5, som Kubernetes-API'et kan svare på: bindinger, der giver cluster-admin, Secrets, `nodes/proxy` og de andre rettigheder, dens kontroller nævner, roller med jokertegn, standardtjenestekonti, Pod Security Admission eller en politikmotor i hvert namespace, NetworkPolicies, og hvad hver pod kører. Med kube-bench slået til også de kontroller for noder og kontrolplan, som den tjekker på noderne |
| **NSA/CISA Kubernetes Hardening Guide v1.2** | Vejledningens anbefalinger, som OneUptime kan læse: ikke-root-containere, uforanderlige filsystemer, ingen privilegerede containere eller værtens namespaces og ressourcegrænser på hver container, læst fra hver pods specifikation; en default-deny-NetworkPolicy i begge retninger i hvert namespace, der kører pods; mindste privilegium i RBAC; og, med kube-bench slået til, indstillingerne for TLS, autentificering, autorisering og audit for kontrolplanet og kubelets |

Hver rammes felt viser dens score, og hvor mange workloads den har evalueret, og hvor mange der ikke består den. Dens kontroller vises med dem, der fejler, først: hver siger, hvad den finder forkert, og hvordan det rettes, og angiver de workloads, roller, bindinger, tjenestekonti eller namespaces, der ikke består den, hver med et link til sin side, helt ned til containeren eller volumenet og feltet, for eksempel `securityContext.privileged`. Hvor Datasikkerhed scorer de databaser, der kører på klyngen, bliver de stående nedenunder, under **Databaser på denne klynge**.

Pod-sikkerhedsstandarderne vurderes efter klyngens egen Kubernetes-version: versionen af dens nyeste kubelet, dog højst den nyeste version, OneUptime kender. En kontrol, som en senere version har tilføjet, tæller først fra den version, og siden viser, hvilken version der er vurderet efter.

Uden kube-bench tjekker benchmarkens øvrige 104 kontroller nodernes filer og kubelet eller kontrolplanets flag, eller de kræver en persons gennemgang. Intet API kan svare på dem, så de vises under **Ikke vurderet her**, grupperet efter årsag, og tæller aldrig som bestået eller fejlet. På et administreret kontrolplan, som hos EKS, GKE eller AKS, siger siden, at de hører under udbyderens benchmark.

NSA/CISA-vejledningens anbefalinger, som intet af det, OneUptime læser, kan svare på, for eksempel scanning af images for sårbarheder eller kryptering af Secrets ved lagring, vises på samme måde under vejledningens egen **Ikke vurderet her**, hver med sit afsnit i vejledningen. En kontrol, hvis kilde klyngen ikke har sendt, for eksempel en kubelet-indstilling, før kube-bench kører, er *ikke evalueret* og tæller hverken som bestået eller fejlet.

### Kontroller for noder og kontrolplan

Benchmarkens kontroller for noder og kontrolplan, altså flagene for API-serveren, controller manageren, scheduleren, etcd og kubelet og tilladelserne på deres filer, kan kun læses på noderne. Med `compliance.nodeBenchmark.enabled` kører agenten [kube-bench](https://github.com/aquasecurity/kube-bench) dér hver sjette time, og siden vurderer hvert tjek, den udfører, som en kontrol i CIS Benchmark, der angiver hver node, der ikke består den, med de kontakter og den knap **Accepter**, som hver kontrol har. Den er slået fra som standard på grund af det, den kræver:

- Hver kørsels pod kører som root i nodens proces-namespace (`hostPID`), hvilket kube-bench kræver for at læse komponenternes kommandolinjer. Den er ikke privilegeret: den fjerner alle Linux-funktioner undtagen `DAC_OVERRIDE`, forbyder rettighedseskalering og kører på et skrivebeskyttet rodfilsystem.
- Den monterer nodens Kubernetes-mapper skrivebeskyttet: `/etc/kubernetes`, som på en node i kontrolplanet rummer klyngens CA-nøgle og `admin.conf`, og `/var/lib/kubelet`, som rummer volumenerne for hver pod på den node, deriblandt Secrets.
- Dens image er Aqua Securitys, ikke OneUptimes. Fastlås det til et digest med `compliance.nodeBenchmark.image.digest`, og spejl det med `compliance.nodeBenchmark.image.repository`.
- Dens tjenestekonto monterer intet token og er ikke bundet til nogen rolle, og en NetworkPolicy holder kube-benchs pods væk fra netværket. kube-bench skriver hvert tjeks nummer og resultat som sin containers afslutningsbesked, som agentens ressource-snapshots allerede sender.

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set compliance.nodeBenchmark.enabled=true
```

For at køre den nu i stedet for ved næste planlagte tidspunkt:

```bash
kubectl create job --from=cronjob/kubernetes-agent-kube-bench-workers kube-bench-now -n oneuptime-agent
```

kube-bench kører benchmarken for klyngens platform, valgt ud fra dens Kubernetes-version: CIS Amazon EKS Benchmark på EKS, CIS GKE Benchmark på GKE og den generiske benchmark andre steder. På AKS skal du tilføje `--set compliance.nodeBenchmark.benchmark=aks-1.8`; hvor en administreret klynge kørte den generiske benchmark, siger siden, hvilken du skal angive. På et administreret kontrolplan vurderer kube-bench worker-noderne, og kontrolplanets kontroller hører fortsat under udbyderen, da ingen pod kan læse dem. Den udelades på GKE Autopilot, EKS Fargate og OpenShift. Chartets README viser alle værdier, og hvad hver platforms benchmark lader stå ukendt.

**Noder læst af kube-bench** viser de noder, kube-bench sidst kørte på, med den benchmark, den kørte, hvornår, og hvorfor en kørsel ikke kunne fuldføres. De tjek, som dens benchmark markerer som manuelle, vises efter nummer under **Ikke vurderet her** til en persons gennemgang.

### Accepter et fund

**Accepter** på et fund, der fejler, spørger hvorfor og tæller derefter objektet som bestået for kontrollen, eller for alle rammens kontroller, indtil accepten udløber, eller du trækker den tilbage med **Tilbagekald**. Hver kontrol viser sine accepterede fund for sig, og **Accepterede fund** viser dem alle med, hvem der accepterede dem, hvornår og hvorfor.

Hvor en workload, der fejler, er agentens egen, dens node-collector, eBPF-instrumentering, profiler eller kube-bench, siger fundet det, hvorfor agenten har brug for det, kontrollen finder forkert, og hvilken værdi der fjerner det. **Accepter med denne begrundelse** åbner dialogen med den begrundelse allerede udfyldt, for alle rammens kontroller.

### Slå en ramme, en kontrol eller et namespace fra

Slå det fra, der ikke gælder for en klynge. Hver kontakt hører kun til den klynge og spørger hvorfor, og siden gemmer, hvem der slog den fra, hvornår og hvorfor:

- En rammes kontakt **Gælder her** holder klyngen uden for rammen. Rammen foldes så sammen under **Slået fra**, med sin kontakt til at slå den til igen.
- En kontrols kontakt holder den kontrol uden for klyngens score.
- Et namespaces kontakt, under hver ramme, holder alt i namespacet uden for den ramme, sådan som Pod Security Admission undtager et namespace.

### Eksportér en ramme

**Eksportér CSV** og **Eksportér JSON** downloader en rammes rapport: hver kontrol, om den består, hvad der ikke består den, og hvordan det rettes, hvad der ikke vurderes og hvorfor, og den Kubernetes-version, der blev vurderet efter. JSON-rapporten for CIS Benchmark indeholder også de noder, kube-bench læste.

### Hvad agenten læser til det

`resourceSpecs.compliance` (slået til som standard) læser Roles, ClusterRoles og deres bindinger, ServiceAccounts og NetworkPolicies med `get`, `list` og `watch` på dem og intet andet. Agenten overvåger dem, så hver ændring når OneUptime, når den sker, og læser dem alle igen hvert `resourceSpecs.watchResyncInterval`; med `resourceSpecs.watch=false` læser den dem i stedet hvert `resourceSpecs.interval`. Der læses aldrig en Secret: en ServiceAccount nævner kun sine token-Secrets ved navn, og OneUptime dropper endda navnene. Når det er slået fra (`--set resourceSpecs.compliance=false`), er benchmarkens kontroller for RBAC, tjenestekonti og NetworkPolicies *ikke evalueret*, og Pod-sikkerhedsstandarderne vurderes stadig ud fra klyngens pods.

### Agentens egne tilladelser

Agenten læser hver kubelet gennem de underressourcer, som kubelet knytter sine stier til ved autorisering: `nodes/stats` til dens statistik, `nodes/metrics` til cAdvisor og `nodes/pods` til en nodes podliste, som en kubelet tillader fra Kubernetes 1.33. `nodes/proxy` giver adgang til hele kubelet-API'et, og en binding, der giver den underressource, består ikke CIS 5.1.10, så agenten giver den kun der, hvor intet snævrere er nok:

| Værdi | Hvornår agenten giver `nodes/proxy` |
| --- | --- |
| `kubeletstats.nodesProxy` | `auto` (standarden) giver tilladelsen, så længe klyngen kører Kubernetes ældre end 1.36, hvor kubelets kan være ældre end 1.33 og kun lister en nodes pods med `nodes/proxy`. Sæt `false`, når hver node kører 1.33 eller nyere, eller `true` for kubelets med `KubeletFineGrainedAuthz` slået fra |
| `cost.prometheus.nodesProxy` | `auto` (standarden) giver tilladelsen kun med presettet `eks-fargate`, hvor ingen pod når en nodes kubelet, og omkostnings-Prometheus læser cAdvisor gennem API-serveren. Alle andre steder læser den hver nodes kubelet på port 10250 |

Hvor agentens egen binding ikke består 5.1.10, siger siden, at bindingen er agentens, hvorfor den giver `nodes/proxy`, og hvilken værdi der fjerner det.

På Amazon EKS-tilføjelsen, som ikke tager imod Helms `--set`, nævner siden i stedet tilføjelsens konfigurationsværdi: `{"kubeletstats": {"nodesProxy": false}}`, når hver node kører 1.33 eller nyere. Tilføjelsen har ingen `cost.prometheus.nodesProxy`: med presettet `eks-fargate` og omkostninger slået til fjerner kun `{"cost": {"enabled": false}}` `nodes/proxy`.

## Konfigurationsmuligheder

Hver mulighed nedenfor er en Helm-værdi. Sæt den ved installationen, eller på en installeret agent med `helm upgrade ... --reset-then-reuse-values --set <value>`.

### Opbevar indtagelsesnøglen i en Secret

`--set oneuptime.ingestionKey` (eller tidligere `--set oneuptime.apiKey`) holder nøglen i releasens værdier, som Helm gemmer med hver revision. For at holde den ude af dem skal du lægge nøglen i en Secret i agentens namespace, under `api-key`, og i stedet angive den Secret:

```bash
kubectl create secret generic oneuptime-ingestion-key \
  --namespace oneuptime-agent \
  --from-literal=api-key="YOUR_ONEUPTIME_API_KEY"
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --reset-then-reuse-values \
  --set oneuptime.ingestionKey="" \
  --set oneuptime.existingSecretName=oneuptime-ingestion-key
```

Alle agentens workloads læser derefter nøglen fra den Secret, og chartet opretter ingen egen Secret. Sæt `oneuptime.ingestionKey` (eller tidligere `oneuptime.apiKey`) eller `oneuptime.existingSecretName`, ikke begge: chartet afviser de to sammen. Den Secret kan komme fra alt, der skriver Secrets, såsom External Secrets Operator.

### Namespace-filtrering

`namespaceFilters.rules` anvender namespace-mønstre på fire områder, hvert for sig:

| Område | Hvor det filtrerer | Hvad det påvirker |
| --- | --- | --- |
| `podLogs` | Ved hostPath-filelog-receiveren eller API-log-taileren | Kun pods' stdout og stderr; Kubernetes-hændelser og audit-logs påvirkes ikke |
| `ebpfDiscovery` | Ved OBI's procesopdagelse | Både eBPF-traces og eBPF-metrikker fra matchende workloads |
| `metrics` | I collectoren, efter at Kubernetes-metadata er tilføjet | Metrikserier med namespace; node- og klyngeserier uden namespace beholdes |
| `traces` | I collectoren, efter at Kubernetes-metadata er tilføjet | Både eBPF-spans og spans, som applikationer sender over OTLP |

Et mønster matcher hele namespace-navnet og må bruge `*` (`team-*`). Har et område en `include`-regel, beholdes kun matchende namespaces for det område, og `exclude`-regler vinder altid. Standardreglen udelukker kun `kube-system` fra `podLogs` og `ebpfDiscovery`.

For at begrænse pod-logs og eBPF-opdagelse til nogle namespaces:

```bash
helm install kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --create-namespace \
  --set oneuptime.url="YOUR_ONEUPTIME_URL" \
  --set oneuptime.ingestionKey="<YOUR_INGESTION_KEY>" \
  --set clusterName="my-cluster" \
  --set-json 'namespaceFilters.rules=[{"action":"include","namespaces":["default","production","staging"],"scopes":["podLogs","ebpfDiscovery"]}]'
```

For at stoppe logs fra et støjende namespace og samtidig beholde dets eBPF-traces, servicekort og metrikker skal du begrænse udelukkelsen til `podLogs`:

```bash
  --set-json 'namespaceFilters.rules=[{"action":"exclude","namespaces":["kube-system"],"scopes":["podLogs","ebpfDiscovery"]},{"action":"exclude","namespaces":["noisy-*"],"scopes":["podLogs"]}]'
```

Regler for `podLogs` og `ebpfDiscovery` filtrerer ved kilden: udelukkede logfiler åbnes aldrig, og udelukkede workloads instrumenteres aldrig. Regler for `metrics` og `traces` virker senere, i collectoren, efter at namespacet er knyttet til dataene.

#### Filtrering af metrikker og traces efter namespace

Føj disse områder til en regel for også at filtrere metrikker eller spans med namespace:

```bash
  --set-json 'namespaceFilters.rules=[{"action":"exclude","namespaces":["kube-system","noisy-*"],"scopes":["podLogs","ebpfDiscovery","metrics","traces"]}]'
```

> [!NOTE]
> Metrikker på node- og klyngeniveau beholdes altid. Et namespace hører til en pod, ikke til en node, så serier som node-CPU, nodehukommelse og filsystemforbrug har intet at matche og droppes aldrig: en regel afgrænset til `metrics` beskærer serier pr. pod uden at skjule en node, der går i stykker.

Kubernetes-hændelser filtreres ikke efter namespace ved agenten: den sender dem alle, også dem fra systemnamespaces. For at droppe nogle skal du bruge **Protokoller → Indstillinger → Drop-filtre** i OneUptime, som kan matche en hændelses `k8s.namespace.name`.

### Spring en pods logs over

En pod, der selv sender sine logs over OTLP, skriver dem også til stdout, så agenten ville sende hver linje en gang til: uden dens trace-ID, med en alvorlighed gættet ud fra strømmen og under workloadens navn. Annotér pod-skabelonen for sådan en workload, så lader agenten dens stdout og stderr være i begge logtilstande:

```yaml
spec:
  template:
    metadata:
      annotations:
        oneuptime.com/pod-logs: "false"
```

Node-collectoren dropper podens poster, før de forlader noden, og log-taileren åbner ingen strøm for den. Kun værdien `"false"` tæller. Podens eBPF-traces, dens metrikker og Kubernetes-hændelserne om den påvirkes ikke.

OneUptimes Helm-chart annoterer sine egne pods på denne måde, mens `openTelemetryExporter` sender deres logs; sæt `openTelemetryExporter.skipAgentPodLogs` til `false` for at beholde agentens kopi. Output, som podens egen logger aldrig ser, såsom en runtimes nedbrudsmeddelelse, findes så kun i `kubectl logs`; agenten rapporterer stadig genstarten og dens årsag.

### Filtrering efter log-alvorlighed

`filters.logs.minSeverity` dropper pod-logposter under en alvorlighed, ved agenten, før noget sendes:

```bash
  --set filters.logs.minSeverity=WARN
```

Den accepterer `TRACE`, `DEBUG`, `INFO`, `WARN`, `ERROR` og `FATAL`. `WARN` beholder WARN, ERROR og FATAL og dropper INFO, DEBUG og TRACE; standarden (`""`) beholder alt. Den gælder i begge logtilstande (gennem collectoren i tilstanden `daemonset`, inde i log-taileren i tilstanden `api`), så et preset slår den aldrig fra bag din ryg.

Container-runtimes registrerer ingen alvorlighed, så agenten læser det niveau, hver linje nævner: et niveauord (`[ERROR]`, `WARN:`, `"level":"info"`, …), det første bogstav i en klog-linje (`I`, `W`, `E`, `F`), PostgreSQL's `LOG:` eller pinos `"level":30`. En undtagelses traceback eller en panic tæller som ERROR. Hvad der sker med en linje, der ikke nævner noget niveau, afhænger af logtilstanden, fordi de to tilstande ved forskellige ting:

| Tilstand | En linje uden niveau | Hvorfor |
| --- | --- | --- |
| `daemonset` | `stdout` tæller som INFO (droppes af en WARN-tærskel); `stderr` har ingen alvorlighed, vises som Uspecificeret og beholdes | Container-runtimen registrerer, hvilken strøm hver linje kom fra. stdout er et programs almindelige output, men programmer skriver deres diagnostik på alle niveauer til stderr, så en stderr-linje siger intet om sit niveau. |
| `api` | Beholdes altid | Kubernetes-API'et `pods/log` fletter stdout og stderr til én strøm uden markør pr. linje, så i stedet for at gætte beholder agenten linjen. |

Så tilstanden `api` dropper med vilje strengt mindre end tilstanden `daemonset`: den kan ikke skelne en stderr-linje, der ikke nævner noget niveau, såsom en `npm ERR!`, fra almindeligt output, og at slette den stille er netop den fejl, en tærskel skal beskytte dig mod. I hybridtilstand (`logs.windowsPods.enabled`) gælder begge rækker, efter nodens OS: Linux-pods følger `daemonset`, Windows-pods `api`.

Hændelser over flere linjer samles igen før filtreringen i begge tilstande, så en Java-stack trace bedømmes ud fra sin første linje og beholdes eller droppes som helhed.

> [!IMPORTANT]
> Kubernetes-hændelser og ressourcespecifikationer filtreres aldrig af dette. De ankommer fra Kubernetes-API'et uden egen alvorlighed, så en tærskel ville slette hele feedet, inklusive de advarsler `FailedScheduling`, `BackOff` og `OOMKilling`, du mest vil have. De er få og værdifulde, så agenten sender dem altid; for at tynde dem ud skal du bruge **Protokoller → Indstillinger → Drop-filtre** i OneUptime.

### Læsning af dit eget logformat

Agenten læser niveauerne i de formater, de fleste programmer skriver. Til et format, den ikke læser, såsom et internt, tilføjer du dine egne collector-operatorer med `logs.extraOperators`. De kører på hver pod-loglinje i tilstanden `daemonset`, efter at agenten har samlet linjen igen og læst dens pod og strøm, og før den læser linjens niveau.

For at sætte en linjes niveau skal du skrive det til `attributes.severity_text` som et ord, agenten læser, såsom `ERROR`, `warn`, `critical` eller et klog-bogstav. Agenten læser det før nogen af sine egne læsere og gemmer det, som OneUptime gemmer det ord alle andre steder. Send derefter linjen videre til `severity-router`, agentens første trin, eller lad den fortsætte til din næste operator.

Til linjer som `<<E>> payment failed` og `SEV1 checkout is down`:

```yaml
logs:
  extraOperators:
    # The letter is the level: D I W E F, which the agent reads.
    - type: regex_parser
      id: inhouse-level
      if: 'body matches "^<<[DIWEF]>> "'
      regex: '^<<(?P<severity_text>[DIWEF])>> '
    # SEV1 and SEV2 are words the agent does not read: name the level.
    - type: router
      id: sev-route
      routes:
        - output: sev-fatal
          expr: 'body matches "^SEV1 "'
        - output: sev-error
          expr: 'body matches "^SEV2 "'
      default: severity-router
    - type: add
      id: sev-fatal
      field: attributes.severity_text
      value: FATAL
      output: severity-router
    - type: add
      id: sev-error
      field: attributes.severity_text
      value: ERROR
      output: severity-router
```

Chartet kontrollerer operatorerne, når du installerer eller opgraderer. En værdi, collectoren ville afvise, får `helm install` til at fejle med en meddelelse, der navngiver operatoren, i stedet for at efterlade et DaemonSet, der bliver ved med at genstarte: en type, som collectoren i `image.tag` ikke har, en indstilling, typen kræver, et felt, et id, der allerede er taget, et `output`, der ikke peger på noget, et regex eller en streng i et udtryk. I en streng i et udtryk skrives et regex' backslash to gange, som i `"^\\d+ "`, eller regexet sættes i en rå streng mellem backticks. Resten af et udtryk kompileres af collectoren, når den starter.

Chartet afviser også tre slags operatorer, som collectoren ville køre, og siger hvorfor:

- En, der selv sætter linjens alvorlighed, såsom en `severity_parser`, en `syslog_parser` eller en parsers `severity`-blok. Agenten læser hver linjes niveau efter dine operatorer og ville overskrive den, så skriv i stedet niveauet til `attributes.severity_text`.
- En router uden `default` eller en rute uden `output`. De linjer, den ikke giver videre til nogen operator, droppes.
- Parseren `container`. Agenten har allerede læst container-runtimens format, så dine operatorer ser programmets egen linje.

`logs.extraOperators` kræver tilstanden `daemonset`. Log-taileren i tilstanden `api` kører ingen collector-operatorer, så chartet afviser indstillingen der, og Windows-pods i en hybridinstallation (`logs.windowsPods.enabled`) får den ikke.

### Inkludering eller udelukkelse af metrikker efter navn

`filters.metrics` bestemmer, hvilke metrikker der forlader klyngen, på tværs af alle receivers.

Drop nogle få støjende metrikker (en denylist, som regel det, du vil have):

```bash
  --set-json 'filters.metrics.exclude=["k8s.pod.network.errors","k8s.node.network.errors"]'
```

Send kun et fast sæt (en tilladelsesliste: alt andet droppes):

```bash
  --set-json 'filters.metrics.include=["k8s.pod.cpu.utilization","k8s.pod.memory.usage"]'
```

Match efter mønster i stedet for efter nøjagtigt navn:

```bash
  --set filters.metrics.matchType=regexp \
  --set-json 'filters.metrics.exclude=["^container_network_"]'
```

| Nøgle | Betydning |
| --- | --- |
| `filters.metrics.exclude` | Metriknavne, der skal droppes. Anvendes efter `include`, så en udelukkelse vinder altid. |
| `filters.metrics.include` | Når den ikke er tom, sendes kun disse metrikker. |
| `filters.metrics.matchType` | `strict` (det nøjagtige navn, standarden) eller `regexp` (RE2, uforankret). |

- `regexp` er uforankret: `system.cpu` matcher også `system.cpu.time`. Forankr det (`^system\.cpu$`), når du mener præcis én metrik.
- RE2 har intet lookahead, så `^(?!container_)` kompilerer ikke. Udtryk "alt undtagen" med `include`, ikke med et negativt mønster.
- `include` gælder for alle receivers på én gang. En tilladelsesliste, der glemmer en metrik, fjerner stille de monitorer, der bygger på den, så foretræk `exclude`, medmindre du vil have et lukket sæt.
- Brug `--set-json` (eller en values-fil) til lister: et almindeligt `--set` erstatter en liste i stedet for at føje til den.

> [!WARNING]
> Test et mønster, før du ruller det ud. Collectoren kompilerer mønstre, når den starter, så et ugyldigt opfører sig ikke stille forkert: collectoren nægter at starte og genstarter i ring, og den collectors logs forsvinder sammen med dens metrikker. Helm kan ikke kompilere RE2, så `helm upgrade` accepterer et dårligt mønster uden at klage.

### Trace-sampling

Filtrene ovenfor fjerner en kategori af telemetri: et namespace, en alvorlighed, et metriknavn. Sampling beholder hver kategori og tynder i stedet bestanden ud. Sæt `sampling.traces.percentage` til den andel af traces, der skal beholdes:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set sampling.traces.percentage=10
```

Det beholder ét trace ud af ti og dropper de andre ni ved agenten, før de forlader din klynge.

- **Du får hele traces, ikke brudstykker.** Beslutningen er en hash af trace-id'et, ikke et møntkast pr. span, så alle spans i et trace beholdes eller droppes sammen, og de traces, der overlever, kan læses fra ende til anden.
- **Dine metrikbaserede monitorer rykker sig ikke.** OBI beregner eBPF RED-metrikkerne (request-rate, fejlrate, varighed) ud fra hver request, og de går gennem metrics-pipelinen, som sampleren ikke sidder i. Ved 10% får du en tiendedel af dine traces og nøjagtig rate, fejl og latens.
- **Dine spanbaserede monitorer gør.** Alt, hvad OneUptime tæller ud fra selve spans, falder med raten: se advarslen nedenfor.

| Nøgle | Betydning |
| --- | --- |
| `sampling.traces.percentage` | Procentdelen af traces, der skal beholdes, 0 til 100. Standard `100` (behold alt). |
| `sampling.traces.hashSeed` | Seed for trace-id-hashen. Standard `22`. |

- `0` beholder slet ingen traces. Det er en rate, ikke en afbryder: det sletter hvert trace, mens eBPF-DaemonSettet bliver ved med at køre og koste dig. For ingen traces skal du bruge `ebpf.enabled=false`; for ingen traces, men RED-metrikkerne og servicekortet, skal du lade eBPF være slået til og sætte `0` med vilje.
- Det gælder kun, når `ebpf.enabled` er slået til: ellers er der ingen traces-pipeline, og værdien gør intet.
- Det sampler kun traces. Der er med vilje intet `sampling.logs` eller `sampling.metrics`: se bemærkningen nedenfor.
- Brøker kræver `--set-json`, og de har en bundgrænse. `--set sampling.traces.percentage=0.5` fejler, fordi Helm læser `0.5` som en streng: brug `--set-json 'sampling.traces.percentage=0.5'` eller en values-fil. Under omkring `0.0061` rundes raten ned til nul og opfører sig nøjagtig som `0`, uden fejl; `0.01` (én ud af ti tusind) er den mindste værdi, der gør, hvad den siger.
- Flere klynger virker som standard. To agenter beholder kun det samme trace, hvis de er enige om både `hashSeed` og `percentage`, og begge har som standard de samme værdier overalt, så et trace, der krydser to klynger, overlever helt. Skift kun `hashSeed` for at gøre to samplingniveauer uafhængige: med samme seed beholder en lavere rate en delmængde af den højere rates traces.
- Pod-logs samples aldrig, så med `ebpf.logToTraceCorrelation: true` bærer hver logpost stadig et trace-id, mens kun den beholdte andel af disse traces findes. Omkring (100 − `percentage`)% af logposterne linker så til et trace, der ikke findes; at følge et trace til dets logs påvirkes ikke.

> [!WARNING]
> Juster dine spanbaserede monitorer, når du sætter dette. Sampling reducerer de spans, der når OneUptime, så alt, hvad der tæller dem, tæller mindre: en monitor af typen **Spor** på `Span Count` og en monitor af typen **Undtagelser** på `Exception Count` ser omkring `percentage`% af gårsdagens mængde. En tærskel, der er indstillet på usamplet trafik, bliver stille ikke længere overskredet: monitoren fejler ikke, den bliver bare tavs. Divider disse tærskler med samme faktor; raten gælder for hele klyngen, så ingen tjeneste kan undtages. Fejlgruppering forringes mere end lineært: en almindelig undtagelse vises stadig, men en sjælden enlig undtagelse forsvinder snarere helt, end den vises en tiendedel så ofte.

> [!NOTE]
> Hvorfor der ikke er nogen sampling af logs eller metrikker: collectorens sampler kan slet ikke sample metrikker. Den kan sample logs, men den henter sin tilfældighed fra trace-id'et, som pod-logs ikke har, så hver logpost ville hashe ens, og en lograte ville beholde alt eller slette alt afhængigt af seedet. I stedet for at tilbyde en indstilling, der stille sletter dine logs, tilbyder chartet ingen. Tynd logs ud med [Filtrering efter log-alvorlighed](#filtrering-efter-log-alvorlighed) og [Namespace-filtrering](#namespace-filtrering), som er præcise om, hvad de fjerner.

### Slå logindsamling fra

Hvis du ikke har brug for pod-logs:

```bash
helm install kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --create-namespace \
  --set oneuptime.url="YOUR_ONEUPTIME_URL" \
  --set oneuptime.ingestionKey="<YOUR_INGESTION_KEY>" \
  --set clusterName="my-cluster" \
  --set logs.enabled=false
```

Dine metrikker påvirkes ikke: node-collectoren bliver ved med at køre for dem og holder kun op med at læse pod-logs. Logbaserede advarsler stopper, og intet andet gør.

### Gennemtving en bestemt logindsamlingstilstand

`logs.mode` tilsidesætter presettets valg og vinder altid over det:

- `logs.mode=daemonset`: hostPath-DaemonSettet (laveste overhead; kræver `hostPath`).
- `logs.mode=api`: Deployment'et med Kubernetes-API-log-taileren (virker på enhver klynge).
- `logs.mode=disabled`: ingen pod-logs.

Tilstanden bestemmer kun, hvor pod-logs kommer fra: nodemetrikker indsamles under alle omstændigheder, så `api` og `disabled` beholder dine kubelet-, cAdvisor- og værtsmetrikker. Undtagelsen er platformen: EKS Fargate kan slet ikke planlægge DaemonSets, så den har ingen node-collector og ingen node-, pod- eller containermetrikker. GKE Autopilot kører node-collectoren, men blokerer `hostPath`, så den indsamler kubelet-metrikker uden dem fra `hostmetrics` (disk-I/O, inodes, NIC-fejl), som læser værtens `/proc` og `/sys`.

På klynger med Windows-nodepuljer dækker tilstanden `daemonset` kun Linux-noderne, fordi alle agentens images kun er til Linux. Tilføj `--set logs.windowsPods.enabled=true` for at køre API-log-taileren ved siden af den, kun for pods på Windows-noder: Linux-pods beholder den lokale filfølgning på noden, og de to sender aldrig den samme linje to gange. Taileren kører fra imaget `oneuptime/agent`, som overholder begrænsningen, og chartet afviser værdier, der stadig nævner imaget `kubernetes-log-tailer`, som det erstattede.

### Slå overvågning af kontrolplanet til

Klyngens side **Kontrolplan** viser grafer for etcd, API-serveren, scheduleren og controller manageren. Slå `controlPlane.enabled` til, så læser agenten API-serveren, hvor den svarer inde i enhver klynge, `https://kubernetes.default.svc:443/metrics`, med sin serviceaccounts token:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --reset-then-reuse-values \
  --set controlPlane.enabled=true \
  --set "controlPlane.apiServer.endpoints={https://kubernetes.default.svc:443/metrics}"
```

Den adresse er chartets standard for `controlPlane.apiServer.endpoints`; at sætte den alligevel flytter også en release, der har beholdt et ældre charts `localhost`-standard.

etcd, scheduleren og controller manageren kører på kontrolplanets noder, og scrapet kører i agentens pod, som ikke har noget værtsnetværk: `localhost` er dér selve poden. Derfor er `controlPlane.etcd.endpoints`, `controlPlane.scheduler.endpoints` og `controlPlane.controllerManager.endpoints` tomme, indtil du angiver hver nodes adresse, og en komponent uden endpoints scrapes ikke:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --reset-then-reuse-values \
  --set controlPlane.enabled=true \
  --set "controlPlane.scheduler.endpoints={https://10.0.0.10:10259/metrics}" \
  --set "controlPlane.controllerManager.endpoints={https://10.0.0.10:10257/metrics}" \
  --set "controlPlane.etcd.endpoints={http://10.0.0.10:2381/metrics}"
```

Et endpoint scrapes over HTTPS med serviceaccountens token, medmindre det begynder med `http://`; så scrapes det over almindelig HTTP. En komponents endpoints deler ét skema. Hvor en komponent ikke kan nås på sine endpoints, fejler dens scrape ved hvert interval: collectoren logger en scrape-fejl og rapporterer målet som nede, og intet andet ændres.

- **Scheduleren** (`10259`) og **controller manageren** (`10257`) serverer HTTPS og accepterer tokenet, men kubeadm binder dem til `127.0.0.1` på kontrolplanets noder: de kræver en `--bind-address`, som agentens pod kan nå.
- **etcd** serverer sine metrikker over almindelig HTTP på `2381` (kubeadms `--listen-metrics-urls`, bundet til `127.0.0.1`, indtil du tilføjer nodens adresse), som ovenfor. Dens klientport, `2379`, serverer HTTPS og beder om et klientcertifikat: læg et i en Secret i agentens namespace under nøglerne `ca.crt`, `tls.crt` og `tls.key`, og angiv den i `controlPlane.etcd.clientCertSecret`. På en kubeadm-kontrolplannode kan health check-klientens certifikat bruges:

```bash
kubectl -n oneuptime-agent create secret generic etcd-client-cert \
  --from-file=ca.crt=/etc/kubernetes/pki/etcd/ca.crt \
  --from-file=tls.crt=/etc/kubernetes/pki/etcd/healthcheck-client.crt \
  --from-file=tls.key=/etc/kubernetes/pki/etcd/healthcheck-client.key
```

**På OpenShift** er `--set controlPlane.enabled=true` nok til scheduleren og controller manageren, på begge OpenShift-presets. OpenShift kører flere replikaer af hver bag en Service, så agenten finder hver replika i Servicens EndpointSlices og scraper den for sig, med sin tjenestekontos token. `controlPlane.scheduler.endpoints` og `controlPlane.controllerManager.endpoints` har stadig forrang, når du sætter dem. etcd beder om et klientcertifikat, så det bliver først scrapet, når `controlPlane.etcd.clientCertSecret` navngiver en Secret, der indeholder et. OpenShifts overvågning har et: kopiér det som cluster-admin til en Secret med de tre nøgler, chartet læser:

```bash
oc extract secret/etcd-metric-client --namespace openshift-etcd-operator --to=etcd-cert --confirm
oc extract configmap/etcd-metric-serving-ca --namespace openshift-etcd-operator --to=etcd-cert --confirm
oc create secret generic etcd-client-cert \
  --namespace oneuptime-agent \
  --from-file=ca.crt=etcd-cert/ca-bundle.crt \
  --from-file=tls.crt=etcd-cert/tls.crt \
  --from-file=tls.key=etcd-cert/tls.key
rm -r etcd-cert
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --reset-then-reuse-values \
  --set controlPlane.enabled=true \
  --set controlPlane.etcd.clientCertSecret=etcd-client-cert
```

Kopien følger ikke OpenShifts rotation af certifikatet, så kør disse kommandoer igen, når etcd's metrikker stopper. Et hostet control plane (ROSA med HCP, HyperShift) kører disse komponenter uden for klyngen: agenten finder ingen af dem, og de faner forbliver tomme der.

Administrerede Kubernetes-tjenester (EKS, GKE, AKS) eksponerer ikke etcd, scheduleren eller controller manageren, så de faner forbliver tomme der. Indtil en fanes metrikker ankommer, viser siden **Kontrolplan** i stedet for dens grafer, hvad der skal sættes, med kommandoen til at kopiere.

### Slå CoreDNS-metrikker til

Fanen **CoreDNS** på siden **Kontrolplan** viser grafer for DNS-forespørgsler, latens, cachen og videresendelse. Indsamlingen af dem er slået fra som standard:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --reset-then-reuse-values \
  --set coreDns.enabled=true
```

Agenten scraper port `9153` på de pods, der har etiketten `k8s-app=kube-dns` i `kube-system`, som er sådan CoreDNS kører på kubeadm-klynger, EKS og AKS. Kører din et andet sted, så sæt også `coreDns.namespace`, `coreDns.service` (etiketten `k8s-app`) og `coreDns.port`. GKE kører kube-dns (dnsmasq) eller Cloud DNS i stedet for CoreDNS, så fanen forbliver tom der.

### Slå service mesh-metrikker til

Klyngens side **Service Mesh** viser grafer for Istio og Linkerd. Agenten scraper ét mesh, det, som `serviceMesh.provider` navngiver (`istio` eller `linkerd`):

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --reset-then-reuse-values \
  --set serviceMesh.enabled=true \
  --set serviceMesh.provider=istio
```

For Istio læser den Envoy-statistikken for hver `istio-proxy`-sidecar (port `15090`); for Linkerd admin-porten på hver `linkerd-proxy`. Intet meshs kontrolplan scrapes: istiod (kortet **Pilot**) og Linkerds komponenter identity, destination og proxy-injector (kortet **Kontrolplan**) serverer deres metrikker på deres egne admin-porte, så de kort siger det i stedet for at vise grafer. Af hver sidecar beholder den kun de metrikker, som siden viser i grafer, og anmodningslatensens buckets til percentiler, hvert 30. sekund: en sidecar leverer hundredvis af serier, og hver pod i meshet har en. Tilføj deres navne til `serviceMesh.istio.metricsAllowlist` eller `serviceMesh.linkerd.metricsAllowlist` for at beholde flere, eller sæt listen til `[]` for at beholde dem alle.

### Metrikker, som agenten ikke indsamler

Nogle grafer viser metrikker, som agenten ikke har et scrape til: **kube-proxy** på siden **Kontrolplan**; **Cilium** (med Hubble) på siden **Service Mesh**; og på fanerne Istio og Linkerd meshenes egne kontrolplaner (**istiod** og Linkerds komponenter identity, destination og proxy-injector). De udfyldes, når disse metrikker når OneUptime på anden vis, for eksempel fra din egen [OpenTelemetry Collector](/docs/telemetry/open-telemetry), der scraper dem, med ressourceattributten `k8s.cluster.name` sat til klyngens navn (agentens `clusterName`). Klynger, der kører uden kube-proxy, har slet ingen kube-proxy-metrikker.

### Slå omkostningsobservability til

Omkostningsobservability er slået fra som standard. Når den er slået til, viser klyngens oversigt og dens side **Omkostninger**, hvad hvert namespace, hver workload og hver pod koster, med tomgangskapacitet og hvor meget af hver request der bruges, og omkostningsmetrikkerne kan vises i grafer og bruges til advarsler. `cost.enabled=auto` og `profile=full` slår den også til, undtagen med presets `gke-autopilot` og `eks-fargate`, som fakturerer hver pod efter dens requests. Slå den til med én opgradering:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --reset-then-reuse-values \
  --set cost.enabled=true
```

Det alene er en komplet installation: chartet medbringer open source-motoren [OpenCost](https://opencost.io) (med den lille Prometheus, den har brug for) og prissætter dine noder og volumener ud fra din cloududbyders offentlige listepriser uden legitimationsoplysninger. Det tilføjer tre små pods, og de første omkostninger vises efter den første afsluttede time. For at slå omkostningsobservability fra skal du sætte `--set cost.enabled=false` på samme måde. Kører du allerede Kubecost eller OpenCost? Omkostningsagenten finder den og læser den i stedet for den medfølgende; tilføj `--set cost.engine.url=auto` for ikke at medbringe en ekstra motor. On-prem-klynger kan sætte en pristabel med `cost.opencost.customPricing`. Den fulde vejledning, med on-prem-priser og fejlfinding, er [Observability for Kubernetes-omkostninger](/docs/telemetry/kubernetes-cost).

### Automatisk tagging med projektetiketter

Hver ressourceattribut, der starter med `oneuptime.label.`, bliver en projektetiket, knyttet til klyngen og til de tjenester og værter, som denne agent rapporterer: `oneuptime.label.<dimension>=<value>` er etiketten `<dimension>:<value>`. Angiv etiketter ved installationen med `--set oneuptime.labels.<key>=<value>`:

```bash
helm install kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --create-namespace \
  --set oneuptime.url="YOUR_ONEUPTIME_URL" \
  --set oneuptime.ingestionKey="<YOUR_INGESTION_KEY>" \
  --set clusterName="prod" \
  --set oneuptime.labels.team=payments \
  --set oneuptime.labels.env=production \
  --set oneuptime.labels.region=us-east-1
```

Eller hold dem i en values-fil:

```yaml title="values.yaml"
oneuptime:
  url: YOUR_ONEUPTIME_URL
  apiKey: YOUR_ONEUPTIME_API_KEY
  labels:
    team: payments
    env: production
    region: us-east-1
clusterName: prod
```

Etiketter matches uden skelnen mellem store og små bogstaver, så en eksisterende etiket `Production`, som du har oprettet manuelt, genbruges i stedet for at blive duplikeret, og etiketter, der er tilføjet i OneUptime, fjernes aldrig af agenten. En klynge giver højst 100 etiketter, og flere udelades.

## Applikationstraces og HTTP-metrikker via eBPF (slået fra som standard)

Med `ebpf.enabled=true` (eller `profile=full`) kører chartet et DaemonSet med [OpenTelemetry eBPF Instrumentation (OBI)](https://opentelemetry.io/docs/zero-code/obi/) på hver node. Det indlæser eBPF-programmer i kernen og opfanger HTTP- og HTTPS-, gRPC-, SQL- og Redis-trafikken fra hver understøttet runtime (Go, .NET, Java, Node.js, Python, Ruby, Rust), uden SDK og uden sidecar. Traces og request-metrikker flyder derefter gennem collectoren i klyngen til OneUptime.

Det kræver Linux-kerne 5.8 eller nyere med BTF (standard på Debian 11+, Ubuntu 20.10+, Fedora 34+, RHEL og Stream 9+), og dets DaemonSet kører privilegeret, fordi indlæsning af eBPF-programmer kræver det.

### Sådan ser eBPF-traces ud

eBPF ser netværkskald, ikke din kode, så et trace bygges ud fra de requests, en tjeneste håndterer, og de kald, den foretager, mens den håndterer dem:

- **En request og dens kald udgør ét trace.** Requesten ind i en tjeneste er rod-spannet, navngivet `<METHOD> <route>`, og de HTTP-, gRPC-, SQL- og Redis-kald, tjenesten foretager, mens den håndterer den, er dens børn. (For Node.js afhænger det af OBI's Node.js-agent, som chartet slår til med `ebpf.nodejs.enabled`.) Kald, som samtidige requests sender ned ad én delt forbindelse, typisk for Redis-klienter, kan ikke altid skelnes, så nogle af dem placeres ikke i deres requests trace.
- **Et kald til en tjeneste på en anden node slutter sig til kalderens trace** gennem kontekstpropagering, som er slået til som standard og beskrevet nedenfor. Med den slået fra starter et sådant kald et nyt trace, medmindre et OpenTelemetry-SDK bærer trace-konteksten over. Når begge ender kører på den samme node, ser OBI begge og forbinder dem selv.
- **Arbejde, som ingen request startede, står alene.** En kø-worker, der poller Redis, eller et cron-job har ingen request, som dets kald kan høre til.
- **Databaseservere står som regel alene.** Databasers wire-protokoller bærer ingen trace-kontekst, så medmindre kalderen kører på samme node, er det span, OBI registrerer inde i en databaseserver for hver kommando, et trace med ét span.

Disse enlige databasekald ankommer som traces med ét span, navngivet efter en bar kommando (`set`, `evalsha`, `SELECT`), og på en travl klynge kan de udgøre det meste af det, OBI opfanger. Som standard dropper agenten dem, før de forlader klyngen: en databaseservers eget span, som altid dublerer kalderens (`ebpf.dropDatabaseServerSpans=true`), og et applikationskald, der ikke hører til noget trace (`ebpf.dropUnlinkedDatabaseCalls=true`). En applikations databasekald inde i en requests trace beholdes, spans, som dine applikationer sender fra deres egne SDK'er, røres aldrig, og databasemetrikkerne tæller stadig hver kommando.

Én afvejning: OneUptime opdager databaser, og tegner dem på servicekortet, ud fra databaseklient-spans. En database, som kun baggrundsarbejde taler med (en workers kø, et cron-jobs warehouse), opdages så ikke længere ud fra traces og vises på servicekortet som et fjernt endpoint. Dens metrikker påvirkes ikke. Sæt `ebpf.dropUnlinkedDatabaseCalls=false` for at beholde de spans.

En databaseproxy eller connection pooler, som PgBouncer, ProxySQL eller mongos, er både databaseserver og klient: OBI registrerer et serverspan for hver kommando, som en applikation sender til den, og et klientspan, under det serverspan, for den kommando, som den sender videre. Da serverspannet droppes, dropper agenten som standard også alle databasespans fra en proxy (`ebpf.dropDatabaseProxySpans=true`), så ingen af dem ankommer og peger på et manglende overordnet span; applikationens eget kald bærer allerede kommandoen og dens latens, og proxyens databasemetrikker beholdes. Agenten genkender en proxy på dens container-, tjeneste- eller arbejdsbelastningsnavn ud fra listen i `ebpf.databaseProxyNames`; tilføj navnet på din egen pooler dér. Sæt `ebpf.dropDatabaseProxySpans=false` for i stedet at beholde proxyens led: inde i en requests trace ser du så kaldet, proxyen og databasen bag den, overalt hvor OBI knytter proxyens side af forbindelsen til kaldet (på tværs af noder kræver det `ebpf.contextPropagationMode` `tcp` eller `all`).

Baggrundsarbejdes HTTP- og gRPC-kald (en worker, der forespørger ClickHouse over HTTP, en controller, der fornyer sit Kubernetes-lease) ankommer også som traces med ét span (`PUT /apis/*/...`; OneUptime navngiver et ClickHouse-kald over HTTP efter dets kommando, for eksempel `INSERT LogItemV3`, og viser det som et databasekald). Sæt `ebpf.dropUnlinkedClientCalls=true` for også at droppe dem, sammen med kald, som OBI ikke kunne placere i deres requests trace, og som ser ens ud; database-, messaging- og GenAI-kald (MCP inklusive) droppes aldrig af den. Den er slået fra som standard, fordi den koster data: når den kaldte tjeneste kører på samme node, knytter OBI den request, den håndterede, under kaldet, så kaldet er roden af det trace, og at droppe det efterlader tracet uden rod. Med `ebpf.contextPropagation` slået til sker det på enhver node og også for en tjeneste med sit eget OpenTelemetry-SDK. Servicekortet læser også disse kald: en afhængighed, som kun baggrundsarbejde kalder, tegnes så alene ud fra OBI's servicegrafmetrikker, og en kant, der også ses inde i requests, tæller kun de kald. En tjenestes oversigt tæller dens spans, så en worker eller sonde, hvis spans for det meste er sådanne kald, viser langt færre requests, med en fejlrate og p95-latens over de tilbageværende spans. OBI's klient-request-metrikker tæller stadig hvert kald.

Hver proces rapporteres under en tjeneste, der i denne rækkefølge navngives af en `OTEL_SERVICE_NAME` i dens container, en pod-annotation `resource.opentelemetry.io/service.name`, etiketten `app.kubernetes.io/instance` på dens pod, etiketten `app.kubernetes.io/name` eller dens Deployment, StatefulSet eller DaemonSet. Helm sætter `app.kubernetes.io/instance` til release-navnet på hver pod i en release, også pods fra dens subcharts, så alle komponenterne i én umbrella-release kan dele én tjeneste. Sæt `ebpf.serviceNameLabels` til `["app.kubernetes.io/name", "app.kubernetes.io/instance"]` for i stedet at navngive dem efter komponenten; tjenester, som den gælder for, omdøbes.

På en selvhostet OneUptime skal du opgradere serveren før agenten: den eBPF-tracer, som dette chart kører (OBI v0.14), navngiver kaldte tjenester og rapporterer message brokeres egne spans på måder, som ældre OneUptime-servere ikke læser.

Navne kommer fra trafikken. HTTP-spans bruger appens route-skabelon, når OBI kan læse den, og ellers et mønster lavet ud fra URL'en med id-lignende segmenter erstattet af `*`; sæt `ebpf.routes.patterns` for selv at navngive dem. OBI læser route-skabelonerne fra apps i Go (net/http, Gorilla mux, Gin), Java (Spring, JAX-RS), Node.js (Express, Fastify, Koa, NestJS, Next.js), Python (Django, FastAPI, Flask), Ruby (Rails), .NET (attribut-routes i ASP.NET Core) og PHP (Symfony, Laravel, Slim). Navne på applikationsniveau såsom `OrderService.charge` findes kun i kode og kræver et OpenTelemetry-SDK.

Hvis en app allerede eksporterer traces med et OpenTelemetry-SDK, bemærker OBI det og holder op med at sende eBPF-traces for den, så den ikke traces to gange (`ebpf.excludeOtelInstrumentedServices=true`, OBI's standard). Sæt den til `false`, hvis det SDK rapporterer til et andet projekt, og du også vil have eBPF-traces for appen i dette.

### Slå eBPF-autoinstrumentering til

eBPF er slået fra som standard. Slå det til med opgraderingen nedenfor, undtagen når:

- Du installerer på **GKE Autopilot** eller **EKS Fargate**: de platforme afviser privilegerede pods, så `preset=gke-autopilot` og `preset=eks-fargate` udelader allerede eBPF for dig, og profileren med det. `preset=openshift-restricted` gør det samme på OpenShift.
- Noderne kører en kerne ældre end 5.8 uden BTF-backports.
- Du allerede sender traces fra OpenTelemetry-SDK'er i hver app og heller ikke vil have eBPF-metrikkerne. (Alene for traces behøver du ikke: OBI holder op med at sende eBPF-traces for en app, som den ser eksportere sine egne, som ovenfor.)

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --reset-then-reuse-values \
  --set ebpf.enabled=true
```

### Slå enkelte signalfamilier til og fra

Alle er slået til som standard undtagen én. Slå enhver fra med `--set ebpf.features.<name>=false`:

| `ebpf.features.*` | Standard | Hvad den tilføjer |
| --- | --- | --- |
| `httpMetrics` | til | HTTP- og gRPC-RED-metrikker (request-rate, latens, fejl) pr. tjeneste |
| `spanMetrics` | til | Antal span-kald og varighed (`traces.span.metrics.*`) |
| `serviceGraph` | til | Kantmetrikker fra kalder til kaldt, som tegner servicekortet |
| `networkMetrics` | til | TCP- og UDP-flowtællere fra pod til pod |
| `networkInterZoneMetrics` | fra | Varianten af netværksmetrikkerne på tværs af zoner (fordobler deres kardinalitet) |
| `tcpStats` | til | Tællere for TCP-round-trip-tid, mislykkede forbindelser og retransmissioner pr. node |

Propagering af trace-kontekst på tværs af tjenester, hvor OBI indsætter en W3C-`traceparent`, så en request fra pod A til pod B vises som ét trace uden SDK nogen steder, er slået til som standard. Slå den fra med `--set ebpf.contextPropagation=false`. Den kræver ingen kerne ud over det, resten af agenten kræver, og ingen kerneversion gør den virkningsløs.

Indsættelse af headeren betyder omskrivning af trafik, der allerede er undervejs: HTTP-requests i klartekst udvides på stedet i kernen, mens TLS og rå TCP får tilføjet en TCP-option fra en Traffic Control-hook. Hvis forbindelsens byteregnskab ikke korrigeres nøjagtigt, kommer strømmen ud af takt; det rapporterede symptom er overførsler gennem en L7-proxy såsom nginx, der hænger midt i bodyen, når svaret passerer omkring 64KB, mens små requests bliver ved med at virke. Udelukk det ikke ud fra kernens alder: under kerne 5.17 falder OBI tilbage til programmer med begrænset scanning og omskriver trafikken på samme måde. Hvis du ser det, eller hvis et service mesh eller et eBPF-netværksplugin begynder at få pods til at fejle, så slå propageringen fra: traces, RED-metrikker og servicekortet afhænger ikke af den, og et OpenTelemetry-SDK propagerer `traceparent` i userspace, uden omskrivning i kernen. En agent, der er opgraderet med `--reuse-values`, beholder den værdi, den havde, og tidligere charts leverede den slået fra: opgrader med `--reset-then-reuse-values` for at få den nye standard.

## Kubernetes-AI-agent

Når en hændelse eller advarsel rejses på denne klynge, undersøger OneUptime AI den. **Kubernetes-AI-agenten** i chartet giver den en terminal: den kører skrivebeskyttet `kubectl`, som en vagthavende ingeniør ville (beskriver den fejlende pod, læser dens hændelser, følger den crashende containers logs, kontrollerer nodekapacitet), og angiver hver kommando på hændelsessiden.

Agenten er **slået fra som standard** og **skrivebeskyttet**: hver installationskommando ovenfor slår den til (`--set aiAgent.enabled=true`), og det gør `profile=full` også. Den er et lille Deployment (`kubernetes-agent-ai-agent`, pod-etiket `component=ai-agent`, image `oneuptime/agent`), hvis ServiceAccount kun må læse. Den registrerer sig med samme `oneuptime.ingestionKey` (eller tidligere `oneuptime.apiKey`) og `clusterName`, som collectoren bruger, så der er intet at sætte op i dashboardet: klyngens side **AI-agent** (Kubernetes → klynge → AI → Agent) viser den som forbundet inden for et minut, og **Test forbindelse**, i menuen **⋯** ved siden af den status, kører `kubectl version` og `kubectl auth can-i --list` gennem den. Alt, hvad AI gjorde med den, står på klyngens side **AI-logs** (AI → Logs), og det, der er værd at vide om klyngen — de problemer, der bliver ved med at vende tilbage, og hvorfor, den node eller workload, der står bag de fleste af dem, hvad AI rettede — på siden **AI-indsigter** (AI → Insights). Agenten leveres med et fastlåst kubectl (v1.37.4). Den er ikke en Runner og vises aldrig under Runbooks → Runners: OneUptime giver den aldrig legitimationsoplysninger, kører aldrig runbooks på den, og den accepteres aldrig som kommando-Runner for en AI-regel.

På en agent, der blev installeret, før AI-agenten fandtes, skal du først opdatere dit chart-indeks og derefter opgradere (på en selvhostet OneUptime skal du opgradere OneUptime først — se [Opgradering af agenten](#opgradering-af-agenten)):

```bash
helm repo update
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set aiAgent.enabled=true
```

Brug det release-navn og namespace, du installerede agenten med, hvis de er anderledes (`helm list -A | grep kubernetes-agent` viser dem). Uden `helm repo update` kan Helm finde det chart, du installerede fra, som ikke kender `aiAgent` og fejler med `Additional property aiAgent is not allowed`. Udgivne chart-versioner følger OneUptime-versionen, så hvis `helm show values oneuptime/kubernetes-agent | grep aiAgent` ikke udskriver noget, er dit indeks stadig gammelt. For at køre chartet uden AI-agenten skal du angive `--set aiAgent.enabled=false`.

### Hvad AI må gøre

Hvad OneUptime AI må gøre på klyngen, sættes i chartet med to værdier, og klyngens AI-agentside viser dem under **Hvad AI må gøre** uden mulighed for at ændre dem der:

- `aiAgent.investigation` — `true`: AI kører skrivebeskyttet `kubectl`, mens den undersøger en hændelse eller advarsel på klyngen. `false`: den undersøger stadig, med de data, OneUptime allerede har.
- `aiAgent.fixes` — `off`, `ask-for-approval`, `automatic` eller `bypass-approval` (nedenfor). Hvert niveau undtagen `off` giver AI-agenten skriveadgang; `off` giver ingen, og agenten afviser så selv enhver skrivning.

AI-agenten rapporterer begge til OneUptime, som anvender dem på klyngen og afviser en ændring foretaget andre steder — på AI-agentsiden, via API'et eller Terraform. **Skift** på den side viser kommandoen for den mulighed, du vælger. Begge er ikke sat i `values.yaml`: en release, der hverken sætter den ene eller den anden, lader agenten bruge sine standarder (undersøgelse til, rettelser fra), og OneUptime anvender dem kun på en klynge, hvis indstillinger ingen har valgt på dens AI-agentside — indstillinger, som nogen har valgt der, bevares, som de er, og siden viser, hvordan du flytter dem til chartet.

### Lad AI rette det, den finder

Rettelser er slået fra, indtil du slår dem til med `aiAgent.fixes` — et separat, valgfrit trin, der også giver AI-agenten skriveadgang. Den anbefalede form giver den kun i de namespaces, hvor AI må rette, med nodeoperationer slået fra:

```bash
helm repo update
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set aiAgent.enabled=true \
  --set aiAgent.investigation=true \
  --set aiAgent.fixes=ask-for-approval \
  --set "aiAgent.remediation.namespaces={web,api}" \
  --set aiAgent.remediation.nodeOperations=false
```

Eller for hele klyngen:

```bash
helm repo update
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set aiAgent.enabled=true \
  --set aiAgent.investigation=true \
  --set aiAgent.fixes=ask-for-approval \
  --set-json 'aiAgent.remediation.namespaces=[]'
```

Hvert namespace, du angiver, skal allerede findes: chartet opretter én RoleBinding i hvert og opretter aldrig et namespace, så et manglende får hele opgraderingen til at fejle — også collectorens — med `namespaces "api" not found`. Opret det først, eller tag det af listen, og tag et namespace af listen, før du sletter det. Udelader du flaget ved en opgradering, beholdes den gemte liste; `--set-json 'aiAgent.remediation.namespaces=[]'` (Helm 3.10+) går tilbage til hele klyngen — ikke `={}`, som Helm læser som ét tomt navn. `--set aiAgent.remediation.namespaces=null` nulstiller ikke en gemt liste under `--reuse-values`: Helm beholder den gemte liste. `aiAgent.remediation.nodeOperations=false` holder rettelser væk fra noder; sæt den til `true` for at lade AI cordon, uncordon, drain og tainte noder.

`aiAgent.fixes` vælger, hvordan rettelser kører; for at slå dem fra igen skal du opgradere med `--set aiAgent.fixes=off`, som også fjerner skriveadgangen:

- **ask-for-approval** — OneUptime AI sammensætter den nøjagtige `kubectl`-plan, og et menneske godkender den med ét klik på hændelsen;
- **automatic** — sikre ændringer kører af sig selv; en mere risikabel ændring gør aldrig. Når runden kun kunne finde mere risikable rettelser, slutter den med at foreslå netop dem til godkendelse med ét klik; når den også kørte en sikker rettelse, foreslås den mere risikable kun, hvis verifikationen viser, at den sikre rettelse ikke genoprettede signalet (opfølgningsrunden, som spørger);
- **bypass-approval** — AI spørger ikke: hver ændring, som politikken tillader, kører af sig selv, opfølgningsrunder inklusive, bortset fra at en runde spørger, når den timevise circuit breaker udløses, når en anden uovervåget OneUptime AI-runde stadig ændrer eller verificerer den samme klynge, eller når den følger efter en rettelse, hvis rollback ikke blev fuldført.

Uanset tilstand kræver en skrivning i kube-system, kube-public eller kube-node-lease altid et menneske, og det samme gør et `drain`, et `taint` og et `patch` af en node (et drain smider pods ud i alle namespaces, agentens eget inklusive, og en `NoExecute`-taint gør det også, uanset om `kubectl taint` eller et node-`patch` sætter den); en brugerdefineret ressource bedømmes efter sit namespace, også en, der hedder som en indbygget type; og AI-agenten ændrer aldrig noget i sit eget namespace, uden for `aiAgent.remediation.namespaces` eller på en node med `aiAgent.remediation.nodeOperations=false`. OneUptime læser det område ud fra det, AI-agenten rapporterer, og afviser en sådan rettelse, når den foreslås eller godkendes, ikke kun i agenten. I begge uovervågede tilstande foreslår en runde sin plan til godkendelse i stedet for at køre den, når den timevise circuit breaker udløses, eller en anden uovervåget runde allerede holder klyngen. Se [AI SRE — Klyngeadgang](/docs/ai/ai-sre) for, hvad hver tilstand må køre, og hvad kommandopolitikken afviser blankt.

**Hvad skriveadgangen svarer til.** Patch/update på workloads, pods og CronJobs og create på Jobs i et namespace svarer til at køre et hvilket som helst image som en hvilken som helst ServiceAccount i det namespace og læse dets Secrets — en pod-skabelon kan navngive ethvert image, enhver ServiceAccount og ethvert Secret-volumen. Så chartets RBAC begrænser, *hvor* AI-agenten må skrive, ikke hvad en skrivning må gøre: kommandopolitikken afviser sikkerhedspatches af pod-skabeloner, patches, der erstatter pod-specifikationen eller en hel `containers`-liste, `set serviceaccount`, `create … --image`, `expose --overrides` (som kan oprette et Job eller enhver anden objekttype i stedet for en Service) og patch-bodies, der ikke er JSON. Den afviser ikke `set image` eller et patch af et image-felt: det er en mere risikabel ændring — det nye image kører som workloadens egen ServiceAccount, med dens Secrets — som et menneske godkender, medmindre klyngen springer godkendelser over, eller dens tilladelsesliste nævner kommandoen. Med tom `aiAgent.remediation.namespaces` bindes skriverollen for hele klyngen, hvilket RBAC ikke kan holde ude af kube-system, kube-public, kube-node-lease eller agentens eget namespace; der holder politikken og AI-agenten linjen. Angiv namespaces, så binder chartet den kun i dem, og en skrivning andre steder afvises, når den foreslås eller godkendes, og igen af AI-agenten.

### Værdier for AI-agenten

`aiAgent.remediation.*` og `aiAgent.extraEnv` er ikke sat i `values.yaml`, så en værdi gemt under den gamle nøgle `aiAccess` bliver ved med at gælde, indtil du sætter dem (se [Opgradering af agenten](#opgradering-af-agenten)). De standarder, tabellen angiver for dem, gælder kun, når hverken nøglen `aiAgent` eller nøglen `aiAccess` er sat. `aiAgent.investigation` og `aiAgent.fixes` er heller ikke sat, så AI-indstillinger, der er valgt på en klynges AI-agentside, bliver ved med at gælde, indtil du sætter en af dem.

| Værdi | Standard | Hvad den gør |
| --- | --- | --- |
| `aiAgent.enabled` | `false` | Kør Kubernetes-AI-agenten med skrivebeskyttet RBAC (for hele klyngen). `false` fjerner den. |
| `aiAgent.investigation` | ikke sat (`true`) | Om OneUptime AI kører skrivebeskyttet `kubectl`, mens den undersøger. Klyngens AI-agentside viser det skrivebeskyttet. |
| `aiAgent.fixes` | ikke sat (`off`) | `off`, `ask-for-approval`, `automatic` eller `bypass-approval`. Hvert niveau undtagen `off` giver skriveverberne nedenfor. Klyngens AI-agentside viser det skrivebeskyttet. |
| `aiAgent.remediation.enabled` | `false` | Udfaset af `aiAgent.fixes` og læses kun, mens den ikke er sat. Giver også de skriveverber, som OneUptime AI's rettelser bruger: patch/update på Deployments, StatefulSets, DaemonSets, ReplicaSets (og deres scale-subresource), Jobs, CronJobs, Pods og HPA'er; create på Jobs og HPA'er; delete kun på Pods og Jobs. Den giver aldrig Secrets, `exec`, `attach`, `port-forward`, CRD'er eller RBAC-skrivninger, så en ændring af enhver anden type — sletning af et Deployment, etikettering af en Service eller ConfigMap — fejler med `Forbidden`, selv når den er godkendt. |
| `aiAgent.remediation.namespaces` | `[]` | Bind kun skriverollen i disse namespaces, med én RoleBinding hver; en skrivning andre steder afvises, når den foreslås eller godkendes, og af AI-agenten. Hvert skal allerede findes, ellers fejler opgraderingen. Tom binder den for hele klyngen; `--set-json 'aiAgent.remediation.namespaces=[]'` nulstiller en gemt liste (`--set aiAgent.remediation.namespaces=null` nulstiller ikke en gemt liste under `--reuse-values`). Agentens eget namespace kan ikke angives. |
| `aiAgent.remediation.nodeOperations` | `true` | Med `remediation.enabled` gives også cordon/uncordon/taint (patch på noder) og drain (pod-evictions), for hele klyngen. Sæt `false` for at holde rettelser væk fra noder: ingen node-RBAC, nodeoperationer afvises, når de foreslås eller godkendes, og AI-agenten afviser dem (`ONEUPTIME_KUBECTL_ALLOW_NODE_OPERATIONS=false`). |
| `aiAgent.image.repository` | `oneuptime/agent` | Agentens image. Peg det på dit spejl, hvis noderne ikke kan hente fra Docker Hub. |
| `aiAgent.image.tag` | chartets `appVersion` (`release` på udviklingsbuilds) | Bruger som standard chartets OneUptime-udgivelsesversion på udgivne charts eller `release` på udviklingsbuilds; angiv en version for at tilsidesætte den. |
| `aiAgent.image.pullPolicy` | `Always` for `release`, `IfNotPresent` for et fastlåst tag | Lad den være tom for den standard, så en nodes cachede agent aldrig overlever en opgradering. |
| `aiAgent.imagePullSecrets` | `[]` | Pull-secrets til et privat registry eller spejl, som `[{name: <secret>}]`. |
| `aiAgent.resources` | `25m` / `32Mi` requests, `250m` / `128Mi` limits | Agenten er i tomgang mellem kommandoer. |
| `aiAgent.extraEnv` | `[]` | Ekstra `EnvVar`-objekter til agentens container — f.eks. `HTTPS_PROXY` / `NO_PROXY` bag en egress-proxy, som agenten respekterer. Navne, som chartet selv sætter (såsom `ONEUPTIME_KUBECTL_ALLOW_WRITES`, `ONEUPTIME_KUBECTL_WRITE_NAMESPACES`, `ONEUPTIME_KUBECTL_ALLOW_NODE_OPERATIONS` eller `ONEUPTIME_KUBERNETES_CLUSTER_NAME`), får renderingen til at fejle i stedet for stille at erstatte chartets værdi. |

### Hvis AI-agenten ikke forbinder

Hvis AI-agentsiden efter et par minutter stadig siger, at agenten ikke er forbundet, så læs dens log:

```bash
kubectl logs -n oneuptime-agent -l component=ai-agent --tail=100
```

- **"This OneUptime server does not have the Kubernetes AI agent API"** — chartet er nyere end din OneUptime-server. Opgrader OneUptime, eller installer den chart-version, der matcher din server (`--version <your OneUptime version>`). Agenten prøver igen hvert 5. minut.
- **En afvisning, der løser sig selv** — en tidligere agent-pod, der stadig melder sig (en pod, der blev erstattet uden en ren nedlukning), eller den gamle Runner i klyngen, der stadig lukker ned under en opgradering. Agenten prøver igen efter den ventetid, serveren angiver.
- **En afvisning, der kræver dig** — et tomt eller for langt `clusterName` eller et projekt, der har nået sin grænse for AI-agenter; loggen nævner, hvad der skal ændres. Hvis en agent aldrig forbinder, og dens log siger `Another Kubernetes AI agent for cluster "<name>" is online`, deler to installationer ét `clusterName` (AI-agentsiden advarer også om det): den, der allerede er forbundet, beholder det, så længe den kører, så giv hver klynge sit eget `clusterName`, eller fjern den ekstra release. En indtagelsesnøgle med et **Fastgjort tjenestenavn** kan ikke registrere agenten — giv chartet en nøgle uden.

**Nulstil agent**, i menuen **⋯** ved siden af agentens status på AI-agentsiden, får serveren til at glemme agentens nøgle, når du bekræfter det (en Projektejer, en Projektadministrator eller **Edit AI Rule** må gøre det på et cluster, som de må redigere); poden forbinder igen af sig selv inden for nogle få minutter. Agentens parathed afhænger ikke af OneUptime, så en fejlkonfigureret AI-agent får aldrig `helm upgrade --wait` til at fejle — kun en pod, der ikke kan hente sit image, gør.

## Opgradering af agenten

Når agenten er ældre end din OneUptime, vises et advarselstegn ved siden af **Agentversion** i klyngens **Klyngedetaljer**. Vælg det for at se denne kommando.

```bash
helm repo update
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --reset-then-reuse-values
```

`--reset-then-reuse-values` (Helm 3.14+) beholder de værdier, du har sat (preset, klyngenavn, filtre), og tager alle andre værdier fra det nye chart; angiv eventuelle nye `--set`-tilsidesættelser oven i den. På Helm 3.13 eller ældre skal du i stedet opgradere med de værdier, du har sat:

```bash
helm repo update
helm get values kubernetes-agent --namespace oneuptime-agent -o yaml > values.yaml && \
  helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent -f values.yaml
```

Brug ikke `--reuse-values`: den beholder også standarderne fra det chart, du opgraderer fra, så et nyere charts standarder (deriblandt dets eBPF-image) aldrig træder i kraft. Når en release kører på et ældre charts standarder, slutter de noter, Helm udskriver efter installationen eller opgraderingen, med en advarsel og den kommando, der retter det.

Hvis opgraderingen fejler med `namespaces "<name>" not found`, angiver `aiAgent.remediation.namespaces` (eller den ældre `aiAccess.remediation.namespaces`) et namespace, der ikke findes (eller ikke længere findes): chartet lægger en RoleBinding i hvert angivet namespace og opretter aldrig et. Opret namespacet, eller opgrader med listen uden det namespace (`--set "aiAgent.remediation.namespaces={web}"`), eller med `--set-json 'aiAgent.remediation.namespaces=[]'` for at gå tilbage til bindingen for hele klyngen. `--set aiAgent.remediation.namespaces=null` nulstiller ikke en gemt liste under `--reuse-values` og fejler derfor med samme fejl.

> **Kubernetes-AI-agenten, eBPF-autoinstrumentering og omkostningsovervågning kører nu kun, når du slår dem til.** Tidligere charts kørte alle tre som standard (`aiAgent.enabled` og `ebpf.enabled` var `true`, og `cost.enabled` var `auto`), og opgraderingen ovenfor tager det nye charts standardværdier for hver værdi, du ikke har sat, så den slår hver af dem fra, som din agent lod stå på sin gamle standard. En klynge, der regnede med den gamle standard for AI-agenten, skal sætte `aiAgent.enabled: true`, ellers mister OneUptime AI sin `kubectl` på klyngen; gør det samme med `ebpf.enabled: true` for eBPF-traces og `cost.enabled: auto` for omkostningsovervågning. Føj dem til opgraderingen (`--set aiAgent.enabled=true`), eller sæt `profile=full`, som slår alle tre til.

> **RBAC-kontrollerne i CIS Benchmark kræver en opgraderet agent.** En agent fra før `resourceSpecs.compliance` sender ingen RBAC, tjenestekonti eller NetworkPolicies, så klyngens side **Overholdelse** siger, at benchmarkens kontroller for RBAC, tjenestekonti og NetworkPolicies er *ikke evalueret*, og hvordan det rettes. Opgrader agenten med `resourceSpecs.compliance` slået til, hvilket det er som standard: det kræver collector 0.125.0 eller nyere. Efter opgraderingen giver agenten heller ikke længere `nodes/proxy`, hvor ingen node har brug for det: se [Agentens egne tilladelser](#agentens-egne-tilladelser).

> **eBPF-spanmetrikker har nye navne.** `ebpf.features.spanMetrics` sender nu `traces.span.metrics.calls` og `traces.span.metrics.duration` (sekunder) i stedet for `traces_spanmetrics_calls_total` og `traces_spanmetrics_latency`: de samme serier under de navne, OBI beholder (de gamle har den udfaset). Et dashboard, en graf eller en metrikmonitor på et gammelt navn modtager ingen nye data efter opgraderingen, uden fejl — flyt det til det nye navn, og opdater enhver `filters.metrics`-post, der nævner et gammelt.

### Opgradering til Kubernetes-AI-agenten

Chartet kører [Kubernetes-AI-agenten](#kubernetes-ai-agent), når `aiAgent.enabled` er true, eller med `profile=full`: føj `--set aiAgent.enabled=true` til opgraderingen. Den erstatter Runneren i klyngen (`component=ai-runner`), som `aiAccess.enabled=true` installerede i tidligere versioner. Før du opgraderer:

- **Selvhostet OneUptime: opgrader OneUptime-serveren først.** AI-agenten kræver et API, som ældre servere ikke har. Mod en sådan logger den "This OneUptime server does not have the Kubernetes AI agent API" og prøver igen hvert 5. minut — og opgraderingen har allerede fjernet den gamle Runner i klyngen, så OneUptime AI har ingen kubectl-adgang, før serveren er opgraderet. Kan du ikke opgradere serveren endnu, så installer den chart-version, der matcher den (`--version <your OneUptime version>`).
- **Opgraderingen tilføjer en pod, der henter `docker.io/oneuptime/agent`.** Hvis dine noder henter gennem et spejl eller en tilladelsesliste for images, og du opgraderer med `--wait` eller `--atomic`, med Terraform eller med Flux (begge venter som standard), så spejl imaget først, og sæt `aiAgent.image.repository` (og `aiAgent.imagePullSecrets` for et privat registry) — eller angiv `--set aiAgent.enabled=false`. Ellers bliver poden aldrig klar, opgraderingen timer ud, og `--atomic` ruller hele releasen tilbage, collectoren inklusive.

Dine `aiAccess`-indstillinger føres videre:

- Skriveadgang (`aiAccess.enabled` med `aiAccess.remediation.enabled`), `aiAccess.remediation.namespaces`, `aiAccess.remediation.nodeOperations` og `aiAccess.extraEnv` bliver ved med at gælde, indtil du sætter den tilsvarende `aiAgent.*`-værdi, som altid vinder. Fjern skriveadgangen med `--set aiAgent.fixes=off`, gå tilbage til hele klyngen med `--set-json 'aiAgent.remediation.namespaces=[]'`, og ryd en gemt proxyindstilling med `--set-json 'aiAgent.extraEnv=[]'`.
- `aiAccess.enabled=false` slår ikke AI-agenten fra; det gør `--set aiAgent.enabled=false`.
- `aiAccess.image` og `aiAccess.resources` føres ikke videre: AI-agenten er et andet image med sine egne `aiAgent.image` og `aiAgent.resources`.
- I OneUptime beholder hver klynge sine AI-indstillinger, med to ændringer, der foretages, når serveren opgraderes: en klynge, hvis Runner nogen havde frakoblet eller slettet (Runneren i klyngen eller en anden), starter med **Undersøg med kubectl** og rettelser slået fra (slå dem til igen på dens AI-agentside), og **Automatisk** eller **Spring godkendelse over** på en klynge, hvis projekt aldrig slog **Enable AI Command Execution** til, bliver til **Bed om godkendelse** — den kontakt holdt tidligere de rettelser tilbage, og rettelser gennem AI-agenten har ikke længere brug for den.

For at gå tilbage skal du bruge `helm rollback kubernetes-agent <revision> --namespace oneuptime-agent` (`helm history` viser revisionerne), ikke `helm upgrade --version <older version>`: et ældre charts skema afviser de `aiAgent`-værdier, der er gemt på releasen. Inden for en uge efter opgraderingen bringer rollbacken Runneren i klyngen tilbage, og den forbinder igen af sig selv, når AI-agenten er stoppet. Derefter kan OneUptime have fjernet den gamle Runner (klyngens **Feed** siger hvornår). Den tilbagerullede Runner forbinder så, men bruges ikke, før du binder den til klyngen igen med API'et eller Terraform (klyngens **AI Access Runner**; en Projektejer, en Projektadministrator eller **Edit AI Rule** må gøre det), eller du opgraderer chartet igen.

Kubernetes-AI-agenten har intet at gøre med den AI Agent, der blev udfaset i OneUptime 12.

## Afinstallation af agenten

```bash
helm uninstall kubernetes-agent --namespace oneuptime-agent
kubectl delete namespace oneuptime-agent
```

Klyngen bliver i OneUptime med de data, den har sendt, vist som afbrudt. Hvis du ikke længere har brug for den, så slet den med **Slet klynge** i dens menu.

## Reducering af den indsamlede datamængde

Fra starten er agenten indstillet til dækning: den sender metrikker, pod-logs og eBPF-traces fra hele klyngen, så hvert dashboard og hver monitor virker fra første dag. På en stor eller travl klynge kan det være mere, end du har brug for, hvilket viser sig som mere indtagelse (og, på OneUptime Cloud, flere omkostninger). Intet her er påkrævet, men hvis en klynge sender mere, end du vil, er dette de indstillinger, du skal ændre, groft sorteret efter effekt. Hver er en Helm-værdi: anvend den med `--set` på `helm upgrade --reset-then-reuse-values`, og fortryd den på samme måde.

### Hvor mængden kommer fra

| Signal | Største drivkraft | Skru ned med |
| --- | --- | --- |
| Pod-logs | Hver linje fra hver container, i hele klyngen | `namespaceFilters`, `filters.logs.minSeverity`, `logs.enabled`, `logs.mode` |
| eBPF-traces og spanmetrikker | Ét trace pr. request fra hver instrumenteret proces | `sampling.traces.percentage`, `ebpf.enabled`, `ebpf.features.*`, `ebpf.autoTargetExe`, `ebpf.excludeExePaths` |
| Metrikdatapunkter | Hvor ofte agenten scraper, gange pods og containere | `collectionInterval`, `hostMetrics.collectionInterval`, `cadvisor.scrapeInterval` |
| Metrik-kardinalitet | Antallet af forskellige serier (pr. container, pr. PVC, …) | `filters.metrics.exclude`, `namespaceFilters.rules` med området `metrics`, `cadvisor.metricsAllowlist`, `kubeletstats.volumeMetrics` |
| Valgfrie ekstrafunktioner | Profilering, audit-logs, kontrolplanet, metrikker på tværs af zoner | At lade dem være slået fra, som de er som standard |

Der er tre måder at skære mængden ned på, og det er værd at vide, hvilken du bruger:

- **Ved receiveren**: dataene indsamles aldrig. `namespaceFilters` på pod-logs, `cadvisor.metricsAllowlist`, et længere `collectionInterval`. Det koster intet at køre og sparer CPU, egress og indtagelse på én gang, så foretræk det, hvor det dækker dit tilfælde.
- **Ved filter-processoren**: dataene indsamles og droppes derefter, før de sendes. `filters.logs.minSeverity`, `filters.metrics.*` og `namespaceFilters.rules` afgrænset til `metrics` eller `traces`. Lidt mere CPU i collectoren, men det virker på tværs af receivers og kan udtrykke det, en receiver ikke kan.
- **Ved sampleren**: dataene indsamles, og derefter beholdes en repræsentativ andel. `sampling.traces.percentage`. De to andre fjerner en hel kategori af telemetri; sampling beholder hver kategori og tynder den ud, så det, der overlever, stadig er komplet og repræsentativt.

Alle tre er uigenkaldelige: det, du dropper, når aldrig OneUptime, og alle tre kan få en monitor til at blive tavs. De to første gør en monitor tavs ved at fjerne det, den overvåger. Sampling er snævrere: eBPF RED-metrikkerne beregnes før sampleren, så metrikmonitorer forbliver nøjagtige, men monitorer, der tæller spans (**Spor** på `Span Count`, **Undtagelser** på `Exception Count`), ser forholdsmæssigt færre og skal have deres tærskler justeret. For at beslutte senere skal du i stedet droppe data i OneUptime (**Protokoller → Indstillinger → Drop-filtre**, **Metrikker → Indstillinger → Pipelineregler**): det koster stadig egress, men du ændrer det uden en ny udrulning.

### Skær pod-logs ned først

Containerlogs er næsten altid den største andel af indtagelsen: én post pr. linje fra hver container i klyngen.

- Vil du kun have logs fra nogle namespaces? Brug en include-regel for `podLogs`. Matchningen sker ved kilden, så filtrerede namespaces læses aldrig, og eBPF-telemetri påvirkes ikke:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set-json 'namespaceFilters.rules=[{"action":"include","namespaces":["default","production"],"scopes":["podLogs"]}]'
```

- For at beholde alle namespaces undtagen en familie af støjende skal du bruge en exclude-regel med `"namespaces":["noisy-*"]` og `"scopes":["podLogs"]`.
- Bekymrer du dig kun om advarsler og fejl? `filters.logs.minSeverity` dropper resten ved agenten. På en snakkesalig klynge er dette ofte den største enkeltstående besparelse, fordi INFO og DEBUG er det meste af det, applikationer skriver (se [Filtrering efter log-alvorlighed](#filtrering-efter-log-alvorlighed) for, hvordan alvorligheden læses):

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set filters.logs.minSeverity=WARN
```

- Har du slet ikke brug for pod-logs i OneUptime? Slå dem fra:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set logs.enabled=false
```

Dette stopper kun pod-logs. Node-, pod- og containermetrikker bliver ved med at flyde, og de monitorer, der bygger på dem (crash-loops, noder, der ikke er klar, pods, der rammer deres grænser, fulde nodediske), bliver ved med at virke: node-collectoren bliver, den holder bare op med at læse `/var/log/pods`. Det samme gælder for `logs.mode: api` og `logs.mode: disabled`.

### Begræns eBPF-autoinstrumentering

eBPF giver dig traces, RED-metrikker, servicekortet og netværksflowmetrikker uden kodeændringer, men det er også den næststørste datakilde: ét span pr. request og flere metrikfamilier pr. tjeneste.

- Sender du allerede traces fra OpenTelemetry-SDK'er, eller vil du ikke have automatiske traces? Slå eBPF fra:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set ebpf.enabled=false
```

- Behold dine traces, og drop de tunge metrikfamilier. [Tabellen over signalfamilier](#slå-enkelte-signalfamilier-til-og-fra) viser hvert `ebpf.features.*`-flag; netværks- og spanmetrikkerne er de største, og at slå dem fra beholder traces, HTTP RED-metrikker og servicekortet:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set ebpf.features.networkMetrics=false \
  --set ebpf.features.tcpStats=false \
  --set ebpf.features.spanMetrics=false
```

- Lad `ebpf.features.networkInterZoneMetrics` være slået fra, som er dens standard: den fordobler netværksflowserierne.
- Instrumenter kun de runtimes, du interesserer dig for. Som standard knytter OBI sig til hver proces, den genkender (`ebpf.autoTargetExe: "*"`); indsnævr det, eller føj binærfiler til springlisten (`ebpf.excludeExePaths` i chartets værdier), for at skære ned på de tjenester og traces, agenten producerer. `--set` deler ved kommaer, så escape kommaet mellem de to mønstre:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set 'ebpf.autoTargetExe=*/python\,*/java'
```

### Scrape sjældnere

Metrikmængden er proportional med, hvor ofte agenten scraper. En fordobling af et interval halverer omtrent datapunkterne for den metrik, med samme dækning og grovere opløsning. Hvis en opløsning på 30 sekunder er mere, end du har brug for, er 60 eller 120 sekunder en stor og sikker besparelse:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set collectionInterval=60s \
  --set hostMetrics.collectionInterval=60s \
  --set cadvisor.scrapeInterval=60s
```

- `collectionInterval` (standard `30s`) styrer node-, pod- og containermetrikkerne (`kubeletstats`) og klyngetilstandsmetrikkerne (`k8s_cluster`): det meste af metrikmængden.
- `hostMetrics.collectionInterval` og `cadvisor.scrapeInterval` dækker nodernes OS-metrikker og tællerne for throttling og OOM, som er slået fra som standard.
- `resourceSpecs.interval` (standard `300s`) angiver, hvor ofte fulde ressourcespecifikationer (etiketter, annotationer, status) læses: hæv den, hvis ændringer i specifikationer ikke behøver at vises hurtigt. Et objekt, der ikke er ændret siden sidste læsning, gemmes højst én gang i timen som en logpost, så et længere interval sparer mere af agentens arbejde og udgående trafik end af loglageret. OpenShifts ClusterOperators og ClusterVersion gemmes ved hver læsning af hensyn til deres advarsler.
- `resourceSpecs.watch` (standard `true`) får agenten til i stedet at overvåge Roles, ClusterRoles og deres bindinger, ServiceAccounts, NetworkPolicies og PersistentVolumes: hver ændring sendes, når den sker, et slettet objekt forsvinder fra klyngens sider, så snart sletningen når frem, og de læses alle igen hvert `resourceSpecs.watchResyncInterval` (standard `1h`). De øvrige typer bliver på `resourceSpecs.interval`, da deres sundhed vurderes ud fra, hvor længe en tilstand har varet, f.eks. en pod, der har været afventende i fem minutter. På en selvhostet OneUptime skal du opgradere serveren før agenten eller sætte `resourceSpecs.watch=false`: en ældre server fjerner overvågede objekter fra klyngens sider mellem to af disse læsninger.
- De valgfrie scrapers har deres egne: `kubeStateMetrics.scrapeInterval`, `serviceMesh.*.scrapeInterval`, `coreDns.scrapeInterval`, `csi.scrapeInterval`.

### Hold metrik-kardinaliteten begrænset

Kardinalitet, antallet af forskellige serier, betyder lige så meget som hyppighed, fordi hver serie gemmes og faktureres for sig.

- cAdvisor er med vilje begrænset af en tilladelsesliste. Receiveren cAdvisor (slået fra som standard) kan udsende hundredvis af metrikker; chartet videresender kun tællerne for CPU-throttling og OOM-kills i `cadvisor.metricsAllowlist`, til dine egne grafer og metrikmonitorer: ingen indbygget skabelon læser dem. Hold listen kort: hver post beholdes pr. container, så én metrik mere ganges med klyngens antal containere. kube-state-metrics er slået fra som standard; slår du den til (`kubeStateMetrics.enabled=true`), virker dens `kubeStateMetrics.metricsAllowlist` på samme måde, og hver post skal matche hele navnet på en metrik.
- Volumenmetrikker (`kubeletstats.volumeMetrics.enabled`, slået til som standard) udsender fem serier for hvert volumen med data i hver pod (et claim, en emptyDir, en hostPath), fylder brugt, ledigt og kapacitet på siderne for Persistent Volume Claims og skabelonen PVC Almost Full og viser et næsten fuldt claim under klyngens Kræver opmærksomhed. En pods configMap-, secret-, downwardAPI- og serviceaccount-token-volumener, som udgjorde de fleste af disse serier, droppes på noden. Stadig meget på tilstandsfulde workloads (Kafka, databaser) med tusindvis af PVC'er: slå dem fra der, hvis du ikke overvåger PVC-diskplads, med `--set kubeletstats.volumeMetrics.enabled=false`.
- Mætningsmetrikker (`kubeletstats.utilizationMetrics.enabled`, slået til som standard) tilføjer 8 afledte familier for "% af request eller limit". De koster intet ekstra scrape, men bruger du ikke monitorerne for CPU og hukommelse i forhold til limit, så drop dem med `--set kubeletstats.utilizationMetrics.enabled=false`.
- Drop metrikker efter navn med `filters.metrics.exclude`, som gælder for alle receivers, for alt, hvad receivernes tilladelseslister ikke kan udtrykke (se [Inkludering eller udelukkelse af metrikker efter navn](#inkludering-eller-udelukkelse-af-metrikker-efter-navn)):

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set filters.metrics.matchType=regexp \
  --set-json 'filters.metrics.exclude=["^container_network_"]'
```

- Drop et helt namespaces metrikker med en exclude-regel afgrænset til `metrics`. Serier pr. pod og pr. container filtreres, og node- og klyngeserier uden namespace beholdes altid:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set-json 'namespaceFilters.rules=[{"action":"exclude","namespaces":["noisy-*"],"scopes":["metrics"]}]'
```

### Lad de tunge valgfrie funktioner være slået fra

Disse er slået fra som standard, fordi de tilføjer belastning. Slå en til, kun når du bruger det, den giver dig, og fra igen, hvis du kun prøvede den:

| Værdi | Tilføjer |
| --- | --- |
| `profiling.enabled` | Et DaemonSet til kontinuerlig CPU-profilering, tungere end eBPF-traces |
| `auditLogs.enabled` | Hver request til Kubernetes-API'et som en logpost (stor mængde) |
| `controlPlane.enabled` | Metrikker for etcd, API-serveren, scheduleren og controller manageren |
| `kubeStateMetrics.enabled` | Metrikker for CrashLoop, ImagePull og planlægningsårsager (tilføjer et kube-state-metrics-Deployment og et scrape) |
| `ebpf.features.networkInterZoneMetrics` | Fordobler netværksflowserierne |
| `serviceMesh.enabled` / `csi.enabled` / `coreDns.enabled` | Flere Prometheus-scrape-jobs |

Omkostningsobservability (`cost.enabled`) er også slået fra som standard: at slå den til tilføjer tre små pods, en omkostningsrække i timen pr. container og et scrape af én prisserie pr. node, volumen og load balancer. Slå den til med `--set cost.enabled=auto` (eller `--set profile=full`), når du vil bruge den.

### Sample traces i stedet for at droppe dem

Hver indstilling ovenfor køber mængde ved at give afkald på noget: et namespace, du holder op med at overvåge, en alvorlighed, du holder op med at beholde, en metrikfamilie, du holder op med at indsamle. Sampling er undtagelsen, og på en travl klynge er det ofte den største besparelse for det mindste tab:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set sampling.traces.percentage=10
```

Det er en reduktion på 90% i trace-mængden, og de traces, du beholder, er hele, mens dine RED-metrikker forbliver nøjagtige. Det, du giver afkald på, er mest eksempeltraces: når en monitor udløses, har du en tiendedel så mange at åbne. På en klynge med tusindvis af ens requests i sekundet er det som regel en god handel; på en stille klynge er det ikke, fordi du måske ikke har noget eksempel på den sjældne request, der gik i stykker. Kontrollér først de monitorer, der tæller spans (se [Trace-sampling](#trace-sampling)), og foretræk at slå eBPF-funktioner fra, når du helt vil holde op med at instrumentere noget.

### Et slankt udgangspunkt

For at sende mindre, mens hver monitor stadig virker, beholder denne profil fuld metrikdækning og skærer ned på de to ting, der driver mængden, loglinjer og eBPF-spans:

```yaml title="lean-values.yaml"
# lean-values.yaml
oneuptime:
  url: YOUR_ONEUPTIME_URL
  apiKey: YOUR_ONEUPTIME_API_KEY
clusterName: my-cluster

# Halve the metric data points. Coarser resolution, same coverage.
collectionInterval: 60s
hostMetrics:
  collectionInterval: 60s
cadvisor:
  scrapeInterval: 60s

# Keep pod logs, but only ship the ones worth alerting on. (Metrics do
# not depend on this — the node collector runs either way.)
logs:
  enabled: true
  mode: daemonset

filters:
  logs:
    minSeverity: WARN # drop INFO / DEBUG / TRACE at the agent

namespaceFilters:
  rules:
    - action: exclude
      namespaces: [kube-system]
      scopes: [podLogs, ebpfDiscovery]
    - action: exclude
      namespaces: [noisy-*]
      scopes: [podLogs]

ebpf:
  enabled: true
  features:
    networkMetrics: false # the heaviest eBPF families
    tcpStats: false
    spanMetrics: false
```

```bash
helm upgrade --install kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --create-namespace \
  -f lean-values.yaml
```

Stram yderligere op efter behov: hæv `minSeverity` til `ERROR`, føj `metrics` til områderne i en namespace-regel, eller sæt `ebpf.enabled=false`, hvis du allerede sender traces fra OpenTelemetry-SDK'er.

> [!CAUTION]
> Hold øje med, hvad du skærer væk. Nogle monitorer afhænger af bestemte signaler: at slå `kubeletstats.utilizationMetrics` fra bringer de to skabeloner, der måler pods mod deres containergrænser, til tavshed, at slå logs fra fjerner logbaserede advarsler, at slå `kubeletstats.volumeMetrics` fra gør skabelonen PVC Almost Full tavs og efterlader siderne for claims uden deres forbrug, og at slå `cadvisor` fra fjerner de serier for throttling og OOM-kills, som dine egne grafer og metrikmonitorer kan læse. `sampling.traces.percentage` fjerner ingen monitor, men skalerer de spanbaserede ned (**Spor** på `Span Count`, **Undtagelser** på `Exception Count`), så juster deres tærskler. Skær de signaler væk, du ikke handler på, ikke dem, en monitor overvåger.

### Mål effekten

Telemetriforbrug tælles pr. dag, så kontrollér udviklingen under **Projektindstillinger → Telemetri og APM → Forbrug** over en dag eller to: den rykker sig ikke i det øjeblik, du anvender en ændring. Skift én indstilling ad gangen (logs fra, derefter intervallet op, derefter eBPF begrænset), så du kan se, hvad hver enkelt gjorde, i stedet for at skrue alt ned på én gang og miste en monitor, du var afhængig af.

## Fejlfinding

Start med diagnosescriptet. Det kontrollerer pods' helbred, afkoder og validerer indtagelsesnøglen, kontrollerer, at klyngen kan nå OneUptime, og spørger OneUptime, om den accepterer din nøgle, og udskriver derefter én konklusion, der navngiver den mest sandsynlige årsag:

```bash
curl -fsSL https://oneuptime.com/install/kubernetes-agent/troubleshoot.sh \
  | bash -s -- -n oneuptime-agent
```

Hver OneUptime leverer dette script fra sin egen udgivelse: På en selvhostet OneUptime bruger du din URL i stedet for `https://oneuptime.com`. Åbn scriptets adresse i en browser for at læse det, før du kører det.

Det læser kun klyngens tilstand og kører et par tjek; det ændrer intet. For den mest nøjagtige egress-test skal du først installere med `--set debug.enabled=true`: det tilføjer en lille sidecar med netværksværktøjer til agentens pods, så scriptet tester collectorens egen vej ud.

:::details Installationen fejler med "hostPath volumes are not allowed" eller en Pod Security-fejl
Din klynge afviser `hostPath`, som GKE Autopilot og EKS Fargate gør. Skift til presettet i API-tilstand. Det udelader også eBPF og profileren, som kræver privilegerede pods, som de platforme afviser:

```bash
helm repo update
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --reset-then-reuse-values \
  --set preset=gke-autopilot   # or eks-fargate
```
:::

:::details Klyngen vises som afbrudt
En klynges forbindelsesstatus følger den telemetri, der ankommer: hvis der ikke lander data i omkring 15 minutter, vises klyngen som afbrudt. Så "afbrudt" og "ingen metrikker" har næsten altid samme årsag: OneUptime accepterer ikke agentens telemetri.

Den mest almindelige årsag, især efter en geninstallation, er en forkert eller tilbagekaldt indtagelsesnøgle. OneUptime afviser en sådan nøgle: OTLP-endpoints svarer HTTP `401` for en manglende, ukendt eller udløbet nøgle og `422` for en deaktiveret nøgle eller en browsernøgle. Ingen af dem forsøges igen, så collectoren dropper hver batch og logger én fejl `Exporting failed. Dropping data.` pr. batch, mens pods forbliver Running og Ready, hvilket gør linjen let at overse.

1. Kontrollér, at agentens pods kører: `kubectl get pods -n oneuptime-agent`
2. Kontrollér metrik-collectorens logs: `kubectl logs -n oneuptime-agent -l component=metrics-collector -c otel-collector` (en `Exporting failed`-linje, der rapporterer `HTTP Status Code 401` eller `422`, betyder, at nøglen blev afvist)
3. Spørg OneUptime, om din nøgle accepteres (`200` er gyldig, `401` er ukendt eller tilbagekaldt):

```bash
curl -i -H "x-oneuptime-token: <YOUR_INGESTION_KEY>" https://oneuptime.com/otlp/v1/validate
```

4. Svarer den `401`, er nøglen i din release forkert eller tilbagekaldt. Kopiér en aktiv nøgle fra **Projektindstillinger → Telemetri og APM → Indtagelsesnøgler**, og udrul den:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set oneuptime.ingestionKey=<LIVE_KEY>
```

5. Kontrollér, at `oneuptime.url` er korrekt, og at klyngen kan nå den over netværket.
6. Har du ændret `clusterName` ved en geninstallation, vises agenten som en ny klynge, og den gamle forbliver afbrudt: det er forventet, den er forældet.
:::

:::details Der vises ingen metrikker
1. Udeluk først en afvist indtagelsesnøgle: det er den mest almindelige årsag og svær at se fra agentens side. Se *Klyngen vises som afbrudt* ovenfor, eller kør diagnosescriptet.
2. Kontrollér, at klyngens **Klyngenavn (clusterName)** matcher det `clusterName`, du angav. Det står på klyngens side **Indstillinger** under **Klyngedetaljer**; for at rette det skal du vælge **Rediger detaljer** og åbne **Flere felter**.
3. Kontrollér RBAC-tilladelserne: `kubectl get clusterrolebinding | grep kubernetes-agent`
4. Kig efter eksportfejl i collectorens logs.
:::

:::details Der vises ingen pod-logs (API-tilstand)
1. Kontrollér, at log-tailer-poden er Ready: `kubectl get pods -n oneuptime-agent -l component=log-collector`
2. Kontrollér dens `/healthz`: log-taileren svarer på port `13133` med sit antal aktive strømme og sin seneste eksportfejl.
3. Læs dens logs: `kubectl logs -n oneuptime-agent deployment/kubernetes-agent-logs`
4. På en meget stor klynge kan én replika være en flaskehals: fordel namespaces på flere releases med include-regler afgrænset til `podLogs` i `namespaceFilters.rules`.
:::

:::details Kubernetes-advarsler vises ikke
1. Kontrollér, at Kubernetes har rapporteret dem: `kubectl get events -A --field-selector type=Warning`. Kubernetes gemmer en hændelse i omkring en time, og agenten sender de hændelser, der sker eller gentages, mens den kører, ikke dem fra før den startede.
2. Vælg **Advarsler** eller **Alle** på klyngens side **Begivenheder**, og et tidsrum, der dækker, hvornår hændelsen skete.
3. Kontrollér **Protokoller → Indstillinger → Drop-filtre**: en hændelse, som et drop-filter matcher, droppes, før den gemmes.
4. Læs metrik-collectorens logs for eksportfejl: `kubectl logs -n oneuptime-agent -l component=metrics-collector -c otel-collector`
:::

:::details eBPF-pods genstarter i ring eller starter ikke
Læs deres logs:

```bash
kubectl logs -n oneuptime-agent -l component=ebpf-instrument --tail=200
```

- **Kernen er for gammel eller har ingen BTF.** OBI kræver Linux 5.8 eller nyere med BTF; kør `uname -r` på en node. Kan du ikke opgradere, så slå eBPF fra med `--set ebpf.enabled=false`.
- **Privilegerede pods afvises.** På GKE Autopilot og EKS Fargate udelader deres presets allerede eBPF; på andre låste klynger skal du slå eBPF fra.
- **`debugfs` eller `tracefs` er ikke monteret på værten.** Familien `tcpStats` knytter sig til kernens tracepoints, som kræver dem. Chartet monterer begge gennem `hostPath`; har dine værter dem ikke, så slå kun den familie fra med `--set ebpf.features.tcpStats=false`.
:::

:::details Der vises ingen applikationstraces
1. Kontrollér, at eBPF-DaemonSettet er sundt: `kubectl get pods -n oneuptime-agent -l component=ebpf-instrument`
2. Slå OBI's trace-printer til for at kontrollere, at den opfanger trafik: `--set ebpf.printTraces=true --set ebpf.logLevel=debug`, og læs derefter `kubectl logs -n oneuptime-agent -l component=ebpf-instrument --tail=200`.
3. Hvis OBI udskriver spans, som dashboardet ikke viser, er problemet eksporten fra collectoren til OneUptime: læs metrik-collectorens logs.
:::

## Næste trin

:::cards
- [Kubernetes-monitor](/docs/monitor/kubernetes-monitor): Advar ved crash-loops, noder, der ikke er klar, pods, der rammer deres grænser, og fulde nodediske.
- [Observability for Kubernetes-omkostninger](/docs/telemetry/kubernetes-cost): Se, hvad hver workload koster, og hvilke requests der kan skrumpes.
- [Databaser](/docs/telemetry/databases): Database-workloads i klyngen findes og får deres egne sider.
- [OpenTelemetry-collector på værten](/docs/telemetry/host-otel-collector): Overvåg Linux-, macOS- og Windows-maskiner uden for Kubernetes.
:::
