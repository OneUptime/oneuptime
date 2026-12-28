# Värdövervakning

En värdmonitor övervakar en maskin – dess CPU, minne, diskar, belastning och processer – och säger till när den är mättad eller håller på att fyllas. Den läser OpenTelemetry-mätvärdena `system.*` som en OpenTelemetry Collector skickar från värden, samma data som produkten **Värdar** visar, så ingenting undersöks utifrån.

:::cards
- [Skapa monitorn](#skapa-en-värdmonitor): Sex steg i instrumentpanelen.
- [Mallar](#färdiga-larmmallar): Elva färdiga larm för en tyst eller omstartad värd, CPU, minne, swap, disk, inoder, belastning, processer, misslyckade systemd-enheter och stoppade Windows-tjänster.
- [Mätvärden](#insamlade-mätvärden): De värdmätvärden som du kan varna på, och deras enheter.
- [Värd eller Server / VM?](#värdmonitor-eller-server-vm-monitor): Vilken av de två maskinmonitorerna du ska använda.
- [Flera diskar](#värdar-med-flera-diskar): En monitor för alla diskar, en incident per disk.
:::

## Så fungerar det

En OpenTelemetry Collector körs på värden med mottagaren `hostmetrics`. Var 30:e sekund läser den värdens siffror för CPU, minne, disk, nätverk, belastning och processer och skickar dem till OneUptime över OTLP. De första data från en värd registrerar den under **Värdar**.

En värdmonitor är knuten till en värd. Varje minut kör den sin fråga över värdens mätvärden och jämför resultatet med sina kriterier.

```mermaid title="Från en värd till en incident"
flowchart TB
    subgraph host["Din värd"]
        direction LR
        system["CPU, minne och diskar"] --> collector["OpenTelemetry Collector"]
    end
    collector -->|"systemmått över OTLP"| oneuptime["OneUptime"]
    oneuptime -->|"första data"| registered["Värd registrerad"]
    oneuptime --> monitor["Värdmonitor"]
    monitor -->|"varje minut"| criteria{"Kriterier uppfyllda?"}
    criteria -->|"ja"| incident["Incident eller larm"]
    criteria -->|"nej"| online["Monitor online"]
```

### Värdmonitor eller Server- / VM-monitor?

OneUptime har två monitorer för maskiner. De kan köras på samma värd.

| | Värdmonitor | Server- / VM-monitor |
| --- | --- | --- |
| **Agent** | En OpenTelemetry Collector med mottagaren `hostmetrics` | OneUptimes infrastrukturagent |
| **Data** | OpenTelemetry-mätvärdena `system.*` och `process.*`, samma som sidorna under **Värdar** visar i diagram | En statusrapport som agenten skickar till monitorn |
| **Kriterier** | Trösklar eller avvikelseidentifiering på vilken mätvärdesfråga eller formel som helst | Inbyggda kontroller som CPU-, minnes- och diskanvändning |
| **Inställning** | Installera collectorn; värden registrerar sig själv | Skapa monitorn och ge sedan dess hemliga nyckel till agenten |

Använd värdmonitorn när värden redan skickar OpenTelemetry-data, eller när du vill ha loggar och rikare mätvärden från samma collector. Se [Server- / VM-övervakning](/docs/monitor/server-monitor) för den andra.

## Innan du börjar

- **Kör en OpenTelemetry Collector på värden** med mottagaren `hostmetrics`. Snabbast är [Värdar](/docs/telemetry/hosts): Ett kommando installerar insamlaren, och OneUptime konfigurerar den. [OpenTelemetry-collector på värden](/docs/telemetry/host-otel-collector) beskriver Linux, macOS och Windows, och **Produkter → Infrastruktur → Värdar → Dokumentation** ger en färdig konfiguration.
- **Slå på utnyttjandemåtten.** `system.cpu.utilization`, `system.memory.utilization` och `system.filesystem.utilization` är valfria i mottagaren, och mallarna för CPU, minne och filsystem behöver dem. Konfigurationen från instrumentpanelen slår på dem.
- **Kontrollera att värden är registrerad.** Den visas under **Produkter → Infrastruktur → Värdar → Alla värdar**, namngiven efter sitt `host.name`, så snart dess första data kommer.

## Skapa en värdmonitor

:::steps
### Starta en ny monitor

Gå till **Monitorer** och klicka på **Skapa monitor**.

### Välj Värd

Klicka på **Fler monitortyper** under **Monitortyp** och välj **Värd** under **Infrastruktur**. Ange ett **Namn** – det används i titlar på incidenter och larm – och klicka på **Nästa**.

### Välj värden

Välj maskinen i **Värd** under **Host Monitor Configuration**. Varje värd som har skickat data finns i listan. När du har valt visar en rad under fältet om data kommer in. **Lägg till värd** öppnar installationssteg med dina nycklar ifyllda, som väntar tills data kommer in.

### Välj vad som ska övervakas

En ny monitor börjar med **Host Stopped Reporting** under **Vad som ska larmas om**. Så här övervakar du något annat:

- **Ändra** – välj en annan [mall](#färdiga-larmmallar). Den anger mätvärdet, aggregeringen, tidsintervallet och trösklarna och ersätter kriterierna nedan med sina egna. Du kan fortfarande ändra **Tidsintervall**.
- **Custom Metric** (under **Fler fält**) – välj ett mätvärde i **Host Metric** och ange sedan **Aggregering** och **Tidsintervall**.
- **Avancerad** (under **Fler fält**) – bygg frågor och formler själv under **Välj mätvärden**, till exempel ett filter på `state` eller en gruppering efter `mountpoint`.

### Kontrollera kriterierna

Öppna varje kriterium under **Kriterier** och kontrollera dess **Mätvärde**, **Aggregering**, **Villkor** och **Tröskel**. En mall fyller i dem. Med **Custom Metric** eller **Avancerad** börjar monitorn med [standardkriterierna](#standardkriterier), som bara märker att ett mätvärde inte skickar data, så ange din egen tröskel.

### Skapa monitorn

Klicka på **Skapa monitor**. OneUptime öppnar monitorns sida och utvärderar den varje minut. Incidenter och larm som den öppnar visas också på värdens sidor **Incidenter** och **Larm**.
:::

> [!TIP]
> För att ställa in flera mallar på en gång öppnar du värden från **Produkter → Infrastruktur → Värdar** och går till **Rekommendationer**. Välj de mallar du vill ha och vem som ska larmas, så skapar OneUptime en monitor per mall.

## Monitorinställningar

| Fält | Flik | Vad det gör |
| --- | --- | --- |
| **Värd** | Alla | Krävs. Begränsar varje fråga till värdens `resource.host.name`. |
| **Host Metric** | Custom Metric | Ett mätvärde från [katalogen](#insamlade-mätvärden), grupperat som CPU, minne, disk, nätverk, belastning och processer. |
| **Aggregering** | Custom Metric | Hur mätningar kombineras: **Genomsnitt**, **Maximum**, **Minimum**, **Summa** eller **Antal**. Börjar på mätvärdets vanliga aggregering. |
| **Tidsintervall** | Alla | Det glidande fönster som frågan läser, från **Past 1 Minute** till **Past 365 Days**. En ny monitor börjar på **Past 1 Minute**; mallar anger sitt eget. |
| **Välj mätvärden** | Avancerad | Frågebyggaren: **Mätvärde**, **Aggregera efter**, **Filtrera på attribut**, **Gruppera efter**, plus **Lägg till mätvärde** och **Lägg till formel** för att kombinera frågor. |

## Färdiga larmmallar

Listan under **Vad som ska larmas om** erbjuder elva mallar. Varje mall bygger en komplett monitor: en fråga, ett kriterium som utlöses och ett som återställer. Trösklarna är utgångspunkter som du kan redigera.

Ett kriterium utlöses bara när villkoret gäller varje minut i fönstret, och det återställs 10 % förbi tröskeln, så att ett värde som pendlar vid gränsen inte fladdrar.

| Mall | Allvarlighetsgrad | Övervakar | Utlöses när | Återställs när |
| --- | --- | --- | --- | --- |
| Host Stopped Reporting | Kritisk | `system.memory.usage`, Count, senaste 10 minuterna | Inga data under hela fönstret | Data kommer in igen |
| Host Restarted | Varning | `system.uptime`, Min, senaste 5 minuterna | Något värde är under 600 (tio minuter) | Alla värden är vid eller över 660 |
| High CPU Utilization | Varning | `system.cpu.utilization` för tillstånden `user` och `system`, adderade och visade som procent, senaste 5 minuterna | Över 80 % | Vid eller under 72 % |
| High Memory Utilization | Varning | `system.memory.utilization` för tillståndet `used`, som procent, senaste 5 minuterna | Över 85 % | Vid eller under 76,5 % |
| High Swap Usage | Varning | `system.paging.usage` för tillstånden `used` och `free`, använt delat med använt plus ledigt, som procent, senaste 5 minuterna | Över 80 % | Vid eller under 72 % |
| High Filesystem Usage | Kritisk | `system.filesystem.utilization`, Max per `mountpoint` och `device`, som procent, senaste 5 minuterna | Över 90 % | Vid eller under 81 % |
| Running Out of Inodes | Kritisk | `system.filesystem.inodes.usage` för tillstånden `used` och `free`, använt delat med använt plus ledigt, per `mountpoint` och `device`, som procent, senaste 5 minuterna | Över 90 % | Vid eller under 81 % |
| High Load Average (1m) | Varning | `system.cpu.load_average.1m`, Avg, senaste 5 minuterna | Över 4 | Vid eller under 3,6 |
| High Process Count | Varning | `system.processes.count`, Max, senaste 5 minuterna | Över 2000 | Vid eller under 1800 |
| Systemd Unit Failed | Varning | `systemd.unit.state` med `systemd.unit.active_state = failed`, Max per `resource.systemd.unit.name`, senaste 5 minuterna | Över 0 | Vid eller under 0 |
| Windows Service Stopped | Varning | `windows.service.status` med `startup_mode = auto_start`, Max per `name`, senaste 5 minuterna | Inte 4 (körs) | Vid 4 |

**Allvarlighetsgrad** är etiketten som väljaren visar. Incidenten och larmet som en mall skapar börjar på projektets allvarligaste incident- och larmgrad; ändra dem i kriterierna.

- **Host Stopped Reporting** utlöses när ingenting kommer från värden på tio minuter: maskinen är nere eller onåbar, eller dess collector har stoppat, tappat sin väg till OneUptime eller fått sin token återkallad. Den återställs när data kommer tillbaka. När data upphör har de andra mallarna inget att jämföra och behåller sin senaste status, så det är den här mallen som säger till. För en värd som en [sond läser](/docs/telemetry/hosts-agentless) mer sällan än var 5:e minut utlöses den när två mätningar i rad saknas, och en kontroll mellan två mätningar ändrar ingenting.
- **Host Restarted** utlöses vid den första rapporten efter en uppstart: värden har varit uppe i mindre än tio minuter. Den läser `system.uptime` från collectorns skrapa `system`, som OneUptimes standardkonfigurationer slår på, och återställs av sig själv ungefär en kvart efter uppstarten, när varje värde i dess femminutersfönster är minst elva minuter. En värd som är nere utlöser i stället **Host Stopped Reporting**.
- **CPU** är upptagen tid (`user` plus `system`), samma siffra som värdens **Översikt** visar i diagram. Iowait och steal är utelämnade.
- **Minne** utesluter buffertar och sidcache, så att en värd som mest innehåller cache inte utlöser den.
- **Swap** är använt swaputrymme delat med använt plus ledigt, över alla swapenheter, så som `free` och `swapon` visar det. En värd utan swap rapporterar inget och utlöses aldrig.
- **Filsystem** öppnar en incident per montering. Skrivskyddade pseudofilsystem, som snap-monteringar av typen `squashfs` eller `devfs` på macOS, är alltid 100 % fulla: OneUptimes collector-konfigurationer utelämnar dem från skrapan `filesystem` med `exclude_fs_types`, och en egen konfiguration behöver detsamma.
- **Inoder** öppnar en incident per montering, precis som **Filsystem**. När ett filsystem får slut på inoder går det inte längre att skapa filer där, hur mycket utrymme som än är ledigt. Ett filsystem utan egen inodtabell, som btrfs, rapporterar inga och utlöses aldrig.
- **Belastningsmedelvärde** är en rå längd på körkön, inte delad med antalet kärnor: 4 är mättnad på en värd med 2 kärnor och rutin på en med 32, så höj den på stora värdar.
- **Antal processer** jämför det största enskilda processtillståndet (`running`, `sleeping`, …), inte värdens totala antal, så det stämmer inte med en processlista. Skraparen för processer rapporterar på Linux, macOS och BSD, inte på Windows.
- **Systemd Unit Failed** öppnar ett larm per systemd-tjänst i tillståndet `failed`, från collectorns mottagare `systemd`, som OneUptimes standardkonfiguration läser på Linux-värdar med systemd. Den återställs när enheten körs igen, eller när `systemctl reset-failed` rensar den.
- **Windows Service Stopped** öppnar ett larm per tjänst med starttypen **Automatiskt** som inte har körts på fem minuter, från collectorns mottagare `windows_service`, som OneUptimes standardkonfiguration läser på Windows-värdar. Det återställs när tjänsten körs igen, eller ställs in på **Manuell** eller **Inaktiverad**. Tjänster som stoppar av sig själva, till exempel uppdaterare, är undantagna: monitorns filter på `name` räknar upp dem, och du kan lägga till andra som du inte vill höra om.

## Android-enheter

En värd vars OS är Android, till exempel en kiosk eller en kassaterminal som kör [Android-agenten](/docs/telemetry/android-agent), erbjuds egna mallar, som läser det som agenten skickar, tillsammans med Host Stopped Reporting, Host Restarted och High Memory Utilization. Den erbjuds inte mallarna för det som en enhet aldrig skickar, som swap, inoder, belastning eller systemd-enheter.

| Mall | Allvarlighetsgrad | Övervakar | Utlöses när | Återställs när |
| --- | --- | --- | --- | --- |
| Device Unplugged | Varning | `android.battery.plugged`, Max, senaste 10 minuterna | Enheten går på sitt batteri under hela fönstret | Den är ansluten till ström igen |
| Low Battery | Varning | `hw.battery.charge`, Min, som procent, senaste 5 minuterna | Under 20 % | Vid eller över 20 % |
| Device Overheating | Varning | `android.thermal.status`, Max, senaste 5 minuterna | 3 (allvarlig) eller värre | Under 3 |
| Restart Loop | Kritisk | `android.boot.recent_count`, Max, senaste timmen | Något värde är 3 eller mer | Alla värden är under 3 |
| Storage Nearly Full | Kritisk | `system.filesystem.utilization`, Max per `mountpoint`, som procent, senaste 5 minuterna | Över 90 % | Vid eller under 90 % |
| Security Patch Out of Date | Varning | `android.os.security_patch.age`, antalet dagar sedan enhetens säkerhetspatchnivå, Min, senaste timmen | Äldre än 90 dagar under hela fönstret | En avläsning på 90 dagar eller färre, när enheten har uppdaterats |
| High CPU Utilization | Varning | `system.cpu.utilization` för tillståndet `idle`, upptagen som 1 minus idle, som procent, senaste 5 minuterna | Över 80 % | Vid eller under 80 % |

High CPU Utilization erbjuds när enheten rapporterar CPU-användning, vilket på Android 8 och senare kräver att agenten är dess enhetsägare. En Android-enhets larm börjar med adb-kommandon att köra först, som `adb shell dumpsys battery`, `adb shell getprop sys.boot.reason` eller `adb shell getprop ro.build.version.security_patch`, i stället för en servers skalkommandon.

## Insamlade mätvärden

Listan **Host Metric** erbjuder de här mätvärdena. Var och ett bär `resource.host.name`, vilket är hur monitorn begränsar sina frågor till en värd. Valt där räknar CPU tillståndet `user`, minnes- och filsystemsanvändning tillståndet `used`, och filsystem och processer ger en serie per monteringspunkt och status.

> [!IMPORTANT]
> Utnyttjandemätvärdena är en kvot från 0 till 1, inte en procentsats: använd `0.8` för 80 % i en tröskel på det råa mätvärdet. Mallarna räknar om till procent med en formel, så deras trösklar är 80, 85 och 90.

### CPU

| Mätvärde | Enhet | Beskrivning |
| --- | --- | --- |
| `system.cpu.utilization` | kvot | Andel av CPU-tiden i varje `state` (`user`, `system`, `idle`, …). Filtrera på `state`: ett genomsnitt över alla tillstånd når aldrig en användbar tröskel. |
| `process.cpu.utilization` | kvot | CPU-utnyttjande för varje process på värden. |

### Minne

| Mätvärde | Enhet | Beskrivning |
| --- | --- | --- |
| `system.memory.utilization` | kvot | Andel av det fysiska minnet i varje `state` (`used`, `free`, `cached`, …). Filtrera på `state = used` för minne som används. |
| `system.memory.usage` | byte | Minnesanvändning i byte. |

### Disk

| Mätvärde | Enhet | Beskrivning |
| --- | --- | --- |
| `system.filesystem.utilization` | kvot | Andel av varje filsystems kapacitet som används, per `mountpoint` och `device`. |
| `system.filesystem.usage` | byte | Filsystemanvändning i byte. |

### Nätverk

| Mätvärde | Enhet | Beskrivning |
| --- | --- | --- |
| `system.network.io` | byte | Mottagna och skickade byte. En räknare över hela livstiden. |

### Belastning

| Mätvärde | Enhet | Beskrivning |
| --- | --- | --- |
| `system.cpu.load_average.1m` | antal | Belastningsmedelvärde under den senaste minuten. |
| `system.cpu.load_average.5m` | antal | Belastningsmedelvärde under de senaste 5 minuterna. |
| `system.cpu.load_average.15m` | antal | Belastningsmedelvärde under de senaste 15 minuterna. |

### Processer

| Mätvärde | Enhet | Beskrivning |
| --- | --- | --- |
| `system.processes.count` | antal | Processer på värden, en serie per process-`status`. |

Frågebyggaren i **Avancerad** listar varje mätvärde som värden skickar, inte bara de här.

## Övervakningskriterier

Ett kriterium jämför en av monitorns frågor eller formler med en tröskel. En värdmonitors kriterier har ingen **Filtertyp**: varje regel kontrollerar mätvärdet, med de här fälten.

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

## Värdar med flera diskar

En värdmonitor täcker alla diskar som värden rapporterar. Mallarna High Filesystem Usage och Running Out of Inodes grupperar sin fråga efter `mountpoint` och `device`, så monitorn kontrollerar varje disk för sig och öppnar en incident per disk: en andra disk som håller på att fyllas döljs inte bakom den första diskens öppna incident.

| Var | Vad det visar för varje disk |
| --- | --- |
| Monitorns sida **Mätvärden** | En linje per disk, namngiven efter dess `mountpoint` och `device`. |
| Monitorns sida **Översikt** | **Serier** listar varje disk som den senaste kontrollen läste: dess senaste värde, de kriterier den uppfyller och dess öppna incident eller larm. |
| **Övervakningsloggar** | Kolumnen **Observerad** räknar de serier som varje kontroll läste: en per disk. |
| **Incidenter** och **Larm** | En per disk, som nämner diskens montering och enhet. |
| Värdens sida **Filsystem** | Alla diskar som collectorn rapporterar, oavsett vad dina monitorer övervakar. |

Varje kriterium kontrolleras för varje disk:

- Medan en disks incident är öppen öppnar kriteriet som öppnade den ingen annan för den disken. En annan disk som uppfyller kriteriet öppnar en egen.
- En disk som uppfyller två kriterier på samma mätvärde, till exempel ett över 98 % och ett över 90 %, får en incident, från det första av dem i listan. Lägg det strängare först. Kriterier på olika mätvärden öppnar var sin egen incident för disken.
- En disks incident löses när just den disken slutar uppfylla kriteriet som öppnade den, oavsett vad de andra diskarna gör.
- Monitorn har en enda status. Ett kriterium som ändrar den till en annan status, till exempel **Offline**, sätter den så snart en disk uppfyller det. Kriteriet som tar tillbaka monitorn till dess **Standardstatus för övervakning** väntar på diskarna som uppfyllde ett sådant kriterium, och matchar när var och en av dem uppfyller det, oavsett vad de andra diskarna gör. En disk som sjunker från 96 % till 89 % håller därför monitorn **Offline** tills den är på eller under 81 %, återställningsmarginalen på 10 %, även om dess incident löses så snart den inte längre är över 90 %. **Serier** visar den disken som **Håller statusen**. En disk som inte längre rapporteras håller inte längre statusen.

För att bara övervaka vissa diskar öppnar du **Avancerad** och lägger till ett filter på `mountpoint` med **Filtrera på attribut** i frågan under **Välj mätvärden**: välj **är en av** och de diskar som ska övervakas, eller **är ingen av** och de diskar som ska utelämnas. Behåll **Gruppera efter**, och skriv varje disk så som sidan **Filsystem** visar den, till exempel `C:` eller `/var`. För att inte samla in en disk alls, så att den också försvinner från värdens sidor, anger du `include_mount_points` eller `exclude_mount_points` på collectorns skrapa `filesystem` ([Värdmätvärden](/docs/telemetry/host-otel-collector#värdmätvärden)).

## Felsökning

:::details Värden finns inte i listan Värd
Värdar registrerar sig själva utifrån collectorns data, som behöver ett `host.name` och värdens OS-typ – båda kommer från collectorns processor `resourcedetection`. Kontrollera att collectorn körs och att värden finns under **Produkter → Infrastruktur → Värdar → Alla värdar**. [OpenTelemetry-collector på värden](/docs/telemetry/host-otel-collector) beskriver konfigurationen.
:::

:::details En CPU- eller minnesströskel utlöses aldrig
Utnyttjandemätvärdena är kvoter som maximalt når `1.0`, så en handskriven tröskel på `80` passeras aldrig: använd `0.8`, eller utgå från en mall, som räknar om till procent. Filtrera också på `state` – `user` och `system` för CPU, `used` för minne. Ett genomsnitt över alla tillstånd håller sig nära 1 delat med antalet tillstånd.
:::

:::details Incidenter utlöses för fel värd
Monitorn begränsar varje fråga med `resource.host.name` lika med värden du valde. Värdar som rapporterar samma `host.name` slås ihop till en serie, så ge varje värd ett unikt namn.
:::

:::details High Filesystem Usage utlöses för en montering som alltid är full
Skrivskyddade pseudofilsystem, som snap-loopmonteringar av typen `squashfs` under `/snap` eller `devfs` på macOS, är 100 % fulla med avsikt och återhämtar sig aldrig. Konfigurationerna som OneUptime kör och delar ut utelämnar dem med `exclude_fs_types`; en egen konfiguration, eller en Insamlarkonfiguration som skapades innan de gjorde det, behöver detsamma: kopiera det från [Värdmätvärden](/docs/telemetry/host-otel-collector#värdmätvärden). Utelämna en annan montering som alltid är full, till exempel en monterad `.dmg`, med `exclude_mount_points`.
:::

:::details High Filesystem Usage visar en enda serie på en värd med flera diskar
Frågan har ingen gruppering under **Gruppera efter**. Varje kontroll läser då bara den fullaste disken, och en enda incident gäller för alla diskar: monitorns sida **Mätvärden** ritar en enda linje, namngiven efter frågan, och kolumnen **Observerad** i **Övervakningsloggar** räknar datapunkter i stället för serier. Klicka på **Redigera kriterier** på monitorns sida **Kriterier**, öppna **Avancerad** under **Fler fält** och ställ in **Gruppera efter** på `mountpoint` och `device` för frågan under **Välj mätvärden**. Att välja mallen igen under **Vad som ska larmas om** ställer också in grupperingen, men ersätter dina kriterier med mallens. Vid nästa kontroll öppnar varje disk över tröskeln en egen incident, och den incident som är öppen för hela monitorn löses om dess kriterium löser incidenter automatiskt.
:::

## Nästa steg

:::cards
- [Värdar utan agent](/docs/telemetry/hosts-agentless): Övervaka Linux-, Windows-, SNMP- eller bare-metal BMC-värdar från en sond utan agent.
- [OpenTelemetry-collector på värden](/docs/telemetry/host-otel-collector): Installera och konfigurera collectorn som den här monitorn läser.
- [Server- / VM-övervakning](/docs/monitor/server-monitor): Monitorn för maskiner som en agent skickar till.
- [Metrikövervakning](/docs/monitor/metrics-monitor): Varna på vilket mätvärde som helst, över värdar och tjänster.
- [Incidenter – Översikt](/docs/incidents/index): Vad som händer efter att ett kriterium har deklarerat en incident.
:::
