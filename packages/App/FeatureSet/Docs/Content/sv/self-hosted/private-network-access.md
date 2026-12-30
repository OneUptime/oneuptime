# Åtkomst till privat nätverk

OneUptime vägrar skicka vissa utgående begäranden till värdar som slås upp till ett privat område, ett loopback-område eller ett link-local-område. Om du har försökt peka ett arbetsflöde mot ett internt verktyg har du sett meddelandet:

> Webhook URL resolves to a private, loopback, or link-local address and is not allowed

Den standarden är rätt för den hostade produkten, där vem som helst kan registrera sig och målet för en webhook är indata som inte går att lita på. På en egeninstallerad instans står den i vägen för något helt vanligt: att skicka ett larm till en egeninstallerad Mattermost, Jira eller ett ärendehanteringssystem som bara finns i ditt eget nätverk.

Den här sidan förklarar hur du tillåter det, medvetet och snävt. Tre reglage avgör det, vart och ett för sin typ av anslutning, och de konfigureras på olika maskiner:

| Vad du vill nå internt | Var inställningen finns | Standard på en egeninstallation |
| --- | --- | --- |
| Arbetsflöden, projektwebhooks, användarwebhooks för jour | Miljön för **API-servern** | Privata adresser nekas |
| Datakällor, LLM-leverantörer, SMTP-servrar, OIDC-discovery och andra anslutningar | Miljön för **API-servern** | Privata adresser tillåts |
| **Monitorer** av typen API, Webbplats, Extern statussida, Anpassad JavaScript-kod och Syntetisk monitor | **Sondens** egen miljö | Privata adresser nekas |

```mermaid title="Tre reglage, vart och ett för sin typ av anslutning"
flowchart LR
    subgraph Server["OneUptime-servern"]
        direction TB
        Webhooks["Arbetsflöden<br/>och webhooks"]
        Outbound["Datakällor,<br/>LLM-leverantörer,<br/>SMTP och andra<br/>anslutningar"]
    end
    subgraph Probe["Varje sond"]
        Monitors["Monitorer<br/>av typen<br/>API, Webbplats,<br/>Extern statussida,<br/>Anpassad JavaScript-kod<br/>och Syntetisk monitor"]
    end
    Private["Ditt privata<br/>nätverk"]
    Webhooks -->|"av som<br/>standard"| Private
    Outbound -->|"på som<br/>standard"| Private
    Monitors -->|"av som<br/>standard"| Private
```

Nätverksnära monitortyper som Ping, Port, SSL-certifikat, DNS, DNSSEC, SNMP / Nätverksenhet, SQL-fråga, Databashälsa och Network Path använder sina egna transporter. Inställningen på den här sidan styr de förfrågningar som returnerar godtyckligt svarsinnehåll till ett projekt: de från monitorer av typen API, Webbplats, Extern statussida, Anpassad JavaScript-kod och Syntetisk monitor, både de från en syntetisk monitors webbläsare och skriptets HTTP-förfrågningar.

:::cards
- [Webhooks och arbetsflöden](#webhooks-och-arbetsflöden): Låt en webhook posta in i ditt nätverk.
- [Andra utgående anslutningar](#andra-utgående-anslutningar): Datakällor, LLM-leverantörer och e-postservrar.
- [Sonder och monitorer](#sonder-och-monitorer): Låt en sond kontrollera privata webbplatser.
- [Kontrollera att det fungerar](#kontrollera-att-det-fungerar): Läs vilket reglage ett avslag nämner.
:::

## Vad som blockeras och vad som kan öppnas

Blockerade mål delas in i två nivåer.

| Nivå | Områden | Kan det tillåtas? |
| --- | --- | --- |
| **Privat** | RFC-1918 (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`), CGNAT (`100.64.0.0/10`), IPv6 unique-local (`fc00::/7`) och site-local (`fec0::/10`) | Ja |
| **Förbjuden** | Loopback (`127.0.0.0/8`, `::1`), den ospecificerade adressen, link-local (`169.254.0.0/16`, `fe80::/10`), multicast, reserverad, broadcast samt namnen `localhost` och `metadata.google.internal` | Bara genom att ange exakt värd eller CIDR i tillåtelselistan för webhooks. Aldrig för monitorer. |

Slutpunkten för molnmetadata `169.254.169.254` ligger i den förbjudna nivån av en anledning. På en moln-VM lämnar den ut instansens IAM-inloggningsuppgifter till allt som kan göra en HTTP-begäran från maskinen, så ingen generell inställning kommer någonsin att öppna den.

IPv6-skrivsätt som bär ett IPv4-mål inuti sig – IPv4-mapped (`::ffff:10.0.0.5`), IPv4-compatible (`::10.0.0.5`), NAT64, 6to4, Teredo – klassificeras efter den IPv4-adress de når, hur de än skrivs, så de kan inte användas för att smuggla en förbjuden adress förbi en tillåtelse för den privata nivån.

## Webhooks och arbetsflöden

Dessa mål omfattas, eftersom målet är en URL som en autentiserad medlem i ditt projekt har skrivit:

- **API**-komponenter i arbetsflöden (GET / POST / PUT / PATCH / DELETE)
- **Mattermost**-komponenten i arbetsflöden
- HTTP-begäranden från arbetsflödeskomponenten **Custom JavaScript**
- Projektets webhook-aviseringar (incidenter, larm, monitorer, jour, schemalagt underhåll, händelser på statussidor)
- **Användarwebhooks** för jour
- Push-servrar för telefoner som får sina larm via [UnifiedPush](/docs/self-hosted/push-notifications#air-gapped-push-med-unifiedpush)
- Webhook-prenumeranter på statussidor som ditt team lägger till, från instrumentpanelen, med en API-nyckel eller via ett arbetsflöde
- Webhooks på ett formulärs sida **Vid inlämning**

**Inte** omfattade, och det kommer de aldrig att bli: **webhook-prenumeranter som registrerar sig på en statussida**. Vilken besökare som helst på en publik statussida kan registrera en, så att lätta på det målet skulle låta vem som helst på internet få din server att POSTa in i ditt privata nätverk. Deras webhooks når bara publika adresser, även efter att någon i ditt team har redigerat en. Det går inte att konfigurera.

Utgående anslutningar som inte är webhooks – externa datakällor, LLM-leverantörer, SMTP-servrar (ett projekts SMTP-inställningar och arbetsflödeskomponenten **Email**), SMTP-OAuth-tokenslutpunkter, OIDC-discovery och HTTP-steg i runbooks – styrs separat, av `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES`, och tillåter redan privata områden på egeninstallationer. Se [Andra utgående anslutningar](#andra-utgående-anslutningar).

### Konfigurera API-servern

Sätt en eller båda av dessa på API-servern och starta om den. De är av som standard, så en instans som inte sätter någon av dem beter sig exakt som tidigare.

| Variabel | Helm-värde | Vad den tillåter |
| --- | --- | --- |
| `ALLOW_PRIVATE_NETWORK_WEBHOOKS` | `webhooks.allowPrivateNetwork` | Hela den privata nivån, när den är satt till `true`. |
| `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST` | `webhooks.privateNetworkAllowlist` | De värdar och CIDR som den anger, oavsett nivå. |

:::tabs
@tab Docker Compose
```bash title="config.env"
ALLOW_PRIVATE_NETWORK_WEBHOOKS=true
PRIVATE_NETWORK_WEBHOOK_ALLOWLIST=mattermost.internal,*.svc.cluster.local,10.20.0.0/16
```
@tab Kubernetes
```yaml title="values.yaml"
webhooks:
  allowPrivateNetwork: true
  privateNetworkAllowlist: "mattermost.internal,10.20.0.0/16"
```
:::

På Docker Compose har `config.env` en rad `ALLOW_PRIVATE_NETWORK_WEBHOOKS=false`: ändra den i stället för att lägga till en rad till, och kör sedan `npm run start`. På Kubernetes uppgraderar du releasen.

Poster i tillåtelselistan kan separeras med kommatecken, mellanslag eller radbrytningar, och var och en kan vara:

- ett värdnamn – `mattermost.internal`
- ett jokertecken – `*.svc.cluster.local` (matchar underdomäner, inte själva suffixet)
- en IPv4- eller IPv6-adress – `10.20.30.40`, `fd00::1`
- en CIDR – `10.20.0.0/16`, `fd12:3456::/32`

Ett schema, en port, en sökväg eller användarinformation i en post tas bort, så det fungerar att klistra in den webhook-URL du redan har. En post som varken är ett värdnamn eller en adress, som `10.0.0.256`, tillåter ingenting: servern nämner den i sin logg när den startar.

Ett värdnamn som anges i tillåtelselistan betros **utan DNS-kontroll** – det är just poängen med att ange det, eftersom det förväntas slås upp till något som blockeringslistan skulle neka. En adresspost jämförs med den bokstavliga adressen i URL:en och med varje adress som DNS returnerar för den.

> [!CAUTION]
> **Lägg aldrig `169.254.169.254`, eller något område som innehåller den, i tillåtelselistan.** På en moln-VM ger det varje projektmedlem instansens IAM-inloggningsuppgifter.

## Andra utgående anslutningar

Ett andra skydd täcker utgående anslutningar vars mål en projektmedlem väljer men som inte är webhooks:

- externa datakällor (PostgreSQL-, MySQL-, SQL Server-, ClickHouse-, Elasticsearch- och REST API-anslutningar), anslutningar för säkerhetshändelser som Splunk samt threat intel-flöden
- LLM-leverantörer, inklusive en egeninstallerad Ollama eller vLLM
- SMTP-servrar – ett projekts SMTP-inställningar och arbetsflödeskomponenten **Email** – samt OAuth-token-URL:er för SMTP och arbetsflöden
- OIDC-discovery för enkel inloggning
- verifiering av egna domäner för statussidor och instrumentpaneler
- HTTP-steg i runbooks
- URL:en till Grafana OnCall-API:et som en import läser från (**Projektinställningar** > **Avancerad** > **Importera från ett annat verktyg**)

Det här skyddet fungerar tvärtom mot webhook-inställningarna. På en egeninstallation **tillåter** det den privata nivån som standard, eftersom databasen, e-postservern eller modellservern som dessa ansluter till oftast finns i ditt eget nätverk. Den förbjudna nivån – loopback, link-local och slutpunkten för molnmetadata – nekas i alla fall, och det finns ingen tillåtelselista för den.

`DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES` skärper det. Sätt den till `true` för att neka den privata nivån även för dessa anslutningar, till exempel när projekten på din instans tillhör personer som inte ska nå ditt interna nätverk:

:::tabs
@tab Docker Compose
```bash title="config.env"
DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES=true
```
@tab Kubernetes
```yaml title="values.yaml"
outboundConnections:
  blockPrivateNetwork: true
```
:::

Den här inställningen gäller inte en global LLM-leverantör, som en administratör konfigurerar i stället för ett projekt (med variablerna `GLOBAL_LLM_PROVIDER_*`, Helm-chartets värde `vllm.globalProvider`, eller i Administratörspanel under **Inställningar** > **Globala LLM-leverantörer**): en sådan leverantör kan fortfarande nå privata adresser, även om loopback och link-local förblir nekade även för den.

`true` slår på den, skrivet med stora eller små bokstäver; alla andra värden lämnar den avslagen, och OneUptime loggar en varning som nämner värdet. På en instans med `BILLING_ENABLED=true` är den alltid på, oavsett vad du sätter. Den ändrar inte vilka mål webhook-inställningarna ovan eller sondinställningen nedan tillåter; varje spärr konfigureras för sig. Däremot ändrar den hur avslag formuleras, även för webhooks och arbetsflödesbegäranden: när den är på rapporteras ett nekat värdnamn utan att det sägs vad det slogs upp till (se [Kontrollera att det fungerar](#kontrollera-att-det-fungerar)).

På Docker Compose har `config.env` en rad `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES=false` (lägg till den om din `config.env` är äldre). Ändra den raden till `true` i stället för att lägga till en rad till, och kör sedan `npm run start` så att containrarna återskapas med det nya värdet; `docker compose restart` läser inte om `config.env`. På Kubernetes sätter du den i din values-fil och uppgraderar releasen; chartet skickar den vidare till app- och worker-poddarna.

När den är på rapporteras ett nekat värdnamn utan att det sägs vad det slogs upp till, till exempel _"LLM provider host ollama.internal could not be reached."_ Ett namn som inte går att slå upp alls får samma meddelande, så att projektmedlemmar inte kan använda de här fälten för att ta reda på vilka interna namn som finns. En adress som skrivits som IP anges fortfarande tillsammans med orsaken, till exempel _"LLM provider host 10.0.4.12 is not allowed: private network address."_ Med `LOG_LEVEL=DEBUG` loggar appen den adress som varje nekat namn slogs upp till.

Bakom en utgående proxy går anslutningarna över HTTP genom den, precis som webhooks: datakällor och anslutningar för säkerhetshändelser som läses över HTTP, threat intel-flöden, LLM-leverantörer, OAuth-token-URL:er, enkel inloggning med OIDC, externa kalendrar, MCP-servrar, säkerhetskopior, verifiering av egna domäner, HTTP-steg i runbooks och Grafana OnCall-importen använder proxyn angiven i `HTTPS_PROXY`, `HTTP_PROXY` eller `ALL_PROXY`, oavsett om den anges med en adress eller ett värdnamn. Ett användarnamn eller lösenord med ett tecken som en URL reserverar, till exempel `@`, `:` eller `%`, skrivs procentkodat, som i `http://user:p%40ss@proxy.internal:3128` för lösenordet `p@ss`, och OneUptime loggar in med det avkodade värdet. OneUptime kontrollerar fortfarande adressen först och följer aldrig en omdirigering, men det är proxyn som slår upp namnet och ansluter, så neka link-local-mål på själva proxyn, särskilt `169.254.169.254`. Serverns egna förfrågningar till tjänsterna den arbetar med går också genom proxyn: e-post via Amazon SES, Mailgun, Postmark, Resend, SendGrid och Microsoft Graph, sms och samtal via Twilio, pushnotiser till mobilappen och till webbläsare, inloggning med Google och med Microsoft, möten i Zoom, Google Meet och Microsoft Teams, Google SecOps, molnmarknadsplatserna och AWS STS för serverns egen AWS-roll. Microsoft Teams-boten går också genom proxyn: när den hämtar nycklarna den kontrollerar varje meddelande från Teams med, när den får sina token från Microsoft och när den svarar. När proxyn nekar en förfrågan säger felet det, med proxyns svar (`407` när den inte godtog användarnamnet och lösenordet), och nämner aldrig proxyn. En värd i `NO_PROXY` ansluts direkt, till adressen som OneUptime kontrollerade där den kontrollerar en: lista dina interna värdar där, med namn, med ett suffix som `.corp.example` eller med ett adressintervall som `10.0.0.0/8`. Twilios egen klient läste bara `HTTP_PROXY`: när det är den enda proxyn som är angiven går sms och samtal fortfarande genom den, och servern loggar en gång att dess övriga HTTPS-förfrågningar går direkt. Tjänsten för instansmetadata i EC2 och agenterna för ECS och EKS Pod Identity, som ger servern dess egna AWS-autentiseringsuppgifter, svarar bara den här maskinen, så de tillfrågas alltid direkt. Databas- och SMTP-anslutningar och Git-servrar ansluter alltid direkt, utan proxy.

## Bakom en utgående proxy

Ange proxyn på ett ställe:

:::tabs
@tab Docker Compose
```bash title="config.env"
HTTPS_PROXY=http://proxy.corp.example:3128
HTTP_PROXY=http://proxy.corp.example:3128
NO_PROXY=.corp.example,10.0.0.0/8
```
@tab Kubernetes
```yaml title="values.yaml"
outboundProxy:
  httpsProxy: http://proxy.corp.example:3128
  httpProxy: http://proxy.corp.example:3128
  noProxy: .corp.example,10.0.0.0/8
```
:::

På Docker Compose tar appen och den globala Runnern emot dem, och det gör även workern, den kritiska workern och telemetriskrivaren i skalningsöverlägget. Sonden tar `GLOBAL_PROBE_1_HTTPS_PROXY_URL` och inställningarna bredvid den, och Docker-daemonen en egen proxy: se [Bakom en utgående proxy](/docs/installation/docker-compose#bakom-en-utgående-proxy). Kör `npm start` när du har ändrat dem. På Kubernetes sätter chartet dem på varje pod som kör OneUptimes kod, den globala Runnern och sonderna inräknade: se [Behind an outbound proxy](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#behind-an-outbound-proxy) i chartets referens.

OneUptimes egna tjänster nås alltid direkt, vad `NO_PROXY` än säger, så du listar dem inte där. Det är värdarna som `SERVER_APP_HOSTNAME`, `SERVER_HOME_HOSTNAME`, `DATABASE_HOST`, `CLICKHOUSE_HOST`, `VALKEY_HOST` och `TELEMETRY_WRITER_URL` anger, och varje Kubernetes-Service: ett namn som slutar på `.svc`, eller på `.svc.cluster.local` (`.svc.` och ditt klusters domän, när det har en annan). Den här maskinen (`localhost`, `127.0.0.1` och `::1`) nås också direkt, om inte proxyn körs på den. Lista dina andra interna värdar i `NO_PROXY`, till exempel ett API som en webhook eller ett HTTP-steg i en runbook anropar.

Själva proxyn kan nås över TLS: dess URL börjar då med `https://`. OneUptime kontrollerar också certifikatet hos en sådan proxy. **Tillåt självsignerade certifikat** och ett stegs **CA-certifikat** gäller servern som en begäran går till, aldrig proxyn. Om din egen certifikatutfärdare har signerat proxyns certifikat låter du OneUptime lita på den utfärdaren, så som nästa avsnitt beskriver.

För att se vad servern använder öppnar du supportpaketet i administratörspanelen. Dess `outboundProxy` anger proxyn med värd och port, aldrig dess användarnamn eller lösenord, och listar de värdar som nås direkt vad `NO_PROXY` än säger.

För att se vad som kommer igenom öppnar du **Nätverk och domäner** under **OneUptime-hälsa** i administratörspanelen och väljer **Kör igen**. Dess kort **Utgående** ansluter till varje tjänst som dina inställningar använder, på samma sätt som OneUptimes egna begäranden gör, och anger för var och en om den gick direkt eller via proxyn, och vad som stoppade den: ett namn som inte går att slå upp, en brandvägg som nekar eller kastar anslutningen, proxyn som nekar tunneln (`407` när den inte godtog användarnamnet och lösenordet), eller ett certifikat som signerats av en utfärdare som servern inte litar på.

## Lita på din egen certifikatutfärdare

OneUptime avvisar en server vars certifikat din egen certifikatutfärdare har signerat tills den litar på den utfärdaren: en intern webhook, ett SMTP-relä, en SSO-leverantör, en webbplats som en sond övervakar, eller en proxy som inspekterar TLS. Ge den utfärdarens certifikat, i PEM-format, med en enda inställning:

:::tabs
@tab Docker Compose
```bash title="config.env"
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```
@tab Kubernetes
```yaml title="values.yaml"
ssl:
  trustedCaBundle:
    existingConfigMap: corp-ca
    key: ca.crt
```
:::

På Docker Compose ligger filen på servern, och Docker Compose monterar den i varje container som kör OneUptimes kod: se [Lita på din egen certifikatutfärdare](/docs/installation/docker-compose#lita-på-din-egen-certifikatutfärdare). Kör `npm start` när du har angett den. På Kubernetes monterar chartet ConfigMap:en, eller den Secret som `existingSecret` anger, i varje pod som kör OneUptimes kod, den globala Runnern och sonderna inräknade. `pem` tar i stället emot själva certifikaten: se [Trust your own certificate authority](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#trust-your-own-certificate-authority) i chartets referens. Hur som helst litar OneUptime på dina certifikatutfärdare utöver de publika, och det gör även webbläsarna i syntetiska monitorer.

`NODE_EXTRA_CA_CERTS` i `config.env` når ingen container. Att stänga av certifikatkontrollerna, med `NODE_TLS_REJECT_UNAUTHORIZED=0` eller chartets `ssl.skipVerification`, låter vem som helst i nätverket läsa och ändra det OneUptime skickar. **OneUptime-hälsa** i administratörspanelen flaggar det, och anger inställningen ovan för din installation.

## Sonder och monitorer

Fem monitortyper påverkas: **API**, **Webbplats**, **Extern statussida**, **Anpassad JavaScript-kod** och **Syntetisk monitor**. På en standardsond kan de nå publika HTTP(S)-mål, men nekar privat adressrymd. Monitorer av typen API, Webbplats och Extern statussida validerar och fäster DNS-resultat för varje anslutning och validerar om varje omdirigering; Anpassad JavaScript-kod tillämpar samma adresspolicy i bryggan till sin sandlåda; en syntetisk monitors webbläsare och skriptets HTTP-förfrågningar går alla ut genom en proxy på sonden som tillämpar den på varje sida, begäran, WebSocket och omdirigering, och som bara ansluter till den adress den har kontrollerat; en navigering som proxyn nekar misslyckas med orsaken som skriptets fel och nämns i körningens logg.

Reglaget läses av **sondprocessen från dess egen miljö**, inte från API-serverns, och varje sond läser det: de som följer med Docker Compose, de som Helm-chartet driftsätter och varje [egen sond](/docs/probe/custom-probe) som du kör själv. Den som driftsätter en sond styr dess miljö och vet vilket nätverk sonden kan se – en egen sond är oftast en annan maskin, ofta driven av en annan person, och den läser aldrig API-serverns konfiguration.

:::tabs
@tab Docker Compose
`config.env` har redan en rad `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false`: ändra den raden till `true` i stället för att lägga till en rad till, för när en variabel förekommer två gånger vinner den senare raden. Kör sedan `npm run start`, som återskapar containrarna med det nya värdet; `docker compose restart` läser inte om `config.env`. Varje medföljande sond läser den enda raden, så den gäller för `probe-1` och, där din stack kör en sond till, för `probe-2`.

```bash title="config.env"
PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true
```
@tab Kubernetes
Sätt den per sond i din values-fil och uppgradera releasen. Varje post under `probes:` är en separat sond, så sätt den på varje sond som ska nå privata adresser:

```yaml title="values.yaml"
probes:
  one:
    allowPrivateNetworkMonitors: true
```
:::

På en egen sond sätter du `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true` i den sondens egen miljö och startar om den. Värdet måste vara exakt `true`; allt annat, som `TRUE` eller `1`, lämnar reglaget av, och sonden säger det i en varning vid start, oavsett vad `LOG_LEVEL` är satt till.

De medföljande sonderna är **globala sonder**: de registrerar sig med instansens `REGISTER_PROBE_KEY`, och alla projekt på instansen kan välja dem. Att slå på reglaget för en medföljande sond låter därför monitorer från **alla projekt på instansen** nå privata adresser genom den. Det är oftast vad en installation för ett enda team vill. Där projekt inte ska dela den räckvidden – separata team eller kunder som du hostar – lämnar du det av på de medföljande sonderna och driftsätter i stället en privat (egen) sond i varje nätverk, påslagen bara där.

Det finns ett undantag. En sond som registrerar sig med `REGISTER_PROBE_KEY` och har `BILLING_ENABLED=true` i sin egen miljö – en global sond i den hostade produkten med öppen registrering, där vem som helst kan registrera sig och alla projekt delar de globala sonderna – förblir enbart publik även med reglaget på, och loggar vid start en varning om att den bortser från det. Sonderna som följer med Docker Compose och Helm-chartet får instansens `BILLING_ENABLED` automatiskt; ge det till varje annan `REGISTER_PROBE_KEY`-sond som du kör för en sådan instans. En sond kan inte på något annat sätt veta att den är global, så en global sond som skapats i Administratörspanel och körs med `PROBE_ID` och `PROBE_KEY` följer reglaget som en privat: slå inte på det där om projekt inte ska dela den sondens nätverk. En privat sond följer reglaget på vilken instans som helst.

Varje sond loggar vid start sin gällande policy för privata nätverk: om övervakning av privata nätverk är på eller av, och varför. Ett värde som det bortses från, och en global sond som reglaget öppnar för alla projekt, loggas som varningar på alla `LOG_LEVEL`. Den vanliga raden på eller av, och JSON-posten `Settings of this probe` som registrerar samma beslut under `allowPrivateNetworkMonitors`, loggas vid `LOG_LEVEL=INFO`, standardvärdet för Docker Compose och Helm-chartet. En Docker Compose-installation som gjordes före den standarden kan fortfarande köra med `LOG_LEVEL=ERROR`, som inte skriver ut dem: sätt `LOG_LEVEL=INFO` för att se dem där. Kontrollera den loggen först när en monitor på en sond du nyss ändrat fortfarande nekas.

Att slå på det öppnar **inte** loopback, link-local eller slutpunkten för molnmetadata. De förblir nekade på alla sonder, vilket betyder mest för sonder som körs i ett nätverk som monitorns författare inte äger.

> [!WARNING]
> Låt det vara av på sonder som du driver åt andra personer.

Bakom en utgående proxy (`HTTPS_PROXY_URL`, `HTTP_PROXY_URL`) skickar en sond sina monitorers HTTP-förfrågningar genom den, utom till värdarna som dess `NO_PROXY` anger, och en proxy utanför ditt nätverk kan oftast inte nå en privat adress. Lista de värdarna i sondens `NO_PROXY` på samma sätt som du listar dem för servern: med namn, med ett suffix som `.corp.example` eller med ett adressintervall som `10.0.0.0/8`. Custom Code-monitorers förfrågningar går direkt, utan proxyn.

## Kontrollera att det fungerar

Kör arbetsflödet eller monitorn igen. Om det fortfarande nekas anger felmeddelandet vilken spärr som är stängd:

- _"...points to a private network address and is not allowed. Self-hosted instances can allow this by setting `ALLOW_PRIVATE_NETWORK_WEBHOOKS`..."_ – API-serverns inställning saknas.
- _"...is not allowed. This subscriber signed up on the status page, so its webhook must be on the public internet."_, eller _"...is not allowed. Use a webhook URL on the public internet."_ på själva statussidan – webhooken tillhör en prenumerant som registrerade sig på statussidan, och sådana omfattas inte av någon inställning. Låt i stället ditt team lägga till den som webhook-prenumerant, från instrumentpanelen, med en API-nyckel eller via ett arbetsflöde.
- _"...private network address... Set PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true on the probe running this monitor to allow it."_ – en privat (egen) sond körde monitorn, och dess reglage är av. Observera att det sätts på sonden, inte på API-servern.
- _"...private network address... Set PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true on the probe running this monitor to allow it (probes.<name>.allowPrivateNetworkMonitors in the Helm chart). This is a global probe, so that allows it for every project on this instance; otherwise, select a private probe deployed on that network."_ – en medföljande (global) sond körde monitorn, och dess reglage är av. Slå på det för den sonden enligt beskrivningen ovan om alla projekt på instansen får nå det nätverket; välj annars en privat sond för monitorn.
- _"...Global probes cannot monitor private network addresses. Deploy and select a private probe for this target."_ – en global sond med `BILLING_ENABLED=true` i sin miljö körde monitorn. Automatiskt registrerade globala sonder förblir enbart publika där, vad deras reglage än säger; driftsätt en privat sond inne i målets nätverk och välj den för monitorn.
- _"Monitor target host ... could not be reached."_ – en monitor av typen API, Webbplats, Extern statussida eller Syntetisk monitor vars mål är ett **värdnamn** rapporterar detta både när namnet slås upp till en nekad adress och när DNS misslyckas, så att en monitor inte kan användas för att kartlägga vilka interna namn som finns. Feldetaljerna som visas tillsammans med det nämner `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` i båda fallen; de säger inte vilket fall det var. Om namnet pekar på en privat adress kontrollerar du sondens policy för privata nätverk i dess startlogg; om den är av är lösningen densamma som för meddelandena ovan. Med `LOG_LEVEL=DEBUG` loggar sonden också den exakta orsaken för varje nekat namn.
- _"Request URL could not be reached."_ – samma regel för en monitor av typen **Anpassad JavaScript-kod**: ett skript som begär ett **värdnamn** får detta både när namnet slås upp till en nekad adress och när DNS misslyckas. Med `LOG_LEVEL=DEBUG` loggar sonden den exakta orsaken.
- _"Webhook URL could not be reached."_ eller, från ett arbetsflöde, _"Request URL could not be reached."_ – instansen körs med `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES=true` (eller `BILLING_ENABLED=true`), så ett nekat **värdnamn** förklaras inte: det slogs antingen upp till en nekad adress eller inte alls. Med `LOG_LEVEL=DEBUG` loggar appen eller workern vilket av de två, och adressen.
- _"...points to a private, loopback, or link-local address and is not allowed."_ – målet ligger i den förbjudna nivån. För en webhook anger du exakt värd eller CIDR i `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST` om du verkligen behöver det. För en monitor finns det inget undantag.
- _"...hostname could not be resolved via DNS."_ – containern kan inte slå upp namnet. Kontrollera att den delar ett nätverk med målet.

## Säkerhetsanteckningar

Att öppna för detta ändrar på riktigt vad din OneUptime-instans kan förmås att nå, så det är värt att göra det medvetet:

- **Föredra tillåtelselistan framför det generella reglaget.** Att ange `mattermost.internal` är en mycket mindre behörighet än att öppna varje RFC-1918-adress.
- **Den som kan skapa ett arbetsflöde eller en monitor av typen API, Webbplats, Extern statussida, Anpassad JavaScript-kod eller Syntetisk monitor, eller lägga till en prenumerant på en statussida, kan nå allt du har tillåtit.** Behandla medlemskap i de projekten därefter.
- **Svarets innehåll kommer tillbaka.** En API-komponent i ett arbetsflöde returnerar status, huvuden och innehåll till arbetsflödets logg, så en tillåten värd går att läsa, inte bara skriva till.
- **Omdirigeringar följs aldrig** för webhook-begäranden, så en tillåten publik värd kan inte studsa servern vidare till en intern värd i ett andra hopp.
- **OneUptime ansluter till adressen den kontrollerade.** En webhooks värdnamn slås upp en gång, när dess URL kontrolleras, och begäran går till en adress som den uppslagningen godkände, så ett namn som svarar annorlunda ett ögonblick senare (DNS-rebinding) får aldrig anslutningen. TLS kontrollerar fortfarande certifikatet mot namnet i URL:en.
- **Genom en utgående proxy är det proxyn som ansluter.** Om API-servern skickar genom en proxy angiven i `HTTPS_PROXY`, `HTTP_PROXY` eller `ALL_PROXY` (utom värdarna i `NO_PROXY`) fortsätter webhooks att gå genom den: OneUptime kontrollerar fortfarande adressen först och följer aldrig en omdirigering, men det är proxyn som slår upp namnet och ansluter. Neka privata och link-local-mål på själva proxyn, särskilt `169.254.169.254`.
- **Avgränsa per sond i stället för för hela instansen där du kan.** En sond som driftsatts inne i ett nätverk är en snävare behörighet än att öppna API-serverns utgående trafik.

## Nästa steg

:::cards
- [Egna sonder](/docs/probe/custom-probe): Kör en sond i det nätverk den ska kontrollera.
- [Konfiguration av arbetsflöden](/docs/workflows/configuration): Vad arbetsflödessteg kan nå och göra.
- [LLM-leverantörer](/docs/ai/llm-provider): Anslut OneUptime AI till en modell i ditt nätverk.
- [Arkitektur](/docs/self-hosted/architecture): Vilken del av en egeninstallation som gör vilken anslutning.
- [Bakom VPN eller brandvägg](/docs/self-hosted/behind-a-firewall): Åt andra hållet: vad som når din server utifrån.
:::
