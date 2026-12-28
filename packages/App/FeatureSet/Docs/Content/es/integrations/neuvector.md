# NeuVector

Recibe alertas en tiempo de ejecución de contenedores e informes de escaneo CVE de [NeuVector](https://open-docs.neuvector.com/) (SUSE Security) en Eventos de seguridad de OneUptime a medida que ocurren, vincula los hallazgos con los clústeres y nodos de Kubernetes que supervisas, y pon en cuarentena los contenedores comprometidos desde Playbooks de seguridad. El webhook JSON de NeuVector envía eventos de salida por HTTPS a una conexión de NeuVector mediante HTTP Basic Auth, así que no se sondea nada y tu controlador nunca necesita acceso entrante desde internet salvo que actives la cuarentena de contenedores.

:::cards
- [Configurar la conexión](#configurar-la-conexión): Crea una conexión de NeuVector, configura su webhook JSON y vincula las Response Rules.
- [Qué se recibe](#qué-se-recibe): Cómo las amenazas, incidentes, infracciones, informes CVE y hallazgos de cumplimiento de NeuVector se mapean a eventos OCSF y Riesgo de entidades.
- [Poner contenedores en cuarentena con playbooks](#poner-contenedores-en-cuarentena-con-playbooks): Aísla contenedores y pods de Kubernetes comprometidos con aprobación, Entidades protegidas y liberación con un clic.
- [Solución de problemas](#solución-de-problemas): Qué significa cada error y cómo resolverlo.
:::

## Cómo funciona

```mermaid title="De un evento de NeuVector a un caso de seguridad y cuarentena"
flowchart TB
    nv["NeuVector genera<br/>alerta o informe CVE"] --> rule["Response Rule dispara<br/>el webhook oneuptime"]
    rule --> ingest["POST a OneUptime<br/>con Basic Auth"]
    ingest --> event["Guardado en OCSF,<br/>ligado al clúster"]
    event --> play["Abre un caso o suma<br/>a Riesgo de entidades"]
```

Las Response Rules de NeuVector envían los eventos de seguridad coincidentes y los informes de escaneo CVE a través de un webhook JSON a la ingesta de Eventos de seguridad de OneUptime (`/security-events/v1/ingest?connection=<id>&format=neuvector`). Como los webhooks de NeuVector se autentican con HTTP Basic Auth en lugar de cabeceras personalizadas, OneUptime acepta el nombre de usuario `oneuptime` con tu clave de ingesta de telemetría del servidor como contraseña, manteniendo el secreto fuera de la URL.

- Las amenazas en tiempo de ejecución, incidentes, infracciones de políticas de red y eventos denegados de control de admisión se guardan como eventos [OCSF](https://schema.ocsf.io/) Detection Finding (clase `2004`) y abren casos a partir de la gravedad configurada en **Abrir casos desde** de la conexión.
- Los informes de escaneo CVE (`Container.Scan.Report`, `Host.Scan.Report`, `Registry.Scan.Report`, `Platform.Scan.Report`) se guardan como eventos Vulnerability Finding (clase `2002`). No abren un caso ruidoso en cada escaneo; en su lugar, añaden puntos de riesgo una vez por tipo de informe al **Riesgo de entidades** del nodo afectado, de modo que las CVE de alta gravedad se combinan con las alertas en tiempo de ejecución para abrir un caso cuando el riesgo supera tu umbral.
- Las infracciones de cumplimiento se guardan como eventos Compliance Finding (clase `2003`) y alimentan **Riesgo de entidades** de la misma manera.
- Los eventos `Container.Quarantined` y `Container.Unquarantined` se guardan como eventos Informational y nunca abren casos, evitando bucles de retroalimentación cuando OneUptime pone una carga de trabajo en cuarentena.

## Antes de empezar

- En OneUptime, el rol Propietario del proyecto, Administrador del proyecto o Administrador de seguridad. Los roles Miembro de seguridad y Visor de seguridad pueden ver las conexiones, pero no cambiarlas.
- NeuVector 5.x (escrito con NeuVector v5.7.0) con acceso a `Settings > Configuration > Webhooks` y `Policy > Response Rules`.
- HTTPS saliente desde el controlador de NeuVector hacia tu instalación de OneUptime.
- Para poner también contenedores en cuarentena desde playbooks: que OneUptime pueda llegar a la API REST del controlador de NeuVector (normalmente puerto `10443`) y una clave de API de NeuVector (o cuenta de usuario) con permiso para ver y poner cargas de trabajo en cuarentena.

## Configurar la conexión

:::steps
### Añadir la conexión en OneUptime

Abre **Productos → Eventos de seguridad → Conexiones** (`/dashboard/{projectId}/security-events/connections`), haz clic en **Añadir conexión**, elige **NeuVector** y haz clic en **Siguiente**. Para recibir únicamente alertas e informes de CVE, deja vacíos todos los ajustes del controlador; para habilitar la cuarentena de contenedores, rellena los ajustes del controlador de abajo.

### Probarla antes de guardar

Haz clic en **Probar esta configuración** en **Probar antes de guardar**. Sin una URL del controlador configurada, la prueba confirma el modo de solo envío sin hacer solicitudes salientes. Con una URL del controlador configurada, OneUptime comprueba la conectividad, la verificación TLS, la autenticación y el acceso de lectura a las cargas de trabajo. Haz clic en **Siguiente**, da un **Nombre** a la conexión en el paso **Alertas**, elige **Abrir casos desde** y guarda.

### Agregar el webhook JSON en NeuVector

Al guardar la conexión se abre **Enviar alertas** (que puedes volver a abrir desde la fila de la conexión). Elige una clave de ingesta del servidor, luego en la consola de NeuVector abre `Settings > Configuration > Webhooks`, haz clic en `Add`, activa `Use Basic Auth` e introduce:

| Campo de NeuVector | Valor |
| --- | --- |
| Name | `oneuptime` |
| Type | `JSON` |
| URL | `https://oneuptime.com/security-events/v1/ingest?connection=YOUR_CONNECTION_ID&format=neuvector` |
| Username | `oneuptime` |
| Password | Tu clave de ingesta de telemetría del servidor de OneUptime |

### Vincular Response Rules

Abre `Policy > Response Rules` y añade reglas cuyas `Actions` incluyan `webhook` apuntando a `oneuptime`:

- Regla `Security Event`: coincide con amenazas en tiempo de ejecución, incidentes de procesos/archivos/privilegios e infracciones de políticas de red.
- Regla `CVE Report` (opcional): reenvía informes de escaneo de vulnerabilidades de contenedores, hosts, registros y plataformas.

En cuanto salta un evento coincidente, **Enviar alertas** indica la hora de llegada y enlaza directamente con **Ver alertas**.
:::

| Ajuste | Qué introducir |
| --- | --- |
| **URL del controlador** | Solo para poner contenedores en cuarentena: dónde OneUptime accede a la API REST del controlador de NeuVector por `https` (normalmente puerto `10443`), como `https://neuvector-controller.example.com:10443`. |
| **Nombre de usuario** | En **Más campos**, opcional: solo al iniciar sesión con una cuenta de usuario de NeuVector en lugar de una clave de API. Requiere un rol con permiso para poner cargas de trabajo en cuarentena. |
| **Clave de API** | Solo para poner contenedores en cuarentena: una clave de API de NeuVector en formato `name:secret` con permiso para ver y poner cargas de trabajo en cuarentena. Recomendada frente a nombre de usuario y contraseña; cifrada en reposo y nunca devuelta por la API. |
| **Contraseña** | En **Más campos**, opcional: la contraseña de la cuenta de usuario de NeuVector anterior, cuando no se utiliza una clave de API. Cifrada en reposo y nunca devuelta por la API. |
| **Certificado de la CA** | En **Más campos**, opcional: el certificado de la CA privada o de tu clúster en formato PEM cuando firmó el certificado del controlador. OneUptime verifica el certificado TLS del controlador frente a él y nunca omite la verificación TLS. |

## Qué se recibe

Cada evento de NeuVector se guarda con proveedor y producto `NeuVector` y se mapea a OCSF:

| Payload de NeuVector | Clase OCSF | Abre casos | Alimenta Riesgo de entidades |
| --- | --- | --- | --- |
| Amenazas (`threat_id`, IPS/WAF/DLP) | Detection Finding (`2004`) | Desde **Abrir casos desde** | Sí |
| Incidentes en tiempo de ejecución (proceso, privilegio, archivo, túnel, paquete) | Detection Finding (`2004`) | Desde **Abrir casos desde** | Sí |
| Infracciones de políticas de red (`policy_action`) | Detection Finding (`2004`) | Desde **Abrir casos desde** | Sí |
| Admission Control (`Denied`, `Violation`) | Detection Finding (`2004`) | Desde **Abrir casos desde** | Sí |
| Informes de escaneo CVE (`*.Scan.Report`) | Vulnerability Finding (`2002`) | Mediante umbral de Riesgo de entidades | Sí (una vez por tipo de informe) |
| Infracciones de cumplimiento (`Compliance.*.Violation`, CIS) | Compliance Finding (`2003`) | Mediante umbral de Riesgo de entidades | Sí (una vez por tipo de comprobación) |
| `Container.Quarantined` / `Container.Unquarantined` | Detection Finding (`2004`, Informational) | Nunca | No |
| `Exposure.Report` (si se reenvía mediante syslog JSON) | Network Activity (`4001`, Informational) | Nunca | No |

Cada evento se vincula con la infraestructura que OneUptime ya supervisa:

- `host_name` rellena **Host de origen** y **Host de destino**, enlazando directamente con **Hosts**, **Nodos de Kubernetes** y **Riesgo de entidades** de OneUptime.
- `cluster_name` se guarda en observables y `k8s.cluster.name`, enlazando con tu **Clúster de Kubernetes** y cualquier **Incidente** que le afecte.
- Las cargas de trabajo de contenedores y pods se adjuntan como entidades **Contenedor** con el formato `<namespace>/<workload_name>` (o `<workload_name>` para contenedores independientes), de modo que los casos se agrupan por pod comprometido en lugar de fusionar pods no relacionados en el mismo nodo.
- Los ID de CVE críticos y altos de los informes de escaneo se guardan en los atributos `neuvector.cve.*` y en observables para que puedas buscar cualquier CVE en todos los clústeres.

## Poner contenedores en cuarentena con playbooks

Cuando tu conexión de NeuVector tiene configuradas una **URL del controlador** y credenciales, los Playbooks de seguridad pueden aislar y liberar contenedores comprometidos:

- **Poner en cuarentena el contenedor en NeuVector** — resuelve la entidad **Contenedor** del caso en NeuVector y llama a `PATCH /v1/workload/{id}` con `{"config": {"quarantine": true}}`, bloqueando todo el tráfico de red hacia y desde ese pod. Como es una acción disruptiva, espera aprobación de forma predeterminada.
- **Liberar el contenedor en NeuVector** — levanta la cuarentena (`{"config": {"quarantine": false}}`), también disponible como acción de deshacer **Liberar** en un clic directamente en la ejecución del playbook.

Comportamientos de seguridad importantes:

- **Solo contenedores y pods:** La API REST de NeuVector pone en cuarentena cargas de trabajo de contenedores y pods, no nodos worker de Kubernetes ni hosts Linux. Las alertas exclusivas de host nunca se envían a cuarentena en NeuVector.
- **Resolución del contenedor del pod:** En Kubernetes, NeuVector solo acepta la cuarentena en el contenedor del pod (`share_ns_with` vacío). Si un ID de contenedor apunta a un contenedor de aplicación hijo, OneUptime sigue automáticamente `share_ns_with` para poner en cuarentena el contenedor del pod.
- **Protección contra ambigüedad:** Si un nombre de contenedor sin espacio de nombres coincide con varios pods en ejecución en distintos espacios de nombres, OneUptime se niega a adivinar y hace fallar el paso claramente en lugar de poner en cuarentena el pod equivocado.
- **Entidades protegidas:** Añade espacios de nombres o cargas de trabajo críticos en **Eventos de seguridad → Entidades protegidas** con el tipo **Contenedor** (por ejemplo `kube-system/*` o `neuvector/*`) para que los playbooks nunca los pongan en cuarentena.

## Solución de problemas

| Síntoma | Causa y solución |
| --- | --- |
| El webhook devuelve HTTP `401` | Comprueba que `Use Basic Auth` esté activado en NeuVector con el nombre de usuario `oneuptime` y una clave de ingesta de telemetría del servidor activa como contraseña. |
| El webhook devuelve HTTP `400` | Verifica que la URL incluya `?connection=<id>&format=neuvector` copiada desde **Enviar alertas** y que `Type` del webhook de NeuVector esté establecido en `JSON`. |
| La prueba del controlador falla con un error de certificado no confiable | Los controladores de NeuVector suelen usar un certificado autofirmado o de una CA de clúster en el puerto `10443`. Pega el certificado de la CA emisora (PEM) en **Más campos → Certificado de la CA**. |
| La cuarentena devuelve HTTP `401` o `403` | Confirma que la **Clave de API** tenga el formato `name:secret`, no haya caducado y pertenezca a un rol de NeuVector con permiso para ver y poner cargas de trabajo en cuarentena. |
| La cuarentena informa que la carga de trabajo no se puede poner en cuarentena | Los pods con red del host (`hostNetwork: true`) y los contenedores de sistema propios de NeuVector tienen `cap_quarantine: false` en NeuVector y no se pueden poner en cuarentena. |

:::details NeuVector envía sus alertas, pero no se guarda ninguna
OneUptime guarda lo que envía NeuVector dentro de la misma solicitud que lo trae, haya o no workers en segundo plano: nada se guarda después. Cuando no puede guardar una alerta, responde `503` con `Retry-After`, y **Probar conexión** muestra una comprobación **Security event storage** fallida. En una instalación autoalojada, comprueba que ClickHouse está en marcha y que la aplicación puede llegar a él.
:::

## Próximos pasos

:::cards
- [Eventos de seguridad](/docs/telemetry/security-events): Busca, correlaciona y alerta sobre lo que envía NeuVector.
- [Casos de seguridad](/docs/telemetry/security-cases): Trabaja los casos que abren las detecciones de NeuVector, y pon contenedores en cuarentena desde playbooks.
- [Descripción general de integraciones](/docs/integrations/index): Las demás herramientas que puedes conectar.
:::
