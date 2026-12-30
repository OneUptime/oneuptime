# API pública

Cada página de status responde a um pequeno conjunto de endpoints JSON somente leitura: a sua visão geral, um resumo, a disponibilidade, os incidentes, os episódios, os eventos de manutenção e os avisos. São os endpoints que a própria página de status carrega, então eles retornam exatamente o que um visitante vê, e uma página pública não precisa de chave de API. Use-os para mostrar o seu status na sua própria aplicação, num chatbot ou numa tela de parede.

:::cards
- [Endpoints](#endpoints): Um endpoint para cada coisa que a página mostra.
- [Ler a visão geral](#ler-a-visão-geral): A página inteira numa requisição, com curl, Node.js e Python.
- [Ler o resumo](#ler-o-resumo): O status de cada recurso, e o que está em manutenção.
- [Disponibilidade num intervalo de datas](#disponibilidade-num-intervalo-de-datas): A disponibilidade por recurso e por grupo, de até 90 dias.
- [Erros](#erros): O que cada código de status significa.
:::

## Como uma requisição é respondida

Cada requisição identifica a página de status pelo ID ou por um dos seus domínios personalizados. O OneUptime encontra a página, aplica as mesmas regras de acesso que um visitante encontra e responde com JSON.

```mermaid title="Como uma requisição à API de uma página de status é respondida"
flowchart TB
    R["Requisição com o ID<br/>ou o domínio de uma<br/>página de status"] --> F{"ID bem formado<br/>ou domínio<br/>verificado?"}
    F -->|"Sim"| A{"Página<br/>arquivada?"}
    F -->|"Não"| E404["404: Status Page<br/>not found"]
    A -->|"Não"| IP{"A lista de IPs<br/>permitidos deixa<br/>o chamador entrar?"}
    A -->|"Sim"| E404
    IP -->|"Sim"| P{"A página<br/>é pública?"}
    IP -->|"Não"| E403["403: endereço IP<br/>bloqueado"]
    P -->|"Não"| S{"Conectado, senha<br/>ou chave de API?"}
    P -->|"Sim"| OK["200 com JSON"]
    S -->|"Sim"| OK
    S -->|"Não"| E401["401: não<br/>autenticado"]
```

Uma página privada responde a um navegador que entrou nela ou que a desbloqueou com a senha, ou a uma requisição no servidor com uma chave de API do projeto no cabeçalho `ApiKey`. Veja [Restringir quem pode ver a página](/docs/status-pages/index#restringir-quem-pode-ver-a-página).

Um ID bem formado que não pertence a nenhuma página de status segue o mesmo caminho de uma página privada e recebe `401`. Se uma página pública responder `401`, confira o ID.

### Ler uma página de status privada com uma chave de API

Integrações no servidor e proxies de backend podem ler uma página de status privada enviando uma chave de API do projeto no cabeçalho `ApiKey`. A chave precisa pertencer ao projeto da página de status e ter permissão para ler páginas de status (como **Visualizador de páginas de status**, **Visualizador**, **Membro do projeto**, **Administrador do projeto**, **Proprietário do projeto** ou **Read Project Status Page**), e também valem as regras de permissão ou de bloqueio por rótulo que a chave tiver. Veja [Referência da API OneUptime](/docs/api-reference/api-reference).

```bash
curl -H "ApiKey: $ONEUPTIME_API_KEY" \
  https://oneuptime.com/status-page-api/summary/YOUR_STATUS_PAGE_ID
```

Mantenha a sua chave de API no servidor e nunca coloque uma chave de API do projeto em código que roda no navegador. As respostas de uma página de status privada sempre trazem `Cache-Control: no-store`.

## Antes de começar

- **O ID da página de status.** Abra a página no painel (**Páginas de status → Todas as páginas de status** e depois a página). O cartão **Detalhes da página de status** na **Visão geral** dela mostra o **ID da página de status**.
- **A URL base.** Todos os endpoints abaixo ficam em `/status-page-api`:

| Onde a página roda | URL base |
| ------------------- | -------- |
| OneUptime Cloud | `https://oneuptime.com/status-page-api` |
| OneUptime auto-hospedado | `https://<your-oneuptime-host>/status-page-api` |
| Um domínio personalizado da página | `https://status.example.com/status-page-api` |

Onde um caminho abaixo indicar `{statusPageIdOrDomain}`, você pode enviar o ID da página ou um dos seus domínios personalizados verificados, como `status.example.com`. O endpoint de disponibilidade aceita apenas o ID, e responde a um domínio com `401`.

## Endpoints

| Endpoint | Métodos | Retorna |
| -------- | ------- | ------- |
| `/overview/{statusPageIdOrDomain}` | `GET`, `POST` | Tudo o que a visão geral mostra: o status geral, os recursos e grupos, os incidentes e episódios ativos, a manutenção programada, os avisos em exibição e os dados por trás das barras de disponibilidade. |
| `/summary/{statusPageIdOrDomain}` | `GET`, `POST` | A página em resumo: o status geral, o status de cada recurso e se uma manutenção em andamento o afeta, os incidentes ativos, e a manutenção em andamento e por vir. |
| `/uptime/{statusPageId}` | `POST` | Percentuais de disponibilidade por recurso e por grupo, para um intervalo de datas. |
| `/incidents/{statusPageIdOrDomain}` | `GET`, `POST` | Os incidentes que a página lista, com as suas notas públicas e mudanças de estado. |
| `/incidents/{statusPageIdOrDomain}/{incidentId}` | `GET`, `POST` | Um incidente. |
| `/episodes/{statusPageIdOrDomain}` | `GET`, `POST` | Os episódios de incidentes que a página lista. |
| `/episodes/{statusPageIdOrDomain}/{episodeId}` | `GET`, `POST` | Um episódio. |
| `/scheduled-maintenance-events/{statusPageIdOrDomain}` | `GET`, `POST` | Os eventos de manutenção que a página lista, com as suas notas públicas e mudanças de estado. |
| `/scheduled-maintenance-events/{statusPageIdOrDomain}/{scheduledMaintenanceId}` | `GET`, `POST` | Um evento de manutenção. |
| `/announcements/{statusPageIdOrDomain}` | `GET`, `POST` | Os avisos que a página lista. |
| `/announcements/{statusPageIdOrDomain}/{announcementId}` | `GET`, `POST` | Um aviso. |

Os endpoints seguem as próprias configurações da página, no cartão **O que sua página de status mostra** (veja [Escolher o que aparece na página](/docs/status-pages/index#escolher-o-que-aparece-na-página)):

- Uma lista desligada recusa o seu endpoint, por exemplo com `Incidents are not enabled on this status page.`
- Cada lista volta até onde indica a configuração **Mostrar … dias de histórico** (14 por padrão). A lista de incidentes inclui também todo incidente ainda não resolvido, a de episódios todo episódio ainda não resolvido, e a de manutenção programada todo evento que ainda vai acontecer ou está em andamento.
- Pelo ID, um incidente, episódio, evento ou aviso é retornado qualquer que seja a sua idade, então um link para um mais antigo continua funcionando. Um que a página não mostra de jeito nenhum, como um incidente num monitor que não está na página, volta como uma lista vazia, assim como um episódio privado ou oculto das páginas de status. Um episódio do qual nenhum incidente está na página recebe `404`.

**Quais incidentes uma página retorna.** O endpoint de incidentes retorna os incidentes nos monitores da página, menos os limitados a outras páginas de status, e menos todo incidente não limitado a esta página se a página só mostrar os incidentes limitados a ela (veja [Uma página de status por público](/docs/status-pages/one-status-page-per-audience)). A quais páginas um incidente está limitado nunca faz parte da resposta.

**Como uma página organiza os seus incidentes.** A visão geral e as listas de incidentes e de episódios informam o modo da página em `incidentListMode`: `GroupedByEpisode`, `Separate`, `IncidentsOnly`, `EpisodesOnly`, ou `None` na visão geral de uma página que não mostra nem incidentes nem episódios. Enquanto a página mostra tanto incidentes quanto episódios e **Mostrar incidentes relacionados nos episódios** está ativado, cada episódio em `episodes` e `activeEpisodes` traz `incidents`: os incidentes dele que a página mostra, os mais recentes primeiro, cada um com o seu `_id`, `title`, `declaredAt`, `incidentSeverity`, `currentIncidentState` e `monitors`. Um incidente lido pelo ID traz então `partOfEpisodes`: cada episódio do qual ele faz parte, com o seu `_id` e `title`. No modo agrupado por episódio, com **Mostrar incidentes agrupados por episódio** ligado, a página desenha um episódio como um único cartão e deixa os incidentes dele fora dos cartões de incidentes, e um episódio sem nenhum incidente que a página mostra fica fora das listas; `incidents` e `activeIncidents` continuam trazendo todos os incidentes que a página mostra, então um leitor que ignora os episódios não perde nenhum. Sempre que um incidente ou um episódio cita os seus `monitors`, eles são apenas os da própria página. Quando **Mostrar incidentes relacionados nos episódios** está desativado, `incidents` é omitido (nenhum título de incidente individual é enviado no episódio); enquanto **Mostrar incidentes agrupados por episódio** estiver ativado, cada episódio traz `incidentIds` em seu lugar para que os leitores ainda possam agrupar esses incidentes no cartão do episódio.

## Ler a visão geral

A visão geral é uma requisição para a página inteira. São os mesmos dados que a página de status desenha, e eles têm no máximo 15 segundos.

Os dias das barras de disponibilidade são dias UTC, a menos que você indique um fuso horário: acrescente `?timezone=Asia/Shanghai` a um `GET`, ou envie `{"timezone": "Asia/Shanghai"}` como corpo de um `POST`, e `uptimeDailyAggregate` e `monitorGroupUptimeDailyAggregate` são divididos nos dias desse fuso, como a página de status pede para cada visitante. Um fuso que o servidor não conhece vale UTC, e os dois dizem no seu `timezone` em qual fuso foram divididos. Em uma página com [horário de serviço](/docs/status-pages/resources-and-groups#porcentagens-de-tempo-de-atividade-e-gráficos-de-histórico) são sempre os dias do fuso horário desse horário.

`monitorStatusTimelines` contém as mudanças de status dos monitores da página no período das barras de disponibilidade, as mais recentes primeiro, no máximo 10.000: numa página cujos monitores oscilam, a maior parte da resposta. A página de status não desenha nada a partir delas e pede a visão geral sem elas, e você também pode: acrescente `?monitorStatusTimelines=false` a um `GET`, ou envie `{"monitorStatusTimelines": false}` como corpo de um `POST`. As barras e as porcentagens de disponibilidade são lidas de `uptimeDailyAggregate`, `monitorGroupUptimeDailyAggregate` e `monitorGroupMergedDowntime`, que o servidor mede a partir de cada mudança de status.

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

O status geral é o pior status atual dos monitores e grupos de monitores da página, o de maior prioridade. Os recursos que a página mostra como **Não monitorado**, listados em `notMonitoredResourceIds`, ficam de fora. Um status de monitor tem esta aparência:

```json
{
  "_id": "cc80b385-4190-42a3-ae8b-9b391e90d79f",
  "name": "Operational",
  "color": { "_type": "Color", "value": "#2ab57d" },
  "isOperationalState": true,
  "priority": 1
}
```

### O que a visão geral retorna

| Chave | O que contém |
| --- | ------------- |
| `overallStatus` | O status geral da página, um status de monitor como o de cima. Uma página sem nada recebe o status do projeto com a menor prioridade, e uma página que mostra todos os seus recursos como **Não monitorado** recebe `null`. |
| `statusPage` | As configurações públicas da página: título, descrição, marca e o que ela mostra. Em uma página com [horário de serviço](/docs/status-pages/resources-and-groups#porcentagens-de-tempo-de-atividade-e-gráficos-de-histórico), também `serviceHours` e `serviceHoursTimezone`, e `serviceHoursExceptHolidays` quando os feriados ficam de fora. |
| `statusPageResources` | Cada recurso: o nome de exibição, a descrição, o grupo, o monitor ou grupo de monitores e as opções de exibição. |
| `resourceGroups` | Os grupos, com `parentStatusPageGroupId` para os grupos aninhados. |
| `monitorStatuses` | Todo status de monitor do projeto, da menor prioridade para a maior. |
| `monitorGroupCurrentStatuses`, `monitorsInGroup` | O status atual de cada grupo de monitores da página e os monitores dentro dele. |
| `notMonitoredResourceIds` | Os IDs dos recursos que a página mostra como **Não monitorado**: um monitor com o monitoramento desligado, ou um grupo de monitores cujos monitores estão todos com ele desligado. A lista inclui também os recursos de `notMonitoredYetResourceIds`. Eles não decidem nenhum status, e um grupo assim não tem entrada em `monitorGroupCurrentStatuses`. |
| `notMonitoredYetResourceIds` | Os IDs dos recursos que a página mostra como **Ainda não monitorado**: um monitor que nada verificou ainda, ainda no status operacional em que todo monitor começa, ou um grupo de monitores em que nenhum monitor foi verificado ainda. |
| `uptimeDailyAggregate`, `monitorGroupUptimeDailyAggregate`, `monitorGroupMergedDowntime`, `statusPageHistoryChartBarColorRules` | A partir de que as barras de disponibilidade são desenhadas, e as regras de cor das barras da página. Em uma página com horário de serviço, cada dia diz em `serviceSeconds` quantos dos seus segundos ele abrange: `0` em um dia fechado. |
| `monitorStatusTimelines` | As mudanças de status dos monitores da página no período das barras de disponibilidade, as mais recentes primeiro, no máximo 10.000. Omitidas quando você pede a visão geral sem elas. |
| `activeIncidents`, `incidentPublicNotes`, `incidentStateTimelines`, `incidentStates` | Os incidentes não resolvidos que a página mostra, as suas notas públicas e mudanças de estado, e os estados de incidente do projeto. |
| `timelineIncidents` | Os incidentes dentro da janela das barras de disponibilidade, inclusive os resolvidos, para as dicas das barras. |
| `timelineEpisodes` | Em uma página que mostra episódios mas não incidentes — ou uma página que agrupa incidentes por episódio com **Mostrar incidentes relacionados nos episódios** desativado — o que as dicas e os diálogos diários das barras listam no lugar desses incidentes agrupados: cada episódio por trás de um incidente na janela das barras, com apenas `declaredAt` e os `monitors` da página de cada incidente que a página mostraria isoladamente. Vazio em todas as outras páginas. |
| `activeEpisodes`, `episodePublicNotes`, `episodeStateTimelines` | O mesmo para episódios de incidentes. Cada episódio traz `monitors`, os monitores da página afetados pelos incidentes exibidos, e, enquanto a página também exibe incidentes, `incidents` (ou `incidentIds` quando agrupado com **Mostrar incidentes relacionados nos episódios** desativado). |
| `incidentListMode` | Como a página organiza os seus incidentes e episódios: `GroupedByEpisode`, `Separate`, `IncidentsOnly`, `EpisodesOnly` ou `None`. |
| `scheduledMaintenanceEvents`, `scheduledMaintenanceEventsPublicNotes`, `scheduledMaintenanceStateTimelines`, `scheduledMaintenanceStates` | Os eventos de manutenção que ainda vão acontecer ou estão em andamento, as suas notas públicas e mudanças de estado. |
| `timelineScheduledMaintenanceEvents` | Os eventos de manutenção dentro da janela das barras de disponibilidade que já começaram, em andamento ou encerrados, para as dicas das barras e a caixa de diálogo de cada dia: os que a página mostra e que incluem um dos seus monitores, cada um só com os monitores da página. |
| `activeAnnouncements` | Os avisos em exibição agora: já começados e ainda não encerrados. |

## Ler o resumo

O resumo é a visão geral reduzida ao que uma ferramenta de monitoramento pergunta a uma página: o status de cada recurso, e se um evento de manutenção em andamento o afeta. Ele continua pequeno por mais histórico que a página mostre, e é o que o [monitor de página de status externa](/docs/monitor/external-status-page-monitor#páginas-de-status-do-oneuptime) de outro OneUptime lê. Ele vem do mesmo cache que a visão geral, depois das mesmas regras de acesso.

```bash
curl https://oneuptime.com/status-page-api/summary/YOUR_STATUS_PAGE_ID
```

A resposta:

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

| Chave | No resumo |
| --- | -------------- |
| `overallStatus` | O status geral da página, como o banner dela mostra: `name`, `color` e `isOperational`. `null` quando a página mostra todos os seus recursos como **Não monitorado**. |
| `resources` | Cada recurso que a página mostra, na ordem dela: o `name` dele na página, o `groupName` com os grupos acima, o `currentStatus`, `isMonitored`, e `isUnderMaintenance`. |
| `activeIncidents` | Os incidentes não resolvidos que a página mostra, cada um com os `affectedResourceIds` dos recursos que ele afeta. Em uma página que mostra episódios, mas não incidentes, são os episódios ativos dela, que a visão geral lista como seus incidentes ativos. |
| `ongoingScheduledMaintenance`, `upcomingScheduledMaintenance` | Os eventos de manutenção em andamento e ainda por vir, cada um com os seus `affectedResourceIds`. |

O `currentStatus` de um recurso é `null` quando a página não o mostra, e quando `isMonitored` é `false`: nada verifica o recurso, porque o monitoramento do monitor dele está desligado ou todos os monitores do grupo de monitores dele estão com ele desligado, então a página o mostra como **Não monitorado**, ou nada o verificou ainda, então a página o mostra como **Ainda não monitorado**. `isUnderMaintenance` é `true` enquanto um evento em andamento nomeia um dos monitores do recurso, ou um monitor do grupo de monitores dele, seja qual for o status desses monitores.

## Disponibilidade num intervalo de datas

`POST /uptime/{statusPageId}` retorna a disponibilidade de cada recurso e grupo da página entre duas datas. As duas datas são opcionais:

| Campo | Padrão | Observações |
| ----- | ------- | ----- |
| `startDate` | 14 dias atrás | Uma data e hora ISO 8601. |
| `endDate` | Agora | Não pode ser anterior a `startDate`. O intervalo pode cobrir no máximo 90 dias. |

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

A resposta:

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

| Chave | O que contém |
| --- | ------------- |
| `statusPageResourceUptimes` | Os recursos que não estão em nenhum grupo, os que os visitantes veem no topo da página. |
| `groupUptimes` | Uma entrada por grupo. `uptimePercent` e `currentStatus` de um grupo cobrem todo recurso abaixo dele, inclusive os grupos aninhados; o seu `statusPageResourceUptimes` lista só os recursos diretamente nele. Reconstrua a árvore com `parentStatusPageGroupId`. |
| `uptimePercent` | Arredondado para a precisão do próprio recurso ou grupo. `null` quando o recurso ou grupo não mostra um percentual de disponibilidade. |
| `currentStatus` | `null` quando o recurso ou grupo não mostra o seu status atual. |
| `isMonitored` | `false` quando a página mostra o recurso como **Não monitorado**, e para um grupo quando isso vale para todos os recursos abaixo dele. O `currentStatus` dele é então `null`. |

O tempo conta como indisponibilidade quando o seu status de monitor é um dos status **Conta como indisponibilidade** da página. Em uma página com horário de serviço só conta o tempo dentro dele, e a resposta o informa com as mesmas chaves do `statusPage` da visão geral.

## Incidentes, episódios, manutenção e avisos

Cada um destes endpoints, tanto os de lista como os de um único item, responde a `GET` além de `POST`.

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

| Endpoint | Chaves na resposta |
| -------- | -------------------- |
| Incidentes | `incidents`, `incidentPublicNotes`, `incidentStateTimelines`, `incidentStates`, `statusPageResources`, `monitorsInGroup`, `incidentListMode` |
| Episódios | `episodes`, `episodePublicNotes`, `episodeStateTimelines`, `incidentStates`, `statusPageResources`, `monitorsInGroup`, `incidentListMode` |
| Eventos de manutenção | `scheduledMaintenanceEvents`, `scheduledMaintenanceEventsPublicNotes`, `scheduledMaintenanceStateTimelines`, `scheduledMaintenanceStates`, `statusPageResources`, `monitorsInGroup` |
| Avisos | `announcements`, `statusPageResources`, `monitorsInGroup` |

Uma requisição de um único item responde com as mesmas chaves, contendo esse único registro.

## Erros

Um erro responde com um código de status e um corpo JSON que diz o motivo:

```json
{ "error": "You can only get uptime for 90 days. Please select a date range within 90 days." }
```

| Status | Quando |
| ------ | ---- |
| `400` | A requisição pede algo que a página não mostra, como uma lista desligada, o intervalo de disponibilidade passa de 90 dias ou termina antes de começar, ou o cabeçalho `ApiKey` é inválido, expirou ou está desativado. |
| `401` | A página é privada, e a requisição não tem sessão conectada, senha nem cabeçalho `ApiKey` para ela. Um ID bem formado que não pertence a nenhuma página de status também recebe `401`. |
| `402` | O cabeçalho `ApiKey` pertence a um projeto cujo plano não inclui chaves de API. |
| `403` | A lista de IPs permitidos da página não inclui o endereço do chamador. |
| `404` | O ID não está bem formado, nenhum domínio personalizado verificado corresponde, a página está arquivada ou o cabeçalho `ApiKey` pertence a outro projeto. Um episódio do qual nenhum incidente está na página também recebe `404`. |
| `422` | O cabeçalho `ApiKey` pertence ao projeto da página, mas não tem permissão para ler esta página de status (ou é excluído por permissões restritas a rótulos ou por uma regra de bloqueio). |

## Outras formas de ler uma página de status

- **RSS.** Toda página de status serve `/rss`, um feed dos seus incidentes e episódios, avisos e eventos de manutenção, cada um datado como a página o data, com os incidentes organizados como a página os organiza. Veja [O selo incorporável e o feed RSS](/docs/status-pages/index#o-selo-incorporável-e-o-feed-rss).
- **llms.txt.** Ao lado de `/rss`, toda página de status serve `/llms.txt`, que aponta agentes de IA para o feed RSS e para o JSON da visão geral.
- **MCP.** Agentes de IA podem ler a página pelo servidor MCP do OneUptime em `https://oneuptime.com/mcp`, sem chave de API, passando o ID ou o domínio da página como `statusPageIdOrDomain`. Ele vem ligado por padrão; desligue-o com **Habilitar servidor MCP** em **Avançado → Compartilhamento e relatórios** (na aba **MCP**), no menu lateral da página. Veja [Servidor MCP](/docs/ai/mcp-server).
- **A API REST.** Para criar ou alterar páginas de status, recursos, assinantes e avisos, use a [API do OneUptime](/docs/api-reference/api-reference) com uma chave de API.

## Próximos passos

:::cards
- [Visão geral das páginas de status](/docs/status-pages/index): O que uma página de status mostra, e quem pode vê-la.
- [Recursos e grupos da página de status](/docs/status-pages/resources-and-groups): Os recursos e grupos que esses endpoints retornam.
- [Uma página de status por público](/docs/status-pages/one-status-page-per-audience): Por que uma página lista um incidente que outra não lista.
- [Marca e domínios da página de status](/docs/status-pages/branding-and-domains): Sirva a página, e esses endpoints, no seu próprio domínio.
:::
