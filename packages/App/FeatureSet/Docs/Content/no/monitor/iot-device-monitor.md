# IoT-enhetsmonitor

En IoT-enhetsmonitor følger med på én flåte av enheter og sier fra når en enhet går offline, batteriet blir svakt, signalet svekkes, den blir overopphetet, eller CPU-en forblir opptatt. Den leser `iot_*`-målingene enhetene dine sender til OneUptime over OpenTelemetry eller MQTT, så ingenting sjekkes utenfra, og ingen sonde er involvert.

:::cards
- [Opprett monitoren](#opprett-en-iot-enhetsmonitor): Seks trinn i dashbordet.
- [Maler](#ferdige-varslingsmaler): Fem ferdige varsler, én hendelse per enhet.
- [Offline-deteksjon](#offline-deteksjon): Hvordan en død eller taus enhet oppdages.
- [Målinger](#innsamlede-målinger): `iot_*`-seriene monitoren leser.
:::

## Slik fungerer det

Enhetene dine, eller gatewayen de snakker med, sender målingene sine til OneUptime: over OpenTelemetry eller rett til OneUptimes MQTT-endepunkt. Hver måling bærer flåtens navn, `iot.fleet.name`, og enhetens egen ID, `device.id`. De første dataene registrerer flåten.

En IoT-enhetsmonitor er knyttet til én flåte. Hvert minutt kjører den spørringen sin på den flåtens målinger og sammenligner resultatet med kriteriene sine. Malene grupperer etter `device.id`, så 30 sensorer som er offline, åpner 30 hendelser, som hver nevner enheten sin og hver løser seg selv når enheten kommer seg.

```mermaid title="Fra en enhet til en hendelse"
flowchart TB
    subgraph field["Enhetene dine"]
        direction LR
        device["Enhet"] --> gateway["Gateway eller<br/>OpenTelemetry-SDK"]
        device2["Enhet"] --> mqtt["OneUptime MQTT"]
    end
    gateway -->|"IoT-målinger over OTLP"| oneuptime["OneUptime"]
    mqtt --> oneuptime
    oneuptime -->|"første data"| registered["Flåte registrert"]
    oneuptime --> monitor["IoT-enhetsmonitor"]
    monitor -->|"hvert minutt, per enhet"| criteria{"Kriterier oppfylt?"}
    criteria -->|"ja"| incident["Hendelse eller varsel<br/>for den enheten"]
    criteria -->|"nei"| online["Monitor online"]
```

## Før du begynner

- **Få enhetene dine til å sende data.** [Veiledningen for IoT-enheter](/docs/telemetry/iot-devices) viser hvordan du sender målinger med en OpenTelemetry-SDK eller -Collector, eller over MQTT.
- **Sjekk at flåten er registrert.** Den vises under **Produkter → Infrastruktur → IoT → Alle flåter**, oppkalt etter `iot.fleet.name` som enhetene sender.
- **Registrer enhetene du forventer**, under flåtens **Enhetsregister**, for å få beskjed når en blir taus: se [Offline-deteksjon](#offline-deteksjon).

## Opprett en IoT-enhetsmonitor

:::steps
### Start en ny monitor

Gå til **Monitorer**, og klikk på **Opprett monitor**.

### Velg IoT-enhet

Klikk på **Flere monitortyper** under **Monitortype**, og velg **IoT-enhet** under **Infrastruktur**, eller skriv `iot` i søkefeltet. Skriv inn et **Navn** - det brukes i titlene på hendelser og varsler - og klikk på **Neste**.

### Velg flåten

Velg flåten i **IoT-flåte** under **IoT Monitor Configuration**. Hver flåte som har sendt data, står i listen. Når du har valgt, viser en linje under feltet om det kommer data. **Legg til IoT-flåte** åpner oppsettstrinn med nøklene dine fylt inn, som venter på de første dataene.

### Velg hva som skal overvåkes

En ny monitor starter med **Device Offline** under **Hva det skal varsles om**. Slik overvåker du noe annet:

- **Endre** - velg en annen [mal](#ferdige-varslingsmaler). Den setter målingen, aggregeringen, tidsintervallet, en gruppering på `device.id` og tersklene og erstatter kriteriene nedenfor med sine egne. Du kan fortsatt endre **Tidsintervall**.
- **Custom Metric** (under **Flere felt**) - velg én måling i **IoT Metric**, og sett deretter **Aggregering** og **Tidsintervall**. [Filtrene](#monitorinnstillinger) snevrer den inn til én enhet eller én enhetstype. En egendefinert måling grupperes ikke: den vurderer flåten som helhet.
- **Avansert** (under **Flere felt**) - bygg spørringer og formler selv under **Velg målinger**, også over dine egne målingsnavn, for eksempel minne i bruk i prosent av en enhets minnestørrelse. Bruk **Grupper etter** `device.id` for å vurdere hver enhet for seg.

### Sjekk kriteriene

Åpne hvert kriterium under **Kriterier**, og sjekk **Select Metric Variable**, **Aggregering**, **Betingelse** og **Terskel**. En mal fyller dem ut. Med **Custom Metric** eller **Avansert** starter monitoren med [standardkriteriene](#standardkriterier), som bare oppdager at målingen ikke sender data, så sett din egen terskel.

### Opprett monitoren

Klikk på **Opprett monitor**. OneUptime åpner monitorens side og evaluerer den hvert minutt. Hendelser og varsler den sender ut, når vaktreglene dine, Slack, Microsoft Teams, e-post, SMS og webhooks som for enhver annen monitor.
:::

> [!TIP]
> For å sette opp flere maler på én gang åpner du flåten fra **Produkter → Infrastruktur → IoT** og går til **Anbefalinger**. Velg malene du vil ha, velg hvem som skal tilkalles, og OneUptime oppretter én monitor per mal.

## Monitorinnstillinger

| Felt | Fane | Hva det gjør |
| --- | --- | --- |
| **IoT-flåte** | Alle | Påkrevd. Begrenser hver spørring til `resource.iot.fleet.name`. |
| **Device ID** | Custom Metric, Avansert | Valgfritt. Én enhet, via `device.id`, som `sensor-001`. |
| **Enhetstype** | Custom Metric, Avansert | Valgfritt. Enhetene som rapporterer denne `iot.device.type`, som `sensor` eller `gateway`. |
| **IoT Metric** | Custom Metric | Én måling fra [katalogen](#innsamlede-målinger). |
| **Aggregering** | Custom Metric | Hvordan prøver kombineres: **Gjennomsnitt**, **Maksimum**, **Minimum**, **Sum** eller **Antall**. Starter på målingens vanlige aggregering. |
| **Tidsintervall** | Alle | Det glidende vinduet spørringen leser, fra **Past 1 Minute** til **Past 365 Days**. En ny monitor starter på **Past 1 Minute**; maler setter sitt eget. |
| **Velg målinger** | Avansert | Spørringsbyggeren: **Måling**, **Aggreger etter**, **Filtrer etter attributter**, **Grupper etter**, pluss **Legg til måling** og **Legg til formel** for å kombinere spørringer. |

Filtrene virker sammen: med en **Device ID** og en **Enhetstype** samsvarer en enhet av en annen type ikke med noe.

## Ferdige varslingsmaler

Listen under **Hva det skal varsles om** tilbyr 5 maler. Hver bygger en komplett monitor: målingsspørringen, en gruppering på `device.id`, et kriterium som utløser og et som gjenoppretter. Terskler er utgangspunkter du kan redigere.

Et kriterium utløser bare når betingelsen gjelder for hvert minutt i vinduet - unntatt **Device Offline**, som utløser ved den første målingen under 1. Et terskelkriterium gjenoppretter 10 % forbi terskelen, så en verdi som svinger rundt linjen, ikke skifter fram og tilbake.

| Mal | Kategori | Alvorlighetsgrad | Overvåker | Utløser når | Gjenoppretter når |
| --- | --- | --- | --- | --- | --- |
| Device Offline | Tilgjengelighet | Kritisk | `iot_device_up`, Min per `device.id`, siste 30 minutter | En måling er under 1, eller en registrert enhet sender ingenting i hele vinduet | Tilbake på 1 |
| Low Battery | Strøm | Advarsel | `iot_battery_percent`, Avg per `device.id`, siste 5 minutter | Under 20 % | Ved 22 % eller mer |
| Weak Signal | Tilkobling | Advarsel | `iot_signal_strength_dbm`, Avg per `device.id`, siste 5 minutter | Under -100 dBm | Ved -90 dBm eller mer |
| High Temperature | Miljø | Kritisk | `iot_temperature_celsius`, Max per `device.id`, siste 5 minutter | Over 70 °C | Ved 63 °C eller mindre |
| High CPU Usage | System | Advarsel | `iot_cpu_usage_ratio`, Avg per `device.id`, siste 5 minutter | Over 0.9 (90 % av CPU-en) | Ved 0.81 eller mindre |

**Alvorlighetsgrad** er etiketten velgeren viser. Hendelsen og varselet en mal oppretter, starter på prosjektets mest alvorlige hendelses- og varslingsgrad; endre dem i kriteriet.

- **Device Offline leser 30 minutter**, så en enhet som rapporterer med noen minutters mellomrom, ikke kalles offline mellom to rapporter. En enhet som rapporterer sjeldnere enn omtrent hvert 15. minutt, trenger et lengre vindu.
- **High Temperature bruker Max** i hvert minutt, så en varm måling ikke skjules av kjøligere målinger i samme minutt. Den må likevel forbli varm i hvert minutt av vinduet.
- **High CPU Usage sammenligner et forhold:** `iot_cpu_usage_ratio` går fra 0 til 1, så 0.9 er 90 %.

## Offline-deteksjon

**Device Offline** utløser når en enhet rapporterer `iot_device_up = 0`. En død eller taus enhet utløser den på tre måter:

| Hvordan | Hva som skjer |
| --- | --- |
| **Gatewayen rapporterer det** | Gatewayen eller collectoren sender `iot_device_up = 0` for en enhet den ikke lenger kan nå. |
| **MQTT Last Will** | En enhet som er koblet til OneUptimes MQTT-endepunkt, registrerer en Last Will på emnet `status`. Når enheten dør, sender brokeren `iot_device_up = 0` for den i det øyeblikket økten faller: ingen avspørring, ingen venting på en manglende rapport. Se [Sende målinger via MQTT](/docs/telemetry/iot-devices#sende-målinger-via-mqtt). |
| **Enheten er registrert** | En enhet i flåtens **Enhetsregister** forventes. Når den ikke sender noe i hele vinduet, behandler monitoren den som om den rapporterte `0`, så den får sin egen hendelse, som løser seg selv når enheten rapporterer igjen. |

En registrert enhet beholdes også som offline i flåtens inventar, mens en uregistrert fjernes etter 15 minutter med stillhet. Deteksjon av stillhet krever regelen **Treat As Zero** for manglende data på kriteriet for `iot_device_up`, som Device Offline-monitorer opprettet fra malen har. En Device Offline-monitor som ble opprettet før enhetsregistrering fantes, må få den satt manuelt eller opprettes på nytt fra malen.

**Device Offline** vurderer hver enhet ut fra den siste målingen, så en enhet som meldte seg nede og deretter oppe igjen, er oppe ved neste kontroll. En Device Offline-monitor som forblir offline til målingen om nede er 30 minutter gammel, ble opprettet før malen gjorde dette: velg malen på nytt under **Hva det skal varsles om** for å oppdatere den.

> [!NOTE]
> En uregistrert enhet som blir taus uten en Last Will eller en gatewayrapport, slutter bare å sende data, og en monitor som grupperer per enhet, kan ikke peke den ut. Registrer enhetene dine, eller gi en kritisk enhet sin egen monitor (**Custom Metric**, med dens **Device ID**), og sett **Hvis ingen data** til **Utløser**. Deteksjon av stillhet krever også at minst én annen enhet i flåten fortsatt rapporterer: en flåte som blir helt mørk, for eksempel under et gatewaybrudd, sender ut én hendelse for monitoren, ikke én per enhet.

## Innsamlede målinger

Hver serie bærer enhetens etikett `device.id` og attributtene `iot.device.type` og `iot.device.kind`.

| Måling | Enhet | Beskrivelse |
| --- | --- | --- |
| `iot_device_up` | — | 1 når enheten kjører, 0 når den er nede eller offline. |
| `iot_battery_percent` | `%` | Gjenværende batterilading, fra 0 til 100. Et fallende nivå betyr at enheten snart slutter å rapportere. |
| `iot_signal_strength_dbm` | `dBm` | Styrken på det trådløse signalet. Nærmere 0 er sterkere; et svakt signal kommer før tapte tilkoblinger. |
| `iot_temperature_celsius` | `°C` | Enhetens temperatur. En høy måling kan bety overopphetet maskinvare eller et problem rundt den. |
| `iot_cpu_usage_ratio` | `ratio` | CPU i bruk, fra 0 til 1, der 1 er full utnyttelse. |
| `iot_memory_usage_bytes` | `bytes` | Minne i bruk. Sammenlign det med enhetens minnestørrelse for å se minnepress. |
| `iot_uptime_seconds` | `s` | Hvor lenge enheten har kjørt. Faller til null når den starter på nytt. |

## Overvåkingskriterier

Et kriterium sammenligner en av monitorens spørringer eller formler med en terskel. Kriteriene til en IoT-enhetsmonitor tilbyr én **Filtertype**, **Målingsverdi**: hver regel sjekker målingsverdien, med disse feltene.

| Felt | Hva det gjør |
| --- | --- |
| **Filtertype** | Alltid **Målingsverdi**, den eneste sjekken denne monitoren tilbyr. |
| **Select Metric Variable** | Spørringen eller formelen som skal sjekkes, etter variabelnavnet. |
| **Aggregering** | Hvordan verdiene i vinduet blir til ett svar: **Gjennomsnitt**, **Sum**, **Maksimumsverdi**, **Minimumsverdi**, **Alle verdier** (hver verdi må samsvare, i hele vinduet) eller **Minst én verdi** (én er nok). |
| **Betingelse** | **Større enn**, **Mindre enn**, **Større enn eller lik**, **Mindre enn eller lik**, **Lik** eller **Ikke lik** — eller en anomalibetingelse: **Unormalt høy**, **Unormalt lav** eller **Avvikende**. **Ingen data** stemmer når spørringen ikke ga noe i vinduet, og **Har data** når den ga noe. **Ventes å stige over** og **Ventes å falle under** treffer når målingens trend i vinduet er forbi terskelen ved slutten av **Tidshorisont**. |
| **Terskel** | Verdien det sammenlignes med. En enhetsliste står ved siden av når målingen har en enhet. Vises ikke for anomalibetingelser. |
| **Følsomhet** | Bare anomalibetingelser. **Lav** (4σ), **Middels** (3σ, standarden) eller **Høy** (2σ). |
| **Grunnlinjevindu** | Bare anomalibetingelser. 14 dager (standarden), 28, 60 eller 90 dagers historikk. |
| **Hvis ingen data** | Under **Flere felt**. Hva som skjer når en serie ikke har noen prøver i vinduet: **Ignore** (standarden) hopper over den, **Treat As Zero** leser den som `0`, og **Utløser** får kriteriet til å samsvare. |

Anomalibetingelser sammenligner hver verdi med den samme timen i uken i grunnlinjen. De blir værende i tilstanden "Learning", og sender ikke ut noe, til grunnlinjevinduet inneholder nok historikk. Denne monitoren filtrerer spørringene sine etter attributter, så hver spørring, og hver serie i en gruppert spørring, sammenlignes med sin egen historikk, så langt tilbake som målingene dine beholdes. Er det under to uker, blir en sum, en telling eller en spørring på et histogram værende i den tilstanden for alltid, og alt annet sammenlignes med alle seriene til målingen. En persentil av et histogram blir alltid værende i den tilstanden.

### Standardkriterier

En monitor du ikke bygger fra en mal, starter med to kriterier:

| Rekkefølge | Kriterium | Samsvarer når | Så |
| --- | --- | --- | --- |
| 1 | Sjekk om _monitornavn_ er offline | Den første spørringen har ingen data i hele vinduet | Markerer monitoren som **Offline** og erklærer hendelsen "_monitornavn_ er offline", som løser seg selv når monitoren kommer seg. |
| 2 | Sjekk om _monitornavn_ er tilkoblet | Den første spørringen har data | Markerer monitoren som **I drift**. |

> [!IMPORTANT]
> En verdi på `0` er data, så en måling som ofte er null, som omstarter eller feil, gjør ikke monitoren offline. For å få varsel om en verdi, start fra en mal eller legg til et kriterium med en terskel. Når ingen data kommer i det hele tatt og ingen kriterier passer, beholder monitoren statusen sin, og åpne hendelser forblir åpne: stillhet er ikke bedring. Det samme gjelder én registrert enhet som blir taus mens andre rapporterer, til den rapporterer igjen eller har vært taus i 24 timer. Tid da OneUptime selv ikke mottok data, regnes aldri som manglende data: en sjekk der vinduet inneholder slik tid, venter i stedet, slik [Når OneUptime ikke mottar data](/docs/monitor/when-oneuptime-is-not-receiving) forklarer.

## Terraform

[OneUptimes Terraform-provider](/docs/terraform/monitor-steps) bærer konfigurasjonen av et trinn i en IoT-enhetsmonitor i attributtet `iot_monitor`: den rå JSON-en for konfigurasjonen `iotMonitor` (`fleetIdentifier`, `resourceFilters`, `metricViewConfig`, `rollingTime`), skrevet med `jsonencode()`:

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

`fleetIdentifier` er flåtens `iot.fleet.name`, ikke dens OneUptime-ID.

## Feilsøking

:::details Flåten står ikke i listen IoT Fleet
Flåter registrerer seg selv ut fra enhetenes data. Sjekk at enhetene sender `iot.fleet.name`, og følg [veiledningen for IoT-enheter](/docs/telemetry/iot-devices) for å bekrefte at data kommer fram.
:::

:::details Én hendelse utløses for hele flåten i stedet for én per enhet
Spørringen er ikke gruppert. Monitorer med **Custom Metric** vurderer flåten som helhet; bruk en mal, eller **Avansert** med **Grupper etter** `device.id`.
:::

:::details En enhet døde, men Device Offline utløste ikke
Enheten sendte ingen Last Will, og ingen gateway rapporterte den, så den ble bare taus. Registrer den under flåtens **Enhetsregister**, og sjekk at **Hvis ingen data** på kriteriet for `iot_device_up` står på **Treat As Zero**. Se [Offline-deteksjon](#offline-deteksjon).
:::

:::details Device Offline utløser for enheter som er i orden
De rapporterer sjeldnere enn vinduet på 30 minutter dekker, så noen vinduer inneholder ingenting fra dem. Forleng **Tidsintervall**, eller la enhetene rapportere oftere. På WebSocket-MQTT-endepunktet holder du MQTT-keepalive under 5 minutter: OneUptime lukker inaktive WebSocket-tilkoblinger etter 300 sekunder, noe som sender Last Will.
:::

:::details En mal viser ingen data
Malene leser `iot_*`-målingsnavnene nøyaktig og grupperer etter etiketten `device.id`. Sammenlign det enhetene dine sender, på flåtens side **Målinger**, med [målingskonvensjonene](/docs/telemetry/iot-devices#målingskonvensjoner).
:::

## Neste steg

:::cards
- [IoT-enheter](/docs/telemetry/iot-devices): Send enhetsmålinger over OpenTelemetry eller MQTT.
- [Målingsmonitor](/docs/monitor/metrics-monitor): Varsle på hvilken som helst måling, ikke bare IoT-målinger.
- [Hendelse- og varslingsmaler](/docs/monitor/incident-alert-templating): Sett enhetens ID i hendelsestitler.
:::
