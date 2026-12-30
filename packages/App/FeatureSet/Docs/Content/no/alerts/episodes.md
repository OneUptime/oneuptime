# Varselepisoder og grupperingsregler

Når en database går ned, kan tjue monitorer utløse tjue varsler i løpet av få minutter. En episode samler dem i én post som teamet ditt bekrefter og løser samlet, og en grupperingsregel avgjør hvilke varsler som hører hjemme i den. Denne siden viser hvordan gruppering fungerer, hvordan du setter opp en regel, og hvordan en episode oppfører seg når den er åpen.

:::cards
- [Slik fungerer gruppering](#slik-fungerer-gruppering): Regler, grupperingsnøkler og tidsvinduer.
- [Opprett en grupperingsregel](#opprett-en-grupperingsregel): Fra en mal med ett klikk, eller din egen.
- [Slik oppfører en episode seg](#slik-oppfører-en-episode-seg): Alvorlighetsgraden, tilstandene og når den løses.
- [Hvem en episode tilkaller](#hvem-en-episode-tilkaller): Regelens vaktpolicyer og varslenes egne.
:::

## Slik fungerer gruppering

Gruppering kjører én gang for hvert nytt varsel, rett etter at vaktpolicyene har kjørt. Varselet kontrolleres mot de aktiverte grupperingsreglene dine, ovenfra og ned i listen, og den første regelen som samsvarer, avgjør episoden. Et varsel som ingen regel samsvarer med, blir stående alene.

```mermaid title="Hvor et nytt varsel havner"
flowchart TB
    alert["Nytt varsel"] --> rule["Den første regelen<br/>som samsvarer"]
    rule --> open(["Har en åpen episode<br/>nøkkelen dens?"])
    open -->|Ja| join["Blir med i den"]
    open -->|Nei| reopen(["En løst innenfor<br/>gjenåpningsvinduet?"])
    reopen -->|Ja| reopened["Gjenåpner den"]
    reopen -->|Nei| enough(["Pågår nok<br/>samsvarende varsler?"])
    enough -->|Ja| created["Åpner en ny episode<br/>med alle sammen"]
    enough -->|Ikke ennå| waits["Venter alene"]
```

- **Regelens betingelser** avgjør hvilke varsler den gjelder for. En regel uten betingelser gjelder for hvert nytt varsel.
- **Grupperingsnøkkelen** avgjør hvilke varsler som deler en episode: de med samme monitor, samme berørte ressurs, samme alvorlighetsgrad, samme tittel, de på tjenester som kaller hverandre på tjenestekartet, eller den kombinasjonen regelen grupperer etter. En regel som ikke grupperer etter noe, legger hvert varsel den samsvarer med, i én episode.
- **Tidsvinduet** avgjør hvor lenge en episode fortsetter å ta imot varsler. Når det er slått på, blir et varsel bare med hvis det kommer innenfor vinduet etter episodens siste varsel. Når det er slått av, fortsetter samsvarende varsler å bli med til episoden er løst.
- **Vent på flere varsler** avgjør når en ny episode åpnes. Når det er slått av, som en ny regel starter med, åpner det første samsvarende varselet en. Når det er slått på, venter et varsel alene til så mange samsvarende varsler fra gruppen som du har satt, pågår, og da åpnes én episode med alle sammen. Se [Åpne en episode bare for flere varsler](#åpne-en-episode-bare-for-flere-varsler).

Gruppering skjer når et varsel opprettes. En regel du legger til i dag, grupperer varslene som opprettes etter den; den omgrupperer ikke dem som allerede finnes.

> [!NOTE]
> Et varsel som opprettes allerede bekreftet, kan bli med i en åpen episode, men åpner aldri en, og et varsel som opprettes løst, grupperes ikke i det hele tatt. Se [Opprettet allerede bekreftet eller løst](/docs/alerts/index#opprettet-allerede-bekreftet-eller-løst).

## Opprett en grupperingsregel

Gå til **Varsler → Regler → Grupperingsregler**. Seksjonen **Regler** i sidemenyen starter sammenfoldet, så fold den ut først.

### Start fra en mal

Et prosjekt uten grupperingsregler ser sju ferdige regler i stedet for en tom liste; når du har regler, åpner **Opprett fra mal** på kortet dem. **Legg til regel** lagrer en med ett klikk, aktivert, sist i listen og gjeldende for hvert nytt varsel. Rediger den etterpå som enhver annen regel.

| Mal                                           | Grupperer                                                                     | Tidsvindu   |
| --------------------------------------------- | ----------------------------------------------------------------------------- | ----------- |
| **Grupper varsler fra samme monitor**      | Én episode per monitor                                                        | 30 minutter |
| **Grupper varsler på den samme berørte ressursen** | Én episode per berørt ressurs, også på tvers av monitorer | 30 minutter |
| **Grupper varsler som skjer samtidig**        | Én felles episode, uansett monitor                                            | 10 minutter |
| **Grupper varsler på tilkoblede tjenester** | Én episode for tjenester som kaller hverandre på tjenestekartet | 30 minutter |
| **Grupper varsler etter alvorlighetsgrad**    | Én episode per alvorlighetsgrad                                               | 30 minutter |
| **Grupper gjentakelser av samme varsel**      | Én episode per varseltittel, uten hensyn til tall og store/små bokstaver      | 1 time      |
| **Samle flappende varsler** | Én episode per monitor med flapping-deteksjon, nedkjøling og demping av enkeltvarsler | 30 minutter |

### Opprett din egen

:::steps
#### Svar på hvordan det skal grupperes

Klikk på **Opprett egendefinert regel** under malene, eller på **Opprett grupperingsregel for varsler** på kortet når du har regler. På trinnet **Gruppering** stiller **Grupper varsler etter** ett spørsmål: **Monitor**, **Berørt ressurs**, **Alt samlet**, **Tilkoblede tjenester**, **Alvorlighetsgrad**, **Tittel** eller **Egendefinert**. **Navn** følger svaret ditt til du skriver ditt eget.

#### Angi tidsvinduet

**Grupper bare varsler som kommer tett etter hverandre** er slått på, med et vindu på 30 minutter. Endre minuttene, eller slå det av for å holde én episode åpen til den er løst.

#### Kombiner felt, for Egendefinert

**Egendefinert** legger til et trinn **Grupper etter** med åtte brytere: **Grupper etter monitor**, **Grupper etter varselalvorlighet**, **Grupper etter varseltittel**, **Grupper etter varseletiketter**, **Grupper etter monitoretiketter**, **Grupper etter tilkoblede tjenester**, **Grupper etter berørt ressurs** og **Grupper etter varselserie**. Etiketter grupperer etter det nøyaktige settet sitt.

#### Avgrens den

Under **Hvilke varsler** grupperer **Alle varsler**, som en ny regel starter på, hvert nytt varsel. For å snevre inn regelen velger du **Bare varsler som oppfyller betingelsene** og legger til betingelser for monitorer, alvorlighetsgrader, etiketter, titler og beskrivelser. Klikk deretter på **Opprett grupperingsregel for varsler**.
:::

Alt annet en regel kan gjøre, er foldet sammen under **Flere felt** sist på trinnet **Gruppering**, i tre grupper. Sammenfoldet nevner overskriften hva den inneholder, og sier hva hver innstilling regelen bruker, er satt til, så det aldri skjules hva en regel gjør når du redigerer den.

| Gruppe                    | Innstillinger                                                                                              |
| ------------------------- | ---------------------------------------------------------------------------------------------------------- |
| **Vakt og eierskap**      | **Vaktpolicyer** som skal kjøre når regelen åpner en episode, og **Episodeeiere**, **Varsle på episoden i stedet for hvert varsel**.                         |
| **Episodens livssyklus**  | **Vent på flere varsler**, en bryter med et antall, deretter **Gjenåpne nylig løste episoder**, **Vent før en episode løses** og **Løs stille episoder**, **Oppdag og demp flapping**, hver en bryter med sine minutter. |
| **Detaljer**              | Regelens **Beskrivelse**, **Mal for episodetittel**, **Mal for episodebeskrivelse** og **Episodeetiketter**. |

Regler kontrolleres ovenfra og ned i listen, og det første samsvaret vinner: Dra en regel for å endre plassen. Sett spesifikke regler over brede. Listens kolonne **Gruppering** sier i én setning hva hver regel gjør, for eksempel "Én episode per overvåking".

### Åpne en episode bare for flere varsler

**Vent på flere varsler**, under **Episodens livssyklus**, holder et enkelt varsel utenfor en episode. Slå det på og angi hvor mange: **Åpne en episode når 3 samsvarende varsler pågår**, fra 2 til 100.

- **Inntil da venter hvert varsel alene.** Et varsel som ikke finner noen åpen episode fra sin gruppe å bli med i, og ingen løst episode å gjenåpne, åpner ingenting og kjører bare sine egne vaktpolicyer, slik et varsel som ingen regel samsvarer med, gjør.
- **Så åpnes én episode med alle sammen.** Varselet som fyller antallet, åpner episoden med hvert varsel som ventet. Episoden tar tittel, monitor og alvorlighetsgrad fra det første av dem og stiger til den mest alvorlige, og varslene etter dem blir med i den som vanlig.
- **Bare pågående varsler teller.** Et varsel som er løst i mellomtiden, er over, så en monitor som stadig feiler og kommer seg igjen, åpner aldri en episode av seg selv. Mens **Grupper bare varsler som kommer tett etter hverandre** er slått på, må varslene også ha kommet innenfor tidsvinduet fra hverandre.
- **Det teller per gruppe.** Med **Alt samlet** teller alle samsvarende varsler, så en episode åpnes bare ved et utfall som utløser flere monitorer samtidig. Med **Monitor** åpnes en monitors episode når den monitoren har flere pågående varsler.

Listens kolonne **Gruppering** sier "Åpner en episode når 3 samsvarende varsler pågår". Via API-et og Terraform heter det `enableMinimumAlertCount` og `minimumAlertCount`.

### Grupper varsler på tilkoblede tjenester

Når en tjeneste svikter, begynner tjenestene som kaller den, også å feile, og hver av dem utløser et varsel på sin egen monitor. **Tilkoblede tjenester** samler disse varslene i én episode ved hjelp av [tjenestekartet](/docs/telemetry/topology) som OneUptime tegner ut fra sporene dine.

- Tjenestene til et varsel er de som er koblet til det under **Berørte ressurser**, og de som er koblet til monitoren til varselet.
- Et varsel går inn i en åpen episode for regelen når en av tjenestene er, kaller eller kalles av en tjeneste til et varsel som allerede er i den, så en feil som sprer seg, holder én episode.
- Tilkoblet betyr ett kall unna: to tjenester som bare kaller den samme databasen eller det samme eksterne API-et, er ikke tilkoblet, ellers ville en avhengighet som halvparten av tjenestene dine kaller, legge hvert varsel i én episode.
- Et varsel uten tjeneste grupperes etter monitoren sin, slik **Monitor** grupperer.

Et kall som ikke er sett på 30 dager, forsvinner fra tjenestekartet, og forbindelsen med det. Listens kolonne **Gruppering** sier "Varsler på tilkoblede tjenester deler én episode". Via API-et og Terraform heter det `groupByConnectedServices`.

## Episodetitler

Uten en mal får en episode navn etter monitoren til det første varselet, eller etter de første 50 tegnene i varselets tittel når det ikke har noen monitor. Med en **Mal for episodetittel** eller en **Mal for episodebeskrivelse** fylles disse variablene ut. Skriv `{{` i et av feltene for å velge en.

| Variabel               | Fylles ut med                                                                                   |
| ---------------------- | ----------------------------------------------------------------------------------------------- |
| `{{alertTitle}}`       | Tittelen til det første varselet.                                                               |
| `{{alertDescription}}` | Beskrivelsen til det første varselet.                                                           |
| `{{alertSeverity}}`    | Alvorlighetsgraden til det første varselet.                                                     |
| `{{monitorName}}`      | Navnet på monitoren til det første varselet.                                                    |
| `{{alertCount}}`       | Hvor mange varsler episoden inneholder, skrevet på nytt når varsler blir med eller forlater den. |

En variabel som det første varselet ikke har noen verdi for, eller en som ikke står på denne listen, utelates. Når det første varselet er privat, står det "Private alert" i `{{alertTitle}}` og `{{alertDescription}}`, fordi episoden ikke er privat. En beskrivelse beholdes hel, uansett hvor lang den er, og en tittel på mer enn 500 tegn kortes ned så den passer, og slutter med "…". Hvis en regel passer til et varsel, men ikke kan åpne en episode for det, viser varselets feed **Episode ikke åpnet** med årsaken, og du kan legge varselet til i en episode fra listen over varsler.

## Slik oppfører en episode seg

En episode går gjennom varseltilstandene dine, den samme listen som varsler bruker, og har egne eiere, notater, rotårsak og utbedringsnotater.

- **Alvorlighetsgraden stiger med varslene.** Den starter med alvorlighetsgraden til det første varselet og tar over alvorlighetsgraden fra ethvert mer alvorlig varsel som blir med, der "mer alvorlig" betyr høyere oppe under **Varsler → Innstillinger → Tilstander og alvorlighetsgrad → Varselsalvor**.
- **Tilstanden flytter varslene.** Bekreft eller løs en episode, eller flytt den til en egen tilstand, og hvert varsel i den flyttes med, unntatt et varsel som allerede er i den tilstanden eller etter den. Hvert varsels flytting står i varselets egen tidslinje og feed. I Slack og Microsoft Teams sier episodens egen tilstandsendring hvor mange av varslene som ble flyttet med: én melding, ikke én per varsel. Et varsel med sin egen kanal får også vite om flyttingen der, som når det flyttes alene. En kanal varselreglene dine publiserer i, og som ikke hører om episoden, får vite om varslene den flyttet én gang, i én melding som nevner dem.
- **Den løser seg selv** når hvert varsel i den er løst. **Vent før en episode løses** holder den åpen i så mange minutter først, i tilfelle et varsel kommer tilbake. Den bekrefter også seg selv når hvert varsel i den er bekreftet eller løst, slik at vaktpolicyene stopper.
- **Den kan gjenåpnes.** Med **Gjenåpne nylig løste episoder** slått på gjenåpner et samsvarende varsel som kommer innenfor minuttene etter at episoden ble løst, den i stedet for å åpne en ny. Det er den eneste endringen tilbake opp i listen over tilstander, og den gjenåpner ikke episodens varsler. Vaktpolicyene dens kjører da på nytt, som for en ny episode, med mindre den flapper.
- **Varsler som kommer til, meldes samlet.** Varslene en grupperingsregel legger til i episoden i de 10 sekundene etter at ett kom til, nevnes i én oppføring i feeden dens, datert til da det første av dem kom til, og den oppføringen publiseres én gang i episodens Slack- eller Microsoft Teams-kanal. En storm av tusen varsler er én melding, ikke tusen. Varsler du legger til selv, eller via API-et eller en arbeidsflyt, publiseres etter hvert som du legger dem til.
- **Tilkallingene dens kommer først.** Reglene og tilkallingene til en ny episode kjøres med en gang, på serveren som åpnet den. Slack- og Microsoft Teams-kanalene dens og meldingen **Episode opprettet** kjøres etter dem i en bakgrunnsjobb, og hver arbeider kjører et fast antall slike jobber om gangen (`RECORD_CREATED_FOLLOW_UP_CONCURRENCY`, 20 som standard): i en storm av varsler venter de på tur i køen, mens tilkallinger aldri venter der. En episode som er løst før jobben kjøres, får ingen egen kanal; meldingen **Episode opprettet** går likevel til kanalene reglene dine nevner. Stopper den serveren underveis (en utrulling eller et krasj), tar jobben over omtrent ett minutt senere. Den kjører hvert trinn som ikke ble ferdig, og en policy som allerede har tilkalt, tilkaller ikke igjen.

> [!WARNING]
> **Løs stille episoder** løser en episode når ingen nye varsler har blitt med i den i det antallet minutter du har satt, og løser også hvert varsel som fortsatt er åpent i den. Bruk det for støy du er sikker på ikke trenger svar.

## Hvem en episode tilkaller

Et nytt varsel grupperes først. Dets egne vaktpolicyer kjører rett etterpå, uansett om det blir med i en episode. En episode legger til sine egne:

```mermaid title="Et varsel som åpner en episode, tilkaller to ganger; et som blir med, én gang"
flowchart TB
    alert["Nytt varsel"] --> grouped{"Gruppering"}
    grouped -->|"Åpner en episode"| ep["Episodens<br/>policyer kjører"]
    grouped -->|"Blir med i en episode"| own["Varselets egne<br/>policyer kjører"]
    ep --> own
```

- **En ny episode** kjører regelens **Vaktpolicyer** pluss dem fra enhver samsvarende regel på fanen **Episoderegler** under **Varsler → Regler → Vaktregler**.
- **Et varsel som blir med i en åpen episode**, kjører bare sine egne policyer. Episodens kjører ikke på nytt. Med **Varsle på episoden i stedet for hvert varsel** slått på kjører verken det eller varselet som åpnet episoden, sine egne policyer: bare episoden tilkaller.
- **Et varsel som venter på flere varsler**, kjører også bare sine egne policyer. Når **Vent på flere varsler** er slått på og regelens policyer er de eneste som tilkaller, tilkaller et enkelt varsel ingen før nok av dem pågår.
- **Svarer noen på en episodes tilkalling**, bekreftes episoden og dermed hvert varsel i den.

> [!TIP]
> For å tilkalle én gang per problem i stedet for én gang per varsel legger du vaktpolicyer på grupperingsreglene dine og lar dem være borte fra varslene: fra monitorens kriterier, opprettelsesskjemaet og vaktreglene dine for varsler.

Episodens eiere får også vite om det: **Varselepisode opprettet**, **Tilstand for varselepisode endret** og **Varsel lagt til i varselepisode** er slått på via e-post som standard under **Brukerinnstillinger → Varslingsinnstillinger** på fanen **Varsler**. Regelens **Episodeeiere** blir eiere av hver episode den åpner, og får beskjed som enhver annen eier. De er på plass før Slack og Microsoft Teams får vite om episoden, slik at en varslingsregel som spør hvem som eier en episode, publiserer opprettelsesmeldingen dens.

## Opprett en episode manuelt

:::steps
### Åpne skjemaet

Gå til **Varsler → Alle episoder**, og klikk på **Opprett episode**. Skjemaet **Opprett ny varselepisode** åpnes.

### Beskriv episoden

På **Episodedetaljer** fyller du ut **Tittel** og, hvis du vil, en **Varselsalvor** og en **Beskrivelse**. **Innledende tilstand** og **Etiketter** venter under **Flere felt**.

### Velg hvem som tilkalles, og hvem som eier den

På **Vakt og eiere** velger du en **Vaktpolicy** som skal kjøre når episoden opprettes, og **Eiere**. Klikk deretter på **Opprett episode**.

Hvert team du er medlem av, er bare ett klikk unna under **Eiere**, og sammendraget nevner eierreglene som legger til flere. Eierne du velger, de som eierreglene legger til, og etikettene fra samsvarende etikettregler er på plass før Slack og Microsoft Teams får vite om episoden, slik at en varslingsregel som spør hvem som eier en episode, eller hvilke etiketter den har, også publiserer den.

### Legg til varslene

Åpne episodens side **Medlemsvarsler**, klikk **Legg til varsler**, og huk av varslene som hører til den, så mange du trenger på én gang. Vil du heller starte fra varslene, velger du dem i listen **Varsler** og velger **Legg til i ny episode** under **Massehandlinger** (se [Episoder](/docs/incidents/episodes)).
:::

En episode du oppretter, har ingen grupperingsregel, så listen viser **Grupperingsregel** som **Manuell**, og ingen livssyklusinnstilling gjelder for den. Den løser seg likevel selv når hvert varsel i den er løst.

## Hva hver side av en episode viser

| Seksjon i sidemenyen | Sider                                                                       |
| -------------------- | --------------------------------------------------------------------------- |
| **Oversikt** | **Oversikt**, **Tilstandstidslinje**, **Medlemsvarsler**, **Eiere** |
| **Undersøkelse** | **Beskrivelse**, **Rotårsak**, **Utbedring**, **Private notater** |
| **Utvikler** | **Terraform**, **Crossplane**, **API**, **CLI**, **AI-assistenter** |
| **Avansert** | **Revisjonslogger**, **Slett episode** |

**Utvikler** og **Avansert** starter sammenfoldet. På **Oversikt** nevner toppen episodens **Eiere**, team først, og sier under hver av tilstandene dine når episoden kom i den og hvem som flyttet den dit — **Automatisk** under den første, når en grupperingsregel åpnet den. Kortet **Hva som skjedde** står øverst på siden — episodens beskrivelse og **Rotårsak** — deretter **Varsler i denne episoden** og **Episodefeed**, ved siden av kortet **Episodedetaljer**: nummer, antall varsler, grupperingsregel og vaktpolicyer. Toppen har **Bekreft** og **Løs**, og **Merk som {{state}}** for dine egne tilstander, slik toppen av et varsel har.

Siden **Rotårsak** viser målingene bak episoden ved siden av rotårsaken: målingene til det første varselet, det som ble opprettet tidligst, slik telemetrikortet på **Oversikt** viser dem, rundt da episoden startet og med øyeblikkene markert, så du kan lese dem over et hvilket som helst tidsrom rundt episoden mens du skriver ned hvorfor den skjedde. Når det varselet ikke har tatt vare på et øyeblikksbilde av en målingskontroll (et som er opprettet for hånd på en målingsmonitor, for eksempel), viser siden målingene til den monitoren slik monitoren leser dem nå, og sier fra om det.

**Varsler → Aktive episoder** viser episodene som ikke er løst ennå, og merket ved siden av teller dem.

## Feilsøking

:::details Et nytt varsel ble ikke med i episoden jeg forventet
Kontroller i denne rekkefølgen: Regelen er aktivert; ingen regel over den samsvarte med varselet først; varselet samsvarer med regelens betingelser; det har samme grupperingsnøkkel som episodens varsler, for eksempel samme monitor; og med tidsvinduet slått på kom det innenfor vinduet etter episodens siste varsel. Et varsel som opprettes allerede bekreftet, åpner aldri en episode, og et som opprettes løst, grupperes aldri.
:::

:::details Vi ble tilkalt to ganger for ett problem
Varselets egen vaktpolicy kjørte, og den nye episodens policy kjørte også. Behold policyene på grupperingsregelen, og fjern dem fra varselets kriterier, skjema eller vaktregler.
:::

:::details En episode ble løst av seg selv
Hvert varsel i den var løst, så episoden ble løst da ventetiden var over. Når **Løs stille episoder** er slått på, løser den også en episode som ikke har tatt imot et nytt varsel på så lang tid.
:::

## Neste steg

:::cards
- [Varselregler og innstillinger](/docs/alerts/settings): De andre reglene som virker på nye varsler og episoder.
- [Varseltilstander og alvorlighetsgrader](/docs/alerts/states-and-severities): Tilstandene en episode går gjennom.
- [Eskaleringsregler](/docs/on-call/escalation-rules): Hvordan policyene en episode kjører, tilkaller mennesker.
- [Hendelsesinnstillinger og automatisering](/docs/incidents/settings): Grupperingsregler for hendelser.
:::
