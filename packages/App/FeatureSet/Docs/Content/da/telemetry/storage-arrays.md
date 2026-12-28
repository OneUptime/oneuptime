# Lagerarray-agent

OneUptimes Lagerarray-agent overvåger lagerarrays: kapacitet og datareduktion, latens, IOPS og båndbredde, volumes, værter, pods og replikering, hardwaretilstand, filsystemer og buckets, og på NetApp ONTAP dets aggregater, SVM'er, LUN'er og SnapMirror-relationer. Den er en almindelig OpenTelemetry Collector, der scraper arrayets OpenMetrics-endpoints med en skrivebeskyttet brugers API-token (eller, for ONTAP, NetApps egen Harvest-exporter ved siden af), stempler hver metrik med dit arrays identitet og sender den til OneUptime. [Lagerarray-monitorer](/docs/monitor/storage-array-monitor) advarer ud fra det, der ankommer.

:::cards
- [Installér agenten](#installer-agenten): En skrivebeskyttet bruger, derefter installationsscriptet eller Docker Compose.
- [Dell PowerScale](#dell-powerscale): SNMP på klyngen, hver node aflæst, og hvad dens sider viser.
- [Hvad agenten indsamler](#hvad-agenten-indsamler): Hvert endpoint og de sider, der bygges ud fra det.
- [Overvågning af flere arrays](#overvågning-af-flere-arrays): Én agent pr. array, på én maskine.
- [Dell PowerMax](#dell-powermax): Ingen agent: en sonde læser hvert array bag Unisphere.
- [HPE 3PAR / Primera / Alletra](#hpe-3par-primera-alletra): Ingen agent: en sonde læser arrayet via HPEs Web Services API (WSAPI).
- [HPE Alletra 6000 / Nimble](#hpe-alletra-6000-nimble): Ingen agent: en sonde læser arraygruppen via Nimble OS REST API (port 5392).
- [Fejlfinding](#fejlfinding): Et diagnosescript og de sædvanlige problemer.
:::

## Sådan virker det

Storage Arrays er et produkt, der virker på samme måde for alle leverandører. Det understøtter:

| Array | `storage.system` | Sådan læser agenten det | Collector-konfiguration |
| --- | --- | --- | --- |
| **Pure Storage FlashArray**, Purity//FA 6.7 og senere | `purestorage.flasharray` | Arrayets eget OpenMetrics-endpoint (`https://<array>/metrics/...?namespace=purefa`): intet kører ved siden af collectoren | `otel-collector-config.yaml` (standarden) |
| **Pure Storage FlashArray**, ældre Purity//FA | `purestorage.flasharray` | Pures FlashArray OpenMetrics-exporter, som den samme Compose-fil kører som tjenesten `pure-fa-exporter` | `otel-collector-config.flasharray-exporter.yaml` |
| **Pure Storage FlashBlade** | `purestorage.flashblade` | Pures FlashBlade OpenMetrics-exporter, som den samme Compose-fil kører som tjenesten `pure-fb-exporter` | `otel-collector-config.flashblade.yaml` |
| **Dell PowerStore** | `dell.powerstore` | Dells PowerStore Metrics Exporter, som den samme Compose-fil bygger og kører som tjenesten `powerstore-exporter`; klyngens advarsler kommer via syslog til dens tjeneste `powerstore-syslog` | `otel-collector-config.powerstore.yaml` |
| **NetApp ONTAP** 9.12.1 og senere (AFF, FAS, ASA, ONTAP Select, Cloud Volumes ONTAP) og **Amazon FSx for NetApp ONTAP** | `netapp.ontap` | [NetApp Harvest](https://github.com/NetApp/harvest) 26.11, som den samme Compose-fil kører som tjenesten `netapp-harvest`: den logger ind på klyngens REST-API med en skrivebeskyttet bruger og en adgangskode | `otel-collector-config.netapp-ontap.yaml` |
| **Dell PowerScale** (Isilon), OneFS 8.0 og senere | `dell.powerscale` | Hver node over SNMP (Dells ISILON-MIB) med collectorens egen SNMP-receiver: intet kører ved siden af collectoren | `otel-collector-config.powerscale.yaml` |

ONTAP har ikke sit eget metrik-endpoint, så agenten kører NetApps open source-exporter, Harvest, ved siden af collectoren. Harvest læser klyngens REST-API og leverer det, den har læst, på Compose-netværket, med hver serie navngivet `netapp_<object>_<counter>`; collectoren scraper Harvest og sender dataene videre. Harvest skriver aldrig til klyngen, og dens AutoSupport-rapport til NetApp er slået fra.

**Dell PowerMax** (`dell.powermax`) kræver ingen agent: en OneUptime-sonde læser med en skrivebeskyttet konto hvert array, som en Unisphere for PowerMax administrerer. Se [Dell PowerMax](#dell-powermax).

**HPE 3PAR / Primera / Alletra** (`hpe.3par`) kræver heller ingen agent: en OneUptime-sonde logger ind på arrayets Web Services API (WSAPI v1, `/api/v1`) med en skrivebeskyttet `browse`-konto. Se [HPE 3PAR / Primera / Alletra](#hpe-3par-primera-alletra).

**HPE Alletra 6000 / Nimble** (`hpe.nimble`) kræver heller ingen agent: en OneUptime-sonde logger ind på arraygruppens Nimble OS REST API v1 (`/v1` på HTTPS-port `5392`) med en skrivebeskyttet `guest`-konto. Se [HPE Alletra 6000 / Nimble](#hpe-alletra-6000-nimble).

Pure Storage skiftede navn til **Everpure** i februar 2026. FlashArray, FlashBlade og Purity beholdt deres navne, og det gjorde metrikkerne `purefa_*` og `purefb_*` også, så alt på denne side gælder for arrays, der sælges under begge navne.

En **Dell PowerScale**-klynge læses på en anden måde: agenten aflæser hver af dens noder over SNMP med en skrivebeskyttet community eller SNMPv3-bruger og intet API-token. [Dell PowerScale](#dell-powerscale) beskriver alt fra at slå SNMP til og frem til det, dens sider viser; installationstrinene nedenfor gælder Pure Storage.

```mermaid title="Fra arrayet til OneUptime"
flowchart TB
    collector["Collector"] -->|"FlashArray,<br/>Purity//FA<br/>6.7+"| array["Arrayet,<br/>port 443"]
    collector -->|"ældre FlashArray,<br/>FlashBlade"| exporter["Pures<br/>eksportør"]
    exporter -->|"API-token"| array
    collector -->|"ONTAP"| harvest["NetApp<br/>Harvest"]
    harvest -->|"skrivebeskyttet bruger,<br/>REST-API"| cluster["Klyngen,<br/>port 443"]
    array ~~~ nodes
    collector -->|"SNMP"| nodes["PowerScale:<br/>hver node,<br/>UDP 161"]
    collector -->|"OTLP"| oneuptime["OneUptime"]
    cluster ~~~ dell
    collector -->|"PowerStore"| dell["Dells<br/>eksportør"]
    dell -->|"brugernavn og<br/>adgangskode,<br/>REST-API"| powerstore["PowerStore-<br/>klyngen,<br/>port 443"]
    powerstore -->|"syslog på<br/>port 5514"| syslog["Syslog-<br/>collector"]
    syslog -->|"OTLP"| oneuptime
```

Én agent overvåger ét array: Kør én agent pr. array (se [Overvågning af flere arrays](#overvågning-af-flere-arrays)). Arrayet registrerer sig med sine første data under det navn, agenten stempler på hver metrik som `storage.array.name`.

## Før du begynder

- Docker Engine 20.10 eller nyere med Docker Compose v2-pluginet, på en maskine, der kan nå arrayets administrationsgrænseflade over HTTPS (TCP 443).
- En administratorkonto på arrayet til at oprette en bruger med den indbyggede rolle **readonly** og et API-token til den. På ONTAP en klyngeadministrator (på Amazon FSx for NetApp ONTAP `fsxadmin`) til at oprette en skrivebeskyttet REST-bruger med en adgangskode.
- Til en Dell PowerStore en x86-64-maskine (Dell bygger kun sin eksportør til x86-64) og en PowerStore-bruger til agenten: se [Dell PowerStore](#dell-powerstore).
- En indtagelsesnøgle. Opret en under **Projektindstillinger → Telemetri og APM → Indtagelsesnøgler**, og kopiér dens værdi.

### Hvor agenten skal køre

Agenten taler med arrayets administrationsgrænseflade over HTTPS, så den kan køre på enhver maskine med Docker og en rute til administrationsnetværket på TCP 443: en overvågningsvært eller en lille administrations-VM. Foretræk en maskine, hvis eget lager ikke ligger på det array, den overvåger: Hvis arrayet går ned, bør din overvågning ikke gå ned med det. Den valgfrie syslog-listener kræver også, at arrayet kan nå agenten på syslog-porten (se [Send arrayets syslog](#valgfrit-send-arrayets-syslog)).

## Installer agenten

:::steps
### Opret den skrivebeskyttede bruger og API-tokenet

Agenten læser kun. Giv den sin egen bruger med den indbyggede rolle **readonly**, aldrig en administrator, og et API-token til den bruger. Opret tokenet **uden udløbsdato**, ellers stopper agenten den dag, tokenet udløber.

:::tabs
@tab Purity CLI
Log ind på FlashArray med SSH som administrator. Den første kommando beder om den nye brugers adgangskode; den anden udskriver brugerens API-token, et UUID:

```bash
pureadmin create --role readonly oneuptime
pureadmin create --api-token oneuptime
```
@tab FlashArray GUI
1. Åbn _Settings → Users and Policies_ (_Settings → Access_ i ældre udgivelser).
2. Vælg **Create User…** i ⋮-menuen i panelet **Users**, kald brugeren `oneuptime`, og giv den rollen readonly.
3. Vælg **Create API Token…** i den nye brugers ⋮-menu, lad **Expires In** være tom, og kopiér tokenet.
@tab FlashBlade
Opret på samme måde en bruger med rollen **readonly** og et API-token til den: i FlashBlade-GUI'ens brugerindstillinger eller med `pureadmin` i Purity//FB-CLI'en. I en udgivelse uden lokale brugere skal du bruge en konto fra en katalogtjeneste (LDAP eller Active Directory), hvis gruppe er knyttet til rollen readonly. FlashBlade-API-tokens starter med `T-`.
@tab ONTAP CLI
Log ind på klyngens administrationsadresse med SSH som administrator. Den første kommando opretter en REST-rolle, der må læse alle API'er og intet andet; den anden opretter en HTTP-bruger, der har rollen, og beder om brugerens adgangskode:

```bash
security login rest-role create -role oneuptime-readonly -api /api -access readonly
security login create -user-or-group-name oneuptime -application http -authentication-method password -role oneuptime-readonly
```

Agenten logger ind med denne bruger og adgangskode. Der indgår intet API-token.
@tab ONTAP System Manager
1. Åbn _Cluster → Settings → Users and Roles_.
2. Vælg **Add** under **Roles**, kald rollen `oneuptime-readonly`, angiv `/api` som **REST API path**, og vælg adgangen **Read-Only**.
3. Vælg **Add** under **Users**, kald brugeren `oneuptime`, giv den den nye rolle, tilføj loginmetoden **HTTP** med **Password**, og angiv adgangskoden.
@tab Amazon FSx for NetApp ONTAP
Log ind på filsystemets administrations-endpoint (dets DNS-navn eller IP fra FSx-konsollen) med SSH som `fsxadmin`, og opret brugeren med FSx' foruddefinerede skrivebeskyttede rolle. Kommandoen beder om brugerens adgangskode:

```bash
security login create -user-or-group-name oneuptime -application http -authentication-method password -role fsxadmin-readonly
```

AWS driver filsystemets hardware, så FSx svarer ikke på nogens spørgsmål om diske, diskhylder eller sensorer: arrayets side **Hardware** viser dets noder og porte og siger det.
:::

### Kontrollér, om FlashArray leverer sine egne metrikker

Pure dokumenterer det native OpenMetrics-endpoint for **Purity//FA 6.7.0 og senere** (udfasningsmeddelelsen for Pures FlashArray-exporter siger 6.6.11 og senere). Den hurtigste måde at finde ud af det på er at spørge arrayet fra den maskine, agenten skal køre på:

```bash
curl -k 'https://<array>/metrics/array?namespace=purefa' --header 'Authorization: Bearer <api-token>' | grep purefa_info
```

En linje `purefa_info{...} 1` betyder, at arrayet leverer sine metrikker nativt: Brug standardkonfigurationen. En `404` betyder, at det ikke gør: Brug exporter-konfigurationen, som kører Pures exporter ved siden af collectoren. Pure har udfaset den exporter, så skift til den native konfiguration, når arrayet er opgraderet. En FlashBlade går altid gennem Pures FlashBlade-exporter og en ONTAP-klynge gennem NetApp Harvest, så spring dette trin over for dem.

### Installer og start agenten

Hver OneUptime leverer agentens installationsscript og filer fra sin egen udgivelse: Kommandoerne nedenfor henter dem fra `https://oneuptime.com`, så på en selvhostet OneUptime skal du erstatte den adresse med din URL. Installationsscriptet gemmes først som `install.sh`, så du kan læse det, før du kører det.

:::tabs
@tab install.sh
Hent installationsscriptet, og kør det på den maskine, der skal være vært for agenten:

```bash
curl -fsSL https://oneuptime.com/install/storage-array-agent -o install.sh
bash install.sh
```

Scriptet spørger, hvilket array det er (en FlashArray, der leverer native metrikker, en FlashArray med ældre Purity//FA, en FlashBlade eller en NetApp ONTAP-klynge), og derefter efter din OneUptime-URL, indtagelsesnøglen, et navn til arrayet, arrayets administrationsadresse og den skrivebeskyttede brugers API-token eller, for ONTAP, den skrivebeskyttede brugers navn og adgangskode (læst uden ekko). Det installerer i `/opt/oneuptime-storage-array-agent`, henter Compose-filen, alle collector-konfigurationer og Harvests fire filer, skriver en fil med `0600` ved navn `.env` med den matchende konfiguration og Compose-profil og starter agenten med Docker Compose. Det sætter hver værdi i anførselstegn til Docker Compose, præcis som du skrev den. Kører du det igen, genbruger det alt i en eksisterende `.env` i stedet for at spørge igen og beholder en fil, du har redigeret, som `<file>.bak.<timestamp>`, før den erstattes.
@tab Docker Compose
Hent `docker-compose.yml` og de tre filer `otel-collector-config*.yaml` fra din OneUptime ind i en ny mappe:

```bash
curl -fsSLO https://oneuptime.com/install/storage-array-agent/docker-compose.yml
curl -fsSLO https://oneuptime.com/install/storage-array-agent/otel-collector-config.yaml
curl -fsSLO https://oneuptime.com/install/storage-array-agent/otel-collector-config.flasharray-exporter.yaml
curl -fsSLO https://oneuptime.com/install/storage-array-agent/otel-collector-config.flashblade.yaml
```

Opret en `.env`-fil ved siden af dem. Den indeholder API-tokenet, så hold den privat med `chmod 600 .env`. For en FlashArray, der leverer native metrikker:

```bash title=".env"
ONEUPTIME_URL=YOUR_ONEUPTIME_URL
ONEUPTIME_INGESTION_KEY=YOUR_TELEMETRY_INGESTION_TOKEN
STORAGE_ARRAY_NAME=my-storage-array
STORAGE_SYSTEM=purestorage.flasharray
STORAGE_ARRAY_COLLECTOR_CONFIG=otel-collector-config.yaml
COMPOSE_PROFILES=
PURE_FA_ENDPOINT=fa-prod-01.example.com
PURE_FA_API_TOKEN=YOUR_READ_ONLY_API_TOKEN
PURE_FB_ENDPOINT=
PURE_FB_API_TOKEN=
POWERSCALE_ENDPOINT=
POWERSCALE_SNMP_COMMUNITY=
STORAGE_ARRAY_INSECURE_SKIP_VERIFY=true
POWERSTORE_ENDPOINT=
POWERSTORE_PASSWORD=
POWERSTORE_USERNAME=
POWERSTORE_BULK_METRICS=
POWERSTORE_API_VERSION=
POWERSTORE_REQUEST_LIMIT=
POWERSTORE_SYSLOG_PORT=
STORAGE_ARRAY_AGENT_CONTAINER_NAME=oneuptime-storage-array-agent
```

Til en Dell PowerStore skal du også downloade `otel-collector-config.powerstore.yaml`, `powerstore-exporter.Dockerfile` og `powerstore-syslog.yaml`, sætte `STORAGE_SYSTEM=dell.powerstore`, `STORAGE_ARRAY_COLLECTOR_CONFIG=otel-collector-config.powerstore.yaml` og `COMPOSE_PROFILES=powerstore` og udfylde `POWERSTORE_ENDPOINT`, `POWERSTORE_USERNAME` og `POWERSTORE_PASSWORD`, adgangskoden i enkelte anførselstegn.

For en FlashArray med ældre Purity//FA skal du sætte `STORAGE_ARRAY_COLLECTOR_CONFIG=otel-collector-config.flasharray-exporter.yaml` og `COMPOSE_PROFILES=flasharray-exporter`. For en FlashBlade skal du sætte `STORAGE_SYSTEM=purestorage.flashblade`, `STORAGE_ARRAY_COLLECTOR_CONFIG=otel-collector-config.flashblade.yaml` og `COMPOSE_PROFILES=flashblade` og udfylde `PURE_FB_ENDPOINT` og `PURE_FB_API_TOKEN` i stedet for parret `PURE_FA_*`.

For en NetApp ONTAP-klynge eller Amazon FSx for NetApp ONTAP skal du også hente ONTAP-konfigurationen og Harvests fire filer:

```bash
curl -fsSLO https://oneuptime.com/install/storage-array-agent/otel-collector-config.netapp-ontap.yaml
curl -fsSLO https://oneuptime.com/install/storage-array-agent/netapp-harvest.yml
curl -fsSLO https://oneuptime.com/install/storage-array-agent/netapp-harvest-rest.yaml
curl -fsSLO https://oneuptime.com/install/storage-array-agent/netapp-harvest-keyperf.yaml
curl -fsSLO https://oneuptime.com/install/storage-array-agent/netapp-harvest-restperf.yaml
```

og brug denne `.env`. Sæt adgangskoden i enkelte anførselstegn som her: Så læser Docker Compose den præcis, som den er skrevet, uanset hvad den indeholder. En adgangskode med et `'` i skal i stedet i dobbelte anførselstegn, med `\"`, `\\` og `$$` for et `"`, et `\` og et `$`:

```bash title=".env"
ONEUPTIME_URL=YOUR_ONEUPTIME_URL
ONEUPTIME_INGESTION_KEY=YOUR_TELEMETRY_INGESTION_TOKEN
STORAGE_ARRAY_NAME=ontap-prod-01
STORAGE_SYSTEM=netapp.ontap
STORAGE_ARRAY_COLLECTOR_CONFIG=otel-collector-config.netapp-ontap.yaml
COMPOSE_PROFILES=netapp-ontap
NETAPP_ONTAP_ENDPOINT=ontap-prod-01.example.com
NETAPP_ONTAP_USERNAME=oneuptime
NETAPP_ONTAP_PASSWORD='YOUR_READ_ONLY_USER_PASSWORD'
STORAGE_ARRAY_INSECURE_SKIP_VERIFY=true
STORAGE_ARRAY_AGENT_CONTAINER_NAME=oneuptime-storage-array-agent
```

Start agenten:

```bash
docker compose up -d
```
:::

### Kontrollér, at agenten kører

```bash
docker compose ps
docker logs -f oneuptime-storage-array-agent
```

`docker compose ps` viser collectoren (`oneuptime-storage-array-agent`) og, med en exporter-konfiguration, exporteren (`pure-fa-exporter`, `pure-fb-exporter` eller `netapp-harvest`). Collectorens logs bør vise denne linje, når den er startet:

```text
Everything is ready. Begin running and processing data.
```

### Find arrayet i OneUptime

Åbn **Produkter → Infrastruktur → Lagerarrays → Alle lagerarrays**. Efter det første scrape (omkring et minut) er arrayet der med sin kapacitet, ydelse, åbne advarsler og hardware. Volumes, værter og pods følger inden for 2 minutter, en FlashBlades filsystemer og buckets inden for 5 og FlashArray-mapper inden for 30. En ONTAP-klynge vises, når Harvest har læst den, og hele dens inventar inden for cirka 3 minutter, så ofte som Harvest indsamler dens konfiguration. Arrayets side **Topologi** tegner dets værter, volumes, filsystemer og hardware på ét kort: se [Topologi](/docs/telemetry/topology#åbn-en-ressources-eget-kort).
:::

## Dell PowerStore

Agenten læser en PowerStore-klynge gennem Dells PowerStore Metrics Exporter, version `powerstore-metrics-exporter_v1.0.3`. Dell udgiver den som binærfil, ikke som image, så tjenesten `powerstore-exporter` bygger ved første start det image, Dell dokumenterer, ud fra `powerstore-exporter.Dockerfile` og kontrollerer binærfilens SHA-256; det build skal én gang bruge `public.ecr.aws` og `github.com`.

Dells eksportør logger på med brugernavn og adgangskode, da PowerStore ikke har API-tokens. Tilføj i PowerStore Manager under _Settings → Users_ en lokal bruger kun til agenten med rollen **Storage Operator**: eksportøren læser ydeevnen fra PowerStores femminutters arkiv med massemetrikker, som den selv slår til, og som PowerStoreOS 4.1 og nyere kræver, og ifølge Dells README kan rollen Operator ikke slå det til. På en ældre PowerStoreOS er den skrivebeskyttede rolle **Operator** nok med `POWERSTORE_BULK_METRICS=false`. Kun eksportøren læser adgangskoden, fra `.env`.

Dells eksportør læser ingen advarsler, så klyngen sender sine egne: tjenesten `powerstore-syslog` modtager dens fjern-syslog på port 5514, via TCP og UDP, og lægger hver linje på arrayets side **Protokoller** med PowerStores post i attributter (`powerstore.alert.id`, `powerstore.alert.state`, `powerstore.event.code`) og en alvorlighed fra Dells hændelseskoder (`powerstore.alert.severity`). Åbn i PowerStore Manager _Settings → Security → Remote Logging_, tilføj denne maskine på port 5514, og åbn porten i dens firewall. Syslog over TLS på port 6514 er beskrevet i `powerstore-syslog.yaml`.

Dells eksportør rapporterer ingen værter og ingen replikeringssessioner, så denne version har ingen.

## Miljøvariabler

Installationsscriptet skriver disse til `/opt/oneuptime-storage-array-agent/.env`; en Docker Compose-installation læser dem fra `.env` ved siden af `docker-compose.yml`. Efter at have ændret en skal du køre `docker compose up -d` i den mappe.

| Variabel | Påkrævet | Beskrivelse |
| --- | --- | --- |
| `ONEUPTIME_URL` | Ja | Din OneUptime-URL, såsom `https://oneuptime.com` eller din selvhostede instans. Brug `http://` og dens port, hvis instansen kun bruger HTTP. |
| `ONEUPTIME_INGESTION_KEY` | Ja | Indtagelsesnøglen fra **Projektindstillinger → Telemetri og APM → Indtagelsesnøgler**. |
| `STORAGE_ARRAY_NAME` | Ja | Det navn, arrayet registreres under i OneUptime, stemplet på hver metrik som ressourceattributten `storage.array.name`. Hold det stabilt: at ændre det senere registrerer et andet array. Collectoren nægter at starte uden det. |
| `STORAGE_SYSTEM` | Nej | Platformen, stemplet som ressourceattributten `storage.system`: `purestorage.flasharray`, `purestorage.flashblade`, `dell.powerstore`, `dell.powerscale` eller `netapp.ontap`. Standard er `purestorage.flasharray`. |
| `STORAGE_ARRAY_COLLECTOR_CONFIG` | Nej | Hvilken medfølgende collector-konfiguration der kører: `otel-collector-config.yaml` (FlashArray, nativ: standarden), `otel-collector-config.flasharray-exporter.yaml` (ældre FlashArray), `otel-collector-config.flashblade.yaml` (FlashBlade) eller `otel-collector-config.netapp-ontap.yaml` (ONTAP). |
| `COMPOSE_PROFILES` | Nej | Starter den exporter, som den valgte konfiguration scraper: tom for den native FlashArray-konfiguration, `flasharray-exporter`, `flashblade` eller `netapp-ontap` for de andre. |
| `PURE_FA_ENDPOINT` | FlashArray | FlashArrayens administrationsadresse: et værtsnavn eller en IP uden `https://`. |
| `PURE_FA_API_TOKEN` | FlashArray | API-tokenet for FlashArray-brugeren med rollen readonly. |
| `PURE_FB_ENDPOINT` | FlashBlade | FlashBladens administrationsadresse: et værtsnavn eller en IP uden `https://`. |
| `PURE_FB_API_TOKEN` | FlashBlade | API-tokenet for FlashBlade-brugeren med rollen readonly. |
| `POWERSTORE_ENDPOINT` | PowerStore | PowerStore-klyngens administrationsadresse: et værtsnavn eller en IP, uden `https://`. |
| `POWERSTORE_USERNAME` | PowerStore | Den PowerStore-bruger, Dells eksportør logger på som. |
| `POWERSTORE_PASSWORD` | PowerStore | Den brugers adgangskode. Kun eksportøren læser den. |
| `POWERSTORE_BULK_METRICS` | Nej | `true` læser ydeevnen fra PowerStores arkiv med massemetrikker; `false` læser hvert objekt for sig. Standard er `true`. |
| `POWERSTORE_API_VERSION` | Nej | `v3` til PowerStoreOS 3.6 og nyere, eller `v1`. Standard er `v3`. |
| `POWERSTORE_REQUEST_LIMIT` | Nej | Hvor mange forespørgsler eksportøren sender klyngen ad gangen. Standard er `16`. |
| `POWERSTORE_SYSLOG_PORT` | Nej | Den port, denne maskine modtager klyngens syslog på, via TCP og UDP. Standard er `5514`. |
| `NETAPP_ONTAP_ENDPOINT` | ONTAP | Klyngens administrationsadresse (på FSx filsystemets administrations-endpoint): et værtsnavn eller en IP uden `https://`. |
| `NETAPP_ONTAP_USERNAME` | ONTAP | Den skrivebeskyttede REST-bruger, fx `oneuptime`. |
| `NETAPP_ONTAP_PASSWORD` | ONTAP | Brugerens adgangskode. Kun Harvest læser den, præcis som den er skrevet. |
| `POWERSCALE_NODES` | PowerScale | Alle noders adresser, adskilt af kommaer, aldrig SmartConnect-zonens navn. Installationsscriptet skriver aflæsningerne nedenfor ud fra den. |
| `POWERSCALE_ENDPOINT` | PowerScale | Den node, som klyngens egen sundhed, kapacitet og kvoter læses gennem: den første i `POWERSCALE_NODES`. |
| `POWERSCALE_SNMP_RECEIVERS` | PowerScale | De aflæsninger, collectoren kører: `snmp/cluster`, `snmp/quotas` og derefter `snmp/node-1` og så videre, én pr. node. |
| `POWERSCALE_NODE_<n>` | PowerScale | Adressen på node `<n>`, fra `1` til `252`. En IPv6-adresse skrives i kantede parenteser, f.eks. `[fd00::11]`. |
| `POWERSCALE_SNMP_VERSION` | Nej | `v2c` eller `v3`. Standard er `v2c`. |
| `POWERSCALE_SNMP_COMMUNITY` | SNMP v2c | Klyngens skrivebeskyttede community. |
| `POWERSCALE_SNMP_USER` | SNMPv3 | Klyngens skrivebeskyttede SNMPv3-bruger. |
| `POWERSCALE_SNMP_SECURITY_LEVEL` | Nej | `auth_priv`, `auth_no_priv` eller `no_auth_no_priv`. Standard er `auth_priv`. |
| `POWERSCALE_SNMP_AUTH_PROTOCOL` | Nej | `MD5`, `SHA`, `SHA224`, `SHA256`, `SHA384` eller `SHA512`, som `isi snmp settings view` viser det. Standard er `SHA`. |
| `POWERSCALE_SNMP_AUTH_PASSWORD` | SNMPv3 | SNMPv3-brugerens godkendelsesadgangskode. |
| `POWERSCALE_SNMP_PRIVACY_PROTOCOL` | Nej | `DES`, `AES`, `AES192`, `AES256`, `AES192C` eller `AES256C`. Standard er `AES`. |
| `POWERSCALE_SNMP_PRIVACY_PASSWORD` | SNMPv3 | SNMPv3-brugerens privacy-adgangskode på niveauet `auth_priv`. |
| `STORAGE_ARRAY_INSECURE_SKIP_VERIFY` | Nej | `true` accepterer arrayets selvsignerede certifikat på det native endpoint og i Harvest; `false` verificerer det. Standard er `true`. Pures exportere verificerer aldrig arrayets certifikat, så det gælder ikke for dem. |
| `STORAGE_ARRAY_AGENT_CONTAINER_NAME` | Nej | Agentens containernavn. Standard er `oneuptime-storage-array-agent`. Et andet arrays agent på samme maskine skal have sit eget: se [Overvågning af flere arrays](#overvågning-af-flere-arrays). Installationsscriptet navngiver en ny agent efter dens mappe, medmindre du angiver det, og beholder det, når du kører scriptet igen. |

## Sådan scraper agenten

- **Ét scrape-job pr. endpoint, hvert læst så ofte, som det er værd.** FlashArray: `/metrics/array` hvert 60. sekund; `/metrics/volumes`, `/metrics/hosts` og `/metrics/pods` hvert 2. minut; `/metrics/directories` hvert 30. minut, som er Pures eget råd, da mappernes plads er dyr for arrayet at beregne. FlashBlade: `/metrics/array` hvert 60. sekund; `/metrics/filesystems` og `/metrics/objectstore` hvert 5. minut, igen efter Pures råd om at læse filsystem- og objektlager-endpointene sjældnere end arrayet.
- **Hvert job mærker sine serier med `scrape_endpoint: <endpoint>`.** Hvert endpoint eksporterer også `purefa_info` eller `purefb_info`, så OneUptime ved, hvilke familier en batch er den komplette liste over: Det er sådan, en slettet volume, vært, pod, et filsystem eller en bucket forlader inventaret i stedet for at blive hængende. Behold labels, som de leveres.
- **Latens pr. volume og pr. vært beholder tre dimensioner.** Hver volume og vært eksporterer sin latens i op til seksten `dimension`'er. En regel `metric_relabel_configs` beholder `usec_per_read_op`, `usec_per_write_op` og `usec_per_mirrored_write_op` og dropper opdelingen efter QoS-hastighedsgrænse, kø, SAN og servicetid, som mangedobler serierne i et stort array. Den arraydækkende opdeling på `purefa_array_performance_latency_usec` bevares. Slet reglen for også at beholde opdelingen pr. volume.
- **API-tokenet er et Bearer-token.** Den native konfiguration sender det til selve arrayet; exporter-konfigurationerne sender det kun til exporteren over Compose-netværket, og exporternes porte udgives aldrig.
- **En PowerStore hvert 5. minut.** Dells eksportør leverer hver del af klyngen på `/metrics/<cluster>/<part>`: konfigurationen læser `cluster` hvert 60. sekund, dens heartbeat, og `appliance`, `capacity`, `hardware`, `port`, `volume`, `volumeGroup`, `nas` og `file` hvert 5. minut, da PowerStore beregner dem i femminutters prøver.
- **Intet loft for batchstørrelse (`max_size: 0`).** OneUptime genopbygger inventaret ud fra ét helt scrape pr. anmodning, så eksportørens medfølgende `sending_queue.batch` aldrig deler et scrape over flere eksporter. Behold batch-indstillingerne som leveret.
- **ONTAP: Harvest henter fra klyngen, collectoren scraper Harvest.** Harvest læser klyngens konfiguration og tilstand hvert 3. minut, dens ydeevne hvert minut (latenser i mikrosekunder pr. operation, operationer og bytes pr. sekund) og dens EMS-begivenheder hvert 3. minut og leverer det seneste af det hele på `netapp-harvest:12990`, som collectoren scraper hvert 60. sekund med labelen `scrape_endpoint: harvest`. De tre filer `netapp-harvest-*.yaml` begrænser Harvest til det, OneUptime læser. Harvests egne serier `netapp_metadata_*` siger, hvilke objekter den har listet fuldt ud, så en slettet volume forlader inventaret, mens et objekt, Harvest ikke kunne læse, beholder sit seneste antal. Collectoren dropper Harvests målinger af sig selv og ydeevneserierne pr. disk og omdanner hver SnapMirror-relations tidsplan til `netapp_snapmirror_schedule_seconds` (en tidsplan hver time er 3600), som SnapMirror Behind Schedule sammenligner forsinkelsen med.

## Hvad agenten indsamler

Pures semantiske konventioner deles af det native FlashArray-endpoint og begge exportere; ONTAPs er Harvests, beskrevet efter tabellen. Hver værdi er en gauge, som arrayet selv beregner (latenser i mikrosekunder pr. operation, gennemløb pr. sekund), så der skal ikke beregnes rater, og objekter navngives med **datapunkt-labels**: `name` for volumes, pods, mapper, filsystemer og buckets, `host` for værter, `component_name` for FlashArray-hardware. Agenten tilføjer ressourceattributterne `storage.array.name` og `storage.system`, så OneUptime arkiverer alt under dit array:

| Endpoint | Metrikfamilier | Hvad OneUptime bygger ud fra dem |
| --- | --- | --- |
| FlashArray `/metrics/array` | `purefa_info`, `purefa_alerts_open`, `purefa_array_space_*`, `purefa_array_performance_*`, `purefa_hw_component_status`, `purefa_hw_component_temperature_celsius`, `purefa_hw_controller_info`, `purefa_drive_capacity_bytes`, `purefa_network_interface_*` | Arrayets navn, Purity-version og system-ID; kapacitet, brugt plads og datareduktion; antal åbne advarsler; arrayets tilstand; siden **Hardware** (komponenter, drev, controllere, netværksgrænseflader) |
| FlashArray `/metrics/volumes` | `purefa_volume_performance_*`, `purefa_volume_space_*`, `purefa_volume_qos_*` | Siden **Diskenheder**: tildelt og fysisk størrelse, datareduktion, læse- og skrivelatens, IOPS og båndbredde pr. volume |
| FlashArray `/metrics/hosts` | `purefa_host_connectivity_info`, `purefa_host_connections_info`, `purefa_host_performance_*`, `purefa_host_space_*` | Siden **Værter**: forbindelse (redundante stier eller ej), tilsluttede volumes, latens, IOPS og båndbredde pr. vært |
| FlashArray `/metrics/pods` | `purefa_pod_performance_*`, `purefa_pod_space_*`, `purefa_pod_replica_links_*`, `purefa_pod_mediator_status` | Siden **Replikering**: ActiveCluster- og ActiveDR-pods, replikalinkenes status og forsinkelse |
| FlashArray `/metrics/directories` | `purefa_directory_performance_*`, `purefa_directory_space_*` | Siden **Mapper** (FlashArray File Services) |
| FlashBlade `/metrics/array` | `purefb_info`, `purefb_alerts_open`, `purefb_array_space_*`, `purefb_array_performance_*`, `purefb_hardware_health` | FlashBladens navn, Purity-version og system-ID; kapacitet og datareduktion; antal åbne advarsler; arrayets tilstand; siden **Hardware** |
| FlashBlade `/metrics/filesystems` | `purefb_file_systems_space_*`, `purefb_file_systems_performance_*` | Siden **Filsystemer**: tildelt og brugt plads, datareduktion, latens, IOPS og båndbredde pr. filsystem |
| FlashBlade `/metrics/objectstore` | `purefb_buckets_space_*`, `purefb_buckets_quota_space_bytes`, `purefb_buckets_object_count`, `purefb_buckets_performance_*`, `purefb_object_store_accounts_*` | Siden **Buckets**: plads, kvote, antal objekter og ydelse pr. bucket, grupperet efter konto |
| PowerStore `cluster`, `appliance`, `capacity` | `powerstore_cluster`, `powerstore_metro_*`, `powerstore_appliance`, `powerstore_perf_*`, `powerstore_cap_*` | Klyngens navn og tilstand; siden **Appliances**: hver appliances kapacitet, datareduktion, latens, IOPS og båndbredde |
| PowerStore `hardware`, `port` | `powerstore_hardware_*`, `powerstore_wear_metrics_by_drive`, `powerstore_fc_port_*`, `powerstore_eth_port_*`, `powerstore_metricfcport_*`, `powerstore_metricethport_*` | Siden **Hardware**: knuder, blæsere, strømforsyninger, batterier, drev og front-end-porte, hver med sin appliance |
| PowerStore `volume`, `volumeGroup`, `nas`, `file` | `powerstore_volume_*`, `powerstore_metricvolume_*`, `powerstore_volumegroup_*`, `powerstore_metricvg_*`, `powerstore_nas_server_operational_status`, `powerstore_metricnas_*`, `powerstore_filesystem_*`, `powerstore_metricfilesystem_*` | Siderne **Diskenheder**, **Volumegrupper**, **NAS-servere** og **Filsystemer** |
| ONTAP, gennem Harvest | `netapp_cluster_*`, `netapp_node_*`, `netapp_aggr_*`, `netapp_svm_*`, `netapp_volume_*`, `netapp_lun_*`, `netapp_snapmirror_*` | Klyngens navn, udgivelse og UUID; dens kapacitet (dens dataaggregaters, lagt sammen) og datareduktion; siden **Diskenheder**; siderne **Aggregater**, **SVM'er**, **LUN'er** og **SnapMirror**, en side pr. objekt |
| ONTAP-hardware, gennem Harvest | `netapp_disk_*`, `netapp_shelf_*`, `netapp_environment_sensor_*`, `netapp_net_port_*`, `netapp_nic_*`, `netapp_fcp_*` | Siden **Hardware**: noder, diske, diskhylder, deres strømforsyninger, blæsere, moduler og sensorer, nodernes sensorer samt Ethernet- og Fibre Channel-porte |
| ONTAPs åbne problemer og begivenheder | `netapp_health_*`, `netapp_ems_events` | Antallet af åbne advarsler og kortet **Aktive advarsler** (defekte diske, fejl på diskhylder, HA-overtagelse, porte, der er nede, advarsler om systemsundhed) samt EMS-skabelonerne |
| PowerScale `snmp/cluster` | `powerscale_cluster_*`, `powerscale_ifs_*` | Klyngens navn, OneFS-version, sundhed og antal noder; kapaciteten af `/ifs`; gennemløb, netværk og CPU på tværs af klyngen |
| PowerScale `snmp/quotas` | `powerscale_quota_*` | Siden **Kvoter**: hver kvotes forbrug, dens grænser og hvor tæt den er på dem |
| PowerScale `snmp/node-<n>` | `powerscale_node_*`, `powerscale_protocol_*`, `powerscale_drive_*`, `powerscale_fan_*`, `powerscale_temperature_*`, `powerscale_power_sensor_*`, `powerscale_interface_*`, `powerscale_chassis_*` | Siden **Noder**: hver nodes sundhed, CPU, gennemløb og protokolydelse; siden **Hardware**: dens drev, sensorer og porte |

På ONTAP er hver serie Harvests: et objekt navngives med sine labels (`volume` inden for sin `svm`, `aggr`, `lun`, `node`, `disk`, `shelf`, `destination_location` for en SnapMirror-relation), en tilstand er en `netapp_*_new_status` på 1 eller 0 eller en serie `netapp_*_labels`, hvis labels angiver den, og hvert åbent problem er en serie `netapp_health_*_alerts`, der findes, så længe det varer.

Kolonnen **Sundhed** under **Alle lagerarrays** læser arrayets egne advarsler og hardware i dets nyeste data: **Kritisk**, så længe det rapporterer en åben kritisk advarsel eller en hardwarekomponent, et drev eller en controller, der er kritisk, fejlet, mangler eller er usund; **Advarsel**, så længe det rapporterer en åben advarsel på advarselsniveau eller en forringet eller ukendt komponent; ellers **OK**; og **Ukendt**, mens agenten er afbrudt. Arrayets **Oversigt** bedømmer mere, som næste afsnit siger. I monitorkriterier får arrayets attributter præfikset `resource.` (`resource.storage.array.name`, `resource.storage.system`), mens datapunkt-labels står uden præfiks (`name`, `host`, `dimension`, `space`).

En PowerStores helbred er dens hardwares, da dens advarsler kommer som protokoller. Agenten beregner selv `powerstore_cap_physical_used_percent` og `powerstore_filesystem_logical_used_percent` og læser en knudes tilstand som 1, mens den er Healthy.

## Hvad arrayets sider viser

Arrayets **Oversigt** siger dets tilstand, **Sund**, **Forringet** eller **Usund**, ud fra hvad der kræver opmærksomhed, og viser det under **Kræver opmærksomhed**, det mest presserende først, hver ét trin fra, hvor man skal kigge:

- **Selve arrayet.** En åben advarsel, som arrayet har udløst med kritisk alvor, er kritisk, og en med advarselsalvor kræver et kig. Over 80 % af dets brugbare kapacitet kræver det et kig, og over 90 % er det kritisk, hvor advarslerne Capacity Above 80% og Capacity Above 90% udløses. En FlashArray med en gennemsnitlig læse- eller skrivelatens over 5 ms eller en FlashBlade, hvis læsninger tager længere end 10 ms, kræver et kig.
- **Hardware.** En komponent, et drev, en controller eller et netværksinterface, som arrayet rapporterer som kritisk, fejlet, mangler eller usund, er kritisk: redundansen er væk, til delen er udskiftet. En, det rapporterer som forringet, ukendt, ikke genkendt eller ikke klar, kræver et kig. Dele, der ikke er installeret, er slukket eller er ubrugte, vises aldrig.
- **Værter.** En vært, der ikke længere når arrayet gennem begge controllere, kræver et kig, med årsagen: gennem kun én controller, over ujævne stier eller helt uden sti.
- **Pods.** En pod, hvis replikaforbindelse arrayet rapporterer som usund, er kritisk, og en, der er mere end et minut bagud, kræver et kig.
- **Filsystemer.** Et FlashBlade-filsystem med under 10 % af dets tildelte størrelse tilbage kræver et kig.
- **En ONTAP-klynges egne objekter.** En volume, et aggregat eller en LUN, som ONTAP rapporterer som offline, en defekt disk, en hyldedel med fejl, en nodesensor over sin kritiske grænse og en port, der er nede, er kritiske; en stoppet SVM, en node med en defekt blæser eller strømforsyning og en sensor over sin advarselsgrænse kræver et kig, med ONTAPs egne ord for årsagen. En SnapMirror-relation, som ONTAP rapporterer som usund, er kritisk, og en, der er mere end halvandet tidsplaninterval bagud, kræver et kig.

Listerne **Værter**, **Replikering** og **Filsystemer** siger hver dels tilstand efter de samme regler, med årsagen under, og det gør en ONTAP-klynges lister **Diskenheder**, **Aggregater**, **SVM'er**, **LUN'er** og **SnapMirror** også, hvor hver række åbner sin egen side: dens tilstand, hvad der kræver opmærksomhed, hvad der er åbent på den, klyngens advarsler, der overvåger den, hvad ONTAP rapporterer om den, og dens diagrammer. Hver platforms sider bruger platformens egne ord: en ONTAP-volume viser sin SVM, sit aggregat og hvor fyldt den er, og dens side viser ONTAPs serier i diagrammer. På Amazon FSx for NetApp ONTAP viser siden **Hardware** noderne og portene og siger, hvorfor der ingen diske eller diskhylder er. En værts og et filsystems egen side siger, hvad ved den der kræver opmærksomhed, og hvilke af arrayets advarsler der overvåger den, med ét trin til at slå resten til, og hver dels side, også et volumens og en buckets, siger, hvad der er åbent på den. Mens agenten er afbrudt, viser tilstanden **Tilstand ukendt**: arrayets seneste rapport er ikke længere sandheden. Hver grænse ovenfor er den, dens advarselsskabelon udløses ved, som [lagerarray-monitoren](/docs/monitor/storage-array-monitor) oplister dem.

På en PowerStore viser fanerne **Appliances**, **Volumegrupper** og **NAS-servere** de dele, kun en PowerStore har, og siden **Hardware** nævner hver dels appliance, da hver appliance navngiver sine dele ens.

## Valgfrit — Send arrayets syslog

En PowerStores syslog-collector kører, som den leveres (se [Dell PowerStore](#dell-powerstore)): dette afsnit gælder Pures arrays.

Som standard sender agenten kun metrikker, så arrayets side **Protokoller** forbliver tom. Arrays videresender deres advarsler og audit-hændelser som syslog, og hver medfølgende collector-konfiguration har et udkommenteret `syslog`-receiverpar (TCP og UDP på port 5514, RFC 3164), forbundet til en udkommenteret pipeline `logs`, der stempler `storage.array.name`, så loggene lander på dit array.

:::steps
### Slå receiverne til

Fjern udkommenteringen af de to receivere `syslog/*` og pipelinen `logs` i den collector-konfiguration, du bruger. RFC 3164-tidsstempler har ingen tidszone: Sæt `location` til arrayets tidszone, medmindre dets ur kører på UTC.

### Åbn porten

Fjern udkommenteringen af blokken `ports:` i `docker-compose.yml`, så maskinen udgiver `5514/tcp` og `5514/udp`, og kør derefter `docker compose up -d`. Åbn porten i maskinens firewall for arrayets administrationsnetværk.

### Peg arrayet på agenten

Gør dette som administrator, ikke som den skrivebeskyttede overvågningsbruger. På en FlashArray skal du åbne _Settings → System → Syslog Servers_, tilføje `udp://<agent-host>:5514` (eller `tcp://<agent-host>:5514`) og sende en testbesked. På en FlashBlade skal du tilføje en syslog-server med den samme URI i dens syslog-indstillinger. Begge arrays accepterer formen `PROTOCOL://HOST:PORT`, også via deres REST-API'er (`syslog-servers`).
:::

En syslog-receiver lytter kun på én transport, og derfor er TCP og UDP to receivere: Lad den ene stå udkommenteret, hvis du kun har brug for den anden. Collectorens standard-image læser syslog, som den er: Der kræves intet brugerdefineret image.

## Mærk arrayet med projektetiketter

En ressourceattribut, der starter med `oneuptime.label.`, bliver en projektetiket på lagerarrayet: `oneuptime.label.<dimension>=<value>` er etiketten `<dimension>:<value>`. Tilføj attributterne til processoren `resource` i den collector-konfiguration, du bruger, ved siden af `storage.array.name`:

```yaml
processors:
  resource:
    attributes:
      # ...existing attributes...
      - key: oneuptime.label.team
        value: storage
        action: upsert
      - key: oneuptime.label.env
        value: production
        action: upsert
```

Collectoren læser kun sin konfiguration, når den starter: Kør `docker compose restart oneuptime-storage-array-agent`. Arrayet viser derefter etiketterne `team:storage` og `env:production`. Etiketter sammenlignes uden hensyn til store og små bogstaver, så en eksisterende etiket `Production` genbruges i stedet for at blive dubleret, og agenten fjerner aldrig en etiket, som nogen har tilføjet i OneUptime.

## Overvågning af flere arrays

Én agent læser ét array. For at overvåge flere fra den samme maskine skal du installere hver i sin egen mappe med sin egen `.env` og sit eget containernavn, for to containere kan ikke dele et navn: `INSTALL_DIR=/opt/oneuptime-storage-array-agent-fa02 STORAGE_ARRAY_AGENT_CONTAINER_NAME=oneuptime-storage-array-agent-fa02 bash install.sh`. Uden `STORAGE_ARRAY_AGENT_CONTAINER_NAME` navngiver scriptet containeren efter mappen, hvilket her giver det samme navn. Det gemmer navnet i den agents `.env`, så når du kører scriptet igen for at opgradere agenten, beholdes navnet også, og en agent, hvis `container_name` du engang redigerede i `docker-compose.yml`, beholder det navn. Med Docker Compose sætter du i stedet `STORAGE_ARRAY_AGENT_CONTAINER_NAME` i hver agents `.env`. Giv mappen til diagnosescriptet med `-d`.

En anden PowerStore-agent skal også have sin egen syslog-port: sæt `POWERSTORE_SYSLOG_PORT`, for eksempel `5515`, i dens `.env`.

## Kør som en systemd-tjeneste

For at starte agenten sammen med maskinen og genstarte den, når den fejler, skal du installere dens systemd-enhed. Den antager, at agenten bor i `/opt/oneuptime-storage-array-agent`, hvor installationsscriptet lægger den:

```bash
sudo curl -fsSL https://oneuptime.com/install/storage-array-agent/systemd/oneuptime-storage-array-agent.service -o /etc/systemd/system/oneuptime-storage-array-agent.service
sudo systemctl daemon-reload
sudo systemctl enable --now oneuptime-storage-array-agent
```

## Opgradering af agenten

Agenten rapporterer den collector-version, dens filer fastlåser, som sin **Agentversion**. Når den er ældre end den version, denne OneUptime-udgivelse fastlåser, vises et advarselstegn ved siden af den på arrayets side **Oversigt**. Vælg det for at se disse kommandoer. En agent, der blev installeret, før dens filer rapporterede en version, viser ingen, før den er opgraderet på denne måde.

Collector-imaget er fastlåst i `docker-compose.yml`, og dens konfigurationer er filer ved siden af, så et pull alene flytter ikke agenten frem. Kør `install.sh` igen: det genbruger hver værdi i din eksisterende `.env` (der spørges ikke om noget igen), fornyer `docker-compose.yml`, alle collector-konfigurationer og Harvests filer (en fil, du har redigeret, beholdes som `<file>.bak.<timestamp>`) og genopretter agenten, så collectoren læser sin nye konfiguration. En agent, der er installeret uden for `/opt/oneuptime-storage-array-agent`, skal have sin mappe: `INSTALL_DIR=<folder> bash install.sh`. Den beholder sit containernavn.

```bash
curl -fsSL https://oneuptime.com/install/storage-array-agent -o install.sh
bash install.sh
```

Installerede du den i stedet med Docker Compose? Hent Compose-filen og collector-konfigurationerne igen i agentens mappe (for ONTAP også ONTAP-konfigurationen og Harvests fire filer, og foretag igen eventuelle ændringer, du lavede i dem), hent derefter imagene, og genopret agenten:

```bash
curl -fsSLO https://oneuptime.com/install/storage-array-agent/docker-compose.yml
curl -fsSLO https://oneuptime.com/install/storage-array-agent/otel-collector-config.yaml
curl -fsSLO https://oneuptime.com/install/storage-array-agent/otel-collector-config.flasharray-exporter.yaml
curl -fsSLO https://oneuptime.com/install/storage-array-agent/otel-collector-config.flashblade.yaml
curl -fsSLO https://oneuptime.com/install/storage-array-agent/otel-collector-config.powerstore.yaml
curl -fsSLO https://oneuptime.com/install/storage-array-agent/powerstore-exporter.Dockerfile
curl -fsSLO https://oneuptime.com/install/storage-array-agent/powerstore-syslog.yaml
curl -fsSLO https://oneuptime.com/install/storage-array-agent/otel-collector-config.netapp-ontap.yaml
curl -fsSLO https://oneuptime.com/install/storage-array-agent/netapp-harvest.yml
curl -fsSLO https://oneuptime.com/install/storage-array-agent/netapp-harvest-rest.yaml
curl -fsSLO https://oneuptime.com/install/storage-array-agent/netapp-harvest-keyperf.yaml
curl -fsSLO https://oneuptime.com/install/storage-array-agent/netapp-harvest-restperf.yaml
curl -fsSLO https://oneuptime.com/install/storage-array-agent/otel-collector-config.powerscale.yaml
docker compose pull
docker compose up -d --force-recreate
```

En PowerStore-agent downloader også `otel-collector-config.powerstore.yaml`, `powerstore-exporter.Dockerfile` og `powerstore-syslog.yaml` igen; `docker compose up` bygger eksportørens image igen, når en ny version flytter dens tag.

## Afinstallation af agenten

```bash
cd /opt/oneuptime-storage-array-agent
docker compose down
```

Slet derefter den skrivebeskyttede bruger og dens API-token på arrayet, hvis du ikke længere har brug for dem. På ONTAP skal du køre `security login delete -user-or-group-name oneuptime -application http -authentication-method password` og derefter `security login rest-role delete -role oneuptime-readonly -api /api`.

På en PowerStore skal du køre `docker compose --profile powerstore down`, så eksportøren og syslog-collectoren også stopper.

## Dell PowerMax

En Dell PowerMax kræver ingen agent. En OneUptime-sonde logger hvert 5. minut ind via REST API i Unisphere for PowerMax med en skrivebeskyttet konto og læser hvert array, som den Unisphere administrerer. Hvert array vises i **Lagerarrays** under sit Symmetrix ID, f.eks. `000220200269`, og du kan omdøbe det. Adgangskoden gemmes krypteret, vises aldrig igen og sendes kun til den sonde, du vælger.

- **Unisphere for PowerMax 10.1 eller nyere**, der administrerer arrays med PowerMaxOS 10 eller 5978. Fra Unisphere 10.3 ser en skrivebeskyttet konto også porte og SRDF-grupper.
- **En sonde, der kan nå Unisphere på TCP 8443**, som regel en [brugerdefineret sonde](/docs/probe/custom-probe) i Unispheres netværk. På OneUptime Cloud modtager en delt sonde aldrig en lageradgangskode, så vælg en af dit projekts egne.
- **En Unisphere-bruger med rollen Monitor** på hvert array, den skal læse, og rollen **PerfMonitor** til ydeevne. Mere behøver den ikke: OneUptime ændrer aldrig arrayet.

:::steps
### Opret den skrivebeskyttede bruger

I Unisphere for PowerMax opretter du under **Settings → Users and Groups** en lokal bruger eller vælger en katalogbruger. Giv den rollen **Monitor** på hvert array og **PerfMonitor** til ydeevne.

### Kontrollér, at Unisphere indsamler ydeevnedata

Kontrollér under **Settings → Performance → System Registrations**, at indsamlingen **Diagnostic** er slået til for hvert array: uden den viser OneUptime arrayets inventar og advarsler, men tegner ingen ydeevnegrafer. For at se en lagergruppe hvert 5. sekund skal du også registrere den til **Real Time** der, op til 100 pr. array.

### Forbind Unisphere

Gå til **Produkter → Infrastruktur → Lagerarrays → Forbindelser**, og klik på **Forbind Unisphere**. Angiv den adresse, du åbner Unisphere på, f.eks. `https://unisphere.example.com:8443`, brugernavnet og adgangskoden, og vælg sonden.

### Test forbindelsen

**Test forbindelse** får sonden til at logge ind og læse, hvad kontoen kan se: hvert array, dets lagergrupper og volumener, og om Unisphere indsamler dets ydeevnedata. Unisphere signerer som standard sit eget certifikat: testen viser det, og **Stol på dette certifikat** sætter dets SHA-256-fingeraftryk ind i formularen. Sammenlign først fingeraftrykket med Unispheres eget, for eksempel med `openssl s_client -connect unisphere.example.com:8443` fra sondens maskine.

### Navngiv og forbind

Giv forbindelsen et navn, eller behold værtsnavnet, og klik på **Forbind**. Dens side viser den første indsamling inden for få minutter og hvert array, den fandt, hver med et link til sin side i **Lagerarrays**.
:::

Sonden læser Unispheres dokumenterede REST-endpoints: det klassiske `/univmax/restapi` til arrays, kapacitet, sundhed, advarsler og puljer og bulk-API'et `/univmax/rest/v1` til lagergrupper, volumener, directorer, porte, SRDF-grupper og ydeevne. Hvert kald er en læsning. Den sender det, den læser, som disse serier, med Unispheres millisekunder som mikrosekunder og dens MB pr. sekund som bytes pr. sekund:

| Serier | Hvad de indeholder |
| --- | --- |
| `powermax_array_*` | Arrayet: dets model og mikrokode, brugbar, brugt og lovet kapacitet, datareduktion, sundhedsscorer, om Unisphere indsamler dets ydeevnedata, og dets 5-minutters svartider, IOPS, gennemløb, cache- og belastningstal |
| `powermax_alert_open` | Én serie pr. advarsel, som Unisphere har åben for arrayet, Minor og opefter, indtil nogen bekræfter eller rydder den |
| `powermax_storage_group_*` | Hver lagergruppe: dens kapacitet og volumener, dens 5-minutters svartider, IOPS og gennemløb og dens 5-sekunders tal, når den er registreret til realtid |
| `powermax_volume_*` | Hvert volumen i en lagergruppe: dets kapacitet og dets tal, når dets lagergruppe er registreret til realtid |
| `powermax_srp_*` | Hver lagerressourcepulje: dens kapacitet og svartid |
| `powermax_director_*` | Hver director: dens rolle, status og belastningstal og `powermax_director_offline`, så længe den ikke er online |
| `powermax_port_*` | Hver port: dens protokol, hastighed, lysniveauer og belastningstal og `powermax_port_offline`, så længe en port, som nogen er afhængig af, er nede |
| `powermax_srdf_group_*` | Hver SRDF-gruppe: dens fjerne array og tilstande, dens forsinkelse og gennemløb og `powermax_srdf_group_not_healthy`, så længe den er suspenderet eller offline |

- **Hvert 5. minut**, eller hvert 10. for at skåne en travl Unisphere (**Flere felter** i forbindelsens formular): Unisphere beregner ydeevne hvert 5. minut.
- **Kun de arrays, som Unisphere selv administrerer.** De fjerne arrays, den ser via SRDF, vises på forbindelsens side og læses af den Unisphere, der står på deres eget site: forbind også den.
- **Op til 5,000 lagergrupper og 10,000 volumener pr. array** og 200 nye advarsler pr. indsamling (resten kommer med de næste). Er en liste afkortet, fremgår det af forbindelsens side.
- **Unisphere 10.1 og 10.2** viser ingen porte eller SRDF-grupper til en skrivebeskyttet konto: sonden læser directorerne én ad gangen, tager SRDF-grupperne fra lagergrupperne og siger det.

## HPE 3PAR / Primera / Alletra

En HPE 3PAR StoreServ, HPE Primera eller HPE Alletra 9000 kræver ingen agent. En OneUptime-sonde logger hvert 5. minut ind på arrayets Web Services API (WSAPI v1, `/api/v1`) med en skrivebeskyttet `browse`-bruger og logger ud ved afslutningen af hver indsamling. Arrayet vises i **Lagerarrays** under sit systemnavn eller serienummer, som du kan omdøbe. Adgangskoden gemmes krypteret, vises aldrig igen og sendes kun til den sonde, du vælger.

- **HPE 3PAR OS 3.2.2 eller nyere, HPE Primera OS 4.x eller HPE Alletra 9000 OS 9.x** (samt Alletra Storage MP, hvor WSAPI er eksponeret) med WSAPI aktiveret. **HPE Alletra 6000 og 5000** kører Nimble OS (port 5392) frem for WSAPI og er ikke dækket af denne forbindelse.
- **En sonde, der kan nå arrayets WSAPI-port**, som regel en [brugerdefineret sonde](/docs/probe/custom-probe) i administrationsnetværket: TCP **443** på Primera og Alletra 9000 eller TCP **8080** på 3PAR StoreServ. På OneUptime Cloud modtager en delt sonde aldrig en lageradgangskode, så vælg en af dit projekts egne.
- **En skrivebeskyttet bruger med rollen `browse`** på tværs af alle domæner. OneUptime ændrer aldrig arrayet.

:::steps
### Opret den skrivebeskyttede bruger, og bekræft WSAPI

Opret SSH-forbindelse til arrayet som administrator, bekræft at WSAPI er aktiveret (`showwsapi`), og opret en lokal bruger med den indbyggede rolle `browse` (eller tilknyt en kataloggruppe til `browse` i HPE SSMC):

```bash
showwsapi
createuser -c <password> oneuptime all browse
```

### Forbind HPE-array

Gå til **Produkter → Infrastruktur → Lagerarrays → Forbindelser**, og klik på **Forbind HPE-array**. Angiv arrayets administrationsadresse (`https://alletra.example.com` til Primera eller Alletra 9000 på port 443, eller `https://3par.example.com:8080` til 3PAR StoreServ), brugernavnet og adgangskoden, og vælg sonden.

### Test WSAPI-forbindelsen

**Test forbindelse** får sonden til at logge ind på `/api/v1/credentials`, kontrollere arrayets systemoplysninger, inventar og adgang til System Reporter og logge ud igen. Arrays præsenterer som standard et selvsigneret certifikat: testen viser det, og **Stol på dette certifikat** sætter dets SHA-256-fingeraftryk ind i formularen. Sammenlign først fingeraftrykket med arrayet med `showcert` eller `openssl s_client -connect <array>:443` (eller `:8080` på 3PAR).

### Navngiv og forbind HPE-arrayet

Giv forbindelsen et navn, eller behold værtsnavnet, og klik på **Forbind**. Dens side viser den første indsamling inden for få minutter og linker direkte til arrayet i **Lagerarrays**.
:::

Sonden læser de dokumenterede WSAPI v1-endpoints (`/api/v1/system`, `/api/v1/capacity`, `/api/v1/cpgs`, `/api/v1/volumes`, `/api/v1/hosts`, `/api/v1/vluns`, `/api/v1/ports`, `/api/v1/nodes`, `/api/v1/physicaldisks`, `/api/v1/remotecopygroups`, `/api/v1/alerts` samt højopløselig statistik fra System Reporter, når den er tilgængelig) og skriver disse serier:

| Serier | Hvad de indeholder |
| --- | --- |
| `hpewsapi_array_*` | Arrayet: dets model, serienummer og OS-version, samlet, allokeret, ledig og fejlramt kapacitet, datareduktions- og komprimeringsforhold, tilgængelighed af System Reporter samt IOPS-vægtet latens, IOPS, gennemløb og maksimal controller-CPU |
| `hpewsapi_alert_open` | Én serie pr. ubekræftet advarsel, som arrayet rapporterer (værdi 1), Minor og opefter, med labelerne `severity`, `component`, `message_code` og `description` |
| `hpewsapi_cpg_*` | Hver Common Provisioning Group: dens allokerede og brugte plads, procentdel af vækstgrænsen samt `hpewsapi_cpg_not_normal`, mens den er degraderet eller fejlet |
| `hpewsapi_volume_*` | Hvert virtuelt volumen: dets klargjorte og brugte plads samt læse-/skrivelatens, IOPS og gennemløb fra System Reporter |
| `hpewsapi_host_*` | Hver vært: dens persona, aktive initiatorstier og antal eksporterede volumener |
| `hpewsapi_node_*` | Hver controllernode: dens onlinetilstand, masterrolle, CPU-belastningsprocent samt `hpewsapi_node_offline`, mens den ikke er online |
| `hpewsapi_disk_*` | Hvert fysisk drev: dets medietype, kapacitet, temperatur, model og firmware samt `hpewsapi_disk_unhealthy`, mens det er degraderet eller fejlet |
| `hpewsapi_port_*` | Hver controllerport (`node:slot:port`): dens protokol, linktilstand, hastighed, IOPS, gennemløb, belastningsprocent samt `hpewsapi_port_offline`, mens en konfigureret port i brug ikke er klar |
| `hpewsapi_rcg_*` | Hver Remote Copy-replikeringsgruppe: dens mål, tilstand og synkroniseringsstatus samt `hpewsapi_rcg_not_healthy`, mens den er stoppet, i failsafe, logger eller er forældet |

- **Hvert 5. eller 10. minut**: System Reporter skriver højopløselige prøver hvert 5. minut, så aflæsning hvert 5. minut (eller hvert 10. under **Flere felter**) passer rent med arrayet.
- **Ældre udgivelser af 3PAR OS**: hvis `/api/v1/nodes`, `/api/v1/physicaldisks`, `/api/v1/remotecopygroups` eller System Reporter-endpoints returnerer `404` eller `403`, registrerer sonden en advarsel på forbindelsens side og indsamler stadig hvert understøttet endpoint.

## HPE Alletra 6000 / Nimble

**HPE Alletra 6000**, **HPE Alletra 5000** og **HPE Nimble Storage** (AF-, HF- og CS-serien med Nimble OS 5.0 eller nyere) kræver ingen agent eller sidecar-exporter: en OneUptime-sonde logger direkte ind på arraygruppens native Nimble OS REST API v1 (`/v1` på HTTPS-port **5392**) med en skrivebeskyttet `guest`-konto, indsamler kapacitet, inventar, 5-minutters volumenydeevne, hardwaretilstand, replikeringspartnere og aktive alarmer og sletter sit sessionstoken, når den er færdig.

:::steps
### Opret en skrivebeskyttet Nimble-bruger

Opret SSH-forbindelse til Nimble-gruppens administrations-IP som administrator (eller åbn **Administration → Security → Users** i Nimble-brugerfladen), og opret en dedikeret bruger med den indbyggede rolle `guest` (eller `operator`):

```bash
useradmin --add oneuptime --role guest --password
```

### Forbind HPE Nimble

Gå til **Produkter → Infrastruktur → Lagerarrays → Forbindelser**, og klik på **Forbind HPE Nimble**. Angiv gruppens administrationsadresse (`https://alletra6000.example.com:5392`; port `5392` tilføjes automatisk, hvis den udelades), brugernavnet og adgangskoden, og vælg sonden.

### Test Nimble-forbindelsen

**Test forbindelse** får sonden til at logge ind via `/v1/tokens`, læse gruppen, medlemsarrays, puljer og volumener og slette sit sessionstoken. Arrays præsenterer som standard et selvsigneret certifikat: testen viser det, og **Stol på dette certifikat** sætter dets SHA-256-fingeraftryk ind i formularen. Sammenlign først fingeraftrykket med arrayet med `cert --list` eller `openssl s_client -connect <array>:5392`.

### Navngiv og forbind Nimble-gruppen

Giv forbindelsen et navn, eller behold værtsnavnet, og klik på **Forbind**. Dens side viser den første indsamling inden for få minutter og linker direkte til arraygruppen i **Lagerarrays**.
:::

Sonden læser detalje-endpoints i Nimble OS REST API v1 (`/v1/groups/detail`, `/v1/arrays/detail`, `/v1/pools/detail`, `/v1/volumes/detail`, `/v1/initiator_groups/detail`, `/v1/controllers/detail`, `/v1/disks/detail`, `/v1/shelves/detail`, `/v1/network_interfaces/detail`, `/v1/fibre_channel_ports/detail`, `/v1/replication_partners/detail` og `/v1/alarms/detail`) og skriver disse serier:

| Serier | Hvad de indeholder |
| --- | --- |
| `hpenimble_array_*` | Arraygruppen: dens model, serienummer og Nimble OS-version, anvendelig, brugt, ledig og snapshot-kapacitet, datareduktions-, komprimerings- og deduplikeringsforhold samt 5-minutters IOPS-vægtet latens, IOPS og gennemløb |
| `hpenimble_alarm_open` | Én serie pr. åben ubekræftet alarm (værdi 1), advarsel eller kritisk, med labelerne `severity`, `category`, `object_name` og `description` |
| `hpenimble_pool_*` | Hver lagringspulje: dens anvendelige kapacitet, brugte bytes, udnyttelsesprocent og antal volumener |
| `hpenimble_volume_*` | Hvert volumen: dets klargjorte størrelse, komprimerede brugte plads og snapshot-plads, datareduktionsforhold samt 5-minutters gennemsnitlig læse-/skrivelatens, IOPS og gennemløb |
| `hpenimble_host_*` | Hver initiatorgruppe: dens adgangsprotokol (`FC` eller `iSCSI`), antal registrerede initiatorer og antal tilknyttede volumener |
| `hpenimble_controller_*` | Hver aktiv eller standby-controller: dens strøm-, blæser-, temperatur- og NVDIMM-tilstand, højeste temperatur samt `hpenimble_controller_unhealthy`, mens den er degraderet eller fejlet |
| `hpenimble_disk_*` | Hver fysisk SSD eller HDD: dens medietype, kapacitet, slot, RAID-tilstand, temperatur samt `hpenimble_disk_unhealthy`, mens den er fejlet, defekt eller degraderet |
| `hpenimble_shelf_*` | Hver hoved- eller udvidelsesdrevhylde: dens PSU-, blæser- og temperaturstatus, temperatur samt `hpenimble_shelf_unhealthy`, mens den er degraderet eller fejlet |
| `hpenimble_port_*` | Hver Ethernet-NIC eller Fibre Channel-port: dens linktilstand, hastighed samt `hpenimble_port_offline`, mens en konfigureret port i brug er nede |
| `hpenimble_partner_*` | Hver replikeringspartner: dens værtsnavn, type, detaljer om synkroniseringsfejl samt `hpenimble_partner_unhealthy`, mens den er utilgængelig, sat på pause eller har synkroniseringsfejl |

- **Hvert 5. eller 10. minut**: Nimble OS vedligeholder løbende 5-minutters volumenstatistik (`avg_stats_last_5mins`), så aflæsning hvert 5. minut (eller hvert 10. under **Flere felter**) passer rent med arrayet.
- **Scale-out-grupper**: Nimble-grupper med flere arrays overvåges som én samlet arraygruppe, hvor medlemsarrayenes navne indgår på labels for controllere, drev, hylder og porte.

## Dell PowerScale

Agenten læser en Dell PowerScale-klynge (Isilon) over SNMP, fra Dells ISILON-MIB, med collectorens egen SNMP-receiver: intet API-token, og intet kører ved siden af collectoren. En klynge er ét lagerarray, og dens noder, kvoter, drev, sensorer og porte er dens inventar.

- **Hver node aflæses på sin egen adresse.** En node svarer kun på SNMP for sine egne drev, sensorer og porte, så agenten aflæser hver node via dens adresse på det netværk, agenten når, aldrig via SmartConnect-zonens navn, der sender hver aflæsning videre til en node efter eget valg. En klynge har op til 252 noder.
- **Klyngens egne objekter læses én gang, gennem den første node:** dens sundhed, kapacitet, gennemløb, CPU og antal noder hvert 60. sekund (`snmp/cluster`) og dens SmartQuotas hvert 5. minut (`snmp/quotas`). Hver nodes sundhed, CPU, protokolydelse (NFS, SMB, S3, HDFS og resten), drev, sensorer og porte læses fra noden selv hvert 60. sekund (`snmp/node-<n>`).
- **Aflæsninger, som OneFS giver som tekst eller i andre enheder** (sensoraflæsninger, CPU i tiendedele procent, gennemløb i bits), omdannes til tal af collectoren, før den sender dem, så hvert diagram og hver skabelon læser en almindelig gauge.

### Slå SNMP til på klyngen

Opret forbindelse til en vilkårlig node med SSH som administrator: OneFS anvender SNMP-indstillinger på hele klyngen. Hvis klyngen allerede svarer på SNMP for et andet værktøj, så giv agenten samme skrivebeskyttede community eller SNMPv3-bruger, og spring dette trin over. Ellers skal du slå SNMP-tjenesten og SNMP v2c til med din egen skrivebeskyttede community, ikke OneFS' standard-community `I$ilonpublic`:

```bash
isi snmp settings modify --service yes
isi snmp settings modify --snmp-v1-v2c-access yes -c '<read-only-community>'
```

Eller slå SNMPv3 til, som godkender og krypterer hver aflæsning. OneFS har én skrivebeskyttet SNMPv3-bruger, `general`, indtil du omdøber den: giv den adgangskoder på mindst otte tegn uden mellemrum:

```bash
isi snmp settings modify --service yes
isi snmp settings modify --snmp-v3-access yes -u '<read-only-user>' --snmp-v3-password '<authentication-password>' --snmp-v3-priv-password '<privacy-password>'
```

`isi snmp settings view` viser indstillingerne med brugerens godkendelses- og privacyprotokoller. Tillad UDP 161 fra agentens maskine til hver node, og vis nodernes adresser med `isi network interfaces list`.

### Installér agenten på en PowerScale-klynge

Kør installationsscriptet med PowerScale-konfigurationen:

```bash
curl -fsSL https://oneuptime.com/install/storage-array-agent -o install.sh
STORAGE_ARRAY_COLLECTOR_CONFIG=otel-collector-config.powerscale.yaml bash install.sh
```

Scriptet spørger efter din OneUptime-URL, indtagelsesnøglen og et navn til klyngen, derefter efter alle noders adresser, adskilt af kommaer, og SNMP-versionen, derefter efter den skrivebeskyttede community eller SNMPv3-brugeren og dens to adgangskoder, som hver læses uden ekko. En bruger, hvis protokoller ikke er SHA og AES, skal have `POWERSCALE_SNMP_AUTH_PROTOCOL` og `POWERSCALE_SNMP_PRIVACY_PROTOCOL` foran `bash install.sh`, og en bruger uden privacy `POWERSCALE_SNMP_SECURITY_LEVEL=auth_no_priv`. Scriptet skriver én aflæsning pr. node i `.env`:

```bash title=".env"
STORAGE_SYSTEM=dell.powerscale
STORAGE_ARRAY_COLLECTOR_CONFIG=otel-collector-config.powerscale.yaml
POWERSCALE_ENDPOINT='10.20.0.11'
POWERSCALE_SNMP_COMMUNITY='YOUR_READ_ONLY_COMMUNITY'
POWERSCALE_SNMP_VERSION='v2c'
POWERSCALE_NODES='10.20.0.11,10.20.0.12,10.20.0.13'
POWERSCALE_SNMP_RECEIVERS='[snmp/cluster, snmp/quotas, snmp/node-1, snmp/node-2, snmp/node-3]'
POWERSCALE_NODE_1='10.20.0.11'
POWERSCALE_NODE_2='10.20.0.12'
POWERSCALE_NODE_3='10.20.0.13'
```

Når klyngen får en ny node, så tilføj dens adresse til `POWERSCALE_NODES` i `.env`, og kør `install.sh` igen: det skriver nodens aflæsning og genopretter agenten. Med Docker Compose skal du hente `docker-compose.yml` og `otel-collector-config.powerscale.yaml` og sætte disse linjer i hurtigstartens `.env` i stedet for dens linjer `STORAGE_SYSTEM`, `STORAGE_ARRAY_COLLECTOR_CONFIG` og `POWERSCALE_*`. `troubleshoot.sh` spørger hver node om klyngens navn med `snmpget`, når maskinen har det.

### Hvad en PowerScales sider viser

Klyngens **Oversigt** henter sin sundhed fra den, OneFS selv rapporterer, tæller dens noder og kvoter og tegner hver protokols latens og belastning, gennemløb, de travleste noder og brugt kapacitet. **Noder** viser hver node med dens sundhed, model, OneFS-version, CPU og gennemløb; **Kvoter** viser hver kvote med, hvor meget af sin grænse den bruger, den største først; **Hardware** viser hver nodes drev, dens blæsere og dens temperatur- og strømsensorer med deres aflæsninger samt dens porte. Kapaciteten er den for `/ifs`, og den plads, OneFS holder tilbage til virtuelle hot spares, tæller som brugt: den er ikke til rådighed for skrivninger.

### Hvad agenten endnu ikke læser

- **OneFS' begivenheder og dens lagringspuljer.** SNMP bærer ingen af dem: de kommer fra OneFS-API'et, som en OneUptime-sonde vil læse ([#11249](https://github.com/OneUptime/oneuptime/issues/11249)). Indtil da kan du sende begivenhederne til en [brugerdefineret sonde](/docs/probe/custom-probe) som SNMP-traps og tilføje klyngens noder til den som [netværksenheder](/docs/monitor/network-device-monitor): trapsene ankommer på UDP 162, og kriterierne **SNMP-trap modtaget (trap-OID)** advarer på dem. Til SNMPv3-traps skal du give netværksenhederne klyngens SNMPv3-bruger ([SNMPv3-traps og -informs](/docs/monitor/network-device-monitor#snmpv3-traps-og-informs)). Opret kanalen på klyngen, og send en advarsel til den:

```bash
isi event channels create oneuptime snmp --host <probe-address> --community '<trap-community>' --use-snmp-trap true
isi event alerts modify <alert> --channel oneuptime
```

- **Datareduktion**, som OneFS kun rapporterer over sit API, kommer med den samme sonde.

## Fejlfinding

:::details Kør diagnosescriptet først
Agenten leveres med et script, [`troubleshoot.sh`](https://oneuptime.com/install/storage-array-agent/troubleshoot.sh), der kontrollerer hele kæden: container-runtimen; arrayets endpoint præcis, som collectoren når det (det native endpoint eller Pures exporter: DNS, TLS, om en FlashArray overhovedet har det native endpoint, og om arrayet accepterer API-tokenet, som scriptet giver til curl via stdin); arraynavnet stemplet på hver metrik; tokenets form; collectorens egne metrikker; og om OneUptime accepterer indtagelsesnøglen. Den sidste kontrol betyder mest. OneUptime afviser en forkert nøgle med `401` (`422` for en deaktiveret nøgle eller en browsernøgle), og collectoren behandler begge som permanente: den dropper batchen og logger én `Exporting failed`-fejl, som er let at overse, mens containeren forbliver sund. Scriptet spørger `GET <url>/otlp/v1/validate` inde fra agentens netværk efter et direkte `200` (gyldig) eller `401` (ugyldig) og falder tilbage til `POST /fluentd/v1/logs` på ældre servere.

```bash
curl -fsSL https://oneuptime.com/install/storage-array-agent/troubleshoot.sh -o troubleshoot.sh
bash troubleshoot.sh    # add -d <dir> if you installed outside /opt/oneuptime-storage-array-agent
```

Det slutter med en konklusion, der navngiver den mest sandsynlige årsag.
:::

:::details Der vises intet array i OneUptime
1. Læs collectorens logs: `docker logs oneuptime-storage-array-agent`. `server returned HTTP status 401` betyder, at arrayet afviste API-tokenet, `404` at FlashArray ikke har et nativt endpoint, `x509` at TLS-verifikation er slået til over for arrayets selvsignerede certifikat, `no such host` eller `connection refused` et forkert `PURE_FA_ENDPOINT` eller `PURE_FB_ENDPOINT`, og en `401` ved eksport en forkert indtagelsesnøgle.
2. Spørg arrayet fra agentens netværk. Collector-imaget har hverken shell eller curl, så spørg fra en container i dets netværk: `docker run --rm --network container:oneuptime-storage-array-agent curlimages/curl -sk -H 'Authorization: Bearer <api-token>' 'https://<array>/metrics/array?namespace=purefa'` bør udskrive `purefa_*`-linjer.
3. Kontrollér, at `STORAGE_ARRAY_NAME` er sat: Arrayet findes ud fra sin ressourceattribut `storage.array.name`, og collectoren nægter at starte uden den.
:::

:::details Arrayet vises som afbrudt
Et array bliver afbrudt, når OneUptime ikke har modtaget noget fra det i 15 minutter; OneUptime tjekker hvert 5. minut, og tid, hvor OneUptime selv ikke modtog data, tæller ikke med. Kontrollér, at collectoren kører (`docker compose ps`), at dens logs ikke viser scrape- eller eksportfejl, og at maskinen stadig når arrayet og din OneUptime-URL. Arrayet bliver forbundet igen med sine næste data.
:::

:::details FlashArray svarer 404
Dens Purity//FA har intet nativt OpenMetrics-endpoint. Kør `install.sh` igen, og vælg muligheden for ældre Purity, eller sæt `STORAGE_ARRAY_COLLECTOR_CONFIG=otel-collector-config.flasharray-exporter.yaml` og `COMPOSE_PROFILES=flasharray-exporter` i `.env`, og kør `docker compose up -d`. Når arrayet er opgraderet til Purity//FA 6.7 eller senere, skal du skifte tilbage til den native konfiguration og fjerne profilen.
:::

:::details Arrayet afviser API-tokenet
Kontrollér, at du indsatte API-tokenet og ikke brugerens adgangskode, at brugeren stadig findes og har rollen readonly, og at tokenet ikke er udløbet. Opret et nyt token (`pureadmin create --api-token oneuptime` på en FlashArray), læg det i `.env`, og kør `docker compose up -d`. Gennem Pures exportere vises et afvist token i collectorens log som et HTTP `400` fra exporteren, hvis body lyder `failed to login`.
:::

:::details x509- eller TLS-fejl
Arrays præsenterer som standard et selvsigneret certifikat, som intet Docker-image stoler på. Sæt enten `STORAGE_ARRAY_INSECURE_SKIP_VERIFY=true` (det praktiske valg på et privat administrationsnetværk), eller installér et certifikat på arrayet fra en CA, som collector-imaget stoler på.
:::

:::details pure-fa-exporter, pure-fb-exporter eller netapp-harvest kan ikke slås op
Exporteren kører ikke: `COMPOSE_PROFILES` skal matche `STORAGE_ARRAY_COLLECTOR_CONFIG` (`flasharray-exporter` for FlashArray-exporter-konfigurationen, `flashblade` for FlashBlade-konfigurationen, `netapp-ontap` for ONTAP-konfigurationen). Ret `.env`, og kør `docker compose up -d`; `docker compose ps` viser derefter exporteren.
:::

:::details ONTAP: Harvest kan ikke logge ind, eller et objekt mangler
Læs Harvests log: `docker compose logs netapp-harvest`. En `401` eller `Unauthorized` betyder, at klyngen afviste brugeren eller dens adgangskode: Kontrollér, at brugeren har loginmetoden **http** og den skrivebeskyttede REST-rolle (`security login show -user-or-group-name oneuptime`), ret `.env`, og kør `docker compose up -d`. En `403` eller `not authorized` på ét objekt betyder, at rollen ikke når det API; rollen ovenfor når hele `/api`. På Amazon FSx for NetApp ONTAP svarer FSx sådan for diske, diskhylder og sensorer, uanset hvem der spørger: Det er forventet, og siden **Hardware** siger det. `connection refused` eller `no such host` betyder et forkert `NETAPP_ONTAP_ENDPOINT`: Det er klyngens administrationsadresse (på FSx administrations-endpointet), ikke en nodes eller en SVM's. Diagnosescriptet kontrollerer også alt dette.
:::

:::details En PowerStore sender intet
Læs eksportørens log med `docker compose logs powerstore-exporter`: en `401` betyder et forkert brugernavn eller en forkert adgangskode, og en `403` på `latest_five_min_metrics` betyder, at brugerens rolle ikke kan slå arkivet med massemetrikker til (giv den **Storage Operator**, eller sæt `POWERSTORE_BULK_METRICS=false` på en PowerStoreOS ældre end 4.1). Eksportøren skal bruge et minut efter start, før den svarer. Ingen advarsler på siden **Protokoller**: tjek klyngens indstillinger for _Remote Logging_, firewallen på port 5514 og `docker compose logs powerstore-syslog`.
:::

:::details En PowerScale-klynge eller -node sender intet
`Error scraping metrics` med `request timeout` i collectorens log angiver en node, der ikke svarer på SNMP fra agentens maskine: SNMP er slået fra for den version, agenten bruger, communityen eller SNMPv3-brugeren er ikke klyngens, eller UDP 161 er blokeret. `bash troubleshoot.sh` spørger hver node med `snmpget`. En node, der svarer, men mangler under **Noder**, er ikke i `POWERSCALE_NODES`: tilføj den, og kør `install.sh` igen.
:::

:::details Slettede volumes eller værter bliver i inventaret
OneUptime fjerner et objekt, når et komplet scrape af dets endpoint ikke længere har det, hvilket den genkender på labelet `scrape_endpoint`. Hvis du har erstattet den medfølgende collector-konfiguration med din egen, så behold labels `scrape_endpoint` på dens scrape-jobs; ellers forlader objekter kun inventaret, når de bliver forældede.
:::

:::details Metrikker lander under det forkerte array
OneUptime registrerer et lagerarray ud fra dets `storage.array.name`, som agenten tager fra `STORAGE_ARRAY_NAME`. At ændre det efter de første data opretter et andet array i stedet for at omdøbe det første.
:::

:::details Send metrikker uden agenten
Agenten er én almindelig collector-konfiguration, så collectors, du allerede kører, kan gøre det samme arbejde: Kopiér scrape-jobbene og processoren `resource` fra den medfølgende konfiguration ind i din egen. Ressourceattributten `storage.array.name` er det, der registrerer arrayet i OneUptime, og sletningerne af `service.name` / `service.instance.id` forhindrer, at dataene arkiveres under en tjeneste: Behold begge, og behold labels `scrape_endpoint`.
:::

:::details Forbindelsestesten siger, at der ikke er tillid til Unispheres certifikat
Unisphere for PowerMax signerer sit eget certifikat, medmindre nogen har installeret et fra en certifikatudsteder. Sammenlign det fingeraftryk, testen viser, med Unispheres eget, klik derefter på **Stol på dette certifikat**, og test igen. Når Unispheres certifikat fornyes, stopper indsamlingen med **Serverens certifikat er ændret**, indtil du stoler på det nye: intet sendes til Unisphere før da.
:::

:::details Forbindelsestesten siger, at kontoen ikke må læse arrayene
Unisphere svarer `403` for en konto uden en rolle på arrayet. Giv brugeren rollen **Monitor** på hvert array under **Settings → Users and Groups** og **PerfMonitor** til ydeevne. Et array, som kontoen ikke har nogen rolle på, vises på forbindelsens side med årsagen, og de andre læses.
:::

:::details En PowerMax viser ingen svartider eller IOPS
Unisphere indsamler ingen ydeevnedata for arrayet, eller kontoen mangler **PerfMonitor**: forbindelsens side siger, hvilken af delene det er. Slå indsamlingen **Diagnostic** til under **Settings → Performance → System Registrations**. Et volumens tal og en lagergruppes tal hvert 5. sekund kræver, at lagergruppen også er registreret til **Real Time** der.
:::

:::details En HPE 3PAR-, Primera- eller Alletra-forbindelse afviser login eller viser ingen ydeevne
Bekræft, at WSAPI kører på arrayet med `showwsapi`, og kontrollér porten: Primera og Alletra 9000 lytter som standard på HTTPS **443**, mens 3PAR StoreServ lytter på HTTPS **8080** (`https://<array>:8080`). Giv brugeren den indbyggede rolle `browse` på tværs af alle domæner. Hvis inventaret vises uden grafer for latens, IOPS eller CPU, skal du bekræfte, at System Reporter er aktiveret på arrayet; **HPE Alletra 6000 / 5000** kører Nimble OS frem for WSAPI — forbind det i stedet via [HPE Alletra 6000 / Nimble](#hpe-alletra-6000-nimble).
:::

:::details En HPE Alletra 6000- eller Nimble-forbindelse fejler på port 5392
Ret forbindelsen mod Nimbles **gruppeadministrations-IP** (ikke en controllers support-IP eller en dataundernet-IP), og tillad HTTPS TCP **5392** fra sonden. Bekræft, at kontoen har den indbyggede rolle `guest` eller `operator` og ikke er låst. Selvsignerede certifikater er normalt: klik på **Test forbindelse** for at inspicere og stole på SHA-256-fingeraftrykket.
:::

## Næste trin

:::cards
- [Lagerarray-monitor](/docs/monitor/storage-array-monitor): Advar om advarsler, kapacitet, latens, hardware, værtsstier, replikering og filsystemer.
- [VMware-agent](/docs/telemetry/vmware): Kører du VMware på arrayet? Se også dets datastores og VM'er.
- [OpenTelemetry-collector på værten](/docs/telemetry/host-otel-collector): Operativsystemets visning af de maskiner, der bruger arrayet.
:::
