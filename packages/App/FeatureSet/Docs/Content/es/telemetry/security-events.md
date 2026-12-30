# Eventos de seguridad (SIEM)

OneUptime guarda los eventos de seguridad junto a tus registros, trazas y métricas, y da a cada uno la misma forma, [OCSF](https://schema.ocsf.io/) (el Open Cybersecurity Schema Framework), sea cual sea el formato en que llegó. Envía eventos desde cualquier origen, búscalos y encuentra los importantes con reglas de detección Sigma, inteligencia de amenazas y monitores. Lo que encuentran se convierte en [casos](/docs/telemetry/security-cases) que gestionar, y los playbooks responden a ellos.

:::cards
- [Enviar eventos](#enviar-eventos-de-seguridad): Un POST HTTPS, una salida de Fluent Bit o una conexión con un producto de seguridad.
- [Buscar y correlacionar](#explorar-los-eventos-de-seguridad): El explorador de eventos y el grafo de correlación.
- [Cacerías](#cacerías): Búsquedas guardadas que se ejecutan según una programación y avisan a personas cuando encuentran algo.
- [Reglas de detección](#reglas-de-detección): Reglas Sigma que abren casos y alertas.
- [Monitores](#monitores-de-eventos-de-seguridad): Recuentos sobre una ventana deslizante, con un estado que se recupera.
:::

## Cómo funciona

```mermaid title="De un origen de seguridad a una alerta"
flowchart TB
    subgraph sources["Orígenes"]
        direction LR
        api["API de ingesta"] ~~~ connections["Conexiones: Sentinel,<br/>CrowdStrike y más"]
    end
    sources --> normalize["Normalizados a OCSF,<br/>marcados con threat intel"]
    normalize --> events["Eventos de seguridad"]
    events --> rules["Reglas de detección<br/>(Sigma)"]
    events --> monitors["Monitores de eventos<br/>de seguridad"]
    rules --> act["Casos, alertas<br/>y hallazgos"]
    monitors --> act
```

Abre **Productos → Eventos de seguridad**, en **Seguridad**. Su menú tiene una sección para cada parte de la seguridad, y una página propia para cada cosa que contiene:

| Página | Sección | Para qué sirve |
| --- | --- | --- |
| **Vista general** | Vista general | Cómo está configurada la seguridad, qué necesita a alguien ahora y con qué rapidez se gestionan los casos |
| **Casos abiertos** | Casos de seguridad | La cola: cada caso aún no cerrado, agrupado según de qué trata |
| **Asignados a mí** | Casos de seguridad | Los casos abiertos asignados a ti |
| **Sin asignar** | Casos de seguridad | Los casos abiertos que nadie ha tomado |
| **Casos cerrados** | Casos de seguridad | Los casos cerrados con un veredicto, los más recientes primero |
| **Todos los casos** | Casos de seguridad | Cada caso, abierto o cerrado |
| **Eventos** | Eventos | Buscar y filtrar todos los eventos, y abrir uno para ver todos sus campos |
| **Cacerías** | Eventos | Búsquedas guardadas desde Eventos, abiertas de nuevo con un clic o ejecutadas según una programación que avisa a personas cuando encuentran algo |
| **Biblioteca de cacerías** | Eventos | Cacerías listas para usar que puedes probar en Eventos o añadir a tus cacerías, cada una con los eventos que lee y si llegan |
| **Campañas** | Eventos | Cada dirección que envió solicitudes de ataque, y si alguna de sus solicitudes pasó |
| **Riesgo de entidades** | Eventos | Cada usuario, host y dirección, puntuado por lo encontrado sobre él esta semana, primero los de mayor riesgo |
| **Correlacionar** | Eventos | Un grafo de los eventos que comparten un host, un usuario o una dirección IP |
| **Reglas de detección** | Detecciones | Reglas Sigma que se ejecutan según una programación y abren casos |
| **Excepciones de regla** | Detecciones | Lo que tus reglas omiten a propósito, como un escáner o una prueba planificada, cada cosa con quién la añadió y por qué |
| **Listas de seguimiento** | Detecciones | Las listas con las que comparan tus reglas, como usuarios VIP, hosts críticos, hashes de archivos maliciosos conocidos y las direcciones desde las que los administradores pueden iniciar sesión |
| **Biblioteca de reglas** | Detecciones | Reglas de detección listas para añadir, cada una con los eventos que lee y si llegan, con las recomendadas marcadas |
| **Inteligencia de amenazas** | Detecciones | Feeds STIX/TAXII de indicadores maliciosos conocidos |
| **Cobertura de ATT&CK** | Detecciones | Las técnicas de MITRE ATT&CK que cubren tus reglas |
| **Playbooks** | Playbooks | Pasos que se ejecutan sobre los casos, por sí solos o a mano |
| **Aprobaciones** | Playbooks | Los pasos de playbook que esperan que alguien los apruebe o los rechace |
| **Ejecuciones** | Playbooks | Lo que hizo cada playbook, paso a paso |
| **Respuesta automática** | Playbooks | Las políticas que someten a desafío o bloquean una dirección que ataca en cuanto se hace la detección, cada una con su periodo de prueba y sus salvaguardas |
| **Lista de bloqueo** | Playbooks | Las direcciones que bloquea tu proyecto, hasta cuándo y dónde se aplica cada bloqueo |
| **Feeds de lista de bloqueo** | Playbooks | Las URL secretas desde las que tus firewalls y proxies leen la lista de bloqueo, y sus obtenciones |
| **Entidades protegidas** | Playbooks | Los usuarios, hosts y direcciones a los que ningún playbook aplica contención y ningún bloqueo afecta |
| **Ajustes** | IA | Si OneUptime AI clasifica cada caso nuevo |
| **Conexiones** | Conexiones | Sus registros, los productos de seguridad que consulta OneUptime y los SIEM a los que envía |
| **Guía de configuración** | Conexiones | Fragmentos para enviar eventos, rellenados con tu clave de ingesta |
| **Prioridades de casos** | Ajustes | Lo urgente que es un caso: las prioridades propias del proyecto, la más urgente primero |
| **Objetivos de respuesta** | Ajustes | Lo rápido que hay que hacerse cargo de un caso de cada prioridad y contenerlo |
| **Estados de casos** | Ajustes | Los pasos por los que pasa un caso, y qué cuenta un caso en cada uno |
| **Campos personalizados** | Ajustes | Los campos que tu equipo rellena en cada caso, como la unidad de negocio a la que se refiere |
| **Plantillas de notas** | Ajustes | Texto listo para usar en las notas que tu equipo escribe en sus casos |
| **Numeración** | Ajustes | El texto delante de los números de caso y el número que recibe el próximo caso |
| **Puntuación de riesgo** | Ajustes | Si el riesgo de una entidad abre un caso, con qué riesgo, y cuánto importa cada entidad |
| **Solicitudes de borrado** | Ajustes | Las personas borradas a petición, y lo que cambió cada borrado |

**Detecciones**, **Playbooks**, **IA**, **Conexiones** y **Ajustes**, que se configuran una vez, quedan plegadas hasta que las abres. ¿Empieza con la seguridad? [Primeros pasos con la seguridad](/docs/telemetry/security-getting-started) la configura en dos clics.

## Antes de empezar

Los datos de seguridad solo los leen los roles Propietario del proyecto y Administrador del proyecto y los tres roles de seguridad; los demás roles no ven nada en Eventos de seguridad. Consulta [Roles](/docs/permissions/reference#roles).

| Rol | Qué puede hacer |
| --- | --- |
| Administrador de seguridad | Todo: eventos, casos, playbooks, reglas de detección, feeds de inteligencia de amenazas y conexiones |
| Miembro de seguridad | Leer eventos e inteligencia de amenazas, gestionar casos, ejecutar playbooks y aprobar sus pasos, bloquear direcciones, y crear, cambiar y eliminar reglas de detección y feeds. No puede configurar playbooks ni conexiones, ni eliminar datos de seguridad. |
| Visor de seguridad | Leer eventos, casos, playbooks, la lista de bloqueo, reglas, feeds, indicadores y conexiones |

## Enviar eventos de seguridad

:::steps
### Crea una clave de ingesta

Abre **Ajustes del proyecto → Telemetría y APM → Claves de ingesta** y haz clic en **Crear clave de ingesta**. Los eventos de seguridad usan las mismas claves que el resto de tu telemetría.

### Envía tus eventos

Envía JSON a `/security-events/v1/ingest` con la clave en `x-oneuptime-token`:

:::tabs
@tab OCSF
```bash
curl -X POST "https://oneuptime.com/security-events/v1/ingest?format=ocsf" \
  -H "Content-Type: application/json" \
  -H "x-oneuptime-token: YOUR_INGESTION_TOKEN" \
  -H "x-oneuptime-service-name: my-security-source" \
  -d '{ "events": [ { "class_uid": 3002, "severity_id": 4, "status": "Failure", "message": "Failed logon for alice", "actor": { "user": { "name": "alice" } }, "src_endpoint": { "ip": "203.0.113.7", "hostname": "laptop-alice" } } ] }'
```
@tab Google UDM
```bash
curl -X POST "https://oneuptime.com/security-events/v1/ingest?format=udm" \
  -H "Content-Type: application/json" \
  -H "x-oneuptime-token: YOUR_INGESTION_TOKEN" \
  -d '{ "events": [ { "metadata": { "event_type": "USER_LOGIN" }, "principal": { "hostname": "laptop-alice", "user": { "userid": "alice" }, "ip": ["203.0.113.7"] }, "security_result": [{ "severity": "HIGH", "action": ["BLOCK"] }] } ] }'
```
@tab Generic JSON
```bash
curl -X POST "https://oneuptime.com/security-events/v1/ingest" \
  -H "Content-Type: application/json" \
  -H "x-oneuptime-token: YOUR_INGESTION_TOKEN" \
  -d '{ "events": [ { "severity": "high", "event_type": "ssh_brute_force", "message": "12 failed SSH logins in 60s", "username": "root", "hostname": "web-01", "src_ip": "203.0.113.7" } ] }'
```
:::

El endpoint responde `200` en cuanto los eventos están en cola. Un evento enviado sin hora, como estos, se sitúa en el momento en que llega.

### Encuéntralos en Eventos

Abre **Productos → Eventos de seguridad → Eventos**. Los eventos aparecen en pocos segundos, con su gravedad, clase, usuario, host y direcciones IP rellenados.
:::

### Formatos

| `format` | Qué lee | También aceptado |
| --- | --- | --- |
| `ocsf` | JSON de eventos OCSF (`class_uid`, `severity_id` y demás) | Ninguno |
| `udm` | Eventos UDM de Google SecOps (Chronicle) (`metadata.event_type` y demás) | `chronicle`, `google-secops` |
| `google-secops-alert` | Detecciones y alertas de Google SecOps: webhooks de SOAR y el flujo de detecciones | `secops-alert`, `detection` |
| `crowdsec` | Alertas de CrowdSec, tal como las envía su plugin de notificaciones `http` (consulta [CrowdSec](/docs/integrations/crowdsec)) | `crowdsec-alert` |
| `neuvector` | Payloads de webhook JSON y syslog de NeuVector (SUSE Security): amenazas en tiempo de ejecución, incidentes, infracciones, informes de escaneo CVE y hallazgos de cumplimiento (consulta [NeuVector](/docs/integrations/neuvector)) | `neuvector-webhook` |
| `generic` | Cualquier otro JSON, leído por nombres de campo habituales | Ninguno |

Indica el formato con `?format=`, con la cabecera `x-oneuptime-security-event-format` o con un campo `"format"` de primer nivel. Si lo omites, el formato de cada evento se deduce por separado, así que un mismo webhook puede mezclar detecciones con eventos en bruto.

- El cuerpo puede ser un evento, un array de eventos o `{ "events": [...] }`.
- Un lote puede comprimirse con gzip y enviarse con `Content-Encoding: gzip`: se lee igual que el mismo lote sin comprimir. La salida `http` de Fluent Bit comprime con `compress gzip`, el sink `http` de Vector con `compression = "gzip"` y la salida `http` de Logstash con `http_compression => true`. Solo el JSON se lee comprimido: un cuerpo comprimido de cualquier otro tipo se rechaza con `400`.
- La cabecera `x-oneuptime-service-name` nombra el servicio de telemetría al que pertenecen los eventos. Sin ella, pertenecen al servicio con el nombre del producto o del proveedor del primer evento, o a `Security Events`.
- No se descarta nada por no poder mapearlo: cada campo del origen llega a los atributos del evento.

### Campos de JSON genérico

Un evento genérico se lee por nombres de campo habituales:

| Campo del evento | Se lee del primero de |
| --- | --- |
| `message` | `message`, `msg`, `summary`, `description`, `title` |
| `severityName` | `severity`, `severity_name`, `level`, `priority`, `risk_level` |
| `time` | `timestamp`, `time`, `@timestamp`, `event_time`, `created_at` |
| `principalUser` | `user`, `username`, `user_name`, `account`, `actor` |
| `principalHost` | `host`, `hostname`, `computer`, `device`, `machine` |
| `principalIp` | `source_ip`, `src_ip`, `client_ip`, `ip` |
| `targetIp` | `destination_ip`, `dest_ip`, `dst_ip`, `target_ip` |
| `className` | `event_type`, `category`, `type`, `action` |
| `ruleName` | `rule`, `rule_name`, `signature`, `detection` |
| `productName` | `product`, `product_name`, `source`, `log_source` |
| `processName` | `process_name`, `process.name`, `proc.name`, `comm` |
| `processPath` | `process_path`, `Image`, `NewProcessName`, `exe`, `process.executable` |
| `processCommandLine` | `command_line`, `CommandLine`, `cmdline`, `process.command_line`, `proc.cmdline`, `process` |
| `parentProcessName` | `parent_process_name`, `process.parent.name`, `proc.pname` |
| `parentProcessPath` | `parent_process_path`, `ParentImage`, `ParentProcessName`, `process.parent.executable` |
| `parentProcessCommandLine` | `parent_command_line`, `ParentCommandLine`, `process.parent.command_line`, `proc.pcmdline` |

Una palabra de gravedad se convierte en un nivel OCSF: `info` se lee como Informational, `warning` como Low, `error` como Medium, `alert` como Critical y `emergency` como Fatal.

### Reenviar con Fluent Bit

Para enviar registros de seguridad que ya recopilas, como los de auditd, syslog o Falco, añade a Fluent Bit una salida `http`:

```ini title="fluent-bit.conf"
[OUTPUT]
    Name             http
    Match            security.*
    Host             oneuptime.com
    Port             443
    tls              On
    URI              /security-events/v1/ingest
    Format           json
    compress         gzip
    Json_date_key    timestamp
    Json_date_format iso8601
    Header           x-oneuptime-token YOUR_INGESTION_TOKEN
    Header           x-oneuptime-service-name my-security-source
    Retry_Limit      5
```

La página **Guía de configuración**, en **Conexiones**, tiene estos fragmentos con tu propio host y tu clave ya rellenados.

### Encontrar eventos de seguridad en sus registros

La tarjeta **Tus registros**, en la parte superior de **Conexiones**, convierte en un origen los registros que ya envía a OneUptime. Con **Encontrar eventos de seguridad en tus registros** activado, los registros nuevos del proyecto se leen cada minuto, y cada inicio de sesión SSH o de Windows, comando sudo, registro de auditoría de una nube, registro CEF o LEEF de un producto de seguridad, registro de un firewall de Palo Alto Networks, FortiGate o Cisco ASA, entrada de auditoría de Kubernetes, ataque web y solicitud de un archivo sensible que contengan se guarda como evento de seguridad. Consulte [Primeros pasos con la seguridad](/docs/telemetry/security-getting-started#encontrar-eventos-de-seguridad-en-sus-registros) para saber qué cubre cada tipo.

Cada tipo llega a OneUptime como registros normales:

| Tipo | Se envía desde |
| --- | --- |
| Inicios de sesión SSH, sudo | El journal o el registro de autenticación de una máquina Linux, con el [OpenTelemetry Collector](/docs/telemetry/host-otel-collector) |
| Eventos de Windows | El receptor `windowseventlog` del recolector en la máquina, o un reenviador que escribe cada evento como JSON, como NXLog o Winlogbeat. Un [host](/docs/telemetry/hosts) añadido a OneUptime también lee Sysmon, Microsoft Defender y PowerShell donde los tiene |
| AWS CloudTrail | Un trail entregado a CloudWatch Logs, leído por el receptor `awscloudwatch` del recolector, o, para una cuenta conectada en **Nube**, [Registros de auditoría de la nube](#leer-los-registros-de-auditoría-de-sus-cuentas-en-la-nube) |
| Registros de auditoría de Google Cloud | Un sink de registros hacia Pub/Sub, leído por el receptor `googlecloudpubsub` del recolector con `encoding: raw_text`, o, para un proyecto conectado en **Nube**, su [transmisión](/docs/telemetry/cloud-streaming-google-cloud) o [Registros de auditoría de la nube](#leer-los-registros-de-auditoría-de-sus-cuentas-en-la-nube) |
| Registros de actividad de Azure y de Entra ID | Una configuración de diagnóstico que transmite a un Event Hub, leída por el receptor `azureeventhub` del recolector con `format: raw`, o al centro de eventos de la [transmisión](/docs/telemetry/cloud-streaming-azure) de una suscripción conectada, o, para el registro de actividad de una suscripción conectada en **Nube**, [Registros de auditoría de la nube](#leer-los-registros-de-auditoría-de-sus-cuentas-en-la-nube) |
| Registros de Azure Key Vault, Storage y SQL | La configuración de diagnóstico de un recurso, que transmite a un Event Hub, leída por el receptor `azureeventhub` del recolector con `format: raw`, o las configuraciones de diagnóstico de la [transmisión](/docs/telemetry/cloud-streaming-azure) de una suscripción conectada, cuando transmite registros. Consulte [Registros de auditoría propios de los recursos de Azure](#registros-de-auditoría-propios-de-los-recursos-de-azure) |
| Registro de auditoría de OpenStack | Las notificaciones y el filtro de auditoría de una nube, enviados a sus registros con `driver = log` y leídos por el [perfil de registros](/docs/telemetry/openstack#quién-hizo-qué) del agente |
| CEF, LEEF | El syslog del producto, retransmitido por [rsyslog](/docs/telemetry/syslog) |
| Palo Alto Networks, FortiGate, Cisco ASA | El propio syslog del firewall, retransmitido por [rsyslog](/docs/telemetry/syslog) |
| Registros de auditoría de Kubernetes | El archivo de registro de auditoría del servidor de API, leído por el receptor `filelog` del recolector |
| Ataques web | El registro de acceso de un servidor web, o el propio de HAProxy, leído por el receptor `filelog` del recolector |

En **Tus registros**, cada tipo indica cuándo se encontró por última vez, y **Comprobar una línea de registro** muestra en qué se convierte una línea que pegue, antes de que llegue ninguna. OneUptime la lee como los escaneos leen tus registros, con tus [proxies de confianza](#proxies-de-confianza) y los ajustes de tus registros de acceso, así que nombra el cliente que nombrará el evento guardado, y no guarda nada.

Una amenaza que un producto de seguridad escribe en sus registros, como un hallazgo CEF o LEEF o una amenaza de Palo Alto Networks, FortiGate o Cisco ASA, abre un [caso](/docs/telemetry/security-cases) como lo hace la alerta de un producto conectado, y suma al riesgo del usuario, host o dirección que nombra. **Abrir casos a partir de**, en **Tus registros**, indica a partir de qué gravedad: **Alta y superior** salvo que elija otra, o **Nunca**. Los inicios de sesión y las conexiones bloqueadas del producto siguen siendo eventos, para que sus reglas los lean.

Un registro que llega a OneUptime por dos vías se guarda una sola vez: un inicio de sesión de Microsoft Entra ID que lee su conexión y que Azure también exporta a sus registros, un registro de CloudTrail en sus registros y en el registro de auditoría de una cuenta de AWS conectada, o un registro de auditoría que envía la transmisión de una cuenta en la nube y que **Registros de auditoría de la nube** también lee.

#### Registros de auditoría propios de los recursos de Azure

Un Key Vault, una cuenta de almacenamiento y una base de datos de Azure SQL llevan cada uno un registro de auditoría propio, que recoge cada solicitud. Solo lo que examina un equipo de seguridad se convierte en evento de seguridad:

| Recurso | Qué se convierte en evento de seguridad |
| --- | --- |
| Key Vault (`AuditEvent`) | Una solicitud que el almacén rechazó; un secreto entregado; un secreto, una clave, un certificado o el propio almacén eliminado, purgado o respaldado; su directiva de acceso cambiada; y un cambio en lo que contiene. No la respuesta 401 que recibe todo cliente de un SDK de Azure en su primera llamada, hecha sin token para conocer el inquilino: Key Vault la registra bajo su operación `Authentication` |
| Cuenta de almacenamiento (`StorageRead`, `StorageWrite`, `StorageDelete`) | Una solicitud rechazada por falta de permiso; una atendida sin ninguna credencial, salvo las páginas de un sitio web estático y una solicitud preliminar de CORS; un cambio en la lista de acceso de un contenedor, un recurso compartido, una cola o una tabla, o la eliminación de uno de ellos entero; y una escritura o eliminación firmada con una firma de acceso compartido (SAS). No una lectura correcta, ni siquiera una con SAS |
| Azure SQL (`SQLSecurityAuditEvents`) | Un inicio de sesión fallido; un inicio de sesión en una conexión nueva, no la reutilización de una conexión de un grupo de conexiones; un permiso concedido, denegado o revocado, un cambio en los miembros de un rol o en una contraseña, una suplantación, y un login, un usuario o un rol creado, modificado o eliminado; y una acción cuya comprobación de permisos falló. No un lote, el grueso de una auditoría |

Las lecturas correctas de una cuenta de almacenamiento son la mayor parte de lo que registra: una SAS es la forma en que la mayoría de las aplicaciones entregan archivos a los navegadores. Se quedan en los registros, enteras, en la pestaña **Registros** de la cuenta: busque ahí `"type":"SAS"` para ver qué leyó una firma de acceso compartido. Cada evento nombra su recurso por su ID, y el de un servicio de almacenamiento también su cuenta, así que aparece en la página **Eventos de seguridad** de ese recurso, y un registro que llega dos veces se guarda una sola vez.

### Leer los registros de auditoría de sus cuentas en la nube

Una cuenta de AWS, un proyecto de Google Cloud o una suscripción de Azure [conectados en **Nube**](/docs/telemetry/cloud-accounts) no necesitan ninguna canalización de registros. Active **Registros de auditoría de la nube**, en **Tus datos de OneUptime** de **Conexiones**, y cada lectura de la cuenta guarda su registro de auditoría como eventos de seguridad:

| Nube | Qué se lee |
| --- | --- |
| AWS | Los eventos de administración de CloudTrail que cambian algo, en cada Región que usa la cuenta: inicios de sesión en la consola, cambios y llamadas que AWS rechazó |
| Google Cloud | El registro de auditoría Admin Activity: cambios en los recursos y en quién puede acceder a ellos, y llamadas que Google rechazó |
| Azure | El registro de actividad: cambios en la suscripción, operaciones que fallaron, rechazos de Azure Policy y alertas de Defender for Cloud |

- Cada registro se lee como lo lee **Tus registros** desde una canalización, así que las reglas de CloudTrail, Google Cloud y Azure de la biblioteca de reglas coinciden con él.
- Un evento se marca con la hora en que se guarda, y la hora propia del registro queda en `oneuptime.cloud.record_time`: un registro de auditoría llega a OneUptime con minutos de retraso, y una regla lee los eventos por su hora.
- La lectura de la cuenta no trae nada más: los eventos de datos, los registros Data Access y los registros de Microsoft Entra ID siguen necesitando **Tus registros** o una [conexión](/docs/integrations/microsoft-entra-id).
- Cada evento nombra los recursos en la nube de los que trata su registro por sus propios ID - un ARN, un ID de recurso de Azure, un nombre de recurso de Google Cloud -, así que aparece en la página **Eventos de seguridad** de cada uno, y en la de una función serverless en cuanto su telemetría define `cloud.account.id` y `cloud.region`.

### Las sondas propias de OneUptime en tus flujos de red

Activa **Flujos de red**, en **Tus datos de OneUptime** de **Conexiones**, y los flujos que exportan tus dispositivos de red se leen en busca de escaneos de puertos, barridos de red, tráfico con direcciones maliciosas conocidas y grandes transferencias hacia fuera. El trabajo propio de una sonda parece ahí un escaneo: sondear 40 dispositivos por SNMP alcanza el puerto 161 en 40 hosts cada cinco minutos. Por eso el tráfico de una de las sondas propias de OneUptime que es exactamente lo que la sonda tiene configurado hacer se aparta:

- los dispositivos de red que sondea, con ping y por SNMP en su puerto;
- el rango de cada uno de sus descubrimientos, mientras el escaneo está en marcha;
- los hosts y puertos que comprueban sus monitores.

Se guarda como un evento informativo, `oneuptime-probe-traffic`, que nombra la sonda, y ninguna regla lo lee. **Flujos de red** indica cuántos se apartaron en el último día, con **Verlas**. Cualquier otra cosa desde la dirección de una sonda se cuenta como el tráfico de cualquiera, y un barrido o escaneo que va más allá del trabajo de la sonda se notifica, nombrando la sonda. Una sonda se reconoce por la dirección desde la que se registra y por las direcciones de sus propias interfaces de red, que enumera cada vez que se registra. Una sonda personalizada sin red del host, como un pod de Kubernetes o un contenedor en una red bridge de Docker, se reconoce también por las direcciones de su host, que le indica `PROBE_HOST_IP_ADDRESSES`: hasta que las tiene, sus sondeos salen desde una dirección por la que no se la reconoce y se notifican como barridos. Consulte [Qué envía una sonda cuando se comunica](/docs/probe/custom-probe#qué-envía-una-sonda-cuando-se-comunica).

### Conectar un producto de seguridad

**Conexiones** consulta un producto de seguridad por ti e importa sus registros nuevos como eventos de seguridad. Una conexión guarda los ajustes del producto y una credencial cifrada; un worker la consulta con el intervalo que definas y omite los registros que ya importó. Una credencial guardada solo se envía a la dirección para la que se introdujo: al cambiar el servidor, la región o el inquilino, se vuelve a pedir.

| Producto | Importa | Guía de configuración |
| --- | --- | --- |
| Google SecOps (Chronicle) | Detecciones de reglas, detecciones seleccionadas y alertas, como Detection Findings | [Google SecOps](/docs/integrations/google-secops) |
| Microsoft Sentinel | Incidentes, como Incident Findings | [Microsoft Sentinel](/docs/integrations/microsoft-sentinel) |
| Microsoft Defender XDR | Alertas, como Detection Findings | [Microsoft Defender XDR](/docs/integrations/microsoft-defender-xdr) |
| CrowdStrike Falcon | Alertas, como Detection Findings | [CrowdStrike Falcon](/docs/integrations/crowdstrike-falcon) |
| Splunk Enterprise Security | Notable events, o cualquier búsqueda, como Detection Findings | [Splunk Enterprise Security](/docs/integrations/splunk) |
| Elastic Security | Alertas de detección, como Detection Findings | [Elastic Security](/docs/integrations/elastic-security) |
| AWS Security Hub | Findings, como Detection y Compliance Findings | [AWS Security Hub](/docs/integrations/aws-security-hub) |
| Okta System Log | Eventos de inicio de sesión, MFA, cuentas y políticas | [Okta System Log](/docs/integrations/okta) |
| Microsoft Entra ID | Inicios de sesión, cambios de directorio y detecciones de riesgo, si lo eliges los inicios de sesión en segundo plano y de aplicaciones que fallaron, y del registro de auditoría de Microsoft 365, el reenvío de correo, el uso compartido y los veredictos de phishing | [Microsoft Entra ID](/docs/integrations/microsoft-entra-id) |
| Google Workspace | Inicios de sesión, las detecciones propias de Google, los cambios de administración y los accesos concedidos a aplicaciones, y el uso compartido en Drive | [Google Workspace](/docs/integrations/google-workspace) |
| Cloudflare | Lo que su firewall bloqueó, desafió y registró en el perímetro, como HTTP Activity | [Cloudflare](/docs/integrations/cloudflare) |
| CrowdSec | Las alertas que envía su plugin de notificaciones, como Detection Findings, y el baneo de las direcciones que bloqueas | [CrowdSec](/docs/integrations/crowdsec) |
| NeuVector | Alertas en tiempo de ejecución de contenedores e informes de escaneo CVE enviados mediante webhook JSON, además de cuarentena de contenedores desde playbooks | [NeuVector](/docs/integrations/neuvector) |

- Las alertas propias del producto con un nivel igual o superior a **Abrir casos desde** (**Alta y superior** salvo que elijas otro nivel, o **Nunca**) abren [casos](/docs/telemetry/security-cases), agrupadas por el usuario, host o dirección de los que tratan.
- Una conexión lee los registros según el momento en que el producto los creó, no según el momento de la actividad que describen. Una regla de SIEM que se ejecuta cada hora crea detecciones mucho después de los eventos que coincidieron, y aun así se importan.
- La primera consulta mira 24 horas atrás, así que una conexión nueva muestra registros recientes de inmediato.
- Una conexión de CrowdSec nunca se consulta: CrowdSec envía cada alerta en cuanto la genera, a través de la notificación que da **Enviar alertas**, en la fila de la conexión.
- **Probar conexión**, en la fila de la conexión, comprueba el acceso al producto y que los workers propios de OneUptime están funcionando, y no importa nada. **Ejecutar ahora** consulta en el acto.

## Qué contiene un evento

Cada evento se guarda con campos tipados y su payload de origen:

| Grupo | Campos |
| --- | --- |
| Clasificación | `categoryName`, `className`, `activityName`, `statusName`, con sus IDs OCSF (`categoryUid`, `classUid`) |
| Gravedad | `severityName`, uno de Unknown, Informational, Low, Medium, High, Critical, Fatal u Other, y `severityId` |
| Quién lo hizo | `principalUser`, `principalHost`, `principalIp`, `principalProcess` |
| Qué tocó | `targetUser`, `targetHost`, `targetIp`, `targetPort`, `targetResource` |
| El proceso | `processName`, `processPath` y `processCommandLine`: en una actividad de proceso, el proceso iniciado, abierto, inyectado o finalizado; en otro caso, el proceso que actuó. `parentProcessName`, `parentProcessPath` y `parentProcessCommandLine`: el proceso que lo inició |
| Origen | `productName`, `vendorName`, `ruleId`, `ruleName`, `eventUid` |
| Contenido | `message`, `mitreTactics`, `mitreTechniques` y `observables`: cada usuario, host, dirección IP, dominio y hash extraído del evento |
| Atributos | El payload de origen completo, aplanado en claves con puntos |

Los eventos guardados antes de OneUptime 14.0.84 dejan vacíos los campos de proceso y nombran su proceso solo como `principalProcess`, el proceso que actuó. No se completan después: conservan lo que tenían al guardarse hasta que termina su retención.

### Qué dirección nombra un evento

Un evento nombra la dirección de la que vino una solicitud solo cuando el remitente de la solicitud no pudo haberla escrito. Esa dirección está verificada y se convierte en la **IP de origen** del evento: las reglas de detección la cuentan, la inteligencia de amenazas la compara y el **Plan de respuesta** de un caso ofrece bloquearla. Cualquier otra dirección que nombre una solicitud es solo declarada: el evento la guarda como **IP declarada**, y nada la cuenta ni la bloquea.

- La dirección propia de la conexión está verificada: el `network.peer.address` de un span de servidor, el primer campo de una línea del registro de acceso de un servidor web, o el cliente que HAProxy escribe primero en sus propias líneas. Nadie puede escribirla en una solicitud.
- Detrás de un proxy en el que confías, la dirección de la conexión es la del proxy, y el cliente es la dirección que el proxy reenvió en `X-Forwarded-For`. Cada proxy añade la dirección desde la que recibió la conexión, así que OneUptime lee la cabecera desde la derecha y toma la primera dirección que no es un proxy en el que confías. Lo que un remitente escribe en la cabecera queda a su izquierda y sigue siendo una declaración.
- Una dirección que una solicitud da sobre sí misma es declarada: `client.address`, que la instrumentación rellena desde la izquierda de la cabecera, el resto de `X-Forwarded-For` y `Forwarded`.

Una dirección declarada nunca se bloquea desde un caso: cualquiera puede enviar `X-Forwarded-For: 192.0.2.44`, y un bloqueo dejaría fuera a quienquiera que sea 192.0.2.44. Un evento con solo una dirección declarada tiene un **Plan de respuesta** que te indica que busques la real en los registros de tu balanceador de carga o de tu firewall.

Un evento cuyo cliente reenvió un proxy de confianza indica por qué proxies llegó, como **Reenviado por**: en el orden en que los lista `X-Forwarded-For`, con la propia dirección de la conexión al final. Están en `oneuptime.request.forwarded_by`, y **Comprobar una línea de registro** indica por qué cada uno es de confianza.

Registra dos cosas en los spans de servidor de tu aplicación para que sus direcciones estén verificadas: la dirección propia de la conexión, `network.peer.address`, que establecen las instrumentaciones HTTP de OpenTelemetry, y, detrás de un proxy, la cabecera `X-Forwarded-For`, que registran como `http.request.header.x-forwarded-for` en cuanto la incluyes en `OTEL_INSTRUMENTATION_HTTP_CAPTURE_HEADERS_SERVER_REQUEST`. Un registro de acceso JSON se lee igual: su campo de cliente, como `remote_addr`, es la dirección de la conexión, y su campo `http_x_forwarded_for` es la cabecera.

#### Proxies de confianza

Eventos de seguridad confía en que un proxy diga quién fue su cliente cuando su dirección es:

| De confianza | Por qué |
| --- | --- |
| Incluida en **Proxies de confianza** | La incluiste tú |
| En los rangos publicados de un servicio perimetral que conectaste, como [Cloudflare](/docs/integrations/cloudflare) | Mientras exista la conexión |
| Uno de tus propios balanceadores de carga de aplicaciones: sus direcciones públicas, las propias direcciones privadas de un balanceador de carga de AWS, la subred de un Azure Application Gateway, o una subred de solo proxy de Google Cloud desde la que solo se conectan tus Application Load Balancers | A menos que desactives **Tus balanceadores de carga** |
| Uno de los front-ends de Google, detrás de tu Google Cloud Application Load Balancer | Con tus balanceadores de carga, a menos que un balanceador de carga de proxy TCP o SSL tuyo también se conecte desde ellos |
| Privada, de loopback o de enlace local, como `10.0.0.5` | Mientras **Direcciones privadas** esté activado |

Las direcciones desde las que se conecta uno de tus balanceadores de carga que trabajan a nivel de TCP nunca son de confianza, aunque estén en la lista: consulta [Proxies que trabajan a nivel de TCP](#proxies-que-trabajan-a-nivel-de-tcp).

**Eventos de seguridad → Conexiones → Más ajustes** contiene **Proxies de confianza**, la lista que escribes tú, y **De confianza automáticamente**, que muestra el resto y por qué. Incluye un proxy en **Proxies de confianza**, una dirección o un rango por línea, cuando nada más confía en él: una CDN que no has conectado, un balanceador de carga que llega a tu aplicación por internet, un proxy inverso como nginx en un servidor con una dirección pública delante de tu aplicación o, mientras **Direcciones privadas** esté desactivado, un proxy HTTP dentro de tu red, como tu ingress. Hasta que lo hagas, cada ataque a través de él se atribuye al proxy. Un rango más amplio que el de un proxy, como `0.0.0.0/0`, se rechaza: confiaría en todas las direcciones, así que cualquiera podría elegir la dirección a la que se atribuye un ataque. Un Propietario del proyecto, un Administrador del proyecto o un Administrador de seguridad edita la lista, y cada cambio queda en el [registro de auditoría](/docs/configuration/audit-logs) del proyecto.

Tus propios balanceadores de carga de aplicaciones son los que enumeran tus [cuentas en la nube conectadas](/docs/telemetry/cloud-accounts): AWS Application Load Balancers, AWS Classic Load Balancers cuyos agentes de escucha son todos HTTP o HTTPS, Google Cloud Application Load Balancers y Azure Application Gateways. Cada uno añade a `X-Forwarded-For` el cliente que reenvía, y en cada uno se confía según las direcciones desde las que llega a tu aplicación, para que un ataque a través de él nunca se atribuya al balanceador de carga:

- Sus direcciones públicas. Un balanceador de carga de Google Cloud añade su propia dirección después de la del cliente, y un Application Gateway llega a un backend público desde su propia dirección.
- Las propias direcciones privadas de un balanceador de carga de AWS, desde las que llega a tu aplicación: sus interfaces de red en sus subredes. Nada más en esas subredes es de confianza. OneUptime las lee con `ec2:DescribeNetworkInterfaces`; si **De confianza automáticamente** dice que no se pudieron leer las direcciones privadas de un balanceador de carga, vuelve a ejecutar el comando de configuración de tu conexión de AWS. Las direcciones nuevas de un balanceador de carga son de confianza tras la siguiente lectura de su cuenta en la nube.
- La subred de un Azure Application Gateway, que no puede contener nada más que Application Gateways, mientras cada gateway que hay en ella reenvíe HTTP. Un gateway con un agente de escucha TCP o TLS pasa lo que escribió un cliente, así que ni su subred ni su dirección pública son de confianza.

**Tus balanceadores de carga**, en **De confianza automáticamente**, los enumera, y un Propietario del proyecto, un Administrador del proyecto o un Administrador de seguridad puede desactivarlo.

Detrás de un Application Load Balancer externo global de Google Cloud, o de uno clásico, las conexiones de tu aplicación vienen de los front-ends de Google, no de la propia dirección del balanceador de carga. Así que, mientras un proyecto de Google Cloud conectado tenga uno, Eventos de seguridad también confía en los rangos de los front-ends: `35.191.0.0/16`, `130.211.0.0/22` y `2600:2d00:1:1::/64`, como los enumeran las [reglas de firewall del balanceo de carga](https://cloud.google.com/load-balancing/docs/firewall-rules) de Google. **Tus balanceadores de carga** los muestra en la última línea de la lista, con los balanceadores de carga que los traen, y su interruptor también los desactiva. Nadie fuera de Google se conecta desde estos rangos, y confiar en ellos nunca permite a nadie nombrar un cliente: una solicitud a través del balanceador de carga de otra persona termina su `X-Forwarded-For` con la dirección de ese balanceador de carga, que no es tuyo, así que el evento la nombra. Pero los balanceadores de carga de proxy TCP y SSL de Google se conectan desde los mismos rangos y pasan una solicitud tal como la envió el cliente, así que mientras exista uno tuyo, o no se hayan podido listar todos los balanceadores de carga, los rangos no son de confianza, y la línea dice por qué. Si un balanceador de carga así está en un proyecto de Google Cloud que no has conectado, conéctalo, o desactiva **Tus balanceadores de carga**. Versiones anteriores de esta documentación decían que incluyeras `35.191.0.0/16` y `130.211.0.0/22` en **Proxies de confianza**: mientras un balanceador de carga de proxy TCP o SSL tuyo se conecte desde ellos, no son de confianza aunque estén en la lista, y **Proxies de confianza** avisa de cada rango tuyo que los contiene. Puedes quitarlos de la lista: **Tus balanceadores de carga** confía en ellos cuando es seguro.

Nada más tuyo es de confianza automáticamente: ni tus hosts, nodos de Kubernetes, sondas o máquinas virtuales, ni una puerta de enlace NAT, ni un Network, Gateway o Azure Load Balancer. No reenvían a nadie, o pasan una solicitud tal como llegó, así que lo que se ejecuta en ellos podría nombrar a cualquier cliente: una solicitud que un monitor envía con sus propias cabeceras, un pod, un portátil detrás de la puerta de enlace. Si uno de ellos es tu proxy, añádelo a **Proxies de confianza**. Un ingress de Kubernetes es de confianza como el balanceador de carga que es: un ingress de GKE es un Google Cloud Application Load Balancer, un ingress de Application Gateway de AKS un Application Gateway, y un ingress de EKS de clase `alb` un AWS Application Load Balancer. Un controlador de ingress dentro de tu clúster reenvía desde una dirección privada, que es de confianza mientras **Direcciones privadas** esté activado; mientras esté desactivado, incluye sus direcciones.

Un cambio en cualquiera de ellos se aplica en menos de un minuto, y un nuevo balanceador de carga pasa a ser de confianza en menos de cinco.

#### Proxies que trabajan a nivel de TCP

Un proxy que trabaja a nivel de TCP no añade nada a `X-Forwarded-For`: pasa la cabecera que escribió el cliente, y tu aplicación ve la conexión llegar desde el proxy. Si fuera de confianza, dejaría que un cliente eligiera la dirección a la que se atribuye un ataque, y que hiciera bloquear la dirección de otra persona. Son ejemplos un AWS Network Load Balancer sin conservación de la IP del cliente, los proxy Network Load Balancers de Google Cloud, HAProxy en `mode tcp`, el módulo `stream` de nginx y un Service de Kubernetes con `externalTrafficPolicy: Cluster`, que entrega a tu ingress cada conexión desde la dirección de un nodo.

OneUptime encuentra los que listan tus [cuentas en la nube conectadas](/docs/telemetry/cloud-accounts), y nunca confía en las direcciones desde las que se conectan, aunque **Proxies de confianza** las incluya:

- Un proxy Network Load Balancer regional o entre regiones de Google Cloud: la subred de solo proxy de su región y de su red de VPC, que comparten todos los balanceadores de carga de allí, por su rango IPv4 y, cuando la subred es de doble pila, por su rango IPv6. Mientras solo tus Application Load Balancers usen una subred de solo proxy, nada más puede estar en ella, y es de confianza como suya.
- Un proxy Network Load Balancer externo global o clásico de Google Cloud: los front-ends de Google.
- Un AWS Network Load Balancer que no conserva la dirección del propio cliente, desde sus propias direcciones, una en cada una de sus subredes, de modo que cualquier otra cosa tuya en esas subredes que sea un proxy sigue siendo de confianza: uno con un grupo de destino de instancias o direcciones IP, por TCP o TLS, cuya conservación de la IP del cliente está desactivada (los destinos IP la tienen desactivada a menos que la actives); uno de doble pila, que entrega un cliente IPv6 a destinos IPv4 desde su propia dirección; o uno cuyos grupos de destino OneUptime no pudo leer. Mientras no se puedan leer sus propias direcciones, ninguna de sus subredes es de confianza.
- Un AWS Classic Load Balancer con un agente de escucha TCP o SSL, desde las subredes en las que está.
- Un Azure Application Gateway con un agente de escucha TCP o TLS: su subred y su dirección pública.

**De confianza automáticamente** los lista en **No son de confianza, aunque estén en la lista**, cada uno con el porqué. Detrás de uno, mantén la dirección del propio cliente en la conexión: activa la conservación de la IP del cliente, o pon un Application Load Balancer delante. Los balanceadores de carga de AWS se leen con el inventario de tu cuenta en la nube, así que un cambio se ve tras su siguiente lectura.

Para un proxy que OneUptime no puede ver, desactiva **Direcciones privadas**, en **De confianza automáticamente**. Desactivado, una dirección privada solo es de confianza si está en **Proxies de confianza** o es de uno de tus balanceadores de carga, así que incluye antes tus proxies HTTP dentro de tu red: hasta que lo hagas, cada ataque a través de uno se le atribuye a él. Un proyecto nuevo empieza con **Direcciones privadas** desactivado. Un proyecto de antes sigue confiando en las direcciones privadas como hasta ahora: **De confianza automáticamente** dice qué riesgo supone, y también lo dice la **Vista general** de Eventos de seguridad, una sola vez, a quien pueda cambiarlo, hasta que se desactive o alguien descarte el aviso. Un Propietario del proyecto, un Administrador del proyecto o un Administrador de seguridad lo cambia, y cada cambio queda en el registro de auditoría del proyecto.

Elijas lo que elijas, una dirección nunca se bloquea automáticamente cuando llegó a través de una dirección privada que no está en la lista ni es de uno de tus balanceadores de carga: la [respuesta automática](/docs/telemetry/security-automatic-response) la deja a una persona, y el paso **Bloquear dirección** de un playbook espera una aprobación, incluso uno con la aprobación desactivada, y nombra el proxy por el que llegó. El **Plan de respuesta** de un caso lo dice junto al bloqueo de la dirección: por qué proxy llegó, por qué OneUptime no confía en ese proxy y cómo incluirlo en la lista. Una persona que la bloquea desde ahí decide por sí misma. Detrás de un proxy HTTP privado tuyo, inclúyelo en **Proxies de confianza**, y la respuesta automática actúa sobre lo que reenvía.

#### Registros de acceso que terminan en X-Forwarded-For

Detrás de un balanceador de carga, muchos servidores web registran la dirección reenviada al final, como hace el propio formato `main` de nginx:

```nginx
log_format main '$remote_addr - $remote_user [$time_local] "$request" '
                '$status $body_bytes_sent "$http_referer" '
                '"$http_user_agent" "$http_x_forwarded_for"';
```

Una línea nunca dice qué son sus campos, así que su último campo se lee como `X-Forwarded-For` solo cuando activas **Registros que terminan en X-Forwarded-For**, en **Registros de acceso** dentro de **Más ajustes**, y entonces solo:

- cuando el primer campo de la línea es un proxy en el que confías: una línea de un cliente que llegó a tu servidor web directamente es de ese cliente;
- en el formato combined, con exactamente un campo entre comillas después del agente de usuario y nada después;
- cuando ese campo es `-` o una lista de direcciones cuya última no tiene puerto.

Déjalo desactivado cuando tu formato termine en otra cabecera que contenga una dirección, como `X-Real-IP`, o cuando tu servidor web escriba las cabeceras sin escapar sus comillas, como hace `morgan` de Express: el propio agente de usuario de una solicitud podría entonces añadir un campo. Un registro de acceso JSON no necesita ningún interruptor, ya que sus campos tienen nombre.

#### Tu propio formato de registro

Si tus servidores web ponen `X-Forwarded-For` en otro lugar que no sea el final, indica su formato: **Formato de registro**, en **Registros de acceso** dentro de **Más ajustes**. Pega tu `log_format` de nginx tal como lo escribe tu `nginx.conf`, o empieza con uno conocido, el `main` de nginx o el `upstreaminfo` de ingress-nginx. Por ejemplo, un formato que registra después de la cabecera cuánto tardó cada solicitud:

```nginx
log_format timed '$remote_addr - $remote_user [$time_local] "$request" '
                 '$status $body_bytes_sent "$http_referer" '
                 '"$http_user_agent" "$http_x_forwarded_for" $request_time';
```

Cada línea en tu formato se lee campo por campo: la dirección que se conectó, de `$remote_addr`, y `X-Forwarded-For`, de `$http_x_forwarded_for`, dondequiera que el formato lo ponga. Se lee como cualquier `X-Forwarded-For`: solo cuando `$remote_addr` es un proxy de confianza, y desde la derecha. Ningún otro campo se toma nunca por ninguno de los dos, y una línea que no está en tu formato se lee como antes, con **Registros que terminan en X-Forwarded-For** decidiendo su último campo.

- nginx escapa las comillas que envía un cliente, como `\x22`, así que cada comilla de una línea es una de tu formato. Una línea con más comillas que tu formato, como las que escribe un servidor que no las escapa (`escape=none`, `morgan` de Express), no es una línea de tu formato, y nada en ella se lee como tal.
- **Formato de registro** rechaza un formato cuyo `X-Forwarded-For` o `$remote_addr` no se pueda distinguir de los campos de al lado, como una cabecera sin comillas entre dos campos que escribe un cliente, y te dice que lo pongas entre comillas, como `"$http_x_forwarded_for"`.
- El `upstreaminfo` de ingress-nginx no registra `X-Forwarded-For`, así que el cliente de cada línea es su `$remote_addr`. Si delante hay un Application Load Balancer u otro proxy HTTP, añade `"$http_x_forwarded_for"` a tu `log-format-upstream` para leer el cliente que reenvió. Detrás de un Network Load Balancer, que pasa la cabecera que escribió el cliente, no lo hagas.
- Cuando nginx fija `$remote_addr` a partir de `X-Forwarded-For` por su cuenta, con su módulo realip o con `use-forwarded-headers` de ingress-nginx, cree a quien nombre `set_real_ip_from` o `proxy-real-ip-cidr`, y el valor predeterminado de ingress-nginx nombra a todo el mundo. Registra la dirección que realmente se conectó, `$realip_remote_addr`, junto a `$http_x_forwarded_for`: Eventos de seguridad lee entonces `$realip_remote_addr` como la conexión, `$remote_addr` solo como una declaración, y decide con tus proxies de confianza.

Un Propietario del proyecto, un Administrador del proyecto o un Administrador de seguridad lo indica, y cada cambio queda en el registro de auditoría del proyecto.

#### Los registros propios de HAProxy

Las líneas de `option httplog` y `option httpslog` de HAProxy se leen tal como HAProxy las escribe, también detrás de la cabecera syslog que rsyslog añade en `/var/log/haproxy.log`, y no necesitan **Formato de registro**: un formato que diste para tus servidores web las deja como están. Cada evento nombra al cliente, lo que respondió HAProxy y la solicitud, y guarda el frontend, el backend y el servidor en `haproxy.frontend_name`, `haproxy.backend_name` y `haproxy.server_name`.

- HAProxy escribe la dirección que se conectó a él. Detrás de un balanceador de carga, haz que HAProxy escriba en su lugar al cliente: acepta el protocolo PROXY del balanceador (`accept-proxy` en su línea `bind`), o establece el cliente a partir del `X-Forwarded-For` del balanceador con `http-request set-src`, solo para las conexiones del balanceador. Nada de lo que trae una solicitud, como una cabecera que HAProxy capturó, se lee como el cliente.
- El tamaño que registra HAProxy cuenta las cabeceras, así que un 200 para un archivo con secretos, como `/.env`, no dice nada de lo que se envió, y no es un evento. El registro de acceso del servidor web detrás de HAProxy anota el tamaño de lo que envió.

### Oculta por una regla de depuración

Una regla de dirección IP que borra o enmascara tus registros o trazas oculta la dirección de la que vino un ataque antes de que Eventos de seguridad los lea. El evento se guarda igualmente, sin dirección, y allí donde nombraría la dirección dice que una regla de depuración la ocultó:

- **IP de origen**, en el panel del evento, nombra la regla que la ocultó cuando puede, como un enlace a las **Reglas de depuración** de los registros o de las trazas. El filtro de al lado muestra cada evento cuya dirección ocultó una regla de depuración.
- **IP de destino** dice lo mismo cuando una regla ocultó adónde fue una conexión: el destino de un firewall, o adónde se enviaron datos. El filtro de al lado muestra cada evento cuya dirección de destino ocultó una regla de depuración.
- **Qué pasó después** dice que la solicitud vino de una dirección que ocultó una regla de depuración, y **Campañas** agrupa esas solicitudes en una fila propia.
- Un caso cuyos eventos perdieron todos su dirección lo dice en su **Plan de respuesta**: en lugar de bloquear la dirección, te indica que la busques en los registros de tu balanceador de carga o de tu firewall y la bloquees allí, con **Abrir reglas de depuración**.
- **Vista general** nombra la regla que oculta las direcciones que lee Eventos de seguridad, también con **Abrir reglas de depuración**.

Una regla que aplica hash guarda la dirección para Eventos de seguridad, así que el evento la nombra, salvo que su token tenga más de 30 días o se creara antes de que los tokens tuvieran una clave: consulta [Depurar datos sensibles](/docs/telemetry/drop-filters-and-scrub-rules#depurar-datos-sensibles). Para encontrar estos eventos, busca `@oneuptime.request.client_address_hidden:scrub-rule`. Lo que la regla dejó en lugar de la dirección, como `[REDACTED]`, está en `oneuptime.request.client_address_scrubbed`. Para un destino, busca `@oneuptime.target_address_hidden:scrub-rule`.

Una regla de detección que cuenta por dirección debería contar por `principalIp` o `targetIp`, como hacen las reglas de la Biblioteca de reglas, porque esos campos nombran la dirección que hay detrás del token de una regla que aplica hash. El campo de dirección propio de un formato, como `openstack.audit.initiator_address` o `asa.src_ip`, solo contiene una dirección que escribió el registro, así que queda vacío allí donde una regla de depuración ocultó una.

Una regla que borra o enmascara un usuario lo oculta del mismo modo: allí donde el evento nombraría al usuario, **Usuario de origen** o **Usuario de destino** dice que una regla de depuración lo ocultó. Donde Eventos de seguridad lee un usuario, una regla que aplica hash le guarda el usuario: el `enduser.id` o el `user.id` de una solicitud, el usuario de una llamada de IA y el usuario que nombra una línea de registro, como la entidad principal de un registro de auditoría de la nube. Así, el evento nombra al usuario detrás del token, un caso sobre él nombra la cuenta y un playbook puede actuar sobre ella como sobre cualquier otro usuario. Lo que dejó la regla está en `oneuptime.principal_user_hashed_as` o en `oneuptime.target_user_hashed_as`, para que encuentres al usuario en tus registros y trazas, que solo contienen el token. Un token sin usuario guardado, como uno creado antes de que los tokens tuvieran una clave, sigue siendo el usuario del evento: las reglas lo cuentan como una sola cuenta y ningún playbook actúa sobre él. Un caso cuyos eventos tuvieron todos su usuario oculto lo dice en su **Plan de respuesta**: en lugar de suspender la cuenta, te indica que la busques en los registros de tu proveedor de identidad o de tu propia aplicación, con **Abrir reglas de depuración**.

El panel del evento lo indica bajo el usuario que nombra en **Usuario de origen** y **Usuario de destino**: «Con hash en sus registros como …», o «Con hash en sus trazas como …» para un usuario leído de sus trazas, donde … es el token. El token es un enlace que lo busca en sus registros o trazas, desde un día antes del evento hasta un día después, en el campo del que se leyó el usuario: el cuerpo de una línea de registro o uno de sus atributos, o un atributo de un span, como `user.id` o el usuario de una llamada de IA. Ese campo está en `oneuptime.principal_user_hashed_field` o `oneuptime.target_user_hashed_field`. Un usuario borrado a petición muestra **Borrada a petición** en su lugar, y el evento muestra su token: consulte [Borrar a una persona](#borrar-a-una-persona).

## Explorar los eventos de seguridad

**Eventos** es un explorador de telemetría como los de registros y trazas: un gráfico de los eventos de la ventana por gravedad, una barra lateral de facetas, la lista y un panel con cada campo y atributo del evento que abras. La ventana, los filtros y la búsqueda viven en la URL, así que una vista filtrada se puede compartir y sobrevive a una recarga.

### Búsqueda

La barra de búsqueda habla el mismo lenguaje que los demás exploradores de telemetría (consulta [Sintaxis de búsqueda](/docs/telemetry/search-syntax)):

| Sintaxis | Significa | Ejemplo |
| --- | --- | --- |
| texto libre | El mensaje lo contiene | `failed logon` |
| `"quoted phrase"` | Mantener las palabras juntas | `"brute force"` |
| `<field>:<value>` | Un campo tipado | `severity:Critical` |
| `@<attribute>:<value>` | Un atributo de origen | `@threat.matched:true` |
| `-<filter>` | Esto no | `-severity:Informational` |
| `<field>:(a OR b)` | Cualquiera de estos valores | `severity:(High OR Critical)` |
| `<field>:a*` | `*` es cualquier texto, `?` un carácter | `host:web-*` |
| `@<attribute>:*` | El atributo está presente | `@threat.indicator_id:*` |
| `@<attribute>:~text` | El atributo contiene el texto | `@finding_info.title:~ransom` |
| `<field>:%<watchlist>%` | El campo está en una [lista de seguimiento](#listas-de-seguimiento) | `user:%vip_users%` |

Un campo es un nombre corto (`severity`, `class`, `category`, `activity`, `status`, `vendor`, `product`, `rule`, `user`, `host`, `ip`, `targetuser`, `targethost`, `targetip`, `processname`, `commandline`, `parentprocessname`, `observable`, `tactic`, `technique`, `requestoutcome`, `trace`, `session`) o el nombre propio del campo, como `severityName` o `principalHost`. Cualquier otro nombre se lee como atributo de origen. `observable:<value>` encuentra cada evento que menciona un valor, estuviera en el lado de la actividad que estuviera.

### Facetas

La barra lateral cuenta los eventos de la ventana por **Origen**, **Gravedad**, **Resultado de la solicitud**, **Clase de evento**, **Categoría**, **Actividad**, **Estado**, **Proveedor**, **Producto**, **Regla de detección**, **Usuario de origen**, **Host de origen**, **Proceso** y **Proceso padre**. Haz clic en un valor para quedarte solo con sus eventos, o en el signo menos de al lado para excluirlos. Haz clic de nuevo para deshacerlo. El gráfico y cada recuento describen exactamente los eventos de la lista.

### Qué pasó después

Un evento leído de una línea de log escrita dentro de una solicitud trazada se sigue hasta esa solicitud. Su panel dice hasta dónde llegó la solicitud (**Rechazado**, **Llegó a la app**, **Con error** o **Llegó a la base de datos**), quién la envió, y enlaza a su traza, su excepción, su repetición de sesión y la propia línea de log. Una línea de log, una traza y una excepción que forman parte de un ataque también lo indican en sus propias páginas.

### Un archivo sensible que tu sitio sirvió

Una solicitud de un archivo que guarda secretos, como `/.env`, `/.git/config`, `/.aws/credentials` o una copia de `wp-config.php`, es una fuga cuando tu sitio la respondió con el propio archivo: quien lo pidió tiene ahora sus contraseñas, claves y tokens. Una aplicación de una sola página responde a cada ruta que no tiene con su propia página y un 200, así que un 200 por sí solo nunca lo indica. OneUptime lee lo que llevaba la respuesta:

- Un tipo que no es una página web, como `text/plain` o `application/octet-stream`: el propio archivo.
- Una página web, o JSON para un archivo que no es JSON: la propia página de tu sitio.
- Nada dentro: no se llevaron nada.
- Un tamaño y ningún tipo, tal como lo anota el registro de acceso de un servidor web: el propio archivo cuando ninguna otra ruta recibió ese tamaño y tu sitio responde 404 a las rutas que no tiene, y la propia página de tu sitio cuando dos rutas distintas recibieron una respuesta del mismo tamaño. Una solicitud sin nada al lado, como el `/.env` aislado de un escáner, se juzga por lo que tu sitio respondió en el último día. Cuando nada lo indica, la solicitud no es un evento.

Un archivo servido es crítico, y la regla **Sensitive file served** de la Biblioteca de reglas abre un caso sobre él, con pasos para retirar el archivo y rotar lo que contiene. Cada una de estas solicitudes cuenta también para **Scanning for sensitive files**, incluidas las que respondió una aplicación de una sola página. Una página de administración que tu sitio sirve, como la de WordPress, nunca es una de ellas, y un `wp-config.php` que WordPress ejecutó es la propia página de tu sitio. Los eventos de firewall de Cloudflare no dicen qué envió tu servidor de origen, así que una solicitud que Cloudflare dejó pasar solo cuenta como escaneo. El panel de un evento dice qué envió tu sitio en **Qué pasó después**. Un proyecto que activó las reglas recomendadas antes de que **Sensitive file served** fuera una de ellas, y que ejecuta todas las demás, la recibió con la actualización, y **Vista general** lo indica.

### Campaigns

**Campañas** muestra cada dirección que envió solicitudes de ataque como una sola fila, con los tipos de ataque, las herramientas y las solicitudes que envió, y cuántas pasaron. Las direcciones cuyas solicitudes llegaron a tu app aparecen primero. Una fila que tu lista de bloqueo ya contiene dice hasta cuándo está bloqueada o sometida a desafío, y nombra el rango o la red que la contiene.

Para bloquear a varios atacantes a la vez, selecciona sus filas y pulsa **Bloquear direcciones**. Un solo diálogo lista cada dirección que bloquea y cada una que deja fuera, con el motivo: ya bloqueada, una de las tuyas o una protegida, una que un usuario con sesión iniciada usó en los últimos 30 días, o una que OneUptime no pudo comprobar. Bloquea durante 24 horas salvo que elijas otra duración, o somete a desafío con **Desafío en su lugar**, y cada bloqueo pasa a tu [lista de bloqueo](/docs/telemetry/security-cases#lista-de-bloqueo) como tuyo.

**Agrupar por red** pone las direcciones de una misma red en una sola fila: por su ASN cuando los eventos de tu conexión de [Cloudflare](/docs/integrations/cloudflare) nombran uno, y si no, por su /24 en IPv4 o su /48 en IPv6. La fila de un ASN lista los rangos desde los que enviaron sus direcciones. **Someter esta red a desafío** dice qué hará, dónde y durante cuánto tiempo antes de hacerlo: 24 horas salvo que elijas otra duración, y el siguiente peldaño de la escalera para una red ya sometida a desafío antes. Cloudflare guarda un rango en su lista de desafíos, y un ASN como una IP Access Rule, que tiene todo plan. **Ver solicitudes** en la fila de una red abre en **Eventos** lo que esa red envió: si es un ASN, por el ASN que llevan sus eventos de Cloudflare, y si es un rango, como una búsqueda de sus direcciones, por ejemplo `ip:203.0.113.*`, que puedes cambiar.

- Una red que contiene una dirección que un usuario con sesión iniciada usó en los últimos 30 días, o una de las tuyas, nunca se somete a desafío, y el diálogo nombra quién o qué.
- Un rango más amplio que un /24 (un /48 en IPv6), y un ASN entero, requieren un Administrador de seguridad, un Administrador del proyecto o un Propietario del proyecto. La fila de un ASN también ofrece cada uno de sus rangos, que cualquiera que pueda bloquear puede someter a desafío.
- Cuando OneUptime no puede saber quién usa una red, porque es un ASN entero o porque una regla de depuración oculta las direcciones de los clientes, solo un Administrador de seguridad, un Administrador del proyecto o un Propietario del proyecto puede someterla a desafío, después de marcar que lo sabe.
- No se bloquea ni se somete a desafío nada mientras Eventos de seguridad esté desactivado en el servidor.

### Correlacionar

**Correlacionar** dibuja los eventos alrededor de un host, un usuario o una dirección IP: sus clases de evento alrededor de lo que buscaste, marcadas con su peor gravedad, y los demás valores vistos en los mismos eventos en el anillo exterior. Haz clic en una clase para listar sus eventos, o en un valor para correlacionar a continuación sobre él. Cada observable del panel de un evento en **Eventos** abre **Correlacionar** sobre él.

## Cacerías

Una cacería es una búsqueda sobre tus eventos de seguridad guardada con un nombre: el texto de la barra de búsqueda, los filtros de la barra lateral y hasta dónde mira hacia atrás. Ábrela de nuevo con un clic, ejecútala según una programación que avise a personas cuando encuentre algo, y guarda en un caso los eventos que encuentre.

### Guardar una búsqueda como cacería

En **Eventos**, busca y filtra hasta que la lista muestre lo que buscas, luego abre **Cacerías** en la barra de herramientas y elige **Guardar como cacería**. Ponle un nombre, elige si se ejecuta según una programación, y se abre su página. **Eventos → Cacerías** lista las cacerías del proyecto, cada una con su búsqueda, con qué frecuencia se ejecuta, a quién avisa y qué encontró su última ejecución; **Crear Cacería** toma ahí la búsqueda tal como la escribirías en **Eventos**. Un proyecto guarda hasta 200 cacerías. Una búsqueda puede leer una [lista de seguimiento](#listas-de-seguimiento), como hace `user:%vip_users%`, y una cacería que lee una lista que el proyecto no tiene se rechaza al guardarla.

La página de una cacería es su búsqueda, abierta en el explorador de eventos. Cambia ahí la búsqueda o los filtros, y la cabecera de la cacería ofrece **Guardar cambios** y **Descartar cambios**. **Editar** cambia su nombre, su búsqueda, hasta dónde mira hacia atrás, su programación y a quién avisa, y **Eliminar cacería** está en su menú. Desde Miembro de seguridad se pueden guardar, cambiar y eliminar cacerías, y un Visor de seguridad puede abrirlas.

Una cacería guardada con filtros de la barra lateral de Eventos los muestra en **Editar** bajo **Filtros**, como los dibuja Eventos, cada uno con una x para quitarlo. Añade filtros en la página de la cacería, desde la barra lateral.

### Empezar desde la biblioteca de cacerías

**Eventos → Biblioteca de cacerías** lista cacerías listas para usar para lo que más buscan los equipos de seguridad, como los inicios de sesión fallidos, PowerShell codificado, la cuenta root de AWS y las shells abiertas en pods de Kubernetes. Cada una muestra lo que encuentra, su búsqueda tal como la escribirías en **Eventos** y si llegan los eventos que lee, como hace la **Biblioteca de reglas** con sus reglas. Acótalas por **Categoría de cacería**, **Datos** y **Estado**, o búscalas.

**Pruébalo** abre la búsqueda en **Eventos**, sobre la ventana de la cacería, y no guarda nada. **Añadir** la guarda al momento como una de las cacerías del proyecto, con nombre y descripción en tu idioma y sin programación, como toda cacería nueva. Después dice **Añadido**, y **Abrir** la abre, donde puedes darle una programación.

### Ejecutar una cacería según una programación

| Programación | Se ejecuta |
| --- | --- |
| **Sin programar** | Solo cuando la abres |
| **Cada hora**, **Cada 6 horas**, **Cada día**, **Cada semana** | Por sí sola, con esa frecuencia |

Una cacería programada avisa a las personas y equipos que eliges en **Notificar**: al menos uno, y como máximo 50 en total. Cada ejecución:

- lee los eventos que llegaron después de la ejecución anterior, hasta hace dos minutos, ocurrieran cuando ocurrieran, así que cada evento se busca una vez, incluso uno que llega tarde. La primera ejecución lee desde el momento en que se estableció la programación o se cambió la búsqueda por última vez, y tras una interrupción una ejecución recupera como máximo un día más que su intervalo. Un evento que llega más de un día después de ocurrir se guarda y se puede buscar, pero ninguna ejecución lo cuenta.
- cuenta los eventos que su búsqueda encuentra ahí, exactamente como **Eventos** los listaría, leyendo solo lo que puede leer la persona con la que se ejecuta.
- cuando encuentra eventos, avisa a las personas que nombra la cacería, y a los miembros de los equipos que nombra, que pueden leer cacerías y eventos de seguridad.

Una ejecución no abre ningún caso ni lanza ninguna alerta: escribe lo que debe abrir casos como una [regla de detección](#reglas-de-detección). Una ejecución cuya búsqueda tarda demasiado, o que no puede leer los eventos, dice por qué en la cacería y se reintenta en menos de una hora, desde donde se detuvo.

Una cacería programada se ejecuta con la persona que por última vez estableció su programación, cambió su búsqueda o la guardó con **Editar**. Una clave de API no puede establecer una programación. Cuando esa persona deja el proyecto o ya no puede leer eventos de seguridad, la cacería lo indica: abre **Editar** y guárdala para que se ejecute contigo.

### Historial de ejecuciones

Cada ejecución programada se guarda 90 días. **Historial de ejecuciones**, al final de la línea que dice lo que encontraron las ejecuciones de una cacería, las lista de la más reciente a la más antigua: cuándo se ejecutó cada una y cuándo llegaron los eventos que buscó, luego cuántos encontró, con **Mostrarlos** para abrir exactamente esos eventos en la página de la cacería; que no encontró nada; o por qué no pudo ejecutarse. Quien puede abrir una cacería puede leer sus ejecuciones.

### A quién se avisa

La notificación **Una cacería encontró eventos de seguridad** nombra la cacería y su búsqueda, cuántos eventos encontró su ejecución y cuándo llegaron, en tu zona horaria y en el formato de hora que elegiste en [tu perfil](/docs/introduction/your-account#editar-tus-datos), y enlaza a la página de la cacería con exactamente esos eventos: el filtro **Llegados** sobre el día anterior a ellos, que puede quitar para ver todo lo demás de ese tiempo; no incluye ninguna palabra de los eventos. Todos la reciben por correo y push, y eligen sus canales en **Ajustes de usuario → Ajustes de notificaciones**. Como otros correos de rutina, puede retenerse en un [resumen de correos](/docs/emails/notification-rollup).

Para publicar en Slack, Microsoft Teams, Mattermost o Matrix lo que encuentran las cacerías, añade una regla a **Reglas de cacerías** en **Productos → Eventos de seguridad → Espacio de trabajo → Slack** (o **Microsoft Teams**, **Mattermost** o **Matrix**), debajo de las reglas que publican los [casos de seguridad](/docs/telemetry/security-cases#publicar-en-canales-de-slack-microsoft-teams-mattermost-y-matrix). Una regla nombra los canales en los que publicar (y, en Microsoft Teams, los chats) y, si quieres, las cacerías a las que se aplica, por **Nombre de la cacería**: un nombre que es tu texto, lo contiene, empieza o termina con él. Cada vez que una ejecución programada encuentra eventos, publica la cacería, su búsqueda, cuántos eventos y cuándo, con un enlace a ellos, y ninguna de las palabras propias de un evento. Una regla de cacerías la configura un rol que puede configurar playbooks de seguridad, como Propietario del proyecto, Administrador del proyecto o Administrador de seguridad.

### Guardar eventos en un caso

Selecciona eventos en **Eventos** o en la página de una cacería y elige **Acciones masivas → Añadir al caso**, o abre un evento y elige **Añadir al caso**. Elige un caso abierto por su número o su título. Van hasta 100 eventos a la vez.

OneUptime vuelve a leer cada evento como tú y lo guarda tal como era en la página **Evidencias** del caso, así que el caso lo sigue mostrando cuando termina la retención del evento. Un evento que no puedes leer no se guarda, y uno que el caso ya guarda se deja como está. Un evento encontrado desde una cacería nombra la cacería, y **Ver evento** lo abre tal como se guardó.

Las cacerías tienen la misma API REST que el resto de OneUptime, en `/security-hunt`, y `POST /security-case-evidence/add-events` guarda eventos en un caso. Las ejecuciones de una cacería se leen en `/security-hunt-run`. Consulta la [referencia de la API](/docs/api-reference/api-reference).

## Reglas de detección

Una regla de detección es una regla [Sigma](https://sigmahq.io/), un formato YAML abierto para describir actividad sospechosa, que OneUptime ejecuta según una programación sobre tus eventos, o sobre cada evento en cuanto llega. Cuando coincide, abre un [caso](/docs/telemetry/security-cases) o se suma a uno, abre una alerta, opcionalmente un incidente, y escribe un Detection Finding de vuelta en los eventos. La **Biblioteca de reglas** tiene reglas listas para usar como punto de partida.

```mermaid title="Cómo se dispara una regla de detección"
flowchart TB
    tick["Cada minuto: reglas<br/>cuyo intervalo ha vencido"] --> query["Eventos desde la<br/>última ejecución"]
    query --> count["Contados por valor<br/>del campo de agrupación"]
    count --> check{"¿El recuento llega<br/>al umbral?"}
    check -->|"Sí"| fire["Un caso, una alerta,<br/>un incidente opcional<br/>y un Detection Finding"]
    check -->|"No"| wait["Nada, hasta<br/>la siguiente ejecución"]
```

### Crear una regla

:::steps
1. Abre **Productos → Eventos de seguridad → Detecciones → Reglas de detección** y haz clic en **Crear Regla de detección**.
2. En **Regla Sigma**, pega el YAML de la regla en **Regla Sigma (YAML)**. Se analiza al guardar, así que un error aparece en el formulario.
3. El **Nombre** se rellena con el `title` de la regla: escríbelo encima para llamarla de otra forma. Una regla nueva se ejecuta; **Habilitado** está en su formulario de edición.
4. En **Al coincidir**, deja **Abrir un caso al coincidir** activado para agrupar sus coincidencias en casos, por el valor por el que agrupa la regla.
5. En **Alertas e incidentes**, elige qué más genera una coincidencia: **Crear una alerta** (el valor por defecto), **Declarar un incidente**, **Ambos** o **Ninguno**, con una **Gravedad de la alerta** o una **Gravedad del incidente** opcionales.
6. **Más campos** contiene la **Descripción**, **Escribir un hallazgo de detección al coincidir** (activado), **Ejecutar en tiempo real** (desactivado), cómo se cuentan las coincidencias y los **Pasos de respuesta**: qué hacer cuando la regla abre un caso, cada paso bajo la parte que elijas del Plan de respuesta del caso, 10 como máximo. Arrastra un paso por su asa, o usa **Subir** y **Bajar**: el plan del caso muestra los pasos de cada parte en el orden que les des. Consulta [Ajustes de evaluación](#ajustes-de-evaluación).
:::

Una primera regla, que coincide con los inicios de sesión fallidos desde fuera de `10.x.x.x`:

```yaml title="failed-logon-burst.yml"
title: Failed logon burst
description: Repeated authentication failures from one source.
level: high
tags:
  - attack.t1110
  - attack.ta0006
detection:
  selection:
    className: Authentication
    statusName: Failure
  filter_internal:
    principalIp|startswith: '10.'
  condition: selection and not filter_internal
```

### Lo que puede expresar una regla

OneUptime ejecuta el núcleo booleano de Sigma:

- Las selecciones son mapas de campos (cada campo debe coincidir; una lista de valores coincide con cualquiera de ellos) o listas de palabras clave, que coinciden en cualquier parte del mensaje.
- Las condiciones combinan selecciones con `and`, `or`, `not` y paréntesis, o con `1 of selection_*`, `all of selection_*`, `any of them` y `all of them`.
- Modificadores de campo: `contains`, `startswith`, `endswith`, `all`, `re`, `cased`, `gt`, `gte`, `lt`, `lte`, `cidr`, `exists`, `windash` y `expand`, que lee una [lista de seguimiento](#listas-de-seguimiento). El texto se compara sin distinguir mayúsculas, salvo que añadas `cased`. Un campo que contiene varios valores, como `observables`, coincide cuando coincide alguno de ellos.
- Un campo es un campo tipado (`principalUser`), una grafía Sigma habitual de uno (`CommandLine`, `src_ip`, `Hostname`) o cualquier clave de atributo, escrita como en el evento (`threat.matched`).
- `Image` y `CommandLine` leen el proceso del que trata el evento, el que se inició en el inicio de un proceso (`processPath`, `processCommandLine`), y `ParentImage` y `ParentCommandLine` el proceso que lo inició (`parentProcessPath`, `parentProcessCommandLine`). `principalProcess` es el proceso que actuó, que en un inicio es el proceso padre.
- `level` fija la gravedad: `informational`, `low`, `medium`, `high` o `critical`, y `medium` si falta. Los IDs de ATT&CK en `tags` (`attack.t1110`, `attack.ta0006`) rellenan los campos MITRE del hallazgo.

Las agregaciones como `| count() by principalIp > 5` se rechazan al guardar: usa en su lugar una [regla de correlación](#reglas-de-correlación), o **Campo de agrupación** y **Umbral de número de coincidencias**. `logsource` es solo informativo y no acota nada: pon ese filtro en una selección, como `className: Authentication`. Un `timeframe` se ignora, porque el intervalo de la regla fija su ventana.

### Reglas de correlación

Una [correlación de Sigma](https://sigmahq.io/docs/meta/correlations.html) se dispara con varios eventos juntos en lugar de con uno. Pégala en **Regla Sigma (YAML)** con las reglas que lee, como documentos YAML separados por `---`, o nombra reglas que el proyecto ya tiene por su `name` o su `id` de Sigma. La **Biblioteca de reglas** tiene algunas listas para usar, como inicios de sesión fallidos seguidos de uno correcto.

| Tipo | Se dispara cuando | Se muestra como |
| --- | --- | --- |
| `event_count` | Un grupo alcanza un número de eventos dentro del `timespan` | Recuento de eventos |
| `value_count` | Un grupo muestra un número de valores distintos de un campo dentro del `timespan` | Valores distintos |
| `temporal` | Todas las reglas coinciden para el mismo grupo dentro del `timespan`, en cualquier orden | Eventos juntos |
| `temporal_ordered` | Las reglas coinciden en su orden para el mismo grupo dentro del `timespan` | Secuencia |
| `new_value` | Un grupo muestra un valor de un campo que no ha mostrado dentro del `timespan` | Visto por primera vez |

```yaml title="failed-then-success.yml"
title: Failed sign-ins, then a success from the same address
level: high
correlation:
  type: temporal_ordered
  rules:
    - failed_sign_ins
    - successful_sign_in
  group-by:
    - principalIp
  timespan: 10m
---
title: Five failed sign-ins
name: failed_sign_ins
correlation:
  type: event_count
  rules:
    - failed_sign_in
  group-by:
    - principalIp
  timespan: 10m
  condition:
    gte: 5
---
title: Failed sign-in
name: failed_sign_in
detection:
  selection:
    className: Authentication
    statusName: Failure
  condition: selection
---
title: Successful sign-in
name: successful_sign_in
detection:
  selection:
    className: Authentication
    statusName: Success
  condition: selection
```

- Un grupo es el valor de los campos de `group-by`, como una dirección. Los recuentos son móviles: una ráfaga que dos ejecuciones se reparten se cuenta igualmente entera dentro de su `timespan`, que es como máximo de 24 horas.
- `new_value` es un tipo propio de OneUptime, porque Sigma no tiene una correlación de «visto por primera vez»: compara con hasta 30 días de historial. `value_sum`, `value_avg`, `value_percentile` y `value_median` se rechazan al guardar.
- La columna **Tipo** de **Reglas de detección** nombra la clase de cada regla, y el formulario dice en una frase qué busca la regla.

### Ajustes de evaluación

| Campo | Qué hace |
| --- | --- |
| **Intervalo de evaluación (minutos)** | Cada cuánto se ejecuta la regla: minutos enteros, de 1 a 1440. El formulario de una regla nueva empieza en 5. En tiempo real, la duración de las ventanas que lee una regla que cuenta. |
| **Ejecutar en tiempo real** | Desactivado en una regla nueva. Activado, la regla comprueba cada evento en cuanto llega en lugar de en cada intervalo; consulta [Reglas en tiempo real](#reglas-en-tiempo-real). |
| **Campo de agrupación** | Opcional. Las coincidencias que comparten el valor de este campo, como `principalHost`, se cuentan, alertan y deduplican juntas: una alerta por host en lugar de cientos. |
| **Campo de recuento distinto** | Opcional. Cuenta los valores distintos de este campo en lugar de los eventos coincidentes. Los valores vacíos no cuentan. |
| **Umbral de número de coincidencias** | Un grupo se dispara solo cuando su recuento llega a este número dentro de una ventana del intervalo de la regla: de 1 a 1000000, y 1 se dispara con cualquier coincidencia. |

La agrupación y el recuento distinto aceptan los mismos nombres de campo que la regla. Con ellos, el umbral dice «tantos, de lo mismo, en una ventana», sin un monitor encima:

| Objetivo | Campo de agrupación | Campo de recuento distinto | Umbral |
| --- | --- | --- | --- |
| Alertar con cualquier coincidencia | Vacío | Vacío | 1 |
| Una alerta por host | `principalHost` | Vacío | 1 |
| Fuerza bruta: 5 inicios de sesión fallidos desde una IP | `principalIp` | Vacío | 5 |
| Password spraying: una IP que falla contra 5 cuentas distintas | `principalIp` | `principalUser` | 5 |
| Escaneo de puertos: una IP que alcanza 20 puertos distintos | `principalIp` | `targetPort` | 20 |

Una regla con un **Campo de agrupación** que necesita más de un evento en un grupo, por un umbral mayor que 1 o un **Campo de recuento distinto**, deja fuera los eventos que no tienen valor para su campo: contados, se sumarían todos como un único valor, cada inicio de sesión fallido sin dirección como una sola dirección IP. Una regla que se activa con cada evento sigue activándose para ellos. **Reglas de detección** dice bajo el nombre de una regla cuántos de los eventos coincidentes del último día no pudo contar, y la línea abre el porqué: cuántos no tenían valor y cuántos de ellos ocultó una regla de depuración, con **Abrir reglas de depuración**. Una regla que no pudo contar nada de lo que encontró no puede activarse, y su **Estado** dice **Requiere atención**. **Ejecutar sobre eventos pasados** dice lo mismo para el periodo que lee.

### Cuándo se ejecuta una regla

OneUptime comprueba cada minuto qué reglas habilitadas han cumplido su intervalo desde su última ejecución. Cada ejecución lee los eventos que llegaron a OneUptime entre la ejecución anterior y hace dos minutos, ocurrieran cuando ocurrieran, y después avanza. Esos dos minutos dan margen a los eventos que aún se están escribiendo:

- Una regla que cuenta y una correlación cuentan en ventanas tan largas como el intervalo, seguidas según el reloj: con un intervalo de 10 minutos, unos fallos a las 09:58 y a las 10:01 caen en ventanas distintas y se cuentan por separado, así que deja margen al elegir un umbral.
- Tras un hueco, como una caída del worker o una regla que se vuelve a activar, la siguiente ejecución cubre el hueco entero, hasta las últimas 24 horas.
- Mientras los eventos que llegaron esperan a guardarse, por ejemplo mientras ClickHouse no acepta datos nuevos, las reglas leen solo lo que llegó antes del más antiguo de ellos y siguen desde ahí cuando está guardado, así que no se pierde ninguno. Esperan hasta una hora a un servidor retrasado mientras otro guarda, y hasta un día mientras ninguno lo hace. Después siguen, y el **Último error** de la regla indica durante un día qué periodo no se leyó por completo. Las comprobaciones de threat intel, las cacerías, el reenvío y las comprobaciones de tus registros, trazas y flujos de red esperan de la misma manera.
- Una ejecución que falla, como una que tarda demasiado o no puede escribir un caso, una alerta o un incidente, deja la regla donde estaba: su **Estado** dice **La ejecución falló**, y se vuelve a intentar en su próximo intervalo, o en menos de una hora si su intervalo es más largo. La ejecución que funciona lee todo lo que llegó desde la última que funcionó, por lejos que quede, un día cada vez. Cada coincidencia abre su caso, su alerta y su incidente una sola vez, por muchas veces que se repita la ejecución. Lo que sigue sin poder escribirse tras tres o más ejecuciones se abandona para que la regla continúe, y su **Último error** dice durante un día qué falta.
- Un evento que llega tarde lo lee igualmente, una vez, la siguiente ejecución, y cuenta en la ventana en la que ocurrió: un grupo se dispara cuando su ventana alcanza el recuento, y como mucho una vez por ventana. Uno que llega más de un día después de ocurrir se guarda y se puede buscar, pero las ejecuciones de la regla no lo leen; **Ejecutar sobre eventos pasados** sí. Es a propósito, para que una carga de historial no abra alertas sobre el pasado: cuando alguno llegó así de tarde en los últimos 7 días, un aviso sobre las reglas dice cuántos, de qué orígenes y cuándo ocurrieron, y abre **Ejecutar sobre eventos pasados** sobre ese periodo.
- Cada grupo que alcanza el umbral se convierte en un Detection Finding, hasta 10.000 por ejecución. Se abren alertas, incidentes y casos para los 100 con los recuentos más altos; el resto comparte un caso sobre la regla, y el **Último error** de la regla dice cuántos grupos coincidieron.

### Reglas en tiempo real

Cualquier regla, salvo una con el modificador `re`, puede ejecutarse en tiempo real en lugar de en su intervalo: activa **Ejecutar en tiempo real**, en **Más campos** del paso **Al coincidir**. Cada evento que recibe OneUptime, de cualquier origen, se comprueba entonces con la regla en cuanto llega:

- Una regla que se dispara con un solo evento, con un **Umbral de número de coincidencias** de 1 y sin **Campo de recuento distinto**, abre su caso, su alerta y su hallazgo en segundos con cada coincidencia, y no tiene intervalo.
- Una regla que cuenta y una correlación cuentan en las ventanas que lee su programación: seguidas según el reloj, cada una tan larga como el **Intervalo de evaluación (minutos)**. Un grupo se dispara en cuanto su ventana alcanza el recuento, aunque el evento que lo completa llegue tarde, y como mucho una vez por ventana, así que una ráfaga que sigue se dispara de nuevo en la siguiente. El `timespan` de una correlación sigue deslizándose entre ventanas.
- Un proyecto ejecuta como máximo 50 reglas en tiempo real, ya que cada evento se comprueba con cada una.
- En **Reglas de detección**, el **Estado** de una regla en tiempo real dice **Tiempo real**, y también su columna de intervalo, tras el intervalo en una regla que cuenta. Una comprobación que falla, o que no puede escribir lo que encontró, aparece en su **Último error**, como la de una ejecución, y se reintenta durante unos 40 minutos.
- Al activarla, la regla lee primero lo que llegó desde su última ejecución, así que nada queda entre su programación y el tiempo real. Al desactivarla, vuelve a su intervalo, desde dos minutos antes.
- Deshabilitada y habilitada de nuevo, una regla en tiempo real lee primero el tiempo que estuvo apagada, hasta las últimas 24 horas, como hace una regla programada.
- Las excepciones y las listas de seguimiento se le aplican como a cualquier regla, y **Ejecutar sobre eventos pasados** la lee como a cualquier otra.

### Gravedad

El `level` de una regla es la gravedad de sus hallazgos: `informational`, `low`, `medium`, `high` y `critical` pasan a ser Informational, Low, Medium, High y Critical. Sus alertas e incidentes toman una de las gravedades de tu proyecto, en este orden:

1. La **Gravedad de la alerta** (o **Gravedad del incidente**) de la regla, si está definida.
2. Tu gravedad con el nombre del nivel, como High, sin importar mayúsculas.
3. Por rango: las reglas `critical` y `high` toman tu gravedad más alta, las demás la más baja.

> [!TIP]
> Nombra tus gravedades de alerta como los niveles de Sigma (Critical, High, Medium, Low, Informational), y cada regla caerá en la correcta sin un ajuste por regla.

### Alertas y hallazgos

Cada grupo que se dispara abre una alerta titulada `[Detection] <rule name> — <group value>`, o `[Detection] <rule name>` para una regla sin campo de agrupación. Mientras está abierta, más coincidencias de ese grupo no abren otra. Una regla solo ve coincidencias y no puede saber que un ataque ha terminado, así que sus alertas siguen abiertas hasta que alguien las resuelve.

Un Detection Finding es un evento de seguridad de clase `Detection Finding` (clase OCSF 2004) del producto `OneUptime Detections`, con las etiquetas MITRE de la regla, el valor del grupo en primer lugar en `observables` y estos atributos:

| Atributo | Valor |
| --- | --- |
| `oneuptime.detection.rule_id` | El ID de la regla que se disparó |
| `oneuptime.detection.rule_name` | El nombre de la regla |
| `oneuptime.detection.match_count` | Cuántos eventos hay detrás del hallazgo |
| `oneuptime.detection.distinct_count` | Cuántos valores distintos hay detrás, para una regla con recuento distinto |
| `oneuptime.detection.group_value` | El valor del grupo, para una regla con campo de agrupación |
| `oneuptime.detection.sigma_id` | El `id` propio de la regla Sigma |

Los hallazgos son eventos corrientes: búscalos en **Eventos** y pivota sobre ellos en **Correlacionar**. Para probar una regla nueva sin ruido, desactiva todas las acciones salvo el hallazgo hasta que confíes en ella.

### Excepciones

Una excepción es algo que una regla omite porque lo esperas, como un escáner de vulnerabilidades, una tarea de copia de seguridad nocturna o una prueba de penetración planificada. Silencia la regla para esa sola cosa sin desactivarla, y las demás coincidencias de la regla siguen disparándose. Cada excepción aparece en **Productos → Eventos de seguridad → Detecciones → Excepciones de regla**: añade una allí con **Añadir Excepción de regla**, con **Añadir excepción** en la fila de una regla, o con **Añadir excepción** en la fila de una detección de un caso, que empieza con la regla de la detección y aquello por lo que se disparó.

| Lo que la regla omite | Con qué coincide |
| --- | --- |
| **Una entidad** | Un usuario, un host o una dirección IP, dondequiera que un evento lo nombre: como quien actuó (`principalUser`, `principalHost`, `principalIp`), como quien recibió la acción (`targetUser`, `targetHost`, `targetIp`), o entre sus `observables` |
| **Un valor** | El valor de un campo, con el campo nombrado como lo nombra una regla: `processName`, `principalUser` o una clave de atributo como `http.user_agent` |
| **Una ventana de tiempo** | Cada evento desde **Comienza en** hasta **Termina en**, con 30 días de diferencia como máximo |

- Los valores coinciden sin importar mayúsculas y minúsculas, y `*` representa cualquier serie de caracteres: `svc-*` omite cada cuenta de servicio, y `*.lab.example.com` cada host de un dominio. Una dirección IP puede ser un rango, como `10.20.0.0/16`. Un valor formado solo por `*` se rechaza: para detener una regla, desactívala.
- Los eventos del propio registro de auditoría de OneUptime nombran una clave de API del proyecto en `principalUser` como `api-key:` seguido de su ID, así que dos claves con un mismo nombre son dos actores, y ningún playbook ofrece una clave como un usuario que suspender. El nombre de la clave sigue en el mensaje del evento y en `audit.api_key_name`. Una excepción para el nombre de una clave, como usuario o como valor de `principalUser`, sigue omitiendo cada clave con ese nombre, y una para `api-key:` seguido del ID de la clave omite solo esa clave.
- Cada excepción dice por qué en su **Motivo**, que ve todo el que lee la lista, y guarda quién la añadió y cuándo. Una entidad o un valor puede tener una fecha en **Caduca el**, tras la cual la regla vuelve a verlo; una ventana de tiempo termina sola.
- **Estado** dice en qué punto está cada una: **Activo**, **Programado** para una ventana que aún no ha empezado, **Caducado** o **Finalizado**. Bajo el nombre de una regla en **Reglas de detección**, una línea cuenta sus excepciones activas, y **Ver excepciones** en la fila de la regla abre la lista filtrada por ella.
- Los eventos omitidos se descartan antes de que la regla cuente nada, así que nunca cuentan para su **Umbral de número de coincidencias** y no abren ningún caso, alerta, incidente ni hallazgo. Las excepciones se aplican a cada ejecución de la regla, correlaciones incluidas, y a **Ejecutar sobre eventos pasados**, pero nunca a un ataque de prueba, que comprueba que los eventos llegan.
- Una regla tiene como máximo 100 excepciones. Quien puede editar reglas de detección las añade, las cambia y las elimina, cualquier rol de Security puede leerlas, y cada cambio queda en el registro de auditoría del proyecto.

### Listas de seguimiento

Una lista de seguimiento es una lista que tu equipo mantiene una sola vez y que cualquier regla puede leer, como usuarios VIP, hosts críticos, hashes de archivos maliciosos conocidos o las direcciones desde las que los administradores pueden iniciar sesión. Todas las listas están en **Productos → Eventos de seguridad → Detecciones → Listas de seguimiento**: crea una allí con **Crear Lista de seguimiento**, que pide su nombre y lo que contiene, o añade una habitual desde **Empieza con una lista habitual**. La página de una lista muestra sus valores, y **Usar esta lista** da una selección que lee la lista, para copiarla en una regla, y la búsqueda que la lee en **Eventos** o en una cacería.

Una regla lee una lista con `expand` y el nombre de la lista entre signos `%`. Esta regla se dispara cuando un administrador inicia sesión desde una dirección que no está en la lista permitida:

```yaml title="admin-sign-in-from-outside.yml"
title: Admin sign-in from outside the allowed addresses
detection:
  admin_sign_in:
    className: Authentication
    principalUser|expand: '%admins%'
  allowed:
    principalIp|expand: '%admin_addresses%'
  condition: admin_sign_in and not allowed
level: high
```

- Una lista contiene usuarios, hosts, direcciones IP, hashes de archivos, dominios, URLs, procesos u otros valores, elegidos al crearla. Un valor coincide sin importar mayúsculas y minúsculas, y `*` representa cualquier serie de caracteres: `svc-*` coincide con cada cuenta de servicio. Una lista de direcciones IP también admite rangos, como `10.20.0.0/16`, y una lista de hashes de archivos admite hashes MD5, SHA-1, SHA-256 y SHA-512.
- Añade valores de uno en uno con **Añadir Valor**, o muchos a la vez con **Importar valores**: pégalos, o elige un archivo `.txt` o `.csv`, un valor por línea, con una nota opcional tras una coma. **Añadir a la lista** conserva los valores que ya tiene, y **Reemplazar la lista** quita los que la importación no trae.
- Un valor puede tener un **Caduca el**: desde entonces ninguna regla, monitor, cacería ni búsqueda lo lee, y OneUptime lo quita de la lista en menos de un minuto. Si se deja vacío, se queda hasta que alguien lo quite.
- **Exportar valores** descarga los valores de una lista en un archivo CSV con las columnas `value`, `note` y `expires`, que **Importar valores** vuelve a leer. Un archivo cuya primera línea nombra esas columnas da a cada valor su nota y cuándo caduca: una fecha como `2026-12-31`, o una fecha y hora en UTC.
- Una lista puede leerse en cambio desde un archivo en una dirección https, de nuevo **Cada hora**, **Cada 6 horas** o **Cada día**: elige **Un archivo en una dirección** en **Más campos** al crearla. Cada lectura deja la lista tal como está el archivo, leído como lo lee una importación. Una lectura que falla no cambia ningún valor y la página de la lista dice por qué, y **Leer ahora** la lee al momento.
- En lugar de mantener valores, una lista de direcciones IP, hashes de archivos, dominios o URLs puede seguir un feed de inteligencia de amenazas: sus valores son entonces los indicadores activos del feed del tipo de la lista, que se mantienen al día a medida que se lee el feed.
- `expand` se usa solo, porque los valores de la lista dicen cómo coinciden. Un campo que contiene varios valores, como `observables`, coincide cuando alguno de ellos está en la lista. **Leída por** nombra las reglas, los monitores de eventos de seguridad y las cacerías que leen cada lista, y bajo el YAML de una regla su formulario nombra las listas que la regla lee.
- Una regla nombra una lista sin importar mayúsculas y minúsculas. Una regla, un monitor o una cacería que nombra una lista que el proyecto no tiene se rechaza al guardarla, y una lista que lee alguno de ellos no puede renombrarse ni eliminarse hasta que nada la lea.
- Un cambio en una lista llega a cada regla que la lee en la siguiente ejecución de la regla. Las reglas de correlación y **Ejecutar sobre eventos pasados** también leen listas.
- Un monitor de eventos de seguridad lee listas en su **Filtrar por listas de seguimiento**, y una búsqueda en **Eventos** o en una cacería lee una como `user:%vip_users%`. Un signo menos delante, como en `-ip:%admin_addresses%`, conserva los eventos cuyo campo no está en la lista.
- Una lista tiene como máximo 5.000 valores, de ellos como máximo 100 con `*` y 100 rangos, y un proyecto tiene como máximo 200 listas: para una lista más larga, sigue un feed de inteligencia de amenazas. Quien puede crear, editar o eliminar reglas de detección puede hacer lo mismo con las listas, y quien puede editar reglas de detección añade, cambia y quita sus valores. Cualquier rol de Security puede leerlas, y cada cambio queda en el registro de auditoría del proyecto.

### Ejecutar sobre eventos pasados

**Ejecutar sobre eventos pasados** muestra lo que una regla habría encontrado si hubiera estado en marcha, sin abrir, enviar ni escribir nada. Está en la fila de una regla, para la regla tal como está guardada, y bajo **Regla Sigma (YAML)** en el formulario de la regla, para la regla tal como está ahí, antes de que la guardes. Elige **Últimas 24 horas**, **Últimos 7 días** o **Últimos 30 días**.

- Una regla se cuenta como la cuentan sus ejecuciones: en ventanas tan largas como su **Intervalo de evaluación (minutos)**, y un grupo se dispara en una ventana cuando su recuento allí alcanza el **Umbral de número de coincidencias**. Una correlación se lee sobre todo el periodo, y enumera los grupos con los que habría coincidido, cada uno con lo que ocurrió.
- La respuesta dice cuántas veces se habría disparado la regla, cuántas veces al día, para cuántos usuarios, hosts o direcciones, y cuántos eventos coincidieron. Se enumeran los 50 grupos que más se dispararon, cada uno con sus eventos y la última vez que se disparó.
- Se aplican las excepciones de una regla guardada, y la respuesta dice cuántos eventos omitieron y cuántos disparos evitaron. Una regla que no se habría disparado dice lo cerca que estuvo: cuántos eventos coincidieron, y el umbral que ningún grupo alcanzó en una ventana.
- Una regla que se dispararía más de 20 veces al día se dispara más de lo que una persona puede revisar, y la respuesta lo dice, con formas de hacerla más silenciosa.
- Solo lee las fuentes que puedes leer. Una ejecución que tarda más de 45 segundos se detiene y lo dice: elige un periodo más corto.

## Monitores de eventos de seguridad

Un monitor de eventos de seguridad cuenta los eventos que coinciden con sus filtros sobre una ventana deslizante y aplica al recuento los criterios habituales de los monitores: cambia el estado del monitor, abre alertas o incidentes y avisa a la guardia. Crea uno en **Monitores → Crear monitor**, con **Eventos de seguridad** como tipo; aparece allí junto a sus demás monitores.

Su formulario muestra **Monitorear eventos que incluyan este texto**, **Monitorear eventos de seguridad durante (tiempo)**, **Gravedad del evento** y **Clase de evento**. **Filtrar por servicio**, **Filtrar por atributos** y **Filtrar por listas de seguimiento** esperan en **Más campos**, cuya cabecera muestra los que usa un monitor. **Filtrar por listas de seguimiento** conserva los eventos cuyo campo está, o no está, en una de tus [listas de seguimiento](#listas-de-seguimiento). Sus criterios comprueban **Número de eventos de seguridad**.

Un evento cuenta desde que llega, durante tanto tiempo como dure la ventana, aunque haya ocurrido antes. Uno que llega más de un día después de ocurrir no se cuenta. Una conexión importa de una vez los eventos de varios minutos en cada consulta, así que, para alertar por una cantidad de eventos o porque no llegue ninguno, elige una ventana al menos tan larga como su intervalo.

| | Regla de detección | Monitor de eventos de seguridad |
| --- | --- | --- |
| Coincide con | Una regla Sigma | Filtros de gravedad, clase, mensaje, servicio, atributos y listas de seguimiento |
| Ventana | Una tras otra, una por ejecución | Deslizante: de los últimos 5 segundos a 24 horas |
| Cuenta por grupo | Sí, con **Campo de agrupación** | No: un solo recuento para todo lo que coincide |
| Abre | Alertas, incidentes y hallazgos | Un estado, alertas e incidentes |
| Se recupera | No: las alertas siguen abiertas hasta que se resuelven | Sí: el estado vuelve cuando lo hace el recuento |

Escribe la detección en sí como una regla, con su umbral. Usa un monitor cuando quieras una ventana deslizante, un estado que se recupere solo, una página de estado o políticas de guardia distintas por criterio.

### Vigila tus detecciones

Los hallazgos son eventos, así que un monitor puede vigilar las propias reglas:

- Tormentas: un monitor sobre la clase `Detection Finding` que cuenta cada hallazgo. Veinte reglas distintas disparándose en una hora es una señal que ninguna regla por sí sola puede ver.
- Cambios de ritmo: filtra por el `oneuptime.detection.rule_id` de una regla. Una regla que se dispara cada semana y de pronto lo hace cincuenta veces por hora necesita otra respuesta.
- Silencio: los hallazgos que caen a cero, cuando normalmente ves unos pocos, suelen significar que un origen dejó de enviar. Usa un criterio que compruebe un recuento por debajo de un número.

La acción **Crear monitor** de la fila de una regla abre un monitor nuevo ya configurado así: la clase `Detection Finding`, el ID de la regla (nunca su nombre, que un cambio de nombre alteraría) y la última hora. Un monitor así cuenta hallazgos, uno por grupo y ejecución, no los eventos que hay detrás. Para exigir un número de eventos antes de que se dispare nada, usa el **Umbral de número de coincidencias** de la regla.

## Inteligencia de amenazas

**Inteligencia de amenazas** se suscribe a feeds STIX/TAXII de direcciones IP, dominios, URLs, direcciones de email y hashes de archivos maliciosos conocidos. Los eventos que mencionan uno se marcan con atributos `threat.*` al llegar, por los que pueden filtrar las reglas y los monitores, y cada minuto los eventos recientes se cotejan con los feeds y abren alertas y hallazgos como una regla. Consulta [Inteligencia de amenazas](/docs/telemetry/threat-intelligence).

## Retención y facturación

Los eventos de seguridad se facturan por GB ingerido, como el resto de tu telemetría, y se conservan durante tu retención de telemetría: la **Retención predeterminada (días)** del proyecto, en **Ajustes del proyecto → Telemetría y APM → Retención de datos**, o una retención definida en el servicio de telemetría al que pertenecen. Cuando termina la retención de un evento, se elimina.

Todo lo que en Eventos de seguridad lee eventos pasados lee solo los eventos que aún se conservan, y dice cuándo necesitaría más:

- Una regla **Visto por primera vez** cuyo intervalo es más largo que lo que se conservan los eventos decide que un valor es nuevo según los días conservados: con un intervalo de 30 días y 15 días conservados, sus alertas y casos dicen `First awsRegion in 15 days`, y un valor visto por última vez hace 20 días se toma por nuevo. Su fila muestra **Requiere atención**, y **Ver error** dice qué cambiar. El formulario de la regla y el detalle de una regla en la biblioteca de reglas lo dicen antes de guardarla o añadirla. Un conteo o una secuencia cuya ventana es más larga que lo que se conservan los eventos cuenta solo esos.
- **Ejecutar sobre eventos pasados** en un periodo que empieza antes de los eventos conservados dice que los eventos de seguridad se conservan 15 días, así que miró 15 días atrás, y lo que no encontró se dice solo de esos días. Un evento que ocurrió antes pero llegó tarde sigue conservado, y se sigue leyendo. Una regla **Visto por primera vez** dice cuánto de los 30 días anteriores al periodo pudo ver.
- Una cacería cuyo **Intervalo de tiempo** es más largo que lo que se conservan los eventos no encuentra nada más antiguo, y su formulario lo dice.

**Ajustes del proyecto → Telemetría y APM → Retención de datos** lista las reglas activadas que miran más atrás que su **Retención predeterminada (días)**. Para cubrirlas, conserva los eventos más tiempo, con **Cambiar retención** bajo una regla, o acorta el intervalo de una regla a lo que se conserva. OneUptime conserva 15 días salvo que lo cambies, porque la retención fija lo que cuesta tu telemetría y cuánto tiempo se guardan los datos personales de los eventos, como direcciones y nombres de usuario. Una nueva retención se aplica a los eventos que llegan desde entonces, así que las reglas ven más atrás a medida que esos eventos envejecen.

## Borrar a una persona

Cuando alguien le pida que borre sus datos, por ejemplo en virtud del artículo 17 del RGPD, bórrelo en **Eventos de seguridad → Ajustes → Solicitudes de borrado**. Seleccione **Borrar persona** e introduzca su ID de usuario o su dirección de correo electrónico tal como la tenían sus registros antes de que su regla de depuración Hash la ocultara, o el token que un evento muestra en su lugar. Una dirección de correo electrónico también se borra en minúsculas. Añada su propia referencia en **Referencia**, como el número de ticket de la solicitud, nunca el nombre de la persona.

Qué hace la solicitud:

- En menos de un minuto, la persona deja de ser nombrada. Desde entonces, la bóveda de usuarios rechaza sus tokens, así que ningún evento, caso o playbook vuelve a nombrarla, aunque un evento posterior lleve el mismo token: ese evento conserva el token como su usuario, como cualquier token sin usuario guardado. Guardar un token que vuelve nombraría de nuevo a la persona, que es justo lo que le pidió que dejara de hacer.
- En pocos minutos, elimina las entradas de la bóveda sobre ella y vuelve a poner el token en su lugar en los eventos que la nombraban a través de la bóveda: **Usuario de origen**, **Usuario de destino**, los observables y los atributos. Hace lo mismo en los Detection Findings que una regla de detección o un feed de inteligencia de amenazas escribió sobre ella, en su mensaje, sus observables y sus atributos, y marca cada uno de esos hallazgos con `oneuptime.finding_user_erased`. La quita de los títulos, entidades y eventos guardados de los casos y las detecciones, y del riesgo de entidades, también donde una correlación la une con otro valor, como `alice@example.com / 203.0.113.7`.
- También cambian las huellas de lo que la nombraba. Una regla de detección o un feed de inteligencia de amenazas calcula la huella del valor por el que agrupa, como un usuario, con una clave de su proyecto, de modo que nadie puede deducir una huella a partir de una suposición. Las huellas de la persona, en el ID de evento de un Detection Finding, en las detecciones y en las alertas e incidentes que abrió una detección, pasan a ser las del token: la huella que calcula una regla la próxima vez que coincida con ella, así que una alerta abierta sigue agrupando esas coincidencias. Esto incluye una correlación que no escribe Detection Findings ni abre casos: el borrado lee sus valores de los títulos de las alertas e incidentes que abrió y del riesgo de las demás entidades de su grupo, y conserva solo los que sus huellas confirman.
- Cuando un feed de inteligencia de amenazas incluye la dirección de correo electrónico de la persona, nada de lo que OneUptime escribió sobre la coincidencia apunta ya al indicador del feed. En el Detection Finding, en los eventos que coincidieron con el feed, en la detección y el caso, y en la alerta o el incidente que abrió la coincidencia, el ID del indicador pasa a ser `[INDICATOR:…]`, una huella del token, y el nombre y la confianza del indicador desaparecen: `(email-addr, confidence 80)` pasa a ser `(email-addr)`. En un feed pequeño cuyas pocas direcciones tienen cada una su propia confianza, la confianza sola podría señalar de nuevo una dirección, y también un tramo de ella, así que no se conserva ninguna. Por la misma razón, el Detection Finding y la detección toman la gravedad que tiene una coincidencia con un indicador sin confianza, **Media**, sea cual sea la que les dio la confianza del indicador. El feed y el tipo del indicador se conservan. Los eventos también pierden la dirección que coincidió con el feed, `threat.indicator_value`, que recibe el token.
- Lo que esa confianza decidía se calcula de nuevo como si el indicador no tuviera ninguna, donde nadie lo fijó a mano. Un caso que abrió la coincidencia toma la prioridad más urgente que dan ahora sus detecciones, la prioridad con la que se avisó a las personas nunca es más urgente que esa, y sus objetivos de respuesta aún no cumplidos ni incumplidos se mueven como los mueve un cambio de prioridad. Una alerta o un incidente que abrió la coincidencia toma la gravedad que recibe una coincidencia sin confianza, la línea que lo anunció dice esa, y sus recordatorios y los plazos de SLA de un incidente la siguen. No se vuelve a avisar ni a informar a nadie: no se ejecuta ninguna política de guardia y no se publica nada. Una línea en la cronología del caso, o en el feed de la alerta o del incidente, dice que se calculó de nuevo por un borrado, nunca cuál era. Un caso que abrió una persona, o cuya prioridad cambió una persona, un playbook u OneUptime AI, conserva su prioridad, y una alerta o un incidente cuya gravedad se cambió, o no es la que dio la confianza, conserva su gravedad.
- Una ejecución de playbook o una acción de OneUptime AI que espera aprobación para actuar sobre ella se retira, e indica por qué.

Cada solicitud muestra su estado, **En cola**, **Borrando**, **Borrada** o **Fallido**, y lo que cambió: las entradas de la bóveda eliminadas, los eventos y casos que dejaron de nombrarla y las propuestas retiradas. Mientras muestra **Borrando**, una línea debajo indica hasta dónde ha llegado: sacar a la persona de los casos y los eventos, esperar a que se apliquen esos cambios, leer los Detection Findings (qué pasada y hasta la hora de qué hallazgo), cuándo empieza la comprobación final y la propia comprobación final. El borrado empieza dos minutos después de presentar la solicitud, cuando ningún servidor de OneUptime nombra ya a la persona, y una solicitud muestra **Borrada** solo cuando se ha aplicado cada cambio y una última lectura de los Detection Findings del proyecto no encuentra nada más que cambiar. Esa lectura espera hasta que ninguna detección que leyó el nombre de la persona pueda seguir ejecutándose, así que una solicitud suele mostrar **Borrada** unos 15 minutos después de presentarla. Un proyecto con más eventos o Detection Findings de los que puede leer una ejecución se lee en varias ejecuciones, y cada una sigue donde se detuvo la anterior. Una solicitud que falla se vuelve a intentar; tras cinco intentos muestra **Fallido** con el motivo, y los propietarios del proyecto reciben un correo electrónico. La persona sigue sin ser nombrada, y presentar de nuevo la solicitud la reintenta.

Qué deja:

- Lo que escribieron las personas: notas, notas de cierre, tareas, evidencias, campos personalizados y lo que OneUptime AI escribió sobre un caso.
- Los eventos que nombraban a la persona porque sus registros, o un producto que conectó, la tenían en claro, y sus propios registros y trazas, que solo contienen el token.
- Las notificaciones ya enviadas, los títulos y descripciones de los incidentes y alertas que abrió una detección (salvo el ID del indicador y la confianza de un feed de inteligencia de amenazas), la actividad de un caso, las exportaciones, las copias de seguridad y el registro de auditoría.
- La prioridad de un caso, o la gravedad de una alerta o un incidente, que se fijó a mano, como arriba. Y la gravedad de un episodio al que se unió la alerta o el incidente: la gravedad de un episodio solo sube con la de sus miembros, y se queda como está.
- Los propios indicadores de un feed de inteligencia de amenazas. El feed sigue incluyendo la dirección, y sus indicadores se quedan como los tiene el feed. Qué feed coincidió, el tipo del indicador y cuándo también se conservan, así que un feed que incluye una sola dirección de correo electrónico, o cada una de sus pocas direcciones en un momento distinto, todavía puede señalar a la persona.
- El riesgo que una correlación sumó a las demás entidades de su grupo, cuando la correlación también agrupa por un valor que no conlleva riesgo, como un proceso, y no abre ninguna alerta, incidente ni caso. Nada de lo que queda dice cuál era ese valor, así que la huella del grupo se queda como estaba.
- En un OneUptime autoalojado cuyo `ENCRYPTION_SECRET` cambió, los tokens creados antes del cambio: borre cada uno por el token que muestra un evento.

La solicitud conserva quién la presentó y cuándo, su referencia y los tokens de la persona, con los que la bóveda sigue rechazándola. El ID de usuario o la dirección de correo electrónico, y los nombres con los que el borrado encuentra a la persona, se guardan cifrados, donde ninguna página, exportación ni API puede leerlos, y se borran cuando termina el borrado; ClickHouse solo recibe los tokens. Las solicitudes no se pueden editar ni eliminar: son su registro del borrado.

Los Propietarios del proyecto, los Administradores del proyecto, los Administradores de seguridad y cualquiera con Create Security Erasure Request, como su delegado de protección de datos, pueden presentar una solicitud, desde la página o mediante `/security-user-erasure-request` de la API. Todos los roles de seguridad pueden leerlas.

## Solución de problemas

:::details Los eventos no aparecen
Comprueba la clave en `x-oneuptime-token` y la ruta, `/security-events/v1/ingest`. Después comprueba la ventana en **Eventos**, el último día salvo que la cambies: un evento se coloca en su propia hora, así que uno con una marca de tiempo anterior queda fuera.
:::

:::details Una regla nunca coincide
Comprueba su **Estado**: con **Deshabilitado** la regla no se ejecuta, y con **La ejecución falló**, **Ver error** en su fila muestra por qué. Abre un evento que esperabas que coincidiera y compáralo con la regla, campo a campo: un valor simple debe ser igual al campo entero, así que usa `contains` o `*` para una parte. Un atributo se nombra como está en el evento (`threat.matched`, no `attributes.threat.matched`). Con un umbral mayor que 1, las coincidencias tienen que caer en una sola ejecución, o en una sola ventana en una regla en tiempo real.
:::

:::details No se puede activar Ejecutar en tiempo real
La regla lee una expresión regular, en sí misma o en una regla que lee su correlación, y el formulario lo dice: usa `contains`, `startswith` o `endswith` en lugar de `re`. Un proyecto ejecuta como máximo 50 reglas en tiempo real: desactívalo primero en otra regla.
:::

:::details Una regla en tiempo real que cuenta se disparó una sola vez en una ráfaga larga
Se dispara en cuanto un grupo alcanza su recuento en una ventana, y como mucho una vez por ventana: los eventos que siguen en la misma ventana no forman una detección nueva. Si la ráfaga sigue, la ventana siguiente se dispara de nuevo. Con su programación, también se habría disparado una vez en esa ventana, minutos después.
:::

:::details Una regla coincidió, pero no se abrió ninguna alerta
**Alertas e incidentes** está en **Declarar un incidente** o **Ninguno**, o sigue abierta una alerta de la misma regla y el mismo valor de grupo, y las coincidencias posteriores se suman a ella. Un proyecto necesita al menos una gravedad de alerta para que las reglas abran alertas.
:::

:::details Una regla abre demasiadas alertas
Cada valor del **Campo de agrupación** recibe su propia alerta: agrupa por algo más general, sube el umbral o añade un recuento distinto. Si te importa el ritmo más que cada coincidencia, elige **Ninguno** en **Alertas e incidentes** y pon un monitor sobre los hallazgos de la regla.
:::

:::details Una regla se dispara con algo que esperas
Añade una excepción para ello en lugar de desactivar la regla: **Añadir excepción** en la fila de la detección de su caso empieza con la regla y aquello por lo que se disparó. Para cambiar la propia regla, **Ejecutar sobre eventos pasados** bajo su YAML muestra lo que el cambio habría encontrado antes de que guardes.
:::

:::details Una excepción no omite lo que debería
Comprueba su **Estado** en **Excepciones de regla**: una excepción en estado **Caducado** no omite nada, y una ventana de tiempo solo omite los eventos entre sus dos horas. Una entidad se busca como quien actuó, como quien recibió la acción y entre los `observables` del evento; para omitir un valor de otro campo, añade una excepción **Un valor** que nombre ese campo. Sin `*`, un valor debe ser igual al campo entero: `svc-*` omite `svc-backup`, y `svc-` no.
:::

:::details Una regla que lee una lista de seguimiento no coincide
Abre la lista y revisa sus valores: un valor sin `*` debe ser igual al campo entero, sin importar mayúsculas y minúsculas, y una lista que sigue un feed de inteligencia de amenazas solo contiene los indicadores activos del feed de su tipo. Comprueba que la regla lee el campo que llenan tus eventos: **Usar esta lista** empieza con el campo en el que suele estar una lista de su tipo. Un cambio en una lista llega a una regla en su siguiente ejecución.
:::

:::details Una lista de seguimiento no se puede renombrar ni eliminar
Hay reglas, monitores o cacerías que aún la leen por su nombre, y el mensaje los nombra. Cambia el nombre en ellos, o quita la lista de ellos, y luego renómbrala o elimínala.
:::

:::details Una lista leída desde una dirección muestra un error
Su página dice por qué en **Leída desde una dirección**, con lo que respondió la dirección, y la lista conserva los valores de su última lectura correcta. La dirección debe empezar por `https`, responder desde internet sin iniciar sesión y descargar un archivo de texto o CSV de 4 MB como máximo, no una página web. Corrígela en **Editar** y luego elige **Leer ahora**.
:::

:::details Ejecutar una regla sobre eventos pasados no encuentra nada
Solo lee el periodo que eliges y las fuentes que puedes leer. Cuando hubo eventos que coincidieron pero ningún grupo alcanzó el **Umbral de número de coincidencias** en una ventana, la respuesta dice cuántos coincidieron: baja el umbral, o cuenta sobre un **Intervalo de evaluación (minutos)** más largo.
:::

## Próximos pasos

:::cards
- [Inteligencia de amenazas](/docs/telemetry/threat-intelligence): Coteja tus eventos con feeds STIX/TAXII.
- [Casos de seguridad y playbooks](/docs/telemetry/security-cases): Gestiona lo que encuentran tus reglas y responde con playbooks.
- [Google SecOps](/docs/integrations/google-secops): Trae las detecciones y los eventos de Chronicle.
- [Sintaxis de búsqueda](/docs/telemetry/search-syntax): Todo lo que entiende la barra de búsqueda.
- [Referencia de permisos](/docs/permissions/reference): Los roles de seguridad y lo que puede hacer cada uno.
:::
