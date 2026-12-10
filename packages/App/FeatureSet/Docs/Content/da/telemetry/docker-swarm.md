# Docker Swarm-agent

OneUptimes Docker Swarm-agent overvåger en Docker Swarm-klynge: dens noder, services, opgaver, stacks, overlay-netværk, secrets, configs og volumes samt hver containers metrikker og logs. Du kører den med Docker Compose på en manager-node i swarmen, og klyngen vises i OneUptime med det hele. [Docker Swarm-monitorer](/docs/monitor/docker-swarm-monitor) advarer ud fra det, der ankommer.

:::cards
- [Installér agenten](#installer-agenten): Installationsscriptet eller Docker Compose på en manager-node.
- [Hvad agenten indsamler](#hvad-agenten-indsamler): Inventaret, klyngens tællinger samt containermetrikker og -logs.
- [AI-agent](#ai-agent): Lad OneUptime AI læse swarmen, mens den undersøger.
- [Fejlfinding](#fejlfinding): Et diagnosescript og de sædvanlige problemer.
:::

## Sådan virker det

Agenten består af tre containere, alle defineret i én `docker-compose.yml`:

1. **Collector**: en OpenTelemetry Collector, der læser `docker_stats` for hver containers metrikker, følger containernes logfiler og følger filen med inventar-snapshottet. Den stempler alt med din klynges navn (`docker.swarm.cluster.name`) og hver opgaves metrikker med dens service og node, og sender det til OneUptime over OTLP.
2. **Inventar-poller**: en lille sidecar med `curl` og `jq`, der hvert 5. minut gennemgår swarm-managerens API (`/nodes`, `/services`, `/tasks`, `/networks`, `/secrets`, `/configs`, `/volumes`) og udleder stackene fra service-labelet `com.docker.stack.namespace`. Den skriver én JSON-linje pr. objekt, som collectoren videresender. Hvert minut læser den også, om hver node er klar, og hvor mange replikaer hver tjeneste vil have og kører, og skriver det som metrikker (fra version 0.161.3 af agentens filer).
3. **AI-agent**: `oneuptime-docker-swarm-ai-agent`, der kører de `docker`-kommandoer, som OneUptime AI beder om, mens den undersøger en hændelse eller advarsel på denne klynge. Den er skrivebeskyttet, medmindre du tillader rettelser (se [AI-agent](#ai-agent)).

```mermaid title="Tre containere på en manager-node"
flowchart TB
    api["Docker Engine-API<br/>på manageren"]
    files["Containerstatistik<br/>og logfiler"]
    poller["Inventar-poller"] -->|"hvert 5. minut"| api
    poller -->|"JSON-linjer på<br/>et delt volume"| collector["Collector"]
    files --> collector
    collector -->|"OTLP"| oneuptime["OneUptime"]
    oneuptime -->|"undersøger en hændelse<br/>eller advarsel"| ai["Docker Swarm-AI-agent"]
    ai -->|"docker-kommandoer"| api
```

Klyngen registrerer sig med sine første data under det klyngenavn, du konfigurerer.

## Før du begynder

- En swarm-**manager**-node at køre agenten på: inventar-polleren og AI-agenten kalder API-endpoints, som kun managere svarer på.
- Docker Engine 20.10 eller nyere med Docker Compose v2-pluginet.
- En indtagelsesnøgle. Opret en under **Projektindstillinger → Telemetri og APM → Indtagelsesnøgler**, og kopiér dens værdi.
- Udgående HTTPS fra noden til din OneUptime-URL.

### Hvor agenten skal køre

Kør den på en manager-node. Collectoren rapporterer containerne på den node, den kører på, så for alle noders containermetrikker skal du køre collectoren på hver node, alle med det samme `DOCKER_SWARM_CLUSTER_NAME`; inventar-polleren og AI-agenten behøver kun at køre på én manager. `install.sh` udelader AI-agenten på en node, der ikke er manager (og fjerner en, den tidligere har installeret der). En AI-agent, der alligevel startes på en worker, registrerer sig aldrig for klyngen: den venter, til dens node er manager, så den kan ikke fortrænge managerens AI-agent. Udruller du agenten som en swarm-stack i stedet for med Compose? Hold inventar-polleren og AI-agenten på managere med begrænsningen `node.role == manager`.

## Installer agenten

:::steps
### Installer og start agenten

Hver OneUptime leverer agentens installationsscript og filer fra sin egen udgivelse: Kommandoerne nedenfor henter dem fra `https://oneuptime.com`, så på en selvhostet OneUptime skal du erstatte den adresse med din URL. Installationsscriptet gemmes først som `install.sh`, så du kan læse det, før du kører det.

:::tabs
@tab install.sh
Hent installationsscriptet, og kør det på en manager-node:

```bash
curl -fsSL https://oneuptime.com/install/docker-swarm-agent -o install.sh
sh install.sh
```

Scriptet spørger efter din OneUptime-URL, indtagelsesnøglen og et navn til klyngen. Det installerer i `/opt/oneuptime-docker-swarm-agent`, skriver en `.env`-fil, som kun dens ejer kan læse, med nodens værtsnavn som `DOCKER_SWARM_NODE_NAME`, og starter alle tre containere. Tilføj `--no-ai-agent` for at udelade AI-agenten.
@tab Docker Compose
Hent `docker-compose.yml`, `otel-collector-config.yaml` og `inventory-snapshot.sh` fra din OneUptime ind i en ny mappe på en manager-node:

```bash
curl -fsSLO https://oneuptime.com/install/docker-swarm-agent/docker-compose.yml
curl -fsSLO https://oneuptime.com/install/docker-swarm-agent/otel-collector-config.yaml
curl -fsSLO https://oneuptime.com/install/docker-swarm-agent/inventory-snapshot.sh
chmod +x inventory-snapshot.sh
```

Opret en `.env`-fil ved siden af dem. Den indeholder indtagelsesnøglen, så hold den privat med `chmod 600 .env`:

```bash title=".env"
ONEUPTIME_URL=https://oneuptime.com
ONEUPTIME_INGESTION_KEY=your-telemetry-ingestion-key
DOCKER_SWARM_CLUSTER_NAME=my-swarm
```

Tilføj nodens navn til den. Collectoren stempler det på nodens containermetrikker:

```bash
echo "DOCKER_SWARM_NODE_NAME=$(docker info --format '{{.Name}}')" >> .env
```

Start agenten:

```bash
docker compose up -d
```
:::

### Kontrollér, at agenten kører

```bash
docker compose ps
docker compose logs --tail 50 oneuptime-docker-swarm-agent oneuptime-docker-swarm-inventory
```

`docker compose ps` viser tre containere: collectoren (`oneuptime-docker-swarm-agent`), inventar-polleren (`oneuptime-docker-swarm-inventory`) og AI-agenten (`oneuptime-docker-swarm-ai-agent`).

### Find klyngen i OneUptime

Åbn **Produkter → Infrastruktur → Docker Swarm → Alle klynger**. Klyngen vises inden for få minutter, og dens sider **Noder**, **Tjenester**, **Opgaver**, **Stacks**, **Netværk**, **Hemmeligheder**, **Konfigurationer** og **Diskenheder** fyldes ud efter det første inventar-snapshot, inden for 5 minutter. Klyngens side **Topologi** tegner dens stacks, tjenester, opgaver og noder på ét kort: se [Topologi](/docs/telemetry/topology#åbn-en-ressources-eget-kort).
:::

## Miljøvariabler

Installationsscriptet skriver de første fire til `/opt/oneuptime-docker-swarm-agent/.env`; en Docker Compose-installation læser dem fra `.env` ved siden af `docker-compose.yml`. Tilføj eller ændr en hvilken som helst af dem der, og kør derefter `docker compose up -d` i den mappe.

| Variabel | Påkrævet | Beskrivelse |
| --- | --- | --- |
| `ONEUPTIME_URL` | Ja | Din OneUptime-URL, såsom `https://oneuptime.com` eller din selvhostede instans. Brug `http://` og dens port, hvis instansen kun bruger HTTP. |
| `ONEUPTIME_INGESTION_KEY` | Ja | Indtagelsesnøglen fra **Projektindstillinger → Telemetri og APM → Indtagelsesnøgler**. |
| `DOCKER_SWARM_CLUSTER_NAME` | Nej | Klyngens navn i OneUptime og den nøgle, som hver nodes data samles under: stemplet på alt som ressourceattributten `docker.swarm.cluster.name`. Hold det stabilt: at ændre det senere registrerer en anden klynge. Standard er `docker-swarm`. |
| `DOCKER_SWARM_NODE_NAME` | Nej | Nodens navn, stemplet på dens containeres metrikker og logs som ressourceattributten `docker.swarm.node.name`, som en [Docker Swarm-monitor](/docs/monitor/docker-swarm-monitor#monitorindstillinger) filtrerer efter. Installationsscriptet sætter det til nodens værtsnavn, som `docker node ls` viser det. Tom: intet nodenavn stemples. |
| `DOCKER_INVENTORY_INTERVAL_SECONDS` | Nej | Hvor ofte inventar-polleren tager et snapshot, i sekunder. Standard er `300`. |
| `DOCKER_API_VERSION` | Nej | Den Docker Engine-API-version, som collectoren og inventar-polleren taler. Tom som standard: de bruger daemonens egen, så enhver Docker Engine fra 20.10 og frem virker. Sæt den kun for at fastlåse en version (se [Fejlfinding](#fejlfinding)). AI-agenten forhandler den, medmindre du angiver en. |
| `ONEUPTIME_LOG_OPERATOR_1` til `ONEUPTIME_LOG_OPERATOR_5` | Nej | Dine egne collector-operatorer, én pr. variabel som JSON, til et logformat, agenten ikke læser. Se [Læsning af dit eget logformat](#læsning-af-dit-eget-logformat). |

AI-agentens egne indstillinger findes under [AI-agent](#ai-agent).

## Hvad agenten indsamler

| Signal | Kilde | Hvor det vises |
| --- | --- | --- |
| Noder, services, opgaver, stacks, netværk, secrets, configs og volumes | Inventar-polleren, fra swarm-managerens API | Klyngens lister og detaljesider |
| Klyngetællinger (klare noder, kørende opgaver, services, stacks, …) | Det samme snapshot | Oversigtens tællechips og sidemenuens badges |
| Om hver node er klar, og hver tjenestes replikaer, hvert minut | Inventar-polleren, som metrikkerne `docker.swarm.node.ready`, `docker.swarm.service.replicas.desired` og `docker.swarm.service.replicas.running` | Advarslerne Node Not Ready og Service Replicas Mismatch, og siden **Metrikker** |
| Containerens CPU, hukommelse, antal processer og oppetid | Receiveren `docker_stats` | Siden **Metrikker** |
| Containerens stdout- og stderr-logs | Receiveren `filelog` | Siden **Protokoller** |

Hver opgaves metrikker bærer dens containers identitet, som receiveren `docker_stats` tilføjer (`container.name`, `container.image.name`, `container.id` og `container.runtime=docker`), dens service og dens nodes ID, som collectoren kopierer fra de labels, Swarm sætter på opgaven (`docker.swarm.service.name` og `docker.swarm.node.id`), og dens nodes navn fra `DOCKER_SWARM_NODE_NAME` (`docker.swarm.node.name`). [Docker Swarm-monitorer](/docs/monitor/docker-swarm-monitor#monitorindstillinger) filtrerer efter dem.

### Sådan adskiller den sig fra Docker-agenten

[Docker-agenten](/docs/telemetry/docker-host) modellerer én vært og stempler `host.name` på alt. Docker Swarm-agenten stempler med vilje `docker.swarm.cluster.name` og aldrig `host.name`: OneUptime arkiverer så dataene under swarm-klyngen i stedet for at registrere hver node som sin egen vært.

## Hvad klyngens sider viser

Klyngens sider læser det samme inventar og bedømmer det efter Dockers egne regler, som `docker node ls` og `docker service ls` gør, så oversigten, listerne og en nodes, en tjenestes eller en opgaves egen side altid er enige:

- **Oversigt**: swarmens tilstand, og **Kræver opmærksomhed**: hvad der er i stykker eller kræver et kig, det mest presserende først, hver med årsagen og Dockers egen fejl. En node, der er nede, en manager, de andre ikke kan nå, en swarm, der er ved at miste flertallet af sine managere, en tjeneste, hvor ingen replikaer kører, eller som mangler replikaer, en rullende opdatering, der er sat på pause eller rullet tilbage, opgaver, der bliver ved med at mislykkes. Nedenunder hver node med ét blik.
- **Noder**, **Tjenester** og **Opgaver**: hver rækkes tilstand med de samme ord og farver, med årsagen.
- En nodes, en tjenestes eller en opgaves egen side: hvad på den der kræver et kig, dens opgaver, hvad der er åbent på den, de advarsler, der overvåger den, med ét trin til at slå dem til, og hvad Docker rapporterer om den.

## Mærk klyngen med projektetiketter

En ressourceattribut, der starter med `oneuptime.label.`, bliver en projektetiket på klyngen: `oneuptime.label.<dimension>=<value>` er etiketten `<dimension>:<value>`. Tilføj attributterne til processoren `resource` i `otel-collector-config.yaml`, ved siden af `docker.swarm.cluster.name`:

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

Collectoren læser kun sin konfiguration, når den starter: Kør `docker compose restart oneuptime-docker-swarm-agent`. Klyngen viser derefter etiketterne `team:platform` og `env:production`. Etiketter sammenlignes uden hensyn til store og små bogstaver, så en eksisterende etiket `Production` genbruges i stedet for at blive dubleret, og agenten fjerner aldrig en etiket, som nogen har tilføjet i OneUptime.

## Læsning af dit eget logformat

Agenten læser niveauerne i de formater, de fleste programmer skriver. Til et format, den ikke læser, såsom et internt, kan du give den op til fem af dine egne collector-operatorer, hver som JSON i `ONEUPTIME_LOG_OPERATOR_1` til `ONEUPTIME_LOG_OPERATOR_5`. De kører på hver loglinje fra en container, efter at agenten har læst dens container og strøm, og før den læser linjens niveau. For at sætte en linjes niveau skal du skrive det til `attributes.severity_text` som et ord, agenten læser, såsom `ERROR`, `warn` eller `critical`, og sende linjen videre til `severity-router`, agentens første trin. En operator, der selv sætter alvorligheden, såsom en `severity_parser`, bliver overskrevet: agenten læser hver linjes niveau efter dine operatorer.

Til linjer som `<<E>> payment failed`, hvor bogstavet er niveauet, skal du køre installationsscriptet med operatoren sat:

```bash
export ONEUPTIME_LOG_OPERATOR_1='{"type":"regex_parser","id":"inhouse-level","if":"body matches \"^<<[DIWEF]>> \"","regex":"^<<(?P<severity_text>[DIWEF])>> "}'
sh install.sh
```

Scriptet skriver hver operator ind i `.env` i enkelte anførselstegn og kontrollerer dem med collectorens egen `validate`, før det erstatter den `.env`, du har. Hvis collectoren afviser dem, stopper scriptet med collectorens meddelelse, og agenten kører videre på det, den havde. En operator, der står i `.env`, bliver der, når du kører scriptet igen uden den; en, der indeholder et enkelt anførselstegn, afvises, da `.env` ikke kan rumme den.

Med Docker Compose skal du sætte dem i `.env` ved siden af `docker-compose.yml`, hver værdi i enkelte anførselstegn, og køre `docker compose up -d`. Tjenesten `oneuptime-docker-swarm-agent-config-check` kører den samme kontrol først, og agenten starter kun, hvis den består.

[Kubernetes-agent](/docs/telemetry/kubernetes-agent#læsning-af-dit-eget-logformat) forklarer operatorerne i eksemplet, som Kubernetes-agenten også tager imod.

## Kør som en systemd-tjeneste

For at starte agenten sammen med noden og genstarte den, når den fejler, skal du installere dens systemd-enhed. Den antager, at agenten bor i `/opt/oneuptime-docker-swarm-agent`, hvor installationsscriptet lægger den:

```bash
sudo curl -fsSL https://oneuptime.com/install/docker-swarm-agent/systemd/oneuptime-docker-swarm-agent.service -o /etc/systemd/system/oneuptime-docker-swarm-agent.service
sudo systemctl daemon-reload
sudo systemctl enable --now oneuptime-docker-swarm-agent
```

## Opgradering af agenten

Agenten rapporterer versionen af sine filer: den collector-udgivelse, de kører, hvor det sidste tal hæves, hver gang OneUptime ændrer filerne og ikke collectoren. Når den er ældre end den version, denne OneUptime-udgivelse leverer, vises et advarselstegn ved siden af agentens version på klyngens side **Oversigt**. Vælg det for at se disse kommandoer.

Kør installationsscriptet igen på manager-noden, og besvar dets spørgsmål med samme URL, nøgle og klyngenavn. Det henter de nyeste filer, henter imagene og genstarter agenten:

```bash
curl -fsSL https://oneuptime.com/install/docker-swarm-agent -o install.sh
sh install.sh
```

Scriptet skriver `.env` igen ud fra dine svar. Det bevarer kun AI-agentens mållister, det, AI må gøre (`ONEUPTIME_AI_INVESTIGATION`, `ONEUPTIME_AI_FIXES`), og dine logoperatorer (`ONEUPTIME_LOG_OPERATOR_1` til `ONEUPTIME_LOG_OPERATOR_5`): Tilføj igen enhver variabel, du selv har sat, fx `DOCKER_API_VERSION`. Har du slået AI-rettelser til? Kør det som `ONEUPTIME_AI_ALLOW_WRITES=true sh install.sh` for at beholde dem slået til. Har du udeladt AI-agenten? Angiv `--no-ai-agent` igen.

Med Docker Compose skal du hente de tre filer igen i agentens mappe (og derefter foretage igen eventuelle ændringer, du lavede i `docker-compose.yml`), og så hente og genstarte:

```bash
docker compose pull
docker compose up -d --force-recreate
```

Collector-versionen er fastlåst i filerne, så et pull alene flytter ikke agenten frem.

## Afinstallation af agenten

```bash
cd /opt/oneuptime-docker-swarm-agent
docker compose down
```

## AI-agent

Swarmens `docker-compose.yml` (og `install.sh`) kører også **Docker Swarm-AI-agenten**: en tredje container, `oneuptime-docker-swarm-ai-agent` (image `oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}`), der kører de skrivebeskyttede `docker`-kommandoer, som OneUptime AI beder om, mens den undersøger en hændelse eller advarsel på denne klynge — `docker node ls`, `docker service ps web --no-trunc`, `docker service logs --tail 200 web` — og, kun hvis du tillader det, anvender rettelser som en rullende genstart af en navngiven service. Den læser de samme `ONEUPTIME_URL`, `ONEUPTIME_INGESTION_KEY` og `DOCKER_SWARM_CLUSTER_NAME` som collectoren, så den betjener netop denne klynge, og den vises på klyngens side **AI → AI-agent** i OneUptime.

- **AI-undersøgelser er slået til som standard.** Så snart agenten forbinder, undersøger OneUptime AI hændelser og advarsler på denne klynge med den, og klyngens **Oversigt** viser agentens status. For at stoppe skal du sætte `ONEUPTIME_AI_INVESTIGATION=false`, hvor agenten kører (**Skift** under **Hvad AI må gøre** på AI-agentens side viser hvordan), eller udelade agenten.
- Ligesom inventar-polleren **skal den køre på en manager-node**: Kommandoer for noder, services og opgaver findes kun på managere. På en worker kører den intet og registrerer sig ikke for klyngen, før noden er manager (dens `/status` siger hvorfor). Kør én pr. klynge.
- Den er **skrivebeskyttet**, medmindre du sætter `ONEUPTIME_AI_ALLOW_WRITES=true` i `.env` og kører `docker compose up -d` (eller kører `install.sh` med den; installationsprogrammet skriver `ONEUPTIME_AI_ALLOW_WRITES`, `ONEUPTIME_AI_INVESTIGATION`, `ONEUPTIME_AI_FIXES`, `ONEUPTIME_AI_WRITE_TARGETS` og `ONEUPTIME_AI_PROTECTED_TARGETS` fra sit miljø til `.env`, og en ny kørsel bevarer, hvad `.env` allerede har for de sidste fire, medmindre du angiver den variabel, selv tom); `ONEUPTIME_AI_WRITE_TARGETS` (globs for service- og nodenavne, for eksempel `web_*,api_*`) begrænser, hvad en rettelse må røre. `ONEUPTIME_AI_FIXES` i samme `.env` angiver, hvordan rettelser kører — `ask-for-approval` (en person godkender hver enkelt), `automatic` eller `bypass-approval` — og AI-agentens side viser det skrivebeskyttet ([Hvad AI må gøre, fastsat af agenten](/docs/ai/infrastructure-ai-agents#hvad-ai-må-gøre-sat-af-agenten)). At dræne en node kræver altid en persons godkendelse, uanset tilstand.
- Den kører som root med Docker-socketen monteret, fordi socketen ejes af root — og på en manager kontrollerer den, der kan bruge socketen, hele swarmen, `:ro` eller ej. Agentens kommandopolitik er grænsen: Den opretter eller fjerner aldrig services eller stacks, rører aldrig secrets eller configs og ændrer aldrig sig selv, collectoren, inventar-polleren eller noget i `ONEUPTIME_AI_PROTECTED_TARGETS` (globs for service- og nodenavne).
- `install.sh --no-ai-agent` udelader den; du kan også slette tjenesten `oneuptime-docker-swarm-ai-agent` fra `docker-compose.yml`.

Hvad den må køre, hvordan rettelser virker, og hvordan du fejlsøger den: [Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents#docker-swarm-clustre).

## Fejlfinding

:::details Kør diagnosescriptet først
Agenten leveres med et script, [`troubleshoot.sh`](https://oneuptime.com/install/docker-swarm-agent/troubleshoot.sh), der kontrollerer hele kæden: containerne, at inventar-polleren kører på en manager (`docker node ls`), snapshot-filen, klyngenavnet stemplet på alt, tokenets form, collectorens egne metrikker, og om OneUptime accepterer indtagelsesnøglen. Den sidste kontrol betyder mest. OneUptime afviser en forkert nøgle med `401` (`422` for en deaktiveret nøgle eller en browsernøgle), og collectoren logger det som én `Exporting failed`-linje pr. batch, som er let at overse. Scriptet spørger `GET <url>/otlp/v1/validate` efter et direkte `200` (gyldig) eller `401` (ugyldig). Kør det på manager-noden:

```bash
curl -fsSL https://oneuptime.com/install/docker-swarm-agent/troubleshoot.sh -o troubleshoot.sh
bash troubleshoot.sh    # add -d <dir> if you installed outside /opt/oneuptime-docker-swarm-agent
```
:::

:::details Klyngen vises aldrig
Kør diagnosescriptet først. Ellers skal du læse collectorens logs (`docker compose logs oneuptime-docker-swarm-agent`), kontrollere, at `ONEUPTIME_INGESTION_KEY` og `ONEUPTIME_URL` i `.env` er korrekte, og at noden kan nå din OneUptime-URL.
:::

:::details Der vises intet inventar
Kontrollér, at inventar-polleren kører på en manager: `docker node ls` skal lykkes der. Kig derefter efter linjer med `failed to emit ...` i dens logs: `docker compose logs oneuptime-docker-swarm-inventory`.
:::

:::details Klyngen skifter til afbrudt
En klynge bliver afbrudt, når OneUptime ikke har modtaget noget fra den i 15 minutter; OneUptime tjekker hvert 5. minut, og tid, hvor OneUptime selv ikke modtog data, tæller ikke med. Sørg for, at collector-containeren bliver ved med at køre: `docker compose ps` viser den.
:::

:::details Collectoren afslutter med "client version is too new"
Collectorens logs viser:

```text
Error: cannot start pipelines: failed to start "docker_stats" receiver:
Error response from daemon: client version 1.44 is too new.
Maximum supported API version is 1.41
```

Daemonens højeste API-version ligger under den, collectoren bad om (Docker Engine 20.10 stopper ved `1.41`), så receiveren `docker_stats` kan ikke starte, og containeren genstarter i en løkke. Collectoren forhandler versionen med daemonen, medmindre `DOCKER_API_VERSION` angiver en, og agentens filer fra før version 0.161.2 fastlåste `1.44`. [Opgradér agenten](#opgradering-af-agenten), og fjern enhver `DOCKER_API_VERSION` med en version fra `.env` (eller sæt den tom, `DOCKER_API_VERSION=`) på hver node, agenten kører på.

For alligevel at fastlåse en version skal du højst bruge daemonens højeste version:

```bash
docker version --format '{{ .Server.APIVersion }}'
```

Sæt `DOCKER_API_VERSION` til den værdi i `.env`, og kør `docker compose up -d` på hver node, agenten kører på. Nyere daemons understøtter stadig ældre API-versioner, så indstillingen bliver ved med at virke, efter du har opgraderet Docker.
:::

:::details Klyngen vises under det forkerte navn
Klyngens navn kommer fra `DOCKER_SWARM_CLUSTER_NAME`. Ændr det i `.env`, og kør `docker compose up -d`: Et nyt navn registrerer en ny klynge i stedet for at omdøbe den gamle.
:::

:::details Opgavernes CPU er en flad linje
En ældre `otel-collector-config.yaml` sender receiveren `docker_stats`' eget CPU-tal. Siden collector 0.150.0 beregner receiveren det ud fra en enkelt statistikmåling: al den CPU, en container har brugt, siden den startede, divideret med al den CPU, noden har brugt, siden den bootede. Linjen bevæger sig knap og følger ikke belastningen, mens `container.cpu.usage.total` gør. En sådan agent rapporterer version 0.161.0 eller ældre, så der vises et advarselstegn ved siden af dens version: Download agentens filer igen, som [Opgradering af agenten](#opgradering-af-agenten) viser. Fra sin anden måling sender collectoren derefter den CPU, hver container brugte i hvert interval på 30 sekunder. Målinger, der allerede er gemt, forbliver som de var.
:::

:::details Inventaret holder op med at ændre sig
Agentfiler ældre end version 0.161.3 startede hvert snapshot med de samme bytes, så collectoren tog en rolig swarms nye snapshot for et, den allerede havde læst: klyngens lister holdt op med at ændre sig og blev tømt 15 minutter efter, at agenten startede. [Opgradér agenten](#opgradering-af-agenten) på den manager, der kører inventar-polleren.
:::

## Næste trin

:::cards
- [Docker Swarm-monitor](/docs/monitor/docker-swarm-monitor): Advar om noder, services, opgaver og containere.
- [Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents): Hvad Docker Swarm-AI-agenten må køre, og hvordan rettelser virker.
- [Docker-agent](/docs/telemetry/docker-host): Overvåg i stedet en enkelt Docker-vært.
:::
