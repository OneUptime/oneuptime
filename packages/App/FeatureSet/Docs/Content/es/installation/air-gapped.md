# Instalación aislada (air-gapped)

Instala OneUptime en un clúster de Kubernetes que no tiene ruta hacia internet, o en un servidor propio con [Docker Compose](#docker-compose). Pasas a la red aislada las imágenes de una versión y su chart de Helm firmado, apuntas el chart a tu propio registro y activas sin conexión la licencia de la Edición Enterprise. Las imágenes y el chart son los mismos que los de cualquier otra instalación: no hay una edición aislada aparte.

:::cards
- [Pasar la versión a la red aislada](#pasar-la-versión-a-la-red-aislada): Un script guarda cada imagen y el chart, y los carga en tu registro.
- [Instalar desde tu registro](#instalar-desde-tu-registro): Los valores que apuntan el chart hacia dentro.
- [Activar la licencia de la Edición Enterprise sin conexión](#activar-la-licencia-de-la-edición-enterprise-sin-conexión): Un token firmado, que se verifica dentro de la instalación.
- [Lo que aún sale de la red](#lo-que-aún-sale-de-la-red): Cada conexión que queda, y qué usar en su lugar.
- [Docker Compose](#docker-compose): Instala y actualiza un único servidor desde un paquete, o desde tu propio registro.
:::

## Antes de empezar

- **Una máquina conectada** que llegue a internet, con [Helm 3](https://helm.sh/docs/intro/install/) y una de las herramientas `crane`, `skopeo` o `docker` para copiar imágenes.
- **Un registro dentro de la red aislada** del que tu clúster descargue las imágenes, y un pull secret de Kubernetes para él si pide credenciales.
- **Una máquina dentro de la red aislada** que llegue a ese registro, con la misma herramienta de imágenes, y `helm` y `kubectl` para el clúster.

## Pasar la versión a la red aislada

:::steps
### Descargar el script

En la máquina conectada, descarga el script que sirve cualquier OneUptime, incluido OneUptime Cloud:

```bash
curl -fsSL https://oneuptime.com/install/air-gapped -o air-gap.sh
```

### Ver lo que ejecuta la versión

```bash
bash air-gap.sh images --version 14.0.102
```

Descarga el chart de la versión e imprime cada imagen que ejecuta: las de OneUptime, y las imágenes de PostgreSQL, ClickHouse y Valkey que despliega el chart. Añade `--values values.yaml` para que también se listen las imágenes de todo lo que activen tus valores, como PgBouncer, vLLM o los operadores de bases de datos, y `--edition enterprise` para la Edición Enterprise.

### Comprobar las firmas

Mientras aún puedas llegar a Sigstore, comprueba que cada imagen y el chart son los que publicó OneUptime: consulta [Seguridad de la cadena de suministro](/docs/self-hosted/supply-chain-security).

### Guardar el paquete

```bash
bash air-gap.sh save --version 14.0.102 --values values.yaml
```

Escribe la carpeta `oneuptime-air-gap-14.0.102`: cada imagen como un archivo, el chart con su firma, `diagnose.sh`, que comprueba la instalación una vez en marcha, y `SHA256SUMS`, una suma de comprobación de cada archivo. Guarda las imágenes `linux/amd64`; añade `--platform linux/arm64` para un clúster Arm.

### Pasar la carpeta al otro lado

Copia la carpeta entera a la red aislada, como lo permita tu red. Nada de lo que contiene necesita internet al otro lado.

### Subir el paquete a tu registro

En la máquina dentro de la red aislada:

```bash
bash air-gap.sh push --bundle oneuptime-air-gap-14.0.102 --registry registry.example.com
```

Primero comprueba cada archivo con `SHA256SUMS` y se detiene, sin subir nada, si alguno no coincide. Después sube cada imagen a tu registro con el mismo nombre y la misma etiqueta, e imprime los valores que apuntan el chart a él. Añade `--insecure` si `crane` o `skopeo` deben llegar a un registro con un certificado en el que no confían.
:::

## Instalar desde tu registro

Estos valores llevan cada imagen a tu registro con un solo ajuste, `global.imageRegistry`, y desactivan cada conexión que OneUptime hace por su cuenta:

```yaml title="values.yaml"
global:
  imageRegistry: registry.example.com
image:
  tag: "14.0.102"
imagePullSecrets:
  - name: internal-registry
updateCheck:
  disabled: true
instanceCheckIn:
  disabled: true
dnsConfig:
  nameservers: []
probes:
  one:
    allowPrivateNetworkMonitors: true
    internetAccessCheckEnabled: false
webhooks:
  allowPrivateNetwork: true
```

| Ajuste | Qué hace |
| --- | --- |
| `global.imageRegistry` | Toma de tu registro las imágenes de OneUptime (entre ellas la del Runner, que también ejecutan los Jobs de kubectl del chart) y las imágenes de PostgreSQL, ClickHouse, Valkey, PgBouncer y vLLM, con los nombres que usó `air-gap.sh push`. |
| `image.tag` | Fija la versión que pasaste a la red aislada. |
| `imagePullSecrets` | Da a cada pod que ejecuta el chart el pull secret de tu registro. |
| `updateCheck.disabled` | Detiene la comprobación diaria de nuevas versiones y avisos de seguridad contra la API de GitHub. Consulta [Comprobaciones de actualizaciones y seguridad](/docs/self-hosted/update-checks). |
| `instanceCheckIn.disabled` | Detiene el check-in diario con `oneuptime.com`, y la oferta del formulario de registro de recibir de él correos sobre nuevas versiones. |
| `dnsConfig.nameservers` | Deja fuera los resolutores públicos a los que recurren las sondas, para que cada consulta se quede en tu propio DNS. |
| `probes.one.internetAccessCheckEnabled` | Evita que la sonda pregunte a sitios conocidos, como `google.com`, si sigue llegando a internet: informa de cada comprobación fallida tal cual. En una [sonda personalizada](/docs/probe/custom-probe) dentro de la red aislada, establece `PROBE_INTERNET_ACCESS_CHECK_ENABLED=false`. |
| `probes.one.allowPrivateNetworkMonitors`, `webhooks.allowPrivateNetwork` | Permite que los monitores y los webhooks lleguen a direcciones privadas, como lo son todas dentro de la red aislada. Consulta [Acceso a red privada](/docs/self-hosted/private-network-access). |

Para la Edición Enterprise, añade `type: enterprise-edition` bajo `image`. Después instala desde el chart del paquete:

```bash
helm install oneuptime oneuptime-air-gap-14.0.102/chart/oneuptime-14.0.102.tgz \
  --namespace oneuptime --create-namespace -f values.yaml
```

> [!NOTE]
> `global.imageRegistry` deja como está una imagen cuyo nombre ya incluye un registro, como `ghcr.io/cloudnative-pg/postgresql` de CloudNativePG. `air-gap.sh push` lista esas imágenes: define el valor que nombra cada una, como `postgresOperator.cnpg.imageName`, con su copia en tu registro. Los operadores que puede instalar el chart (KEDA, CloudNativePG y el operador de ClickHouse de Altinity) toman su registro de sus propios valores.

## Activar la licencia de la Edición Enterprise sin conexión

Una instalación de la Edición Enterprise sin ruta hacia fuera se activa con un token de licencia firmado en lugar de una clave de licencia. Un administrador maestro lee el **ID de instancia** en **Admin Dashboard > Ajustes > Licencia**, y OneUptime emite un token para esa instancia. La instalación verifica el token con las claves de firma incluidas en la versión y nunca contacta con OneUptime. Consulta [Activación sin conexión](/docs/self-hosted/enterprise#activación-sin-conexión-instalaciones-aisladas-de-la-red).

## Actualizar

Las actualizaciones siguen el mismo camino. Guarda el paquete de la versión siguiente con `air-gap.sh save --version`, pásalo a la red aislada, súbelo, cambia `image.tag` y lee las notas de esa versión en [Actualización](/docs/installation/upgrading) antes de ejecutar `helm upgrade` con el chart nuevo. El chart ejecuta las migraciones de la base de datos en un Job propio, dentro de tu clúster.

## Docker Compose

Un servidor que ejecuta OneUptime con [Docker Compose](/docs/installation/docker-compose) recibe cada versión en un paquete propio: cada imagen que ejecutan sus archivos de Compose, entre ellas las de las bases de datos y las de las copias de seguridad, y los archivos de la versión, que ejecutan `npm start` y `npm run update`. El mismo script lo guarda en la máquina conectada y lo carga en el servidor. En la máquina conectada necesita git y una herramienta de imágenes, no Helm; el servidor necesita lo mismo que toda instalación con Docker Compose: Docker con Docker Compose, git y Node.js.

:::steps
### Guardar la versión

En la máquina conectada:

```bash
bash air-gap.sh save --compose --version 14.0.102
```

Escribe la carpeta `oneuptime-air-gap-14.0.102`: cada imagen como un archivo, los archivos de la versión como un repositorio git que contiene solo esa versión, y `SHA256SUMS`. Añade `--edition enterprise` para la Edición Enterprise, y `--platform linux/arm64` para un servidor Arm. `--source` toma los archivos de la versión de tu propia copia del repositorio de OneUptime en lugar de GitHub.

### Pasarla al otro lado

Copia la carpeta entera al servidor, como lo permita tu red.

### Instalarla

En el servidor:

```bash
bash air-gap.sh load --bundle oneuptime-air-gap-14.0.102 --install oneuptime
```

Primero comprueba cada archivo con `SHA256SUMS`, y se detiene, sin cambiar nada, si alguno no coincide. Después carga cada imagen en Docker con el nombre con el que la ejecutan los archivos de Compose, extrae los archivos de la versión en la nueva carpeta `oneuptime` y escribe su `config.env`, con `APP_TAG` en la versión. Define ahí `HOST` y los ajustes de abajo, y después inicia OneUptime: `cd oneuptime && npm start`.
:::

Estos ajustes de `config.env` desactivan cada conexión que OneUptime hace por su cuenta, como lo hacen los valores del chart de arriba:

```bash title="config.env"
DISABLE_UPDATE_CHECK=true
DISABLE_INSTANCE_CHECK_IN=true
GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false
PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true
ALLOW_PRIVATE_NETWORK_WEBHOOKS=true
```

Las conexiones que quedan son las de [Lo que aún sale de la red](#lo-que-aún-sale-de-la-red). Sus ajustes también están en `config.env`: `DISABLE_MCP_OAUTH_CLIENT_ID_METADATA_DOCUMENTS=true` para el inicio de sesión de MCP, `GLOBAL_PROBE_1_CERTIFICATE_REVOCATION_CHECK_ENABLED=false` para las comprobaciones de revocación de certificados, y `CLAMAV_PRIVATE_MIRROR`, `CLAMAV_DISABLE_FRESHCLAM=true` o `CLAMAV_HOST` para ClamAV.

### Actualizar desde un paquete

Guarda la versión siguiente de la misma manera, pasa su carpeta al otro lado y ejecuta en la carpeta de la instalación:

```bash
ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.103 npm run update
```

Antes de cambiar nada, `npm run update` comprueba cada archivo del paquete con `SHA256SUMS`, y que el paquete contiene la edición que ejecuta esta instalación, para el procesador de este servidor. Después toma los archivos de la versión del paquete en lugar de GitHub, con las comprobaciones que hace toda actualización: la protección de versión mayor, la copia de seguridad y el espacio en disco. Carga las imágenes en Docker antes de mover los archivos, omite `docker compose pull`, pone `APP_TAG` en la versión y la inicia. Lee primero las notas de la versión en [Actualización](/docs/installation/upgrading), y avanza una versión mayor cada vez, con un paquete para cada una. `npm run rollback` vuelve atrás de la misma manera, desde el paquete de la versión a la que vuelve: `ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.102 npm run rollback`.

Cuando `npm run update` no puede llegar a GitHub y no tiene ningún paquete, lo dice, explica cómo actualizar desde uno y no cambia nada.

### Usar tu propio registro

Para descargar en su lugar de un registro dentro de la red aislada, sube a él el paquete, como para el chart:

```bash
bash air-gap.sh push --bundle oneuptime-air-gap-14.0.102 --registry registry.example.com
```

Después define `IMAGE_REGISTRY` en `config.env` con el registro, tal como lo imprime `push`:

```bash title="config.env"
IMAGE_REGISTRY=registry.example.com
```

Docker Compose descarga entonces de él cada imagen, también las de las bases de datos, con los nombres que les da Docker Hub, como `registry.example.com/oneuptime/app:14.0.102` y `registry.example.com/postgres:15`. `backup.sh`, `restore.sh` y la copia de seguridad fuera del servidor también toman de él las suyas. Un registro con una ruta, como `registry.example.com:5000/oneuptime`, funciona igual. Vacío, las imágenes vienen de Docker Hub.

Los archivos de la versión siguen llegando en su paquete: `ONEUPTIME_UPDATE_BUNDLE=<folder> npm run update` los toma de él y también carga sus imágenes con los nombres de tu registro, así que no se descarga nada. Con un espejo del repositorio de OneUptime dentro de la red aislada como `origin` de la instalación, `npm run update` toma los archivos del espejo y descarga las imágenes de tu registro, una vez que hayas subido allí la versión.

## Lo que aún sale de la red

Con los valores de arriba, OneUptime no hace ninguna conexión hacia fuera de tu red por su cuenta. Lo que queda solo sale cuando alguien lo configura o lo usa:

| Conexión | Cuándo | Dentro de la red aislada |
| --- | --- | --- |
| Push de la app móvil | Alguien inicia sesión en la app móvil de OneUptime en este servidor: el push pasa por el relé de push de OneUptime en `oneuptime.com`, o por Expo con tu propio token. | Avisa a las personas por correo, por webhook o por un servidor de chat de tu red en su lugar. Consulta [Notificaciones push](/docs/self-hosted/push-notifications). En un teléfono Android, la app puede recibir sus avisos a través de un servidor de push que mantienes tú: consulta [Avisa a teléfonos sin Google](/docs/self-hosted/push-notifications#push-en-redes-aisladas-con-unifiedpush). Para enviar alertas a móviles en una red aislada, sin APNs/FCM, también puedes publicar directamente en un bróker MQTT interno con los [canales de notificación personalizados](/docs/self-hosted/custom-notification-channels#transporte-por-bróker-mqtt) de la Edición Enterprise. Combínalos con la [plantilla Android MQTT On-Call Companion](https://github.com/OneUptime/oneuptime/tree/{{RELEASE_GIT_REF}}/Examples/android-mqtt-oncall-companion), auditable, sin GMS y escrita en Kotlin puro, para las alertas en dispositivos Android gestionados con MDM. |
| Comprobaciones DNSSEC de los monitores DNS | Un monitor DNS sin un servidor DNS propio comprueba DNSSEC contra `8.8.8.8`. | Da a cada monitor DNS tu propio servidor DNS. |
| Monitores de dominio | Leen los datos de registro de los servidores RDAP de los registros de dominios, que encuentran a través de la IANA. | Deja fuera los monitores de dominio. |
| Comprobaciones de revocación de certificados | Para un monitor de una dirección `https`, la sonda pregunta al emisor del certificado si lo ha revocado, en la dirección que el certificado indica. | Déjalas para los certificados de tu propia autoridad de certificación, que responde dentro de la red aislada. Para los de una pública, define `probes.one.certificateRevocationCheckEnabled: false`: si no, la sonda espera unos segundos a cada emisor al que no llega. |
| Inicio de sesión de MCP | Los metadatos de un cliente MCP que los nombra con una dirección se leen desde esa dirección. | Define `mcpOAuth.disableClientIdMetadataDocuments: true`. |
| Certificados | La instalación pide un certificado a Let's Encrypt para su propia dirección cuando activas `ssl.provision`, y para el dominio propio de una página de estado que no tiene ninguno subido. | Sirve su propia dirección con tu propio certificado, desde `ssl.certificate.existingSecret` (consulta [Usar tu propio certificado](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#use-your-own-certificate)), y sube un certificado para el dominio de cada página de estado. Para confiar en las CA de PKI internas en OneUptime, las copias de seguridad y el almacenamiento en frío S3/Ceph/MinIO de ClickHouse y la pasarela de voz SIP sin desactivar la verificación TLS, configure `ssl.trustedCaBundle` en Helm o `TRUSTED_CA_CERTIFICATES_FILE` en Docker Compose. |
| Análisis de malware | Con `clamav.enabled`, el ClamAV del chart descarga sus firmas de `database.clamav.net` al arrancar, y las mantiene al día. | Apunta `clamav.privateMirror` a un espejo interno de firmas CVD (con `ssl.trustedCaBundle` para espejos HTTPS con una CA interna), define `clamav.disableFreshclam: true` con firmas cargadas de antemano en `clamav.existingSignaturesPvc`, o ejecuta un daemon de ClamAV propio y pon su dirección en `clamav.host`. En Docker Compose, define `CLAMAV_PRIVATE_MIRROR` o `CLAMAV_DISABLE_FRESHCLAM=true`. |
| Integraciones | Correo, SMS y llamadas, Slack y Microsoft Teams, modelos de IA alojados: cada una solo una vez que la configuras. | Usa tu propio servidor de correo, una [Pasarela de SMS y llamadas](/docs/self-hosted/sms-and-call-gateway) y un [modelo que ejecutes tú](/docs/ai/llm-provider). |

[Conexiones que salen de tu red](/docs/self-hosted/architecture#conexiones-que-salen-de-tu-red) enumera cada conexión que hace una instalación autoalojada, con la página de cada una.

## Solución de problemas

:::details push se detiene con "does not match SHA256SUMS"
Un archivo cambió por el camino. Vuelve a copiar la carpeta; `push` no sube nada hasta que todos los archivos coinciden. `load` y `npm run update` se detienen de la misma manera, antes de cargar una imagen o cambiar un archivo.
:::

:::details Los pods se quedan en ImagePullBackOff
Comprueba que `imagePullSecrets` nombra un secreto que existe en el namespace de la release, y que `kubectl describe pod` muestra una imagen de tu registro. Una imagen que aún nombra otro registro es una que `global.imageRegistry` deja tal como está escrita: consulta la nota de [Instalar desde tu registro](#instalar-desde-tu-registro).
:::

:::details Otra cosa no funciona
Ejecuta el `diagnose.sh` del paquete en un ordenador cuyo `kubectl` llegue al clúster: `bash oneuptime-air-gap-14.0.102/diagnose.sh --namespace oneuptime`. Comprueba los pods, las bases de datos y la dirección que abre la gente, y dice qué arreglar. Consulta [Comprobar la instalación](/docs/installation/kubernetes#comprobar-tu-instalación).
:::

## Próximos pasos

:::cards
- [Seguridad de la cadena de suministro](/docs/self-hosted/supply-chain-security): Comprueba cada imagen y el chart antes de que pasen al otro lado.
- [Guía de bastionado](/docs/self-hosted/hardening): Bastiona la instalación para una red regulada.
- [Correspondencia con NIST SP 800-53](/docs/self-hosted/nist-800-53): Lo que cubre OneUptime, y lo que sigue siendo tuyo.
- [Edición Enterprise](/docs/self-hosted/enterprise): Ediciones, licencias y activación sin conexión.
:::
