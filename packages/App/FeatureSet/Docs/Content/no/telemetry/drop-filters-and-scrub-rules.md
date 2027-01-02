# Drop-filtre og scrub-regler

Drop-filtre og scrub-regler virker på loggene og spansene dine mens de kommer inn, før noe blir lagret. Et drop-filter kaster postene du aldri trenger, eller beholder bare et utvalg av dem. En scrub-regel maskerer personopplysninger og hemmeligheter, som e-postadresser, kortnumre og passord, slik at de aldri når lagringen din.

:::cards
- [Hvor de kjører](#hvor-de-kjører): Før pipelines, før lagring.
- [Forkast poster eller ta utvalg](#forkast-poster-eller-ta-utvalg): Velg poster, og forkast dem eller behold en andel.
- [Hva et filter ville ta](#hva-et-filter-ville-ta): Hva som leser postene, før du lagrer det.
- [Rens sensitive data](#rens-sensitive-data): Sladd, masker eller hash det et mønster finner.
- [Se hva et filter forkastet](#se-hva-et-filter-forkastet): Tellere på hvert filter.
:::

## Hvor de kjører

Logger har sine under **Logger → Innstillinger**, og spans under **Spor → Innstillinger**. Når en post kommer inn, kjører OneUptime dem i denne rekkefølgen:

```mermaid title="Hva som skjer med en loggpost eller et span når den kommer inn"
flowchart TB
    arrive["En loggpost eller<br/>et span kommer inn"] --> drop{"Forkaster et<br/>drop-filter den?"}
    drop -->|"Ja"| gone["Forkastet:<br/>aldri lagret"]
    drop -->|"Nei"| scrub["Scrub-regler<br/>maskerer det<br/>de finner"]
    scrub --> pipelines["Pipelines endrer<br/>posten"]
    pipelines --> stored["Lagret, klar<br/>til søk"]
```

- **De virker bare på nye poster.** En regel du oppretter eller endrer, gjelder for poster som kommer inn noen sekunder senere. Poster som allerede er lagret, endres ikke.
- **En forkastet post er borte.** Ingen søk, grafer, monitorer eller opptaksregler ser den noen gang, og det lages ikke noe unntak fra den. På OneUptime Cloud blir den heller ikke fakturert.
- **Hver liste kjører i rekkefølge.** Dra radene i en liste for å endre rekkefølgen. Bare aktiverte filtre og regler kjører.
- **En liste har plass til 10 000 aktiverte filtre eller regler, til sammen 8 MB.** OneUptime avviser å lagre eller slå på flere til du slår av eller sletter noen.

Drop-filtre og scrub-regler for logger gjelder like mye for logger fra OpenTelemetry, Syslog, Fluent Bit og Fluentd. De gjelder også for loggene OneUptime lagrer av [SNMP-traps](/docs/monitor/network-device-monitor). [Loggpipelines](/docs/telemetry/log-pipelines) forklarer trinnet etter dem.

## Før du begynner

- **Logger eller spans som kommer inn.** Se [OpenTelemetry](/docs/telemetry/open-telemetry).
- **En rolle som endrer telemetriinnstillinger.** Prosjekteier eller Prosjektadministrator, eller en egendefinert rolle med tillatelsen for det du endrer, som Create Log Drop Filter eller Create Trace Scrub Rule. Telemetry-rollene kan se filtre og regler, men ikke endre dem.

## Forkast poster eller ta utvalg

:::steps
### Åpne drop-filtre

Gå til **Logger → Innstillinger → Drop-filtre**, eller til **Spor → Innstillinger → Drop-filtre** for spans.

### Velg postene

Klikk på **Opprett Logg Drop Filter**, eller på **Opprett Trase-droppfilter** for spans. Under **Treff** gir du filteret et **Navn**, og deretter bygger du **Filterspørring**: et felt, en operator og en verdi for hver betingelse, og om **Alle betingelser** eller **En av betingelsene** må stemme. Klikk på **Neste**.

### Velg handlingen

Under **Handling** beholder du **Forkast** for å kaste hver post som stemmer, eller velger **Eksempel** og fyller inn **Prøveprosent** som skal beholdes, fra 1 til 99. Opprett deretter filteret.
:::

Filteret begynner å forkaste innen få sekunder. For å lagre det uten å forkaste noe ennå slår du av **Aktivert** under **Flere felt** før du oppretter det.

> [!WARNING]
> En forkastet post kan ikke hentes tilbake. Hold spørringen til et filter smal, og følg med på **Forkastet**-telleren etter at du har opprettet det.

Et filter kan teste disse feltene, og alle attributter med **Custom Attribute...**:

| Poster | Felt |
| --- | --- |
| Logger | **Alvorlighetsgrad**, **Loggtekst**, **Tjeneste-ID** |
| Spans | **Span-navn**, **Span-type**, **Status**, **Statusmelding**, **Tjeneste-ID**, **Har unntak**, **Er rotspenn** |

| Operator | Treffer |
| --- | --- |
| **er lik** | Den eksakte verdien, med store og små bokstaver: `Debug` treffer, `DEBUG` gjør det ikke. |
| **er ikke lik** | Alt unntatt den eksakte verdien. |
| **inneholder** | Verdien hvor som helst i feltet, uavhengig av store og små bokstaver. En `%` i verdien er et jokertegn. |
| **er en av** | Én av en liste med eksakte verdier, skilt med komma. |

**Preview query** viser spørringen betingelsene danner. Denne forkaster debuglinjene fra en helsesjekk:

```text
severityText = 'Debug' AND body LIKE 'healthcheck'
```

Utvalget avgjøres post for post: med en **Prøveprosent** på 10 beholdes omtrent én av ti poster som stemmer. Filtrene kjører i listens rekkefølge, og det første som forkaster en post, avgjør; en post som et utvalg beholder, går videre til neste filter.

## Hva et filter ville ta

En forkastet post er borte for alt som leser den, så mens du skriver et drop-filter, sier skjemaet hva det ville ta, et øyeblikk etter at du slutter å skrive: i trinnet **Treff** under **Filterspørring**, og i trinnet **Handling** under handlingen. Én linje sier den viktigste virkningen, og **Vis detaljer** sier resten:

- **Hvor mye det treffer.** Hvor mange av postene som ble lagret det siste døgnet, som stemmer: det filteret holder ute av lagringen din og borte fra regningen din. Det telles ut fra det som ble lagret, etter at scrub-regler og pipelines endret det, og bare over tjenestene der du kan lese postene. En telling som tar lengre tid enn 10 sekunder, stoppes, og skjemaet sier fra.
- **Hva Sikkerhetshendelser ville miste.** Der [Sikkerhetshendelser](/docs/telemetry/security-events) leser loggene dine med kortet **Loggene dine**, eller spansene dine, sier skjemaet hvor mange av postene som stemmer, den har lest: påloggingene, angrepene og brannmurpostene den gjør om til hendelser. Et filter med **Eksempel** nevner også reglene som utløses ved et antall, og hva det gjør med dem at filteret bare beholder sin andel: ved 10 % trenger en regel som utløses ved 10 mislykkede pålogginger på fem minutter, omtrent 100, så den utløses langt sjeldnere, eller aldri.
- **Hva annet som leser de samme postene.** Monitorene, SLO-ene, dashbordene med widgetene sine, opptaksreglene og de lagrede visningene der spørringene kan ta med en post filteret tar. En spørring leser dem når den leser samme slags post, fra en tjeneste filteret kan ta fra, og ingenting den låser til en eksakt verdi, utelukker filteret: et filter for logger på nivået **Feilsøking** lar en monitor for feil være i fred, og et filter for én tjeneste lar en annen tjenestes SLO være i fred. Alt skjemaet ikke kan utelukke, som et søk i loggteksten, regnes som å lese dem. Hver av dem er en lenke, og de du ikke kan åpne, telles, men navngis aldri.

Når noe leser det et filter tar, ber skjemaet deg bekrefte når du oppretter filteret, slår det på eller endrer spørringen eller handlingen til et filter som er på. Du kan fortsatt lagre filteret: spørsmålet er der for at du skal bestemme deg med kunnskap om det. Et filter som ingenting leser, lagres uten spørsmål.

Gjennom API-et spør ingenting, fordi et skript eller Terraform ikke har noen som kan svare. Et filter som opprettes eller endres gjennom API-et, lagres, og når det tar noe andre leser, har svaret headeren `X-OneUptime-Write-Warning`, som sier det med antall, og som Terraform-provideren viser som en advarsel. For å spørre først sender du filterets `filterQuery`, `action` og `samplePercentage` til `POST /api/telemetry/logs/drop-filter-impact`, eller til `/api/telemetry/traces/drop-filter-impact` for spans: svaret inneholder alt skjemaet viser.

OpenStack-filtrene OneUptime legger til i et prosjekt, beholder hver linje Sikkerhetshendelser leser, så lenge de er slik OneUptime laget dem. Endrer du ett av dem, forkaster det alt det treffer, som et filter du har laget selv.

## Rens sensitive data

:::steps
### Åpne scrub-regler

Gå til **Logger → Innstillinger → Scrub-regler**, eller til **Spor → Innstillinger → Scrub-regler** for spans.

### Velg hva som skal finnes

Klikk på **Opprett Logg Scrub Regel**, eller på **Opprett Trace Scrub Regel** for spans, og velg en **Mønstertype**. Regelen får navn etter den, for eksempel **Masker e-postadresser**, til du skriver inn et eget navn. For **Egendefinert regex** fyller du også inn **Egendefinert regex-mønster**, og for **Navngitte attributter** **Attributter som skal skjules**, én per linje.

### Velg hvordan det skal renses

Under **Flere felt** velger du **Maskeringshandling** og **Felt som skal renses**, eller lar dem stå som de er: en ny regel erstatter hvert treff med `[REDACTED]`, uansett hvor det står i posten. Opprett deretter regelen.
:::

| Mønstertype | Hva den finner |
| --- | --- |
| **E-postadresse** | E-postadresser, som `jane@example.com`, også i en annen skrift, som `张伟@example.com`, i en prosentkodet URL og skrevet i full bredde, som `ｊａｎｅ＠ｅｘａｍｐｌｅ．ｃｏｍ` |
| **Kredittkortnummer** | Kortnumre, som `4111 1111 1111 1111` eller et American Express-nummer, også i en annen skrifts sifre, som `４１１１ １１１１ １１１１ １１１１`, skrevet helt i full bredde, som `４１１１－１１１１－１１１１－１１１１`, med en annen slags strek mellom gruppene, som `4111–1111–1111–1111`, i en URL med et prosentkodet mellomrom eller et plusstegn mellom gruppene, og vilkårlige seksten sifre i grupper på fire |
| **SSN (personnummer)** | Amerikanske personnumre (Social Security), som `123-45-6789`, også skilt med punktum, mellomrom eller en annen slags strek, i en URL, i en annen skrifts sifre, som `１２３-４５-６７８９`, og skrevet helt i full bredde, samt ni sifre på rad ved siden av et ord som betegner dem eller alene under en nøkkel som betegner dem, som `customer.ssn` |
| **Telefonnummer** | Telefonnumre, som `555-123-4567` eller `+44 20 7946 0958`, internasjonale i gruppene folk skriver dem i, også skilt med en annen slags strek, i en prosentkodet URL, slik et skjema skriver den, i en annen skrifts sifre og skrevet helt i full bredde, som `＋８１ ３－１２３４－５６７８`, samt et nasjonalt nummer ved siden av et ord som betegner det eller alene under en nøkkel som betegner det, som `user.phone`, men ikke et desimaltall, en tidssones forskyvning eller en versjon |
| **IP-adresse** | Offentlige IPv4- og IPv6-adresser, som `203.0.113.7`, `2001:db8::1` eller `2001::1`, også rett etter kolonet til en nøkkel og i en prosentkodet URL, men ikke private, loopback- eller link-local-adresser |
| **Postnummer** | Britiske og kanadiske postnumre, som `SW1A 2AA` eller `K1A 0B1`, samt en amerikansk ZIP-kode ved siden av et ord som zip eller postal eller alene under en nøkkel som betegner den, som `address.zip` |
| **Koordinater** | Par av breddegrad og lengdegrad, som `51.50722, -0.12750`, samt én enkelt koordinat ved siden av et ord som lat eller lng eller alene under en nøkkel som betegner den, som `location.lat` |
| **Sensitive attributtnøkler** | Hele verdien av alle attributter med en nøkkel som ser hemmelig ut, som `password`, `token`, `api_key`, `authorization` eller `cookie` |
| **Navngitte attributter** | Hele verdien av attributtene du navngir, uansett hva den inneholder, for eksempel en persons navn under `customer_name`. En nøkkel navngir også attributtene som ligger under den: `user` skjuler `user.email` |
| **Egendefinert regex** | Ditt eget regulære uttrykk, skrevet uten skråstreker eller flagg, og sammenlignet med forskjell på store og små bokstaver, også i en prosentkodet URL, slik et skjema skriver den, i en annen skrifts sifre og skrevet helt i full bredde, også bokstaver |

| Maskeringshandling | Hva et treff blir |
| --- | --- |
| **Sladd** | `[REDACTED]`, standardvalget |
| **Maske** | For det meste skjult: en e-postadresse beholder første bokstav og slutten av domenet, et kort-, telefon- eller personnummer de fire siste sifrene, og et egendefinert treff, et postnummer, en koordinat eller en hemmelig verdi første og siste tegn. En IP-adresse skjules helt. |
| **Hash** | Et token som er unikt for prosjektet ditt, det samme for den samme verdien hver gang, slik at gjentakelser fortsatt kan telles, men ingen kan regne seg tilbake til verdien |

For eksempel lagrer en **E-postadresse**-regel denne loggteksten:

```text
Payment failed for jane@example.com
```

som én av disse, avhengig av **Maskeringshandling**:

```text
Redact: Payment failed for [REDACTED]
Mask:   Payment failed for j***@***.com
Hash:   Payment failed for [HASHED:5e29db14e508e09a]
```

**Felt som skal renses** er **Begge (brødtekst og attributter)** for en loggregel, med mindre du velger **Kun brødtekst** eller **Kun attributter**, og **Alle (navn, attributter og hendelser)** for en span-regel, med mindre du velger **Bare spennavn**, **Kun attributter** eller **Kun hendelsesattributter**. Attributtene til et spans lenker renses sammen med spanets egne attributter, og **Alle (navn, attributter og hendelser)** renser også et spans statusmelding og navnene på hendelsene dets. En **Sensitive attributtnøkler**-regel leser nøkler og renser derfor alltid verdiene under dem: i attributter og i en loggposts JSON-brødtekst.

- **En regel kan gjelde for én tjeneste.** Velg tjenesten under **Flere felt** i **Bare for én tjeneste**: regelen renser den tjenestens poster, og andre tjenesters forblir som de er. Står feltet tomt, renser den alle tjenesters poster. Kolonnen **Omfang** i listen sier hvilken. Når tjenesten slettes, blir regelen værende: **Omfang** sier at tjenesten er slettet, og telemetri som fortsatt kommer under navnet dens, renses som før. Slett regelen når du ikke lenger trenger den.
- **En regel kan navngi attributtene den leser.** En regel av typen **Navngitte attributter** skjuler attributtene den navngir. Alle andre mønstre enn **Sensitive attributtnøkler** leser bare attributtene som står under **Flere felt** i **Bare i disse attributtene**, ett per linje, eller alle attributter når feltet er tomt: loggens brødtekst, eller navnet og statusmeldingen til et span, leses fortsatt slik **Felt som skal renses** sier. En regel Datasikkerhet lager for et funn, leser bare attributtet dataene ble funnet i, og skjemaet viser det der, så du kan legge til et annet, som `db.password_old`, eller tømme feltet. Listen nevner dem under regelens **Mønstertype**: attributtene en regel skjuler helt, eller de eneste mønsteret leser.
- **Oppgi et attributt slik det sendes**, også et som ressursen sender, som `deployment.environment`. Med `resource.` foran, som i `resource.deployment.environment`, menes bare ressursens.
- **Listen sier hva hver regel endret.** **Endrede verdier** teller verdiene hver regel skjulte de siste 7 dagene, og **Etter tjeneste** åpner hvilke tjenester og versjoner de kom fra. En versjon som ikke lenger sender det en regel skjuler, endrer ingenting mer, og slik viser en lekkasje som er rettet i koden, seg her.
- **En regel Datasikkerhet har bevist, sier det.** En regel som er laget for et funn, ble kjørt på postene dataene ble sett i før den ble lagret, og viser **Bevist** så lenge den fortsatt er regelen som ble bevist (se [Sensitive data i telemetri](/docs/data-security/telemetry#bevist-på-postene-det-ble-sett-i)). Endre det den finner, attributtene den leser, hvordan den renser, hva den renser eller tjenesten dens, så forsvinner **Bevist**. De samme attributtene i en annen rekkefølge eller med andre store og små bokstaver beholder det.
- **Skjemaet sier hva en regel ville endre for andre.** Før du oppretter en regel, og når du slår en på, viser OneUptime hva som leser verdiene den ville skjule: monitorer, dashbord, lagrede visninger, opptaksregler og SLO-er, hver som en lenke, og hva [Sikkerhetshendelser](/docs/telemetry/security-events) ville miste. En monitor som filtrerer på en skjult verdi, finner den ikke lenger. Regelen lagres uansett.
- **En IP-adresseregel skjuler adressene som er personopplysninger.** Det er offentlige IPv4- og IPv6-adresser, uansett hvordan de er skrevet: forkortet, som `2001:db8::1`, eller til én gruppe på hver side av `::`, som `2001::1`, i hakeparenteser med en port, som `[2001:db8::1]:443`, som beholder parentesene og porten, med en sone, som `2001:db8::2%eth0`, som beholder sonen, eller en IPv4-adresse skrevet som IPv6, som `::ffff:203.0.113.7`, som skjules helt. En adresse rett etter kolonet til en nøkkel, slik logglinjer i logfmt eller syslog skriver den, som `peer ip:2001:db8::1` eller `remote:2001:db8::1`, skjules for seg, og nøkkelen beholder alle bokstavene sine. En adresse med én gruppe på hver side av `::` er en adresse når den første gruppen er fire heksadesimale sifre som begynner med 2 eller 3, slik en offentlig adresse har, så tekst som `10::30` eller `ab::cd` beholdes. En adresse som er prosentkodet i en URL, som `2001%3Adb8%3A%3A1` i `/geo?ip=2001%3Adb8%3A%3A1`, leses dekodet og skjules slik den er skrevet, med escape-tegnene, og resten av URL-en beholdes. Den beholder private, loopback- og link-local-adresser, som `10.0.0.12`, `127.0.0.1` og `fe80::1`, og skyens metadataadresse `169.254.169.254` i URL-en til en forespørsel, der [Sikkerhetshendelser](/docs/telemetry/security-events) ser etter forfalskede forespørsler fra serveren. For å skjule interne adresser også, legg til en regel med **Egendefinert regex** for dem, som `(?<![\d.])(?:\d{1,3}\.){3}\d{1,3}(?!\.?\d)` for alle IPv4-adresser, som lar et lengre tall med punktum, som en SNMP-OID, stå som det er. Med mindre regelen hasher dem, navngir Sikkerhetshendelser da ingen adresse for angrepene den finner i loggene eller sporene regelen renser: se [Skjult av en rensingsregel](/docs/telemetry/security-events#skjult-av-en-rensingsregel).
- **En e-postadresseregel skjuler det Datasikkerhet kaller en e-postadresse.** I tillegg til det dens eget mønster finner, skjuler den en adresse i enhver skrift, som `张伟@example.com`, `josé@example.com` eller `user@例え.jp`, og en adresse som er prosentkodet i en URL, som `jane%40example.com` i `/signup?email=jane%40example.com`, også med bokstavenes UTF-8-byte prosentkodet, som `jos%C3%A9%40example.com`, som leses dekodet og skjules slik den er skrevet, mens resten av URL-en beholdes. Den skjuler også en adresse skrevet i full bredde, slik en inndatametode i fullbreddemodus skriver den, som `ｊａｎｅ＠ｅｘａｍｐｌｅ．ｃｏｍ`, eller med bare `＠` i full bredde. **Maske** leser en slik adresse dekodet og i ASCII, slik at den, som enhver e-postadresse, beholder første bokstav og slutten av domenet.
- **En kredittkortnummerregel skjuler det Datasikkerhet kaller et kortnummer.** I tillegg til vilkårlige seksten sifre i grupper på fire skjuler den hvert kort Datasikkerhet finner, som et American Express-nummer i grupper på fire, seks og fem, og et kort i en annen skrifts sifre: sifre i full bredde, slik japansk tekst skriver et kort, som `４１１１ １１１１ １１１１ １１１１`, arabisk-indiske og persiske sifre, sifrene i de andre skriftene, eller et kort som er skrevet i to skrifter. Den skjuler også et kort i en URL, der gruppene er skilt av et prosentkodet mellomrom eller av plusstegnet et skjema skriver i stedet for et mellomrom, som `4111%201111%201111%201111` eller `4111+1111+1111+1111` i `/pay?card=4111+1111+1111+1111`, eller av det prosentkodede plusstegnet i en spørrestreng som er skrevet inne i en annen, som `next=%2Fpay%3Fcard%3D4111%2B1111%2B1111%2B1111`, og resten av URL-en beholdes. Likeledes skjuler den et kort skrevet helt i full bredde, med gruppene skilt av bindestreker i full bredde eller ideografiske mellomrom, som `４１１１－１１１１－１１１１－１１１１`, eller skilt av en annen slags strek, som leses som en bindestrek mellom to sifre: forlengelsestegnet `ー` som japansk tekst skriver i stedet for en bindestrek, en typografisk bindestrek, en sifferbred strek, en tankestrek eller et minustegn, som `4111–1111–1111–1111`. Et kort som sendes som et tall, slik JSON skriver et, skjules under enhver nøkkel, som `{"payment": {"ref": 4111111111111111}}`, og skrives som regelens tekst, mens et tall som ikke er et kort, som et tidsstempel eller en id som ikke består et korts kontrollsiffer, beholdes. **Maske** beholder de fire siste sifrene, skrevet som ASCII-sifre.
- **En telefonnummer- eller SSN-regel skjuler det Datasikkerhet kaller et slikt nummer.** I tillegg til det dens eget mønster finner, skjuler en regel med **Telefonnummer** hvert telefonnummer Datasikkerhet finner, og en regel med **SSN (personnummer)** hvert amerikansk Social Security-nummer, hvert også skrevet helt i full bredde, slik japansk og kinesisk tekst skriver et nummer, også med plusstegnet, bindestrekene, parentesene, punktumene og de ideografiske mellomrommene, som `＋８１ ３－１２３４－５６７８` eller `５３６－２２－８７３１`. Hver skjuler også et nummer som Datasikkerhet bare regner som et slikt ved siden av et ord som betegner det: et nasjonalt telefonnummer på 9 til 12 sifre med et ord som tel, phone, mobile eller fax rett før eller etter seg, som `tel 02012345678`, i ett strekk eller i gruppene landet skriver det i, som `tel 03-1234-5678`, og ni sifre på rad nær et ord som SSN eller social security number, som `SSN 536221234`. Ordet må stå så nær nummeret som Datasikkerhet ser etter: `order 02012345678` og `ref 536221234` beholdes. Call, cell og contact betegner et nummer bare i en frase som call me on, cell number eller contact number, eller foran et nummer med nasjonalt prefiks (trunk-prefiks), som `call 02031234567`, så en størrelse eller en id som bare står etter ett av disse ordene, som `cell 104857600 bytes`, beholdes. Nøkkelen til et attributt er det ordet når navnet betegner nummeret, slik Datasikkerhet leser navnet på et felt: et nasjonalt nummer alene under `user.phone` og ni sifre under `customer.ssn` skjules, enten de sendes som tekst eller som tall, og det samme gjør en hel verdi med form som et telefonnummer under en slik nøkkel, som `020 1234 5678`. En liste eller et map leses som JSON-teksten den er lagret som, så et nummer ved siden av en nøkkel eller et ord i den skjules, som `[{"system": "phone", "value": "02012345678"}]`, og det samme gjelder et nummer sendt som tall, som `[{"system": "phone", "value": 2012345678}]`, som i stedet skrives som regelens tekst. Et nummer under en nøkkel som ikke betegner noe, som `order.id`, beholdes, med mindre regelens eget mønster finner det, slik det finner vilkårlige ti sifre. Hver skjuler også et nummer der gruppene er skilt av en annen slags strek, som bare leses som en bindestrek mellom to sifre: forlengelsestegnet som japansk tekst skriver i stedet for en bindestrek, som `＋８１ ３ー１２３４ー５６７８`, eller en typografisk bindestrek, en tankestrek eller et minustegn, som `536–22–8731`. Et ord som betegner et nummer, teller også når det er skrevet i full bredde, som `ＴＥＬ`. **Maske** beholder de fire siste sifrene, skrevet som ASCII-sifre.
- **En postnummer- eller koordinatregel skjuler det Datasikkerhet kaller et postnummer eller en koordinat.** I tillegg til britiske og kanadiske postnumre og koordinatpar skjuler en regel med **Postnummer** en amerikansk ZIP-kode, fem sifre eller ZIP+4, som Datasikkerhet bare finner ved siden av et ord som zip, zip code eller postal, som `zip 94107`, eller alene under en nøkkel som betegner den, som `address.zip`, og en regel med **Koordinater** én enkelt koordinat ved siden av et ord som lat, lng eller longitude, som `lat 37.77493`, eller alene under en slik nøkkel, som `location.lat`, enten de sendes som tekst eller som tall. En liste eller et map leses som JSON-teksten sin, så `{"zip": 94107}` og et par sendt som to tall, som `[51.50722, -0.12750]`, skjules også. Fem sifre eller et desimaltall uten et slikt ord ved siden av og under en nøkkel som ikke betegner noe, som `order 94107` eller `price.total`, beholdes. Et postnummer som er skrevet inn i et skjema eller i full bredde, som `postcode=SW1A+2AA` eller `ＳＷ１Ａ ２ＡＡ`, skjules slik det er skrevet.
- **En regel med egendefinert regex leser en verdi slik Datasikkerhet leser den.** Den leser teksten først slik den er skrevet, så med prosentkodingene dekodet, også når de koder et tegns UTF-8-byte, så slik et skjema skriver spørrestrengen i en URL, med et plusstegn for hvert mellomrom, så med sifrene i alle skrifter lest som ASCII-sifre, så med plusstegnet, bindestrekene, parentesene, punktumene og skråstrekene i full bredde og de ideografiske mellomrommene i et nummer samt de andre strekene mellom to sifre lest som ASCII-tegn, så med hver bokstav, hvert siffer og hvert tegn i full bredde lest som sitt ASCII-tegn, og skjuler det den finner i noen av dem, slik det er skrevet, med escape-tegnene: `\+44 \d{2} \d{4} \d{4}` skjuler `%2B44%2020%207946%200958` og `%2B44+20+7946+0958` i en URL, `+٤٤ ٢٠ ٧٩٤٦ ٠٩٥٨` i arabisk-indiske sifre og `＋４４ ２０ ７９４６ ０９５８` skrevet helt i full bredde. **Egendefinert regex**-reglene som **Rens** lager for andre datatyper, som et GitHub-token eller en IBAN, leser en verdi på de samme måtene, så en IBAN som er skrevet inn i et skjema, som `DE44+5001+0517+5407+3249+31`, eller skrevet med bokstaver i full bredde, som `ＤＥ４４　５００１　０５１７　５４０７　３２４９　３１`, skjules helt. En slik regel skjuler også et nummer av sin datatype som er sendt som et tall, under enhver nøkkel, der Datasikkerhet finner typen i det, som et PESEL eller et CPF, og en slik regel som er bundet til attributtet funnet var i, slik **Rens** lager en for et routingnummer, leser et tall der som tekst. En **Egendefinert regex**-regel du har skrevet selv, leser et heltall i et attributt som sifrene i det og beholder et tall med desimaler, med mindre regelen navngir attributtet. **Maske** beholder første og siste tegn i et treff slik regelen leser det. En liste eller et map leses også som JSON-teksten den er lagret som, slik Datasikkerhet leser den, og det mønsteret finner der, skjules i verdiens tekster og tall, aldri i nøklene: mønsteret **Rens** lager for et korts sikkerhetskode, skjuler `123` i `{"cvv": "123"}`.
- **Et hash-token tilhører prosjektet ditt.** Det lages med en nøkkel som tilhører prosjektet ditt, avledet fra installasjonens `ENCRYPTION_SECRET`, så den samme verdien har et annet token i et annet prosjekt, og ingen som leser et token, kan regne seg tilbake til verdien eller hashe en gjetning for å sammenligne. En IP-adresse har ett token uansett hvordan den er skrevet: `::ffff:203.0.113.7` og `203.0.113.7` deler ett, det samme gjør `2001%3Adb8%3A%3A1` og `2001:db8::1`. Det samme gjelder en e-postadresse som er prosentkodet og slik den er skrevet, som `jane%40example.com` og `jane@example.com`, eller `jos%C3%A9%40example.com` og `josé@example.com`, et kort i en annen skrifts sifre og i ASCII-sifre, et kort skrevet i en URL og skrevet vanlig, som `4111+1111+1111+1111` og `4111 1111 1111 1111`, et nummer skrevet helt i full bredde og i ASCII, som `＋８１ ３－１２３４－５６７８` og `+81 3-1234-5678`, et nummer skilt av en annen slags strek og av bindestreker, som `536–22–8731` og `536-22-8731`, en e-postadresse skrevet i full bredde og i ASCII, som `ｊａｎｅ＠ｅｘａｍｐｌｅ．ｃｏｍ` og `jane@example.com`, og det en regel med **Egendefinert regex** finner, ut fra det den leser. Poster som ble lagret før tokens hadde en nøkkel, inneholder tokens på 8 tegn, som `[HASHED:8c87b489]`, som er ulike dagens på 16 tegn: Søk etter begge til disse postene når slutten av oppbevaringen. Endrer du `ENCRYPTION_SECRET`, endres alle tokens, og på en selvhostet installasjon er tokens bare så hemmelige som den.
- **En IP-adresseregel som sladder eller maskerer, sier hva det koster Sikkerhetshendelser.** Der [Sikkerhetshendelser](/docs/telemetry/security-events) leser loggene eller tracene dine, sier en slik regel på raden sin at den også skjuler adresser for Sikkerhetshendelser, så de ikke kan fortelle deg hvilken adresse du skal blokkere, med **Bruk hash i stedet**, som bytter regelen til **Hash**: Folk ser et token i stedet for adressen, og Sikkerhetshendelser ser fortsatt adressen. Regelens skjema sier det samme under regelens handlinger, og **Rens** hasher en IP-adresse der fra starten.
- **Sikkerhetshendelser kan fortsatt navngi en hashet IP-adresse.** Når [Sikkerhetshendelser](/docs/telemetry/security-events) leser loggene eller sporene dine, lagrer en IP-adresseregel som hasher, også hver adresse den skjuler, ved siden av tokenet, i et lager som bare skanningene til Sikkerhetshendelser leser: Ingen side, søk, eksport, API eller AI-verktøy kan lese det. Så et angrep fra en adresse som loggene dine bare viser som et token, navngir likevel adressen, og saken sier hvilken adresse som skal blokkeres. Hver adresse lagres til 30 dager etter at den sist ble sett. En regel som sletter eller maskerer adressen, lagrer ingenting, så Sikkerhetshendelser sier da at en scrub-regel skjulte adressen, slik den gjør for et token som er eldre enn 30 dager eller laget før tokener hadde en nøkkel.
- **Sikkerhetshendelser kan fortsatt navngi en hashet bruker.** Der [Sikkerhetshendelser](/docs/telemetry/security-events) leser en bruker i loggene eller sporene dine, som en forespørsels `enduser.id`, et AI-kalls bruker eller principal i en revisjonslogg fra skyen, lagrer en regel som hasher brukeren, også brukeren ved siden av tokenet, i et lager som bare skanningene til Sikkerhetshendelser leser: Ingen side, søk, eksport, API eller AI-verktøy kan lese det. Så en sak om en konto som loggene dine bare viser som et token, navngir kontoen, og en playbook kan handle på den. Hver bruker lagres til 30 dager etter at den sist ble sett. En verdi som hashes der Sikkerhetshendelser ikke leser noen bruker, som en e-postadresse i en feilmelding, lagres aldri, og en regel som sletter eller maskerer, lagrer ingenting. For å fjerne én person derfra for godt, send inn en sletteforespørsel: se [Slett en person](/docs/telemetry/security-events#slett-en-person).
- **Lister og nestede verdier leses også.** En regel leser hver tekst i en liste, en liste av lister eller en nøkkel-verdi-liste, som verdiene til en HTTP-header, og beholder verdiens form: tall og sann eller usann forblir som de er, bortsett fra et tall som en mønsterregel finner datatypen sin i, som et telefonnummer sendt som tall ved siden av nøkkelen som betegner det: det skrives i stedet som regelens tekst. En **Sensitive attributtnøkler**-regel leser også nøklene inne i en verdi, så `password` inne i en nøkkel-verdi-liste skjules også, og den skjuler et tall under en slik nøkkel der Datasikkerhet finner data i det, som et kort eller et SSN sendt som et tall, `{"card_number": 4111111111111111}`, mens et antall, en tid eller et AI-kalls tokenantall under en slik nøkkel forblir tall. Brødteksten i en loggpost som sendes som et map eller en liste, lagres som JSON-teksten sin, og en **Sensitive attributtnøkler**-regel leser nøklene i den, som i en brødtekst skrevet som JSON. En mønsterregel holder en slik brødtekst som JSON, og også et attributt skrevet som JSON, som meldingene i et AI-kall: Den leser teksten slik programmet ditt skrev den, med en escape-sekvens som `\n` lest som linjeskiftet den står for, og erstatter det den finner bare inne i tekstene og tallene.
- **JSON i en tekst leses også.** En tekst som selv er JSON, som et attributt `http.request.body` som inneholder `{"password":"hunter2"}`, eller `log`-linjen til en Fluentd-post inne i brødteksten til en loggpost, leses som JSON, opptil 4 nivåer med JSON inni hverandre, og dypere som tekst. En **Sensitive attributtnøkler**-regel skjuler verdiene under nøklene i den som ser hemmelige ut, også et kort eller et SSN sendt som et tall, og ingenting annet: De andre tallene, mellomrommene og tekstene forblir slik programmet ditt skrev dem. En tekst som bare ligner JSON, som `{token}`, blir stående som den er.
- **En verdi som er for stor til å leses element for element, leses som tekst.** En verdi som er nestet mer enn 32 nivåer dypt, eller som ville tatt en post over 10 000 verdier inne i listene og mapene sine, leses og lagres som JSON-teksten sin. En mønsterregel renser det den finner i den teksten, og en **Sensitive attributtnøkler**-regel skjuler hele verdien når et ord som `password` eller `token` står i den. I brødteksten til en loggpost, og i JSON i en tekst, leses bare delen utenfor disse grensene som tekst: Resten leses fortsatt nøkkel for nøkkel.
- **Unntak kommer fra den rensede posten.** Et unntak som finnes i en loggpost, lages etter rensingen, og reglene som renser span-hendelser, renser også unntakene som er registrert på dem. Hvert unntak grupperes fortsatt etter det det sa før rensingen, så en ny regel gjør aldri et unntak du allerede har, til et nytt, og utløser ikke **Nytt unntak** for det igjen. Når en regel skjuler en del av det et nytt unntak grupperes etter, lages fingeravtrykket med en nøkkel som tilhører prosjektet ditt, slik et hash-token lages, så ingen kan regne seg tilbake til det som ble skjult. Et unntak laget før regelen flyttes til et slikt fingeravtrykk ved neste forekomst regelen endrer; forekomstene registrert før beholder det gamle til oppbevaringen deres går ut.
- **De rå kopiene av en syslog-linje skjuler det reglene skjulte i delene av den.** Syslog beholder de strukturerte dataene til en RFC 5424-linje slik de kom, i `syslog.structured.raw`, og syslog sendt over HTTP beholder hele linjen i `syslog.raw`. Hver kopi settes sammen på nytt av det reglene lot være igjen av feltene i headeren, hver parameter i de strukturerte dataene og meldingen, og reglene leser den deretter slik de leser et hvilket som helst attributt. Så et passord som en **Sensitive attributtnøkler**-regel skjuler i `syslog.structured.auth_1.password`, eller en adresse som en **Kun brødtekst**-regel skjuler i meldingen, er også skjult i kopiene, skrevet slik RFC 5424 skriver en verdi: `password="[REDACTED\]"`. En linje der reglene ikke endrer noe, beholder kopiene sine slik den kom.
- **En posts økt-ID beholdes.** En **Sensitive attributtnøkler**-regel skjuler en påloggingsøkt, som en `session_id`, en `sessionid` eller en informasjonskapsel, men beholder `session.id` når den inneholder økten loggposten eller spannet hører til: den tilfeldige ID-en som [Session Replay](/docs/telemetry/session-replay) arkiverer posten under, og som posten uansett beholder som sin økt. Samtale-ID-en til et AI-kall beholdes på samme måte. Ikke send hemmeligheten til en påloggingsøkt som `session.id`.
- **Session Replays renses også.** Scrub-regler for logger som gjelder for alle tjenester, kjører også over Session Replay-opptak, i tillegg til maskeringen opptakeren gjør i nettleseren. Verdien i et skjemafelt, og det som skrives inn i det, leses under feltets navn, id, autocomplete og type, slik verdien i en loggpost leses under nøkkelen sin: en regel med **Telefonnummer** skjuler et nasjonalt nummer skrevet inn i `<input name="phone">`, og en **Sensitive attributtnøkler**-regel hele verdien i et passordfelt. Et opptak kommer til OneUptime i deler, og navnene til et felt huskes for økten, så det som skrives inn i et felt som én del viste, leses under dem i hver del etter den. Et tall en side sender i en egendefinert hendelse under en nøkkel som betegner typen, som `{"phone": 2012345678}`, skjules også, og det samme gjør et kort sendt som et tall under en hvilken som helst nøkkel.
- **Regler kjører i listens rekkefølge.** Hver regel ser det reglene før den etterlot.
- **Et egendefinert mønster tar tid i forhold til posten.** Det beholder JavaScripts syntaks og svar, lookaheads og lookbehinds medregnet, uansett hvordan det er skrevet. En tilbakereferanse, som `\1`, kan ikke kjøres på den måten: en regel med en slik avvises når du lagrer den, slik et mønster som er for stort til å kjøres også gjør. Hvis det å finne hvert treff ville kreve at en lang verdi ble lest om og om igjen, renser regelen hele verdien. Et prosjekts drop-filtre, scrub-regler og pipelines deler også en arbeidskvote for hver bunt det sender, i forhold til buntens størrelse og nok til at dusinvis av egendefinerte mønstre kan lese hver verdi. Når mønstrene deres trenger mer, renser en egendefinert scrub-regel hele verdien, og et filter som ikke kan besvares, gjelder ikke for posten.

## Se hva et filter forkastet

Listen **Drop-filtre** viser for hvert filter **Forkastet**-telleren og når det sist forkastet noe, **Last Dropped**. **Nothing dropped yet** betyr at det aldri har truffet. Et filters egen side viser det samme under **Aktivitet**, oppdatert innen ett minutt etter en forkasting. Kortet **Filterbetingelser** viser hva det velger, og du kan endre betingelsene der.

## Feilsøking

:::details Et drop-filter forkaster ingenting
**er lik**, **er ikke lik** og **er en av** sammenligner eksakt tekst, inkludert store og små bokstaver. Alvorlighetsgradene heter `Information` og `Warning`, ikke `INFO` eller `WARN`. Kontroller at filteret er aktivert, og vent ett minutt etter en endring.
:::

:::details Logger jeg ventet, mangler
Se på **Forkastet**-telleren og tidspunktet for **Last Dropped** for hvert drop-filter. Slå av **Aktivert** på det du mistenker, og de neste loggene kommer inn igjen.
:::

:::details En egendefinert scrub-regel sier Maskerer ingenting
Mønsteret er tomt, så den renser ingenting. Rediger regelen, og gi den et mønster som treffer minst ett tegn.
:::

:::details En egendefinert scrub-regel sier Skjuler hele verdier
Mønsteret er ikke et gyldig regulært uttrykk eller kan ikke kjøres, for eksempel et med en tilbakereferanse som `\1`. Regelen skjuler da hver verdi den leser, i sin helhet, så ingenting av det den ble laget for å skjule, blir lagret. Rediger regelen og gi den et mønster som kan kjøres, eller slett den. Verdier den allerede har skjult, kan ikke hentes tilbake.
:::

:::details Gamle poster viser fortsatt dataene en ny regel renser
Scrub-regler virker når poster kommer inn. Poster som ble lagret før regelen, beholder det de hadde, til oppbevaringen deres utløper. Se [Dataoppbevaring](/docs/telemetry/data-retention).
:::

## Neste steg

:::cards
- [Loggpipelines](/docs/telemetry/log-pipelines): Tolk og berik loggene du beholder.
- [Loggutforsker](/docs/telemetry/logs-explorer): Søk i det som ble lagret.
- [Sporutforsker](/docs/telemetry/traces-explorer): Følg spansene du beholder.
- [Dataoppbevaring](/docs/telemetry/data-retention): Bestem hvor lenge de oppbevares.
:::
