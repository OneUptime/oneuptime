# Host-monitor

Een Host-monitor bewaakt één machine – de CPU, het geheugen, de schijven, de belasting en de processen – en laat u weten wanneer die verzadigd raakt of volloopt. Hij leest de OpenTelemetry-metrieken `system.*` die een OpenTelemetry Collector vanaf de host verstuurt, dezelfde gegevens die het product **Hosts** toont, dus er wordt niets van buitenaf gepeild.

:::cards
- [De monitor maken](#een-host-monitor-maken): Zes stappen in het dashboard.
- [Sjablonen](#kant-en-klare-waarschuwingssjablonen): Elf kant-en-klare waarschuwingen voor een stille of herstarte host, CPU, geheugen, swap, schijf, inodes, belasting, processen, mislukte systemd-units en gestopte Windows-services.
- [Metrieken](#verzamelde-metrieken): De hostmetrieken waarop u kunt waarschuwen, en hun eenheden.
- [Host of Server / VM?](#host-monitor-of-server-vm-monitor): Welke van de twee machinemonitoren u gebruikt.
- [Meerdere schijven](#hosts-met-meerdere-schijven): Eén monitor voor alle schijven, één incident per schijf.
:::

## Hoe het werkt

Een OpenTelemetry Collector draait op de host met de receiver `hostmetrics`. Elke 30 seconden leest hij de cijfers voor CPU, geheugen, schijf, netwerk, belasting en processen van de host en stuurt ze via OTLP naar OneUptime. De eerste gegevens van een host registreren hem onder **Hosts**.

Een Host-monitor is aan één host gebonden. Elke minuut voert hij zijn query uit over de metrieken van die host en vergelijkt hij het resultaat met zijn criteria.

```mermaid title="Van een host naar een incident"
flowchart TB
    subgraph host["Uw host"]
        direction LR
        system["CPU, geheugen en schijven"] --> collector["OpenTelemetry Collector"]
    end
    collector -->|"systeemmetrieken via OTLP"| oneuptime["OneUptime"]
    oneuptime -->|"eerste gegevens"| registered["Host geregistreerd"]
    oneuptime --> monitor["Host-monitor"]
    monitor -->|"elke minuut"| criteria{"Criteria voldaan?"}
    criteria -->|"ja"| incident["Incident of waarschuwing"]
    criteria -->|"nee"| online["Monitor online"]
```

### Host-monitor of Server- / VM-monitor?

OneUptime heeft twee monitoren voor machines. Ze kunnen op dezelfde host draaien.

| | Host-monitor | Server- / VM-monitor |
| --- | --- | --- |
| **Agent** | Een OpenTelemetry Collector met de receiver `hostmetrics` | De OneUptime-infrastructuuragent |
| **Gegevens** | OpenTelemetry-metrieken `system.*` en `process.*`, dezelfde die de pagina's onder **Hosts** in grafieken tonen | Een statusrapport dat de agent naar de monitor stuurt |
| **Criteria** | Drempels of anomaliedetectie op elke metriekquery of formule | Ingebouwde controles zoals CPU-, geheugen- en schijfgebruik |
| **Instellen** | Installeer de collector; de host registreert zichzelf | Maak de monitor en geef zijn geheime sleutel aan de agent |

Gebruik de Host-monitor als de host al OpenTelemetry-gegevens stuurt, of als u logboeken en rijkere metrieken van dezelfde collector wilt. Zie [Server- / VM-monitor](/docs/monitor/server-monitor) voor de andere.

## Voordat u begint

- **Draai een OpenTelemetry Collector op de host** met de receiver `hostmetrics`. Het snelst gaat het met [Hosts](/docs/telemetry/hosts): één opdracht installeert de collector, en OneUptime configureert hem. [OpenTelemetry-collector op de host](/docs/telemetry/host-otel-collector) behandelt Linux, macOS en Windows, en **Producten → Infrastructuur → Hosts → Documentatie** geeft een kant-en-klare configuratie.
- **Zet de gebruiksmetrieken aan.** `system.cpu.utilization`, `system.memory.utilization` en `system.filesystem.utilization` zijn optioneel in de receiver, en de sjablonen voor CPU, geheugen en bestandssysteem hebben ze nodig. De configuratie uit het dashboard zet ze aan.
- **Controleer of de host is geregistreerd.** Hij verschijnt onder **Producten → Infrastructuur → Hosts → Alle hosts**, genoemd naar zijn `host.name`, zodra zijn eerste gegevens binnenkomen.

## Een Host-monitor maken

:::steps
### Een nieuwe monitor beginnen

Ga naar **Monitoren** en klik op **Monitor maken**.

### Host kiezen

Klik onder **Monitortype** op **Meer monitortypen** en kies **Host** onder **Infrastructuur**. Vul een **Naam** in – die wordt gebruikt in de titels van incidenten en waarschuwingen – en klik op **Volgende**.

### De host kiezen

Kies onder **Host Monitor Configuration** de machine in **Host**. Elke host die gegevens heeft verstuurd, staat in de lijst. Na de keuze toont een regel onder het veld of er gegevens binnenkomen. **Host toevoegen** opent installatiestappen met uw sleutels al ingevuld, die op de eerste gegevens wachten.

### Kiezen wat u bewaakt

Een nieuwe monitor begint met **Host Stopped Reporting**, onder **Waarover te waarschuwen**. Om iets anders te bewaken:

- **Wijzigen** – kies een ander [sjabloon](#kant-en-klare-waarschuwingssjablonen). Het stelt de metriek, de aggregatie, het tijdsbereik en de drempels in, en vervangt de criteria hieronder door die van het sjabloon. Het **Tijdsbereik** kunt u nog wijzigen.
- **Custom Metric** (onder **Meer velden**) – kies één metriek in **Host Metric** en stel dan **Aggregatie** en **Tijdsbereik** in.
- **Geavanceerd** (onder **Meer velden**) – bouw zelf query's en formules onder **Selecteer metrieken**, bijvoorbeeld een filter op `state` of een groepering op `mountpoint`.

### De criteria controleren

Open elk criterium onder **Criteria** en controleer de **Metriek**, **Aggregatie**, **Voorwaarde** en **Drempel**. Een sjabloon vult deze in. Met **Custom Metric** of **Geavanceerd** begint de monitor met de [standaardcriteria](#standaardcriteria), die alleen opmerken dat de metriek geen gegevens stuurt; stel daarom uw eigen drempel in.

### De monitor maken

Klik op **Monitor maken**. OneUptime opent de pagina van de monitor en evalueert hem elke minuut. Incidenten en waarschuwingen die hij opent, staan ook op de pagina's **Incidenten** en **Waarschuwingen** van de host.
:::

> [!TIP]
> Om meerdere sjablonen tegelijk in te stellen, opent u de host via **Producten → Infrastructuur → Hosts** en gaat u naar **Aanbevelingen**. Kies de sjablonen die u wilt en wie wordt opgeroepen, en OneUptime maakt één monitor per sjabloon.

## Monitorinstellingen

| Veld | Tabblad | Wat het doet |
| --- | --- | --- |
| **Host** | Alle | Verplicht. Beperkt elke query tot de `resource.host.name` van de host. |
| **Host Metric** | Custom Metric | Eén metriek uit de [catalogus](#verzamelde-metrieken), gegroepeerd als CPU, geheugen, schijf, netwerk, belasting en processen. |
| **Aggregatie** | Custom Metric | Hoe metingen worden gecombineerd: **Gemiddelde**, **Maximum**, **Minimum**, **Som** of **Aantal**. Begint bij de gebruikelijke aggregatie van de metriek. |
| **Tijdsbereik** | Alle | Het schuivende venster dat de query leest, van **Past 1 Minute** tot **Past 365 Days**. Een nieuwe monitor begint bij **Past 1 Minute**; sjablonen stellen hun eigen in. |
| **Selecteer metrieken** | Geavanceerd | De querybouwer: **Metriek**, **Aggregeren op**, **Filteren op attributen**, **Groeperen op**, plus **Metriek toevoegen** en **Formule toevoegen** om query's te combineren. |

## Kant-en-klare waarschuwingssjablonen

De lijst onder **Waarover te waarschuwen** biedt elf sjablonen. Elk bouwt een complete monitor: een query, een criterium dat afgaat en een dat herstelt. De drempels zijn uitgangspunten die u kunt aanpassen.

Een criterium gaat alleen af als de voorwaarde elke minuut van zijn venster geldt, en herstelt 10% voorbij de drempel, zodat een waarde die rond de grens schommelt niet heen en weer springt.

| Sjabloon | Ernst | Bewaakt | Gaat af als | Herstelt als |
| --- | --- | --- | --- | --- |
| Host Stopped Reporting | Kritiek | `system.memory.usage`, Count, laatste 10 minuten | Geen gegevens gedurende het hele venster | Er komen weer gegevens binnen |
| Host Restarted | Waarschuwing | `system.uptime`, Min, laatste 5 minuten | Een waarde is lager dan 600 (tien minuten) | Elke waarde is 660 of hoger |
| High CPU Utilization | Waarschuwing | `system.cpu.utilization` voor de toestanden `user` en `system`, opgeteld en als percentage getoond, laatste 5 minuten | Boven 80% | Op of onder 72% |
| High Memory Utilization | Waarschuwing | `system.memory.utilization` voor de toestand `used`, als percentage, laatste 5 minuten | Boven 85% | Op of onder 76,5% |
| High Swap Usage | Waarschuwing | `system.paging.usage` voor de toestanden `used` en `free`, gebruikt gedeeld door gebruikt plus vrij, als percentage, laatste 5 minuten | Boven 80% | Op of onder 72% |
| High Filesystem Usage | Kritiek | `system.filesystem.utilization`, Max per `mountpoint` en `device`, als percentage, laatste 5 minuten | Boven 90% | Op of onder 81% |
| Running Out of Inodes | Kritiek | `system.filesystem.inodes.usage` voor de toestanden `used` en `free`, gebruikt gedeeld door gebruikt plus vrij, per `mountpoint` en `device`, als percentage, laatste 5 minuten | Boven 90% | Op of onder 81% |
| High Load Average (1m) | Waarschuwing | `system.cpu.load_average.1m`, Avg, laatste 5 minuten | Boven 4 | Op of onder 3,6 |
| High Process Count | Waarschuwing | `system.processes.count`, Max, laatste 5 minuten | Boven 2000 | Op of onder 1800 |
| Systemd Unit Failed | Waarschuwing | `systemd.unit.state` met `systemd.unit.active_state = failed`, Max per `resource.systemd.unit.name`, laatste 5 minuten | Boven 0 | Op of onder 0 |
| Windows Service Stopped | Waarschuwing | `windows.service.status` met `startup_mode = auto_start`, Max per `name`, laatste 5 minuten | Niet 4 (actief) | Op 4 |

**Ernst** is het label dat de keuzelijst toont. Het incident en de waarschuwing die een sjabloon maakt, beginnen op het zwaarste incident- en waarschuwingsernstniveau van uw project; wijzig ze in de criteria.

- **Host Stopped Reporting** gaat af als er tien minuten lang niets van de host binnenkomt: de machine is uitgevallen of onbereikbaar, of de collector is gestopt, is zijn route naar OneUptime kwijtgeraakt of zijn token is ingetrokken. Het wordt opgelost zodra er weer gegevens binnenkomen. Als er geen gegevens meer komen, hebben de andere sjablonen niets om te vergelijken en houden ze hun laatste status, dus dit is het sjabloon dat het u laat weten. Bij een host die een [sonde](/docs/telemetry/hosts-agentless) minder vaak dan elke 5 minuten leest, gaat het af als er twee metingen achter elkaar ontbreken, en een controle tussen twee metingen verandert niets.
- **Host Restarted** gaat af bij de eerste melding na een opstart: de host draait korter dan tien minuten. Het leest `system.uptime` uit de scraper `system` van de collector, die de standaardconfiguraties van OneUptime aanzetten, en wordt vanzelf opgelost zo'n kwartier na de opstart, zodra elke waarde in het venster van vijf minuten minstens elf minuten is. Een uitgevallen host laat in plaats daarvan **Host Stopped Reporting** afgaan.
- **CPU** is bezette tijd (`user` plus `system`), hetzelfde cijfer dat het **Overzicht** van de host in grafieken toont. Iowait en steal tellen niet mee.
- **Geheugen** sluit buffers en paginacache uit, zodat een host die grotendeels cache bevat het sjabloon niet laat afgaan.
- **Swap** is de gebruikte swap gedeeld door gebruikt plus vrij, over alle swapapparaten, zoals `free` en `swapon` die tonen. Een host zonder swap meldt er geen en gaat nooit af.
- **Bestandssysteem** opent één incident per mount. Alleen-lezen pseudobestandssystemen, zoals snap-mounts van het type `squashfs` of `devfs` op macOS, zijn altijd 100% vol: de collectorconfiguraties van OneUptime laten ze met `exclude_fs_types` buiten de scraper `filesystem`, en een eigen configuratie heeft hetzelfde nodig.
- **Inodes** opent één incident per mount, net als **Bestandssysteem**. Zodra een bestandssysteem geen inodes meer heeft, kan er geen bestand meer worden aangemaakt, hoeveel ruimte er ook vrij is. Een bestandssysteem zonder eigen inodetabel, zoals btrfs, meldt er geen en gaat nooit af.
- **Belastingsgemiddelde** is een ruwe lengte van de uitvoerwachtrij, niet gedeeld door het aantal kernen: 4 is verzadiging op een host met 2 kernen en routine op een host met 32; verhoog de drempel daarom op grote hosts.
- **Aantal processen** vergelijkt de grootste afzonderlijke procestoestand (`running`, `sleeping`, …), niet het totaal van de host, en komt dus niet overeen met een proceslijst. De scraper voor processen rapporteert op Linux, macOS en BSD, niet op Windows.
- **Systemd Unit Failed** opent één waarschuwing per systemd-service in de toestand `failed`, vanuit de receiver `systemd` van de collector, die de standaardconfiguratie van OneUptime leest op Linux-hosts met systemd. Het wordt opgelost wanneer de unit weer draait, of zodra `systemctl reset-failed` hem wist.
- **Windows Service Stopped** opent één waarschuwing per service met het opstarttype **Automatisch** die vijf minuten niet heeft gedraaid, vanuit de receiver `windows_service` van de collector, die de standaardconfiguratie van OneUptime leest op Windows-hosts. Het wordt opgelost wanneer de service weer draait, of op **Handmatig** of **Uitgeschakeld** wordt gezet. Services die uit zichzelf stoppen, zoals updaters, zijn weggelaten: het filter van de monitor op `name` noemt ze, en u kunt er elke andere aan toevoegen waarover u niets wilt horen.

## Android-apparaten

Een host waarvan het OS Android is, zoals een kiosk of een kassaterminal waarop de [Android-agent](/docs/telemetry/android-agent) draait, krijgt eigen sjablonen aangeboden, die lezen wat de agent verstuurt, met Host Stopped Reporting, Host Restarted en High Memory Utilization. De sjablonen over wat een apparaat nooit verstuurt, zoals swap, inodes, belasting of systemd-units, krijgt hij niet aangeboden.

| Sjabloon | Ernst | Bewaakt | Gaat af als | Herstelt als |
| --- | --- | --- | --- | --- |
| Device Unplugged | Waarschuwing | `android.battery.plugged`, Max, laatste 10 minuten | Het apparaat draait het hele venster op zijn batterij | Het is weer aangesloten op de stroom |
| Low Battery | Waarschuwing | `hw.battery.charge`, Min, als percentage, laatste 5 minuten | Onder 20% | Op of boven 20% |
| Device Overheating | Waarschuwing | `android.thermal.status`, Max, laatste 5 minuten | 3 (ernstig) of erger | Onder 3 |
| Restart Loop | Kritiek | `android.boot.recent_count`, Max, afgelopen uur | Een waarde is 3 of meer | Elke waarde is lager dan 3 |
| Storage Nearly Full | Kritiek | `system.filesystem.utilization`, Max per `mountpoint`, als percentage, laatste 5 minuten | Boven 90% | Op of onder 90% |
| Security Patch Out of Date | Waarschuwing | `android.os.security_patch.age`, het aantal dagen sinds het beveiligingspatchniveau van het apparaat, Min, afgelopen uur | Het hele venster ouder dan 90 dagen | Een meting van 90 dagen of minder, zodra het apparaat is bijgewerkt |
| High CPU Utilization | Waarschuwing | `system.cpu.utilization` voor de toestand `idle`, bezet als 1 min idle, als percentage, laatste 5 minuten | Boven 80% | Op of onder 80% |

High CPU Utilization wordt aangeboden zodra het apparaat CPU-gebruik meldt, wat op Android 8 en later vereist dat de agent zijn apparaateigenaar is. De waarschuwing van een Android-apparaat begint met adb-opdrachten om eerst uit te voeren, zoals `adb shell dumpsys battery`, `adb shell getprop sys.boot.reason` of `adb shell getprop ro.build.version.security_patch`, in plaats van de shellopdrachten van een server.

## Verzamelde metrieken

De lijst **Host Metric** biedt deze metrieken. Elk draagt `resource.host.name`, waarmee de monitor zijn query's tot één host beperkt. Daar gekozen telt CPU de toestand `user`, geheugen- en bestandssysteemgebruik de toestand `used`, en geven bestandssystemen en processen één reeks per koppelpunt en status.

> [!IMPORTANT]
> De gebruiksmetrieken zijn een verhouding van 0 tot 1, geen percentage: gebruik `0.8` voor 80% in een drempel op de ruwe metriek. De sjablonen rekenen met een formule om naar een percentage, dus hun drempels zijn 80, 85 en 90.

### CPU

| Metriek | Eenheid | Beschrijving |
| --- | --- | --- |
| `system.cpu.utilization` | verhouding | Aandeel van de CPU-tijd in elke `state` (`user`, `system`, `idle`, …). Filter op `state`: een gemiddelde over alle toestanden haalt nooit een bruikbare drempel. |
| `process.cpu.utilization` | verhouding | CPU-gebruik van elk proces op de host. |

### Geheugen

| Metriek | Eenheid | Beschrijving |
| --- | --- | --- |
| `system.memory.utilization` | verhouding | Aandeel van het fysieke geheugen in elke `state` (`used`, `free`, `cached`, …). Filter op `state = used` voor het geheugen in gebruik. |
| `system.memory.usage` | bytes | Geheugengebruik in bytes. |

### Schijf

| Metriek | Eenheid | Beschrijving |
| --- | --- | --- |
| `system.filesystem.utilization` | verhouding | Aandeel van de capaciteit van elk bestandssysteem dat in gebruik is, per `mountpoint` en `device`. |
| `system.filesystem.usage` | bytes | Gebruik van het bestandssysteem in bytes. |

### Netwerk

| Metriek | Eenheid | Beschrijving |
| --- | --- | --- |
| `system.network.io` | bytes | Ontvangen en verzonden bytes. Een teller over de hele levensduur. |

### Belasting

| Metriek | Eenheid | Beschrijving |
| --- | --- | --- |
| `system.cpu.load_average.1m` | aantal | Belastingsgemiddelde over de laatste minuut. |
| `system.cpu.load_average.5m` | aantal | Belastingsgemiddelde over de laatste 5 minuten. |
| `system.cpu.load_average.15m` | aantal | Belastingsgemiddelde over de laatste 15 minuten. |

### Processen

| Metriek | Eenheid | Beschrijving |
| --- | --- | --- |
| `system.processes.count` | aantal | Processen op de host, één reeks per proces-`status`. |

De querybouwer in **Geavanceerd** toont elke metriek die de host stuurt, niet alleen deze.

## Bewakingscriteria

Een criterium vergelijkt een van de query's of formules van de monitor met een drempel. De criteria van een Host-monitor hebben geen **Filtertype**: elke regel controleert de metriekwaarde, met deze velden.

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

## Hosts met meerdere schijven

Eén Host-monitor bewaakt elke schijf die de host meldt. De sjablonen High Filesystem Usage en Running Out of Inodes groeperen hun query op `mountpoint` en `device`, dus de monitor controleert elke schijf afzonderlijk en opent één incident per schijf: een tweede schijf die volloopt, gaat niet schuil achter het open incident van de eerste.

| Waar | Wat het voor elke schijf toont |
| --- | --- |
| De pagina **Metrieken** van de monitor | Eén lijn per schijf, genoemd naar `mountpoint` en `device`. |
| De pagina **Overzicht** van de monitor | **Reeksen** toont elke schijf die de laatste controle las: de laatste waarde, de criteria waaraan de schijf voldoet en het open incident of de open waarschuwing. |
| **Monitoringlogboeken** | De kolom **Waargenomen** telt de reeksen die elke controle las: één per schijf. |
| **Incidenten** en **Waarschuwingen** | Eén per schijf, met vermelding van de mount en het apparaat van de schijf. |
| De tabel **Bestandssystemen** van de host | Elke schijf die de collector meldt, wat uw monitoren ook bewaken. |

Elk criterium wordt voor elke schijf gecontroleerd:

- Zolang het incident van een schijf open is, opent het criterium dat het opende, geen ander incident voor die schijf. Een andere schijf die eraan voldoet, opent een eigen incident.
- Een schijf die aan twee criteria op dezelfde metriek voldoet, zoals één boven 98% en één boven 90%, krijgt één incident, van het eerste van de twee in de lijst. Zet het strengere vooraan. Criteria op verschillende metrieken openen elk hun eigen incident voor de schijf.
- Het incident van een schijf wordt opgelost zodra die schijf niet meer voldoet aan het criterium dat het opende, wat de andere schijven ook doen.
- De monitor heeft één status. Een criterium dat hem naar een andere status zet, zoals **Offline**, bepaalt die zodra één schijf eraan voldoet. Het criterium dat de monitor terugbrengt naar zijn **Standaard monitorstatus** wacht op de schijven die aan zo'n criterium voldeden, en komt overeen zodra elk van hen eraan voldoet, wat de andere schijven ook doen. Een schijf die van 96% naar 89% zakt, houdt de monitor dus **Offline** tot hij op of onder 81% zit, de herstelmarge van 10%, ook al wordt zijn incident opgelost zodra hij niet meer boven 90% zit. **Reeksen** toont die schijf als **Houdt de status vast**. Een schijf die niet meer wordt gemeld, houdt de status niet meer vast.

Om alleen bepaalde schijven te bewaken, opent u **Geavanceerd** en voegt u in **Filteren op attributen** een filter op `mountpoint` toe aan de query onder **Selecteer metrieken**: **is een van** de schijven die u wilt bewaken, of **is geen van** de schijven die u wilt weglaten. Laat **Groeperen op** staan en schrijf elke schijf zoals die in de tabel **Bestandssystemen** staat, bijvoorbeeld `C:` of `/var`. Om een schijf helemaal niet meer te verzamelen, zodat die ook van de pagina's van de host verdwijnt, stelt u `include_mount_points` of `exclude_mount_points` in bij de scraper `filesystem` van de collector ([Hostmetrics](/docs/telemetry/host-otel-collector#hostmetrics)).

## Problemen oplossen

:::details De host staat niet in de lijst Host
Hosts registreren zichzelf uit de gegevens van de collector, die een `host.name` en het besturingssysteemtype van de host nodig hebben – beide komen uit de processor `resourcedetection` van de collector. Controleer of de collector draait en of de host onder **Producten → Infrastructuur → Hosts → Alle hosts** staat. [OpenTelemetry-collector op de host](/docs/telemetry/host-otel-collector) behandelt de configuratie.
:::

:::details Een CPU- of geheugendrempel gaat nooit af
De gebruiksmetrieken zijn verhoudingen met een maximum van `1.0`, dus een zelf ingevoerde drempel van `80` wordt nooit overschreden: gebruik `0.8`, of begin vanuit een sjabloon, dat naar een percentage omrekent. Filter ook op `state` – `user` en `system` voor CPU, `used` voor geheugen. Een gemiddelde over alle toestanden blijft rond 1 gedeeld door het aantal toestanden.
:::

:::details Incidenten gaan af voor de verkeerde host
De monitor beperkt elke query met `resource.host.name` gelijk aan de host die u koos. Hosts die dezelfde `host.name` rapporteren, vallen samen tot één reeks; geef daarom elke host een unieke naam.
:::

:::details High Filesystem Usage gaat af voor een mount die altijd vol is
Alleen-lezen pseudobestandssystemen, zoals snap-loopmounts van het type `squashfs` onder `/snap` of `devfs` op macOS, zijn bewust 100% vol en herstellen nooit. De configuraties die OneUptime draait en uitdeelt, laten ze weg met `exclude_fs_types`; een eigen configuratie, of een Collectorconfiguratie die daarvoor is gemaakt, heeft hetzelfde nodig: kopieer het uit [Hostmetrics](/docs/telemetry/host-otel-collector#hostmetrics). Laat een andere mount die altijd vol is, zoals een gemounte `.dmg`, weg met `exclude_mount_points`.
:::

:::details High Filesystem Usage toont één reeks op een host met meerdere schijven
De query heeft geen **Groeperen op**. Elke controle leest dan alleen de volste schijf, en één incident staat voor alle schijven: de pagina **Metrieken** van de monitor tekent één lijn, genoemd naar de query, en de kolom **Waargenomen** in **Monitoringlogboeken** telt gegevenspunten in plaats van reeksen. Ga naar de pagina **Criteria** van de monitor, klik op **Criteria bewerken**, open **Geavanceerd** onder **Meer velden** en stel **Groeperen op** van de query onder **Selecteer metrieken** in op `mountpoint` en `device`. Het sjabloon opnieuw kiezen onder **Waarover te waarschuwen** stelt het ook in, maar vervangt uw criteria door die van het sjabloon. Bij de volgende controle opent elke schijf boven de drempel een eigen incident, en het incident dat voor de hele monitor openstond, wordt opgelost als zijn criterium incidenten automatisch oplost.
:::

## Volgende stappen

:::cards
- [Hosts zonder agent](/docs/telemetry/hosts-agentless): Linux-, Windows-, SNMP- of bare-metal BMC-hosts bewaken vanaf een sonde zonder agent.
- [OpenTelemetry-collector op de host](/docs/telemetry/host-otel-collector): De collector installeren en configureren die deze monitor leest.
- [Server- / VM-monitor](/docs/monitor/server-monitor): De monitor voor machines waarnaar een agent pusht.
- [Metrics-monitor](/docs/monitor/metrics-monitor): Waarschuwen op elke metriek, over hosts en services heen.
- [Incidenten – Overzicht](/docs/incidents/index): Wat er gebeurt nadat een criterium een incident heeft gemeld.
:::
