# Efteranalyser

En efteranalys är genomgången efter en incident: vad som hände, varför, vad det kostade dina användare och vad som ändras nu. I OneUptime skriver du den på själva incidenten. Ditt team skriver den tillsammans: alla som har den öppen ser varje ändring medan den skrivs, och kan kommentera dess ord och nämna de personer den behöver. Den kan börja från din egen mall eller från ett utkast av OneUptime AI, och den kan publiceras på din statussida som incidentens avslutande uppdatering. Varje efteranalys har också en status, och **Incidenter → Efteranalyser** visar efteranalysen för varje incident, så att du ser vilka som fortfarande saknas.

:::cards
- [Skriv en efteranalys](#skriv-en-efteranalys): På incidentens sida Efteranalys, tillsammans och i realtid.
- [Kommentera och nämn personer](#kommentera-och-nämn-personer): Diskutera dess ord och ta in de personer den behöver.
- [Versionshistorik](#versionshistorik): Varje tidigare version, att jämföra och återställa.
- [Börja från en mall eller ett AI-utkast](#börja-från-en-mall-eller-ett-ai-utkast): Din disposition, eller en som OneUptime AI fyller i.
- [Publicera den på din statussida](#publicera-den-på-din-statussida): Visa den för kunderna och meddela prenumeranter en gång.
- [Följ hur långt varje efteranalys har kommit](#följ-hur-långt-varje-efteranalys-har-kommit): Inte påbörjad, Utkast, Slutförd eller en egen status.
- [Se alla efteranalyser](#se-alla-efteranalyser): Filtrera på ägare, allvarlighetsgrad och status för att hitta dem som fortfarande saknas.
- [Följ upp åtgärdspunkter](#följ-upp-åtgärdspunkter): Vad teamet ska göra, vem som äger varje punkt och vad den blev till.
- [Efteranalyser för episoder](#efteranalyser-för-episoder): En genomgång för en grupp incidenter.
:::

## Hur en efteranalys kommer till

En efteranalys har tre delar, alla på incidenten: det den säger, som ditt team skriver tillsammans och som OneUptime sparar som incidentens anteckning för efteranalys, i Markdown; dess bilagor, som skärmbilder och rapporter; och om den visas på din statussida. De finns på incidentens sida **Efteranalys**, under **Utredning** i dess sidomeny. Det den säger finns på kortet **Efteranalys**, med dess kommentarer och dess tidigare versioner; dess bilagor och statussidan finns på kortet **Publicering** under det. En efteranalys har också en status, som säger hur långt den har kommit, och ägare: incidentens ägare.

```mermaid title="Från en löst incident till en publicerad efteranalys"
flowchart TB
    R["Incidenten är löst"] --> A["OneUptime AI skriver ett<br/>utkast, när utkast<br/>är påslagna"]
    R --> W["Eller så börjar du: tom,<br/>mall eller AI"]
    A --> E["Ditt team skriver den<br/>tillsammans"]
    W --> E
    E --> P{"Publicera på<br/>statussidan?"}
    P -->|"Ja"| S["Statussidan visar den"]
    S --> N["Prenumeranter får<br/>besked en gång"]
    P -->|"Nej"| K["Den stannar i ditt team"]
```

## Skriv en efteranalys

:::steps
### Öppna efteranalysen

Öppna incidenten och klicka på **Efteranalys** under **Utredning** i dess sidomeny. Kortet **Efteranalys** visar efteranalysens **Status** och **Ägare**, och sedan, under dem, de fakta från incidenten som den skrivs utifrån: **Allvarlighetsgrad**, **Startade** (när incidenten startade), **Tid till bekräftelse** och **Tid till lösning**. Medan incidenten fortfarande är öppen visas också **Varade** (hur länge den har pågått hittills). När den är löst visas **Varade** bara om den öppnades igen och löstes på nytt, eftersom värdet annars är detsamma som tiden till lösning. **Lägg till ägare** bredvid ägarna gör en person eller ett team i projektet till ägare av incidenten direkt där.

### Börja skriva

Klicka i efteranalysen, under fakta, och skriv. Markera ord för att formatera dem: en meny ovanför dem, eller under dem på en pekskärm, erbjuder **Fet**, **Kursiv**, **Genomstruken**, **Kod** och **Länk**. Rubriker, listor, uppgiftslistor, tabeller och citat är block. Skriv `/` för att lägga till ett block: **Incidentens tidslinje** infogar incidentens tillståndsändringar och anteckningar som en tabell, den äldsta först, och **Avsnitt för efteranalys** de avsnitt som en efteranalys besvarar, från sammanfattningen till lärdomarna, vart och ett med en rad som säger vad som hör hemma där. Så länge efteranalysen är tom erbjuder **Börja med**, under den, samma sak, och dessutom en mall eller ett utkast av OneUptime AI: se [Börja från en mall eller ett AI-utkast](#börja-från-en-mall-eller-ett-ai-utkast).

Klicka på en länk för att följa den: ett kort under den visar vart den leder, och ett klick på adressen öppnar den i en ny flik. Bredvid adressen ändrar **Redigera länk** vart den leder, och **Ta bort länk** lämnar orden kvar som vanlig text. Ctrl+klick (⌘+klick på en Mac) eller ett klick med mittenknappen öppnar en länk direkt, liksom Alt+Enter (⌥↵ på en Mac) med markören i länken. Alla som bara kan läsa efteranalysen öppnar en länk med ett klick.

### Skriv den tillsammans

Alla som har efteranalysen öppen kan skriva i den samtidigt: varje ändring syns för de andra medan den skrivs, med skribentens markör och namn. Kortets rubrikrad visar vilka fler som har den öppen, och om dina ändringar sparas: **Sparar…** och sedan **Sparad**.

### Lägg till bilder

Klistra in en skärmbild där den hör hemma, eller dra dit bilder från din dator. Du kan också skriva `/` och välja **Ladda upp bild**. En bild får vara upp till 10 MB. De andra ser den några sekunder efter att den har laddats upp. Klicka på en bild för att ändra dess storlek eller ta bort den.

Alla som kan läsa efteranalysen ser dess bilder: ditt team och, när efteranalysen är publicerad där, besökarna på din statussida.

### Bifoga filer

Rapporter, tidslinjer och andra filer läggs på kortet **Publicering**, under efteranalysen: klicka på **Redigera publicering**, lägg till dem under **Bilagor för efteranalys** och klicka på **Spara ändringar**.
:::

Det finns ingen Spara-knapp: varje ändring sparas medan den skrivs. Incidentens anteckning för efteranalys följer med tre sekunder efter att skrivandet gör en paus, och minst var 20:e sekund medan det pågår, så att statussidan, OneUptime AI och API:et läser det som ditt team har skrivit. De första orden flyttar efteranalysens status från **Inte påbörjad** till **Utkast**: se [Så flyttas en efteranalys](#så-flyttas-en-efteranalys).

En redigeringssession slutar när ingen har redigerat efteranalysen på två minuter. En session som ändrade den registreras en gång i incidentens flöde, med efteranalysen som den lyder då, och postas i incidentens Slack- eller Microsoft Teams-kanal om den har en. Den sparas också som en version: se [Versionshistorik](#versionshistorik). Så länge efteranalysen inte är publicerad får ingen prenumerant på statussidan höra om den. The entry is one line with a link to the postmortem, rather than the postmortem itself.

Att skriva en efteranalys kräver rollen Projektägare, Projektadministratör, Projektmedlem, Incidentadministratör eller Incidentmedlem, eller en anpassad roll med behörigheten Edit Incident. Alla som kan läsa incidenten kan läsa dess efteranalys. Den som inte kan skriva i den ser **Endast visning** i kortets rubrikrad, och efteranalysen som den är skriven.

För att skriva utan något annat på skärmen klickar du på **Helskärm**, den fyrkantiga knappen bredvid **⋯** i kortets rubrikrad, eller i menyn **⋯**. Efteranalysen fyller då fönstret, under en list som namnger incidenten och hela tiden visar vilka fler som har den öppen, om dina ändringar sparas, kommentarerna och menyn **⋯**. På en bred skärm stannar kommentarerna bredvid efteranalysen och rullar med den. Inget öppnas på nytt på vägen in eller ut: orden du läste stannar där de var, och det gör även en kommentar du höll på att skriva. **Avsluta helskärm**, eller Esc, tar tillbaka den till sidan; ett Esc som stänger en meny, en dialogruta eller listan `/` gör bara det. Alla som kan läsa efteranalysen kan läsa den i helskärm.

## Kommentera och nämn personer

Diskutera efteranalysen där den skrivs. **Kommentarer**, bredvid efteranalysen på en bred skärm och annars under den, visar de öppna trådarna: först de som gäller efteranalysens ord, i den ordning orden kommer, och sedan de som gäller hela efteranalysen. Panelen visas så länge det finns öppna trådar, och knappen i kortets rubrikrad som räknar dem, **Visa kommentarer** eller **Dölj kommentarer**, visar och döljer den.

Bredvid en lång efteranalys rullar kommentarerna med medan du läser: trådarna om texten på skärmen kommer fram, med ett streck längs kanten. Rullar du i kommentarerna eller öppnar en tråd stannar de där de är tills du rullar i efteranalysen igen; ett svar du håller på att skriva syns tills du publicerar det. **3 trådar ovanför** och **4 trådar nedanför**, över och under listan, räknar de öppna trådar som inte syns, och ett klick går till dem.

- För att kommentera några ord markerar du dem och klickar på **Kommentar** i menyn ovanför dem. Orden förblir markerade så länge tråden är öppen: klicka på dem för att öppna tråden, eller klicka på tråden för att hitta dem: de kommer fram och lyser upp en kort stund.
- För att kommentera hela efteranalysen klickar du på **Kommentera efteranalysen**, plusknappen högst upp i **Kommentarer**. På en efteranalys som ingen har kommenterat ännu öppnar **Visa kommentarer** panelen **Kommentarer** med rutan för den första kommentaren.
- **Svar**, under en tråd, besvarar den, och **Lös**, bocken på dess första kommentar, stänger den. **Visa lösta trådar** visar de stängda, var och en med vem som löste den, och **Öppna igen**, där **Lös** fanns, öppnar en av dem på nytt.
- I en kommentars meny **⋯** kan dess skribent välja **Redigera**, och dess skribent, en Projektägare eller en Projektadministratör kan välja **Ta bort**. Att ta bort kommentaren som inleder en tråd tar också bort dess svar.

För att nämna någon skriver du `@` och en del av namnet, i efteranalysen eller i en kommentar, och väljer personen bland projektets personer. De som nämns får besked via e-post och push, med orden runt omnämnandet och en länk till efteranalysen, om de inte ändrar sin inställning **Nämnd i en efteranalys** under **Användarinställningar → Aviseringsinställningar**, på fliken **Incidenter**.

- En kommentar meddelar de personer den nämner inom en minut, var och en en gång, även om den redigeras senare.
- Efteranalysen meddelar dem när dess redigeringssession slutar, så ett namn som skrivs och tas bort igen meddelar ingen, och den som den redan har nämnt får inte besked igen. The message names the person who mentioned them, even when others edited the postmortem after them.
- Bara medlemmar i projektet som kan läsa incidenten får besked, aldrig den som nämnde dem.

Att kommentera kräver rollen Projektägare, Projektadministratör, Projektmedlem, Incidentadministratör eller Incidentmedlem, eller en anpassad roll med motsvarande behörighet för efteranalyskommentarer: Create Postmortem Comment för att kommentera och svara, Edit Postmortem Comment för att redigera dina egna kommentarer och för att lösa trådar eller öppna dem igen, och Delete Postmortem Comment för att ta bort dina egna. Att läsa kommentarer kräver samma sak som att läsa incidenten. En privat incidents kommentarer är, precis som incidenten, bara synliga för användarna som äger den, medlemmarna i teamen som äger den, Projektadministratörer och Projektägare.

## Versionshistorik

**Versionshistorik**, i menyn **⋯** på kortet **Efteranalys**, visar efteranalysens tidigare versioner, den nyaste först:

- en varje gång en redigeringssession som ändrade den slutar, med när den slutade och vem som redigerade sist;
- en märkt **Innan den ersattes** varje gång en mall, ett AI-utkast eller en återställning ersatte det den sa;
- de som ditt team har sparat. För att spara en skriver du ett namn ovanför **Spara version**, till exempel **Skickad till kunden**, och klickar på knappen: versionen behåller efteranalysen som den lyder nu.

Klicka på en version för att läsa den: **Ändringar sedan dess** visar de rader som har lagts till och tagits bort sedan dess, och **Som den löd** visar versionen som den var. **Återställ den här versionen** får efteranalysen att lyda som den gjorde då, för alla som skriver i den. Det den sa precis innan sparas först som en version, så att även en återställning kan ångras.

För att ta med efteranalysen någon annanstans öppnar du samma meny **⋯**: **Kopiera som Markdown** kopierar den som den lyder nu, **Ladda ner Markdown** sparar den som en fil som är uppkallad efter incidenten, till exempel `incident-42-postmortem.md`, och **Skriv ut eller spara som PDF** öppnar webbläsarens utskriftsdialog, där du kan skriva ut den eller spara den som PDF. Bara efteranalysen skrivs ut: incidentens namn och de fakta den är skriven utifrån, sedan det den säger, utan dess kommentarer. Skriver du ut sidan från webbläsaren med Ctrl+P (⌘P på en Mac) skrivs samma sak ut. Alla som kan läsa efteranalysen kan göra alla tre.

Att spara en version kräver rollen Projektägare, Projektadministratör, Projektmedlem, Incidentadministratör eller Incidentmedlem, eller en anpassad roll med behörigheten Create Postmortem Version, och att återställa en kräver dessutom att man kan skriva efteranalysen. Att läsa versioner kräver samma sak som att läsa incidenten. En version ändras aldrig, och bara Projektägare och Projektadministratörer kan ta bort en, via API:et.

## Börja från en mall eller ett AI-utkast

**Tillämpa mall** och **Generate with AI** fyller i efteranalysen åt dig. De finns i menyn **⋯** på kortet **Efteranalys**, och i **Börja med**, under efteranalysen, så länge den är tom: **Tillämpa mall** så snart projektet har en mall för efteranalys, och **Generate with AI** så länge AI är påslaget för projektet. En tom efteranalys tar emot mallen eller utkastet direkt, för alla som skriver i den: läs den och ändra den som du skulle ändra dina egna ord. En skriven efteranalys frågar först, med **Ersätta efteranalysen?**: **Ersätt** ersätter det den säger för alla som skriver i den, och behåller det den sa i dess versionshistorik, märkt **Innan den ersattes**, så att du kan återställa det. Se [Versionshistorik](#versionshistorik).

### Tillämpa en mall

**Tillämpa mall** visas så snart projektet har en mall för efteranalys. Du skapar dem under **Incidenter → Inställningar → Mallar och anteckningar → Postmortem-mallar**: se [Postmortem-mallar](/docs/incidents/settings#mallar-för-efteranalys). På OneUptime Cloud kräver mallar Growth-planen.

Klicka på **Tillämpa mall**, välj en under **Välj mall** i dialogen **Tillämpa mall för efteranalys** och klicka på **Tillämpa mall**. Har projektet bara en mall är den redan vald.

### Generera den med AI

Klicka på **Generate with AI**. Dialogen **Skapa efteranalys med AI** erbjuder en disposition under **Välj mall**: **Standard Postmortem**, **Detailed Technical Postmortem** eller **Brief Postmortem**, och sedan dina egna mallar för efteranalys. **Template Preview** visar dispositionen, och du kan ändra den innan du genererar.

Klicka på **Generate with AI** längst ned i dialogen. OneUptime AI läser incidenten (dess beskrivning, grundorsak och åtgärd, dess statustidslinje, dess offentliga och privata anteckningar, meddelandena i dess Slack- eller Microsoft Teams-kanal och vad som sades i [dess samtal](/docs/workspace-connections/video-calls#transkriptioner-av-samtal)) och skriver efteranalysen enligt din disposition. Den läggs in precis som en mall.

Att generera kräver att AI är påslaget för projektet, under **Projektinställningar → AI → AI-funktioner**, och en LLM-leverantör: se [LLM-leverantörer](/docs/ai/llm-provider). Det kräver också rollen Projektägare, Projektadministratör, Projektmedlem, Incidentadministratör eller Incidentmedlem, eller en anpassad roll med behörigheten Edit Incident: den som kan skriva efteranalysen kan också generera den.

### Låt OneUptime AI skriva ett utkast när en incident löses

Med **Skriv ett utkast till efteranalys när en incident är löst** påslaget skriver OneUptime AI ett utkast till efteranalysen varje gång en incident löses, sparar det som anteckningen och postar det i incidentens flöde så att ditt team kan granska det. Brytaren finns under **Incidenter → AI → Inställningar**, och den är påslagen för nya projekt.

- Den ersätter aldrig en anteckning som redan är skriven.
- Den skriver aldrig i en efteranalys som redan är publicerad, där utkastet skulle nå statussidan ogranskat.
- Om ditt team skriver eller publicerar efteranalysen medan utkastet tas fram får efteranalysen vara som den är. Utkastet sparas i [versionshistoriken](#versionshistorik) som **Draft by OneUptime AI**, så att du kan läsa eller återställa det, och incidentens flöde säger det.
- Den kräver att AI är påslaget för projektet, och stannar för dagen så snart projektet når sina dagliga AI-gränser. Se [Automatisk efteranalys](/docs/ai/ai-sre#automatisk-efteranalys).
- Om transkriptionen av incidentens samtal fortfarande är på väg när incidenten löses väntar den tills OneUptime AI har läst transkriptionen, så att utkastet tar med vad som sades i samtalet: upp till sex timmar medan leverantören tar fram transkriptionen. Se [Spela in och transkribera varje samtal](/docs/workspace-connections/video-calls#spela-in-och-transkribera-varje-samtal).

#### Välj vilka incidenter som får ett utkast, och dess mall

Utan regler får varje löst incident ett utkast i OneUptime AI:s standardupplägg. **Postmortem-regler**, under **Fler inställningar** på samma sida, ändrar det:

- En regel matchar **Alla incidenter**, eller **Endast incidenter som uppfyller villkoren** på monitorer, allvarlighetsgrader, etiketter, monitoretiketter, rubrik och beskrivning, så som en AI-regel gör.
- Dess **Mallar** är de mallar för efteranalys som utkastet får följa. Utan någon följer utkastet standardupplägget; med en, den mallen; med flera, den som OneUptime AI bedömer passar incidenten bäst. Utkastets inlägg i flödet nämner mallen det följde.
- Dess **LLM-leverantör**, under **Fler fält**, är den leverantör som OneUptime AI skriver utkastet och väljer dess mall med. Med ingen vald är det projektets standardleverantör, annars den globala. Utkastets inlägg i flödet nämner den leverantör som en regel valde, eller den som användes i stället, och varför. Se [Vilken LLM-leverantör en regel använder](/docs/ai/ai-sre#vilken-llm-leverantör-en-regel-använder).
- Den första aktiverade regeln som matchar incidenten avgör, räknat från toppen av listan: dra en regel för att flytta den. En incident som ingen regel matchar får inget utkast, och det får ingen incident så länge reglerna inte kan läsas.
- **Skriv ett utkast till efteranalys när en incident är löst** är fortfarande den enda brytaren som stänger av utkast. Regler avgör bara de utkast som OneUptime AI skriver på egen hand: **Generate with AI** erbjuder alla upplägg, oavsett vad reglerna säger.
- Att skapa, redigera och ordna om regler kräver rollen Projektägare eller Projektadministratör. På OneUptime Cloud kräver mallar Growth-planen: under den avgör reglerna fortfarande vilka incidenter som får ett utkast, och varje utkast följer standardupplägget.

## Publicera den på din statussida

En publicerad efteranalys är incidentens avslutande uppdatering för dina kunder: statussidan visar anteckningen, framhävd i incidentens tidslinje, med dess bilagor att ladda ned. Medan den är publicerad når det som ditt team skriver även statussidan, några sekunder efter att skrivandet gör en paus.

:::steps
### Klicka på Redigera publicering

Klicka på **Redigera publicering** på kortet **Publicering**, under efteranalysen. Dialogen frågar efter allt på en sida: **Bilagor för efteranalys**, och sedan **Publicera på statussidan**, som är avstängt från början, så att efteranalysen stannar i ditt team.

### Slå på Publicera på statussidan

Slå på **Publicera på statussidan**. Två fält till visas: **Avisera prenumeranter**, som är påslaget, och **Efteranalys publicerad**, som står på nu.

### Bestäm vem som får besked, och när den visas

Stäng av **Avisera prenumeranter** för att publicera utan att meddela prenumeranter. Ändra **Efteranalys publicerad** för att visa en annan tid bredvid efteranalysen.

### Publicera

Klicka på **Spara ändringar**. Kortet visar nu **Efteranalys synlig på statussidan?**, **Avisera prenumeranter**, **Prenumerantaviseringsstatus** och **Efteranalys publicerad**.
:::

Det som avgör om kunderna ser den och hör om den:

- **Incidenten måste visas på statussidan.** En statussida visar en efteranalys bara på en incident som den visar: **Synlig på statussidan** påslaget, och incidenten inte privat.
- **Anteckningen måste säga något.** En efteranalys som publiceras med en tom anteckning visas inte, och ingen får besked.
- **Prenumeranter får besked en gång**, första gången statussidan visar efteranalysen. Att spara den igen, eller redigera den medan den är publicerad, uppdaterar sidan utan att meddela någon. Att ta bort den och publicera den igen meddelar dem igen. En efteranalys som publiceras medan dess incident är dold skickas när incidenten görs synlig.
- **Avisera prenumeranter läses när aviseringen skickas.** Att slå på den efter att efteranalysen har publicerats skickar ingenting.

**Prenumerantaviseringsstatus** visar om aviseringen har skickats och erbjuder **Försök igen** när den misslyckades. Se [Efteranalysen](/docs/status-pages/subscribers#efteranalysen) för varje fall, och [Försök igen och skicka igen](/docs/status-pages/subscribers#försök-igen-och-skicka-igen).

**Efteranalys publicerad** är också den tidpunkt då efteranalysen räknas som publicerad för mätningen **Tid till efteranalys**: se [Färdiga mätningar](/docs/incidents/settings#färdiga-mätningar).

## Följ hur långt varje efteranalys har kommit

Varje incidents efteranalys har en av projektets efteranalysstatusar, som visas under **Status** högst upp på kortet **Efteranalys**. Ett nytt projekt har fyra. En efteranalys i **Inte påbörjad** eller **Utkast** saknas fortfarande; en i **Slutförd** eller **Behövs inte** gör det inte:

| Status | Vad den betyder | Saknas fortfarande |
| --- | --- | --- |
| **Inte påbörjad** | Ingen har skrivit den här efteranalysen ännu. | Ja |
| **Utkast** | Efteranalysen skrivs. | Ja |
| **Slutförd** | Efteranalysen är skriven och klar. | Nej |
| **Behövs inte** | Den här incidenten behöver ingen efteranalys. | Nej |

### Så flyttas en efteranalys

OneUptime flyttar en efteranalys av sig själv vid tre tillfällen:

- Efteranalysen för en ny incident börjar i **Inte påbörjad**, eller i **Utkast** när incidenten deklareras med en anteckning, eller i **Slutförd** när den anteckningen publiceras samtidigt.
- Den första anteckningen i en efteranalys i **Inte påbörjad** flyttar den till **Utkast**, oavsett om någon skriver den, tillämpar en mall eller OneUptime AI skriver ett utkast.
- När den publiceras på statussidan flyttas den till **Slutförd**, om den inte redan är klar.

Den flyttas aldrig tillbaka: att tömma anteckningen, eller ta bort efteranalysen från statussidan, låter statusen stå kvar där den är. En status som någon väljer i samma sparning gäller alltid.

### Flytta den själv

Klicka på statusen, på incidentens sida **Efteranalys** eller på dess rad i listan över efteranalyser, och välj en under **Flytta efteranalysen till**. Efteranalysen flyttas direkt. Att flytta en efteranalys kräver de roller som skriver en, och alla som kan läsa incidenten ser hur långt dess efteranalys har kommit.

### Skapa egna statusar

Har din process ett eget steg, till exempel en granskning, lägger du till en status för det. Öppna **Incidenter → Inställningar → Mallar och anteckningar → Efteranalysstatusar**, klicka på **Skapa Efteranalysstatus** och ge den ett namn, till exempel **Under granskning**, en färg och en beskrivning. En ny status hamnar precis ovanför **Slutförd**; dra en status för att ändra var den står. På OneUptime Cloud krävs planen **Growth** eller högre för att lägga till eller ändra en status.

Var en status står avgör vad den räknas som, vilket visas under **Räknas som**: ovanför **Utkast** som **Inte påbörjad**, från **Utkast** och nedåt som **Pågår**, från **Slutförd** och nedåt som **Klar**, och då saknas den inte längre. **Under granskning**, mellan dem, saknas fortfarande; **Behövs inte**, under **Slutförd**, gör det inte.

**Inte påbörjad**, **Utkast** och **Slutförd** är inbyggda, eftersom OneUptime flyttar efteranalyser till dem: du kan byta namn och färg på dem, men inte ta bort eller arkivera dem, och de behåller sin ordning. Arkivera en status som du inte använder längre från menyn **⋯** på dess rad: ingen kan flytta en efteranalys dit igen, efteranalyserna i den stannar kvar tills någon flyttar dem, och listan filtrerar fortfarande på den. **Arkiverade efteranalysstatusar**, hopfällt under tabellen, visar dem, med **Avarkivera** för att hämta tillbaka en. Att skapa, redigera och ta bort statusar kräver rollen Projektägare, Projektadministratör eller Incidentadministratör, eller en anpassad roll med motsvarande behörighet för efteranalysstatusar.

## Se alla efteranalyser

**Incidenter → Efteranalyser** visar efteranalysen för varje incident i projektet, den nyaste först, med kolumnerna **Incident**, **Titel**, **Efteranalysstatus**, **Allvarlighetsgrad**, **Ägare** och **Deklarerad**. **Visa** på en rad öppnar incidentens sida **Efteranalys**.

Ovanför listan räknar en ruta per status efteranalyserna i den. Klicka på en ruta för att bara visa dem, och klicka igen för att visa alla.

Filtrera listan med chippen ovanför: **Ägare**, en person eller ett team; **Allvarlighetsgrad**; **Efteranalysstatus**; **Incidentstatus**; **Etiketter**; och **Berörda resurser**. För att se vilka efteranalyser ett team fortfarande är skyldigt för dina allvarligaste incidenter väljer du teamet under **Ägare**, allvarlighetsgraden under **Allvarlighetsgrad**, och **Inte påbörjad** och **Utkast** under **Efteranalysstatus**. Filtren står i sidans adress, så du kan spara listan som bokmärke eller dela den.

För att ändra många samtidigt markerar du dem och öppnar **Massåtgärder**: **Ändra efteranalysstatus** flyttar alla till en status, till exempel **Behövs inte** för incidenter som inte behöver någon, och **Lägg till ägare** och **Ta bort ägare** ändrar vem som äger dem.

## Följ upp åtgärdspunkter

Åtgärdspunkterna i en efteranalys är det som ditt team ska göra för att incidenten inte ska hända igen. Var och en är en post på incidenten, med en ägare, en prioritet, ett förfallodatum och en status, så att ingen av dem blir kvar som en rad i anteckningen som ingen följer upp. Kortet **Åtgärdspunkter** finns under kortet **Efteranalys** på incidentens sida **Efteranalys**.

- För att lägga till en skriver du den på raden under listan och klickar på **Lägg till åtgärdspunkt**.
- För att ge en punkt en ägare väljer du **Tilldela mig** eller **Tilldela någon annan** i dess meny **⋯**.
- För att ge en punkt ett förfallodatum väljer du **Redigera åtgärdspunkt** i dess meny **⋯** och anger dess **Förfallodatum**. En öppen åtgärdspunkt vars förfallodatum har passerat visar i rött att den är försenad.
- För att visa vilka som är viktigast anger du deras **Prioritet** i samma dialogruta: **Hög**, **Medel** eller **Låg**. Den är valfri.
- För att visa var arbetet följs upp, till exempel i ett ärende i Jira eller ServiceNow, skriver du dess adress i **Länk**, i samma dialogruta. Åtgärdspunkten visar den då som en länk som öppnas i en ny flik. [Ett arbetsflöde kan fylla i den](#håll-jira-eller-servicenow-uppdaterat).
- För att stänga en kryssar du i dess ruta när den är klar. **Markera som ”Görs inte”** i dess meny **⋯** stänger den när teamet bestämmer sig för att inte göra den, och **Öppna igen** öppnar den på nytt. Varje stängd punkt visar vem som stängde den och när.

Kortet visar hur många som är klara, utan att räkna med dem som är markerade som **Görs inte**. Att lägga till, stänga och lämna över en åtgärdspunkt registreras i incidentens flöde.

### Följ upp åtgärdspunkterna som anteckningen listar

OneUptime AI:s utkast och varje mall för efteranalys slutar med ett avsnitt med åtgärdspunkter: en checklista, eller en tabell med kolumnerna `Owner`, `Priority` och `Due Date`. När anteckningen har ett sådant avsnitt visar kortet de punkter som incidenten ännu inte följer upp, med en knapp som följer upp dem alla. Var och en blir en åtgärdspunkt:

- en ikryssad ruta registreras som klar;
- ett förfallodatum som anteckningen skriver som ett datum, till exempel 2026-11-20, blir dess förfallodatum, i din tidszon;
- en prioritet `High`, `Medium` eller `Low` blir dess prioritet, och den första länken i den blir dess länk;
- en punkt som redan följs upp, sett till titeln, hoppas över, så att en ny uppföljning inte lägger till något.

Avsnittets rubrik kan vara `Action Items`, `Follow-ups`, `Next Steps` eller `How We Prevent It`, eller samma ord på något annat av instrumentpanelens språk.

### Gör en åtgärdspunkt till en pull request, ett test eller en monitor

Varje öppen åtgärdspunkt kan bli det som den efterfrågar, via dess meny **⋯**:

| Åtgärd | Vad som händer |
| --- | --- |
| **Öppna pull request med AI** | OneUptime AI gör ändringen i ett repository som du väljer och öppnar en pull request för granskning. Incidenten och dess efteranalys följer med i uppdraget. |
| **Skriv ett test med AI** | OneUptime AI skriver ett test som skulle ha fångat incidenten, i repositoryts eget testramverk, och öppnar en pull request med testet. |
| **Skapa monitor** | **Skapa monitor** öppnas med åtgärdspunktens titel som namn. När monitorn har skapats nämner åtgärdspunkten den och är klar. |

Åtgärdspunkten visar sedan vad den blev till: uppgiftens fas, till exempel **Uppgift pågår** eller **Pull request öppen**, med en länk till uppgiften i [Kod](/docs/ai/ai-agent), och dess pull request; eller monitorn. När pull requesten mergas blir åtgärdspunkten klar av sig själv, och incidentens flöde säger det.

De två AI-åtgärderna kräver att AI är påslaget för projektet och ett repository som OneUptime AI kan arbeta i. Är inget anslutet erbjuder menyn **Anslut ett kodförråd** i stället. Att be om dem kräver samma sak som att be om något i Kod, och behörighet att redigera åtgärdspunkten.

För en privat incident läses uppgiften och dess pull request bara av dem som får läsa incidenten. Begäran nämner incidenten bara med dess nummer och ber OneUptime AI att hålla den utanför pull requesten, som alla med åtkomst till kodförrådet läser.

### Se alla åtgärdspunkter

**Incidenter → Åtgärdspunkter** visar åtgärdspunkterna från alla efteranalyser i projektet, den som förfaller först överst, med varje punkts incident, ägare, prioritet, förfallodatum, status och länk. Klicka på kolumnen **Prioritet** för att få de viktigaste överst. Filtrera listan på **Status**, **Ägare**, **Prioritet** och **Förfallodatum**, och **Visa** på en rad öppnar incidentens sida **Efteranalys**.

Att läsa åtgärdspunkter kräver samma sak som att läsa incidenten. Att lägga till, ändra och ta bort dem kräver rollen Projektägare, Projektadministratör, Projektmedlem, Incidentadministratör eller Incidentmedlem, eller en anpassad roll med motsvarande behörighet för åtgärdspunkter. En privat incidents åtgärdspunkter är, precis som incidenten, bara synliga för användarna som äger den, medlemmarna i teamen som äger den, Projektadministratörer och Projektägare.

### Håll Jira eller ServiceNow uppdaterat

Om ditt team följer upp sitt arbete i ett annat verktyg skapar ett [arbetsflöde](/docs/workflows/index) ett ärende där för varje åtgärdspunkt och sätter in ärendets adress som dess **Länk**. OneUptime har ingen egen synkronisering: inget lämnar det om inte ett arbetsflöde som du slår på skickar det.

För Jira utgår du från två mallar, under **Jira** i dialogrutan **Skapa ett arbetsflöde**:

- **Create a Jira issue when a postmortem action item is added** skapar ett ärende för varje ny åtgärdspunkt.
- **Close the postmortem action item when its Jira issue is done** stänger åtgärdspunkten i OneUptime när arbetet är klart i Jira.

[Mallar för åtgärdspunkter](/docs/integrations/jira#mallar-för-åtgärdspunkter) beskriver vad var och en behöver.

För ServiceNow, eller ett annat verktyg med ett API, bygger du arbetsflödet av tre block:

1. Utlösaren **Vid skapande: Åtgärdspunkt från efteranalys**. Klicka på **Lägg till fält** under **Fält att skicka vidare** och välj det som ärendet behöver, till exempel **Beskrivning** och **Prioritet**.
2. Ett **API-anrop POST (JSON)**-block som skapar ärendet, så som [ServiceNow](/docs/integrations/servicenow#skapa-posten) visar för en incident. Ställ in dess **Identifier** på `create-ticket`.
3. Ett **Uppdatera Åtgärdspunkt från efteranalys (en post)**-block som skriver tillbaka ärendets adress. Ställ in dess **Fråga** på `{"_id": "{{local.components.incident-postmortem-action-item-on-create-1.returnValues.model._id}}"}`, och dess **Data (JSON-objekt)** på:

   ```json
   {
     "link": "https://your-instance.service-now.com/incident.do?sys_id={{local.components.create-ticket.returnValues.response-body.result.sys_id}}"
   }
   ```

För att stänga åtgärdspunkten från det andra verktyget låter du det anropa ett andra arbetsflöde med en **Webhook**-utlösare, som hittar åtgärdspunkten på dess `link`, så som den andra Jira-mallen gör.

Inget arbetsflöde startar för en privat incidents åtgärdspunkter, så de stannar i OneUptime.

## Efteranalyser för episoder

En incidentepisod har också en sida **Efteranalys**, under **Utredning**: en genomgång för varje incident i episoden. Klicka på **Redigera obduktion** för att skriva den och på **Spara ändringar** för att spara den: en episods efteranalys skrivs i en dialog, inte tillsammans, och har varken kommentarer eller versionshistorik. **Tillämpa mall** och **Generate with AI**, på dess kort, öppnar den dialogen med efteranalysen ifylld, så att du kan läsa och ändra den innan du sparar, och AI läser episoden och dess medlemsincidenter.

En episods efteranalys är bara anteckningen: den har inga bilagor, och ingen statussida visar den. OneUptime AI skriver inget utkast av sig själv när en episod löses. Att generera en kräver rollen Projektägare, Projektadministratör, Projektmedlem, Incidentadministratör eller Incidentmedlem, eller en anpassad roll med behörigheten Edit Incident Episode. Den har inte heller någon status, och listan över efteranalyser utelämnar den.

Larm och underhållshändelser har ingen efteranalys.

## Via API:et

En efteranalys är en uppsättning fält på incidenten, som läses och skrivs via `/api/incident` precis som resten av incidenten:

| Fält | Vad det är |
| --- | --- |
| `postmortemNote` | Det som efteranalysen säger, i Markdown, så som ditt team senast skrev den. |
| `showPostmortemOnStatusPage` | Om efteranalysen är publicerad på dina statussidor. Börjar som `false`. |
| `notifySubscribersOnPostmortemPublished` | Om prenumeranter får besked när den publiceras. Börjar som `true`. |
| `postmortemPostedAt` | Tiden som statussidan visar bredvid den. |
| `postmortemStatusId` | Efteranalysens status: en av projektets statusar, under `/api/incident-postmortem-status`. |

En `postmortemNote` som skrivs via API:et slås samman med efteranalysen som ditt team skriver: varje öppen redigerare visar den direkt, och ändringar som ännu inte finns i anteckningen behålls. Incidentens flöde registrerar den direkt.

Att skriva `showPostmortemOnStatusPage` som `true` över en skriven `postmortemNote` publicerar efteranalysen, precis som **Redigera publicering** gör. Det flyttar också efteranalysen till **Slutförd**, om inte samma skrivning sätter `postmortemStatusId`.

Kommentarerna till en efteranalys är egna poster, under `/api/incident-postmortem-comment`: var och en med sitt `incidentId`, sin `note`, `threadId` för kommentaren som den svarar på, `quotedText` som den lämnades på, `mentionedUserIds` som den meddelar och, på kommentaren som inleder en tråd, `isResolved`. Dess versioner finns under `/api/incident-postmortem-version`: var och en med `incidentId`, `markdown`, `name` och `kind` (`Saved`, `EditingSession` eller `BeforeReplace`). En version som du skapar behåller efteranalysen som den lyder i det ögonblicket, oavsett vilken `markdown` du skickar.

Åtgärdspunkterna i en efteranalys är egna poster, under `/api/incident-postmortem-action-item`: var och en med `incidentId`, `title`, `description`, `ownerUserId`, `priority` (`High`, `Medium` eller `Low`), `dueDate`, `link` (en `http`- eller `https`-adress) och `status` (`Open`, `Done` eller `WontDo`). Arbetsflöden kan starta när en åtgärdspunkt skapas, ändras eller tas bort. Ett arbetsflöde kan också fylla i de här fälten.

## Felsökning

:::details Efteranalysen säger Offline eller Inte sparat
**Offline** betyder att sidan har tappat anslutningen till OneUptime. Fortsätt skriva: dina ändringar stannar på sidan och skickas när anslutningen är tillbaka, då den säger **Sparad** igen. **Inte sparat** betyder att OneUptime inte sparade dina senaste ändringar: du kan inte längre ändra efteranalysen, eller så är den för stor för att sparas, och dess verktygstips säger vilket. Innan du lämnar sidan kopierar du det du har skrivit med **Kopiera som Markdown**. En efteranalys som är för stor för att sparas sparas igen när du tar bort en del av den.
:::

:::details Tillämpa mall finns inte på kortet
Projektet har ännu ingen mall för efteranalys, eller så kan din roll inte läsa dem. Skapa en under **Incidenter → Inställningar → Mallar och anteckningar → Postmortem-mallar**. På OneUptime Cloud kräver mallar Growth-planen.
:::

:::details Generate with AI säger att AI är avstängt, eller att du saknar behörighet
Slå på AI under **Projektinställningar → AI → AI-funktioner**. Att generera kräver rollen Projektägare, Projektadministratör, Projektmedlem, Incidentadministratör eller Incidentmedlem, eller en anpassad roll med behörigheten Edit Incident.
:::

:::details Efteranalysen visas inte på statussidan
Kontrollera tre saker: **Publicera på statussidan** är påslaget, anteckningen är inte tom, och incidenten visas på statussidan (**Synlig på statussidan** påslaget, och inte privat).
:::

:::details Prenumeranterna fick inget besked om efteranalysen
**Avisera prenumeranter** var avstängt vid publiceringen, eller så är incidenten dold: då skickas den så snart incidenten görs synlig. **Prenumerantaviseringsstatus** på kortet säger vilket det var.
:::

:::details Inget AI-utkast dök upp när incidenten löstes
Incidenten hade redan en anteckning, efteranalysen var redan publicerad, ingen postmortem-regel matchade den, eller så är **Skriv ett utkast till efteranalys när en incident är löst** avstängt. AI måste vara påslaget för projektet, och projektet får inte ha nått sina dagliga AI-gränser. När incidentens samtal har en transkription på väg kommer utkastet först när OneUptime AI har läst den.
:::

:::details Efteranalysens status flyttades inte när anteckningen skrevs
Bara en efteranalys i **Inte påbörjad**, eller i en egen status ovanför **Utkast**, flyttas av sig själv, vid sin första anteckning. En som redan pågår eller är klar stannar där den är, och det gör även en status som någon valde i samma sparning. Flytta den själv via dess status: se [Flytta den själv](#flytta-den-själv).
:::

## Nästa steg

:::cards
- [Incidenter – Översikt](/docs/incidents/index): Incidentens övriga sidor, från deklaration till lösning.
- [Incidentinställningar och automatisering](/docs/incidents/settings): Mallar för efteranalys och mätningen av tid till efteranalys.
- [Prenumeranter och meddelanden](/docs/status-pages/subscribers): Allt som en statussida berättar för sina prenumeranter.
- [AI SRE](/docs/ai/ai-sre): Vad OneUptime AI gör av sig själv efter en incident.
:::
