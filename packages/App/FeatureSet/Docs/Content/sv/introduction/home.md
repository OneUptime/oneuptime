# Startsida och kortkommandon

Hem är den första sidan du ser i ett projekt. Den visar med en blick om något behöver dig just nu, och leder ett nytt projekt genom den första konfigurationen. Den här sidan förklarar vad Hem visar, hur du hittar vilken produkt, sida eller åtgärd som helst i instrumentpanelen, och kortkommandona som sparar dig turer genom menyerna.

:::cards
- [Vad Hem visar](#vad-hem-visar): Om något är fel, vad som behöver dig, vad projektet innehåller och varje produkt.
- [Hitta rätt](#hitta-rätt): Menyn Produkter och fälten högst upp på varje sida.
- [Sök](#sök-efter-en-sida-en-inställning-eller-en-åtgärd): Hitta vilken sida, inställning eller åtgärd som helst genom att skriva namnet.
- [Kortkommandon](#kortkommandon): Gå till Hem, Monitorer eller Incidenter med två tangenter.
:::

## Vad Hem visar

Öppna **Hem** i fältet högst upp, eller tryck `g` och sedan `h` var du än är. Hem är översikten över ditt projekt, en enda sida utan sidomeny. Uppifrån och ned visar den:

1. En sökruta, med **Deklarera incident** och **Skapa** bredvid.
2. En remsa som säger om något är fel, med fem siffror som räknar det som behöver uppmärksamhet.
3. **Välkommen till OneUptime 👋**, en checklista för ett nytt projekt, tills den är klar, och sedan **Mer att konfigurera** så länge något återstår.
4. **Kräver uppmärksamhet**, varje problem som är öppet just nu, med namn.
5. **Ditt projekt**, vad projektet består av, och **Kommande underhåll** när något underhåll är schemalagt.
6. **Utforska OneUptime**, varje produkt, en kategori i taget.

Så länge ett nytt projekts checklista **Välkommen till OneUptime 👋** visas är den hela Hem: det första du ser är vad du ska göra först. En öppen incident, eller något annat som behöver någon, visas ändå ovanför den. Dölj checklistan, eller gör klart den, så kommer resten av Hem tillbaka.

### Sök och skapa

Sökrutan öppnar sökningen, precis som `Mod` + `K`: skriv namnet på vilken sida, monitor, incident, larm, statussida eller jourpolicy som helst. Se [Sök](#sök-efter-en-sida-en-inställning-eller-en-åtgärd). **Deklarera incident** öppnar formuläret där du deklarerar en incident. **Skapa** erbjuder **Skapa monitor**, **Schemalägg underhåll** och **Skapa meddelande**. Var och en visas bara för den som får använda den.

### Rubriken

Remsan högst upp säger med ord hur läget är. Det mest brådskande som är öppet avgör, och ger remsan dess färg:

| När | Hem visar |
| --- | --- |
| En incident är öppen | **Dina användare påverkas**, i rött |
| Ingen incident är öppen, men det finns öppna larm, monitorer som inte fungerar eller SLO:er i riskzonen | **Något kräver uppmärksamhet**, i orange |
| Inget är fel och ett underhåll pågår | **Underhåll pågår** |
| Monitorer körs och inget är öppet | **Alla system fungerar** |
| Projektet har inga monitorer ännu | **Inget övervakas ännu** |

Bredvid den visar Hem när projektet senast lästes in, och **Uppdatera** läser in det igen. Hem följer också det den räknar när det ändras: när en incident, ett larm, en monitor, en underhållshändelse eller ett SLO skapas, ändras eller tas bort kommer raden, siffrorna, **Kräver uppmärksamhet** och **Kommande underhåll** i kapp utan omladdning: inom några sekunder efter en ändring, och högst en halv minut efter så länge ändringarna fortsätter att komma. Hur många monitorer och SLO:er projektet har kommer i kapp inom fem minuter, och direkt för den första. När du kommer tillbaka till en flik med Hem efter en minut eller mer uppdateras den av sig själv.

Så länge inget övervakas ännu slutar raden med knappen **Skapa din första monitor**, som öppnar den guidade installationen **Veta när min webbplats eller mitt API ligger nere**, om inte checklistan under redan erbjuder det steget. Bara den som får skapa monitorer ser den.

### De fem siffrorna

Bredvid rubriken räknar varje siffra något och öppnar listan bakom den, i den produkt som listan hör till. En siffra över noll är färgad, och en nolla är grå.

| Siffra | Vad den räknar | Öppnar |
| --- | --- | --- |
| **Aktiva incidenter** | Incidenter som inte är lösta | **Incidenter → Aktiva incidenter** |
| **Aktiva larm** | Larm som inte är lösta | **Larm → Aktiva larm** |
| **Icke-operativa monitorer** | Monitorer vars status inte är en fungerande status. Arkiverade monitorer, och monitorer med avstängd övervakning, räknas inte. | **Monitorer → Ej operativ** |
| **Pågående underhåll** | Underhållshändelser som pågår | **Schemalagt underhåll → Pågående underhållshändelser** |
| **SLO:er i riskzonen** | Påslagna SLO:er som är i riskzonen eller har förbrukat sin felbudget | **SLOs** |

Så länge en SLO är i riskzonen öppnar **SLO:er i riskzonen** listan **SLOs**, filtrerad på just dem. Ett projekt utan monitorer ser **Inga monitorer ännu**, och ett utan SLO:er ser **Inga SLO:er ännu**: ett tomt projekt är inte detsamma som ett friskt. De två siffrorna öppnar då listorna **Monitorer** och **SLOs**, där du skapar en.

### Filtrera Hem efter ägare

När flera team delar ett projekt begränsar chippet **Ägare** ovanför rubriken Hem till arbetet för de personer och team du väljer. Det är samma chipp som på listorna över incidenter, larm, monitorer, schemalagt underhåll och SLO:er, och det fungerar på samma sätt: det som någon av dem äger, det som ingen av dem äger, det som ingen äger, eller det som någon äger. Ägarskap är direkt: ett teams poster är de som teamet äger, inte de som bara dess medlemmar äger. **Jag** och **Mina team** kommer först i det, som i varje lista: välj **Mina team** för att se det som teamen du är medlem i äger. En länk behåller dem som de är, så den som öppnar den ser sitt eget.

Så länge filtret används räknar rubriken, de fem siffrorna, **Kräver uppmärksamhet** och **Kommande underhåll** bara det som matchar, och raden under rubriken säger det. De uppdateras fortfarande när något ändras, även när någon lägger till en ägare på en incident eller ett larm, eller tar bort en. Varje siffra och **Visa alla** öppnar sin lista med samma chipp **Ägare**, så listan visar det som Hem räknade. När inget öppet matchar står det i rubriken **Inget öppet matchar ägarfiltret**. **Ditt projekt** och **Utforska OneUptime** visar fortfarande hela projektet, liksom antalet monitorer och SLO:er som skiljer ett tomt projekt från ett friskt. Säkerhetsärenden, playbook-körningar, dataproblem, undantag och AI-insikter har inga ägare, så **Kräver uppmärksamhet** utelämnar dem så länge filtret används, och **Inställning** också. Filtret visar dig aldrig mer än du kunde se tidigare: en privat incident visas fortfarande bara för dem som får se den.

Filtret sparas i sidans adress: spara Hem med filtret som bokmärke, dela det, eller öppna en lista därifrån och gå tillbaka, och filtret finns kvar. Hem kommer också ihåg det åt dig: det är fortfarande satt nästa gång du öppnar Hem. **Rensa alla** visar hela projektet igen. Chippet erbjuds till dem som får se vem som äger incidenter, larm, monitorer, schemalagt underhåll och SLO:er. För alla andra har Hem inget chipp, och en länk till Hem med ett filter visar hela projektet.

### Välkomstchecklistan

Första gången en Projektägare eller Projektadministratör öppnar Hem i ett nytt projekt hälsar kortet på dem med förnamn och frågar **Vad vill du göra först?** Välj ett eller flera mål, till exempel **Veta när min webbplats eller mitt API ligger nere**, och klicka på **Fortsätt**: checklistan innehåller då de steg som målen behöver. Medan du väljer säger den hur många steg det blir och ungefär hur lång tid de tar. **Jag tittar bara runt** tar dig i stället direkt till resten av Hem och lämnar en rad kvar så att du kan visa checklistan igen. För att svara igen senare klickar du på **Ändra** i checklistan. Ett projekt som redan använder monitorer, telemetri eller jour får inte frågan.

Varje steg bockar av sig självt när saken fungerar, inte när en post finns, och alla som konfigurerar projektet ser samma lista, på alla enheter:

| Steg | Klart när | Öppnar |
| --- | --- | --- |
| **Importera från ditt nuvarande verktyg** | En import från ett annat verktyg är slutförd. | **Importera från ett annat verktyg** |
| **Skapa din första monitor** | Den första kontrollen kommer in. | Den guidade installationen **Veta när min webbplats eller mitt API ligger nere**, eller listan **Monitorer** för den som inte får skapa monitorer. |
| **Anslut en server eller ett kluster** | De första mätvärdena kommer in. | Den guidade installationen **Anslut dina servrar, Kubernetes eller moln** |
| **Skicka dina första loggar, mätvärden eller spår** | Projektets första loggar, mätvärden, spår, undantag eller profiler kommer in. | Den guidade installationen **Skicka loggar, mätvärden och spår och få sedan larm** |
| **Konfigurera en jourpolicy** | Ett testlarm kvitteras, ett larm når någon, eller en jourregel eller en monitor kör en policy som kan nå någon. | Den guidade installationen **Larma rätt person när något går sönder** |
| **Publicera en statussida** | En statussida visar en monitor. | Den guidade installationen **Publicera en statussida**, eller listan **Statussidor** för den som inte får skapa statussidor. |
| **Bjud in ditt team** | Någon accepterar din inbjudan. | **Användare** |

Steget du ska ta först är markerat med **Nästa steg**. På OneUptime Clouds Free-plan, som har en person, säger **Bjud in ditt team** att den behöver Growth-planen, och öppnar **Fakturering**. På en egen server som ännu inte är konfigurerad ser dess administratörer i stället serverns eget kort ovanför checklistan, med **Slutför konfigurationen**, som öppnar administratörsdashboarden.

Varje steg säger ungefär hur lång tid det tar, checklistan ungefär hur lång tid som är kvar, och nästa steg har en egen knapp **Starta**.

Ett steg vars post finns men ännu inte fungerar säger under sig varför, med orden från **Inställningarnas hälsa**: en statussida som inte visar någon monitor, en monitor som ingenting kontrollerar, en jourpolicy som ingenting kör eller som inte når någon, en inbjudan som ingen har accepterat. Steget öppnar då sidan som åtgärdar det, och när det är nästa steg säger dess knapp åtgärden, till exempel **Lägg till monitorer**.

När **Konfigurera en jourpolicy** är avbockat, och så länge bara e-post kan larma dig, ligger **Bli larmad via SMS eller telefonsamtal** kvar under det: länken öppnar den guidade installationen **Larma rätt person när något går sönder**, där du lägger till din telefon eller mobilappen. Bara den som får skapa jourpolicyer ser den.

En guidad installation gör hela jobbet på en sida, ett steg i taget, och slutar med vad den har konfigurerat och vad du gör härnäst. Sök på dess namn för att öppna den igen senare.

Bredvid sina steg listar en guidad installation vad den sätter upp, avbockat allt eftersom, och säger ungefär hur lång tid den tar.

Under stegen öppnar en rad **Så fungerar OneUptime**: allt OneUptime gör, och hur det hänger ihop.

```mermaid title="När välkomstchecklistan visas"
flowchart TB
    open["Hem öppnas"] --> answered{"Mål valda<br/>eller hoppade över?"}
    answered -->|"Nej"| question["Vad vill du<br/>göra först?"]
    answered -->|"Ja"| hidden{"Dold<br/>av dig?"}
    hidden -->|"Ja"| line["En rad för att<br/>visa den igen"]
    hidden -->|"Nej"| done{"Alla steg<br/>klara?"}
    done -->|"Ja"| gone["Mer att konfigurera,<br/>så länge något återstår"]
    done -->|"Nej"| shown["Checklistan med<br/>de steg som återstår"]
```

Checklistan försvinner för alla när varje steg är klart. För att dölja den tidigare klickar du på **Dölj**: den döljs då bara för dig, på alla enheter, och en rad blir kvar med **Visa den** och **Så fungerar OneUptime**. Den som har bjudits in till projektet som medlem ser inte checklistan. **Så fungerar OneUptime** finns kvar ett klick bort, i alla projekt: öppna det från **Hjälp** eller med knappen bredvid **Utforska OneUptime**.

När checklistan är klar tar **Mer att konfigurera** dess plats under rubriken, som ett kort bland de andra: de grundläggande steg som dina mål inte tog med, till exempel en statussida och ditt team, vart och ett tills det fungerar, med **Bli larmad via SMS eller telefonsamtal** först så länge bara e-post kan larma dig. Dess **Dölj** döljer den för dig, utan att någon rad blir kvar.

**Så fungerar OneUptime** öppnar med **Så hänger det ihop**: de fyra steg ett problem går igenom, **Upptäck**, **Reagera**, **Kommunicera** och **Förbättra**, vart och ett med de produkter som gör det. Sedan kommer kategorierna i menyn **Produkter**, var och en med sina produkter och vad varje produkt är till för: välj en, eller gå vidare med piltangenterna eller **Nästa**. Klicka på en produkt för att öppna den. Produkter som ditt projekt döljer är utelämnade.

### Kräver uppmärksamhet

**Kräver uppmärksamhet** listar med namn det som siffrorna räknar: de öppna incidenterna, de öppna larmen, monitorerna som inte fungerar, SLO:erna i riskzonen och underhållet som pågår, det mest brådskande först. För de produkter som ditt projekt använder listar den också de öppna säkerhetsärendena, playbook-körningarna som väntar på godkännande, de öppna problemen med datasäkerhet och dataobserverbarhet, de olösta undantagen och de nya AI-insikterna. Varje rad visar sin allvarlighetsgrad eller status, säger när en incident eller larm började och när ett underhåll slutar, och öppnar posten. Varje typ visar upp till fem, med **Visa alla** för resten, som öppnar samma lista som dess siffra. När inget är öppet står det **Inget kräver din uppmärksamhet**.

Bland incidenterna och larmen kommer det som ingen har bekräftat än först, i fetstil, som ett oläst mejl. Så snart någon tar hand om det blir raden diskret. Raderna för incidenter, larm, monitorer, SLO:er och underhåll säger också vem som äger dem, eller **Ingen ägare**. **För dig** markerar det du ska titta på: du eller ett av dina team äger det, du har en roll i det, eller du har jour för en jourpolicy som det larmar.

### Inställningarnas hälsa

När något i projektets inställningar skulle hindra att folk får veta, slutar **Kräver uppmärksamhet** med **Inställning**: hur många saker som behöver en titt. Den öppnar **Inställningarnas hälsa**, som börjar med en rad i färgen för det allvarligaste fyndet: hur många problem som skulle hindra att folk får veta, hur många saker som är värda att åtgärda, eller **Inget att åtgärda**. Under den listar sidan vad som är felinställt, det allvarligaste först, under **Larm kommer inte fram**, **Värt att åtgärda** och **Förslag**: en monitor som inte larmar någon, en jourpolicy som ingenting kör, en person som inte kan larmas, sms avstängt, ett jourschema utan någon i jour, en statussida som inte visar någon monitor, en anpassad domän vars SSL-certifikat inte kunde utfärdas, en intagningsnyckel som inga data har kommit in med. Varje fynd säger i en mening vad som är fel, med namnen på era monitorer, policyer och personer i fetstil, de monitorer eller policyer som fyndet rör efter **Påverkar**, och direkt under det knappen som öppnar åtgärden. Två går att åtgärda direkt där, när en dialog har sagt exakt vad som ändras: **Slå på SMS** (eller telefonsamtal, WhatsApp eller Telegram) för den som får slå på det, och **Skapa jourregel**, som larmar den jourpolicy du väljer för en monitor som inte larmade någon. En monitors fynd är de avbrott som dess kort **När den går ner** nämner, och en jourpolicy som ingenting kör, eller en anpassad domän som inte öppnar sin statussida, säger det också högst upp på policyns eller statussidans egen sida. Varje ägare som e-postmeddelandet om skapandet enligt kortet aldrig når är också ett fynd som är värt att åtgärda, med samma sida för att rätta till det. Ett projekts egen Twilio-konfiguration eller e-postserver vars meddelanden misslyckas är ett fynd om att larm inte kommer fram, med sedan när det misslyckas och, för Projektägare och Projektadministratörer, vad Twilio eller e-postservern svarade under **Detaljer**: **Öppna Twilio-konfiguration** eller **Öppna Anpassade SMTP-konfigurationer** öppnar dess tabell. En Slack- eller Microsoft Teams-anslutning som avvisar OneUptimes inlägg, till exempel en app som har avinstallerats från Slack, är ett fynd om att larm inte kommer fram, och en aviseringsregel vars kanal avvisar dess inlägg, till exempel en arkiverad kanal, är värd att åtgärda: var och en anger sedan när och, för den som får läsa anslutningen eller regeln, vad Slack eller Microsoft Teams svarade under **Detaljer**. **Anslut igen** öppnar arbetsytans sida, och **Öppna aviseringsregler** projektets aviseringsregler. En värd, ett Kubernetes-kluster eller en Docker-värd som rapporterar till OneUptime utan att någon monitor larmar på den är ett eget förslag: **Lägg till monitorer** öppnar dess **Rekommendationer**, där de rekommenderade monitorerna skapas för den, eller för alla av samma slag på en gång. Ett fynd som ert team medvetet låter vara kan avfärdas med en motivering, för alla, och återställas från **Avfärdad**. Sök hittar sidan som **Inställningarnas hälsa**, och Fråga AI svarar på ”är mina inställningar okej?” utifrån den.

### Ditt projekt

**Ditt projekt** räknar projektets **Monitorer**, **Statussidor**, **Jourpolicyer**, **SLOs**, **Tjänster**, **Instrumentpaneler** och **Arbetsflöden**; arkiverade räknas inte. Varje rad öppnar sin lista. En typ som projektet saknar visar **Konfigurera** i stället för en siffra.

**Kommande underhåll** listar de tre nästa schemalagda underhållsfönstren, det närmaste först. Avsnittet visas inte när inget är schemalagt.

### Utforska OneUptime

**Utforska OneUptime** visar produkterna i menyn **Produkter**, en kategori i taget, med början i det grundläggande. Varje produkt säger vad den är till för, och öppnas när du klickar på den. Produkterna som ditt projekt döljer finns under den sista fliken, **Fler produkter**, med en notis om att de fortfarande fungerar.

## Hitta rätt

Allt i OneUptime finns under **Produkter** i toppfältet. Menyn visar sina grupper som raderna i en enda lista och öppnas alltid med den första av dem, det grundläggande, utfälld: Monitorer, Incidenter, Larm, Jour, Statussidor, Schemalagt underhåll och SLOs. Varje annan grupp (Observerbarhet, Säkerhet, AI och kod, Resurser, Infrastruktur, Moln, Instrumentpaneler och automatisering och Inställningar) är hopfälld till en rad i samma lista. Varje rad nämner gruppens produkter och säger hur många de är. Klicka på en rad för att fälla ut eller fälla ihop den, eller gå till den med piltangenterna och tryck på **Enter**.

- **Sökningen hittar allt.** Skriv i menyns sökruta för att hitta vilken produkt som helst efter namn, efter vad den gör eller efter ett välbekant ord som `k8s` eller `RUM`. Sökningen letar också i de hopfällda grupperna.
- **Du börjar där du är.** Gruppen för sidan du är på fälls ut av sig själv, och produkterna du nyligen har öppnat står överst.
- **Dina val ligger kvar.** Menyn kommer ihåg i din webbläsare vilka av de andra grupperna du har fällt ut eller ihop. Det grundläggande är utfällt igen varje gång du öppnar menyn, även om du fällde ihop det.
- **På en telefon** visar menyknappen produkterna på samma sätt: det grundläggande utfällt överst och varje annan grupp som en rad som öppnas med ett tryck.
- **Produkter som projektet inte använder.** En Projektägare eller Projektadministratör kan dölja dem under **Projektinställningar → Grundläggande → Produkter**. En dold produkt flyttas till **Fler produkter**, menyns sista rad: Sök hittar den fortfarande, dess sidor fungerar och dess data fortsätter att komma in. När en av dem börjar ta emot data säger Hem det till dem som kan visa den igen.
- **Fäst.** Behåll en produkt i det övre fältet, bredvid **Hem** och **Produkter**: tryck på nålen på dess kort i menyn, eller på **Fäst** bredvid dess sidrubrik. Du kan fästa fem, och de följer med dig till alla webbläsare. På en telefon kommer dina fästa produkter först i menyn.
- **Vad som används.** I varje grupp utom det grundläggande och inställningarna kommer produkterna som ditt projekt använder först, och en som du inte har konfigurerat ännu säger **Inte konfigurerad**. I OneUptime Cloud nämner en produkt som din plan inte omfattar den plan som omfattar den.

### Fälten högst upp

Två fält löper över toppen av varje sida.

| Var | Vad som finns där |
| --- | --- |
| Uppe till vänster | Projektväljaren: växla till ett annat av dina projekt, eller skapa ett nytt. |
| Uppe till höger | **Sök** och **Fråga AI**, **Har jour** medan du har jour, aviseringsklockan med [det som väntar på dig](#vad-klockan-räknar), **Hjälp**, och din bild, som öppnar menyn för ditt [konto](/docs/introduction/your-account). |
| Under dem | **Hem** och **Produkter** till vänster, **Användarinställningar** till höger: hur OneUptime når dig i det här projektet. |

**Hjälp** börjar med det som hjälper dig att lära dig: **Snabbstart**, **Så fungerar OneUptime**, **Ordlista** och den här dokumentationen (**Dokumentation**). Under dem finns listan **Kortkommandon** och support via e-post och på Slack. På en surfplatta eller i ett smalt fönster utelämnas **Fråga AI** för att spara plats: den finns bland åtgärderna i **Sök**. På en telefon flyttar **Sök** och **Hjälp** högst upp i menyknappens lista, **Hjälp** direkt under **Sök**; klockan och din bild finns kvar.

Ett ord med en prickad linje under, som **Sonder** i formuläret för en ny monitor, berättar vad det betyder när du pekar på det, tabbar till det eller trycker på det. Dess **Läs mer** öppnar ordet i [Ordlista](/docs/introduction/glossary).

### Vad klockan räknar

Klockan räknar de incidenter, larm och episoder som ingen har bekräftat än, i alla projekt du tillhör, och skiljer dina från alla andras.

| På klockan | Vad det betyder |
| --- | --- |
| En röd siffra | Så många väntar på dig: du eller ett av dina team äger dem eller episoden de ingår i, du har en [incidentroll](/docs/incidents/settings#incidentroller) i dem, eller så har du jour i en jourpolicy som de larmar. En som ingen äger och som inte larmar någon väntar på alla, så den ingår också i din siffra. |
| En prick | Inget väntar på dig, men andra har något att bekräfta, eller så är något öppet i en produkt du använder. |
| Ingenting | Det finns inget mer att bekräfta. |

Tryck på klockan för att se vad som ligger bakom siffran: **Väntar på dig**, sedan **Väntar på andra**. Varje rad öppnar listan med exakt det den räknade, i alla dina projekt: **Aktiva incidenter**, **Aktiva larm** eller listan över deras episoder. Där ligger **Alla**, **Inte bekräftad**, **Väntar på dig** och **Väntar på andra** ett klick från varandra. Det som någon bekräftar lämnar klockan inom några sekunder, och ligger kvar på sin lista tills det är löst.

Klockan har också dina väntande inbjudningar och, under **I det här projektet**, det som är öppet i produkterna du använder, som olösta undantag. Inget av detta ingår i den röda siffran.

### Sidor och listor

Ovanför varje sidas rubrik visar ett spår som *Projekt › Docker › Inställningar › Ägarregler* var sidan ligger. Varje steg före det sista öppnar sin sida.

- **Listor håller sig själva aktuella.** När en incident, ett larm, en monitor eller en underhållshändelse skapas, ändras eller tas bort någonstans visar listorna över incidenter, larm, episoder, monitorer och underhållshändelser det inom några sekunder, utan omladdning, och det gör även antalen bredvid dem i sidomenyerna. Klockans antal, och listorna **Aktiva incidenter**, **Aktiva larm**, **Aktiva incidentepisoder** och **Aktiva larmepisoder**, följer alla projekt du är med i, inte bara det som är öppet. Medan du är mitt i något på en lista, till exempel med rader markerade eller en dialogruta öppen, väntar den och kommer i kapp när du är klar.
- **På en telefon fälls filterchippen ihop** bakom **Filter**, så att listan börjar högre upp. Chippen du har satt syns fortfarande, med **Rensa alla**. Tryck på **Filter** för att se alla chipp, och igen för att fälla ihop dem.
- **Listor kommer ihåg dina filter.** Hem och listorna över incidenter, larm, deras episoder, monitorer, jourpolicyer, jourscheman och inkommande samtalspolicyer öppnas med de filter du senast satte på dem, egna för varje projekt. Chippen visar vad som är satt, och **Rensa alla** rensar det även till nästa gång. En länk som sätter egna filter visar dem och lämnar dina som de var. De sparas i den här webbläsaren tills du loggar ut. En sökning sparas inte.
- **Jag** och **Mina team** kommer först i filtret **Ägare** i varje lista med ägare, som incidenter, larm, monitorer och jourpolicyer: **Jag** hittar det du äger, och **Mina team** det som teamen du är medlem i äger. En länk eller en sparad vy behåller dem som de är, så den som öppnar den ser sitt eget, och **Mina team** följer dig när du går med i och lämnar team. Så länge du inte är med i något team erbjuds inte **Mina team**.
- **Kolumner**, i menyn **⋯** på en lista, väljer vilka kolumner listan visar och i vilken ordning, och sparar dem åt dig i den här webbläsaren. En Projektägare eller en Projektadministratör kan också kryssa i **Visa de här kolumnerna för alla i det här projektet** där: alla som inte har valt egna kolumner för listan ser de här, och **Återställ till projektets standard** sätter tillbaka dina egna till dem.
- **Kompakta rader**, i samma meny, gör raderna i alla listor lägre, så att en lång lista visar ungefär en femtedel fler av dem. Valet sparas i den här webbläsaren.
- **Skapad av** och **Skapad** säger vem som har skapat varje post i en lista, och när. De är två kolumner till under **Kolumner**, avstängda tills du slår på dem, i varje lista över saker som folk skapar, som monitorer, statussidor och arbetsflöden. **Skapad av** nämner personen, API-nyckeln eller arbetsflödet, eller **OneUptime** för det som OneUptime självt har lagt till. En lista med knappen **Filter** kan också filtreras på **Skapad av**, även på någon som har lämnat projektet.
- **På en telefon, eller i ett kort som är för smalt för sina rader, visas en lista som kort, ett per rad.** Bandet ovanför säger vilken ordning de står i, till exempel **Sorterat efter Namn**: tryck på det för att välja kolumnen det sorteras efter, och **Stigande** eller **Fallande**.
- **En incidents sidor börjar med dess nummer.** Rubriken, dess steg i spåret och webbläsarfliken visar `INC-42 Checkout is down`, och det gör även dialogrutorna som nämner den, så att incidenter med samma titel går att skilja åt. Larm, underhållshändelser och episoder gör likadant.

## Sök efter en sida, en inställning eller en åtgärd

Tryck på **Cmd+K** (Mac) eller **Ctrl+K** (Windows och Linux), eller klicka på sökikonen i toppfältet, och börja skriva. Sökningen hittar:

- **Varje sida i menyerna**, under namnet som menyn ger den: API-nycklar, Ta bort projekt, Jourscheman, Incidentallvar, dina egna Aviseringsmetoder. Varje resultat säger var det finns, till exempel *Projektinställningar › Avancerad*, så att sidor med samma namn (Anpassade fält under Incidenter, Larm och Monitorer) är lätta att skilja åt.
- **Inställningarna på en sida**, under namnet som deras kort eller reglage visar: *Kräv SSO för inloggning* hittar SSO, och *Anpassade SMTP-konfigurationer* hittar Aviseringskanaler. Skriv namnet på engelska eller på ditt eget språk.
- **Åtgärder**, efter vad du vill göra: Deklarera incident, Skapa monitor eller Delete Project, som öppnar Farozon. Skapa statussida, Skapa jourpolicy, Skapa jourschema, Skapa instrumentpanel, Skapa arbetsflöde och Bjud in användare öppnar formuläret på sin lista. En åtgärd som ändrar något erbjuds bara den som får utföra den.
- **Dina monitorer, incidenter, larm, statussidor och jourpolicyer**, efter namn, och incidenter och larm även efter nummer, som `INC-42`. Varje resultat för en incident eller ett larm börjar med dess nummer, så att två med samma titel går att skilja åt.
- **Personerna i ditt projekt**, efter namn eller e-post, under Användare: var och en öppnar personens sida. Du hittar de personer som sidan Användare visar dig.
- **En posts egna sidor**: på en statussida öppnar *sso* dess sida Enkel inloggning. Överallt annars lägger du till postens namn eller dess typ: *status page sso*, eller *acme subscribers* för prenumeranterna på en statussida som heter Acme. Bara poster du kan se erbjuds, och en sida som har bytt namn hittas fortfarande under sitt gamla namn, till exempel *advanced settings*.
- **Dokumentationen**, i en grupp *Dokumentation* under allt annat: de sidor och avsnitt vars ord stämmer med det du skriver, på ditt språk, även med ett stavfel. Var och en öppnas i en ny flik, så att du behåller din plats.

Sökningen läser det du skriver som du menar det:

- Versaler, accenter, mellanslag och bindestreck spelar ingen roll: *on-call*, *on call* och *oncall* hittar samma sidor, och orden kan stå i valfri ordning.
- Den känner till andra ord för många sidor, på engelska: *pager* eller *escalation* för Jourpolicyer, *rota* för Jourscheman, *2fa* för tvåfaktorsautentisering, *remove project* för Ta bort projekt.
- Lägg till produktens namn för att smalna av en sökning: *incident custom fields* hittar sidan Anpassade fält under Incidenter.
- Ett litet stavfel, som *incidnet*, hittar ändå det du menade när inget matchar exakt.

Med en tom sökruta visar sökningen sidorna du nyligen har öppnat, åtgärderna och produkterna.

## Kortkommandon

Tryck på `?` var som helst i instrumentpanelen för att se alla kortkommandon, eller öppna **Hjälp** och välj **Kortkommandon**. På en Mac är `Mod` Command-tangenten; på Windows och Linux är det Ctrl.

| Tangenter | Vad de gör |
| --- | --- |
| `Mod` + `K` | Öppna kommandopaletten: sök efter vilken sida, inställning eller åtgärd som helst. |
| `Mod` + `I` | Fråga AI om det du tittar på. |
| `/` | Sök i listan på den här sidan. |
| `?` | Visa kortkommandona. |
| `Esc` | Stäng en dialogruta eller en panel. |

### Gå till en produkt

Tryck på `g` och sedan en bokstav för att gå direkt till en produkt. Tryck på bokstaven inom 1,5 sekunder efter `g`.

| Tangenter | Går till |
| --- | --- |
| `g` sedan `h` | Hem |
| `g` sedan `m` | Monitorer |
| `g` sedan `i` | Incidenter |
| `g` sedan `a` | Larm |
| `g` sedan `o` | Jour |
| `g` sedan `s` | Statussidor |
| `g` sedan `e` | Schemalagt underhåll |
| `g` sedan `d` | Instrumentpaneler |
| `g` sedan `l` | Loggar |
| `g` sedan `t` | Spår |
| `g` sedan `p` | Projektinställningar |

Kortkommandona står inte i vägen. `?`, `/` och `g` gör ingenting medan du skriver i ett fält, och inget navigerar bort medan en dialogruta är öppen, så en felaktig tangent kan inte kosta dig ett halvifyllt formulär. Alla andra produkter är en sökning bort med `Mod` + `K`.

### På en incident, ett larm eller en episod

De här tangenterna fungerar på sidan för en incident, ett larm eller en av deras episoder. De gör samma sak som knapparna i sidhuvudet och frågar innan de ändrar något.

| Tangenter | Vad de gör |
| --- | --- |
| `a` | Bekräfta. |
| `n` | Flytta till nästa tillstånd. |
| `r` | Lös. |
| `u` | Publicera en uppdatering. |

## Nästa steg

:::cards
- [Snabbstart](/docs/introduction/quickstart): Gå igenom välkomstchecklistan, steg för steg.
- [Ditt konto](/docs/introduction/your-account): Din profil, säkerheten för din inloggning, språk och tema.
- [Fråga AI](/docs/ai/ask-ai): Vad Ask AI kan svara på och göra åt dig.
- [Grundbegrepp](/docs/introduction/core-concepts): Vad monitorer, incidenter, larm och jour är.
:::
