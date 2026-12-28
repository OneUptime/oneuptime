# CrowdSec

Ontvang de waarschuwingen van [CrowdSec](https://www.crowdsec.net/) in de beveiligingsgebeurtenissen van OneUptime zodra CrowdSec ze genereert, blokkeer de adressen op de blokkeerlijst van je project met CrowdSec, en vergelijk je gebeurtenissen met de adressen die CrowdSec bant. De eigen meldingsplug-in van CrowdSec stuurt elke waarschuwing naar een CrowdSec-verbinding, die zaken opent uit de detecties van CrowdSec. Zodra je blokkeren aanzet, bant OneUptime elk adres en elk netwerk dat je blokkeert via de Local API van CrowdSec, geeft het een challenge met een captcha waar je bouncers er een kunnen tonen, en elke bouncer die de Local API leest, past dat toe. Bant CrowdSec zelf een van je eigen adressen, dan meldt OneUptime dat meteen. Een feed met dreigingsinformatie leest de beslissingen van CrowdSec zoals een bouncer dat doet, zodat ook een aanmelding of een VPN-sessie vanaf een adres dat CrowdSec elders heeft gebannen een overeenkomst oplevert.

:::cards
- [De verbinding instellen](#de-verbinding-instellen): Een verbinding, en de melding die de waarschuwingen van CrowdSec ernaartoe stuurt.
- [Wat er wordt ontvangen](#wat-er-wordt-ontvangen): Hoe elke CrowdSec-waarschuwing een beveiligingsgebeurtenis wordt.
- [Adressen blokkeren met CrowdSec](#adressen-blokkeren-met-crowdsec): Ban de adressen en netwerken op je blokkeerlijst in CrowdSec, of geef ze een challenge met een captcha.
- [Je eigen CA, en machines met een certificaat](#een-local-api-achter-je-eigen-ca): Bereik een Local API die je eigen CA heeft ondertekend, en meld je aan met een TLS-certificaat.
- [Als CrowdSec je eigen adres bant](#als-crowdsec-een-van-je-eigen-adressen-bant): De zaak die het opent, en de oplossing.
- [De beslissingen van CrowdSec lezen](#de-beslissingen-van-crowdsec-lezen): De adressen die CrowdSec bant, de communityblokkeerlijst inbegrepen, als feed met dreigingsinformatie.
- [De blokkeerlijsten van CrowdSec lezen](#de-blokkeerlijsten-van-crowdsec-lezen): De lijsten die de CrowdSec Console levert, als feed met dreigingsinformatie.
- [Problemen oplossen](#problemen-oplossen): Wat elke fout betekent en wat je moet wijzigen.
:::

## Hoe het werkt

```mermaid title="Van een CrowdSec-waarschuwing naar een beveiligingsgebeurtenis"
flowchart TB
    crowdsec["CrowdSec geeft een<br/>waarschuwing"] --> profile["Een profiel stuurt die<br/>naar de melding<br/>oneuptime"]
    profile --> post["De http-plug-in<br/>post die naar de<br/>verbinding"]
    post --> event["Die wordt opgeslagen<br/>als Detection Finding"]
```

De Local API van CrowdSec geeft elke waarschuwing die een profiel naar een melding stuurt door aan de plug-in van die melding. De melding van de verbinding gebruikt de `http`-plug-in van CrowdSec: die post de waarschuwing, in de eigen JSON van CrowdSec, met je ingestiesleutel naar de ingestie van beveiligingsgebeurtenissen, en noemt daarbij de verbinding. OneUptime slaat haar op als een [OCSF](https://schema.ocsf.io/)-gebeurtenis Detection Finding (klasse `2004`), toetst haar aan je detectieregels, en opent een zaak uit elke eigen detectie van CrowdSec die het niveau van **Zaken openen vanaf** van de verbinding haalt. Er wordt niets gepold: een waarschuwing arriveert enkele seconden nadat CrowdSec haar genereert.

## Voordat je begint

- In OneUptime de rol Projecteigenaar, Projectbeheerder of Beveiligingsbeheerder. Beveiligingslid en Beveiligingskijker zien verbindingen, maar kunnen ze niet wijzigen.
- CrowdSec 1.5 of later, met zijn Local API en de `http`-meldingsplug-in die het meelevert. Deze pagina is geschreven op basis van CrowdSec v1.8.2.
- Uitgaand HTTPS van de host waarop de Local API van CrowdSec draait naar je OneUptime.
- Om ook adressen te blokkeren: een Local API die OneUptime kan bereiken, en een machine voor OneUptime, met een wachtwoord of een TLS-clientcertificaat (zie [Adressen blokkeren met CrowdSec](#adressen-blokkeren-met-crowdsec)).
- Om de beslissingen van CrowdSec te lezen: een Local API die OneUptime kan bereiken, en een bouncer voor OneUptime (zie [De beslissingen van CrowdSec lezen](#de-beslissingen-van-crowdsec-lezen)).

## De verbinding instellen

:::steps
### De verbinding toevoegen in OneUptime

Open **Producten → Beveiligingsgebeurtenissen → Verbindingen** (`/dashboard/{projectId}/security-events/connections`), klik op **Verbinding toevoegen**, kies **CrowdSec** en klik op **Volgende**. Om alleen waarschuwingen te ontvangen, laat je elke instelling uit de tabel hieronder leeg; om ook adressen te blokkeren, vul je ze in.

### Testen voordat je opslaat

Klik op **Deze instellingen testen** onder **Testen voor het opslaan**. Zonder ingestelde Local API zegt de test dat en benadert hij niets; met een Local API bereikt hij die, meldt hij zich aan als de machine, en slaat hij niets op. Klik daarna op **Volgende**, geef de verbinding een **Naam** in de stap **Waarschuwingen**, kies de waarde van **Zaken openen vanaf** en maak haar aan.

### De melding opslaan op de CrowdSec-host

Het aanmaken van de verbinding opent haar **Waarschuwingen verzenden**, dat je later weer opent vanuit de rij van de verbinding. Kies onder **Kies een ingestiesleutel** een sleutel en bewaar dan de melding die het toont, met je sleutel en je verbinding al ingevuld, op de host waarop de Local API van CrowdSec draait:

```yaml title="/etc/crowdsec/notifications/oneuptime.yaml"
type: http
name: oneuptime

# info or quieter: at debug, CrowdSec logs each request's headers.
log_level: info

format: |
  {{.|toJson}}

url: https://oneuptime.com/security-events/v1/ingest?connection=YOUR_CONNECTION_ID&format=crowdsec
method: POST
headers:
  Content-Type: application/json
  x-oneuptime-token: YOUR_INGESTION_TOKEN
```

### De waarschuwingen van je profielen naar deze melding sturen

Voeg in `/etc/crowdsec/profiles.yaml` `oneuptime` toe aan de `notifications` van elk profiel waarvan OneUptime de waarschuwingen moet ontvangen, en herlaad daarna CrowdSec:

```yaml title="/etc/crowdsec/profiles.yaml"
notifications:
  - oneuptime
```

```bash
sudo systemctl reload crowdsec
```

### Een testwaarschuwing sturen

```bash
sudo cscli notifications test oneuptime
```

**Waarschuwingen verzenden** zegt wanneer ze binnenkomt, en **Waarschuwingen bekijken** opent haar in de beveiligingsgebeurtenissen. Het is een gebeurtenis met ernst Informational, en ze opent geen zaak.
:::

| Instelling | Wat je invult |
| --- | --- |
| **Local API-URL** | Alleen om adressen te blokkeren: waar OneUptime de Local API van CrowdSec bereikt, zoals `https://crowdsec.example.com:8080`. Gebruik `https` overal waar de verbinding een netwerk oversteekt. |
| **Machine-ID** | Alleen om adressen te blokkeren: de machine waarmee OneUptime zich met een wachtwoord aanmeldt, toegevoegd op de CrowdSec-host met `sudo cscli machines add oneuptime --auto -f -`. Een machine die zich met een certificaat aanmeldt, heeft er geen nodig. |
| **Adressen blokkeren met CrowdSec** | Uit op een nieuwe verbinding. Aan bant hij de adressen, bereiken en netwerken op je blokkeerlijst in CrowdSec, en heeft hij de Local API-URL en een machine nodig (zie [Adressen blokkeren met CrowdSec](#adressen-blokkeren-met-crowdsec)). |
| **Challenge met een captcha** | Uit op een nieuwe verbinding. Aan is een challenge in CrowdSec een captcha-beslissing. Zet hem alleen aan als je bouncers een captcha kunnen tonen: een firewallbouncer kan dat niet en laat het adres door (zie [Challenge met een captcha](#challenge-met-een-captcha)). |
| **Machinewachtwoord** | Alleen om adressen te blokkeren: het wachtwoord dat `cscli` voor de machine toonde. Laat het leeg voor een machine die zich met een certificaat aanmeldt. Het wordt versleuteld, nooit door de API teruggegeven en nooit meer getoond. Vervang het met **Inloggegevens bijwerken** op de verbinding. |
| **CA-certificaat** | Onder **Meer velden**, optioneel: het certificaat van je eigen CA, in PEM, als die het certificaat van de Local API heeft ondertekend. OneUptime controleert het certificaat van de Local API dan daartegen (zie [Een Local API achter je eigen CA](#een-local-api-achter-je-eigen-ca)). |
| **Clientcertificaat** | Onder **Meer velden**, optioneel: voor een machine die zich met een TLS-certificaat aanmeldt in plaats van met een wachtwoord, haar certificaat in PEM. |
| **Clientsleutel** | Onder **Meer velden**, samen met het clientcertificaat: de privésleutel ervan in PEM, zonder wachtwoordzin. Versleuteld zoals het wachtwoord. |

De stap **Waarschuwingen** heeft ook een optionele **Beschrijving**, en **Ingeschakeld**, dat aan begint. Een verbinding die niet is ingeschakeld, bewaart de waarschuwingen die ze ontvangt als gebeurtenissen, en opent er geen zaak uit.

In een container komt de melding in de map die op `/etc/crowdsec/notifications/` is gekoppeld, en een herstart van de container leest haar in. Een Kubernetes-installatie noemt haar in haar Helm-waarden onder `config.notifications`, met `profiles.yaml` ernaast onder `config`.

## Wat er wordt ontvangen

Elke waarschuwing die CrowdSec stuurt, wordt één gebeurtenis Detection Finding (OCSF-klasse `2004`), met leverancier en product `CrowdSec`:

| CrowdSec-veld | OneUptime-kolom |
| --- | --- |
| `uuid`, of een hash van een waarschuwing zonder | Gebeurtenis-UID, waarop ook duplicaten worden verwijderd |
| `stop_at`, of `start_at` | Tijd van de gebeurtenis |
| `scenario` | Regel-ID, en de regelnaam: de titel van het scenario op de CrowdSec Hub, of de naam ervan |
| `source.ip`, of `source.value` van een `Ip`-waarschuwing | IP van de actor |
| `target_fqdn` of `target_host` van de waarschuwing of haar gebeurtenissen, anders de `machine` die haar gebeurtenissen noemen | Doelhost |
| `target_user`, `target_uri` | Doelgebruiker en -resource |
| De `type` van de eerste beslissing | Status: `Blocked` voor een ban, `Challenge` voor een captcha, `Logged` zonder beslissing of in simulatiemodus |
| Het gedrag van het scenario | Ernst, en de MITRE ATT&CK-tactieken en -technieken ervan |
| Al het andere, zoals `source.cn`, `source.as_name` en `events_count` | `attributes`: de velden van de waarschuwing plat gemaakt tot sleutels met punten, haar eerste 10 gebeurtenissen volledig, en de lezing van OneUptime onder `crowdsec.` |

Een CrowdSec-waarschuwing heeft geen eigen ernst, dus OneUptime leidt die af uit wat het scenario detecteert, zoals de CrowdSec Hub het labelt (`ssh:bruteforce`, `http:exploit`):

| Gedrag | Ernst |
| --- | --- |
| Een exploit, zoals een CVE of wat de AppSec-component blokkeerde, of wat een aanvaller doet eenmaal binnen | High |
| Brute force, denial of service, fraude, een onmogelijke aanmelding, of gedrag dat OneUptime niet kan plaatsen | Medium |
| Scans, sonderingen, crawls, bots, spam en wijzigingen in cloud-audits | Low |
| De eigen testscenario's van CrowdSec | Informational |

Met **Zaken openen vanaf** op **Hoog en hoger** openen de exploits van CrowdSec zaken, en blijven zijn alledaagse bans van scanners en wachtwoordraders gebeurtenissen voor je detectieregels. Alleen de eigen detecties van CrowdSec openen zaken. Een beslissing die iemand met `cscli` of in de Console van CrowdSec heeft toegevoegd, een adres op een blokkeerlijst van CrowdSec, de testwaarschuwing en de eigen bans van OneUptime die terugkomen, zijn Informational en openen er geen. Een waarschuwing die twee keer wordt gestuurd, zoals `cscli notifications reinject` doet, wordt één keer opgeslagen.

## Adressen blokkeren met CrowdSec

Zet **Adressen blokkeren met CrowdSec** aan op een verbinding, en de adressen, bereiken en netwerken op de [blokkeerlijst](/docs/telemetry/security-cases#blokkeerlijst) van je project worden gebannen in CrowdSec. Elke bouncer die de Local API leest, zoals de firewall-, nginx- en Traefik-bouncers, blokkeert een adres of een bereik waar hij draait, zoals hij de eigen bans van CrowdSec blokkeert. Blokkeringen gaan door dezelfde goedkeuringen, dezelfde limieten van automatische reactie en hetzelfde **Opheffen** als op elke andere plek waar je blokkeerlijst wordt toegepast.

De schakelaar staat uit op een nieuwe verbinding. Zo zet je hem aan:

1. Voeg op de CrowdSec-host een machine voor OneUptime toe; het commando toont het wachtwoord ervan:

   ```bash
   sudo cscli machines add oneuptime --auto -f -
   ```

2. Laat OneUptime de Local API bereiken, die op `127.0.0.1:8080` luistert tenzij anders ingesteld: zet `api.server.listen_uri` in de `config.yaml` van CrowdSec, bied haar aan via TLS of achter een `https`-proxy, en laat de adressen van OneUptime door je firewall.
3. Bewerk de verbinding, vul **Local API-URL** en **Machine-ID** in, zet het wachtwoord in **Machinewachtwoord**, zet **Adressen blokkeren met CrowdSec** aan en sla op. Een machine die zich met een TLS-certificaat aanmeldt, geeft in plaats daarvan haar **Clientcertificaat** en **Clientsleutel** op (zie [Aanmelden met een TLS-certificaat](#aanmelden-met-een-tls-certificaat)). **Verbinding testen** controleert daarna of de machine zich aanmeldt en de bans van OneUptime leest, zonder iets te wijzigen.

Hoe een ban ontstaat, en hoe hij eindigt:

- Elke blokkering is één ban-beslissing, gemaakt zoals `cscli decisions add` er een maakt, onder het scenario `oneuptime/blocklist`. CrowdSec bewaart haar als een handmatige beslissing, dus wordt ze nooit gedeeld met de Central API van CrowdSec, tenzij je handmatige beslissingen deelt. OneUptime leest en verwijdert alleen zijn eigen bans, nooit een die een persoon of CrowdSec heeft gemaakt.
- Een blokkering met een einde is een ban tot precies dat einde, en CrowdSec heft hem dan zelf op, of OneUptime het nu kan bereiken of niet. Een blokkering tot ze wordt opgeheven, is een ban van 7 dagen, die wordt verlengd zodra er 3 dagen of minder over zijn, zodat een ban die OneUptime niet meer bijhoudt binnen een week afloopt.
- **Opheffen** verwijdert de ban binnen een minuut. Een ban die in CrowdSec is verwijderd, met `cscli decisions delete` of een flush, wordt binnen een paar minuten opnieuw gemaakt zolang de blokkering duurt.
- Een adres of bereik op een van de allowlists van CrowdSec wordt nooit gebannen: de blokkering toont het daar als niet toegepast, met de naam van de allowlist, en een al gemaakte ban wordt verwijderd zodra een allowlist het adres bevat.
- De eigen adressen van je project, zoals je **Vertrouwde proxy's**, load balancers en edge-netwerken, worden nergens geblokkeerd, ook niet in CrowdSec. Bant CrowdSec er zelf een, dan meldt OneUptime dat (zie [Als CrowdSec een van je eigen adressen bant](#als-crowdsec-een-van-je-eigen-adressen-bant)).
- Een domein, een URL of een bestand wordt niet naar CrowdSec gestuurd.

Als de Local API niet bereikbaar is, verandert er niets in CrowdSec: de bans die het heeft, blijven, en lopen af wanneer ze aflopen. **Toegepast bij** in de **Blokkeerlijst** zegt wanneer CrowdSec elke blokkering voor het laatst had, en als wat het die heeft, en OneUptime probeert het na 1 minuut opnieuw en wacht daarna elke keer twee keer zo lang, tot 30 minuten. Een nieuwe blokkering wacht tot ze kan worden gemaakt.

### Challenge met een captcha

Een challenge - **Dit netwerk een challenge geven** bij Campagnes, **In plaats daarvan challenge** op een zaak, een beleid voor automatische reactie dat een challenge geeft - is een `captcha`-beslissing in CrowdSec zodra je **Challenge met een captcha** aanzet op de verbinding. Ze wordt gemaakt, teruggelezen, verlengd en opgeheven zoals een ban. Alleen sommige bouncers tonen een captcha:

| Bouncer | Wat hij met een `captcha`-beslissing doet |
| --- | --- |
| nginx, OpenResty | Toont een captcha zodra hij de sleutels van een captcha-aanbieder heeft (`CAPTCHA_PROVIDER`, `SITE_KEY`, `SECRET_KEY`). Tot dan doet hij wat zijn `FALLBACK_REMEDIATION` zegt: bannen, tenzij je dat hebt gewijzigd. |
| Traefik | Toont een captcha zodra zijn captcha-aanbieder is ingesteld (`captchaProvider`, `captchaSiteKey`, `captchaSecretKey`), en bant het adres tot dan. |
| Cloudflare Worker | Toont Cloudflare Turnstile, in elke zone waarvan de `actions` `captcha` bevatten. |
| Firewall | Niets: hij handhaaft alleen bans (`supported_decisions_types: [ban]`), en laat het adres door. |

Met de schakelaar uit wordt een challenge niet toegepast in CrowdSec, en het **Toegepast bij** ervan zegt hoe je dat verandert. De challenge van een beleid voor automatische reactie, dat terugvalt op een blokkering waar een challenge niet kan worden vastgehouden, is daar in plaats daarvan een ban.

### Netwerken op hun AS

Een heel netwerk op zijn AS, zoals **Dit netwerk een challenge geven** bij Campagnes het een challenge geeft, is in CrowdSec een beslissing met scope `AS`, met als waarde alleen het nummer (`64500` voor `AS64500`): een captcha zodra **Challenge met een captcha** aanstaat, en een ban voor een blokkering van het netwerk. Ze wordt teruggelezen, verlengd en opgeheven zoals de beslissing voor een adres. Alleen een bouncer die de Local API om AS-beslissingen vraagt, handhaaft haar, zoals de Cloudflare Worker-bouncer, die het AS van elk verzoek vergelijkt. De firewall-, nginx-, OpenResty- en Traefik-bouncers lezen alleen adressen en bereiken, en het **Toegepast bij** van de blokkering zegt dat.

## Een Local API achter je eigen CA

Als de Local API een certificaat aanbiedt dat je eigen CA heeft ondertekend (`api.server.tls.cert_file` in de `config.yaml` van CrowdSec), plak dan het certificaat van die CA in **CA-certificaat**, onder **Meer velden** in de stap **Inloggegevens**, met een **Local API-URL** die met `https` begint. OneUptime controleert het certificaat van de Local API dan alleen tegen die CA, waarbij de naam en de geldigheidsdata nog steeds worden gecontroleerd, en slaat de controle nooit over. Zonder dat certificaat wordt het certificaat van de Local API gecontroleerd tegen de CA's die OneUptime voor elk verzoek vertrouwt.

### Aanmelden met een TLS-certificaat

Een machine kan zich aanmelden met een TLS-clientcertificaat in plaats van een wachtwoord, de mTLS van CrowdSec. Geen `cscli`-opdracht voegt haar toe: de Local API maakt de machine de eerste keer dat ze zich aanmeldt, al gevalideerd, als `<the certificate's CN>@<OneUptime's address>`, wanneer:

- `api.server.tls.ca_cert_path` in `config.yaml` de CA noemt die het certificaat heeft ondertekend;
- de OU van het certificaat er een is die `api.server.tls.agents_allowed_ou` opsomt: `agent-ou`, tenzij je dat hebt gewijzigd.

Bijvoorbeeld, met het certificaat en de sleutel van je CA:

```bash
printf 'extendedKeyUsage=clientAuth\n' > client.ext
openssl req -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -keyout oneuptime.key -out oneuptime.csr -subj "/OU=agent-ou/CN=oneuptime"
openssl x509 -req -in oneuptime.csr -CA ca.crt -CAkey ca.key -CAcreateserial -days 365 -extfile client.ext -out oneuptime.crt
```

Plak `oneuptime.crt` in **Clientcertificaat** en `oneuptime.key` in **Clientsleutel**, laat **Machine-ID** en **Machinewachtwoord** leeg en sla op. OneUptime bewaart beide zoals het een wachtwoord bewaart: versleuteld, nooit door de API teruggegeven. Een sleutel achter een wachtwoordzin wordt geweigerd: sla hem op zonder, met `openssl pkey -in oneuptime.key -out oneuptime-plain.key`. **Verbinding testen** noemt de machine waarmee de Local API OneUptime heeft aangemeld.

## Als CrowdSec een van je eigen adressen bant

OneUptime blokkeert nooit een adres dat je project als zijn eigen vertrouwt - zijn **Vertrouwde proxy's**, load balancers, edge-netwerken, sondes en de adressen die zijn records noemen -, niet in CrowdSec en nergens anders. CrowdSec neemt echter zijn eigen beslissingen: een scenario dat afgaat op verkeer dat je eigen proxy doorstuurt, kan het adres van de proxy bannen, en elke bouncer sluit dan iedereen erachter af.

Als een waarschuwing die CrowdSec stuurt een beslissing over een van die adressen bevat - van CrowdSec zelf, van een persoon of van een lijst -, meldt OneUptime dat meteen:

- de beveiligingsgebeurtenis van de waarschuwing begint ermee, zoals in `CrowdSec banned your own address 203.0.113.10.`, en zegt wat het adres is; de attributen `oneuptime.crowdsec.own_address` ervan noemen het;
- er wordt een eigen zaak geopend, High, wat **Zaken openen vanaf** van de verbinding ook zegt, en een latere ban van het adres komt erbij zolang ze open is. Een verbinding die niet is ingeschakeld, opent er geen;
- je Beveiligingsbeheerders, of je Projecteigenaren als die er niet zijn, krijgen een e-mail met een link naar de zaak.

Een privéadres telt alleen waar een van je records het noemt, zoals een bereik van vertrouwde proxy's: de eigen `crowdsecurity/whitelists` van CrowdSec houdt privébereiken standaard buiten. Wat een adres beschermt, wordt alleen genoemd waar iedereen die de zaak leest het mag zien, dus de naam van een host of een cloudresource wordt weggelaten.

Het **Responsplan** van de zaak bevat de oplossing:

1. **Ban van CrowdSec opheffen** beëindigt via de verbinding elke beslissing die voor het adres van kracht is, wie die ook heeft genomen: één klik zolang **Adressen blokkeren met CrowdSec** aanstaat, voor Projecteigenaren, Projectbeheerders en Beveiligingsbeheerders. Anders geeft de stap de opdracht die je op de CrowdSec-host uitvoert:

   ```bash
   sudo cscli decisions delete --ip 203.0.113.10
   ```

2. Zet het adres op een allowlist op de CrowdSec-host (CrowdSec 1.6.8 of nieuwer), zodat het nooit meer wordt gebannen. Het toevoegen heft ook meteen de beslissingen van CrowdSec over het adres op:

   ```bash
   sudo cscli allowlists create oneuptime-own-addresses -d "Your own addresses, from OneUptime"
   sudo cscli allowlists add oneuptime-own-addresses 203.0.113.10 -d "Your own address, from OneUptime"
   ```

Is het adres dat van een proxy, dan heeft CrowdSec het gebannen omdat het de verzoeken van de proxy als die van de proxy zelf las: laat de webserver achter de proxy het clientadres van elk verzoek loggen (zijn `X-Forwarded-For`), zodat CrowdSec de client beoordeelt.

## De beslissingen van CrowdSec lezen

Een [feed met dreigingsinformatie](/docs/telemetry/threat-intelligence) met de bron **CrowdSec-beslissingen** leest de beslissingen die je Local API heeft, zoals een van haar bouncers ze leest, en vergelijkt de rest van je gebeurtenissen ermee: een aanmelding, een VPN-sessie of een flow vanaf een adres dat CrowdSec bant, levert een overeenkomst op, ook al heeft CrowdSec het nooit gezien. Hij leest elke beslissing, wie die ook nam: de eigen detecties van CrowdSec, de communityblokkeerlijst die alleen een Security Engine ontvangt, de Console en de blokkeerlijsten waarop die is geabonneerd, en een persoon met `cscli decisions add`.

:::steps
### Een bouncer voor OneUptime toevoegen

Voeg op de CrowdSec-host een eigen bouncer voor OneUptime toe; de opdracht toont zijn API-sleutel:

```bash
sudo cscli bouncers add oneuptime-threat-intel
```

De sleutel van een bouncer leest alleen beslissingen. Gebruik nooit de sleutel van een andere bouncer opnieuw: de Local API houdt bij waar elke bouncer in zijn beslissingen is, en twee lezers van één sleutel zouden elk missen wat naar de ander is gestuurd.

### OneUptime de Local API laten bereiken

De Local API luistert op `127.0.0.1:8080` tenzij anders ingesteld: zet `api.server.listen_uri` in de `config.yaml` van CrowdSec, bied haar aan via TLS of achter een `https`-proxy, en laat de adressen van OneUptime door je firewall. Een feed controleert het certificaat van de Local API tegen de CA's die OneUptime voor elk verzoek vertrouwt, en neemt geen eigen CA-certificaat: een Local API die je eigen CA heeft ondertekend, wordt gelezen door een verbinding (zie [Een Local API achter je eigen CA](#een-local-api-achter-je-eigen-ca)), niet door een feed.

### De feed aanmaken

Open **Producten → Beveiligingsgebeurtenissen → Detecties → Dreigingsinformatie**, klik op **Feed met dreigingsinformatie aanmaken**, kies **CrowdSec-beslissingen** en vul de **Local API-URL** in, zoals de `api_url` van een bouncer, en de **Bouncer-API-sleutel**. Een nieuwe CrowdSec-feed wordt elke 5 minuten gelezen.
:::

Hoe de feed beslissingen leest:

- Via de beslissingenstroom, `GET /v1/decisions/stream`, zoals een bouncer: elke geldende beslissing bij zijn eerste ophaalronde en eens per dag (`startup=true`), en daartussen wat er sinds de laatste ophaalronde is veranderd. Hij vraagt om elke beslissing (`dedup=false`), over adressen en bereiken, en om geen enkele van OneUptime zelf (`scenarios_not_containing=oneuptime/`).
- Elke beslissing is een indicator, met haar scenario als naam, zolang de beslissing duurt: hij matcht niet meer zodra de beslissing afloopt, opgehaald of niet. Een beslissing die met `cscli decisions delete` is verwijderd, matcht vanaf de volgende ophaalronde niet meer.
- Een beslissing over een bereik, zoals de blokkeerlijsten van de Console die maken, wordt gematcht door elk adres daarin. Een beslissing in simulatie, die CrowdSec nergens toepast, wordt niet gelezen.
- De eigen bans van OneUptime, gemaakt onder het scenario `oneuptime/blocklist` wanneer [Adressen blokkeren met CrowdSec](#adressen-blokkeren-met-crowdsec) aanstaat, worden nooit als indicatoren teruggelezen, zodat een blokkering nooit terugkomt als dreigingsinformatie die haar opnieuw blokkeert.
- Mislukt een ophaalronde, dan heeft de Local API de bouncer misschien al verder gezet, dus leest de volgende ophaalronde elke beslissing opnieuw. Dat doet ook de eerste ophaalronde na een nieuwe **Local API-URL** of **Bouncer-API-sleutel**.

De beslissingen zijn van CrowdSec: je mag wat je Security Engine ontvangt in je eigen tools gebruiken, maar nooit doorgeven. De indicatoren van een feed worden alleen vergeleken met de gebeurtenissen van zijn eigen project, en nooit gedeeld met een ander project.

## De blokkeerlijsten van CrowdSec lezen

De CrowdSec Console levert de blokkeerlijsten waarop je organisatie is geabonneerd als een Raw IP List-integratie: één adres per regel, achter een gebruikersnaam en wachtwoord. Een [feed met dreigingsinformatie](/docs/telemetry/threat-intelligence) leest ze, en vergelijkt je gebeurtenissen ermee:

1. Maak in de CrowdSec Console een Raw IP List-integratie aan. IP-aggregatie mag aan blijven: een bereik dat ze maakt, zoals `198.51.100.0/24`, wordt gematcht door elk adres daarin. Kopieer het endpoint, de gebruikersnaam en het wachtwoord ervan.
2. Open in OneUptime **Producten → Beveiligingsgebeurtenissen → Detecties → Dreigingsinformatie**, klik op **Feed met dreigingsinformatie aanmaken** en kies **Lijst van indicatoren**.
3. Plak het endpoint als **Lijst-URL**, kies **Gebruikersnaam en wachtwoord** onder **Aanmelden** en plak beide. Op het Community-abonnement van CrowdSec, dat één download per dag toestaat, zet je **Opvraaginterval (minuten)** op `1440`.

De lijsten zijn van CrowdSec: je mag ze in je eigen tools gebruiken, maar niet doorgeven. OneUptime biedt geen eigen lijst aan.

## Verbinding testen

**Verbinding testen** op de rij van een verbinding, en **Deze instellingen testen** in het formulier, draaien in het API-proces, niet in een achtergrondworker. Ze voeren deze controles uit, in volgorde:

| Controle | Wat ze controleert |
| --- | --- |
| **Configuratie** | De instellingen zijn allemaal leeg, of noemen een Local API en één machine - haar ID en wachtwoord, of haar clientcertificaat en sleutel - en zijn goed gevormd: elk certificaat in PEM, de clientsleutel die van het certificaat zelf, en gebruikt via `https`. Er wordt niets benaderd als dit mislukt. |
| **Reach CrowdSec's Local API** | `GET /health` antwoordt, en via `https` is haar certificaat geldig: ondertekend door je **CA-certificaat** als je er een hebt opgegeven. Zonder ingestelde Local API zegt de controle dat de verbinding alleen waarschuwingen ontvangt, en de volgende drie draaien niet. |
| **Sign in to the Local API** | `POST /v1/watchers/login` accepteert de machine en haar wachtwoord, of haar clientcertificaat, en noemt de machine waarmee ze is aangemeld. |
| **Read CrowdSec's allowlists** | `GET /v1/allowlists` antwoordt, en hoeveel adressen en bereiken ze bevatten. Een Local API ouder dan 1.6.8, die er geen heeft, slaagt. |
| **Block with CrowdSec** | Alleen met **Adressen blokkeren met CrowdSec** aan: de machine kan de beslissingen van OneUptime teruglezen, en hoeveel er van kracht zijn. De controle wijzigt niets. |
| **Background workers**, **Security event storage** | De kant van OneUptime zelf: een proces neemt de jobs van de Worker-wachtrij af, die je blokkeringen in CrowdSec zetten, en de opslag van beveiligingsgebeurtenissen, waar de waarschuwingen van CrowdSec terechtkomen, antwoordt. |
| **Alerts received** | Voor een opgeslagen verbinding: wanneer de laatste waarschuwing binnenkwam. Nog geen levert een waarschuwing op, met uitleg hoe je een testwaarschuwing stuurt. |

Een test bant of verwijdert nooit iets. **Rapport kopiëren** kopieert de controlelijst als JSON, zonder het wachtwoord of tokens.

## Problemen oplossen

De **Gezondheid** van de verbinding toont **Wacht op waarschuwingen** tot de eerste waarschuwing binnenkomt, daarna **Ontvangt waarschuwingen**, hoe lang de volgende ook duurt; **Zaken gepauzeerd** betekent dat de verbinding niet is ingeschakeld. CrowdSec schrijft wat de plug-in antwoordde naar zijn eigen log, `/var/log/crowdsec.log`, als `HTTP server returned non 200 status code`.

:::details Er komt geen waarschuwing binnen
- Voer `sudo cscli notifications list` uit: `oneuptime` moet in de lijst staan, en actief zijn in een profiel. Een melding die geen profiel noemt, stuurt niets.
- `401`: de ingestiesleutel in `x-oneuptime-token` ontbreekt, is onjuist of verlopen, en `422`: hij staat uit. Kies een sleutel in **Waarschuwingen verzenden**, en kopieer de melding opnieuw.
- `400`: het adres noemt geen CrowdSec-verbinding van dit project. Kopieer het adres uit **Waarschuwingen verzenden** van de verbinding: het eindigt op de ID van de verbinding.
- Helemaal niets in het log: de CrowdSec-host kan je OneUptime niet bereiken. Controleer het uitgaande HTTPS ervan, en de proxy ervan.
:::

:::details Verbinding testen mislukt bij Reach CrowdSec's Local API
`CrowdSec Local API health check could not be completed` betekent dat niets antwoordde: de Local API luistert standaard op `127.0.0.1`, dus OneUptime kan haar pas bereiken als `api.server.listen_uri` en je firewall dat toelaten. Een waarschuwing dat ze via `http` antwoordt, betekent dat het wachtwoord van de machine onversleuteld over het netwerk gaat: bied de Local API aan via TLS, of zet er een `https`-proxy voor.
:::

:::details Verbinding testen mislukt bij Sign in to the Local API
`CrowdSec Local API login failed (HTTP 401)` eindigt met wat je moet doen: controleer de machine-ID en het wachtwoord met `sudo cscli machines list`, valideer een machine die nog niet is gevalideerd met `sudo cscli machines validate oneuptime`, of voeg een machine toe die zich met een wachtwoord aanmeldt. Sla een nieuw wachtwoord op met **Inloggegevens bijwerken**.

Met een clientcertificaat zegt de fout wat de Local API verwachtte: een OU die `api.server.tls.agents_allowed_ou` opsomt, een certificaat dat de CA in `api.server.tls.ca_cert_path` heeft ondertekend, of geen machine die zich met een wachtwoord onder dezelfde naam aanmeldt. Maak het certificaat opnieuw zoals in [Aanmelden met een TLS-certificaat](#aanmelden-met-een-tls-certificaat), of wijzig de `config.yaml` van de Local API.
:::

:::details Een certificaat wordt geweigerd
`The Local API's certificate is signed by a CA OneUptime does not trust`: plak het certificaat van de CA die `api.server.tls.cert_file` heeft ondertekend in **CA-certificaat**. Bevat de verbinding er al een, dan is het niet dat van die CA: plak het juiste. Een certificaat dat is verlopen, nog niet geldig is of niet voor de naam in de **Local API-URL** geldt, wordt als zodanig genoemd: vernieuw het, controleer beide klokken, of bereik de Local API via een naam die het certificaat vermeldt. OneUptime slaat de controle nooit over.

`The Local API refused the client certificate`: onderteken het met de CA in `api.server.tls.ca_cert_path`, of maak een nieuw zodra het is verlopen of ingetrokken. Een sleutel achter een wachtwoordzin, of een die niet bij het certificaat hoort, wordt geweigerd voordat er iets wordt benaderd.
:::

:::details Een blokkering wordt niet toegepast in CrowdSec
Beweeg de muis over het **Toegepast bij** ervan: het noemt een allowlist die het adres bevat, een challenge die CrowdSec niet toepast zolang **Challenge met een captcha** uitstaat, of de fout van de Local API. Een blokkering die CrowdSec heeft, zegt als wat het die heeft en welke bouncers haar niet handhaven: een captcha wordt niet getoond door de firewallbouncer, en een netwerk op zijn AS wordt alleen gehandhaafd door een bouncer die AS-beslissingen leest. Zolang de Local API niet bereikbaar is, blijft OneUptime het proberen, en de bans die CrowdSec al heeft, blijven van kracht.
:::

:::details De Laatste fout van een feed met CrowdSec-beslissingen zegt dat de Local API de bouncer-API-sleutel weigerde
`HTTP 403: {"message":"access forbidden"}`: de Local API kent geen bouncer met die sleutel. Controleer hem met `sudo cscli bouncers list`, voeg er een toe met `sudo cscli bouncers add oneuptime-threat-intel`, en sla zijn sleutel op met **Inloggegevens bijwerken** van de feed. `could not be reached` betekent dat OneUptime de **Local API-URL** niet kan bereiken: zie [De beslissingen van CrowdSec lezen](#de-beslissingen-van-crowdsec-lezen).
:::

:::details CrowdSec stuurt zijn waarschuwingen, maar er wordt er geen opgeslagen
OneUptime slaat wat CrowdSec stuurt op binnen het verzoek dat het brengt, of er nu achtergrondworkers draaien of niet: er wordt later niets opgeslagen. Wanneer een waarschuwing niet kan worden opgeslagen, antwoordt OneUptime `503` met `Retry-After`, en toont **Verbinding testen** een mislukte controle **Security event storage**. Controleer op een zelf gehoste installatie of ClickHouse draait en of de app het kan bereiken.
:::

## Volgende stappen

:::cards
- [Beveiligingsgebeurtenissen](/docs/telemetry/security-events): Zoeken, correleren en waarschuwen op wat CrowdSec stuurt.
- [Beveiligingszaken](/docs/telemetry/security-cases): Werk de zaken af die de detecties van CrowdSec openen, en blokkeer vanuit die zaken.
- [Dreigingsinformatie](/docs/telemetry/threat-intelligence): Vergelijk je gebeurtenissen met de beslissingen en blokkeerlijsten van CrowdSec.
- [Overzicht van integraties](/docs/integrations/index): De andere tools die je kunt koppelen.
:::
