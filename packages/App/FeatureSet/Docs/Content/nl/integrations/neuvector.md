# NeuVector

Ontvang container-runtime-waarschuwingen en CVE-scanrapporten van [NeuVector](https://open-docs.neuvector.com/) (SUSE Security) in Beveiligingsgebeurtenissen van OneUptime zodra ze plaatsvinden, koppel bevindingen aan de Kubernetes-clusters en -nodes die je monitort en plaats gecompromitteerde containers in quarantaine vanuit Beveiligingsplaybooks. De JSON-webhook van NeuVector stuurt gebeurtenissen uitgaand over HTTPS naar een NeuVector-verbinding met HTTP Basic Auth, zodat er niets wordt gepold en je controller nooit inkomende internettoegang nodig heeft, tenzij je containerquarantaine inschakelt.

:::cards
- [De verbinding instellen](#de-verbinding-instellen): Maak een NeuVector-verbinding aan, configureer de JSON-webhook ervan en koppel Response Rules.
- [Wat er wordt ontvangen](#wat-er-wordt-ontvangen): Hoe dreigingen, incidenten, schendingen, CVE-rapporten en compliance-bevindingen van NeuVector worden gekoppeld aan OCSF-gebeurtenissen en Entiteitrisico.
- [Containers in quarantaine plaatsen met playbooks](#containers-in-quarantaine-plaatsen-met-playbooks): Isoleer gecompromitteerde containers en Kubernetes-pods met goedkeuring, Beschermde entiteiten en vrijgeven met één klik.
- [Problemen oplossen](#problemen-oplossen): Wat elke fout betekent en hoe je die oplost.
:::

## Hoe het werkt

```mermaid title="Van een NeuVector-gebeurtenis naar een beveiligingszaak en quarantaine"
flowchart TB
    nv["NeuVector meldt een<br/>waarschuwing of CVE"] --> rule["Response Rule activeert<br/>de oneuptime-webhook"]
    rule --> ingest["POST naar OneUptime<br/>met Basic Auth"]
    ingest --> event["Opgeslagen als OCSF,<br/>gekoppeld aan cluster"]
    event --> play["Opent een zaak of werkt<br/>Entiteitrisico bij"]
```

De Response Rules van NeuVector sturen overeenkomende beveiligingsgebeurtenissen en CVE-scanrapporten via een JSON-webhook naar het ingestie-endpoint van Beveiligingsgebeurtenissen van OneUptime (`/security-events/v1/ingest?connection=<id>&format=neuvector`). Omdat NeuVector-webhooks zich authenticeren met HTTP Basic Auth in plaats van aangepaste headers, accepteert OneUptime gebruikersnaam `oneuptime` met je server-telemetrie-ingestiesleutel als wachtwoord, zodat het geheim buiten de URL blijft.

- Runtime-dreigingen, incidenten, netwerkbeleidsschendingen en geweigerde admission control-gebeurtenissen worden opgeslagen als [OCSF](https://schema.ocsf.io/) Detection Finding-gebeurtenissen (klasse `2004`) en openen zaken vanaf het niveau **Zaken openen vanaf** van de verbinding.
- CVE-scanrapporten (`Container.Scan.Report`, `Host.Scan.Report`, `Registry.Scan.Report`, `Platform.Scan.Report`) worden opgeslagen als Vulnerability Finding-gebeurtenissen (klasse `2002`). Ze openen geen lawaaierige zaak bij elke scan; in plaats daarvan voegen ze eenmaal per rapporttype risicopunten toe aan het **Entiteitrisico** van de getroffen node, zodat CVE's met hoge ernst samen met runtime-waarschuwingen een zaak openen zodra het risico je drempel overschrijdt.
- Compliance-schendingen worden opgeslagen als Compliance Finding-gebeurtenissen (klasse `2003`) en voeden **Entiteitrisico** op dezelfde manier.
- `Container.Quarantined`- en `Container.Unquarantined`-gebeurtenissen worden opgeslagen als Informational-gebeurtenissen en openen nooit zaken, waardoor feedbacklussen worden voorkomen wanneer OneUptime een workload in quarantaine plaatst.

## Voordat je begint

- In OneUptime de rol Projecteigenaar, Projectbeheerder of Beveiligingsbeheerder. Beveiligingslid en Beveiligingskijker zien verbindingen, maar kunnen ze niet wijzigen.
- NeuVector 5.x (geschreven op basis van NeuVector v5.7.0) met toegang tot `Settings > Configuration > Webhooks` en `Policy > Response Rules`.
- Uitgaand HTTPS van de NeuVector-controller naar je OneUptime-installatie.
- Om ook containers vanuit playbooks in quarantaine te plaatsen: OneUptime dat de REST-API van de NeuVector-controller kan bereiken (meestal poort `10443`) en een NeuVector-API-sleutel (of gebruikersaccount) met machtiging om workloads te bekijken en in quarantaine te plaatsen.

## De verbinding instellen

:::steps
### De verbinding toevoegen in OneUptime

Open **Producten → Beveiligingsgebeurtenissen → Verbindingen** (`/dashboard/{projectId}/security-events/connections`), klik op **Verbinding toevoegen**, kies **NeuVector** en klik op **Volgende**. Om alleen waarschuwingen en CVE-rapporten te ontvangen, laat je elke controllerinstelling leeg; om containerquarantaine in te schakelen, vul je de controllerinstellingen hieronder in.

### Testen voordat je opslaat

Klik op **Deze instellingen testen** onder **Testen voor het opslaan**. Zonder ingestelde Controller-URL bevestigt de test de modus voor alleen push zonder uitgaande verzoeken te doen. Met een ingestelde Controller-URL controleert OneUptime de connectiviteit, TLS-verificatie, authenticatie en leestoegang tot workloads. Klik op **Volgende**, geef de verbinding een **Naam** in de stap **Waarschuwingen**, kies **Zaken openen vanaf** en sla op.

### De JSON-webhook toevoegen in NeuVector

Het opslaan van de verbinding opent **Waarschuwingen verzenden** (dat je later opnieuw kunt openen vanuit de rij van de verbinding). Kies een server-ingestiesleutel, open vervolgens in de NeuVector-console `Settings > Configuration > Webhooks`, klik op `Add`, schakel `Use Basic Auth` in en vul in:

| NeuVector-veld | Waarde |
| --- | --- |
| Name | `oneuptime` |
| Type | `JSON` |
| URL | `https://oneuptime.com/security-events/v1/ingest?connection=YOUR_CONNECTION_ID&format=neuvector` |
| Username | `oneuptime` |
| Password | Je OneUptime server-telemetrie-ingestiesleutel |

### Response Rules koppelen

Open `Policy > Response Rules` en voeg regels toe waarvan de `Actions` `webhook` bevatten die naar `oneuptime` verwijst:

- `Security Event`-regel: komt overeen met runtime-dreigingen, proces-/bestands-/rechtenincidenten en netwerkbeleidsschendingen.
- `CVE Report`-regel (optioneel): stuurt kwetsbaarheidsscanrapporten van containers, hosts, registries en platformen door.

Zodra een overeenkomende gebeurtenis afgaat, meldt **Waarschuwingen verzenden** de aankomsttijd en linkt het rechtstreeks naar **Waarschuwingen bekijken**.
:::

| Instelling | Wat je invult |
| --- | --- |
| **Controller-URL** | Alleen om containers in quarantaine te plaatsen: waar OneUptime de REST-API van de NeuVector-controller bereikt via `https` (meestal poort `10443`), zoals `https://neuvector-controller.example.com:10443`. |
| **Gebruikersnaam** | Onder **Meer velden**, optioneel: alleen wanneer je je aanmeldt met een NeuVector-gebruikersaccount in plaats van een API-sleutel. Vereist een rol die workloads in quarantaine mag plaatsen. |
| **API-sleutel** | Alleen om containers in quarantaine te plaatsen: een NeuVector-API-sleutel in het formaat `name:secret` met machtiging om workloads te bekijken en in quarantaine te plaatsen. Aanbevolen boven gebruikersnaam en wachtwoord; in rust versleuteld en nooit door de API teruggegeven. |
| **Wachtwoord** | Onder **Meer velden**, optioneel: het wachtwoord voor het NeuVector-gebruikersaccount hierboven, wanneer je geen API-sleutel gebruikt. In rust versleuteld en nooit door de API teruggegeven. |
| **CA-certificaat** | Onder **Meer velden**, optioneel: het certificaat van je cluster-CA of privé-CA in PEM-formaat wanneer die het certificaat van de controller heeft ondertekend. OneUptime verifieert het TLS-certificaat van de controller daartegen en slaat TLS-verificatie nooit over. |

## Wat er wordt ontvangen

Elke NeuVector-gebeurtenis wordt opgeslagen met leverancier en product `NeuVector` en gekoppeld aan OCSF:

| NeuVector-payload | OCSF-klasse | Opent zaken | Voedt Entiteitrisico |
| --- | --- | --- | --- |
| Dreigingen (`threat_id`, IPS/WAF/DLP) | Detection Finding (`2004`) | Vanaf **Zaken openen vanaf** | Ja |
| Runtime-incidenten (proces, rechten, bestand, tunnel, pakket) | Detection Finding (`2004`) | Vanaf **Zaken openen vanaf** | Ja |
| Netwerkbeleidsschendingen (`policy_action`) | Detection Finding (`2004`) | Vanaf **Zaken openen vanaf** | Ja |
| Admission Control (`Denied`, `Violation`) | Detection Finding (`2004`) | Vanaf **Zaken openen vanaf** | Ja |
| CVE-scanrapporten (`*.Scan.Report`) | Vulnerability Finding (`2002`) | Via drempel van Entiteitrisico | Ja (eenmaal per rapporttype) |
| Compliance-schendingen (`Compliance.*.Violation`, CIS) | Compliance Finding (`2003`) | Via drempel van Entiteitrisico | Ja (eenmaal per controletype) |
| `Container.Quarantined` / `Container.Unquarantined` | Detection Finding (`2004`, Informational) | Nooit | Nee |
| `Exposure.Report` (indien doorgestuurd via JSON-syslog) | Network Activity (`4001`, Informational) | Nooit | Nee |

Elke gebeurtenis koppelt terug naar de infrastructuur die OneUptime al monitort:

- `host_name` vult **Bronhost** en **Doelhost**, wat rechtstreeks koppelt aan **Hosts**, **Kubernetes-nodes** en **Entiteitrisico** van OneUptime.
- `cluster_name` wordt opgeslagen in observables en `k8s.cluster.name`, en koppelt aan je **Kubernetes-cluster** en elk **Incident** dat daarop van invloed is.
- Container- en pod-workloads worden toegevoegd als **Container**-entiteiten in het formaat `<namespace>/<workload_name>` (of `<workload_name>` voor losstaande containers), zodat zaken per gecompromitteerde pod worden gegroepeerd in plaats van niet-gerelateerde pods op dezelfde node samen te voegen.
- Kritieke en hoge CVE-ID's uit scanrapporten worden opgeslagen in `neuvector.cve.*`-attributen en observables, zodat je elke CVE over alle clusters heen kunt doorzoeken.

## Containers in quarantaine plaatsen met playbooks

Wanneer je NeuVector-verbinding een **Controller-URL** en geconfigureerde inloggegevens heeft, kunnen Beveiligingsplaybooks gecompromitteerde containers isoleren en vrijgeven:

- **Container in quarantaine plaatsen in NeuVector** — zoekt de **Container**-entiteit van de zaak op in NeuVector en roept `PATCH /v1/workload/{id}` aan met `{"config": {"quarantine": true}}`, waardoor al het netwerkverkeer van en naar die pod wordt geblokkeerd. Omdat het een ingrijpende actie is, wacht deze standaard op goedkeuring.
- **Container vrijgeven in NeuVector** — heft de quarantaine op (`{"config": {"quarantine": false}}`), ook beschikbaar als een **Vrijgeven**-actie met één klik om ongedaan te maken direct bij de playbook-uitvoering.

Belangrijk veiligheidsgedrag:

- **Alleen containers en pods:** de REST-API van NeuVector plaatst container- en pod-workloads in quarantaine, geen Kubernetes-workernodes of Linux-hosts. Waarschuwingen die alleen betrekking hebben op hosts worden nooit naar NeuVector-quarantaine gestuurd.
- **Pod-containerresolutie:** in Kubernetes accepteert NeuVector quarantaine alleen op de pod-container (`share_ns_with` leeg). Als een container-ID naar een onderliggende applicatiecontainer verwijst, volgt OneUptime automatisch `share_ns_with` om de pod-container in quarantaine te plaatsen.
- **Bescherming tegen dubbelzinnigheid:** als een kale containernaam zonder namespace overeenkomt met meerdere actieve pods in verschillende namespaces, weigert OneUptime te gokken en laat het de stap duidelijk mislukken in plaats van de verkeerde pod in quarantaine te plaatsen.
- **Beschermde entiteiten:** voeg kritieke namespaces of workloads toe onder **Beveiligingsgebeurtenissen → Beschermde entiteiten** met type **Container** (bijvoorbeeld `kube-system/*` of `neuvector/*`) zodat playbooks ze nooit in quarantaine plaatsen.

## Problemen oplossen

| Symptoom | Oorzaak en oplossing |
| --- | --- |
| Webhook geeft HTTP `401` terug | Controleer of `Use Basic Auth` is ingeschakeld in NeuVector met gebruikersnaam `oneuptime` en een actieve server-telemetrie-ingestiesleutel als wachtwoord. |
| Webhook geeft HTTP `400` terug | Controleer of de URL `?connection=<id>&format=neuvector` bevat zoals gekopieerd uit **Waarschuwingen verzenden**, en of `Type` van de NeuVector-webhook is ingesteld op `JSON`. |
| Controllertest mislukt met een fout over een niet-vertrouwd certificaat | NeuVector-controllers gebruiken vaak een zelfondertekend of door een cluster-CA ondertekend certificaat op poort `10443`. Plak het certificaat van de ondertekenende CA (PEM) onder **Meer velden → CA-certificaat**. |
| Quarantaine geeft HTTP `401` of `403` terug | Controleer of de **API-sleutel** het formaat `name:secret` heeft, niet is verlopen en bij een NeuVector-rol hoort die workloads mag bekijken en in quarantaine mag plaatsen. |
| Quarantaine meldt dat de workload niet in quarantaine kan worden geplaatst | Host-netwerkpods (`hostNetwork: true`) en NeuVectors eigen systeemcontainers hebben `cap_quarantine: false` in NeuVector en kunnen niet in quarantaine worden geplaatst. |

:::details NeuVector stuurt zijn waarschuwingen, maar er wordt er geen opgeslagen
OneUptime slaat wat NeuVector stuurt op binnen het verzoek dat het brengt, of er nu achtergrondworkers draaien of niet: er wordt later niets opgeslagen. Wanneer een waarschuwing niet kan worden opgeslagen, antwoordt OneUptime `503` met `Retry-After`, en toont **Verbinding testen** een mislukte controle **Security event storage**. Controleer op een zelf gehoste installatie of ClickHouse draait en of de app het kan bereiken.
:::

## Volgende stappen

:::cards
- [Beveiligingsgebeurtenissen](/docs/telemetry/security-events): Zoeken, correleren en waarschuwen op wat NeuVector stuurt.
- [Beveiligingszaken](/docs/telemetry/security-cases): Werk de zaken af die de detecties van NeuVector openen, en plaats containers vanuit playbooks in quarantaine.
- [Overzicht van integraties](/docs/integrations/index): De andere tools die je kunt koppelen.
:::
