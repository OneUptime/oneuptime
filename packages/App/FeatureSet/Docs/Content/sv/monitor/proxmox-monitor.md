# Proxmox-övervakning

En Proxmox-monitor övervakar ett Proxmox VE-kluster – dess noder, VM:ar och LXC-containrar, lagring, HA-tillstånd, täckning av säkerhetskopieringsjobb och lagringsreplikering – och säger till när en nod går offline, en gäst stannar eller lagringen fylls. Den läser mätvärdena `pve_*` som OneUptimes Proxmox-agent samlar in, så ingenting undersöks utifrån.

:::cards
- [Skapa monitorn](#skapa-en-proxmox-monitor): Sex steg i instrumentpanelen.
- [Mallar](#färdiga-larmmallar): Femton färdiga larm, en incident per nod, gäst eller volym, och två på Proxmox VE:s egna aviseringar.
- [Resursidentitet](#resursidentitet): Så riktar du in dig på en nod, gäst eller lagringsvolym.
- [Mätvärden](#insamlade-mätvärden): Varje serie `pve_*` som monitorn kan varna på.
:::

## Så fungerar det

OneUptimes Proxmox-agent körs på en maskin som når Proxmox VE-API:t. Var 30:e sekund hämtar den data från klusterinsamlarna i prometheus-pve-exporter en gång och från nodinsamlarna en gång för varje nod, märker varje serie med resursen den beskriver och skickar mätvärdena till OneUptime över OTLP, stämplade med klustrets namn, `proxmox.cluster.name`. De första data registrerar klustret. Proxmox VE 9 och senare kan i stället pusha mätvärden själv, utan att något installeras; se [den inbyggda pushen](#den-inbyggda-pushen-i-proxmox-ve).

En Proxmox-monitor är knuten till ett kluster. Varje minut kör den sin fråga över klustrets mätvärden och jämför resultatet med sina kriterier.

```mermaid title="Från ett Proxmox-kluster till en incident"
flowchart TB
    subgraph site["Ditt nätverk"]
        direction LR
        pve["Proxmox VE-API"] --> agent["OneUptimes<br/>Proxmox-agent"]
    end
    agent -->|"pve-mått<br/>över OTLP"| oneuptime["OneUptime"]
    native["Inbyggd push i<br/>Proxmox VE 9"] -.->|"alternativ"| oneuptime
    oneuptime -->|"första data"| registered["Kluster registrerat"]
    oneuptime --> monitor["Proxmox-monitor"]
    monitor -->|"varje minut"| criteria{"Kriterier uppfyllda?"}
    criteria -->|"ja"| incident["Incident eller larm"]
    criteria -->|"nej"| online["Monitor online"]
```

## Innan du börjar

- **Installera Proxmox-agenten** där den når Proxmox VE-API:t, med en skrivskyddad API-token. [Guiden för Proxmox-agenten](/docs/telemetry/proxmox) beskriver token, installationen och den inbyggda pushen.
- **Kontrollera att klustret är registrerat.** Det visas under **Produkter → Infrastruktur → Proxmox → Alla kluster**, namngivet efter agentens `PROXMOX_CLUSTER_NAME`, ungefär en minut efter den första insamlingen.

## Skapa en Proxmox-monitor

:::steps
### Starta en ny monitor

Gå till **Monitorer** och klicka på **Skapa monitor**.

### Välj Proxmox

Klicka på **Fler monitortyper** under **Monitortyp** och välj **Proxmox** under **Infrastruktur**, eller skriv `proxmox` i sökrutan. Ange ett **Namn** – det används i titlar på incidenter och larm – och klicka på **Nästa**.

### Välj klustret

Välj klustret i **Proxmox-kluster** under **Proxmox Monitor Configuration**. Varje kluster som har skickat data finns i listan. När du har valt visar en rad under fältet om data kommer in. **Lägg till Proxmox-kluster** öppnar installationssteg med dina nycklar ifyllda, som väntar tills data kommer in.

### Välj vad som ska övervakas

En ny monitor börjar med **Cluster Stopped Reporting** under **Vad som ska larmas om**. Så här övervakar du något annat:

- **Ändra** – välj en annan [mall](#färdiga-larmmallar). Den anger mätvärdena, filtren, aggregeringen, tidsintervallet och trösklarna och ersätter kriterierna nedan med sina egna. Du kan fortfarande ändra **Tidsintervall**.
- **Custom Metric** (under **Fler fält**) – välj ett mätvärde i **Proxmox Metric** och ange sedan **Aggregering** och **Tidsintervall**. [Filtren](#monitorinställningar) begränsar det till en typ av resurs eller till en resurs.
- **Avancerad** (under **Fler fält**) – bygg frågor och formler själv under **Välj mätvärden**, till exempel en minnesprocent från `pve_memory_usage_bytes / pve_memory_size_bytes`. Använd **Gruppera efter** `id` för att bedöma varje resurs för sig.

### Kontrollera kriterierna

Öppna varje kriterium under **Kriterier** och kontrollera dess **Mätvärde**, **Aggregering**, **Villkor** och **Tröskel**. En mall fyller i dem. Med **Custom Metric** eller **Avancerad** börjar monitorn med [standardkriterierna](#standardkriterier), som bara märker att ett mätvärde inte skickar data, så ange din egen tröskel.

### Skapa monitorn

Klicka på **Skapa monitor**. OneUptime öppnar monitorns sida och utvärderar den varje minut. Incidenter och larm som den öppnar visas också på klustrets sidor **Incidenter** och **Larm**.
:::

> [!TIP]
> För att ställa in flera mallar på en gång öppnar du klustret från **Produkter → Infrastruktur → Proxmox** och går till **Rekommendationer**. Välj de mallar du vill ha och vem som ska larmas, så skapar OneUptime en monitor per mall.

## Monitorinställningar

| Fält | Flik | Vad det gör |
| --- | --- | --- |
| **Proxmox-kluster** | Alla | Krävs. Begränsar varje fråga till `resource.proxmox.cluster.name`. |
| **Resursomfattning** | Custom Metric, Avancerad | Valfritt. **Nod**, **Guest (VM / container)**, **Lagring** eller **Kluster** – en exakt matchning mot `pve.scope`. |
| **PVE ID** | Custom Metric, Avancerad | Valfritt. Exakt matchning mot `pve.id`: ett nodnamn (`pve1`), ett VMID (`100`) eller `<node>/<storage>` (`pve1/local`). Kombinera det med en omfattning för att rikta in dig på en resurs. |
| **Nodnamn** | Custom Metric, Avancerad | Valfritt. Bara en nods egna serier (`pve.scope = node` och `pve.id`). Det kan inte välja gästerna eller lagringen på den noden. |
| **Guest ID** | Custom Metric, Avancerad | Valfritt. Exakt matchning mot den råa etiketten `id`, till exempel `qemu/100` eller `lxc/101`. När det är angivet ignoreras de andra filtren. |
| **Proxmox Metric** | Custom Metric | Ett mätvärde från [katalogen](#insamlade-mätvärden). |
| **Aggregering** | Custom Metric | Hur mätningar kombineras: **Genomsnitt**, **Maximum**, **Minimum**, **Summa** eller **Antal**. Börjar på mätvärdets vanliga aggregering. |
| **Tidsintervall** | Alla | Det glidande fönster som frågan läser, från **Past 1 Minute** till **Past 365 Days**. En ny monitor börjar på **Past 1 Minute**; mallar anger sitt eget. |
| **Välj mätvärden** | Avancerad | Frågebyggaren: **Mätvärde**, **Aggregera efter**, **Filtrera på attribut**, **Gruppera efter**, plus **Lägg till mätvärde** och **Lägg till formel** för att kombinera frågor. |

## Resursidentitet

Varje serie bär en datapunktsetikett `id` som namnger den Proxmox-resurs den hör till:

| Värde för `id` | Resurs |
| --- | --- |
| `node/<name>` | En klusternod, till exempel `node/pve1`. |
| `qemu/<vmid>` | En virtuell QEMU-maskin, till exempel `qemu/100`. |
| `lxc/<vmid>` | En LXC-container, till exempel `lxc/101`. |
| `storage/<node>/<storage>` | En lagringsvolym på en nod, till exempel `storage/pve1/local`. |

Ett undantag: replikeringsserier (`pve_replication_*`) bär replikerings-**jobbets** id i `id` (till exempel `100-0`). Klustrets egna serier, som kvorum (`pve_up`) och `pve_not_backed_up_total`, bär `cluster/<name>`.

Filter matchar på likhet, inte på ett prefix, så agenten delar också upp `id` i tre attribut som du kan filtrera på. Mallarna bygger på dem:

| Attribut | Värden | För `qemu/100` |
| --- | --- | --- |
| `pve.scope` | `node`, `guest`, `storage`, `cluster` (`qemu` och `lxc` är båda `guest`) | `guest` |
| `pve.type` | `node`, `qemu`, `lxc`, `storage` | `qemu` |
| `pve.id` | Allt efter det första `/` i `id` (`pve1`, `100`, `pve1/local`) | `100` |

Filtrera på `pve.scope` eller `pve.type` för en typ av resurs, på `pve.id` eller `id` för en resurs, och gruppera efter `id` för att bedöma varje resurs för sig.

## Färdiga larmmallar

Listan under **Vad som ska larmas om** erbjuder 15 mallar. Varje mall bygger en komplett monitor – frågor, attributfilter, en gruppering, ett kriterium som utlöses och ett som återställer. De flesta grupperar efter `id`, så att varje nod, gäst, volym eller jobb får en egen incident och ett eget larm. Trösklarna är utgångspunkter som du kan redigera.

Mallarna läser de senaste 5 minuterna om inte tabellen säger något annat. Ett kriterium utlöses bara när villkoret gäller varje minut i fönstret, och ett tröskelkriterium återställs 10 % förbi sin tröskel, så att ett värde som pendlar vid gränsen inte fladdrar.

| Mall | Allvarlighetsgrad | Övervakar | Utlöses när | Återställs när |
| --- | --- | --- | --- | --- |
| Cluster Stopped Reporting | Kritisk | `pve_up`, Count över hela klustret, senaste 10 minuterna | Inga data under hela fönstret | Data kommer in igen |
| Node Offline | Kritisk | `pve_up` för `pve.scope = node`, Min per `id` | Under 1 | Vid 1 |
| Guest Down | Varning | `pve_up` och `pve_onboot_status` för `pve.scope = guest`, Min per `id` | `pve_up` är under 1 medan `pve_onboot_status` är 1 | `pve_up` är tillbaka på 1, eller start vid uppstart är avstängd |
| Cluster Quorum at Risk | Kritisk | `pve_up` ÷ `pve_node_info` × 100 för `pve.scope = node` (båda Summa): andelen noder som är online | 50 % eller mindre | Över 55 % |
| Node Restarted | Varning | `pve_uptime_seconds` och `pve_up` för `pve.scope = node`, Min per `id` | `pve_uptime_seconds` är under 900 (15 minuter) medan `pve_up` är 1 | `pve_uptime_seconds` är på 990 eller mer, eller `pve_up` är 0 |
| High Node CPU Usage | Varning | `pve_cpu_usage_ratio` för `pve.scope = node`, Avg per `id` | Över 0,9 (90 % av nodens kärnor) | Vid eller under 0,81 |
| High Node Memory Usage | Varning | `pve_memory_usage_bytes` ÷ `pve_memory_size_bytes` × 100 för `pve.scope = node`, per `id` | Över 85 % | Vid eller under 76,5 % |
| High Guest CPU Usage | Varning | `pve_cpu_usage_ratio` för `pve.scope = guest`, Avg per `id`, senaste 15 minuterna | Över 0,95 (95 % av dess vCPU:er) under alla 15 minuter | Vid eller under 0,855 |
| Storage Unavailable | Kritisk | `pve_up` för `pve.scope = storage`, Min per `id` | Under 1 | Vid 1 |
| Storage Near Full | Varning | `pve_disk_usage_bytes` ÷ `pve_disk_size_bytes` × 100 för `pve.scope = storage`, per `id` | Över 85 % | Vid eller under 76,5 % |
| Container Root Disk Near Full | Varning | Samma diskkvot för `pve.type = lxc`, per `id` | Över 90 % | Vid eller under 81 % |
| HA Resource in Error State | Kritisk | `pve_ha_state` för `state = error`, Max per `id` | Över 0 | Vid 0 |
| Guest Not Backed Up | Varning | `pve_not_backed_up_total`, Max (en klusteromfattande serie) | Över 0 | Vid 0 |
| Backup Running Too Long | Varning | `pve_lock_state` för `pve.scope = guest` och `state = backup`, Min per `id`, senaste 6 timmarna | Över 0 | Vid 0 |
| Replication Failing | Kritisk | `pve_replication_failed_syncs`, Max per `id` (jobbets id) | Över 0 | Vid 0 |

**Allvarlighetsgrad** är etiketten som väljaren visar. Incidenten och larmet som en mall skapar börjar på projektets allvarligaste incident- och larmgrad; ändra dem i kriterierna.

- **Cluster Stopped Reporting** utlöses när ingenting kommer från klustret på tio minuter: Proxmox-agenten eller dess pve-exporter har stoppat, tappat sin väg till OneUptime eller fått sin token återkallad, Proxmox-API:t har slutat svara den, eller varje nod i en inbyggd push har tystnat. Den återställs när data kommer tillbaka. När data upphör har de andra mallarna inget att jämföra och behåller sin senaste status, så det är den här mallen som säger till.
- **Mallarna för nedtid använder Minimum**, så att en enda insamling där resursen var nere utlöser dem i stället för att döljas av insamlingar där den var igång.
- **Guest Down** tittar bara på gäster som är inställda på att starta vid uppstart: stoppar du en av dem med avsikt larmar den ändå, så stäng först av dess start vid uppstart.
- **Cluster Quorum at Risk** räknar de noder som är online. pve-exporter rapporterar också själva kvorumet, som `pve_up` för `cluster/<name>`: 1 medan klustret har kvorum.
- **Node Restarted** utlöses för en nod som är uppe men har varit igång i mindre än 15 minuter: den har startats om, eller den kraschade och kom tillbaka. Den återställs när noden har varit uppe i 16,5 minuter, 10 % förbi tröskeln; en nod som är nere utlöser **Node Offline** i stället.
- **High Guest CPU Usage** ligger högre och reagerar långsammare än nodmallen: en gäst är tänkt att använda sina vCPU:er, så bara en som aldrig går ned igen larmar någon.
- **Kvotformler** tar **Summa** av båda sidor. Båda kommer från samma insamling, så resultatet är en äkta procentsats.
- **Container Root Disk Near Full** utelämnar QEMU-VM:ar: deras diskanvändning visar 0 utan QEMU-gästagenten.
- **Storage Unavailable** utlöses när en lagring som Proxmox VE listar för en nod slutar vara tillgänglig: en utdelning som inte går att montera, en Proxmox Backup Server som inte går att nå, en pool som är borta. Gäster med diskar på den hänger sig eller startar inte, och säkerhetskopior dit misslyckas.
- **Guest Not Backed Up** täcker bara medlemskap i säkerhetskopieringsjobb. pve-exporter säger inte om säkerhetskopior kördes eller lyckades; gruppera `pve_not_backed_up_info` efter `id` för att lista gästerna.
- **Backup Running Too Long** utlöses när en VM eller container är låst av en säkerhetskopiering i varje insamling under sex timmar: en säkerhetskopiering som har hängt sig, eller ett mål som är för långsamt för gästen. Så länge låset finns kvar kan gästen varken migreras, få en ögonblicksbild eller säkerhetskopieras igen.
- **Inaktuell replikering** (nu minus den senaste synkroniseringen) går inte att varna på, eftersom kriterier inte kan räkna med klockan. Klustrets sida **Översikt** visar den; varna i stället med **Replication Failing**.

### Larm på Proxmox VE:s aviseringar

Ytterligare två larm läser Proxmox VE:s egna aviseringar, som klustret skickar som loggar när du [skickar dem till OneUptime](/docs/telemetry/proxmox#skicka-proxmox-ves-aviseringar). De är loggmonitorer som erbjuds på klustrets sida **Rekommendationer**, och de fungerar både med agenten och med den inbyggda pushen.

| Mall | Allvarlighetsgrad | Övervakar | Utlöses när | Återställs när |
| --- | --- | --- | --- | --- |
| Backup Job Failed | Varning | Aviseringsloggar med `pve.notification.type = vzdump` och `pve.notification.severity = error`, per nod och jobb, senaste 60 minuterna | Ett säkerhetskopieringsjobb rapporterar ett fel | Samma jobbs nästa körning lyckas |
| Node Fenced | Kritisk | Aviseringsloggar med `pve.notification.type = fencing`, per nod, senaste 30 minuterna | Proxmox VE isolerar en nod (fencing) | Den noden isoleras inte igen på 30 minuter |

Varje nod och varje säkerhetskopieringsjobb får en egen incident och ett eget larm. Larmet för ett misslyckat säkerhetskopieringsjobb förblir öppet tills en senare körning av samma jobb lyckas, hur lång tid det än tar.

### Den inbyggda pushen i Proxmox VE

Proxmox VE 9 och senare kan pusha mätvärden via sin inbyggda OpenTelemetry-mätvärdesserver, utan att något installeras – se [guiden för Proxmox-agenten](/docs/telemetry/proxmox). OneUptime gör om pushen till samma serier `pve_*`, så katalogen och mallarna för CPU, minne och lagring fungerar med den.

**Node Offline** och **Cluster Quorum at Risk** fungerar också: varje nod pushar bara sin egen status, så en nod som slutar rapportera rapporteras som nere (`pve_up` = 0) av de noder som fortfarande lever – se [När en nod slutar rapportera](/docs/telemetry/proxmox#när-en-nod-slutar-rapportera). **Guest Down**, **HA Resource in Error State**, **Guest Not Backed Up**, **Backup Running Too Long** och **Replication Failing** behöver data som bara agenten samlar in. De två [larmen på aviseringar](#larm-på-proxmox-ves-aviseringar) fungerar också med den: Proxmox VE skickar sina aviseringar själv.

## Insamlade mätvärden

Agenten hämtar data från prometheus-pve-exporter var 30:e sekund: klusterinsamlarna en gång, på `PVE_HOST`, och nodinsamlarna en gång för varje nod i `PVE_NODES`, eftersom de bara läser den nod som exportern frågar. Nodinsamlarna är `config` (start vid uppstart) och `replication`; exporterns insamlare `backup-info` (kluster) och `replication` är båda påslagna som standard.

### Tillgänglighet

| Mätvärde | Enhet | Beskrivning |
| --- | --- | --- |
| `pve_up` | — | 1 när noden, gästen eller lagringen är uppe, annars 0. För `cluster/<name>` 1 medan klustret har kvorum. |
| `pve_uptime_seconds` | sekunder | Nodens eller gästens drifttid. |
| `pve_version_info` | antal | Proxmox VE-versionen, i sina etiketter. Alltid 1. |

### Nod

| Mätvärde | Enhet | Beskrivning |
| --- | --- | --- |
| `pve_node_info` | antal | Nodmetadata, alltid 1 medan noden rapporterar. En summa lägger ihop varje skrapning under en minut, så den räknar inte noder. |
| `pve_cpu_usage_ratio` | kvot | CPU som används som en kvot på 0–1 av den tillgängliga CPU:n. |
| `pve_cpu_usage_limit` | kärnor | Tillgänglig CPU, i kärnor. För en gäst dess vCPU:er. |
| `pve_memory_usage_bytes` | byte | Minne som används. |
| `pve_memory_size_bytes` | byte | Totalt minne. |

CPU- och minnesserierna rapporteras också för varje gäst, på id:na `qemu/*` och `lxc/*`.

### Gäst

| Mätvärde | Enhet | Beskrivning |
| --- | --- | --- |
| `pve_guest_info` | antal | Gästmetadata (namn, nod, typ `qemu` eller `lxc`) i etiketter. Alltid 1. |
| `pve_network_receive_bytes` | byte | Byte som gästen tagit emot. En räknare över hela livstiden. |
| `pve_network_transmit_bytes` | byte | Byte som gästen skickat. En räknare över hela livstiden. |
| `pve_disk_read_bytes` | byte | Byte som gästen läst från disk. En räknare över hela livstiden. |
| `pve_disk_write_bytes` | byte | Byte som gästen skrivit till disk. En räknare över hela livstiden. |
| `pve_onboot_status` | antal | 1 när gästen startar vid nodens uppstart. En stoppad gäst med den här inställningen är oftast oplanerad nedtid. |
| `pve_lock_state` | — | Låset som Proxmox VE håller på en gäst medan en uppgift ändrar den, en serie per lås (`backup`, `migrate`, `snapshot`, …), 1 på det som hålls. Filtrera på etiketten `state`. |

### Lagring

| Mätvärde | Enhet | Beskrivning |
| --- | --- | --- |
| `pve_disk_usage_bytes` | byte | Använda byte på disken eller lagringen. För en QEMU-gäst visar den 0 om inte QEMU-gästagenten är installerad. |
| `pve_disk_size_bytes` | byte | Total storlek på disken eller lagringen. |
| `pve_storage_shared` | antal | 1 när varje nod i klustret kan använda lagringen, till exempel NFS eller Ceph; 0 när bara dess egen nod kan. |
| `pve_storage_info` | antal | Lagringsmetadata, alltid 1 medan lagringen finns. En summa lägger ihop varje skrapning under en minut, så den räknar inte volymer. |

### HA

| Mätvärde | Enhet | Beskrivning |
| --- | --- | --- |
| `pve_ha_state` | — | En serie per HA-tillstånd (`started`, `stopped`, `error`, …) för varje HA-resurs, 1 på dess aktuella tillstånd. Filtrera på etiketten `state` för att varna på ett tillstånd. |

### Säkerhetskopia

Från exporterns insamlare `backup-info` på klusternivå. De rapporterar bara täckning av säkerhetskopierings-**jobb**:

| Mätvärde | Enhet | Beskrivning |
| --- | --- | --- |
| `pve_not_backed_up_total` | antal | Gäster som inte ingår i något säkerhetskopieringsjobb. En klusteromfattande serie, `id` `cluster/<name>`, som även rapporteras vid 0. |
| `pve_not_backed_up_info` | antal | En serie per gäst som saknar täckning, alltid 1, märkt med gästens `id`. Den försvinner när gästen läggs till i ett säkerhetskopieringsjobb. |

### Replikering

Från exporterns insamlare `replication` på nodnivå, läst från varje nod i `PVE_NODES`. Serierna finns bara när klustret har replikeringsjobb, och bär jobbets id i `id`:

| Mätvärde | Enhet | Beskrivning |
| --- | --- | --- |
| `pve_replication_failed_syncs` | antal | Misslyckade synkroniseringsförsök i följd. Över 0 betyder att repliken håller på att bli inaktuell. |
| `pve_replication_duration_seconds` | sekunder | Hur lång tid den senaste synkroniseringen tog. |
| `pve_replication_last_sync_timestamp_seconds` | sekunder | Unix-tid för den senaste **lyckade** synkroniseringen. |
| `pve_replication_last_try_timestamp_seconds` | sekunder | Unix-tid för det senaste **försöket**. Nyare än den senaste synkroniseringen betyder att det senaste försöket misslyckades. |
| `pve_replication_next_sync_timestamp_seconds` | sekunder | Unix-tid för nästa schemalagda synkronisering. |
| `pve_replication_info` | antal | Jobbmetadata – typ, källa, mål, gäst – i etiketter. Alltid 1. |

## Övervakningskriterier

Ett kriterium jämför en av monitorns frågor eller formler med en tröskel. En Proxmox-monitors kriterier har ingen **Filtertyp**: varje regel kontrollerar mätvärdet, med de här fälten.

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

:::details Klustret finns inte i listan Proxmox Cluster
Kluster registrerar sig själva utifrån agentens data. Kontrollera att agenten körs och skickar data (se [guiden för Proxmox-agenten](/docs/telemetry/proxmox)), och att `PROXMOX_CLUSTER_NAME` är angivet.
:::

:::details Gästmätvärden saknas
Gästserier kommer från exporterns klusterinsamlare, som den medföljande konfigurationen slår på med insamlingsparametern `cluster=1`. Om du har ändrat insamlarkonfigurationen återställer du den.
:::

:::details High Node CPU Usage utlöses aldrig
Mallen tar genomsnittet av `pve_cpu_usage_ratio` per `id`, så varje nod kontrolleras för sig. Om du har byggt en egen fråga grupperar du den efter `id`: ett genomsnitt över alla noder dras ned av de inaktiva.
:::

:::details Node Offline fortsätter att utlösas för en nod som du har tagit bort från klustret
Med den inbyggda pushen i Proxmox VE ser en nod som har tagits ur klustret likadan ut som en som har gått ned: den slutade rapportera, så de noder som fortfarande lever fortsätter att rapportera den som nere. Öppna nodens sida och klicka på **Ta bort nod** – noden försvinner och dess larm löses. Annars förblir den offline i upp till 7 dagar. Agenten har inte det här problemet: den frågar klustret, som inte längre listar noden.
:::

:::details Mätvärden för säkerhetskopiering eller replikering saknas
`pve_not_backed_up_*` kommer från exporterns insamlare `backup-info` och `pve_replication_*` från dess insamlare `replication`. Båda är påslagna som standard och täcks av den medföljande konfigurationen: `cluster=1` en gång, och `node=1` för varje nod i `PVE_NODES`. En nod som saknas i `PVE_NODES` skickar inga replikeringsjobb, och dess gäster inga flaggor för start vid uppstart, så **Guest Down** utlöses aldrig för dem. Om du kör en egen exporter kontrollerar du att du inte har stängt av dem. `pve_replication_*` finns bara när klustret har jobb för lagringsreplikering.
:::

:::details Räknare som pve_network_receive_bytes bara växer
Serier för nätverks- och disk-I/O är räknare över hela livstiden, och kriterier jämför råa värden: det finns ingen rate-operator, och **Räkna om till takt per sekund** i frågebyggaren ändrar bara diagrammet. Visa dem som en takt i ett diagram, eller varna på deras ökning med en formel, till exempel en **Maximum**-fråga minus en **Minimum**-fråga på samma räknare.
:::

## Nästa steg

:::cards
- [Proxmox-agent](/docs/telemetry/proxmox): Installera agenten eller ställ in den inbyggda pushen.
- [Ceph-övervakning](/docs/monitor/ceph-monitor): Övervaka Ceph-lagringen bakom ett Proxmox-kluster.
- [VMware-övervakning](/docs/monitor/vmware-monitor): Samma typ av monitor för vSphere.
- [Incidenter – Översikt](/docs/incidents/index): Vad som händer efter att ett kriterium har deklarerat en incident.
:::
