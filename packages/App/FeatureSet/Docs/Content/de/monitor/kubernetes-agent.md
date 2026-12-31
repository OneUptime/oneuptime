# Kubernetes-Agent (Helm-Installation)

Der OneUptime-Kubernetes-Agent ist ein Helm-Chart, das die Metriken, Ereignisse und Pod-Logs Ihres Clusters, per eBPF erfasste Anwendungs-Traces und die Betriebssystem-Metriken jedes Knotens sammelt und an OneUptime sendet. Ein einziges `helm install` richtet ihn ein, ohne Codeänderungen in Ihren Anwendungen. [Kubernetes-Monitore](/docs/monitor/kubernetes-monitor) warnen auf Grundlage dessen, was er sendet.

> [!NOTE]
> Diese Seite und Kubernetes-Agent installieren dasselbe OneUptime-Kubernetes-Agent-Helm-Chart. Nutzen Sie diese Seite für eine schnelle Schritt-für-Schritt-Helm-Installation mit Plattform-Preset oder öffnen Sie [Kubernetes-Agent](/docs/telemetry/kubernetes-agent) als vollständige Hauptreferenz (alle Optionen, Amazon-EKS-Add-on, OpenShift und Kubernetes-AI-Agent).

:::cards
- [Den Agenten installieren](#den-agenten-installieren): Vier Schritte mit Helm.
- [Ein Preset wählen](#ein-preset-wählen): Standard-Cluster, GKE Autopilot, EKS Fargate oder OpenShift.
- [Häufige Optionen](#häufige-optionen): Die Einstellungen, die die meisten Cluster ändern.
- [Fehlerbehebung](#fehlerbehebung): Ein Diagnoseskript und die üblichen Probleme.
:::

## Was das Chart installiert

Das Chart führt einige Workloads in seinem eigenen Namespace aus. Jeder sendet, was er sammelt, über OTLP an Ihre OneUptime-URL, mit dem Ingestion-Schlüssel, den Sie ihm geben.

```mermaid title="Von Ihrem Cluster zu OneUptime"
flowchart LR
    subgraph cluster["Ihr Cluster"]
        direction TB
        nodes["Jeder Linux-Knoten:<br/>Knoten-Collector, eBPF"]
        collector["Cluster-Collector"]
        ai["Kubernetes-KI-Agent"]
    end
    nodes -->|"Logs,<br/>Metriken,<br/>Traces"| oneuptime["OneUptime"]
    collector -->|"Metriken,<br/>Ereignisse"| oneuptime
    ai <-->|"nur lesendes<br/>kubectl"| oneuptime
```

| Workload | Art | Was er tut | Standardmäßig an |
| --- | --- | --- | --- |
| Cluster-Collector | Deployment | Cluster-Metriken, Kubernetes-Ereignisse und die vollständigen Spezifikationen von Pods, Knoten und Workloads, aus der Kubernetes-API. | Ja |
| Knoten-Collector | DaemonSet | Pod-Logs aus `/var/log/pods`, Kubelet-Metriken und, wenn Sie sie einschalten, cAdvisor-Metriken und die Betriebssystem-Metriken des Knotens. | Ja |
| eBPF-Instrumentierung (OBI) | DaemonSet | HTTP-, gRPC-, SQL- und Redis-Traces und Anfragemetriken jedes Pods sowie die Service-Map. | Nein |
| Kubernetes-KI-Agent | Deployment | Lässt OneUptime AI nur lesendes `kubectl` ausführen, während sie einen Vorfall oder eine Warnung auf diesem Cluster untersucht. | Nein |
| Kosten-Engine und Poller | Deployments | Was jeder Namespace und jeder Workload kostet: OpenCost, das kleine Prometheus, das es braucht, und der Kosten-Agent, der sendet, was sie berechnen. | Nein (eingeschaltet läuft sie, außer mit den Presets `gke-autopilot` und `eks-fargate`) |
| Log-Tailer | Deployment | Pod-Logs über die Kubernetes-API, wo der Knoten-Collector sie nicht lesen kann. | Mit den Presets `gke-autopilot`, `eks-fargate` und `openshift-restricted` |
| eBPF-Profiler | DaemonSet | Fortlaufende CPU-Flammengrafiken jedes Prozesses. | Nein |
| kube-state-metrics | Deployment | Pod-Phasen, Wartegründe von Containern und Ressourcenkontingente. | Nein |

Jedes Agent-Image läuft nur unter Linux, deshalb ist jeder Workload an Linux-Knoten gebunden.

## Bevor Sie beginnen

- **Ein Ingestion-Schlüssel.** Erstellen Sie einen in OneUptime unter **Projekteinstellungen → Telemetrie & APM → Ingestion-Schlüssel**. Der Agent sendet ihn als Header `x-oneuptime-token`, ein Projekt-API-Schlüssel funktioniert hier also nicht.
- **Helm 3** und `kubectl`-Zugriff auf den Cluster. Upgrades verwenden `--reset-then-reuse-values`, was Helm 3.14 oder neuer erfordert.
- **Ein Name für den Cluster**, eindeutig in Ihrem Projekt. Das Chart verweigert die Installation ohne einen: Zwei Cluster mit demselben Namen würden als einer erscheinen.
- **Ausgehendes HTTPS** vom Cluster zu Ihrer OneUptime-URL.

## Den Agenten installieren

:::steps
### Das Helm-Repository hinzufügen

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com
helm repo update
```

### Das Chart installieren

Ersetzen Sie die URL durch Ihre OneUptime-URL und die beiden Platzhalter durch Ihren Ingestion-Schlüssel und den Namen des Clusters:

```bash
helm install kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --create-namespace \
  --set oneuptime.url=https://oneuptime.com \
  --set oneuptime.ingestionKey=<YOUR_INGESTION_KEY> \
  --set clusterName=<A_UNIQUE_NAME_FOR_THIS_CLUSTER>
```

Dies verwendet das Preset `standard`. Auf GKE Autopilot oder EKS Fargate [wählen Sie stattdessen deren Preset](#ein-preset-wählen).

### Prüfen, ob die Pods laufen

```bash
kubectl get pods -n oneuptime-agent
```

Jeder Pod sollte innerhalb von ein bis zwei Minuten `Running` erreichen.

### Den Cluster in OneUptime finden

Öffnen Sie **Produkte → Infrastruktur → Kubernetes → Alle Cluster**. Der Cluster erscheint innerhalb weniger Minuten unter seinem Namen, und seine Knoten, Pods und Workloads füllen sich.
:::

## Ein Preset wählen

Manche Kubernetes-Plattformen erlauben einem Workload nicht, ein `hostPath`-Volume einzuhängen oder ein DaemonSet auszuführen, was der Knoten-Collector nutzt. Die Einstellung `preset` wählt, was auf Ihrer funktioniert:

| Preset | Verwenden für | Pod-Logs | Auf jedem Knoten |
| --- | --- | --- | --- |
| `standard` (Standard) | Selbst verwaltet, **EKS on EC2**, **GKE Standard**, **AKS**, minikube, kind, k3s | Der Knoten-Collector liest `/var/log/pods` | Kubelet-Metriken, und cAdvisor- und Betriebssystem-Metriken, wenn eingeschaltet |
| `gke-autopilot` | **GKE Autopilot** | Der Log-Tailer liest sie über die Kubernetes-API | Kubelet-Metriken, und cAdvisor-Metriken, wenn eingeschaltet, ohne `hostPath` |
| `eks-fargate` | **EKS Fargate** | Der Log-Tailer liest sie über die Kubernetes-API | Nichts: Fargate führt keine DaemonSets aus |
| `openshift` | **OpenShift**: OpenShift Container Platform, ROSA, ARO, OKD | Der Knoten-Collector liest `/var/log/pods` | Kubelet-Metriken, und cAdvisor- und Betriebssystem-Metriken, wenn eingeschaltet |
| `openshift-restricted` | **OpenShift**, wenn ein Admin keine SCC hinzufügen will | Der Log-Tailer liest sie über die Kubernetes-API | Kubelet-Metriken, und cAdvisor-Metriken, wenn eingeschaltet, ohne `hostPath` |

Wenn Sie unsicher sind, lassen Sie `preset` leer, um `standard` zu erhalten. Schlägt die Installation mit einem Pod-Security-Fehler fehl, der `hostPath` nennt, installieren Sie erneut mit `gke-autopilot`, oder mit `eks-fargate` auf EKS Fargate.

GKE Autopilot und EKS Fargate verweigern außerdem privilegierte Pods, die die eBPF-Instrumentierung und das Profiling brauchen, deshalb lassen deren Presets beides weg.

Auf OpenShift lehnt die standardmäßige Security Context Constraint (SCC), `restricted-v2`, den Knoten-Collector und die eBPF-Pods ab. Das Preset `openshift` legt für beide je eine SCC an, die nur von ihrem eigenen Dienstkonto verwendet wird, und lässt OpenShift die Benutzer-ID aller anderen Pods wählen:

:::tabs
@tab Standard
```bash
helm install kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --create-namespace \
  --set oneuptime.url=https://oneuptime.com \
  --set oneuptime.ingestionKey=<YOUR_INGESTION_KEY> \
  --set clusterName=prod
```
@tab GKE Autopilot
```bash
helm install kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --create-namespace \
  --set oneuptime.url=https://oneuptime.com \
  --set oneuptime.ingestionKey=<YOUR_INGESTION_KEY> \
  --set clusterName=prod-gke-autopilot \
  --set preset=gke-autopilot
```
@tab EKS Fargate
```bash
helm install kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --create-namespace \
  --set oneuptime.url=https://oneuptime.com \
  --set oneuptime.ingestionKey=<YOUR_INGESTION_KEY> \
  --set clusterName=prod-eks-fargate \
  --set preset=eks-fargate
```
@tab OpenShift
```bash
helm install kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --create-namespace \
  --set oneuptime.url=https://oneuptime.com \
  --set oneuptime.ingestionKey=<YOUR_INGESTION_KEY> \
  --set clusterName=prod-openshift \
  --set preset=openshift
```
:::

Wenn ein Admin keine SCC hinzufügen will, installieren Sie stattdessen mit `--set preset=openshift-restricted`. Das Chart legt dann keine SCC an, und jeder Pod läuft unter `restricted-v2`: Pod-Logs kommen über die Kubernetes-API, und es gibt keine Betriebssystem-Metriken, eBPF-Traces oder Profile. Siehe [OpenShift](/docs/telemetry/kubernetes-agent#openshift).

## Den Cluster mit Labels versehen

Labels, die Sie bei der Installation übergeben, werden dem Cluster und den Diensten und Hosts zugeordnet, die dieser Agent meldet. `--set oneuptime.labels.<key>=<value>` wird zu einem Projekt-Label namens `<key>:<value>`:

```bash
helm install kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --create-namespace \
  --set oneuptime.url=https://oneuptime.com \
  --set oneuptime.ingestionKey=<YOUR_INGESTION_KEY> \
  --set clusterName=prod \
  --set oneuptime.labels.team=payments \
  --set oneuptime.labels.env=production \
  --set oneuptime.labels.region=us-east-1
```

Oder halten Sie sie in einer Values-Datei fest:

```yaml title="values.yaml"
oneuptime:
  url: https://oneuptime.com
  ingestionKey: <YOUR_INGESTION_KEY>
  labels:
    team: payments
    env: production
    region: us-east-1
clusterName: prod
```

```bash
helm install kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --create-namespace \
  -f values.yaml
```

Jeder Datensatz, den dieser Agent sendet - Logs, Metriken, Traces und Profile -, trägt dann `team:payments`, `env:production` und `region:us-east-1`. Jedes Label ist ein Ressourcenattribut `oneuptime.label.<key>=<value>`, und OneUptime macht aus jedem Attribut, das mit `oneuptime.label.` beginnt, ein Label. Labels werden ohne Rücksicht auf Groß- und Kleinschreibung abgeglichen, sodass ein vorhandenes Label `Production` wiederverwendet statt verdoppelt wird. Der Agent entfernt nie ein Label, das Sie in OneUptime hinzugefügt haben.

## Pod-Logs

`preset` setzt `logs.mode`, das Sie auch selbst setzen können:

| `logs.mode` | Wie Logs gelesen werden | Gut | Achten Sie auf |
| --- | --- | --- | --- |
| `daemonset` | Ein Knoten-Collector pro Knoten liest die Dateien unter `/var/log/pods` mit. | Geringster Aufwand, skaliert mit den Knoten, keine Last auf dem Kubernetes-API-Server, folgt der Log-Rotation. | Braucht `hostPath` und DaemonSets. |
| `api` | Ein Log-Tailer streamt das Log jedes Containers aus der Kubernetes-API, wie `kubectl logs -f`. | Funktioniert, wo `hostPath` gesperrt ist oder der Pod-Security-Standard `restricted` gilt. | Jeder Container-Stream ist eine langlebige Verbindung zum API-Server. Ein Replikat bewältigt einige tausend Container. |
| `disabled` | Nichts. | Für Anwendungen, die ihre Logs bereits anders senden. | |

Um die Log-Erfassung auszuschalten, setzen Sie `--set logs.enabled=false` und senden Anwendungslogs stattdessen mit den [OpenTelemetry](/docs/telemetry/open-telemetry)-SDKs. Metriken sind nicht betroffen: Der Knoten-Collector läuft weiter.

### Gemischte Cluster (Windows-Knotenpools)

Windows-Knoten führen nie einen Agent-Pod aus. Daten auf Cluster-Ebene über sie und ihre Pods kommen trotzdem an, weil sie aus der Kubernetes-API stammen: Knotenzustände, Pod-Phasen, Kubernetes-Ereignisse und kube-state-metrics. Was Windows-Knoten fehlt, ist das, was auf dem Knoten erfasst wird: Betriebssystem-Metriken, Kubelet- und cAdvisor-Metriken, eBPF-Traces, Profile und im Log-Modus `daemonset` die Pod-Logs.

Um auch die Logs von Pods auf Windows-Knoten zu erfassen, schalten Sie den Hybridmodus ein:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set logs.windowsPods.enabled=true
```

Der Log-Tailer läuft dann neben den Knoten-Collectors, nur für die Pods auf Windows-Knoten. Linux-Pods behalten das günstigere Mitlesen der Dateien, und beide teilen die Pods nach Betriebssystem des Knotens auf, sodass keine Logzeile doppelt gesendet wird.

- **Version des Tailer-Images.** Die Aufteilung nur für Windows ist im Log-Tailer eingebaut, der aus dem Image `oneuptime/agent` läuft. Das Chart lehnt Werte ab, die noch das Image `kubernetes-log-tailer` nennen, das es ersetzt hat: Setzen Sie `logs.api.image.repository` auf `oneuptime/agent` oder auf Ihren Spiegel davon. Pinnen Sie `logs.api.image.tag` nicht auf eine Version, die älter ist als das Release des Charts, und wenn ein Knoten ein altes `release`-Image zwischengespeichert haben könnte, fügen Sie dem Upgrade `--set logs.api.image.pullPolicy=Always` hinzu.
- **Filtern nach Schweregrad.** Ist `filters.logs.minSeverity` gesetzt, wird eine Zeile ohne erkennbaren Schweregrad auf dem Weg des Knoten-Collectors verworfen, auf dem des Log-Tailers aber behalten - siehe [Filterung nach Log-Schweregrad](/docs/telemetry/kubernetes-agent#filterung-nach-log-schweregrad). Windows-Pods können dann mehr Zeilen ohne Stufe senden als Linux-Pods.

## Anwendungs-Traces mit eBPF

Mit `--set ebpf.enabled=true` (oder `--set profile=full`) führt das Chart [OpenTelemetry eBPF Instrumentation (OBI)](https://opentelemetry.io/docs/zero-code/obi/) auf jedem Knoten aus. OBI lädt eBPF-Programme in den Linux-Kernel und beobachtet den Netzwerkverkehr jedes Pods, sodass es HTTP- und HTTPS-, gRPC- sowie SQL- und Redis-Aufrufe ohne jede Änderung an Ihren Anwendungen rekonstruieren kann: kein SDK, kein Sidecar. Es sendet sie als Traces und Anfragemetriken an OneUptime.

Ihre Dienste erscheinen innerhalb von ein bis zwei Minuten unter **Produkte → Traces** und auf der Service-Map, mit `k8s.cluster.name` auf den Namen des Clusters gesetzt, sodass Sie nach Cluster filtern können.

### eBPF einschalten

eBPF ist standardmäßig aus. Schalten Sie es mit `--set ebpf.enabled=true` ein, außer wenn:

- Der Cluster **GKE Autopilot** oder **EKS Fargate** ist. Deren Presets lassen eBPF aus, was auch immer `ebpf.enabled` sagt: Diese Plattformen verweigern privilegierte Pods, und OBI muss privilegiert sein, um seine Programme zu laden.
- Die Knoten einen Kernel älter als **Linux 5.8** ohne BTF ausführen. Debian 11, Ubuntu 20.10, Fedora 34, RHEL 9 und neuer sind in Ordnung.
- Ihre Anwendungen bereits Traces mit einem OpenTelemetry-SDK senden und Sie sie nicht doppelt haben wollen.

### Was eBPF sendet

OBI sendet mehrere Arten von Signalen. Jede lässt sich mit `--set ebpf.features.<key>=false` ausschalten:

| Einstellung | Standard | Was sie hinzufügt |
| --- | --- | --- |
| `ebpf.features.httpMetrics` | an | HTTP- und gRPC-Anfragemetriken pro Dienst: Anfragerate, Latenzhistogramme und Fehler. |
| `ebpf.features.spanMetrics` | an | Span-Metriken: Aufrufe und Dauer pro Dienst, Route oder Operation, Span-Art und Status - `traces.span.metrics.calls` und `traces.span.metrics.duration` (Sekunden). |
| `ebpf.features.serviceGraph` | an | Rate und Latenz jedes Aufrufs von einem Dienst zu einem anderen, die die Service-Map zeichnen. |
| `ebpf.features.networkMetrics` | an | Bytes und Pakete zwischen jedem Paar von Pods, über TCP und UDP, mit ihren Kubernetes-Namen. Zeigt jedes Paar von Pods, die miteinander sprechen, auch über Protokolle, die OBI nicht lesen kann. |
| `ebpf.features.networkInterZoneMetrics` | aus | Dasselbe zwischen Zonen. Verdoppelt die Anzahl der Serien: Schalten Sie es nur ein, wenn Sie nach Zonen planen. |
| `ebpf.features.tcpStats` | an | TCP-Statistiken pro Knoten: Umlaufzeiten, fehlgeschlagene Verbindungen und Neuübertragungen. |

### Traces über Dienste hinweg verknüpfen

OBI gibt den Trace auch über einen Aufruf hinweg weiter: Wenn Pod A Pod B über HTTP oder gRPC aufruft, schließt sich der Span auf der Seite von B dem Trace von A an, ohne SDK in einer der beiden Anwendungen. **Das ist standardmäßig an.** Ohne diese Weitergabe beginnt ein Aufruf an einen Pod auf einem anderen Knoten einen eigenen Trace; auf demselben Knoten verknüpft OBI die beiden Enden selbst. Schalten Sie es mit `--set ebpf.contextPropagation=false` aus, wenn Sie auf das Problem aus der Warnung unten stoßen.

| Option | Standard | Was sie tut |
| --- | --- | --- |
| `ebpf.contextPropagation` | an | Schreibt ein W3C-`traceparent` in ausgehenden Verkehr, sodass Spans über Dienste hinweg verknüpft werden. |
| `ebpf.contextPropagationMode` | `headers` | Wie: `headers` (HTTP/1.1-Anfrageheader, am engsten), `tcp` (eine TCP-Option, über Linux Traffic Control) oder `all` (beides). Wird nur gelesen, wenn `contextPropagation` an ist. |
| `ebpf.trackRequestHeaders` | an | Verfolgt Anfrageheader im Kernel, sodass die empfangende Seite das `traceparent` auch auf einfachen HTTP-Servern findet. Wirkt nur, wenn `contextPropagation` an ist. |

> [!WARNING]
> Jeder Weitergabemodus verändert Verkehr, der bereits unterwegs ist. Bei einfachem HTTP vergrößert OBI die ausgehende Anfrage im Kernel, damit der Header hineinpasst; bei TLS und rohem TCP fügt es über einen Traffic-Control-Hook eine TCP-Option hinzu und schreibt dabei das Paket und seine Prüfsumme neu. Wird die Byte-Buchhaltung der Verbindung danach nicht exakt korrigiert, **desynchronisiert** der Stream: Übertragungen durch einen Proxy wie nginx bleiben mittendrin hängen, sobald eine Antwort etwa 64 KB überschreitet, bis die Verbindung in eine Zeitüberschreitung läuft. Kleine Anfragen funktionieren weiter, sodass es wie ein Fehler der Anwendung oder des Proxys aussieht. Keine Kernel-Version lässt das Umschreiben verschwinden. Wenn große Übertragungen durch Ihren Proxy nach der Installation des Agenten stocken oder ein Service Mesh oder ein eBPF-Netzwerk-Plugin plötzlich Pods fehlschlagen lässt, schalten Sie es aus: Traces, Anfragemetriken und die Service-Map funktionieren alle ohne es, und ein OpenTelemetry-SDK in Ihren Diensten verknüpft Traces ganz ohne Umschreiben im Kernel. Ein mit `--reuse-values` aktualisierter Agent behält den Wert, den er hatte, und frühere Charts lieferten es ausgeschaltet aus: Führen Sie das Upgrade mit `--reset-then-reuse-values` durch, um den neuen Standardwert zu übernehmen.

### Logs mit Traces verknüpfen

**Standardmäßig aus.** Wenn es an ist, hängt OBI eine Probe an den Systemaufruf `write()` jedes Prozesses, den es instrumentiert, und:

- Eine **JSON-Logzeile** erhält die Felder `trace_id` und `span_id` (Felder, die die Zeile bereits hat, bleiben erhalten). Der Knoten-Collector verschiebt sie in die eigenen Trace-Felder des Log-Datensatzes, sodass die Logs eines Spans in OneUptime einen Klick entfernt sind, ebenso der Trace einer Logzeile.
- **Jede andere Logzeile** wird unverändert erfasst, ohne die Verknüpfung, es sei denn, Sie setzen zusätzlich `ebpf.logEnricher.plainText=true`. OBI hängt ihr dann ` trace_id=… span_id=…` an, und der Knoten-Collector verschiebt die IDs in den Log-Datensatz und entfernt sie aus der Zeile, sodass OneUptime sie so zeigt, wie Ihre App sie geschrieben hat. Die Zeile in der Logdatei des Containers, die `kubectl logs` ausgibt, behält die Annotation.

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set ebpf.logToTraceCorrelation=true
```

| Option | Standard | Was sie tut |
| --- | --- | --- |
| `ebpf.logToTraceCorrelation` | `false` | Schaltet den Log-Enricher von OBI und das Übernehmen von `trace_id` durch den Knoten-Collector ein. |
| `ebpf.logEnricher.services` | `[{service: [{exe_path: "*"}]}]` | Welche Prozesse der Enricher berührt. Jeder Eintrag ist ein OBI-Selektor [GlobAttributes](https://opentelemetry.io/docs/zero-code/obi/configure/options/#service-discovery), mit Feldern wie `exe_path`, `languages`, `k8s_pod_labels`, `k8s_pod_annotations`, `open_ports` und `cmd_args`. |
| `ebpf.logEnricher.plainText` | `false` | Verknüpft auch Logzeilen im Klartext (kein JSON). Ändert die Zeile, die die Logdatei des Containers behält. |

> [!NOTE]
> Jede Zeile, die ein ausgewählter Prozess schreibt, steht dann zweimal in der Logdatei des Containers auf dem Knoten, einmal als Nullbytes: OBI kann einen Schreibvorgang nicht aufhalten. Es überschreibt die Zeile deshalb und schreibt sie selbst noch einmal, ob JSON oder nicht und ob es einen Trace zu verknüpfen gibt oder nicht. Der Knoten-Collector verwirft die Nullbytes. Die Datei füllt sich und rotiert trotzdem etwa doppelt so schnell, `grep` hält sie für eine Binärdatei, und ein anderer Log-Collector auf dem Knoten muss die Zeilen, auf die `^[\x00\s]*$` passt, ebenfalls verwerfen. Kein OBI-Release bis 1.0.1 hat eine Option dagegen. Richten Sie `ebpf.logEnricher.services` deshalb auf die Dienste, deren Logs Sie verknüpfen.

#### APM-Agenten, die damit abstürzen

Der Enricher schreibt den Ausgabepuffer der Anwendung **innerhalb des Prozesses** um: Wenn ein ausgewählter Prozess `write()` aufruft, leert OBI die ursprünglichen Bytes und schreibt eine angereicherte Kopie. APM-Agenten, die über `LD_PRELOAD` geladen werden und `write()` selbst umhüllen, überstehen das nicht:

| APM-Agent | Bibliothek | Was passiert |
| --- | --- | --- |
| Dynatrace OneAgent | `liboneagentproc.so` | Die Anwendung stürzt mit SIGSEGV ab (Exit 139). Das eigene `write()` des Dynatrace-Watchdogs bleibt über sein Limit von 10 Sekunden hängen, und der OneAgent startet in einer Schleife neu. |
| New Relic | `libnewrelic*.so` | Dieselbe Art von Absturz. |
| AppDynamics | `libappdynamics*.so` | Dieselbe Art von Absturz. |
| Datadog | `libdd*.so` | Dieselbe Art von Absturz. |
| Instana | `libinstana*.so` | Dieselbe Art von Absturz. |

**.NET-Anwendungen sind am stärksten betroffen:** Der .NET-Agent von Dynatrace wird immer über `LD_PRELOAD` geladen, und das Konsolenlog von Microsoft.Extensions.Logging ist ungepuffert, sodass jede Zeile diesen Weg nimmt. Python- und Go-Anwendungen sind meist nicht betroffen.

Um es neben einem dieser Agenten zu nutzen, richten Sie `logEnricher.services` nur auf die Pods ohne einen. Der Enricher kann nichts ausschließen, listen Sie also die anzureichernden auf:

```yaml title="values.yaml"
ebpf:
  logToTraceCorrelation: true
  logEnricher:
    services:
      # Enrich only pods with the apm-agent=none label
      - service:
          - k8s_pod_labels:
              apm-agent: "none"
```

Oder wählen Sie nach Laufzeit. Das Laden von Dynatrace über `LD_PRELOAD` zielt auf .NET, sodass das Anreichern nur von Python, Go, Ruby und Node.js es vermeidet:

```yaml title="values.yaml"
ebpf:
  logToTraceCorrelation: true
  logEnricher:
    services:
      - service:
          - languages: "python,go,ruby,nodejs"
```

#### Logs müssen JSON und ungepuffert sein

- **Nur JSON-Zeilen erhalten eine `trace_id`.** Stellen Sie den Logger auf ein JSON-Format um: `structlog`, `pino`, `winston`, `serilog`, `logback-json`, klog `--logging-format=json` und ähnliche.
- **Gepufferte Ausgabe bricht die Verknüpfung**, weil `write()` dann in einem anderen Thread als die Anfrage geschieht. In **Python** setzen Sie `PYTHONUNBUFFERED=1`. In **.NET** rufen Sie beim Start `Console.SetOut(new StreamWriter(Console.OpenStandardOutput()) { AutoFlush = true })` auf; `AddConsole()` von Microsoft.Extensions.Logging und die asynchronen Sinks von Serilog funktionieren nicht, das einfache `WriteTo.Console()` von Serilog schon.
- Greenlet, gevent, Tornado und andere eigene asynchrone Laufzeitumgebungen werden nicht abgedeckt.

### eBPF abstimmen

| Option | Standard | Was sie tut |
| --- | --- | --- |
| `ebpf.enabled` | `false` | Führt das eBPF-DaemonSet aus. `false` lässt es weg. |
| `ebpf.image.tag` | `v0.14.0` | Das OBI-Image. OBI ist vor 1.0: Pinnen Sie eine getestete Version und testen Sie erneut, bevor Sie sie ändern. |
| `ebpf.autoTargetExe` | `*` | Globs der zu instrumentierenden ausführbaren Dateien, durch Kommas getrennt. Schränken Sie sie ein, etwa auf `*/python,*/java`, um weniger Laufzeitumgebungen zu instrumentieren. |
| `ebpf.excludeExePaths` | Shells, Cluster-Infrastruktur, Service-Mesh-Sidecars, CNI-Agenten, Browser, ClickHouse, Collectors und OBI selbst | Globs der zu überspringenden ausführbaren Dateien, durch Kommas getrennt. Ein breiter Glob überspringt auch Ihre eigenen Binärdateien. |
| `ebpf.logLevel` | `info` | `debug`, `info`, `warn` oder `error`. |
| `ebpf.printTraces` | `false` | Gibt Spans zusätzlich im eigenen Log von OBI aus, um zu prüfen, was es erfasst. |
| `ebpf.resources.*` | `100m` CPU und `512Mi` Speicher angefordert, `2000m` und `2Gi` als Limits | Erhöhen Sie sie für Knoten mit viel Verkehr oder vielen kurzlebigen Prozessen. |

Um zu prüfen, dass OBI läuft und Verkehr sieht:

```bash
kubectl get pods -n oneuptime-agent -l component=ebpf-instrument
kubectl logs -n oneuptime-agent -l component=ebpf-instrument --tail=200
```

## Fortlaufendes CPU-Profiling

Der [OpenTelemetry eBPF Profiler](https://github.com/open-telemetry/opentelemetry-ebpf-profiler) kann ebenfalls auf jedem Knoten laufen, als Image `otel/opentelemetry-collector-ebpf-profiler`. Er tastet 19-mal pro Sekunde ab, was jeder Prozess ausführt, in Go, Java, .NET, Python, Ruby, Node.js, PHP, Perl, C, C++ und Rust, und sendet die Profile an OneUptime. Sie erscheinen unter **Produkte → Profile** und als Flammengrafik an jedem Trace-Span.

**Profiling ist standardmäßig aus:** Es kostet pro Knoten mehr CPU und Speicher als die eBPF-Instrumentierung. Schalten Sie es mit `--set profiling.enabled=true` ein.

Ist auch die eBPF-Instrumentierung an (standardmäßig aus), trägt jede Stichprobe den Trace, zu dem sie gehört, sodass ein Span seine eigene Flammengrafik hat. Dafür bittet das Chart OBI, den laufenden Trace-Kontext verfügbar zu halten (`OTEL_EBPF_BPF_POPULATE_TRACE_CONTEXT=true`), was instrumentierte Anwendungen bei jedem asynchronen Kontextwechsel ein wenig kostet. Setzen Sie `profiling.obiProcessContext=false` für Flammengrafiken ohne Verknüpfung zu Spans.

Profiling braucht **Linux 5.10** oder neuer und einen privilegierten Pod mit den Prozess-IDs des Knotens: Es kann nicht auf GKE Autopilot oder EKS Fargate laufen, und deren Presets lassen es aus. Auf Knoten, die selbst Container sind, wie bei kind oder k3d, kann es Prozesse nicht unterscheiden, und fast keine Stichprobe wird einem Span zugeordnet.

| Option | Standard | Was sie tut |
| --- | --- | --- |
| `profiling.enabled` | `false` | Führt das Profiler-DaemonSet aus. |
| `profiling.image.tag` | `0.152.0` | Das Profiler-Image. Es ist vor 1.0: Pinnen Sie eine getestete Version. |
| `profiling.samplesPerSecond` | `19` | Wie viele Stichproben pro Sekunde. 19 vermeidet den Gleichlauf mit üblichen Timer-Frequenzen. |
| `profiling.offCpuThreshold` | `0` | Ein Wert über 0 bis 1 profiliert auch die Zeit außerhalb der CPU, was Sperrkonflikte und blockierende E/A zeigt, zu etwas höheren Kosten. |
| `profiling.tracers` | `""` (jede Laufzeitumgebung) | Die zu ladenden Sprach-Tracer, durch Kommas getrennt, etwa `go,python`. |
| `profiling.obiProcessContext` | `true` | Verknüpft Stichproben mit den Traces von OBI und lässt OBI den Trace-Kontext dafür verfügbar halten. |

## Weitere Datenerfassung

| Option | Standard | Was sie hinzufügt |
| --- | --- | --- |
| `hostMetrics.enabled` | aus | Die Betriebssystem-Metriken jedes Knotens aus `/proc` und `/sys`: E/A-Warteschlangen der Festplatten, Inodes der Dateisysteme, Fehler der Netzwerkschnittstellen, Paging und Load Average. Läuft im Knoten-Collector, ohne zusätzliche Pods. Keine OneUptime-Seite und keine Monitor-Vorlage liest sie, und der Knoten-Collector bindet dafür das Root-Dateisystem des Knotens ein: Schalten Sie sie für eigene Diagramme und Monitore ein. |
| `kubeletstats.utilizationMetrics.enabled` | an | CPU und Speicher von Containern und Pods als Prozentsatz ihrer Anforderung und ihres Limits, die die Vorlagen Pod CPU Saturating Container Limit und Pod Memory Saturating Container Limit lesen. Ein Container ohne Limit (oder Anforderung) bekommt keine dieser Serien, ein Pod nur dann, wenn jeder seiner Container eines hat. |
| `kubeletstats.volumeMetrics.enabled` | an | Der freie und gesamte Platz jedes PVC (`k8s.volume.available`, `k8s.volume.capacity`), nach seinem Claim benannt: die belegten, freien und gesamten Werte auf den Seiten der Persistent Volume Claims, und was die Vorlage PVC Almost Full liest. Ein Claim ab 80 % Belegung erscheint beim Cluster unter Erfordert Aufmerksamkeit. Einige Serien pro Volume und Pod, für die Volumes, die Daten enthalten (Claims, emptyDirs, hostPaths): Die configMap-, secret-, downwardAPI- und Service-Account-Token-Volumes eines Pods werden auf dem Knoten verworfen. |
| `cadvisor.enabled` | aus | CPU-Drosselung und OOM-Kills aus dem `/metrics/cadvisor` jedes Kubelets: `container_cpu_cfs_throttled_seconds_total`, `container_cpu_cfs_periods_total` und `container_oom_events_total`, und sonst nichts. Keine OneUptime-Seite und keine Monitor-Vorlage liest sie, und jeder Scrape lässt das Kubelet die cAdvisor-Metriken all seiner Container erzeugen: Schalten Sie es für eigene Diagramme und Monitore ein. |
| `kubeStateMetrics.enabled` | aus | Pod-Phasen (Pending, Terminating), Pods, die nicht eingeplant werden können, Wartegründe von Containern (CrashLoopBackOff, ImagePullBackOff) und die Nutzung von Ressourcenkontingenten, aus kube-state-metrics. `kubeStateMetrics.mode: bundled` (der Standard) führt ein kleines kube-state-metrics für Sie aus; `external` liest eines, das Sie bereits betreiben, unter `kubeStateMetrics.endpoint`. |
| `auditLogs.enabled` | aus | Das Kubernetes-Audit-Log, `/var/log/kubernetes/audit.log`: jede Anfrage an die API, von wem, auf was. Nur selbst verwaltete Cluster: verwaltete (EKS, GKE, AKS, DOKS) senden es an den Cloud-Anbieter. |
| `csi.enabled` | aus | Die Metriken von CSI-Speichertreibern, aus Pods mit dem Label `app=csi-driver` oder `app.kubernetes.io/component=csi-driver`: Zeiten zum Anhängen und Lösen von Volumes, Bereitstellungsfehler, IOPS. |
| `coreDns.enabled` | aus | Die Metriken von CoreDNS unter `:9153/metrics`: Abfragerate, Latenz, Cache-Treffer und Fehler. |
| `controlPlane.enabled` | aus | Der API-Server unter seiner Adresse im Cluster, und etcd, der Scheduler und der Controller-Manager unter den Endpunkten, die Sie angeben ([Control-Plane-Überwachung aktivieren](/docs/telemetry/kubernetes-agent#control-plane-überwachung-aktivieren)). Nur selbst verwaltete Cluster: verwaltete stellen sie nicht bereit. |
| `cost.enabled` | `false` | Was jeder Namespace und jeder Workload kostet, mit Leerlaufkapazität und Effizienz, auch als Metriken für Warnungen: an, außer mit den Presets `gke-autopilot` und `eks-fargate`; `false` schaltet es aus. Siehe [Kubernetes-Kosten-Observability](/docs/telemetry/kubernetes-cost). |

## Häufige Optionen

| Option | Standard | Was sie tut |
| --- | --- | --- |
| `oneuptime.url` | (erforderlich) | Ihre OneUptime-URL. |
| `oneuptime.ingestionKey` | (erforderlich) | Der Ingestion-Schlüssel, aus **Projekteinstellungen → Telemetrie & APM → Ingestion-Schlüssel**. Wird als Header `x-oneuptime-token` gesendet; ein Projekt-API-Schlüssel funktioniert nicht. Veralteter Alias: `oneuptime.apiKey`. |
| `clusterName` | (erforderlich) | Der Name des Clusters, eindeutig im Projekt. Jeder Datensatz trägt ihn als `k8s.cluster.name`. |
| `preset` | (leer: `standard`) | `standard`, `gke-autopilot`, `eks-fargate`, `openshift` oder `openshift-restricted`. Siehe [Ein Preset wählen](#ein-preset-wählen). |
| `oneuptime.labels` | `{}` | Labels für jeden Datensatz dieses Agenten. Siehe [Den Cluster mit Labels versehen](#den-cluster-mit-labels-versehen). |
| `namespaceFilters.rules` | Lässt `kube-system` aus `podLogs` und `ebpfDiscovery` heraus | Regeln, die Namespaces ein- oder ausschließen, für `podLogs`, `ebpfDiscovery`, `metrics` und `traces`. Muster können `*` verwenden, und Ausschließen gewinnt immer. |
| `filters.logs.minSeverity` | `""` | Verwirft Pod-Logzeilen unter dieser Stufe: `TRACE`, `DEBUG`, `INFO`, `WARN`, `ERROR` oder `FATAL`. |
| `filters.metrics.exclude` | `[]` | Zu verwerfende Metriknamen. |
| `sampling.traces.percentage` | `100` | Der Anteil der zu behaltenden Traces, von 0 bis 100. Ganze Traces werden behalten oder verworfen. |
| `logs.enabled` | `true` | Erfasst Pod-Logs. |
| `logs.mode` | (aus `preset`) | `daemonset`, `api` oder `disabled`. Überschreibt das Preset. |
| `logs.windowsPods.enabled` | `false` | Liest auch Pods auf Windows-Knoten mit. Siehe [Gemischte Cluster](#gemischte-cluster-windows-knotenpools). |
| `logs.api.replicas` | `1` | Replikate des Log-Tailers, im Modus `api`. |
| `logs.extraOperators` | `[]` | Eigene Collector-Operators für ein Log-Format, das der Agent nicht liest, im Modus `daemonset`. Siehe [Ein eigenes Log-Format lesen](/docs/telemetry/kubernetes-agent#ein-eigenes-log-format-lesen). |
| `ebpf.enabled` | `false` | eBPF-Traces und Anfragemetriken. Siehe [Anwendungs-Traces mit eBPF](#anwendungs-traces-mit-ebpf). |
| `profiling.enabled` | `false` | CPU-Flammengrafiken. Siehe [Fortlaufendes CPU-Profiling](#fortlaufendes-cpu-profiling). |
| `kubeStateMetrics.enabled` | `false` | Cluster-Zustand aus kube-state-metrics. |
| `aiAgent.enabled` | `false` | Der Kubernetes-KI-Agent. Siehe [Kubernetes-KI-Agent](/docs/telemetry/kubernetes-agent#kubernetes-ki-agent) dazu, was er tun darf. |

Die [`values.yaml`](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/kubernetes-agent/values.yaml) des Charts listet und erklärt jede Option, und [Kubernetes-Agent](/docs/telemetry/kubernetes-agent) behandelt Filtern, Sampling und das Begrenzen der Datenmenge.

## Upgrade

```bash
helm repo update
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --reset-then-reuse-values
```

`--reset-then-reuse-values` (Helm 3.14 und neuer) behält die Werte, die Sie gesetzt haben - das Preset, den Clusternamen, Filter - und übernimmt jeden anderen Wert aus dem neuen Chart. Fügen Sie neue `--set` danach hinzu. Unter Helm 3.13 oder älter führen Sie das Upgrade stattdessen mit den Werten durch, die Sie gesetzt haben:

```bash
helm repo update
helm get values kubernetes-agent --namespace oneuptime-agent -o yaml > values.yaml && \
  helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent -f values.yaml
```

Verwenden Sie für Upgrades nicht `--reuse-values`: Es behält auch die Standardwerte des Charts, von dem aus Sie aktualisieren, sodass die Standardwerte eines neueren Charts, darunter sein eBPF-Image, nie greifen. Läuft ein Release mit den Standardwerten eines älteren Charts, enden die Hinweise, die Helm nach der Installation oder dem Upgrade ausgibt, mit einer Warnung und dem Befehl, der das behebt.

> [!WARNING]
> **Die eBPF-Span-Metriken haben neue Namen.** `ebpf.features.spanMetrics` sendet jetzt `traces.span.metrics.calls` und `traces.span.metrics.duration` (Sekunden) statt `traces_spanmetrics_calls_total` und `traces_spanmetrics_latency`: dieselben Serien, unter den Namen, die OBI beibehält (die alten hat es als veraltet markiert). Ein Dashboard, ein Diagramm oder ein Metrik-Monitor auf einem alten Namen erhält nach dem Upgrade keine neuen Daten, ohne Fehler - stellen Sie ihn auf den neuen Namen um und aktualisieren Sie jeden Eintrag in `filters.metrics`, der einen alten nennt.

## Deinstallation

```bash
helm uninstall kubernetes-agent --namespace oneuptime-agent
kubectl delete namespace oneuptime-agent
```

## Fehlerbehebung

:::details Der Cluster zeigt Disconnected, oder es kommen keine Daten an
Führen Sie das Diagnoseskript des Charts aus. Es prüft die Pods, den Ingestion-Schlüssel und den Weg aus dem Cluster heraus, fragt OneUptime, ob der Schlüssel akzeptiert wird, und gibt ein einziges Urteil aus. Es liest nur und ändert nichts:

```bash
curl -fsSL https://oneuptime.com/install/kubernetes-agent/troubleshoot.sh \
  | bash -s -- -n oneuptime-agent
```

Jede OneUptime-Instanz stellt dieses Skript für ihr eigenes Release bereit: Verwenden Sie bei einer selbst gehosteten Instanz Ihre URL statt `https://oneuptime.com`. Um das Skript vor dem Ausführen zu lesen, öffnen Sie seine Adresse in einem Browser.

Die übliche Ursache, besonders nach einer Neuinstallation, ist ein falscher oder widerrufener Ingestion-Schlüssel: OneUptime lehnt ihn ab, und der Collector verwirft jeden Stapel, während seine Pods `Running` bleiben.
:::

:::details Die Installation schlägt mit "hostPath volumes are not allowed" fehl
Der Cluster sperrt `hostPath`. Wechseln Sie zu einem Preset, das Logs über die Kubernetes-API liest; es lässt auch eBPF weg:

```bash
helm repo update
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --reset-then-reuse-values \
  --set preset=gke-autopilot
```

Auf EKS Fargate verwenden Sie `--set preset=eks-fargate`.
:::

:::details Agent-Pods hängen in ImagePullBackOff auf Windows-Knoten
Ältere Charts haben die DaemonSets des Agenten auf Windows-Knoten eingeplant, wo ihre Linux-Images nie gezogen werden können. Führen Sie `helm upgrade` aus: Das aktuelle Chart bindet jeden Workload an Linux-Knoten, und die hängenden Pods verschwinden. Um die Logs von Pods auf Windows-Knoten zu erfassen, siehe [Gemischte Cluster](#gemischte-cluster-windows-knotenpools).
:::

:::details In OneUptime kommen keine Logs an
Prüfen Sie die Pods des Agenten und ihre Logs:

```bash
kubectl get pods -n oneuptime-agent
kubectl logs -n oneuptime-agent -l app.kubernetes.io/part-of=oneuptime --tail=200
```

Im Modus `api` antwortet der Log-Tailer unter `/healthz`, Port 13133, mit dem Stand seiner Exporte: Erreichen Sie ihn mit `kubectl port-forward`.
:::

:::details Die eBPF-Pods sind in CrashLoopBackOff oder starten nicht
Lesen Sie das Log von OBI:

```bash
kubectl logs -n oneuptime-agent -l component=ebpf-instrument --tail=200
```

- **Der Kernel ist zu alt oder hat kein BTF.** OBI braucht Linux 5.8 oder neuer mit BTF; prüfen Sie es mit `uname -r` auf einem Knoten. Wenn Sie ihn nicht aktualisieren können, schalten Sie eBPF mit `--set ebpf.enabled=false` aus.
- **Privilegierte Pods werden verweigert.** Manche Cluster verweigern sie auch außerhalb von Autopilot und Fargate. Schalten Sie eBPF aus.
- **OBI läuft, aber es kommen keine Traces an.** Setzen Sie `--set ebpf.printTraces=true` und lesen Sie das Log von OBI erneut. Spans dort bedeuten, dass der Export zu OneUptime fehlschlägt: Prüfen Sie die URL und den Ingestion-Schlüssel. Keine Spans dort können bedeuten, dass der Verkehr von einer TLS-Bibliothek verschlüsselt wird, die OBI nicht lesen kann, etwa einer statisch gelinkten.
:::

:::details Große Übertragungen hängen nach der Installation des Agenten
Das ist `ebpf.contextPropagation`, das standardmäßig an ist und Verkehr umschreibt: siehe die Warnung unter [Traces über Dienste hinweg verknüpfen](#traces-über-dienste-hinweg-verknüpfen). Schalten Sie es mit `--set ebpf.contextPropagation=false` aus.
:::

:::details Anwendungen stürzen mit Exit-Code 139 ab, nachdem die Log-Verknüpfung eingeschaltet wurde
In denselben Pods läuft ein APM-Agent, der über `LD_PRELOAD` geladen wird: siehe [APM-Agenten, die damit abstürzen](#apm-agenten-die-damit-abstürzen). Schalten Sie `ebpf.logToTraceCorrelation` aus oder richten Sie `ebpf.logEnricher.services` auf Pods ohne diesen Agenten.
:::

:::details Ein Log-Tailer reicht für den Cluster nicht aus (Modus api)
Erhöhen Sie die Anzahl der Log-Tailer. Sie teilen die Pods unter sich auf, sodass die Logs jedes Pods von einem von ihnen gelesen und gesendet werden:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set logs.api.replicas=2
```

Ein Log-Tailer liest einige Tausend Container. Ändern Sie die Anzahl mit dieser Einstellung, nicht mit `kubectl scale`: Jeder Tailer ist ein eigenes Deployment, und alle Pods eines Deployments lesen dasselbe.
:::

## Nächste Schritte

:::cards
- [Kubernetes-Überwachung](/docs/monitor/kubernetes-monitor): Auf das warnen, was der Agent sendet.
- [Kubernetes-Agent](/docs/telemetry/kubernetes-agent): Filtern, Sampling, der KI-Agent und das Begrenzen der Datenmenge.
- [Kubernetes-Kosten-Observability](/docs/telemetry/kubernetes-cost): Sehen, was jeder Workload kostet.
- [Traces-Überwachung](/docs/monitor/traces-monitor): Auf die Traces warnen, die eBPF erfasst.
:::
