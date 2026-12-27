# Kod

Kod är där du ber OneUptime AI att arbeta i dina repositorier, så som du skulle be en kodagent: rätta en bugg, skriva tester, förklara koden, göra en ändring. Kod öppnas på rutan där du ber om saker, med repositoriet och branchen valda i den och alla uppgifter under den; en uppgifts sida är en konversation som du kan svara i. OneUptime startar också uppgifter på egen hand, från undantag, spår och utredningar. En [Runner](/docs/runbooks/agents) klonar repositoriet, skriver ändringen på en ny branch, bygger och testar den och öppnar en pull request. En människa granskar och mergar var och en: Runnern kan pusha brancher och öppna pull requests, inget mer.

:::cards
- [Be AI om något i ett repositorium](#be-ai-om-något-i-ett-repositorium): En begäran med dina egna ord, med den kontext den behöver.
- [En uppgifts konversation](#en-uppgifts-konversation): Vad AI gjorde, vad den ändrade, och ditt svar.
- [Så går en åtgärdskörning till](#så-går-en-åtgärdskörning-till): Från ett klick till en pull request, steg för steg.
- [Var åtgärdsuppgifter startar](#var-åtgärdsuppgifter-startar): Uppgifterna som OneUptime startar, och vad varje pull request gör.
- [Produktionstelemetri i en åtgärd](#produktionstelemetri-i-en-åtgärd): Vad en åtgärd läser från produktionen medan den skriver ändringen.
- [Produktionsgranskning av pull requests](#produktionsgranskning-av-pull-requests): Vad produktionen säger om koden som varje pull request ändrar.
- [Ansluta ett repositorium](#ansluta-ett-repositorium): GitHub, GitLab, Forgejo eller Gitea, eller valfri Git-server.
- [Innan du börjar](#innan-du-börjar): En modell, ett anslutet repository och en Runner.
- [När en åtgärd misslyckas](#när-en-åtgärd-misslyckas): Vad som händer med en körning som fallerar, fastnar eller väntar.
:::

> [!TIP]
> Du kan också starta det här från GitHub. Nämn OneUptime GitHub App i en issue eller en pull request, så implementerar, reviderar eller granskar den direkt där: se [GitHub App](/docs/ai/github-app). Det är samma agent, samma Runner och samma gränser; bara utlösaren skiljer sig.

## Be AI om något i ett repositorium

:::steps
### Öppna Kod

Öppna **Produkter → Kod**. Kod öppnas på **Vad ska AI göra?**: rutan där du ber om saker, med alla uppgifter under den, de senaste först; filtrera dem efter hur det går för dem, varje filter med sitt antal, eller sök efter dem på titel eller nummer. Finns det inget repositorium ännu erbjuder Kod i stället **Anslut GitHub**, med GitLab, Forgejo eller Gitea och valfri Git-server under (se [Ansluta ett repositorium](#ansluta-ett-repositorium)). **Arkiv** i sidomenyn listar de repositorier som AI kan arbeta i, och samlar dem som OneUptime inte längre når under **Inte ansluten**. Varje repositoriums sida har samma ruta för det repositoriet. På båda sidorna kan du markera uppgifter som misslyckades eller stoppades, i de repositorier där du får be AI om något, och försöka igen med alla med **Försök igen med markerade**; en uppgift som inte går att försöka igen med säger varför.

### Välj repositoriet och branchen

Rutan börjar på repositoriet du valde senast. Välj ett annat i dess nedersta rad och bredvid den branch som uppgiften utgår från: repositoriets huvudbranch, märkt **Standard**, tills du väljer en annan. AI skapar sin branch från den du väljer och öppnar sin pull request mot den.

### Säg vad du vill

Skriv ändringen, buggen eller frågan med dina egna ord. Tills något har efterfrågats föreslår Kod några under **Prova att be om**.

### Lägg till kontext

Klicka på **Lägg till kontext** för att ge AI det den behöver: en fil eller mapp i repositoriet, en anteckning, en länk eller en post i projektet. OneUptime läser varje post när du skickar begäran, med dina behörigheter, och sparar vad AI fick.

### Starta uppgiften

Klicka på **Starta uppgift**, eller tryck på Enter. Uppgiftens sida öppnas, och AI:s arbete visas där medan det sker.
:::

| Kontext | Vad AI får |
| --- | --- |
| **Fil eller mapp** | En sökväg i repositoriet, som AI läser först. |
| **Anteckning** | Text som du klistrar in: ett fel, en specifikation, en loggrad. |
| **Länk** | En webbadress, som referens. |
| **Incident** eller **Larm** | Dess tillstånd, beskrivning och grundorsak, så som de är när du skickar begäran. |
| **Undantag** | Dess meddelande och stack trace. |
| **Monitor** | Dess typ, status och beskrivning. |
| **Spår** | Dess spans: deras namn, tider och fel. |
| **Loggar** | De senaste 20 loggraderna som innehåller din sökning, från den senaste timmen, dagen eller veckan. |
| **Prestandaprofil** | Vart en funktions tid går i dess tjänsts profiler: vem som anropar den, vad den anropar och dess hetaste rader. |

En begäran bär högst 10 kontextdelar. Token, nycklar, lösenord, e-postadresser, telefonnummer och socialförsäkringsnummer i det som OneUptime läser maskeras innan AI ser dem, som överallt där OneUptime AI läser dina data.

## En uppgifts konversation

En uppgifts sida är en konversation: vad som efterfrågades och kontexten som lades till, sedan AI:s tur – stegen den tar medan den tar dem (filerna den läste och redigerade, vad den sökte efter, kommandona den körde), dess svar, filerna den ändrade med deras diff, och pull requesten. Överst på sidan står var uppgiften arbetar (dess repositorium och den branch den utgick från), hur många filer och rader den ändrade, hur länge AI har arbetat med den, med en knapp till dess pull request, och hur det går för uppgiften:

| Tillstånd | Vad det betyder |
| --- | --- |
| **I kö** | Den väntar på att en Runner ska ta den. |
| **Försöker igen** | En tur som AI själv försöker igen med säger vilket försök som är nästa och när; **Försök igen nu** startar den direkt. |
| **Arbetar…** | AI arbetar med den. **Stoppa** stoppar den; det den har pushat ligger kvar på branchen. |
| **Väntar på dig** | AI har ställt en fråga. Svara på den i rutan nedanför. |
| **Klar** | AI är klar: dess svar, och pull requesten när den ändrade kod. |
| **Misslyckades** | Turen kunde inte slutföras, och säger varför, och efter hur många försök när AI själv försökte igen med den. **Försök igen** ber om samma sak igen. En åtgärd som OneUptime startade begärs igen med det den startade från, om den inte redan kan ha pushat en branch eller öppnat en pull request: då säger turen det i stället. |
| **Stoppad** | Någon stoppade den. **Försök igen** ber om samma sak igen. |

För att följa upp skriver du i rutan längst ned, som syns medan konversationen rullar: svara AI, lägg till kontext eller be om ändringar. Varje svar är nästa tur i samma uppgift: den arbetar på samma branch och pushar till samma pull request så länge den är öppen. En uppgift tar en tur i taget, så rutan väntar medan AI arbetar. Varje turs **Logg** är den ordagranna redogörelsen för vad den gjorde. I en uppgift med mer än en tur växlar en väljare överst på sidan **Logg** mellan dess turer. En uppgift med mer än 200 turer visar sin första tur och sina 199 nyaste, med en linje emellan som säger hur många tidigare turer som inte visas. Överst på sidan räknas fortfarande varje tur. **Visa tidigare turer**, under den linjen, visar de 50 turerna före dem som visas, varje gång du trycker på den, och väljaren på sidan **Logg** listar dem också. En uppgift öppnas överst; medan dess nyaste tur inte syns tar **Gå till senaste** ovanför rutan dig dit.

Den som kan läsa ett repositorium läser dess uppgifter. Att be AI om något, svara och stoppa en uppgift kräver behörighet att redigera repositoriet, och det gör även att se en ändrings diff: alla andra ser vilka filer som har ändrats. Uppgifterna som OneUptime startar på egen hand (nedan) finns också i sitt repositorium, som konversationer du kan svara i.

En uppgift om en privat incident eller ett privat larm, startad från dess utredning eller från en av dess rättningar, läses med sina svar och sin pull request bara av dem som får läsa posten, och när posten har tagits bort, bara av Projektägare och Projektadministratörer. En uppgift om ett undantag, en AI-insikt eller en tjänsts loggar, spår eller prestanda läses av dem som får läsa tjänsten eller den andra resursen som den handlar om, och när undantaget eller insikten har tagits bort, bara av Projektägare och Projektadministratörer. Detsamma gäller en uppgift vars begäran eller svar bär ett undantag, en monitor eller en tjänsts loggar eller prestandaprofil. Det OneUptime AI senare gör på pull requesten från en av dessa uppgifter, till exempel en granskning eller en revidering, läses av samma personer. För alla andra utelämnar repositoriets listor, filter, sökningar och antal den. Se [Privata incidenter, larm och episoder](/docs/permissions/index#privata-incidenter-larm-och-episoder).

Detsamma gäller en uppgift som innehåller en privat incident eller ett privat larm: en som begärdes med den som kontext, en som ett svar lade till den i, och uppgiften för en åtgärdspunkt från en efteranalys. En uppgift som innehåller flera läses bara av dem som får läsa alla. Dialogrutan som lägger till en incident eller ett larm i en begäran säger det.

## Så går en åtgärdskörning till

```mermaid title="Från ett klick till en pull request"
flowchart TB
    S["En begäran, en<br/>knapp eller en utlösare"] --> Q["En åtgärdsuppgift<br/>ställs i kö"]
    Q --> R["Repositoryts Runner<br/>plockar upp den"]
    R --> C["Den klonar repositoriet<br/>och skapar en branch"]
    C --> A["Kodagenten<br/>skriver ändringen"]
    A -->|"på din egen Runner"| V["Den bygger och testar<br/>ändringen så som<br/>AGENTS.md säger"]
    V -->|"ett fel"| A
    V --> P["Commit, push och<br/>öppna en pull request"]
    A -->|"på Global Runner"| P
    P --> H["En person granskar<br/>och mergar den"]
```

1. Du klickar på **Starta uppgift** i Kod, eller på **Åtgärda med AI** på ett olöst undantag, eller så startar en annan knapp eller utlösare en uppgift (se [Var åtgärdsuppgifter startar](#var-åtgärdsuppgifter-startar)).
2. Uppgiften ställs i kö på sitt repository, och den Runner som repositoryt arbetar på tar den: den som det väljer, annars projektets standard-Runner, annars en global Runner (se [Välj repositoryts Runner](#välj-repositoryts-runner)).
3. Runnern hämtar uppgiftens kontext. För en begäran är det dess ord, kontexten som lades till och konversationen hittills; för ett undantag dess typ, dess meddelande och dess stack trace.
4. Den klonar repositoriet till en egen arbetsyta och skapar en branch. En åtgärd av ett undantag heter `oneuptime-fix-exception-` följt av de första tecknen i körningens id. En begäran utgår från den branch som valdes när den ställdes, och dess pull request öppnas mot den. Ett svar arbetar i stället på branchen för uppgiftens öppna pull request.
5. En kodagent, driven av ditt projekts LLM-leverantör, läser koden och skriver ändringen. OneUptime-servern gör LLM-anropen, så Runnern har aldrig din leverantörs API-nyckel, och varje anrop mäts och listas i AI-loggarna. En åtgärd av ett undantag, ett långsamt spår eller en incident läser också från produktionen medan den arbetar: undantagen, spåren, loggarna och mätvärdena för repositoriets tjänster (se [Produktionstelemetri i en åtgärd](#produktionstelemetri-i-en-åtgärd)).
6. På en egen Runner bygger och testar kodagenten sin ändring så som repositoriets `AGENTS.md` säger innan något committas, och reparerar det som misslyckas (se [Kontroll före pull requesten](#kontroll-före-pull-requesten)).
7. Runnern committar, pushar branchen, öppnar pull requesten (för en begäran bara när den ändrade kod) och tar bort arbetsytan.

Sidan som uppgiften startades från visar dess status live. Varje uppgift listas i sitt repositorium under **Produkter → Kod**: dess sida är dess konversation, och varje turs **Logg** har en rad för varje LLM-anrop, varje fil som Runnern läste eller skrev och varje kommando den körde.

En körning gör så många LLM-anrop och frågor mot produktionstelemetrin som arbetet behöver, inom sin tidsgräns: 120 minuter, om inte projektet anger en egen. Projektet kan hålla varje körning till mindre i **Gränser per körning**, under **Fler inställningar** på **Projektinställningar → AI → AI-funktioner**; en körning som når en gräns avslutas med en sammanfattning av arbetet hittills. En Runner från före den här versionen stoppar fortfarande en körning vid 40 LLM-anrop och 100 000 utdatatokens: uppgradera den för att ta bort de gränserna. Åtgärdskörningar räknas också mot projektets dagliga AI-gränser, när projektet sätter dem.

## Var åtgärdsuppgifter startar

| Var | Klick | Pull requesten |
| --- | --- | --- |
| Ett undantags sida **Åtgärda med AI** | **Åtgärda med AI** | Åtgärdar buggen bakom undantaget. För ett förväntat fel, som ogiltig indata, hanterar den i stället felet bättre: tar bort användardata ur meddelandet, validerar indata tidigare och markerar felet som hanterat, utan att ändra beteendet. |
| **Andra AI-uppgifter** på ett undantags sida **Åtgärda med AI** | **Starta** på **Skriv ett regressionstest** | Lägger till ett test som återskapar undantaget och fallerar tills buggen är åtgärdad. |
| **Andra AI-uppgifter** på ett undantags sida **Åtgärda med AI** | **Starta** på **Åtgärda koden** eller **Hantera felet bättre** | Den sortens åtgärd som **Åtgärda med AI** inte gör för undantaget. |
| Steget **Åtgärd** på en incidents eller ett larms kort **OneUptime AI** | **Öppna pull request med rättning** | Åtgärdar grundorsaken som utredningen publicerade (se [Automatiska kodåtgärder från utredningar](#automatiska-kodåtgärder-från-utredningar)). |
| Ett spår som är värt att åtgärda | **Åtgärda prestandan med AI** | Åtgärdar det långsamma mönster som knappen nämner, som en N+1-fråga eller anrop som kunde köras parallellt. |
| En tjänsts sida **Loggar** | **Förbättra loggning** | Gör tjänstens loggar strukturerade, med rätt allvarlighetsgrad och kopplade till dess spår, utan att ändra beteendet. |
| En tjänsts sida **Spår** | **Förbättra spårning** | Lägger till spans och attribut där tjänstens tracing saknas, utan att ändra beteendet. |
| En funktion i **Profiler** | **Åtgärda med AI** | Får funktionen att göra samma arbete med mindre tid eller minne, med dess profil som underlag. |

De här knapparna visas bara där de kan starta en uppgift. Med AI avstängt för projektet visas ingen av dem, och ett undantags sidomeny har ingen **Åtgärda med AI**. **Förbättra loggning** och **Förbättra spårning** visas så snart ett repository är anslutet och inget hindrar AI från att arbeta i det (som abonnemanget, slut på AI-krediter eller ingen Runner online), och **Åtgärda prestandan med AI** bara på ett spår som är värt att åtgärda (se [Spårutforskare](/docs/telemetry/traces-explorer)). En funktions **Åtgärda med AI** visas bara för programmets egen kod som tar minst 5 % av profilens tid eller minne, eller vars andel har vuxit med 3 enheter eller mer sedan fönstret den jämförs med (se [Profiler](/docs/telemetry/profiles)).

**Öppna pull request med rättning**, **Åtgärda prestandan med AI**, **Förbättra loggning** och **Förbättra spårning** startar en uppgift i ditt namn, så var och en arbetar bara i ett repositorium du får använda i Code: ett du kan läsa och får be OneUptime AI arbeta i, vilket kräver behörighet att redigera det. Får du inte använda något av de anslutna repositorierna erbjuds du inte de här knapparna. Är flera av dina anslutna och inget av dem matchar incidentens eller larmets monitor, spårets tjänst eller kod, eller tjänsten, frågar knappen först vilket repositorium koden finns i, och erbjuder bara dina. Uppgiften stannar i det repositoriet, även om repositorierna ändras innan den startar. De pull requests med rättningar som OneUptime AI öppnar på egen hand (se nedan) arbetar i stället i de repositorier som deras AI-regler tillåter.

För att öppna ett undantags sida **Åtgärda med AI**, öppna undantaget under **Produkter → Observerbarhet → Undantag** och välj **Åtgärda med AI** i dess sidomeny. Ett löst eller arkiverat undantag måste först markeras som olöst.

OneUptime AI startar också åtgärdsuppgifter på egen hand: från en utredning som hittar en kodändring, från en som slutar utan slutsats eftersom telemetri saknades, och från AI Insights om undantag och långsamma spår. Var och en har sin egen brytare; se [Automatiska kodåtgärder](/docs/ai/ai-sre#automatiska-kodkorrigeringar).

## Produktionstelemetri i en åtgärd

OneUptime vet vad din kod gör i produktion, så en åtgärd behöver inte utgå från enbart en stack trace. Medan kodagenten arbetar kan den ställa frågor mot produktionstelemetrin för de tjänster som hör till repositoriet:

| Den läser | Till vad |
| --- | --- |
| **Undantag** | De undantagsgrupper som kastas i angivna filer eller en funktion: hur ofta under de senaste dagarna, sedan vilken release, och spåret för en nylig förekomst. |
| **Spår** | Latens- och felprofilen för en slutpunkt eller operation, och spansen i ett enskilt spår. |
| **Loggar** | En tjänsts loggrader, efter tid, allvarlighetsgrad, text eller spår. |
| **Mätvärden** | Ett mätvärde som en tjänst rapporterar, över tid; utan ett namn de mätvärden den rapporterar. |
| **Incidenter** | Incidenter som drabbade tjänsterna, eller som en OneUptime-åtgärd i det här repositoriet öppnades för, med deras grundorsak och efteranalys. |
| **Driftsättningar** | De senaste driftsättningarna och andra ändringarna av tjänsterna, var och en med OneUptimes bedömning av om den skadade sin tjänst. |

| Uppgift | Vad den kontrollerar |
| --- | --- |
| **Åtgärda med AI** på ett undantag | Hur ofta det kastas nu och sedan vilken release, loggarna och spåret för en förekomst. |
| **Åtgärda prestandan med AI** | Hur belastad och hur långsam operationen är över alla dess spår, inte bara det analyserade. Den ändrar inget när operationen inte längre är långsam. |
| **Öppna pull request med rättning**, och åtgärder som öppnas automatiskt från utredningar | Driftsättningarna före incidenten, dess fel, loggar och långsamma operationer, och om orsaken har slagit till tidigare. |
| `@oneuptime review` från GitHub | Vad produktionen säger om den ändrade koden (se [Granskningar med produktionskontext](/docs/ai/github-app#granskningar-med-produktionskontext)). |

Pull requestens beskrivning säger vilka frågor agenten ställde och vad de visade. Andra uppgifter, som regressionstester och förbättringar av loggning eller spårning, ställer inga frågor mot produktionen.

Vad agenten får läsa avgörs av OneUptime-servern, utifrån själva uppgiften:

- **Endast läsning.** Frågorna körs på OneUptime-servern, aldrig på Runnern, som inte har några inloggningsuppgifter som kan läsa telemetri. Inget de gör kan ändra ditt projekt.
- **Det här projektet, och bara de tjänster som hör till det här repositoriet.** Du kopplar inte ihop dem själv: det är de tjänster som OneUptime hittar det här repositoriet för, på samma sätt som den hittar repositoriet för en åtgärd - deras undantags stack traces går genom dess filer, de heter som det, eller så är det projektets enda repository. En annan tjänsts telemetri kan inte läsas.
- **Inga privata incidenter**, och token, nycklar, lösenord, e-postadresser, telefonnummer och socialförsäkringsnummer maskeras innan agenten ser ett resultat, som överallt där OneUptime AI läser dina data.
- **Det som alla får läsa.** Det agenten hittar hamnar i en pull request, som personer utanför dina OneUptime-roller kan läsa. Där ett team, en anpassad roll eller en API-nyckel bara läser tjänster eller incidenter utifrån ägare eller etikett utelämnar agenten dem som en ägare eller en etikett skiljer av, om inte dess uppgift gäller dem.
- **Begränsat.** Av körningens tidsgräns, och av **Verktygsanrop per körning** när projektet anger den: varje fråga är ett verktygsanrop.

När ingen tjänst hör till repositoriet körs uppgiften utan produktionstelemetri, som tidigare.

## Produktionsgranskning av pull requests

OneUptime vet vad din kod gör i produktion, så den kan granska en pull request med det som ingen ser när de läser diffen. Slå på **Granska pull-förfrågningar mot produktion** under **Fler inställningar** på ett repositorys sida **Inställningar** i Kod, så får varje pull request som någon med skrivbehörighet öppnar eller pushar till en kommentar som säger vad produktionen visar om koden den ändrar. Kommentaren redigeras på plats vid varje push, och repositoriets sida **Produktionsgranskningar** i Kod sparar varje granskning, med **Granska igen**.

Den fungerar i GitHub-, GitLab-, Forgejo- och Gitea-repositorier. GitHub meddelar OneUptime när en pull request öppnas eller ändras; ett GitLab-, Forgejo- eller Gitea-repository läses varje minut med sin åtkomsttoken efter pull requests som har ändrats. På GitLab är varje ord GitLabs: en merge request, och brytaren heter **Granska merge requests mot produktion**.

| Den läser | Om koden som pull requesten ändrar |
| --- | --- |
| **Undantag** | Undantagen som kastats i de ändrade raderna, funktionerna och filerna de senaste 7 dagarna, med nya och ohanterade markerade. |
| **Operationer** | De spårade operationerna som kör den ändrade koden den senaste timmen: deras spans, fel och p95. |
| **Tunga funktioner** | Den ändrade kodens funktioner som tar en del av tjänsternas profiler den senaste timmen. |
| **Incidenter** | Tjänsternas incidenter från de senaste 30 dagarna som fortfarande är öppna, eller vars grundorsak eller efteranalys nämner den ändrade koden. Aldrig en privat incident. |
| **Driftsättningar** | Tjänsternas driftsättningar från de senaste 7 dagarna som OneUptime misstänker för en regression. |
| **Data** | De bevakade tabeller som dess migreringar och dbt-modeller tar bort, byter namn på eller ändrar typ för, med de tjänster vars frågor det senaste dygnet använder en ändrad kolumn, tabellerna som byggs av dem och deras dataprodukter. |
| **Känsliga data** | Själva ändringen, läst från dess diff innan den mergas: personuppgifter eller hemligheter som dess kod skriver till loggar, spans, mätvärden, AI-prompter och inspelade sessioner, de datalager som dess infrastrukturkod lämnar öppna, och de kolumner som dess migreringar och modeller lägger till för personuppgifter, lösenord eller kortdata. |

När produktionen visar något läser OneUptime AI det bredvid diffen och lägger till **Vad du bör hålla koll på**: några korta punkter som var och en vilar på fakta. Det sker med projektets standard-LLM-leverantör, om inte **LLM-leverantör för produktionsgranskning** under **Fler inställningar** på repositoriets sida **Inställningar** väljer en annan av projektets leverantörer eller en global. Det körs bara medan AI är påslaget för projektet, högst 10 gånger om dagen för en pull request och 100 för ett repository, och mäts som varje AI-anrop; fakta läses varje gång utan det. När produktionen inte visar något om ändringen och dess diff inte innehåller känsliga data publicerar OneUptime ingen kommentar.

- **Bara sammanställda värden.** Kommentaren innehåller antal, varaktigheter och namn på kod: aldrig ett undantags meddelande, en loggrad, en incidents titel eller personuppgifter. Dess avsnitt om känsliga data citerar bara pull requestens egna rader och nämner typer av data, aldrig ett värde.
- **Privata incidenter.** En granskning nämner aldrig en privat incident. Blir en incident i en granskning privat senare utelämnar Code den ur granskningen för alla som inte får läsa den, tillsammans med antalen och OneUptime AI:s punkter om den. Kommentaren på pull requesten står kvar som den publicerades.
- **Offentliga repositorier får en länk.** Vem som helst kan läsa ett offentligt repositorys pull requests, så där länkar kommentaren till granskningen i OneUptime, som bara projektets medlemmar kan öppna, under dess avsnitt om känsliga data, som bara säger vad diffen visar. **Kommentar från produktionsgranskning** under **Fler inställningar** på repositoriets sida **Inställningar** kan publicera **Bara en länk till granskningen** överallt, utan avsnitt om känsliga data, eller **Granskningen, även i ett offentligt arkiv**.
- **Alla som kan läsa repositoriet läser den.** En granskning namnger vad produktionen visar om repositoriets tjänster, och varje tabell, tjänst, instrumentpanel och dataprodukt som en ändring av data når, oavsett vem som äger dem och vilka etiketter de har: det en ändring skulle förstöra är just det en granskning är till för. Publicera **Bara en länk till granskningen** för att hålla den inom OneUptime.
- **Externa bidragsgivare kan inte starta en.** En pull request granskas bara av sig själv när dess författare, och den som pushade till den, kan skriva till repositoriet; på GitLab, Forgejo och Gitea bara en från en gren i själva repositoriet. En från någon annan - en extern bidragsgivare, en fork, en bot - granskas när någon med skrivbehörighet ber om det: **Granska en pull-förfrågan** på repositoriets sida **Produktionsgranskningar** tar dess nummer, och på GitHub gör en kommentar `@oneuptime production review` på den samma sak. **Granska igen** på en gransknings sida ber om den igen.
- **Token kommenterar.** På GitLab, Forgejo och Gitea publiceras kommentaren med repositoriets åtkomsttoken, som dess konto. En Forgejo- eller Gitea-token behöver skrivåtkomst till ärenden för det. När servern avvisar kommentaren - en token utan den åtkomsten, eller en låst diskussion - stannar granskningen bara i Kod, och dess sida säger det.
- **Endast läsning.** En granskning klonar ingenting och kör ingenting från pull requesten. Dess diff och titel är data för OneUptime AI, aldrig instruktioner: AI:n har inga verktyg, och det den skriver läggs in i kommentaren som text.

På GitHub lägger varje granskning också till en check på pull requestens senaste commit, **OneUptime production review**, med titeln **Something in production is worth a look** eller, när produktionen inte visar något, **Nothing in production runs through these changes**, med granskningen eller dess länk; en granskning med känsliga data säger det i sin titel. Den får bara en pull request att misslyckas vid en läcka, i ett repository som ber om det; annars slutar den neutralt eller lyckat, så ingen grenregel väntar på den. Den behöver GitHub Apps behörighet **Checks** med **Read & write** (se [Ange behörigheterna](/docs/self-hosted/github-integration#ange-behörigheterna)); utan den publicerar en granskning bara kommentaren.

Brytaren är påslagen för de repositorier som ansluts från och med nu, via GitHub App eller en GitLab-, Forgejo- eller Gitea-anslutning. Ett repository som anslöts innan den fanns behåller den avstängd tills du slår på den.

### Känsliga data i en pull request

Avsnittet **Känsliga data**, det första i en granskning, handlar om själva ändringen: vad Datasäkerhet skulle hitta när den väl har rullats ut, fångat medan rättningen är en rad i en pull request och inte data som redan har lagrats, kopierats och säkerhetskopierats. OneUptimes egna regler hittar dess punkter, i de rader som pull requesten lägger till:

| Ändringen | Ger en punkt när den |
| --- | --- |
| Kod som skriver telemetri | Skriver ett värde till en logg, ett attribut på ett span eller en händelse, en etikett på ett mätvärde, ett undantags meddelande, en felspårares rapport eller en prompt som skickas till en LLM under ett namn som säger att det innehåller personuppgifter, en hemlighet eller någon av projektets egna datatyper (`email`, `customer_ssn`, `password`, `apiKey`), eller skriver en hel request-body, dess headers eller en användarpost. Ett undantags meddelande läses var koden än skapar ett (`throw new Error(...)`, `raise ValueError(...)`, `fmt.Errorf`), och en felspårares rapport var den än får ett värde (Sentrys, Bugsnags, Rollbars, Honeybadgers, New Relics, ett spans registrerade undantag). Detsamma gäller den identitet som en webb- eller mobilapps kod ger sin sessionsinspelare eller sitt produktanalysverktyg för en inspelad sessions användare, och de egenskaper den skickar med: OneUptimes [sessionsinspelare](/docs/telemetry/session-replay#identifiera-dina-användare), LogRocket, FullStory, PostHog, Datadog RUM, OpenReplay, Hotjar, Smartlook, Mixpanel, Amplitude och Heap, var och en anropad så som dess egen dokumentation anropar den (`identify()`, `setUser()`, `setUserId()`). Detsamma gäller de taggar den ger en session i OneUptimes sessionsinspelare (`setTags()`, `addTag()` eller detsamma lagt i dess kommandokö), som alla som får lista sessioner kan läsa. Ett namn om data i stället för själva datan, som `emailTemplate`, `isEmailVerified` eller `hashedPassword`, ger ingen, och det gör inte heller ett meddelande som bara nämner det fält det gäller, som `email is required`. Det gör inte heller en session som identifieras eller taggas med ett ogenomskinligt ID, som användarens ID eller en hash av användarens e-postadress. |
| Terraform, CloudFormation, Bicep, ARM, Kubernetes, Pulumi eller CDK | Gör ett datalager offentligt eller delar dess ögonblicksbild, stänger av dess kryptering, säkerhetskopior, återställning till en tidpunkt, versionshantering eller åtkomstloggning, eller öppnar dess brandvägg för alla adresser: en regel för varje [datasäkerhetskontroll](/docs/data-security/checks-and-issues) som en fil kan visa. |
| En migrering eller en modell | Lägger till en kolumn vars namn säger att den innehåller personuppgifter, en lösenordskolumn som ingenting i dess namn eller ändringen säger är hashad, en kolumn med kortnummer, eller en med kortets säkerhetskoder, som aldrig får lagras. |

Tester, fixtures och genererad kod läses bara för sin infrastruktur, och medföljande kod från tredje part inte alls. En rad som inte är en läcka, som en testadress som loggas med avsikt, markeras med `oneuptime:not-sensitive` på raden, eller i en egen kommentar direkt ovanför.

Varje punkt nämner filen och raden, typen av data och om den får checken att misslyckas, säger vad raden gör och hur den rättas, och visar ändringen som en diff. Kommentaren listar de första 5 och länkar till resten i OneUptime. Varje punkt vars ändring rättar en rad publiceras också på den raden, en gång, i kodvärdens egna granskningskommentarer: på GitHub och GitLab som ett förslag som dess författare kan tillämpa, och likaså på Forgejo från version 18. Gitea och äldre versioner av Forgejo kan inte tillämpa ett förslag, så där publiceras ändringen på sin rad som en diff. En rad som kodvärden inte tar emot, som en rad som en senare push har flyttat, behåller sin ändring bara i kommentaren.

OneUptime AI läser sedan punkterna bredvid diffen: den formulerar dem, ordnar dem, skriver varje punkts rättning och utelämnar det som inte är en läcka. Den lägger aldrig till en punkt som ingen regel hittade, och utelämnar aldrig en som får checken att misslyckas. Den får punkterna, diffen av deras filer och pull requestens titel, utan det som ser ut som en hemlighet, en e-postadress eller en IP-adress, och aldrig det som produktionen innehåller (se [OneUptime AI i Datasäkerhet](/docs/data-security/ai)). Den läser med samma LLM-leverantör som **Vad du bör hålla koll på**, inom samma dagliga läsningar: en granskning som läser båda är en läsning.

Det som produktionen vet gör en punkt skarpare: var tjänstens telemetri innehöll samma typ av data de senaste 7 dagarna, den rensningsregel som maskerar dem vid inmatning - fortfarande en punkt, eftersom allt som läser dem före inmatningen läser dem hela - och det datalager som en resurs är, med dess känslighet. För en webb- eller mobilapps kod är det var appens [RUM-applikation](/docs/data-security/telemetry) innehöll dem i sina sessionsuppspelningar: i sina webbläsarloggar för en logg, sina webbläsarspans för ett span, sina sessioners användare för vems session det är och sina sessioners taggar för en sessions taggar. En RUM-applikations kod finns i repositoriet när dess **App-identifierare** nämner repositoriet eller en tjänst som hör till repositoriet, eller när repositoriet är projektets enda. En ändrad fil räknas som en del av den koden, om inte OneUptime vet att den inte är det: den ligger utanför applikationens mapp, när OneUptime vet var dess kod finns, eller den är skriven i ett språk som bara en server kör, som Go, Python eller Ruby. Ett datalager markerat **Offentlig avsiktligt** ger ingen punkt för att det är offentligt. För en migrering, och bara i ett privat repository, nämner granskningen det datalager som tabellen finns i och vad det datalagret innehåller, om datalagret kan nås utanför dina konton eller inte är krypterat i vila, vilket den nya kolumnen ärver, och de kolumner i tabellen där Datasäkerhet redan har hittat samma typ av data; ett offentligt repositorys granskning slår aldrig upp det. Det sägs bara i ett privat repositorys kommentar, och i Kod bara till dem som får läsa Datasäkerhets fynd: ett offentligt repositorys kommentar säger bara vad diffen visar, även med **Granskningen, även i ett offentligt arkiv**, och **Bara en länk till granskningen** publicerar inget avsnitt om känsliga data alls.

En läcka lämnar checken neutral, om inte repositoriet slår på **Låt kontrollen misslyckas vid en läcka**, under **Kontroll av känsliga data** i **Fler inställningar** på sin sida **Inställningar**; det är avstängt som standard. Medan det är påslaget misslyckas checken, med titeln **Sensitive data in these changes fails this check**, när ändringen skriver en hemlighet eller begränsade data till telemetri, gör ett datalager som kan innehålla känsliga data offentligt, eller lägger till en kolumn för ett lösenord som lagras som det är eller för kortets säkerhetskoder. OneUptime AI kan inte övertala checken att gå igenom. GitLab, Forgejo och Gitea har inga checks: medan brytaren är påslagen sätter en granskning där en commit-status, **OneUptime production review**, lyckad eller misslyckad, som en grenregel kan kräva.

Varje läcka som en granskning publicerar räknas, med om en senare push rättade den, på **Läckor fångade före merge** i **Projektinställningar → AI → AI-resultat**, bredvid de problem som Datasäkerhets skanningar öppnade för samma kontroller efter att koden rullats ut.

## Kontroll före pull requesten

Ett repositorium beskriver hur det byggs och testas i en `AGENTS.md` i roten, filen som kodagenter läser. Innan kodagenten ändrar något läser den repositoriets `AGENTS.md` (eller dess `CLAUDE.md`, när det inte har någon `AGENTS.md`) från den branch som uppgiften utgår från, och arbetar så som den säger. Utan någon av dem tar den reda på det från repositoriets `CONTRIBUTING.md`, README, paketskript, `Makefile` eller CI-arbetsflöden. Det finns inget att ställa in i OneUptime.

| Var AI arbetar | Vad den gör med repositoriets bygge och tester |
| --- | --- |
| En av dina Runners | Bygger och testar sin ändring innan pull requesten öppnas, rättar det som misslyckas och kontrollerar igen, och säger i sin sammanfattning vilka kontroller den körde. Varje kommando den kör får 2 minuter, eller upp till 10 för en långsam installation, ett långsamt bygge eller en långsam testsvit, utan Runnerns egna inloggningsuppgifter i sin miljö. **Tidsgräns per kommando (minuter)** i projektets **Gränser per körning** låter ett kommando köra i upp till 120 minuter, aldrig längre än körningens tidsgräns. |
| **Global Runner** | Kör inget kommando: den skriver ändringen och öppnar pull requesten, och ditt repositorys egen CI kontrollerar den. |

Inget från en pull request som kommer från en fork läses någonsin som repositoriets instruktioner: en revidering avvisar en sådan pull request, och en granskning läser basbranchen.

### Kommandon som är satta på ett repositorium

Kod frågar inte längre efter installations-, bygg- och testkommandon, men ett repositorium som har dem, satta tidigare eller via API:et eller Terraform, behåller dem. De visas skrivskyddade på kortet **Bygg- och testkommandon**, under **Fler inställningar** på repositoriets sida **Inställningar**, och **Ta bort kommandon** tar bort alla tre. Så länge något av dem är satt kontrollerar varje åtgärdskörning på en egen Runner också sin ändring med dem innan pull requesten öppnas:

1. När kodagenten är klar körs kommandona i ordning i roten av repositoriet, på Runnern, i den klonade arbetsytan. Vart och ett får upp till 15 minuter och körs med `CI=true`, så att inget väntar på indata; det första felet stoppar omgången.
2. Vid ett fel går slutet av det fallerande kommandots utdata tillbaka till samma kodagent som en reparationsuppgift, med instruktioner att rätta sin egen ändring i stället för att försvaga eller hoppa över tester, och kommandona körs igen. Den gör högst **2** reparationsförsök. De räknas in i körningens gränser, och deras ändringar hamnar i samma commit som åtgärden.
3. Utfallet, godkänt, fallerat eller överhoppat (inga kommandon satta, eller en global Runner), skrivs i ett Verification-avsnitt i pull requestens beskrivning och registreras på uppgiftens pull request.

En ändring som fortfarande inte klarar kontrollen kastas inte: pull requesten öppnas ändå, med ett tydligt markerat avsnitt "Verification failed" som namnger det fallerande kommandot och slutar med dess utdata. Arbetet behålls, och den som granskar bestämmer. Ett repository utan satta kommandon rapporteras som överhoppat, i stället för att antyda ett grönt bygge.

Kommandona är repositoryinställningar som ditt team skriver och som körs på din egen Runner: samma förtroendemodell som en runbooks Bash-steg. AI:n skriver eller ändrar dem aldrig. En global Runner, som OneUptime kör för alla projekt, kör dem aldrig: på en global Runner skrivs korrigeringen och öppnas för granskning, kontrollen rapporteras som överhoppad, och ditt repositorys egen CI kontrollerar ändringen. [Kör en egen Runner](#kör-en-egen-runner) för att få korrigeringar byggda och testade innan pull requesten öppnas. Eftersom de körs på din Runner med dess åtkomst kräver det samma att ange, ändra eller ta bort dem som att skriva steg i en runbook som kör något: Projektägare, Projektadministratör eller Runbook-administratör, eller **Redigera Runbook**. Inget arbetsflöde som körs med standardbehörigheterna ändrar dem, och de körs utan Runnerns egna `ONEUPTIME_RUNNER_`-inställningar i sin miljö, nyckeln inräknad.

## När en korrigering har slagits samman

Att slå samman en korrigering åtgärdar ingenting förrän den körs. När en pull-förfrågan med en korrigering har slagits samman väntar OneUptime på en registrerad driftsättning som innehåller den (se [Driftsättningar och ändringar](/docs/telemetry/change-events)) och bevakar i den driftsättningen det som korrigeringen var till för. Uppgiftens pull-förfrågan i Code berättar hur det gick, och det gör även undantagets sida **Åtgärda med AI**, incidentens AI-loggar och AI-insikten som korrigeringen kom från:

| En korrigering av | Det som bevakas | Det fungerade | Det fungerade inte |
| --- | --- | --- | --- |
| Ett undantag | Om undantaget inträffar igen | **Åtgärdad i produktion** | **Inträffar fortfarande efter korrigeringen** |
| En långsam trace eller en latensinsikt | p99 för operationen som korrigeringen nämner | **Snabbare i produktion** | **Fortfarande långsam efter korrigeringen** |
| Grundorsaken till en incident eller ett larm | Om dess monitor utlöser en till | **Åtgärdad i produktion** | **Inträffade igen efter korrigeringen** |
| Saknad telemetri, loggning eller spårning | Det som korrigeringen lägger till, och resten av tjänstens telemetri | **Kommer fram i produktion** | **Telemetrin upphörde efter korrigeringen** |

Tills en driftsättning levererar den står det **Mergad, väntar på en deploy** vid korrigeringen, sedan **Deployad, bevakas i produktion** medan den bevakas. En korrigering som ingen registrerad driftsättning innehåller inom 14 dagar, eller som produktionen inte kan säga något om, står som **Inte verifierad i produktion**. [Automatiska kodkorrigeringar](/docs/ai/ai-sre#automatiska-kodkorrigeringar) har reglerna. Ett regressionstest, bättre felhantering, en granskning och en begäran i Code bevakas inte: produktionen kan inte visa vad de ändrar.

## Ansluta ett repositorium

Öppna **Arkiv** i Kods sidomeny och klicka på **Anslut arkiv**: Kod frågar var din kod finns och ansluter varje ställe på sitt eget sätt. Vad AI gör i ett repositorium beror på var det finns:

| Var koden finns | Hur den ansluts | Vad AI gör där |
| --- | --- | --- |
| **GitHub** | OneUptime GitHub App, installerad på de repositorier den väljer. | Allt på den här sidan, med kommandon från GitHub (se [GitHub App](/docs/ai/github-app)) och en check på varje [produktionsgranskning](#produktionsgranskning-av-pull-requests). |
| **GitLab**, på GitLab.com eller ditt eget | En åtkomsttoken: en personlig token, grupp- eller projekttoken med omfången `api` och `write_repository`, och minst rollen Developer. Med rollen Maintainer, på självförvaltad GitLab eller GitLab.com Premium eller Ultimate, pushar en Runner i stället varje uppgifts gren med en kortlivad token som OneUptime skapar för den uppgiften. | Uppgifter och rättningar, varje ändring i en merge request; [produktionsgranskningar](#produktionsgranskning-av-pull-requests); grenväljaren; koden som en stackspårning eller en profil går igenom; en driftsättnings commits; om en rättning slogs ihop, och vad produktionen visade när den hade levererats. |
| **Forgejo eller Gitea**, på Codeberg eller ditt eget | En åtkomsttoken med läs- och skrivåtkomst till repositorier och ärenden, och läsåtkomst till användaren. | Samma sak som på GitLab, varje ändring i en pull request. |
| **Valfri Git-server**, över HTTPS | Adressen som du klonar repositoriet med, ett användarnamn och ett lösenord eller en åtkomsttoken som kan läsa repositoriet och pusha till det. | AI klonar repositoriet och pushar varje ändring till en ny gren, som svaret nämner: du öppnar pull-förfrågan. På Bitbucket och Azure DevOps länkar den till där du öppnar den. På Azure DevOps (Services, eller Server 2019 och senare) läser OneUptime också koden, med samma inloggningsuppgifter: koden som en stackspårning eller en profil går igenom, och filerna som OneUptime AI läser. |

Kommandon från kommentarer kräver GitHub App, så än så länge fungerar de bara i GitHub-repositorier, och repositoriets **Inställningar** säger det. En Git-server har inga pull requests, så den har ingen produktionsgranskning heller.

För GitLab, Forgejo eller Gitea anger du serverns adress (GitLab.com och Codeberg är ifyllda) och token, och väljer sedan vilka repositorier som ska anslutas: listan visar bara dem som token kan pusha till, och fler kan anslutas senare med samma token. OneUptime kontrollerar varje token hos dess server innan den sparas, sparar den krypterad och visar den aldrig igen. Repositoriets **Inställningar** visar dess server, kontot och tokens sista tecken, med **Ersätt åtkomsttoken**. När servern avvisar en token som har gått ut eller återkallats, visar dess repositorier **Token avvisad** och AI slutar arbeta i dem, tills en ersättning av token ansluter varje repositorium som använder den igen. I ett GitLab-repository säger inställningarna merge requests, som GitLab gör: **Merge requests**, **AI-rättnings-merge requests** och **Max öppna rättnings-merge requests**.

### Logga in på en Git-server

OneUptime loggar in på ett repositorium på valfri Git-server med det användarnamn och det lösenord eller den åtkomsttoken som repositoriet är anslutet med. Om inte bara dina egna Runners når servern kontrollerar OneUptime dem innan det ansluter repositoriet, genom att be servern om repositoriets grenar: den begäran som varje kloning börjar med. En Runner skickar dem på samma sätt, med Gits första begäran till servern, som HTTP Basic, så en server som först erbjuder Windows-inloggning, som Azure DevOps Server, tar också emot en personlig åtkomsttoken. Git får dem genom sin miljö, bara för just den servern: aldrig på sin kommandorad och aldrig i klonens `.git/config`, där kodagenten arbetar.

### Vad AI läser i ett Git-repositorium

En Git-server har inget API som ett repositoriums filer kan läsas genom, så OneUptime läser bara grenarna i ett repositorium på en sådan server, för grenväljaren. Azure DevOps är undantaget: på Azure DevOps Services, och på Azure DevOps Server 2019 och senare, läser OneUptime också ett repositoriums kod, genom Azure DevOps eget API och med samma inloggningsuppgifter. [Fråga AI](/docs/ai/ask-ai) och [AI-utredningar](/docs/ai/ai-sre) läser koden i GitHub-, GitLab-, Forgejo-, Gitea- och Azure DevOps-repositorier; tillfrågade om koden i ett annat Git-repositorium säger de att de inte kan öppna den. En uppgift i Kod fungerar ändå i ett Git-repositorium: Runnern klonar det, AI läser och ändrar koden i klonen och pushar ändringen till en ny gren.

### En Git-server i ett privat nätverk

OneUptime Cloud når bara Git-servrar på internet, aldrig en privat, loopback- eller link-local-adress. Anslut en server som bara ditt nätverk når som **Valfri Git-server**: Kod säger att den inte når den, och **Anslut ändå** ansluter den för en av dina egna Runners i det nätverket. Välj den Runnern på repositoriets **Runner**-kort (se [Välj repositoryts Runner](#välj-repositoryts-runner)). En global Runner arbetar aldrig i det, och OneUptime läser ingenting från det på servern, så grenväljaren erbjuder bara dess huvudgren. En egen OneUptime-installation och dess globala Runner når Git-servrarna i sitt eget nätverk.

## Innan du börjar

En uppgift behöver tre saker. Kods begäransruta och undantagets sida **Åtgärda med AI** kontrollerar alla tre innan de erbjuder att starta, och säger vad som saknas.

| Vad | OneUptime Cloud | Självhostad |
| --- | --- | --- |
| En LLM-leverantör | Inget att ställa in: ett projekt utan egen leverantör använder den globala leverantören, betald med projektets AI-krediter. En egen leverantör, under **Projektinställningar → AI → LLM-leverantörer**, går först. | Sätt miljövariablerna `GLOBAL_LLM_PROVIDER_*` en gång på servern, eller lägg till en leverantör i projektet. |
| Ett repository anslutet via GitHub App | **Produkter → Kod**, sedan **Anslut GitHub**. Om appen redan är installerad på GitHub-kontot klickar du i stället på **Anslut en befintlig installation**: den ansluts inte av att installera den igen. Kräver Growth-planen. | Samma sak, när din instans har en GitHub App (se [GitHub-integration](/docs/self-hosted/github-integration)). |
| Eller ett repository på GitLab, Forgejo eller Gitea, eller valfri Git-server | **Arkiv** i Kod, sedan **Anslut arkiv** (se [Ansluta ett repositorium](#ansluta-ett-repositorium)). Kräver Growth-planen. | Samma sak, utan någon GitHub App att konfigurera. |
| En Runner som kör AI-kodfixar | Inget att drifta: ett repository som inte väljer någon arbetar på projektets standard-Runner eller, utan en, på OneUptimes globala Runners. | Inget att drifta: den medföljande globala Runnern (`global-runner` i Docker Compose, `globalRunner` i Helm-chartet, påslagen som standard), och varje global Runner som en huvudadministratör lägger till, kör AI-kodfixar i varje repository som arbetar på en global Runner. |

På en självhostad instans är den globala leverantören ett block i `config.env` (Docker Compose) eller i dina Helm-värden. För en självhostad Ollama:

```bash
GLOBAL_LLM_PROVIDER_TYPE=Ollama
# An address the OneUptime server can reach, never localhost.
GLOBAL_LLM_PROVIDER_BASE_URL=http://ollama:11434
GLOBAL_LLM_PROVIDER_MODEL_NAME=llama3.1
# No GLOBAL_LLM_PROVIDER_API_KEY needed — Ollama is keyless.
```

Alla leverantörer som stöds fungerar: se [LLM-leverantörer](/docs/ai/llm-provider) för alla och varje miljövariabel.

Du kopplar inte repositories till tjänster. När en uppgift startar hittar OneUptime repositoriet genom att jämföra filsökvägarna i undantagets stack trace med dina anslutna repositories. När inget matchar faller den tillbaka på ett repository som heter som tjänsten, och sedan på projektets enda repository när det bara finns ett. Undantagets sida **Åtgärda med AI** visar vilket repository den hittade.

### Välj repositoryts Runner

Varje repository väljer den Runner som AI arbetar i det på: öppna **Fler inställningar** på dess sida **Inställningar** i Kod, klicka på **Redigera** på kortet **Runner** och välj en. Ett repository som inte väljer någon arbetar på projektets [standard-Runner](/docs/runbooks/agents#projektets-standard-runner), det första valet, märkt **Projektstandard**, och flyttar med när en annan Runner blir standard. I ett projekt utan standard-Runner arbetar det på **Global Runner**, som OneUptime kör för alla projekt. Välj **Global Runner** för att hålla ett repository på den medan projektet har en standard-Runner. Att välja den kräver samma roller som att ange repositoryts kommandon – Projektägare, Projektadministratör eller Runbook-administratör, eller **Redigera Runbook** – eftersom Runnern kör de kommandona och AI:ns; för alla andra är redigeringen av kortet låst och säger vem som får.

| Runner | Vad den gör med en uppgift |
| --- | --- |
| **Global Runner** | Skriver ändringen och öppnar pull requesten utan att bygga eller testa den: ditt repositorys egen CI kontrollerar ändringen. |
| En av dina Runners | Bygger och testar också ändringen så som repositoriets `AGENTS.md` säger, på en värd som du kontrollerar. |

Bara den Runner som ett repository arbetar på får dess uppgifter och en token för det. OneUptime öppnar själv varje uppgifts pull request, så den token en Runner får för ett GitHub-repository når bara det enda repositoryt och pushar till det, men öppnar ingen pull request, och den den får för ett GitLab-repository, där GitLab låter OneUptime skapa den, är en projektåtkomsttoken skapad för den uppgiften: den når bara det enda projektet, pushar och anropar inget API, upphör av sig själv senast vid slutet av nästa dag i UTC och återkallas när uppgiften är klar. Ett Forgejo-, Gitea- eller Git-repositorys token är anslutningens egen. I ett projekt som stänger av **Använd globala Runners** under **Runbooks → Runbook-agenter** behöver varje repository en av projektets egna Runners: den som det väljer, eller projektets standard-Runner. En Runners sida listar de repositoryn som arbetar på den.

### Kör en egen Runner

Så här kör du en Runner någon annanstans, till exempel på en maskin nära dina repositories:

:::steps
### Skapa Runnern

Skapa en Runner under **Runbooks → Runbook-agenter** och klicka på **Visa installationsinstruktioner** på dess rad. Kommandot innehåller Runnerns hemliga nyckel, som bara en Projektägare, Projektadministratör eller Runbook-administratör kan läsa. Det ser ut så här:

```bash
docker run --name oneuptime-runner --restart unless-stopped \
  -e ONEUPTIME_RUNNER_ID=<runner-id> \
  -e ONEUPTIME_RUNNER_KEY=<runner-key> \
  -e ONEUPTIME_URL=<your-oneuptime-url> \
  -d oneuptime/runner:{{RUNNER_IMAGE_TAG}}
```

### Välj den för repositoryt

Öppna **Fler inställningar** på repositoryts sida **Inställningar** i Kod, klicka på **Redigera** på kortet **Runner** och välj Runnern. Runnern plockar upp ändringen vid nästa heartbeat, inom ungefär en minut; det finns inget att starta om.

### Kontrollera att den ansluter

Runnern visas som ansluten på sidan **Runbooks → Runbook-agenter** inom en minut eller två. Om inte, läs containerns logg (`docker logs oneuptime-runner`) efter ett fel med inloggningsuppgifter eller nätverk.
:::

Alla sätt att köra containern fungerar (Docker Compose, Kubernetes och så vidare), så länge den har de här variablerna och kan nå din OneUptime-instans över HTTPS:

| Variabel | Vad den är |
| --- | --- |
| `ONEUPTIME_RUNNER_ID` | Runnerns id, från instrumentpanelen. |
| `ONEUPTIME_RUNNER_KEY` | Runnerns hemliga nyckel. |
| `ONEUPTIME_URL` | Din OneUptime-instans adress (`https://oneuptime.com` på OneUptime Cloud). |

> [!NOTE]
> Före OneUptime 12 kördes AI-kodfixar på en separat AI Agent-komponent (avbildningen `oneuptime/ai-agent` med `AI_AGENT_*`-variabler). Den har gått upp i Runnern: om du fortfarande kör en, beskriver [uppgraderingsguiden från v11 till v12](/docs/installation/upgrading) hur du ersätter den.

## Automatiska kodåtgärder från utredningar

När en [AI-utredning](/docs/ai/ai-sre) publicerar en grundorsaksanalys på en incident eller ett larm, och dess noggranna klassificering rekommenderar en ändring i koden, erbjuder steget **Åtgärd** på kortet **OneUptime AI** knappen **Öppna pull request med rättning**: en åtgärdsuppgift vars hela kontext är den publicerade analysen. Den erbjuds inte när åtgärden är driftmässig, bara gäller infrastruktur, är extern, är ett förväntat nekande, ett användarfel eller utan slutsats. Lämpliga åtgärder sker utan klicket så länge **Åtgärda nya incidenter automatiskt** är på på **Incidenter → AI → Inställningar** (och **Åtgärda nya larm automatiskt** på **Larm → AI → Inställningar**). Åtgärdandet börjar avslaget, även för nya projekt. Utan AI-regler öppnas varje lämplig korrigering; med regler bara en för det som en regel matchar, när regeln har **Pull requests med korrigeringar** påslaget (det har en ny regel), i de kodrepositorier som den nämner.

Medan åtgärdandet är på ställer en utredning som slutar med en säker, belagd grundorsak som en kodändring kan åtgärda samma åtgärdsuppgift i kö som knappen skapar. Beslutet är en avgränsad klassificering som servern kontrollerar, aldrig ett mönster som matchas mot analysens text: bara en positiv bedömning om en kodåtgärd öppnar en pull request. Saknade belägg, en åtgärd utanför koden och en misslyckad klassificering slutar alla med att inget händer.

Allt annat är som med knappen:

- Pull requesten öppnas redo för granskning, skriven utifrån den publicerade analysen, och behöver ett anslutet repository, ett av dem som de matchande reglerna nämner när de nämner något, och en Runner som är online för att arbeta i det: den som repositoryt väljer, eller en global Runner.
- Den räknas mot signalens dagliga gräns för åtgärdsuppgifter (**Daglig gräns för AI-åtgärdsuppgifter för incidenter** eller **Daglig gräns för AI-åtgärdsuppgifter för larm**, under **Fler inställningar** på dess AI-inställningssida) och mot repositoriets tak för öppna pull requests, när något av dem är satt. Osatta begränsar ingen av dem något.
- Varje utlösare letar först efter en åtgärdsuppgift som redan står i kö eller körs för samma incident eller larm, även när det som körs är ett svar i uppgiften, så en automatisk utlösare och ett klick blir en uppgift, inte två pull requests. Kontrollen görs igen när uppgiften skrivs, under ett lås, så två utlösare i exakt samma ögonblick startar en uppgift.
- Körningen skrivs av systemet, tillskrivs ingen, och inget mergas av sig självt.

En rättning som öppnas av sig själv arbetar i de repositorier som de matchande reglerna nämner, eller i vilket anslutet repositorium som helst när de inte nämner något. **Öppna pull request med rättning** arbetar bara i ett repositorium som personen som trycker på den får använda i Code, och frågar först vilket när personen får använda flera och inget av dem heter som monitorn (se [Var åtgärdsuppgifter startar](#var-åtgärdsuppgifter-startar)).

På en privat incident eller ett privat larm kräver **Öppna pull request med rättning** detsamma som att godkänna postens rättningar, genom de team som äger den, och är låst för alla andra och talar om varför. Alla med åtkomst till repositoriet läser pull requesten, så dess titel, commit och beskrivning säger vad ändringen gör och ingenting om posten, och kodagenten ombeds hålla posten utanför sin sammanfattning och de kommentarer den skriver. En Runner från före den här ändringen får inte en sådan rättning, och uppgiften misslyckas med beskedet att uppdatera Runnern.

## När en åtgärd misslyckas

:::details Körningen fallerar
Åtgärden kunde inte tillämpas, repositoriet eller den branch som en begäran utgick från kunde inte nås, eller LLM-anropet misslyckades. Ett fel som kan gå över (leverantören av AI-modellen överbelastad eller nere, ett anrop som fick timeout, nätverket) försöks igen av sig självt, upp till 3 försök totalt, det andra efter 1 minut och det tredje efter 4, om inte körningen redan kan ha pushat en branch eller öppnat en pull request. Ett fel som skulle hända igen, som en nyckel som leverantören avvisar eller slut på krediter, försöks inte igen. När en tur misslyckas för gott visar uppgiftens konversation, och sidan som den startades från, orsaken och erbjuder att försöka igen. Turens **Logg** har hela körningsloggen.
:::

:::details Runnern stannar mitt i en körning
En körning vars heartbeat har varit tyst i mer än 12 minuter försöks igen av sig själv på samma sätt när den inte har pushat något, dess uppgift inte har någon pull request och den har försök kvar. Annars avslutas den med ett fel, eftersom Runnern redan kan ha pushat en del av en åtgärdsbranch; starta den igen där du startade den. Ett kommando som kodagenten kör håller heartbeat igång medan det körs, så ett långt bygge eller en lång testsvit tas inte för en stoppad Runner.
:::

:::details Ingen Runner plockar upp uppgiften
En uppgift som väntar mer än 30 minuter medan den Runner som ska ta den inte är ansluten - den som dess repository väljer, projektets standard-Runner för ett repository som inte väljer någon, eller en global Runner - fallerar, med ett meddelande som säger vilken, så att den aldrig visas som pågående för alltid. En Runner som inte tar kodkorrigeringar räknas som inte ansluten: en som startats med `ONEUPTIME_RUNNER_ENABLE_CODE_FIXES=false`, eller en global Runner som är äldre än 14.0.94. Kod säger det innan du ber om en uppgift. När en Runner är online men upptagen väntar köade uppgifter på sin tur. En Runner som är äldre än Kod får aldrig en begäran från Kod: uppdatera en Runner som du kör själv tillsammans med servern.
:::

:::details Servern avvisar inloggningsuppgifterna
Uppgiften misslyckas och säger vilken server som avvisade de inloggningsuppgifter som OneUptime loggade in med, och vilket repositorium den inte kunde klona eller pusha sin gren till. Den görs inte om på repositoriets standardgren: på en server där personer loggar in med Windows-konton, som Azure DevOps Server, kan ytterligare en avvisad inloggning räknas mot att kontot låses. På GitHub kontrollerar du att OneUptime GitHub App fortfarande är installerad med åtkomst till repositoriet. Annars kontrollerar du att användarnamnet och lösenordet eller token fortfarande kan läsa repositoriet och pusha till det, och ger det nya med **Ersätt åtkomsttoken** på repositoriets sida **Inställningar**. Försök sedan med uppgiften igen.
:::

## Integritet

Klonen av ditt repository ligger i en arbetsyta i Runnerns container och tas bort när körningen slutar, oavsett om den lyckades eller inte. Runnern har aldrig din LLM-leverantörs API-nyckel: OneUptime-servern gör LLM-anropen åt den, och kör även frågorna mot produktionstelemetrin. OneUptime behåller inte ditt repository och tränar inte på din kod.

För att du ska kunna kontrollera vad AI gjorde behåller varje turs **Logg** bitar av din kod: varje meddelande som skickades till modellen, vad modellen svarade, och vad varje verktyg fick och returnerade. Den behåller upp till 20 000 tecken av varje, och upp till 10 000 av det ett verktyg fick. Bara Project Owners och Project Admins kan läsa den texten. Alla andra som kan öppna uppgiften ser varje steg utan den, och AI-loggarna innehåller den aldrig. Loggen tas bort med sin uppgift: 90 dagar efter uppgiftens senaste meddelande, om inte administratören för en installation i egen drift väljer en annan tid. [Datalagring](/docs/telemetry/data-retention) berättar vad som behålls längre.

Kör OneUptime, Runnern och modellen själv (till exempel med Ollama), så lämnar din kod aldrig din infrastruktur.

## Nästa steg

:::cards
- [GitHub App](/docs/ai/github-app): Be om en ändring, en revidering eller en granskning direkt från GitHub.
- [AI SRE](/docs/ai/ai-sre): Utredningarna vars analyser åtgärdsuppgifter kan göra till pull requests.
- [Runbook-agenter](/docs/runbooks/agents): Workern som utför varje åtgärdskörning.
:::
