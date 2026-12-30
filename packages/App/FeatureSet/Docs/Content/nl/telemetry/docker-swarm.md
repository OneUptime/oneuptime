# Docker Swarm-agent

De OneUptime Docker Swarm-agent bewaakt een Docker Swarm-cluster: de nodes, services, taken, stacks, overlaynetwerken, secrets, configs en volumes, plus de metrics en logs van elke container. Je draait hem met Docker Compose op een managernode van de swarm, en het cluster verschijnt in OneUptime met al deze onderdelen. [Docker Swarm-monitoren](/docs/monitor/docker-swarm-monitor) waarschuwen op wat er binnenkomt.

:::cards
- [De agent installeren](#de-agent-installeren): Het installatiescript of Docker Compose, op een managernode.
- [Wat de agent verzamelt](#wat-de-agent-verzamelt): De inventaris, de clustertellingen, en containermetrics en -logs.
- [AI-agent](#ai-agent): Laat OneUptime AI de swarm lezen terwijl het onderzoekt.
- [Problemen oplossen](#problemen-oplossen): Een diagnosescript, en de gebruikelijke problemen.
:::

## Hoe het werkt

De agent bestaat uit drie containers, allemaal gedefinieerd in één `docker-compose.yml`:

1. **Collector**: een OpenTelemetry Collector die `docker_stats` leest voor de metrics van elke container, de logbestanden van de containers volgt en het bestand met de inventarissnapshot volgt. Hij stempelt alles met de naam van je cluster (`docker.swarm.cluster.name`), en de metrics van elke taak met de service en node van die taak, en stuurt het via OTLP naar OneUptime.
2. **Inventarispoller**: een kleine sidecar met `curl` en `jq` die elke 5 minuten de API van de swarmmanager doorloopt (`/nodes`, `/services`, `/tasks`, `/networks`, `/secrets`, `/configs`, `/volumes`) en de stacks afleidt uit het servicelabel `com.docker.stack.namespace`. Hij schrijft één JSON-regel per object, die de collector doorstuurt. Elke minuut leest hij ook of elke node gereed is en hoeveel replica's elke service wil en draait, en schrijft dat als metrieken (vanaf versie 0.161.3 van de bestanden van de agent).
3. **AI-agent**: `oneuptime-docker-swarm-ai-agent`, die de `docker`-commando's uitvoert waar OneUptime AI om vraagt terwijl het een incident of waarschuwing op dit cluster onderzoekt. Hij is alleen-lezen, tenzij je fixes toestaat (zie [AI-agent](#ai-agent)).

```mermaid title="Drie containers op een managernode"
flowchart TB
    api["Docker Engine-API<br/>op de manager"]
    files["Containerstatistieken<br/>en logbestanden"]
    poller["Inventarispoller"] -->|"elke 5 minuten"| api
    poller -->|"JSON-regels op<br/>een gedeeld volume"| collector["Collector"]
    files --> collector
    collector -->|"OTLP"| oneuptime["OneUptime"]
    oneuptime -->|"onderzoekt een incident<br/>of waarschuwing"| ai["Docker Swarm AI-agent"]
    ai -->|"docker-commando's"| api
```

Het cluster registreert zich met zijn eerste gegevens, onder de clusternaam die je configureert.

## Voordat je begint

- Een **manager**node van de swarm om de agent op te draaien: de inventarispoller en de AI-agent roepen API-endpoints aan die alleen managers beantwoorden.
- Docker Engine 20.10 of nieuwer met de Docker Compose v2-plugin.
- Een ingestiesleutel. Maak er een aan onder **Projectinstellingen → Telemetrie & APM → Ingestiesleutels** en kopieer de waarde.
- Uitgaand HTTPS van de node naar je OneUptime-URL.

### Waar je de agent draait

Draai hem op een managernode. De collector meldt de containers van de node waarop hij draait; draai voor de containermetrics van alle nodes dus de collector op elke node, allemaal met dezelfde `DOCKER_SWARM_CLUSTER_NAME`. De inventarispoller en de AI-agent hoeven maar op één manager te draaien. `install.sh` laat de AI-agent weg op een node die geen manager is (en verwijdert er een die het daar eerder installeerde). Een AI-agent die toch op een worker start, registreert zich nooit voor het cluster: hij wacht tot zijn node een manager is en kan de AI-agent van de manager dus niet verdringen. Rol je de agent uit als swarmstack in plaats van met Compose? Houd de inventarispoller en de AI-agent op managers met de constraint `node.role == manager`.

## De agent installeren

:::steps
### De agent installeren en starten

Elke OneUptime serveert het installatiescript en de bestanden van de agent voor zijn eigen release: de opdrachten hieronder downloaden ze van `https://oneuptime.com`, dus vervang dat adres bij een zelf gehoste OneUptime door je URL. Het installatiescript wordt eerst als `install.sh` opgeslagen, zodat je het kunt lezen voordat je het uitvoert.

:::tabs
@tab install.sh
Download het installatiescript en voer het uit op een managernode:

```bash
curl -fsSL https://oneuptime.com/install/docker-swarm-agent -o install.sh
sh install.sh
```

Het script vraagt om je OneUptime-URL, de ingestiesleutel en een naam voor het cluster. Het installeert naar `/opt/oneuptime-docker-swarm-agent`, schrijft een `.env`-bestand dat alleen de eigenaar kan lezen, met de hostnaam van de node als `DOCKER_SWARM_NODE_NAME`, en start alle drie de containers. Voeg `--no-ai-agent` toe om de AI-agent weg te laten.
@tab Docker Compose
Download `docker-compose.yml`, `otel-collector-config.yaml` en `inventory-snapshot.sh` van je OneUptime naar een nieuwe map op een managernode:

```bash
curl -fsSLO https://oneuptime.com/install/docker-swarm-agent/docker-compose.yml
curl -fsSLO https://oneuptime.com/install/docker-swarm-agent/otel-collector-config.yaml
curl -fsSLO https://oneuptime.com/install/docker-swarm-agent/inventory-snapshot.sh
chmod +x inventory-snapshot.sh
```

Maak er een `.env`-bestand naast. Het bevat de ingestiesleutel, dus houd het privé met `chmod 600 .env`:

```bash title=".env"
ONEUPTIME_URL=https://oneuptime.com
ONEUPTIME_INGESTION_KEY=your-telemetry-ingestion-key
DOCKER_SWARM_CLUSTER_NAME=my-swarm
```

Voeg er de naam van de node aan toe. De collector stempelt die op de containermetrics van de node:

```bash
echo "DOCKER_SWARM_NODE_NAME=$(docker info --format '{{.Name}}')" >> .env
```

Start de agent:

```bash
docker compose up -d
```
:::

### Controleren of de agent draait

```bash
docker compose ps
docker compose logs --tail 50 oneuptime-docker-swarm-agent oneuptime-docker-swarm-inventory
```

`docker compose ps` toont drie containers: de collector (`oneuptime-docker-swarm-agent`), de inventarispoller (`oneuptime-docker-swarm-inventory`) en de AI-agent (`oneuptime-docker-swarm-ai-agent`).

### Het cluster vinden in OneUptime

Open **Producten → Infrastructuur → Docker Swarm → Alle clusters**. Het cluster verschijnt binnen een paar minuten, en de pagina's **Knooppunten**, **Services**, **Taken**, **Stacks**, **Netwerken**, **Geheimen**, **Configuraties** en **Volumes** vullen zich na de eerste inventarissnapshot, binnen 5 minuten. De pagina **Topologie** van het cluster tekent zijn stacks, services, taken en nodes op één kaart: zie [Topologie](/docs/telemetry/topology#de-eigen-kaart-van-een-resource-openen).
:::

## Omgevingsvariabelen

Het installatiescript schrijft de eerste vier naar `/opt/oneuptime-docker-swarm-agent/.env`; een Docker Compose-installatie leest ze uit de `.env` naast `docker-compose.yml`. Voeg daar een ervan toe of wijzig hem, en voer daarna `docker compose up -d` uit in die map.

| Variabele | Vereist | Beschrijving |
| --- | --- | --- |
| `ONEUPTIME_URL` | Ja | Je OneUptime-URL, zoals `https://oneuptime.com` of je zelf-gehoste instantie. Gebruik `http://` en de poort als de instantie alleen HTTP spreekt. |
| `ONEUPTIME_INGESTION_KEY` | Ja | De ingestiesleutel uit **Projectinstellingen → Telemetrie & APM → Ingestiesleutels**. |
| `DOCKER_SWARM_CLUSTER_NAME` | Nee | De naam van het cluster in OneUptime, en de sleutel waarop de gegevens van elke node samenkomen: op alles gestempeld als het resource-attribuut `docker.swarm.cluster.name`. Houd hem stabiel: een latere wijziging registreert een tweede cluster. Standaard `docker-swarm`. |
| `DOCKER_SWARM_NODE_NAME` | Nee | De naam van de node, op de metrics en logs van zijn containers gestempeld als het resource-attribuut `docker.swarm.node.name`, waarop een [Docker Swarm-monitor](/docs/monitor/docker-swarm-monitor#monitorinstellingen) filtert. Het installatiescript stelt hem in op de hostnaam van de node, zoals `docker node ls` die toont. Leeg: er wordt geen nodenaam gestempeld. |
| `DOCKER_INVENTORY_INTERVAL_SECONDS` | Nee | Hoe vaak de inventarispoller een snapshot maakt, in seconden. Standaard `300`. |
| `DOCKER_API_VERSION` | Nee | De versie van de Docker Engine-API die de collector en de inventarispoller spreken. Standaard leeg: ze gebruiken die van de daemon zelf, dus elke Docker Engine vanaf 20.10 werkt. Stel hem alleen in om een versie vast te zetten (zie [Problemen oplossen](#problemen-oplossen)). De AI-agent onderhandelt hem, tenzij je er een instelt. |
| `ONEUPTIME_LOG_OPERATOR_1` tot en met `ONEUPTIME_LOG_OPERATOR_5` | Nee | Eigen collector-operators, één per variabele als JSON, voor een logformaat dat de agent niet leest. Zie [Een eigen logformaat lezen](#een-eigen-logformaat-lezen). |

De eigen instellingen van de AI-agent staan onder [AI-agent](#ai-agent).

## Wat de agent verzamelt

| Signaal | Bron | Waar het verschijnt |
| --- | --- | --- |
| De nodes, services, taken, stacks, netwerken, secrets, configs en volumes | De inventarispoller, uit de API van de swarmmanager | De lijsten en detailpagina's van het cluster |
| Clustertellingen (nodes gereed, taken actief, services, stacks, …) | Dezelfde snapshot | De telchips van het overzicht en de badges van het zijmenu |
| Of elke node gereed is en de replica's van elke service, elke minuut | De inventarispoller, als de metrieken `docker.swarm.node.ready`, `docker.swarm.service.replicas.desired` en `docker.swarm.service.replicas.running` | De waarschuwingen Node Not Ready en Service Replicas Mismatch, en de pagina **Metrieken** |
| CPU, geheugen, aantal processen en uptime van containers | De receiver `docker_stats` | De pagina **Metrieken** |
| stdout- en stderr-logs van containers | De receiver `filelog` | De pagina **Logboeken** |

De metrics van elke taak dragen de identiteit van zijn container, die de receiver `docker_stats` toevoegt (`container.name`, `container.image.name`, `container.id` en `container.runtime=docker`), zijn service en de ID van zijn node, die de collector overneemt uit de labels die Swarm op de taak zet (`docker.swarm.service.name` en `docker.swarm.node.id`), en de naam van zijn node uit `DOCKER_SWARM_NODE_NAME` (`docker.swarm.node.name`). [Docker Swarm-monitoren](/docs/monitor/docker-swarm-monitor#monitorinstellingen) filteren daarop.

### Hoe hij verschilt van de Docker-agent

De [Docker-agent](/docs/telemetry/docker-host) modelleert één host en stempelt `host.name` op alles. De Docker Swarm-agent stempelt `docker.swarm.cluster.name` en nooit `host.name`, en dat is bewust: OneUptime zet de gegevens dan onder het swarmcluster, in plaats van elke node als eigen host te registreren.

## Wat de pagina's van het cluster laten zien

De pagina's van het cluster lezen dezelfde inventaris en beoordelen die volgens de regels van Docker zelf, zoals `docker node ls` en `docker service ls` dat doen, zodat het overzicht, de lijsten en de eigen pagina van een node, service of taak het altijd met elkaar eens zijn:

- **Overzicht**: de gezondheid van de swarm, en **Vraagt aandacht**: wat stuk is of een blik nodig heeft, het dringendste eerst, elk met de reden en de eigen fout van Docker. Een node die offline is, een manager die de andere niet bereiken, een swarm die op het punt staat de meerderheid van zijn managers te verliezen, een service waarvan geen enkele replica draait of die replica's tekortkomt, een rolling update die gepauzeerd of teruggedraaid is, taken die steeds mislukken. Daaronder elke node in één oogopslag.
- **Knooppunten**, **Services** en **Taken**: de toestand van elke rij in dezelfde woorden en kleuren, met de reden.
- De eigen pagina van een node, service of taak: wat er een blik nodig heeft, zijn taken, wat er openstaat, de waarschuwingen die hem bewaken met één stap om ze aan te zetten, en wat Docker erover meldt.

## Het cluster labelen met projectlabels

Een resource-attribuut dat begint met `oneuptime.label.` wordt een projectlabel op het cluster: `oneuptime.label.<dimension>=<value>` is het label `<dimension>:<value>`. Voeg de attributen toe aan de processor `resource` in `otel-collector-config.yaml`, naast `docker.swarm.cluster.name`:

```yaml
processors:
  resource:
    attributes:
      # ...existing attributes...
      - key: oneuptime.label.team
        value: platform
        action: upsert
      - key: oneuptime.label.env
        value: production
        action: upsert
```

De collector leest zijn configuratie alleen bij het starten: voer `docker compose restart oneuptime-docker-swarm-agent` uit. Het cluster toont dan de labels `team:platform` en `env:production`. Labels worden zonder onderscheid tussen hoofd- en kleine letters vergeleken, dus een bestaand label `Production` wordt hergebruikt in plaats van gedupliceerd, en de agent verwijdert nooit een label dat iemand in OneUptime heeft toegevoegd.

## Een eigen logformaat lezen

De agent leest de niveaus van de formaten die de meeste programma's schrijven. Voor een formaat dat hij niet leest, zoals een intern formaat, geef je hem tot vijf eigen collector-operators, elk als JSON in `ONEUPTIME_LOG_OPERATOR_1` tot en met `ONEUPTIME_LOG_OPERATOR_5`. Ze draaien op elke logregel van een container, nadat de agent de container en stream ervan heeft gelezen, en voordat hij het niveau van de regel leest. Om het niveau van een regel in te stellen, schrijf je het naar `attributes.severity_text` als een woord dat de agent leest, zoals `ERROR`, `warn` of `critical`, en geef je de regel door aan `severity-router`, de eerste stap van de agent. Een operator die zelf de severity instelt, zoals een `severity_parser`, wordt overschreven: de agent leest het niveau van elke regel na je operators.

Voor regels zoals `<<E>> payment failed`, waarvan de letter het niveau is, voer je het installatiescript uit met de operator ingesteld:

```bash
export ONEUPTIME_LOG_OPERATOR_1='{"type":"regex_parser","id":"inhouse-level","if":"body matches \"^<<[DIWEF]>> \"","regex":"^<<(?P<severity_text>[DIWEF])>> "}'
sh install.sh
```

Het script schrijft elke operator tussen enkele aanhalingstekens in `.env`, en controleert ze met de eigen `validate` van de collector voordat het de `.env` vervangt die je hebt. Als de collector ze weigert, stopt het script met de melding van de collector, en blijft de agent draaien op wat hij had. Een operator die in `.env` staat, blijft daar staan als je het script opnieuw uitvoert zonder die operator; een operator met een enkel aanhalingsteken erin wordt geweigerd, omdat `.env` die niet kan bewaren.

Zet ze met Docker Compose in de `.env` naast `docker-compose.yml`, elke waarde tussen enkele aanhalingstekens, en voer `docker compose up -d` uit. De service `oneuptime-docker-swarm-agent-config-check` voert eerst dezelfde controle uit, en de agent start alleen als die slaagt.

[Kubernetes-agent](/docs/telemetry/kubernetes-agent#een-eigen-logformaat-lezen) legt de operators van het voorbeeld uit, die de Kubernetes-agent ook accepteert.

## Draaien als systemd-service

Installeer de systemd-unit van de agent om hem met de node te starten en hem te herstarten als hij faalt. De unit gaat ervan uit dat de agent in `/opt/oneuptime-docker-swarm-agent` staat, waar het installatiescript hem neerzet:

```bash
sudo curl -fsSL https://oneuptime.com/install/docker-swarm-agent/systemd/oneuptime-docker-swarm-agent.service -o /etc/systemd/system/oneuptime-docker-swarm-agent.service
sudo systemctl daemon-reload
sudo systemctl enable --now oneuptime-docker-swarm-agent
```

## De agent upgraden

De agent meldt de versie van zijn bestanden: de collectorrelease die ze draaien, waarvan het laatste getal omhooggaat telkens wanneer OneUptime de bestanden wijzigt en niet de collector. Is die ouder dan de versie die deze OneUptime-release levert, dan verschijnt er een waarschuwingsteken naast de versie van de agent op de pagina **Overzicht** van het cluster. Selecteer het om deze commando's te zien.

Voer het installatiescript opnieuw uit op de managernode en beantwoord de vragen met dezelfde URL, sleutel en clusternaam. Het downloadt de nieuwste bestanden, pullt de images en herstart de agent:

```bash
curl -fsSL https://oneuptime.com/install/docker-swarm-agent -o install.sh
sh install.sh
```

Het script schrijft `.env` opnieuw op basis van je antwoorden. Het bewaart alleen de doellijsten van de AI-agent, wat AI mag doen (`ONEUPTIME_AI_INVESTIGATION`, `ONEUPTIME_AI_FIXES`) en je logoperators (`ONEUPTIME_LOG_OPERATOR_1` tot en met `ONEUPTIME_LOG_OPERATOR_5`): voeg elke variabele die je zelf had ingesteld opnieuw toe, zoals `DOCKER_API_VERSION`. AI-fixes aangezet? Voer het uit als `ONEUPTIME_AI_ALLOW_WRITES=true sh install.sh` om ze aan te laten. De AI-agent weggelaten? Geef opnieuw `--no-ai-agent` mee.

Download met Docker Compose de drie bestanden opnieuw in de map van de agent (en voer eventuele wijzigingen aan `docker-compose.yml` opnieuw door), pull dan en herstart:

```bash
docker compose pull
docker compose up -d --force-recreate
```

De collectorversie ligt vast in de bestanden, dus alleen pullen brengt de agent niet verder.

## De agent verwijderen

```bash
cd /opt/oneuptime-docker-swarm-agent
docker compose down
```

## AI-agent

De `docker-compose.yml` van de swarm (en `install.sh`) draait ook de **Docker Swarm-AI-agent**: een derde container, `oneuptime-docker-swarm-ai-agent` (image `oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}`), die de alleen-lezen `docker`-commando's uitvoert waar OneUptime AI om vraagt terwijl het een incident of waarschuwing op dit cluster onderzoekt — `docker node ls`, `docker service ps web --no-trunc`, `docker service logs --tail 200 web` — en, alleen als je dat toestaat, fixes toepast zoals een rolling restart van een benoemde service. Hij leest dezelfde `ONEUPTIME_URL`, `ONEUPTIME_INGESTION_KEY` en `DOCKER_SWARM_CLUSTER_NAME` als de collector, bedient dus precies dit cluster, en verschijnt in OneUptime op de pagina **AI → AI-agent** van het cluster.

- **AI-onderzoeken staan standaard aan.** Zodra de agent verbinding maakt, onderzoekt OneUptime AI er incidenten en waarschuwingen op dit cluster mee, en het **Overzicht** van het cluster toont de status van de agent. Om te stoppen, stel je `ONEUPTIME_AI_INVESTIGATION=false` in waar de agent draait (**Wijzigen** onder **Wat AI mag doen** op de pagina van de AI-agent laat zien hoe), of laat je de agent weg.
- Net als de inventarispoller **moet hij op een managernode draaien**: commando's voor nodes, services en taken bestaan alleen op managers. Op een worker voert hij niets uit en registreert hij zich niet voor het cluster tot de node een manager is (zijn `/status` zegt waarom). Draai er één per cluster.
- Hij is **alleen-lezen**, tenzij je `ONEUPTIME_AI_ALLOW_WRITES=true` in `.env` instelt en `docker compose up -d` uitvoert (of `install.sh` ermee uitvoert; het installatiescript schrijft `ONEUPTIME_AI_ALLOW_WRITES`, `ONEUPTIME_AI_INVESTIGATION`, `ONEUPTIME_AI_FIXES`, `ONEUPTIME_AI_WRITE_TARGETS` en `ONEUPTIME_AI_PROTECTED_TARGETS` uit zijn omgeving naar `.env`, en een nieuwe run bewaart voor de laatste vier wat `.env` al heeft, tenzij je die variabele meegeeft, ook leeg); `ONEUPTIME_AI_WRITE_TARGETS` (globs van service- en nodenamen, bijvoorbeeld `web_*,api_*`) beperkt wat een fix mag aanraken. `ONEUPTIME_AI_FIXES` in dezelfde `.env` bepaalt hoe fixes verlopen — `ask-for-approval` (een persoon keurt elke fix goed), `automatic` of `bypass-approval` — en de pagina van de AI-agent toont dit alleen-lezen ([Wat AI mag doen, ingesteld door de agent](/docs/ai/infrastructure-ai-agents#wat-ai-mag-doen-ingesteld-door-de-agent)). Een node leegmaken (drain) vraagt altijd de goedkeuring van een persoon, ongeacht de modus.
- Hij draait als root met de Docker-socket gekoppeld, omdat de socket van root is — en op een manager beheerst wie de socket kan gebruiken de hele swarm, met of zonder `:ro`. Het commandobeleid van de agent is de grens: hij maakt of verwijdert nooit services of stacks, raakt nooit secrets of configs aan, en wijzigt nooit zichzelf, de collector, de inventarispoller of iets in `ONEUPTIME_AI_PROTECTED_TARGETS` (globs van service- en nodenamen).
- `install.sh --no-ai-agent` laat hem weg; je kunt ook de service `oneuptime-docker-swarm-ai-agent` uit `docker-compose.yml` verwijderen.

Wat hij mag uitvoeren, hoe fixes werken en hoe je hem probleemoplost: [Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents#docker-swarm-clusters).

## Problemen oplossen

:::details Voer eerst het diagnosescript uit
De agent wordt geleverd met een script, [`troubleshoot.sh`](https://oneuptime.com/install/docker-swarm-agent/troubleshoot.sh), dat de hele keten controleert: de containers, of de inventarispoller op een manager staat (`docker node ls`), het snapshotbestand, de clusternaam die op alles is gestempeld, de vorm van het token, de eigen metrics van de collector, en of OneUptime de ingestiesleutel accepteert. Die laatste controle is het belangrijkst. OneUptime weigert een onjuiste sleutel met `401` (`422` voor een uitgeschakelde sleutel of een browsersleutel), en de collector logt dat als één regel `Exporting failed` per batch, die makkelijk over het hoofd wordt gezien. Het script vraagt `GET <url>/otlp/v1/validate` op voor een direct `200` (geldig) of `401` (ongeldig). Voer het uit op de managernode:

```bash
curl -fsSL https://oneuptime.com/install/docker-swarm-agent/troubleshoot.sh -o troubleshoot.sh
bash troubleshoot.sh    # add -d <dir> if you installed outside /opt/oneuptime-docker-swarm-agent
```
:::

:::details Het cluster verschijnt nooit
Voer eerst het diagnosescript uit. Lees anders de logs van de collector (`docker compose logs oneuptime-docker-swarm-agent`), controleer of `ONEUPTIME_INGESTION_KEY` en `ONEUPTIME_URL` in `.env` kloppen en of de node je OneUptime-URL kan bereiken.
:::

:::details Er verschijnt geen inventaris
Controleer of de inventarispoller op een manager draait: `docker node ls` moet daar slagen. Zoek daarna naar regels `failed to emit ...` in zijn logs: `docker compose logs oneuptime-docker-swarm-inventory`.
:::

:::details Het cluster springt naar verbroken
Een cluster krijgt de status verbroken zodra OneUptime er 15 minuten niets van heeft ontvangen; OneUptime controleert elke 5 minuten, en tijd waarin het zelf geen gegevens ontving, telt niet mee. Zorg dat de collectorcontainer blijft draaien: `docker compose ps` toont hem.
:::

:::details De collector stopt met "client version is too new"
De logs van de collector tonen:

```text
Error: cannot start pipelines: failed to start "docker_stats" receiver:
Error response from daemon: client version 1.44 is too new.
Maximum supported API version is 1.41
```

De hoogste API-versie van de daemon ligt onder de versie waar de collector om vroeg (Docker Engine 20.10 stopt bij `1.41`), dus de receiver `docker_stats` kan niet starten en de container herstart in een lus. De collector onderhandelt de versie met de daemon, tenzij `DOCKER_API_VERSION` er een noemt, en agentbestanden ouder dan versie 0.161.2 zetten `1.44` vast. [Upgrade de agent](#de-agent-upgraden) en haal elke `DOCKER_API_VERSION` met een versie uit `.env` (of maak hem leeg, `DOCKER_API_VERSION=`), op elke node waarop de agent draait.

Wil je toch een versie vastzetten, gebruik dan niet meer dan de hoogste versie van de daemon:

```bash
docker version --format '{{ .Server.APIVersion }}'
```

Stel `DOCKER_API_VERSION` in `.env` in op die waarde en voer `docker compose up -d` uit op elke node waarop de agent draait. Nieuwere daemons bedienen nog steeds oudere API-versies, dus de instelling blijft werken nadat je Docker hebt bijgewerkt.
:::

:::details Het cluster verschijnt onder de verkeerde naam
De naam van het cluster komt uit `DOCKER_SWARM_CLUSTER_NAME`. Wijzig hem in `.env` en voer `docker compose up -d` uit: een nieuwe naam registreert een nieuw cluster in plaats van het oude te hernoemen.
:::

:::details Taak-CPU is een vlakke lijn
Een oudere `otel-collector-config.yaml` stuurt het eigen CPU-cijfer van de receiver `docker_stats`. Sinds collector 0.150.0 berekent de receiver dat uit één statistiekmeting: alle CPU die een container sinds zijn start heeft gebruikt, gedeeld door alle CPU die de node sinds het opstarten heeft gebruikt. De lijn beweegt nauwelijks en volgt de belasting niet, terwijl `container.cpu.usage.total` dat wel doet. Zo'n agent meldt versie 0.161.0 of ouder, dus er verschijnt een waarschuwingsteken naast zijn versie: download de bestanden van de agent opnieuw, zoals [De agent upgraden](#de-agent-upgraden) laat zien. Vanaf zijn tweede meting stuurt de collector dan de CPU die elke container in elk interval van 30 seconden heeft gebruikt. Al opgeslagen metingen blijven zoals ze waren.
:::

:::details De inventaris verandert niet meer
Bestanden van de agent ouder dan versie 0.161.3 begonnen elke snapshot met dezelfde bytes, zodat de collector de nieuwe snapshot van een rustige swarm aanzag voor een die hij al had gelezen: de lijsten van het cluster veranderden niet meer en raakten 15 minuten na de start van de agent leeg. [Werk de agent bij](#de-agent-upgraden) op de manager waarop de inventarispoller draait.
:::

## Volgende stappen

:::cards
- [Docker Swarm-monitor](/docs/monitor/docker-swarm-monitor): Waarschuw op nodes, services, taken en containers.
- [Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents): Wat de Docker Swarm AI-agent mag uitvoeren en hoe fixes werken.
- [Docker-agent](/docs/telemetry/docker-host): Bewaak in plaats daarvan één Docker-host.
:::
