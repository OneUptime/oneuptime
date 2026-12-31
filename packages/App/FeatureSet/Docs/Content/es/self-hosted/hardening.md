# Guía de bastionado

Bastiona un OneUptime autoalojado para una red regulada o aislada: ejecuta sus contenedores con el mínimo privilegio que necesitan, mantén su tráfico dentro de tu perímetro y activa los controles que piden las revisiones de seguridad. Cada sección nombra el ajuste que lo hace.

No existe una DISA STIG para OneUptime. Esta guía sigue lo que las revisiones STIG y SRG suelen pedir a una aplicación en Kubernetes, y dice dónde cumple un requisito tu plataforma en lugar de OneUptime. Tu evaluador decide lo que necesita tu autorización.

:::cards
- [Mínimo privilegio](#ejecutar-los-contenedores-con-el-mínimo-privilegio): Lo que puede hacer cada contenedor, y cuáles pueden hacer más y por qué.
- [Red](#mantener-el-tráfico-dentro-de-tu-perímetro): Ninguna conexión hacia fuera por su cuenta, y políticas de red.
- [Identidad](#controlar-quién-inicia-sesión): Inicio de sesión único para todos, dos factores, límites de sesión.
- [FIPS 140](#criptografía-y-fips-140): Lo que usan las imágenes de OneUptime, y dónde va un módulo validado.
:::

## Ejecutar los contenedores con el mínimo privilegio

El chart de Helm da a cada contenedor lo que necesita y nada más, sin que tengas que configurar nada. Los servicios de OneUptime se ejecutan como UID 1000, el gateway de entrada como el propio usuario de nginx y la sonda como UID 65532. Ninguno se ejecuta como root, obtiene más permisos mientras se ejecuta ni tiene un token para la API de Kubernetes. Se ejecutan con el perfil seccomp `RuntimeDefault`, sobre un sistema de archivos raíz en el que no pueden escribir. Un espacio de nombres que aplica Pod Security `baseline` admite todos los pods del chart.

Algunos contenedores conservan más, a propósito:

| Contenedor | Lo que conserva | Por qué |
| --- | --- | --- |
| PostgreSQL y ClickHouse | Arrancan como root y luego pasan a su propio usuario. | Para dar a ese usuario los datos que una instalación ya tiene. |
| Runner global | El derecho a cambiar de usuario | Para ejecutar cada paso con un usuario propio. |

Para quitar también eso, como exige un namespace que aplica Pod Security `restricted`, define un solo valor. Cada paso se ejecuta entonces como el propio usuario del Runner:

```yaml title="values.yaml"
platform:
  preset: restricted
```

En OpenShift, define `openshift`, y en GKE Autopilot, `gke-autopilot`. [Lo que puede hacer cada contenedor](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#what-each-container-may-do) enumera todos los contenedores y su usuario. Lo que definas en el `podSecurityContext` o el `containerSecurityContext` de un servicio prevalece sobre lo del chart.

El chart no pone límites de CPU, a propósito. Un contenedor que alcanza su límite se detiene durante el resto de cada décima de segundo, incluso en un nodo sin carga, y todas las solicitudes que está respondiendo esperan. Define `<service>.resources.limits.cpu` si alguna de tus políticas los exige.

## Mantener el tráfico dentro de tu perímetro

- **Ninguna conexión hacia fuera por su cuenta.** Con los valores de [Instalación aislada (air-gapped)](/docs/installation/air-gapped#instalar-desde-tu-registro), OneUptime no hace ninguna conexión hacia fuera de tu red hasta que alguien configura una integración. [Conexiones que salen de tu red](/docs/self-hosted/architecture#conexiones-que-salen-de-tu-red) las enumera una a una.
- **Políticas de red.** El chart no crea ninguna `NetworkPolicy`. Escribe las tuyas: permite el tráfico de entrada solo hacia el gateway de entrada, permite que los servicios se alcancen entre sí y alcancen las bases de datos y tu DNS, y deniega cualquier otro tráfico de salida. Después permite la salida para cada integración que configures, como tu servidor de correo.
- **Direcciones privadas.** Decide a qué pueden llegar dentro de tu red los monitores, los webhooks y los flujos de trabajo. Consulta [Acceso a red privada](/docs/self-hosted/private-network-access).
- Análisis de malware en redes aisladas: cuando uses el ClamAV incluido (`clamav.enabled: true` o `COMPOSE_PROFILES=clamav`), apunta `clamav.privateMirror` (`CLAMAV_PRIVATE_MIRROR`) a un espejo interno de firmas CVD (con `ssl.trustedCaBundle` o `TRUSTED_CA_CERTIFICATES_FILE` para espejos HTTPS con una CA interna), o define `clamav.disableFreshclam: true` (`CLAMAV_DISABLE_FRESHCLAM=true`) con firmas cargadas de antemano en `clamav.existingSignaturesPvc`, para que ClamAV nunca se conecte a `database.clamav.net`.

## Cifrar el tráfico en tránsito

- Termina TLS para la dirección de la instalación en tu balanceador de carga o tu ingress, con un certificado de tu propia autoridad de certificación. La instalación solo pide uno a Let's Encrypt cuando activas `ssl.provision`.
- Deja `ssl.skipVerification` desactivado. Desactiva la comprobación de certificados en cada llamada que hace la instalación; en su lugar, confía en tu autoridad de certificación interna con `ssl.trustedCaBundle`. Consulta [Confiar en tu propia autoridad de certificación](/docs/self-hosted/private-network-access#confiar-en-tu-propia-autoridad-de-certificación).
- Sube un certificado para cada página de estado con un dominio propio: sin él, la instalación lo pide a Let's Encrypt. Consulta [Certificados de las páginas de estado](/docs/status-pages/branding-and-domains#certificados-ssl).

## Aguantar una avalancha de visitas

Una página de estado recibe más visitas que nunca mientras algo está caído, justo cuando la aplicación está más ocupada. El gateway de entrada le quita esa carga a la aplicación:

- **La microcaché de las páginas de estado.** El gateway guarda lo que responde la aplicación sobre una página de estado abierta a todos, durante los segundos que la aplicación permite, responde él mismo a los siguientes visitantes y la sigue sirviendo mientras la aplicación se reinicia o falla. No guarda nada de una página privada, de una página protegida con contraseña o con inicio de sesión único ni de una página con una lista de IP permitidas, ni nada que se pida con una cabecera `Authorization`. La única excepción es la insignia de estado incrustada de una página, que puede ver cualquiera que tenga su enlace: una insignia que desactives, o cuyo token regeneres, se sigue viendo en su enlace antiguo hasta 3 minutos. Está activada de forma predeterminada: `NGINX_STATUS_PAGE_PROXY_CACHE=false` en `config.env`, o `nginx.statusPageProxyCache.enabled: false` en el chart de Helm, la desactiva.
- **Los propios archivos de las páginas.** El gateway también guarda los scripts, las hojas de estilo y las fuentes de las páginas de OneUptime cuyos nombres cambian con su contenido, que la aplicación deja que cualquiera guarde durante un año, así que las primeras visitas de una avalancha los cargan desde el gateway, incluso mientras la aplicación se reinicia.
- **Un límite de peticiones por dirección de visitante.** `NGINX_EDGE_RATE_LIMIT=true` en `config.env`, o `nginx.edgeRateLimit.enabled: true` en el chart de Helm, limita cada dirección de visitante a 60 peticiones por segundo en las API públicas de las páginas de estado y de los paneles, y 120 más a la vez, y responde `429` por encima de eso. `NGINX_EDGE_RATE_LIMIT_REQUESTS_PER_SECOND` y `NGINX_EDGE_RATE_LIMIT_BURST`, o `requestsPerSecond` y `burst`, cambian las cifras. Actívalo solo donde el gateway ve la propia dirección de cada visitante: detrás de un proxy o un balanceador de carga que la oculta, todos los visitantes comparten un solo límite. Consulta [Direcciones de los visitantes](/docs/installation/docker-compose#direcciones-de-los-visitantes), y `nginx.service.externalTrafficPolicy` en el chart de Helm.

## Controlar quién inicia sesión

- **Inicio de sesión único.** Haz que las personas inicien sesión con SAML u OpenID Connect contra tu proveedor de identidad, en todas las ediciones: consulta [SSO](/docs/identity/sso) y, para todos los proyectos a la vez, [SSO global](/docs/identity/global-sso). Un proveedor de identidad que acepta credenciales PIV o CAC las lleva así a OneUptime.
- **Exígelo.** Activa **Exigir SSO para iniciar sesión** para todo el servidor en **Admin Dashboard > Ajustes > Inicio de sesión único**: entonces todos los proyectos exigen SSO a todos salvo a los administradores maestros, y la página de inicio de sesión solo ofrece SSO.
- **Enlaces de inicio de sesión.** La página de inicio de sesión ofrece enviar a las personas por correo un enlace que inicia su sesión sin su contraseña; la autenticación de dos factores sigue aplicándose. Desactiva **Permitir iniciar sesión con un enlace enviado por correo** en **Admin Dashboard > Ajustes > Autenticación** para quitar la opción de la página y detener los enlaces ya enviados. Consulta [Iniciar sesión con un enlace enviado por correo](/docs/introduction/your-account#iniciar-sesión-con-un-enlace-enviado-por-correo).
- **Dos factores.** Quienes inician sesión con una contraseña pueden añadir una aplicación de autenticación o una llave de seguridad como segundo factor.
- **Dos factores para los administradores maestros.** Activa **Exigir la autenticación de dos factores a todos los administradores maestros** en **Admin Dashboard > Ajustes > Autenticación**, y todo administrador maestro que inicie sesión con una contraseña o con un enlace enviado por correo dará también un segundo paso, incluido quien se convierta en administrador maestro más adelante. Al activarlo se cierra la sesión de los administradores maestros que no tienen ninguno, salvo en la sesión que lo activó, y cada uno configura una aplicación de autenticación o una llave de seguridad en su siguiente inicio de sesión. Mientras esté activado, ningún administrador maestro puede desactivar la suya. Quedan fuera los administradores maestros cuyas cuentas creó el inicio de sesión único: su proveedor de identidad pide el segundo factor. Solo cuando inician sesión con un enlace enviado por correo dan también un segundo paso.
- **Cuentas.** Crea y elimina cuentas desde tu proveedor de identidad con [SCIM](/docs/identity/scim) (Edición Enterprise), para que quien se marche pierda el acceso cuando desaparezca su cuenta.
- **Sugerencias de invitación.** Mientras alguien escribe una dirección para invitar, OneUptime sugiere a las personas de su propio proyecto, y solo ofrece todas las cuentas del servidor a los administradores maestros. Deja desactivado **Sugerir todas las cuentas de este servidor** en **Admin Dashboard > Ajustes > Autenticación** si el servidor aloja más de una organización: activado, muestra a cualquiera que pueda invitar personas a un proyecto el nombre y el correo de todas las cuentas del servidor.
- **Unirse sin invitación.** Quien se añade a un equipo acepta antes una invitación. Deja desactivado **Añadir personas a equipos sin invitación** en **Admin Dashboard > Ajustes > Autenticación** si el servidor aloja más de una organización: activado, cualquiera que pueda añadir personas a un equipo puede traer a su proyecto cualquier cuenta del servidor sin preguntar a su titular. Consulta [Añadir personas sin invitación](/docs/permissions/inviting-people#añadir-personas-sin-invitación).
- **Sesiones.** Limita cuánto dura un inicio de sesión, y cuánto tiempo puede quedar sin usarse, con [Duración de la sesión](/docs/self-hosted/session-length) (Edición Enterprise).
- **Mínimo privilegio.** Da a cada persona, equipo y clave de API solo los permisos que necesita, y una fecha de caducidad a cada clave de API. Consulta [Permisos](/docs/permissions/index).

### Dejar entrar de nuevo a un administrador maestro

Un administrador maestro que perdió su segundo paso o su contraseña pide a otro administrador maestro que lo restablezca. Al único se le deja entrar de nuevo desde donde se ejecuta OneUptime, con un comando:

:::tabs
@tab Docker Compose
Desde la carpeta en la que se instaló OneUptime:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T app oneuptime recover-admin you@example.com
```
@tab Kubernetes
```bash
kubectl exec deploy/<release>-app -n <namespace> -- oneuptime recover-admin you@example.com
```
:::

El comando elimina las aplicaciones de autenticación, las llaves de acceso, las llaves de seguridad y los códigos de respaldo de la cuenta, cierra sus sesiones y muestra un enlace para elegir una contraseña nueva. El enlace funciona una sola vez, durante un día, para quien lo tenga. Si antes se pedía un segundo paso, se sigue pidiendo: la cuenta configura uno nuevo en su siguiente inicio de sesión. El comando solo funciona para administradores maestros, y queda en el [registro de auditoría](/docs/configuration/audit-logs) (Edición Enterprise) de sus proyectos.

En el inicio rápido independiente, ejecuta `docker compose -f compose.quickstart.yml exec -T app oneuptime recover-admin you@example.com`.

## Registrar lo que ocurre

- Activa los [Registros de auditoría](/docs/configuration/audit-logs) (Edición Enterprise) en cada proyecto. Cada entrada registra quién actuó, qué hizo y sobre qué recurso, y el cambio; nadie puede editar ni eliminar una entrada, y se conserva de 7 a 180 días.
- Envía las entradas a tu SIEM, a tu receptor de syslog o a tu almacenamiento a medida que se registran, para conservarlas más tiempo: consulta [Exportación del registro de auditoría](/docs/configuration/audit-log-export).
- El registro de auditoría de Kubernetes, y los registros de tu balanceador de carga y de tus nodos, vienen de tu plataforma.

## Guardar los secretos en tu almacén de secretos

Da al chart las contraseñas y las claves que necesita como secretos de Kubernetes que creas tú, mediante los valores `existingSecret` y `externalSecrets` del chart, en lugar de en `values.yaml`. [Secretos](/docs/self-hosted/secrets) enumera cada uno de ellos, qué rompe cambiarlo y cómo rotarlo. Rota `encryptionSecret` solo con el Job de rotación que describe: un valor nuevo por sí solo hace ilegibles todas las credenciales guardadas. Guarda una copia de `ENCRYPTION_SECRET` con tus copias de seguridad: una copia de seguridad restaurada sin ella lee vacías todas las credenciales que contiene.

### Leer secretos desde archivos

Cada uno de estos ajustes puede venir, en su lugar, de un archivo. Define `NAME_FILE` con la ruta del archivo, como `ENCRYPTION_SECRET_FILE=/run/secrets/encryption_secret`, y OneUptime lee `NAME` del archivo, sin los espacios y los saltos de línea que lo rodean:

- `ENCRYPTION_SECRET`, `ENCRYPTION_SECRET_PREVIOUS`, `ONEUPTIME_SECRET` y `REGISTER_PROBE_KEY`
- `CLICKHOUSE_PASSWORD`, y las contraseñas de Valkey: `VALKEY_PASSWORD` y `VALKEY_SENTINEL_PASSWORD`
- Los secretos de correo del servidor: `GLOBAL_EMAIL_SMTP_PASSWORD`, `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET`, `GLOBAL_EMAIL_SENDGRID_API_KEY`, `GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY`, `GLOBAL_EMAIL_MAILGUN_API_KEY`, `GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN` y `GLOBAL_EMAIL_RESEND_API_KEY`
- `GLOBAL_TWILIO_AUTH_TOKEN`, `VAPID_PRIVATE_KEY` y `LETS_ENCRYPT_ACCOUNT_KEY`
- `DATABASE_PASSWORD`, como antes

Cuando están definidos tanto `NAME` como `NAME_FILE`, gana el archivo. Al arrancar, el registro de OneUptime nombra cada ajuste que leyó de un archivo, y dice cuándo `NAME` tenía otro valor. Nunca registra lo que contiene un archivo. Un archivo que no puede leer, o uno vacío, lo detiene, y el registro nombra el ajuste y el archivo.

### Docker Compose

`config.env` contiene todas las contraseñas y claves de una instalación con Docker Compose, así que solo su propietario debería leerlo:

- `npm start` y el instalador crean `config.env` de forma que solo su propietario puede leerlo y escribirlo (modo `600`). Lo mismo hace `npm start` con un `config.env` que copiaste tú mismo de `config.example.env`, antes de escribir en él los secretos.
- `npm start` y `npm run doctor` avisan de un `config.env` más antiguo que otros usuarios del servidor pueden leer o cambiar. Hazlo privado con `npm run doctor -- --fix`, o con:

```bash
chmod 600 config.env
```

- Ejecuta `npm start`, `npm run update`, `npm run doctor` y `npm run backup` como el usuario propietario de `config.env`, o como root. Otro usuario no puede leer un `config.env` privado: `npm start`, `npm run update` y `npm run doctor` se detienen, y dicen de quién es y qué ejecutar. Para pasar la instalación a otro usuario, dale el archivo con `sudo chown <user> config.env`.
- Ningún contenedor lee `config.env`: `npm start` pasa sus ajustes a Docker Compose. Un `config.env` privado no cambia nada para el propio OneUptime.

Para dejar un secreto totalmente fuera de `config.env`, dáselo a la aplicación como un secreto de Docker. Para `ENCRYPTION_SECRET`:

:::steps
### Poner la clave en un archivo

Escribe la clave con la que se ejecuta OneUptime en un archivo que solo pueda leer la aplicación. La aplicación se ejecuta como UID 1000. Conserva la misma clave: una nueva no puede leer lo que OneUptime ha cifrado.

```bash
sudo install -d -m 700 /etc/oneuptime
sh Scripts/Install/WithConfig.sh sh -c 'printf "%s\n" "$ENCRYPTION_SECRET"' | sudo tee /etc/oneuptime/encryption_secret > /dev/null
sudo chown 1000 /etc/oneuptime/encryption_secret
sudo chmod 400 /etc/oneuptime/encryption_secret
```

### Dar el archivo a la aplicación

Crea `docker-compose.override.yml` junto a `docker-compose.yml`, o añade esto al tuyo:

```yaml title="docker-compose.override.yml"
services:
  app:
    secrets:
      - encryption_secret
  ingress:
    secrets:
      - encryption_secret
    environment:
      ENCRYPTION_SECRET_FILE: /run/secrets/encryption_secret
secrets:
  encryption_secret:
    file: /etc/oneuptime/encryption_secret
```

El ingress solo lee la clave cuando no puede pedir sus certificados a la aplicación.

### Apuntar OneUptime al archivo

En `config.env`, vacía `ENCRYPTION_SECRET` y nombra el archivo:

```ini title="config.env"
ENCRYPTION_SECRET=
ENCRYPTION_SECRET_FILE=/run/secrets/encryption_secret
```

### Volver a iniciar OneUptime

```bash
npm start
```

La aplicación dice de dónde leyó la clave:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep ENCRYPTION_SECRET_FILE
```

Imprime `ENCRYPTION_SECRET is read from /run/secrets/encryption_secret, the file ENCRYPTION_SECRET_FILE names.`
:::

Guarda una copia de la clave con tus copias de seguridad: `npm run backup` guarda la base de datos, y una base de datos restaurada necesita el mismo `ENCRYPTION_SECRET`.

Para rotar una clave guardada en un archivo sin volver a poner la clave antigua en `config.env`, copia la clave antigua en un segundo archivo de secretos, móntalo para la aplicación y pon su ruta en `ENCRYPTION_SECRET_PREVIOUS_FILE`, en `config.env`, mientras dure la rotación.

`VAPID_PRIVATE_KEY`, `LETS_ENCRYPT_ACCOUNT_KEY`, `GLOBAL_TWILIO_AUTH_TOKEN` y los secretos `GLOBAL_EMAIL_` se pasan de la misma manera, sin el ingress: solo los lee la aplicación. Deja `ONEUPTIME_SECRET`, `REGISTER_PROBE_KEY`, `CLICKHOUSE_PASSWORD` y `VALKEY_PASSWORD` en `config.env`: el ingress, las sondas, y el ClickHouse y el Valkey que ejecuta Docker Compose también los leen de ahí.

### Kubernetes

El chart da a cada pod sus secretos desde Secrets de Kubernetes. Para leerlos en su lugar desde tu almacén de secretos, móntalos como archivos con el [Secrets Store CSI Driver](https://secrets-store-csi-driver.sigs.k8s.io/) y su proveedor para tu almacén: HashiCorp Vault, AWS Secrets Manager, Azure Key Vault o Google Secret Manager. Después apunta `NAME_FILE` a cada archivo.

Crea en el namespace de la release una `SecretProviderClass` llamada `oneuptime-secrets` que ponga la clave en un archivo llamado `encryption-secret`. Después añade a `values.yaml`:

```yaml title="values.yaml"
extraVolumes:
  - name: oneuptime-secrets
    csi:
      driver: secrets-store.csi.k8s.io
      readOnly: true
      volumeAttributes:
        secretProviderClass: oneuptime-secrets
extraVolumeMounts:
  - name: oneuptime-secrets
    mountPath: /mnt/secrets
    readOnly: true
extraEnv:
  - name: ENCRYPTION_SECRET_FILE
    value: /mnt/secrets/encryption-secret
```

Los `extraVolumes`, `extraVolumeMounts` y `extraEnv` del nivel superior llegan a cada servicio que lee estos secretos, así que todos leen la misma clave. El chart sigue definiendo `ENCRYPTION_SECRET` desde su Secret: gana el archivo, y el registro de cada pod nombra el archivo al arrancar.

Para rotar una clave montada desde tu almacén de secretos sin copiar la clave antigua en un Secret de Kubernetes, monta la clave antigua como un segundo archivo (como `/mnt/secrets/encryption-secret-previous`) y pon su ruta en `encryptionSecretRotation.previousSecret.file`. El chart define `ENCRYPTION_SECRET_PREVIOUS_FILE` en cada pod y en el Job de rotación.

Con `ONEUPTIME_SECRET_FILE`, `helm test`, el CronJob del doctor y el informe de copias de seguridad de CloudNativePG leen la clave del clúster del mismo archivo, así que el chart también monta en sus pods el volumen que lo contiene. Los dos CronJobs se ejecutan con cuentas de servicio propias, `<release>-doctor` y `<release>-postgresql-cnpg-backup-report`: un almacén que admite cuentas de servicio por nombre también debe admitir estas.

Pon en tu almacén la clave con la que se ejecuta la instalación. Una clave nueva no puede leer lo que OneUptime ha cifrado. Esto imprime la clave que creó el chart:

```bash
kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d
```

Con HashiCorp Vault, usa su proveedor CSI. El Vault Agent Injector necesita anotaciones en cada pod, que el chart no te deja añadir. Las contraseñas de las bases de datos que ejecuta el chart se quedan en los Secrets del chart: las bases de datos las leen de ahí.

## Proteger los datos en reposo

OneUptime guarda la configuración y las colas de trabajos en PostgreSQL, la telemetría en ClickHouse, y la caché en Valkey. Cifra los volúmenes que usan con tu plataforma de almacenamiento. Haz copias de seguridad de ellos, y prueba las restauraciones: la Edición Enterprise hace copias de seguridad de PostgreSQL y ClickHouse en un almacenamiento compatible con S3 que gestionas tú, como describe [Copias de seguridad](/docs/installation/backups).

ClickHouse también guarda registros propios. Escribe cada consulta que ejecuta en `system.query_log`, con sus valores rellenados, y en los niveles de registro `debug` y `trace` escribe las condiciones que planifica en su registro del servidor y en `system.text_log`. Los análisis de seguridad envían las palabras que buscan de forma que ninguno de estos registros las contenga, en cualquier nivel de registro. Las lecturas que comparan los valores de una persona los envían de la misma manera, y en un clúster también quedan fuera de la consulta que se envía a cada shard y que este anota: una dirección que alguien busca junto al token tras el que la oculta una regla de depuración, los correos, direcciones, URL y hashes de un caso de seguridad, los valores que se consultan en la inteligencia de amenazas, las entradas de una lista de seguimiento, las direcciones cuyo tráfico de red se lee, un nombre de métrica que contiene un valor y los patrones de un tipo de datos, incluidos los tuyos. Si configuras ClickHouse con su analizador antiguo (`enable_analyzer = 0`), las líneas `trace` de algunas versiones, entre ellas la 24.8, aún pueden mostrar un valor que una de estas lecturas busca mediante un índice. Otras lecturas envían sus valores tal cual, como el texto de una búsqueda de registros o una dirección escrita en un filtro. El ClickHouse propio de OneUptime registra en el nivel `warning` y conserva sus registros del sistema durante un tiempo limitado. Si ejecutas tu propio ClickHouse, haz lo mismo: define `<logger><level>warning</level></logger>`, y un TTL en `system.query_log` y `system.text_log`, como hacen los archivos de [Clickhouse/config.d](https://github.com/OneUptime/oneuptime/tree/main/Clickhouse/config.d).

## Aplicar parches

Comprueba cada versión antes de que se ejecute, como muestra [Seguridad de la cadena de suministro](/docs/self-hosted/supply-chain-security), y lee sus notas en [Actualización](/docs/installation/upgrading). OneUptime publica sus avisos de seguridad en GitHub; en una red sin acceso a internet, la [comprobación de actualizaciones](/docs/self-hosted/update-checks) puede leerlos desde un espejo y avisar a tus administradores maestros cuando alguno afecta a la versión que ejecutas.

El gateway de entrada ejecuta nginx, que OneUptime incluye en su imagen `nginx`, así que las correcciones de seguridad de nginx te llegan con las versiones de OneUptime. Para ver qué nginx ejecuta tu gateway (en Docker Compose, desde la carpeta en la que instalaste OneUptime):

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec ingress nginx -v
```
@tab Kubernetes
```bash
kubectl exec -n <namespace> deploy/<release>-nginx -- nginx -v
```
:::

### Desactiva HTTP/2 hasta que puedas actualizar

El gateway habla HTTP/2 en el puerto HTTPS de la propia dirección de tu instalación solo cuando termina él mismo TLS para esa dirección, con un certificado de Let's Encrypt (`PROVISION_SSL=true` en Docker Compose, `ssl.provision: true` en Kubernetes) o con uno tuyo (`SSL_CERTIFICATE_FILE`, `ssl.certificate.existingSecret`), y sin TLS en su puerto de OTLP sobre gRPC, el 4317. Cuando un balanceador de carga o un ingress tuyo termina TLS delante de él, el gateway solo habla HTTP/1.1 en el puerto HTTPS.

Así que cuando nginx corrige una vulnerabilidad de HTTP/2 y aún no puedes actualizar OneUptime, desactiva HTTP/2 en un gateway que termina TLS. Actualizar es la solución, y este ajuste cierra HTTP/2 hasta que puedas hacerlo. Por ejemplo, nginx 1.30.7 corrigió CVE-2026-123007 y CVE-2026-123633, que permitían a cualquiera que llegue al gateway hacer caer sus procesos worker, y posiblemente ejecutar código en ellos. Un gateway con un nginx anterior tiene ambas, y viene de una versión que aún no tiene este ajuste: actualízalo.

:::tabs
@tab Docker Compose
```bash title="config.env"
NGINX_HTTP2=off
```

Después vuelve a crear los contenedores con el nuevo `config.env`:

```bash
npm run start
```
@tab Kubernetes
```yaml title="values.yaml"
nginx:
  http2: false
```

Después aplícalo:

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```
:::

El registro del gateway dice entonces `HTTP/2 is off`. Una petición que pide HTTP/2 recibe HTTP/1.1: esto imprime `1.1` mientras HTTP/2 está desactivado, y `2` mientras está activado.

```bash
curl -s -o /dev/null -w '%{http_version}\n' --http2 https://oneuptime.example.com
```

- **Qué deja de funcionar.** OTLP sobre gRPC hacia la dirección de tu instalación. gRPC necesita HTTP/2, así que el gateway rechaza la conexión de un exportador, y el exportador informa de un error de TLS sobre el protocolo de aplicación. OTLP sobre HTTP sigue funcionando, y los navegadores pasan a HTTP/1.1.
- **Cuánto dura.** Hasta que lo vuelvas a activar: `NGINX_HTTP2=on`, o `nginx.http2: true` en Kubernetes. Los reinicios y las actualizaciones lo mantienen, así que vuelve a activarlo en cuanto tu gateway ejecute un nginx corregido. Hasta entonces, `npm start` y `npm run doctor` en Docker Compose, y `helm install` y `helm upgrade` en Kubernetes, dicen que está desactivado.
- **Qué no corrige.** Nada fuera de HTTP/2. nginx 1.30.7 también corrigió CVE-2026-118899, una denegación de servicio sobre TLS 1.3 que alcanza a cada listener HTTPS con un certificado, incluidos los de las páginas de estado con dominios propios. Eso solo se corrige actualizando.

## Criptografía y FIPS 140

Las imágenes de OneUptime no son compilaciones validadas según FIPS 140. Sus servicios se compilan con las bibliotecas criptográficas que usan, como OpenSSL y AWS-LC, y ninguna de ellas es un módulo validado según FIPS 140. PostgreSQL, ClickHouse y Valkey usan sus propias bibliotecas criptográficas. Ejecutar tus nodos en modo FIPS no cambia lo que se ejecuta dentro de los contenedores.

Donde se exige criptografía validada según FIPS 140:

- Termina el TLS que llega desde fuera del clúster en un balanceador de carga o un controlador de ingress que use un módulo validado, y mantén la red interna del clúster dentro de tu perímetro.
- Cifra los volúmenes de las bases de datos con el módulo validado de tu plataforma de almacenamiento.
- Habla con [OneUptime](mailto:sales@oneuptime.com) sobre tus requisitos.

### Criptografía poscuántica (intercambio híbrido de claves TLS 1.3)

Cuando el ingress nginx de OneUptime termina TLS (para páginas de estado en dominios propios o para la dirección de tu instalación con `PROVISION_SSL=true` / `SSL_CERTIFICATE_FILE`), usa `TLSv1.2 TLSv1.3` de forma predeterminada y prioriza grupos híbridos poscuánticos ML-KEM antes del respaldo ECDHE clásico:

- **Grupos híbridos predeterminados:** `X25519MLKEM768`, `SecP256r1MLKEM768` y `SecP384r1MLKEM1024` (NIST FIPS 203 ML-KEM combinado con X25519 / NIST P-256 / P-384 clásico), con respaldo automático a `X25519`, `prime256v1`, `secp384r1` y `secp521r1` para clientes que no anuncian grupos híbridos.
- **TLS 1.3 estricto o grupos personalizados:** Configura `NGINX_SSL_PROTOCOLS="TLSv1.3"` (`nginx.sslProtocols: "TLSv1.3"` en Helm) para deshabilitar TLS 1.2, o sobrescribe `NGINX_SSL_ECDH_CURVE` (`nginx.sslEcdhCurve` en Helm) para personalizar la lista de grupos de OpenSSL. Nunca se aceptan protocolos obsoletos (`TLSv1`, `TLSv1.1`, `SSLv3`). El ingress ofrece solo los grupos que conoce el OpenSSL que enlaza su nginx, en tu orden, y su registro nombra los que haya dejado fuera, como los grupos ML-KEM antes de OpenSSL 3.5, o un nombre mal escrito: si no conoce ninguno, ofrece `auto`, la elección propia de OpenSSL.
- **Observabilidad y verificación:** Cada línea HTTPS del registro de acceso del ingress registra `tls_proto`, `tls_cipher` y `tls_group` (`$ssl_curve`), lo que permite auditar cuánto tráfico negocia ML-KEM híbrido frente a ECDHE clásico. También puedes probar un punto de conexión activo con OpenSSL 3.5+:

```bash
openssl s_client -connect oneuptime.example.com:443 -tls1_3 -groups X25519MLKEM768 </dev/null 2>&1 | grep -E 'Protocol|Cipher|Negotiated TLS1\.3 group'
```

Esto protege el acuerdo de claves TLS 1.3 contra la captura de tráfico para descifrado futuro. Los certificados de servidor X.509 siguen siendo clásicos (ECDSA/RSA) hasta que las CA públicas y los navegadores estandaricen las firmas poscuánticas, y la nota de FIPS 140 anterior sigue aplicándose.

## Lista de comprobación

| Requisito | Dónde se cumple |
| --- | --- |
| Los contenedores se ejecutan sin root, sin escalada de privilegios y con las capacidades eliminadas | Los valores predeterminados del chart de Helm, y `platform.preset: restricted` para las bases de datos y el Runner global |
| Ninguna conexión saliente que no haga falta | Los valores para instalaciones aisladas, y tus políticas de red |
| Transporte cifrado | TLS en tu balanceador de carga o tu ingress |
| Inicio de sesión central, autenticación multifactor | SSO con **Exigir SSO para iniciar sesión**, los factores de tu proveedor de identidad |
| Ciclo de vida de las cuentas | SCIM desde tu proveedor de identidad |
| Límites de sesión | Duración de la sesión |
| Registro de auditoría a prueba de manipulaciones, conservado de forma centralizada | Registros de auditoría y Exportación del registro de auditoría |
| Software de una fuente conocida | Las firmas de las imágenes y del chart, los SBOM y los informes de vulnerabilidades |
| Secretos fuera de archivos legibles | `config.env` legible solo por su propietario; ajustes `NAME_FILE` con secretos de Docker o un volumen de secretos CSI |
| Criptografía validada según FIPS 140 | Tu balanceador de carga, tu ingress y tu almacenamiento, como arriba |

## Próximos pasos

:::cards
- [Correspondencia con NIST SP 800-53](/docs/self-hosted/nist-800-53): Cada familia de controles, lo que cubre OneUptime y lo que sigue siendo tuyo.
- [Seguridad de la cadena de suministro](/docs/self-hosted/supply-chain-security): Comprueba cada imagen y el chart antes de que se ejecuten.
- [Instalación aislada (air-gapped)](/docs/installation/air-gapped): Lleva una versión a una red sin internet.
:::
