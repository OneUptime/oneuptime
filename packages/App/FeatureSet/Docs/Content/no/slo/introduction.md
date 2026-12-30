# SLO-er – Oversikt

Et service level objective (SLO) er et pålitelighetsmål for det du drifter, som «tilgjengelig 99,9 % av tiden over rullerende 30 dager» eller «99,9 % av forespørslene til kassen lykkes». OneUptime måler hvert SLO mot målet hvert 5. minutt, så i stedet for «virker det akkurat nå?» kan du svare på «har vi vært pålitelige nok, over et vindu som betyr noe for brukerne våre, og hvor mye rom for feil har vi igjen?». I [Ordliste](/docs/introduction/glossary#slo) står SLO-er side om side med de andre ordene OneUptime bruker.

:::cards
- [Opprett et SLO](#opprett-et-slo): Hva det måler, et navn og et mål. Alt annet starter med en standardverdi.
- [Monitorer og monitorregler](/docs/slo/monitor-rules): Velg monitorene et SLO måler.
- [SLO-er for forespørsler og latens](/docs/slo/request-slos): Mål forespørslene til tjenester ut fra sporene deres.
- [Feilbudsjetter](/docs/slo/error-budget): Hvor mye nedetid et mål tillater, og hvordan budsjettet kommer tilbake.
- [Forbruksratevarsler og -hendelser](/docs/slo/burn-rate-alerts): Varsle teamet ditt når budsjettet brennes for fort.
:::

## Slik fungerer det

Et SLO måler én av to ting. Et SLO for monitoroppetid leser statustidslinjene til monitorene som er knyttet til det: de samme dataene som statussidene dine viser. Et forespørsels-SLO teller forespørslene som tjenestene i SLO-et besvarer, ut fra sporene deres: se [SLO-er for forespørsler og latens](/docs/slo/request-slos). Resten av denne siden beskriver SLO-er for monitoroppetid, og forespørsels-SLO-er fungerer på samme måte med mindre noe annet er sagt. Ut fra dem beregner OneUptime hvor stor del av samsvarsvinduet som var god tid, hvor mye av feilbudsjettet som er igjen, og hvor fort det brukes opp. Tid der overvåkingen av en monitor er slått av, utelates: ingenting sjekker monitoren da, så den tiden verken bruker av feilbudsjettet eller teller som god tid. Det samme gjelder tiden før en monitors første sjekk: frem til noe har sjekket en monitor, er statusen bare den driftsklare som hver monitor opprettes med, så et SLO måles fra de første sjekkene av monitorene, og et SLO der ingenting har sjekket monitorene ennå, har ingenting å måle før de blir sjekket. Det samme gjelder tiden en hendelse erklært for hånd holder en monitor på pause uten å sette den i en status (se [Overvåking mens en hendelse er åpen](/docs/incidents/declaring-incidents#overvåking-mens-en-hendelse-er-åpen)).

```mermaid title="Fra monitorsjekker til statusen til et SLO"
flowchart TB
    monitors["Monitorer knyttet til SLO-et"] --> timeline["Statustidslinjene deres"]
    timeline --> sli["SLI: andel god tid<br/>i samsvarsvinduet"]
    sli --> budget["Gjenværende feilbudsjett"]
    budget --> status["Status: Feilfri, At Risk<br/>eller Budget Exhausted"]
    status --> owners["Eierne av SLO-et<br/>får beskjed"]
    timeline --> burn["Forbruksrate over<br/>vinduene til hver regel"]
    burn --> rules["Varsler og hendelser<br/>til vaktteamet ditt"]
```

## Nøkkelbegreper

Se [Ordliste](/docs/introduction/glossary) for ordene som brukes på tvers av OneUptime.

| Begrep | Betydning |
| --- | --- |
| **SLI** (service level indicator) | Målingen: prosentandelen av samsvarsvinduet der monitorene til SLO-et var tilgjengelige, eller av forespørslene til tjenestene som var gode. |
| **SLO** (service level objective) | Et mål for SLI-en, for eksempel «minst 99,9 % de siste 30 dagene». |
| **Feilbudsjett** | Nedetiden målet tillater: `(100% − target) × window`. Ved 99,9 % over 30 dager er det 43 minutter og 12 sekunder. For et forespørsels-SLO er det de dårlige forespørslene målet tillater: én av hver 1 000 ved 99,9 %. |
| **Forbruksrate** | Hvor fort budsjettet brukes, sammenlignet med et jevnt tempo. Med en forbruksrate på 1 er budsjettet brukt opp akkurat når vinduet slutter. |

Et feilbudsjett gjør pålitelighet til noe du kan bruke. Er det mye igjen, kan du lansere raskere og ta sjanser; er det lite igjen, bør du sette ned farten og investere i stabilitet. SLO-et gir den samtalen et tall alle kan se.

## Opprett et SLO

Du trenger en rolle som kan opprette SLO-er: Prosjekteier, Prosjektadministrator eller en egendefinert rolle med tillatelsen Create Service Level Objective.

:::steps
### Åpne SLO-er

Åpne **SLOs** fra menyen **Produkter** i topplinjen. Den ligger i den første gruppen, ved siden av monitorer og hendelser. Klikk på **Opprett Tjenestenivåmål**.

### Velg hva SLO-et måler

Under **Hva den måler** beholder du **Monitoroppetid** for å måle andelen av tiden monitorene er tilgjengelige. Velg **Vellykkede forespørsler** eller **Forespørselslatens** for heller å måle forespørslene til tjenester, og velg dem under **Tjenester**: se [SLO-er for forespørsler og latens](/docs/slo/request-slos). Velg **Måling** for å telle de gode hendelsene i en teller eller et histogram som tjenestene dine sender: se [SLO-er ut fra en måling](/docs/slo/request-slos#slo-er-ut-fra-en-måling). Klikk på **Neste**.

### Gi det et navn og et mål

Skriv inn et **Navn**, for eksempel «API Availability», og et **Mål (%)**: hvor stor andel av tiden, eller av forespørslene, som må være i orden. Målet starter på `99.9`. Det må være større enn 0 og høyst 99,999, fordi et mål på 100 % ikke gir noe feilbudsjett å følge med på.

### Sjekk standardverdiene under Flere felt

**Flere felt** er slått sammen, med en linje som forteller hva standardverdiene gjør: SLO-et måles over et rullerende vindu på 30 dager og blir truet når det er mindre enn 20 % av feilbudsjettet igjen. Utvid den for å endre et av feltene i tabellen nedenfor.

### Lagre SLO-et

Klikk på **Opprett Tjenestenivåmål**. OneUptime åpner det nye SLO-et. **Oversikt** for et SLO for monitoroppetid viser **Choose what this SLO measures**, fordi det ennå ikke har noen monitorer.

### Knytt til monitorer

For et SLO for monitoroppetid klikker du på **Opprett en monitorregel** for å knytte til alle monitorer som samsvarer, nå og senere, eller på **Legg til monitorer** for å velge dem for hånd. Se [Monitorer og monitorregler](/docs/slo/monitor-rules).

### Se de første tallene komme inn

OneUptime evaluerer aktiverte SLO-er hvert 5. minutt. SLI-en, feilbudsjettet og forbruksgrafen vises etter den første evalueringen som har monitorer å måle, eller forespørsler å telle.
:::

Feltene under **Flere felt**:

| Felt | Det du angir | Standard |
| --- | --- | --- |
| **Beskrivelse** | Hva SLO-et er til. | Tom |
| **Risikoterskel (%)** | Andelen av gjenværende feilbudsjett der SLO-et går over til **I faresonen**. Et heltall fra 0 til 100. | 20 |
| **Vindustype** | **Rullerende**: de siste N dagene, som henter seg inn etter hvert som gammel nedetid faller ut av vinduet. **Kalendermåned**: hver måned for seg, nullstilt den 1. | **Rullerende** |
| **Vindu (dager)** | Bare rullerende vinduer: hvor mange dager det skal ses bakover, fra 1 til 366. Vanlig er 28 eller 30. | 30 |
| **Tidssone** | Bare kalendermåneder: tidssonen der hver måned starter og slutter. | UTC |
| **Servicetid** | Hvilke timer som teller: **Døgnet rundt** eller **Bare i servicetiden**, for eksempel mandag til fredag fra 09:00 til 17:00. Se [Servicetid](#servicetid). | **Døgnet rundt** |
| **Etiketter** | Etiketter for å organisere og filtrere SLO-er. | Ingen |

Alt som bestemmer hvordan SLO-et måler, starter med en standardverdi som du endrer senere:

| Innstilling | Et nytt SLO starter med | Endres under |
| --- | --- | --- |
| Monitorer | Ingen | **Monitorer** eller **Monitorregler** |
| Nedetidsstatuser | Alle prosjektets ikke-operative statuser | **Innstillinger** → **Beregning av nedetid** |
| Modus for flere monitorer | **En hvilken som helst monitor nede** | **Innstillinger** → **Beregning av nedetid** |
| Evaluering | På | **Innstillinger** → **Evaluering** |
| Forbruksrateregler | En regel **Fast burn**, en regel **Slow burn** og en regel **Slow leak**, tilpasset vinduet | **Forbruksrateregler** |

## Hva et SLO består av

| Del | Hva den bestemmer |
| --- | --- |
| Hva det måler | **Monitoroppetid**, **Vellykkede forespørsler** eller **Forespørselslatens**. |
| Monitorer eller tjenester | Hvor SLI-en kommer fra: monitorer, knyttet til for hånd eller med monitorregler (se [Monitorer og monitorregler](/docs/slo/monitor-rules)), eller tjenestene som et forespørsels-SLO teller forespørslene til. |
| Mål | Andelen god tid SLO-et lover, større enn 0 og høyst 99,999. |
| Samsvarsvindu | Perioden SLI-en og budsjettet måles over: et rullerende vindu på 1 til 366 dager, eller en kalendermåned. |
| Servicetid | Hvilke timer av den perioden som teller: alle, eller bare de timene dere betjener kundene deres. |
| Risikoterskel | Andelen av gjenværende budsjett der SLO-et går over til **I faresonen**. |
| Nedetidsstatuser | Hvilke monitorstatuser som teller som nedetid. |
| Modus for flere monitorer | Hvordan nedetid fra flere monitorer kombineres. |

### Hvilke statuser som teller som nedetid

Hvert SLO har sin egen liste over monitorstatuser som teller som nedetid. Et nytt SLO starter med alle prosjektets statuser som ikke er merket som operative, som Degraded og Offline, slik statussidene dine gjør. Endre listen under **Innstillinger** → **Beregning av nedetid**. La den være tom for å telle alle ikke-operative statuser, også dem som legges til i prosjektet senere.

> [!TIP]
> Mål de samme monitorene på to måter med to SLO-er: et strengt tilgjengelighets-SLO der både Degraded og Offline teller, og et mildere SLO for fullt brudd der bare Offline teller.

### Samsvarsvinduer

| Vindustype | Hvordan det oppfører seg |
| --- | --- |
| **Rullerende** | Ser et fast antall dager bakover fra nå. Gammel nedetid faller ut av vinduet, så budsjettet kommer gradvis tilbake. |
| **Kalendermåned** | Måler fra den første i måneden, i tidssonen til SLO-et (UTC som standard). Hele budsjettet kommer tilbake ved starten av hver måned. |

### Servicetid

Et SLO teller hver time hver dag med mindre du gir det en servicetid: timene du lover kundene dine at tjenesten virker, for eksempel mandag til lørdag fra 08:00 til 20:00 og søndag fra 09:00 til 19:00. Et utfall om natten koster da ingenting av feilbudsjettet, og en stille natt veier ikke opp for et utfall midt på dagen.

Velg **Bare i servicetiden** under **Servicetid**, i **Flere felt** når du oppretter SLO-et, eller senere under **Innstillinger** → **Servicetid**. Tiden starter som mandag til fredag fra 09:00 til 17:00 i din egen tidssone. Endre dagene og klokkeslettene, klikk på **Legg til flere tider** for dager med andre klokkeslett, og velg en helligdagskalender under **Helligdager** slik at helligdagene i den ikke teller: se [Helligdager](/docs/on-call/schedules#helligdager).

- **Servicetiden måler, den demper aldri.** Sjekker, hendelser, varsler og vakt går videre døgnet rundt.
- **Hvert tall gjelder servicetiden**: SLI-en, feilbudsjettet, forbruksraten, diagrammene og [Månedsrapport](#månedsrapporten). En linje ved siden av sier hvilken tid de gjelder.
- **Vinduet beholder lengden sin.** Et rullerende vindu på 30 dager er fortsatt de siste 30 dagene, og budsjettet er en andel av servicetiden i det: se [Servicetidens budsjett](/docs/slo/error-budget#servicetidens-budsjett).
- **Utenfor servicetiden står SLO-et stille.** Tallene, statusen og de åpne forbruksratevarslene blir som de var da servicetiden sluttet, og går videre med den neste.
- **Du kan endre den når som helst.** SLO-et og rapporten måles på nytt over den nye tiden. Punkter som allerede er på historikkdiagrammene, blir stående.
- **En [utgivelseskontroll](/docs/slo/release-checks) ser bort fra den**, fordi en utgivelse også kan gå galt om natten.

Gjennom API-et eller Terraform er tiden `serviceHours`, i samme form som arbeidstiden til en vaktregel, med `serviceHoursTimezone` og `serviceHoursHolidayCalendarId`: se [Verdier skrevet som JSON](/docs/api-reference/api-reference#verdier-skrevet-som-json).

### Flere monitorer på ett SLO

Når et SLO måler mer enn én monitor, bestemmer **Modus for flere monitorer** hvordan nedetiden deres kombineres. Et nytt SLO bruker **En hvilken som helst monitor nede**.

| Modus | Hvordan nedetid telles | Bruk den når |
| --- | --- | --- |
| **En hvilken som helst monitor nede** | Ethvert øyeblikk der minst én monitor er nede, teller som nedetid for hele SLO-et. Overlappende brudd teller én gang. | Monitorene til sammen er én tjeneste: går én av dem ned, merker brukerne det. |
| **Gjennomsnitt av monitorsekunder** | Nedetiden til hver monitor teller for seg, i gjennomsnitt over all overvåket tid: SLI = 1 − (sekunder nede for alle monitorer ÷ overvåkede sekunder for alle monitorer). | Monitorene er en flåte av like ressurser, og delvis påvirkning skal telle delvis. |

Si at monitor A er nede fra 10:00 til 11:00 mens monitor B er tilgjengelig. **En hvilken som helst monitor nede** registrerer 60 minutter nedetid; **Gjennomsnitt av monitorsekunder** registrerer tilsvarende 30 minutter, fordi én av to monitorer var nede i en time. I den modusen telles også budsjettet i monitorsekunder: se [Feilbudsjetter](/docs/slo/error-budget).

## SLO-status

OneUptime gir hvert evaluerte SLO en status:

| Status | Hva den betyr |
| --- | --- |
| **Feilfri** | Det er mer budsjett igjen enn risikoterskelen. |
| **I faresonen** | Gjenværende budsjett har falt til risikoterskelen eller under: 20 % som standard. |
| **Budsjett oppbrukt** | Budsjettet er brukt helt opp, eller overskredet. |
| **Venter** | Ingenting har sjekket monitorene ennå: en monitor som ble opprettet for et minutt siden, eller en selvhostet sonde som ikke er koblet til. Det måles fra deres første sjekk. Et SLO som bare er målt utenfor [servicetiden](#servicetid) sin, venter på den neste. |
| **Feilkonfigurert** | SLO-et kan ikke måles: det har ingen monitorer, monitorene finnes ikke lenger eller har ennå ikke registrert noen status i vinduet, eller målet er utenfor gyldig område. Et forespørsels-SLO er feilkonfigurert uten tjenester, uten latensgrense eller før tjenestene har besvart en forespørsel i vinduet. |
| **Pauset** | Alle monitorene det måler, er arkivert eller har aktiv overvåking slått av, for hånd, av en manuell hendelse eller av planlagt vedlikehold. Det fortsetter av seg selv så snart en av dem overvåkes igjen. |

Et deaktivert eller arkivert SLO evalueres ikke, så statusen blir stående som den var; SLO-listen viser i stedet et merke **Deaktivert** eller **Arkivert**. Eierne av et SLO får beskjed når statusen endres til **I faresonen** eller **Budsjett oppbrukt**: se [Feilbudsjetter](/docs/slo/error-budget). En regel kan også publisere statusendringer i Slack, Microsoft Teams, Mattermost eller Matrix: se [Statusendringer](/docs/slo/error-budget-policy#statusendringer).

## SLO-listen

Siden **SLOs** viser hvert SLO som ikke er arkivert, med status, SLI, gjenværende budsjett, forbruksrate, mål, vindu, monitorer, etiketter og eiere. Kolonnen **Hva den måler** viser tjenestene til et forespørsels-SLO der den viser monitorene til et oppetids-SLO, og filteret **Tjenester** finner SLO-ene som måler en tjeneste.

- Flisene over listen teller SLO-er etter status: **Feilfri**, **I faresonen**, **Budsjett oppbrukt**, **Venter**, **Feilkonfigurert**, **Pauset** og **Deaktivert**. De vises så snart det finnes et SLO som ikke er arkivert. Klikk på en flis for å se bare de SLO-ene, og igjen for å se alle.
- Velg SLO-er for å legge til eller fjerne etiketter og eiere, aktivere eller deaktivere dem, gi dem de [anbefalte forbruksratereglene](/docs/slo/burn-rate-alerts#legg-dem-til-på-mange-slo-er-på-én-gang) de mangler eller den [anbefalte feilbudsjettpolicyen](/docs/slo/error-budget-policy#den-anbefalte-policyen), arkivere dem eller slette dem, alle på én gang.
- Filteret **Distribusjoner** viser SLO-ene der feilbudsjettpolicyen fryser distribusjoner akkurat nå, eller de der den tillater dem. Vis kolonnen **Distribusjoner** fra kolonnevelgeren i listen for å se siden når hvert av dem har vært frosset: se [Distribusjonssperre](/docs/slo/error-budget-policy#distribusjonssperre).
- Sidemenyens seksjon **Innstillinger** inneholder **Etikettregler** og **Eierregler**, som setter etiketter på nye SLO-er og gir dem eiere: se [Etikett- og eierregler](/docs/slo/label-and-owner-rules).
- Sidemenyens seksjon **Avansert** inneholder **Arkivert**, listen over arkiverte SLO-er.

## Sidene til et SLO

Åpne et SLO for å se sidene i sidemenyen:

| Side | Hva den viser |
| --- | --- |
| **Oversikt** | Statusen, nøkkeltallene, forbruket av feilbudsjettet, nylig aktivitet, åpne varsler og hendelser og forbruksratereglene. |
| **Målinger** | `oneuptime.slo.*`-målingene til SLO-et, den langsiktige historikken for feilbudsjettet og målingene for hendelsene og varslene som påvirker det. Se [SLO-målinger og -dashbord](/docs/slo/metrics). |
| **Månedsrapport** | Hvordan SLO-et gjorde det hver kalendermåned og over hele perioden. Se [Månedsrapporten](#månedsrapporten). |
| **Hendelser** | Hendelsene som forbruksratereglene og feilbudsjettpolicyen har erklært. Merket teller de åpne. |
| **Varsler** | Varslene som forbruksratereglene og feilbudsjettpolicyen har utløst. Merket teller de åpne. |
| **Feed** | Hva som har skjedd med SLO-et, som en tidslinje. Se [SLO-feed og revisjonslogger](/docs/slo/feed-and-audit-logs). |
| **Monitorer** | Monitorene det måler, og om hver av dem ble knyttet til av en person eller en regel. Bare SLO-er for monitoroppetid. |
| **Monitorregler** | Reglene som knytter til monitorer som samsvarer. Bare SLO-er for monitoroppetid. |
| **Forbruksrateregler** | Reglene som utløser varsler og erklærer hendelser når budsjettet brennes for fort. |
| **Feilbudsjettpolicy** | Hva teamet har avtalt å gjøre mens feilbudsjettet tømmes, og varslene og hendelsene hvert nivå i policyen utløser. Se [Feilbudsjettpolicy](/docs/slo/error-budget-policy). |
| **Eiere** | Brukerne og teamene som får høre om statusendringene. |
| **Innstillinger** | Hva det måler, målet, samsvarsperioden, servicetiden, nedetidsberegningen, evalueringsbryteren og arkiveringskortet. |
| **Revisjonslogger** | Hvem som har endret SLO-et, reglene og eierne, og når. |
| **Slett SLO** | Sletter SLO-et for godt og løser forbruksratevarslene og -hendelsene det hadde åpne. |

**Monitorer** ligger i seksjonen **Oversikt**, under **Oversikt**; **Monitorregler**, **Forbruksrateregler** og **Feilbudsjettpolicy** i en seksjon **Regler**; og **Eiere**, **Innstillinger**, **Revisjonslogger** og **Slett SLO** i en seksjon **Avansert**. **Regler** og **Avansert** starter slått sammen, akkurat som en seksjon **Utvikler** for å styre SLO-et fra kode: klikk på tittelen til en seksjon for å åpne den.

Når noe hindrer et SLO i å måle, forteller et banner øverst på hver av sidene hva som er galt, og lenker til siden som løser det: se [Feilsøking](#feilsøking).

### Oversikten

**Oversikt** svarer på «holder vi oss innenfor budsjettet?», ovenfra og ned:

- **Sammendraget**: statusen, en setning om hva den betyr, og beskrivelsen. Ved siden av står **Oppdater** og når SLO-et sist ble evaluert. Under står målet, **Samsvarsvindu** (med en fyllingsindikator mens et ungt rullerende vindu fylles opp: se [Unge SLO-er og fyllingsindikatoren for vinduet](#unge-slo-er-og-fyllingsindikatoren-for-vinduet)), antallet monitorer (eller tjenestene til et forespørsels-SLO) og eierne, med **Legg til eiere** for å legge til en der og da.
- **Nøkkeltallene**:
  - **SLI**: andelen god tid i vinduet, og hvor mye den ligger over eller under målet.
  - **Feilbudsjett igjen**: en prosentandel, en varighet som "12 min, 30 sek igjen av 43 min, 12 sek" (for et forespørsels-SLO et antall dårlige forespørsler) og en stolpe med et merke ved risikoterskelen. Når budsjettet er overskredet, viser den **Budsjettet er overskredet** og hvor mye.
  - **Forbruksrate**: hvor fort budsjettet brukes de siste 60 minuttene, perioden standardregelen for raskt forbruk bruker. Blir gul over 1× og rød, med **Regelterskel nådd**, ved den laveste terskelen blant de aktiverte forbruksratereglene til SLO-et som ser 6 timer eller mindre tilbake. En time sier lite om en regel som ser flere dager tilbake, som **Slow leak**, så den sammenlignes ikke med en slik regel.
  - **Budsjettets rekkevidde**: hvor lenge budsjettet varer i det tempoet. Se [Feilbudsjetter](/docs/slo/error-budget#rekkevidden-til-budsjettet).
- **Nedbrenning av feilbudsjett**: gjenværende budsjett over det gjeldende vinduet. Se [Feilbudsjetter](/docs/slo/error-budget#forbruket-av-feilbudsjettet).
- **Nylig aktivitet**: de nyeste elementene i feeden til SLO-et.
- **SLO-detaljer**: navnet, beskrivelsen og etikettene, de eneste innstillingene som redigeres i oversikten.
- **Åpne varsler og hendelser**: det forbruksratereglene har åpent akkurat nå.
- **Burn rate rules**: terskelen til hver aktivert regel ved siden av gjeldende forbruksrate, for regler som ser 6 timer eller mindre tilbake, og hva regelen erklærer.

Når SLO-et er i et nivå i feilbudsjettpolicyen sin, viser **Oversikt** også det nivået og hva teamet har avtalt å gjøre i det: se [Feilbudsjettpolicy](/docs/slo/error-budget-policy).

Kortet **Brukes av** viser forbruksratereglene og trinnene i feilbudsjettpolicyen som virker på SLO-en, og dashbordene som viser den. Når du arkiverer eller sletter SLO-en, sies de først: reglene og trinnene forsvinner sammen med den.

### Innstillinger

Siden **Innstillinger** samler hvordan et SLO måler, med ett kort for hver ting:

| Kort | Det du endrer | Greit å vite |
| --- | --- | --- |
| **Hva den måler** | **Hva den måler**, **Tjenester**, **Latensgrense (ms)**, **Forespørselsfilter** og **Måling**, med **Rediger hva den måler**. | Et forespørsels-SLO teller forespørslene sine på nytt fra starten etter en endring. |
| **Mål** | **Mål (%)** og **Risikoterskel (%)**, med **Rediger mål**. | Viser nedetiden målet tillater, for eksempel «43 min, 12 sek nedetid per vindu på 30 dager». |
| **Samsvarsperiode** | **Vindustype**, **Vindu (dager)** og **Tidssone**, med **Rediger periode**. | Forbruksrateregler beholder tersklene sine når vinduet endres, så gå gjennom dem etterpå. |
| **Servicetid** | Hvilke timer som teller, **Servicetidens tidssone** og **Helligdager** som ikke teller, med **Rediger servicetid**. | Døgnet rundt til du endrer det. Se [Servicetid](#servicetid). |
| **Beregning av nedetid** | **Modus for flere monitorer** og **Monitorstatuser for nedetid**, med **Rediger beregning av nedetid**. | Bare SLO-er for monitoroppetid. Uten statuser teller alle ikke-operative statuser, også dem som legges til senere. |
| **Evaluering** | Bryteren **Evaluer dette SLO-et**, som lagrer så snart du slår den om. | Å slå den av ber om bekreftelse, fordi det også løser de åpne forbruksratevarslene og -hendelsene til SLO-et. |
| **Arkiver SLO** | **Arkiver** eller **Fjern fra arkivet**. | Se [Arkivere et SLO](#arkivere-et-slo). |

Etter en endring av hva det måler, målet, perioden, servicetiden eller nedetidsberegningen evaluerer OneUptime SLO-et på nytt ved neste kjøring.

### Månedsrapporten

**Månedsrapport** viser hvordan SLO-et gjorde det i hver kalendermåned de siste **3 måneder**, **6 måneder**, **9 måneder** eller **12 måneder**, eller i et kalenderår. Hver måned viser sin SLI, sin nedetid (for et forespørsels-SLO de mislykkede eller trege forespørslene, for et målings-SLO de dårlige hendelsene), andelen av feilbudsjettet den brukte, og resultatet:

| Resultat | Hva det betyr |
| --- | --- |
| Oppfylt | Måneden er over, og SLI-en nådde målet. |
| Ikke nådd | Måneden er over og nådde ikke målet, eller måneden pågår fortsatt og har allerede mer nedetid enn hele måneden tillater. |
| I rute | Måneden pågår fortsatt, og SLI-en så langt når målet. |
| Under målet | Måneden pågår fortsatt, og SLI-en så langt er under målet. |
| Ingen data | Ingenting ble målt den måneden. |

Raden **Totalt** måler hele perioden som én. Et SLO med flere monitorer får også en tabell **Per monitor**: hver monitors egen SLI i hver måned, med monitoren som kostet SLO-et mest, først. **Last ned CSV** lagrer rapporten som en fil til et regneark.

Ingenting ekstra lagres for rapporten. Hver måned regnes ut fra statushistorikken til monitorene når du åpner den, med monitorene, nedetidsstatusene og målet til SLO-et slik de er nå, så den går tilbake til før SLO-et ble opprettet. Månedene til et forespørsels-SLO kommer fra forespørslene OneUptime har telt for det, og månedene til et målings-SLO fra hendelsene fra målingen, som lagres i 400 dager. Månedene følger tidssonen til SLO-et, eller UTC når det ikke har noen. For et SLO med [servicetid](#servicetid) teller bare den i hver måned, og siden og filen sier hvilken tid det er.

API-et svarer med den samme rapporten:

```bash
curl -sS "https://oneuptime.com/api/service-level-objective/<slo-id>/monthly-report?months=12" \
  -H "ApiKey: $ONEUPTIME_API_KEY"
```

Be med `months` om 1 til 24 måneder som slutter med inneværende måned, eller om et kalenderår med `year`, for eksempel `year=2025`. For et SLO med servicetid sier svaret det også, med `serviceHours` og `serviceHoursTimezone`, og `serviceHoursExceptHolidays` når helligdager er utelatt.

## Arkivere et SLO

Arkiver et SLO du ikke lenger måler, men vil beholde, som en tjeneste som er faset ut eller fjorårets mål. Arkiver det fra **Innstillinger** → **Arkiver SLO**, eller velg SLO-er i listen og velg **Arkiver**.

Et arkivert SLO:

- er skjult i SLO-listen, statusflisene og SLO-velgerne og -listene på dashbord;
- evalueres ikke: tallene blir stående som ved siste evaluering, forbruksratereglene utløses ikke, og det sender ingen målinger;
- får de åpne forbruksratevarslene og -hendelsene sine løst;
- beholder innstillingene, historikken, reglene og eierne. Monitorreglene holder monitorlisten oppdatert, så det fortsetter med de riktige monitorene.

Arkiverte SLO-er står på siden **Arkivert**, under **Avansert** i sidemenyen til SLO-listen. Velg dem der og velg **Fjern fra arkivet** for å hente dem tilbake: de evalueres igjen ved neste kjøring, med SLI og budsjett beregnet på nytt ut fra historikken til monitorene.

Arkivering og evaluering er to separate brytere. Et SLO som var deaktivert før det ble arkivert, forblir deaktivert når du fjerner det fra arkivet: slå det på igjen med **Slå på evaluering** i banneret, eller med **Evaluer dette SLO-et** under **Innstillinger** → **Evaluering**.

| Du vil | Gjør dette |
| --- | --- |
| Slutte å måle en stund og beholde det i listen | Slå av evalueringen |
| Fase det ut, men beholde historikken og innstillingene | Arkiver det |
| Fjerne det for godt | Slett det |

## SLO-er på varsler, hendelser og monitorer

Hvert varsel og hver hendelse som en forbruksrateregel oppretter, er knyttet til SLO-et sitt:

- Siden til varselet eller hendelsen viser SLO-et under **Berørte ressurser**, med en lenke til det.
- Listene over varsler og hendelser viser SLO-et blant de berørte ressursene, og filteret **Berørte ressurser** begrenser en liste til ett SLO.
- Sidene **Varsler** og **Hendelser** til SLO-et viser dem, og merkene deres i sidemenyen teller de åpne.

OneUptime oppretter denne koblingen når en regel oppretter varselet eller hendelsen; du kan ikke legge den til for hånd, og å redigere varselet eller hendelsen fjerner den aldri.

Sidemenyen til en monitor har også en side **SLOs**: SLO-ene som måler den monitoren, så du vet hvilke mål som avhenger av den før du setter den på pause eller endrer den.

## Unge SLO-er og fyllingsindikatoren for vinduet

Et SLO med rullerende vindu som er yngre enn vinduet sitt, måles over dataene som finnes så langt: et SLO på 30 dager som ble opprettet i går, har én dag med data. Feilbudsjettet starter lite og vokser etter hvert som vinduet fylles, så de første tallene svinger mer enn de vil gjøre senere.

Så lenge det er slik, sier **Oversikt** fra: sammendraget viser en indikator **Vinduet er 23 % fylt** (**Vinduet er under 1 % fylt** den første dagen), og flisen **Feilbudsjett igjen** gjentar det under tallet sitt. Begge forsvinner når vinduet er fullt. SLO-er med kalendermåned viser dem aldri, fordi budsjettet deres dekker hele måneden fra første dag, og det gjør heller ikke SLO-er i modusen **Gjennomsnitt av monitorsekunder**, der budsjettet telles på tvers av monitorene. Et forespørsels-SLO viser dem mens OneUptime fortsatt teller de eldre forespørslene til tjenestene: se [SLO-er for forespørsler og latens](/docs/slo/request-slos#slik-telles-forespørsler). Et SLO med [servicetid](#servicetid) viser ingen av delene.

## Feilsøking

Et banner øverst på sidene til SLO-et forteller hva som hindrer det i å måle:

| Banner | Hva det betyr | Hva du gjør |
| --- | --- | --- |
| **Ingen monitorer knyttet til** | SLO-et har ingen monitorer, så det er ingenting å måle. | Knytt til monitorer, eller opprett en monitorregel. |
| **Venter på SLO-evaluering** | Monitorer er knyttet til, men den siste evalueringen hadde ingen statusdata fra dem. | Sjekk at monitorene blir sjekket. Tallene vises etter neste evaluering med data. |
| **Venter på første sjekk** | Monitorer er knyttet til, men ingenting har sjekket dem ennå: en monitor som ble opprettet for et minutt siden, eller en selvhostet sonde som ikke er koblet til. | Ingenting: SLO-et måles fra deres første sjekk. Kommer den ikke, åpne monitorene for å se hvorfor. |
| **Venter på servicetiden** | Ingenting er målt i [servicetiden](#servicetid) til SLO-et ennå: det ble for eksempel opprettet etter at den var slutt for dagen. | Ingenting: SLO-et måles fra den neste. |
| **Målingen er satt på pause** | Alle monitorene det måler, er arkivert eller har aktiv overvåking slått av. | Slå på overvåking igjen for minst én monitor, eller vent til vedlikeholdet er ferdig. |
| **Målet er utenfor tillatt område** | Målet er ikke større enn 0 og mindre enn 100. | Angi et mål som 99,9 under **Innstillinger** → **Mål**. |
| **Denne SLO-en er deaktivert** | Evalueringen er slått av. | Klikk på **Slå på evaluering**. |
| **Denne SLO-en er arkivert** | SLO-et er arkivert. | Fjern det fra arkivet under **Innstillinger**. |
| **Ikke evaluert ennå** | SLO-et er nettopp opprettet. | Vent på den første evalueringen, høyst noen minutter. |
| **Ingen tjenester valgt** | Et forespørsels-SLO har ingen tjenester, så det har ingen forespørsler å telle. | Velg tjenestene under **Innstillinger** → **Hva den måler**. |
| **Ingen latensgrense** | Et latens-SLO har ingen grense, så ingen forespørsel kan telle som rask nok. | Angi **Latensgrense (ms)** under **Innstillinger** → **Hva den måler**. |
| **Venter på forespørsler** | Ingen av tjenestene til et forespørsels-SLO har besvart en forespørsel i vinduet ennå. | Sjekk at tjenestene sender spor til OneUptime. Tallene vises etter neste evaluering som teller en forespørsel. |
| **Ingen måling å telle** | Et målings-SLO har ingen måling det kan telle: ingen er valgt, eller det er ikke angitt hvordan de gode hendelsene skilles fra de andre. | Velg målingen, og betingelsen eller verdien for de gode hendelsene, under **Innstillinger** → **Hva den måler**. |
| **Venter på målingen** | Ingen av tjenestene til et målings-SLO har sendt en hendelse av målingen i vinduet ennå. | Sjekk at tjenestene sender målingen til OneUptime, under navnet SLO-et teller. Tallene vises etter neste evaluering som teller en hendelse. |

## Neste steg

:::cards
- [Monitorer og monitorregler](/docs/slo/monitor-rules): Knytt til monitorer for hånd eller med regler.
- [SLO-er for forespørsler og latens](/docs/slo/request-slos): Mål forespørslene til en tjeneste ut fra sporene dens.
- [Feilbudsjetter](/docs/slo/error-budget): Budsjettberegningen, rekkevidden og hvordan budsjettet kommer tilbake.
- [Utgivelseskontroller](/docs/slo/release-checks): Rull tilbake en utgivelse som brenner opp feilbudsjettet.
:::
