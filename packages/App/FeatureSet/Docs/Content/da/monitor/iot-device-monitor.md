# IoT-enheds-monitor

En IoT-enhedsmonitor holder øje med én flåde af enheder og fortæller dig, når en enhed går offline, dens batteri løber tør, dens signal svækkes, den bliver overophedet, eller dens CPU bliver ved med at være optaget. Den læser de `iot_*`-metrikker, dine enheder sender til OneUptime over OpenTelemetry eller MQTT, så intet tjekkes udefra, og ingen sonde er involveret.

:::cards
- [Opret monitoren](#opret-en-iot-enhedsmonitor): Seks trin i dashboardet.
- [Skabeloner](#færdige-advarselsskabeloner): Fem færdige advarsler, én hændelse pr. enhed.
- [Offline-registrering](#offline-registrering): Hvordan en død eller tavs enhed opdages.
- [Metrikker](#indsamlede-metrikker): De `iot_*`-serier, monitoren læser.
:::

## Sådan fungerer det

Dine enheder, eller den gateway, de taler med, sender deres målinger til OneUptime: over OpenTelemetry eller direkte til OneUptimes MQTT-endpoint. Hver måling bærer flådens navn, `iot.fleet.name`, og enhedens eget ID, `device.id`. De første data registrerer flåden.

En IoT-enhedsmonitor er knyttet til én flåde. Hvert minut kører den sin forespørgsel på den flådes metrikker og sammenligner resultatet med sine kriterier. Skabelonerne grupperer efter `device.id`, så 30 sensorer, der er offline, åbner 30 hændelser, der hver nævner sin enhed og hver løser sig selv, når enheden kommer sig.

```mermaid title="Fra en enhed til en hændelse"
flowchart TB
    subgraph field["Dine enheder"]
        direction LR
        device["Enhed"] --> gateway["Gateway eller<br/>OpenTelemetry-SDK"]
        device2["Enhed"] --> mqtt["OneUptime MQTT"]
    end
    gateway -->|"IoT-metrikker over OTLP"| oneuptime["OneUptime"]
    mqtt --> oneuptime
    oneuptime -->|"første data"| registered["Flåde registreret"]
    oneuptime --> monitor["IoT-enhedsmonitor"]
    monitor -->|"hvert minut,<br/>pr. enhed"| criteria{"Kriterier<br/>opfyldt?"}
    criteria -->|"ja"| incident["Hændelse eller<br/>advarsel for<br/>den enhed"]
    criteria -->|"nej"| online["Monitor online"]
```

## Før du begynder

- **Få dine enheder til at sende data.** [Vejledningen til IoT-enheder](/docs/telemetry/iot-devices) viser, hvordan du sender metrikker med en OpenTelemetry-SDK eller -Collector, eller over MQTT.
- **Tjek, at flåden er registreret.** Den vises under **Produkter → Infrastruktur → IoT → Alle flåder**, opkaldt efter det `iot.fleet.name`, enhederne sender.
- **Registrér de enheder, du forventer**, under flådens **Enhedsregister**, så du får besked, når en bliver tavs: se [Offline-registrering](#offline-registrering).

## Opret en IoT-enhedsmonitor

:::steps
### Start en ny monitor

Gå til **Monitorer**, og klik på **Opret monitor**.

### Vælg IoT-enhed

Klik under **Monitortype** på **Flere monitortyper**, og vælg **IoT-enhed** under **Infrastruktur**, eller skriv `iot` i søgefeltet. Angiv et **Navn** - det bruges i titlerne på hændelser og advarsler - og klik på **Næste**.

### Vælg flåden

Vælg under **IoT Monitor Configuration** flåden i **IoT-flåde**. Hver flåde, der har sendt data, står på listen. Når du har valgt, viser en linje under feltet, om der kommer data. **Tilføj IoT-flåde** åbner opsætningstrin med dine nøgler udfyldt, som venter på de første data.

### Vælg, hvad der skal overvåges

En ny monitor starter med **Device Offline** under **Hvad der skal advares om**. Sådan overvåger du noget andet:

- **Skift** - vælg en anden [skabelon](#færdige-advarselsskabeloner). Den sætter metrikken, aggregeringen, tidsintervallet, en gruppering på `device.id` og tærsklerne og erstatter kriterierne nedenfor med sine egne. Du kan stadig ændre **Tidsinterval**.
- **Custom Metric** (under **Flere felter**) - vælg én metrik i **IoT Metric**, og sæt derefter **Aggregering** og **Tidsinterval**. [Filtrene](#monitorindstillinger) indsnævrer den til én enhed eller én enhedstype. En brugerdefineret metrik grupperes ikke: den bedømmer flåden som helhed.
- **Avanceret** (under **Flere felter**) - byg selv forespørgsler og formler under **Vælg metrikker**, også over dine egne metriknavne, for eksempel hukommelse i brug i procent af en enheds hukommelsesstørrelse. Brug **Gruppér efter** `device.id` for at bedømme hver enhed for sig.

### Tjek kriterierne

Åbn hvert kriterium under **Kriterier**, og tjek dets **Select Metric Variable**, **Aggregering**, **Betingelse** og **Tærskel**. En skabelon udfylder dem. Med **Custom Metric** eller **Avanceret** starter monitoren med [standardkriterierne](#standardkriterier), som kun opdager, at metrikken ikke sender data, så sæt din egen tærskel.

### Opret monitoren

Klik på **Opret monitor**. OneUptime åbner monitorens side og evaluerer den hvert minut. Hændelser og advarsler, den udsender, når dine vagtpolitikker, Slack, Microsoft Teams, e-mail, SMS og webhooks som enhver anden monitors.
:::

> [!TIP]
> For at sætte flere skabeloner op på én gang åbner du flåden fra **Produkter → Infrastruktur → IoT** og går til **Anbefalinger**. Vælg de skabeloner, du vil have, vælg, hvem der tilkaldes, og OneUptime opretter én monitor pr. skabelon.

## Monitorindstillinger

| Felt | Fane | Hvad det gør |
| --- | --- | --- |
| **IoT-flåde** | Alle | Påkrævet. Begrænser hver forespørgsel til `resource.iot.fleet.name`. |
| **Device ID** | Custom Metric, Avanceret | Valgfrit. Én enhed, via dens `device.id`, som `sensor-001`. |
| **Enhedstype** | Custom Metric, Avanceret | Valgfrit. De enheder, der rapporterer dette `iot.device.type`, som `sensor` eller `gateway`. |
| **IoT Metric** | Custom Metric | Én metrik fra [kataloget](#indsamlede-metrikker). |
| **Aggregering** | Custom Metric | Hvordan prøver kombineres: **Gennemsnit**, **Maksimum**, **Minimum**, **Sum** eller **Antal**. Starter ved metrikkens sædvanlige aggregering. |
| **Tidsinterval** | Alle | Det glidende vindue, forespørgslen læser, fra **Past 1 Minute** til **Past 365 Days**. En ny monitor starter ved **Past 1 Minute**; skabeloner sætter deres eget. |
| **Vælg metrikker** | Avanceret | Forespørgselsbyggeren: **Metrik**, **Aggreger efter**, **Filtrer efter attributter**, **Gruppér efter**, plus **Tilføj metrik** og **Tilføj formel** til at kombinere forespørgsler. |

Filtrene virker sammen: med et **Device ID** og en **Enhedstype** matcher en enhed af en anden type intet.

## Færdige advarselsskabeloner

Listen under **Hvad der skal advares om** tilbyder 5 skabeloner. Hver bygger en komplet monitor: metrikforespørgslen, en gruppering på `device.id`, et kriterium, der udløser, og et, der genopretter. Tærskler er udgangspunkter, du kan redigere.

Et kriterium udløser kun, når betingelsen gælder for hvert minut i dets vindue - undtagen **Device Offline**, som udløser ved den første måling under 1. Et tærskelkriterium genopretter 10 % forbi sin tærskel, så en værdi, der svinger omkring linjen, ikke skifter frem og tilbage.

| Skabelon | Kategori | Alvorlighed | Overvåger | Udløser når | Genopretter når |
| --- | --- | --- | --- | --- | --- |
| Device Offline | Tilgængelighed | Kritisk | `iot_device_up`, Min pr. `device.id`, seneste 30 minutter | En måling er under 1, eller en registreret enhed sender intet i hele vinduet | Tilbage på 1 |
| Low Battery | Strøm | Advarsel | `iot_battery_percent`, Avg pr. `device.id`, seneste 5 minutter | Under 20 % | Ved 22 % eller derover |
| Weak Signal | Forbindelse | Advarsel | `iot_signal_strength_dbm`, Avg pr. `device.id`, seneste 5 minutter | Under -100 dBm | Ved -90 dBm eller derover |
| High Temperature | Miljø | Kritisk | `iot_temperature_celsius`, Max pr. `device.id`, seneste 5 minutter | Over 70 °C | Ved 63 °C eller derunder |
| High CPU Usage | System | Advarsel | `iot_cpu_usage_ratio`, Avg pr. `device.id`, seneste 5 minutter | Over 0.9 (90 % af dens CPU) | Ved 0.81 eller derunder |

**Alvorlighed** er den label, vælgeren viser. Den hændelse og den advarsel, en skabelon opretter, starter på dit projekts mest alvorlige hændelses- og advarselsalvorlighed; skift dem i kriteriet.

- **Device Offline læser 30 minutter**, så en enhed, der rapporterer med få minutters mellemrum, ikke kaldes offline mellem to rapporter. En enhed, der rapporterer sjældnere end cirka hvert 15. minut, har brug for et længere vindue.
- **High Temperature bruger Max** i hvert minut, så en varm måling ikke skjules af køligere målinger i samme minut. Den skal stadig forblive varm i hvert minut af vinduet.
- **High CPU Usage sammenligner et forhold:** `iot_cpu_usage_ratio` går fra 0 til 1, så 0.9 er 90 %.

## Offline-registrering

**Device Offline** udløser, når en enhed rapporterer `iot_device_up = 0`. En død eller tavs enhed udløser den på tre måder:

| Hvordan | Hvad der sker |
| --- | --- |
| **Gatewayen rapporterer det** | Gatewayen eller collectoren sender `iot_device_up = 0` for en enhed, den ikke længere kan nå. |
| **MQTT Last Will** | En enhed, der er forbundet til OneUptimes MQTT-endpoint, registrerer en Last Will på sit emne `status`. Når enheden dør, sender brokeren `iot_device_up = 0` for den i det øjeblik, sessionen falder: ingen polling, ingen venten på en manglende rapport. Se [Send metrikker via MQTT](/docs/telemetry/iot-devices#afsendelse-af-metrikker-via-mqtt). |
| **Enheden er registreret** | En enhed i flådens **Enhedsregister** forventes. Når den intet sender i hele vinduet, behandler monitoren den, som om den rapporterede `0`, så den får sin egen hændelse, som løser sig selv, når enheden rapporterer igen. |

En registreret enhed bevares også som offline i flådens inventar, mens en uregistreret fjernes efter 15 minutters stilhed. Registrering af stilhed kræver politikken **Treat As Zero** for manglende data på kriteriet for `iot_device_up`, som Device Offline-monitorer oprettet fra skabelonen har. En Device Offline-monitor, der blev oprettet, før enhedsregistrering fandtes, skal have den sat manuelt eller oprettes igen fra skabelonen.

**Device Offline** bedømmer hver enhed ud fra dens seneste måling, så en enhed, der meldte sig nede og derefter oppe igen, er oppe ved næste kontrol. En Device Offline-monitor, der forbliver offline, indtil målingen om nede er 30 minutter gammel, blev oprettet, før skabelonen gjorde dette: vælg skabelonen igen under **Hvad der skal advares om** for at opdatere den.

> [!NOTE]
> En uregistreret enhed, der bliver tavs uden en Last Will eller en gatewayrapport, holder bare op med at sende data, og en monitor, der grupperer pr. enhed, kan ikke udpege den. Registrér dine enheder, eller giv en kritisk enhed sin egen monitor (**Custom Metric**, med dens **Device ID**), og sæt **Hvis ingen data** til **Trigger**. Registrering af stilhed kræver også, at mindst én anden enhed i flåden stadig rapporterer: en flåde, der går helt i sort, for eksempel under et gatewaynedbrud, udsender én hændelse for monitoren, ikke én pr. enhed.

## Indsamlede metrikker

Hver serie bærer enhedens label `device.id` og attributterne `iot.device.type` og `iot.device.kind`.

| Metrik | Enhed | Beskrivelse |
| --- | --- | --- |
| `iot_device_up` | — | 1, når enheden kører, 0, når den er nede eller offline. |
| `iot_battery_percent` | `%` | Resterende batteriladning, fra 0 til 100. Et faldende niveau betyder, at enheden snart holder op med at rapportere. |
| `iot_signal_strength_dbm` | `dBm` | Det trådløse signals styrke. Tættere på 0 er stærkere; et svagt signal kommer før tabte forbindelser. |
| `iot_temperature_celsius` | `°C` | Enhedens temperatur. En høj måling kan betyde overophedet hardware eller et problem omkring den. |
| `iot_cpu_usage_ratio` | `ratio` | CPU i brug, fra 0 til 1, hvor 1 er fuldt udnyttet. |
| `iot_memory_usage_bytes` | `bytes` | Hukommelse i brug. Sammenlign den med enhedens hukommelsesstørrelse for at se hukommelsespres. |
| `iot_uptime_seconds` | `s` | Hvor længe enheden har kørt. Falder til nul, når den genstarter. |

## Overvågningskriterier

Et kriterium sammenligner en af monitorens forespørgsler eller formler med en tærskel. En IoT-enhedsmonitors kriterier tilbyder én **Filtertype**, **Metrikværdi**: hver regel tjekker metrikværdien, med disse felter.

| Felt | Hvad det gør |
| --- | --- |
| **Filtertype** | Altid **Metrikværdi**, det eneste tjek, denne monitor tilbyder. |
| **Select Metric Variable** | Den forespørgsel eller formel, der skal tjekkes, efter dens variabelnavn. |
| **Aggregering** | Hvordan værdierne i vinduet bliver til ét svar: **Gennemsnit**, **Sum**, **Maksimumværdi**, **Minimumværdi**, **Alle værdier** (hver værdi skal matche, i hele vinduet) eller **Vilkårlig værdi** (én er nok). |
| **Betingelse** | **Større end**, **Mindre end**, **Større end eller lig med**, **Mindre end eller lig med**, **Lig med** eller **Ikke lig med** — eller en anomalibetingelse: **Unormalt høj**, **Unormalt lav** eller **Unormal**. **Har ingen data** passer, når forespørgslen intet sendte i vinduet, og **Har data**, når den sendte noget. **Forventes at stige over** og **Forventes at falde under** matcher, når metrikkens tendens i vinduet er forbi tærsklen ved udgangen af **Tidshorisont**. |
| **Tærskel** | Den værdi, der sammenlignes med. En enhedsliste står ved siden af, når metrikken har en enhed. Vises ikke for anomalibetingelser. |
| **Følsomhed** | Kun anomalibetingelser. **Lav** (4σ), **Mellem** (3σ, standarden) eller **Høj** (2σ). |
| **Baseline-vindue** | Kun anomalibetingelser. 14 dage (standarden), 28, 60 eller 90 dages historik. |
| **Hvis ingen data** | Under **Flere felter**. Hvad der sker, når en serie ingen prøver har i vinduet: **Ignore** (standarden) springer den over, **Treat As Zero** læser den som `0`, og **Trigger** får kriteriet til at matche. |

Anomalibetingelser sammenligner hver værdi med den samme time på ugen i baselinen. De forbliver i tilstanden "Learning", og udsender intet, indtil baseline-vinduet indeholder nok historik. Denne monitor filtrerer sine forespørgsler efter attributter, så hver forespørgsel, og hver serie i en grupperet forespørgsel, sammenlignes med sin egen historik, så langt tilbage som dine metrikker gemmes. Er det under to uger, forbliver en sum, en optælling eller en forespørgsel på et histogram i den tilstand for altid, og alt andet sammenlignes med alle metrikkens serier. En percentil af et histogram forbliver altid i den tilstand.

### Standardkriterier

En monitor, du ikke bygger ud fra en skabelon, starter med to kriterier:

| Rækkefølge | Kriterium | Matcher når | Så |
| --- | --- | --- | --- |
| 1 | Tjek, om _monitornavn_ er offline | Den første forespørgsel har ingen data i hele vinduet | Markerer monitoren som **Offline** og erklærer hændelsen "_monitornavn_ er offline", som løser sig selv, når monitoren kommer sig. |
| 2 | Tjek, om _monitornavn_ er online | Den første forespørgsel har data | Markerer monitoren som **I drift**. |

> [!IMPORTANT]
> En værdi på `0` er data, så en metrik, der ofte er nul, som genstarter eller fejl, gør ikke monitoren offline. For at få en advarsel om en værdi skal du starte fra en skabelon eller tilføje et kriterium med en tærskel. Når der slet ikke kommer data, og intet kriterium passer, beholder monitoren sin status, og åbne hændelser forbliver åbne: stilhed er ikke en bedring. Det samme gælder én registreret enhed, der bliver tavs, mens andre rapporterer, indtil den rapporterer igen eller har været tavs i 24 timer. Tid, hvor OneUptime selv ikke modtog data, tæller aldrig som manglende data: en kontrol, hvis vindue indeholder den, venter i stedet, som [Når OneUptime ikke modtager data](/docs/monitor/when-oneuptime-is-not-receiving) forklarer.

## Terraform

[OneUptimes Terraform-provider](/docs/terraform/monitor-steps) bærer konfigurationen af et trin i en IoT-enhedsmonitor i attributten `iot_monitor`: den rå JSON for konfigurationen `iotMonitor` (`fleetIdentifier`, `resourceFilters`, `metricViewConfig`, `rollingTime`), skrevet med `jsonencode()`:

```hcl title="main.tf"
monitor_steps = [{
  iot_monitor = jsonencode({
    fleetIdentifier = "building-a-sensors"
    resourceFilters = {}
    rollingTime     = "Past 5 Minutes"
    metricViewConfig = {
      queryConfigs = [{
        metricAliasData = { metricVariable = "battery_percent", title = "Battery", description = "", legend = "" }
        metricQueryData = {
          filterData = {
            metricName     = "iot_battery_percent"
            attributes     = {}
            aggegationType = "Avg"
            aggregateBy    = {}
          }
          groupByAttributeKeys = ["device.id"]
        }
      }]
      formulaConfigs = []
    }
  })
  criteria = [ /* ... */ ]
}]
```

`fleetIdentifier` er flådens `iot.fleet.name`, ikke dens OneUptime-ID.

## Fejlfinding

:::details Flåden står ikke på listen IoT Fleet
Flåder registrerer sig selv ud fra enhedernes data. Tjek, at enhederne sender `iot.fleet.name`, og følg [vejledningen til IoT-enheder](/docs/telemetry/iot-devices) for at bekræfte, at data kommer frem.
:::

:::details Én hændelse udløses for hele flåden i stedet for én pr. enhed
Forespørgslen er ikke grupperet. Monitorer med **Custom Metric** bedømmer flåden som helhed; brug en skabelon, eller **Avanceret** med **Gruppér efter** `device.id`.
:::

:::details En enhed døde, men Device Offline udløste ikke
Enheden sendte ingen Last Will, og ingen gateway rapporterede den, så den blev bare tavs. Registrér den under flådens **Enhedsregister**, og tjek, at **Hvis ingen data** på kriteriet for `iot_device_up` står på **Treat As Zero**. Se [Offline-registrering](#offline-registrering).
:::

:::details Device Offline udløser for enheder, der har det fint
De rapporterer sjældnere, end vinduet på 30 minutter dækker, så nogle vinduer indeholder intet fra dem. Forlæng **Tidsinterval**, eller lad enhederne rapportere oftere. På WebSocket-MQTT-endpointet skal du holde MQTT-keepalive under 5 minutter: OneUptime lukker inaktive WebSocket-forbindelser efter 300 sekunder, hvilket sender Last Will.
:::

:::details En skabelon viser ingen data
Skabelonerne læser `iot_*`-metriknavnene præcist og grupperer efter labelen `device.id`. Sammenlign, hvad dine enheder sender, på flådens side **Metrikker**, med [metrikkonventionerne](/docs/telemetry/iot-devices#metrikkonventioner).
:::

## Næste skridt

:::cards
- [IoT-enheder](/docs/telemetry/iot-devices): Send enhedsmetrikker over OpenTelemetry eller MQTT.
- [Metrik-monitor](/docs/monitor/metrics-monitor): Advar på enhver metrik, ikke kun IoT-metrikker.
- [Hændelse- og advarselsskabeloner](/docs/monitor/incident-alert-templating): Sæt enhedens ID i hændelsestitler.
:::
