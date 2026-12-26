# Sikkerhedsbegivenheder (SIEM)

OneUptime gemmer sikkerhedsbegivenheder ved siden af dine logs, traces og metrikker og giver dem alle den samme form, [OCSF](https://schema.ocsf.io/) (Open Cybersecurity Schema Framework), uanset hvilket format de ankom i. Send begivenheder fra en hvilken som helst kilde, søg i dem, og find de vigtige med Sigma-detektionsregler, trusselsintelligens og monitorer. Det, de finder, bliver til [sager](/docs/telemetry/security-cases), der skal behandles, og playbooks reagerer på dem.

:::cards
- [Send begivenheder](#send-sikkerhedsbegivenheder): En HTTPS-POST, et Fluent Bit-output eller en forbindelse til et sikkerhedsprodukt.
- [Søg og korrelér](#udforsk-sikkerhedsbegivenheder): Begivenhedsoversigten og korrelationsgrafen.
- [Hunts](#hunts): Gemte søgninger, der kører efter en tidsplan og giver personer besked, når de finder noget.
- [Detektionsregler](#detektionsregler): Sigma-regler, der åbner sager og advarsler.
- [Monitorer](#monitorer-for-sikkerhedsbegivenheder): Optællinger over et glidende vindue, med en status, der retter sig igen.
:::

## Sådan virker det

```mermaid title="Fra en sikkerhedskilde til en advarsel"
flowchart TB
    subgraph sources["Kilder"]
        direction LR
        api["Indtagelses-API"] ~~~ connections["Forbindelser: Sentinel,<br/>CrowdStrike og flere"]
    end
    sources --> normalize["Normaliseret til OCSF,<br/>mærket med trusselsdata"]
    normalize --> events["Sikkerhedsbegivenheder"]
    events --> rules["Detektionsregler<br/>(Sigma)"]
    events --> monitors["Monitorer for<br/>sikkerhedsbegivenheder"]
    rules --> act["Sager, advarsler<br/>og fund"]
    monitors --> act
```

Åbn **Produkter → Sikkerhedshændelser** under **Sikkerhed**. Menuen har en sektion for hver del af sikkerheden og en side for sig for hver ting i den:

| Side | Sektion | Hvad den bruges til |
| --- | --- | --- |
| **Oversigt** | Oversigt | Hvordan sikkerhed er sat op, hvad der kræver nogen nu, og hvor hurtigt sager håndteres |
| **Åbne sager** | Sikkerhedssager | Køen: hver sag, der ikke er lukket endnu, grupperet efter hvad den handler om |
| **Tildelt mig** | Sikkerhedssager | De åbne sager, der er tildelt dig |
| **Ikke tildelt** | Sikkerhedssager | De åbne sager, som ingen har taget |
| **Lukkede sager** | Sikkerhedssager | De sager, der er lukket med en vurdering, de nyeste først |
| **Alle sager** | Sikkerhedssager | Hver sag, åben eller lukket |
| **Begivenheder** | Begivenheder | Søg i og filtrér alle begivenheder, og åbn en for at se alle dens felter |
| **Hunts** | Begivenheder | Søgninger gemt fra Begivenheder, åbnet igen med ét klik eller kørt efter en tidsplan, der giver personer besked, når de finder noget |
| **Huntbibliotek** | Begivenheder | Færdige hunts at prøve under Begivenheder eller føje til dine hunts, hver med de begivenheder, den læser, og om de kommer |
| **Kampagner** | Begivenheder | Hver adresse, der sendte angrebsforespørgsler, og om nogen af dens forespørgsler kom igennem |
| **Entitetsrisiko** | Begivenheder | Hver bruger, vært og adresse, scoret efter hvad der er fundet om den i denne uge, de mest risikable først |
| **Korrelér** | Begivenheder | En graf over de begivenheder, der deler en vært, en bruger eller en IP-adresse |
| **Detektionsregler** | Detections | Sigma-regler, der kører efter en tidsplan og åbner sager |
| **Regelundtagelser** | Detections | Det, dine regler springer over med vilje, som en scanner eller en planlagt test, hver med hvem der tilføjede den og hvorfor |
| **Overvågningslister** | Detections | De lister, dine regler sammenligner med, som VIP-brugere, kritiske værter, kendte ondsindede filhashes og de adresser, administratorer må logge ind fra |
| **Regelbibliotek** | Detections | Færdige detektionsregler at tilføje, hver med de hændelser, den læser, og om de kommer ind, med de anbefalede markeret |
| **Trusselsinformation** | Detections | STIX/TAXII-feeds med kendte ondsindede indikatorer |
| **ATT&CK-dækning** | Detections | De MITRE ATT&CK-teknikker, dine regler dækker |
| **Playbooks** | Playbooks | Trin, der kører på sager, af sig selv eller manuelt |
| **Godkendelser** | Playbooks | De playbook-trin, der venter på, at nogen godkender eller afviser dem |
| **Playbook-kørsler** | Playbooks | Hvad hver playbook gjorde, trin for trin |
| **Automatisk reaktion** | Playbooks | De politikker, der udfordrer eller blokerer en angribende adresse, så snart detektionen sker, hver med sin prøveperiode og sine sikkerhedsværn |
| **Blokeringsliste** | Playbooks | De adresser, dit projekt blokerer, indtil hvornår, og hvor hver blokering håndhæves |
| **Blokeringslistefeeds** | Playbooks | De hemmelige URL'er, dine firewalls og proxyer læser blokeringslisten fra, og deres hentninger |
| **Beskyttede entiteter** | Playbooks | De brugere, værter og adresser, som ingen playbook inddæmmer, og som ingen blokering rører |
| **Indstillinger** | AI | Om OneUptime AI vurderer hver ny sag |
| **Forbindelser** | Connections | Dine logs, de sikkerhedsprodukter, OneUptime henter fra, og de SIEM'er, det sender til |
| **Opsætningsvejledning** | Connections | Kodestykker til at sende begivenheder, udfyldt med din indtagelsesnøgle |
| **Sagsprioriteter** | Indstillinger | Hvor presserende en sag er: projektets egne prioriteter, den mest presserende først |
| **Responsmål** | Indstillinger | Hvor hurtigt en sag med hver prioritet skal tages og inddæmmes |
| **Sagsstatusser** | Indstillinger | De trin, en sag går igennem, og hvad en sag i hvert trin tæller som |
| **Brugerdefinerede felter** | Indstillinger | De felter, dit team udfylder i hver sag, f.eks. den forretningsenhed, den handler om |
| **Noteskabeloner** | Indstillinger | Færdig tekst til de noter, dit team skriver på sine sager |
| **Nummerering** | Indstillinger | Teksten foran sagsnumrene og det nummer, den næste sag får |
| **Risikoscoring** | Indstillinger | Om en entitets risiko åbner en sag, ved hvilken risiko, og hvor meget hver entitet betyder |
| **Sletteanmodninger** | Indstillinger | Personer, der er slettet efter anmodning, og hvad hver sletning ændrede |

**Detektioner**, **Playbooks**, **AI**, **Forbindelser** og **Indstillinger**, som sættes op én gang, forbliver foldet sammen, indtil du åbner dem. Ny i sikkerhed? [Kom godt i gang med sikkerhed](/docs/telemetry/security-getting-started) sætter det op med to klik.

## Før du begynder

Sikkerhedsdata kan kun læses af rollerne Projektejer og Projektadministrator og af de tre Security-roller; andre roller ser intet i Sikkerhedshændelser. Se [Roller](/docs/permissions/reference#roller).

| Rolle | Hvad den kan |
| --- | --- |
| Sikkerhedsadministrator | Alt: begivenheder, sager, playbooks, detektionsregler, threat intel-feeds og forbindelser |
| Sikkerhedsmedlem | Læse begivenheder og threat intel, behandle sager, køre playbooks og godkende deres trin, blokere adresser samt oprette, ændre og slette detektionsregler og feeds. Den kan ikke sætte playbooks eller forbindelser op eller slette sikkerhedsdata. |
| Sikkerhedsseer | Læse begivenheder, sager, playbooks, blokeringslisten, regler, feeds, indikatorer og forbindelser |

## Send sikkerhedsbegivenheder

:::steps
### Opret en indtagelsesnøgle

Åbn **Projektindstillinger → Telemetri og APM → Indtagelsesnøgler**, og klik på **Opret indtagelsesnøgle**. Sikkerhedsbegivenheder bruger de samme nøgler som resten af din telemetri.

### Send dine begivenheder

Send JSON til `/security-events/v1/ingest` med nøglen i `x-oneuptime-token`:

:::tabs
@tab OCSF
```bash
curl -X POST "https://oneuptime.com/security-events/v1/ingest?format=ocsf" \
  -H "Content-Type: application/json" \
  -H "x-oneuptime-token: YOUR_INGESTION_TOKEN" \
  -H "x-oneuptime-service-name: my-security-source" \
  -d '{ "events": [ { "class_uid": 3002, "severity_id": 4, "status": "Failure", "message": "Failed logon for alice", "actor": { "user": { "name": "alice" } }, "src_endpoint": { "ip": "203.0.113.7", "hostname": "laptop-alice" } } ] }'
```
@tab Google UDM
```bash
curl -X POST "https://oneuptime.com/security-events/v1/ingest?format=udm" \
  -H "Content-Type: application/json" \
  -H "x-oneuptime-token: YOUR_INGESTION_TOKEN" \
  -d '{ "events": [ { "metadata": { "event_type": "USER_LOGIN" }, "principal": { "hostname": "laptop-alice", "user": { "userid": "alice" }, "ip": ["203.0.113.7"] }, "security_result": [{ "severity": "HIGH", "action": ["BLOCK"] }] } ] }'
```
@tab Generic JSON
```bash
curl -X POST "https://oneuptime.com/security-events/v1/ingest" \
  -H "Content-Type: application/json" \
  -H "x-oneuptime-token: YOUR_INGESTION_TOKEN" \
  -d '{ "events": [ { "severity": "high", "event_type": "ssh_brute_force", "message": "12 failed SSH logins in 60s", "username": "root", "hostname": "web-01", "src_ip": "203.0.113.7" } ] }'
```
:::

Endpointet svarer `200`, når begivenhederne står i kø. En begivenhed uden tidspunkt, som disse, placeres i det øjeblik, den ankommer.

### Find dem under Begivenheder

Åbn **Produkter → Sikkerhedshændelser → Begivenheder**. Begivenhederne vises inden for få sekunder med deres alvorlighed, klasse, bruger, vært og IP-adresser udfyldt.
:::

### Formater

| `format` | Hvad det læser | Accepteres også |
| --- | --- | --- |
| `ocsf` | OCSF-begivenheds-JSON (`class_uid`, `severity_id` osv.) | Ingen |
| `udm` | UDM-begivenheder fra Google SecOps (Chronicle) (`metadata.event_type` osv.) | `chronicle`, `google-secops` |
| `google-secops-alert` | Detektioner og advarsler fra Google SecOps: SOAR-webhooks og detektionsstrømmen | `secops-alert`, `detection` |
| `crowdsec` | Advarsler fra CrowdSec, sådan som dens `http`-notifikationsplugin sender dem (se [CrowdSec](/docs/integrations/crowdsec)) | `crowdsec-alert` |
| `neuvector` | JSON-webhook- og syslog-payloads fra NeuVector (SUSE Security): runtime-trusler, hændelser, overtrædelser, CVE-scanningsrapporter og compliance-fund (se [NeuVector](/docs/integrations/neuvector)) | `neuvector-webhook` |
| `generic` | Al anden JSON, læst ud fra almindelige feltnavne | Ingen |

Angiv formatet med `?format=`, med headeren `x-oneuptime-security-event-format` eller med et felt `"format"` på øverste niveau. Udelader du det, bestemmes hver begivenheds format for sig, så én webhook kan blande detektioner med rå begivenheder.

- Brødteksten kan være én begivenhed, et array af begivenheder eller `{ "events": [...] }`.
- En batch kan være gzip-komprimeret og sendes med `Content-Encoding: gzip`: den læses som den samme batch ukomprimeret. I Fluent Bit komprimerer `http`-outputtet med `compress gzip`, i Vector `http`-sinken med `compression = "gzip"` og i Logstash `http`-outputtet med `http_compression => true`. Kun JSON læses komprimeret: en komprimeret brødtekst af enhver anden type afvises med `400`.
- Headeren `x-oneuptime-service-name` angiver den telemetritjeneste, begivenhederne hører til. Uden den hører de til den tjeneste, der er opkaldt efter den første begivenheds produkt eller leverandør, eller til `Security Events`.
- Intet kasseres, fordi det ikke kunne tilknyttes: hvert felt fra kilden havner i begivenhedens attributter.

### Felter i generisk JSON

En generisk begivenhed læses ud fra almindelige feltnavne:

| Begivenhedens felt | Læses fra den første af |
| --- | --- |
| `message` | `message`, `msg`, `summary`, `description`, `title` |
| `severityName` | `severity`, `severity_name`, `level`, `priority`, `risk_level` |
| `time` | `timestamp`, `time`, `@timestamp`, `event_time`, `created_at` |
| `principalUser` | `user`, `username`, `user_name`, `account`, `actor` |
| `principalHost` | `host`, `hostname`, `computer`, `device`, `machine` |
| `principalIp` | `source_ip`, `src_ip`, `client_ip`, `ip` |
| `targetIp` | `destination_ip`, `dest_ip`, `dst_ip`, `target_ip` |
| `className` | `event_type`, `category`, `type`, `action` |
| `ruleName` | `rule`, `rule_name`, `signature`, `detection` |
| `productName` | `product`, `product_name`, `source`, `log_source` |
| `processName` | `process_name`, `process.name`, `proc.name`, `comm` |
| `processPath` | `process_path`, `Image`, `NewProcessName`, `exe`, `process.executable` |
| `processCommandLine` | `command_line`, `CommandLine`, `cmdline`, `process.command_line`, `proc.cmdline`, `process` |
| `parentProcessName` | `parent_process_name`, `process.parent.name`, `proc.pname` |
| `parentProcessPath` | `parent_process_path`, `ParentImage`, `ParentProcessName`, `process.parent.executable` |
| `parentProcessCommandLine` | `parent_command_line`, `ParentCommandLine`, `process.parent.command_line`, `proc.pcmdline` |

Et ord for alvorlighed bliver et OCSF-niveau: `info` læses som Informational, `warning` som Low, `error` som Medium, `alert` som Critical og `emergency` som Fatal.

### Videresend med Fluent Bit

For at sende sikkerhedslogs, du allerede indsamler, f.eks. auditd, syslog eller Falco, tilføjer du et `http`-output til Fluent Bit:

```ini title="fluent-bit.conf"
[OUTPUT]
    Name             http
    Match            security.*
    Host             oneuptime.com
    Port             443
    tls              On
    URI              /security-events/v1/ingest
    Format           json
    compress         gzip
    Json_date_key    timestamp
    Json_date_format iso8601
    Header           x-oneuptime-token YOUR_INGESTION_TOKEN
    Header           x-oneuptime-service-name my-security-source
    Retry_Limit      5
```

Siden **Opsætningsvejledning**, under **Forbindelser**, har disse kodestykker med din egen vært og nøgle udfyldt.

### Find sikkerhedshændelser i dine logs

Kortet **Dine logs**, øverst på **Forbindelser**, gør de logs, du allerede sender til OneUptime, til en kilde. Med **Find sikkerhedshændelser i dine logs** slået til læses projektets nye logs hvert minut, og hvert SSH- eller Windows-login, hver sudo-kommando, hver auditpost fra en cloud, hver CEF- eller LEEF-post fra et sikkerhedsprodukt, hver post fra en Palo Alto Networks-, FortiGate- eller Cisco ASA-firewall, hver Kubernetes-auditpost, hvert webangreb og hver forespørgsel om en følsom fil i dem gemmes som en sikkerhedshændelse. Se [Kom godt i gang med sikkerhed](/docs/telemetry/security-getting-started#find-sikkerhedshændelser-i-dine-logs) for, hvad hver slags dækker.

Hver slags når OneUptime som almindelige logs:

| Slags | Send den fra |
| --- | --- |
| SSH-logins, sudo | En Linux-maskines journal eller auth-log, med [OpenTelemetry Collector](/docs/telemetry/host-otel-collector) |
| Windows-hændelser | Collectorens `windowseventlog`-receiver på maskinen, eller en videresender, der skriver hver hændelse som JSON, som NXLog eller Winlogbeat. En [vært](/docs/telemetry/hosts), der er tilføjet i OneUptime, læser også Sysmon, Microsoft Defender og PowerShell, hvor den har dem |
| AWS CloudTrail | Et trail leveret til CloudWatch Logs, læst af collectorens `awscloudwatch`-receiver, eller, for en konto, der er forbundet under **Cloud**, [Cloud-auditlogs](#læs-auditlogs-fra-dine-cloudkonti) |
| Google Cloud-auditlogs | En log-sink til Pub/Sub, læst af collectorens `googlecloudpubsub`-receiver med `encoding: raw_text`, eller, for et projekt, der er forbundet under **Cloud**, dets [stream](/docs/telemetry/cloud-streaming-google-cloud) eller [Cloud-auditlogs](#læs-auditlogs-fra-dine-cloudkonti) |
| Azure-aktivitetslogs og Entra ID-logs | En diagnosticeringsindstilling, der streamer til en Event Hub, læst af collectorens `azureeventhub`-receiver med `format: raw`, eller til hændelseshubben i et forbundet abonnements [stream](/docs/telemetry/cloud-streaming-azure), eller, for aktivitetsloggen fra et abonnement, der er forbundet under **Cloud**, [Cloud-auditlogs](#læs-auditlogs-fra-dine-cloudkonti) |
| Azure Key Vault-, Storage- og SQL-logs | En ressources diagnosticeringsindstilling, der streamer til en Event Hub, læst af collectorens `azureeventhub`-receiver med `format: raw`, eller diagnosticeringsindstillingerne i et forbundet abonnements [stream](/docs/telemetry/cloud-streaming-azure), med logs. Se [Azure-ressourcers egne auditlogs](#azure-ressourcers-egne-auditlogs) |
| OpenStack-auditspor | En clouds notifikationer og auditfilter sendt til dens logs med `driver = log`, læst af agentens [logprofil](/docs/telemetry/openstack#hvem-gjorde-hvad) |
| CEF, LEEF | Produktets syslog, videresendt af [rsyslog](/docs/telemetry/syslog) |
| Palo Alto Networks, FortiGate, Cisco ASA | Firewallens egen syslog, videresendt af [rsyslog](/docs/telemetry/syslog) |
| Kubernetes-auditlogs | API-serverens auditlogfil, læst af collectorens `filelog`-receiver |
| Webangreb | En webservers adgangslog eller HAProxys egen, læst af collectorens `filelog`-receiver |

På **Dine logs** viser hver slags, hvornår den sidst blev fundet, og **Tjek en loglinje** viser, hvad en linje, du indsætter, bliver til, før der kommer nogen. OneUptime læser linjen, som scanningerne læser dine logs, med dine [betroede proxyer](#betroede-proxyer) og dine adgangslogs' indstillinger, så den angiver den klient, som den gemte begivenhed vil angive, og gemmer intet.

En trussel, som et sikkerhedsprodukt skriver i dine logs, for eksempel et CEF- eller LEEF-fund eller en trussel fra Palo Alto Networks, FortiGate eller Cisco ASA, åbner en [sag](/docs/telemetry/security-cases), som et forbundet produkts advarsel gør, og øger risikoen for den bruger, vært eller adresse, den nævner. **Åbn sager fra** på **Dine logs** angiver, fra hvilken alvorlighed: **Høj og højere**, medmindre du vælger en anden, eller **Aldrig**. Produktets logins og blokerede forbindelser forbliver hændelser, som dine regler kan læse.

En post, der når OneUptime ad to veje, gemmes én gang: et Microsoft Entra ID-login, som dets forbindelse læser, og som Azure også eksporterer til dine logs, en CloudTrail-post i dine logs og i auditloggen for en forbundet AWS-konto, eller en auditpost, som en cloudkontos stream sender, og som **Cloud-auditlogs** også læser.

#### Azure-ressourcers egne auditlogs

En Key Vault, en lagerkonto og en Azure SQL-database fører hver sin egen auditlog, som registrerer hver anmodning. Kun det, et sikkerhedsteam kigger på, bliver en sikkerhedshændelse:

| Ressource | Hvad der bliver en sikkerhedshændelse |
| --- | --- |
| Key Vault (`AuditEvent`) | En anmodning, som vaulten afviste; en hemmelighed, der blev udleveret; en hemmelighed, en nøgle, et certifikat eller selve vaulten, der blev slettet, fjernet permanent eller sikkerhedskopieret; en ændret adgangspolitik; og en ændring af det, vaulten rummer. Ikke den 401, som hver Azure SDK-klient får ved sit første kald, der foretages uden token for at finde lejeren: Key Vault logger den under sin handling `Authentication` |
| Lagerkonto (`StorageRead`, `StorageWrite`, `StorageDelete`) | En anmodning, der blev afvist, fordi en rettighed manglede; en, der blev besvaret helt uden loginoplysninger, bortset fra et statisk websteds sider og en CORS-preflight; en ændret adgangsliste for en container, en filshare, en kø eller en tabel, eller en af dem slettet helt; og en skrivning eller sletning, som en signatur til delt adgang (SAS) har signeret. Ikke en læsning, der lykkedes, heller ikke en med SAS |
| Azure SQL (`SQLSecurityAuditEvents`) | Et mislykket login; et login på en ny forbindelse, ikke genbrug af en forbindelse fra en forbindelsespulje; en tilladelse, der blev givet, nægtet eller tilbagekaldt, et rollemedlem eller en adgangskode, der blev ændret, en personificering, og et login, en bruger eller en rolle, der blev oprettet, ændret eller fjernet; og en handling, hvis tilladelseskontrol mislykkedes. Ikke et batch, hovedparten af en audit |

En lagerkontos vellykkede læsninger er det meste af det, den logger: en SAS er den måde, de fleste apps giver browsere filer på. De bliver i Protokoller, hele, på kontoens fane **Protokoller**: søg der efter `"type":"SAS"` for at se, hvad en signatur til delt adgang læste. Hver hændelse nævner sin ressource ved dens ID, en lagertjenestes også dens konto, så den vises på ressourcens side **Sikkerhedshændelser**, og en post, der ankommer to gange, gemmes én gang.

### Læs auditlogs fra dine cloudkonti

En AWS-konto, et Google Cloud-projekt eller et Azure-abonnement, der er [forbundet under **Cloud**](/docs/telemetry/cloud-accounts), behøver ingen logpipeline. Slå **Cloud-auditlogs** til under **Dine OneUptime-data** på **Forbindelser**, så gemmer hver læsning af kontoen dens auditlog som sikkerhedshændelser:

| Cloud | Hvad der læses |
| --- | --- |
| AWS | CloudTrails administrationshændelser, der ændrer noget, i hver region, kontoen bruger: logins til konsollen, ændringer og kald, som AWS afviste |
| Google Cloud | Auditloggen Admin Activity: ændringer af ressourcer og af, hvem der må nå dem, og kald, som Google afviste |
| Azure | Aktivitetsloggen: ændringer i abonnementet, handlinger, der mislykkedes, afvisninger fra Azure Policy og advarsler fra Defender for Cloud |

- Hver post læses, som **Dine logs** læser den fra en pipeline, så regelbibliotekets CloudTrail-, Google Cloud- og Azure-regler matcher den.
- En hændelse får tidspunktet, hvor den gemmes, med postens egen tid i `oneuptime.cloud.record_time`: En auditlog når OneUptime minutter for sent, og en regel læser hændelser efter deres tid.
- Kontoens egen læsning giver ikke mere: datahændelser, Data Access-logs og Microsoft Entra ID's logs kræver stadig **Dine logs** eller en [forbindelse](/docs/integrations/microsoft-entra-id).
- Hver begivenhed nævner de cloud-ressourcer, dens post handler om, ved deres egne ID'er - et ARN, et Azure-ressource-ID, et ressourcenavn fra Google Cloud - så den vises på siden **Sikkerhedshændelser** for hver af dem og på en serverløs funktions, så snart dens telemetri angiver `cloud.account.id` og `cloud.region`.

### OneUptimes egne sonder i dine netværksflows

Slå **Netværksflows** til under **Dine OneUptime-data** på **Forbindelser**, så læses de flows, dine netværksenheder eksporterer, for portscanninger, netværkssweeps, trafik med kendte skadelige adresser og store overførsler ud. En sondes eget arbejde ligner der en scanning: at forespørge 40 enheder over SNMP rammer port 161 på 40 værter hvert femte minut. Derfor lægges trafik fra en af OneUptimes egne sonder, der netop er det, sonden er sat til at gøre, til side:

- de netværksenheder, den forespørger, pinget og spurgt over SNMP på deres port;
- området for hver af dens opdagelser, mens scanningen kører;
- de værter og porte, dens monitorer tjekker.

Den gemmes som en informativ hændelse, `oneuptime-probe-traffic`, der navngiver sonden, og ingen regel læser den. **Netværksflows** viser, hvor mange der blev lagt til side det seneste døgn, med **Se dem**. Alt andet fra en sondes adresse tælles som alles trafik, og et sweep eller en scanning ud over sondens arbejde rapporteres med sondens navn. En sonde genkendes på den adresse, den melder sig fra, og på adresserne på dens egne netværksgrænseflader, som den oplister, hver gang den melder sig. En brugerdefineret sonde uden værtens netværk, som en Kubernetes-pod eller en container på et Docker-bridgenetværk, genkendes også på værtens adresser, som `PROBE_HOST_IP_ADDRESSES` giver den: indtil den har dem, forlader dens forespørgsler maskinen fra en adresse, den ikke genkendes på, og rapporteres som sweeps. Se [Hvad en sonde sender, når den melder sig](/docs/probe/custom-probe#hvad-en-sonde-sender-når-den-melder-sig).

### Forbind et sikkerhedsprodukt

**Forbindelser** henter data fra et sikkerhedsprodukt for dig og importerer dets nye poster som sikkerhedsbegivenheder. En forbindelse indeholder produktets indstillinger og en krypteret legitimation; en worker henter fra den med det interval, du angiver, og springer poster over, som den allerede har importeret. En gemt legitimation sendes kun til den adresse, den blev indtastet for: ændres serveren, regionen eller lejeren, skal den indtastes igen.

| Produkt | Importerer | Opsætningsvejledning |
| --- | --- | --- |
| Google SecOps (Chronicle) | Regeldetektioner, kuraterede detektioner og advarsler, som Detection Findings | [Google SecOps](/docs/integrations/google-secops) |
| Microsoft Sentinel | Hændelser, som Incident Findings | [Microsoft Sentinel](/docs/integrations/microsoft-sentinel) |
| Microsoft Defender XDR | Advarsler, som Detection Findings | [Microsoft Defender XDR](/docs/integrations/microsoft-defender-xdr) |
| CrowdStrike Falcon | Advarsler, som Detection Findings | [CrowdStrike Falcon](/docs/integrations/crowdstrike-falcon) |
| Splunk Enterprise Security | Notable events eller en hvilken som helst søgning, som Detection Findings | [Splunk Enterprise Security](/docs/integrations/splunk) |
| Elastic Security | Detektionsadvarsler, som Detection Findings | [Elastic Security](/docs/integrations/elastic-security) |
| AWS Security Hub | Findings, som Detection og Compliance Findings | [AWS Security Hub](/docs/integrations/aws-security-hub) |
| Okta System Log | Begivenheder om login, MFA, konti og politikker | [Okta System Log](/docs/integrations/okta) |
| Microsoft Entra ID | Logins, mappeændringer og risikoregistreringer, hvis du vælger det mislykkede baggrunds- og app-logins, og fra Microsoft 365-auditloggen videresendelse af mail, deling og phishingdomme | [Microsoft Entra ID](/docs/integrations/microsoft-entra-id) |
| Google Workspace | Logins, Googles egne fund, administratorændringer og app-adgang, og deling i Drev | [Google Workspace](/docs/integrations/google-workspace) |
| Cloudflare | Det, som dens firewall blokerede, udfordrede og loggede ved edge, som HTTP Activity | [Cloudflare](/docs/integrations/cloudflare) |
| CrowdSec | De advarsler, dens notifikationsplugin sender, som Detection Findings, og bandlysning af de adresser, du blokerer | [CrowdSec](/docs/integrations/crowdsec) |
| NeuVector | Container-runtime-advarsler og CVE-scanningsrapporter sendt via JSON-webhook samt karantæne af containere fra playbooks | [NeuVector](/docs/integrations/neuvector) |

- Produktets egne advarsler på eller over **Åbn sager fra** (**Høj og højere**, medmindre du vælger et andet niveau, eller **Aldrig**) åbner [sager](/docs/telemetry/security-cases), grupperet efter den bruger, vært eller adresse, de handler om.
- En forbindelse læser poster efter det tidspunkt, produktet oprettede dem, ikke efter tidspunktet for den aktivitet, de beskriver. En SIEM-regel, der kører hver time, opretter detektioner længe efter de begivenheder, den matchede, og de importeres alligevel.
- Den første hentning kigger 24 timer tilbage, så en ny forbindelse viser nylige poster med det samme.
- Der hentes aldrig fra en CrowdSec-forbindelse: CrowdSec sender hver advarsel, så snart den udløses, gennem den notifikation, som forbindelsens **Send advarsler** giver.
- **Test forbindelse** i forbindelsens række tjekker adgangen til produktet, og at OneUptimes egne workers kører, og importerer intet. **Kør nu** henter med det samme.

## Hvad en begivenhed indeholder

Hver begivenhed gemmes med typede felter og kildens payload:

| Gruppe | Felter |
| --- | --- |
| Klassificering | `categoryName`, `className`, `activityName`, `statusName`, med deres OCSF-ID'er (`categoryUid`, `classUid`) |
| Alvorlighed | `severityName`, en af Unknown, Informational, Low, Medium, High, Critical, Fatal eller Other, og `severityId` |
| Hvem gjorde det | `principalUser`, `principalHost`, `principalIp`, `principalProcess` |
| Hvad det ramte | `targetUser`, `targetHost`, `targetIp`, `targetPort`, `targetResource` |
| Processen | `processName`, `processPath` og `processCommandLine`: ved procesaktivitet den proces, der blev startet, åbnet, injiceret i eller afsluttet, ellers den proces, der handlede. `parentProcessName`, `parentProcessPath` og `parentProcessCommandLine`: den proces, der startede den |
| Kilde | `productName`, `vendorName`, `ruleId`, `ruleName`, `eventUid` |
| Indhold | `message`, `mitreTactics`, `mitreTechniques` og `observables`: hver bruger, vært, IP-adresse, domæne og hash fra begivenheden |
| Attributter | Hele kildens payload, fladet ud til nøgler med punktummer |

Hændelser, der blev gemt før OneUptime 14.0.84, lader procesfelterne stå tomme og nævner kun deres proces som `principalProcess`, den proces, der handlede. De udfyldes ikke bagefter: de beholder det, de blev gemt med, indtil deres opbevaring udløber.

### Hvilken adresse en begivenhed nævner

En begivenhed nævner kun den adresse, en anmodning kom fra, når anmodningens afsender ikke selv kunne have skrevet den. Den adresse er verificeret, og den bliver begivenhedens **Kilde-IP**: Detektionsregler tæller den, trusselsintelligens matcher den, og en sags **Responsplan** tilbyder at blokere den. Enhver anden adresse, en anmodning nævner, er kun angivet: Begivenheden beholder den som **Angivet IP**, og intet tæller eller blokerer den.

- Forbindelsens egen adresse er verificeret: `network.peer.address` i et serverspan, det første felt i en linje i en webservers adgangslog eller den klient, HAProxy skriver først i sine egne linjer. Ingen kan skrive den ind i en anmodning.
- Bag en proxy, du stoler på, er forbindelsens adresse proxyens, og klienten er den adresse, proxyen videresendte i `X-Forwarded-For`. Hver proxy tilføjer den adresse, den modtog forbindelsen fra, så OneUptime læser headeren fra højre og tager den første adresse, der ikke er en proxy, du stoler på. Det, en afsender skriver i headeren, havner til venstre for den og forbliver en påstand.
- En adresse, en anmodning nævner om sig selv, er kun angivet: `client.address`, som instrumenteringen udfylder fra venstre side af headeren, resten af `X-Forwarded-For` og `Forwarded`.

En angivet adresse blokeres aldrig fra en sag: Alle kan sende `X-Forwarded-For: 192.0.2.44`, og en blokering ville afskære den, der nu end har 192.0.2.44. En begivenhed med kun en angivet adresse har en **Responsplan**, der beder dig finde den rigtige i din load balancers eller firewalls logs.

En begivenhed, hvis klient en proxy, du stoler på, har videresendt, angiver, hvilke proxyer den kom igennem, som **Videresendt af**: i den rækkefølge, `X-Forwarded-For` angiver dem, med forbindelsens egen adresse sidst. De står i `oneuptime.request.forwarded_by`, og **Tjek en loglinje** fortæller, hvorfor hver af dem er betroet.

Registrér to ting på din apps serverspans, så dens adresser er verificerede: forbindelsens egen adresse, `network.peer.address`, som OpenTelemetrys HTTP-instrumenteringer sætter, og bag en proxy headeren `X-Forwarded-For`, som de registrerer som `http.request.header.x-forwarded-for`, når du angiver den i `OTEL_INSTRUMENTATION_HTTP_CAPTURE_HEADERS_SERVER_REQUEST`. En JSON-adgangslog læses på samme måde: Dens klientfelt, såsom `remote_addr`, er forbindelsens adresse, og dens felt `http_x_forwarded_for` er headeren.

#### Betroede proxyer

Sikkerhedshændelser tror på, hvad en proxy siger om, hvem dens klient var, når dens adresse er:

| Betroet | Hvorfor |
| --- | --- |
| Angivet under **Betroede proxyer** | Du har angivet den |
| I de offentliggjorte intervaller for en edge, du har forbundet, såsom [Cloudflare](/docs/integrations/cloudflare) | Så længe forbindelsen findes |
| En af dine egne application load balancere: dens offentlige adresser, en AWS-load balancers egne private adresser, en Azure Application Gateways undernet eller et proxy-only-undernet i Google Cloud, som kun dine Application Load Balancere forbinder fra | Medmindre du slår **Dine load balancere** fra |
| En af Googles front-ends bag din Google Cloud Application Load Balancer | Sammen med dine load balancere, medmindre en TCP- eller SSL-proxy-load-balancer, du har, også forbinder fra dem |
| Privat, loopback eller link-local, såsom `10.0.0.5` | Så længe **Private adresser** er slået til |

De adresser, som en af dine load balancere, der arbejder på TCP-niveau, forbinder fra, er aldrig betroede, selv hvis de er angivet: se [Proxyer, der arbejder på TCP-niveau](#proxyer-der-arbejder-på-tcp-niveau).

**Sikkerhedshændelser → Forbindelser → Yderligere indstillinger** rummer **Betroede proxyer**, listen du skriver, og **Betroet automatisk**, som viser resten og hvorfor. Angiv en proxy under **Betroede proxyer**, én adresse eller ét interval på hver linje, når intet andet stoler på den: et CDN, du ikke har forbundet, en load balancer, der når din app over internettet, en reverse proxy såsom nginx på en server med en offentlig adresse foran din app, eller, så længe **Private adresser** er slået fra, en HTTP-proxy i dit netværk, såsom din ingress. Indtil du gør det, tilskrives hvert angreb gennem den selve proxyen. Et interval, der er bredere end en proxys, såsom `0.0.0.0/0`, afvises: Det ville stole på alle adresser, så enhver kunne vælge den adresse, et angreb tilskrives. En Projektejer, Projektadministrator eller Sikkerhedsadministrator redigerer listen, og hver ændring står i projektets [auditlog](/docs/configuration/audit-logs).

Dine egne application load balancere er dem, dine [forbundne cloudkonti](/docs/telemetry/cloud-accounts) viser: AWS Application Load Balancers, AWS Classic Load Balancers, hvis listeners alle er HTTP eller HTTPS, Google Cloud Application Load Balancers og Azure Application Gateways. Hver føjer den klient, den videresender, til `X-Forwarded-For`, og hver er betroet ud fra de adresser, den når din app fra, så et angreb gennem den aldrig tilskrives load balanceren:

- Dens offentlige adresser. En load balancer i Google Cloud tilføjer sin egen adresse efter klientens, og en Application Gateway når en offentlig backend fra sin egen adresse.
- En AWS-load balancers egne private adresser, som den når din app fra: dens netværksgrænseflader i dens undernet. Intet andet i de undernet er betroet. OneUptime læser dem med `ec2:DescribeNetworkInterfaces`; hvis **Betroet automatisk** siger, at en load balancers private adresser ikke kunne læses, så kør opsætningskommandoen for din AWS-forbindelse igen. En load balancers nye adresser er betroede efter næste læsning af dens cloudkonto.
- En Azure Application Gateways undernet, som ikke kan rumme andet end application gateways, så længe hver gateway i det videresender HTTP. En gateway med en TCP- eller TLS-lytter sender det videre, som en klient skrev, så hverken dens undernet eller dens offentlige adresse er betroet.

**Dine load balancere** på **Betroet automatisk** viser dem, og en Projektejer, Projektadministrator eller Sikkerhedsadministrator kan slå det fra.

Bag en global ekstern Application Load Balancer i Google Cloud, eller en klassisk, kommer din apps forbindelser fra Googles front-ends, ikke fra load balancerens egen adresse. Så længe et forbundet Google Cloud-projekt har en, stoler Sikkerhedshændelser derfor også på front-endenes intervaller: `35.191.0.0/16`, `130.211.0.0/22` og `2600:2d00:1:1::/64`, som Googles [firewallregler for load balancing](https://cloud.google.com/load-balancing/docs/firewall-rules) angiver dem. **Dine load balancere** viser dem på listens sidste linje sammen med de load balancere, der bringer dem, og dens kontakt slår også dem fra. Ingen uden for Google forbinder fra disse intervaller, og at stole på dem lader aldrig nogen angive en klient: En anmodning gennem en andens load balancer slutter sin `X-Forwarded-For` med den load balancers adresse, som ikke er din, så begivenheden angiver den. Men Googles TCP- og SSL-proxy-load-balancere forbinder fra de samme intervaller og sender en anmodning videre, som klienten sendte den, så så længe en af dine findes, eller ikke alle load balancere kunne vises, er intervallerne ikke betroede, og linjen fortæller hvorfor. Hvis sådan en load balancer ligger i et Google Cloud-projekt, du ikke har forbundet, så forbind det, eller slå **Dine load balancere** fra. Ældre udgaver af denne dokumentation sagde, at du skulle angive `35.191.0.0/16` og `130.211.0.0/22` under **Betroede proxyer**: Så længe en TCP- eller SSL-proxy-load-balancer, du har, forbinder fra dem, er de ikke betroede, selv når de er angivet, og **Betroede proxyer** advarer om hvert af dine intervaller, der rummer dem. Du kan fjerne dem fra listen: **Dine load balancere** betror dem, når det er sikkert.

Intet andet af dit er automatisk betroet: ikke dine værter, Kubernetes-noder, sonder eller virtuelle maskiner, en NAT-gateway eller en Network, Gateway eller Azure load balancer. De videresender ingen, eller de sender en anmodning videre, som den kom, så det, der kører på dem, kunne angive en hvilken som helst klient: en anmodning, som en monitor sender med sine egne headere, en pod, en bærbar bag gatewayen. Hvis en af dem er din proxy, så tilføj den til **Betroede proxyer**. En Kubernetes-ingress er betroet som den load balancer, den er: En GKE-ingress er en Google Cloud Application Load Balancer, en AKS-ingress til Application Gateway en Application Gateway, og en EKS-ingress af klassen `alb` en AWS Application Load Balancer. En ingress-controller i dit cluster videresender fra en privat adresse, som er betroet, så længe **Private adresser** er slået til; så længe det er slået fra, skal du angive dens adresser.

En ændring af en hvilken som helst af disse træder i kraft inden for et minut, og en ny load balancer bliver betroet inden for fem.

#### Proxyer, der arbejder på TCP-niveau

En proxy, der arbejder på TCP-niveau, føjer intet til `X-Forwarded-For`: Den sender den header videre, som klienten skrev, og din app ser forbindelsen komme fra proxyen. Var den betroet, kunne en klient vælge, hvilken adresse et angreb tilskrives, og få en andens adresse blokeret. Eksempler er en AWS Network Load Balancer uden bevarelse af klient-IP, Google Clouds proxy Network Load Balancere, HAProxy i `mode tcp`, nginx' `stream`-modul og en Kubernetes-Service med `externalTrafficPolicy: Cluster`, som giver din ingress hver forbindelse fra en nodes adresse.

OneUptime finder dem, dine [forbundne cloudkonti](/docs/telemetry/cloud-accounts) viser, og betror aldrig de adresser, de forbinder fra, selv når **Betroede proxyer** angiver dem:

- En regional eller tværregional proxy Network Load Balancer i Google Cloud: proxy-only-undernettet for dens region og VPC-netværk, som alle load balancere dér deler, med dets IPv4-område og, når undernettet er dual-stack, dets IPv6-område. Så længe kun dine Application Load Balancere bruger et proxy-only-undernet, kan intet andet være i det, og det er betroet som deres.
- En global ekstern eller klassisk proxy Network Load Balancer i Google Cloud: Googles front-ends.
- En AWS Network Load Balancer, der ikke bevarer klientens egen adresse, fra dens egne adresser, én i hvert af dens undernet, så alt andet af dit i de undernet, der er en proxy, stadig er betroet: en med en målgruppe af instanser eller IP-adresser over TCP eller TLS, hvis bevarelse af klient-IP er slået fra (IP-mål har den slået fra, medmindre du slår den til); en dual-stack-load-balancer, som giver en IPv6-klient til IPv4-mål fra sin egen adresse; eller en, hvis målgrupper OneUptime ikke kunne læse. Så længe dens egne adresser ikke kan læses, er ingen af dens undernet betroet.
- En AWS Classic Load Balancer med en TCP- eller SSL-lytter, fra de undernet, den ligger i.
- En Azure Application Gateway med en TCP- eller TLS-lytter: dens undernet og dens offentlige adresse.

**Betroet automatisk** viser dem under **Ikke betroet, selv hvis angivet**, hver med grunden. Bag en af dem skal du holde klientens egen adresse på forbindelsen: Slå bevarelse af klient-IP til, eller sæt en Application Load Balancer foran. AWS-load-balancere læses sammen med dit cloudkontos inventar, så en ændring ses efter den næste læsning.

For en proxy, som OneUptime ikke kan se, skal du slå **Private adresser** fra på **Betroet automatisk**. Slået fra er en privat adresse kun betroet, når den er angivet under **Betroede proxyer** eller tilhører en af dine load balancere, så angiv først dine HTTP-proxyer i dit netværk: Indtil du gør det, tilskrives hvert angreb gennem en af dem selve proxyen. Et nyt projekt starter med **Private adresser** slået fra. Et projekt fra før det betror fortsat private adresser som hidtil: **Betroet automatisk** fortæller, hvad det risikerer, og det gør **Oversigt** i Sikkerhedshændelser også, én gang, til dem, der må ændre det, indtil det er slået fra, eller nogen skjuler meddelelsen. En Projektejer, Projektadministrator eller Sikkerhedsadministrator slår det om, og hver ændring står i projektets auditlog.

Uanset hvad du vælger, blokeres en adresse aldrig automatisk, når den kom gennem en privat adresse, der hverken er angivet eller tilhører en af dine load balancere: [automatisk reaktion](/docs/telemetry/security-automatic-response) overlader den til en person, og et playbooks trin **Blokér adresse** venter på godkendelse, også et, hvis godkendelse er slået fra, og nævner den proxy, den kom gennem. En sags **Responsplan** siger det ved siden af adressens blokering: hvilken proxy den kom gennem, hvorfor OneUptime ikke betror den proxy, og hvordan du angiver den. En person, der blokerer den derfra, afgør det selv. Står en privat HTTP-proxy, du har, foran, så angiv den under **Betroede proxyer**, og automatisk reaktion handler på det, den videresender.

#### Adgangslogs, der slutter med X-Forwarded-For

Bag en load balancer logger mange webservere den videresendte adresse sidst, som nginx' eget format `main` gør:

```nginx
log_format main '$remote_addr - $remote_user [$time_local] "$request" '
                '$status $body_bytes_sent "$http_referer" '
                '"$http_user_agent" "$http_x_forwarded_for"';
```

En linje siger aldrig, hvad dens felter er, så dens sidste felt læses først som `X-Forwarded-For`, når du slår **Logs slutter med X-Forwarded-For** til på **Adgangslogs** under **Yderligere indstillinger**, og da kun:

- når linjens første felt er en proxy, du stoler på: En linje fra en klient, der nåede din webserver direkte, er den klients;
- i formatet combined, med præcis ét felt i anførselstegn efter user agent og intet efter det;
- når det felt er `-` eller en liste af adresser, hvis sidste ikke har nogen port.

Lad det være slået fra, når dit format slutter med en anden header, der indeholder en adresse, såsom `X-Real-IP`, eller når din webserver skriver headere uden at escape deres anførselstegn, som `morgan` til Express gør: En anmodnings egen user agent kunne så tilføje et felt. En JSON-adgangslog behøver ingen kontakt, da dens felter har navne.

#### Dit eget logformat

Hvis dine webservere sætter `X-Forwarded-For` et andet sted end sidst, så angiv deres format: **Logformat** på **Adgangslogs** under **Yderligere indstillinger**. Indsæt dit `log_format` til nginx, som din `nginx.conf` skriver det, eller start fra et kendt format, nginx' `main` eller ingress-nginx' `upstreaminfo`. For eksempel et format, der efter headeren logger, hvor lang tid hver anmodning tog:

```nginx
log_format timed '$remote_addr - $remote_user [$time_local] "$request" '
                 '$status $body_bytes_sent "$http_referer" '
                 '"$http_user_agent" "$http_x_forwarded_for" $request_time';
```

Hver linje i dit format læses felt for felt: adressen, der forbandt sig, fra `$remote_addr`, og `X-Forwarded-For` fra `$http_x_forwarded_for`, hvor formatet end placerer den. Den læses som enhver `X-Forwarded-For`: kun når `$remote_addr` er en proxy, du stoler på, og fra højre. Intet andet felt tages nogensinde for nogen af dem, og en linje, der ikke er i dit format, læses som før, hvor **Logs slutter med X-Forwarded-For** afgør dens sidste felt.

- nginx escaper de anførselstegn, en klient sender, som `\x22`, så hvert anførselstegn i en linje er et af dit formats. En linje med flere anførselstegn end dit format, som en server, der ikke escaper dem, skriver (`escape=none`, `morgan` til Express), er ingen linje i dit format, og intet i den læses som en sådan.
- **Logformat** afviser et format, hvis `X-Forwarded-For` eller `$remote_addr` ikke kan skelnes fra felterne ved siden af, såsom en header uden anførselstegn mellem to felter, som en klient skriver, og beder dig sætte den i anførselstegn, som `"$http_x_forwarded_for"`.
- ingress-nginx' `upstreaminfo` logger ingen `X-Forwarded-For`, så hver linjes klient er dens `$remote_addr`. Står en Application Load Balancer eller en anden HTTP-proxy foran den, så tilføj `"$http_x_forwarded_for"` til din `log-format-upstream` for at læse den klient, den videresendte. Bag en Network Load Balancer, som sender den header videre, klienten skrev, skal du lade være.
- Når nginx selv sætter `$remote_addr` ud fra `X-Forwarded-For`, med sit realip-modul eller ingress-nginx' `use-forwarded-headers`, tror den på enhver, som `set_real_ip_from` eller `proxy-real-ip-cidr` angiver, og ingress-nginx' standard angiver alle. Log den adresse, der virkelig forbandt sig, `$realip_remote_addr`, ved siden af `$http_x_forwarded_for`: Sikkerhedshændelser læser så `$realip_remote_addr` som forbindelsen, `$remote_addr` kun som en påstand, og afgør det med dine betroede proxyer.

En Projektejer, Projektadministrator eller Sikkerhedsadministrator angiver det, og hver ændring står i projektets auditlog.

#### HAProxys egne logs

HAProxys linjer fra `option httplog` og `option httpslog` læses, som HAProxy skriver dem, også bag den syslog-header, som rsyslog tilføjer i `/var/log/haproxy.log`, og de behøver intet **Logformat**: Et format, du har angivet for dine webservere, lader dem være, som de er. Hver hændelse nævner klienten, hvad HAProxy svarede, og anmodningen, og gemmer frontend, backend og server i `haproxy.frontend_name`, `haproxy.backend_name` og `haproxy.server_name`.

- HAProxy skriver den adresse, der forbandt sig til den. Bag en load balancer skal HAProxy i stedet skrive klienten: Tag imod PROXY-protokollen fra load balanceren (`accept-proxy` på dens `bind`-linje), eller sæt klienten ud fra load balancerens `X-Forwarded-For` med `http-request set-src`, kun for load balancerens forbindelser. Intet, som en anmodning bærer, såsom en header HAProxy har opfanget, læses som klienten.
- Den størrelse, HAProxy logger, tæller headerne med, så et 200-svar på en fil med hemmeligheder, såsom `/.env`, siger intet om, hvad der blev sendt, og bliver ikke til en hændelse. Adgangsloggen fra webserveren bag HAProxy registrerer størrelsen på det, den sendte.

### Skjult af en rensningsregel

En IP-adresseregel, der sletter eller maskerer dine logs eller traces, skjuler den adresse, et angreb kom fra, før Sikkerhedsbegivenheder læser dem. Begivenheden gemmes alligevel, uden adresse, og overalt, hvor den ville navngive adressen, siger den, at en scrub-regel skjulte den:

- **Kilde-IP** i begivenhedens panel navngiver, når den kan, den regel, der skjulte adressen, som et link til **Scrub-regler** for logs eller traces. Filteret ved siden af viser hver begivenhed, hvis adresse en scrub-regel skjulte.
- **Mål-IP** siger det samme, når en regel skjulte, hvor en forbindelse gik hen: en firewalls destination, eller hvor data blev sendt hen. Filteret ved siden af viser hver begivenhed, hvis måladresse en scrub-regel skjulte.
- **Hvad der skete bagefter** siger, at forespørgslen kom fra en adresse, som en scrub-regel skjulte, og **Kampagner** samler sådanne forespørgsler i én række for sig.
- En sag, hvis begivenheder alle mistede deres adresse, siger det i sin **Responsplan**: I stedet for at blokere adressen beder den dig finde den i din load balancers eller firewalls logs og blokere den der, med **Åbn scrub-regler**.
- **Oversigt** navngiver den regel, der skjuler de adresser, Sikkerhedsbegivenheder læser, også med **Åbn scrub-regler**.

En regel, der hasher, gemmer adressen til Sikkerhedsbegivenheder, så begivenheden navngiver den, medmindre dens token er ældre end 30 dage eller blev lavet, før tokens havde en nøgle: se [Rens følsomme data](/docs/telemetry/drop-filters-and-scrub-rules#rens-følsomme-data). Søg efter `@oneuptime.request.client_address_hidden:scrub-rule` for at finde disse begivenheder. Det, reglen efterlod i adressens sted, såsom `[REDACTED]`, står i `oneuptime.request.client_address_scrubbed`. Søg efter `@oneuptime.target_address_hidden:scrub-rule` for en destination.

En detektionsregel, der tæller pr. adresse, bør tælle pr. `principalIp` eller `targetIp`, som navngiver adressen bag tokenet fra en regel, der hasher, sådan som regelbibliotekets regler gør. Et formats eget adressefelt, såsom `openstack.audit.initiator_address` eller `asa.src_ip`, indeholder kun en adresse, der stod i loggen, så det forbliver tomt, overalt hvor en scrub-regel skjulte en.

En regel, der sletter eller maskerer en bruger, skjuler den på samme måde: Hvor begivenheden ville navngive brugeren, siger **Kildebruger** eller **Målbruger**, at en scrub-regel skjulte den. Hvor Sikkerhedsbegivenheder læser en bruger, gemmer en regel, der hasher, brugeren til den: en requests `enduser.id` eller `user.id`, et AI-kalds bruger og en bruger, som en loglinje navngiver, såsom en cloud-auditlogs principal. Så begivenheden navngiver brugeren bag tokenet, en sag om brugeren navngiver kontoen, og en playbook kan handle på den som på enhver anden bruger. Det, reglen efterlod, står i `oneuptime.principal_user_hashed_as` eller `oneuptime.target_user_hashed_as`, så du kan finde brugeren i dine logs og traces, som kun indeholder tokenet. Et token, som der ikke er gemt nogen bruger for, såsom et, der blev lavet, før tokens havde en nøgle, forbliver begivenhedens bruger: Regler tæller det som én konto, og ingen playbook handler på det. En sag, hvis begivenheder alle fik deres bruger skjult, siger det i sin **Responsplan**: I stedet for at suspendere kontoen beder den dig finde den i din identitetsudbyders eller din egen apps logs, med **Åbn scrub-regler**.

Hændelsens panel siger det under den bruger, den nævner i **Kildebruger** og **Målbruger**: »Hashet i dine protokoller som …«, eller »Hashet i dine spor som …« for en bruger læst fra dine traces, hvor … er tokenet. Tokenet er et link, der søger efter det i dine logs eller traces, fra en dag før hændelsen til en dag efter, i det felt, brugeren blev læst fra: en loglinjes brødtekst eller en af dens attributter, eller en spans attribut, såsom `user.id` eller et AI-kalds bruger. Det felt står i `oneuptime.principal_user_hashed_field` eller `oneuptime.target_user_hashed_field`. En bruger, der er slettet efter anmodning, viser i stedet **Slettet efter anmodning**, og hændelsen viser vedkommendes token: se [Slet en person](#slet-en-person).

## Udforsk sikkerhedsbegivenheder

**Begivenheder** er en telemetrioversigt ligesom oversigterne for logs og traces: et diagram over vinduets begivenheder efter alvorlighed, en sidebjælke med facetter, listen og et panel med hvert felt og hver attribut i den begivenhed, du åbner. Vinduet, filtrene og søgningen ligger alle i URL'en, så en filtreret visning kan deles og overlever en genindlæsning.

### Søgning

Søgefeltet taler det samme sprog som de andre telemetrioversigter (se [Søgesyntaks](/docs/telemetry/search-syntax)):

| Syntaks | Betyder | Eksempel |
| --- | --- | --- |
| fritekst | Beskeden indeholder den | `failed logon` |
| `"quoted phrase"` | Hold ordene sammen | `"brute force"` |
| `<field>:<value>` | Et typet felt | `severity:Critical` |
| `@<attribute>:<value>` | En kildeattribut | `@threat.matched:true` |
| `-<filter>` | Ikke dette | `-severity:Informational` |
| `<field>:(a OR b)` | En hvilken som helst af disse værdier | `severity:(High OR Critical)` |
| `<field>:a*` | `*` er vilkårlig tekst, `?` ét tegn | `host:web-*` |
| `@<attribute>:*` | Attributten findes | `@threat.indicator_id:*` |
| `@<attribute>:~text` | Attributten indeholder teksten | `@finding_info.title:~ransom` |
| `<field>:%<watchlist>%` | Feltet står på en [overvågningsliste](#overvågningslister) | `user:%vip_users%` |

Et felt er enten et kort navn (`severity`, `class`, `category`, `activity`, `status`, `vendor`, `product`, `rule`, `user`, `host`, `ip`, `targetuser`, `targethost`, `targetip`, `processname`, `commandline`, `parentprocessname`, `observable`, `tactic`, `technique`, `requestoutcome`, `trace`, `session`) eller feltets eget navn, f.eks. `severityName` eller `principalHost`. Alle andre navne læses som en kildeattribut. `observable:<value>` finder hver begivenhed, der nævner en værdi, uanset hvilken side af aktiviteten den var på.

### Facetter

Sidebjælken tæller vinduets begivenheder efter **Kilde**, **Alvorlighed**, **Resultat af anmodning**, **Begivenhedsklasse**, **Kategori**, **Aktivitet**, **Status**, **Leverandør**, **Produkt**, **Detektionsregel**, **Kildebruger**, **Kildevært**, **Proces** og **Overordnet proces**. Klik på en værdi for kun at beholde dens begivenheder, eller på minusset ved siden af for at udelade dem. Klik igen for at fortryde. Diagrammet og hver optælling beskriver præcis begivenhederne på listen.

### Hvad der skete bagefter

En begivenhed læst fra en loglinje, der blev skrevet i en sporet forespørgsel, følges ind i den forespørgsel. Dens panel viser, hvor langt forespørgslen kom (**Afvist**, **Nåede appen**, **Fejlede** eller **Nåede databasen**), hvem der sendte den, og linker til dens trace, dens undtagelse, dens sessionsafspilning og selve loglinjen. En loglinje, en trace og en undtagelse, der er en del af et angreb, siger det også på deres egne sider.

### En følsom fil leveret af dit websted

En forespørgsel om en fil med hemmeligheder, såsom `/.env`, `/.git/config`, `/.aws/credentials` eller en kopi af `wp-config.php`, er et læk, når dit websted besvarede den med selve filen: Den, der spurgte, har nu filens adgangskoder, nøgler og tokens. En single-page-app besvarer hver sti, den ikke har, med sin egen side og status 200, så status 200 alene siger det aldrig. OneUptime læser, hvad svaret indeholdt:

- En type, der ikke er en webside, såsom `text/plain` eller `application/octet-stream`: selve filen.
- En webside, eller JSON for en fil, der ikke er JSON: dit websteds egen side.
- Intet i svaret: intet blev taget.
- En størrelse og ingen type, som en webservers adgangslog registrerer svaret: selve filen, når ingen anden sti fik den størrelse og dit websted svarer 404 for de stier, det ikke har, og dit websteds egen side, når den samme størrelse besvarede to forskellige stier. En forespørgsel uden noget ved siden af, såsom en scanners enlige `/.env`, bedømmes ud fra, hvad dit websted svarede det seneste døgn. Når intet afgør det, bliver forespørgslen ikke til en begivenhed.

En leveret fil får alvorligheden Kritisk, og regelbibliotekets regel **Sensitive file served** åbner en sag om den med trin til at fjerne filen og rotere det, den indeholder. Hver af disse forespørgsler tæller også med i **Scanning for sensitive files**, også dem fra en single-page-app. En administrationsside, dit websted leverer, såsom WordPress', er aldrig en af dem, og en `wp-config.php`, som WordPress kørte, er dit websteds egen side. Cloudflares firewallhændelser siger ikke, hvad din oprindelse sendte, så en forespørgsel, Cloudflare lod passere, tæller kun med i scanningen. En begivenheds panel viser, hvad dit websted sendte, under **Hvad der skete bagefter**. Et projekt, der slog de anbefalede regler til, før **Sensitive file served** var en af dem, og som kører alle de andre, fik den ved opgraderingen, og **Oversigt** siger det.

### Campaigns

**Kampagner** viser hver adresse, der sendte angrebsforespørgsler, som én række med angrebstyperne, værktøjerne og de forespørgsler, den sendte, og hvor mange der kom igennem. De adresser, hvis forespørgsler nåede din app, kommer først. En række, som din blokeringsliste allerede holder, siger, indtil hvornår den er blokeret eller udfordret, og nævner det interval eller netværk, der holder den.

For at blokere flere angribere på én gang skal du vælge deres rækker og trykke på **Blokér adresser**. Én dialog viser hver adresse, den blokerer, og hver adresse, den udelader, med årsagen: allerede blokeret, en af dine egne eller en beskyttet, en, som en logget ind bruger har brugt i de seneste 30 dage, eller en, som OneUptime ikke kunne kontrollere. Den blokerer i 24 timer, medmindre du vælger en anden varighed, eller udfordrer med **Udfordr i stedet**, og hver blokering kommer på din [blokeringsliste](/docs/telemetry/security-cases#blokeringsliste) som din.

**Gruppér efter netværk** samler adresserne fra ét netværk på én række: efter dets ASN, hvor hændelserne fra din [Cloudflare](/docs/integrations/cloudflare)-forbindelse nævner et, og ellers efter dets /24 for IPv4 eller dets /48 for IPv6. En ASN's række viser de intervaller, dens adresser sendte fra. **Udfordr dette netværk** siger, hvad det vil gøre, hvor og hvor længe, før det gør det: 24 timer, medmindre du vælger en anden varighed, og det næste trin på stigen for et netværk, der er blevet udfordret før. Cloudflare holder et interval i sin udfordringsliste og en ASN som en IP Access Rule, som alle planer har. **Vis anmodninger** på et netværks række åbner det, netværket sendte, i **Begivenheder**: for en ASN efter den ASN, dens Cloudflare-hændelser angiver, og for et interval som en søgning efter dets adresser, såsom `ip:203.0.113.*`, som du kan ændre.

- Et netværk, der rummer en adresse, som en logget ind bruger har brugt i de seneste 30 dage, eller en af dine egne, bliver aldrig udfordret, og dialogen nævner hvem eller hvad.
- Et interval, der er bredere end et /24 (et /48 for IPv6), og en hel ASN kræver en Sikkerhedsadministrator, en Projektadministrator eller en Projektejer. En ASN's række tilbyder også hvert af dens intervaller, som alle, der må blokere, kan udfordre.
- Når OneUptime ikke kan se, hvem der bruger et netværk, fordi det er en hel ASN, eller fordi en scrub-regel skjuler klienternes adresser, kan kun en Sikkerhedsadministrator, en Projektadministrator eller en Projektejer udfordre det, når de har markeret, at de ved det.
- Intet bliver blokeret eller udfordret, så længe Sikkerhedsbegivenheder er slået fra på serveren.

### Korrelér

**Korrelér** tegner begivenhederne omkring en vært, en bruger eller en IP-adresse: deres begivenhedsklasser omkring det, du søgte efter, markeret med deres værste alvorlighed, og de andre værdier fra de samme begivenheder på den ydre ring. Klik på en klasse for at vise dens begivenheder, eller på en værdi for at korrelere på den næste gang. Hver observable i en begivenheds panel under **Begivenheder** åbner **Korrelér** på den.

## Hunts

En hunt er en søgning i dine sikkerhedsbegivenheder, gemt med et navn: søgefeltets tekst, sidebjælkens filtre og hvor langt tilbage den ser. Åbn den igen med ét klik, kør den efter en tidsplan, der giver personer besked, når den finder noget, og gem de begivenheder, den finder, på en sag.

### Gem en søgning som en hunt

Søg og filtrér under **Begivenheder**, indtil listen viser det, du leder efter, åbn derefter **Hunts** på værktøjslinjen, og vælg **Gem som hunt**. Giv den et navn, vælg, om den kører efter en tidsplan, og dens side åbnes. **Begivenheder → Hunts** viser projektets hunts, hver med sin søgning, hvor ofte den kører, hvem den giver besked, og hvad dens seneste kørsel fandt; **Opret Hunt** tager der søgningen, som du ville skrive den under **Begivenheder**. Et projekt gemmer op til 200 hunts. En søgning kan læse en [overvågningsliste](#overvågningslister), som `user:%vip_users%` gør, og en hunt, der læser en liste, projektet ikke har, afvises, når du gemmer den.

En hunts side er dens søgning, åbnet i begivenhedsoversigten. Ændr søgningen eller filtrene der, så tilbyder huntens overskrift **Gem ændringer** og **Kassér ændringer**. **Rediger** ændrer dens navn, dens søgning, hvor langt tilbage den ser, dens tidsplan og hvem den giver besked, og **Slet hunt** findes i dens menu. Fra Sikkerhedsmedlem og op kan man gemme, ændre og slette hunts, og en Sikkerhedsseer kan åbne dem.

En hunt, der er gemt med filtre fra sidepanelet under Begivenheder, viser dem i **Rediger** under **Filtre**, som Begivenheder tegner dem, hvert med et x til at fjerne det. Tilføj filtre på huntens side, fra sidepanelet.

### Start fra Huntbiblioteket

**Begivenheder → Huntbibliotek** viser færdige hunts til det, sikkerhedsteams oftest leder efter, såsom mislykkede logins, kodet PowerShell, AWS-rodkontoen og shells åbnet i Kubernetes-pods. Hver viser, hvad den finder, dens søgning, som du ville skrive den under **Begivenheder**, og om de begivenheder, den læser, kommer, som **Regelbibliotek** gør det for sine regler. Indsnævr dem efter **Huntkategori**, **Data** og **Status**, eller søg i dem.

**Prøv det** åbner søgningen under **Begivenheder** over huntens tidsvindue og gemmer intet. **Tilføj** gemmer den med det samme som en af projektets hunts, navngivet og beskrevet på dit sprog og uden tidsplan, som enhver ny hunt. Derefter står der **Tilføjet**, og **Åbn** åbner den, hvor du kan give den en tidsplan.

### Kør en hunt efter en tidsplan

| Tidsplan | Kører |
| --- | --- |
| **Ikke planlagt** | Kun når du åbner den |
| **Hver time**, **Hver 6. time**, **Hver dag**, **Hver uge** | Af sig selv, så ofte |

En planlagt hunt giver de personer og teams besked, som du vælger under **Underret**: mindst én og højst 50 i alt. Hver kørsel:

- læser de begivenheder, der kom ind efter kørslen før, op til for to minutter siden, uanset hvornår de skete, så hver begivenhed gennemsøges én gang, også en, der kommer sent. Den første kørsel læser fra det øjeblik, tidsplanen blev sat, eller søgningen sidst blev ændret, og efter et nedbrud indhenter en kørsel højst en dag mere end sit interval. En begivenhed, der kommer mere end en dag efter, den skete, gemmes og kan søges, men ingen kørsel tæller den.
- tæller de begivenheder, dens søgning finder der, præcis som **Begivenheder** ville vise dem, og læser kun det, som den person, den kører som, må læse.
- giver, når den finder begivenheder, de personer besked, som hunten nævner, og medlemmerne af de teams, den nævner, der må læse hunts og sikkerhedsbegivenheder.

En kørsel åbner ingen sag og udløser ingen advarsel: skriv det, der skal åbne sager, som en [detektionsregel](#detektionsregler). En kørsel, hvis søgning tager for lang tid, eller som ikke kan læse begivenhederne, siger hvorfor på hunten og prøves igen inden for en time, fra hvor den stoppede.

En planlagt hunt kører som den person, der sidst satte dens tidsplan, ændrede dens søgning eller gemte den med **Rediger**. En API-nøgle kan ikke sætte en tidsplan. Når den person forlader projektet eller ikke længere må læse sikkerhedsbegivenheder, siger hunten det: åbn **Rediger**, og gem den for at køre den som dig.

### Kørselshistorik

Hver planlagt kørsel gemmes i 90 dage. **Kørselshistorik**, for enden af linjen, der siger, hvad en hunts kørsler fandt, viser dem med den nyeste først: hvornår hver kørte, og hvornår de begivenheder, den søgte i, kom ind, derefter hvor mange den fandt, med **Vis dem** til at åbne netop de begivenheder på huntens side; at den intet fandt; eller hvorfor den ikke kunne køre. Den, der kan åbne en hunt, kan læse dens kørsler.

### Hvem der får besked

Notifikationen **En hunt fandt sikkerhedsbegivenheder** nævner hunten og dens søgning, hvor mange begivenheder dens kørsel fandt, og hvornår de kom ind, i din tidszone og i det tidsformat, du valgte i [din profil](/docs/introduction/your-account#rediger-dine-oplysninger), og linker til huntens side på netop de begivenheder: filteret **Kommet ind** over dagen før dem, som du kan fjerne for at se alt andet fra den tid; ingen af begivenhedernes egne ord står i den. Alle får den på e-mail og push og vælger dens kanaler under **Brugerindstillinger → Notifikationsindstillinger**. Ligesom andre rutinemails kan den holdes tilbage i en [e-mailsamling](/docs/emails/notification-rollup).

For at slå det op, hunts finder, i Slack, Microsoft Teams, Mattermost eller Matrix tilføjer du en regel til **Regler for hunts** under **Produkter → Sikkerhedshændelser → Arbejdsområde → Slack** (eller **Microsoft Teams**, **Mattermost** eller **Matrix**), under de regler, der slår [sikkerhedssager](/docs/telemetry/security-cases#slå-op-i-slack-microsoft-teams-mattermost-og-matrix-kanaler) op. En regel angiver de kanaler, der skal slås op i (og i Microsoft Teams chattene), og, hvis du vil, de hunts, den gælder for, efter **Huntens navn**: et navn, der er din tekst, indeholder den, begynder eller slutter med den. Hver gang en planlagt kørsel finder begivenheder, slår den hunten op, dens søgning, hvor mange begivenheder og hvornår, med et link til dem, og ingen af en begivenheds egne ord. En huntregel oprettes af en rolle, der må oprette sikkerheds-playbooks, såsom Projektejer, Projektadministrator eller Sikkerhedsadministrator.

### Gem begivenheder på en sag

Vælg begivenheder under **Begivenheder** eller på en hunts side, og vælg **Massehandlinger → Føj til sag**, eller åbn én begivenhed, og vælg **Føj til sag**. Vælg en åben sag efter nummer eller titel. Op til 100 begivenheder ad gangen.

OneUptime læser hver begivenhed igen som dig og gemmer den, som den var, på sagens side **Beviser**, så sagen stadig viser den, når begivenhedens opbevaringstid er udløbet. En begivenhed, du ikke må læse, gemmes ikke, og en, som sagen allerede gemmer, forbliver, som den er. En begivenhed fundet via en hunt nævner hunten, og **Vis begivenhed** åbner den, som den blev gemt.

Hunts har den samme REST API som resten af OneUptime, under `/security-hunt`, og `POST /security-case-evidence/add-events` gemmer begivenheder på en sag. En hunts kørsler læses under `/security-hunt-run`. Se [API-reference](/docs/api-reference/api-reference).

## Detektionsregler

En detektionsregel er en [Sigma](https://sigmahq.io/)-regel, et åbent YAML-format til at beskrive mistænkelig aktivitet, som OneUptime kører efter en tidsplan mod dine begivenheder eller på hver begivenhed, så snart den ankommer. Når den matcher, åbner den en [sag](/docs/telemetry/security-cases) eller føjer matchet til en åben sag, åbner en advarsel, eventuelt en hændelse, og skriver et Detection Finding tilbage i begivenhederne. **Regelbibliotek** har færdige regler at starte fra.

```mermaid title="Sådan udløses en detektionsregel"
flowchart TB
    tick["Hvert minut: regler,<br/>hvis interval er nået"] --> query["Begivenheder siden<br/>regelens sidste kørsel"]
    query --> count["Talt pr. værdi af<br/>Group By Field"]
    count --> check{"Når optællingen<br/>Match Count Threshold?"}
    check -->|"Ja"| fire["En sag, en advarsel,<br/>en eventuel hændelse<br/>og et Detection Finding"]
    check -->|"Nej"| wait["Intet, indtil<br/>næste kørsel"]
```

### Opret en regel

:::steps
1. Åbn **Produkter → Sikkerhedshændelser → Detektioner → Detektionsregler**, og klik på **Opret Detektionsregel**.
2. Indsæt regelens YAML i **Sigma-regel (YAML)** under **Sigma-regel**. Den fortolkes, når du gemmer, så en fejl vises i formularen.
3. **Navn** udfyldes med regelens `title`: skriv ovenpå for at kalde reglen noget andet. En ny regel kører; **Aktiveret** står i dens redigeringsformular.
4. Lad **Åbn en sag ved match** være slået til under **Ved match** for at samle regelens match i sager efter den værdi, reglen grupperer efter.
5. Vælg under **Advarsler og hændelser**, hvad et match ellers udløser: **Opret en advarsel** (standard), **Erklær en hændelse**, **Begge** eller **Ingen af dem**, med en valgfri **Advarselsalvor** eller **Hændelsesalvor**.
6. **Flere felter** rummer **Beskrivelse**, **Skriv Detection Finding ved match** (til), **Kør i realtid** (fra), hvordan match tælles, og **Responstrin**: hvad der skal gøres, når reglen åbner en sag, hvert trin under den del af sagens Responsplan, du vælger, højst 10. Træk et trin i dets greb, eller brug **Flyt op** og **Flyt ned**: sagens plan viser hver dels trin i den rækkefølge, du giver dem. Se [Evalueringsindstillinger](#evalueringsindstillinger).
:::

En første regel, der matcher mislykkede logins uden for `10.x.x.x`:

```yaml title="failed-logon-burst.yml"
title: Failed logon burst
description: Repeated authentication failures from one source.
level: high
tags:
  - attack.t1110
  - attack.ta0006
detection:
  selection:
    className: Authentication
    statusName: Failure
  filter_internal:
    principalIp|startswith: '10.'
  condition: selection and not filter_internal
```

### Hvad en regel kan udtrykke

OneUptime kører den boolske kerne af Sigma:

- Selektioner er feltkort (hvert felt skal matche; en liste af værdier matcher en hvilken som helst af dem) eller nøgleordslister, der matcher hvor som helst i beskeden.
- Betingelser kombinerer selektioner med `and`, `or`, `not` og parenteser eller med `1 of selection_*`, `all of selection_*`, `any of them` og `all of them`.
- Feltmodifikatorer: `contains`, `startswith`, `endswith`, `all`, `re`, `cased`, `gt`, `gte`, `lt`, `lte`, `cidr`, `exists`, `windash` og `expand`, som læser en [overvågningsliste](#overvågningslister). Tekst sammenlignes uden hensyn til store og små bogstaver, medmindre du tilføjer `cased`. Et felt med flere værdier, som `observables`, matcher, når en af dem gør det.
- Et felt er et typet felt (`principalUser`), en almindelig Sigma-stavemåde af et (`CommandLine`, `src_ip`, `Hostname`) eller en hvilken som helst attributnøgle, stavet som i begivenheden (`threat.matched`).
- `Image` og `CommandLine` læser den proces, som begivenheden handler om, ved en processtart den, der startede (`processPath`, `processCommandLine`), og `ParentImage` og `ParentCommandLine` den proces, der startede den (`parentProcessPath`, `parentProcessCommandLine`). `principalProcess` er den proces, der handlede, hvilket ved en processtart er den overordnede.
- `level` angiver alvorligheden: `informational`, `low`, `medium`, `high` eller `critical`, og `medium`, når den mangler. ATT&CK-ID'er i `tags` (`attack.t1110`, `attack.ta0006`) udfylder fundets MITRE-felter.

Aggregeringer som `| count() by principalIp > 5` afvises, når du gemmer: brug i stedet en [korrelationsregel](#korrelationsregler) eller **Grupperingsfelt** og **Grænse for antal match**. `logsource` er kun informativ og indsnævrer intet: læg det filter i en selektion, f.eks. `className: Authentication`. En `timeframe` ignoreres, fordi regelens interval bestemmer dens vindue.

### Korrelationsregler

En [Sigma-korrelation](https://sigmahq.io/docs/meta/correlations.html) udløses af flere hændelser sammen i stedet for én. Indsæt den i **Sigma-regel (YAML)** sammen med de regler, den læser, som YAML-dokumenter adskilt af `---`, eller navngiv regler, projektet allerede har, med deres Sigma-`name` eller -`id`. **Regelbibliotek** har færdige, f.eks. mislykkede logins efterfulgt af et vellykket.

| Type | Udløses, når | Vises som |
| --- | --- | --- |
| `event_count` | Én gruppe når et antal hændelser inden for `timespan` | Antal hændelser |
| `value_count` | Én gruppe viser et antal forskellige værdier af et felt inden for `timespan` | Forskellige værdier |
| `temporal` | Hver regel matcher for den samme gruppe inden for `timespan`, i vilkårlig rækkefølge | Hændelser sammen |
| `temporal_ordered` | Reglerne matcher i deres rækkefølge for den samme gruppe inden for `timespan` | Sequence |
| `new_value` | En gruppe viser en værdi af et felt, den ikke har vist inden for `timespan` | First seen |

```yaml title="failed-then-success.yml"
title: Failed sign-ins, then a success from the same address
level: high
correlation:
  type: temporal_ordered
  rules:
    - failed_sign_ins
    - successful_sign_in
  group-by:
    - principalIp
  timespan: 10m
---
title: Five failed sign-ins
name: failed_sign_ins
correlation:
  type: event_count
  rules:
    - failed_sign_in
  group-by:
    - principalIp
  timespan: 10m
  condition:
    gte: 5
---
title: Failed sign-in
name: failed_sign_in
detection:
  selection:
    className: Authentication
    statusName: Failure
  condition: selection
---
title: Successful sign-in
name: successful_sign_in
detection:
  selection:
    className: Authentication
    statusName: Success
  condition: selection
```

- En gruppe er værdien af felterne i `group-by`, f.eks. én adresse. Optællinger er rullende: et udbrud, som to kørsler deler, tælles stadig helt inden for sit `timespan`, som højst er 24 timer.
- `new_value` er OneUptimes egen type, da Sigma ikke har nogen korrelation for "set første gang": den sammenligner med op til 30 dages historik. `value_sum`, `value_avg`, `value_percentile` og `value_median` afvises, når du gemmer.
- Kolonnen **Type** i **Detektionsregler** angiver hver regels slags, og formularen siger i én sætning, hvad reglen leder efter.

### Evalueringsindstillinger

| Felt | Hvad det gør |
| --- | --- |
| **Evalueringsinterval (minutter)** | Hvor ofte reglen kører: hele minutter, 1 til 1440. Formularen for en ny regel starter på 5. I realtid længden af de vinduer, en tællende regel læser. |
| **Kør i realtid** | Slået fra på en ny regel. Slået til tjekker reglen hver begivenhed, når den ankommer, i stedet for ved hvert interval; se [Realtidsregler](#realtidsregler). |
| **Grupperingsfelt** | Valgfrit. Match, der deler dette felts værdi, f.eks. `principalHost`, tælles, advares og dedupliceres samlet: én advarsel pr. vært i stedet for hundredvis. |
| **Felt til unik optælling** | Valgfrit. Tæl de forskellige værdier af dette felt i stedet for de matchende begivenheder. Tomme værdier tælles ikke. |
| **Grænse for antal match** | En gruppe udløses kun, når dens optælling når dette tal inden for ét vindue af reglens interval: 1 til 1000000, og 1 udløses ved ethvert match. |

Group By og Distinct Count tager de samme feltnavne som reglen. Med dem siger tærsklen "så mange, fra den samme ting, i ét vindue", uden en monitor ovenpå:

| Mål | Group By Field | Distinct Count Field | Tærskel |
| --- | --- | --- | --- |
| Advar ved ethvert match | Tom | Tom | 1 |
| Én advarsel pr. vært | `principalHost` | Tom | 1 |
| Brute force: 5 mislykkede logins fra én IP | `principalIp` | Tom | 5 |
| Password spraying: én IP, der fejler mod 5 forskellige konti | `principalIp` | `principalUser` | 5 |
| Portscanning: én IP, der rammer 20 forskellige porte | `principalIp` | `targetPort` | 20 |

En regel med et **Grupperingsfelt**, der kræver mere end én begivenhed i en gruppe, gennem en tærskel over 1 eller et **Felt til unik optælling**, udelader de begivenheder, der ikke har nogen værdi for dens felt: Talt med ville de alle lægges sammen som én værdi, hvert mislykket login uden adresse som én IP-adresse. En regel, der udløses ved hver begivenhed, bliver ved med at udløses for dem. **Detektionsregler** viser under en regels navn, hvor mange af det seneste døgns matchende begivenheder den ikke kunne tælle, og linjen åbner hvorfor: hvor mange der ikke havde nogen værdi, og hvor mange af dem en scrub-regel skjulte, med **Åbn scrub-regler**. En regel, der ikke kunne tælle noget af det, den matchede, kan ikke udløses, og dens **Status** siger **Kræver opmærksomhed**. **Kør på tidligere hændelser** siger det samme for den periode, den læser.

### Hvornår en regel kører

OneUptime tjekker hvert minut for aktiverede regler, hvis interval er gået siden deres sidste kørsel. Hver kørsel læser de begivenheder, der er nået frem til OneUptime mellem den forrige kørsel og for to minutter siden, uanset hvornår de skete, og går så videre. De to minutter giver plads til begivenheder, der stadig er ved at blive skrevet:

- En tællende regel og en korrelation tæller i vinduer så lange som intervallet, i forlængelse af hinanden efter uret: med et interval på 10 minutter falder fejl kl. 09:58 og 10:01 i forskellige vinduer og tælles hver for sig, så hold en margin, når du vælger en tærskel.
- Efter et hul, f.eks. et worker-nedbrud eller en regel, der er slået til igen, dækker den næste kørsel hele hullet, op til de seneste 24 timer.
- Mens begivenheder, der er ankommet, venter på at blive gemt, for eksempel mens ClickHouse ikke tager imod nye data, læser reglerne kun det, der ankom før den ældste af dem, og fortsætter derfra, når den er gemt, så ingen overses. De venter op til en time på en server, der er bagud, mens en anden gemmer, og op til et døgn, mens ingen gør. Derefter fortsætter de, og reglens **Seneste fejl** fortæller i et døgn, hvilket tidsrum der ikke blev læst helt. Tjek mod trusselsdata, hunts, videresendelse og tjek af dine logs, traces og netværksflows venter på samme måde.
- En kørsel, der mislykkes, f.eks. en, der tager for lang tid eller ikke kan skrive en sag, en advarsel eller en hændelse, lader reglen blive, hvor den var: dens **Status** siger **Kørsel mislykkedes**, og den prøves igen ved næste interval, eller inden for en time, hvis dens interval er længere. Den kørsel, der lykkes, læser alt, hvad der er kommet ind siden den seneste, der lykkedes, uanset hvor længe siden, én dag ad gangen. Hvert match åbner sin sag, advarsel og hændelse én gang, uanset hvor ofte kørslen gøres igen. Det, der stadig ikke kan skrives efter tre kørsler eller flere, opgives, så reglen går videre, og dens **Seneste fejl** siger i et døgn, hvad der mangler.
- En begivenhed, der ankommer for sent, læses alligevel én gang af den næste kørsel og tælles i det vindue, den skete i: en gruppe udløses, når dens vindue når optællingen, og højst én gang pr. vindue. En begivenhed, der ankommer mere end et døgn efter, at den skete, gemmes og kan søges, men reglens kørsler læser den ikke; **Kør på tidligere hændelser** gør. Det er med vilje, så en indlæsning af historik ikke åbner advarsler om fortiden: når nogen er kommet så sent inden for de seneste 7 dage, siger en meddelelse over reglerne hvor mange, fra hvilke kilder og hvornår de skete, og åbner **Kør på tidligere hændelser** over den tid.
- Hver gruppe, der når tærsklen, bliver et Detection Finding, op til 10.000 pr. kørsel. Advarsler, hændelser og sager åbnes for de 100 med de højeste optællinger; resten deler én sag om reglen, og reglens **Seneste fejl** fortæller, hvor mange grupper der matchede.

### Realtidsregler

Enhver regel undtagen en med modifikatoren `re` kan køre i realtid i stedet for efter sit interval: Slå **Kør i realtid** til under **Flere felter** i trinnet **Ved match**. Hver begivenhed, OneUptime modtager, fra enhver kilde, tjekkes så mod reglen, når den ankommer:

- En regel, der udløses af én begivenhed, med en **Grænse for antal match** på 1 og uden **Felt til unik optælling**, åbner sin sag, sin advarsel og sit fund inden for sekunder ved hvert match og har intet interval.
- En tællende regel og en korrelation tæller i de vinduer, deres tidsplan læser: i forlængelse af hinanden efter uret, hvert så langt som **Evalueringsinterval (minutter)**. En gruppe udløses i det øjeblik, dens vindue når optællingen, også når begivenheden, der gør det, ankommer for sent, og højst én gang pr. vindue, så et udbrud, der fortsætter, udløses igen i det næste. En korrelations `timespan` ruller stadig hen over vinduerne.
- Et projekt kører højst 50 regler i realtid, da hver begivenhed tjekkes mod hver enkelt.
- I **Detektionsregler** viser en realtidsregels **Status** **Realtid**, og det gør dens intervalkolonne også, efter intervallet for en tællende regel. Et tjek, der mislykkes eller ikke kan skrive det, det matchede, vises under **Seneste fejl**, ligesom for en kørsel, og prøves igen i omkring 40 minutter.
- Når den slås til, læser reglen først, hvad der er ankommet siden dens seneste kørsel, så intet falder mellem tidsplanen og realtid. Når den slås fra, går den tilbage til sit interval, fra to minutter før.
- Deaktiveret og aktiveret igen læser en realtidsregel først den tid, den var slået fra, op til de seneste 24 timer, som en planlagt regel gør.
- Undtagelser og overvågningslister gælder for den som for enhver regel, og **Kør på tidligere hændelser** læser den som enhver anden.

### Alvorlighed

En regels `level` er alvorligheden af dens fund: `informational`, `low`, `medium`, `high` og `critical` bliver til Informational, Low, Medium, High og Critical. Dens advarsler og hændelser får en af dit projekts alvorligheder i denne rækkefølge:

1. Regelens **Advarselsalvor** (eller **Hændelsesalvor**), når den er angivet.
2. Din alvorlighed, der er opkaldt efter niveauet, f.eks. High, uanset store og små bogstaver.
3. Efter rang: regler med `critical` og `high` får din mest alvorlige alvorlighed, de andre din mindst alvorlige.

> [!TIP]
> Opkald dine advarselsalvorligheder efter Sigma-niveauerne (Critical, High, Medium, Low, Informational), så lander hver regel på den rigtige uden en indstilling pr. regel.

### Advarsler og fund

Hver gruppe, der udløses, åbner en advarsel med titlen `[Detection] <rule name> — <group value>`, eller `[Detection] <rule name>` for en regel uden Group By Field. Så længe den er åben, åbner flere match for den gruppe ikke en ny. En regel ser kun match og kan ikke se, at et angreb er stoppet, så dens advarsler forbliver åbne, indtil nogen løser dem.

Et Detection Finding er en sikkerhedsbegivenhed af klassen `Detection Finding` (OCSF-klasse 2004) fra produktet `OneUptime Detections`, med regelens MITRE-tags, gruppeværdien først i `observables` og disse attributter:

| Attribut | Værdi |
| --- | --- |
| `oneuptime.detection.rule_id` | ID'et på den regel, der blev udløst |
| `oneuptime.detection.rule_name` | Regelens navn |
| `oneuptime.detection.match_count` | Hvor mange begivenheder der ligger bag fundet |
| `oneuptime.detection.distinct_count` | Hvor mange forskellige værdier der ligger bag det, for en regel med et Distinct Count Field |
| `oneuptime.detection.group_value` | Gruppens værdi, for en regel med et Group By Field |
| `oneuptime.detection.sigma_id` | Sigma-regelens egen `id` |

Fund er almindelige begivenheder: søg efter dem under **Begivenheder**, og pivotér på dem i **Korrelér**. For at afprøve en ny regel i stilhed slår du alle handlinger undtagen fundet fra, indtil du stoler på den.

### Undtagelser

En undtagelse er noget, en regel springer over, fordi du forventer det, som en sårbarhedsscanner, et natligt backupjob eller en planlagt penetrationstest. Den gør reglen stille for netop den ene ting uden at slå den fra, og reglens andre match udløser stadig. Alle undtagelser står under **Produkter → Sikkerhedshændelser → Detektioner → Regelundtagelser**: tilføj en der med **Tilføj Regelundtagelse**, med **Tilføj undtagelse** i en regels række, eller med **Tilføj undtagelse** i en detektions række på en sag, som starter med detektionens regel og det, den udløste for.

| Det, reglen springer over | Hvad den matcher |
| --- | --- |
| **En entitet** | En bruger, vært eller IP-adresse, hvor som helst en hændelse nævner den: som den, der handlede (`principalUser`, `principalHost`, `principalIp`), som den, der blev handlet på (`targetUser`, `targetHost`, `targetIp`), eller blandt dens `observables` |
| **En værdi** | Ét felts værdi, med feltet navngivet, som en regel navngiver det: `processName`, `principalUser` eller en attributnøgle som `http.user_agent` |
| **Et tidsvindue** | Alle hændelser fra **Begynder den** til **Slutter den**, højst 30 dage fra hinanden |

- Værdier matcher uanset store og små bogstaver, og `*` står for en vilkårlig række tegn: `svc-*` springer alle tjenestekonti over, og `*.lab.example.com` alle værter i et domæne. En IP-adresse kan være et interval, som `10.20.0.0/16`. En værdi, der kun er `*`, afvises: slå en regel fra for at stoppe den.
- Hændelser fra OneUptimes egen revisionslog navngiver en projekt-API-nøgle i `principalUser` som `api-key:` efterfulgt af dens ID, så to nøgler med samme navn er to aktører, og ingen playbook tilbyder en nøgle som en bruger, der kan suspenderes. Nøglens navn står stadig i hændelsens besked og i `audit.api_key_name`. En undtagelse for en nøgles navn, som bruger eller som værdi af `principalUser`, springer stadig alle nøgler med det navn over, og en undtagelse for `api-key:` efterfulgt af nøglens ID springer kun den nøgle over.
- Hver undtagelse siger hvorfor i sin **Årsag**, som alle, der læser listen, ser, og gemmer, hvem der tilføjede den og hvornår. En entitet eller en værdi kan have en dato i **Udløber den**, hvorefter reglen ser den igen; et tidsvindue slutter af sig selv.
- **Status** siger, hvor hver enkelt står: **Aktiv**, **Kommende** for et vindue, der ikke er begyndt, **Udløbet** eller **Afsluttet**. Under en regels navn i **Detektionsregler** tæller en linje dens aktive undtagelser, og **Vis undtagelser** i reglens række åbner listen filtreret på den.
- Oversprungne hændelser udelades, før reglen tæller noget, så de tæller aldrig med i dens **Grænse for antal match** og åbner ingen sag, advarsel, hændelse eller fund. Undtagelser gælder for hver kørsel af reglen, korrelationer med, og for **Kør på tidligere hændelser**, men aldrig for et testangreb, der tjekker, at hændelser kommer igennem.
- En regel har højst 100 undtagelser. Den, der må redigere detektionsregler, tilføjer, ændrer og fjerner dem, alle Security-roller kan læse dem, og hver ændring gemmes i projektets revisionslog.

### Overvågningslister

En overvågningsliste er en liste, dit team vedligeholder én gang, og som enhver regel kan læse, som VIP-brugere, kritiske værter, kendte ondsindede filhashes eller de adresser, administratorer må logge ind fra. Alle lister ligger under **Produkter → Sikkerhedshændelser → Detektioner → Overvågningslister**: Opret en der med **Opret Overvågningsliste**, som spørger om dens navn og hvad den indeholder, eller tilføj en almindelig fra **Start med en almindelig liste**. En listes side viser dens værdier, og **Brug denne liste** giver en selektion, der læser listen, til at kopiere ind i en regel, og den søgning, der læser den under **Begivenheder** eller i en hunt.

En regel læser en liste med `expand` og listens navn mellem to `%`-tegn. Denne regel udløser, når en administrator logger ind fra en adresse, der ikke er på den tilladte liste:

```yaml title="admin-sign-in-from-outside.yml"
title: Admin sign-in from outside the allowed addresses
detection:
  admin_sign_in:
    className: Authentication
    principalUser|expand: '%admins%'
  allowed:
    principalIp|expand: '%admin_addresses%'
  condition: admin_sign_in and not allowed
level: high
```

- En liste indeholder brugere, værter, IP-adresser, filhashes, domæner, URL'er, processer eller andre værdier, valgt når den oprettes. En værdi matcher uanset store og små bogstaver, og `*` står for en vilkårlig række tegn: `svc-*` matcher alle tjenestekonti. En liste med IP-adresser tager også intervaller som `10.20.0.0/16`, og en liste med filhashes MD5-, SHA-1-, SHA-256- og SHA-512-hashes.
- Tilføj værdier én ad gangen med **Tilføj Værdi**, eller mange på én gang med **Importér værdier**: indsæt dem, eller vælg en `.txt`- eller `.csv`-fil, én værdi pr. linje, med en valgfri note efter et komma. **Føj til listen** beholder de værdier, der allerede er på den, og **Erstat listen** fjerner dem, importen ikke har.
- En værdi kan have en **Udløber den**: Derefter læser ingen regel, monitor, hunt eller søgning den, og OneUptime fjerner den fra listen inden for et minut. Står feltet tomt, bliver værdien, til nogen fjerner den.
- **Eksportér værdier** henter en listes værdier som en CSV-fil med kolonnerne `value`, `note` og `expires`, som **Importér værdier** læser igen. En fil, hvis første linje nævner disse kolonner, giver hver værdi sin note, og hvornår den udløber: en dato som `2026-12-31` eller en dato og et klokkeslæt i UTC.
- En liste kan i stedet læses fra en fil på en https-adresse, igen **Hver time**, **Hver 6. time** eller **Hver dag**: Vælg **En fil på en adresse** under **Flere felter**, når du opretter den. Hver læsning gør listen til det, filen indeholder, læst som en import læser den. En mislykket læsning ændrer ingen værdier, og listens side siger hvorfor, og **Læs nu** læser den med det samme.
- I stedet for at vedligeholde værdier kan en liste med IP-adresser, filhashes, domæner eller URL'er følge et feed med trusselsinformation: Dens værdier er så feedets aktive indikatorer af listens type, holdt opdateret, efterhånden som feedet læses.
- `expand` bruges alene, fordi listens værdier afgør, hvordan de matcher. Et felt med flere værdier, som `observables`, matcher, når en af dem er på listen. **Læses af** nævner de regler, Sikkerhedshændelser-monitorer og hunts, der læser hver liste, og under en regels YAML nævner dens formular de lister, reglen læser.
- En regel nævner en liste uanset store og små bogstaver. En regel, en monitor eller en hunt, der nævner en liste, projektet ikke har, afvises, når du gemmer den, og en liste, som en af dem læser, kan ikke omdøbes eller slettes, før intet læser den.
- En ændring af en liste når alle regler, der læser den, ved reglens næste kørsel. Korrelationsregler og **Kør på tidligere hændelser** læser også lister.
- En Sikkerhedshændelser-monitor læser lister i sin **Filtrér efter overvågningslister**, og en søgning under **Begivenheder** eller i en hunt læser en som `user:%vip_users%`. Et minus foran, som i `-ip:%admin_addresses%`, beholder de hændelser, hvis felt ikke står på listen.
- En liste rummer højst 5.000 værdier, heraf højst 100 med `*` og 100 intervaller, og et projekt har højst 200 lister: Følg et feed med trusselsinformation for en længere liste. Den, der må oprette, redigere eller slette detektionsregler, må gøre det samme med lister, og den, der må redigere detektionsregler, tilføjer, ændrer og fjerner deres værdier. Alle Security-roller kan læse dem, og hver ændring gemmes i projektets revisionslog.

### Kør på tidligere hændelser

**Kør på tidligere hændelser** viser, hvad en regel ville have fundet, hvis den havde kørt, uden at åbne, sende eller skrive noget. Den findes i en regels række, for reglen som gemt, og under **Sigma-regel (YAML)** i reglens formular, for reglen, som den står der, før du gemmer den. Vælg **Seneste 24 timer**, **Seneste 7 dage** eller **Seneste 30 dage**.

- En regel tælles, som dens kørsler tæller den: i vinduer så lange som dens **Evalueringsinterval (minutter)**, hvor en gruppe udløser i et vindue, når dens antal der når **Grænse for antal match**. En korrelation læses over hele perioden og viser de grupper, den ville have matchet, hver med det, der skete.
- Svaret siger, hvor mange gange reglen ville have udløst, hvor mange gange om dagen, for hvor mange brugere, værter eller adresser, og hvor mange hændelser der matchede. De 50 grupper, der udløste mest, vises, hver med sine hændelser og hvornår den sidst udløste.
- En gemt regels undtagelser gælder, og svaret siger, hvor mange hændelser de sprang over, og hvor mange udløsninger de forhindrede. En regel, der ikke ville have udløst, siger, hvor tæt den kom: hvor mange hændelser der matchede, og den grænse, ingen gruppe nåede i ét vindue.
- En regel, der ville udløse mere end 20 gange om dagen, udløser oftere, end et menneske kan nå at se på, og svaret siger det, med måder at gøre den mere stille på.
- Den læser kun de kilder, du må læse. En kørsel, der tager mere end 45 sekunder, stoppes og siger det: vælg en kortere periode.

## Monitorer for sikkerhedsbegivenheder

En monitor for sikkerhedsbegivenheder tæller de begivenheder, der matcher dens filtre, over et glidende vindue og kører de sædvanlige monitorkriterier på optællingen: den ændrer monitorens status, åbner advarsler eller hændelser og tilkalder vagthavende. Opret en under **Monitorer → Opret monitor** med **Sikkerhedshændelser** som type; den vises der sammen med dine andre monitorer.

Dens formular viser **Monitor events that include this text**, **Monitor Security Events for (time)**, **Event Severity** og **Begivenhedsklasse**. **Filtrer efter tjeneste**, **Filtrér efter attributter** og **Filtrér efter overvågningslister** venter under **Flere felter**, hvis overskrift viser dem, en monitor bruger. **Filtrér efter overvågningslister** beholder de hændelser, hvis felt står eller ikke står på en af dine [overvågningslister](#overvågningslister). Dens kriterier tjekker **Antal sikkerhedshændelser**.

En begivenhed tæller, fra den ankommer, så længe som vinduet varer, også når den skete tidligere. En, der ankommer mere end et døgn efter, at den skete, tælles ikke. En forbindelse importerer flere minutters begivenheder på én gang, hver gang den henter: Vælg et vindue, der er mindst lige så langt som dens interval, når du vil have en advarsel ved et antal begivenheder, eller når ingen ankommer.

| | Detektionsregel | Monitor for sikkerhedsbegivenheder |
| --- | --- | --- |
| Matcher | En Sigma-regel | Filtre på alvorlighed, klasse, besked, tjeneste, attributter og overvågningslister |
| Vindue | I forlængelse af hinanden, ét pr. kørsel | Glidende: de seneste 5 sekunder til 24 timer |
| Tæller pr. gruppe | Ja, med **Grupperingsfelt** | Nej: én optælling for alt, der matcher |
| Åbner | Advarsler, hændelser og fund | En status, advarsler og hændelser |
| Retter sig igen | Nej: advarsler forbliver åbne, indtil de er løst | Ja: statussen vender tilbage, når optællingen gør |

Skriv selve detektionen som en regel med dens tærskel. Brug en monitor, når du vil have et glidende vindue, en status, der retter sig selv igen, en statusside eller forskellige vagtpolitikker pr. kriterium.

### Hold øje med dine detektioner

Fund er begivenheder, så en monitor kan overvåge selve reglerne:

- Storme: en monitor på klassen `Detection Finding`, der tæller hvert fund. Tyve forskellige regler, der udløses inden for en time, er et signal, ingen enkelt regel kan se.
- Ændringer i hyppighed: filtrér på én regels `oneuptime.detection.rule_id`. En regel, der udløses ugentligt og pludselig udløses halvtreds gange i timen, kræver en anden reaktion.
- Stilhed: fund, der falder til nul, når du normalt ser nogle få, betyder som regel, at en kilde er holdt op med at sende. Brug et kriterium, der tjekker for en optælling under et tal.

Handlingen **Opret monitor** i en regels række åbner en ny monitor, der allerede er sat op på denne måde: klassen `Detection Finding`, regelens ID (aldrig dens navn, som en omdøbning ville ændre) og den seneste time. En sådan monitor tæller fund, ét pr. gruppe pr. kørsel, ikke begivenhederne bag dem. For at kræve et antal begivenheder, før noget udløses, bruger du regelens **Grænse for antal match**.

## Trusselsintelligens

**Trusselsinformation** abonnerer på STIX/TAXII-feeds med kendte ondsindede IP-adresser, domæner, URL'er, e-mailadresser og filhashes. Begivenheder, der nævner en af dem, mærkes med `threat.*`-attributter, når de ankommer, som regler og monitorer kan filtrere på, og hvert minut matches nylige begivenheder mod feedsene, hvilket åbner advarsler og fund, ligesom en regel gør. Se [Trusselsintelligens](/docs/telemetry/threat-intelligence).

## Opbevaring og fakturering

Sikkerhedsbegivenheder faktureres pr. indtaget GB ligesom resten af din telemetri og opbevares i din telemetriopbevaringsperiode: projektets **Standardopbevaring (dage)** under **Projektindstillinger → Telemetri og APM → Dataopbevaring** eller en opbevaring, der er angivet på den telemetritjeneste, de hører til. Når en begivenheds opbevaring udløber, slettes den.

Alt i Sikkerhedshændelser, der læser tidligere hændelser, læser kun de hændelser, der stadig opbevares, og siger, når det ville have brug for flere:

- En **Først set**-regel, hvis tidsrum er længere end hændelserne opbevares, afgør ud fra de opbevarede dage, om en værdi er ny: med et tidsrum på 30 dage og 15 dages opbevaring siger dens advarsler og sager `First awsRegion in 15 days`, og en værdi, der sidst blev set for 20 dage siden, regnes som ny. Dens række viser **Kræver opmærksomhed**, og **Vis fejl** siger, hvad der skal ændres. Regelformularen og en regels detaljer i regelbiblioteket siger det, før den gemmes eller tilføjes. En optælling eller en sekvens, hvis vindue er længere end hændelserne opbevares, tæller kun dem.
- **Kør på tidligere hændelser** over en periode, der begynder før de opbevarede hændelser, siger, at sikkerhedshændelser opbevares i 15 dage, så den kiggede 15 dage tilbage, og det, den ikke fandt, gælder kun de dage. En hændelse, der skete tidligere, men kom for sent, er stadig opbevaret og læses stadig. En **Først set**-regel siger, hvor meget af de 30 dage før perioden den kunne se.
- En hunt, hvis **Tidsinterval** er længere end hændelserne opbevares, finder intet ældre, og dens formular siger det.

**Projektindstillinger → Telemetri og APM → Dataopbevaring** viser de aktiverede regler, der kigger længere tilbage end dens **Standardopbevaring (dage)**. For at dække dem skal du opbevare hændelser længere, med **Skift opbevaring** under en regel, eller forkorte en regels tidsrum til det, der opbevares. OneUptime opbevarer 15 dage, medmindre du ændrer det, fordi opbevaringen bestemmer, hvad din telemetri koster, og hvor længe persondata i hændelser, såsom adresser og brugernavne, opbevares. En ny opbevaring gælder for hændelser, der ankommer fra da af, så reglerne ser længere tilbage, efterhånden som de hændelser bliver ældre.

## Slet en person

Når nogen beder dig slette deres data, for eksempel efter GDPR artikel 17, så slet dem i **Sikkerhedshændelser → Indstillinger → Sletteanmodninger**. Vælg **Slet person**, og indtast deres bruger-id eller e-mailadresse, som dine logs indeholdt det, før din Hash-scrubbingregel skjulte det, eller det token, en hændelse viser i stedet. En e-mailadresse slettes også med små bogstaver. Angiv din egen reference under **Reference**, for eksempel anmodningens ticketnummer, aldrig personens navn.

Hvad anmodningen gør:

- Inden for et minut holder Sikkerhedshændelser op med at nævne personen. Brugerboksen afviser fra da af deres tokens, så ingen hændelse, sag eller playbook nævner dem igen, heller ikke når en senere hændelse bærer det samme token: den hændelse beholder tokenet som sin bruger, som for ethvert token uden en gemt bruger. At gemme et token, der kommer igen, ville nævne personen igen, og det er netop det, de har bedt dig om at stoppe.
- Inden for få minutter sletter den boksens poster om dem og sætter tokenet tilbage på deres plads i de hændelser, der nævnte dem via boksen: **Kildebruger**, **Målbruger**, observables og attributter. Det samme gør den i de Detection Findings, som en detektionsregel eller et threat intel-feed skrev om dem, i deres besked, observables og attributter, og den markerer hvert af disse fund med `oneuptime.finding_user_erased`. Den fjerner dem fra titler, entiteter og gemte hændelser i sager og detektioner og fra entitetsrisiko, også hvor en korrelation sætter dem sammen med en anden værdi, for eksempel `alice@example.com / 203.0.113.7`.
- Fingeraftrykkene i det, der nævnte dem, ændres også. En detektionsregel eller et threat intel-feed laver et fingeraftryk af den værdi, der grupperes efter, for eksempel en bruger, med en nøgle, der tilhører dit projekt, så ingen kan regne et fingeraftryk ud fra et gæt. Personens fingeraftryk, i hændelses-id'et for et Detection Finding, i detektioner og i de advarsler og incidenter, som en detektion åbnede, bliver tokenets: det fingeraftryk, en regel laver, næste gang den matcher dem, så en åben advarsel bliver ved med at samle disse match. Det gælder også en korrelation, der ikke skriver nogen Detection Findings og ikke åbner nogen sager: sletningen læser dens værdier fra titlerne på de advarsler og incidenter, den åbnede, og fra risikoen for de andre entiteter i dens gruppe, og beholder kun de værdier, som fingeraftrykkene bekræfter.
- Når et threat intel-feed oplister deres e-mailadresse, peger intet af det, OneUptime skrev om matchet, længere på feedets indikator. I det Detection Finding, feedet skrev, i de hændelser, feedet matchede, i detektionen og sagen og i den advarsel eller incident, matchet åbnede, bliver indikatorens id til `[INDICATOR:…]`, et fingeraftryk af tokenet, og indikatorens navn og confidence fjernes: `(email-addr, confidence 80)` bliver til `(email-addr)`. I et lille feed, hvis få adresser hver har deres egen confidence, kunne confidence alene pege tilbage på én adresse, og det kunne et interval af den også, så ingen bevares. Af samme grund får det Detection Finding og detektionen den alvorlighed, et match på en indikator uden confidence har, **Middel**, uanset hvad indikatorens confidence gjorde den til. Feedet og indikatorens type bevares. Hændelserne mister også den adresse, feedet matchede, `threat.indicator_value`, som får tokenet.
- Det, den confidence afgjorde, beregnes igen, som om indikatoren ikke havde nogen, hvor ingen har sat det i hånden. En sag, matchet åbnede, får den mest presserende prioritet, dens detektioner giver nu, den prioritet, folk fik besked om den med, er aldrig mere presserende end den, og dens responsmål, der endnu ikke er nået eller overskredet, flyttes, sådan som en ændring af prioriteten flytter dem. En advarsel eller incident, matchet åbnede, får den alvorlighed, et match uden confidence får, linjen, der annoncerede den, nævner den, og dens påmindelser og en incidents SLA-frister følger med. Ingen bliver kaldt ud eller underrettet igen: ingen vagtpolitik kører, og intet bliver slået op. En linje på sagens tidslinje eller i advarslens eller incidentens feed siger, at værdien blev beregnet igen for en sletning, aldrig hvad den var. En sag, som en person åbnede, eller hvis prioritet en person, en playbook eller OneUptime AI ændrede, beholder sin prioritet, og en advarsel eller incident, hvis alvorlighed blev ændret eller ikke er den, confidence gav, beholder sin alvorlighed.
- En playbook-kørsel eller en handling fra OneUptime AI, der venter på godkendelse til at handle på dem, trækkes tilbage og siger hvorfor.

Hver anmodning viser sin status, **I kø**, **Sletter**, **Slettet** eller **Mislykkedes**, og hvad den ændrede: de slettede boksposter, de hændelser og sager, der ikke længere nævner dem, og de tilbagetrukne forslag. Mens den viser **Sletter**, siger en linje under den, hvor langt den er nået: at fjerne personen fra sager og hændelser, at vente på, at de ændringer bliver anvendt, at læse Detection Findings (hvilket gennemløb, og frem til hvilket funds tidspunkt), hvornår den endelige kontrol begynder, og selve den endelige kontrol. Sletningen begynder to minutter efter, at anmodningen er indsendt, når ingen OneUptime-server længere nævner personen, og en anmodning viser først **Slettet**, når hver ændring er anvendt, og en sidste læsning af projektets Detection Findings ikke finder mere at ændre. Den læsning venter, indtil ingen detektion, der læste personens navn, stadig kan være i gang, så en anmodning viser som regel **Slettet** cirka 15 minutter efter, at den er indsendt. Et projekt med flere hændelser eller Detection Findings end én kørsel kan læse, læses over flere kørsler, der hver fortsætter, hvor den forrige stoppede. En anmodning, der fejler, prøves igen; efter fem forsøg viser den **Mislykkedes** med årsagen, og projektets ejere får en e-mail. Sikkerhedshændelser nægter stadig at nævne personen, og at indsende anmodningen igen prøver igen.

Hvad den lader være:

- Det, mennesker har skrevet: noter, afslutningsnoter, opgaver, beviser, brugerdefinerede felter og det, OneUptime AI har skrevet om en sag.
- Hændelser, der nævnte personen, fordi dine logs eller et produkt, du har forbundet, indeholdt dem i klartekst, og dine logs og traces selv, som kun indeholder tokenet.
- Allerede sendte notifikationer, titler og beskrivelser af incidenter og advarsler, som en detektion åbnede (bortset fra et threat intel-feeds indikator-id og confidence), en sags aktivitet, eksporter, backups og auditloggen.
- Prioriteten af en sag eller alvorligheden af en advarsel eller incident, der blev sat i hånden, som ovenfor. Og alvorligheden af en episode, som advarslen eller incidenten blev en del af: en episodes alvorlighed stiger kun med dens medlemmers og forbliver, som den er.
- Et threat intel-feeds egne indikatorer. Feedet bliver ved med at opliste adressen, og dets indikatorer forbliver, som feedet har dem. Hvilket feed der matchede, indikatorens type og hvornår bevares også, så et feed, der oplister en enkelt e-mailadresse, eller hver af sine få adresser på et andet tidspunkt, stadig kan pege på personen.
- Den risiko, som en korrelation tilskrev de andre entiteter i sin gruppe, når korrelationen også grupperer efter en værdi, der ikke bærer nogen risiko, for eksempel en proces, og ikke åbner nogen advarsel, incident eller sag. Intet, der er tilbage, siger, hvad den værdi var, så gruppens fingeraftryk forbliver, som det var.
- På en selvhostet OneUptime, hvis `ENCRYPTION_SECRET` er ændret, tokens lavet før ændringen: slet hvert af dem via det token, en hændelse viser.

Anmodningen gemmer, hvem der indsendte den og hvornår, din reference og personens tokens, som boksen bliver ved med at afvise dem med. Bruger-id'et eller e-mailadressen og de navne, sletningen finder personen under, gemmes krypteret, hvor ingen side, eksport eller API kan læse dem, og slettes, når sletningen er færdig; ClickHouse får kun nogensinde tokens. Anmodninger kan ikke redigeres eller slettes: de er din dokumentation for sletningen.

Projektejere, Projektadministratorer, Sikkerhedsadministratorer og alle med Create Security Erasure Request, for eksempel din databeskyttelsesrådgiver, kan indsende en anmodning, fra siden eller via API'ets `/security-user-erasure-request`. Alle sikkerhedsroller kan læse dem.

## Fejlfinding

:::details Begivenhederne vises ikke
Tjek nøglen i `x-oneuptime-token` og stien, `/security-events/v1/ingest`. Tjek derefter vinduet under **Begivenheder**, det seneste døgn, medmindre du ændrer det: en begivenhed placeres på sit eget tidspunkt, så en med et ældre tidsstempel falder uden for det.
:::

:::details En regel matcher aldrig
Tjek dens **Status**: med **Deaktiveret** kører reglen ikke, og med **Kørsel mislykkedes** viser **Vis fejl** i dens række hvorfor. Åbn en begivenhed, du forventede ville matche, og sammenlign den med reglen felt for felt: en almindelig værdi skal være lig med hele feltet, så brug `contains` eller `*` til en del af et felt. En attribut navngives som i begivenheden (`threat.matched`, ikke `attributes.threat.matched`). Med en tærskel over 1 skal matchene falde inden for én kørsel, eller inden for ét vindue for en regel i realtid.
:::

:::details Kør i realtid kan ikke slås til
Reglen læser et regulært udtryk, selv eller i en regel, dens korrelation læser, og formularen fortæller det: brug `contains`, `startswith` eller `endswith` i stedet for `re`. Et projekt kører højst 50 regler i realtid: slå det fra på en anden regel først.
:::

:::details En tællende realtidsregel blev kun udløst én gang ved et langt udbrud
Den udløses i det øjeblik, en gruppe når sin optælling i et vindue, og højst én gang pr. vindue: begivenhederne derefter i samme vindue giver ingen ny detektion. Fortsætter udbruddet, udløses det næste vindue igen. Efter sin tidsplan ville den også være udløst én gang for det vindue, minutter senere.
:::

:::details En regel matchede, men ingen advarsel blev åbnet
**Advarsler og hændelser** står på **Erklær en hændelse** eller **Ingen af dem**, eller en advarsel for den samme regel og gruppeværdi er stadig åben, og senere match lægges ind i den. Et projekt skal have mindst én advarselsalvorlighed, for at regler kan åbne advarsler.
:::

:::details En regel åbner for mange advarsler
Hver værdi af **Grupperingsfelt** får sin egen advarsel: gruppér efter noget grovere, hæv tærsklen, eller tilføj et Distinct Count Field. Er det hyppigheden, du bekymrer dig om, og ikke hvert match, så sæt **Advarsler og hændelser** til **Ingen af dem**, og sæt en monitor på regelens fund.
:::

:::details En regel udløser på noget, du forventer
Tilføj en undtagelse for det i stedet for at slå reglen fra: **Tilføj undtagelse** i detektionens række på dens sag starter med reglen og det, den udløste for. For at ændre selve reglen viser **Kør på tidligere hændelser** under dens YAML, hvad ændringen ville have fundet, før du gemmer.
:::

:::details En undtagelse springer ikke over det, den skal
Tjek dens **Status** i **Regelundtagelser**: en undtagelse med status **Udløbet** springer intet over, og et tidsvindue springer kun hændelserne mellem sine to tidspunkter over. En entitet søges som den, der handlede, som den, der blev handlet på, og blandt hændelsens `observables`; for at springe en værdi i et andet felt over, tilføj en undtagelse af typen **En værdi**, der navngiver feltet. Uden `*` skal en værdi være lig med hele feltet: `svc-*` springer `svc-backup` over, og `svc-` gør ikke.
:::

:::details En regel, der læser en overvågningsliste, matcher ikke
Åbn listen, og tjek dens værdier: En værdi uden `*` skal svare til hele feltet, uanset store og små bogstaver, og en liste, der følger et feed med trusselsinformation, indeholder kun feedets aktive indikatorer af dens type. Tjek, at reglen læser det felt, dine hændelser udfylder: **Brug denne liste** begynder med det felt, en liste af dens type plejer at stå i. En ændring af en liste når en regel ved dens næste kørsel.
:::

:::details En overvågningsliste kan ikke omdøbes eller slettes
Regler, monitorer eller hunts læser den stadig via dens navn, og meddelelsen nævner dem. Ret navnet i dem, eller tag listen ud af dem, og omdøb eller slet den derefter.
:::

:::details En liste, der læses fra en adresse, viser en fejl
Dens side siger hvorfor under **Læst fra en adresse**, med det, adressen svarede, og listen beholder værdierne fra sin seneste vellykkede læsning. Adressen skal begynde med `https`, svare fra internettet uden login og hente en tekst- eller CSV-fil på højst 4 MB, ikke en webside. Ret den under **Rediger**, og vælg derefter **Læs nu**.
:::

:::details At køre en regel på tidligere hændelser finder intet
Den læser kun den periode, du vælger, og de kilder, du må læse. Når hændelser matchede, men ingen gruppe nåede **Grænse for antal match** i ét vindue, siger svaret, hvor mange der matchede: sænk grænsen, eller tæl over et længere **Evalueringsinterval (minutter)**.
:::

## Næste trin

:::cards
- [Trusselsintelligens](/docs/telemetry/threat-intelligence): Match dine begivenheder mod STIX/TAXII-feeds.
- [Sikkerhedssager og playbooks](/docs/telemetry/security-cases): Behandl det, dine regler finder, og reagér med playbooks.
- [Google SecOps](/docs/integrations/google-secops): Hent Chronicles detektioner og begivenheder ind.
- [Søgesyntaks](/docs/telemetry/search-syntax): Alt, hvad søgefeltet forstår.
- [Tilladelsesreference](/docs/permissions/reference): Security-rollerne, og hvad hver af dem kan.
:::
