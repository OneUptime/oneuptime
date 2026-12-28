# API-monitor

En API-monitor kaller et HTTP-endepunkt etter en tidsplan, med metoden, hodene og brødteksten du velger, og sjekker det som kommer tilbake: statuskoden, svartiden, hodene og brødteksten. Bruk den for REST-, JSON- og GraphQL-endepunkter, helsesjekker og alle kall brukerne dine er avhengige av.

> [!TIP]
> Ny her? Følg guiden først: [Få beskjed når nettstedet eller API-et ditt går ned](/docs/guides/website-down).

:::cards
- [Opprett monitoren](#opprett-en-api-monitor): Seks trinn i dashbordet.
- [Konfigurasjonsalternativer](#konfigurasjonsalternativer): Metode, hoder, brødtekst, omdirigeringer, sertifikater, tidsavbrudd og nye forsøk.
- [Overvåkingskriterier](#overvåkingskriterier): Hva som fra start regnes som oppe eller nede.
- [Feilsøking](#feilsøking): Når en sjekk feiler som burde ha bestått.
:::

## Slik fungerer det

Ved hver sjekk sender en sonde forespørselen, følger omdirigeringer og registrerer statuskoden, svartiden, hodene og brødteksten. En forespørsel som feiler, får tidsavbrudd, svarer med status `4xx` eller `5xx` eller tar lenger enn 10 sekunder, prøves på nytt, opptil antallet nye forsøk du tillater. Det skjer ikke når monitorens kriterier godtar svaret slik det er. Deretter kjører OneUptime resultatet gjennom monitorens kriterier.

```mermaid title="Én sjekk av et API"
sequenceDiagram
    participant P as Sonde
    participant A as Ditt API
    participant O as OneUptime
    P->>A: Forespørsel med din metode,<br/>dine hoder og din brødtekst
    A-->>P: Statuskode, hoder og brødtekst
    Note over P: Prøver på nytt ved en<br/>feil, en 4xx eller 5xx<br/>eller et svar tregere enn 10 s
    P->>O: Resultatet av sjekken
    O->>O: Sjekk kriteriene<br/>fra topp til bunn
```

Sonden sjekker API-ets sertifikat slik en nettleser gjør, også om utstederen har tilbakekalt det. Et tilbakekalt sertifikat får sjekken til å mislykkes på samme måte som et utløpt: monitoren blir offline, og feilårsaken sier at sertifikatet ble tilbakekalt. **Tillat selvsignerte sertifikater** slår av disse sjekkene for monitorens eget vertsnavn.

En sonde som har mistet sin egen nettverkstilkobling, rapporterer ikke noe resultat, så den kan ikke merke API-et ditt som offline.

## Før du starter

- **En rolle som kan opprette monitorer**: Prosjekteier, Prosjektadministrator, Prosjektmedlem, Monitoradministrator eller Monitormedlem, eller en egendefinert rolle med tillatelsen Create Monitor.
- **En sonde som når API-et.** Prosjektets standardsonder velges for hver nye monitor. Står det en brannmur foran API-et, tillater du [OneUptime Clouds sonde-IP-adresser](/docs/configuration/ip-addresses). Kontrollene bærer `User-Agent` `OneUptime-Probe/<version>`, med mindre monitoren setter sin egen, så et botfilter kan slippe dem inn på navnet `OneUptime-Probe`. Enhver klient kan sende det navnet, så gå etter adressene der du kjenner dem. Et API på et privat nettverk trenger en [egendefinert sonde](/docs/probe/custom-probe) i det nettverket, som får nå private adresser: se [Tilgang til privat nettverk](/docs/self-hosted/private-network-access).
- **Påloggingsdata som overvåkingshemmeligheter.** Trenger API-et en nøkkel eller et token, lagrer du det først som en [monitorhemmelighet](/docs/monitor/monitor-secrets), så monitoren bare har en referanse til den.

## Opprett en API-monitor

:::steps
### Start en ny monitor

Gå til **Monitorer**, og klikk på **Opprett monitor**. Velg **API** under **Monitortype**.

### Angi forespørselen

Angi endepunktets fullstendige URL under **API-URL**, som `https://api.example.com/health`.

### Gi den et navn

**Navn** fylles ut fra det du anga, som `api.example.com/health`. Behold det, eller angi ditt eget, som `Orders API`, og klikk så på **Neste**.

### Test den

Velg **API-forespørselstype** under **Monitor-mål** (**GET** med mindre du endrer den). For å legge til hoder eller en brødtekst åpner du **Flere felt** og fyller ut **Forespørselshoder** og **Forespørselstekst**. Klikk på **Test monitor**: testen starter på en sonde som sjekker monitoren. Velg en annen under **Velg sonde** om du vil, og klikk så på **Kjør test**. **Resultat av monitortest** viser hva API-et svarte. Det sier også hvilket kriterium svaret oppfyller og hva som ville fulgt: statusen, hendelsen eller varselet, og hvem som får beskjed.

### Gå gjennom kriteriene

**Kriterier** starter med [standardkriteriene](#standardkriterier): offline når API-et ikke svarer eller svarer med en feil, tilkoblet ved enhver status `2xx` eller `3xx`. For også å sjekke hva API-et returnerer, legger du til et filter og klikker så på **Neste**.

### Velg sonder og opprett

Behold eller endre **Sonder** og **Overvåkingsintervall** (det starter på **Hvert 5. minutt**), og klikk så på **Opprett monitor**. Monitorens side åpner.
:::

## Konfigurasjonsalternativer

### API-URL

Endepunktet som skal kalles, som fullstendig URL med skjema, som `https://api.example.com/v1/health`. Du kan sette en [monitorhemmelighet](/docs/monitor/monitor-secrets) inn i URL-en som `{{monitorSecrets.NAME}}`. Feilen fra en mislykket sjekk nevner bare URL-ens skjema, vert og port, som `https://api.example.com`, så hemmeligheten vises aldri.

### Dynamiske URL-plassholdere

Når et CDN eller en hurtigbuffer-proxy står foran API-et, kan en sonde få svar fra hurtigbufferen i stedet for fra serveren din. For å komme forbi hurtigbufferen legger du til en plassholder i URL-en; sonden erstatter den med en ny verdi ved hver sjekk.

| Plassholder | Erstattes med | Eksempelverdi |
| --- | --- | --- |
| `{{timestamp}}` | Gjeldende Unix-tid i sekunder | `1719500000` |
| `{{random}}` | En tilfeldig, unik streng på 32 heksadesimale tegn | `3f2b8c1d9e7a4b6c8d0e1f2a3b4c5d6e` |

En URL med en plassholder:

```text
https://api.example.com/health?cb={{timestamp}}
```

Hva sonden ber om ved to sjekker med fem minutters mellomrom:

```text
https://api.example.com/health?cb=1719500000
https://api.example.com/health?cb=1719500300
```

Bruk `{{random}}` på samme måte: `https://api.example.com/health?nocache={{random}}`.

### API-forespørselstype

HTTP-metoden som sendes. **GET** er standard; de andre er **POST**, **PUT**, **PATCH**, **DELETE** og **HEAD**. Får en forespørsel **HEAD** svar med status `4xx` eller `5xx`, gjentar sonden den som `GET`. Når en server har svart `HEAD` med `405` eller `501`, sender den monitoren `GET` med en gang den neste timen.

### Flere felt

Disse innstillingene er brettet sammen under **Flere felt**. Den sammenbrettede overskriften nevner dem og viser hvilke du har endret.

| Felt | Standard | Hva det gjør |
| --- | --- | --- |
| **Forespørselshoder** | Ingen | Hoder som sendes, som par av navn og verdi. Klikk på **Legg til Forespørselshode** for hvert av dem. |
| **Format for forespørselstekst** | **JSON** | Hvordan brødteksten leses. **JSON** tar en hvilken som helst JSON-verdi, for eksempel et objekt, en matrise, en streng eller et tall. **Tekst** tar alt annet, for eksempel XML til et SOAP-endepunkt, ren tekst eller skjemafelt skrevet som `a=1&b=2`, og leses aldri som JSON. |
| **Forespørselstekst** | Ingen | Brødteksten som sendes, som regel med **POST**, **PUT** eller **PATCH**. Den sendes nøyaktig slik du skriver den: i formatet **JSON** som `application/json`, i formatet **Tekst** som `text/plain`, med mindre du angir en `Content-Type` under **Forespørselshoder**. Med `application/x-www-form-urlencoded` eller `multipart/form-data` sendes et objekt i formatet **JSON** som skjemafelt. |
| **Ikke følg omdirigeringer** | Av | Vurder det første svaret i stedet for å følge omdirigeringer. Se [nedenfor](#ikke-følg-omdirigeringer). |
| **Tillat selvsignerte sertifikater** | Av | Hopp over valideringen av TLS-sertifikatet for monitorens eget vertsnavn. |
| **Bruk klientsertifikat (mTLS)** | Av | Presenter et klientsertifikat og en privat nøkkel. Se [Klientsertifikat (mTLS)](#klientsertifikat-mtls). |
| **Tidsavbrudd for forespørsel (sekunder)** | `60` | Hvor lenge det ventes på hvert forsøk. Maksimum er 60 sekunder. |
| **Nye forsøk ved feil** | Sondens standard, som regel `3` | Hvor mange ganger et mislykket forsøk gjentas. Maksimum er 3. Se [Nye forsøk og tidsavbrudd](#nye-forsøk-og-tidsavbrudd). |

Forespørselshoder og forespørselens brødtekst kan bruke [monitorhemmeligheter](/docs/monitor/monitor-secrets), for eksempel et hode `Authorization` med verdien `Bearer {{monitorSecrets.ApiKey}}`. I en brødtekst i formatet **JSON** blir en hemmelighet i anførselstegn, som i `{"password": "{{monitorSecrets.Password}}"}`, escapet for strengen sin, så en verdi med en `"`, en `\` eller et linjeskift forblir én streng. En hemmelighet utenfor anførselstegn, som i `[{{monitorSecrets.Ids}}]`, settes inn slik den er, og det gjør også hver hemmelighet i en brødtekst i formatet **Tekst**.

#### Ikke følg omdirigeringer

Som standard følger sonden omdirigeringer (`301`, `302`, `303`, `307` og `308`), opptil 10 av dem, og vurderer svaret den havner på. Slå på **Ikke følg omdirigeringer** for i stedet å vurdere selve omdirigeringssvaret. [Standardkriteriene](#standardkriterier) regner et omdirigeringssvar som tilkoblet.

Når den følger en omdirigering:

- En `303`, eller en `301` eller `302` som svar på en `POST`, gjør forespørselen om til en `GET` uten brødtekst, slik nettlesere gjør.
- Forespørselshodene dine går bare til URL-ens egen opprinnelse (samme skjema, vert og port). En omdirigering til en annen opprinnelse sendes uten dem.
- En omdirigering til en annen opprinnelse får sjekken til å feile hvis forespørselen fortsatt har en brødtekst eller en annen metode enn `GET` eller `HEAD`.
- **Tillat selvsignerte sertifikater** følger omdirigeringer som blir på monitorens eget vertsnavn. En omdirigering til et annet vertsnavn verifiseres som vanlig.

#### Klientsertifikat (mTLS)

Krever API-et gjensidig TLS, slår du på **Bruk klientsertifikat (mTLS)** og fyller ut:

| Felt | Hva du angir |
| --- | --- |
| **Klientsertifikat (PEM)** | Det PEM-kodede klientsertifikatet som presenteres. |
| **Klientens private nøkkel (PEM)** | Den tilhørende PEM-kodede private nøkkelen. |
| **Passordfrase for klientens private nøkkel** | Valgfritt. Passordfrasen, bare hvis den private nøkkelen er kryptert. |

Det tilsvarer curls flagg `--cert` og `--key`:

```bash
curl --cert client.crt --key client.key https://api.example.com/health
```

For å holde nøkkelen utenfor monitorens innstillinger lagrer du sertifikatet og nøkkelen som [monitorhemmeligheter](/docs/monitor/monitor-secrets) og angir `{{monitorSecrets.NAME}}` i disse feltene. Hemmeligheter fylles inn på serveren, og verdiene deres vises aldri i dashbordet.

Klientsertifikatet presenteres bare så lenge forespørselen blir på URL-ens opprinnelse. Etter en omdirigering til en annen opprinnelse fortsetter sonden uten det.

#### Nye forsøk og tidsavbrudd

**Nye forsøk ved feil** teller nye forsøk _etter_ det første forsøket, så `0` kjører sjekken én gang og `2` opptil tre ganger. Står feltet tomt, brukes sondens standard: 3, med mindre sondens `PROBE_MONITOR_RETRY_LIMIT` sier noe annet. Sonden venter ett sekund mellom forsøkene. En sjekk må passe inn i 90 % av overvåkingsintervallet: hvert forsøk får hele **Tidsavbrudd for forespørsel (sekunder)**, eller tiden som er igjen når den er kortere, og et mislykket forsøk prøves bare på nytt når det er tid igjen til et like langt. En monitor som sjekkes hvert minutt, får med standardverdien på 60 sekunder ett forsøk på 54 sekunder når ingenting svarer.

Disse feilene prøves på nytt: tilkoblingsfeil, tidsavbrudd, svar `4xx` og `5xx`, og svar som er tregere enn 10 sekunder. Disse gjør ikke det, fordi et nytt forsøk ikke kan endre dem: en ugyldig eller blokkert URL, mer enn 10 omdirigeringer og et svar større enn 512 KiB. Det gjør heller ikke en status `4xx` eller `5xx` som kriteriene dine regner som tilkoblet, som `401` fra en side bak en innlogging eller `404` fra en adresse som skal forbli borte. Et svar som er tregere enn 10 sekunder, prøves bare på nytt når et kriterium leser svartiden.

## Overvåkingskriterier

Kriterier avgjør når API-et regnes som tilkoblet, redusert eller offline, og om det erklærer en hendelse eller oppretter et varsel. Hvert kriterium sjekker ett eller flere filtre:

| Filter | Betingelser | Hva det sjekker |
| --- | --- | --- |
| **Er tilkoblet** | **Sann**, **Usann** | Om API-et svarte i det hele tatt, uansett statuskode. |
| **Statuskode for svar** | **Lik**, **Ikke lik**, **Større enn**, **Mindre enn**, **Større enn eller lik**, **Mindre enn eller lik** | HTTP-statuskoden. |
| **Svartid (i ms)** | **Større enn**, **Mindre enn**, **Større enn eller lik**, **Mindre enn eller lik** | Hvor lang tid forespørselen tok, omdirigeringer medregnet. |
| **Svartekst** | **Inneholder**, **Inneholder ikke** | Tekst i svarets brødtekst. Det skilles mellom store og små bokstaver. |
| **Svarhode** | **Inneholder**, **Inneholder ikke** | Om svaret har et hode med dette navnet. Angi navnet med små bokstaver, som `x-request-id`. |
| **Verdi for svarhode** | **Inneholder**, **Inneholder ikke** | Om et hode har nøyaktig denne verdien, sammenlignet med små bokstaver, som `application/json`. |
| **JavaScript-uttrykk** | **Evalueres til sann** | Et uttrykk over svaret. Se [JavaScript-uttrykk](/docs/monitor/javascript-expression). |
| **Er tidsavbrudd for forespørsel** | **Sann**, **Usann** | Om forespørselen fikk tidsavbrudd ved hvert forsøk. |

Et JSON-svar sjekkes i sin kompakte form, uten mellomrom mellom nøkler og verdier. For å finne `"status": "ok"` med **Svartekst** angir du `"status":"ok"`.

**Legg til kriterier** legger til et kriterium som allerede har navn etter filteret sitt, for eksempel _Response Time (in ms) is above 3000_. Navnet endres med filtrene til du skriver inn ditt eget. En beskrivelse er valgfri: for å legge til en åpner du kriteriets **Innstillinger**.

Med to eller flere filtre avgjør **Samsvarsbetingelse** om **Alle** må samsvare, eller om **Hvilken som helst** av dem holder. Et kriteriums **Handlinger** avgjør hva det gjør: endrer monitorstatusen, oppretter et varsel, erklærer en hendelse, eller flere av disse.

### Standardkriterier

En ny API-monitor starter med to kriterier, så den fungerer uten at du endrer noe:

- **Offline** — API-et svarer ikke, eller svarer med en statuskode på `400` eller høyere (eller under `200`). Monitoren merkes som **Offline**, og en hendelse opprettes. Hendelsen løser seg selv når API-et er tilbake.
- **Oppe** — API-et svarer med en hvilken som helst statuskode `2xx` eller `3xx`, som `200`, `201`, `202` eller `204`. Monitoren merkes som **I drift**.

I listen over kriterier har de navn etter monitoren: "Sjekk om _monitornavn_ er offline" og "Sjekk om _monitornavn_ er tilkoblet".

Et endepunkt som svarer `201 Created` eller `204 No Content`, regnes altså som oppe. Hvis bare én statuskode betyr frisk for deg, endrer du begge kriteriene på monitorens side **Konfigurasjon → Kriterier**: for eksempel **Statuskode for svar** / **Lik** / `200` i det tilkoblede kriteriet og **Ikke lik** / `200` i det offline, i stedet for de to statuskodefiltrene hvert av dem har. For også å sjekke hva API-et returnerer, legger du til et filter **Svartekst** eller **JavaScript-uttrykk** i det offline kriteriet.

Kriterier sjekkes fra topp til bunn, og det første som samsvarer, avgjør hva som skjer.

Når ingen samsvarer, faller monitoren tilbake til standardstatusen sin: **I drift**, med mindre du velger en annen under **Flere felt** under kriteriene. Den sammenbrettede overskriften på **Flere felt** viser hvilken status det er.

Monitorer som ble opprettet før OneUptime endret disse standardene, beholder kriteriene de ble opprettet med, og regner bare `200` som tilkoblet. Monitorer som opprettes via API-et eller Terraform, bruker kriteriene du sender.

### Evaluering over en tidsperiode

**Evaluer disse kriteriene over en tidsperiode** er en avkrysningsboks under et filter, som tilbys for **Er tilkoblet**, **Statuskode for svar**, **Svartid (i ms)**, **Svartekst**, **Svarhode**, **Verdi for svarhode**, **JavaScript-uttrykk** og **Er tidsavbrudd for forespørsel**. Slå den på for å vurdere et vindu av tidligere sjekker i stedet for bare den siste: velg en aggregering under **Evaluer** og et vindu fra 2 minutter til 24 timer under **For de siste**.

| Aggregering | Samsvarer når |
| --- | --- |
| **Gjennomsnitt**, **Sum**, **Maksimumsverdi**, **Minimumsverdi**, **Persentil** | Den verdien over vinduet oppfyller betingelsen, for eksempel p95-responstiden. Bare numeriske filtre. |
| **Alle verdier** | Hver sjekk i vinduet oppfyller betingelsen. |
| **Minst én verdi** | Minst én sjekk i vinduet oppfyller betingelsen. |
| **Antall**, **Prosentandel**, **Statusskifter** | Hvor mange sjekker som oppfylte betingelsen, andelen deres, eller hvor ofte de skiftet mellom å oppfylle den og ikke, sammenlignes med tallet som er satt under. |
| **Forrige sjekk** | Denne sjekken sammenlignet med sondens forrige sjekk, slik det er satt under **Endring fra forrige sjekk**: for eksempel en svartid som ligger mer enn 50 % over den. Et filter som er sant eller usant, slår til ved sjekken som begynte å oppfylle betingelsen. |

**Alle verdier** samsvarer først når vinduet faktisk er dekket av data. En monitor som nettopp er opprettet, eller en der sjekkene sluttet å bli registrert, har ikke nok historikk til å si noe om de siste N minuttene, så kriteriet venter i stedet for å samsvare på den ene målingen det har. **Minst én verdi** er innstillingen for "si fra med en gang én enkelt sjekk overskrider grensen" og utløses fortsatt umiddelbart.

En body, en header, en headerverdi eller et uttrykk er ikke et tall OneUptime registrerer. For disse filtrene og for **Er tidsavbrudd for forespørsel** registrerer OneUptime derfor om filteret slo til ved hver sjekk, og vurderer vinduet ut fra den registreringen med **Alle verdier** eller **Minst én verdi**. Eller OneUptime teller den med **Antall**, **Prosentandel** eller **Statusskifter**. Slik kommer en monitor seg gjennom en omstart. En app som starter, kan svare `200` med en midlertidig side som `Application starting...`; med **Alle verdier** setter et filter **Svartekst** som ser etter appens tittel, monitoren offline først når den midlertidige siden har vart hele vinduet. Med **Forrige sjekk** slår filteret til ved sjekken der det begynte å slå til.

Gjør vinduet lengre enn overvåkingsintervallet, slik at det rommer flere sjekker: en monitor som sjekkes hvert 5. minutt, har bare én sjekk i et vindu på 5 minutter.

**Hvis ingen data** avgjør hva som skjer så lenge vinduet ikke kan underbygge kriteriet:

| Alternativ | Hva som skjer | Bruk det til |
| --- | --- | --- |
| **Ignore** (standard) | Kriteriet samsvarer ikke. | Vanlige terskelvarsler. |
| **Utløser** | De manglende dataene regnes som problemet. | Sjekker der stillhet i seg selv er en feil. |
| **Treat As Zero** | Vinduet sammenlignes som én enkelt null. | Tellere der ingen hendelser virkelig betyr null. |

### Eksempelkriterier

| Mål | Filter | Betingelse | Verdi |
| --- | --- | --- | --- |
| Merk API-et som redusert når det er tregt | **Svartid (i ms)** | **Større enn** | `1000` |
| Offline når helsesjekken melder et problem | **Svartekst** | **Inneholder ikke** | `"status":"ok"` |
| Det samme, lest fra den tolkede JSON-en | **JavaScript-uttrykk** | **Evalueres til sann** | `"{{responseBody.status}}" !== "ok"` |
| Godta bare `201` fra en `POST` | **Statuskode for svar** | **Lik** | `201` |

For å komme gjennom en omstart slår du på **Evaluer disse kriteriene over en tidsperiode** for filteret på svarteksten og velger **Alle verdier** over 15 minutter.

## Feilsøking

:::details API-et svarer på forespørslene mine, men monitoren er offline
Sonden fikk et annet svar enn deg. Hendelsens rotårsak og **Overvåkingslogger** på monitoren viser hva sonden så. Sjekk at sonden sender det API-et forventer: metoden, hodet `Authorization`, brødteksten. En brannmur eller en hastighetsbegrenser foran API-et kan også blokkere sondene: tillat [OneUptime Clouds sonde-IP-adresser](/docs/configuration/ip-addresses). Et botfilter kan også slippe kontrollene inn på den `User-Agent` de bærer, `OneUptime-Probe/<version>`.
:::

:::details Monitoren sender `{{monitorSecrets.NAME}}` bokstavelig
Monitoren får ikke bruke hemmeligheten, eller navnet stemmer ikke. Se [Monitorhemmeligheter](/docs/monitor/monitor-secrets) for hvem som får bruke en hemmelighet.
:::

:::details Sjekken feiler med "unsafe cross-origin redirect"
API-et omdirigerte en forespørsel med en brødtekst, eller med en annen metode enn `GET` eller `HEAD`, til en annen opprinnelse, og sonden videresender ikke slike. Pek monitoren mot URL-en API-et omdirigerer til, eller slå på **Ikke følg omdirigeringer** og sjekk selve omdirigeringen.
:::

:::details Sjekken feiler med "Remote response exceeded the allowed size."
Sonden leser høyst 512 KiB av et svar, og dette er større. Kall et endepunkt som returnerer mindre, for eksempel med en mindre sidestørrelse.
:::

:::details Sjekken feiler med "Forespørselsteksten er ikke gyldig JSON, så forespørselen ble ikke sendt."
Brødteksten er ikke JSON når [monitorhemmelighetene](/docs/monitor/monitor-secrets) er satt inn, så sonden sendte ikke forespørselen. Rett brødteksten under **Flere felt**, eller verdien av en hemmelighet utenfor anførselstegn i den, som settes inn slik den er. For å sende en brødtekst som ikke er JSON, for eksempel XML eller skjemafelt, setter du **Format for forespørselstekst** til **Tekst**.
:::

:::details Sjekken sier at sonden er for gammel til å sende brødteksten
Monitorens brødtekst er en JSON-matrise, én enkelt verdi eller **Tekst**, og den egendefinerte sonden som sjekker den, kjører en eldre utgivelse, som bare sender et JSON-objekt, så sjekken ble ikke kjørt på den. Monitorens skjema og sondens side navngir en slik sonde. [Oppdater sonden](/docs/probe/custom-probe#oppdater-en-sonde) til den nyeste utgivelsen, eller sjekk monitoren fra en annen sonde.
:::

## Neste steg

:::cards
- [JavaScript-uttrykk](/docs/monitor/javascript-expression): Sjekk felt dypt inne i et JSON-svar.
- [Monitorhemmeligheter](/docs/monitor/monitor-secrets): Hold API-nøkler og tokener utenfor monitorinnstillingene.
- [Nettsted-monitor](/docs/monitor/website-monitor): Sjekk en nettside i stedet for et endepunkt.
- [Hendelse- og varslingsmaler](/docs/monitor/incident-alert-templating): Sett detaljer fra svaret inn i titlene på hendelser og varsler.
:::
