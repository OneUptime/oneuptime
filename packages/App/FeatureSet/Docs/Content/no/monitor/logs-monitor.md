# Logg-monitor

En loggmonitor teller innenfor et tidsvindu loggene tjenestene dine sender til OneUptime som samsvarer med filtrene dine (tekst, alvorlighetsgrad, tjeneste, attributter). Når antallet oppfyller kriteriene dine, endrer den monitorens status, oppretter et varsel eller erklærer en hendelse. Bruk den til å oppdage en økning i feil, en bestemt feilmelding eller en tjeneste som har sluttet å logge.

:::cards
- [Opprett monitoren](#opprett-en-loggmonitor): Velg hvilke logger som telles, og når du skal varsles.
- [Slik evalueres den](#slik-evalueres-den): Tidsvinduet, tellingen og syklusen på ett minutt.
- [Kriterier](#kriterier): Terskler, avviksdeteksjon og standardverdiene.
- [Varsler per gruppe](#varsler-per-gruppe-group-by): Ett varsel per tunnel, bruker eller grensesnitt.
:::

## Slik fungerer det

```mermaid title="Hvert minutt teller og sjekker en loggmonitor"
flowchart TB
    App["Tjenestene dine"] -->|OpenTelemetry| Store[("Logger i OneUptime")]
    Store --> Count["Tell samsvarende logger<br/>i tidsvinduet"]
    Count --> Check{"Kriterier oppfylt?"}
    Check -->|"Første treff"| Act["Endre status,<br/>varsel eller hendelse"]
    Check -->|Ingen| Default["Standardstatus"]
```

Hvert minutt teller OneUptime loggene som samsvarer med monitorens filtre og ble skrevet innenfor tidsvinduet. Antallet sammenlignes med monitorens kriterier fra topp til bunn, og det første kriteriet som samsvarer, avgjør hva som skjer. Når ingen samsvarer, går monitoren tilbake til standardstatusen sin.

## Før du starter

- Tjenestene dine sender logger til OneUptime via OpenTelemetry (eller en annen loggkilde som OneUptime tar inn). Se [OpenTelemetry](/docs/telemetry/open-telemetry).
- For å filtrere eller gruppere på en verdi inne i logglinjen, som navnet på en tunnel eller en bruker, gjør du den først om til et attributt med en [loggpipeline](/docs/telemetry/log-pipelines).

## Opprett en loggmonitor

:::steps
### Start en ny monitor

Gå til **Monitorer**, og klikk på **Opprett monitor**. Eller søk i loggutforskeren etter loggene du vil ha beskjed om, og klikk på **Opprett monitor** (bjella) i verktøylinjen: den nye monitoren følger fra start med på utforskerens søk, alvorlighetsgrader, tjenester og attributter. Fanen **Logger** på en tjeneste har den samme knappen, og monitoren derfra følger med på den tjenesten.

### Velg Logs

Under **Monitortype** klikker du på **Flere monitortyper** og velger **Logger** under **Telemetri**, eller du skriver `logs` i søkefeltet. Skriv inn et **Navn**, og klikk deretter på **Neste**.

### Velg hva monitoren skal fortelle deg om

Under **Hva skal denne monitoren fortelle deg om?** velger du **For mange feil**, **En melding dukker opp** eller **Logger uteblir**. Hvert valg fyller ut loggene du skal følge med på og regelen, som du kan endre lenger ned. Velg **Noe annet** for å sette dem opp selv.

### Velg loggene som skal telles

I **Logger å følge med på** angir du **Loggalvorlighetsgrad** og **Meldingen inneholder**. Et filter du lar stå tomt, samsvarer med alle logger. **Samsvarende logger** under filtrene viser loggene de samsvarer med akkurat nå.

### Snevre dem inn (valgfritt)

Åpne **Flere felt** for å filtrere etter telemetritjeneste, infrastrukturentitet eller attributt. Vil du ha ett varsel per tunnel, bruker eller grensesnitt i stedet for ett for hele monitoren, legger du til attributtet under **Grupper etter attributter** (se [Varsler per gruppe](#varsler-per-gruppe-group-by)).

### Si når det skal varsles

I **Når det skal varsles** velger du en **Betingelse**, **Antall logger** og et **Tidsvindu**. Setningen under dem gjentar regelen med vanlige ord. Diagrammet under den teller de samsvarende loggene i hvert vindu de siste timene, tegner regelens tall som en linje og forteller hvor ofte regelen ville ha varslet. Knappen der foreslår et tall som regelen ikke ville ha passert i den perioden.

### Velg hva som skjer

I **Hva som skjer** velger du **Opprett et varsel**, **Erklær en hendelse** eller **Begge**, og gir det en tittel og en alvorlighetsgrad. Mens regelen samsvarer, viser monitoren statusen under **Flere felt**; når den slutter å samsvare, går monitoren tilbake til standardstatusen sin, og varselet eller hendelsen løser seg selv.

### Opprett monitoren

Klikk på **Opprett monitor**. Monitoren åpnes på siden **Oversikt**, og den første evalueringen kjøres innen ett minutt.
:::

## Hva den spør etter

| Felt | Hva det samsvarer med | Standard |
| --- | --- | --- |
| **Loggalvorlighetsgrad** | Logger med en av de valgte alvorlighetsgradene. | Tom: alle alvorlighetsgrader |
| **Meldingen inneholder** | Logger der brødteksten inneholder denne teksten, uten forskjell på store og små bokstaver. | Tom: alle logger |
| **Tidsvindu** (i **Når det skal varsles**) | Logger fra de siste 5 sekundene opp til de siste 24 timene. | **Siste 5 minutter** |
| **Grupper etter attributter** | Ikke et filter: teller hver kombinasjon av disse attributtenes verdier for seg. | Tom: én telling |
| **Løst av attributter** | Ikke et filter: loggen som løser en gruppe. Vises så snart **Grupper etter attributter** har et attributt; se [Løst av en logg](#løst-av-en-logg). | Tom: en gruppe løses når loggene dens stopper |
| **Filtrer etter tjeneste** (under **Flere felt**) | Logger fra en av de valgte tjenestene. | Tom: alle tjenester |
| **Filtrer etter infrastrukturenhet** (under **Flere felt**) | Logger fra en av de valgte vertene, podene, containerne og andre entitetene. | Tom: alle entiteter |
| **Filtrer etter attributter** (under **Flere felt**) | Logger der attributtene oppfyller alle vilkår. Hvert vilkår har sin egen operator, som «er lik» eller «inneholder». | Tom: ingen vilkår |

Alle filtrene du angir, må samsvare for at en logg skal telles.

### Loggalvorlighetsgrad

Hver logg lagres med en av sju alvorlighetsgrader. For logger fra OpenTelemetry kommer den fra loggens alvorlighetsnummer, så velg etter alvorlighetsgrad og ikke etter teksten loggeren skrev ut:

| Alvorlighetsgrad | OpenTelemetrys alvorlighetsnumre |
| --- | --- |
| **Spor** | 1–4 |
| **Feilsøking** | 5–8 |
| **Informasjon** | 9–12 |
| **Advarsel** | 13–16 |
| **Feil** | 17–20 |
| **Fatal** | 21–24 |
| **Uspesifisert** | Alt annet |

En logg uten alvorlighetsnummer får alvorlighetsgraden fra alvorlighetsteksten sin, med store eller små bokstaver: `TRACE`, `DEBUG`, `INFO`, `WARN`, `ERROR` og `FATAL`, de nummererte trinnene deres som `WARN2`, og stavemåter som `warning`, `notice`, `critical` og `emerg`. All annen tekst lar alvorlighetsgraden være uspesifisert.

## Slik evalueres den

- **Hvert minutt.** En loggmonitor sjekkes ikke av sonder, så den har ikke noe intervall å angi og ingen side **Sonder og intervall**.
- **Ett tall per evaluering.** Monitoren teller loggene som samsvarer med alle filtre og ble skrevet innenfor **Tidsvindu** før evalueringen. Med **Siste 5 minutter** ser hver evaluering fem minutter tilbake, så vinduene for evalueringer som følger etter hverandre, overlapper.
- **Ingen logger er et antall på 0.** En tjeneste som slutter å logge, gir 0, og det er det **Logger uteblir** ser etter.
- **OneUptimes eget nedetid er ikke stillhet.** Så lenge tidsvinduet inneholder tid da OneUptime selv ikke mottok data (det startet på nytt, ble oppgradert eller tok igjen et etterslep), venter sjekken: statusen endres ikke, og ingen hendelse eller varsel åpnes eller løses. Se [Når OneUptime ikke mottar data](/docs/monitor/when-oneuptime-is-not-receiving).
- **Kriterier fra topp til bunn.** Det første kriteriet som samsvarer, avgjør, så legg det mest alvorlige øverst. En gruppert monitor fungerer annerledes: den sjekker alle kriterier for hver gruppe (se [Evalueringen av kriterier er annerledes](#evalueringen-av-kriterier-er-annerledes)).

Hver statusendring registreres med årsaken på monitorens **Statustidslinje**.

## Kriterier

Kriteriene til en loggmonitor har én **Filtertype**: **Antall logger**, antallet logger som samsvarte i vinduet. **Når det skal varsles** setter opp ett kriterium, der **Betingelse** er **Mer enn**, **Minst**, **Færre enn**, **Høyst**, **Nøyaktig**, **Uvanlig høy**, **Uvanlig lav** eller **Uvanlig høy eller lav**. For flere kriterier, eller ett med mer enn ett filter, klikker du på **Rediger som egne kriterier** under **Flere felt** i **Hva som skjer**: hvert kriterium der har et **Filtervilkår** og, for et tersklevilkår, en **Verdi**.

| Filtervilkår | Samsvarer når antallet logger er… |
| --- | --- |
| **Større enn** | over verdien |
| **Større enn eller lik** | lik verdien eller høyere |
| **Mindre enn** | under verdien |
| **Mindre enn eller lik** | lik verdien eller lavere |
| **Lik** | nøyaktig verdien |
| **Unormalt høy** | over det forventede området for denne timen i uken |
| **Unormalt lav** | under det området |
| **Avvikende** | utenfor det området, i hvilken som helst retning |

Avviksvilkårene har ingen **Verdi**. Velg en **Følsomhet** (Lav, Middels, som er standard, eller Høy) og, i de egne kriteriene, et **Grunnlinjevindu** på 14 (standard), 28, 60 eller 90 dager. OneUptime gjør antallet om til en rate per minutt og sammenligner den med vinduer av samme lengde rundt samme tidspunkt i tidligere uker, så langt tilbake som **Grunnlinjevindu** rekker; det som skjer nå, er aldri del av sammenligningen. Grunnlinjen teller med alle monitorens filtre, også tekst- og attributtfiltrene. En monitor med et av dem trenger de lagrede loggene for mer enn to uker: der de oppbevares kortere, fortsetter kriteriet å lære og utløses aldri. Minutter uten logger teller også, så en tjeneste som ofte er stille, regnes ikke som uvanlig lav fordi den er stille. Et vindu regnes bare som uvanlig høyt mot vinduene som hadde logger, og bare med minst 20, 10 eller 5 logger ved følsomheten Lav, Middels eller Høy, så verken en jobbs vanlige utbrudd eller de første linjene fra en stille tjeneste utløser det. Inntil monitorens tjenester har to ukers historikk, lærer kriteriet fortsatt og utløses ikke.

En loggmonitor som er opprettet i Opprett monitor, starter med regelen for det du valgte under **Hva skal denne monitoren fortelle deg om?**:

| Valg | Regel | Hva som skjer |
| --- | --- | --- |
| **For mange feil** | **Loggalvorlighetsgrad** **Feil** og **Fatal**, **Mer enn** `10` i **Siste 5 minutter** | Oppretter et varsel, som løser seg selv |
| **En melding dukker opp** | **Mer enn** `0` i **Siste 5 minutter** | Oppretter et varsel, som løser seg selv |
| **Logger uteblir** | **Nøyaktig** `0` i **Siste 10 minutter** | Erklærer en hendelse, som løser seg selv |

En loggmonitor som er opprettet via API-et eller Terraform, har bare kriteriene du gir den. Uten kriterier blir den aldri vurdert og blir stående i statusen den startet i. Disse to er en begynnelse:

| Kriterium | Filter | Virkning |
| --- | --- | --- |
| Sjekk om … er offline | **Antall logger** **Lik** `0` | Setter monitoren som offline og erklærer en hendelse som løses automatisk |
| Sjekk om … er tilkoblet | **Antall logger** **Større enn** `0` | Setter monitoren som tilkoblet |

## Gjennomgått eksempel: en økning i feil

Du vil ha en hendelse når checkout-tjenesten logger mer enn 50 feil på fem minutter:

- **Loggalvorlighetsgrad**: **Feil**
- **Tidsvindu**: **Siste 5 minutter**
- **Filtrer etter tjeneste**: `checkout`
- **Når det skal varsles**: **Mer enn** `50`
- **Hva som skjer**: **Erklær en hendelse**

Fire evalueringer etter hverandre:

| Tid | Feillogger de siste 5 minuttene | Samsvarer regelen? | Hva som skjer |
| --- | --- | --- | --- |
| 10:00 | 12 | Nei | Monitoren er tilkoblet. |
| 10:01 | 64 | Ja | Monitoren blir offline, og en hendelse erklæres. |
| 10:02 | 81 | Ja | Forblir offline. Hendelsen er allerede åpen, så ingen ny erklæres. |
| 10:06 | 9 | Nei | Monitoren er tilkoblet igjen, og hendelsen løser seg selv fordi **Løs hendelse automatisk** er slått på. |

Fordi vinduene overlapper, holder én bølge av feil antallet høyt i opptil fem minutter etter at den er over. Bruk et kortere vindu for en monitor som skal komme seg raskere.

## Varsler per gruppe (Group By)

**Grupper etter attributter** deler en loggmonitors telling opp i én telling per særskilt kombinasjon av attributtverdier (én per IPsec-tunnel, per VPN-bruker, per brannmurgrensesnitt) og evaluerer kriteriene for hver gruppe for seg. Det er loggmotstykket til en målingsmonitors [Group By](/docs/monitor/metrics-monitor#varsler-per-serie-group-by).

### Ett varsel per gruppe

Uten Group By er en monitor som følger med på avsluttede IPsec-tunneler, én samlet telling for hele monitoren og gir **ett varsel for hele monitoren**. Mens det varselet er åpent, gir det ingenting nytt at en tunnel til går ned: monitoren varsler allerede.

Med Group By på tunnelnavnet åpner avslutningen av tunnelen `HQ-Branch1` sitt eget varsel, og avslutningen av tunnelen `Branch2` ti minutter senere åpner et **andre, separat varsel** ved siden av.

```mermaid title="Uten og med Group By"
flowchart TB
    subgraph Without["Uten Group By"]
        direction TB
        A1["HQ-Branch1 går ned"] --> M1["Én telling"]
        B1["Branch2 går ned"] --> M1
        M1 --> X1["Ett varsel"]
    end
    subgraph With["Gruppert etter con_name"]
        direction TB
        A2["HQ-Branch1 går ned"] --> X2["Varsel for HQ-Branch1"]
        B2["Branch2 går ned"] --> Y2["Varsel for Branch2"]
    end
    Without ~~~ With
```

### Uavhengig løsning

Hver gruppes varsel eller hendelse løses for seg. Så snart en gruppe ikke lenger oppfyller kriteriene (`HQ-Branch1` logger ikke flere avslutninger innenfor tidsvinduet), løses varselet dens, mens varselet for `Branch2` forblir åpent til `Branch2` også stopper. At én gruppe kommer seg, lukker aldri en annen gruppes varsel.

En loggmonitor ser hendelser i loggen, ikke tilstander: en gruppes varsel løses så snart gruppen ikke har logget noe som oppfyller kriteriene i et helt tidsvindu, enten tunnelen er oppe igjen eller ikke - med mindre monitoren nevner loggen som sier at den er oppe igjen, som nedenfor.

### Løst av en logg

En enhet som melder en tunnel nede, melder som regel også når den er oppe igjen. **Løst av attributter** nevner den loggen: når feltet er satt, forblir en gruppes varsel eller hendelse åpen til en logg med de attributtene kommer for den samme gruppen, i stedet for å løses når gruppens logger stopper.

Ta en monitor som teller logger med `event.name` = `vpn.tunnel_down`, gruppert etter `event.device` og `vpn.tunnel.name`, med **Løst av attributter** satt til `event.name` = `vpn.tunnel_up`. Når tunnelen `HQ-Branch1` går ned, åpner det varselet dens. Varselet forblir åpent gjennom natten, selv om brannmuren ikke logger noe mer om tunnelen, og løses når brannmuren melder `HQ-Branch1` oppe igjen. Faller tunnelen på nytt, åpner det et nytt varsel.

- Feltet vises så snart **Grupper etter attributter** har et attributt. Det tar opptil 10 attributter, og en løsende logg bærer alle.
- En løsende logg hører til en gruppe når den har gruppens verdier for group by-attributtene, så begge typer logger må bære de attributtene.
- Monitorens telemetritjenester og tidsvindu gjelder også for løsende logger. Tekst- og alvorlighetsfiltrene gjør ikke det: de beskriver problemet.
- En gruppe der den nyeste loggen er en løsende, lukkes. En gruppe som logget problemet på nytt etterpå, forblir åpen.
- Du kan fortsatt løse et varsel selv.

[Nettverkshendelser](/docs/monitor/network-events) oppretter disse monitorene for deg, ett klikk per varsel.

### Eksempel: ett varsel per Sophos-IPsec-tunnel

Dette forutsetter at brannmurens syslog-linjer deles opp i attributter med en [Key=Value-parser](/docs/telemetry/log-pipelines#keyvalue-parser) uten målprefiks, slik at tunnelnavnet er attributtet `con_name`:

```text
log_component="IPSec" con_name="HQ-Branch1" status="Terminated" message="IPSec Connection HQ-Branch1 between 10.171.4.117 and 10.171.4.118 for Child HQ-Branch1 terminated."
```

:::steps
1. Opprett en monitor av typen **Logger**, og velg **En melding dukker opp**.
2. Sett **Meldingen inneholder** til `terminated` og **Tidsvindu** til **Siste 5 minutter**.
3. Under **Flere felt** legger du til attributtfilteret `log_component` = `IPSec`.
4. Under **Grupper etter attributter** legger du til `con_name`.
5. Behold regelen på **Mer enn** `0`, og gi varselet eller hendelsen tittelen `IPsec tunnel {{con_name}} terminated`.
:::

Hver tunnel som logger en avslutning, får nå sitt eget varsel (`IPsec tunnel HQ-Branch1 terminated`, `IPsec tunnel Branch2 terminated`), og hvert av dem løses for seg.

### Gruppeverdier i titler og beskrivelser

Verdien til hvert Group By-attributt er en [malvariabel](/docs/monitor/incident-alert-templating) i tittelen, beskrivelsen og utbedringsnotatene for varselet eller hendelsen, akkurat som etikettene på en målingsserie: gruppering etter `con_name` gir deg `{{con_name}}`. En nøkkel med punktum leses som en sti, så `sophos.con_name` blir `{{sophos.con_name}}`. Når tittelen ikke allerede nevner gruppen, legges gruppen til i den (`IPsec tunnel terminated - Con Name: HQ-Branch1`), og `{{seriesResourceSuffix}}` og `{{seriesResourceSummary}}` virker som på målingsmonitorer.

### Slik telles grupper

- Opptil 10 attributter. Hver særskilt kombinasjon av verdiene deres er en gruppe.
- En logg som mangler et Group By-attributt, telles med en **tom verdi** for det, så logger uten attributtet danner sin egen gruppe, der varselet ikke nevner noen verdi for det. Kommer alle varsler uten gruppeverdi, sjekker du attributtets nøkkel: en loggpipeline med målprefiks lagrer `con_name` som `sophos.con_name`.
- Gruppeverdier på mer enn 256 tegn kortes ned til 256.
- **Hver gruppe evalueres ved hver sjekk**, opptil 10 000 grupper. Samsvarer flere, tar sjekken først gruppene med et åpent varsel eller en åpen hendelse, så dem med flest logger. For resten åpnes eller løses ingenting i den sjekken, og loggen til monitoren sier hvor mange de er. Snevre da inn monitorens filtre, eller grupper etter attributter med færre verdier.

### Evalueringen av kriterier er annerledes

- **Alle kriterier evalueres**, som på en gruppert målingsmonitor, så ulike grupper kan oppfylle ulike kriterier samtidig. Alle kriterier leser antall logger for gruppen, så to som én gruppe oppfyller, er nivåer av samme sjekk: gruppen får fortsatt bare ett varsel, fra det første; sorter derfor kriteriene fra mest til minst alvorlige.
- **En gruppe finnes bare hvis den har logget noe i tidsvinduet.** Kriterier som **Lik 0** og **Mindre enn** utløses derfor bare for grupper som har logget minst én gang; for å bli varslet når logger slutter å komme helt, bruker du en monitor uten Group By.
- **Avviksdeteksjon** (**Unormalt høy**, **Unormalt lav**, **Avvikende**) evalueres ikke per gruppe (grunnlinjen dekker hele monitoren), så de filtrene samsvarer aldri på en gruppert monitor.
- Monitorens status følger det første kriteriet en gruppe oppfyller blant dem som endrer statusen: et som bare varsler, setter ingen. Et kriterium som bare bringer monitoren tilbake til standardstatusen og ikke åpner noe varsel eller noen hendelse, venter på gruppene som oppfylte et kriterium som setter en annen status, til hver av dem oppfyller det eller ikke logger noe i tidsvinduet. Når ingen gruppe oppfyller noe kriterium som endrer statusen, og det ikke ventes på noen, går monitoren tilbake til standardstatusen sin.

## Feilsøking

:::details Monitoren er offline, men tjenesten min logger
Antallet var 0, så filtrene samsvarer ikke med noen av loggene tjenesten sender. Åpne monitorens side **Kriterier** (under **Konfigurasjon**), og klikk på **Rediger kriterier**: **Samsvarende logger** viser hva filtrene velger ut akkurat nå, og diagrammet i **Når det skal varsles** teller dem i hvert vindu. De vanligste årsakene er en alvorlighetsgrad valgt etter teksten loggeren skriver ut i stedet for alvorlighetsnummeret (se [Loggalvorlighetsgrad](#loggalvorlighetsgrad)), et tjeneste- eller attributtfilter som ikke samsvarer, og et tidsvindu som er kortere enn pausen mellom tjenestens logger.
:::

:::details Det var en økning, men ingenting varslet
Kriteriene sjekkes fra topp til bunn, og det første treffet avgjør. Et bredt kriterium over det du forventet, som **Antall logger** **Større enn** `0`, samsvarer først og stopper resten. Legg det mest alvorlige kriteriet øverst.
:::

:::details Et avvikskriterium utløses aldri
Det lærer fortsatt: monitorens tjenester har ikke to ukers historikk ennå, eller monitoren filtrerer på tekst eller attributt, og loggene oppbevares ikke i mer enn to uker. På en monitor med **Grupper etter attributter** samsvarer avviksvilkår aldri; bruk en terskel der.
:::

:::details Gruppevarsler kommer uten gruppeverdi
Logger som mangler Group By-attributtet, telles med en tom verdi. Sjekk det nøyaktige navnet på nøkkelen i loggutforskeren: en loggpipeline med målprefiks lagrer `con_name` som `sophos.con_name`.
:::

## Neste steg

:::cards
- [Loggpipelines](/docs/telemetry/log-pipelines): Del logglinjer opp i attributter du kan filtrere og gruppere på.
- [Hendelse- og varslingsmaler](/docs/monitor/incident-alert-templating): Sett gruppeverdier og antall inn i titler og beskrivelser.
- [Målingsmonitor](/docs/monitor/metrics-monitor): Bli varslet om en måling, per vert eller per container.
- [Trase-monitor](/docs/monitor/traces-monitor): Bli varslet på samme måte om mislykkede spans.
:::
