# Trusseletterretning (STIX/TAXII)

En threat intel-feed henter kjente ondsinnede IP-adresser og adresseområder, domener, URL-er, e-postadresser og filhasher inn i OneUptime, og forteller deg når [sikkerhetshendelsene](/docs/telemetry/security-events) dine nevner en av dem. En feed leser én kilde: en liste med indikatorer på en https-adresse, som de gratis listene OneUptime legger til med ett klikk, en TAXII 2.1-samling med STIX 2.1-indikatorer fra din egen MISP-, OpenCTI- eller OpenTAXII-server eller fra en leverandør, indikatorene Google SecOps fant i hendelsene dine, eller beslutningene et Local API fra [CrowdSec](/docs/integrations/crowdsec) har.

:::cards
- [Legg til en gratis liste](#legg-til-en-gratis-liste): Feodo Tracker, Emerging Threats og Tor-utgangsnodene, med ett klikk.
- [Abonner på en feed](#abonner-på-en-feed): Adressen til en liste, en TAXII-samling, en Google SecOps-tilkobling eller et Local API fra CrowdSec.
- [Hva som tas inn](#hva-som-tas-inn): Indikatormønstrene OneUptime beholder, adresseområder inkludert, og hvor lenge.
- [Slik finnes treff](#slik-finnes-treff): Merket når hendelser kommer inn, og sammenlignet hvert minutt.
- [Trusselnivåer](#trusselnivåer): Hvordan en indikators confidence blir en alvorlighetsgrad.
:::

## Slik fungerer det

```mermaid title="Fra en feed til et varsel"
flowchart TB
    taxii["En liste, en<br/>TAXII-samling,<br/>Google SecOps<br/>eller CrowdSec"] -->|"Hentes med feedens<br/>intervall"| indicators["Indikatorer: IP-er og<br/>områder, domener,<br/>URL-er, e-poster, hasher"]
    events["Nye<br/>sikkerhetshendelser"] --> tag["Merket ved<br/>ankomst med<br/>threat.*-attributter"]
    indicators --> tag
    indicators --> match["Sammenlignet hvert<br/>minutt med nylige<br/>hendelser"]
    match --> act["En sak, et varsel,<br/>en eventuell hendelse<br/>og et funn"]
```

## Før du begynner

- For en liste: en `https`-adresse som laster ned en tekstfil med én indikator per linje, fritt eller med brukernavn og passord.
- For en TAXII-feed: en TAXII 2.1-server som publiserer STIX 2.1-objekter av typen `indicator`, og ID-en til samlingen som skal hentes. En TAXII-feed logger på anonymt, med et bearer-token eller med HTTP Basic-autentisering.
- For en Google SecOps-feed: en [Google SecOps-tilkobling](/docs/integrations/google-secops#sett-opp-den-administrerte-koblingen) der tjenestekontoen kan søke i indikatortreff: rollen `roles/chronicle.viewer` kan det.
- For en CrowdSec-feed: et Local API fra CrowdSec som OneUptime kan nå, og API-nøkkelen til en egen bouncer for OneUptime: se [Les CrowdSecs beslutninger](/docs/integrations/crowdsec#les-crowdsecs-beslutninger).
- Servere som krever et TLS-klientsertifikat (mutual TLS), for eksempel CISA AIS, støttes ikke. MITREs offentlige ATT&CK-server publiserer teknikker og grupper i stedet for indikatorer, så en feed som peker dit, forblir tom.
- En rolle som kan opprette feeder: Prosjekteier, Prosjektadministrator, Sikkerhetsadministrator eller Sikkerhetsmedlem. Sikkerhetsleser kan lese feeder og indikatorer. Se [Roller](/docs/permissions/reference#roller).

## Legg til en gratis liste

Kortet **Gratis lister** på **Trusselsinformasjon** legger til en gratis blokkeringsliste med ett klikk: klikk på **Legg til liste** ved en liste, så oppretter OneUptime en feed som laster den ned etter listens tidsplan. En liste prosjektet allerede leser, viser **Lagt til**.

| Liste | Publisert av | Leses | Confidence | Et treff åpner |
| --- | --- | --- | --- | --- |
| Feodo Trackers botnett-C2-servere | abuse.ch | Hver time | 90, Critical | En sak og et varsel |
| Kompromitterte verter fra Emerging Threats | Proofpoint Emerging Threats | Hver dag | 70, High | En sak og et varsel |
| Tor-utgangsnoder | The Tor Project | Hver time | 30, Low | En sak |

Flisen til en liste lenker til vilkårene: Feodo Tracker er fri for all bruk (CC0), og Emerging Threats-listen er BSD-lisensiert. En feed som er lagt til fra en liste, redigeres og slettes som alle andre.

## Abonner på en feed

:::steps
### Gå til Threat Intel

Åpne **Produkter → Sikkerhetshendelser → Deteksjoner → Trusselsinformasjon**.

### Opprett feeden

Klikk på **Opprett Feed med trusselsinformasjon**, og velg **Kilde**: **Liste over indikatorer**, **TAXII-samling**, **Google SecOps** eller **CrowdSec-beslutninger**. Neste steg spør bare om den kilden: en listes **Liste-URL** og **Pålogging**, en samlings **TAXII-server** og **Pålogging**, **Google SecOps-tilkobling**, eller CrowdSecs **Local API-URL** og **Bouncer-API-nøkkel**. **Ved treff** kommer sist. Feltene står i tabellen nedenfor.

### Sjekk den første hentingen

I løpet av et minutt eller to viser feedens rad **Sist hentet**, og **Sammendrag av siste henting** forteller hva hentingen fikk med seg. Indikatorene vises i tabellen **Indikatorer** under feedene.
:::

| Felt | Hva du skal fylle inn |
| --- | --- |
| **Kilde** | Hvor indikatorene kommer fra. Den settes når feeden opprettes: en feed fra en annen kilde er en ny feed. |
| **Liste-URL** | For en liste: `https`-adressen til en tekstfil med én IP-adresse eller ett adresseområde, ett domene, én URL eller én filhash per linje. |
| **Sikkerhet** | For en liste eller CrowdSec: hvor sikker kilden er, 1 til 100. Hver av indikatorene får verdien, og den bestemmer [trusselnivået](#trusselnivåer); tom er Medium. |
| **Google SecOps-tilkobling** | For Google SecOps: tilkoblingen der nøkkelen leser indikatorene Google SecOps fant. **Koble til Google SecOps** åpner **Tilkoblinger** når det ikke finnes noen. |
| **Local API-URL** | For CrowdSec: der OneUptime når Local API-et, som en bouncers `api_url`, for eksempel `http://127.0.0.1:8080`. Bruk `https` overalt der tilkoblingen krysser et nettverk. |
| **Bouncer-API-nøkkel** | For CrowdSec: nøkkelen `sudo cscli bouncers add oneuptime-threat-intel` skriver ut, for en egen bouncer for OneUptime. |
| **Rot-URL for TAXII-API** | Serverens TAXII 2.1-API-rot, for eksempel `https://taxii.example.com/api1/`. Samlingene adresseres under den. |
| **Samlings-ID** | Samlingen som publiserer indikatorene. |
| **Henteintervall (minutter)** | Hvor ofte kilden leses: 1 til 1440 minutter, 60 som standard og 5 for CrowdSec. En liste leses høyst hvert 15. minutt. |
| **Minste sikkerhet** | For en TAXII-samling eller Google SecOps: indikatorer med lavere confidence hoppes over, 0 til 100, og 0 beholder alt. Indikatorer uten confidence slipper alltid gjennom. |
| **Pålogging** | Hvordan OneUptime logger på: **Ingen pålogging** for en offentlig liste eller samling, **Bearer-token** for et token fra operatøren av en samling eller **Brukernavn og passord** for HTTP Basic-autentisering. |
| **API-token**, **Brukernavn for Basic Auth** og **Passord for Basic Auth** | Spørres bare om for påloggingen som er valgt. |
| **Åpne en sak ved treff** | På som standard: hver hendelse som nevner en indikator, åpner en [sak](/docs/telemetry/security-cases) om den, eller legges til i den åpne saken som allerede gjelder den. |
| **Varsler og hendelser** | **Opprett et varsel** som standard: hver indikator som treffer, åpner et varsel. |
| **Varselsalvor** | Alvorlighetsgraden til hvert varsel denne feeden åpner. La den stå tom for å bruke trusselnivået til hver indikator. |
| **Erklær en hendelse** eller **Begge** | Under **Varsler og hendelser**. Hendelser (incidents) driver vakteskalering, SLA-er og statussider, og for indikatortreff er varsler som regel nok. |
| **Hendelsesalvor** | Som **Varselsalvor**, for hendelser (incidents). |
| **Skriv Detection Finding ved treff** | På som standard: hvert treff skriver et funn inn i hendelsesstrømmen. |

En feeds tokener, nøkler og passord krypteres og vises aldri igjen etter at du har lagret dem. For å endre dem velger du **Oppdater påloggingsinformasjon** i feedens rad og deretter **Bearer-token**, **Brukernavn og passord** eller **Ingen pålogging**, som fjerner det lagrede: valget ditt erstatter feedens pålogging, så å lagre et token fjerner et lagret passord, og omvendt. En liste tilbyr ikke token. For en CrowdSec-feed ber **Oppdater påloggingsinformasjon** bare om en ny **Bouncer-API-nøkkel**, og feedens neste henting leser alle beslutninger på nytt. En lagret legitimasjon sendes bare til adressen den ble oppgitt for: endres adressen, må den oppgis på nytt.

### Slik hentes en feed

Hver henting ber om objektene som er lagt til siden forrige gang, gjennom TAXII-markøren `added_after`, og leser opptil 10 sider med 500 objekter. En stor samling synkroniseres derfor over flere hentinger: **Sammendrag av siste henting** sier fra når det gjenstår flere sider. For å bli ferdig med en stor første synkronisering raskere senker du **Henteintervall (minutter)**, helt ned til 1, til den har tatt igjen.

Hentingene presenterer seg med brukeragenten `OneUptime/<version> (+https://oneuptime.com)`. Hvis leverandørens brannmur svarer `403`, be dem om å tillate den: mange brannmurer blokkerer forespørsler som ser ut som et navnløst skript.

En deaktivert feed hentes ikke og sammenlignes ikke. Indikatorene den allerede har, fortsetter å merke nye hendelser til de utløper. Når du sletter en feed, slutter indikatorene i den også å treffe.

### Slik leses en liste

- Hver henting laster ned hele listen og leser den én linje om gangen: den første verdien på en linje, frem til et mellomrom, en tabulator, et komma eller et semikolon. Linjer som starter med `#`, `;` eller `//`, er kommentarer, og en port etter en adresse eller et domene fjernes. Et adresseområde som `198.51.100.0/24` er én indikator, som hver adresse i området treffer: se [Adresseområder](#adresseområder).
- En verdi forblir en aktiv indikator i 2 dager etter hentingen som sist leste den, og en verdi listen fjerner, slutter å treffe ved neste henting. En liste som ikke er endret, skrives på nytt én gang om dagen.
- En liste rommer høyst 50 000 indikatorer. **Sammendrag av siste henting** forteller hvor mange som ble lest, og hvor mange av dem som er adresseområder, hvor mange linjer som ble hoppet over, og hvor mange som ble utelatt.
- Adressen må bruke `https` og følger de samme utgående reglene som en tilkobling: på OneUptime Cloud avvises en privat adresse.
- En liste bak en pålogging hentes med **Brukernavn og passord**, som HTTP Basic-autentisering, aldri i adressen. Slik leverer CrowdSec Console blokkeringslistene du abonnerer på: se [Les CrowdSecs blokkeringslister](/docs/integrations/crowdsec#les-crowdsecs-blokkeringslister).

### Slik leses Google SecOps

- Hver henting leser indikatortreffene Google SecOps har registrert siden forrige henting, med Mandiants attributter: det treffende domenet, adressen eller filhashen, dens confidence, dens kategori og kampanjene og aktørene den er knyttet til. Den første hentingen leser de siste 7 dagene.
- En indikator forblir aktiv i 30 dager etter at Google SecOps sist så den, eller til kilden sier at den ikke lenger er aktiv, og en som en analytiker har dempet i Google SecOps, slutter også å treffe her.
- Et treff Google SecOps merker som et aktivt innbrudd, er Critical, og et med høy prioritet er minst High.

### Slik leses CrowdSecs beslutninger

- Feeden leser beslutningsstrømmen til Local API-et, `GET /v1/decisions/stream`, slik en av bouncerne gjør: hver gjeldende beslutning ved første henting og én gang hver 24. time, og innimellom det som er endret siden siste henting.
- Hver beslutning er en indikator, en adresse eller et område, til beslutningen opphører. En som er slettet i CrowdSec, med `cscli decisions delete`, slutter å treffe ved neste henting.
- Hver beslutning leses, også de fra fellesskapets blokkeringsliste og fra Console, unntatt OneUptimes egne utestengninger ([Blokker adresser med CrowdSec](/docs/integrations/crowdsec#blokker-adresser-med-crowdsec)): En blokkering kommer aldri tilbake som trusselsinformasjon.
- En mislykket henting, en ny **Local API-URL** og en ny **Bouncer-API-nøkkel** får hver for seg neste henting til å lese alle beslutninger på nytt, så ingenting CrowdSec har sendt, går tapt.
- **Sammendrag av siste henting** forteller om hentingen leste alle beslutninger eller det som er endret, hvor mange indikatorer den leste og slapp, og hva den hoppet over.

## Hva som tas inn

Fra en TAXII-samling beholder OneUptime STIX-objekter av typen `indicator` der mønsteret er ren likhet på en av disse typene. En liste og Google SecOps gir de samme typene:

| Type | Eksempelmønster |
| --- | --- |
| IPv4-adresse (`ipv4-addr`) | `[ipv4-addr:value = '198.51.100.7']` |
| IPv6-adresse (`ipv6-addr`) | `[ipv6-addr:value = '2001:db8::7']` |
| Domenenavn (`domain-name`) | `[domain-name:value = 'evil.example']` |
| URL (`url`) | `[url:value = 'http://evil.example/payload']` |
| E-postadresse (`email-addr`) | `[email-addr:value = 'billing@evil.example']` |
| Filhash, SHA-256 (`file-hash-sha256`) | `[file:hashes.'SHA-256' = 'e3b0…b855']` |
| Filhash, SHA-1 (`file-hash-sha1`) | `[file:hashes.'SHA-1' = 'da39…0709']` |
| Filhash, MD5 (`file-hash-md5`) | `[file:hashes.MD5 = 'd41d…427e']` |

Sammenligninger som er koblet med `OR`, innenfor én `[...]` eller på tvers av flere, går fint, og hver verdi blir en egen indikator:

```text
[domain-name:value = 'evil.example' OR domain-name:value = 'evil2.example']
[ipv4-addr:value = '198.51.100.7'] OR [url:value = 'http://evil.example/x']
```

Alle andre mønstre, med `AND`, `FOLLOWEDBY`, `NOT`, `LIKE`, `MATCHES`, `ISSUPERSET`, en tidsbetingelse som `WITHIN`, eller en annen objekttype, hoppes over i sin helhet og telles som ikke støttet i **Sammendrag av siste henting**. Å oversette bare en del av et `AND`-mønster ville treffe langt mer enn feedens forfatter mente.

### Adresseområder

En indikator kan angi et område av IPv4- eller IPv6-adresser: en listes `198.51.100.0/24`, en CrowdSec-beslutning om et område, eller et STIX-mønster skrevet på en av de to måtene STIX skriver et område på:

```text
[ipv4-addr:value ISSUBSET '198.51.100.0/24']
[ipv6-addr:value = '2001:db8::/32']
```

- Hver adresse i området treffer det, med områdets egen sikkerhet, nøyaktig så lenge området er aktivt: fra `valid_from` til `valid_until`, eller til det trekkes tilbake eller listen fjerner det. Adressene i det har ingen egen gyldighet.
- En adresse som også står oppført for seg selv, eller også ligger i et smalere område, er et treff for hver av indikatorene. Der én av dem må velges, i merket en hendelse får når den kommer inn, vinner den sikreste, og av to like sikre den smaleste: selve adressen før et område, en `/24` før `/16`-en rundt den.
- Et område lagres skrevet på én måte, som første adresse og lengde, så `198.51.100.77/24` er `198.51.100.0/24` og `2001:DB8:0:0::/32` er `2001:db8::/32`. Et område med én adresse, som `/32`, er den adressen. En IPv4-adresse en hendelse skriver som IPv6, som `::ffff:198.51.100.9`, er IPv4-adressen.
- Et område som er bredere enn `/8` for IPv4, eller `/16` for IPv6, ville treffe en stor del av internett: Det hoppes over, telles i **Sammendrag av siste henting** og sammenlignes aldri.
- Varselet, saken og funnet for et område nevner adressene i det som hendelsene dine nevnte, og det er disse adressene en playbook handler på, og som får økt risiko.

### Hvor lenge en indikator er aktiv

- En indikator treffer fra `valid_from` til `valid_until`. Uten `valid_until` er den aktiv i 365 dager fra `valid_from`, og en ny henting forlenger ikke det.
- En tilbakekalt indikator, eller en som er oppdatert med en `valid_until` i fortiden, slutter å treffe så snart oppdateringen er hentet. Det samme gjelder en verdi som leverandøren fjerner fra et oppdatert mønster.
- Når du endrer **Minste sikkerhet** eller **Sikkerhet** for en feed, leser den kilden på nytt fra begynnelsen, og den nye verdien gjelder for alle indikatorene i den. De som er under det nye minimumet, slutter å treffe.
- Verdier lagres med små bokstaver og treffer uansett store og små bokstaver.

Tabellen **Indikatorer** viser indikatorene slik de er lagret, med en **Status** som er **Aktiv**, **Utløpt** eller **Tilbakekalt**. En indikator som er hentet på nytt, kan vises to ganger en stund, og en utløpt eller tilbakekalt rad blir stående i listen til lageropprydningen fjerner den, opptil omtrent en måned etter at den utløper. Sammenligningen sjekker alltid gyldighet og tilbakekalling, så en slik rad treffer aldri.

## Slik finnes treff

### Merket når hendelser kommer inn

Hver innkommende sikkerhetshendelse, fra inntaks-API-et eller en tilkobling, sjekkes mot de aktive indikatorene dine før den lagres. Når en av observablene (IP-ene, vertene, domenene, hashene og brukerne hentet fra hendelsen) er lik verdien til en indikator, eller er en adresse i området til en indikator, stemples hendelsen med disse attributtene:

| Attributt | Verdi |
| --- | --- |
| `threat.matched` | Alltid `"true"` på en merket hendelse |
| `threat.indicator_id` | ID-en til STIX-indikatoren, `list` eller `google-secops` for de kildene, eller `crowdsec-decision:<id>` for en CrowdSec-beslutning |
| `threat.indicator_type` | Indikatorens type, for eksempel `ipv4-addr` eller `file-hash-sha256` |
| `threat.indicator_value` | Verdien som traff, med små bokstaver: selve området for en adresse i et område |
| `threat.feed` / `threat.feed_id` | Feeden indikatoren kom fra |
| `threat.confidence` | Indikatorens STIX-confidence |
| `threat.match_count` | Hvor mange av hendelsens observables som traff en indikator |

Når flere indikatorer treffer én hendelse, er det den med høyest confidence som fyller ut disse verdiene, og av to like sikre den smaleste. De er vanlige attributter, så du kan søke på dem under **Hendelser**, filtrere monitorer for sikkerhetshendelser med dem og bruke dem i deteksjonsregler:

```yaml title="threat-intel-logon.yml"
title: High-confidence indicator in a successful logon
level: critical
detection:
  selection:
    threat.matched: 'true'
    threat.confidence|gte: 80
    className: Authentication
    statusName: Success
  condition: selection
```

Merkingen kjenner bare indikatorene som finnes når en hendelse kommer inn: hendelser merkes aldri på nytt senere.

### Sammenlignet hvert minutt

Hvert minutt sammenlignes de aktive indikatorene til hver aktiverte feed med hendelsene som har kommet inn siden feedens forrige sjekk, frem til for et halvt minutt siden, også når de skjedde opptil et døgn tidligere. Det fanger opp etterretning som kom etter at en hendelse ble merket.

- Den første sjekken dekker de siste 15 minuttene. Etter et avbrudd tar sjekkene igjen høyst de siste 24 timene.
- Hver hendelse sjekkes én gang. Etterretning som kommer etter det, gjelder bare for senere hendelser.
- En sjekk som mislykkes fordi hendelsene ikke kan leses, eller fordi en sak, et varsel eller en hendelse ikke kan skrives, gjøres på nytt hvert minutt og åpner ingenting to ganger. Det som avvises tre ganger, eller fortsatt mislykkes etter en time, gis opp, og feedens **Siste samsvarsfeil** sier i et døgn hva som mangler.
- En hendelse som kommer inn mer enn et døgn etter at den skjedde, merkes når den kommer inn, men sammenlignes ikke.
- Mens hendelser som har kommet inn, venter på å bli lagret, venter sjekkene med dem, slik deteksjonsreglenes kjøringer gjør: se [Sikkerhetshendelser](/docs/telemetry/security-events).
- Hver sjekk registrerer hver indikatorverdi som traff, som et Detection Finding, opptil 10 000 per feed. Varsler, hendelser og saker åpnes for de 100 verdiene som finnes i flest hendelser; resten deler én sak om feeden, og feedens **Siste samsvarsfeil** sier hvor mange som traff.

### Hva et treff gjør

- Et varsel med tittelen `[Threat Intel] <feed name> — <indicator value>`, ett per feed og verdi så lenge det er åpent. Når det er løst, åpner neste treff et nytt. Varsler løses ikke automatisk.
- En hendelse (incident), bare med **Erklær en hendelse** eller **Begge** under **Varsler og hendelser**, deduplisert på samme måte.
- Et Threat Intel-funn, med **Skriv Detection Finding ved treff**: en hendelse `Detection Finding` (OCSF-klasse 2004) fra produktet `OneUptime Threat Intel`, med indikatorens trusselnivå som alvorlighetsgrad, og disse attributtene:

| Attributt | Verdi |
| --- | --- |
| `oneuptime.threat.feed_id` / `oneuptime.threat.feed_name` | Feeden |
| `oneuptime.threat.indicator_id` | ID-en til STIX-indikatoren, `list` eller `google-secops` for de kildene, eller `crowdsec-decision:<id>` for en CrowdSec-beslutning |
| `oneuptime.threat.indicator_type` / `oneuptime.threat.indicator_value` | Det som traff |
| `oneuptime.threat.confidence` | Indikatorens confidence |
| `oneuptime.threat.match_count` | Hvor mange hendelser som ligger bak dette funnet |

Funn sammenlignes aldri selv, så ett treff kan ikke utløse et annet.

## Trusselnivåer

Indikatorer har ikke noe Sigma-nivå: STIX-`confidence` gir dem i stedet et trusselnivå.

| Indikatorens confidence | Trusselnivå |
| --- | --- |
| 90 til 100 | Critical |
| 70 til 89 | High |
| 40 til 69 | Medium |
| 1 til 39 | Low |
| Uten poengsum (0 eller mangler) | Medium |

En indikator uten poengsum teller som Medium: noen valgte likevel å legge den i en feed. Trusselnivået er funnets alvorlighetsgrad, og velger varselets alvorlighetsgrad blant prosjektets alvorlighetsgrader, i denne rekkefølgen:

1. Feedens **Varselsalvor** (eller **Hendelsesalvor**), når den er angitt: den gjelder for hvert treff fra feeden.
2. Alvorlighetsgraden din som er oppkalt etter trusselnivået, for eksempel High, uansett store og små bokstaver.
3. Etter rang: Critical og High får den alvorligste alvorlighetsgraden din, Medium og Low den minst alvorlige.

Trusselnivået hører til hver indikator, ikke til feeden, så én feed kan åpne et Critical-varsel og et Low-varsel i samme minutt. **Minste sikkerhet** filtrerer på det samme tallet: et minimum på 70 beholder bare High- og Critical-indikatorer, pluss de uten poengsum, som alltid slipper gjennom.

## Følg med på treffene til en feed

Handlingen **Opprett monitor** i raden til en feed åpner en ny monitor for sikkerhetshendelser som teller feedens funn: hendelsesklassen `Detection Finding`, filtrert på feedens ID i `oneuptime.threat.feed_id` (aldri navnet, som et nytt navn ville endre), over den siste timen. Bruk den for en plutselig bølge av treff, eller for en travel feed som blir stille.

## Oppbevaring og fakturering

Indikatorer er konfigurasjon, ikke telemetri, og faktureres ikke som innhentede data. Funnene et treff skriver, er vanlige sikkerhetshendelser, som faktureres og oppbevares som resten: se [Sikkerhetshendelser](/docs/telemetry/security-events#oppbevaring-og-fakturering).

## Feilsøking

:::details Last Error er satt etter en henting
`401` eller `403`: legitimasjonen er feil eller mangler; erstatt den med **Oppdater påloggingsinformasjon**. En `403` kan også være leverandørens brannmur som blokkerer brukeragenten. `404`: sjekk **Rot-URL for TAXII-API**, som vanligvis slutter med en sti som `/api1/`, og **Samlings-ID**. Feilen forsvinner ved neste vellykkede henting.
:::

:::details Feeden hentes, men ingen indikatorer vises
Les **Sammendrag av siste henting**. Ingen objekter hentet: samlingen er tom eller publiserer ingen indikatorer. Mønstre som ikke støttes: leverandøren bruker mønsterfunksjoner som denne siden oppgir som hoppet over. Under minimum confidence: senk **Minste sikkerhet**. Allerede inaktive: leverandøren sendte indikatorer som allerede var tilbakekalt eller utløpt.
:::

:::details Det finnes indikatorer, men ingenting treffer
Sammenligningen sammenligner en indikators verdi med en hendelses observables, ikke med hvert felt: åpne en hendelse du forventet at skulle treffe, under **Hendelser**, og sjekk at observablene inneholder verdien. Bare indikatorer med statusen **Aktiv** treffer. Står det **Sammenligning mislyktes** i feedens **Status**, viser **Vis feil** i raden hvorfor.
:::

:::details Siste feil for en listefeed sier at adressen svarte med en nettside
**Liste-URL** åpner en side, for eksempel en påloggings- eller feilside, ikke listen: åpne den i en nettleser og kopier adressen til selve filen. En liste der teksten ikke har noen IP-adresse, noe domene, noen URL eller noen filhash, avvises på samme måte, og feedens indikatorer beholdes som de var.
:::

:::details Siste feil for en Google SecOps-feed sier HTTP 403
Tilkoblingens tjenestekonto kan ikke søke i indikatortreff: gi den `roles/chronicle.viewer`. Hvis tilkoblingen ble slettet, sier feeden det: rediger den og velg en annen **Google SecOps-tilkobling**.
:::

:::details Siste feil for en CrowdSec-feed sier at Local API-et avviste bouncer-API-nøkkelen
Local API-et kjenner ingen bouncer med den nøkkelen: Legg til en med `sudo cscli bouncers add oneuptime-threat-intel`, og lagre nøkkelen med **Oppdater påloggingsinformasjon**. `could not be reached` betyr at Local API-et lytter der OneUptime ikke kan nå det, på `127.0.0.1` med mindre `api.server.listen_uri` sier noe annet, og `HTTP 404` at **Local API-URL** ikke er adressen til et Local API: Det er adressen i en bouncers `api_url`, uten `/v1`.
:::

:::details Et treff åpnet ikke noe varsel
**Varsler og hendelser** står på **Erklær en hendelse** eller **Ingen av dem**, eller et varsel for den samme feeden og verdien er fortsatt åpent, og senere treff legges inn i det. Et prosjekt må ha minst én varselalvorlighetsgrad for at en feed skal kunne åpne varsler.
:::

## Neste steg

:::cards
- [Sikkerhetshendelser](/docs/telemetry/security-events): Send hendelser, søk i dem og skriv deteksjonsregler.
- [Google SecOps](/docs/integrations/google-secops): Hent inn deteksjonene og hendelsene fra Chronicle.
- [CrowdSec](/docs/integrations/crowdsec): Les beslutningene som en feed, og utesteng adressene på blokkeringslisten din der.
- [Tillatelsesreferanse](/docs/permissions/reference): Security-rollene, og hva hver av dem kan gjøre.
:::
