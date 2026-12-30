# Statuspagina – bronnen en groepen

Een resource is één rij op uw statuspagina: een monitor of een monitorgroep, met een naam die uw klanten begrijpen, de huidige status en, als u wilt, de uptime en de geschiedenis. Groepen zijn secties die resources bevatten, zodat een pagina met veertig monitoren leest als "API", "Webapp" en "Datapipeline" in plaats van als één eindeloze lijst. U bouwt beide op één scherm: open een statuspagina en kies **Middelen** in het zijmenu.

> [!TIP]
> Nieuw hier? Volg eerst de handleiding: [Een statuspagina publiceren](/docs/guides/status-page).

:::cards
- [Een monitor toevoegen](#een-monitor-toevoegen): Zet een monitor op de pagina, met de naam die bezoekers lezen.
- [Groepen](#groepen): Verdeel de pagina in secties en nest ze.
- [Monitorregels](#monitoren-automatisch-toevoegen-met-monitorregels): Laat een regel elke overeenkomende monitor voor u toevoegen.
- [Monitorgroepregels](#monitorgroepen-automatisch-toevoegen-met-monitorgroepregels): Laat een regel elke overeenkomende monitorgroep voor u toevoegen.
- [Groepen importeren uit CSV](#groepen-importeren-uit-csv): Bouw in één keer een diepe hiërarchie.
:::

Bezoekers beoordelen aan de hand van deze rijen "ligt het aan mij of aan hen?", dus geef ze de namen die klanten voor uw product gebruiken: **Checkout API**, niet `prod-checkout-lb-healthcheck-us-east-1`.

## Hoe een status door de pagina omhoog werkt

Elke rij toont de huidige status van haar monitor. Elk niveau daarboven toont de slechtste status van alles eronder, waarbij de slechtste status die is met de hoogste prioriteit onder de monitorstatussen van uw project.

```mermaid title="Hoe de status van een monitor de bovenkant van de pagina bereikt"
flowchart TB
    subgraph Rows["Resourcerijen"]
        direction LR
        M["Monitor:<br/>zijn eigen status"]
        MG["Monitorgroep:<br/>de slechtste van zijn monitoren"]
    end
    Rows --> G["Groepskop:<br/>slechtste status eronder"]
    G --> P["Bovenliggende groep:<br/>slechtste status eronder"]
    Rows --> O["Banner met algemene status:<br/>slechtste status op de pagina"]
```

Een resource bepaalt meer dan de kleur van haar rij:

- **Gearchiveerde monitoren worden niet getoond.** Een gearchiveerde monitor wordt niet meer gecontroleerd, dus zijn laatste status is bevroren; de pagina laat zijn rij weg (en laat hem buiten de status van een monitorgroep) in plaats van die bevroren status te tonen alsof hij actueel is. De rij blijft bewaard, dus de monitor uit het archief halen zet hem meteen terug.
- **Een monitor met bewaking uit toont Niet bewaakt.** Niets controleert hem, dus de status die hij het laatst had, zegt nu niets: zijn rij toont **Niet bewaakt** in grijs en telt niet mee voor de groep erboven of voor de banner met de algemene status. Zijn geschiedenisbalken houden zijn geschiedenis tot het moment waarop zijn bewaking werd uitgezet en laten de tijd daarna weg: een dag waarop de bewaking uit stond toont **Niet bewaakt**, geen ontbrekende gegevens, en een dag waarop die deels uit stond zegt hoe lang. Een monitorgroep telt alleen haar monitoren met bewaking aan, en toont **Niet bewaakt** als die voor allemaal uit staat; haar balken en uptime laten van elke monitor de tijd met bewaking uit weg, en een dag waarop die voor allemaal uit stond toont ook **Niet bewaakt**. Wordt niets op de pagina bewaakt, dan zegt de banner dat. De balken en de uptime laten op dezelfde manier de tijd weg dat een met de hand gemeld incident of een onderhoudsgebeurtenis een monitor pauzeerde zonder hem in een status te zetten: zijn status was alleen wat zijn laatste controle zag, en een dag die zo'n pauze wegliet toont **Gepauzeerd door een incident** of **Gepauzeerd voor gepland onderhoud**, geen **Niet bewaakt**. Een pauze door een incident of een gebeurtenis die de monitor in een status zette, telt als die status. Zie [Bewaking terwijl een incident open is](/docs/incidents/declaring-incidents#bewaking-terwijl-een-incident-open-is) en [Wat een gebeurtenis beïnvloedt](/docs/scheduled-maintenance/index#wat-een-gebeurtenis-beïnvloedt).
- **Een monitor die nog door niets is gecontroleerd, toont Nog niet bewaakt.** Elke monitor begint in een operationele status, dus tot zijn eerste controle terugkomt, toont zijn rij **Nog niet bewaakt** in grijs in plaats van die status en telt hij niet mee voor de groep erboven of voor de banner met de algemene status. Een monitorgroep laat haar monitoren die nog door niets zijn gecontroleerd buiten haar status, en toont **Nog niet bewaakt** als geen ervan is gecontroleerd. Ook zijn geschiedenisbalken en uptime beginnen bij de eerste controle: een dag daarvoor toont geen gegevens, geen dag in bedrijf, en een resource die nog door niets is gecontroleerd, toont een streepje als uptime en telt niet mee voor de uptime van de groep erboven of voor het algemene uptimepercentage. Een status die een incident of een persoon vóór de eerste controle heeft ingesteld, wordt getoond en in de uptime geteld zoals hij is. Is nog niets op de pagina gecontroleerd, dan zegt de banner dat.
- **Resources bepalen welke incidenten de pagina toont.** Een incident verschijnt hier, en de abonnees van de pagina horen ervan, wanneer een van de monitoren van het incident een resource op de pagina is, rechtstreeks of via een monitorgroep. Zet dezelfde monitor op meerdere pagina's en zijn incidenten bereiken ze allemaal, tenzij een incident tot enkele van die pagina's is beperkt. Zie [Eén statuspagina per doelgroep](/docs/status-pages/one-status-page-per-audience).
- **Een rij van een monitorgroep staat voor elke monitor erin, ook voor abonnees.** Op een pagina die abonnees resources laat kiezen, hoort iemand die zich op een monitorgroep abonneert over incidenten, onderhoudsgebeurtenissen en aankondigingen van elke monitor in de groep, alsof die persoon die monitor had gekozen. Zie [Abonnees en aankondigingen](/docs/status-pages/subscribers#abonnees-zelf-resources-en-gebeurtenistypen-laten-kiezen).

## Het scherm Middelen

Het item heet **Middelen** in projecten waarin monitorgroepen zijn ingeschakeld, en **Monitoren** in de andere; het is hetzelfde scherm. Groepen hadden vroeger een eigen pagina, en het oude adres `/groups` opent nu dit scherm.

Het scherm is in tweeën verdeeld:

| Deel | Wat het bevat |
| ---- | ------------- |
| **Groepsnavigator** (links) | Elke groep op de pagina, als boom, met een vak **Groepen zoeken...** erboven en een telling eronder, zoals `3 groups · 12 resources`. Een lange lijst eindigt met een knop **Show N more of M**. |
| **Bovenaan de pagina** | De eerste rij van de navigator: resources zonder groep, die bezoekers als eerste zien, boven elke groep. Op een pagina zonder groepen heet het rechterdeelvenster in plaats daarvan **Alle resources**. |
| **Resourcedeelvenster** (rechts) | De resources van de geselecteerde groep. De kop ervan bevat **Groep bewerken**, de primaire knop **Monitor toevoegen** en een menu **Meer acties**. |
| Kaartkop | **Nieuwe groep**, en een menu met drie puntjes met **Groepen importeren uit CSV** en **Vernieuwen**. |

**Lege toestanden vertellen u wat u moet doen.** Een lege groep toont **Hier nog geen monitoren** met **Monitor toevoegen**, **Meerdere toevoegen** en, alleen zolang de pagina helemaal geen groepen heeft, **Een groep aanmaken**. Een zoekopdracht zonder resultaat toont **Geen resources komen overeen met uw zoekopdracht**.

## Een monitor toevoegen

:::steps
### Kiezen waar de rij komt

Selecteer in de groepsnavigator de groep waarin de resource thuishoort, of **Bovenaan de pagina** voor een rij zonder groep.

### Klikken op Monitor toevoegen

Het dialoogvenster **Add a monitor to {group}** opent. Het bestaat uit één pagina.

### De monitor kiezen

Kies hem in **Monitor** (plaatshouder **Selecteer monitor**). **Weergavenaam**, de tekst die bezoekers lezen, wordt ingevuld met de naam van de monitor en gaat mee wanneer u een andere monitor kiest, tot u zelf een naam typt. Hij wordt los van de naam van de monitor zelf opgeslagen, dus hem hier hernoemen verandert niets aan de bewaking.

### De weergaveopties instellen, als u wilt

**Meer velden** is ingeklapt. Het bevat **Beschrijving** (optionele markdown onder de rij, handig voor een zin die uitlegt wat de service echt doet; een afbeelding erin wordt aan elke bezoeker getoond) en de [weergaveopties](#weergaveopties-van-een-resource). Laat het dicht en de resource krijgt de standaardwaarden ervan.

### De resource opslaan

Klik op **Monitor toevoegen**. De rij verschijnt in de groep en op de statuspagina.
:::

In een rastergroep vraagt het dialoogvenster boven **Meer velden** ook om de rij en de kolom waarin de monitor komt; zie [Lijstindeling of rasterindeling](#lijstindeling-of-rasterindeling).

> [!TIP]
> Om meerdere controles als één rij te tonen, voegt u een [monitorgroep](/docs/monitor/monitor-groups) toe. Met de schakelaar **Monitorgroepen** aan (**Projectinstellingen** > **Basis** > **Producten**, die wordt opgeslagen zodra u hem omzet) staat onder de keuzelijst een link **Voeg in plaats daarvan een monitorgroep toe.** Klik erop en **Monitor** wordt **Monitorgroep** (**Selecteer monitorgroep**); **Voeg in plaats daarvan een monitor toe.** zet het terug.

**Resource bewerken**, het potlood bij een rij, opent op wat de rij toont: de rij van een monitorgroep op **Monitorgroep**, met de groep gekozen, en die van een monitor op **Monitor**. Met de schakelaar **Monitorgroepen** aan zegt de link onder de keuzelijst **Toon in plaats daarvan een monitor.** bij de rij van een groep en **Toon in plaats daarvan een monitorgroep.** bij die van een monitor. Hij wisselt de keuzelijst alleen in dat dialoogvenster, en opslaan richt de rij op wat u in plaats daarvan koos. **Weergavenaam** volgt de nieuwe keuze zolang hij nog de naam is van wat de rij toonde, en blijft zoals hij is als u de rij een andere naam gaf. In de lijst zegt de rij van een groep waarvan de weergavenaam die van de groep zelf is **Gelijk aan de naam van de monitorgroep**.

### Meerdere tegelijk toevoegen

**Meerdere toevoegen** (ook **Meerdere monitoren toevoegen** in het menu **Meer acties**) opent **Meerdere monitoren toevoegen**. Ook dat is één pagina: een meervoudige selectie **Monitoren**, dan dezelfde ingeklapte **Meer velden**, waarvan de weergaveopties gelden voor elke monitor die u kiest. Elke resource neemt de weergavenaam en beschrijving van zijn monitor over, en **Monitoren toevoegen** voegt ze allemaal toe. Zo vult u het snelst een nieuwe pagina.

De meervoudige selectie heeft een tabblad **Labels**: klik op een label en elke monitor met dat label wordt in één keer geselecteerd.

Monitorgroepen voegt u op dezelfde manier toe. Met de schakelaar **Monitorgroepen** aan heeft **Meer acties** ook **Meerdere monitorgroepen toevoegen**, dat **Meerdere monitorgroepen toevoegen** opent: een meervoudige selectie **Monitorgroepen**, dan dezelfde ingeklapte **Meer velden**. Elke resource neemt de weergavenaam en beschrijving van zijn monitorgroep over, en **Monitorgroepen toevoegen** voegt ze allemaal toe; een monitorgroep die al op de pagina staat, blijft zoals hij is en staat onder **Al toegevoegd**. De link onder de meervoudige selectie, **Voeg in plaats daarvan monitorgroepen toe.** of **Voeg in plaats daarvan monitoren toe.**, wisselt tussen de twee dialoogvensters en houdt de weergaveopties vast die u hebt ingesteld. In een lege groep opent **Meerdere toevoegen** met monitorgroepen wanneer **Monitor toevoegen** naar monitorgroepen is omgezet.

### Twee keer op label toevoegen is veilig

Een statuspagina toont een monitor maar één keer. Toevoegen is idempotent, dus hetzelfde label opnieuw kiezen nadat u een paar nieuwe monitoren een label hebt gegeven, voegt alleen de nieuwe toe: de monitoren die al op de pagina staan, blijven precies zoals ze zijn, met de weergavenaam en opties die u ze gaf.

De samenvatting aan het eind van het bulksgewijs toevoegen zegt dat ook: toegevoegde monitoren staan onder **Toegevoegd**, en de monitoren die er al stonden onder **Al toegevoegd**. Niets wordt als fout gemeld, en voor die monitoren wordt niets weggeschreven.

Dezelfde regel geldt overal waar een resource wordt aangemaakt. Een monitor die al op de pagina staat, toevoegen vanuit het formulier voor één monitor, of een bestaande resource er vanuit het bewerkformulier naar laten verwijzen, wordt geweigerd met *"This monitor is already added to this status page"*, ook wanneer de bestaande resource in een andere groep staat, want een bezoeker zou de monitor anders toch twee keer zien. Om een monitor in een andere groep te tonen, verwijdert u de resource die hij al heeft en voegt u hem toe waar u hem wilt hebben.

Een resource toont één monitor of één monitorgroep, nooit beide en nooit geen van beide. Een resource op het een richten maakt het ander leeg, dus een rij van een monitor naar een monitorgroep verplaatsen is één wijziging. Via de API wordt een resource die beide noemt geweigerd met *"A status page resource shows a monitor or a monitor group, not both. Send one of them."*, en een die geen van beide noemt, of een wijziging die er geen van beide zou overlaten, met *"A status page resource needs a monitor or a monitor group to show"*.

## Weergaveopties van een resource

De sectie **Meer velden** is dezelfde in het formulier voor één monitor en in het bulkvenster. Ze begint in beide ingeklapt, en ook in **Resource bewerken**, waar de ingeklapte kop laat zien wat er niet op de standaardwaarde staat. Alles hier geldt per resource: twee rijen in dezelfde groep kunnen verschillend zijn ingesteld.

| Veld | Standaard | Wat het doet |
| ----- | ------- | ------------ |
| **Tooltip** (`displayTooltip`) | Leeg | Wordt als tooltip naast de resource op uw statuspagina getoond. Gebruik het voor de reikwijdte: "Klanten in de VS en de EU". |
| **Huidige resourcestatus weergeven** (`showCurrentStatus`) | Aan | Toont de actuele status, zoals operationeel, verminderd of offline, naast de rij. |
| **Uptime % weergeven** (`showUptimePercent`) | Uit | Toont een uptimepercentage naast de resource. |
| **Selecteer uptime-precisie** (`uptimePercentPrecision`) | Eén decimaal | Verschijnt zodra **Uptime % weergeven** aan staat, en is dan verplicht. |
| **Statusgeschiedenisgrafiek weergeven** (`showStatusHistoryChart`) | Aan | Toont de dagelijkse balken van de uptimegeschiedenis van de resource. |

**Weergavenaam** (`displayName`) en **Beschrijving** (`displayDescription`) dienen ook alleen voor de weergave: ze veranderen nooit de monitor zelf.

## Uptimepercentages en geschiedenisgrafieken

**Uptime % weergeven** en **Statusgeschiedenisgrafiek weergeven** lezen allebei één instelling voor de hele pagina: hoeveel dagen ze beslaan. Dat is **Uptimegeschiedenis** op de kaart **Wat uw statuspagina toont** onder **Statuspagina's → uw pagina → Geavanceerd → Instellingen**. Die accepteert 1 tot 90 dagen en staat standaard op 90. Zet de schakelaars dus per resource aan en stel het venster één keer in voor de hele pagina.

**Precisie is een kwestie van afwegen.** **Selecteer uptime-precisie** biedt `99% (No Decimal)`, `99.9% (One Decimal)`, `99.99% (Two Decimal)` en `99.999% (Three Decimal)`. Meer decimalen ogen nauwkeurig en nodigen uit tot discussies over de derde; publiceert u een SLA van drie negens, kies dan precies dat en niet meer.

Groepen hebben hun eigen exemplaren van deze schakelaars (zie hieronder), dus een groep kan een samengevat percentage tonen terwijl de monitoren erin stil blijven, of andersom.

De kleuren van de balken in de geschiedenisgrafiek stelt u in onder **Meer instellingen** op de pagina **Weergave**, en welke monitorstatussen als "down" tellen bij **Telt als downtime**, op de kaart **Wat uw statuspagina toont** van **Instellingen**; beide worden behandeld in [Statuspagina – branding en domeinen](/docs/status-pages/branding-and-domains).

Elke balk is één dag. Wijs een balk aan of klik erop (tik erop op een telefoon, of druk op Enter met het toetsenbord) om de dag te lezen: de beschikbaarheid, hoe lang elke status duurde, de incidenten die die dag zijn gemeld en het geplande onderhoud dat erop liep, elk met een link naar de eigen pagina. Op een pagina die episoden toont maar geen incidenten, vermeldt de dag in plaats daarvan de episode waartoe elk van zijn incidenten behoort, elke episode één keer, met een link naar de pagina van de episode. Een dag met gepland onderhoud heeft boven aan de balk een blauwe band, en zolang een gebeurtenis loopt, staat bij elke resource van haar monitoren "In onderhoud" naast de naam. Onderhoud verandert niets aan de kleur van een balk of aan de beschikbaarheid, die uit de statussen van de monitor komen. Een gebeurtenis met een **Monitorstatus wijzigen naar** telt haar tijd als die status: om gepland werk als beschikbaar te laten tellen, geeft u haar een status die niet bij de statussen van **Telt als downtime** van de pagina hoort. Een gebeurtenis zonder status laat haar tijd weg uit de balken en de beschikbaarheid, zoals tijd met bewaking uit wordt weggelaten: niets controleerde de monitor, dus de status waarin hij werd achtergelaten, zegt niets over het werk. Een dag die deze tijd vult, toont **Gepauzeerd voor gepland onderhoud**, geen **Niet bewaakt**. Zie [Wat een gebeurtenis beïnvloedt](/docs/scheduled-maintenance/index#wat-een-gebeurtenis-beïnvloedt).

Elke balk is een dag in de eigen tijdzone van de lezer, dezelfde waarin de pagina alle andere tijden toont, zodat de laatste balk zijn vandaag is. De balk van een monitorgroep laat zien hoe lang de groep zelf die dag in elke status was: op elk moment heeft de groep de slechtste status van haar monitoren, zodat de statussen van een dag optellen tot de tijd waarin minstens één van haar monitoren werd gecontroleerd, en nooit tot meer dan de dag.

**Servicetijden.** De beschikbaarheid wordt de klok rond gemeten, tenzij u de pagina servicetijden geeft, zoals maandag tot en met zaterdag van 08:00 tot 20:00, in **Meer instellingen** → **Servicetijden** op dezelfde pagina **Instellingen**. Elk percentage en elke balk gaat dan alleen over die tijden, en een regel boven de resources vertelt bezoekers welke dat zijn. Elke balk is een dag in de tijdzone van de servicetijden, voor elke bezoeker dezelfde. Een dag zonder servicetijden, zoals een gesloten zondag of een feestdag, heeft een grijze balk met **Buiten de servicetijden**: niet beschikbaar en ook niet uitgevallen, en zijn incidenten blijven vermeld. Controles, incidenten, waarschuwingen en meldingen aan abonnees gaan de klok rond door. SLO's hebben eigen [servicetijden](/docs/slo/introduction#servicetijden).

## Groepen

De meeste groepen hebben alleen een naam nodig.

:::steps
### Klikken op New Group

**Nieuwe groep voor statuspagina aanmaken** opent: twee velden, daarna twee ingeklapte secties.

### De groep een naam geven

Typ de **Groepsnaam**: de sectiekop die bezoekers zien.

### Hem nesten, als hij in een andere groep thuishoort

Kies een **Bovenliggende groep**, of laat het op **Geen bovenliggende groep (hoogste niveau)**. **Een subgroep toevoegen** in de menu's van een groep vult dit voor u in.

### De groep maken

Klik op **Groep voor statuspagina aanmaken**. De groep verschijnt in de navigator, klaar voor monitoren.
:::

De twee velden zijn **Groepsnaam** (`name`) en **Bovenliggende groep** (`parentStatusPageGroupId`). De twee ingeklapte secties bevatten de rest:

- **Indeling**: de ingeklapte kop zegt **Lijst** of **Raster**. Ze bevat **Weergavemodus** en de assen van een raster (zie [Lijstindeling of rasterindeling](#lijstindeling-of-rasterindeling)), en ze klapt bij een rastergroep vanzelf open.
- **Meer velden**: de exemplaren op groepsniveau van de resource-opties:
  - **Groepsbeschrijving** (`description`): optionele markdown, onder de kop getoond. Een afbeelding erin wordt aan elke bezoeker getoond.
  - **Standaard uitvouwen op statuspagina** (`isExpandedByDefault`): standaard aan; bepaalt of de sectie voor bezoekers open of ingeklapt begint.
  - **Huidige groepsstatus weergeven** (`showCurrentStatus`): standaard aan. Toont een status naast de groepskop.
  - **Statusaggregatie** (`statusAggregation`): standaard **Slechtste status**; bepaalt hoe de groep de statussen van zijn resources samenvoegt (**Slechtste status**, **Gedeeltelijke storing**, **Offline-drempel** of **Beste status**), met **Offline-drempel (%)** (`offlineThresholdPercent`) zodra **Offline-drempel** is gekozen.
  - **Uptime % weergeven** (`showUptimePercent`): standaard uit, met **Selecteer uptime-precisie** zodra het aan staat.

Om een groep te wijzigen, gebruikt u **Groep bewerken** in de kop van het deelvenster, of **Edit group** in het rijmenu van de navigator: **Groep van statuspagina bewerken** opent, met een knop **Wijzigingen opslaan**. De kop van het deelvenster toont labels voor de instellingen die aan staan (**Raster**, **Standaard ingeklapt**, **Uptime %**), zodat u ziet hoe een groep is ingesteld zonder het formulier te openen.

### Een groep beheren

| Waar | Acties |
| ----- | ------- |
| Het rijmenu van de navigator | **Edit group**, **Omhoog**, **Omlaag**, **ID weergeven**, **Delete group** |
| Het menu **Meer acties** van het deelvenster | **Deze groep bewerken**, **Een subgroep toevoegen**, **Groep omhoog verplaatsen**, **Groep omlaag verplaatsen**, **Groeps-ID tonen**, **Vernieuwen**, **Deze groep verwijderen** |

Een groep die zonder naam is opgeslagen, verschijnt als **Groep zonder titel**, een goed teken dat u iets wilde typen.

## Groepen nesten

Groepen zijn te nesten: stel **Bovenliggende groep** in op de onderliggende groep, of gebruik **Add a sub group inside this group** in de navigator. De helptekst van het formulier beschrijft de vorm waarvoor het bedoeld is (iets als Bedrijfsonderdelen › Regio › Markt), en elk niveau toont de samengevatte status en uptime van alles eronder.

Wanneer een groep onderliggende groepen heeft, toont het resourcedeelvenster een rij labels **Subgroepen** die rechtstreeks naar elke onderliggende groep leidt, zodat u door de hiërarchie loopt zonder terug te gaan naar de navigator.

Nesten loont op grote pagina's: een hostingprovider met regio's binnen producten, of een retailer met markten binnen bedrijfsonderdelen. Op een pagina met twaalf monitoren is één plat niveau vriendelijker.

## Lijstindeling of rasterindeling

De sectie **Indeling** van het groepsformulier stelt de **Weergavemodus** (`viewMode`) van de groep in, die bepaalt hoe de groep op de statuspagina verschijnt.

| Als u… wilt | Kies |
| --------------- | ---- |
| Een eenvoudige verticale lijst van services wilt tonen, één per rij | **Lijst** (de standaard) |
| Dezelfde service in meerdere regio's of tenants als matrix wilt tonen | **Raster** |

Kies **Raster** en er verschijnen nog vier velden:

| Veld | Wat u invult |
| ----- | ------------- |
| **Label van rij-as** | De naam van de rijdimensie, plaatshouder `Service`. |
| **Waarden van rij-as** | De rijen, één voor één toegevoegd met **Add Row** (plaatshouder `e.g. Auth`). |
| **Label van kolomas** | De kolomdimensie, plaatshouder `Region`. |
| **Waarden van kolomas** | De kolommen, toegevoegd met **Add Column** (plaatshouder `e.g. US-East`). |

Elke monitor in een rastergroep staat in een cel, dus **Monitor toevoegen** en het bulkvenster vragen naast de monitor ook om de rij en de kolom, met uw eigen aslabels.

> [!IMPORTANT]
> Stel de assen in voordat u monitoren toevoegt. Een rastergroep zonder rijen of kolommen toont een melding dat er nog nergens een monitor kan staan, met een knop **Het raster instellen** die het groepsformulier op de sectie **Indeling** opent, en de knop **Monitor toevoegen** ervan verdwijnt tot u dat hebt gedaan.

## Volgorde bepalen van wat bezoekers zien

De volgorde bepaalt u zelf, niet het alfabet:

| Wat | Hoe u het herschikt |
| ---- | ----------------- |
| Resources binnen een groep | Sleep een rij. Het deelvenster zegt het: **Sleep een rij om de volgorde te wijzigen die bezoekers zien**. |
| Groepen ten opzichte van elkaar | **Omhoog** / **Omlaag** in het rijmenu van de navigator, of **Groep omhoog verplaatsen** / **Groep omlaag verplaatsen** in **Meer acties**. |
| Resources zonder groep | Die staan in **Bovenaan de pagina** en verschijnen altijd boven elke groep, dus zet daar wat iedereen als eerste controleert. |

**Twee gevallen waarin slepen uit staat.** Zoeken met het vak **Search in {group}...** zet herschikken uit (het deelvenster zegt `N of M shown · drag to reorder is off while filtering`), dus maak eerst de zoekopdracht leeg. En rastergroepen worden nooit door slepen herschikt, omdat de plaats van een monitor uit zijn rij en kolom volgt.

Zet de service waarover het meest wordt gevraagd bovenaan. Bezoekers die tijdens een storing op de pagina komen, lezen meestal niet verder dan het eerste scherm.

## Monitoren automatisch toevoegen met monitorregels

Een monitorregel voegt monitoren voor u aan de pagina toe: beschrijf de monitoren één keer, en elke overeenkomende monitor komt in de groep die u kiest. U vindt ze onder **Regels → Monitorregels**, direct onder Middelen in het zijmenu van de pagina.

:::steps
### Monitor Rules openen

Open de statuspagina, kies **Monitorregels** in de sectie **Regels** van het zijmenu (klik op de titel van de sectie als die is ingeklapt) en klik op **Monitorregel aanmaken**.

### Zeggen met welke monitoren hij overeenkomt

Voeg op **Overeenkomst** minstens één voorwaarde toe op **Monitorlabels** (een monitor met een van die labels komt overeen), **Monitornaam** of **Monitorbeschrijving**. Bij twee of meer voorwaarden kiest u of een monitor aan alle of aan één ervan moet voldoen. De twee patronen accepteren een hoofdletterongevoelige reguliere expressie (`^api-.*`) of een jokerteken `*` (`*checkout*`); `.*` komt met elke monitor overeen.

### De groep kiezen

Kies op **Groep** de groep bij **Monitoren toevoegen aan**, of laat het leeg om de monitoren bovenaan de pagina toe te voegen. De **Naam** van de regel wordt daaruit ingevuld, zoals "Monitoren toevoegen aan Website", totdat u zelf een naam typt. **Meer velden** bevat dezelfde weergaveopties als bij een resource en de **Beschrijving** van de regel; bij een regel staat **Uptime % weergeven** standaard aan.

### De regel opslaan

De regel draait meteen tegen elke monitor die al bestaat, en de lijst toont onder **Voegt monitoren toe aan** de groep waaraan hij monitoren toevoegt. Een nieuwe regel staat aan: zijn schakelaar **Ingeschakeld** staat in zijn bewerkformulier.
:::

Daarna draait een regel opnieuw voor een monitor telkens wanneer er een wordt aangemaakt of wanneer de labels, de naam of de beschrijving ervan veranderen. Een regel verwijdert alleen de resources die hij zelf heeft toegevoegd: hem uitzetten of verwijderen haalt die van de pagina, en een monitor die u met de hand hebt toegevoegd, wordt nooit aangeraakt. Een monitor die al op de pagina staat, wordt nooit twee keer toegevoegd.

## Monitorgroepen automatisch toevoegen met monitorgroepregels

Waar uw project monitorgroepen heeft ingeschakeld, doet een monitorgroepregel voor monitorgroepen wat een monitorregel voor monitoren doet: elke overeenkomende monitorgroep wordt als één rij toegevoegd aan de groep die u kiest. U vindt ze onder **Regels → Monitorgroepregels**, onder Monitorregels in het zijmenu van de pagina.

:::steps
### Monitor Group Rules openen

Open de statuspagina, kies **Monitorgroepregels** in de sectie **Regels** van het zijmenu en klik op **Monitorgroepregel aanmaken**.

### Zeggen met welke monitorgroepen hij overeenkomt

Voeg op **Overeenkomst** minstens één voorwaarde toe op **Monitorgroeplabels** (een monitorgroep met een van die labels komt overeen) of **Naam van monitorgroep**. De naam accepteert een hoofdletterongevoelige reguliere expressie (`^team-.*`) of een jokerteken `*` (`*checkout*`); `.*` komt met elke monitorgroep overeen.

### Kiezen waar de monitorgroepen komen

Kies op **Groep** de groep bij **Monitorgroepen toevoegen aan**, of laat het leeg om de monitorgroepen bovenaan de pagina toe te voegen. De **Naam** van de regel wordt daaruit ingevuld, zoals "Monitorgroepen toevoegen aan Website". **Meer velden** bevat dezelfde weergaveopties als bij een monitorregel.

### De monitorgroepregel opslaan

De regel draait meteen tegen elke monitorgroep die al bestaat. Elke rij die hij toevoegt, krijgt de naam van zijn monitorgroep.
:::

Daarna draait een regel opnieuw voor een monitorgroep telkens wanneer er een wordt aangemaakt of wanneer de labels of de naam ervan veranderen. Net als bij monitorregels verwijdert een regel alleen de rijen die hij zelf heeft toegevoegd, en een monitorgroep die al op de pagina staat, wordt nooit twee keer toegevoegd. In Terraform is de regel de resource `oneuptime_status_page_monitor_group_rule`, en een rij die hij heeft toegevoegd, noemt hem in `status_page_monitor_group_rule_id`.

## Groepen importeren uit CSV

Een diepe hiërarchie met de hand opbouwen is omslachtig. **Groepen importeren uit CSV**, in het menu met drie puntjes van de kaartkop, opent het dialoogvenster **Groepen importeren uit CSV**.

:::steps
### Het sjabloon downloaden

Klik op **CSV-sjabloon downloaden** om `status-page-groups-template.csv` te krijgen.

### Het invullen

Eén rij per groep. Alleen `name` is verplicht; de kolommen staan hieronder.

### Uploaden en een voorbeeld bekijken

Klik op **CSV-bestand kiezen**, kies uw bestand en dan **Voorbeeld van import** om te controleren wat er wordt aangemaakt voordat er iets wordt weggeschreven.

### Importeren

Voer de import uit. Een tabel **Importresultaten** toont elke rij als **Aangemaakt**, **Mislukt** of **Overgeslagen**, met de reden, zodat een foute rij nooit stilletjes verdwijnt.
:::

| Kolom | Wat het instelt |
| ------ | ------------ |
| `name` | De groepsnaam. Verplicht. |
| `parentName` | De naam van de groep waarin deze genest is. |
| `description` | De groepsbeschrijving. |
| `isExpandedByDefault` | Of de sectie voor bezoekers open begint. |
| `showCurrentStatus` | Of er een status naast de groepskop verschijnt. |
| `showUptimePercent` | Of er een uptimepercentage naast de groep verschijnt. |
| `uptimePercentPrecision` | Hoeveel decimalen dat percentage gebruikt. |
| `viewMode` | `List` of `Grid`. |
| `rowAxisLabel` | De naam van de rijdimensie, voor een rastergroep. |
| `rowAxisValues` | De rijwaarden, voor een rastergroep. |
| `columnAxisLabel` | De naam van de kolomdimensie, voor een rastergroep. |
| `columnAxisValues` | De kolomwaarden, voor een rastergroep. |
| `statusAggregation` | `Worst Status`, `Partial Outage`, `Threshold` of `Best Status`. |
| `offlineThresholdPercent` | Offline-percentage (1 tot 100), wanneer `statusAggregation` gelijk is aan `Threshold`. |

De import maakt groepen aan, geen resources: voeg daarna monitoren toe met **Monitor toevoegen**, **Meerdere toevoegen** of een monitorregel.

## Problemen oplossen

:::details "This monitor is already added to this status page"
Een pagina toont elke monitor maar één keer, ook over groepen heen. De monitor heeft al een resource, misschien in een andere groep of toegevoegd door een monitorregel. Zoek hem op in de navigator, verwijder die resource en voeg de monitor toe waar u hem wilt hebben.
:::

:::details "A status page resource needs a monitor or a monitor group to show"
De API, Terraform of een script stuurde een resource zonder monitor en zonder monitorgroep, of een wijziging die leegmaakt wat hij toont. Stuur `monitorId` of `monitorGroupId`, een van de twee. Om een resource op de andere soort te richten, stuurt u de nieuwe in dezelfde wijziging: de oude wordt leeggemaakt. Resources die voor deze regel geen van beide toonden, zijn nooit aan bezoekers getoond, en een upgrade verwijdert ze.
:::

:::details Een monitor die ik heb toegevoegd, verschijnt niet op de statuspagina
Controleer of de monitor is gearchiveerd: de rij van een gearchiveerde monitor wordt weggelaten tot u hem uit het archief haalt. Controleer ook de groep: een groep die ingeklapt begint (**Standaard uitvouwen op statuspagina** uit), verbergt zijn rijen tot een bezoeker hem opent.
:::

:::details Er is geen knop Monitor toevoegen in een rastergroep
Het raster heeft nog geen rijen of kolommen. Klik op **Het raster instellen**, voeg de aswaarden toe in de sectie **Indeling**, en **Monitor toevoegen** komt terug.
:::

:::details Ik kan geen rijen slepen
Maak het vak **Search in {group}...** leeg: herschikken staat uit zolang het deelvenster gefilterd is. Rastergroepen worden nooit door slepen herschikt.
:::

## Volgende stappen

:::cards
- [Statuspagina – branding en domeinen](/docs/status-pages/branding-and-domains): Logo, favicon, kleuren van de geschiedenisgrafiek en uw eigen domein.
- [Abonnees en aankondigingen](/docs/status-pages/subscribers): Wie het hoort wanneer deze resources veranderen.
- [Eén statuspagina per doelgroep](/docs/status-pages/one-status-page-per-audience): Dezelfde monitor op veel pagina's, en een incident dat er maar enkele bereikt.
- [Publieke API](/docs/status-pages/public-api): Lees resources, groepen en uptime als JSON.
:::
