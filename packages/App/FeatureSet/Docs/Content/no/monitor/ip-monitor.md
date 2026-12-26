# IP-monitor

En IP-monitor sjekker at en IPv4- eller IPv6-adresse svarer på ping (ICMP-ekkoforespørsler), og måler tur-retur-tiden, pakketapet og jitteren. Bruk den for infrastruktur du kjenner på adressen, som en gateway, den virtuelle IP-en til en lastbalanserer eller en server med fast adresse.

:::cards
- [Opprett monitoren](#opprett-en-ip-monitor): Seks trinn i dashbordet.
- [Konfigurasjonsalternativer](#konfigurasjonsalternativer): Adressen, tidsavbruddet og nye forsøk.
- [Overvåkingskriterier](#overvåkingskriterier): Tilgjengelighet, forsinkelse, pakketap og jitter.
- [Feilsøking](#feilsøking): Når adressen er oppe, men monitoren sier offline.
:::

## Slik fungerer det

En IP-monitor kjører den samme sjekken som en [ping-monitor](/docs/monitor/ping-monitor). Ved hver sjekk sender en sonde fem ekkoforespørsler til adressen, med et femtedels sekund mellom hver. Kommer minst ett svar tilbake, er adressen tilkoblet, og sonden registrerer gjennomsnittlig tur-retur-tid som svartid, sammen med pakketapet, jitteren og det raskeste og tregeste svaret. Kommer det ikke noe svar tilbake, prøver sonden igjen, opptil antallet nye forsøk du tillater. Deretter kjører OneUptime resultatet gjennom monitorens kriterier.

```mermaid title="Én sjekk av en IP-adresse"
flowchart TB
    send["Send 5 ekkoforespørsler"] --> reply{"Noe svar?"}
    reply -->|"Ja"| measure["Registrer tur-retur-tid,<br/>pakketap og jitter"]
    reply -->|"Nei, forsøk igjen"| send
    reply -->|"Nei, ingen forsøk igjen"| trace["Spor nettverksbanen"]
    measure --> criteria["Sjekk kriteriene"]
    trace --> criteria
```

Når en sjekk feiler, sporer sonden også ruten til adressen og legger det den fant ved resultatet som **Nettverksbane på feiltidspunktet**, så du kan se hvor ruten brøt sammen.

Hvilken du skal bruke:

| Monitor | Tar | Bruk den når |
| --- | --- | --- |
| **IP** | Bare en IP-adresse | Selve adressen er det du overvåker, og den endres ikke. |
| [Ping](/docs/monitor/ping-monitor) | Et vertsnavn eller en IP-adresse | Du kjenner verten ved navn; navnet slås opp ved hver sjekk, så monitoren følger DNS-endringer. |

> [!NOTE]
> Noen vertsleverandører blokkerer ICMP på maskinene en sonde kjører på. En sonde som ikke kan sende ping i det hele tatt, kobler i stedet til TCP-port `80` på adressen. En adresse som godtar eller avviser tilkoblingen, er online, og en som slutter å svare der, er offline. Pakketap og jitter måles da ikke.

En sonde som har mistet sin egen nettverkstilkobling, rapporterer ikke noe resultat, så den kan ikke merke adressen din som offline.

## Før du starter

- **En rolle som kan opprette monitorer**: Prosjekteier, Prosjektadministrator, Prosjektmedlem, Monitoradministrator eller Monitormedlem, eller en egendefinert rolle med tillatelsen Create Monitor.
- **En sonde som når adressen**, med ICMP tillatt på veien. Prosjektets standardsonder velges for hver nye monitor. Står det en brannmur foran den, tillater du ICMP-ekkoforespørsler fra [OneUptime Clouds sonde-IP-adresser](/docs/configuration/ip-addresses). En privat adresse trenger en [egendefinert sonde](/docs/probe/custom-probe) på det nettverket, og en IPv6-adresse trenger en sonde med IPv6-tilkobling.

## Opprett en IP-monitor

:::steps
### Start en ny monitor

Gå til **Monitorer**, og klikk på **Opprett monitor**. Klikk på **Flere monitortyper** under **Monitortype**, og velg **IP** under **Grunnleggende overvåking**.

### Angi adressen

Angi under **IP-adresse** IPv4- eller IPv6-adressen som skal sjekkes, som `192.168.1.1` eller `2001:db8::1`. Et vertsnavn godtas ikke: feltet viser en feil. For å pinge en vert ved navn bruker du en [ping-monitor](/docs/monitor/ping-monitor).

### Gi den et navn

**Navn** fylles ut fra det du anga, som `192.168.1.1`. Behold det, eller angi ditt eget, som `Office gateway`, og klikk så på **Neste**.

### Test den

Klikk på **Test monitor**: testen starter på en sonde som sjekker monitoren. Velg en annen under **Velg sonde** om du vil, og klikk så på **Kjør test**. **Resultat av monitortest** viser tur-retur-tidene og pakketapet sonden så. Det sier også hvilket kriterium svaret oppfyller og hva som ville fulgt: statusen, hendelsen eller varselet, og hvem som får beskjed.

### Gå gjennom kriteriene

**Kriterier** starter med [standardkriteriene](#standardkriterier): offline når adressen ikke svarer, tilkoblet når den gjør det. Endre dem ved behov, og klikk så på **Neste**.

### Velg sonder og opprett

Behold eller endre **Sonder** og **Overvåkingsintervall** (det starter på **Hvert 5. minutt**), og klikk så på **Opprett monitor**. Monitorens side åpner.
:::

## Konfigurasjonsalternativer

| Felt | Standard | Hva du angir |
| --- | --- | --- |
| **IP-adresse** | Ingen | En IPv4-adresse, som `192.168.1.1`, eller en IPv6-adresse, som `2001:db8::1`. Hakeparenteser rundt en IPv6-adresse fjernes. |
| **Tidsavbrudd for forespørsel (sekunder)** (under **Flere felt**) | `5` | Hvor lenge det ventes på svar ved hvert forsøk etter den siste ekkoforespørselen. Maksimum er 60 sekunder. |
| **Nye forsøk ved feil** (under **Flere felt**) | Sondens standard, som regel `3` | Hvor mange ganger et mislykket forsøk gjentas. Maksimum er 3. |

**Nye forsøk ved feil** teller nye forsøk _etter_ det første forsøket, så `0` kjører sjekken én gang og `2` opptil tre ganger. Står feltet tomt, brukes sondens standard: 3, med mindre sondens `PROBE_MONITOR_RETRY_LIMIT` sier noe annet. Hver feil prøves på nytt, tidsavbrudd medregnet, med ett sekunds pause mellom forsøkene. En vellykket sjekk der svarene tok lenger enn 10 sekunder, sjekkes også på nytt.

## Overvåkingskriterier

Kriterier avgjør når adressen regnes som tilkoblet, redusert eller offline, og om det erklærer en hendelse eller oppretter et varsel. Hvert kriterium sjekker ett eller flere filtre:

| Filter | Betingelser | Hva det sjekker |
| --- | --- | --- |
| **Er tilkoblet** | **Sann**, **Usann** | Om minst én ekkoforespørsel fikk svar. |
| **Svartid (i ms)** | **Større enn**, **Mindre enn**, **Større enn eller lik**, **Mindre enn eller lik** | Gjennomsnittlig tur-retur-tid for svarene. |
| **Pakketap (i %)** | **Større enn**, **Mindre enn**, **Større enn eller lik**, **Mindre enn eller lik** | Andelen av de fem ekkoforespørslene som ikke fikk svar. |
| **Jitter (i ms)** | **Større enn**, **Mindre enn**, **Større enn eller lik**, **Mindre enn eller lik** | Standardavviket for tur-retur-tidene over pakkene i én sjekk. |
| **Er tidsavbrudd for forespørsel** | **Sann**, **Usann** | Om pingen fikk tidsavbrudd ved hvert forsøk. Det gjelder også en vert som meldes som utilgjengelig, men ikke en ping som sonden ikke kunne sende. |

Med to eller flere filtre avgjør **Samsvarsbetingelse** om **Alle** må samsvare, eller om **Hvilken som helst** av dem holder. Et kriteriums **Handlinger** avgjør hva det gjør: endrer monitorstatusen, oppretter et varsel, erklærer en hendelse, eller flere av disse.

### Standardkriterier

En ny IP-monitor starter med to kriterier:

- **Offline** — adressen svarer ikke på noen av ekkoforespørslene, eller kan ikke nås i det hele tatt etter alle nye forsøk. Monitoren merkes som **Offline**, og en hendelse kalt "_monitornavn_ er offline" opprettes. Hendelsen løser seg selv når adressen svarer igjen.
- **Oppe** — adressen svarer. Monitoren merkes som **I drift**.

Kriterier sjekkes fra topp til bunn, og det første som samsvarer, avgjør hva som skjer. Når ingen samsvarer, viser monitoren standardstatusen sin: **I drift**, med mindre du velger en annen under **Flere felt** under kriteriene.

En adresse som ikke svarer på noen av ekkoforespørslene, har et pakketap på 100 %, så et kriterium for **Pakketap (i %)** samsvarer også. Sett det under kriteriet for **Er tilkoblet**, slik at adressen merkes som offline og ikke bare som redusert. Står det over, sjekker OneUptime likevel kriteriet for **Er tilkoblet** først når det ikke kommer noe svar tilbake.

### Evaluering over en tidsperiode

**Evaluer disse kriteriene over en tidsperiode** er en avkrysningsboks under et filter, som tilbys for **Er tilkoblet**, **Svartid (i ms)**, **Pakketap (i %)**, **Jitter (i ms)** og **Er tidsavbrudd for forespørsel**. Slå den på for å vurdere et vindu av tidligere sjekker i stedet for bare den siste: velg en aggregering under **Evaluer** og et vindu fra 2 minutter til 24 timer under **For de siste**.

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
| Offline når adressen ikke kan nås | **Er tilkoblet** | **Usann** | — |
| Varsle når forsinkelsen er høy | **Svartid (i ms)** | **Større enn** | `100` |
| Merk adressen som redusert på en forbindelse med tap | **Pakketap (i %)** | **Større enn** | `20` |
| Varsle ved en ustabil forbindelse | **Jitter (i ms)** | **Større enn** | `30` |

## Feilsøking

:::details Adressen er oppe, men monitoren sier offline
Adressen, eller en brannmur foran den, svarer ikke på ICMP-ekkoforespørsler fra sonden. Tillat ICMP-ekkoforespørsler fra sondene, eller overvåk heller en tjeneste på den adressen med en [port-monitor](/docs/monitor/port-monitor). **Nettverksbane på feiltidspunktet** på den mislykkede sjekken viser hvor langt ruten kom.
:::

:::details Ingen sonde kan sjekke denne monitoren
Ingen av sondene kan sende ping, og adressen svarer heller ikke på TCP-port `80`, så ingenting sier om den er oppe. Statusen til monitoren forblir den siste som ble registrert, og etter 15 minutter får eierne beskjed. Siden til sonden sier under **Selvsjekker** hvorfor den ikke kan sende ping. Kjør monitoren på en sonde som kan det, eller sørg for at denne kan sende ping igjen: se [hva en sonde trenger for å sende ping](/docs/probe/custom-probe#hva-en-sonde-trenger-for-å-pinge).
:::

:::details En IPv6-adresse feiler alltid
Sonden som kjørte sjekken, har ingen IPv6-tilkobling; feilmeldingen sier det. Kjør monitoren på en sonde med IPv6: se [Egendefinerte sonder](/docs/probe/custom-probe).
:::

:::details Pakketap og jitter er tomme
Hvis bare jitter er tom, svarte adressen ikke på noen av ekkoforespørslene: pakketapet er 100 %, og uten svar er det ingen jitter.

Hvis begge er tomme, sendte sonden ingen ping. En sonde som ikke kan sende ping, sjekker i stedet TCP-port `80`, som ikke måler noen av dem. Kjør monitoren på en sonde som får sende ICMP.
:::

## Neste steg

:::cards
- [Ping-monitor](/docs/monitor/ping-monitor): Ping en vert ved navn, og følg DNS-endringer.
- [Port-monitor](/docs/monitor/port-monitor): Sjekk en tjeneste på adressen, ikke bare adressen.
- [Egendefinerte sonder](/docs/probe/custom-probe): Sjekk private adresser og IPv6-adresser fra ditt eget nettverk.
- [Hendelser](/docs/incidents/index): Hva som skjer etter at monitoren har erklært en.
:::
