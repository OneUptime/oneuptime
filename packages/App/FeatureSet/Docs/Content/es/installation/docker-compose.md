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

Para producción a gran escala, o cuando necesites alta disponibilidad, usa en su lugar el [chart de Helm](https://artifacthub.io/packages/helm/oneuptime/oneuptime) en Kubernetes: Docker Compose ejecuta una sola copia de cada servicio en un solo servidor. See [Move OneUptime](/docs/installation/move) to carry an installation over, with its data and its keys.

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

Docker keeps OneUptime's databases under its data root, `/var/lib/docker`, on the system disk unless you move it. When the server's large disk is another one, see [Put OneUptime's data on its own disk](#put-oneuptimes-data-on-its-own-disk) before the first start.

También necesitas:

- **Docker** con el plugin **Docker Compose v2** (el comando `docker compose`).
- **Git**, para descargar OneUptime.
- **Node.js y npm**, que ejecutan los scripts `npm start` y `npm run update` que envuelven Docker Compose.
- **Puertos 80 y 443** libres en el servidor. La tabla de abajo enumera cada puerto que OneUptime usa en el host.

| Puerto del host | Lo usa | Ajuste | Para qué sirve |
| --- | --- | --- | --- |
| 80 | `ingress` | `ONEUPTIME_HTTP_PORT` | El panel, la API, la ingesta de telemetría y la validación de Let's Encrypt. |
| 443 | `ingress` | `STATUS_PAGE_HTTPS_PORT` | HTTPS para tu instancia cuando OneUptime gestiona el certificado, y para las páginas de estado y paneles en dominios personalizados. |
| 5400 | `postgres` | `DATABASE_PUBLISHED_PORT` | Permite que `npm run backup` y `restore.sh` lleguen a PostgreSQL desde el propio servidor. Solo se publica en `127.0.0.1`. |
| 3874 | `probe-1` | `GLOBAL_PROBE_1_PORT` | El servidor propio de la sonda. Nada fuera del servidor lo necesita. |

También hay un [vídeo paso a paso](https://youtu.be/j1SWmMW2oL4) de la instalación.

## Instalar OneUptime

En un servidor nuevo con Ubuntu, Debian o una distribución basada en RHEL, un solo comando puede hacer por ti los pasos de abajo. Instala Docker, Git y Node.js si faltan, clona la rama release en una carpeta `oneuptime`, te pregunta la dirección que usará la gente y ejecuta `npm start`:

```bash
curl -fsSL https://oneuptime.com/install.sh | bash
```

También te pide el correo y la contraseña de la cuenta de administrador y tu servidor de correo; puedes saltarte cualquiera de los dos con Intro. Cuando OneUptime está en marcha, ejecuta `npm run finish-setup`. Este comprueba la cuenta de administrador, HTTPS, el correo, con un correo de prueba al administrador, la sonda y las copias de seguridad, y espera unos minutos a lo que llega por sí solo, como el certificado de Let's Encrypt. Termina con un único resumen que dice qué hacer con cada cosa que no esté lista. Ejecuta `npm run finish-setup` en la carpeta `oneuptime` para volver a comprobarlo.

Para instalar sin preguntas, por ejemplo desde cloud-init, da las respuestas como variables de entorno. Los comentarios al principio del instalador las enumeran todas. Este comando configura HTTPS con Let's Encrypt, la cuenta de administrador y el correo, y desactiva el registro:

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

On a server with systemd, the installer also has Docker start at every boot (`systemctl enable docker`), so OneUptime comes back after a reboot.

Así se ejecuta OneUptime en producción: el instalador prepara la [instalación completa desde el repositorio](#instalación-completa-desde-el-repositorio) de más abajo, que `npm run update`, `npm run backup`, `npm run restore` y `npm run doctor` mantienen en marcha. El [inicio rápido independiente](#inicio-rápido-independiente-sin-clonar-sin-nodejs) sirve para probar OneUptime.

### Inicio rápido independiente (sin clonar, sin Node.js)

El inicio rápido ejecuta OneUptime desde un solo archivo, para probarlo: para un servidor del que dependes, usa el instalador de arriba. El inicio rápido no tiene ninguna de las herramientas de la instalación completa:

- `npm run update`, que añade los ajustes nuevos, aplica los valores predeterminados que cambiaron y se detiene antes de que una actualización salte una versión mayor: [Actualizar el inicio rápido](#actualizar-el-inicio-rápido) vuelve a descargar el archivo en su lugar.
- `npm run backup` y `npm run restore`, y lo que Configuración del servidor en el Admin Dashboard muestra de sus copias de seguridad: [Hacer copia de seguridad del inicio rápido](#hacer-copia-de-seguridad-del-inicio-rápido) lo hace a mano.
- `npm run doctor`, y las comprobaciones que hace `npm start` antes y después de iniciar OneUptime.
- Límites de memoria ajustados al servidor: con menos de 16 GB de memoria, defínelos tú mismo en `.env`, como muestra el encabezado del archivo.
- Los overlays low-RAM y scale, el ClamAV incluido y el archivo append-only de Valkey (`VALKEY_APPEND_ONLY`).

Si ya tienes Docker con el complemento Compose v2 y quieres iniciar OneUptime sin clonar el repositorio ni instalar Node.js en el host, descarga el archivo independiente `compose.quickstart.yml`, con el perfil seccomp de la sonda a su lado, e inícialo en esa carpeta:

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml up -d
```

En el primer arranque, `init-secrets` genera secretos aleatorios de 256 bits en volúmenes persistentes de Docker para que los reinicios los reutilicen automáticamente, y la configuración de ClickHouse viene integrada directamente en el archivo Compose. La sonda ejecuta los navegadores de tus monitores sintéticos aislados como en la instalación completa, con el perfil seccomp de `compose.quickstart.seccomp.json`: mantenlo en la misma carpeta, o el arranque se detiene antes de cambiar nada.

Para configurar un `HOST` personalizado, HTTPS, puertos, el correo electrónico o tus propios secretos, coloca un archivo `.env` estándar junto a `compose.quickstart.yml` y vuelve a ejecutar `docker compose -f compose.quickstart.yml up -d`. Cada ajuste que [`config.example.env`](https://github.com/OneUptime/oneuptime/blob/release/config.example.env) tiene para la aplicación, el ingress, la sonda y el runner funciona ahí, con el mismo valor predeterminado que en la instalación completa. Pon entre comillas simples un valor que contenga un `$` o un `#`, como `GLOBAL_EMAIL_SMTP_PASSWORD='p@ss$word #1'`: sin ellas, Compose lee el `$` como el inicio de una variable y el `#` como el inicio de un comentario.

Then create the admin account with the sign-up link the app writes to its log once it is up: only that link, which holds the server's setup token, can create the first account. This finds it:

```bash
docker compose -f compose.quickstart.yml logs app | grep "Create the admin account at"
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

Open the sign-up link `npm start` prints after **OneUptime is up!**, such as `http://localhost/accounts/register?setup=...`, and sign up. La primera cuenta de una instancia nueva pasa a ser su administrador principal, que puede abrir el Admin Dashboard en `/admin`. Only a link that holds the server's setup token, `ONEUPTIME_SETUP_TOKEN` in `config.env`, can create that account: a sign-up without it is refused, so nobody who finds your server first can make themselves its admin. `npm run status-check` prints the link again. Once the server has an account, the token is not used.

To create the account without a browser, set `ONEUPTIME_FIRST_ADMIN_EMAIL` and `ONEUPTIME_FIRST_ADMIN_PASSWORD` (15 to 100 characters) in `config.env` before the first start: OneUptime creates the account as it starts, and you can then delete the password from `config.env`. The installer at `https://oneuptime.com/install.sh` asks for them.

Cualquiera que pueda llegar a la página puede registrarse después de ti. Para impedirlo, abre el Admin Dashboard, ve a **Ajustes > Autenticación** y desactiva **Permitir el registro**. Las personas que invites a un proyecto pueden seguir creando su cuenta. To have sign-up off from the first start, set `DISABLE_SIGNUP=true` in `config.env` before it: OneUptime reads it once, while the server is new, and the switch decides from then on.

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
| `ONEUPTIME_SETUP_TOKEN` | Creating a new server's first account, its admin: only a sign-up link that holds it can. Not used once the server has an account. |

> [!IMPORTANT]
> Keep the secrets once OneUptime has started. PostgreSQL takes its password only when it creates its database, and changing `ENCRYPTION_SECRET` alone later makes every value encrypted with the old one unreadable: rotate it with `npm run rotate-encryption-secret` instead, which encrypts every stored value again with the new key. That is why `npm start` sets `DATABASE_PASSWORD` and `ENCRYPTION_SECRET` only on a new install, before PostgreSQL creates its database.

Con la Docker CLI, sustituye tú mismo los marcadores antes del primer arranque:

```bash
while grep -q "please-change-this-to-random-value" config.env; do
  sed -i "0,/please-change-this-to-random-value/{s/please-change-this-to-random-value/$(openssl rand -hex 32)/}" config.env
done
grep -c "please-change-this" config.env
```

El último comando imprime `0`: no queda ningún marcador. El bucle usa GNU `sed`, que tiene cualquier servidor Linux.

## Configurar HTTPS

OneUptime sirve HTTP simple hasta que eliges una de las dos formas de añadir HTTPS:

| | Dejar que OneUptime obtenga un certificado | Usar tu propio proxy inverso |
| --- | --- | --- |
| **TLS termina en** | El `ingress` de OneUptime, con un certificado gratuito de Let's Encrypt que renueva él mismo | Tu proxy: Caddy, Nginx o un balanceador de carga |
| **Necesitas** | Un nombre de dominio público que apunte al servidor, y los puertos 80 y 443 accesibles desde Internet | Un proxy y un certificado para tu dominio |
| **Ajustes** | `PROVISION_SSL=true`, `HTTP_PROTOCOL=https` | `PROVISION_SSL=false`, `HTTP_PROTOCOL=https`, `TRUSTED_PROXY_HOPS=2` |
| **Páginas de estado en dominios personalizados** | Funcionan sin configuración adicional | Tu proxy también tiene que servir esos dominios |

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

Set them besides the settings of [Let OneUptime get a certificate](#let-oneuptime-get-a-certificate), and restart with `npm start`. A `config.env` from before these settings does not have their lines: `npm run update` adds them.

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

The [standalone quickstart](#standalone-quickstart-no-clone-no-nodejs) mounts no `certs` folder: to use your own certificate, run OneUptime with the installer.

### Usar tu propio proxy inverso

Estos pasos ejecutan el proxy en el mismo servidor que OneUptime. Si tu proxy se ejecuta en otra máquina, sáltate el primer paso, apunta el proxy al puerto 80 de este servidor y, con el firewall de tu proveedor de nube, deja que solo el proxy llegue a los puertos 80 y 443: un visitante que llega a OneUptime sin pasar por el proxy puede elegir la dirección con la que OneUptime lo cuenta.

:::steps
#### Saca el ingress de los puertos 80 y 443

El proxy necesita los puertos 80 y 443, así que mueve el ingress a otros puertos, publicados solo en la dirección de loopback `127.0.0.1` de este servidor, para que los visitantes lleguen a OneUptime únicamente a través de tu proxy:

```ini title="config.env"
ONEUPTIME_HTTP_PORT=127.0.0.1:8080
STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443
```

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
> Detrás de tu propio proxy, envía la telemetría por OTLP/HTTP (`/otlp`). OTLP por gRPC solo llega a OneUptime cuando su propio ingress termina TLS (`PROVISION_SSL=true`).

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

Without TLS, anyone on the network between the exporter and OneUptime can read the ingestion key and the telemetry, so use port 4317 on a network you trust. Over the internet, send gRPC over TLS: to port 443 when OneUptime gets its own certificate (`PROVISION_SSL=true`), or through your own proxy.

### Through your own proxy

Your proxy ends TLS and passes gRPC on to port 4317 as HTTP/2 without TLS. With the proxy on this server, publish the port on the loopback address only, as [Use your own reverse proxy](#use-your-own-reverse-proxy) does:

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

OneUptime cuenta a cada visitante por la dirección desde la que se conecta: los límites de inicio de sesión, los demás límites por dirección y las listas de IP permitidas de las páginas de estado y los paneles la leen todos. Dos configuraciones necesitan un ajuste para que esa dirección sea la del propio visitante:

| Configuración | Ajuste |
| --- | --- |
| Las personas llegan a OneUptime por IPv6, por ejemplo a través de un registro `AAAA` | IPv6 en la red de OneUptime, en `docker-compose.override.yml` |
| Tu propio proxy inverso está delante de OneUptime | `TRUSTED_PROXY_HOPS=2`, con el ingress publicado en `127.0.0.1` (consulta [Usar tu propio proxy inverso](#usar-tu-propio-proxy-inverso)) |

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

Cuando varias personas inician sesión desde una misma dirección de red privada, la página **Estado de OneUptime** del Admin Dashboard lo indica, con el ajuste que lo cambia.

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

The [standalone quickstart](#standalone-quickstart-no-clone-no-nodejs) takes both settings in its `.env`. Its probe reaches the ingress by its name on the quickstart's own network, so point it at the port that takes requests without the PROXY protocol there too, with `GLOBAL_PROBE_1_ONEUPTIME_URL=http://ingress:7848` in the same `.env`: otherwise it shows Disconnected and runs no monitor.

To turn it off, empty `INGRESS_PROXY_PROTOCOL` in `config.env`, turn it off at the load balancer, and run `npm start`.

When several people sign in from one private network address, the **OneUptime Health** page of the Admin Dashboard says so, with the setting that changes it.

## Behind an outbound proxy

When this server reaches the internet only through a proxy, three parts of OneUptime need it. Each takes it from a place of its own:

| What reaches the internet | Where its proxy is set |
| --- | --- |
| OneUptime's app and global Runner, and the worker, critical worker and telemetry writer of the scale overlay: email and SMS providers, Slack, Microsoft Teams, webhooks, AI providers and Let's Encrypt | `HTTPS_PROXY`, `HTTP_PROXY` and `NO_PROXY` in `config.env` |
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

### Start OneUptime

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

### Start OneUptime

```bash
npm start
```

`npm start` checks the file first. It stops when the file is missing or holds no certificate, and says how many certificate authorities OneUptime trusts.
:::

Docker Compose mounts the file, read-only, in the app, the ingress, the probes and the global Runner, and in the worker, the critical worker and the telemetry writer of the scale overlay. Each of them trusts it besides the public certificate authorities: for email, single sign-on, webhooks, AI providers, Let's Encrypt and every monitor. As they start, the probes also give it to the browsers of synthetic monitors. The [standalone quickstart](#standalone-quickstart-no-clone-no-nodejs) mounts no such file: to trust a certificate authority of your own, run OneUptime with the installer.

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
| **Secretos** | Ningún valor de `config.env` sigue siendo un marcador `please-change-this-to-random-value`. Consulta [Genera secretos aleatorios](#genera-secretos-aleatorios), y [Cambia la contraseña de la base de datos](#cambia-la-contraseña-de-la-base-de-datos) para una instalación que arrancó con el marcador en `DATABASE_PASSWORD`. |
| **HTTPS** | Se llega a OneUptime por HTTPS y `HTTP_PROTOCOL=https` está definido. Consulta [Configurar HTTPS](#configurar-https). |
| **Registros** | Cuando tu equipo ya tenga cuentas, desactiva **Permitir el registro** en **Ajustes > Autenticación** del Admin Dashboard. |
| **Enlaces de inicio de sesión** | La página de inicio de sesión ofrece enviar por correo un enlace que inicia la sesión, y eso necesita un servidor de correo. Si no lo quieres, desactiva **Permitir iniciar sesión con un enlace enviado por correo** en **Ajustes > Autenticación** del Admin Dashboard. Consulta [Iniciar sesión con un enlace enviado por correo](/docs/introduction/your-account#iniciar-sesión-con-un-enlace-enviado-por-correo). |
| **Firewall** | Solo los puertos 80 y 443 (y SSH) están abiertos a Internet. OneUptime publica el puerto 5400 de PostgreSQL solo en `127.0.0.1`. Cierra cualquier otro puerto que publiques con el firewall de tu proveedor de nube: las reglas de `ufw` no se aplican a los puertos que publica Docker. |
| **Start at boot** | Docker starts at every boot, so OneUptime comes back after a reboot. On a server with systemd, `systemctl is-enabled docker` prints `enabled`; if it does not, run `sudo systemctl enable docker`. The installer turns this on, and `npm start` and `npm run doctor` say when it is off. |
| **Direcciones de los visitantes** | La página **Estado de OneUptime** del Admin Dashboard no indica que varias personas inicien sesión desde una misma dirección. Consulta [Direcciones de los visitantes](#direcciones-de-los-visitantes). |
| **Copias de seguridad** | PostgreSQL se respalda cada día y las copias salen del servidor. Consulta [Copia de seguridad y restauración](#copia-de-seguridad-y-restauración). A restore has been rehearsed: see [Disaster Recovery](/docs/installation/disaster-recovery#rehearse-a-restore). |
| **Correo** | Hay un servidor de correo configurado en **Ajustes > Notificaciones > Correos** del Admin Dashboard, para que OneUptime pueda enviar invitaciones y notificaciones. Consulta [SMTP](/docs/emails/smtp). |
| **Disco** | Se vigila el espacio libre. ClickHouse crece con la telemetría que conservas (consulta [Dimensionamiento y planificación de capacidad](/docs/installation/sizing)); el log de cada contenedor está limitado a 50 MB (3 archivos rotados). Docker's data root is on a disk with room to grow: see [Put OneUptime's data on its own disk](#put-oneuptimes-data-on-its-own-disk). |
| **Actualizaciones** | OneUptime se actualiza al menos una vez por semana. Las versiones salen a menudo. Consulta [Actualizar OneUptime](#actualizar-oneuptime). |
| **Alta disponibilidad** | Si la necesitas, pasa al [chart de Helm](https://artifacthub.io/packages/helm/oneuptime/oneuptime) en Kubernetes. See [Move OneUptime](/docs/installation/move). |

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

PostgreSQL holds everything you configure: monitors, incidents, status pages, users. `npm run backup` dumps it to a file in the `Backups` folder, and `npm start` schedules it every night. The Enterprise Edition can also back up PostgreSQL and ClickHouse on a schedule, to storage you own, from the Admin Dashboard: see [Backups](/docs/installation/backups). [Disaster Recovery](/docs/installation/disaster-recovery) says how much each way of backing up can lose, and how to rehearse a restore.

:::steps
### Dale al script de copia de seguridad la contraseña de la base de datos

Deja `DATABASE_BACKUP_PASSWORD` vacío en `config.env` para reutilizar `DATABASE_PASSWORD` automáticamente (o define una contraseña propia si PostgreSQL es externo).

### Ejecuta la copia de seguridad

```bash
npm run backup
```

It runs Docker directly without `sudo` and writes `Backups/db-<date>T<time>Z-v<version>.backup`, named for when it started, in UTC, and the OneUptime version that made it. After a good backup it deletes the ones made more than `BACKUP_KEEP_DAYS` days before it (14 by default; 0 keeps them all), and it refuses to start when the folder has less room than the last backup's size and a fifth more, rather than fill the disk the database lives on. Back up `config.env` (especially `ENCRYPTION_SECRET`) separately.

Cada ejecución le dice a OneUptime cómo fue, así que Configuración del servidor, en el Admin Dashboard, muestra cuándo terminó la última copia y avisa cuando una copia falló o la última tiene más de una semana. Una ejecución cuyo volcado falló lo dice y termina con un error, para que un trabajo de cron lo note.

### Check the nightly backup

`npm start` schedules `npm run backup` every day at 03:00, this server's time: with a systemd timer, `oneuptime-backup.timer`, when it runs as root, else in `/etc/cron.d/oneuptime-backup`, else in your crontab. Each scheduled run writes what it did to `Backups/backup.log`, and leaves 2 GB free on the disk besides its dump (a tenth of a disk smaller than 20 GB): when there is less room, it makes no dump, and Server Setup says the backup failed for lack of disk space. Where it is a systemd timer, this says when it runs next:

```bash
systemctl list-timers oneuptime-backup.timer
```

In a crontab, `crontab -l` shows it. To back up at another time, set `BACKUP_AT` in `config.env` (such as `BACKUP_AT=01:30`) and run `npm start`. To turn the schedule off, set `BACKUP_SCHEDULE=off` and run `npm start`. `npm run doctor` says when the schedule is missing or out of date, and `npm run doctor -- --fix` puts it back. `npm start` schedules nothing while the Enterprise Edition's scheduled backups are on, or while a cron job of your own runs `npm run backup`. `backup.sh` and `restore.sh` run from their own folder, so `bash /opt/oneuptime/backup.sh` works from any folder.

### Check that a backup restores

A backup that was written is not yet a backup that restores. To check one, run:

```bash
npm run backup -- --verify
```

After the backup, it restores the dump into a scratch PostgreSQL in Docker, with `pg_restore --exit-on-error`, counts its projects, and removes the scratch PostgreSQL. Nothing OneUptime uses changes. When the dump does not restore, the run says why and ends with an error, and the dump is kept. Set `BACKUP_VERIFY=weekly` in `config.env`, and the nightly backup checks its dump once a week, and every night after a check that did not pass.

The check needs free disk space where Docker keeps its data, for a second copy of the database. When there is not enough, or Docker cannot start the scratch PostgreSQL, the check does not run: the run says why and ends with an error, and the backup is kept. Each check tells OneUptime how it went, so Server Setup shows when a backup last restored and how long the restore took. With `BACKUP_VERIFY=weekly` and no check passed in 30 days, Server Setup says the backups are not proven restorable.

### Copia las copias de seguridad fuera del servidor

Una copia de seguridad en el mismo disco que la base de datos no sobrevive a la pérdida de ese disco.

Set `BACKUP_OFFSITE_DESTINATION` in `config.env`, and `npm run backup` copies each backup it makes there, checks that the copy is the backup's size, and deletes the copies there made more than `BACKUP_KEEP_DAYS` days before it, never the one it just made. It copies with rclone, in the `rclone/rclone` Docker image, so there is nothing to install. Left empty, as it ships, the backups stay on this server only. `BACKUP_OFFSITE_DESTINATION` is one of:

- `s3://my-bucket/oneuptime`: a folder in an Amazon S3 bucket. Put the bucket's region in `BACKUP_OFFSITE_REGION` (`us-east-1` when empty), and an access key in `BACKUP_OFFSITE_ACCESS_KEY_ID` and `BACKUP_OFFSITE_SECRET_ACCESS_KEY`, or neither on a server whose instance role may use the bucket.
- The same in storage that speaks S3, such as MinIO, Cloudflare R2, Backblaze B2 or Wasabi, with its address in `BACKUP_OFFSITE_ENDPOINT`, such as `https://<account-id>.r2.cloudflarestorage.com`.
- `sftp://backup@nas.example.com/oneuptime`: a folder on a server you reach over SSH. The path is from the root of that server, so `sftp://backup@nas.example.com/~/oneuptime` is a folder in the home folder of `backup`, and `nas.example.com:2222` connects to port 2222. It signs in with the private key `BACKUP_OFFSITE_SSH_KEY` names, else `~/.ssh/id_ed25519`, `id_ecdsa` or `id_rsa`, and only to a server whose key is in `~/.ssh/known_hosts`: connect to it once with `ssh` to put it there. These are the files of the user that runs the backup; the nightly backup runs as the user that ran `npm start`.
- `/mnt/nas/oneuptime`: a folder on this server, such as a network share mounted there.

```bash title="config.env"
BACKUP_OFFSITE_DESTINATION=s3://my-bucket/oneuptime
BACKUP_OFFSITE_REGION=eu-west-1
BACKUP_OFFSITE_ACCESS_KEY_ID=your-access-key-id
BACKUP_OFFSITE_SECRET_ACCESS_KEY=your-secret-access-key
```

The key, or the SSH account, needs to write, read, list and delete files there. `npm run doctor` does each of these with a test file, and says which failed, so a mistake shows before the night's backup. The keys and the passphrase are never shown, or written to `Backups/backup.log`. Only the PostgreSQL backup is copied: the ClickHouse backups described below are not.

When a copy fails, the backup stays in the `Backups` folder, the run says why and ends with an error, and Server Setup shows the backup as failing: it says the last backup was not copied off the server. Otherwise Server Setup says whether the last backup was copied off the server, or is on this server only.

To copy `config.env` too, with the `ENCRYPTION_SECRET` a restore needs, set `BACKUP_OFFSITE_INCLUDE_CONFIG=true` and a long passphrase in `BACKUP_OFFSITE_PASSPHRASE`. Beside each backup, `config.env` is copied encrypted with that passphrase, as `config-<date>T<time>Z-v<version>.env.enc`. To read it, with OpenSSL 1.1.1 or later, which asks for the passphrase:

```bash
openssl enc -d -aes-256-cbc -md sha256 -pbkdf2 -iter 600000 -in config-<date>T<time>Z-v<version>.env.enc -out config.env
```

Keep the passphrase somewhere other than this server, such as a password manager: without it, the copy of `config.env` cannot be read.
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

`--with-clickhouse` guarda una sola vez cada tabla que contiene filas, no las tablas y vistas que hay sobre ellas, que OneUptime vuelve a crear por sí mismo. Escribe las filas sin comprimir, y rechaza la ejecución cuando la carpeta no tiene espacio para ellas. Ninguna de las dos formas guarda las bóvedas de direcciones y de usuarios de Security Events, que recuerdan quién era una dirección o un usuario solo durante 30 días.

En el destino de una copia nativa, `{BACKUP}` se convierte en el nombre del volcado, así que cada copia tiene su propio lugar: ClickHouse no sobrescribe ninguna copia, por lo que un destino con `{DAY}` falla un mes después, cuando la copia de ese día ya está allí. Una copia `File(...)` necesita espacio en el disco de ClickHouse, y una ejecución se rechaza cuando hay demasiado poco; se elimina junto con su volcado. Una en S3 se queda hasta que las reglas de ciclo de vida del propio bucket la eliminan. Las claves nunca aparecen en una línea de comandos ni en lo que imprime la copia.

When the ClickHouse part of a run fails, the run ends with an error, and Server Setup shows the backup as failing: it says PostgreSQL was backed up but the ClickHouse backup failed.

Para restaurar ClickHouse junto con PostgreSQL, ejecuta `npm run restore -- --with-clickhouse`. Restaura la exportación en una base de datos nueva de ClickHouse y solo después la pone en el lugar de la de OneUptime, que conserva como `oneuptime_old_<time>`, sin sus vistas materializadas. Si un paso falla, la base de datos de ClickHouse queda como estaba. Cuando estés conforme con los datos restaurados, elimina la antigua con el comando que la restauración muestra al final.

Para restaurar en su lugar una copia nativa, ejecuta `npm run restore -- --clickhouse-native-restore`: se restaura de la misma manera. La copia anota dónde quedó, sin sus claves, junto al volcado en `Backups/clickhouse-<date>T<time>Z-v<version>/native-backup.txt`, así que una en S3 se restaura con las claves de `CLICKHOUSE_BACKUP_DESTINATION`. `--with-clickhouse` también la restaura cuando la copia no tiene exportación. Para restaurar una desde otro lugar, indícalo: `npm run restore -- --clickhouse-native-restore="File('clickhouse-2026-12-01T0215Z-v18.3.0/')"`.

To restore PostgreSQL, keep PostgreSQL running and set `DATABASE_RESTORE_*` in `config.env` (leaving `DATABASE_RESTORE_PASSWORD` empty reuses `DATABASE_PASSWORD`). Then run `npm run restore` (or `bash restore.sh`): it restores the newest backup in the `Backups` folder, and before it asks, it shows when that backup was made, how old it is, its size and the version that made it, and lists the five newest. To restore another one, name it: `npm run restore -- db-2026-12-01T0215Z-v18.3.0.backup`, or set `DATABASE_RESTORE_FILENAME` to its name. Backups an older release named `db-<day of the month>.backup` restore the same way. Before it asks, it also checks that `ENCRYPTION_SECRET` is the key the backup was encrypted with, and stops when it is not: set `ENCRYPTION_SECRET` to the value it had on the installation that made the backup, then run it again.

The restore stops OneUptime itself, and starts it again at the end, so leave it running. Before it changes anything, it saves the database as it is to `Backups/before-restore-<date>T<time>Z-v<version>.backup` (`npm run restore -- --no-safety-backup` skips this). It restores the backup into a new database, brings that up to the version of OneUptime installed, and only then puts it in the place of OneUptime's database, which it keeps as `oneuptimedb_old_<time>`. If a step fails, it says which, and OneUptime's database stays as it was. Once you are happy with the restored data, drop the old database with the command the restore prints at the end.

A backup restores onto the version of OneUptime that made it, or a newer one. To go back to an older version, set `APP_TAG` in `config.env` to it and run `npm run update` first, then restore a backup that version made. With PostgreSQL of your own (`DATABASE_RESTORE_HOST`), its user needs the right to create databases (`ALTER USER <user> CREATEDB;`), and has to own OneUptime's database or be a superuser.

> [!CAUTION]
> `restore.sh` replaces the whole database with the backup: whatever changed since the backup was made is gone from OneUptime. It asks before it starts; check the backup and the database name it shows.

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

`npm start` fills a setting that is empty or missing, and keeps a value you set: a setting you empty is sized again at the next start. Con 16 GB o más no fija ninguno, y cada servicio conserva su propio valor predeterminado. Tampoco fija ninguno con la superposición de poca RAM, que ya limita cada contenedor por sí misma. Una instalación anterior a estos ajustes tiene `VALKEY_MAX_MEMORY=2gb` en `config.env`, que `npm start` conserva: cuando indique que los límites suman una parte excesiva de la memoria, vacía ese ajuste.

`npm start` also writes the memory it sized the limits for into `config.env`, as `ONEUPTIME_MEMORY_SIZED_FOR`. When Docker's memory moves by more than 5%, as when you resize the server, it sizes again each limit that still has the value it wrote. With 16 GB or more, and without the scale overlay, it empties them, so each service takes its own default again. It prints each limit it changed. A limit you changed stays as you set it; when it is less than half of what `npm start` would give it, `npm start` says so at every start.

Un servicio de Node.js que necesita más que su límite se detiene con `JavaScript heap out of memory` en sus registros y se reinicia. Si se reinicia una y otra vez, `npm run doctor` indica el ajuste que debes aumentar. ClickHouse rechaza una consulta que lo llevaría por encima de su límite, y un Valkey lleno rechaza escrituras, que los emisores de telemetría reintentan. `probe-2` takes `GLOBAL_PROBE_2_NODE_MAX_HEAP_MB`, which `npm start` leaves to you.

With the scale overlay, `npm start` sizes the limits on every server, 16 GB or more too, and the heaps of the overlay's `worker` and `telemetry-writer` services with them. Its Valkey takes `SCALE_VALKEY_MAX_MEMORY`, 4 GB when empty, instead of `VALKEY_MAX_MEMORY`, and PostgreSQL 1 GB of shared buffers. So the others take smaller shares, a heap once for each replica, and ClickHouse takes what is left of 85% of the memory. No heap gets more than 8096 MB, the images' own default.

| Setting | What it limits | Share of the memory | At least |
| --- | --- | --- | --- |
| `APP_NODE_MAX_HEAP_MB` | The Node.js heap of `app`, in MB | 1/8 | 1536 MB |
| `WORKER_NODE_MAX_HEAP_MB` | The Node.js heap of each `worker`, in MB | 1/28 | 512 MB |
| `CRITICAL_WORKER_NODE_MAX_HEAP_MB` | The Node.js heap of each `critical-worker`, in MB | 1/28 | 512 MB |
| `TELEMETRY_WRITER_NODE_MAX_HEAP_MB` | The Node.js heap of each `telemetry-writer`, in MB | 1/40 | 384 MB |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse, in bytes | The rest of 85% | 1024 MB |
| `GLOBAL_PROBE_1_NODE_MAX_HEAP_MB` | The Node.js heap of `probe-1`, in MB | 1/32 | 384 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | All of `probe-1`: its Node.js process and its synthetic checks' browsers | 1/8 | 2048 MB |
| `INGRESS_NODE_MAX_HEAP_MB` | The Node.js heap of `ingress`, in MB | 1/40 | 384 MB |
| `GLOBAL_RUNNER_NODE_MAX_HEAP_MB` | The Node.js heap of each `global-runner`, in MB | 1/40 | 384 MB |

On a 16 GB server with both tiers at their two replicas, the limits come to 85% of the memory. `probe-1` runs one synthetic check at a time on a 16 GB server, two at once on 32 GB, and four on 64 GB. When `WORKER_REPLICAS` or `TELEMETRY_WRITER_REPLICAS` runs more replicas and takes the limits past nine tenths of the memory, `npm start` names the setting to lower. Take the overlay out on a server of 16 GB or more, and `npm start` empties the limits it wrote.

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

`npm start`, `npm run update` and the other npm scripts add the overlay while `config.env` names it, with a `docker-compose.override.yml` after it when you keep one. `SERVER_PRODUCTS=monitoring-and-status-pages` gives every project the products the overlay is sized for: monitoring, status pages, incidents and on-call. Telemetry ingestion stays off with the overlay, whatever `SERVER_PRODUCTS` says.

Where Docker has less than 8 GB, the installer asks whether to run this profile, and so does `npm start` in a terminal: the answer goes in `config.env`, and `ONEUPTIME_COMPOSE_OVERLAY=none` keeps a no, so neither asks again. To run the full stack, set `ONEUPTIME_COMPOSE_OVERLAY=none`, and `SERVER_PRODUCTS` to the products you want, then run `npm start`. A `config.env` that names the overlay in `COMPOSE_FILE`, as this guide used to say, keeps working.

### Superposición de escala y perfiles opcionales (servidores de 16+ GB)

Superpón `docker-compose.scale.yml` para elevar los límites de memoria de PostgreSQL, ClickHouse y Valkey y aislar opcionalmente capas dedicadas de `worker`, `telemetry-writer` y `pgbouncer` mediante perfiles de Docker Compose:

```ini title="config.env"
COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml
COMPOSE_PROFILES=worker,telemetry-writer,pgbouncer
DISABLE_QUEUE_WORKERS=true
TELEMETRY_WRITER_URL=http://telemetry-writer:3002
DATABASE_HOST=pgbouncer
DATABASE_PORT=6432
```

Put these in `config.env`, keeping only the profiles you use and their settings from the table below, then run `npm start`. `npm start` and `npm run update` run Compose with `config.env`, so both keep the overlay and its profiles. `COMPOSE_PROFILES` lists every profile you use: with the bundled ClamAV, `COMPOSE_PROFILES=clamav,worker`. They keep a `docker-compose.override.yml` too: Compose reads it by itself only while `COMPOSE_FILE` is unset, so they add it after the files `COMPOSE_FILE` names.

| Perfil | Qué añade | Ajustes correspondientes en `config.env` |
| --- | --- | --- |
| `worker` | Workers de cola BullMQ dedicados (`WORKER_REPLICAS`, por defecto `2`). | Define `DISABLE_QUEUE_WORKERS=true` para que `app` solo atienda API/UI/ingesta. |
| `telemetry-writer` | Capa de escritura fan-in de tamaño fijo para ClickHouse (`TELEMETRY_WRITER_REPLICAS`, por defecto `2`). | Define `TELEMETRY_WRITER_URL=http://telemetry-writer:3002`. |
| `pgbouncer` | Agrupador de conexiones transaccionales PgBouncer en el puerto interno `6432`. | Define `DATABASE_HOST=pgbouncer` y `DATABASE_PORT=6432`. |

`npm start` stops before it starts anything while `config.env` hands work to a tier that would not run, and says what to add: `DISABLE_QUEUE_WORKERS=true` with no `worker` service would leave the queues to nobody, so no notification would be sent and no scheduled job run. When a tier runs on another server, such as workers that share this server's Valkey, name it in `config.env`, as in `ONEUPTIME_TIERS_ON_OTHER_HOSTS=worker`.

Los contenedores `worker` solo inician los workers de cola (`APP_ROLE=worker`), y los contenedores `telemetry-writer` solo los endpoints de telemetría (`APP_ROLE=telemetry-writer`): ninguno sirve la API, la interfaz ni la documentación, ni escucha OTLP por gRPC ni MQTT. Para que uno inicie también la API, la interfaz y la documentación, define `WORKER_APP_ROLE=all` o `TELEMETRY_WRITER_APP_ROLE=all` en `config.env`.

With the overlay, `npm start` sizes each service's memory limit to the server, the heaps of `worker` and `telemetry-writer` included, as the memory limits section above says.

You can also fine-tune datastore limits directly in `config.env` via `POSTGRES_SHARED_BUFFERS`, `POSTGRES_EFFECTIVE_CACHE_SIZE`, `POSTGRES_MAX_CONNECTIONS`, `POSTGRES_WORK_MEM`, `POSTGRES_MAINTENANCE_WORK_MEM`, `POSTGRES_AUTOVACUUM_WORK_MEM`, `POSTGRES_AUTOVACUUM_MAX_WORKERS`, `CLICKHOUSE_MAX_CONCURRENT_QUERIES`, `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO`, `CLICKHOUSE_MARK_CACHE_SIZE`, `CLICKHOUSE_INDEX_MARK_CACHE_SIZE`, and Valkey's memory: under this overlay that is `SCALE_VALKEY_MAX_MEMORY` (`4gb` when empty), not `VALKEY_MAX_MEMORY`.

To keep the overlay and its profiles on through `npm start` and `npm run update`, set them in `config.env`: `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml`, and `COMPOSE_PROFILES` with the profiles you run, such as `worker,pgbouncer`. `config.example.env` lists every setting the overlay reads.

## Put OneUptime's data on its own disk

PostgreSQL, ClickHouse, Valkey and ClamAV keep their data in Docker volumes, under Docker's data root: `/var/lib/docker` unless you moved it. On most cloud servers that is on the small system disk, even when a larger disk is attached for data, so OneUptime fills the system disk and leaves the larger one empty. `npm start` warns when Docker's data root is on a disk under 100 GB while a larger one is mounted, and `npm start` and `npm run doctor` warn when less than a fifth of its disk is free. To see where Docker keeps its data, and how much room that disk has:

```bash
df -h "$(docker info --format '{{.DockerRootDir}}')"
```

These steps move Docker's data root, and OneUptime's data with it, to a disk mounted at `/data`: put your disk's mount point in its place. OneUptime is down from the first step until it starts again, and the copy takes longer the more data there is. If Docker uses the containerd image store, images stay in `/var/lib/containerd`, on the system disk: OneUptime's data moves all the same. On a new server there is nothing to copy: before the first `npm start`, set `data-root` as the third step says, then run `sudo systemctl restart docker`.

:::steps
### Stop OneUptime and Docker

In the `oneuptime` folder:

```bash
npm stop
sudo systemctl stop docker docker.socket
```

### Copy Docker's data to the disk

```bash
sudo mkdir -p /data/docker
sudo rsync -aHAX --numeric-ids /var/lib/docker/ /data/docker/
sudo mv /var/lib/docker /var/lib/docker.old
```

`rsync` keeps each file's owner and permissions: install it first if the server lacks it. The old data root stays, renamed, until OneUptime runs from the new one.

### Point Docker at it

Set `data-root` in `/etc/docker/daemon.json`. If the file is not there, create it with this:

```json title="/etc/docker/daemon.json"
{
  "data-root": "/data/docker"
}
```

If it is, add the `data-root` line inside its braces, with a comma between it and the line before it.

### Start Docker and OneUptime

```bash
sudo systemctl start docker
docker info --format '{{.DockerRootDir}}'
npm start
```

The second command prints `/data/docker`. If Docker or OneUptime does not start, put things back as they were: run `sudo systemctl stop docker docker.socket`, take the `data-root` line out of `/etc/docker/daemon.json`, run `sudo mv /var/lib/docker.old /var/lib/docker` and `sudo systemctl start docker`, then `npm start`.

### Delete the old copy

Once OneUptime shows your monitors, incidents and telemetry as before:

```bash
sudo rm -rf /var/lib/docker.old
```
:::

### Grow the disk

When the disk Docker keeps its data on fills, a cloud server can grow it in place while OneUptime runs. Enlarge the disk in your provider's console, then grow its partition and its file system on the server. To see which they are:

```bash
df -hT "$(docker info --format '{{.DockerRootDir}}')"
lsblk
```

For an ext4 file system on partition 1 of `/dev/nvme0n1`:

```bash
sudo growpart /dev/nvme0n1 1
sudo resize2fs /dev/nvme0n1p1
```

For XFS, grow the file system with `sudo xfs_growfs` and its mount point instead, such as `sudo xfs_growfs /`. A disk with no partitions needs only its file system grown. With LVM, grow the partition, then the physical volume and the logical volume with its file system, such as `sudo pvresize /dev/sda2` and `sudo lvextend -r -l +100%FREE /dev/mapper/rl-root`. `growpart` comes with the `cloud-guest-utils` package (`cloud-utils-growpart` on RHEL-based systems).

## Actualizar OneUptime

Haz primero una copia de seguridad y después ejecuta:

```bash
git checkout release
npm run update
```

`npm run update` añade a tu `config.env` los ajustes nuevos de `config.example.env` (tus propios valores se mantienen), descarga las imágenes nuevas y reinicia OneUptime. Igual que `npm start`, termina con **OneUptime is up!**

Al reiniciarse, Docker da a la aplicación un minuto para detenerse. La aplicación lo usa para terminar los trabajos en segundo plano que está ejecutando y para guardar los datos que tiene en memoria. Un trabajo que sigue en ejecución cerca del final de ese minuto se detiene, y la cola lo vuelve a iniciar al cabo de unos minutos.

Antes de descargar, `npm run update` comprueba que el disco donde Docker guarda sus imágenes tiene espacio para las nuevas: más o menos lo que ocupan las imágenes de OneUptime que se ejecutan ahora, y 2 GB más para las bases de datos. Si hay menos, se detiene antes de cambiar nada y dice cuánto liberar; `ONEUPTIME_SKIP_DISK_CHECK=true npm run update` actualiza de todos modos. Cuando la nueva versión ya está en marcha, elimina las imágenes de versiones anteriores que ningún contenedor usa, para que no llenen el disco actualización tras actualización. Solo elimina imágenes de OneUptime y las que ejecutó esta instalación, nunca una imagen que use un contenedor y nunca un volumen. Para conservarlas, ejecuta `npm run update -- --keep-old-images` o define `ONEUPTIME_KEEP_OLD_IMAGES=true` en `config.env`. `npm run cleanup` las elimina siempre que lo ejecutes.

Pasar a una versión mayor nueva (de la 13 a la 14, por ejemplo) puede requerir más: lee [Actualizar a una nueva versión de OneUptime](/docs/installation/upgrading) antes de empezar.

`APP_TAG=release` en `config.env` descarga siempre la última versión de la Community Edition. Para quedarte en una versión, define `APP_TAG` con su número, por ejemplo `14.0.22`. Para la Enterprise Edition, las etiquetas son `enterprise-release` y `enterprise-14.0.22`.

To follow the stable channel instead, set `APP_TAG=stable` (`enterprise-stable` for the Enterprise Edition) and run `npm run update`: this folder then follows the `stable` branch, which holds the newest release that has been out for a week with no fix release. [Release channels](/docs/installation/upgrading#release-channels) says more.

To move to one release and stay on it, run `ONEUPTIME_UPDATE_TO=18.3.0 npm run update`: it checks out that release's files and sets `APP_TAG` to it, so the release's images run with its own files. `npm run update` stops before it changes anything when the update would skip a major version, and prints this command for each major version in turn.

A setting still at a default a later release changed on purpose is no value of yours: `npm run update` sets the new default, or says what changed where the new default changes what OneUptime does, as [Settings whose default changed](/docs/installation/upgrading#settings-whose-default-changed) lists. `ONEUPTIME_KEEP_OLD_DEFAULTS` in `config.env` keeps the settings it names.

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

Muestra lo que está mal, lo más grave primero, cada línea con la solución exacta, y termina con **Everything looks right.** o con el número de cosas que arreglar. Comprueba cada contenedor y muestra las últimas líneas del registro de los que no están en marcha, `config.env`, que `HOST` llega a este servidor y que un proxy delante de él transmite el nombre de host y `X-Forwarded-Proto`, el certificado cuando `PROVISION_SSL` está activado y el espacio libre en disco. También pregunta a OneUptime qué ve de sí mismo: PostgreSQL, ClickHouse y Valkey, las migraciones, las colas, la versión y los pasos de configuración del servidor, como el correo y las sondas. Las líneas marcadas con • son útiles de saber, pero no son un fallo, y no se cuentan: qué productos están desactivados en este servidor y dónde se eligió. Un nombre de `SERVER_PRODUCTS` que OneUptime no conoce se marca con ! para que lo revises. `npm start` termina con las mismas comprobaciones y solo dice lo que necesita atención. The doctor also warns when Docker does not start at boot, so OneUptime would not come back after a reboot, and marks with • a server where it cannot tell.

When a start fails, because Docker Compose could not start a container or OneUptime did not answer in time, `npm start` runs the doctor before it stops: the last thing on screen is what is wrong, with the fix. It still ends with an error, so a script that runs `npm start` stops too. `npm run update` ends with `npm start`, so the same goes for an update.

When OneUptime is not ready, the doctor asks the app what it sees of itself from inside its container, so the answer does not depend on the ingress. When the app is not running, it checks each database from its own container instead: whether PostgreSQL accepts the `DATABASE_PASSWORD` in `config.env`, and if not why, whether Valkey answers and how full it is, and whether ClickHouse answers.

Free disk is checked where Docker keeps its images and, from inside each database's container, on the disk its volume is on, so a volume on another disk and Docker Desktop's virtual machine are checked too. When a disk is nearly full, the fix is `npm run cleanup`, which removes the images of earlier OneUptime releases that no container uses, and never a volume.

Para ver además los errores recientes de cada servicio, cada uno con el nombre del servicio:

```bash
npm run doctor -- --logs
```

It shows the errors of the last hour, each with its time. To read further back, add how far, such as `--since 6h` or `--since 2d`, or a date, such as `--since 2026-12-01`. An error message in OneUptime that gives a reference names the command that finds it, with the reference filled in. It prints each line that names the reference, with the lines its service logged just before and after, from the last 24 hours unless `--since` says otherwise:

```bash
npm run doctor -- --logs --reference 1a2b3c4d
```

To let the doctor make the fixes it safely can, run it with `--fix`:

```bash
npm run doctor -- --fix
```

It first fixes `config.env` as `npm start` would: a key or datastore password still at the placeholder from `config.example.env` gets a random value of its own. It keeps the old file as `config.env.bak-<date>-<time>` and writes the new one whole or not at all, so a full disk never leaves it half written. After its checks it names each other fix it can make, with its command, and makes it only when you answer yes:

- start a service that stopped, or has no container;
- recreate the services that use a value it changed in `config.env`;
- point the bundled probes at the ingress, when they call a port it is not published on;
- when a disk is nearly full, remove the images of earlier OneUptime versions that no container uses.

In a script, `npm run doctor -- --fix --yes` makes them all without asking. `--fix` never changes `DATABASE_PASSWORD`, `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, `HOST`, `PROVISION_SSL` or `SERVER_PRODUCTS`, never removes a volume or any data, never runs, skips or undoes a migration, never moves OneUptime to an older version, and never switches to or from the low-RAM override. For those it says what to do.

Termina con el código `1` cuando hay que arreglar algo marcado con ✗, para que un script pueda ejecutarlo. El Admin Dashboard muestra lo que OneUptime ve de sí mismo en la parte superior de **Estado de OneUptime**, y en Kubernetes lo muestra `HelmChart/Public/diagnose.sh`, que además comprueba la dirección que abre la gente y su certificado.

OneUptime's background jobs check what it sees of itself every 5 minutes, and keep what they find for 90 days. **Estado de OneUptime** shows the last check, with since when each problem has been there and what cleared in the last 24 hours, and its History page shows the last 30 days: when each problem began, when it cleared, and each day's share of checks that found nothing to fix. The History also shows what changed on the server: each `app` or `worker` process that started, with the version it runs, each version change, each migration run, and each save of the server settings, with the names of the settings and who saved them, never their values. A problem that began within 2 hours after a version change, a settings change or a migration run is shown with it. If the last check is more than 15 minutes old, both pages say so: check that the `app` service, or the `worker` service of the scale overlay, is running. Re-check on the page, `npm run doctor` and `diagnose.sh` always check right away.

Al arrancar, la aplicación espera a PostgreSQL, Valkey y ClickHouse hasta que cada uno responde, en lugar de reiniciarse. Cada vez que lo vuelve a intentar, su registro dice a cuál espera, por qué y qué revisar. El doctor muestra la misma causa:

```text
Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 20 s.
```

Corrige lo que indica la línea y luego ejecuta `npm start`. Para que la aplicación se detenga pasado un tiempo, define `DATASTORE_BOOT_WAIT_TIMEOUT_MS` en `config.env` con ese tiempo en milisegundos.

Un error que el código de la aplicación no captura detiene la aplicación, y Docker la vuelve a iniciar: la aplicación no puede saber qué dejó a medias el error. Antes de detenerse, se toma hasta 10 segundos para terminar lo que pueda. Su registro tiene entonces una línea que empieza por `Uncaught exception` y dice en qué parte del código ocurrió el error. `npm run doctor -- --logs` la muestra. Para que la aplicación siga en marcha tras un error así, define `EXIT_ON_UNCAUGHT_EXCEPTION=false` en `config.env`.

### Read it from a script

For a script, a scheduled check or a support ticket, the doctor prints its run as one JSON document, and exits with the code it exits with without it:

```bash
npm run --silent doctor -- --json
```

`--silent` keeps npm's own first lines out of the output. The document follows `Scripts/Install/DoctorReport.schema.json` in the `oneuptime` folder:

| Field | What it holds |
| --- | --- |
| `schemaVersion` | `1`. |
| `tool` | `npm-run-doctor`, `diagnose-sh` for `diagnose.sh` on Kubernetes, or `quickstart-doctor` for the standalone quickstart's doctor. |
| `version` | The version OneUptime said it runs, or `null` when it did not answer. |
| `checkedAt` | When the doctor ran, in UTC. |
| `target` | What it checked: `kind` (`docker-compose`, `docker-compose-quickstart` or `kubernetes`), with the folder and `HOST`, or the context, namespace, release and host. |
| `findings` | Each finding: its `id`, its `level` (`fix`, `warn`, `note` or `ok`), its `source` (`server` for what OneUptime found of itself, `host` for the doctor's own checks), its `component`, its `title`, its `fix` (or `null`) and its `details`. |
| `skipped` | Each check that could not run, with why: its `id`, `source`, `component`, `title` and `fix`. |
| `summary` | The line the doctor ends with. |
| `exitCode` | `0`, `1` or `2`: the code it exits with. |

Each finding's `id`, such as `disk-low` or `setup-email`, stays the same from version to version, whatever its words say, so match on it, never on `title`. OneUptime's own findings keep the id OneUptime gives them. While `schemaVersion` is `1`, fields and ids may be added, and none is renamed or removed.

For a cron job that should mail only when something is wrong:

```bash
npm run --silent doctor -- --quiet
```

It prints nothing when all is well, and otherwise what needs attention, worst first, each with its fix. `--fix` does not run with `--json` or `--quiet`, as it asks before each fix. On Kubernetes, `diagnose.sh --json` and `diagnose.sh --quiet` do the same, and on the standalone quickstart its doctor does, with `-T` so Docker Compose gives it no terminal: `docker compose -f compose.quickstart.yml run --rm -T doctor --json`.

## Watch OneUptime from outside

OneUptime tells its master admins when its email, its probes or its databases fail, but it tells them from inside. When the server stops, or PostgreSQL, Valkey or the background workers do, nothing inside it can tell anyone. So watch it from somewhere else too: from OneUptime Cloud, from a second OneUptime, or from any uptime service.

### Send a heartbeat

A heartbeat is a request OneUptime sends every minute while it is well: PostgreSQL, ClickHouse and Valkey answer, and a server takes its background jobs. When any of them stops, so do the requests, and whoever watches them is told.

1. On OneUptime Cloud or another OneUptime, [create an Incoming Request monitor](/docs/monitor/incoming-request-monitor#creating-an-incoming-request-monitor) that goes offline when no request comes in, as in [Alert when pings stop](/docs/monitor/incoming-request-monitor#mark-as-offline-if-no-heartbeat-in-10-minutes-a-dead-mans-switch). Copy its heartbeat URL.
2. Put the URL in `config.env`:

   ```bash title="config.env"
   SELF_HEARTBEAT_URL=https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
   ```

3. Run `npm start`.

On the standalone quickstart, put the same line in the `.env` file beside `compose.quickstart.yml`, and run `docker compose -f compose.quickstart.yml up -d` again.

Each request is a POST of the OneUptime version the server runs, and nothing else. The top of **OneUptime Health** in the Admin Dashboard shows when the last one was sent and what the URL answered. With `SELF_HEARTBEAT_URL` empty, OneUptime sends none.

The requests carry no secret header, so create the monitor in a project that does not [require a secret on every request](/docs/monitor/incoming-request-monitor#require-a-secret-on-every-request): one that does answers them `401`.

### Check its address

`https://<HOST>/status/health` answers `200` while nothing on **OneUptime Health** needs fixing, and `503` while something does, or while OneUptime cannot tell. It needs no sign-in, so it says no more than `ok`, `degraded` or `unknown`. Point an HTTP monitor at it. To watch one part at a time:

| Address | Answers `200` while |
| --- | --- |
| `/status/health` | Nothing on **OneUptime Health** needs fixing. |
| `/status/ready` | The app is ready, and reaches PostgreSQL and Valkey. |
| `/status/database` | PostgreSQL answers. |
| `/status/global-cache` | Valkey answers. |
| `/status/analytics-database` | ClickHouse answers. |

An address answers only while the server does: when the whole server is down, only the heartbeat's silence says so. Use both.

OneUptime's background jobs check what it sees of itself every 5 minutes, and keep what they find for 90 days. **OneUptime Health** shows the last check, with since when each problem has been there and what cleared in the last 24 hours, and its History page shows the last 30 days: when each problem began, when it cleared, and each day's share of checks that found nothing to fix. The History also shows what changed on the server: each `app` or `worker` process that started, with the version it runs, each version change, each migration run, and each save of the server settings, with the names of the settings and who saved them, never their values. A problem that began within 2 hours after a version change, a settings change or a migration run is shown with it. If the last check is more than 15 minutes old, both pages say so: check that the `app` service, or the `worker` service of the scale overlay, is running. Re-check on the page, `npm run doctor` and `diagnose.sh` always check right away.

As it starts, the app waits for PostgreSQL, Valkey and ClickHouse until each one answers, instead of restarting. Each time it tries again, its log says which one it waits for, why, and what to check. The doctor shows the same cause:

```text
Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 20 s.
```

Fix what the line names, then run `npm start`. To have the app stop after a time instead, set `DATASTORE_BOOT_WAIT_TIMEOUT_MS` in `config.env` to that time in milliseconds.

An error that the app's code does not catch stops the app, and Docker starts it again: the app cannot know what the error left half done. Before it stops, it takes up to 10 seconds to finish what it can. Its log then has a line that starts with `Uncaught exception` and says where in the code the error happened. `npm run doctor -- --logs` shows it. To keep the app running after such an error instead, set `EXIT_ON_UNCAUGHT_EXCEPTION=false` in `config.env`.

## Solución de problemas

Empieza por `npm run doctor`: nombra la mayoría de los problemas de abajo, con su solución.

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
`npm start` runs the doctor when it ends this way, and prints what it finds below the message: the service that is not ready, the last lines of its log, and the fix. To run it again, in the `oneuptime` folder:

```bash
npm run doctor
```

La comprobación con la que termina `npm start` se rindió antes de que OneUptime respondiera. El primer arranque puede tardar más de lo que espera la comprobación, mientras se descargan las imágenes y se crean las bases de datos. Mira qué se está ejecutando y lee los logs:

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

Cuando falla un pedido, la aplicación registra un error que empieza por `CoreSSL:EnsurePrimaryHostCertificate`, seguido del motivo:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
```
:::

:::details La sonda incluida aparece como Desconectado después de mover el puerto del ingress
El Admin Dashboard muestra la sonda en **Ajustes > Compartido con todos los proyectos > Sondas globales**. Llega a OneUptime en `GLOBAL_PROBE_1_ONEUPTIME_URL`, que de forma predeterminada es `http://localhost` (puerto 80). `npm start` la mueve al puerto del ingress mientras apunte a `localhost`. Si la definiste con otra dirección, o iniciaste OneUptime con la Docker CLI, defínela con el nuevo puerto del ingress, por ejemplo `http://localhost:8080`, y reinicia OneUptime.
:::

:::details You need one service's DEBUG lines
In the Admin Dashboard, open **Estado de OneUptime > Registros de diagnóstico** and raise the log level of one service: the app, the worker, the telemetry writer, the global probes or the global Runner. Choose a level and for how long: 15 minutes, 1 hour or 4 hours. Nothing restarts, so what you are debugging stays as it is. The app, the worker and the telemetry writer log at that level within 10 seconds; the bundled probes and the global Runner do from their next check-in, within a minute. Each goes back to `LOG_LEVEL` by itself when the time is up, or when you choose **Back to LOG_LEVEL now**. **Registros de la instancia** records who raised which level, and when it went back. DEBUG lines can hold sensitive data, so raise the level only as long as you need it.

To keep one service at a level of its own, set its variable in `config.env` and run `npm start`: `APP_LOG_LEVEL`, `GLOBAL_PROBE_1_LOG_LEVEL`, `GLOBAL_PROBE_2_LOG_LEVEL` or `GLOBAL_RUNNER_LOG_LEVEL`, and with `docker-compose.scale.yml`, `WORKER_LOG_LEVEL` and `TELEMETRY_WRITER_LOG_LEVEL`. Empty, each follows `LOG_LEVEL`.
:::

:::details An error message gives a reference
The reference, such as `1a2b3c4d`, is the start of the id of the request that failed, and OneUptime's answer to that request names the whole id in its `X-Request-Id` header. The ingress and the app both write the id on their lines of the request: the ingress at the end of its access line, as `req=` and the id, and the app after the time and level of each line it writes while answering, as `[ref 1a2b3c4d]`. The app writes an error with its stack, on a line of its own that names the reference, so a search of both logs for the reference shows what failed and where:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app ingress | grep -i -A 20 1a2b3c4d
```

With `LOG_FORMAT=json`, each of the app's lines holds the reference in its `reference` field, and the whole id in `requestId`.

A proxy in front of OneUptime can send an id of its own in `X-Request-Id`, so that its logs name the same request. OneUptime keeps an id that starts with eight hexadecimal digits and goes on with up to 120 letters, digits, dots, dashes, underscores or colons, such as a UUID, and replaces any other id with one of its own.
:::

## Próximos pasos

:::cards
- [Terminar de configurar el servidor](/docs/installation/self-hosting-guide#terminar-de-configurar-el-servidor): El correo, luego los SMS y las llamadas, cada uno con una prueba.
- [Inicio rápido](/docs/introduction/quickstart): Tu primer monitor, tu primera política de guardia y tu primera página de estado.
- [Actualizar a una nueva versión de OneUptime](/docs/installation/upgrading): Lo que cada versión mayor necesita de ti.
- [Arquitectura autoalojada](/docs/self-hosted/architecture): Cómo encajan los componentes.
:::
