# Agente de VMware

El agente de VMware de OneUptime supervisa VMware vSphere: vCenter Server, hosts ESXi, máquinas virtuales, datastores, clústeres, pools de recursos y vSAN. Es un OpenTelemetry Collector estándar cuyo [receptor `vcenter`](https://github.com/open-telemetry/opentelemetry-collector-contrib/tree/main/receiver/vcenterreceiver) lee la API de vSphere con un usuario de solo lectura, marca cada métrica con el nombre de tu vCenter y la envía a OneUptime: ningún plugin en vCenter y nada dentro de las VM. Los [monitores de VMware](/docs/monitor/vmware-monitor) alertan sobre lo que llega.

:::cards
- [Instalar el agente](#instala-el-agente): Un usuario de solo lectura y luego el script de instalación, Docker Compose o systemd.
- [Qué recopila el agente](#qué-recopila-el-agente): Cada objeto de vSphere, su identidad y sus métricas.
- [Agente de IA](#agente-de-ia): Deja que OneUptime AI lea el vCenter mientras investiga.
- [Solución de problemas](#solución-de-problemas): Un script de diagnóstico y los problemas habituales.
:::

## Cómo funciona

Un agente supervisa un endpoint de vSphere: un **vCenter Server**, que cubre cada datacenter, clúster y host que gestiona, o un **host ESXi independiente** que ningún vCenter gestiona. Ejecuta un agente por vCenter. El colector recorre todo el inventario una vez por recopilación (cada 2 minutos por defecto) y envía un recurso por objeto. El mismo archivo de Compose ejecuta a su lado el agente de IA de VMware, para OneUptime AI. ¿Prefieres no ejecutar Docker? El mismo colector, con la misma configuración, también se ejecuta como servicio de systemd en cualquier máquina Linux.

```mermaid title="De vSphere a OneUptime"
flowchart TB
    vsphere["vCenter Server<br/>o un host ESXi"]
    collector["Colector,<br/>receptor vcenter"] -->|"lee el inventario<br/>cada 2 minutos"| vsphere
    collector -->|"OTLP"| oneuptime["OneUptime"]
    oneuptime -->|"investiga un incidente<br/>o una alerta"| ai["Agente de IA de VMware"]
    ai -->|"comandos govc<br/>de solo lectura"| vsphere
```

El vCenter se registra con sus primeros datos, con el nombre que el agente marca en cada métrica como `vmware.vcenter.name`. Para supervisar un vCenter sin ejecutar el agente, consulta [VMware sin agente](/docs/telemetry/vmware-agentless): una de tus sondas recopila los mismos datos con una cuenta de solo lectura.

## Antes de empezar

- Docker Engine 20.10 o posterior con el plugin Docker Compose v2 o, para instalar sin Docker, una máquina Linux (x86_64 o arm64) con systemd 235 o posterior. En cualquier caso, la máquina debe llegar a vCenter por HTTPS (TCP 443).
- vCenter Server o ESXi 7.0 o posterior: el receptor es compatible con vSphere 7 y 8.
- Una cuenta que pueda crear un usuario de vSphere y asignarle un rol en el objeto vCenter de nivel superior.
- Una clave de ingesta. Crea una en **Ajustes del proyecto → Telemetría y APM → Claves de ingesta** y copia su valor.

### Dónde ejecutar el agente

El agente habla con vCenter por HTTPS, así que no tiene que ejecutarse cerca de él, e idealmente no debería ejecutarse ni en la vCenter Server Appliance ni en una VM del clúster que vigila: si ese clúster cae, tu monitorización cae con él. Una pequeña VM de administración en hardware separado, un host de monitorización o cualquier máquina que ejecute Docker (o, sin Docker, cualquier máquina Linux con systemd) y llegue a vCenter por TCP 443 es el lugar adecuado. El receptor de syslog opcional también necesita que los hosts ESXi lleguen al agente en el puerto de syslog (consulta [Enviar el syslog de ESXi](#opcional-enviar-el-syslog-de-esxi)).

## Instala el agente

:::steps
### Crear el usuario de vSphere de solo lectura

El agente solo lee: el inventario, los contadores de rendimiento y las estadísticas de vSAN. Dale una cuenta propia con el rol integrado **Read-Only**, nunca un administrador.

:::tabs
@tab vSphere Client
1. Crea la cuenta: abre _Menu → Administration → Single Sign On → Users and Groups_, elige el dominio `vsphere.local` (o tu origen de identidades), haz clic en **Add**, llama al usuario `oneuptime` y establece una contraseña. El usuario es entonces `oneuptime@vsphere.local`.
2. Asigna el rol: selecciona el objeto **vCenter Server** de nivel superior en el inventario _Hosts and Clusters_, abre la pestaña **Permissions**, haz clic en **Add**, elige el usuario, establece el rol en **Read-Only** y marca **Propagate to children**.
@tab govc
Desde una máquina con credenciales de administrador:

```bash
govc sso.user.create -p 'a-strong-password' -R ReadOnly oneuptime
govc permissions.set -principal oneuptime@vsphere.local -role ReadOnly -propagate=true /
```
@tab PowerCLI
Desde una sesión conectada a vCenter como administrador:

```powershell
New-SsoPersonUser -UserName oneuptime -Password 'a-strong-password'
New-VIPermission -Entity (Get-Folder -NoRecursion) -Principal 'VSPHERE.LOCAL\oneuptime' -Role ReadOnly -Propagate:$true
```
@tab ESXi Host Client
Para un host ESXi independiente (sin vCenter), crea el usuario en _Host → Manage → Security & Users → Users_ y dale el rol Read-Only en _Host → Manage → Security & Users → Permissions_. O, en la shell del host, ejecuta `esxcli system account add` y después `esxcli system permission set --id oneuptime --role ReadOnly`.
:::

> [!IMPORTANT]
> La propagación es la parte que se suele pasar por alto. El receptor recorre datacenters, clústeres, hosts, VM, datastores y pools de recursos, y cada objeto que el usuario no puede ver se omite sin aviso. Un rol Read-Only asignado en el objeto vCenter _sin_ propagación da un inventario vacío y un panel lleno de ceros.

### Instala e inicia el agente

Cada instancia de OneUptime sirve el script de instalación y los archivos del agente de su propia versión: los comandos de abajo los descargan de `https://oneuptime.com`, así que en una instancia autoalojada sustituye esa dirección por tu URL. El script de instalación se guarda primero como `install.sh`, para que puedas leerlo antes de ejecutarlo.

:::tabs
@tab install.sh
Descarga el script de instalación y ejecútalo en la máquina que alojará el agente:

```bash
curl -fsSL https://oneuptime.com/install/vmware-agent -o install.sh
bash install.sh
```

El script pide tu URL de OneUptime, la clave de ingesta, un nombre para el vCenter, el endpoint de vCenter y las credenciales de solo lectura (lee la contraseña sin mostrarla), y si el agente de IA puede aplicar correcciones (en ese caso, un usuario de vSphere propio y las VM que nunca debe cambiar). Se instala en `/opt/oneuptime-vmware-agent`, escribe un archivo con `0600` llamado `.env` e inicia el agente con Docker Compose. Entrecomilla cada valor para Docker Compose tal como lo escribiste, así que una contraseña con `$`, `#`, espacios o comillas funciona tal como la escribiste. Volver a ejecutar el script reutiliza todo lo que hay en un `.env` existente en lugar de volver a preguntar, y así es como [actualizas el agente](#actualizar-el-agente).
@tab Docker Compose
Descarga `docker-compose.yml` y `otel-collector-config.yaml` de tu OneUptime en una carpeta nueva:

```bash
mkdir oneuptime-vmware-agent && cd oneuptime-vmware-agent
curl -fsSLO https://oneuptime.com/install/vmware-agent/docker-compose.yml
curl -fsSLO https://oneuptime.com/install/vmware-agent/otel-collector-config.yaml
```

Crea un archivo `.env` junto a ellos. Contiene una contraseña, así que mantenlo privado con `chmod 600 .env`:

```bash title=".env"
ONEUPTIME_URL=YOUR_ONEUPTIME_URL
ONEUPTIME_INGESTION_KEY=YOUR_TELEMETRY_INGESTION_TOKEN
VMWARE_VCENTER_NAME=my-vcenter
VCENTER_ENDPOINT=https://vcsa.example.com
VCENTER_USERNAME=oneuptime@vsphere.local
VCENTER_PASSWORD=a-strong-password
VCENTER_INSECURE_SKIP_VERIFY=true
VCENTER_COLLECTION_INTERVAL=2m
VMWARE_AGENT_CONTAINER_NAME=oneuptime-vmware-agent
VMWARE_AI_AGENT_CONTAINER_NAME=oneuptime-vmware-ai-agent
```

Una contraseña con `$`, `#`, espacios o comillas va entre comillas simples (consulta [vCenter rechaza el inicio de sesión](#solución-de-problemas)). Inicia el agente:

```bash
docker compose up -d
```
@tab systemd
El agente no necesita Docker: es un binario de OpenTelemetry Collector y un archivo de configuración. En una máquina Linux (x86_64 o arm64) con systemd 235 o posterior (Ubuntu 18.04, Debian 10, RHEL 8 o más reciente), ejecuta la versión de `otelcol-contrib` que fija el agente, con el mismo `otel-collector-config.yaml`, como servicio de systemd. La unidad que el agente incluye para ello, [`oneuptime-vmware-agent-native.service`](https://oneuptime.com/install/vmware-agent/systemd/oneuptime-vmware-agent-native.service), ejecuta el colector como un usuario efímero sin privilegios, sin capabilities y sin nada en lo que pueda escribir.

Descarga el colector, la configuración y la unidad, e instálalos en `/opt/oneuptime-vmware-agent`:

```bash
cd "$(mktemp -d)"
VERSION=0.167.0   # the collector release the agent pins
ARCH=$(uname -m | sed 's/x86_64/amd64/;s/aarch64/arm64/')
curl -fL -o otelcol-contrib.tar.gz \
  https://github.com/open-telemetry/opentelemetry-collector-releases/releases/download/v${VERSION}/otelcol-contrib_${VERSION}_linux_${ARCH}.tar.gz
curl -fsSLO https://oneuptime.com/install/vmware-agent/otel-collector-config.yaml
curl -fsSL -o oneuptime-vmware-agent.service \
  https://oneuptime.com/install/vmware-agent/systemd/oneuptime-vmware-agent-native.service

sudo install -d -m 0755 /opt/oneuptime-vmware-agent
sudo tar --no-same-owner --preserve-permissions -xzf otelcol-contrib.tar.gz -C /opt/oneuptime-vmware-agent otelcol-contrib
sudo install -m 0644 otel-collector-config.yaml /opt/oneuptime-vmware-agent/otel-collector-config.yaml
sudo install -m 0644 oneuptime-vmware-agent.service /etc/systemd/system/oneuptime-vmware-agent.service
```

Los ajustes van en `/opt/oneuptime-vmware-agent/.env`: las mismas variables que el `.env` de la instalación con Docker. Contiene una contraseña, así que haz que solo root pueda leerlo antes de abrirlo:

```bash
sudo touch /opt/oneuptime-vmware-agent/.env
sudo chmod 600 /opt/oneuptime-vmware-agent/.env
sudoedit /opt/oneuptime-vmware-agent/.env
```

Pon esto en él:

```bash
ONEUPTIME_URL=YOUR_ONEUPTIME_URL
ONEUPTIME_INGESTION_KEY=YOUR_TELEMETRY_INGESTION_TOKEN
VMWARE_VCENTER_NAME=my-vcenter
VCENTER_ENDPOINT=https://vcsa.example.com
VCENTER_USERNAME="oneuptime@vsphere.local"
VCENTER_PASSWORD="a-strong-password"
VCENTER_INSECURE_SKIP_VERIFY=true
VCENTER_COLLECTION_INTERVAL=2m
```

systemd lee este archivo, no una shell: mantén el nombre de usuario y la contraseña entre comillas dobles, escribiendo cada `\` como `\\` y cada `"` como `\"` — `DOMAIN\user` es `"DOMAIN\\user"` —, mientras que `$`, `#`, `'` y los espacios van tal cual. Esa es la forma que todas las versiones de systemd leen igual; las más antiguas (la de RHEL 8, por ejemplo) eliminan una barra invertida incluso dentro de comillas simples. Después inicia el agente y haz que arranque en cada inicio:

```bash
sudo systemctl daemon-reload
sudo systemctl enable oneuptime-vmware-agent
sudo systemctl restart oneuptime-vmware-agent
```

Esta instalación ejecuta solo el colector: el [agente de IA](#agente-de-ia) solo se distribuye como imagen de contenedor. Ejecuta un agente por vCenter: si dejas la instalación con Docker, ejecuta primero `docker compose down` allí, o cada métrica llegará dos veces.
:::

### Verificar la instalación

Comprueba que el agente se está ejecutando y lee los logs del colector:

```bash
docker compose ps
docker logs -f oneuptime-vmware-agent
```

¿Lo instalaste con systemd? Comprueba en su lugar el servicio y su journal:

```bash
systemctl status oneuptime-vmware-agent --no-pager
sudo journalctl -u oneuptime-vmware-agent -f
```

Los logs del colector deberían mostrar esta línea una vez iniciado:

```text
Everything is ready. Begin running and processing data.
```

### Encontrar el vCenter en OneUptime

No se envía nada hasta que termina el primer recorrido completo del inventario, así que espera un intervalo de recopilación (2 minutos por defecto). Después abre **Productos → Infraestructura → VMware → Todos los vCenter**: el vCenter está ahí, con sus datacenters, clústeres, hosts ESXi, máquinas virtuales, datastores y pools de recursos. Su página **Topología** los dibuja todos en un solo mapa, marcando lo que requiere atención: consulte [Topología](/docs/telemetry/topology#abrir-el-mapa-propio-de-un-recurso). En **Inventario**, cada VM, host ESXi, clúster y datastore es un elemento con el nombre que le da vCenter, y bajo el nombre figura dónde está: el host y el clúster de una VM, el clúster y el centro de datos de un host.
:::

## Variables de entorno

Docker Compose las lee del `.env` que está junto a `docker-compose.yml`; la instalación con systemd las lee de `/opt/oneuptime-vmware-agent/.env`, y su unidad da los mismos valores predeterminados.

| Variable | Obligatoria | Descripción |
| --- | --- | --- |
| `ONEUPTIME_URL` | Sí | Tu URL de OneUptime, como `https://oneuptime.com` o tu instancia autoalojada. Usa `http://` y su puerto si la instancia solo admite HTTP. |
| `ONEUPTIME_INGESTION_KEY` | Sí | La clave de ingesta de **Ajustes del proyecto → Telemetría y APM → Claves de ingesta**. |
| `VMWARE_VCENTER_NAME` | No | El nombre del vCenter en OneUptime, marcado en cada métrica como el atributo de recurso `vmware.vcenter.name`. Mantenlo estable: cambiarlo más tarde registra un segundo vCenter. Su valor predeterminado es `vmware-vcenter`. |
| `VCENTER_ENDPOINT` | Sí | El esquema y el host del vCenter Server o de un host ESXi independiente, **sin** `/sdk`, como `https://vcsa.example.com`. |
| `VCENTER_USERNAME` | Sí | El usuario de vSphere con el rol Read-Only, como `oneuptime@vsphere.local` (o `DOMAIN\user` para un origen de identidades de Active Directory). |
| `VCENTER_PASSWORD` | Sí | La contraseña de ese usuario. Si contiene `$`, `#`, espacios o comillas, ponla entre comillas simples en el `.env` de la instalación con Docker (`install.sh` lo hace por ti), y entre comillas dobles en el de la instalación con systemd (consulta [Solución de problemas](#solución-de-problemas)). |
| `VCENTER_INSECURE_SKIP_VERIFY` | No | `true` acepta el certificado autofirmado (VMCA) predeterminado de vCenter; `false` mantiene activada la verificación TLS. Su valor predeterminado es `false`. |
| `VCENTER_COLLECTION_INTERVAL` | No | Cada cuánto se lee todo el inventario. Súbelo a `5m` o `10m` para vCenters muy grandes. Su valor predeterminado es `2m`. |
| `VMWARE_AGENT_CONTAINER_NAME` | No | El nombre del contenedor del colector. Su valor predeterminado es `oneuptime-vmware-agent`. El agente de un segundo vCenter en la misma máquina necesita nombres propios: consulta [Supervisar varios vCenters](#supervisar-varios-vcenters). El script de instalación nombra los contenedores de un agente nuevo según su carpeta, salvo que los establezcas tú, y los conserva cuando vuelves a ejecutar el script. |
| `VMWARE_AI_AGENT_CONTAINER_NAME` | No | El nombre del contenedor del agente de IA. Su valor predeterminado es `oneuptime-vmware-ai-agent` y, para un segundo agente, un nombre junto al de su colector, como `oneuptime-vmware-ai-agent-vcenter2`. |

Los ajustes propios del agente de IA están en [Agente de IA](#agente-de-ia).

## Qué recopila el agente

En cada `VCENTER_COLLECTION_INTERVAL`, el receptor recorre todo el inventario de vSphere y envía un recurso de OpenTelemetry por objeto. La identidad de cada objeto está en sus **atributos de recurso** — `vcenter.datacenter.name`, `vcenter.cluster.name`, `vcenter.host.name`, `vcenter.vm.name` / `vcenter.vm.id`, `vcenter.datastore.name`, `vcenter.resource_pool.name` / `vcenter.resource_pool.inventory_path` — y el agente añade encima `vmware.vcenter.name`, así que OneUptime archiva todo bajo tu vCenter:

| Objeto de vSphere | Identidad (atributos de recurso) | Métricas |
| --- | --- | --- |
| Datacenter | `vcenter.datacenter.name` | `vcenter.datacenter.cluster.count`, `vcenter.datacenter.host.count`, `vcenter.datacenter.vm.count`, `vcenter.datacenter.datastore.count`, `vcenter.datacenter.disk.space`, `vcenter.datacenter.cpu.limit`, `vcenter.datacenter.memory.limit` |
| Clúster | + `vcenter.cluster.name` | `vcenter.cluster.cpu.effective`, `vcenter.cluster.cpu.limit`, `vcenter.cluster.memory.effective`, `vcenter.cluster.memory.limit`, `vcenter.cluster.host.count`, `vcenter.cluster.vm.count`, `vcenter.cluster.vm_template.count`, `vcenter.cluster.vsan.*` (rendimiento, operaciones, latencia, congestiones) |
| Host ESXi | + `vcenter.host.name` (y `vcenter.cluster.name` cuando el host está en un clúster) | `vcenter.host.cpu.usage` / `.capacity` / `.utilization` / `.reserved`, `vcenter.host.memory.usage` / `.utilization` / `.capacity`, `vcenter.host.disk.latency.avg` / `.latency.max` / `.throughput`, `vcenter.host.network.usage` / `.throughput` / `.packet.rate` / `.packet.drop.rate` / `.packet.error.rate`, `vcenter.host.vsan.*`, `vcenter.host.alarm.count` |
| Máquina virtual | + `vcenter.host.name`, `vcenter.vm.name`, `vcenter.vm.id` (UUID de instancia); `vcenter.resource_pool.*` o `vcenter.virtual_app.*` | `vcenter.vm.disk.usage`, `vcenter.vm.disk.utilization`, `vcenter.vm.memory.usage` / `.utilization` / `.ballooned` / `.swapped` / `.swapped_ssd`; solo VM encendidas: `vcenter.vm.cpu.usage`, `vcenter.vm.cpu.readiness`, `vcenter.vm.cpu.utilization`, `vcenter.vm.disk.latency.avg` / `.latency.max` / `.throughput`, `vcenter.vm.network.*`, `vcenter.vm.vsan.*` |
| Plantilla de VM | `vcenter.vm_template.name`, `vcenter.vm_template.id` | solo `vcenter.vm.disk.usage` |
| Datastore | + `vcenter.datastore.name` | `vcenter.datastore.disk.usage`, `vcenter.datastore.disk.utilization`, `vcenter.datastore.alarm.count` |
| Pool de recursos | + `vcenter.resource_pool.name`, `vcenter.resource_pool.inventory_path` | `vcenter.resource_pool.cpu.usage` / `.cpu.shares`, `vcenter.resource_pool.memory.usage` / `.memory.shares` / `.memory.ballooned` / `.memory.swapped` / `.memory.granted` |

Las métricas de recuento y de capacidad se desglosan por **atributos de punto de datos**, que son justo aquello por lo que filtras y agrupas en los criterios de un monitor:

| Atributo | Valores | Lo llevan |
| --- | --- | --- |
| `direction` | `read` / `write` para disco, `transmitted` / `received` para red | Latencia y rendimiento de disco, rendimiento de red y tasas de paquetes |
| `disk_state` | `available` / `used` | `vcenter.datastore.disk.usage`, `vcenter.vm.disk.usage`, `vcenter.datacenter.disk.space` |
| `status` | `red` / `yellow` / `green` / `gray` (el estado general del objeto en vSphere) | `vcenter.datacenter.cluster.count` / `.host.count` / `.vm.count` |
| `vcenter.alarm.state` | `red` / `yellow` | `vcenter.host.alarm.count`, `vcenter.datastore.alarm.count` |
| `power_state` | Hosts: `on` / `off` / `standby` / `unknown`; VM: `on` / `off` / `suspended` / `unknown` | `vcenter.datacenter.host.count` / `.vm.count`, `vcenter.cluster.vm.count` |
| `effective` | `true` / `false` (guardados como cadenas) | `vcenter.cluster.host.count` |
| `object` | La instancia de NIC, disco o vCPU (como `vmnic0`) | Series de disco y red por dispositivo de hosts y VM |
| `cpu_reservation_type` | `total` / `used` | `vcenter.host.cpu.reserved` |
| `type` | Memoria: `guest` / `host` / `overhead`, `private` / `shared`; vSAN: `read` / `write` / `unmap` | Series de memoria de pools de recursos, latencia y operaciones de vSAN |

Las unidades son las unidades OTLP propias del receptor, que OneUptime escala para mostrarlas: `MHz` para uso y capacidad de CPU, `%` para utilización y CPU ready, `MiBy` para la memoria de hosts, VM y pools de recursos, `By` para la memoria de clústeres y datacenters y todo el espacio en disco, `ms` para la latencia de disco de hosts y VM, y `us` (microsegundos) para la latencia de vSAN. En los criterios de un monitor, los atributos de identidad llevan un prefijo `resource.` (`resource.vcenter.host.name`, `resource.vmware.vcenter.name`), mientras que los atributos de punto de datos van sin prefijo (`disk_state`, `power_state`, `status`).

OneUptime también escribe las tasas de swap con las que evalúa cada VM y cada pool de recursos, `oneuptime.vmware.vm.memory.swap_out.rate` / `.swap_in.rate` y `oneuptime.vmware.resource_pool.memory.swap_out.rate` / `.swap_in.rate`, a partir de lo que envía el receptor: consulta [La memoria en swap no es swapping en curso](#la-memoria-en-swap-no-es-swapping-en-curso).

`vcenter.host.memory.capacity`, `vcenter.host.alarm.count` y `vcenter.datastore.alarm.count` están desactivadas por defecto en el proyecto original; la configuración incluida las activa. OneUptime divide por la primera para la utilización de memoria de los hosts, y las otras dos dicen qué hosts y datastores tienen una alarma en vCenter: llegaron con la versión 0.167.2 del agente, y uno anterior solo le dice a OneUptime cuántos hosts de un centro de datos tienen un problema. Un comentario en `otel-collector-config.yaml` enumera las demás métricas opcionales (`vcenter.vm.cpu.time`, `vcenter.vm.memory.granted`, `vcenter.host.memory.active`, `vcenter.host.memory.ballooned`, `vcenter.host.memory.granted`, `vcenter.vm.network.broadcast.packet.rate`, `vcenter.vm.network.multicast.packet.rate`): activa cualquiera de ellas de la misma forma.

### Estado de encendido de las VM

El receptor no envía ninguna métrica de estado de encendido para una VM. Envía `vcenter.vm.cpu.*` **solo para VM encendidas**, así que OneUptime deduce el estado de lo que llegó en cada recopilación: una VM que informó métricas de CPU está **Encendido**; una que solo informó uso de memoria y disco está **Apagado** (o suspendida: vSphere no distingue aquí entre ambas). Las plantillas de VM no tienen estado de encendido. Esto lee **una recopilación entera a la vez**, por eso `sending_queue.batch` incluido en el exportador tiene un `min_size` grande y, a propósito, `max_size: 0` (sin límite): una recopilación repartida en dos exportaciones pondría a cero los recuentos del inventario y "apagaría" VM. Mantén los ajustes de batch tal como vienen.

## El vCenter en OneUptime

![La vista general del vCenter con los recuentos de datacenters, clústeres, hosts ESXi, máquinas virtuales y datastores junto a la CPU y la memoria de los hosts, el uso de los datastores y el CPU ready de las VM](/docs/static/images/VMwareVCenterOverview.png)

La página **Vista general** responde primero a "¿está sano este vCenter?". Su cabecera dice si llegan datos y cómo está el vCenter: **En buen estado**, **Degradado** mientras algo necesita una revisión, **Con problemas** mientras algo necesita a alguien ya, o **Salud desconocida** mientras el vCenter está desconectado, ya que su último informe ha dejado de ser la verdad. Sus chips cuentan los centros de datos, los clústeres, los hosts ESXi que vCenter alcanza de todos ellos, las VM encendidas de todas ellas, las plantillas y los datastores, y todos salvo los centros de datos abren su lista.

Después viene **Requiere atención**: todo lo que necesita a alguien, lo más urgente primero, cada cosa con el motivo y a un paso de su página. Un host ESXi que vCenter no alcanza, un datastore lleno en más del 90 % y una VM cuya memoria su host está enviando ahora al swap son críticos. Un host ocupado en más del 90 %, un datastore lleno en más del 80 %, una VM que espera una CPU libre, a la que el host le quita memoria, o que lee de vuelta memoria del swap o mantiene más de 1 GiB en él, y un clúster con hosts que no son efectivos o sin la memoria para perder uno necesitan una revisión. También aparece lo que el propio vCenter informa sobre un objeto: consulta [Problemas de los que informa vCenter](#problemas-de-los-que-informa-vcenter). Cada umbral es uno que tu proyecto puede cambiar o desactivar: consulta [Reglas de salud](#reglas-de-salud). Cuando nada requiere atención, no hay tarjeta.

Debajo están los hosts efectivos, la CPU y la memoria de los hosts ponderadas por capacidad, el datastore más lleno y el peor tiempo de CPU ready de una VM, con sus gráficos; **Hosts ESXi**, el estado y la carga de cada host a un paso de su página; y los mayores consumidores.

### Qué dice el estado de un host

vCenter informa del uso de CPU y memoria de un host solo mientras el host está conectado y en marcha, y un host ESXi en marcha siempre usa memoria. Un host que no informa de ningún uso está, por tanto, caído, y lo que cuenta su centro de datos (hosts con los que vCenter ha perdido el contacto, hosts apagados y hosts en espera) dice de qué forma:

| Estado | Cuándo |
| --- | --- |
| **Conectado** | vCenter lo alcanza y el host informa de lo que usa. Necesita una revisión mientras su CPU o su memoria están ocupadas en más del 90 % o vCenter informa de un problema en él. |
| **No responde** | vCenter ha perdido el contacto con él: falló, se quedó sin corriente o sin su red de administración, o se desconectó. Crítico: sus VM muestran **Desconectado** y están caídas, salvo que vSphere HA las haya reiniciado en otro lugar. |
| **Apagado** | Alguien lo apagó desde vCenter. No es un problema por sí mismo. |
| **En espera** | vSphere DPM lo puso en espera para ahorrar energía, y lo despierta cuando el clúster lo necesita. No es un problema por sí mismo. |
| **Apagado o en espera** | No informa de ningún uso, y su centro de datos tiene hosts apagados y otros en espera. |
| **No se informa uso** | No informa de ningún uso, y lo que cuenta su centro de datos no dice por qué. Necesita una revisión. |
| **Sin informar** | vCenter no ha informado de él en más de 15 minutos. |

### Problemas de los que informa vCenter

vCenter activa alarmas en hosts, VM, clústeres y datastores, y enumera problemas de configuración, como SSH que se quedó activado o un clúster que no puede hacer la conmutación por error. **Requiere atención** nombra el objeto y el problema, su lista lo dice bajo el estado del objeto, con los afectados primero, y la página del objeto los enumera todos en **Problemas en vCenter**. Cuánto se puede decir depende de qué recopila el vCenter:

| Recopilado por | Lo que dice OneUptime |
| --- | --- |
| Una sonda, desde la versión 19.1.0 | Cada problema por su nombre, si es una alarma o un problema de configuración, crítico o una advertencia, desde cuándo, y si alguien lo ha reconocido en vCenter |
| El agente de VMware, desde la versión 0.167.2 | Cuántas alarmas críticas y de advertencia tiene cada host y cada datastore; de las VM y los clústeres, solo cuántos de un centro de datos tienen un problema crítico |
| Un agente o una sonda anterior | Cuántos hosts, VM y clústeres de un centro de datos tienen un problema |

Donde OneUptime no sabe cuáles son, la lista y la página del objeto dicen cómo averiguarlo: actualiza el agente, [deja que una sonda recopile el vCenter](/docs/telemetry/vmware-agentless) o mira en _Monitor → Issues and Alarms_ en vSphere Client. El rol Read-Only basta para todo ello.

Lo que OneUptime ya dice no se dice dos veces: las alarmas de un host que vCenter no alcanza, las de CPU y memoria de un host ocupado y la de uso de un datastore lleno solo aparecen en **Problemas en vCenter**, igual que las advertencias de una VM. OneUptime solo lee las alarmas: reconócelas o restablécelas en vCenter.

### La memoria en swap no es swapping en curso

`vcenter.vm.memory.swapped` es cuánta memoria de una VM hay en el archivo de swap de su host. ESXi deja una página en swap ahí hasta que la VM vuelve a acceder a ella, así que una VM puede conservar unos pocos MiB en swap durante semanas después de que haya pasado la presión de memoria que los llevó allí. La memoria que quedó de antes no es un problema por sí misma: que el host esté enviando memoria al swap ahora sí lo es.

Cuando una sonda recopila el vCenter, lee las tasas de swap propias de vSphere, `mem.swapoutRate` y `mem.swapinRate`, promediadas desde la recopilación anterior: también captan la memoria enviada al swap y leída de vuelta entre dos informes. El receptor `vcenter` del agente no envía ninguna tasa de swap, así que, para un vCenter que recopila el agente, OneUptime calcula la tasa a partir de cómo cambia la memoria en swap de una VM entre dos informes. La página de una VM dice en qué sentido se mueve su memoria, bajo **Swap en curso**, y de dónde sale la tasa: **Medido por vSphere** o **Calculado a partir de los dos últimos informes**. Con las reglas predeterminadas:

| Memoria en swap de una VM | Lo que dice Requiere atención |
| --- | --- |
| El host la está enviando ahora al swap | Crítico |
| La VM lee de vuelta memoria del swap más rápido que 1 MiB/s | Necesita una revisión |
| Se mantiene igual, más de 1 GiB | Necesita una revisión, como en swap desde antes |
| Se mantiene igual, 1 GiB o menos | Nada |

Una tasa calculada necesita dos informes con menos de 15 minutos de diferencia, así que el primer informe de una VM, o uno tras un hueco, solo dice cuánta memoria está en swap. Un pool de recursos solo necesita una revisión mientras su memoria se está enviando al swap; vSphere no tiene una tasa de swap propia para un pool, así que su tasa siempre se calcula.

OneUptime escribe la tasa con la que evalúa como métricas propias, `oneuptime.vmware.vm.memory.swap_out.rate` y `oneuptime.vmware.resource_pool.memory.swap_out.rate` (y sus pares `swap_in`), tanto si recopila el vCenter una sonda como el agente. Las [plantillas de alerta](/docs/monitor/vmware-monitor#plantillas-de-alerta-predefinidas) **VM Memory Swapping** y **Resource Pool Memory Swapping** las leen.

### Reglas de salud

Cada umbral de arriba es una regla que tu proyecto puede cambiar: abre **Productos → Infraestructura → VMware** y luego **Ajustes → Reglas de salud**. Las reglas se aplican a cada vCenter del proyecto, salvo que tenga [reglas propias](#reglas-para-un-vcenter-un-clúster-un-host-o-una-vm): **Requiere atención**, la página de cada objeto, la columna Estado y las barras de las listas, y la Topología. Los mosaicos de la Vista general que promedian entre hosts o VM tienen sus propios umbrales. Deja un umbral vacío para desactivar su regla. Lo que no tiene umbral se muestra siempre: un host que vCenter no alcanza, un clúster sin la memoria para perder un host y los problemas de los que informa vCenter.

| Tarjeta | Regla | Predeterminado |
| --- | --- | --- |
| **Hosts ESXi ocupados** | CPU, memoria | Una advertencia por encima del 90 % en cada una |
| **Almacenes de datos llenos** | Espacio usado | Una advertencia por encima del 80 %, crítico por encima del 90 % |
| **Swap de las VM** | Envío al swap ahora | Crítico por encima de 0 KiB/s: cualquier envío |
| **Swap de las VM** | Lectura de memoria del swap | Una advertencia por encima de 1024 KiB/s |
| **Swap de las VM** | En swap desde antes, nada enviándose al swap ahora | Una advertencia por encima de 1024 MiB |
| **Ballooning y CPU Ready de las VM** | Memoria recuperada por ballooning, CPU ready | Una advertencia por encima de 0 MiB (cualquier ballooning), por encima del 10 % |
| **Swap de los pools de recursos** | Envío al swap ahora | Una advertencia por encima de 0 KiB/s: cualquier envío |

Los valores predeterminados son los umbrales en los que se activan las [plantillas de alerta](/docs/monitor/vmware-monitor#plantillas-de-alerta-predefinidas): VM Memory Swapping se activa mientras el host envía al swap la memoria de una VM, y VM Swapped Memory High con más de 1 GiB que queda en el archivo de swap. Cambiar una regla cambia lo que marcan las páginas, no tus monitores, que mantienen sus propios criterios.

**Duración mínima.** Cada tarjeta puede esperar antes de marcar un objeto: abre **Más campos** en la tarjeta y define **Duración mínima (minutos)**. Así, un objeto solo se marca cuando todos los informes de ese periodo superaron el umbral, de modo que un host ocupado durante un solo informe no se señala como uno que ha estado ocupado todo el tiempo. Con 0, el valor predeterminado, solo cuenta el último informe; la espera más larga es de 30 minutos. **Requiere atención** indica, para una regla con duración mínima, desde cuándo se cumple su condición.

#### Reglas para un vCenter, un clúster, un host o una VM

En **Anulaciones**, al pie de la misma página, **Añadir anulación** da a un vCenter, clúster, host ESXi o VM reglas propias: un vCenter de laboratorio que nunca debe avisar a nadie, o un clúster de hosts de procesos por lotes pensado para funcionar con carga alta. Elige dónde se aplican y luego las reglas que cambian; cada regla indica lo que sustituye. Las reglas que una anulación no contiene se quedan como están.

Regla a regla, prevalece la anulación más específica: la de una VM sobre la de su host, la de un host sobre la de su clúster, la de un clúster sobre la de su vCenter y la de un vCenter sobre las reglas del proyecto. Las reglas de un clúster también evalúan sus hosts, las VM de estos y sus pools de recursos, y las reglas de un host evalúan sus VM; un almacén de datos sigue las de su vCenter. Cada fila de **Anulaciones** indica a qué se aplica, en qué vCenter y qué cambia. Elimina una para devolver el objeto a las reglas más generales.

### Hosts ESXi

![La página de hosts con cada host ESXi y su clúster, datacenter y utilización de CPU y memoria](/docs/static/images/VMwareHosts.png)

La lista **Hosts** da el estado de cada host, con el motivo por el que necesita una revisión debajo, y su CPU y su memoria, en ámbar por encima del 90 %. Selecciona un host para abrir su página. Responde lo que responde la página de un host fuera de VMware, con lo que vCenter sabe de un hipervisor:

- **Vista general**: **Requiere atención** para el host y las VM que ejecuta; la CPU, la memoria, la latencia del disco más lento y el rendimiento de red en el intervalo de tiempo que elijas, en mosaicos y gráficos (arrastra sobre un gráfico para acercarte); los incidentes y alertas abiertos en el host; sus máquinas virtuales con más carga, marcadas las que esperan una CPU física; sus adaptadores de red físicos y dispositivos de almacenamiento, marcados los errores de paquetes y los discos lentos; qué alertas del host están activadas; y los detalles del host.
- **Máquinas virtuales**: las VM y plantillas del host, con su estado, pool de recursos, CPU ready, CPU y memoria.
- **Métricas**: las series de CPU, memoria, red y disco del host en gráficos, por adaptador de red y dispositivo de almacenamiento, cada uno de los cuales se abre en el explorador de métricas.
- **Registros**: el syslog del propio host, en cuanto lo envía (consulta [Enviar el syslog de ESXi](#opcional-enviar-el-syslog-de-esxi)). Hasta entonces, la pestaña da los comandos que dirigen este host, o todo su clúster, al agente. Un vCenter que recopila una sonda no tiene syslog, porque una sonda no lo recibe.

Cuando vCenter deja de informar de un host, la página lo dice encima de sus pestañas, con cuándo informó vCenter de él por última vez. Tras 15 minutos sin informes, el host sale del inventario: su página lo dice entonces y sigue mostrando sus métricas anteriores.

Las seis alertas del host (un host que no responde, saturación de CPU y de memoria, latencia de disco alta, errores de paquetes de red y paquetes descartados) vigilan cada una todos los hosts del vCenter y se activan para cada host que supera su umbral. La tarjeta **Alertas del host** de la página de un host muestra cuáles están activadas, y su botón abre las **Recomendaciones** del vCenter con las que faltan ya seleccionadas: créalas allí, una vez, para todos los hosts.

### Máquinas virtuales

![La página de máquinas virtuales con cada VM y su host, estado de encendido, clúster, pool de recursos, CPU ready, CPU y memoria](/docs/static/images/VMwareVirtualMachines.png)

Las máquinas virtuales apagadas y las plantillas también aparecen. vCenter solo informa de contadores de CPU para las VM encendidas, así que sus columnas de CPU muestran N/A en lugar de un cero engañoso.

La página de una VM dice qué está haciendo (**En ejecución**, **Apagado**, **Plantilla** o **Desconectado** mientras vCenter no alcanza su host) y dónde se ejecuta, con su host y su clúster a un paso. Su **Vista general** tiene **Requiere atención** para la VM, su CPU, su CPU ready, su memoria y su disco, los incidentes y alertas abiertos en ella, cuáles de las ocho alertas de VM están activadas, y sus detalles, con cuánta de su memoria está en swap y si el host la está moviendo ahora (**Swap en curso**). **Métricas** tiene sus gráficos.

### Datastores

![La página de datastores con cada datastore, su capacidad usada y total y una barra de utilización](/docs/static/images/VMwareDatastores.png)

La página de un datastore dice cuán lleno está, en rojo por encima del 90 % y en ámbar por encima del 80 %, cuánto queda libre y, mientras crece, cuántos días faltan para que se llene. Muestra los incidentes y alertas abiertos en él, y cuáles de sus dos alertas de capacidad están activadas.

### Clústeres

La página de un clúster dice si está **En buen estado**, **Degradado** o **Con problemas**: cuántos de sus hosts son efectivos, cuánto de su CPU y su memoria efectivas usan sus hosts, y si sus otros hosts podrían asumir las VM de su host más grande (**Fallo de host**). Su **Requiere atención** incluye sus hosts y las VM de estos, sus pestañas **Hosts ESXi** y **Máquinas virtuales** los listan, y **Alertas del clúster** muestra cuáles de sus tres alertas están activadas.

Una página cuyos datos no se pueden leer lo dice, con **Volver a intentar**, y una lista lo dice en su tabla, con **Actualizar**.

## Opcional — Enviar el syslog de ESXi

Por defecto el agente solo envía métricas, así que la página **Registros** del vCenter queda vacía. Los hosts ESXi (y el propio vCenter) pueden reenviar su syslog a cualquier receptor, y el `otel-collector-config.yaml` incluido tiene un par de receptores `syslog` comentados (TCP y UDP en el puerto 5514, RFC 3164: el formato propio de ESXi), conectados a un pipeline `logs` comentado que marca `vmware.vcenter.name` para que los logs lleguen a tu vCenter.

:::steps
### Activar los receptores

Descomenta los dos receptores `syslog/*` y el pipeline `logs` en `otel-collector-config.yaml`.

### Abrir el puerto

Descomenta el bloque `ports:` en `docker-compose.yml` para que la máquina publique `5514/tcp` y `5514/udp`, y luego ejecuta `docker compose up -d`. Con systemd no hay ningún puerto que publicar, ya que el colector escucha en la propia máquina: ejecuta en su lugar `sudo systemctl restart oneuptime-vmware-agent`. Abre el puerto en el cortafuegos de la máquina para la red de administración de ESXi.

### Apuntar cada host ESXi al agente

En el vSphere Client, selecciona el host, abre _Configure → System → Advanced System Settings_, edita `Syslog.global.logHost` y establécelo en `udp://<agent-host>:5514` (o `tcp://<agent-host>:5514`; separa varios destinos con comas). Luego permite el tráfico saliente en _Configure → System → Firewall → Edit → syslog_. O, en cada host, con `esxcli`:

```bash
esxcli system syslog config set --loghost='udp://<agent-host>:5514'
esxcli system syslog reload
esxcli network firewall ruleset set --ruleset-id=syslog --enabled=true
```

Con PowerCLI, en todo un clúster: `Get-VMHost | Get-AdvancedSetting -Name Syslog.global.logHost | Set-AdvancedSetting -Value 'udp://<agent-host>:5514' -Confirm:$false`.
:::

Un receptor de syslog escucha en un solo transporte, por eso TCP y UDP son dos receptores: deja uno comentado si solo necesitas el otro. Para syslog con TLS (`ssl://`), termina el TLS delante del agente; el propio receptor habla TCP y UDP sin cifrar. La imagen estándar del colector lee el syslog tal cual: no hace falta ninguna imagen personalizada.

## Etiquetar el vCenter con etiquetas del proyecto

Un atributo de recurso que empieza por `oneuptime.label.` se convierte en una etiqueta del proyecto en el vCenter: `oneuptime.label.<dimension>=<value>` es la etiqueta `<dimension>:<value>`. Añade los atributos al procesador `resource` en `otel-collector-config.yaml`, junto a `vmware.vcenter.name`:

```yaml
processors:
  resource:
    attributes:
      # ...existing attributes...
      - key: oneuptime.label.team
        value: platform
        action: upsert
      - key: oneuptime.label.env
        value: production
        action: upsert
```

El colector lee su configuración solo al iniciarse: ejecuta `docker compose restart oneuptime-vmware-agent`, o `sudo systemctl restart oneuptime-vmware-agent` con systemd. El vCenter muestra entonces las etiquetas `team:platform` y `env:production`. Las etiquetas se comparan sin distinguir mayúsculas de minúsculas, así que una etiqueta `Production` existente se reutiliza en lugar de duplicarse, y el agente nunca quita una etiqueta que alguien añadió en OneUptime.

## Supervisar varios vCenters

Un agente lee un vCenter. Para supervisar varios desde la misma máquina, instala cada agente en su propia carpeta, con su propio `.env` y sus propios nombres de contenedor, ya que dos contenedores no pueden compartir nombre:

```bash
INSTALL_DIR=/opt/oneuptime-vmware-agent-vcenter2 bash install.sh
```

El script nombra los contenedores del agente según la carpeta: `oneuptime-vmware-agent-vcenter2` y `oneuptime-vmware-ai-agent-vcenter2`. Para elegirlos tú, establece `VMWARE_AGENT_CONTAINER_NAME` y `VMWARE_AI_AGENT_CONTAINER_NAME` al ejecutarlo. Guarda los nombres en el `.env` de ese agente, así que volver a ejecutar el script para actualizar el agente los conserva, y un agente cuyo `container_name` editaste alguna vez en `docker-compose.yml` conserva ese nombre. Da a cada carpeta un nombre propio: Docker Compose nombra un proyecto solo según su carpeta, así que el script rechaza una carpeta que se llame como otra que ya ejecuta un agente en otro lugar. Con Docker Compose, establece en su lugar los nombres en el `.env` de cada agente.

La unidad de systemd supone `/opt/oneuptime-vmware-agent`: para otra carpeta, guárdala con otro nombre, como `oneuptime-vmware-agent-vcenter2.service`, y cambia su `WorkingDirectory`. Pasa la carpeta al script de diagnóstico con `-d`.

Si el primer agente publica el puerto de [syslog](#opcional-enviar-el-syslog-de-esxi), publica el del segundo en otro, como `5515:5514`, y apunta a él los hosts de ese vCenter. La instalación sin Docker no ejecuta ningún contenedor: allí un segundo agente es una segunda unidad, guardada con otro nombre, cuyos `EnvironmentFile` y `ExecStart` nombran su propia carpeta, y cuyo colector expone sus propias métricas en un puerto distinto de `8890`.

## Ejecutar como servicio de systemd

La instalación con Docker también puede ejecutarse bajo systemd, para que arranque con la máquina y se reinicie cuando falle. Su unidad envuelve Docker Compose y supone que el agente está en `/opt/oneuptime-vmware-agent`, donde lo pone el script de instalación:

```bash
sudo curl -fsSL https://oneuptime.com/install/vmware-agent/systemd/oneuptime-vmware-agent.service -o /etc/systemd/system/oneuptime-vmware-agent.service
sudo systemctl daemon-reload
sudo systemctl enable --now oneuptime-vmware-agent
```

La instalación sin Docker ya es un servicio de systemd, con una unidad propia.

## Actualizar el agente

El agente informa como su **Versión del agente** de la versión del colector que fijan sus archivos. Cuando es más antigua que la versión que fija esta versión de OneUptime, aparece una señal de advertencia a su lado en la página **Vista general** del vCenter. Selecciónala para ver estos comandos. Un agente instalado antes de que sus archivos informaran una versión no muestra ninguna hasta que se actualiza de esta forma.

El colector está fijado en `docker-compose.yml` (o, sin Docker, por la versión que descargaste) y su configuración es un archivo junto a él, así que descargar las imágenes no basta para que el agente avance:

:::tabs
@tab install.sh
Vuelve a ejecutar `install.sh`: reutiliza todos los valores de tu `.env` existente (no se vuelve a preguntar nada), renueva `docker-compose.yml` y `otel-collector-config.yaml`, y vuelve a crear el agente para que el colector lea su nueva configuración. Un agente instalado fuera de `/opt/oneuptime-vmware-agent` necesita su carpeta, `INSTALL_DIR=<folder> bash install.sh`, y conserva sus nombres de contenedor.

```bash
curl -fsSL https://oneuptime.com/install/vmware-agent -o install.sh
bash install.sh
```
@tab Docker Compose
En la carpeta del agente, vuelve a descargar los dos archivos (y vuelve a hacer cualquier cambio que les hicieras), luego descarga las imágenes y vuelve a crear el agente:

```bash
curl -fsSLO https://oneuptime.com/install/vmware-agent/docker-compose.yml
curl -fsSLO https://oneuptime.com/install/vmware-agent/otel-collector-config.yaml
docker compose pull
docker compose up -d --force-recreate
```
@tab systemd
Vuelve a ejecutar los comandos de instalación: descargan la versión que fija este OneUptime con el `otel-collector-config.yaml` y la unidad más recientes, y dejan tu `.env` como está (vuelve a hacer cualquier cambio que hicieras en la configuración). Después reinicia el servicio:

```bash
cd "$(mktemp -d)"
VERSION=0.167.0   # the collector release the agent pins
ARCH=$(uname -m | sed 's/x86_64/amd64/;s/aarch64/arm64/')
curl -fL -o otelcol-contrib.tar.gz \
  https://github.com/open-telemetry/opentelemetry-collector-releases/releases/download/v${VERSION}/otelcol-contrib_${VERSION}_linux_${ARCH}.tar.gz
curl -fsSLO https://oneuptime.com/install/vmware-agent/otel-collector-config.yaml
curl -fsSL -o oneuptime-vmware-agent.service \
  https://oneuptime.com/install/vmware-agent/systemd/oneuptime-vmware-agent-native.service

sudo install -d -m 0755 /opt/oneuptime-vmware-agent
sudo tar --no-same-owner --preserve-permissions -xzf otelcol-contrib.tar.gz -C /opt/oneuptime-vmware-agent otelcol-contrib
sudo install -m 0644 otel-collector-config.yaml /opt/oneuptime-vmware-agent/otel-collector-config.yaml
sudo install -m 0644 oneuptime-vmware-agent.service /etc/systemd/system/oneuptime-vmware-agent.service
sudo systemctl daemon-reload
sudo systemctl restart oneuptime-vmware-agent
```
:::

## Desinstalar el agente

:::tabs
@tab Docker Compose
```bash
cd /opt/oneuptime-vmware-agent
docker compose down
```
@tab systemd
```bash
sudo systemctl disable --now oneuptime-vmware-agent
sudo rm /etc/systemd/system/oneuptime-vmware-agent.service
sudo systemctl daemon-reload
sudo rm -r /opt/oneuptime-vmware-agent
```
:::

Después quita el permiso del usuario `oneuptime` en vCenter si ya no lo necesitas, y el usuario propio del agente de IA si creaste uno.

## Agente de IA

El `docker-compose.yml` del agente también ejecuta el **Agente de IA de VMware**, `oneuptime-vmware-ai-agent` (imagen `oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}`). Mientras OneUptime AI investiga un incidente o una alerta en este vCenter, ejecuta a través de él comandos `govc` de solo lectura — `govc vm.info web-01`, `govc events -n 50 /DC/vm/web-01`, `govc metric.sample -n 12 /DC/vm/web-01 cpu.usage.average` — y, solo si lo permites, aplica correcciones como volver a encender una VM. Se registra como el vCenter llamado `VMWARE_VCENTER_NAME`, igual que el colector, y aparece en la página **IA → Agente de IA** del vCenter en OneUptime.

- **Las investigaciones con IA están activadas por defecto.** En cuanto el agente se conecta, OneUptime AI investiga con él los incidentes y alertas de este vCenter, y la página **Vista general** del vCenter muestra el estado del agente. Para detenerlo, establece `ONEUPTIME_AI_INVESTIGATION=false` donde se ejecuta el agente (**Cambiar** en **Lo que puede hacer la IA**, en la página del agente de IA, muestra cómo), u omite el agente.
- **El rol de vSphere es el límite estricto.** Las investigaciones inician sesión como el usuario **Read-Only** del colector (`VCENTER_USERNAME` / `VCENTER_PASSWORD`), que puede leer y nada más. Las correcciones necesitan un usuario propio del agente de IA cuyo rol pueda encender, apagar y reiniciar VM (`VirtualMachine.Interact.PowerOn`, `PowerOff` y `Reset`), asignado solo en las carpetas que la IA puede corregir y establecido como `ONEUPTIME_AI_VCENTER_USERNAME` / `ONEUPTIME_AI_VCENTER_PASSWORD`.
- Es de **solo lectura** salvo que establezcas `ONEUPTIME_AI_ALLOW_WRITES=true`; `ONEUPTIME_AI_WRITE_TARGETS` (nombres de VM y hosts o rutas del inventario) limita lo que una corrección puede tocar. Nunca cambia la VM que se llama como el host de `VCENTER_ENDPOINT` — normalmente la appliance de vCenter — y solo reconoce la appliance por ese nombre: cuando `VCENTER_ENDPOINT` es una dirección IP, o la VM de la appliance tiene otro nombre, pon esa VM en `ONEUPTIME_AI_PROTECTED_TARGETS`, junto con la VM en la que se ejecuta el agente. `ONEUPTIME_AI_FIXES`, en el mismo `.env`, indica cómo se ejecutan las correcciones — `ask-for-approval` (una persona aprueba cada una), `automatic` o `bypass-approval` — y la página del agente de IA lo muestra en solo lectura ([Lo que puede hacer la IA, fijado por el agente](/docs/ai/infrastructure-ai-agents#lo-que-la-ia-puede-hacer-definido-por-el-agente)).
- Para verificar el certificado de vCenter en lugar de omitir la verificación, monta su CA en el contenedor y establece `VCENTER_CA_FILE`; en un vCenter con varios datacenters, establece `GOVC_DATACENTER`.
- Se ejecuta como UID 1000 sin capabilities y nunca ejecuta operaciones de invitado, snapshots, `esxcli` ni nada que cree o destruya una VM. Elimina el servicio `oneuptime-vmware-ai-agent` de `docker-compose.yml` si no usas OneUptime AI.
- La instalación sin Docker no tiene agente de IA: solo se distribuye como imagen de contenedor. Para añadir uno, ejecútalo con Docker en cualquier máquina que llegue a vCenter — descarga `docker-compose.yml`, escribe junto a él un `.env` con los ajustes de `/opt/oneuptime-vmware-agent/.env`, entre comillas simples como los quiere Docker Compose, e inicia solo el agente de IA con `docker compose up -d oneuptime-vmware-ai-agent` (no el colector, que ya está en marcha).

Qué puede ejecutar, cómo funcionan las correcciones y cómo solucionar sus problemas: [Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents#vmware-vcenter). El README del agente tiene los comandos exactos para el rol de correcciones.

## Solución de problemas

:::details Ejecuta primero el script de diagnóstico
El agente incluye un script, [`troubleshoot.sh`](https://oneuptime.com/install/vmware-agent/troubleshoot.sh), que comprueba toda la cadena: el runtime de contenedores, si vCenter responde y acepta las credenciales, el nombre del vCenter marcado en cada métrica, la forma del token, las propias métricas del colector y si OneUptime acepta la clave de ingesta. Esa última comprobación es la que más importa. OneUptime rechaza una clave incorrecta con `401` (`422` para una clave desactivada o una clave de navegador), y el colector trata ambas como permanentes: descarta el lote y registra un error `Exporting failed`, fácil de pasar por alto mientras el contenedor sigue sano. El script pide `GET <url>/otlp/v1/validate` desde dentro de la red del agente para obtener un `200` (válida) o un `401` (no válida) directos, recurre a `POST /fluentd/v1/logs` en servidores más antiguos y pide `<VCENTER_ENDPOINT>/sdk/vimServiceVersions.xml` de la misma forma, así que los fallos de DNS, cortafuegos y TLS aparecen exactamente como los encuentra el colector.

```bash
curl -fsSL https://oneuptime.com/install/vmware-agent/troubleshoot.sh -o troubleshoot.sh
bash troubleshoot.sh    # add -d <dir> if you installed outside /opt/oneuptime-vmware-agent
```

Termina con un veredicto que nombra la causa más probable.
:::

:::details Instalado sin Docker
El script de diagnóstico necesita Docker. Sin él, el colector se ejecuta en la propia máquina, así que comprueba directamente la misma cadena: el servicio y su log, la API de vCenter en la ruta de red del propio colector, si OneUptime acepta la clave de ingesta (`"valid":true` con `"keyType":"Server"`) y los contadores propios del colector, que sirve en `127.0.0.1:8890` en lugar de `8888` para poder ejecutarse junto a otro colector:

```bash
systemctl status oneuptime-vmware-agent --no-pager
sudo journalctl -u oneuptime-vmware-agent -n 100 --no-pager
curl -sk https://<vcenter-host>/sdk/vimServiceVersions.xml
curl -s -H "x-oneuptime-token: <key>" https://<oneuptime-host>/otlp/v1/validate
curl -s http://127.0.0.1:8890/metrics | grep -E 'otelcol_(receiver_accepted|exporter_sent|exporter_send_failed)_metric_points'
```

El log se lee como el del contenedor, así que se aplican las entradas de abajo. Un servicio que no para de reiniciarse registra el motivo: `Failed with result 'resources'` significa que systemd no puede leer `/opt/oneuptime-vmware-agent/.env`, y `cannot unmarshal the configuration` o `requires positive value` significa que un valor de ese archivo no es uno que el colector acepte. systemd lee `.env` con reglas propias, y las versiones más antiguas (la de RHEL 8, por ejemplo) eliminan una barra invertida incluso dentro de comillas simples: mantén el nombre de usuario y la contraseña entre comillas dobles, escribiendo cada `\` como `\\` y cada `"` como `\"`, la única forma que todas las versiones leen tal como está escrita. Como el colector confía en el almacén de CA de la máquina, puedes mantener activada la verificación TLS: añade el certificado raíz de vCenter (los archivos `.0` de `certs/lin/` en `https://<vcenter>/certs/download.zip`) a `/usr/local/share/ca-certificates/` con un nombre `.crt` y ejecuta `update-ca-certificates` en Debian y Ubuntu, o a `/etc/pki/ca-trust/source/anchors/` y ejecuta `update-ca-trust` en RHEL; después reinicia el servicio.
:::

:::details No aparece ningún vCenter en OneUptime
1. Lee los logs del colector: `docker logs oneuptime-vmware-agent`. Un error de inicio de sesión (`incorrect user name or password`, `InvalidLogin`) significa credenciales incorrectas, `x509: certificate signed by unknown authority` significa que la verificación TLS está activada frente a un certificado autofirmado, `connection refused` o `no such host` significa un `VCENTER_ENDPOINT` incorrecto, y un `401` al exportar significa una clave de ingesta incorrecta.
2. Comprueba que vCenter responde desde la red del agente. La imagen del colector no tiene shell ni curl, así que pregunta desde un contenedor en su red: `docker run --rm --network container:oneuptime-vmware-agent curlimages/curl -sk https://<vcenter-host>/sdk/vimServiceVersions.xml` debería imprimir un documento XML que nombre `urn:vim25`.
3. Comprueba que `VMWARE_VCENTER_NAME` está definido: el vCenter se encuentra por su atributo de recurso `vmware.vcenter.name`.
4. Espera un intervalo de recopilación: no se envía nada hasta que termina el primer recorrido completo del inventario.
:::

:::details El vCenter aparece como desconectado
Un vCenter pasa a desconectado cuando OneUptime no ha recibido nada de él durante 15 minutos; OneUptime lo comprueba cada 5 minutos, y el tiempo en que él mismo no recibía datos no cuenta. Comprueba que el colector se ejecuta, que sus logs no muestran errores de exportación y que una recopilación termina dentro de `VCENTER_COLLECTION_INTERVAL` (consulta la entrada sobre inventarios grandes más abajo). El vCenter vuelve a estar conectado con sus siguientes datos. Un vCenter que una [sonda recopila](/docs/telemetry/vmware-agentless) con menos frecuencia que cada 5 minutos pasa a desconectado solo cuando faltan dos recopilaciones seguidas.
:::

:::details Errores de x509 o TLS
Las appliances de vCenter presentan un certificado emitido por su propia VMCA, en el que no confía ninguna imagen de Docker. O bien establece `VCENTER_INSECURE_SKIP_VERIFY=true` (la opción práctica en una red de administración privada), o bien sustituye el certificado de máquina de vCenter por uno de una CA en la que confíe la imagen del colector. **No** apuntes el endpoint a una URL `http://`: vCenter sirve su API solo por HTTPS.
:::

:::details vCenter rechaza el inicio de sesión (401 o InvalidLogin)
Usa el principal completo — `oneuptime@vsphere.local`, o `DOMAIN\user` / `user@domain.example` para un origen de identidades de Active Directory — y comprueba cómo está escrita la contraseña en `.env`. Docker Compose v2 expande las referencias `$VAR` en los valores sin comillas y entre comillas dobles, y lee un espacio seguido de `#` como el inicio de un comentario, así que una contraseña que contenga `$`, `#`, espacios o comillas debe ir entre comillas simples — `VCENTER_PASSWORD='p@ss$word'` —, que es lo que escribe `install.sh`. Una contraseña que contiene una comilla simple va entre comillas dobles, con cada `$` escrito como `$$` y `"` / `\` escapados con una barra invertida. Una cuenta bloqueada (demasiados intentos fallidos) también rechaza una contraseña correcta: revisa _Administration → Single Sign On → Users and Groups_.
:::

:::details Aparecen hosts pero no VM, datastores ni clústeres (NoPermission)
El rol Read-Only se asignó en el objeto vCenter sin **Propagate to children**, o en un objeto más restringido que la raíz de vCenter. Los objetos que el usuario no puede ver se omiten sin aviso. Corrige el permiso en el objeto vCenter de nivel superior con la propagación activada; la siguiente recopilación llena el inventario.
:::

:::details Todas las VM aparecen apagadas
El estado de encendido de una VM se deduce de los puntos de datos `vcenter.vm.cpu.*` que llegan en la misma recopilación que sus puntos de datos de memoria y disco (consulta [Estado de encendido de las VM](#estado-de-encendido-de-las-vm)). Si cambiaste `sending_queue.batch` y pusiste un `max_size` distinto de cero, un inventario grande se reparte entre varias exportaciones y los puntos de datos de CPU llegan en otra solicitud distinta del resto: vuelve a poner los ajustes de batch incluidos.
:::

:::details Un host muestra No responde o No se informa uso
vCenter no informa de ningún uso de CPU ni de memoria del host, así que no está conectado a vCenter o no está en marcha (consulta [Qué dice el estado de un host](#qué-dice-el-estado-de-un-host)). Ante **No responde**, revisa la gestión fuera de banda del host (iDRAC, iLO o BMC) en busca de un fallo de alimentación o de hardware, y su red de administración, y luego si vSphere HA reinició sus VM. **No se informa uso** significa que su centro de datos ha perdido el contacto con un host y tiene otros apagados o en espera, o que sus recuentos aún no han llegado: la vista **Hosts and Clusters** de vCenter dice cuál es el caso de este host.
:::

:::details Inventarios grandes: recopilaciones lentas, errores de vpxd.stats.maxQueryMetrics
Cada recopilación recorre todo el inventario y hace una consulta de rendimiento por lote de objetos. Para vCenters con miles de VM:

- Sube `VCENTER_COLLECTION_INTERVAL` a `5m` o `10m`. Una recopilación que tarda más que el intervalo se omite, no se solapa, así que un intervalo demasiado corto solo deja huecos.
- El receptor pide hasta `max_query_metrics: 256` entidades por consulta de rendimiento. vCenter lo limita con `vpxd.stats.maxQueryMetrics` (256 por defecto en vCenter 7 y 8). Si un administrador lo bajó, el colector registra `The maximum number of performance metrics per query exceeded`: baja `max_query_metrics` en `otel-collector-config.yaml` para que coincida, o sube el ajuste de vCenter en _vCenter → Configure → Advanced Settings_.
- Vigila la memoria del colector: el `memory_limiter` incluido permite 512 MiB. Si el log dice que el limitador está descartando datos, sube `limit_mib` (y dale más memoria al contenedor).
:::

:::details Supervisar un host ESXi independiente (sin vCenter)
Apunta `VCENTER_ENDPOINT` al propio host (`https://esxi01.example.com`), con un usuario local de ESXi que tenga el rol Read-Only. Se recopila todo lo que sabe un host: el host, sus VM, datastores y pools de recursos. Un host independiente no tiene objeto de datacenter ni de clúster, así que esas páginas quedan vacías, y no tiene API REST de vCenter, así que el script de diagnóstico da la comprobación de credenciales como no concluyente (el log del colector tiene ahí la respuesta).
:::

:::details Las métricas llegan al vCenter equivocado
OneUptime registra un vCenter por su `vmware.vcenter.name`, que el agente toma de `VMWARE_VCENTER_NAME`. Cambiarlo después de los primeros datos crea un segundo vCenter en lugar de renombrar el primero.
:::

:::details Enviar métricas sin el agente
vSphere no tiene un push de OpenTelemetry propio, así que el agente (o cualquier OpenTelemetry Collector con el receptor `vcenter`) es la vía de entrada. Si ya ejecutas colectores, añade el receptor `vcenter` a uno de ellos en lugar de ejecutar este agente: copia el receptor `vcenter` y el procesador `resource` del `otel-collector-config.yaml` incluido a tu propia configuración. El atributo de recurso `vmware.vcenter.name` es lo que registra el vCenter en OneUptime, y las eliminaciones de `service.name` / `service.instance.id` evitan que los datos se archiven bajo un servicio: conserva ambas cosas.
:::

## Próximos pasos

:::cards
- [Monitor de VMware](/docs/monitor/vmware-monitor): Alerta sobre hosts, VM, datastores, clústeres, datacenters y vSAN.
- [VMware sin agente](/docs/telemetry/vmware-agentless): Deja que una sonda recopile el vCenter en su lugar.
- [Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents): Qué puede ejecutar el agente de IA de VMware y cómo funcionan las correcciones.
- [Colector OpenTelemetry en el host](/docs/telemetry/host-otel-collector): La vista del sistema operativo dentro de las VM, o de la máquina del agente.
:::
