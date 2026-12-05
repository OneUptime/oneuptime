# Arquitectura

Una instalación autoalojada de OneUptime es un puñado de contenedores: un ingress por el que entra cada petición, una imagen de aplicación que hace el trabajo, sondas que ejecutan las comprobaciones de tus monitores y tres almacenes de datos. Esta página muestra cómo encajan, qué hace cada uno y qué conexiones atraviesan tu red.

```mermaid title="Una instalación autoalojada de OneUptime"
flowchart TB
    People["Personas y<br/>navegadores"]
    Senders["Emisores de<br/>telemetría:<br/>OpenTelemetry,<br/>Fluent Bit,<br/>syslog, agentes"]
    Targets["Lo que<br/>monitorizas:<br/>interno y público"]
    subgraph Install["Tu red"]
        direction TB
        Ingress["Ingress<br/>(Nginx, TLS)"]
        App["Aplicación<br/>paneles, páginas<br/>de estado,<br/>API, ingesta,<br/>trabajos en<br/>segundo plano"]
        Runner["Runner global"]
        Probe["Sondas"]
        subgraph Data["Almacenes de datos"]
            direction LR
            Postgres[("PostgreSQL<br/>configuración<br/>y estado")]
            ClickHouse[("ClickHouse<br/>logs, métricas,<br/>trazas")]
            Valkey[("Valkey<br/>caché y<br/>colas")]
        end
    end
    People -->|"HTTPS"| Ingress
    Senders -->|"OTLP, HTTPS"| Ingress
    Ingress --> App
    Runner -->|"reclamar<br/>trabajos,<br/>enviar<br/>resultados"| App
    Probe -->|"recoger<br/>trabajo,<br/>enviar<br/>resultados"| App
    Probe -->|"HTTP, TCP, ping,<br/>DNS, SNMP"| Targets
    App --> Postgres
    App --> ClickHouse
    App --> Valkey
    Targets ~~~ Probe
```

## Qué muestra

- Las personas llegan a OneUptime a través del **ingress**, que termina TLS y dirige cada petición a la aplicación: el Dashboard, las páginas de estado, la API y cada endpoint de ingesta al que se envía telemetría.
- La **aplicación** lee y escribe su estado en PostgreSQL, guarda la telemetría en ClickHouse y usa Valkey (el fork con licencia BSD de Redis 7.2) como caché y para las colas que procesan sus trabajos en segundo plano.
- Las **sondas** pueden ejecutarse dentro de tu clúster (recomendado) y/o en otro punto de tu red. Pueden monitorizar:
  - Servicios internos/privados detrás de tu cortafuegos.
  - Recursos externos/públicos en internet.
- Los resultados de las sondas se envían a la aplicación, se encolan en Valkey y los trabajos en segundo plano los procesan hacia tus almacenes de datos. Una sonda situada en otro punto de tu red llega a la aplicación a través del ingress, en tu URL de OneUptime.
- La telemetría (métricas, trazas, logs y más) la ingiere la misma aplicación y se guarda en ClickHouse.

> [!NOTE]
> Si usas PostgreSQL, Valkey (o Redis) o ClickHouse externos en lugar de los incluidos, la aplicación se conecta a tus endpoints externos. El flujo lógico sigue siendo el mismo.

## Los componentes

| Componente | Servicio de Docker Compose | Chart de Helm | Qué hace |
| --- | --- | --- | --- |
| Ingress | `ingress` | `nginx` | Termina TLS, sirve tu nombre de host y los dominios de tus páginas de estado, y dirige cada petición a la aplicación. |
| Aplicación | `app` | `app` | El Dashboard, las páginas de estado, los endpoints de API e ingesta y, salvo que los separes, los trabajos en segundo plano. |
| Worker | Parte de `app` | `worker` (desactivado por defecto) | Los trabajos en segundo plano, en sus propios pods, para que el procesamiento intenso de colas nunca compita con las peticiones a la API. |
| Critical worker | Part of `app` | `criticalWorker` (on from the medium scale profile up) | On-call paging and escalations, the probes' results, the telemetry monitors' evaluations and new incidents' follow-ups, in pods of their own, so a flood of telemetry cannot slow them. |
| Telemetry writer | Parte de `app` | `telemetryWriter` (desactivado por defecto) | Un nivel de tamaño fijo que hace cada inserción en ClickHouse, para que las inserciones se mantengan acotadas por mucho que escalen los workers. |
| Sonda | `probe-1` | `probes` | Ejecuta las comprobaciones de los monitores y devuelve los resultados. Cada sonda incluida es una sonda global que pueden usar todos los proyectos. |
| Runner global | `global-runner` | `globalRunner` | Un [Runner global](/docs/runbooks/agents#runners-globales): ejecuta los pasos JavaScript de todos los proyectos que no eligen un Runner propio, cada uno en un sandbox que solo llega a internet, y las correcciones de código de OneUptime AI en cada repositorio de código que no elige ninguno. Tiene su propia clave y nada más del servidor. Los pasos Bash, SSH y kubectl se ejecutan en [Runners](/docs/runbooks/agents) que instalas donde deban ejecutarse. |
| PostgreSQL | `postgres` | `postgresql`, o `postgresOperator.cnpg` | Proyectos, monitores, incidentes, usuarios y todos los demás ajustes y estados. |
| ClickHouse | `clickhouse` | `clickhouse`, o `clickhouseOperator.altinity` | Logs, métricas, trazas, excepciones, perfiles y logs de monitores. |
| Valkey | `valkey` | `valkey` | La caché, las colas de trabajos y el estado de corta duración, como los acuses de push pendientes. |
| ClamAV | `clamav` | `clamav` (desactivado por defecto) | Analiza en busca de malware los archivos que envían las personas antes de guardarlos. Solo se ejecuta si lo activa: `COMPOSE_PROFILES=clamav` con Docker Compose, `clamav.enabled` con Helm. |

Todos los roles de la aplicación son la misma imagen: Docker Compose los ejecuta en un solo contenedor `app`, y el chart de Helm puede ejecutar el worker y el telemetry writer como despliegues propios. Para dimensionar cada nivel, consulta [Dimensionamiento y planificación de capacidad](/docs/installation/sizing).

## Conexiones que salen de tu red

Se hacen cuatro conexiones a menos que cambies un ajuste:

- Una vez al día, la aplicación pregunta a la API de GitHub (`api.github.com`) si hay una versión más reciente. También lee los avisos de seguridad que ha publicado OneUptime, para que tus administradores maestros sepan cuándo alguno afecta a la versión que ejecutas ([Comprobaciones de actualizaciones y seguridad](/docs/self-hosted/update-checks)). Para desactivarlo, establece `updateCheck.disabled: true` en el chart de Helm, o `DISABLE_UPDATE_CHECK=true` en `config.env` con Docker Compose.
- Una vez al día, la aplicación comunica a `oneuptime.com` la dirección de tu instalación y la versión que ejecuta, para que OneUptime sepa qué instalaciones siguen ejecutando una versión con un problema de seguridad. No se envía nada sobre tus usuarios, proyectos o datos de monitorización. Para desactivarlo, establece `instanceCheckIn.disabled: true` en el chart de Helm, o `DISABLE_INSTANCE_CHECK_IN=true` en `config.env` con Docker Compose.
- Registrarse con «Notificarme sobre parches de seguridad y nuevas versiones» marcado, como está al principio, envía a `oneuptime.com` el nombre y el correo de la persona, la empresa y el teléfono que haya indicado, y la dirección y la versión de tu instalación. Desmárcalo en una red sin acceso a internet. Con la llamada diaria de arriba desactivada, el formulario ya no lo ofrece y no se envía nada.
- En Kubernetes, las sondas recurren a los resolutores públicos `8.8.8.8` y `1.1.1.1` después del DNS de tu propio clúster. Establece `dnsConfig.nameservers` en `[]` para que todas las consultas se queden en tu propio DNS.

Todo lo demás solo se conecta hacia fuera cuando lo activas, y cada conexión tiene una página que indica las direcciones exactas que hay que permitir:

| Conexión saliente | Se usa para | Dónde leer más |
| --- | --- | --- |
| Correo (SMTP, o la API de SendGrid) | Notificaciones e invitaciones | [SMTP](/docs/emails/smtp) |
| Twilio | SMS y llamadas telefónicas | [Integración con Twilio](/docs/self-hosted/twilio-integration) |
| El relé de push de OneUptime, o Expo | Notificaciones push móviles | [Notificaciones push](/docs/self-hosted/push-notifications) |
| Slack y Microsoft Teams | Notificaciones y acciones en el espacio de trabajo | [Integración con Slack](/docs/self-hosted/slack-integration) |
| Un proveedor de LLM, como OpenAI, Anthropic, Microsoft Foundry o un modelo que ejecutas tú mismo | OneUptime AI | [Proveedores de LLM](/docs/ai/llm-provider) |
| `oneuptime.com` | Activar una licencia Enterprise en línea | [Edición Enterprise](/docs/self-hosted/enterprise) |
| Let's Encrypt | Certificados que OneUptime pide por su cuenta: para la dirección de tu instalación con `PROVISION_SSL=true` (`ssl.provision` en el chart de Helm) y para los dominios propios de las páginas de estado | [Certificados de páginas de estado](/docs/status-pages/branding-and-domains#certificados-ssl) |
| Actualizaciones de firmas de ClamAV, desde `database.clamav.net` | Análisis de malware de los archivos que envían las personas, cuando activas el ClamAV incluido con OneUptime | [Análisis de malware](/docs/forms/sharing-and-security#análisis-de-malware) |

Las conexiones en sentido contrario – SendGrid entregando correo entrante, Slack y Microsoft Teams devolviendo llamadas – necesitan que el ingress sea accesible desde internet. Qué direcciones privadas pueden alcanzar la aplicación y las sondas lo decides tú: consulta [Acceso a red privada](/docs/self-hosted/private-network-access).

El logotipo de OneUptime va dentro de cada correo que envía OneUptime, así que se ve incluso en una red sin acceso a internet, y abrir un correo no le pide nada a ningún otro host. Un logotipo que subes tú también va dentro del correo: tu propio logotipo cuando es un PNG, JPEG o GIF, y el logotipo de una página de estado cuando es un PNG, JPEG, GIF, WebP o SVG, que OneUptime convierte en una imagen del tamaño de la cabecera del correo. Cualquier otra imagen que subas se muestra desde tu URL de OneUptime, a la que deben poder acceder quienes lean esos correos, y lo mismo pasa con el logotipo SVG de una página de estado cuyas palabras son texto y no formas.

## Próximos pasos

:::cards
- [Docker Compose](/docs/installation/docker-compose): Instala todos los componentes en una sola máquina.
- [Dimensionamiento y planificación de capacidad](/docs/installation/sizing): Cuánta CPU, memoria y disco necesita cada nivel.
- [Sondas personalizadas](/docs/probe/custom-probe): Ejecuta una sonda dentro de otra red.
- [Edición Enterprise](/docs/self-hosted/enterprise): Qué añaden las imágenes Enterprise y cómo funcionan las licencias.
:::
