# Acceso a red privada

OneUptime se niega a enviar ciertas peticiones salientes a hosts que se resuelven en un rango privado, de loopback o link-local. Si has intentado apuntar un workflow a una herramienta interna, has visto el mensaje:

> Webhook URL resolves to a private, loopback, or link-local address and is not allowed

Ese comportamiento por defecto es el correcto para el producto alojado, donde cualquiera puede registrarse y el destino de un webhook es una entrada no fiable. En una instancia autoalojada estorba en algo cotidiano: publicar una alerta en un Mattermost, un Jira o un sistema de tickets autoalojado que solo existe en tu propia red.

Esta página explica cómo permitirlo, de forma deliberada y acotada. Lo deciden tres interruptores, cada uno para su propio tipo de conexión, y se configuran en máquinas distintas:

| Qué quieres alcanzar internamente | Dónde está el ajuste | Valor por defecto en una instalación autoalojada |
| --- | --- | --- |
| Workflows, webhooks de proyecto, webhooks de usuario de guardia | El entorno del **servidor de API** | Direcciones privadas rechazadas |
| Fuentes de datos, proveedores de LLM, servidores SMTP, descubrimiento OIDC y otras conexiones | El entorno del **servidor de API** | Direcciones privadas permitidas |
| **Monitores** de tipo API, Sitio web, Página de estado externa, Código JavaScript personalizado y Monitor sintético | El entorno propio de la **sonda** | Direcciones privadas rechazadas |

```mermaid title="Tres interruptores, cada uno para su propio tipo de conexión"
flowchart LR
    subgraph Server["El servidor de OneUptime"]
        direction TB
        Webhooks["Workflows<br/>y webhooks"]
        Outbound["Fuentes de datos,<br/>proveedores<br/>de LLM,<br/>SMTP y otras<br/>conexiones"]
    end
    subgraph Probe["Cada sonda"]
        Monitors["Monitores de tipo<br/>API, Sitio web,<br/>Página de estado externa,<br/>Código JavaScript<br/>personalizado y<br/>Monitor sintético"]
    end
    Private["Tu red privada"]
    Webhooks -->|"desactivado<br/>por defecto"| Private
    Outbound -->|"activado<br/>por defecto"| Private
    Monitors -->|"desactivado<br/>por defecto"| Private
```

Los tipos de monitor nativos de red, como Ping, Port, Certificado SSL, DNS, DNSSEC, SNMP / Dispositivo de red, Consulta SQL, Salud de base de datos y Network Path, usan sus propios transportes. El ajuste de esta página rige las solicitudes que devuelven contenido de respuesta arbitrario a un proyecto: las de los monitores de tipo API, Sitio web, Página de estado externa, Código JavaScript personalizado y Monitor sintético, tanto las del navegador de un monitor sintético como las solicitudes HTTP de su script.

:::cards
- [Webhooks y workflows](#webhooks-y-workflows): Permite que un webhook publique en tu red.
- [Otras conexiones salientes](#otras-conexiones-salientes): Fuentes de datos, proveedores de LLM y servidores de correo.
- [Sondas y monitores](#sondas-y-monitores): Deja que una sonda compruebe sitios privados.
- [Comprobar que funciona](#comprobar-que-funciona): Lee qué interruptor nombra un rechazo.
:::

## Qué está bloqueado y qué se puede desbloquear

Los destinos bloqueados se dividen en dos niveles.

| Nivel | Rangos | ¿Se puede permitir? |
| --- | --- | --- |
| **Privado** | RFC-1918 (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`), CGNAT (`100.64.0.0/10`), IPv6 unique-local (`fc00::/7`) y site-local (`fec0::/10`) | Sí |
| **Prohibido** | Loopback (`127.0.0.0/8`, `::1`), la dirección no especificada, link-local (`169.254.0.0/16`, `fe80::/10`), multicast, reservado, broadcast, y los nombres `localhost` y `metadata.google.internal` | Solo nombrando el host o CIDR exacto en la lista de permitidos de webhooks. Nunca para monitores. |

El endpoint de metadatos de la nube `169.254.169.254` está en el nivel prohibido por una razón. En una VM en la nube entrega las credenciales IAM de la instancia a cualquier cosa que pueda hacer una petición HTTP desde la máquina, así que ningún ajuste general lo abrirá nunca.

Las formas de escribir IPv6 que llevan dentro un destino IPv4 – IPv4-mapped (`::ffff:10.0.0.5`), IPv4-compatible (`::10.0.0.5`), NAT64, 6to4, Teredo – se clasifican por la dirección IPv4 a la que llegan, se escriban como se escriban, así que no sirven para colar una dirección prohibida por una autorización del nivel privado.

## Webhooks y workflows

Estos destinos están cubiertos, porque el destino es una URL que escribió un miembro autenticado de tu proyecto:

- Los componentes **API** de los workflows (GET / POST / PUT / PATCH / DELETE)
- El componente **Mattermost** de los workflows
- Las peticiones HTTP que hace el componente de workflow **Custom JavaScript**
- Las notificaciones de webhook del proyecto (incidentes, alertas, monitores, guardia, mantenimiento programado, eventos de páginas de estado)
- Los **webhooks de usuario** de guardia
- Los servidores de push de los teléfonos que reciben sus avisos a través de [UnifiedPush](/docs/self-hosted/push-notifications#push-en-redes-aisladas-con-unifiedpush)
- Los suscriptores por webhook de páginas de estado que añade tu equipo, desde el panel, con una clave de API o mediante un workflow
- Los webhooks de la página **Al enviar** de un formulario

**No** están cubiertos, ni lo estarán nunca: los **suscriptores por webhook que se registran en una página de estado**. Cualquier visitante de una página de estado pública puede registrar uno, así que relajar ese destino permitiría a cualquiera en internet hacer que tu servidor envíe POST a tu red privada. Sus webhooks solo llegan a direcciones públicas, incluso después de que alguien de tu equipo edite uno. Esto no es configurable.

Las conexiones salientes que no son webhooks – fuentes de datos externas, proveedores de LLM, servidores SMTP (los ajustes SMTP de un proyecto y el componente de workflow **Email**), endpoints de tokens OAuth de SMTP, descubrimiento OIDC y pasos HTTP de runbooks – se rigen por separado, mediante `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES`, y ya permiten rangos privados en las instalaciones autoalojadas. Consulta [Otras conexiones salientes](#otras-conexiones-salientes).

### Configurar el servidor de API

Define una o ambas de estas variables en el servidor de API y reinícialo. Están desactivadas por defecto, así que una instancia que no define ninguna se comporta exactamente igual que antes.

| Variable | Valor de Helm | Qué permite |
| --- | --- | --- |
| `ALLOW_PRIVATE_NETWORK_WEBHOOKS` | `webhooks.allowPrivateNetwork` | Todo el nivel privado, cuando vale `true`. |
| `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST` | `webhooks.privateNetworkAllowlist` | Los hosts y CIDR que nombra, sea cual sea su nivel. |

:::tabs
@tab Docker Compose
```bash title="config.env"
ALLOW_PRIVATE_NETWORK_WEBHOOKS=true
PRIVATE_NETWORK_WEBHOOK_ALLOWLIST=mattermost.internal,*.svc.cluster.local,10.20.0.0/16
```
@tab Kubernetes
```yaml title="values.yaml"
webhooks:
  allowPrivateNetwork: true
  privateNetworkAllowlist: "mattermost.internal,10.20.0.0/16"
```
:::

En Docker Compose, `config.env` tiene una línea `ALLOW_PRIVATE_NETWORK_WEBHOOKS=false`: cámbiala en lugar de añadir una segunda y luego ejecuta `npm run start`. En Kubernetes, actualiza la release.

Las entradas de la lista de permitidos pueden separarse con comas, espacios o saltos de línea, y cada una puede ser:

- un nombre de host – `mattermost.internal`
- un comodín – `*.svc.cluster.local` (coincide con los subdominios, no con el sufijo solo)
- una dirección IPv4 o IPv6 – `10.20.30.40`, `fd00::1`
- un CIDR – `10.20.0.0/16`, `fd12:3456::/32`

El esquema, el puerto, la ruta o la información de usuario de una entrada se eliminan, así que pegar la URL de webhook que ya tienes funciona. Una entrada que no es ni un nombre de host ni una dirección, como `10.0.0.256`, no permite nada: el servidor la nombra en su registro al iniciarse.

Un nombre de host incluido en la lista de permitidos se acepta **sin comprobación DNS**: ese es precisamente el motivo de nombrarlo, ya que se espera que se resuelva en algo que la lista de bloqueo rechazaría. Una entrada de dirección se compara con el literal de la URL y con cada dirección que el DNS devuelve para ella.

> [!CAUTION]
> **Nunca pongas `169.254.169.254`, ni ningún rango que la contenga, en la lista de permitidos.** En una VM en la nube, eso da a cada miembro del proyecto las credenciales IAM de tu instancia.

## Otras conexiones salientes

Una segunda protección cubre las conexiones salientes cuyo destino elige un miembro del proyecto pero que no son webhooks:

- fuentes de datos externas (conexiones PostgreSQL, MySQL, SQL Server, ClickHouse, Elasticsearch y API REST), conexiones de eventos de seguridad como Splunk y fuentes de threat intel
- proveedores de LLM, incluido un Ollama o vLLM autoalojado
- servidores SMTP – los ajustes SMTP de un proyecto y el componente de workflow **Email** – y las URL de tokens OAuth de SMTP y de workflows
- el descubrimiento OIDC para el inicio de sesión único
- la verificación de dominios personalizados de páginas de estado y paneles
- los pasos HTTP de runbooks
- la URL de la API de Grafana OnCall de la que lee una importación (**Ajustes del proyecto** > **Avanzado** > **Importar desde otra herramienta**)

Esta protección funciona al revés que los ajustes de webhooks. En una instalación autoalojada **permite** el nivel privado por defecto, porque la base de datos, el servidor de correo o el servidor de modelos a los que se conectan suelen estar en tu propia red. El nivel prohibido – loopback, link-local y el endpoint de metadatos de la nube – se rechaza en cualquier caso, y no existe lista de permitidos para él.

`DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES` la endurece. Ponla en `true` para rechazar también el nivel privado en estas conexiones, por ejemplo cuando los proyectos de tu instancia pertenecen a personas que no deberían llegar a tu red interna:

:::tabs
@tab Docker Compose
```bash title="config.env"
DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES=true
```
@tab Kubernetes
```yaml title="values.yaml"
outboundConnections:
  blockPrivateNetwork: true
```
:::

Este ajuste no se aplica a un proveedor de LLM global, que configura un administrador en lugar de un proyecto (con las variables `GLOBAL_LLM_PROVIDER_*`, el valor `vllm.globalProvider` del chart de Helm, o en el Panel de administración en **Ajustes** > **Proveedores LLM globales**): un proveedor así puede seguir alcanzando direcciones privadas, aunque loopback y link-local también le siguen rechazados.

`true` lo activa, escrito en mayúsculas o minúsculas; cualquier otro valor lo deja desactivado, y OneUptime registra una advertencia que lo nombra. En una instancia con `BILLING_ENABLED=true` está siempre activado, definas lo que definas. No cambia qué destinos permiten los ajustes de webhooks de arriba ni el ajuste de las sondas de abajo; cada barrera se configura por separado. Sí cambia cómo se formulan los rechazos, también para webhooks y peticiones de workflows: con él activado, un nombre de host rechazado se notifica sin decir a qué se resolvió (consulta [Comprobar que funciona](#comprobar-que-funciona)).

En Docker Compose, `config.env` tiene una línea `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES=false` (añádela si tu `config.env` es anterior). Cambia esa línea a `true` en lugar de añadir una segunda y luego ejecuta `npm run start` para que los contenedores se vuelvan a crear con el nuevo valor; `docker compose restart` no vuelve a leer `config.env`. En Kubernetes, defínelo en tu archivo de valores y actualiza la release; el chart lo pasa a los pods de la aplicación y del worker.

Con él activado, un nombre de host rechazado se notifica sin decir a qué se resolvió, por ejemplo _"LLM provider host ollama.internal could not be reached."_ Un nombre que no se resuelve en absoluto recibe el mismo mensaje, para que los miembros del proyecto no puedan usar estos campos para averiguar qué nombres internos existen. Una dirección escrita como IP se sigue nombrando junto con el motivo, por ejemplo _"LLM provider host 10.0.4.12 is not allowed: private network address."_ Con `LOG_LEVEL=DEBUG`, la aplicación registra la dirección a la que se resolvió cada nombre rechazado.

Detrás de un proxy de salida, las conexiones hechas por HTTP pasan por él, como los webhooks: las fuentes de datos y las conexiones de eventos de seguridad que se leen por HTTP, las fuentes de threat intel, los proveedores de LLM, las URL de tokens OAuth, el inicio de sesión único con OIDC, los calendarios externos, los servidores MCP, las copias de seguridad, la verificación de dominios personalizados, los pasos HTTP de runbooks y la importación de Grafana OnCall usan el proxy definido en `HTTPS_PROXY`, `HTTP_PROXY` o `ALL_PROXY`, tanto si se indica con una dirección como con un nombre de host. Un nombre de usuario o una contraseña con un carácter que una URL reserva, como `@`, `:` o `%`, se escribe codificado con porcentajes, como en `http://user:p%40ss@proxy.internal:3128` para la contraseña `p@ss`, y OneUptime inicia sesión con el valor decodificado. OneUptime sigue comprobando primero la dirección y nunca sigue una redirección, pero es el proxy quien resuelve el nombre y abre la conexión, así que rechaza los destinos link-local en el propio proxy, sobre todo `169.254.169.254`. Las solicitudes propias del servidor a los servicios con los que trabaja también pasan por el proxy: el correo a través de Amazon SES, Mailgun, Postmark, Resend, SendGrid y Microsoft Graph, los SMS y las llamadas a través de Twilio, las notificaciones push a la aplicación móvil y a los navegadores, el inicio de sesión con Google y con Microsoft, las reuniones de Zoom, Google Meet y Microsoft Teams, Google SecOps, los marketplaces en la nube y AWS STS para el rol de AWS del propio servidor. El bot de Microsoft Teams también pasa por el proxy: cuando obtiene las claves con las que comprueba cada mensaje de Teams, cuando obtiene sus tokens de Microsoft y cuando responde. Cuando el proxy rechaza una solicitud, el error lo dice, con lo que respondió el proxy (`407` cuando no aceptó el nombre de usuario y la contraseña), y nunca nombra el proxy. Un host de `NO_PROXY` se conecta directamente, en la dirección que comprobó OneUptime cuando comprueba una: pon ahí tus hosts internos, por nombre, por un sufijo como `.corp.example` o por un rango de direcciones como `10.0.0.0/8`. El cliente propio de Twilio solo leía `HTTP_PROXY`: cuando es el único proxy definido, los SMS y las llamadas siguen pasando por él, y el servidor registra una vez que sus otras solicitudes HTTPS van directamente. El servicio de metadatos de instancia de EC2 y los agentes de ECS y EKS Pod Identity, que dan al servidor sus propias credenciales de AWS, solo responden a esta máquina, así que siempre se consultan directamente. Las conexiones de bases de datos y SMTP y los servidores Git siempre se conectan directamente, sin proxy.

## Detrás de un proxy de salida

Define el proxy en un solo lugar:

:::tabs
@tab Docker Compose
```bash title="config.env"
HTTPS_PROXY=http://proxy.corp.example:3128
HTTP_PROXY=http://proxy.corp.example:3128
NO_PROXY=.corp.example,10.0.0.0/8
```
@tab Kubernetes
```yaml title="values.yaml"
outboundProxy:
  httpsProxy: http://proxy.corp.example:3128
  httpProxy: http://proxy.corp.example:3128
  noProxy: .corp.example,10.0.0.0/8
```
:::

En Docker Compose, los usan la aplicación y el Runner global, y también el worker, el critical worker y el telemetry writer de la superposición de escala. La sonda usa `GLOBAL_PROBE_1_HTTPS_PROXY_URL` y los ajustes que la acompañan, y el daemon de Docker, un proxy propio: consulta [Detrás de un proxy de salida](/docs/installation/docker-compose#detrás-de-un-proxy-de-salida). Ejecuta `npm start` después de cambiarlos. En Kubernetes, el chart los define en cada pod que ejecuta código de OneUptime, incluidos el Runner global y las sondas: consulta [Detrás de un proxy de salida](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#behind-an-outbound-proxy) en la referencia del chart.

Los servicios propios de OneUptime siempre se alcanzan directamente, diga lo que diga `NO_PROXY`, así que no hace falta incluirlos ahí. Son los hosts que nombran `SERVER_APP_HOSTNAME`, `SERVER_HOME_HOSTNAME`, `DATABASE_HOST`, `CLICKHOUSE_HOST`, `VALKEY_HOST` y `TELEMETRY_WRITER_URL`, y cada Service de Kubernetes: un nombre que termina en `.svc`, o en `.svc.cluster.local` (`.svc.` y el dominio de tu clúster, cuando tiene otro). Esta máquina (`localhost`, `127.0.0.1` y `::1`) también se alcanza directamente, salvo que el proxy se ejecute en ella. Incluye tus otros hosts internos en `NO_PROXY`, como una API a la que llama un webhook o un paso HTTP de un runbook.

Al propio proxy se puede llegar por TLS: su URL empieza entonces por `https://`. OneUptime comprueba también el certificado de un proxy así. **Permitir certificados autofirmados** y el **Certificado de la CA** de un paso se refieren al servidor al que va una solicitud, nunca al proxy. Si tu propia autoridad de certificación firmó el certificado del proxy, haz que OneUptime confíe en esa autoridad, como dice la sección siguiente.

Para ver qué usa el servidor, abre el Paquete de soporte en el Admin Dashboard. Su `outboundProxy` nombra el proxy por host y puerto, nunca su nombre de usuario ni su contraseña, y lista los hosts que se alcanzan directamente diga lo que diga `NO_PROXY`.

Para ver qué pasa, abre **Red y dominios** en **Estado de OneUptime**, en el Admin Dashboard, y elige **Volver a ejecutar**. Su tarjeta **Saliente** se conecta a cada servicio que usan tus ajustes, como lo hacen las propias solicitudes de OneUptime, y dice para cada uno si fue directamente o a través del proxy, y qué lo detuvo: un nombre que no se resuelve, un cortafuegos que rechaza o descarta la conexión, el proxy que rechaza el túnel (`407` cuando no aceptó el nombre de usuario y la contraseña) o un certificado firmado por una autoridad en la que el servidor no confía.

## Confiar en tu propia autoridad de certificación

OneUptime rechaza un servidor cuyo certificado firmó tu propia autoridad de certificación hasta que confía en esa autoridad: un webhook interno, un relay SMTP, un proveedor de SSO, un sitio que monitoriza una sonda o un proxy que inspecciona TLS. Dale el certificado de la autoridad, en formato PEM, con un solo ajuste:

:::tabs
@tab Docker Compose
```bash title="config.env"
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```
@tab Kubernetes
```yaml title="values.yaml"
ssl:
  trustedCaBundle:
    existingConfigMap: corp-ca
    key: ca.crt
```
:::

En Docker Compose, el archivo está en el servidor, y Docker Compose lo monta en cada contenedor que ejecuta código de OneUptime: consulta [Confiar en tu propia autoridad de certificación](/docs/installation/docker-compose#confiar-en-tu-propia-autoridad-de-certificación). Ejecuta `npm start` después de definirlo. En Kubernetes, el chart monta el ConfigMap, o el Secret que nombra `existingSecret`, en cada pod que ejecuta código de OneUptime, incluidos el Runner global y las sondas. `pem` acepta en su lugar los propios certificados: consulta [Confiar en tu propia autoridad de certificación](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#trust-your-own-certificate-authority) en la referencia del chart. En cualquier caso, OneUptime confía en tus autoridades de certificación además de en las públicas, y también lo hacen los navegadores de los monitores sintéticos.

`NODE_EXTRA_CA_CERTS` en `config.env` no llega a ningún contenedor. Desactivar las comprobaciones de certificados, con `NODE_TLS_REJECT_UNAUTHORIZED=0` o con el `ssl.skipVerification` del chart, permite que cualquiera en la red lea y cambie lo que envía OneUptime. **Estado de OneUptime**, en el Admin Dashboard, lo señala y nombra el ajuste de arriba para tu instalación.

## Sondas y monitores

Se ven afectados cinco tipos de monitor: **API**, **Sitio web**, **Página de estado externa**, **Código JavaScript personalizado** y **Monitor sintético**. En una sonda estándar pueden alcanzar destinos HTTP(S) públicos, pero rechazan el espacio de direcciones privado. Los monitores API, Sitio web y Página de estado externa validan y fijan los resultados DNS en cada conexión y revalidan cada redirección; Código JavaScript personalizado aplica la misma política de direcciones en el puente de su sandbox; el navegador de un monitor sintético y las solicitudes HTTP de su script salen todos a través de un proxy de la sonda que la aplica a cada página, solicitud, WebSocket y redirección, y que solo se conecta a la dirección que comprobó; una navegación que rechaza falla con el motivo como error del script, y se nombra en el registro de la ejecución.

El interruptor lo lee el **proceso de la sonda desde su propio entorno**, no desde el del servidor de API, y cada sonda lo lee: las incluidas con Docker Compose, las que despliega el chart de Helm y cualquier [sonda personalizada](/docs/probe/custom-probe) que ejecutes tú. Quien despliega una sonda controla su entorno y es quien sabe qué red puede ver esa sonda: una sonda personalizada suele ser otra máquina, a menudo gestionada por otra persona, y nunca lee la configuración del servidor de API.

:::tabs
@tab Docker Compose
`config.env` ya tiene una línea `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false`: cambia esa línea a `true` en lugar de añadir una segunda, porque cuando una variable aparece dos veces gana la última línea. Después ejecuta `npm run start`, que vuelve a crear los contenedores con el nuevo valor; `docker compose restart` no vuelve a leer `config.env`. Todas las sondas incluidas leen esa misma línea, así que se aplica a `probe-1` y, si tu stack ejecuta una segunda sonda, a `probe-2`.

```bash title="config.env"
PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true
```
@tab Kubernetes
Defínelo por sonda en tu archivo de valores y actualiza la release. Cada entrada bajo `probes:` es una sonda distinta, así que defínelo en cada una que deba alcanzar direcciones privadas:

```yaml title="values.yaml"
probes:
  one:
    allowPrivateNetworkMonitors: true
```
:::

En una sonda personalizada, define `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true` en el entorno propio de esa sonda y reiníciala. El valor debe ser exactamente `true`; cualquier otro, como `TRUE` o `1`, deja el interruptor desactivado, y la sonda lo indica con una advertencia al arrancar, sea cual sea el valor de `LOG_LEVEL`.

Las sondas incluidas son **sondas globales**: se registran con el `REGISTER_PROBE_KEY` de la instancia, y cualquier proyecto de la instancia puede seleccionarlas. Activar el interruptor en una sonda incluida permite, por tanto, que los monitores de **cada proyecto de la instancia** alcancen direcciones privadas a través de ella. Eso es normalmente lo que quiere una instalación de un solo equipo. Donde los proyectos no deban compartir ese alcance – equipos separados o clientes que alojas –, déjalo desactivado en las sondas incluidas y despliega en su lugar una sonda privada (personalizada) dentro de cada red, activada solo allí.

Hay una excepción. Una sonda que se registra con `REGISTER_PROBE_KEY` y tiene `BILLING_ENABLED=true` en su propio entorno – una sonda global del producto alojado con registro abierto, donde cualquiera puede registrarse y todos los proyectos comparten las sondas globales – sigue siendo solo pública incluso con el interruptor activado, y registra al arrancar una advertencia de que no lo tiene en cuenta. Las sondas incluidas con Docker Compose y el chart de Helm reciben automáticamente el `BILLING_ENABLED` de la instancia; dáselo a cualquier otra sonda `REGISTER_PROBE_KEY` que ejecutes para una instancia así. Una sonda no puede saber de ninguna otra forma que es global, así que una sonda global creada en el Panel de administración y ejecutada con `PROBE_ID` y `PROBE_KEY` respeta el interruptor como una privada: no lo actives allí si los proyectos no deben compartir la red de esa sonda. Una sonda privada respeta el interruptor en cualquier instancia.

Cada sonda registra al arrancar su política efectiva de red privada: si la supervisión de red privada está activada o desactivada, y por qué. Un valor que no se tiene en cuenta, y una sonda global que el interruptor abre a todos los proyectos, se registran como advertencias con cualquier `LOG_LEVEL`. La línea habitual de activado o desactivado, y el JSON `Settings of this probe` que registra la misma decisión bajo `allowPrivateNetworkMonitors`, se registran con `LOG_LEVEL=INFO`, el valor predeterminado de Docker Compose y del chart de Helm. Una instalación de Docker Compose hecha antes de ese valor predeterminado puede seguir funcionando con `LOG_LEVEL=ERROR`, que no los muestra: define `LOG_LEVEL=INFO` para verlos allí. Revisa primero ese registro cuando un monitor en una sonda que acabas de cambiar sigue siendo rechazado.

Activarlo **no** abre el loopback, el link-local ni el endpoint de metadatos de la nube. Esos siguen rechazados en todas las sondas, lo que importa sobre todo en las sondas que se ejecutan en una red que no pertenece al autor del monitor.

> [!WARNING]
> Déjalo desactivado en las sondas que operas en nombre de otras personas.

Detrás de un proxy de salida (`HTTPS_PROXY_URL`, `HTTP_PROXY_URL`), una sonda envía a través de él las solicitudes HTTP de sus monitores, salvo las de los hosts que nombra su `NO_PROXY`, y un proxy fuera de tu red normalmente no puede llegar a una dirección privada. Enumera esos hosts en el `NO_PROXY` de la sonda como los enumeras para el servidor: por nombre, por un sufijo como `.corp.example` o por un rango de direcciones como `10.0.0.0/8`. Un rango coincide con un monitor cuya URL contiene una dirección de ese rango, no con un nombre de host que se resuelve a una de ellas. Todos los monitores de la sonda leen la lista de la misma manera: consulta [Conectarse a través de un proxy](/docs/probe/custom-probe#conectarse-a-través-de-un-proxy). Las solicitudes de los monitores Custom Code van directamente, sin el proxy.

## Comprobar que funciona

Vuelve a ejecutar el workflow o el monitor. Si sigue rechazado, el mensaje de error nombra qué barrera está cerrada:

- _"...points to a private network address and is not allowed. Self-hosted instances can allow this by setting `ALLOW_PRIVATE_NETWORK_WEBHOOKS`..."_ – falta el ajuste del servidor de API.
- _"...is not allowed. This subscriber signed up on the status page, so its webhook must be on the public internet."_, o _"...is not allowed. Use a webhook URL on the public internet."_ en la propia página de estado – el webhook pertenece a un suscriptor que se registró en la página de estado, algo que ningún ajuste cubre. Haz que tu equipo lo añada en su lugar como suscriptor por webhook, desde el panel, con una clave de API o mediante un workflow.
- _"...private network address... Set PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true on the probe running this monitor to allow it."_ – una sonda privada (personalizada) ejecutó el monitor y su interruptor está desactivado. Ten en cuenta que se define en la sonda, no en el servidor de API.
- _"...private network address... Set PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true on the probe running this monitor to allow it (probes.<name>.allowPrivateNetworkMonitors in the Helm chart). This is a global probe, so that allows it for every project on this instance; otherwise, select a private probe deployed on that network."_ – una sonda incluida (global) ejecutó el monitor y su interruptor está desactivado. Actívalo para esa sonda como se describe arriba si todos los proyectos de la instancia pueden alcanzar esa red; si no, selecciona una sonda privada en el monitor.
- _"...Global probes cannot monitor private network addresses. Deploy and select a private probe for this target."_ – una sonda global con `BILLING_ENABLED=true` en su entorno ejecutó el monitor. Las sondas globales registradas automáticamente siguen ahí siendo solo públicas, diga lo que diga su interruptor; despliega una sonda privada dentro de la red del destino y selecciónala en el monitor.
- _"Monitor target host ... could not be reached."_ – un monitor de tipo API, Sitio web, Página de estado externa o Monitor sintético cuyo destino es un **nombre de host** informa de esto tanto cuando el nombre se resuelve en una dirección rechazada como cuando falla el DNS, para que un monitor no pueda usarse para mapear qué nombres internos existen. Los detalles del error que se muestran con él mencionan `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` en ambos casos; no dicen cuál se dio. Si el nombre apunta a una dirección privada, revisa en el registro de arranque de la sonda su política de red privada; si está desactivada, la solución es la misma que para los mensajes de arriba. Con `LOG_LEVEL=DEBUG`, la sonda también registra el motivo exacto de cada nombre rechazado.
- _"Request URL could not be reached."_ – la misma regla para un monitor **Código JavaScript personalizado**: un script que pide un **nombre de host** recibe esto tanto cuando el nombre se resuelve en una dirección rechazada como cuando falla el DNS. Con `LOG_LEVEL=DEBUG`, la sonda registra el motivo exacto.
- _"Webhook URL could not be reached."_ o, desde un workflow, _"Request URL could not be reached."_ – la instancia se ejecuta con `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES=true` (o `BILLING_ENABLED=true`), así que un **nombre de host** rechazado no se explica: o se resolvió en una dirección rechazada o no se resolvió en absoluto. Con `LOG_LEVEL=DEBUG`, la aplicación o el worker registran cuál de los dos, y la dirección.
- _"...points to a private, loopback, or link-local address and is not allowed."_ – el destino está en el nivel prohibido. Para un webhook, nombra el host o CIDR exacto en `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST` si de verdad lo necesitas. Para un monitor, no hay excepción.
- _"...hostname could not be resolved via DNS."_ – el contenedor no puede resolver el nombre. Comprueba que comparte una red con el destino.

## Notas de seguridad

Abrir esto cambia de verdad lo que tu instancia de OneUptime puede llegar a alcanzar, así que conviene hacerlo de forma deliberada:

- **Prefiere la lista de permitidos al interruptor general.** Nombrar `mattermost.internal` es una autorización mucho menor que abrir todas las direcciones RFC-1918.
- **Cualquiera que pueda crear un workflow o un monitor de tipo API, Sitio web, Página de estado externa, Código JavaScript personalizado o Monitor sintético, o añadir un suscriptor a una página de estado, puede alcanzar todo lo que hayas permitido.** Trata la pertenencia a esos proyectos en consecuencia.
- **El cuerpo de la respuesta vuelve.** Un componente API de workflow devuelve el estado, las cabeceras y el cuerpo al registro del workflow, así que un host permitido se puede leer, no solo escribir.
- **Las redirecciones nunca se siguen** en las peticiones de webhook, así que un host público permitido no puede rebotar el servidor a uno interno en un segundo salto.
- **OneUptime se conecta a la dirección que comprobó.** El nombre de host de un webhook se resuelve una vez, cuando se comprueba su URL, y la petición va a una dirección que esa resolución aprobó, así que un nombre que un momento después responde otra cosa (DNS rebinding) nunca recibe la conexión. TLS sigue comprobando el certificado contra el nombre de la URL.
- **A través de un proxy de salida, quien se conecta es el proxy.** Si el servidor de API envía a través de un proxy definido en `HTTPS_PROXY`, `HTTP_PROXY` o `ALL_PROXY` (salvo los hosts de `NO_PROXY`), los webhooks siguen pasando por él: OneUptime sigue comprobando primero la dirección y nunca sigue una redirección, pero es el proxy quien resuelve el nombre y abre la conexión. Rechaza los destinos privados y link-local en el propio proxy, sobre todo `169.254.169.254`.
- **Limita por sonda en lugar de a toda la instancia siempre que puedas.** Una sonda desplegada dentro de una red es una autorización más estrecha que abrir la salida del servidor de API.

## Próximos pasos

:::cards
- [Sondas personalizadas](/docs/probe/custom-probe): Ejecuta una sonda dentro de la red que debe comprobar.
- [Configuración de workflows](/docs/workflows/configuration): Qué pueden alcanzar y hacer los pasos de un workflow.
- [Proveedores de LLM](/docs/ai/llm-provider): Conecta OneUptime AI a un modelo de tu red.
- [Arquitectura](/docs/self-hosted/architecture): Qué parte de una instalación autoalojada hace cada conexión.
- [Detrás de una VPN o un cortafuegos](/docs/self-hosted/behind-a-firewall): El camino inverso: qué llega a tu servidor desde fuera.
:::
