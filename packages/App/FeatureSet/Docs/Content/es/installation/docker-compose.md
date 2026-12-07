# Docker Compose

Ejecuta una instancia completa y gratuita de OneUptime en un solo servidor Linux con Docker Compose. Esta página te lleva de un servidor recién creado a una instancia en marcha, y después trata HTTPS, el endurecimiento para producción, las copias de seguridad, las actualizaciones y la desinstalación. Para trabajar en el código de OneUptime, consulta [Desarrollo local](/docs/installation/local-development).

:::cards
- [Instalar OneUptime](#instalar-oneuptime): De un servidor recién creado a tu primera cuenta, en cinco pasos.
- [Configurar HTTPS](#configurar-https): Deja que OneUptime obtenga un certificado, o pon delante tu propio proxy.
- [Lista de comprobación para producción](#lista-de-comprobación-para-producción): Lo que hay que resolver antes de que llegue el tráfico real.
- [Actualizar OneUptime](#actualizar-oneuptime): Pasa a la última versión.
:::

## Cómo funciona

Docker Compose ejecuta cada parte de OneUptime como un contenedor en tu servidor. Todo el tráfico entra por el contenedor `ingress`, que lo dirige a la `app`. La aplicación guarda sus datos en PostgreSQL, ClickHouse y Valkey. Una sonda incluida ejecuta las comprobaciones de tus monitores y envía los resultados a través del ingress.

```mermaid title="El despliegue con Docker Compose"
flowchart TB
    Users["Usuarios<br/>y agentes"]
    Proxy["Tu proxy<br/>inverso,<br/>opcional"]
    Targets["Sitios que<br/>monitorizas"]
    subgraph Server["Tu servidor"]
        Ingress["ingress"]
        App["app"]
        Probe["probe-1"]
        Runner["global-runner"]
        subgraph Data["Almacenes de datos"]
            direction LR
            PG[("postgres")]
            CH[("clickhouse")]
            VK[("valkey")]
        end
    end
    Users -->|HTTPS| Proxy
    Proxy -->|HTTP| Ingress
    Users -.->|"sin proxy"| Ingress
    Ingress --> App
    App --> PG
    App --> CH
    App --> VK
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
| `global-runner` | `oneuptime/runner` | El Runner global incluido, que ejecuta los pasos JavaScript de los runbooks y las correcciones de código de OneUptime AI de todos los proyectos. |
| `postgres` | `postgres:17` | Configuración y estado: monitores, incidentes, usuarios. Se guarda en el volumen `postgres`. |
| `clickhouse` | `clickhouse/clickhouse-server:26.7.38.18` | Telemetría: logs, métricas, trazas y excepciones. Se guarda en el volumen `clickhouse`. |
| `valkey` | `valkey/valkey:9.1-alpine` | Caché y colas. No guarda nada en disco, salvo que definas `VALKEY_APPEND_ONLY=yes`, que conserva los trabajos en cola y la telemetría ya aceptada en el volumen `valkey` tras un reinicio. |

A new install runs `postgres:17`: `npm start` sets `POSTGRES_VERSION=17` in `config.env` before PostgreSQL first starts. An install whose `config.env` has no `POSTGRES_VERSION` runs `postgres:15` until `npm run upgrade-postgres` moves it to PostgreSQL 17 and the `postgres-17` volume, as [Move PostgreSQL to a newer major version](#move-postgresql-to-a-newer-major-version) describes. The standalone quickstart runs `postgres:15`.

> [!NOTE]
> El servicio `valkey` ejecuta [Valkey](https://valkey.io), el fork con licencia BSD de Redis 7.2, configurado mediante los ajustes `VALKEY_*` de `config.env`. Sirve cualquier servidor que hable el protocolo de Redis: apunta `VALKEY_HOST` a un Redis gestionado si lo prefieres. Estos ajustes se llamaban `REDIS_*` hasta la 13.0.0; los nombres antiguos se siguen leyendo, el contenedor sigue respondiendo al nombre de host `redis` y `npm run update` no los reescribe, así que un `config.env` antiguo no necesita cambios.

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
- **Ports 80, 443 and 4317** free on the server. The table below lists every port OneUptime uses on the host.

| Puerto del host | Lo usa | Ajuste | Para qué sirve |
| --- | --- | --- | --- |
| 80 | `ingress` | `ONEUPTIME_HTTP_PORT` | El panel, la API, la ingesta de telemetría y la validación de Let's Encrypt. |
| 443 | `ingress` | `STATUS_PAGE_HTTPS_PORT` | HTTPS para tu instancia cuando OneUptime gestiona el certificado, y para las páginas de estado y paneles en dominios personalizados. |
| 4317 | `ingress` | `ONEUPTIME_OTLP_GRPC_PORT` | OTLP over gRPC without TLS, from OpenTelemetry exporters and from your own proxy. Leave the setting empty to close it. See [Send OTLP over gRPC](#send-otlp-over-grpc). |
| 5400 | `postgres` | `DATABASE_PUBLISHED_PORT` | Permite que `npm run backup` y `restore.sh` lleguen a PostgreSQL desde el propio servidor. Solo se publica en `127.0.0.1`. |
| 3874 | `probe-1` | `GLOBAL_PROBE_1_PORT` | El servidor propio de la sonda. Nada fuera del servidor lo necesita. |
| 5140, UDP and TCP | `probe-1` | `GLOBAL_PROBE_1_SYSLOG_RECEIVER_PORT` | Syslog from your network devices. See [Network Events](/docs/monitor/network-events). |
| 2055, 4739 and 6343, UDP | `probe-1` | `GLOBAL_PROBE_1_NETFLOW_RECEIVER_PORT`, `GLOBAL_PROBE_1_IPFIX_RECEIVER_PORT`, `GLOBAL_PROBE_1_SFLOW_RECEIVER_PORT` | NetFlow, IPFIX and sFlow from your network devices. See [Network Traffic](/docs/monitor/network-traffic). |
| 162, UDP | `probe-1` | `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_PORT` | SNMP traps. The probe has no privilege for a port below 1024, so on most servers it cannot open this one: set a port above 1024, such as `1162`, and send your devices' traps there. See [Network Device Monitor](/docs/monitor/network-device-monitor). |

`probe-1` uses the host's network, so it listens for syslog, flow records and SNMP traps on every address of the server. Let only your network devices reach those ports through your firewall. To close a receiver, set its setting to `false` in `config.env` and run `npm start`: `GLOBAL_PROBE_1_SYSLOG_RECEIVER_ENABLED`, `GLOBAL_PROBE_1_NETFLOW_RECEIVER_ENABLED` (all three flow ports) or `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_ENABLED`. A flow port set to `0` closes that port alone. The low-RAM overlay, `docker-compose.low-ram.yml`, keeps the syslog receiver and the flow collector off.

These ports do not have to be free. When another program holds one, that receiver stays off and the rest of OneUptime runs. The probe's log says which port it could not open, and `npm run doctor` names the setting that moves it.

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
- Los overlays low-RAM y scale, el ClamAV incluido y el archivo append-only de Valkey (`VALKEY_APPEND_ONLY`).
- OTLP over gRPC on port 4317, which the full install opens: the quickstart opens it only while `.env` sets `ONEUPTIME_OTLP_GRPC_PORT`, as the file's header shows.
- A certificate authority of your own (`TRUSTED_CA_CERTIFICATES_FILE`): the quickstart mounts no such file.

Si ya tienes Docker con el complemento Compose v2 y quieres iniciar OneUptime sin clonar el repositorio ni instalar Node.js en el host, descarga el archivo independiente `compose.quickstart.yml`, con el perfil seccomp de la sonda a su lado, e inícialo en esa carpeta:

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml up -d
```

En el primer arranque, `init-secrets` genera secretos aleatorios de 256 bits en volúmenes persistentes de Docker para que los reinicios los reutilicen automáticamente, y la configuración de ClickHouse viene integrada directamente en el archivo Compose. La sonda ejecuta los navegadores de tus monitores sintéticos aislados como en la instalación completa, con el perfil seccomp de `compose.quickstart.seccomp.json`: mantenlo en la misma carpeta, o el arranque se detiene antes de cambiar nada.

Para configurar un `HOST` personalizado, HTTPS, puertos, el correo electrónico o tus propios secretos, coloca un archivo `.env` estándar junto a `compose.quickstart.yml` y vuelve a ejecutar `docker compose -f compose.quickstart.yml up -d`. Cada ajuste que [`config.example.env`](https://github.com/OneUptime/oneuptime/blob/release/config.example.env) tiene para la aplicación, el ingress, la sonda y el runner funciona ahí, con el mismo valor predeterminado que en la instalación completa. Pon entre comillas simples un valor que contenga un `$` o un `#`, como `GLOBAL_EMAIL_SMTP_PASSWORD='p@ss$word #1'`: sin ellas, Compose lee el `$` como el inicio de una variable y el `#` como el inicio de un comentario.

Después, crea la cuenta de administrador con el enlace de registro que la aplicación escribe en su registro en cuanto está en marcha: solo ese enlace, que contiene el token de configuración del servidor, puede crear la primera cuenta. Esto lo encuentra:

```bash
docker compose -f compose.quickstart.yml logs app | grep "Create the admin account at"
```

Cuando algo no funciona, ejecuta el doctor del inicio rápido junto a `compose.quickstart.yml`. Se ejecuta con la propia imagen de OneUptime, en la red del inicio rápido, así que no necesita ni el repositorio ni Node.js:

```bash
docker compose -f compose.quickstart.yml run --rm doctor
```

It checks that PostgreSQL, Valkey and ClickHouse answer and that the app is ready, asks OneUptime what it sees of itself, as `npm run doctor` does, and lists what is wrong, worst first, each with its fix, then what is worth knowing but no fault, marked •, such as which products are switched off. It exits with `1` when something marked ✗ needs fixing, and takes `--json` and `--quiet` as `npm run doctor` does. It does not see the containers themselves, and says to run `docker compose -f compose.quickstart.yml ps` for them, unless you hand it the Docker socket, read-only, for that run:

```bash
docker compose -f compose.quickstart.yml run --rm -u root -v /var/run/docker.sock:/var/run/docker.sock:ro doctor
```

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

`config.env` guardará todas las contraseñas y claves de tu instalación. `npm start` hace que solo tú puedas leerlo y escribirlo (modo `600`) antes de escribirlas, y avisa de un `config.env` que otros usuarios del servidor pueden leer. Consulta [Guarda los secretos en tu almacén de secretos](/docs/self-hosted/hardening#keep-secrets-in-your-secret-store).

`config.example.env` lista los ajustes que más instalaciones cambian. Cualquier otro ajuste que lee el servidor de OneUptime también funciona en `config.env`, como `IDENTITY_LOGIN_RATE_LIMIT_PER_IP_PER_WINDOW=50` para el límite de intentos de inicio de sesión: `npm start` se lo pasa a OneUptime, y un ajuste que no defines conserva su valor predeterminado.

The [Settings Reference](/docs/self-hosted/settings-reference) lists every setting, with its default and the Helm chart's value that sets it.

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

OneUptime serves plain HTTP until you choose one of three ways to add HTTPS:

| | Let OneUptime get a certificate | Use your own certificate | Use your own reverse proxy |
| --- | --- | --- | --- |
| **TLS ends at** | OneUptime's `ingress`, with a free Let's Encrypt certificate it renews itself | OneUptime's `ingress`, with a certificate you give it: from your own certificate authority, a wildcard, or one you bought | Your proxy: Caddy, Nginx or a load balancer |
| **You need** | A public domain name pointing at the server, and ports 80 and 443 reachable from the internet | A certificate for your domain and its private key | A proxy, and a certificate for your domain |
| **Settings** | `PROVISION_SSL=true`, `HTTP_PROTOCOL=https` | `SSL_CERTIFICATE_FILE`, `SSL_CERTIFICATE_KEY_FILE`, `HTTP_PROTOCOL=https` | `PROVISION_SSL=false`, `HTTP_PROTOCOL=https`, `TRUSTED_PROXY_HOPS=2` |
| **Status pages on custom domains** | Work with no extra setup | Free certificates with `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt`, or one you upload for each domain | Your proxy has to serve those domains too: see [Custom domains behind your own proxy](#custom-domains-behind-your-own-proxy) |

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

`HOST` tiene que ser un nombre de dominio: OneUptime no puede obtener un certificado para una dirección IP ni para `localhost`. `npm start` genera automáticamente `LETS_ENCRYPT_ACCOUNT_KEY` si se deja vacío, y `LETS_ENCRYPT_NOTIFICATION_EMAIL` recibe los avisos de renovación de Let's Encrypt.

#### Reinicia con los nuevos ajustes

```bash
npm start
```

#### Abre tu instancia por HTTPS

Abre `https://oneuptime.example.com`. OneUptime pide el certificado al arrancar y después lo revisa cada hora, y lo renueva cuando quedan menos de 30 días. Hasta que llega el primer certificado, normalmente en pocos minutos, el ingress sirve uno autofirmado temporal y tu navegador te avisa.
:::

### Order certificates from another ACME server, or over DNS

OneUptime orders `HOST`'s certificate and the custom domains' from Let's Encrypt, which checks each name by connecting to it on port 80 from the internet. Settings in `config.env` change that:

- **Another ACME server.** `ACME_DIRECTORY_URL` orders them from a certificate authority of your own that speaks ACME, such as step-ca, HashiCorp Vault or Active Directory Certificate Services, which a server without internet access can reach; or from a public one that asks for an external account binding, such as ZeroSSL or Sectigo.
- **`HOST`'s name over DNS (DNS-01).** `ACME_DNS_PROVIDER` proves `HOST`'s name with the TXT record `_acme-challenge.<HOST>`, which OneUptime adds through your DNS provider's API before the check and removes after it, so port 80 can stay closed to the internet. It works with Cloudflare and Amazon Route 53. Custom domains are their owners' names, in zones OneUptime cannot write to: they are still checked on port 80.

Set them besides the settings of [Let OneUptime get a certificate](#dejar-que-oneuptime-obtenga-un-certificado), and restart with `npm start`. A `config.env` from before these settings does not have their lines: `npm run update` adds them.

#### Your own ACME server

With step-ca, for example, on a network the internet does not reach:

```ini title="config.env"
HOST=oneuptime.example.internal
PROVISION_SSL=true
HTTP_PROTOCOL=https
ACME_DIRECTORY_URL=https://ca.example.internal/acme/acme/directory
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

OneUptime connects to the ACME server over HTTPS, so it has to trust the server's certificate: put your certificate authority's root in the file `TRUSTED_CA_CERTIFICATES_FILE` names (see [Trust your own certificate authority](#trust-your-own-certificate-authority)). Without it, the order fails and says so. The ACME server then checks `HOST`'s name on port 80 of the server, or over DNS with `ACME_DNS_PROVIDER`. Browsers trust the certificate when the devices they run on trust your certificate authority, and `npm run doctor` checks it against that file too.

For an ACME server that asks for an external account binding, set the key ID and the HMAC key it shows you, here ZeroSSL's:

```ini title="config.env"
ACME_DIRECTORY_URL=https://acme.zerossl.com/v2/DV90
ACME_EAB_KID=your-eab-key-id
ACME_EAB_HMAC_KEY=your-eab-hmac-key
```

OneUptime spaces its orders to stay within Let's Encrypt's rate limits only when it orders from Let's Encrypt. A certificate that lives less than 90 days, as step-ca's do (24 hours unless you change it), is renewed, and warned about by **OneUptime Health** and `npm run doctor`, in the same share of its life as a 90-day one: `HOST`'s is renewed in its last third, 8 hours before a 24-hour certificate expires.

#### Prove HOST's name over DNS

With Cloudflare, create an API token in **My Profile > API Tokens** with the **Zone > Zone > Read** and **Zone > DNS > Edit** permissions for the zone that holds `HOST`:

```ini title="config.env"
ACME_DNS_PROVIDER=cloudflare
ACME_DNS_CLOUDFLARE_API_TOKEN=your-api-token
```

With Amazon Route 53, give the access key of an IAM user:

```ini title="config.env"
ACME_DNS_PROVIDER=route53
ACME_DNS_ROUTE53_ACCESS_KEY_ID=your-access-key-id
ACME_DNS_ROUTE53_SECRET_ACCESS_KEY=your-secret-access-key
# Optional: found by HOST's name when empty.
ACME_DNS_ROUTE53_HOSTED_ZONE_ID=Z0123456789ABCDEFGHIJ
```

On an EC2 instance, leave the access key empty to use the role of the instance's profile instead, and set the instance's metadata hop limit to 2, so that containers reach it. The IAM user or role needs these permissions:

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

OneUptime waits until Route 53 serves the record on all of its name servers before the ACME server checks it. When an order fails, **OneUptime Health** in the Admin Dashboard says why, as the DNS provider answered: a token or key it does not take, a missing permission, or no zone that holds `HOST`. A record OneUptime cannot remove after an order does no harm: the log names it, and you can remove it by hand.

### Use your own certificate

OneUptime's ingress serves `HOST` over HTTPS with a certificate you already have: one your own certificate authority issued, a wildcard certificate, or one you bought. No proxy goes in front, and nothing is ordered from Let's Encrypt.

:::steps
#### Put the certificate in the certs folder

Copy the certificate, followed by its chain, and its private key into the `certs` folder of the OneUptime folder, and keep the key to its owner:

```bash
cp /path/to/fullchain.pem certs/oneuptime.crt
cp /path/to/privkey.pem certs/oneuptime.key
chmod 600 certs/oneuptime.key
```

Both files are in PEM form. The certificate file starts with `-----BEGIN CERTIFICATE-----`: your domain's certificate first, then the certificates of the authorities that issued it, as `fullchain.pem` holds them. The key file starts with `-----BEGIN PRIVATE KEY-----`, or a line like it, and has no passphrase, which the ingress cannot type: `openssl pkey -in key.pem -out key-without-passphrase.pem` writes it without one. A `.pfx` or `.p12` file gives both with `openssl pkcs12 -in cert.pfx -nokeys -out oneuptime.crt` and `openssl pkcs12 -in cert.pfx -nocerts -nodes -out oneuptime.key`. Git leaves your files in the `certs` folder alone.

#### Name the files in config.env

```ini title="config.env"
HOST=oneuptime.example.com
HTTP_PROTOCOL=https
PROVISION_SSL=false
SSL_CERTIFICATE_FILE=./certs/oneuptime.crt
SSL_CERTIFICATE_KEY_FILE=./certs/oneuptime.key
```

The certificate has to cover `HOST`: its name, or a wildcard such as `*.example.com`. Both paths start with `./certs/`: Docker Compose mounts that folder, read-only, in the ingress, and no other folder of this server. A `config.env` from before these settings does not have the lines: `npm run update` adds them.

#### Restart with the new settings

```bash
npm start
```

`npm start` checks the files first, as the ingress does. It stops when a file is missing, when the key is not the certificate's, when the certificate does not cover `HOST`, has expired or comes after its chain, and when `PROVISION_SSL=true` would order another certificate for `HOST` besides. It says what to change, and which certificate `HOST` is served with when nothing is wrong. `npm run doctor` says the same.

#### Open your instance over HTTPS

Open `https://oneuptime.example.com`. Your browser shows your certificate.
:::

To renew the certificate, copy the new files over the old ones, under the same names. The ingress reads them again every minute and serves the new certificate within a minute or two, with no restart. It serves only a pair that passes its checks: a renewed certificate with the old key, for example, is not served. The ingress then keeps the certificate it has and says why in its log, `docker compose logs ingress`.

**OneUptime Health** in the Admin Dashboard warns 14 days before the certificate `HOST` is served with expires, and emails the server admins. It also says when the ingress serves its temporary certificate instead, which happens when it has never been able to serve yours, and where to look.

The [standalone quickstart](#inicio-rápido-independiente-sin-clonar-sin-nodejs) mounts no `certs` folder: to use your own certificate, run OneUptime with the installer.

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

The last line keeps OTLP over gRPC on the loopback address too. [Through your own proxy](#through-your-own-proxy) passes it on from your proxy.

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

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Caddy and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Nginx
```nginx title="/etc/nginx/conf.d/oneuptime.conf"
map $http_upgrade $oneuptime_connection_upgrade {
    default upgrade;
    ""      close;
}

server {
    listen 80;
    server_name oneuptime.example.com;
    return 301 https://$host$request_uri;
}

server {
    listen 443 ssl;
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

    # MCP clients keep a stream open.
    location /mcp {
        proxy_pass http://127.0.0.1:8080;
        proxy_buffering off;
        proxy_read_timeout 120s;
        proxy_send_timeout 120s;
    }
}
```
Las rutas de los certificados son donde Certbot guarda un certificado de Let's Encrypt; usa las rutas de tu propio certificado si viene de otro sitio. Comprueba el archivo y recarga Nginx con `sudo nginx -t && sudo systemctl reload nginx`.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Nginx and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Traefik
Run Traefik on this server as a service, or in a container with `network_mode: host`, so it reaches `127.0.0.1:8080`. Its static configuration names the entry points, a certificate resolver and a longer read timeout, and a file of dynamic configuration sends `HOST` to OneUptime:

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
Traefik gets and renews the certificate itself, passes on the host name, sets `X-Forwarded-Proto` and `X-Forwarded-For` in place of any a visitor sends, and passes WebSocket connections and MCP streams through. From Traefik 3 on, it ends a request it has not read within 60 seconds, such as a long upload: `readTimeout` gives it the 300 seconds of OneUptime's own ingress. It limits no request body, and OneUptime's ingress refuses one over 50 MB. Restart Traefik after you change its static configuration; it reads the dynamic file again by itself.

With Cloudflare's proxy in front of Traefik too, list Cloudflare's addresses under the entry point's `forwardedHeaders.trustedIPs`, so that Traefik keeps the visitor's address Cloudflare sends, and set `TRUSTED_PROXY_HOPS=3`: Cloudflare, Traefik and the ingress.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Traefik and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab HAProxy
HAProxy reads the certificate, followed by its chain, and its key from one file: `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`. Keep the `global` section of `/etc/haproxy/haproxy.cfg`, and put these sections after it, in place of the rest:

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
    bind :80
    http-request redirect scheme https code 301

frontend oneuptime_https
    bind :443 ssl crt /etc/haproxy/certs/oneuptime.example.com.pem
    http-request set-header X-Forwarded-Proto https
    default_backend oneuptime

backend oneuptime
    server ingress 127.0.0.1:8080
```
HAProxy passes on the host name as the browser sent it, `option forwardfor` adds the visitor's address to `X-Forwarded-For`, and `timeout tunnel` keeps WebSocket connections open while they are quiet. It limits no request body, and OneUptime's ingress refuses one over 50 MB. Check the file and reload HAProxy with `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy`.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts HAProxy and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Apache
On Debian and Ubuntu, turn on the modules the site needs:

```bash
sudo a2enmod ssl proxy proxy_http proxy_wstunnel headers rewrite
```

```apache title="/etc/apache2/sites-available/oneuptime.conf"
<VirtualHost *:80>
    ServerName oneuptime.example.com
    Redirect permanent / https://oneuptime.example.com/
</VirtualHost>

<VirtualHost *:443>
    ServerName oneuptime.example.com

    SSLEngine on
    SSLCertificateFile    /etc/letsencrypt/live/oneuptime.example.com/fullchain.pem
    SSLCertificateKeyFile /etc/letsencrypt/live/oneuptime.example.com/privkey.pem

    # The host name the browser sent, the scheme, and the limits OneUptime's own ingress uses.
    ProxyPreserveHost On
    RequestHeader set X-Forwarded-Proto "https"
    ProxyTimeout 300
    LimitRequestBody 52428800

    # WebSocket connections.
    RewriteEngine On
    RewriteCond %{HTTP:Upgrade} =websocket [NC]
    RewriteRule ^/(.*)$ ws://127.0.0.1:8080/$1 [P,L]

    # MCP clients keep a stream open.
    ProxyPass        /mcp http://127.0.0.1:8080/mcp flushpackets=on
    ProxyPassReverse /mcp http://127.0.0.1:8080/mcp

    ProxyPass        / http://127.0.0.1:8080/
    ProxyPassReverse / http://127.0.0.1:8080/
</VirtualHost>
```
Apache adds the visitor's address to `X-Forwarded-For` itself. The certificate paths are where Certbot puts a Let's Encrypt certificate; use your own certificate's paths if it comes from elsewhere. Turn the site on and reload Apache with `sudo a2ensite oneuptime && sudo apachectl configtest && sudo systemctl reload apache2`.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Apache and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Cloudflare Tunnel
Cloudflare ends TLS at its edge, and `cloudflared` on this server brings each request to the ingress, so no port of this server has to be open to the internet. Create the tunnel with `cloudflared tunnel create oneuptime`, which writes its credentials file, and point `HOST` at it with `cloudflared tunnel route dns oneuptime oneuptime.example.com`. Then move the credentials file to `/etc/cloudflared`, and send `HOST` to the ingress:

```yaml title="/etc/cloudflared/config.yml"
tunnel: <tunnel ID>
credentials-file: /etc/cloudflared/<tunnel ID>.json

ingress:
  - hostname: oneuptime.example.com
    service: http://localhost:8080
  - service: http_status:404
```
Run `cloudflared` on this server as a service, or in a container with `network_mode: host`, so it reaches `localhost:8080`, and restart it after you change the file. In a tunnel you manage from Cloudflare's dashboard instead, route `HOST` to the service `http://localhost:8080` there.

Cloudflare passes on the host name, sends `X-Forwarded-Proto`, adds the visitor's address to `X-Forwarded-For`, and passes WebSocket connections through. It ends a request with error 524 when OneUptime takes more than 100 seconds to answer it, where OneUptime's own ingress waits 300 seconds. It takes request bodies of up to 100 MB on its Free and Pro plans, more than the 50 MB OneUptime's ingress takes.

Cloudflare passes on only the names it serves: status pages, dashboards and forms on their own domains reach the tunnel only as zones of your Cloudflare account, each routed to the tunnel with a rule of its own above the last one, or as custom hostnames of Cloudflare for SaaS.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Cloudflare and the ingress, as `cloudflared` adds no address to `X-Forwarded-For`. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab AWS ALB
An Application Load Balancer ends TLS with a certificate from AWS Certificate Manager, and forwards each request to port 80 of this server. As with any proxy on another machine, skip the first step above: the ingress stays on ports 80 and 443, and only the load balancer's security group may reach them. Set up the load balancer with:

- A target group with the protocol `HTTP` and the port `80`, this server as its target, and health checks on the path `/status/live`, which OneUptime answers whatever the host name.
- A listener for `HTTPS` on port 443, with your certificate, that forwards to the target group, and one for `HTTP` on port 80 that redirects to HTTPS.
- An idle timeout of 300 seconds in the load balancer's attributes, in place of 60, as long as OneUptime's own ingress waits for its slowest answers.

The load balancer passes on the host name, sends `X-Forwarded-Proto`, adds the visitor's address to `X-Forwarded-For`, and passes WebSocket connections through. It limits no request body, and OneUptime's ingress refuses one over 50 MB.

`config.env` keeps the settings of the step that tells OneUptime it is behind a proxy: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts the load balancer and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
:::

Each of them sends `X-Forwarded-Proto`, which tells OneUptime that a visitor came over HTTPS. Any other proxy has to send it too, or the sign-in cookies of status pages and dashboards on your custom domains are not kept on HTTPS.

#### Abre tu instancia a través del proxy

Abre `https://oneuptime.example.com`. Deberías ver la página de inicio de sesión de OneUptime, servida con el certificado de tu proxy.
:::

> [!NOTE]
> OTLP over HTTP (`/otlp`) reaches OneUptime through your proxy as it is. For OTLP over gRPC, have your proxy pass it on to port 4317: see [Through your own proxy](#through-your-own-proxy).

### Custom domains behind your own proxy

Status pages, dashboards and forms on their own domains reach OneUptime through your proxy as well, so the proxy has to serve each of those domains over HTTPS. Two setups do that with no change to the proxy when someone adds a domain, and only for a domain whose CNAME record OneUptime has verified:

| | Caddy orders the certificates | HAProxy passes the domains on to OneUptime |
| --- | --- | --- |
| **Who orders a domain's certificate** | Caddy, the first time someone opens the domain | OneUptime, from Let's Encrypt, once the domain is verified |
| **HOST's certificate** | Caddy's | Your proxy's |
| **Settings** | Those of the steps above | `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt`, `INGRESS_PROXY_PROTOCOL=true`, `TRUSTED_PROXY_HOPS=1` |

Nginx does neither: it orders no certificates, and while it ends TLS for `HOST` it cannot also pass other names on whole and still name each visitor to OneUptime. Behind Nginx, upload a certificate for each domain under its **Más campos**, or put Caddy or HAProxy in front of OneUptime instead.

#### Let Caddy order the certificates

Before Caddy orders a certificate for a name it has none for, it asks OneUptime. `GET /status-page-api/custom-domain-allowed?domain=<name>` answers `200` for the domain of a status page, a dashboard or a form whose CNAME record OneUptime has verified, and `404` for any other name, so nobody can make Caddy order certificates for names of their own. Replace the Caddyfile of the steps above with:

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

Reload Caddy, for example with `sudo systemctl reload caddy`. `config.env` keeps the settings of the steps above, `TRUSTED_PROXY_HOPS=2` included: Caddy replaces any `X-Forwarded-For` a visitor sends with the address it sees.

The first visit to a newly verified domain waits a few seconds while Caddy orders its certificate. A domain verified in the last minute may answer `404` until the minute is over, as OneUptime keeps each answer a minute. Caddy passes each name on as the browser sent it, so OneUptime serves that domain's status page, dashboard or form.

#### Pass the domains on to OneUptime with HAProxy

Here HAProxy ends TLS for `HOST` with its own certificate, and passes every other name on whole to OneUptime's ingress, which orders each domain's certificate from Let's Encrypt and serves it, as it does with no proxy in front. A connection passed on whole has no `X-Forwarded-For` for the proxy to add the visitor to, so HAProxy names each visitor with the PROXY protocol instead, on every connection it opens to the ingress, `HOST`'s included. The ingress then adds the only `X-Forwarded-For` entry OneUptime counts, so `TRUSTED_PROXY_HOPS` goes back to `1`.

The ingress sees HAProxy's connections come from the gateway of OneUptime's Docker network. Print its address:

```bash
docker network ls --quiet --filter name=_oneuptime | xargs docker network inspect --format '{{range .IPAM.Config}}{{.Gateway}} {{end}}'
```

Put it in `config.env`, in place of `172.18.0.1`, next to the settings of the steps above:

```ini title="config.env"
TRUSTED_PROXY_HOPS=1
CUSTOM_DOMAIN_CERTIFICATES=letsencrypt
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=172.18.0.1
```

HAProxy reads `HOST`'s certificate, followed by its chain, and its key from one file: `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`.

```text title="/etc/haproxy/haproxy.cfg"
defaults
    timeout connect 5s
    timeout client  300s
    timeout server  300s
    timeout tunnel  1h

# Port 80: HOST goes to HTTPS. Every other name goes on to OneUptime,
# which answers Let's Encrypt's checks of the custom domains there.
frontend oneuptime_http
    bind :80
    mode http
    http-request redirect scheme https code 301 if { hdr(host) -i oneuptime.example.com }
    default_backend oneuptime_ingress_http

# Port 443: TLS for HOST ends at HAProxy. Every other name passes on whole.
frontend oneuptime_https
    bind :443
    mode tcp
    tcp-request inspect-delay 5s
    tcp-request content accept if { req.ssl_hello_type 1 }
    use_backend oneuptime_host_tls if { req.ssl_sni -i oneuptime.example.com }
    default_backend oneuptime_ingress_tls

backend oneuptime_host_tls
    mode tcp
    server host 127.0.0.1:4443 send-proxy-v2

frontend oneuptime_host
    bind 127.0.0.1:4443 ssl crt /etc/haproxy/certs/oneuptime.example.com.pem accept-proxy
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

Check the file and reload HAProxy with `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy`, then run `npm start`. The ingress now takes only connections that open with the PROXY protocol on ports 8080 and 8443, and `npm start`, `npm run doctor` and the bundled probe reach it on `127.0.0.1:7848` instead (see [Behind a load balancer that sends the PROXY protocol](#behind-a-load-balancer-that-sends-the-proxy-protocol)).

`npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.` A custom domain is served with its own Let's Encrypt certificate within 15 minutes of being verified: its Status column says when.

## Send OTLP over gRPC

The ingress takes OTLP over gRPC without TLS on port 4317 of the server, the OpenTelemetry default, where `ONEUPTIME_OTLP_GRPC_PORT` in `config.env` publishes it. Point an exporter at `oneuptime.example.com:4317` with TLS off, and send your ingestion key in the `x-oneuptime-token` header. In an OpenTelemetry Collector:

```yaml title="otel-collector-config.yaml"
exporters:
  otlp:
    endpoint: oneuptime.example.com:4317
    tls:
      insecure: true
    headers:
      x-oneuptime-token: YOUR_ONEUPTIME_INGESTION_KEY
```

Without TLS, anyone on the network between the exporter and OneUptime can read the ingestion key and the telemetry, so use port 4317 on a network you trust. Over the internet, send gRPC over TLS: to port 443 when OneUptime serves its address over HTTPS itself, with a Let's Encrypt certificate (`PROVISION_SSL=true`) or [your own](#use-your-own-certificate) (`SSL_CERTIFICATE_FILE`), or through your own proxy.

### Through your own proxy

Your proxy ends TLS and passes gRPC on to port 4317 as HTTP/2 without TLS. With the proxy on this server, publish the port on the loopback address only, as [Use your own reverse proxy](#usar-tu-propio-proxy-inverso) does:

```ini title="config.env"
ONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:4317
```

Then have the proxy send the OTLP gRPC services there, next to what it sends to OneUptime already:

:::tabs
@tab Caddy
```text title="Caddyfile"
oneuptime.example.com {
	@otlpGrpc path /opentelemetry.proto.collector.*
	reverse_proxy @otlpGrpc h2c://localhost:4317
	reverse_proxy localhost:8080
}
```
@tab Nginx
```nginx title="/etc/nginx/conf.d/oneuptime.conf"
server {
    listen 443 ssl;
    http2 on;
    server_name oneuptime.example.com;

    location /opentelemetry.proto.collector. {
        grpc_pass grpc://127.0.0.1:4317;
        # The limit OneUptime's own ingress uses for gRPC.
        client_max_body_size 4M;
    }

    location / {
        proxy_pass http://127.0.0.1:8080;
    }
}
```
Add the `location` and `http2 on;` to the server you already have, and keep its certificate and `proxy_set_header` lines. Nginx before 1.25.1 takes `listen 443 ssl http2;` instead of `http2 on;`.
@tab Traefik
```yaml title="traefik-dynamic.yaml"
http:
  routers:
    oneuptime-otlp-grpc:
      rule: Host(`oneuptime.example.com`) && PathPrefix(`/opentelemetry.proto.collector.`)
      service: oneuptime-otlp-grpc
      tls: {}
  services:
    oneuptime-otlp-grpc:
      loadBalancer:
        servers:
          - url: h2c://127.0.0.1:4317
```
:::

Exporters then send to `oneuptime.example.com:443` over TLS, without `insecure: true`. With the proxy on another machine, point it at port 4317 of this server rather than `127.0.0.1:4317`, and let only the proxy reach that port.

### Close the port

Leave the setting empty in `config.env`, and run `npm start`:

```ini title="config.env"
ONEUPTIME_OTLP_GRPC_PORT=
```

OTLP over HTTP keeps working on `ONEUPTIME_HTTP_PORT`. A `config.env` from before this setting has no line for it, so the port stays closed until `npm run update` adds the line. `NGINX_HTTP2=off` turns gRPC off on this port too.

`npm run doctor` sends the port a call with no key, as an exporter would, and says whether OneUptime answers it.

## Direcciones de los visitantes

OneUptime counts each visitor by the address they connect from: the sign-in limits, the other limits per address, and the IP allowlists of status pages and dashboards all read it. Three setups need a setting for that address to be the visitor's own:

| Configuración | Ajuste |
| --- | --- |
| Las personas llegan a OneUptime por IPv6, por ejemplo a través de un registro `AAAA` | IPv6 en la red de OneUptime, en `docker-compose.override.yml` |
| Tu propio proxy inverso está delante de OneUptime | `TRUSTED_PROXY_HOPS=2`, con el ingress publicado en `127.0.0.1` (consulta [Usar tu propio proxy inverso](#usar-tu-propio-proxy-inverso)) |
| A load balancer that ends each connection itself is in front: DigitalOcean's, Hetzner's, a Linode NodeBalancer, an AWS Classic Load Balancer, HAProxy | `INGRESS_PROXY_PROTOCOL=true`, with the load balancer's addresses (see [Behind a load balancer that sends the PROXY protocol](#behind-a-load-balancer-that-sends-the-proxy-protocol)) |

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

### Behind a load balancer that sends the PROXY protocol

A load balancer that ends each connection itself passes every visitor on to OneUptime from its own address, so OneUptime counts all of them as one visitor. Most such load balancers can send the PROXY protocol, which names the visitor at the start of each connection: in DigitalOcean's and Hetzner's load balancer settings it is a switch called **Proxy Protocol**, and on a Linode NodeBalancer the **Proxy Protocol** of each port's configuration.

Turn it on at the load balancer and in `config.env` at the same time. With it on, the ingress takes only connections that open with the PROXY protocol where `ONEUPTIME_HTTP_PORT`, `STATUS_PAGE_HTTPS_PORT` and `ONEUPTIME_OTLP_GRPC_PORT` publish it, and drops any other:

```ini title="config.env"
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=10.0.0.0/8
```

`INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES` are the addresses the load balancer connects to this server from, separated by commas: the range of its private network, or its own addresses. OneUptime takes the visitor's address from the PROXY protocol only on connections from them, and a connection from anywhere else keeps its own. Then run `npm start`, which stops if the switch is on without an address.

Let nothing but the load balancer reach those ports, with your cloud provider's firewall: whoever reaches them from an address you trust can name any address as theirs.

This server's own requests, from the bundled probes, the check that ends `npm start` and `npm run doctor`, go to `127.0.0.1:7848`, where the ingress takes them without the PROXY protocol while it is on; `npm start` points the probes there, and says so. Keep `TRUSTED_PROXY_HOPS` as it is: a load balancer that sends the PROXY protocol adds no `X-Forwarded-For`.

The [standalone quickstart](#inicio-rápido-independiente-sin-clonar-sin-nodejs) takes both settings in its `.env`. Its probe reaches the ingress by its name on the quickstart's own network, so point it at the port that takes requests without the PROXY protocol there too, with `GLOBAL_PROBE_1_ONEUPTIME_URL=http://ingress:7848` in the same `.env`: otherwise it shows Disconnected and runs no monitor.

To turn it off, empty `INGRESS_PROXY_PROTOCOL` in `config.env`, turn it off at the load balancer, and run `npm start`.

Cuando varias personas inician sesión desde una misma dirección de red privada, la página **Estado de OneUptime** del Admin Dashboard lo indica, con el ajuste que lo cambia.

## Behind an outbound proxy

When this server reaches the internet only through a proxy, three parts of OneUptime need it. Each takes it from a place of its own:

| What reaches the internet | Where its proxy is set |
| --- | --- |
| OneUptime's app and global Runner, and the worker, critical worker and telemetry writer of the scale overlay: email and SMS providers, Slack, Microsoft Teams, webhooks, LLM providers and Let's Encrypt | `HTTPS_PROXY`, `HTTP_PROXY` and `NO_PROXY` in `config.env` |
| The probe, for the sites it monitors | `GLOBAL_PROBE_1_HTTPS_PROXY_URL`, `GLOBAL_PROBE_1_HTTP_PROXY_URL` and `GLOBAL_PROBE_1_NO_PROXY` in `config.env` |
| Docker, as it pulls OneUptime's images | The Docker daemon's own proxy |

Before it pulls anything, `npm start` warns when a proxy is set but the Docker daemon has none, and when your shell has a proxy that `config.env` does not name.

:::steps
### Set the proxy in config.env

```bash title="config.env"
HTTPS_PROXY=http://proxy.corp.example:3128
HTTP_PROXY=http://proxy.corp.example:3128
NO_PROXY=.corp.example,10.0.0.0/8
```

A user name and password go in the URL, percent-encoded: `http://user:p%40ss@proxy.corp.example:3128` for the password `p@ss`. Name the proxy by an address the containers reach. Inside a container, `127.0.0.1` and `localhost` are the container itself, not this server.

OneUptime's own services are always reached directly. `NO_PROXY` names the other hosts to reach directly, separated by commas: a name, a suffix such as `.corp.example`, or a range such as `10.0.0.0/8`. A `config.env` from before these lines does not have them: `npm run update` adds them.

### Give the Docker daemon the proxy

On Linux, open a drop-in for Docker's service:

```bash
sudo systemctl edit docker
```

Add these lines and save:

```ini
[Service]
Environment="HTTPS_PROXY=http://proxy.corp.example:3128"
Environment="HTTP_PROXY=http://proxy.corp.example:3128"
Environment="NO_PROXY=localhost,127.0.0.1"
```

Restart Docker. OneUptime's containers stop while it restarts:

```bash
sudo systemctl restart docker
```

`docker info` now shows the proxy as `HTTP Proxy` and `HTTPS Proxy`. On Docker Desktop, set it in Docker Desktop's own settings instead, under Resources, then Proxies.

### Start OneUptime with the proxy

```bash
npm start
```

The containers are created again with the proxy. `docker compose restart` does not read `config.env` again.
:::

To see what the server uses, open the Support Bundle in the Admin Dashboard. Its `outboundProxy` names the proxy by host and port, never its user name or password, and lists the hosts reached directly whatever `NO_PROXY` says. See [Private Network Access](/docs/self-hosted/private-network-access#behind-an-outbound-proxy) for which connections use the proxy.

## Trust your own certificate authority

OneUptime trusts the public certificate authorities. A server whose certificate your own certificate authority signed is refused until OneUptime trusts that authority too: an SMTP relay, an SSO provider, a webhook, a site you monitor, or a proxy that inspects TLS. One setting makes every part of OneUptime trust it.

:::steps
### Put the certificates on the server

Copy the certificate of your certificate authority into the `certs` folder of the OneUptime folder, and let every user of the server read it:

```bash
cp /path/to/corp-root-ca.pem certs/ca-certificates.pem
chmod 644 certs/ca-certificates.pem
```

The file is in PEM form: it starts with `-----BEGIN CERTIFICATE-----`. To trust several authorities, put their certificates one after another in the file. A certificate in DER form converts with `openssl x509 -inform der -in ca.crt -out ca.pem`. Git leaves your files in the `certs` folder alone.

### Name the file in config.env

```bash title="config.env"
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

A path that does not start with `/` is read from the OneUptime folder. A `config.env` from before this setting does not have the line: `npm run update` adds it.

### Start OneUptime with your certificate authority

```bash
npm start
```

`npm start` checks the file first. It stops when the file is missing or holds no certificate, and says how many certificate authorities OneUptime trusts.
:::

Docker Compose mounts the file, read-only, in the app, the ingress, the probes and the global Runner, and in the worker, the critical worker and the telemetry writer of the scale overlay. Each of them trusts it besides the public certificate authorities: for email, single sign-on, webhooks, LLM providers, Let's Encrypt or [your own ACME server](#order-certificates-from-another-acme-server-or-over-dns), and every monitor. As they start, the probes also give it to the browsers of synthetic monitors. The [standalone quickstart](#inicio-rápido-independiente-sin-clonar-sin-nodejs) mounts no such file: to trust a certificate authority of your own, run OneUptime with the installer.

Each container reads the file as it starts. After you change what the file holds, restart OneUptime:

```bash
npm stop
npm start
```

`NODE_EXTRA_CA_CERTS` and `NODE_TLS_REJECT_UNAUTHORIZED` in `config.env` reach no container, so they change nothing: `npm run doctor` says so when it finds them. Do not turn certificate checks off to reach such a server. Anyone on the network could then read and change what OneUptime sends.

`TWILIO_CA_BUNDLE`, when set, names the only certificate authorities that OneUptime's requests to Twilio trust: not the public ones, and not yours. Leave it empty, and those requests trust both.

**OneUptime Health** in the Admin Dashboard warns 30 days before one of your certificate authorities expires, and says when one has expired or the file cannot be read. The Support Bundle lists them in `trustedCaCertificates`: the name, issuer, expiry date and fingerprint of each one, never the file itself.

## Lista de comprobación para producción

Docker Compose ejecuta una sola copia de cada servicio en un solo servidor, lo que encaja con equipos pequeños y homelabs. Antes de confiar en él, repasa esta lista.

| Área | Qué hacer |
| --- | --- |
| **Secretos** | Ningún valor de `config.env` sigue siendo un marcador `please-change-this-to-random-value`. Consulta [Genera secretos aleatorios](#genera-secretos-aleatorios), y [Cambia la contraseña de la base de datos](#cambia-la-contraseña-de-la-base-de-datos) para una instalación que arrancó con el marcador en `DATABASE_PASSWORD`. Solo tú puedes leer `config.env`: `npm run doctor` avisa cuando otros usuarios del servidor pueden hacerlo, y `npm run doctor -- --fix` lo corrige. Consulta [Guarda los secretos en tu almacén de secretos](/docs/self-hosted/hardening#keep-secrets-in-your-secret-store). |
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

La clave, o la cuenta SSH, necesita escribir, leer, listar y borrar archivos allí. `npm run doctor` hace cada una de estas cosas con un archivo de prueba y dice cuál falló, así que un error se ve antes de la copia de seguridad de la noche. Las claves y la frase de contraseña nunca se muestran ni se escriben en `Backups/backup.log`. Solo se copia la copia de seguridad de PostgreSQL: las copias de ClickHouse que se describen más abajo, no.

Cuando una copia falla, la copia de seguridad se queda en la carpeta `Backups`, la ejecución dice por qué y termina con un error, y Configuración del servidor muestra la copia de seguridad como fallida: dice que la última copia de seguridad no se copió fuera del servidor. Si no, Configuración del servidor dice si la última copia de seguridad se copió fuera del servidor o solo está en este servidor.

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

Para restaurar PostgreSQL, mantén PostgreSQL en marcha y define `DATABASE_RESTORE_*` en `config.env` (si dejas `DATABASE_RESTORE_PASSWORD` vacío, se reutiliza `DATABASE_PASSWORD`). Después ejecuta `npm run restore` (o `bash restore.sh`): restaura la copia de seguridad más reciente de la carpeta `Backups` y, antes de preguntar, muestra cuándo se hizo esa copia, su antigüedad, su tamaño y la versión que la hizo, y lista las cinco más recientes. Para restaurar otra, indica su nombre: `npm run restore -- db-2026-12-01T0215Z-v18.3.0.backup`, o define `DATABASE_RESTORE_FILENAME` con su nombre. Las copias que una versión anterior nombró `db-<day of the month>.backup` se restauran igual. Antes de preguntar, también comprueba que `ENCRYPTION_SECRET` es la clave con la que se cifró la copia, y se detiene cuando no lo es: define `ENCRYPTION_SECRET` con el valor que tenía en la instalación que hizo la copia y vuelve a ejecutarlo.

La restauración detiene OneUptime por sí misma y lo vuelve a iniciar al final, así que déjalo en marcha. Antes de cambiar nada, guarda la base de datos tal como está en `Backups/before-restore-<date>T<time>Z-v<version>.backup` (`npm run restore -- --no-safety-backup` omite este paso). Restaura la copia en una base de datos nueva, la actualiza a la versión de OneUptime instalada y solo entonces la pone en el lugar de la base de datos de OneUptime, que conserva como `oneuptimedb_old_<time>`. Si un paso falla, dice cuál, y la base de datos de OneUptime queda como estaba. Cuando estés conforme con los datos restaurados, elimina la base de datos antigua con el comando que la restauración imprime al final.

Una copia de seguridad se restaura en la versión de OneUptime que la hizo, o en una más nueva. Para volver a una versión anterior, define `APP_TAG` en `config.env` con ella y ejecuta primero `npm run update`; después restaura una copia que haya hecho esa versión. Con un PostgreSQL propio (`DATABASE_RESTORE_HOST`), su usuario necesita permiso para crear bases de datos (`ALTER USER <user> CREATEDB;`), y tiene que ser el propietario de la base de datos de OneUptime o un superusuario.

> [!CAUTION]
> `restore.sh` sustituye toda la base de datos por la copia de seguridad: todo lo que cambió desde que se hizo la copia desaparece de OneUptime. Pregunta antes de empezar; comprueba la copia y el nombre de la base de datos que muestra.

## Ejecuta solo lo que necesitas

Muchos servidores ejecutan OneUptime para una sola tarea, como vigilar sitios web y publicar una página de estado. Un administrador maestro puede desactivar los productos que nadie usa, para todos los proyectos del servidor a la vez, en **Ajustes > Productos** del Admin Dashboard.

- Los **preajustes** fijan todos los interruptores con un clic: **Monitorización y páginas de estado** conserva Monitores, Incidentes, Guardia, Páginas de estado y Mantenimiento programado; **Respuesta a incidentes** añade Alertas, SLO, Flujos de trabajo y Runbooks; **Todo** conserva todos los productos. **Elegir productos uno a uno** cambia un solo producto. Usuarios, Equipos y Ajustes del proyecto están siempre activados.
- Un producto desactivado desaparece del menú **Productos** de cada proyecto, de Inicio y de la búsqueda, y **Ajustes del proyecto > Productos** lo muestra como desactivado. Un enlace a una de sus páginas dice que el producto está desactivado en este servidor y quién puede activarlo.
- La API, los flujos de trabajo y las aplicaciones de Slack, Microsoft Teams y Mattermost se niegan a crear, cambiar o eliminar los registros del producto, y Preguntar a la IA lo deja fuera. La lectura sigue funcionando, porque los productos que siguen activados muestran registros de otros: un incidente nombra sus monitores.
- OneUptime AI no empieza ningún trabajo sobre el producto: ninguna investigación, borrador de informe post mortem, corrección, corrección de código ni hallazgo. Mientras Runbooks esté desactivado, un runbook sigue ejecutándose por su propia programación, su webhook y sus reglas, y nada más lo inicia: ni una persona, ni la corrección automática, ni OneUptime AI, ni un playbook de seguridad.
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

Siguen ejecutándose seis servicios: `ingress`, `app`, `probe-1`, `postgres`, `clickhouse` y `valkey`. ClickHouse se queda, porque los monitores guardan en él sus resultados y sus logs. En Kubernetes, establece `products.onThisServer: monitoring-and-status-pages`, `telemetry.disableIngestion: true` y `globalRunner.enabled: false` en tus valores de Helm.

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

En un servidor donde Docker tiene menos de 16 GB de memoria, `npm start` da a cada servicio un límite de memoria propio y lo escribe en `config.env`. Así, un momento de mucha carga hace que un servicio trabaje dentro de su propio límite, en lugar de dejar sin memoria a todo el servidor. Con los búferes compartidos de PostgreSQL, los límites suman unas cuatro quintas partes de la memoria, y `npm start` muestra lo que ha fijado.

| Ajuste | Qué limita | Parte de la memoria | Como mínimo |
| --- | --- | --- | --- |
| `APP_NODE_MAX_HEAP_MB` | El heap de Node.js de `app`, en MB | 1/4 | 1536 MB |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse, en bytes | 1/3 | 1024 MB |
| `VALKEY_MAX_MEMORY` | Valkey | 1/16 | 256 MB |
| `GLOBAL_PROBE_1_NODE_MAX_HEAP_MB` | El heap de Node.js de `probe-1`, en MB | 1/16 | 384 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | Todo `probe-1`: su proceso de Node.js y los navegadores de sus ejecuciones sintéticas | — | 2048 MB |
| `INGRESS_NODE_MAX_HEAP_MB` | El heap de Node.js de `ingress`, en MB | 1/20 | 384 MB |
| `GLOBAL_RUNNER_NODE_MAX_HEAP_MB` | El heap de Node.js de `global-runner`, en MB | 1/20 | 384 MB |

`GLOBAL_PROBE_1_MEMORY_LIMIT` es de 2048 MB en cada servidor donde se fija: espacio para la sonda y una ejecución sintética de hasta 1,5 GiB, así que `probe-1` hace sus ejecuciones sintéticas de una en una, y su registro lo indica al arrancar. No forma parte de las cuatro quintas partes, porque el navegador de una ejecución, normalmente de 600 a 900 MiB, ocupa su memoria solo mientras dura la ejecución. Mientras `config.env` fije `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY` o `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES`, `npm start` no da ningún límite a `probe-1`, y lo indica en cada arranque: un `config.env` de la versión 18.3.0 o anterior los fija en `4` y `1610612736`, cuatro ejecuciones a la vez de hasta 1,5 GiB cada una, que no caben en 2048 MB. Vacía ambos para que se fije el límite.

`npm start` fills a setting that is empty or missing, and keeps a value you set: a setting you empty is sized again at the next start. With 16 GB or more it sets none, and each service keeps its own default. It sets none with the low-RAM overlay either, which limits every container itself. An install from before these settings has `VALKEY_MAX_MEMORY=2gb` in `config.env`, which `npm start` keeps: when it says the limits come to too much of the memory, empty that setting.

`npm start` también escribe en `config.env` la memoria para la que dimensionó los límites, como `ONEUPTIME_MEMORY_SIZED_FOR`. Cuando la memoria de Docker cambia más de un 5%, como cuando cambias el tamaño del servidor, vuelve a dimensionar cada límite que aún tiene el valor que escribió. Con 16 GB o más, y sin la superposición de escala, los vacía, para que cada servicio vuelva a tomar su propio valor predeterminado. Imprime cada límite que cambió. Un límite que cambiaste se queda como lo definiste; cuando es menos de la mitad de lo que le daría `npm start`, `npm start` lo dice en cada arranque.

Un servicio de Node.js que necesita más que su límite se detiene con `JavaScript heap out of memory` en sus registros y se reinicia. Si se reinicia una y otra vez, `npm run doctor` indica el ajuste que debes aumentar. ClickHouse rechaza una consulta que lo llevaría por encima de su límite, y un Valkey lleno rechaza escrituras, que los emisores de telemetría reintentan. `probe-2` toma `GLOBAL_PROBE_2_NODE_MAX_HEAP_MB`, que `npm start` deja en tus manos.

Con la superposición de escala, `npm start` dimensiona los límites en cada servidor, también con 16 GB o más, y con ellos los heaps de los servicios `worker`, `critical-worker` y `telemetry-writer` de la superposición. Su Valkey toma `SCALE_VALKEY_MAX_MEMORY`, 4 GB si está vacío, en lugar de `VALKEY_MAX_MEMORY`, y PostgreSQL 1 GB de shared buffers. Así, los demás toman partes más pequeñas, un heap por cada réplica, y ClickHouse toma lo que queda del 85% de la memoria. Ningún heap recibe más de 8096 MB, el valor predeterminado de las propias imágenes.

| Ajuste | Qué limita | Parte de la memoria | Como mínimo |
| --- | --- | --- | --- |
| `APP_NODE_MAX_HEAP_MB` | El heap de Node.js de `app`, en MB | 1/8 | 1536 MB |
| `WORKER_NODE_MAX_HEAP_MB` | El heap de Node.js de cada `worker`, en MB | 1/28 | 512 MB |
| `CRITICAL_WORKER_NODE_MAX_HEAP_MB` | El heap de Node.js de cada `critical-worker`, en MB | 1/28 | 512 MB |
| `TELEMETRY_WRITER_NODE_MAX_HEAP_MB` | El heap de Node.js de cada `telemetry-writer`, en MB | 1/40 | 384 MB |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse, en bytes | El resto del 85% | 1024 MB |
| `GLOBAL_PROBE_1_NODE_MAX_HEAP_MB` | El heap de Node.js de `probe-1`, en MB | 1/32 | 384 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | Todo `probe-1`: su proceso de Node.js y los navegadores de sus ejecuciones sintéticas | 1/8 | 2048 MB |
| `INGRESS_NODE_MAX_HEAP_MB` | El heap de Node.js de `ingress`, en MB | 1/40 | 384 MB |
| `GLOBAL_RUNNER_NODE_MAX_HEAP_MB` | El heap de Node.js de cada `global-runner`, en MB | 1/40 | 384 MB |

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
| `worker` | Workers de cola BullMQ dedicados (`WORKER_REPLICAS`, por defecto `2`). | Define `DISABLE_QUEUE_WORKERS=true` para que `app` solo atienda API/UI/ingesta. |
| `critical-worker` | Workers que se encargan en exclusiva de los avisos de guardia y las escaladas, los resultados de las sondas, las evaluaciones de los monitores de telemetría y el seguimiento de los incidentes nuevos, para que una avalancha de telemetría no pueda ralentizarlos (`CRITICAL_WORKER_REPLICAS`, por defecto `2`). | Define `WORKER_QUEUES=-critical` para que `app` y `worker` les dejen esas colas. |
| `telemetry-writer` | Capa de escritura fan-in de tamaño fijo para ClickHouse (`TELEMETRY_WRITER_REPLICAS`, por defecto `2`). | Define `TELEMETRY_WRITER_URL=http://telemetry-writer:3002`. |
| `pgbouncer` | Agrupador de conexiones transaccionales PgBouncer en el puerto interno `6432`. | Define `DATABASE_HOST=pgbouncer` y `DATABASE_PORT=6432`. |

`npm start` se detiene antes de iniciar nada mientras `config.env` encarga trabajo a una capa que no se ejecutaría, y dice qué añadir: `DISABLE_QUEUE_WORKERS=true` sin ningún servicio `worker` dejaría las colas sin nadie que las atienda, así que no se enviaría ninguna notificación ni se ejecutaría ninguna tarea programada, y `WORKER_QUEUES=-critical` sin ningún servicio `critical-worker` dejaría los avisos de guardia sin nadie que los envíe. Cuando una capa se ejecuta en otro servidor, como workers que comparten el Valkey de este servidor, nómbrala en `config.env`, como en `ONEUPTIME_TIERS_ON_OTHER_HOSTS=worker`.

Los contenedores `worker` solo inician los workers de cola (`APP_ROLE=worker`), y los contenedores `telemetry-writer` solo los endpoints de telemetría (`APP_ROLE=telemetry-writer`): ninguno sirve la API, la interfaz ni la documentación, ni escucha OTLP por gRPC ni MQTT. Para que uno inicie también la API, la interfaz y la documentación, define `WORKER_APP_ROLE=all` o `TELEMETRY_WRITER_APP_ROLE=all` en `config.env`. Los contenedores `critical-worker` solo inician los workers de las colas críticas (`APP_ROLE=critical-worker`, `WORKER_QUEUES=critical`), sea cual sea el `WORKER_QUEUES` de `config.env` que reciben los demás.

Con la superposición, `npm start` dimensiona el límite de memoria de cada servicio según el servidor, incluidos los heaps de `worker` y `telemetry-writer`, como dice la sección de límites de memoria de arriba.

También puedes ajustar los límites de los almacenes de datos directamente en `config.env` mediante `POSTGRES_SHARED_BUFFERS`, `POSTGRES_EFFECTIVE_CACHE_SIZE`, `POSTGRES_MAX_CONNECTIONS`, `POSTGRES_WORK_MEM`, `POSTGRES_MAINTENANCE_WORK_MEM`, `POSTGRES_AUTOVACUUM_WORK_MEM`, `POSTGRES_AUTOVACUUM_MAX_WORKERS`, `CLICKHOUSE_MAX_CONCURRENT_QUERIES`, `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO`, `CLICKHOUSE_MARK_CACHE_SIZE`, `CLICKHOUSE_INDEX_MARK_CACHE_SIZE`, y la memoria de Valkey: con esta superposición es `SCALE_VALKEY_MAX_MEMORY` (`4gb` si está vacío), no `VALKEY_MAX_MEMORY`.

Con el perfil `pgbouncer`, PostgreSQL solo ve las conexiones que abre el pool de PgBouncer: como mucho `PGBOUNCER_DEFAULT_POOL_SIZE` (200 de forma predeterminada), con el tope de `PGBOUNCER_MAX_DB_CONNECTIONS`. Cuando están todas en uso, las sentencias esperan en PgBouncer y, pasado `PGBOUNCER_QUERY_WAIT_TIMEOUT` (30 segundos), se rechazan. **Salud > Capacidad** lee el pool de PgBouncer: en cuanto una sentencia ha esperado en él un segundo, o hay sentencias esperando en dos lecturas separadas por un segundo, **Conexiones de PostgreSQL** está cerca de su límite y los administradores maestros reciben un correo. Un pool lleno sin nada esperando está en buen estado. Aumenta `PGBOUNCER_DEFAULT_POOL_SIZE` en `config.env`, dentro de `PGBOUNCER_MAX_DB_CONNECTIONS` (450 de forma predeterminada) y `POSTGRES_MAX_CONNECTIONS` (500 de forma predeterminada), aumentando también esos cuando haga falta, y ejecuta `npm start`. O da más CPU a PostgreSQL, para que cada sentencia retenga su conexión menos tiempo.

Para mantener activados la superposición y sus perfiles a través de `npm start` y `npm run update`, defínelos en `config.env`: `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml`, y `COMPOSE_PROFILES` con los perfiles que ejecutas, como `worker,pgbouncer`. `config.example.env` lista todos los ajustes que lee la superposición.

To know whether a server needs the overlay, open **Admin Dashboard → OneUptime Health → Capacity**. Under **Capacity plan**, it holds the telemetry the server took over the last 30 days to the [starting tiers](/docs/installation/sizing#niveles-iniciales), and prints the `config.env` lines that run the `medium` profile's tiers, merged with the files and profiles `config.env` already names, then `npm start`.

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

## Run everyday operations

`./oneuptime`, in the folder OneUptime is installed in, runs the everyday operations of a Docker Compose installation. Each one acts on this installation's Compose project only: no command stops or removes the containers, images or volumes of anything else on the server.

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

`logs`, `ps`, `stop` and `restart` need only Docker, so they work on a server without Node.js or npm. The other commands run the same scripts as `npm start`, `npm run update` and the rest, with Node.js and without npm, except `upgrade`, which needs npm as `npm run upgrade` does. The npm scripts still work. Give `npm run logs` the service after `--`, as in `npm run logs -- app`: npm warns that `--services=app` will stop working. When `./oneuptime doctor` runs the doctor, its fixes name `./oneuptime` commands.

### Change the address, HTTPS or products

The installer asks for the address people open OneUptime at, how they connect over HTTPS and which products it runs, but only on a new server. `./oneuptime configure` asks the same questions on an installation you already have. Each question shows the current value from `config.env`, which you keep by pressing Enter. It changes only the settings you changed, then starts OneUptime with them. Docker Compose recreates only the containers whose settings changed.

```bash
./oneuptime configure
```

To give the answers without being asked, as in a script:

```bash
./oneuptime configure --host oneuptime.example.com --https letsencrypt --email ops@example.com --products everything
```

`--https` takes `http`, `letsencrypt` or `proxy` (your own reverse proxy). `--products` takes `everything`, `monitoring-and-status-pages` or `incident-response`. Add `--no-restart` to change `config.env` without starting OneUptime.

To read or change one setting, then start OneUptime with it:

```bash
./oneuptime config get HOST
./oneuptime config set SERVER_PRODUCTS monitoring-and-status-pages
./oneuptime start
```

`config set` says which services read the setting, which `./oneuptime start` recreates with it. It refuses a name that no part of OneUptime reads, and names the setting you probably meant.

### Start OneUptime when the server boots

```bash
./oneuptime enable-boot
```

This makes systemd start Docker when the server boots. Docker then starts OneUptime's containers again.

## Actualizar OneUptime

Haz primero una copia de seguridad y después ejecuta:

```bash
git checkout release
npm run update
```

`npm run update` añade a tu `config.env` los ajustes nuevos de `config.example.env` (tus propios valores se mantienen), descarga las imágenes nuevas y reinicia OneUptime. Igual que `npm start`, termina con **OneUptime is up!**

Los ajustes nuevos van al final de `config.env`, bajo una línea que nombra la versión, cada uno con el comentario de `config.example.env` que lo explica, y `npm run update` imprime sus nombres. Un ajuste que ya no lee ninguna versión se queda donde está: `npm run update` lo nombra, para que puedas borrar su línea.

Al reiniciarse, Docker da a la aplicación un minuto para detenerse. La aplicación lo usa para terminar los trabajos en segundo plano que está ejecutando y para guardar los datos que tiene en memoria. Un trabajo que sigue en ejecución cerca del final de ese minuto se detiene, y la cola lo vuelve a iniciar al cabo de unos minutos.

Las migraciones de base de datos de la nueva versión se ejecutan al arrancar la aplicación, antes de que responda. La mayoría tarda segundos. Una que crea un índice en una tabla grande, o que espera un bloqueo, puede tardar muchos minutos. Docker da a la aplicación 20 minutos para estar lista, e inicia `ingress`, `probe-1` y `global-runner` en cuanto lo está. Mientras tanto, `npm run doctor` nombra la migración que se está ejecutando, con las últimas líneas de la aplicación, y el `/status/ready` de la aplicación responde `503` con su nombre y desde cuándo. Deja que termine: reiniciar la aplicación revierte la migración, y el siguiente arranque la vuelve a ejecutar. Si las migraciones tardan más de 20 minutos, `npm run update` se detiene con `dependency failed to start`, y el doctor dice cuál sigue ejecutándose. Cuando termine, ejecuta `npm start` para iniciar el resto.

Antes de descargar, `npm run update` comprueba que el disco donde Docker guarda sus imágenes tiene sitio para las nuevas: aproximadamente lo que ocupan las imágenes de OneUptime que se ejecutan ahora, y además 2 GB para las bases de datos. Con menos, se detiene antes de cambiar nada y dice cuánto liberar; `ONEUPTIME_SKIP_DISK_CHECK=true npm run update` actualiza de todos modos. Cuando la nueva versión está en marcha, elimina las imágenes de versiones anteriores que ningún contenedor usa, para que no llenen el disco actualización tras actualización. Solo elimina las imágenes de OneUptime y las que ejecutó esta instalación, nunca una imagen que use un contenedor, y nunca un volumen. Para conservarlas, ejecuta `npm run update -- --keep-old-images` o define `ONEUPTIME_KEEP_OLD_IMAGES=true` en `config.env`. `npm run cleanup` las elimina siempre que lo ejecutes.

Before it changes anything, `npm run update` asks whether to run `npm run backup`. With the Enterprise Edition's backups set up and scheduled backups on, it has the app that runs back PostgreSQL up instead, when the new release has database migrations to run, and waits for that backup: when it fails, the update stops with its error and changes nothing. With `npm run backup` scheduled every night and nobody at the terminal to answer, as in a cron job, it runs `npm run backup` first, unless the new release has no migration to run. `ONEUPTIME_SKIP_BACKUP=true npm run update` takes no backup at all, and `SKIP_PRE_UPGRADE_BACKUP=true npm run update` none of the Enterprise Edition's.

`npm run upgrade` does all of this, and more: it stops before it changes anything when `npm run doctor` finds something to fix, applies the new release's migrations while the release that runs still serves, so status pages keep answering, and says afterwards what came and what went. See [Upgrade with one command](/docs/installation/upgrading#upgrade-with-one-command).

Pasar a una versión mayor nueva (de la 13 a la 14, por ejemplo) puede requerir más: lee [Actualizar a una nueva versión de OneUptime](/docs/installation/upgrading) antes de empezar.

`APP_TAG=release` en `config.env` descarga siempre la última versión de la Community Edition. Para quedarte en una versión, define `APP_TAG` con su número, por ejemplo `14.0.22`. Para la Enterprise Edition, las etiquetas son `enterprise-release` y `enterprise-14.0.22`.

To follow the stable channel instead, set `APP_TAG=stable` (`enterprise-stable` for the Enterprise Edition) and run `npm run update`: this folder then follows the `stable` branch, which holds the newest release that has been out for a week with no fix release. [Release channels](/docs/installation/upgrading#release-channels) says more.

Para pasar a una versión y quedarte en ella, ejecuta `ONEUPTIME_UPDATE_TO=18.3.0 npm run update`: obtiene los archivos de esa versión y define `APP_TAG` con ella, para que las imágenes de la versión se ejecuten con sus propios archivos. `npm run update` se detiene antes de cambiar nada cuando la actualización se saltaría una versión mayor, e imprime este comando para cada versión mayor, una tras otra.

On a server with no internet access, `npm run update` takes the release from a bundle that `air-gap.sh` saved on a machine that reaches GitHub and Docker Hub: `ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.103 npm run update` checks it, loads its images and moves the files to it, with no `docker compose pull`. When `npm run update` cannot reach GitHub and has no bundle, it says so and changes nothing. `IMAGE_REGISTRY` in `config.env` pulls every image from your own registry instead of Docker Hub. See [Docker Compose without internet access](/docs/installation/air-gapped#docker-compose).

Un ajuste que sigue en un valor predeterminado que una versión posterior cambió a propósito no es un valor tuyo: `npm run update` define el nuevo valor predeterminado, o dice qué cambió cuando el nuevo valor predeterminado cambia lo que hace OneUptime, como lista [Ajustes cuyo valor predeterminado cambió](/docs/installation/upgrading#ajustes-cuyo-valor-predeterminado-cambió). `ONEUPTIME_KEEP_OLD_DEFAULTS` en `config.env` conserva los ajustes que nombra.

Before it backs anything up or pulls an image, `npm run update` lists the breaking changes between the release that runs and the one it moves to, with the title each release's notes give them, and at a terminal asks whether to go on, as [Breaking changes between releases](/docs/installation/upgrading#breaking-changes-between-releases) says.

### Move PostgreSQL to a newer major version

A new install runs PostgreSQL 17: `npm start` sets `POSTGRES_VERSION=17` in `config.env` before PostgreSQL first starts. An install whose `config.env` has no `POSTGRES_VERSION`, as every install made before it, runs PostgreSQL 15, which reaches its end of life on 11 November 2027: OneUptime Health warns from six months before that day. PostgreSQL does not start on data another major version made, so a new image is not enough: the data moves with a dump and a restore, which `npm run upgrade-postgres` does. Back up first, then run it in the `oneuptime` folder:

```bash
npm run backup
npm run upgrade-postgres
```

It stops OneUptime, dumps the database with PostgreSQL 15 into the backups folder, starts PostgreSQL 17 on a new volume, `oneuptime_postgres-17`, restores the dump into it and counts the rows of every table on both sides. When they match, it sets `POSTGRES_VERSION=17` and `POSTGRES_VOLUME=postgres-17` in `config.env` and starts OneUptime on PostgreSQL 17. When a step fails, it removes the new volume and starts OneUptime again on PostgreSQL 15 and the `oneuptime_postgres` volume, which hold your data as they did.

- OneUptime is down while it runs, for as long as the dump and the restore take.
- The disk needs room for the dump and for a second copy of the database.
- On a server with no way to Docker Hub, load the `postgres:17` image with `docker load` first.
- With a PostgreSQL of your own (`DATABASE_HOST`), it changes nothing: upgrade yours as its provider describes.
- The standalone quickstart has no `npm run upgrade-postgres`: `compose.quickstart.yml` runs PostgreSQL 15.

The `oneuptime_postgres` volume and the dump stay. Once OneUptime works on PostgreSQL 17, remove the volume with `docker volume rm oneuptime_postgres`. After the move, going back to a release from before `POSTGRES_VERSION`, with `npm run rollback` or `ONEUPTIME_UPDATE_TO`, stops with nothing changed: that release would start PostgreSQL 15 on the old volume, without what was written since.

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

After `npm run upgrade-postgres`, PostgreSQL's data is in the `oneuptime_postgres-17` volume, and `oneuptime_postgres` keeps the data from before the move until you remove it.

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

Igual que con `npm run update`, las migraciones de base de datos de la nueva versión se ejecutan al arrancar la aplicación: `up -d` las espera hasta 20 minutos, e inicia `ingress`, `probe-1` y `global-runner` en cuanto la aplicación está lista. Si se detiene con `dependency failed to start` mientras `docker compose -f compose.quickstart.yml logs app` sigue diciendo `Still applying`, deja que la migración termine y después vuelve a ejecutar `docker compose -f compose.quickstart.yml up -d`.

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

Muestra lo que está mal, lo más grave primero, cada línea con la solución exacta, y termina con **Everything looks right.** o con el número de cosas que arreglar. Comprueba cada contenedor y muestra las últimas líneas del registro de los que no están en marcha, `config.env`, que `HOST` llega a este servidor y que un proxy delante de él transmite el nombre de host y `X-Forwarded-Proto`, el certificado cuando `PROVISION_SSL` está activado y el espacio libre en disco. También pregunta a OneUptime qué ve de sí mismo: PostgreSQL, ClickHouse y Valkey, las migraciones, las colas, la telemetría que aceptó y después perdió y las veces que no estuvo recibiendo en el último día, la telemetría que rechaza ahora porque hay demasiada esperando en su cola, si los relojes de PostgreSQL, ClickHouse y Valkey coinciden con el suyo, la versión y los pasos de configuración del servidor, como el correo y las sondas. Una comprobación de OneUptime que no pudo ejecutarse nunca cuenta como superada: una cuya propia lectura falló, como una consulta que se quedó sin tiempo, se marca con ! y el motivo, y mientras alguna no haya podido ejecutarse, el doctor termina con cuántas de las comprobaciones del servidor no encontraron nada y cuántas no pudieron ejecutarse, nunca con **Everything looks right.** Cada una de esas comprobaciones tiene unos segundos, para que OneUptime responda dentro de los 10 que espera el doctor: una base de datos que acepta conexiones pero no responde a tiempo se marca con ✗ por demasiado lenta, y una comprobación que se quedó sin tiempo se marca con ! como una que no pudo ejecutarse. Cuando OneUptime no responde en absoluto al doctor, como cuando una base de datos se cuelga, eso también se marca con ✗, con el comando que muestra el registro de la aplicación. Las líneas marcadas con • son útiles de saber, pero no son un fallo, y no se cuentan: qué productos están desactivados en este servidor y dónde se eligió, y las comprobaciones que no pudieron ejecutarse porque una base de datos que necesitan no responde. Un nombre de `SERVER_PRODUCTS` que OneUptime no conoce se marca con ! para que lo revises. `npm start` termina con las mismas comprobaciones y solo dice lo que necesita atención. El doctor también avisa cuando Docker no se inicia al arrancar el servidor, así que OneUptime no volvería después de un reinicio, y marca con • un servidor en el que no puede saberlo.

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

In a script, `npm run doctor -- --fix --yes` makes them all without asking. `--fix` never changes `DATABASE_PASSWORD`, `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, `HOST`, `PROVISION_SSL` or `SERVER_PRODUCTS`, never removes a volume or any data, never runs, skips or undoes a migration, never moves OneUptime to an older version, and never switches to or from the low-RAM profile. For those it says what to do.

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

It prints nothing when all is well, and otherwise what needs attention, worst first, each with its fix. `--fix` does not run with `--json` or `--quiet`, as it asks before each fix, nor does `--bundle`, whose archive holds the report they do not print. On Kubernetes, `diagnose.sh --json` and `diagnose.sh --quiet` do the same, and on the standalone quickstart its doctor does, with `-T` so Docker Compose gives it no terminal: `docker compose -f compose.quickstart.yml run --rm -T doctor --json`.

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

Las solicitudes no llevan ninguna cabecera secreta, así que crea el monitor en un proyecto que no [exija un secreto en cada solicitud](/docs/monitor/incoming-request-monitor#exigir-un-secreto-en-cada-solicitud): uno que lo exija las responde con `401`.

### Comprobar su dirección

`https://<HOST>/status/health` responde `200` mientras nada en **Estado de OneUptime** necesita arreglo, y `503` mientras algo lo necesita, o mientras OneUptime no puede saberlo. No necesita iniciar sesión, así que no dice más que `ok`, `degraded` o `unknown`. Apunta a ella un monitor HTTP. Para vigilar una parte cada vez:

| Dirección | Responde `200` mientras |
| --- | --- |
| `/status/health` | Nada en **Estado de OneUptime** necesita arreglo. |
| `/status/ready` | La aplicación está lista y llega a PostgreSQL y Valkey. |
| `/status/database` | PostgreSQL responde. |
| `/status/global-cache` | Valkey responde. |
| `/status/analytics-database` | ClickHouse responde. |

Una dirección solo responde mientras lo hace el servidor: cuando todo el servidor está caído, solo el silencio del latido lo dice. Usa ambos.

Los trabajos en segundo plano de OneUptime comprueban lo que ve de sí mismo cada 5 minutos, y guardan lo que encuentran durante 90 días. **Estado de OneUptime** muestra la última comprobación, con desde cuándo está cada problema y lo que se resolvió en las últimas 24 horas, y su página Historial muestra los últimos 30 días: cuándo empezó cada problema, cuándo se resolvió y, de cada día, la parte de las comprobaciones que no encontraron nada que arreglar. El Historial también muestra lo que cambió en el servidor: cada proceso `app` o `worker` que se inició, con la versión que ejecuta, cada cambio de versión, cada ejecución de migraciones y cada guardado de los ajustes del servidor, con los nombres de los ajustes y quién los guardó, nunca sus valores. Un problema que empezó en las 2 horas siguientes a un cambio de versión, un cambio de ajustes o una ejecución de migraciones se muestra junto a él. Si la última comprobación tiene más de 15 minutos, ambas páginas lo dicen: comprueba que el servicio `app`, o el servicio `worker` de la superposición de escala, está en marcha. «Volver a comprobar», en la página, `npm run doctor` y `diagnose.sh` comprueban siempre al momento.

Al arrancar, la aplicación espera a PostgreSQL, Valkey y ClickHouse hasta que cada uno responde, en lugar de reiniciarse. Cada vez que lo vuelve a intentar, su registro dice a cuál espera, por qué y qué revisar. El doctor muestra la misma causa:

```text
Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 20 s.
```

Corrige lo que indica la línea y luego ejecuta `npm start`. Para que la aplicación se detenga pasado un tiempo, define `DATASTORE_BOOT_WAIT_TIMEOUT_MS` en `config.env` con ese tiempo en milisegundos.

Un error que el código de la aplicación no captura detiene la aplicación, y Docker la vuelve a iniciar: la aplicación no puede saber qué dejó a medias el error. Antes de detenerse, se toma hasta 10 segundos para terminar lo que pueda. Su registro tiene entonces una línea que empieza por `Uncaught exception` y dice en qué parte del código ocurrió el error. `npm run doctor -- --logs` la muestra. Para que la aplicación siga en marcha tras un error así, define `EXIT_ON_UNCAUGHT_EXCEPTION=false` en `config.env`.

## Solución de problemas

Empieza por `npm run doctor`: nombra la mayoría de los problemas de abajo, con su solución.

When you ask for help, in a GitHub issue or at [oneuptime.com/support](https://oneuptime.com/support), attach the one archive `npm run doctor -- --bundle` writes in the `oneuptime` folder, `oneuptime-support-<host>-<UTC time>.tar.gz`. It holds what the doctor says, `docker compose ps`, each container's state from `docker inspect`, the last 1,000 lines of each service's log, `config.env` with each secret's value replaced by `[redacted]`, and the versions of OneUptime, Docker and the images; when OneUptime answers, its own support bundle and checks too. It is written while OneUptime is down as well, only you can read it, and it is sent nowhere: you attach it yourself. The logs can still name your users and what they monitor, so read it before you share it.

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
El PostgreSQL incluido guarda sus datos en el volumen `postgres`, en el propio disco del servidor, que ya vigila la comprobación del disco de ClickHouse. Cuando PostgreSQL tiene un disco propio, define `POSTGRES_VOLUME_SIZE_BYTES` en `config.env` con su tamaño (`500G`, `500Gi` o bytes) y ejecuta `npm start`: **Estado de OneUptime** dice entonces cuánto está de lleno, contando todas las bases de datos y el WAL, merece un vistazo a partir del 80 % usado y es algo que arreglar a partir del 90 %, y **Salud > Capacidad** también envía un correo a los administradores maestros. Vuelve a definirlo cuando amplíes el disco.

Un slot de replicación que nada usa - un standby que se retiró, una herramienta de copias de seguridad o de captura de cambios que se detuvo - conserva cada segmento de WAL desde la última vez que se usó. Estado de OneUptime nombra uno que conserva más de 1 GB, con el comando que lo elimina. Elimínalo solo cuando ya nada lo necesite:

```bash
echo "SELECT pg_drop_replication_slot('old_standby');" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

Cuando PostgreSQL rechaza una escritura porque su disco está lleno, Estado de OneUptime lo dice durante los 10 minutos siguientes a la última, se haya definido o no el tamaño, y, cuando PostgreSQL deja de responder, dice que lo detuvo su disco.
:::

:::details Necesitas las líneas DEBUG de un servicio
En el Admin Dashboard, abre **Estado de OneUptime > Registros de diagnóstico** y sube el nivel de log de un servicio: la aplicación, el worker (y con él los workers críticos), el writer de telemetría, las sondas globales o el Runner global. Elige un nivel y durante cuánto tiempo: 15 minutos, 1 hora o 4 horas. No se reinicia nada, así que lo que estás depurando sigue como está. La aplicación, el worker y el writer de telemetría registran a ese nivel en menos de 10 segundos; las sondas incluidas y el Runner global lo hacen desde su siguiente contacto, en menos de un minuto. Cada uno vuelve a `LOG_LEVEL` por sí mismo cuando se acaba el tiempo, o cuando eliges **Volver a LOG_LEVEL ahora**. **Registros de la instancia** registra quién subió qué nivel, y cuándo volvió. Las líneas DEBUG pueden contener datos sensibles, así que sube el nivel solo el tiempo que lo necesites.

Para mantener un servicio en un nivel propio, define su variable en `config.env` y ejecuta `npm start`: `APP_LOG_LEVEL`, `GLOBAL_PROBE_1_LOG_LEVEL`, `GLOBAL_PROBE_2_LOG_LEVEL` o `GLOBAL_RUNNER_LOG_LEVEL`, y con `docker-compose.scale.yml`, `WORKER_LOG_LEVEL`, `CRITICAL_WORKER_LOG_LEVEL` y `TELEMETRY_WRITER_LOG_LEVEL`. Si está vacía, cada una sigue a `LOG_LEVEL`.
:::

:::details Un mensaje de error da una referencia
La referencia, como `1a2b3c4d`, es el comienzo del id de la solicitud que falló, y la respuesta de OneUptime a esa solicitud nombra el id completo en su cabecera `X-Request-Id`. El ingress y la aplicación escriben el id en sus líneas de la solicitud: el ingress al final de su línea de acceso, como `req=` y el id, y la aplicación después de la hora y el nivel de cada línea que escribe mientras responde, como `[ref 1a2b3c4d]`. La aplicación escribe un error con su pila, en una línea propia que nombra la referencia, así que una búsqueda de la referencia en ambos registros muestra qué falló y dónde:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app ingress | grep -i -A 20 1a2b3c4d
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
