# Hoe OneUptime je bereikt

OneUptime bereikt je op twee manieren. Het roept je op wanneer er tijdens je dienst een incident of waarschuwing afgaat, en het houdt je op de hoogte van wat van jou is: een notitie bij je incident, een monitor waarvan de status veranderde, je volgende dienst. Beide komen aan op de adressen die je bijhoudt in **Gebruikersinstellingen**, project voor project. Deze pagina legt uit hoe de onderdelen samenhangen, waar ze staan en waarmee je begint.

:::cards
- [Drie pagina's, drie vragen](#drie-paginas-drie-vragen): Methoden, bereikbaarheidsregels en meldingsinstellingen, en wat elk ervan bepaalt.
- [Waar je ze vindt](#waar-je-ze-vindt): De pagina's van de gebruikersinstellingen, sectie voor sectie.
- [Waarmee je begint](#waarmee-je-begint): De methoden, regels en instellingen die een nieuw lid krijgt.
- [Als geen regel past](#als-geen-regel-past): Hoe een oproep je toch bereikt, en wie het te horen krijgt.
- [De taal van je oproepen](#de-taal-van-je-oproepen): Oproepen in de taal die je hebt gekozen, en wat in het Engels blijft.
:::

## Hoe het werkt

```mermaid title="Twee manieren waarop OneUptime je bereikt, via dezelfde methoden"
flowchart TB
    page["Een incident of<br/>waarschuwing roept je<br/>op tijdens je dienst"] --> rules["Je bereikbaarheidsregels"]
    owned["Er gebeurt iets met<br/>een item van jou"] --> settings["Je meldingsinstellingen"]
    rules --> methods["Je geverifieerde<br/>methoden: e-mail,<br/>telefoon, push, chat"]
    settings --> methods
```

- Een bereikbaarheidsbeleid roept je op wanneer een van zijn escalatieregels jou noemt, een team waar je in zit, of een rooster waarin je dienst hebt. Je bereikbaarheidsregels bepalen dan welke van je methoden OneUptime probeert, en na hoe lang.
- Wanneer er iets gebeurt met een item van jou, of met je diensten, bepalen je meldingsinstellingen via welke kanalen het nieuws gaat.
- In beide gevallen gebruikt OneUptime alleen methoden die je hebt geverifieerd, in het project waar de oproep of het nieuws vandaan komt.

## Drie pagina's, drie vragen

| Pagina | Wat erop staat | De vraag die ze beantwoordt |
| --- | --- | --- |
| **Meldingsmethoden** | Je e-mailadressen, telefoonnummers, WhatsApp-nummers, Telegram-, Slack-, Microsoft Teams- en Mattermost-accounts, pushapparaten en webhooks | Waar kan OneUptime me bereiken? |
| **Hoe ik bereikbaar ben** | Voor elk soort oproep en elke ernst: welke methode wordt geprobeerd en na hoe lang | Hoe word ik opgeroepen als ik dienst heb? |
| **Meldingsinstellingen** | Voor elke gebeurtenis rond een item van jou of rond je diensten: welke kanalen worden gebruikt | Waarover hoor ik verder nog, en waar? |

Ze zijn met opzet gescheiden. Alle kanalen aanzetten in **Meldingsinstellingen** roept je nooit op, en een methode die je niet hebt geverifieerd wordt nooit gebruikt, wat je regels ook zeggen.

> [!IMPORTANT]
> Methoden, regels en instellingen horen bij één project. Stel ze in elk project in waarin je werkt: **Gebruikersinstellingen** toont altijd het project waarin je zit.

## Waar je ze vindt

Open **Gebruikersinstellingen**, rechts in de balk onder de bovenste balk. Het zijmenu bevat alles over hoe OneUptime je bereikt:

| Sectie | Pagina's |
| --- | --- |
| **Aan de slag** | **Begeleide onboarding**: een stapsgewijze rondleiding over hoe OneUptime je bereikt; **Instellingschecklist**: wat er nog in te stellen is, in de volgorde die telt |
| **Waarschuwingen & meldingen** | **Meldingsmethoden**, **Hoe ik bereikbaar ben**, **Meldingsinstellingen** en **E-mailvoorkeuren**, waar je bepaalt hoeveel e-mails je nieuws oplevert |
| **Oproepen en gesprekken** | **Bereikbaarheidslogboeken**: elke keer dat je in dit project werd opgeroepen, en wat er werd verzonden; **Inkomende telefoonnummers**: het nummer waarop een beleid voor inkomende gesprekken je belt |
| **Profiel en agenda** | **Agendafeed**: je diensten in je agenda-app, en herinneringen voordat ze beginnen; **Aangepaste velden**: gegevens die je project aan zijn leden vraagt |
| **Werkruimte** | **Slack**, **Microsoft Teams**, **Mattermost** en **Matrix**: je eigen account, in elke werkruimte die het project heeft gekoppeld |

**Aan de slag** en **Waarschuwingen & meldingen** zijn open; de andere secties beginnen ingeklapt, en een sectie gaat vanzelf open wanneer je op een van haar pagina's bent. **Werkruimte** verschijnt alleen als het project Slack, Microsoft Teams, Mattermost of Matrix heeft gekoppeld.

Projecteigenaren en Projectbeheerders kunnen je instellingen ook bekijken: onder **Gebruikers** openen ze jouw rij en de sectie **Bereikbaarheid** daarvan, met **Gereedheid**, **Meldingsmethoden** en **Hoe ik bereikbaar ben**. Ze kunnen daar een methode voor je toevoegen, maar de code gaat naar de methode zelf, dus alleen jij kunt hem verifiëren. Op een zelfgehoste server waarvan de beheerder het toestaat, wordt er geen code gestuurd naar een nummer voor sms of telefoongesprekken dat zij toevoegen, en kan dat nummer je al oproepen voordat je het verifieert, gemarkeerd als **Niet geverifieerd** in Hoe ik bereikbaar ben: zie [Regels van een teamgenoot](/docs/notifications/on-call-rules#regels-van-een-teamgenoot).

## Waarmee je begint

Wanneer je lid wordt van een project met een geverifieerd aanmeld-e-mailadres, stelt OneUptime je zo in dat een oproep je altijd kan bereiken:

1. Je aanmeld-e-mailadres wordt toegevoegd als geverifieerde e-mailmethode.
2. Voor elke ernst, op elk van de vier tabbladen van **Hoe ik bereikbaar ben**, stuurt een regel je een e-mail zodra je wordt opgeroepen.
3. Een reeks nieuws over wat van jou is, en over je diensten, staat aan per e-mail. Zie [Meldingsinstellingen](/docs/notifications/notification-settings#wat-er-aanstaat-voor-een-nieuw-lid).

Elke methode die je later verifieert, krijgt dezelfde regels: een regel voor elke ernst, verstuurd zodra je wordt opgeroepen. Een telefoonnummer voor sms verifiëren betekent dus dat elke oproep je ook een sms stuurt. Wil je sms alleen voor kritieke oproepen, verwijder dan de sms-regels van de andere ernstniveaus. Zie [Hoe ik bereikbaar ben](/docs/notifications/on-call-rules#de-regels-waarmee-je-begint). Als je project een standaardreeks heeft, volgen je e-mailadres en elke methode die je verifieert die in plaats daarvan: zie [De standaardreeks](/docs/notifications/on-call-rules#de-standaardreeks).

## De instellingschecklist

**Gebruikersinstellingen → Instellingschecklist** opent **Your setup checklist**: alles wat OneUptime nodig heeft om je te bereiken, in de volgorde die telt. Een stap linkt naar de pagina waar je hem uitvoert, en **Opnieuw controleren** leest alles opnieuw in.

| Sectie | Wat ze controleert |
| --- | --- |
| **So we can reach you** | Je hebt een methode, elke toegevoegde methode is geverifieerd, minstens één ervan zit op een kanaal dat het project heeft aangezet, en geen enkele is een nummer of e-mailadres waarvan de laatste oproepen niet zijn afgeleverd |
| **How you want to be paged** | Elke ernst heeft een regel, op elk van de vier tabbladen van **Hoe ik bereikbaar ben** |
| **Staying informed** | Je hoort wanneer een dienst begint, en achter elk kanaal dat je in **Meldingsinstellingen** hebt aangezet, staat een geverifieerde methode |
| **Nice to have** | Een nummer voor inkomende gesprekken, je Slack- en Microsoft Teams-accounts, een agendalink en je profielvelden |

**Staying informed** noemt push alleen voor een update die je op geen andere manier bereikt: elke update die een nieuw lid via push krijgt, komt ook per e-mail.

**Nice to have** telt niet mee in de voortgangsbalk, en een stap die alleen iemand anders kan oplossen evenmin. De regel bovenaan vat het samen:

| Kop | Wat die betekent |
| --- | --- |
| **Alles is klaar** | Oproepen bereiken je, en er hoeft niets meer te gebeuren |
| **Er moeten nog een paar dingen worden ingesteld** | Een ernst heeft geen regel, of een stap is nog niet gedaan |
| **Nog niets kan je bereiken** | Geen van je methoden is bruikbaar: geen enkele is geverifieerd, of elke geverifieerde zit op een kanaal dat dit project heeft uitgezet of is een nummer of e-mailadres waarvan de laatste oproepen niet zijn afgeleverd |
| **Je bent ingesteld en hebt nu geen dienst** | Alles is klaar voor de dag dat een beleid je noemt |

Zolang er een stap openstaat, openen de **Gebruikersinstellingen** op deze checklist, en op **Meldingsmethoden** zodra er niets wezenlijks meer openstaat. Een link naar een andere pagina van de **Gebruikersinstellingen** opent nog steeds die pagina.

Als je in een bereikbaarheidsbeleid staat en je instellingen niet af zijn, toont de bel bovenaan elke pagina **Rond het instellen van je meldingen af**, en waarom: je laatste oproepen zijn niet afgeleverd, niets kan je bereiken, een ernstniveau heeft geen regel, of je project vraagt om een telefoonmethode die je niet hebt geverifieerd. Hij opent deze checklist, of **Hoe ik bereikbaar ben** voor de telefoon. **Een week verbergen** verbergt hem in deze browser, en hij verdwijnt vanzelf zodra je instellingen af zijn.

## Als geen regel past

Een oproep kan je bereiken voor een soort en een ernst waarvoor je geen regel hebt: bijvoorbeeld een ernst die is toegevoegd nadat je lid werd. Of elk van je regels ervoor gaat via een kanaal dat uit staat, zoals sms in een project waarin sms uit staat, of noemt een methode die niet meer kan worden gebruikt, zoals een telefoon die geen meldingen meer ontvangt. OneUptime roept je toch op, via wat je hebt geverifieerd:

1. Elke gratis methode die je hebt: pushapparaten, e-mailadressen, Slack, Microsoft Teams en Mattermost. Slack en Microsoft Teams worden alleen gebruikt zolang de verbinding van het project ermee werkt.
2. Heb je die niet, dan één betaalde methode, in deze volgorde: sms, een telefoongesprek, WhatsApp, Telegram. Het is de eerste die je hebt geverifieerd, op een kanaal dat het project heeft aangezet.
3. Heb je die ook niet, dan een webhook.

Je krijgt daarover een e-mail, en de eigenaren van het bereikbaarheidsbeleid ook, of de Projecteigenaren als het beleid er geen heeft. Is er helemaal niets geverifieerd, dan kan de oproep niet worden afgeleverd, en zegt de e-mail dat. Dat zegt hij ook, en waarom, als geen van deze methoden de oproep aannam. Deze e-mails worden tegengehouden zolang er oproepen blijven komen, zodat een storm van oproepen geen storm van e-mails wordt. Hoe je de ontbrekende regel toevoegt, staat bij [Hoe ik bereikbaar ben](/docs/notifications/on-call-rules#als-een-ernst-geen-regel-heeft).

## De taal van je oproepen

Je oproepen worden in jouw taal geschreven: de taal die je kiest in het taalmenu onderaan elke pagina, of bij **Taal** in **Gebruikersprofiel**. Tot je er een kiest, zijn ze in het Engels.

| Kanaal | Taal |
| --- | --- |
| E-mail, sms, pushmeldingen en Telegram | Jouw taal |
| Je eigen berichten in Slack, Microsoft Teams en Mattermost | Jouw taal |
| Telefoongesprekken | Jouw taal, wanneer het Twilio-account dat belt met een van de stemmen van OneUptime spreekt; anders Engels. Zie [Wat een telefoongesprek zegt](/docs/notifications/on-call-rules#wat-een-telefoongesprek-zegt) |
| WhatsApp | Engels |

Wat verandert, zijn de woorden van OneUptime: onderwerpen, koppen, knoppen en zinnen, en de namen waarmee elk nieuw project begint, zoals Geïdentificeerd en Kritiek incident. Wat je team schreef, blijft zoals het geschreven is: titels, beschrijvingen, hoofdoorzaken en de namen van projecten, teams en statussen die je project zelf heeft benoemd. Een sms in een taal met een eigen schrift, zoals Russisch, Japans of Perzisch, neemt meer delen in beslag dan een in het Engels.

## Probleemoplossing

:::details Ik had dienst, maar niets bereikte me
Open **Gebruikersinstellingen → Oproepen en gesprekken → Bereikbaarheidslogboeken**. Geen rij voor het incident betekent dat het bereikbaarheidsbeleid je nooit heeft opgeroepen: controleer de escalatieregels ervan en wie er dienst had. Bij een rij met de status **Fout** zegt **Statusbericht bekijken** waarom, bijvoorbeeld een kanaal dat het project heeft uitgezet. Controleer daarna of je methoden geverifieerd zijn en of **Your setup checklist** onder **So we can reach you** niets meer openstaand heeft.
:::

:::details Ik krijg e-mails over items waar ik nooit om heb gevraagd
Je bent eigenaar van het item, direct of via een team, of het item heeft geen eigenaren en jij bent Projecteigenaar. Zet de gebeurtenis uit onder **Gebruikersinstellingen → Meldingsinstellingen**, of beperk de hoeveelheid onder **Gebruikersinstellingen → E-mailvoorkeuren**.
:::

:::details Mijn oproepen zijn in het Engels, maar het dashboard niet
Het dashboard volgt je browser tot je een taal kiest. Kies die in het taalmenu onderaan elke pagina, of bij **Taal** in **Gebruikersprofiel**. WhatsApp-berichten blijven in het Engels, en telefoongesprekken via een Twilio-account dat zijn standaardstem houdt ook.
:::

:::details Ik heb een telefoonnummer toegevoegd, maar het staat niet in mijn regels
Een nummer komt in je regels zodra het geverifieerd is. Klik op **Verifiëren** in de rij ervan en voer de code in. Heeft de kaart ervan geen knop om toe te voegen, dan heeft het project dat kanaal uitgezet. Zie [Meldingsmethoden](/docs/notifications/notification-methods#een-kanaal-aanzetten-voor-je-project).
:::

## Volgende stappen

:::cards
- [Meldingsmethoden](/docs/notifications/notification-methods): Voeg de adressen toe waarop OneUptime je mag bereiken, en verifieer ze.
- [Hoe ik bereikbaar ben](/docs/notifications/on-call-rules): Bepaal welke methode elke oproep probeert, en wanneer.
- [Meldingsinstellingen](/docs/notifications/notification-settings): Kies het nieuws waarover je hoort, en via welke kanalen.
- [Escalatieregels](/docs/on-call/escalation-rules): Hoe een bereikbaarheidsbeleid niveau voor niveau bepaalt wie wordt opgeroepen.
:::
