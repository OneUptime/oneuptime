# Docker-agent

OneUptime Docker-agenten er én container, du kører på en Docker-vært. Den læser statistik og logfiler for hver container på værten og sender dem til OneUptime, hvor værten vises med sine containere, metrikker og logs. En anden container, Docker-AI-agenten, lader OneUptime AI undersøge værten. [Docker-monitorer](/docs/monitor/docker-monitor) advarer ud fra det, agenten sender.

:::cards
- [Installer agenten](#installer-agenten): To containere, med `docker run` eller Docker Compose.
- [Hvad agenten indsamler](#hvad-agenten-indsamler): Hver containers metrikker og logs.
- [Containerlogs kræver json-file](#containerlogs-kræver-logdriveren-json-file): Kontrollér og skift en containers logdriver.
- [Fejlfinding](#fejlfinding): Genstartsløkker, manglende metrikker, manglende logs.
:::

## Sådan virker det

Agenten er en OpenTelemetry Collector med OneUptimes konfiguration indbygget. Gennem Docker-socketen læser den hver containers statistik hvert 30. sekund. Den følger containernes logfiler og sender alt til din OneUptime-URL over OTLP med den indtagelsesnøgle, du giver den.

```mermaid title="To containere på din Docker-vært"
flowchart TB
    containers["Dine containere"] -->|"statistik og<br/>logfiler"| agent["Docker-agent"]
    agent -->|"OTLP over HTTPS"| oneuptime["OneUptime"]
    oneuptime -->|"undersøger en hændelse<br/>eller advarsel"| ai["Docker-AI-agent"]
    ai -->|"skrivebeskyttede<br/>docker-kommandoer"| containers
```

Værten registrerer sig med sine første data under det navn, du giver den i `DOCKER_HOST_NAME`. AI-agenten er valgfri: udelad den, og collectoren virker på samme måde.

## Før du begynder

- Docker Engine 20.10 eller nyere og root-adgang på værten: agenten læser `/var/run/docker.sock`.
- Docker Compose v2 (kommandoen `docker compose`), hvis du installerer med Docker Compose.
- En indtagelsesnøgle. Opret en under **Projektindstillinger → Telemetri og APM → Indtagelsesnøgler**, og kopiér dens værdi.
- Udgående HTTPS fra værten til din OneUptime-URL.
- Til containerlogs: containere, der bruger Dockers logdriver `json-file`, som er Dockers standard. Se [Containerlogs kræver logdriveren json-file](#containerlogs-kræver-logdriveren-json-file).

## Installer agenten

:::steps
### Start agenten

Erstat `YOUR_ONEUPTIME_URL` med din OneUptime-URL, `YOUR_TELEMETRY_INGESTION_TOKEN` med indtagelsesnøglen og `my-docker-host` med et navn til denne vært, såsom `prod-docker-01`. Navnet er det, værten vises som i OneUptime, så hold det stabilt: et nyt navn registrerer en ny vært.

:::tabs
@tab Docker CLI
```bash
docker run -d \
  --name oneuptime-docker-agent \
  --user 0:0 \
  --restart unless-stopped \
  --memory 640m \
  -v /var/run/docker.sock:/var/run/docker.sock:ro \
  -v /var/lib/docker/containers:/var/lib/docker/containers:ro \
  -e ONEUPTIME_URL="YOUR_ONEUPTIME_URL" \
  -e ONEUPTIME_INGESTION_KEY="YOUR_TELEMETRY_INGESTION_TOKEN" \
  -e DOCKER_HOST_NAME="my-docker-host" \
  oneuptime/docker-agent:release
```

Start derefter [AI-agenten](#ai-agent) ved siden af den, med de samme værdier. **AI-undersøgelser er slået til som standard**: mens OneUptime AI undersøger en hændelse eller advarsel på denne vært, kører den skrivebeskyttede `docker`-kommandoer gennem AI-agenten, og den ændrer intet, medmindre du tillader rettelser. For at installere uden AI-undersøgelser skal du springe denne kommando over.

```bash
docker run -d \
  --name oneuptime-docker-ai-agent \
  --user 0:0 \
  --restart unless-stopped \
  --read-only --tmpfs /tmp \
  -v /var/run/docker.sock:/var/run/docker.sock:ro \
  -e ONEUPTIME_URL="YOUR_ONEUPTIME_URL" \
  -e ONEUPTIME_INGESTION_KEY="YOUR_TELEMETRY_INGESTION_TOKEN" \
  -e ONEUPTIME_AI_AGENT_RESOURCE_TYPE=docker \
  -e DOCKER_HOST_NAME="my-docker-host" \
  oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}
```
@tab Docker Compose
Gem dette som `docker-compose.yml` i en mappe på værten. Den anden tjeneste er [AI-agenten](#ai-agent): udelad den for at køre collectoren uden AI-undersøgelser.

```yaml title="docker-compose.yml"
services:
  oneuptime-docker-agent:
    image: oneuptime/docker-agent:release
    container_name: oneuptime-docker-agent
    user: "0:0"
    mem_limit: 640m
    restart: unless-stopped
    depends_on:
      oneuptime-docker-agent-config-check:
        condition: service_completed_successfully
    volumes:
      - /var/run/docker.sock:/var/run/docker.sock:ro
      - /var/lib/docker/containers:/var/lib/docker/containers:ro
    environment: &collector-environment
      - ONEUPTIME_URL=YOUR_ONEUPTIME_URL
      - ONEUPTIME_INGESTION_KEY=YOUR_TELEMETRY_INGESTION_TOKEN
      - DOCKER_HOST_NAME=my-docker-host
      # Log operators of your own. Their values go into .env.
      - ONEUPTIME_LOG_OPERATOR_1
      - ONEUPTIME_LOG_OPERATOR_2
      - ONEUPTIME_LOG_OPERATOR_3
      - ONEUPTIME_LOG_OPERATOR_4
      - ONEUPTIME_LOG_OPERATOR_5
    logging:
      driver: json-file
      options:
        max-size: "10m"
        max-file: "3"
  oneuptime-docker-ai-agent:
    image: oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}
    container_name: oneuptime-docker-ai-agent
    user: "0:0"
    restart: unless-stopped
    read_only: true
    tmpfs:
      - /tmp
    volumes:
      - /var/run/docker.sock:/var/run/docker.sock:ro
    environment:
      - ONEUPTIME_URL=YOUR_ONEUPTIME_URL
      - ONEUPTIME_INGESTION_KEY=YOUR_TELEMETRY_INGESTION_TOKEN
      - ONEUPTIME_AI_AGENT_RESOURCE_TYPE=docker
      - DOCKER_HOST_NAME=my-docker-host
  # Checks the configuration, with your log operators, before the agent starts.
  oneuptime-docker-agent-config-check:
    image: oneuptime/docker-agent:release
    container_name: oneuptime-docker-agent-config-check
    command: ["validate", "--config=/etc/otelcol-contrib/config.yaml"]
    environment: *collector-environment
    restart: "no"
```

Start den i den mappe:

```bash
docker compose up -d
```
:::

### Kontrollér, at agenten kører

```bash
docker ps --filter name=oneuptime-docker-agent
docker logs -f oneuptime-docker-agent
```

Logs bør vise denne linje, når collectoren er startet:

```text
Everything is ready. Begin running and processing data.
```

### Find værten i OneUptime

Åbn **Produkter → Infrastruktur → Docker → Alle værter**. Værten vises under sit `DOCKER_HOST_NAME` inden for et minuts tid, med sine containere, metrikker og logs. AI-agenten vises som forbundet på værtens side **AI-agent** og nederst på dens **Oversigt**. Værtens side **Topologi** tegner dens Compose-projekter og containere på ét kort: se [Topologi](/docs/telemetry/topology#åbn-en-ressources-eget-kort).
:::

## Miljøvariabler

| Variabel | Påkrævet | Beskrivelse |
| --- | --- | --- |
| `ONEUPTIME_URL` | Ja | Din OneUptime-URL, såsom `https://oneuptime.com` eller din selvhostede instans. Brug `http://` og dens port, hvis instansen kun bruger HTTP. |
| `ONEUPTIME_INGESTION_KEY` | Ja | Indtagelsesnøglen fra **Projektindstillinger → Telemetri og APM → Indtagelsesnøgler**. |
| `DOCKER_HOST_NAME` | Nej | Værtens navn i OneUptime. Standard er `docker-host`, så giv hver vært sit eget. |
| `DOCKER_API_VERSION` | Nej | Den Docker Engine API-version, agenten taler. Tom som standard: agenten forhandler den med daemonen, så enhver Docker Engine fra 20.10 og frem virker. Sæt den kun for at fastlåse en version (se [Fejlfinding](#fejlfinding)). |
| `ONEUPTIME_LOG_OPERATOR_1` til `ONEUPTIME_LOG_OPERATOR_5` | Nej | Dine egne collector-operatorer, én pr. variabel som JSON, til et logformat, agenten ikke læser. Se [Læsning af dit eget logformat](#læsning-af-dit-eget-logformat). |

For at ændre en værdi skal du fjerne agenten og køre dens kommando igen (Docker CLI) eller redigere `docker-compose.yml` og køre `docker compose up -d` (Docker Compose).

## Hvad agenten indsamler

| Data | Hvad det er |
| --- | --- |
| Containermetrikker | CPU (forbrug, procent, throttling), hukommelse (forbrug, limit, procent), netværks- og blok-I/O, oppetid, genstarter og antal processer, pr. container, hvert 30. sekund. |
| Containerlogs | stdout og stderr fra hver container, fra dens `json-file`-logfil. |

Hver containers metrikker og logs arkiveres under en tjeneste opkaldt efter containeren. Hver loglinje får en alvorlighed ud fra det niveau, den nævner, såsom `[ERROR]`, `level=warn` eller `{"level":"info"}`, og en undtagelses traceback tæller som `ERROR`. En linje, der ikke nævner noget, er `INFO` på stdout og har ingen alvorlighed på stderr, hvor programmer skriver deres diagnostik på alle niveauer. Linjer, der starter med mellemrum eller en lukkende parentes, sættes sammen med linjen før, så en stack trace ankommer som én post. Agentens egne logs udelades.

[Docker-monitor](/docs/monitor/docker-monitor#indsamlede-metrikker) viser hver metrik, og hvad den betyder.

## Hvad værtens sider viser

Værtens sider vurderer hver container efter de samme regler, så oversigten, containerlisten og en containers egen side altid er enige:

- **Oversigt**: værtens tilstand ved siden af dens forbindelse, og **Kræver opmærksomhed**: de containere, der er i stykker eller kræver et kig, de mest presserende først, hver med grunden. En container, som dens genstartspolitik har genstartet mere end 3 gange på 15 minutter, er i en genstartsløkke; en, der er genstartet, bruger mere end 85 % af sin hukommelse eller kørte i 10 minutter eller mere og så holdt op med at rapportere, kræver et kig.
- **Containere**: hver containers tilstand med de samme ord og farver, med grunden, dens genstarter de seneste 15 minutter og hvornår den sidst blev startet. En container, der er stoppet, står i listen i 15 minutter efter sin seneste måling: **Rapporterer ikke længere** for en, der kørte i 10 minutter eller mere, **Rapporterer ikke** i gråt for et job eller en enkeltkørsel, der er færdig.
- En containers egen side: hvad ved den der kræver et kig, dens CPU, hukommelse og genstarter, hvad der er åbent på den, containeradvarslerne med ét trin til at slå dem til, og hvad agenten rapporterer om den.

Agenten læser kun kørende containere, så en container, der allerede var stoppet, da agenten startede, en exitkode og en sundhedstjeks dom vises ikke.

## Containerlogs kræver logdriveren json-file

Agenten følger `/var/lib/docker/containers/*/*-json.log`, de filer, Dockers logdriver `json-file` skriver. En container, der bruger en anden driver, efterlader ingen fil at læse: `local` skriver binære filer, og `journald`, `syslog`, `fluentd` og `gelf` sender logs andre steder hen. Dens metrikker ankommer stadig; dens logs gør ikke.

Kontrollér en containers logdriver og daemonens standard:

```bash
docker inspect <container> --format '{{.HostConfig.LogConfig.Type}}'
docker info --format '{{.LoggingDriver}}'
```

Skift en Compose-tjeneste til `json-file` med rotation:

```yaml
services:
  my-app:
    image: my-app:latest
    logging:
      driver: "json-file"
      options:
        max-size: "100m"
        max-file: "5"
```

Eller gør den til standard for hver container, der oprettes bagefter, i `/etc/docker/daemon.json`:

```json title="/etc/docker/daemon.json"
{
  "log-driver": "json-file",
  "log-opts": {
    "max-size": "100m",
    "max-file": "5"
  }
}
```

Genstart derefter Docker, og genopret containerne. En container beholder den logdriver, den blev oprettet med, så det er ikke nok at genstarte den.

## Læsning af dit eget logformat

Agenten læser niveauerne i de formater, de fleste programmer skriver. Til et format, den ikke læser, såsom et internt, kan du give den op til fem af dine egne collector-operatorer, hver som JSON i `ONEUPTIME_LOG_OPERATOR_1` til `ONEUPTIME_LOG_OPERATOR_5`. De kører på hver loglinje fra en container, efter at agenten har læst dens container og strøm, og før den læser linjens niveau. For at sætte en linjes niveau skal du skrive det til `attributes.severity_text` som et ord, agenten læser, såsom `ERROR`, `warn` eller `critical`, og sende linjen videre til `severity-router`, agentens første trin. En operator, der selv sætter alvorligheden, såsom en `severity_parser`, bliver overskrevet: agenten læser hver linjes niveau efter dine operatorer.

Til linjer som `<<E>> payment failed`, hvor bogstavet er niveauet:

```bash
export ONEUPTIME_LOG_OPERATOR_1='{"type":"regex_parser","id":"inhouse-level","if":"body matches \"^<<[DIWEF]>> \"","regex":"^<<(?P<severity_text>[DIWEF])>> "}'
```

Collectoren starter ikke med en operator, den ikke kan bygge, så kontrollér operatorerne, før agenten kører dem:

- `install.sh` kontrollerer dem, når du kører det med variablerne sat, med collectorens egen `validate`, før det rører den agent, du har. Hvis collectoren afviser dem, stopper scriptet med collectorens meddelelse, og din agent kører videre.
- Med Docker Compose skal du sætte dem i `.env` ved siden af `docker-compose.yml`, hver værdi i enkelte anførselstegn, og køre `docker compose up -d`. Tjenesten `oneuptime-docker-agent-config-check` kører den samme kontrol først, og agenten starter kun, hvis den består. En `docker-compose.yml` uden den tjeneste giver dem ikke videre: brug den under [Start agenten](#start-agenten) med dine egne værdier.
- Med Docker CLI skal du selv køre kontrollen med agentens øvrige variabler og derefter starte agenten med de samme `-e`-flag:

```bash
docker run --rm \
  -e ONEUPTIME_URL="YOUR_ONEUPTIME_URL" \
  -e ONEUPTIME_INGESTION_KEY="YOUR_TELEMETRY_INGESTION_TOKEN" \
  -e DOCKER_HOST_NAME="my-docker-host" \
  -e ONEUPTIME_LOG_OPERATOR_1 \
  oneuptime/docker-agent:release validate --config=/etc/otelcol-contrib/config.yaml
```

[Kubernetes-agent](/docs/telemetry/kubernetes-agent#læsning-af-dit-eget-logformat) forklarer operatorerne i eksemplet, som Kubernetes-agenten også tager imod.

## Opgradering af agenten

Når agenten er ældre end din OneUptime, vises et advarselstegn ved siden af **Agentversion** på værtens **Oversigt**. Vælg det for at se disse kommandoer.

:::tabs
@tab Docker CLI
```bash
docker pull oneuptime/docker-agent:release
docker pull oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}
docker stop oneuptime-docker-agent oneuptime-docker-ai-agent
docker rm oneuptime-docker-agent oneuptime-docker-ai-agent
```

Kør derefter begge `docker run`-kommandoer fra [Start agenten](#start-agenten) igen.
@tab Docker Compose
```bash
sed -i.bak 's|oneuptime/resource-ai-agent:[A-Za-z0-9._:${}-]*|oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}|g' docker-compose.yml && rm -f docker-compose.yml.bak
docker compose pull
docker compose up -d
```
:::

Tagget `release` peger altid på den nyeste udgivelse. For at fastlåse en version skal du bruge `oneuptime/docker-agent:<version>`, såsom `oneuptime/docker-agent:10.0.31`. Det samme image findes på GitHub Container Registry som `ghcr.io/oneuptime/docker-agent:release`.

## Afinstallation af agenten

:::tabs
@tab Docker CLI
```bash
docker rm -f oneuptime-docker-agent
docker rm -f oneuptime-docker-ai-agent
```
@tab Docker Compose
```bash
docker compose down
```
:::

Værten bliver i OneUptime med de data, den har sendt. Hvis du ikke længere har brug for den, så slet den med **Slet vært** i dens menu.

## AI-agent

Kommandoerne og Compose-filen ovenfor, Docker-agentens [`install.sh`](https://oneuptime.com/install/docker-agent) og [`docker-compose.yml`](https://oneuptime.com/install/docker-agent/docker-compose.yml) kører alle **Docker-AI-agenten**: en anden container, `oneuptime-docker-ai-agent` (image `oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}`), der kører de skrivebeskyttede `docker`-kommandoer, som OneUptime AI beder om, mens den undersøger en hændelse eller advarsel på denne vært — `docker ps -a`, `docker logs --tail 200 web`, `docker container inspect web`, `docker stats --no-stream` — og, kun hvis du tillader det, anvender rettelser såsom at genstarte en navngiven container. Den læser de samme `ONEUPTIME_URL`, `ONEUPTIME_INGESTION_KEY` og `DOCKER_HOST_NAME` som collectoren, så den betjener netop denne vært, og den vises på værtens side **AI-agent** i OneUptime.

- **AI-undersøgelser er slået til som standard.** Så snart agenten forbinder, undersøger OneUptime AI hændelser og advarsler på denne vært med den, og værtens **Oversigt** viser agentens status. For at stoppe skal du sætte `ONEUPTIME_AI_INVESTIGATION=false`, hvor agenten kører (**Skift** under **Hvad AI må gøre** på AI-agentens side viser hvordan), eller udelade agenten.
- Den er skrivebeskyttet, medmindre du starter den med `ONEUPTIME_AI_ALLOW_WRITES=true`; `ONEUPTIME_AI_WRITE_TARGETS` (for eksempel `web-*,api-*`) begrænser, hvilke containere en rettelse må røre. Start den også med `ONEUPTIME_AI_FIXES` for at angive, hvordan rettelser kører — `ask-for-approval` (en person godkender hver enkelt), `automatic` eller `bypass-approval` — og AI-agentens side viser det skrivebeskyttet ([Hvad AI må gøre, sat af agenten](/docs/ai/infrastructure-ai-agents#hvad-ai-må-gøre-sat-af-agenten)).
- Den kører som root med Docker-socketen monteret, fordi socketen ejes af root — og den, der kan bruge socketen, er root på denne vært, `:ro` eller ej. Agentens kommandopolitik er grænsen: den kører aldrig `exec`, `run`, `rm` eller `prune`, og den ændrer aldrig sig selv, collectoren eller noget i `ONEUPTIME_AI_PROTECTED_TARGETS` (globs for containernavne). Miljøværdier i output fra `docker inspect` maskeres, før noget forlader værten.
- `install.sh --no-ai-agent` udelader den; `docker rm -f oneuptime-docker-ai-agent` fjerner den. Opgrader den som collectoren: `docker pull oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}`, fjern den, og start den igen.

Hvad den må køre, hvordan rettelser virker, og hvordan du fejlsøger den: [Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents#docker-og-podman-værter).

## Fejlfinding

:::details Agenten genstarter med "client version is too new"
Agentens logs viser:

```text
Error: cannot start pipelines: failed to start "docker_stats" receiver:
Error response from daemon: client version 1.44 is too new.
Maximum supported API version is 1.41
```

En daemon afviser en klient, der er nyere end dens eget maksimum, så receiveren starter aldrig, og collectoren afslutter med den. Agenten forhandler versionen med daemonen (ét `HEAD /_ping`, derefter daemonens eget maksimum), medmindre `DOCKER_API_VERSION` angiver en, og et ældre image af agenten fastlåste `1.44`, som Docker Engine 20.10 til 24 afviser. [Opgradér agenten](#opgradering-af-agenten), og start den uden `-e DOCKER_API_VERSION` (eller fjern `DOCKER_API_VERSION` fra Compose).

For alligevel at fastlåse en version skal du højst bruge daemonens maksimum:

```bash
docker version --format '{{ .Server.APIVersion }}'
```

Tilføj derefter `-e DOCKER_API_VERSION=1.41` (eller den værdi, du fik) til `docker run`, eller sæt `DOCKER_API_VERSION` i Compose. Nyere daemoner betjener stadig ældre API-versioner, så indstillingen forbliver gyldig efter en opgradering.
:::

:::details Adgang nægtet til Docker-socket
Agenten skal køre som root for at læse `/var/run/docker.sock`. Kontrollér, at `--user 0:0` er i din `docker run`-kommando, eller `user: "0:0"` i Compose.
:::

:::details Værten vises som afbrudt
1. Kontrollér, at agenten kører: `docker ps --filter name=oneuptime-docker-agent`
2. Kig efter fejl i dens logs: `docker logs oneuptime-docker-agent 2>&1 | grep -i error`
3. Kontrollér `ONEUPTIME_URL` og `ONEUPTIME_INGESTION_KEY`: nøglen skal være en gyldig indtagelsesnøgle, som ikke er deaktiveret.
4. Kontrollér, at værten kan nå din OneUptime-URL over netværket.
:::

:::details Der vises ingen metrikker
1. Kontrollér, at Docker-socketen er monteret i agenten. Dens image har ingen shell, så kig fra en midlertidig container, der deler dens monteringer: `docker run --rm --volumes-from oneuptime-docker-agent alpine:3.19 ls -la /var/run/docker.sock`
2. Kig efter eksportfejl i dens logs: `docker logs oneuptime-docker-agent 2>&1 | tail -100`
3. Kontrollér, at indtagelsesnøglen er gyldig og ikke er udløbet.
:::

:::details Containerens CPU er en flad linje
En ældre agent sender receiveren `docker_stats`' eget CPU-tal. Siden collector 0.150.0 beregner receiveren det ud fra en enkelt statistikmåling: al den CPU, en container har brugt, siden den startede, divideret med al den CPU, værten har brugt, siden den bootede. Linjen bevæger sig knap og følger ikke belastningen, mens `container.cpu.usage.total` gør. [Opgradér agenten](#opgradering-af-agenten): fra sin anden måling sender den den CPU, hver container brugte i hvert interval på 30 sekunder. Målinger, der allerede er gemt, forbliver som de var.
:::

:::details Container Restart Loop udløses aldrig eller overser genstarter
En ældre agent sender ikke `container.restarts.increase`, genstarterne siden dens forrige måling af hver container, som skabelonen lægger sammen. [Opgradér agenten](#opgradering-af-agenten): fra dens anden måling af hver container tæller hver genstart. En monitor, der blev lavet ud fra skabelonen før opgraderingen, læser i stedet, hvor meget `container.restarts` voksede inden for hvert minut, og overser omkring halvdelen af en løkkes genstarter: slet den, og opret den igen ud fra skabelonen.
:::

:::details Metrikker ankommer, men ingen containerlogs
Dine containere bruger højst sandsynligt en anden logdriver end `json-file`. Kontrollér, hvilke filer agenten overvåger, og hvilken driver en container bruger:

```bash
docker logs oneuptime-docker-agent 2>&1 | grep -E "Started watching file|no files match"
docker inspect <container> --format '{{.HostConfig.LogConfig.Type}}'
```

Hvis agenten rapporterer `no files match the configured criteria`, så skift containerne til `json-file`, og genopret dem, som [Containerlogs kræver logdriveren json-file](#containerlogs-kræver-logdriveren-json-file) viser.
:::

:::details Logs ligger på en anden vært, eller værten hedder docker-host
Værtens navn kommer fra `DOCKER_HOST_NAME`. En agent, der startes uden det, rapporterer `docker-host`, så hver vært, der er sat op på den måde, ligner den samme; skifter du navnet senere, registrerer OneUptime en anden vært, som så indeholder de nye data. Sæt `DOCKER_HOST_NAME` til et navn for sig på hver vært, og genopret agenten. For at kontrollere det navn, agenten rapporterer:

```bash
docker inspect oneuptime-docker-agent --format '{{range .Config.Env}}{{println .}}{{end}}' | grep DOCKER_HOST_NAME
```
:::

## Næste trin

:::cards
- [Docker-monitor](/docs/monitor/docker-monitor): Advar ved containeres CPU, hukommelse og genstarter.
- [Databaser](/docs/telemetry/databases): Databasecontainere på værten findes og får deres egne sider.
- [Kubernetes-agent](/docs/telemetry/kubernetes-agent): Overvåg i stedet en Kubernetes-klynge.
- [OpenTelemetry-collector på værten](/docs/telemetry/host-otel-collector): Overvåg selve maskinen: CPU, diske, processer og logs.
:::
