# Monitor de Kubernetes

Un monitor de Kubernetes alerta sobre las métricas que el agente de Kubernetes de OneUptime envía desde un clúster: nodos, pods, contenedores, cargas de trabajo, autoescaladores y el plano de control. Parta de una plantilla de alerta lista para usar, elija una sola métrica o escriba su propia consulta, y luego fije el umbral que abre una alerta o un incidente.

:::cards
- [Instalar el agente](/docs/monitor/kubernetes-agent): Un solo comando de Helm lleva el clúster a OneUptime.
- [Crear el monitor](#crear-un-monitor-de-kubernetes): Elegir el clúster y luego una plantilla, una métrica o una consulta.
- [Plantillas de alerta](#plantillas-de-alerta-listas-para-usar): Veintiséis alertas listas para usar, de un clúster silencioso a etcd.
- [Criterios](#criterios-de-monitoreo): Umbrales estáticos y detección de anomalías.
:::

## Cómo funciona

El agente envía las métricas del clúster a OneUptime por OTLP, cada una marcada con el nombre del clúster (`k8s.cluster.name`, el `clusterName` del chart). Los primeros datos de un nombre nuevo registran el clúster en **Kubernetes**, y a partir de ahí el clúster se puede elegir en un monitor de Kubernetes. Cada minuto, el monitor consulta esas métricas en su **Intervalo de tiempo**, las agrega y compara el resultado con sus criterios.

```mermaid title="De las métricas del clúster al incidente"
flowchart TB
    agent["Agente de Kubernetes"] -->|"Métricas OTLP"| metrics["Métricas del clúster"]
    metrics --> monitor["Monitor de Kubernetes"]
    monitor -->|"Criterios cumplidos"| incident["Alerta o incidente"]
```

## Antes de empezar

- El agente de Kubernetes de OneUptime en ejecución en el clúster. Consulte [Agente de Kubernetes (instalación con Helm)](/docs/monitor/kubernetes-agent); el clúster aparece en **Kubernetes** unos minutos después de la instalación.
- Para las plantillas del plano de control (**etcd No Leader**, **API Server Request Saturation**, **Scheduler Backlog**): la recopilación del plano de control del agente, `controlPlane.enabled`, que lee el API server desde el primer momento; etcd y el scheduler también necesitan que se indiquen sus endpoints (consulte [Activar la supervisión del plano de control](/docs/telemetry/kubernetes-agent#activar-la-supervisión-del-plano-de-control)). Los clústeres gestionados (EKS, GKE, AKS) no exponen estos endpoints, así que esos monitores nunca reciben datos allí.
- Para las plantillas de costos (**Cluster Daily Cost Over Budget**, **Namespace Daily Cost Over Budget**, **High Idle Spend**): el monitoreo de costos del agente, que está desactivado hasta que lo active con `--set cost.enabled=true` (consulte [Observabilidad de costos de Kubernetes](/docs/telemetry/kubernetes-cost)).

## Crear un monitor de Kubernetes

:::steps
### Empezar un monitor nuevo

Vaya a **Monitores** y haga clic en **Crear monitor**. En **Más tipos de monitor**, elija **Kubernetes** – o escriba `k8s` en el cuadro de búsqueda.

### Elegir el clúster

Selecciónelo en **Clúster de Kubernetes**. La lista contiene cada clúster desde el que ha informado el agente. Una vez elegido, una línea bajo el campo indica si llegan datos. **Añadir clúster de Kubernetes** abre los pasos de configuración con sus claves ya rellenadas, que esperan los primeros datos.

### Elegir qué vigilar

Un monitor nuevo empieza con **Cluster Stopped Reporting**, en **Sobre qué alertar**; **Cambiar** elige otra plantilla. **Custom Metric** y **Avanzado** están en **Más campos**:

| Dónde | Qué elige |
| --- | --- |
| **Sobre qué alertar** | Una [plantilla de alerta lista para usar](#plantillas-de-alerta-listas-para-usar). Rellena la métrica, el ámbito, el intervalo de tiempo y los criterios; aún puede cambiar el **Intervalo de tiempo**. |
| **Custom Metric** | Una métrica del [catálogo de métricas](#catálogo-de-métricas) y luego su **Ámbito del recurso**, filtros, **Agregación** (Promedio, Máximo, Mínimo, Suma o Recuento) e **Intervalo de tiempo**. |
| **Avanzado** | El **Ámbito del recurso**, los filtros y el **Intervalo de tiempo**, y sus propias consultas de métricas y fórmulas en **Seleccionar métricas**, con un gráfico en vivo del resultado. |

### Definir los criterios

Defina cuándo cambia de estado el monitor y cuándo abre una alerta o un incidente – consulte [Criterios de monitoreo](#criterios-de-monitoreo). Una plantilla ya los ha rellenado: revise los umbrales, las gravedades y las políticas de guardia.

### Guardar el monitor

Termine el formulario y guarde. El monitor aparece en **Monitores**, y su estado sigue sus criterios desde la primera evaluación.
:::

## Opciones de configuración

### Ámbito del recurso y filtros

**Ámbito del recurso** fija el nivel en el que se evalúa la métrica y decide qué filtros muestra el formulario. Todos los filtros son opcionales.

| Ámbito | Vigila | Filtros |
| --- | --- | --- |
| Clúster | Todo el clúster | — |
| Espacio de nombres | Los recursos de un espacio de nombres | **Espacio de nombres** |
| Carga de trabajo | Un deployment, statefulset, daemonset, job o cronjob | **Espacio de nombres**, **Tipo de carga de trabajo**, **Nombre de la carga de trabajo** |
| Nodo | Un nodo del clúster | **Nombre del nodo** |
| Pod | Un pod | **Espacio de nombres**, **Nombre del pod** |

Las métricas de un contenedor y de un pod llevan los nombres de las cargas de trabajo a las que pertenece el pod (el pod de un Deployment lleva el nombre del Deployment y el de su ReplicaSet), así que el ámbito Carga de trabajo vigila los contenedores y pods de esa carga de trabajo. Las métricas propias de una carga de trabajo, como los pods fallidos de un Job, llevan solo el nombre de su propia carga de trabajo: limítelas al tipo de esa carga de trabajo.

### Intervalo de tiempo

**Intervalo de tiempo** es la ventana que cubre la consulta de métricas cada vez que se evalúa el monitor, de **Past 1 Minute** a **Past 365 Days**. Las ventanas cortas (de 1 a 15 minutos) sirven para alertar; las más largas suavizan métricas ruidosas.

### Consultas de métricas y fórmulas

En la pestaña **Avanzado**, cada consulta nombra una métrica, cómo se agregan sus valores y filtros de atributos opcionales. Una **fórmula** combina consultas con aritmética – las plantillas de utilización de nodos, por ejemplo, dividen el uso entre la capacidad asignable.

## Catálogo de métricas

La pestaña **Custom Metric** ofrece estas métricas, agrupadas por tipo de recurso:

| Categoría | Métricas |
| --- | --- |
| Pod | Consumo de CPU del pod, Uso de memoria del pod, Fase del pod (código), Uso del sistema de archivos del pod, Capacidad del volumen, Espacio libre del volumen, Utilización del límite de memoria del pod, Utilización del límite de CPU del pod, E/S de red del pod (acumulada, ambas direcciones) |
| Nodo | Consumo de CPU del nodo, CPU asignable del nodo, Uso de memoria del nodo, Working set de memoria del nodo, Uso del sistema de archivos del nodo, Memoria asignable del nodo, Condición Ready del nodo, Condición MemoryPressure del nodo, Condición DiskPressure del nodo, Condición PIDPressure del nodo, Sistema de archivos disponible del nodo, Capacidad del sistema de archivos del nodo |
| Contenedor | Reinicios del contenedor, Reinicios del contenedor (aumento), Límite de CPU del contenedor, Solicitud de CPU del contenedor, Límite de memoria del contenedor, Solicitud de memoria del contenedor, Contenedor listo, Sistema de archivos disponible del contenedor, Capacidad del sistema de archivos del contenedor |
| Carga de trabajo | Réplicas disponibles del Deployment, Réplicas deseadas del Deployment, Nodos deseados del DaemonSet, Nodos mal programados del DaemonSet, Nodos listos del DaemonSet, Réplicas deseadas del StatefulSet, Réplicas listas del StatefulSet, Pods fallidos del Job, Pods fallidos del Job (aumento), Pods correctos del Job |
| HPA | Réplicas actuales del HPA, Réplicas deseadas del HPA, Réplicas máximas del HPA, Réplicas mínimas del HPA |
| Plano de control | etcd tiene líder, Solicitudes en curso del servidor de API, Pods pendientes del programador |
| Costo | Costo del clúster, Costo en inactividad, Costo de la carga de trabajo, Eficiencia de costos de la carga de trabajo |

> [!NOTE]
> **Consumo de CPU del pod** y **Consumo de CPU del nodo** están en núcleos, no en porcentaje: `0.18` es 0,18 de un núcleo. **Fase del pod (código)** es un código (1 Pending, 2 Running, 3 Succeeded, 4 Failed, 5 Unknown): agréguelo con Máximo o Mínimo, nunca con Suma. Las métricas del plano de control solo llegan cuando la recopilación del plano de control del agente está activada. **Condición Ready del nodo** vale 1 con Ready, 0 con NotReady y -1 con Unknown, que es lo que informa un nodo caído: alerte por debajo de 1. **Reinicios del contenedor** es el contador acumulado de reinicios del contenedor; **Reinicios del contenedor (aumento)** es lo que el agente envía con cada muestra: los reinicios desde su muestra anterior del contenedor, así que su suma en una ventana son los reinicios que hubo en ella. Lleva lo que lleva **Reinicios del contenedor**, incluidos los nombres de las cargas de trabajo del pod del contenedor, pero no el ID del contenedor, que cambia con cada reinicio. **Pods fallidos del Job** es el contador acumulado de pods fallidos de un Job; **Pods fallidos del Job (aumento)** es lo que el agente envía con cada muestra: los pods del Job que fallaron desde su muestra anterior del Job, así que su suma en una ventana son los fallos que hubo en ella. Lleva lo que lleva **Pods fallidos del Job**: el nombre y el espacio de nombres del Job.

## Criterios de monitoreo

### Qué se evalúa

Estos monitores siempre evalúan el **Valor de la métrica**: el valor de la consulta de métricas o de la fórmula configurada. El formulario de criterios no tiene selector de tipo de filtro; muestra **Métrica**, **Agregación**, **Condición** y **Umbral**.

### Tipos de agregación

| Agregación | Descripción |
| --- | --- |
| Promedio | Valor medio en la ventana de tiempo |
| Suma | Suma de todos los valores |
| Valor máximo | Valor más alto de la ventana de tiempo |
| Valor mínimo | Valor más bajo de la ventana de tiempo |
| Todos los valores | Todos los valores deben cumplir el criterio y cubrir toda la ventana de tiempo |
| Cualquier valor | Al menos un valor debe cumplirlo |

### Condiciones

Los umbrales estáticos se comparan con el **Umbral** que introduce: **Mayor que**, **Menor que**, **Mayor o igual que**, **Menor o igual que**, **Igual a** y **Distinto de**. **Sin datos** se cumple cuando la consulta no devolvió nada en la ventana, y **Con datos** cuando devolvió algo.

La detección de anomalías frente a una referencia no necesita umbral. Elija una de estas condiciones, y el formulario muestra **Sensibilidad** y **Ventana de referencia** en su lugar:

| Condición | Coincide cuando el valor |
| --- | --- |
| **Anómalamente alto** | Sube por encima del rango esperado |
| **Anómalamente bajo** | Baja por debajo del rango esperado |
| **Anómalo** | Sale del rango esperado en cualquier dirección |

Cada muestra se compara con una referencia de la misma hora de la semana construida a partir de la **Ventana de referencia** (14 días de forma predeterminada; 28, 60 o 90 días). **Sensibilidad** fija la anchura del rango esperado: **Bajo (4σ — solo desviaciones flagrantes)**, **Medio (3σ — recomendado)**, el predeterminado, o **Alto (2σ — con más ruido, servicios muy estables)**. Las condiciones de anomalía permanecen en un estado «Learning» y no producen alertas hasta que esa hora de la semana tiene dos semanas de historial. Este monitor filtra sus consultas por atributos, así que cada consulta, y cada serie de una consulta agrupada, se compara con su propio historial, tan atrás como se conserven tus métricas. Si es menos de dos semanas, una suma, un recuento o una consulta sobre un histograma permanece en ese estado para siempre, y todo lo demás se compara con todas las series de la métrica. Un percentil de un histograma siempre permanece en ese estado.

**Si no hay datos**, en **Más campos**, decide qué ocurre cuando la consulta no devuelve nada en la ventana: **Ignore** (el predeterminado) no coincide, **Disparador** trata el silencio como el problema y **Treat As Zero** compara un cero. El tiempo en que el propio OneUptime no estaba recibiendo nunca cuenta como falta de datos: una comprobación cuya ventana lo contiene espera en su lugar, como explica [Cuando OneUptime no recibe datos](/docs/monitor/when-oneuptime-is-not-receiving).

## Plantillas de alerta listas para usar

La lista de **Sobre qué alertar** enumera estas plantillas, agrupadas por categoría. Cada una rellena dos criterios: uno que marca el monitor como sin conexión y abre un incidente y una alerta mientras se cumple la condición, y otro que lo vuelve a poner en línea cuando deja de cumplirse.

| Plantilla | Categoría | Se dispara cuando | Gravedad |
| --- | --- | --- | --- |
| Cluster Stopped Reporting | Disponibilidad | No llegan datos del agente del clúster durante 10 minutos | Crítico |
| CrashLoopBackOff Detection | Carga de trabajo | Un contenedor se reinició más de una vez en 15 minutos y estuvo listo menos de la mitad de ese tiempo | Crítico |
| Pod Stuck in Pending | Programación | Algún pod está en la fase Pending en cada muestra de una ventana de 15 minutos | Advertencia |
| Node Not Ready | Nodo | Un nodo informa NotReady o deja de informar su estado (Unknown) | Crítico |
| Node Under Pressure | Nodo | Un nodo informa MemoryPressure, DiskPressure o PIDPressure durante 10 minutos | Advertencia |
| High Node CPU Utilization | Nodo | El uso medio de CPU de un nodo supera el 90 % de su CPU asignable | Advertencia |
| High Node Memory Utilization | Nodo | El working set medio de memoria de un nodo supera el 85 % de su memoria asignable | Advertencia |
| Deployment Replica Mismatch | Carga de trabajo | Un deployment tiene menos réplicas disponibles de las deseadas durante 15 minutos | Advertencia |
| StatefulSet Replica Mismatch | Carga de trabajo | Un StatefulSet tiene menos réplicas listas de las deseadas durante 15 minutos | Advertencia |
| Job Failures | Carga de trabajo | Un pod de un job falló en 15 minutos | Advertencia |
| etcd No Leader | Plano de control | etcd no tiene un líder elegido | Crítico |
| API Server Request Saturation | Plano de control | El servidor de API mantiene 200 o más solicitudes en curso durante toda la ventana | Crítico |
| Scheduler Backlog | Programación | La cola de pods pendientes del scheduler no está vacía durante 5 minutos | Advertencia |
| High Node Disk Usage | Almacenamiento | El sistema de archivos de un nodo está lleno en más del 85 % | Advertencia |
| Node Image Disk Almost Full | Almacenamiento | El disco donde un nodo guarda sus imágenes de contenedor está lleno en más del 85 % | Advertencia |
| PVC Almost Full | Almacenamiento | Una reclamación de volumen persistente está llena en más del 90 % | Advertencia |
| DaemonSet Pods Not Ready | Carga de trabajo | Un DaemonSet tiene nodos sin un pod suyo listo durante 15 minutos | Advertencia |
| DaemonSet Misscheduled Nodes | Carga de trabajo | Un DaemonSet ejecuta pods en nodos que ya no coinciden con su selector de nodos, su afinidad o sus tolerancias | Advertencia |
| High Node CPU Request Commitment | Nodo | La suma de las solicitudes de CPU de los contenedores de un nodo supera el 90 % de su CPU asignable | Advertencia |
| High Node Memory Request Commitment | Nodo | La suma de las solicitudes de memoria de los contenedores de un nodo supera el 90 % de su memoria asignable | Advertencia |
| HPA Saturated at Max Replicas | Carga de trabajo | Un HPA escalado por encima de su `minReplicas` funciona al 90 % o más de su `maxReplicas` | Crítico |
| Pod Memory Saturating Container Limit | Carga de trabajo | Un pod usa más del 90 % del límite de memoria de sus contenedores | Crítico |
| Pod CPU Saturating Container Limit | Carga de trabajo | Un pod usa más del 90 % del límite de CPU de sus contenedores | Advertencia |
| Cluster Daily Cost Over Budget | Costo | El costo del clúster durante el último día supera 100, un presupuesto que debe ajustar al suyo | Advertencia |
| Namespace Daily Cost Over Budget | Costo | El costo de un espacio de nombres durante el último día supera 20, un presupuesto que debe ajustar al suyo | Advertencia |
| High Idle Spend | Costo | Más del 40 % del costo del clúster durante el último día se pagó por capacidad ociosa | Advertencia |

Las plantillas sobre métricas por objeto evalúan cada nodo, pod, deployment, job, DaemonSet o HPA por separado, de modo que un clúster con varios pods en mal estado recibe un incidente por pod en lugar de uno para todo el clúster.

Las plantillas de costos leen las métricas que OneUptime escribe a partir de las filas de costos por hora del agente, un punto por hora, así que suman el último día; sus presupuestos están en la moneda del clúster, USD por defecto.

**High Node CPU Request Commitment** y **High Node Memory Request Commitment** solo cuentan las solicitudes (requests) de los pods que no han terminado, como hace el planificador. El clúster sigue informando las solicitudes de un pod en Succeeded o Failed, como el de un Job terminado, hasta que se elimina el pod: esas no se cuentan.

**Node Image Disk Almost Full** lee el disco en el que, según el kubelet, cada contenedor en ejecución escribe sus propios archivos, porque el agente no informa por sí mismo del disco de imágenes de un nodo. En las distribuciones habituales es el disco de imágenes, pero no en todos los nodos: donde un nodo guarda sus imágenes en su sistema de archivos raíz, como la mayoría, es el sistema de archivos raíz, así que la plantilla se dispara junto con **High Node Disk Usage**; con el sistema de archivos de imágenes dividido del kubelet (`KubeletSeparateDiskGC`) es el disco en el que escriben los contenedores y no el de las imágenes; y un nodo sin contenedores en ejecución no informa de nada. Las recomendaciones de un clúster la ofrecen cuando algún nodo guarda sus imágenes en un disco propio, lo que la lista de nodos muestra entonces en la columna **Disco de imágenes**; la lista de **Sobre qué alertar** la incluye para cualquier clúster. De forma predeterminada, el kubelet elimina las imágenes sin usar cuando un disco que guarda las imágenes está lleno al 85 % y desaloja pods cuando queda libre menos del 15 %, así que esta plantilla y **High Node Disk Usage** se disparan al 85 % y vuelven a poner el monitor en línea al 80 %, el nivel al que la limpieza de imágenes deja el disco. En un nodo cuyas imágenes tienen un disco propio, el kubelet desaloja pods por su sistema de archivos raíz desde el 90 %, así que allí **High Node Disk Usage** se dispara antes de que empiece el desalojo.

**Cluster Stopped Reporting** se dispara cuando no llega nada del agente del clúster durante diez minutos: el agente se desinstaló o se cae una y otra vez, se revocó su clave de API, perdió su conexión con OneUptime, o el servidor de API del clúster dejó de responderle. Se resuelve cuando vuelven a llegar datos. Cuando los datos dejan de llegar, las demás plantillas no tienen nada que comparar y mantienen su último estado, así que esta es la que le avisa.

> [!NOTE]
> **CrashLoopBackOff Detection** suma `k8s.container.restarts.increase`, que el agente envía con cada muestra: los reinicios desde su muestra anterior del contenedor. Así cuenta cada reinicio por muy separadas que estén las muestras, se resuelve sola cuando paran los reinicios, y un pod que se vuelve a crear empieza una cuenta nueva en lugar de leerse como reinicios. Un agente antiguo no envía `k8s.container.restarts.increase`: [actualícelo](/docs/monitor/kubernetes-agent#actualización) primero. Un monitor creado con la plantilla antes de eso lee cuánto creció `k8s.container.restarts` dentro de cada minuto, lo que pasa por alto aproximadamente la mitad de los reinicios de un crash loop: elimínelo y vuelva a crear la plantilla.

> [!NOTE]
> **Job Failures** suma `k8s.job.failed_pods.increase`, que el agente envía con cada muestra: los pods del Job que fallaron desde su muestra anterior del Job. Así cuenta cada fallo por muy separadas que estén las muestras, se resuelve sola cuando paran los fallos, y un Job que se vuelve a crear con el mismo nombre empieza una cuenta nueva en lugar de leerse como fallos. Los fallos anteriores a la primera muestra del agente de un Job son el punto de partida de su cuenta, así que un Job que falla en su primer medio minuto y nunca reintenta puede pasar desapercibido. Un agente antiguo no envía `k8s.job.failed_pods.increase`: [actualícelo](/docs/monitor/kubernetes-agent#actualización) primero. Un monitor creado con la plantilla antes de eso lee cuánto creció `k8s.job.failed_pods` dentro de cada minuto, lo que pasa por alto aproximadamente la mitad de los fallos: elimínelo y vuelva a crear la plantilla.

### Detectar causas, no solo síntomas

Las plantillas a nivel de nodo (High Node CPU Utilization, High Node Memory Utilization, Node Not Ready, Pod Stuck in Pending) se disparan al *final* de una cadena de agotamiento de recursos, cuando el clúster ya está degradado. Tres plantillas se disparan al *principio*, que es donde suele estar la solución:

- **Pod Memory Saturating Container Limit** y **Pod CPU Saturating Container Limit** detectan una carga de trabajo pegada a sus propios límites. Superar un límite de memoria provoca un OOMKill inmediato; superar un límite de CPU hace que el kernel limite el pod, que se vuelve más lento sin llegar a dar error. Ambas son la causa habitual detrás de CrashLoopBackOff y de latencias inexplicables.
- **HPA Saturated at Max Replicas** detecta un autoescalador sin margen. Una carga de trabajo con límites por pod demasiado bajos se limita o se mata, lo que infla precisamente la métrica con la que escala el HPA, así que el autoescalador sigue añadiendo réplicas igual de escasas de recursos hasta llegar a su techo. Subir los límites es la solución; subir `maxReplicas` lo empeora.

Actívelas juntas en cualquier espacio de nombres que ejecute una carga de trabajo con autoescalado: la combinación distingue «de verdad necesita más capacidad» de «tiene pocos recursos por pod».

> [!NOTE]
> Las dos plantillas de límite de pod dividen el uso del pod entre la **suma** de los límites de sus contenedores, así que los pods con sidecars se miden correctamente. La cifra de memoria de pod del kubelet incluye caché de páginas recuperable, de modo que una carga de trabajo que usa muchos archivos puede quedarse alta en la plantilla de memoria sin llegar nunca a un OOMKill: léala como «se acerca al límite», no como «está a punto de morir».

## Solución de problemas

:::details El clúster no aparece en la lista Clúster de Kubernetes
Los clústeres se registran solos a partir de los datos del agente, con el `clusterName` con el que se instaló el agente. Compruebe que los pods del agente están en ejecución y que el clúster aparece en **Productos → Infraestructura → Kubernetes → Todos los clústeres**. [Agente de Kubernetes (instalación con Helm)](/docs/monitor/kubernetes-agent) cubre la instalación y qué comprobar cuando no llegan datos.
:::

:::details Una plantilla del plano de control nunca se dispara
**etcd No Leader**, **API Server Request Saturation** y **Scheduler Backlog** leen métricas que solo recopila la recopilación del plano de control del agente. Active `controlPlane.enabled` en los valores de Helm del agente; está desactivada de forma predeterminada. Eso lee el API server. etcd y el scheduler se ejecutan en los nodos del plano de control, así que **etcd No Leader** y **Scheduler Backlog** también necesitan `controlPlane.etcd.endpoints` y `controlPlane.scheduler.endpoints` establecidos en direcciones a las que pueda llegar el pod del agente (consulte [Activar la supervisión del plano de control](/docs/telemetry/kubernetes-agent#activar-la-supervisión-del-plano-de-control)). Los clústeres gestionados (EKS, GKE, AKS) no exponen estos endpoints, así que en ellos estos monitores nunca reciben datos.
:::

:::details Un umbral de CPU nunca se dispara
**Consumo de CPU del pod** y **Consumo de CPU del nodo** están en núcleos, no en porcentaje, así que un umbral de `80` significa 80 núcleos. Fije el umbral en núcleos, o parta de **High Node CPU Utilization** o de **Pod CPU Saturating Container Limit**, que comparan un porcentaje.
:::

:::details CrashLoopBackOff Detection no se disparó con un reinicio
La plantilla se dispara cuando un contenedor se reinicia más de una vez en 15 minutos mientras estuvo listo menos de la mitad de ese tiempo, así que un reinicio aislado (o un contenedor que se reinició y volvió enseguida) no avisa. Lee `k8s.container.restarts.increase`, que un agente antiguo no envía: [actualice el agente](/docs/monitor/kubernetes-agent#actualización). Un monitor creado con la plantilla antes de eso lee cuánto creció `k8s.container.restarts` entre dos muestras del mismo minuto, y pasa por alto los reinicios entre las muestras de dos minutos: elimínelo y vuelva a crear la plantilla. Si `filters.metrics.include` enumera las métricas que envía el agente, añada `k8s.container.restarts.increase`. Un monitor limitado a una carga de trabajo necesita además los nombres de las cargas de trabajo en `k8s.container.restarts.increase`, que un agente antiguo envía sin ellos: [actualice el agente](/docs/monitor/kubernetes-agent#actualización).
:::

:::details Job Failures no se disparó con un Job fallido
La plantilla se dispara cuando un pod de un Job falla en 15 minutos, y se resuelve quince minutos después del último fallo. Lee `k8s.job.failed_pods.increase`, que un agente antiguo no envía: [actualice el agente](/docs/monitor/kubernetes-agent#actualización). Un monitor creado con la plantilla antes de eso lee cuánto creció `k8s.job.failed_pods` entre dos muestras del mismo minuto, y pasa por alto los fallos entre las muestras de dos minutos: elimínelo y vuelva a crear la plantilla. Los fallos anteriores a la primera muestra del agente de un Job son el punto de partida de su cuenta, así que un Job cuyo único pod falla en su primer medio minuto pasa desapercibido. Si `filters.metrics.include` enumera las métricas que envía el agente, añada `k8s.job.failed_pods.increase`. Un monitor limitado a una carga de trabajo debe nombrar el propio Job: los pods fallidos de un Job llevan su nombre y su espacio de nombres, no el CronJob que lo creó.
:::

## Próximos pasos

:::cards
- [Agente de Kubernetes (instalación con Helm)](/docs/monitor/kubernetes-agent): Instalar, actualizar y ajustar el agente con Helm.
- [Agente de Kubernetes](/docs/telemetry/kubernetes-agent): Filtros de espacios de nombres, métricas del plano de control, filtros de gravedad de registros y el agente de IA.
- [Monitor de métricas](/docs/monitor/metrics-monitor): Alertar sobre cualquier métrica, incluidas las métricas personalizadas y eBPF del agente.
- [Plantillas de incidentes y alertas](/docs/monitor/incident-alert-templating): Incluir el pod o el nodo afectado en los títulos de los incidentes.
:::
