# API publique

Chaque page de statut répond à un petit ensemble de points de terminaison JSON en lecture seule : sa vue d'ensemble, un résumé, sa disponibilité, ses incidents, ses épisodes, ses événements de maintenance et ses annonces. Ce sont les points de terminaison que la page de statut charge elle-même : ils renvoient donc exactement ce que voit un visiteur, et une page publique n'a besoin d'aucune clé d'API. Utilisez-les pour afficher votre statut dans votre propre application, un chatbot ou un écran mural.

:::cards
- [Points de terminaison](#points-de-terminaison): Un point de terminaison pour chaque chose que montre la page.
- [Lire la vue d'ensemble](#lire-la-vue-densemble): Toute la page en une requête, avec curl, Node.js et Python.
- [Lire le résumé](#lire-le-résumé): Le statut de chaque ressource, et ce qui est en maintenance.
- [Disponibilité sur une période](#disponibilité-sur-une-période): La disponibilité par ressource et par groupe, sur 90 jours au plus.
- [Erreurs](#erreurs): Ce que signifie chaque code de statut.
:::

## Comment une requête reçoit sa réponse

Chaque requête désigne la page de statut par son ID ou par l'un de ses domaines personnalisés. OneUptime trouve la page, applique les mêmes règles d'accès que celles que rencontre un visiteur, et répond en JSON.

```mermaid title="Comment une requête à l'API d'une page de statut reçoit sa réponse"
flowchart TB
    R["Requête avec l'ID<br/>ou le domaine d'une<br/>page de statut"] --> F{"ID bien formé<br/>ou domaine<br/>vérifié ?"}
    F -->|"Oui"| A{"Page<br/>archivée ?"}
    F -->|"Non"| E404["404: Status Page<br/>not found"]
    A -->|"Non"| IP{"La liste d'IP<br/>autorisées laisse<br/>passer l'appelant ?"}
    A -->|"Oui"| E404
    IP -->|"Oui"| P{"La page est<br/>publique ?"}
    IP -->|"Non"| E403["403 : adresse IP<br/>bloquée"]
    P -->|"Non"| S{"Connecté, mot de passe<br/>ou clé API ?"}
    P -->|"Oui"| OK["200 avec du JSON"]
    S -->|"Oui"| OK
    S -->|"Non"| E401["401 : non<br/>authentifié"]
```

Une page privée répond à un navigateur qui s'y est connecté ou qui l'a déverrouillée avec son mot de passe, ou à une requête côté serveur portant une clé API de projet dans l'en-tête `ApiKey`. Voir [Restreindre qui peut voir la page](/docs/status-pages/index#restreindre-qui-peut-voir-la-page).

Un ID bien formé qui n'appartient à aucune page de statut suit le même chemin qu'une page privée, et reçoit la réponse `401`. Si une page publique répond `401`, vérifiez l'ID.

### Lire une page de statut privée avec une clé API

Les intégrations côté serveur et les proxys backend peuvent lire une page de statut privée en envoyant une clé API de projet dans l'en-tête `ApiKey`. La clé doit appartenir au projet de la page de statut et avoir l'autorisation de lire les pages de statut (comme **Lecteur des pages de statut**, **Lecteur**, **Membre du projet**, **Administrateur du projet**, **Propriétaire du projet** ou **Read Project Status Page**), et les règles d'autorisation ou de blocage limitées à des étiquettes que porte la clé s'appliquent aussi. Voir [Référence de l'API OneUptime](/docs/api-reference/api-reference).

```bash
curl -H "ApiKey: $ONEUPTIME_API_KEY" \
  https://oneuptime.com/status-page-api/summary/YOUR_STATUS_PAGE_ID
```

Gardez votre clé API sur le serveur, et n'intégrez jamais une clé API de projet dans du code côté client exécuté par le navigateur. Les réponses d'une page de statut privée portent toujours `Cache-Control: no-store`.

## Avant de commencer

- **L'ID de la page de statut.** Ouvrez la page dans le tableau de bord (**Pages de statut → Toutes les pages de statut**, puis la page). La carte **Détails de la page de statut** de sa **Vue d'ensemble** affiche l'**ID de la page de statut**.
- **L'URL de base.** Chaque point de terminaison ci-dessous se trouve sous `/status-page-api` :

| Où tourne la page | URL de base |
| ------------------- | -------- |
| OneUptime Cloud | `https://oneuptime.com/status-page-api` |
| OneUptime auto-hébergé | `https://<your-oneuptime-host>/status-page-api` |
| Un domaine personnalisé de la page | `https://status.example.com/status-page-api` |

Partout où un chemin ci-dessous indique `{statusPageIdOrDomain}`, vous pouvez envoyer l'ID de la page ou l'un de ses domaines personnalisés vérifiés, comme `status.example.com`. Le point de terminaison de disponibilité n'accepte que l'ID, et répond `401` à un domaine.

## Points de terminaison

| Point de terminaison | Méthodes | Renvoie |
| -------- | ------- | ------- |
| `/overview/{statusPageIdOrDomain}` | `GET`, `POST` | Tout ce que montre la vue d'ensemble : le statut global, les ressources et les groupes, les incidents et épisodes actifs, la maintenance planifiée, les annonces en cours et les données des barres de disponibilité. |
| `/summary/{statusPageIdOrDomain}` | `GET`, `POST` | La page en bref : son statut global, le statut de chaque ressource et si une maintenance en cours la touche, les incidents actifs, et la maintenance en cours et à venir. |
| `/uptime/{statusPageId}` | `POST` | Les pourcentages de disponibilité par ressource et par groupe, sur une période. |
| `/incidents/{statusPageIdOrDomain}` | `GET`, `POST` | Les incidents que la page liste, avec leurs notes publiques et leurs changements d'état. |
| `/incidents/{statusPageIdOrDomain}/{incidentId}` | `GET`, `POST` | Un incident. |
| `/episodes/{statusPageIdOrDomain}` | `GET`, `POST` | Les épisodes d'incidents que la page liste. |
| `/episodes/{statusPageIdOrDomain}/{episodeId}` | `GET`, `POST` | Un épisode. |
| `/scheduled-maintenance-events/{statusPageIdOrDomain}` | `GET`, `POST` | Les événements de maintenance que la page liste, avec leurs notes publiques et leurs changements d'état. |
| `/scheduled-maintenance-events/{statusPageIdOrDomain}/{scheduledMaintenanceId}` | `GET`, `POST` | Un événement de maintenance. |
| `/announcements/{statusPageIdOrDomain}` | `GET`, `POST` | Les annonces que la page liste. |
| `/announcements/{statusPageIdOrDomain}/{announcementId}` | `GET`, `POST` | Une annonce. |

Les points de terminaison suivent les réglages propres à la page, dans la carte **Ce que montre votre page de statut** (voir [Choisir ce qui s'affiche sur la page](/docs/status-pages/index#choisir-ce-qui-saffiche-sur-la-page)) :

- Une liste désactivée refuse son point de terminaison, par exemple avec `Incidents are not enabled on this status page.`
- Chaque liste remonte aussi loin que son réglage **Afficher … jours d'historique** (14 par défaut). La liste des incidents comprend aussi chaque incident qui n'est pas encore résolu, celle des épisodes chaque épisode qui n'est pas encore résolu, et celle de la maintenance planifiée chaque événement à venir ou en cours.
- Par son ID, un incident, un épisode, un événement ou une annonce est renvoyé quel que soit son âge : un lien vers un élément plus ancien continue donc de fonctionner. Un élément que la page ne montre pas du tout, comme un incident sur un moniteur absent de la page, revient sous forme de liste vide, tout comme un épisode privé ou masqué des pages de statut. Un épisode dont aucun incident n'est sur la page reçoit `404`.

**Quels incidents une page renvoie.** Le point de terminaison des incidents renvoie les incidents sur les moniteurs de la page, moins ceux limités à d'autres pages de statut, et moins chaque incident non limité à cette page si la page ne montre que les incidents qui lui sont réservés (voir [Une page de statut par public](/docs/status-pages/one-status-page-per-audience)). Les pages auxquelles un incident est limité ne figurent jamais dans la réponse.

**Comment une page présente ses incidents.** La vue d'ensemble et les listes des incidents et des épisodes indiquent le mode de la page dans `incidentListMode` : `GroupedByEpisode`, `Separate`, `IncidentsOnly`, `EpisodesOnly`, ou `None` dans la vue d'ensemble d'une page qui ne montre ni incidents ni épisodes. Tant que la page montre à la fois les incidents et les épisodes et que **Afficher les incidents associés sur les épisodes** est activé, chaque épisode dans `episodes` et `activeEpisodes` contient `incidents` : ceux de ses incidents que la page montre, du plus récent au plus ancien, chacun avec son `_id`, son `title`, son `declaredAt`, son `incidentSeverity`, son `currentIncidentState` et ses `monitors`. Un incident lu par son ID contient alors `partOfEpisodes` : chaque épisode dont il fait partie, avec son `_id` et son `title`. En mode regroupé par épisode, quand **Afficher les incidents regroupés par épisode** est activé, la page dessine un épisode comme une seule carte et ne donne pas de carte d'incident à ses incidents, et un épisode dont la page ne montre aucun incident est retiré des listes ; `incidents` et `activeIncidents` contiennent toujours chaque incident que la page montre, si bien qu'en ignorant les épisodes, on n'en manque aucun. Partout où un incident ou un épisode nomme ses `monitors`, ce sont uniquement ceux de la page. Lorsque **Afficher les incidents associés sur les épisodes** est désactivé, `incidents` est omis (aucun titre d'incident individuel n'est envoyé sur l'épisode) ; tant que **Afficher les incidents regroupés par épisode** est activé, chaque épisode porte `incidentIds` à la place afin que les lecteurs puissent toujours regrouper ces incidents dans la carte de l'épisode.

## Lire la vue d'ensemble

La vue d'ensemble, c'est une requête pour toute la page. Ce sont les mêmes données que celles que dessine la page de statut, et elles ont au plus 15 secondes.

Les jours des barres de disponibilité sont des jours UTC, sauf si vous indiquez un fuseau horaire : ajoutez `?timezone=Asia/Shanghai` à un `GET`, ou envoyez `{"timezone": "Asia/Shanghai"}` comme corps d'un `POST`, et `uptimeDailyAggregate` et `monitorGroupUptimeDailyAggregate` sont découpés selon les jours de ce fuseau, comme la page de statut le demande pour chaque visiteur. Un fuseau que le serveur ne connaît pas vaut UTC, et les deux indiquent dans leur `timezone` le fuseau dans lequel ils ont été découpés. Sur une page avec des [heures de service](/docs/status-pages/resources-and-groups#pourcentages-de-disponibilité-et-graphiques-dhistorique), ce sont toujours les jours du fuseau horaire des heures de service.

`monitorStatusTimelines` contient les changements de statut des moniteurs de la page sur la période des barres de disponibilité, les plus récents d'abord, 10 000 au plus : sur une page dont les moniteurs oscillent, l'essentiel de la réponse. La page de statut n'en dessine rien et demande la vue d'ensemble sans eux, et vous le pouvez aussi : ajoutez `?monitorStatusTimelines=false` à un `GET`, ou envoyez `{"monitorStatusTimelines": false}` comme corps d'un `POST`. Les barres et les pourcentages de disponibilité sont lus dans `uptimeDailyAggregate`, `monitorGroupUptimeDailyAggregate` et `monitorGroupMergedDowntime`, que le serveur mesure à partir de chaque changement de statut.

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

Le statut global est le pire statut actuel des moniteurs et groupes de moniteurs de la page, celui qui a la priorité la plus élevée. Les ressources que la page affiche comme **Non surveillé**, listées dans `notMonitoredResourceIds`, en sont exclues. Un statut de moniteur ressemble à ceci :

```json
{
  "_id": "cc80b385-4190-42a3-ae8b-9b391e90d79f",
  "name": "Operational",
  "color": { "_type": "Color", "value": "#2ab57d" },
  "isOperationalState": true,
  "priority": 1
}
```

### Ce que renvoie la vue d'ensemble

| Clé | Ce qu'elle contient |
| --- | ------------- |
| `overallStatus` | Le statut global de la page, un statut de moniteur comme ci-dessus. Une page qui ne contient rien reçoit le statut du projet de la priorité la plus basse, et une page qui affiche toutes ses ressources comme **Non surveillé** reçoit `null`. |
| `statusPage` | Les réglages publics de la page : son titre, sa description, sa personnalisation et ce qu'elle montre. Sur une page avec des [heures de service](/docs/status-pages/resources-and-groups#pourcentages-de-disponibilité-et-graphiques-dhistorique), aussi `serviceHours` et `serviceHoursTimezone`, et `serviceHoursExceptHolidays` quand les jours fériés sont exclus. |
| `statusPageResources` | Chaque ressource : son nom d'affichage, sa description, son groupe, son moniteur ou groupe de moniteurs, et ses options d'affichage. |
| `resourceGroups` | Les groupes, avec `parentStatusPageGroupId` pour les groupes imbriqués. |
| `monitorStatuses` | Chaque statut de moniteur du projet, de la priorité la plus basse à la plus élevée. |
| `monitorGroupCurrentStatuses`, `monitorsInGroup` | Le statut actuel de chaque groupe de moniteurs de la page, et les moniteurs qu'il contient. |
| `notMonitoredResourceIds` | Les ID des ressources que la page affiche comme **Non surveillé** : un moniteur dont la surveillance est désactivée, ou un groupe de moniteurs dont tous les moniteurs l'ont désactivée. La liste inclut aussi les ressources de `notMonitoredYetResourceIds`. Elles ne décident d'aucun statut, et un tel groupe n'a pas d'entrée dans `monitorGroupCurrentStatuses`. |
| `notMonitoredYetResourceIds` | Les ID des ressources que la page affiche comme **Pas encore surveillé** : un moniteur que rien n'a encore vérifié, toujours dans le statut opérationnel dans lequel tout moniteur démarre, ou un groupe de moniteurs dont aucun moniteur n'a encore été vérifié. |
| `uptimeDailyAggregate`, `monitorGroupUptimeDailyAggregate`, `monitorGroupMergedDowntime`, `statusPageHistoryChartBarColorRules` | Ce à partir de quoi les barres de disponibilité sont dessinées, et les règles de couleur des barres de la page. Sur une page avec des heures de service, chaque jour dit dans `serviceSeconds` combien de ses secondes elles couvrent : `0` un jour fermé. |
| `monitorStatusTimelines` | Les changements de statut des moniteurs de la page sur la période des barres de disponibilité, les plus récents d'abord, 10 000 au plus. Absents quand vous demandez la vue d'ensemble sans eux. |
| `activeIncidents`, `incidentPublicNotes`, `incidentStateTimelines`, `incidentStates` | Les incidents non résolus que la page montre, leurs notes publiques et leurs changements d'état, et les états d'incident du projet. |
| `timelineIncidents` | Les incidents de la fenêtre des barres de disponibilité, résolus compris, pour les infobulles des barres. |
| `timelineEpisodes` | Sur une page qui affiche les épisodes mais pas les incidents — ou une page qui regroupe les incidents par épisode avec **Afficher les incidents associés sur les épisodes** désactivé — ce que les infobulles et dialogues quotidiens des barres listent à la place de ces incidents regroupés : chaque épisode derrière un incident dans la fenêtre des barres, avec uniquement `declaredAt` et les `monitors` de la page de chacun de ses incidents que la page afficherait séparément. Vide sur toute autre page. |
| `activeEpisodes`, `episodePublicNotes`, `episodeStateTimelines` | La même chose pour les épisodes d'incidents. Chaque épisode porte `monitors`, les moniteurs de la page concernés par ses incidents affichés, et, tant que la page affiche aussi les incidents, `incidents` (ou `incidentIds` en mode regroupé avec **Afficher les incidents associés sur les épisodes** désactivé). |
| `incidentListMode` | Comment la page présente ses incidents et ses épisodes : `GroupedByEpisode`, `Separate`, `IncidentsOnly`, `EpisodesOnly` ou `None`. |
| `scheduledMaintenanceEvents`, `scheduledMaintenanceEventsPublicNotes`, `scheduledMaintenanceStateTimelines`, `scheduledMaintenanceStates` | Les événements de maintenance à venir ou en cours, leurs notes publiques et leurs changements d'état. |
| `timelineScheduledMaintenanceEvents` | Les événements de maintenance de la fenêtre des barres de disponibilité qui ont commencé, en cours ou passés, pour les infobulles des barres et la boîte de dialogue de chaque jour : ceux que la page montre et qui concernent l'un de ses moniteurs, chacun avec les seuls moniteurs de la page. |
| `activeAnnouncements` | Les annonces affichées en ce moment : commencées, et pas encore terminées. |

## Lire le résumé

Le résumé, c'est la vue d'ensemble réduite à ce qu'un outil de surveillance demande à une page : le statut de chaque ressource, et si un événement de maintenance en cours la touche. Il reste petit quel que soit l'historique que montre la page, et c'est ce que lit le [moniteur de page de statut externe](/docs/monitor/external-status-page-monitor#pages-de-statut-oneuptime) d'un autre OneUptime. Il vient du même cache que la vue d'ensemble, après les mêmes règles d'accès.

```bash
curl https://oneuptime.com/status-page-api/summary/YOUR_STATUS_PAGE_ID
```

La réponse :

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

| Clé | Dans le résumé |
| --- | -------------- |
| `overallStatus` | Le statut global de la page, tel que l'affiche sa bannière : `name`, `color` et `isOperational`. `null` quand la page affiche toutes ses ressources comme **Non surveillé**. |
| `resources` | Chaque ressource que montre la page, dans son ordre : son `name` sur la page, son `groupName` avec les groupes au-dessus, son `currentStatus`, `isMonitored`, et `isUnderMaintenance`. |
| `activeIncidents` | Les incidents non résolus que montre la page, chacun avec les `affectedResourceIds` des ressources qu'il touche. Sur une page qui montre les épisodes mais pas les incidents, ses épisodes actifs, que sa vue d'ensemble liste comme ses incidents actifs. |
| `ongoingScheduledMaintenance`, `upcomingScheduledMaintenance` | Les événements de maintenance en cours et encore à venir, chacun avec ses `affectedResourceIds`. |

Le `currentStatus` d'une ressource vaut `null` quand la page ne l'affiche pas, et quand `isMonitored` vaut `false` : rien ne vérifie la ressource, parce que la surveillance de son moniteur est désactivée ou que tous les moniteurs de son groupe de moniteurs l'ont désactivée, et la page l'affiche donc comme **Non surveillé**, ou rien ne l'a encore vérifiée, et la page l'affiche alors comme **Pas encore surveillé**. `isUnderMaintenance` vaut `true` tant qu'un événement en cours nomme l'un des moniteurs de la ressource, ou un moniteur de son groupe de moniteurs, quel que soit le statut de ces moniteurs.

## Disponibilité sur une période

`POST /uptime/{statusPageId}` renvoie la disponibilité de chaque ressource et de chaque groupe de la page entre deux dates. Les deux dates sont facultatives :

| Champ | Par défaut | Remarques |
| ----- | ------- | ----- |
| `startDate` | Il y a 14 jours | Une date et une heure ISO 8601. |
| `endDate` | Maintenant | Ne doit pas précéder `startDate`. La période peut couvrir au plus 90 jours. |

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

La réponse :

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

| Clé | Ce qu'elle contient |
| --- | ------------- |
| `statusPageResourceUptimes` | Les ressources hors de tout groupe, celles que les visiteurs voient en haut de la page. |
| `groupUptimes` | Une entrée par groupe. `uptimePercent` et `currentStatus` d'un groupe couvrent chaque ressource en dessous de lui, groupes imbriqués compris ; son `statusPageResourceUptimes` ne liste que les ressources qui sont directement dedans. Reconstruisez l'arborescence avec `parentStatusPageGroupId`. |
| `uptimePercent` | Arrondi à la précision propre de la ressource ou du groupe. `null` quand la ressource ou le groupe n'affiche pas de pourcentage de disponibilité. |
| `currentStatus` | `null` quand la ressource ou le groupe n'affiche pas son statut actuel. |
| `isMonitored` | `false` quand la page affiche la ressource comme **Non surveillé**, et pour un groupe quand c'est le cas de toutes les ressources en dessous. Son `currentStatus` vaut alors `null`. |

Le temps compte comme indisponibilité quand son statut de moniteur fait partie des statuts **Compte comme indisponibilité** de la page. Sur une page avec des heures de service, seul le temps qu'elles couvrent compte, et la réponse les indique avec les mêmes clés que le `statusPage` de la vue d'ensemble.

## Incidents, épisodes, maintenance et annonces

Chacun de ces points de terminaison, ceux de liste comme ceux d'un seul élément, répond à `GET` comme à `POST`.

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

| Point de terminaison | Clés de la réponse |
| -------- | -------------------- |
| Incidents | `incidents`, `incidentPublicNotes`, `incidentStateTimelines`, `incidentStates`, `statusPageResources`, `monitorsInGroup`, `incidentListMode` |
| Épisodes | `episodes`, `episodePublicNotes`, `episodeStateTimelines`, `incidentStates`, `statusPageResources`, `monitorsInGroup`, `incidentListMode` |
| Événements de maintenance | `scheduledMaintenanceEvents`, `scheduledMaintenanceEventsPublicNotes`, `scheduledMaintenanceStateTimelines`, `scheduledMaintenanceStates`, `statusPageResources`, `monitorsInGroup` |
| Annonces | `announcements`, `statusPageResources`, `monitorsInGroup` |

Une requête pour un seul élément répond avec les mêmes clés, qui contiennent cet unique enregistrement.

## Erreurs

Une erreur répond avec un code de statut et un corps JSON qui en donne la raison :

```json
{ "error": "You can only get uptime for 90 days. Please select a date range within 90 days." }
```

| Statut | Quand |
| ------ | ---- |
| `400` | La requête demande quelque chose que la page ne montre pas, comme une liste désactivée, la période de disponibilité dépasse 90 jours ou se termine avant de commencer, ou l'en-tête `ApiKey` est invalide, expiré ou désactivé. |
| `401` | La page est privée, et la requête n'a ni session connectée, ni mot de passe, ni en-tête `ApiKey` pour elle. Un ID bien formé qui n'appartient à aucune page de statut reçoit aussi `401`. |
| `402` | L'en-tête `ApiKey` appartient à un projet dont l'offre n'inclut pas les clés API. |
| `403` | La liste d'IP autorisées de la page ne contient pas l'adresse de l'appelant. |
| `404` | L'ID est mal formé, aucun domaine personnalisé vérifié ne correspond, la page est archivée ou l'en-tête `ApiKey` appartient à un autre projet. Un épisode dont aucun incident n'est sur la page reçoit aussi `404`. |
| `422` | L'en-tête `ApiKey` appartient au projet de la page, mais n'a pas l'autorisation de lire cette page de statut (ou en est exclu par des autorisations limitées à des étiquettes ou par une règle de blocage). |

## Autres façons de lire une page de statut

- **RSS.** Chaque page de statut sert `/rss`, un flux de ses incidents et épisodes, annonces et événements de maintenance, chacun daté comme la page le date, ses incidents présentés comme la page les présente. Voir [Le badge intégrable et le flux RSS](/docs/status-pages/index#le-badge-intégrable-et-le-flux-rss).
- **llms.txt.** À côté de `/rss`, chaque page de statut sert `/llms.txt`, qui oriente les agents d'IA vers le flux RSS et le JSON de la vue d'ensemble.
- **MCP.** Les agents d'IA peuvent lire la page via le serveur MCP de OneUptime à l'adresse `https://oneuptime.com/mcp`, sans clé d'API, en passant l'ID ou le domaine de la page dans `statusPageIdOrDomain`. Il est activé par défaut ; désactivez-le avec **Activer le serveur MCP** sous **Avancé → Partage et rapports** (dans l'onglet **MCP**) dans le menu latéral de la page. Voir [Serveur MCP](/docs/ai/mcp-server).
- **L'API REST.** Pour créer ou modifier des pages de statut, des ressources, des abonnés et des annonces, utilisez l'[API OneUptime](/docs/api-reference/api-reference) avec une clé d'API.

## Étapes suivantes

:::cards
- [Vue d'ensemble des pages de statut](/docs/status-pages/index): Ce que montre une page de statut, et qui peut la voir.
- [Ressources et groupes de la page de statut](/docs/status-pages/resources-and-groups): Les ressources et les groupes que renvoient ces points de terminaison.
- [Une page de statut par public](/docs/status-pages/one-status-page-per-audience): Pourquoi une page liste un incident qu'une autre ne liste pas.
- [Personnalisation et domaines de la page de statut](/docs/status-pages/branding-and-domains): Servir la page, et ces points de terminaison, sur votre propre domaine.
:::
