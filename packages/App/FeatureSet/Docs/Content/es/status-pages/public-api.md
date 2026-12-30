# API pública

Cada página de estado responde a un pequeño conjunto de endpoints JSON de solo lectura: su vista general, un resumen, su disponibilidad, sus incidentes, episodios, eventos de mantenimiento y anuncios. Son los endpoints que carga la propia página de estado, así que devuelven exactamente lo que ve un visitante, y una página pública no necesita clave de API. Úsalos para mostrar tu estado en tu propia aplicación, en un chatbot o en una pantalla mural.

:::cards
- [Endpoints](#endpoints): Un endpoint para cada cosa que muestra la página.
- [Leer la vista general](#leer-la-vista-general): Toda la página en una solicitud, con curl, Node.js y Python.
- [Leer el resumen](#leer-el-resumen): El estado de cada recurso, y qué está en mantenimiento.
- [Disponibilidad en un intervalo de fechas](#disponibilidad-en-un-intervalo-de-fechas): La disponibilidad por recurso y por grupo, de hasta 90 días.
- [Errores](#errores): Qué significa cada código de estado.
:::

## Cómo se responde una solicitud

Cada solicitud nombra la página de estado por su ID o por uno de sus dominios personalizados. OneUptime encuentra la página, aplica las mismas reglas de acceso que encuentra un visitante y responde con JSON.

```mermaid title="Cómo se responde una solicitud a la API de una página de estado"
flowchart TB
    R["Solicitud con el ID<br/>o el dominio de una<br/>página de estado"] --> F{"¿ID bien formado<br/>o dominio<br/>verificado?"}
    F -->|"Sí"| A{"¿Página<br/>archivada?"}
    F -->|"No"| E404["404: Status Page<br/>not found"]
    A -->|"No"| IP{"¿La lista de IP<br/>permitidas deja<br/>pasar al cliente?"}
    A -->|"Sí"| E404
    IP -->|"Sí"| P{"¿La página<br/>es pública?"}
    IP -->|"No"| E403["403: dirección IP<br/>bloqueada"]
    P -->|"No"| S{"¿Sesión iniciada, contraseña<br/>o clave API?"}
    P -->|"Sí"| OK["200 con JSON"]
    S -->|"Sí"| OK
    S -->|"No"| E401["401: no<br/>autenticado"]
```

Una página privada responde a un navegador que ha iniciado sesión en ella o que la ha desbloqueado con su contraseña, o a una solicitud del lado del servidor que lleve una clave API de proyecto en el encabezado `ApiKey`. Consulta [Restringir quién puede ver la página](/docs/status-pages/index#restringir-quién-puede-ver-la-página).

Un ID bien formado que no pertenece a ninguna página de estado sigue el mismo camino que una página privada, y recibe `401`. Si una página pública responde `401`, revisa el ID.

### Leer una página de estado privada con una clave API

Las integraciones del lado del servidor y los proxies de backend pueden leer una página de estado privada enviando una clave API de proyecto en el encabezado `ApiKey`. La clave debe pertenecer al proyecto de la página de estado y tener permiso para leer páginas de estado (como **Visor de páginas de estado**, **Visor**, **Miembro del proyecto**, **Administrador del proyecto**, **Propietario del proyecto** o **Read Project Status Page**), y también se aplican las reglas de permiso o de bloqueo limitadas a etiquetas que tenga la clave. Consulta la [Referencia de la API de OneUptime](/docs/api-reference/api-reference).

```bash
curl -H "ApiKey: $ONEUPTIME_API_KEY" \
  https://oneuptime.com/status-page-api/summary/YOUR_STATUS_PAGE_ID
```

Guarda tu clave API en el servidor y nunca incluyas una clave API de proyecto en código que se ejecute en el navegador. Las respuestas de una página de estado privada llevan siempre `Cache-Control: no-store`.

## Antes de empezar

- **El ID de la página de estado.** Abre la página en el panel (**Páginas de estado → Todas las páginas de estado** y después la página). La tarjeta **Detalles de la página de estado** de su **Vista general** muestra el **ID de la página de estado**.
- **La URL base.** Todos los endpoints de abajo están bajo `/status-page-api`:

| Dónde se ejecuta la página | URL base |
| ------------------- | -------- |
| OneUptime Cloud | `https://oneuptime.com/status-page-api` |
| OneUptime autoalojado | `https://<your-oneuptime-host>/status-page-api` |
| Un dominio personalizado de la página | `https://status.example.com/status-page-api` |

Donde una ruta de abajo diga `{statusPageIdOrDomain}`, puedes enviar el ID de la página o uno de sus dominios personalizados verificados, como `status.example.com`. El endpoint de disponibilidad solo acepta el ID, y responde a un dominio con `401`.

## Endpoints

| Endpoint | Métodos | Devuelve |
| -------- | ------- | ------- |
| `/overview/{statusPageIdOrDomain}` | `GET`, `POST` | Todo lo que muestra la vista general: el estado global, los recursos y grupos, los incidentes y episodios activos, el mantenimiento programado, los anuncios en curso y los datos de las barras de disponibilidad. |
| `/summary/{statusPageIdOrDomain}` | `GET`, `POST` | La página en breve: su estado general, el estado de cada recurso y si le afecta un mantenimiento en curso, los incidentes activos, y el mantenimiento en curso y por venir. |
| `/uptime/{statusPageId}` | `POST` | Los porcentajes de disponibilidad por recurso y por grupo, para un intervalo de fechas. |
| `/incidents/{statusPageIdOrDomain}` | `GET`, `POST` | Los incidentes que lista la página, con sus notas públicas y cambios de estado. |
| `/incidents/{statusPageIdOrDomain}/{incidentId}` | `GET`, `POST` | Un incidente. |
| `/episodes/{statusPageIdOrDomain}` | `GET`, `POST` | Los episodios de incidentes que lista la página. |
| `/episodes/{statusPageIdOrDomain}/{episodeId}` | `GET`, `POST` | Un episodio. |
| `/scheduled-maintenance-events/{statusPageIdOrDomain}` | `GET`, `POST` | Los eventos de mantenimiento que lista la página, con sus notas públicas y cambios de estado. |
| `/scheduled-maintenance-events/{statusPageIdOrDomain}/{scheduledMaintenanceId}` | `GET`, `POST` | Un evento de mantenimiento. |
| `/announcements/{statusPageIdOrDomain}` | `GET`, `POST` | Los anuncios que lista la página. |
| `/announcements/{statusPageIdOrDomain}/{announcementId}` | `GET`, `POST` | Un anuncio. |

Los endpoints siguen los propios ajustes de la página, en la tarjeta **Lo que muestra tu página de estado** (consulta [Elegir qué se muestra en la página](/docs/status-pages/index#elegir-qué-se-muestra-en-la-página)):

- Una lista desactivada rechaza su endpoint, por ejemplo con `Incidents are not enabled on this status page.`
- Cada lista llega hasta donde indica su ajuste **Mostrar … días de historial** (14 de forma predeterminada). La lista de incidentes incluye además cada incidente que aún no está resuelto, la de episodios cada episodio que aún no está resuelto, y la de mantenimiento programado cada evento que está por llegar o en curso.
- Por su ID, un incidente, episodio, evento o anuncio se devuelve sea cual sea su antigüedad, así que un enlace a uno más antiguo sigue funcionando. Uno que la página no muestra en absoluto, como un incidente en un monitor que no está en la página, vuelve como una lista vacía, igual que un episodio privado u oculto en las páginas de estado. Un episodio del que ningún incidente está en la página recibe `404`.

**Qué incidentes devuelve una página.** El endpoint de incidentes devuelve los incidentes de los monitores de la página, menos los limitados a otras páginas de estado, y menos cada incidente no limitado a esta página si la página solo muestra los incidentes limitados a ella (consulta [Una página de estado por audiencia](/docs/status-pages/one-status-page-per-audience)). A qué páginas está limitado un incidente nunca forma parte de la respuesta.

**Cómo organiza una página sus incidentes.** La vista general y las listas de incidentes y de episodios indican el modo de la página en `incidentListMode`: `GroupedByEpisode`, `Separate`, `IncidentsOnly`, `EpisodesOnly`, o `None` en la vista general de una página que no muestra ni incidentes ni episodios. Mientras la página muestra tanto incidentes como episodios y **Mostrar incidentes relacionados en episodios** está activado, cada episodio de `episodes` y `activeEpisodes` incluye `incidents`: aquellos de sus incidentes que muestra la página, del más reciente al más antiguo, cada uno con su `_id`, `title`, `declaredAt`, `incidentSeverity`, `currentIncidentState` y `monitors`. Un incidente leído por su ID incluye entonces `partOfEpisodes`: cada episodio del que forma parte, con su `_id` y su `title`. En el modo agrupado por episodio, con **Mostrar incidentes agrupados por episodio** activado, la página dibuja un episodio como una sola tarjeta y deja sus incidentes fuera de las tarjetas de incidentes, y un episodio del que la página no muestra ningún incidente se queda fuera de las listas; `incidents` y `activeIncidents` siguen conteniendo todos los incidentes que muestra la página, así que quien ignore los episodios no se pierde ninguno. Siempre que un incidente o un episodio nombra sus `monitors`, son solo los de la página. Cuando **Mostrar incidentes relacionados en episodios** está desactivado, se omite `incidents` (no se envían títulos de incidentes individuales en el episodio); mientras **Mostrar incidentes agrupados por episodio** esté activado, cada episodio incluye `incidentIds` en su lugar para que los lectores sigan pudiendo agrupar esos incidentes en la tarjeta del episodio.

## Leer la vista general

La vista general es una sola solicitud para toda la página. Son los mismos datos que dibuja la página de estado, y tienen como mucho 15 segundos de antigüedad.

Los días de las barras de disponibilidad son días UTC salvo que indique una zona horaria: añada `?timezone=Asia/Shanghai` a un `GET`, o envíe `{"timezone": "Asia/Shanghai"}` como cuerpo de un `POST`, y `uptimeDailyAggregate` y `monitorGroupUptimeDailyAggregate` se dividen en los días de esa zona, como pide la página de estado para cada visitante. Una zona que el servidor no conoce es UTC, y ambos dicen en su `timezone` en qué zona se dividieron. En una página con [horario de servicio](/docs/status-pages/resources-and-groups#porcentajes-de-tiempo-de-actividad-y-gráficos-de-historial) son siempre los días de la zona horaria de ese horario.

`monitorStatusTimelines` contiene los cambios de estado de los monitores de la página en el periodo de las barras de disponibilidad, los más recientes primero, 10.000 como mucho: en una página cuyos monitores fluctúan, la mayor parte de la respuesta. La página de estado no dibuja nada a partir de ellos y pide la vista general sin ellos, y usted también puede: añada `?monitorStatusTimelines=false` a un `GET`, o envíe `{"monitorStatusTimelines": false}` como cuerpo de un `POST`. Las barras y los porcentajes de disponibilidad se leen de `uptimeDailyAggregate`, `monitorGroupUptimeDailyAggregate` y `monitorGroupMergedDowntime`, que el servidor mide a partir de cada cambio de estado.

:::tabs
@tab curl
```bash
curl https://oneuptime.com/status-page-api/overview/YOUR_STATUS_PAGE_ID
```
@tab Node.js
```javascript title="status.mjs"
// Node.js 18 or later: fetch is built in. Run with `node status.mjs`.
const statusPageId = "YOUR_STATUS_PAGE_ID";

const response = await fetch(
  `https://oneuptime.com/status-page-api/overview/${statusPageId}`,
);
const body = await response.json();

if (!response.ok) {
  throw new Error(`${response.status}: ${body.error}`);
}

console.log(body.overallStatus?.name); // "Operational"
```
@tab Python
```python title="status.py"
# Python 3, standard library only. Run with `python3 status.py`.
import json
import urllib.request

STATUS_PAGE_ID = "YOUR_STATUS_PAGE_ID"
url = f"https://oneuptime.com/status-page-api/overview/{STATUS_PAGE_ID}"

with urllib.request.urlopen(url, timeout=10) as response:
    overview = json.load(response)

print((overview.get("overallStatus") or {}).get("name"))  # Operational
```
:::

El estado global es el peor estado actual de los monitores y grupos de monitores de la página, el que tiene la prioridad más alta. Los recursos que la página muestra como **No monitoreado**, listados en `notMonitoredResourceIds`, quedan fuera. Un estado de monitor tiene este aspecto:

```json
{
  "_id": "cc80b385-4190-42a3-ae8b-9b391e90d79f",
  "name": "Operational",
  "color": { "_type": "Color", "value": "#2ab57d" },
  "isOperationalState": true,
  "priority": 1
}
```

### Qué devuelve la vista general

| Clave | Qué contiene |
| --- | ------------- |
| `overallStatus` | El estado global de la página, un estado de monitor como el de arriba. Una página sin nada recibe el estado del proyecto con la prioridad más baja, y una página que muestra todos sus recursos como **No monitoreado** recibe `null`. |
| `statusPage` | Los ajustes públicos de la página: su título, descripción, marca y lo que muestra. En una página con [horario de servicio](/docs/status-pages/resources-and-groups#porcentajes-de-tiempo-de-actividad-y-gráficos-de-historial), también `serviceHours` y `serviceHoursTimezone`, y `serviceHoursExceptHolidays` cuando los festivos quedan fuera. |
| `statusPageResources` | Cada recurso: su nombre visible, descripción, grupo, monitor o grupo de monitores, y opciones de visualización. |
| `resourceGroups` | Los grupos, con `parentStatusPageGroupId` para los grupos anidados. |
| `monitorStatuses` | Cada estado de monitor del proyecto, de la prioridad más baja a la más alta. |
| `monitorGroupCurrentStatuses`, `monitorsInGroup` | El estado actual de cada grupo de monitores de la página y los monitores que contiene. |
| `notMonitoredResourceIds` | Los ID de los recursos que la página muestra como **No monitoreado**: un monitor con el monitoreo desactivado, o un grupo de monitores cuyos monitores lo tienen todos desactivado. También incluye los recursos de `notMonitoredYetResourceIds`. No deciden ningún estado, y un grupo así no tiene entrada en `monitorGroupCurrentStatuses`. |
| `notMonitoredYetResourceIds` | Los ID de los recursos que la página muestra como **Aún no monitoreado**: un monitor que nada ha comprobado todavía, aún en el estado operativo en el que empieza todo monitor, o un grupo de monitores en el que todavía no se ha comprobado ningún monitor. |
| `uptimeDailyAggregate`, `monitorGroupUptimeDailyAggregate`, `monitorGroupMergedDowntime`, `statusPageHistoryChartBarColorRules` | A partir de qué se dibujan las barras de disponibilidad, y las reglas de color de las barras de la página. En una página con horario de servicio, cada día dice en `serviceSeconds` cuántos de sus segundos abarca: `0` en un día cerrado. |
| `monitorStatusTimelines` | Los cambios de estado de los monitores de la página en el periodo de las barras de disponibilidad, los más recientes primero, 10.000 como mucho. Se omiten cuando pide la vista general sin ellos. |
| `activeIncidents`, `incidentPublicNotes`, `incidentStateTimelines`, `incidentStates` | Los incidentes sin resolver que muestra la página, sus notas públicas y cambios de estado, y los estados de incidente del proyecto. |
| `timelineIncidents` | Los incidentes dentro de la ventana de las barras de disponibilidad, incluidos los resueltos, para las descripciones emergentes de las barras. |
| `timelineEpisodes` | En una página que muestra episodios pero no incidentes — o en una página que agrupa incidentes por episodio con **Mostrar incidentes relacionados en episodios** desactivado — lo que muestran los cuadros emergentes y diálogos diarios de las barras en lugar de esos incidentes agrupados: cada episodio detrás de un incidente dentro de la ventana de las barras, con solo `declaredAt` y los `monitors` de la página de cada uno de los incidentes que la página mostraría por separado. Vacío en todas las demás páginas. |
| `activeEpisodes`, `episodePublicNotes`, `episodeStateTimelines` | Lo mismo para los episodios de incidentes. Cada episodio incluye `monitors`, los monitores de la página en los que están los incidentes que muestra, y, mientras la página también muestra incidentes, `incidents` (o `incidentIds` cuando se agrupa con **Mostrar incidentes relacionados en episodios** desactivado). |
| `incidentListMode` | Cómo organiza la página sus incidentes y episodios: `GroupedByEpisode`, `Separate`, `IncidentsOnly`, `EpisodesOnly` o `None`. |
| `scheduledMaintenanceEvents`, `scheduledMaintenanceEventsPublicNotes`, `scheduledMaintenanceStateTimelines`, `scheduledMaintenanceStates` | Los eventos de mantenimiento que están por llegar o en curso, sus notas públicas y cambios de estado. |
| `timelineScheduledMaintenanceEvents` | Los eventos de mantenimiento dentro de la ventana de las barras de disponibilidad que ya han empezado, en curso o pasados, para las descripciones emergentes de las barras y el diálogo de cada día: los que muestra la página y que incluyen alguno de sus monitores, cada uno solo con los monitores de la página. |
| `activeAnnouncements` | Los anuncios que se muestran ahora: empezados y sin terminar. |

## Leer el resumen

El resumen es la vista general reducida a lo que una herramienta de monitoreo pregunta a una página: el estado de cada recurso, y si le afecta un evento de mantenimiento en curso. Sigue siendo pequeño por mucho historial que muestre la página, y es lo que lee el [monitor de página de estado externa](/docs/monitor/external-status-page-monitor#páginas-de-estado-de-oneuptime) de otro OneUptime. Sale de la misma caché que la vista general, tras las mismas reglas de acceso.

```bash
curl https://oneuptime.com/status-page-api/summary/YOUR_STATUS_PAGE_ID
```

La respuesta:

```json
{
  "overallStatus": {
    "name": "Operational",
    "color": "#2ab57d",
    "isOperational": true
  },
  "resources": [
    {
      "id": "cfffa3c3-fdf3-4cd7-9585-d6d408a14663",
      "name": "Checkout API",
      "groupName": "Core / APIs",
      "currentStatus": {
        "name": "Operational",
        "color": "#2ab57d",
        "isOperational": true
      },
      "isMonitored": true,
      "isUnderMaintenance": true
    }
  ],
  "activeIncidents": [],
  "ongoingScheduledMaintenance": [
    {
      "id": "6a1e2a3b-0f4c-4d5e-8f60-718293a4b5c6",
      "title": "Database upgrade",
      "startsAt": "2026-10-25T02:00:00.000Z",
      "endsAt": "2026-10-25T04:00:00.000Z",
      "state": "Ongoing",
      "affectedResourceIds": ["cfffa3c3-fdf3-4cd7-9585-d6d408a14663"]
    }
  ],
  "upcomingScheduledMaintenance": []
}
```

| Clave | En el resumen |
| --- | -------------- |
| `overallStatus` | El estado general de la página, como lo muestra su banner: `name`, `color` e `isOperational`. `null` cuando la página muestra todos sus recursos como **No monitoreado**. |
| `resources` | Cada recurso que muestra la página, en su orden: su `name` en la página, su `groupName` con los grupos que tiene encima, su `currentStatus`, `isMonitored` e `isUnderMaintenance`. |
| `activeIncidents` | Los incidentes sin resolver que muestra la página, cada uno con los `affectedResourceIds` de los recursos a los que afecta. En una página que muestra episodios pero no incidentes, sus episodios activos, que su vista general enumera como sus incidentes activos. |
| `ongoingScheduledMaintenance`, `upcomingScheduledMaintenance` | Los eventos de mantenimiento en curso y por venir, cada uno con sus `affectedResourceIds`. |

El `currentStatus` de un recurso es `null` cuando la página no lo muestra, y cuando `isMonitored` es `false`: nada comprueba el recurso, porque el monitoreo de su monitor está desactivado o todos los monitores de su grupo de monitores lo tienen desactivado, así que la página lo muestra como **No monitoreado**, o nada lo ha comprobado todavía, así que la página lo muestra como **Aún no monitoreado**. `isUnderMaintenance` es `true` mientras un evento en curso nombra uno de los monitores del recurso, o un monitor de su grupo de monitores, sea cual sea el estado de esos monitores.

## Disponibilidad en un intervalo de fechas

`POST /uptime/{statusPageId}` devuelve la disponibilidad de cada recurso y grupo de la página entre dos fechas. Ambas fechas son opcionales:

| Campo | Predeterminado | Notas |
| ----- | ------- | ----- |
| `startDate` | Hace 14 días | Una fecha y hora ISO 8601. |
| `endDate` | Ahora | No puede ser anterior a `startDate`. El intervalo puede abarcar como máximo 90 días. |

:::tabs
@tab curl
```bash
curl -X POST https://oneuptime.com/status-page-api/uptime/YOUR_STATUS_PAGE_ID \
  -H "Content-Type: application/json" \
  -d '{"startDate": "2026-09-01T00:00:00Z", "endDate": "2026-09-30T23:59:59Z"}'
```
@tab Node.js
```javascript title="uptime.mjs"
// Node.js 18 or later. Run with `node uptime.mjs`.
const statusPageId = "YOUR_STATUS_PAGE_ID";

const response = await fetch(
  `https://oneuptime.com/status-page-api/uptime/${statusPageId}`,
  {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({
      startDate: "2026-09-01T00:00:00Z",
      endDate: "2026-09-30T23:59:59Z",
    }),
  },
);
const uptime = await response.json();

for (const group of uptime.groupUptimes) {
  console.log(group.statusPageGroupName, group.uptimePercent);
}
```
@tab Python
```python title="uptime.py"
# Python 3, standard library only. Run with `python3 uptime.py`.
import json
import urllib.request

STATUS_PAGE_ID = "YOUR_STATUS_PAGE_ID"

request = urllib.request.Request(
    f"https://oneuptime.com/status-page-api/uptime/{STATUS_PAGE_ID}",
    data=json.dumps(
        {"startDate": "2026-09-01T00:00:00Z", "endDate": "2026-09-30T23:59:59Z"}
    ).encode(),
    headers={"Content-Type": "application/json"},
    method="POST",
)

with urllib.request.urlopen(request, timeout=10) as response:
    uptime = json.load(response)

for group in uptime["groupUptimes"]:
    print(group["statusPageGroupName"], group["uptimePercent"])
```
:::

La respuesta:

```json
{
  "statusPageResourceUptimes": [
    {
      "statusPageResourceId": {
        "_type": "ObjectID",
        "value": "cfffa3c3-fdf3-4cd7-9585-d6d408a14663"
      },
      "uptimePercent": 99.98,
      "statusPageResourceName": "Checkout API",
      "currentStatus": {
        "_id": "cc80b385-4190-42a3-ae8b-9b391e90d79f",
        "name": "Operational",
        "color": { "_type": "Color", "value": "#2ab57d" },
        "isOperationalState": true,
        "priority": 1
      },
      "isMonitored": true
    }
  ],
  "groupUptimes": [
    {
      "statusPageGroupId": {
        "_type": "ObjectID",
        "value": "df7632c4-c5c0-453c-88bf-9ee3d68d45f2"
      },
      "parentStatusPageGroupId": null,
      "uptimePercent": 99.98,
      "statusPageResourceUptimes": [
        {
          "statusPageResourceId": {
            "_type": "ObjectID",
            "value": "8175534f-aa77-456c-ad5b-b8e7b85876aa"
          },
          "uptimePercent": 99.98,
          "statusPageResourceName": "Web app",
          "currentStatus": {
            "_id": "cc80b385-4190-42a3-ae8b-9b391e90d79f",
            "name": "Operational",
            "color": { "_type": "Color", "value": "#2ab57d" },
            "isOperationalState": true,
            "priority": 1
          },
          "isMonitored": true
        }
      ],
      "statusPageGroupName": "Web",
      "currentStatus": {
        "_id": "cc80b385-4190-42a3-ae8b-9b391e90d79f",
        "name": "Operational",
        "color": { "_type": "Color", "value": "#2ab57d" },
        "isOperationalState": true,
        "priority": 1
      },
      "isMonitored": true
    }
  ],
  "startDate": "2026-09-01T00:00:00.000Z",
  "endDate": "2026-09-30T23:59:59.000Z"
}
```

| Clave | Qué contiene |
| --- | ------------- |
| `statusPageResourceUptimes` | Los recursos que no están en ningún grupo, los que los visitantes ven arriba de la página. |
| `groupUptimes` | Una entrada por grupo. `uptimePercent` y `currentStatus` de un grupo cubren cada recurso por debajo de él, incluidos los grupos anidados; su `statusPageResourceUptimes` solo lista los recursos que están directamente en él. Reconstruye el árbol con `parentStatusPageGroupId`. |
| `uptimePercent` | Redondeado a la precisión propia del recurso o del grupo. `null` cuando el recurso o el grupo no muestra un porcentaje de disponibilidad. |
| `currentStatus` | `null` cuando el recurso o el grupo no muestra su estado actual. |
| `isMonitored` | `false` cuando la página muestra el recurso como **No monitoreado**, y para un grupo cuando ocurre con todos los recursos que tiene debajo. Su `currentStatus` es entonces `null`. |

El tiempo cuenta como inactividad cuando su estado de monitor es uno de los estados de **Cuenta como tiempo de inactividad** de la página. En una página con horario de servicio solo cuenta el tiempo dentro de él, y la respuesta lo indica con las mismas claves que el `statusPage` del resumen.

## Incidentes, episodios, mantenimiento y anuncios

Cada uno de estos endpoints, tanto los de lista como los de un solo elemento, responde a `GET` además de a `POST`.

:::tabs
@tab curl
```bash
# The incidents the page lists
curl https://oneuptime.com/status-page-api/incidents/YOUR_STATUS_PAGE_ID

# One maintenance event
curl https://oneuptime.com/status-page-api/scheduled-maintenance-events/YOUR_STATUS_PAGE_ID/EVENT_ID
```
@tab Node.js
```javascript title="incidents.mjs"
// Node.js 18 or later. Run with `node incidents.mjs`.
const statusPageId = "YOUR_STATUS_PAGE_ID";

const response = await fetch(
  `https://oneuptime.com/status-page-api/incidents/${statusPageId}`,
);
const { incidents } = await response.json();

for (const incident of incidents) {
  console.log(incident.title, incident.currentIncidentState?.name);
}
```
@tab Python
```python title="incidents.py"
# Python 3, standard library only. Run with `python3 incidents.py`.
import json
import urllib.request

STATUS_PAGE_ID = "YOUR_STATUS_PAGE_ID"
url = f"https://oneuptime.com/status-page-api/incidents/{STATUS_PAGE_ID}"

with urllib.request.urlopen(url, timeout=10) as response:
    incidents = json.load(response)["incidents"]

for incident in incidents:
    print(incident["title"], (incident.get("currentIncidentState") or {}).get("name"))
```
:::

| Endpoint | Claves de la respuesta |
| -------- | -------------------- |
| Incidentes | `incidents`, `incidentPublicNotes`, `incidentStateTimelines`, `incidentStates`, `statusPageResources`, `monitorsInGroup`, `incidentListMode` |
| Episodios | `episodes`, `episodePublicNotes`, `episodeStateTimelines`, `incidentStates`, `statusPageResources`, `monitorsInGroup`, `incidentListMode` |
| Eventos de mantenimiento | `scheduledMaintenanceEvents`, `scheduledMaintenanceEventsPublicNotes`, `scheduledMaintenanceStateTimelines`, `scheduledMaintenanceStates`, `statusPageResources`, `monitorsInGroup` |
| Anuncios | `announcements`, `statusPageResources`, `monitorsInGroup` |

Una solicitud de un solo elemento responde con las mismas claves, que contienen ese único registro.

## Errores

Un error responde con un código de estado y un cuerpo JSON que explica el motivo:

```json
{ "error": "You can only get uptime for 90 days. Please select a date range within 90 days." }
```

| Estado | Cuándo |
| ------ | ---- |
| `400` | La solicitud pide algo que la página no muestra, como una lista desactivada, el intervalo de disponibilidad supera los 90 días o termina antes de empezar, o el encabezado `ApiKey` no es válido, ha caducado o está desactivado. |
| `401` | La página es privada y la solicitud no tiene sesión iniciada, contraseña ni encabezado `ApiKey` para ella. Un ID bien formado que no pertenece a ninguna página de estado también recibe `401`. |
| `402` | El encabezado `ApiKey` pertenece a un proyecto cuyo plan no incluye claves API. |
| `403` | La lista de IP permitidas de la página no incluye la dirección del cliente. |
| `404` | El ID no está bien formado, ningún dominio personalizado verificado coincide, la página está archivada o el encabezado `ApiKey` pertenece a un proyecto diferente. Un episodio del que ningún incidente está en la página también recibe `404`. |
| `422` | El encabezado `ApiKey` pertenece al proyecto de la página, pero no tiene permiso para leer esta página de estado (o lo excluyen permisos limitados a etiquetas o una regla de bloqueo). |

## Otras formas de leer una página de estado

- **RSS.** Cada página de estado sirve `/rss`, un feed de sus incidentes y episodios, anuncios y eventos de mantenimiento, cada uno con la fecha que le da la página, y con sus incidentes organizados como los organiza la página. Consulta [La insignia incrustable y el feed RSS](/docs/status-pages/index#la-insignia-incrustable-y-el-feed-rss).
- **llms.txt.** Junto a `/rss`, cada página de estado sirve `/llms.txt`, que dirige a los agentes de IA al feed RSS y al JSON de la vista general.
- **MCP.** Los agentes de IA pueden leer la página a través del servidor MCP de OneUptime en `https://oneuptime.com/mcp`, sin clave de API, pasando el ID o el dominio de la página como `statusPageIdOrDomain`. Está activado de forma predeterminada; desactívalo con **Habilitar servidor MCP** en **Avanzado → Uso compartido e informes** (en la pestaña **MCP**), en el menú lateral de la página. Consulta [Servidor MCP](/docs/ai/mcp-server).
- **La API REST.** Para crear o cambiar páginas de estado, recursos, suscriptores y anuncios, usa la [API de OneUptime](/docs/api-reference/api-reference) con una clave de API.

## Próximos pasos

:::cards
- [Visión general de las páginas de estado](/docs/status-pages/index): Qué muestra una página de estado y quién puede verla.
- [Recursos y grupos de la página de estado](/docs/status-pages/resources-and-groups): Los recursos y grupos que devuelven estos endpoints.
- [Una página de estado por audiencia](/docs/status-pages/one-status-page-per-audience): Por qué una página lista un incidente que otra no lista.
- [Marca y dominios de la página de estado](/docs/status-pages/branding-and-domains): Sirve la página, y estos endpoints, en tu propio dominio.
:::
