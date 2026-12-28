# Værts-monitor

En værts-monitor overvåger én maskine – dens CPU, hukommelse, diske, belastning og processer – og giver dig besked, når den er mættet eller ved at blive fyldt op. Den læser de OpenTelemetry-metrikker `system.*`, som en OpenTelemetry Collector sender fra værten, de samme data, som produktet **Værter** viser, så intet undersøges udefra.

:::cards
- [Opret monitoren](#opret-en-værts-monitor): Seks trin i dashboardet.
- [Skabeloner](#færdige-advarselsskabeloner): Elleve færdige advarsler for en tavs eller genstartet vært, CPU, hukommelse, swap, disk, inodes, belastning, processer, mislykkede systemd-units og stoppede Windows-tjenester.
- [Metrikker](#indsamlede-metrikker): De værtsmetrikker, du kan advare på, og deres enheder.
- [Vært eller Server / VM?](#værts-monitor-eller-server-vm-monitor): Hvilken af de to maskinmonitorer du skal bruge.
- [Flere diske](#værter-med-flere-diske): Én monitor til alle diske, én hændelse pr. disk.
:::

## Sådan virker det

En OpenTelemetry Collector kører på værten med modtageren `hostmetrics`. Hvert 30. sekund læser den værtens tal for CPU, hukommelse, disk, netværk, belastning og processer og sender dem til OneUptime over OTLP. De første data fra en vært registrerer den under **Værter**.

En værts-monitor er knyttet til én vært. Hvert minut kører den sin forespørgsel over værtens metrikker og sammenligner resultatet med sine kriterier.

```mermaid title="Fra en vært til en hændelse"
flowchart TB
    subgraph host["Din vært"]
        direction LR
        system["CPU, hukommelse og diske"] --> collector["OpenTelemetry Collector"]
    end
    collector -->|"systemmetrikker over OTLP"| oneuptime["OneUptime"]
    oneuptime -->|"første data"| registered["Vært registreret"]
    oneuptime --> monitor["Værts-monitor"]
    monitor -->|"hvert minut"| criteria{"Kriterier opfyldt?"}
    criteria -->|"ja"| incident["Hændelse eller advarsel"]
    criteria -->|"nej"| online["Monitor online"]
```

### Værts-monitor eller Server- / VM-monitor?

OneUptime har to monitorer til maskiner. De kan køre på den samme vært.

| | Værts-monitor | Server- / VM-monitor |
| --- | --- | --- |
| **Agent** | En OpenTelemetry Collector med modtageren `hostmetrics` | OneUptimes infrastrukturagent |
| **Data** | OpenTelemetry-metrikker `system.*` og `process.*`, de samme, som siderne under **Værter** viser i diagrammer | En statusrapport, som agenten sender til monitoren |
| **Kriterier** | Tærskler eller anomalidetektion på enhver metrikforespørgsel eller formel | Indbyggede kontroller som CPU-, hukommelses- og diskforbrug |
| **Opsætning** | Installér collectoren; værten registrerer sig selv | Opret monitoren, og giv derefter dens hemmelige nøgle til agenten |

Brug værts-monitoren, når værten allerede sender OpenTelemetry-data, eller når du vil have logs og rigere metrikker fra den samme collector. Se [Server- / VM-monitor](/docs/monitor/server-monitor) for den anden.

## Før du begynder

- **Kør en OpenTelemetry Collector på værten** med modtageren `hostmetrics`. Den hurtigste vej er [Værter](/docs/telemetry/hosts): Én kommando installerer collectoren, og OneUptime konfigurerer den. [OpenTelemetry-collector på værten](/docs/telemetry/host-otel-collector) dækker Linux, macOS og Windows, og **Produkter → Infrastruktur → Værter → Dokumentation** giver en færdig konfiguration.
- **Slå udnyttelsesmetrikkerne til.** `system.cpu.utilization`, `system.memory.utilization` og `system.filesystem.utilization` er valgfrie i modtageren, og skabelonerne for CPU, hukommelse og filsystem har brug for dem. Konfigurationen fra dashboardet slår dem til.
- **Kontrollér, at værten er registreret.** Den vises under **Produkter → Infrastruktur → Værter → Alle værter**, navngivet efter sit `host.name`, så snart dens første data ankommer.

## Opret en værts-monitor

:::steps
### Start en ny monitor

Gå til **Monitorer**, og klik på **Opret monitor**.

### Vælg Vært

Klik under **Monitortype** på **Flere monitortyper**, og vælg **Vært** under **Infrastruktur**. Angiv et **Navn** – det bruges i titler på hændelser og advarsler – og klik på **Næste**.

### Vælg værten

Vælg maskinen i **Vært** under **Host Monitor Configuration**. Hver vært, der har sendt data, er på listen. Når du har valgt, viser en linje under feltet, om der kommer data. **Tilføj vært** åbner opsætningstrin med dine nøgler udfyldt, som venter på de første data.

### Vælg, hvad der skal overvåges

En ny monitor starter med **Host Stopped Reporting** under **Hvad der skal advares om**. Sådan overvåger du noget andet:

- **Skift** – vælg en anden [skabelon](#færdige-advarselsskabeloner). Den angiver metrikken, aggregeringen, tidsintervallet og tærsklerne og erstatter kriterierne nedenfor med sine egne. Du kan stadig ændre **Tidsinterval**.
- **Custom Metric** (under **Flere felter**) – vælg én metrik i **Host Metric**, og angiv derefter **Aggregering** og **Tidsinterval**.
- **Avanceret** (under **Flere felter**) – byg selv forespørgsler og formler under **Vælg metrikker**, f.eks. et filter på `state` eller en gruppering efter `mountpoint`.

### Kontrollér kriterierne

Åbn hvert kriterium under **Kriterier**, og kontrollér dets **Metrik**, **Aggregering**, **Betingelse** og **Tærskel**. En skabelon udfylder dem. Med **Custom Metric** eller **Avanceret** starter monitoren med [standardkriterierne](#standardkriterier), som kun bemærker, at metrikken ikke sender data, så angiv din egen tærskel.

### Opret monitoren

Klik på **Opret monitor**. OneUptime åbner monitorens side og evaluerer den hvert minut. Hændelser og advarsler, den åbner, vises også på værtens sider **Hændelser** og **Advarsler**.
:::

> [!TIP]
> For at oprette flere skabeloner på én gang skal du åbne værten fra **Produkter → Infrastruktur → Værter** og gå til **Anbefalinger**. Vælg de skabeloner, du vil have, og hvem der skal kaldes, så opretter OneUptime én monitor pr. skabelon.

## Monitorindstillinger

| Felt | Fane | Hvad det gør |
| --- | --- | --- |
| **Vært** | Alle | Påkrævet. Afgrænser hver forespørgsel til værtens `resource.host.name`. |
| **Host Metric** | Custom Metric | Én metrik fra [kataloget](#indsamlede-metrikker), grupperet som CPU, hukommelse, disk, netværk, belastning og processer. |
| **Aggregering** | Custom Metric | Hvordan metrikker kombineres: **Gennemsnit**, **Maksimum**, **Minimum**, **Sum** eller **Antal**. Starter ved metrikkens sædvanlige aggregering. |
| **Tidsinterval** | Alle | Det glidende vindue, forespørgslen læser, fra **Past 1 Minute** til **Past 365 Days**. En ny monitor starter ved **Past 1 Minute**; skabeloner angiver deres eget. |
| **Vælg metrikker** | Avanceret | Forespørgselsbyggeren: **Metrik**, **Aggreger efter**, **Filtrer efter attributter**, **Gruppér efter** samt **Tilføj metrik** og **Tilføj formel** til at kombinere forespørgsler. |

## Færdige advarselsskabeloner

Listen under **Hvad der skal advares om** tilbyder elleve skabeloner. Hver bygger en komplet monitor: en forespørgsel, et kriterium, der udløses, og et, der genopretter. Tærsklerne er udgangspunkter, du kan redigere.

Et kriterium udløses kun, når betingelsen gælder i hvert minut af dets vindue, og det genopretter 10 % forbi tærsklen, så en værdi, der svæver ved grænsen, ikke blafrer.

| Skabelon | Alvorlighed | Overvåger | Udløses, når | Genopretter, når |
| --- | --- | --- | --- | --- |
| Host Stopped Reporting | Kritisk | `system.memory.usage`, Count, seneste 10 minutter | Ingen data i hele vinduet | Data kommer igen |
| Host Restarted | Advarsel | `system.uptime`, Min, seneste 5 minutter | En værdi er under 600 (ti minutter) | Alle værdier er ved eller over 660 |
| High CPU Utilization | Advarsel | `system.cpu.utilization` for tilstandene `user` og `system`, lagt sammen og vist som procent, seneste 5 minutter | Over 80 % | Ved eller under 72 % |
| High Memory Utilization | Advarsel | `system.memory.utilization` for tilstanden `used`, som procent, seneste 5 minutter | Over 85 % | Ved eller under 76,5 % |
| High Swap Usage | Advarsel | `system.paging.usage` for tilstandene `used` og `free`, brugt delt med brugt plus ledig, som procent, seneste 5 minutter | Over 80 % | Ved eller under 72 % |
| High Filesystem Usage | Kritisk | `system.filesystem.utilization`, Max pr. `mountpoint` og `device`, som procent, seneste 5 minutter | Over 90 % | Ved eller under 81 % |
| Running Out of Inodes | Kritisk | `system.filesystem.inodes.usage` for tilstandene `used` og `free`, brugt delt med brugt plus ledig, pr. `mountpoint` og `device`, som procent, seneste 5 minutter | Over 90 % | Ved eller under 81 % |
| High Load Average (1m) | Advarsel | `system.cpu.load_average.1m`, Avg, seneste 5 minutter | Over 4 | Ved eller under 3,6 |
| High Process Count | Advarsel | `system.processes.count`, Max, seneste 5 minutter | Over 2000 | Ved eller under 1800 |
| Systemd Unit Failed | Advarsel | `systemd.unit.state` med `systemd.unit.active_state = failed`, Max pr. `resource.systemd.unit.name`, seneste 5 minutter | Over 0 | Ved eller under 0 |
| Windows Service Stopped | Advarsel | `windows.service.status` med `startup_mode = auto_start`, Max pr. `name`, seneste 5 minutter | Ikke 4 (kører) | Ved 4 |

**Alvorlighed** er den etiket, vælgeren viser. Hændelsen og advarslen, som en skabelon opretter, starter på dit projekts mest alvorlige hændelses- og advarselsalvorlighed; ændr dem i kriterierne.

- **Host Stopped Reporting** udløses, når der ikke kommer noget fra værten i ti minutter: maskinen er nede eller utilgængelig, eller dens collector er stoppet, har mistet sin rute til OneUptime eller har fået sit token tilbagekaldt. Den løser sig selv, når data kommer tilbage. Når data stopper, har de andre skabeloner intet at sammenligne og beholder deres seneste status, så det er denne skabelon, der giver dig besked. For en vært, som en [sonde læser](/docs/telemetry/hosts-agentless) sjældnere end hvert 5. minut, udløses den, når to målinger i træk mangler, og et tjek mellem to målinger ændrer intet.
- **Host Restarted** udløses ved den første rapport efter en opstart: værten har kørt i mindre end ti minutter. Den læser `system.uptime` fra collectorens scraper `system`, som OneUptimes standardkonfigurationer slår til, og løser sig selv omkring et kvarter efter opstarten, når hver værdi i dens vindue på fem minutter er mindst elleve minutter. En vært, der er nede, udløser i stedet **Host Stopped Reporting**.
- **CPU** er optaget tid (`user` plus `system`), det samme tal, som værtens **Oversigt** viser i diagrammer. Iowait og steal er udeladt.
- **Hukommelse** udelader buffere og sidecache, så en vært, der mest indeholder cache, ikke udløser den.
- **Swap** er brugt swap delt med brugt plus ledig på tværs af alle swap-enheder, som `free` og `swapon` viser det. En vært uden swap rapporterer ingen og udløser aldrig.
- **Filsystem** åbner én hændelse pr. montering. Skrivebeskyttede pseudofilsystemer, som snap-monteringer af typen `squashfs` eller `devfs` på macOS, er altid 100 % fulde: OneUptimes collector-konfigurationer udelader dem fra scraperen `filesystem` med `exclude_fs_types`, og en konfiguration, du selv skriver, skal have det samme.
- **Inodes** åbner én hændelse pr. montering, ligesom **Filsystem**. Når et filsystem løber tør for inodes, kan der ikke oprettes flere filer der, uanset hvor meget plads der er ledig. Et filsystem uden egen inode-tabel, som btrfs, rapporterer ingen og udløser aldrig.
- **Belastningsgennemsnit** er en rå længde af kørselskøen, ikke divideret med antallet af kerner: 4 er mætning på en vært med 2 kerner og rutine på en med 32, så hæv den på store værter.
- **Antal processer** sammenligner den største enkelte procestilstand (`running`, `sleeping`, …), ikke værtens samlede antal, så det vil ikke svare til en procesliste. Scraperen for processer rapporterer på Linux, macOS og BSD, men ikke på Windows.
- **Systemd Unit Failed** åbner én advarsel pr. systemd-tjeneste i tilstanden `failed`, fra collectorens receiver `systemd`, som OneUptimes standardkonfiguration læser på Linux-værter med systemd. Den løser sig selv, når unitten kører igen, eller når `systemctl reset-failed` rydder den.
- **Windows Service Stopped** åbner én advarsel pr. tjeneste med starttypen **Automatisk**, der ikke har kørt i fem minutter, fra collectorens receiver `windows_service`, som OneUptimes standardkonfiguration læser på Windows-værter. Den løser sig selv, når tjenesten kører igen eller sættes til **Manuel** eller **Deaktiveret**. Tjenester, der stopper af sig selv, såsom opdateringsprogrammer, er udeladt: monitorens filter på `name` nævner dem og kan udvides med andre, du ikke vil høre om.

## Android-enheder

En vært, hvis OS er Android, f.eks. en kiosk eller en kasseterminal, der kører [Android-agenten](/docs/telemetry/android-agent), tilbydes sine egne skabeloner, der læser det, agenten sender, sammen med Host Stopped Reporting, Host Restarted og High Memory Utilization. Den tilbydes ikke skabelonerne for det, en enhed aldrig sender, såsom swap, inodes, belastning eller systemd-units.

| Skabelon | Alvorlighed | Overvåger | Udløses, når | Genopretter, når |
| --- | --- | --- | --- | --- |
| Device Unplugged | Advarsel | `android.battery.plugged`, Max, seneste 10 minutter | Enheden kører på sit batteri i hele vinduet | Den er tilsluttet strøm igen |
| Low Battery | Advarsel | `hw.battery.charge`, Min, som procent, seneste 5 minutter | Under 20 % | Ved eller over 20 % |
| Device Overheating | Advarsel | `android.thermal.status`, Max, seneste 5 minutter | 3 (alvorlig) eller værre | Under 3 |
| Restart Loop | Kritisk | `android.boot.recent_count`, Max, seneste time | En værdi er 3 eller mere | Alle værdier er under 3 |
| Storage Nearly Full | Kritisk | `system.filesystem.utilization`, Max pr. `mountpoint`, som procent, seneste 5 minutter | Over 90 % | Ved eller under 90 % |
| Security Patch Out of Date | Advarsel | `android.os.security_patch.age`, antallet af dage siden enhedens sikkerhedspatchniveau, Min, seneste time | Over 90 dage gammelt i hele vinduet | En aflæsning på 90 dage eller færre, når enheden er opdateret |
| High CPU Utilization | Advarsel | `system.cpu.utilization` for tilstanden `idle`, optaget som 1 minus idle, som procent, seneste 5 minutter | Over 80 % | Ved eller under 80 % |

High CPU Utilization tilbydes, når enheden rapporterer CPU-forbrug, hvilket på Android 8 og nyere kræver, at agenten er dens enhedsejer. En Android-enheds advarsel starter med adb-kommandoer, der skal køres først, såsom `adb shell dumpsys battery`, `adb shell getprop sys.boot.reason` eller `adb shell getprop ro.build.version.security_patch`, i stedet for en servers shell-kommandoer.

## Indsamlede metrikker

Listen **Host Metric** tilbyder disse metrikker. Hver bærer `resource.host.name`, som er den måde, monitoren afgrænser sine forespørgsler til én vært. Valgt dér tæller CPU tilstanden `user`, hukommelses- og filsystemforbrug tilstanden `used`, og filsystemer og processer giver én serie pr. monteringspunkt og status.

> [!IMPORTANT]
> Udnyttelsesmetrikkerne er et forhold fra 0 til 1, ikke en procent: brug `0.8` for 80 % i en tærskel på den rå metrik. Skabelonerne omregner til procent med en formel, så deres tærskler lyder 80, 85 og 90.

### CPU

| Metrik | Enhed | Beskrivelse |
| --- | --- | --- |
| `system.cpu.utilization` | forhold | Andel af CPU-tiden i hver `state` (`user`, `system`, `idle`, …). Filtrér på `state`: et gennemsnit over alle tilstande når aldrig en brugbar tærskel. |
| `process.cpu.utilization` | forhold | CPU-udnyttelse for hver proces på værten. |

### Hukommelse

| Metrik | Enhed | Beskrivelse |
| --- | --- | --- |
| `system.memory.utilization` | forhold | Andel af den fysiske hukommelse i hver `state` (`used`, `free`, `cached`, …). Filtrér på `state = used` for hukommelse i brug. |
| `system.memory.usage` | bytes | Hukommelsesforbrug i bytes. |

### Disk

| Metrik | Enhed | Beskrivelse |
| --- | --- | --- |
| `system.filesystem.utilization` | forhold | Andel af hvert filsystems kapacitet i brug, pr. `mountpoint` og `device`. |
| `system.filesystem.usage` | bytes | Filsystemforbrug i bytes. |

### Netværk

| Metrik | Enhed | Beskrivelse |
| --- | --- | --- |
| `system.network.io` | bytes | Modtagne og sendte bytes. En tæller over hele levetiden. |

### Belastning

| Metrik | Enhed | Beskrivelse |
| --- | --- | --- |
| `system.cpu.load_average.1m` | antal | Belastningsgennemsnit over det seneste minut. |
| `system.cpu.load_average.5m` | antal | Belastningsgennemsnit over de seneste 5 minutter. |
| `system.cpu.load_average.15m` | antal | Belastningsgennemsnit over de seneste 15 minutter. |

### Processer

| Metrik | Enhed | Beskrivelse |
| --- | --- | --- |
| `system.processes.count` | antal | Processer på værten, én serie pr. proces-`status`. |

Forespørgselsbyggeren i **Avanceret** viser hver metrik, værten sender, ikke kun disse.

## Overvågningskriterier

Et kriterium sammenligner en af monitorens forespørgsler eller formler med en tærskel. En værts-monitors kriterier har ingen **Filtertype**: hver regel kontrollerer metrikværdien med disse felter.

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

## Værter med flere diske

Én værts-monitor dækker alle de diske, værten rapporterer. Skabelonerne High Filesystem Usage og Running Out of Inodes grupperer deres forespørgsel efter `mountpoint` og `device`, så monitoren kontrollerer hver disk for sig og åbner én hændelse pr. disk: en anden disk, der er ved at blive fyldt op, skjules ikke bag den første disks åbne hændelse.

| Hvor | Hvad det viser for hver disk |
| --- | --- |
| Monitorens side **Metrikker** | Én linje pr. disk, navngivet efter dens `mountpoint` og `device`. |
| Monitorens side **Oversigt** | **Serier** viser hver disk, det seneste tjek læste: dens seneste værdi, de kriterier, den opfylder, og dens åbne hændelse eller advarsel. |
| **Overvågningslogs** | Kolonnen **Observeret** tæller de serier, hver kontrol læste: én pr. disk. |
| **Hændelser** og **Advarsler** | Én pr. disk, der nævner diskens montering og enhed. |
| Værtens tabel **Filsystemer** | Alle diske, collectoren rapporterer, uanset hvad dine monitorer overvåger. |

Hvert kriterium kontrolleres for hver disk:

- Mens en disks hændelse er åben, åbner det kriterium, der åbnede den, ingen anden for den disk. En anden disk, der opfylder det, åbner sin egen.
- En disk, der opfylder to kriterier på samme metrik, f.eks. et over 98 % og et over 90 %, får én hændelse, fra det første af dem på listen. Sæt det strengeste først. Kriterier på forskellige metrikker åbner hver deres egen hændelse for disken.
- En disks hændelse løses, når den disk ikke længere opfylder det kriterium, der åbnede den, uanset hvad de andre diske gør.
- Monitoren har én status. Et kriterium, der ændrer den til en anden status, f.eks. **Offline**, sætter den, så snart én disk opfylder det. Det kriterium, der bringer monitoren tilbage til dens **Standardstatus for monitor**, venter på de diske, der opfyldte et sådant kriterium, og matcher, når hver af dem opfylder det, uanset hvad de andre diske gør. En disk, der falder fra 96 % til 89 %, holder derfor monitoren **Offline**, indtil den er på eller under 81 %, genopretningsmarginen på 10 %, selv om dens hændelse løses, så snart den ikke længere er over 90 %. **Serier** viser den disk som **Holder status**. En disk, der ikke længere rapporteres, holder ikke længere status.

For kun at overvåge nogle af diskene skal du åbne **Avanceret** og i **Filtrer efter attributter** tilføje et filter på `mountpoint` til forespørgslen under **Vælg metrikker**: **er en af** de diske, der skal overvåges, eller **er ingen af** de diske, der skal udelades. Behold **Gruppér efter**, og skriv hver disk, som tabellen **Filsystemer** viser den, f.eks. `C:` eller `/var`. For helt at stoppe indsamlingen af en disk, så den også forsvinder fra værtens sider, skal du angive `include_mount_points` eller `exclude_mount_points` i collectorens scraper `filesystem` ([Værtsmetrikker](/docs/telemetry/host-otel-collector#værtsmetrikker)).

## Fejlfinding

:::details Værten er ikke på listen Vært
Værter registrerer sig selv ud fra collectorens data, som skal have et `host.name` og værtens OS-type – begge kommer fra collectorens processor `resourcedetection`. Kontrollér, at collectoren kører, og at værten står under **Produkter → Infrastruktur → Værter → Alle værter**. [OpenTelemetry-collector på værten](/docs/telemetry/host-otel-collector) dækker konfigurationen.
:::

:::details En CPU- eller hukommelsestærskel udløses aldrig
Udnyttelsesmetrikkerne er forhold, der topper ved `1.0`, så en håndskrevet tærskel på `80` krydses aldrig: brug `0.8`, eller start fra en skabelon, som omregner til procent. Filtrér også på `state` – `user` og `system` for CPU, `used` for hukommelse. Et gennemsnit over alle tilstande holder sig nær 1 divideret med antallet af tilstande.
:::

:::details Hændelser udløses for den forkerte vært
Monitoren afgrænser hver forespørgsel med `resource.host.name` lig med den vært, du valgte. Værter, der rapporterer det samme `host.name`, smelter sammen til én serie, så giv hver vært et unikt navn.
:::

:::details High Filesystem Usage udløses for en montering, der altid er fuld
Skrivebeskyttede pseudofilsystemer, som snap-loop-monteringer af typen `squashfs` under `/snap` eller `devfs` på macOS, er 100 % fulde med vilje og kommer sig aldrig. De konfigurationer, OneUptime kører og udleverer, udelader dem med `exclude_fs_types`; en konfiguration, du selv skriver, eller en Collector-konfiguration, der blev lavet før de gjorde det, skal have det samme: kopiér det fra [Værtsmetrikker](/docs/telemetry/host-otel-collector#værtsmetrikker). Udelad en anden montering, der altid er fuld, såsom en monteret `.dmg`, med `exclude_mount_points`.
:::

:::details High Filesystem Usage viser én serie på en vært med flere diske
Forespørgslen har ingen **Gruppér efter**. Hver kontrol læser så kun den mest fyldte disk, og én hændelse gælder for alle diske: monitorens side **Metrikker** tegner én linje, navngivet efter forespørgslen, og kolonnen **Observeret** i **Overvågningslogs** tæller datapunkter i stedet for serier. Klik på **Rediger kriterier** på monitorens side **Kriterier**, åbn **Avanceret** under **Flere felter**, og sæt **Gruppér efter** for forespørgslen under **Vælg metrikker** til `mountpoint` og `device`. Vælger du skabelonen igen under **Hvad der skal advares om**, sættes det også, men så erstattes dine kriterier med skabelonens. Ved den næste kontrol åbner hver disk over tærsklen sin egen hændelse, og den, der var åben for hele monitoren, løses, hvis dens kriterium løser hændelser automatisk.
:::

## Næste trin

:::cards
- [Værter uden agent](/docs/telemetry/hosts-agentless): Overvåg Linux-, Windows-, SNMP- eller bare-metal-BMC-værter fra en sonde uden en agent.
- [OpenTelemetry-collector på værten](/docs/telemetry/host-otel-collector): Installér og konfigurér den collector, denne monitor læser.
- [Server- / VM-monitor](/docs/monitor/server-monitor): Monitoren til maskiner, som en agent sender til.
- [Metrik-monitor](/docs/monitor/metrics-monitor): Advar på enhver metrik på tværs af værter og tjenester.
- [Hændelser – Oversigt](/docs/incidents/index): Hvad der sker, efter at et kriterium har erklæret en hændelse.
:::
