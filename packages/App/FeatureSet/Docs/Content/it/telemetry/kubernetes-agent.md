# Agent Kubernetes

L'agent Kubernetes di OneUptime è un chart Helm che raccoglie le metriche, gli eventi e i log dei pod del tuo cluster e, con eBPF, le tracce, le metriche delle richieste, il grafo dei servizi e i flussi di rete di ogni pod, senza modifiche al codice e senza SDK. Esegue anche l'[agente IA Kubernetes](#agente-ia-kubernetes), che permette a OneUptime AI di eseguire `kubectl` in sola lettura mentre indaga su un incidente o un avviso. Un solo `helm install` lo mette in funzione; i [monitor Kubernetes](/docs/monitor/kubernetes-monitor) generano avvisi in base a ciò che invia.

> [!NOTE]
> Questa pagina è il riferimento completo principale dell'Helm chart dell'agente Kubernetes di OneUptime. Lo installi per la prima volta? [Agente Kubernetes (installazione Helm)](/docs/monitor/kubernetes-agent) guida passo dopo passo nello stesso chart con un preset per la tua piattaforma.

:::cards
- [Installa l'agent](#installa-lagent): Quattro passaggi con Helm.
- [Installalo come componente aggiuntivo di Amazon EKS](#installalo-come-componente-aggiuntivo-di-amazon-eks): Dalla console di EKS, senza Helm.
- [OpenShift](#openshift): Il preset, le security context constraint che crea e gli avvisi propri di OpenShift.
- [Hardening del cluster](#hardening-del-cluster): Punteggi dei Pod Security Standards, del CIS Benchmark e della NSA/CISA Hardening Guide, le verifiche di kube-bench sui nodi, e i permessi dell'agent stesso.
- [Opzioni di configurazione](#opzioni-di-configurazione): Filtri, campionamento, piano di controllo, service mesh, costi ed etichette.
- [Agente IA Kubernetes](#agente-ia-kubernetes): `kubectl` in sola lettura per OneUptime AI, e correzioni quando le consenti.
- [Invia meno](#ridurre-il-volume-dei-dati-raccolti): Le leve, in ordine di impatto.
:::

## Come funziona

Il chart esegue alcuni carichi di lavoro nel proprio namespace. Ognuno invia ciò che raccoglie al tuo URL di OneUptime tramite OTLP, con la chiave di acquisizione che gli fornisci, e il cluster si registra con il nome che gli dai in `clusterName`.

```mermaid title="Dal tuo cluster a OneUptime"
flowchart TB
    nodes["Ogni nodo Linux:<br/>collector di nodo, eBPF"] -->|"log, metriche,<br/>tracce"| oneuptime["OneUptime"]
    collector["Collector del cluster"] -->|"metriche,<br/>eventi"| oneuptime
    oneuptime <-->|"kubectl in<br/>sola lettura"| ai["Agente IA Kubernetes"]
```

| Carico di lavoro | Tipo | Cosa fa | In esecuzione |
| --- | --- | --- | --- |
| Collector del cluster | Deployment | Metriche del cluster, eventi Kubernetes e specifiche di pod, nodi e carichi di lavoro, dall'API di Kubernetes. | Sempre |
| Collector di nodo | DaemonSet | Log dei pod da `/var/log/pods`, metriche di kubelet e, se attivate, metriche di cAdvisor e del sistema operativo del nodo. | Ovunque tranne EKS Fargate |
| Strumentazione eBPF (OBI) | DaemonSet | Tracce e metriche delle richieste HTTP, gRPC, SQL e Redis di ogni pod, e la mappa dei servizi. | Per impostazione predefinita, tranne su GKE Autopilot ed EKS Fargate |
| Agente IA Kubernetes | Deployment | `kubectl` in sola lettura per OneUptime AI mentre indaga su un incidente o un avviso. | Per impostazione predefinita |
| Lettore di log | Deployment | Log dei pod tramite l'API di Kubernetes, dove il collector di nodo non può leggerli. | Con i preset `gke-autopilot`, `eks-fargate` e `openshift-restricted` |
| Motore dei costi e poller | Deployments | Spesa per namespace, carico di lavoro e pod. | Per impostazione predefinita, tranne su GKE Autopilot ed EKS Fargate |

Ogni immagine dell'agent è solo per Linux, quindi ogni carico di lavoro è vincolato ai nodi Linux.

## Prima di iniziare

- Un cluster Kubernetes con v1.23 o successiva, e `kubectl` configurato per raggiungerlo.
- Helm 3. Gli aggiornamenti usano `--reset-then-reuse-values`, che richiede Helm 3.14 o successivo.
- Una chiave di acquisizione. Creane una in **Impostazioni del progetto → Telemetria e APM → Chiavi di acquisizione**. L'agent la invia come header `x-oneuptime-token`, quindi una chiave API di progetto qui non funziona.
- Un nome per il cluster, univoco nel tuo progetto e stabile, come `prod-us-east-1`: il cluster compare in OneUptime con questo nome.
- HTTPS in uscita dal cluster verso il tuo URL di OneUptime.

## Installa l'agent

:::steps
### Aggiungi il repository Helm

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com
helm repo update
```

### Installa il chart

Sostituisci `YOUR_ONEUPTIME_URL`, `YOUR_ONEUPTIME_API_KEY` (la chiave di acquisizione) e il nome del cluster con i tuoi valori, e scegli la scheda della tua piattaforma (vedi [Scegli un preset](#scegli-un-preset)).

:::tabs
@tab Standard
Cluster autogestiti, EKS on EC2, GKE Standard, AKS, minikube, kind e k3s:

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

**Ogni comando attiva le indagini IA.** `aiAgent.enabled=true` esegue l'[agente IA Kubernetes](#agente-ia-kubernetes) accanto al collector: quando su questo cluster si verifica un incidente o un avviso, OneUptime AI indaga con `kubectl` in sola lettura (`get`, `describe`, `logs`, `events`, `top`) e non modifica nulla. Le correzioni restano disattivate finché non le consenti. Il chart lascia l'agente IA disattivato se `aiAgent.enabled` non è impostato: per installare senza di esso, usa invece `--set aiAgent.enabled=false`.

### Verifica che i pod siano in esecuzione

```bash
kubectl get pods -n oneuptime-agent
```

Ogni pod dovrebbe arrivare a `Running` entro un minuto o due:

:::tabs
@tab Standard
Il collector del cluster, l'agente IA e, su ogni nodo, un collector di nodo e un pod eBPF:

```text
NAME                                          READY   STATUS    RESTARTS   AGE
kubernetes-agent-xxxxxxxxxx-xxxxx             1/1     Running   0          1m
kubernetes-agent-ai-agent-xxxxxxxxxx-xxxxx    1/1     Running   0          1m
kubernetes-agent-ebpf-xxxxx                   1/1     Running   0          1m
kubernetes-agent-logs-xxxxx                   1/1     Running   0          1m
```
@tab GKE Autopilot
Il collector di nodo viene comunque eseguito e legge le metriche di kubelet senza `hostPath`, e un Deployment lettore di log legge i log dei pod tramite l'API di Kubernetes:

```text
NAME                                          READY   STATUS    RESTARTS   AGE
kubernetes-agent-xxxxxxxxxx-xxxxx             1/1     Running   0          1m
kubernetes-agent-ai-agent-xxxxxxxxxx-xxxxx    1/1     Running   0          1m
kubernetes-agent-logs-yyyyyyyyyy-yyyyy        1/1     Running   0          1m
kubernetes-agent-logs-xxxxx                   1/1     Running   0          1m
```
@tab EKS Fargate
Tre Deployment e nessun DaemonSet: Fargate assegna a ogni pod una propria micro-VM e non pianifica mai DaemonSet, quindi lì le metriche dei nodi non sono disponibili:

```text
NAME                                          READY   STATUS    RESTARTS   AGE
kubernetes-agent-xxxxxxxxxx-xxxxx             1/1     Running   0          1m
kubernetes-agent-ai-agent-xxxxxxxxxx-xxxxx    1/1     Running   0          1m
kubernetes-agent-logs-yyyyyyyyyy-yyyyy        1/1     Running   0          1m
```
:::

### Trova il cluster in OneUptime

Apri **Prodotti → Infrastruttura → Kubernetes → Tutti i cluster**. Il cluster compare con il suo `clusterName` entro pochi minuti, e i suoi nodi, pod e carichi di lavoro si riempiono. L'agente IA Kubernetes risulta connesso nella pagina **Agente** del cluster, sotto **IA**. La pagina **Topologia** del cluster disegna i suoi namespace, carichi di lavoro, pod e nodi su un'unica mappa, segnando ciò che richiede attenzione: vedi [Topologia](/docs/telemetry/topology#aprire-la-mappa-di-una-risorsa).
:::

## Installalo come componente aggiuntivo di Amazon EKS

Su Amazon EKS puoi anche aggiungere l'agent dalla console di EKS, dove è uno dei componenti aggiuntivi di AWS Marketplace. Non costa nulla, ed EKS lo installa, lo aggiorna e lo rimuove per te. Il componente aggiuntivo è questo chart, configurato come richiede un componente aggiuntivo:

- Invia i dati a OneUptime Cloud, `https://oneuptime.com`, a meno che tu non gli indichi l'URL del tuo OneUptime.
- Legge la chiave di acquisizione da un Secret Kubernetes creato da te, mai dalla configurazione del componente aggiuntivo, che EKS mostra in chiaro.
- Segnala il cluster a OneUptime con il suo nome EKS.
- Viene eseguito nel namespace `oneuptime-agent`.

:::steps
### Metti la tua chiave di acquisizione in un Secret

```bash
kubectl create namespace oneuptime-agent
kubectl create secret generic oneuptime-ingestion-key \
  --namespace oneuptime-agent \
  --from-literal=api-key="YOUR_ONEUPTIME_API_KEY"
```

### Aggiungi il componente aggiuntivo

Nella console di EKS, apri il tuo cluster, seleziona **Add-ons**, poi **Get more add-ons**, e scegli l'agent Kubernetes di OneUptime tra i componenti aggiuntivi di AWS Marketplace. Abbonati, il che è gratuito, e crealo. Oppure con la AWS CLI:

```bash
aws eks create-addon --cluster-name my-cluster --addon-name oneuptime_kubernetes-agent
```

### Verifica che sia in esecuzione

```bash
aws eks describe-addon --cluster-name my-cluster --addon-name oneuptime_kubernetes-agent --query addon.status
kubectl get pods -n oneuptime-agent
```

Il componente aggiuntivo è `ACTIVE` non appena i suoi pod sono in esecuzione, e il cluster compare in OneUptime con il suo nome EKS entro pochi minuti. Un pod che resta in `CreateContainerConfigError` non trova il Secret: crealo come nel primo passaggio, nel namespace `oneuptime-agent`.
:::

### Valori di configurazione del componente aggiuntivo

Impostali nelle **Optional configuration settings** della console di EKS, oppure con `--configuration-values` quando crei o aggiorni il componente aggiuntivo. Sono tutti facoltativi:

- `oneuptime.url`: l'indirizzo del tuo OneUptime. Il valore predefinito è `https://oneuptime.com`.
- `oneuptime.existingSecretName`: il Secret che contiene la chiave di acquisizione sotto `api-key`. Il valore predefinito è `oneuptime-ingestion-key`.
- `oneuptime.labels`: etichette di progetto per tutto ciò che invia questo cluster, come `{"team": "payments"}`.
- `preset`: `eks-fargate` per un cluster che gira solo su Fargate, altrimenti `standard`, il valore predefinito.
- `logs.enabled`, `ebpf.enabled` e `aiAgent.enabled`: i log dei pod, le tracce eBPF e l'[agente IA Kubernetes](#agente-ia-kubernetes), ciascuno attivo per impostazione predefinita.
- `kubeStateMetrics.enabled`: kube-state-metrics, disattivato per impostazione predefinita.
- `cost.enabled`: l'[osservabilità dei costi](/docs/telemetry/kubernetes-cost), `auto` per impostazione predefinita: attiva, tranne con il preset `eks-fargate`.
- `kubeletstats.nodesProxy`: se il ClusterRole dell'agent concede `nodes/proxy`, che raggiunge l'intera API del kubelet e non rispetta il CIS 5.1.10. `auto`, il valore predefinito, lo concede su EKS 1.34 e 1.35, i cui nodi possono eseguire kubelet precedenti alla 1.33. Imposta `false` quando ogni nodo esegue la 1.33 o successiva (`kubectl get nodes` mostra la versione di ogni nodo): un nodo con un kubelet precedente non invierebbe allora nessuna delle metriche di nodo, pod, container e volume che il suo kubelet riporta.

```bash
aws eks update-addon --cluster-name my-cluster --addon-name oneuptime_kubernetes-agent \
  --configuration-values '{"oneuptime": {"url": "https://oneuptime.example.com"}, "kubeStateMetrics": {"enabled": true}}'
```

Un aggiornamento sostituisce l'intera configurazione: un valore che ometti torna al suo valore predefinito. Le altre impostazioni del chart, come il profiler, le correzioni di OneUptime AI e i filtri per namespace, richiedono l'[installazione con Helm](#installa-lagent). Per passare un cluster dall'installazione con Helm al componente aggiuntivo, disinstalla prima la release Helm.

## Scegli un preset

`preset` sceglie i valori predefiniti che funzionano sulla tua piattaforma: se i log dei pod vengono letti dal nodo tramite `hostPath` o tramite l'API di Kubernetes, e quali carichi di lavoro possono essere eseguiti con privilegi.

| `preset` | Da usare per | Log dei pod | Metriche dei nodi |
| --- | --- | --- | --- |
| `standard` (predefinito) | Cluster autogestiti, **EKS on EC2**, **GKE Standard**, **AKS**, minikube, kind, k3s | Il collector di nodo legge `/var/log/pods` tramite `hostPath` (overhead minimo) | Metriche di kubelet, e cAdvisor e le metriche del sistema operativo del nodo se attivati |
| `gke-autopilot` | **GKE Autopilot** | Il lettore di log li legge tramite l'API di Kubernetes (niente `hostPath`, nessun accesso all'host) | Metriche di kubelet, e cAdvisor se attivato, senza `hostPath` |
| `eks-fargate` | **EKS Fargate** | Il lettore di log li legge tramite l'API di Kubernetes (niente `hostPath`, nessun accesso all'host) | Nessuna: Fargate non esegue DaemonSet |
| `openshift` | **OpenShift**: OpenShift Container Platform, ROSA, ARO, OKD | Il collector di nodo legge `/var/log/pods` tramite `hostPath`, sotto una security context constraint che il chart crea per lui | Metriche di kubelet, e cAdvisor e le metriche del sistema operativo del nodo se attivati |
| `openshift-restricted` | **OpenShift**, se un amministratore non vuole aggiungere una SCC | Il lettore di log li legge tramite l'API di Kubernetes (niente `hostPath`, nessun accesso all'host) | Metriche di kubelet, e cAdvisor se attivato, senza `hostPath` |

Se non sei sicuro, inizia con `standard`. Se l'installazione fallisce con un errore Pod Security che cita `hostPath`, reinstalla con `preset=gke-autopilot` (o `eks-fargate` su Fargate). GKE Autopilot ed EKS Fargate rifiutano anche i pod privilegiati, di cui hanno bisogno eBPF e il profiler, quindi questi due preset li omettono entrambi. Su OpenShift, usa `openshift`, oppure `openshift-restricted` se un amministratore non vuole aggiungere una SCC: vedi [OpenShift](#openshift).

## OpenShift

Installa con `--set preset=openshift`, come fa la scheda **OpenShift** qui sopra. OpenShift ammette un pod solo sotto una security context constraint (SCC) che il suo service account può usare, e finché un amministratore non concede di più, questa è `restricted-v2` (OpenShift 4.11 e versioni successive): niente volumi `hostPath`, niente container privilegiati e un ID utente preso dall'intervallo proprio del namespace. Per questo il preset:

- Crea due SCC, ciascuna usata solo dal service account dei propri pod:
  - una per il collector di nodo: mount `hostPath` in sola lettura, come root con il tipo SELinux `spc_t`, senza privilegi e con tutte le capability rimosse;
  - una per la strumentazione eBPF e il profiler: privilegiata, nel namespace PID dell'host. Solo finché uno dei due è attivo.
- Lascia che OpenShift scelga l'ID utente di tutti gli altri pod, che girano sotto `restricted-v2`.
- Applica `oneuptime.kubernetes.distribution=openshift` alla telemetria dell'agent, così la **Piattaforma** del cluster indica **OpenShift**, e aggiunge il cloud su cui gira il cluster (`cloud.provider`, `cloud.platform`), se ce n'è uno.

Creare le SCC richiede i permessi di cluster-admin. Senza il preset la release si installa, ma OpenShift non avvia mai i pod del collector di nodo e di eBPF dell'agent, e le note di installazione lo segnalano.

**Se un amministratore non vuole aggiungere una SCC,** installa invece con `--set preset=openshift-restricted`. Il chart allora non crea alcuna SCC e ogni pod gira sotto `restricted-v2`, come con `gke-autopilot`. Il cluster continua a comparire come OpenShift. In cambio rinunci a:

- I log dei pod dai nodi: il lettore di log li legge tramite l'API di Kubernetes, con una connessione di lunga durata per container.
- Le metriche del sistema operativo del nodo. Le metriche di nodo, pod e container restano: il collector di nodo legge il kubelet via rete.
- Le tracce eBPF e il profiler, qualunque cosa dicano `ebpf.enabled` e `profiling.enabled`. Per tracciare i tuoi servizi, invia le loro tracce con un SDK OpenTelemetry.
- I log di audit, che vengono letti dal nodo.

Per riaverli, passa a `openshift` con `--set preset=openshift` durante un aggiornamento, come cluster-admin.

**Cosa vedi in OneUptime.** L'agent legge anche gli oggetti propri di OpenShift, in sola lettura, e li mostra nelle pagine del cluster:

- La **Panoramica** del cluster si apre con una scheda **OpenShift**: la versione che esegue, se un aggiornamento è in corso o sta fallendo, e quanti dei suoi operatori di cluster sono integri, con ciò che riporta ciascuno degli altri. Un operatore non disponibile rende il cluster **Non integro**, e un operatore degradato o un aggiornamento che fallisce lo rende **Degradato**.
- **Route** e **Servizi**, sotto **Rete**: dove risponde ogni Route, come termina il TLS, a quali servizi invia il traffico e in quale quota, e perché un router l'ha rifiutata. La chiave TLS di una Route non lascia mai il cluster: l'agent la sostituisce prima di inviare la Route.
- I **DeploymentConfigs**, sotto **Carichi di lavoro**, si leggono come i Deployment: i loro rollout, CPU e memoria dei loro pod, e gli eventi dei ReplicationController e dei pod che eseguono.

**Avvisi su operatori e aggiornamenti.** La pagina **Raccomandazioni** di un cluster OpenShift offre **Cluster Operator Unavailable**, **Cluster Operator Degraded** e **Cluster Update Failing**. Ciascuno è un monitor dei log sugli snapshot che l'agent invia ogni `resourceSpecs.interval`. Genera un avviso quando due snapshot lo segnalano, così un operatore che cambia stato per un attimo durante un aggiornamento non genera nulla, e lo risolve quando uno snapshot dice che il problema è finito, mai perché l'agent ha smesso di inviare.

**Gli avvisi propri di OpenShift.** OpenShift include Prometheus e Alertmanager, con avvisi per i suoi operatori, etcd e i nodi. Per aprire un incidente in OneUptime per ciascuno, aggiungi nella console web un ricevitore webhook per OneUptime in **Administration → Cluster Settings → Configuration → Alertmanager**, come descrive [Prometheus Alertmanager](/docs/integrations/prometheus-alertmanager).

**Tracce dal tuo codice.** La strumentazione eBPF traccia HTTP, gRPC e SQL senza modifiche al codice. Per inviare tracce dagli SDK OpenTelemetry, o dal Red Hat build of OpenTelemetry, punta il loro exporter OTLP su OneUptime, come descrive [OpenTelemetry](/docs/telemetry/open-telemetry).

## Cosa viene raccolto

| Categoria | Dati |
| --- | --- |
| Metriche dei nodi | Utilizzo di CPU, memoria, file system e rete |
| Metriche dei pod | CPU, memoria, rete e riavvii |
| Metriche dei container | CPU e memoria per container |
| Metriche del cluster | Condizioni dei nodi, risorse allocabili, numero di pod |
| Eventi Kubernetes | Ogni evento, Warning e Normal, di ogni namespace e tipo di oggetto: vedi [Eventi Kubernetes](#eventi-kubernetes) |
| Log dei pod | stdout e stderr di ogni container (tramite `hostPath` sui cluster standard, tramite l'API di Kubernetes su Autopilot e Fargate) |
| Oggetti OpenShift (i preset OpenShift) | ClusterOperators, la ClusterVersion, Routes, DeploymentConfigs e Services: vedi [OpenShift](#openshift) |
| RBAC, account di servizio e NetworkPolicies | Roles, ClusterRoles e le loro associazioni, ServiceAccounts e NetworkPolicies, in sola lettura, ogni modifica appena avviene e tutti di nuovo ogni `resourceSpecs.watchResyncInterval`, per valutare l'hardening del cluster: vedi [Hardening del cluster](#hardening-del-cluster). Nessun Secret viene mai letto |
| Tracce applicative (eBPF, disattivate per impostazione predefinita) | Span HTTP, gRPC, SQL e Redis di ogni pod, senza SDK né modifiche al codice |
| Metriche RED HTTP (eBPF) | `http.server.request.duration` e le dimensioni del corpo di richiesta e risposta, per servizio |
| Grafo dei servizi (eBPF) | Archi di frequenza delle richieste, latenza ed errori tra chiamante e chiamato, che disegnano la mappa dei servizi |
| Metriche dei flussi di rete (eBPF) | Contatori di byte e pacchetti TCP e UDP da pod a pod, con i metadati Kubernetes |
| Statistiche TCP (eBPF) | Contatori di tempo di andata e ritorno, connessioni fallite e ritrasmissioni per nodo |
| Costi dei carichi di lavoro (disattivati per impostazione predefinita) | Spesa per namespace, carico di lavoro e pod, con capacità inutilizzata ed efficienza, anche come metriche su cui generare avvisi, e costi orari di nodi e volumi: vedi [Osservabilità dei costi di Kubernetes](/docs/telemetry/kubernetes-cost) |

## Eventi Kubernetes

L'agent invia a OneUptime ogni evento Kubernetes del cluster: da ogni namespace, compresi quelli di sistema come `kube-system` e `aks-istio-system`, su ogni tipo di oggetto, nodi e autoscaler quanto i pod, Warning e Normal allo stesso modo. Nessuna impostazione dell'agent li filtra. Kubernetes conserva un evento per circa un'ora; OneUptime lo conserva come log, finché la tua [conservazione dei dati](/docs/telemetry/data-retention) conserva i log.

### Trovare le avvertenze

- La pagina **Eventi** del cluster, sotto **Telemetria**, elenca ogni evento dal più recente, e si apre sulle avvertenze quando ce ne sono: un `OOMKilling` su un nodo, un `BackOff` su un pod, un `FailedGetResourceMetric` su un HPA. Restringila per namespace, tipo o motivo, e scegli un intervallo di tempo per guardare più indietro di quanto il cluster conservi gli eventi.
- Ogni pagina di nodo, pod, carico di lavoro, autoscaler, volume e namespace ha una scheda **Eventi**, il cui nome mostra il numero di avvertenze. La scheda di un carico di lavoro include gli eventi dei suoi pod, dove vengono segnalati i crash loop e i mount non riusciti.
- La **Panoramica** del cluster elenca le avvertenze più recenti in **Avvertenze recenti**, una riga per motivo e oggetto.

### Cosa mostra un evento

| Colonna | Cosa mostra |
| --- | --- |
| Evento | Il motivo, Warning o Normal, il messaggio e chi lo ha segnalato: `kernel-monitor` su un nodo, `kubelet`, `horizontal-pod-autoscaler` |
| Oggetto | A cosa si riferisce, con un link alla sua pagina in OneUptime, e accanto al nome il namespace in cui si trova l'evento; gli eventi di un nodo sono in `default`, come li elenca `kubectl get events` |
| Conteggio | Quante volte è successo: una ripetizione aumenta il conteggio invece di aggiungere una riga |
| Ultima volta visto | Quando è successo l'ultima volta; passa il puntatore sopra per vedere quando è successo la prima volta |

Su uno schermo largo meno di 1024 pixel, la colonna **Evento** mostra anche **Conteggio** e **Ultima volta visto**, che lì non hanno una colonna propria.

### Cercare gli eventi e ricevere avvisi

Ogni evento è anche un log. Un'avvertenza viene salvata con la gravità **Avviso**, e ciò che dice l'evento è nei suoi attributi:

| Attributo | Esempio |
| --- | --- |
| `k8s.event.type` | `Warning` |
| `k8s.event.reason` | `OOMKilling` |
| `k8s.event.message` | `Memory cgroup out of memory: Killed process 318623 (MainThread)` |
| `k8s.event.count` | `2` |
| `k8s.event.reporting_controller` | `kernel-monitor` |
| `k8s.object.kind` | `Node` |
| `k8s.object.name` | `aks-userpool-11935137-vmss00000o` |
| `k8s.namespace.name` | `default` |

Cercali in **Log**, oppure scarta quelli che non vuoi con un filtro di scarto. Per ricevere un avviso quando ne accade uno, attiva **Warning Events** nella pagina **Raccomandazioni** del cluster, oppure seleziona **Attiva gli avvisi per le avvertenze** in fondo alla sua pagina **Eventi**: un [monitor dei log](/docs/monitor/logs-monitor) sulle avvertenze del cluster, che genera un avviso per oggetto e motivo e lo risolve dopo 5 minuti senza una nuova avvertenza su di esso. Per ricevere avvisi solo per alcuni motivi, aggiungi `k8s.event.reason` al suo filtro.

## Hardening del cluster

La pagina **Conformità** di un cluster, sotto **Sicurezza**, valuta il cluster stesso nella sua sezione **Hardening del cluster**, rispetto a quattro framework. Legge ciò che l'agent invia già: i pod del cluster, i suoi namespace e, per il CIS Benchmark e la guida NSA/CISA, il suo RBAC, i suoi account di servizio e le sue NetworkPolicies. Con kube-bench attivo, valuta anche ciò a cui solo i nodi possono rispondere: vedi [Controlli dei nodi e del piano di controllo](#controlli-dei-nodi-e-del-piano-di-controllo). Il menu del cluster mostra la pagina non appena l'agent segnala i pod del cluster, che il cluster esegua o meno un database.

| Framework | Cosa valuta |
| --- | --- |
| **Pod Security Standards: Baseline** | Ogni carico di lavoro in esecuzione sul cluster, rispetto alla policy Baseline della versione di Kubernetes del cluster: container privilegiati, namespace, porte e percorsi dell'host, funzionalità aggiunte e ogni altro campo indicato dalla policy, letti dalla specifica di ogni pod |
| **Pod Security Standards: Restricted** | Gli stessi carichi di lavoro, rispetto alla policy Restricted: i controlli di Baseline e, in più, solo i tipi di volume che consente, l'esecuzione come utente diverso da root, nessuna escalation dei privilegi, un profilo seccomp e tutte le funzionalità rimosse |
| **CIS Kubernetes Benchmark v2.0** | I 27 controlli della sezione 5 a cui l'API di Kubernetes può rispondere: associazioni di ruolo che concedono cluster-admin, l'accesso ai Secret, `nodes/proxy` e gli altri diritti indicati dai suoi controlli, ruoli con caratteri jolly, gli account di servizio predefiniti, Pod Security Admission o un motore di policy in ogni namespace, NetworkPolicies, e ciò che esegue ogni pod. Con kube-bench attivo, anche i controlli dei nodi e del piano di controllo che verifica sui nodi |
| **NSA/CISA Kubernetes Hardening Guide v1.2** | Le raccomandazioni della guida che OneUptime può leggere: container non root, file system immutabili, nessun container privilegiato né namespace dell'host, e limiti di risorse su ogni container, letti dalla specifica di ogni pod; una NetworkPolicy di negazione predefinita, in entrambe le direzioni, in ogni namespace che esegue pod; il privilegio minimo in RBAC; e, con kube-bench attivo, le impostazioni di TLS, autenticazione, autorizzazione e audit del piano di controllo e dei kubelet |

Il riquadro di ogni framework mostra il suo punteggio, e quanti carichi di lavoro ha valutato e quanti non lo rispettano. I suoi controlli elencano prima quelli non soddisfatti: ognuno dice cosa trova di sbagliato e come correggerlo, ed elenca i carichi di lavoro, i ruoli, le associazioni di ruolo, gli account di servizio o i namespace che non lo rispettano, ciascuno con un link alla sua pagina, fino al container o al volume e al campo, come `securityContext.privileged`. Dove Sicurezza dei dati valuta i database in esecuzione sul cluster, questi restano più in basso, sotto **Database su questo cluster**.

I Pod Security Standards vengono valutati per la versione di Kubernetes del cluster stesso: quella del suo kubelet più recente, fino alla versione più recente nota a OneUptime. Un controllo aggiunto da una versione successiva conta solo da quella versione in poi, e la pagina indica rispetto a quale versione ha valutato.

Senza kube-bench, gli altri 104 controlli del benchmark verificano i file e i kubelet dei nodi o le opzioni del piano di controllo, oppure richiedono la revisione di una persona. Nessuna API risponde a questi controlli, quindi sono elencati sotto **Non valutati qui**, raggruppati per motivo, e non contano mai come soddisfatti o non soddisfatti. Su un piano di controllo gestito, come EKS, GKE o AKS, la pagina indica che rientrano nel benchmark del provider.

Le raccomandazioni della guida NSA/CISA a cui nulla di ciò che OneUptime legge può rispondere, come la scansione delle immagini alla ricerca di vulnerabilità o la cifratura dei Secret a riposo, sono elencate allo stesso modo nell'elenco **Non valutati qui** proprio della guida, ciascuna con la sua sezione della guida. Un controllo la cui fonte il cluster non ha inviato, come un'impostazione del kubelet prima che kube-bench venga eseguito, risulta *non valutato* e non conta né come soddisfatto né come non soddisfatto.

### Controlli dei nodi e del piano di controllo

I controlli dei nodi e del piano di controllo del benchmark, le opzioni dell'API server, del controller manager, dello scheduler, di etcd e del kubelet e i permessi dei loro file, si possono leggere solo sui nodi. Con `compliance.nodeBenchmark.enabled`, l'agent esegue lì [kube-bench](https://github.com/aquasecurity/kube-bench) ogni sei ore, e la pagina valuta ogni verifica di kube-bench come un controllo del CIS Benchmark, non soddisfatto per ogni nodo che non lo rispetta, con gli interruttori e il pulsante **Accetta** di ogni controllo. kube-bench è disattivato per impostazione predefinita, a causa di ciò che richiede:

- A ogni esecuzione, il suo pod gira come root nel namespace dei processi del nodo (`hostPID`), cosa che serve a kube-bench per leggere le righe di comando dei componenti. Non è privilegiato: rimuove tutte le funzionalità Linux tranne `DAC_OVERRIDE`, vieta l'escalation dei privilegi e gira su un file system root in sola lettura.
- Monta in sola lettura le directory Kubernetes del nodo: `/etc/kubernetes`, che su un nodo del piano di controllo contiene la chiave della CA del cluster e `admin.conf`, e `/var/lib/kubelet`, che contiene i volumi di ogni pod di quel nodo, Secret compresi.
- La sua immagine è di Aqua Security, non di OneUptime. Fissala per digest con `compliance.nodeBenchmark.image.digest`, e puntala al tuo mirror con `compliance.nodeBenchmark.image.repository`.
- Il suo account di servizio non monta alcun token e non è associato ad alcun ruolo, e una NetworkPolicy tiene i suoi pod fuori dalla rete. Scrive il numero e il risultato di ogni verifica come messaggio di terminazione del suo container, che gli snapshot delle risorse dell'agent inviano già.

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set compliance.nodeBenchmark.enabled=true
```

Per eseguirlo subito, invece che alla prossima ora pianificata:

```bash
kubectl create job --from=cronjob/kubernetes-agent-kube-bench-workers kube-bench-now -n oneuptime-agent
```

kube-bench esegue il benchmark della piattaforma del cluster, scelto in base alla sua versione di Kubernetes: il CIS Amazon EKS Benchmark su EKS, il CIS GKE Benchmark su GKE e il benchmark generico altrove. Su AKS, aggiungi `--set compliance.nodeBenchmark.benchmark=aks-1.8`; dove un cluster gestito ha eseguito il benchmark generico, la pagina indica quale impostare. Su un piano di controllo gestito, kube-bench valuta i nodi worker, e i controlli del piano di controllo restano di competenza del provider, perché nessun pod può leggerli. kube-bench è escluso su GKE Autopilot, EKS Fargate e OpenShift. Il README del chart elenca ogni valore, e ciò che il benchmark di ogni piattaforma lascia senza risposta.

**Nodi letti da kube-bench** elenca i nodi su cui kube-bench è stato eseguito l'ultima volta, con il benchmark eseguito, quando, e perché un'esecuzione non è riuscita a terminare. Le verifiche che il suo benchmark contrassegna come manuali sono elencate per numero sotto **Non valutati qui**, per la revisione di una persona.

### Accettare un risultato

**Accetta** su un risultato in errore chiede il motivo, poi conta quell'oggetto come in regola per il controllo, o per tutti i controlli del framework, finché l'accettazione non scade o non la revochi con **Revoca**. Ogni controllo elenca a parte i suoi risultati accettati, e **Risultati accettati** li elenca tutti, con chi ha accettato ciascuno, quando e perché.

Dove un carico di lavoro che non rispetta il controllo è dell'agent stesso, il suo collector di nodo, la strumentazione eBPF, il profiler o kube-bench, il risultato lo indica, insieme al motivo per cui l'agent ha bisogno di ciò che il controllo rifiuta e al valore che lo rimuove. **Accetta con questo motivo** apre la finestra di dialogo con quel motivo già compilato, per tutti i controlli del framework.

### Disattivare un framework, un controllo o un namespace

Disattiva ciò che non riguarda un cluster. Ogni interruttore è proprio del cluster e chiede il motivo, e la pagina conserva chi lo ha disattivato, quando e perché:

- L'interruttore **Si applica qui** di un framework esclude il cluster da quel framework. Il framework viene raccolto sotto **Disattivati**, in una sezione chiusa, con il suo interruttore per riattivarlo.
- L'interruttore di un controllo esclude quel controllo dal punteggio del cluster.
- L'interruttore di un namespace, sotto ogni framework, esclude da quel framework tutto ciò che si trova nel namespace, come Pod Security Admission esenta un namespace.

### Esportare un framework

**Esporta CSV** ed **Esporta JSON** scaricano il report di un framework: ogni controllo, se è soddisfatto, cosa non lo rispetta e come correggerlo, cosa non viene valutato e perché, e la versione di Kubernetes rispetto a cui è stato valutato. Il JSON del CIS Benchmark contiene anche i nodi letti da kube-bench.

### Cosa legge l'agent per la valutazione

`resourceSpecs.compliance` (attivo per impostazione predefinita) legge Roles, ClusterRoles e le loro associazioni, ServiceAccounts e NetworkPolicies, con `get`, `list` e `watch` su di essi e nient'altro. L'agent li osserva, così ogni modifica raggiunge OneUptime appena avviene, e li rilegge tutti ogni `resourceSpecs.watchResyncInterval`; con `resourceSpecs.watch=false` li legge invece ogni `resourceSpecs.interval`. Nessun Secret viene mai letto: un ServiceAccount nomina soltanto i propri Secret di token, e OneUptime scarta perfino i nomi. Se è disattivato (`--set resourceSpecs.compliance=false`), i controlli del benchmark su RBAC, account di servizio e NetworkPolicies risultano *non valutati*, e i Pod Security Standards vengono comunque valutati a partire dai pod.

### I permessi dell'agent stesso

L'agent legge ogni kubelet tramite le sottorisorse con cui il kubelet autorizza i suoi percorsi: `nodes/stats` per le sue statistiche, `nodes/metrics` per cAdvisor e `nodes/pods` per l'elenco dei pod di un nodo, che un kubelet consente da Kubernetes 1.33. `nodes/proxy` raggiunge l'intera API del kubelet, e un'associazione di ruolo che lo concede non rispetta il CIS 5.1.10, quindi l'agent lo concede solo dove nulla di più ristretto funziona:

| Valore | Quando l'agent concede `nodes/proxy` |
| --- | --- |
| `kubeletstats.nodesProxy` | `auto` (il valore predefinito) lo concede finché il cluster esegue una versione di Kubernetes precedente alla 1.36, i cui kubelet possono essere precedenti alla 1.33 e consentire di elencare i pod di un nodo solo con `nodes/proxy`. Imposta `false` quando ogni nodo esegue la 1.33 o successiva, oppure `true` per i kubelet con `KubeletFineGrainedAuthz` disattivato |
| `cost.prometheus.nodesProxy` | `auto` (il valore predefinito) lo concede solo con il preset `eks-fargate`, dove nessun pod raggiunge il kubelet di un nodo e il Prometheus dei costi legge cAdvisor tramite l'API server. Ovunque altrove, legge il kubelet di ogni nodo sulla porta 10250 |

Dove l'associazione di ruolo dell'agent stesso non rispetta il 5.1.10, la pagina indica che l'associazione è dell'agent, perché concede `nodes/proxy` e il valore che lo rimuove.

Sul componente aggiuntivo di Amazon EKS, che non accetta un `--set` di Helm, la pagina indica invece il valore di configurazione del componente aggiuntivo: `{"kubeletstats": {"nodesProxy": false}}`, quando ogni nodo esegue la 1.33 o successiva. Il componente aggiuntivo non ha `cost.prometheus.nodesProxy`: con il preset `eks-fargate` e i costi attivati, solo `{"cost": {"enabled": false}}` rimuove `nodes/proxy`.

## Opzioni di configurazione

Ogni opzione qui sotto è un valore Helm. Impostala durante l'installazione, oppure su un agent già installato con `helm upgrade ... --reset-then-reuse-values --set <value>`.

### Conservare la chiave di acquisizione in un Secret

`--set oneuptime.ingestionKey` (o il precedente `--set oneuptime.apiKey`) conserva la chiave nei valori della release, che Helm salva a ogni revisione. Per tenerla fuori dai valori, metti la chiave in un Secret nel namespace dell'agent, sotto `api-key`, e indica invece quel Secret:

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

Ogni carico di lavoro dell'agent legge quindi la chiave da quel Secret, e il chart non crea un proprio Secret. Imposta `oneuptime.ingestionKey` (o il precedente `oneuptime.apiKey`) o `oneuptime.existingSecretName`, non entrambi: il chart rifiuta i due insieme. Il Secret può provenire da qualunque cosa ne scriva uno, come l'External Secrets Operator.

### Filtro per namespace

`namespaceFilters.rules` applica pattern di namespace a quattro ambiti, ciascuno per conto proprio:

| Ambito | Dove filtra | Cosa riguarda |
| --- | --- | --- |
| `podLogs` | Nel receiver filelog di hostPath o nel lettore di log dell'API | Solo stdout e stderr dei pod; gli eventi Kubernetes e i log di audit non sono interessati |
| `ebpfDiscovery` | Nella scoperta dei processi di OBI | Sia le tracce eBPF sia le metriche eBPF dei carichi di lavoro corrispondenti |
| `metrics` | Nel collector, dopo l'aggiunta dei metadati Kubernetes | Serie di metriche con namespace; le serie di nodo e di cluster senza namespace vengono mantenute |
| `traces` | Nel collector, dopo l'aggiunta dei metadati Kubernetes | Sia gli span eBPF sia gli span che le applicazioni inviano tramite OTLP |

Un pattern corrisponde al nome completo del namespace e può usare `*` (`team-*`). Se un ambito ha una regola `include`, per quell'ambito vengono mantenuti solo i namespace corrispondenti, e le regole `exclude` hanno sempre la precedenza. La regola predefinita esclude `kube-system` solo da `podLogs` e `ebpfDiscovery`.

Per limitare i log dei pod e la scoperta eBPF ad alcuni namespace:

```bash
helm install kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --create-namespace \
  --set oneuptime.url="YOUR_ONEUPTIME_URL" \
  --set oneuptime.ingestionKey="<YOUR_INGESTION_KEY>" \
  --set clusterName="my-cluster" \
  --set-json 'namespaceFilters.rules=[{"action":"include","namespaces":["default","production","staging"],"scopes":["podLogs","ebpfDiscovery"]}]'
```

Per fermare i log di un namespace rumoroso mantenendo le sue tracce eBPF, la mappa dei servizi e le metriche, limita l'esclusione a `podLogs`:

```bash
  --set-json 'namespaceFilters.rules=[{"action":"exclude","namespaces":["kube-system"],"scopes":["podLogs","ebpfDiscovery"]},{"action":"exclude","namespaces":["noisy-*"],"scopes":["podLogs"]}]'
```

Le regole `podLogs` ed `ebpfDiscovery` filtrano alla fonte: i file di log esclusi non vengono mai aperti e i carichi di lavoro esclusi non vengono mai strumentati. Le regole `metrics` e `traces` agiscono dopo, nel collector, una volta associato il namespace ai dati.

#### Filtrare metriche e tracce per namespace

Aggiungi questi ambiti a una regola per filtrare anche le metriche o gli span con namespace:

```bash
  --set-json 'namespaceFilters.rules=[{"action":"exclude","namespaces":["kube-system","noisy-*"],"scopes":["podLogs","ebpfDiscovery","metrics","traces"]}]'
```

> [!NOTE]
> Le metriche a livello di nodo e di cluster vengono sempre mantenute. Un namespace appartiene a un pod, non a un nodo, quindi serie come la CPU del nodo, la memoria del nodo e l'utilizzo del file system non hanno nulla con cui corrispondere e non vengono mai scartate: una regola limitata a `metrics` riduce le serie per pod senza nascondere un nodo che si sta guastando.

Gli eventi Kubernetes non vengono filtrati per namespace nell'agent: li invia tutti, compresi quelli dei namespace di sistema. Per scartarne alcuni, usa **Log → Impostazioni → Filtri di scarto** in OneUptime, che possono confrontare il `k8s.namespace.name` di un evento.

### Saltare i log di un pod

Un pod che invia da sé i propri log via OTLP li scrive anche su stdout, quindi l'agente invierebbe ogni riga una seconda volta: senza il suo ID di traccia, con una severità dedotta dallo stream e sotto il nome del workload. Annota il template del pod di un workload del genere e l'agente lascerà stare il suo stdout e il suo stderr in entrambe le modalità di log:

```yaml
spec:
  template:
    metadata:
      annotations:
        oneuptime.com/pod-logs: "false"
```

Il collector di nodo scarta i record del pod prima che lascino il nodo, e il lettore di log non apre alcuno stream per esso. Conta solo il valore `"false"`. Le tracce eBPF del pod, le sue metriche e gli eventi Kubernetes che lo riguardano non sono interessati.

Il chart Helm di OneUptime annota così i propri pod mentre `openTelemetryExporter` ne invia i log; imposta `openTelemetryExporter.skipAgentPodLogs` su `false` per mantenere la copia dell'agente. L'output che il logger del pod non vede mai, come il messaggio di crash di un runtime, resta allora solo in `kubectl logs`; l'agente segnala comunque il riavvio e il suo motivo.

### Filtraggio per severità dei log

`filters.logs.minSeverity` scarta i record dei log dei pod al di sotto di una severità, nell'agent, prima che venga inviato qualsiasi cosa:

```bash
  --set filters.logs.minSeverity=WARN
```

Accetta `TRACE`, `DEBUG`, `INFO`, `WARN`, `ERROR` e `FATAL`. `WARN` mantiene WARN, ERROR e FATAL e scarta INFO, DEBUG e TRACE; il valore predefinito (`""`) mantiene tutto. Si applica in entrambe le modalità dei log (tramite il collector in modalità `daemonset`, dentro il lettore di log in modalità `api`), quindi un preset non lo disattiva mai a tua insaputa.

I runtime dei container non registrano alcuna severità, quindi l'agent legge il livello che ogni riga indica: una parola di livello (`[ERROR]`, `WARN:`, `"level":"info"`, …), la prima lettera di una riga di klog (`I`, `W`, `E`, `F`), il `LOG:` di PostgreSQL o il `"level":30` di pino. Il traceback di un'eccezione o un panic conta come ERROR. Cosa succede a una riga che non indica alcun livello dipende dalla modalità dei log, perché le due modalità sanno cose diverse:

| Modalità | Una riga senza livello | Perché |
| --- | --- | --- |
| `daemonset` | `stdout` conta come INFO (scartata da una soglia WARN); `stderr` non ha severità, appare come Non specificato e viene mantenuta | Il runtime dei container registra da quale flusso proviene ogni riga. stdout è l'output ordinario di un programma, ma i programmi scrivono su stderr la diagnostica di ogni livello, quindi una riga di stderr non dice nulla del suo livello. |
| `api` | Sempre mantenuta | L'API `pods/log` di Kubernetes unisce stdout e stderr in un unico flusso senza indicazione per riga, quindi invece di tirare a indovinare l'agent mantiene la riga. |

La modalità `api` scarta quindi, di proposito, strettamente meno della modalità `daemonset`: non può distinguere una riga di stderr che non indica alcun livello, come un `npm ERR!`, dall'output ordinario, e cancellarla in silenzio è proprio l'errore da cui una soglia dovrebbe proteggerti. In modalità ibrida (`logs.windowsPods.enabled`) valgono entrambe le righe, in base al sistema operativo del nodo: i pod Linux seguono `daemonset`, i pod Windows `api`.

In entrambe le modalità gli eventi su più righe vengono ricomposti prima del filtraggio, quindi uno stack trace Java viene giudicato in base alla sua prima riga e mantenuto o scartato per intero.

> [!IMPORTANT]
> Gli eventi Kubernetes e le specifiche delle risorse non vengono mai filtrati da questa impostazione. Arrivano dall'API di Kubernetes senza una severità propria, quindi una soglia cancellerebbe l'intero feed, compresi gli avvisi `FailedScheduling`, `BackOff` e `OOMKilling` che più ti servono. Sono pochi e preziosi, quindi l'agent li invia sempre; per sfoltirli, usa **Log → Impostazioni → Filtri di scarto** in OneUptime.

### Leggere un formato di log proprio

L'agent legge i livelli dei formati che scrive la maggior parte dei programmi. Per un formato che non legge, come uno interno, aggiungi i tuoi operators del collector con `logs.extraOperators`. Vengono eseguiti su ogni riga di log dei pod in modalità `daemonset`, dopo che l'agent ha ricomposto la riga e letto il suo pod e il suo flusso, e prima che ne legga il livello.

Per impostare il livello di una riga, scrivilo in `attributes.severity_text` come una parola che l'agent legge, ad esempio `ERROR`, `warn`, `critical` o una lettera di klog. L'agent lo legge prima di qualsiasi suo lettore e lo memorizza come OneUptime memorizza quella parola ovunque altrove. Poi passa la riga a `severity-router`, il primo passaggio dell'agent, oppure lasciala proseguire verso il tuo operator successivo.

Per righe come `<<E>> payment failed` e `SEV1 checkout is down`:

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

Il chart controlla gli operators quando installi o aggiorni. Un valore che il collector rifiuterebbe fa fallire `helm install` con un messaggio che nomina l'operator, invece di lasciare un DaemonSet che si riavvia di continuo: un tipo che il collector di `image.tag` non ha, un'impostazione di cui il tipo ha bisogno, un campo, un id già in uso, un `output` che non punta a nulla, una regex o una stringa in un'espressione. Nella stringa di un'espressione il backslash di una regex si scrive due volte, come in `"^\\d+ "`, oppure la regex va in una stringa raw, tra apici inversi. Il resto di un'espressione viene compilato dal collector all'avvio.

Il chart rifiuta anche tre tipi di operator che il collector eseguirebbe, e dice perché:

- Uno che imposta da sé la severità della riga, come un `severity_parser`, un `syslog_parser` o il blocco `severity` di un parser. L'agent legge il livello di ogni riga dopo i tuoi operators e la sovrascriverebbe, quindi scrivi invece il livello in `attributes.severity_text`.
- Un router senza `default`, o una route senza `output`. Le righe che non passa a nessun operator vengono scartate.
- Il parser `container`. L'agent ha già letto il formato del runtime dei container, quindi i tuoi operators vedono la riga così come l'ha scritta il programma.

`logs.extraOperators` richiede la modalità `daemonset`. Il lettore di log della modalità `api` non esegue operators del collector, quindi lì il chart rifiuta l'impostazione, e i pod Windows di un'installazione ibrida (`logs.windowsPods.enabled`) non la ricevono.

### Includere o escludere metriche per nome

`filters.metrics` decide quali metriche lasciano il cluster, su tutti i receiver.

Scarta alcune metriche rumorose (una denylist, di solito ciò che vuoi):

```bash
  --set-json 'filters.metrics.exclude=["k8s.pod.network.errors","k8s.node.network.errors"]'
```

Invia solo un insieme fisso (una allowlist: tutto il resto viene scartato):

```bash
  --set-json 'filters.metrics.include=["k8s.pod.cpu.utilization","k8s.pod.memory.usage"]'
```

Confronta per pattern invece che per nome esatto:

```bash
  --set filters.metrics.matchType=regexp \
  --set-json 'filters.metrics.exclude=["^container_network_"]'
```

| Chiave | Significato |
| --- | --- |
| `filters.metrics.exclude` | Nomi delle metriche da scartare. Applicata dopo `include`, quindi un'esclusione ha sempre la precedenza. |
| `filters.metrics.include` | Se non è vuota, vengono inviate solo queste metriche. |
| `filters.metrics.matchType` | `strict` (il nome esatto, il valore predefinito) o `regexp` (RE2, non ancorata). |

- `regexp` non è ancorata: `system.cpu` corrisponde anche a `system.cpu.time`. Ancorala (`^system\.cpu$`) quando intendi esattamente una metrica.
- RE2 non supporta il lookahead, quindi `^(?!container_)` non si compila. Esprimi "tutto tranne" con `include`, non con un pattern negativo.
- `include` vale per tutti i receiver insieme. Una allowlist che dimentica una metrica rimuove in silenzio i monitor costruiti su di essa, quindi preferisci `exclude`, a meno che tu non voglia un insieme chiuso.
- Usa `--set-json` (o un file di valori) per le liste: un semplice `--set` sostituisce una lista invece di aggiungervi elementi.

> [!WARNING]
> Prova un pattern prima di distribuirlo. Il collector compila i pattern all'avvio, quindi uno non valido non si comporta male in silenzio: il collector si rifiuta di partire e va in crash-loop, portandosi dietro i log di quel collector oltre alle sue metriche. Helm non sa compilare RE2, quindi `helm upgrade` accetta un pattern errato senza obiezioni.

### Campionamento delle tracce

I filtri qui sopra rimuovono una categoria di telemetria: un namespace, una severità, un nome di metrica. Il campionamento mantiene ogni categoria e invece dirada la popolazione. Imposta `sampling.traces.percentage` sulla quota di tracce da mantenere:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set sampling.traces.percentage=10
```

Così viene mantenuta una traccia su dieci e le altre nove vengono scartate nell'agent, prima che lascino il cluster.

- **Ottieni tracce intere, non frammenti.** La decisione è un hash dell'ID della traccia, non un lancio di moneta per ogni span, quindi tutti gli span di una traccia vengono mantenuti o scartati insieme, e le tracce che sopravvivono si leggono dall'inizio alla fine.
- **I monitor basati sulle metriche non cambiano.** OBI calcola le metriche RED eBPF (frequenza delle richieste, tasso di errore, durata) da ogni richiesta, e queste passano per la pipeline delle metriche, in cui il campionatore non si trova. Al 10% ottieni un decimo delle tracce e frequenza, errori e latenza esatti.
- **I monitor basati sugli span invece sì.** Tutto ciò che OneUptime conta a partire dagli span stessi cala insieme al tasso: vedi l'avvertenza qui sotto.

| Chiave | Significato |
| --- | --- |
| `sampling.traces.percentage` | La percentuale di tracce da mantenere, da 0 a 100. Predefinito `100` (mantieni tutto). |
| `sampling.traces.hashSeed` | Il seed dell'hash dell'ID della traccia. Predefinito `22`. |

- `0` non mantiene alcuna traccia. È un tasso, non un interruttore: cancella ogni traccia mentre il DaemonSet eBPF continua a girare e a costare. Per non avere tracce, usa `ebpf.enabled=false`; per non avere tracce ma avere le metriche RED e la mappa dei servizi, lascia eBPF attivo e imposta `0` di proposito.
- Si applica solo quando `ebpf.enabled` è attivo: altrimenti non c'è una pipeline delle tracce e il valore non ha effetto.
- Campiona solo le tracce. Di proposito non esistono `sampling.logs` né `sampling.metrics`: vedi la nota qui sotto.
- Le frazioni richiedono `--set-json` e hanno un limite minimo. `--set sampling.traces.percentage=0.5` fallisce, perché Helm legge `0.5` come stringa: usa `--set-json 'sampling.traces.percentage=0.5'` o un file di valori. Sotto circa `0.0061` il tasso viene arrotondato a zero e si comporta esattamente come `0`, senza errori; `0.01` (una su diecimila) è il valore più piccolo che fa quello che dice.
- Più cluster funzionano senza configurazione aggiuntiva. Due agent mantengono la stessa traccia solo se concordano sia su `hashSeed` sia su `percentage`, ed entrambi hanno gli stessi valori predefiniti ovunque, quindi una traccia che attraversa due cluster sopravvive intera. Cambia `hashSeed` solo per rendere indipendenti due livelli di campionamento: con lo stesso seed, un tasso più basso mantiene un sottoinsieme delle tracce del tasso più alto.
- I log dei pod non vengono mai campionati, quindi con `ebpf.logToTraceCorrelation: true` ogni record di log continua a portare un ID di traccia mentre esiste solo la quota mantenuta di quelle tracce. Circa il (100 − `percentage`)% dei record di log rimanda quindi a una traccia che non esiste; passare da una traccia ai suoi log non è interessato.

> [!WARNING]
> Ricalibra i monitor basati sugli span quando imposti questo valore. Il campionamento riduce gli span che raggiungono OneUptime, quindi tutto ciò che li conta conta di meno: un monitor **Tracce** su `Span Count` e un monitor **Eccezioni** su `Exception Count` vedono circa il `percentage`% del volume del giorno prima. Una soglia tarata sul traffico non campionato smette in silenzio di essere superata: il monitor non segnala errori, semplicemente tace. Dividi quelle soglie per lo stesso fattore; il tasso vale per tutto il cluster, quindi nessun servizio può esserne escluso. Il raggruppamento degli errori peggiora più che linearmente: un'eccezione frequente compare ancora, ma un caso raro e isolato è più probabile che sparisca del tutto piuttosto che comparire un decimo delle volte.

> [!NOTE]
> Perché non esiste il campionamento di log o metriche: il campionatore del collector non sa campionare le metriche. Sa campionare i log, ma ricava la sua casualità dall'ID della traccia, che i log dei pod non hanno, quindi ogni record di log produrrebbe lo stesso hash e un tasso per i log manterrebbe tutto o cancellerebbe tutto a seconda del seed. Invece di offrire un'impostazione che cancella in silenzio i tuoi log, il chart non ne offre nessuna. Sfoltisci i log con [Filtraggio per severità dei log](#filtraggio-per-severità-dei-log) e [Filtro per namespace](#filtro-per-namespace), che sono precisi su ciò che rimuovono.

### Disattivare la raccolta dei log

Se non ti servono i log dei pod:

```bash
helm install kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --create-namespace \
  --set oneuptime.url="YOUR_ONEUPTIME_URL" \
  --set oneuptime.ingestionKey="<YOUR_INGESTION_KEY>" \
  --set clusterName="my-cluster" \
  --set logs.enabled=false
```

Le tue metriche non sono interessate: il collector di nodo continua a girare per raccoglierle, e smette solo di leggere i log dei pod. Si fermano gli avvisi basati sui log, nient'altro.

### Forzare una modalità di raccolta dei log

`logs.mode` sostituisce la scelta del preset e ha sempre la precedenza:

- `logs.mode=daemonset`: il DaemonSet di hostPath (overhead minimo; richiede `hostPath`).
- `logs.mode=api`: il Deployment del lettore di log dell'API di Kubernetes (funziona su qualsiasi cluster).
- `logs.mode=disabled`: nessun log dei pod.

La modalità decide solo da dove provengono i log dei pod: le metriche dei nodi vengono raccolte in ogni caso, quindi `api` e `disabled` mantengono le metriche di kubelet, cAdvisor e dell'host. L'eccezione è la piattaforma: EKS Fargate non può pianificare alcun DaemonSet, quindi non ha un collector di nodo né metriche di nodi, pod o container. GKE Autopilot esegue il collector di nodo ma blocca `hostPath`, quindi raccoglie le metriche di kubelet senza quelle di `hostmetrics` (I/O del disco, inode, errori delle schede di rete), che leggono `/proc` e `/sys` dell'host.

Sui cluster con pool di nodi Windows, la modalità `daemonset` copre solo i nodi Linux, perché ogni immagine dell'agent è solo per Linux. Aggiungi `--set logs.windowsPods.enabled=true` per eseguire accanto il lettore di log dell'API solo per i pod sui nodi Windows: i pod Linux mantengono la lettura dei file locale al nodo, e i due non inviano mai due volte la stessa riga. Il lettore gira dall'immagine `oneuptime/agent`, che rispetta la restrizione, e il chart rifiuta i valori che nominano ancora l'immagine `kubernetes-log-tailer` che ha sostituito.

### Attivare il monitoraggio del piano di controllo

La pagina **Piano di controllo** del cluster mostra i grafici di etcd, dell'API server, dello scheduler e del controller manager. Attiva `controlPlane.enabled` e l'agent legge l'API server dove risponde all'interno di qualsiasi cluster, `https://kubernetes.default.svc:443/metrics`, con il token del suo service account:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --reset-then-reuse-values \
  --set controlPlane.enabled=true \
  --set "controlPlane.apiServer.endpoints={https://kubernetes.default.svc:443/metrics}"
```

Quell'indirizzo è il valore predefinito del chart per `controlPlane.apiServer.endpoints`; impostarlo comunque sposta anche una release che ha mantenuto il valore predefinito `localhost` di un chart precedente.

etcd, lo scheduler e il controller manager girano sui nodi del piano di controllo, e la raccolta avviene nel pod dell'agent, che non ha la rete dell'host: lì `localhost` è il pod stesso. Per questo `controlPlane.etcd.endpoints`, `controlPlane.scheduler.endpoints` e `controlPlane.controllerManager.endpoints` restano vuoti finché non elenchi l'indirizzo di ogni nodo, e un componente senza endpoint non viene raccolto:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --reset-then-reuse-values \
  --set controlPlane.enabled=true \
  --set "controlPlane.scheduler.endpoints={https://10.0.0.10:10259/metrics}" \
  --set "controlPlane.controllerManager.endpoints={https://10.0.0.10:10257/metrics}" \
  --set "controlPlane.etcd.endpoints={http://10.0.0.10:2381/metrics}"
```

Un endpoint viene raccolto tramite HTTPS con il token del service account, a meno che non inizi con `http://`, nel qual caso viene raccolto in HTTP semplice; gli endpoint di un componente condividono un unico schema. Dove un componente non è raggiungibile ai suoi endpoint, la sua raccolta fallisce a ogni intervallo: il collector registra un errore di scrape e segnala il target come non raggiungibile, e nient'altro cambia.

- **Lo scheduler** (`10259`) e **il controller manager** (`10257`) servono HTTPS e accettano il token, ma kubeadm li vincola a `127.0.0.1` sui nodi del piano di controllo: serve un `--bind-address` che il pod dell'agent possa raggiungere.
- **etcd** espone le sue metriche in HTTP semplice sulla `2381` (il `--listen-metrics-urls` di kubeadm, vincolato a `127.0.0.1` finché non aggiungi l'indirizzo del nodo), come sopra. La sua porta client, la `2379`, serve HTTPS e chiede un certificato client: mettine uno in un Secret nel namespace dell'agent, sotto le chiavi `ca.crt`, `tls.crt` e `tls.key`, e indicalo in `controlPlane.etcd.clientCertSecret`. Su un nodo del piano di controllo kubeadm va bene il certificato del client di health check:

```bash
kubectl -n oneuptime-agent create secret generic etcd-client-cert \
  --from-file=ca.crt=/etc/kubernetes/pki/etcd/ca.crt \
  --from-file=tls.crt=/etc/kubernetes/pki/etcd/healthcheck-client.crt \
  --from-file=tls.key=/etc/kubernetes/pki/etcd/healthcheck-client.key
```

**Su OpenShift,** `--set controlPlane.enabled=true` basta per lo scheduler e il controller manager, su entrambi i preset OpenShift. OpenShift esegue più repliche di ciascuno dietro un Service, quindi l'agent trova ogni replica negli EndpointSlice del Service e la legge singolarmente, con il token del suo account di servizio. `controlPlane.scheduler.endpoints` e `controlPlane.controllerManager.endpoints` hanno ancora la precedenza quando li imposti. etcd chiede un certificato client, quindi non viene letto finché `controlPlane.etcd.clientCertSecret` non nomina un Secret che ne contiene uno. Il monitoraggio di OpenShift ne ha uno: copialo, come cluster-admin, in un Secret con le tre chiavi che il chart legge:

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

La copia non segue la rotazione di quel certificato da parte di OpenShift, quindi esegui di nuovo questi comandi quando le metriche di etcd si fermano. Un control plane ospitato (ROSA con HCP, HyperShift) esegue questi componenti fuori dal cluster: l'agent non ne trova nessuno e lì quelle schede restano vuote.

I servizi Kubernetes gestiti (EKS, GKE, AKS) non espongono etcd, lo scheduler né il controller manager, quindi lì quelle schede restano vuote. Finché le metriche di una scheda non arrivano, la pagina **Piano di controllo** mostra al posto dei suoi grafici cosa impostare, con il comando da copiare.

### Attivare le metriche di CoreDNS

La scheda **CoreDNS** della pagina **Piano di controllo** mostra i grafici delle query DNS, della latenza, della cache e dell'inoltro. La loro raccolta è disattivata per impostazione predefinita:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --reset-then-reuse-values \
  --set coreDns.enabled=true
```

L'agent raccoglie la porta `9153` dei pod con l'etichetta `k8s-app=kube-dns` in `kube-system`, cioè il modo in cui CoreDNS gira sui cluster kubeadm, EKS e AKS. Se il tuo gira altrove, imposta anche `coreDns.namespace`, `coreDns.service` (l'etichetta `k8s-app`) e `coreDns.port`. GKE usa kube-dns (dnsmasq) o Cloud DNS invece di CoreDNS, quindi lì la scheda resta vuota.

### Attivare le metriche del service mesh

La pagina **Service Mesh** del cluster mostra i grafici di Istio e Linkerd. L'agent raccoglie un solo mesh, quello indicato da `serviceMesh.provider` (`istio` o `linkerd`):

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --reset-then-reuse-values \
  --set serviceMesh.enabled=true \
  --set serviceMesh.provider=istio
```

Per Istio legge le statistiche Envoy di ogni sidecar `istio-proxy` (porta `15090`); per Linkerd, la porta di amministrazione di ogni `linkerd-proxy`. Il piano di controllo di nessuno dei due mesh viene raccolto: istiod (la scheda **Pilot**) e i componenti identity, destination e proxy-injector di Linkerd (la scheda **Piano di controllo**) servono le loro metriche su porte di amministrazione proprie, quindi quelle schede lo segnalano al posto dei grafici. Di ogni sidecar conserva solo le metriche che quella pagina mostra nei grafici, e i bucket della latenza delle richieste per i percentili, ogni 30 secondi: un sidecar espone centinaia di serie, e ogni pod della mesh ne ha uno. Per conservarne di più, aggiungi i loro nomi a `serviceMesh.istio.metricsAllowlist` o `serviceMesh.linkerd.metricsAllowlist`, oppure imposta la lista a `[]` per conservarle tutte.

### Metriche che l'agent non raccoglie

Alcuni grafici mostrano metriche per cui l'agent non ha una raccolta: **kube-proxy** nella pagina **Piano di controllo**; **Cilium** (con Hubble) nella pagina **Service Mesh**; e, nelle schede Istio e Linkerd, i piani di controllo dei mesh stessi (**istiod** e i componenti identity, destination e proxy-injector di Linkerd). Si riempiono quando quelle metriche arrivano a OneUptime per un'altra strada, per esempio dal tuo [OpenTelemetry Collector](/docs/telemetry/open-telemetry) che le raccoglie, con l'attributo di risorsa `k8s.cluster.name` impostato sul nome del cluster (il `clusterName` dell'agent). I cluster che funzionano senza kube-proxy non hanno alcuna metrica di kube-proxy.

### Attivare l'osservabilità dei costi

L'osservabilità dei costi è disattivata per impostazione predefinita. Quando è attiva, la panoramica del cluster e la sua pagina **Costi** mostrano quanto costa ogni namespace, carico di lavoro e pod, con la capacità inutilizzata e la quota di ogni richiesta effettivamente usata, e le metriche dei costi si possono rappresentare in grafici e usare per gli avvisi. Anche `cost.enabled=auto` e `profile=full` la attivano, tranne con i preset `gke-autopilot` ed `eks-fargate`, le cui piattaforme fatturano ogni pod in base a ciò che richiede. Attivala con un solo aggiornamento:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --reset-then-reuse-values \
  --set cost.enabled=true
```

Questo da solo è un'installazione completa: il chart include il motore open source [OpenCost](https://opencost.io) (con il piccolo Prometheus che gli serve) e calcola il prezzo dei tuoi nodi e volumi dai prezzi di listino pubblici del tuo provider cloud, senza credenziali. Aggiunge tre piccoli pod, e i primi costi compaiono dopo la prima ora chiusa. Per disattivarla, imposta `--set cost.enabled=false` allo stesso modo. Usi già Kubecost o OpenCost? L'agent dei costi lo trova e lo legge al posto di quello incluso; aggiungi `--set cost.engine.url=auto` per non includere più un secondo motore. I cluster on-premise possono impostare un listino prezzi con `cost.opencost.customPricing`. La guida completa, con i prezzi on-premise e la risoluzione dei problemi, è [Osservabilità dei costi di Kubernetes](/docs/telemetry/kubernetes-cost).

### Etichettatura automatica con le etichette di progetto

Ogni attributo di risorsa che inizia con `oneuptime.label.` diventa un'etichetta di progetto, associata al cluster e ai servizi e agli host che questo agent riporta: `oneuptime.label.<dimension>=<value>` è l'etichetta `<dimension>:<value>`. Passa le etichette durante l'installazione con `--set oneuptime.labels.<key>=<value>`:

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

Oppure tienile in un file di valori:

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

Le etichette vengono confrontate senza distinzione tra maiuscole e minuscole, quindi un'etichetta `Production` esistente creata a mano viene riutilizzata invece di essere duplicata, e l'agent non rimuove mai le etichette aggiunte in OneUptime. Un cluster fornisce al massimo 100 etichette, e le altre vengono tralasciate.

## Tracce applicative e metriche HTTP tramite eBPF (disattivate per impostazione predefinita)

Con `ebpf.enabled=true` (o `profile=full`), il chart esegue su ogni nodo un DaemonSet con [OpenTelemetry eBPF Instrumentation (OBI)](https://opentelemetry.io/docs/zero-code/obi/). Carica programmi eBPF nel kernel e cattura il traffico HTTP e HTTPS, gRPC, SQL e Redis di ogni runtime supportato (Go, .NET, Java, Node.js, Python, Ruby, Rust), senza SDK e senza sidecar. Le tracce e le metriche delle richieste arrivano poi a OneUptime tramite il collector nel cluster.

Richiede il kernel Linux 5.8 o successivo con BTF (il predefinito su Debian 11+, Ubuntu 20.10+, Fedora 34+, RHEL e Stream 9+), e il suo DaemonSet viene eseguito con privilegi, perché caricare programmi eBPF lo richiede.

### Come sono le tracce eBPF

eBPF vede le chiamate di rete, non il tuo codice, quindi una traccia viene costruita dalle richieste che un servizio gestisce e dalle chiamate che fa mentre le gestisce:

- **Una richiesta e le sue chiamate formano una traccia.** La richiesta in ingresso a un servizio è lo span radice, chiamato `<METHOD> <route>`, e le chiamate HTTP, gRPC, SQL e Redis che il servizio fa mentre la gestisce sono i suoi figli. (Per Node.js questo si basa sull'agent Node.js di OBI, che il chart attiva con `ebpf.nodejs.enabled`.) Le chiamate che richieste concorrenti inviano su una connessione condivisa, tipiche dei client Redis, non sempre si possono distinguere, quindi alcune non finiscono nella traccia della loro richiesta.
- **Una chiamata a un servizio su un altro nodo si unisce alla traccia del chiamante** tramite la propagazione del contesto, attivata per impostazione predefinita e descritta più sotto. Se è disattivata, una chiamata del genere avvia una nuova traccia, a meno che un SDK OpenTelemetry non porti con sé il contesto di traccia. Quando entrambe le estremità girano sullo stesso nodo, OBI le vede entrambe e le collega da solo.
- **Il lavoro non avviato da una richiesta resta isolato.** Un worker di coda che interroga Redis, o un cron job, non ha alcuna richiesta a cui le sue chiamate possano appartenere.
- **I server di database di solito restano isolati.** I protocolli di rete dei database non trasportano alcun contesto di traccia, quindi, a meno che il chiamante non giri sullo stesso nodo, lo span che OBI registra dentro un server di database per ogni comando è una traccia di un solo span.

Queste chiamate isolate ai database arrivano come tracce di un solo span con il nome di un semplice comando (`set`, `evalsha`, `SELECT`), e su un cluster carico possono costituire la maggior parte di ciò che OBI cattura. Per impostazione predefinita l'agent le scarta prima che lascino il cluster: lo span proprio di un server di database, che duplica sempre quello del chiamante (`ebpf.dropDatabaseServerSpans=true`), e la chiamata di un'applicazione che non appartiene ad alcuna traccia (`ebpf.dropUnlinkedDatabaseCalls=true`). Le chiamate ai database di un'applicazione all'interno della traccia di una richiesta vengono mantenute, gli span che le tue applicazioni inviano dai propri SDK non vengono mai toccati, e le metriche dei database continuano a contare ogni comando.

Un compromesso: OneUptime scopre i database, e li disegna sulla mappa dei servizi, a partire dagli span client dei database. Un database con cui parla solo il lavoro in background (la coda di un worker, il data warehouse di un cron job) non viene più scoperto dalle tracce e compare sulla mappa dei servizi come endpoint remoto. Le sue metriche non sono interessate. Imposta `ebpf.dropUnlinkedDatabaseCalls=false` per mantenere quegli span.

Un proxy di database o un connection pooler, come PgBouncer, ProxySQL o mongos, è allo stesso tempo un server di database e un client: OBI registra uno span server per ogni comando che un'applicazione gli invia, e uno span client, sotto quello span server, per il comando che inoltra. Poiché lo span server viene scartato, l'agent scarta per impostazione predefinita anche ogni span di database di un proxy (`ebpf.dropDatabaseProxySpans=true`), così nessuno arriva puntando a uno span padre mancante; la chiamata dell'applicazione porta già il comando e la sua latenza, e le metriche dei database del proxy vengono mantenute. L'agent riconosce un proxy dal nome del suo container, servizio o carico di lavoro, in base all'elenco in `ebpf.databaseProxyNames`; aggiungi lì il nome del tuo pooler. Imposta `ebpf.dropDatabaseProxySpans=false` per mantenere invece il passaggio attraverso il proxy: nella traccia di una richiesta vedi allora la chiamata, il proxy e il database dietro di esso, ovunque OBI colleghi il lato del proxy della connessione alla chiamata (tra nodi questo richiede `ebpf.contextPropagationMode` `tcp` o `all`).

Anche le chiamate HTTP e gRPC del lavoro in background (un worker che interroga ClickHouse via HTTP, un controller che rinnova il suo lease Kubernetes) arrivano come tracce di un solo span (`PUT /apis/*/...`; OneUptime assegna a una chiamata ClickHouse via HTTP il nome del suo comando, come `INSERT LogItemV3`, e la mostra come chiamata al database). Imposta `ebpf.dropUnlinkedClientCalls=true` per scartare anche quelle, insieme alle chiamate che OBI non è riuscito a collocare nella traccia della loro richiesta e che hanno lo stesso aspetto; non scarta mai le chiamate a database, di messaggistica o GenAI (MCP compreso). È disattivato per impostazione predefinita perché costa dati: quando il servizio chiamato gira sullo stesso nodo, OBI collega la richiesta che ha gestito sotto la chiamata, quindi la chiamata è la radice di quella traccia, e scartarla lascia la traccia senza radice. Con `ebpf.contextPropagation` attivo, questo accade su qualsiasi nodo e anche con un servizio che ha un proprio SDK OpenTelemetry. Anche la mappa dei servizi legge queste chiamate: una dipendenza chiamata solo dal lavoro in background viene allora disegnata solo dalle metriche del grafo dei servizi di OBI, e un arco visto anche dentro le richieste conta solo quelle chiamate. La panoramica di un servizio conta i suoi span, quindi un worker o una sonda i cui span sono per lo più chiamate di questo tipo mostra molte meno richieste, con tasso di errore e latenza p95 calcolati sugli span rimasti. Le metriche delle richieste client di OBI continuano a contare ogni chiamata.

Ogni processo viene riportato sotto un servizio che prende il nome, in quest'ordine, da un `OTEL_SERVICE_NAME` nel suo container, da un'annotazione del pod `resource.opentelemetry.io/service.name`, dall'etichetta `app.kubernetes.io/instance` del suo pod, dalla sua etichetta `app.kubernetes.io/name`, oppure dal suo Deployment, StatefulSet o DaemonSet. Helm imposta `app.kubernetes.io/instance` sul nome della release su ogni pod di una release, compresi quelli dei suoi subchart, quindi tutti i componenti di una release umbrella possono condividere un solo servizio. Imposta `ebpf.serviceNameLabels` su `["app.kubernetes.io/name", "app.kubernetes.io/instance"]` per nominarli invece in base al componente; i servizi a cui si applica vengono rinominati.

Su un OneUptime self-hosted, aggiorna il server prima dell'agent: il tracer eBPF eseguito da questo chart (OBI v0.14) assegna i nomi ai servizi chiamati e riporta gli span propri dei message broker in modi che i server OneUptime più vecchi non leggono.

I nomi derivano dal traffico. Gli span HTTP usano il template di route dell'applicazione quando OBI riesce a leggerlo, altrimenti un pattern ricavato dall'URL in cui i segmenti simili a ID sono sostituiti da `*`; imposta `ebpf.routes.patterns` per assegnarli tu. OBI legge i template di route delle applicazioni Go (net/http, Gorilla mux, Gin), Java (Spring, JAX-RS), Node.js (Express, Fastify, Koa, NestJS, Next.js), Python (Django, FastAPI, Flask), Ruby (Rails), .NET (route basate su attributi di ASP.NET Core) e PHP (Symfony, Laravel, Slim). I nomi a livello applicativo come `OrderService.charge` esistono solo nel codice e richiedono un SDK OpenTelemetry.

Se un'applicazione esporta già tracce con un SDK OpenTelemetry, OBI se ne accorge e smette di inviare tracce eBPF per essa, così non viene tracciata due volte (`ebpf.excludeOtelInstrumentedServices=true`, il valore predefinito di OBI). Impostalo su `false` se quell'SDK riporta a un altro progetto e vuoi tracce eBPF dell'applicazione anche in questo.

### Attivare l'autostrumentazione eBPF

eBPF è disattivato per impostazione predefinita. Attivalo con l'aggiornamento qui sotto, tranne quando:

- Installi su **GKE Autopilot** o **EKS Fargate**: queste piattaforme rifiutano i pod privilegiati, quindi `preset=gke-autopilot` e `preset=eks-fargate` omettono già eBPF per te, e il profiler insieme a esso. `preset=openshift-restricted` fa lo stesso su OpenShift.
- I nodi eseguono un kernel precedente alla 5.8 senza backport di BTF.
- Invii già tracce dagli SDK OpenTelemetry in ogni applicazione e non vuoi nemmeno le metriche eBPF. (Solo per le tracce non serve: OBI smette di inviare tracce eBPF per un'applicazione che vede esportare le proprie, come descritto sopra.)

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --reset-then-reuse-values \
  --set ebpf.enabled=true
```

### Attivare o disattivare singole famiglie di segnali

Sono tutte attive per impostazione predefinita tranne una. Disattivane una qualsiasi con `--set ebpf.features.<name>=false`:

| `ebpf.features.*` | Predefinito | Cosa aggiunge |
| --- | --- | --- |
| `httpMetrics` | attivo | Metriche RED HTTP e gRPC (frequenza delle richieste, latenza, errori) per servizio |
| `spanMetrics` | attivo | Numero di chiamate e durata degli span (`traces.span.metrics.*`) |
| `serviceGraph` | attivo | Metriche degli archi tra chiamante e chiamato, che disegnano la mappa dei servizi |
| `networkMetrics` | attivo | Contatori dei flussi TCP e UDP da pod a pod |
| `networkInterZoneMetrics` | disattivo | La variante tra zone delle metriche di rete (ne raddoppia la cardinalità) |
| `tcpStats` | attivo | Contatori di tempo di andata e ritorno TCP, connessioni fallite e ritrasmissioni per nodo |

La propagazione del contesto di traccia tra servizi, in cui OBI inserisce un `traceparent` W3C affinché una richiesta che passa dal pod A al pod B compaia come un'unica traccia senza alcun SDK, è attivata per impostazione predefinita. Disattivala con `--set ebpf.contextPropagation=false`. Non richiede un kernel diverso da quello che serve al resto dell'agent, e nessuna versione del kernel la rende inefficace.

Inserire l'header significa riscrivere traffico già in transito: le richieste HTTP in chiaro vengono ampliate sul posto nel kernel, mentre a TLS e al TCP grezzo viene aggiunta un'opzione TCP da un hook di Traffic Control. Se il conteggio dei byte della connessione non viene corretto esattamente, il flusso perde la sincronia; il sintomo segnalato sono trasferimenti attraverso un proxy L7 come nginx che si bloccano a metà del corpo quando la risposta supera circa 64KB, mentre le richieste piccole continuano a funzionare. Non escluderlo in base all'età del kernel: sotto il kernel 5.17 OBI ripiega su programmi a scansione limitata e riscrive il traffico allo stesso modo. Se noti questo sintomo, o se un service mesh o un plugin di rete eBPF inizia a far fallire dei pod, disattiva la propagazione: tracce, metriche RED e mappa dei servizi non dipendono da essa, e un SDK OpenTelemetry propaga `traceparent` nello spazio utente, senza riscritture nel kernel. Un agent aggiornato con `--reuse-values` mantiene il valore che aveva, e i chart precedenti la fornivano disattivata: aggiorna con `--reset-then-reuse-values` per adottare il nuovo valore predefinito.

## Agente IA Kubernetes

Quando su questo cluster si verifica un incidente o un avviso, OneUptime AI indaga. L'**Agente IA Kubernetes** del chart le fornisce un terminale: esegue `kubectl` in sola lettura come farebbe un ingegnere reperibile (descrive il pod in errore, legge i suoi eventi, segue i log del container che va in crash, controlla la capacità dei nodi) e cita ogni comando nella pagina dell'incidente.

L'agent è **disattivato per impostazione predefinita** e **in sola lettura**: ogni comando di installazione qui sopra lo attiva (`--set aiAgent.enabled=true`), e così anche `profile=full`. È un piccolo Deployment (`kubernetes-agent-ai-agent`, etichetta del pod `component=ai-agent`, immagine `oneuptime/agent`) il cui ServiceAccount può solo leggere. Si registra con gli stessi `oneuptime.ingestionKey` (o il precedente `oneuptime.apiKey`) e `clusterName` usati dal collector, quindi non c'è nulla da configurare nel dashboard: la pagina **Agente IA** del cluster (Kubernetes → cluster → IA → Agente) lo mostra come connesso entro un minuto, e **Testa la connessione**, nel menu **⋯** accanto a quello stato, esegue `kubectl version` e `kubectl auth can-i --list` tramite l'agent. Tutto ciò che l'IA ha fatto con esso è nella pagina **Log IA** del cluster (IA → Log), e ciò che vale la pena sapere sul cluster — i problemi che continuano a ripresentarsi e perché, il nodo o il carico di lavoro dietro la maggior parte di essi, ciò che l'IA ha corretto — nella pagina **Insight IA** (IA → Insights). L'agent include un kubectl fissato (v1.37.4). Non è un Runner e non compare mai in Runbooks → Runners: OneUptime non gli consegna mai credenziali, non esegue mai runbook su di esso, e non viene mai accettato come Runner dei comandi di una regola IA.

Su un agent installato prima che esistesse l'agente IA, aggiorna prima l'indice dei chart, poi esegui l'aggiornamento (su un OneUptime self-hosted, aggiorna prima OneUptime — vedi [Aggiornare l'agent](#aggiornare-lagent)):

```bash
helm repo update
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set aiAgent.enabled=true
```

Usa il nome della release e il namespace con cui hai installato l'agent, se sono diversi (`helm list -A | grep kubernetes-agent` li mostra). Senza `helm repo update`, Helm potrebbe risolvere il chart da cui hai installato, che non conosce `aiAgent` e fallisce con `Additional property aiAgent is not allowed`. Le versioni pubblicate del chart seguono la versione di OneUptime, quindi se `helm show values oneuptime/kubernetes-agent | grep aiAgent` non stampa nulla, il tuo indice è ancora vecchio. Per eseguire il chart senza l'agente IA, passa `--set aiAgent.enabled=false`.

### Cosa può fare l'IA

Ciò che OneUptime AI può fare sul cluster si imposta nel chart, con due valori, e la pagina dell'agente IA del cluster li mostra sotto **Cosa può fare l'IA** senza possibilità di modificarli lì:

- `aiAgent.investigation` — `true`: l'IA esegue `kubectl` in sola lettura mentre indaga su un incidente o un avviso nel cluster. `false`: indaga comunque, con i dati di cui OneUptime dispone già.
- `aiAgent.fixes` — `off`, `ask-for-approval`, `automatic` o `bypass-approval` (vedi sotto). Ogni livello tranne `off` concede all'agente IA l'accesso in scrittura; `off` non ne concede alcuno, e in quel caso è l'agent stesso a rifiutare ogni scrittura.

L'agente IA riporta entrambi a OneUptime, che li applica al cluster e rifiuta una modifica fatta altrove — nella pagina dell'agente IA, tramite l'API o Terraform. **Cambia** in quella pagina mostra il comando per l'opzione che scegli. Nessuno dei due è impostato in `values.yaml`: una release che non imposta né l'uno né l'altro lascia che l'agent usi i propri valori predefiniti (indagine attiva, correzioni disattivate), e OneUptime li applica solo a un cluster le cui impostazioni nessuno ha scelto nella sua pagina dell'agente IA — le impostazioni scelte lì restano come sono, e la pagina mostra come trasferirle nel chart.

### Lasciare che l'IA corregga ciò che trova

Le correzioni sono disattivate finché non le attivi con `aiAgent.fixes` — un passaggio separato e opzionale che concede anche all'agente IA l'accesso in scrittura. La forma consigliata lo concede solo nei namespace in cui l'IA può correggere, con le operazioni sui nodi disattivate:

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

Oppure per tutto il cluster:

```bash
helm repo update
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set aiAgent.enabled=true \
  --set aiAgent.investigation=true \
  --set aiAgent.fixes=ask-for-approval \
  --set-json 'aiAgent.remediation.namespaces=[]'
```

Ogni namespace che elenchi deve già esistere: il chart crea un RoleBinding in ciascuno e non crea mai un namespace, quindi uno mancante fa fallire l'intero aggiornamento — anche quello del collector — con `namespaces "api" not found`. Crealo prima, oppure toglilo dalla lista, e togli un namespace dalla lista prima di eliminarlo. Omettere l'opzione in un aggiornamento mantiene la lista salvata; `--set-json 'aiAgent.remediation.namespaces=[]'` (Helm 3.10+) torna a tutto il cluster — non `={}`, che Helm legge come un unico nome vuoto. `--set aiAgent.remediation.namespaces=null` non reimposta una lista salvata con `--reuse-values`: Helm mantiene la lista salvata. `aiAgent.remediation.nodeOperations=false` tiene le correzioni lontane dai nodi; impostalo su `true` per permettere all'IA di eseguire cordon, uncordon, drain e taint sui nodi.

`aiAgent.fixes` sceglie come vengono eseguite le correzioni; per disattivarle di nuovo, aggiorna con `--set aiAgent.fixes=off`, che rimuove anche l'accesso in scrittura:

- **ask-for-approval** — OneUptime AI compone il piano `kubectl` esatto e una persona lo approva con un clic sull'incidente;
- **automatic** — le modifiche sicure vengono eseguite da sole; una modifica più rischiosa mai. Quando il giro ha trovato solo correzioni più rischiose, termina proponendo esattamente quelle per l'approvazione con un clic; quando ha eseguito anche una correzione sicura, quella più rischiosa viene proposta solo se la verifica mostra che la correzione sicura non ha ripristinato il segnale (il giro successivo, che chiede);
- **bypass-approval** — l'IA non chiede: ogni modifica consentita dalla policy viene eseguita da sola, giri successivi compresi, salvo che un giro chiede quando scatta il circuit breaker orario, quando un altro giro non presidiato di OneUptime AI sta ancora modificando o verificando lo stesso cluster, o quando segue una correzione il cui rollback non è stato completato.

Qualunque sia la modalità, una scrittura in kube-system, kube-public o kube-node-lease richiede sempre una persona, e lo stesso vale per un `drain`, un `taint` e un `patch` di un nodo (un drain sfratta i pod di ogni namespace, compreso quello dell'agent, e lo stesso fa un taint `NoExecute`, che lo imposti `kubectl taint` o un `patch` del nodo); una risorsa personalizzata viene giudicata in base al suo namespace, anche se ha il nome di un tipo integrato; e l'agente IA non modifica mai nulla nel proprio namespace, al di fuori di `aiAgent.remediation.namespaces`, né su un nodo con `aiAgent.remediation.nodeOperations=false`. OneUptime legge questo ambito da ciò che riporta l'agente IA e rifiuta una tale correzione quando viene proposta o approvata, non solo nell'agent. In entrambe le modalità non presidiate, un giro propone il suo piano per l'approvazione invece di eseguirlo quando scatta il circuit breaker orario o un altro giro non presidiato detiene già il cluster. Vedi [AI SRE — Accesso al cluster](/docs/ai/ai-sre) per sapere cosa può eseguire ogni modalità e cosa la policy dei comandi rifiuta in assoluto.

**Cosa comporta l'accesso in scrittura.** Patch/update su carichi di lavoro, pod e CronJob, e create sui Job, in un namespace equivalgono a eseguire qualsiasi immagine come qualsiasi ServiceAccount di quel namespace e a leggerne i Secret — un template di pod può indicare qualsiasi immagine, ServiceAccount e volume Secret. Il RBAC del chart limita quindi *dove* l'agente IA può scrivere, non cosa può fare una scrittura: la policy dei comandi rifiuta le patch di sicurezza dei template di pod, le patch che sostituiscono la specifica del pod o un'intera lista `containers`, `set serviceaccount`, `create … --image`, `expose --overrides` (che può creare un Job o qualsiasi altro tipo di oggetto invece di un Service) e i corpi di patch che non sono JSON. Non rifiuta `set image` né la patch di un campo immagine: è una modifica più rischiosa — la nuova immagine viene eseguita come ServiceAccount del carico di lavoro stesso, con i suoi Secret — che approva una persona, a meno che il cluster non salti le approvazioni o la sua allowlist non indichi il comando. Con `aiAgent.remediation.namespaces` vuoto, il ruolo di scrittura viene associato a tutto il cluster, e il RBAC non può tenerlo fuori da kube-system, kube-public, kube-node-lease o dal namespace dell'agent stesso; lì sono la policy e l'agente IA a tenere la linea. Elenca dei namespace e il chart lo associa solo a quelli, e una scrittura altrove viene rifiutata quando viene proposta o approvata, e di nuovo dall'agente IA.

### Valori dell'agente IA

`aiAgent.remediation.*` e `aiAgent.extraEnv` non sono impostati in `values.yaml`, quindi un valore salvato sotto la vecchia chiave `aiAccess` continua ad applicarsi finché non li imposti (vedi [Aggiornare l'agent](#aggiornare-lagent)). I valori predefiniti che la tabella indica per loro valgono solo quando non è impostata né la chiave `aiAgent` né la chiave `aiAccess`. Anche `aiAgent.investigation` e `aiAgent.fixes` non sono impostati, quindi le impostazioni IA scelte nella pagina dell'agente IA di un cluster restano valide finché non ne imposti uno.

| Valore | Predefinito | Cosa fa |
| --- | --- | --- |
| `aiAgent.enabled` | `false` | Esegue l'agente IA Kubernetes con RBAC in sola lettura (su tutto il cluster). `false` lo rimuove. |
| `aiAgent.investigation` | non impostato (`true`) | Se OneUptime AI esegue `kubectl` in sola lettura mentre indaga. La pagina dell'agente IA del cluster lo mostra in sola lettura. |
| `aiAgent.fixes` | non impostato (`off`) | `off`, `ask-for-approval`, `automatic` o `bypass-approval`. Ogni livello tranne `off` concede i verbi di scrittura indicati sotto. La pagina dell'agente IA del cluster lo mostra in sola lettura. |
| `aiAgent.remediation.enabled` | `false` | Sostituito da `aiAgent.fixes`, e letto solo finché quest'ultimo non è impostato. Concede inoltre i verbi di scrittura usati dalle correzioni di OneUptime AI: patch/update su Deployment, StatefulSet, DaemonSet, ReplicaSet (e la loro sottorisorsa scale), Job, CronJob, Pod e HPA; create su Job e HPA; delete solo su Pod e Job. Non concede mai Secret, `exec`, `attach`, `port-forward`, CRD né scritture RBAC, quindi una modifica a qualsiasi altro tipo — eliminare un Deployment, etichettare un Service o una ConfigMap — fallisce con `Forbidden` anche se approvata. |
| `aiAgent.remediation.namespaces` | `[]` | Associa il ruolo di scrittura solo in questi namespace, con un RoleBinding per ciascuno; una scrittura altrove viene rifiutata quando viene proposta o approvata, e dall'agente IA. Ognuno deve già esistere, altrimenti l'aggiornamento fallisce. Vuoto lo associa a tutto il cluster; `--set-json 'aiAgent.remediation.namespaces=[]'` reimposta una lista salvata (`--set aiAgent.remediation.namespaces=null` non reimposta una lista salvata con `--reuse-values`). Il namespace dell'agent stesso non può essere elencato. |
| `aiAgent.remediation.nodeOperations` | `true` | Con `remediation.enabled`, concede inoltre cordon/uncordon/taint (patch sui nodi) e drain (sfratti dei pod), su tutto il cluster. Imposta `false` per tenere le correzioni lontane dai nodi: nessun RBAC sui nodi, le operazioni sui nodi vengono rifiutate quando vengono proposte o approvate, e l'agente IA le rifiuta (`ONEUPTIME_KUBECTL_ALLOW_NODE_OPERATIONS=false`). |
| `aiAgent.image.repository` | `oneuptime/agent` | L'immagine dell'agent. Puntala al tuo mirror se i nodi non possono scaricare da Docker Hub. |
| `aiAgent.image.tag` | `appVersion` del chart (`release` sulle build di sviluppo) | Per impostazione predefinita usa la versione di release OneUptime del chart nei chart pubblicati, o `release` nelle build di sviluppo; imposta una versione per sovrascriverla. |
| `aiAgent.image.pullPolicy` | `Always` per `release`, `IfNotPresent` per un tag fissato | Lascialo vuoto per quel valore predefinito, così l'agent in cache su un nodo non sopravvive mai a un aggiornamento. |
| `aiAgent.imagePullSecrets` | `[]` | Secret di pull per un registry privato o un mirror, come `[{name: <secret>}]`. |
| `aiAgent.resources` | Requests `25m` / `32Mi`, limits `250m` / `128Mi` | L'agent è inattivo tra un comando e l'altro. |
| `aiAgent.extraEnv` | `[]` | Oggetti `EnvVar` aggiuntivi per il container dell'agent — per es. `HTTPS_PROXY` / `NO_PROXY` dietro un proxy in uscita, che l'agent rispetta. I nomi che il chart imposta da sé (come `ONEUPTIME_KUBECTL_ALLOW_WRITES`, `ONEUPTIME_KUBECTL_WRITE_NAMESPACES`, `ONEUPTIME_KUBECTL_ALLOW_NODE_OPERATIONS` o `ONEUPTIME_KUBERNETES_CLUSTER_NAME`) fanno fallire il rendering invece di sostituire in silenzio il valore del chart. |

### Se l'agente IA non si connette

Se dopo un paio di minuti la pagina dell'agente IA indica ancora che l'agent non è connesso, leggi il suo log:

```bash
kubectl logs -n oneuptime-agent -l component=ai-agent --tail=100
```

- **"This OneUptime server does not have the Kubernetes AI agent API"** — il chart è più recente del tuo server OneUptime. Aggiorna OneUptime, oppure installa la versione del chart corrispondente al tuo server (`--version <your OneUptime version>`). L'agent riprova ogni 5 minuti.
- **Un rifiuto che si risolve da solo** — un pod precedente dell'agent che continua a segnalarsi (un pod sostituito senza un arresto pulito), oppure il vecchio Runner nel cluster che si sta ancora arrestando durante un aggiornamento. L'agent riprova dopo l'attesa indicata dal server.
- **Un rifiuto che richiede il tuo intervento** — un `clusterName` vuoto o troppo lungo, oppure un progetto che ha raggiunto il limite di agenti IA; il log indica cosa cambiare. Se un agent non si connette mai e il suo log riporta `Another Kubernetes AI agent for cluster "<name>" is online`, due installazioni condividono un `clusterName` (lo segnala anche la pagina dell'agente IA): quello già connesso lo mantiene finché è in esecuzione, quindi dai a ogni cluster un `clusterName` proprio oppure rimuovi la release in più. Una chiave di acquisizione con un **Nome del servizio fissato** non può registrare l'agent — fornisci al chart una chiave che non ce l'abbia.

**Reimposta l'agente**, nel menu **⋯** accanto allo stato dell'agent nella pagina dell'agente IA, fa dimenticare al server la chiave dell'agent una volta che confermi (può farlo un Proprietario del progetto, un Amministratore del progetto o **Edit AI Rule**, su un cluster che può modificare); il pod si riconnette da solo entro pochi minuti. La prontezza dell'agent non dipende da OneUptime, quindi un agente IA configurato male non fa mai fallire `helm upgrade --wait` — lo fa solo un pod che non riesce a scaricare la sua immagine.

## Aggiornare l'agent

Quando l'agent è più vecchio del tuo OneUptime, compare un segnale di avviso accanto a **Versione dell'agente** nei **Dettagli del cluster** del cluster. Selezionalo per vedere questo comando.

```bash
helm repo update
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --reset-then-reuse-values
```

`--reset-then-reuse-values` (Helm 3.14+) mantiene i valori che hai impostato (preset, nome del cluster, filtri) e prende tutti gli altri valori dal nuovo chart; passa eventuali nuovi override `--set` in aggiunta. Con Helm 3.13 o precedente, aggiorna invece con i valori che hai impostato:

```bash
helm repo update
helm get values kubernetes-agent --namespace oneuptime-agent -o yaml > values.yaml && \
  helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent -f values.yaml
```

Non usare `--reuse-values`: mantiene anche i valori predefiniti del chart da cui aggiorni, quindi i valori predefiniti di un chart più recente (compresa la sua immagine eBPF) non si applicano mai. Quando una release gira con i valori predefiniti di un chart più vecchio, le note che Helm stampa dopo l'installazione o l'aggiornamento terminano con un avviso e il comando che risolve il problema.

Se l'aggiornamento fallisce con `namespaces "<name>" not found`, `aiAgent.remediation.namespaces` (o il vecchio `aiAccess.remediation.namespaces`) elenca un namespace che non esiste (o non esiste più): il chart mette un RoleBinding in ogni namespace elencato e non ne crea mai uno. Crea il namespace, oppure aggiorna con la lista senza quel namespace (`--set "aiAgent.remediation.namespaces={web}"`), oppure con `--set-json 'aiAgent.remediation.namespaces=[]'` per tornare all'associazione su tutto il cluster. `--set aiAgent.remediation.namespaces=null` non reimposta una lista salvata con `--reuse-values`, quindi fallisce con lo stesso errore.

> **L'agente IA Kubernetes, l'autostrumentazione eBPF e il monitoraggio dei costi ora vengono eseguiti solo se li attivi.** I chart precedenti eseguivano tutti e tre per impostazione predefinita (`aiAgent.enabled` ed `ebpf.enabled` erano `true`, e `cost.enabled` era `auto`), e l'aggiornamento qui sopra prende i valori predefiniti del nuovo chart per ogni valore che non hai impostato, quindi disattiva ciascuno di quelli che il tuo agent lasciava al vecchio valore predefinito. Un cluster che contava sul vecchio valore predefinito per l'agente IA deve impostare `aiAgent.enabled: true`, altrimenti OneUptime AI perde il suo `kubectl` sul cluster; fai lo stesso con `ebpf.enabled: true` per le tracce eBPF e `cost.enabled: auto` per il monitoraggio dei costi. Aggiungili all'aggiornamento (`--set aiAgent.enabled=true`), oppure imposta `profile=full`, che li attiva tutti e tre.

> **I controlli RBAC del CIS Benchmark richiedono un agent aggiornato.** Un agent precedente a `resourceSpecs.compliance` non invia RBAC, account di servizio né NetworkPolicies, quindi la pagina **Conformità** del cluster indica che i controlli del benchmark su RBAC, account di servizio e NetworkPolicies risultano *non valutati*, e come rimediare. Aggiorna l'agent con `resourceSpecs.compliance` attivo, come lo è per impostazione predefinita: richiede il collector 0.125.0 o successivo. L'aggiornamento smette anche di concedere `nodes/proxy` dove nessun nodo ne ha bisogno: vedi [I permessi dell'agent stesso](#i-permessi-dellagent-stesso).

> **Le metriche degli span eBPF hanno nuovi nomi.** `ebpf.features.spanMetrics` ora invia `traces.span.metrics.calls` e `traces.span.metrics.duration` (in secondi) invece di `traces_spanmetrics_calls_total` e `traces_spanmetrics_latency`: le stesse serie, con i nomi che OBI mantiene (ha deprecato quelli vecchi). Un dashboard, un grafico o un monitor delle metriche su un vecchio nome non riceve nuovi dati dopo l'aggiornamento, senza alcun errore — spostalo sul nuovo nome e aggiorna ogni voce `filters.metrics` che ne nomina uno vecchio.

### Passare all'agente IA Kubernetes

Il chart esegue l'[agente IA Kubernetes](#agente-ia-kubernetes) quando `aiAgent.enabled` è true, o con `profile=full`: aggiungi `--set aiAgent.enabled=true` all'aggiornamento. Sostituisce il Runner nel cluster (`component=ai-runner`) installato da `aiAccess.enabled=true` nelle versioni precedenti. Prima di aggiornare:

- **OneUptime self-hosted: aggiorna prima il server OneUptime.** L'agente IA richiede un'API che i server più vecchi non hanno. Con uno di questi registra "This OneUptime server does not have the Kubernetes AI agent API" e riprova ogni 5 minuti — e l'aggiornamento ha già rimosso il vecchio Runner nel cluster, quindi OneUptime AI non ha accesso a kubectl finché il server non viene aggiornato. Se non puoi ancora aggiornare il server, installa la versione del chart che gli corrisponde (`--version <your OneUptime version>`).
- **L'aggiornamento aggiunge un pod che scarica `docker.io/oneuptime/agent`.** Se i tuoi nodi scaricano tramite un mirror o una allowlist di immagini, e aggiorni con `--wait` o `--atomic`, con Terraform o con Flux (che attendono entrambi per impostazione predefinita), replica prima l'immagine e imposta `aiAgent.image.repository` (e `aiAgent.imagePullSecrets` per un registry privato) — oppure passa `--set aiAgent.enabled=false`. Altrimenti il pod non diventa mai pronto, l'aggiornamento va in timeout e `--atomic` annulla l'intera release, collector compreso.

Le tue impostazioni `aiAccess` vengono mantenute:

- L'accesso in scrittura (`aiAccess.enabled` con `aiAccess.remediation.enabled`), `aiAccess.remediation.namespaces`, `aiAccess.remediation.nodeOperations` e `aiAccess.extraEnv` continuano ad applicarsi finché non imposti il valore `aiAgent.*` corrispondente, che ha sempre la precedenza. Revoca l'accesso in scrittura con `--set aiAgent.fixes=off`, torna a tutto il cluster con `--set-json 'aiAgent.remediation.namespaces=[]'` e cancella un'impostazione del proxy salvata con `--set-json 'aiAgent.extraEnv=[]'`.
- `aiAccess.enabled=false` non disattiva l'agente IA; `--set aiAgent.enabled=false` sì.
- `aiAccess.image` e `aiAccess.resources` non vengono mantenuti: l'agente IA è un'immagine diversa, con i propri `aiAgent.image` e `aiAgent.resources`.
- In OneUptime ogni cluster mantiene le sue impostazioni IA, con due modifiche applicate durante l'aggiornamento del server: un cluster il cui Runner qualcuno aveva scollegato o eliminato (il Runner nel cluster o qualsiasi altro) parte con **Indaga con kubectl** e le correzioni disattivate (riattivale nella sua pagina dell'agente IA), e **Automatico** o **Salta l'approvazione** su un cluster il cui progetto non ha mai attivato **Enable AI Command Execution** diventa **Chiedi l'approvazione** — quell'interruttore prima tratteneva quelle correzioni, e le correzioni tramite l'agente IA non ne hanno più bisogno.

Per tornare indietro, usa `helm rollback kubernetes-agent <revision> --namespace oneuptime-agent` (`helm history` elenca le revisioni), non `helm upgrade --version <older version>`: lo schema di un chart più vecchio rifiuta i valori `aiAgent` salvati nella release. Entro una settimana dall'aggiornamento, il rollback riporta il Runner nel cluster, che si riconnette da solo non appena l'agente IA si è fermato. Dopo, OneUptime potrebbe aver rimosso il vecchio Runner (il **Feed** del cluster indica quando). Il Runner ripristinato allora si connette, ma non viene usato finché non lo associ di nuovo al cluster con l'API o Terraform (l'**AI Access Runner** del cluster; può farlo un Proprietario del progetto, un Amministratore del progetto o **Edit AI Rule**), oppure finché non aggiorni di nuovo il chart.

L'agente IA Kubernetes non ha alcun legame con l'AI Agent ritirato in OneUptime 12.

## Disinstallare l'agent

```bash
helm uninstall kubernetes-agent --namespace oneuptime-agent
kubectl delete namespace oneuptime-agent
```

Il cluster resta in OneUptime con i dati che ha inviato, mostrato come disconnesso. Se non ti serve più, eliminalo con **Elimina cluster** nel suo menu.

## Ridurre il volume dei dati raccolti

Di serie l'agent è configurato per la copertura: invia metriche, log dei pod e tracce eBPF da tutto il cluster, così ogni dashboard e ogni monitor funziona dal primo giorno. Su un cluster grande o carico può essere più di quanto ti serve, il che si traduce in più acquisizione (e, su OneUptime Cloud, in costi maggiori). Niente di tutto questo è obbligatorio, ma se un cluster invia più di quanto vuoi, queste sono le impostazioni da cambiare, più o meno in ordine di impatto. Ognuna è un valore Helm: applicala con `--set` su `helm upgrade --reset-then-reuse-values` e annullala allo stesso modo.

### Da dove viene il volume

| Segnale | Fattore principale | Riducilo con |
| --- | --- | --- |
| Log dei pod | Ogni riga di ogni container, su tutto il cluster | `namespaceFilters`, `filters.logs.minSeverity`, `logs.enabled`, `logs.mode` |
| Tracce e metriche degli span eBPF | Una traccia per richiesta da ogni processo strumentato | `sampling.traces.percentage`, `ebpf.enabled`, `ebpf.features.*`, `ebpf.autoTargetExe`, `ebpf.excludeExePaths` |
| Punti dati delle metriche | La frequenza di raccolta dell'agent, moltiplicata per pod e container | `collectionInterval`, `hostMetrics.collectionInterval`, `cadvisor.scrapeInterval` |
| Cardinalità delle metriche | Il numero di serie distinte (per container, per PVC, …) | `filters.metrics.exclude`, `namespaceFilters.rules` con l'ambito `metrics`, `cadvisor.metricsAllowlist`, `kubeletstats.volumeMetrics` |
| Extra opzionali | Profiling, log di audit, il piano di controllo, metriche tra zone | Lasciarli disattivati, come sono per impostazione predefinita |

Ci sono tre modi per ridurre il volume, e conviene sapere quale stai usando:

- **Nel receiver**: i dati non vengono mai raccolti. `namespaceFilters` sui log dei pod, `cadvisor.metricsAllowlist`, un `collectionInterval` più lungo. Non costa nulla in esecuzione e fa risparmiare insieme CPU, traffico in uscita e acquisizione, quindi preferiscilo quando copre il tuo caso.
- **Nel processor filter**: i dati vengono raccolti e poi scartati prima dell'invio. `filters.logs.minSeverity`, `filters.metrics.*` e `namespaceFilters.rules` limitato a `metrics` o `traces`. Un po' più di CPU nel collector, ma funziona su tutti i receiver e può esprimere ciò che un receiver non può.
- **Nel campionatore**: i dati vengono raccolti e poi se ne mantiene una quota rappresentativa. `sampling.traces.percentage`. Gli altri due rimuovono un'intera categoria di telemetria; il campionamento mantiene ogni categoria e la dirada, quindi ciò che resta è ancora completo e rappresentativo.

Tutti e tre sono irreversibili: ciò che scarti non raggiunge mai OneUptime, e tutti e tre possono far tacere un monitor. I primi due fanno tacere un monitor rimuovendo ciò che osserva. Il campionamento è più circoscritto: le metriche RED eBPF vengono calcolate prima del campionatore, quindi i monitor delle metriche restano esatti, ma i monitor che contano gli span (**Tracce** su `Span Count`, **Eccezioni** su `Exception Count`) ne vedono proporzionalmente meno e richiedono soglie ricalibrate. Per decidere più avanti, scarta invece i dati in OneUptime (**Log → Impostazioni → Filtri di scarto**, **Metriche → Impostazioni → Regole pipeline**): costa comunque traffico in uscita, ma lo modifichi senza un nuovo deploy.

### Riduci prima i log dei pod

I log dei container sono quasi sempre la quota maggiore dell'acquisizione: un record per riga, da ogni container del cluster.

- Vuoi solo i log di alcuni namespace? Usa una regola include per `podLogs`. Il confronto avviene alla fonte, quindi i namespace filtrati non vengono mai letti, e la telemetria eBPF non è interessata:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set-json 'namespaceFilters.rules=[{"action":"include","namespaces":["default","production"],"scopes":["podLogs"]}]'
```

- Per mantenere tutti i namespace tranne una famiglia di namespace rumorosi, usa una regola exclude con `"namespaces":["noisy-*"]` e `"scopes":["podLogs"]`.
- Ti interessano solo avvisi ed errori? `filters.logs.minSeverity` scarta il resto nell'agent. Su un cluster molto verboso è spesso il taglio singolo più grande, perché INFO e DEBUG sono la maggior parte di ciò che scrivono le applicazioni (vedi [Filtraggio per severità dei log](#filtraggio-per-severità-dei-log) per come viene letta la severità):

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set filters.logs.minSeverity=WARN
```

- Non ti servono affatto i log dei pod in OneUptime? Disattivali:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set logs.enabled=false
```

Questo ferma solo i log dei pod. Le metriche di nodi, pod e container continuano ad arrivare, e i monitor costruiti su di esse (crash loop, nodi non pronti, pod al limite delle loro risorse, dischi dei nodi pieni) continuano a funzionare: il collector di nodo resta, smette solo di leggere `/var/log/pods`. Lo stesso vale per `logs.mode: api` e `logs.mode: disabled`.

### Snellisci l'autostrumentazione eBPF

eBPF ti dà tracce, metriche RED, la mappa dei servizi e metriche dei flussi di rete senza modifiche al codice, ma è anche la seconda fonte di dati per volume: uno span per richiesta e diverse famiglie di metriche per servizio.

- Invii già tracce dagli SDK OpenTelemetry, o non vuoi tracce automatiche? Disattiva eBPF:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set ebpf.enabled=false
```

- Mantieni le tracce e scarta le famiglie di metriche pesanti. La [tabella delle famiglie di segnali](#attivare-o-disattivare-singole-famiglie-di-segnali) elenca ogni flag `ebpf.features.*`; le metriche di rete e degli span sono le più grandi, e disattivarle mantiene le tracce, le metriche RED HTTP e la mappa dei servizi:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set ebpf.features.networkMetrics=false \
  --set ebpf.features.tcpStats=false \
  --set ebpf.features.spanMetrics=false
```

- Lascia `ebpf.features.networkInterZoneMetrics` disattivato, il suo valore predefinito: raddoppia le serie dei flussi di rete.
- Strumenta solo i runtime che ti interessano. Per impostazione predefinita OBI si aggancia a ogni processo che riconosce (`ebpf.autoTargetExe: "*"`); restringilo, oppure aggiungi binari alla lista di esclusione (`ebpf.excludeExePaths` nei valori del chart), per ridurre i servizi e le tracce che l'agent produce. `--set` divide sulle virgole, quindi esegui l'escape di quella tra i due pattern:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set 'ebpf.autoTargetExe=*/python\,*/java'
```

### Raccogli meno spesso

Il volume delle metriche è proporzionale alla frequenza con cui l'agent raccoglie. Raddoppiare un intervallo dimezza all'incirca i punti dati di quella metrica, con la stessa copertura e una risoluzione più grossolana. Se una risoluzione di 30 secondi è più di quanto ti serve, 60 o 120 secondi sono un taglio grande e sicuro:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set collectionInterval=60s \
  --set hostMetrics.collectionInterval=60s \
  --set cadvisor.scrapeInterval=60s
```

- `collectionInterval` (predefinito `30s`) governa le metriche di nodi, pod e container (`kubeletstats`) e le metriche di stato del cluster (`k8s_cluster`): la maggior parte del volume delle metriche.
- `hostMetrics.collectionInterval` e `cadvisor.scrapeInterval` coprono le metriche del sistema operativo dei nodi e i contatori di throttling e OOM, disattivi per impostazione predefinita.
- `resourceSpecs.interval` (predefinito `300s`) imposta ogni quanto vengono lette le specifiche complete delle risorse (etichette, annotazioni, stato): alzalo se le modifiche alle specifiche non devono comparire rapidamente. Un oggetto che non è cambiato dall'ultima lettura viene salvato come record di log al massimo una volta all'ora, quindi un intervallo più lungo fa risparmiare più lavoro all'agent e traffico in uscita che spazio per i log. I ClusterOperators e la ClusterVersion di OpenShift vengono salvati a ogni lettura, per i loro avvisi.
- `resourceSpecs.watch` (predefinito `true`) fa invece osservare all'agent Roles, ClusterRoles e le loro associazioni, ServiceAccounts, NetworkPolicies e PersistentVolumes: ogni modifica viene inviata appena avviene, un oggetto eliminato sparisce dalle pagine del cluster appena arriva la sua eliminazione, e tutti vengono riletti ogni `resourceSpecs.watchResyncInterval` (predefinito `1h`). Gli altri tipi restano su `resourceSpecs.interval`, perché il loro stato si giudica da quanto dura una condizione, come un pod in attesa da cinque minuti. Su un OneUptime self-hosted, aggiorna il server prima dell'agent, oppure imposta `resourceSpecs.watch=false`: un server più vecchio toglie gli oggetti osservati dalle pagine del cluster tra due di queste letture.
- Le raccolte opzionali hanno i propri: `kubeStateMetrics.scrapeInterval`, `serviceMesh.*.scrapeInterval`, `coreDns.scrapeInterval`, `csi.scrapeInterval`.

### Mantieni limitata la cardinalità delle metriche

La cardinalità, cioè il numero di serie distinte, conta quanto la frequenza, perché ogni serie viene memorizzata e fatturata per conto proprio.

- cAdvisor usa di proposito una allowlist. Il receiver cAdvisor (disattivo per impostazione predefinita) può emettere centinaia di metriche; il chart inoltra solo i contatori di throttling della CPU e di OOM kill di `cadvisor.metricsAllowlist`, per i tuoi grafici e monitor di metriche: nessun modello integrato li legge. Tieni la lista corta: ogni voce viene mantenuta per container, quindi una metrica in più si moltiplica per il numero di container del cluster. kube-state-metrics è disattivato per impostazione predefinita; se lo attivi (`kubeStateMetrics.enabled=true`), la sua `kubeStateMetrics.metricsAllowlist` funziona allo stesso modo, e ogni voce deve corrispondere al nome intero di una metrica.
- Le metriche dei volumi (`kubeletstats.volumeMetrics.enabled`, attive per impostazione predefinita) emettono cinque serie per ogni volume con dati di ogni pod (una richiesta, un emptyDir, un hostPath), e alimentano l'uso, lo spazio libero e la capacità nelle pagine delle richieste di volume persistente, una richiesta quasi piena in Richiede attenzione del cluster e il modello PVC Almost Full. I volumi configMap, secret, downwardAPI e token del service account di un pod, che erano la maggior parte di queste serie, vengono scartati sul nodo. È ancora molto sui carichi di lavoro con stato (Kafka, database) con migliaia di PVC: lì disattivale, se non controlli lo spazio su disco dei PVC, con `--set kubeletstats.volumeMetrics.enabled=false`.
- Le metriche di saturazione (`kubeletstats.utilizationMetrics.enabled`, attive per impostazione predefinita) aggiungono 8 famiglie derivate "% della request o del limit". Non costano raccolte aggiuntive, ma se non usi i monitor di CPU e memoria rispetto al limit, scartale con `--set kubeletstats.utilizationMetrics.enabled=false`.
- Scarta le metriche per nome con `filters.metrics.exclude`, che vale per tutti i receiver, per tutto ciò che le allowlist dei receiver non sanno esprimere (vedi [Includere o escludere metriche per nome](#includere-o-escludere-metriche-per-nome)):

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set filters.metrics.matchType=regexp \
  --set-json 'filters.metrics.exclude=["^container_network_"]'
```

- Scarta le metriche di un intero namespace con una regola exclude limitata a `metrics`. Le serie per pod e per container vengono filtrate, e le serie di nodo e di cluster senza namespace vengono sempre mantenute:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set-json 'namespaceFilters.rules=[{"action":"exclude","namespaces":["noisy-*"],"scopes":["metrics"]}]'
```

### Lascia disattivate le funzioni opzionali pesanti

Sono disattivate per impostazione predefinita perché aggiungono carico. Attivane una solo quando usi ciò che offre, e disattivala di nuovo se la stavi solo provando:

| Valore | Aggiunge |
| --- | --- |
| `profiling.enabled` | Un DaemonSet di profiling continuo della CPU, più pesante delle tracce eBPF |
| `auditLogs.enabled` | Ogni richiesta all'API di Kubernetes come record di log (volume elevato) |
| `controlPlane.enabled` | Metriche di etcd, API server, scheduler e controller manager |
| `kubeStateMetrics.enabled` | Metriche su CrashLoop, ImagePull e motivi di pianificazione (aggiunge un Deployment kube-state-metrics e una raccolta) |
| `ebpf.features.networkInterZoneMetrics` | Raddoppia le serie dei flussi di rete |
| `serviceMesh.enabled` / `csi.enabled` / `coreDns.enabled` | Altri job di raccolta Prometheus |

Anche l'osservabilità dei costi (`cost.enabled`) è disattiva per impostazione predefinita: attivarla aggiunge tre piccoli pod, una riga di costo oraria per container e una raccolta di una serie di prezzi per nodo, volume e load balancer. Attivala con `--set cost.enabled=auto` (o `--set profile=full`) quando ti serve.

### Campiona le tracce invece di scartarle

Ogni impostazione qui sopra riduce il volume rinunciando a qualcosa: un namespace che smetti di osservare, una severità che smetti di mantenere, una famiglia di metriche che smetti di raccogliere. Il campionamento è l'eccezione, e su un cluster carico è spesso il taglio più grande con la perdita più piccola:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set sampling.traces.percentage=10
```

È un taglio del 90% del volume delle tracce, e le tracce che mantieni sono intere, mentre le tue metriche RED restano esatte. Ciò a cui rinunci sono soprattutto le tracce di esempio: quando un monitor scatta, ne hai un decimo da aprire. Su un cluster che gestisce migliaia di richieste identiche al secondo di solito è un buon compromesso; su uno tranquillo no, perché potresti non avere alcun esempio della richiesta rara che si è guastata. Controlla prima i monitor che contano gli span (vedi [Campionamento delle tracce](#campionamento-delle-tracce)), e preferisci disattivare funzioni eBPF quando vuoi smettere del tutto di strumentare qualcosa.

### Un punto di partenza snello

Per inviare meno mantenendo ogni monitor funzionante, questo profilo mantiene la copertura completa delle metriche e riduce le due cose che fanno il volume, le righe di log e gli span eBPF:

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

Stringi ancora di più se serve: alza `minSeverity` a `ERROR`, aggiungi `metrics` agli ambiti di una regola di namespace, oppure imposta `ebpf.enabled=false` se invii già tracce dagli SDK OpenTelemetry.

> [!CAUTION]
> Fai attenzione a ciò che tagli. Alcuni monitor dipendono da segnali specifici: disattivare `kubeletstats.utilizationMetrics` silenzia i due modelli che controllano i pod rispetto ai limiti dei loro container, disattivare i log rimuove gli avvisi basati sui log, disattivare `kubeletstats.volumeMetrics` silenzia il modello PVC Almost Full e lascia le pagine delle richieste senza il loro utilizzo, e disattivare `cadvisor` rimuove le serie di throttling e OOM kill che i tuoi grafici e monitor di metriche possono leggere. `sampling.traces.percentage` non rimuove alcun monitor, ma ridimensiona quelli basati sugli span (**Tracce** su `Span Count`, **Eccezioni** su `Exception Count`), quindi ricalibra le loro soglie. Taglia i segnali su cui non agisci, non quelli che un monitor osserva.

### Misura l'effetto

L'utilizzo della telemetria viene conteggiato per giorno, quindi controlla l'andamento in **Impostazioni del progetto → Telemetria e APM → Utilizzo** per un giorno o due: non cambia nel momento in cui applichi una modifica. Cambia un'impostazione alla volta (log disattivati, poi l'intervallo alzato, poi eBPF snellito) così da capire cosa ha fatto ciascuna, invece di ridurre tutto in una volta e perdere un monitor su cui contavi.

## Risoluzione dei problemi

Inizia con lo script di diagnostica. Controlla lo stato dei pod, decodifica e convalida la chiave di acquisizione, verifica che il cluster raggiunga OneUptime e chiede a OneUptime se accetta la tua chiave, poi stampa un verdetto che indica la causa più probabile:

```bash
curl -fsSL https://oneuptime.com/install/kubernetes-agent/troubleshoot.sh \
  | bash -s -- -n oneuptime-agent
```

Ogni istanza di OneUptime serve questo script per la propria release: su un'istanza self-hosted, usa il tuo URL invece di `https://oneuptime.com`. Per leggere lo script prima di eseguirlo, apri il suo indirizzo in un browser.

Si limita a leggere lo stato del cluster e a eseguire un paio di sonde; non modifica nulla. Per il test di uscita più accurato, installa prima con `--set debug.enabled=true`: aggiunge ai pod dell'agent un piccolo sidecar con strumenti di rete, così lo script verifica il percorso di uscita del collector stesso.

:::details L'installazione fallisce con "hostPath volumes are not allowed" o un errore Pod Security
Il tuo cluster rifiuta `hostPath`, come fanno GKE Autopilot ed EKS Fargate. Passa al preset in modalità API. Omette anche eBPF e il profiler, che richiedono pod privilegiati che quelle piattaforme rifiutano:

```bash
helm repo update
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --reset-then-reuse-values \
  --set preset=gke-autopilot   # or eks-fargate
```
:::

:::details Il cluster risulta disconnesso
Lo stato di connessione di un cluster segue la telemetria che arriva: se non arrivano dati per circa 15 minuti, il cluster risulta disconnesso. Quindi "disconnesso" e "nessuna metrica" hanno quasi sempre la stessa causa: OneUptime non sta accettando la telemetria dell'agent.

Il motivo più comune, soprattutto dopo una reinstallazione, è una chiave di acquisizione errata o revocata. OneUptime rifiuta una chiave del genere: gli endpoint OTLP rispondono HTTP `401` per una chiave mancante, sconosciuta o scaduta e `422` per una chiave disattivata o una chiave del browser. Nessuna delle due viene ritentata, quindi il collector scarta ogni batch e registra un errore `Exporting failed. Dropping data.` per batch, mentre i pod restano Running e Ready, il che rende facile non notare la riga.

1. Verifica che i pod dell'agent siano in esecuzione: `kubectl get pods -n oneuptime-agent`
2. Controlla i log del collector delle metriche: `kubectl logs -n oneuptime-agent -l component=metrics-collector -c otel-collector` (una riga `Exporting failed` che riporta `HTTP Status Code 401` o `422` significa che la chiave è stata rifiutata)
3. Chiedi a OneUptime se la tua chiave viene accettata (`200` è valida, `401` sconosciuta o revocata):

```bash
curl -i -H "x-oneuptime-token: <YOUR_INGESTION_KEY>" https://oneuptime.com/otlp/v1/validate
```

4. Se risponde `401`, la chiave nella tua release è errata o è stata revocata. Copia una chiave attiva da **Impostazioni del progetto → Telemetria e APM → Chiavi di acquisizione** e distribuiscila:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set oneuptime.ingestionKey=<LIVE_KEY>
```

5. Verifica che `oneuptime.url` sia corretto e che il cluster lo raggiunga in rete.
6. Se hai cambiato `clusterName` durante una reinstallazione, l'agent compare come un nuovo cluster e quello vecchio resta disconnesso: è normale, è obsoleto.
:::

:::details Non compare nessuna metrica
1. Escludi prima una chiave di acquisizione rifiutata: è la causa più comune ed è difficile da vedere dal lato dell'agent. Vedi *Il cluster risulta disconnesso* più sopra, oppure esegui lo script di diagnostica.
2. Verifica che il **Nome del cluster (clusterName)** del cluster corrisponda al `clusterName` che hai passato. Si trova nella pagina **Impostazioni** del cluster, in **Dettagli del cluster**; per correggerlo, scegli **Modifica dettagli** e apri **Altri campi**.
3. Controlla i permessi RBAC: `kubectl get clusterrolebinding | grep kubernetes-agent`
4. Cerca errori di esportazione nei log del collector.
:::

:::details Non compare nessun log dei pod (modalità API)
1. Verifica che il pod del lettore di log sia Ready: `kubectl get pods -n oneuptime-agent -l component=log-collector`
2. Controlla il suo `/healthz`: il lettore di log risponde sulla porta `13133` con il numero di flussi attivi e l'ultimo errore di esportazione.
3. Leggi i suoi log: `kubectl logs -n oneuptime-agent deployment/kubernetes-agent-logs`
4. Su un cluster molto grande, una sola replica può diventare un collo di bottiglia: distribuisci i namespace su più release con regole include limitate a `podLogs` in `namespaceFilters.rules`.
:::

:::details Le avvertenze Kubernetes non compaiono
1. Verifica che Kubernetes le abbia segnalate: `kubectl get events -A --field-selector type=Warning`. Kubernetes conserva un evento per circa un'ora, e l'agent invia gli eventi che accadono o si ripetono mentre è in esecuzione, non quelli di prima del suo avvio.
2. Nella pagina **Eventi** del cluster, scegli **Avvertenze** o **Tutti**, e un intervallo di tempo che copra il momento dell'evento.
3. Controlla **Log → Impostazioni → Filtri di scarto**: un evento che corrisponde a un filtro di scarto viene scartato prima di essere salvato.
4. Leggi i log del collector delle metriche per cercare errori di esportazione: `kubectl logs -n oneuptime-agent -l component=metrics-collector -c otel-collector`
:::

:::details I pod eBPF si riavviano in loop o non partono
Leggi i loro log:

```bash
kubectl logs -n oneuptime-agent -l component=ebpf-instrument --tail=200
```

- **Il kernel è troppo vecchio o non ha BTF.** OBI richiede Linux 5.8 o successivo con BTF; esegui `uname -r` su un nodo. Se non puoi aggiornare, disattiva eBPF con `--set ebpf.enabled=false`.
- **I pod privilegiati vengono rifiutati.** Su GKE Autopilot ed EKS Fargate i rispettivi preset omettono già eBPF; su altri cluster blindati, disattiva eBPF.
- **`debugfs` o `tracefs` non è montato sull'host.** La famiglia `tcpStats` si aggancia a tracepoint del kernel che ne hanno bisogno. Il chart li monta entrambi tramite `hostPath`; se i tuoi host non li hanno, disattiva solo quella famiglia con `--set ebpf.features.tcpStats=false`.
:::

:::details Non compare nessuna traccia applicativa
1. Verifica che il DaemonSet eBPF sia in salute: `kubectl get pods -n oneuptime-agent -l component=ebpf-instrument`
2. Attiva la stampa delle tracce di OBI per verificare che catturi traffico: `--set ebpf.printTraces=true --set ebpf.logLevel=debug`, poi leggi `kubectl logs -n oneuptime-agent -l component=ebpf-instrument --tail=200`.
3. Se OBI stampa span che il dashboard non mostra, il problema è l'esportazione dal collector a OneUptime: leggi i log del collector delle metriche.
:::

## Passaggi successivi

:::cards
- [Monitor Kubernetes](/docs/monitor/kubernetes-monitor): Ricevere avvisi su crash loop, nodi non pronti, pod al limite delle loro risorse e dischi dei nodi pieni.
- [Osservabilità dei costi di Kubernetes](/docs/telemetry/kubernetes-cost): Vedere quanto costa ogni carico di lavoro e quali richieste ridurre.
- [Database](/docs/telemetry/databases): I carichi di lavoro di database nel cluster vengono rilevati e ottengono pagine proprie.
- [Collector OpenTelemetry sull'host](/docs/telemetry/host-otel-collector): Monitorare macchine Linux, macOS e Windows fuori da Kubernetes.
:::
