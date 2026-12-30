# Hosts

Añade una máquina Linux, Windows o macOS a OneUptime con un solo comando. El comando instala el OpenTelemetry Collector en el host, y OneUptime envía al recolector su configuración y la mantiene al día: no hay ningún `config.yaml` que escribir, copiar a cada host o mantener sincronizado. Para cambiar lo que recopilan tus hosts, edita una configuración del recolector una vez, y cada host al que se aplica recibe el cambio en menos de dos minutos.

:::cards
- [Añadir un host](#añadir-un-host): Un comando en Linux, Windows o macOS.
- [Ver qué hosts requieren atención](#ver-qué-hosts-requieren-atención): Primero lo que está roto, después la salud, la CPU, la memoria y el disco de cada host.
- [Cambiar lo que recopilan los hosts](#cambiar-lo-que-recopilan-los-hosts): Configuraciones del recolector por sistema y etiqueta, con cada versión guardada.
- [Revisar el recolector de un host](#revisar-el-recolector-de-un-host): La configuración que ejecuta, su versión y por qué una configuración no arrancó.
- [Qué puede hacer una configuración](#qué-puede-hacer-una-configuración): Leer el host y enviar solo a esta instancia de OneUptime.
:::

## Cómo funciona

El comando instala dos programas de las versiones publicadas del OpenTelemetry Collector, cada uno comprobado con el SHA-256 que publica su versión: `otelcol-contrib`, el recolector que lee el host, y `opampsupervisor`, que ejecuta el recolector y lo mantiene en la configuración que OneUptime envía por OpAMP, el OpenTelemetry Agent Management Protocol. Ambos se ejecutan como el servicio `oneuptime-collector`.

```mermaid title="Un comando, y OneUptime mantiene el host configurado"
flowchart TB
    command["El comando de instalación<br/>en el host"] --> supervisor["opampsupervisor"]
    supervisor -->|"pide su configuración<br/>cada 2 minutos"| oneuptime["OneUptime"]
    oneuptime -->|"la configuración<br/>que ejecuta el host"| supervisor
    supervisor --> collector["otelcol-contrib"]
    collector -->|"OTLP por HTTPS"| oneuptime
```

El supervisor pide a OneUptime la configuración del host cada 2 minutos aproximadamente, con tu clave de ingesta, e informa de qué configuración ejecuta el host y de si arrancó. El host se registra en **Hosts** cuando el supervisor se conecta por primera vez, con el nombre de su máquina, y sus páginas se llenan a medida que llegan sus métricas y logs.

Cada host ejecuta una configuración, elegida en este orden:

| El host ejecuta | Cuándo |
| --- | --- |
| La configuración elegida para él en su página **Recolector** | Alguien eligió una. |
| La primera de las **Configuraciones del recolector** que se le aplica | Una configuración se aplica cuando es para el sistema del host y, si nombra etiquetas, el host tiene alguna de ellas. |
| La predeterminada de OneUptime para su sistema | No se aplica ninguna configuración. |

La predeterminada de OneUptime lee CPU, memoria, discos, sistemas de archivos, red y procesos en cualquier sistema; el journal y las unidades de systemd en Linux, donde el host los tiene; los registros de eventos System, Application y Security, los de Sysmon, Microsoft Defender y PowerShell donde el host los tiene, y los servicios de Windows en Windows; y los logs de instalación y de Wi-Fi de `/var/log` en macOS. En un controlador de dominio lee también los registros de eventos y los números del directorio. Deja fuera los sistemas de archivos que están llenos por diseño, como los paquetes snap y el `/dev` de macOS, para que nunca mantengan disparada la plantilla High Filesystem Usage. Sigue las versiones de OneUptime, así que un host con la predeterminada recibe las mejoras que OneUptime le haga.

## Antes de empezar

- Una clave de ingesta. **Añadir host** crea una por ti, o elige una que hayas creado en **Ajustes del proyecto → Telemetría y APM → Claves de ingesta**.
- Permisos de administrador en el host: `sudo` en Linux y macOS, PowerShell ejecutado como administrador en Windows.
- Linux con systemd, Windows 10 o Windows Server 2019 y posteriores, o macOS con Apple Silicon o Intel.
- HTTPS saliente desde el host hasta tu URL de OneUptime, directo o a través de un proxy.

## Añadir un host

:::steps
### Abre Añadir host

Abre **Productos → Infraestructura → Hosts** y selecciona **Añadir host**. Elige qué ejecuta el host: Linux, Windows o macOS. Los nodos de un clúster de Kubernetes los supervisa el [Kubernetes Agent](/docs/telemetry/kubernetes-agent) en su lugar. Los quioscos Android, terminales POS y dispositivos portátiles usan el [Agente de Android](/docs/telemetry/android-agent).

### Elige una clave de ingesta

Elige una clave o crea una desde el diálogo. El comando de abajo la incluye.

### Ejecuta el comando en el host

Copia el comando del diálogo y ejecútalo en el host. Tarda alrededor de un minuto. Estos son los mismos comandos, con tu URL de OneUptime y tu clave en lugar de los ejemplos:

:::tabs
@tab Linux
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --url https://oneuptime.com --key YOUR_INGESTION_KEY
```
@tab macOS
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --url https://oneuptime.com --key YOUR_INGESTION_KEY
```
@tab Windows
```powershell
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12; & ([scriptblock]::Create((Invoke-RestMethod -Uri 'https://oneuptime.com/docs/static/scripts/host-collector/install.ps1'))) -Url 'https://oneuptime.com' -Key 'YOUR_INGESTION_KEY'
```
:::

Cada instancia de OneUptime sirve sus propios instaladores, así que una instancia autoalojada entrega el instalador de su propia versión: sustituye `https://oneuptime.com` por tu URL en los dos sitios.

### Espera al host

El último paso del diálogo sigue al host: indica cuándo se conecta el host y cuándo llegan sus primeros datos, normalmente en menos de un minuto, con un enlace al host. Si el recolector del host informa de un problema, como una configuración que no arrancó, el paso dice cuál es, con un enlace a la página **Recolector** del host. Si al cabo de unos minutos el host no se ha conectado o no ha enviado datos, el paso indica qué revisar, con el comando que lee el log del recolector en el host. En la lista aparece como **Iniciando** hasta que llegan sus primeras métricas, y después con su salud, **En buen estado** cuando nada en él necesita revisión, y su recolector **En ejecución**. La página **Topología** del host dibuja en un solo mapa lo que se ejecuta en él, lo que lo llama y lo que llama: consulte [Topología](/docs/telemetry/topology#abrir-el-mapa-propio-de-un-recurso).
:::

## Qué cuenta como host

La lista **Hosts** muestra las máquinas que envían su propia telemetría desde un recolector en la máquina. Otra telemetría también nombra una máquina en `host.name`, pero nunca añade un host:

- la de un host de Docker o Podman, que lleva `container.runtime`: está en **Docker** o **Podman**;
- la de un clúster, un nodo o un pod de Kubernetes, que lleva `k8s.cluster.name`, `k8s.node.name` o `k8s.pod.name`: está en **Kubernetes**;
- la propia de un contenedor, que lleva `container.id`, y la de una aplicación, que lleva `telemetry.sdk.name`: está en el servicio de la aplicación.

Las versiones anteriores añadían algunas de estas máquinas como hosts: hosts de Docker y Podman, nodos y pods de Kubernetes, y un host por cada pod de una aplicación que exporta directamente a OneUptime, uno más con cada despliegue. La actualización los archivó, cada uno con una entrada en su feed que explica por qué. Conservó todos los hosts que añadiste tú mismo, todos los hosts cuyo recolector gestiona OneUptime y todos los hosts que enviaron las lecturas propias de un host. Los archivados están en **Avanzado → Archivado** de la lista **Hosts**, donde **Desarchivar** recupera uno.

## Ver qué hosts requieren atención

La lista **Hosts** empieza con **Requiere atención**: cada host que está roto o necesita revisión, primero lo más urgente, cada uno con el motivo y un paso a su página. Un host que dejó de informar dice cuándo lo hizo por última vez. Cuando nada requiere atención, no hay tarjeta.

Debajo, el **Estado** de cada host dice en una palabra cómo está, con el motivo debajo, y **CPU**, **Memoria** y **Disco** muestran lo último que informó:

| Estado | Cuándo |
| --- | --- |
| **En buen estado** | Informa, y nada en él necesita revisión. |
| **Degradado** | Algo necesita revisión: un sistema de archivos o sus inodos llenos en más del 85 %, la memoria usada en más del 90 %, el swap usado en más del 80 %, una carga media de 15 minutos por encima del doble de sus núcleos, una unidad de systemd fallida o una configuración del recolector que no arrancó. |
| **Con problemas** | Algo es crítico: un sistema de archivos o sus inodos llenos en más del 95 %, o la memoria usada en más del 95 %. |
| **Sin informar** | No ha llegado nada de él en 15 minutos, o faltan dos lecturas seguidas si una sonda lo lee con menos frecuencia que cada 5 minutos. Sus últimas lecturas ya no son ciertas, así que su fila no muestra números y dice cuándo informó por última vez. |
| **Iniciando** | Su recolector se registró en los últimos diez minutos y sus primeras métricas están en camino. Un host que no ha enviado nada después de eso muestra **Aún no hay datos**. |
| **Informando** | Informa, pero no envía ninguna de las lecturas que juzgan estas reglas, como un host cuyo recolector se configuró sin `hostmetrics`. |

Las lecturas son el último informe del host, que OneUptime guarda en el host aproximadamente una vez por minuto, así que la lista no tiene un rango de tiempo que elegir. Una barra se vuelve ámbar donde un host necesita revisión y roja donde es crítico. **CPU** es el tiempo ocupado en todos los núcleos y se vuelve ámbar por encima del 90 %, nunca roja: una CPU ocupada es un host trabajando, y la carga media dice cuándo se acumula el trabajo. **Disco** es el sistema de archivos más lleno, con su punto de montaje debajo, tal como `df` imprime su `Use%`: el espacio reservado para root no cuenta.

La **Vista general** de un host dice lo mismo: su salud junto al estado de su recolector, cuánto tiempo lleva activo y **Requiere atención** para sus propios sistemas de archivos, memoria, swap y carga, su recolector y cada unidad de systemd fallida, que abre la página de esa unidad. **Alertas del host** enumera las [alertas que OneUptime recomienda](/docs/monitor/host-monitor#plantillas-de-alerta-listas-para-usar) para un host y cuáles vigilan este, y su botón abre **Recomendaciones** con las demás seleccionadas.

Cuánto tiempo lleva activo un host viene de `system.uptime`, que envía el scraper `system` de la configuración predeterminada de OneUptime. Una configuración propia también necesita ese scraper: consulte [Recolector de OpenTelemetry para hosts](/docs/telemetry/host-otel-collector).

## Etiquetar hosts

Añade etiquetas al comando, y el host las tiene desde el momento en que se conecta:

:::tabs
@tab Linux
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --url https://oneuptime.com --key YOUR_INGESTION_KEY --label env=production --label team=payments
```
@tab macOS
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --url https://oneuptime.com --key YOUR_INGESTION_KEY --label env=production --label team=payments
```
@tab Windows
```powershell
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12; & ([scriptblock]::Create((Invoke-RestMethod -Uri 'https://oneuptime.com/docs/static/scripts/host-collector/install.ps1'))) -Url 'https://oneuptime.com' -Key 'YOUR_INGESTION_KEY' -Label 'env=production','team=payments'
```
:::

`env=production` se convierte en la etiqueta `env:production`. Las etiquetas se añaden y nunca se quitan: vuelve a ejecutar el comando con otra etiqueta y el host tendrá las dos. También puedes etiquetar hosts en la lista **Hosts** o con **Reglas de etiquetas**. Una configuración del recolector que nombra etiquetas solo es para hosts que tienen alguna de ellas, así que el mismo comando con etiquetas distintas da a cada grupo de hosts su propia configuración.

## Cambiar lo que recopilan los hosts

:::steps
### Crea una configuración del recolector

Abre **Productos → Infraestructura → Hosts → Configuración → Configuraciones del recolector** y selecciona **Crear Configuración del recolector**. Dale un nombre, el sistema de los hosts a los que va dirigida y, para llegar solo a algunos, sus etiquetas. Su configuración empieza como la predeterminada de OneUptime para ese sistema.

### Edita su config.yaml

En la página de la configuración, selecciona **Editar configuración**, cambia el YAML y guarda. OneUptime lo comprueba primero y rechaza, explicando el motivo, una configuración que no puede enviar: consulta [Qué puede hacer una configuración](#qué-puede-hacer-una-configuración). En una configuración de Linux, conserva los `operators` del receiver `journald`: archivan cada línea del journal bajo su unidad de systemd, y la página de una unidad que falló dice por qué falló a partir de ellos. Una configuración escrita sin ellos puede tomarlos de **Ver configuración** en la configuración predeterminada de Linux.

### Comprueba que llega a los hosts

Cada cambio guardado es una versión nueva, y los hosts a los que se aplica la reciben en menos de dos minutos. La pestaña **Hosts** de la configuración muestra cada host, el estado de su recolector y la versión que ejecuta.
:::

Un host ejecuta la primera configuración de la lista que se le aplica: arrastra las filas en **Configuraciones del recolector** para cambiar el orden. Pon primero las configuraciones más específicas, como una para los servidores web con `env:production`, y las generales, como una para todos los hosts Linux, después. Cada fila indica cuántos hosts ejecutan la configuración y en cuántos falló. La tarjeta **Configuraciones predeterminadas de OneUptime** bajo la lista muestra lo que ejecuta un host cuando no se le aplica ninguna configuración, y cuántos hosts lo ejecutan. Para cambiarlo en un sistema, selecciona **Ver configuración** en su predeterminada y luego **Crear una configuración a partir de esta**.

La predeterminada de OneUptime para Windows lee del registro de eventos Security solo los eventos que lee [Eventos de seguridad](/docs/telemetry/security-events): inicios y cierres de sesión, procesos iniciados, cambios en cuentas, grupos, servicios, tareas programadas y la directiva de auditoría, y el registro borrado. De un controlador de dominio lee además los cambios en las directivas de grupo, las relaciones de confianza y la directiva de contraseñas, las copias de los hashes de contraseñas del dominio y los tickets de Kerberos en RC4, que se pueden descifrar. Los inicios de sesión de red y de servicio y todos los demás tickets de Kerberos, la mayor parte del registro de un controlador de dominio o de un servidor de archivos, se quedan en el host. Para enviar el registro completo, crea una configuración a partir de la predeterminada de Windows y, en su receptor `windows_event_log/security`, pon `channel: Security` en lugar de la `query` y de los `operators`: el receptor acepta un canal o una consulta, no ambos.

De un controlador de dominio, la predeterminada de OneUptime para Windows envía también los errores y las advertencias de los registros de eventos Directory Service, DFS Replication y DNS Server, cada uno con su registro y su identificador de evento en los atributos `winlog.channel` y `winlog.event_id`, y cinco números del directorio: sesiones LDAP, enlaces y búsquedas por segundo, cuánto tardó el último enlace correcto y las operaciones de replicación en espera. Los demás hosts Windows envían los que tengan de los tres registros, como el de un servidor DNS. Un host que no tiene ninguno no envía nada más, y el log de su recolector nombra al arrancar los que faltan. Tu propia configuración del recolector se queda como está: para añadirlos, copia los cuatro receptores desde **Ver configuración** en la predeterminada de Windows y nómbralos en los pipelines de la configuración. La guía [Active Directory](/docs/telemetry/active-directory) los convierte en un panel, alertas y reglas de seguridad.

### Versiones y restauración

La pestaña **Versiones** de una configuración guarda cada cambio, el más reciente primero, con quién lo guardó y cuándo. Selecciona **Ver** para leer una versión y **Restaurar** para enviarla de nuevo a los hosts: se guarda como una versión nueva que indica cuál restauró, así que la lista siempre dice qué recibió cada host.

### Elige una configuración para un solo host

En la página **Recolector** de un host, selecciona **Cambiar configuración** y elige una configuración solo para ese host. Se ofrecen las configuraciones para el sistema del host y las de cualquier sistema. Elige Automático para devolver el host a la lista. Un host cuya configuración elegida se elimina vuelve solo a la lista.

### Cuando una configuración no arranca

El supervisor comprueba una configuración nueva con el recolector antes de cambiar a ella, y vuelve a la última configuración que funcionaba cuando una no arranca. El host sigue enviando todo el tiempo. Su página **Recolector** muestra **Falló la configuración** con el motivo del recolector, como un archivo de log que el recolector no tiene permiso para leer, y OneUptime no vuelve a enviar esa configuración al host hasta que cambie. Cuando hayas corregido la causa en el host, selecciona **Volver a intentar** para enviarla una vez más.

## Qué puede hacer una configuración

Una configuración que envía OneUptime se ejecuta en cada host al que se aplica, así que OneUptime la comprueba cada vez que se guarda y rechaza la que incumple una regla:

| Regla | Por qué |
| --- | --- |
| Solo los receivers, processors, exporters, extensions y connectors de la lista de OneUptime | Lee el host y los servicios que hay en él. Un componente que ejecuta programas o lee credenciales de la nube o del clúster no está en la lista. |
| Los datos solo salen del host por el exporter `otlp_http`, hacia `${env:ONEUPTIME_URL}/otlp` con el encabezado `x-oneuptime-token: ${env:ONEUPTIME_INGESTION_KEY}` | Cada host envía a esta instancia de OneUptime, con la clave con la que se instaló. Ninguna configuración contiene una clave. |
| `${env:NAME}` es el único `${...}` que puede usar | Un `${file:...}` o `${https:...}` se leería en cada host y podría reenviarse. |
| Ningún ajuste que ejecute un programa o envíe un archivo que lee, como `journalctl_path` de journald | Una configuración no puede ir más allá de leer el host. |

Aun así, una configuración puede ser una que un host no puede ejecutar, como un receiver para otro sistema o un archivo de log que allí no existe. El recolector de cada host lo comprueba antes de cambiar, como describe [Cuando una configuración no arranca](#cuando-una-configuración-no-arranca).

## Revisar el recolector de un host

Abre el host y su página **Recolector**. Muestra cómo está el recolector, la configuración que ejecuta y **Por qué esta configuración**, la versión que ejecuta, su **Último informe** y su **Versión del recolector**. En **En el host** están los comandos para revisarlo desde una shell en el host: si su servicio se está ejecutando, su log y un reinicio.

:::tabs
@tab Linux
```bash
sudo systemctl status oneuptime-collector
sudo journalctl -u oneuptime-collector -n 50
sudo systemctl restart oneuptime-collector
```
@tab macOS
```bash
sudo launchctl print system/com.oneuptime.collector
sudo tail -n 50 /usr/local/oneuptime-collector/log/collector.log
sudo launchctl kickstart -k system/com.oneuptime.collector
```
@tab Windows
```powershell
Get-Service oneuptime-collector
Get-WinEvent -FilterHashtable @{ LogName = 'Application'; ProviderName = 'oneuptime-collector' } -MaxEvents 50 | Format-List TimeCreated, Message
Restart-Service oneuptime-collector
```
:::

En Linux el recolector se ejecuta como el usuario sin privilegios `oneuptime-collector`, en los grupos `systemd-journal` y `adm` para poder leer el journal y los logs de `/var/log`. En macOS se ejecuta como root, como los daemons de launchd, y en Windows como LocalSystem, para poder leer todos los registros de eventos y servicios de Windows.

## Hosts configurados a mano

Un host cuyo recolector instalaste tú mismo, con la guía [OpenTelemetry Collector para hosts](/docs/telemetry/host-otel-collector), sigue informando como antes, y OneUptime no le envía ninguna configuración. Para traspasarlo, abre la página **Recolector** del host: su comando añade `--replace-existing`, que detiene y desactiva el recolector instalado a mano (el servicio `otelcol-contrib`), para que el host no informe dos veces. El host conserva su nombre, su historial y sus etiquetas.

## Opciones de instalación

Vuelve a ejecutar el comando para cambiar cualquiera de estas opciones, o para pasar a una versión más reciente: reemplaza lo que instaló y mantiene el host tal como está en OneUptime.

| Linux y macOS | Windows | Qué hace |
| --- | --- | --- |
| `--url URL` | `-Url URL` | Dónde está OneUptime. |
| `--key KEY` | `-Key KEY` | Una clave de ingesta de telemetría de tu proyecto. |
| `--host-name NAME` | `-HostName NAME` | Qué host de OneUptime es la máquina, según el **Nombre de host (host.name)** de ese host, se llame como se llame la máquina a sí misma. El comando de la página **Recolector** de un host ya la incluye. |
| `--label KEY=VALUE` | `-Label KEY=VALUE` | Etiqueta el host. Repítela para más etiquetas; en Windows, enuméralas separadas por comas. |
| `--env NAME=VALUE` | `-EnvVar NAME=VALUE` | Da al recolector una variable de entorno, para configuraciones que leen `${env:NAME}`. |
| `--version VERSION` | `-Version VERSION` | La versión del recolector que se instala, 0.167.0 por defecto. |
| `--download-url URL` | `-DownloadUrl URL` | Descarga las versiones desde un espejo con la misma estructura de carpetas que la de GitHub. |
| `--proxy URL` | `-Proxy URL` | Envía las descargas y todo el tráfico del recolector a través de un proxy HTTP. |
| `--memory-limit MIB` | `-MemoryLimit MIB` | La memoria máxima que puede usar el recolector, en MiB: 1024 por defecto, al menos 512, o 0 para no poner límite. En Linux, el recolector se reinicia si usa más. |
| `--replace-existing` | `-ReplaceExisting` | Detiene y desactiva un recolector instalado a mano. |
| `--uninstall` | `-Uninstall` | Quita el recolector y todo lo que instaló el comando. |

## Desinstalar

:::tabs
@tab Linux
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --uninstall
```
@tab macOS
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --uninstall
```
@tab Windows
```powershell
& ([scriptblock]::Create((Invoke-RestMethod -Uri 'https://oneuptime.com/docs/static/scripts/host-collector/install.ps1'))) -Uninstall
```
:::

El host se queda en OneUptime con su historial: archívalo o elimínalo en la lista **Hosts**.

## Solución de problemas

:::details El comando dice que OneUptime rechazó la clave
HTTP `401`: la clave es incorrecta, ha caducado o se eliminó. HTTP `422`: está desactivada, es una clave de navegador o está fijada a un solo servicio. Elige una clave de servidor activa en **Añadir host** y vuelve a ejecutar el comando: reemplaza la clave en el host.
:::

:::details El comando dice que no se encontró OneUptime
HTTP `404`: la dirección en la que el recolector pide su configuración, tu URL de OneUptime seguida de `/telemetry/opamp/v1`, no llega a OneUptime. Comprueba que `--url` (`-Url` en Windows) es la dirección en la que abres OneUptime, sin nada detrás. Si delante de OneUptime hay un proxy o un balanceador de carga tuyo, haz que envíe `/telemetry/opamp/v1` a OneUptime, igual que envía `/otlp`. El recolector sigue preguntando cada 30 segundos, así que el host se conecta en cuanto la dirección funciona.
:::

:::details El host no aparece
Comprueba que el host puede llegar a tu URL de OneUptime por HTTPS y lee después el log del recolector con el comando de su sistema en [Revisar el recolector de un host](#revisar-el-recolector-de-un-host).
:::

:::details El host se conecta, pero no llegan datos
El recolector se conecta en tu URL de OneUptime seguida de `/telemetry/opamp/v1`, pero envía sus datos a tu URL de OneUptime seguida de `/otlp`. Si entre el host y OneUptime hay un proxy, un firewall o un balanceador de carga, haz que deje pasar también `/otlp`. El log del recolector dice qué no pudo enviar: consulta [Revisar el recolector de un host](#revisar-el-recolector-de-un-host).
:::

:::details El host dice que su configuración falló
Su página **Recolector** muestra por qué no arrancó la configuración. El host sigue ejecutando la última configuración que funcionaba, y vuelve a recibir la que falló cuando la configuración cambia o cuando seleccionas **Volver a intentar**.
:::

:::details El host muestra «Sin informar»
OneUptime no tiene noticias del supervisor del host desde hace más de 15 minutos. Comprueba que el servicio `oneuptime-collector` se está ejecutando y que el host todavía puede llegar a OneUptime.
:::

:::details La CPU, la memoria o el disco de un host muestran un guion
OneUptime prefiere no mostrar ningún número antes que uno viejo: el host está **Sin informar**, o su recolector no envía `hostmetrics`. Un recolector que configuró usted mismo necesita el receiver `hostmetrics` con sus scrapers `cpu`, `memory` y `filesystem`, como en [Recolector de OpenTelemetry para hosts](/docs/telemetry/host-otel-collector).
:::

## Próximos pasos

:::cards
- [Hosts sin agente](/docs/telemetry/hosts-agentless): Supervisa hosts Linux, Windows, SNMP o BMC bare-metal desde una sonda sin instalar ningún agente.
- [OpenTelemetry Collector para hosts](/docs/telemetry/host-otel-collector): Instala el recolector y escribe su configuración tú mismo en su lugar.
- [Monitor de host](/docs/monitor/host-monitor): Recibe alertas sobre lo que informan tus hosts.
- [Claves de ingesta](/docs/telemetry/ingestion-keys): Crea, limita y rota las claves con las que envían los hosts.
- [Kubernetes Agent](/docs/telemetry/kubernetes-agent): Supervisa los nodos y las cargas de trabajo de un clúster.
- [Agente de Android](/docs/telemetry/android-agent): Supervisa quioscos Android, terminales POS y dispositivos portátiles desde tu gestor de dispositivos.
:::
