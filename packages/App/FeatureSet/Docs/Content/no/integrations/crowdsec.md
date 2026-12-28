# CrowdSec

Motta varslene fra [CrowdSec](https://www.crowdsec.net/) i sikkerhetshendelsene i OneUptime etter hvert som CrowdSec utløser dem, blokker adressene på blokkeringslisten til prosjektet ditt med CrowdSec, og sammenlign hendelsene dine med adressene CrowdSec utestenger. CrowdSecs egen varslingsplugin sender hvert varsel til en CrowdSec-tilkobling, som åpner saker fra deteksjonene til CrowdSec. Når du slår på blokkering, utestenger OneUptime hver adresse og hvert nettverk du blokkerer, gjennom Local API-et til CrowdSec, utfordrer med en captcha der bouncerne dine kan vise en, og hver bouncer som leser Local API-et, håndhever det. Når CrowdSec selv utestenger en av dine egne adresser, sier OneUptime fra med en gang. En feed med trusselsinformasjon leser CrowdSecs beslutninger slik en bouncer gjør, så også en pålogging eller en VPN-økt fra en adresse CrowdSec har utestengt et annet sted, gir treff.

:::cards
- [Sett opp tilkoblingen](#sett-opp-tilkoblingen): En tilkobling, og varslingen som sender varslene fra CrowdSec til den.
- [Hva som mottas](#hva-som-mottas): Hvordan hvert CrowdSec-varsel blir en sikkerhetshendelse.
- [Blokker adresser med CrowdSec](#blokker-adresser-med-crowdsec): Utesteng adressene og nettverkene på blokkeringslisten din i CrowdSec, eller utfordre dem med en captcha.
- [Din egen CA, og maskiner med et sertifikat](#et-local-api-bak-din-egen-ca): Nå et Local API som din egen CA har signert, og logg på med et TLS-sertifikat.
- [Når CrowdSec utestenger din egen adresse](#når-crowdsec-utestenger-en-av-dine-egne-adresser): Saken den åpner, og løsningen.
- [Les CrowdSecs beslutninger](#les-crowdsecs-beslutninger): Adressene CrowdSec utestenger, inkludert fellesskapets blokkeringsliste, som en feed med trusselsinformasjon.
- [Les CrowdSecs blokkeringslister](#les-crowdsecs-blokkeringslister): Listene CrowdSec Console leverer, som en feed med trusselsinformasjon.
- [Feilsøking](#feilsøking): Hva hver feil betyr, og hva du skal endre.
:::

## Slik fungerer det

```mermaid title="Fra et CrowdSec-varsel til en sikkerhetshendelse"
flowchart TB
    crowdsec["CrowdSec gir<br/>et varsel"] --> profile["En profil sender det<br/>til varslingen<br/>oneuptime"]
    profile --> post["http-pluginen<br/>poster det til<br/>tilkoblingen"]
    post --> event["Det lagres som<br/>Detection Finding"]
```

Local API-et til CrowdSec gir hvert varsel som en profil sender til en varsling, videre til pluginen for den varslingen. Varslingen til tilkoblingen bruker `http`-pluginen til CrowdSec: Den poster varselet, i CrowdSecs eget JSON, til inntaket av sikkerhetshendelser med inntaksnøkkelen din og navngir tilkoblingen. OneUptime lagrer det som en [OCSF](https://schema.ocsf.io/)-hendelse av typen Detection Finding (klasse `2004`), holder det opp mot deteksjonsreglene dine og åpner en sak fra hver av CrowdSecs egne deteksjoner som når tilkoblingens nivå for **Åpne saker fra**. Ingenting polles: Et varsel kommer frem sekunder etter at CrowdSec utløser det.

## Før du begynner

- I OneUptime rollen Prosjekteier, Prosjektadministrator eller Sikkerhetsadministrator. Sikkerhetsmedlem og Sikkerhetsleser kan se tilkoblinger, men ikke endre dem.
- CrowdSec 1.5 eller nyere, med Local API-et og `http`-varslingspluginen som følger med. Denne siden er skrevet ut fra CrowdSec v1.8.2.
- Utgående HTTPS fra verten som kjører Local API-et til CrowdSec, til OneUptime-instansen din.
- For også å blokkere adresser: et Local API som OneUptime kan nå, og en maskin for OneUptime, med et passord eller et TLS-klientsertifikat (se [Blokker adresser med CrowdSec](#blokker-adresser-med-crowdsec)).
- For å lese CrowdSecs beslutninger: et Local API som OneUptime kan nå, og en bouncer for OneUptime (se [Les CrowdSecs beslutninger](#les-crowdsecs-beslutninger)).

## Sett opp tilkoblingen

:::steps
### Legg til tilkoblingen i OneUptime

Åpne **Produkter → Sikkerhetshendelser → Tilkoblinger** (`/dashboard/{projectId}/security-events/connections`), klikk på **Legg til tilkobling**, velg **CrowdSec**, og klikk på **Neste**. For bare å motta varsler lar du alle innstillingene i tabellen nedenfor stå tomme; for også å blokkere adresser fyller du dem ut.

### Test den før du lagrer

Klikk på **Test disse innstillingene** under **Test før du lagrer**. Uten et Local API angitt sier testen det og kontakter ingenting; med et Local API angitt når testen det, logger på som maskinen og lagrer ingenting. Klikk deretter på **Neste**, gi tilkoblingen et **Navn** i trinnet **Varsler**, velg verdien for **Åpne saker fra**, og opprett den.

### Lagre varslingen på CrowdSec-verten

Når tilkoblingen opprettes, åpnes **Send varsler** for den, som du senere åpner igjen fra raden til tilkoblingen. Velg en nøkkel under **Velg en inntaksnøkkel**, og lagre så varslingen som vises, med nøkkelen og tilkoblingen din allerede fylt ut, på verten som kjører Local API-et til CrowdSec:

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

### Send varslene fra profilene dine til denne varslingen

Legg i `/etc/crowdsec/profiles.yaml` til `oneuptime` i `notifications` for hver profil som OneUptime skal motta varslene fra, og last deretter inn CrowdSec på nytt:

```yaml title="/etc/crowdsec/profiles.yaml"
notifications:
  - oneuptime
```

```bash
sudo systemctl reload crowdsec
```

### Send et testvarsel

```bash
sudo cscli notifications test oneuptime
```

**Send varsler** viser når det kommer frem, og **Vis varsler** åpner det i sikkerhetshendelsene. Det er en hendelse med alvorlighetsgraden Informational og åpner ingen sak.
:::

| Innstilling | Hva du skal skrive inn |
| --- | --- |
| **Local API-URL** | Bare for å blokkere adresser: der OneUptime når Local API-et til CrowdSec, for eksempel `https://crowdsec.example.com:8080`. Bruk `https` overalt der tilkoblingen krysser et nettverk. |
| **Maskin-ID** | Bare for å blokkere adresser: maskinen OneUptime logger på som med et passord, lagt til på CrowdSec-verten med `sudo cscli machines add oneuptime --auto -f -`. En maskin som logger på med et sertifikat, trenger ingen. |
| **Blokker adresser med CrowdSec** | Slått av på en ny tilkobling. Slått på utestenger den adressene, områdene og nettverkene på blokkeringslisten din i CrowdSec, og krever Local API-URL-en og en maskin (se [Blokker adresser med CrowdSec](#blokker-adresser-med-crowdsec)). |
| **Utfordre med captcha** | Slått av på en ny tilkobling. Slått på er en utfordring en captcha-beslutning i CrowdSec. Slå den bare på når bouncerne dine kan vise en captcha: En brannmur-bouncer kan ikke, og slipper adressen gjennom (se [Utfordre med captcha](#utfordre-med-captcha)). |
| **Maskinpassord** | Bare for å blokkere adresser: passordet `cscli` skrev ut for maskinen. La det stå tomt for en maskin som logger på med et sertifikat. Det krypteres, returneres aldri av API-et og vises aldri igjen. Erstatt det med **Oppdater påloggingsinformasjon** på tilkoblingen. |
| **CA-sertifikat** | Under **Flere felt**, valgfritt: sertifikatet til din egen CA, i PEM, når den signerte sertifikatet til Local API-et. OneUptime kontrollerer da sertifikatet til Local API-et mot det (se [Et Local API bak din egen CA](#et-local-api-bak-din-egen-ca)). |
| **Klientsertifikat** | Under **Flere felt**, valgfritt: for en maskin som logger på med et TLS-sertifikat i stedet for et passord, sertifikatet i PEM. |
| **Klientnøkkel** | Under **Flere felt**, sammen med klientsertifikatet: den private nøkkelen i PEM, uten passordfrase. Krypteres som passordet. |

Trinnet **Varsler** har også en valgfri **Beskrivelse**, og **Aktivert**, som starter slått på. En tilkobling som ikke er aktivert, beholder varslene den mottar, som hendelser, og åpner ingen sak fra dem.

I en container legges varslingen i mappen som er montert på `/etc/crowdsec/notifications/`, og en omstart av containeren leser den inn. En Kubernetes-installasjon angir den i Helm-verdiene sine under `config.notifications`, med `profiles.yaml` ved siden av under `config`.

## Hva som mottas

Hvert varsel CrowdSec sender, blir én hendelse av typen Detection Finding (OCSF-klasse `2004`), med leverandør og produkt `CrowdSec`:

| CrowdSec-felt | OneUptime-kolonne |
| --- | --- |
| `uuid`, eller en hash for et varsel uten | Hendelses-UID, som også duplikater fjernes etter |
| `stop_at`, eller `start_at` | Tidspunktet for hendelsen |
| `scenario` | Regel-ID og regelnavnet: tittelen på scenarioet i CrowdSec Hub, eller navnet |
| `source.ip`, eller `source.value` for et `Ip`-varsel | Aktørens IP |
| `target_fqdn` eller `target_host` for varselet eller hendelsene i det, ellers `machine` som hendelsene nevner | Målvert |
| `target_user`, `target_uri` | Målbruker og -ressurs |
| `type` for den første beslutningen | Status: `Blocked` for en utestengning, `Challenge` for en captcha, `Logged` uten beslutning eller i simuleringsmodus |
| Atferden til scenarioet | Alvorlighetsgrad, og MITRE ATT&CK-taktikkene og -teknikkene |
| Alt annet, for eksempel `source.cn`, `source.as_name` og `events_count` | `attributes`: feltene i varselet flatet ut til nøkler med punktum, de 10 første hendelsene i sin helhet, og OneUptimes tolkning under `crowdsec.` |

Et CrowdSec-varsel har ingen egen alvorlighetsgrad, så OneUptime tar den fra det scenarioet oppdager, slik CrowdSec Hub merker det (`ssh:bruteforce`, `http:exploit`):

| Atferd | Alvorlighetsgrad |
| --- | --- |
| Et exploit, for eksempel en CVE eller det AppSec-komponenten blokkerte, eller det en angriper gjør etter å ha kommet inn | High |
| Brute force, tjenestenekt, svindel, en umulig pålogging, eller atferd OneUptime ikke kan plassere | Medium |
| Skanninger, sonderinger, crawling, roboter, spam og endringer i skyrevisjon | Low |
| CrowdSecs egne testscenarioer | Informational |

Med **Åpne saker fra** på **Høy og høyere** åpner CrowdSecs exploits saker, og de daglige utestengningene av skannere og passordgjettere forblir hendelser for deteksjonsreglene dine. Bare CrowdSecs egne deteksjoner åpner saker. En beslutning noen har lagt til med `cscli` eller i CrowdSecs Console, en adresse på en CrowdSec-blokkeringsliste, testvarselet og OneUptimes egne utestengninger som kommer tilbake, er Informational og åpner ingen. Et varsel som sendes to ganger, slik `cscli notifications reinject` gjør, lagres én gang.

## Blokker adresser med CrowdSec

Slå på **Blokker adresser med CrowdSec** på en tilkobling, og adressene, områdene og nettverkene på [blokkeringslisten](/docs/telemetry/security-cases#blokkeringsliste) til prosjektet ditt utestenges i CrowdSec. Hver bouncer som leser Local API-et, for eksempel brannmur-, nginx- og Traefik-bouncerne, blokkerer en adresse eller et område der den kjører, slik den blokkerer CrowdSecs egne utestengninger. Blokkeringer går gjennom de samme godkjenningene og de samme grensene for automatisk respons og oppheves med den samme **Opphev** som alle andre steder blokkeringslisten din håndheves.

Bryteren er slått av på en ny tilkobling. Slik slår du den på:

1. Legg til en maskin for OneUptime på CrowdSec-verten; kommandoen skriver ut passordet:

   ```bash
   sudo cscli machines add oneuptime --auto -f -
   ```

2. La OneUptime nå Local API-et, som lytter på `127.0.0.1:8080` med mindre noe annet er angitt: Sett `api.server.listen_uri` i `config.yaml` til CrowdSec, server det over TLS eller bak en `https`-proxy, og slipp OneUptimes adresser gjennom brannmuren din.
3. Rediger tilkoblingen, fyll ut **Local API-URL** og **Maskin-ID**, legg passordet i **Maskinpassord**, slå på **Blokker adresser med CrowdSec**, og lagre. En maskin som logger på med et TLS-sertifikat, oppgir i stedet sitt **Klientsertifikat** og sin **Klientnøkkel** (se [Logg på med et TLS-sertifikat](#logg-på-med-et-tls-sertifikat)). **Test tilkoblingen** sjekker deretter at maskinen logger på og leser OneUptimes utestengninger, uten å endre noe.

Slik opprettes en utestengning, og slik slutter den:

- Hver blokkering er én utestengningsbeslutning, opprettet slik `cscli decisions add` oppretter en, under scenarioet `oneuptime/blocklist`. CrowdSec beholder den som en manuell beslutning, så den deles aldri med Central API-et til CrowdSec med mindre du deler manuelle beslutninger. OneUptime leser og fjerner bare sine egne utestengninger, aldri en som en person eller CrowdSec har opprettet.
- En blokkering med en slutt er en utestengning til nøyaktig den slutten, og CrowdSec opphever den da selv, enten OneUptime kan nå det eller ikke. En blokkering til den oppheves, er en utestengning på 7 dager, som fornyes når det er 3 dager eller mindre igjen, så en utestengning OneUptime ikke lenger holder ved like, slutter innen en uke.
- **Opphev** fjerner utestengningen innen ett minutt. En utestengning som er fjernet i CrowdSec, med `cscli decisions delete` eller en flush, opprettes på nytt innen noen få minutter så lenge blokkeringen varer.
- En adresse eller et område på en av CrowdSecs tillatelseslister utestenges aldri: Blokkeringen viser den som ikke håndhevet der, med navnet på tillatelseslisten, og en utestengning som allerede er opprettet, fjernes så snart en tillatelsesliste inneholder adressen.
- Prosjektets egne adresser, for eksempel **Klarerte proxyer**, lastbalanserere og edge-nettverk, blokkeres aldri noe sted, heller ikke i CrowdSec. Når CrowdSec selv utestenger en av dem, sier OneUptime fra (se [Når CrowdSec utestenger en av dine egne adresser](#når-crowdsec-utestenger-en-av-dine-egne-adresser)).
- Et domene, en URL eller en fil sendes ikke til CrowdSec.

Når Local API-et ikke kan nås, endres ingenting i CrowdSec: Utestengningene CrowdSec har, blir værende og slutter når de slutter. **Håndhevet hos** på **Blokkeringsliste** sier når CrowdSec sist hadde hver blokkering, og som hva CrowdSec har den, og OneUptime prøver igjen etter 1 minutt og venter deretter dobbelt så lenge hver gang, opptil 30 minutter. En ny blokkering venter til den kan opprettes.

### Utfordre med captcha

En utfordring - **Utfordre dette nettverket** under Kampanjer, **Utfordre i stedet** på en sak, en policy for automatisk respons som utfordrer - er en `captcha`-beslutning i CrowdSec så snart du slår på **Utfordre med captcha** på tilkoblingen. Den opprettes, leses tilbake, fornyes og oppheves slik en utestengning gjør. Bare noen bouncere viser en captcha:

| Bouncer | Hva den gjør med en `captcha`-beslutning |
| --- | --- |
| nginx, OpenResty | Viser en captcha så snart den har nøklene til en captcha-leverandør (`CAPTCHA_PROVIDER`, `SITE_KEY`, `SECRET_KEY`). Inntil da gjør den det `FALLBACK_REMEDIATION` sier: utestenger, med mindre du har endret det. |
| Traefik | Viser en captcha så snart captcha-leverandøren er satt (`captchaProvider`, `captchaSiteKey`, `captchaSecretKey`), og utestenger adressen inntil da. |
| Cloudflare Worker | Viser Cloudflare Turnstile, i hver sone der `actions` inkluderer `captcha`. |
| Brannmur | Ingenting: Den håndhever bare utestengninger (`supported_decisions_types: [ban]`), og slipper adressen gjennom. |

Med bryteren slått av brukes ikke en utfordring i CrowdSec, og **Håndhevet hos** for den sier hvordan du endrer det. Utfordringen fra en policy for automatisk respons, som faller tilbake til en blokkering der en utfordring ikke kan holdes, er i stedet en utestengning der.

### Nettverk etter AS

Et helt nettverk etter AS, slik **Utfordre dette nettverket** under Kampanjer utfordrer det, er en beslutning med omfanget `AS` i CrowdSec, med bare nummeret som verdi (`64500` for `AS64500`): en captcha så snart **Utfordre med captcha** er slått på, og en utestengning for en blokkering av nettverket. Den leses tilbake, fornyes og oppheves slik beslutningen for en adresse gjør. Bare en bouncer som ber Local API-et om AS-beslutninger, håndhever den, for eksempel Cloudflare Worker-bounceren, som sammenligner AS-en til hver forespørsel. Brannmur-, nginx-, OpenResty- og Traefik-bouncerne leser bare adresser og områder, og **Håndhevet hos** for blokkeringen sier det.

## Et Local API bak din egen CA

Når Local API-et leverer et sertifikat som din egen CA har signert (`api.server.tls.cert_file` i `config.yaml` til CrowdSec), limer du inn sertifikatet til den CA-en i **CA-sertifikat**, under **Flere felt** i trinnet **Påloggingsinformasjon**, med en **Local API-URL** som starter med `https`. OneUptime kontrollerer da sertifikatet til Local API-et bare mot den CA-en, med navnet og datoene fortsatt kontrollert, og hopper aldri over kontrollen. Uten det kontrolleres sertifikatet til Local API-et mot CA-ene OneUptime stoler på for hver forespørsel.

### Logg på med et TLS-sertifikat

En maskin kan logge på med et TLS-klientsertifikat i stedet for et passord, CrowdSecs mTLS. Ingen `cscli`-kommando legger den til: Local API-et oppretter maskinen første gang den logger på, allerede validert, som `<the certificate's CN>@<OneUptime's address>`, når:

- `api.server.tls.ca_cert_path` i `config.yaml` nevner CA-en som signerte sertifikatet;
- OU-en til sertifikatet er en som `api.server.tls.agents_allowed_ou` lister opp: `agent-ou` med mindre du har endret det.

For eksempel, med sertifikatet og nøkkelen til CA-en din:

```bash
printf 'extendedKeyUsage=clientAuth\n' > client.ext
openssl req -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -keyout oneuptime.key -out oneuptime.csr -subj "/OU=agent-ou/CN=oneuptime"
openssl x509 -req -in oneuptime.csr -CA ca.crt -CAkey ca.key -CAcreateserial -days 365 -extfile client.ext -out oneuptime.crt
```

Lim inn `oneuptime.crt` i **Klientsertifikat** og `oneuptime.key` i **Klientnøkkel**, la **Maskin-ID** og **Maskinpassord** stå tomme, og lagre. OneUptime oppbevarer begge slik det oppbevarer et passord: kryptert, aldri returnert av API-et. En nøkkel bak en passordfrase avvises: Lagre den uten, med `openssl pkey -in oneuptime.key -out oneuptime-plain.key`. **Test tilkoblingen** nevner maskinen Local API-et logget OneUptime på som.

## Når CrowdSec utestenger en av dine egne adresser

OneUptime blokkerer aldri en adresse prosjektet ditt stoler på som sin egen - **Klarerte proxyer**, lastbalanserere, edge-nettverk, sonder og adressene prosjektets oppføringer nevner -, verken i CrowdSec eller noe annet sted. CrowdSec tar likevel sine egne beslutninger: Et scenario som slår til på trafikk din egen proxy videresender, kan utestenge adressen til proxyen, og hver bouncer stenger da ute alle bak den.

Når et varsel CrowdSec sender, inneholder en beslutning om en av disse adressene - CrowdSecs egen, en persons eller en listes -, sier OneUptime fra med en gang:

- sikkerhetshendelsen for varselet begynner med det, som i `CrowdSec banned your own address 203.0.113.10.`, og sier hva adressen er; attributtene `oneuptime.crowdsec.own_address` nevner den;
- en egen sak åpnes, High, uansett **Åpne saker fra** for tilkoblingen, og en senere utestengning av adressen legges til i den mens den er åpen. En tilkobling som ikke er aktivert, åpner ingen;
- Sikkerhetsadministratorene dine, eller Prosjekteierne dine der det ikke finnes noen, får en e-post med en lenke til saken.

En privat adresse teller bare der en av oppføringene dine nevner den, for eksempel et område av klarerte proxyer: CrowdSecs egen `crowdsecurity/whitelists` holder private områder ute som standard. Det som beskytter en adresse, nevnes bare der alle som leser saken, kan se det, så navnet på en vert eller en skyressurs utelates.

**Responsplan** for saken har løsningen:

1. **Opphev CrowdSecs utestengning** avslutter gjennom tilkoblingen hver beslutning som er i kraft for adressen, uansett hvem som tok den: ett klikk mens **Blokker adresser med CrowdSec** er slått på, for Prosjekteiere, Prosjektadministratorer og Sikkerhetsadministratorer. Ellers gir trinnet kommandoen som skal kjøres på CrowdSec-verten:

   ```bash
   sudo cscli decisions delete --ip 203.0.113.10
   ```

2. Legg adressen på en tillatelsesliste på CrowdSec-verten (CrowdSec 1.6.8 eller nyere), så den aldri utestenges igjen. Å legge den til opphever også CrowdSecs beslutninger om den med en gang:

   ```bash
   sudo cscli allowlists create oneuptime-own-addresses -d "Your own addresses, from OneUptime"
   sudo cscli allowlists add oneuptime-own-addresses 203.0.113.10 -d "Your own address, from OneUptime"
   ```

Hvis adressen tilhører en proxy, utestengte CrowdSec den fordi den leste forespørslene fra proxyen som proxyens egne: La webserveren bak proxyen logge klientadressen for hver forespørsel (`X-Forwarded-For`), så CrowdSec vurderer klienten.

## Les CrowdSecs beslutninger

En [feed med trusselsinformasjon](/docs/telemetry/threat-intelligence) med kilden **CrowdSec-beslutninger** leser beslutningene Local API-et ditt har, slik en av bouncerne leser dem, og sammenligner resten av hendelsene dine med dem: En pålogging, en VPN-økt eller en flyt fra en adresse CrowdSec utestenger, gir treff, selv om CrowdSec aldri så den. Den leser hver beslutning, uansett hvem som tok den: CrowdSecs egne deteksjoner, fellesskapets blokkeringsliste som bare en Security Engine mottar, Console og blokkeringslistene den abonnerer på, og en person med `cscli decisions add`.

:::steps
### Legg til en bouncer for OneUptime

Legg til en egen bouncer for OneUptime på CrowdSec-verten; kommandoen skriver ut API-nøkkelen:

```bash
sudo cscli bouncers add oneuptime-threat-intel
```

Nøkkelen til en bouncer leser bare beslutninger. Bruk aldri nøkkelen til en annen bouncer på nytt: Local API-et holder rede på hvor hver bouncer er i beslutningene sine, og to lesere av én nøkkel ville hver gå glipp av det som ble sendt til den andre.

### La OneUptime nå Local API-et

Local API-et lytter på `127.0.0.1:8080` med mindre noe annet er angitt: Sett `api.server.listen_uri` i `config.yaml` til CrowdSec, server det over TLS eller bak en `https`-proxy, og slipp OneUptimes adresser gjennom brannmuren din. En feed kontrollerer sertifikatet til Local API-et mot CA-ene OneUptime stoler på for hver forespørsel, og tar ikke imot et eget CA-sertifikat: Et Local API som din egen CA har signert, leses av en tilkobling (se [Et Local API bak din egen CA](#et-local-api-bak-din-egen-ca)), ikke av en feed.

### Opprett feeden

Åpne **Produkter → Sikkerhetshendelser → Deteksjoner → Trusselsinformasjon**, klikk på **Opprett Feed med trusselsinformasjon**, velg **CrowdSec-beslutninger**, og fyll ut **Local API-URL**, som en bouncers `api_url`, og **Bouncer-API-nøkkel**. En ny CrowdSec-feed leses hvert 5. minutt.
:::

Slik leser feeden beslutninger:

- Gjennom beslutningsstrømmen, `GET /v1/decisions/stream`, slik en bouncer gjør: hver gjeldende beslutning ved første henting og én gang om dagen (`startup=true`), og innimellom det som er endret siden siste henting. Den ber om hver beslutning (`dedup=false`), om adresser og områder, og ingen av OneUptimes egne (`scenarios_not_containing=oneuptime/`).
- Hver beslutning er en indikator, med scenarioet som navn, så lenge beslutningen varer: Den slutter å treffe når beslutningen opphører, hentet eller ikke. En beslutning som er slettet med `cscli decisions delete`, slutter å treffe ved neste henting.
- En beslutning om et område, slik blokkeringslistene i Console lager, treffes av hver adresse i området. En beslutning i simulering, som CrowdSec ikke håndhever noe sted, leses ikke.
- OneUptimes egne utestengninger, opprettet under scenarioet `oneuptime/blocklist` når [Blokker adresser med CrowdSec](#blokker-adresser-med-crowdsec) er slått på, leses aldri tilbake som indikatorer, så en blokkering kommer aldri tilbake som trusselsinformasjon som blokkerer den på nytt.
- Når en henting mislykkes, kan Local API-et allerede ha flyttet bounceren videre, så neste henting leser alle beslutninger på nytt. Det gjør også den første hentingen etter en ny **Local API-URL** eller **Bouncer-API-nøkkel**.

Beslutningene tilhører CrowdSec: Du kan bruke det Security Engine-en din mottar, i dine egne verktøy, men aldri gi det videre. Indikatorene til en feed sammenlignes bare med hendelsene i dens eget prosjekt og deles aldri med et annet prosjekt.

## Les CrowdSecs blokkeringslister

CrowdSec Console leverer blokkeringslistene organisasjonen din abonnerer på, som en Raw IP List-integrasjon: én adresse per linje, bak et brukernavn og et passord. En [feed med trusselsinformasjon](/docs/telemetry/threat-intelligence) leser dem og sammenligner hendelsene dine med dem:

1. Opprett en Raw IP List-integrasjon i CrowdSec Console. IP-aggregering kan være slått på: Et område den lager, som `198.51.100.0/24`, treffes av hver adresse i området. Kopier endepunktet, brukernavnet og passordet.
2. Åpne **Produkter → Sikkerhetshendelser → Deteksjoner → Trusselsinformasjon** i OneUptime, klikk på **Opprett Feed med trusselsinformasjon**, og velg **Liste over indikatorer**.
3. Lim inn endepunktet som **Liste-URL**, velg **Brukernavn og passord** under **Pålogging**, og lim inn begge. På CrowdSecs Community-plan, som tillater én nedlasting per dag, setter du **Henteintervall (minutter)** til `1440`.

Listene tilhører CrowdSec: Du kan bruke dem i dine egne verktøy, men ikke gi dem videre. OneUptime tilbyr ingen egen liste.

## Test tilkoblingen

**Test tilkoblingen** på raden til en tilkobling og **Test disse innstillingene** i skjemaet kjører i API-prosessen, ikke i en bakgrunnsworker. De kjører disse kontrollene i rekkefølge:

| Kontroll | Hva den kontrollerer |
| --- | --- |
| **Konfigurasjon** | Innstillingene er enten alle tomme, eller nevner et Local API og én maskin - ID-en og passordet, eller klientsertifikatet og nøkkelen - og er riktig formatert: hvert sertifikat i PEM, klientnøkkelen sertifikatets egen, og brukt over `https`. Ingenting kontaktes når dette mislykkes. |
| **Reach CrowdSec's Local API** | `GET /health` svarer, og over `https` er sertifikatet gyldig: signert av **CA-sertifikat** når du har oppgitt et. Uten et Local API angitt sier kontrollen at tilkoblingen bare mottar varsler, og de tre neste kjøres ikke. |
| **Sign in to the Local API** | `POST /v1/watchers/login` godtar maskinen og passordet, eller klientsertifikatet, og nevner maskinen den logget på som. |
| **Read CrowdSec's allowlists** | `GET /v1/allowlists` svarer, og hvor mange adresser og områder listene inneholder. Et Local API eldre enn 1.6.8, som ikke har noen, består. |
| **Block with CrowdSec** | Bare med **Blokker adresser med CrowdSec** slått på: Maskinen kan lese OneUptimes beslutninger tilbake, og hvor mange som er i kraft. Kontrollen endrer ingenting. |
| **Background workers**, **Security event storage** | OneUptimes egen side: en prosess tar jobbene fra Worker-køen, som legger blokkeringene dine inn i CrowdSec, og lageret for sikkerhetshendelser, der varslene fra CrowdSec lagres, svarer. |
| **Alerts received** | For en lagret tilkobling: når det siste varselet kom frem. Ingen ennå er en advarsel, med en forklaring på hvordan du sender et testvarsel. |

En test utestenger eller fjerner aldri noe. **Kopier rapport** kopierer sjekklisten som JSON, uten passordet eller tokener.

## Feilsøking

**Helse** for tilkoblingen viser **Venter på varsler** til det første varselet kommer frem, deretter **Mottar varsler**, uansett hvor lang tid det neste tar; **Saker satt på pause** betyr at tilkoblingen ikke er aktivert. CrowdSec skriver det pluginen svarte, i sin egen logg, `/var/log/crowdsec.log`, som `HTTP server returned non 200 status code`.

:::details Ingen varsler kommer frem
- Kjør `sudo cscli notifications list`: `oneuptime` må stå på listen og være aktiv i en profil. En varsling som ingen profil nevner, sender ingenting.
- `401`: Inntaksnøkkelen i `x-oneuptime-token` mangler, er feil eller utløpt, og `422`: Den er slått av. Velg en nøkkel i **Send varsler**, og kopier varslingen på nytt.
- `400`: Adressen nevner ingen CrowdSec-tilkobling i dette prosjektet. Kopier adressen fra **Send varsler** for tilkoblingen: Den slutter på ID-en til tilkoblingen.
- Ingenting i det hele tatt i loggen: CrowdSec-verten kan ikke nå OneUptime-instansen din. Sjekk utgående HTTPS fra den, og proxyen.
:::

:::details Test tilkoblingen mislykkes ved Reach CrowdSec's Local API
`CrowdSec Local API health check could not be completed` betyr at ingenting svarte: Local API-et lytter på `127.0.0.1` som standard, så OneUptime kan ikke nå det før `api.server.listen_uri` og brannmuren din tillater det. En advarsel om at det svarer over `http`, betyr at passordet til maskinen krysser nettverket ukryptert: Server Local API-et over TLS, eller sett en `https`-proxy foran det.
:::

:::details Test tilkoblingen mislykkes ved Sign in to the Local API
`CrowdSec Local API login failed (HTTP 401)` slutter med hva du skal gjøre: Sjekk maskin-ID-en og passordet med `sudo cscli machines list`, valider en maskin som ikke er validert ennå, med `sudo cscli machines validate oneuptime`, eller legg til en maskin som logger på med et passord. Lagre et nytt passord med **Oppdater påloggingsinformasjon**.

Med et klientsertifikat sier feilen hva Local API-et ville ha: en OU som `api.server.tls.agents_allowed_ou` lister opp, et sertifikat signert av CA-en i `api.server.tls.ca_cert_path`, eller ingen maskin som logger på med et passord under samme navn. Lag sertifikatet på nytt som i [Logg på med et TLS-sertifikat](#logg-på-med-et-tls-sertifikat), eller endre `config.yaml` for Local API-et.
:::

:::details Et sertifikat avvises
`The Local API's certificate is signed by a CA OneUptime does not trust`: Lim inn sertifikatet til CA-en som signerte `api.server.tls.cert_file`, i **CA-sertifikat**. Når tilkoblingen allerede har et, er det ikke denne CA-ens: Lim inn det riktige. Et sertifikat som er utløpt, ennå ikke er gyldig eller ikke gjelder navnet i **Local API-URL**, sies som det er: Forny det, sjekk begge klokkene, eller nå Local API-et med et navn som sertifikatet lister opp. OneUptime hopper aldri over kontrollen.

`The Local API refused the client certificate`: Signer det med CA-en i `api.server.tls.ca_cert_path`, eller lag et nytt når det er utløpt eller tilbakekalt. En nøkkel bak en passordfrase, eller en som ikke hører til sertifikatet, avvises før noe kontaktes.
:::

:::details En blokkering håndheves ikke i CrowdSec
Hold musepekeren over **Håndhevet hos** for blokkeringen: Den nevner en tillatelsesliste som inneholder adressen, en utfordring CrowdSec ikke bruker mens **Utfordre med captcha** er slått av, eller feilen fra Local API-et. En blokkering CrowdSec har, sier som hva CrowdSec har den, og hvilke bouncere som ikke håndhever den: En captcha vises ikke av brannmur-bounceren, og et nettverk etter AS håndheves bare av en bouncer som leser AS-beslutninger. Så lenge Local API-et ikke kan nås, fortsetter OneUptime å prøve, og utestengningene CrowdSec allerede har, forblir i kraft.
:::

:::details Siste feil for en feed med CrowdSec-beslutninger sier at Local API-et avviste bouncer-API-nøkkelen
`HTTP 403: {"message":"access forbidden"}`: Local API-et kjenner ingen bouncer med den nøkkelen. Sjekk den med `sudo cscli bouncers list`, legg til en med `sudo cscli bouncers add oneuptime-threat-intel`, og lagre nøkkelen med **Oppdater påloggingsinformasjon** for feeden. `could not be reached` betyr at OneUptime ikke kan nå **Local API-URL**: se [Les CrowdSecs beslutninger](#les-crowdsecs-beslutninger).
:::

:::details CrowdSec sender varslene sine, men ingen lagres
OneUptime lagrer det CrowdSec sender, innenfor forespørselen som bringer det, enten det kjører bakgrunnsworkere eller ikke: ingenting lagres senere. Når et varsel ikke kan lagres, svarer OneUptime `503` med `Retry-After`, og **Test tilkoblingen** viser en kontroll **Security event storage** som har mislyktes. På en selvdriftet installasjon kontrollerer du at ClickHouse kjører, og at appen kan nå den.
:::

## Neste trinn

:::cards
- [Sikkerhetshendelser](/docs/telemetry/security-events): Søk, korreler og varsle på det CrowdSec sender.
- [Sikkerhetssaker](/docs/telemetry/security-cases): Arbeid med sakene CrowdSecs deteksjoner åpner, og blokker fra dem.
- [Trusseletterretning](/docs/telemetry/threat-intelligence): Sammenlign hendelsene dine med CrowdSecs beslutninger og blokkeringslister.
- [Oversikt over integrasjoner](/docs/integrations/index): De andre verktøyene du kan koble til.
:::
