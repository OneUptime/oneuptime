# Sondas personalizadas

Una sonda personalizada es un pequeño agente que usted ejecuta dentro de su propia red. Comprueba los monitores a los que la añade, como sitios web internos, API y servidores detrás de su cortafuegos, y envía los resultados a OneUptime. Solo abre conexiones salientes, por HTTPS, así que nada en su red tiene que aceptar conexiones desde Internet. Para elegir entre una sonda, un agente, un colector y un Runner, consulte [¿Cuál uso?](/docs/introduction/which-one#sonda-agente-colector-o-runner).

:::cards
- [Cómo funciona](#cómo-funciona): Qué hace la sonda y cómo sabe OneUptime que está en marcha.
- [Instalar una sonda](#instalar-una-sonda): Crearla en OneUptime, ejecutarla con Docker, Docker Compose o Kubernetes y añadirla a monitores.
- [Variables de entorno](#variables-de-entorno): Cada ajuste que lee la sonda, con su valor predeterminado.
- [Diagnosticar una sonda desconectada](#diagnosticar-una-sonda-desconectada): Encontrar dónde se detienen las solicitudes de la sonda a OneUptime.
:::

## Cómo funciona

```mermaid title="Qué hace una sonda personalizada"
sequenceDiagram
    participant P as Sonda personalizada
    participant O as OneUptime
    P->>O: Estoy en marcha<br/>(cada minuto)
    P->>O: ¿Qué monitores míos<br/>tocan?
    O-->>P: Los monitores que comprobar
    Note over P: Comprueba cada uno<br/>en su red
    P->>O: Enviar los resultados
    Note over O: Actualiza el estado, abre<br/>incidentes o alertas
```

- **La sonda se conecta hacia fuera.** Cada solicitud va de la sonda a `ONEUPTIME_URL` por HTTPS. Nada tiene que llegar a la sonda desde fuera de su red.
- **Solo comprueba sus propios monitores.** La sonda pide a OneUptime los monitores a los que está añadida, comprueba cada uno cuando le toca y devuelve el resultado. OneUptime decide a partir de los resultados si cambia el estado de un monitor.
- **OneUptime vigila que esté en marcha.** Cada solicitud de la sonda cuenta como señal de vida, y la sonda envía al menos una por minuto. Tras unos tres minutos sin ninguna, la sonda muestra **Desconectado** y se avisa a sus propietarios. Una sonda sin propietarios avisa a los Propietarios del proyecto. Para recibir avisos como en cualquier caída, con un solo incidente hasta que vuelva, añada un [monitor de estado de sondas](/docs/monitor/probe-status-monitor): **Monitorizar esta sonda**, en la página de la sonda, crea uno.

## Antes de empezar

- **El plan Growth, en OneUptime Cloud.** Crear una sonda lo requiere. Una instalación autoalojada no tiene límites de plan.
- **Permiso para crear sondas.** Los Propietarios del proyecto, Administradores del proyecto y Miembros del proyecto lo tienen, y también cualquiera cuyo rol le permita crear sondas.
- **Una máquina en la red que quiere supervisar.** Necesita Docker, Docker Compose o Kubernetes, una ruta hasta los servicios que comprobará la sonda y HTTPS saliente hacia `ONEUPTIME_URL`. Outbound HTTPS to the internet is optional: see [When a probe loses its internet access](#when-a-probe-loses-its-internet-access).

## Instalar una sonda

:::steps
### Crear la sonda

Abra **Monitores → Ajustes → Sondas** y haga clic en **Crear Sonda**. Dele un **Nombre** y una **Descripción**: ambos son obligatorios. **Más campos** contiene el **Logotipo de la sonda**, **Añadir a los monitores nuevos**, que hace que cada monitor nuevo empiece con esta sonda seleccionada, y las **Etiquetas**.

On a self-hosted OneUptime, a master admin can create a global probe instead, which every project can use, in the Admin Dashboard under **Settings > Global Probes**. There, **Add to new monitors**, under **More fields**, starts on: new monitors start with the probe selected, except in a project that turned off **Add global probes to new monitors** on this page. To put the probe on the monitors there are already, pick **Add to Existing Monitors** in its menu, which says how many monitors that is before it adds the probe. It adds it to every monitor a probe checks, but not in those projects, and not to a monitor made for a network device, which keeps its device's probe. A monitor someone took the probe off gets it back.

### Copiar su ID y su clave

La sonda necesita su ID y su clave para conectarse. Para copiarlos, abra el menú de la sonda en la tabla **Sondas personalizadas** y elija **Mostrar ID y clave**. Cualquiera que vea la tabla puede copiar el ID de una sonda; su clave solo se muestra a los Propietarios del proyecto y Administradores del proyecto, que ven **Mostrar ID y clave** donde los demás ven **Mostrar ID**.

Los Propietarios del proyecto y Administradores del proyecto también pueden hacer clic en la sonda: la tarjeta **Configura tu sonda personalizada** de su página muestra el comando de Docker con su ID y su clave ya rellenados.

### Ejecutar la sonda

Ejecútela en la máquina elegida, con el ID y la clave de la sonda. Si aloja OneUptime usted mismo, establezca `ONEUPTIME_URL` en la URL de su instalación en lugar de `https://oneuptime.com`.

Cada instancia de OneUptime sirve el script de instalación de su propia versión: el comando siguiente lo descarga desde `https://oneuptime.com`, así que en un OneUptime autoalojado sustitúyelo por tu URL. El script de instalación se guarda primero como `install.sh` para que puedas leerlo antes de ejecutarlo.

:::tabs
@tab Docker
```bash
docker run --name oneuptime-probe --network host --restart unless-stopped \
  -e PROBE_KEY=<probe-key> \
  -e PROBE_ID=<probe-id> \
  -e ONEUPTIME_URL=https://oneuptime.com \
  -e PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false \
  -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```
@tab Docker Compose
```yaml title="docker-compose.yml"
services:
  oneuptime-probe:
    image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
    container_name: oneuptime-probe
    environment:
      - PROBE_KEY=<probe-key>
      - PROBE_ID=<probe-id>
      - ONEUPTIME_URL=https://oneuptime.com
      - PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false
    network_mode: host
    restart: unless-stopped
```

Luego iníciela con `docker compose up -d`.
@tab Kubernetes
Put the probe's key in a Secret first, so that the Deployment does not hold it:

```bash
kubectl create secret generic oneuptime-probe --from-literal=PROBE_KEY=<probe-key>
```

```yaml title="oneuptime-probe.yaml"
apiVersion: apps/v1
kind: Deployment
metadata:
  name: oneuptime-probe
spec:
  selector:
    matchLabels:
      app: oneuptime-probe
  template:
    metadata:
      labels:
        app: oneuptime-probe
    spec:
      enableServiceLinks: false
      containers:
        - name: oneuptime-probe
          image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
          env:
            - name: PROBE_KEY
              valueFrom:
                secretKeyRef:
                  name: oneuptime-probe
                  key: PROBE_KEY
            - name: PROBE_ID
              value: "<probe-id>"
            - name: ONEUPTIME_URL
              value: "https://oneuptime.com"
            - name: PROBE_HOST_IP_ADDRESSES
              valueFrom:
                fieldRef:
                  fieldPath: status.hostIPs
          resources:
            requests:
              memory: 512Mi
            limits:
              memory: 2Gi
          livenessProbe:
            httpGet:
              path: /status/live
              port: 3874
            initialDelaySeconds: 30
            periodSeconds: 15
          readinessProbe:
            httpGet:
              path: /status/ready
              port: 3874
            periodSeconds: 10
```

Luego aplíquela con `kubectl apply -f oneuptime-probe.yaml`.
@tab install.sh
```bash
curl -fsSL https://oneuptime.com/install/probe -o install.sh
ONEUPTIME_URL=https://oneuptime.com \
  PROBE_ID=<probe-id> \
  PROBE_KEY=<probe-key> \
  bash install.sh
```
:::

La red del host (`--network host`, `network_mode: host`) permite a la sonda usar la propia red del host, IPv6 incluido. Lea [Supervisar destinos IPv6](#supervisar-destinos-ipv6) antes de ejecutarla sin la red del host.

Each setup starts the probe again after it crashes and after its host restarts: Docker and Docker Compose with the `unless-stopped` restart policy, which the install script sets too, and Kubernetes with its Deployment. A probe started with an older command, without `--restart`, stays stopped after a reboot: give it the policy with `docker update --restart unless-stopped oneuptime-probe`.

Each setup starts the probe from the image of the release this OneUptime runs, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`, as the install script and the command on the probe's page do, so the probe runs every check OneUptime hands it. These docs name the release of the OneUptime that serves them: on a self-hosted OneUptime, open them there, or copy the command from the probe's page.

Sin red del host, como en el Deployment de Kubernetes de arriba o con Docker en una red bridge, las comprobaciones de la sonda salen de la máquina desde la dirección propia del host, que la sonda no puede ver desde su contenedor. `PROBE_HOST_IP_ADDRESSES` le indica esa dirección, para que [Eventos de seguridad](/docs/telemetry/security-events) reconozca los sondeos, las detecciones y las comprobaciones de monitores de la sonda como su propio trabajo. El Deployment de Kubernetes la toma de `status.hostIPs`, que contiene las dos direcciones de un nodo de doble pila; en Kubernetes anterior a 1.29, use `status.hostIP`. En una red bridge de Docker, indique usted mismo la dirección del host, por ejemplo `-e PROBE_HOST_IP_ADDRESSES=192.168.1.20`.

The Kubernetes Deployment also sets `enableServiceLinks: false`. Otherwise Kubernetes gives the probe a variable for every Service in its namespace, and one called `redis`, `database` or `clickhouse` gives it a value such as `REDIS_PORT=tcp://10.96.12.7:6379` under the name of a OneUptime setting: the probe ignores it and says so in its log. With its 2Gi memory limit, the probe runs one synthetic check at a time: [Synthetic Monitor](/docs/monitor/synthetic-monitor) says what more checks at once need. Kubernetes restarts the probe when `/status/live` stops answering, and counts it ready once `/status/ready` says it has connected to OneUptime.

### Comprobar que se conecta

En uno o dos minutos, el **Estado** de la sonda en la tabla **Sondas personalizadas** dice **Conectado**. Si sigue diciendo **Desconectado**, el registro de la sonda dice por qué: vea [Diagnosticar una sonda desconectada](#diagnosticar-una-sonda-desconectada).

### Comprobar un monitor desde la sonda

Una sonda solo comprueba los monitores a los que está añadida. Un monitor nuevo elige sus sondas en el paso **Sondas e intervalo** de **Crear monitor**. Para un monitor existente, ábralo y vaya a **Configuración → Sondas e intervalo**. La página tiene tres tarjetas:

- **Intervalo de monitoreo**: cada cuánto lo comprueba cada una de las sondas del monitor. Elija un intervalo y se guarda al instante. Los monitores sintéticos, Custom Code y de certificado SSL se ofrecen cada 5 minutos o más; uno que ya tiene un intervalo más corto, o una programación definida por la API, la conserva y la muestra en la lista.
- **Sondas**: haga clic en **Añadir sonda** y elija su sonda personalizada. Para que una sonda deje de comprobar este monitor, desactívela con **Editar** en el menú de la fila, o elimine la fila.
- **Acuerdo de sondas**: cuántas sondas del monitor deben ver el mismo resultado antes de que cambie su estado, escrito en la frase «Cambiar el estado de este monitor cuando ... sondas coincidan». Deje la casilla vacía para todas. Solo participan las sondas activadas y conectadas, así que un número mayor también significa todas. El número se guarda al salir de la casilla o al pulsar **Enter**.

Los monitores que las sondas no comprueban (Manual, Solicitud entrante, Correo entrante, Servidor, Dispositivo de red y los monitores de telemetría) no tienen página Sondas e intervalo.
:::

> [!TIP]
> Una sonda que deba comprobar direcciones privadas, como `http://10.0.0.5/health`, necesita `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true`. Las sondas rechazan las direcciones privadas hasta que usted las permita: vea [Acceso a red privada](/docs/self-hosted/private-network-access). Si no necesitas recepción pasiva de Syslog o flujos en puertos del host, define `PROBE_SYSLOG_RECEIVER_ENABLED=false` y `PROBE_NETFLOW_RECEIVER_ENABLED=false` (o usa el script `/install/probe` de tu servidor, que los desactiva por defecto).

## Actualizar una sonda

A probe runs the release of the image it was started from. To update it, start it again with the same probe ID and key from the image of the release OneUptime runs, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`. The `oneuptime/probe:release` image is always the newest release, which can be newer than a self-hosted OneUptime.

A probe of a server that follows the stable channel can run `oneuptime/probe:stable`, the newest stable release, instead: see [Release channels](/docs/installation/upgrading#release-channels).

:::tabs
@tab Docker
```bash
docker pull oneuptime/probe:{{PROBE_IMAGE_TAG}}
docker rm -f oneuptime-probe
```

Después, vuelva a ejecutar el comando de [Ejecutar la sonda](#ejecutar-la-sonda).
@tab Docker Compose

Set the probe's `image` in `docker-compose.yml` to `oneuptime/probe:{{PROBE_IMAGE_TAG}}`, then:

```bash
docker compose pull oneuptime-probe
docker compose up -d oneuptime-probe
```
@tab Kubernetes
```bash
kubectl set image deployment/oneuptime-probe oneuptime-probe=oneuptime/probe:{{PROBE_IMAGE_TAG}}
```

Write the same image in `oneuptime-probe.yaml`, so that applying the file again keeps it.
@tab install.sh
```bash
./oneuptime-probe/update.sh
```

`update.sh` is in the probe's folder, `./oneuptime-probe` unless you set `ONEUPTIME_PROBE_DIR`. It asks OneUptime which release it runs, starts the probe from that release's image and writes the release into the probe's `.env`. When OneUptime cannot be reached, it changes nothing and says so. For a probe installed before the install script wrote `update.sh`, run `install.sh` again with the same ID and key.

To keep the probe on OneUptime's release with nobody running `update.sh`, set `ONEUPTIME_PROBE_DAILY_UPDATE=true` when you run `install.sh`: it adds `update.sh` to the crontab of the user who runs it, once a day.
:::

La página de la sonda muestra la versión que ejecuta, en **Estado de la sonda**. Una sonda anterior a 17.1.0 no puede generar los códigos de un [secreto de código de un solo uso](/docs/monitor/monitor-secrets#iniciar-sesión-con-un-código-de-un-solo-uso): su página lo indica, y también el formulario de un monitor que comprueba. Lo mismo vale para una sonda demasiado antigua para enviar el cuerpo de solicitud de un monitor de API que sea un array JSON, un único valor o texto.

A probe on a later release than OneUptime, such as one started from `oneuptime/probe:release` before a self-hosted OneUptime was upgraded to it, says so on its page too, with the image of OneUptime's release to start it from.

Cuando una sonda se queda una versión principal o más por detrás de OneUptime, sus propietarios reciben un aviso una vez, con lo que le falta y un enlace a esta sección; una sonda sin propietarios avisa a los Propietarios del proyecto. Solo se les vuelve a avisar cuando se queda por detrás de una versión principal posterior, o cuando vuelve a quedarse atrás después de actualizarse. Cada persona elige cómo se entera con **Sonda una versión principal atrás**, en **Ajustes de usuario → Ajustes de notificaciones**: al principio, por correo electrónico. Una sonda que solo va por detrás en versiones secundarias lo indica en su página, y no se avisa a nadie.

## Qué envía una sonda cuando se comunica

Every request the probe sends carries its ID and key, the release it runs and what it can do, and once a minute it checks in with the addresses it knows itself by and what went wrong on it since its last check-in. Nothing else about your network is sent, beyond the results of its checks and what its warnings and errors say.

| Campo | Se envía | Qué hace OneUptime con él |
| --- | --- | --- |
| `probeVersion` | Con cada solicitud | Guarda la versión que ejecuta la sonda. Su página y **Sondas personalizadas** indican cuándo es más antigua que OneUptime, y sus propietarios reciben un aviso una vez cuando se queda una versión principal atrás. |
| `probeCapabilities` | Con cada solicitud | Da a la sonda solo el trabajo que sabe hacer. Una comprobación que necesita una sonda más reciente falla, con una frase que dice que hay que actualizarla. |
| `probeInterfaceAddresses` | Una vez por minuto | Guarda las direcciones de las interfaces de red de la sonda, y las que le da `PROBE_HOST_IP_ADDRESSES`. [Eventos de seguridad](/docs/telemetry/security-events) reconoce por ellas los sondeos, las detecciones y las comprobaciones de monitores propios de la sonda en sus flujos de red, y la lista de bloqueo nunca las bloquea. Se dejan fuera las direcciones de loopback, link-local y multicast. |
| `recentProblems` | With a check-in, when there is something new | Keeps for 24 hours, in Valkey only, the warnings and errors the probe logged (the last 50 at most), each time it could not reach OneUptime, and the settings it printed at startup, sent once and then every hour. Keys and passwords are hidden, as in its log. Its page shows them under **Recent Problems** and **Startup Settings** to Project Owners and Project Admins. Not sent when the probe was started with `PROBE_SEND_RECENT_LOGS=false`. |

OneUptime guarda también la dirección desde la que se comunica la sonda, tal como la ve: el NAT de su red, si lo tiene. La página de la sonda muestra ambas en **Estado de la sonda**, como **Dirección de comunicación** y **Direcciones de las interfaces**, a quien pueda leer la sonda, y ninguna de las dos para una sonda que aún no se ha comunicado.

Lo que una sonda dice de sus propias direcciones es su palabra, y cualquiera que tenga su clave podría decir cualquier dirección. Por eso Eventos de seguridad nunca aparta tráfico solo por su dirección: cada host y cada puerto alcanzados deben ser también de los que la sonda debe alcanzar, y todo lo que va más allá se notifica, nombrando la sonda.

## Conectarse a través de un proxy

Si la sonda tiene que pasar por un proxy para llegar a OneUptime o a los sitios que comprueba, dele la dirección del proxy:

| Variable | Qué hace |
| --- | --- |
| `HTTPS_PROXY_URL` | El proxy para direcciones HTTPS, entre ellas OneUptime y la mayoría de los sitios. |
| `HTTP_PROXY_URL` | El proxy para direcciones HTTP sin cifrar. |
| `NO_PROXY` | Hosts a los que la sonda llega directamente, separados por comas. |

Escriba la dirección de un proxy como `http://proxy.example.com:8080`, o `http://username:password@proxy.example.com:8080` cuando pida usuario y contraseña. La mayoría de los proxies atienden ambos tipos de dirección, así que establezca ambas variables en la misma URL.

:::tabs
@tab Docker
```bash
docker run --name oneuptime-probe --network host --restart unless-stopped \
  -e PROBE_KEY=<probe-key> \
  -e PROBE_ID=<probe-id> \
  -e ONEUPTIME_URL=https://oneuptime.com \
  -e PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false \
  -e HTTP_PROXY_URL=http://proxy.example.com:8080 \
  -e HTTPS_PROXY_URL=http://proxy.example.com:8080 \
  -e NO_PROXY=localhost,.internal.example.com \
  -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```
@tab Docker Compose
```yaml title="docker-compose.yml"
services:
  oneuptime-probe:
    image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
    container_name: oneuptime-probe
    environment:
      - PROBE_KEY=<probe-key>
      - PROBE_ID=<probe-id>
      - ONEUPTIME_URL=https://oneuptime.com
      - PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false
      - HTTP_PROXY_URL=http://proxy.example.com:8080
      - HTTPS_PROXY_URL=http://proxy.example.com:8080
      - NO_PROXY=localhost,.internal.example.com
    network_mode: host
    restart: unless-stopped
```
@tab Kubernetes
```yaml title="oneuptime-probe.yaml"
apiVersion: apps/v1
kind: Deployment
metadata:
  name: oneuptime-probe
spec:
  selector:
    matchLabels:
      app: oneuptime-probe
  template:
    metadata:
      labels:
        app: oneuptime-probe
    spec:
      enableServiceLinks: false
      containers:
        - name: oneuptime-probe
          image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
          env:
            - name: PROBE_KEY
              valueFrom:
                secretKeyRef:
                  name: oneuptime-probe
                  key: PROBE_KEY
            - name: PROBE_ID
              value: "<probe-id>"
            - name: ONEUPTIME_URL
              value: "https://oneuptime.com"
            - name: HTTP_PROXY_URL
              value: "http://proxy.example.com:8080"
            - name: HTTPS_PROXY_URL
              value: "http://proxy.example.com:8080"
            - name: NO_PROXY
              value: "localhost,.internal.example.com"
            - name: PROBE_HOST_IP_ADDRESSES
              valueFrom:
                fieldRef:
                  fieldPath: status.hostIPs
          resources:
            requests:
              memory: 512Mi
            limits:
              memory: 2Gi
          livenessProbe:
            httpGet:
              path: /status/live
              port: 3874
            initialDelaySeconds: 30
            periodSeconds: 15
          readinessProbe:
            httpGet:
              path: /status/ready
              port: 3874
            periodSeconds: 10
```
:::

Lo que pasa por el proxy:

- **Las propias solicitudes de la sonda a OneUptime.**
- **Las comprobaciones HTTP de los monitores**: monitores Website, API, Página de estado externa, Custom Code, de certificado SSL, sintéticos y de dominio. Los monitores de certificado SSL y sintéticos usan `HTTPS_PROXY_URL`, o `HTTP_PROXY_URL` cuando solo esa está definida.
- **No las demás comprobaciones.** Ping, Port, DNS, SNMP y las demás comprobaciones que no son HTTP se conectan directamente.

A `NO_PROXY` entry is a host name (`api.internal`), a domain with a leading dot or `*.` for every name under it (`.internal.example.com`), either of them with a `:port`, an address (`10.0.0.5`, `fd00::5`), an address range (`10.0.0.0/8`, `fd00::/8`), or `*` for everything. A range matches a monitor whose URL holds an address in it, not a host name that resolves into it: list such names too. Every monitor reads the list the same way, and the probe logs a warning at startup for each entry it cannot read, which it ignores. The lowercase names `http_proxy`, `https_proxy` and `no_proxy`, and `HTTP_PROXY` and `HTTPS_PROXY`, work too.

## Supervisar destinos IPv6

Una sonda solo puede supervisar un destino IPv6 si su propia red tiene IPv6:

- **Docker con `--network host`, o Compose con `network_mode: host`** (las configuraciones de arriba): la sonda comparte la red del host, así que tiene IPv6 exactamente cuando el host lo tiene.
- **Una red bridge de Docker** (lo que obtiene sin la red del host): sin IPv6, salvo que IPv6 esté activado para esa red (vea más abajo).
- **Kubernetes**: los pods solo tienen IPv6 en un clúster de doble pila o solo IPv6.

Para comprobarlo, haga ping a una dirección IPv6 pública desde dentro de la sonda:

:::tabs
@tab Docker
```bash
docker exec oneuptime-probe ping -6 -c 1 2001:4860:4860::8888
```
@tab Kubernetes
```bash
kubectl exec deploy/oneuptime-probe -- ping -6 -c 1 2001:4860:4860::8888
```
:::

`1 received` significa que la sonda puede llegar a destinos IPv6. Si la sonda no tiene IPv6 utilizable, `ping` falla al instante y el error dice por qué:

| Error | Qué significa |
| --- | --- |
| `Network is unreachable` | La red de la sonda no tiene ruta IPv6: una red bridge de Docker sin IPv6, un clúster de Kubernetes solo IPv4, o un host sin conectividad IPv6. |
| `Cannot assign requested address` | IPv6 está desactivado en el espacio de nombres de red de la sonda. Compruebe `net.ipv6.conf.all.disable_ipv6` y `net.ipv6.conf.lo.disable_ipv6`: `cat /proc/sys/net/ipv6/conf/all/disable_ipv6` dentro de la sonda imprime `1` cuando está desactivado. Con la red del host, son los ajustes del host. |
| `Address family not supported by protocol` | El kernel arrancó con `ipv6.disable=1`, así que la máquina no tiene IPv6 en absoluto. Quítelo de la línea de comandos del kernel y reinicie, o ejecute la sonda en otra máquina. |

En cada caso no se envió nada al destino, así que la sonda no puede saber si está activo. La comprobación falla igualmente, pero el motivo del fallo de un monitor Ping nombra a la sonda en lugar de decir que el destino no respondió:

```text
This probe cannot send IPv6 traffic (ping6: connect: Cannot assign requested address), so 2001:db8::1 was never contacted. The probe has no usable IPv6 address or route; this says nothing about whether 2001:db8::1 is up. Monitor IPv6 destinations from a probe that has IPv6 connectivity.
```

La ruta de red registrada con el fallo dice `Traceroute could not run: this probe cannot send IPv6 traffic (...)`. Arregle la red de la sonda, o mueva el monitor a una sonda que tenga IPv6.

### IPv6 sin la red del host

Si no puede usar la red del host, conecte la sonda a una red de Docker con IPv6 activado. El propio host sigue necesitando IPv6.

```bash
docker network create --ipv6 oneuptime-probe-ipv6
docker run --name oneuptime-probe --network oneuptime-probe-ipv6 --restart unless-stopped -e PROBE_KEY=<probe-key> -e PROBE_ID=<probe-id> -e ONEUPTIME_URL=https://oneuptime.com -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```

Docker Engine 27 y posteriores eligen una subred IPv6 para la red y enmascaran el IPv6 saliente de la sonda tras la dirección del host. Las versiones anteriores necesitan una subred IPv6 explícita (por ejemplo `docker network create --ipv6 --subnet fd00:0:0:1::/64 oneuptime-probe-ipv6`) y `"ip6tables": true` con `"experimental": true` en `/etc/docker/daemon.json`. Con Docker Compose, quite `network_mode: host` y establezca `enable_ipv6: true` en la red de la sonda.

## Búsquedas de nombres NetBIOS en los escaneos de descubrimiento

Un [escaneo de descubrimiento de red](/docs/monitor/network-device-monitor) con **Buscar nombres de Windows (NetBIOS)** activado envía desde la sonda consultas de nombre NetBIOS (NBSTAT) a cada host que no tiene nombre de sistema SNMP. Para los escaneos que lo usan, permita este tráfico:

- **Qué hosts se consultan:** los hosts descubiertos que no tienen ni nombre de sistema SNMP ni nombre de DNS inverso (PTR), y solo en direcciones privadas (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`) o de NAT de nivel de operador (`100.64.0.0/10`). Las direcciones públicas nunca se consultan, y un host cuya búsqueda de DNS inverso desde la sonda devolvió un nombre nunca recibe una consulta. Un host cuya búsqueda falló, agotó el tiempo o se omitió al acabarse el presupuesto de tiempo de las búsquedas aún puede consultarse, aunque tenga un registro PTR.
- **Saliente:** UDP desde un puerto de origen efímero (aleatorio y alto) de la sonda hacia el puerto UDP 137 de esos hosts. Los ajustes de proxy de arriba no se le aplican.
- **Entrante:** las respuestas, desde el puerto UDP 137 de cada host hacia ese puerto efímero. Un cortafuegos con estado las permite automáticamente. Sin ellas, los hosts siguen nombrándose por su dirección IP.

La búsqueda no necesita ninguna capacidad adicional del contenedor y funciona desde la red de pods de Kubernetes. Consulta como máximo 2.000 hosts por escaneo (`PROBE_DISCOVERY_NETBIOS_MAX_HOSTS` lo eleva a 4.000), envía una consulta más a cada host que no responde, espacia las consultas a unas 100 por segundo y se detiene en un límite de tiempo calculado para ese trabajo - unos 54 segundos para una búsqueda completa de 2.000 hosts, y nunca más de dos minutos. Las sondas globales nunca envían consultas NetBIOS, diga lo que diga el escaneo, así que ejecute desde una sonda personalizada los escaneos que necesiten nombres NetBIOS. La opción está activada en los escaneos nuevos. Las consultas NBSTAT a muchos hosts pueden disparar reglas de detección de intrusiones, así que desactívela en los escaneos de redes donde eso importe, o avise antes a su equipo de seguridad.

## Variables de entorno

La sonda lee sus ajustes de su entorno al arrancar: cambie uno y reinicie la sonda. Un número que la sonda no puede leer, o uno fuera del rango que admite una variable, se ignora y se usa el valor predeterminado; los límites de captura de paquetes se ajustan a su rango en su lugar.

### Obligatorias

| Variable | Qué es |
| --- | --- |
| `PROBE_KEY` | La clave de la sonda, de **Mostrar ID y clave**. Sin ella, la sonda se detiene al arrancar. |
| `PROBE_ID` | El ID de la sonda, de **Mostrar ID y clave**. Sin él, la sonda se detiene al arrancar. |
| `ONEUPTIME_URL` | Dónde está OneUptime: `https://oneuptime.com`, o la URL de su propia instalación. Sin ella, la sonda se detiene al arrancar. |

### Comprobación de monitores

| Variable | Predeterminado | Qué hace |
| --- | --- | --- |
| `PROBE_MONITORING_WORKERS` | `10` | Cuántos lotes de monitores comprueba la sonda a la vez. |
| `PROBE_MONITOR_FETCH_LIMIT` | `50` | Cuántos monitores hay en un lote. |
| `PROBE_MONITOR_RETRY_LIMIT` | `3` | Reintentos tras el primer intento de una comprobación fallida, que se usan cuando un paso no fija su propio número, así que hasta 4 intentos. `0` desactiva los reintentos. |
| `PROBE_MONITOR_CHECK_TIMEOUT_IN_MS` | `900000` | Plazo para comprobar un monitor, tras el cual la comprobación se abandona y se reintenta en el siguiente ciclo. El valor predeterminado crece cuando se sube el tiempo límite de los scripts sintéticos, para que un script nunca se corte. |
| `PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Tiempo límite de los scripts de los monitores sintéticos, en milisegundos. |
| `PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED` | `false` | Establézcala en `true` para ejecutar Chromium, en los monitores sintéticos, dentro de su propio sandbox. Actívela solo cuando el contenedor de la sonda se ejecute con un perfil seccomp que permita el sandbox, como el de Playwright: sin uno, Chromium no puede arrancar. Mientras esté desactivada, la sonda registra una advertencia al arrancar. |
| `PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE` | `16` | Máximo de ejecuciones de monitores sintéticos esperando un espacio de navegador en esta sonda antes de dejar de reclamar más, mínimo 1. Por defecto es cuatro veces la concurrencia sintética de la sonda (al menos 4). |
| `PROBE_CUSTOM_CODE_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Tiempo límite de los scripts de los monitores Custom Code, en milisegundos. |
| `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` | `false` | Establézcala en `true` para que los monitores Website, API, Página de estado externa y Custom Code de esta sonda puedan llegar a direcciones privadas. Vea [Acceso a red privada](/docs/self-hosted/private-network-access). |
| `PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED` | `true` | Los monitores Certificado SSL, Website y API de esta sonda preguntan al emisor de un certificado si lo ha revocado, como hacen los navegadores. Establézcala en `false` para dejar de preguntar, por ejemplo en una sonda sin acceso a internet. Un emisor al que la sonda no llega nunca se toma como una revocación: la sonda espera unos segundos a cada respondedor al que no llega, más o menos una vez cada 5 minutos. Vea [Monitor de certificado SSL](/docs/monitor/ssl-certificate-monitor). |
| `PROBE_CRL_CACHE_MAX_MB` | `64` | Memoria, en megabytes, en la que esta sonda guarda las listas de revocación de certificados (CRL), mínimo 1. Cada CRL se guarda hasta la próxima actualización de su emisor, una hora como máximo, y después solo se vuelve a descargar si ha cambiado. Si las CRL que usan sus monitores no caben, la sonda descarga algunas antes de tiempo y registra una advertencia como máximo una vez por hora. |
| `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` | `25` | Cuántos dispositivos de red consulta la sonda a la vez. Auméntela para una sonda que consulta muchos dispositivos. |
| `PROBE_MAX_CONCURRENT_TRACEROUTES` | `8` | Máximo de traceroutes que la sonda ejecuta a la vez tras comprobaciones fallidas de monitores de red, de 1 a 64. |
| `PROBE_HOLD_RESULTS_WHEN_OFFLINE` | `true` | Set to `false` to report every failed check of a public address while the probe has lost the internet access it had, instead of holding its result until the probe is back. See [When a probe loses its internet access](#when-a-probe-loses-its-internet-access). |

Los límites dentro de los que se ejecuta un monitor sintético (cuántos a la vez, su memoria y su disco) están en la página [Monitor sintético](/docs/monitor/synthetic-monitor).

### Comunicación con OneUptime

| Variable | Predeterminado | Qué hace |
| --- | --- | --- |
| `HTTP_PROXY_URL`, `HTTPS_PROXY_URL`, `NO_PROXY` | ninguno | Los ajustes del proxy: vea [Conectarse a través de un proxy](#conectarse-a-través-de-un-proxy). |
| `PROBE_API_REQUEST_TIMEOUT_IN_MS` | `45000` | Plazo de cada solicitud que la sonda envía a OneUptime. |
| `PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS` | `10000` | Registrar una advertencia para las solicitudes a OneUptime más lentas que esto. |
| `PROBE_HOST_IP_ADDRESSES` | ninguno | Las direcciones IP del host, separadas por comas, para una sonda sin red del host: se enumeran junto a las de la sonda cada vez que se comunica. Vea [Ejecutar la sonda](#ejecutar-la-sonda). |
| `PROBE_INGEST_BATCH_SIZE` | `50` | Número máximo de resultados de comprobación que la sonda agrupa en una solicitud por lotes a OneUptime, de 1 a 200. |
| `PROBE_INGEST_FLUSH_INTERVAL_MS` | `300` | Espera máxima en milisegundos antes de que la sonda envíe un lote parcial de resultados, de 0 a 10000. |
| `PROBE_INGEST_MAX_QUEUE_SIZE` | `2000` | Número máximo de resultados sin enviar almacenados en memoria mientras OneUptime está ocupado, de 1 a 50000. |
| `PROBE_NETWORK_DEVICE_INGEST_BATCH_SIZE` | `25` | Número máximo de resultados de sondeo de dispositivos de red que la sonda agrupa en una solicitud por lotes a OneUptime, de 1 a 100. |
| `PROBE_NETWORK_DEVICE_INGEST_FLUSH_INTERVAL_MS` | `500` | Espera máxima en milisegundos antes de que la sonda envíe un lote parcial de resultados de dispositivos de red, de 0 a 10000. |
| `PROBE_NETWORK_DEVICE_INGEST_MAX_QUEUE_SIZE` | `1000` | Número máximo de resultados de dispositivos de red sin enviar almacenados en memoria mientras OneUptime está ocupado, de 1 a 20000. |
| `PROBE_SEND_RECENT_LOGS` | `true` | Set to `false` to send none of the warnings and errors the probe logs, the times it could not reach OneUptime, or its startup settings with its check-ins: they stay in its own log. See [What a probe sends when it checks in](#qué-envía-una-sonda-cuando-se-comunica). |

### Descubrimiento de red

| Variable | Predeterminado | Qué hace |
| --- | --- | --- |
| `PROBE_DISCOVERY_SCAN_TIMEOUT_IN_MS` | `5400000` (90 minutos) | Plazo de un barrido de descubrimiento de red, tras el cual se abandona y el escaneo se informa como fallido. |
| `PROBE_DISCOVERY_PROGRESS_INTERVAL_IN_MS` | `30000` | Cada cuánto sube un barrido de descubrimiento en curso los hosts que lleva encontrados, para que un escaneo largo muestre su avance y sus dispositivos puedan importarse antes de que termine. Mínimo `5000`. |
| `PROBE_DISCOVERY_SCAN_CONCURRENCY` | `0` | Número fijo de direcciones que un barrido de descubrimiento sondea a la vez. Déjela sin definir (o en `0`) para calcularlo a partir del objetivo del escaneo, que es lo que quiere salvo que el contenedor de la sonda sea inusualmente pequeño o inusualmente grande. |
| `PROBE_DISCOVERY_REVERSE_DNS_BUDGET_IN_MS` | `0` | Límite de tiempo, en milisegundos, para buscar los nombres de DNS inverso (PTR) de los hosts que encontró un barrido. Vea más abajo. |
| `PROBE_DISCOVERY_NETBIOS_MAX_HOSTS` | `0` | Cuántos hosts puede consultar la búsqueda NetBIOS de un escaneo. Vea más abajo. |
| `PROBE_DISCOVERY_MAX_CONCURRENT_SCANS` | `4` | Máximo de escaneos de descubrimiento independientes en ejecución a la vez en esta sonda, de 1 a 16. Vea más abajo. |

`PROBE_DISCOVERY_REVERSE_DNS_BUDGET_IN_MS`: déjela sin definir (o en `0`) para calcular el límite a partir del número de hosts: 60 segundos hasta unos 860 hosts, creciendo hasta 10 minutos como máximo. Puede establecerla de 1000 a 1200000. Los hosts a los que las búsquedas no llegan a tiempo no obtienen nombre de DNS inverso (aparecen por su dirección IP salvo que SNMP o NetBIOS los nombre), y el mensaje de estado del escaneo dice cuántos se perdieron. Una búsqueda que agota el tiempo o falla se reintenta una vez mientras dure el límite, preguntando a cada uno de los servidores de nombres de la sonda por turno. Súbala para una red grande detrás de un servidor DNS lento.

`PROBE_DISCOVERY_NETBIOS_MAX_HOSTS`: en los escaneos con nombres NetBIOS activados, la búsqueda consulta cada host sin nombre de sistema SNMP, primero los que no tienen nombre de DNS inverso. Déjela sin definir (o en `0`) para mantener el tope integrado de 2.000; puede establecerla de 1 a 4000. Los hosts por encima del tope no se consultan, y el mensaje de estado del escaneo dice cuántos. Subirla también alarga la búsqueda (su límite de tiempo se calcula a partir de ella: unos 104 segundos con 4.000 hosts) y pone más datagramas NBSTAT en la red, que vigilan las reglas de detección de intrusiones.

`PROBE_DISCOVERY_MAX_CONCURRENT_SCANS`: la sonda busca otro escaneo pendiente cada minuto mientras tenga capacidad, para que un escaneo largo no bloquee a todos los demás. Cuando todos los huecos están ocupados, los escaneos adicionales quedan pendientes hasta que se libere uno. Cada escaneo tiene su propia concurrencia de hosts, así que el uso de recursos crece con ambos ajustes; baje cualquiera de los dos límites en contenedores pequeños. Establézcala en 1 para ejecutar los escaneos de uno en uno.

Actualice el servidor de OneUptime antes de actualizar las sondas personalizadas para usar el descubrimiento concurrente. El servidor debe poder excluir los escaneos que la sonda aún está ejecutando, para que editar un escaneo en curso ponga en cola su nueva configuración de forma segura. Al conectar una sonda actualizada a un servidor más antiguo, establezca `PROBE_DISCOVERY_MAX_CONCURRENT_SCANS=1` hasta que se actualice el servidor.

### Captura de paquetes

| Variable | Predeterminado | Qué hace |
| --- | --- | --- |
| `PROBE_PACKET_CAPTURE_ENABLED` | desactivada | Establézcala en `true` para que las personas con el permiso inicien capturas de paquetes en esta sonda desde el panel. Las capturas necesitan además la red del host y la capacidad `NET_RAW`. Vea [Captura de paquetes](/docs/probe/packet-capture). |
| `PROBE_PACKET_CAPTURE_MAX_DURATION_IN_SECONDS` | `1800` | La captura de paquetes más larga que ejecuta esta sonda, de 5 a 1800. |
| `PROBE_PACKET_CAPTURE_MAX_FILE_SIZE_IN_MB` | `25` | El archivo de captura más grande que crea esta sonda, de 1 a 25. |

### Dónde escucha la sonda

Una sonda solo abre conexiones salientes, salvo que active un escuchador o mantenga uno que viene activado por defecto:

| Escuchador | Ajuste | Predeterminado | Más información |
| --- | --- | --- | --- |
| Solicitudes entrantes y heartbeats | `PROBE_INGRESS_PORT` | Desactivado | [Ingress de solicitudes entrantes](/docs/probe/incoming-request-ingress) |
| Traps SNMP | `PROBE_SNMP_TRAP_RECEIVER_ENABLED` | Activado, UDP 162 | [Monitor de dispositivos de red](/docs/monitor/network-device-monitor) |
| Syslog | `PROBE_SYSLOG_RECEIVER_ENABLED` | Activado, UDP y TCP 5140 | [Eventos de red](/docs/monitor/network-events) |
| NetFlow, IPFIX y sFlow | `PROBE_NETFLOW_RECEIVER_ENABLED` | Activado, UDP 2055, 4739 y 6343 | [Tráfico de red](/docs/monitor/network-traffic) |
| Comprobaciones de salud | `PORT` | Activado, TCP 3874 | `/status/live` y `/status/ready` |

Dentro de un contenedor, un puerto solo es accesible desde otras máquinas con la red del host o si lo publica.

El receptor de syslog reenvía como máximo `PROBE_SYSLOG_RATE_LIMIT_PER_MINUTE` mensajes por minuto, `600` de forma predeterminada. Pasado ese límite sigue reenviando los mensajes que lee como eventos de red, hasta otros tantos, descarta el resto y registra cuántos descartó.

`PROBE_NAME` y `PROBE_DESCRIPTION` solo los leen las sondas que se registran a sí mismas con `REGISTER_PROBE_KEY`, como las sondas que una instalación autoalojada ejecuta para todos los proyectos. Una sonda personalizada toma su nombre y su descripción del panel.

## Solución de problemas

### Diagnosticar una sonda desconectada

Una sonda se marca como `Disconnected` cuando sus solicitudes a OneUptime dejan de tener éxito. El registro de la sonda dice dónde se atascó cada solicitud fallida, así que rara vez tendrá que adivinar.

Once the probe reaches OneUptime again, you can read the same on its page, without a shell on its host. **Recent Problems** says from when to when it could not reach OneUptime, how many requests failed, where they stalled and how its connectivity self-test went, and lists the warnings and errors it logged. **Startup Settings** shows the environment block it printed at startup. Both are shown to Project Owners and Project Admins, for 24 hours; a global probe's are under **OneUptime Health > Global Probes** in the Admin Dashboard. While the probe cannot reach OneUptime it can send nothing, so read its log.

:::steps
#### Leer el bloque de entorno que se imprime al arrancar

Every probe prints one JSON block at boot with the OneUptime URL it is using, its request deadline, its proxy settings, the DNS resolvers it inherited, the Node/OS version, and whether TLS verification has been disabled. Its page shows it under **Startup Settings**. Include this block whenever you report a problem.

#### Encontrar el informe de fallo

Cada solicitud fallida a OneUptime registra un bloque con `stalledAt` y `whatThisMeans`. `stalledAt` es la fase que la solicitud nunca superó:

| `stalledAt` | Qué significa |
| --- | --- |
| `SocketAssignment` | Nada salió de la máquina. El grupo de sockets estaba saturado, o un proxy configurado nunca completó su túnel CONNECT. |
| `TcpConnect` | La máquina envió SYN y no recibió nada: un cortafuegos o un dispositivo de seguridad descarta paquetes, o el host es inalcanzable. |
| `TlsHandshake` | TCP se conectó, TLS nunca terminó. Normalmente un equipo intermedio que inspecciona TLS. |
| `RequestSend` | Conectado, pero la solicitud nunca se escribió entera: el otro extremo dejó de leer. |
| `WaitingForServerResponse` | La solicitud se entregó y el servidor no devolvió nada. **La red de la sonda está bien**: revise el servidor de OneUptime, su balanceador de carga y su proxy inverso. |
| `ResponseBody` | El servidor empezó a responder y se detuvo a mitad. |
| `Unknown` | La sonda no pudo saber dónde se detuvo la solicitud. Lo siguiente que debe leer es la autoprueba de conectividad, más abajo. |

El mismo bloque también informa de `deadlineOverrunInMs`. Si un plazo de 45000ms tardó mucho más de 45000ms de tiempo real, el propio proceso de la sonda estaba bloqueado: revise `probeProcess.eventLoopMaxDriftInMs` en el bloque antes de investigar la red.

#### Leer la autoprueba de conectividad

Tras tres fallos consecutivos, la sonda prueba el mismo servidor capa por capa (DNS, luego TCP, luego TLS y luego una ida y vuelta HTTP real) y registra cada etapa con su duración. La primera etapa que falla es su respuesta. Cuando hay un proxy configurado, la sonda prueba el salto hasta el proxy, porque es el único salto que realmente hace. La prueba se ejecuta como mucho una vez cada cinco minutos.

#### Vigilar las solicitudes lentas antes de que fallen

Las solicitudes que tienen éxito pero tardan más de `PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS` se registran con su duración. Una sonda que empieza a registrar solicitudes de 20 segundos va camino de superar el plazo de 45 segundos.
:::

En el lado del servidor de OneUptime, una solicitud de sonda que se responde despacio, o que la sonda abandonó antes de que se enviara una respuesta, también se registra, con el id de la sonda. Esos dos registros juntos dicen en qué lado de la conexión está el fallo.

### Una sonda va con retraso

Una sonda está **Con retraso** cuando sus monitores esperan más de un minuto después de su hora de comprobación, por lo que se comprueban con menos frecuencia de la configurada. Su **Estado** en la tabla **Sondas personalizadas** indica entonces cuánto retraso lleva, por ejemplo 15 minutos: lo que ha esperado, después de su hora de comprobación, el monitor que más tiempo lleva esperando. Su página indica lo mismo, y desde cuándo, en **Comprobaciones de monitores**. Para las sondas que un OneUptime autoalojado ejecuta por sí mismo, también lo indica Estado de OneUptime en el Panel de administración, con cuánto retraso y desde cuándo. Lo mismo ocurre con los dispositivos de red que sondea: cuando esperan más de un minuto después de su hora de sondeo, su **Estado** también muestra **Con retraso**, y su página muestra **Sondeos de dispositivos de red** con cuánto retraso y desde cuándo. Un dispositivo que espera su turno conserva entonces el estado de sus monitores en lugar de pasar a desconectado, y se avisa una vez a los propietarios de la sonda: consulta [Monitor de dispositivos de red](/docs/monitor/network-device-monitor#un-dispositivo-cada-vez). Se avisa a los administradores maestros cuando una sonda global se retrasa, y un [monitor de estado de sondas](/docs/monitor/probe-status-monitor) puede crear una alerta cuando una de las tuyas se retrasa.

Una sonda también puede retrasarse porque OneUptime no le está dando su trabajo: las réplicas de App de OneUptime rechazan la mayoría de las solicitudes de trabajo de las sondas por falta de capacidad, y todas las sondas se retrasan a la vez. Su página lo indica entonces, y desde cuándo, en lugar de qué cambiar en la sonda. No hay que cambiar nada en la sonda, y se pondrá al día en cuanto OneUptime vuelva a repartir el trabajo. En un OneUptime autoalojado, Estado de OneUptime en el Panel de administración nombra esas réplicas de App y dice qué hacer, empezando por reiniciarlas. Se avisa a los administradores maestros con sus [Avisos de caídas](/docs/emails/email-providers#recibir-un-aviso-cuando-el-correo-o-las-sondas-se-detienen), y cada una de esas réplicas escribe una línea `Probe alarm:` en su registro.

Una sonda comprueba hasta `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` monitores a la vez, 10 con su configuración predeterminada, y pide más en cuanto tiene sitio. Pide sus monitores en el mismo momento de cada minuto, y cuando atender lo pendiente se alarga hasta el minuto siguiente, a partir de entonces los pide antes dentro del minuto, para que sus monitores se sigan comprobando cada minuto. Se retrasa cuando hay más monitores pendientes de los que puede comprobar, por ejemplo cuando muchas de sus comprobaciones duran hasta agotar su tiempo de espera. Para que se ponga al día:

- Actualiza la sonda. Una sonda más antigua pide sus monitores solo una vez por minuto, así que comprueba como mucho `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` monitores por minuto.
- Deja que compruebe más monitores a la vez: aumenta `PROBE_MONITORING_WORKERS` y reinicia la sonda. Para las sondas que ejecuta un OneUptime autoalojado, es `GLOBAL_PROBE_1_MONITORING_WORKERS` en `config.env` con Docker Compose (`GLOBAL_PROBE_2_MONITORING_WORKERS` para la sonda con el nombre de `GLOBAL_PROBE_2_NAME`), o el `monitoringWorkers` de la sonda en los valores del chart de Helm.
- Dale más CPU y memoria, o ejecuta otra copia con el mismo `PROBE_ID` y el mismo `PROBE_KEY`: las copias se reparten sus monitores.

Una sonda sondea hasta `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` dispositivos de red a la vez, 25 con su configuración predeterminada, y pide más en cuanto tiene sitio. Se retrasa con ellos cuando hay más dispositivos pendientes de los que puede sondear, por ejemplo cuando muchos no responden y sus sondeos duran hasta agotar su tiempo de espera. Para que se ponga al día:

- Actualiza la sonda. Una sonda más antigua pide sus dispositivos solo una vez por minuto, así que sondea como mucho `NETWORK_DEVICE_POLL_FETCH_LIMIT` dispositivos por minuto, 250 de forma predeterminada.
- Deja que sondee más dispositivos a la vez: aumenta `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` y reinicia la sonda. Para las sondas que ejecuta un OneUptime autoalojado, es `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY` en `config.env` con Docker Compose (`GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY` para la sonda con el nombre de `GLOBAL_PROBE_2_NAME`), o `networkDevicePollConcurrency` de la sonda en los valores del chart de Helm.
- Dale más CPU y memoria, o ejecuta otra copia con el mismo `PROBE_ID` y el mismo `PROBE_KEY`: las copias se reparten sus dispositivos.
- Mueve algunos de sus dispositivos a otra sonda.

Mientras va retrasada con sus dispositivos, su página dice cuántos sondea por minuto, cuántos necesita sondear para sondear cada uno con la frecuencia configurada, y en qué valor establecer `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY`, y en cuántas copias, para mantener el ritmo. El aviso que reciben sus propietarios dice lo mismo. Para las sondas que un OneUptime autoalojado ejecuta por sí mismo, Estado de OneUptime en el Panel de administración indica qué establecer.

### When a probe loses its internet access

A probe that reaches the internet checks that it still does when it starts and every ten minutes: it asks google.com, facebook.com, microsoft.com, youtube.com and apple.com over HTTPS, through its proxy settings. When it reached one of them and now reaches none, it has lost its way out (a firewall or proxy change, a DNS resolver failing on its host, a NAT gateway outage), and every check of a public address fails with it. The probe then:

- logs one line saying so, and reports when and why with its check-ins: OneUptime Health in the Admin Dashboard names it, and a custom probe's page says so under **Internet Access**;
- holds the results of its failed checks of public addresses until it reaches the sites again, as OneUptime Cloud's probes do, so their monitors keep their status instead of all going down at once. A failed check asks the sites again, so holding starts with the first one. Checks of private addresses (RFC 1918, CGNAT and IPv6 unique-local addresses, single-label names, names ending in `.local` or `.internal`, and names that resolve to such addresses) are still reported, and so is every Test Monitor run.

Set `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false` to report every failed check as it is. A probe that has not reached any of these sites since it started, such as one in an air-gapped network, never holds a result: it reports every check as it always did.

When more than one probe checks the same monitors, OneUptime also names a probe that fails what the others pass: more than 80% of its checks of at least 10 monitors that another probe saw up in the last 10 minutes. OneUptime Health says so, and a custom probe's page under **Other Probes**.

### Otros problemas

:::details La sonda se detiene justo después de arrancar
Its log names what is missing: `PROBE_KEY is not set`, `Neither ONEUPTIME_URL nor PROBE_INGEST_URL is set`, or `PROBE_ID is not set`. When all three are set but the ID and key do not match a probe, OneUptime refuses them and the probe stops at once, with OneUptime's answer in its log: `No probe has this ID and key`. Copy the ID and key again with **Show ID and Key**.

When the ID is a probe's and the key is not its key, the probe's page says so too, under its connection status: when the probe was last refused, and from which address, for 24 hours.
:::

:::details The probe started while OneUptime could not be reached
It keeps trying, and connects as soon as OneUptime answers: 30 seconds after the first failure, then twice as long after each one, up to every 5 minutes. Each failure is logged with what went wrong and when the probe tries again, starting `Failed to register probe`. Until it connects, `/status/ready` answers that it is not registered yet.
:::

:::details The probe is Disconnected after its host restarted
It was started without a restart policy, so it stayed stopped. Start it with `docker start oneuptime-probe`, then give it the policy with `docker update --restart unless-stopped oneuptime-probe`, so that it starts by itself after the next restart.
:::

:::details La sonda funcionaba hasta que alguien restableció su clave
**Restablecer clave de sonda**, en la página de la sonda, crea una clave nueva y la anterior deja de funcionar al instante. Copie la clave nueva con **Mostrar ID y clave**, establézcala como `PROBE_KEY` y reinicie la sonda.

Until then, the probe's page says so under its connection status: when the probe was last refused, from which address, and that the key it sends is the one it had before the reset.
:::

:::details A self-hosted global probe shows twice, and the old one stays Disconnected
A global probe is known by its key alone. Started with a new key, it registers as a new global probe of the same name, and every monitor stays on the old one, which stays **Disconnected**. This happens when the key is generated again, for example by the Helm chart under Argo CD or `helm template` without `gitops: argocd`. The server's log then names the new probe and says what to do. OneUptime never moves the monitors on its own: anyone with `REGISTER_PROBE_KEY` can register a probe of any name, so a name proves nothing. New monitors are no longer given a global probe that has been **Disconnected** for more than a day.

To get the monitors checked again, do one of these in the Admin Dashboard, under **Settings > Global Probes**:

- Give the probe its old key back. Pick **Show ID and Key** on the old row, set that key as the probe's `PROBE_KEY` (the probe's `key` in the Helm chart's values, or `GLOBAL_PROBE_1_KEY` in `config.env`), restart the probe, then delete the new row.
- Or pick **Move Monitors** on the old row and choose the new probe. Every monitor of the old probe, in every project, moves to it in one step. A monitor that already runs on both keeps both. Then delete the old row.

Pin the key so it does not change again: with the Helm chart, set the probe's `key` or `existingSecret`, or `gitops: argocd` (see the chart's [Argo CD and `helm template`](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs/configuration.md#argo-cd-and-helm-template)).
:::

:::details Un monitor dice que no puede llegar a una dirección privada
Las sondas rechazan las direcciones privadas hasta que usted las permita. Establezca `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true` en la sonda y reiníciela: vea [Acceso a red privada](/docs/self-hosted/private-network-access).
:::

Si sigue teniendo problemas, abra una incidencia en [GitHub](https://github.com/oneuptime/oneuptime) o [contacte con soporte](https://oneuptime.com/support).

## Próximos pasos

:::cards
- [Crear un monitor](/docs/monitor/create-monitor): Elegir qué se comprueba y qué sondas lo comprueban.
- [Ingress de solicitudes entrantes](/docs/probe/incoming-request-ingress): Permitir que los servicios sin acceso a Internet envíen heartbeats a través de la sonda.
- [Captura de paquetes](/docs/probe/packet-capture): Capturar desde el panel el tráfico que ve la sonda.
- [Acceso a red privada](/docs/self-hosted/private-network-access): Permitir que una sonda compruebe direcciones privadas.
:::
