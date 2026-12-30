# Docker Swarm-övervakning

En Docker Swarm-monitor övervakar containrarna bakom ett Swarm-klusters tjänsteuppgifter och säger till när en uppgift startar om, går varm eller får slut på minne. Den läser de containermätvärden som OneUptimes Docker Swarm-agent skickar, så ingenting undersöks utifrån: installera agenten och skapa sedan monitorn från en mall eller din egen fråga.

Från version 0.161.3 av sina filer skickar agenten också varje minut swarmens eget tillstånd, så att en monitor kan bevaka själva noderna och tjänsterna: en nod som inte är redo, eller en tjänst som kör färre repliker än den vill.

:::cards
- [Skapa monitorn](#skapa-en-docker-swarm-monitor): Sex steg i instrumentpanelen.
- [Mallar](#färdiga-larmmallar): Sju färdiga larm, en incident per nod, tjänst eller uppgift.
- [Mätvärden](#insamlade-mätvärden): De containermätvärden som du kan varna på.
- [Filter](#monitorinställningar): Begränsa en monitor till en tjänst, en uppgift eller en avbildning.
:::

## Så fungerar det

OneUptimes Docker Swarm-agent körs på en managernod. Dess insamlare läser containerstatistik från nodens Docker-daemon var 30:e sekund, stämplar varje omgång med klustrets namn, `docker.swarm.cluster.name`, och varje uppgifts mätvärden med dess tjänst och nod. En liten inventeringspoller bredvid läser klustrets noder, tjänster och uppgifter från Swarm-API:t var 5:e minut. De första data registrerar klustret i OneUptime.

Varje minut läser pollern också från managern om varje nod är redo och hur många repliker varje tjänst vill ha och kör, och skickar det som mätvärden. Så får **Node Not Ready** och **Service Replicas Mismatch** veta om en nod eller en tjänst som har problem inom en minut eller två, inte fem.

Insamlaren ser bara containrar på den nod den körs på. För mätvärden från varje nod kör du insamlaren på varje nod med samma `DOCKER_SWARM_CLUSTER_NAME`.

En Docker Swarm-monitor är knuten till ett kluster. Varje minut kör den sin fråga över klustrets containermätvärden och jämför resultatet med sina kriterier.

```mermaid title="Från ett Swarm-kluster till en incident"
flowchart TB
    subgraph cluster["Ditt Swarm-kluster"]
        direction LR
        manager["Agent på<br/>en manager"]
        others["Insamlare på<br/>andra noder"]
    end
    manager -->|"mått och<br/>inventering"| oneuptime["OneUptime"]
    others -->|"mått"| oneuptime
    oneuptime -->|"första data"| registered["Kluster<br/>registrerat"]
    oneuptime --> monitor["Docker<br/>Swarm-monitor"]
    monitor -->|"varje minut"| criteria{"Kriterier<br/>uppfyllda?"}
    criteria -->|"ja"| incident["Incident<br/>eller larm"]
    criteria -->|"nej"| online["Monitor online"]
```

## Innan du börjar

- **Installera Docker Swarm-agenten** på en managernod. [Guiden för Docker Swarm-agenten](/docs/telemetry/docker-swarm) beskriver installation och uppgradering, och hur du kör insamlaren på de andra noderna.
- **Kontrollera att klustret är registrerat.** Det visas under **Produkter → Infrastruktur → Docker Swarm → Alla kluster**, namngivet efter agentens `DOCKER_SWARM_CLUSTER_NAME`, så snart dess första data kommer.

## Skapa en Docker Swarm-monitor

:::steps
### Starta en ny monitor

Gå till **Monitorer** och klicka på **Skapa monitor**.

### Välj Docker Swarm

Klicka på **Fler monitortyper** under **Monitortyp** och välj **Docker Swarm** under **Infrastruktur**, eller skriv `swarm` i sökrutan. Ange ett **Namn** – det används i titlar på incidenter och larm – och klicka på **Nästa**.

### Välj klustret

Välj klustret i **Docker Swarm-kluster** under **Docker Swarm Monitor Configuration**. Varje kluster som har skickat data finns i listan. När du har valt visar en rad under fältet om data kommer in. **Lägg till Docker Swarm-kluster** öppnar installationssteg med dina nycklar ifyllda, som väntar tills data kommer in.

### Välj vad som ska övervakas

En ny monitor börjar med **Cluster Stopped Reporting** under **Vad som ska larmas om**. Så här övervakar du något annat:

- **Ändra** – välj en annan [mall](#färdiga-larmmallar). Den anger mätvärdet, aggregeringen, tidsintervallet och trösklarna och ersätter kriterierna nedan med sina egna. Du kan fortfarande ändra **Tidsintervall**.
- **Custom Metric** (under **Fler fält**) – välj ett mätvärde i **Docker Swarm Metric** och ange sedan **Aggregering** och **Tidsintervall**. [Filtren](#monitorinställningar) begränsar det till vissa uppgifter.
- **Avancerad** (under **Fler fält**) – bygg frågor och formler själv under **Välj mätvärden**. Använd **Gruppera efter** `resource.container.name` för att bedöma varje uppgift för sig.

### Kontrollera kriterierna

Öppna varje kriterium under **Kriterier** och kontrollera dess **Mätvärde**, **Aggregering**, **Villkor** och **Tröskel**. En mall fyller i dem. Med **Custom Metric** eller **Avancerad** börjar monitorn med [standardkriterierna](#standardkriterier), som bara märker att ett mätvärde inte skickar data, så ange din egen tröskel.

### Skapa monitorn

Klicka på **Skapa monitor**. OneUptime öppnar monitorns sida och utvärderar den varje minut. Incidenter och larm som den öppnar visas också på klustrets sidor **Incidenter** och **Larm**.
:::

> [!TIP]
> För att ställa in flera mallar på en gång öppnar du klustret från **Produkter → Infrastruktur → Docker Swarm** och går till **Rekommendationer**. Välj de mallar du vill ha och vem som ska larmas, så skapar OneUptime en monitor per mall.

## Monitorinställningar

| Fält | Flik | Vad det gör |
| --- | --- | --- |
| **Docker Swarm-kluster** | Alla | Krävs. Begränsar varje fråga till `resource.docker.swarm.cluster.name`. En uppgifts mätvärden bär `container.runtime=docker` precis som en Docker-värds gör, och agenten stämplar aldrig `host.name`, så monitorn filtrerar på ingetdera. |
| **Tjänstenamn** | Custom Metric, Avancerad | Valfritt. Exakt matchning mot `resource.docker.swarm.service.name`, tjänsten så som `docker service ls` namnger den, till exempel `web` (`<stack>_web` i en stack). |
| **Nodnamn** | Custom Metric, Avancerad | Valfritt. Exakt matchning mot `resource.docker.swarm.node.name`, nodens värdnamn så som `docker node ls` visar det, till exempel `swarm-node-1`. Agenten på den noden stämplar det från `DOCKER_SWARM_NODE_NAME`. |
| **Containernamn** | Custom Metric, Avancerad | Valfritt. Exakt matchning mot `resource.container.name`. En uppgifts container heter `<service>.<slot>.<taskid>`, till exempel `web.1.abc123`. |
| **Container-avbildning** | Custom Metric, Avancerad | Valfritt. Matchar `resource.container.image.name` med eller utan den digest som Swarm låser till avbildningen: `nginx:latest` matchar även `nginx:latest@sha256:…`, en digest som du skriver lämnas utanför, och ett namn utan tagg betyder `:latest`. |
| **Docker Swarm Metric** | Custom Metric | Ett mätvärde från [katalogen](#insamlade-mätvärden). |
| **Aggregering** | Custom Metric | Hur mätningar kombineras: **Genomsnitt**, **Maximum**, **Minimum**, **Summa** eller **Antal**. Börjar på mätvärdets vanliga aggregering. |
| **Tidsintervall** | Alla | Det glidande fönster som frågan läser, från **Past 1 Minute** till **Past 365 Days**. En ny monitor börjar på **Past 1 Minute**; mallar anger sitt eget. |
| **Välj mätvärden** | Avancerad | Frågebyggaren: **Mätvärde**, **Aggregera efter**, **Filtrera på attribut**, **Gruppera efter**, plus **Lägg till mätvärde** och **Lägg till formel** för att kombinera frågor. |

> [!NOTE]
> **Tjänstenamn** och **Nodnamn** kräver agentens filer från version 0.161.2 och framåt: äldre skickar varken tjänsten eller noden. [Uppgradera agenten](/docs/telemetry/docker-swarm#uppgradera-agenten) på varje nod som den körs på.

## Färdiga larmmallar

Listan **Vad som ska larmas om** erbjuder sju mallar. Var och en bygger en komplett monitor: en fråga, ett kriterium som utlöses och ett som återställer. **Node Not Ready** grupperar sin fråga per nod, `resource.docker.swarm.node.name`, **Service Replicas Mismatch** per tjänst, `resource.docker.swarm.service.name`, och uppgiftsmallarna per `resource.container.name`, så att varje nod, tjänst eller uppgift bedöms för sig och får en egen incident och ett eget larm, vars grundorsak listar de berörda och deras värden. Tröskelvärdena är utgångspunkter som du kan redigera.

Uppgiftsmallarna läser dessutom bara Swarms uppgifter: en container som startats på något annat sätt på en nod, agentens egen inräknad, lämnas utanför. En fråga via **Custom Metric** eller **Avancerad** läser varje container som agenten rapporterar; filtret **Tjänstenamn** begränsar den till en tjänsts uppgifter.

Om inte tabellen säger något annat utlöses ett kriterium bara när villkoret gäller varje minut i fönstret, och det återställs 10 % förbi tröskeln, så att ett värde som pendlar vid gränsen inte fladdrar.

| Mall | Allvarlighetsgrad | Övervakar | Utlöses när | Återställs när |
| --- | --- | --- | --- | --- |
| Cluster Stopped Reporting | Kritisk | `container.memory.percent`, Count över alla containrar i klustret, senaste 10 minuterna | Inga data under hela fönstret | Data kommer in igen |
| Node Not Ready | Kritisk | `docker.swarm.node.ready`, Min per `resource.docker.swarm.node.name`, senaste 5 minuterna | Under 1 | Vid 1 |
| Service Replicas Mismatch | Varning | `docker.swarm.service.replicas.desired` − `docker.swarm.service.replicas.running` (båda Avg) per `resource.docker.swarm.service.name`, senaste 15 minuterna | Över 0 | Vid eller under 0 |
| Task Down (Low Uptime) | Kritisk | `container.uptime`, Min per uppgift, senaste 1 minuten | Något värde är under 60 sekunder | Varje värde är vid eller över 66 sekunder |
| High Task CPU Usage | Varning | `container.cpu.utilization`, Avg per uppgift, senaste 5 minuterna | Över 80 (% av en kärna) | Vid eller under 72 |
| High Task Memory Usage | Varning | `container.memory.percent`, Avg per uppgift, senaste 5 minuterna | Över 85 % | Vid eller under 76,5 % |
| High Task Process Count | Varning | `container.pids.count`, Max per uppgift, senaste 5 minuterna | Över 2000 | Vid eller under 1800 |

**Allvarlighetsgrad** är etiketten som väljaren visar. Incidenten och larmet som en mall skapar börjar på projektets allvarligaste incident- och larmgrad; ändra dem i kriterierna.

> [!NOTE]
> **Cluster Stopped Reporting** utlöses när ingenting kommer från klustret på tio minuter: noderna som kör agenten är nere, eller agenten har stoppat, tappat sin väg till OneUptime eller fått sin token återkallad. Den återställs när data kommer tillbaka. När data upphör har de andra mallarna inget att jämföra och behåller sin senaste status, så det är den här mallen som säger till. En nod utan uppgifter rapporterar ändå, eftersom agenten själv körs som en container och rapporterar sina egna data.

> [!NOTE]
> **Task Down (Low Uptime)** utlöses på en enda ung mätning, eftersom en omstart är en händelse och inte en nivå. Swarm ger en ersättningsuppgift en ny container, och därmed en ny serie, vilket är varför mallen letar efter en drifttid under en minut i stället för en nolla. En driftsättning eller en uppskalning utlöser den också, och den upphör när de nya uppgifterna har passerat en minuts drifttid. En uppgift som dör och inte ersätts skickar ingenting, så den fångas inte.

> [!NOTE]
> **Node Not Ready** och **Service Replicas Mismatch** läser de serier som agentens inventeringspoller skickar från en manager, från version 0.161.3 av dess filer. En äldre agent skickar ingen av dem, så båda mallarna har inget att läsa och utlöses aldrig: [uppgradera agenten](/docs/telemetry/docker-swarm#uppgradera-agenten); ett tecken vid dess version i klustrets översikt visar när den ligger efter. Service Replicas Mismatch väntar i femton minuter, så att en rullande uppdatering, som byter ut en tjänsts uppgifter några i taget, inte larmar någon. En jobbtjänst kör sina uppgifter till slutet, har inga repliker som kan saknas och lämnas utanför.

## Insamlade mätvärden

Agentens insamlare använder OpenTelemetry-mottagaren `docker_stats`, så mätvärdena är de vanliga containermätvärdena, en serie per uppgiftscontainer. Det finns inga mätvärden `docker_swarm_*`: noder, tjänster och uppgifter följs som inventering, på klustrets sidor **Tjänster**, **Uppgifter**, **Noder** och relaterade sidor.

Bredvid dem skickar agentens inventeringspoller från version 0.161.3 av dess filer varje minut swarmens eget tillstånd: de tre mätvärdena under [Swarm](#swarm).

### CPU

| Mätvärde | Enhet | Beskrivning |
| --- | --- | --- |
| `container.cpu.utilization` | % | CPU som en uppgifts container använde under varje intervall på 30 sekunder, där 100 % är en hel CPU-kärna. |

### Minne

| Mätvärde | Enhet | Beskrivning |
| --- | --- | --- |
| `container.memory.usage.total` | byte | Minne som en uppgifts container använder. |
| `container.memory.percent` | % | Använt minne som procentandel av containerns gräns, eller av nodens totala minne när tjänsten inte anger någon gräns. |

### Nätverk

| Mätvärde | Enhet | Beskrivning |
| --- | --- | --- |
| `container.network.io.usage.rx_bytes` | byte | Byte som en uppgifts container tagit emot. En räknare över hela livstiden. |
| `container.network.io.usage.tx_bytes` | byte | Byte som en uppgifts container skickat. En räknare över hela livstiden. |

### Container

| Mätvärde | Enhet | Beskrivning |
| --- | --- | --- |
| `container.pids.count` | antal | Uppgifter i en tasks container: cgroup-pids-kontrollern räknar trådar såväl som processer. En plötslig ökning kan betyda en fork-bomb eller en trådläcka. |
| `container.uptime` | sekunder | Hur länge en uppgifts container har körts. En uppgift som schemaläggs om eller startas om börjar en ny container på 0. |

Varje serie bär containerns identitet som resursattribut: `resource.container.name` (`<service>.<slot>.<taskid>`), `resource.container.image.name`, `resource.docker.swarm.service.name`, `resource.docker.swarm.node.id`, `resource.docker.swarm.node.name` (när agenten känner till nodens namn) och `resource.docker.swarm.cluster.name`.

### Swarm

| Mätvärde | Enhet | Beskrivning |
| --- | --- | --- |
| `docker.swarm.node.ready` | — | Om en nod är redo, så som managers ser den: 1 medan den är det, 0 medan den är nere, frånkopplad eller okänd. En serie per nod. |
| `docker.swarm.service.replicas.desired` | count | De uppgifter som en replikerad eller global tjänst vill ha igång: dess repliker, eller för en global tjänst de noder den ska köras på. En serie per tjänst. |
| `docker.swarm.service.replicas.running` | count | Tjänstens uppgifter som körs. Under det önskade antalet saknar tjänsten repliker. |

En nods serie bär `resource.docker.swarm.node.name`, `resource.docker.swarm.node.id` och `resource.docker.swarm.node.role`; en tjänsts bär `resource.docker.swarm.service.name`, `resource.docker.swarm.service.mode` och, i en stack, `resource.docker.swarm.stack.namespace`. Båda bär `resource.docker.swarm.cluster.name`.

## Övervakningskriterier

Ett kriterium jämför en av monitorns frågor eller formler med en tröskel. En Docker Swarm-monitors kriterier har ingen **Filtertyp**: varje regel kontrollerar mätvärdet, med de här fälten.

| Fält | Vad det gör |
| --- | --- |
| **Mätvärde** | Frågan eller formeln som kontrolleras, efter dess variabelnamn. |
| **Aggregering** | Hur värdena i fönstret blir ett svar: **Genomsnitt**, **Summa**, **Maxvärde**, **Minvärde**, **Alla värden** (varje värde måste matcha, i hela fönstret) eller **Minst ett värde** (ett räcker). |
| **Villkor** | **Större än**, **Mindre än**, **Större än eller lika med**, **Mindre än eller lika med**, **Lika med** eller **Inte lika med** – eller ett avvikelsevillkor: **Onormalt hög**, **Onormalt låg** eller **Avvikande**. **Inga data** stämmer när frågan inte gav något i fönstret, och **Har data** när den gav något. **Väntas stiga över** och **Väntas sjunka under** matchar när mätvärdets trend i fönstret har passerat tröskeln vid slutet av **Tidshorisont**. |
| **Tröskel** | Värdet att jämföra med. En lista med enheter står bredvid när mätvärdet har en enhet. Visas inte för avvikelsevillkor. |
| **Känslighet** | Bara avvikelsevillkor. **Låg** (4σ), **Medel** (3σ, standard) eller **Hög** (2σ). |
| **Baslinjefönster** | Bara avvikelsevillkor. 14 dagar (standard), 28, 60 eller 90 dagars historik. |
| **Om ingen data** | Under **Fler fält**. Vad som händer när fönstret saknar mätningar: **Ignore** (standard), **Treat As Zero** eller **Utlösare**. |

Avvikelsevillkor jämför varje värde med samma timme i veckan i baslinjen. De stannar i ett "Learning"-läge och ger ingenting förrän baslinjefönstret innehåller tillräckligt med historik. Den här monitorn filtrerar sina frågor på attribut, så varje fråga, och varje serie i en grupperad fråga, jämförs med sin egen historik, så långt tillbaka som dina metriker sparas. Är det under två veckor stannar en summa, ett antal eller en fråga på ett histogram i det tillståndet för alltid, och allt annat jämförs med alla serier i metriken. En percentil av ett histogram stannar alltid i det tillståndet.

Varje kriterium anger också vad som ska hända när det matchar: ändra monitorns status, skapa ett larm eller deklarera en incident. Kriterierna kontrolleras uppifrån och ned, och det första som matchar avgör.

### Standardkriterier

En monitor som du inte bygger från en mall börjar med två kriterier:

| Ordning | Kriterium | Matchar när | Sedan |
| --- | --- | --- | --- |
| 1 | Kontrollera om _monitornamn_ är offline | Den första frågan har inga data under hela fönstret | Markerar monitorn som **Offline** och deklarerar incidenten "_monitornamn_ är offline", som löser sig själv när monitorn återhämtar sig. |
| 2 | Kontrollera om _monitornamn_ är online | Den första frågan har data | Markerar monitorn som **Fungerar**. |

> [!IMPORTANT]
> Ett värde på `0` är data, så ett mätvärde som ofta är noll, som omstarter eller fel, gör inte monitorn offline. För att larma på ett värde, börja från en mall eller lägg till ett kriterium med ett tröskelvärde. När inga data alls kommer och inget kriterium stämmer behåller monitorn sin status, och öppna incidenter förblir öppna: tystnad är ingen återhämtning. Detsamma gäller en enskild resurs som tystnar medan andra rapporterar, tills den rapporterar igen, arkiveras eller har varit tyst i 24 timmar. Tid då OneUptime självt inte tog emot data räknas aldrig som saknade data: en kontroll vars fönster innehåller sådan tid väntar i stället, som [När OneUptime inte tar emot data](/docs/monitor/when-oneuptime-is-not-receiving) förklarar.

## Felsökning

:::details Klustret finns inte i listan Docker Swarm Cluster
Kluster registrerar sig själva utifrån agentens data. Kontrollera att agenten körs på en managernod, att `DOCKER_SWARM_CLUSTER_NAME` är angivet och att klustret finns under **Produkter → Infrastruktur → Docker Swarm → Alla kluster**. [Guiden för Docker Swarm-agenten](/docs/telemetry/docker-swarm) har kontrollerna du kan köra på noden.
:::

:::details Bara vissa uppgifter har mätvärden
Insamlaren läser Docker-daemonen på den nod den körs på, så den ser bara uppgifterna på den noden. Kör insamlaren på varje nod med samma `DOCKER_SWARM_CLUSTER_NAME`.
:::

:::details En monitor filtrerad på tjänst eller nod hittar inga data
**Tjänstenamn** och **Nodnamn** matchar `resource.docker.swarm.service.name` och `resource.docker.swarm.node.name`, som agenten skickar från version 0.161.2 av sina filer och framåt: [uppgradera den](/docs/telemetry/docker-swarm#uppgradera-agenten). Nodens namn kommer från `DOCKER_SWARM_NODE_NAME` i varje nods `.env`, som installationsskriptet skriver; på en nod som har konfigurerats på annat sätt lägger du till det där.
:::

:::details Varje uppgift visas som en enda serie
Gruppera efter resursattributet `resource.container.name`, som mallarna gör. Det nakna `container.name` matchar ingenting, så alla uppgifter slås ihop till en serie med ett tomt namn.
:::

:::details Node Not Ready eller Service Replicas Mismatch utlöses aldrig
Båda läser de serier som agentens inventeringspoller skickar från version 0.161.3 av dess filer, och bara från en manager: [uppgradera agenten](/docs/telemetry/docker-swarm#uppgradera-agenten) och kontrollera att inventeringspollern körs på en manager (`docker node ls` måste lyckas där). Klustrets sida **Mätvärden** visar om `docker.swarm.node.ready` kommer in.
:::

## Nästa steg

:::cards
- [Docker Swarm-agent](/docs/telemetry/docker-swarm): Installera och uppgradera agenten som den här monitorn läser.
- [Docker-övervakning](/docs/monitor/docker-monitor): Övervaka containrarna på en enda Docker-värd.
- [Incidenter – Översikt](/docs/incidents/index): Vad som händer efter att ett kriterium har deklarerat en incident.
- [Jourscheman](/docs/on-call/schedules): Bestäm vem som larmas när en uppgift går sönder.
:::
