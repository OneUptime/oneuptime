# Monitor de hosts

Un monitor de host vigila una máquina – su CPU, su memoria, sus discos, su carga y sus procesos – y le avisa cuando está saturada o se está llenando. Lee las métricas `system.*` de OpenTelemetry que un OpenTelemetry Collector envía desde el host, los mismos datos que muestra el producto **Hosts**, así que nada se sondea desde fuera.

:::cards
- [Crear el monitor](#crear-un-monitor-de-host): Seis pasos en el panel.
- [Plantillas](#plantillas-de-alerta-listas-para-usar): Once alertas listas para usar para un host silencioso o reiniciado, CPU, memoria, swap, disco, inodos, carga, procesos, unidades de systemd fallidas y servicios de Windows detenidos.
- [Métricas](#métricas-recopiladas): Las métricas de host sobre las que puede alertar, y sus unidades.
- [¿Host o servidor / VM?](#monitor-de-host-o-monitor-de-servidor-vm): Cuál de los dos monitores de máquinas usar.
- [Varios discos](#hosts-con-varios-discos): Un monitor para todos los discos, un incidente por disco.
:::

## Cómo funciona

Un OpenTelemetry Collector se ejecuta en el host con el receptor `hostmetrics`. Cada 30 segundos lee las cifras de CPU, memoria, disco, red, carga y procesos del host y las envía a OneUptime por OTLP. Los primeros datos de un host lo registran en **Hosts**.

Un monitor de host está vinculado a un host. Cada minuto ejecuta su consulta sobre las métricas de ese host y compara el resultado con sus criterios.

```mermaid title="De un host al incidente"
flowchart TB
    subgraph host["Su host"]
        direction LR
        system["CPU, memoria y discos"] --> collector["OpenTelemetry Collector"]
    end
    collector -->|"métricas del sistema por OTLP"| oneuptime["OneUptime"]
    oneuptime -->|"primeros datos"| registered["Host registrado"]
    oneuptime --> monitor["Monitor de host"]
    monitor -->|"cada minuto"| criteria{"¿Se cumplen los criterios?"}
    criteria -->|"sí"| incident["Incidente o alerta"]
    criteria -->|"no"| online["Monitor en línea"]
```

### ¿Monitor de host o monitor de servidor / VM?

OneUptime tiene dos monitores para máquinas. Pueden ejecutarse en el mismo host.

| | Monitor de host | Monitor de servidor / VM |
| --- | --- | --- |
| **Agente** | Un OpenTelemetry Collector con el receptor `hostmetrics` | El agente de infraestructura de OneUptime |
| **Datos** | Métricas `system.*` y `process.*` de OpenTelemetry, las mismas que grafican las páginas de **Hosts** | Un informe de estado que el agente envía al monitor |
| **Criterios** | Umbrales o detección de anomalías sobre cualquier consulta de métricas o fórmula | Comprobaciones integradas como el uso de CPU, memoria y disco |
| **Configuración** | Instalar el colector; el host se registra solo | Crear el monitor y luego dar su clave secreta al agente |

Use el monitor de host cuando el host ya envía datos de OpenTelemetry, o cuando quiera registros y métricas más completas del mismo colector. Consulte [Monitor de servidor / VM](/docs/monitor/server-monitor) para el otro.

## Antes de empezar

- **Ejecute un OpenTelemetry Collector en el host** con el receptor `hostmetrics`. Lo más rápido es [Hosts](/docs/telemetry/hosts): un comando instala el recolector y OneUptime lo configura. [Colector OpenTelemetry en el host](/docs/telemetry/host-otel-collector) cubre Linux, macOS y Windows, y **Productos → Infraestructura → Hosts → Documentación** ofrece una configuración lista para usar.
- **Active las métricas de utilización.** `system.cpu.utilization`, `system.memory.utilization` y `system.filesystem.utilization` son opcionales en el receptor, y las plantillas de CPU, memoria y sistema de archivos las necesitan. La configuración del panel las activa.
- **Compruebe que el host está registrado.** Aparece en **Productos → Infraestructura → Hosts → Todos los hosts**, con el nombre de su `host.name`, en cuanto llegan sus primeros datos.

## Crear un monitor de host

:::steps
### Empezar un monitor nuevo

Vaya a **Monitores** y haga clic en **Crear monitor**.

### Elegir Host

En **Tipo de monitor**, haga clic en **Más tipos de monitor** y elija **Host** en **Infraestructura**. Introduzca un **Nombre** – se usa en los títulos de los incidentes y las alertas – y haga clic en **Siguiente**.

### Elegir la máquina

En **Configuración del monitor de host**, elija la máquina en **Host**. Cada host que ha enviado datos está en la lista. Una vez elegido, una línea bajo el campo indica si llegan datos. **Añadir host** abre los pasos de configuración con sus claves ya rellenadas, que esperan los primeros datos.

### Elegir qué vigilar

Un monitor nuevo empieza con **Host Stopped Reporting**, en **Sobre qué alertar**. Para vigilar otra cosa:

- **Cambiar** – elija otra [plantilla](#plantillas-de-alerta-listas-para-usar). Fija la métrica, la agregación, el intervalo de tiempo y los umbrales, y sustituye los criterios de abajo por los suyos. Aún puede cambiar el **Intervalo de tiempo**.
- **Custom Metric** (en **Más campos**) – elija una métrica en **Métrica del host** y luego fije la **Agregación** y el **Intervalo de tiempo**.
- **Avanzado** (en **Más campos**) – cree usted mismo consultas y fórmulas en **Seleccionar métricas**, por ejemplo un filtro sobre `state` o una agrupación por `mountpoint`.

### Revisar los criterios

Abra cada criterio en **Criterios** y revise su **Métrica**, **Agregación**, **Condición** y **Umbral**. Una plantilla los rellena. Con **Custom Metric** o **Avanzado**, el monitor empieza con los [criterios predeterminados](#criterios-predeterminados), que solo detectan que la métrica no envía datos, así que fije su propio umbral.

### Crear el monitor

Haga clic en **Crear monitor**. OneUptime abre la página del monitor y lo evalúa cada minuto. Los incidentes y alertas que genera también aparecen en las páginas **Incidentes** y **Alertas** del host.
:::

> [!TIP]
> Para configurar varias plantillas a la vez, abra el host desde **Productos → Infraestructura → Hosts** y vaya a **Recomendaciones**. Elija las plantillas que quiera, elija a quién se avisa, y OneUptime crea un monitor por plantilla.

## Ajustes del monitor

| Campo | Pestaña | Qué hace |
| --- | --- | --- |
| **Host** | Todas | Obligatorio. Limita cada consulta al `resource.host.name` del host. |
| **Métrica del host** | Custom Metric | Una métrica del [catálogo](#métricas-recopiladas), agrupada en CPU, memoria, disco, red, carga y procesos. |
| **Agregación** | Custom Metric | Cómo se combinan las muestras: **Promedio**, **Máximo**, **Mínimo**, **Suma** o **Recuento**. Empieza en la agregación habitual de la métrica. |
| **Intervalo de tiempo** | Todas | La ventana móvil que lee la consulta, de **Past 1 Minute** a **Past 365 Days**. Un monitor nuevo empieza en **Past 1 Minute**; las plantillas fijan la suya. |
| **Seleccionar métricas** | Avanzado | El generador de consultas: **Métrica**, **Agregar por**, **Filtrar por atributos**, **Agrupar por**, además de **Añadir métrica** y **Añadir fórmula** para combinar consultas. |

## Plantillas de alerta listas para usar

La lista de **Sobre qué alertar** ofrece once plantillas. Cada una crea un monitor completo: una consulta, un criterio que se dispara y otro que se recupera. Los umbrales son puntos de partida que puede editar.

Un criterio solo se dispara cuando la condición se cumple en cada minuto de su ventana, y se recupera un 10 % más allá del umbral para que un valor que oscila en el límite no cambie de estado una y otra vez.

| Plantilla | Gravedad | Vigila | Se dispara cuando | Se recupera cuando |
| --- | --- | --- | --- | --- |
| Host Stopped Reporting | Crítico | `system.memory.usage`, Count, últimos 10 minutos | Sin datos durante toda la ventana | Vuelven a llegar datos |
| Host Restarted | Advertencia | `system.uptime`, Min, últimos 5 minutos | Algún valor está por debajo de 600 (diez minutos) | Todos los valores están en 660 o más |
| High CPU Utilization | Advertencia | `system.cpu.utilization` para los estados `user` y `system`, sumados y mostrados como porcentaje, últimos 5 minutos | Por encima del 80 % | En el 72 % o menos |
| High Memory Utilization | Advertencia | `system.memory.utilization` para el estado `used`, como porcentaje, últimos 5 minutos | Por encima del 85 % | En el 76,5 % o menos |
| High Swap Usage | Advertencia | `system.paging.usage` para los estados `used` y `free`, usado entre usado más libre, como porcentaje, últimos 5 minutos | Por encima del 80 % | En el 72 % o menos |
| High Filesystem Usage | Crítico | `system.filesystem.utilization`, Max por `mountpoint` y `device`, como porcentaje, últimos 5 minutos | Por encima del 90 % | En el 81 % o menos |
| Running Out of Inodes | Crítico | `system.filesystem.inodes.usage` para los estados `used` y `free`, usado entre usado más libre, por `mountpoint` y `device`, como porcentaje, últimos 5 minutos | Por encima del 90 % | En el 81 % o menos |
| High Load Average (1m) | Advertencia | `system.cpu.load_average.1m`, Avg, últimos 5 minutos | Por encima de 4 | En 3,6 o menos |
| High Process Count | Advertencia | `system.processes.count`, Max, últimos 5 minutos | Por encima de 2000 | En 1800 o menos |
| Systemd Unit Failed | Advertencia | `systemd.unit.state` con `systemd.unit.active_state = failed`, Max por `resource.systemd.unit.name`, últimos 5 minutos | Por encima de 0 | En 0 o menos |
| Windows Service Stopped | Advertencia | `windows.service.status` con `startup_mode = auto_start`, Max por `name`, últimos 5 minutos | Distinto de 4 (en ejecución) | En 4 |

**Gravedad** es la etiqueta que muestra el selector. El incidente y la alerta que crea una plantilla empiezan con la gravedad de incidente y de alerta más alta de su proyecto; cámbielas en los criterios.

- **Host Stopped Reporting** se dispara cuando no llega nada del host durante diez minutos: la máquina está caída o inaccesible, o su colector se detuvo, perdió su conexión con OneUptime o le revocaron el token. Se resuelve cuando vuelven a llegar datos. Cuando los datos dejan de llegar, las demás plantillas no tienen nada que comparar y mantienen su último estado, así que esta es la que le avisa. Con un host que una [sonda lee](/docs/telemetry/hosts-agentless) con menos frecuencia que cada 5 minutos, se dispara cuando faltan dos lecturas seguidas, y una comprobación entre dos lecturas no cambia nada.
- **Host Restarted** se dispara con el primer informe tras un arranque: el host lleva menos de diez minutos activo. Lee `system.uptime` del scraper `system` del colector, que las configuraciones predeterminadas de OneUptime activan, y se resuelve solo unos quince minutos después del arranque, cuando cada valor de su ventana de cinco minutos llega al menos a once minutos. Un host caído dispara **Host Stopped Reporting** en su lugar.
- **CPU** es el tiempo ocupado (`user` más `system`), la misma cifra que grafica la **Vista general** del host. La espera de E/S y el steal quedan fuera.
- **Memoria** excluye los búferes y la caché de páginas, así que un host lleno sobre todo de caché no la dispara.
- **Swap** es el swap usado entre usado más libre, en todos los dispositivos de swap, tal como lo muestran `free` y `swapon`. Un host sin swap no informa ninguno y nunca se dispara.
- **Sistema de archivos** abre un incidente por montaje. Los pseudo sistemas de archivos de solo lectura, como los montajes snap `squashfs` o `devfs` de macOS, siempre están llenos al 100 %: las configuraciones de colector de OneUptime los dejan fuera del scraper `filesystem` con `exclude_fs_types`, y una configuración propia necesita lo mismo.
- **Inodos** abre un incidente por montaje, como **Sistema de archivos**. Cuando un sistema de archivos se queda sin inodos ya no se puede crear ningún archivo en él, por mucho espacio libre que tenga. Un sistema de archivos sin tabla de inodos propia, como btrfs, no informa ninguno y nunca se dispara.
- **Promedio de carga** es una longitud bruta de la cola de ejecución, no dividida por el número de núcleos: 4 es saturación en un host de 2 núcleos y rutina en uno de 32, así que súbalo en hosts grandes.
- **Número de procesos** compara el estado de proceso individual más grande (`running`, `sleeping`, …), no el total del host, así que no coincidirá con una lista de procesos. El scraper de procesos informa en Linux, macOS y BSD, no en Windows.
- **Systemd Unit Failed** abre una alerta por cada servicio de systemd en estado `failed`, desde el receiver `systemd` del colector, que la configuración predeterminada de OneUptime lee en hosts Linux con systemd. Se resuelve cuando la unidad vuelve a funcionar o cuando `systemctl reset-failed` la limpia.
- **Windows Service Stopped** abre una alerta por cada servicio con el tipo de inicio **Automático** que lleva cinco minutos sin ejecutarse, desde el receiver `windows_service` del colector, que la configuración predeterminada de OneUptime lee en hosts Windows. Se resuelve cuando el servicio vuelve a ejecutarse o pasa a **Manual** o **Deshabilitado**. Los servicios que se detienen solos, como los actualizadores, quedan fuera: el filtro del monitor sobre `name` los enumera y admite cualquier otro del que no quiera enterarse.

## Dispositivos Android

A un host cuyo sistema operativo es Android, como un quiosco o un terminal de punto de venta que ejecuta el [agente de Android](/docs/telemetry/android-agent), se le ofrecen plantillas propias, que leen lo que envía el agente, junto con Host Stopped Reporting, Host Restarted y High Memory Utilization. No se le ofrecen las plantillas sobre lo que un dispositivo nunca envía, como el swap, los inodos, la carga o las unidades de systemd.

| Plantilla | Gravedad | Vigila | Se dispara cuando | Se recupera cuando |
| --- | --- | --- | --- | --- |
| Device Unplugged | Advertencia | `android.battery.plugged`, Max, últimos 10 minutos | El dispositivo funciona con su batería durante toda la ventana | Vuelve a estar conectado a la corriente |
| Low Battery | Advertencia | `hw.battery.charge`, Min, como porcentaje, últimos 5 minutos | Por debajo del 20 % | En el 20 % o más |
| Device Overheating | Advertencia | `android.thermal.status`, Max, últimos 5 minutos | 3 (grave) o peor | Por debajo de 3 |
| Restart Loop | Crítico | `android.boot.recent_count`, Max, última hora | Algún valor es 3 o más | Todos los valores están por debajo de 3 |
| Storage Nearly Full | Crítico | `system.filesystem.utilization`, Max por `mountpoint`, como porcentaje, últimos 5 minutos | Por encima del 90 % | En el 90 % o menos |
| Security Patch Out of Date | Advertencia | `android.os.security_patch.age`, los días desde el nivel de parche de seguridad del dispositivo, Min, última hora | Más de 90 días de antigüedad durante toda la ventana | Una lectura de 90 días o menos, una vez actualizado el dispositivo |
| High CPU Utilization | Advertencia | `system.cpu.utilization` para el estado `idle`, ocupado como 1 menos inactivo, como porcentaje, últimos 5 minutos | Por encima del 80 % | En el 80 % o menos |

High CPU Utilization se ofrece en cuanto el dispositivo informa del uso de CPU, lo que en Android 8 y posteriores requiere que el agente sea el propietario del dispositivo. Una alerta de un dispositivo Android empieza con comandos adb que ejecutar primero, como `adb shell dumpsys battery`, `adb shell getprop sys.boot.reason` o `adb shell getprop ro.build.version.security_patch`, en lugar de los comandos de shell de un servidor.

## Métricas recopiladas

La lista **Métrica del host** ofrece estas métricas. Cada una lleva `resource.host.name`, que es como el monitor limita sus consultas a un host. Elegida ahí, la CPU cuenta el estado `user`, el uso de memoria y de sistemas de archivos el estado `used`, y los sistemas de archivos y los procesos dan una serie por punto de montaje y por estado.

> [!IMPORTANT]
> Las métricas de utilización son una proporción de 0 a 1, no un porcentaje: use `0.8` para el 80 % en un umbral sobre la métrica sin procesar. Las plantillas convierten a porcentaje con una fórmula, así que sus umbrales indican 80, 85 y 90.

### CPU

| Métrica | Unidad | Descripción |
| --- | --- | --- |
| `system.cpu.utilization` | ratio | Parte del tiempo de CPU en cada `state` (`user`, `system`, `idle`, …). Filtre por `state`: un promedio de todos los estados nunca alcanza un umbral útil. |
| `process.cpu.utilization` | ratio | Uso de CPU de cada proceso del host. |

### Memoria

| Métrica | Unidad | Descripción |
| --- | --- | --- |
| `system.memory.utilization` | ratio | Parte de la memoria física en cada `state` (`used`, `free`, `cached`, …). Filtre por `state = used` para la memoria en uso. |
| `system.memory.usage` | bytes | Uso de memoria en bytes. |

### Disco

| Métrica | Unidad | Descripción |
| --- | --- | --- |
| `system.filesystem.utilization` | ratio | Parte de la capacidad de cada sistema de archivos en uso, por `mountpoint` y `device`. |
| `system.filesystem.usage` | bytes | Uso del sistema de archivos en bytes. |

### Red

| Métrica | Unidad | Descripción |
| --- | --- | --- |
| `system.network.io` | bytes | Bytes recibidos y enviados. Un contador de toda la vida útil. |

### Carga

| Métrica | Unidad | Descripción |
| --- | --- | --- |
| `system.cpu.load_average.1m` | count | Promedio de carga del último minuto. |
| `system.cpu.load_average.5m` | count | Promedio de carga de los últimos 5 minutos. |
| `system.cpu.load_average.15m` | count | Promedio de carga de los últimos 15 minutos. |

### Procesos

| Métrica | Unidad | Descripción |
| --- | --- | --- |
| `system.processes.count` | count | Procesos del host, una serie por `status` de proceso. |

El generador de consultas de **Avanzado** enumera todas las métricas que envía el host, no solo estas.

## Criterios de monitoreo

Un criterio compara una de las consultas o fórmulas del monitor con un umbral. Los criterios de un monitor de host no tienen **Tipo de filtro**: cada regla comprueba el valor de la métrica, con estos campos.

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

## Hosts con varios discos

Un solo monitor de host cubre todos los discos que informa el host. Las plantillas High Filesystem Usage y Running Out of Inodes agrupan su consulta por `mountpoint` y `device`, así que el monitor comprueba cada disco por separado y abre un incidente por disco: un segundo disco que se está llenando no queda oculto tras el incidente abierto del primero.

| Dónde | Qué muestra para cada disco |
| --- | --- |
| La página **Métricas** del monitor | Una línea por disco, con el nombre de su `mountpoint` y su `device`. |
| La página **Vista general** del monitor | **Series** muestra cada disco que leyó la última comprobación: su último valor, los criterios que cumple y su incidente o alerta abiertos. |
| **Registros de monitoreo** | La columna **Observado** cuenta las series que leyó cada comprobación: una por disco. |
| **Incidentes** y **Alertas** | Un incidente o una alerta por disco, que nombra el montaje y el dispositivo del disco. |
| La tarjeta **Sistemas de archivos** del host | Todos los discos que informa el colector, vigilen lo que vigilen sus monitores. |

Cada criterio se comprueba para cada disco:

- Mientras el incidente de un disco está abierto, el criterio que lo abrió no abre ningún otro para ese disco. Otro disco que lo cumpla abre el suyo.
- Un disco que cumple dos criterios sobre la misma métrica, como uno por encima del 98 % y otro por encima del 90 %, recibe un solo incidente, el del primero de ellos en la lista. Ponga primero el más estricto. Los criterios sobre métricas distintas abren cada uno su propio incidente para el disco.
- El incidente de un disco se resuelve cuando ese disco deja de cumplir el criterio que lo abrió, hagan lo que hagan los demás discos.
- El monitor tiene un solo estado. Un criterio que lo cambia a otro estado, como **Sin conexión**, lo fija en cuanto un disco lo cumple. El criterio que devuelve el monitor a su **Estado de monitor predeterminado** espera a los discos que cumplieron un criterio así, y coincide cuando cada uno de ellos lo cumple, hagan lo que hagan los demás discos. Así, un disco que baja del 96 % al 89 % mantiene el monitor **Sin conexión** hasta que está en el 81 % o por debajo, el margen de recuperación del 10 %, aunque su incidente se resuelve en cuanto deja de estar por encima del 90 %. **Series** muestra ese disco como **Mantiene el estado**. Un disco que deja de informarse deja de mantener el estado.

Para vigilar solo algunos discos, abra **Avanzado** y, en la consulta de **Seleccionar métricas**, añada con **Filtrar por atributos** un filtro sobre `mountpoint`: **es cualquiera de** los discos que vigilar, o **no es ninguno de** los discos que dejar fuera. Mantenga el **Agrupar por**, y escriba cada disco como lo muestra la tarjeta **Sistemas de archivos**, por ejemplo `C:` o `/var`. Para dejar de recopilar un disco por completo, de modo que también desaparezca de las páginas del host, configure `include_mount_points` o `exclude_mount_points` en el scraper `filesystem` del colector ([Métricas del host](/docs/telemetry/host-otel-collector#métricas-del-host)).

## Solución de problemas

:::details El host no aparece en la lista Host
Los hosts se registran solos a partir de los datos del colector, que necesitan un `host.name` y el tipo de sistema operativo del host; ambos los aporta el procesador `resourcedetection` del colector. Compruebe que el colector se está ejecutando y que el host aparece en **Productos → Infraestructura → Hosts → Todos los hosts**. [Colector OpenTelemetry en el host](/docs/telemetry/host-otel-collector) cubre la configuración.
:::

:::details Un umbral de CPU o de memoria nunca se dispara
Las métricas de utilización son proporciones que llegan como máximo a `1.0`, así que un umbral escrito a mano de `80` nunca se cruza: use `0.8`, o parta de una plantilla, que convierte a porcentaje. Filtre también por `state`: `user` y `system` para la CPU, `used` para la memoria. Un promedio de todos los estados se queda cerca de 1 dividido entre el número de estados.
:::

:::details Los incidentes se disparan para el host equivocado
El monitor limita cada consulta con `resource.host.name` igual al host que eligió. Los hosts que informan el mismo `host.name` se fusionan en una sola serie, así que dé a cada host un nombre único.
:::

:::details High Filesystem Usage se dispara por un montaje que siempre está lleno
Los pseudo sistemas de archivos de solo lectura, como los montajes en bucle snap `squashfs` bajo `/snap` o `devfs` de macOS, están llenos al 100 % por diseño y nunca se recuperan. Las configuraciones que OneUptime ejecuta y proporciona los dejan fuera con `exclude_fs_types`; una configuración propia, o una Configuración del recolector creada antes de que lo hicieran, necesita lo mismo: cópielo de [Métricas del host](/docs/telemetry/host-otel-collector#métricas-del-host). Deje fuera otro montaje siempre lleno, como un `.dmg` montado, con `exclude_mount_points`.
:::

:::details High Filesystem Usage muestra una sola serie en un host con varios discos
La consulta no tiene **Agrupar por**. Cada comprobación lee entonces solo el disco más lleno, y un solo incidente habla por todos los discos: la página **Métricas** del monitor dibuja una sola línea con el nombre de la consulta, y la columna **Observado** de **Registros de monitoreo** cuenta puntos de datos en lugar de series. En la página **Criterios** del monitor, haga clic en **Editar criterios**, abra **Avanzado** en **Más campos** y, en la consulta de **Seleccionar métricas**, fije **Agrupar por** en `mountpoint` y `device`. Volver a elegir la plantilla en **Sobre qué alertar** también lo fija, pero sustituye sus criterios por los de la plantilla. En la siguiente comprobación, cada disco por encima del umbral abre su propio incidente, y el que estaba abierto para todo el monitor se resuelve si su criterio resuelve los incidentes automáticamente.
:::

## Próximos pasos

:::cards
- [Hosts sin agente](/docs/telemetry/hosts-agentless): Supervisa hosts Linux, Windows, SNMP o BMC bare-metal desde una sonda sin agente.
- [Colector OpenTelemetry en el host](/docs/telemetry/host-otel-collector): Instalar y configurar el colector que lee este monitor.
- [Monitor de servidor / VM](/docs/monitor/server-monitor): El monitor de máquinas al que un agente envía informes.
- [Monitor de métricas](/docs/monitor/metrics-monitor): Alertar sobre cualquier métrica, en hosts y servicios.
- [Visión general de los incidentes](/docs/incidents/index): Qué ocurre después de que un criterio declare un incidente.
:::
