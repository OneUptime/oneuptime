# Monitor de Docker Swarm

Un monitor de Docker Swarm vigila los contenedores que hay detrás de las tareas de servicio de un clúster Swarm y le avisa cuando una tarea se reinicia, se calienta o se queda sin memoria. Lee las métricas de contenedores que envía el agente de Docker Swarm de OneUptime, así que nada se sondea desde fuera: instale el agente y luego cree el monitor a partir de una plantilla o de su propia consulta.

A partir de la versión 0.161.3 de sus archivos, el agente también envía cada minuto el estado del propio swarm, de modo que un monitor puede vigilar los propios nodos y servicios: un nodo que no está listo, o un servicio que ejecuta menos réplicas de las que quiere.

:::cards
- [Crear el monitor](#crear-un-monitor-de-docker-swarm): Seis pasos en el panel.
- [Plantillas](#plantillas-de-alerta-listas-para-usar): Siete alertas listas para usar, un incidente por nodo, servicio o tarea.
- [Métricas](#métricas-recopiladas): Las métricas de contenedores sobre las que puede alertar.
- [Filtros](#ajustes-del-monitor): Restringir un monitor a un servicio, una tarea o una imagen.
:::

## Cómo funciona

El agente de Docker Swarm de OneUptime se ejecuta en un nodo manager. Su colector lee las estadísticas de los contenedores del demonio de Docker de ese nodo cada 30 segundos, marca cada lote con el nombre del clúster, `docker.swarm.cluster.name`, y las métricas de cada tarea con su servicio y su nodo. Un pequeño lector de inventario a su lado lee los nodos, servicios y tareas del clúster desde la API de Swarm cada 5 minutos. Los primeros datos registran el clúster en OneUptime.

Cada minuto, el lector de inventario también lee del manager si cada nodo está listo y cuántas réplicas quiere y ejecuta cada servicio, y las envía como métricas. Así es como **Node Not Ready** y **Service Replicas Mismatch** se enteran de un nodo o un servicio con problemas en uno o dos minutos, no en cinco.

El colector solo ve los contenedores del nodo en el que se ejecuta. Para tener métricas de cada nodo, ejecute el colector en cada nodo con el mismo `DOCKER_SWARM_CLUSTER_NAME`.

Un monitor de Docker Swarm está vinculado a un clúster. Cada minuto ejecuta su consulta sobre las métricas de los contenedores de ese clúster y compara el resultado con sus criterios.

```mermaid title="De un clúster Swarm al incidente"
flowchart TB
    subgraph cluster["Su clúster Swarm"]
        direction LR
        manager["Agente en<br/>un manager"]
        others["Colectores en<br/>otros nodos"]
    end
    manager -->|"métricas e<br/>inventario"| oneuptime["OneUptime"]
    others -->|"métricas"| oneuptime
    oneuptime -->|"primeros datos"| registered["Clúster registrado"]
    oneuptime --> monitor["Monitor de<br/>Docker Swarm"]
    monitor -->|"cada minuto"| criteria{"¿Se cumplen<br/>los criterios?"}
    criteria -->|"sí"| incident["Incidente o alerta"]
    criteria -->|"no"| online["Monitor en línea"]
```

## Antes de empezar

- **Instale el agente de Docker Swarm** en un nodo manager. La [guía del agente de Docker Swarm](/docs/telemetry/docker-swarm) explica cómo instalarlo y actualizarlo, y cómo ejecutar el colector en los demás nodos.
- **Compruebe que el clúster está registrado.** Aparece en **Productos → Infraestructura → Docker Swarm → Todos los clústeres**, con el nombre del `DOCKER_SWARM_CLUSTER_NAME` del agente, en cuanto llegan sus primeros datos.

## Crear un monitor de Docker Swarm

:::steps
### Empezar un monitor nuevo

Vaya a **Monitores** y haga clic en **Crear monitor**.

### Elegir Docker Swarm

En **Tipo de monitor**, haga clic en **Más tipos de monitor** y elija **Docker Swarm** en **Infraestructura**, o escriba `swarm` en el cuadro de búsqueda. Introduzca un **Nombre** – se usa en los títulos de los incidentes y las alertas – y haga clic en **Siguiente**.

### Elegir el clúster

En **Configuración del monitor de Docker Swarm**, elija el clúster en **Clúster de Docker Swarm**. Cada clúster que ha enviado datos está en la lista. Una vez elegido, una línea bajo el campo indica si llegan datos. **Añadir clúster de Docker Swarm** abre los pasos de configuración con sus claves ya rellenadas, que esperan los primeros datos.

### Elegir qué vigilar

Un monitor nuevo empieza con **Cluster Stopped Reporting**, en **Sobre qué alertar**. Para vigilar otra cosa:

- **Cambiar** – elija otra [plantilla](#plantillas-de-alerta-listas-para-usar). Fija la métrica, la agregación, el intervalo de tiempo y los umbrales, y sustituye los criterios de abajo por los suyos. Aún puede cambiar el **Intervalo de tiempo**.
- **Custom Metric** (en **Más campos**) – elija una métrica en **Métrica de Docker Swarm** y luego fije la **Agregación** y el **Intervalo de tiempo**. Los [filtros](#ajustes-del-monitor) la restringen a algunas tareas.
- **Avanzado** (en **Más campos**) – cree usted mismo consultas y fórmulas en **Seleccionar métricas**. Use **Agrupar por** `resource.container.name` para juzgar cada tarea por separado.

### Revisar los criterios

Abra cada criterio en **Criterios** y revise su **Métrica**, **Agregación**, **Condición** y **Umbral**. Una plantilla los rellena. Con **Custom Metric** o **Avanzado**, el monitor empieza con los [criterios predeterminados](#criterios-predeterminados), que solo detectan que la métrica no envía datos, así que fije su propio umbral.

### Crear el monitor

Haga clic en **Crear monitor**. OneUptime abre la página del monitor y lo evalúa cada minuto. Los incidentes y alertas que genera también aparecen en las páginas **Incidentes** y **Alertas** del clúster.
:::

> [!TIP]
> Para configurar varias plantillas a la vez, abra el clúster desde **Productos → Infraestructura → Docker Swarm** y vaya a **Recomendaciones**. Elija las plantillas que quiera, elija a quién se avisa, y OneUptime crea un monitor por plantilla.

## Ajustes del monitor

| Campo | Pestaña | Qué hace |
| --- | --- | --- |
| **Clúster de Docker Swarm** | Todas | Obligatorio. Limita cada consulta a `resource.docker.swarm.cluster.name`. Las métricas de una tarea llevan `container.runtime=docker` igual que las de un host de Docker, y el agente nunca pone `host.name`, así que el monitor no filtra por ninguno de los dos. |
| **Nombre del servicio** | Custom Metric, Avanzado | Opcional. Coincidencia exacta con `resource.docker.swarm.service.name`, el servicio tal como lo nombra `docker service ls`, por ejemplo `web` (`<stack>_web` en un stack). |
| **Nombre del nodo** | Custom Metric, Avanzado | Opcional. Coincidencia exacta con `resource.docker.swarm.node.name`, el nombre de host del nodo tal como lo muestra `docker node ls`, por ejemplo `swarm-node-1`. El agente de ese nodo lo pone a partir de `DOCKER_SWARM_NODE_NAME`. |
| **Nombre del contenedor** | Custom Metric, Avanzado | Opcional. Coincidencia exacta con `resource.container.name`. El contenedor de una tarea se llama `<service>.<slot>.<taskid>`, por ejemplo `web.1.abc123`. |
| **Imagen del contenedor** | Custom Metric, Avanzado | Opcional. Coincide con `resource.container.image.name` con o sin el digest que Swarm fija a la imagen: `nginx:latest` también coincide con `nginx:latest@sha256:…`, un digest que escriba se omite, y un nombre sin etiqueta significa `:latest`. |
| **Métrica de Docker Swarm** | Custom Metric | Una métrica del [catálogo](#métricas-recopiladas). |
| **Agregación** | Custom Metric | Cómo se combinan las muestras: **Promedio**, **Máximo**, **Mínimo**, **Suma** o **Recuento**. Empieza en la agregación habitual de la métrica. |
| **Intervalo de tiempo** | Todas | La ventana móvil que lee la consulta, de **Past 1 Minute** a **Past 365 Days**. Un monitor nuevo empieza en **Past 1 Minute**; las plantillas fijan la suya. |
| **Seleccionar métricas** | Avanzado | El generador de consultas: **Métrica**, **Agregar por**, **Filtrar por atributos**, **Agrupar por**, además de **Añadir métrica** y **Añadir fórmula** para combinar consultas. |

> [!NOTE]
> **Nombre del servicio** y **Nombre del nodo** necesitan los archivos del agente a partir de la versión 0.161.2: los anteriores no envían ni el servicio ni el nodo. [Actualice el agente](/docs/telemetry/docker-swarm#actualizar-el-agente) en cada nodo en el que se ejecute.

## Plantillas de alerta listas para usar

La lista **Sobre qué alertar** ofrece siete plantillas. Cada una construye un monitor completo: una consulta, un criterio que se dispara y otro que recupera. **Node Not Ready** agrupa su consulta por nodo, `resource.docker.swarm.node.name`, **Service Replicas Mismatch** por servicio, `resource.docker.swarm.service.name`, y las plantillas de tarea por `resource.container.name`, así que cada nodo, servicio o tarea se juzga por separado y recibe su propio incidente y su propia alerta, cuya causa raíz lista los afectados y sus valores. Los umbrales son puntos de partida que puede editar.

Las plantillas de tarea, además, solo leen las tareas de Swarm: un contenedor iniciado de otra forma en un nodo, entre ellos el del propio agente, queda fuera. Una consulta de **Custom Metric** o **Avanzado** lee cada contenedor que informa el agente; el filtro **Nombre del servicio** la limita a las tareas de un servicio.

Salvo que la tabla diga lo contrario, un criterio solo se dispara cuando la condición se cumple en cada minuto de su ventana, y se recupera un 10 % más allá del umbral para que un valor que oscila en el límite no cambie de estado una y otra vez.

| Plantilla | Gravedad | Vigila | Se dispara cuando | Se recupera cuando |
| --- | --- | --- | --- | --- |
| Cluster Stopped Reporting | Crítico | `container.memory.percent`, Count sobre todos los contenedores del clúster, últimos 10 minutos | Sin datos durante toda la ventana | Vuelven a llegar datos |
| Node Not Ready | Crítico | `docker.swarm.node.ready`, Min por `resource.docker.swarm.node.name`, últimos 5 minutos | Por debajo de 1 | En 1 |
| Service Replicas Mismatch | Advertencia | `docker.swarm.service.replicas.desired` − `docker.swarm.service.replicas.running` (ambas con Avg) por `resource.docker.swarm.service.name`, últimos 15 minutos | Por encima de 0 | En 0 o menos |
| Task Down (Low Uptime) | Crítico | `container.uptime`, Min por tarea, último 1 minuto | Cualquier valor está por debajo de 60 segundos | Cada valor está en 66 segundos o más |
| High Task CPU Usage | Advertencia | `container.cpu.utilization`, Avg por tarea, últimos 5 minutos | Por encima de 80 (% de un núcleo) | En 72 o menos |
| High Task Memory Usage | Advertencia | `container.memory.percent`, Avg por tarea, últimos 5 minutos | Por encima del 85 % | En el 76,5 % o menos |
| High Task Process Count | Advertencia | `container.pids.count`, Max por tarea, últimos 5 minutos | Por encima de 2000 | En 1800 o menos |

**Gravedad** es la etiqueta que muestra el selector. El incidente y la alerta que crea una plantilla empiezan con la gravedad de incidente y de alerta más alta de su proyecto; cámbielas en los criterios.

> [!NOTE]
> **Cluster Stopped Reporting** se dispara cuando no llega nada del clúster durante diez minutos: los nodos que ejecutan el agente están caídos, o el agente se detuvo, perdió su conexión con OneUptime o le revocaron el token. Se resuelve cuando vuelven a llegar datos. Cuando los datos dejan de llegar, las demás plantillas no tienen nada que comparar y mantienen su último estado, así que esta es la que le avisa. Un nodo sin tareas sigue enviando datos, porque el agente se ejecuta como contenedor e informa de los suyos.

> [!NOTE]
> **Task Down (Low Uptime)** se dispara con una sola muestra joven porque un reinicio es un evento, no un nivel. Swarm da a una tarea de sustitución un contenedor nuevo, y por tanto una serie nueva, por eso la plantilla busca un tiempo de actividad inferior a un minuto en lugar de un 0. Un despliegue o un escalado también la disparan, y se resuelve en cuanto las tareas nuevas superan un minuto de actividad. Una tarea que muere y no se sustituye no envía nada, así que no se detecta.

> [!NOTE]
> **Node Not Ready** y **Service Replicas Mismatch** leen las series que el lector de inventario del agente envía desde un manager, a partir de la versión 0.161.3 de sus archivos. Un agente más antiguo no envía ninguna, así que ambas plantillas no tienen nada que leer y nunca se disparan: [actualice el agente](/docs/telemetry/docker-swarm#actualizar-el-agente); una señal junto a su versión en la vista general del clúster indica cuándo está desactualizado. Service Replicas Mismatch espera quince minutos para que una actualización gradual, que reemplaza las tareas de un servicio de pocas en pocas, no avise a nadie. Un servicio de tipo job ejecuta sus tareas hasta el final, no tiene réplicas que puedan faltar y queda fuera.

## Métricas recopiladas

El colector del agente usa el receptor `docker_stats` de OpenTelemetry, así que las métricas son las métricas de contenedor habituales, una serie por contenedor de tarea. No hay métricas `docker_swarm_*`: los nodos, servicios y tareas se registran como inventario, en las páginas **Servicios**, **Tareas**, **Nodos** y relacionadas del clúster.

Junto a ellas, a partir de la versión 0.161.3 de sus archivos, el lector de inventario del agente envía cada minuto el estado del propio swarm: las tres métricas de [Swarm](#swarm).

### CPU

| Métrica | Unidad | Descripción |
| --- | --- | --- |
| `container.cpu.utilization` | % | CPU que usó el contenedor de una tarea en cada intervalo de 30 segundos, donde el 100 % es un núcleo de CPU completo. |

### Memoria

| Métrica | Unidad | Descripción |
| --- | --- | --- |
| `container.memory.usage.total` | bytes | Memoria usada por el contenedor de una tarea. |
| `container.memory.percent` | % | Memoria usada como porcentaje del límite del contenedor, o de la memoria total del nodo cuando el servicio no fija límite. |

### Red

| Métrica | Unidad | Descripción |
| --- | --- | --- |
| `container.network.io.usage.rx_bytes` | bytes | Bytes recibidos por el contenedor de una tarea. Un contador de toda la vida útil. |
| `container.network.io.usage.tx_bytes` | bytes | Bytes enviados por el contenedor de una tarea. Un contador de toda la vida útil. |

### Contenedor

| Métrica | Unidad | Descripción |
| --- | --- | --- |
| `container.pids.count` | count | Tareas dentro del contenedor de una tarea: el controlador pids de cgroup cuenta hilos además de procesos. Un aumento repentino puede indicar una fork bomb o una fuga de hilos. |
| `container.uptime` | seconds | Cuánto tiempo lleva en ejecución el contenedor de una tarea. Una tarea reprogramada o reiniciada empieza un contenedor nuevo en 0. |

Cada serie lleva la identidad del contenedor como atributos de recurso: `resource.container.name` (`<service>.<slot>.<taskid>`), `resource.container.image.name`, `resource.docker.swarm.service.name`, `resource.docker.swarm.node.id`, `resource.docker.swarm.node.name` (cuando el agente conoce el nombre del nodo) y `resource.docker.swarm.cluster.name`.

### Swarm

| Métrica | Unidad | Descripción |
| --- | --- | --- |
| `docker.swarm.node.ready` | — | Si un nodo está listo, tal como lo ven los managers: 1 mientras lo está, 0 mientras está caído, desconectado o desconocido. Una serie por nodo. |
| `docker.swarm.service.replicas.desired` | count | Las tareas que un servicio replicado o global quiere en ejecución: sus réplicas, o en un servicio global los nodos en los que debe ejecutarse. Una serie por servicio. |
| `docker.swarm.service.replicas.running` | count | Las tareas del servicio que están en ejecución. Por debajo del número deseado, al servicio le faltan réplicas. |

La serie de un nodo lleva `resource.docker.swarm.node.name`, `resource.docker.swarm.node.id` y `resource.docker.swarm.node.role`; la de un servicio lleva `resource.docker.swarm.service.name`, `resource.docker.swarm.service.mode` y, en un stack, `resource.docker.swarm.stack.namespace`. Ambas llevan `resource.docker.swarm.cluster.name`.

## Criterios de monitoreo

Un criterio compara una de las consultas o fórmulas del monitor con un umbral. Los criterios de un monitor de Docker Swarm no tienen **Tipo de filtro**: cada regla comprueba el valor de la métrica, con estos campos.

| Campo | Qué hace |
| --- | --- |
| **Métrica** | La consulta o fórmula que se comprueba, por su nombre de variable. |
| **Agregación** | Cómo los valores de la ventana se convierten en una sola respuesta: **Promedio**, **Suma**, **Valor máximo**, **Valor mínimo**, **Todos los valores** (cada valor debe coincidir, en toda la ventana) o **Cualquier valor** (basta con uno). |
| **Condición** | **Mayor que**, **Menor que**, **Mayor o igual que**, **Menor o igual que**, **Igual a** o **Distinto de**, o una condición de anomalía: **Anómalamente alto**, **Anómalamente bajo** o **Anómalo**. **Sin datos** se cumple cuando la consulta no devolvió nada en la ventana, y **Con datos** cuando devolvió algo. **Previsto por encima de** y **Previsto por debajo de** coinciden cuando la tendencia de la métrica en la ventana habrá cruzado el umbral al final de **Plazo**. |
| **Umbral** | El valor con el que comparar. Junto a él hay una lista de unidades cuando la métrica tiene unidad. No se muestra para las condiciones de anomalía. |
| **Sensibilidad** | Solo condiciones de anomalía. **Bajo** (4σ), **Medio** (3σ, el predeterminado) o **Alto** (2σ). |
| **Ventana de referencia** | Solo condiciones de anomalía. 14 días (el predeterminado), 28, 60 o 90 días de historial. |
| **Si no hay datos** | En **Más campos**. Qué ocurre cuando la ventana no tiene muestras: **Ignore** (el predeterminado), **Treat As Zero** o **Disparador**. |

Las condiciones de anomalía comparan cada valor con la misma hora de la semana en la referencia. Permanecen en un estado «Learning», y no generan nada, hasta que la ventana de referencia contiene suficiente historial. Este monitor filtra sus consultas por atributos, así que cada consulta, y cada serie de una consulta agrupada, se compara con su propio historial, tan atrás como se conserven tus métricas. Si es menos de dos semanas, una suma, un recuento o una consulta sobre un histograma permanece en ese estado para siempre, y todo lo demás se compara con todas las series de la métrica. Un percentil de un histograma siempre permanece en ese estado.

Cada criterio indica también qué hacer cuando coincide: cambiar el estado del monitor, crear una alerta o declarar un incidente. Los criterios se comprueban de arriba abajo, y el primero que coincide decide.

### Criterios predeterminados

Un monitor que no crea a partir de una plantilla empieza con dos criterios:

| Orden | Criterio | Coincide cuando | Entonces |
| --- | --- | --- | --- |
| 1 | Comprobar si _nombre del monitor_ está sin conexión | La primera consulta no tiene datos en toda la ventana | Marca el monitor como **Sin conexión** y declara el incidente «_nombre del monitor_ está sin conexión», que se resuelve solo cuando el monitor se recupera. |
| 2 | Comprobar si _nombre del monitor_ está en línea | La primera consulta tiene datos | Marca el monitor como **Operativo**. |

> [!IMPORTANT]
> Un valor de `0` son datos, así que una métrica que suele valer cero, como los reinicios o los errores, no deja el monitor fuera de línea. Para recibir alertas sobre un valor, empiece con una plantilla o añada un criterio con un umbral. Cuando no llega ningún dato y no se cumple ningún criterio, el monitor conserva su estado y los incidentes abiertos siguen abiertos: el silencio no es una recuperación. Lo mismo vale para un recurso que queda en silencio mientras otros informan, hasta que vuelve a informar, se archiva o lleva 24 horas en silencio. El tiempo en que OneUptime no recibía datos nunca cuenta como falta de datos: una comprobación cuya ventana lo incluye espera, como explica [Cuando OneUptime no recibe datos](/docs/monitor/when-oneuptime-is-not-receiving).

## Solución de problemas

:::details El clúster no aparece en la lista Clúster de Docker Swarm
Los clústeres se registran solos a partir de los datos del agente. Compruebe que el agente se está ejecutando en un nodo manager, que `DOCKER_SWARM_CLUSTER_NAME` está definido y que el clúster aparece en **Productos → Infraestructura → Docker Swarm → Todos los clústeres**. La [guía del agente de Docker Swarm](/docs/telemetry/docker-swarm) incluye las comprobaciones que debe ejecutar en el nodo.
:::

:::details Solo algunas tareas tienen métricas
El colector lee el demonio de Docker del nodo en el que se ejecuta, así que solo ve las tareas de ese nodo. Ejecute el colector en cada nodo con el mismo `DOCKER_SWARM_CLUSTER_NAME`.
:::

:::details Un monitor filtrado por servicio o por nodo no encuentra datos
**Nombre del servicio** y **Nombre del nodo** coinciden con `resource.docker.swarm.service.name` y `resource.docker.swarm.node.name`, que el agente envía a partir de la versión 0.161.2 de sus archivos: [actualícelo](/docs/telemetry/docker-swarm#actualizar-el-agente). El nombre del nodo viene de `DOCKER_SWARM_NODE_NAME` en el `.env` de cada nodo, que escribe el script de instalación; en un nodo configurado de otra forma, añádalo ahí.
:::

:::details Todas las tareas aparecen como una sola serie
Agrupe por el atributo de recurso, `resource.container.name`, como hacen las plantillas. El `container.name` sin prefijo no coincide con nada, así que todas las tareas se fusionan en una sola serie con el nombre vacío.
:::

:::details Node Not Ready o Service Replicas Mismatch nunca se dispara
Ambas leen las series que el lector de inventario del agente envía a partir de la versión 0.161.3 de sus archivos, y solo desde un manager: [actualice el agente](/docs/telemetry/docker-swarm#actualizar-el-agente) y compruebe que el lector de inventario se ejecuta en un manager (`docker node ls` debe funcionar allí). La página **Métricas** del clúster muestra si llega `docker.swarm.node.ready`.
:::

## Próximos pasos

:::cards
- [Agente de Docker Swarm](/docs/telemetry/docker-swarm): Instalar y actualizar el agente que lee este monitor.
- [Monitor de Docker](/docs/monitor/docker-monitor): Vigilar los contenedores de un solo host de Docker.
- [Visión general de los incidentes](/docs/incidents/index): Qué ocurre después de que un criterio declare un incidente.
- [Programaciones de guardia](/docs/on-call/schedules): Decidir a quién se avisa cuando una tarea falla.
:::
