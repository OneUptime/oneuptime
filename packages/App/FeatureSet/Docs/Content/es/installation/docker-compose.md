# Docker Compose

Ejecuta una instancia completa y gratuita de OneUptime en un solo servidor Linux con Docker Compose. Esta página te lleva de un servidor recién creado a una instancia en marcha, y después trata HTTPS, el endurecimiento para producción, las copias de seguridad, las actualizaciones y la desinstalación. Para trabajar en el código de OneUptime, consulta [Desarrollo local](/docs/installation/local-development).

:::cards
- [Instalar OneUptime](#instalar-oneuptime): De un servidor recién creado a tu primera cuenta, en cinco pasos.
- [Configurar HTTPS](#configurar-https): Deja que OneUptime obtenga un certificado, o pon delante tu propio proxy.
- [Lista de comprobación para producción](#lista-de-comprobación-para-producción): Lo que hay que resolver antes de que llegue el tráfico real.
- [Actualizar OneUptime](#actualizar-oneuptime): Pasa a la última versión.
:::

## Cómo funciona

Docker Compose ejecuta cada parte de OneUptime como un contenedor en tu servidor. Todo el tráfico entra por el contenedor `ingress`, que lo dirige a la `app`. La aplicación guarda sus datos en PostgreSQL y ClickHouse. Una sonda incluida ejecuta las comprobaciones de tus monitores y envía los resultados a través del ingress.

```mermaid title="El despliegue con Docker Compose"
flowchart TB
    Users["Usuarios<br/>y agentes"]
    Proxy["Tu proxy<br/>inverso,<br/>opcional"]
    Targets["Sitios que<br/>monitorizas"]
    subgraph Server["Tu servidor"]
        Ingress["ingress"]
        App["app"]
        Probe["probe-1,<br/>browser-runner"]
        Runner["global-runner"]
        subgraph Data["Almacenes de datos"]
            direction LR
            PG[("postgres")]
            CH[("clickhouse")]
        end
    end
    Users -->|HTTPS| Proxy
    Proxy -->|HTTP| Ingress
    Users -.->|"sin proxy"| Ingress
    Ingress --> App
    App --> PG
    App --> CH
    Probe -->|resultados| Ingress
    Runner -->|trabajos| App
    Probe -->|comprobaciones| Targets
    Data ~~~ Probe
    Data ~~~ Runner
```

| Servicio | Imagen | Qué hace |
| --- | --- | --- |
| `ingress` | `oneuptime/nginx` | Recibe todo el tráfico en los puertos 80 y 443 y lo dirige a la aplicación. Sirve HTTPS cuando OneUptime gestiona el certificado. |
| `app` | `oneuptime/app` | El panel, la API, las páginas de estado, la ingesta de telemetría y los procesos en segundo plano. |
| `probe-1` | `oneuptime/probe` | Una sonda global que ejecuta las comprobaciones de tus monitores. Usa la red del host. |
| `browser-runner` | `oneuptime/browser-runner` | Los navegadores en los que `probe-1` ejecuta los monitores sintéticos: Chromium y Firefox. Solo `probe-1` llega a él. Una sonda que ejecutes tú necesita uno propio: consulta [Ejecutar monitores sintéticos](/docs/probe/custom-probe#ejecutar-monitores-sintéticos). |
| `global-runner` | `oneuptime/runner` | El Runner global incluido, que ejecuta los pasos JavaScript de los runbooks y las correcciones de código de OneUptime AI de todos los proyectos. |
| `postgres` | `postgres:17` | Configuración y estado: monitores, incidentes, usuarios. Se guarda en el volumen `postgres`. |
| `clickhouse` | `clickhouse/clickhouse-server:26.8.80.15` | Telemetría: logs, métricas, trazas y excepciones. Se guarda en el volumen `clickhouse`. |
| `valkey` | `valkey/valkey:9.1-alpine` | Una caché que comparten varios servidores de OneUptime. Una sola `app` guarda su caché en su propio proceso, así que este servicio no se inicia por sí solo: lo inicia el perfil `ha` de `COMPOSE_PROFILES`, y también cualquier perfil de la superposición de escala. |

Una instalación nueva ejecuta `postgres:17`: `npm start` define `POSTGRES_VERSION=17` en `config.env` antes del primer arranque de PostgreSQL. Una instalación cuyo `config.env` no tiene `POSTGRES_VERSION` ejecuta `postgres:15` hasta que `npm run upgrade-postgres` la pasa a PostgreSQL 17 y al volumen `postgres-17`, como describe [Pasar PostgreSQL a una versión principal más reciente](#pasar-postgresql-a-una-versión-principal-más-reciente). El inicio rápido independiente ejecuta `postgres:15`.

Sin Valkey, la `app` guarda en su propia memoria lo que guardaría Valkey. Lo escribe en PostgreSQL cuando se detiene, así que al reiniciar o actualizar OneUptime no se pierde nada. Si se la mata o su servidor falla, se avisa igualmente a todos a quienes iba a avisar: solo se pierden los últimos segundos de algunos recuentos, y quien estuviera iniciando sesión en ese momento empieza de nuevo. Si más adelante das a OneUptime un Valkey, o lo vuelves a desactivar, los recuentos se trasladan también, y lo que no debe perderse se queda en PostgreSQL.

> [!NOTE]
> Para ejecutar el servicio `valkey`, añade `ha` a `COMPOSE_PROFILES` y define `VALKEY_HOST=valkey` en `config.env`. Ejecuta [Valkey](https://valkey.io), el fork con licencia BSD de Redis 7.2, configurado mediante los ajustes `VALKEY_*`. Sirve cualquier servidor que hable el protocolo de Redis: apunta `VALKEY_HOST` a un Redis gestionado si lo prefieres. Estos ajustes se llamaban `REDIS_*` hasta la 13.0.0; los nombres antiguos se siguen leyendo y el contenedor sigue respondiendo al nombre de host `redis`. Un `config.env` antiguo no necesita cambios: cuando su `VALKEY_HOST` o `REDIS_HOST` apunta al servicio `valkey` y nada lo inicia, `npm start` vacía ese ajuste y lo dice.

Para producción a gran escala, o cuando necesites alta disponibilidad, usa en su lugar el [chart de Helm](https://artifacthub.io/packages/helm/oneuptime/oneuptime) en Kubernetes: Docker Compose ejecuta una sola copia de cada servicio en un solo servidor. Consulta [Trasladar OneUptime](/docs/installation/move) para llevar una instalación a otro sitio, con sus datos y sus claves.

## Requisitos

Elige el tamaño del servidor según lo que vayas a ejecutar en él. La telemetría (logs, métricas, trazas) es lo que determina la memoria y el disco; consulta [Dimensionamiento y planificación de capacidad](/docs/installation/sizing) cuando conozcas tus volúmenes.

| | Recomendado | Mínimo para un homelab |
| --- | --- | --- |
| **Memoria** | 16 GB | 8 GB |
| **CPU** | 8 núcleos | 4 núcleos |
| **Disco** | 400 GB | 20 GB |
| **Sistema** | Ubuntu 22.04, u otro Linux basado en Debian, Ubuntu o RHEL | Lo mismo |
| **Arquitectura** | x86-64 (`amd64`) o ARM (`arm64`) | Lo mismo |

El mínimo para un homelab sirve para uso personal y experimental: hay quien ejecuta OneUptime en una Raspberry Pi.

Docker guarda las bases de datos de OneUptime bajo su raíz de datos, `/var/lib/docker`, en el disco del sistema salvo que la muevas. Cuando el disco grande del servidor es otro, consulta [Poner los datos de OneUptime en su propio disco](#poner-los-datos-de-oneuptime-en-su-propio-disco) antes del primer arranque.

También necesitas:

- **Docker** con el plugin **Docker Compose v2** (el comando `docker compose`).
- **Git**, para descargar OneUptime.
- **Node.js y npm**, que ejecutan los scripts `npm start` y `npm run update` que envuelven Docker Compose.
- **Los puertos 80, 443 y 4317** libres en el servidor. La tabla de abajo lista cada puerto que usa OneUptime en el host.

| Puerto del host | Lo usa | Ajuste | Para qué sirve |
| --- | --- | --- | --- |
| 80 | `ingress` | `ONEUPTIME_HTTP_PORT` | El panel, la API, la ingesta de telemetría y la validación de Let's Encrypt. |
| 443 | `ingress` | `STATUS_PAGE_HTTPS_PORT` | HTTPS para tu instancia cuando OneUptime gestiona el certificado, y para las páginas de estado y paneles en dominios personalizados. |
| 4317 | `ingress` | `ONEUPTIME_OTLP_GRPC_PORT` | OTLP sobre gRPC sin TLS, desde los exportadores de OpenTelemetry y desde tu propio proxy. Deja el ajuste vacío para cerrarlo. Consulta [Enviar OTLP sobre gRPC](#enviar-otlp-sobre-grpc). |
| 5400 | `postgres` | `DATABASE_PUBLISHED_PORT` | Permite que `npm run backup` y `restore.sh` lleguen a PostgreSQL desde el propio servidor. Solo se publica en `127.0.0.1`. |
| 3874 | `probe-1` | `GLOBAL_PROBE_1_PORT` | El servidor propio de la sonda. Nada fuera del servidor lo necesita. |
| 4100 | `browser-runner` | `GLOBAL_PROBE_1_BROWSER_RUNNER_PORT` | Donde `probe-1` le entrega las comprobaciones sintéticas, solo en `127.0.0.1`. Cuando otro programa ocupa el puerto, `npm start` lo dice: pon aquí uno que esté libre. |
| 5140, UDP y TCP | `probe-1` | `GLOBAL_PROBE_1_SYSLOG_RECEIVER_PORT` | El syslog de tus dispositivos de red. Consulta [Eventos de red](/docs/monitor/network-events). |
| 2055, 4739 y 6343, UDP | `probe-1` | `GLOBAL_PROBE_1_NETFLOW_RECEIVER_PORT`, `GLOBAL_PROBE_1_IPFIX_RECEIVER_PORT`, `GLOBAL_PROBE_1_SFLOW_RECEIVER_PORT` | NetFlow, IPFIX y sFlow de tus dispositivos de red. Consulta [Tráfico de red](/docs/monitor/network-traffic). |
| 162, UDP | `probe-1` | `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_PORT` | Traps SNMP. Si otro programa del servidor ocupa el puerto, define uno superior a 1024, como `1162`, y envía allí los traps de tus dispositivos. Consulta [Monitor de dispositivos de red](/docs/monitor/network-device-monitor). |

`probe-1` usa la red del host, así que escucha syslog, registros de flujo y traps SNMP en todas las direcciones del servidor. Deja que solo tus dispositivos de red lleguen a esos puertos a través de tu firewall. Para cerrar un receptor, pon su ajuste en `false` en `config.env` y ejecuta `npm start`: `GLOBAL_PROBE_1_SYSLOG_RECEIVER_ENABLED`, `GLOBAL_PROBE_1_NETFLOW_RECEIVER_ENABLED` (los tres puertos de flujo) o `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_ENABLED`. Un puerto de flujo puesto en `0` cierra solo ese puerto. La superposición de poca RAM, `docker-compose.low-ram.yml`, mantiene desactivados el receptor de syslog y el recolector de flujos.

No hace falta que estos puertos estén libres. Cuando otro programa ocupa uno, ese receptor queda desactivado y el resto de OneUptime funciona. El registro de la sonda dice qué puerto no pudo abrir, y `npm run doctor` nombra el ajuste que lo cambia.

También hay un [vídeo paso a paso](https://youtu.be/j1SWmMW2oL4) de la instalación.

## Instalar OneUptime

En un servidor nuevo con Ubuntu, Debian o una distribución basada en RHEL, un solo comando puede hacer por ti los pasos de abajo. Instala Docker, Git y Node.js si faltan, clona la rama release en una carpeta `oneuptime`, te pregunta la dirección que usará la gente y ejecuta `npm start`:

```bash
curl -fsSL https://oneuptime.com/install.sh | bash
```

También te pide el correo y la contraseña de la cuenta de administrador y tu servidor de correo, y Enter se salta cada pregunta. Cuando OneUptime está en marcha, ejecuta `npm run finish-setup`. Eso comprueba la cuenta de administrador, HTTPS, el correo, con un correo de prueba al administrador, la sonda y las copias de seguridad, y espera unos minutos a lo que llega por sí solo, como el certificado de Let's Encrypt. Termina con un resumen que dice qué hacer con cada cosa que no está hecha. Ejecuta `npm run finish-setup` en la carpeta `oneuptime` para volver a comprobarlo.

Para instalar sin preguntas, como desde cloud-init, da las respuestas como variables de entorno. Los comentarios del principio del instalador las enumeran todas. Este comando configura HTTPS con Let's Encrypt, la cuenta de administrador y el correo, y desactiva el registro:

```bash
curl -fsSL https://oneuptime.com/install.sh | \
  ONEUPTIME_HOST=oneuptime.example.com \
  ONEUPTIME_HTTPS_MODE=letsencrypt \
  ONEUPTIME_FIRST_ADMIN_EMAIL=admin@example.com \
  ONEUPTIME_FIRST_ADMIN_PASSWORD='a passphrase of 15 characters or more' \
  ONEUPTIME_SMTP_HOST=smtp.example.com \
  ONEUPTIME_SMTP_USERNAME=alerts@example.com \
  ONEUPTIME_SMTP_PASSWORD='your mail password' \
  ONEUPTIME_DISABLE_SIGNUP=true \
  bash
```

En un servidor con systemd, el instalador también hace que Docker se inicie en cada arranque (`systemctl enable docker`), para que OneUptime vuelva después de un reinicio.

Así se ejecuta OneUptime en producción: el instalador prepara la [instalación completa desde el repositorio](#instalación-completa-desde-el-repositorio) de más abajo, que `npm run update`, `npm run backup`, `npm run restore` y `npm run doctor` mantienen en marcha. El [inicio rápido independiente](#inicio-rápido-independiente-sin-clonar-sin-nodejs) sirve para probar OneUptime.

### Inicio rápido independiente (sin clonar, sin Node.js)

El inicio rápido ejecuta OneUptime desde un solo archivo, para probarlo: para un servidor del que dependes, usa el instalador de arriba. El inicio rápido no tiene ninguna de las herramientas de la instalación completa:

- `npm run update`, que añade los ajustes nuevos, aplica los valores predeterminados que cambiaron y se detiene antes de que una actualización salte una versión mayor: [Actualizar el inicio rápido](#actualizar-el-inicio-rápido) vuelve a descargar el archivo en su lugar.
- `npm run backup` y `npm run restore`, y lo que Configuración del servidor en el Admin Dashboard muestra de sus copias de seguridad: [Hacer copia de seguridad del inicio rápido](#hacer-copia-de-seguridad-del-inicio-rápido) lo hace a mano.
- `npm run doctor`, y las comprobaciones que hace `npm start` antes y después de iniciar OneUptime.
- Límites de memoria ajustados al servidor: con menos de 16 GB de memoria, defínelos tú mismo en `.env`, como muestra el encabezado del archivo.
- Los overlays low-RAM y scale.
- OTLP sobre gRPC en el puerto 4317, que abre la instalación completa: el inicio rápido solo lo abre mientras `.env` define `ONEUPTIME_OTLP_GRPC_PORT`, como muestra el encabezado del archivo.

Si ya tienes Docker con el complemento Compose v2 y quieres iniciar OneUptime sin clonar el repositorio ni instalar Node.js en el host, descarga el archivo independiente `compose.quickstart.yml`, con el perfil seccomp de la sonda a su lado, e inícialo en esa carpeta:

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml up -d
```

En el primer arranque, `init-secrets` genera secretos aleatorios de 256 bits en volúmenes persistentes de Docker para que los reinicios los reutilicen automáticamente, y la configuración de ClickHouse viene integrada directamente en el archivo Compose. El servicio `browser-runner` ejecuta los navegadores de tus monitores sintéticos aislados como en la instalación completa, con el perfil seccomp de `compose.quickstart.seccomp.json`: mantenlo en la misma carpeta, o el arranque se detiene antes de cambiar nada.

Para configurar un `HOST` personalizado, HTTPS, puertos, el correo electrónico o tus propios secretos, coloca un archivo `.env` estándar junto a `compose.quickstart.yml` y vuelve a ejecutar `docker compose -f compose.quickstart.yml up -d`. Cada ajuste que [`config.example.env`](https://github.com/OneUptime/oneuptime/blob/release/config.example.env) tiene para la aplicación, el ingress, la sonda y el runner funciona ahí, con el mismo valor predeterminado que en la instalación completa. Pon entre comillas simples un valor que contenga un `$` o un `#`, como `GLOBAL_EMAIL_SMTP_PASSWORD='p@ss$word #1'`: sin ellas, Compose lee el `$` como el inicio de una variable y el `#` como el inicio de un comentario.

Después, crea la cuenta de administrador con el enlace de registro que la aplicación escribe en su registro en cuanto está en marcha: solo ese enlace, que contiene el token de configuración del servidor, puede crear la primera cuenta. Esto lo encuentra:

```bash
docker compose -f compose.quickstart.yml logs app | grep "Create the admin account at"
```

Cuando algo no funciona, ejecuta el doctor del inicio rápido junto a `compose.quickstart.yml`. Se ejecuta con la propia imagen de OneUptime, en la red del inicio rápido, así que no necesita ni el repositorio ni Node.js:

```bash
docker compose -f compose.quickstart.yml run --rm doctor
```

Comprueba que PostgreSQL y ClickHouse responden (y Valkey, si `.env` indica uno) y que la aplicación está lista, pregunta a OneUptime qué ve de sí mismo, como hace `npm run doctor`, y lista lo que está mal, lo peor primero, cada cosa con su solución, y después lo que conviene saber pero no es un fallo, marcado con •, como qué productos están desactivados. Termina con `1` cuando algo marcado con ✗ necesita arreglo, y acepta `--json` y `--quiet` como `npm run doctor`. No ve los propios contenedores, y dice que ejecutes `docker compose -f compose.quickstart.yml ps` para verlos, salvo que le pases el socket de Docker, de solo lectura, para esa ejecución:

```bash
docker compose -f compose.quickstart.yml run --rm -u root -v /var/run/docker.sock:/var/run/docker.sock:ro doctor
```

:::details Ejecutar el inicio rápido independiente en Unraid con Compose Manager
Instala Compose Manager (o Compose Manager Plus) desde la pestaña Apps de Unraid y crea carpetas persistentes en un recurso compartido `appdata` respaldado por SSD o caché para que PostgreSQL, ClickHouse y los secretos generados queden fuera de `docker.img`:

```bash
mkdir -p /mnt/user/appdata/oneuptime/{postgres,clickhouse,server-secrets,agent-secrets}
```

En Unraid, abre Docker, haz clic en Add Stack y ponle al stack el nombre `oneuptime`. Pega `https://oneuptime.com/compose.quickstart.yml` en la pestaña Compose y reemplaza el bloque `volumes:` del final por este: los datos y los secretos van a esas carpetas, y los demás volúmenes se quedan en `docker.img`:

```yaml title="compose.quickstart.yml"
volumes:
  postgres:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/postgres
  clickhouse:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/clickhouse
  server-secrets:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/server-secrets
  agent-secrets:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/agent-secrets
  runner-secrets:
  postgres-secrets:
  clickhouse-secrets:
  valkey-secrets:
  ingress-secrets:
  valkey:
  clamav:
  browser-runner-key:
  telemetry-wal:
```

El stack también necesita `compose.quickstart.seccomp.json`, el perfil de seguridad de los navegadores de la sonda, junto a su archivo de Compose: sin él no arranca nada. Descárgalo en la carpeta del stack desde la terminal de Unraid (esta es la de un stack llamado `oneuptime`; si elegiste otro nombre u otra carpeta, usa esa):

```bash
curl -fsSL https://oneuptime.com/compose.quickstart.seccomp.json -o /boot/config/plugins/compose.manager/projects/oneuptime/compose.quickstart.seccomp.json
```

La WebGUI de Unraid ocupa los puertos 80 y 443, así que mueve OneUptime a otros puertos en la pestaña ENV y configura `HOST` con la dirección y el puerto de tu Unraid (o coloca tu proxy inverso delante con `HOST=oneuptime.example.com`, `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` y `TRUSTED_PROXY_HOPS=2`):

```ini title=".env"
HOST=192.168.1.50:8080
HTTP_PROTOCOL=http
ONEUPTIME_HTTP_PORT=8080
STATUS_PAGE_HTTPS_PORT=8443
```

En `compose.quickstart.yml`, `probe-1` se conecta a `ingress` a través de la red puente interna `oneuptime`, por lo que cambiar los puertos del host no desconecta la sonda incluida. Haz clic en Compose Up y abre `http://192.168.1.50:8080`.
:::

### Instalación completa desde el repositorio

:::steps
### Clona la rama release

La rama `release` contiene los archivos de la última versión.

```bash
git clone --depth 1 --single-branch --branch release https://github.com/OneUptime/oneuptime.git
cd oneuptime
```

### Crea config.env

Todos los ajustes de OneUptime están en `config.env`. Parte del ejemplo:

```bash
cp config.example.env config.env
```

`config.env` guardará todas las contraseñas y claves de tu instalación. `npm start` hace que solo tú puedas leerlo y escribirlo (modo `600`) antes de escribirlas, y avisa de un `config.env` que otros usuarios del servidor pueden leer. Consulta [Guardar los secretos en tu almacén de secretos](/docs/self-hosted/hardening#guardar-los-secretos-en-tu-almacén-de-secretos).

`config.example.env` lista los ajustes que más instalaciones cambian. Cualquier otro ajuste que lee el servidor de OneUptime también funciona en `config.env`, como `IDENTITY_LOGIN_RATE_LIMIT_PER_IP_PER_WINDOW=50` para el límite de intentos de inicio de sesión: `npm start` se lo pasa a OneUptime, y un ajuste que no defines conserva su valor predeterminado.

La [Referencia de ajustes](/docs/self-hosted/settings-reference) lista cada ajuste, con su valor predeterminado y el valor del chart de Helm que lo define.

`npm start` avisa de un nombre de `config.env` que ninguna parte de OneUptime lee, y nombra el ajuste que probablemente querías poner:

```text
  ! PORT in config.env is not a setting OneUptime reads, so it does nothing. Did you mean ONEUPTIME_HTTP_PORT?
```

Es solo un aviso: OneUptime arranca. `npm run doctor` dice lo mismo, con la solución. Las sondas y el runner que inicia Docker Compose toman sus propios ajustes `GLOBAL_PROBE_1_...`, `GLOBAL_PROBE_2_...` y `GLOBAL_RUNNER_...`; para dar otro ajuste a uno de ellos, añádelo al `environment` de ese servicio en un `docker-compose.override.yml`.

### Define el nombre de host

Abre `config.env` y define `HOST` con el nombre de dominio o la dirección IP que se usará para llegar a OneUptime, sin `http://`. Deja `localhost` solo para probar OneUptime en tu propio ordenador. Una dirección IPv6 va entre corchetes, como en una dirección web, y el puerto, si lo hay, detrás de ellos: `HOST=[2001:db8::1]:8080`.

```ini title="config.env"
HOST=oneuptime.example.com
```

### Inicia OneUptime

:::tabs
@tab npm
```bash
npm start
```
@tab Docker CLI
```bash
sh Scripts/Install/WithConfig.sh docker compose up --remove-orphans -d
```
Antes del primer arranque, sustituye tú mismo los secretos de marcador, como muestra [Genera secretos aleatorios](#genera-secretos-aleatorios): solo `npm start` lo hace por ti.

Un `docker compose` a secas lee `.env`, no `config.env`. Para ejecutarlo sin `WithConfig.sh`, enlaza una vez el uno con el otro: `ln -s config.env .env`. Aun así no añade la superposición de poca RAM (`ONEUPTIME_COMPOSE_OVERLAY=low-ram`), y da prioridad a las variables que exporta tu shell sobre las de `.env`. Si dependes de una de las dos cosas, usa `npm start` o `sh Scripts/Install/WithConfig.sh docker compose ...`.
:::

`npm start` comprueba primero el servidor: Docker, la memoria, el espacio en disco, los puertos que usa OneUptime y `HOST`. Se detiene ante cualquier cosa que impediría que OneUptime funcione, y dice qué cambiar. Después da a cada secreto de marcador de `config.env` su propio valor aleatorio, inicia OneUptime y espera a que responda cada parte. El primer arranque tarda varios minutos, mientras Docker descarga las imágenes y OneUptime crea sus bases de datos. Termina con **OneUptime is up!** y la dirección que debes abrir.

### Crea la primera cuenta

Abre el enlace de registro que `npm start` imprime después de **OneUptime is up!**, como `http://localhost/accounts/register?setup=...`, y regístrate. La primera cuenta de una instancia nueva pasa a ser su administrador maestro, que puede abrir el Admin Dashboard en `/admin`. Solo un enlace que contiene el token de configuración del servidor, `ONEUPTIME_SETUP_TOKEN` en `config.env`, puede crear esa cuenta: un registro sin él se rechaza, así que nadie que encuentre tu servidor antes que tú puede convertirse en su administrador. `npm run status-check` vuelve a imprimir el enlace. Cuando el servidor ya tiene una cuenta, el token deja de usarse.

Para crear la cuenta sin navegador, define `ONEUPTIME_FIRST_ADMIN_EMAIL` y `ONEUPTIME_FIRST_ADMIN_PASSWORD` (de 15 a 100 caracteres) en `config.env` antes del primer arranque: OneUptime crea la cuenta al arrancar, y después puedes borrar la contraseña de `config.env`. El instalador de `https://oneuptime.com/install.sh` te los pide.

Cualquiera que pueda llegar a la página puede registrarse después de ti. Para impedirlo, abre el Admin Dashboard, ve a **Ajustes > Autenticación** y desactiva **Permitir el registro**. Las personas que invites a un proyecto pueden seguir creando su cuenta. Para que el registro esté desactivado desde el primer arranque, define `DISABLE_SIGNUP=true` en `config.env` antes de él: OneUptime lo lee una sola vez, mientras el servidor es nuevo, y a partir de entonces decide el interruptor.

Después termina de configurar el servidor en `/admin/setup`, donde se configuran y prueban el correo, los SMS y las llamadas: consulta [Terminar de configurar el servidor](/docs/installation/self-hosting-guide#terminar-de-configurar-el-servidor).
:::

### Genera secretos aleatorios

`config.example.env` trae cada secreto como un marcador que es público en GitHub. `npm start` da a cada uno su propio valor aleatorio antes de iniciar nada, y nombra los ajustes que rellenó:

| Ajuste | Qué protege |
| --- | --- |
| `ONEUPTIME_SECRET` | Las llamadas entre los propios servicios de OneUptime. |
| `ENCRYPTION_SECRET` | Los secretos que guarda OneUptime, como tokens de integraciones y contraseñas SMTP, y los tokens de inicio de sesión que emite. |
| `DATABASE_PASSWORD`, `CLICKHOUSE_PASSWORD`, `VALKEY_PASSWORD` | Los tres almacenes de datos. |
| `REGISTER_PROBE_KEY` | El registro de sondas en tu instancia. |
| `GLOBAL_PROBE_1_KEY`, `GLOBAL_PROBE_2_KEY` | Las sondas globales que puede ejecutar Docker Compose (`probe-1` se ejecuta de forma predeterminada). |
| `GLOBAL_RUNNER_KEY` | El Runner global incluido, que ejecuta los pasos JavaScript y las correcciones de código con IA de todos los proyectos. |
| `ONEUPTIME_SETUP_TOKEN` | La creación de la primera cuenta de un servidor nuevo, la de su administrador: solo puede crearla un enlace de registro que lo contenga. Deja de usarse cuando el servidor ya tiene una cuenta. |

> [!IMPORTANT]
> Conserva los secretos una vez que OneUptime ha arrancado. PostgreSQL toma su contraseña solo cuando crea su base de datos, y cambiar más tarde solo `ENCRYPTION_SECRET` hace ilegibles todos los valores cifrados con el anterior: en su lugar, rótalo con `npm run rotate-encryption-secret`, que vuelve a cifrar cada valor guardado con la clave nueva. Por eso `npm start` define `DATABASE_PASSWORD` y `ENCRYPTION_SECRET` solo en una instalación nueva, antes de que PostgreSQL cree su base de datos.

Con la Docker CLI, haz que `config.env` sea solo tuyo y sustituye tú mismo los marcadores antes del primer arranque:

```bash
chmod 600 config.env
while grep -q "please-change-this-to-random-value" config.env; do
  sed -i "0,/please-change-this-to-random-value/{s/please-change-this-to-random-value/$(openssl rand -hex 32)/}" config.env
done
grep -c "please-change-this" config.env
```

El último comando imprime `0`: no queda ningún marcador. El bucle usa GNU `sed`, que tiene cualquier servidor Linux y que conserva el modo del archivo.

## Configurar HTTPS

OneUptime sirve HTTP sin cifrar hasta que eliges una de las tres formas de añadir HTTPS:

| | Dejar que OneUptime obtenga un certificado | Usar tu propio certificado | Usar tu propio proxy inverso |
| --- | --- | --- | --- |
| **Dónde termina TLS** | En el `ingress` de OneUptime, con un certificado gratuito de Let's Encrypt que renueva él mismo | En el `ingress` de OneUptime, con un certificado que le das: de tu propia autoridad de certificación, un certificado wildcard o uno que compraste | En tu proxy: Caddy, Nginx o un balanceador de carga |
| **Necesitas** | Un nombre de dominio público que apunte al servidor, y los puertos 80 y 443 accesibles desde internet | Un certificado para tu dominio y su clave privada | Un proxy, y un certificado para tu dominio |
| **Ajustes** | `PROVISION_SSL=true`, `HTTP_PROTOCOL=https` | `SSL_CERTIFICATE_FILE`, `SSL_CERTIFICATE_KEY_FILE`, `HTTP_PROTOCOL=https` | `PROVISION_SSL=false`, `HTTP_PROTOCOL=https`, `TRUSTED_PROXY_HOPS=2` |
| **Páginas de estado en dominios personalizados** | Funcionan sin configuración adicional | Certificados gratuitos con `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt`, o uno que subes para cada dominio | Tu proxy también tiene que servir esos dominios: consulta [Dominios personalizados detrás de tu propio proxy](#dominios-personalizados-detrás-de-tu-propio-proxy) |

Si pones páginas de estado o paneles en dominios personalizados, dejar que OneUptime gestione TLS es la configuración más sencilla: el ingress pide y sirve él mismo los certificados de esos dominios.

Con `HTTP_PROTOCOL=https`, OneUptime construye enlaces HTTPS, mantiene las cookies de inicio de sesión en HTTPS y pide a los navegadores que lleguen a tu `HOST` solo por HTTPS. Un navegador lo respeta durante un año, en todos los puertos de ese nombre, así que si `HOST` alguna vez tiene que responder de nuevo por HTTP simple, define `HSTS_MAX_AGE_SECONDS=0` en `config.env` un tiempo antes: los navegadores olvidan la regla en su siguiente visita.

### Dejar que OneUptime obtenga un certificado

:::steps
#### Apunta tu dominio al servidor

Crea un registro DNS `A` (o `AAAA` para IPv6) para tu dominio, con la dirección IP pública del servidor como valor. Con un registro `AAAA`, activa también IPv6 para OneUptime: consulta [Direcciones de los visitantes](#direcciones-de-los-visitantes).

#### Activa la obtención de certificados

Define estos valores en `config.env`:

```ini title="config.env"
HOST=oneuptime.example.com
PROVISION_SSL=true
HTTP_PROTOCOL=https
LETS_ENCRYPT_NOTIFICATION_EMAIL=ops@yourdomain.com
```

`HOST` tiene que ser un nombre de dominio: OneUptime no puede obtener un certificado para una dirección IP ni para `localhost`. Si `LETS_ENCRYPT_ACCOUNT_KEY` se deja vacío, OneUptime crea él mismo la clave de su cuenta de Let's Encrypt y la guarda en su base de datos, cifrada con `ENCRYPTION_SECRET`, así que una copia de seguridad de la base de datos también la guarda: `npm start` no escribe ninguna clave en `config.env`. `LETS_ENCRYPT_NOTIFICATION_EMAIL` recibe los avisos de renovación de Let's Encrypt.

#### Reinicia con los nuevos ajustes

```bash
npm start
```

#### Abre tu instancia por HTTPS

Abre `https://oneuptime.example.com`. OneUptime pide el certificado al arrancar y después lo revisa cada hora, y lo renueva cuando quedan menos de 30 días. Hasta que llega el primer certificado, normalmente en pocos minutos, el ingress sirve uno autofirmado temporal y tu navegador te avisa.
:::

### Pedir certificados a otro servidor ACME, o por DNS

OneUptime pide el certificado de `HOST` y los de los dominios personalizados a Let's Encrypt, que comprueba cada nombre conectándose a él en el puerto 80 desde internet. Unos ajustes de `config.env` lo cambian:

- **Otro servidor ACME.** `ACME_DIRECTORY_URL` los pide a una autoridad de certificación propia que hable ACME, como step-ca, HashiCorp Vault o Active Directory Certificate Services, a la que puede llegar un servidor sin acceso a internet; o a una pública que pida una vinculación de cuenta externa, como ZeroSSL o Sectigo.
- **El nombre de `HOST` por DNS (DNS-01).** `ACME_DNS_PROVIDER` demuestra el nombre de `HOST` con el registro TXT `_acme-challenge.<HOST>`, que OneUptime añade a través de la API de tu proveedor de DNS antes de la comprobación y quita después, para que el puerto 80 pueda seguir cerrado a internet. Funciona con Cloudflare y Amazon Route 53. Los dominios personalizados son nombres de sus propietarios, en zonas en las que OneUptime no puede escribir: se siguen comprobando en el puerto 80.

Defínelos junto a los ajustes de [Dejar que OneUptime obtenga un certificado](#dejar-que-oneuptime-obtenga-un-certificado) y reinicia con `npm start`. Un `config.env` anterior a estos ajustes no tiene sus líneas: `npm run update` las añade.

#### Tu propio servidor ACME

Con step-ca, por ejemplo, en una red a la que no llega internet:

```ini title="config.env"
HOST=oneuptime.example.internal
PROVISION_SSL=true
HTTP_PROTOCOL=https
ACME_DIRECTORY_URL=https://ca.example.internal/acme/acme/directory
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

OneUptime se conecta al servidor ACME por HTTPS, así que tiene que confiar en el certificado del servidor: pon la raíz de tu autoridad de certificación en el archivo que nombra `TRUSTED_CA_CERTIFICATES_FILE` (consulta [Confiar en tu propia autoridad de certificación](#confiar-en-tu-propia-autoridad-de-certificación)). Sin ella, el pedido falla y lo dice. Después, el servidor ACME comprueba el nombre de `HOST` en el puerto 80 del servidor, o por DNS con `ACME_DNS_PROVIDER`. Los navegadores confían en el certificado cuando los dispositivos en los que se ejecutan confían en tu autoridad de certificación, y `npm run doctor` también lo comprueba contra ese archivo.

Para un servidor ACME que pide una vinculación de cuenta externa, define el ID de clave y la clave HMAC que te muestra, aquí los de ZeroSSL:

```ini title="config.env"
ACME_DIRECTORY_URL=https://acme.zerossl.com/v2/DV90
ACME_EAB_KID=your-eab-key-id
ACME_EAB_HMAC_KEY=your-eab-hmac-key
```

OneUptime espacia sus pedidos para no superar los límites de frecuencia de Let's Encrypt solo cuando pide a Let's Encrypt. Un certificado que dura menos de 90 días, como los de step-ca (24 horas salvo que lo cambies), se renueva, y **Estado de OneUptime** y `npm run doctor` avisan de él, en la misma proporción de su vida que uno de 90 días: el de `HOST` se renueva en su último tercio, 8 horas antes de que caduque un certificado de 24 horas.

#### Demostrar el nombre de HOST por DNS

Con Cloudflare, crea un token de API en **My Profile > API Tokens** con los permisos **Zone > Zone > Read** y **Zone > DNS > Edit** para la zona que contiene `HOST`:

```ini title="config.env"
ACME_DNS_PROVIDER=cloudflare
ACME_DNS_CLOUDFLARE_API_TOKEN=your-api-token
```

Con Amazon Route 53, indica la clave de acceso de un usuario de IAM:

```ini title="config.env"
ACME_DNS_PROVIDER=route53
ACME_DNS_ROUTE53_ACCESS_KEY_ID=your-access-key-id
ACME_DNS_ROUTE53_SECRET_ACCESS_KEY=your-secret-access-key
# Optional: found by HOST's name when empty.
ACME_DNS_ROUTE53_HOSTED_ZONE_ID=Z0123456789ABCDEFGHIJ
```

En una instancia EC2, deja vacía la clave de acceso para usar en su lugar el rol del perfil de la instancia, y pon el límite de saltos de metadatos de la instancia en 2, para que los contenedores lleguen a él. El usuario o el rol de IAM necesita estos permisos:

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Action": "route53:ChangeResourceRecordSets",
      "Resource": "arn:aws:route53:::hostedzone/Z0123456789ABCDEFGHIJ"
    },
    {
      "Effect": "Allow",
      "Action": ["route53:GetChange", "route53:ListHostedZonesByName"],
      "Resource": "*"
    }
  ]
}
```

OneUptime espera hasta que Route 53 sirve el registro en todos sus servidores de nombres antes de que el servidor ACME lo compruebe. Cuando un pedido falla, **Estado de OneUptime**, en el Admin Dashboard, dice por qué, tal como respondió el proveedor de DNS: un token o una clave que no acepta, un permiso que falta o ninguna zona que contenga `HOST`. Un registro que OneUptime no puede quitar después de un pedido no hace daño: el registro de OneUptime lo nombra, y puedes quitarlo a mano.

### Usar tu propio certificado

El ingress de OneUptime sirve `HOST` por HTTPS con un certificado que ya tienes: uno que emitió tu propia autoridad de certificación, un certificado wildcard o uno que compraste. No hay ningún proxy delante, y no se pide nada a Let's Encrypt.

:::steps
#### Pon el certificado en la carpeta certs

Copia el certificado, seguido de su cadena, y su clave privada en la carpeta `certs` de la carpeta de OneUptime, y deja la clave solo para su propietario:

```bash
cp /path/to/fullchain.pem certs/oneuptime.crt
cp /path/to/privkey.pem certs/oneuptime.key
chmod 600 certs/oneuptime.key
```

Ambos archivos están en formato PEM. El archivo del certificado empieza por `-----BEGIN CERTIFICATE-----`: primero el certificado de tu dominio, después los certificados de las autoridades que lo emitieron, como los guarda `fullchain.pem`. El archivo de la clave empieza por `-----BEGIN PRIVATE KEY-----`, o una línea parecida, y no tiene frase de contraseña, que el ingress no puede escribir: `openssl pkey -in key.pem -out key-without-passphrase.pem` la escribe sin ella. Un archivo `.pfx` o `.p12` da ambos con `openssl pkcs12 -in cert.pfx -nokeys -out oneuptime.crt` y `openssl pkcs12 -in cert.pfx -nocerts -nodes -out oneuptime.key`. Git deja en paz tus archivos de la carpeta `certs`.

#### Nombra los archivos en config.env

```ini title="config.env"
HOST=oneuptime.example.com
HTTP_PROTOCOL=https
PROVISION_SSL=false
SSL_CERTIFICATE_FILE=./certs/oneuptime.crt
SSL_CERTIFICATE_KEY_FILE=./certs/oneuptime.key
```

El certificado tiene que cubrir `HOST`: su nombre, o un nombre comodín como `*.example.com`. Ambas rutas empiezan por `./certs/`: Docker Compose monta esa carpeta, de solo lectura, en el ingress, y ninguna otra carpeta de este servidor. Un `config.env` anterior a estos ajustes no tiene las líneas: `npm run update` las añade.

#### Reinicia con los nuevos ajustes del certificado

```bash
npm start
```

`npm start` comprueba primero los archivos, como hace el ingress. Se detiene cuando falta un archivo, cuando la clave no es la del certificado, cuando el certificado no cubre `HOST`, ha caducado o va después de su cadena, y cuando `PROVISION_SSL=true` pediría además otro certificado para `HOST`. Dice qué cambiar, y con qué certificado se sirve `HOST` cuando no hay nada mal. `npm run doctor` dice lo mismo.

#### Abre tu instancia y mira tu certificado

Abre `https://oneuptime.example.com`. Tu navegador muestra tu certificado.
:::

Para renovar el certificado, copia los archivos nuevos sobre los antiguos, con los mismos nombres. El ingress los vuelve a leer cada minuto y sirve el certificado nuevo en uno o dos minutos, sin reiniciar. Solo sirve un par que pasa sus comprobaciones: un certificado renovado con la clave antigua, por ejemplo, no se sirve. Entonces el ingress mantiene el certificado que tiene y dice por qué en su registro, `docker compose logs ingress`.

**Estado de OneUptime**, en el Admin Dashboard, avisa 14 días antes de que caduque el certificado con el que se sirve `HOST`, y envía un correo a los administradores del servidor. También dice cuándo el ingress sirve en su lugar su certificado temporal, lo que ocurre cuando nunca ha podido servir el tuyo, y dónde mirar.

El [inicio rápido independiente](#inicio-rápido-independiente-sin-clonar-sin-nodejs) monta del mismo modo en su ingress la carpeta `certs` que está junto a `compose.quickstart.yml`: copia ahí los archivos, pon las mismas líneas en su `.env` y ejecuta `docker compose -f compose.quickstart.yml up -d`. Si la carpeta no existe, Docker la crea cuando arranca el inicio rápido, con root como propietario en Linux: créala tú antes con `mkdir certs` para copiar archivos en ella sin `sudo`. El inicio rápido no tiene un `npm start` que compruebe los archivos: si su ingress no los sirve, `docker compose -f compose.quickstart.yml logs ingress` dice por qué.

### Usar tu propio proxy inverso

Estos pasos ejecutan el proxy en el mismo servidor que OneUptime. Si tu proxy se ejecuta en otra máquina, sáltate el primer paso, apunta el proxy al puerto 80 de este servidor y, con el firewall de tu proveedor de nube, deja que solo el proxy llegue a los puertos 80 y 443: un visitante que llega a OneUptime sin pasar por el proxy puede elegir la dirección con la que OneUptime lo cuenta.

:::steps
#### Saca el ingress de los puertos 80 y 443

El proxy necesita los puertos 80 y 443, así que mueve el ingress a otros puertos, publicados solo en la dirección de loopback `127.0.0.1` de este servidor, para que los visitantes lleguen a OneUptime únicamente a través de tu proxy:

```ini title="config.env"
ONEUPTIME_HTTP_PORT=127.0.0.1:8080
STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443
ONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:4317
```

La última línea mantiene también el puerto de OTLP sobre gRPC en la dirección de loopback, donde [tu proxy puede alcanzarlo](#a-través-de-tu-propio-proxy).

La sonda usa la red del host y llega a OneUptime a través de `http://localhost`. `npm start` la mueve al nuevo puerto del ingress, `http://localhost:8080`, y lo indica.

#### Indica a OneUptime que está detrás de un proxy

```ini title="config.env"
HOST=oneuptime.example.com
HTTP_PROTOCOL=https
PROVISION_SSL=false
TRUSTED_PROXY_HOPS=2
```

`HTTP_PROTOCOL=https` hace que los enlaces que construye OneUptime usen HTTPS. `TRUSTED_PROXY_HOPS=2` cuenta tu proxy y el ingress de OneUptime, de modo que OneUptime lee la dirección real del visitante para las listas de IP permitidas y los límites de tasa. Añade uno por cada proxy adicional que añada datos a `X-Forwarded-For`, como una CDN o un balanceador de carga.

#### Reinicia OneUptime en los nuevos puertos

```bash
npm start
```

`npm start` comprueba OneUptime donde el ingress escucha ahora, `127.0.0.1:8080`, y termina con **OneUptime is up!**

Ahora solo este servidor llega al ingress. El ingress dirige las solicitudes por nombre de host: solo `HOST` y `localhost` llegan a toda la aplicación, y cualquier otro nombre, incluida la dirección `127.0.0.1`, se trata como un dominio de página de estado. Por eso tu proxy reenvía `HOST`, el nombre que pidió el navegador, la sonda llama a `http://localhost:8080`, y la comprobación con la que termina `npm start`, igual que `npm run doctor`, se conecta a `127.0.0.1:8080` con el nombre de host `localhost:8080`.

#### Configura el proxy

:::tabs
@tab Caddy
```text title="Caddyfile"
oneuptime.example.com {
	reverse_proxy localhost:8080
}
```
Caddy obtiene y renueva el certificado él mismo, redirige HTTP a HTTPS y deja pasar las conexiones WebSocket. Recarga Caddy después de cambiar el archivo, por ejemplo con `sudo systemctl reload caddy`.

`config.env` mantiene los ajustes de los pasos anteriores: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` y `TRUSTED_PROXY_HOPS=2`, que cuenta a Caddy y al ingress. Después, `npm run doctor -- --all` dice `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Nginx
```nginx title="/etc/nginx/conf.d/oneuptime.conf"
map $http_upgrade $oneuptime_connection_upgrade {
    default upgrade;
    ""      close;
}

server {
    listen 80;
    listen [::]:80;
    server_name oneuptime.example.com;
    return 301 https://$host$request_uri;
}

server {
    listen 443 ssl http2;
    listen [::]:443 ssl http2;
    server_name oneuptime.example.com;

    ssl_certificate     /etc/letsencrypt/live/oneuptime.example.com/fullchain.pem;
    ssl_certificate_key /etc/letsencrypt/live/oneuptime.example.com/privkey.pem;

    # The limits OneUptime's own ingress uses.
    client_max_body_size 50M;
    proxy_read_timeout 300s;
    proxy_send_timeout 300s;

    proxy_http_version 1.1;
    proxy_set_header Host $host;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    proxy_set_header X-Forwarded-Proto $scheme;
    proxy_set_header Upgrade $http_upgrade;
    proxy_set_header Connection $oneuptime_connection_upgrade;

    location / {
        proxy_pass http://127.0.0.1:8080;
    }

    # OpenTelemetry over gRPC.
    location /opentelemetry.proto.collector. {
        grpc_pass grpc://127.0.0.1:4317;
    }
}
```
Las rutas de los certificados son donde Certbot guarda un certificado de Let's Encrypt; usa las rutas de tu propio certificado si viene de otro sitio. Comprueba el archivo y recarga Nginx con `sudo nginx -t && sudo systemctl reload nginx`.

En Red Hat Enterprise Linux, los sistemas basados en él como Rocky Linux y AlmaLinux, y Fedora, SELinux no deja que Nginx se conecte a OneUptime, y los visitantes reciben **502 Bad Gateway** hasta que ejecutes `sudo setsebool -P httpd_can_network_connect on`.

`config.env` mantiene los ajustes de los pasos anteriores: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` y `TRUSTED_PROXY_HOPS=2`, que cuenta a Nginx y al ingress. Después, `npm run doctor -- --all` dice `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Traefik
Ejecuta Traefik en este servidor como servicio, o en un contenedor con `network_mode: host`, para que llegue a `127.0.0.1:8080`. Su configuración estática nombra los puntos de entrada, un resolvedor de certificados y un tiempo de espera de lectura más largo, y un archivo de configuración dinámica envía `HOST` a OneUptime:

```yaml title="/etc/traefik/traefik.yml"
entryPoints:
  web:
    address: ":80"
    http:
      redirections:
        entryPoint:
          to: websecure
          scheme: https
  websecure:
    address: ":443"
    transport:
      respondingTimeouts:
        readTimeout: 300s

certificatesResolvers:
  letsencrypt:
    acme:
      email: ops@example.com
      storage: /etc/traefik/acme.json
      httpChallenge:
        entryPoint: web

providers:
  file:
    directory: /etc/traefik/dynamic
```

```yaml title="/etc/traefik/dynamic/oneuptime.yml"
http:
  routers:
    oneuptime:
      rule: Host(`oneuptime.example.com`)
      entryPoints:
        - websecure
      service: oneuptime
      tls:
        certResolver: letsencrypt
  services:
    oneuptime:
      loadBalancer:
        servers:
          - url: http://127.0.0.1:8080
```
Traefik obtiene y renueva el certificado él mismo, transmite el nombre de host, define `X-Forwarded-Proto` y `X-Forwarded-For` en lugar de los que envíe un visitante, y deja pasar las conexiones WebSocket y los streams de MCP. A partir de Traefik 3, termina una solicitud que no ha leído en 60 segundos, como una subida larga: `readTimeout` le da los 300 segundos del propio ingress de OneUptime. No limita el cuerpo de las solicitudes, y el ingress de OneUptime rechaza uno de más de 50 MB. Reinicia Traefik después de cambiar su configuración estática; el archivo dinámico lo vuelve a leer él solo.

Las etiquetas de Docker en el ingress de OneUptime pueden ocupar el lugar del archivo dinámico. Para ello, indica Docker como proveedor en la configuración estática en lugar de `file`, y monta `/var/run/docker.sock` en Traefik cuando se ejecute en un contenedor:

```yaml title="/etc/traefik/traefik.yml"
providers:
  docker:
    exposedByDefault: false
```

Crea `docker-compose.override.yml` junto a `docker-compose.yml`, o añade esto al que ya tienes; `npm start` y `npm run update` lo leen:

```yaml title="docker-compose.override.yml"
services:
  ingress:
    labels:
      - traefik.enable=true
      - traefik.http.routers.oneuptime.rule=Host(`oneuptime.example.com`)
      - traefik.http.routers.oneuptime.entrypoints=websecure
      - traefik.http.routers.oneuptime.tls.certresolver=letsencrypt
      - traefik.http.services.oneuptime.loadbalancer.server.port=7849
```

Después ejecuta `npm start`. Los puntos de entrada, el resolvedor de certificados y el tiempo de espera de lectura se quedan en la configuración estática, porque las etiquetas no pueden fijarlos. `7849` es el puerto en el que el ingress recibe HTTP dentro de su contenedor.

Con el proxy de Cloudflare también delante de Traefik, lista las direcciones de Cloudflare en `forwardedHeaders.trustedIPs` del punto de entrada, para que Traefik conserve la dirección del visitante que envía Cloudflare, y define `TRUSTED_PROXY_HOPS=3`: Cloudflare, Traefik y el ingress.

`config.env` mantiene los ajustes de los pasos anteriores: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` y `TRUSTED_PROXY_HOPS=2`, que cuenta a Traefik y al ingress. Después, `npm run doctor -- --all` dice `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab HAProxy
HAProxy lee el certificado, seguido de su cadena, y su clave de un solo archivo: `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`. Conserva la sección `global` de `/etc/haproxy/haproxy.cfg` y pon estas secciones después de ella, en lugar del resto:

```text title="/etc/haproxy/haproxy.cfg"
defaults
    mode http
    option forwardfor
    timeout connect 5s
    timeout client  300s
    timeout server  300s
    # WebSocket connections stay open this long while quiet.
    timeout tunnel  1h

frontend oneuptime_http
    bind :::80 v4v6
    http-request redirect scheme https code 301

frontend oneuptime_https
    bind :::443 v4v6 ssl crt /etc/haproxy/certs/oneuptime.example.com.pem alpn h2,http/1.1
    http-request set-header X-Forwarded-Proto https
    default_backend oneuptime

backend oneuptime
    server ingress 127.0.0.1:8080
```
`:::443 v4v6` acepta visitantes por IPv6 e IPv4. HAProxy transmite el nombre de host tal como lo envió el navegador, `option forwardfor` añade la dirección del visitante a `X-Forwarded-For`, y `timeout tunnel` mantiene abiertas las conexiones WebSocket mientras están en silencio. No limita el cuerpo de las solicitudes, y el ingress de OneUptime rechaza uno de más de 50 MB. Comprueba el archivo y recarga HAProxy con `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy`.

`config.env` mantiene los ajustes de los pasos anteriores: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` y `TRUSTED_PROXY_HOPS=2`, que cuenta a HAProxy y al ingress. Después, `npm run doctor -- --all` dice `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Apache
En Debian y Ubuntu, activa los módulos que necesita el sitio:

```bash
sudo a2enmod ssl http2 proxy proxy_http headers
```

```apache title="/etc/apache2/sites-available/oneuptime.conf"
<VirtualHost *:80>
    ServerName oneuptime.example.com
    Redirect permanent / https://oneuptime.example.com/
</VirtualHost>

<VirtualHost *:443>
    ServerName oneuptime.example.com
    Protocols h2 http/1.1

    SSLEngine on
    SSLCertificateFile    /etc/letsencrypt/live/oneuptime.example.com/fullchain.pem
    SSLCertificateKeyFile /etc/letsencrypt/live/oneuptime.example.com/privkey.pem

    # The host name the browser sent, the scheme, and the limits OneUptime's own ingress uses.
    ProxyPreserveHost On
    RequestHeader set X-Forwarded-Proto "https"
    ProxyTimeout 300
    LimitRequestBody 52428800

    # Some page addresses hold a name with a slash in it, such as qemu%2F100.
    AllowEncodedSlashes NoDecode

    # Everything goes to OneUptime, WebSocket connections included.
    ProxyPass        / http://127.0.0.1:8080/ nocanon upgrade=websocket
    ProxyPassReverse / http://127.0.0.1:8080/
</VirtualHost>
```
Apache añade él mismo la dirección del visitante a `X-Forwarded-For`. `upgrade=websocket` necesita Apache 2.4.47 o posterior. Las rutas de los certificados son donde Certbot guarda un certificado de Let's Encrypt; usa las rutas de tu propio certificado si viene de otro sitio. Activa el sitio y recarga Apache con `sudo a2ensite oneuptime && sudo apachectl configtest && sudo systemctl reload apache2`.

En Red Hat Enterprise Linux, los sistemas basados en él como Rocky Linux y AlmaLinux, y Fedora, SELinux no deja que Apache se conecte a OneUptime, y los visitantes reciben **503 Service Unavailable** hasta que ejecutes `sudo setsebool -P httpd_can_network_connect on`.

`config.env` mantiene los ajustes de los pasos anteriores: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` y `TRUSTED_PROXY_HOPS=2`, que cuenta a Apache y al ingress. Después, `npm run doctor -- --all` dice `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Cloudflare Tunnel
Cloudflare termina TLS en su borde, y `cloudflared`, en este servidor, lleva cada solicitud al ingress, así que ningún puerto de este servidor tiene que estar abierto a internet. Crea el túnel con `cloudflared tunnel create oneuptime`, que escribe su archivo de credenciales, y apunta `HOST` a él con `cloudflared tunnel route dns oneuptime oneuptime.example.com`. Después mueve el archivo de credenciales a `/etc/cloudflared` y envía `HOST` al ingress:

```yaml title="/etc/cloudflared/config.yml"
tunnel: <tunnel ID>
credentials-file: /etc/cloudflared/<tunnel ID>.json

ingress:
  - hostname: oneuptime.example.com
    service: http://localhost:8080
  - service: http_status:404
```
Ejecuta `cloudflared` en este servidor como servicio, o en un contenedor con `network_mode: host`, para que llegue a `localhost:8080`, y reinícialo después de cambiar el archivo. En un túnel que gestionas desde el panel de Cloudflare, dirige allí `HOST` al servicio `http://localhost:8080`.

Cloudflare transmite el nombre de host, envía `X-Forwarded-Proto`, añade la dirección del visitante a `X-Forwarded-For` y deja pasar las conexiones WebSocket. Termina una solicitud con el error 524 cuando OneUptime tarda más de 100 segundos en responderla, mientras que el propio ingress de OneUptime espera 300 segundos. Acepta cuerpos de solicitud de hasta 100 MB en sus planes Free y Pro, más que los 50 MB que acepta el ingress de OneUptime.

Cloudflare solo transmite los nombres que sirve: las páginas de estado, los paneles y los formularios en sus propios dominios llegan al túnel solo como zonas de tu cuenta de Cloudflare, cada una dirigida al túnel con una regla propia por encima de la última, o como nombres de host personalizados de Cloudflare for SaaS.

`config.env` mantiene los ajustes de los pasos anteriores: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` y `TRUSTED_PROXY_HOPS=2`, que cuenta a Cloudflare y al ingress, ya que `cloudflared` no añade ninguna dirección a `X-Forwarded-For`. Después, `npm run doctor -- --all` dice `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab AWS ALB
Un Application Load Balancer termina TLS con un certificado de AWS Certificate Manager y reenvía cada solicitud al puerto 80 de este servidor. Como con cualquier proxy en otra máquina, sáltate el primer paso de arriba: el ingress se queda en los puertos 80 y 443, y solo el grupo de seguridad del balanceador de carga puede llegar a ellos. Configura el balanceador de carga con:

- Un grupo de destino con el protocolo `HTTP` y el puerto `80`, este servidor como destino y comprobaciones de estado en la ruta `/status/live`, que OneUptime responde sea cual sea el nombre de host.
- Un agente de escucha para `HTTPS` en el puerto 443, con tu certificado, que reenvía al grupo de destino, y otro para `HTTP` en el puerto 80 que redirige a HTTPS.
- Un tiempo de espera de inactividad de 300 segundos en los atributos del balanceador de carga, en lugar de 60, tanto como el propio ingress de OneUptime espera sus respuestas más lentas.

El balanceador de carga transmite el nombre de host, envía `X-Forwarded-Proto`, añade la dirección del visitante a `X-Forwarded-For` y deja pasar las conexiones WebSocket. No limita el cuerpo de las solicitudes, y el ingress de OneUptime rechaza uno de más de 50 MB.

`config.env` mantiene los ajustes del paso que indica a OneUptime que está detrás de un proxy: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` y `TRUSTED_PROXY_HOPS=2`, que cuenta al balanceador de carga y al ingress. Después, `npm run doctor -- --all` dice `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
:::

Todos ellos envían `X-Forwarded-Proto`, que indica a OneUptime que un visitante llegó por HTTPS. Cualquier otro proxy también tiene que enviarlo, o las cookies de inicio de sesión de las páginas de estado y los paneles en tus dominios personalizados no se conservan en HTTPS.

#### Abre tu instancia a través del proxy

Abre `https://oneuptime.example.com`. Deberías ver la página de inicio de sesión de OneUptime, servida con el certificado de tu proxy.
:::

> [!NOTE]
> OpenTelemetry también llega a OneUptime a través de tu proxy: sobre HTTP en `/otlp`, y sobre gRPC, como explica [A través de tu propio proxy](#a-través-de-tu-propio-proxy).

### Deja pasar las sondas, los agentes y la CLI por un firewall

Un firewall de aplicaciones web delante de OneUptime, como el de Cloudflare o AWS WAF, puede rechazar solicitudes que no vienen de un navegador. Los programas de OneUptime dicen su nombre en la cabecera `User-Agent` de cada solicitud, así que puedes escribir una regla que los deje pasar:

| Programa | `User-Agent` |
| --- | --- |
| [Sondas](/docs/probe/custom-probe) | `OneUptime-Probe/19.0.0` |
| Agentes en tus [servidores](/docs/monitor/server-monitor), [hosts de Docker](/docs/telemetry/docker-host) y [clústeres de Kubernetes](/docs/telemetry/kubernetes-agent) | `OneUptime-Agent/19.0.0` |
| El agente de IA para Kubernetes | `oneuptime-kubernetes-ai-agent/19.0.0` |
| Los demás [agentes de IA para la infraestructura](/docs/ai/infrastructure-ai-agents) | `oneuptime-resource-ai-agent/19.0.0` |
| [Runners](/docs/runbooks/agents) | `OneUptime-Runner/19.0.0` |
| La [CLI](/docs/cli/index) | `OneUptime-CLI/19.0.0` |
| El [SIP Voice Gateway](/docs/self-hosted/air-gapped-sms-and-calls) | `OneUptime-SipVoiceGateway/19.0.0` |
| `npm run doctor`, `oneuptime backup-check-in` | `OneUptime/19.0.0` |

Compara cada nombre hasta su barra: la versión que la sigue cambia con cada versión publicada. Cualquiera puede enviar estos nombres, así que haz que la regla omita solo las comprobaciones de bots y navegadores; OneUptime comprueba por sí mismo la clave de cada programa. Los OpenTelemetry Collectors y los SDK envían nombres propios, y lo que una sonda [transmite para otros sistemas](/docs/probe/incoming-request-ingress) conserva el `User-Agent` de quien lo envió.

### Dominios personalizados detrás de tu propio proxy

Las páginas de estado, los paneles y los formularios en sus propios dominios también llegan a OneUptime a través de tu proxy, así que el proxy tiene que servir cada uno de esos dominios por HTTPS. Dos configuraciones lo hacen sin ningún cambio en el proxy cuando alguien añade un dominio, y solo para un dominio cuyo registro CNAME ha verificado OneUptime:

| | Caddy pide los certificados | HAProxy pasa los dominios a OneUptime |
| --- | --- | --- |
| **Quién pide el certificado de un dominio** | Caddy, la primera vez que alguien abre el dominio | OneUptime, a Let's Encrypt, una vez verificado el dominio |
| **El certificado de HOST** | El de Caddy | El de tu proxy |
| **Ajustes** | Los de los pasos anteriores | `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt`, `INGRESS_PROXY_PROTOCOL=true`, `TRUSTED_PROXY_HOPS=1` |

Nginx no hace ninguna de las dos cosas: no pide certificados y, mientras termina TLS para `HOST`, no puede además pasar otros nombres enteros y seguir identificando a cada visitante ante OneUptime. Detrás de Nginx, sube un certificado para cada dominio en sus **Más campos**, o pon Caddy o HAProxy delante de OneUptime en su lugar.

#### Deja que Caddy pida los certificados

Antes de pedir un certificado para un nombre que no tiene, Caddy pregunta a OneUptime. `GET /status-page-api/custom-domain-allowed?domain=<name>` responde `200` para el dominio de una página de estado, un panel o un formulario cuyo registro CNAME ha verificado OneUptime, y `404` para cualquier otro nombre, así que nadie puede hacer que Caddy pida certificados para nombres propios. Sustituye el Caddyfile de los pasos anteriores por:

```text title="Caddyfile"
{
	on_demand_tls {
		ask http://localhost:8080/status-page-api/custom-domain-allowed
	}
}

oneuptime.example.com {
	reverse_proxy localhost:8080
}

https:// {
	tls {
		on_demand
	}
	reverse_proxy localhost:8080
}
```

Recarga Caddy, por ejemplo con `sudo systemctl reload caddy`. `config.env` mantiene los ajustes de los pasos anteriores, incluido `TRUSTED_PROXY_HOPS=2`: Caddy sustituye cualquier `X-Forwarded-For` que envíe un visitante por la dirección que ve.

La primera visita a un dominio recién verificado espera unos segundos mientras Caddy pide su certificado. Un dominio verificado en el último minuto puede responder `404` hasta que pase el minuto, ya que OneUptime guarda cada respuesta un minuto. Caddy transmite cada nombre tal como lo envió el navegador, así que OneUptime sirve la página de estado, el panel o el formulario de ese dominio.

#### Pasa los dominios a OneUptime con HAProxy

Aquí HAProxy termina TLS para `HOST` con su propio certificado y pasa entero cualquier otro nombre al ingress de OneUptime, que pide el certificado de cada dominio a Let's Encrypt y lo sirve, como hace sin ningún proxy delante. Una conexión pasada entera no tiene ningún `X-Forwarded-For` al que el proxy pueda añadir el visitante, así que HAProxy identifica a cada visitante con el protocolo PROXY, en cada conexión que abre al ingress, incluidas las de `HOST`. El ingress añade entonces la única entrada de `X-Forwarded-For` que cuenta OneUptime, así que `TRUSTED_PROXY_HOPS` vuelve a `1`.

El ingress ve llegar las conexiones de HAProxy desde la puerta de enlace de la red Docker de OneUptime. Imprime su dirección:

```bash
docker network ls --quiet --filter name=_oneuptime | xargs docker network inspect --format '{{range .IPAM.Config}}{{.Gateway}} {{end}}'
```

Ponla en `config.env`, en lugar de `172.18.0.1`, junto a los ajustes de los pasos anteriores:

```ini title="config.env"
TRUSTED_PROXY_HOPS=1
CUSTOM_DOMAIN_CERTIFICATES=letsencrypt
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=172.18.0.1
```

HAProxy lee el certificado de `HOST`, seguido de su cadena, y su clave de un solo archivo: `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`.

```text title="/etc/haproxy/haproxy.cfg"
defaults
    timeout connect 5s
    timeout client  300s
    timeout server  300s
    timeout tunnel  1h

# Port 80: HOST goes to HTTPS. Every other name goes on to OneUptime,
# which answers Let's Encrypt's checks of the custom domains there.
frontend oneuptime_http
    bind :::80 v4v6
    mode http
    http-request redirect scheme https code 301 if { hdr(host) -i oneuptime.example.com }
    default_backend oneuptime_ingress_http

# Port 443: TLS for HOST ends at HAProxy. Every other name passes on whole.
frontend oneuptime_https
    bind :::443 v4v6
    mode tcp
    tcp-request inspect-delay 5s
    tcp-request content accept if { req.ssl_hello_type 1 }
    use_backend oneuptime_host_tls if { req.ssl_sni -i oneuptime.example.com }
    default_backend oneuptime_ingress_tls

backend oneuptime_host_tls
    mode tcp
    server host abns@oneuptime_host send-proxy-v2

frontend oneuptime_host
    bind abns@oneuptime_host accept-proxy ssl crt /etc/haproxy/certs/oneuptime.example.com.pem alpn h2,http/1.1
    mode http
    http-request set-header X-Forwarded-Proto https
    default_backend oneuptime_ingress_http

backend oneuptime_ingress_http
    mode http
    server ingress 127.0.0.1:8080 send-proxy-v2

backend oneuptime_ingress_tls
    mode tcp
    server ingress 127.0.0.1:8443 send-proxy-v2
```

Comprueba el archivo y recarga HAProxy con `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy`, y después ejecuta `npm start`. El ingress solo acepta ahora conexiones que empiezan con el protocolo PROXY en los puertos 8080 y 8443, y `npm start`, `npm run doctor` y la sonda incluida llegan a él en `127.0.0.1:7848` en su lugar (consulta [Detrás de un balanceador de carga que envía el protocolo PROXY](#detrás-de-un-balanceador-de-carga-que-envía-el-protocolo-proxy)).

Después, `npm run doctor -- --all` dice `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.` Un dominio personalizado se sirve con su propio certificado de Let's Encrypt en los 15 minutos siguientes a su verificación: su columna Estado dice cuándo.

## Enviar OTLP sobre gRPC

El ingress acepta OTLP sobre gRPC sin TLS en el puerto 4317 del servidor, el predeterminado de OpenTelemetry, donde lo publica `ONEUPTIME_OTLP_GRPC_PORT` en `config.env`. Apunta un exportador a `oneuptime.example.com:4317` con TLS desactivado y envía tu clave de ingesta en la cabecera `x-oneuptime-token`. En un OpenTelemetry Collector:

```yaml title="otel-collector-config.yaml"
exporters:
  otlp:
    endpoint: oneuptime.example.com:4317
    tls:
      insecure: true
    headers:
      x-oneuptime-token: YOUR_ONEUPTIME_INGESTION_KEY
```

Sin TLS, cualquiera en la red entre el exportador y OneUptime puede leer la clave de ingesta y la telemetría, así que usa el puerto 4317 en una red de confianza. A través de internet, envía gRPC sobre TLS: al puerto 443 cuando OneUptime sirve su dirección por HTTPS él mismo, con un certificado de Let's Encrypt (`PROVISION_SSL=true`) o [el tuyo propio](#usar-tu-propio-certificado) (`SSL_CERTIFICATE_FILE`), o a través de tu propio proxy.

### A través de tu propio proxy

Tu proxy termina TLS, así que los exportadores envían a `oneuptime.example.com:443` sobre TLS, sin `insecure: true`. Configurados como muestra [Usar tu propio proxy inverso](#usar-tu-propio-proxy-inverso), Caddy, Traefik, HAProxy y Apache pasan gRPC junto con todo lo demás. Nginx no pasa los trailers de forma predeterminada, y gRPC dice en ellos si OneUptime aceptó la telemetría, así que su configuración envía gRPC al puerto 4317, como HTTP/2 sin TLS.

Cualquier otro proxy tiene que aceptar HTTP/2 de los exportadores y, o bien pasar los trailers, o bien enviar también al puerto 4317 las rutas que empiezan por `/opentelemetry.proto.collector.`. Con el proxy en otra máquina, es el puerto 4317 de este servidor en lugar de `127.0.0.1:4317`: deja que solo el proxy llegue a él.

### Cerrar el puerto

Deja el ajuste vacío en `config.env` y ejecuta `npm start`:

```ini title="config.env"
ONEUPTIME_OTLP_GRPC_PORT=
```

OTLP sobre HTTP sigue funcionando en `ONEUPTIME_HTTP_PORT`. Un `config.env` anterior a este ajuste no tiene ninguna línea para él, así que el puerto sigue cerrado hasta que `npm run update` añade la línea. `NGINX_HTTP2=off` también desactiva gRPC en este puerto.

`npm run doctor` envía al puerto una llamada sin clave, como haría un exportador, y dice si OneUptime la responde.

## Direcciones de los visitantes

OneUptime cuenta a cada visitante por la dirección desde la que se conecta: la leen los límites de inicio de sesión, los demás límites por dirección y las listas de IP permitidas de las páginas de estado y los paneles. Tres configuraciones necesitan un ajuste para que esa dirección sea la del propio visitante:

| Configuración | Ajuste |
| --- | --- |
| Las personas llegan a OneUptime por IPv6, por ejemplo a través de un registro `AAAA` | IPv6 en la red de OneUptime, en `docker-compose.override.yml` |
| Tu propio proxy inverso está delante de OneUptime | `TRUSTED_PROXY_HOPS=2`, con el ingress publicado en `127.0.0.1` (consulta [Usar tu propio proxy inverso](#usar-tu-propio-proxy-inverso)) |
| Delante hay un balanceador de carga que termina él mismo cada conexión: el de DigitalOcean, el de Hetzner, un Linode NodeBalancer, un AWS Classic Load Balancer, HAProxy | `INGRESS_PROXY_PROTOCOL=true`, con las direcciones del balanceador de carga (consulta [Detrás de un balanceador de carga que envía el protocolo PROXY](#detrás-de-un-balanceador-de-carga-que-envía-el-protocolo-proxy)) |

Sin IPv6 en la red de OneUptime, Docker entrega a OneUptime cada visitante que llega por IPv6 desde una dirección propia, y OneUptime los cuenta a todos como un solo visitante: los inicios de sesión fallidos de una persona pueden bloquear a las demás. Activar IPv6 requiere Docker Engine 27 o posterior (`docker version` muestra la tuya).

:::steps
### Activa IPv6

Crea `docker-compose.override.yml` junto a `docker-compose.yml`, o añade esto al que ya tienes; `npm start` y `npm run update` lo leen:

```yaml title="docker-compose.override.yml"
networks:
  oneuptime:
    enable_ipv6: true
```

### Reinicia OneUptime

```bash
npm stop
npm start
```

OneUptime se detiene y vuelve a arrancar con IPv6 en su red. Tus datos se conservan. Docker no puede eliminar una red a la que todavía está conectado un contenedor propio, como un proxy inverso: desconéctalo antes de la red de OneUptime y vuelve a conectarlo después. Si `npm start` se detiene con `has active endpoints`, desconéctalo y vuelve a ejecutar `npm stop` y `npm start`.

### Comprueba la red

```bash
docker network ls --quiet --filter name=_oneuptime | xargs docker network inspect | grep EnableIPv6
```

Muestra `"EnableIPv6": true,`.
:::

### Detrás de un balanceador de carga que envía el protocolo PROXY

Un balanceador de carga que termina él mismo cada conexión pasa cada visitante a OneUptime desde su propia dirección, así que OneUptime los cuenta a todos como un solo visitante. La mayoría de estos balanceadores de carga pueden enviar el protocolo PROXY, que identifica al visitante al principio de cada conexión: en los ajustes del balanceador de carga de DigitalOcean y de Hetzner es un interruptor llamado **Proxy Protocol**, y en un Linode NodeBalancer, el **Proxy Protocol** de la configuración de cada puerto.

Actívalo a la vez en el balanceador de carga y en `config.env`. Con él activado, el ingress solo acepta, donde lo publican `ONEUPTIME_HTTP_PORT`, `STATUS_PAGE_HTTPS_PORT` y `ONEUPTIME_OTLP_GRPC_PORT`, conexiones que empiezan con el protocolo PROXY, y descarta cualquier otra:

```ini title="config.env"
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=10.0.0.0/8
```

`INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES` son las direcciones desde las que el balanceador de carga se conecta a este servidor, separadas por comas: el rango de su red privada, o sus propias direcciones. OneUptime toma la dirección del visitante del protocolo PROXY solo en las conexiones que llegan desde ellas, y una conexión desde cualquier otro sitio conserva la suya. Después ejecuta `npm start`, que se detiene si el interruptor está activado sin ninguna dirección.

Con el firewall de tu proveedor de nube, deja que solo el balanceador de carga llegue a esos puertos: quien llegue a ellos desde una dirección de confianza puede presentar cualquier dirección como suya.

Las solicitudes del propio servidor, de las sondas incluidas, de la comprobación con la que termina `npm start` y de `npm run doctor`, van a `127.0.0.1:7848`, donde el ingress las acepta sin el protocolo PROXY mientras está activado; `npm start` apunta allí las sondas, y lo indica. Deja `TRUSTED_PROXY_HOPS` como está: un balanceador de carga que envía el protocolo PROXY no añade ningún `X-Forwarded-For`.

El [inicio rápido independiente](#inicio-rápido-independiente-sin-clonar-sin-nodejs) acepta ambos ajustes en su `.env`. Su sonda llega al ingress por su nombre en la propia red del inicio rápido, así que apúntala también allí al puerto que acepta solicitudes sin el protocolo PROXY, con `GLOBAL_PROBE_1_ONEUPTIME_URL=http://ingress:7848` en el mismo `.env`: si no, aparece como Desconectado y no ejecuta ningún monitor.

Para desactivarlo, vacía `INGRESS_PROXY_PROTOCOL` en `config.env`, desactívalo en el balanceador de carga y ejecuta `npm start`.

Cuando varias personas inician sesión desde una misma dirección de red privada, la página **Estado de OneUptime** del Admin Dashboard lo indica, con el ajuste que lo cambia.

## Detrás de un proxy de salida

Cuando este servidor solo llega a internet a través de un proxy, tres partes de OneUptime lo necesitan. Cada una lo toma de un lugar propio:

| Qué llega a internet | Dónde se define su proxy |
| --- | --- |
| La aplicación y el Runner global de OneUptime, y el worker, el critical worker y el telemetry writer de la superposición de escala: los proveedores de correo y SMS, Slack, Microsoft Teams, los webhooks, los proveedores de LLM y Let's Encrypt | `HTTPS_PROXY`, `HTTP_PROXY` y `NO_PROXY` en `config.env` |
| La sonda, para los sitios que monitoriza | `GLOBAL_PROBE_1_HTTPS_PROXY_URL`, `GLOBAL_PROBE_1_HTTP_PROXY_URL` y `GLOBAL_PROBE_1_NO_PROXY` en `config.env` |
| Docker, al descargar las imágenes de OneUptime | El propio proxy del daemon de Docker |

Antes de descargar nada, `npm start` avisa cuando hay un proxy definido pero el daemon de Docker no tiene ninguno, y cuando tu shell tiene un proxy que `config.env` no nombra.

:::steps
### Define el proxy en config.env

```bash title="config.env"
HTTPS_PROXY=http://proxy.corp.example:3128
HTTP_PROXY=http://proxy.corp.example:3128
NO_PROXY=.corp.example,10.0.0.0/8
```

Un nombre de usuario y una contraseña van en la URL, con codificación porcentual: `http://user:p%40ss@proxy.corp.example:3128` para la contraseña `p@ss`. Nombra el proxy con una dirección a la que lleguen los contenedores. Dentro de un contenedor, `127.0.0.1` y `localhost` son el propio contenedor, no este servidor.

A los propios servicios de OneUptime siempre se llega directamente. `NO_PROXY` nombra los demás hosts a los que llegar directamente, separados por comas: un nombre, un sufijo como `.corp.example` o un rango como `10.0.0.0/8`. Un `config.env` anterior a estas líneas no las tiene: `npm run update` las añade.

### Da el proxy al daemon de Docker

En Linux, abre un archivo drop-in para el servicio de Docker:

```bash
sudo systemctl edit docker
```

Añade estas líneas y guarda:

```ini
[Service]
Environment="HTTPS_PROXY=http://proxy.corp.example:3128"
Environment="HTTP_PROXY=http://proxy.corp.example:3128"
Environment="NO_PROXY=localhost,127.0.0.1"
```

Reinicia Docker. Los contenedores de OneUptime se detienen mientras se reinicia:

```bash
sudo systemctl restart docker
```

`docker info` muestra ahora el proxy como `HTTP Proxy` y `HTTPS Proxy`. En Docker Desktop, defínelo en su lugar en los propios ajustes de Docker Desktop, en Resources y después Proxies.

### Inicia OneUptime con el proxy

```bash
npm start
```

Los contenedores se vuelven a crear con el proxy. `docker compose restart` no vuelve a leer `config.env`.
:::

Para ver lo que usa el servidor, abre el Paquete de soporte en el Admin Dashboard. Su `outboundProxy` nombra el proxy por host y puerto, nunca su nombre de usuario ni su contraseña, y lista los hosts a los que se llega directamente diga lo que diga `NO_PROXY`. Consulta [Acceso a red privada](/docs/self-hosted/private-network-access#detrás-de-un-proxy-de-salida) para saber qué conexiones usan el proxy.

## Confiar en tu propia autoridad de certificación

OneUptime confía en las autoridades de certificación públicas. Un servidor cuyo certificado firmó tu propia autoridad de certificación se rechaza hasta que OneUptime confía también en esa autoridad: un relé SMTP, un proveedor de SSO, un webhook, un sitio que monitorizas o un proxy que inspecciona TLS. Un solo ajuste hace que todas las partes de OneUptime confíen en ella.

:::steps
### Pon los certificados en el servidor

Copia el certificado de tu autoridad de certificación en la carpeta `certs` de la carpeta de OneUptime, y deja que todos los usuarios del servidor lo lean:

```bash
cp /path/to/corp-root-ca.pem certs/ca-certificates.pem
chmod 644 certs/ca-certificates.pem
```

El archivo está en formato PEM: empieza por `-----BEGIN CERTIFICATE-----`. Para confiar en varias autoridades, pon sus certificados uno detrás de otro en el archivo. Un certificado en formato DER se convierte con `openssl x509 -inform der -in ca.crt -out ca.pem`. Git deja en paz tus archivos de la carpeta `certs`.

### Nombra el archivo en config.env

```bash title="config.env"
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

Una ruta que no empieza por `/` se lee desde la carpeta de OneUptime. Un `config.env` anterior a este ajuste no tiene la línea: `npm run update` la añade.

### Inicia OneUptime con tu autoridad de certificación

```bash
npm start
```

`npm start` comprueba primero el archivo. Se detiene cuando falta el archivo o no contiene ningún certificado, y dice en cuántas autoridades de certificación confía OneUptime.
:::

Docker Compose monta el archivo, de solo lectura, en la aplicación, el ingress, las sondas y el Runner global, y en el worker, el critical worker y el telemetry writer de la superposición de escala. Cada uno confía en él además de en las autoridades de certificación públicas: para el correo, el inicio de sesión único, los webhooks, los proveedores de LLM, Let's Encrypt o [tu propio servidor ACME](#pedir-certificados-a-otro-servidor-acme-o-por-dns), y cada monitor. Al arrancar, las sondas también se lo dan a los navegadores de los monitores sintéticos. El [inicio rápido independiente](#inicio-rápido-independiente-sin-clonar-sin-nodejs) lo monta del mismo modo en su aplicación, su ingress, su sonda, su Runner global y su doctor: indícalo en su `.env`, a partir de la carpeta donde está `compose.quickstart.yml`, como `TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem`, y después ejecuta `docker compose -f compose.quickstart.yml up -d`. No tiene un `npm start` que compruebe el archivo: si el archivo no existe, el arranque se detiene antes de reemplazar ningún contenedor.

Cada contenedor lee el archivo al arrancar. Después de cambiar lo que contiene el archivo, reinicia OneUptime:

```bash
npm stop
npm start
```

`NODE_EXTRA_CA_CERTS` y `NODE_TLS_REJECT_UNAUTHORIZED` en `config.env` no llegan a ningún contenedor, así que no cambian nada: `npm run doctor` lo dice cuando los encuentra. No desactives las comprobaciones de certificados para llegar a un servidor así. Cualquiera en la red podría entonces leer y cambiar lo que envía OneUptime.

`TWILIO_CA_BUNDLE`, cuando está definido, nombra las únicas autoridades de certificación en las que confían las solicitudes de OneUptime a Twilio: ni las públicas ni las tuyas. Déjalo vacío y esas solicitudes confían en ambas.

**Estado de OneUptime**, en el Admin Dashboard, avisa 30 días antes de que caduque una de tus autoridades de certificación, y dice cuándo ha caducado una o no se puede leer el archivo. El Paquete de soporte las lista en `trustedCaCertificates`: el nombre, el emisor, la fecha de caducidad y la huella de cada una, nunca el propio archivo.

## Lista de comprobación para producción

Docker Compose ejecuta una sola copia de cada servicio en un solo servidor, lo que encaja con equipos pequeños y homelabs. Antes de confiar en él, repasa esta lista.

| Área | Qué hacer |
| --- | --- |
| **Secretos** | Ningún valor de `config.env` sigue siendo un marcador `please-change-this-to-random-value`. Consulta [Genera secretos aleatorios](#genera-secretos-aleatorios), y [Cambia la contraseña de la base de datos](#cambia-la-contraseña-de-la-base-de-datos) para una instalación que arrancó con el marcador en `DATABASE_PASSWORD`. Solo tú puedes leer `config.env`: `npm run doctor` avisa cuando otros usuarios del servidor pueden hacerlo, y `npm run doctor -- --fix` lo corrige. Consulta [Guardar los secretos en tu almacén de secretos](/docs/self-hosted/hardening#guardar-los-secretos-en-tu-almacén-de-secretos). |
| **HTTPS** | Se llega a OneUptime por HTTPS y `HTTP_PROTOCOL=https` está definido. Consulta [Configurar HTTPS](#configurar-https). |
| **Registros** | Cuando tu equipo ya tenga cuentas, desactiva **Permitir el registro** en **Ajustes > Autenticación** del Admin Dashboard. |
| **Enlaces de inicio de sesión** | La página de inicio de sesión ofrece enviar por correo un enlace que inicia la sesión, y eso necesita un servidor de correo. Si no lo quieres, desactiva **Permitir iniciar sesión con un enlace enviado por correo** en **Ajustes > Autenticación** del Admin Dashboard. Consulta [Iniciar sesión con un enlace enviado por correo](/docs/introduction/your-account#iniciar-sesión-con-un-enlace-enviado-por-correo). |
| **Firewall** | Solo los puertos 80 y 443 (y SSH) están abiertos a Internet. OneUptime publica el puerto 5400 de PostgreSQL solo en `127.0.0.1`. Cierra cualquier otro puerto que publiques con el firewall de tu proveedor de nube: las reglas de `ufw` no se aplican a los puertos que publica Docker. |
| **Inicio al arrancar** | Docker se inicia en cada arranque, así que OneUptime vuelve después de un reinicio. En un servidor con systemd, `systemctl is-enabled docker` imprime `enabled`; si no lo hace, ejecuta `sudo systemctl enable docker`. El instalador lo activa, y `npm start` y `npm run doctor` avisan cuando está desactivado. |
| **Direcciones de los visitantes** | La página **Estado de OneUptime** del Admin Dashboard no indica que varias personas inicien sesión desde una misma dirección. Consulta [Direcciones de los visitantes](#direcciones-de-los-visitantes). |
| **Copias de seguridad** | PostgreSQL se respalda cada día y las copias salen del servidor. Consulta [Copia de seguridad y restauración](#copia-de-seguridad-y-restauración). Se ha ensayado una restauración: consulta [Recuperación ante desastres](/docs/installation/disaster-recovery#ensayar-una-restauración). |
| **Correo** | Hay un servidor de correo configurado en **Ajustes > Notificaciones > Correos** del Admin Dashboard, para que OneUptime pueda enviar invitaciones y notificaciones. Consulta [SMTP](/docs/emails/smtp). |
| **Disco** | Se vigila el espacio libre. ClickHouse crece con la telemetría que conservas (consulta [Dimensionamiento y planificación de capacidad](/docs/installation/sizing)); el log de cada contenedor está limitado a 50 MB (3 archivos rotados). La raíz de datos de Docker está en un disco con espacio para crecer: consulta [Poner los datos de OneUptime en su propio disco](#poner-los-datos-de-oneuptime-en-su-propio-disco). |
| **Actualizaciones** | OneUptime se actualiza al menos una vez por semana. Las versiones salen a menudo. Consulta [Actualizar OneUptime](#actualizar-oneuptime). |
| **Vigilancia externa** | Alguien fuera de OneUptime se entera cuando se detiene. Consulta [Vigilar OneUptime desde fuera](#vigilar-oneuptime-desde-fuera). |
| **Métricas propias** | OneUptime envía sus propias métricas, trazas y logs a algo fuera de él que alerta sobre ellos. Consulta [Monitorizar OneUptime](/docs/self-hosted/monitor-oneuptime). |
| **Alta disponibilidad** | Si la necesitas, pasa al [chart de Helm](https://artifacthub.io/packages/helm/oneuptime/oneuptime) en Kubernetes. Consulta [Trasladar OneUptime](/docs/installation/move). |

### Cambia la contraseña de la base de datos

PostgreSQL conserva la contraseña con la que se creó, así que cambiar solo `DATABASE_PASSWORD` en `config.env` deja a OneUptime fuera de su base de datos. Para darle una contraseña propia a una instalación que arrancó con el marcador, cámbiala en PostgreSQL y en `config.env` a la vez, y después vuelve a arrancar OneUptime:

```bash
NEW_PASSWORD=$(openssl rand -hex 32) &&
  echo "ALTER USER CURRENT_USER PASSWORD '$NEW_PASSWORD';" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -v ON_ERROR_STOP=1 -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"' &&
  sed -i "s/^DATABASE_PASSWORD=.*/DATABASE_PASSWORD=$NEW_PASSWORD/" config.env
npm start
```

Si definiste `DATABASE_BACKUP_PASSWORD` y `DATABASE_RESTORE_PASSWORD`, dales también el nuevo valor.

## Copia de seguridad y restauración

PostgreSQL guarda todo lo que configuras: monitores, incidentes, páginas de estado, usuarios. `npm run backup` lo vuelca a un archivo en la carpeta `Backups`, y `npm start` lo programa cada noche. La Enterprise Edition también puede hacer copias de seguridad de PostgreSQL y ClickHouse según una programación, en un almacenamiento propio, desde el Admin Dashboard: consulta [Copias de seguridad](/docs/installation/backups). [Recuperación ante desastres](/docs/installation/disaster-recovery) dice cuánto puede perder cada forma de hacer copias de seguridad y cómo ensayar una restauración.

:::steps
### Dale al script de copia de seguridad la contraseña de la base de datos

Deja `DATABASE_BACKUP_PASSWORD` vacío en `config.env` para reutilizar `DATABASE_PASSWORD` automáticamente (o define una contraseña propia si PostgreSQL es externo).

### Ejecuta la copia de seguridad

```bash
npm run backup
```

Ejecuta Docker directamente sin `sudo` y escribe `Backups/db-<date>T<time>Z-v<version>.backup`, con el nombre de cuándo empezó, en UTC, y de la versión de OneUptime que la hizo. Después de una copia correcta, borra las hechas más de `BACKUP_KEEP_DAYS` días antes (14 por defecto; 0 las conserva todas), y se niega a empezar cuando la carpeta tiene menos espacio que el tamaño de la última copia más una quinta parte, en lugar de llenar el disco en el que está la base de datos. Haz una copia de `config.env` por separado (sobre todo de `ENCRYPTION_SECRET`, o del archivo que indica `ENCRYPTION_SECRET_FILE`). Ejecútalo como el usuario propietario de `config.env`, o como root: nadie más puede leer un `config.env` privado.

Cada ejecución le dice a OneUptime cómo fue, así que Configuración del servidor, en el Admin Dashboard, muestra cuándo terminó la última copia y avisa cuando una copia falló o la última tiene más de una semana. Una ejecución cuyo volcado falló lo dice y termina con un error, para que un trabajo de cron lo note.

Una copia de seguridad que falla, o que no se hace durante una semana, es algo que arreglar en Estado de OneUptime, y los administradores maestros reciben un aviso por sus [Avisos de caídas](/docs/emails/email-providers#recibir-un-aviso-cuando-el-correo-o-las-sondas-se-detienen), y otro más cuando las copias de seguridad vuelven a funcionar.

### Comprueba la copia de seguridad nocturna

`npm start` programa `npm run backup` cada día a las 03:00, hora de este servidor: con un temporizador de systemd, `oneuptime-backup.timer`, cuando se ejecuta como root; si no, en `/etc/cron.d/oneuptime-backup`; y si no, en tu crontab. Cada ejecución programada escribe lo que hizo en `Backups/backup.log`, y deja 2 GB libres en el disco además de su volcado (una décima parte del disco si tiene menos de 20 GB): cuando hay menos espacio, no hace ningún volcado, y Configuración del servidor dice que la copia de seguridad falló por falta de espacio en disco. Cuando es un temporizador de systemd, esto dice cuándo se ejecuta la próxima vez:

```bash
systemctl list-timers oneuptime-backup.timer
```

En un crontab, `crontab -l` la muestra. Para hacer la copia a otra hora, define `BACKUP_AT` en `config.env` (como `BACKUP_AT=01:30`) y ejecuta `npm start`. Para desactivar la programación, define `BACKUP_SCHEDULE=off` y ejecuta `npm start`. `npm run doctor` avisa cuando la programación falta o está desactualizada, y `npm run doctor -- --fix` la vuelve a poner. `npm start` no programa nada mientras estén activadas las copias de seguridad programadas de la Enterprise Edition, o mientras una tarea de cron propia ejecute `npm run backup`. `backup.sh` y `restore.sh` se ejecutan desde su propia carpeta, así que `bash /opt/oneuptime/backup.sh` funciona desde cualquier carpeta.

### Comprueba que una copia de seguridad se restaura

Una copia de seguridad que se escribió todavía no es una copia que se restaure. Para comprobar una, ejecuta:

```bash
npm run backup -- --verify
```

Después de la copia, restaura el volcado en un PostgreSQL temporal en Docker, con `pg_restore --exit-on-error`, cuenta sus proyectos y elimina el PostgreSQL temporal. No cambia nada de lo que usa OneUptime. Cuando el volcado no se restaura, la ejecución dice por qué y termina con un error, y el volcado se conserva. Define `BACKUP_VERIFY=weekly` en `config.env` y la copia nocturna comprobará su volcado una vez a la semana, y cada noche después de una comprobación que no salió bien.

La comprobación necesita espacio libre en el disco donde Docker guarda sus datos, para una segunda copia de la base de datos. Cuando no hay suficiente, o Docker no puede iniciar el PostgreSQL temporal, la comprobación no se ejecuta: la ejecución dice por qué y termina con un error, y la copia se conserva. Cada comprobación le dice a OneUptime cómo fue, así que Configuración del servidor muestra cuándo se restauró una copia por última vez y cuánto tardó la restauración. Con `BACKUP_VERIFY=weekly` y ninguna comprobación correcta en 30 días, Configuración del servidor dice que no está demostrado que las copias se puedan restaurar.

### Copia las copias de seguridad fuera del servidor

Una copia de seguridad en el mismo disco que la base de datos no sobrevive a la pérdida de ese disco.

Define `BACKUP_OFFSITE_DESTINATION` en `config.env`, y `npm run backup` copia allí cada copia de seguridad que hace, comprueba que la copia tiene el tamaño de la copia de seguridad y borra las copias de allí hechas más de `BACKUP_KEEP_DAYS` días antes, nunca la que acaba de hacer. Copia con rclone, en la imagen de Docker `rclone/rclone`, así que no hay nada que instalar. Si se deja vacío, como viene, las copias de seguridad se quedan solo en este servidor. `BACKUP_OFFSITE_DESTINATION` es uno de estos:

- `s3://my-bucket/oneuptime`: una carpeta en un bucket de Amazon S3. Pon la región del bucket en `BACKUP_OFFSITE_REGION` (`us-east-1` si está vacío), y una clave de acceso en `BACKUP_OFFSITE_ACCESS_KEY_ID` y `BACKUP_OFFSITE_SECRET_ACCESS_KEY`, o ninguna en un servidor cuyo rol de instancia pueda usar el bucket.
- Lo mismo en un almacenamiento compatible con S3, como MinIO, Cloudflare R2, Backblaze B2 o Wasabi, con su dirección en `BACKUP_OFFSITE_ENDPOINT`, como `https://<account-id>.r2.cloudflarestorage.com`.
- `sftp://backup@nas.example.com/oneuptime`: una carpeta en un servidor al que llegas por SSH. La ruta empieza en la raíz de ese servidor, así que `sftp://backup@nas.example.com/~/oneuptime` es una carpeta dentro de la carpeta personal de `backup`, y `nas.example.com:2222` se conecta al puerto 2222. Inicia sesión con la clave privada que indica `BACKUP_OFFSITE_SSH_KEY`, o si no con `~/.ssh/id_ed25519`, `id_ecdsa` o `id_rsa`, y solo en un servidor cuya clave esté en `~/.ssh/known_hosts`: conéctate a él una vez con `ssh` para que quede ahí. Son los archivos del usuario que ejecuta la copia de seguridad; la copia nocturna se ejecuta como el usuario que ejecutó `npm start`.
- `/mnt/nas/oneuptime`: una carpeta en este servidor, como un recurso compartido de red montado ahí.

```bash title="config.env"
BACKUP_OFFSITE_DESTINATION=s3://my-bucket/oneuptime
BACKUP_OFFSITE_REGION=eu-west-1
BACKUP_OFFSITE_ACCESS_KEY_ID=your-access-key-id
BACKUP_OFFSITE_SECRET_ACCESS_KEY=your-secret-access-key
```

La clave, o la cuenta SSH, necesita escribir, leer, listar y borrar archivos allí. `npm run doctor` hace cada una de estas cosas con un archivo de prueba y dice cuál falló, así que un error se ve antes de la copia de seguridad de la noche. Las claves y la frase de contraseña nunca se muestran ni se escriben en `Backups/backup.log`. La exportación de ClickHouse que escribe `--with-clickhouse`, descrita más abajo, se copia con su volcado: se comprueba que cada uno de sus archivos tenga allí su tamaño de aquí, y se elimina allí junto con el volcado. Una copia nativa de ClickHouse a `File(...)` no se copia: se queda en el volumen `oneuptime_clickhouse`, en este servidor. Para tenerla también fuera del servidor, escríbela en `S3(...)`, o usa `--with-clickhouse`.

Cuando una copia falla, la copia de seguridad se queda en la carpeta `Backups`, la ejecución dice por qué y termina con un error, y Configuración del servidor muestra la copia de seguridad como fallida: dice que la última copia de seguridad no se copió fuera del servidor. Si no, Configuración del servidor dice si la última copia de seguridad se copió fuera del servidor o solo está en este servidor. Una exportación de ClickHouse que no se copia entera también es una copia fallida, y lo que se copió de ella se elimina allí. Cuando la parte de ClickHouse es una copia nativa a `File(...)`, Configuración del servidor dice que la copia de seguridad se copió fuera del servidor, salvo su parte de ClickHouse.

Para copiar también `config.env`, con el `ENCRYPTION_SECRET` que necesita una restauración, define `BACKUP_OFFSITE_INCLUDE_CONFIG=true` y una frase de contraseña larga en `BACKUP_OFFSITE_PASSPHRASE`. Junto a cada copia de seguridad, `config.env` se copia cifrado con esa frase de contraseña, como `config-<date>T<time>Z-v<version>.env.enc`. Para leerlo, con OpenSSL 1.1.1 o posterior, que pide la frase de contraseña:

```bash
openssl enc -d -aes-256-cbc -md sha256 -pbkdf2 -iter 600000 -in config-<date>T<time>Z-v<version>.env.enc -out config.env
```

Guarda la frase de contraseña en otro sitio que no sea este servidor, como un gestor de contraseñas: sin ella, la copia de `config.env` no se puede leer.
:::

Solo el propio servidor llega a PostgreSQL: responde en el puerto 5400 de `127.0.0.1`. Para hacer copias de seguridad desde otra máquina, abre un túnel SSH desde esa máquina y después conéctate a su propio puerto 5400:

```bash
ssh -N -L 5400:127.0.0.1:5400 you@oneuptime.example.com
```

:::details Publica PostgreSQL en una dirección de una red privada
Si una herramienta de tu red privada tiene que llegar a PostgreSQL sin túnel, publícalo también en la dirección del servidor en esa red, en un puerto propio. Crea `docker-compose.override.yml` junto a `docker-compose.yml`; `npm start` y `npm run update` lo leen:

```yaml title="docker-compose.override.yml"
services:
  postgres:
    ports:
      - "10.0.0.5:5401:5432"
```

Pon la dirección privada del propio servidor en lugar de `10.0.0.5`, nunca una pública, y antes dale a PostgreSQL una contraseña propia (consulta [Cambia la contraseña de la base de datos](#cambia-la-contraseña-de-la-base-de-datos)). Después ejecuta `npm start`, y PostgreSQL responderá también en el puerto 5401 de esa dirección.
:::

ClickHouse guarda tu telemetría en el volumen de Docker `oneuptime_clickhouse`. Para hacer copias de seguridad de ClickHouse junto con PostgreSQL:

- **Instancias pequeñas**: pasa `--with-clickhouse` (`npm run backup -- --with-clickhouse`, o define `BACKUP_CLICKHOUSE=true` en `config.env`) para exportar cada tabla de ClickHouse a `Backups/clickhouse-<date>T<time>Z-v<version>/`.
- **Grandes volúmenes de telemetría (`BACKUP DATABASE` nativo)**: define `CLICKHOUSE_BACKUP_DESTINATION` en `config.env` con el lugar donde ClickHouse escribe la copia, y ejecuta `npm run backup -- --clickhouse-native-backup` (o define `CLICKHOUSE_NATIVE_BACKUP=true`). `File('clickhouse-{BACKUP}/')` la guarda en el volumen `oneuptime_clickhouse`, sin nada que configurar; `S3('https://my-bucket.s3.amazonaws.com/oneuptime/clickhouse-{BACKUP}', 'ACCESS_KEY', 'SECRET_KEY')` la mantiene fuera del servidor. ClickHouse la escribe comprimida, sin pasar filas por el script.

`--with-clickhouse` guarda una sola vez cada tabla que contiene filas, no las tablas y vistas que hay sobre ellas, que OneUptime vuelve a crear por sí mismo. Escribe las filas sin comprimir, y rechaza la ejecución cuando la carpeta no tiene espacio para ellas. Ninguna de las dos formas guarda las bóvedas de direcciones y de usuarios de Eventos de seguridad, que recuerdan quién era una dirección o un usuario solo durante 30 días.

En el destino de una copia nativa, `{BACKUP}` se convierte en el nombre del volcado, así que cada copia tiene su propio lugar: ClickHouse no sobrescribe ninguna copia, por lo que un destino con `{DAY}` falla un mes después, cuando la copia de ese día ya está allí. Una copia `File(...)` necesita espacio en el disco de ClickHouse, y una ejecución se rechaza cuando hay demasiado poco; se elimina junto con su volcado. Una en S3 se queda hasta que las reglas de ciclo de vida del propio bucket la eliminan. Las claves nunca aparecen en una línea de comandos ni en lo que imprime la copia.

Cuando falla la parte de ClickHouse de una ejecución, la ejecución termina con un error, y Configuración del servidor muestra la copia de seguridad como fallida: dice que se hizo la copia de PostgreSQL, pero que falló la de ClickHouse.

Para restaurar ClickHouse junto con PostgreSQL, ejecuta `npm run restore -- --with-clickhouse`. Restaura la exportación en una base de datos nueva de ClickHouse y solo después la pone en el lugar de la de OneUptime, que conserva como `oneuptime_old_<time>`, sin sus vistas materializadas. Si un paso falla, la base de datos de ClickHouse queda como estaba. Cuando estés conforme con los datos restaurados, elimina la antigua con el comando que la restauración muestra al final.

Para restaurar en su lugar una copia nativa, ejecuta `npm run restore -- --clickhouse-native-restore`: se restaura de la misma manera. La copia anota dónde quedó, sin sus claves, junto al volcado en `Backups/clickhouse-<date>T<time>Z-v<version>/native-backup.txt`, así que una en S3 se restaura con las claves de `CLICKHOUSE_BACKUP_DESTINATION`. `--with-clickhouse` también la restaura cuando la copia no tiene exportación. Para restaurar una desde otro lugar, indícalo: `npm run restore -- --clickhouse-native-restore="File('clickhouse-2026-12-01T0215Z-v18.3.0/')"`.

Para restaurar PostgreSQL, mantén PostgreSQL en marcha y define `DATABASE_RESTORE_*` en `config.env` (si dejas `DATABASE_RESTORE_PASSWORD` vacío, se reutiliza `DATABASE_PASSWORD`). Después ejecuta `npm run restore` (o `bash restore.sh`): restaura la copia de seguridad más reciente de la carpeta `Backups` y, antes de preguntar, muestra cuándo se hizo esa copia, su antigüedad, su tamaño y la versión que la hizo, y lista las cinco más recientes. Para restaurar otra, indica su nombre: `npm run restore -- db-2026-12-01T0215Z-v18.3.0.backup`, o define `DATABASE_RESTORE_FILENAME` con su nombre. Las copias que una versión anterior nombró `db-<day of the month>.backup` se restauran igual. Antes de preguntar, también comprueba que `ENCRYPTION_SECRET` es la clave con la que se cifró la copia, y se detiene cuando no lo es: define `ENCRYPTION_SECRET` con el valor que tenía en la instalación que hizo la copia y vuelve a ejecutarlo. Una copia hecha mientras se rotaba `ENCRYPTION_SECRET` necesita las dos claves de esa rotación, tal como las tenía la instalación que la hizo: la nueva como `ENCRYPTION_SECRET` y la que reemplazó como `ENCRYPTION_SECRET_PREVIOUS`.

La restauración detiene OneUptime por sí misma y lo vuelve a iniciar al final, así que déjalo en marcha. Antes de cambiar nada, guarda la base de datos tal como está en `Backups/before-restore-<date>T<time>Z-v<version>.backup` (`npm run restore -- --no-safety-backup` omite este paso). Restaura la copia en una base de datos nueva, la actualiza a la versión de OneUptime instalada y solo entonces la pone en el lugar de la base de datos de OneUptime, que conserva como `oneuptimedb_old_<time>`. Si un paso falla, dice cuál, y la base de datos de OneUptime queda como estaba. Cuando estés conforme con los datos restaurados, elimina la base de datos antigua con el comando que la restauración imprime al final.

Una copia de seguridad se restaura en la versión de OneUptime que la hizo, o en una más nueva. Para volver a una versión anterior con una copia que hizo esa versión, ejecuta `ONEUPTIME_ROLLBACK_RESTORE=<backup> npm run rollback`: hace checkout de esa versión y pone la copia en el lugar de la base de datos antes de iniciarla, como describe [Volver atrás en Docker Compose](/docs/installation/upgrading#volver-atrás-en-docker-compose). `npm run rollback` vuelve atrás hasta la 14.0.94: para una versión más antigua, haz checkout de su etiqueta y define `APP_TAG` con ella, como dice esa sección, y después restaura una copia que haya hecho esa versión. Con un PostgreSQL propio (`DATABASE_RESTORE_HOST`), su usuario necesita permiso para crear bases de datos (`ALTER USER <user> CREATEDB;`), y tiene que ser el propietario de la base de datos de OneUptime o un superusuario.

> [!CAUTION]
> `restore.sh` sustituye toda la base de datos por la copia de seguridad: todo lo que cambió desde que se hizo la copia desaparece de OneUptime. Pregunta antes de empezar; comprueba la copia y el nombre de la base de datos que muestra.

## Ejecuta solo lo que necesitas

Muchos servidores ejecutan OneUptime para una sola tarea, como vigilar sitios web y publicar una página de estado. Un administrador maestro puede desactivar los productos que nadie usa, para todos los proyectos del servidor a la vez, en **Ajustes > Productos** del Admin Dashboard.

- Los **preajustes** fijan todos los interruptores con un clic: **Monitorización y páginas de estado** conserva Monitores, Incidentes, Guardia, Páginas de estado y Mantenimiento programado; **Respuesta a incidentes** añade Alertas, SLO, Flujos de trabajo y Runbooks; **Todo** conserva todos los productos. **Elegir productos uno a uno** cambia un solo producto. Usuarios, Equipos y Ajustes del proyecto están siempre activados.
- Un producto desactivado desaparece del menú **Productos** de cada proyecto, de Inicio y de la búsqueda, y **Ajustes del proyecto > Productos** lo muestra como desactivado. Un enlace a una de sus páginas dice que el producto está desactivado en este servidor y quién puede activarlo.
- La API, los flujos de trabajo y las aplicaciones de Slack, Microsoft Teams, Mattermost y Matrix se niegan a crear, cambiar o eliminar los registros del producto, y Preguntar a la IA lo deja fuera. La lectura sigue funcionando, porque los productos que siguen activados muestran registros de otros: un incidente nombra sus monitores.
- OneUptime AI no empieza ningún trabajo sobre el producto: ninguna investigación, borrador de informe post mortem, corrección, corrección de código ni hallazgo. Mientras Runbooks esté desactivado, un runbook sigue ejecutándose por su propia programación, su webhook y sus reglas, y nada más lo inicia: ni una persona, ni la corrección automática, ni OneUptime AI, ni un playbook de seguridad, ni un flujo de trabajo.
- No se elimina nada, y lo que ya se ejecuta sigue ejecutándose: los monitores siguen comprobando, las páginas de estado publicadas siguen en línea y la telemetría sigue llegando, a menos que también detengas la ingesta. Un producto que se vuelve a activar regresa tal como estaba.

Para fijar los productos como código, establece `SERVER_PRODUCTS` en `config.env` (Helm: `products.onThisServer`) en `everything`, `monitoring-and-status-pages`, `incident-response` o los productos que deben seguir activados, por su clave, como `monitors,incidents,on-call,status-pages`. Es un valor inicial: en cuanto un administrador guarda **Ajustes > Productos**, se aplica lo que guardó.

### El perfil Monitorización y páginas de estado

Para un servidor que solo vigila sitios web y API y publica páginas de estado, establece estos valores en `config.env` y después ejecuta `npm start`:

```bash
SERVER_PRODUCTS=monitoring-and-status-pages
DISABLE_TELEMETRY_INGESTION=true
GLOBAL_RUNNER_REPLICAS=0
MQTT_INGEST_ENABLED=false
```

| Ajuste | Qué hace |
| --- | --- |
| `SERVER_PRODUCTS=monitoring-and-status-pages` | Cada proyecto ofrece Monitores, Incidentes, Guardia, Páginas de estado y Mantenimiento programado. |
| `DISABLE_TELEMETRY_INGESTION=true` | OneUptime no guarda ninguno de los logs, métricas, trazas o perfiles que recibe. Los traps SNMP que reenvían las sondas tampoco se guardan como logs, pero siguen generando incidentes y alertas a través de los monitores que los vigilan. Registros, Métricas, Trazas, Perfiles de rendimiento y Excepciones aparecen como desactivados. |
| `GLOBAL_RUNNER_REPLICAS=0` | El servicio `global-runner` no arranca. Solo lo usan los runbooks y las correcciones de código de OneUptime AI. |
| `MQTT_INGEST_ENABLED=false` | Los receptores MQTT a los que envían datos los dispositivos IoT quedan desactivados. |

Siguen ejecutándose seis servicios: `ingress`, `app`, `probe-1`, `browser-runner`, `postgres` y `clickhouse`. ClickHouse se queda, porque los monitores guardan en él sus resultados y sus logs. En Kubernetes, establece `products.onThisServer: monitoring-and-status-pages`, `telemetry.disableIngestion: true` y `globalRunner.enabled: false` en tus valores de Helm.

**Lo que necesita.** Medido en la versión 18.3.0 con Docker Compose, cada servicio limitado a los mismos 4 núcleos de CPU, como en un servidor de 4 núcleos. La memoria es la que informa `docker stats`, la media de cinco lecturas con 30 segundos de diferencia:

| Servicio | En reposo | Con 100 monitores |
| --- | --- | --- |
| `ingress` | 397 MiB | 389 MiB |
| `app` | 623 MiB | 659 MiB |
| `probe-1` | 196 MiB | 173 MiB |
| `postgres` | 186 MiB | 198 MiB |
| `clickhouse` | 550 MiB | 574 MiB |
| `valkey` | 12 MiB | 13 MiB |
| Total | 1.964 MiB | 2.006 MiB |

En reposo es 10 minutos después de que OneUptime esté listo, sin monitores. Con 100 monitores es 30 minutos después de añadir 100 monitores Website que comprueban cada minuto y una página de estado pública que los muestra. Mientras OneUptime arranca, los servicios usan más durante uno o dos minutos: hasta 3.639 MiB entre todos. En reposo, ninguno usó más de una décima parte de un núcleo de CPU.

Pasados esos 30 minutos, los datos de PostgreSQL ocupaban 189 MiB y los de ClickHouse 322 MiB, casi todo ello registros propios de ClickHouse: las comprobaciones de los monitores ocupaban menos de 2 MiB.

Así que este perfil funciona en un servidor con 4 núcleos de CPU y 6 GB de memoria, con margen para el sistema, Docker y una actualización. nginx en `ingress` arranca un worker por núcleo, así que en un servidor con más núcleos usa más: unos 655 MiB con 32 núcleos.

Con su configuración predeterminada, una sonda comprueba hasta 50 monitores a la vez: 5 workers (`GLOBAL_PROBE_1_MONITORING_WORKERS`) de 10 monitores cada uno (`GLOBAL_PROBE_1_MONITOR_FETCH_LIMIT`). Pide más en cuanto tiene sitio, por lo que no está limitada a 50 monitores por minuto: medida con 252 monitores de sitio web, API y puerto que comprueban cada minuto, comprobó cada uno de ellos cada minuto. La medición de arriba mantuvo estos valores predeterminados: la sonda comprobó cada uno de los 100 monitores cada minuto. Una sonda que se retrasa lo indica en Estado de OneUptime, en el Panel de administración: sube cualquiera de los dos ajustes en `config.env` para que compruebe más a la vez.

## Límites de memoria

En un servidor donde Docker tiene menos de 16 GB de memoria, `npm start` da a ClickHouse, Valkey y `probe-1` un límite de memoria propio y lo escribe en `config.env`. Los servicios propios de OneUptime ya no ejecutan Node.js y no tienen ningún límite que fijar: `npm start` reserva en su lugar una parte de la memoria para cada uno, tanta como tenía su heap de Node.js. Así, un momento de mucha carga hace que un servicio trabaje dentro de su propio límite, en lugar de dejar sin memoria a todo el servidor. Con los búferes compartidos de PostgreSQL y las partes reservadas, los límites suman unas cuatro quintas partes de la memoria, y `npm start` muestra lo que ha fijado.

| Ajuste | Qué limita | Parte de la memoria | Como mínimo |
| --- | --- | --- | --- |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse, en bytes | 1/3 | 1024 MB |
| `VALKEY_MAX_MEMORY` | Valkey | 1/16 | 256 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | `probe-1` y `browser-runner`, cada uno por separado: la sonda y los navegadores de sus ejecuciones sintéticas | — | 2048 MB |

`GLOBAL_PROBE_1_MEMORY_LIMIT` es de 2048 MB en cada servidor donde se fija: espacio en `browser-runner` para una ejecución sintética de hasta 1,5 GiB, así que `probe-1` hace sus ejecuciones sintéticas de una en una, y el registro de `browser-runner` lo indica al arrancar. No forma parte de las cuatro quintas partes, porque el navegador de una ejecución, normalmente de 600 a 900 MiB, ocupa su memoria solo mientras dura la ejecución. Mientras `config.env` fije `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY` o `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES`, `npm start` no da ningún límite a `probe-1`, y lo indica en cada arranque: un `config.env` de la versión 18.3.0 o anterior los fija en `4` y `1610612736`, cuatro ejecuciones a la vez de hasta 1,5 GiB cada una, que no caben en 2048 MB. Vacía ambos para que se fije el límite.

`npm start` rellena un ajuste vacío o que falta, y conserva un valor que hayas definido: un ajuste que vacías se vuelve a dimensionar en el siguiente arranque. Con 16 GB o más no define ninguno, y cada servicio conserva su propio valor predeterminado. Tampoco define ninguno con la superposición de poca RAM, que limita ella misma cada contenedor. Una instalación anterior a estos ajustes tiene `VALKEY_MAX_MEMORY=2gb` en `config.env`, que `npm start` conserva: cuando diga que los límites suman demasiada memoria, vacía ese ajuste.

`npm start` también escribe en `config.env` la memoria para la que dimensionó los límites, como `ONEUPTIME_MEMORY_SIZED_FOR`. Cuando la memoria de Docker cambia más de un 5%, como cuando cambias el tamaño del servidor, vuelve a dimensionar cada límite que aún tiene el valor que escribió. Con 16 GB o más, y sin la superposición de escala, los vacía, para que cada servicio vuelva a tomar su propio valor predeterminado. Imprime cada límite que cambió. Un límite que cambiaste se queda como lo definiste; cuando es menos de la mitad de lo que le daría `npm start`, `npm start` lo dice en cada arranque.

ClickHouse rechaza una consulta que lo llevaría por encima de su límite, y un Valkey lleno rechaza escrituras, que los emisores de telemetría reintentan. Un `config.env` de antes de 19.0.0 puede contener aún los heaps de Node.js que escribió `npm start`, como `APP_NODE_MAX_HEAP_MB`: `npm start` vacía cada uno que aún tenga el valor que escribió, ya que nada los lee, y el servidor nombra el que hayas fijado tú.

Con la superposición de escala, `npm start` dimensiona los límites en cada servidor, también con 16 GB o más, y reserva una parte para cada réplica de los servicios `worker`, `critical-worker` y `telemetry-writer` de la superposición. Su Valkey toma `SCALE_VALKEY_MAX_MEMORY`, 4 GB si está vacío, en lugar de `VALKEY_MAX_MEMORY`, y PostgreSQL 1 GB de shared buffers. La superposición solo inicia ese Valkey cuando `COMPOSE_PROFILES` nombra un perfil, cualquiera: con la superposición sola, `npm start` no cuenta ninguno y deja los 4 GB a ClickHouse. Así, las partes de los servicios son más pequeñas, y ClickHouse toma lo que queda del 85% de la memoria. A ningún servicio se le reservan más de 8096 MB.

| Ajuste | Qué limita | Parte de la memoria | Como mínimo |
| --- | --- | --- | --- |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse, en bytes | El resto del 85% | 1024 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | `probe-1` y `browser-runner`, cada uno por separado: la sonda y los navegadores de sus ejecuciones sintéticas | 1/8 | 2048 MB |

En un servidor de 16 GB con cada capa en sus dos réplicas, los límites suman el 85% de la memoria. `probe-1` hace una ejecución sintética cada vez en un servidor de 16 GB, dos a la vez con 32 GB y cuatro con 64 GB. Cuando `WORKER_REPLICAS`, `CRITICAL_WORKER_REPLICAS` o `TELEMETRY_WRITER_REPLICAS` ejecuta más réplicas y lleva los límites por encima de nueve décimas partes de la memoria, `npm start` nombra el ajuste que hay que bajar. Si quitas la superposición en un servidor de 16 GB o más, `npm start` vacía los límites que escribió.

## Perfiles de poca RAM y escalado

Dos archivos superpuestos de Compose acompañan a `docker-compose.yml` para ajustar OneUptime a hosts con recursos limitados o servidores multinúcleo sin editar el archivo base.

### Superposición de poca RAM (servidores de 4–8 GB)

Superpón `docker-compose.low-ram.yml` para limitar la memoria de los contenedores, ajustar PostgreSQL (`shared_buffers=128MB`, `effective_cache_size=384MB`, `max_connections=100`), limitar Valkey (`VALKEY_MAX_MEMORY=256mb`) y las cachés de marcas de ClickHouse (`64 MiB` / `32 MiB`), desactivar la ingesta de telemetría y omitir `global-runner`:

```ini title="config.env"
ONEUPTIME_COMPOSE_OVERLAY=low-ram
SERVER_PRODUCTS=monitoring-and-status-pages
```

```bash
npm start
```

La superposición limita `ingress` a 512 MiB y su nginx a dos workers en lugar de uno por núcleo, así que no necesita más memoria en un servidor con más núcleos. Para otro número, define `NGINX_WORKER_PROCESSES` en `config.env` y vuelve a ejecutar el comando de arriba: cada worker usa unos 7 MiB, y con cuatro, `ingress` usó 359 MiB en la versión 18.3.0.

`npm start`, `npm run update` y los demás scripts de npm añaden la superposición mientras `config.env` la nombra, con un `docker-compose.override.yml` después de ella cuando tienes uno. `SERVER_PRODUCTS=monitoring-and-status-pages` da a cada proyecto los productos para los que está dimensionada la superposición: monitorización, páginas de estado, incidentes y guardias. La ingesta de telemetría sigue desactivada con la superposición, diga lo que diga `SERVER_PRODUCTS`.

Cuando Docker tiene menos de 8 GB, el instalador pregunta si ejecutar este perfil, y también lo hace `npm start` en un terminal: la respuesta va a `config.env`, y `ONEUPTIME_COMPOSE_OVERLAY=none` guarda un no, para que ninguno vuelva a preguntar. Para ejecutar la pila completa, define `ONEUPTIME_COMPOSE_OVERLAY=none`, y `SERVER_PRODUCTS` con los productos que quieras, y después ejecuta `npm start`. Un `config.env` que nombra la superposición en `COMPOSE_FILE`, como decía antes esta guía, sigue funcionando.

### Superposición de escala y perfiles opcionales (servidores de 16+ GB)

Superpón `docker-compose.scale.yml` para elevar los límites de memoria de PostgreSQL, ClickHouse y Valkey y aislar opcionalmente capas dedicadas de `worker`, `critical-worker`, `telemetry-writer` y `pgbouncer` mediante perfiles de Docker Compose:

```ini title="config.env"
COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml
COMPOSE_PROFILES=worker,critical-worker,telemetry-writer,pgbouncer
DISABLE_QUEUE_WORKERS=true
WORKER_QUEUES=-critical
TELEMETRY_WRITER_URL=http://telemetry-writer:3002
DATABASE_HOST=pgbouncer
DATABASE_PORT=6432
```

Pon esto en `config.env`, conservando solo los perfiles que usas y sus ajustes de la tabla de abajo, y después ejecuta `npm start`. `npm start` y `npm run update` ejecutan Compose con `config.env`, así que ambos conservan la superposición y sus perfiles. `COMPOSE_PROFILES` lista todos los perfiles que usas: con el ClamAV incluido, `COMPOSE_PROFILES=clamav,worker`. También conservan un `docker-compose.override.yml`: Compose solo lo lee por sí mismo mientras `COMPOSE_FILE` no está definido, así que lo añaden después de los archivos que nombra `COMPOSE_FILE`.

| Perfil | Qué añade | Ajustes correspondientes en `config.env` |
| --- | --- | --- |
| `worker` | Workers que ejecutan los trabajos en segundo plano en lugar de `app` (`WORKER_REPLICAS`, por defecto `2`). | Define `DISABLE_QUEUE_WORKERS=true` para que `app` solo atienda API/UI/ingesta. |
| `critical-worker` | Workers que se encargan en exclusiva de los avisos de guardia y las escaladas, los resultados de las sondas, las evaluaciones de los monitores de telemetría y el seguimiento de los incidentes nuevos, para que una avalancha de telemetría no pueda ralentizarlos (`CRITICAL_WORKER_REPLICAS`, por defecto `2`). | Define `WORKER_QUEUES=-critical` para que `app` y `worker` les dejen esas colas. |
| `telemetry-writer` | Capa de escritura fan-in de tamaño fijo para ClickHouse (`TELEMETRY_WRITER_REPLICAS`, por defecto `2`). | Define `TELEMETRY_WRITER_URL=http://telemetry-writer:3002`. |
| `pgbouncer` | Agrupador de conexiones transaccionales PgBouncer en el puerto interno `6432`. | Define `DATABASE_HOST=pgbouncer` y `DATABASE_PORT=6432`. |

`npm start` se detiene antes de iniciar nada mientras `config.env` encarga trabajo a una capa que no se ejecutaría, y dice qué añadir: `DISABLE_QUEUE_WORKERS=true` sin ningún servicio `worker` dejaría las colas sin nadie que las atienda, así que no se enviaría ninguna notificación ni se ejecutaría ninguna tarea programada, y `WORKER_QUEUES=-critical` sin ningún servicio `critical-worker` dejaría los avisos de guardia sin nadie que los envíe. Cuando una capa se ejecuta en otro servidor, como workers que toman sus trabajos del PostgreSQL de este servidor, nómbrala en `config.env`, como en `ONEUPTIME_TIERS_ON_OTHER_HOSTS=worker`.

Los contenedores `worker` solo inician los workers de cola (`APP_ROLE=worker`), y los contenedores `telemetry-writer` solo los endpoints de telemetría (`APP_ROLE=telemetry-writer`): ninguno sirve la API, la interfaz ni la documentación, ni escucha OTLP por gRPC ni MQTT. Para que uno inicie también la API, la interfaz y la documentación, define `WORKER_APP_ROLE=all` o `TELEMETRY_WRITER_APP_ROLE=all` en `config.env`. Los contenedores `critical-worker` solo inician los workers de las colas críticas (`APP_ROLE=critical-worker`, `WORKER_QUEUES=critical`), sea cual sea el `WORKER_QUEUES` de `config.env` que reciben los demás.

Con la superposición, `npm start` dimensiona los límites de memoria según el servidor y reserva una parte de la memoria para cada `worker`, `critical-worker` y `telemetry-writer`, como dice la sección de límites de memoria de arriba.

También puedes ajustar los límites de los almacenes de datos directamente en `config.env` mediante `POSTGRES_SHARED_BUFFERS`, `POSTGRES_EFFECTIVE_CACHE_SIZE`, `POSTGRES_MAX_CONNECTIONS`, `POSTGRES_WORK_MEM`, `POSTGRES_MAINTENANCE_WORK_MEM`, `POSTGRES_AUTOVACUUM_WORK_MEM`, `POSTGRES_AUTOVACUUM_MAX_WORKERS`, `CLICKHOUSE_MAX_CONCURRENT_QUERIES`, `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO`, `CLICKHOUSE_MARK_CACHE_SIZE`, `CLICKHOUSE_INDEX_MARK_CACHE_SIZE`, y la memoria de Valkey: con esta superposición es `SCALE_VALKEY_MAX_MEMORY` (`4gb` si está vacío), no `VALKEY_MAX_MEMORY`.

Con el perfil `pgbouncer`, PostgreSQL solo ve las conexiones que abre el pool de PgBouncer: como mucho `PGBOUNCER_DEFAULT_POOL_SIZE` (200 de forma predeterminada), con el tope de `PGBOUNCER_MAX_DB_CONNECTIONS`. Cuando están todas en uso, las sentencias esperan en PgBouncer y, pasado `PGBOUNCER_QUERY_WAIT_TIMEOUT` (30 segundos), se rechazan. **Estado > Capacidad** lee el pool de PgBouncer: en cuanto una sentencia ha esperado en él un segundo, o hay sentencias esperando en dos lecturas separadas por un segundo, **Conexiones de PostgreSQL** está cerca de su límite y los administradores maestros reciben un correo. Un pool lleno sin nada esperando está en buen estado. Aumenta `PGBOUNCER_DEFAULT_POOL_SIZE` en `config.env`, dentro de `PGBOUNCER_MAX_DB_CONNECTIONS` (450 de forma predeterminada) y `POSTGRES_MAX_CONNECTIONS` (500 de forma predeterminada), aumentando también esos cuando haga falta, y ejecuta `npm start`. O da más CPU a PostgreSQL, para que cada sentencia retenga su conexión menos tiempo. Además de las conexiones del pool, PostgreSQL tiene una por cada servidor que ejecuta trabajos en segundo plano, por la que este se entera de los trabajos nuevos.

Para mantener activados la superposición y sus perfiles a través de `npm start` y `npm run update`, defínelos en `config.env`: `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml`, y `COMPOSE_PROFILES` con los perfiles que ejecutas, como `worker,pgbouncer`. `config.example.env` lista todos los ajustes que lee la superposición.

Para saber si un servidor necesita la superposición, abre **Admin Dashboard → Estado de OneUptime → Capacidad**. El **Plan de capacidad** dice si algo va justo en el servidor: un límite casi alcanzado, o telemetría rechazada. Cuando es así, imprime las líneas de `config.env` que ejecutan los niveles del perfil `medium`, combinadas con los archivos y perfiles que `config.env` ya nombra, y después `npm start`.

## Poner los datos de OneUptime en su propio disco

PostgreSQL, ClickHouse, Valkey y ClamAV guardan sus datos en volúmenes de Docker, bajo la raíz de datos de Docker: `/var/lib/docker`, salvo que la hayas movido. En la mayoría de los servidores en la nube, esa raíz está en el pequeño disco del sistema, aunque haya un disco más grande conectado para los datos, así que OneUptime llena el disco del sistema y deja vacío el más grande. `npm start` avisa cuando la raíz de datos de Docker está en un disco de menos de 100 GB mientras hay uno más grande montado, y `npm start` y `npm run doctor` avisan cuando queda libre menos de una quinta parte de su disco. Para ver dónde guarda Docker sus datos, y cuánto espacio tiene ese disco:

```bash
df -h "$(docker info --format '{{.DockerRootDir}}')"
```

Estos pasos mueven la raíz de datos de Docker, y con ella los datos de OneUptime, a un disco montado en `/data`: pon en su lugar el punto de montaje de tu disco. OneUptime no está disponible desde el primer paso hasta que vuelve a arrancar, y la copia tarda más cuantos más datos hay. Si Docker usa el almacén de imágenes de containerd, las imágenes se quedan en `/var/lib/containerd`, en el disco del sistema: los datos de OneUptime se mueven igualmente. En un servidor nuevo no hay nada que copiar: antes del primer `npm start`, define `data-root` como dice el tercer paso y después ejecuta `sudo systemctl restart docker`.

:::steps
### Detén OneUptime y Docker

En la carpeta `oneuptime`:

```bash
npm stop
sudo systemctl stop docker docker.socket
```

### Copia los datos de Docker al disco

```bash
sudo mkdir -p /data/docker
sudo rsync -aHAX --numeric-ids /var/lib/docker/ /data/docker/
sudo mv /var/lib/docker /var/lib/docker.old
```

`rsync` conserva el propietario y los permisos de cada archivo: instálalo primero si el servidor no lo tiene. La raíz de datos antigua se queda, con otro nombre, hasta que OneUptime funciona desde la nueva.

### Apunta Docker al disco

Define `data-root` en `/etc/docker/daemon.json`. Si el archivo no existe, créalo con esto:

```json title="/etc/docker/daemon.json"
{
  "data-root": "/data/docker"
}
```

Si existe, añade la línea `data-root` dentro de sus llaves, con una coma entre ella y la línea anterior.

### Inicia Docker y OneUptime

```bash
sudo systemctl start docker
docker info --format '{{.DockerRootDir}}'
npm start
```

El segundo comando imprime `/data/docker`. Si Docker u OneUptime no arrancan, deja las cosas como estaban: ejecuta `sudo systemctl stop docker docker.socket`, quita la línea `data-root` de `/etc/docker/daemon.json`, ejecuta `sudo mv /var/lib/docker.old /var/lib/docker` y `sudo systemctl start docker`, y después `npm start`.

### Borra la copia antigua

Cuando OneUptime muestre tus monitores, incidentes y telemetría como antes:

```bash
sudo rm -rf /var/lib/docker.old
```
:::

### Amplía el disco

Cuando se llena el disco en el que Docker guarda sus datos, un servidor en la nube puede ampliarlo en su sitio mientras OneUptime funciona. Amplía el disco en la consola de tu proveedor y después amplía su partición y su sistema de archivos en el servidor. Para ver cuáles son:

```bash
df -hT "$(docker info --format '{{.DockerRootDir}}')"
lsblk
```

Para un sistema de archivos ext4 en la partición 1 de `/dev/nvme0n1`:

```bash
sudo growpart /dev/nvme0n1 1
sudo resize2fs /dev/nvme0n1p1
```

Para XFS, amplía en su lugar el sistema de archivos con `sudo xfs_growfs` y su punto de montaje, como `sudo xfs_growfs /`. Un disco sin particiones solo necesita ampliar su sistema de archivos. Con LVM, amplía la partición, después el volumen físico y el volumen lógico con su sistema de archivos, como `sudo pvresize /dev/sda2` y `sudo lvextend -r -l +100%FREE /dev/mapper/rl-root`. `growpart` viene con el paquete `cloud-guest-utils` (`cloud-utils-growpart` en sistemas basados en RHEL).

## Operaciones del día a día

`./oneuptime`, en la carpeta en la que está instalado OneUptime, ejecuta las operaciones del día a día de una instalación con Docker Compose. Cada una actúa solo sobre el proyecto de Compose de esta instalación: ningún comando detiene ni elimina los contenedores, las imágenes o los volúmenes de nada más del servidor.

```bash
./oneuptime start              # start OneUptime with config.env
./oneuptime stop               # stop it, and keep its data
./oneuptime restart worker     # restart one service
./oneuptime status             # its containers, then what needs attention
./oneuptime logs app           # the last 100 lines of the app's log
./oneuptime logs app -f        # and follow it
./oneuptime doctor             # check the installation
./oneuptime update             # update to the latest release
./oneuptime backup             # back up its data
./oneuptime help               # every command
```

`logs`, `ps`, `stop` y `restart` solo necesitan Docker, así que funcionan en un servidor sin Node.js ni npm. Los demás comandos ejecutan los mismos scripts que `npm start`, `npm run update` y el resto, con Node.js y sin npm, salvo `upgrade`, que necesita npm como `npm run upgrade`. Los scripts de npm siguen funcionando. Pasa a `npm run logs` el servicio después de `--`, como en `npm run logs -- app`: npm avisa de que `--services=app` dejará de funcionar. Cuando `./oneuptime doctor` ejecuta el doctor, sus soluciones nombran comandos de `./oneuptime`.

### Cambiar la dirección, HTTPS o los productos

El instalador pregunta la dirección en la que la gente abre OneUptime, cómo se conecta por HTTPS y qué productos ejecuta, pero solo en un servidor nuevo. `./oneuptime configure` hace las mismas preguntas en una instalación que ya tienes. Cada pregunta muestra el valor actual de `config.env`, que conservas pulsando Intro. Solo cambia los ajustes que cambiaste, y después inicia OneUptime con ellos. Docker Compose vuelve a crear solo los contenedores cuyos ajustes cambiaron.

```bash
./oneuptime configure
```

Para dar las respuestas sin que se te pregunten, como en un script:

```bash
./oneuptime configure --host oneuptime.example.com --https letsencrypt --email ops@example.com --products everything
```

`--https` acepta `http`, `letsencrypt` o `proxy` (tu propio proxy inverso). `--products` acepta `everything`, `monitoring-and-status-pages` o `incident-response`. Añade `--no-restart` para cambiar `config.env` sin iniciar OneUptime.

Para leer o cambiar un ajuste, y después iniciar OneUptime con él:

```bash
./oneuptime config get HOST
./oneuptime config set SERVER_PRODUCTS monitoring-and-status-pages
./oneuptime start
```

`config set` dice qué servicios leen el ajuste, que `./oneuptime start` vuelve a crear con él. Rechaza un nombre que ninguna parte de OneUptime lee, y nombra el ajuste al que probablemente te referías.

### Iniciar OneUptime al arrancar el servidor

```bash
./oneuptime enable-boot
```

Así systemd inicia Docker cuando arranca el servidor. Después, Docker vuelve a iniciar los contenedores de OneUptime.

## Actualizar OneUptime

Haz primero una copia de seguridad y después ejecuta:

```bash
git checkout release
npm run update
```

`npm run update` añade a tu `config.env` los ajustes nuevos de `config.example.env` (tus propios valores se mantienen), descarga las imágenes nuevas e inicia la nueva versión. Igual que `npm start`, termina con **OneUptime is up!**

Los ajustes nuevos van al final de `config.env`, bajo una línea que nombra la versión, cada uno con el comentario de `config.example.env` que lo explica, y `npm run update` imprime sus nombres. Un ajuste que ya no lee ninguna versión se queda donde está: `npm run update` lo nombra, para que puedas borrar su línea.

La versión en marcha sigue sirviendo mientras arranca la nueva. Primero se ejecutan las migraciones de base de datos de la nueva versión, en un contenedor propio. La mayoría tarda segundos. Una que crea un índice en una tabla grande, o que espera un bloqueo, puede tardar muchos minutos. Deja que termine: detenerla revierte la migración, y el siguiente `npm start` la vuelve a ejecutar. Después, la aplicación nueva arranca junto a la antigua y toma el relevo en cuanto está lista. Entre medias, OneUptime no responde durante unos dos segundos, mientras Docker reemplaza `ingress`. Si la aplicación nueva no llega a estar lista, la antigua sigue sirviendo, y `npm run update` se detiene y dice por qué, con las últimas líneas de su registro.

Docker da a la aplicación antigua un minuto para detenerse. La aplicación lo usa para terminar los trabajos en segundo plano que está ejecutando y para guardar los datos que tiene en memoria. Un trabajo que sigue en ejecución cerca del final de ese minuto se detiene, y la cola lo vuelve a iniciar al cabo de unos minutos.

La segunda aplicación necesita 512 MB de memoria libre durante un minuto aproximadamente. Si hay menos, `npm start` lo dice, la aplicación antigua se detiene primero y OneUptime no responde hasta que la nueva está lista. Las migraciones se ejecutan entonces al arrancar la aplicación nueva, y Docker le da 20 minutos. Si tardan más, `npm run update` se detiene con `dependency failed to start`, y `npm run doctor` nombra la migración que sigue ejecutándose. Cuando termine, ejecuta `npm start` para iniciar el resto.

Antes de descargar, `npm run update` comprueba que el disco donde Docker guarda sus imágenes tiene sitio para las nuevas: aproximadamente lo que ocupan las imágenes de OneUptime que se ejecutan ahora, y además 2 GB para las bases de datos. Con menos, se detiene antes de cambiar nada y dice cuánto liberar; `ONEUPTIME_SKIP_DISK_CHECK=true npm run update` actualiza de todos modos. Cuando la nueva versión está en marcha, elimina las imágenes de versiones anteriores que ningún contenedor usa, para que no llenen el disco actualización tras actualización. Solo elimina las imágenes de OneUptime que se quedaron sin etiqueta y las que ejecutó esta instalación, nunca una imagen que use un contenedor, y nunca un volumen. Una imagen con etiqueta se queda mientras otra instalación del servidor pueda necesitarla todavía, como una copia de staging detenida: se nombra, con el `docker image rm` que la elimina cuando ya nada la necesite. Para conservarlas, ejecuta `npm run update -- --keep-old-images` o define `ONEUPTIME_KEEP_OLD_IMAGES=true` en `config.env`. `npm run cleanup` las elimina siempre que lo ejecutes.

`npm run update` también comprueba lo que necesita la descarga antes de cambiar nada, como hace `npm start`: avisa cuando este servidor sale por un proxy y el daemon de Docker no tiene ninguno, y se detiene ante un `IMAGE_REGISTRY` que Docker Compose rechaza. `ONEUPTIME_SKIP_PREFLIGHT=true npm run update` omite estas comprobaciones. Cuando la descarga falla, Docker dice por qué, y `npm run update` dice en qué punto te deja: la versión que se ejecutaba sigue en marcha, y los archivos de esta carpeta y `config.env` son ya los de la nueva versión. Cuando Docker pueda descargar, vuelve a ejecutar `npm run update`.

Antes de cambiar nada, `npm run update` pregunta si ejecutar `npm run backup`. Con las copias de seguridad de la Enterprise Edition configuradas y las copias de seguridad programadas activadas, hace en su lugar que la aplicación en marcha haga una copia de seguridad de PostgreSQL, cuando la nueva versión tiene migraciones de base de datos que ejecutar, y espera a esa copia: cuando falla, la actualización se detiene con su error y no cambia nada. Con `npm run backup` programado cada noche y nadie en la terminal para responder, como en una tarea de cron, ejecuta primero `npm run backup`, salvo que la nueva versión no tenga ninguna migración que ejecutar. `ONEUPTIME_SKIP_BACKUP=true npm run update` no hace ninguna copia de seguridad, y `SKIP_PRE_UPGRADE_BACKUP=true npm run update`, ninguna de las de la Enterprise Edition.

`npm run upgrade` hace todo esto, y más: se detiene antes de cambiar nada cuando `npm run doctor` encuentra algo que arreglar, y dice después qué llegó y qué se fue. Consulta [Actualizar con un solo comando](/docs/installation/upgrading#actualizar-con-un-solo-comando).

Pasar a una versión mayor nueva (de la 13 a la 14, por ejemplo) puede requerir más: lee [Actualizar a una nueva versión de OneUptime](/docs/installation/upgrading) antes de empezar.

`APP_TAG=release` en `config.env` descarga siempre la última versión de la Community Edition. Para quedarte en una versión, define `APP_TAG` con su número, por ejemplo `14.0.22`. Para la Enterprise Edition, las etiquetas son `enterprise-release` y `enterprise-14.0.22`.

Para seguir en su lugar el canal estable, define `APP_TAG=stable` (`enterprise-stable` para la Enterprise Edition) y ejecuta `npm run update`: esta carpeta sigue entonces la rama `stable`, que contiene la versión más reciente que lleva una semana publicada sin ninguna versión de corrección. [Canales de versiones](/docs/installation/upgrading#canales-de-versiones) da más detalles.

Para pasar a una versión y quedarte en ella, ejecuta `ONEUPTIME_UPDATE_TO=18.3.0 npm run update`: obtiene los archivos de esa versión y define `APP_TAG` con ella, para que las imágenes de la versión se ejecuten con sus propios archivos. `npm run update` se detiene antes de cambiar nada cuando la actualización se saltaría una versión mayor, e imprime este comando para cada versión mayor, una tras otra.

En un servidor sin acceso a internet, `npm run update` toma la versión de un paquete que `air-gap.sh` guardó en una máquina que llega a GitHub y Docker Hub: `ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.103 npm run update` lo comprueba, carga sus imágenes y pasa los archivos a esa versión, sin `docker compose pull`. Cuando `npm run update` no puede llegar a GitHub y no tiene ningún paquete, lo dice y no cambia nada. `IMAGE_REGISTRY` en `config.env` descarga cada imagen de tu propio registro en lugar de Docker Hub. Consulta [Docker Compose sin acceso a internet](/docs/installation/air-gapped#docker-compose).

Un ajuste que sigue en un valor predeterminado que una versión posterior cambió a propósito no es un valor tuyo: `npm run update` define el nuevo valor predeterminado, o dice qué cambió cuando el nuevo valor predeterminado cambia lo que hace OneUptime, como lista [Ajustes cuyo valor predeterminado cambió](/docs/installation/upgrading#ajustes-cuyo-valor-predeterminado-cambió). `ONEUPTIME_KEEP_OLD_DEFAULTS` en `config.env` conserva los ajustes que nombra.

Antes de hacer ninguna copia de seguridad o descargar una imagen, `npm run update` lista los cambios incompatibles entre la versión en marcha y aquella a la que pasa, con el título que les dan las notas de cada versión, y en una terminal pregunta si continuar, como dice [Cambios incompatibles entre versiones](/docs/installation/upgrading#cambios-incompatibles-entre-versiones).

### Pasar PostgreSQL a una versión principal más reciente

Una instalación nueva ejecuta PostgreSQL 17: `npm start` define `POSTGRES_VERSION=17` en `config.env` antes del primer arranque de PostgreSQL. Una instalación cuyo `config.env` no tiene `POSTGRES_VERSION`, como todas las instalaciones hechas antes, ejecuta PostgreSQL 15, que llega al final de su vida útil el 11 de noviembre de 2027: Estado de OneUptime avisa desde seis meses antes de ese día. PostgreSQL no arranca con datos que creó otra versión principal, así que una imagen nueva no basta: los datos pasan con un volcado y una restauración, que hace `npm run upgrade-postgres`. Haz primero una copia de seguridad y después ejecútalo en la carpeta `oneuptime`:

```bash
npm run backup
npm run upgrade-postgres
```

Detiene OneUptime, vuelca la base de datos con PostgreSQL 15 en la carpeta de copias de seguridad, inicia PostgreSQL 17 en un volumen nuevo, `oneuptime_postgres-17`, restaura en él el volcado y cuenta las filas de cada tabla en ambos lados. Cuando coinciden, define `POSTGRES_VERSION=17` y `POSTGRES_VOLUME=postgres-17` en `config.env` e inicia OneUptime con PostgreSQL 17. Cuando falla un paso, elimina el volumen nuevo y vuelve a iniciar OneUptime con PostgreSQL 15 y el volumen `oneuptime_postgres`, que conservan tus datos como estaban.

- OneUptime está caído mientras se ejecuta, durante lo que tarden el volcado y la restauración.
- El disco necesita sitio para el volcado y para una segunda copia de la base de datos.
- En un servidor sin acceso a Docker Hub, carga primero la imagen `postgres:17` con `docker load`.
- Con un PostgreSQL propio (`DATABASE_HOST`), no cambia nada: actualiza el tuyo como describe su proveedor.
- El inicio rápido independiente no tiene `npm run upgrade-postgres`: `compose.quickstart.yml` ejecuta PostgreSQL 15.

El volumen `oneuptime_postgres` y el volcado se quedan. Cuando OneUptime funcione con PostgreSQL 17, elimina el volumen con `docker volume rm oneuptime_postgres`. Después del cambio, volver a una versión anterior a `POSTGRES_VERSION`, con `npm run rollback` o `ONEUPTIME_UPDATE_TO`, se detiene sin cambiar nada: esa versión iniciaría PostgreSQL 15 en el volumen antiguo, sin lo que se escribió desde entonces.

## Desinstalar OneUptime

Detén OneUptime y elimina sus contenedores y su red:

```bash
npm run down
```

Tus datos se quedan en los volúmenes `oneuptime_postgres` y `oneuptime_clickhouse`, y la carpeta `oneuptime` conserva `config.env` y tus copias de seguridad. Para borrar también los datos:

```bash
sh Scripts/Install/WithConfig.sh docker compose down --volumes --remove-orphans
```

Después borra la carpeta `oneuptime`.

> [!CAUTION]
> `--volumes` borra para siempre cada monitor, incidente, usuario y toda la telemetría. Haz primero una copia de seguridad si podrías necesitar algo.

Después de `npm run upgrade-postgres`, los datos de PostgreSQL están en el volumen `oneuptime_postgres-17`, y `oneuptime_postgres` conserva los datos de antes del cambio hasta que lo elimines.

## Operar el inicio rápido independiente

Estos pasos son para el [inicio rápido independiente](#inicio-rápido-independiente-sin-clonar-sin-nodejs). Ejecútalos en la carpeta que contiene `compose.quickstart.yml`. Para detenerlo, ejecuta `docker compose -f compose.quickstart.yml down`: sus datos se quedan en sus volúmenes, salvo que añadas `--volumes`, que los borra para siempre.

### Actualizar el inicio rápido

Haz primero una copia de seguridad. Después vuelve a descargar los dos archivos en la misma carpeta, donde se queda tu `.env`, descarga las imágenes nuevas e inícialas:

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml pull
docker compose -f compose.quickstart.yml up -d
```

Descarga el archivo cada vez: lleva los ajustes de cada versión y sus valores predeterminados, que las imágenes nuevas necesitan. Antes de pasar a una nueva versión mayor, lee [Actualización](/docs/installation/upgrading).

El archivo nuevo también trae cada valor predeterminado que cambió, para cada ajuste que tu `.env` omite, sin los avisos que `npm run update` da antes: [Ajustes cuyo valor predeterminado cambió](/docs/installation/upgrading#ajustes-cuyo-valor-predeterminado-cambió) los enumera. Si tu `.env` apunta el inicio rápido a un PostgreSQL tuyo por TLS, OneUptime comprueba el certificado de la base de datos desde la versión posterior a la 18.4.0 (`DATABASE_SSL_REJECT_UNAUTHORIZED` es `true`), y no se conecta cuando no supera la comprobación. Antes de actualizar, pon la CA que lo firmó en `DATABASE_SSL_CA`, en el `.env`, salvo que lo haya firmado una CA pública, o define ahí `DATABASE_SSL_REJECT_UNAUTHORIZED=false` para conectarte sin comprobarlo, como antes.

Las migraciones de base de datos de la nueva versión se ejecutan al arrancar la aplicación: `up -d` las espera hasta 20 minutos, e inicia `ingress`, `probe-1` y `global-runner` en cuanto la aplicación está lista. Si se detiene con `dependency failed to start` mientras `docker compose -f compose.quickstart.yml logs app` sigue diciendo `Still applying`, deja que la migración termine y después vuelve a ejecutar `docker compose -f compose.quickstart.yml up -d`.

Hasta la 18.7, el inicio rápido ejecutaba un Valkey, que guardaba los trabajos en cola y las aprobaciones de flujos de trabajo que nadie había respondido aún. La nueva versión no necesita ninguno. Cuando actualizas desde ahí, se hace cargo por sí sola de lo que el Valkey antiguo aún guarda, y `up -d` deja ese contenedor en marcha para ello. Una hora después, elimina el contenedor:

```bash
docker compose -f compose.quickstart.yml rm --stop --force valkey
```

Para ejecutar de todos modos un Valkey con el inicio rápido, pon `COMPOSE_PROFILES=ha` y `VALKEY_HOST=valkey` en el `.env`, o `COMPOSE_PROFILES=clamav,ha` si también ejecutas ClamAV. No guarda nada en disco, así que, cuando se reinicia, los contadores de los límites de frecuencia empiezan de nuevo. Pon ahí también `VALKEY_APPEND_ONLY=yes` para conservarlos en su volumen `valkey`. El ClamAV incluido solo arranca cuando el `.env` tiene `COMPOSE_PROFILES=clamav`, y OneUptime analiza con él los archivos subidos en cuanto también tiene `CLAMAV_HOST=clamav`.

El archivo nuevo también monta la carpeta `certs` que está a su lado en el ingress, y el archivo que indica `TRUSTED_CA_CERTIFICATES_FILE` en la aplicación, el ingress, la sonda, el Runner global y el doctor, como hace la instalación completa: tu propio certificado y tu propia autoridad de certificación funcionan desde el `.env`. Docker crea la carpeta `certs`, vacía, si no existe. Si tu `.env` ya define `TRUSTED_CA_CERTIFICATES_FILE`, que antes no llegaba a ningún contenedor, pon ese archivo en su sitio antes de actualizar: mientras no exista, `up -d` se detiene con el mensaje de Docker `bind source path does not exist` antes de reemplazar ningún contenedor.

### Hacer copia de seguridad del inicio rápido

PostgreSQL guarda todo lo que configuras. El inicio rápido guarda las claves para leerlo en sus volúmenes `server-secrets` y `agent-secrets`: `ENCRYPTION_SECRET`, que cifra las contraseñas que guarda OneUptime, como la de tu servidor SMTP, la contraseña de la base de datos y la clave de la sonda. Haz copia de la base de datos y de las claves juntas, con tu `.env`:

```bash
docker compose -f compose.quickstart.yml exec -T postgres sh -c 'pg_dump -Fc -U "$POSTGRES_USER" "$POSTGRES_DB"' > oneuptime.dump
docker compose -f compose.quickstart.yml run --rm -T init-secrets tar -C /run -cf - oneuptime-secrets oneuptime-agent-secrets > oneuptime-secrets.tar
```

Quien tenga `oneuptime-secrets.tar` puede leer lo que contiene el volcado: guarda ambos fuera del servidor, donde solo tú puedas leerlos. La telemetría de ClickHouse no está en ellos. Haz la copia cada día, con cron por ejemplo, y luego confirma **Este servidor tiene copias de seguridad** en Configuración del servidor del Admin Dashboard.

### Restaurar el inicio rápido

Restaura en un inicio rápido que nunca se haya iniciado: en una carpeta de otro servidor, o en una carpeta con otro nombre en este, ya que Docker Compose nombra los volúmenes según la carpeta. Pon allí los dos archivos como en [Inicio rápido independiente](#inicio-rápido-independiente-sin-clonar-sin-nodejs), con tu `.env`, `oneuptime.dump` y `oneuptime-secrets.tar`, y ejecuta:

```bash
docker compose -f compose.quickstart.yml run --rm -T init-secrets tar -C /run -xf - < oneuptime-secrets.tar
docker compose -f compose.quickstart.yml up -d postgres
docker compose -f compose.quickstart.yml exec -T postgres sh -c 'until pg_isready -q -h 127.0.0.1; do sleep 1; done; pg_restore -U "$POSTGRES_USER" -d "$POSTGRES_DB" --no-owner --no-acl --exit-on-error' < oneuptime.dump
docker compose -f compose.quickstart.yml up -d
```

Las claves vuelven antes de que se cree PostgreSQL, así que se crea con la contraseña antigua de la base de datos, y OneUptime lee lo que cifró el servidor antiguo, tu contraseña SMTP incluida. Una copia de seguridad se restaura en la versión de OneUptime que la hizo, o en una más reciente. Para restaurar en un inicio rápido que ya se ha iniciado, borra primero sus datos con `docker compose -f compose.quickstart.yml down --volumes`.

## Comprobar tu instalación

Cuando algo no funcione, ejecuta el doctor en la carpeta `oneuptime`:

```bash
npm run doctor
```

Muestra lo que está mal, lo más grave primero, cada línea con la solución exacta, y termina con **Everything looks right.** o con el número de cosas que arreglar. Comprueba cada contenedor y muestra las últimas líneas del registro de los que no están en marcha, `config.env`, que `HOST` llega a este servidor y que un proxy delante de él transmite el nombre de host y `X-Forwarded-Proto`, el certificado cuando `PROVISION_SSL` está activado y el espacio libre en disco. También pregunta a OneUptime qué ve de sí mismo: PostgreSQL, ClickHouse y Valkey, las migraciones, las colas, la telemetría que aceptó y después perdió y las veces que no estuvo recibiendo en el último día, la telemetría que rechaza ahora porque su búfer en disco o la memoria de Valkey están casi llenos, si los relojes de PostgreSQL, ClickHouse y Valkey coinciden con el suyo, la versión y los pasos de configuración del servidor, como el correo y las sondas. Una comprobación de OneUptime que no pudo ejecutarse nunca cuenta como superada: una cuya propia lectura falló, como una consulta que se quedó sin tiempo, se marca con ! y el motivo, y mientras alguna no haya podido ejecutarse, el doctor termina con cuántas de las comprobaciones del servidor no encontraron nada y cuántas no pudieron ejecutarse, nunca con **Everything looks right.** Cada una de esas comprobaciones tiene unos segundos, para que OneUptime responda dentro de los 10 que espera el doctor: una base de datos que acepta conexiones pero no responde a tiempo se marca con ✗ por demasiado lenta, y una comprobación que se quedó sin tiempo se marca con ! como una que no pudo ejecutarse. Cuando OneUptime no responde en absoluto al doctor, como cuando una base de datos se cuelga, eso también se marca con ✗, con el comando que muestra el registro de la aplicación. Las líneas marcadas con • son útiles de saber, pero no son un fallo, y no se cuentan: qué productos están desactivados en este servidor y dónde se eligió, y las comprobaciones que no pudieron ejecutarse porque una base de datos que necesitan no responde. Un nombre de `SERVER_PRODUCTS` que OneUptime no conoce se marca con ! para que lo revises. `npm start` termina con las mismas comprobaciones y solo dice lo que necesita atención. El doctor también avisa cuando Docker no se inicia al arrancar el servidor, así que OneUptime no volvería después de un reinicio, y marca con • un servidor en el que no puede saberlo.

Cuando un arranque falla, porque Docker Compose no pudo iniciar un contenedor o porque OneUptime no respondió a tiempo, `npm start` ejecuta el doctor antes de detenerse: lo último que aparece en pantalla es lo que está mal, con la solución. Aun así termina con un error, para que un script que ejecuta `npm start` también se detenga. `npm run update` termina con `npm start`, así que lo mismo vale para una actualización.

Cuando OneUptime no está listo, el doctor pregunta a la aplicación qué ve de sí misma desde dentro de su contenedor, para que la respuesta no dependa del ingress. Cuando la aplicación no está en marcha, comprueba cada base de datos desde su propio contenedor: si PostgreSQL acepta el `DATABASE_PASSWORD` de `config.env` y, si no, por qué; si Valkey responde y cuánto está de lleno; y si ClickHouse responde.

El espacio libre se comprueba en el disco donde Docker guarda sus imágenes y, desde dentro del contenedor de cada base de datos, en el disco en el que está su volumen, así que también se comprueban un volumen en otro disco y la máquina virtual de Docker Desktop. Cuando un disco está casi lleno, la solución es `npm run cleanup`, que elimina las imágenes de versiones anteriores de OneUptime que ningún contenedor usa, y nunca un volumen.

Un servicio que ahora está en marcha puede haberse detenido y vuelto a iniciar durante la noche. Cuando un contenedor se reinició en las últimas 24 horas, el doctor dice cuántas veces, cuándo se inició por última vez y cómo terminó su última ejecución, con las líneas que imprimió en el minuto anterior. Cuando se detuvo por quedarse sin memoria, nombra el ajuste de `config.env` que dimensiona su memoria. Un servicio que usa más del 90% del límite de memoria de su contenedor también merece un vistazo, antes de que lo detengan.

Los propios servicios de OneUptime - la aplicación, las sondas, el runner y el ingress - deberían ejecutar todos la misma versión. Cuando no es así, como una sonda que se quedó con la imagen de antes de `npm run pull`, o un `docker-compose.override.yml` que da a un servicio una imagen propia, el doctor lista la imagen, la versión y el ID de imagen que ejecuta cada uno, y dice si `npm start` lo corrige. También lo dice cuando Docker Compose iniciaría uno de ellos con una imagen distinta de la que ejecuta: una descargada desde que se inició, u otro `APP_TAG` en `config.env`.

Para ver además los errores recientes de cada servicio, cada uno con el nombre del servicio:

```bash
npm run doctor -- --logs
```

Muestra los errores de la última hora, cada uno con su hora. Para leer más atrás, añade cuánto, como `--since 6h` o `--since 2d`, o una fecha, como `--since 2026-12-01`. Un mensaje de error de OneUptime que da una referencia nombra el comando que la encuentra, con la referencia ya puesta. Imprime cada línea que nombra la referencia, con las líneas que su servicio registró justo antes y después, de las últimas 24 horas salvo que `--since` diga otra cosa:

```bash
npm run doctor -- --logs --reference 1a2b3c4d
```

Para dejar que el doctor haga las correcciones que puede hacer con seguridad, ejecútalo con `--fix`:

```bash
npm run doctor -- --fix
```

Primero corrige `config.env` como lo haría `npm start`: una clave o una contraseña de un almacén de datos que sigue con el marcador de `config.example.env` recibe un valor aleatorio propio. Conserva el archivo antiguo como `config.env.bak-<date>-<time>` y escribe el nuevo entero o nada, para que un disco lleno nunca lo deje a medio escribir. Después de sus comprobaciones, nombra cada una de las demás correcciones que puede hacer, con su comando, y solo la hace cuando respondes que sí:

- iniciar un servicio que se detuvo o que no tiene contenedor;
- volver a crear los servicios que usan un valor que cambió en `config.env`;
- apuntar las sondas incluidas al ingress, cuando llaman a un puerto en el que no está publicado;
- cuando un disco está casi lleno, eliminar las imágenes de versiones anteriores de OneUptime que no usa ningún contenedor.

En un script, `npm run doctor -- --fix --yes` las hace todas sin preguntar. `--fix` nunca cambia `DATABASE_PASSWORD`, `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, `HOST`, `PROVISION_SSL` ni `SERVER_PRODUCTS`, nunca elimina un volumen ni ningún dato, nunca ejecuta, salta ni deshace una migración, nunca pasa OneUptime a una versión anterior y nunca cambia al perfil de poca RAM ni sale de él. Para esas cosas, dice qué hacer.

Termina con el código `1` cuando hay que arreglar algo marcado con ✗, para que un script pueda ejecutarlo. El Admin Dashboard muestra lo que OneUptime ve de sí mismo en la parte superior de **Estado de OneUptime**, y en Kubernetes lo muestra `HelmChart/Public/diagnose.sh`, que además comprueba la dirección que abre la gente y su certificado. Cada línea que OneUptime escribe en sus registros empieza con la hora en que se escribió, en UTC, y su nivel. Una línea escrita al responder a una solicitud también lleva la referencia de esa solicitud, la que un mensaje de error muestra a la persona cuya solicitud falló: búscala en los registros para encontrar todas las líneas de esa solicitud.

### Leerlo desde un script

Para un script, una comprobación programada o una solicitud de soporte, el doctor imprime su ejecución como un único documento JSON, y termina con el mismo código con el que termina sin él:

```bash
npm run --silent doctor -- --json
```

`--silent` deja fuera de la salida las primeras líneas del propio npm. El documento sigue `Scripts/Install/DoctorReport.schema.json` de la carpeta `oneuptime`:

| Campo | Qué contiene |
| --- | --- |
| `schemaVersion` | `1`. |
| `tool` | `npm-run-doctor`, `diagnose-sh` para `diagnose.sh` en Kubernetes, o `quickstart-doctor` para el doctor del inicio rápido independiente. |
| `version` | La versión que OneUptime dijo que ejecuta, o `null` cuando no respondió. |
| `checkedAt` | Cuándo se ejecutó el doctor, en UTC. |
| `target` | Qué comprobó: `kind` (`docker-compose`, `docker-compose-quickstart` o `kubernetes`), con la carpeta y `HOST`, o el contexto, el namespace, la release y el host. |
| `findings` | Cada hallazgo: su `id`, su `level` (`fix`, `warn`, `note` u `ok`), su `source` (`server` para lo que OneUptime encontró de sí mismo, `host` para las comprobaciones propias del doctor), su `component`, su `title`, su `fix` (o `null`) y sus `details`. |
| `skipped` | Cada comprobación que no pudo ejecutarse, con el motivo: su `id`, `source`, `component`, `title` y `fix`. |
| `summary` | La línea con la que termina el doctor. |
| `exitCode` | `0`, `1` o `2`: el código con el que termina. |

El `id` de cada hallazgo, como `disk-low` o `setup-email`, es el mismo de una versión a otra, digan lo que digan sus palabras, así que compara con él, nunca con `title`. Los hallazgos propios de OneUptime conservan el id que OneUptime les da. Mientras `schemaVersion` sea `1`, se pueden añadir campos e ids, y ninguno se renombra ni se elimina.

Para una tarea de cron que solo debe enviar un correo cuando algo va mal:

```bash
npm run --silent doctor -- --quiet
```

No imprime nada cuando todo va bien, y si no, lo que necesita atención, lo más grave primero, cada cosa con su solución. `--fix` no se ejecuta con `--json` ni con `--quiet`, porque pregunta antes de cada corrección, ni tampoco `--bundle`, cuyo archivo contiene el informe que ellos no imprimen. En Kubernetes, `diagnose.sh --json` y `diagnose.sh --quiet` hacen lo mismo, y en el inicio rápido independiente lo hace su doctor, con `-T` para que Docker Compose no le dé una terminal: `docker compose -f compose.quickstart.yml run --rm -T doctor --json`.

## Vigilar OneUptime desde fuera

OneUptime avisa a sus administradores maestros cuando fallan su correo, sus sondas o sus bases de datos, pero les avisa desde dentro. Cuando el servidor se detiene, o lo hacen PostgreSQL, Valkey o los workers en segundo plano, nada dentro de él puede avisar a nadie. Así que vigílalo también desde otro sitio: desde OneUptime Cloud, desde un segundo OneUptime o desde cualquier servicio de monitorización de disponibilidad.

### Enviar un latido

Un latido es una solicitud que OneUptime envía cada minuto mientras está bien: PostgreSQL, ClickHouse y Valkey responden, y un servidor toma sus trabajos en segundo plano. Cuando cualquiera de ellos se detiene, también se detienen las solicitudes, y quien las vigila recibe un aviso.

1. En OneUptime Cloud o en otro OneUptime, [crea un monitor de solicitudes entrantes](/docs/monitor/incoming-request-monitor#crear-un-monitor-de-solicitudes-entrantes) que pase a Sin conexión cuando no llegue ninguna solicitud, como en [Alertar cuando cesan las llamadas](/docs/monitor/incoming-request-monitor#marcar-sin-conexión-si-no-hay-latido-en-10-minutos-un-interruptor-de-hombre-muerto). Copia su URL de latido.
2. Pon la URL en `config.env`:

   ```bash title="config.env"
   SELF_HEARTBEAT_URL=https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
   ```

3. Ejecuta `npm start`.

En el inicio rápido independiente, pon la misma línea en el archivo `.env` junto a `compose.quickstart.yml` y vuelve a ejecutar `docker compose -f compose.quickstart.yml up -d`.

Cada solicitud es un POST con la versión de OneUptime que ejecuta el servidor, y nada más. La parte superior de **Estado de OneUptime**, en el Admin Dashboard, muestra cuándo se envió la última y qué respondió la URL. Con `SELF_HEARTBEAT_URL` vacío, OneUptime no envía ninguna.

Si el proyecto del monitor [exige un secreto en cada solicitud](/docs/monitor/incoming-request-monitor#exigir-un-secreto-en-cada-solicitud), o si otro servicio pide un token bearer, define también ese secreto:

```bash title="config.env"
SELF_HEARTBEAT_SECRET=YOUR_SECRET
```

Cada solicitud lo lleva entonces, como `Authorization: Bearer`, y no se envía a ninguna otra dirección. Sin secreto, o con uno incorrecto, un proyecto así responde `401`, y **Estado de OneUptime** lo indica.

### Comprobar su dirección

`https://<HOST>/status/health` responde `200` mientras nada en **Estado de OneUptime** necesita arreglo, y `503` mientras algo lo necesita, o mientras OneUptime no puede saberlo. No necesita iniciar sesión, así que no dice más que `ok`, `degraded` o `unknown`. Apunta a ella un monitor HTTP. Para vigilar una parte cada vez:

| Dirección | Responde `200` mientras |
| --- | --- |
| `/status/health` | Nada en **Estado de OneUptime** necesita arreglo. |
| `/status/ready` | La aplicación está lista y llega a PostgreSQL. |
| `/status/database` | PostgreSQL responde. |
| `/status/global-cache` | Valkey responde, o OneUptime funciona sin él. |
| `/status/analytics-database` | ClickHouse responde. |

Una dirección solo responde mientras lo hace el servidor: cuando todo el servidor está caído, solo el silencio del latido lo dice. Usa ambos.

Los trabajos en segundo plano de OneUptime comprueban lo que ve de sí mismo cada 5 minutos, y guardan lo que encuentran durante 90 días. **Estado de OneUptime** muestra la última comprobación, con desde cuándo está cada problema y lo que se resolvió en las últimas 24 horas, y su página Historial muestra los últimos 30 días: cuándo empezó cada problema, cuándo se resolvió y, de cada día, la parte de las comprobaciones que no encontraron nada que arreglar. El Historial también muestra lo que cambió en el servidor: cada proceso `app` o `worker` que se inició, con la versión que ejecuta, cada cambio de versión, cada ejecución de migraciones y cada guardado de los ajustes del servidor, con los nombres de los ajustes y quién los guardó, nunca sus valores. Un problema que empezó en las 2 horas siguientes a un cambio de versión, un cambio de ajustes o una ejecución de migraciones se muestra junto a él. Si la última comprobación tiene más de 15 minutos, ambas páginas lo dicen: comprueba que el servicio `app`, o el servicio `worker` de la superposición de escala, está en marcha. «Volver a comprobar», en la página, `npm run doctor` y `diagnose.sh` comprueban siempre al momento.

Al arrancar, la aplicación espera a PostgreSQL hasta que responde, en lugar de reiniciarse. ClickHouse y, si usa uno, Valkey tienen unos segundos para responder. Después arranca sin ellos: los monitores, los incidentes y los avisos de guardia continúan, y `/status/ready` y **Estado de OneUptime** dicen cuál falta. Cada vez que lo vuelve a intentar, su registro dice a cuál espera, por qué y qué revisar. El doctor muestra la misma causa:

```text
Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 20 s.
```

Corrige lo que indica la línea y luego ejecuta `npm start`. Para que la aplicación se detenga pasado un tiempo, define `DATASTORE_BOOT_WAIT_TIMEOUT_MS` en `config.env` con ese tiempo en milisegundos.

Un error que el código de la aplicación no trata (un panic) termina la solicitud o el trabajo en el que ocurrió, y la aplicación sigue funcionando: la solicitud se responde con un error y el trabajo se vuelve a intentar como cualquier trabajo que falla. Solo cuando termina una parte de la que la aplicación no puede prescindir, como la que recoge los trabajos en cola, la aplicación acaba lo que puede durante un máximo de 10 segundos y sale con el código 1, y Docker la inicia de nuevo. Su registro tiene una línea con `panicked at` que dice en qué parte del código ocurrió el error. `npm run doctor -- --logs` la muestra.

## Solución de problemas

Empieza por `npm run doctor`: nombra la mayoría de los problemas de abajo, con su solución.

Cuando pidas ayuda, en un issue de GitHub o en [oneuptime.com/support](https://oneuptime.com/support), adjunta el único archivo que `npm run doctor -- --bundle` escribe en la carpeta `oneuptime`, `oneuptime-support-<host>-<UTC time>.tar.gz`. Contiene lo que dice el doctor, `docker compose ps`, el estado de cada contenedor según `docker inspect`, las últimas 1000 líneas del registro de cada servicio, `config.env` con el valor de cada secreto sustituido por `[redacted]`, y las versiones de OneUptime, de Docker y de las imágenes; cuando OneUptime responde, también su propio paquete de soporte y sus comprobaciones. Se escribe también mientras OneUptime está caído, solo tú puedes leerlo y no se envía a ningún sitio: lo adjuntas tú. Los registros pueden nombrar aun así a tus usuarios y lo que monitorizan, así que léelo antes de compartirlo.

:::details npm start se detiene antes de iniciar OneUptime
`npm start` comprueba primero el servidor y se detiene ante cualquier cosa que impediría que OneUptime funcione: falta Docker o su plugin de Compose, Docker no está en marcha o tu usuario no puede usarlo, otro programa ocupa un puerto, o `HOST` es una dirección que ningún navegador puede abrir. Cada línea marcada con ✗ dice qué cambiar. Cámbialo y vuelve a ejecutar `npm start`. Si una comprobación se equivoca con tu servidor, arranca sin las comprobaciones:

```bash
ONEUPTIME_SKIP_PREFLIGHT=true npm start
```
:::

:::details Docker dice "permission denied" cuando ejecutas npm start
Tu usuario no puede llegar al daemon de Docker. Añádelo al grupo `docker` y después cierra la sesión y vuelve a iniciarla:

```bash
sudo usermod -aG docker $USER
```
:::

:::details El ingress no puede arrancar porque el puerto 80 o 443 está en uso
Otro programa del servidor, a menudo un servidor web, ocupa el puerto. `npm start` comprueba los puertos antes de iniciar nada, y nombra el contenedor que ocupa uno cuando lo ejecuta Docker. Detén ese programa, o mueve el ingress a otros puertos y pon el programa delante de OneUptime como se describe en [Usar tu propio proxy inverso](#usar-tu-propio-proxy-inverso).
:::

:::details npm start termina con "Maximum retries reached"
`npm start` ejecuta el doctor cuando termina de esta forma, e imprime lo que encuentra debajo del mensaje: el servicio que no está listo, las últimas líneas de su registro y la solución. Para volver a ejecutarlo, en la carpeta `oneuptime`:

```bash
npm run doctor
```

La comprobación con la que termina `npm start` se rindió antes de que OneUptime respondiera. El primer arranque puede tardar más de lo que espera la comprobación, mientras se descargan las imágenes y se crean las bases de datos. También una actualización, mientras se ejecutan las migraciones de base de datos: el registro de la aplicación dice cuál se ejecuta, cada 30 segundos mientras una tarda mucho, y si espera un bloqueo. Deja que termine, ya que reiniciar OneUptime revierte la migración en curso y el siguiente arranque la vuelve a ejecutar. Mira qué se está ejecutando y lee los logs:

```bash
npm run ps
npm run logs
```

Cuando todos los contenedores estén en marcha, vuelve a ejecutar la comprobación con `npm run status-check`. Comprueba el ingress donde lo publica `ONEUPTIME_HTTP_PORT`, con su dirección y su puerto, como `127.0.0.1:8080`, y con el nombre de host `localhost`, como lo haría un navegador en el servidor. Con `PROVISION_SSL=true` también comprueba `HOST` por HTTPS, donde `STATUS_PAGE_HTTPS_PORT` publica el ingress.
:::

:::details El navegador muestra "OneUptime no está configurado para esta dirección"
Abriste OneUptime en una dirección distinta de su `HOST`, como la dirección IP del servidor mientras `HOST` sigue siendo `localhost`. La página muestra la línea `HOST` para la dirección que abriste, con un botón que la copia: pon esa línea en `config.env` y después ejecuta `npm start`. Si abriste la dirección de `HOST` y la página dice que tu proxy no la transmitió, configura el proxy para que transmita el nombre de host que pidió el navegador: Caddy lo hace por defecto, Nginx con `proxy_set_header Host $host;` y Apache con `ProxyPreserveHost On`.
:::

:::details Algunas páginas cargan, pero fallan las actualizaciones en directo o las subidas
Abre OneUptime en la dirección de `HOST`. El ingress dirige las solicitudes por nombre de host: solo `HOST` y `localhost` llegan a toda la aplicación, y cualquier otro nombre, como la dirección IP del servidor, se trata como un dominio de página de estado. Define `HOST` con el nombre que se usa y después ejecuta `npm start`.
:::

:::details Registrarse o iniciar sesión falla con "Page not found"
La página de registro carga, pero el registro falla con `Page not found - /identity/signup` y el inicio de sesión con `Page not found - /identity/login`. La solicitud llegó a OneUptime con un nombre de host distinto de `HOST`, así que el ingress la dirigió como el dominio propio de una página de estado, donde el registro y el inicio de sesión de OneUptime no están disponibles. Comprueba estas dos cosas:

- `HOST` es la dirección que abre la gente, con su puerto si usan uno, como `oneuptime.example.com:8080`. Ejecuta `npm start` después de cambiarlo.
- Un proxy delante de OneUptime transmite el nombre de host que pidió el navegador. Caddy lo hace por defecto, Nginx con `proxy_set_header Host $host;` como en [Usar tu propio proxy inverso](#usar-tu-propio-proxy-inverso), y Apache con `ProxyPreserveHost On`.
:::

:::details El navegador avisa sobre el certificado después de definir PROVISION_SSL
Hasta que Let's Encrypt emite el certificado, el ingress sirve uno autofirmado temporal. Si el aviso sigue más de unos minutos, comprueba que:

- `HOST` es un nombre de dominio, no una dirección IP ni `localhost`.
- El registro DNS del dominio apunta a este servidor.
- El puerto 80 es accesible desde Internet, para que Let's Encrypt pueda validar el dominio.

Cuando falla un pedido, la aplicación registra un error que empieza por `CoreSSL:EnsurePrimaryHostCertificate`, seguido en la misma línea del propio motivo de Let's Encrypt y de qué hacer:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
```
:::

:::details La sonda incluida aparece como Desconectado después de mover el puerto del ingress
El Admin Dashboard muestra la sonda en **Ajustes > Compartido con todos los proyectos > Sondas globales**. Llega a OneUptime en `GLOBAL_PROBE_1_ONEUPTIME_URL`, que de forma predeterminada es `http://localhost` (puerto 80). `npm start` la mueve al puerto del ingress mientras apunte a `localhost`. Si la definiste con otra dirección, o iniciaste OneUptime con la Docker CLI, defínela con el nuevo puerto del ingress, por ejemplo `http://localhost:8080`, y reinicia OneUptime.
:::

:::details Estado de OneUptime dice que hay consultas de PostgreSQL esperando un bloqueo
**Estado de OneUptime** cuenta las consultas que llevan más de 30 segundos esperando un bloqueo y nombra la sesión que lo retiene: su ID de proceso, aplicación, usuario, dirección y estado, como `pid 4123 (psql, postgres@10.0.0.5, idle in transaction)`. Cinco esperas así son algo que arreglar, y una que lleva más de 5 minutos esperando merece un vistazo. Nunca cuenta la espera de uno de los bloqueos consultivos propios de OneUptime: una réplica espera uno mientras otra ejecuta las migraciones, y las escrituras sujetas a los límites de un proyecto se turnan a propósito.

La causa habitual es una sesión que se quedó en una transacción, como un `psql` que se dejó abierto después de `BEGIN`. Termínala con el ID de proceso que indica el hallazgo. Su transacción abierta se revierte:

```bash
echo "SELECT pg_terminate_backend(4123);" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

Nunca termines una sesión que ejecuta una migración: el hallazgo dice cuándo la sesión que retiene el bloqueo ejecuta una de las de OneUptime, y las consultas siguen en cuanto ha terminado.
:::

:::details Estado de OneUptime dice que una transacción de PostgreSQL lleva horas abierta
Las sesiones propias de OneUptime no pueden mantener una transacción abierta mucho tiempo. Otro cliente de su base de datos sí: un `psql` que se dejó abierto después de `BEGIN`, un `pg_dump` largo, una herramienta de informes, una transacción preparada que nadie confirmó o un slot de replicación cuyo standby o consumidor se quedó atrás. El vacuum no puede eliminar una fila que esa transacción todavía podría ver, así que las tablas y sus índices crecen y las consultas se ralentizan.

**Estado de OneUptime** nombra lo que ha mantenido una transacción abierta más de una hora: la sesión, con su ID de proceso, aplicación, usuario, dirección y estado; la transacción preparada, con su gid; o el slot de replicación. Pasadas 6 horas, o en cuanto retrasa el vacuum en más de 100 millones de ID de transacción, es algo que arreglar. De una copia de seguridad o una restauración, como el `pg_dump` de `npm run backup`, se dice que lo es: deja que termine salvo que esté atascada. Nunca termines una sesión que ejecuta una migración de OneUptime.

Termina una sesión con el ID de proceso que indica el hallazgo. Su transacción abierta se revierte:

```bash
echo "SELECT pg_terminate_backend(4123);" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

Estado de OneUptime también nombra una tabla con más de un millón de filas muertas, más de una quinta parte de sus filas vivas, que el vacuum no ha limpiado en un día. Cuando nada retrase ya el vacuum, pásale el vacuum a la tabla que indica el hallazgo:

```bash
echo 'VACUUM (VERBOSE, ANALYZE) public."MonitorProbe";' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

Si vuelve a ocurrir, comprueba que el autovacuum está activado, para PostgreSQL y para esa tabla.
:::

:::details Estado de OneUptime dice que PostgreSQL, ClickHouse o Valkey no responde
**Estado de OneUptime** dice por qué, con la primera línea del error: se rechazó la conexión, el nombre de host no se resuelve, falló TLS, falló la autenticación, la base de datos no existe, el almacén de datos tiene todos los clientes que permite, todavía se está iniciando o no puede escribir en su disco. La solución nombra los ajustes de `config.env` que hay que cambiar, como `DATABASE_PASSWORD` para una contraseña de PostgreSQL incorrecta, y después `npm start`. Nunca se muestra una contraseña ni una cadena de conexión que aparezca en el error.

PostgreSQL puede responder mientras las consultas de OneUptime fallan: todas las conexiones del propio pool de OneUptime están ocupadas por consultas lentas o bloqueadas, así que cada consulta espera una y falla. Estado de OneUptime abre entonces una conexión propia, fuera del pool, y dice que el pool está lleno mientras PostgreSQL responde. Sus esperas de bloqueo y transacciones largas de PostgreSQL nombran las sesiones que estorban: termina esas primero. Un pool que estaba lleno al empezar y al terminar la comprobación, con consultas esperando, merece un vistazo aunque sus consultas sigan pasando.

El pool de cada contenedor tiene `DATABASE_MAX_OPEN_CONNECTIONS` conexiones, 50 de forma predeterminada. Si OneUptime necesita más, auméntalo en `config.env` dentro del `max_connections` de PostgreSQL (`POSTGRES_MAX_CONNECTIONS`, 500 de forma predeterminada), con sitio para el pool de cada contenedor, y ejecuta `npm start`.
:::

:::details El disco de PostgreSQL se está llenando
El PostgreSQL incluido guarda sus datos en el volumen `postgres`, en el propio disco del servidor, que ya vigila la comprobación del disco de ClickHouse. Cuando PostgreSQL tiene un disco propio, define `POSTGRES_VOLUME_SIZE_BYTES` en `config.env` con su tamaño (`500G`, `500Gi` o bytes) y ejecuta `npm start`: **Estado de OneUptime** dice entonces cuánto está de lleno, contando todas las bases de datos y el WAL, merece un vistazo a partir del 80 % usado y es algo que arreglar a partir del 90 %, y **Estado > Capacidad** también envía un correo a los administradores maestros. Vuelve a definirlo cuando amplíes el disco.

Un slot de replicación que nada usa - un standby que se retiró, una herramienta de copias de seguridad o de captura de cambios que se detuvo - conserva cada segmento de WAL desde la última vez que se usó. Estado de OneUptime nombra uno que conserva más de 1 GB, con el comando que lo elimina. Elimínalo solo cuando ya nada lo necesite:

```bash
echo "SELECT pg_drop_replication_slot('old_standby');" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

Cuando PostgreSQL rechaza una escritura porque su disco está lleno, Estado de OneUptime lo dice durante los 10 minutos siguientes a la última, se haya definido o no el tamaño, y, cuando PostgreSQL deja de responder, dice que lo detuvo su disco.
:::

:::details Necesitas las líneas DEBUG de un servicio
En el Admin Dashboard, abre **Estado de OneUptime > Registros de diagnóstico** y sube el nivel de log de un servicio: la aplicación, el worker (y con él los workers críticos), el writer de telemetría, las sondas globales o el Runner global. Elige un nivel y durante cuánto tiempo: 15 minutos, 1 hora o 4 horas. No se reinicia nada, así que lo que estás depurando sigue como está. La aplicación, el worker y el writer de telemetría registran a ese nivel en menos de 10 segundos; las sondas incluidas y el Runner global lo hacen desde su siguiente contacto, en menos de un minuto. Cada uno vuelve a `LOG_LEVEL` por sí mismo cuando se acaba el tiempo, o cuando eliges **Volver a LOG_LEVEL ahora**. **Registro de estado** registra quién subió qué nivel, y cuándo volvió. Las líneas DEBUG pueden contener datos sensibles, así que sube el nivel solo el tiempo que lo necesites.

Para mantener un servicio en un nivel propio, define su variable en `config.env` y ejecuta `npm start`: `APP_LOG_LEVEL`, `GLOBAL_PROBE_1_LOG_LEVEL`, `GLOBAL_PROBE_2_LOG_LEVEL` o `GLOBAL_RUNNER_LOG_LEVEL`, y con `docker-compose.scale.yml`, `WORKER_LOG_LEVEL`, `CRITICAL_WORKER_LOG_LEVEL` y `TELEMETRY_WRITER_LOG_LEVEL`. Si está vacía, cada una sigue a `LOG_LEVEL`.
:::

:::details Un mensaje de error da una referencia
La referencia, como `1a2b3c4d`, es el comienzo del id de la solicitud que falló, y la respuesta de OneUptime a esa solicitud nombra el id completo en su cabecera `X-Request-Id`. El ingress y la aplicación escriben el id en sus líneas de la solicitud: el ingress al final de su línea de acceso, como `req=` y el id, y la aplicación después de la hora y el nivel de cada línea que escribe mientras responde, como `[ref 1a2b3c4d]`. De una solicitud que falló, la aplicación escribe además una línea que dice qué solicitud era y qué salió mal, así que una búsqueda de la referencia en ambos registros muestra qué falló y por qué:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app ingress | grep -i 1a2b3c4d
```

Con `LOG_FORMAT=json`, cada línea de la aplicación contiene la referencia en su campo `reference`, y el id completo en `requestId`.

Un proxy delante de OneUptime puede enviar un id propio en `X-Request-Id`, para que sus registros nombren la misma solicitud. OneUptime conserva un id que empieza con ocho dígitos hexadecimales y sigue con hasta 120 letras, dígitos, puntos, guiones, guiones bajos o dos puntos, como un UUID, y sustituye cualquier otro id por uno propio.
:::

## Próximos pasos

:::cards
- [Terminar de configurar el servidor](/docs/installation/self-hosting-guide#terminar-de-configurar-el-servidor): El correo, luego los SMS y las llamadas, cada uno con una prueba.
- [Inicio rápido](/docs/introduction/quickstart): Tu primer monitor, tu primera política de guardia y tu primera página de estado.
- [Actualizar a una nueva versión de OneUptime](/docs/installation/upgrading): Lo que cada versión mayor necesita de ti.
- [Arquitectura autoalojada](/docs/self-hosted/architecture): Cómo encajan los componentes.
:::
