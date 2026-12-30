# Proxmox-monitor

Een Proxmox-monitor bewaakt één Proxmox VE-cluster – de nodes, VM's en LXC-containers, de opslag, de HA-status, de dekking door back-uptaken en de opslagreplicatie – en laat u weten wanneer een node offline gaat, een gast stopt of de opslag volloopt. Hij leest de metrieken `pve_*` die de OneUptime-Proxmox-agent verzamelt, dus er wordt niets van buitenaf gepeild.

:::cards
- [De monitor maken](#een-proxmox-monitor-maken): Zes stappen in het dashboard.
- [Sjablonen](#kant-en-klare-waarschuwingssjablonen): Vijftien kant-en-klare waarschuwingen, één incident per node, gast of volume, en twee op de eigen meldingen van Proxmox VE.
- [Resource-identiteit](#resource-identiteit): Hoe u één node, gast of opslagvolume target.
- [Metrieken](#verzamelde-metrieken): Elke reeks `pve_*` waarop de monitor kan waarschuwen.
:::

## Hoe het werkt

De OneUptime-Proxmox-agent draait op een machine die de Proxmox VE-API kan bereiken. Elke 30 seconden leest hij de clustercollectors van prometheus-pve-exporter één keer uit en zijn nodecollectors één keer voor elke node, labelt hij elke reeks met de resource die ze beschrijft, en stuurt hij de metrieken via OTLP naar OneUptime, voorzien van de naam van het cluster, `proxmox.cluster.name`. De eerste gegevens registreren het cluster. Proxmox VE 9 en later kan metrieken in plaats daarvan zelf pushen, zonder iets te installeren; zie [de native push](#de-native-push-van-proxmox-ve).

Een Proxmox-monitor is aan één cluster gebonden. Elke minuut voert hij zijn query uit over de metrieken van dat cluster en vergelijkt hij het resultaat met zijn criteria.

```mermaid title="Van een Proxmox-cluster naar een incident"
flowchart TB
    subgraph site["Uw netwerk"]
        direction LR
        pve["Proxmox VE-API"] --> agent["OneUptime-<br/>Proxmox-agent"]
    end
    agent -->|"pve-metrieken<br/>via OTLP"| oneuptime["OneUptime"]
    native["Native push van<br/>Proxmox VE 9"] -.->|"alternatief"| oneuptime
    oneuptime -->|"eerste<br/>gegevens"| registered["Cluster geregistreerd"]
    oneuptime --> monitor["Proxmox-monitor"]
    monitor -->|"elke minuut"| criteria{"Criteria voldaan?"}
    criteria -->|"ja"| incident["Incident of<br/>waarschuwing"]
    criteria -->|"nee"| online["Monitor online"]
```

## Voordat u begint

- **Installeer de Proxmox-agent** op een plek waar hij de Proxmox VE-API bereikt, met een alleen-lezen API-token. De [handleiding voor de Proxmox-agent](/docs/telemetry/proxmox) behandelt het token, de installatie en de native push.
- **Controleer of het cluster is geregistreerd.** Het verschijnt ongeveer een minuut na de eerste uitlezing onder **Producten → Infrastructuur → Proxmox → Alle clusters**, genoemd naar de `PROXMOX_CLUSTER_NAME` van de agent.

## Een Proxmox-monitor maken

:::steps
### Een nieuwe monitor beginnen

Ga naar **Monitoren** en klik op **Monitor maken**.

### Proxmox kiezen

Klik onder **Monitortype** op **Meer monitortypen** en kies **Proxmox** onder **Infrastructuur**, of typ `proxmox` in het zoekvak. Vul een **Naam** in – die wordt gebruikt in de titels van incidenten en waarschuwingen – en klik op **Volgende**.

### Het cluster kiezen

Kies onder **Proxmox Monitor Configuration** het cluster in **Proxmox-cluster**. Elk cluster dat gegevens heeft verstuurd, staat in de lijst. Na de keuze toont een regel onder het veld of er gegevens binnenkomen. **Proxmox-cluster toevoegen** opent installatiestappen met uw sleutels al ingevuld, die op de eerste gegevens wachten.

### Kiezen wat u bewaakt

Een nieuwe monitor begint met **Cluster Stopped Reporting**, onder **Waarover te waarschuwen**. Om iets anders te bewaken:

- **Wijzigen** – kies een ander [sjabloon](#kant-en-klare-waarschuwingssjablonen). Het stelt de metrieken, filters, de aggregatie, het tijdsbereik en de drempels in, en vervangt de criteria hieronder door die van het sjabloon. Het **Tijdsbereik** kunt u nog wijzigen.
- **Custom Metric** (onder **Meer velden**) – kies één metriek in **Proxmox Metric** en stel dan **Aggregatie** en **Tijdsbereik** in. De [filters](#monitorinstellingen) beperken hem tot een soort resource of tot één resource.
- **Geavanceerd** (onder **Meer velden**) – bouw zelf query's en formules onder **Selecteer metrieken**, bijvoorbeeld een geheugenpercentage uit `pve_memory_usage_bytes / pve_memory_size_bytes`. Gebruik **Groeperen op** `id` om elke resource afzonderlijk te beoordelen.

### De criteria controleren

Open elk criterium onder **Criteria** en controleer de **Metriek**, **Aggregatie**, **Voorwaarde** en **Drempel**. Een sjabloon vult deze in. Met **Custom Metric** of **Geavanceerd** begint de monitor met de [standaardcriteria](#standaardcriteria), die alleen opmerken dat de metriek geen gegevens stuurt; stel daarom uw eigen drempel in.

### De monitor maken

Klik op **Monitor maken**. OneUptime opent de pagina van de monitor en evalueert hem elke minuut. Incidenten en waarschuwingen die hij opent, staan ook op de pagina's **Incidenten** en **Waarschuwingen** van het cluster.
:::

> [!TIP]
> Om meerdere sjablonen tegelijk in te stellen, opent u het cluster via **Producten → Infrastructuur → Proxmox** en gaat u naar **Aanbevelingen**. Kies de sjablonen die u wilt en wie wordt opgeroepen, en OneUptime maakt één monitor per sjabloon.

## Monitorinstellingen

| Veld | Tabblad | Wat het doet |
| --- | --- | --- |
| **Proxmox-cluster** | Alle | Verplicht. Beperkt elke query tot `resource.proxmox.cluster.name`. |
| **Resourcebereik** | Custom Metric, Geavanceerd | Optioneel. **Node**, **Guest (VM / container)**, **Opslag** of **Cluster** – een exacte overeenkomst met `pve.scope`. |
| **PVE ID** | Custom Metric, Geavanceerd | Optioneel. Exacte overeenkomst met `pve.id`: een nodenaam (`pve1`), een VMID (`100`) of `<node>/<storage>` (`pve1/local`). Combineer het met een bereik om één resource te targeten. |
| **Nodenaam** | Custom Metric, Geavanceerd | Optioneel. Alleen de eigen reeksen van een node (`pve.scope = node` en `pve.id`). Het kan niet de gasten of de opslag op die node selecteren. |
| **Guest ID** | Custom Metric, Geavanceerd | Optioneel. Exacte overeenkomst met het ruwe label `id`, zoals `qemu/100` of `lxc/101`. Als het is ingesteld, worden de andere filters genegeerd. |
| **Proxmox Metric** | Custom Metric | Eén metriek uit de [catalogus](#verzamelde-metrieken). |
| **Aggregatie** | Custom Metric | Hoe metingen worden gecombineerd: **Gemiddelde**, **Maximum**, **Minimum**, **Som** of **Aantal**. Begint bij de gebruikelijke aggregatie van de metriek. |
| **Tijdsbereik** | Alle | Het schuivende venster dat de query leest, van **Past 1 Minute** tot **Past 365 Days**. Een nieuwe monitor begint bij **Past 1 Minute**; sjablonen stellen hun eigen in. |
| **Selecteer metrieken** | Geavanceerd | De querybouwer: **Metriek**, **Aggregeren op**, **Filteren op attributen**, **Groeperen op**, plus **Metriek toevoegen** en **Formule toevoegen** om query's te combineren. |

## Resource-identiteit

Elke reeks draagt een datapuntlabel `id` dat de Proxmox-resource noemt waartoe ze behoort:

| Waarde van `id` | Resource |
| --- | --- |
| `node/<name>` | Een clusternode, bijvoorbeeld `node/pve1`. |
| `qemu/<vmid>` | Een virtuele QEMU-machine, bijvoorbeeld `qemu/100`. |
| `lxc/<vmid>` | Een LXC-container, bijvoorbeeld `lxc/101`. |
| `storage/<node>/<storage>` | Een opslagvolume op een node, bijvoorbeeld `storage/pve1/local`. |

Eén uitzondering: replicatiereeksen (`pve_replication_*`) dragen de id van de replicatie-**taak** in `id` (bijvoorbeeld `100-0`). De eigen reeksen van het cluster, zoals het quorum (`pve_up`) en `pve_not_backed_up_total`, dragen `cluster/<name>`.

Filters vergelijken op gelijkheid, niet op een voorvoegsel, dus de agent splitst `id` ook in drie attributen waarop u kunt filteren. De sjablonen steunen erop:

| Attribuut | Waarden | Voor `qemu/100` |
| --- | --- | --- |
| `pve.scope` | `node`, `guest`, `storage`, `cluster` (`qemu` en `lxc` zijn beide `guest`) | `guest` |
| `pve.type` | `node`, `qemu`, `lxc`, `storage` | `qemu` |
| `pve.id` | Alles na de eerste `/` van `id` (`pve1`, `100`, `pve1/local`) | `100` |

Filter op `pve.scope` of `pve.type` voor één soort resource, op `pve.id` of `id` voor één resource, en groepeer op `id` om elke resource afzonderlijk te beoordelen.

## Kant-en-klare waarschuwingssjablonen

De lijst onder **Waarover te waarschuwen** biedt 15 sjablonen. Elk bouwt een complete monitor – query's, attribuutfilters, een groepering, een criterium dat afgaat en een dat herstelt. De meeste groeperen op `id`, zodat elke node, gast, elk volume of elke taak een eigen incident en een eigen waarschuwing krijgt. De drempels zijn uitgangspunten die u kunt aanpassen.

Sjablonen lezen de laatste 5 minuten, tenzij de tabel iets anders zegt. Een criterium gaat alleen af als de voorwaarde elke minuut van zijn venster geldt, en een drempelcriterium herstelt 10% voorbij zijn drempel, zodat een waarde die rond de grens schommelt niet heen en weer springt.

| Sjabloon | Ernst | Bewaakt | Gaat af als | Herstelt als |
| --- | --- | --- | --- | --- |
| Cluster Stopped Reporting | Kritiek | `pve_up`, Count over het hele cluster, laatste 10 minuten | Geen gegevens gedurende het hele venster | Er komen weer gegevens binnen |
| Node Offline | Kritiek | `pve_up` voor `pve.scope = node`, Min per `id` | Onder 1 | Op 1 |
| Guest Down | Waarschuwing | `pve_up` en `pve_onboot_status` voor `pve.scope = guest`, Min per `id` | `pve_up` ligt onder 1 terwijl `pve_onboot_status` 1 is | `pve_up` staat weer op 1, of starten bij het opstarten is uitgezet |
| Cluster Quorum at Risk | Kritiek | `pve_up` ÷ `pve_node_info` × 100 voor `pve.scope = node` (beide Som): het aandeel nodes dat online is | 50% of minder | Boven 55% |
| Node Restarted | Waarschuwing | `pve_uptime_seconds` en `pve_up` voor `pve.scope = node`, Min per `id` | `pve_uptime_seconds` ligt onder 900 (15 minuten) terwijl `pve_up` 1 is | `pve_uptime_seconds` staat op 990 of meer, of `pve_up` is 0 |
| High Node CPU Usage | Waarschuwing | `pve_cpu_usage_ratio` voor `pve.scope = node`, Avg per `id` | Boven 0,9 (90% van de kernen van de node) | Op of onder 0,81 |
| High Node Memory Usage | Waarschuwing | `pve_memory_usage_bytes` ÷ `pve_memory_size_bytes` × 100 voor `pve.scope = node`, per `id` | Boven 85% | Op of onder 76,5% |
| High Guest CPU Usage | Waarschuwing | `pve_cpu_usage_ratio` voor `pve.scope = guest`, Avg per `id`, laatste 15 minuten | Boven 0,95 (95% van zijn vCPU's) gedurende alle 15 minuten | Op of onder 0,855 |
| Storage Unavailable | Kritiek | `pve_up` voor `pve.scope = storage`, Min per `id` | Onder 1 | Op 1 |
| Storage Near Full | Waarschuwing | `pve_disk_usage_bytes` ÷ `pve_disk_size_bytes` × 100 voor `pve.scope = storage`, per `id` | Boven 85% | Op of onder 76,5% |
| Container Root Disk Near Full | Waarschuwing | Dezelfde schijfverhouding voor `pve.type = lxc`, per `id` | Boven 90% | Op of onder 81% |
| HA Resource in Error State | Kritiek | `pve_ha_state` voor `state = error`, Max per `id` | Boven 0 | Op 0 |
| Guest Not Backed Up | Waarschuwing | `pve_not_backed_up_total`, Max (één clusterbrede reeks) | Boven 0 | Op 0 |
| Backup Running Too Long | Waarschuwing | `pve_lock_state` voor `pve.scope = guest` en `state = backup`, Min per `id`, laatste 6 uur | Boven 0 | Op 0 |
| Replication Failing | Kritiek | `pve_replication_failed_syncs`, Max per `id` (de taak-id) | Boven 0 | Op 0 |

**Ernst** is het label dat de keuzelijst toont. Het incident en de waarschuwing die een sjabloon maakt, beginnen op het zwaarste incident- en waarschuwingsernstniveau van uw project; wijzig ze in de criteria.

- **Cluster Stopped Reporting** gaat af als er tien minuten lang niets van het cluster binnenkomt: de Proxmox-agent of zijn pve-exporter is gestopt, is zijn route naar OneUptime kwijtgeraakt of zijn token is ingetrokken, de Proxmox-API antwoordt hem niet meer, of elke node van een native push is stilgevallen. Het wordt opgelost zodra er weer gegevens binnenkomen. Als er geen gegevens meer komen, hebben de andere sjablonen niets om te vergelijken en houden ze hun laatste status, dus dit is het sjabloon dat het u laat weten.
- **De sjablonen voor uitval gebruiken Minimum**, zodat één uitlezing waarin de resource uit lag ze laat afgaan, in plaats van verborgen te worden door uitlezingen waarin hij draaide.
- **Guest Down** kijkt alleen naar gasten die bij het opstarten van de node moeten starten: stopt u er bewust een, dan roept die toch iemand op, dus zet eerst het starten bij het opstarten uit.
- **Cluster Quorum at Risk** telt de nodes die online zijn. pve-exporter meldt het quorum ook zelf, als `pve_up` voor `cluster/<name>`: 1 zolang het cluster quorum heeft.
- **Node Restarted** gaat af voor een node die draait, maar nog geen 15 minuten: hij is herstart, of hij is gecrasht en teruggekomen. Het wordt opgelost zodra de node 16,5 minuten draait, 10% voorbij de drempel; een node die uitgevallen is, laat in plaats daarvan **Node Offline** afgaan.
- **High Guest CPU Usage** ligt hoger en reageert trager dan het nodesjabloon: een gast hoort zijn vCPU's te gebruiken, dus alleen een gast die nooit terugzakt, roept iemand op.
- **Verhoudingsformules** nemen aan beide kanten de **Som**. Beide komen uit dezelfde uitlezing, dus het resultaat is een echt percentage.
- **Container Root Disk Near Full** laat QEMU-VM's buiten beschouwing: hun schijfgebruik staat zonder de QEMU-gastagent op 0.
- **Storage Unavailable** gaat af wanneer een opslag die Proxmox VE voor een node vermeldt niet meer beschikbaar is: een share die niet te koppelen is, een Proxmox Backup Server die onbereikbaar is, een pool die verdwenen is. Gasten met schijven erop lopen vast of starten niet, en back-ups ernaartoe mislukken.
- **Guest Not Backed Up** dekt alleen het lidmaatschap van back-uptaken. pve-exporter zegt niet of back-ups zijn uitgevoerd of geslaagd; groepeer `pve_not_backed_up_info` op `id` om de gasten op te sommen.
- **Backup Running Too Long** gaat af wanneer een VM of container zes uur lang bij elke uitlezing door een back-up vergrendeld is: een vastgelopen back-up, of een doel dat te traag is voor de gast. Zolang de vergrendeling blijft, kan de gast niet worden gemigreerd, geen snapshot krijgen en niet opnieuw worden geback-upt.
- **Verouderde replicatie** (nu min de laatste synchronisatie) kan geen waarschuwing geven, omdat criteria niet met de klok kunnen rekenen. De pagina **Overzicht** van het cluster toont het; waarschuw in plaats daarvan met **Replication Failing**.

### Waarschuwingen op de meldingen van Proxmox VE

Nog twee waarschuwingen lezen de eigen meldingen van Proxmox VE, die het cluster als logs verstuurt zodra u [ze naar OneUptime stuurt](/docs/telemetry/proxmox#de-meldingen-van-proxmox-ve-versturen). Het zijn logmonitoren, aangeboden op de pagina **Aanbevelingen** van het cluster, en ze werken met de agent en met de native push.

| Sjabloon | Ernst | Bewaakt | Gaat af als | Herstelt als |
| --- | --- | --- | --- | --- |
| Backup Job Failed | Waarschuwing | Meldingslogs met `pve.notification.type = vzdump` en `pve.notification.severity = error`, per node en taak, laatste 60 minuten | Een back-uptaak meldt een fout | De volgende run van dezelfde taak slaagt |
| Node Fenced | Kritiek | Meldingslogs met `pve.notification.type = fencing`, per node, laatste 30 minuten | Proxmox VE isoleert een node (fencing) | Die node wordt 30 minuten lang niet opnieuw geïsoleerd |

Elke node en elke back-uptaak krijgt een eigen incident en een eigen waarschuwing. De waarschuwing van een mislukte back-uptaak blijft open tot een latere run van dezelfde taak slaagt, hoe lang dat ook duurt.

### De native push van Proxmox VE

Proxmox VE 9 en later kan metrieken pushen via zijn ingebouwde OpenTelemetry-metriekserver, zonder iets te installeren – zie de [handleiding voor de Proxmox-agent](/docs/telemetry/proxmox). OneUptime zet de push om in dezelfde reeksen `pve_*`, dus de catalogus en de sjablonen voor CPU, geheugen en opslag werken ermee.

**Node Offline** en **Cluster Quorum at Risk** werken ook: elke node pusht alleen zijn eigen status, dus een node die niet meer rapporteert, wordt door de nodes die nog leven als uitgevallen gemeld (`pve_up` = 0) – zie [Als een node niet meer rapporteert](/docs/telemetry/proxmox#als-een-node-niet-meer-rapporteert). **Guest Down**, **HA Resource in Error State**, **Guest Not Backed Up**, **Backup Running Too Long** en **Replication Failing** hebben gegevens nodig die alleen de agent verzamelt. De twee [waarschuwingen op meldingen](#waarschuwingen-op-de-meldingen-van-proxmox-ve) werken er ook mee: Proxmox VE stuurt zijn meldingen zelf.

## Verzamelde metrieken

De agent leest prometheus-pve-exporter elke 30 seconden uit: zijn clustercollectors één keer, op `PVE_HOST`, en zijn nodecollectors één keer voor elke node in `PVE_NODES`, omdat die alleen de node lezen die de exporter bevraagt. De nodecollectors zijn `config` (starten bij opstarten) en `replication`; de collectors `backup-info` (cluster) en `replication` van de exporter staan beide standaard aan.

### Beschikbaarheid

| Metriek | Eenheid | Beschrijving |
| --- | --- | --- |
| `pve_up` | — | 1 als de node, gast of opslag actief is, anders 0. Voor `cluster/<name>` 1 zolang het cluster quorum heeft. |
| `pve_uptime_seconds` | seconden | Uptime van de node of gast. |
| `pve_version_info` | aantal | De Proxmox VE-release, in zijn labels. Altijd 1. |

### Node

| Metriek | Eenheid | Beschrijving |
| --- | --- | --- |
| `pve_node_info` | aantal | Nodemetadata, altijd 1 zolang de node rapporteert. Een som telt elke scrape van een minuut op, dus telt geen nodes. |
| `pve_cpu_usage_ratio` | verhouding | Gebruikte CPU als verhouding van 0–1 van de beschikbare CPU. |
| `pve_cpu_usage_limit` | kernen | Beschikbare CPU, in kernen. Voor een gast zijn vCPU's. |
| `pve_memory_usage_bytes` | bytes | Geheugen in gebruik. |
| `pve_memory_size_bytes` | bytes | Totaal geheugen. |

De CPU- en geheugenreeksen worden ook voor elke gast gerapporteerd, op id's `qemu/*` en `lxc/*`.

### Gast

| Metriek | Eenheid | Beschrijving |
| --- | --- | --- |
| `pve_guest_info` | aantal | Gastmetadata (naam, node, type `qemu` of `lxc`) in labels. Altijd 1. |
| `pve_network_receive_bytes` | bytes | Door de gast ontvangen bytes. Een teller over de hele levensduur. |
| `pve_network_transmit_bytes` | bytes | Door de gast verzonden bytes. Een teller over de hele levensduur. |
| `pve_disk_read_bytes` | bytes | Door de gast van schijf gelezen bytes. Een teller over de hele levensduur. |
| `pve_disk_write_bytes` | bytes | Door de gast naar schijf geschreven bytes. Een teller over de hele levensduur. |
| `pve_onboot_status` | aantal | 1 als de gast start wanneer de node opstart. Een gestopte gast waarvoor dit is ingesteld, is meestal ongeplande uitval. |
| `pve_lock_state` | — | De vergrendeling die Proxmox VE op een gast houdt terwijl een taak hem wijzigt, één reeks per vergrendeling (`backup`, `migrate`, `snapshot`, …), 1 op de actieve. Filter op het label `state`. |

### Opslag

| Metriek | Eenheid | Beschrijving |
| --- | --- | --- |
| `pve_disk_usage_bytes` | bytes | Gebruikte bytes op de schijf of opslag. Voor een QEMU-gast staat dit op 0, tenzij de QEMU-gastagent is geïnstalleerd. |
| `pve_disk_size_bytes` | bytes | Totale grootte van de schijf of opslag. |
| `pve_storage_shared` | aantal | 1 wanneer elke node van het cluster de opslag kan gebruiken, zoals NFS of Ceph; 0 wanneer alleen de eigen node dat kan. |
| `pve_storage_info` | aantal | Opslagmetadata, altijd 1 zolang de opslag bestaat. Een som telt elke scrape van een minuut op, dus telt geen volumes. |

### HA

| Metriek | Eenheid | Beschrijving |
| --- | --- | --- |
| `pve_ha_state` | — | Eén reeks per HA-status (`started`, `stopped`, `error`, …) voor elke HA-resource, 1 op de huidige status. Filter op het label `state` om op een status te waarschuwen. |

### Back-up

Uit de collector `backup-info` van de exporter, op clusterniveau. Ze rapporteren alleen de dekking door back-up-**taken**:

| Metriek | Eenheid | Beschrijving |
| --- | --- | --- |
| `pve_not_backed_up_total` | aantal | Gasten in geen enkele back-uptaak. Eén clusterbrede reeks, `id` `cluster/<name>`, die ook bij 0 wordt gemeld. |
| `pve_not_backed_up_info` | aantal | Eén reeks per niet-gedekte gast, altijd 1, gelabeld met de `id` van de gast. Ze verdwijnt zodra de gast aan een back-uptaak wordt toegevoegd. |

### Replicatie

Uit de collector `replication` van de exporter, op nodeniveau, gelezen van elke node in `PVE_NODES`. De reeksen bestaan alleen als het cluster replicatietaken heeft, en dragen de taak-id in `id`:

| Metriek | Eenheid | Beschrijving |
| --- | --- | --- |
| `pve_replication_failed_syncs` | aantal | Mislukte synchronisatiepogingen op rij. Boven 0 betekent dat de replica veroudert. |
| `pve_replication_duration_seconds` | seconden | Hoe lang de laatste synchronisatie duurde. |
| `pve_replication_last_sync_timestamp_seconds` | seconden | Unix-tijd van de laatste **geslaagde** synchronisatie. |
| `pve_replication_last_try_timestamp_seconds` | seconden | Unix-tijd van de laatste **poging**. Nieuwer dan de laatste synchronisatie betekent dat de laatste poging is mislukt. |
| `pve_replication_next_sync_timestamp_seconds` | seconden | Unix-tijd van de volgende geplande synchronisatie. |
| `pve_replication_info` | aantal | Taakmetadata – type, bron, doel, gast – in labels. Altijd 1. |

## Bewakingscriteria

Een criterium vergelijkt een van de query's of formules van de monitor met een drempel. De criteria van een Proxmox-monitor hebben geen **Filtertype**: elke regel controleert de metriekwaarde, met deze velden.

| Veld | Wat het doet |
| --- | --- |
| **Metriek** | De query of formule die wordt gecontroleerd, op naam van de variabele. |
| **Aggregatie** | Hoe de waarden in het venster één antwoord worden: **Gemiddelde**, **Som**, **Maximale waarde**, **Minimale waarde**, **Alle waarden** (elke waarde moet overeenkomen, over het hele venster) of **Willekeurige waarde** (één is genoeg). |
| **Voorwaarde** | **Groter dan**, **Kleiner dan**, **Groter dan of gelijk aan**, **Kleiner dan of gelijk aan**, **Gelijk aan** of **Niet gelijk aan** – of een anomalievoorwaarde: **Afwijkend hoog**, **Afwijkend laag** of **Afwijkend**. **Geen gegevens** klopt als de query in het venster niets opleverde, **Gegevens aanwezig** als hij iets opleverde. **Verwacht boven** en **Verwacht onder** komen overeen wanneer de trend van de metriek in het venster aan het eind van **Termijn** voorbij de drempel is. |
| **Drempel** | De waarde waarmee wordt vergeleken. Ernaast staat een lijst met eenheden als de metriek een eenheid heeft. Niet getoond bij anomalievoorwaarden. |
| **Gevoeligheid** | Alleen bij anomalievoorwaarden. **Laag** (4σ), **Gemiddeld** (3σ, de standaard) of **Hoog** (2σ). |
| **Baseline-venster** | Alleen bij anomalievoorwaarden. 14 dagen (de standaard), 28, 60 of 90 dagen geschiedenis. |
| **Als geen gegevens** | Onder **Meer velden**. Wat er gebeurt als het venster geen metingen bevat: **Ignore** (de standaard), **Treat As Zero** of **Trigger**. |

Anomalievoorwaarden vergelijken elke waarde met hetzelfde uur van de week in de baseline. Ze blijven in een "Learning"-status, en geven niets, tot het baseline-venster genoeg geschiedenis bevat. Deze monitor filtert zijn query's op attributen, dus elke query, en elke reeks van een gegroepeerde query, wordt vergeleken met zijn eigen geschiedenis, zo ver terug als de metrics worden bewaard. Is dat minder dan twee weken, dan blijft een som, een telling of een query op een histogram voorgoed in die toestand, en wordt al het andere vergeleken met alle reeksen van de metric. Een percentiel van een histogram blijft altijd in die toestand.

Elk criterium zegt ook wat er moet gebeuren als het overeenkomt: de monitorstatus wijzigen, een waarschuwing maken of een incident melden. Criteria worden van boven naar beneden gecontroleerd, en het eerste dat overeenkomt, beslist.

### Standaardcriteria

Een monitor die u niet vanuit een sjabloon maakt, begint met twee criteria:

| Volgorde | Criterium | Komt overeen als | Dan |
| --- | --- | --- | --- |
| 1 | Controleer of _monitornaam_ offline is | De eerste query heeft in het hele venster geen gegevens | Markeert de monitor als **Offline** en meldt het incident "_monitornaam_ is offline", dat zichzelf oplost als de monitor herstelt. |
| 2 | Controleer of _monitornaam_ online is | De eerste query heeft gegevens | Markeert de monitor als **Operationeel**. |

> [!IMPORTANT]
> Een waarde van `0` is ook data: een metric die vaak nul is, zoals herstarts of fouten, zet de monitor niet offline. Wilt u een waarschuwing bij een waarde, begin dan met een sjabloon of voeg een criterium met een drempel toe. Komt er helemaal geen data binnen en past geen enkel criterium, dan houdt de monitor zijn status en blijven open incidenten open: stilte is geen herstel. Hetzelfde geldt voor één bron die stil wordt terwijl andere rapporteren, tot die weer rapporteert, wordt gearchiveerd of 24 uur stil is geweest. Tijd waarin OneUptime zelf geen data ontving, telt nooit als geen data: een controle waarvan het venster zulke tijd bevat, wacht in plaats daarvan, zoals [Als OneUptime geen gegevens ontvangt](/docs/monitor/when-oneuptime-is-not-receiving) uitlegt.

## Problemen oplossen

:::details Het cluster staat niet in de lijst Proxmox Cluster
Clusters registreren zichzelf uit de gegevens van de agent. Controleer of de agent draait en gegevens verstuurt (zie de [handleiding voor de Proxmox-agent](/docs/telemetry/proxmox)), en of `PROXMOX_CLUSTER_NAME` is ingesteld.
:::

:::details Gastmetrieken ontbreken
Gastreeksen komen uit de clustercollector van de exporter, die de meegeleverde configuratie aanzet met de uitleesparameter `cluster=1`. Als u de configuratie van de collector hebt gewijzigd, zet die dan terug.
:::

:::details High Node CPU Usage gaat nooit af
Het sjabloon middelt `pve_cpu_usage_ratio` per `id`, zodat elke node afzonderlijk wordt gecontroleerd. Als u uw eigen query hebt gebouwd, groepeer die dan op `id`: een gemiddelde over alle nodes wordt omlaag getrokken door de inactieve.
:::

:::details Node Offline blijft afgaan voor een node die u uit het cluster hebt verwijderd
Bij de native push van Proxmox VE ziet een node die uit het cluster is gehaald er hetzelfde uit als een node die is uitgevallen: hij rapporteert niet meer, dus de nodes die nog leven blijven hem als uitgevallen melden. Open de pagina van de node en klik op **Node verwijderen** – de node verdwijnt en zijn waarschuwing wordt opgelost. Anders blijft hij tot 7 dagen Offline. De agent heeft dit probleem niet: hij vraagt het aan het cluster, dat de node niet meer vermeldt.
:::

:::details Back-up- of replicatiemetrieken ontbreken
`pve_not_backed_up_*` komt uit de collector `backup-info` van de exporter en `pve_replication_*` uit zijn collector `replication`. Beide staan standaard aan en worden gedekt door de meegeleverde configuratie: `cluster=1` één keer, en `node=1` voor elke node in `PVE_NODES`. Een node die in `PVE_NODES` ontbreekt, stuurt geen replicatietaken, en zijn gasten geen vlaggen voor starten bij opstarten, dus **Guest Down** gaat voor hen nooit af. Als u uw eigen exporter draait, controleer dan of u ze niet hebt uitgezet. `pve_replication_*` bestaat alleen als het cluster opslagreplicatietaken heeft.
:::

:::details Tellers zoals pve_network_receive_bytes groeien alleen maar
Netwerk- en schijf-I/O-reeksen zijn tellers over de hele levensduur, en criteria vergelijken ruwe waarden: er is geen rate-operator, en **Omzetten naar snelheid per seconde** in de querybouwer verandert alleen de grafiek. Toon ze als rate in een grafiek, of waarschuw op hun groei met een formule, zoals een **Maximum**-query min een **Minimum**-query van dezelfde teller.
:::

## Volgende stappen

:::cards
- [Proxmox-agent](/docs/telemetry/proxmox): De agent installeren, of de native push instellen.
- [Ceph-monitor](/docs/monitor/ceph-monitor): De Ceph-opslag achter een Proxmox-cluster bewaken.
- [VMware-monitor](/docs/monitor/vmware-monitor): Hetzelfde soort monitor voor vSphere.
- [Incidenten – Overzicht](/docs/incidents/index): Wat er gebeurt nadat een criterium een incident heeft gemeld.
:::
