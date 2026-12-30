# Cloud-Kosten und Einsparungen

Ein verbundenes Cloud-Konto sagt auch, was es kostet und wie es weniger kosten könnte. OneUptime liest die Kosten jedes Tages aus der eigenen Abrechnung Ihrer Cloud und die Empfehlungen des eigenen Empfehlungsdienstes Ihrer Cloud, zeigt sie unter **Cloud → Ausgaben → Kosten** und **Cloud → Ausgaben → Einsparungen**, listet Ihre Savings Plans, Reservierungen und Rabatte für zugesicherte Nutzung unter **Cloud → Ausgaben → Zusagen** auf, sagt Ihnen unter **Cloud → Ausgaben → Budgets** Bescheid, bevor ein Monat, ein Quartal oder ein Jahr mehr kostet als sein Budget, und prognostiziert unter **Cloud → Ausgaben → Prognose** die kommenden Monate. Wenn Sie es zulassen, setzt es außerdem die Einsparungen um, die ein Eigentümer genehmigt, stoppt Nicht-Produktions-Ressourcen außerhalb der Arbeitszeit und prüft jede Änderung anhand der Rechnung.

:::cards
- [Amazon Web Services](#amazon-web-services): Cost Explorer und Cost Optimization Hub, jeweils einmal eingeschaltet.
- [Microsoft Azure](#microsoft-azure): Cost Management und Azure Advisor, mit einer weiteren Rolle.
- [Google Cloud](#google-cloud): Ihr Abrechnungsexport nach BigQuery und der Recommender.
- [Abgerechnet, amortisiert und netto](#abgerechnet-amortisiert-und-netto): Jede Kostenposition auf drei Arten, damit Zusagen und Gutschriften dort landen, wo das Geld hinging.
- [Zusagen und Verlängerungen](#zusagen-und-verlängerungen): Jede Zusage, Warnungen, bevor eine endet oder während sie zu wenig genutzt wird, und was zu verlängern oder zu kaufen ist.
- [Einsparungen umsetzen](#einsparungen-umsetzen): Eine Einsparung mit der Genehmigung ihres Eigentümers anwenden, und sie rückgängig machen.
- [Abschaltzeitpläne](#abschaltzeitpläne): Nicht-Produktions-Ressourcen nachts und am Wochenende stoppen.
- [KI-Regeln für Einsparungen](#ki-regeln-für-einsparungen): Vorschläge für Eigentümer, oder Änderungen bis zu einem Limit.
- [Budgets](#budgets): Das Budget eines Monats, eines Quartals oder eines Jahres für ein beliebiges Konto, eine Kostengruppe oder einen Dienst.
- [Prognosen](#prognosen): Was die nächsten 12 Monate voraussichtlich kosten, und wie sicher das ist.
- [Erforderliche Tags](#erforderliche-tags): Wie viel Ihrer Ausgaben die vorgeschriebenen Tags trägt, und neue Ressourcen ohne sie.
:::

## So funktioniert es

```mermaid title="Von der Abrechnung Ihrer Cloud zu den Seiten von Cloud"
flowchart TB
    bill["Abrechnung Ihrer Cloud,<br/>zweimal täglich gelesen"] --> costs["Kosten"]
    rec["Empfehlungen Ihrer Cloud,<br/>einmal täglich gelesen"] --> savings["Einsparungen"]
    costs --> budgets["Budgets, die warnen"]
    costs --> forecast["Prognosen"]
    forecast --> budgets
    costs --> overview["Übersicht von Cloud"]
    savings --> overview
```

- **Die Kosten kommen aus der eigenen Abrechnung Ihrer Cloud.** AWS Cost Explorer, Azure Cost Management und der Abrechnungsexport von Google Cloud nach BigQuery, in der Währung, in der das Konto abgerechnet wird, jeweils abgerechnet, amortisiert und netto gespeichert: siehe [Abgerechnet, amortisiert und netto](#abgerechnet-amortisiert-und-netto). Wo Ihre Cloud auch angibt, was ein Kostenposten in US-Dollar ausmachte, wird das ebenfalls gespeichert: siehe [Konten in mehreren Währungen](#konten-in-mehreren-währungen). Jeder Wert gilt für einen Tag, in UTC-Tagen, wie Ihre Cloud sie abrechnet.
- **Eine Cloud meldet die letzten ein, zwei Tage verspätet.** Jeder Lesevorgang liest die letzte Woche erneut, in den ersten Tagen eines Monats den ganzen letzten Monat, sodass sich die Kosten eines Tages festigen, während Ihre Cloud ihn abschließt. Der erste Lesevorgang einer Verbindung reicht bis zum Anfang des vorletzten Monats zurück.
- **Die Hochrechnung des Monats folgt dem Tempo der letzten Woche.** Sie ist, was der Monat bisher gekostet hat, und jeder noch kommende Tag mit dem Durchschnitt der letzten sieben vollen Tage.
- **Die Einsparungen kommen aus dem eigenen Empfehlungsdienst Ihrer Cloud.** AWS Cost Optimization Hub, Azure Advisor und der Recommender von Google Cloud: eine kleinere Größe, eine Ressource im Leerlauf, eine lohnende Zusage, jeweils mit dem, was sie im Monat einsparen würde. Eine Empfehlung, die Sie in der Konsole Ihrer Cloud umsetzen oder verwerfen, verschwindet beim nächsten Lesevorgang.

## Bevor Sie beginnen

- **Ein verbundenes Konto.** [Ein Cloud-Konto verbinden](/docs/telemetry/cloud-accounts) mit dem heutigen Einrichtungsbefehl: Er erlaubt der Verbindung, Kosten und Empfehlungen zu lesen. Eine früher erstellte Verbindung liest keins von beiden, bis Sie ihren Befehl erneut ausführen.

## Amazon Web Services

Die Verbindung liest Kosten mit `ce:GetCostAndUsage`, ihre Zusagen mit `ce:GetSavingsPlansCoverage`, `ce:GetSavingsPlansUtilization`, `ce:GetSavingsPlansUtilizationDetails`, `ce:GetReservationCoverage` und `ce:GetReservationUtilization`, die gekauften Savings Plans mit `savingsplans:DescribeSavingsPlans` und Empfehlungen mit `cost-optimization-hub:ListRecommendations` und `cost-optimization-hub:GetRecommendation`. Der Einrichtungsbefehl vergibt die Lesezugriffe von Cost Explorer als drei Familien, `ce:GetCostAndUsage*`, `ce:GetSavingsPlans*` und `ce:GetReservation*`, alles Lesezugriffe, damit der Benutzer eines Zugriffsschlüssels weiter in die 2.048 Zeichen passt, die IAM seiner Richtlinie erlaubt. Cost Explorer und Cost Optimization Hub müssen im Konto zuerst eingeschaltet werden:

:::steps
### Cost Explorer einschalten

Öffnen Sie Cost Explorer einmal in der AWS-Konsole Billing and Cost Management: AWS bereitet die Kosten des Kontos innerhalb eines Tages vor. Verbinden Sie das Verwaltungskonto der Organisation, um die Kosten jedes Mitgliedskontos zu lesen.

### Cost Optimization Hub aktivieren

Öffnen Sie Cost Optimization Hub in derselben Konsole und aktivieren Sie ihn, für die Organisation von ihrem Verwaltungskonto aus oder nur für das Konto. Seine Empfehlungen kommen innerhalb eines Tages.
:::

Cost Explorer berechnet $0.01 pro Anfrage: Ein Lesevorgang der Kosten stellt zwei oder einige mehr, eine für abgerechnet und amortisiert und eine für netto, und die Zusagen werden mit vier am Tag für ihre Abdeckung und Nutzung gelesen und mit sechs bis zwölf weiteren am Tag für die jeweils eigene. Die Savings Plans API und Cost Optimization Hub sind kostenlos.

### Kosten pro Ressource

Cost Explorer sagt auch, was jede Ressource kostet, für die letzten 14 Tage, sobald Daten auf Ressourcenebene eingeschaltet sind. Öffnen Sie in der AWS-Konsole Billing and Cost Management die Cost Management-Einstellungen und schalten Sie Daten auf Ressourcenebene in täglicher Granularität ein, für die Organisation von ihrem Verwaltungskonto aus. AWS bereitet sie innerhalb von 48 Stunden vor.

Bearbeiten Sie dann die Verbindung unter **Cloud → Verbinden** und schalten Sie unter **Weitere Felder** **Kosten pro Ressource** ein. Die Verbindung liest sie einmal am Tag mit `ce:GetCostAndUsageWithResources`: beim ersten Mal die 14 Tage, danach die letzten drei erneut, mit jeweils einigen Anfragen. Was sie liest, bleibt bei den Kosten des Kontos, nachdem Cost Explorer es vergessen hat. Eine früher erstellte Verbindung braucht ihren Einrichtungsbefehl erneut, der die Aktion hinzufügt.

## Microsoft Azure

Die App liest Kosten mit der Rolle **Cost Management Reader**, für denselben Bereich wie **Monitoring Reader**: Der Einrichtungsbefehl vergibt beide. Die Empfehlungen von Azure Advisor werden mit **Monitoring Reader** gelesen, es gibt also nichts einzuschalten. Um einer früher erstellten App die Rolle zu geben, führen Sie aus:

```bash
az role assignment create --assignee <APP_ID> --role "Cost Management Reader" --scope /subscriptions/<SUBSCRIPTION_ID>
```

Cost Management antwortet für jedes Abonnement, mit der Ressource, für die jede Kostenposition anfällt, und das Lesen kostet nichts. Wenn es für ein Abonnement nicht antworten kann, sagt die Seite **Kosten** des Kontos, warum.

Cost Management begrenzt, wie schnell die Kosten eines Mandanten gelesen werden, für alle, die sie lesen, gleich: Jede Abfrage kostet eine Abfrageverarbeitungseinheit (QPU) für jeden Monat an Daten, den sie liest, und ein Mandant hat 12 QPU alle 10 Sekunden, 60 pro Minute und 600 pro Stunde. OneUptime liest die Abonnements eines Mandanten nacheinander innerhalb von zwei Dritteln jedes Kontingents, wartet so lange, wie Cost Management es verlangt, wenn es eine Abfrage abweist, und macht beim nächsten Lesevorgang dort weiter, wo es aufgehört hat. Ein noch nicht gelesenes Abonnement zeigt **In der Warteschlange** und wann es gelesen wird; eines mit Werten behält sie in der Zwischenzeit. Ein Abonnement, das für einen Lesevorgang zu groß ist, wird einige Tage auf einmal gelesen, die neuesten zuerst, und jeder Lesevorgang macht dort weiter, wo der letzte aufgehört hat, bis jeder Tag gelesen ist. Seine amortisierten Kosten werden bei jedem Lesevorgang gelesen und seine tatsächlichen Kosten einmal am Tag, daher fragt der erste Lesevorgang eines Abonnements Cost Management zweimal und braucht doppelt so viele Abfrageeinheiten: Die ersten Werte eines großen Mandanten brauchen einige Lesevorgänge mehr.

Die Reservierungen und Sparpläne des Mandanten werden mit **Reservations Reader** und **Savings plan Reader** gelesen, die Azure auf der eigenen Ebene des Mandanten vergibt, wo nur ein globaler Administrator mit erhöhtem Zugriff sie gewähren darf. Der Einrichtungsbefehl versucht es und sagt es, wenn er es nicht darf. Um sie später als globaler Administrator mit erhöhtem Zugriff zu gewähren:

```bash
az role assignment create --assignee <APP_ID> --role "Reservations Reader" --scope /providers/Microsoft.Capacity
az role assignment create --assignee <APP_ID> --role "Savings plan Reader" --scope /providers/Microsoft.BillingBenefits
```

Ohne sie werden Kosten und Empfehlungen wie bisher gelesen, und **Cloud → Ausgaben → Zusagen** nennt die zu gewährende Rolle.

## Google Cloud

Google Cloud hat keine API für die Kosten eines Projekts: OneUptime liest sie aus dem Export Ihres Rechnungskontos nach BigQuery.

:::steps
### Ihre Abrechnung nach BigQuery exportieren

Öffnen Sie in der Google-Cloud-Konsole Billing, dann Billing export, und schalten Sie den Export der detaillierten Nutzungskosten in ein BigQuery-Dataset ein. Google schreibt ihn mit einigen Stunden Verzug, ab dem Tag, an dem Sie ihn einschalten.

### Das Dienstkonto ihn lesen lassen

Geben Sie dem Dienstkonto der Verbindung **BigQuery Data Viewer** für das Dataset des Exports. Der Einrichtungsbefehl hat ihm bereits **BigQuery Job User** gegeben, um die Abfrage in seinem eigenen Projekt auszuführen.

### Die Tabelle des Exports angeben

Bearbeiten Sie die Verbindung unter **Cloud → Verbinden** und setzen Sie unter **Weitere Felder** die **Tabelle des Abrechnungsexports** auf den vollständigen Namen der Tabelle: `<PROJECT_ID>.<DATASET>.gcp_billing_export_resource_v1_<BILLING_ACCOUNT_ID>`.
:::

Der detaillierte Export nennt die Ressource, für die jede Kostenposition anfällt; der Standardexport nennt nur Dienst und Region. BigQuery berechnet die Abfrage: die ersten 1 TiB pro Monat sind kostenlos, danach $6.25 pro TiB, und ein Monat eines Exports umfasst einige Megabyte bis einige Gigabyte. Die Empfehlungen des Recommenders zu Maschinentypen und ungenutzten Ressourcen werden mit **Compute Recommender Viewer** gelesen, den der Einrichtungsbefehl vergibt, und kosten nichts. Die Zusagen von Compute Engine werden aus Cloud Asset Inventory mit **Cloud Asset Viewer** aufgelistet, den der Einrichtungsbefehl bereits vergibt: Mehr ist nicht zu gewähren.

## Abgerechnet, amortisiert und netto

Jede Kostenposition wird auf drei Arten gespeichert, und **Cloud → Ausgaben → Kosten**, die **Kosten** eines Kontos, die Übersicht von Cloud und Budgets zeigen die, die Sie wählen:

- **Abgerechnet** ist jede Belastung am Tag, an dem Ihre Cloud sie abgerechnet hat, vor Gutschriften und Erstattungen. Ein im Voraus bezahlter Savings Plan oder eine im Voraus bezahlte Reservierung ist eine große Belastung am Tag des Kaufs, und die Nutzung, die sie abdeckt, wirkt für den Rest der Laufzeit kostenlos.
- **Amortisiert** verteilt die Gebühren jeder Zusage auf die Tage und Ressourcen, die sie abdeckt, damit das Geld dort landet, wo es ausgegeben wurde. Weiterhin vor Gutschriften und Erstattungen. Das zeigen die Seiten, sofern Sie nichts anderes wählen.
- **Netto** ist amortisiert, abzüglich Gutschriften, Erstattungen und Rabatten: der Rechnungsbetrag.

| | Abgerechnet | Amortisiert | Netto |
|---|---|---|---|
| AWS | Die unverschmolzenen Kosten (Unblended) von Cost Explorer | Die amortisierten Kosten von Cost Explorer | Die netto amortisierten Kosten von Cost Explorer, mit Gutschriften und Erstattungen |
| Azure | Die tatsächlichen Kosten von Cost Management | Die amortisierten Kosten von Cost Management | Die amortisierten Kosten: Azure zieht Gutschriften beim Abrechnungskonto ab, das die Verbindung eines Abonnements nicht liest |
| Google Cloud | Die Kosten des Exports | Die Kosten abzüglich der Gutschriften der Rabatte für zugesicherte Nutzung und der Abonnements | Die Kosten abzüglich aller Gutschriften |

Der Umschalter über den Werten ändert die Basis auf der Seite, und OneUptime merkt sich Ihre Wahl für dieses Projekt in Ihrem Browser. Die eigene Basis des Projekts, mit der die Seiten öffnen und die Budgets beobachten, steht unter **Cloud → Einstellungen → Kosteneinstellungen**. Ein Budget kann eine eigene Basis beobachten: Bearbeiten Sie es und legen Sie **Kostenbasis** fest.

Kosten, die gelesen wurden, bevor die drei gespeichert wurden, zeigen auf jeder Basis ihren abgerechneten Wert. Jede Verbindung liest ihre Kosten einmal erneut, so weit zurück wie ein erster Lesevorgang, damit sich jede Basis füllt.

## Konten in mehreren Währungen

OneUptime rechnet nie selbst einen Kostenposten um. Jeder Kostenposten wird in der Währung gespeichert, in der Ihre Cloud ihn abrechnet, und, wo Ihre Cloud angibt, was er in US-Dollar ausmachte, auch in diesen:

- AWS Cost Explorer gibt Kosten in US-Dollar an, gleich in welcher Währung die Rechnung bezahlt wird. Ein Konto in den AWS-Regionen in China wird in chinesischen Yuan abgerechnet, ohne US-Dollar.
- Azure Cost Management gibt unter einem Microsoft Customer Agreement US-Dollar neben der Abrechnungswährung an. Ein Abonnement unter einem Enterprise Agreement oder mit nutzungsbasierter Bezahlung gibt womöglich nur seine Abrechnungswährung an.
- Der Abrechnungsexport von Google Cloud gibt den Wechselkurs jedes Kostenpostens an, der ihn in US-Dollar zurückrechnet.

Werte über mehrere Konten stehen in der Währung, die die meisten von ihnen zählt. Jedes Konto zählt in der Währung, in der es abgerechnet wird, und auch in US-Dollar, wenn seine Cloud sie angibt: Konten, die alle in Euro abgerechnet werden, summieren sich in Euro, wie ihre Rechnungen, und Konten in mehreren Währungen in US-Dollar, wenn ihre Clouds genug davon angeben. Ein Hinweis sagt dann, dass in einer anderen Währung abgerechnete Kosten in US-Dollar gezeigt werden, wie ihre Cloud sie umgerechnet hat: zu den Kursen Ihrer Cloud, die etwas von denen Ihrer Rechnung abweichen können. Die eigene Seite eines Kontos zeigt seine Kosten wie abgerechnet.

Ein Konto, das in der Währung der Werte nicht gezählt werden kann, ist darunter mit seiner Währung aufgeführt. Einsparungen und Zusagen summieren sich in der Währung, in der die meisten Konten abgerechnet werden, da keine Cloud sie umrechnet. Ein Budget zählt die Konten, die in seiner Währung abgerechnet werden, und ein Budget in US-Dollar auch die, deren Cloud ihre Kosten umgerechnet hat. Ein Bericht antwortet in derselben Währung wie die Seiten und nennt die Konten, die er in US-Dollar zählt.

Kosten, die gelesen wurden, bevor ihre US-Dollar gespeichert wurden, werden einmal erneut gelesen, so weit zurück wie ein erster Lesevorgang, sodass sich die US-Dollar füllen.

## Wege, weniger auszugeben

**Cloud → Ausgaben → Einsparungen** listet jede Empfehlung auf, die größte Einsparung zuerst: was zu tun ist, bei welcher Ressource, was sich ändern würde und was sie im Monat einspart. Die Leiste darüber zählt sie zusammen, insgesamt und nach Art: eine kleinere Größe, eine Ressource im Leerlauf, eine Zusage. Eine Empfehlung verlinkt auf die Seite ihrer Ressource, wenn OneUptime die Ressource führt, und eine, die OneUptime umsetzen kann, hat **Anwenden**: siehe [Einsparungen umsetzen](#einsparungen-umsetzen).

### Größenanpassung nach den eigenen Messwerten von OneUptime

Eine Ressource, für die kein Empfehlungsdienst spricht, weil er nicht eingeschaltet ist, ihren Typ nicht abdeckt oder sie für zu neu hält, bemisst OneUptime nach den CPU- und Speichermesswerten, die ihre Verbindung in den letzten 14 Tagen erfasst hat. OneUptime bemisst EC2-Instanzen, RDS-Datenbanken und ElastiCache-Cluster auf AWS, virtuelle Maschinen, flexible PostgreSQL- und MySQL-Server und App-Service-Pläne auf Azure sowie Compute-Engine-VMs und Cloud-SQL-Instanzen auf Google Cloud:

- **Überdimensioniert**, wenn die halb so große Größe oder ein Viertel davon noch Luft hätte: Auf der kleineren Größe läge das 95. Perzentil ihrer CPU bei höchstens 60 %, ihr höchster CPU-Messwert bei höchstens 100 % und die Spitze ihres Speichers bei höchstens 70 %, wenn ihr Speicher gelesen wird.
- **Unterdimensioniert**, wenn das 95. Perzentil ihrer CPU bei 85 % oder mehr liegt oder die Spitze ihres Speichers bei 90 % oder mehr: dann die doppelt so große Größe.

Eine Ressource wird bemessen, sobald sie 6 Tage an Messwerten hat. Ihre Seite zeigt ihre **Größenanpassung** neben dem, was sie kostet, und eine überdimensionierte steht unter **Cloud → Ausgaben → Einsparungen**, mit OneUptime als Quelle. Was eine Änderung einspart, ist ihr Anteil an dem, was die Ressource in den letzten 30 Tagen gekostet hat; bekannt ist es also, sobald Ihre Cloud die Ressource namentlich abrechnet: Der detaillierte Export von Azure und Google Cloud tut das, AWS ebenfalls, sobald Kosten pro Ressource eingeschaltet ist. Burstable-Größen wie t3, die B-Serie und e2-micro werden nie bemessen.

Ihre Cloud liest den Arbeitsspeicher einer VM nur mit einem eigenen Agent in der VM: dem CloudWatch-Agent auf einer EC2-Instanz, dem Ops Agent auf einer Compute-Engine-VM und keinem für eine Azure-VM, die den freien statt den belegten Arbeitsspeicher meldet. Eine VM, auf der [der Host-Collector von OneUptime](/docs/telemetry/hosts) läuft, wird stattdessen nach dem Arbeitsspeicher bemessen, den der Host-Collector liest:

- **Die VM und der Host sind eine Maschine**, wenn Anbieter, Konto, Region und Instanz-ID übereinstimmen: die EC2-Instanz-ID, die numerische ID einer Compute-Engine-VM oder die `vmId` einer Azure-VM. Ein Hostname allein ergibt nie eine Übereinstimmung, und eine VM, die zwei Hosts beanspruchen, etwa eine geklonte Maschine, wird mit keinem verknüpft. Die Seite der VM nennt ihren Host und die Seite des Hosts seine VM, jeweils mit einem Link zur anderen.
- **Arbeitsspeicher ist der belegte Arbeitsspeicher des Hosts, ohne Cache und Puffer**, der Wert, den die Seite des Hosts im Diagramm zeigt, über dieselben 14 Tage. Ein voller Dateicache gilt nie als volle Maschine. Auch der Host braucht 6 Tage an Messwerten.
- **Wo beide den Arbeitsspeicher lesen**, wie bei einer Compute-Engine-VM mit dem Ops Agent und dem Host-Collector, zählt der mit mehr Messwerten. Die CPU ist immer der Messwert Ihrer Cloud.

Die **Größenanpassung** der VM sagt, woher ihr Arbeitsspeicher kam, ebenso ihre Zeile unter **Cloud → Ausgaben → Einsparungen**. Eine VM, die allein nach ihrer CPU bemessen wird, sagt das, mit einem Link zur Installation des Host-Collectors. Der Host-Collector stempelt die Identität seiner Cloud mit dem Schritt `resourcedetection/cloud`, den [die Konfiguration der Hosts-Anleitung](/docs/telemetry/host-otel-collector) enthält. Ein Host mit der Standardkonfiguration von OneUptime erhält den Schritt mit dem nächsten Release von OneUptime; einer mit eigener Konfiguration braucht ihn ergänzt. Kubernetes-Knoten bleiben der [Kubernetes-Kosten-Observability](/docs/telemetry/kubernetes-cost) überlassen, die die Requests dessen bemisst, was auf ihnen läuft.

### Zusagen

**Cloud → Ausgaben → Einsparungen** und die Seite **Kosten** eines Kontos zeigen, wie viel der Ausgaben der letzten 30 Tage die Zusagen jedes Kontos bezahlt haben und wie viel davon genutzt wurde, eine Zeile für jede Art:

- AWS: Savings Plans und Reserved Instances, aus Cost Explorer. Das Verwaltungskonto einer Organisation liest sie für jedes Konto der Organisation.
- Azure: Sparpläne und Reservierungen, aus Cost Management, in amortisierten Kosten.
- Google Cloud: Rabatte für zugesicherte Nutzung, aus Ihrem Abrechnungsexport. Der Export sagt nicht, wie viel einer Zusage ungenutzt blieb, daher wird nicht angezeigt, wie viel genutzt wird.

Ein Konto ohne Zusage zeigt, was zu On-Demand-Preisen lief, das eine Zusage günstiger bezahlen würde. Die Werte jeder Art sind die ihrer Cloud, und Arten werden nie zusammengezählt: Eine Reservierung und ein Savings Plan können beide die Ausgaben derselben Maschine als ihre zu deckenden zählen. Jede einzelne Zusage ist unter **Cloud → Ausgaben → Zusagen** aufgelistet: siehe [Zusagen und Verlängerungen](#zusagen-und-verlängerungen).

## Zusagen und Verlängerungen

**Cloud → Ausgaben → Zusagen** listet jeden Savings Plan, jede Reservierung und jeden Rabatt für zugesicherte Nutzung auf, den Ihre Verbindungen lesen können, damit keiner unbemerkt endet:

- **Aktive Zusagen** darüber zählt die aktiven und die, die innerhalb von 90 Tagen enden, **Auslastung**, wie viel davon in den letzten 30 Tagen genutzt wurde und was ungenutzt blieb, und **Abdeckung**, wie viel der Ausgaben sie abdecken.
- **Enden bald** listet die auf, die innerhalb von 90 Tagen enden und sich nicht selbst verlängern, jede mit ihrem Verlängerungsplan: was zu kaufen ist, um ihren Rabatt zu behalten (ihre stündliche Zusage oder ihre Instanzen, im genutzten Anteil), was das im Monat kostet und spart, wann es sich amortisiert und wie viel der Ausgaben jetzt und nach ihrem Ende abgedeckt ist. **In der Konsole verlängern** öffnet die Seite, auf der Ihre Cloud sie verlängert.
- **Alle Zusagen** ist die ganze Liste: was jede ist und abdeckt, ihr Konto, wann sie endet, ihre Laufzeit und Zahlungsoption, wie viel davon in den letzten 30 Tagen genutzt wurde und welche Nutzung sie bezahlt und was das gespart hat.
- **Kaufpläne** sind, was der Empfehlungsdienst Ihrer Cloud zu kaufen vorschlägt, jeweils mit dem, was es im Monat kosten und sparen würde, wann es sich amortisieren würde und wie sich die Abdeckung ändern würde. **In der Konsole kaufen** öffnet die Seite, auf der man es kauft.
- Darunter die Zusagen jedes Kontos nach Art, wie seine **Kosten** sie zeigen, und wann die Zusagen warnen, mit **Warnungen ändern**.

OneUptime plant nur: Es kauft, verlängert oder gibt nie eine Zusage zurück. Sie kaufen in der Konsole Ihrer Cloud.

| | Woher die Zusagen kommen | Was über jede bekannt ist |
|---|---|---|
| AWS | Die Savings Plans und Reserved Instances von Cost Explorer, jeweils mit eigener Nutzung, und die Savings Plans API für die gekauften Pläne, auch die zum Start eingereihten | Ihr Ende, ihre Laufzeit, Zahlungsoption, stündliche Zusage oder Instanzen, Gebühren und Nutzung in den letzten 30 und 7 Tagen |
| Azure | Die Reservierungen und Sparpläne des Mandanten | Ihr Ende, ihre Laufzeit, ihr Abrechnungsplan, ob sie sich selbst verlängert, und die Nutzung in den letzten 30 und 7 Tagen |
| Google Cloud | Die Zusagen von Compute Engine, aus Cloud Asset Inventory | Ihr Ende, ihr Plan, ihre Ressourcen und ob sie sich selbst verlängert. Google Cloud sagt nicht, wie viel einer Zusage genutzt wird |

Das Verwaltungskonto einer Organisation listet bei AWS die Zusagen jedes Kontos auf. Ausgabenbasierte Rabatte für zugesicherte Nutzung, die Google Cloud im Rechnungskonto statt in einem Projekt führt, werden noch nicht aufgelistet.

### Zusagenwarnungen

Zusagen lösen Warnungen aus, über Bereitschaftsrichtlinien alarmiert wie jede Warnung. Unter **Cloud → Einstellungen → Kosteneinstellungen** legt **Zusagenwarnungen** fest, wann:

- **Vor dem Ende einer Zusage warnen**: zunächst 90, 30 und 7 Tage vor ihrem Ende. Eine Warnung am nächstgelegenen dieser Tage, den die Zusage erreicht hat, wobei jede nähere die vorherige ablöst. Eine Zusage, die sich selbst verlängert oder deren Verlängerung zum Start bei ihrem Ende eingereiht ist, löst keine aus.
- **Warnen bei Auslastung unter**: zunächst 80 %, der letzten 7 Tage einer Zusage, sobald sie eine Woche gelaufen ist. Die Warnung wird aufgelöst, wenn ihre Nutzung zurück ist.
- **Warnen bei Abdeckung unter**: zunächst 60 %, der Ausgaben, die die Zusagen einer Art eines Kontos abdecken könnten, nachdem sie mehr abgedeckt haben. Sie wird aufgelöst, wenn die Abdeckung zurück ist. Leer löst die Abdeckung keine Warnung aus.

**Bei Zusagen warnen** schaltet sie alle aus, und **Warnungsschweregrad**, **Bereitschaftsrichtlinien** und **Eigentümer** legen fest, wie schwer sie sind, wer alarmiert wird und wem sie gehören. Jede Warnung sagt, was die Zusage abdeckt und was sie bezahlt hat, und verweist auf ihren Verlängerungsplan. Eine Warnung wird von selbst aufgelöst, wenn ihre Zusage endet, sich verlängert oder nicht mehr aufgelistet wird. Wird ein Cloud-Konto gelöscht, werden die Warnungen zu seinen Zusagen und zu seiner Abdeckung innerhalb einer Stunde ebenfalls aufgelöst. Werden sie wieder eingeschaltet, warnt eine Zusage, die einen dieser Tage erreicht hat, erneut, und ebenso ein Konto, dessen Abdeckung noch darunter liegt.

## Einsparungen umsetzen

OneUptime setzt eine Einsparung über die Cloud-Verbindung des Kontos um, sobald deren Einstellung **Einsparungsaktionen** es erlaubt: [Einsparungsaktionen](/docs/telemetry/cloud-accounts#einsparungsaktionen) sagt, was jede Auswahl gewährt. Es nimmt nur Änderungen in einem Schritt vor: Es stoppt eine ungenutzte Instanz oder Datenbank, stellt ein gp2-Volume auf gp3 um, löscht einen nicht angehängten Datenträger, einen alten Snapshot oder ein ungenutztes Image, gibt eine ungenutzte Adresse frei und ändert, wenn Sie es erlauben, die Größe einer Instanz oder Datenbank auf die empfohlene. Es kauft nie eine Zusage: **In der Konsole kaufen** öffnet die Seite Ihrer Cloud dafür.

:::steps
### Anwenden wählen

Wählen Sie unter **Cloud → Ausgaben → Einsparungen** bei einer Einsparung **Anwenden**. Der Dialog sagt, was sich ändert, was es im Monat einspart, wie es rückgängig gemacht wird oder dass das nicht geht, und wer es genehmigt.

### Ein Eigentümer genehmigt sie

Eine Person, die als Eigentümer der Ressource eingetragen ist, oder ein Mitglied eines Teams, dem sie gehört, und die sie auch bearbeiten darf, genehmigt die Änderung. Eine Ressource ohne Eigentümer genehmigt ein Projektinhaber, Projektadministrator oder Cloud-Administrator. Wenn Sie sie selbst genehmigen dürfen, setzt **Anwenden** sie sofort um, in Ihrem Namen. Andernfalls wartet sie unter **Wartet auf Genehmigung**, bis ein Eigentümer sie mit **Genehmigen** genehmigt oder mit **Ausblenden** und einem Grund verwirft. Solange sie wartet, zählt das Seitenmenü sie neben **Einsparungen**, zusammen mit jeder anderen Änderung, die auf Genehmigung wartet.

### OneUptime setzt sie um

Die Änderung wird über die Verbindung vorgenommen und steht in den Zeitleisten der Ressource und des Kontos, mit der Person, die sie genehmigt hat. Von einem gelöschten Datenträger wird zuerst ein letzter Snapshot erstellt, es sei denn, Sie schalten **Zuerst einen letzten Snapshot erstellen** aus.
:::

Jede Änderung sagt, wie sie rückgängig gemacht wird: **Rückgängig** unter **Vorgenommene Änderungen** startet eine gestoppte Instanz wieder, setzt ein Volume oder eine Größe zurück oder erstellt einen gelöschten Datenträger aus seinem letzten Snapshot neu. Was endgültig löscht, etwa ein Snapshot, ein Image oder eine freigegebene Adresse, kann nicht rückgängig gemacht werden, und der Dialog sagt das, bevor Sie es anwenden. Wo das Projekt mit **Zwei Genehmigungen für riskantere Korrekturen verlangen** zwei Genehmigungen verlangt, braucht eine Änderung, die sich nicht rückgängig machen lässt, zwei Personen.

Eine Ressource, deren Tags sagen, dass sie als Code verwaltet wird, etwa von Terraform oder CloudFormation, wird stattdessen in ihrem Code geändert: Der Dialog bietet **Pull Request öffnen** für das Repository, das sie deklariert, damit das nächste Apply die Einsparung nicht zurücknimmt.

### Von der Rechnung belegt

**Diesen Monat eingespart** zählt nur, was die Rechnung Ihrer Cloud zeigt. Sobald sich drei Tage nach einer Änderung auf der Rechnung gesetzt haben, werden die Kosten der Ressource pro Tag mit der Woche vor der Änderung verglichen: Sie ist **In der Rechnung sichtbar**, wenn die Kosten um mindestens ein Viertel des Versprochenen gefallen sind, **Nicht in der Rechnung sichtbar**, wenn nicht, und **Nicht messbar**, wenn Ihre Cloud die Ressource nicht namentlich abrechnet. **Rechnung wird geprüft** zählt die Änderungen, die noch auf diese Tage warten.

## Abschaltzeitpläne

Unter **Cloud → Ausgaben → Zeitpläne** stoppt ein Zeitplan Nicht-Produktions-Instanzen und -Datenbanken außerhalb der Arbeitszeit und startet sie wieder:

:::steps
### Die Ressourcen wählen

Nennen Sie das Cloud-Tag, das sie auswählt, etwa `Schedule` = `office-hours`, in einem Konto oder in allen.

### Sagen, wann sie laufen

Wählen Sie die Arbeitstage, die Zeit, zu der sie starten, und die Zeit, zu der sie stoppen, im 24-Stunden-Format, und die Zeitzone.
:::

Wenn die Arbeitszeit endet, stoppt ein Zeitplan jede laufende Ressource, die sein Tag auswählt und die bekanntermaßen keine Produktion ist, über die Verbindung ihres Kontos, und wenn sie beginnt, startet er nur das wieder, was er gestoppt hat: Eine Ressource, die jemand von Hand gestoppt hat, bleibt gestoppt. **Ressourcen anzeigen** listet auf, was ein Zeitplan jetzt auswählt und warum er welche weiterlaufen lässt. Er stoppt EC2-Instanzen und RDS-Datenbanken auf AWS, virtuelle Maschinen auf Azure und Compute-Engine-Instanzen auf Google Cloud. AWS startet eine Datenbank, die sieben Tage gestoppt war, von selbst wieder.

Ein Start kann fehlschlagen: Die Cloud hat vielleicht gerade keinen Platz für die Instanz oder antwortet nicht. Während der Arbeitszeit versucht es der Zeitplan alle fünf Minuten erneut, und **Cloud → Ausgaben → Zeitpläne** sagt, wie viele nicht gestartet sind. Die Eigentümer der Ressource bekommen eine E-Mail mit dem letzten Grund, wenn sie nach drei Versuchen immer noch nicht läuft, und sofort, wenn nur ein Mensch es beheben kann, zum Beispiel weil der Rolle der Verbindung die Berechtigung fehlt. Läuft sie wieder, bekommen sie noch eine. Bei einer Ressource, die es nicht mehr gibt, wird es nicht noch einmal versucht. Was einmal gestartet wurde, bleibt so, wie Sie es lassen: Stoppen Sie es während der Arbeitszeit von Hand, bleibt es gestoppt.

Ein Zeitplan stoppt nie Produktion und nie eine Ressource, deren Umgebung nichts angibt. Eine Ressource ist bekanntermaßen keine Produktion, wenn:

- eines ihrer Tags das sagt, unter einem Schlüssel wie `environment`, `env`, `stage`, `tier` oder `deployment.environment`, mit einem Wort wie `dev`, `test`, `qa`, `staging` oder `sandbox`;
- oder ihr Konto unter **Umgebung** in den **Einstellungen** des Kontos als **Nicht-Produktion** markiert ist.

Eine OneUptime-Beschriftung macht eine Ressource für einen Zeitplan nie zur Nicht-Produktion. Eine umbenannte Beschriftung ändert jede Ressource, die sie trägt, auf einmal, daher wird eine Beschriftung wie `Staging` oder `env: dev` nur dort gelesen, wo eine Person die Änderung genehmigt, wie bei **Anwenden**. Produktion gewinnt: Ein Tag, das `prod`, `production` oder `live` sagt, ein als **Produktion** markiertes Konto oder eine Beschriftung wie `Production` oder `env: prod` lässt eine Ressource weiterlaufen, egal was sonst etwas sagt. Der Name einer Ressource wird dafür nie gelesen. Jeder Stopp liest die Ressource unmittelbar vorher erneut. Schalten Sie einen Zeitplan aus, stoppt er nichts mehr und startet das, was er gestoppt hat, wenn seine Arbeitszeit beginnt; löschen Sie ihn, wird das, was er gestoppt hat, sofort gestartet. Schalten Sie ihn außerhalb der Arbeitszeit wieder ein oder geben Sie ihm ein anderes Tag, ein anderes Konto oder eine andere Art von Ressourcen zum Stoppen, stoppt er wie ein neuer Zeitplan innerhalb von fünf Minuten, was er auswählt. Sonst läuft eine Ressource, die jemand außerhalb der Arbeitszeit von Hand startet, bis die Arbeitszeit das nächste Mal endet.

## KI-Regeln für Einsparungen

Mit eingeschaltetem **KI aktivieren** schlägt OneUptime AI nach jedem Lesen der Einsparungen des Kontos jede Einsparung, die es umsetzen kann, den Eigentümern der Ressource vor, und sie genehmigen oder verwerfen sie unter **Wartet auf Genehmigung**. Unter **Cloud → Einstellungen → KI-Regeln für Einsparungen** sagt eine Regel, was OneUptime AI mit den Einsparungen tut, auf die sie passt, nach Art der Änderung, Umgebung der Ressource und ihrer Cloud: **Aus**, **Dem Eigentümer vorschlagen** oder **Ohne Rückfrage handeln**, bis zu einem monatlichen Limit. Ohne Regel wird jede Einsparung vorgeschlagen und keine umgesetzt; mit Regeln nur, worauf eine Regel passt, und zwischen passenden Regeln gewinnt die vorsichtigere.

Eine Regel handelt ohne Rückfrage nur bei einer Ressource, die bekanntermaßen keine Produktion ist, so wie ein Zeitplan es liest, also nach ihren Tags oder ihrem Konto und nie allein nach ihren Beschriftungen, nur bei einer Änderung, die sich rückgängig machen lässt, nur bis zum kleinsten Limit der passenden Regeln und höchstens 10 Mal pro Stunde in einem Projekt: Alles andere wird vorgeschlagen. Die Ressource wird unmittelbar vor der Änderung erneut gelesen, und eine, die bis dahin nicht mehr bekanntermaßen keine Produktion ist, wird stattdessen vorgeschlagen. Eine ohne Rückfrage vorgenommene Änderung steht in den Zeitleisten mit der Regel, die sie vorgenommen hat, und ihre Eigentümer können sie rückgängig machen. Eine verworfene oder rückgängig gemachte Einsparung wird 30 Tage lang nicht erneut vorgeschlagen.

## Budgets

:::steps
### Ein Budget erstellen

Erstellen Sie unter **Cloud → Ausgaben → Budgets** ein Budget und wählen Sie, wofür es **Gilt für**: jedes Konto, ein **Konto**, eine **Kostengruppe**, so wie ihre Regeln die Ausgaben aufteilen, oder die Dienste, Regionen und Tags, die ein **Filter** nennt, geschrieben wie die Regeln einer Kostengruppe. Lassen Sie seine **Kostenbasis** leer, um die des Projekts zu zählen.

### Festlegen, was es kosten darf

Sein **Zeitraum** ist ein Monat, ein Quartal oder ein Jahr, und sein **Betrag** ist, was ein Zeitraum kosten darf. Quartale und Jahre beginnen im **Erster Monat des Jahres**: ab April läuft ein Jahr von April bis März. Der **Budgetplan** eines Jahres kann seinen Betrag gleichmäßig auf seine Monate verteilen oder jedem Monat in einem **Monatsplan** seinen eigenen geben. Jeder Monat wird dann an seinem eigenen Anteil gemessen, sodass ein ruhiger Monat nie wegen der Ausgaben eines geschäftigen Monats gewarnt wird.

### Wählen, wann es warnt

**Warnen bei** nimmt die Anteile des Budgets in Prozent, bei denen gehandelt wird: anfangs 80 und 100. **Warnen, wenn eine Überschreitung absehbar ist** warnt außerdem einmal pro Zeitraum, wenn der Zeitraum voraussichtlich mehr kostet als das Budget. **Bei ungewöhnlichen Tagen warnen** warnt außerdem am Tag nach einem Tag, der weit mehr gekostet hat als üblich: siehe [Ungewöhnliche Tage](#ungewöhnliche-tage). **Warnungsschweregrad** sagt, wie schwer seine Warnungen sind.

### Wählen, wer informiert wird

Die Personen und Teams unter **Benachrichtigen** werden per E-Mail und Chat informiert, sobald die Ausgaben einen Anteil unter 100 % überschreiten, ohne Warnung, sodass für Ausgaben innerhalb des Budgets niemand alarmiert wird. **Team der Kostengruppe informieren** informiert zusätzlich das Team, zu dem die Kostengruppe gehört. Ab 100 % wird eine Warnung ausgelöst, sie sind ihre Eigentümer, und die **Bereitschaftsrichtlinien** werden alarmiert. Ein Budget ohne Personen, die es informieren kann, löst bei jedem Anteil eine Warnung aus.
:::

Ein Budget wird nach jedem Lesevorgang der Kosten und jede Stunde geprüft. Sobald die Ausgaben des Zeitraums einen Anteil überschreiten, werden die zu benachrichtigenden Personen informiert, oder ab 100 % wird eine Warnung ausgelöst, einmal für den höchsten, wenn ein Lesevorgang mehrere auf einmal überschreitet, und ein neuer Zeitraum löst die Warnungen des letzten Zeitraums auf. Wird ein Budget ausgeschaltet oder gelöscht, werden seine Warnungen ebenfalls aufgelöst, und ebenso, wenn die Kostengruppe gelöscht wird, die es zählt. Ein Budget, das innerhalb seines Zeitraums geändert wird, auf einen anderen Betrag oder andere Kosten, richtet sich nach dem, was es jetzt ist: Eine Warnung, die nicht mehr zutrifft, wird aufgelöst, und sobald die Ausgaben einen Anteil des neuen Betrags überschreiten, wird erneut informiert. Ein nach Monaten aufgeteiltes Jahr wird Monat für Monat geprüft, am Anteil dieses Monats. Ein Budget zählt die Konten, die in seiner Währung abgerechnet werden, und ein Budget in US-Dollar auch die, deren Cloud ihre Kosten umgerechnet hat, auf seiner Basis: Ein amortisiertes Budget wird nicht durch eine im Voraus gekaufte Zusage ausgelöst, die ein abgerechnetes Budget am Tag ihres Kaufs zählt.

Ein Zeitraum überschreitet das Budget voraussichtlich, wenn das, was er bisher gekostet hat, der Rest dieses Monats im Tempo der letzten vollen Woche und die späteren Monate eines Quartals oder Jahres laut [Prognose](#prognosen) zusammen mehr ergeben als das Budget.

Die Zeile jedes Budgets zeigt, was es zählt, seinen Zeitraum und den Zeitraum bisher: bei einem nach Monaten aufgeteilten Jahr diesen Monat gegenüber seinem Anteil, mit dem Jahr daneben. Seine Seite zeigt den Zeitraum Monat für Monat gegenüber dem Anteil jedes Monats, diesen Monat Tag für Tag, was am meisten gekostet hat, und wer informiert wird. Die Seite eines Jahresbudgets kann seine Prognose als seinen Plan speichern.

KI-Agenten können Budgets über den [MCP-Server](/docs/ai/mcp-server) anlegen und ändern, Skripte mit dem Befehl `oneuptime cloud-budget` der CLI: siehe [Ressourcenoperationen](/docs/cli/resource-operations).

### Ungewöhnliche Tage

Nach jedem Lesevorgang wird jeder der letzten 14 vollen Tage eines Kontos an den 14 Tagen davor gemessen. Ein Tag ist ungewöhnlich, wenn ein Dienst das Doppelte seines üblichen Tages oder mehr gekostet hat oder das ganze Konto das Anderthalbfache seines üblichen Tages oder mehr. In beiden Fällen muss es mindestens 10 mehr als üblich sein, in der Währung des Kontos, und mindestens 5 % des üblichen Tages des Kontos, damit ein paar Cent nie als Ausreißer gelten. Der übliche Wert eines Tages ist der Median der 14 Tage davor, sodass ein einzelner Ausreißer ihn kaum bewegt, und ein Konto wird erst beurteilt, wenn es eine Woche an Kosten hat.

**Cloud → Ausgaben → Kosten** markiert die ungewöhnlichen Tage in den täglichen Ausgaben, über ihren Balken, und listet sie darunter auf. Über alle Konten öffnet jede Markierung die **Kosten** ihres Kontos. Ein monatliches Budget für jedes Konto oder ein Konto löst für jedes Konto und jeden Tag eine Warnung aus, am Tag danach, und nennt jeden Dienst, der hoch lag. Jedes andere Budget misst das, was es zählt, auf dieselbe Weise an seinem eigenen üblichen Tag. Ein Anstieg, der tagelang anhält, wird an dem Tag gemeldet, an dem er begann, und ein Tag, der älter als eine Woche ist, wird nicht gemeldet. Ein Budget, das vor diesen Warnungen erstellt wurde, löst sie erst aus, wenn Sie es bearbeiten und sie einschalten.

## Prognosen

**Cloud → Ausgaben → Prognose** sagt, was die Ausgaben in jedem der nächsten 12 Monate voraussichtlich kosten, für alles, ein Konto, eine Kostengruppe oder einen Dienst, auf der Kostenbasis, die Sie wählen. Sie sagt, wie jede Prognose erstellt wird, aus den vollen Monaten an Kosten, die OneUptime aufbewahrt, ein Jahr oder etwas mehr:

- **Dieser Monat** ist, was er bisher gekostet hat, mit jedem noch kommenden Tag im Durchschnitt der letzten sieben vollen Tage, so wie ein Budget ihn hochrechnet.
- **Mit weniger als 3 vollen Monaten** wird dieses Tempo für jeden kommenden Monat fortgeschrieben, ohne wahrscheinlichen Bereich: Es wurde zu wenig gelesen, um einen Trend von einem Ausreißer zu unterscheiden.
- **Ab 3 vollen Monaten** verläuft ein Trend durch den durchschnittlichen Tag jedes Monats: der Median der Steigungen zwischen je zwei Monaten, sodass ein auffälliger Monat ihn kaum bewegt.
- **Ab 12 vollen Monaten** behält jeder Kalendermonat außerdem, wie weit er im letzten Jahr über oder unter dem Trend lag, sodass eine Dezemberspitze auch für den nächsten Dezember prognostiziert wird.

Jeder kommende Monat hat einen wahrscheinlichen Bereich, in dem er 8 von 10 Mal landen sollte, abgeleitet daraus, wie weit die vergangenen Monate von ihrem Trend abwichen, und nie schmaler als 5 % in jede Richtung. Er wird breiter, je weiter ein Monat in der Zukunft liegt und je weniger Monate der Prognose zugrunde liegen. Ab 12 vollen Monaten ist jeder Bereich noch breiter, weil ein Jahr jeden Kalendermonat nur einmal zeigt. Eine Prognose ist kein Versprechen: Ein neuer Dienst, eine Migration oder eine Preisänderung bewegt die kommenden Monate auf eine Weise, die kein vergangener Monat zeigt.

**Was wäre, wenn** lässt jeden kommenden Monat ab dem gewählten Monat um den eingegebenen Anteil wachsen oder schrumpfen, etwa 20 % ab Januar. **Als Budgetplan speichern** macht die nächsten zwölf Monate zum Plan eines Jahresbudgets, in einem neuen Budget oder einem bestehenden, jeder Monat an seinen prognostizierten Anteil gebunden.

## Budgets und Prognosen in der API

Budgets sind eine API-Ressource (`cloud-budget`), mit CLI-Befehlen und MCP-Werkzeugen wie jede Ressource. Der `scope` eines Budgets ist `allAccounts`, `account` (mit `cloudAccountId`), `costGroup` (mit `cloudCostGroupId`) oder `filter` (mit `filterRules`, geschrieben wie die Regeln einer Kostengruppe). Sein `period` ist `month`, `quarter` oder `year`, ab `fiscalYearStartMonth`, 1 bis 12. Der `planSplit` eines Jahres ist `none`, `equal` oder `byMonth`, mit seinen zwölf Monaten in `monthlyPlan`, in der Reihenfolge des Geschäftsjahres.

So lesen Sie den Zeitraum eines Budgets Monat für Monat, die Tage dieses Monats und was am meisten gekostet hat, wie seine Seite es tut:

```bash
curl -X POST "https://oneuptime.com/api/cloud-budget/<budget ID>/spend" \
  -H "apikey: <API key>" -H "tenantid: <project ID>"
```

So prognostizieren Sie einen Umfang für 1 bis 24 Monate im Voraus, mit einem optionalen Was-wäre-wenn:

```bash
curl -X POST "https://oneuptime.com/api/cloud-budget/forecast" \
  -H "apikey: <API key>" -H "tenantid: <project ID>" -H "Content-Type: application/json" \
  -d '{"scope": "costGroup", "cloudCostGroupId": "<group ID>", "monthsAhead": 12, "growth": {"percent": 20, "fromMonth": "2027-01"}}'
```

Der `forecast` der Antwort enthält seine `method` (`pace`, `trend` oder `trendAndSeason`), die Monate, aus denen er erstellt wurde, und jeden Monat mit seinem `amount` und, für die kommenden, seinem `low` und `high`. Senden Sie `basis` als `billed`, `amortized` oder `net`, um auf dieser Basis zu prognostizieren; ohne sie wird auf der des Projekts prognostiziert, und `basis` in der Antwort sagt, welche. Die Ausgaben eines Budgets stehen auf seiner eigenen Basis.

## Wohin das Geld fließt

**Cloud → Ausgaben → Kosten** schlüsselt die Ausgaben eines Zeitraums nach Dienst, Region, Konto oder Ressource auf, und auf vier weitere Arten:

- Nach Umgebung der App-Plattformen: der Plattformdienst jeder Umgebung in ihrem Konto und ihrer Region, etwa Amazon ECS oder Cloud Run, und die Ressourcen einer Elastic Beanstalk-Umgebung nach dem Tag, das AWS ihnen gibt.
- Nach App: was eine Plattform einer App namentlich berechnet, etwa ein Cloud Run-Dienst oder eine Container App. Amazon ECS berechnet seine Tasks und App Service seine Pläne, daher bleiben die Kosten ihrer Apps die ihrer Umgebung.
- Nach Tag: jeder Wert des Tags, das Sie wählen. Eine Kostenposition behält die Tags, die sie beim Lesen hatte: die Labels eines Google Cloud-Abrechnungsexports, sonst die Tags der Ressource, der sie berechnet wird, was bei AWS Kosten pro Ressource braucht.
- Nach Kostengruppe: jede Gruppe der [Kostenansicht](/docs/telemetry/cloud-cost-allocation), die Sie wählen, so wie ihre Regeln die Ausgaben aufteilen.

Unter der Liste sagt die Karte, worauf sich der Rest belief: was in keiner Umgebung liegt, was einer Umgebung als Ganzes berechnet wird, was das Tag nicht trägt oder was in keiner Gruppe liegt. Kosten, die gelesen wurden, bevor Tags behalten wurden, werden einmal erneut gelesen, so weit zurück wie ein erster Lesevorgang, damit ihre Tags nachkommen.

## Erforderliche Tags

Ausgaben sind nur so gut zugeordnet wie die Tags, die sie tragen. Legen Sie unter **Cloud → Ausgaben → Tags** fest, welche Tags jede Ressource tragen muss, etwa `team`, `env` und `cost-center`, und sehen Sie, wie viel Ihrer Ausgaben und Ressourcen sie tragen, welche Ressourcen nicht und wer jede neue ohne sie erstellt hat.

:::steps
### Ein Tag vorschreiben

Wählen Sie **Tag vorschreiben** und geben Sie den **Tag-Schlüssel** ein. Unter **Erlaubte Werte** listen Sie bis zu 100 Werte auf, die es annehmen darf, durch Kommas getrennt, oder lassen Sie das Feld leer, um jeden Wert zuzulassen. Wählen Sie ein **Konto**, um das Tag nur in einem Konto vorzuschreiben. Eine **Beschreibung** unter **Weitere Felder** sagt in den E-Mails dazu, wofür das Tag gedacht ist.

### Die Abdeckung lesen

Die Seite beginnt damit, wie viel der Ausgaben der letzten 30 Tage und Ihrer Ressourcen alle erforderlichen Tags tragen. Darunter stehen die Ressourcen, denen ein Tag fehlt, die teuersten zuerst, dann jedes Tag für sich, der Verlauf der letzten 12 Wochen und jedes Konto.

### Taggen, was fehlt

Jede Ressource, der ein Tag fehlt, zeigt den Wert, den OneUptime vorschlägt, und den Befehl, der ihn in Ihrer Cloud setzt. Eine in Code deklarierte Ressource sagt, welcher Code sie deklariert: Fügen Sie das Tag dort hinzu, sonst entfernt das nächste Deployment es wieder.
:::

- **Schlüssel gelten unabhängig von Groß- und Kleinschreibung.** `Team`, `team` und `TEAM` sind ein Schlüssel, und eine Ressource trägt das Tag, wenn eine beliebige Schreibweise davon einen erlaubten Wert hat. Auch Werte gelten unabhängig von Groß- und Kleinschreibung, und ein leerer Wert ist kein Wert.
- **Ein erlaubter Wert kann ein Muster sein.** `*` steht für beliebige Zeichen und `?` für eines, also passt `prod-*` auf `prod-eu` und `prod-us`. Muster sind keine regulären Ausdrücke.
- **Eigene Tags eines Kontos.** Ein in einem Konto vorgeschriebenes Tag ersetzt dort das Tag des Projekts mit demselben Schlüssel, und ein Konto kann einen eigenen Schlüssel vorschreiben. Die **Tags** eines Kontos zeigen beides.
- **In Ihrer Cloud wird nichts geändert.** OneUptime stoppt oder taggt nie eine Ressource wegen eines fehlenden Tags. Es informiert Personen und schlägt den Wert vor.

### Abdeckung

- **Ausgaben mit Tags** ist der Anteil der Kosten der letzten 30 Tage, der alle erforderlichen Tags trägt, nach den Tags, mit denen jede Kostenposition gelesen wurde. Er wird bei jedem Öffnen der Seite berechnet, sodass ein heute vorgeschriebenes Tag auch über die vergangenen 30 Tage gemessen wird. AWS-Kosten tragen erst Tags, wenn [Kosten pro Ressource](#kosten-pro-ressource) eingeschaltet ist: Bis dahin zeigen die Ausgaben eines AWS-Kontos **Nicht gemessen** statt 0 %.
- **Ressourcen mit Tags** ist der Anteil der von Ihren Verbindungen aufgeführten Ressourcen, die alle erforderlichen Tags tragen, so wie sie jetzt getaggt sind.
- **Abdeckung im Zeitverlauf** zeigt jede der letzten 12 Wochen: Ausgaben aus den Kosten und Ressourcen aus der Zählung, die OneUptime jeden Tag macht.

### Neue Ressourcen

Eine Ressource, die Ihre Verbindung nach der ersten vollständigen Auflistung ihres Kontos aufführt, ist neu. Die Verbindung listet alle 30 Minuten auf, daher wird eine neue Ressource innerhalb der Stunde gefunden, in der sie erstellt wird. Über eine, der ein erforderliches Tag fehlt, wird einmal informiert:

- **Wer informiert wird.** Die Person, die sie erstellt hat, wenn das Änderungsprotokoll des Kontos ein Mitglied Ihres Projekts mit seiner E-Mail-Adresse nennt, und die Eigentümer der Ressource aus Eigentümerregeln und Teams. Kann keiner von beiden informiert werden, werden es die Projektinhaber. Jeder muss Ihre Cloud-Ressourcen lesen dürfen.
- **Wie oft.** Eine E-Mail pro Stunde listet alles Neue für jede Person auf. Unter **Weitere Einstellungen** sendet **Eine E-Mail pro Ressource** jede einzeln, und **Warnung auslösen** löst zusätzlich für jedes Konto eine Warnung aus, mit dem Schweregrad und den Bereitschaftsrichtlinien unter **Wohin Warnungen gehen**.
- **Wenn sie getaggt wird.** Eine Ressource, die vor dem Versand der E-Mail getaggt wird, bleibt darin weg, und die Liste **Neue Ressourcen** markiert jede als **Getaggt**, sobald sie ihre Tags trägt.

### Vorgeschlagene Werte

OneUptime schlägt einen Wert nur vor, wenn das Tag ihn erlaubt:

- **Ein teamartiger Schlüssel**, etwa `team`, `owner` oder `squad`: das Team, dem die Ressource gehört.
- **Ein umgebungsartiger Schlüssel**, etwa `env`, `environment` oder `stage`: die App-Platforms-Umgebung einer App, die als die Ressource läuft, oder bei einer VM die Deployment-Umgebung, die ihr Host meldet.
- **Jeder Schlüssel**: der Wert, den die meisten Ressourcen daneben tragen, im selben CloudFormation-Stack, in derselben Azure-Ressourcengruppe oder mit demselben Namen vor ihrer Nummer, etwa `web-1` und `web-2`. Mindestens zwei müssen übereinstimmen.
- **Ein Tag, das einen einzigen Wert erlaubt**: dieser Wert.

Der Befehl setzt das Tag in einem Schritt, aus der eigenen Shell Ihrer Cloud: `aws resourcegroupstaggingapi tag-resources` auf AWS, `az tag update --operation Merge` auf Azure und `gcloud ... add-labels` oder `--update-labels` für Compute-Engine-VMs und -Disks, Cloud-Storage-Buckets und Cloud-SQL-Instanzen auf Google Cloud.

## Berichte und Exporte

### Kostenberichte

**Cloud → Ausgaben → Berichte** sendet nach Zeitplan, was die Clouds kosten, per E-Mail und in Slack- oder Microsoft Teams-Kanäle, sodass die Menschen, die die Zahlen brauchen, sie bekommen, ohne OneUptime zu öffnen. Ein Bericht hat:

- **Deckt ab**: alle Konten, ein Konto, eine Kostengruppe oder eine Kostenansicht mit all ihren Gruppen.
- **Zeitraum**: letzte Woche (Montag bis Sonntag), letzter Monat oder der Monat bis heute. Jeder wird mit dem Zeitraum davor verglichen: der Woche davor, dem Monat davor oder dem letzten Monat bis zum selben Tag.
- **Kostenbasis**: abgerechnet, amortisiert oder netto. Leer ist es die des Projekts, mit der Kosten öffnet. Der Bericht sagt immer, auf welcher Basis er steht.
- **Zeitplan**: jede Woche oder jeden Monat, an einem Tag und zu einer Uhrzeit in einer Zeitzone, nach denselben Regeln wie die Zusammenfassungen in Slack und Microsoft Teams. Ein neuer wöchentlicher Bericht geht nächsten Montag um 09:00 in Ihrer Zeitzone hinaus, ein monatlicher am 1., und spätere Berichte behalten diesen Tag und diese Uhrzeit das ganze Jahr.

Die E-Mail sagt, was der Zeitraum gegenüber dem Zeitraum davor gekostet hat, die Budgets für das, was der Bericht umfasst (jedes über seinen eigenen Zeitraum bis dahin), die Dienste, die am stärksten gestiegen und gesunken sind, die Gruppen einer Kostenansicht und was keine Gruppe übernimmt, die ungewöhnlichen Tage, die größten ausstehenden Einsparungen und wie viel der Ausgaben Zusagen abdecken. Ihre Zahlen sind als CSV angehängt. **Kosten öffnen** öffnet **Kosten** auf genau den Tagen, der Basis und der Ansicht des Berichts, sodass die Zahlen des Berichts und die der Seite dieselben sind. Seine Zahlen stehen in derselben Währung wie die Seiten: Er nennt die Konten, die er in US-Dollar zählt, wie ihre Cloud sie umgerechnet hat, und die, die er auslässt.

Ein Bericht über jedes Konto nennt die Budgets für jedes Konto, einer über ein Konto oder eine Kostengruppe deren eigene, und einer über eine Kostenansicht die für jedes Konto und die für ihre Gruppen. Jedes Budget steht darin so, wie seine eigene Seite es am letzten Tag des Berichts zeigt: sein Monat, Quartal oder Jahr bis dahin oder, bei einem nach Monaten aufgeteilten Jahr, dieser Monat gegenüber seinem Anteil, auf der eigenen Basis des Budgets. Das Budget eines Filters steht in keinem Bericht.

Ein Slack- oder Microsoft Teams-Kanal bekommt eine kurze Nachricht: die Summe und ihre Veränderung, das Budget, die ersten Zeilen der Listen des Berichts und **Kosten öffnen**.

### Wer einen Bericht bekommt

- Personen und Teams des Projekts bekommen ihn per E-Mail über ihre Benachrichtigungseinstellungen, in denen jede Person Cloud-Kostenberichte ausschalten kann. Jede Person bekommt die Zahlen, die sie lesen darf: Wer nur über Labels Zugriff hat, bekommt nur seine Konten, und wer die Cloud-Kosten des Projekts nicht mehr lesen darf, wird ausgelassen.
- **E-Mail-Adressen** außerhalb des Projekts, etwa die Ihrer Buchhaltung, sowie Slack- und Microsoft Teams-Kanäle erfordern die Berechtigung Cloud-Administrator, Projektadministrator oder Projektinhaber, weil OneUptime nicht wissen kann, wer sie liest. Sie bekommen den Bericht so, wie die Person, die sie hinzugefügt hat, ihn lesen darf, und bekommen ihn nicht mehr, wenn diese Person die Berechtigung verliert. Ein API-Schlüssel kann sie nicht festlegen. Ohne die Berechtigung können Sie den Rest des Berichts trotzdem ändern und Adressen und Kanäle entfernen. Verliert die Person, die sie hinzugefügt hat, die Berechtigung, kann jemand, der sie hat, sie erneut speichern.
- Wer die anderen Cloud-Datensätze anlegen darf, ab Cloud-Mitglied, kann Berichte anlegen, ändern und löschen. Ein Cloud-Betrachter kann sie lesen.

Ein Bericht geht an höchstens 200 Personen, 25 Adressen und 10 Kanäle jeder Art. **Letzter Versand** sagt, wann er zuletzt hinausging, und wen er ausgelassen hat und warum. Ein Bericht, der zum fälligen Zeitpunkt nicht gelesen werden kann oder nicht alle erreicht hat, wird jede Minute erneut versucht, bis der nächste fällig ist, und niemand bekommt ihn zweimal. **Letzter Versand** sagt **Nicht gesendet**, solange er niemanden erreicht hat, und **Vorschau** listet auf, was schiefging.

### Ein Abschnitt für jedes Team

Ein Bericht über eine Kostenansicht kann mit **Jedem Gruppenteam seinen Abschnitt senden** jeder Gruppe ihren eigenen Abschnitt senden. Die Mitglieder des Teams jeder Gruppe, das an der Gruppe angegeben ist, bekommen die Ausgaben ihrer Gruppe gegenüber dem Zeitraum davor, die Dienste darin, die am stärksten gestiegen und gesunken sind, und ihre ungewöhnlichen Tage. Eine geteilte Gruppe hat keinen eigenen Abschnitt: Ihre Kosten stecken in den Gruppen, auf die sie aufgeteilt wird. Die eigenen Personen, Teams und Adressen des Berichts bekommen alle Gruppen. Wer in den Teams zweier Gruppen ist, bekommt beide Abschnitte. Ein monatlicher Bericht über eine Kostenansicht auf diese Weise ist das Showback des Monats.

### Vorschau und Mir eine Kopie senden

**Vorschau** zeigt, was ein Bericht jetzt sagt, so wie Sie ihn lesen dürfen und wie die E-Mail ihn darstellt, und wen sein letzter Versand ausgelassen hat und warum. **Mir eine Kopie senden** schickt ihn Ihnen jetzt per E-Mail.

### CSV herunterladen

**CSV herunterladen** speichert, was eine Karte zeigt: **Wohin das Geld fließt** auf **Kosten**, in jeder Aufschlüsselung und gegenüber dem Zeitraum davor, die Ausgaben jedes Tages, die Empfehlungen unter **Einsparungen** und die Seite einer Kostengruppe. Der Dateiname sagt, was sie enthält, wonach sie aufgeschlüsselt ist, die Ansicht und das Konto, die Kostenbasis und die Tage, etwa `cloud-costs-by-service-amortized-2026-11-01-to-2026-11-30.csv`. Zahlen sind einfache Zahlen, und ein Text, den eine Tabellenkalkulation als Formel lesen würde, beginnt mit einem Apostroph.

### FOCUS

**FOCUS exportieren** auf **Kosten** lädt alle Kosten des Zeitraums als FOCUS-1.2-Datei herunter, die FinOps Open Cost and Usage Specification in Version 1.2, die Finanzwerkzeuge lesen. Eine Datei enthält höchstens 93 Tage und jede Währung, in der die Konten abgerechnet werden, jede Zeile in ihrer eigenen.

Die Datei hat jede Spalte, die FOCUS 1.2 verpflichtend macht, und die bedingten, für die OneUptime die Daten hat: `RegionId`, `RegionName`, `ResourceId`, `ResourceName`, `SubAccountId`, `SubAccountName` und `Tags`. Sie hat eine Zeile für jede Kostenposition, die OneUptime führt: ein Tag, ein Konto, ein Dienst, eine Region und, wo die Cloud sie nennt, eine Ressource.

- `BilledCost` ist, was die Cloud abgerechnet hat, und `EffectiveCost`, was es gekostet hat, wenn Zusagen auf das verteilt werden, was sie abdecken.
- Was die Cloud abgezogen hat, ihre Gutschriften, Erstattungen und Rabatte, ist eine eigene Zeile mit der `ChargeCategory` `Credit`. Die `EffectiveCost` der Datei ergibt zusammengezählt die Nettokosten.
- `ChargeCategory` ist `Tax` für die Kosten, die AWS unter seinem Tax-Dienst abrechnet, und `Usage` für den Rest.
- `BillingAccountId` ist das Konto, aus dem die Verbindung die Rechnung liest: das Verwaltungskonto einer AWS-Organisation, ein Google Cloud-Rechnungskonto oder das Azure-Abonnement, da das Azure-Rechnungskonto nicht gelesen wird. `SubAccountId` ist das AWS-Konto, das Azure-Abonnement oder das Google Cloud-Projekt.
- Datumsangaben sind ganze UTC-Tage, wobei das Ende des Abrechnungszeitraums und des Rechnungszeitraums nicht eingeschlossen ist. Der Rechnungszeitraum ist der Kalendermonat.

Was FOCUS 1.2 verlangt, OneUptime aber nicht liest, bleibt leer oder wird so gesetzt, wie die Spezifikation es erlaubt. `PricingQuantity` und `PricingUnit` sind leer, weil die Kosten nach Tag, Dienst, Region und Ressource gelesen werden, nicht nach Nutzungsart. `ListCost` und `ContractedCost` entsprechen `BilledCost`, wie FOCUS es verlangt, wenn Stückpreise nicht bekannt sind. Ein Kauf, etwa die Vorauszahlung einer Reservierung, ist die Nutzung des Dienstes, für den er gekauft wurde. Es gibt keine Spalten für SKUs, Commitment-Rabatte, Kapazitätsreservierungen oder Rechnungen. FOCUS 1.3 und 1.4 fügen Spalten hinzu, ohne die ein Leser von 1.2 auskommt.

### Über die API und die CLI

Die API beantwortet eine Aufschlüsselung, nicht nur die Zeilen der Kosten, sodass ein Finanzsystem die Leistungsverrechnung des Monats abrufen kann:

- `POST /api/cloud-cost/breakdown` mit `by` (`service`, `region`, `account`, `resource`, `environment`, `app`, `tag` mit einem `tagKey` oder `group` mit einer `cloudCostViewId`), einer `period` (`this-month`, `last-month`, `last-week`, `last-30-days`) oder einem `startDate` und einem `endDate`, und optional `cloudAccountIds`, `currency`, `basis` und `compareWithPrevious`. Die Antwort ist die Summe des Zeitraums und jeder Anteil, mit dem Zeitraum davor daneben, oder mit `"format": "csv"` die CSV, die **CSV herunterladen** liefert.
- `POST /api/cloud-cost/export` mit einer `period` oder einem `startDate` und einem `endDate` beantwortet die FOCUS-Datei.

Beide lesen so, wie der Schlüssel die Kosten lesen darf. Über die [CLI](/docs/cli/command-reference):

```bash
oneuptime cloud-cost breakdown --by group --view <view-id> --period last-month
oneuptime cloud-cost export --period last-month --file focus.csv
```

### Auf einem Dashboard

Das Widget **Cloud-Kosten** stellt eine Summe, eine Aufschlüsselung oder einen Trend der Ausgaben neben die Dienste, die sie verursachen. Siehe [Dashboard-Widgets](/docs/dashboards/widgets#kosten-der-cloud).

## Was Sie in OneUptime sehen

- **Die Übersicht von Cloud.** **Cloud → Übersicht** zeigt die Ausgaben des Monats im Vergleich zu denen des letzten Monats am selben Tag, die teuersten Dienste und die größten Wege, weniger auszugeben, neben dem, was Aufmerksamkeit braucht.
- **Die Ausgaben jedes Tages.** **Cloud → Ausgaben → Kosten** zeichnet jeden der letzten 30 Tage und markiert die Tage, die weit mehr gekostet haben als üblich, listet diese Tage auf und schlüsselt einen Zeitraum nach Dienst, Region, Konto, Ressource, Umgebung der App-Plattformen, App oder Tag auf, abgerechnet, amortisiert oder netto. Die Konten, deren Kosten nicht gelesen werden, sind darunter aufgeführt, jeweils mit dem Grund.
- **Jede Zusage.** **Cloud → Ausgaben → Zusagen** listet jede mit ihrem Ende und wie viel davon genutzt wird auf, die bald endenden mit dem, was zu verlängern ist, und was zu kaufen ist.
- **Berichte.** **Cloud → Ausgaben → Berichte** listet jeden geplanten Bericht mit dem, was er abdeckt, wann er als Nächstes hinausgeht und wie sein letzter Versand verlief.
- **Die Kosten eines Kontos.** Die Seite **Kosten** eines Kontos zeigt dasselbe nur für das Konto, mit seinen Zusagen und seinen Wegen, weniger auszugeben.
- **Erforderliche Tags.** **Cloud → Ausgaben → Tags** zeigt, wie viel der Ausgaben und der Ressourcen Ihre erforderlichen Tags tragen, und die **Tags** eines Kontos zeigen dasselbe für das Konto allein.
- **Die Kosten einer Ressource.** Die Seite einer Ressource zeigt, was sie in diesem Monat und in den letzten 30 Tagen gekostet hat, wenn ihre Cloud sie namentlich abrechnet, mit ihren Wegen, weniger auszugeben, und ihrer Größenanpassung.
- **Jedes Budget.** **Cloud → Ausgaben → Budgets** listet jedes Budget mit dem, was es zählt, seinem Zeitraum und dem Zeitraum bisher, und jedes öffnet seine Seite.
- **Die kommenden Monate.** **Cloud → Ausgaben → Prognose** zeigt die Monate, aus denen eine Prognose erstellt wurde, diesen Monat hochgerechnet und die nächsten 12, mit der Art, wie sie erstellt wurde.
- **Was eingespart wurde.** **Cloud → Ausgaben → Einsparungen** zeigt zuerst, was die vorgenommenen Änderungen diesen Monat laut Rechnung eingespart haben, die Änderungen, die auf Genehmigung warten, und die vorgenommenen, sowie die Stunden, die Zeitpläne Ressourcen gestoppt haben.

## Fehlerbehebung

:::details Ein Konto zeigt Benötigt Berechtigung
Die Verbindung darf die Kosten des Kontos noch nicht lesen. Führen Sie ihren Einrichtungsbefehl unter **Cloud → Verbinden** erneut aus: Er fügt hinzu, was das Lesen der Kosten braucht. Geben Sie bei Google Cloud dem Dienstkonto außerdem **BigQuery Data Viewer** für das Dataset des Exports.
:::

:::details Ein Konto zeigt Nicht eingerichtet
Seine Cloud hat noch keine Kosten zu liefern. Schalten Sie bei AWS Cost Explorer ein; geben Sie bei Google Cloud die Tabelle des Exports unter **Tabelle des Abrechnungsexports** an. Die ersten Werte kommen mit dem nächsten Lesevorgang, innerhalb von 12 Stunden.
:::

:::details Ein Konto zeigt In der Warteschlange
Seine Kosten warten, bis sie an der Reihe sind: Azure Cost Management begrenzt, wie schnell die Kosten eines Mandanten gelesen werden. Das Konto zeigt, wann sie gelesen werden, beim ersten Lesevorgang der Verbindung ab dann, und es ist nichts zu tun. Ein Konto, das schon Werte hat, behält sie in der Zwischenzeit. Ein großes Abonnement wird über einige Lesevorgänge einige Tage auf einmal gelesen, und jeder macht dort weiter, wo der letzte aufgehört hat.
:::

:::details Kosten pro Ressource zeigt Nicht eingerichtet
Daten auf Ressourcenebene sind für das Konto nicht eingeschaltet. Schalten Sie sie in täglicher Granularität in den Cost Management-Einstellungen der AWS-Konsole Billing and Cost Management ein, für die Mitglieder einer Organisation von ihrem Verwaltungskonto aus. AWS bereitet sie innerhalb von 48 Stunden vor, und der Lesevorgang des nächsten Tages übernimmt sie.
:::

:::details Die Zusagen zeigen Benötigt Berechtigung
Die Verbindung darf die Savings Plans und Reservierungen des Kontos noch nicht lesen. Führen Sie ihren Einrichtungsbefehl unter **Cloud → Verbinden** erneut aus: Er fügt die Aktionen hinzu, mit denen sie gelesen werden. Bei Azure gewährt ein globaler Administrator mit erhöhtem Zugriff **Reservations Reader** und **Savings plan Reader**: siehe [Microsoft Azure](#microsoft-azure).
:::

:::details Amortisiert und netto zeigen dasselbe wie abgerechnet
Kosten, die gelesen wurden, bevor die drei gespeichert wurden, zeigen auf jeder Basis ihren abgerechneten Wert bis zum nächsten Lesevorgang der Kosten der Verbindung, der sie so weit zurück erneut liest wie ihr erster. Bei Azure ist netto immer der amortisierte Wert.
:::

:::details Eine Zusage endet und keine Warnung kam
Eine Zusage, die sich selbst verlängert oder deren Verlängerung zum Start bei ihrem Ende eingereiht ist, löst keine aus, und auch keine in einem Projekt, dessen Zusagenwarnungen unter **Cloud → Einstellungen → Kosteneinstellungen** ausgeschaltet sind. Eine Warnung braucht außerdem einen Warnungsschweregrad im Projekt.
:::

:::details Die Werte lassen ein Konto aus
Die Werte stehen in der Währung, die die meisten Ihrer Konten zählt: siehe [Konten in mehreren Währungen](#konten-in-mehreren-währungen). Ein Konto, das darin nicht gezählt werden kann, ist darunter mit seiner Währung aufgeführt: bei Werten in US-Dollar ein in einer anderen Währung abgerechnetes Konto, dessen Cloud keine US-Dollar dazu angibt.
:::

:::details Kosten in US-Dollar weichen von der Rechnung ab
Sie sind die eigene Umrechnung jedes Kostenpostens durch Ihre Cloud, zu ihren Kursen, nicht der Wechselkurs Ihrer Rechnung. Die eigene Seite eines Kontos zeigt seine Kosten wie abgerechnet.
:::

:::details Eine Einsparung hat kein Anwenden
OneUptime nimmt nur Änderungen in einem Schritt vor: Eine Zusage oder eine Empfehlung, die mehr als eine Sache ändert, wird in der Konsole Ihrer Cloud umgesetzt. Anwenden öffnet einen Dialog, der sagt, warum sie hier nicht umgesetzt werden kann, wenn die Verbindung des Kontos es nicht erlaubt: Schalten Sie ihre **Einsparungsaktionen** ein und führen Sie ihren Einrichtungsbefehl erneut aus.
:::

:::details Ein Zeitplan lässt eine Ressource weiterlaufen
**Ressourcen anzeigen** sagt, warum: Sie ist Produktion, nichts sagt, dass sie keine Produktion ist, nur ihre Beschriftungen sagen das, oder die Verbindung ihres Kontos erlaubt keine Einsparungsaktionen. Taggen Sie sie in Ihrer Cloud, zum Beispiel `environment` = `dev`, oder markieren Sie ihr Konto als **Nicht-Produktion**.
:::

:::details Eine Regel schlägt eine Änderung vor, die sie früher ohne Rückfrage vorgenommen hat
Ihre Karte sagt, warum. Eine Regel nimmt eine Änderung nur bei einer Ressource ohne Rückfrage vor, die laut ihren Tags oder ihrem Konto keine Produktion ist: Eine, die nur ihre Beschriftungen als Nicht-Produktion bezeichnen, wird stattdessen ihren Eigentümern vorgeschlagen. Taggen Sie sie in Ihrer Cloud, zum Beispiel `environment` = `dev`, oder markieren Sie ihr Konto als **Nicht-Produktion**.
:::

:::details Eine Prognose hat keinen wahrscheinlichen Bereich
Sie wurde aus weniger als 3 vollen Monaten an Kosten erstellt, daher wird für jeden kommenden Monat das Tempo der letzten vollen Woche fortgeschrieben, und es wird kein Bereich angegeben. Der Bereich kommt, sobald der dritte volle Monat gelesen ist. Der erste Lesevorgang einer Verbindung reicht bis zum Anfang des vorletzten Monats zurück.
:::

:::details Jemand wurde über ein Budget informiert, aber es kam keine Warnung
Unter 100 % informiert ein Budget, das zu benachrichtigende Personen oder Teams nennt, diese und löst keine Warnung aus, sodass niemand alarmiert wird. Ab 100 % löst es eine Warnung aus, und seine Bereitschaftsrichtlinien werden alarmiert. Ein Budget ohne Personen, die es informieren kann, löst bei jedem Anteil eine Warnung aus.
:::

:::details Dieser Monat ist niedriger als in der Konsole Ihrer Cloud
Ihre Cloud meldet die letzten ein, zwei Tage verspätet, und abgerechnete und amortisierte Werte gelten vor Gutschriften und Erstattungen. Die nächsten Lesevorgänge holen auf. Vergleichen Sie mit der Basis, die die Konsole Ihrer Cloud zeigt: AWS öffnet mit den unverschmolzenen Kosten, also abgerechnet.
:::

## Nächste Schritte

:::cards
- [Cloud-Kostenzuordnung](/docs/telemetry/cloud-cost-allocation): Die Ausgaben nach Teams, Produkten und Kostenstellen aufteilen.
- [Ein Cloud-Konto verbinden](/docs/telemetry/cloud-accounts): Ein weiteres Konto verbinden oder seinen Befehl erneut ausführen.
- [Cloud-Ressourcen](/docs/telemetry/cloud-resources): Die Metriken jeder Ressource, aus einem eigenen Collector.
- [Kubernetes-Kosten-Observability](/docs/telemetry/kubernetes-cost): Was jeder Kubernetes-Workload kostet.
:::
