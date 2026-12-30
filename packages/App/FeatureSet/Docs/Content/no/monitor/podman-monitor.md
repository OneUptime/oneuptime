# Podman-monitor

En Podman-monitor overvåker containerne på én Podman-vert og sier fra når en container går varm, går tom for minne eller stadig starter på nytt. Den leser målingene som OneUptimes Podman-agent sender fra verten, så ingenting undersøkes utenfra: installer agenten, og opprett deretter monitoren fra en mal eller din egen spørring.

:::cards
- [Opprett monitoren](#opprett-en-podman-monitor): Seks trinn i dashbordet.
- [Maler](#ferdige-varslingsmaler): Seks ferdige varsler, én hendelse per container.
- [Målinger](#innsamlede-målinger): Hva agenten samler inn, og hva hver måling betyr.
- [Logger](#innsamlede-logger): Containerlogger og loggdriveren de trenger.
:::

## Slik fungerer det

OneUptimes Podman-agent kjører som en container på verten. Hvert 30. sekund leser den containerstatistikk gjennom Podmans Docker-kompatible API-socket, følger containernes loggfiler og sender begge deler til OneUptime over OTLP. De første dataene fra en vert registrerer den i OneUptime.

En Podman-monitor er knyttet til én vert. Hvert minutt kjører den spørringen sin over vertens containermålinger og sammenligner resultatet med kriteriene sine.

```mermaid title="Fra en Podman-vert til en hendelse"
flowchart TB
    subgraph host["Podman-verten din"]
        direction LR
        containers["Containere"] --> agent["OneUptimes Podman-agent"]
    end
    agent -->|"målinger og logger over OTLP"| oneuptime["OneUptime"]
    oneuptime -->|"første data"| registered["Podman-vert registrert"]
    oneuptime --> monitor["Podman-monitor"]
    monitor -->|"hvert minutt"| criteria{"Kriterier oppfylt?"}
    criteria -->|"ja"| incident["Hendelse eller varsel"]
    criteria -->|"nei"| online["Monitor tilkoblet"]
```

## Før du begynner

- **Installer Podman-agenten** på verten. [Veiledningen for Podman-agenten](/docs/telemetry/podman-host) dekker installasjon, oppgradering og kontroll. Agenten trenger Podmans API-socket på `/run/podman/podman.sock`.
- **Kontroller at verten er registrert.** Den vises under **Produkter → Infrastruktur → Podman → Alle verter**, oppkalt etter agentens `PODMAN_HOST_NAME`, så snart de første dataene kommer.
- **For containerlogger** må containerne kjøre med loggdriveren `k8s-file`. Se [Krav til loggdriveren](#krav-til-loggdriveren).

## Opprett en Podman-monitor

:::steps
### Start en ny monitor

Gå til **Monitorer** og klikk på **Opprett monitor**.

### Velg Podman-container

Klikk på **Flere monitortyper** under **Monitortype**, og velg **Podman-container** under **Infrastruktur**, eller skriv `podman` i søkefeltet. Skriv inn et **Navn** – det brukes i titler på hendelser og varsler – og klikk på **Neste**.

### Velg verten

Velg verten i **Podman-vert** under **Podman Monitor Configuration**. Hver vert som har sendt data, står i listen. Når du har valgt, viser en linje under feltet om det kommer data. **Legg til Podman-vert** åpner oppsettstrinn med nøklene dine fylt inn, som venter på de første dataene.

### Velg hva som skal overvåkes

En ny monitor starter med **Host Stopped Reporting** under **Hva det skal varsles om**. Slik overvåker du noe annet:

- **Endre** – velg en annen [mal](#ferdige-varslingsmaler). Den angir målingen, aggregeringen, tidsintervallet og tersklene, og erstatter kriteriene nedenfor med sine egne. Du kan fortsatt endre **Tidsintervall**.
- **Custom Metric** (under **Flere felt**) – velg én måling i **Podman Metric**, og angi deretter **Aggregering** og **Tidsintervall**. **Containernavn** og **Container-bilde** snevrer den inn til bestemte containere.
- **Avansert** (under **Flere felt**) – bygg spørringer og formler selv under **Velg målinger**. Bruk **Grupper etter** `resource.container.name` for å vurdere hver container for seg.

### Kontroller kriteriene

Åpne hvert kriterium under **Kriterier** og kontroller **Måling**, **Aggregering**, **Betingelse** og **Terskel**. En mal fyller inn disse. Med **Custom Metric** eller **Avansert** starter monitoren med [standardkriteriene](#standardkriterier), som bare merker at målingen ikke sender data, så angi din egen terskel.

### Opprett monitoren

Klikk på **Opprett monitor**. OneUptime åpner monitorens side og evaluerer den hvert minutt. Hendelser og varsler den åpner, vises også på vertens sider **Hendelser** og **Varsler**.
:::

> [!TIP]
> For å sette opp flere maler samtidig åpner du verten fra **Produkter → Infrastruktur → Podman** og går til **Anbefalinger**. Velg malene du vil ha og hvem som skal varsles, så oppretter OneUptime én monitor per mal.

## Monitorinnstillinger

| Felt | Fane | Hva det gjør |
| --- | --- | --- |
| **Podman-vert** | Alle | Påkrevd. Avgrenser hver spørring til vertens `resource.host.name`. OneUptime legger også til `resource.container.runtime = podman` i hver spørring. |
| **Podman Metric** | Custom Metric | Én måling fra agentens katalog, gruppert som CPU, minne, nettverk, blokk-I/O og container. |
| **Containernavn** | Custom Metric, Avansert | Valgfritt. Nøyaktig samsvar med `resource.container.name`, for eksempel `my-container`. |
| **Container-bilde** | Custom Metric, Avansert | Valgfritt. Nøyaktig samsvar med `resource.container.image.name`, for eksempel `nginx:latest`. |
| **Aggregering** | Custom Metric | Hvordan målinger kombineres: **Gjennomsnitt**, **Maksimum**, **Minimum**, **Sum** eller **Antall**. Starter på målingens vanlige aggregering. |
| **Tidsintervall** | Alle | Det glidende vinduet spørringen leser, fra **Past 1 Minute** til **Past 365 Days**. En ny monitor starter på **Past 1 Minute**; maler angir sitt eget. |
| **Velg målinger** | Avansert | Spørringsbyggeren: **Måling**, **Aggreger etter**, **Filtrer etter attributter**, **Grupper etter**, pluss **Legg til måling** og **Legg til formel** for å kombinere spørringer. |

## Ferdige varslingsmaler

Listen under **Hva det skal varsles om** tilbyr seks maler. Hver bygger en komplett monitor: en spørring, et kriterium som utløses, og et som gjenoppretter. Alle maler unntatt **Host Stopped Reporting** grupperer spørringen sin etter `resource.container.name`, så hver container vurderes for seg og får sin egen hendelse og sitt eget varsel. Tersklene er utgangspunkter du kan redigere.

Et kriterium utløses bare når betingelsen gjelder i hvert minutt av vinduet, og det gjenoppretter 10 % forbi terskelen, slik at en verdi som svever ved grensen, ikke blafrer.

| Mal | Alvorlighetsgrad | Overvåker | Utløses når | Gjenoppretter når |
| --- | --- | --- | --- | --- |
| Host Stopped Reporting | Kritisk | `container.memory.percent`, Count over alle containere på verten, siste 10 minutter | Ingen data i hele vinduet | Data kommer inn igjen |
| High Container CPU Usage | Advarsel | `container.cpu.utilization`, Avg per container, siste 5 minutter | Over 80 (% av én kjerne) | På eller under 72 |
| High Container Memory Usage | Advarsel | `container.memory.percent`, Avg per container, siste 5 minutter | Over 85 % | På eller under 76,5 % |
| Container Restart Loop | Kritisk | `container.restarts.increase`, Sum per container, siste 15 minutter | Mer enn 3 omstarter i vinduet (Sum) | 2,7 eller færre |
| High Container Process Count | Advarsel | `container.pids.count`, Max per container, siste 5 minutter | Over 2000 | På eller under 1800 |
| Container Restarted (Low Uptime) | Kritisk | `container.uptime`, Min per container, siste 1 minutt | Under 120 sekunder | På eller over 132 sekunder |

**Alvorlighetsgrad** er etiketten velgeren viser. Hendelsen og varselet en mal oppretter, starter på prosjektets mest alvorlige hendelses- og varslingsgrad; endre dem i kriteriene.

**Host Stopped Reporting** utløses når ingenting kommer fra verten på ti minutter: verten er nede, eller agenten har stoppet, mistet ruten sin til OneUptime eller fått tokenet sitt tilbakekalt. Den løses når data kommer tilbake. Når data stopper, har de andre malene ingenting å sammenligne og beholder sin siste status, så det er denne som sier fra. En vert uten andre containere rapporterer likevel, fordi agenten kjører som en container og rapporterer sin egen container.

De to prosentmalene bruker **Gjennomsnitt**: målingene deres er allerede prosenter per container, så gjennomsnittet for et minutt er den vedvarende verdien. Prosessantallet bruker **Maximum**, der én måling over grensen er signalet.

> [!NOTE]
> `container.cpu.utilization` er tallet `podman stats` skriver ut, i snitt over agentens intervall på 30 sekunder: 100 % er én hel CPU-kjerne, ikke containerens samlede CPU-tildeling. En container som har fått flere kjerner, ligger godt over 100 mens den er frisk, så hev terskelen for slike.

> [!NOTE]
> `container.restarts` er en løpende total som Podman holder, helt til en manuell omstart eller en gjenopprettet container starter den på nytt fra 0, så agenten sender også `container.restarts.increase` med hver måling: omstartene siden dens forrige måling av containeren. **Container Restart Loop** legger dem sammen, som på Docker, så den teller hver omstart, uansett hvor langt det er mellom målingene, og en manuell omstart teller ikke. En eldre agent sender ikke `container.restarts.increase`: [oppgrader den](/docs/telemetry/podman-host#oppgradere-agenten) først. En monitor som ble laget fra malen før det, leser hvor mye `container.restarts` vokste innenfor hvert minutt, og går dermed glipp av omtrent halvparten av omstartene i en løkke: slett den og opprett malen på nytt.

> [!CAUTION]
> `container.uptime` finnes bare for kjørende containere. En container som stopper og forblir stoppet, sender ingen data, så **Container Restarted (Low Uptime)** fanger omstarter og nye utrullinger, ikke en permanent nedstengning. En container som er ment å kjøre i mindre enn to minutter, forblir i varslingstilstand hele levetiden.

Det finnes ingen mal for CPU-struping. Strupemålingene agenten samler inn, bare vokser, og et varsel om «strupet i det hele tatt» ville utløses én gang og aldri opphøre. Begge samles fortsatt inn, så du kan vise dem i diagrammer.

## Innsamlede målinger

Agenten bruker OpenTelemetry-mottakeren `docker_stats`, rettet mot Podmans Docker-kompatible socket, `/run/podman/podman.sock`, hvert 30. sekund. Hver containers målinger bærer identiteten dens som ressursattributter: `resource.container.name`, `resource.container.image.name`, `resource.container.id`, `resource.container.runtime` (`podman`) og `resource.host.name`.

### CPU

| Måling | Beskrivelse |
| --- | --- |
| `container.cpu.utilization` | CPU containeren brukte i hvert intervall på 30 sekunder, der 100 % er én hel CPU-kjerne. |
| `container.cpu.usage.total` | Brukt CPU-tid siden containeren startet, i nanosekunder. En teller over hele levetiden. |
| `container.cpu.throttling_data.throttled_time` | Nanosekunder containeren har blitt strupet av CPU-grensen sin. En teller over hele levetiden. |
| `container.cpu.throttling_data.throttled_periods` | Struperioder siden containeren startet. En teller over hele levetiden. |

### Minne

| Måling | Beskrivelse |
| --- | --- |
| `container.memory.usage.total` | Minne i bruk, i byte. |
| `container.memory.usage.limit` | Minnegrense, i byte. |
| `container.memory.percent` | Minnebruk som prosentandel av containerens grense, eller av vertens minne når containeren ikke har noen grense. |

### Nettverk

| Måling | Beskrivelse |
| --- | --- |
| `container.network.io.usage.rx_bytes` | Mottatte byte. En teller over hele levetiden. |
| `container.network.io.usage.tx_bytes` | Sendte byte. En teller over hele levetiden. |

### Blokk-I/O

| Måling | Beskrivelse |
| --- | --- |
| `container.blockio.io_service_bytes_recursive` | Byte lest og skrevet på hver blokkenhet siden containeren startet, delt etter `operation` (`read`, `write`). En teller over hele levetiden. Listen tilbyr den filtrert på lesing og på skriving. |

### Container

| Måling | Beskrivelse |
| --- | --- |
| `container.uptime` | Sekunder siden containeren startet. Bare kjørende containere rapporterer den. |
| `container.restarts` | Antall ganger containeren har startet på nytt. En løpende sum. |
| `container.restarts.increase` | Omstarter siden agentens forrige måling av containeren, sendt med hver måling. Summen over et vindu er omstartene i det, så varsle på denne i stedet for den løpende totalen. |
| `container.pids.count` | Oppgaver i containeren. Cgroup-ens pids-kontroller teller tråder så vel som prosesser. |

`container.cpu.throttling_data.throttled_periods` står ikke i listen **Podman Metric**; spør etter den fra **Avansert**.

## Overvåkingskriterier

Et kriterium sammenligner en av monitorens spørringer eller formler med en terskel. Kriteriene til en Podman-monitor har ingen **Filtertype**: hver regel kontrollerer målingsverdien, med disse feltene.

| Felt | Hva det gjør |
| --- | --- |
| **Måling** | Spørringen eller formelen som kontrolleres, etter variabelnavnet. |
| **Aggregering** | Hvordan verdiene i vinduet blir til ett svar: **Gjennomsnitt**, **Sum**, **Maksimumsverdi**, **Minimumsverdi**, **Alle verdier** (hver verdi må samsvare, i hele vinduet) eller **Minst én verdi** (én er nok). |
| **Betingelse** | **Større enn**, **Mindre enn**, **Større enn eller lik**, **Mindre enn eller lik**, **Lik** eller **Ikke lik** – eller en avviksbetingelse: **Unormalt høy**, **Unormalt lav** eller **Avvikende**. **Ingen data** stemmer når spørringen ikke ga noe i vinduet, og **Har data** når den ga noe. **Ventes å stige over** og **Ventes å falle under** treffer når målingens trend i vinduet er forbi terskelen ved slutten av **Tidshorisont**. |
| **Terskel** | Verdien det sammenlignes med. En liste over enheter står ved siden av når målingen har en enhet. Vises ikke for avviksbetingelser. |
| **Følsomhet** | Bare avviksbetingelser. **Lav** (4σ), **Middels** (3σ, standard) eller **Høy** (2σ). |
| **Grunnlinjevindu** | Bare avviksbetingelser. 14 dager (standard), 28, 60 eller 90 dager med historikk. |
| **Hvis ingen data** | Under **Flere felt**. Hva som skjer når vinduet ikke har noen målinger: **Ignore** (standard), **Treat As Zero** eller **Utløser**. |

Avviksbetingelser sammenligner hver verdi med samme time i uken i grunnlinjen. De blir værende i en «Learning»-tilstand og gir ingenting før grunnlinjevinduet inneholder nok historikk. Denne monitoren filtrerer spørringene sine etter attributter, så hver spørring, og hver serie i en gruppert spørring, sammenlignes med sin egen historikk, så langt tilbake som målingene dine beholdes. Er det under to uker, blir en sum, en telling eller en spørring på et histogram værende i den tilstanden for alltid, og alt annet sammenlignes med alle seriene til målingen. En persentil av et histogram blir alltid værende i den tilstanden.

Hvert kriterium sier også hva som skal skje når det samsvarer: endre monitorstatusen, opprette et varsel eller erklære en hendelse. Kriterier kontrolleres ovenfra og ned, og det første som samsvarer, avgjør.

### Standardkriterier

En monitor du ikke bygger fra en mal, starter med to kriterier:

| Rekkefølge | Kriterium | Samsvarer når | Deretter |
| --- | --- | --- | --- |
| 1 | Sjekk om _monitornavn_ er offline | Den første spørringen har ingen data i hele vinduet | Markerer monitoren som **Offline** og erklærer hendelsen «_monitornavn_ er offline», som løser seg selv når monitoren kommer seg. |
| 2 | Sjekk om _monitornavn_ er tilkoblet | Den første spørringen har data | Markerer monitoren som **I drift**. |

> [!IMPORTANT]
> En verdi på `0` er data, så en måling som ofte er null, som omstarter eller feil, gjør ikke monitoren offline. For å få varsel om en verdi, start fra en mal eller legg til et kriterium med en terskel. Når ingen data kommer i det hele tatt og ingen kriterier passer, beholder monitoren statusen sin, og åpne hendelser forblir åpne: stillhet er ikke bedring. Det samme gjelder én ressurs som blir taus mens andre rapporterer, til den rapporterer igjen, arkiveres eller har vært taus i 24 timer. Tid da OneUptime selv ikke mottok data, regnes aldri som manglende data: en sjekk der vinduet inneholder slik tid, venter i stedet, slik [Når OneUptime ikke mottar data](/docs/monitor/when-oneuptime-is-not-receiving) forklarer.

## Innsamlede logger

Agenten følger også hver containers fil `ctr.log` og sender hver linje som en OpenTelemetry-loggpost med:

| Felt | Verdi |
| --- | --- |
| `resource.host.name` | Verten, fra `PODMAN_HOST_NAME`. |
| `resource.container.id` | Den fullstendige container-ID-en. |
| `resource.container.runtime` | Alltid `podman`. |
| `attributes["log.iostream"]` | `stdout` eller `stderr`. |
| `severityText` / `severityNumber` | Lest fra nivået linjen nevner, der et nivå står i den (`[ERROR]`, `app.INFO:`, `{"level":"warn"}`, `level=error`); et unntaks traceback er `ERROR`. En linje uten nivå er `INFO` på `stdout` og har ingen alvorlighetsgrad (Uspesifisert) på `stderr`. |
| `body` | Linjen containeren skrev. Linjer som starter med mellomrom eller en avsluttende parentes, som linjer i en stakksporing, føyes til linjen før. |
| `time` | Podmans tidsstempel for linjen. |

Logger vises på vertens side **Logger** og på hver containers side.

### Krav til loggdriveren

Agenten leser filene som Podmans loggdriver `k8s-file` skriver, i `/var/lib/containers/storage/overlay-containers/*/userdata/ctr.log`. Rootful Podman bruker `journald` som standard, som i stedet skriver til systemd-journalen, så det finnes ingen fil å lese:

| Driver | Hva agenten ser |
| --- | --- |
| `k8s-file` (eller `json-file`, som Podman behandler på samme måte) | Hver linje. |
| `journald` | Ingenting: loggene ligger i systemd-journalen. |
| `none` | Ingenting: loggene forkastes. |

Målinger avhenger ikke av loggdriveren: en vert der containerne bruker `journald`, rapporterer fortsatt målinger, bare siden **Logger** forblir tom.

Kontroller driveren til en container, og Podmans standard:

```bash
podman inspect <container> --format '{{.HostConfig.LogConfig.Type}}'
podman info --format '{{.Host.LogDriver}}'
```

Bytt til `k8s-file`. Podman fastsetter en containers loggdriver når containeren opprettes, så opprett hver container på nytt etter endringen – en omstart beholder den gamle driveren.

:::tabs
@tab podman run
Start containeren med driveren:

```bash
podman run --log-driver k8s-file ... <image>
```

For å bytte en eksisterende container fjerner du den og kjører den på nytt:

```bash
podman rm -f <container>
podman run --log-driver k8s-file ... <image>
```
@tab Podman Compose
Angi driveren på hver tjeneste:

```yaml title="docker-compose.yml"
services:
  my-app:
    image: my-app:latest
    logging:
      driver: "k8s-file"
      options:
        max-size: "100m"
```

Opprett deretter tjenesten på nytt:

```bash
podman compose up -d --force-recreate <service>
```
@tab containers.conf
Gjør `k8s-file` til standard for hver container som opprettes etterpå, i `/etc/containers/containers.conf` (rootful) eller `~/.config/containers/containers.conf` (rootless):

```toml title="containers.conf"
[containers]
log_driver = "k8s-file"
```

Fjern og opprett deretter hver container på nytt.
:::

## Feilsøking

:::details Verten står ikke i listen Podman Host
Verter registrerer seg selv fra agentens data. Kontroller at agentcontaineren kjører, at Podmans API-socket er aktivert, og at verten står under **Produkter → Infrastruktur → Podman → Alle verter**. [Veiledningen for Podman-agenten](/docs/telemetry/podman-host) har kontrollene du kan kjøre på verten.
:::

:::details Målinger kommer, men siden Logger er tom
Containerne bruker nesten helt sikkert `journald`. Bytt dem du vil ha logger fra, til `k8s-file` (se [Krav til loggdriveren](#krav-til-loggdriveren)), og opprett dem på nytt.
:::

:::details Agenten logger «no files match the configured criteria»
Agenten ser etter `/var/lib/containers/storage/overlay-containers/*/userdata/ctr.log` og fant ingenting. Enten bruker ingen container på verten `k8s-file`, eller agentens montering av `/var/lib/containers/storage` mangler eller er tom, eller agenten og containerne kjører i ulike moduser – rootless containere har lagringen sin et sted rootful-banen ikke dekker, og omvendt.
:::

:::details Data kommer under feil vertsnavn
OneUptime identifiserer en vert etter `resource.host.name`, som agenten tar fra `PODMAN_HOST_NAME`. Endrer du `PODMAN_HOST_NAME` etter de første dataene, opprettes en ny vert i stedet for at den første får nytt navn, og en monitor forblir knyttet til navnet den ble opprettet med.
:::

:::details Et CPU-varsel utløses aldri
Grupper spørringen etter `resource.container.name`, slik malen **High Container CPU Usage** gjør, så hver container vurderes for seg. Et gjennomsnitt over alle containere på en travel vert trekkes ned av de inaktive. Husk at 100 % betyr én hel kjerne, så en container som får bruke flere kjerner, trenger en høyere terskel. Er CPU-en til en container en flat linje uansett belastning, kjører verten en eldre agent: [oppgrader den](/docs/telemetry/podman-host#oppgradere-agenten).
:::

:::details Omstartsvarselet utløses aldri eller opphører aldri
En monitor som sammenligner selve `container.restarts` med en terskel, slik en monitor laget fra en tidlig versjon av omstartsmalen gjør, utløses av containerens historikk og opphører aldri: totalen bare vokser. En monitor laget fra **Container Restart Loop** før den leste `container.restarts.increase`, måler hvor mye totalen vokste innenfor hvert minutt, og går glipp av omtrent halvparten av omstartene i en løkke. En eldre agent sender ikke `container.restarts.increase`: [oppgrader agenten](/docs/telemetry/podman-host#oppgradere-agenten), slett deretter monitoren og opprett **Container Restart Loop** på nytt.
:::

## Neste trinn

:::cards
- [Podman-agent](/docs/telemetry/podman-host): Installer, oppgrader og feilsøk agenten denne monitoren leser.
- [Docker-monitor](/docs/monitor/docker-monitor): Den samme monitoren for Docker-verter.
- [Hendelser – Oversikt](/docs/incidents/index): Hva som skjer etter at et kriterium har erklært en hendelse.
- [Vaktplaner](/docs/on-call/schedules): Bestem hvem som varsles når en container går i stykker.
:::
