# Server- / VM-monitor

En Server- / VM-monitor overvåker én maskin gjennom OneUptimes infrastrukturagent (`oneuptime-infrastructure-agent`), en liten tjeneste som hvert 30. sekund rapporterer CPU, minne, disker, belastning, nettverk og kjørende prosesser til OneUptime. Denne siden viser hvordan du kobler agenten til en Server- / VM-monitor, hva agenten rapporterer, og hvordan du skriver kriteriene som avgjør når serveren er tilkoblet eller offline.

> [!IMPORTANT]
> **Opprett monitor** tilbyr ikke lenger **Server / VM**. Server- / VM-monitorer du allerede har, fortsetter å virke, og alt på denne siden gjelder for dem. For å overvåke en ny server oppretter du i stedet en [vertsmonitor](/docs/monitor/host-monitor): den varsler på vertsmålingene som [OpenTelemetry-collectoren på verten](/docs/telemetry/host-otel-collector) sender.

:::cards
- [Koble til agenten](#koble-til-agenten): Installer den, gi den monitorens hemmelige nøkkel og start den.
- [Hva agenten rapporterer](#hva-agenten-rapporterer): CPU, minne, disker, belastning, nettverk og prosesser.
- [Overvåkingskriterier](#overvåkingskriterier): Avgjør når serveren regnes som tilkoblet eller offline.
- [Feilsøking](#feilsøking): Agenten rapporterer ikke, eller monitoren blir aldri offline.
:::

## Slik fungerer det

Agenten kjører som en systemtjeneste. Hvert 30. sekund samler den en rapport og sender den til OneUptime-URL-en din, signert med monitorens hemmelige nøkkel. OneUptime lagrer tallene som monitorens målinger og holder rapporten opp mot monitorens kriterier.

Stillhet kontrolleres for seg. Hvert minutt evaluerer OneUptime på nytt **Er tilkoblet**-kriteriene for hver Server- / VM-monitor som ikke har rapportert på 3 minutter eller mer, og en server som er stille lenger enn kriteriene tillater (3 minutter som standard), regnes som offline. En monitor uten **Er tilkoblet**-kriterium blir aldri markert som offline bare fordi agenten ble stille. Det de andre kriteriene har åpnet, forblir åpent imens: En hendelse om en full disk løses av en senere rapport, ikke av stillheten. Bare tid der OneUptime mottok data, teller med i den stillheten: tid der OneUptime selv startet på nytt, ble oppgradert eller tok igjen et etterslep, teller ikke, slik [Når OneUptime ikke mottar data](/docs/monitor/when-oneuptime-is-not-receiving) forklarer.

```mermaid title="Slik får en Server- / VM-monitor dataene sine"
flowchart TB
    agent["Infrastrukturagent"] -->|"Rapport hvert 30. sekund"| oneuptime["OneUptime"]
    oneuptime --> criteria{"Kriterier oppfylt?"}
    sweep["Kontroll hvert minutt"] -->|"Ingen rapport på 3 minutter"| criteria
    criteria -->|"Ja"| outcome["Statusendring, varsel eller hendelse"]
```

## Før du begynner

- En Server- / VM-monitor i prosjektet ditt.
- Tillatelse til å redigere monitorer. Den hemmelige nøkkelen, og oppsettkommandoene som inneholder den, vises bare for dem som kan redigere monitorer.
- Root-tilgang (Linux, macOS) eller administratortilgang (Windows) på serveren. Agenten installerer seg selv som en systemtjeneste.
- Linux (systemd, OpenRC, or SysV init), FreeBSD (x86-64), macOS, or Windows on the server, on x86-64 or ARM64 ([Supported systems](#supported-systems)).
- Utgående HTTPS fra serveren til OneUptime-URL-en din, direkte eller gjennom en HTTP-proxy.

## Koble til agenten

Kommandoene nedenfor bruker `https://oneuptime.com` og `YOUR_SECRET_KEY`. I monitorens egne oppsettkommandoer er OneUptime-URL-en din og monitorens hemmelige nøkkel allerede fylt inn, så kopier dem fra monitoren når du kan.

:::steps
### Åpne monitorens oppsettkommandoer

Gå til **Monitorer**, åpne Server- / VM-monitoren og velg **Dokumentasjon**. Kortene **Set up your Server Monitor (Linux/Mac)** og **Set up your Server Monitor (Windows)** inneholder kommandoene for denne monitoren. Inntil agenten rapporterer første gang, viser også monitorens **Oversikt** dem.

### Installer agenten

:::tabs
@tab Linux
På Debian og Ubuntu legger du til OneUptimes apt-repositorium og installerer agenten derfra:

```bash
sudo install -m 0755 -d /etc/apt/keyrings
sudo curl -fsSL https://packages.oneuptime.com/gpg.key -o /etc/apt/keyrings/oneuptime.asc
sudo chmod a+r /etc/apt/keyrings/oneuptime.asc
echo "deb [signed-by=/etc/apt/keyrings/oneuptime.asc] https://packages.oneuptime.com/deb stable main" | sudo tee /etc/apt/sources.list.d/oneuptime.list
sudo apt-get update
sudo apt-get install oneuptime-infrastructure-agent
```

På RHEL, Rocky Linux, AlmaLinux, Fedora og Amazon Linux legger du til OneUptimes yum-repositorium og installerer agenten derfra. Bruk `yum` der det ikke finnes `dnf`, og godta OneUptimes signeringsnøkkel når du blir spurt.

```bash
sudo curl -fsSL https://packages.oneuptime.com/rpm/oneuptime.repo -o /etc/yum.repos.d/oneuptime.repo
sudo dnf install oneuptime-infrastructure-agent
```

På alle andre distribusjoner bruker du installasjonsskriptet:

```bash
curl -sSL https://oneuptime.com/docs/static/scripts/infrastructure-agent/install.sh | sudo bash
```
@tab macOS
Installer agenten med Homebrew:

```bash
brew install oneuptime/tap/oneuptime-infrastructure-agent
```

Eller bruk installasjonsskriptet:

```bash
curl -sSL https://oneuptime.com/docs/static/scripts/infrastructure-agent/install.sh | sudo bash
```
@tab Windows
Installer agenten med winget i **Ledetekst** som administrator:

```shell
winget install --id OneUptime.InfrastructureAgent --exact --scope machine
```

Åpne deretter **Ledetekst** som administrator på nytt, så `oneuptime-infrastructure-agent` er på banen.

Uten winget laster du ned agenten selv:

1. Last ned agenten fra den [nyeste GitHub-utgivelsen](https://github.com/OneUptime/oneuptime/releases/latest): `oneuptime-infrastructure-agent_windows_amd64.zip` for x64, eller `oneuptime-infrastructure-agent_windows_arm64.zip` for ARM64.
2. Pakk ut zip-filen. Den inneholder `oneuptime-infrastructure-agent.exe`.
3. Åpne **Ledetekst** som administrator i mappen du pakket den ut til.

Bruk `oneuptime-infrastructure-agent-amd64.msi` (eller `oneuptime-infrastructure-agent-arm64.msi`) fra samme utgivelse for å rulle ut agenten med Intune, Configuration Manager eller gruppepolicy. Den installerer agenten i `C:\Program Files\OneUptimeInfrastructureAgent`, og en nyere MSI oppgraderer den på stedet og starter den igjen. En MSI fra en tidligere utgivelse kan ikke oppgraderes: avinstaller den én gang først.
:::

Alle måtene installerer den nyeste utgivelsen for operativsystemet og prosessoren din (x86-64 eller ARM64). apt- og yum-repositoriene inneholder `.deb`- og `.rpm`-pakkene som er vedlagt hver GitHub-utgivelse, signert med nøkkelen på `https://packages.oneuptime.com/gpg.key`, og pakkene legger binærfilen i `/usr/bin`. Kjørt med `sudo` legger installasjonsskriptet binærfilen `oneuptime-infrastructure-agent` i `/usr/local/bin` (i `$HOME/bin` uten `sudo`), og det laster ned med `curl` eller `wget`. På en selvhostet installasjon leveres skriptet fra din egen OneUptime-URL.

### Koble den til monitoren

:::tabs
@tab Linux
```bash
sudo oneuptime-infrastructure-agent configure --secret-key=YOUR_SECRET_KEY --oneuptime-url=https://oneuptime.com
```
@tab macOS
```bash
sudo oneuptime-infrastructure-agent configure --secret-key=YOUR_SECRET_KEY --oneuptime-url=https://oneuptime.com
```
@tab Windows
```shell
oneuptime-infrastructure-agent configure --secret-key=YOUR_SECRET_KEY --oneuptime-url=https://oneuptime.com
```
:::

`configure` lagrer den hemmelige nøkkelen og URL-en i agentens konfigurasjonsfil og installerer agenten som en systemtjeneste. Begge flaggene er påkrevd. Erstatt `https://oneuptime.com` med din egen URL på en selvhostet installasjon.

Hvis serveren når internett gjennom en proxy, legger du til `--proxy-url`:

```bash
sudo oneuptime-infrastructure-agent configure --proxy-url=http://proxy.example.com:8080 --secret-key=YOUR_SECRET_KEY --oneuptime-url=https://oneuptime.com
```

### Start agenten

:::tabs
@tab Linux
```bash
sudo oneuptime-infrastructure-agent start
```
@tab macOS
```bash
sudo oneuptime-infrastructure-agent start
```
@tab Windows
```shell
oneuptime-infrastructure-agent start
```
:::

Når agenten starter, kontrollerer den den hemmelige nøkkelen hos OneUptime og sender den første rapporten med en gang. Så lenge den ikke når OneUptime, fortsetter den å prøve: på nytt etter 5 sekunder og deretter dobbelt så lenge hver gang, opptil omtrent en gang i minuttet.

### Kontroller at den rapporterer

Kjør `sudo oneuptime-infrastructure-agent status` (uten `sudo` på Windows): den skriver ut `Service is running`. I OneUptime slutter monitorens **Oversikt** å vise oppsettkommandoene så snart den første rapporten kommer, og fanen **Målinger** begynner å vise serveren i diagrammer.
:::

## Agentreferanse

### Supported systems

The agent runs as a service on Linux (systemd, OpenRC on Alpine/Gentoo/Artix, or SysV init), FreeBSD (`rc.d`), OpenBSD (`rc.d`/`rcctl` when built from source), macOS (`launchd`), and Windows (Windows service), on x86-64 and ARM64 (x86-64 for FreeBSD prebuilt archives). Releases also publish `.apk` packages for Alpine Linux alongside `.deb` and `.rpm`. On any other system (such as Termux/Android or a container without an init system), the install script stops before it downloads anything, and `configure` before it saves anything, each saying why the agent does not run there.

Prebuilt archives are published for Linux (x86-64 and ARM64, static musl binaries plus `.deb`, `.rpm`, and `.apk`), FreeBSD (x86-64), macOS (x86-64 and ARM64), and Windows (x86-64 and ARM64). OpenBSD hosts can build `oneuptime-agent` from source and manage it natively with `rcctl`, while Termux/Android hosts can keep the agent of 18.7.0 (which gets no further fixes): see [Upgrading](/docs/installation/upgrading).

### Kommandoer

| Kommando | Hva den gjør |
| --- | --- |
| `configure --secret-key=<key> --oneuptime-url=<url>` | Lagrer innstillingene og installerer agenten som en systemtjeneste. Legg til `--proxy-url=<url>` for å sende rapporter gjennom en proxy. |
| `start` | Starter tjenesten. Den nekter å starte før `configure` er kjørt. |
| `stop` | Stopper tjenesten. |
| `restart` | Starter tjenesten på nytt. |
| `status` | Skriver ut om tjenesten kjører eller er stoppet. |
| `logs` | Skriver ut de siste 100 linjene i agentens logg. `-n <lines>` skriver ut et annet antall linjer, og `-f` følger nye linjer. |
| `uninstall` | Fjerner tjenesten og sletter agentens konfigurasjonsfil. |
| `help` | Viser kommandoene. |

Kjør dem med `sudo` på Linux og macOS, og fra en **Ledetekst** med administratorrettigheter på Windows. For å endre den hemmelige nøkkelen, URL-en eller proxyen for en konfigurert agent kjører du `stop` og `uninstall`, og deretter `configure` og `start` på nytt. Hver kommando skriver ut hva den gjorde, eller hvorfor den mislyktes, og skriver det samme i agentens logg. Stopper tjenesten på grunn av en feil, starter tjenestebehandleren den på nytt, på Linux og Windows etter to minutter. En Windows-tjeneste som en eldre agents `configure` satte opp, startes ikke på nytt før du har kjørt `uninstall` og `configure` på nytt.

### Filer

| Fil | Linux og macOS | Windows |
| --- | --- | --- |
| Konfigurasjon | `/etc/oneuptime-infrastructure-agent/config.json` | `%PROGRAMDATA%\oneuptime-infrastructure-agent\config.json` |
| Logg | `/var/log/oneuptime-infrastructure-agent/oneuptime-infrastructure-agent.log` | `%PROGRAMDATA%\oneuptime-infrastructure-agent\oneuptime-infrastructure-agent.log` |

Når agenten ikke kan skrive til disse mappene, bruker den i stedet `~/.oneuptime-infrastructure-agent/`. Miljøvariablene `ONEUPTIME_AGENT_CONFIG_PATH` og `ONEUPTIME_AGENT_LOG_PATH` angir hver av banene eksplisitt.

### Oppgraderinger og fjerning

Oppgrader agenten på samme måte som du installerte den:

| Installert med | Oppgrader |
| --- | --- |
| apt | `sudo apt-get update && sudo apt-get install --only-upgrade oneuptime-infrastructure-agent` |
| dnf eller yum | `sudo dnf upgrade oneuptime-infrastructure-agent` |
| Homebrew | `brew upgrade oneuptime-infrastructure-agent` |
| winget | `winget upgrade --id OneUptime.InfrastructureAgent --exact` |
| MSI | Installer den nyere MSI-en. |
| Installasjonsskript | Kjør installasjonsskriptet på nytt. |

En oppgradering starter ikke den kjørende agenten på nytt, så kjør `restart` etterpå. På Windows kjører du `stop` før `winget upgrade` og `start` etterpå: winget kan ikke erstatte programmet mens tjenesten kjører det.

For å fjerne agenten kjører du først `uninstall` og fjerner deretter pakken med verktøyet du installerte den med, for eksempel `sudo apt-get remove oneuptime-infrastructure-agent`.

## Hva agenten rapporterer

Hver rapport inneholder serverens vertsnavn og:

| Område | Hva som rapporteres |
| --- | --- |
| CPU | Bruk i %, antall kjerner, bruk per kjerne og tid brukt i user, system, idle, I/O-venting, steal, nice, IRQ og soft-IRQ siden forrige rapport |
| Minne | Totalt, brukt, ledig og tilgjengelig minne, buffere og hurtigbuffer, bruk i %, og swap totalt, brukt, ledig og bruk i % |
| Disker | For hver montert disk unntatt skrivebeskyttede avbildninger (snaps, ISO-er) og `/dev`: monteringsbane, enhet, filsystem, total, brukt og ledig plass, bruk i % slik `df` teller den, leste og skrevne byte og operasjoner, og I/O-tid |
| Belastning | Belastningsgjennomsnitt over 1, 5 og 15 minutter |
| Nettverk | For hvert grensesnitt: sendte og mottatte byte og pakker, feil og forkastede pakker inn og ut; pluss etablerte og lyttende tilkoblinger |
| Vert | Operativsystem, plattform og versjon, kjerneversjon og arkitektur, oppetid, oppstartstidspunkt, virtualisering og antall prosesser |
| Prosesser | Opptil 100 prosesser, de som bruker mest CPU og deretter minne, og enhver annen prosess som monitorens prosessfiltre navngir: navn, PID, kommando, CPU i %, minne, status, tråder, bruker og starttidspunkt; en prosess der kommandolinjen ikke kan leses, for eksempel en beskyttet Windows-prosess, uten kommandoen sin |

Verdier som operativsystemet ikke leverer, utelates, og et kriterium for en verdi rapporten ikke har, er ikke oppfylt: en manglende verdi er ikke 0. Monitorens fane **Målinger** viser diagrammer over tilgjengelighet, CPU, minne, diskbruk og disk-I/O, belastningsgjennomsnitt, swap, nettverkstrafikk og -feil, tilkoblinger, oppetid og antall prosesser.

På macOS deler volumene på en disk den ledige plassen, så bruken av hvert av dem, for eksempel `/`, er hele diskens. `df` teller der bare filene på det ene volumet som brukt.

## Overvåkingskriterier

Kriterier avgjør når monitoren er tilkoblet, redusert eller offline, og når den åpner et varsel eller en hendelse. Hvert filter i et kriterium har en **Filtertype**, et **Filtervilkår** og for de fleste typer en verdi.

| Filtertype | Hva den kontrollerer | Filtervilkår |
| --- | --- | --- |
| Er tilkoblet | Om agenten har rapportert nylig (som standard de siste 3 minuttene) | Sann, Usann |
| CPU-bruk (i %) | Samlet CPU-bruk | Større enn, Mindre enn, Større enn eller lik, Mindre enn eller lik |
| Minnebruk (i %) | Minne i bruk | Som for CPU |
| Diskbruk (i %) | Bruk av disken angitt i **Diskbane** | Som for CPU |
| Swap-bruk (i %) | Swap i bruk | Som for CPU |
| CPU IO-ventetid (i %) | Andel av CPU-tiden brukt på å vente på I/O | Som for CPU |
| Lastgjennomsnitt (1 minutt) | Belastningsgjennomsnitt det siste minuttet | Som for CPU |
| Lastgjennomsnitt (5 minutter) | Belastningsgjennomsnitt de siste 5 minuttene | Som for CPU |
| Lastgjennomsnitt (15 minutter) | Belastningsgjennomsnitt de siste 15 minuttene | Som for CPU |
| Navn på serverprosess | Om en prosess med dette navnet kjører (uten forskjell på store og små bokstaver) | Kjører, Kjører ikke |
| Kommando for serverprosess | Om en prosess med nøyaktig denne kommandolinjen kjører (uten forskjell på store og små bokstaver) | Kjører, Kjører ikke |
| PID for serverprosess | Om en prosess med denne PID-en kjører | Kjører, Kjører ikke |

**Diskbane** tar et monteringspunkt eller en enhet, for eksempel `/`, `/mnt/data`, `C:\` eller `/dev/sda1`; tom er den `/`. Skriv inn `*` for å kontrollere hver disk agenten rapporterer: hver disk som krysser terskelen, får sitt eget varsel, slik at en ny disk som fylles opp, ikke skjules bak det åpne varselet for den første. Store og små bokstaver og en avsluttende `/` eller `\` spiller ingen rolle, og en enhet står for disken som er montert fra den. En bane som ikke navngir noen disk agenten rapporterer, samsvarer ikke. Når agenten ikke kan lese serverens prosesser, har rapporten ingen prosessliste, og ingen prosessfilter samsvarer, enten det kontrollerer at en prosess kjører eller at den ikke gjør det.

Et prosessfilter kontrollerer hver prosess på serveren, ikke bare de 100 en rapport viser. Når agenten starter, og hvert 5. minutt etter det, spør den OneUptime om navnene, kommandolinjene og PID-ene som monitorens prosessfiltre navngir, og hver rapport legger til en prosess for hver av dem den finner blant resten. Et filter som er lagt til eller endret siden agenten sist spurte, kontrollerer bare prosessene rapporten viser til agenten spør igjen: en prosess blant dem kjører, og om en prosess utenfor dem kjører eller ikke, er ukjent, så ingen av betingelsene er oppfylt. En agent i versjon 18.3.0 eller eldre spør ikke, og en prosess utenfor de 100 den viser, regnes som at den ikke kjører: oppgrader den for å få hver prosess kontrollert.

### Evaluer over en tidsperiode

**Evaluer disse kriteriene over en tidsperiode** er en egen avmerkingsboks i kriterieskjemaet og ikke et filtervilkår. Den finnes for **Er tilkoblet** og for hver numerisk filtertype. Slå den på for å sammenligne en aggregert verdi – valgt under **Evaluer** (Gjennomsnitt, Sum, Maksimumsverdi, Minimumsverdi, Persentil, Alle verdier, Minst én verdi, Antall, Prosentandel, Statusskifter, Forrige sjekk) over vinduet som **For de siste** angir – i stedet for verdien fra den siste kontrollen. På et **Er tilkoblet**-filter er vinduet hvor lenge agenten kan være stille før serveren regnes som offline.

**Alle verdier** samsvarer først når vinduet faktisk er dekket av data. En monitor som nettopp er opprettet, eller en der kontrollene sluttet å bli registrert, har ikke nok historikk til å si noe om de siste N minuttene, så kriteriet venter i stedet for å samsvare på den ene målingen det har. **Minst én verdi** er innstillingen for «si fra så snart én enkelt kontroll overskrider grensen», og den utløses fortsatt umiddelbart.

**Hvis ingen data** styrer hva som skjer mens vinduet ikke kan bære kriteriet:

| Hvis ingen data | Oppførsel | Bruk den til |
| --- | --- | --- |
| **Ignore** (standard) | Kriteriet samsvarer ikke. | Vanlige terskelvarsler. |
| **Utløser** | De manglende dataene behandles som problemet. | Heartbeat-lignende kontroller, der stillhet i seg selv er en feil. |
| **Treat As Zero** | Vinduet sammenlignes som én enkelt null. | Tellere, der «ingen hendelser» faktisk betyr null. |

> [!TIP]
> CPU og belastning har korte topper hele tiden. Evaluer dem over noen minutter med **Gjennomsnitt** eller **Alle verdier** i stedet for å varsle på én enkelt rapport.

### Eksempler på kriterier

| Mål | Filtertype | Filtervilkår | Verdi |
| --- | --- | --- | --- |
| Marker serveren som offline når agenten slutter å rapportere | Er tilkoblet | Usann | — |
| Varsle når CPU-bruken er over 90 % | CPU-bruk (i %) | Større enn | `90` |
| Varsle når rotdisken er mer enn 85 % full | Diskbruk (i %), **Diskbane** `/` | Større enn | `85` |
| Varsle om enhver disk som er mer enn 85 % full, ett varsel per disk | Diskbruk (i %), **Diskbane** `*` | Større enn | `85` |
| Varsle når minnebruken er over 80 % | Minnebruk (i %) | Større enn | `80` |
| Varsle når nginx slutter å kjøre | Navn på serverprosess | Kjører ikke | `nginx` |

## Feilsøking

:::details Agenten rapporterer ikke
- Kontroller at tjenesten kjører: `sudo oneuptime-infrastructure-agent status`.
- Les loggen: `sudo oneuptime-infrastructure-agent logs -n 50`. En linje `Metrics successfully pushed to OneUptime server` betyr at OneUptime har mottatt en rapport, ikke at det har godtatt den: OneUptime svarer før det kontrollerer den hemmelige nøkkelen. At monitorens fane **Målinger** viser diagrammer over serveren, viser at det har godtatt dem.
- Agenten kontrollerer den hemmelige nøkkelen når den starter, og avslutter hvis OneUptime avviser den, med loggmeldingen `Secret key is invalid`. Sammenlign nøkkelen med den på monitorens side **Innstillinger**, under **Tilbakestill hemmelig nøkkel for servermonitor**. Så lenge OneUptime ikke kan nås, logger agenten `The secret key could not be verified with OneUptime yet` og prøver igjen.
- Sørg for at serveren kan nå OneUptime-URL-en din over HTTPS, og at ingen brannmur blokkerer utgående tilkoblinger.
:::

:::details `sudo` sier at kommandoen ikke finnes
Pakkene legger agenten i `/usr/bin`, som er på alle baner. Kjørt med `sudo` legger installasjonsskriptet den i `/usr/local/bin`, som noen systemer, for eksempel RHEL, holder utenfor sudos bane: der skriver skriptet ut kommandoene med agentens fulle bane, `sudo /usr/local/bin/oneuptime-infrastructure-agent configure ...`. Før la skriptet agenten i `$HOME/bin`, som under `sudo` er `/root/bin`: kjør en agent som ble installert da, med den fulle banen, eller installer den på nytt. For i stedet å installere agenten i en mappe på systemets bane gir du skriptet `-b`:

```bash
curl -sSL https://oneuptime.com/docs/static/scripts/infrastructure-agent/install.sh | sudo bash -s -- -b /usr/bin
```
:::

:::details `start` sier at tjenestekonfigurasjonen ikke ble funnet
`configure` er ikke kjørt, eller `uninstall` har fjernet konfigurasjonen. Kjør `configure` med den hemmelige nøkkelen og URL-en, og deretter `start`.
:::

:::details Monitoren blir aldri offline når serveren er nede
Bare et **Er tilkoblet**-kriterium markerer en stille server som offline. Legg til et med **Filtervilkår** satt til **Usann**, og angi monitorstatusen det endrer til.
:::

:::details Rapportene kommer ikke gjennom proxyen
- Kontroller proxy-URL-en og porten du ga til `--proxy-url`.
- Sørg for at proxyen tillater tilkoblinger til OneUptime-URL-en din.
- For å endre proxyen kjører du `stop` og `uninstall`, deretter `configure` med den nye `--proxy-url`, og `start`.
:::

## Neste trinn

:::cards
- [Verts-monitor](/docs/monitor/host-monitor): Monitoren for nye servere, bygget på OpenTelemetry-vertsmålinger.
- [OpenTelemetry-collector på verten](/docs/telemetry/host-otel-collector): Send vertsmålinger og logger fra Linux, macOS og Windows.
- [Hendelse- og varslingsmaler](/docs/monitor/incident-alert-templating): Sett CPU-, minne-, disk- og prosessdetaljer i hendelsestitler.
:::
