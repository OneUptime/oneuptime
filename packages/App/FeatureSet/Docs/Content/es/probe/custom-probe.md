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
- **Una máquina en la red que quiere supervisar.** Necesita Docker, Docker Compose o Kubernetes, una ruta hasta los servicios que comprobará la sonda y HTTPS saliente hacia `ONEUPTIME_URL`. El HTTPS saliente hacia internet es opcional: vea [Cuando una sonda pierde su acceso a internet](#cuando-una-sonda-pierde-su-acceso-a-internet).

## Instalar una sonda

:::steps
### Crear la sonda

Abra **Monitores → Ajustes → Sondas** y haga clic en **Crear Sonda**. Dele un **Nombre** y una **Descripción**: ambos son obligatorios. **Más campos** contiene el **Logotipo de la sonda**, **Añadir a los monitores nuevos**, que hace que cada monitor nuevo empiece con esta sonda seleccionada, y las **Etiquetas**.

En un OneUptime autoalojado, un administrador maestro puede crear en su lugar una sonda global, que puede usar cualquier proyecto, en el Admin Dashboard, en **Ajustes > Sondas globales**. Allí, **Añadir a los monitores nuevos**, en **Más campos**, empieza activado: los monitores nuevos empiezan con la sonda seleccionada, salvo en un proyecto que haya desactivado **Añadir sondas globales a los monitores nuevos** en esta página. Para poner la sonda en los monitores que ya existen, elige **Añadir a los monitores existentes** en su menú, que dice cuántos monitores son antes de añadir la sonda. La añade a todos los monitores que comprueba una sonda, pero no en esos proyectos, ni a un monitor creado para un dispositivo de red, que conserva la sonda de su dispositivo. Un monitor al que alguien le quitó la sonda la recupera.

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
Primero guarde la clave de la sonda en un Secret, para que el Deployment no la contenga:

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

Cada configuración vuelve a iniciar la sonda cuando falla y cuando se reinicia su host: Docker y Docker Compose con la política de reinicio `unless-stopped`, que también establece el script de instalación, y Kubernetes con su Deployment. Una sonda iniciada con un comando más antiguo, sin `--restart`, se queda detenida tras un reinicio: dele la política con `docker update --restart unless-stopped oneuptime-probe`.

Cada configuración inicia la sonda desde la imagen de la versión que ejecuta este OneUptime, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`, como hacen el script de instalación y el comando de la página de la sonda, así que la sonda ejecuta todas las comprobaciones que OneUptime le encarga. Esta documentación nombra la versión del OneUptime que la sirve: en un OneUptime autoalojado, ábrala allí o copie el comando de la página de la sonda.

Sin red del host, como en el Deployment de Kubernetes de arriba o con Docker en una red bridge, las comprobaciones de la sonda salen de la máquina desde la dirección propia del host, que la sonda no puede ver desde su contenedor. `PROBE_HOST_IP_ADDRESSES` le indica esa dirección, para que [Eventos de seguridad](/docs/telemetry/security-events) reconozca los sondeos, las detecciones y las comprobaciones de monitores de la sonda como su propio trabajo. El Deployment de Kubernetes la toma de `status.hostIPs`, que contiene las dos direcciones de un nodo de doble pila; en Kubernetes anterior a 1.29, use `status.hostIP`. En una red bridge de Docker, indique usted mismo la dirección del host, por ejemplo `-e PROBE_HOST_IP_ADDRESSES=192.168.1.20`.

El Deployment de Kubernetes también establece `enableServiceLinks: false`. Si no, Kubernetes da a la sonda una variable por cada Service de su namespace, y uno llamado `redis`, `database` o `clickhouse` le da un valor como `REDIS_PORT=tcp://10.96.12.7:6379` con el nombre de un ajuste de OneUptime: la sonda lo ignora y lo indica en su registro. Kubernetes reinicia la sonda cuando `/status/live` deja de responder, y la considera lista en cuanto `/status/ready` indica que se ha conectado a OneUptime.

Esto ejecuta todos los tipos de monitor menos los sintéticos. Para esos, la sonda necesita a su lado un `browser-runner`, que el script de instalación también inicia: consulta [Ejecutar monitores sintéticos](#ejecutar-monitores-sintéticos).

### Comprobar que se conecta

En uno o dos minutos, el **Estado** de la sonda en la tabla **Sondas personalizadas** dice **Conectado**. Si sigue diciendo **Desconectado**, el registro de la sonda dice por qué: vea [Diagnosticar una sonda desconectada](#diagnosticar-una-sonda-desconectada).

### Comprobar un monitor desde la sonda

Una sonda solo comprueba los monitores a los que está añadida. Un monitor nuevo elige sus sondas en el paso **Sondas e intervalo** de **Crear monitor**. Para un monitor existente, ábralo y vaya a **Configuración → Sondas e intervalo**. La página tiene tres tarjetas:

- **Intervalo de monitoreo**: cada cuánto lo comprueba cada una de las sondas del monitor. Elija un intervalo y se guarda al instante. Los monitores sintéticos, Custom Code y de certificado SSL se ofrecen cada 5 minutos o más; uno que ya tiene un intervalo más corto, o una programación definida por la API, la conserva y la muestra en la lista.
- **Sondas**: haga clic en **Añadir sonda** y elija su sonda personalizada. Para que una sonda deje de comprobar este monitor, desactívela con **Editar** en el menú de la fila, o elimine la fila.
- **Acuerdo de sondas**: cuántas sondas del monitor deben ver el mismo resultado antes de que cambie su estado, escrito en la frase «Cambiar el estado de este monitor cuando ... sondas coincidan». Deje la casilla vacía para todas. Solo participan las sondas activadas y conectadas, así que un número mayor también significa todas. Una sonda que lleva 15 minutos o más sin poder comprobar este monitor, como una sin navegador con un monitor sintético, no participa hasta que vuelva a comprobarlo. El número se guarda al salir de la casilla o al pulsar **Enter**.

Los monitores que las sondas no comprueban (Manual, Solicitud entrante, Correo entrante, Servidor, Dispositivo de red y los monitores de telemetría) no tienen página Sondas e intervalo.
:::

> [!TIP]
> Una sonda que deba comprobar direcciones privadas, como `http://10.0.0.5/health`, necesita `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true`. Las sondas rechazan las direcciones privadas hasta que usted las permita: vea [Acceso a red privada](/docs/self-hosted/private-network-access). Si no necesitas recepción pasiva de Syslog o flujos en puertos del host, define `PROBE_SYSLOG_RECEIVER_ENABLED=false` y `PROBE_NETFLOW_RECEIVER_ENABLED=false` (o usa el script `/install/probe` de tu servidor, que los desactiva por defecto).

## Ejecutar monitores sintéticos

La sonda no tiene navegadores propios. Los [monitores sintéticos](/docs/monitor/synthetic-monitor) se ejecutan en un segundo contenedor junto a ella, el `browser-runner` (`oneuptime/browser-runner`), que contiene Chromium y Firefox. Sin él, la sonda comprueba todos los demás tipos de monitor, pero un monitor sintético que ninguna otra sonda comprueba no se comprueba en absoluto: su página lo dice y se avisa una vez a sus propietarios. El script de instalación inicia un `browser-runner` junto a la sonda. Con los otros métodos, configura la sonda así:

:::tabs
@tab Docker
Inicia el `browser-runner`:

```bash
docker run --name oneuptime-browser-runner --network host --restart unless-stopped \
  --user 65532:65532 \
  -v oneuptime-browser-runner-key:/run/oneuptime-browser-runner \
  -d oneuptime/browser-runner:{{PROBE_IMAGE_TAG}}
```

Después elimina la sonda con `docker rm -f oneuptime-probe` y vuelve a ejecutarla con tres líneas más:

```bash
docker run --name oneuptime-probe --network host --restart unless-stopped \
  -v oneuptime-browser-runner-key:/run/oneuptime-browser-runner:ro \
  -e PROBE_BROWSER_RUNNER_URL=http://127.0.0.1:4100 \
  -e PROBE_BROWSER_RUNNER_KEY_FILE=/run/oneuptime-browser-runner/key \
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
      - PROBE_BROWSER_RUNNER_URL=http://127.0.0.1:4100
      - PROBE_BROWSER_RUNNER_KEY_FILE=/run/oneuptime-browser-runner/key
    volumes:
      - browser-runner-key:/run/oneuptime-browser-runner:ro
    network_mode: host
    restart: unless-stopped

  browser-runner:
    image: oneuptime/browser-runner:{{PROBE_IMAGE_TAG}}
    user: "65532:65532"
    volumes:
      - browser-runner-key:/run/oneuptime-browser-runner
    network_mode: host
    restart: unless-stopped

volumes:
  browser-runner-key:
```

Después inicia ambos con `docker compose up -d`.
@tab Kubernetes
Añade el `browser-runner` al pod de la sonda en `oneuptime-probe.yaml`, y estas líneas al contenedor propio de la sonda:

```yaml title="oneuptime-probe.yaml"
spec:
  template:
    spec:
      containers:
        - name: oneuptime-probe
          env:
            - name: PROBE_BROWSER_RUNNER_URL
              value: "http://127.0.0.1:4100"
            - name: PROBE_BROWSER_RUNNER_KEY_FILE
              value: "/run/oneuptime-browser-runner/key"
          volumeMounts:
            - name: browser-runner-key
              mountPath: /run/oneuptime-browser-runner
              readOnly: true
        - name: browser-runner
          image: oneuptime/browser-runner:{{PROBE_IMAGE_TAG}}
          securityContext:
            runAsUser: 65532
            runAsGroup: 65532
          resources:
            requests:
              memory: 256Mi
            limits:
              memory: 2Gi
          volumeMounts:
            - name: browser-runner-key
              mountPath: /run/oneuptime-browser-runner
      volumes:
        - name: browser-runner-key
          emptyDir:
            medium: Memory
```

Luego aplícalo con `kubectl apply -f oneuptime-probe.yaml`. Con su límite de memoria de 2Gi, `browser-runner` ejecuta una comprobación sintética a la vez: [Monitor sintético](/docs/monitor/synthetic-monitor#límites) dice qué hace falta para más comprobaciones a la vez.
@tab install.sh
El script de instalación inicia ambos. Para una sonda instalada antes de OneUptime 18.8, vuelve a ejecutar `install.sh` con el mismo ID y la misma clave: añade `browser-runner` y conserva los ajustes del `.env` de la sonda.
:::

El `browser-runner` escucha solo en `127.0.0.1` y acepta una comprobación solo con la clave que escribe en la carpeta compartida cada vez que se inicia, así que solo lo usa la sonda. Se ejecuta con el usuario de la sonda, `65532`, para que la sonda pueda leer la clave.

Si otro programa usa el puerto 4100, como en un servidor que ejecuta el propio OneUptime, pon en `PORT` de `browser-runner` un puerto libre, y el mismo puerto en `PROBE_BROWSER_RUNNER_URL`. El script de instalación toma `PROBE_BROWSER_RUNNER_PORT`. Si la sonda sale [a través de un proxy](#conectarse-a-través-de-un-proxy), da a `browser-runner` los mismos `HTTP_PROXY_URL`, `HTTPS_PROXY_URL` y `NO_PROXY`: sus navegadores también salen por el proxy.

:::details Una segunda sonda global con Docker Compose
Docker Compose inicia un `browser-runner`, para `probe-1`. Si ejecutas también `probe-2` de `docker-compose.base.yml`, dale uno propio en `docker-compose.override.yml` y luego ejecuta `npm start`:

```yaml title="docker-compose.override.yml"
services:
  probe-2:
    image: oneuptime/probe:${APP_TAG}
    extends:
      file: ./docker-compose.base.yml
      service: probe-2
    environment:
      PROBE_BROWSER_RUNNER_URL: http://127.0.0.1:4101
      PROBE_BROWSER_RUNNER_KEY_FILE: /run/oneuptime-browser-runner/key
    volumes:
      - browser-runner-2-key:/run/oneuptime-browser-runner

  browser-runner-2:
    image: oneuptime/browser-runner:${APP_TAG}
    extends:
      file: ./docker-compose.base.yml
      service: browser-runner
    environment:
      PORT: 4101
    volumes:
      - browser-runner-2-key:/run/oneuptime-browser-runner

volumes:
  browser-runner-2-key:
```
:::

## Qué necesita una sonda para hacer ping

La imagen de la sonda se ejecuta como el usuario `65532`, no como root. Docker, y Kubernetes con la mayoría de los entornos de ejecución de contenedores, da a un contenedor la capacidad `NET_RAW`, y la imagen se la pasa a `ping`, al descubrimiento de red y a las capturas de paquetes. Una sonda iniciada con uno de los comandos anteriores no necesita nada más.

Una sonda que no puede hacer ping lo dice en su página, en **Autocomprobaciones**, con el motivo. Necesita una de estas cosas:

- **La capacidad `NET_RAW`.** Añádala con `--cap-add NET_RAW` en Docker, `cap_add` en Docker Compose o `securityContext.capabilities.add` en Kubernetes. Con una versión de Docker anterior a la 26, omita `no-new-privileges`: priva de la capacidad a cualquier usuario que no sea root.
- **Un `net.ipv4.ping_group_range` que incluya a su usuario.** Con la red del host cuenta el valor del host: `sudo sysctl -w net.ipv4.ping_group_range="0 2147483647"`. En Kubernetes, establézcalo en `securityContext.sysctls` del pod de la sonda. Basta para los monitores de Ping e IP y para el descubrimiento, no para las capturas de paquetes.

Un receptor en un puerto inferior a 1024, como UDP 162 para los traps SNMP, necesita del mismo modo la capacidad `NET_BIND_SERVICE`, o un `net.ipv4.ip_unprivileged_port_start` que no sea mayor que el puerto.

## Actualizar una sonda

Una sonda ejecuta la versión de la imagen desde la que se inició. Para actualizarla, vuelva a iniciarla con el mismo ID y la misma clave de sonda desde la imagen de la versión que ejecuta OneUptime, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`. La imagen `oneuptime/probe:release` es siempre la versión más reciente, que puede ser más nueva que la de un OneUptime autoalojado.

Una sonda de un servidor que sigue el canal estable puede ejecutar en su lugar `oneuptime/probe:stable`, la versión estable más reciente: consulta [Canales de versiones](/docs/installation/upgrading#canales-de-versiones).

El [`browser-runner`](#ejecutar-monitores-sintéticos) que hay junto a una sonda es de la misma versión: actualiza `oneuptime/browser-runner` con la sonda, de la misma forma. `update.sh` actualiza ambos.

:::tabs
@tab Docker
```bash
docker pull oneuptime/probe:{{PROBE_IMAGE_TAG}}
docker rm -f oneuptime-probe
```

Después, vuelva a ejecutar el comando de [Ejecutar la sonda](#ejecutar-la-sonda).
@tab Docker Compose

En `docker-compose.yml`, establezca la `image` de la sonda en `oneuptime/probe:{{PROBE_IMAGE_TAG}}` y después:

```bash
docker compose pull oneuptime-probe
docker compose up -d oneuptime-probe
```
@tab Kubernetes
```bash
kubectl set image deployment/oneuptime-probe oneuptime-probe=oneuptime/probe:{{PROBE_IMAGE_TAG}}
```

Escriba la misma imagen en `oneuptime-probe.yaml`, para que se conserve al volver a aplicar el archivo.
@tab install.sh
```bash
./oneuptime-probe/update.sh
```

`update.sh` está en la carpeta de la sonda, `./oneuptime-probe` salvo que haya establecido `ONEUPTIME_PROBE_DIR`. Pregunta a OneUptime qué versión ejecuta, inicia la sonda desde la imagen de esa versión y escribe la versión en el `.env` de la sonda. Cuando no puede llegar a OneUptime, no cambia nada y lo indica. Para una sonda instalada antes de que el script de instalación escribiera `update.sh`, vuelva a ejecutar `install.sh` con el mismo ID y la misma clave.

Para mantener la sonda en la versión de OneUptime sin que nadie ejecute `update.sh`, establezca `ONEUPTIME_PROBE_DAILY_UPDATE=true` al ejecutar `install.sh`: añade `update.sh` al crontab del usuario que lo ejecuta, una vez al día.
:::

La página de la sonda muestra la versión que ejecuta, en **Estado de la sonda**. Una sonda anterior a 17.1.0 no puede generar los códigos de un [secreto de código de un solo uso](/docs/monitor/monitor-secrets#iniciar-sesión-con-un-código-de-un-solo-uso): su página lo indica, y también el formulario de un monitor que comprueba. Lo mismo vale para una sonda demasiado antigua para enviar el cuerpo de solicitud de un monitor de API que sea un array JSON, un único valor o texto, o para pedir la [respuesta LDAP](/docs/monitor/port-monitor#servidores-de-directorio) que exige un monitor de puerto.

Una sonda con una versión posterior a la de OneUptime, como una iniciada desde `oneuptime/probe:release` antes de que un OneUptime autoalojado se actualizara a esa versión, también lo indica en su página, con la imagen de la versión de OneUptime desde la que iniciarla.

Cuando una sonda se queda una versión principal o más por detrás de OneUptime, sus propietarios reciben un aviso una vez, con lo que le falta y un enlace a esta sección; una sonda sin propietarios avisa a los Propietarios del proyecto. Solo se les vuelve a avisar cuando se queda por detrás de una versión principal posterior, o cuando vuelve a quedarse atrás después de actualizarse. Cada persona elige cómo se entera con **Sonda una versión principal atrás**, en **Ajustes de usuario → Ajustes de notificaciones**: al principio, por correo electrónico. Una sonda que solo va por detrás en versiones secundarias lo indica en su página, y no se avisa a nadie.

## Qué envía una sonda cuando se comunica

Cada solicitud que envía la sonda lleva su ID y su clave, la versión que ejecuta y lo que sabe hacer, y una vez por minuto se comunica, enviando las direcciones por las que se conoce a sí misma y lo que ha fallado en ella desde su última comunicación. No se envía nada más sobre su red, aparte de los resultados de sus comprobaciones y lo que dicen sus advertencias y errores.

Cada solicitud nombra además la sonda y su versión en la cabecera `User-Agent`, por ejemplo `OneUptime-Probe/19.0.0`. Un firewall delante de un OneUptime autoalojado puede dejar pasar las sondas por ese nombre: consulte [Deja pasar las sondas, los agentes y la CLI por un firewall](/docs/installation/docker-compose#deja-pasar-las-sondas-los-agentes-y-la-cli-por-un-firewall).

| Campo | Se envía | Qué hace OneUptime con él |
| --- | --- | --- |
| `probeVersion` | Con cada solicitud | Guarda la versión que ejecuta la sonda. Su página y **Sondas personalizadas** indican cuándo es más antigua que OneUptime, y sus propietarios reciben un aviso una vez cuando se queda una versión principal atrás. |
| `probeCapabilities` | Con cada solicitud | Da a la sonda solo el trabajo que sabe hacer. Una comprobación que necesita una sonda más reciente falla, con una frase que dice que hay que actualizarla. |
| `probeInterfaceAddresses` | Una vez por minuto | Guarda las direcciones de las interfaces de red de la sonda, y las que le da `PROBE_HOST_IP_ADDRESSES`. [Eventos de seguridad](/docs/telemetry/security-events) reconoce por ellas los sondeos, las detecciones y las comprobaciones de monitores propios de la sonda en sus flujos de red, y la lista de bloqueo nunca las bloquea. Se dejan fuera las direcciones de loopback, link-local y multicast. |
| `recentProblems` | Al comunicarse, cuando hay algo nuevo | Guarda durante 24 horas, solo en Valkey, las advertencias y los errores que registró la sonda (los 50 últimos como máximo), cada vez que no pudo llegar a OneUptime, y los ajustes que imprimió al arrancar, enviados una vez y después cada hora. Las claves y contraseñas se ocultan, como en su registro. Su página los muestra en **Problemas recientes** y **Ajustes de arranque** a los Propietarios del proyecto y los Administradores del proyecto. No se envía cuando la sonda se inició con `PROBE_SEND_RECENT_LOGS=false`. |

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
- **Las comprobaciones HTTP de los monitores**: monitores Website, API, Página de estado externa, de certificado SSL, sintéticos y de dominio. Los monitores de certificado SSL y sintéticos usan `HTTPS_PROXY_URL`, o `HTTP_PROXY_URL` cuando solo esa está definida. Las solicitudes de los monitores Custom Code van directamente, sin el proxy.
- **No las demás comprobaciones.** Ping, Port, DNS, SNMP y las demás comprobaciones que no son HTTP se conectan directamente.

Una entrada de `NO_PROXY` es un nombre de host (`api.internal`), un dominio con un punto inicial o `*.` para todos los nombres que hay bajo él (`.internal.example.com`), cualquiera de los dos con un `:port`, una dirección (`10.0.0.5`, `fd00::5`), un rango de direcciones (`10.0.0.0/8`, `fd00::/8`) o `*` para todo. Un rango coincide con un monitor cuya URL contiene una dirección de ese rango, no con un nombre de host que se resuelve a una de ellas: incluya también esos nombres en la lista. Todos los monitores leen la lista de la misma forma, y la sonda registra al arrancar una advertencia por cada entrada que no puede leer, que ignora. Los nombres en minúsculas `http_proxy`, `https_proxy` y `no_proxy`, y `HTTP_PROXY` y `HTTPS_PROXY`, también funcionan.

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
| `Cannot assign requested address` | IPv6 está desactivado en el espacio de nombres de red de la sonda. Compruebe `net.ipv6.conf.all.disable_ipv6` y `net.ipv6.conf.lo.disable_ipv6`: en [un contenedor que comparte la red de la sonda](#probar-desde-dentro-de-la-sonda), `cat /proc/sys/net/ipv6/conf/all/disable_ipv6` imprime `1` cuando está desactivado. Con la red del host, son los ajustes del host. |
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

- **Qué hosts se consultan:** todos los hosts descubiertos que no tienen nombre de sistema SNMP, y solo en direcciones privadas (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`) o de NAT de nivel de operador (`100.64.0.0/10`). Las direcciones públicas nunca se consultan. Primero se consultan los hosts que tampoco tienen nombre de DNS inverso (PTR) y después los que sí lo tienen.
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
| `PROBE_MONITOR_CHECK_TIMEOUT_IN_MS` | `900000` | Plazo para comprobar un monitor. Una comprobación que no ha terminado para entonces ha fallado, y el monitor se comprueba de nuevo en el siguiente ciclo. El valor predeterminado crece cuando se sube el tiempo límite de los scripts sintéticos, para que un script nunca se corte. |
| `PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Tiempo límite de los scripts de los monitores sintéticos, en milisegundos. |
| `PROBE_BROWSER_RUNNER_URL` | ninguno | Dónde responde el `browser-runner` de la sonda, por ejemplo `http://127.0.0.1:4100`. Sin esta variable, la sonda no ejecuta monitores sintéticos. Consulta [Ejecutar monitores sintéticos](#ejecutar-monitores-sintéticos). |
| `PROBE_BROWSER_RUNNER_KEY_FILE` | ninguno | El archivo en el que el `browser-runner` escribe su clave. La sonda envía la clave con cada comprobación. |
| `PROBE_BROWSER_RUNNER_KEY` | ninguno | La propia clave, para una sonda y un `browser-runner` que no comparten ninguna carpeta: pon la misma en ambos. |
| `PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED` | `false` | Un ajuste de `browser-runner`: establézcalo allí en `true` para ejecutar Chromium, en los monitores sintéticos, dentro de su propio sandbox. Actívelo solo cuando su contenedor se ejecute con un perfil seccomp que permita el sandbox, como el de Playwright: sin uno, Chromium no puede arrancar. Mientras esté desactivado, `browser-runner` registra una advertencia al arrancar. |
| `PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE` | `16` | Máximo de ejecuciones de monitores sintéticos esperando un espacio de navegador en esta sonda antes de dejar de reclamar más, mínimo 1. Por defecto es cuatro veces la concurrencia sintética de la sonda (al menos 4). |
| `PROBE_CUSTOM_CODE_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Tiempo límite de los scripts de los monitores Custom Code, en milisegundos. |
| `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` | `false` | Establézcala en `true` para que los monitores Website, API, Página de estado externa y Custom Code de esta sonda puedan llegar a direcciones privadas. Vea [Acceso a red privada](/docs/self-hosted/private-network-access). |
| `PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED` | `true` | Los monitores Certificado SSL, Website y API de esta sonda preguntan al emisor de un certificado si lo ha revocado, como hacen los navegadores. Establézcala en `false` para dejar de preguntar, por ejemplo en una sonda sin acceso a internet. Un emisor al que la sonda no llega nunca se toma como una revocación: la sonda espera unos segundos a cada respondedor al que no llega, más o menos una vez cada 5 minutos. Vea [Monitor de certificado SSL](/docs/monitor/ssl-certificate-monitor). |
| `PROBE_CRL_CACHE_MAX_MB` | `64` | Memoria, en megabytes, en la que esta sonda guarda las listas de revocación de certificados (CRL), mínimo 1. Cada CRL se guarda hasta la próxima actualización de su emisor, una hora como máximo, y después solo se vuelve a descargar si ha cambiado. Si las CRL que usan sus monitores no caben, la sonda descarga algunas antes de tiempo y registra una advertencia como máximo una vez por hora. |
| `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` | `25` | Cuántos dispositivos de red consulta la sonda a la vez. Auméntela para una sonda que consulta muchos dispositivos. |
| `PROBE_MAX_CONCURRENT_TRACEROUTES` | `8` | Máximo de traceroutes que la sonda ejecuta a la vez tras comprobaciones fallidas de monitores de red, de 1 a 64. |
| `PROBE_HOLD_RESULTS_WHEN_OFFLINE` | `true` | Establézcala en `false` para informar de cada comprobación fallida de una dirección pública mientras la sonda ha perdido el acceso a internet que tenía, en lugar de retener su resultado hasta que la sonda lo recupere. Vea [Cuando una sonda pierde su acceso a internet](#cuando-una-sonda-pierde-su-acceso-a-internet). |
| `PROBE_INTERNET_ACCESS_CHECK_ENABLED` | `true` | Establézcala en `false` en una red sin acceso a internet: la sonda no pregunta entonces a ningún sitio de internet si está en línea, e informa de cada comprobación fallida tal cual. Vea [Cuando una sonda pierde su acceso a internet](#cuando-una-sonda-pierde-su-acceso-a-internet). |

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
| `PROBE_INGEST_MAX_QUEUE_SIZE` | `2000` | Número máximo de resultados sin enviar almacenados en memoria mientras OneUptime está ocupado o no se puede llegar a él, de 1 a 50000. En conjunto ocupan como máximo 256 MB. |
| `PROBE_NETWORK_DEVICE_INGEST_BATCH_SIZE` | `25` | Número máximo de resultados de sondeo de dispositivos de red que la sonda agrupa en una solicitud por lotes a OneUptime, de 1 a 100. |
| `PROBE_NETWORK_DEVICE_INGEST_FLUSH_INTERVAL_MS` | `500` | Espera máxima en milisegundos antes de que la sonda envíe un lote parcial de resultados de dispositivos de red, de 0 a 10000. |
| `PROBE_NETWORK_DEVICE_INGEST_MAX_QUEUE_SIZE` | `1000` | Número máximo de resultados de dispositivos de red sin enviar almacenados en memoria mientras OneUptime está ocupado, de 1 a 20000. En conjunto ocupan como máximo 256 MB. |
| `PROBE_SEND_RECENT_LOGS` | `true` | Establézcala en `false` para no enviar con sus comunicaciones ninguna de las advertencias y errores que registra la sonda, ni las veces que no pudo llegar a OneUptime, ni sus ajustes de arranque: se quedan en su propio registro. Vea [Qué envía una sonda cuando se comunica](#qué-envía-una-sonda-cuando-se-comunica). |

Para las sondas que ejecuta un OneUptime autoalojado, `PROBE_SEND_RECENT_LOGS` es `GLOBAL_PROBE_1_SEND_RECENT_LOGS` en `config.env` con Docker Compose (`GLOBAL_PROBE_2_SEND_RECENT_LOGS` para la sonda con el nombre de `GLOBAL_PROBE_2_NAME`), o `probes.<name>.sendRecentLogs` en los valores del chart de Helm.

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

El receptor de syslog reenvía como máximo `PROBE_SYSLOG_RATE_LIMIT_PER_MINUTE` mensajes por minuto, `600` de forma predeterminada. Pasado ese límite sigue reenviando los mensajes de un dispositivo que ha enviado menos de una décima parte, hasta otros tantos, y los que lee como eventos de red, hasta otros tantos. Descarta el resto y registra cuántos descartó y qué dirección envió más.

Mientras no se pueda llegar a OneUptime, también cuando la sonda arranca antes que OneUptime, la sonda guarda los traps SNMP, los mensajes de syslog y los registros de flujo que le llegan, y los envía en cuanto OneUptime responde, los más antiguos primero. Guarda hasta 2.000 traps, 5.000 mensajes y 15.000 registros de flujo, menos si son grandes; pasado ese límite descarta los más antiguos y registra cuántos. Solo están en la memoria de la sonda, así que se pierden al reiniciarla.

La sonda guarda también lo que encuentran sus comprobaciones mientras tanto, y lo envía con la hora de cada comprobación. Un resultado espera hasta que a su monitor le toque la siguiente comprobación, un día como máximo, y se descarta si le sigue uno más reciente. Esperan como máximo `PROBE_INGEST_MAX_QUEUE_SIZE` resultados, también solo en la memoria de la sonda.

`PROBE_NAME` y `PROBE_DESCRIPTION` solo los leen las sondas que se registran a sí mismas con `REGISTER_PROBE_KEY`, como las sondas que una instalación autoalojada ejecuta para todos los proyectos. Una sonda así vuelve a definir su nombre y su descripción cada vez que arranca, por lo que se cambian en estas variables y no en el Admin Dashboard. Una sonda personalizada toma su nombre y su descripción del panel.

## Solución de problemas

### Diagnosticar una sonda desconectada

Una sonda se marca como `Disconnected` cuando sus solicitudes a OneUptime dejan de tener éxito. El registro de la sonda dice dónde se atascó cada solicitud fallida, así que rara vez tendrá que adivinar.

Cuando la sonda vuelva a llegar a OneUptime, podrá leer lo mismo en su página, sin abrir una shell en su host. **Problemas recientes** dice desde cuándo hasta cuándo no pudo llegar a OneUptime, cuántas solicitudes fallaron, dónde se atascaron y cómo fue su autoprueba de conectividad, y enumera las advertencias y los errores que registró. **Ajustes de arranque** muestra el bloque de entorno que imprimió al arrancar. Ambos se muestran a los Propietarios del proyecto y los Administradores del proyecto durante 24 horas; los de una sonda global están en **Estado de OneUptime > Sondas globales**, en el Admin Dashboard. Mientras la sonda no puede llegar a OneUptime, no puede enviar nada, así que lea su registro.

:::steps
#### Leer el bloque de entorno que se imprime al arrancar

Cada sonda imprime sus ajustes al arrancar, en una línea que empieza por `Settings of this probe`: la URL de OneUptime que usa, el plazo de sus solicitudes, sus ajustes de proxy, los resolvedores DNS que heredó, su versión y el sistema operativo en el que se ejecuta. Su página los muestra en **Ajustes de arranque**. Inclúyalos siempre que informe de un problema.

#### Encontrar el informe de fallo

Cada solicitud fallida a OneUptime registra una línea con `stalledAt` y lo que eso significa. `stalledAt` es la fase que la solicitud nunca superó:

| `stalledAt` | Qué significa |
| --- | --- |
| `SocketAssignment` | Nada salió de la máquina. El grupo de sockets estaba saturado, o un proxy configurado nunca completó su túnel CONNECT. |
| `TcpConnect` | La máquina envió SYN y no recibió nada: un cortafuegos o un dispositivo de seguridad descarta paquetes, o el host es inalcanzable. |
| `TlsHandshake` | TCP se conectó, TLS nunca terminó. Normalmente un equipo intermedio que inspecciona TLS. |
| `RequestSend` | Conectado, pero la solicitud nunca se escribió entera: el otro extremo dejó de leer. |
| `WaitingForServerResponse` | La solicitud se entregó y el servidor no devolvió nada. **La red de la sonda está bien**: revise el servidor de OneUptime, su balanceador de carga y su proxy inverso. |
| `ResponseBody` | El servidor empezó a responder y se detuvo a mitad. |
| `Unknown` | La sonda no pudo saber dónde se detuvo la solicitud. Lo siguiente que debe leer es la autoprueba de conectividad, más abajo. |

#### Leer la autoprueba de conectividad

Tras tres fallos consecutivos, la sonda prueba el mismo servidor capa por capa (DNS, luego TCP, luego TLS y luego una ida y vuelta HTTP real) y registra cada etapa con su duración. La primera etapa que falla es su respuesta. Cuando hay un proxy configurado, la sonda prueba el salto hasta el proxy, porque es el único salto que realmente hace. La prueba se ejecuta como mucho una vez cada cinco minutos.

#### Vigilar las solicitudes lentas antes de que fallen

Las solicitudes que tienen éxito pero tardan más de `PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS` se registran con su duración. Una sonda que empieza a registrar solicitudes de 20 segundos va camino de superar el plazo de 45 segundos.
:::

En el lado del servidor de OneUptime, una solicitud de sonda que se responde despacio, o que la sonda abandonó antes de que se enviara una respuesta, también se registra, con el id de la sonda. Esos dos registros juntos dicen en qué lado de la conexión está el fallo.

### Una sonda va con retraso

Una sonda está **Con retraso** cuando sus monitores esperan más de un minuto después de su hora de comprobación, por lo que se comprueban con menos frecuencia de la configurada. Su **Estado** en la tabla **Sondas personalizadas** indica entonces cuánto retraso lleva, por ejemplo 15 minutos: lo que ha esperado, después de su hora de comprobación, el monitor que más tiempo lleva esperando. Su página indica lo mismo, y desde cuándo, en **Comprobaciones de monitores**. Para las sondas que un OneUptime autoalojado ejecuta por sí mismo, también lo indica Estado de OneUptime en el Panel de administración, con cuánto retraso y desde cuándo. Lo mismo ocurre con los dispositivos de red que sondea: cuando esperan más de un minuto después de su hora de sondeo, su **Estado** también muestra **Con retraso**, y su página muestra **Sondeos de dispositivos de red** con cuánto retraso y desde cuándo. Un dispositivo que espera su turno conserva entonces el estado de sus monitores en lugar de pasar a desconectado, y se avisa una vez a los propietarios de la sonda: consulta [Monitor de dispositivos de red](/docs/monitor/network-device-monitor#un-dispositivo-cada-vez). Se avisa a los administradores maestros cuando una sonda global se retrasa, y un [monitor de estado de sondas](/docs/monitor/probe-status-monitor) puede crear una alerta cuando una de las tuyas se retrasa.

Una sonda también puede retrasarse porque OneUptime no le está dando su trabajo: las réplicas de App de OneUptime rechazan la mayoría de las solicitudes de trabajo de las sondas por falta de capacidad, y todas las sondas se retrasan a la vez. Su página lo indica entonces, y desde cuándo, en lugar de qué cambiar en la sonda. No hay que cambiar nada en la sonda, y se pondrá al día en cuanto OneUptime vuelva a repartir el trabajo. En un OneUptime autoalojado, Estado de OneUptime en el Panel de administración nombra esas réplicas de App y dice qué hacer, empezando por reiniciarlas. Se avisa a los administradores maestros con sus [Avisos de caídas](/docs/emails/email-providers#recibir-un-aviso-cuando-el-correo-o-las-sondas-se-detienen), y cada una de esas réplicas escribe una línea `Probe alarm:` en su registro.

Una sonda comprueba hasta `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` monitores a la vez, 500 con su configuración predeterminada, y pide más en cuanto tiene sitio. Pide sus monitores en el mismo momento de cada minuto, y cuando atender lo pendiente se alarga hasta el minuto siguiente, a partir de entonces los pide antes dentro del minuto, para que sus monitores se sigan comprobando cada minuto. Se retrasa cuando hay más monitores pendientes de los que puede comprobar, por ejemplo cuando muchas de sus comprobaciones duran hasta agotar su tiempo de espera. Para que se ponga al día:

- Actualiza la sonda. Una sonda más antigua pide sus monitores solo una vez por minuto, así que comprueba como mucho `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` monitores por minuto.
- Deja que compruebe más monitores a la vez: aumenta `PROBE_MONITORING_WORKERS` y reinicia la sonda. Para las sondas que ejecuta un OneUptime autoalojado, es `GLOBAL_PROBE_1_MONITORING_WORKERS` en `config.env` con Docker Compose (`GLOBAL_PROBE_2_MONITORING_WORKERS` para la sonda con el nombre de `GLOBAL_PROBE_2_NAME`), o el `monitoringWorkers` de la sonda en los valores del chart de Helm.
- Dale más CPU y memoria, o ejecuta otra copia con el mismo `PROBE_ID` y el mismo `PROBE_KEY`: las copias se reparten sus monitores.

Una sonda sondea hasta `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` dispositivos de red a la vez, 25 con su configuración predeterminada, y pide más en cuanto tiene sitio. Se retrasa con ellos cuando hay más dispositivos pendientes de los que puede sondear, por ejemplo cuando muchos no responden y sus sondeos duran hasta agotar su tiempo de espera. Para que se ponga al día:

- Actualiza la sonda. Una sonda más antigua pide sus dispositivos solo una vez por minuto, así que sondea como mucho `NETWORK_DEVICE_POLL_FETCH_LIMIT` dispositivos por minuto, 250 de forma predeterminada.
- Deja que sondee más dispositivos a la vez: aumenta `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` y reinicia la sonda. Para las sondas que ejecuta un OneUptime autoalojado, es `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY` en `config.env` con Docker Compose (`GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY` para la sonda con el nombre de `GLOBAL_PROBE_2_NAME`), o `networkDevicePollConcurrency` de la sonda en los valores del chart de Helm.
- Dale más CPU y memoria, o ejecuta otra copia con el mismo `PROBE_ID` y el mismo `PROBE_KEY`: las copias se reparten sus dispositivos.
- Mueve algunos de sus dispositivos a otra sonda.

Mientras va retrasada con sus dispositivos, su página dice cuántos sondea por minuto, cuántos necesita sondear para sondear cada uno con la frecuencia configurada, y en qué valor establecer `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY`, y en cuántas copias, para mantener el ritmo. El aviso que reciben sus propietarios dice lo mismo. Para las sondas que un OneUptime autoalojado ejecuta por sí mismo, Estado de OneUptime en el Panel de administración indica qué establecer.

### Cuando una sonda pierde su acceso a internet

Una sonda que llega a internet comprueba que sigue llegando al arrancar y cada diez minutos: consulta google.com, facebook.com, microsoft.com, youtube.com y apple.com por HTTPS, a través de sus ajustes de proxy. Cuando llegaba a alguno de ellos y ahora no llega a ninguno, ha perdido su salida (un cambio en el cortafuegos o en el proxy, un resolvedor DNS que falla en su host, una caída de la puerta de enlace NAT), y con ella falla toda comprobación de una dirección pública. Entonces la sonda:

- registra una línea que lo dice, e informa de cuándo y por qué al comunicarse: la página Estado de OneUptime del Admin Dashboard la nombra, y la página de una sonda personalizada lo indica en **Acceso a internet**;
- retiene los resultados de sus comprobaciones fallidas de direcciones públicas hasta que vuelve a llegar a esos sitios, como hacen las sondas de OneUptime Cloud, para que sus monitores conserven su estado en lugar de caer todos a la vez. Una comprobación fallida vuelve a consultar los sitios, así que la retención empieza con la primera. Las comprobaciones de direcciones privadas (direcciones RFC 1918, CGNAT e IPv6 locales únicas, nombres de una sola etiqueta, nombres que terminan en `.local` o `.internal`, y nombres que se resuelven a esas direcciones) se siguen informando, igual que cada ejecución de «Probar monitor». Las comprobaciones fallidas de un monitor sintético o Custom Code también se retienen cuando todas las direcciones escritas en su script son públicas.

Establezca `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false` para informar de cada comprobación fallida tal cual. Una sonda que no ha llegado a ninguno de estos sitios desde que arrancó, como una en una red aislada, nunca retiene un resultado: informa de cada comprobación como siempre.

En una red mantenida fuera de internet, establezca `PROBE_INTERNET_ACCESS_CHECK_ENABLED=false` para que su cortafuegos no vea intentos de llegar a estos sitios. La sonda no consulta entonces ninguno de ellos: ni al arrancar, ni cada diez minutos, ni tras una comprobación fallida. Tampoco prueba los servidores de correo de Google, Microsoft y Apple, como hace una sonda que no puede enviar pings cuando un servidor de correo de internet no responde en el puerto 25. Informa de cada comprobación fallida tal cual, y la página de una sonda personalizada indica **Comprobación desactivada** en **Acceso a internet**.

Para las sondas que ejecuta un OneUptime autoalojado, pon `GLOBAL_PROBE_1_HOLD_RESULTS_WHEN_OFFLINE=false` en `config.env` con Docker Compose (`GLOBAL_PROBE_2_HOLD_RESULTS_WHEN_OFFLINE` para la sonda con el nombre de `GLOBAL_PROBE_2_NAME`) y ejecuta `npm start`, o pon `probes.<name>.holdResultsWhenOffline: false` en los valores del chart de Helm y ejecuta `helm upgrade`. `GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false` y `probes.<name>.internetAccessCheckEnabled: false` desactivan la comprobación del mismo modo.

Cuando más de una sonda comprueba los mismos monitores, OneUptime también señala la sonda cuyas comprobaciones fallan donde las demás tienen éxito: más del 80 % de sus comprobaciones de al menos 10 monitores que otra sonda vio activos en los últimos 10 minutos. La página Estado de OneUptime lo indica, y la página de una sonda personalizada, en **Otras sondas**.

### Probar desde dentro de la sonda

Una sonda puede llegar a direcciones y encontrar nombres distintos de los que encuentra su equipo. Estos comandos, ejecutados en el contenedor de la sonda, muestran lo que ve la sonda:

| Comando | Qué muestra |
| --- | --- |
| `ping -c 3 <address>` | Si una dirección responde a un ping. |
| `traceroute <address>` | La ruta hasta una dirección. |
| `oneuptime lookup <name>` | Las direcciones de un nombre, tal como las encuentran las comprobaciones de la sonda. |
| `oneuptime lookup <address>` | El nombre de una dirección, según cada servidor DNS de la sonda. Los escaneos de red nombran los hosts con él. |
| `oneuptime in-container fetch <URL>` | El estado HTTP con el que responde una URL, o por qué no responde. |
| `oneuptime in-container date` | El reloj de la sonda. |

:::tabs
@tab Docker
```bash
docker exec oneuptime-probe oneuptime lookup fileserver.example.com
```
@tab Kubernetes
```bash
kubectl exec deploy/oneuptime-probe -- oneuptime lookup fileserver.example.com
```
:::

Las sondas anteriores a la 19.1 tienen `nslookup` en lugar de `oneuptime lookup`.

La imagen de la sonda no tiene shell ni otras herramientas. Para usar las suyas, inicie un contenedor que comparta la red de la sonda:

:::tabs
@tab Docker
```bash
docker run --rm -it --network container:oneuptime-probe alpine sh
```
@tab Kubernetes
```bash
kubectl debug -it <probe-pod> --image=alpine -- sh
```
:::

### Otros problemas

:::details La sonda se detiene justo después de arrancar
Su registro nombra lo que falta: `PROBE_KEY is not set`, `Neither ONEUPTIME_URL nor PROBE_INGEST_URL is set` o `PROBE_ID is not set`. Cuando las tres están definidas pero el ID y la clave no coinciden con ninguna sonda, OneUptime los rechaza y la sonda se detiene en el acto, con la respuesta de OneUptime en su registro: `No probe has this ID and key`. Vuelva a copiar el ID y la clave con **Mostrar ID y clave**.

Cuando el ID es de una sonda y la clave no es la suya, la página de la sonda también lo indica, bajo su estado de conexión: cuándo se rechazó la sonda por última vez, y desde qué dirección, durante 24 horas.
:::

:::details La sonda arrancó mientras no se podía llegar a OneUptime
Sigue intentándolo, y se conecta en cuanto OneUptime responde: 30 segundos después del primer fallo, luego más o menos una vez por minuto. Cada fallo se registra con lo que salió mal y cuándo volverá a intentarlo la sonda, empezando por `Failed to register probe`. Hasta que se conecta, `/status/ready` responde que aún no está registrada.
:::

:::details La sonda muestra Desconectado después de reiniciarse su host
Se inició sin política de reinicio, así que se quedó detenida. Iníciela con `docker start oneuptime-probe` y después dele la política con `docker update --restart unless-stopped oneuptime-probe`, para que arranque sola después del próximo reinicio.
:::

:::details La sonda funcionaba hasta que alguien restableció su clave
**Restablecer clave de sonda**, en la página de la sonda, crea una clave nueva y la anterior deja de funcionar al instante. Copie la clave nueva con **Mostrar ID y clave**, establézcala como `PROBE_KEY` y reinicie la sonda.

Hasta entonces, la página de la sonda lo indica bajo su estado de conexión: cuándo se rechazó la sonda por última vez, desde qué dirección, y que la clave que envía es la que tenía antes del restablecimiento.
:::

:::details Una sonda global autoalojada aparece dos veces, y la antigua sigue en Desconectado
Una sonda global se reconoce solo por su clave. Iniciada con una clave nueva, se registra como una sonda global nueva con el mismo nombre, y todos los monitores se quedan en la antigua, que sigue en **Desconectado**. Esto pasa cuando la clave se vuelve a generar, por ejemplo con el chart de Helm bajo Argo CD o `helm template` sin `gitops: argocd`. El registro del servidor nombra entonces la sonda nueva y dice qué hacer. OneUptime nunca mueve los monitores por su cuenta: cualquiera con `REGISTER_PROBE_KEY` puede registrar una sonda con cualquier nombre, así que un nombre no prueba nada. A los monitores nuevos ya no se les asigna una sonda global que lleve más de un día en **Desconectado**.

Para que los monitores se vuelvan a comprobar, haga una de estas cosas en el Admin Dashboard, en **Ajustes > Sondas globales**:

- Devuelva a la sonda su clave antigua. Elija **Mostrar ID y clave** en la fila antigua, establezca esa clave como `PROBE_KEY` de la sonda (la `key` de la sonda en los valores del chart de Helm, o `GLOBAL_PROBE_1_KEY` en `config.env`), reinicie la sonda y después elimine la fila nueva.
- O elija **Mover monitores** en la fila antigua y escoja la sonda nueva. Todos los monitores de la sonda antigua, en todos los proyectos, pasan a ella en un solo paso. Un monitor que ya se ejecuta en las dos conserva las dos. Después elimine la fila antigua.

Fije la clave para que no vuelva a cambiar: con el chart de Helm, establezca la `key` o el `existingSecret` de la sonda, o `gitops: argocd` (vea [Argo CD y `helm template`](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#argo-cd-and-helm-template) en la documentación del chart).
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
