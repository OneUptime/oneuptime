# Arbejdsgangskørsler

Hver gang en arbejdsgang kører, gemmer OneUptime en registrering af, hvad der skete — hvornår den kørte, om den lykkedes, og hvad hver blok modtog og returnerede. Den registrering hedder en **kørsel**. Med kørsler bekræfter du, at en arbejdsgang virkede, finder fejl i et, der ikke gjorde, og ser tilbage på tidligere aktivitet.

:::cards
- [Status for en kørsel](#status-for-en-kørsel): Hvad Planlagt, Venter, Udført og de andre statusser betyder.
- [Læs en kørsel](#læs-en-kørsel): Følg den vej, en kørsel tog, blok for blok.
- [Få besked, når en arbejdsgang fejler](#få-besked-når-en-arbejdsgang-fejler): Dens ejere får besked én gang, og én gang til, når den virker igen.
- [Fejlfinding](#fejlfinding): En arbejdsgang, der ikke kørte, en blok, der aldrig kørte, en værdi, der kom tom frem.
:::

## Hvor du finder dem

| Side                                                 | Hvad du ser                                                                                        |
| ---------------------------------------------------- | -------------------------------------------------------------------------------------------------- |
| **Arbejdsgange → Kørsler**             | Hver kørsel af hver arbejdsgang i projektet. Filtrer på arbejdsgangsnavn, status og tid.                 |
| **Arbejdsgang → Kørsler**              | Kun denne ene arbejdsgangs kørsler. Her er der et filter **Kørsels-ID** i stedet for et arbejdsgangsfilter. |
| **En enkelt kørsel**                                 | Åbnes med knappen **Vis logge** på en kørsels række — selve rækkerne kan ikke klikkes.             |

Starter du en kørsel fra **Bygger**, åbner den samme visning **Arbejdsgangskørsel**, som allerede følger kørslen, så du kan se den ske i stedet for at skulle lede efter den bagefter.

For at prøve en kørsel igen med de samme værdier skal du trykke på Kør igen i dens visning eller i ⋯-menuen på dens række. En ny kørsel starter fra triggeren med det, den kørsel startede med, så en webhooks data ikke skal sendes igen, og den kører arbejdsgangen, som den er nu, så du kan ændre et trin og prøve det med det samme. Dens trin køres for alvor, og mens arbejdsgangen er slået fra, er det en testkørsel. Panelet til at køre arbejdsgangen i Builder tilbyder værdierne fra den seneste kørsel på samme måde. En test af ét trin køres igen fra trinnet. En kørsel, der startede med mere end 1 MB værdier, kan ikke køres igen, og det kan en kørsel fra før OneUptime gemte disse værdier heller ikke. De er krypteret, og ingen kan læse dem via API'et.

## Status for en kørsel

```mermaid title="De statusser, en kørsel går igennem"
stateDiagram-v2
    state "Planlagt" as Scheduled
    state "Kører" as Running
    state "Venter" as Waiting
    state "Udført" as Executed
    state "Fejl" as Failed
    state "Tidsgrænse overskredet" as TimedOut
    [*] --> Scheduled: triggeren udløses
    Scheduled --> Running: en afvikler<br/>tager den
    Scheduled --> Failed: ikke taget inden<br/>for 5 minutter
    Running --> Waiting: en Sleep-blok
    Waiting --> Running: tiden er gået
    Running --> Executed: den nåede<br/>slutningen
    Running --> Failed: en blok<br/>stoppede kørslen
    Running --> TimedOut: den løb<br/>tør for tid
    Executed --> [*]
    Failed --> [*]
    TimedOut --> [*]
```

| Status                              | Hvad den betyder                                                                                                                                                                                                                                                      |
| ----------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Planlagt**                        | Triggeren blev udløst, og kørslen står i kø til en afvikler. Som regel en brøkdel af et sekund. En kørsel, der stadig er planlagt efter 5 minutter, mislykkes: intet tog den.                                                                                         |
| **Kører**                           | Arbejdsgangen er i gang.                                                                                                                                                                                                                                                 |
| **Venter**                          | Kørslen holder ved en **Pause**-blok og fortsætter af sig selv. Den optager ingen worker, mens den venter.                                                                                                                                                           |
| **Udført**                        | Kørslen nåede slutningen uden at mislykkes. Det er successtatussen: pillen siger **Udført**, ikke «Lykkedes».                                                                                                                                                       |
| **Fejl**                            | En blok stoppede kørslen eller mislykkedes uden noget forbundet til sin udgang **Fejl**. Bruges også, når en kørsel i kø aldrig bliver taget, når genoptagelsen af en sovende kørsel går tabt, og når arbejdsgangen blev slået fra eller arkiveret, mens kørslen ventede ved en **Pause**-blok. |
| **Tidsgrænse overskredet**          | Kørslen tog længere tid end tilladt: 2 minutter som standard. Se [Hvor længe en kørsel må tage](/docs/workflows/configuration#hvor-længe-en-kørsel-må-tage).                                                                                                             |
| **Udførelse overskred aktuel plan** | Projektet har brugt sine arbejdsgangskørsler for de seneste 30 dage, eller abonnementet er ubetalt. Kørslen registreres, men udføres ikke og tæller ikke med i dem. Kun OneUptime Cloud.                                                                              |
| **Ikke planlagt**                   | Arbejdsgangen blev gemt med en tidsplan, der ikke er et gyldigt cron-udtryk, eller som nævner en variabel, der ikke indeholder et. Den nye tidsplan blev ikke sat: arbejdsgangen beholder den, den havde, hvis den havde en. Rækkens log siger, hvad der er galt. Rækken er ikke en kørsel, så den tæller ikke med i dit abonnements arbejdsgangskørsler. |

En blok, der tager sin udgang **Fejl** — en API-blok, der fik en 4xx, for eksempel — får kun kørslen til at mislykkes, når intet er forbundet til **Fejl**. Er der blokke forbundet der, kører de, og kørslen kan stadig slutte som **Udført**. Er intet forbundet, kører resten af kørslen videre, derefter slutter den som **Fejl**, og den sidste linje i dens **Full Log** nævner blokken. Selve trinnet tegnes under alle omstændigheder med rødt, så du kan finde det.

## Læs en kørsel

Klik på **Vis logge** på en kørsel for at åbne den. Visningen **Arbejdsgangskørsel** har to faner, **Trin** og **Full Log**.

### Fanen Trin

Den vej, kørslen tog, med ét nummereret kort pr. blok, i den rækkefølge, de kørte. Uden at åbne noget viser hvert kort:

- Blokkens titel og ID, om den **Lykkedes** eller **Mislykkedes**, og hvor lang tid den tog.
- Hvilken udgang den tog, med det navn, lærredet giver den, og hvor den førte hen: det næste trins nummer og navn, eller en note om, at intet er forbundet til den, så kørslen eller den gren sluttede dér. Et trin, den førte til, men som aldrig kørte, siger **(did not run)**. Udgangen Error tegnes med rødt; Yes og No er bare den vej, kørslen gik. Hold musen over udgangens navn for at se, hvad den betyder.
- Trinnets fejl, hvis det mislykkedes, og eventuelle advarsler om det — for eksempel en `{{…}}`-reference, der blev opløst til ingenting.

Åbn et kort for at se to blokke med detaljer:

| Blok         | Hvad den viser                                                                                                                                                                                                  |
| ------------ | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Modtaget** | De indstillinger, blokken fik, ved navn og i den rækkefølge, dens indstillingsliste har dem, efter at alle variabler blev udfyldt. En indstilling, der henviser til et andet trin eller en variabel, viser referencen ved siden af den værdi, den blev til, og **Did not resolve**, når den blev til ingenting. |
| **Returned** | Det, den producerede, med hver værdis ID (den sidste del af en `returnValues`-reference). Lister og objekter vises med indrykning.                                                                              |

Mislykkede trin, trin med en advarsel og en kørsels eneste trin starter åbne. Fanen **Trin**s tæller bliver rød, når noget mislykkedes, og orange, når et trin har en advarsel.

Nogle få kørsler læses anderledes:

- **En testkørsel.** En kørsel, som nogen startede med **Kør arbejdsgang** eller **Run just this step**, mens arbejdsgangen var slået fra, siger **Testkørsel** øverst, med hvem der startede den, og begge lister over kørsler markerer den som **Testkørsel** ved siden af dens status. Dens blokke kørte for alvor; kun arbejdsgangens trigger var sat på pause. Filtrér på **Testkørsel** for kun at vise testkørslerne, eller kun de andre.
- **En test af ét trin.** En kørsel, der blev startet med **Run just this step**, siger **Only this step ran** øverst. Trinnene før det kørte ikke, så værdier, det læser fra dem, mangler (forvent en advarsel **Did not resolve** for dem), og trinnene efter det siger **(not run in this test)**. Brug **Kør arbejdsgang** til at prøve hele vejen.
- **En kørsel, der stoppede mellem trin.** Stoppede kørslen af en grund, som intet trin forklarer — den løb tør for tid mellem to trin, eller den mislykkedes før sit første trin —, slutter vejen med **The run stopped here** og årsagen.
- **En sovende kørsel.** En kørsel, der venter ved en **Pause**-blok, slutter med **Sleeping** og det tidspunkt, hvor den fortsætter af sig selv; trinnene efter Sleep siger **(not run yet)**.

ID'et under hvert trins titel er præcis det, der skal stå i en `{{local.components.<id>.returnValues.…}}`-reference, hvilket gør dette til den hurtigste måde at få en reference rigtig på.

De viste værdier er det, blokken modtog, efter at variablerne blev udfyldt, og før blokken gjorde noget med dem, med to undtagelser: hemmeligheder og felter, som blokken markerer som følsomme, skjules, og en værdi på mere end 4.000 tegn afkortes med "… (truncated)". En kørsel beholder sine seneste 100 trin; en lang eller ofte genoptaget kørsel viser en orange note dér, hvor de tidligere blev droppet. Kørsler, der blev registreret, før udgangenes navne blev gemt, viser udgangen ved sit ID, uden hvor den førte hen.

En værdi, som en blok markerer som følsom, som de billeder, **Hent filer fra Markdown** returnerer, forbliver skjult i hver blok efter den, også efter en **Pause**. En senere blok, der får den, viser den skjult i det, den modtog, og i det, den returnerede, og dens tekst skjules overalt, hvor den optræder i det, kørslen registrerer: en besked, der indeholder den, eller en fejl, der citerer den. Korte dele af den, der siger, hvad der blev givet videre, som en fils navn eller type, bevares. Blokkene selv får stadig den rigtige værdi.

### Fanen Full Log

Den rå log linje for linje, som afvikleren skrev, inklusive alt, hvad blokkene selv logede, som en **Log**-bloks værdi eller et scripts `console.log`. Brug den, når fanen Trin ikke forklarer fejlen.

Hver værdi, loggen skriver, hvad enten det er det, en blok modtog, det, den returnerede, eller det, den logede, afkortes til sine første 65.536 tegn og slutter med, hvor mange der blev udeladt, som `… (10,420,113 more characters left out)`. En bloks modtagne værdier og returnerede værdier afkortes hver for sig, så én lang værdi ikke skjuler de andre. Hemmeligheder og følsomme værdier skjules, før en værdi afkortes, så en værdi, som afkortningen ville dele, stadig skjules helt.

## Kopiér og download en kørsel

Øverst i visningen **Arbejdsgangskørsel**, ved siden af lukkeknappen, lægger **Kopiér log** hele **Full Log** på din udklipsholder, klar til at indsætte i en chat eller en sag. **Download** gemmer kørslen som en fil:

| Download                                | Det får du                                                                                                                                                                                                                             |
| --------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Download log**                        | En `.txt`-fil med loggen, som afvikleren skrev den, under en kort overskrift: arbejdsgangens navn og ID, kørslens ID, dens status, og hvornår den blev planlagt, startede og blev færdig. Af en meget lang log beholdes begyndelsen og slutningen med en note imellem om, hvor meget der er udeladt: se `WORKFLOW_MAX_LOG_CHARS` i [indstillingsreferencen](/docs/self-hosted/settings-reference).                       |
| **Download kørsel som JSON**            | En `.json`-fil med de samme oplysninger som data, de trin, som fanen **Trin** viser (hvad hvert trin modtog og returnerede, og hvilken udgang det tog), og loggen som en liste af linjer. Trinnene har samme form, som API'et returnerer en kørsels `stepTrace` i, og som i fanen **Trin** er det kørslens seneste 100. Loggen er den, som **Download log** giver. |

De samme to downloads findes i menuen **⋯** for hver kørsel i begge lister over kørsler, så du kan gemme en kørsel uden at åbne den. En kørsel, du startede fra **Bygger**, kan kopieres eller downloades, mens den stadig er i gang; du får det, den har logget indtil da.

Filerne navngives efter arbejdsgangen, kørslen og hvornår den startede, i UTC, så en mappe med dem sorteres efter arbejdsgang og derefter tid: `nightly-sync-run-<run id>-2026-09-30T10-00-01.txt`.

En download indeholder intet, du ikke allerede kunne læse i kørslen. Hemmeligheder og felter, som en blok markerer som følsomme, skjules, når kørslen registreres, så de er også skjult i filen, og alle, der kan åbne en kørsel, kan downloade den.

## Få besked, når en arbejdsgang fejler

Når en arbejdsgang begynder at fejle, får dens ejere en e-mail med årsagen og et link til dens kørsler. De får besked én gang, ikke for hver kørsel, der fejler, og én gang til, når den virker igen: en kørsel er gået godt, og ingen er fejlet i en time. En arbejdsgang uden ejere giver Projektejerne besked. Vil du have besked på en anden kanal eller slet ikke, så ændr **Arbejdsgang fejler** i dine [notifikationsindstillinger](/docs/notifications/notification-settings).

Så længe den fejler, viser arbejdsgangen **Fejler** ved siden af **Aktiveret** i **Arbejdsgange**, og dens egen side siger siden hvornår.

En kørsel, som nogen har startet i hånden, også en testkørsel, giver ingen besked om, at den fejlede: den, der startede den, ser det.

På din egen installation kan OneUptimes egne metrikker sige, hvilken arbejdsgang der fejlede, til en advarsel uden for OneUptime: se [Indstillingerne](/docs/self-hosted/monitor-oneuptime#indstillingerne).

## Fejlfinding

:::details Min arbejdsgang kørte ikke
1. Sørg for, at arbejdsgangen er **Aktiveret**: kontakten sidder øverst i dens **Bygger**, som siger det over lærredet, når arbejdsgangen er slået fra. Nye arbejdsgange starter deaktiveret, og mens en arbejdsgang er slået fra, starter dens trigger den ikke: kun **Kør arbejdsgang** og **Run just this step** gør, som testkørsler. Et webhook-kald til den får HTTP 400 med en meddelelse om, hvordan du slår den til.
2. For en OneUptime-begivenhedstrigger skal du bekræfte, at begivenheden faktisk skete: åbn posten, og tjek dens historik. En **On Update**-trigger med **Felter, der holdes øje med** udløses kun, når et af de felter ændrede sig.
3. For en webhook-trigger skal du bekræfte, at det andet system sender til den rigtige URL. De fleste værktøjer logger, når de sender en webhook — tjek dér.
4. For en tidsplantrigger skal du bekræfte, at cron-udtrykket svarer til det tidspunkt, du forventer. Tidsplaner kører i UTC.

Vises kørslen, med status **Udførelse overskred aktuel plan**, har projektet brugt alle sine arbejdsgangskørsler for de seneste 30 dage, eller abonnementet er ubetalt. Kørslens log nævner antallet og dit abonnements grænse. Det gælder kun OneUptime Cloud.
:::

:::details En senere blok kørte aldrig
En blok, der ikke kører, er som regel et forbindelsesproblem. Åbn **Bygger**, og tjek:

- Er den tidligere bloks udgang forbundet til denne bloks input?
- Tog den tidligere blok en anden udgang, end du forventede — **Fejl** i stedet for **Succes**, eller **Nej** i stedet for **Ja**? Fanen **Trin** siger, hvilken udgang den tog, og hvor den førte hen, eller at intet er forbundet til den.
:::

:::details En værdi kom tom frem, eller som {{…}}-tekst
Åbn kørslen, og se på trinnet. En reference, der ikke blev opløst, fremhæves på selve trinnet som en advarsel, og dens indstilling i blokken **Modtaget** er markeret **Did not resolve**.

- Ser du den bogstavelige tekst `{{local.components.…}}`, blev referencen ikke opløst. Som regel er det en slåfejl i komponent-ID'et eller returværdiens ID — husk, at det er blokkens **Identifier**, ikke det navn, der står på den. Tjek også stavningen af selve `local.components`: `{{local.componets.api-get-1.returnValues.response-body}}` sendes som bogstavelig tekst, og kørslen melder stadig **Udført**. Var kørslen en test med **Run just this step**, kørte den tidligere blok slet ikke — kør hele arbejdsgangen i stedet.
- Ser du **Empty text**, eller et hul i en besked, kørte den tidligere blok, men har intet i det felt. Enten har posten ingen værdi der, hvilket fanen **Full Log** noterer på en linje for sig, eller også sender blokken ikke feltet videre, hvilket trinnet advarer om.

Den samme advarsel står i fanen **Full Log** som en linje, der begynder med `Warning:`.
:::

:::details Det virker, når jeg kører det manuelt, men ikke fra triggeren
Åbn **Bygger**, klik på **Kør arbejdsgang**, og udfyld triggerens felter med værdier, der ligner det, den rigtige trigger sender. Sammenlign derefter den kørsels **Modtaget**-værdier med den rigtige kørsels, side om side. Forskellen ligger som regel i et enkelt felts navn eller type.
:::

## Kør en arbejdsgang igen

Der er ingen knap til at «prøve denne kørsel igen». Gamle kørsler køres aldrig igen automatisk, fordi deres bivirkninger — Slack-beskeder, API-kald, sager — måske ikke er sikre at gentage. For at gøre arbejdet om retter du arbejdsgangen og lader den næste rigtige trigger starte den, eller du åbner **Bygger** og klikker på **Kør arbejdsgang** med de samme værdier.

## Hvor længe gemmes kørsler?

I OneUptime Cloud gemmes kørsler i **30 dage** og slettes derefter — derfor siger begge lister over kørsler, at de dækker de seneste 30 dage. En selvhostet installation gemmer kørsler i 90 dage, eller så længe dens administrator angiver for kørselslogs i Admin Dashboard, og en kørsel, der stadig er planlagt, kører eller venter, gemmes, uanset hvor gammel den er. Kører en arbejdsgang meget ofte og roder din historik til, så slå den fra eller slet den.

Kørsler, der blev registreret, før sporing af trin kom til, har intet indhold i **Trin** og viser kun deres **Full Log**.

## Næste trin

:::cards
- [Konfiguration og sikkerhed](/docs/workflows/configuration): Tidsgrænser, plangrænser og hvad der skjules i logge.
- [Variabler](/docs/workflows/variables): Den referencesyntaks, dine blokke bruger.
- [Komponenter](/docs/workflows/components): Hvad hver blok returnerer, og hvornår den tager hver udgang.
:::
