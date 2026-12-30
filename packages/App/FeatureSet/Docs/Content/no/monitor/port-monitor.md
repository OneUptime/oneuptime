# Port-monitor

En port-monitor sjekker at en vert godtar TCP-tilkoblinger på en port, og måler hvor lang tid tilkoblingen tar. Bruk den for tjenester som ikke snakker HTTP, eller der du ikke vil sjekke HTTP: databaser, e-postservere, SSH, meldingsmeglere og lignende.

:::cards
- [Opprett monitoren](#opprett-en-port-monitor): Seks trinn i dashbordet.
- [Tilkoblingstider](#tilkoblingstider): Hva DNS-, TCP- og totaltidene måler.
- [Overvåkingskriterier](#overvåkingskriterier): Tilgjengelighet og tilkoblingstider.
- [Feilsøking](#feilsøking): Når tjenesten kjører, men monitoren sier offline.
:::

## Slik fungerer det

Ved hver sjekk slår en sonde opp vertsnavnet, hvis du har oppgitt et, og åpner en TCP-tilkobling til porten. Porten er tilkoblet så snart tilkoblingen godtas; sonden lukker den da uten å sende noe. En tilkobling som avvises eller får tidsavbrudd, prøves på nytt, opptil antallet nye forsøk du tillater. Deretter kjører OneUptime resultatet gjennom monitorens kriterier.

```mermaid title="Hva en portsjekk måler"
sequenceDiagram
    participant P as Sonde
    participant D as DNS
    participant H as Vert
    P->>D: Slå opp vertsnavnet
    D-->>P: Adresser
    P->>H: Åpne en TCP-tilkobling til porten
    H-->>P: Tilkobling godtatt
    Note over P,H: Total tilkoblingstid er oppslaget pluss tilkoblingen
```

Sonden åpner bare TCP-tilkoblinger: en tjeneste som bare lytter på UDP, som en SNMP-agent, kan ikke sjekkes med en port-monitor.

En katalogtjener som henger, tar fortsatt imot tilkoblinger. For Active Directory, OpenLDAP og andre kataloger kan monitoren også [kreve et LDAP-svar](#katalogtjenere).

Når en sjekk feiler, sporer sonden også ruten til verten og slår opp navnet, og legger det den fant ved resultatet som **Nettverksbane på feiltidspunktet**, så du kan se hvor ruten brøt sammen. En sonde som har mistet sin egen nettverkstilkobling, rapporterer ikke noe resultat, så den kan ikke merke tjenesten din som offline.

## Før du starter

- **En rolle som kan opprette monitorer**: Prosjekteier, Prosjektadministrator, Prosjektmedlem, Monitoradministrator eller Monitormedlem, eller en egendefinert rolle med tillatelsen Create Monitor.
- **En sonde som når porten.** Prosjektets standardsonder velges for hver nye monitor. Står det en brannmur foran tjenesten, tillater du [OneUptime Clouds sonde-IP-adresser](/docs/configuration/ip-addresses) å koble til porten. En tjeneste på et privat nettverk, som en database, trenger en [egendefinert sonde](/docs/probe/custom-probe) i det nettverket.

## Opprett en port-monitor

:::steps
### Start en ny monitor

Gå til **Monitorer**, og klikk på **Opprett monitor**. Velg **Port** under **Monitortype**.

### Angi verten og porten

Angi under **Vertsnavn eller IP-adresse** verten porten ligger på, som `db.example.com` eller `10.0.0.12`. Angi portnummeret under **Port**, som `5432`.

### Gi den et navn

**Navn** fylles ut fra det du anga, som `db.example.com:5432`. Behold det, eller angi ditt eget, som `Orders database`, og klikk så på **Neste**.

### Test den

Klikk på **Test monitor**: testen starter på en sonde som sjekker monitoren. Velg en annen under **Velg sonde** om du vil, og klikk så på **Kjør test**. **Resultat av monitortest** viser om tilkoblingen åpnet seg, og hvor lang tid hver del tok. Det sier også hvilket kriterium svaret oppfyller og hva som ville fulgt: statusen, hendelsen eller varselet, og hvem som får beskjed.

### Gå gjennom kriteriene

**Kriterier** starter med [standardkriteriene](#standardkriterier): offline når porten ikke godtar en tilkobling, tilkoblet når den gjør det. Endre dem ved behov, og klikk så på **Neste**.

### Velg sonder og opprett

Behold eller endre **Sonder** og **Overvåkingsintervall** (det starter på **Hvert 5. minutt**), og klikk så på **Opprett monitor**. Monitorens side åpner.
:::

## Konfigurasjonsalternativer

| Felt | Standard | Hva du angir |
| --- | --- | --- |
| **Vertsnavn eller IP-adresse** | Ingen | Verten, som `example.com`, `192.168.1.1` eller `2001:db8::1`. Angi bare verten, uten `http://`. |
| **Port** | Ingen | TCP-porten det kobles til, fra `1` til `65535`. |
| **Krev et LDAP-svar** | Av | Om [katalogen bak porten](#katalogtjenere) må svare. Vises for portene `389`, `636`, `3268` og `3269`. |
| **Tidsavbrudd for forespørsel (sekunder)** (under **Flere felt**) | `60` | Hvor lenge ett forsøk kan ta, DNS-oppslaget og TCP-tilkoblingen sammen. Maksimum er 60 sekunder. |
| **Nye forsøk ved feil** (under **Flere felt**) | Sondens standard, som regel `3` | Hvor mange ganger et mislykket forsøk gjentas. Maksimum er 3. |

**Nye forsøk ved feil** teller nye forsøk _etter_ det første forsøket, så `0` kjører sjekken én gang og `2` opptil tre ganger. Står feltet tomt, brukes sondens standard: 3, med mindre sondens `PROBE_MONITOR_RETRY_LIMIT` sier noe annet. Hver feil prøves på nytt, tidsavbrudd medregnet, med ett sekunds pause mellom forsøkene. En vellykket tilkobling som tok lenger enn 10 sekunder, sjekkes også på nytt.

Vanlige porter:

| Port | Tjeneste |
| --- | --- |
| `22` | SSH |
| `25` | SMTP |
| `80` | HTTP |
| `389` | LDAP |
| `443` | HTTPS |
| `636` | LDAP over TLS |
| `3306` | MySQL |
| `5432` | PostgreSQL |
| `6379` | Redis |
| `27017` | MongoDB |

> [!NOTE]
> Mange vertsleverandører blokkerer utgående SMTP, og bak en slik blokkering ser enhver e-postserver ut til å være nede. Når en sjekk av port `25` på en offentlig adresse får tidsavbrudd på en sonde som ikke kan sende ping, prøver sonden derfor e-postserverne til Google, Microsoft og Apple. Sjekken regnes bare som tilkoblet hvis heller ingen av dem svarer, og sonden ikke har nådd noen offentlig e-postserver siden den startet. For å sjekke port `25` på en e-postserver pålitelig kjører du monitoren på en [egendefinert sonde](/docs/probe/custom-probe) som får koble til den.

## Katalogtjenere

En katalogtjener som henger, tar fortsatt imot tilkoblinger, så porten ser tilkoblet ut mens ingen kan logge på. Med **Krev et LDAP-svar** slått på er porten først tilkoblet når katalogen bak den har svart. Avkrysningsboksen vises under porten for `389` og `636`, og for `3268` og `3269`, portene til den globale katalogen i et Active Directory.

Når porten har godtatt tilkoblingen, spør sonden etter katalogens rotoppføring, noe som ikke krever pålogging. Et avslag teller også som et svar, for eksempel fra en katalog som ikke viser noe før en pålogging. Sjekken feiler når:

- Det ikke kommer noe svar innen **Tidsavbrudd for forespørsel (sekunder)**, som dekker DNS-oppslaget, tilkoblingen og svaret sammen. Da er **Er tidsavbrudd for forespørsel** også sann.
- Serveren lukker tilkoblingen uten å svare, eller sender noe som ikke er LDAP.
- Katalogen svarer at den er for opptatt eller ikke tilgjengelig.

På portene `636` og `3269` spør sonden over TLS 1.2 eller nyere, og på alle andre porter uten TLS. Den kontrollerer ikke sertifikatet: det gjør en [SSL-sertifikatmonitor](/docs/monitor/ssl-certificate-monitor). [Tilkoblingstidene](#tilkoblingstider) omfatter ikke svaret.

En egendefinert sonde som er for gammel til å spørre, lar sjekken feile og sier det: [oppdater den](/docs/probe/custom-probe#oppdater-en-sonde).

## Tilkoblingstider

For et vertsnavn måler sonden sjekken i to faser:

| Fase | Fra | Til |
| --- | --- | --- |
| **DNS-oppslag** | Starten av sjekken | Det første TCP-tilkoblingsforsøket |
| **TCP-tilkobling** | Det første TCP-tilkoblingsforsøket | At tilkoblingen godtas, inkludert tiden brukt på å bytte mellom IPv6- og IPv4-adresser |

**Total tilkoblingstid (DNS + TCP)** går fra starten av sjekken til tilkoblingen godtas. Det er også port-monitorens svartid, så eksisterende kriterier, varsler og diagrammer som bruker svartiden, fortsetter å virke.

Når målet er en IP-adresse, er det ikke noe DNS-oppslag, så den fasen utelates. Sjekkresultater fra før fasetidene fantes, viser bare den totale tilkoblingstiden.

## Overvåkingskriterier

Kriterier avgjør når porten regnes som tilkoblet, redusert eller offline, og om det erklærer en hendelse eller oppretter et varsel. Hvert kriterium sjekker ett eller flere filtre:

| Filter | Betingelser | Hva det sjekker |
| --- | --- | --- |
| **Er tilkoblet** | **Sann**, **Usann** | Om porten godtok en tilkobling, og katalogen bak den svarte hvis monitoren [krever det](#katalogtjenere). |
| **Total Connection Time (DNS + TCP) (in ms)** | **Større enn**, **Mindre enn**, **Større enn eller lik**, **Mindre enn eller lik** | Hele tilkoblingstiden, inkludert DNS-oppslaget for et vertsnavn. |
| **DNS-oppslagstid for port (i ms)** | **Større enn**, **Mindre enn**, **Større enn eller lik**, **Mindre enn eller lik** | DNS-oppslaget før det første TCP-forsøket. Det har ingen verdi når målet er en IP-adresse. |
| **TCP-tilkoblingstid for port (i ms)** | **Større enn**, **Mindre enn**, **Større enn eller lik**, **Mindre enn eller lik** | Fra det første TCP-forsøket til tilkoblingen godtas, inkludert bytte mellom IPv6 og IPv4. |
| **Er tidsavbrudd for forespørsel** | **Sann**, **Usann** | Om DNS-oppslaget eller TCP-tilkoblingen gikk over tidsavbruddet ved hvert forsøk. |

Et kriterium for DNS-oppslagstid har ingenting å evaluere når målet er en IP-adresse. For kriterier som må virke med både vertsnavn og IP-adresser, bruker du totaltiden eller TCP-tilkoblingstiden.

Med to eller flere filtre avgjør **Samsvarsbetingelse** om **Alle** må samsvare, eller om **Hvilken som helst** av dem holder. Et kriteriums **Handlinger** avgjør hva det gjør: endrer monitorstatusen, oppretter et varsel, erklærer en hendelse, eller flere av disse.

### Standardkriterier

En ny port-monitor starter med to kriterier:

- **Offline** — porten godtar ikke en tilkobling etter alle nye forsøk. Monitoren merkes som **Offline**, og en hendelse kalt "_monitornavn_ er offline" opprettes. Hendelsen løser seg selv når porten godtar tilkoblinger igjen.
- **Oppe** — porten godtar en tilkobling. Monitoren merkes som **I drift**.

Kriterier sjekkes fra topp til bunn, og det første som samsvarer, avgjør hva som skjer. Når ingen samsvarer, viser monitoren standardstatusen sin: **I drift**, med mindre du velger en annen under **Flere felt** under kriteriene.

### Evaluering over en tidsperiode

**Evaluer disse kriteriene over en tidsperiode** er en avkrysningsboks under et filter, som tilbys for **Er tilkoblet**, **Total Connection Time (DNS + TCP) (in ms)**, **DNS-oppslagstid for port (i ms)**, **TCP-tilkoblingstid for port (i ms)** og **Er tidsavbrudd for forespørsel**. Slå den på for å vurdere et vindu av tidligere sjekker i stedet for bare den siste: velg en aggregering under **Evaluer** og et vindu fra 2 minutter til 24 timer under **For de siste**.

| Aggregering | Samsvarer når |
| --- | --- |
| **Gjennomsnitt**, **Sum**, **Maksimumsverdi**, **Minimumsverdi**, **Persentil** | Den verdien over vinduet oppfyller betingelsen, for eksempel p95-responstiden. Bare numeriske filtre. |
| **Alle verdier** | Hver sjekk i vinduet oppfyller betingelsen. |
| **Minst én verdi** | Minst én sjekk i vinduet oppfyller betingelsen. |
| **Antall**, **Prosentandel**, **Statusskifter** | Hvor mange sjekker som oppfylte betingelsen, andelen deres, eller hvor ofte de skiftet mellom å oppfylle den og ikke, sammenlignes med tallet som er satt under. |
| **Forrige sjekk** | Denne sjekken sammenlignet med sondens forrige sjekk, slik det er satt under **Endring fra forrige sjekk**: for eksempel en svartid som ligger mer enn 50 % over den. Et filter som er sant eller usant, slår til ved sjekken som begynte å oppfylle betingelsen. |

**Alle verdier** samsvarer først når vinduet faktisk er dekket av data. En monitor som nettopp er opprettet, eller en der sjekkene sluttet å bli registrert, har ikke nok historikk til å si noe om de siste N minuttene, så kriteriet venter i stedet for å samsvare på den ene målingen det har. **Minst én verdi** er innstillingen for "si fra med en gang én enkelt sjekk overskrider grensen" og utløses fortsatt umiddelbart.

**Er tidsavbrudd for forespørsel** er ikke et tall OneUptime registrerer. OneUptime registrerer derfor om filteret slo til ved hver sjekk, og vurderer vinduet ut fra den registreringen med **Alle verdier** eller **Minst én verdi**. Eller OneUptime teller den med **Antall**, **Prosentandel** eller **Statusskifter**. Med **Forrige sjekk** slår filteret til ved sjekken der det begynte å slå til.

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
| Offline når porten er lukket | **Er tilkoblet** | **Usann** | — |
| Varsle når tilkoblingen går tregt | **Total Connection Time (DNS + TCP) (in ms)** | **Større enn** | `500` |
| Merk tjenesten som redusert når den kobler til tregt | **Total Connection Time (DNS + TCP) (in ms)** | **Større enn** | `200` |
| Varsle når DNS er treg | **DNS-oppslagstid for port (i ms)** | **Større enn** | `100` |
| Varsle når TCP-håndtrykket er tregt | **TCP-tilkoblingstid for port (i ms)** | **Større enn** | `250` |

## Feilsøking

:::details Tjenesten kjører, men monitoren sier offline
Sonden kunne ikke åpne en tilkobling: en brannmur dropper den, tjenesten lytter bare på et privat grensesnitt, eller porten er feil. Hendelsens rotårsak og **Overvåkingslogger** på monitoren viser feilen, og **Nettverksbane på feiltidspunktet** viser hvor langt ruten kom. Slipp sondene gjennom brannmuren, eller bruk en [egendefinert sonde](/docs/probe/custom-probe) inne i nettverket.
:::

:::details DNS-oppslagstiden er alltid tom
Målet er en IP-adresse, så det er ingenting å slå opp. Bruk heller **Total Connection Time (DNS + TCP) (in ms)** eller **TCP-tilkoblingstid for port (i ms)**.
:::

:::details Jeg må sjekke en UDP-tjeneste
Port-monitorer åpner bare TCP-tilkoblinger. For en DNS-server bruker du en [DNS-monitor](/docs/monitor/dns-monitor), og for en tidsserver på UDP-port 123 en [NTP-monitor](/docs/monitor/ntp-monitor). Begge sender ekte spørringer.
:::

## Neste steg

:::cards
- [Ping-monitor](/docs/monitor/ping-monitor): Sjekk at selve verten kan nås.
- [SSL-sertifikat-monitor](/docs/monitor/ssl-certificate-monitor): Sjekk sertifikatet på en TLS-port.
- [Databasehelse-monitor](/docs/monitor/database-health-monitor): Gå videre enn en åpen port, og følg med på en databases helse.
- [Egendefinerte sonder](/docs/probe/custom-probe): Sjekk porter på ditt eget nettverk.
:::
