# Statussidans varumärke och domäner

Din statussida är den enda skärmen i OneUptime som dina kunder tittar på, så den bör se ut som din egen och ligga på din egen domän, som `status.yourcompany.com`. Den här sidan går igenom sidan **Varumärke** kort för kort och lägger sedan statussidan på din domän: lägg till domänen, lägg till dess DNS-poster, så följer det kostnadsfria SSL-certifikatet av sig självt.

> [!TIP]
> Ny här? Följ guiden först: [Publicera en statussida](/docs/guides/status-page).

:::cards
- [Sidan Varumärke](#sidan-varumärke): Logotyp, tema, titel, favicon, länkar, sidfot, färger och språk.
- [Anpassad HTML, CSS och JavaScript](#anpassad-html-css-och-javascript): Allt som de inbyggda inställningarna inte täcker.
- [Anpassade domäner](#anpassade-domäner): Ditt eget värdnamn, med ett kostnadsfritt certifikat.
- [Kolumnen Status](#läsa-domänens-kolumn-status): Hur långt varje domän har kommit på vägen mot HTTPS.
:::

## Var varje varumärkesinställning finns

Öppna en statussida: sektionen **Varumärke** i dess sidomeny har tre objekt:

| Sida | Vad du anger där |
| ---- | ------------------ |
| **Varumärke** | Logotyp och omslagsbild, temat (ljust, mörkt eller som varje besökares enhet är inställd), sidhuvudslänkar, introduktionstexten, upphovsrättsraden och sidfotslänkar. Hopfällt under **Fler inställningar**: sidtiteln och sökmotorbeskrivningen, faviconen, historikdiagrammets färger, språk och indexering i sökmotorer. |
| **Anpassade domäner** | Din egen domän, dess DNS-post och dess kostnadsfria SSL-certifikat. |
| **HTML, CSS och JavaScript** | Sidhuvud-HTML, sidfots-HTML, anpassad CSS, anpassad JavaScript. |

Tre saker som liknar varumärke finns i stället under **Statussidor → din sida → Avancerad → Inställningar** (`{id}/settings`), eftersom de avgör vad sidan visar och inte hur den ser ut: den totala upptidsprocenten, vilka monitorstatusar som räknas mot upptiden och raden "Powered by OneUptime". De två första är rader på kortet **Vad din statussida visar** där, och raden har ett eget kort direkt under, hopfällt under **Fler inställningar**.

Varumärket var tidigare uppdelat på separata skärmar för **Grundläggande varumärke**, **Sidhuvud**, **Sidfot**, **Översiktssida** och **Språk**. Deras gamla adresser (`{id}/header-style`, `{id}/footer-style`, `{id}/overview-page-branding` och `{id}/languages`) öppnar nu sidan **Varumärke**, så gamla bokmärken och länkar fungerar fortfarande.

## Sidan Varumärke

**Statussidor → din sida → Varumärke → Varumärke** (`{id}/branding`). Varje kort sparas för sig. Efter logotypen och temat följer korten din statussida uppifrån och ned: sidhuvudets länkar, introduktionstexten högst upp i översikten och sedan sidfoten. Det som få ändrar ligger hopfällt under **Fler inställningar** längst ned: titeln och sökmotorbeskrivningen, faviconen, historikdiagrammets färger, språken och indexering i sökmotorer.

### Logotyp och omslagsbild

Det första kortet, **Logotyp och omslagsbild**, har knappen **Redigera bilder**, som öppnar två steg:

| Steg | Fält |
| ---- | ------ |
| **Logotyp** | Uppladdningen av logotypen (platshållare `Upload logo`), **Logotyp för mörkt tema** (platshållare `Upload logo for the dark theme`), en valfri logotyp gjord för en mörk bakgrund, och **Alternativ text för logotyp** (platshållare `Logo of My Company`). Lämna alt-texten tom så används statussidans titel i stället. |
| **Omslagsbild** | **Omslag**, en uppladdning (platshållare `Upload cover image`) för den breda bannern bakom sidhuvudet, och **Alternativ text för omslagsbild**. Lämna alt-texten tom om omslaget bara är dekoration. |

Logotypen, logotypen för mörkt tema, omslagsbilden och faviconen är filer som har laddats upp i statussidans eget projekt, och det kontrolleras varje gång någon av dem sparas, från instrumentpanelen, API:et, Terraform eller ett arbetsflöde. En fil som har laddats upp i ett annat projekt avvisas med samma ord som en fil som inte längre finns får: "The logo's file could not be found. Upload the logo again.", "The dark theme logo's file could not be found. Upload the dark theme logo again.", "The cover image's file could not be found. Upload the cover image again." eller "The favicon's file could not be found. Upload the favicon again." Att ladda upp bilden igen från sidan löser det.

Din statussida visar bara bilder från sitt eget projekt; en bild som den inte kan visa utelämnas, som om sidan inte hade någon. Instrumentpanelen, API:et och Terraform läser sidans bilder på samma sätt: en bild från ett annat projekt kommer tillbaka som ingen bild alls. E-postmeddelandena som sidan skickar (till prenumeranter, och till privata användare om deras inloggning) visar dess logotyp på samma sätt: en logotyp som sidan inte kan visa utelämnas även från dem i stället för att visas som en trasig bild.

De meddelandena har logotypen inuti sig, så den visas även där ett e-postprogram inte hämtar några bilder från internet eller inte når OneUptime: en PNG-, JPEG-, GIF-, WebP- eller SVG-logotyp följer med som en bild i storlek med meddelandets sidhuvud. En SVG-logotyp vars ord är text och inte former visas i stället från sin adress, eftersom servern inte har något typsnitt att rita orden med: gör om texten till konturer i ditt designverktyg, eller ladda upp en PNG.

### Tema

Kortet **Tema**, direkt under logotypen, bestämmer hur sidan ser ut för sina besökare. Välj ett av dess tre val så sparas det direkt; det finns ingen knapp **Redigera**.

| Val | Vad besökarna ser |
| ------ | ----------------- |
| **Ljust** | Den ljusa sidan, hur deras enhet än är inställd. Statussidor som skapades innan inställningen fanns är **Ljust**, så de ser ut som de alltid har gjort. |
| **Mörkt** | Den mörka sidan, hur deras enhet än är inställd. |
| **Som varje besökares enhet** | Ljust eller mörkt, som deras enhet är inställd, och sidan växlar med enheten medan den är öppen. En sol- eller månknapp i sidans sidfot låter en besökare växla, och deras webbläsare kommer ihåg valet. |

På den mörka sidan står logotypen på en ljus bakgrund, så en logotyp som är gjord för en vit sida syns fortfarande tydligt. En sida med en **Logotyp för mörkt tema** visar i stället den på den mörka sidan, som den är, utan bakgrund, i sidhuvudet och på inloggningssidorna. E-postmeddelandena som sidan skickar visar alltid logotypen.

På sidans adress hos OneUptime, `/status-page/:id`, har även en sida med **Ljust** eller **Mörkt** knappen med sol eller måne i sidfoten, så att du kan se den i det andra temat, med dess **Logotyp för mörkt tema**, innan du väljer. Ett val där gäller tills sidan laddas om och sparas inte, så sidan öppnas alltid i sitt eget tema, för dig och för alla andra som öppnar den adressen. På sidans anpassade domäner har en sida med **Ljust** eller **Mörkt** ingen knapp.

En statussida som skapas från och med nu börjar med **Som varje besökares enhet**. Via API:et och Terraform heter fältet `theme`, med ett av värdena `Light`, `Dark` eller `System` (**Som varje besökares enhet**), skrivet exakt så; alla andra värden avvisas. En Terraform-konfiguration som inte anger något `theme` får `Light`, så en konfiguration som skrevs före inställningen planerar aldrig en ändring på en sida den hanterar.

Temat finns i sidans HTML, så sidan ritas i det från början: en mörk sida blinkar inte vitt medan den laddas, och webbläsaren ritar sina rullningslister, sina formulärfält och, på telefoner, sitt adressfält så att de passar. Alla delar av sidan följer det, även inloggningssidan för en privat statussida. Upptidsstaplarna behåller färgerna du har valt. På den mörka sidan får text i en statusfärg en ljusare nyans av färgen där färgen själv skulle vara svår att läsa, och en stapel som är för mörk för att synas får en ljusare kant.

Din anpassade CSS och HTML gäller i båda temana; [Anpassad HTML, CSS och JavaScript](#anpassad-html-css-och-javascript) berättar hur du stylar det mörka.

### Sidhuvudslänkar

Tabellen **Sidhuvudslänkar** innehåller länkarna i statussidans sidhuvud, som din webbplats, din dokumentation eller en supportportal. Varje länk har en **Titel** och en **Länk** (en URL, platshållare `https://link.com`), och du ändrar ordningen genom att dra. Utan länkar säger tabellen vad de är till för, med **Lägg till Sidhuvudslänk** nedanför.

To add a tab in the page itself, enter a **Title**, leave **Link** empty, and open **More fields** to enter a **Navigation Path**: `/incidents`, `/announcements`, or `/scheduled-events`. An incident path can select a category, such as `/incidents?category=security` (or `category=uncategorized`). A tab appears only while its destination is published.

The built-in tabs keep working, and selecting the built-in Incidents tab clears the category filter. External links still open in a new tab.

You can add up to three custom tabs and external links in total. Drag them to set their order, or turn on **Hidden** under **More fields** to keep a row without showing it to visitors. Check the live preview after saving.

### Introduktionstext

**Introduktionstext** är det första besökarna läser på statussidans översikt, ovanför meddelandena, den övergripande statusen och dina resurser. **Redigera introduktionstext** öppnar ett markdown-fält. Den hette tidigare **Beskrivning av översiktssida**. Använd den för en mening med sammanhang: vad sidan täcker och vart man vänder sig för support. En bild som du lägger i den visas för alla besökare på sidan.

### Tre beskrivningar, tre läsare

En statussida har tre beskrivningar, och var och en är namngiven efter vem som läser den:

| Fält | Var den anges | Vem som läser den |
| --- | --- | --- |
| **Intern beskrivning** | Kortet **Detaljer för statussida** på sidans **Översikt** | Bara ditt team. Besökare ser den aldrig. |
| **Sökmotorbeskrivning** | **Titel och sökmotorbeskrivning**, under **Fler inställningar** på **Varumärke** | Sökmotorer och länkförhandsvisningar. |
| **Introduktionstext** | **Introduktionstext** på **Varumärke** | Besökarna, högst upp på statussidan. |

Vill du ändra vad besökarna läser på sidan redigerar du **Introduktionstext**.

### Sidfot

- **Upphovsrättsinformation**: **Redigera upphovsrätt** öppnar ett fält, **Upphovsrättsinformation**, med platshållaren `Acme, Inc.`.
- **Sidfotslänkar**: samma par **Titel** och **Länk** som sidhuvudslänkarna, ordnade genom att dra och tillagda med **Lägg till Sidfotslänk**.

Sidhuvudslänkar är för navigering; sidfotslänkar är för det finstilta, som juridisk information, integritet och villkor.

### Fler inställningar

Sidans sista sektion ligger hopfälld under **Fler inställningar**, eftersom få någonsin ändrar det som finns där. Hopfälld nämner dess rubrik de fyra första sektionerna (**Titel och sökmotorbeskrivning**, **Favicon**, **Standardfärg för stapel** och **Regler för stapelfärger**), sedan hur många fler det finns (**Språk** och **Indexering i sökmotorer**), och visar var och en som skiljer sig från det som en ny statussida börjar med: en sidtitel eller sökmotorbeskrivning, en favicon, en annan standardfärg för stapeln än den gröna som alla sidor börjar med, andra regler för stapelfärger än de rekommenderade, ett annat standardspråk än engelska, en kortare lista med språk eller indexering i sökmotorer avstängd. Klicka på den för att öppna den: det är ett enda kort med sektionerna under varandra, var och en med egen titel, åtskilda av avdelare.

**Titel och sökmotorbeskrivning, och favicon.** De anges en gång, om ens det, och ingen av dem är det som besökarna läser på sidan: det är **Introduktionstext**.

- **Titel och sökmotorbeskrivning**: sidans namn i webbläsarfliken och i e-post till prenumeranter, och beskrivningen som sökmotorer visar. **Redigera** öppnar **Sidtitel** (platshållare `e.g., Acme Status`) och **Sökmotorbeskrivning**. Sökmotorer och länkförhandsvisningar visar dem, så skriv dem för en kund, inte för ditt team.
- **Favicon**: **Redigera favicon** öppnar uppladdningen **Favicon**: den lilla ikonen i webbläsarfliken.

**Historikdiagrammets färger.** Utöver **Tema** är det här de enda inbyggda färginställningarna på en statussida. Varje stapel i upptidshistoriken är en dag.

- **Standardfärg för stapel**: **Redigera standardfärg för staplar** öppnar väljaren **Standardfärg för stapel**. Det är färgen på en dag som ingen stapelfärgsregel matchar. Alla nya statussidor börjar med grönt.
- **Regler för stapelfärger**: en ordnad tabell med regler som du sorterar genom att dra. Varje regel har **När drifttid % är större än eller lika med** och **Använd sedan denna stapelfärg**; tabellens kolumner heter `When Uptime Percent >=` och `Then, Bar Color is`. Reglerna kontrolleras uppifrån, och den första som en dags upptid når bestämmer dess färg, så håll högre procentsatser ovanför lägre: en regel under en med samma eller lägre procentsats färgar aldrig en dag. En ny regels färg är redan vald, en som de andra reglerna inte använder ännu; välj i stället den som du vill ha.
- **Förhandsvisning av stapelfärger**: varje färg en dag kan få, som de flesta ser den (**Fullt färgseende**) och som personer med röd-grön färgblindhet ser den (**Deuteranopi (röd-grön)**, **Protanopi (röd-grön)**). Den varnar när två färger ser likadana ut för dem och när en regel aldrig färgar en dag.

En dag som sidan saknar data för ritas alltid grå med diagonala ränder, vad reglerna än säger. Utan regler får en dag färgen från den allvarligaste monitorstatus den hade, hur kort den än var: två minuter Offline färgar hela dagen i Offline-färgen. Därför börjar en statussida som skapats i instrumentpanelen med de rekommenderade reglerna, som färgar en dag efter hur länge den var nere:

| När upptid % är minst | Stapelfärg | En hel dag |
| ------------------------- | --------- | ------------- |
| 100 | `#22c55e` grön | Inget avbrott |
| 99 | `#fde047` ljusgul | Upp till 14 minuter 24 sekunder nere |
| 95 | `#c2410c` mörkorange | Upp till 72 minuter nere |
| 0 | `#7f1d1d` mycket mörkröd | Mer än 72 minuter nere |

En dags upptid mäts över den del av dagen som har data och räknar de statusar som valts i **Räknas som driftstopp**. De rekommenderade färgerna skiljer sig i ljushet såväl som i nyans, så att personer med röd-grön färgblindhet, ungefär var tolfte man, kan skilja dem åt; det gröna för Operational och det röda för Offline som monitorstatusar börjar med ser nästan likadana ut för dem. En sida som skapats före dessa regler, eller via API:t eller Terraform, har inga regler förrän du lägger till några: en tom tabell **Regler för stapelfärger** och **Förhandsvisning av stapelfärger** erbjuder båda **Använd rekommenderade regler**. Via API:t skickar du `"miscDataProps": {"addRecommendedBarColorRules": true}` med begäran som skapar statussidan.

Hur många dagar diagrammet täcker anges inte här. Det är **Upptidshistorik** på kortet **Vad din statussida visar** under **Avancerad → Inställningar**, från 1 till 90 dagar. Vilka monitorstatusar som räknas som nere är **Räknas som driftstopp**, på samma rad på det kortet.

**Språk.** Sektionen **Språk** anger den språkväljare som besökare får i sidans sidfot. **Redigera språk** öppnar två fält:

| Fält | Vad det gör |
| ----- | ------------ |
| **Standardspråk** | Det språk som förstagångsbesökare ser, valt från en lista som namnger varje språk på språket självt och på engelska (`Deutsch (German)`). Standard är engelska, och besökare kan alltid byta från sidfoten. Prenumeranter får också allt på det, om de inte läste sidan på ett annat språk när de började prenumerera. |
| **Aktiverade språk** | En flervalslista, platshållare `All languages`. Lämna den tom så erbjuds alla språk som stöds; välj några så listar sidfoten bara dem. |

OneUptime levereras med arton språk: engelska, tyska, franska, spanska, italienska, portugisiska, nederländska, danska, norska, svenska, ryska, japanska, koreanska, kinesiska (förenklad), kinesiska (traditionell), hindi, persiska och arabiska. Persiska och arabiska läses från höger till vänster, så en sida som visas på något av dem byggs upp från höger, från första stund när det språket är dess standardspråk. Upptidsstaplarna börjar ändå till vänster med den äldsta dagen.

**Indexering i sökmotorer.** Ett enda reglage, **Tillåt sökmotorer att indexera den här statussidan**, avgör om Google, Bing och andra sökmotorer får lista sidan. Det är på som standard. Det finns ingen knapp **Redigera**: reglaget sparas i samma ögonblick som du slår om det. Stäng av det så serveras sidan med `noindex, nofollow` (en robots-metatagg och huvudet `X-Robots-Tag`); alla med länken kan fortfarande öppna den. Sökmotorer kan behöva några veckor för att ta bort en sida som de redan har indexerat. Reglaget gäller bara sidan på dess anpassade domäner. Dess förhandsgransknings-URL serveras alltid med `noindex, nofollow`, så en statussida visas i sökresultat först när den har en anpassad domän.

> [!TIP]
> Stäng av **Tillåt sökmotorer att indexera den här statussidan** medan en sida bara är intern eller fortfarande håller på att konfigureras, så att en halvfärdig sida inte börjar ranka på ditt varumärkesnamn.

## Upptidsprocent och driftstoppsstatusar

Båda finns på raden **Upptidshistorik** på kortet **Vad din statussida visar** under **Statussidor → din sida → Avancerad → Inställningar** (`{id}/settings`). Det finns ingen knapp **Redigera**: var och en sparas i samma ögonblick som du ändrar den.

- **Visa total upptidsprocent**: ett reglage, av som standard. Medan det är på väljer **Precision** bredvid hur många decimaler procenten visar: `99%`, `99.9%`, `99.99%` (standard) eller `99.999%`. På OneUptime Cloud kräver det planen **Scale** att aktivera procenten; dess precision kan ändras på alla planer.
- **Räknas som driftstopp**: monitorstatusarna, som färgade märken, vars tid räknas mot upptiden på den här sidan. Här avgör du till exempel om en försämrad status räknas mot upptiden. Minst en status förblir vald.

De var tidigare två egna kort, **Total upptidsprocent** och **Monitorstatusar för driftstopp**, vart och ett bakom en knapp **Redigera**. Se [Välja vad som visas på sidan](/docs/status-pages/index#välja-vad-som-visas-på-sidan) för resten av kortet.

## Anpassad HTML, CSS och JavaScript

**Statussidor → din sida → Varumärke → HTML, CSS och JavaScript** (`{id}/custom-code`) har fyra kort, som var och ett redigeras för sig och lagras i en kolumn på statussidan:

| Kort | Kolumn | Vad det innehåller |
| ---- | ------ | ------------- |
| **Sidhuvud-HTML** | `headerHTML` | HTML som visas i stället för sidans sidhuvud, med logotypen och sidhuvudslänkarna (platshållare `Insert Custom HTML here.`). |
| **Sidfots-HTML** | `footerHTML` | HTML som visas i stället för sidans sidfot, med dess länkar och reglagen för språk och tema. |
| **Anpassad CSS** | `customCSS` | Stilar för hela sidan (platshållare `Insert Custom CSS here.`). |
| **Anpassad JavaScript** | `customJavaScript` | Ett skript som sidan kör (platshållare `Insert Custom JavaScript here.`). |

> [!IMPORTANT]
> Anpassad HTML, CSS och JavaScript serveras bara på en verifierad anpassad domän. De är avstängda på standardadressen `/status-page/:id`, eftersom den adressen delar ursprung med platsen där man är inloggad i OneUptime.

På OneUptime Cloud kräver det planen **Growth** att lägga till eller ändra någon av dem. Att tömma någon av dem fungerar på alla planer, så anpassad kod som lades till under en provperiod kan alltid tas bort.

**Det finns ingen väljare för varumärkesfärg.** Utöver **Tema**, som gör sidan ljus eller mörk, är de enda inbyggda färginställningarna någonstans **Standardfärg för stapel** och reglerna för historikdiagrammets stapelfärger, under **Fler inställningar** på sidan **Varumärke**. Typsnitt, bakgrundsfärger, accentfärger och justeringar av layouten går alla via **Anpassad CSS**. Om du har letat efter ett fält för en "varumärkesfärg" är detta svaret: det finns inget, och den här rutan är sättet att göra det.

**Anpassad kod i det mörka temat.** Din anpassade CSS och HTML gäller i båda temana. Medan sidan är mörk har dess `<html>`-element klassen `dark`, så en CSS-regel som börjar med `html.dark` stylar bara det mörka temat: `html.dark .my-banner { background: #1e293b; }`. En regel utan den gäller i båda, så en bakgrunds- eller textfärg du sätter för den ljusa sidan finns kvar på den mörka också: kontrollera din anpassade CSS i båda temana. Har sidan anpassad CSS eller HTML i sidhuvud eller sidfot säger kortet **Tema** det under sina val.

> [!WARNING]
> Anpassad JavaScript körs i dina besökares webbläsare, på en sida som folk öppnar just när de tror att något är trasigt. Håll det litet, lagra det som det läser in själv där du kan, och testa det innan du förlitar dig på det.

## Anpassade domäner

Som standard nås en statussida på förhandsgransknings-URL:en på dess skärm **Översikt**. För att lägga den på ditt eget värdnamn går du till **Statussidor → din sida → Varumärke → Anpassade domäner** (`{id}/domains`).

Kortet **Anpassade domäner** säger vad du ska göra: peka varje domäns CNAME-post mot din installations CNAME-post för statussidor, så utfärdar OneUptime domänens SSL-certifikat och förnyar det åt dig. Utan något konfigurerat säger tabellen **Inga anpassade domäner ännu**, med **Lägg till anpassad domän** nedanför. Tabellen har två kolumner, **Domän** och **Status**, och filter för **Domän**, **CNAME giltig** och **SSL provisionerat**.

Att lägga sidan på din domän tar tre steg, alla på den här sidan, och bara de två första är dina:

1. **Lägg till domänen**: skriv adressen som folk ska öppna, som `status.yourcompany.com`.
2. **Lägg till dess DNS-poster** hos din DNS-leverantör. Dialogrutan **DNS-inställning** visar dem: en CNAME-post för adressen och, första gången projektet använder en domän, en TXT-post som visar att projektet äger den.
3. **Det kostnadsfria SSL-certifikatet utfärdas automatiskt** så snart posterna har hittats. Det finns ingen knapp att trycka på.

```mermaid title="Från en ny anpassad domän till HTTPS"
flowchart TB
    A["Skriv adressen"] --> B["DNS-inställning visar posterna"]
    B --> C["Lägg till dem hos din DNS-leverantör"]
    C --> D{"Poster hittade?"}
    D -->|"Inte än"| E["Kontrollera nu säger vad den hittade"]
    E --> D
    D -->|"Ja"| F["Domän verifierad"]
    F --> G["Kostnadsfritt certifikat beställt från Let's Encrypt"]
    G --> H["Serveras över HTTPS, vanligtvis inom 15 minuter"]
```

### Innan du börjar

- **Din installation behöver en CNAME-post för statussidor.** OneUptime Cloud har en. På en egenhostad installation anger du den som ett värdnamn som pekar på din OneUptime-server (en A-post) och ser till att servern svarar på port 80 och 443: besökare och Let's Encrypt når varje anpassad domän där. Utan den säger kortet och dialogrutan **DNS-inställning** "Custom Domains not enabled for this OneUptime installation" i stället för att visa en post.
- **En egenhostad server kontrolleras först.** **Lägg till anpassad domän** och **DNS-inställning** säger vad servern fortfarande behöver innan någon anpassad domän kan fungera, under "Den här servern är inte redo för anpassade domäner än": om inställningen för CNAME-posten är satt, om dess värdnamn går att slå upp, om det når den här OneUptime-installationen på port 80 och tar emot anslutningar på port 443, och om servern utfärdar kostnadsfria certifikat. Varje rad säger vad som ska ändras och var. Kontrollerna körs från själva servern, så personer utanför ditt nätverk måste nå värdnamnet på samma portar.

:::tabs
@tab Docker Compose
```ini title="config.env"
STATUS_PAGE_CNAME_RECORD=oneuptime.yourcompany.com
```
@tab Kubernetes
```yaml title="values.yaml"
statusPage:
  cnameRecord: oneuptime.yourcompany.com
```
:::

### Lägg till domänen

:::steps
#### Öppna Lägg till anpassad domän

Klicka på **Lägg till anpassad domän** under **Anpassade domäner**. Dialogrutan frågar efter en enda sak.

#### Skriv adressen

I **Domän** (platshållare `status.example.com`) skriver du hela adressen som folk ska öppna, som `status.yourcompany.com`. En inklistrad länk fungerar också: bara dess värdnamn behålls. För att använda roten av en domän skriver du själva domänen.

#### Behåll det kostnadsfria certifikatet, eller ladda upp ditt eget

**Fler fält** är hopfällt, och dess rubrik säger vilket certifikat domänen kommer att använda: "Vi utfärdar ett gratis SSL-certifikat för den här domänen och förnyar det automatiskt." Öppna det bara för att använda ett eget certifikat: aktivera **Ladda upp anpassat certifikat** och klistra sedan in **Certifikat** och **Privat certifikatnyckel** i PEM-format. Båda är då obligatoriska. Nyckeln lagras krypterad och visas aldrig igen. Ett certifikat och en nyckel som inte hör ihop avvisas, med orsaken under fältet som är fel. Detsamma gäller ett certifikat som har gått ut eller ännu inte är giltigt, och ett vars namn inte täcker domänen: ett wildcard-certifikat täcker namnen en nivå under sitt eget.

#### Fortsätt

Klicka på **Fortsätt**. Om projektet har verifierat domänen som adressen ligger på läggs domänen till och dess **DNS-inställning** öppnas, med CNAME-posten som ska läggas till. Om inte lägger OneUptime till den domänen under **Projektinställningar → Avancerad → Domäner**, och **DNS-inställning** öppnas med båda posterna, så att du verifierar domänen direkt där, utan att lämna sidan.
:::

En domäns fullständiga namn ligger fast när du lägger till den, så **Redigera** ändrar bara dess certifikat. På en domän som levererar ditt eget certifikat är **Privat certifikatnyckel** tomt i dialogrutan **Redigera**: lämna det tomt för att behålla den sparade nyckeln, vilket är allt ett certifikat som förnyats med samma nyckel behöver, eller klistra in en ny nyckel. På en domän med det kostnadsfria certifikatet ber **Ladda upp anpassat certifikat** om nyckeln när du slår på det. För att använda en annan adress lägger du till den och tar bort den gamla. Ett namn som en instrumentpanel eller ett formulär redan använder, i vilket projekt som helst, avvisas: en domän visar en statussida, en instrumentpanel eller ett formulär.

Att lägga till en domän i projektet kräver behörighet att skapa projektdomäner (**Create Domain**, eller Projektägare eller Projektadministratör), och att verifiera den kräver **Edit Domain**. Utan dem säger dialogrutan vem som kan göra det.

### DNS-inställning och verifiering

Dialogrutan **DNS-inställning** visar varje post som fortfarande behövs hos din DNS-leverantör, ett fält per rad, vart och ett med en kopieringsknapp:

| Post | **Typ** | **Namn** | **Värde** |
| ------ | -------- | -------- | --------- |
| Visar att projektet äger domänen, tills den är verifierad | `TXT` | Domänen, till exempel `yourcompany.com` | Dess verifieringstext, `oneuptime-verification-…` |
| Pekar adressen mot OneUptime | `CNAME` | Den fullständiga adressen, till exempel `status.yourcompany.com` | Din installations CNAME-post för statussidor |

Du lägger till TXT-posten en gång per domän: varje senare adress på den behöver bara sin egen CNAME-post. För en adress under domänen ligger de två på olika namn, eftersom ett namn med en CNAME-post inte kan ha någon annan post; för själva rotdomänen ligger ALIAS- eller CNAME-flattening-posten bredvid TXT-posten.

> [!NOTE]
> För en rotdomän, utan underdomän, lägger dialogrutan till en anmärkning: många DNS-leverantörer tillåter inte en CNAME-post där. Använd i stället leverantörens ALIAS-, ANAME- eller CNAME-flattening-post med samma värde.

Klicka på **Kontrollera nu** för att slå upp posterna direkt. Den kontrollerar TXT-posten först, och så snart den har hittats lägger den till domänen på statussidan och kontrollerar dess CNAME-post. Varje post visar sedan sin egen status, **Hittad**, **Fel värde**, **Inte hittad än** eller **Kunde inte kontrollera**, och under den vad OneUptime slog upp och vad som kom tillbaka, med vad som ska ändras:

- "Vi slog upp CNAME-posten för status.yourcompany.com och fick ingenting." Posten finns inte där än, eller syns inte än: en ny post kan ta en stund att dyka upp.
- "Vi slog upp CNAME-posten för status.yourcompany.com och fick other.example.net, men förväntade oneuptime.yourcompany.com." Posten pekar någon annanstans: ändra dess värde.
- "Vi slog upp CNAME-posten för status.yourcompany.com och fick ingenting, men namnet svarar med adressen 203.0.113.10." Namnet har en A-post, eller så proxar eller plattar dess DNS-leverantör ut det (det gör Cloudflares orangea moln), vilket döljer CNAME-posten för alla: ersätt A-posten, eller ställ in namnet på endast DNS.

OneUptime följer hela CNAME-kedjan, så en post som pekar på ett av dina egna namn, som i sin tur pekar på din installations post, räknas. Det gör även ett namn vars förfrågningar når OneUptime, även när dess DNS-leverantör döljer CNAME-posten.

Så snart CNAME-posten har hittats säger dialogrutan "Din CNAME-post är verifierad." och vad som händer med certifikatet sedan. Det kostnadsfria certifikatet beställs i det ögonblicket. Om förfrågningar till adressen fortfarande inte når OneUptime, till exempel för att en proxy framför en egenhostad server inte skickar vidare adressen, säger dialogrutan det: certifikatet kan inte utfärdas förrän de gör det.

OneUptime kontrollerar CNAME-posten för varje overifierad domän och verifierar din så snart den är aktiv, oavsett om du kommer tillbaka eller inte: var 15:e minut den första timmen efter att domänen har lagts till, varje timme det första dygnet, dagligen de första 30 dagarna och varje vecka därefter. Om du redigerar domänen, eller om **Kontrollera nu** inte hittar någon post, börjar det om. Tills en domän är verifierad och dess certifikat är på plats har dess rad åtgärden **DNS-inställning**, som öppnar samma dialogruta. På en verifierad domän vars certifikatbeställning fortsätter att misslyckas, eller vars certifikat har gått ut, beställer **Kontrollera nu** där på nytt och visar varför den senaste beställningen misslyckades. Den beställer högst en gång per domän var 15:e minut; däremellan fortsätter OneUptime att försöka på egen hand.

### SSL-certifikat

Varje anpassad domän får ett kostnadsfritt certifikat från Let's Encrypt, som utfärdas och förnyas automatiskt. Det finns ingenting att klicka på:

- **Kontrollera nu** beställer certifikatet i samma ögonblick som posten hittas. Dialogrutan säger sedan att certifikatet vanligtvis är aktivt inom 15 minuter.
- När en schemalagd kontroll verifierar en domän beställer den domänens certifikat i samma kontroll.
- Förnyelse sker automatiskt, i god tid innan certifikatet går ut. Om din DNS inte svarar en stund medan ett certifikat förnyas fortsätter certifikatet att serveras och förnyas vid ett senare försök. En misslyckad DNS-kontroll tar aldrig bort ett certifikat som fortfarande är giltigt.

Ett nytt certifikat serveras inom 15 minuter efter att det har utfärdats, eftersom certifikaten så ofta skrivs ut till de servrar som svarar för din domän. Kolumnen Status säger _vanligtvis_ inom 15 minuter: när många domäner väntar samtidigt behandlas de några i taget.

Varje OneUptime-certifikat beställs från ett delat Let's Encrypt-konto, och Let's Encrypt begränsar hur många nya beställningar ett konto får göra på kort tid och hur ofta en beställning för samma domän får misslyckas. OneUptime håller alla sina beställningar (nya domäner, **Kontrollera nu**, nyutfärdanden och förnyelser) inom de gränserna tillsammans, och förnyelser går alltid först, så att en våg av nya domäner aldrig håller upp de förnyelser som håller befintliga domäner online.

Om en beställning misslyckas säger domänens kolumn Status det, med orsaken på raden under, och **Kontrollera nu** i **DNS-inställning** visar det också. OneUptime fortsätter att försöka på egen hand och väntar lite längre efter varje misslyckande i rad, så att en domän vars beställning fortsätter att misslyckas inte förbrukar de beställningar som alla andra domäner behöver. De vanliga orsakerna är en CAA-post på din domän som inte tillåter `letsencrypt.org` och, på en egenhostad installation, en server som Let's Encrypt inte når på port 80; på en egenhostad installation finns detaljerna i workerns loggar. När du har åtgärdat orsaken klickar du på **Kontrollera nu** för att beställa på nytt direkt. Den gör högst en beställning per domän var 15:e minut; ett klick däremellan visar hur den senaste beställningen gick.

Om du har laddat upp ett eget certifikat under **Fler fält** serverar OneUptime det i stället, inom 15 minuter efter att du sparade. Ladda upp dess ersättare innan det går ut, genom att redigera domänen.

När en domän snart slutar öppnas över HTTPS av en orsak som bara ditt projekt kan åtgärda får Projektägarna ett e-postmeddelande som anger domänen, varför, datumet då den slutar fungera och dess sida **Anpassade domäner**, och projektets Inställningarnas hälsa säger det högst upp. Det gäller ett gratis certifikat som inte har kunnat förnyas på ett dygn med mindre än tre veckor kvar, en CNAME-post som inte längre pekar på OneUptime medan certifikatet fortfarande serveras, eller ett certifikat som du laddade upp som går ut inom 30 dagar, och igen inom 7. Varje sak meddelas en gång, i högst ett e-postmeddelande om dagen. En självhostad server skickar inget sådant e-postmeddelande med `CUSTOM_DOMAIN_CERTIFICATE_EMAILS=false` (`letsEncrypt.customDomainCertificateEmails: false` i Helm-diagrammet).

En självhostad installation utfärdar gratis certifikat när den har en Let's Encrypt-kontonyckel. Med `PROVISION_SSL=true` (`ssl.provision` i Helm-diagrammet) skapar OneUptime en och behåller den. Bakom en egen proxy gör `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt` (`letsEncrypt.enabled: true` i Helm-diagrammet) samma sak: anpassade domäner måste då nå själva servern på portarna 80 och 443. `LETS_ENCRYPT_ACCOUNT_KEY` (`letsEncrypt.accountKey` i Helm-diagrammet) anger i stället en egen nyckel. Utan något av detta utfärdar den inga gratis certifikat. Där är en domän i drift så snart dess CNAME-post är verifierad, och dess Status-kolumn säger det: leverera dess HTTPS via din egen proxy eller lastbalanserare, eller ladda upp ett certifikat under **Fler fält**.

### Utfärda ett certifikat på nytt

Automatisk förnyelse täcker det vanliga fallet, men ibland vill du ha ett helt nytt certifikat direkt: en privat nyckel som du helst inte vill behålla, ett certifikat som din egen skanner inte gillar, eller en domän som har ändrats någon annanstans. Så snart ett kostnadsfritt certifikat har beställts för en domän visar dess rad åtgärden **Reissue SSL**.

Dess dialogruta, **Reissue SSL Certificate for this Status Page**, ber Let's Encrypt om ett nytt certifikat för domänen och ersätter det som serveras med det. Din statussida förblir online med det befintliga certifikatet under tiden, och det nya certifikatet serveras inom 15 minuter. Klicka på **Reissue SSL Certificate** för att beställa det.

> [!NOTE]
> En domän kan bara utfärdas på nytt en gång per 24 timmar. Let's Encrypt begränsar hur ofta samma domän kan utfärdas, och varje OneUptime-certifikat beställs från ett delat konto, inklusive de automatiska förnyelser som håller alla andras sidor online. Inom det fönstret säger dialogrutan hur lång tid som återstår i stället för att beställa. Om ett certifikat för domänen beställs i det ögonblicket, eller om installationens Let's Encrypt-beställningar är slut för tillfället, säger dialogrutan det, ingenting beställs och trycket räknas inte som ditt nyutfärdande.

Åtgärden visas inte på en domän som använder ett certifikat som du har laddat upp: det finns inget Let's Encrypt-certifikat att utfärda på nytt, så ladda i stället upp ett nytt genom att redigera domänen. Den visas inte heller innan domänens första certifikat har beställts, vilket sker av sig självt så snart dess CNAME-post är verifierad.

Samma knapp, med samma gräns på 24 timmar, finns på instrumentpanelernas anpassade domäner under **Instrumentpaneler → din instrumentpanel → Offentlig länk → Anpassade domäner**, som fungerar på samma sätt som statussidornas anpassade domäner: se [Delning & offentliga instrumentpaneler](/docs/dashboards/sharing#anpassade-domäner).

### Läsa domänens kolumn Status

Kolumnen **Status** säger hur långt varje domän har kommit på vägen mot HTTPS, i ett av tio lägen. När en beställning misslyckades står orsaken på raden under.

| Vad kolumnen Status säger | Vad det betyder |
| --------------------------- | ------------- |
| Väntar på DNS: lägg till CNAME-posten. | CNAME-posten har inte hittats än. Öppna **DNS-inställning** för att se posten, lägg till den hos din DNS-leverantör och klicka sedan på **Kontrollera nu** eller vänta på nästa schemalagda kontroll. |
| Utfärdar ett gratis certifikat, vanligtvis inom 15 minuter. | Posten är verifierad, och certifikatet beställs eller skrivs ut. Du behöver inte göra något. |
| Kunde inte utfärda ett gratis certifikat ännu. Vi fortsätter att försöka. | Posten är verifierad, men beställningen av dess certifikat misslyckades, av orsaken på raden under. Åtgärda orsaken, öppna sedan **DNS-inställning** och klicka på **Kontrollera nu** för att beställa på nytt direkt. |
| Certifikatet har gått ut. Vi fortsätter att försöka förnya det. | Domänens certifikat har gått ut eftersom förnyelserna misslyckades. Öppna **DNS-inställning** och klicka på **Kontrollera nu** för att förnya det direkt och se varför. |
| Certifikat utfärdat, förnyas automatiskt. | Klart. Domänen serverar sitt certifikat över HTTPS, och OneUptime förnyar det. |
| Certifikat utfärdat, men förnyelsen misslyckades. Vi fortsätter att försöka. | Domänen serverar fortfarande ett giltigt certifikat, men dess senaste förnyelse misslyckades, av orsaken på raden under. OneUptime försöker igen i god tid innan certifikatet går ut. |
| Använder ditt uppladdade certifikat. | Posten är verifierad, och domänen serveras med det certifikat som du laddade upp. |
| Det uppladdade certifikatet går snart ut. Ladda upp ett förnyat. | Certifikatet som du laddade upp går ut inom 30 dagar, på datumet på raden under. Redigera domänen och klistra in dess förnyade certifikat före dess. Projektets sida Inställningarnas hälsa säger det också. |
| Det uppladdade certifikatet har gått ut. Ladda upp ett förnyat. | Certifikatet som du laddade upp gick ut på datumet på raden under, så webbläsare avvisar domänen. Redigera domänen och klistra in dess förnyade certifikat. |
| Verifierad. Använder din egen proxys HTTPS. | På en egeninstallation utan Let's Encrypt-kontonyckel är posten verifierad och domänen i drift. Dess HTTPS sköter din egen proxy, om du inte laddar upp ett certifikat. |

:::details En domän blir kvar på "Väntar på DNS" långt efter att jag lade till posten
Öppna **DNS-inställning** och klicka på **Kontrollera nu**: under posten står vad OneUptime slog upp och vad som kom tillbaka. Kontrollera att postens namn är den fullständiga domänen, som `status.yourcompany.com`, och att dess värde matchar din installations CNAME-post. Om det står att namnet svarar med en adress har namnet en A-post eller proxas av sin DNS-leverantör: ersätt A-posten, eller ställ in namnet på endast DNS. På en rotdomän använder du en ALIAS-, ANAME- eller flattened CNAME-post.
:::

:::details Kolumnen Status säger att den inte kunde utfärda ett gratis certifikat
Status-kolumnen anger Let's Encrypts egen orsak och vad du kan göra åt den: ofta en CAA-post på din domän som utesluter `letsencrypt.org`, eller, på en egenhostad installation, en server som inte svarar på port 80. Åtgärda orsaken och klicka sedan på **Kontrollera nu** i **DNS-inställning** för att beställa på nytt.
:::

### Vem som kan kontrollera och utfärda på nytt

**Kontrollera nu**, beställning av en domäns certifikat och **Reissue SSL** ändrar domänen, så de kräver behörighet att redigera den: **Edit Status Page Domain**, eller en roll som innehåller den (Projektägare, Projektadministratör, Projektmedlem, Statussidadministratör eller Statussidmedlem).

Den som bara kan läsa domänen, som en Tittare eller en Statussidtittare, ser fortfarande kolumnen **Status** och posten som ska läggas till i **DNS-inställning**. För dem är **Kontrollera nu** och **Reissue SSL** låsta och säger vilken behörighet som krävs. OneUptime fortsätter i vilket fall som helst att kontrollera varje domän och beställa dess certifikat på egen hand.

Detsamma gäller API-nycklar. En nyckel som bara kan läsa statussidedomäner kan inte anropa `verify-cname`, `check-dns`, `order-ssl` eller `reissue-ssl` på `/status-page-domain`. Ge den **Read Status Page Domain** och **Edit Status Page Domain** om den behöver det. När posten inte hittas avvisar `verify-cname` anropet med vad den slog upp och vad som kom tillbaka, med samma ord som **DNS-inställning** visar; `check-dns` svarar för varje post den slog upp i båda fallen.

## Powered by OneUptime

Raden "Powered by OneUptime" är inte en varumärkesinställning. Den har ett eget kort, **Powered by OneUptime**, hopfällt under **Fler inställningar** under kortet **Vad din statussida visar** under **Statussidor → din sida → Avancerad → Inställningar** (`{id}/settings`): **Visa "Powered By OneUptime"-varumärke**, på som standard. Stäng av det för att dölja raden; det sparas direkt. På OneUptime Cloud kräver det planen **Scale** att dölja den. Självhostat ingår det i Enterprise Edition att dölja den: i Community Edition visar alla statussidor raden.

## Nästa steg

:::cards
- [Statussidor – Översikt](/docs/status-pages/index): Vad sidan visar och vem som kan se den.
- [Statussidans resurser och grupper](/docs/status-pages/resources-and-groups): Välj vad besökarna faktiskt ser på sidan.
- [Prenumeranter och meddelanden](/docs/status-pages/subscribers): E-postmeddelandena som bär din logotyp och länkar till din domän.
- [Offentligt API](/docs/status-pages/public-api): Läs sidan som JSON, även på din egen domän.
:::
