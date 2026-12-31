# Gereedheid en rapporten

Gereedheid beantwoordt een vraag voordat een incident dat doet: als er nu iets afging, zou dan iedereen die je bereikbaarheidsbeleid oproept echt worden bereikt? De pagina toont elke responder in het project, zegt wie gereed is en wie niet, en laat je mensen eraan herinneren hun instellingen af te ronden. Het rapport **Bereikbaarheidstijd gebruiker** toont daarna hoe lang elke persoon dienst had.

:::cards
- [Hoe een status wordt bepaald](#hoe-een-status-wordt-bepaald): Gereed, Moet worden ingesteld of Onbereikbaar, en waarom.
- [De pagina Gereedheid](#de-pagina-gereedheid): Elke responder in het project, in één lijst.
- [Mensen herinneren hun instellingen af te ronden](#mensen-herinneren-hun-instellingen-af-te-ronden): Een e-mail die zegt wat er ontbreekt.
- [De standaardreeks toepassen](#de-standaardreeks-toepassen): De standaardreeks van het project, voor de mensen die je kiest.
- [Bereikbaarheidstijd gebruiker](#bereikbaarheidstijd-gebruiker): Hoe lang elke persoon dienst had.
:::

## Hoe een status wordt bepaald

```mermaid title="Hoe de status van een responder wordt bepaald"
flowchart TB
    who["Iemand die een beleid<br/>kan oproepen"] --> member{"Lid van<br/>het project?"}
    member -->|"Nee"| unreachable["Onbereikbaar"]
    member -->|"Ja"| usable{"Geverifieerde methode<br/>op een actief kanaal?"}
    usable -->|"Nee"| unreachable
    usable -->|"Ja"| delivered{"Zijn de laatste oproepen<br/>afgeleverd?"}
    delivered -->|"Op geen enkele methode"| unreachable
    delivered -->|"Op één methode niet"| setup
    delivered -->|"Ja"| rules{"Een werkende regel<br/>voor elke ernst?"}
    rules -->|"Nee"| setup["Moet worden ingesteld"]
    rules -->|"Ja"| ready["Gereed"]
```

Een responder is iedereen die een bereikbaarheidsbeleid kan oproepen: een persoon die in een escalatieregel staat, een lid van een team dat een regel oproept, iemand in een laag van een rooster dat een regel oproept, en de vervanger in een gebruikersoverschrijving die nog niet voorbij is. Een rooster dat geen beleid oproept, voegt niemand toe.

| Status | Wat die betekent |
| --- | --- |
| **Gereed** | De persoon heeft een geverifieerde methode op een kanaal dat het project heeft aangezet, en een werkende regel voor elke ernst, op elk tabblad van de eigen pagina "Hoe ik bereikbaar ben". |
| **Moet worden ingesteld** | De persoon is bereikbaar, maar voor sommige ernstniveaus is er geen werkende regel, of de laatste oproepen naar een van de methoden van de persoon zijn niet afgeleverd. De rij telt de gaten, of zegt **Niet afgeleverd**. |
| **Onbereikbaar** | Niets bereikt de persoon: geen geverifieerde methode, elke geverifieerde methode staat op een kanaal dat het project heeft uitgezet of de laatste oproepen ernaar zijn niet afgeleverd, of de persoon is geen lid van het project. |

Een gat is een ernst zonder regel, op het tabblad voor incidenten, incidentepisodes, waarschuwingen of waarschuwingsepisodes. Een ernst is ook een gat zolang geen van zijn regels de persoon kan oproepen: elke regel gaat via een kanaal dat uit staat, of naar een apparaat dat geen meldingen meer ontvangt. **Dekking** op de rij van de persoon noemt dan het kanaal en zegt wie het kan aanzetten. Zo'n regel naast een regel die werkt, is geen gat. Een regel die een ernst bewust uitzet, is geen gat. Een oproep die op een gat stuit, bereikt de persoon toch via de geverifieerde methoden, tenzij het project die terugval heeft uitgezet: zie [Als geen regel past](/docs/notifications/index#als-geen-regel-past).

Gereedheid kijkt ook naar wat er is geworden van de laatste oproepen naar elk sms- en WhatsApp-nummer. Zijn de laatste 3 in de afgelopen 30 dagen allemaal mislukt om een reden die bij het nummer ligt, zoals Twilio-fout 30003 (de telefoon staat uit of is buiten bereik), 30005 (het nummer is onbekend) of 21610 (de persoon antwoordde STOP), dan telt dat nummer niet meer als een manier om de persoon te bereiken. **Dekking** op de rij markeert het als **Niet afgeleverd** en zegt waarom, met de foutcode. Er worden nog steeds oproepen naar verstuurd, en de volgende die wordt afgeleverd, laat het weer meetellen. Een mislukking die niet bij het nummer ligt, zoals een fout van je Twilio-account, telt niet mee. Telefoonoproepen en pushmeldingen worden niet zo beoordeeld.

E-mailadressen worden op dezelfde manier beoordeeld, aan de hand van de e-mails die als bounce terugkwamen. Zijn de laatste 3 die in de afgelopen 30 dagen naar een adres zijn verstuurd allemaal als bounce teruggekomen om een reden die bij het adres ligt, zoals SMTP-fout 550 5.1.1 (de mailbox bestaat niet) of 550 5.2.1 (de mailbox is uitgeschakeld), dan telt dat adres niet meer als een manier om de persoon te bereiken, en markeert **Dekking** het als **Niet afgeleverd**, met de foutcode. Er worden nog steeds oproepen naar verstuurd, en de volgende die niet als bounce terugkomt, laat het weer meetellen. Een bounce om een andere reden, zoals een e-mail die als spam is geweigerd, telt niet mee. Alleen de eigen maildienst van de server meldt bounces, zodra hij daarvoor is ingesteld: zie [Bounces en spamklachten lezen](/docs/emails/email-providers#bounces-en-spamklachten-lezen). Over een e-mail die is verstuurd via de eigen SMTP-server van een project komt nooit een melding, dus die telt als afgeleverd.

Als het project iedereen met dienst om een telefoonmethode vraagt, onder **Telefoon voor mensen met dienst**, krijgt een responder zonder geverifieerd nummer voor sms, telefoongesprekken of WhatsApp ook de markering **Geen telefoonmethode**, wat de status ook is, en Inrichtingsstatus noemt hem. Niemand wordt buitengesloten: een oproep bereikt hem nog steeds via de methoden die hij heeft.

Waar een zelfgehoste server al oproepen stuurt naar een nummer voor sms of telefoongesprekken dat een beheerder heeft toegevoegd, voordat het is geverifieerd, telt Gereedheid dat nummer als een geverifieerde methode, en **Standaardreeks toepassen** ook: zie [Telefoonnummers van teamleden verifiëren](/docs/self-hosted/twilio-integration#5-telefoonnummers-van-teamleden-verifiëren).

## De pagina Gereedheid

Open **Bereikbaarheid → Gereedheid**. De kaart **Paraatheid van diensten** toont iedereen die een bereikbaarheidsbeleid in het project kan bereiken, met de mensen die eerst iets nodig hebben bovenaan. Iedereen in het project kan de pagina openen.

Boven de lijst tellen de tegels **Ontvangers**, **Gereed**, **Moet worden ingesteld** en **Onbereikbaar**. Klik op **Gereed**, **Moet worden ingesteld** of **Onbereikbaar** om alleen die responders te tonen, en klik er nog eens op om iedereen te tonen.

| Kolom | Wat die toont |
| --- | --- |
| **Ontvanger** | De persoon, met het e-mailadres. |
| **Status** | **Gereed**, **Onbereikbaar**, hoeveel gaten de persoon heeft, of **Niet afgeleverd**. |
| **Kanalen** | Een segment per kanaal: gevuld voor een geverifieerde methode, hol voor een die nog niet is geverifieerd. |
| **Dekking** | Voor hoeveel ernstniveaus er een regel is, op elk tabblad, van allemaal. |
| **Bereikt via** | Hoe het beleid de persoon bereikt: elk team dat de persoon via een escalatieregel oproept, met zijn naam, of **Direct**, **Rooster** of **Overschrijving**. |

**Dekking** in een rij toont de meldingsmethoden van de persoon, waarom die deze status heeft, en een raster van elke ernst met of zonder regel. De trechter filtert de lijst op **Ontvanger**, **Status**, **Team** of **Bereikt via**. Het antwoord kan een minuut oud zijn: **Vernieuwen** bepaalt het opnieuw.

## Mensen herinneren hun instellingen af te ronden

Alleen de persoon zelf kan de eigen meldingsmethoden en regels toevoegen en verifiëren, dus de oplossing is het die persoon te vragen.

:::steps
1. Vink op de pagina Gereedheid de responders aan die je wilt herinneren. Een responder die gereed is, wordt alleen herinnerd als hij de markering **Geen telefoonmethode** heeft: er is verder niets om hem aan te herinneren.
2. Klik op **Herinnering voor instellingen sturen**. De bevestiging noemt iedereen die zo een e-mail krijgt.
3. Bevestig. Elke persoon krijgt één e-mail die zegt wat er in de eigen instellingen ontbreekt, met een link naar de pagina die het oplost.
:::

Een banner zegt daarna hoeveel herinneringen zijn verstuurd, overgeslagen of mislukt, en waarom, voor elke herinnering die niet is verstuurd. Niemand wordt vaker dan één keer per 24 uur herinnerd, en één ronde herinnert hoogstens 250 mensen. Herinneringen versturen vraagt **Projecteigenaar**, **Projectbeheerder** of **Bereikbaarheidsbeheerder**, of **Edit On-Call Policy** in een aangepaste rol.

## De standaardreeks toepassen

Als het project een standaardreeks heeft (zie [De standaardreeks](/docs/notifications/on-call-rules#de-standaardreeks)), kun je die geven aan mensen die al eigen regels hebben.

:::steps
1. Vink op de pagina Gereedheid de responders aan.
2. Klik op **Standaardreeks toepassen**. De bevestiging toont de reeks en noemt iedereen die ze verandert.
3. Bevestig. De regels van elke persoon voor elke ernst worden vervangen door de reeks, op de methoden die die persoon heeft geverifieerd.
:::

Een manier die iemand niet heeft geverifieerd, wordt weggelaten, en die persoon houdt op die plek de eigen stappen; wie geen enkele manier van de reeks heeft geverifieerd, blijft zoals die was. Een banner zegt daarna per persoon wat is toegepast of waarom niet, per kanaal: niemands nummers of adressen worden getoond. Elke persoon van wie de regels veranderden, krijgt één e-mail, en elke wijziging staat in het auditlogboek van het project. Toepassen vraagt **Projecteigenaar** of **Projectbeheerder**, of **Edit User Notification Rules** in een aangepaste rol.

## Gereedheid op andere pagina's

- Op het **Overzicht** van een beleid toont **Gereedheid van ontvangers** iedereen die dat beleid kan oproepen en aandacht nodig heeft, en **Opnieuw controleren** leest het opnieuw. Je eigen rij heeft een knop naar de pagina die het oplost; de rij van iemand anders opent een e-mail aan die persoon in je eigen mailprogramma, met de oplossing erin.
- Op de **Escalatieregels** van een beleid zegt een niveau op zijn kaart wanneer niet al zijn responders kunnen worden opgeroepen. Zie [Het escalatieoverzicht](/docs/on-call/escalation-rules#het-escalatieoverzicht).
- Open onder **Gebruikers** een lid, en dan **Gereedheid** in de sectie **Bereikbaarheid**: de status, de methoden en het dekkingsraster van die persoon.
- Voor je eigen instellingen leidt **Gebruikersinstellingen → Instellingschecklist** je erdoorheen. Zie [De instellingschecklist](/docs/notifications/index#de-instellingschecklist).
- Wie in een beleid staat en de eigen instellingen niet af heeft, ziet **Rond het instellen van je meldingen af** in de bel bovenaan elke pagina, die de eigen instellingschecklist opent.

## De wekelijkse e-mail over gereedheid

Eén keer per week controleert OneUptime elk project dat een bereikbaarheidsbeleid heeft. Is iemand daarin **Onbereikbaar** of **Moet worden ingesteld**, dan krijgen de Projecteigenaren één e-mail die deze mensen in groepen toont: wie helemaal niet kan worden opgeroepen, wie met gaten bereikbaar is, en wie bereikbaar is maar van wie de laatste oproepen naar één methode niet zijn afgeleverd, tot 20 namen per groep, met een link naar de pagina Gereedheid.

Een week waarin iedereen gereed is, verstuurt niets, dus de e-mail betekent altijd dat er iets moet worden opgelost. Kan iemand helemaal niet worden opgeroepen, dan begint het onderwerp met `[Action Required]`.

## Bereikbaarheidstijd gebruiker

**Bereikbaarheid → Rapporten → Bereikbaarheidstijd gebruiker** toont hoe lang elke persoon dienst had, over een periode die je kiest: om te beginnen **Afgelopen maand**.

| Kolom | Wat die toont |
| --- | --- |
| **Gebruiker** | De persoon. |
| **Tijd dat de gebruiker bereikbaar was** | De tijd dat de persoon dienst had in de periode, in uren en minuten. |

Tijd wordt vastgelegd terwijl mensen dienst krijgen en weer afgeven: vanaf het moment dat een rooster dat een regel oproept hun een beurt geeft, of dat ze direct of via een team aan een regel worden toegevoegd, tot de overdracht of tot ze worden weggehaald. Dienst via twee beleidsregels tegelijk telt één keer, en tijd die nog loopt, telt tot nu.

De **Tijdlijn van bereikbaarheidsroosters** en de agendafeeds tonen eerdere diensten zoals de rotatie vandaag is ingericht. Dit rapport wordt geschreven terwijl het gebeurt, dus gebruik het voor een eerlijke verdeling en de vergoeding van bereikbaarheidsdiensten.

> [!NOTE]
> In OneUptime Cloud heeft het rapport het abonnement **Growth** nodig, en tijd die meer dan 200 dagen geleden eindigde, wordt verwijderd. Een zelfgehoste installatie bewaart alles.

## Probleemoplossing

:::details Iemand is onbereikbaar, maar heeft een geverifieerd telefoonnummer
De methoden van die persoon staan misschien allemaal op kanalen die het project heeft uitgezet: sms, oproepen, WhatsApp en Telegram staan in een nieuw project uit. Zie [Een kanaal aanzetten voor je project](/docs/notifications/notification-methods#een-kanaal-aanzetten-voor-je-project).

Of de laatste oproepen naar het nummer zijn niet afgeleverd: **Dekking** op de rij zegt dat dan, met de foutcode. Het nummer kan van eigenaar zijn gewisseld, de telefoon kan uitstaan, of de persoon heeft STOP geantwoord. Vraag de persoon het nummer te controleren onder **Gebruikersinstellingen → Meldingsmethoden**, of een andere methode toe te voegen. De volgende oproep die erop wordt afgeleverd, laat het weer meetellen.
:::

:::details Iemand ontbreekt in de lijst
De lijst bevat alleen mensen die een bereikbaarheidsbeleid kan oproepen. Een teamlid dat de uitnodiging niet heeft geaccepteerd, iemand in een rooster dat geen beleid oproept, en een vervanger van wie de overschrijving voorbij is, staan er niet in.
:::

:::details De eigenaren krijgen de wekelijkse e-mail nooit
Die wordt alleen verstuurd in een week waarin iemand **Onbereikbaar** of **Moet worden ingesteld** is, en alleen naar de Projecteigenaren.
:::

## Volgende stappen

:::cards
- [Hoe OneUptime je bereikt](/docs/notifications/index): De methoden, regels en terugval achter elke status.
- [Meldingsmethoden](/docs/notifications/notification-methods): De manieren toevoegen en verifiëren waarop OneUptime iemand bereikt.
- [Hoe ik bereikbaar ben](/docs/notifications/on-call-rules): De gaten dichten, ernst voor ernst.
:::
