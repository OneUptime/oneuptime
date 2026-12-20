//! The words code writes its log lines with (Node's `Utils/DataSecurity/CodeWords.ts` and
//! `Utils/DataSecurity/CodeWordsOfOtherLanguages.ts` at `9d77202ce4e`).
//!
//! A telemetry leak's template keeps a word only when it is one code writes log lines with:
//! English's own small words, the verbs and nouns log lines, messages and span names are made of,
//! technology's names, and the equivalent vocabularies of German, French, Spanish, Portuguese,
//! Italian, Dutch and Japanese — read with their inflections and as identifier parts. Every other
//! word is masked, however many records share it.

use regex_automata::meta::Regex;
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;
use unicode_normalization::UnicodeNormalization;

// ============================================================================
// Languages beyond English (`CodeWordsOfOtherLanguages.ts`)
// ============================================================================

/// Languages after English whose code words a leak template keeps (`CodeWordLanguage`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CodeWordLanguage {
    German,
    French,
    Spanish,
    Portuguese,
    Italian,
    Dutch,
}

const ALL_OTHER_LANGUAGES: [CodeWordLanguage; 6] = [
    CodeWordLanguage::German,
    CodeWordLanguage::French,
    CodeWordLanguage::Spanish,
    CodeWordLanguage::Portuguese,
    CodeWordLanguage::Italian,
    CodeWordLanguage::Dutch,
];

const GERMAN_SMALL: &str = "\
der die das den dem des ein eine einer eines einem einen kein keine \
keinen keiner keines keinem und oder aber sondern nicht nur auch noch \
schon bereits bitte erneut wieder mehr weniger sehr zu zum zur von vom \
mit ohne bei beim nach vor aus auf an am im in ins über unter durch \
gegen um für bis seit während wegen ab pro je als wie wenn falls weil \
dass ob da hier dort jetzt nun dann sonst ist sind war waren wird werden \
wurde wurden worden hat haben hatte hatten habe kann können konnte \
konnten muss müssen musste mussten soll sollen sollte darf dürfen es \
sie wir sich dies diese dieser dieses diesem diesen alle alles allen \
aller jede jeder jedes jeden jedem viele viel mehrere andere anderen \
anderer neu neue neuer neues neuen neuem unser unsere unserer unseres \
unserem unseren ihnen ihr ihre ihren ihrem ihrer ihres zuerst danach \
sofort \
später nochmal nochmals ja nein gibt gab mal \
sein seien wäre wären kurz bald zurück weiter insgesamt gesamt \
automatisch manuell \
möglich unmöglich";

const GERMAN_CONTENT: &str = "\
abgelehnt abgebrochen abgeschlossen aktualisiert angelegt angemeldet \
abgemeldet angefordert beendet begonnen bestätigt erstellt erzeugt \
gelöscht entfernt gespeichert geladen gesendet versendet verschickt \
empfangen erhalten gefunden gestartet gestoppt verbunden getrennt \
fehlgeschlagen gescheitert ausgeführt verarbeitet übermittelt übertragen \
hochgeladen heruntergeladen geändert hinzugefügt importiert exportiert \
synchronisiert validiert geprüft überprüft blockiert gesperrt entsperrt \
freigegeben genehmigt zurückgesetzt wiederholt versucht abgelaufen \
überschritten erreicht konfiguriert initialisiert registriert storniert \
erstattet bezahlt belastet gebucht zugewiesen eingetragen eingegangen \
eingegeben geöffnet geschlossen authentifiziert autorisiert verweigert \
unterbrochen deaktiviert aktiviert ignoriert übersprungen geplant \
ausgelöst aufgerufen abgerufen geschrieben gelesen kopiert verschoben \
umbenannt ersetzt erneuert verlängert gekündigt berechnet ermittelt \
geliefert versandt zugestellt bestellt zurückgegeben generiert \
veröffentlicht angenommen akzeptiert erkannt angezeigt fehlt fehlen \
läuft laufen startet wartet warten existiert existieren enthält \
entspricht entsprechen stimmt stimmen versuchen erforderlich ausgefüllt \
eingeben angeben \
erfolgreich fehlerhaft ungültig gültig leer aktiv inaktiv offen \
ausstehend bereit fertig verfügbar unbekannt unerwartet zulässig \
unzulässig korrekt falsch maximal minimal zahlreiche vorhanden doppelt \
eindeutig \
temporär dauerhaft endgültig unterstützt veraltet beschädigt \
überlastet ausgelastet erreichbar unerreichbar abbrechen bestätigen \
ablehnen akzeptieren ausgewählt hinzufügen entfernen angefragt \
beantwortet freigeschaltet eingerichtet eingestellt gesetzt angehalten \
fortgesetzt pausiert wiederhergestellt gesichert verifiziert eingeladen \
erwartet verschlüsselt entschlüsselt komprimiert intern extern lokal \
öffentlich privat sicher unsicher schreibgeschützt \
vorübergehend vergeben übergeben geleert leeren melden gemeldet";

const GERMAN_NOUNS: &str = "\
zahlung bestellung benutzer benutzerin benutzerkonto konto konten kunde \
kundin datei anfrage antwort verbindung fehler warnung sitzung datenbank \
server dienst auftrag aufträge rechnung lieferung versand adresse \
nachricht passwort passwörter kennwort schlüssel zugriff zugang \
zugangsdaten anmeldedaten berechtigung rolle gruppe eintrag einträge \
datensatz datensätze wert anmeldung abmeldung registrierung warenkorb \
artikel produkt betrag beträge summe währung status zustand vorgang \
prozess aufgabe warteschlange speicher protokoll ereignis \
zeitüberschreitung anzahl versuch wiederholung schnittstelle anbieter \
abonnement lizenz rückerstattung erstattung gutschrift überweisung karte \
kreditkarte zahlungsart zahlungsmethode einstellung konfiguration \
anwendung seite formular feld authentifizierung autorisierung ausnahme \
daten import export synchronisierung sekunde minute stunde datum zeit \
uhrzeit zeitpunkt nummer bestellnummer kundennummer rechnungsnummer \
menge bestand lagerbestand preis kosten gebühr steuer rabatt gutschein \
versandkosten empfänger absender betreff anhang inhalt format typ \
kategorie version aktualisierung installation bereitstellung umgebung \
knoten instanz pfad verzeichnis ordner zertifikat verschlüsselung \
signatur prüfsumme puffer speicherplatz festplatte netzwerk anschluss \
benachrichtigung mitteilung meldung hinweis fehlermeldung ursache grund \
ergebnis liste tabelle spalte zeile abfrage suche sortierung grenze \
grenzwert schwellenwert wiederholungsversuch zeitlimit zeitraum frist \
ablauf gültigkeit dauer verzögerung laufzeit beginn abschluss abbruch \
neustart verarbeitung ausführung übertragung übermittlung zustellung \
rücksendung stornierung kündigung verlängerung mitglied inhaber \
besitzer nutzer nutzerin mandant kombination eingabe ausgabe anforderung \
bestätigung zahlungsbestätigung bestellbestätigung loginversuch \
anmeldeversuch aktion vorlage dokument nutzung kontingent \
laden speichern senden versenden verbinden trennen abrufen verarbeiten \
erstellen löschen aktualisieren starten stoppen beenden anmelden \
abmelden prüfen überprüfen schreiben lesen öffnen schließen suchen \
finden importieren exportieren synchronisieren hochladen herunterladen \
ausführen übermitteln bezahlen bestellen wiederholen initialisieren \
registrieren authentifizieren validieren generieren berechnen \
sicherung wiederherstellung arbeitsspeicher prozessor auslastung \
antwortzeit durchsatz fehlerrate protokollierung überwachung alarm \
vorfall störung wartung ausfall verfügbarkeit leistung kapazität quote \
prozent durchschnitt objekt element eigenschaft attribut parameter \
argument rückgabewert klasse methode funktion modul paket bibliothek \
abhängigkeit ressource sperre index schema migration freigabe \
veröffentlichung produktion entwicklung organisation projekt rechte \
einladung sicherheitscode bestätigungscode telefonnummer lieferadresse \
rechnungsadresse \
transaktion dienstleister";

const GERMAN_LOANWORDS: &str = "\
cache token account login logout update upgrade backup browser code host \
port job queue webhook endpoint request response timeout cluster \
container deployment release build commit repository client service \
feature plugin tool ticket workflow pipeline dashboard monitor log event \
provider checkout newsletter voucher coupon api";

const FRENCH_SMALL: &str = "\
le la les l un une des du de d au aux et ou mais ne n pas plus pour par \
avec sans sur sous dans en à est sont était étaient été être avoir ont \
avait sera seront ce cette ces cet c qui que qu quoi dont où si non oui \
déjà encore toujours trop très tous tout toute toutes votre vos notre \
nos sa ses leur leurs il elle ils elles on y lors après avant pendant \
depuis entre vers chez car donc ainsi alors puis aucun aucune plusieurs \
a ai as peut peuvent doit doivent veuillez aujourd hui \
se s nous me m te t lui eux pu fourni essayer dans \
vous";

const FRENCH_CONTENT: &str = "\
refusé rejeté échoué créé supprimé modifié enregistré sauvegardé chargé \
envoyé reçu trouvé introuvable démarré arrêté redémarré connecté \
déconnecté terminé annulé validé vérifié bloqué verrouillé déverrouillé \
expiré dépassé atteint réussi traité exécuté importé exporté synchronisé \
initialisé configuré payé remboursé autorisé interdit accepté ouvert \
fermé inscrit ajouté retiré authentifié activé désactivé ignoré planifié \
déclenché appelé écrit copié déplacé renommé remplacé renouvelé \
prolongé résilié livré expédié commandé retourné réinitialisé généré \
calculé publié mis manquant existe existent manque correspond \
correspondent réessayez réessayer créer supprimer modifier enregistrer \
charger envoyer recevoir démarrer arrêter connecter traiter exécuter \
valider vérifier lire écrire ouvrir fermer trouver accéder récupérer \
obtenir mettre payer commander réinitialiser générer importer exporter \
synchroniser initialiser authentifier \
paiement commande utilisateur compte client fichier requête demande \
réponse connexion déconnexion erreur avertissement session base données \
serveur service tâche facture livraison expédition adresse courriel \
message mot passe jeton clé accès autorisation permission rôle groupe \
membre équipe organisation projet entrée enregistrement valeur champ \
formulaire panier article produit stock prix montant somme devise remise \
statut état processus file attente délai tentative fournisseur \
abonnement licence remboursement virement carte banque paramètre \
configuration application version mise jour droit identifiant numéro \
code seconde minute heure date durée limite nombre type format liste \
résultat recherche filtre événement journal notification dossier \
répertoire chemin téléchargement envoi réception certificat \
authentification exception information page \
invalide valide vide plein actif inactif prêt disponible indisponible \
requis obligatoire inconnu inattendu incorrect correct succès échec \
impossible possible nouveau nouvel nouvelle nombreux nombreuses \
chargement synchronisation arrêt définitivement automatiquement \
manuellement suppression création modification validation \
vérification inscription désinscription invitation invité confirmé \
confirmation sauvegarde restauration restauré sécurité sécurisé chiffré \
déchiffré compressé attendu prévu supporté obsolète corrompu surchargé \
accessible inaccessible retour suivant précédent annuler confirmer \
refuser accepter sélectionner sélectionné choisir choisi appliqué \
appliquer défini définir paramétré programmé suspendu repris \
interrompu rétabli mémoire processeur charge temps débit taux alerte \
incident panne maintenance disponibilité performance capacité quota \
total moyenne pourcentage objet élément propriété attribut argument \
classe méthode fonction module paquet bibliothèque dépendance \
ressource verrou index schéma table migration déploiement \
environnement production développement téléphone \
transaction prestataire temporairement utilisé utiliser joindre \
joignable injoignable vidé vider confié transporteur reconnecter \
reconnecté";

const SPANISH_SMALL: &str = "\
el la los las lo un una unos unas de del al en con sin por para y e o u \
pero no sí ya es fue fueron está están estaba estaban ha han había \
habían será serán se su sus que cuando donde si muy más menos todo todos \
toda todas este esta estos estas ese esos esas durante tras desde hasta \
entre sobre hacia contra según mientras porque aunque también ni puede \
pueden debe deben vez otra otro ningún ninguna ninguno varios varias \
demasiados demasiadas pudo \
nuestro nuestra nuestros nuestras favor estar ser haber hay debería \
deberían \
sido";

const SPANISH_CONTENT: &str = "\
rechazado fallido falló creado eliminado borrado actualizado guardado \
cargado enviado recibido encontrado iniciado detenido conectado \
desconectado completado cancelado validado verificado bloqueado \
desbloqueado caducado expirado excedido superado alcanzado procesado \
ejecutado importado exportado sincronizado inicializado configurado \
pagado reembolsado autorizado aceptado abierto cerrado registrado \
denegado agregado añadido modificado autenticado activado desactivado \
ignorado programado llamado escrito copiado movido renombrado \
reemplazado renovado entregado devuelto restablecido generado calculado \
publicado existe existen falta faltan coincide coinciden intente \
inténtelo nuevamente crear eliminar guardar cargar enviar recibir \
iniciar detener conectar procesar ejecutar reintentar validar verificar \
leer escribir abrir cerrar encontrar acceder obtener actualizar pagar \
restablecer generar \
pago pedido orden usuario cuenta cliente archivo fichero carpeta ruta \
solicitud petición respuesta conexión conexiones error errores \
advertencia aviso información sesión base datos servidor servicio tarea \
factura envío entrega dirección correo electrónico mensaje notificación \
contraseña clave certificado acceso permiso rol grupo miembro equipo \
proyecto organización registro valor campo formulario página proceso \
cola tiempo espera intento evento configuración parámetro aplicación \
versión actualización estado número código fecha hora segundo minuto \
límite cantidad importe monto total precio moneda descuento cupón \
carrito producto artículo existencias inventario lista resultado \
búsqueda filtro enlace suscripción licencia reembolso transferencia \
tarjeta banco proveedor autenticación excepción token \
inválido válido vacío activo inactivo listo disponible requerido \
obligatorio desconocido inesperado incorrecto correcto pendiente éxito \
correctamente exitosamente posible imposible nuevo nueva \
credencial agotado sincronización importación fallado \
permanentemente automáticamente manualmente usado utilizado alcanzable \
eliminación creación modificación validación verificación inscripción \
invitación invitado confirmado confirmación copia respaldo restauración \
restaurado seguridad seguro cifrado descifrado comprimido esperado \
previsto soportado compatible obsoleto dañado corrupto sobrecargado \
accesible inaccesible siguiente anterior cancelar confirmar rechazar \
aceptar seleccionar seleccionado elegir aplicado aplicar definido \
definir suspendido reanudado interrumpido memoria procesador carga \
alerta incidente fallo mantenimiento disponibilidad rendimiento \
capacidad cuota promedio porcentaje objeto elemento propiedad atributo \
argumento clase método función módulo paquete biblioteca dependencia \
recurso bloqueo índice esquema tabla migración despliegue entorno \
producción desarrollo teléfono \
transacción temporalmente contactar uso vaciado vaciar transporte \
transportista volver vuelva \
empresa caché";

const PORTUGUESE_SMALL: &str = "\
o a os as um uma de do da dos das no na nos nas em ao à com sem por pelo \
pela para e ou mas não sim já é são foi foram está estão estava será se \
seu sua seus suas que quando onde muito mais menos todo todos toda todas \
este esta durante após desde até entre sobre também nenhum nenhuma \
vários várias muitas muitos pode podem deve devem \
essa essas esse esses isso isto aos nosso nossa nossos nossas ser \
estar ter fez fazer feito pôde \
faça";

const PORTUGUESE_CONTENT: &str = "\
recusado falhou falhado criado excluído removido atualizado salvo \
guardado carregado enviado recebido encontrado iniciado parado \
conectado desconectado concluído cancelado validado verificado \
bloqueado desbloqueado expirado excedido atingido processado executado \
importado exportado sincronizado inicializado configurado pago \
reembolsado autorizado aceito aberto fechado registrado negado \
adicionado modificado autenticado ativado desativado ignorado agendado \
chamado escrito copiado movido renomeado substituído renovado entregue \
devolvido redefinido gerado calculado publicado existe existem falta \
faltam corresponde correspondem tente novamente criar excluir remover \
salvar carregar enviar receber iniciar parar conectar processar \
executar validar verificar ler escrever abrir fechar encontrar acessar \
obter atualizar pagar redefinir gerar \
pagamento pedido usuário utilizador conta cliente arquivo ficheiro \
pasta caminho solicitação requisição resposta conexão ligação erro \
aviso informação sessão banco dados servidor serviço tarefa fatura \
entrega envio endereço mensagem notificação senha chave certificado \
acesso permissão papel grupo membro equipe equipa projeto organização \
registro registo valor campo formulário página processo fila tempo \
limite tentativa evento configuração parâmetro aplicação aplicativo \
versão atualização estado número código hora segundo minuto quantidade \
montante total preço moeda desconto cupom carrinho produto item estoque \
lista resultado busca pesquisa filtro assinatura licença reembolso \
transferência cartão fornecedor autenticação exceção token \
inválido válido vazio ativo inativo pronto disponível indisponível \
obrigatório desconhecido inesperado incorreto correto pendente sucesso \
falha esgotado possível impossível \
credencial cadastrado cadastro cadastrar sincronização importação \
encerrar tentar permanentemente automaticamente manualmente usado \
utilizado exclusão criação modificação validação verificação inscrição \
convite convidado confirmado confirmação cópia backup restauração \
restaurado segurança seguro criptografado compactado esperado previsto \
suportado compatível obsoleto corrompido sobrecarregado acessível \
inacessível próximo anterior cancelar confirmar recusar aceitar \
selecionar selecionado escolher aplicado aplicar definido definir \
suspenso retomado interrompido restabelecido memória processador carga \
alerta incidente manutenção disponibilidade desempenho capacidade cota \
média porcentagem objeto elemento propriedade atributo argumento \
classe método função módulo pacote biblioteca dependência recurso \
bloqueio índice esquema tabela migração implantação ambiente produção \
desenvolvimento telefone disponível \
novo novamente provedor transação contatar contactar temporariamente \
uso transportadora transporte limpo limpar expirar";

const ITALIAN_SMALL: &str = "\
il lo la i gli le l un uno una di del dello della dei degli delle dell \
a al allo alla ai agli alle all da dal dallo dalla dai dagli dalle dall \
in nel nello nella nei negli nelle nell con su sul sullo sulla sui \
sugli sulle sull per tra fra e ed o ma non sì già è sono era erano \
stato stata stati state sarà saranno si ci c suo sua suoi sue che \
quando dove se molto più meno tutto tutti tutta tutte questo questa \
questi queste quel quello quella quest quell durante dopo senza verso \
contro anche sempre ogni alcuni alcune altro altra altri altre può \
possono deve devono nessun nessuno nessuna troppi troppe \
ha hanno essere dovrebbe dovrebbero nostro nostra nostri nostre corso \
tuo tua tuoi tue";

const ITALIAN_CONTENT: &str = "\
rifiutato fallito creato eliminato cancellato rimosso aggiornato salvato \
caricato inviato ricevuto trovato avviato fermato interrotto connesso \
disconnesso completato annullato validato verificato bloccato \
sbloccato scaduto superato raggiunto elaborato eseguito importato \
esportato sincronizzato inizializzato configurato pagato rimborsato \
autorizzato accettato aperto chiuso registrato riuscito negato aggiunto \
modificato autenticato attivato disattivato ignorato pianificato \
chiamato scritto copiato spostato rinominato sostituito rinnovato \
consegnato spedito restituito reimpostato generato calcolato \
pubblicato esiste esistono manca mancano mancante corrisponde \
corrispondono riprova riprovare creare eliminare salvare caricare \
inviare ricevere avviare fermare connettere elaborare eseguire validare \
verificare leggere scrivere aprire chiudere trovare accedere ottenere \
aggiornare pagare reimpostare generare \
pagamento ordine utente account conto cliente file cartella percorso \
richiesta risposta connessione errore avviso avvertenza informazione \
sessione database server servizio attività fattura consegna spedizione \
indirizzo messaggio notifica password chiave certificato accesso \
permesso autorizzazione ruolo gruppo membro squadra progetto \
organizzazione voce record valore campo modulo pagina processo coda \
tempo tentativo evento registro configurazione parametro applicazione \
versione aggiornamento numero codice data secondo minuto limite \
quantità importo totale prezzo valuta sconto carrello prodotto articolo \
magazzino elenco lista risultato ricerca filtro collegamento \
abbonamento licenza rimborso bonifico carta banca fornitore \
autenticazione eccezione token \
valido vuoto attivo inattivo pronto disponibile indisponibile \
richiesto obbligatorio sconosciuto inatteso imprevisto errato corretto \
successo impossibile possibile nuovo nuovamente \
credenziale corrispondente dato salvataggio caricamento \
sincronizzazione importazione chiusura effettuato permanentemente \
automaticamente manualmente usato utilizzato raggiungibile \
irraggiungibile eliminazione creazione modifica convalida verifica \
iscrizione invito invitato confermato conferma copia backup ripristino \
ripristinato sicurezza sicuro cifrato compresso previsto atteso \
supportato compatibile obsoleto danneggiato corrotto sovraccarico \
accessibile inaccessibile successivo precedente annullare confermare \
rifiutare accettare selezionare selezionato scegliere applicato \
applicare definito definire sospeso ripreso memoria processore carico \
allarme incidente guasto manutenzione disponibilità prestazioni \
capacità quota media percentuale oggetto elemento proprietà attributo \
argomento classe metodo funzione pacchetto libreria dipendenza risorsa \
blocco indice schema tabella migrazione distribuzione ambiente \
produzione sviluppo telefono ricezione \
transazione contattare temporaneamente uso affidato corriere svuotato \
svuotare invio \
accedi controlla inserisci contatta attendi aggiorna";

const DUTCH_SMALL: &str = "\
de het een en of maar niet geen voor van met zonder bij naar uit op aan \
in over onder door tegen om tot is zijn was waren wordt worden werd \
werden heeft hebben had kan kon kunnen moet moeten zal zou al nog ook \
als hoe wanneer omdat dat dit deze die er hier daar nu dan toch alle \
alles opnieuw tijdens na sinds per uw u we te veel \
mag mogen jouw je dus wel";

const DUTCH_CONTENT: &str = "\
geweigerd mislukt aangemaakt gemaakt verwijderd bijgewerkt opgeslagen \
geladen verzonden verstuurd ontvangen gevonden gestart gestopt \
verbonden verbroken voltooid geannuleerd gevalideerd gecontroleerd \
geverifieerd geblokkeerd ontgrendeld verlopen overschreden bereikt \
verwerkt uitgevoerd geïmporteerd geëxporteerd gesynchroniseerd \
geïnitialiseerd geconfigureerd betaald terugbetaald geautoriseerd \
geaccepteerd geopend gesloten geregistreerd geslaagd toegevoegd \
gewijzigd geauthenticeerd geactiveerd gedeactiveerd genegeerd gepland \
aangeroepen gelezen geschreven gekopieerd verplaatst hernoemd vervangen \
vernieuwd geleverd geretourneerd gereset gegenereerd berekend \
gepubliceerd bestaat bestaan ontbreekt ontbreken overeen probeer later \
aanmaken verwijderen opslaan laden verzenden starten stoppen verbinden \
verwerken uitvoeren valideren controleren lezen schrijven openen \
sluiten vinden ophalen bijwerken betalen resetten genereren \
betaling bestelling gebruiker account rekening klant bestand verzoek \
aanvraag antwoord verbinding fout waarschuwing sessie database server \
dienst taak factuur levering verzending adres bericht melding \
wachtwoord token sleutel certificaat toegang machtiging rechten groep \
organisatie project record waarde formulier pagina proces wachtrij \
poging gebeurtenis logboek configuratie instelling parameter applicatie \
versie status nummer code datum seconde minuut limiet aantal bedrag \
totaal valuta korting winkelwagen product artikel voorraad lijst \
resultaat zoekopdracht filter abonnement licentie terugbetaling \
overboeking leverancier authenticatie uitzondering informatie gegevens \
succesvol ongeldig geldig leeg actief inactief gereed beschikbaar \
onbeschikbaar vereist verplicht onbekend onverwacht onjuist juist \
mogelijk onmogelijk nieuw \
combinatie mailadres emailadres opgegeven loginpoging inlogpoging \
inloggegevens gebruikersaccount betaaldienst synchronisatie proberen \
veld ingelogd uitgelogd inloggen uitloggen maken permanent automatisch \
handmatig verwijdering wijziging validatie verificatie registratie \
uitnodiging uitgenodigd bevestigd bevestiging kopie herstel hersteld \
beveiliging beveiligd versleuteld gecomprimeerd verwacht ondersteund \
verouderd beschadigd overbelast toegankelijk ontoegankelijk volgende \
vorige annuleren bevestigen weigeren accepteren selecteren \
geselecteerd kiezen toegepast toepassen gedefinieerd gepauzeerd hervat \
onderbroken geheugen processor belasting storing onderhoud \
beschikbaarheid prestaties capaciteit quotum gemiddelde percentage \
object element eigenschap attribuut argument klasse methode functie \
module pakket bibliotheek afhankelijkheid bron vergrendeling index \
schema tabel migratie uitrol omgeving productie ontwikkeling telefoon \
transactie bereiken bereikbaar onbereikbaar tijdelijk gebruik gebruikt \
gebruiken zending overgedragen vervoerder geleegd legen \
betaalprovider";

const NAME_LIKE_WORDS_OF_OTHER_LANGUAGES: &[&str] = &[
    "allen", "campos", "carta", "conte", "conti", "das", "han", "neuer", "secondo", "sem", "van",
    "vos",
];

const GERMAN_FORMAL_PRONOUNS: &str = "sie ihnen ihr ihre ihren ihrem ihrer ihres";

const MIN_BASE_LENGTH: usize = 4;
const MIN_COMPOUND_PART_LENGTH: usize = 5;

/// Longest word read as another language's (`MAX_WORD_LENGTH_OF_OTHER_LANGUAGES`).
pub const MAX_WORD_LENGTH_OF_OTHER_LANGUAGES: usize = 64;

const JAPANESE_PARTICLES: &str = "の が を に で は と も へ や か な";

const JAPANESE_WORDS: &str = "\
しました されました しています されています している されている した \
された する される して します しない しません しませんでした \
されません されませんでした されていません できません できませんでした \
できない できます できました ません ました です でした ます ありません \
ではありません ない ある あります いません いる います ください \
してください 済み から まで など ため として について による により \
での への との には では とは にも でも ことができません \
ことができませんでした \
見つかりません 見つかりませんでした 切れました 切れています 正しく \
多すぎます 一致しません 存在しません 存在しない 予期しない \
ユーザー ユーザ アカウント ファイル リクエスト レスポンス エラー \
ワーニング パスワード トークン セッション データベース データ サーバー \
サーバ サービス ジョブ キュー タスク タイムアウト ログイン ログアウト \
サインイン サインアップ メール メッセージ キャッシュ ストレージ \
バケット ログ イベント カード キャンセル リトライ クライアント \
ブラウザ ブラウザー ページ フォーム ワーカー スレッド プロセス メモリ \
ディスク ネットワーク ホスト ポート アプリケーション アプリ プロバイダー \
プロバイダ レコード キー エンドポイント サブスクリプション ライセンス \
ステータス アクセス グループ ロール オーダー コード ロック アンロック \
クリア リセット インストール アップデート バージョン ダウンロード \
アップロード インポート エクスポート コピー フォルダ フォルダー \
ディレクトリ パス クエリ テーブル カラム インデックス スキーマ \
トランザクション コミット ロールバック デッドロック コネクション \
ソケット プロトコル ヘッダー ヘッダ パラメータ パラメーター オプション \
フィールド バリデーション フォーマット サイズ レート リミット クォータ \
ヘルスチェック メトリクス トレース デバッグ アラート インシデント \
メンテナンス デプロイ ビルド リリース コンテナ ノード クラスター \
クラスタ インスタンス リージョン プロキシ ゲートウェイ ドメイン \
ハッシュ ペイロード ウェブフック コールバック リダイレクト クッキー \
デバイス プラットフォーム プッシュ プラン インボイス クーポン ポイント \
カート チェックアウト メンバー \
支払い 支払 決済 注文 顧客 要求 応答 接続 切断 警告 失敗 成功 完了 \
開始 終了 停止 起動 作成 削除 更新 保存 読み込み 書き込み 送信 受信 \
取得 検索 処理 実行 登録 認証 認可 期限切れ 期限 無効 有効 不正 拒否 \
承認 許可 権限 設定 初期化 同期 再試行 試行 回数 上限 超過 到達 請求 \
請求書 返金 銀行 口座 振込 配送 配達 発送 出荷 返品 住所 通知 不明 \
正常 異常 中止 取り消し 取消 確認 検証 変更 追加 処理中 実行中 接続中 \
送信中 送信済み 発生 例外 一覧 情報 詳細 結果 状態 時間 時刻 日時 \
番号 件数 金額 商品 在庫 在庫切れ 入力 出力 項目 必須 形式 不足 \
読み取り 一致 記録 秒後 分後 呼び出し 証明書 暗号化 署名 割引 値引き \
利用 利用者 会員 管理者 ログイン中 再起動 再送信 再接続 無効化 有効化 \
この その 新しい 新しく 新規 保存中 読み込み中 更新中 起動中 停止中 \
同期中 検索中 作成中 削除中 受信中 取得中 通信中 メンテナンス中 \
もう一度 再ログイン 中断 再開 一時停止 復元 バックアップ セキュリティ \
圧縮 想定 対応 非対応 古い 破損 過負荷 利用可能 利用不可 確定 選択 \
適用 定義 負荷 障害 保守 可用性 性能 パフォーマンス 容量 割り当て 平均 \
割合 オブジェクト 要素 プロパティ 属性 引数 クラス メソッド 関数 \
モジュール パッケージ ライブラリ 依存関係 リソース マイグレーション \
環境 本番 開発 テスト 電話番号 \
取引 一時的 一時的に 既に すでに 使用 使用中 業者 配送業者 引き渡し \
引き渡 再度 \
アドレス メールアドレス";

// ============================================================================
// English vocabulary (`CodeWords.ts`)
// ============================================================================

const FUNCTION_WORDS: &str = "\
a about above according across after afterwards again against ago ahead \
all almost alone along already also although always am among amongst an \
and another any anybody anymore anyone anything anyway anywhere apart are \
around as aside at away back be because become becomes been before \
beforehand behind being below beneath beside besides between beyond both \
but by can cannot could did do does doing done down during each either \
else elsewhere enough even ever every everybody everyone everything \
everywhere except few for former formerly from further furthermore had has \
have having he hence her here hereby herein hers herself him himself his how \
however i if in indeed inside instead into is it its itself just last \
latter least less let like likely many me meanwhile mine more moreover most \
mostly much must my myself namely neither never nevertheless next no nobody \
none nonetheless noone nor not nothing now nowhere of off often on once one \
ones only onto or other others otherwise ought our ours ourselves out \
outside over overall own per perhaps please quite rather same several shall \
she should since so some somebody somehow someone something sometime \
sometimes somewhat somewhere soon still such than that the their theirs them \
themselves then thence there thereafter thereby therefore therein thereupon \
these they this those though through throughout thru thus to together too \
toward towards under underneath unless unlike until unto up upon us very \
via was we well were what whatever when whence whenever where whereafter \
whereas whereby wherein whereupon wherever whether which whichever while \
whither who whoever whole whom whomever whose why will with within without \
would yet you your yours yourself yourselves \
aren't can't couldn't didn't doesn't don't hadn't hasn't haven't he's i'd \
i'll i'm i've isn't it's let's mustn't needn't shan't she's shouldn't \
that's there's they'd they'll they're they've wasn't we'd we'll we're \
we've weren't what's where's who's won't wouldn't you'd you'll you're \
you've";

const ACTIONS: &str = "\
abort accept access acknowledge acquire act activate add adjust admit \
advance aggregate alert allocate allow alter analyse analyze anonymize \
answer append apply approve archive arrive ask assert assign attach attempt \
audit authenticate authorize autoscale back backfill backup ban batch begin \
bill bind block boot bootstrap bounce break broadcast browse buffer build \
bump bundle buy cache calculate call cancel capture change charge check \
checkout claim clean cleanup clear click clone close collapse collect \
combine come commit compact compare compile complain complete compress \
compute concatenate configure confirm connect consume contact contain \
continue convert copy correct count crash crawl create cut deactivate \
deallocate debit debug decide declare decline decode decommission \
decompress decrease decrement decrypt deduplicate default defer define \
degrade delay delete deliver deny deploy deprecate dequeue derive describe \
deserialize destroy detach detect diff disable disallow discard disconnect \
discover dismiss dispatch display dispose distribute divide download drain \
drop dump duplicate edit eject elevate email embed emit empty enable encode \
encrypt end enforce enqueue enrich enroll ensure enter enumerate error \
escalate escape estimate evaluate evict exceed exchange exclude execute \
exist exit expand expect expire explain export expose extend extract fail \
fall fetch fill filter finalize find finish fire fix flag flip flush \
follow force fork format forward free freeze fulfil fulfill gather generate \
get give go grant group guard halt handle hang hash have heal hide hit hold \
host identify idle ignore import include increase increment index infer \
inform ingest inherit init initialise initialize inject insert inspect \
install instantiate interrupt invalidate invite invoice invoke isolate \
issue iterate join keep kick kill land launch leak lease leave lend limit \
link list listen load locate lock log login logout look lookup loop lose \
make manage map mark mask match measure merge migrate mint mirror miss \
modify monitor mount move multiply mute name navigate need nest normalize \
notify observe obtain occur offer omit onboard open optimize order output \
overflow overload override overwrite own pack page paginate panic park \
parse pass patch pause pay perform permit persist pick ping pin place plan \
play poll pop populate post precompute prefetch prepare preserve press \
prevent print prioritize proceed process produce profile promote prompt \
propagate protect provide provision proxy prune publish pull purchase purge \
push put query queue quit raise rank rate reach read rebalance reboot \
rebuild recalculate receive recompute reconcile reconnect record recover \
recreate redact redeem redeploy redirect reduce refer refetch refresh \
refund refuse register reindex reject release reload remind remove rename \
render renew reopen reorder repair repeat replace replay replicate reply \
report request require reschedule reserve reset resize resolve respond \
restart restore restrict resume retain retire retrieve retry return reuse \
revert review revoke rewrite roll rollback rotate route run sample sanitize \
save scale scan schedule score scrape scrub search seed seek select sell \
send serialize serve set settle setup share ship shrink shut shutdown sign \
signin signout signup simulate size skip sleep slice snapshot sort spawn \
specify split spool stage stall start stash stop store stream strip submit \
subscribe succeed suggest summarize supply support suspend swap switch sync \
synchronize tag take tap terminate test throttle throw tick time timeout \
toggle tokenize touch trace track trade transcode transfer transform \
translate transmit trigger trim truncate trust try tune turn unarchive \
unassign unban unblock undo unhide uninstall unlink unload unlock unmount \
unmute unpack unpause unpin unpublish unregister unschedule unset \
unsubscribe unsuspend unwrap update upgrade upload upsert use validate \
verify view visit void wait wake walk want warm warn watch wipe withdraw \
work wrap write yield zip \
found ate began begun bit blew blown bought bound bred brought built burnt caught \
chose chosen came dealt drew drawn drove driven fed fell felt flew flown \
forbade forbidden forgot forgotten froze frozen gave given got gotten gone \
grew grown had heard held hid hidden hung kept knew known laid led left \
lent lost made meant met paid ran rebuilt redone rerun resent rewritten \
rewrote said sat saw seen sent shook shot shown shrank shrunk slept slid \
sold sought spent spoke spoken spun stole stolen stood stuck swept swung \
taken taught thought threw thrown told took tore torn understood undid \
undone went withdrew woke woken won wore worn wound wrote written";

const THINGS: &str = "\
access account acl action activity adapter address admin administrator \
agent aggregate alarm alert algorithm alias allocation allowance amount \
analysis analytics annotation answer app appliance application appointment \
approval archive area argument array article artifact asset assignment \
attachment attempt attribute audience audit auth authentication author \
authorization authority autoscaler avatar backend backlog backoff backup \
badge balance bandwidth bank banner barcode base baseline batch beacon \
benchmark beta bid billing bin binary binding bit blob block blog board \
body bonus booking bookmark boot bot bound boundary box branch breakpoint \
broker browser bucket budget buffer bug build bundle burst business button \
byte cache calendar call callback campaign cap capacity card cart catalog \
category cause cell certificate chain challenge change channel chapter \
character charge chart chat check checkbox checkout checkpoint checksum \
child chunk cipher claim class clause client clip clock cluster code codec \
collection collector column command comment commit company compiler \
component condition config configuration conflict connection connector \
consent console constraint consumer contact container content context \
contract control controller conversation cookie copy core cost count \
counter country coupon course credential credit criteria cron cursor \
customer cycle daemon dashboard data database dataset date day deadline \
deal debit debt decision default delay delivery delta demand dependency \
deployment deposit descriptor design destination detail detector device \
diagnostic dialog diff digest dimension directory discount disk dispatch \
display distribution doc document domain download draft driver duration \
edge editor effect element email embed emitter employee endpoint engine \
entity entry environment epoch error escalation estimate event evidence \
example exception exchange executor exit expiration expiry export \
expression extension factor factory failure fault feature fee feed \
feedback field file filter fingerprint firewall firmware flag fleet flow \
folder font footer form format formula frame framework frequency function \
fund gateway generation generator gift goal grade graph grid group guard \
guest guide handle handler handshake hash header heap heartbeat height help \
hint history hit hook host hostname hour id identifier identity image \
impact implementation import incident index info information \
infrastructure input insight instance instruction integration intent \
interface interval invitation invite invoice issue item iteration job \
journal key keyword kind label lag language latency layer layout lead \
lease ledger length level library license lifecycle limit line link list \
listener literal load loan locale location lock log logger login logo \
lookup loop machine mail mailbox maintenance manager manifest map mapping \
margin market mask master match matrix maximum media member membership \
memory menu merchant message meta metadata meter method metric middleware \
migration milestone minimum minute mirror mode model module moment monitor \
month mount namespace network node note notice notification number object \
offer offset onboarding operation operator option order organization \
origin outage outcome output overflow owner package packet page pair panel \
parameter parent parser part partition partner password patch path pattern \
payload payment payout peer percent percentage period permission phase \
phone photo pin pipeline pixel placeholder plan platform player plugin pod \
point policy poll pool popup port portal position post preference prefix \
premium preview price pricing principal priority privacy probe problem \
procedure process processor product profile program progress project \
promise promo promotion prompt property protocol provider proxy publisher \
purchase purpose push quantity query question queue quota quote range rank \
rate ratio reaction reader reason receipt receiver recipient record \
redirect reference referral refund region registration registry relation \
relationship release reminder replica replication reply report repository \
request requirement reservation reset resolution resolver resource \
response restriction result retention retry revenue review revision \
reward role room root route router row rule run runtime sale sample sandbox \
scale schedule schema scope score screen script search second secret \
section sector security segment selector seller sender sensor sequence \
series server service session setting setup shard share shell shift \
shipment shipping shop shortcut signal signature site size skill slot \
snapshot socket software solution source space span spec speed spike \
sponsor spreadsheet stack stage standard state statement station statistic \
status step stock storage store story stream string style subject \
submission subscriber subscription subtotal suffix suggestion suite summary \
supplier supply support survey switch symbol sync syntax system tab table \
tag target task tax team template tenant term terminal test text theme \
thread threshold ticket tier time timeline timer timestamp timezone tip \
title token tool topic total trace track tracker trade traffic transaction \
transcript transfer transport trial trigger trip tunnel type unit update \
upgrade upload uptime usage user username value variable variant vault \
vendor version video view violation visit visitor volume voucher wallet \
warehouse warning watcher web webhook website week weight widget width \
window wizard word work worker workflow workload workspace year zone \
accountid apikey appid authtoken backend checkout clientid codebase \
dataset datetime deviceid downstream email endpoint eventloop filename \
filepath filesystem frontend healthcheck hostname keyspace lifecycle \
linenumber login logout metadata middleware namespace orderid passcode \
passkey password pathname payload projectid requestid runtime sessionid \
spanid statuscode subdomain tenantid timestamp traceid upstream userid \
username userinfo uuid webhook whitelist blacklist allowlist denylist";

const STATES: &str = "\
abnormal absent active actual additional alive allowed alternate \
anonymous applicable approved archived assigned async asynchronous \
attached automatic available average bad banned basic beta big binary \
blank blocked boolean broken busy canceled cancelled certain cheap clean \
clear closed cold common compatible complete completed compressed \
concurrent confidential confirmed conflicting connected consistent \
constant corrupt corrupted critical current custom daily dead deep default \
degraded delayed deleted dependent deprecated detached different digital \
direct dirty disabled disconnected done double draft dry duplicate dynamic \
early easy effective elevated empty enabled encrypted entire equal \
essential exact excessive exclusive existing expected expensive \
experimental expired explicit external extra failed fake false fast fatal \
final fine finished first fixed flaky flat foreign formal fresh frozen full \
future generic global good graceful green handled hard healthy heavy hidden \
high hot huge idle illegal immediate inactive incoming incomplete incorrect \
independent individual initial inner insecure insufficient intermediate \
internal invalid known large last late latest legacy legal limited linear \
live local locked logical long loose lost low main major malformed manual \
mandatory matching max maximum medium min minimal minimum minor missing \
mixed mobile modern monthly multiple mutable native negative nested new \
next nominal normal null numeric offline old online open optional orange \
ordinary orphan outbound outdated outer outgoing overdue paid parallel \
partial passive past paused pending permanent persistent personal physical \
plain popular positive possible premium present previous primary prior \
private processed production proper protected public quick random raw \
readonly ready real recent recoverable recurring red redundant regular \
rejected related relative reliable remote removed repeated required \
reserved resolved restricted retryable reverse running safe same scheduled \
secondary secure selected sensitive separate sequential serial short silent \
similar simple single slow small soft sorted special specific stable stale \
standard static sticky stopped strict strong subsequent successful \
sufficient suspended suspicious synchronous temporary throttled timed total \
transient trusted unable unauthenticated unauthorized unavailable \
unchanged undefined unexpected unhandled unhealthy unique unknown unlimited \
unpaid unread unreachable unresolved unsafe unsupported unused unusual \
unverified upcoming upper urgent usable used valid verbose verified \
virtual visible warm weak weekly wrong yearly yellow zero \
already anew completely correctly currently directly eventually exactly \
fully immediately incorrectly instantly manually newly nearly only \
partially possibly previously properly quickly really recently \
repeatedly safely slowly successfully temporarily unexpectedly \
unsuccessfully";

const MEASURES: &str = "\
ms millisecond microsecond nanosecond sec secs second minute min mins hour \
hr hrs day week month year today tomorrow yesterday tonight now later \
earlier soon morning afternoon evening night weekend daily hourly weekly \
monthly annual annually kb kib mb mib gb gib tb tib pb byte kilobyte \
megabyte gigabyte bps kbps mbps gbps pct rpm rps qps tps hz khz mhz ghz utc \
gmt am pm monday tuesday wednesday thursday friday saturday sunday january \
february march april may june july august september october november \
december first second third fourth fifth sixth seventh eighth ninth tenth \
zero one two three four five six seven eight nine ten eleven twelve \
twenty thirty forty fifty hundred thousand million billion half double \
triple single once twice";

const SOFTWARE_WORDS: &str = "\
able absolute accessible accidental accumulate accuracy accurate \
ack acked adaptive addition adjustment admission advanced advice affect \
affected agree aggregation alarm allowlist alpha alright alternative \
ambiguous amend anomaly announce announcement anonymous anticipate \
apparent appear appearance appropriate approximate arbitrary arrival \
aspect assume asterisk attention authenticity authoritative autocomplete \
autoscaling availability avoid aware awaiting backward balancer bare \
barrier bearer behaviour behavior belong benefit best better bidirectional \
blocker boolean bootstrapper bottleneck bounce boundaries brand breach \
breaker brief broken buffered bulk burn bypass calculation calendar cap \
capability card carrier cascade case cast catch caught cent cert certs \
chained characteristic charset checklist choice choose circuit circular \
cleaner cleanup clientside clock coalesce cold collision combination \
comma common compact comparison compatibility compensation competing \
complex compliance comply composite compose comprehensive computation \
concern concurrency confidence confirmation conjunction consecutive \
consensus consequence consistency constraint construct consult contention \
contributor conversion cooldown coordinate coordinator correlation \
corruption counterpart coverage crash creation credentials crypto cyclic \
dangling db dbs deadlock dealer debounce decimal declaration decrement \
dedupe deep defect deferred deficit definition degradation del delimiter \
demo denial dependency depth descendant description deserialization \
detection deterministic difference digit dimension nonexistent \
disaster discrepancy discovery dispute distinct distributed downgrade \
downtime draw drift dropdown dup duplex durable eager efficient elapsed \
eligible eligibility embedded emergency encounter encryption enrollment \
enterprise envelope ephemeral erasure escrow evaluation eviction exact \
exhaust exhausted executable execution exist existence exit expectation \
expensive explanation exponential expression extensible factor fallback \
false far fatal favorite feasible fence fetcher filler fixture flakiness \
flight fluent footprint forbid forbidden forcibly forecast forget fraction \
fragment fraud frontend fulfillment funnel gap garbage gauge great greater \
guarantee guardrail half handoff happen hard hardware head health helper \
hierarchy histogram home hop horizontal hotfix hourly human hybrid \
idempotency idempotent identical implement implicit impossible improve \
inbound inconsistent incremental indicator inference infinite ingestion \
inline insight inspection install instance integrity intel interaction \
interactive interrupted interval introspection intrusion inventory \
investigation irregular irrelevant isolation item jitter jump keepalive \
kernel kill kind knowledge latest leader leak learn leftover legitimate \
lightweight liveness localhost locator lockout longest lookahead loss \
lower magic malicious malware manifest manipulation marketplace \
materialize maximal measurement mechanism mention merger mesh mid middle \
migrate milestone mirror misc mismatch mitigation modal modification \
moderate modular monotonic multipart multiplier mutation nack native \
near necessary negotiation net neutral nonce noop normalize notable \
novel nullable objective obsolete occurrence odd offline ongoing opaque \
operational opportunity opt optimistic optimization ordinal origin \
orphaned outlier overflow overhead overview pagination pair paste peak \
penalty percentile perimeter permission persistence person pessimistic \
phishing pinned playbook plural poison policy portable precision \
predicate prediction preferred prefetch premium preprocess prerequisite \
presence prevention primitive principle privilege proactive probability \
procedure proceed proposal prototype provenance proximity pseudo purge \
qualifier quarantine quick quorum race rack radius ranking rare raw \
reachable readiness realtime reauthentication rebuild recipe reclaim \
recommendation reconciliation recovery recursion recursive redundancy \
refresh refusal regression reject rejection relay relevant reliability \
remainder remediation remember repeatable replacement representation \
reproduce reputation reseller residual resilience resilient resolve \
responder responsive restart retention reusable risk robust rollout \
rollup rotation round rounding runbook runner safeguard sanity saturation \
say scalable scarce scenario schedule scheduler scrubbing seamless \
seasonal secondary self semantic sensible sensitivity sentinel serverless \
severity shadow shed shortage sibling sidecar silence simulation singular \
skew sla slo slug smoke snooze solve sound sparse spillover stack stale \
star stars startup stat stateful stateless stats steady sticky \
storm strategy stress structure stub success suffix suitable \
superseded supported surge suspicious sustained sweep swarm synthetic \
tail tamper teardown technical telemetry tell temporal tenancy testing \
threat throughput thumbnail tolerance toolbox top topology total \
traceroute transactional transient transparent trap treatment triage \
trivial truncation tunnel twofold unattended unbounded underlying \
unicast unit universal unmatched unsent unterminated upfront upkeep \
usability utility utilization validation validity vanish variance \
verification vertical viable violation visibility vital vulnerability \
vulnerable warmup watchlist weekly welcome whatever wildcard workaround \
wraparound yet \
acquirer authorization basket bill billing chargeback checkout cashback \
currency customer declined discount dispute fulfil installment invoice \
issuer ledger loyalty merchant order paid payer payment payout pos \
prepaid purchase receipt refund remittance renewal reorder retail \
settlement shipping sku statement stock store subscription subtotal \
surcharge tax tip transaction transfer trial vat voucher wallet \
address avatar birthday city country email firstname fullname gender \
lastname locale nickname phone postcode profile region street surname \
timezone title zip zipcode \
assistant completion constructor cmd decorator direction discriminator \
due embedding establish exclusion fractional glob greeting inference \
instrument instrumentation interceptor iterable junction math mock msg \
normalization orm propagator retrieval scalar scheme see serializable \
side str sure tree vector verbatim \
goes went gone ids pids uids know hand explode episode cloud markdown \
stringify screenshot observability parentheses non auto ops req";

const TECHNOLOGY: &str = "\
api apis sdk cli gui ui ux url urls uri urn http https http2 http3 grpc \
rest restful graphql soap websocket websockets tcp udp ip ipv4 ipv6 icmp \
dns dhcp ntp tls ssl ssh sftp ftp smtp imap mime json jsonl ndjson xml \
yaml yml toml csv tsv html css js ts jsx tsx mjs cjs sql nosql pdf png jpg \
jpeg gif svg webp ico mp4 mp3 wav zip gzip tar tgz base64 base32 utf utf8 \
utf16 ascii unicode hex uuid guid ulid jwt jws jwe jwk jwks oauth oauth2 \
oidc saml sso ldap mfa otp totp hotp rsa ecdsa aes sha sha1 sha256 sha512 \
md5 hmac pem der x509 csr crl ocsp cors csrf xss waf cdn vpn nat lan wan \
vlan cpu gpu ram ssd hdd io os vm vms vps k8s dev prod staging qa uat ci \
cd src lib dist bin tmp etc usr \
select insert upsert from where join inner outer cross having asc desc \
distinct union intersect returning savepoint truncate alter \
nil nan infinity true false yes ok okay void struct enum tuple dict \
dictionary bool int integer float decimal bigint char regex regexp typeof \
instanceof func fn lambda closure async await coroutine goroutine mutex \
semaphore atomic volatile const var getter setter param params arg args \
argv env stdin stdout stderr errno sigterm sigint sigkill sighup segfault \
assertion stacktrace traceback iterator \
econnrefused econnreset econnaborted etimedout esockettimedout enotfound \
eaddrinuse eaddrnotavail epipe enoent eacces eperm emfile enfile \
ehostunreach enetunreach enetdown eexist eisdir enotdir enotempty einval \
enomem eagain ewouldblock eproto ecanceled eai etimeout eservfail \
getaddrinfo nosuchname \
trace debug info notice warn warning err error crit critical fatal panic \
emerg alert ok fail failure success \
redacted hashed masked scrubbed";

const PRODUCTS: &str = "\
kubernetes kubectl helm docker podman containerd nginx haproxy envoy istio \
linux unix macos ios android chrome chromium firefox safari node nodejs \
deno npm yarn pnpm python pip java jvm kotlin scala golang php dotnet \
csharp typescript javascript elixir erlang haskell react vue angular \
svelte nextjs nuxt express fastify koa nestjs django flask fastapi rails \
laravel symfony spring hibernate aspnet aws gcp azure s3 sqs sns ses ec2 \
ecs eks fargate rds lambda dynamodb kinesis cloudwatch cloudfront route53 \
iam kms sts vpc elb alb nlb bigquery pubsub gcs firestore firebase \
cosmosdb postgres postgresql pg mysql mariadb sqlite mongodb mongo redis \
valkey memcached cassandra scylla clickhouse elasticsearch opensearch solr \
kafka \
rabbitmq amqp nats mqtt zeromq zookeeper etcd consul terraform ansible \
pulumi stripe paypal braintree adyen klarna twilio sendgrid mailgun \
mailchimp slack discord teams zoom github gitlab bitbucket jira confluence \
notion trello okta auth0 cognito keycloak google microsoft amazon facebook \
twitter linkedin whatsapp telegram cloudflare akamai fastly vercel netlify \
heroku digitalocean linode openai anthropic gpt chatgpt llm llms ai ml \
huggingface ollama sentry datadog newrelic splunk grafana prometheus loki \
zipkin opentelemetry otel otlp oneuptime pagerduty opsgenie webpack vite \
babel eslint jest mocha cypress playwright puppeteer selenium axios lodash \
prisma typeorm sequelize knex mongoose oracle mssql odbc jdbc snmp syslog \
cron systemd wasm webassembly proxmox vmware vcenter openstack ceph \
mattermost expo git rpc sms iso iot cname dnssec scim irc mcp";

const NAME_LIKE_WORDS_LIST: &str = "\
april august banks bill carter cassandra dev fields fuller green grant \
harding holder hooker hopper hung june lan lander lister long mark \
masters max may mayer min packer page park parker ping porter post price \
ram sellers short turner walker weber webber will constant";

const NAME_LIKE_ACRONYMS_LIST: &[&str] = &["dev", "lan", "max", "min", "ping", "post", "ram"];

const PREFIXES: &[&str] = &[
    "auto", "cross", "de", "dis", "inter", "mis", "multi", "non", "out", "over", "post", "pre",
    "re", "self", "semi", "sub", "super", "un", "under",
];

const NEVER_KEPT_LIST: &[&str] = &[
    "depressed",
    "depressing",
    "disabilities",
    "disability",
    "disorder",
    "disorders",
    "overweight",
    "underweight",
    "unwell",
];

const MIN_PREFIXED_LENGTH: usize = 4;
const MIN_STEM_LENGTH: usize = 3;

struct LanguageWords {
    small: HashSet<&'static str>,
    content: HashSet<&'static str>,
    endings: &'static [(&'static str, &'static str)],
}

struct Vocabularies {
    code_vocabulary: HashSet<&'static str>,
    inflected_words: HashSet<&'static str>,
    inflected_technology: HashSet<&'static str>,
    technology_names: HashSet<&'static str>,
    name_like_words: HashSet<&'static str>,
    name_like_acronyms: HashSet<&'static str>,
    never_kept: HashSet<&'static str>,
    name_like_other: HashSet<&'static str>,
    german_noun_words: HashSet<&'static str>,
    german_formal_pronouns: HashSet<&'static str>,
    languages: HashMap<CodeWordLanguage, LanguageWords>,
    japanese_particles: HashSet<&'static str>,
    japanese_words: HashSet<&'static str>,
    japanese_lengths_by_first: HashMap<char, Vec<usize>>,
}

fn words_of(lists: &[&'static str]) -> HashSet<&'static str> {
    let mut set = HashSet::new();
    for list in lists {
        for word in list.split(' ') {
            if !word.is_empty() {
                set.insert(word);
            }
        }
    }
    set
}

fn vocab() -> &'static Vocabularies {
    static VOCAB: OnceLock<Vocabularies> = OnceLock::new();
    VOCAB.get_or_init(|| {
        let code_vocabulary = words_of(&[
            FUNCTION_WORDS,
            ACTIONS,
            THINGS,
            STATES,
            MEASURES,
            SOFTWARE_WORDS,
            TECHNOLOGY,
            PRODUCTS,
        ]);
        let inflected_words = words_of(&[ACTIONS, THINGS, STATES, MEASURES, SOFTWARE_WORDS]);
        let inflected_technology = words_of(&[TECHNOLOGY, PRODUCTS])
            .into_iter()
            .filter(|w| w.len() >= 4)
            .collect();
        let technology_names = words_of(&[PRODUCTS]);
        let name_like_words = words_of(&[NAME_LIKE_WORDS_LIST]);
        let name_like_acronyms: HashSet<&'static str> =
            NAME_LIKE_ACRONYMS_LIST.iter().copied().collect();
        let never_kept: HashSet<&'static str> = NEVER_KEPT_LIST.iter().copied().collect();
        let name_like_other: HashSet<&'static str> =
            NAME_LIKE_WORDS_OF_OTHER_LANGUAGES.iter().copied().collect();
        let german_noun_words = words_of(&[GERMAN_NOUNS, GERMAN_LOANWORDS]);
        let german_formal_pronouns = words_of(&[GERMAN_FORMAL_PRONOUNS]);

        let mut languages = HashMap::new();
        languages.insert(
            CodeWordLanguage::German,
            LanguageWords {
                small: words_of(&[GERMAN_SMALL]),
                content: words_of(&[GERMAN_CONTENT, GERMAN_NOUNS, GERMAN_LOANWORDS]),
                endings: &[
                    ("e", ""),
                    ("en", ""),
                    ("er", ""),
                    ("es", ""),
                    ("em", ""),
                    ("n", ""),
                    ("s", ""),
                    ("nen", ""),
                ],
            },
        );
        languages.insert(
            CodeWordLanguage::French,
            LanguageWords {
                small: words_of(&[FRENCH_SMALL]),
                content: words_of(&[FRENCH_CONTENT]),
                endings: &[
                    ("ée", "é"),
                    ("és", "é"),
                    ("ées", "é"),
                    ("s", ""),
                    ("x", ""),
                    ("e", ""),
                    ("es", ""),
                ],
            },
        );
        languages.insert(
            CodeWordLanguage::Spanish,
            LanguageWords {
                small: words_of(&[SPANISH_SMALL]),
                content: words_of(&[SPANISH_CONTENT]),
                endings: &[
                    ("a", "o"),
                    ("os", "o"),
                    ("as", "o"),
                    ("s", ""),
                    ("es", ""),
                    ("ando", "ar"),
                    ("iendo", "er"),
                    ("iendo", "ir"),
                    ("ó", "ar"),
                    ("ió", "er"),
                    ("ió", "ir"),
                ],
            },
        );
        languages.insert(
            CodeWordLanguage::Portuguese,
            LanguageWords {
                small: words_of(&[PORTUGUESE_SMALL]),
                content: words_of(&[PORTUGUESE_CONTENT]),
                endings: &[
                    ("a", "o"),
                    ("os", "o"),
                    ("as", "o"),
                    ("s", ""),
                    ("es", ""),
                    ("ões", "ão"),
                    ("ais", "al"),
                    ("eis", "el"),
                    ("íveis", "ível"),
                    ("ando", "ar"),
                    ("endo", "er"),
                    ("indo", "ir"),
                    ("ou", "ar"),
                ],
            },
        );
        languages.insert(
            CodeWordLanguage::Italian,
            LanguageWords {
                small: words_of(&[ITALIAN_SMALL]),
                content: words_of(&[ITALIAN_CONTENT]),
                endings: &[
                    ("a", "o"),
                    ("i", "o"),
                    ("e", "o"),
                    ("i", "e"),
                    ("e", "a"),
                    ("ando", "are"),
                    ("endo", "ere"),
                    ("endo", "ire"),
                    ("rsi", "re"),
                ],
            },
        );
        languages.insert(
            CodeWordLanguage::Dutch,
            LanguageWords {
                small: words_of(&[DUTCH_SMALL]),
                content: words_of(&[DUTCH_CONTENT]),
                endings: &[("e", ""), ("en", ""), ("n", ""), ("s", "")],
            },
        );

        let japanese_particles = words_of(&[JAPANESE_PARTICLES]);
        let japanese_words = words_of(&[JAPANESE_WORDS]);
        let mut japanese_lengths_by_first: HashMap<char, Vec<usize>> = HashMap::new();
        for &word in &japanese_words {
            if let Some(first) = word.chars().next() {
                let len = word.chars().count();
                let entry = japanese_lengths_by_first.entry(first).or_default();
                if !entry.contains(&len) {
                    entry.push(len);
                }
            }
        }
        for lengths in japanese_lengths_by_first.values_mut() {
            lengths.sort_by(|a, b| b.cmp(a));
        }

        Vocabularies {
            code_vocabulary,
            inflected_words,
            inflected_technology,
            technology_names,
            name_like_words,
            name_like_acronyms,
            never_kept,
            name_like_other,
            german_noun_words,
            german_formal_pronouns,
            languages,
            japanese_particles,
            japanese_words,
            japanese_lengths_by_first,
        }
    })
}

fn japanese_char_regex() -> Option<&'static Regex> {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}ー々]").ok()
    })
    .as_ref()
}

fn latin_script_word_regex() -> Option<&'static Regex> {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[\p{Script=Latin}\p{M}\p{N}'’._\-/:]+$").ok())
        .as_ref()
}

fn letter_or_mark_regex() -> Option<&'static Regex> {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[\p{L}\p{M}]").ok()).as_ref()
}

fn is_japanese_char(ch: char) -> bool {
    let mut buf = [0u8; 4];
    let s: &str = ch.encode_utf8(&mut buf);
    japanese_char_regex().is_some_and(|re| re.is_match(s))
}

fn is_letter_or_mark(ch: char) -> bool {
    let mut buf = [0u8; 4];
    let s: &str = ch.encode_utf8(&mut buf);
    letter_or_mark_regex().is_some_and(|re| re.is_match(s))
}

/// Whether `text` holds a character of the scripts Japanese is written in (`holdsJapanese`).
pub fn holds_japanese(text: &str) -> bool {
    japanese_char_regex().is_some_and(|re| re.is_match(text))
}

/// Kind of a Japanese text segment (`JapanesePartKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JapanesePartKind {
    Word,
    Particle,
    Unknown,
    Other,
}

/// One segmented part of a Japanese word (`JapanesePart`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JapanesePart {
    pub text: String,
    pub kind: JapanesePartKind,
}

/// One part of a segmented word, marked kept or masked (`WordPart`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WordPart {
    pub text: String,
    pub is_kept: bool,
}

/// Where a word stands in a template (`WordPlace`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WordPlace {
    pub at_sentence_start: bool,
}

const INSIDE_A_SENTENCE: WordPlace = WordPlace {
    at_sentence_start: false,
};

/// Segments a Japanese string into vocabulary words, particles, unknown Japanese runs, and
/// non-Japanese runs (`readJapanese`).
pub fn read_japanese(text: &str) -> Vec<JapanesePart> {
    let v = vocab();
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let count = chars.len();
    let byte_at = |idx: usize| -> usize { chars.get(idx).map(|(b, _)| *b).unwrap_or(text.len()) };
    let mut parts: Vec<JapanesePart> = Vec::new();
    let mut unknown_from: Option<usize> = None;

    let end_unknown =
        |parts: &mut Vec<JapanesePart>, unknown_from: &mut Option<usize>, at_idx: usize| {
            if let Some(from_idx) = unknown_from.take() {
                parts.push(JapanesePart {
                    text: text[byte_at(from_idx)..byte_at(at_idx)].to_string(),
                    kind: JapanesePartKind::Unknown,
                });
            }
        };

    let mut at = 0usize;
    while at < count {
        let ch = chars[at].1;
        if !is_japanese_char(ch) {
            end_unknown(&mut parts, &mut unknown_from, at);
            let mut end = at + 1;
            while end < count && !is_japanese_char(chars[end].1) {
                end += 1;
            }
            parts.push(JapanesePart {
                text: text[byte_at(at)..byte_at(end)].to_string(),
                kind: JapanesePartKind::Other,
            });
            at = end;
            continue;
        }

        let mut matched = 0usize;
        if let Some(lengths) = v.japanese_lengths_by_first.get(&ch) {
            for &len in lengths {
                if at + len <= count {
                    let slice = &text[byte_at(at)..byte_at(at + len)];
                    if v.japanese_words.contains(slice) {
                        matched = len;
                        break;
                    }
                }
            }
        }

        if matched > 0 {
            end_unknown(&mut parts, &mut unknown_from, at);
            parts.push(JapanesePart {
                text: text[byte_at(at)..byte_at(at + matched)].to_string(),
                kind: JapanesePartKind::Word,
            });
            at += matched;
            continue;
        }

        let single = &text[byte_at(at)..byte_at(at + 1)];
        if v.japanese_particles.contains(single) {
            end_unknown(&mut parts, &mut unknown_from, at);
            parts.push(JapanesePart {
                text: single.to_string(),
                kind: JapanesePartKind::Particle,
            });
            at += 1;
            continue;
        }

        if unknown_from.is_none() {
            unknown_from = Some(at);
        }
        at += 1;
    }

    end_unknown(&mut parts, &mut unknown_from, count);
    parts
}

/// Which parts of a Japanese text are the code's (`keptJapaneseParts`).
pub fn kept_japanese_parts<F>(parts: &[JapanesePart], mut is_kept_elsewhere: F) -> Vec<bool>
where
    F: FnMut(&str) -> bool,
{
    let is_word_kept: Vec<bool> = parts
        .iter()
        .map(|part| match part.kind {
            JapanesePartKind::Word => true,
            JapanesePartKind::Other => is_kept_elsewhere(&part.text),
            JapanesePartKind::Particle | JapanesePartKind::Unknown => false,
        })
        .collect();

    parts
        .iter()
        .enumerate()
        .map(|(index, part)| {
            if part.kind != JapanesePartKind::Particle {
                return is_word_kept[index];
            }
            let prev_particle = index > 0 && parts[index - 1].kind == JapanesePartKind::Particle;
            let next_particle =
                index + 1 < parts.len() && parts[index + 1].kind == JapanesePartKind::Particle;
            if prev_particle || next_particle {
                return false;
            }
            let prev_kept = index > 0 && is_word_kept[index - 1];
            let next_kept = index + 1 < parts.len() && is_word_kept[index + 1];
            prev_kept || next_kept
        })
        .collect()
}

/// Splits a Japanese word into kept and masked parts (`japaneseWordParts`).
pub fn japanese_word_parts(word: &str) -> Vec<WordPart> {
    let parts = read_japanese(word);
    let kept = kept_japanese_parts(&parts, |run| is_code_word(run, INSIDE_A_SENTENCE));
    parts
        .into_iter()
        .zip(kept)
        .map(|(part, is_kept)| WordPart {
            text: part.text,
            is_kept,
        })
        .collect()
}

/// Base forms a lower-case word of `language` could be an inflection of (`inflectionsIn`).
pub fn inflections_in(language: CodeWordLanguage, lower: &str) -> Vec<String> {
    let Some(words) = vocab().languages.get(&language) else {
        return Vec::new();
    };
    let mut bases = Vec::new();
    for &(ending, replacement) in words.endings {
        if let Some(stem) = lower.strip_suffix(ending) {
            let mut base = String::with_capacity(stem.len() + replacement.len());
            base.push_str(stem);
            base.push_str(replacement);
            if base.chars().count() >= MIN_BASE_LENGTH {
                bases.push(base);
            }
        }
    }
    bases
}

fn is_content_word_of(language: CodeWordLanguage, lower: &str) -> bool {
    let Some(words) = vocab().languages.get(&language) else {
        return false;
    };
    if words.content.contains(lower) {
        return true;
    }
    inflections_in(language, lower)
        .iter()
        .any(|base| words.content.contains(base.as_str()))
}

/// Whether `lower` is a word of `language`'s vocabulary (`isWordOfLanguage`).
pub fn is_word_of_language(language: CodeWordLanguage, lower: &str) -> bool {
    let Some(words) = vocab().languages.get(&language) else {
        return false;
    };
    words.small.contains(lower) || is_content_word_of(language, lower)
}

fn is_german_noun_as_written(lower: &str) -> bool {
    let v = vocab();
    if v.german_noun_words.contains(lower) {
        return true;
    }
    inflections_in(CodeWordLanguage::German, lower)
        .iter()
        .any(|base| v.german_noun_words.contains(base.as_str()))
}

fn is_german_compound(lower: &str) -> bool {
    let chars: Vec<(usize, char)> = lower.char_indices().collect();
    let count = chars.len();
    if !(MIN_COMPOUND_PART_LENGTH * 2..=MAX_WORD_LENGTH_OF_OTHER_LANGUAGES).contains(&count) {
        return false;
    }
    let v = vocab();
    for (at, &(byte_pos, _)) in chars
        .iter()
        .enumerate()
        .take(count - MIN_COMPOUND_PART_LENGTH + 1)
        .skip(MIN_COMPOUND_PART_LENGTH)
    {
        let tail = &lower[byte_pos..];
        if !is_german_noun_as_written(tail) {
            continue;
        }
        let head = &lower[..byte_pos];
        if v.german_noun_words.contains(head) {
            return true;
        }
        if at > MIN_COMPOUND_PART_LENGTH {
            if let Some(stem) = head.strip_suffix('s') {
                if v.german_noun_words.contains(stem) {
                    return true;
                }
            }
        }
    }
    false
}

/// Whether German writes `lower` capitalized wherever it stands (`isCapitalizedAnywhereInGerman`).
pub fn is_capitalized_anywhere_in_german(lower: &str) -> bool {
    if lower.chars().count() > MAX_WORD_LENGTH_OF_OTHER_LANGUAGES {
        return false;
    }
    vocab().german_formal_pronouns.contains(lower)
        || is_german_noun_as_written(lower)
        || is_german_compound(lower)
}

/// Whether `lower` is a word of any non-English Latin vocabulary (`isWordOfOtherLanguage`).
pub fn is_word_of_other_language(lower: &str) -> bool {
    if lower.chars().count() > MAX_WORD_LENGTH_OF_OTHER_LANGUAGES {
        return false;
    }
    ALL_OTHER_LANGUAGES
        .iter()
        .any(|&lang| is_word_of_language(lang, lower))
        || is_german_compound(lower)
}

/// Whether `lower` is a name-like word in another language (`isNameLikeInOtherLanguage`).
pub fn is_name_like_in_other_language(lower: &str) -> bool {
    vocab().name_like_other.contains(lower)
}

// ============================================================================
// English inflections, casing, and identifier splitting (`CodeWords.ts`)
// ============================================================================

/// Base forms an English lower-case word could be an inflection of (`inflectionsOf`).
pub fn inflections_of(lower: &str) -> Vec<String> {
    let mut stems = Vec::new();
    let add = |stems: &mut Vec<String>, stem: String| {
        if stem.len() >= MIN_STEM_LENGTH {
            stems.push(stem);
        }
    };
    let undouble = |stems: &mut Vec<String>, stem: &str| {
        let bytes = stem.as_bytes();
        if bytes.len() > MIN_STEM_LENGTH && bytes[bytes.len() - 1] == bytes[bytes.len() - 2] {
            add(stems, stem[..stem.len() - 1].to_string());
        }
    };

    if let Some(stem) = lower.strip_suffix("ies") {
        add(&mut stems, format!("{stem}y"));
    }
    if let Some(stem) = lower.strip_suffix("es") {
        add(&mut stems, stem.to_string());
    }
    if lower.ends_with('s') && !lower.ends_with("ss") {
        add(&mut stems, lower[..lower.len() - 1].to_string());
    }
    if let Some(stem) = lower.strip_suffix("ied") {
        add(&mut stems, format!("{stem}y"));
    }
    if let Some(stem) = lower.strip_suffix("ed") {
        add(&mut stems, stem.to_string());
        add(&mut stems, lower[..lower.len() - 1].to_string());
        undouble(&mut stems, stem);
    }
    if let Some(stem) = lower.strip_suffix("ing") {
        add(&mut stems, stem.to_string());
        add(&mut stems, format!("{stem}e"));
        undouble(&mut stems, stem);
    }
    if let Some(stem) = lower.strip_suffix("ers") {
        add(&mut stems, stem.to_string());
        add(&mut stems, lower[..lower.len() - 2].to_string());
        undouble(&mut stems, stem);
    } else if let Some(stem) = lower.strip_suffix("er") {
        add(&mut stems, stem.to_string());
        add(&mut stems, lower[..lower.len() - 1].to_string());
        undouble(&mut stems, stem);
    }
    if let Some(stem) = lower.strip_suffix("ly") {
        add(&mut stems, stem.to_string());
    }
    stems
}

fn is_inflected_content_word(lower: &str) -> bool {
    let v = vocab();
    if v.inflected_words.contains(lower) || v.inflected_technology.contains(lower) {
        return true;
    }
    inflections_of(lower).iter().any(|stem| {
        v.inflected_words.contains(stem.as_str()) || v.inflected_technology.contains(stem.as_str())
    })
}

/// Whether `lower` is in the English code vocabulary (`isVocabularyWord`).
pub fn is_vocabulary_word(lower: &str) -> bool {
    let v = vocab();
    if v.never_kept.contains(lower) {
        return false;
    }
    if v.code_vocabulary.contains(lower) || is_inflected_content_word(lower) {
        return true;
    }
    for &prefix in PREFIXES {
        if lower.len() >= prefix.len() + MIN_PREFIXED_LENGTH {
            if let Some(rest) = lower.strip_prefix(prefix) {
                if is_inflected_content_word(rest) {
                    return true;
                }
            }
        }
    }
    false
}

/// Whether `lower` is a person's name the English vocabulary would keep (`isNameLike`).
pub fn is_name_like(lower: &str) -> bool {
    let v = vocab();
    if v.name_like_words.contains(lower) {
        return true;
    }
    if v.code_vocabulary.contains(lower) {
        return false;
    }
    if lower.ends_with('s')
        && !lower.ends_with("ss")
        && v.name_like_words.contains(&lower[..lower.len() - 1])
    {
        return true;
    }
    if let Some(stem) = lower.strip_suffix("er") {
        if v.name_like_words.contains(stem) || v.name_like_words.contains(&lower[..lower.len() - 1])
        {
            return true;
        }
    }
    false
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Casing {
    Lower,
    Upper,
    Capitalized,
    Mixed,
}

fn casing_of_ascii(part: &str) -> Casing {
    let mut letters = 0usize;
    let mut uppers = 0usize;
    for b in part.bytes() {
        if b.is_ascii_alphabetic() {
            letters += 1;
            if b.is_ascii_uppercase() {
                uppers += 1;
            }
        }
    }
    if uppers == 0 {
        return Casing::Lower;
    }
    if uppers == letters {
        return Casing::Upper;
    }
    if uppers == 1 && part.as_bytes().first().is_some_and(u8::is_ascii_uppercase) {
        Casing::Capitalized
    } else {
        Casing::Mixed
    }
}

/// Splits an ASCII word into identifier runs (`identifierParts`).
pub fn identifier_parts(word: &str) -> Vec<&str> {
    let bytes = word.as_bytes();
    let mut parts: Vec<&str> = Vec::new();
    let mut start: Option<usize> = None;

    for (index, &byte) in bytes.iter().enumerate() {
        if !byte.is_ascii_alphabetic() {
            if let Some(s) = start.take() {
                if index > s {
                    parts.push(&word[s..index]);
                }
            }
            continue;
        }
        let Some(s) = start else {
            start = Some(index);
            continue;
        };
        let prev = bytes[index - 1];
        let next = bytes.get(index + 1).copied().unwrap_or(0);
        if byte.is_ascii_uppercase()
            && (!prev.is_ascii_uppercase()
                || (next.is_ascii_alphabetic() && !next.is_ascii_uppercase()))
        {
            if index > s {
                parts.push(&word[s..index]);
            }
            start = Some(index);
        }
    }
    if let Some(s) = start {
        if word.len() > s {
            parts.push(&word[s..]);
        }
    }
    parts
}

fn is_written_as_code_writes_it(word: &str, lower: &str, place: WordPlace, is_whole: bool) -> bool {
    let casing = casing_of_ascii(word);
    if casing == Casing::Lower {
        return true;
    }
    if is_name_like(lower) {
        return casing == Casing::Upper && vocab().name_like_acronyms.contains(lower);
    }
    if vocab().technology_names.contains(lower) {
        return true;
    }
    match casing {
        Casing::Upper => true,
        Casing::Capitalized => place.at_sentence_start || !is_whole,
        Casing::Lower | Casing::Mixed => false,
    }
}

fn is_english_code_word(word: &str, place: WordPlace) -> bool {
    let lower = word.to_ascii_lowercase();
    let v = vocab();
    if lower.len() > 1
        && v.code_vocabulary.contains(lower.as_str())
        && (casing_of_ascii(word) != Casing::Mixed || v.technology_names.contains(lower.as_str()))
    {
        return is_written_as_code_writes_it(word, &lower, place, true);
    }

    let parts = identifier_parts(word);
    if parts.is_empty() {
        return true;
    }
    if parts.len() == 1 {
        let part = parts[0];
        if part.len() == 1 {
            return true;
        }
        let part_lower = part.to_ascii_lowercase();
        return is_vocabulary_word(&part_lower)
            && is_written_as_code_writes_it(part, &part_lower, place, part.len() == word.len());
    }

    let mut has_plain_word = false;
    for &part in &parts {
        if part.len() == 1 {
            continue;
        }
        let part_lower = part.to_ascii_lowercase();
        if !is_vocabulary_word(&part_lower) {
            return false;
        }
        if !is_name_like(&part_lower) {
            has_plain_word = true;
        }
    }

    has_plain_word || parts.iter().all(|part| part.len() == 1)
}

fn is_upper_letter(ch: char) -> bool {
    let s = ch.to_string();
    s != s.to_lowercase() && s == s.to_uppercase()
}

fn is_lower_letter(ch: char) -> bool {
    let s = ch.to_string();
    s != s.to_uppercase() && s == s.to_lowercase()
}

fn casing_of_any_script(part: &str) -> Casing {
    if part == part.to_lowercase() {
        return Casing::Lower;
    }
    if part == part.to_uppercase() {
        return Casing::Upper;
    }
    let mut chars = part.chars();
    let Some(first) = chars.next() else {
        return Casing::Lower;
    };
    let rest = chars.as_str();
    if is_upper_letter(first) && rest == rest.to_lowercase() {
        Casing::Capitalized
    } else {
        Casing::Mixed
    }
}

fn parts_of_any_script(word: &str) -> Vec<&str> {
    let chars: Vec<(usize, char)> = word.char_indices().collect();
    let mut parts: Vec<&str> = Vec::new();
    let mut start: Option<usize> = None;

    for (index, &(byte_pos, ch)) in chars.iter().enumerate() {
        if !is_letter_or_mark(ch) {
            if let Some(s) = start.take() {
                if byte_pos > s {
                    parts.push(&word[s..byte_pos]);
                }
            }
            continue;
        }
        let Some(s) = start else {
            start = Some(byte_pos);
            continue;
        };
        let prev = chars[index - 1].1;
        let next = chars.get(index + 1).map(|&(_, c)| c);
        if is_upper_letter(ch) && (!is_upper_letter(prev) || next.is_some_and(is_lower_letter)) {
            if byte_pos > s {
                parts.push(&word[s..byte_pos]);
            }
            start = Some(byte_pos);
        }
    }
    if let Some(s) = start {
        if word.len() > s {
            parts.push(&word[s..]);
        }
    }
    parts
}

fn is_name_like_in_any_language(lower: &str) -> bool {
    is_name_like(lower) || is_name_like_in_other_language(lower)
}

fn is_written_as_code_writes_it_in_other_language(
    part: &str,
    lower: &str,
    place: WordPlace,
    is_whole: bool,
) -> bool {
    let casing = casing_of_any_script(part);
    if casing == Casing::Lower {
        return true;
    }
    if is_name_like_in_any_language(lower) {
        return false;
    }
    match casing {
        Casing::Upper => true,
        Casing::Capitalized => {
            place.at_sentence_start || !is_whole || is_capitalized_anywhere_in_german(lower)
        }
        Casing::Lower | Casing::Mixed => false,
    }
}

fn is_code_word_of_other_language(word: &str, place: WordPlace) -> bool {
    if word.chars().count() > MAX_WORD_LENGTH_OF_OTHER_LANGUAGES {
        return false;
    }
    let text: String = word.nfc().collect();
    if !latin_script_word_regex().is_some_and(|re| re.is_match(&text)) {
        return false;
    }
    let parts = parts_of_any_script(&text);
    if parts.is_empty() {
        return true;
    }
    if parts.len() == 1 {
        let part = parts[0];
        if part.chars().count() == 1 {
            return true;
        }
        let lower = part.to_lowercase();
        return is_word_of_other_language(&lower)
            && is_written_as_code_writes_it_in_other_language(
                part,
                &lower,
                place,
                part.len() == text.len(),
            );
    }

    let mut has_plain_word = false;
    for &part in &parts {
        if part.chars().count() == 1 {
            continue;
        }
        let lower = part.to_lowercase();
        if !is_vocabulary_word(&lower) && !is_word_of_other_language(&lower) {
            return false;
        }
        if !is_name_like_in_any_language(&lower) {
            has_plain_word = true;
        }
    }
    has_plain_word || parts.iter().all(|part| part.chars().count() == 1)
}

/// Whether `word` as a template holds it is one code writes (`isCodeWord`).
pub fn is_code_word(word: &str, place: WordPlace) -> bool {
    if word.is_empty() {
        return false;
    }
    if holds_japanese(word) {
        let parts = japanese_word_parts(word);
        return !parts.is_empty() && parts.iter().all(|part| part.is_kept);
    }
    if word.is_ascii() && is_english_code_word(word, place) {
        return true;
    }
    is_code_word_of_other_language(word, place)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn english_code_words_and_names_follow_node_rules() {
        let start = WordPlace {
            at_sentence_start: true,
        };
        let mid = WordPlace {
            at_sentence_start: false,
        };
        assert!(is_code_word("Payment", start));
        assert!(!is_code_word("Payment", mid));
        assert!(is_code_word("declined", mid));
        assert!(is_code_word("PostgreSQL", mid));
        assert!(is_code_word("Stripe", mid));
        assert!(is_code_word("PaymentService", mid));
        assert!(is_code_word("user_id", mid));
        assert!(!is_code_word("Ada", mid));
        assert!(!is_code_word("Lovelace", mid));
        assert!(!is_code_word("jdoe", mid));
        // Name-like words are kept in lower case or as acronyms, never capitalized.
        assert!(is_code_word("will", mid));
        assert!(!is_code_word("Will", start));
        assert!(!is_code_word("Page", start));
        assert!(is_code_word("POST", mid));
        assert!(!is_code_word("bill_price", mid));
        assert!(is_code_word("getPrice", mid));
        // NEVER_KEPT health words are excluded even via prefix/inflection.
        assert!(!is_code_word("disorder", mid));
        assert!(!is_code_word("depressed", mid));
    }

    #[test]
    fn other_languages_and_japanese_keep_code_words_and_mask_names() {
        let mid = WordPlace {
            at_sentence_start: false,
        };
        // German noun capitalized mid-sentence & compound noun
        assert!(is_code_word("Zahlung", mid));
        assert!(is_code_word("Zahlungsdienst", mid));
        assert!(is_code_word("abgelehnt", mid));
        // French inflected participle
        assert!(is_code_word("refusée", mid));
        assert!(is_code_word("l'utilisateur", mid));
        // Spanish inflected participle
        assert!(is_code_word("rechazadas", mid));
        // Japanese segmentation: 田中さんの注文が失敗しました
        let parts = japanese_word_parts("田中さんの注文が失敗しました");
        assert!(!parts.is_empty());
        assert!(!parts[0].is_kept); // 田中さん
        assert!(parts.iter().any(|p| p.text == "注文" && p.is_kept));
        assert!(parts.iter().any(|p| p.text == "失敗" && p.is_kept));
        assert!(parts.iter().any(|p| p.text == "しました" && p.is_kept));
    }
}
