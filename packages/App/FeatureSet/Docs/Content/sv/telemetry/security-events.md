# Säkerhetshändelser (SIEM)

OneUptime lagrar säkerhetshändelser bredvid dina loggar, spår och metriker, och ger alla samma form, [OCSF](https://schema.ocsf.io/) (Open Cybersecurity Schema Framework), oavsett vilket format de kom i. Skicka händelser från vilken källa som helst, sök i dem och hitta de viktiga med Sigma-detektionsregler, hotunderrättelser och monitorer. Det de hittar blir [ärenden](/docs/telemetry/security-cases) att arbeta med, och playbooks reagerar på dem.

:::cards
- [Skicka händelser](#skicka-säkerhetshändelser): En HTTPS-POST, en Fluent Bit-utdata eller en anslutning till en säkerhetsprodukt.
- [Sök och korrelera](#utforska-säkerhetshändelser): Händelseutforskaren och korrelationsgrafen.
- [Hunts](#hunts): Sparade sökningar som körs enligt ett schema och aviserar personer när de hittar något.
- [Detektionsregler](#detektionsregler): Sigma-regler som öppnar ärenden och larm.
- [Monitorer](#monitorer-för-säkerhetshändelser): Räkningar över ett glidande fönster, med en status som återhämtar sig.
:::

## Så fungerar det

```mermaid title="Från en säkerhetskälla till ett larm"
flowchart TB
    subgraph sources["Källor"]
        direction LR
        api["Intags-API"] ~~~ connections["Anslutningar: Sentinel,<br/>CrowdStrike med flera"]
    end
    sources --> normalize["Normaliserade till OCSF,<br/>märkta med hotdata"]
    normalize --> events["Säkerhetshändelser"]
    events --> rules["Detektionsregler<br/>(Sigma)"]
    events --> monitors["Monitorer för<br/>säkerhetshändelser"]
    rules --> act["Ärenden, larm<br/>och fynd"]
    monitors --> act
```

Öppna **Produkter → Säkerhetshändelser**, under **Säkerhet**. Dess meny har ett avsnitt för varje del av säkerheten, och en egen sida för varje sak i den:

| Sida | Avsnitt | Vad den används till |
| --- | --- | --- |
| **Översikt** | Översikt | Hur säkerhet är uppsatt, vad som behöver någon nu och hur snabbt ärenden hanteras |
| **Öppna ärenden** | Säkerhetsärenden | Kön: varje ärende som inte är stängt än, grupperat efter vad det handlar om |
| **Tilldelade mig** | Säkerhetsärenden | De öppna ärenden som är tilldelade dig |
| **Ej tilldelad** | Säkerhetsärenden | De öppna ärenden som ingen har tagit sig an |
| **Stängda ärenden** | Säkerhetsärenden | Ärendena som stängts med ett utfall, de senaste först |
| **Alla ärenden** | Säkerhetsärenden | Varje ärende, öppet eller stängt |
| **Händelser** | Händelser | Sök och filtrera alla händelser, och öppna en för att se alla dess fält |
| **Hunts** | Händelser | Sökningar sparade från Händelser, öppnade igen med ett klick eller körda enligt ett schema som aviserar personer när de hittar något |
| **Huntbibliotek** | Händelser | Färdiga hunts att prova under Händelser eller lägga till bland dina hunts, var och en med de händelser den läser och om de kommer in |
| **Kampanjer** | Händelser | Varje adress som skickade attackförfrågningar, och om någon av dess förfrågningar kom igenom |
| **Entitetsrisk** | Händelser | Varje användare, värd och adress, poängsatt efter vad som hittats om den den här veckan, de mest riskfyllda först |
| **Korrelera** | Händelser | En graf över händelserna som delar en värd, en användare eller en IP-adress |
| **Detektionsregler** | Detections | Sigma-regler som körs enligt ett schema och öppnar ärenden |
| **Regelundantag** | Detections | Det dina regler hoppar över med flit, som en skanner eller ett planerat test, vart och ett med vem som lade till det och varför |
| **Bevakningslistor** | Detections | Listorna som dina regler jämför mot, som VIP-användare, kritiska värdar, kända skadliga filhashar och adresserna som administratörer får logga in från |
| **Regelbibliotek** | Detections | Färdiga detektionsregler att lägga till, var och en med händelserna den läser och om de kommer in, med de rekommenderade markerade |
| **Hotinformation** | Detections | STIX/TAXII-flöden med kända skadliga indikatorer |
| **ATT&CK-täckning** | Detections | MITRE ATT&CK-teknikerna som dina regler täcker |
| **Playbooks** | Playbooks | Steg som körs på ärenden, av sig själva eller manuellt |
| **Godkännanden** | Playbooks | Playbook-stegen som väntar på att någon godkänner eller avvisar dem |
| **Playbook-körningar** | Playbooks | Vad varje playbook gjorde, steg för steg |
| **Automatisk respons** | Playbooks | Policyerna som utmanar eller blockerar en angripande adress när detektionen görs, var och en med sin provperiod och sina skyddsräcken |
| **Blocklista** | Playbooks | Adresserna som ditt projekt blockerar, till när, och var varje blockering tillämpas |
| **Blocklistflöden** | Playbooks | De hemliga URL:er som dina brandväggar och proxyservrar läser blocklistan från, och deras hämtningar |
| **Skyddade entiteter** | Playbooks | De användare, värdar och adresser som ingen playbook begränsar och ingen blockering rör |
| **Inställningar** | AI | Om OneUptime AI bedömer varje nytt ärende |
| **Anslutningar** | Connections | Dina loggar, säkerhetsprodukterna som OneUptime hämtar från och de SIEM som det skickar till |
| **Installationsguide** | Connections | Kodsnuttar för att skicka händelser, ifyllda med din intagningsnyckel |
| **Ärendeprioriteter** | Inställningar | Hur brådskande ett ärende är: projektets egna prioriteter, den mest brådskande först |
| **Svarsmål** | Inställningar | Hur snabbt ett ärende med varje prioritet måste tas om hand och begränsas |
| **Ärendestatusar** | Inställningar | Stegen ett ärende går igenom, och vad ett ärende i varje steg räknas som |
| **Anpassade fält** | Inställningar | Fälten ditt team fyller i för varje ärende, till exempel affärsenheten det gäller |
| **Anteckningsmallar** | Inställningar | Färdig text för anteckningarna ditt team skriver i sina ärenden |
| **Numrering** | Inställningar | Texten framför ärendenumren och numret som nästa ärende får |
| **Riskbedömning** | Inställningar | Om en entitets risk öppnar ett ärende, vid vilken risk, och hur mycket varje entitet betyder |
| **Raderingsbegäranden** | Inställningar | Personer som raderats på begäran, och vad varje radering ändrade |

**Detektioner**, **Playbooks**, **AI**, **Anslutningar** och **Inställningar**, som sätts upp en gång, förblir hopfällda tills du öppnar dem. Ny inom säkerhet? [Kom igång med säkerhet](/docs/telemetry/security-getting-started) sätter upp det med två klick.

## Innan du börjar

Säkerhetsdata kan bara läsas av rollerna Projektägare och Projektadministratör och av de tre Security-rollerna; andra roller ser ingenting i Säkerhetshändelser. Se [Roller](/docs/permissions/reference#roller).

| Roll | Vad den kan göra |
| --- | --- |
| Säkerhetsadministratör | Allt: händelser, ärenden, playbooks, detektionsregler, threat intel-flöden och anslutningar |
| Säkerhetsmedlem | Läsa händelser och threat intel, arbeta med ärenden, köra playbooks och godkänna deras steg, blockera adresser, samt skapa, ändra och ta bort detektionsregler och flöden. Den kan inte konfigurera playbooks eller anslutningar, och inte ta bort säkerhetsdata. |
| Säkerhetstittare | Läsa händelser, ärenden, playbooks, blocklistan, regler, flöden, indikatorer och anslutningar |

## Skicka säkerhetshändelser

:::steps
### Skapa en intagningsnyckel

Öppna **Projektinställningar → Telemetri och APM → Intagningsnycklar** och klicka på **Skapa intagningsnyckel**. Säkerhetshändelser använder samma nycklar som resten av din telemetri.

### Skicka dina händelser

Skicka JSON till `/security-events/v1/ingest` med nyckeln i `x-oneuptime-token`:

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

Slutpunkten svarar `200` när händelserna har lagts i kö. En händelse som skickas utan tid, som dessa, placeras vid den tidpunkt då den kommer in.

### Hitta dem under Händelser

Öppna **Produkter → Säkerhetshändelser → Händelser**. Händelserna visas inom några sekunder, med allvarlighetsgrad, klass, användare, värd och IP-adresser ifyllda.
:::

### Format

| `format` | Vad det läser | Accepteras också |
| --- | --- | --- |
| `ocsf` | OCSF-händelse-JSON (`class_uid`, `severity_id` och så vidare) | Inga |
| `udm` | UDM-händelser från Google SecOps (Chronicle) (`metadata.event_type` och så vidare) | `chronicle`, `google-secops` |
| `google-secops-alert` | Detektioner och larm från Google SecOps: SOAR-webhooks och detektionsflödet | `secops-alert`, `detection` |
| `crowdsec` | Larm från CrowdSec, så som dess `http`-aviseringsplugin skickar dem (se [CrowdSec](/docs/integrations/crowdsec)) | `crowdsec-alert` |
| `neuvector` | JSON-webhook- och syslog-nyttolaster från NeuVector (SUSE Security): hot i körningstid, incidenter, överträdelser, CVE-skanningsrapporter och efterlevnadsfynd (se [NeuVector](/docs/integrations/neuvector)) | `neuvector-webhook` |
| `generic` | All annan JSON, läst utifrån vanliga fältnamn | Inga |

Ange formatet med `?format=`, med huvudet `x-oneuptime-security-event-format` eller med ett fält `"format"` på översta nivån. Utelämnar du det avgörs varje händelses format för sig, så en enda webhook kan blanda detektioner med råa händelser.

- Kroppen kan vara en händelse, en array av händelser eller `{ "events": [...] }`.
- En batch kan komprimeras med gzip och skickas med `Content-Encoding: gzip`: den läses då precis som samma batch utan komprimering. Fluent Bit komprimerar med `compress gzip` i sin `http`-utdata, Vector med `compression = "gzip"` i sin `http`-sink och Logstash med `http_compression => true` i sin `http`-utdata. Bara JSON läses i komprimerad form: en komprimerad kropp av någon annan typ avvisas med `400`.
- Huvudet `x-oneuptime-service-name` anger telemetritjänsten som händelserna hör till. Utan det hör de till tjänsten som är uppkallad efter den första händelsens produkt eller leverantör, eller till `Security Events`.
- Ingenting kastas för att det inte gick att mappa: varje fält från källan hamnar i händelsens attribut.

### Fält i generisk JSON

En generisk händelse läses utifrån vanliga fältnamn:

| Händelsens fält | Läses från det första av |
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

Ett ord för allvarlighetsgrad blir en OCSF-nivå: `info` läses som Informational, `warning` som Low, `error` som Medium, `alert` som Critical och `emergency` som Fatal.

### Vidarebefordra med Fluent Bit

För att skicka säkerhetsloggar som du redan samlar in, till exempel auditd, syslog eller Falco, lägger du till en `http`-utdata i Fluent Bit:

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

Sidan **Installationsguide**, under **Anslutningar**, har de här kodsnuttarna med din egen värd och nyckel ifyllda.

### Hitta säkerhetshändelser i dina loggar

Kortet **Dina loggar**, högst upp på **Anslutningar**, gör loggarna du redan skickar till OneUptime till en källa. Med **Hitta säkerhetshändelser i dina loggar** påslaget läses projektets nya loggar varje minut, och varje SSH- eller Windows-inloggning, sudo-kommando, granskningspost från ett moln, CEF- eller LEEF-post från en säkerhetsprodukt, post från en Palo Alto Networks-, FortiGate- eller Cisco ASA-brandvägg, Kubernetes-granskningspost, webbattack och förfrågan efter en känslig fil i dem lagras som en säkerhetshändelse. Se [Kom igång med säkerhet](/docs/telemetry/security-getting-started#hitta-säkerhetshändelser-i-dina-loggar) för vad varje typ täcker.

Varje typ når OneUptime som vanliga loggar:

| Typ | Skicka den från |
| --- | --- |
| SSH-inloggningar, sudo | En Linux-maskins journal eller auth-logg, med [OpenTelemetry Collector](/docs/telemetry/host-otel-collector) |
| Windows-händelser | Collectorns `windowseventlog`-receiver på maskinen, eller en vidarebefordrare som skriver varje händelse som JSON, till exempel NXLog eller Winlogbeat. En [värd](/docs/telemetry/hosts) som har lagts till i OneUptime läser också Sysmon, Microsoft Defender och PowerShell där den har dem |
| AWS CloudTrail | Ett trail som levereras till CloudWatch Logs, läst av collectorns `awscloudwatch`-receiver, eller, för ett konto som är anslutet under **Moln**, [Molngranskningsloggar](#läs-granskningsloggarna-för-dina-molnkonton) |
| Google Cloud-granskningsloggar | En logg-sink till Pub/Sub, läst av collectorns `googlecloudpubsub`-receiver med `encoding: raw_text`, eller, för ett projekt som är anslutet under **Moln**, dess [ström](/docs/telemetry/cloud-streaming-google-cloud) eller [Molngranskningsloggar](#läs-granskningsloggarna-för-dina-molnkonton) |
| Azure-aktivitetsloggar och Entra ID-loggar | En diagnostikinställning som strömmar till en Event Hub, läst av collectorns `azureeventhub`-receiver med `format: raw`, eller till händelsehubben i en ansluten prenumerations [ström](/docs/telemetry/cloud-streaming-azure), eller, för aktivitetsloggen i en prenumeration som är ansluten under **Moln**, [Molngranskningsloggar](#läs-granskningsloggarna-för-dina-molnkonton) |
| Azure Key Vault-, Storage- och SQL-loggar | En resurs diagnostikinställning som strömmar till en Event Hub, läst av collectorns `azureeventhub`-receiver med `format: raw`, eller diagnostikinställningarna i en ansluten prenumerations [ström](/docs/telemetry/cloud-streaming-azure), med loggar. Se [Azure-resursers egna granskningsloggar](#azure-resursers-egna-granskningsloggar) |
| Granskningsspår för OpenStack | Ett moln notifieringar och granskningsfilter skickade till dess loggar med `driver = log`, lästa av agentens [loggprofil](/docs/telemetry/openstack#vem-gjorde-vad) |
| CEF, LEEF | Produktens syslog, vidarebefordrad av [rsyslog](/docs/telemetry/syslog) |
| Palo Alto Networks, FortiGate, Cisco ASA | Brandväggens egen syslog, vidarebefordrad av [rsyslog](/docs/telemetry/syslog) |
| Kubernetes-granskningsloggar | API-serverns granskningsloggfil, läst av collectorns `filelog`-receiver |
| Webbattacker | En webbservers åtkomstlogg, eller HAProxys egen, läst av collectorns `filelog`-receiver |

På **Dina loggar** visar varje typ när den senast hittades, och **Kontrollera en loggrad** visar vad en rad som du klistrar in blir, innan någon har kommit. OneUptime läser raden så som skanningarna läser dina loggar, med dina [betrodda proxyservrar](#betrodda-proxyservrar) och inställningarna för dina åtkomstloggar, så den anger den klient som den sparade händelsen kommer att ange, och sparar inget.

Ett hot som en säkerhetsprodukt skriver i dina loggar, till exempel ett CEF- eller LEEF-fynd eller ett hot från Palo Alto Networks, FortiGate eller Cisco ASA, öppnar ett [ärende](/docs/telemetry/security-cases) på samma sätt som en ansluten produkts larm, och ökar risken för användaren, värden eller adressen som det nämner. **Öppna ärenden från** på **Dina loggar** anger från vilken allvarlighetsgrad: **Hög och högre** om du inte väljer en annan, eller **Aldrig**. Produktens inloggningar och blockerade anslutningar förblir händelser som dina regler kan läsa.

En post som når OneUptime på två vägar lagras en gång: en Microsoft Entra ID-inloggning som anslutningen läser och som Azure även exporterar till dina loggar, en CloudTrail-post i dina loggar och i granskningsloggen för ett anslutet AWS-konto, eller en granskningspost som ett molnkontos ström skickar och som **Molngranskningsloggar** också läser.

#### Azure-resursers egna granskningsloggar

Ett Key Vault, ett lagringskonto och en Azure SQL-databas för var sin egen granskningslogg, som registrerar varje förfrågan. Bara det som ett säkerhetsteam tittar på blir en säkerhetshändelse:

| Resurs | Vad som blir en säkerhetshändelse |
| --- | --- |
| Key Vault (`AuditEvent`) | En förfrågan som valvet nekade; en hemlighet som lämnades ut; en hemlighet, en nyckel, ett certifikat eller valvet självt som togs bort, rensades permanent eller säkerhetskopierades; en ändrad åtkomstprincip; och en ändring av det som valvet innehåller. Inte den 401 som varje Azure SDK-klient får vid sitt första anrop, som görs utan token för att ta reda på klientorganisationen: Key Vault loggar den under sin åtgärd `Authentication` |
| Lagringskonto (`StorageRead`, `StorageWrite`, `StorageDelete`) | En förfrågan som nekades i brist på en behörighet; en som besvarades helt utan autentiseringsuppgifter, utom en statisk webbplats sidor och en CORS-preflight; en ändrad åtkomstlista för en container, en filresurs, en kö eller en tabell, eller en av dem borttagen i sin helhet; och en skrivning eller borttagning som en signatur för delad åtkomst (SAS) signerade. Inte en läsning som lyckades, inte heller en med SAS |
| Azure SQL (`SQLSecurityAuditEvents`) | En misslyckad inloggning; en inloggning på en ny anslutning, inte en återanvänd anslutning från en anslutningspool; en behörighet som beviljades, nekades eller återkallades, en rollmedlem eller ett lösenord som ändrades, en personifiering, och en inloggning, användare eller roll som skapades, ändrades eller togs bort; och en åtgärd vars behörighetskontroll misslyckades. Inte en batch, huvuddelen av en granskning |

Ett lagringskontos lyckade läsningar är det mesta av det som det loggar: en SAS är hur de flesta appar lämnar ut filer till webbläsare. De stannar i Loggar, hela, på kontots flik **Loggar**: sök där efter `"type":"SAS"` för att se vad en signatur för delad åtkomst läste. Varje händelse nämner sin resurs med dess ID, en lagringstjänsts även dess konto, så den visas på resursens sida **Säkerhetshändelser**, och en post som kommer två gånger lagras en gång.

### Läs granskningsloggarna för dina molnkonton

Ett AWS-konto, ett Google Cloud-projekt eller en Azure-prenumeration som är [ansluten under **Moln**](/docs/telemetry/cloud-accounts) behöver ingen loggpipeline. Slå på **Molngranskningsloggar** under **Dina OneUptime-data** på **Anslutningar**, så sparar varje läsning av kontot dess granskningslogg som säkerhetshändelser:

| Moln | Vad som läses |
| --- | --- |
| AWS | CloudTrails hanteringshändelser som ändrar något, i varje region som kontot använder: inloggningar i konsolen, ändringar och anrop som AWS nekade |
| Google Cloud | Granskningsloggen Admin Activity: ändringar av resurser och av vem som får nå dem, och anrop som Google nekade |
| Azure | Aktivitetsloggen: ändringar i prenumerationen, åtgärder som misslyckades, avslag från Azure Policy och larm från Defender for Cloud |

- Varje post läses som **Dina loggar** läser den från en pipeline, så regelbibliotekets CloudTrail-, Google Cloud- och Azure-regler träffar den.
- En händelse får tiden då den lagras, med postens egen tid i `oneuptime.cloud.record_time`: en granskningslogg når OneUptime minuter för sent, och en regel läser händelser efter deras tid.
- Kontots egen läsning ger inget mer: datahändelser, Data Access-loggar och Microsoft Entra ID:s loggar behöver fortfarande **Dina loggar** eller en [anslutning](/docs/integrations/microsoft-entra-id).
- Varje händelse nämner de molnresurser som dess post gäller med deras egna ID:n - ett ARN, ett Azure-resurs-ID, ett resursnamn från Google Cloud - så den visas på sidan **Säkerhetshändelser** för var och en av dem, och på en serverlös funktions sida så snart dess telemetri anger `cloud.account.id` och `cloud.region`.

### OneUptimes egna sonder i dina nätverksflöden

Slå på **Nätverksflöden** under **Dina OneUptime-data** på **Anslutningar**, så läses de flöden dina nätverksenheter exporterar efter portskanningar, nätverkssvep, trafik med kända skadliga adresser och stora överföringar ut. En sonds eget arbete liknar där en skanning: att avsöka 40 enheter över SNMP når port 161 på 40 värdar var femte minut. Därför läggs trafik från en av OneUptimes egna sonder som är exakt det sonden är inställd att göra åt sidan:

- nätverksenheterna den avsöker, pingade och tillfrågade över SNMP på sin port;
- intervallet för var och en av dess identifieringar, medan skanningen pågår;
- värdarna och portarna som dess monitorer kontrollerar.

Den sparas som en informativ händelse, `oneuptime-probe-traffic`, som namnger sonden, och ingen regel läser den. **Nätverksflöden** visar hur många som lades åt sidan det senaste dygnet, med **Visa dem**. Allt annat från en sonds adress räknas som allas trafik, och ett svep eller en skanning utöver sondens arbete rapporteras med sondens namn. En sond känns igen på adressen den rapporterar in från och på adresserna på sina egna nätverksgränssnitt, som den listar varje gång den rapporterar in. En anpassad sond utan värdens nätverk, som en Kubernetes-pod eller en container på ett Docker-bridgenätverk, känns också igen på värdens adresser, som `PROBE_HOST_IP_ADDRESSES` ger den: tills den har dem lämnar dess avfrågningar maskinen från en adress den inte känns igen på och rapporteras som svep. Se [Vad en sond skickar när den hör av sig](/docs/probe/custom-probe#vad-en-sond-skickar-när-den-hör-av-sig).

### Anslut en säkerhetsprodukt

**Anslutningar** hämtar data från en säkerhetsprodukt åt dig och importerar dess nya poster som säkerhetshändelser. En anslutning innehåller produktens inställningar och en krypterad autentiseringsuppgift; en worker hämtar från den med intervallet du anger och hoppar över poster som den redan har importerat. En sparad inloggningsuppgift skickas bara till den adress den angavs för: ändras servern, regionen eller klientorganisationen måste den anges igen.

| Produkt | Importerar | Installationsguide |
| --- | --- | --- |
| Google SecOps (Chronicle) | Regeldetektioner, kurerade detektioner och larm, som Detection Findings | [Google SecOps](/docs/integrations/google-secops) |
| Microsoft Sentinel | Incidenter, som Incident Findings | [Microsoft Sentinel](/docs/integrations/microsoft-sentinel) |
| Microsoft Defender XDR | Larm, som Detection Findings | [Microsoft Defender XDR](/docs/integrations/microsoft-defender-xdr) |
| CrowdStrike Falcon | Larm, som Detection Findings | [CrowdStrike Falcon](/docs/integrations/crowdstrike-falcon) |
| Splunk Enterprise Security | Notable events, eller vilken sökning som helst, som Detection Findings | [Splunk Enterprise Security](/docs/integrations/splunk) |
| Elastic Security | Detektionslarm, som Detection Findings | [Elastic Security](/docs/integrations/elastic-security) |
| AWS Security Hub | Findings, som Detection och Compliance Findings | [AWS Security Hub](/docs/integrations/aws-security-hub) |
| Okta System Log | Händelser för inloggning, MFA, konton och policyer | [Okta System Log](/docs/integrations/okta) |
| Microsoft Entra ID | Inloggningar, katalogändringar och riskidentifieringar, om du vill misslyckade bakgrunds- och appinloggningar, och från Microsoft 365-granskningsloggen vidarebefordran av e-post, delning och nätfiskeutlåtanden | [Microsoft Entra ID](/docs/integrations/microsoft-entra-id) |
| Google Workspace | Inloggningar, Googles egna fynd, administratörsändringar och appåtkomst, och delning i Drive | [Google Workspace](/docs/integrations/google-workspace) |
| Cloudflare | Det som brandväggen blockerade, utmanade och loggade vid kanten, som HTTP Activity | [Cloudflare](/docs/integrations/cloudflare) |
| CrowdSec | Larmen som dess aviseringsplugin skickar, som Detection Findings, och bannlysning av adresserna du blockerar | [CrowdSec](/docs/integrations/crowdsec) |
| NeuVector | Larm från containerkörning och CVE-skanningsrapporter skickade via JSON-webhook, samt containerkarantän från playbooks | [NeuVector](/docs/integrations/neuvector) |

- Produktens egna larm på eller över **Öppna ärenden från** (**Hög och högre** om du inte väljer en annan nivå, eller **Aldrig**) öppnar [ärenden](/docs/telemetry/security-cases), grupperade efter användaren, värden eller adressen som de handlar om.
- En anslutning läser poster efter tiden då produkten skapade dem, inte efter tiden för aktiviteten de beskriver. En SIEM-regel som körs varje timme skapar detektioner långt efter händelserna den träffade, och de importeras ändå.
- Den första hämtningen tittar 24 timmar bakåt, så en ny anslutning visar nya poster direkt.
- OneUptime hämtar aldrig från en CrowdSec-anslutning: CrowdSec skickar varje larm så snart det utlöses, genom aviseringen som anslutningens **Skicka larm** ger.
- **Testa anslutningen**, i anslutningens rad, kontrollerar åtkomsten till produkten och att OneUptimes egna workers körs, och importerar ingenting. **Kör nu** hämtar direkt.

## Vad en händelse innehåller

Varje händelse lagras med typade fält och källans nyttolast:

| Grupp | Fält |
| --- | --- |
| Klassificering | `categoryName`, `className`, `activityName`, `statusName`, med deras OCSF-ID:n (`categoryUid`, `classUid`) |
| Allvarlighetsgrad | `severityName`, en av Unknown, Informational, Low, Medium, High, Critical, Fatal eller Other, och `severityId` |
| Vem som gjorde det | `principalUser`, `principalHost`, `principalIp`, `principalProcess` |
| Vad det berörde | `targetUser`, `targetHost`, `targetIp`, `targetPort`, `targetResource` |
| Processen | `processName`, `processPath` och `processCommandLine`: vid processaktivitet den process som startades, öppnades, injicerades i eller avslutades, annars den process som agerade. `parentProcessName`, `parentProcessPath` och `parentProcessCommandLine`: den process som startade den |
| Källa | `productName`, `vendorName`, `ruleId`, `ruleName`, `eventUid` |
| Innehåll | `message`, `mitreTactics`, `mitreTechniques` och `observables`: varje användare, värd, IP-adress, domän och hash som hämtats från händelsen |
| Attribut | Hela källans nyttolast, utplattad till nycklar med punkter |

Händelser som lagrades före OneUptime 14.0.84 lämnar processfälten tomma och anger sin process bara som `principalProcess`, den process som agerade. De fylls inte i efteråt: de behåller det de lagrades med tills deras lagringstid tar slut.

### Vilken adress en händelse nämner

En händelse nämner adressen som en begäran kom från bara när begärans avsändare inte själv kan ha skrivit den. Den adressen är verifierad, och den blir händelsens **Käll-IP**: Detektionsregler räknar den, hotunderrättelser matchar den, och ett ärendes **Responsplan** erbjuder att blockera den. Varje annan adress som en begäran nämner är bara uppgiven: Händelsen behåller den som **Uppgiven IP**, och ingenting räknar eller blockerar den.

- Anslutningens egen adress är verifierad: `network.peer.address` i ett serverspann, det första fältet på en rad i en webbservers åtkomstlogg, eller klienten som HAProxy skriver först i sina egna rader. Ingen kan skriva in den i en begäran.
- Bakom en proxy du litar på är anslutningens adress proxyns, och klienten är adressen som proxyn vidarebefordrade i `X-Forwarded-For`. Varje proxy lägger till adressen som den tog emot anslutningen från, så OneUptime läser headern från höger och tar den första adressen som inte är en proxy du litar på. Det som en avsändare skriver i headern hamnar till vänster om den och förblir ett påstående.
- En adress som en begäran nämner om sig själv är uppgiven: `client.address`, som instrumenteringen fyller i från vänster sida av headern, resten av `X-Forwarded-For` och `Forwarded`.

En uppgiven adress blockeras aldrig från ett ärende: Vem som helst kan skicka `X-Forwarded-For: 192.0.2.44`, och en blockering skulle stänga ute den som än har 192.0.2.44. En händelse med bara en uppgiven adress har en **Responsplan** som ber dig hitta den riktiga adressen i loggarna från din lastbalanserare eller brandvägg.

En händelse vars klient en proxy du litar på har vidarebefordrat visar vilka proxyservrar den kom genom, som **Vidarebefordrad av**: i den ordning som `X-Forwarded-For` listar dem, med anslutningens egen adress sist. De finns i `oneuptime.request.forwarded_by`, och **Kontrollera en loggrad** säger varför var och en är betrodd.

Registrera två saker på appens serverspann så att dess adresser är verifierade: anslutningens egen adress, `network.peer.address`, som OpenTelemetrys HTTP-instrumenteringar sätter, och bakom en proxy headern `X-Forwarded-For`, som de registrerar som `http.request.header.x-forwarded-for` när du anger den i `OTEL_INSTRUMENTATION_HTTP_CAPTURE_HEADERS_SERVER_REQUEST`. En JSON-åtkomstlogg läses på samma sätt: Dess klientfält, som `remote_addr`, är anslutningens adress, och dess fält `http_x_forwarded_for` är headern.

#### Betrodda proxyservrar

Säkerhetshändelser tror en proxy om vem dess klient var när dess adress är:

| Betrodd | Varför |
| --- | --- |
| Listad under **Betrodda proxyservrar** | Du listade den |
| I de publicerade intervallen för en kant du har anslutit, som [Cloudflare](/docs/integrations/cloudflare) | Så länge anslutningen finns |
| En av dina egna applikationslastbalanserare: dess offentliga adresser, en AWS-lastbalanserares egna privata adresser, en Azure Application Gateways undernät, eller ett proxy-only-undernät i Google Cloud som bara dina applikationslastbalanserare ansluter från | Om du inte stänger av **Dina lastbalanserare** |
| En av Googles front-ends, bakom din Google Cloud Application Load Balancer | Med dina lastbalanserare, om inte även en TCP- eller SSL-proxylastbalanserare som du har ansluter från dem |
| Privat, loopback eller link-local, som `10.0.0.5` | Så länge **Privata adresser** är på |

Adresserna som en av dina lastbalanserare som arbetar på TCP-nivå ansluter från är aldrig betrodda, även om de finns i listan: se [Proxyservrar som arbetar på TCP-nivå](#proxyservrar-som-arbetar-på-tcp-nivå).

**Säkerhetshändelser → Anslutningar → Fler inställningar** innehåller **Betrodda proxyservrar**, listan du skriver, och **Betrodda automatiskt**, som visar resten och varför. Lista en proxy under **Betrodda proxyservrar**, en adress eller ett intervall på varje rad, när inget annat litar på den: ett CDN du inte har anslutit, en lastbalanserare som når din app över internet, en omvänd proxy som nginx på en server med en offentlig adress framför din app, eller, så länge **Privata adresser** är av, en HTTP-proxy i ditt nätverk, som din ingress. Tills du gör det skylls varje attack genom den på proxyn. Ett intervall som är bredare än en proxys, som `0.0.0.0/0`, avvisas: Det skulle lita på alla adresser, så vem som helst kunde välja den adress som en attack skylls på. En Projektägare, Projektadministratör eller Säkerhetsadministratör redigerar listan, och varje ändring finns i projektets [granskningslogg](/docs/configuration/audit-logs).

Dina egna applikationslastbalanserare är de som dina [anslutna molnkonton](/docs/telemetry/cloud-accounts) listar: AWS Application Load Balancers, AWS Classic Load Balancers vars lyssnare alla är HTTP eller HTTPS, Google Cloud Application Load Balancers och Azure Application Gateways. Var och en lägger till klienten den vidarebefordrar i `X-Forwarded-For`, och var och en är betrodd utifrån de adresser den når din app från, så att en attack genom den aldrig skylls på lastbalanseraren:

- Dess offentliga adresser. En lastbalanserare i Google Cloud lägger till sin egen adress efter klientens, och en Application Gateway når en offentlig backend från sin egen adress.
- En AWS-lastbalanserares egna privata adresser, som den når din app från: dess nätverksgränssnitt i dess undernät. Inget annat i de undernäten är betrott. OneUptime läser dem med `ec2:DescribeNetworkInterfaces`; om **Betrodda automatiskt** säger att en lastbalanserares privata adresser inte kunde läsas, kör installationskommandot för din AWS-anslutning igen. En lastbalanserares nya adresser blir betrodda efter nästa läsning av dess molnkonto.
- En Azure Application Gateways undernät, som inte kan innehålla något annat än application gateways, så länge varje gateway i det vidarebefordrar HTTP. En gateway med en TCP- eller TLS-lyssnare skickar vidare det en klient skrev, så varken dess undernät eller dess offentliga adress är betrodd.

**Dina lastbalanserare** på **Betrodda automatiskt** listar dem, och en Projektägare, Projektadministratör eller Säkerhetsadministratör kan stänga av det.

Bakom en global extern Application Load Balancer i Google Cloud, eller en klassisk, kommer appens anslutningar från Googles front-ends, inte från lastbalanserarens egen adress. Så länge ett anslutet Google Cloud-projekt har en litar Säkerhetshändelser därför även på front-endarnas intervall: `35.191.0.0/16`, `130.211.0.0/22` och `2600:2d00:1:1::/64`, så som Googles [brandväggsregler för lastbalansering](https://cloud.google.com/load-balancing/docs/firewall-rules) listar dem. **Dina lastbalanserare** visar dem på listans sista rad, med de lastbalanserare som för med sig dem, och dess reglage stänger av även dem. Ingen utanför Google ansluter från de här intervallen, och att lita på dem låter aldrig någon ange en klient: En begäran genom någon annans lastbalanserare avslutar sin `X-Forwarded-For` med den lastbalanserarens adress, som inte är din, så händelsen anger den. Men Googles TCP- och SSL-proxylastbalanserare ansluter från samma intervall och skickar vidare en begäran så som klienten skickade den, så så länge en av dina finns, eller inte alla lastbalanserare kunde listas, är intervallen inte betrodda, och raden säger varför. Om en sådan lastbalanserare finns i ett Google Cloud-projekt som du inte har anslutit, anslut det, eller stäng av **Dina lastbalanserare**. Äldre versioner av den här dokumentationen sa att du skulle lista `35.191.0.0/16` och `130.211.0.0/22` under **Betrodda proxyservrar**: Så länge en TCP- eller SSL-proxylastbalanserare som du har ansluter från dem är de inte betrodda ens när de finns i listan, och **Betrodda proxyservrar** varnar för varje intervall du har som innehåller dem. Du kan ta bort dem från listan: **Dina lastbalanserare** litar på dem när det är säkert.

Inget annat av ditt är betrott automatiskt: inte dina värdar, Kubernetes-noder, sonder eller virtuella maskiner, en NAT-gateway eller en Network-, Gateway- eller Azure-lastbalanserare. De vidarebefordrar ingen, eller skickar en begäran vidare som den kom, så det som körs på dem skulle kunna ange vilken klient som helst: en begäran som en monitor skickar med egna headers, en pod, en bärbar dator bakom gatewayen. Om en av dem är din proxy, lägg till den i **Betrodda proxyservrar**. En Kubernetes-ingress är betrodd som den lastbalanserare den är: En GKE-ingress är en Google Cloud Application Load Balancer, en AKS-ingress för Application Gateway en Application Gateway, och en EKS-ingress av klassen `alb` en AWS Application Load Balancer. En ingress-controller i ditt kluster vidarebefordrar från en privat adress, som är betrodd så länge **Privata adresser** är på; så länge det är av, lista dess adresser.

En ändring av någon av dessa gäller inom en minut, och en ny lastbalanserare blir betrodd inom fem.

#### Proxyservrar som arbetar på TCP-nivå

En proxy som arbetar på TCP-nivå lägger inte till något i `X-Forwarded-For`: Den skickar vidare headern som klienten skrev, och din app ser anslutningen komma från proxyn. Vore den betrodd skulle en klient kunna välja vilken adress en attack skylls på, och få någon annans adress blockerad. Exempel är en AWS Network Load Balancer utan bevarande av klient-IP, Google Clouds proxy Network Load Balancers, HAProxy i `mode tcp`, nginx `stream`-modul och en Kubernetes-Service med `externalTrafficPolicy: Cluster`, som lämnar varje anslutning till din ingress från en nods adress.

OneUptime hittar de som dina [anslutna molnkonton](/docs/telemetry/cloud-accounts) listar, och litar aldrig på adresserna de ansluter från, även när **Betrodda proxyservrar** listar dem:

- En regional eller regionsöverskridande proxy Network Load Balancer i Google Cloud: proxy-only-undernätet för dess region och VPC-nätverk, som alla lastbalanserare där delar, med dess IPv4-intervall och, när undernätet är dual-stack, dess IPv6-intervall. Så länge bara dina applikationslastbalanserare använder ett proxy-only-undernät kan inget annat finnas i det, och det är betrott som deras.
- En global extern eller klassisk proxy Network Load Balancer i Google Cloud: Googles front-ends.
- En AWS Network Load Balancer som inte bevarar klientens egen adress, från dess egna adresser, en i vart och ett av dess undernät, så allt annat av ditt i de undernäten som är en proxy fortfarande är betrott: en med en målgrupp av instanser eller IP-adresser över TCP eller TLS, vars bevarande av klient-IP är av (IP-mål har det av om du inte slår på det); en dual-stack-lastbalanserare, som lämnar en IPv6-klient till IPv4-mål från sin egen adress; eller en vars målgrupper OneUptime inte kunde läsa. Så länge dess egna adresser inte kan läsas är inget av dess undernät betrott.
- En AWS Classic Load Balancer med en TCP- eller SSL-lyssnare, från de undernät den finns i.
- En Azure Application Gateway med en TCP- eller TLS-lyssnare: dess undernät och dess offentliga adress.

**Betrodda automatiskt** listar dem under **Inte betrodda, även om de finns i listan**, var och en med varför. Bakom en av dem, behåll klientens egen adress på anslutningen: slå på bevarande av klient-IP, eller sätt en Application Load Balancer framför. AWS-lastbalanserare läses när ditt molnkontos inventering läses, så en ändring syns efter nästa läsning.

För en proxy som OneUptime inte kan se, stäng av **Privata adresser** på **Betrodda automatiskt**. Avstängt är en privat adress betrodd bara när den finns under **Betrodda proxyservrar** eller tillhör en av dina lastbalanserare, så lista först dina HTTP-proxyservrar i ditt nätverk: Tills du gör det skylls varje attack genom en av dem på den. Ett nytt projekt börjar med **Privata adresser** av. Ett projekt från före det fortsätter att lita på privata adresser som tidigare: **Betrodda automatiskt** säger vad det riskerar, och det gör även **Översikt** i Säkerhetshändelser, en gång, till den som får ändra det, tills det är av eller någon döljer meddelandet. En Projektägare, Projektadministratör eller Säkerhetsadministratör slår om det, och varje ändring finns i projektets granskningslogg.

Vad du än väljer blockeras en adress aldrig automatiskt när den kom genom en privat adress som varken finns i listan eller tillhör en av dina lastbalanserare: [automatisk respons](/docs/telemetry/security-automatic-response) lämnar den åt en person, och en playbooks steg **Blockera adress** väntar på godkännande, även ett vars godkännande är avstängt, och namnger proxyn den kom genom. Ett ärendes **Responsplan** säger det bredvid adressens blockering: vilken proxy den kom genom, varför OneUptime inte litar på den proxyn och hur du listar den. En person som blockerar den därifrån avgör själv. Finns en privat HTTP-proxy du har framför, lista den under **Betrodda proxyservrar**, så agerar automatisk respons på det den vidarebefordrar.

#### Åtkomstloggar som slutar med X-Forwarded-For

Bakom en lastbalanserare loggar många webbservrar den vidarebefordrade adressen sist, som nginx eget format `main` gör:

```nginx
log_format main '$remote_addr - $remote_user [$time_local] "$request" '
                '$status $body_bytes_sent "$http_referer" '
                '"$http_user_agent" "$http_x_forwarded_for"';
```

En rad säger aldrig vad dess fält är, så dess sista fält läses som `X-Forwarded-For` först när du slår på **Loggar slutar med X-Forwarded-For** på **Åtkomstloggar** under **Fler inställningar**, och då bara:

- när radens första fält är en proxy du litar på: En rad från en klient som nådde din webbserver direkt är den klientens;
- i formatet combined, med exakt ett fält inom citattecken efter user agent och inget efter det;
- när det fältet är `-` eller en lista med adresser vars sista saknar port.

Låt det vara avstängt när ditt format slutar med en annan header som innehåller en adress, som `X-Real-IP`, eller när din webbserver skriver headers utan att escapa deras citattecken, som `morgan` för Express gör: En begärans egen user agent skulle då kunna lägga till ett fält. En JSON-åtkomstlogg behöver inget reglage, eftersom dess fält har namn.

#### Ditt eget loggformat

Om dina webbservrar placerar `X-Forwarded-For` någon annanstans än sist, ange deras format: **Loggformat** på **Åtkomstloggar** under **Fler inställningar**. Klistra in ditt `log_format` för nginx så som din `nginx.conf` skriver det, eller utgå från ett känt format, nginx `main` eller ingress-nginx `upstreaminfo`. Till exempel ett format som efter headern loggar hur lång tid varje begäran tog:

```nginx
log_format timed '$remote_addr - $remote_user [$time_local] "$request" '
                 '$status $body_bytes_sent "$http_referer" '
                 '"$http_user_agent" "$http_x_forwarded_for" $request_time';
```

Varje rad i ditt format läses fält för fält: adressen som anslöt från `$remote_addr`, och `X-Forwarded-For` från `$http_x_forwarded_for`, var formatet än placerar den. Den läses som alla `X-Forwarded-For`: bara när `$remote_addr` är en proxy du litar på, och från höger. Inget annat fält tas någonsin för någon av dem, och en rad som inte är i ditt format läses som förut, där **Loggar slutar med X-Forwarded-For** avgör dess sista fält.

- nginx escapar citattecknen som en klient skickar, som `\x22`, så varje citattecken på en rad hör till ditt format. En rad med fler citattecken än ditt format, som en server som inte escapar dem skriver (`escape=none`, `morgan` för Express), är ingen rad i ditt format, och inget i den läses som en sådan.
- **Loggformat** avvisar ett format vars `X-Forwarded-For` eller `$remote_addr` inte kan skiljas från fälten bredvid, som en header utan citattecken mellan två fält som en klient skriver, och säger att du ska sätta den inom citattecken, som `"$http_x_forwarded_for"`.
- ingress-nginx `upstreaminfo` loggar ingen `X-Forwarded-For`, så varje rads klient är dess `$remote_addr`. Om en Application Load Balancer eller en annan HTTP-proxy står framför den, lägg till `"$http_x_forwarded_for"` i din `log-format-upstream` för att läsa klienten som den vidarebefordrade. Bakom en Network Load Balancer, som skickar vidare headern som klienten skrev, ska du låta bli.
- När nginx själv sätter `$remote_addr` från `X-Forwarded-For`, med sin realip-modul eller ingress-nginx `use-forwarded-headers`, tror den på vem som helst som `set_real_ip_from` eller `proxy-real-ip-cidr` anger, och standardvärdet i ingress-nginx anger alla. Logga adressen som verkligen anslöt, `$realip_remote_addr`, bredvid `$http_x_forwarded_for`: Säkerhetshändelser läser då `$realip_remote_addr` som anslutningen, `$remote_addr` bara som ett påstående, och avgör med dina betrodda proxyservrar.

En Projektägare, Projektadministratör eller Säkerhetsadministratör anger det, och varje ändring finns i projektets granskningslogg.

#### HAProxys egna loggar

Raderna från `option httplog` och `option httpslog` läses så som HAProxy skriver dem, även bakom syslog-headern som rsyslog lägger till i `/var/log/haproxy.log`, och behöver inget **Loggformat**: Ett format som du har angett för dina webbservrar lämnar dem som de är. Varje händelse nämner klienten, vad HAProxy svarade och förfrågan, och sparar frontend, backend och server i `haproxy.frontend_name`, `haproxy.backend_name` och `haproxy.server_name`.

- HAProxy skriver adressen som anslöt till den. Bakom en lastbalanserare ska HAProxy i stället skriva klienten: Ta emot PROXY-protokollet från lastbalanseraren (`accept-proxy` på dess `bind`-rad), eller sätt klienten från lastbalanserarens `X-Forwarded-For` med `http-request set-src`, bara för lastbalanserarens anslutningar. Inget som en förfrågan bär med sig, till exempel en header som HAProxy har fångat, läses som klienten.
- Storleken som HAProxy loggar räknar med headrarna, så ett 200-svar på en fil med hemligheter, till exempel `/.env`, säger ingenting om vad som skickades, och blir ingen händelse. Åtkomstloggen från webbservern bakom HAProxy registrerar storleken på det den skickade.

### Dold av en rensningsregel

En IP-adressregel som raderar eller maskerar dina loggar eller spår döljer adressen som en attack kom från innan Säkerhetshändelser läser dem. Händelsen sparas ändå, utan adress, och överallt där den skulle namnge adressen säger den att en scrub-regel dolde den:

- **Käll-IP** i händelsens panel namnger regeln som dolde adressen när den kan, som en länk till **Scrub-regler** för loggarna eller spåren. Filtret bredvid visar varje händelse vars adress en scrub-regel dolde.
- **Mål-IP** säger detsamma när en regel dolde vart en anslutning gick: en brandväggs destination, eller vart data skickades. Filtret bredvid visar varje händelse vars måladress en scrub-regel dolde.
- **Vad som hände sedan** säger att förfrågan kom från en adress som en scrub-regel dolde, och **Kampanjer** samlar sådana förfrågningar i en egen rad.
- Ett ärende vars händelser alla har tappat sin adress säger det i sin **Responsplan**: i stället för att blockera adressen ber den dig hitta den i loggarna från din lastbalanserare eller brandvägg och blockera den där, med **Öppna scrub-regler**.
- **Översikt** namnger regeln som döljer adresserna som Säkerhetshändelser läser, också med **Öppna scrub-regler**.

En regel som hashar sparar adressen åt Säkerhetshändelser, så händelsen namnger den, om inte dess token är äldre än 30 dagar eller skapades innan tokens hade en nyckel: se [Rensa känsliga data](/docs/telemetry/drop-filters-and-scrub-rules#rensa-känsliga-data). Sök efter `@oneuptime.request.client_address_hidden:scrub-rule` för att hitta dessa händelser. Det regeln lämnade i adressens ställe, till exempel `[REDACTED]`, finns i `oneuptime.request.client_address_scrubbed`. Sök efter `@oneuptime.target_address_hidden:scrub-rule` för en destination.

En detektionsregel som räknar per adress bör, precis som regelbibliotekets regler, räkna per `principalIp` eller `targetIp`, som namnger adressen bakom token från en regel som hashar. Ett formats eget adressfält, till exempel `openstack.audit.initiator_address` eller `asa.src_ip`, innehåller bara en adress som står i loggen, så det förblir tomt överallt där en scrub-regel dolde adressen.

En regel som raderar eller maskerar en användare döljer den på samma sätt: där händelsen skulle namnge användaren säger **Källanvändare** eller **Målanvändare** att en scrub-regel dolde den. Där Säkerhetshändelser läser en användare sparar en regel som hashar användaren åt den: en begärans `enduser.id` eller `user.id`, ett AI-anrops användare och en användare som en loggrad namnger, till exempel principal i en granskningslogg från molnet. Så händelsen namnger användaren bakom token, ett ärende om användaren namnger kontot, och en playbook kan agera på det som på vilken annan användare som helst. Det regeln lämnade finns i `oneuptime.principal_user_hashed_as` eller `oneuptime.target_user_hashed_as`, så att du kan hitta användaren i dina loggar och spår, som bara innehåller token. En token som ingen användare har sparats för, till exempel en som skapades innan tokens hade en nyckel, förblir händelsens användare: regler räknar den som ett konto, och ingen playbook agerar på den. Ett ärende vars händelser alla har fått sin användare dold säger det i sin **Responsplan**: i stället för att stänga av kontot ber den dig hitta det i loggarna från din identitetsleverantör eller din egen app, med **Öppna scrub-regler**.

Händelsens panel säger det under användaren den nämner i **Källanvändare** och **Målanvändare**: ”Hashad i dina loggar som …”, eller ”Hashad i dina spår som …” för en användare läst från dina spårningar, där … är token. Token är en länk som söker efter den i dina loggar eller spårningar, från en dag före händelsen till en dag efter, i fältet som användaren lästes från: en loggrads brödtext eller ett av dess attribut, eller ett spans attribut, till exempel `user.id` eller ett AI-anrops användare. Det fältet finns i `oneuptime.principal_user_hashed_field` eller `oneuptime.target_user_hashed_field`. En användare som raderats på begäran visar i stället **Raderad på begäran**, och händelsen visar deras token: se [Radera en person](#radera-en-person).

## Utforska säkerhetshändelser

**Händelser** är en telemetriutforskare som utforskarna för loggar och spår: ett diagram över fönstrets händelser efter allvarlighetsgrad, en sidopanel med facetter, listan och en panel med varje fält och attribut i händelsen du öppnar. Fönstret, filtren och sökningen finns alla i URL:en, så en filtrerad vy kan delas och överlever en omladdning.

### Sök

Sökfältet talar samma språk som de andra telemetriutforskarna (se [Söksyntax](/docs/telemetry/search-syntax)):

| Syntax | Betyder | Exempel |
| --- | --- | --- |
| fritext | Meddelandet innehåller den | `failed logon` |
| `"quoted phrase"` | Håll ihop orden | `"brute force"` |
| `<field>:<value>` | Ett typat fält | `severity:Critical` |
| `@<attribute>:<value>` | Ett källattribut | `@threat.matched:true` |
| `-<filter>` | Inte detta | `-severity:Informational` |
| `<field>:(a OR b)` | Vilket som helst av de här värdena | `severity:(High OR Critical)` |
| `<field>:a*` | `*` är vilken text som helst, `?` ett tecken | `host:web-*` |
| `@<attribute>:*` | Attributet finns | `@threat.indicator_id:*` |
| `@<attribute>:~text` | Attributet innehåller texten | `@finding_info.title:~ransom` |
| `<field>:%<watchlist>%` | Fältet finns på en [bevakningslista](#bevakningslistor) | `user:%vip_users%` |

Ett fält är antingen ett kort namn (`severity`, `class`, `category`, `activity`, `status`, `vendor`, `product`, `rule`, `user`, `host`, `ip`, `targetuser`, `targethost`, `targetip`, `processname`, `commandline`, `parentprocessname`, `observable`, `tactic`, `technique`, `requestoutcome`, `trace`, `session`) eller fältets eget namn, till exempel `severityName` eller `principalHost`. Alla andra namn läses som ett källattribut. `observable:<value>` hittar varje händelse som nämner ett värde, oavsett på vilken sida av aktiviteten det fanns.

### Facetter

Sidopanelen räknar fönstrets händelser efter **Källa**, **Allvarlighetsgrad**, **Resultat av begäran**, **Händelseklass**, **Kategori**, **Aktivitet**, **Status**, **Leverantör**, **Produkt**, **Detektionsregel**, **Källanvändare**, **Källvärd**, **Process** och **Överordnad process**. Klicka på ett värde för att bara behålla dess händelser, eller på minustecknet bredvid för att utesluta dem. Klicka igen för att ångra. Diagrammet och varje räkning beskriver exakt händelserna i listan.

### Vad som hände sedan

En händelse läst från en loggrad som skrevs inuti en spårad förfrågan följs in i den förfrågan. Dess panel visar hur långt förfrågan kom (**Avvisad**, **Nådde appen**, **Fel** eller **Nådde databasen**), vem som skickade den, och länkar till dess spårning, dess undantag, dess sessionsuppspelning och själva loggraden. En loggrad, en spårning och ett undantag som är del av en attack säger det också på sina egna sidor.

### En känslig fil som din webbplats levererade

En förfrågan efter en fil som innehåller hemligheter, till exempel `/.env`, `/.git/config`, `/.aws/credentials` eller en kopia av `wp-config.php`, är en läcka när din webbplats besvarade den med själva filen: den som frågade har nu dess lösenord, nycklar och token. En ensidesapp besvarar varje sökväg den inte har med sin egen sida och en 200, så en 200 säger det aldrig ensam. OneUptime läser vad svaret innehöll:

- En typ som ingen webbsida har, till exempel `text/plain` eller `application/octet-stream`: själva filen.
- En webbsida, eller JSON för en fil som inte är JSON: din webbplats egen sida.
- Ingenting i det: inget togs.
- En storlek och ingen typ, som en webbservers åtkomstlogg registrerar det: själva filen när ingen annan sökväg fick den storleken och din webbplats svarar 404 för de sökvägar den inte har, och din webbplats egen sida när samma storlek besvarade två olika sökvägar. En förfrågan utan något bredvid sig, till exempel en skanners ensamma `/.env`, bedöms efter vad din webbplats svarade det senaste dygnet. När inget avgör det blir förfrågan ingen händelse.

En levererad fil är kritisk, och regeln **Sensitive file served** i regelbiblioteket öppnar ett ärende om den, med steg för att ta bort filen och byta ut det den innehåller. Var och en av dessa förfrågningar räknas också mot **Scanning for sensitive files**, även en ensidesapps. En administratörssida som din webbplats levererar, till exempel WordPress, är aldrig en sådan, och `wp-config.php` som WordPress körde är din webbplats egen. Cloudflares brandväggshändelser säger inte vad din ursprungsserver skickade, så en förfrågan som Cloudflare släppte igenom räknas bara mot skanning. En händelses panel säger vad din webbplats skickade under **Vad som hände sedan**. Ett projekt som slog på de rekommenderade reglerna innan **Sensitive file served** var en av dem, och som kör alla de andra, fick den vid uppgraderingen, och **Översikt** säger det.

### Campaigns

**Kampanjer** listar varje adress som skickade attackförfrågningar som en rad, med attacktyperna, verktygen och förfrågningarna den skickade, och hur många som kom igenom. Adresserna vars förfrågningar nådde din app kommer först. En rad som din blocklista redan håller säger till när den är blockerad eller utmanad, och nämner intervallet eller nätverket som håller den.

För att blockera flera angripare på en gång markerar du deras rader och trycker på **Blockera adresser**. En enda dialog listar varje adress som den blockerar och varje adress som den utelämnar, med skälet: redan blockerad, en av dina egna eller en skyddad, en som en inloggad användare har använt de senaste 30 dagarna, eller en som OneUptime inte kunde kontrollera. Den blockerar i 24 timmar om du inte väljer en annan längd, eller utmanar med **Utmana i stället**, och varje blockering hamnar på din [blocklista](/docs/telemetry/security-cases#blocklista) som din.

**Gruppera efter nätverk** samlar adresserna från ett nätverk på en rad: efter dess ASN där händelserna från din [Cloudflare](/docs/integrations/cloudflare)-anslutning anger ett, och annars efter dess /24 för IPv4 eller dess /48 för IPv6. Ett ASN:s rad listar intervallen som dess adresser skickade från. **Utmana det här nätverket** säger vad det kommer att göra, var och hur länge, innan det gör det: 24 timmar om du inte väljer en annan längd, och nästa steg på stegen för ett nätverk som har utmanats tidigare. Cloudflare håller ett intervall i sin utmaningslista, och ett ASN som en IP Access Rule, som alla planer har. **Visa begäranden** på ett nätverks rad öppnar det som nätverket skickade i **Händelser**: ett ASN:s efter det ASN som dess Cloudflare-händelser bär, och ett intervalls som en sökning efter dess adresser, till exempel `ip:203.0.113.*`, som du kan ändra.

- Ett nätverk som innehåller en adress som en inloggad användare har använt de senaste 30 dagarna, eller en av dina egna, utmanas aldrig, och dialogen nämner vem eller vad.
- Ett intervall som är bredare än ett /24 (ett /48 för IPv6), och ett helt ASN, kräver en Säkerhetsadministratör, en Projektadministratör eller en Projektägare. Ett ASN:s rad erbjuder också vart och ett av dess intervall, som alla som får blockera kan utmana.
- När OneUptime inte kan avgöra vem som använder ett nätverk, eftersom det är ett helt ASN eller eftersom en scrub-regel döljer klientadresser, kan bara en Säkerhetsadministratör, en Projektadministratör eller en Projektägare utmana det, efter att ha kryssat i att de vet det.
- Inget blockeras eller utmanas så länge Säkerhetshändelser är avstängd på servern.

### Korrelera

**Korrelera** ritar händelserna runt en värd, en användare eller en IP-adress: deras händelseklasser runt det du sökte efter, markerade med sin värsta allvarlighetsgrad, och de andra värdena från samma händelser på den yttre ringen. Klicka på en klass för att lista dess händelser, eller på ett värde för att korrelera på det härnäst. Varje observable i en händelses panel under **Händelser** öppnar **Korrelera** på den.

## Hunts

En hunt är en sökning i dina säkerhetshändelser som sparats med ett namn: sökfältets text, sidopanelens filter och hur långt bakåt den tittar. Öppna den igen med ett klick, kör den enligt ett schema som aviserar personer när den hittar något, och spara händelserna den hittar i ett ärende.

### Spara en sökning som en hunt

Sök och filtrera under **Händelser** tills listan visar det du letar efter, öppna sedan **Hunts** i verktygsfältet och välj **Spara som hunt**. Ge den ett namn, välj om den körs enligt ett schema, så öppnas dess sida. **Händelser → Hunts** listar projektets hunts, var och en med sin sökning, hur ofta den körs, vem den aviserar och vad dess senaste körning hittade; **Skapa Hunt** tar där sökningen som du skulle skriva den under **Händelser**. Ett projekt kan ha upp till 200 hunts. En sökning kan läsa en [bevakningslista](#bevakningslistor), som `user:%vip_users%` gör, och en hunt som läser en lista som projektet inte har avvisas när du sparar den.

En hunts sida är dess sökning, öppnad i händelseutforskaren. Ändra sökningen eller filtren där, så erbjuder huntens rubrik **Spara ändringar** och **Kasta ändringar**. **Redigera** ändrar dess namn, dess sökning, hur långt bakåt den tittar, dess schema och vem den aviserar, och **Ta bort hunt** finns i dess meny. Från Säkerhetsmedlem och uppåt kan man spara, ändra och ta bort hunts, och en Säkerhetstittare kan öppna dem.

En hunt som sparats med filter från sidofältet under Händelser visar dem i **Redigera** under **Filter**, så som Händelser ritar dem, vart och ett med ett x för att ta bort det. Lägg till filter på huntens sida, från sidofältet.

### Börja från Huntbiblioteket

**Händelser → Huntbibliotek** listar färdiga hunts för det säkerhetsteam oftast letar efter, som misslyckade inloggningar, kodad PowerShell, AWS-rotkontot och skal som öppnats i Kubernetes-poddar. Var och en visar vad den hittar, dess sökning som du skulle skriva den under **Händelser**, och om de händelser den läser kommer in, så som **Regelbibliotek** gör för sina regler. Begränsa dem efter **Huntkategori**, **Data** och **Status**, eller sök bland dem.

**Prova** öppnar sökningen under **Händelser** över huntens tidsfönster och sparar ingenting. **Lägg till** sparar den direkt som en av projektets hunts, namngiven och beskriven på ditt språk och utan schema, som varje ny hunt. Därefter står det **Tillagd**, och **Öppna** öppnar den, där du kan ge den ett schema.

### Kör en hunt enligt ett schema

| Schema | Körs |
| --- | --- |
| **Inte schemalagd** | Bara när du öppnar den |
| **Varje timme**, **Var 6:e timme**, **Varje dag**, **Varje vecka** | Av sig själv, så ofta |

En schemalagd hunt aviserar de personer och team som du väljer under **Avisera**: minst en och högst 50 totalt. Varje körning:

- läser händelserna som kom in efter körningen innan, fram till för två minuter sedan, oavsett när de inträffade, så att varje händelse söks igenom en gång, även en som kommer sent. Den första körningen läser från när schemat sattes eller sökningen senast ändrades, och efter ett avbrott tar en körning igen högst en dag mer än sitt intervall. En händelse som kommer mer än en dag efter att den inträffade sparas och går att söka i, men ingen körning räknar den.
- räknar händelserna som dess sökning hittar där, precis som **Händelser** skulle lista dem, och läser bara det som personen den körs som får läsa.
- aviserar, när den hittar händelser, de personer som hunten nämner, och medlemmarna i de team den nämner, som får läsa hunts och säkerhetshändelser.

En körning öppnar inget ärende och utlöser inget larm: skriv det som ska öppna ärenden som en [detektionsregel](#detektionsregler). En körning vars sökning tar för lång tid, eller som inte kan läsa händelserna, säger varför på hunten och försöks igen inom en timme, från där den slutade.

En schemalagd hunt körs som den person som senast satte dess schema, ändrade dess sökning eller sparade den med **Redigera**. En API-nyckel kan inte sätta ett schema. När den personen lämnar projektet eller inte längre får läsa säkerhetshändelser, säger hunten det: öppna **Redigera** och spara den för att köra den som dig.

### Körningshistorik

Varje schemalagd körning sparas i 90 dagar. **Körningshistorik**, i slutet av raden som säger vad en hunts körningar hittade, listar dem med den senaste först: när var och en kördes och när händelserna den sökte i kom in, sedan hur många den hittade, med **Visa dem** för att öppna just de händelserna på huntens sida; att den inte hittade något; eller varför den inte kunde köras. Den som kan öppna en hunt kan läsa dess körningar.

### Vem som aviseras

Aviseringen **En hunt hittade säkerhetshändelser** nämner hunten och dess sökning, hur många händelser körningen hittade och när de kom in, i din tidszon och i det tidsformat du valde i [din profil](/docs/introduction/your-account#redigera-dina-uppgifter), och länkar till huntens sida för just de händelserna: filtret **Kommit in** över dagen före dem, som du kan ta bort för att se allt annat från den tiden; inga av händelsernas egna ord finns i den. Alla får den via e-post och push och väljer dess kanaler under **Användarinställningar → Aviseringsinställningar**. Liksom andra rutinmejl kan den hållas tillbaka i en [mejlsammanställning](/docs/emails/notification-rollup).

För att posta det hunts hittar i Slack, Microsoft Teams, Mattermost eller Matrix lägger du till en regel i **Regler för hunts** under **Produkter → Säkerhetshändelser → Arbetsyta → Slack** (eller **Microsoft Teams**, **Mattermost** eller **Matrix**), under reglerna som postar [säkerhetsärenden](/docs/telemetry/security-cases#posta-i-kanaler-i-slack-microsoft-teams-mattermost-och-matrix). En regel anger kanalerna att posta i (och i Microsoft Teams chattarna) och, om du vill, de hunts den gäller för, efter **Huntens namn**: ett namn som är din text, innehåller den, börjar eller slutar med den. Varje gång en schemalagd körning hittar händelser postar den hunten, dess sökning, hur många händelser och när, med en länk till dem, och inga av en händelses egna ord. En huntregel sätts upp av en roll som får sätta upp säkerhets-playbooks, som Projektägare, Projektadministratör eller Säkerhetsadministratör.

### Spara händelser i ett ärende

Markera händelser under **Händelser** eller på en hunts sida och välj **Massåtgärder → Lägg till i ärende**, eller öppna en händelse och välj **Lägg till i ärende**. Välj ett öppet ärende efter nummer eller titel. Upp till 100 händelser åt gången.

OneUptime läser varje händelse igen som dig och sparar den som den var på ärendets sida **Bevis**, så att ärendet fortfarande visar den efter att händelsens lagringstid har gått ut. En händelse som du inte får läsa sparas inte, och en som ärendet redan sparar lämnas som den är. En händelse som hittats via en hunt nämner hunten, och **Visa händelse** öppnar den som den sparades.

Hunts har samma REST-API som resten av OneUptime, under `/security-hunt`, och `POST /security-case-evidence/add-events` sparar händelser i ett ärende. En hunts körningar läses under `/security-hunt-run`. Se [API-referens](/docs/api-reference/api-reference).

## Detektionsregler

En detektionsregel är en [Sigma](https://sigmahq.io/)-regel, ett öppet YAML-format för att beskriva misstänkt aktivitet, som OneUptime kör enligt ett schema mot dina händelser, eller på varje händelse så fort den kommer in. När den träffar öppnar den ett [ärende](/docs/telemetry/security-cases) eller lägger träffen i ett som redan är öppet, öppnar ett larm, eventuellt en incident, och skriver ett Detection Finding tillbaka bland händelserna. **Regelbibliotek** har färdiga regler att utgå från.

```mermaid title="Så löser en detektionsregel ut"
flowchart TB
    tick["Varje minut: regler<br/>vars intervall har gått"] --> query["Händelser sedan<br/>regelns senaste körning"]
    query --> count["Räknade per värde av<br/>Group By Field"]
    count --> check{"Når räkningen<br/>Match Count Threshold?"}
    check -->|"Ja"| fire["Ett ärende, ett larm,<br/>en eventuell incident<br/>och ett Detection Finding"]
    check -->|"Nej"| wait["Ingenting förrän<br/>nästa körning"]
```

### Skapa en regel

:::steps
1. Öppna **Produkter → Säkerhetshändelser → Detektioner → Detektionsregler** och klicka på **Skapa Detektionsregel**.
2. Klistra in regelns YAML i **Sigma-regel (YAML)** under **Sigma-regel**. Den tolkas när du sparar, så ett fel visas i formuläret.
3. **Namn** fylls i från regelns `title`: skriv över det för att kalla regeln något annat. En ny regel körs; **Aktiverad** finns i dess redigeringsformulär.
4. Låt **Öppna ett ärende vid matchning** vara påslaget under **Vid träff** för att samla regelns träffar i ärenden, efter värdet som regeln grupperar efter.
5. Välj under **Larm och incidenter** vad en träff mer ska utlösa: **Skapa ett larm** (standard), **Deklarera en incident**, **Båda** eller **Ingetdera**, med valfri **Larmallvar** eller **Incidentallvar**.
6. **Fler fält** innehåller **Beskrivning**, **Skriv Detection Finding vid matchning** (på), **Kör i realtid** (av), hur träffar räknas och **Responssteg**: vad som ska göras när regeln öppnar ett ärende, varje steg under den del av ärendets responsplan som du väljer, högst 10. Dra ett steg i dess handtag, eller använd **Flytta upp** och **Flytta ned**: ärendets plan visar varje dels steg i den ordning du ger dem. Se [Utvärderingsinställningar](#utvärderingsinställningar).
:::

En första regel, som träffar misslyckade inloggningar utanför `10.x.x.x`:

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

### Vad en regel kan uttrycka

OneUptime kör den booleska kärnan i Sigma:

- Urval är fältmappningar (varje fält måste träffa; en lista med värden träffar vilket som helst av dem) eller nyckelordslistor, som träffar var som helst i meddelandet.
- Villkor kombinerar urval med `and`, `or`, `not` och parenteser, eller med `1 of selection_*`, `all of selection_*`, `any of them` och `all of them`.
- Fältmodifierare: `contains`, `startswith`, `endswith`, `all`, `re`, `cased`, `gt`, `gte`, `lt`, `lte`, `cidr`, `exists`, `windash` och `expand`, som läser en [bevakningslista](#bevakningslistor). Text jämförs utan hänsyn till versaler och gemener, om du inte lägger till `cased`. Ett fält med flera värden, som `observables`, träffar när något av dem gör det.
- Ett fält är ett typat fält (`principalUser`), en vanlig Sigma-stavning av ett (`CommandLine`, `src_ip`, `Hostname`) eller vilken attributnyckel som helst, stavad som i händelsen (`threat.matched`).
- `Image` och `CommandLine` läser den process som händelsen handlar om, vid en processtart den som startade (`processPath`, `processCommandLine`), och `ParentImage` och `ParentCommandLine` den process som startade den (`parentProcessPath`, `parentProcessCommandLine`). `principalProcess` är den process som agerade, vilket vid en start är den överordnade.
- `level` anger allvarlighetsgraden: `informational`, `low`, `medium`, `high` eller `critical`, och `medium` när den saknas. ATT&CK-ID:n i `tags` (`attack.t1110`, `attack.ta0006`) fyller i fyndets MITRE-fält.

Aggregeringar som `| count() by principalIp > 5` avvisas när du sparar: använd en [korrelationsregel](#korrelationsregler), eller **Grupperingsfält** och **Tröskel för antal träffar**, i stället. `logsource` är bara informativ och begränsar ingenting: lägg det filtret i ett urval, till exempel `className: Authentication`. En `timeframe` ignoreras, eftersom regelns intervall bestämmer dess fönster.

### Korrelationsregler

En [Sigma-korrelation](https://sigmahq.io/docs/meta/correlations.html) utlöses av flera händelser tillsammans i stället för en. Klistra in den i **Sigma-regel (YAML)** tillsammans med reglerna den läser, som YAML-dokument åtskilda av `---`, eller namnge regler som projektet redan har med deras Sigma-`name` eller -`id`. **Regelbibliotek** har färdiga, till exempel misslyckade inloggningar följda av en lyckad.

| Typ | Utlöses när | Visas som |
| --- | --- | --- |
| `event_count` | En grupp når ett antal händelser inom `timespan` | Antal händelser |
| `value_count` | En grupp visar ett antal olika värden för ett fält inom `timespan` | Olika värden |
| `temporal` | Varje regel matchar för samma grupp inom `timespan`, i valfri ordning | Händelser tillsammans |
| `temporal_ordered` | Reglerna matchar i sin ordning för samma grupp inom `timespan` | Sequence |
| `new_value` | En grupp visar ett värde för ett fält som den inte har visat inom `timespan` | First seen |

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

- En grupp är värdet av fälten i `group-by`, till exempel en adress. Räkningar är rullande: en skur som två körningar delar räknas ändå hel inom sitt `timespan`, som är högst 24 timmar.
- `new_value` är OneUptimes egen typ, eftersom Sigma saknar en korrelation för "först sedd": den jämför med upp till 30 dagars historik. `value_sum`, `value_avg`, `value_percentile` och `value_median` avvisas när du sparar.
- Kolumnen **Typ** i **Detektionsregler** visar varje regels slag, och formuläret säger i en mening vad regeln letar efter.

### Utvärderingsinställningar

| Fält | Vad det gör |
| --- | --- |
| **Utvärderingsintervall (minuter)** | Hur ofta regeln körs: hela minuter, 1 till 1440. Formuläret för en ny regel börjar på 5. I realtid längden på de fönster som en räknande regel läser. |
| **Kör i realtid** | Av för en ny regel. När den är på kontrollerar regeln varje händelse när den kommer in i stället för vid varje intervall; se [Realtidsregler](#realtidsregler). |
| **Grupperingsfält** | Valfritt. Träffar som delar det här fältets värde, till exempel `principalHost`, räknas, larmas och dedupliceras tillsammans: ett larm per värd i stället för hundratals. |
| **Fält för unik räkning** | Valfritt. Räkna de olika värdena i det här fältet i stället för de träffande händelserna. Tomma värden räknas inte. |
| **Tröskel för antal träffar** | En grupp löser bara ut när dess räkning når det här talet inom ett fönster av regelns intervall: 1 till 1000000, och 1 löser ut vid varje träff. |

Group By och Distinct Count tar samma fältnamn som regeln. Med dem säger tröskeln ”så här många, från samma sak, i ett fönster”, utan någon monitor ovanpå:

| Mål | Group By Field | Distinct Count Field | Tröskel |
| --- | --- | --- | --- |
| Larma vid varje träff | Tomt | Tomt | 1 |
| Ett larm per värd | `principalHost` | Tomt | 1 |
| Brute force: 5 misslyckade inloggningar från en IP | `principalIp` | Tomt | 5 |
| Password spraying: en IP som misslyckas mot 5 olika konton | `principalIp` | `principalUser` | 5 |
| Portskanning: en IP som når 20 olika portar | `principalIp` | `targetPort` | 20 |

En regel med ett **Grupperingsfält** som behöver mer än en händelse i en grupp, genom ett tröskelvärde över 1 eller ett **Fält för unik räkning**, utelämnar händelserna som saknar värde för dess fält: Räknade skulle de alla läggas ihop som ett värde, varje misslyckad inloggning utan adress som en IP-adress. En regel som utlöses av varje händelse fortsätter att utlösas för dem. **Detektionsregler** visar under en regels namn hur många av det senaste dygnets matchande händelser den inte kunde räkna, och raden öppnar varför: hur många som saknade värde, och hur många av dem en scrub-regel dolde, med **Öppna scrub-regler**. En regel som inte kunde räkna något av det den matchade kan inte utlösas, och dess **Status** säger **Kräver uppmärksamhet**. **Kör på tidigare händelser** säger detsamma för perioden den läser.

### När en regel körs

OneUptime kontrollerar varje minut om det finns aktiverade regler vars intervall har gått sedan deras senaste körning. Varje körning läser händelserna som kom fram till OneUptime mellan den föregående körningen och för två minuter sedan, oavsett när de hände, och går sedan vidare. De två minuterna ger utrymme åt händelser som fortfarande skrivs:

- En räknande regel och en korrelation räknar i fönster lika långa som intervallet, efter varandra enligt klockan: med ett intervall på 10 minuter hamnar misslyckanden kl. 09:58 och 10:01 i olika fönster och räknas var för sig, så lämna marginal när du väljer en tröskel.
- Efter ett uppehåll, till exempel ett worker-avbrott eller en regel som slagits på igen, täcker nästa körning hela uppehållet, upp till de senaste 24 timmarna.
- Medan händelser som har kommit in väntar på att sparas, till exempel medan ClickHouse inte tar emot nya data, läser reglerna bara det som kom in före den äldsta av dem och fortsätter därifrån när den har sparats, så att ingen missas. De väntar upp till en timme på en server som ligger efter medan en annan sparar, och upp till ett dygn medan ingen gör det. Därefter fortsätter de, och regelns **Senaste fel** säger i ett dygn vilken tid som inte lästes helt. Kontroller mot hotdata, hunts, vidarebefordran och kontrollerna av dina loggar, spår och nätverksflöden väntar på samma sätt.
- En körning som misslyckas, till exempel en som tar för lång tid eller inte kan skriva ett ärende, ett larm eller en incident, lämnar regeln där den var: dess **Status** säger **Körningen misslyckades**, och den görs om vid nästa intervall, eller inom en timme om intervallet är längre. Körningen som lyckas läser allt som kommit in sedan den senaste som lyckades, hur länge sedan det än var, en dag i taget. Varje träff öppnar sitt ärende, sitt larm och sin incident en gång, hur ofta körningen än görs om. Det som fortfarande inte kan skrivas efter tre körningar eller fler ges upp så att regeln går vidare, och dess **Senaste fel** säger i ett dygn vad som saknas.
- En händelse som kommer in sent läses ändå en gång av nästa körning och räknas i det fönster den hände i: en grupp löser ut när dess fönster når räkningen, och högst en gång per fönster. En händelse som kommer in mer än ett dygn efter att den hände lagras och är sökbar, men regelns körningar läser den inte; **Kör på tidigare händelser** gör det. Det är avsiktligt, så att en inläsning av historik inte öppnar larm om det förflutna: när någon har kommit in så sent de senaste 7 dagarna säger ett meddelande ovanför reglerna hur många, från vilka källor och när de hände, och öppnar **Kör på tidigare händelser** över den tiden.
- Varje grupp som når tröskeln blir ett Detection Finding, upp till 10 000 per körning. Larm, incidenter och ärenden öppnas för de 100 med högst räkning; resten delar ett ärende om regeln, och regelns **Senaste fel** säger hur många grupper som träffade.

### Realtidsregler

Alla regler utom en med modifieraren `re` kan köras i realtid i stället för enligt sitt intervall: slå på **Kör i realtid** under **Fler fält** i steget **Vid träff**. Varje händelse som OneUptime tar emot, från alla källor, kontrolleras då mot regeln när den kommer in:

- En regel som utlöses av en enda händelse, med en **Tröskel för antal träffar** på 1 och utan **Fält för unik räkning**, öppnar sitt ärende, sitt larm och sitt fynd inom några sekunder vid varje träff, och har inget intervall.
- En räknande regel och en korrelation räknar i de fönster som deras schema läser: efter varandra enligt klockan, vart och ett lika långt som **Utvärderingsintervall (minuter)**. En grupp löser ut i samma ögonblick som dess fönster når räkningen, även när händelsen som gör det kommer in sent, och högst en gång per fönster, så att en skur som fortsätter löser ut igen i nästa. En korrelations `timespan` rullar fortfarande över fönstren.
- Ett projekt kör högst 50 regler i realtid, eftersom varje händelse kontrolleras mot var och en.
- I **Detektionsregler** visar **Status** för en realtidsregel **Realtid**, och det gör även dess intervallkolumn, efter intervallet för en räknande regel. En kontroll som misslyckas, eller inte kan skriva det den hittade, visas under **Senaste fel**, precis som för en körning, och görs om i ungefär 40 minuter.
- När den slås på läser regeln först det som kommit in sedan den senaste körningen, så att inget hamnar mellan schemat och realtid. När den slås av går den tillbaka till sitt intervall, från två minuter innan.
- Inaktiverad och aktiverad igen läser en realtidsregel först tiden då den var avstängd, upp till de senaste 24 timmarna, som en schemalagd regel gör.
- Undantag och bevakningslistor gäller för den som för alla regler, och **Kör på tidigare händelser** läser den som vilken annan regel som helst.

### Allvarlighetsgrad

En regels `level` är allvarlighetsgraden för dess fynd: `informational`, `low`, `medium`, `high` och `critical` blir Informational, Low, Medium, High och Critical. Dess larm och incidenter får en av projektets allvarlighetsgrader, i den här ordningen:

1. Regelns **Larmallvar** (eller **Incidentallvar**), när den är angiven.
2. Din allvarlighetsgrad som är uppkallad efter nivån, till exempel High, oavsett versaler och gemener.
3. Efter rang: regler med `critical` och `high` får din allvarligaste allvarlighetsgrad, de andra din minst allvarliga.

> [!TIP]
> Namnge dina larmallvarlighetsgrader efter Sigma-nivåerna (Critical, High, Medium, Low, Informational), så hamnar varje regel på rätt grad utan någon inställning per regel.

### Larm och fynd

Varje grupp som löser ut öppnar ett larm med titeln `[Detection] <rule name> — <group value>`, eller `[Detection] <rule name>` för en regel utan Group By Field. Så länge det är öppet öppnar fler träffar för den gruppen inget nytt. En regel ser bara träffar och kan inte avgöra att en attack har upphört, så dess larm förblir öppna tills någon löser dem.

Ett Detection Finding är en säkerhetshändelse av klassen `Detection Finding` (OCSF-klass 2004) från produkten `OneUptime Detections`, med regelns MITRE-taggar, gruppvärdet först i `observables` och de här attributen:

| Attribut | Värde |
| --- | --- |
| `oneuptime.detection.rule_id` | ID:t för regeln som löste ut |
| `oneuptime.detection.rule_name` | Regelns namn |
| `oneuptime.detection.match_count` | Hur många händelser som ligger bakom fyndet |
| `oneuptime.detection.distinct_count` | Hur många olika värden som ligger bakom det, för en regel med ett Distinct Count Field |
| `oneuptime.detection.group_value` | Gruppens värde, för en regel med ett Group By Field |
| `oneuptime.detection.sigma_id` | Sigma-regelns egen `id` |

Fynd är vanliga händelser: sök efter dem under **Händelser** och pivotera på dem i **Korrelera**. För att prova en ny regel i det tysta stänger du av alla åtgärder utom fyndet tills du litar på den.

### Undantag

Ett undantag är något en regel hoppar över eftersom du väntar dig det, som en sårbarhetsskanner, ett nattligt säkerhetskopieringsjobb eller ett planerat penetrationstest. Det tystar regeln för just den saken utan att stänga av den, och regelns andra träffar utlöses fortfarande. Alla undantag listas under **Produkter → Säkerhetshändelser → Detektioner → Regelundantag**: lägg till ett där med **Lägg till Regelundantag**, med **Lägg till undantag** i en regels rad, eller med **Lägg till undantag** i en detektions rad i ett ärende, som börjar med detektionens regel och det den utlöstes för.

| Det regeln hoppar över | Vad det träffar |
| --- | --- |
| **En entitet** | En användare, värd eller IP-adress, var en händelse än nämner den: som den som agerade (`principalUser`, `principalHost`, `principalIp`), som den som agerades mot (`targetUser`, `targetHost`, `targetIp`), eller bland dess `observables` |
| **Ett värde** | Värdet i ett fält, med fältet namngivet så som en regel namnger det: `processName`, `principalUser` eller en attributnyckel som `http.user_agent` |
| **Ett tidsfönster** | Alla händelser från **Börjar den** till **Slutar den**, högst 30 dagar isär |

- Värden träffar oavsett versaler och gemener, och `*` står för vilken följd av tecken som helst: `svc-*` hoppar över alla tjänstekonton, och `*.lab.example.com` alla värdar i en domän. En IP-adress kan vara ett intervall, som `10.20.0.0/16`. Ett värde som bara är `*` avvisas: stäng av en regel för att stoppa den.
- Händelser från OneUptimes egen granskningslogg namnger en projekt-API-nyckel i `principalUser` som `api-key:` följt av dess ID, så två nycklar med samma namn är två aktörer, och ingen playbook erbjuder en nyckel som en användare att stänga av. Nyckelns namn står kvar i händelsens meddelande och i `audit.api_key_name`. Ett undantag för en nyckels namn, som användare eller som värde för `principalUser`, hoppar fortfarande över alla nycklar med det namnet, och ett undantag för `api-key:` följt av nyckelns ID hoppar bara över den nyckeln.
- Varje undantag säger varför i sin **Orsak**, som alla som läser listan ser, och sparar vem som lade till det och när. En entitet eller ett värde kan ha ett datum i **Upphör**, varefter regeln ser det igen; ett tidsfönster slutar av sig självt.
- **Status** säger var vart och ett står: **Aktiv**, **Kommande** för ett fönster som inte har börjat, **Utgången** eller **Avslutad**. Under en regels namn i **Detektionsregler** räknar en rad dess aktiva undantag, och **Visa undantag** i regelns rad öppnar listan filtrerad på regeln.
- Överhoppade händelser lämnas utanför innan regeln räknar något, så de räknas aldrig mot dess **Tröskel för antal träffar** och öppnar inget ärende, larm, incident eller fynd. Undantag gäller för varje körning av regeln, korrelationer inräknade, och för **Kör på tidigare händelser**, men aldrig för en testattack, som kontrollerar att händelser kommer fram.
- En regel har högst 100 undantag. Den som får redigera detektionsregler lägger till, ändrar och tar bort dem, alla Security-roller kan läsa dem, och varje ändring sparas i projektets granskningslogg.

### Bevakningslistor

En bevakningslista är en lista som ditt team underhåller en gång och som varje regel kan läsa, som VIP-användare, kritiska värdar, kända skadliga filhashar eller adresserna som administratörer får logga in från. Alla listor finns under **Produkter → Säkerhetshändelser → Detektioner → Bevakningslistor**: Skapa en där med **Skapa Bevakningslista**, som frågar efter dess namn och vad den innehåller, eller lägg till en vanlig från **Börja med en vanlig lista**. En listas sida visar dess värden, och **Använd den här listan** ger ett urval som läser listan, att kopiera in i en regel, och sökningen som läser den under **Händelser** eller i en hunt.

En regel läser en lista med `expand` och listans namn mellan två `%`-tecken. Den här regeln utlöses när en administratör loggar in från en adress som inte finns på den tillåtna listan:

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

- En lista innehåller användare, värdar, IP-adresser, filhashar, domäner, URL:er, processer eller andra värden, valt när den skapas. Ett värde träffar oavsett versaler och gemener, och `*` står för vilken följd av tecken som helst: `svc-*` träffar alla tjänstekonton. En lista med IP-adresser tar också intervall som `10.20.0.0/16`, och en lista med filhashar MD5-, SHA-1-, SHA-256- och SHA-512-hashar.
- Lägg till värden ett i taget med **Lägg till Värde**, eller många på en gång med **Importera värden**: klistra in dem, eller välj en `.txt`- eller `.csv`-fil, ett värde per rad, med en valfri anteckning efter ett kommatecken. **Lägg till i listan** behåller värdena som redan finns på den, och **Ersätt listan** tar bort dem som importen inte har.
- Ett värde kan ha en **Upphör**: från och med då läser ingen regel, monitor, hunt eller sökning det, och OneUptime tar bort det från listan inom en minut. Lämnas fältet tomt finns värdet kvar tills någon tar bort det.
- **Exportera värden** hämtar en listas värden som en CSV-fil med kolumnerna `value`, `note` och `expires`, som **Importera värden** läser in igen. En fil vars första rad nämner dessa kolumner ger varje värde dess anteckning och när det upphör: ett datum som `2026-12-31`, eller ett datum och en tid i UTC.
- En lista kan i stället läsas från en fil på en https-adress, igen **Varje timme**, **Var 6:e timme** eller **Varje dag**: välj **En fil på en adress** under **Fler fält** när du skapar den. Varje läsning gör listan till det filen innehåller, läst som en import läser den. En misslyckad läsning ändrar inga värden och listans sida säger varför, och **Läs nu** läser den direkt.
- I stället för att underhålla värden kan en lista med IP-adresser, filhashar, domäner eller URL:er följa ett flöde med hotinformation: Dess värden är då flödets aktiva indikatorer av listans typ, som hålls uppdaterade när flödet läses.
- `expand` används ensamt, eftersom listans värden avgör hur de träffar. Ett fält med flera värden, som `observables`, träffar när något av dem finns på listan. **Läses av** nämner reglerna, Säkerhetshändelser-monitorerna och de hunts som läser varje lista, och under en regels YAML nämner dess formulär listorna som regeln läser.
- En regel nämner en lista oavsett versaler och gemener. En regel, en monitor eller en hunt som nämner en lista som projektet inte har avvisas när du sparar den, och en lista som någon av dem läser kan inte byta namn eller tas bort förrän inget läser den.
- En ändring i en lista når varje regel som läser den vid regelns nästa körning. Korrelationsregler och **Kör på tidigare händelser** läser också listor.
- En Säkerhetshändelser-monitor läser listor i sin **Filtrera efter bevakningslistor**, och en sökning under **Händelser** eller i en hunt läser en som `user:%vip_users%`. Ett minus framför, som i `-ip:%admin_addresses%`, behåller händelserna vars fält inte finns på listan.
- En lista innehåller högst 5 000 värden, varav högst 100 med `*` och 100 intervall, och ett projekt har högst 200 listor: Följ ett flöde med hotinformation för en längre lista. Den som får skapa, redigera eller ta bort detektionsregler får göra detsamma med listor, och den som får redigera detektionsregler lägger till, ändrar och tar bort deras värden. Alla Security-roller kan läsa dem, och varje ändring sparas i projektets granskningslogg.

### Kör på tidigare händelser

**Kör på tidigare händelser** visar vad en regel skulle ha hittat om den hade körts, utan att öppna, skicka eller skriva något. Den finns i en regels rad, för regeln som den är sparad, och under **Sigma-regel (YAML)** i regelns formulär, för regeln som den står där, innan du sparar den. Välj **Senaste 24 timmarna**, **Senaste 7 dagarna** eller **Senaste 30 dagarna**.

- En regel räknas så som dess körningar räknar den: i fönster lika långa som dess **Utvärderingsintervall (minuter)**, där en grupp utlöses i ett fönster när dess antal där når **Tröskel för antal träffar**. En korrelation läses över hela perioden och listar de grupper den skulle ha träffat, var och en med vad som hände.
- Svaret säger hur många gånger regeln skulle ha utlösts, hur många gånger per dag, för hur många användare, värdar eller adresser, och hur många händelser som träffade. De 50 grupper som utlöstes mest listas, var och en med sina händelser och när den senast utlöstes.
- En sparad regels undantag gäller, och svaret säger hur många händelser de hoppade över och hur många utlösningar de förhindrade. En regel som inte skulle ha utlösts säger hur nära den kom: hur många händelser som träffade, och tröskeln som ingen grupp nådde i ett fönster.
- En regel som skulle utlösas mer än 20 gånger per dag utlöses oftare än en människa hinner titta på, och svaret säger det, med sätt att göra den tystare.
- Den läser bara de källor du får läsa. En körning som tar mer än 45 sekunder stoppas och säger det: välj en kortare period.

## Monitorer för säkerhetshändelser

En monitor för säkerhetshändelser räknar händelserna som träffar dess filter över ett glidande fönster och kör de vanliga monitorkriterierna på räkningen: den ändrar monitorns status, öppnar larm eller incidenter och larmar jourhavande. Skapa en under **Monitorer → Skapa monitor**, med **Säkerhetshändelser** som typ; den listas där med dina andra monitorer.

Dess formulär visar **Monitor events that include this text**, **Monitor Security Events for (time)**, **Event Severity** och **Händelseklass**. **Filtrera efter tjänst**, **Filtrera efter attribut** och **Filtrera efter bevakningslistor** väntar under **Fler fält**, vars rubrik visar vilka en monitor använder. **Filtrera efter bevakningslistor** behåller händelserna vars fält finns eller inte finns på någon av dina [bevakningslistor](#bevakningslistor). Dess kriterier kontrollerar **Antal säkerhetshändelser**.

En händelse räknas från det att den kommer in, så länge som fönstret varar, även när den hände tidigare. En som kommer in mer än ett dygn efter att den hände räknas inte. En anslutning importerar flera minuters händelser på en gång varje gång den hämtar: välj ett fönster som är minst lika långt som dess intervall när du vill larmas vid ett antal händelser, eller när inga kommer in.

| | Detektionsregel | Monitor för säkerhetshändelser |
| --- | --- | --- |
| Träffar | En Sigma-regel | Filter på allvarlighetsgrad, klass, meddelande, tjänst, attribut och bevakningslistor |
| Fönster | Efter varandra, ett per körning | Glidande: de senaste 5 sekunderna till 24 timmar |
| Räknar per grupp | Ja, med **Grupperingsfält** | Nej: en räkning för allt som träffar |
| Öppnar | Larm, incidenter och fynd | En status, larm och incidenter |
| Återhämtar sig | Nej: larm förblir öppna tills de löses | Ja: statusen återgår när räkningen gör det |

Skriv själva detektionen som en regel, med dess tröskel. Använd en monitor när du vill ha ett glidande fönster, en status som återhämtar sig av sig själv, en statussida eller olika jourpolicyer per kriterium.

### Håll koll på dina detektioner

Fynd är händelser, så en monitor kan bevaka själva reglerna:

- Stormar: en monitor på klassen `Detection Finding`, som räknar varje fynd. Tjugo olika regler som löser ut inom en timme är en signal som ingen enskild regel kan se.
- Förändringar i takt: filtrera på en regels `oneuptime.detection.rule_id`. En regel som löser ut varje vecka och plötsligt löser ut femtio gånger i timmen kräver en annan respons.
- Tystnad: fynd som sjunker till noll, när du normalt ser några stycken, betyder oftast att en källa har slutat skicka. Använd ett kriterium som kontrollerar om räkningen understiger ett tal.

Åtgärden **Skapa monitor** i en regels rad öppnar en ny monitor som redan är konfigurerad på det här sättet: klassen `Detection Finding`, regelns ID (aldrig dess namn, som ett namnbyte skulle ändra) och den senaste timmen. En sådan monitor räknar fynd, ett per grupp och körning, inte händelserna bakom dem. För att kräva ett antal händelser innan något löser ut använder du regelns **Tröskel för antal träffar**.

## Hotunderrättelser

**Hotinformation** prenumererar på STIX/TAXII-flöden med kända skadliga IP-adresser, domäner, URL:er, e-postadresser och filhashar. Händelser som nämner en av dem märks med `threat.*`-attribut när de kommer in, som regler och monitorer kan filtrera på, och varje minut matchas nya händelser mot flödena, vilket öppnar larm och fynd som en regel gör. Se [Hotunderrättelser](/docs/telemetry/threat-intelligence).

## Lagring och fakturering

Säkerhetshändelser faktureras per GB som tas in, som resten av din telemetri, och lagras enligt din lagringstid för telemetri: projektets **Standardlagring (dagar)**, under **Projektinställningar → Telemetri och APM → Datalagring**, eller en lagringstid som angetts på telemetritjänsten de hör till. När en händelses lagringstid löper ut tas den bort.

Allt i Säkerhetshändelser som läser tidigare händelser läser bara de händelser som fortfarande lagras, och säger när det skulle behöva fler:

- En **Först sedd**-regel vars tidsspann är längre än händelserna lagras avgör utifrån de lagrade dagarna om ett värde är nytt: med ett tidsspann på 30 dagar och 15 dagars lagring säger dess larm och ärenden `First awsRegion in 15 days`, och ett värde som senast sågs för 20 dagar sedan räknas som nytt. Dess rad visar **Kräver uppmärksamhet**, och **Visa fel** säger vad som ska ändras. Regelformuläret och en regels detaljer i regelbiblioteket säger det innan den sparas eller läggs till. En räkning eller en sekvens vars fönster är längre än händelserna lagras räknar bara dem.
- **Kör på tidigare händelser** över en period som börjar före de lagrade händelserna säger att säkerhetshändelser lagras i 15 dagar, så den tittade 15 dagar tillbaka, och det den inte hittade gäller bara de dagarna. En händelse som inträffade tidigare men kom in sent är fortfarande lagrad och läses fortfarande. En **Först sedd**-regel säger hur mycket av de 30 dagarna före perioden den kunde se.
- En hunt vars **Tidsintervall** är längre än händelserna lagras hittar inget äldre, och dess formulär säger det.

**Projektinställningar → Telemetri och APM → Datalagring** listar de aktiverade regler som tittar längre tillbaka än dess **Standardlagring (dagar)**. För att täcka dem, lagra händelser längre, med **Ändra lagring** under en regel, eller korta av en regels tidsspann till det som lagras. OneUptime lagrar 15 dagar om du inte ändrar det, eftersom lagringen avgör vad din telemetri kostar och hur länge personuppgifter i händelser, som adresser och användarnamn, lagras. En ny lagring gäller händelser som kommer in från och med då, så reglerna ser längre tillbaka i takt med att de händelserna blir äldre.

## Radera en person

När någon ber dig radera deras data, till exempel enligt artikel 17 i GDPR, raderar du dem i **Säkerhetshändelser → Inställningar → Raderingsbegäranden**. Välj **Radera person** och ange deras användar-id eller e-postadress som dina loggar innehöll den innan din Hash-rensningsregel dolde den, eller den token en händelse visar i stället. En e-postadress raderas även med gemener. Ange din egen referens under **Referens**, till exempel begärans ärendenummer, aldrig personens namn.

Vad begäran gör:

- Inom en minut slutar Säkerhetshändelser att nämna personen. Användarvalvet nekar från och med då deras token, så ingen händelse, inget ärende och ingen playbook nämner dem igen, inte ens när en senare händelse bär samma token: den händelsen behåller token som sin användare, som för varje token utan sparad användare. Att spara en token som kommer tillbaka skulle nämna personen igen, och det är just det de har bett dig sluta med.
- Inom några minuter tar den bort valvets poster om dem och sätter tillbaka token på deras plats i händelserna som nämnde dem via valvet: **Källanvändare**, **Målanvändare**, observablerna och attributen. Detsamma gör den i de Detection Findings som en detektionsregel eller ett threat intel-flöde skrev om dem, i deras meddelande, observabler och attribut, och den märker vart och ett av dessa fynd med `oneuptime.finding_user_erased`. Den tar bort dem ur titlar, entiteter och sparade händelser i ärenden och detektioner, och ur entitetsrisk, även där en korrelation sätter ihop dem med ett annat värde, till exempel `alice@example.com / 203.0.113.7`.
- Fingeravtrycken i det som nämnde dem ändras också. En detektionsregel eller ett threat intel-flöde skapar ett fingeravtryck av värdet som det grupperas efter, till exempel en användare, med en nyckel som hör till ditt projekt, så ingen kan räkna ut ett fingeravtryck från en gissning. Personens fingeravtryck, i händelse-id:t för ett Detection Finding, i detektioner och i de larm och incidenter som en detektion öppnade, blir fingeravtrycken för token: det fingeravtryck en regel skapar nästa gång den träffar dem, så ett öppet larm fortsätter att samla de träffarna. Det gäller även en korrelation som inte skriver några Detection Findings och inte öppnar några ärenden: raderingen läser dess värden från titlarna på de larm och incidenter den öppnade och från risken för de andra entiteterna i dess grupp, och behåller bara de värden som fingeravtrycken bekräftar.
- När ett threat intel-flöde listar deras e-postadress pekar inget av det OneUptime skrev om träffen längre på flödets indikator. I det Detection Finding som flödet skrev, i händelserna som flödet träffade, i detektionen och ärendet och i larmet eller incidenten som träffen öppnade blir indikatorns id `[INDICATOR:…]`, ett fingeravtryck av token, och indikatorns namn och confidence försvinner: `(email-addr, confidence 80)` blir `(email-addr)`. I ett litet flöde vars få adresser har var sin confidence skulle confidence ensam kunna peka tillbaka på en adress, och det skulle ett intervall av den också kunna, så ingen behålls. Av samma skäl får det Detection Finding och detektionen den allvarlighetsgrad som en träff på en indikator utan confidence har, **Medel**, oavsett vad indikatorns confidence gjorde den till. Flödet och indikatorns typ finns kvar. Händelserna förlorar också adressen som flödet träffade, `threat.indicator_value`, som får token.
- Det som den confidence avgjorde beräknas på nytt som om indikatorn inte hade någon, där ingen har satt det för hand. Ett ärende som träffen öppnade får den mest brådskande prioritet som dess detektioner ger nu, den prioritet som folk fick veta om det med är aldrig mer brådskande än den, och dess svarsmål som ännu inte har uppnåtts eller missats flyttas så som en ändring av prioriteten flyttar dem. Ett larm eller en incident som träffen öppnade får den allvarlighetsgrad som en träff utan confidence får, raden som meddelade det nämner den, och dess påminnelser och en incidents SLA-tidsfrister följer med. Ingen larmas eller meddelas igen: ingen jourpolicy körs och inget publiceras. En rad på ärendets tidslinje, eller i larmets eller incidentens flöde, säger att värdet beräknades på nytt för en radering, aldrig vad det var. Ett ärende som en person öppnade, eller vars prioritet en person, en playbook eller OneUptime AI ändrade, behåller sin prioritet, och ett larm eller en incident vars allvarlighetsgrad ändrades, eller inte är den som confidence gav, behåller sin allvarlighetsgrad.
- En playbook-körning eller en åtgärd från OneUptime AI som väntar på godkännande för att agera på dem dras tillbaka och säger varför.

Varje begäran visar sin status, **I kö**, **Raderar**, **Raderad** eller **Misslyckades**, och vad den ändrade: de borttagna valvposterna, händelserna och ärendena som inte längre nämner dem och de återkallade förslagen. Medan den visar **Raderar** säger en rad under den hur långt den har kommit: att ta bort personen från ärenden och händelser, att vänta på att de ändringarna tillämpas, att läsa Detection Findings (vilken omgång, och fram till vilket fynds tid), när slutkontrollen börjar och själva slutkontrollen. Raderingen börjar två minuter efter att begäran har skickats in, när ingen OneUptime-server längre nämner personen, och en begäran visar **Raderad** först när varje ändring har tillämpats och en sista läsning av projektets Detection Findings inte hittar något mer att ändra. Den läsningen väntar tills ingen detektion som läste personens namn fortfarande kan vara i gång, så en begäran visar oftast **Raderad** ungefär 15 minuter efter att den skickades in. Ett projekt med fler händelser eller Detection Findings än en körning kan läsa läses över flera körningar, som var och en fortsätter där den förra slutade. En begäran som misslyckas försöks igen; efter fem försök visar den **Misslyckades** med orsaken, och projektets ägare får ett e-postmeddelande. Säkerhetshändelser vägrar fortfarande att nämna personen, och att skicka in begäran igen försöker på nytt.

Vad den lämnar kvar:

- Det människor har skrivit: anteckningar, avslutande anteckningar, uppgifter, bevis, anpassade fält och det OneUptime AI har skrivit om ett ärende.
- Händelser som nämnde personen för att dina loggar, eller en produkt du har anslutit, innehöll dem i klartext, och dina loggar och spårningar själva, som bara innehåller token.
- Redan skickade aviseringar, titlar och beskrivningar av incidenter och larm som en detektion öppnade (utom ett threat intel-flödes indikator-id och confidence), ett ärendes aktivitet, exporter, säkerhetskopior och granskningsloggen.
- Ett ärendes prioritet, eller allvarlighetsgraden för ett larm eller en incident, som sattes för hand, som ovan. Och allvarlighetsgraden för en episod som larmet eller incidenten anslöt till: en episods allvarlighetsgrad stiger bara med dess medlemmars och förblir som den är.
- Ett threat intel-flödes egna indikatorer. Flödet fortsätter att lista adressen, och dess indikatorer förblir som flödet har dem. Vilket flöde som träffade, indikatorns typ och när finns också kvar, så ett flöde som listar en enda e-postadress, eller var och en av sina få adresser vid olika tider, kan fortfarande peka på personen.
- Den risk som en korrelation tillskrev de andra entiteterna i sin grupp, när korrelationen också grupperar efter ett värde som inte bär någon risk, till exempel en process, och inte öppnar något larm, någon incident eller något ärende. Inget som finns kvar säger vad det värdet var, så gruppens fingeravtryck förblir som det var.
- På en egenhostad OneUptime vars `ENCRYPTION_SECRET` har ändrats, token som skapades före ändringen: radera var och en via den token en händelse visar.

Begäran sparar vem som skickade in den och när, din referens och personens token, som valvet fortsätter att neka dem med. Användar-id:t eller e-postadressen, och namnen som raderingen hittar personen under, lagras krypterade, där ingen sida, export eller API kan läsa dem, och raderas när raderingen är klar; ClickHouse får bara någonsin token. Begäranden kan inte redigeras eller tas bort: de är ditt underlag för raderingen.

Projektägare, Projektadministratörer, Säkerhetsadministratörer och alla med Create Security Erasure Request, till exempel ditt dataskyddsombud, kan skicka in en begäran, från sidan eller via API:ets `/security-user-erasure-request`. Alla säkerhetsroller kan läsa dem.

## Felsökning

:::details Händelserna visas inte
Kontrollera nyckeln i `x-oneuptime-token` och sökvägen, `/security-events/v1/ingest`. Kontrollera sedan fönstret under **Händelser**, det senaste dygnet om du inte ändrar det: en händelse placeras på sin egen tid, så en med en äldre tidsstämpel hamnar utanför det.
:::

:::details En regel träffar aldrig
Kontrollera dess **Status**: med **Inaktiverad** körs regeln inte, och med **Körningen misslyckades** visar **Visa fel** i dess rad varför. Öppna en händelse som du väntade dig skulle träffa och jämför den med regeln, fält för fält: ett vanligt värde måste vara lika med hela fältet, så använd `contains` eller `*` för en del av ett fält. Ett attribut namnges som i händelsen (`threat.matched`, inte `attributes.threat.matched`). Med en tröskel över 1 måste träffarna infalla inom en körning, eller inom ett fönster för en regel i realtid.
:::

:::details Kör i realtid går inte att slå på
Regeln läser ett reguljärt uttryck, själv eller i en regel som dess korrelation läser, och formuläret anger det: använd `contains`, `startswith` eller `endswith` i stället för `re`. Ett projekt kör högst 50 regler i realtid: slå av det för en annan regel först.
:::

:::details En räknande realtidsregel löste bara ut en gång vid en lång skur
Den löser ut i samma ögonblick som en grupp når sin räkning i ett fönster, och högst en gång per fönster: händelserna efter det i samma fönster ger ingen ny detektion. Fortsätter skuren löser nästa fönster ut igen. Enligt sitt schema skulle den också ha löst ut en gång för det fönstret, några minuter senare.
:::

:::details En regel träffade, men inget larm öppnades
**Larm och incidenter** är satt till **Deklarera en incident** eller **Ingetdera**, eller ett larm för samma regel och gruppvärde är fortfarande öppet, och senare träffar slås ihop med det. Ett projekt behöver minst en larmallvarlighetsgrad för att regler ska kunna öppna larm.
:::

:::details En regel öppnar för många larm
Varje värde i **Grupperingsfält** får ett eget larm: gruppera efter något grövre, höj tröskeln eller lägg till ett Distinct Count Field. Bryr du dig om takten snarare än om varje träff, sätter du **Larm och incidenter** till **Ingetdera** och sätter en monitor på regelns fynd.
:::

:::details En regel utlöses av något du väntar dig
Lägg till ett undantag för det i stället för att stänga av regeln: **Lägg till undantag** i detektionens rad i dess ärende börjar med regeln och det den utlöstes för. För att ändra själva regeln visar **Kör på tidigare händelser** under dess YAML vad ändringen skulle ha hittat innan du sparar.
:::

:::details Ett undantag hoppar inte över det det ska
Kontrollera undantagets **Status** i **Regelundantag**: ett undantag med status **Utgången** hoppar inte över något, och ett tidsfönster hoppar bara över händelserna mellan sina två tidpunkter. En entitet söks som den som agerade, som den som agerades mot och bland händelsens `observables`; för att hoppa över ett värde i ett annat fält lägger du till ett undantag av typen **Ett värde** som namnger fältet. Utan `*` måste ett värde vara lika med hela fältet: `svc-*` hoppar över `svc-backup`, och `svc-` gör det inte.
:::

:::details En regel som läser en bevakningslista träffar inte
Öppna listan och kontrollera dess värden: Ett värde utan `*` måste vara lika med hela fältet, oavsett versaler och gemener, och en lista som följer ett flöde med hotinformation innehåller bara flödets aktiva indikatorer av dess typ. Kontrollera att regeln läser fältet som dina händelser fyller: **Använd den här listan** börjar med fältet som en lista av dess typ brukar finnas i. En ändring i en lista når en regel vid dess nästa körning.
:::

:::details En bevakningslista kan inte byta namn eller tas bort
Regler, monitorer eller hunts läser den fortfarande via dess namn, och meddelandet nämner dem. Ändra namnet i dem, eller ta bort listan från dem, och byt sedan namn på den eller ta bort den.
:::

:::details En lista som läses från en adress visar ett fel
Dess sida säger varför under **Läst från en adress**, med vad adressen svarade, och listan behåller värdena från sin senaste lyckade läsning. Adressen måste börja med `https`, svara från internet utan inloggning och hämta en text- eller CSV-fil på högst 4 MB, inte en webbsida. Rätta den under **Redigera** och välj sedan **Läs nu**.
:::

:::details Att köra en regel på tidigare händelser hittar ingenting
Den läser bara den period du väljer och de källor du får läsa. När händelser träffade men ingen grupp nådde **Tröskel för antal träffar** i ett fönster säger svaret hur många som träffade: sänk tröskeln, eller räkna över ett längre **Utvärderingsintervall (minuter)**.
:::

## Nästa steg

:::cards
- [Hotunderrättelser](/docs/telemetry/threat-intelligence): Matcha dina händelser mot STIX/TAXII-flöden.
- [Säkerhetsärenden och playbooks](/docs/telemetry/security-cases): Arbeta med det som dina regler hittar, och reagera med playbooks.
- [Google SecOps](/docs/integrations/google-secops): Hämta in Chronicles detektioner och händelser.
- [Söksyntax](/docs/telemetry/search-syntax): Allt som sökfältet förstår.
- [Behörighetsreferens](/docs/permissions/reference): Security-rollerna, och vad var och en kan göra.
:::
