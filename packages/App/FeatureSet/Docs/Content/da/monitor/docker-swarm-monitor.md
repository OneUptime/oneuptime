# Docker Swarm-monitor

En Docker Swarm-monitor overvåger containerne bag en Swarm-klynges tjenesteopgaver og giver dig besked, når en opgave genstarter, kører varm eller løber tør for hukommelse. Den læser de containermetrikker, som OneUptimes Docker Swarm-agent sender, så intet undersøges udefra: installér agenten, og opret derefter monitoren ud fra en skabelon eller din egen forespørgsel.

Fra version 0.161.3 af sine filer sender agenten også hvert minut swarmens egen tilstand, så en monitor kan overvåge selve noderne og tjenesterne: en node, der ikke er klar, eller en tjeneste, der kører færre replikaer, end den vil.

:::cards
- [Opret monitoren](#opret-en-docker-swarm-monitor): Seks trin i dashboardet.
- [Skabeloner](#færdige-advarselsskabeloner): Syv færdige advarsler, én hændelse pr. node, tjeneste eller opgave.
- [Metrikker](#indsamlede-metrikker): De containermetrikker, du kan advare på.
- [Filtre](#monitorindstillinger): Indsnævr en monitor til en tjeneste, en opgave eller et image.
:::

## Sådan virker det

OneUptimes Docker Swarm-agent kører på en managernode. Dens collector læser containerstatistik fra nodens Docker-dæmon hvert 30. sekund, stempler hver batch med klyngens navn, `docker.swarm.cluster.name`, og hver opgaves metrikker med dens tjeneste og node. En lille inventarpoller ved siden af læser klyngens noder, tjenester og opgaver fra Swarm-API'et hvert 5. minut. De første data registrerer klyngen i OneUptime.

Hvert minut læser polleren også fra manageren, om hver node er klar, og hvor mange replikaer hver tjeneste vil have og kører, og sender det som metrikker. Sådan hører **Node Not Ready** og **Service Replicas Mismatch** om en node eller en tjeneste i problemer inden for et minut eller to, ikke fem.

Collectoren ser kun containere på den node, den kører på. For at få metrikker fra hver node skal du køre collectoren på hver node med det samme `DOCKER_SWARM_CLUSTER_NAME`.

En Docker Swarm-monitor er knyttet til én klynge. Hvert minut kører den sin forespørgsel over klyngens containermetrikker og sammenligner resultatet med sine kriterier.

```mermaid title="Fra en Swarm-klynge til en hændelse"
flowchart TB
    subgraph cluster["Din Swarm-klynge"]
        direction LR
        manager["Agent på en manager"]
        others["Collectorer<br/>på andre noder"]
    end
    manager -->|"metrikker<br/>og inventar"| oneuptime["OneUptime"]
    others -->|"metrikker"| oneuptime
    oneuptime -->|"første data"| registered["Klynge registreret"]
    oneuptime --> monitor["Docker Swarm-monitor"]
    monitor -->|"hvert minut"| criteria{"Kriterier opfyldt?"}
    criteria -->|"ja"| incident["Hændelse<br/>eller advarsel"]
    criteria -->|"nej"| online["Monitor online"]
```

## Før du begynder

- **Installér Docker Swarm-agenten** på en managernode. [Vejledningen til Docker Swarm-agenten](/docs/telemetry/docker-swarm) dækker installation og opgradering samt kørsel af collectoren på de andre noder.
- **Kontrollér, at klyngen er registreret.** Den vises under **Produkter → Infrastruktur → Docker Swarm → Alle klynger**, navngivet efter agentens `DOCKER_SWARM_CLUSTER_NAME`, så snart dens første data ankommer.

## Opret en Docker Swarm-monitor

:::steps
### Start en ny monitor

Gå til **Monitorer**, og klik på **Opret monitor**.

### Vælg Docker Swarm

Klik under **Monitortype** på **Flere monitortyper**, og vælg **Docker Swarm** under **Infrastruktur**, eller skriv `swarm` i søgefeltet. Angiv et **Navn** – det bruges i titler på hændelser og advarsler – og klik på **Næste**.

### Vælg klyngen

Vælg klyngen i **Docker Swarm-klynge** under **Docker Swarm Monitor Configuration**. Hver klynge, der har sendt data, er på listen. Når du har valgt, viser en linje under feltet, om der kommer data. **Tilføj Docker Swarm-klynge** åbner opsætningstrin med dine nøgler udfyldt, som venter på de første data.

### Vælg, hvad der skal overvåges

En ny monitor starter med **Cluster Stopped Reporting** under **Hvad der skal advares om**. Sådan overvåger du noget andet:

- **Skift** – vælg en anden [skabelon](#færdige-advarselsskabeloner). Den angiver metrikken, aggregeringen, tidsintervallet og tærsklerne og erstatter kriterierne nedenfor med sine egne. Du kan stadig ændre **Tidsinterval**.
- **Custom Metric** (under **Flere felter**) – vælg én metrik i **Docker Swarm Metric**, og angiv derefter **Aggregering** og **Tidsinterval**. [Filtrene](#monitorindstillinger) indsnævrer den til bestemte opgaver.
- **Avanceret** (under **Flere felter**) – byg selv forespørgsler og formler under **Vælg metrikker**. Brug **Gruppér efter** `resource.container.name` for at bedømme hver opgave for sig.

### Kontrollér kriterierne

Åbn hvert kriterium under **Kriterier**, og kontrollér dets **Metrik**, **Aggregering**, **Betingelse** og **Tærskel**. En skabelon udfylder dem. Med **Custom Metric** eller **Avanceret** starter monitoren med [standardkriterierne](#standardkriterier), som kun bemærker, at metrikken ikke sender data, så angiv din egen tærskel.

### Opret monitoren

Klik på **Opret monitor**. OneUptime åbner monitorens side og evaluerer den hvert minut. Hændelser og advarsler, den åbner, vises også på klyngens sider **Hændelser** og **Advarsler**.
:::

> [!TIP]
> For at oprette flere skabeloner på én gang skal du åbne klyngen fra **Produkter → Infrastruktur → Docker Swarm** og gå til **Anbefalinger**. Vælg de skabeloner, du vil have, og hvem der skal kaldes, så opretter OneUptime én monitor pr. skabelon.

## Monitorindstillinger

| Felt | Fane | Hvad det gør |
| --- | --- | --- |
| **Docker Swarm-klynge** | Alle | Påkrævet. Afgrænser hver forespørgsel til `resource.docker.swarm.cluster.name`. En opgaves metrikker bærer `container.runtime=docker` ligesom en Docker-værts, og agenten stempler aldrig `host.name`, så monitoren filtrerer på ingen af dem. |
| **Tjenestenavn** | Custom Metric, Avanceret | Valgfri. Præcis match på `resource.docker.swarm.service.name`, tjenesten, som `docker service ls` navngiver den, f.eks. `web` (`<stack>_web` i en stack). |
| **Nodenavn** | Custom Metric, Avanceret | Valgfri. Præcis match på `resource.docker.swarm.node.name`, nodens værtsnavn, som `docker node ls` viser det, f.eks. `swarm-node-1`. Agenten på den node stempler det fra `DOCKER_SWARM_NODE_NAME`. |
| **Containernavn** | Custom Metric, Avanceret | Valgfri. Præcis match på `resource.container.name`. En opgaves container hedder `<service>.<slot>.<taskid>`, f.eks. `web.1.abc123`. |
| **Container-image** | Custom Metric, Avanceret | Valgfri. Matcher `resource.container.image.name` med eller uden det digest, Swarm fastlåser til imaget: `nginx:latest` matcher også `nginx:latest@sha256:…`, et digest, du skriver, udelades, og et navn uden tag betyder `:latest`. |
| **Docker Swarm Metric** | Custom Metric | Én metrik fra [kataloget](#indsamlede-metrikker). |
| **Aggregering** | Custom Metric | Hvordan metrikker kombineres: **Gennemsnit**, **Maksimum**, **Minimum**, **Sum** eller **Antal**. Starter ved metrikkens sædvanlige aggregering. |
| **Tidsinterval** | Alle | Det glidende vindue, forespørgslen læser, fra **Past 1 Minute** til **Past 365 Days**. En ny monitor starter ved **Past 1 Minute**; skabeloner angiver deres eget. |
| **Vælg metrikker** | Avanceret | Forespørgselsbyggeren: **Metrik**, **Aggreger efter**, **Filtrer efter attributter**, **Gruppér efter** samt **Tilføj metrik** og **Tilføj formel** til at kombinere forespørgsler. |

> [!NOTE]
> **Tjenestenavn** og **Nodenavn** kræver agentens filer fra version 0.161.2 og frem: ældre filer sender hverken tjenesten eller noden. [Opgradér agenten](/docs/telemetry/docker-swarm#opgradering-af-agenten) på hver node, den kører på.

## Færdige advarselsskabeloner

Listen **Hvad der skal advares om** tilbyder syv skabeloner. Hver bygger en komplet monitor: en forespørgsel, et kriterium, der udløses, og et, der gendanner. **Node Not Ready** grupperer sin forespørgsel pr. node, `resource.docker.swarm.node.name`, **Service Replicas Mismatch** pr. tjeneste, `resource.docker.swarm.service.name`, og opgaveskabelonerne pr. `resource.container.name`, så hver node, tjeneste eller opgave bedømmes for sig og får sin egen hændelse og sin egen advarsel, hvis grundårsag viser de berørte og deres værdier. Tærsklerne er udgangspunkter, du kan redigere.

Opgaveskabelonerne læser desuden kun Swarms opgaver: en container, der er startet på en anden måde på en node, deriblandt agentens egen, udelades. En **Custom Metric**- eller **Avanceret**-forespørgsel læser hver container, agenten rapporterer; filteret **Tjenestenavn** indsnævrer den til én tjenestes opgaver.

Medmindre tabellen siger andet, udløses et kriterium kun, når betingelsen gælder i hvert minut af dets vindue, og det genopretter 10 % forbi tærsklen, så en værdi, der svæver ved grænsen, ikke blafrer.

| Skabelon | Alvorlighed | Overvåger | Udløses, når | Genopretter, når |
| --- | --- | --- | --- | --- |
| Cluster Stopped Reporting | Kritisk | `container.memory.percent`, Count over alle containere i klyngen, seneste 10 minutter | Ingen data i hele vinduet | Data kommer igen |
| Node Not Ready | Kritisk | `docker.swarm.node.ready`, Min pr. `resource.docker.swarm.node.name`, seneste 5 minutter | Under 1 | Ved 1 |
| Service Replicas Mismatch | Advarsel | `docker.swarm.service.replicas.desired` − `docker.swarm.service.replicas.running` (begge Avg) pr. `resource.docker.swarm.service.name`, seneste 15 minutter | Over 0 | Ved eller under 0 |
| Task Down (Low Uptime) | Kritisk | `container.uptime`, Min pr. opgave, seneste 1 minut | En vilkårlig værdi er under 60 sekunder | Hver værdi er ved eller over 66 sekunder |
| High Task CPU Usage | Advarsel | `container.cpu.utilization`, Avg pr. opgave, seneste 5 minutter | Over 80 (% af én kerne) | Ved eller under 72 |
| High Task Memory Usage | Advarsel | `container.memory.percent`, Avg pr. opgave, seneste 5 minutter | Over 85 % | Ved eller under 76,5 % |
| High Task Process Count | Advarsel | `container.pids.count`, Max pr. opgave, seneste 5 minutter | Over 2000 | Ved eller under 1800 |

**Alvorlighed** er den etiket, vælgeren viser. Hændelsen og advarslen, som en skabelon opretter, starter på dit projekts mest alvorlige hændelses- og advarselsalvorlighed; ændr dem i kriterierne.

> [!NOTE]
> **Cluster Stopped Reporting** udløses, når der ikke kommer noget fra klyngen i ti minutter: noderne, der kører agenten, er nede, eller agenten er stoppet, har mistet sin rute til OneUptime eller har fået sit token tilbagekaldt. Den løser sig selv, når data kommer tilbage. Når data stopper, har de andre skabeloner intet at sammenligne og beholder deres seneste status, så det er denne skabelon, der giver dig besked. En node uden opgaver rapporterer stadig, fordi agenten selv kører som en container og rapporterer sine egne data.

> [!NOTE]
> **Task Down (Low Uptime)** udløses på én enkelt ung måling, fordi en genstart er en hændelse, ikke et niveau. Swarm giver en erstatningsopgave en ny container og dermed en ny serie, og derfor leder skabelonen efter en oppetid under et minut i stedet for et 0. En udrulning eller en opskalering udløser den også, og den ophører, så snart de nye opgaver har passeret et minuts oppetid. En opgave, der dør og ikke erstattes, sender intet, så den fanges ikke.

> [!NOTE]
> **Node Not Ready** og **Service Replicas Mismatch** læser de serier, agentens inventarpoller sender fra en manager, fra version 0.161.3 af dens filer. En ældre agent sender ingen af dem, så begge skabeloner har intet at læse og udløses aldrig: [opgradér agenten](/docs/telemetry/docker-swarm#opgradering-af-agenten); et tegn ved dens version på klyngens oversigt viser, når den er bagud. Service Replicas Mismatch venter femten minutter, så en rullende opdatering, der udskifter en tjenestes opgaver nogle få ad gangen, ikke tilkalder nogen. En job-tjeneste kører sine opgaver til ende, har ingen replikaer, der kan mangle, og udelades.

## Indsamlede metrikker

Agentens collector bruger OpenTelemetry-modtageren `docker_stats`, så metrikkerne er de almindelige containermetrikker, én serie pr. opgavecontainer. Der er ingen metrikker `docker_swarm_*`: noder, tjenester og opgaver holdes som inventar på klyngens sider **Tjenester**, **Opgaver**, **Noder** og relaterede sider.

Ved siden af dem sender agentens inventarpoller fra version 0.161.3 af dens filer hvert minut swarmens egen tilstand: de tre metrikker under [Swarm](#swarm).

### CPU

| Metrik | Enhed | Beskrivelse |
| --- | --- | --- |
| `container.cpu.utilization` | % | CPU, som en opgaves container brugte i hvert interval på 30 sekunder, hvor 100 % er én hel CPU-kerne. |

### Hukommelse

| Metrik | Enhed | Beskrivelse |
| --- | --- | --- |
| `container.memory.usage.total` | bytes | Hukommelse brugt af en opgaves container. |
| `container.memory.percent` | % | Brugt hukommelse som procentdel af containerens grænse, eller af nodens samlede hukommelse, når tjenesten ikke angiver nogen grænse. |

### Netværk

| Metrik | Enhed | Beskrivelse |
| --- | --- | --- |
| `container.network.io.usage.rx_bytes` | bytes | Bytes modtaget af en opgaves container. En tæller over hele levetiden. |
| `container.network.io.usage.tx_bytes` | bytes | Bytes sendt af en opgaves container. En tæller over hele levetiden. |

### Container

| Metrik | Enhed | Beskrivelse |
| --- | --- | --- |
| `container.pids.count` | antal | Opgaver i en tasks container: cgroup-pids-controlleren tæller både tråde og processer. En pludselig stigning kan betyde en fork-bombe eller en trådlækage. |
| `container.uptime` | sekunder | Hvor længe en opgaves container har kørt. En opgave, der planlægges om eller genstartes, starter en ny container på 0. |

Hver serie bærer containerens identitet som ressourceattributter: `resource.container.name` (`<service>.<slot>.<taskid>`), `resource.container.image.name`, `resource.docker.swarm.service.name`, `resource.docker.swarm.node.id`, `resource.docker.swarm.node.name` (når agenten kender nodens navn) og `resource.docker.swarm.cluster.name`.

### Swarm

| Metrik | Enhed | Beskrivelse |
| --- | --- | --- |
| `docker.swarm.node.ready` | — | Om en node er klar, som managerne ser den: 1, mens den er det, 0, mens den er nede, afbrudt eller ukendt. Én serie pr. node. |
| `docker.swarm.service.replicas.desired` | count | De opgaver, en replikeret eller global tjeneste vil have kørende: dens replikaer, eller for en global tjeneste de noder, den skal køre på. Én serie pr. tjeneste. |
| `docker.swarm.service.replicas.running` | count | Tjenestens opgaver, der kører. Under det ønskede antal mangler tjenesten replikaer. |

En nodes serie bærer `resource.docker.swarm.node.name`, `resource.docker.swarm.node.id` og `resource.docker.swarm.node.role`; en tjenestes bærer `resource.docker.swarm.service.name`, `resource.docker.swarm.service.mode` og, i en stack, `resource.docker.swarm.stack.namespace`. Begge bærer `resource.docker.swarm.cluster.name`.

## Overvågningskriterier

Et kriterium sammenligner en af monitorens forespørgsler eller formler med en tærskel. En Docker Swarm-monitors kriterier har ingen **Filtertype**: hver regel kontrollerer metrikværdien med disse felter.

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

## Fejlfinding

:::details Klyngen er ikke på listen Docker Swarm Cluster
Klynger registrerer sig selv ud fra agentens data. Kontrollér, at agenten kører på en managernode, at `DOCKER_SWARM_CLUSTER_NAME` er angivet, og at klyngen står under **Produkter → Infrastruktur → Docker Swarm → Alle klynger**. [Vejledningen til Docker Swarm-agenten](/docs/telemetry/docker-swarm) har de kontroller, du skal køre på noden.
:::

:::details Kun nogle opgaver har metrikker
Collectoren læser Docker-dæmonen på den node, den kører på, så den ser kun opgaverne på den node. Kør collectoren på hver node med det samme `DOCKER_SWARM_CLUSTER_NAME`.
:::

:::details En monitor filtreret efter tjeneste eller node finder ingen data
**Tjenestenavn** og **Nodenavn** matcher `resource.docker.swarm.service.name` og `resource.docker.swarm.node.name`, som agenten sender fra version 0.161.2 af sine filer og frem: [opgradér den](/docs/telemetry/docker-swarm#opgradering-af-agenten). Nodens navn kommer fra `DOCKER_SWARM_NODE_NAME` i hver nodes `.env`, som installationsscriptet skriver; på en node, der er sat op på en anden måde, skal du tilføje det der.
:::

:::details Hver opgave vises som én serie
Gruppér efter ressourceattributten `resource.container.name`, som skabelonerne gør. Det bare `container.name` matcher intet, så alle opgaver smelter sammen til én serie med et tomt navn.
:::

:::details Node Not Ready eller Service Replicas Mismatch udløses aldrig
Begge læser de serier, agentens inventarpoller sender fra version 0.161.3 af dens filer, og kun fra en manager: [opgradér agenten](/docs/telemetry/docker-swarm#opgradering-af-agenten), og kontrollér, at inventarpolleren kører på en manager (`docker node ls` skal lykkes der). Klyngens side **Metrikker** viser, om `docker.swarm.node.ready` ankommer.
:::

## Næste trin

:::cards
- [Docker Swarm-agent](/docs/telemetry/docker-swarm): Installér og opgradér den agent, denne monitor læser.
- [Docker-monitor](/docs/monitor/docker-monitor): Overvåg containerne på en enkelt Docker-vært.
- [Hændelser – Oversigt](/docs/incidents/index): Hvad der sker, efter at et kriterium har erklæret en hændelse.
- [Vagtplaner](/docs/on-call/schedules): Bestem, hvem der kaldes, når en opgave går i stykker.
:::
