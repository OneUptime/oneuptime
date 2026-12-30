# CrowdSec

Modtag advarslerne fra [CrowdSec](https://www.crowdsec.net/) i OneUptimes sikkerhedsbegivenheder, efterhånden som CrowdSec udløser dem, blokér adresserne på dit projekts blokeringsliste med CrowdSec, og match dine begivenheder mod de adresser, CrowdSec bandlyser. CrowdSecs eget notifikationsplugin sender hver advarsel til en CrowdSec-forbindelse, som åbner sager ud fra CrowdSecs registreringer. Når du slår blokering til, bandlyser OneUptime hver adresse og hvert netværk, du blokerer, via CrowdSecs Local API, udfordrer med en captcha, hvor dine bouncere kan vise en, og hver bouncer, der læser Local API'en, håndhæver det. Når CrowdSec selv bandlyser en af dine egne adresser, siger OneUptime det med det samme. Et feed med trusselsinformation læser CrowdSecs beslutninger, som en bouncer gør, så også et login eller en VPN-session fra en adresse, som CrowdSec har bandlyst et andet sted, bliver matchet.

:::cards
- [Opsæt forbindelsen](#opsæt-forbindelsen): En forbindelse og den notifikation, der sender CrowdSecs advarsler til den.
- [Hvad der modtages](#hvad-der-modtages): Hvordan hver CrowdSec-advarsel bliver en sikkerhedsbegivenhed.
- [Blokér adresser med CrowdSec](#blokér-adresser-med-crowdsec): Bandlys adresserne og netværkene på din blokeringsliste i CrowdSec, eller udfordr dem med en captcha.
- [Din egen CA og maskiner med et certifikat](#en-local-api-bag-din-egen-ca): Nå en Local API, som din egen CA har signeret, og log ind med et TLS-certifikat.
- [Når CrowdSec bandlyser din egen adresse](#når-crowdsec-bandlyser-en-af-dine-egne-adresser): Den sag, den åbner, og løsningen.
- [Læs CrowdSecs beslutninger](#læs-crowdsecs-beslutninger): De adresser, CrowdSec bandlyser, inklusive fællesskabets blokeringsliste, som et feed med trusselsinformation.
- [Læs CrowdSecs blokeringslister](#læs-crowdsecs-blokeringslister): De lister, CrowdSec Console leverer, som et feed med trusselsinformation.
- [Fejlfinding](#fejlfinding): Hvad hver fejl betyder, og hvad du skal ændre.
:::

## Sådan fungerer det

```mermaid title="Fra en CrowdSec-advarsel til en sikkerhedsbegivenhed"
flowchart TB
    crowdsec["CrowdSec giver<br/>en advarsel"] --> profile["En profil sender den<br/>til notifikationen<br/>oneuptime"]
    profile --> post["http-pluginet<br/>poster den til<br/>forbindelsen"]
    post --> event["Den gemmes som<br/>Detection Finding"]
```

CrowdSecs Local API giver hver advarsel, som en profil sender til en notifikation, videre til den notifikations plugin. Forbindelsens notifikation bruger CrowdSecs `http`-plugin: Det poster advarslen, i CrowdSecs eget JSON, til indtagelsen af sikkerhedsbegivenheder med din indtagelsesnøgle og navngiver forbindelsen. OneUptime gemmer den som en [OCSF](https://schema.ocsf.io/)-begivenhed Detection Finding (klasse `2004`), holder den op mod dine registreringsregler og åbner en sag ud fra hver af CrowdSecs egne registreringer, der når forbindelsens niveau for **Åbn sager fra**. Intet polles: En advarsel kommer frem sekunder efter, at CrowdSec udløser den.

## Før du går i gang

- I OneUptime rollen Projektejer, Projektadministrator eller Sikkerhedsadministrator. Sikkerhedsmedlem og Sikkerhedsseer kan se forbindelser, men ikke ændre dem.
- CrowdSec 1.5 eller nyere, med dens Local API og det `http`-notifikationsplugin, den leveres med. Denne side er skrevet ud fra CrowdSec v1.8.2.
- Udgående HTTPS fra den vært, der kører CrowdSecs Local API, til dit OneUptime.
- For også at blokere adresser: en Local API, som OneUptime kan nå, og en maskine til OneUptime, med en adgangskode eller et TLS-klientcertifikat (se [Blokér adresser med CrowdSec](#blokér-adresser-med-crowdsec)).
- For at læse CrowdSecs beslutninger: en Local API, som OneUptime kan nå, og en bouncer til OneUptime (se [Læs CrowdSecs beslutninger](#læs-crowdsecs-beslutninger)).

## Opsæt forbindelsen

:::steps
### Tilføj forbindelsen i OneUptime

Åbn **Produkter → Sikkerhedshændelser → Forbindelser** (`/dashboard/{projectId}/security-events/connections`), klik på **Tilføj forbindelse**, vælg **CrowdSec**, og klik på **Næste**. For kun at modtage advarsler skal du lade alle indstillinger i tabellen nedenfor være tomme; for også at blokere adresser skal du udfylde dem.

### Test den, før du gemmer

Klik på **Test disse indstillinger** under **Test, før du gemmer**. Uden en Local API angivet siger testen det og kontakter intet; med en Local API angivet når testen den, logger på som maskinen og gemmer intet. Klik derefter på **Næste**, giv forbindelsen et **Navn** i trinnet **Advarsler**, vælg værdien for **Åbn sager fra**, og opret den.

### Gem notifikationen på CrowdSec-værten

Når forbindelsen oprettes, åbnes dens **Send advarsler**, som du senere åbner igen fra forbindelsens række. Vælg en nøgle under **Vælg en indtagelsesnøgle**, og gem så den viste notifikation, med din nøgle og din forbindelse allerede udfyldt, på den vært, der kører CrowdSecs Local API:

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

### Send dine profilers advarsler til denne notifikation

Tilføj i `/etc/crowdsec/profiles.yaml` `oneuptime` til `notifications` for hver profil, hvis advarsler OneUptime skal modtage, og genindlæs derefter CrowdSec:

```yaml title="/etc/crowdsec/profiles.yaml"
notifications:
  - oneuptime
```

```bash
sudo systemctl reload crowdsec
```

### Send en testadvarsel

```bash
sudo cscli notifications test oneuptime
```

**Send advarsler** viser, hvornår den kommer frem, og **Vis advarsler** åbner den i sikkerhedsbegivenhederne. Det er en begivenhed med alvorligheden Informational, og den åbner ingen sag.
:::

| Indstilling | Hvad du skal angive |
| --- | --- |
| **Local API-URL** | Kun til at blokere adresser: hvor OneUptime når CrowdSecs Local API, fx `https://crowdsec.example.com:8080`. Brug `https`, hvor forbindelsen krydser et netværk. |
| **Maskine-ID** | Kun til at blokere adresser: den maskine, OneUptime logger på som med en adgangskode, tilføjet på CrowdSec-værten med `sudo cscli machines add oneuptime --auto -f -`. En maskine, der logger på med et certifikat, behøver intet. |
| **Blokér adresser med CrowdSec** | Slået fra på en ny forbindelse. Slået til bandlyser den adresserne, intervallerne og netværkene på din blokeringsliste i CrowdSec og kræver Local API-URL'en og en maskine (se [Blokér adresser med CrowdSec](#blokér-adresser-med-crowdsec)). |
| **Udfordr med en captcha** | Slået fra på en ny forbindelse. Slået til er en udfordring en captcha-beslutning i CrowdSec. Slå den kun til, når dine bouncere kan vise en captcha: En firewall-bouncer kan ikke og lukker adressen igennem (se [Udfordr med en captcha](#udfordr-med-en-captcha)). |
| **Maskinadgangskode** | Kun til at blokere adresser: den adgangskode, `cscli` udskrev for maskinen. Lad den være tom for en maskine, der logger på med et certifikat. Den krypteres, returneres aldrig af API'et og vises aldrig igen. Erstat den med **Opdater legitimationsoplysninger** på forbindelsen. |
| **CA-certifikat** | Under **Flere felter**, valgfrit: din egen CA's certifikat i PEM, når den har signeret Local API'ens certifikat. OneUptime kontrollerer så Local API'ens certifikat mod det (se [En Local API bag din egen CA](#en-local-api-bag-din-egen-ca)). |
| **Klientcertifikat** | Under **Flere felter**, valgfrit: for en maskine, der logger på med et TLS-certifikat i stedet for en adgangskode, dens certifikat i PEM. |
| **Klientnøgle** | Under **Flere felter**, sammen med klientcertifikatet: dets private nøgle i PEM, uden adgangssætning. Krypteres ligesom adgangskoden. |

Trinnet **Advarsler** har også en valgfri **Beskrivelse** og **Aktiveret**, som starter slået til. En forbindelse, der ikke er aktiveret, beholder de advarsler, den modtager, som begivenheder og åbner ingen sag ud fra dem.

I en container lægges notifikationen i den mappe, der er monteret på `/etc/crowdsec/notifications/`, og en genstart af containeren indlæser den. En Kubernetes-installation angiver den i sine Helm-værdier under `config.notifications`, med `profiles.yaml` ved siden af under `config`.

## Hvad der modtages

Hver advarsel, CrowdSec sender, bliver én begivenhed Detection Finding (OCSF-klasse `2004`), med leverandør og produkt `CrowdSec`:

| CrowdSec-felt | OneUptime-kolonne |
| --- | --- |
| `uuid`, eller en hash for en advarsel uden et | Begivenheds-UID, som også dubletter fjernes efter |
| `stop_at`, eller `start_at` | Begivenhedens tidspunkt |
| `scenario` | Regel-ID og regelnavnet: scenariets titel på CrowdSec Hub eller dets navn |
| `source.ip`, eller `source.value` for en `Ip`-advarsel | Aktørens IP |
| `target_fqdn` eller `target_host` for advarslen eller dens begivenheder, ellers den `machine`, dens begivenheder nævner | Målvært |
| `target_user`, `target_uri` | Målbruger og -ressource |
| Den første beslutnings `type` | Status: `Blocked` for en bandlysning, `Challenge` for en captcha, `Logged` uden beslutning eller i simuleringstilstand |
| Scenariets adfærd | Alvorlighed og dets MITRE ATT&CK-taktikker og -teknikker |
| Alt andet, som `source.cn`, `source.as_name` og `events_count` | `attributes`: advarslens felter fladet ud til nøgler med punktummer, dens første 10 begivenheder i fuld længde og OneUptimes aflæsning under `crowdsec.` |

En CrowdSec-advarsel har ingen egen alvorlighed, så OneUptime tager den fra det, scenariet registrerer, sådan som CrowdSec Hub mærker det (`ssh:bruteforce`, `http:exploit`):

| Adfærd | Alvorlighed |
| --- | --- |
| Et exploit, fx en CVE eller det, AppSec-komponenten blokerede, eller det, en angriber gør, når vedkommende er kommet ind | High |
| Brute force, denial of service, svindel, et umuligt login eller en adfærd, OneUptime ikke kan placere | Medium |
| Scanninger, sonderinger, crawls, bots, spam og ændringer i cloud-audit | Low |
| CrowdSecs egne testscenarier | Informational |

Med **Åbn sager fra** på **Høj og højere** åbner CrowdSecs exploits sager, og dens daglige bandlysninger af scannere og adgangskodegættere forbliver begivenheder for dine registreringsregler. Kun CrowdSecs egne registreringer åbner sager. En beslutning, som nogen har tilføjet med `cscli` eller i CrowdSecs Console, en adresse på en CrowdSec-blokeringsliste, testadvarslen og OneUptimes egne bandlysninger, der kommer tilbage, er Informational og åbner ingen. En advarsel, der sendes to gange, som `cscli notifications reinject` gør, gemmes én gang.

## Blokér adresser med CrowdSec

Slå **Blokér adresser med CrowdSec** til på en forbindelse, og adresserne, intervallerne og netværkene på dit projekts [blokeringsliste](/docs/telemetry/security-cases#blokeringsliste) bandlyses i CrowdSec. Hver bouncer, der læser dens Local API, som dens firewall-, nginx- og Traefik-bouncere, blokerer en adresse eller et interval, hvor den kører, ligesom den blokerer CrowdSecs egne bandlysninger. Blokeringer går gennem de samme godkendelser og de samme grænser for automatisk reaktion og ophæves med den samme **Ophæv** som alle andre steder, hvor din blokeringsliste håndhæves.

Kontakten er slået fra på en ny forbindelse. Sådan slår du den til:

1. Tilføj en maskine til OneUptime på CrowdSec-værten; kommandoen udskriver dens adgangskode:

   ```bash
   sudo cscli machines add oneuptime --auto -f -
   ```

2. Lad OneUptime nå CrowdSecs Local API, som lytter på `127.0.0.1:8080`, medmindre andet er angivet: Sæt `api.server.listen_uri` i CrowdSecs `config.yaml`, server den over TLS eller bag en `https`-proxy, og lad OneUptimes adresser komme gennem din firewall.
3. Redigér forbindelsen, udfyld **Local API-URL** og **Maskine-ID**, angiv adgangskoden i **Maskinadgangskode**, slå **Blokér adresser med CrowdSec** til, og gem. En maskine, der logger på med et TLS-certifikat, angiver i stedet sit **Klientcertifikat** og sin **Klientnøgle** (se [Log på med et TLS-certifikat](#log-på-med-et-tls-certifikat)). **Test forbindelse** kontrollerer derefter, at maskinen logger på og læser OneUptimes bandlysninger, uden at ændre noget.

Sådan oprettes en bandlysning, og sådan ophører den:

- Hver blokering er én bandlysningsbeslutning, oprettet sådan som `cscli decisions add` opretter en, under scenariet `oneuptime/blocklist`. CrowdSec gemmer den som en manuel beslutning, så den deles aldrig med CrowdSecs Central API, medmindre du deler manuelle beslutninger. OneUptime læser og fjerner kun sine egne bandlysninger, aldrig en, som en person eller CrowdSec har oprettet.
- En blokering med en slutning er en bandlysning indtil præcis den slutning, og CrowdSec ophæver den da selv, uanset om OneUptime kan nå den eller ej. En blokering, indtil den ophæves, er en bandlysning på 7 dage, der fornyes, når der er 3 dage eller mindre tilbage, så en bandlysning, OneUptime ikke længere holder ved lige, ophører inden for en uge.
- **Ophæv** fjerner bandlysningen inden for et minut. En bandlysning, der er fjernet i CrowdSec, med `cscli decisions delete` eller en flush, oprettes igen inden for få minutter, så længe blokeringen varer.
- En adresse eller et interval på en af CrowdSecs tilladelseslister bandlyses aldrig: Blokeringen viser den som ikke håndhævet dér, med navnet på tilladelseslisten, og en allerede oprettet bandlysning fjernes, så snart en tilladelsesliste indeholder adressen.
- Dit projekts egne adresser, som dine **Betroede proxyer**, load balancere og edge-netværk, blokeres aldrig nogen steder, heller ikke i CrowdSec. Når CrowdSec selv bandlyser en af dem, siger OneUptime det (se [Når CrowdSec bandlyser en af dine egne adresser](#når-crowdsec-bandlyser-en-af-dine-egne-adresser)).
- Et domæne, en URL eller en fil sendes ikke til CrowdSec.

Når CrowdSecs Local API ikke kan nås, ændres intet i CrowdSec: De bandlysninger, den har, bliver og ophører, når de ophører. **Håndhævet hos** på **Blokeringsliste** siger, hvornår CrowdSec sidst havde hver blokering, og som hvad den har den, og OneUptime prøver igen efter 1 minut og venter derefter dobbelt så længe hver gang, op til 30 minutter. En ny blokering venter, indtil den kan oprettes.

### Udfordr med en captcha

En udfordring - **Udfordr dette netværk** under Kampagner, **Udfordr i stedet** på en sag, en politik for automatisk reaktion, der udfordrer - er en `captcha`-beslutning i CrowdSec, så snart du slår **Udfordr med en captcha** til på forbindelsen. Den oprettes, læses tilbage, fornyes og ophæves ligesom en bandlysning. Kun nogle bouncere viser en captcha:

| Bouncer | Hvad den gør med en `captcha`-beslutning |
| --- | --- |
| nginx, OpenResty | Viser en captcha, så snart den har en captcha-udbyders nøgler (`CAPTCHA_PROVIDER`, `SITE_KEY`, `SECRET_KEY`). Indtil da gør den, hvad dens `FALLBACK_REMEDIATION` siger: bandlyser, medmindre du har ændret det. |
| Traefik | Viser en captcha, så snart dens captcha-udbyder er sat op (`captchaProvider`, `captchaSiteKey`, `captchaSecretKey`), og bandlyser adressen indtil da. |
| Cloudflare Worker | Viser Cloudflare Turnstile i hver zone, hvis `actions` indeholder `captcha`. |
| Firewall | Intet: Den håndhæver kun bandlysninger (`supported_decisions_types: [ban]`) og lukker adressen igennem. |

Med kontakten slået fra anvendes en udfordring ikke i CrowdSec, og dens **Håndhævet hos** siger, hvordan du ændrer det. En udfordring fra en politik for automatisk reaktion, som falder tilbage til en blokering, hvor en udfordring ikke kan holdes, er i stedet en bandlysning dér.

### Netværk ud fra deres AS

Et helt netværk ud fra dets AS, sådan som **Udfordr dette netværk** under Kampagner udfordrer det, er en beslutning med scope `AS` i CrowdSec, med kun nummeret som værdi (`64500` for `AS64500`): en captcha, så snart **Udfordr med en captcha** er slået til, og en bandlysning for en blokering af netværket. Den læses tilbage, fornyes og ophæves ligesom en adresses beslutning. Kun en bouncer, der beder Local API'en om AS-beslutninger, håndhæver den, som Cloudflare Worker-bounceren, der matcher hver forespørgsels AS. Firewall-, nginx-, OpenResty- og Traefik-bouncerne læser kun adresser og intervaller, og blokeringens **Håndhævet hos** siger det.

## En Local API bag din egen CA

Når Local API'en leverer et certifikat, som din egen CA har signeret (`api.server.tls.cert_file` i CrowdSecs `config.yaml`), så indsæt den CA's certifikat i **CA-certifikat**, under **Flere felter** i trinnet **Loginoplysninger**, med en **Local API-URL**, der starter med `https`. OneUptime kontrollerer så Local API'ens certifikat mod kun den CA, mens navnet og datoerne stadig kontrolleres, og springer aldrig kontrollen over. Uden det kontrolleres Local API'ens certifikat mod de CA'er, OneUptime har tillid til for hver forespørgsel.

### Log på med et TLS-certifikat

En maskine kan logge på med et TLS-klientcertifikat i stedet for en adgangskode, CrowdSecs mTLS. Ingen `cscli`-kommando tilføjer den: Local API'en opretter maskinen første gang, den logger på, allerede valideret, som `<the certificate's CN>@<OneUptime's address>`, når:

- `api.server.tls.ca_cert_path` i `config.yaml` nævner den CA, der signerede certifikatet;
- certifikatets OU er en, som `api.server.tls.agents_allowed_ou` angiver: `agent-ou`, medmindre du har ændret det.

For eksempel med din CA's certifikat og nøgle:

```bash
printf 'extendedKeyUsage=clientAuth\n' > client.ext
openssl req -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -keyout oneuptime.key -out oneuptime.csr -subj "/OU=agent-ou/CN=oneuptime"
openssl x509 -req -in oneuptime.csr -CA ca.crt -CAkey ca.key -CAcreateserial -days 365 -extfile client.ext -out oneuptime.crt
```

Indsæt `oneuptime.crt` i **Klientcertifikat** og `oneuptime.key` i **Klientnøgle**, lad **Maskine-ID** og **Maskinadgangskode** være tomme, og gem. OneUptime gemmer begge, som den gemmer en adgangskode: krypteret og aldrig returneret af API'et. En nøgle bag en adgangssætning afvises: Gem den uden, med `openssl pkey -in oneuptime.key -out oneuptime-plain.key`. **Test forbindelse** nævner den maskine, Local API'en loggede den på som.

## Når CrowdSec bandlyser en af dine egne adresser

OneUptime blokerer aldrig en adresse, dit projekt stoler på som sin egen - dets **Betroede proxyer**, load balancere, edge-netværk, sonder og de adresser, dets poster nævner -, hverken i CrowdSec eller andre steder. CrowdSec træffer dog sine egne beslutninger: Et scenarie, der udløses af trafik, som din egen proxy videresender, kan bandlyse proxyens adresse, og hver bouncer afskærer så alle bag den.

Når en advarsel, som CrowdSec sender, indeholder en beslutning om en af disse adresser - dens egen, en persons eller en listes -, siger OneUptime det med det samme:

- advarslens sikkerhedsbegivenhed begynder med det, som i `CrowdSec banned your own address 203.0.113.10.`, og siger, hvad adressen er; dens attributter `oneuptime.crowdsec.own_address` nævner den;
- en sag for sig åbnes, High, uanset forbindelsens **Åbn sager fra**, og en senere bandlysning af adressen kommer med i den, mens den er åben. En forbindelse, der ikke er aktiveret, åbner ingen;
- dine Sikkerhedsadministratorer, eller dine Projektejere, hvor der ingen er, får en e-mail med et link til sagen.

En privat adresse tæller kun, hvor en af dine poster nævner den, som et interval af betroede proxyer: CrowdSecs egen `crowdsecurity/whitelists` holder som standard private intervaller ude. Det, der beskytter en adresse, nævnes kun, hvor alle, der læser sagen, må se det, så navnet på en vært eller en cloudressource udelades.

Sagens **Responsplan** har løsningen:

1. **Ophæv CrowdSecs bandlysning** afslutter via forbindelsen hver beslutning, der er i kraft for adressen, uanset hvem der traf den: ét klik, mens **Blokér adresser med CrowdSec** er slået til, for Projektejere, Projektadministratorer og Sikkerhedsadministratorer. Ellers giver trinnet den kommando, der skal køres på CrowdSec-værten:

   ```bash
   sudo cscli decisions delete --ip 203.0.113.10
   ```

2. Sæt adressen på en tilladelsesliste på CrowdSec-værten (CrowdSec 1.6.8 eller nyere), så den aldrig bandlyses igen. At tilføje den ophæver også straks CrowdSecs beslutninger om den:

   ```bash
   sudo cscli allowlists create oneuptime-own-addresses -d "Your own addresses, from OneUptime"
   sudo cscli allowlists add oneuptime-own-addresses 203.0.113.10 -d "Your own address, from OneUptime"
   ```

Hvis adressen er en proxys, bandlyste CrowdSec den, fordi den læste proxyens forespørgsler som proxyens egne: Få webserveren bag proxyen til at logge hver forespørgsels klientadresse (dens `X-Forwarded-For`), så CrowdSec bedømmer klienten.

## Læs CrowdSecs beslutninger

Et [feed med trusselsinformation](/docs/telemetry/threat-intelligence) med kilden **CrowdSec-beslutninger** læser de beslutninger, din Local API har, sådan som en af dens bouncere læser dem, og matcher resten af dine begivenheder mod dem: Et login, en VPN-session eller et flow fra en adresse, som CrowdSec bandlyser, bliver matchet, selv om CrowdSec aldrig så den. Det læser hver beslutning, uanset hvem der traf den: CrowdSecs egne registreringer, fællesskabets blokeringsliste, som kun en Security Engine modtager, Console og de blokeringslister, den abonnerer på, og en person med `cscli decisions add`.

:::steps
### Tilføj en bouncer til OneUptime

Tilføj en bouncer, der kun hører til OneUptime, på CrowdSec-værten; kommandoen udskriver dens API-nøgle:

```bash
sudo cscli bouncers add oneuptime-threat-intel
```

En bouncers nøgle læser kun beslutninger. Genbrug aldrig en anden bouncers nøgle: Local API'en holder styr på, hvor hver bouncer er nået til i sine beslutninger, og to læsere af én nøgle ville hver gå glip af det, der blev sendt til den anden.

### Lad OneUptime nå Local API'en

Local API'en lytter på `127.0.0.1:8080`, medmindre andet er angivet: Sæt `api.server.listen_uri` i CrowdSecs `config.yaml`, server den over TLS eller bag en `https`-proxy, og lad OneUptimes adresser komme gennem din firewall. Et feed kontrollerer Local API'ens certifikat mod de CA'er, OneUptime har tillid til for hver forespørgsel, og tager intet CA-certifikat af sig selv: En Local API, som din egen CA har signeret, læses af en forbindelse (se [En Local API bag din egen CA](#en-local-api-bag-din-egen-ca)), ikke af et feed.

### Opret feedet

Åbn **Produkter → Sikkerhedshændelser → Detektioner → Trusselsinformation**, klik på **Opret Feed med trusselsinformation**, vælg **CrowdSec-beslutninger**, og udfyld dets **Local API-URL**, som en bouncers `api_url`, og **Bouncer-API-nøgle**. Et nyt CrowdSec-feed læses hvert 5. minut.
:::

Sådan læser feedet beslutninger:

- Gennem beslutningsstrømmen, `GET /v1/decisions/stream`, som en bouncer gør: hver gældende beslutning ved den første hentning og én gang om dagen (`startup=true`), og ind imellem det, der er ændret siden seneste hentning. Det beder om hver beslutning (`dedup=false`), om adresser og intervaller, og ingen af OneUptimes egne (`scenarios_not_containing=oneuptime/`).
- Hver beslutning er en indikator, med sit scenarie som navn, så længe beslutningen varer: Den holder op med at matche, når beslutningen ophører, hentet eller ej. En beslutning, der er slettet med `cscli decisions delete`, holder op med at matche ved næste hentning.
- En beslutning om et interval, som dem Console's blokeringslister opretter, matches af hver adresse i intervallet. En beslutning i simulering, som CrowdSec ikke håndhæver nogen steder, læses ikke.
- OneUptimes egne bandlysninger, oprettet under scenariet `oneuptime/blocklist`, når [Blokér adresser med CrowdSec](#blokér-adresser-med-crowdsec) er slået til, læses aldrig tilbage som indikatorer, så en blokering kommer aldrig tilbage som trusselsinformation, der blokerer den igen.
- Når en hentning mislykkes, kan Local API'en allerede have flyttet bounceren videre, så næste hentning læser alle beslutninger igen. Det gør den første hentning efter en ny **Local API-URL** eller **Bouncer-API-nøgle** også.

Beslutningerne tilhører CrowdSec: Du må bruge det, din Security Engine modtager, i dine egne værktøjer, men aldrig give det videre. Et feeds indikatorer matches kun mod begivenhederne i dets eget projekt og deles aldrig med et andet projekt.

## Læs CrowdSecs blokeringslister

CrowdSec Console leverer de blokeringslister, din organisation abonnerer på, som en Raw IP List-integration: én adresse pr. linje, bag et brugernavn og en adgangskode. Et [feed med trusselsinformation](/docs/telemetry/threat-intelligence) læser dem og matcher dine begivenheder mod dem:

1. Opret en Raw IP List-integration i CrowdSec Console. IP-aggregering må gerne forblive slået til: Et interval, den opretter, såsom `198.51.100.0/24`, matches af hver adresse i det. Kopiér dens endpoint, brugernavn og adgangskode.
2. Åbn **Produkter → Sikkerhedshændelser → Detektioner → Trusselsinformation** i OneUptime, klik på **Opret Feed med trusselsinformation**, og vælg **Liste over indikatorer**.
3. Indsæt endpointet som **Liste-URL**, vælg **Brugernavn og adgangskode** under **Login**, og indsæt begge. På CrowdSecs Community-plan, som tillader én download om dagen, skal du sætte **Hentningsinterval (minutter)** til `1440`.

Listerne tilhører CrowdSec: Du må bruge dem i dine egne værktøjer, men ikke give dem videre. OneUptime tilbyder ingen egen liste.

## Test forbindelse

**Test forbindelse** på en forbindelses række og **Test disse indstillinger** i formularen kører i API-processen, ikke i en baggrundsworker. De kører disse kontroller i rækkefølge:

| Kontrol | Hvad den kontrollerer |
| --- | --- |
| **Konfiguration** | Indstillingerne er enten alle tomme eller nævner en Local API og én maskine - dens ID og adgangskode eller dens klientcertifikat og nøgle - og er velformede: hvert certifikat i PEM, klientnøglen certifikatets egen, og brugt over `https`. Der kontaktes intet, når dette mislykkes. |
| **Reach CrowdSec's Local API** | `GET /health` svarer, og over `https` er dens certifikat gyldigt: signeret af dit **CA-certifikat**, når du har angivet et. Uden en Local API angivet siger kontrollen, at forbindelsen kun modtager advarsler, og de næste tre køres ikke. |
| **Sign in to the Local API** | `POST /v1/watchers/login` accepterer maskinen og dens adgangskode eller dens klientcertifikat og nævner den maskine, den loggede på som. |
| **Read CrowdSec's allowlists** | `GET /v1/allowlists` svarer, og hvor mange adresser og intervaller listerne indeholder. En Local API ældre end 1.6.8, som ikke har nogen, består. |
| **Block with CrowdSec** | Kun med **Blokér adresser med CrowdSec** slået til: Maskinen kan læse OneUptimes beslutninger tilbage, og hvor mange der er i kraft. Kontrollen ændrer intet. |
| **Background workers**, **Security event storage** | OneUptimes egen side: en proces tager jobbene fra Worker-køen, som lægger dine blokeringer ind i CrowdSec, og lageret for sikkerhedsbegivenheder, hvor CrowdSecs advarsler gemmes, svarer. |
| **Alerts received** | For en gemt forbindelse: hvornår den seneste advarsel kom frem. Ingen endnu giver en advarsel med en forklaring på, hvordan du sender en testadvarsel. |

En test bandlyser eller fjerner aldrig noget. **Kopiér rapport** kopierer tjeklisten som JSON, uden adgangskoden eller tokens.

## Fejlfinding

Forbindelsens **Sundhed** viser **Venter på advarsler**, indtil den første advarsel kommer frem, derefter **Modtager advarsler**, uanset hvor længe den næste er om at komme; **Sager sat på pause** betyder, at forbindelsen ikke er aktiveret. CrowdSec skriver det, pluginet svarede, i sin egen log, `/var/log/crowdsec.log`, som `HTTP server returned non 200 status code`.

:::details Der kommer ingen advarsel frem
- Kør `sudo cscli notifications list`: `oneuptime` skal være på listen og aktiv i en profil. En notifikation, som ingen profil nævner, sender intet.
- `401`: Indtagelsesnøglen i `x-oneuptime-token` mangler, er forkert eller udløbet, og `422`: Den er slået fra. Vælg en nøgle i **Send advarsler**, og kopiér notifikationen igen.
- `400`: Adressen nævner ingen CrowdSec-forbindelse i dette projekt. Kopiér adressen fra forbindelsens **Send advarsler**: Den ender på forbindelsens ID.
- Slet intet i loggen: CrowdSec-værten kan ikke nå dit OneUptime. Kontrollér udgående HTTPS fra den og dens proxy.
:::

:::details Test forbindelse mislykkes ved Reach CrowdSec's Local API
`CrowdSec Local API health check could not be completed` betyder, at intet svarede: Local API lytter som standard på `127.0.0.1`, så OneUptime kan ikke nå den, før `api.server.listen_uri` og din firewall tillader det. En advarsel om, at den svarer over `http`, betyder, at maskinens adgangskode krydser netværket ukrypteret: Server Local API over TLS, eller sæt en `https`-proxy foran den.
:::

:::details Test forbindelse mislykkes ved Sign in to the Local API
`CrowdSec Local API login failed (HTTP 401)` slutter med, hvad du skal gøre: Kontrollér maskine-ID'et og adgangskoden med `sudo cscli machines list`, validér en maskine, der endnu ikke er valideret, med `sudo cscli machines validate oneuptime`, eller tilføj en maskine, der logger på med en adgangskode. Gem en ny adgangskode med **Opdater legitimationsoplysninger**.

Med et klientcertifikat siger fejlen, hvad Local API'en ville have: en OU, som `api.server.tls.agents_allowed_ou` angiver, et certifikat signeret af CA'en i `api.server.tls.ca_cert_path`, eller ingen maskine, der logger på med en adgangskode under samme navn. Lav certifikatet igen som i [Log på med et TLS-certifikat](#log-på-med-et-tls-certifikat), eller ændr Local API'ens `config.yaml`.
:::

:::details Et certifikat afvises
`The Local API's certificate is signed by a CA OneUptime does not trust`: Indsæt certifikatet fra den CA, der signerede `api.server.tls.cert_file`, i **CA-certifikat**. Når forbindelsen allerede har et, er det ikke den CA's: Indsæt det rigtige. Et certifikat, der er udløbet, endnu ikke er gyldigt eller ikke er til navnet i **Local API-URL**, siges som sådan: Forny det, kontrollér begge ure, eller nå Local API'en via et navn, som dens certifikat angiver. OneUptime springer aldrig kontrollen over.

`The Local API refused the client certificate`: Signér det med CA'en i `api.server.tls.ca_cert_path`, eller lav et nyt, når det er udløbet eller tilbagekaldt. En nøgle bag en adgangssætning, eller en, der ikke er certifikatets, afvises, før noget kontaktes.
:::

:::details En blokering håndhæves ikke i CrowdSec
Hold musen over dens **Håndhævet hos**: Den nævner en tilladelsesliste, der indeholder adressen, en udfordring, som CrowdSec ikke anvender, mens **Udfordr med en captcha** er slået fra, eller fejlen fra Local API. En blokering, som CrowdSec har, siger, som hvad den har den, og hvilke bouncere der ikke håndhæver den: En captcha vises ikke af firewall-bounceren, og et netværk ud fra dets AS håndhæves kun af en bouncer, der læser AS-beslutninger. Så længe Local API ikke kan nås, bliver OneUptime ved med at prøve, og de bandlysninger, CrowdSec allerede har, forbliver i kraft.
:::

:::details Et CrowdSec-beslutningsfeeds Seneste fejl siger, at Local API afviste bouncer-API-nøglen
`HTTP 403: {"message":"access forbidden"}`: Local API'en kender ingen bouncer med den nøgle. Kontrollér den med `sudo cscli bouncers list`, tilføj en med `sudo cscli bouncers add oneuptime-threat-intel`, og gem dens nøgle med feedets **Opdater legitimationsoplysninger**. `could not be reached` betyder, at OneUptime ikke kan nå **Local API-URL**: se [Læs CrowdSecs beslutninger](#læs-crowdsecs-beslutninger).
:::

:::details CrowdSec sender sine advarsler, men ingen gemmes
OneUptime gemmer det, CrowdSec sender, inden for den anmodning, der bringer det, uanset om der kører baggrundsworkere: intet gemmes senere. Når en advarsel ikke kan gemmes, svarer OneUptime `503` med `Retry-After`, og **Test forbindelse** viser en mislykket kontrol **Security event storage**. På en selvhostet installation skal du kontrollere, at ClickHouse kører, og at appen kan nå den.
:::

## Næste trin

:::cards
- [Sikkerhedsbegivenheder](/docs/telemetry/security-events): Søg, korrelér og advar på det, CrowdSec sender.
- [Sikkerhedssager](/docs/telemetry/security-cases): Arbejd med de sager, CrowdSecs registreringer åbner, og blokér ud fra dem.
- [Trusselsintelligens](/docs/telemetry/threat-intelligence): Match dine begivenheder mod CrowdSecs beslutninger og blokeringslister.
- [Oversigt over integrationer](/docs/integrations/index): De andre værktøjer, du kan forbinde.
:::
