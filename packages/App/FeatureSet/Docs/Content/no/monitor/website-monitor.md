# Nettsted-monitor

En nettstedsmonitor sjekker at en nettside svarer. Ved hver sjekk ber en sonde om sidens URL, og monitoren går offline og erklærer en hendelse når siden ikke svarer eller svarer med en feil. For å kalle et endepunkt med en metode, hoder eller en brødtekst bruker du heller en [API-monitor](/docs/monitor/api-monitor).

> [!TIP]
> Ny her? Følg guiden først: [Få beskjed når nettstedet eller API-et ditt går ned](/docs/guides/website-down).

:::cards
- [Opprett monitoren](#opprett-en-nettstedsmonitor): Seks trinn i dashbordet.
- [Konfigurasjonsalternativer](#konfigurasjonsalternativer): URL-plassholdere, omdirigeringer, sertifikater, tidsavbrudd og nye forsøk.
- [Overvåkingskriterier](#overvåkingskriterier): Hva som fra start regnes som oppe eller nede.
- [Feilsøking](#feilsøking): Når monitoren og nettleseren din er uenige.
:::

## Slik fungerer det

Ved hver sjekk ber en sonde om URL-en, følger omdirigeringer og registrerer det som kom tilbake: statuskoden, svartiden, hodene og, når et kriterium trenger den, brødteksten. En forespørsel som feiler, får tidsavbrudd, svarer med status `4xx` eller `5xx` eller tar lenger enn 10 sekunder, prøves på nytt, opptil antallet nye forsøk du tillater. Det skjer ikke når monitorens kriterier godtar svaret slik det er. Deretter kjører OneUptime resultatet gjennom monitorens kriterier.

```mermaid title="Én sjekk av et nettsted"
flowchart TB
    subgraph probe["På sonden"]
        direction TB
        request["Be om URL-en"] --> answer{"Raskt svar<br/>under 400?"}
        answer -->|"Nei, forsøk igjen"| request
    end
    answer -->|"Ja, eller ingen forsøk igjen"| criteria{"Kriterier,<br/>fra topp til bunn"}
    criteria -->|"Ingen svar, 4xx eller 5xx"| down["Frakoblet, hendelse erklært"]
    criteria -->|"2xx eller 3xx"| up["I drift"]
```

Når ingen av monitorens kriterier leser svarets brødtekst (et filter **Svartekst** eller **JavaScript-uttrykk**), sender sonden en forespørsel `HEAD` i stedet for en `GET`, og gjentar den som `GET` hvis serveren avviser `HEAD`. Tilgangsloggene på serveren din kan vise begge. Når en server har svart `HEAD` med `405` eller `501`, sender den monitoren `GET` med en gang den neste timen. En monitor der kriteriene bare regner en feilstatus som tilkoblet, som `401` fra en side bak en innlogging, sender alltid `GET`.

Sonden sjekker nettstedets sertifikat slik en nettleser gjør, også om utstederen har tilbakekalt det. Et tilbakekalt sertifikat får sjekken til å mislykkes på samme måte som et utløpt: monitoren blir offline, og feilårsaken sier at sertifikatet ble tilbakekalt. **Tillat selvsignerte sertifikater** slår av disse sjekkene for monitorens eget vertsnavn.

En sonde som har mistet sin egen nettverkstilkobling, rapporterer ikke noe resultat, så den kan ikke merke nettstedet ditt som offline.

## Før du starter

- **En rolle som kan opprette monitorer**: Prosjekteier, Prosjektadministrator, Prosjektmedlem, Monitoradministrator eller Monitormedlem, eller en egendefinert rolle med tillatelsen Create Monitor.
- **En sonde som når nettstedet.** Prosjektets standardsonder velges for hver nye monitor. Står det en brannmur foran nettstedet, tillater du [OneUptime Clouds sonde-IP-adresser](/docs/configuration/ip-addresses). Kontrollene bærer `User-Agent` `OneUptime-Probe/<version>`, så et botfilter kan slippe dem inn på navnet `OneUptime-Probe`. Enhver klient kan sende det navnet, så gå etter adressene der du kjenner dem. Et nettsted på et privat nettverk trenger en [egendefinert sonde](/docs/probe/custom-probe) i det nettverket, som får nå private adresser: se [Tilgang til privat nettverk](/docs/self-hosted/private-network-access).

## Opprett en nettstedsmonitor

:::steps
### Start en ny monitor

Gå til **Monitorer**, og klikk på **Opprett monitor**. Velg **Nettsted** under **Monitortype**.

### Angi URL-en

Angi sidens fullstendige adresse under **Nettsted-URL**, inkludert `https://`, som `https://example.com`.

### Gi den et navn

**Navn** fylles ut fra det du anga, som `example.com`. Behold det, eller angi ditt eget, som `Marketing site`, og klikk så på **Neste**.

### Test den

For å endre omdirigeringer, sertifikater, tidsavbruddet eller nye forsøk åpner du **Flere felt** under **Monitor-mål** (se [Konfigurasjonsalternativer](#konfigurasjonsalternativer)). Klikk på **Test monitor**: testen starter på en sonde som sjekker monitoren. Velg en annen under **Velg sonde** om du vil, og klikk så på **Kjør test**. **Resultat av monitortest** viser hva sonden fikk tilbake. Det sier også hvilket kriterium svaret oppfyller og hva som ville fulgt: statusen, hendelsen eller varselet, og hvem som får beskjed.

### Gå gjennom kriteriene

**Kriterier** starter med [standardkriteriene](#standardkriterier): offline når nettstedet ikke svarer eller svarer med en feil, tilkoblet ved enhver status `2xx` eller `3xx`. Endre dem ved behov, og klikk så på **Neste**.

### Velg sonder og opprett

Behold eller endre **Sonder** og **Overvåkingsintervall** (det starter på **Hvert 5. minutt**), og klikk så på **Opprett monitor**. Monitorens side åpner.
:::

## Konfigurasjonsalternativer

### Nettsted-URL

Siden som skal sjekkes, som fullstendig URL med skjema: `https://example.com`, `https://example.com/pricing` eller `http://example.com:8080/health`. Du kan sette en [monitorhemmelighet](/docs/monitor/monitor-secrets) inn i URL-en som `{{monitorSecrets.NAME}}`, for eksempel et token i spørrestrengen. Feilen fra en mislykket sjekk nevner bare URL-ens skjema, vert og port, som `https://example.com`, så hemmeligheten vises aldri.

### Dynamiske URL-plassholdere

Når et CDN eller en hurtigbuffer-proxy står foran nettstedet, kan en sonde få svar fra hurtigbufferen i stedet for fra serveren din. For å komme forbi hurtigbufferen legger du til en plassholder i URL-en; sonden erstatter den med en ny verdi ved hver sjekk.

| Plassholder | Erstattes med | Eksempelverdi |
| --- | --- | --- |
| `{{timestamp}}` | Gjeldende Unix-tid i sekunder | `1719500000` |
| `{{random}}` | En tilfeldig, unik streng på 32 heksadesimale tegn | `3f2b8c1d9e7a4b6c8d0e1f2a3b4c5d6e` |

En URL med en plassholder:

```text
https://example.com/health?cb={{timestamp}}
```

Hva sonden ber om ved to sjekker med fem minutters mellomrom:

```text
https://example.com/health?cb=1719500000
https://example.com/health?cb=1719500300
```

Bruk `{{random}}` på samme måte: `https://example.com/health?nocache={{random}}`.

### Flere felt

Disse innstillingene er brettet sammen under **Flere felt**, i **Monitor-mål**. Den sammenbrettede overskriften nevner dem og viser hvilke du har endret.

| Felt | Standard | Hva det gjør |
| --- | --- | --- |
| **Ikke følg omdirigeringer** | Av | Vurder det første svaret i stedet for å følge omdirigeringer. Se [nedenfor](#ikke-følg-omdirigeringer). |
| **Tillat selvsignerte sertifikater** | Av | Hopp over valideringen av TLS-sertifikatet for monitorens eget vertsnavn. |
| **Bruk klientsertifikat (mTLS)** | Av | Presenter et klientsertifikat og en privat nøkkel. Se [Klientsertifikat (mTLS)](#klientsertifikat-mtls). |
| **Tidsavbrudd for forespørsel (sekunder)** | `60` | Hvor lenge det ventes på hvert forsøk. Maksimum er 60 sekunder. |
| **Nye forsøk ved feil** | Sondens standard, som regel `3` | Hvor mange ganger et mislykket forsøk gjentas. Maksimum er 3. Se [Nye forsøk og tidsavbrudd](#nye-forsøk-og-tidsavbrudd). |

#### Ikke følg omdirigeringer

Som standard følger sonden omdirigeringer (`301`, `302`, `303`, `307` og `308`), opptil 10 av dem, og vurderer siden den havner på. Slå på **Ikke følg omdirigeringer** for i stedet å vurdere selve omdirigeringssvaret, for eksempel for å sjekke at `http://` omdirigerer til `https://`. [Standardkriteriene](#standardkriterier) regner et omdirigeringssvar som tilkoblet.

**Tillat selvsignerte sertifikater** følger omdirigeringer som blir på monitorens eget vertsnavn. En omdirigering til et annet vertsnavn verifiseres som vanlig.

#### Klientsertifikat (mTLS)

Krever nettstedet gjensidig TLS, slår du på **Bruk klientsertifikat (mTLS)** og fyller ut:

| Felt | Hva du angir |
| --- | --- |
| **Klientsertifikat (PEM)** | Det PEM-kodede klientsertifikatet som presenteres. |
| **Klientens private nøkkel (PEM)** | Den tilhørende PEM-kodede private nøkkelen. |
| **Passordfrase for klientens private nøkkel** | Valgfritt. Passordfrasen, bare hvis den private nøkkelen er kryptert. |

Det tilsvarer curls flagg `--cert` og `--key`:

```bash
curl --cert client.crt --key client.key https://example.com/health
```

For å holde nøkkelen utenfor monitorens innstillinger lagrer du sertifikatet og nøkkelen som [monitorhemmeligheter](/docs/monitor/monitor-secrets) og angir `{{monitorSecrets.NAME}}` i disse feltene. Hemmeligheter fylles inn på serveren, og verdiene deres vises aldri i dashbordet.

Klientsertifikatet presenteres bare så lenge forespørselen blir på opprinnelsen til monitorens URL (samme skjema, vert og port). Etter en omdirigering til en annen opprinnelse fortsetter sonden uten det.

#### Nye forsøk og tidsavbrudd

**Nye forsøk ved feil** teller nye forsøk _etter_ det første forsøket, så `0` kjører sjekken én gang og `2` opptil tre ganger. Står feltet tomt, brukes sondens standard: 3, med mindre sondens `PROBE_MONITOR_RETRY_LIMIT` sier noe annet. Sonden venter ett sekund mellom forsøkene. En sjekk må passe inn i 90 % av overvåkingsintervallet: hvert forsøk får hele **Tidsavbrudd for forespørsel (sekunder)**, eller tiden som er igjen når den er kortere, og et mislykket forsøk prøves bare på nytt når det er tid igjen til et like langt. En monitor som sjekkes hvert minutt, får med standardverdien på 60 sekunder ett forsøk på 54 sekunder når ingenting svarer.

Disse feilene prøves på nytt: tilkoblingsfeil, tidsavbrudd, svar `4xx` og `5xx`, og svar som er tregere enn 10 sekunder. Disse gjør ikke det, fordi et nytt forsøk ikke kan endre dem: en ugyldig eller blokkert URL, mer enn 10 omdirigeringer og et svar større enn 512 KiB. Det gjør heller ikke en status `4xx` eller `5xx` som kriteriene dine regner som tilkoblet, som `401` fra en side bak en innlogging eller `404` fra en adresse som skal forbli borte. Et svar som er tregere enn 10 sekunder, prøves bare på nytt når et kriterium leser svartiden.

## Overvåkingskriterier

Kriterier avgjør når nettstedet regnes som tilkoblet, redusert eller offline, og om det erklærer en hendelse eller oppretter et varsel. Hvert kriterium sjekker ett eller flere filtre:

| Filter | Betingelser | Hva det sjekker |
| --- | --- | --- |
| **Er tilkoblet** | **Sann**, **Usann** | Om nettstedet svarte i det hele tatt, uansett statuskode. |
| **Statuskode for svar** | **Lik**, **Ikke lik**, **Større enn**, **Mindre enn**, **Større enn eller lik**, **Mindre enn eller lik** | HTTP-statuskoden. |
| **Svartid (i ms)** | **Større enn**, **Mindre enn**, **Større enn eller lik**, **Mindre enn eller lik** | Hvor lang tid forespørselen tok, omdirigeringer medregnet. |
| **Svartekst** | **Inneholder**, **Inneholder ikke** | Tekst i svarets brødtekst. Det skilles mellom store og små bokstaver. |
| **Svarhode** | **Inneholder**, **Inneholder ikke** | Om svaret har et hode med dette navnet. Angi navnet med små bokstaver, som `x-cache`. |
| **Verdi for svarhode** | **Inneholder**, **Inneholder ikke** | Om et hode har nøyaktig denne verdien, sammenlignet med små bokstaver, som `no-store`. |
| **JavaScript-uttrykk** | **Evalueres til sann** | Et uttrykk over svaret. Se [JavaScript-uttrykk](/docs/monitor/javascript-expression). |
| **Er tidsavbrudd for forespørsel** | **Sann**, **Usann** | Om forespørselen fikk tidsavbrudd ved hvert forsøk. |

**Legg til kriterier** legger til et kriterium som allerede har navn etter filteret sitt, for eksempel _Response Time (in ms) is above 3000_. Navnet endres med filtrene til du skriver inn ditt eget. En beskrivelse er valgfri: for å legge til en åpner du kriteriets **Innstillinger**.

Med to eller flere filtre avgjør **Samsvarsbetingelse** om **Alle** må samsvare, eller om **Hvilken som helst** av dem holder. Et kriteriums **Handlinger** avgjør hva det gjør: endrer monitorstatusen, oppretter et varsel, erklærer en hendelse, eller flere av disse.

### Standardkriterier

En ny nettstedsmonitor starter med to kriterier, så den fungerer uten at du endrer noe:

- **Offline** — nettstedet svarer ikke, eller svarer med en statuskode på `400` eller høyere (eller under `200`). Monitoren merkes som **Offline**, og en hendelse opprettes. Hendelsen løser seg selv når nettstedet er tilbake.
- **Oppe** — nettstedet svarer med en hvilken som helst statuskode `2xx` eller `3xx`, som `200`, `204` eller `301`. Monitoren merkes som **I drift**.

I listen over kriterier har de navn etter monitoren: "Sjekk om _monitornavn_ er offline" og "Sjekk om _monitornavn_ er tilkoblet".

En side som svarer `204 No Content`, eller en omdirigering du følger med **Ikke følg omdirigeringer** slått på, regnes altså som oppe. Hvis bare én statuskode betyr frisk for deg, endrer du begge kriteriene på monitorens side **Konfigurasjon → Kriterier**: for eksempel **Statuskode for svar** / **Lik** / `200` i det tilkoblede kriteriet og **Ikke lik** / `200` i det offline, i stedet for de to statuskodefiltrene hvert av dem har.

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
| Merk nettstedet som redusert når det er tregt | **Svartid (i ms)** | **Større enn** | `3000` |
| Fang en feilside som leveres med `200` | **Svartekst** | **Inneholder ikke** | `Welcome` |
| Sjekk at et CDN-hode finnes | **Svarhode** | **Inneholder** | `x-cache` |
| Godta bare `200` som frisk | **Statuskode for svar** | **Lik** | `200` |

For å komme gjennom en omstart slår du på **Evaluer disse kriteriene over en tidsperiode** for filteret på svarteksten og velger **Alle verdier** over 15 minutter.

## Feilsøking

:::details Monitoren er offline, men nettstedet lastes i nettleseren min
Sonden fikk et annet svar enn nettleseren din. Hendelsens rotårsak og **Overvåkingslogger** på monitoren viser hva sonden så. Vanlige årsaker:

- En brannmur eller et botfilter blokkerer sondene. Tillat [OneUptime Clouds sonde-IP-adresser](/docs/configuration/ip-addresses). Et botfilter kan også slippe kontrollene inn på den `User-Agent` de bærer, `OneUptime-Probe/<version>`.
- Nettstedet kan bare nås på nettverket ditt. Bruk en [egendefinert sonde](/docs/probe/custom-probe) inne i det.
- Sertifikatet er selvsignert eller fra en privat sertifikatutsteder. Slå på **Tillat selvsignerte sertifikater**, eller overvåk sertifikatet for seg med en [SSL-sertifikatmonitor](/docs/monitor/ssl-certificate-monitor).
:::

:::details Sjekken feiler med "Remote response exceeded the allowed size."
Sonden leser høyst 512 KiB av et svar, og denne siden er større. Pek monitoren mot en mindre side, som et helseendepunkt, eller fjern filtrene **Svartekst** og **JavaScript-uttrykk**, så sonden bare trenger hodene.
:::

:::details Sjekken feiler med "Monitor target exceeded 10 redirects."
URL-en omdirigerer mer enn 10 ganger, som regel i en løkke. Åpne URL-en med `curl -IL` for å se kjeden, og pek monitoren mot siden kjeden skal ende på.
:::

:::details Sjekken feiler med en melding om en privat nettverksadresse
URL-en slås opp til en privat adresse, og sonden som kjørte sjekken, får ikke nå private adresser. På en selvhostet sonde slår du det på med `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS`: se [Tilgang til privat nettverk](/docs/self-hosted/private-network-access).
:::

## Neste steg

:::cards
- [API-monitor](/docs/monitor/api-monitor): Kall et endepunkt med en metode, hoder og en brødtekst.
- [SSL-sertifikat-monitor](/docs/monitor/ssl-certificate-monitor): Få beskjed før nettstedets sertifikat utløper.
- [Monitorhemmeligheter](/docs/monitor/monitor-secrets): Hold tokener og nøkler utenfor monitorinnstillingene.
- [Hendelser](/docs/incidents/index): Hva som skjer etter at monitoren har erklært en.
:::
