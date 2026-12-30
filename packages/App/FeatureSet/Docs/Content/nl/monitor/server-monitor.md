# Server- / VM-monitor

Een Server- / VM-monitor bewaakt één machine via de OneUptime-infrastructuuragent (`oneuptime-infrastructure-agent`), een kleine service die elke 30 seconden CPU, geheugen, schijven, belasting, netwerk en draaiende processen aan OneUptime rapporteert. Deze pagina laat zien hoe u de agent aan een Server- / VM-monitor koppelt, wat de agent rapporteert en hoe u de criteria schrijft die bepalen wanneer de server online of offline is.

> [!IMPORTANT]
> **Monitor maken** biedt **Server / VM** niet meer aan. Server- / VM-monitoren die u al hebt, blijven werken, en alles op deze pagina geldt voor ze. Om een nieuwe server te bewaken, maakt u in plaats daarvan een [host-monitor](/docs/monitor/host-monitor): die waarschuwt op de hostmetrieken die de [OpenTelemetry-collector op de host](/docs/telemetry/host-otel-collector) verstuurt.

:::cards
- [De agent koppelen](#de-agent-koppelen): Installeren, de geheime sleutel van de monitor meegeven en starten.
- [Wat de agent rapporteert](#wat-de-agent-rapporteert): CPU, geheugen, schijven, belasting, netwerk en processen.
- [Bewakingscriteria](#bewakingscriteria): Bepalen wanneer de server als online of offline telt.
- [Problemen oplossen](#problemen-oplossen): De agent rapporteert niet, of de monitor gaat nooit offline.
:::

## Hoe het werkt

De agent draait als systeemservice. Elke 30 seconden verzamelt hij een rapport en stuurt het naar uw OneUptime-URL, ondertekend met de geheime sleutel van de monitor. OneUptime slaat de waarden op als metrieken van de monitor en toetst het rapport aan de criteria van de monitor.

Stilte wordt apart gecontroleerd. Elke minuut evalueert OneUptime opnieuw de **Is online**-criteria van elke Server- / VM-monitor die 3 minuten of langer niets heeft gerapporteerd, en een server die langer stil is dan zijn criteria toestaan (standaard 3 minuten), telt als offline. Een monitor zonder **Is online**-criterium wordt nooit offline gemarkeerd alleen omdat de agent stil is gevallen. Wat de andere criteria hebben geopend, blijft intussen open: een incident over een volle schijf wordt opgelost door een later rapport, niet door de stilte. Voor die stilte telt alleen tijd waarin OneUptime ontving: tijd waarin OneUptime zelf herstartte, werd bijgewerkt of een achterstand inhaalde, telt niet mee, zoals [Als OneUptime geen gegevens ontvangt](/docs/monitor/when-oneuptime-is-not-receiving) uitlegt.

```mermaid title="Hoe een Server- / VM-monitor zijn gegevens krijgt"
flowchart TB
    agent["Infrastructuuragent"] -->|"Rapport elke 30 seconden"| oneuptime["OneUptime"]
    oneuptime --> criteria{"Criteria voldaan?"}
    sweep["Controle elke minuut"] -->|"3 minuten geen rapport"| criteria
    criteria -->|"Ja"| outcome["Statuswijziging, waarschuwing of incident"]
```

## Voordat u begint

- Een Server- / VM-monitor in uw project.
- Toestemming om monitoren te bewerken. De geheime sleutel, en de installatieopdrachten die hem bevatten, worden alleen getoond aan wie monitoren mag bewerken.
- Root-rechten (Linux, macOS) of beheerdersrechten (Windows) op de server. De agent installeert zichzelf als systeemservice.
- Linux (systemd, OpenRC of SysV init), FreeBSD (x86-64), macOS of Windows op de server, op x86-64 of ARM64 ([Ondersteunde systemen](#ondersteunde-systemen)).
- Uitgaand HTTPS van de server naar uw OneUptime-URL, rechtstreeks of via een HTTP-proxy.

## De agent koppelen

De opdrachten hieronder gebruiken `https://oneuptime.com` en `YOUR_SECRET_KEY`. In de installatieopdrachten van de monitor zelf staan uw OneUptime-URL en de geheime sleutel van de monitor al ingevuld; kopieer ze dus waar mogelijk uit de monitor.

:::steps
### De installatieopdrachten van de monitor openen

Ga naar **Monitoren**, open de Server- / VM-monitor en kies **Documentatie**. De kaarten **Set up your Server Monitor (Linux/Mac)** en **Set up your Server Monitor (Windows)** bevatten de opdrachten voor deze monitor. Tot de agent voor het eerst rapporteert, toont ook het **Overzicht** van de monitor ze.

### De agent installeren

:::tabs
@tab Linux
Voeg op Debian en Ubuntu de apt-repository van OneUptime toe en installeer de agent daaruit:

```bash
sudo install -m 0755 -d /etc/apt/keyrings
sudo curl -fsSL https://packages.oneuptime.com/gpg.key -o /etc/apt/keyrings/oneuptime.asc
sudo chmod a+r /etc/apt/keyrings/oneuptime.asc
echo "deb [signed-by=/etc/apt/keyrings/oneuptime.asc] https://packages.oneuptime.com/deb stable main" | sudo tee /etc/apt/sources.list.d/oneuptime.list
sudo apt-get update
sudo apt-get install oneuptime-infrastructure-agent
```

Voeg op RHEL, Rocky Linux, AlmaLinux, Fedora en Amazon Linux de yum-repository van OneUptime toe en installeer de agent daaruit. Gebruik `yum` waar geen `dnf` is, en accepteer de ondertekeningssleutel van OneUptime wanneer daarom wordt gevraagd.

```bash
sudo curl -fsSL https://packages.oneuptime.com/rpm/oneuptime.repo -o /etc/yum.repos.d/oneuptime.repo
sudo dnf install oneuptime-infrastructure-agent
```

Gebruik op elke andere distributie het installatiescript:

```bash
curl -sSL https://oneuptime.com/docs/static/scripts/infrastructure-agent/install.sh | sudo bash
```
@tab macOS
Installeer de agent met Homebrew:

```bash
brew install oneuptime/tap/oneuptime-infrastructure-agent
```

Of gebruik het installatiescript:

```bash
curl -sSL https://oneuptime.com/docs/static/scripts/infrastructure-agent/install.sh | sudo bash
```
@tab Windows
Installeer de agent met winget in de **Opdrachtprompt** als administrator:

```shell
winget install --id OneUptime.InfrastructureAgent --exact --scope machine
```

Open daarna de **Opdrachtprompt** opnieuw als administrator, zodat `oneuptime-infrastructure-agent` op het pad staat.

Zonder winget downloadt u de agent zelf:

1. Download de agent uit de [nieuwste GitHub-release](https://github.com/OneUptime/oneuptime/releases/latest): `oneuptime-infrastructure-agent_windows_amd64.zip` voor x64, of `oneuptime-infrastructure-agent_windows_arm64.zip` voor ARM64.
2. Pak het zip-bestand uit. Het bevat `oneuptime-infrastructure-agent.exe`.
3. Open de **Opdrachtprompt** als administrator in de map waarin u het hebt uitgepakt.

Gebruik `oneuptime-infrastructure-agent-amd64.msi` (of `oneuptime-infrastructure-agent-arm64.msi`) uit dezelfde release om de agent met Intune, Configuration Manager of Groepsbeleid uit te rollen. Die installeert de agent in `C:\Program Files\OneUptimeInfrastructureAgent`, en een nieuwere MSI werkt hem ter plekke bij en start hem opnieuw. Een MSI uit een eerdere release kan niet worden bijgewerkt: verwijder die eerst één keer.
:::

Elke manier installeert de nieuwste release voor uw besturingssysteem en processor (x86-64 of ARM64). De apt- en yum-repository's bevatten de `.deb`- en `.rpm`-pakketten die bij elke GitHub-release horen, ondertekend met de sleutel op `https://packages.oneuptime.com/gpg.key`, en de pakketten zetten het binaire bestand in `/usr/bin`. Uitgevoerd met `sudo` zet het installatiescript het binaire bestand `oneuptime-infrastructure-agent` in `/usr/local/bin` (zonder `sudo` in `$HOME/bin`), en het downloadt met `curl` of `wget`. Bij een zelfgehoste installatie wordt het script vanaf uw eigen OneUptime-URL geleverd.

### Hem aan de monitor koppelen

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

`configure` slaat de geheime sleutel en de URL op in het configuratiebestand van de agent en installeert de agent als systeemservice. Beide vlaggen zijn verplicht. Vervang bij een zelfgehoste installatie `https://oneuptime.com` door uw eigen URL.

Als de server het internet via een proxy bereikt, voegt u `--proxy-url` toe:

```bash
sudo oneuptime-infrastructure-agent configure --proxy-url=http://proxy.example.com:8080 --secret-key=YOUR_SECRET_KEY --oneuptime-url=https://oneuptime.com
```

### De agent starten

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

Bij het starten controleert de agent de geheime sleutel bij OneUptime en stuurt hij direct zijn eerste rapport. Zolang hij OneUptime niet bereikt, blijft hij het proberen: opnieuw na 5 seconden, daarna telkens na twee keer zo lang, tot ongeveer één keer per minuut.

### Controleren of hij rapporteert

Voer `sudo oneuptime-infrastructure-agent status` uit (zonder `sudo` op Windows): het toont `Service is running`. In OneUptime toont het **Overzicht** van de monitor de installatieopdrachten niet meer zodra het eerste rapport binnenkomt, en het tabblad **Metrieken** begint de server in grafieken te tonen.
:::

## Naslag van de agent

### Ondersteunde systemen

De agent draait als service op Linux (systemd, OpenRC op Alpine/Gentoo/Artix, of SysV init), FreeBSD (`rc.d`), OpenBSD (`rc.d`/`rcctl`, als hij vanuit de broncode is gebouwd), macOS (`launchd`) en Windows (Windows-service), op x86-64 en ARM64 (alleen x86-64 bij de kant-en-klare archieven voor FreeBSD). Releases bevatten naast `.deb` en `.rpm` ook `.apk`-pakketten voor Alpine Linux. Op elk ander systeem (zoals Termux/Android of een container zonder init-systeem) stopt het installatiescript voordat het iets downloadt, en `configure` voordat het iets opslaat. Beide zeggen waarom de agent daar niet draait.

Er zijn kant-en-klare archieven voor Linux (x86-64 en ARM64, statische musl-binaries plus `.deb`, `.rpm` en `.apk`), FreeBSD (x86-64), macOS (x86-64 en ARM64) en Windows (x86-64 en ARM64). Op OpenBSD-hosts kunt u `oneuptime-agent` vanuit de broncode bouwen en met het eigen `rcctl` van het systeem beheren. Termux-/Android-hosts kunnen de agent van 18.7.0 houden, die geen verdere fixes krijgt: zie [Upgraden](/docs/installation/upgrading).

### Opdrachten

| Opdracht | Wat hij doet |
| --- | --- |
| `configure --secret-key=<key> --oneuptime-url=<url>` | Slaat de instellingen op en installeert de agent als systeemservice. Voeg `--proxy-url=<url>` toe om rapporten via een proxy te versturen. |
| `start` | Start de service. Hij weigert te starten tot `configure` is uitgevoerd. |
| `stop` | Stopt de service. |
| `restart` | Herstart de service. |
| `status` | Toont of de service draait of gestopt is. |
| `logs` | Toont de laatste 100 regels van het logboek van de agent. `-n <lines>` toont een ander aantal regels, en `-f` volgt nieuwe regels. |
| `uninstall` | Verwijdert de service en wist het configuratiebestand van de agent. |
| `help` | Somt de opdrachten op. |

Voer ze op Linux en macOS uit met `sudo`, en op Windows in een **Opdrachtprompt** met beheerdersrechten. Om de geheime sleutel, de URL of de proxy van een geconfigureerde agent te wijzigen, voert u `stop` en `uninstall` uit en daarna opnieuw `configure` en `start`. Elke opdracht toont wat hij deed, of waarom hij mislukte, en schrijft hetzelfde naar het logboek van de agent. Stopt de service door een fout, dan start het servicebeheer hem opnieuw, op Linux en Windows na twee minuten. Een Windows-service die door de `configure` van een oudere agent is ingesteld, start pas opnieuw nadat u `uninstall` en `configure` opnieuw hebt uitgevoerd.

### Bestanden

| Bestand | Linux en macOS | Windows |
| --- | --- | --- |
| Configuratie | `/etc/oneuptime-infrastructure-agent/config.json` | `%PROGRAMDATA%\oneuptime-infrastructure-agent\config.json` |
| Logboek | `/var/log/oneuptime-infrastructure-agent/oneuptime-infrastructure-agent.log` | `%PROGRAMDATA%\oneuptime-infrastructure-agent\oneuptime-infrastructure-agent.log` |

Als de agent niet in deze mappen kan schrijven, gebruikt hij in plaats daarvan `~/.oneuptime-infrastructure-agent/`. De omgevingsvariabelen `ONEUPTIME_AGENT_CONFIG_PATH` en `ONEUPTIME_AGENT_LOG_PATH` stellen elk van beide paden expliciet in.

### Bijwerken en verwijderen

Werk de agent bij op de manier waarop u hem hebt geïnstalleerd:

| Geïnstalleerd met | Bijwerken |
| --- | --- |
| apt | `sudo apt-get update && sudo apt-get install --only-upgrade oneuptime-infrastructure-agent` |
| dnf of yum | `sudo dnf upgrade oneuptime-infrastructure-agent` |
| Homebrew | `brew upgrade oneuptime-infrastructure-agent` |
| winget | `winget upgrade --id OneUptime.InfrastructureAgent --exact` |
| MSI | Installeer de nieuwere MSI. |
| Installatiescript | Voer het installatiescript opnieuw uit. |

Een update herstart de draaiende agent niet, dus voer daarna `restart` uit. Voer op Windows `stop` uit vóór `winget upgrade` en `start` erna: winget kan het programma niet vervangen terwijl de service het uitvoert.

Om de agent te verwijderen, voert u eerst `uninstall` uit en verwijdert u daarna het pakket met het hulpmiddel waarmee u het hebt geïnstalleerd, bijvoorbeeld `sudo apt-get remove oneuptime-infrastructure-agent`.

## Wat de agent rapporteert

Elk rapport bevat de hostnaam van de server en:

| Gebied | Wat wordt gerapporteerd |
| --- | --- |
| CPU | Gebruik in %, aantal kernen, gebruik per kern, en de tijd in user, system, idle, I/O-wachttijd, steal, nice, IRQ en soft-IRQ sinds het vorige rapport |
| Geheugen | Totaal, gebruikt, vrij en beschikbaar geheugen, buffers en cache, gebruik in %, en swap totaal, gebruikt, vrij en gebruik in % |
| Schijven | Voor elke gekoppelde schijf, behalve alleen-lezen images (snaps, ISO's) en `/dev`: koppelpad, apparaat, bestandssysteem, totale, gebruikte en vrije ruimte, gebruik in % zoals `df` het telt, gelezen en geschreven bytes en bewerkingen, en I/O-tijd |
| Belasting | Gemiddelde belasting over 1, 5 en 15 minuten |
| Netwerk | Voor elke interface: verzonden en ontvangen bytes en pakketten, fouten en weggevallen pakketten in en uit; plus gevestigde en luisterende verbindingen |
| Host | Besturingssysteem, platform en versie, kernelversie en architectuur, uptime, opstarttijd, virtualisatie en aantal processen |
| Processen | Tot 100 processen, die met het meeste CPU-gebruik en daarna geheugengebruik, en elk ander proces dat de procesfilters van de monitor noemen: naam, PID, opdracht, CPU in %, geheugen, status, threads, gebruiker en starttijd; een proces waarvan de opdrachtregel niet te lezen is, zoals een beveiligd Windows-proces, zonder zijn opdracht |

Waarden die het besturingssysteem niet levert, worden weggelaten, en een criterium op een waarde die het rapport niet heeft, wordt niet vervuld: een ontbrekende waarde is geen 0. Het tabblad **Metrieken** van de monitor toont grafieken van beschikbaarheid, CPU, geheugen, schijfgebruik en -I/O, gemiddelde belasting, swap, netwerkverkeer en -fouten, verbindingen, uptime en het aantal processen.

Op macOS delen de volumes van een schijf de vrije ruimte, dus het gebruik van elk volume, zoals `/`, is dat van de hele schijf. `df` telt daar alleen de bestanden van dat ene volume als gebruikt.

## Bewakingscriteria

Criteria bepalen wanneer de monitor online, verminderd of offline is, en wanneer hij een waarschuwing of een incident opent. Elk filter in een criterium heeft een **Filtertype**, een **Filtervoorwaarde** en bij de meeste typen een waarde.

| Filtertype | Wat het controleert | Filtervoorwaarden |
| --- | --- | --- |
| Is online | Of de agent onlangs heeft gerapporteerd (standaard in de laatste 3 minuten) | Waar, Onwaar |
| CPU-gebruik (in %) | Totaal CPU-gebruik | Groter dan, Kleiner dan, Groter dan of gelijk aan, Kleiner dan of gelijk aan |
| Geheugengebruik (in %) | Geheugen in gebruik | Zelfde als CPU |
| Schijfgebruik (in %) | Gebruik van de schijf die in **Schijfpad** staat | Zelfde als CPU |
| Swapgebruik (in %) | Swap in gebruik | Zelfde als CPU |
| CPU-IO-wachttijd (in %) | Aandeel van de CPU-tijd dat op I/O wacht | Zelfde als CPU |
| Gemiddelde belasting (1 minuut) | Gemiddelde belasting over de laatste minuut | Zelfde als CPU |
| Gemiddelde belasting (5 minuten) | Gemiddelde belasting over de laatste 5 minuten | Zelfde als CPU |
| Gemiddelde belasting (15 minuten) | Gemiddelde belasting over de laatste 15 minuten | Zelfde als CPU |
| Naam van serverproces | Of er een proces met deze naam draait (hoofdletterongevoelig) | Wordt uitgevoerd, Wordt niet uitgevoerd |
| Opdracht van serverproces | Of er een proces met precies deze opdrachtregel draait (hoofdletterongevoelig) | Wordt uitgevoerd, Wordt niet uitgevoerd |
| PID van serverproces | Of er een proces met deze PID draait | Wordt uitgevoerd, Wordt niet uitgevoerd |

**Schijfpad** accepteert een koppelpunt of een apparaat, zoals `/`, `/mnt/data`, `C:\` of `/dev/sda1`; leeg gelaten is het `/`. Vul `*` in om elke schijf te controleren die de agent rapporteert: elke schijf die de drempel overschrijdt, krijgt een eigen waarschuwing, zodat een tweede schijf die volloopt niet verborgen blijft achter de openstaande waarschuwing van de eerste. Hoofdletters en een afsluitende `/` of `\` maken niet uit, en een apparaat staat voor de schijf die ervan is gekoppeld. Een pad dat geen schijf noemt die de agent rapporteert, komt niet overeen. Kan de agent de processen van de server niet lezen, dan heeft zijn rapport geen proceslijst en komt geen procesfilter overeen, of het nu controleert dat een proces draait of dat het niet draait.

Een procesfilter controleert elk proces op de server, niet alleen de 100 die een rapport opsomt. Bij het starten, en daarna elke 5 minuten, vraagt de agent OneUptime naar de namen, opdrachtregels en PID's die de procesfilters van de monitor noemen, en elk rapport voegt een proces toe voor elk daarvan dat hij tussen de overige vindt. Een filter dat is toegevoegd of gewijzigd sinds de agent het laatst vroeg, controleert tot de volgende vraag alleen de processen die het rapport opsomt: een proces daartussen draait, en van een proces daarbuiten is niet bekend of het draait, dus aan geen van beide voorwaarden is voldaan. Een agent van versie 18.3.0 of ouder vraagt niet, en een proces buiten de 100 die hij opsomt, telt als niet actief: werk hem bij om elk proces te laten controleren.

### Over een periode evalueren

**Evalueer deze criteria over een bepaalde periode** is een apart selectievakje in het criteriaformulier, geen filtervoorwaarde. Het is beschikbaar voor **Is online** en voor elk numeriek filtertype. Zet het aan om een aggregaat te vergelijken – gekozen onder **Evalueren** (Gemiddelde, Som, Maximale waarde, Minimale waarde, Percentiel, Alle waarden, Willekeurige waarde, Aantal, Percentage, Statuswijzigingen, Vorige controle) over het venster dat **Voor de laatste** instelt – in plaats van de waarde van de laatste controle. Bij een **Is online**-filter is het venster hoe lang de agent stil mag zijn voordat de server als offline telt.

De optie **Alle waarden** komt pas overeen als het venster echt met gegevens is gevuld. Een monitor die net is gemaakt, of een monitor waarvan de controles niet meer werden vastgelegd, heeft te weinig geschiedenis om iets over de laatste N minuten te zeggen; het criterium wacht dan in plaats van overeen te komen op de ene meting die het heeft. **Willekeurige waarde** is de instelling voor "laat het me weten zodra één controle de grens overschrijdt" en gaat nog steeds meteen af.

**Als geen gegevens** bepaalt wat er gebeurt zolang het venster het criterium niet kan onderbouwen:

| Als geen gegevens | Gedrag | Gebruik het voor |
| --- | --- | --- |
| **Ignore** (standaard) | Het criterium komt niet overeen. | Gewone drempelwaarschuwingen. |
| **Trigger** | De ontbrekende gegevens worden als het probleem behandeld. | Heartbeat-achtige controles, waarbij stilte zelf een storing is. |
| **Treat As Zero** | Het venster wordt vergeleken als één enkele nul. | Tellers, waarbij "geen gebeurtenissen" echt nul betekent. |

> [!TIP]
> CPU en belasting pieken voortdurend kort. Evalueer ze over een paar minuten met **Gemiddelde** of **Alle waarden** in plaats van op één enkel rapport te waarschuwen.

### Voorbeeldcriteria

| Doel | Filtertype | Filtervoorwaarde | Waarde |
| --- | --- | --- | --- |
| De server offline markeren als de agent stopt met rapporteren | Is online | Onwaar | — |
| Waarschuwen als het CPU-gebruik boven 90% komt | CPU-gebruik (in %) | Groter dan | `90` |
| Waarschuwen als de rootschijf meer dan 85% vol is | Schijfgebruik (in %), **Schijfpad** `/` | Groter dan | `85` |
| Waarschuwen voor elke schijf die meer dan 85% vol is, één waarschuwing per schijf | Schijfgebruik (in %), **Schijfpad** `*` | Groter dan | `85` |
| Waarschuwen als het geheugengebruik boven 80% komt | Geheugengebruik (in %) | Groter dan | `80` |
| Waarschuwen als nginx niet meer draait | Naam van serverproces | Wordt niet uitgevoerd | `nginx` |

## Problemen oplossen

:::details De agent rapporteert niet
- Controleer of de service draait: `sudo oneuptime-infrastructure-agent status`.
- Lees het logboek: `sudo oneuptime-infrastructure-agent logs -n 50`. Een regel `Metrics successfully pushed to OneUptime server` betekent dat OneUptime de geheime sleutel heeft gecontroleerd en een rapport heeft geaccepteerd. Het tabblad **Metrieken** van de monitor toont grafieken van de server zodra OneUptime het rapport heeft verwerkt.
- De agent controleert de geheime sleutel bij het starten en stopt als OneUptime hem weigert, met de logregel `Secret key is invalid`. Vergelijk de sleutel met die op de pagina **Instellingen** van de monitor, onder **Geheime sleutel voor servermonitor opnieuw instellen**. Zolang OneUptime onbereikbaar is, logt de agent `The secret key could not be verified with OneUptime yet` en probeert hij het opnieuw.
- Zorg dat de server uw OneUptime-URL via HTTPS kan bereiken en dat geen firewall uitgaande verbindingen blokkeert.
:::

:::details `sudo` meldt dat de opdracht niet gevonden is
De pakketten zetten de agent in `/usr/bin`, dat op elk pad staat. Uitgevoerd met `sudo` zet het installatiescript hem in `/usr/local/bin`, dat sommige systemen, zoals RHEL, buiten het pad van sudo laten: daar toont het script de opdrachten met het volledige pad van de agent, `sudo /usr/local/bin/oneuptime-infrastructure-agent configure ...`. Vroeger zette het script de agent in `$HOME/bin`, onder `sudo` dus `/root/bin`: start een toen geïnstalleerde agent met dat volledige pad, of installeer hem opnieuw. Om de agent in plaats daarvan in een map op het systeempad te installeren, geeft u `-b` aan het script mee:

```bash
curl -sSL https://oneuptime.com/docs/static/scripts/infrastructure-agent/install.sh | sudo bash -s -- -b /usr/bin
```
:::

:::details `start` meldt dat de serviceconfiguratie niet gevonden is
`configure` is niet uitgevoerd, of `uninstall` heeft de configuratie verwijderd. Voer `configure` uit met de geheime sleutel en de URL, en daarna `start`.
:::

:::details De monitor gaat nooit offline als de server uitvalt
Alleen een **Is online**-criterium markeert een stille server als offline. Voeg er een toe met de **Filtervoorwaarde** op **Onwaar**, en stel de monitorstatus in die het toepast.
:::

:::details Rapporten komen niet door de proxy
- Controleer de proxy-URL en de poort die u aan `--proxy-url` hebt meegegeven.
- Zorg dat de proxy verbindingen naar uw OneUptime-URL toestaat.
- Om de proxy te wijzigen, voert u `stop` en `uninstall` uit, daarna `configure` met de nieuwe `--proxy-url`, en `start`.
:::

## Volgende stappen

:::cards
- [Host-monitor](/docs/monitor/host-monitor): De monitor voor nieuwe servers, gebouwd op OpenTelemetry-hostmetrieken.
- [OpenTelemetry-collector op de host](/docs/telemetry/host-otel-collector): Hostmetrieken en -logboeken versturen vanaf Linux, macOS en Windows.
- [Incident- en waarschuwingstemplates](/docs/monitor/incident-alert-templating): CPU-, geheugen-, schijf- en procesgegevens in incidenttitels opnemen.
:::
