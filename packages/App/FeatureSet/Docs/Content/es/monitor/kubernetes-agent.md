# Agente de Kubernetes (instalación con Helm)

El agente de Kubernetes de OneUptime es un chart de Helm que recoge las métricas, los eventos y los registros de pods de su clúster, las trazas de aplicación capturadas con eBPF y las métricas del sistema operativo de cada nodo, y los envía a OneUptime. Un solo `helm install` lo deja funcionando, sin cambios de código en sus aplicaciones. Los [monitores de Kubernetes](/docs/monitor/kubernetes-monitor) alertan sobre lo que envía.

> [!NOTE]
> Esta página y Agente de Kubernetes instalan el mismo Helm chart del agente de Kubernetes de OneUptime. Use esta página para una instalación rápida paso a paso con Helm y un ajuste preestablecido para su plataforma, o abra [Agente de Kubernetes](/docs/telemetry/kubernetes-agent) para la referencia completa principal (todas las opciones, el complemento de Amazon EKS, OpenShift y el agente de IA de Kubernetes).

:::cards
- [Instalar el agente](#instalar-el-agente): Cuatro pasos con Helm.
- [Elegir un preset](#elegir-un-preset): Clústeres estándar, GKE Autopilot, EKS Fargate u OpenShift.
- [Opciones comunes](#opciones-comunes): Los ajustes que cambian la mayoría de los clústeres.
- [Solución de problemas](#solución-de-problemas): Un script de diagnóstico y los problemas habituales.
:::

## Qué instala el chart

El chart ejecuta algunas cargas de trabajo en su propio namespace. Cada una envía lo que recoge a su URL de OneUptime por OTLP, con la clave de ingesta que le proporcione.

```mermaid title="De su clúster a OneUptime"
flowchart LR
    subgraph cluster["Su clúster"]
        direction TB
        nodes["Cada nodo Linux:<br/>colector de nodo, eBPF"]
        collector["Colector del clúster"]
        ai["Agente de IA<br/>de Kubernetes"]
    end
    nodes -->|"registros,<br/>métricas,<br/>trazas"| oneuptime["OneUptime"]
    collector -->|"métricas,<br/>eventos"| oneuptime
    ai <-->|"kubectl de<br/>solo lectura"| oneuptime
```

| Carga de trabajo | Tipo | Qué hace | Activado por defecto |
| --- | --- | --- | --- |
| Colector del clúster | Deployment | Métricas del clúster, eventos de Kubernetes y las especificaciones completas de pods, nodos y cargas de trabajo, desde la API de Kubernetes. | Sí |
| Colector de nodo | DaemonSet | Registros de pods desde `/var/log/pods`, métricas de kubelet y, si se activan, las métricas de cAdvisor y del sistema operativo del nodo. | Sí |
| Instrumentación eBPF (OBI) | DaemonSet | Trazas HTTP, gRPC, SQL y Redis y métricas de solicitudes de cada pod, y el mapa de servicios. | No |
| Agente de IA de Kubernetes | Deployment | Permite que OneUptime AI ejecute `kubectl` de solo lectura mientras investiga un incidente o una alerta de este clúster. | No |
| Motor de costos y sondeador | Deployments | Cuánto cuesta cada namespace y cada carga de trabajo: OpenCost, el pequeño Prometheus que necesita y el agente de costos que envía lo que calculan. | No (si se activa, se ejecuta excepto con los presets `gke-autopilot` y `eks-fargate`) |
| Lector de registros | Deployment | Registros de pods a través de la API de Kubernetes, donde el colector de nodo no puede leerlos. | Con los presets `gke-autopilot`, `eks-fargate` y `openshift-restricted` |
| Perfilador eBPF | DaemonSet | Flame graphs de CPU continuos de cada proceso. | No |
| kube-state-metrics | Deployment | Fases de los pods, motivos de espera de los contenedores y cuotas de recursos. | No |

Todas las imágenes del agente son solo para Linux, así que cada carga de trabajo queda fijada a nodos Linux.

## Antes de empezar

- **Una clave de ingesta.** Cree una en OneUptime en **Ajustes del proyecto → Telemetría y APM → Claves de ingesta**. El agente la envía como la cabecera `x-oneuptime-token`, así que una clave de API de proyecto no sirve aquí.
- **Helm 3** y acceso con `kubectl` al clúster. Las actualizaciones usan `--reset-then-reuse-values`, que requiere Helm 3.14 o posterior.
- **Un nombre para el clúster**, único en su proyecto. El chart se niega a instalarse sin uno: dos clústeres con el mismo nombre aparecerían como uno solo.
- **HTTPS saliente** desde el clúster hacia su URL de OneUptime.

## Instalar el agente

:::steps
### Añadir el repositorio de Helm

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com
helm repo update
```

### Instalar el chart

Sustituya la URL por su URL de OneUptime, y los dos marcadores por su clave de ingesta y el nombre del clúster:

```bash
helm install kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --create-namespace \
  --set oneuptime.url=https://oneuptime.com \
  --set oneuptime.ingestionKey=<YOUR_INGESTION_KEY> \
  --set clusterName=<A_UNIQUE_NAME_FOR_THIS_CLUSTER>
```

Esto usa el preset `standard`. En GKE Autopilot o EKS Fargate, [elija su preset](#elegir-un-preset) en su lugar.

### Comprobar que los pods se ejecutan

```bash
kubectl get pods -n oneuptime-agent
```

Cada pod debería llegar a `Running` en uno o dos minutos.

### Encontrar el clúster en OneUptime

Abra **Productos → Infraestructura → Kubernetes → Todos los clústeres**. El clúster aparece con su nombre en pocos minutos, y se van rellenando sus nodos, pods y cargas de trabajo.
:::

## Elegir un preset

Algunas plataformas de Kubernetes no permiten que una carga de trabajo monte un volumen `hostPath` ni que ejecute un DaemonSet, que es lo que usa el colector de nodo. El ajuste `preset` elige lo que funciona en la suya:

| Preset | Para | Registros de pods | En cada nodo |
| --- | --- | --- | --- |
| `standard` (predeterminado) | Autogestionado, **EKS on EC2**, **GKE Standard**, **AKS**, minikube, kind, k3s | El colector de nodo lee `/var/log/pods` | Métricas de kubelet, y de cAdvisor y del sistema operativo si se activan |
| `gke-autopilot` | **GKE Autopilot** | El lector de registros los lee a través de la API de Kubernetes | Métricas de kubelet, y de cAdvisor si se activan, sin `hostPath` |
| `eks-fargate` | **EKS Fargate** | El lector de registros los lee a través de la API de Kubernetes | Nada: Fargate no ejecuta DaemonSets |
| `openshift` | **OpenShift**: OpenShift Container Platform, ROSA, ARO, OKD | El colector de nodo lee `/var/log/pods` | Métricas de kubelet, y de cAdvisor y del sistema operativo si se activan |
| `openshift-restricted` | **OpenShift**, si un administrador no quiere añadir ninguna SCC | El lector de registros los lee a través de la API de Kubernetes | Métricas de kubelet, y de cAdvisor si se activan, sin `hostPath` |

Si no está seguro, deje `preset` sin definir para obtener `standard`. Si la instalación falla con un error de Pod Security que menciona `hostPath`, instale de nuevo con `gke-autopilot`, o con `eks-fargate` en EKS Fargate.

GKE Autopilot y EKS Fargate también rechazan los pods privilegiados, que la instrumentación eBPF y el perfilado necesitan, así que sus presets dejan fuera ambos.

En OpenShift, la restricción de contexto de seguridad (SCC) predeterminada, `restricted-v2`, rechaza el colector de nodo y los pods de eBPF. El preset `openshift` crea una SCC para cada uno, usada solo por su propia cuenta de servicio, y deja que OpenShift elija el ID de usuario de todos los demás pods:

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

Si un administrador no quiere añadir ninguna SCC, instale en su lugar con `--set preset=openshift-restricted`. El chart no crea entonces ninguna SCC y cada pod se ejecuta bajo `restricted-v2`: los registros de pods llegan a través de la API de Kubernetes, y no hay métricas del sistema operativo, trazas de eBPF ni perfiles. Consulte [OpenShift](/docs/telemetry/kubernetes-agent#openshift).

## Etiquetar el clúster

Las etiquetas que pasa en la instalación se asocian al clúster, y a los servicios y hosts que informa este agente. `--set oneuptime.labels.<key>=<value>` se convierte en una etiqueta de proyecto llamada `<key>:<value>`:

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

O manténgalas en un archivo de valores:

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

Cada registro que envía este agente - registros, métricas, trazas y perfiles - lleva entonces `team:payments`, `env:production` y `region:us-east-1`. Cada etiqueta es un atributo de recurso `oneuptime.label.<key>=<value>`, y OneUptime convierte en etiqueta cada atributo que empieza por `oneuptime.label.`. Las etiquetas se comparan sin distinguir mayúsculas de minúsculas, así que una etiqueta `Production` existente se reutiliza, no se duplica. El agente nunca elimina una etiqueta que usted añadió en OneUptime.

## Registros de pods

`preset` establece `logs.mode`, que también puede establecer usted mismo:

| `logs.mode` | Cómo se leen los registros | Ventajas | Tenga en cuenta |
| --- | --- | --- | --- |
| `daemonset` | Un colector de nodo por nodo sigue los archivos de `/var/log/pods`. | La menor sobrecarga, escala con los nodos, ninguna carga sobre el servidor de API de Kubernetes, sigue la rotación de registros. | Necesita `hostPath` y DaemonSets. |
| `api` | Un lector de registros transmite el registro de cada contenedor desde la API de Kubernetes, como hace `kubectl logs -f`. | Funciona donde `hostPath` está bloqueado o se aplica el Pod Security Standard `restricted`. | Cada flujo de contenedor es una conexión de larga duración con el servidor de API. Una réplica gestiona unos pocos miles de contenedores. |
| `disabled` | Nada. | Para aplicaciones que ya envían sus registros de otra forma. | |

Para desactivar la recogida de registros, establezca `--set logs.enabled=false` y envíe los registros de la aplicación con los SDK de [OpenTelemetry](/docs/telemetry/open-telemetry) en su lugar. Las métricas no se ven afectadas: el colector de nodo sigue en marcha.

### Clústeres con varios sistemas operativos (grupos de nodos Windows)

Los nodos Windows nunca ejecutan un pod del agente. Los datos a nivel de clúster sobre ellos y sus pods siguen llegando, porque vienen de la API de Kubernetes: condiciones de los nodos, fases de los pods, eventos de Kubernetes y kube-state-metrics. Lo que les falta a los nodos Windows es lo que se recoge en el nodo: métricas del sistema operativo, métricas de kubelet y cAdvisor, trazas eBPF, perfiles y, en el modo de registros `daemonset`, los registros de pods.

Para recoger también los registros de los pods de nodos Windows, active el modo híbrido:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set logs.windowsPods.enabled=true
```

El lector de registros se ejecuta entonces junto a los colectores de nodo, solo para los pods de nodos Windows. Los pods Linux conservan la lectura de archivos, más barata, y los dos se reparten los pods según el sistema operativo del nodo, así que ninguna línea de registro se envía dos veces.

- **Versión de la imagen del lector.** El reparto solo para Windows está integrado en el lector de registros, que se ejecuta desde la imagen `oneuptime/agent`. El chart rechaza los valores que aún nombran la imagen `kubernetes-log-tailer`, a la que sustituyó: ponga `logs.api.image.repository` en `oneuptime/agent` o en su réplica de ella. No fije `logs.api.image.tag` en una versión anterior a la publicación del chart y, si un nodo pudiera tener en caché una imagen `release` antigua, añada `--set logs.api.image.pullPolicy=Always` a la actualización.
- **Filtrado por severidad.** Con `filters.logs.minSeverity` establecido, una línea sin severidad reconocible se descarta en el camino del colector de nodo pero se conserva en el del lector de registros - consulte [Filtrado por severidad de logs](/docs/telemetry/kubernetes-agent#filtrado-por-severidad-de-logs). Así, los pods Windows pueden enviar más líneas sin nivel que los pods Linux.

## Trazas de aplicación con eBPF

Con `--set ebpf.enabled=true` (o `--set profile=full`), el chart ejecuta [OpenTelemetry eBPF Instrumentation (OBI)](https://opentelemetry.io/docs/zero-code/obi/) en cada nodo. OBI carga programas eBPF en el kernel de Linux y observa el tráfico de red de cada pod, de modo que puede reconstruir las llamadas HTTP y HTTPS, gRPC, y SQL y Redis sin ningún cambio en sus aplicaciones: sin SDK, sin sidecar. Las envía a OneUptime como trazas y métricas de solicitudes.

Sus servicios aparecen en **Productos → Trazas** y en el mapa de servicios en uno o dos minutos, con `k8s.cluster.name` establecido al nombre del clúster, para que pueda filtrar por clúster.

### Activar eBPF

eBPF está desactivado por defecto. Actívelo con `--set ebpf.enabled=true`, excepto cuando:

- El clúster es **GKE Autopilot** o **EKS Fargate**. Sus presets dejan eBPF desactivado, diga lo que diga `ebpf.enabled`: esas plataformas rechazan los pods privilegiados, y OBI debe ser privilegiado para cargar sus programas.
- Los nodos ejecutan un kernel anterior a **Linux 5.8** sin BTF. Debian 11, Ubuntu 20.10, Fedora 34, RHEL 9 y posteriores sirven.
- Sus aplicaciones ya envían trazas con un SDK de OpenTelemetry, y no las quiere por duplicado.

### Qué envía eBPF

OBI envía varios tipos de señal. Cada uno puede desactivarse con `--set ebpf.features.<key>=false`:

| Ajuste | Predeterminado | Qué añade |
| --- | --- | --- |
| `ebpf.features.httpMetrics` | activado | Métricas de solicitudes HTTP y gRPC por servicio: tasa de solicitudes, histogramas de latencia y errores. |
| `ebpf.features.spanMetrics` | activado | Métricas de spans: llamadas y duración por servicio, ruta u operación, tipo de span y estado - `traces.span.metrics.calls` y `traces.span.metrics.duration` (segundos). |
| `ebpf.features.serviceGraph` | activado | La tasa y la latencia de cada llamada de un servicio a otro, que dibujan el mapa de servicios. |
| `ebpf.features.networkMetrics` | activado | Bytes y paquetes entre cada par de pods, por TCP y UDP, con sus nombres de Kubernetes. Muestra cada par de pods que se comunican, incluso por protocolos que OBI no puede leer. |
| `ebpf.features.networkInterZoneMetrics` | desactivado | Lo mismo entre zonas. Duplica el número de series: actívelo solo si planifica por zona. |
| `ebpf.features.tcpStats` | activado | Estadísticas TCP por nodo: tiempos de ida y vuelta, conexiones fallidas y retransmisiones. |

### Enlazar trazas entre servicios

OBI también lleva la traza a través de una llamada: cuando el pod A llama al pod B por HTTP o gRPC, el span del lado de B se une a la traza de A, sin SDK en ninguna de las dos aplicaciones. **Está activado por defecto.** Sin ello, una llamada a un pod de otro nodo empieza una traza propia; en el mismo nodo, OBI enlaza los dos extremos por sí mismo. Desactívelo con `--set ebpf.contextPropagation=false` si se encuentra con el problema descrito en la advertencia de abajo.

| Opción | Predeterminado | Qué hace |
| --- | --- | --- |
| `ebpf.contextPropagation` | activado | Escribe un `traceparent` W3C en el tráfico saliente, para que los spans se enlacen entre servicios. |
| `ebpf.contextPropagationMode` | `headers` | Cómo: `headers` (cabeceras de solicitud HTTP/1.1, lo más acotado), `tcp` (una opción TCP, a través de Linux Traffic Control) o `all` (ambos). Solo se lee cuando `contextPropagation` está activado. |
| `ebpf.trackRequestHeaders` | activado | Sigue las cabeceras de solicitud en el kernel, para que el lado receptor encuentre el `traceparent` también en servidores HTTP simples. Solo tiene efecto cuando `contextPropagation` está activado. |

> [!WARNING]
> Todos los modos de propagación modifican tráfico que ya está en curso. Para HTTP simple, OBI amplía la solicitud saliente en el kernel para que quepa la cabecera; para TLS y TCP sin procesar añade una opción TCP desde un hook de Traffic Control, reescribiendo el paquete y su suma de comprobación. Si la contabilidad de bytes de la conexión no se corrige entonces con exactitud, el flujo se **desincroniza**: las transferencias a través de un proxy como nginx se cuelgan a mitad, en cuanto una respuesta supera unos 64 KB, hasta que la conexión agota su tiempo de espera. Las solicitudes pequeñas siguen funcionando, así que parece un fallo de la aplicación o del proxy. Ninguna versión del kernel hace desaparecer la reescritura. Si las transferencias grandes a través de su proxy se atascan después de instalar el agente, o si un service mesh o un plugin de red eBPF empieza a hacer fallar pods, desactívela: las trazas, las métricas de solicitudes y el mapa de servicios funcionan sin ella, y un SDK de OpenTelemetry en sus servicios enlaza las trazas sin ninguna reescritura en el kernel. Un agente actualizado con `--reuse-values` conserva el valor que tenía, y los charts anteriores la traían desactivada: actualice con `--reset-then-reuse-values` para aplicar el nuevo valor predeterminado.

### Enlazar registros con trazas

**Desactivado por defecto.** Cuando está activado, OBI adjunta una sonda a la llamada al sistema `write()` de cada proceso que instrumenta, y:

- Una **línea de registro JSON** recibe los campos `trace_id` y `span_id` (se conservan los campos que la línea ya tiene). El colector de nodo los mueve a los campos de traza propios del registro, así que los registros de un span están a un clic en OneUptime, igual que la traza de una línea de registro.
- **Cualquier otra línea de registro** se recoge sin cambios, sin el enlace, a menos que establezca también `ebpf.logEnricher.plainText=true`. Entonces OBI le añade ` trace_id=… span_id=…`, y el colector de nodo mueve los ids al registro y los quita de la línea, de modo que OneUptime la muestra tal como la escribió su aplicación. La línea del archivo de registro del contenedor, que imprime `kubectl logs`, conserva la anotación.

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set ebpf.logToTraceCorrelation=true
```

| Opción | Predeterminado | Qué hace |
| --- | --- | --- |
| `ebpf.logToTraceCorrelation` | `false` | Activa el enriquecedor de registros de OBI y el traslado de `trace_id` del colector de nodo. |
| `ebpf.logEnricher.services` | `[{service: [{exe_path: "*"}]}]` | Qué procesos toca el enriquecedor. Cada entrada es un selector [GlobAttributes](https://opentelemetry.io/docs/zero-code/obi/configure/options/#service-discovery) de OBI, con campos como `exe_path`, `languages`, `k8s_pod_labels`, `k8s_pod_annotations`, `open_ports` y `cmd_args`. |
| `ebpf.logEnricher.plainText` | `false` | Enlaza también las líneas de registro en texto sin formato (que no son JSON). Cambia la línea que conserva el archivo de registro del contenedor. |

> [!NOTE]
> Cada línea que escribe un proceso seleccionado aparece entonces dos veces en el archivo de registro del contenedor en el nodo, una de ellas como bytes nulos: OBI no puede detener una escritura, así que sobrescribe la línea y la vuelve a escribir él mismo, sea JSON o no y haya o no una traza que enlazar. El colector de nodo descarta los bytes nulos. Aun así, el archivo se llena y rota más o menos el doble de rápido, `grep` lo toma por un archivo binario y cualquier otro colector de registros del nodo también tiene que descartar las líneas que coinciden con `^[\x00\s]*$`. Ninguna versión de OBI hasta la 1.0.1 tiene una opción para evitarlo, así que apunta `ebpf.logEnricher.services` a los servicios cuyos registros enlazas.

#### Agentes APM que fallan con él

El enriquecedor reescribe el búfer de salida de la aplicación **dentro del proceso**: cuando un proceso seleccionado llama a `write()`, OBI borra los bytes originales y escribe una copia enriquecida. Los agentes APM que se cargan mediante `LD_PRELOAD` y envuelven `write()` ellos mismos no lo soportan:

| Agente APM | Biblioteca | Qué ocurre |
| --- | --- | --- |
| Dynatrace OneAgent | `liboneagentproc.so` | La aplicación falla con SIGSEGV (código de salida 139). El propio `write()` del watchdog de Dynatrace se bloquea más allá de su límite de 10 segundos y el OneAgent se reinicia en bucle. |
| New Relic | `libnewrelic*.so` | El mismo tipo de fallo. |
| AppDynamics | `libappdynamics*.so` | El mismo tipo de fallo. |
| Datadog | `libdd*.so` | El mismo tipo de fallo. |
| Instana | `libinstana*.so` | El mismo tipo de fallo. |

**Las aplicaciones .NET son las más expuestas:** el agente .NET de Dynatrace siempre se carga mediante `LD_PRELOAD`, y el registro de consola de Microsoft.Extensions.Logging no usa búfer, así que cada línea toma ese camino. Las aplicaciones Python y Go no suelen verse afectadas.

Para usarlo junto a uno de estos agentes, apunte `logEnricher.services` solo a los pods que no lo tienen. El enriquecedor no puede excluir, así que liste los que hay que enriquecer:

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

O elija por runtime. La carga de Dynatrace mediante `LD_PRELOAD` apunta a .NET, así que enriquecer solo Python, Go, Ruby y Node.js lo evita:

```yaml title="values.yaml"
ebpf:
  logToTraceCorrelation: true
  logEnricher:
    services:
      - service:
          - languages: "python,go,ruby,nodejs"
```

#### Los registros deben ser JSON y sin búfer

- **Solo las líneas JSON reciben un `trace_id`.** Cambie el logger a un formato JSON: `structlog`, `pino`, `winston`, `serilog`, `logback-json`, klog `--logging-format=json` y similares.
- **La salida con búfer rompe el enlace**, porque entonces el `write()` ocurre en otro hilo distinto del de la solicitud. En **Python**, establezca `PYTHONUNBUFFERED=1`. En **.NET**, llame a `Console.SetOut(new StreamWriter(Console.OpenStandardOutput()) { AutoFlush = true })` al arrancar; `AddConsole()` de Microsoft.Extensions.Logging y los sinks asíncronos de Serilog no funcionan, el `WriteTo.Console()` simple de Serilog sí.
- Greenlet, gevent, Tornado y otros runtimes asíncronos personalizados no están cubiertos.

### Ajustar eBPF

| Opción | Predeterminado | Qué hace |
| --- | --- | --- |
| `ebpf.enabled` | `false` | Ejecuta el DaemonSet de eBPF. `false` lo omite. |
| `ebpf.image.tag` | `v0.14.0` | La imagen de OBI. OBI es anterior a la 1.0: fije una versión que haya probado y vuelva a probar antes de cambiarla. |
| `ebpf.autoTargetExe` | `*` | Globs de los ejecutables que se instrumentan, separados por comas. Acótelo, como en `*/python,*/java`, para instrumentar menos runtimes. |
| `ebpf.excludeExePaths` | Shells, fontanería del clúster, sidecars de service mesh, agentes CNI, navegadores, ClickHouse, colectores y el propio OBI | Globs de los ejecutables que se omiten, separados por comas. Un glob amplio también omite sus propios binarios. |
| `ebpf.logLevel` | `info` | `debug`, `info`, `warn` o `error`. |
| `ebpf.printTraces` | `false` | Imprime también los spans en el registro de OBI, para comprobar lo que captura. |
| `ebpf.resources.*` | `100m` de CPU y `512Mi` de memoria solicitados, límites de `2000m` y `2Gi` | Auméntelos para nodos con mucho tráfico o muchos procesos de corta duración. |

Para comprobar que OBI se ejecuta y ve tráfico:

```bash
kubectl get pods -n oneuptime-agent -l component=ebpf-instrument
kubectl logs -n oneuptime-agent -l component=ebpf-instrument --tail=200
```

## Perfilado continuo de CPU

El [OpenTelemetry eBPF Profiler](https://github.com/open-telemetry/opentelemetry-ebpf-profiler) también puede ejecutarse en cada nodo, como la imagen `otel/opentelemetry-collector-ebpf-profiler`. Muestrea lo que ejecuta cada proceso, 19 veces por segundo, en Go, Java, .NET, Python, Ruby, Node.js, PHP, Perl, C, C++ y Rust, y envía los perfiles a OneUptime. Aparecen en **Productos → Perfiles**, y como flame graph en cada span de traza.

**El perfilado está desactivado por defecto:** cuesta más CPU y memoria por nodo que la instrumentación eBPF. Actívelo con `--set profiling.enabled=true`.

Con la instrumentación eBPF también activada (desactivada por defecto), cada muestra lleva la traza a la que pertenece, así que un span tiene su propio flame graph. Para ello, el chart pide a OBI que mantenga disponible el contexto de traza en curso (`OTEL_EBPF_BPF_POPULATE_TRACE_CONTEXT=true`), lo que cuesta un poco a las aplicaciones instrumentadas en cada cambio de contexto asíncrono. Establezca `profiling.obiProcessContext=false` para tener flame graphs sin el enlace a los spans.

El perfilado necesita **Linux 5.10** o posterior, y un pod privilegiado con los ID de proceso del nodo: no puede ejecutarse en GKE Autopilot ni en EKS Fargate, y sus presets lo dejan desactivado. En nodos que son a su vez contenedores, como kind o k3d, no distingue los procesos, y casi ninguna muestra se enlaza a un span.

| Opción | Predeterminado | Qué hace |
| --- | --- | --- |
| `profiling.enabled` | `false` | Ejecuta el DaemonSet del perfilador. |
| `profiling.image.tag` | `0.152.0` | La imagen del perfilador. Es anterior a la 1.0: fije una versión que haya probado. |
| `profiling.samplesPerSecond` | `19` | Cuántas muestras por segundo. 19 evita alinearse con las frecuencias de temporizador habituales. |
| `profiling.offCpuThreshold` | `0` | Un valor mayor que 0 y hasta 1 perfila también el tiempo pasado fuera de la CPU, lo que muestra la contención de bloqueos y la E/S bloqueante, con un coste adicional. |
| `profiling.tracers` | `""` (todos los runtimes) | Los trazadores de lenguaje que se cargan, separados por comas, como `go,python`. |
| `profiling.obiProcessContext` | `true` | Enlaza las muestras con las trazas de OBI, y hace que OBI mantenga disponible el contexto de traza para ello. |

## Otras recogidas de datos

| Opción | Predeterminado | Qué añade |
| --- | --- | --- |
| `hostMetrics.enabled` | desactivado | Las métricas del sistema operativo de cada nodo desde `/proc` y `/sys`: colas de E/S de disco, inodos del sistema de archivos, errores de interfaces de red, paginación y carga media. Se ejecuta en el colector de nodo, sin pods adicionales. Ninguna página ni plantilla de monitor de OneUptime las lee, y el colector de nodo monta el sistema de archivos raíz del nodo para leerlas: actívelas para sus propios gráficos y monitores. |
| `kubeletstats.utilizationMetrics.enabled` | activado | La CPU y la memoria de contenedores y pods como porcentaje de su solicitud y su límite, que leen las plantillas Pod CPU Saturating Container Limit y Pod Memory Saturating Container Limit. Un contenedor sin límite (o sin solicitud) no tiene ninguna de estas series, y un pod solo cuando todos sus contenedores lo tienen. |
| `kubeletstats.volumeMetrics.enabled` | activado | El espacio libre y total de cada PVC (`k8s.volume.available`, `k8s.volume.capacity`), nombrado por su reclamación: el uso, el espacio libre y la capacidad en las páginas de reclamaciones de volúmenes persistentes, y lo que lee la plantilla PVC Almost Full. Una reclamación llena al 80 % o más aparece en Requiere atención del clúster. Unas pocas series por volumen y pod, para los volúmenes que guardan datos (reclamaciones, emptyDirs, hostPaths): los volúmenes configMap, secret, downwardAPI y de token de cuenta de servicio de un pod se descartan en el nodo. |
| `cadvisor.enabled` | desactivado | La limitación de CPU y los cierres por OOM desde el `/metrics/cadvisor` de cada kubelet: `container_cpu_cfs_throttled_seconds_total`, `container_cpu_cfs_periods_total` y `container_oom_events_total`, y nada más. Ninguna página ni plantilla de monitor de OneUptime los lee, y cada scrape hace que el kubelet genere las métricas de cAdvisor de todos sus contenedores: actívelo para sus propios gráficos y monitores. |
| `kubeStateMetrics.enabled` | desactivado | Fases de los pods (Pending, Terminating), pods que no pueden programarse, motivos de espera de los contenedores (CrashLoopBackOff, ImagePullBackOff) y uso de cuotas de recursos, desde kube-state-metrics. `kubeStateMetrics.mode: bundled` (lo predeterminado) ejecuta un pequeño kube-state-metrics por usted; `external` lee uno que ya ejecuta, en `kubeStateMetrics.endpoint`. |
| `auditLogs.enabled` | desactivado | El registro de auditoría de Kubernetes, `/var/log/kubernetes/audit.log`: cada solicitud a la API, de quién y sobre qué. Solo clústeres autogestionados: los gestionados (EKS, GKE, AKS, DOKS) lo envían al proveedor de la nube. |
| `csi.enabled` | desactivado | Las métricas de los controladores de almacenamiento CSI, de los pods etiquetados `app=csi-driver` o `app.kubernetes.io/component=csi-driver`: tiempos de conexión y desconexión de volúmenes, fallos de aprovisionamiento, IOPS. |
| `coreDns.enabled` | desactivado | Las métricas de CoreDNS en `:9153/metrics`: tasa de consultas, latencia, aciertos de caché y errores. |
| `controlPlane.enabled` | desactivado | El servidor de API, en su dirección dentro del clúster, y etcd, el planificador y el gestor de controladores en los endpoints que se indiquen ([Activar la supervisión del plano de control](/docs/telemetry/kubernetes-agent#activar-la-supervisión-del-plano-de-control)). Solo clústeres autogestionados: los gestionados no los exponen. |
| `cost.enabled` | `false` | Cuánto cuesta cada namespace y cada carga de trabajo, con la capacidad ociosa y la eficiencia, también como métricas sobre las que alertar: activado, excepto con los presets `gke-autopilot` y `eks-fargate`; `false` lo desactiva. Consulte [Observabilidad de costos de Kubernetes](/docs/telemetry/kubernetes-cost). |

## Opciones comunes

| Opción | Predeterminado | Qué hace |
| --- | --- | --- |
| `oneuptime.url` | (obligatorio) | Su URL de OneUptime. |
| `oneuptime.ingestionKey` | (obligatorio) | La clave de ingesta, de **Ajustes del proyecto → Telemetría y APM → Claves de ingesta**. Se envía como la cabecera `x-oneuptime-token`; una clave de API de proyecto no sirve. Alias heredado: `oneuptime.apiKey`. |
| `clusterName` | (obligatorio) | El nombre del clúster, único en el proyecto. Cada registro lo lleva como `k8s.cluster.name`. |
| `preset` | (vacío: `standard`) | `standard`, `gke-autopilot`, `eks-fargate`, `openshift` u `openshift-restricted`. Consulte [Elegir un preset](#elegir-un-preset). |
| `oneuptime.labels` | `{}` | Etiquetas para cada registro de este agente. Consulte [Etiquetar el clúster](#etiquetar-el-clúster). |
| `namespaceFilters.rules` | Deja `kube-system` fuera de `podLogs` y `ebpfDiscovery` | Reglas que incluyen o excluyen namespaces, para `podLogs`, `ebpfDiscovery`, `metrics` y `traces`. Los patrones pueden usar `*`, y excluir siempre gana. |
| `filters.logs.minSeverity` | `""` | Descarta las líneas de registro de pods por debajo de este nivel: `TRACE`, `DEBUG`, `INFO`, `WARN`, `ERROR` o `FATAL`. |
| `filters.metrics.exclude` | `[]` | Nombres de métricas que se descartan. |
| `sampling.traces.percentage` | `100` | La parte de las trazas que se conserva, de 0 a 100. Las trazas se conservan o descartan completas. |
| `logs.enabled` | `true` | Recoge los registros de pods. |
| `logs.mode` | (según `preset`) | `daemonset`, `api` o `disabled`. Prevalece sobre el preset. |
| `logs.windowsPods.enabled` | `false` | Sigue también los pods de nodos Windows. Consulte [Clústeres con varios sistemas operativos](#clústeres-con-varios-sistemas-operativos-grupos-de-nodos-windows). |
| `logs.api.replicas` | `1` | Réplicas del lector de registros, en modo `api`. |
| `logs.extraOperators` | `[]` | Operators del colector propios, para un formato de log que el agente no lee, en modo `daemonset`. Consulte [Leer un formato de log propio](/docs/telemetry/kubernetes-agent#leer-un-formato-de-log-propio). |
| `ebpf.enabled` | `false` | Trazas eBPF y métricas de solicitudes. Consulte [Trazas de aplicación con eBPF](#trazas-de-aplicación-con-ebpf). |
| `profiling.enabled` | `false` | Flame graphs de CPU. Consulte [Perfilado continuo de CPU](#perfilado-continuo-de-cpu). |
| `kubeStateMetrics.enabled` | `false` | El estado del clúster desde kube-state-metrics. |
| `aiAgent.enabled` | `false` | El agente de IA de Kubernetes. Consulte [Agente de IA de Kubernetes](/docs/telemetry/kubernetes-agent#agente-de-ia-de-kubernetes) para saber qué puede hacer. |

El [`values.yaml`](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/kubernetes-agent/values.yaml) del chart lista y explica cada opción, y [Agente de Kubernetes](/docs/telemetry/kubernetes-agent) cubre el filtrado, el muestreo y cómo reducir el volumen de datos.

## Actualización

```bash
helm repo update
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --reset-then-reuse-values
```

`--reset-then-reuse-values` (Helm 3.14 y posterior) conserva los valores que usted estableció - el preset, el nombre del clúster, los filtros - y toma todos los demás valores del nuevo chart. Añada cualquier `--set` nuevo después de él. Con Helm 3.13 o anterior, actualice en su lugar con los valores que estableció:

```bash
helm repo update
helm get values kubernetes-agent --namespace oneuptime-agent -o yaml > values.yaml && \
  helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent -f values.yaml
```

No actualice con `--reuse-values`: conserva también los valores predeterminados del chart desde el que actualiza, así que los valores predeterminados de un chart más nuevo, su imagen de eBPF entre ellos, nunca se aplican. Cuando una release funciona con los valores predeterminados de un chart antiguo, las notas que Helm imprime tras la instalación o la actualización terminan con una advertencia y el comando que lo corrige.

> [!WARNING]
> **Las métricas de spans de eBPF tienen nombres nuevos.** `ebpf.features.spanMetrics` envía ahora `traces.span.metrics.calls` y `traces.span.metrics.duration` (segundos) en lugar de `traces_spanmetrics_calls_total` y `traces_spanmetrics_latency`: las mismas series, con los nombres que mantiene OBI (que dejó obsoletos los antiguos). Un panel, un gráfico o un monitor de métricas sobre un nombre antiguo no recibe datos nuevos tras la actualización, sin ningún error - páselo al nombre nuevo, y actualice cualquier entrada de `filters.metrics` que nombre uno antiguo.

## Desinstalación

```bash
helm uninstall kubernetes-agent --namespace oneuptime-agent
kubectl delete namespace oneuptime-agent
```

## Solución de problemas

:::details El clúster aparece como Disconnected, o no llegan datos
Ejecute el script de diagnóstico del chart. Comprueba los pods, la clave de ingesta y la salida del clúster, pregunta a OneUptime si la clave se acepta e imprime un único veredicto. Solo lee, y no cambia nada:

```bash
curl -fsSL https://oneuptime.com/install/kubernetes-agent/troubleshoot.sh \
  | bash -s -- -n oneuptime-agent
```

Cada instancia de OneUptime sirve este script para su propia versión: en una instancia autoalojada, usa tu URL en lugar de `https://oneuptime.com`. Para leer el script antes de ejecutarlo, abre su dirección en un navegador.

La causa habitual, sobre todo tras una reinstalación, es una clave de ingesta incorrecta o revocada: OneUptime la rechaza, y el colector descarta cada lote mientras sus pods siguen en `Running`.
:::

:::details La instalación falla con «hostPath volumes are not allowed»
El clúster bloquea `hostPath`. Cambie a un preset que lea los registros a través de la API de Kubernetes; también deja fuera eBPF:

```bash
helm repo update
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent \
  --reset-then-reuse-values \
  --set preset=gke-autopilot
```

En EKS Fargate, use `--set preset=eks-fargate`.
:::

:::details Pods del agente atascados en ImagePullBackOff en nodos Windows
Los charts antiguos programaban los DaemonSets del agente en nodos Windows, donde sus imágenes Linux nunca pueden descargarse. Ejecute `helm upgrade`: el chart actual fija cada carga de trabajo a nodos Linux, y los pods atascados desaparecen. Para recoger los registros de los pods de nodos Windows, consulte [Clústeres con varios sistemas operativos](#clústeres-con-varios-sistemas-operativos-grupos-de-nodos-windows).
:::

:::details No llegan registros a OneUptime
Compruebe los pods del agente y sus registros:

```bash
kubectl get pods -n oneuptime-agent
kubectl logs -n oneuptime-agent -l app.kubernetes.io/part-of=oneuptime --tail=200
```

En modo `api`, el lector de registros responde en `/healthz`, puerto 13133, con el estado de sus exportaciones: acceda a él con `kubectl port-forward`.
:::

:::details Los pods de eBPF están en CrashLoopBackOff, o no arrancan
Lea el registro de OBI:

```bash
kubectl logs -n oneuptime-agent -l component=ebpf-instrument --tail=200
```

- **El kernel es demasiado antiguo, o no tiene BTF.** OBI necesita Linux 5.8 o posterior con BTF; compruébelo con `uname -r` en un nodo. Si no puede actualizarlo, desactive eBPF con `--set ebpf.enabled=false`.
- **Se rechazan los pods privilegiados.** Algunos clústeres los rechazan incluso fuera de Autopilot y Fargate. Desactive eBPF.
- **OBI se ejecuta, pero no llegan trazas.** Establezca `--set ebpf.printTraces=true` y vuelva a leer el registro de OBI. Si aparecen spans ahí, la exportación a OneUptime falla: compruebe la URL y la clave de ingesta. Si no aparecen, puede que el tráfico esté cifrado por una biblioteca TLS que OBI no puede leer, como una enlazada estáticamente.
:::

:::details Las transferencias grandes se cuelgan tras instalar el agente
Es `ebpf.contextPropagation`, activado por defecto, reescribiendo el tráfico: consulte la advertencia en [Enlazar trazas entre servicios](#enlazar-trazas-entre-servicios). Desactívelo con `--set ebpf.contextPropagation=false`.
:::

:::details Las aplicaciones fallan con el código de salida 139 tras activar el enlace de registros
Un agente APM que se carga mediante `LD_PRELOAD` está en los mismos pods: consulte [Agentes APM que fallan con él](#agentes-apm-que-fallan-con-él). Desactive `ebpf.logToTraceCorrelation`, o apunte `ebpf.logEnricher.services` a pods sin ese agente.
:::

:::details Un solo lector de registros no basta para el clúster (modo api)
Aumente el número de lectores de registros. Se reparten los pods entre ellos, así que uno solo de ellos lee y envía los registros de cada pod:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set logs.api.replicas=2
```

Un lector de registros lee unos pocos miles de contenedores. Cambie el número con este ajuste, no con `kubectl scale`: cada lector es un Deployment propio, y todos los pods de un mismo Deployment leen lo mismo.
:::

## Próximos pasos

:::cards
- [Monitor de Kubernetes](/docs/monitor/kubernetes-monitor): Alertar sobre lo que envía el agente.
- [Agente de Kubernetes](/docs/telemetry/kubernetes-agent): Filtrado, muestreo, el agente de IA y cómo reducir el volumen de datos.
- [Observabilidad de costos de Kubernetes](/docs/telemetry/kubernetes-cost): Ver cuánto cuesta cada carga de trabajo.
- [Monitor de trazas](/docs/monitor/traces-monitor): Alertar sobre las trazas que captura eBPF.
:::
