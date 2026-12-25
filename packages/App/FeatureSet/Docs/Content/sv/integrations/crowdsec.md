# CrowdSec

Ta emot larm från [CrowdSec](https://www.crowdsec.net/) i OneUptimes säkerhetshändelser så snart CrowdSec utlöser dem, blockera adresserna på ditt projekts blocklista med CrowdSec, och matcha dina händelser mot adresserna som CrowdSec bannlyser. CrowdSecs eget aviseringsplugin skickar varje larm till en CrowdSec-anslutning, som öppnar ärenden utifrån CrowdSecs detektioner. När du slår på blockering bannlyser OneUptime varje adress och varje nätverk du blockerar via CrowdSecs Local API, utmanar med en captcha där dina bouncers kan visa en, och varje bouncer som läser Local API tillämpar det. När CrowdSec själv bannlyser en av dina egna adresser säger OneUptime det direkt. Ett threat intel-flöde läser CrowdSecs beslut så som en bouncer gör, så även en inloggning eller en VPN-session från en adress som CrowdSec har bannlyst någon annanstans ger en träff.

:::cards
- [Konfigurera anslutningen](#konfigurera-anslutningen): En anslutning, och aviseringen som skickar CrowdSecs larm till den.
- [Vad som tas emot](#vad-som-tas-emot): Hur varje CrowdSec-larm blir en säkerhetshändelse.
- [Blockera adresser med CrowdSec](#blockera-adresser-med-crowdsec): Bannlys adresserna och nätverken på din blocklista i CrowdSec, eller utmana dem med en captcha.
- [Din egen CA, och maskiner med ett certifikat](#en-local-api-bakom-din-egen-ca): Nå en Local API som din egen CA har signerat, och logga in med ett TLS-certifikat.
- [När CrowdSec bannlyser din egen adress](#när-crowdsec-bannlyser-en-av-dina-egna-adresser): Ärendet det öppnar, och åtgärden.
- [Läs CrowdSecs beslut](#läs-crowdsecs-beslut): Adresserna som CrowdSec bannlyser, inklusive gemenskapens blocklista, som ett threat intel-flöde.
- [Läs CrowdSecs blocklistor](#läs-crowdsecs-blocklistor): Listorna som CrowdSec Console levererar, som ett threat intel-flöde.
- [Felsökning](#felsökning): Vad varje fel betyder och vad du ska ändra.
:::

## Så fungerar det

```mermaid title="Från ett CrowdSec-larm till en säkerhetshändelse"
flowchart TB
    crowdsec["CrowdSec utlöser<br/>ett larm"] --> profile["En profil skickar det<br/>till aviseringen<br/>oneuptime"]
    profile --> post["http-pluginet<br/>skickar det till<br/>anslutningen"]
    post --> event["Det sparas som<br/>Detection Finding"]
```

CrowdSecs Local API lämnar varje larm som en profil skickar till en avisering vidare till den aviseringens plugin. Anslutningens avisering använder CrowdSecs `http`-plugin: det skickar larmet, i CrowdSecs eget JSON, till intaget för säkerhetshändelser med din intagningsnyckel och anger anslutningen. OneUptime sparar det som en [OCSF](https://schema.ocsf.io/)-händelse av typen Detection Finding (klass `2004`), prövar det mot dina detektionsregler och öppnar ett ärende utifrån var och en av CrowdSecs egna detektioner som ligger på eller över anslutningens **Öppna ärenden från**. Ingenting avsöks: ett larm kommer fram några sekunder efter att CrowdSec har utlöst det.

## Innan du börjar

- I OneUptime rollen Projektägare, Projektadministratör eller Säkerhetsadministratör. Säkerhetsmedlem och Säkerhetstittare kan se anslutningar, men inte ändra dem.
- CrowdSec 1.5 eller senare, med dess Local API och `http`-aviseringspluginet som följer med. Den här sidan är skriven mot CrowdSec v1.8.2.
- Utgående HTTPS från värden som kör CrowdSecs Local API till ditt OneUptime.
- För att även blockera adresser: en Local API som OneUptime kan nå, och en maskin för OneUptime, med ett lösenord eller ett TLS-klientcertifikat (se [Blockera adresser med CrowdSec](#blockera-adresser-med-crowdsec)).
- För att läsa CrowdSecs beslut: en Local API som OneUptime kan nå, och en bouncer för OneUptime (se [Läs CrowdSecs beslut](#läs-crowdsecs-beslut)).

## Konfigurera anslutningen

:::steps
### Lägg till anslutningen i OneUptime

Öppna **Produkter → Säkerhetshändelser → Anslutningar** (`/dashboard/{projectId}/security-events/connections`), klicka på **Lägg till anslutning**, välj **CrowdSec** och klicka på **Nästa**. För att bara ta emot larm lämnar du varje inställning i tabellen nedan tom; för att även blockera adresser fyller du i dem.

### Testa den innan du sparar

Klicka på **Testa de här inställningarna** under **Testa innan du sparar**. Utan någon Local API angiven säger testet det och kontaktar ingenting; med en angiven når testet Local API, loggar in som maskinen och sparar ingenting. Klicka sedan på **Nästa**, ge anslutningen ett **Namn** i steget **Larm**, välj värdet för **Öppna ärenden från** och skapa den.

### Spara aviseringen på CrowdSec-värden

När anslutningen skapas öppnas dess **Skicka larm**, som du öppnar igen från anslutningens rad. **Välj en intagningsnyckel** och spara sedan aviseringen som visas, med din nyckel och din anslutning redan ifyllda, på värden som kör CrowdSecs Local API:

```yaml title="/etc/crowdsec/notifications/oneuptime.yaml"
type: http
name: oneuptime

# info or quieter: at debug, CrowdSec logs each request's headers.
log_level: info

format: |
  {{.|toJson}}

url: https://oneuptime.com/security-events/v1/ingest?connection=YOUR_CONNECTION_ID&format=crowdsec
method: POST
headers:
  Content-Type: application/json
  x-oneuptime-token: YOUR_INGESTION_TOKEN
```

### Skicka dina profilers larm till den här aviseringen

I `/etc/crowdsec/profiles.yaml` lägger du till `oneuptime` i `notifications` för varje profil vars larm OneUptime ska ta emot, och läser sedan in CrowdSec på nytt:

```yaml title="/etc/crowdsec/profiles.yaml"
notifications:
  - oneuptime
```

```bash
sudo systemctl reload crowdsec
```

### Skicka ett testlarm

```bash
sudo cscli notifications test oneuptime
```

**Skicka larm** visar när det kommer fram, och **Visa larm** öppnar det i säkerhetshändelserna. Det är en händelse med allvarlighetsgraden Informational, och det öppnar inget ärende.
:::

| Inställning | Vad du anger |
| --- | --- |
| **Local API-URL** | Bara för att blockera adresser: där OneUptime når CrowdSecs Local API, till exempel `https://crowdsec.example.com:8080`. Använd `https` överallt där anslutningen korsar ett nätverk. |
| **Maskin-ID** | Bara för att blockera adresser: maskinen som OneUptime loggar in som med ett lösenord, tillagd på CrowdSec-värden med `sudo cscli machines add oneuptime --auto -f -`. En maskin som loggar in med ett certifikat behöver inget. |
| **Blockera adresser med CrowdSec** | Avslaget på en ny anslutning. Påslaget bannlyser det adresserna, intervallen och nätverken på din blocklista i CrowdSec, och kräver Local API-URL:en och en maskin (se [Blockera adresser med CrowdSec](#blockera-adresser-med-crowdsec)). |
| **Utmana med captcha** | Avslaget på en ny anslutning. Påslaget är en utmaning ett captcha-beslut i CrowdSec. Slå bara på det när dina bouncers kan visa en captcha: en brandväggsbouncer kan inte, och släpper igenom adressen (se [Utmana med captcha](#utmana-med-captcha)). |
| **Maskinlösenord** | Bara för att blockera adresser: lösenordet som `cscli` skrev ut för maskinen. Lämna det tomt för en maskin som loggar in med ett certifikat. Det krypteras, returneras aldrig av API:t och visas aldrig igen. Ersätt det med **Uppdatera inloggningsuppgifter** på anslutningen. |
| **CA-certifikat** | Under **Fler fält**, valfritt: din egen CA:s certifikat, i PEM, när den har signerat Local API:s certifikat. OneUptime kontrollerar då Local API:s certifikat mot det (se [En Local API bakom din egen CA](#en-local-api-bakom-din-egen-ca)). |
| **Klientcertifikat** | Under **Fler fält**, valfritt: för en maskin som loggar in med ett TLS-certifikat i stället för ett lösenord, dess certifikat i PEM. |
| **Klientnyckel** | Under **Fler fält**, tillsammans med klientcertifikatet: dess privata nyckel i PEM, utan lösenfras. Krypteras som lösenordet. |

Steget **Larm** har också en valfri **Beskrivning** och **Aktiverad**, som börjar påslagen. En anslutning som inte är aktiverad behåller larmen den tar emot som händelser, och öppnar inget ärende utifrån dem.

I en container hamnar aviseringen i mappen som är monterad på `/etc/crowdsec/notifications/`, och en omstart av containern läser in den. En Kubernetes-installation anger den i sina Helm-värden under `config.notifications`, med `profiles.yaml` bredvid under `config`.

## Vad som tas emot

Varje larm som CrowdSec skickar blir en händelse av typen Detection Finding (OCSF-klass `2004`), med leverantören och produkten `CrowdSec`:

| CrowdSec-fält | OneUptime-kolumn |
| --- | --- |
| `uuid`, eller en hash för ett larm som saknar det | Händelse-UID, som även dubbletter tas bort efter |
| `stop_at`, eller `start_at` | Händelsens tid |
| `scenario` | Regel-ID och regelnamnet: scenariots titel på CrowdSec Hub, eller dess namn |
| `source.ip`, eller `source.value` för ett `Ip`-larm | Aktörens IP |
| `target_fqdn` eller `target_host` för larmet eller dess händelser, annars den `machine` som dess händelser anger | Målvärd |
| `target_user`, `target_uri` | Målets användare och resurs |
| Det första beslutets `type` | Status: `Blocked` för en bannlysning, `Challenge` för en captcha, `Logged` utan beslut eller i simuleringsläge |
| Scenariots beteende | Allvarlighetsgrad, och dess MITRE ATT&CK-taktiker och -tekniker |
| Allt annat, till exempel `source.cn`, `source.as_name` och `events_count` | `attributes`: larmets fält utplattade till nycklar med punkter, dess första 10 händelser i sin helhet, och OneUptimes tolkning under `crowdsec.` |

Ett CrowdSec-larm har ingen egen allvarlighetsgrad, så OneUptime tar den från det som scenariot upptäcker, så som CrowdSec Hub märker det (`ssh:bruteforce`, `http:exploit`):

| Beteende | Allvarlighetsgrad |
| --- | --- |
| En exploit, till exempel en CVE eller det som AppSec-komponenten blockerade, eller det en angripare gör när den väl har tagit sig in | High |
| Brute force, överbelastningsattacker, bedrägeri, en omöjlig inloggning, eller ett beteende som OneUptime inte kan placera | Medium |
| Skanningar, sonderingar, crawls, bottar, spam och ändringar i molnets granskningsloggar | Low |
| CrowdSecs egna testscenarier | Informational |

Med **Öppna ärenden från** på **Hög och högre** öppnar CrowdSecs exploits ärenden, och dess vardagliga bannlysningar av skannrar och lösenordsgissare förblir händelser för dina detektionsregler. Bara CrowdSecs egna detektioner öppnar ärenden. Ett beslut som någon har lagt till med `cscli` eller i CrowdSecs Console, en adress på en CrowdSec-blocklista, testlarmet och OneUptimes egna bannlysningar som kommer tillbaka har allvarlighetsgraden Informational, och öppnar inget. Ett larm som skickas två gånger, som `cscli notifications reinject` gör, sparas en gång.

## Blockera adresser med CrowdSec

Slå på **Blockera adresser med CrowdSec** på en anslutning, så bannlyses adresserna, intervallen och nätverken på ditt projekts [blocklista](/docs/telemetry/security-cases#blocklista) i CrowdSec. Varje bouncer som läser dess Local API, till exempel dess bouncers för brandväggen, nginx och Traefik, blockerar en adress eller ett intervall där den körs, så som den blockerar CrowdSecs egna bannlysningar. Blockeringar går igenom samma godkännanden, samma gränser för automatisk respons och samma **Häv** som på alla andra ställen där din blocklista tillämpas.

Reglaget är avslaget på en ny anslutning. Så här slår du på det:

1. Lägg till en maskin för OneUptime på CrowdSec-värden; kommandot skriver ut dess lösenord:

   ```bash
   sudo cscli machines add oneuptime --auto -f -
   ```

2. Låt OneUptime nå Local API, som lyssnar på `127.0.0.1:8080` om inget annat anges: ställ in `api.server.listen_uri` i CrowdSecs `config.yaml`, servera den över TLS eller bakom en `https`-proxy, och släpp igenom OneUptimes adresser i din brandvägg.
3. Redigera anslutningen, fyll i **Local API-URL** och **Maskin-ID**, ange lösenordet i **Maskinlösenord**, slå på **Blockera adresser med CrowdSec** och spara. En maskin som loggar in med ett TLS-certifikat anger i stället sitt **Klientcertifikat** och sin **Klientnyckel** (se [Logga in med ett TLS-certifikat](#logga-in-med-ett-tls-certifikat)). **Testa anslutningen** kontrollerar sedan att maskinen loggar in och läser OneUptimes bannlysningar, utan att ändra något.

Hur en bannlysning skapas, och hur den upphör:

- Varje blockering är ett bannlysningsbeslut, skapat så som `cscli decisions add` skapar ett, under scenariot `oneuptime/blocklist`. CrowdSec behåller det som ett manuellt beslut, så det delas aldrig med CrowdSecs Central API om du inte delar manuella beslut. OneUptime läser och tar bara bort sina egna bannlysningar, aldrig en som en person eller CrowdSec har skapat.
- En blockering med ett slut är en bannlysning till exakt det slutet, och CrowdSec häver den då själv, oavsett om OneUptime kan nå CrowdSec eller inte. En blockering tills den hävs är en bannlysning på 7 dagar, som förnyas när 3 dagar eller mindre återstår, så en bannlysning som OneUptime inte längre upprätthåller upphör inom en vecka.
- **Häv** tar bort bannlysningen inom en minut. En bannlysning som tas bort i CrowdSec, med `cscli decisions delete` eller en flush, skapas igen inom några minuter så länge blockeringen varar.
- En adress eller ett intervall på en av CrowdSecs tillåtelselistor bannlyses aldrig: blockeringen visar den som inte tillämpad där, med tillåtelselistans namn, och en redan skapad bannlysning tas bort så snart en tillåtelselista innehåller adressen.
- Ditt projekts egna adresser, till exempel dina **Betrodda proxyservrar**, lastbalanserare och edge-nätverk, blockeras aldrig någonstans, inte heller i CrowdSec. När CrowdSec själv bannlyser en av dem säger OneUptime det (se [När CrowdSec bannlyser en av dina egna adresser](#när-crowdsec-bannlyser-en-av-dina-egna-adresser)).
- En domän, en URL eller en fil skickas inte till CrowdSec.

När Local API inte kan nås ändras ingenting i CrowdSec: bannlysningarna som CrowdSec har finns kvar och upphör när de upphör. **Tillämpad hos** på **Blocklista** säger när CrowdSec senast höll varje blockering, och som vad CrowdSec håller den, och OneUptime försöker igen efter 1 minut och väntar sedan dubbelt så länge varje gång, upp till 30 minuter. En ny blockering väntar tills den kan skapas.

### Utmana med captcha

En utmaning - **Utmana det här nätverket** under Kampanjer, **Utmana i stället** på ett ärende, en policy för automatisk respons som utmanar - är ett `captcha`-beslut i CrowdSec så snart du slår på **Utmana med captcha** på anslutningen. Det skapas, läses tillbaka, förnyas och hävs som en bannlysning. Bara vissa bouncers visar en captcha:

| Bouncer | Vad den gör med ett `captcha`-beslut |
| --- | --- |
| nginx, OpenResty | Visar en captcha så snart den har en captcha-leverantörs nycklar (`CAPTCHA_PROVIDER`, `SITE_KEY`, `SECRET_KEY`). Tills dess gör den det som dess `FALLBACK_REMEDIATION` säger: bannlyser, om du inte har ändrat det. |
| Traefik | Visar en captcha så snart dess captcha-leverantör är inställd (`captchaProvider`, `captchaSiteKey`, `captchaSecretKey`), och bannlyser adressen tills dess. |
| Cloudflare Worker | Visar Cloudflare Turnstile, i varje zon vars `actions` innehåller `captcha`. |
| Brandvägg | Ingenting: den tillämpar bara bannlysningar (`supported_decisions_types: [ban]`), och släpper igenom adressen. |

Med reglaget avslaget tillämpas en utmaning inte i CrowdSec, och dess **Tillämpad hos** säger hur du ändrar det. En utmaning från en policy för automatisk respons, som faller tillbaka på en blockering där en utmaning inte kan hållas, är i stället en bannlysning där.

### Nätverk efter deras AS

Ett helt nätverk efter dess AS, så som **Utmana det här nätverket** under Kampanjer utmanar det, är ett beslut med omfånget `AS` i CrowdSec, med bara numret som värde (`64500` för `AS64500`): en captcha så snart **Utmana med captcha** är påslaget, och en bannlysning för en blockering av nätverket. Det läses tillbaka, förnyas och hävs som beslutet för en adress. Bara en bouncer som ber Local API om AS-beslut tillämpar det, till exempel Cloudflare Worker-bouncern, som matchar varje begärans AS. Bouncers för brandväggen, nginx, OpenResty och Traefik läser bara adresser och intervall, och blockeringens **Tillämpad hos** säger det.

## En Local API bakom din egen CA

När Local API levererar ett certifikat som din egen CA har signerat (`api.server.tls.cert_file` i CrowdSecs `config.yaml`), klistrar du in den CA:ns certifikat i **CA-certifikat**, under **Fler fält** i steget **Autentiseringsuppgifter**, med en **Local API-URL** som börjar med `https`. OneUptime kontrollerar då Local API:s certifikat bara mot den CA:n, med namnet och datumen fortfarande kontrollerade, och hoppar aldrig över kontrollen. Utan det kontrolleras Local API:s certifikat mot de CA:er som OneUptime litar på för varje begäran.

### Logga in med ett TLS-certifikat

En maskin kan logga in med ett TLS-klientcertifikat i stället för ett lösenord, CrowdSecs mTLS. Inget `cscli`-kommando lägger till den: Local API skapar maskinen första gången den loggar in, redan validerad, som `<the certificate's CN>@<OneUptime's address>`, när:

- `api.server.tls.ca_cert_path` i `config.yaml` anger den CA som signerade certifikatet;
- certifikatets OU är en som `api.server.tls.agents_allowed_ou` listar: `agent-ou` om du inte har ändrat det.

Till exempel, med din CA:s certifikat och nyckel:

```bash
printf 'extendedKeyUsage=clientAuth\n' > client.ext
openssl req -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -keyout oneuptime.key -out oneuptime.csr -subj "/OU=agent-ou/CN=oneuptime"
openssl x509 -req -in oneuptime.csr -CA ca.crt -CAkey ca.key -CAcreateserial -days 365 -extfile client.ext -out oneuptime.crt
```

Klistra in `oneuptime.crt` i **Klientcertifikat** och `oneuptime.key` i **Klientnyckel**, lämna **Maskin-ID** och **Maskinlösenord** tomma, och spara. OneUptime förvarar båda som det förvarar ett lösenord: krypterade och aldrig returnerade av API:t. En nyckel bakom en lösenfras avvisas: spara den utan, med `openssl pkey -in oneuptime.key -out oneuptime-plain.key`. **Testa anslutningen** anger den maskin som Local API loggade in OneUptime som.

## När CrowdSec bannlyser en av dina egna adresser

OneUptime blockerar aldrig en adress som ditt projekt litar på som sin egen - dess **Betrodda proxyservrar**, lastbalanserare, edge-nätverk, sonder och de adresser som dess poster anger - varken i CrowdSec eller någon annanstans. CrowdSec fattar dock sina egna beslut: ett scenario som utlöses av trafik som din egen proxy vidarebefordrar kan bannlysa proxyns adress, och varje bouncer stänger då ute alla bakom den.

När ett larm som CrowdSec skickar innehåller ett beslut om en av de adresserna - CrowdSecs eget, en persons eller en listas - säger OneUptime det direkt:

- larmets säkerhetshändelse börjar med det, som i `CrowdSec banned your own address 203.0.113.10.`, och säger vad adressen är; dess attribut `oneuptime.crowdsec.own_address` anger den;
- ett eget ärende öppnas, High, oavsett anslutningens **Öppna ärenden från**, och en senare bannlysning av adressen läggs till i det medan det är öppet. En anslutning som inte är aktiverad öppnar inget;
- dina Säkerhetsadministratörer, eller dina Projektägare där det inte finns någon, får ett e-postmeddelande med en länk till ärendet.

En privat adress räknas bara där en av dina poster anger den, till exempel ett intervall av betrodda proxyservrar: CrowdSecs eget `crowdsecurity/whitelists` håller som standard privata intervall utanför. Det som skyddar en adress anges bara där alla som läser ärendet får se det, så namnet på en värd eller en molnresurs utelämnas.

Ärendets **Responsplan** har åtgärden:

1. **Häv CrowdSecs bannlysning** avslutar via anslutningen varje beslut som gäller för adressen, oavsett vem som fattade det: ett klick medan **Blockera adresser med CrowdSec** är påslaget, för Projektägare, Projektadministratörer och Säkerhetsadministratörer. Annars ger steget kommandot som ska köras på CrowdSec-värden:

   ```bash
   sudo cscli decisions delete --ip 203.0.113.10
   ```

2. Lägg till adressen i en tillåtelselista på CrowdSec-värden (CrowdSec 1.6.8 eller senare), så att den aldrig bannlyses igen. Att lägga till den häver också direkt CrowdSecs beslut om den:

   ```bash
   sudo cscli allowlists create oneuptime-own-addresses -d "Your own addresses, from OneUptime"
   sudo cscli allowlists add oneuptime-own-addresses 203.0.113.10 -d "Your own address, from OneUptime"
   ```

Om adressen är en proxys bannlyste CrowdSec den eftersom den läste proxyns begäranden som proxyns egna: låt webbservern bakom proxyn logga varje begärans klientadress (dess `X-Forwarded-For`), så att CrowdSec bedömer klienten.

## Läs CrowdSecs beslut

Ett [threat intel-flöde](/docs/telemetry/threat-intelligence) med källan **CrowdSec-beslut** läser besluten som din Local API håller, så som en av dess bouncers läser dem, och matchar resten av dina händelser mot dem: en inloggning, en VPN-session eller ett flöde från en adress som CrowdSec bannlyser ger en träff, även om CrowdSec aldrig såg den. Det läser varje beslut, vem som än fattade det: CrowdSecs egna detektioner, gemenskapens blocklista som bara en Security Engine tar emot, Console och blocklistorna den prenumererar på, och en person med `cscli decisions add`.

:::steps
### Lägg till en bouncer för OneUptime

Lägg till en egen bouncer för OneUptime på CrowdSec-värden; kommandot skriver ut dess API-nyckel:

```bash
sudo cscli bouncers add oneuptime-threat-intel
```

En bouncers nyckel läser bara beslut. Återanvänd aldrig en annan bouncers nyckel: Local API håller reda på var varje bouncer befinner sig i sina beslut, och två läsare av en nyckel skulle var och en missa det som skickades till den andra.

### Låt OneUptime nå Local API

Local API lyssnar på `127.0.0.1:8080` om inget annat anges: ställ in `api.server.listen_uri` i CrowdSecs `config.yaml`, servera den över TLS eller bakom en `https`-proxy, och släpp igenom OneUptimes adresser i din brandvägg. Ett flöde kontrollerar Local API:s certifikat mot de CA:er som OneUptime litar på för varje begäran, och tar inte emot något eget CA-certifikat: en Local API som din egen CA har signerat läses av en anslutning (se [En Local API bakom din egen CA](#en-local-api-bakom-din-egen-ca)), inte av ett flöde.

### Skapa flödet

Öppna **Produkter → Säkerhetshändelser → Detektioner → Hotinformation**, klicka på **Skapa Flöde med hotinformation**, välj **CrowdSec-beslut** och fyll i dess **Local API-URL**, som en bouncers `api_url`, och **Bouncer-API-nyckel**. Ett nytt CrowdSec-flöde läses var 5:e minut.
:::

Så läser flödet beslut:

- Genom beslutsströmmen, `GET /v1/decisions/stream`, så som en bouncer gör: varje gällande beslut vid den första hämtningen och en gång om dagen (`startup=true`), och däremellan det som har ändrats sedan den senaste hämtningen. Det ber om varje beslut (`dedup=false`), om adresser och intervall, och inga av OneUptimes egna (`scenarios_not_containing=oneuptime/`).
- Varje beslut är en indikator, med sitt scenario som namn, så länge beslutet varar: den slutar träffa när beslutet upphör, hämtat eller inte. Ett beslut som tagits bort med `cscli decisions delete` slutar träffa vid nästa hämtning.
- Ett beslut om ett intervall, som de som Console:s blocklistor skapar, träffas av varje adress i intervallet. Ett beslut i simulering, som CrowdSec inte tillämpar någonstans, läses inte.
- OneUptimes egna bannlysningar, skapade under scenariot `oneuptime/blocklist` när [Blockera adresser med CrowdSec](#blockera-adresser-med-crowdsec) är påslaget, läses aldrig tillbaka som indikatorer, så en blockering kommer aldrig tillbaka som hotinformation som blockerar den igen.
- När en hämtning misslyckas kan Local API redan ha flyttat bouncern framåt, så nästa hämtning läser alla beslut igen. Det gör även den första hämtningen efter en ny **Local API-URL** eller **Bouncer-API-nyckel**.

Besluten tillhör CrowdSec: du får använda det som din Security Engine tar emot i dina egna verktyg, men aldrig lämna det vidare. Ett flödes indikatorer matchas bara mot händelserna i dess eget projekt och delas aldrig med ett annat projekt.

## Läs CrowdSecs blocklistor

CrowdSec Console levererar blocklistorna som din organisation prenumererar på som en Raw IP List-integration: en adress per rad, bakom ett användarnamn och ett lösenord. Ett [threat intel-flöde](/docs/telemetry/threat-intelligence) läser dem och matchar dina händelser mot dem:

1. Skapa en Raw IP List-integration i CrowdSec Console. IP-aggregering får vara påslagen: ett intervall som den skapar, till exempel `198.51.100.0/24`, träffas av varje adress i intervallet. Kopiera dess slutpunkt, användarnamn och lösenord.
2. Öppna **Produkter → Säkerhetshändelser → Detektioner → Hotinformation** i OneUptime, klicka på **Skapa Flöde med hotinformation** och välj **Lista med indikatorer**.
3. Klistra in slutpunkten som **List-URL**, välj **Användarnamn och lösenord** under **Inloggning** och klistra in båda. På CrowdSecs Community-abonnemang, som tillåter en nedladdning per dag, ställer du in **Hämtningsintervall (minuter)** på `1440`.

Listorna tillhör CrowdSec: du får använda dem i dina egna verktyg, men inte lämna dem vidare. OneUptime erbjuder ingen egen lista.

## Testa anslutningen

**Testa anslutningen** på en anslutnings rad och **Testa de här inställningarna** i formuläret körs i API-processen, inte i en bakgrundsworker. De kör de här kontrollerna i ordning:

| Kontroll | Vad den kontrollerar |
| --- | --- |
| **Konfiguration** | Inställningarna är antingen alla tomma, eller anger en Local API och en maskin - dess ID och lösenord, eller dess klientcertifikat och nyckel - och är välformade: varje certifikat i PEM, klientnyckeln certifikatets egen, och använda över `https`. Ingenting kontaktas när detta misslyckas. |
| **Reach CrowdSec's Local API** | `GET /health` svarar, och över `https` är dess certifikat giltigt: signerat av ditt **CA-certifikat** när du har angett ett. Utan någon Local API angiven säger kontrollen att anslutningen bara tar emot larm, och de tre nästa körs inte. |
| **Sign in to the Local API** | `POST /v1/watchers/login` godtar maskinen och dess lösenord, eller dess klientcertifikat, och anger maskinen den loggade in som. |
| **Read CrowdSec's allowlists** | `GET /v1/allowlists` svarar, och hur många adresser och intervall listorna innehåller. En Local API som är äldre än 1.6.8, och som inte har några, godkänns. |
| **Block with CrowdSec** | Bara med **Blockera adresser med CrowdSec** påslaget: maskinen kan läsa tillbaka OneUptimes beslut, och hur många som gäller. Kontrollen ändrar ingenting. |
| **Background workers**, **Security event storage** | OneUptimes egen sida: en process tar jobben från Worker-kön, som lägger in dina blockeringar i CrowdSec, och lagringen för säkerhetshändelser, där CrowdSecs larm sparas, svarar. |
| **Alerts received** | För en sparad anslutning: när det senaste larmet kom fram. Inget larm ännu är en varning, med en beskrivning av hur du skickar ett testlarm. |

Ett test bannlyser eller tar aldrig bort något. **Kopiera rapport** kopierar checklistan som JSON, utan lösenordet eller tokens.

## Felsökning

Anslutningens **Hälsa** visar **Väntar på larm** tills det första larmet kommer fram, därefter **Tar emot larm**, hur lång tid det än dröjer till nästa; **Ärenden pausade** betyder att anslutningen inte är aktiverad. CrowdSec skriver det pluginet svarade i sin egen logg, `/var/log/crowdsec.log`, som `HTTP server returned non 200 status code`.

:::details Inget larm kommer fram
- Kör `sudo cscli notifications list`: `oneuptime` måste finnas i listan och vara aktiv i en profil. En avisering som ingen profil anger skickar ingenting.
- `401`: intagningsnyckeln i `x-oneuptime-token` saknas, är fel eller har gått ut, och `422`: den är avstängd. Välj en nyckel i **Skicka larm** och kopiera aviseringen igen.
- `400`: adressen anger ingen CrowdSec-anslutning i det här projektet. Kopiera adressen från anslutningens **Skicka larm**: den slutar på anslutningens ID.
- Ingenting alls i loggen: CrowdSec-värden kan inte nå ditt OneUptime. Kontrollera utgående HTTPS från den, och dess proxy.
:::

:::details Anslutningstestet misslyckas vid Reach CrowdSec's Local API
`CrowdSec Local API health check could not be completed` betyder att ingenting svarade: Local API lyssnar på `127.0.0.1` som standard, så OneUptime kan inte nå den förrän `api.server.listen_uri` och din brandvägg tillåter det. En varning om att den svarar över `http` betyder att maskinens lösenord korsar nätverket okrypterat: servera Local API över TLS, eller sätt en `https`-proxy framför den.
:::

:::details Anslutningstestet misslyckas vid Sign in to the Local API
`CrowdSec Local API login failed (HTTP 401)` slutar med vad du ska göra: kontrollera maskin-ID:t och lösenordet med `sudo cscli machines list`, validera en maskin som inte är validerad än med `sudo cscli machines validate oneuptime`, eller lägg till en maskin som loggar in med ett lösenord. Spara ett nytt lösenord med **Uppdatera inloggningsuppgifter**.

Med ett klientcertifikat säger felet vad Local API ville ha: en OU som `api.server.tls.agents_allowed_ou` listar, ett certifikat signerat av den CA som finns i `api.server.tls.ca_cert_path`, eller ingen maskin som loggar in med ett lösenord under samma namn. Skapa certifikatet igen som i [Logga in med ett TLS-certifikat](#logga-in-med-ett-tls-certifikat), eller ändra Local API:s `config.yaml`.
:::

:::details Ett certifikat avvisas
`The Local API's certificate is signed by a CA OneUptime does not trust`: klistra in certifikatet för den CA som signerade `api.server.tls.cert_file` i **CA-certifikat**. När anslutningen redan har ett är det inte den CA:ns: klistra in rätt certifikat. Ett certifikat som har gått ut, ännu inte är giltigt eller inte gäller namnet i **Local API-URL** anges som sådant: förnya det, kontrollera båda klockorna, eller nå Local API via ett namn som dess certifikat listar. OneUptime hoppar aldrig över kontrollen.

`The Local API refused the client certificate`: signera det med den CA som finns i `api.server.tls.ca_cert_path`, eller skapa ett nytt när det har gått ut eller återkallats. En nyckel bakom en lösenfras, eller en som inte hör till certifikatet, avvisas innan något kontaktas.
:::

:::details En blockering tillämpas inte i CrowdSec
Håll muspekaren över dess **Tillämpad hos**: den anger en tillåtelselista som innehåller adressen, en utmaning som CrowdSec inte tillämpar medan **Utmana med captcha** är avslaget, eller felet från Local API. En blockering som CrowdSec håller säger som vad CrowdSec håller den, och vilka bouncers som inte tillämpar den: en captcha visas inte av brandväggsbouncern, och ett nätverk efter dess AS tillämpas bara av en bouncer som läser AS-beslut. Så länge Local API inte kan nås fortsätter OneUptime att försöka, och bannlysningarna som CrowdSec redan har fortsätter att gälla.
:::

:::details Senaste fel för ett flöde med CrowdSec-beslut säger att Local API avvisade bouncerns API-nyckel
`HTTP 403: {"message":"access forbidden"}`: Local API känner inte till någon bouncer med den nyckeln. Kontrollera den med `sudo cscli bouncers list`, lägg till en med `sudo cscli bouncers add oneuptime-threat-intel`, och spara dess nyckel med flödets **Uppdatera inloggningsuppgifter**. `could not be reached` betyder att OneUptime inte kan nå **Local API-URL**: se [Läs CrowdSecs beslut](#läs-crowdsecs-beslut).
:::

:::details CrowdSec skickar sina larm, men inget sparas
OneUptime sparar det CrowdSec skickar inom den begäran som bär det, oavsett om det körs bakgrundsworkers: inget sparas senare. När ett larm inte kan sparas svarar OneUptime `503` med `Retry-After`, och **Testa anslutningen** visar en misslyckad kontroll **Security event storage**. På en egenvärdad installation kontrollerar du att ClickHouse körs och att appen kan nå den.
:::

## Nästa steg

:::cards
- [Säkerhetshändelser](/docs/telemetry/security-events): Sök, korrelera och larma på det CrowdSec skickar.
- [Säkerhetsärenden](/docs/telemetry/security-cases): Arbeta med ärendena som CrowdSecs detektioner öppnar, och blockera utifrån dem.
- [Hotunderrättelser](/docs/telemetry/threat-intelligence): Matcha dina händelser mot CrowdSecs beslut och blocklistor.
- [Översikt över integrationer](/docs/integrations/index): De andra verktygen du kan ansluta.
:::
