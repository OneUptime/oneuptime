# Docker-monitor

En Docker-monitor overvåger containerne på én Docker-vært og giver dig besked, når en container kører varm, løber tør for hukommelse eller sidder fast i en crash-løkke. Den læser de metrikker, som OneUptimes Docker-agent sender fra værten, så intet undersøges udefra: installér agenten, og opret derefter monitoren ud fra en skabelon eller din egen forespørgsel.

:::cards
- [Opret monitoren](#opret-en-docker-monitor): Seks trin i dashboardet.
- [Skabeloner](#færdige-advarselsskabeloner): Syv færdige advarsler, én hændelse pr. container.
- [Metrikker](#indsamlede-metrikker): Hvad agenten indsamler, og hvad hver metrik betyder.
- [Logs](#indsamlede-logs): Containerlogs og den logdriver, de kræver.
:::

## Sådan virker det

OneUptimes Docker-agent kører som en container på værten. Hvert 30. sekund læser den containerstatistik fra Docker Engine-API'et, følger containernes logfiler og sender begge dele til OneUptime over OTLP. De første data fra en vært registrerer den i OneUptime.

En Docker-monitor er knyttet til én vært. Hvert minut kører den sin forespørgsel over værtens containermetrikker og sammenligner resultatet med sine kriterier.

```mermaid title="Fra en Docker-vært til en hændelse"
flowchart TB
    subgraph host["Din Docker-vært"]
        direction LR
        containers["Containere"] --> agent["OneUptimes Docker-agent"]
    end
    agent -->|"metrikker og logs over OTLP"| oneuptime["OneUptime"]
    oneuptime -->|"første data"| registered["Docker-vært registreret"]
    oneuptime --> monitor["Docker-monitor"]
    monitor -->|"hvert minut"| criteria{"Kriterier opfyldt?"}
    criteria -->|"ja"| incident["Hændelse eller advarsel"]
    criteria -->|"nej"| online["Monitor online"]
```

## Før du begynder

- **Installér Docker-agenten** på værten. [Vejledningen til Docker-agenten](/docs/telemetry/docker-host) dækker installation, opgradering og kontrol.
- **Kontrollér, at værten er registreret.** Den vises under **Produkter → Infrastruktur → Docker → Alle værter**, navngivet efter agentens `DOCKER_HOST_NAME`, så snart dens første data ankommer.
- **Til containerlogs** skal containerne køre med Dockers logdriver `json-file`. Se [Krav til logdriveren](#krav-til-logdriveren).

## Opret en Docker-monitor

:::steps
### Start en ny monitor

Gå til **Monitorer**, og klik på **Opret monitor**.

### Vælg Docker-container

Klik under **Monitortype** på **Flere monitortyper**, og vælg **Docker-container** under **Infrastruktur**, eller skriv `docker` i søgefeltet. Angiv et **Navn** – det bruges i titler på hændelser og advarsler – og klik på **Næste**.

### Vælg værten

Vælg værten i **Docker-vært** under **Docker-monitor-konfiguration**. Hver vært, der har sendt data, er på listen. Når du har valgt, viser en linje under feltet, om der kommer data. **Tilføj Docker-vært** åbner opsætningstrin med dine nøgler udfyldt, som venter på de første data.

### Vælg, hvad der skal overvåges

En ny monitor starter med **Host Stopped Reporting** under **Hvad der skal advares om**. Sådan overvåger du noget andet:

- **Skift** – vælg en anden [skabelon](#færdige-advarselsskabeloner). Den angiver metrikken, aggregeringen, tidsintervallet og tærsklerne og erstatter kriterierne nedenfor med sine egne. Du kan stadig ændre **Tidsinterval**.
- **Custom Metric** (under **Flere felter**) – vælg én metrik i **Docker-metrik**, og angiv derefter **Aggregering** og **Tidsinterval**. **Containernavn** og **Container-image** indsnævrer den til bestemte containere.
- **Avanceret** (under **Flere felter**) – byg selv forespørgsler og formler under **Vælg metrikker**. Brug **Gruppér efter** `resource.container.name` for at bedømme hver container for sig.

### Kontrollér kriterierne

Åbn hvert kriterium under **Kriterier**, og kontrollér dets **Metrik**, **Aggregering**, **Betingelse** og **Tærskel**. En skabelon udfylder dem. Med **Custom Metric** eller **Avanceret** starter monitoren med [standardkriterierne](#standardkriterier), som kun bemærker, at metrikken ikke sender data, så angiv din egen tærskel.

### Opret monitoren

Klik på **Opret monitor**. OneUptime åbner monitorens side og evaluerer den hvert minut. Hændelser og advarsler, den åbner, vises også på værtens sider **Hændelser** og **Advarsler**.
:::

> [!TIP]
> For at oprette flere skabeloner på én gang skal du åbne værten fra **Produkter → Infrastruktur → Docker** og gå til **Anbefalinger**. Vælg de skabeloner, du vil have, og hvem der skal kaldes, så opretter OneUptime én monitor pr. skabelon.

## Monitorindstillinger

| Felt | Fane | Hvad det gør |
| --- | --- | --- |
| **Docker-vært** | Alle | Påkrævet. Afgrænser hver forespørgsel til værtens `resource.host.name`. OneUptime tilføjer også `resource.container.runtime = docker` til hver forespørgsel. |
| **Docker-metrik** | Custom Metric | Én metrik fra agentens katalog, grupperet som CPU, hukommelse, netværk, blok-I/O og container. |
| **Containernavn** | Custom Metric, Avanceret | Valgfri. Præcis match på `resource.container.name`, f.eks. `my-container`. |
| **Container-image** | Custom Metric, Avanceret | Valgfri. Præcis match på `resource.container.image.name`, f.eks. `nginx:latest`. |
| **Aggregering** | Custom Metric | Hvordan metrikker kombineres: **Gennemsnit**, **Maksimum**, **Minimum**, **Sum** eller **Antal**. Starter ved metrikkens sædvanlige aggregering. |
| **Tidsinterval** | Alle | Det glidende vindue, forespørgslen læser, fra **Past 1 Minute** til **Past 365 Days**. En ny monitor starter ved **Past 1 Minute**; skabeloner angiver deres eget. |
| **Vælg metrikker** | Avanceret | Forespørgselsbyggeren: **Metrik**, **Aggreger efter**, **Filtrer efter attributter**, **Gruppér efter** samt **Tilføj metrik** og **Tilføj formel** til at kombinere forespørgsler. |

## Færdige advarselsskabeloner

Listen under **Hvad der skal advares om** tilbyder syv skabeloner. Hver bygger en komplet monitor: en forespørgsel, et kriterium, der udløses, og et, der genopretter. Alle skabeloner undtagen **Host Stopped Reporting** grupperer deres forespørgsel efter `resource.container.name`, så hver container bedømmes for sig, én travl container ikke skjuler en anden, og hver container over tærsklen får sin egen hændelse og sin egen advarsel. Tærsklerne er udgangspunkter, du kan redigere.

Medmindre tabellen siger andet, udløses et kriterium kun, når betingelsen gælder i hvert minut af dets vindue, og det genopretter 10 % forbi tærsklen, så en værdi, der svæver ved grænsen, ikke blafrer.

| Skabelon | Alvorlighed | Overvåger | Udløses, når | Genopretter, når |
| --- | --- | --- | --- | --- |
| Host Stopped Reporting | Kritisk | `container.memory.percent`, Count over alle containere på værten, seneste 10 minutter | Ingen data i hele vinduet | Data kommer igen |
| High Container CPU Usage | Advarsel | `container.cpu.utilization`, Max pr. container, seneste 5 minutter | Over 80 (% af én kerne) | Ved eller under 72 |
| High Container Memory Usage | Advarsel | `container.memory.percent`, Max pr. container, seneste 5 minutter | Over 85 % | Ved eller under 76,5 % |
| Container Restart Loop | Kritisk | `container.restarts.increase`, Sum pr. container, seneste 15 minutter | Mere end 3 genstarter i vinduet (Sum) | 2,7 eller færre |
| Container CPU Throttling | Advarsel | Vækst i `container.cpu.throttling_data.throttled_time` i ms pr. container, seneste 5 minutter | Mere end 1000 ms i vinduet (Sum) | 900 ms eller mindre |
| High Container Process Count | Advarsel | `container.pids.count`, Max pr. container, seneste 5 minutter | Over 2000 | Ved eller under 1800 |
| Container Restarted (Low Uptime) | Kritisk | `container.uptime`, Min pr. container, seneste 1 minut | Under 120 sekunder | Mindst 132 sekunder |

**Alvorlighed** er den etiket, vælgeren viser. Hændelsen og advarslen, som en skabelon opretter, starter på dit projekts mest alvorlige hændelses- og advarselsalvorlighed; ændr dem i kriterierne.

> [!NOTE]
> **Host Stopped Reporting** udløses, når der ikke kommer noget fra værten i ti minutter: værten er nede, eller agenten er stoppet, har mistet sin rute til OneUptime eller har fået sit token tilbagekaldt. Den løser sig selv, når data kommer tilbage. Når data stopper, har de andre skabeloner intet at sammenligne og beholder deres seneste status, så det er denne skabelon, der giver dig besked. En vært uden andre containere rapporterer stadig, fordi agenten selv kører som en container og rapporterer sine egne data.

> [!NOTE]
> `container.cpu.utilization` er det tal, `docker stats` udskriver, i gennemsnit over agentens interval på 30 sekunder: 100 % er én hel CPU-kerne, ikke hele værten, så en container, der bruger to kerner, viser 200. På en vært med flere kerner er tærsklen på 80 et CPU-budget, ikke en andel af maskinen.

> [!NOTE]
> `container.memory.percent` dividerer med containerens hukommelsesgrænse, når der er sat en, og ellers med **værtens** samlede hukommelse. Kontrollér, om containeren blev startet med `--memory`, før du behandler en overskridelse som et nært forestående drab på grund af hukommelsesmangel.

> [!WARNING]
> `container.cpu.throttling_data.throttled_time` vokser kun, så **Container CPU Throttling** advarer på, hvor meget den voksede i vinduet: en Maksimum- og en Minimum-forespørgsel pr. minut, trukket fra hinanden af en formel og summeret. Ved agentens indsamling hvert 30. sekund ser det omkring halvdelen af den reelle drosling, og tærsklen tager allerede højde for det. Hvis du hæver agentens `collection_interval` til 60 sekunder eller mere, indeholder hvert minut én måling, og skabelonen holder op med at advare.

> [!NOTE]
> `container.restarts` vokser også kun, indtil en manuel genstart eller en genskabt container starter den forfra ved 0, så agenten sender også `container.restarts.increase` med hver måling: genstarterne siden dens forrige måling af containeren. **Container Restart Loop** lægger dem sammen, så den tæller hver genstart, uanset hvor langt der er mellem målingerne, og en manuel genstart tæller ikke med. Docker melder en container, den er ved at genstarte, som kørende, så agenten bliver ved med at måle en container i en genstartsløkke mellem dens kørsler. En ældre agent sender ikke `container.restarts.increase`: [opgradér den](/docs/telemetry/docker-host#opgradering-af-agenten) først. En monitor, der blev lavet ud fra skabelonen før det, læser, hvor meget `container.restarts` voksede inden for hvert minut, hvilket overser omkring halvdelen af en løkkes genstarter: slet den, og opret skabelonen igen.

> [!CAUTION]
> `container.uptime` findes kun for kørende containere. En container, der stopper og forbliver stoppet, sender ingen data, så **Container Restarted (Low Uptime)** fanger genstarter og nye udrulninger, ikke en permanent nedlukning. En container, der er beregnet til at køre i under to minutter, forbliver i advarselstilstand hele sin levetid. med en [API-monitor](/docs/monitor/api-monitor).

## Indsamlede metrikker

Agenten bruger OpenTelemetry-modtageren `docker_stats` mod Docker-socketten hvert 30. sekund. Hver containers metrikker bærer dens identitet som ressourceattributter: `resource.container.name`, `resource.container.image.name`, `resource.container.id`, `resource.container.runtime` (`docker`) og `resource.host.name`.

### CPU

| Metrik | Beskrivelse |
| --- | --- |
| `container.cpu.utilization` | CPU brugt i hvert interval på 30 sekunder, hvor 100 % er én hel CPU-kerne (kolonnen CPU% i `docker stats`). |
| `container.cpu.usage.total` | Brugt CPU-tid, siden containeren startede, i nanosekunder. En tæller over hele levetiden. |
| `container.cpu.throttling_data.throttled_time` | Nanosekunder, containeren er blevet droslet af sin CPU-grænse, siden den startede. En tæller over hele levetiden. |
| `container.cpu.throttling_data.throttled_periods` | Droslingsperioder, siden containeren startede. En tæller over hele levetiden. |

### Hukommelse

| Metrik | Beskrivelse |
| --- | --- |
| `container.memory.usage.total` | Hukommelse i brug, i bytes. |
| `container.memory.usage.limit` | Hukommelsesgrænse, i bytes. |
| `container.memory.percent` | Hukommelsesforbrug som procentdel af containerens grænse, eller af værtens samlede hukommelse, når containeren ikke har nogen grænse. |

### Netværk

| Metrik | Beskrivelse |
| --- | --- |
| `container.network.io.usage.rx_bytes` | Modtagne bytes. En tæller over hele levetiden. |
| `container.network.io.usage.tx_bytes` | Sendte bytes. En tæller over hele levetiden. |

### Blok-I/O

| Metrik | Beskrivelse |
| --- | --- |
| `container.blockio.io_service_bytes_recursive` | Bytes læst og skrevet på hver blokenhed, siden containeren startede, opdelt efter `operation` (`read`, `write`). En tæller over hele levetiden. Listen tilbyder den filtreret til læsninger og til skrivninger. |

### Container

| Metrik | Beskrivelse |
| --- | --- |
| `container.uptime` | Sekunder, siden containeren startede. Kun kørende containere rapporterer den. |
| `container.restarts` | Antal gange, containeren er genstartet, siden den blev oprettet. En tæller over hele levetiden. |
| `container.restarts.increase` | Genstarter siden agentens forrige måling af containeren, sendt med hver måling. Deres sum over et vindue er genstarterne i det, så advar på denne frem for på tælleren over hele levetiden. |
| `container.pids.count` | Opgaver i containeren. Cgroup'ens pids-controller tæller tråde lige så vel som processer. |

`container.cpu.throttling_data.throttled_periods` er ikke på listen **Docker-metrik**; forespørg den fra **Avanceret**.

## Overvågningskriterier

Et kriterium sammenligner en af monitorens forespørgsler eller formler med en tærskel. En Docker-monitors kriterier har ingen **Filtertype**: hver regel kontrollerer metrikværdien med disse felter.

| Felt | Hvad det gør |
| --- | --- |
| **Metrik** | Den forespørgsel eller formel, der kontrolleres, efter dens variabelnavn. |
| **Aggregering** | Hvordan værdierne i vinduet bliver til ét svar: **Gennemsnit**, **Sum**, **Maksimumværdi**, **Minimumværdi**, **Alle værdier** (hver værdi skal matche, i hele vinduet) eller **Vilkårlig værdi** (én er nok). |
| **Betingelse** | **Større end**, **Mindre end**, **Større end eller lig med**, **Mindre end eller lig med**, **Lig med** eller **Ikke lig med** – eller en anomalibetingelse: **Unormalt høj**, **Unormalt lav** eller **Unormal**. **Har ingen data** passer, når forespørgslen intet sendte i vinduet, og **Har data**, når den sendte noget. **Forventes at stige over** og **Forventes at falde under** matcher, når metrikkens tendens i vinduet er forbi tærsklen ved udgangen af **Tidshorisont**. |
| **Tærskel** | Den værdi, der sammenlignes med. En liste over enheder står ved siden af, når metrikken har en enhed. Vises ikke for anomalibetingelser. |
| **Følsomhed** | Kun anomalibetingelser. **Lav** (4σ), **Mellem** (3σ, standard) eller **Høj** (2σ). |
| **Baseline-vindue** | Kun anomalibetingelser. 14 dage (standard), 28, 60 eller 90 dages historik. |
| **Hvis ingen data** | Under **Flere felter**. Hvad der sker, når vinduet ikke har nogen målinger: **Ignore** (standard), **Treat As Zero** eller **Trigger**. |

Anomalibetingelser sammenligner hver værdi med samme time på ugen i baselinen. De forbliver i en "Learning"-tilstand og giver intet, før baseline-vinduet rummer nok historik. Denne monitor filtrerer sine forespørgsler efter attributter, så hver forespørgsel, og hver serie i en grupperet forespørgsel, sammenlignes med sin egen historik, så langt tilbage som dine metrikker gemmes. Er det under to uger, forbliver en sum, en optælling eller en forespørgsel på et histogram i den tilstand for altid, og alt andet sammenlignes med alle metrikkens serier. En percentil af et histogram forbliver altid i den tilstand.

Hvert kriterium siger også, hvad der skal ske, når det matcher: ændre monitorens status, oprette en advarsel eller erklære en hændelse. Kriterier kontrolleres fra top til bund, og det første, der matcher, afgør det.

### Standardkriterier

En monitor, som du ikke bygger ud fra en skabelon, starter med to kriterier:

| Rækkefølge | Kriterium | Matcher, når | Så |
| --- | --- | --- | --- |
| 1 | Tjek, om _monitornavn_ er offline | Den første forespørgsel har ingen data i hele vinduet | Markerer monitoren som **Offline** og erklærer hændelsen "_monitornavn_ er offline", som løser sig selv, når monitoren kommer sig. |
| 2 | Tjek, om _monitornavn_ er online | Den første forespørgsel har data | Markerer monitoren som **I drift**. |

> [!IMPORTANT]
> En værdi på `0` er data, så en metrik, der ofte er nul, som genstarter eller fejl, gør ikke monitoren offline. For at få en advarsel om en værdi skal du starte fra en skabelon eller tilføje et kriterium med en tærskel. Når der slet ikke kommer data, og intet kriterium passer, beholder monitoren sin status, og åbne hændelser forbliver åbne: stilhed er ikke en bedring. Det samme gælder én ressource, der bliver tavs, mens andre rapporterer, indtil den rapporterer igen, arkiveres eller har været tavs i 24 timer. Tid, hvor OneUptime selv ikke modtog data, tæller aldrig som manglende data: en kontrol, hvis vindue indeholder den, venter i stedet, som [Når OneUptime ikke modtager data](/docs/monitor/when-oneuptime-is-not-receiving) forklarer.

## Indsamlede logs

Agenten følger også hver containers fil `*-json.log` og sender hver linje som en OpenTelemetry-logpost med:

| Felt | Værdi |
| --- | --- |
| `resource.host.name` | Værten, fra `DOCKER_HOST_NAME`. |
| `resource.container.id` | Det fulde container-ID. |
| `resource.container.runtime` | Altid `docker`. |
| `attributes["log.iostream"]` | `stdout` eller `stderr`. |
| `severityText` / `severityNumber` | Læst fra det niveau, linjen nævner, hvor et niveau står i den (`[ERROR]`, `app.INFO:`, `{"level":"warn"}`, `level=error`); en undtagelses traceback er `ERROR`. En linje uden niveau er `INFO` på `stdout` og har ingen alvorlighed (Uspecificeret) på `stderr`. |
| `body` | Den linje, containeren skrev. Linjer, der starter med blanktegn eller en afsluttende parentes, som linjer i en stakspore, føjes til linjen før. |
| `time` | Docker-dæmonens tidsstempel for linjen. |

Logs vises på værtens side **Protokoller** og på hver containers side.

### Krav til logdriveren

Agenten kan kun læse logs fra containere, der bruger Dockers logdriver `json-file`. Det er Dockers standard, men en container eller hele dæmonen kan bruge en anden:

| Driver | Hvad agenten ser |
| --- | --- |
| `json-file` | Hver linje. |
| `local` | Intet: filen er binær, og agenten kan ikke fortolke den. |
| `journald`, `syslog`, `fluentd`, `gelf`, `awslogs`, `splunk`, … | Intet: logsene sendes et andet sted hen, så der er ingen fil at følge. |
| `none` | Intet: logsene kasseres. |

Kontrollér en containers driver og dæmonens standard:

```bash
docker inspect <container> --format '{{.HostConfig.LogConfig.Type}}'
docker info --format '{{.LoggingDriver}}'
```

Skift til `json-file`. Docker fastlægger en containers logdriver, når containeren oprettes, så genopret hver container efter ændringen – en genstart beholder den gamle driver.

:::tabs
@tab Docker Compose
Angiv driveren på hver tjeneste, med rotation:

```yaml title="docker-compose.yml"
services:
  my-app:
    image: my-app:latest
    logging:
      driver: "json-file"
      options:
        max-size: "100m"
        max-file: "5"
```

Genopret derefter tjenesten:

```bash
docker compose up -d --force-recreate <service>
```
@tab Docker-dæmon
Gør `json-file` til standard for hver container, der oprettes fremover:

```json title="/etc/docker/daemon.json"
{
  "log-driver": "json-file",
  "log-opts": {
    "max-size": "100m",
    "max-file": "5"
  }
}
```

Genstart Docker-dæmonen, og fjern og genopret derefter hver container:

```bash
docker rm -f <container>
docker run ... <image>
```
:::

## Fejlfinding

:::details Værten er ikke på listen Docker-vært
Værter registrerer sig selv ud fra agentens data. Kontrollér, at agentcontaineren kører, og at værten står under **Produkter → Infrastruktur → Docker → Alle værter**. [Vejledningen til Docker-agenten](/docs/telemetry/docker-host) har de kontroller, du skal køre på værten.
:::

:::details Metrikker ankommer, men siden Protokoller er tom
Containerne bruger næsten helt sikkert ikke logdriveren `json-file`. Kontrollér dem med kommandoerne i [Krav til logdriveren](#krav-til-logdriveren), skift de containere, hvis logs du vil have, og genopret dem.
:::

:::details Agenten logger "no files match the configured criteria"
Agenten leder efter `/var/lib/docker/containers/*/*-json.log` og fandt intet. Enten bruger ingen container på værten `json-file`, eller agentens montering af `/var/lib/docker/containers` (`-v /var/lib/docker/containers:/var/lib/docker/containers:ro`) mangler eller er tom, eller agenten kører på Docker Desktop til macOS, hvis containerfiler ligger inde i dens Linux-VM.
:::

:::details Data ankommer under det forkerte værtsnavn
OneUptime identificerer en vært ud fra `resource.host.name`, som agenten tager fra `DOCKER_HOST_NAME`. Ændrer du `DOCKER_HOST_NAME` efter de første data, opstår der en ny vært i stedet for at omdøbe den første, og en monitor forbliver knyttet til det navn, den blev oprettet med.
:::

:::details En CPU-advarsel udløses aldrig
Gruppér forespørgslen efter `resource.container.name`, og aggregér med **Maksimum**, som skabelonen **High Container CPU Usage** gør. Et gennemsnit over alle containere på en travl vært trækkes ned af de inaktive. Husk, at 100 % betyder én hel kerne, så en container, der må bruge flere kerner, har brug for en højere tærskel. Er en containers CPU en flad linje uanset belastningen, kører værten en ældre agent: [opgradér den](/docs/telemetry/docker-host#opgradering-af-agenten).
:::

:::details Skabelonen for drosling holdt op med at advare
Den måler, hvor meget `container.cpu.throttling_data.throttled_time` voksede mellem to målinger i samme minut. Hvis agentens `collection_interval` er 60 sekunder eller mere, indeholder hvert minut én måling, væksten viser altid 0, og skabelonen udløses aldrig. Behold agentens standard på 30 sekunder.
:::

:::details Skabelonen for genstartsløkker udløses aldrig eller overser genstarter
Den læser `container.restarts.increase`, som en ældre agent ikke sender: [opgradér agenten](/docs/telemetry/docker-host#opgradering-af-agenten). En monitor, der blev lavet ud fra skabelonen før det, læser, hvor meget `container.restarts` voksede mellem to målinger i samme minut, og overser genstarterne mellem to minutters målinger: slet den, og opret skabelonen igen.
:::

## Næste trin

:::cards
- [Docker-agent](/docs/telemetry/docker-host): Installér, opgradér og fejlfind den agent, denne monitor læser.
- [Podman-monitor](/docs/monitor/podman-monitor): Den samme monitor til Podman-værter.
- [Docker Swarm-monitor](/docs/monitor/docker-swarm-monitor): Overvåg opgaverne i en Swarm-klynge.
- [Hændelser – Oversigt](/docs/incidents/index): Hvad der sker, efter at et kriterium har erklæret en hændelse.
:::
