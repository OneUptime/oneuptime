# Vagtplaner

En vagtplan bestemmer, hvem der har vagt på ethvert tidspunkt. Folk skiftes i den: hver har vagt et stykke tid, og så tager den næste over. Føj en vagtplan til en vagtpolitiks eskaleringsregler, så tilkalder politikken den, der har vagt i den, når det niveau kører.

> [!NOTE]
> På OneUptime Cloud hører vagtplaner til planen **Growth** og derover. En vagtplan, som et projekt stadig har, bliver ved med at tilkalde personerne i den, via de eskaleringsregler, der nævner den, efter at en Growth-prøveperiode slutter, eller planen sænkes. Under **Growth** viser siden **Vagtplaner** derfor bemærkningen om planen med de vagtplaner, der stadig er sat op, nedenunder, hvor du kan slette dem. At oprette eller ændre en vagtplan kræver **Growth**.

:::cards
- [Hvem der skiftes](#hvem-der-skiftes): Opret en vagtplan med dens første rotation.
- [Lag](#lag): Stabl rotationer, begræns vagttimerne, og tilføj reservedækning.
- [Når nogen er fraværende](#når-nogen-er-fraværende): Spring nogen over i rotationen, til de er tilbage.
- [Helligdage](#helligdage): Registrér dit teams helligdage én gang, og tag et lag af vagt på dem.
- [Vagttider](#vagttider): Angiv, at en vagtplan kun skal have nogen på vagt i lagenes aktive timer.
- [API og Terraform](#opret-vagtplaner-med-apiet-eller-terraform): Opret vagtplaner og deres rotationer som kode.
:::

## Hvem der skiftes

Når du opretter en vagtplan på siden **Vagtplaner**, beder formularen om dens **Navn** og **Hvem skiftes til at have vagt?**. De personer, du vælger, bliver vagtplanens første lag, **Layer 1**, med vagt døgnet rundt.

:::steps
1. Gå til **Vagt** > **Vagtplaner**, og klik på **Opret vagtplan**.
2. Indtast et **Navn**. Et navn, som en anden vagtplan i projektet allerede har, afvises, uanset store og små bogstaver og mellemrum, så vagtplanerne kan skelnes fra hinanden i enhver vælger.
3. Klik under **Hvem skiftes til at have vagt?** på **Tilføj bruger**, og vælg personerne i den rækkefølge, de skiftes.
4. Åbn eventuelt **Flere felter** for at ændre, hvor længe hver tørn varer, tidszonen, beskrivelsen eller etiketterne.
5. Klik på **Opret vagtplan**. Den nye vagtplan åbner derefter på sin side **Lag**, hvor du kan ændre rotationen eller tilføje flere lag.
:::

Personerne skiftes én ad gangen, og den første har vagt, så snart vagtplanen er oprettet:

```mermaid title="Layer 1 med tre personer og tørne på 1 uge"
flowchart TB
    alice["Alice<br/>uge 1"] -->|"overdragelse"| bob["Bob<br/>uge 2"]
    bob -->|"overdragelse"| carol["Carol<br/>uge 3"]
    carol -->|"tilbage til den første"| alice
```

**Hvem skiftes til at have vagt?** er valgfrit. Lader du det stå tomt, starter vagtplanen uden lag: den sætter ingen på vagt, før du tilføjer et lag på dens side **Lag**. Den side åbner med **Layer 1** klar til at blive udfyldt, og intet gemmes, før du klikker på **Gem ændringer**. Spørgsmålet stilles kun til dem, der må tilføje lag.

Alt andet ligger under **Flere felter**, foldet sammen, indtil du åbner det:

| Felt | Hvad det gør |
| --- | --- |
| **Hver tørn varer** | **1 dag**, **1 uge**, **2 uger** eller **1 måned**, og **1 uge**, medmindre du ændrer det. Det spørges om, så snart nogen skiftes. Hver person har vagt så længe, og så tager den næste over, på det tidspunkt af dagen, hvor vagtplanen blev oprettet. |
| **Tidszone** | Den tidszone, overdragelsestider og vagttimer holdes i. Den starter på din. Ændrer du den senere, bliver hvert klokkeslæt stående, som det står: en overdragelse kl. 09:00 forbliver kl. 09:00, og et tidsrum om mandagen forbliver om mandagen. Hver tidszone følger sin regions gældende regler: America/Vancouver (British Columbia) forbliver på UTC-7 hele året fra 2026. |
| **Beskrivelse** | Noter om vagtplanen. |
| **Etiketter** | Etiketter til at finde og gruppere vagtplanen. |

Så længe nogen skiftes, og intet under **Flere felter** er ændret, siger den sammenfoldede overskrift, hvad der vil ske: hver person har vagt i en uge, og så tager den næste over.

Også en, der er inviteret til projektet, men endnu ikke er blevet medlem, kan skiftes til at have vagt, men intet tilkalder vedkommende, før invitationen er accepteret, og vedkommende får intet at vide. Tørnen er et hul i dækningen, og kanalerne og feedet for hver vagtpolitik, der tilkalder vagtplanen, siger det og nævner vedkommende ved det navn, der blev skrevet med invitationen, aldrig ved e-mailadressen: "⚠️ Nobody is paged for Payments through schedule Primary until tomorrow at 5:50 PM, when @bob takes over: Ivy is on call but hasn't joined the project yet." `/oneuptime oncall` i Slack og `oncall` i Microsoft Teams siger det også. Når vedkommende bliver medlem, når tilkaldelser frem, vedkommende får at vide, hvilke vagtpolitikker der tilkalder vedkommende nu, og kanalerne får "📞 Ivy has joined the project and is now on call for Payments until tomorrow at 5:50 PM, then @bob." Indtil da viser [Parathed og rapporter](/docs/on-call/readiness) vedkommende, med hvad der skal gøres.

## Lag

En vagtplans rotation består af lag, på dens side **Lag**. Lag læses oppefra og ned: det øverste lag med en person på vagt er det, der tilkalder, så læg hovedrotationen øverst og reservedækningen under den.

```mermaid title="Det øverste lag med en person på vagt er det, der tilkalder"
flowchart TB
    start["Et niveau tilkalder vagtplanen"] --> first{"Nogen på vagt<br/>i det øverste lag?"}
    first -->|"Ja"| pageTop["Tilkald den person"]
    first -->|"Nej"| next{"Nogen på vagt<br/>i det næste lag?"}
    next -->|"Ja"| pageNext["Tilkald den person"]
    next -->|"Nej"| gap["Ingen tilkaldes<br/>et hul i dækningen"]
```

**Tilføj lag** tilføjer et lag, der starter som det første: på vagt fra nu, hver person i en uge, døgnet rundt. Fold et lag ud for at tilføje personer til det og for at ændre, hvornår det starter, hvor ofte det overdrager, hvornår det overdrager første gang, og de timer, det har vagt:

| Felt | Hvad det angiver |
| --- | --- |
| **Lagnavn** | Hvad laget dækker, fx "Primær på hverdage". |
| **Kadence** | Hvor længe hver tur varer: **Dagligt**, **Ugentligt** eller **Brugerdefineret**, som angives under **Skift hver**. |
| **Overdragelsesdag og -tidspunkt** | Hvornår hver tur går videre til den næste person: en dag og et tidspunkt for ture, der tælles i uger, ellers kun **Overdragelsestidspunkt**. |
| **Aktive timer** | De timer, laget har vagt, i vagtplanens tidszone: **24/7**, **Arbejdstid (man–fre, 9:00–17:00)**, **Hverdagsaftener og weekender**, **Kun hverdage** eller **Brugerdefineret**, for **Bestemte tidspunkter på dagen** eller **Bestemte tidspunkter i ugen**. Uden for dem tager lavere lag over. |
| **Helligdage** | En helligdagskalender, på hvis helligdage laget har fri, eller **Ingen: også på vagt på helligdage**. Se [Helligdage](#helligdage). |
| **Gældende fra** | Under **Flere felter**: hvornår den første person i laget får vagt. |

Et tidsrum under **Bestemte tidspunkter i ugen** løber fra dagen og klokkeslættet under **Fra:** til dagen og klokkeslættet under **Til:**, og de dage, det viser, er de dage, det har vagt. Et tidsrum, hvis tider falder på andre dage end dem, det blev gemt med, såsom et, der er skrevet via API'et med tiderne dateret på andre dage, eller et, der blev gemt, før vagtplanens tidszone blev ændret, er markeret med **Aktive timer at tjekke** på sit lag og viser under sig, hvilke dage det blev gemt som. Det har fortsat vagt de viste dage, og **Gem ændringer** holder det dér: vælg de dage, du mener, før du gemmer.

Med aktive timer er hvert tidsrum en vagt for sig. Fra 17:00 til 07:00 er én vagt, der slutter kl. 07:00 næste morgen: i **Tidslinje for vagtplaner**, i e-mailene, i mobilappen og i Slack og Microsoft Teams, i vagtplanens tidszone og også de nætter, hvor uret stilles om. En persons tørn er alle vedkommendes tidsrum frem til næste overdragelse, og vedkommende får besked én gang hver vej: "You are now on-call", når tørnens første tidsrum begynder, med hvornår tidsrummet slutter, og hvornår tørnen gør, og "You are no longer on-call", når dens sidste tidsrum slutter, ikke ved hvert tidsrum. Vil du påmindes før hvert tidsrum, så vælg et tidspunkt under **Påmind mig før vagter**, som [Kalenderfeeds](/docs/on-call/calendar-feeds#påmindelser-og-meddelelser-om-ny-tildeling) beskriver. Har en anden vagten mellem to af tidsrummene, gennem en tilsidesættelse eller et lavere lag, eller giver en ændring af lagene det næste tidsrum til en anden, er det en overdragelse og meldes som en. Vagttiden registreres stadig tidsrum for tidsrum, og vagtpolitikkens kanaler og feed siger stadig hver gang, hvem der har vagt.

For at ændre, hvilket lag der kommer først, skal du bruge pilene på et lags kort: **Flyt lag op (højere prioritet)** eller **Flyt lag ned (lavere prioritet)**.

Ændringer i, hvem der skiftes, venter, til du gemmer dem, så du kan lave flere og tjekke dem, før nogens vagt flytter sig. Træk personer i en ny rækkefølge, tilføj eller fjern personer, flyt et lag op eller ned eller slet et, og siden viser hver ændring, før den er gemt:

- Den, du tilføjede, er markeret **Ny**, og den, du trak til en ny plads, **Flyttet**. De personer, du fjernede, står under **Fjernes, når du gemmer**, hver med **Fortryd**.
- Et lag, du sletter, viser, at det slettes, når du gemmer, med **Fortryd**.
- Hvert lag og den endelige vagtplan viser rotationen, som den bliver. Den endelige vagtplan er markeret **Indeholder ikke-gemte ændringer**.
- En bjælke nederst på siden nævner ændringerne, med **Gem ændringer** og **Kasser**.

**Gem ændringer** gemmer alle ændringerne på én gang. Hvem der har vagt, beregnes derefter én gang, for lagene som gemt: Den, der går på eller af vagt eller er den næste, får besked én gang, ikke én gang for hver ændring. **Kasser** sætter lagene tilbage til, som de sidst blev gemt. Hvis du forlader siden, før du gemmer, bliver du spurgt først: **Gem ændringer** gemmer og forlader derefter siden, **Fortsæt med at redigere** bliver på siden, og **Kassér ændringer** forlader den uden at gemme.

Hvis en anden har ændret lagene, efter du åbnede siden, gemmes dine ændringer ikke oven i deres. Bjælken siger det, og **Genindlæs lag** viser lagene, som de er nu, så du kan foretage dine ændringer igen. Et lag, der tilføjes med **Tilføj lag**, og en ændring af et lags indstillinger venter også på **Gem ændringer**.

Hver person har sin egen farve, så du kan følge personen med et blik: i hvert lag, i den endelige vagtplan og dens overrides og på **Tidslinje for vagtplaner**. På en vagtplan med op til otte personer har ingen to samme farve, og når du tilføjer nogen, ændrer det aldrig de andres farve.

## Når nogen er fraværende

Når nogen tager på ferie, så spring dem over, til de er tilbage. Fold et lag ud på vagtplanens side **Lag**, og klik på **Spring over indtil…** ved siden af deres navn. Det åbner formularen for fravær med dem under **Hvem er fraværende?**, **Næste person i rotationen** under **Hvem dækker?** og **Starter** fra nu: sæt **Slutter** til, hvornår de er tilbage, og gem. **Gælder for** siger, hvor de springes over, og starter på **Denne vagtplan**. Vælg **Alle politikker** for en, der er helt fraværende, eller én politik, der bruger vagtplanen. Har personen allerede fravær på det tidspunkt, siger formularen det ved siden af tidspunkterne, mens du vælger dem, med **Rediger den tilsidesættelse** for i stedet at ændre den anden.

Mens de er fraværende:

- Hver af deres vagter går til den næste person i laget, som ikke er fraværende: i denne vagtplan, eller med **Alle politikker** i alle vagtplaner, de er med i. Ingen andres vagter flytter sig, og deres vagter er deres igen, så snart de er tilbage.
- Hvis alle i et lag er fraværende, har laget ingen på vagt, og lagene under det overtager. Laget viser **Alle i dette lag er fraværende lige nu**.
- Med **Alle politikker** springer eskaleringsregler, der tilkalder dem direkte eller via et team, dem også over. Politikkens kørsel viser, at de er fraværende, og til hvornår.
- Deres række i laget viser, hvornår de er tilbage, og den endelige vagtplan og **Tidslinje for vagtplaner** viser, hvem der har hver af deres vagter. I den endelige vagtplans kalender er hver af disse vagter mærket **⇄** og nævner begge personer: hvem der er på vagt, og hvis vagt det er.

Vælger du i stedet nogen under **Hvem dækker?**, er det den person og ikke rotationen, der tager deres vagter: i denne vagtplan, eller med **Alle politikker** alle deres tilkald, fra alle vagtplaner og alle politikker.

Fravær, der tilføjes på denne måde, står på vagtplanens side **Tilsidesættelser** sammen med alle andre overrides, der ændrer, hvem der har vagt her. Siden viser også, hvad hver af dem ellers ændrer. Fraværet står også blandt vagtplanens brugertilsidesættelser på dens side **Lag**. Begge steder får **Afslut nu** dem tilbage tidligere. Er dit teams rolle begrænset til det, teamet ejer, eller til nogle etiketter, tilbyder **Gælder for** kun det, du må tilføje overrides på. Er det flere politikker og ikke vagtplanen, markerer du dem under **Vagtpolitikker**, med én override pr. politik. **Spring over indtil…** er kun låst og siger hvorfor, hvor du ikke må på nogen af dem. Se [Brugertilsidesættelser](/docs/on-call/user-overrides).

Via API'et springer en brugeroverride (`/api/on-call-duty-policy-user-override`), der oprettes uden `routeAlertsToUserId`, personen i `overrideUserId` over fra `startsAt` til `endsAt`, i vagtplanen i `onCallDutyPolicyScheduleId`, eller overalt, hvis feltet udelades.

En vagtplans **Oversigt** har et kort **Bruges af**: de vagtpolitikker, hvis eskaleringsregler tilkalder den, der har vagt, med de regler, der gør det. Gør ingen det, siger kortet det og linker til vagtpolitikkerne. Når du sletter vagtplanen, på dens side eller fra listen, siges det først, hvilke politikker der tilkalder via den. Politikker, du ikke må åbne, tælles, men nævnes ikke. En vagtplan, der har samme navn som en anden vagtplan fra dengang, navne ikke behøvede at være forskellige, er markeret med **Samme navn som en anden vagtplan** på listen **Vagtplaner**, som viser, hvor mange der er: sammenlign deres lag, og omdøb så én af dem med **Omdøb** i dens række.

## Helligdage

Helligdage registreres én gang, i en helligdagskalender, i stedet for som en override for hver person på hver helligdag:

:::steps
1. Gå til **Vagt** > **Helligdagskalendere**, og klik på **Opret Helligdagskalender**. Giv den et **Navn**, fx "Danmark".
2. Klik på **Tilføj Helligdag** på kalenderens side for hver helligdag, med dens **Navn** og **Første dag** og, for en helligdag på mere end én dag, **Sidste dag**.
3. Fold et lag ud på en vagtplans side **Lag**, vælg kalenderen under **Helligdage**, og klik på **Gem ændringer**.
:::

I stedet for at indtaste helligdagene kan en kalender følge en offentlig helligdagskalender: under **Kalenderlink** på dens side skal du klikke på **Tilføj link** og indsætte den kalenders iCal-link (.ics). OneUptime læser linket med det samme og derefter hver dag og gemmer kalenderens heldagsbegivenheder som helligdage, så næste års helligdage er der, uden at nogen skal indtaste dem. Linket gemmes krypteret og vises aldrig igen: kortet viser det websted, det læses fra, hvornår det sidst blev læst, og hvad der gik galt, hvis en læsning mislykkedes.

En kalender deles af hele projektet: alle teams vagtplaner kan følge den. Derfor kræver det en tilladelse til vagtplaner [med omfang over alle ressourcer i projektet](/docs/permissions/index#omfang-hvor-langt-en-tilladt-rettighed-rækker) at oprette, redigere eller slette en kalender eller en helligdag i den. Er din rolle begrænset til det, du ejer, eller til nogle labels, er knapperne låst og siger hvorfor; du ser stadig alle kalendere og kan vælge en til et lag i dine egne vagtplaner.

På hver helligdag har ingen i laget vagt, fra dagens start til dens slutning efter vagtplanens ur:

- Lagene under det tager over, som de gør uden for dets aktive timer. Er der intet lag under, tilkaldes ingen.
- Tørnene fortsætter som normalt: en helligdag flytter ingens tørn.
- Den, der kommer med i laget senere, har fri på helligdagene med det samme, uden at der skal tilføjes noget for vedkommende.
- Lagets kort nævner kalenderen, og laget, den endelige vagtplan, **Tidslinje for vagtplaner** og kalenderfeeds udelader helligdagene.

Et lag, der har vagt mandag til fredag fra 08:00 til 16:00 i Europe/Copenhagen og fri på helligdagene i en kalender med 25. december, har for eksempel ingen på vagt fredag den 25. december 2026 og har vagt igen fra kl. 08:00 mandag den 28. december. En vagtregel, der kun tilkalder i arbejdstiden, kan udelade de samme helligdage: se [Advarselsregler og indstillinger](/docs/alerts/settings) og [Hændelsesindstillinger og automatisering](/docs/incidents/settings). Det kan [servicetiden](/docs/slo/introduction#servicetid) for et SLO eller en statusside også.

## Vagttider

En vagtplan dækker døgnet rundt, medmindre andet er angivet: Al tid, hvor ingen har vagt i den, er et hul i dækningen. For et team, der kun har vagt i kontortiden, og hvis lag er aktive mandag til fredag fra 08:00 til 16:00, bliver hver aften og hver weekend dermed et hul.

For kun at have nogen på vagt i lagenes aktive timer skal du åbne vagtplanens **Oversigt** og slå **Kun i lagenes aktive timer** til på kortet **Vagttider**. Indstillingen gemmes, så snart du slår den om, og den er slået fra for alle vagtplaner, indtil du slår den til. Vagtplanens vagttider er så de timer, hvor mindst ét af dens lag er aktivt: hvert lags **Aktive timer**, fra lagets start, uden dets **Helligdage**. Uden for dem er der ikke vagttid, og ingen skal have vagt:

- Den endelige vagtplan viser **Uden for vagttid** og indtil hvornår i stedet for et hul, og tæller kun vagttiderne med, når den siger, hvor meget der er dækket.
- **Tidslinje for vagtplaner** tegner intet hul uden for vagttiderne og viser **Uden for vagttid** under vagtplanens navn.
- Listen **Vagtplaner** og de vagtpolitikker, der tilkalder via vagtplanen, viser også **Uden for vagttid**, og opsætningens tilstand tæller den ikke som en vagtplan uden nogen på vagt.
- Et hul inden for vagttiderne er stadig et hul og bliver advaret om som før.

Intet tilkald går tabt på grund af tid uden for vagttid. Når et tilkald går gennem alle eskaleringsregler uden at nå nogen, mens en vagtplan, som dets regler tilkalder via, er uden for vagttid, venter kørslen som **Venter**, siger, hvornår tilkaldelsen starter, og tilkalder igen fra den første eskaleringsregel, når vagtplanens vagttid begynder. Bliver hændelsen eller advarslen bekræftet eller løst først, slutter kørslen uden at tilkalde. Et testtilkald venter ikke: Det viser, hvad et tilkald ville gøre nu.

Vagttider, der ikke begynder igen inden for 62 dage, er ikke tid uden for vagttid: Har ingen vagt da, er det et hul. Så længe en vagtplan dækker døgnet rundt, siger dens endelige vagtplan og dens side **Lag**, når dens huller ligger uden for lagenes aktive timer, med et link til kontakten.

## Opret vagtplaner med API'et eller Terraform

Vagtplaner er ressourcen `/api/on-call-duty-policy-schedule`; deres lag og personerne i dem er ressourcerne `/api/on-call-duty-schedule-layer` og `/api/on-call-duty-schedule-layer-user`.

- At oprette en vagtplan med `firstLayerUsers` (en liste med bruger-id'er i den rækkefølge, de skiftes) i dens `miscDataProps` giver den dens første lag, ligesom dashboardet gør: **Layer 1**, på vagt fra nu, døgnet rundt. `firstLayerRotation` siger, hvor længe hver tørn varer, som en rotation som `{"_type": "Recurring", "value": {"intervalType": "Week", "intervalCount": 1}}`; uden den en uge. Hver bruger skal være medlem af projektet, og kalderen skal have lov til at oprette lag, ellers oprettes vagtplanen ikke.
- En vagtplan, der oprettes uden dem, har ingen lag, som før; Terraforms ressource for vagtplaner sender dem ikke.
- Et lag, der oprettes uden `rotation`, overdrager hver uge, og et lag uden `restrictionTimes` har vagt døgnet rundt, som et nyt lag i dashboardet begynder.
- Helligdagskalendere er ressourcen `/api/holiday-calendar`, og deres helligdage ressourcen `/api/holiday`: en helligdags `startsOn` og `endsOn` er datoer som `2026-12-25`, og en kalenders `calendarUrl`, dens iCal-link, kan skrives, men læses aldrig tilbage. Et lags `holidayCalendarId` er den kalender, det har fri på; `null` sætter det på vagt på helligdage igen.
- En vagtplans `coversOnlyActiveHours`, `false` medmindre den sættes, er `true`, når nogen kun skal have vagt i dens lags aktive timer. `rosterOffHoursUntil` er skrivebeskyttet: Mens vagtplanen er uden for vagttid, er det tidspunktet, hvor dens vagttid begynder.
- Et lags `restrictionTimes`, dets aktive timer, angiver typen under `restrictionType`: `None` (vagt døgnet rundt), `Daily` eller `Weekly`. `restictionType`, den ældre stavemåde uden det andet "r", læses også, og hvert svar angiver typen under begge, så en klient eller en Terraform-konfiguration skrevet med en af dem fortsat virker; laget gemmes med `restrictionType`. `restictionType` i svar er forældet: svar angiver det indtil den første hovedversion, der udgives den 1. juni 2027 eller senere, og skrivninger vil altid læse det. Skriv `restrictionType`.
- Et `Weekly`-tidsrum, `{"startDay", "startTime", "endDay", "endTime"}`, har vagt de dage, det nævner: dets `startTime` og `endTime` skal falde på dets `startDay` og `endDay` i vagtplanens tidszone. Et tidsrum, hvis tid falder på en anden dag, afvises med en `400`, der nævner tidsrummet, den dag, tiden falder på, og et tidspunkt på den nævnte dag, der kan sendes i stedet. En dag, der udelades, er den dag, tiden falder på. Et tidsrum, der sendes tilbage præcis, som laget har det, vurderes ikke igen, så en klient, der læser et lag og skriver det tilbage, afvises ikke af den grund. I en vagtplan uden tidszone, hvis tider læses i UTC, afvises et tidspunkt kun, når det ikke falder på sin dag i nogen tidszone.
- En opgradering af OneUptime flytter hvert gemt tidsrum, hvis tider falder på andre dage end dem, det nævner, og ikke på de dage i nogen tidszone, over på de dage, det nævner, på samme klokkeslæt, og finder igen ud af, hvem der har vagt. Et tidsrum, hvis tider falder på dets dage i en anden tidszone, som de kan for et tidsrum, der er sat i en anden zone eller gemt, før vagtplanens tidszone blev ændret, lades uændret, så det tilkalder som hidtil, og markeres med **Aktive timer at tjekke**.
- Ændres en vagtplans `timezone` fra én zone til en anden, flyttes dens lags `startsAt`, `handOffTime` og `restrictionTimes` over på den nye zones ur: hver viser samme dato, dag og klokkeslæt dér som før. Får en vagtplan sin første tidszone, eller fjernes den, bevares tidspunkterne, som de er.
- En skrivning, der ville give et lag vagt på intet tidspunkt, afvises med en `400`, der nævner nøglen: en type, der mangler, er ukendt eller er forskellig under de to stavemåder (en opdatering tager den, der afviger fra lagets nuværende type); et `Daily`-tidsrum, hvis `startTime` og `endTime` ikke er datoer og klokkeslæt (`"09:00"` alene afvises); en `Weekly`-begrænsning uden `weeklyRestrictionTimes`; eller et tidsrum, der begynder og slutter på samme tidspunkt. En `rotation`, hvis `intervalType` ikke er `Hour`, `Day`, `Week`, `Month` eller `Year`, afvises på samme måde.
- Et lag, der blev gemt, før disse skrivninger blev afvist, uden en type, der blev læst, havde aldrig vagt. En opgradering af OneUptime læser hvert sådant lag ud fra de timer, det indeholder, gemmer det sådan og finder igen ud af, hvem der har vagt i vagtplanen, så dets personer tilkaldes fra da af og får besked om det.
- En ændring af en vagtplans lag og personerne i dem, foretaget med API'et eller Terraform, meldes som én ændring: Hvem der har vagt, beregnes, når lagene ikke er blevet ændret i et halvt minut, og den, der går på eller af vagt eller er den næste, får besked én gang, ikke én gang for hvert lag eller hver person, der skrives. Tilkald går til den, lagene sætter på vagt, så snart hver ændring er gemt.
- For at ændre på én gang, hvem der tager vagter i en vagtplans lag, som **Gem ændringer** på siden **Lag** gør, skal du læse lagene med `GET /api/on-call-duty-policy-schedule/<schedule-id>/layers` og sende dem tilbage, ændret, til `POST /api/on-call-duty-policy-schedule/<schedule-id>/save-layers`. De nævner hvert lag, vagtplanen beholder, det med højest prioritet først, hvert med sine personer i vagtrækkefølge: den, der allerede er i et lag, med sit `layerUserId`, den, der tilføjes, kun med `userId`. `deletedLayerIds` nævner de lag, der skal slettes.
- En gemning skrives helt eller slet ikke, og hvem der har vagt, beregnes én gang, med det samme. En, der foretages, efter at en anden har ændret lagene, afvises med 409, fordi dens `basedOnVersion` ikke længere er lagenes: læs lagene igen, og foretag ændringen på det, der er der nu. Terraform-ressourcen `oneuptime_on_call_schedule_layers` gemmer en vagtplans lag på denne måde.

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

## Næste trin

:::cards
- [Eskaleringsregler](/docs/on-call/escalation-rules): Lad et niveau i en vagtpolitik tilkalde denne vagtplan.
- [Tidslinje for vagtplaner](/docs/on-call/schedule-timeline): Se alle vagtplaner side om side, med hullerne i dækningen.
- [Kalenderfeeds](/docs/on-call/calendar-feeds): Få vagter ind i Google Kalender, Outlook eller Apple Kalender.
- [Sådan når man mig](/docs/notifications/on-call-rules): Bestem, hvordan et tilkald når dig, mens du har vagt.
:::
