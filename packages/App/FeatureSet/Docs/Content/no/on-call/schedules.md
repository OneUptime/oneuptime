# Vaktplaner

En vaktplan bestemmer hvem som har vakt til enhver tid. Folk bytter på i den: hver har vakt en stund, og så tar den neste over. Legg til en vaktplan i eskaleringsreglene til en vaktpolicy, så varsler policyen den som har vakt i den når det nivået kjører.

> [!NOTE]
> På OneUptime Cloud hører vaktplaner til planen **Growth** og høyere. En vaktplan som et prosjekt fortsatt har, fortsetter å varsle personene i den, gjennom eskaleringsreglene som nevner den, etter at en prøveperiode for Growth er over eller planen nedgraderes. Under **Growth** viser siden **Vaktplaner** derfor merknaden om planen med vaktplanene som fortsatt er satt opp under, der du kan slette dem. Å opprette eller endre en vaktplan krever **Growth**.

:::cards
- [Hvem som bytter på](#hvem-som-bytter-på): Opprett en vaktplan med den første rotasjonen.
- [Lag](#lag): Stable rotasjoner, begrens vakttimene og legg til reservedekning.
- [Når noen er borte](#når-noen-er-borte): Hopp over noen i rotasjonen til de er tilbake.
- [Helligdager](#helligdager): Legg inn teamets helligdager én gang, og gi et lag fri på dem.
- [Vakttider](#vakttider): Angi at en vaktplan bare skal ha noen på vakt i lagenes aktive timer.
- [API og Terraform](#opprett-vaktplaner-med-api-et-eller-terraform): Opprett vaktplaner og rotasjonene deres som kode.
:::

## Hvem som bytter på

Når du oppretter en vaktplan på siden **Vaktplaner**, spør skjemaet om **Navn** og **Hvem bytter på å ha vakt?**. Personene du velger, blir det første laget i vaktplanen, **Layer 1**, med vakt døgnet rundt.

:::steps
1. Gå til **Vakt** > **Vaktplaner**, og klikk på **Opprett vaktplan**.
2. Skriv inn et **Navn**. Et navn som en annen vaktplan i prosjektet allerede har, avvises uavhengig av store og små bokstaver og mellomrom, slik at hver velger skiller vaktplanene fra hverandre.
3. Klikk på **Legg til bruker** under **Hvem bytter på å ha vakt?**, og velg personene i den rekkefølgen de bytter på.
4. Åpne eventuelt **Flere felt** for å endre hvor lenge hver vakt varer, tidssonen, beskrivelsen eller etikettene.
5. Klikk på **Opprett vaktplan**. Den nye vaktplanen åpnes deretter på siden **Lag**, der du kan endre rotasjonen eller legge til flere lag.
:::

Personene bytter på én om gangen, og den første har vakt så snart vaktplanen er opprettet:

```mermaid title="Layer 1 med tre personer og vakter på 1 uke"
flowchart TB
    alice["Alice<br/>uke 1"] -->|"overlevering"| bob["Bob<br/>uke 2"]
    bob -->|"overlevering"| carol["Carol<br/>uke 3"]
    carol -->|"tilbake til den første"| alice
```

**Hvem bytter på å ha vakt?** er valgfritt. Lar du det stå tomt, starter vaktplanen uten lag: den setter ingen på vakt før du legger til et lag på siden **Lag**. Den siden åpnes med **Layer 1** klar til å fylles ut, og ingenting lagres før du klikker **Lagre endringer**. Spørsmålet stilles bare til dem som kan legge til lag.

Alt annet ligger under **Flere felt**, slått sammen til du åpner det:

| Felt | Hva det gjør |
| --- | --- |
| **Hver vakt varer** | **1 dag**, **1 uke**, **2 uker** eller **1 måned**, og **1 uke** hvis du ikke endrer det. Det spørres om så snart noen bytter på. Hver person har vakt så lenge, og så tar den neste over, på det tidspunktet på dagen da vaktplanen ble opprettet. |
| **Tidssone** | Tidssonen overleveringstider og vakttimer holdes i. Den starter på din. Endres den senere, blir hvert klokkeslett stående slik det står: en overlevering klokken 09:00 blir værende klokken 09:00, og et tidsrom på mandag blir værende på mandag. Hver tidssone følger de gjeldende reglene i sin region: America/Vancouver (British Columbia) holder seg på UTC-7 hele året fra 2026. |
| **Beskrivelse** | Notater om vaktplanen. |
| **Etiketter** | Etiketter for å finne og gruppere vaktplanen. |

Så lenge noen bytter på og ingenting under **Flere felt** er endret, sier den sammenslåtte overskriften hva som vil skje: hver person har vakt i en uke, og så tar den neste over.

Også noen som er invitert til prosjektet, men ennå ikke har blitt medlem, kan bytte på å ha vakt, men ingenting varsler vedkommende før invitasjonen er godtatt, og vedkommende får ikke vite noe. Turen er et hull i dekningen, og kanalene og feeden til hver vaktpolicy som varsler vaktplanen, sier det, med navnet som ble skrevet inn med invitasjonen, aldri med e-postadressen: "⚠️ Nobody is paged for Payments through schedule Primary until tomorrow at 5:50 PM, when @bob takes over: Ivy is on call but hasn't joined the project yet." `/oneuptime oncall` i Slack og `oncall` i Microsoft Teams sier det også. Når vedkommende blir medlem, når varslene fram, vedkommende får vite hvilke vaktpolicyer som varsler vedkommende nå, og kanalene får "📞 Ivy has joined the project and is now on call for Payments until tomorrow at 5:50 PM, then @bob." Fram til da viser [Beredskap og rapporter](/docs/on-call/readiness) vedkommende, med hva som må gjøres.

## Lag

Rotasjonen i en vaktplan består av lag, på siden **Lag**. Lagene leses ovenfra og ned: det øverste laget med noen på vakt er det som varsler, så legg hovedrotasjonen øverst og reservedekningen under.

```mermaid title="Det øverste laget med noen på vakt er det som varsler"
flowchart TB
    start["Et nivå varsler vaktplanen"] --> first{"Noen på vakt<br/>i det øverste laget?"}
    first -->|"Ja"| pageTop["Varsle den personen"]
    first -->|"Nei"| next{"Noen på vakt<br/>i neste lag?"}
    next -->|"Ja"| pageNext["Varsle den personen"]
    next -->|"Nei"| gap["Ingen varsles<br/>et hull i dekningen"]
```

**Legg til lag** legger til et lag som starter slik det første gjør: på vakt fra nå, hver person i en uke, døgnet rundt. Utvid et lag for å legge til personer i det, og for å endre når det starter, hvor ofte det overleverer, når det overleverer første gang og timene det har vakt:

| Felt | Hva det angir |
| --- | --- |
| **Lagnavn** | Hva laget dekker, for eksempel "Primær på hverdager". |
| **Frekvens** | Hvor lenge hver tur varer: **Daglig**, **Ukentlig** eller **Egendefinert**, som settes under **Bytt hver**. |
| **Overleveringsdag og -tid** | Når hver tur går videre til neste person: en dag og et klokkeslett for turer som telles i uker, ellers bare **Overleveringstid**. |
| **Aktive timer** | Timene laget har vakt, i vaktplanens tidssone: **24/7**, **Arbeidstid (man–fre, 9:00–17:00)**, **Ukedagskvelder og helger**, **Bare ukedager** eller **Egendefinert**, for **Bestemte tidspunkter på dagen** eller **Bestemte tidspunkter i uken**. Utenfor dem tar lavere lag over. |
| **Helligdager** | En helligdagskalender med helligdager laget har fri på, eller **Ingen: har vakt også på helligdager**. Se [Helligdager](#helligdager). |
| **Gjeldende fra** | Under **Flere felt**: når den første personen i laget får vakt. |

Et tidsrom under **Bestemte tidspunkter i uken** går fra dagen og klokkeslettet under **Fra:** til dagen og klokkeslettet under **Til:**, og dagene det viser, er dagene det har vakt. Et tidsrom der tidene faller på andre dager enn dem det ble lagret med, for eksempel et som er skrevet gjennom API-et med tidene datert på andre dager, eller et som ble lagret før vaktplanens tidssone ble endret, er merket med **Aktive timer å sjekke** på laget sitt og viser under seg hvilke dager det ble lagret som. Det har fortsatt vakt de viste dagene, og **Lagre endringer** holder det der: velg dagene du mener, før du lagrer.

Med aktive timer er hvert tidsrom en vakt for seg. Fra 17:00 til 07:00 er én vakt, som slutter klokken 07:00 neste morgen: i **Tidslinje for vaktplaner**, i e-postene, i mobilappen og i Slack og Microsoft Teams likt, i vaktplanens tidssone og også de nettene klokken stilles om. Turen til en person er alle tidsrommene vedkommende har frem til neste overlevering, og vedkommende får beskjed én gang hver vei: "You are now on-call" når det første tidsrommet i turen begynner, med når det tidsrommet slutter og når turen gjør det, og "You are no longer on-call" når det siste tidsrommet slutter, ikke ved hvert tidsrom. Vil du bli påminnet før hvert tidsrom, velger du et tidspunkt under **Påminn meg før vakter**, slik [Kalenderfeeder](/docs/on-call/calendar-feeds#påminnelser-og-meldinger-om-ny-tildeling) beskriver. Har noen andre vakt mellom to av tidsrommene, gjennom en overstyring eller et lavere lag, eller gir en endring av lagene det neste tidsrommet til noen andre, er det en overlevering og meldes som en. Vakttiden registreres fortsatt tidsrom for tidsrom, og kanalene og feeden til vaktpolicyen sier fortsatt hver gang hvem som har vakt.

For å endre hvilket lag som kommer først, bruker du pilene på kortet til et lag: **Flytt lag opp (høyere prioritet)** eller **Flytt lag ned (lavere prioritet)**.

Endringer i hvem som bytter på, venter til du lagrer dem, så du kan gjøre flere og sjekke dem før noens vakt flyttes. Dra personer i en ny rekkefølge, legg til eller fjern personer, flytt et lag opp eller ned eller slett et, og siden viser hver endring før den er lagret:

- Den du la til, er merket **Ny**, og den du dro til en ny plass, **Flyttet**. Personene du fjernet, står under **Fjernes når du lagrer**, hver med **Angre**.
- Et lag du sletter, viser at det slettes når du lagrer, med **Angre**.
- Hvert lag og den endelige vaktplanen viser rotasjonen slik den blir. Den endelige vaktplanen er merket **Inneholder ulagrede endringer**.
- En linje nederst på siden nevner endringene, med **Lagre endringer** og **Forkast**.

**Lagre endringer** lagrer alle endringene på én gang. Hvem som har vakt, regnes så ut én gang, for lagene slik de er lagret: Den som går på eller av vakt, eller er neste, får beskjed én gang, ikke én gang per endring. **Forkast** setter lagene tilbake slik de sist ble lagret. Hvis du forlater siden før du lagrer, blir du spurt først: **Lagre endringer** lagrer og forlater deretter siden, **Fortsett å redigere** blir på siden, og **Forkast endringer** forlater den uten å lagre.

Hvis noen andre endret lagene etter at du åpnet siden, lagres ikke endringene dine over deres. Linjen sier fra, og **Last inn lag på nytt** viser lagene slik de er nå, så du kan gjøre endringene dine på nytt. Et lag som legges til med **Legg til lag**, og en endring i innstillingene for et lag, venter også på **Lagre endringer**.

Hver person har sin egen farge, så du kan følge personen med et blikk: i hvert lag, i den endelige vaktplanen og overstyringene i den, og på **Tidslinje for vaktplaner**. I en vaktplan med opptil åtte personer har ingen to samme farge, og når du legger til noen, endres aldri fargen til de andre.

## Når noen er borte

Når noen drar på ferie, hopper du over dem til de er tilbake. Utvid et lag på vaktplanens side **Lag**, og klikk på **Hopp over til…** ved siden av navnet deres. Det åpner skjemaet for fravær med dem under **Hvem er borte?**, **Neste person i rotasjonen** under **Hvem dekker?** og **Starter** fra nå: sett **Slutter** til når de er tilbake, og lagre. **Gjelder for** sier hvor de hoppes over, og starter på **Denne vaktplanen**. Velg **Alle policyer** for noen som er helt borte, eller én policy som bruker vaktplanen. Har personen allerede fravær da, sier skjemaet det ved siden av tidspunktene mens du velger dem, med **Rediger den overstyringen** for å endre den andre i stedet.

Mens de er borte:

- Hver av vaktene deres går til neste person i laget som ikke er borte: i denne vaktplanen, eller med **Alle policyer** i alle vaktplaner de er med i. Ingen andres vakter flytter seg, og deres egne er deres igjen så snart de er tilbake.
- Hvis alle i et lag er borte, har laget ingen på vakt, og lagene under tar over. Laget viser **Alle i dette laget er borte akkurat nå**.
- Med **Alle policyer** blir de også hoppet over av eskaleringsregler som varsler dem direkte eller gjennom et team. Kjøringen av policyen viser at de er borte, og til når.
- Raden deres i laget viser når de er tilbake, og den endelige vaktplanen og **Tidslinje for vaktplaner** viser hvem som har hver av vaktene deres. I kalenderen til den endelige vaktplanen er hver av disse vaktene merket **⇄** og nevner begge personene: hvem som har vakt, og hvem sin vakt det er.

Velger du i stedet noen under **Hvem dekker?**, er det den personen og ikke rotasjonen som tar vaktene deres: i denne vaktplanen, eller med **Alle policyer** alle varslene deres, fra alle vaktplaner og alle policyer.

Fravær som legges til på denne måten, står på vaktplanens side **Overstyringer** sammen med alle andre overstyringer som endrer hvem som har vakt her. Siden viser også hva hver av dem ellers endrer. Fraværet står også blant vaktplanens brukeroverstyringer på siden **Lag**. Begge steder får **Avslutt nå** dem tilbake tidligere. Er teamets rolle begrenset til det teamet eier, eller til noen etiketter, tilbyr **Gjelder for** bare det du kan legge til overstyringer på. Er det flere policyer og ikke vaktplanen, krysser du dem av under **Vaktpolicyer**, med én overstyring per policy. **Hopp over til…** er bare låst og sier hvorfor der du ikke kan på noen av dem. Se [Brukeroverstyringer](/docs/on-call/user-overrides).

Via API-et hopper en brukeroverstyring (`/api/on-call-duty-policy-user-override`) som opprettes uten `routeAlertsToUserId`, over personen i `overrideUserId` fra `startsAt` til `endsAt`, i vaktplanen i `onCallDutyPolicyScheduleId`, eller overalt hvis feltet utelates.

**Oversikt** for en vaktplan har kortet **Brukes av**: vaktpolicyene der eskaleringsreglene varsler den som har vakt, med reglene som gjør det. Gjør ingen det, sier kortet det og lenker til vaktpolicyene. Når du sletter vaktplanen, på siden dens eller fra listen, sies det først hvilke policyer som varsler via den. Policyer du ikke kan åpne, telles, men navngis ikke. En vaktplan som har samme navn som en annen vaktplan fra før navn måtte være forskjellige, er merket med **Samme navn som en annen vaktplan** i listen **Vaktplaner**, som viser hvor mange det er: sammenlign lagene deres, og gi så én av dem nytt navn med **Gi nytt navn** på raden til vaktplanen.

## Helligdager

Helligdager legges inn én gang, i en helligdagskalender, i stedet for som en overstyring for hver person på hver helligdag:

:::steps
1. Gå til **Vakt** > **Helligdagskalendere**, og klikk på **Opprett Helligdagskalender**. Gi den et **Navn**, for eksempel "Danmark".
2. Klikk på **Legg til Helligdag** på siden til kalenderen for hver helligdag, med **Navn** og **Første dag**, og fyll ut **Siste dag** for en helligdag som varer mer enn én dag.
3. Utvid et lag på siden **Lag** til en vaktplan, velg kalenderen under **Helligdager**, og klikk på **Lagre endringer**.
:::

I stedet for at helligdagene skrives inn, kan en kalender følge en offentlig helligdagskalender: under **Kalenderlenke** på siden til kalenderen klikker du på **Legg til lenke** og limer inn iCal-lenken (.ics) til den kalenderen. OneUptime leser den med en gang og deretter hver dag, og beholder heldagshendelsene som helligdager, så neste års helligdager er der uten at noen må skrive dem inn. Lenken lagres kryptert og vises aldri igjen: kortet viser nettstedet den leses fra, når den sist ble lest, og hva som gikk galt hvis en lesing mislyktes.

En kalender deles av hele prosjektet: vaktplanene til alle team kan følge den. Derfor krever det en tillatelse for vaktplaner [med omfang over alle ressursene i prosjektet](/docs/permissions/index#omfang-hvor-langt-en-tillatt-rettighet-rekker) å opprette, redigere eller slette en kalender, eller en helligdag i den. Er rollen din begrenset til det du eier, eller til noen etiketter, er knappene låst og sier hvorfor; du ser fortsatt alle kalenderne og kan velge en til et lag i dine egne vaktplaner.

På hver helligdag, fra dagen begynner til den slutter på vaktplanens klokke, har ingen i laget vakt:

- Lagene under det tar over, slik de gjør utenfor de aktive timene. Er det ikke noe lag under, varsles ingen.
- Turene går videre som vanlig: en helligdag flytter ingens tur.
- Den som blir med i laget senere, har fri på helligdagene med en gang, uten at noe må legges til for vedkommende.
- Kortet til laget nevner kalenderen, og laget, den endelige vaktplanen, **Tidslinje for vaktplaner** og kalenderfeedene utelater helligdagene.

Et lag med vakt mandag til fredag fra 08:00 til 16:00 i Europe/Copenhagen, som har fri på helligdagene i en kalender med 25. desember, har for eksempel ingen på vakt fredag 25. desember 2026, og har vakt igjen fra 08:00 mandag 28. desember. En vaktregel som bare tilkaller i arbeidstiden, kan utelate de samme helligdagene: se [Varselregler og innstillinger](/docs/alerts/settings) og [Hendelsesinnstillinger og automatisering](/docs/incidents/settings). Det kan [servicetiden](/docs/slo/introduction#servicetid) til et SLO eller en statusside også.

## Vakttider

En vaktplan dekker døgnet rundt med mindre noe annet er angitt: All tid der ingen har vakt i den, er et hull i dekningen. For et team som bare har vakt i kontortiden, og der lagene er aktive mandag til fredag fra 08:00 til 16:00, blir dermed hver kveld og hver helg et hull.

For å bare ha noen på vakt i lagenes aktive timer åpner du **Oversikt** for vaktplanen og slår på **Bare i lagenes aktive timer** på kortet **Vakttider**. Innstillingen lagres så snart du slår den om, og den er av for alle vaktplaner til du slår den på. Vaktplanens vakttider er da timene der minst ett av lagene er aktivt: hvert lags **Aktive timer**, fra laget starter, uten lagets **Helligdager**. Utenfor dem er det utenfor vakttid, og ingen skal ha vakt:

- Den endelige vaktplanen viser **Utenfor vakttid** og til når, i stedet for et hull, og teller bare vakttidene når den sier hvor mye som er dekket.
- **Tidslinje for vaktplaner** tegner ikke noe hull utenfor vakttidene, og viser **Utenfor vakttid** under navnet på vaktplanen.
- Listen **Vaktplaner** og vaktpolicyene som varsler via vaktplanen, viser også **Utenfor vakttid**, og oppsettets helse teller den ikke som en vaktplan uten noen på vakt.
- Et hull innenfor vakttidene er fortsatt et hull, og det varsles om som før.

Ingen varsling går tapt på grunn av tid utenfor vakttid. Når en varsling går gjennom alle eskaleringsreglene uten å nå noen mens en vaktplan som reglene varsler via, er utenfor vakttid, venter kjøringen som **Venter**, sier når varslingen starter, og varsler igjen fra den første eskaleringsregelen når vakttiden til vaktplanen begynner. Blir hendelsen eller varselet bekreftet eller løst først, avsluttes kjøringen uten å varsle. En testvarsling venter ikke: Den viser hva en varsling ville gjort nå.

Vakttider som ikke begynner igjen innen 62 dager, er ikke tid utenfor vakttid: Har ingen vakt da, er det et hull. Så lenge en vaktplan dekker døgnet rundt, sier den endelige vaktplanen og siden **Lag** når hullene ligger utenfor lagenes aktive timer, med en lenke til bryteren.

## Opprett vaktplaner med API-et eller Terraform

Vaktplaner er ressursen `/api/on-call-duty-policy-schedule`; lagene deres og personene i dem er ressursene `/api/on-call-duty-schedule-layer` og `/api/on-call-duty-schedule-layer-user`.

- Å opprette en vaktplan med `firstLayerUsers` (en liste med bruker-ID-er, i den rekkefølgen de bytter på) i `miscDataProps` gir den det første laget, slik dashbordet gjør: **Layer 1**, på vakt fra nå, døgnet rundt. `firstLayerRotation` sier hvor lenge hver vakt varer, som en rotasjon som `{"_type": "Recurring", "value": {"intervalType": "Week", "intervalCount": 1}}`; uten den en uke. Hver bruker må være medlem av prosjektet, og den som kaller, må ha lov til å opprette lag, ellers blir ikke vaktplanen opprettet.
- En vaktplan som opprettes uten dem, har ingen lag, som før; Terraforms ressurs for vaktplaner sender dem ikke.
- Et lag som opprettes uten `rotation`, overleverer hver uke, og et lag uten `restrictionTimes` har vakt døgnet rundt, slik et nytt lag i dashbordet begynner.
- Helligdagskalendere er ressursen `/api/holiday-calendar`, og helligdagene deres ressursen `/api/holiday`: `startsOn` og `endsOn` for en helligdag er datoer som `2026-12-25`, og `calendarUrl` for en kalender, iCal-lenken, kan skrives, men leses aldri tilbake. `holidayCalendarId` for et lag er kalenderen med helligdagene det har fri på; `null` gir det vakt på helligdager igjen.
- `coversOnlyActiveHours` for en vaktplan, `false` med mindre den settes, er `true` når noen bare skal ha vakt i lagenes aktive timer. `rosterOffHoursUntil` er skrivebeskyttet: Mens vaktplanen er utenfor vakttid, er det når vakttiden begynner.
- `restrictionTimes` for et lag, de aktive timene, angir typen under `restrictionType`: `None` (vakt døgnet rundt), `Daily` eller `Weekly`. `restictionType`, den eldre stavemåten uten den andre "r"-en, leses også, og hvert svar har typen under begge, så en klient eller en Terraform-konfigurasjon skrevet med en av dem fortsatt virker; laget lagres med `restrictionType`. `restictionType` i svar er foreldet: svar har det til den første hovedversjonen som utgis 1. juni 2027 eller senere, og skrivinger vil alltid lese det. Skriv `restrictionType`.
- Et `Weekly`-tidsrom, `{"startDay", "startTime", "endDay", "endTime"}`, har vakt de dagene det nevner: `startTime` og `endTime` må falle på `startDay` og `endDay` i vaktplanens tidssone. Et tidsrom der tiden faller på en annen dag, avvises med en `400` som nevner tidsrommet, dagen tiden faller på, og et tidspunkt på den nevnte dagen som kan sendes i stedet. En dag som utelates, er dagen tiden faller på. Et tidsrom som sendes tilbake nøyaktig slik laget har det, vurderes ikke på nytt, så en klient som leser et lag og skriver det tilbake, avvises ikke av den grunn. I en vaktplan uten tidssone, der tidene leses i UTC, avvises et tidspunkt bare når det ikke faller på dagen sin i noen tidssone.
- En oppgradering av OneUptime flytter hvert lagret tidsrom der tidene faller på andre dager enn dem det nevner, og ikke på de dagene i noen tidssone, over til dagene det nevner, på samme klokkeslett, og finner på nytt ut hvem som har vakt. Et tidsrom der tidene faller på dagene sine i en annen tidssone, slik de kan for et tidsrom som er satt i en annen sone eller lagret før vaktplanens tidssone ble endret, blir stående uendret, så det varsler som før, og merkes med **Aktive timer å sjekke**.
- Endres `timezone` for en vaktplan fra én sone til en annen, flyttes `startsAt`, `handOffTime` og `restrictionTimes` for lagene over på den nye sonens klokke: hver viser samme dato, dag og klokkeslett der som før. Får en vaktplan sin første tidssone, eller fjernes den, beholdes tidspunktene som de er.
- En skriving som ville gi et lag vakt på intet tidspunkt, avvises med en `400` som nevner nøkkelen: en type som mangler, er ukjent eller er forskjellig under de to stavemåtene (en oppdatering tar den som avviker fra lagets nåværende type); et `Daily`-tidsrom der `startTime` og `endTime` ikke er datoer og klokkeslett (`"09:00"` alene avvises); en `Weekly`-begrensning uten `weeklyRestrictionTimes`; eller et tidsrom som åpner og lukker på samme tidspunkt. En `rotation` der `intervalType` ikke er `Hour`, `Day`, `Week`, `Month` eller `Year`, avvises på samme måte.
- Et lag som ble lagret før disse skrivingene ble avvist, uten en type som ble lest, hadde aldri vakt. En oppgradering av OneUptime leser hvert slikt lag etter timene det inneholder, lagrer det slik og finner på nytt ut hvem som har vakt i vaktplanen, så personene i det varsles fra da av og får beskjed om det.
- En endring i lagene i en vaktplan og personene i dem, gjort med API-et eller Terraform, meldes som én endring: Hvem som har vakt, regnes ut når lagene ikke er endret på et halvt minutt, og den som går på eller av vakt, eller er neste, får beskjed én gang, ikke én gang per lag eller person som skrives. Varsler går til den lagene setter på vakt så snart hver endring er lagret.
- For å endre på én gang hvem som tar vakter i lagene i en vaktplan, slik **Lagre endringer** på siden **Lag** gjør, leser du lagene med `GET /api/on-call-duty-policy-schedule/<schedule-id>/layers` og sender dem tilbake, endret, til `POST /api/on-call-duty-policy-schedule/<schedule-id>/save-layers`. De nevner hvert lag vaktplanen beholder, det med høyest prioritet først, hvert med personene sine i vaktrekkefølge: den som allerede er i et lag, med sin `layerUserId`, den som legges til, bare med `userId`. `deletedLayerIds` nevner lagene som skal slettes.
- En lagring skrives helt eller ikke i det hele tatt, og hvem som har vakt, regnes ut én gang, med en gang. En som gjøres etter at noen andre har endret lagene, avvises med 409, fordi `basedOnVersion` ikke lenger er lagenes: les lagene på nytt, og gjør endringen på det som er der nå. Terraform-ressursen `oneuptime_on_call_schedule_layers` lagrer lagene i en vaktplan på denne måten.

```bash
curl -X POST https://oneuptime.com/api/on-call-duty-policy-schedule \
  -H "apikey: $ONEUPTIME_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{
    "data": {
      "projectId": "<project-id>",
      "name": "Primary on-call",
      "timezone": "Europe/Berlin"
    },
    "miscDataProps": {
      "firstLayerUsers": ["<user-id-1>", "<user-id-2>", "<user-id-3>"],
      "firstLayerRotation": {"_type": "Recurring", "value": {"intervalType": "Week", "intervalCount": 1}}
    }
  }'
```

```bash
curl -X POST https://oneuptime.com/api/on-call-duty-schedule-layer \
  -H "apikey: $ONEUPTIME_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{
    "data": {
      "name": "Nights",
      "onCallDutyPolicyScheduleId": "<schedule-id>",
      "startsAt": "2026-11-23T08:00:00.000Z",
      "handOffTime": "2026-11-30T08:00:00.000Z",
      "rotation": {"_type": "Recurring", "value": {"intervalType": "Week", "intervalCount": {"_type": "PositiveNumber", "value": 1}}},
      "restrictionTimes": {"_type": "RestrictionTimes", "value": {
        "restrictionType": "Daily",
        "dayRestrictionTimes": {
          "startTime": {"_type": "DateTime", "value": "2026-01-05T17:00:00+01:00"},
          "endTime": {"_type": "DateTime", "value": "2026-01-05T07:00:00+01:00"}
        }
      }}
    }
  }'
```

```bash
curl -X PUT https://oneuptime.com/api/on-call-duty-schedule-layer/<layer-id> \
  -H "apikey: $ONEUPTIME_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{
    "data": {
      "restrictionTimes": {"_type": "RestrictionTimes", "value": {
        "restrictionType": "Weekly",
        "weeklyRestrictionTimes": [{
          "startDay": "Monday",
          "startTime": {"_type": "DateTime", "value": "2026-01-05T09:00:00+01:00"},
          "endDay": "Friday",
          "endTime": {"_type": "DateTime", "value": "2026-01-09T17:00:00+01:00"}
        }]
      }}
    }
  }'
```

```bash
curl https://oneuptime.com/api/on-call-duty-policy-schedule/<schedule-id>/layers \
  -H "apikey: $ONEUPTIME_API_KEY"

curl -X POST https://oneuptime.com/api/on-call-duty-policy-schedule/<schedule-id>/save-layers \
  -H "apikey: $ONEUPTIME_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{
    "basedOnVersion": "<the version the read answered>",
    "layers": [
      {
        "layerId": "<layer-id>",
        "users": [
          {"layerUserId": "<row-of-user-2>", "userId": "<user-id-2>"},
          {"layerUserId": "<row-of-user-1>", "userId": "<user-id-1>"},
          {"userId": "<user-id-4>"}
        ]
      }
    ],
    "deletedLayerIds": []
  }'
```

## Neste steg

:::cards
- [Eskaleringsregler](/docs/on-call/escalation-rules): La et nivå i en vaktpolicy varsle denne vaktplanen.
- [Tidslinje for vaktplaner](/docs/on-call/schedule-timeline): Se alle vaktplanene side om side, med hull i dekningen.
- [Kalenderfeeder](/docs/on-call/calendar-feeds): Få vakter inn i Google Kalender, Outlook eller Apple Kalender.
- [Slik når man meg](/docs/notifications/on-call-rules): Bestem hvordan en varsling når deg mens du har vakt.
:::
