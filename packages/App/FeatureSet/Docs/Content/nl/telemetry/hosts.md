# Hosts

Voeg met één opdracht een Linux-, Windows- of macOS-machine toe aan OneUptime. De opdracht installeert de OpenTelemetry Collector op de host, en OneUptime stuurt de collector zijn configuratie en houdt die actueel: er is geen `config.yaml` om te schrijven, naar elke host te kopiëren of gelijk te houden. Om te wijzigen wat je hosts verzamelen, bewerk je één keer een collectorconfiguratie, en elke host waarvoor die geldt krijgt de wijziging binnen twee minuten.

:::cards
- [Een host toevoegen](#een-host-toevoegen): Eén opdracht op Linux, Windows of macOS.
- [Zien welke hosts aandacht vragen](#zien-welke-hosts-aandacht-vragen): Eerst wat kapot is, dan de gezondheid, CPU, het geheugen en de schijf van elke host.
- [Wijzigen wat hosts verzamelen](#wijzigen-wat-hosts-verzamelen): Collectorconfiguraties per systeem en label, met elke versie bewaard.
- [De collector van een host controleren](#de-collector-van-een-host-controleren): De configuratie die hij uitvoert, de versie ervan en waarom een configuratie niet startte.
- [Wat een configuratie mag](#wat-een-configuratie-mag): De host lezen en alleen naar deze OneUptime sturen.
:::

## Hoe het werkt

De opdracht installeert twee programma's uit de releases van de OpenTelemetry Collector, elk gecontroleerd tegen de SHA-256 die de release publiceert: `otelcol-contrib`, de collector die de host leest, en `opampsupervisor`, die de collector uitvoert en op de configuratie houdt die OneUptime via OpAMP stuurt, het OpenTelemetry Agent Management Protocol. Beide draaien als de service `oneuptime-collector`.

```mermaid title="Eén opdracht, daarna houdt OneUptime de host geconfigureerd"
flowchart TB
    command["De installatieopdracht<br/>op de host"] --> supervisor["opampsupervisor"]
    supervisor -->|"vraagt om zijn configuratie<br/>elke 2 minuten"| oneuptime["OneUptime"]
    oneuptime -->|"de configuratie die<br/>de host uitvoert"| supervisor
    supervisor --> collector["otelcol-contrib"]
    collector -->|"OTLP via HTTPS"| oneuptime
```

De supervisor vraagt OneUptime ongeveer elke 2 minuten om de configuratie van de host, met je ingestiesleutel, en meldt welke configuratie de host uitvoert en of die is gestart. De host wordt onder **Hosts** geregistreerd zodra de supervisor voor het eerst verbinding maakt, met de naam van de machine, en zijn pagina's vullen zich naarmate zijn metrics en logs binnenkomen.

Elke host voert één configuratie uit, gekozen in deze volgorde:

| De host voert uit | Wanneer |
| --- | --- |
| De configuratie die op zijn pagina **Collector** voor hem is gekozen | Iemand heeft er een gekozen. |
| De eerste van de **Collectorconfiguraties** die voor hem geldt | Een configuratie geldt als die voor het systeem van de host is en, als ze labels noemt, de host er een van heeft. |
| De standaard van OneUptime voor zijn systeem | Er geldt geen configuratie. |

De standaard van OneUptime leest op elk systeem CPU, geheugen, schijven, bestandssystemen, netwerk en processen; op Linux de journal en systemd-units, waar de host ze heeft; op Windows de gebeurtenislogboeken System, Application en Security, de logboeken van Sysmon, Microsoft Defender en PowerShell waar de host ze heeft, en de Windows-services; en op macOS de installatie- en wifi-logs in `/var/log`. Op een domeincontroller leest ze ook de gebeurtenislogboeken en cijfers van de directory. Ze laat de bestandssystemen weg die bewust vol zijn, zoals snap-pakketten en `/dev` op macOS, zodat die het sjabloon High Filesystem Usage nooit blijvend laten afgaan. Ze volgt de releases van OneUptime, zodat een host op de standaard de verbeteringen van OneUptime daaraan krijgt.

## Voordat je begint

- Een ingestiesleutel. **Host toevoegen** maakt er een voor je aan, of kies er een die je hebt gemaakt onder **Projectinstellingen → Telemetrie & APM → Ingestiesleutels**.
- Beheerdersrechten op de host: `sudo` op Linux en macOS, PowerShell als administrator op Windows.
- Linux met systemd, Windows 10 of Windows Server 2019 en later, of macOS op Apple silicon of Intel.
- Uitgaand HTTPS van de host naar je OneUptime-URL, rechtstreeks of via een proxy.

## Een host toevoegen

:::steps
### Open Host toevoegen

Open **Producten → Infrastructuur → Hosts** en kies **Host toevoegen**. Kies wat er op de host draait: Linux, Windows of macOS. De nodes van een Kubernetes-cluster worden in plaats daarvan bewaakt door de [Kubernetes Agent](/docs/telemetry/kubernetes-agent). Android-kiosken, POS-terminals en handhelds gebruiken de [Android-agent](/docs/telemetry/android-agent).

### Kies een ingestiesleutel

Kies een sleutel, of maak er een aan in het dialoogvenster. De opdracht hieronder vult hem in.

### Voer de opdracht uit op de host

Kopieer de opdracht uit het dialoogvenster en voer hem uit op de host. Dat duurt ongeveer een minuut. Dit zijn dezelfde opdrachten, met je OneUptime-URL en sleutel in plaats van de voorbeelden:

:::tabs
@tab Linux
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --url https://oneuptime.com --key YOUR_INGESTION_KEY
```
@tab macOS
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --url https://oneuptime.com --key YOUR_INGESTION_KEY
```
@tab Windows
```powershell
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12; & ([scriptblock]::Create((Invoke-RestMethod -Uri 'https://oneuptime.com/docs/static/scripts/host-collector/install.ps1'))) -Url 'https://oneuptime.com' -Key 'YOUR_INGESTION_KEY'
```
:::

Elke OneUptime serveert zijn eigen installatieprogramma's, zodat een zelf gehoste OneUptime het installatieprogramma van zijn eigen release uitdeelt: vervang `https://oneuptime.com` op beide plaatsen door je URL.

### Wacht op de host

De laatste stap van het dialoogvenster volgt de host: hij meldt wanneer de host verbinding maakt en wanneer zijn eerste gegevens binnenkomen, meestal binnen een minuut, met een link naar de host. Meldt de collector van de host een probleem, zoals een configuratie die niet startte, dan zegt de stap welk, met een link naar de pagina **Collector** van de host. Heeft de host na een paar minuten geen verbinding gemaakt of geen gegevens gestuurd, dan zegt de stap wat je moet controleren, met de opdracht die het log van de collector op de host leest. In de lijst staat hij als **Wordt gestart** tot zijn eerste metrics binnenkomen, en daarna met zijn gezondheid, **Gezond** als er niets aandacht nodig heeft, en zijn collector **Actief**. De pagina **Topologie** van de host tekent op één kaart wat erop draait, wat hem aanroept en wat hij aanroept: zie [Topologie](/docs/telemetry/topology#de-eigen-kaart-van-een-resource-openen).
:::

## Wat als host telt

De lijst **Hosts** toont de machines die hun eigen telemetrie versturen vanuit een collector op de machine. Andere telemetrie noemt ook een machine in `host.name`, maar voegt nooit een host toe:

- de telemetrie van een Docker- of Podman-host, die `container.runtime` bevat: die staat onder **Docker** of **Podman**;
- de telemetrie van een Kubernetes-cluster, -node of -pod, die `k8s.cluster.name`, `k8s.node.name` of `k8s.pod.name` bevat: die staat onder **Kubernetes**;
- de eigen telemetrie van een container, die `container.id` bevat, en die van een applicatie, die `telemetry.sdk.name` bevat: die staat onder de service van de applicatie.

Eerdere releases voegden sommige van deze machines toe als hosts: Docker- en Podman-hosts, Kubernetes-nodes en -pods, en een host voor elke pod van een app die rechtstreeks naar OneUptime exporteert, met elke uitrol één meer. De upgrade heeft ze gearchiveerd, elk met een vermelding in zijn feed die zegt waarom. Elke host die je zelf hebt toegevoegd, elke host waarvan OneUptime de collector beheert en elke host die de eigen metingen van een host stuurde, bleef behouden. De gearchiveerde staan onder **Geavanceerd → Gearchiveerd** in de lijst **Hosts**, waar **Uit het archief halen** er een terugbrengt.

## Zien welke hosts aandacht vragen

De lijst **Hosts** begint met **Vraagt aandacht**: elke host die kapot is of aandacht nodig heeft, het dringendste eerst, elk met de reden en één stap naar zijn pagina. Een host die niet meer rapporteert, zegt wanneer hij dat het laatst deed. Vraagt niets aandacht, dan is er geen kaart.

Daaronder zegt de **Status** van elke host in één woord hoe hij ervoor staat, met de reden eronder, en **CPU**, **Geheugen** en **Schijf** tonen wat hij het laatst meldde:

| Status | Wanneer |
| --- | --- |
| **Gezond** | Hij rapporteert, en niets aan hem heeft aandacht nodig. |
| **Verminderd** | Iets heeft aandacht nodig: een bestandssysteem of de inodes ervan voor meer dan 85% vol, geheugen voor meer dan 90% gebruikt, swap voor meer dan 80% gebruikt, een belastingsgemiddelde over 15 minuten boven het dubbele van zijn kernen, een mislukte systemd-unit of een collectorconfiguratie die niet is gestart. |
| **Ongezond** | Iets is kritiek: een bestandssysteem of de inodes ervan voor meer dan 95% vol, of geheugen voor meer dan 95% gebruikt. |
| **Rapporteert niet** | Er is 15 minuten niets van hem binnengekomen, of er ontbreken twee metingen achter elkaar als een sonde hem minder vaak dan elke 5 minuten leest. Zijn laatste metingen kloppen niet meer, dus zijn rij toont geen getallen en zegt wanneer hij het laatst rapporteerde. |
| **Wordt gestart** | Zijn collector heeft zich in de laatste tien minuten geregistreerd, en zijn eerste metrics zijn onderweg. Een host die daarna niets heeft gestuurd, toont **Nog geen gegevens**. |
| **Rapporteert** | Hij rapporteert, maar stuurt geen van de metingen die deze regels beoordelen, zoals een host waarvan de collector zonder `hostmetrics` is geconfigureerd. |

De metingen zijn de laatste melding van de host, die OneUptime ongeveer eens per minuut bij de host bewaart, dus de lijst heeft geen tijdsbereik om te kiezen. Een balk wordt oranje waar een host aandacht nodig heeft en rood waar hij kritiek is. **CPU** is de bezette tijd over alle kernen en wordt oranje boven 90%, nooit rood: een drukke CPU is een host aan het werk, en het belastingsgemiddelde zegt wanneer werk zich ophoopt. **Schijf** is het volste bestandssysteem, met zijn koppelpunt eronder, zoals `df` zijn `Use%` toont: ruimte die voor root is gereserveerd telt niet mee.

Het **Overzicht** van een host zegt hetzelfde: zijn gezondheid naast de toestand van zijn collector, hoe lang hij al draait, en **Vraagt aandacht** voor zijn eigen bestandssystemen, geheugen, swap en belasting, zijn collector en elke mislukte systemd-unit, die de pagina van die unit opent. **Hostwaarschuwingen** toont de [waarschuwingen die OneUptime aanbeveelt](/docs/monitor/host-monitor#kant-en-klare-waarschuwingssjablonen) voor een host en welke daarvan deze bewaken, en de knop ervan opent **Aanbevelingen** met de rest geselecteerd.

Hoe lang een host al draait komt uit `system.uptime`, dat de scraper `system` van de standaardconfiguratie van OneUptime stuurt. Een eigen configuratie heeft die scraper ook nodig: zie [OpenTelemetry Collector voor hosts](/docs/telemetry/host-otel-collector).

## Hosts labelen

Voeg labels toe aan de opdracht, en de host heeft ze vanaf het moment dat hij verbinding maakt:

:::tabs
@tab Linux
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --url https://oneuptime.com --key YOUR_INGESTION_KEY --label env=production --label team=payments
```
@tab macOS
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --url https://oneuptime.com --key YOUR_INGESTION_KEY --label env=production --label team=payments
```
@tab Windows
```powershell
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12; & ([scriptblock]::Create((Invoke-RestMethod -Uri 'https://oneuptime.com/docs/static/scripts/host-collector/install.ps1'))) -Url 'https://oneuptime.com' -Key 'YOUR_INGESTION_KEY' -Label 'env=production','team=payments'
```
:::

`env=production` wordt het label `env:production`. Labels worden toegevoegd, nooit verwijderd: voer de opdracht opnieuw uit met een ander label en de host heeft ze allebei. Je kunt hosts ook labelen in de lijst **Hosts** of met **Labelregels**. Een collectorconfiguratie die labels noemt, is alleen voor hosts met een van die labels, zodat dezelfde opdracht met andere labels elke groep hosts een eigen configuratie geeft.

## Wijzigen wat hosts verzamelen

:::steps
### Maak een collectorconfiguratie

Open **Producten → Infrastructuur → Hosts → Configuratie → Collectorconfiguraties** en kies **Collectorconfiguratie aanmaken**. Geef haar een naam, het systeem van de hosts waarvoor ze is en, om er maar een deel van te bereiken, hun labels. Haar configuratie begint als de standaard van OneUptime voor dat systeem.

### Bewerk haar config.yaml

Kies op de pagina van de configuratie **Configuratie bewerken**, wijzig de YAML en sla op. OneUptime controleert hem eerst en weigert een configuratie die het niet kan versturen, met de reden: zie [Wat een configuratie mag](#wat-een-configuratie-mag). Houd in een Linux-configuratie de `operators` van de receiver `journald`: ze bergen elke journal-regel op onder zijn systemd-unit, en de pagina van een mislukte unit zegt daaruit waarom die mislukte. Een configuratie zonder ze kan ze overnemen uit **Configuratie bekijken** van de Linux-standaard.

### Zie haar de hosts bereiken

Elke opgeslagen wijziging is een nieuwe versie, en de hosts waarvoor ze geldt krijgen haar binnen twee minuten. Het tabblad **Hosts** van de configuratie toont elke host, de status van zijn collector en de versie die hij uitvoert.
:::

Een host voert de eerste configuratie in de lijst uit die voor hem geldt: sleep de rijen in **Collectorconfiguraties** om de volgorde te wijzigen. Zet de nauwste configuraties bovenaan, zoals een voor webservers met `env:production`, en brede, zoals een voor elke Linux-host, daaronder. Elke rij toont hoeveel hosts de configuratie uitvoeren, en op hoeveel ze mislukte. De kaart **Standaarden van OneUptime** onder de lijst toont wat een host uitvoert als er geen configuratie geldt, en hoeveel hosts dat doen. Om dat voor een systeem te wijzigen, kiest u bij de standaard ervan **Configuratie bekijken** en daarna **Een configuratie hiervan maken**.

De standaard van OneUptime voor Windows leest uit het gebeurtenislogboek Security alleen de gebeurtenissen die [Beveiligingsgebeurtenissen](/docs/telemetry/security-events) leest: aan- en afmeldingen, gestarte processen, wijzigingen in accounts, groepen, services, geplande taken en het auditbeleid, en het wissen van het logboek. Van een domeincontroller komen daar wijzigingen in groepsbeleid, vertrouwensrelaties en het wachtwoordbeleid bij, kopieën van de wachtwoordhashes van het domein en Kerberos-tickets in RC4, die te kraken zijn. Netwerk- en serviceaanmeldingen en alle andere Kerberos-tickets, het grootste deel van het log van een domeincontroller of een bestandsserver, blijven op de host. Om het hele logboek te sturen, maak je een configuratie van de Windows-standaard en zet je in de receiver `windows_event_log/security` ervan `channel: Security` in de plaats van de `query` en de `operators`: de receiver neemt een kanaal of een query, niet allebei.

Van een domeincontroller stuurt de standaard van OneUptime voor Windows ook de fouten en waarschuwingen uit de gebeurtenislogboeken Directory Service, DFS Replication en DNS Server, elk met het logboek en de gebeurtenis-ID in de attributen `winlog.channel` en `winlog.event_id`, en vijf cijfers van de directory: LDAP-sessies, binds en zoekopdrachten per seconde, hoelang de laatste geslaagde bind duurde en de replicatiebewerkingen die wachten. Andere Windows-hosts sturen wat ze van de drie logboeken hebben, zoals dat van een DNS-server. Een host die er geen heeft, stuurt niets extra, en het log van zijn collector noemt bij het starten de ontbrekende. Je eigen Collectorconfiguratie blijft zoals ze is: om ze eraan toe te voegen, kopieer je de vier receivers uit **Configuratie bekijken** van de Windows-standaard en noem je ze in de pipelines van de configuratie. De handleiding [Active Directory](/docs/telemetry/active-directory) maakt er een dashboard, waarschuwingen en beveiligingsregels van.

### Versies en terugzetten

Het tabblad **Versies** van een configuratie bewaart elke opgeslagen wijziging, de nieuwste eerst, met wie haar opsloeg en wanneer. Kies **Bekijken** om een versie te lezen, en **Terugzetten** om haar opnieuw naar de hosts te sturen: ze wordt opgeslagen als een nieuwe versie die zegt welke ze terugzette, zodat de lijst altijd vertelt wat elke host kreeg.

### Kies een configuratie voor één host

Kies op de pagina **Collector** van een host **Configuratie wijzigen** en kies een configuratie voor alleen deze host. Configuraties voor het systeem van de host en voor elk systeem worden aangeboden. Kies Automatisch om de host terug te geven aan de lijst. Een host waarvan de gekozen configuratie wordt verwijderd, gaat vanzelf terug naar de lijst.

### Als een configuratie niet start

De supervisor controleert een nieuwe configuratie met de collector voordat hij erop overschakelt, en gaat terug naar de laatste configuratie die werkte als er een niet start. De host blijft al die tijd versturen. Zijn pagina **Collector** toont **Configuratie mislukt** met de reden van de collector, zoals een logbestand dat de collector niet mag lezen, en OneUptime stuurt die configuratie pas opnieuw naar de host als ze verandert. Als je de oorzaak op de host hebt opgelost, kies je **Opnieuw proberen** om haar nog een keer te sturen.

## Wat een configuratie mag

Een configuratie die OneUptime stuurt, draait op elke host waarvoor ze geldt, dus OneUptime controleert haar bij elke opslag en weigert er een die een regel breekt:

| Regel | Waarom |
| --- | --- |
| Alleen de receivers, processors, exporters, extensions en connectors op de lijst van OneUptime | Ze leest de host en de services erop. Een component die programma's uitvoert of inloggegevens van een cloud of cluster leest, staat niet op de lijst. |
| Gegevens verlaten de host alleen via de exporter `otlp_http`, naar `${env:ONEUPTIME_URL}/otlp` met de header `x-oneuptime-token: ${env:ONEUPTIME_INGESTION_KEY}` | Elke host stuurt naar deze OneUptime, met de sleutel waarmee hij is geïnstalleerd. Geen configuratie bevat een sleutel. |
| `${env:NAME}` is de enige `${...}` die ze mag gebruiken | Een `${file:...}` of `${https:...}` zou op elke host worden gelezen en kan worden doorgestuurd. |
| Geen instelling die een programma uitvoert of een bestand verstuurt dat ze leest, zoals `journalctl_path` van journald | Een configuratie mag niet verder reiken dan de host lezen. |

Een configuratie kan toch een zijn die een host niet kan uitvoeren, zoals een receiver voor een ander systeem of een logbestand dat daar niet bestaat. De collector op elke host controleert dat voordat hij overschakelt, zoals [Als een configuratie niet start](#als-een-configuratie-niet-start) beschrijft.

## De collector van een host controleren

Open de host en zijn pagina **Collector**. Die toont hoe de collector ervoor staat, de configuratie die hij uitvoert en **Waarom deze configuratie**, de versie die hij uitvoert, zijn **Laatste melding** en zijn **Collectorrelease**. Onder **Op de host** staan de opdrachten om hem te controleren vanuit een shell op de host: of zijn service draait, zijn log en een herstart.

:::tabs
@tab Linux
```bash
sudo systemctl status oneuptime-collector
sudo journalctl -u oneuptime-collector -n 50
sudo systemctl restart oneuptime-collector
```
@tab macOS
```bash
sudo launchctl print system/com.oneuptime.collector
sudo tail -n 50 /usr/local/oneuptime-collector/log/collector.log
sudo launchctl kickstart -k system/com.oneuptime.collector
```
@tab Windows
```powershell
Get-Service oneuptime-collector
Get-WinEvent -FilterHashtable @{ LogName = 'Application'; ProviderName = 'oneuptime-collector' } -MaxEvents 50 | Format-List TimeCreated, Message
Restart-Service oneuptime-collector
```
:::

Op Linux draait de collector als de onbevoegde gebruiker `oneuptime-collector`, in de groepen `systemd-journal` en `adm`, zodat hij de journal en de logs in `/var/log` kan lezen. Op macOS draait hij als root, zoals launchd-daemons, en op Windows als LocalSystem, zodat hij elk gebeurtenislogboek en elke Windows-service kan lezen.

## Handmatig ingerichte hosts

Een host waarvan je de collector zelf hebt geïnstalleerd, met de handleiding [Host OpenTelemetry Collector](/docs/telemetry/host-otel-collector), blijft melden zoals voorheen, en OneUptime stuurt hem geen configuratie. Om hem over te dragen, open je de pagina **Collector** van de host: de opdracht daar voegt `--replace-existing` toe, dat de handmatig geïnstalleerde collector (de service `otelcol-contrib`) stopt en uitschakelt, zodat de host niet dubbel meldt. De host behoudt zijn naam, zijn geschiedenis en zijn labels.

## Installatieopties

Voer de opdracht opnieuw uit om een van deze te wijzigen, of om over te stappen op een nieuwere release: ze vervangt wat ze installeerde en laat de host in OneUptime zoals hij is.

| Linux en macOS | Windows | Wat het doet |
| --- | --- | --- |
| `--url URL` | `-Url URL` | Waar OneUptime is. |
| `--key KEY` | `-Key KEY` | Een telemetrie-ingestiesleutel van je project. |
| `--host-name NAME` | `-HostName NAME` | Welke host in OneUptime de machine is, met de **Hostnaam (host.name)** van die host, hoe de machine zichzelf ook noemt. De opdracht op de eigen pagina **Collector** van een host bevat deze optie. |
| `--label KEY=VALUE` | `-Label KEY=VALUE` | Labelt de host. Herhaal het voor meer labels; op Windows som je ze op met komma's. |
| `--env NAME=VALUE` | `-EnvVar NAME=VALUE` | Geeft de collector een omgevingsvariabele, voor configuraties die `${env:NAME}` lezen. |
| `--version VERSION` | `-Version VERSION` | De collectorrelease die wordt geïnstalleerd, standaard 0.167.0. |
| `--download-url URL` | `-DownloadUrl URL` | Downloadt de releases van een mirror met dezelfde mappenstructuur als die van GitHub. |
| `--proxy URL` | `-Proxy URL` | Stuurt de downloads en al het verkeer van de collector via een HTTP-proxy. |
| `--memory-limit MIB` | `-MemoryLimit MIB` | Hoeveel geheugen de collector hooguit mag gebruiken, in MiB: standaard 1024, minstens 512, of 0 voor geen limiet. Op Linux wordt de collector herstart als hij meer gebruikt. |
| `--replace-existing` | `-ReplaceExisting` | Stopt en schakelt een handmatig geïnstalleerde collector uit. |
| `--uninstall` | `-Uninstall` | Verwijdert de collector en alles wat de opdracht installeerde. |

## Verwijderen

:::tabs
@tab Linux
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --uninstall
```
@tab macOS
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --uninstall
```
@tab Windows
```powershell
& ([scriptblock]::Create((Invoke-RestMethod -Uri 'https://oneuptime.com/docs/static/scripts/host-collector/install.ps1'))) -Uninstall
```
:::

De host blijft met zijn geschiedenis in OneUptime: archiveer of verwijder hem in de lijst **Hosts**.

## Problemen oplossen

:::details De opdracht meldt dat OneUptime de sleutel weigerde
HTTP `401`: de sleutel is fout, verlopen of verwijderd. HTTP `422`: hij is uitgeschakeld, een browsersleutel of vastgezet op één service. Kies in **Host toevoegen** een ingeschakelde serversleutel en voer de opdracht opnieuw uit: ze vervangt de sleutel op de host.
:::

:::details De opdracht meldt dat OneUptime niet is gevonden
HTTP `404`: het adres waar de collector om zijn configuratie vraagt, je OneUptime-URL gevolgd door `/telemetry/opamp/v1`, bereikt OneUptime niet. Controleer of `--url` (`-Url` op Windows) het adres is waarop je OneUptime opent, zonder iets erachter. Staat er een eigen proxy of load balancer voor OneUptime, laat die dan `/telemetry/opamp/v1` naar OneUptime sturen, zoals hij `/otlp` stuurt. De collector blijft elke 30 seconden vragen, dus de host maakt verbinding zodra het adres werkt.
:::

:::details De host verschijnt niet
Controleer of de host je OneUptime-URL via HTTPS bereikt, en lees daarna het log van de collector met de opdracht voor zijn systeem in [De collector van een host controleren](#de-collector-van-een-host-controleren).
:::

:::details De host maakt verbinding, maar er komen geen gegevens binnen
De collector maakt verbinding op je OneUptime-URL gevolgd door `/telemetry/opamp/v1`, maar stuurt zijn gegevens naar je OneUptime-URL gevolgd door `/otlp`. Staat er een proxy, firewall of load balancer tussen de host en OneUptime, zorg dan dat die ook `/otlp` doorlaat. Het log van de collector zegt wat hij niet kon versturen: zie [De collector van een host controleren](#de-collector-van-een-host-controleren).
:::

:::details De host meldt dat zijn configuratie mislukte
Zijn pagina **Collector** toont waarom de configuratie niet startte. De host blijft de laatste configuratie uitvoeren die werkte, en krijgt de mislukte opnieuw als de configuratie verandert of als je **Opnieuw proberen** kiest.
:::

:::details De host toont 'Rapporteert niet'
OneUptime heeft al meer dan 15 minuten niets gehoord van de supervisor van de host. Controleer of de service `oneuptime-collector` draait en of de host OneUptime nog bereikt.
:::

:::details De CPU, het geheugen of de schijf van een host toont een streepje
OneUptime toont liever geen getal dan een oud getal: de host heeft de status **Rapporteert niet**, of zijn collector stuurt geen `hostmetrics`. Een collector die u zelf hebt geconfigureerd, heeft de receiver `hostmetrics` nodig met de scrapers `cpu`, `memory` en `filesystem`, zoals in [OpenTelemetry Collector voor hosts](/docs/telemetry/host-otel-collector).
:::

## Volgende stappen

:::cards
- [Hosts zonder agent](/docs/telemetry/hosts-agentless): Bewaak Linux-, Windows-, SNMP- of bare-metal BMC-hosts vanaf een sonde zonder een agent te installeren.
- [Host OpenTelemetry Collector](/docs/telemetry/host-otel-collector): Installeer de collector in plaats daarvan zelf en schrijf zelf zijn configuratie.
- [Hostmonitor](/docs/monitor/host-monitor): Krijg waarschuwingen over wat je hosts rapporteren.
- [Ingestiesleutels](/docs/telemetry/ingestion-keys): Maak, beperk en roteer de sleutels waarmee hosts versturen.
- [Kubernetes Agent](/docs/telemetry/kubernetes-agent): Bewaak de nodes en workloads van een cluster.
- [Android-agent](/docs/telemetry/android-agent): Bewaak Android-kiosken, POS-terminals en handhelds via je apparaatbeheerder.
:::
