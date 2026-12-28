import DataStoreEnvironment from "Common/Types/DataSecurity/DataStoreEnvironment";
import { DataStoreFamily } from "Common/Types/DataSecurity/DataStoreKind";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * WHAT KIND OF STORE A FAMILY IS, AS A NOUN (#7108).
 *
 * A family is stored as its English word (DataStoreFamily), and "Search"
 * is also the Search button's key, which every language words as the
 * verb: German "Suchen", French "Rechercher", Hindi "खोजें". Beside
 * Database and Warehouse a family is a kind of store, so each one is
 * drawn from a noun of its own: a search engine (Elasticsearch,
 * OpenSearch) is "Search engine". The stored value stays "Search".
 */
export const DATA_STORE_FAMILY_TITLES: Readonly<
  Record<DataStoreFamily, string>
> = {
  [DataStoreFamily.ObjectStorage]: translationKey("Object storage"),
  [DataStoreFamily.Database]: translationKey("Database"),
  [DataStoreFamily.Warehouse]: translationKey("Warehouse"),
  [DataStoreFamily.Search]: translationKey("Search engine"),
  [DataStoreFamily.Cache]: translationKey("Cache"),
  [DataStoreFamily.FileSystem]: translationKey("File system"),
  [DataStoreFamily.Snapshot]: translationKey("Snapshot"),
  [DataStoreFamily.Telemetry]: translationKey("Telemetry"),
  // What OneUptime keeps for a project's security, declared (#10398).
  [DataStoreFamily.SecurityRecords]: translationKey("Security records"),
};

// A store's family in the reader's words; one it does not know, as stored.
export function getDataStoreFamilyTitle(
  translator: Translator,
  family: DataStoreFamily | string | undefined,
): string {
  if (!family) {
    return "";
  }

  const title: string | undefined =
    DATA_STORE_FAMILY_TITLES[family as DataStoreFamily];

  return title ? translator.translateText(title) || title : family;
}

/*
 * WHICH ENVIRONMENT A STORE SERVES, AS A NOUN (#8342).
 *
 * An environment is stored as its English word (DataStoreEnvironment), and
 * "Test" is also the Test buttons' key, which most languages word as the
 * verb: a German store's Test environment read "Testen" beside
 * "Produktion", a Spanish one "Probar" ("to try"). Each environment is
 * drawn from a key of its own here - the test environment's names its
 * meaning, "Test (environment)", which English still reads as "Test" - and
 * never by looking its stored value up. The stored value stays "Test".
 */
export const DATA_STORE_ENVIRONMENT_TITLES: Readonly<
  Record<DataStoreEnvironment, string>
> = {
  [DataStoreEnvironment.Production]: translationKey("Production"),
  [DataStoreEnvironment.Staging]: translationKey("Staging"),
  [DataStoreEnvironment.Development]: translationKey("Development"),
  [DataStoreEnvironment.Test]: translationKey("Test (environment)"),
  [DataStoreEnvironment.Unknown]: translationKey("Unknown"),
};

// A store's environment in the reader's words; one it does not know, as stored.
export function getDataStoreEnvironmentTitle(
  translator: Translator,
  environment: DataStoreEnvironment | string | null | undefined,
): string {
  if (!environment) {
    return "";
  }

  const title: string | undefined = Object.prototype.hasOwnProperty.call(
    DATA_STORE_ENVIRONMENT_TITLES,
    environment,
  )
    ? DATA_STORE_ENVIRONMENT_TITLES[environment as DataStoreEnvironment]
    : undefined;

  return title ? translator.translateText(title) || title : environment;
}

/*
 * EVERY WORD OF DATA SECURITY'S CATALOGS, REGISTERED FOR TRANSLATION.
 *
 * The pages show the catalogs in Common/Types/DataSecurity as they are
 * written there - a data type's name and description, a check's title,
 * why it matters and how to fix it, a framework's name - and look each
 * one up in the reader's language when they draw it. The extractor only
 * finds literals, so every one of them is listed here once, in the
 * catalogs' order. DataSecurityCatalogTerms.test.ts fails and names any
 * line that is missing, so a new data type or check is never shown
 * untranslatable.
 */
export const DATA_SECURITY_CATALOG_TERMS: ReadonlyArray<string> = [
  // Sensitivity levels and what each means
  translationKey("Restricted"),
  translationKey("Confidential"),
  translationKey("Internal"),
  translationKey("Public"),
  translationKey(
    "Harm follows if it leaks: secrets, card numbers, health records, government IDs.",
  ),
  translationKey("Personal data, and documents marked confidential."),
  translationKey("The business's own data, not meant for outsiders."),
  translationKey("Nothing sensitive was found."),
  // Data categories and what each holds
  translationKey("Contact and identity"),
  translationKey("Government ID"),
  translationKey("Financial"),
  translationKey("Health"),
  translationKey("Secrets and credentials"),
  translationKey("Special category"),
  translationKey("Business confidential"),
  translationKey(
    "Who someone is and how to reach them: email, phone, address, date of birth, IP address.",
  ),
  translationKey(
    "National identity, tax, passport and social security numbers.",
  ),
  translationKey("Card numbers, bank accounts, IBANs and crypto wallets."),
  translationKey(
    "Medical record numbers, health identifiers, diagnoses and prescriptions.",
  ),
  translationKey(
    "Passwords, API keys, tokens and private keys that unlock other systems.",
  ),
  translationKey(
    "What GDPR Article 9 protects most: ethnicity, religion, sexual orientation, politics, union membership, biometric and genetic data.",
  ),
  translationKey("Documents marked confidential, internal only or privileged."),
  // Confidence levels
  translationKey("High"),
  translationKey("Medium"),
  translationKey("Low"),
  // Exposure levels and what each means
  translationKey("Other accounts"),
  translationKey("Internet reachable"),
  translationKey("Private"),
  translationKey("Unknown"),
  translationKey("Anyone on the internet can read it."),
  translationKey("Accounts outside your connected ones can reach it."),
  translationKey("Its network endpoint accepts connections from the internet."),
  translationKey("Only your own accounts and networks reach it."),
  // Why OneUptime does not know (#11140): it could not tell, has not checked yet, or has no way to.
  translationKey("Not checked yet"),
  translationKey("Can't be checked"),
  translationKey(
    "OneUptime checked it, but could not tell from what it could read.",
  ),
  translationKey("OneUptime has not checked how it can be reached yet."),
  translationKey(
    "OneUptime has no way to check how this kind of store can be reached.",
  ),
  // Issue statuses: Open's own words beside the Open buttons' verb
  translationKey("Open"),
  translationKey("Open (status)"),
  translationKey("Resolved"),
  translationKey("Accepted"),
  translationKey("Not an issue"),
  // Store kinds and families
  translationKey("AWS S3 Bucket"),
  translationKey("AWS RDS Instance"),
  translationKey("AWS Aurora Cluster"),
  translationKey("AWS RDS Snapshot"),
  translationKey("AWS DynamoDB Table"),
  translationKey("AWS Redshift Cluster"),
  translationKey("AWS DocumentDB Cluster"),
  translationKey("AWS OpenSearch Domain"),
  translationKey("AWS ElastiCache Cluster"),
  translationKey("AWS EFS File System"),
  translationKey("Azure Storage Account"),
  translationKey("Azure SQL Database"),
  translationKey("Azure Cosmos DB Account"),
  translationKey("Azure PostgreSQL Server"),
  translationKey("Azure MySQL Server"),
  translationKey("Google Cloud Storage Bucket"),
  translationKey("Google Cloud SQL Instance"),
  translationKey("Google BigQuery Dataset"),
  translationKey("Google Firestore Database"),
  translationKey("Google Spanner Instance"),
  translationKey("Google Bigtable Instance"),
  translationKey("PostgreSQL"),
  translationKey("MySQL"),
  translationKey("MongoDB"),
  translationKey("SQL Server"),
  translationKey("Oracle"),
  translationKey("Redis"),
  translationKey("Elasticsearch"),
  translationKey("OpenSearch"),
  translationKey("Snowflake"),
  translationKey("ClickHouse"),
  translationKey("Databricks"),
  translationKey("Amazon Athena"),
  translationKey("Microsoft Dataverse"),
  translationKey("Logs"),
  translationKey("Traces"),
  translationKey("Exceptions"),
  translationKey("Session Replays"),
  translationKey("AI Conversations"),
  translationKey("Metrics"),
  // The stores OneUptime keeps for a project's security, and declares (#10398, #10860)
  translationKey("Security Events"),
  translationKey("Network Flows"),
  translationKey("Security Address Vault"),
  translationKey("Security User Vault"),
  // Families, each as the noun it is drawn with
  ...Object.values(DATA_STORE_FAMILY_TITLES),
  // Environments, each as the noun it is drawn with (Unknown is an exposure's too, above)
  DATA_STORE_ENVIRONMENT_TITLES[DataStoreEnvironment.Production],
  DATA_STORE_ENVIRONMENT_TITLES[DataStoreEnvironment.Staging],
  DATA_STORE_ENVIRONMENT_TITLES[DataStoreEnvironment.Development],
  DATA_STORE_ENVIRONMENT_TITLES[DataStoreEnvironment.Test],
  // Who can reach a store, how, and where a finding is
  translationKey("Account"),
  translationKey("Role"),
  translationKey("User"),
  translationKey("Group"),
  translationKey("Service Principal"),
  translationKey("Service Account"),
  translationKey("Service"),
  translationKey("Read"),
  translationKey("Write"),
  translationKey("Admin"),
  translationKey("Column"),
  translationKey("Field"),
  translationKey("Object"),
  translationKey("Attribute"),
  translationKey("Body"),
  translationKey("Text"),
  // Check groups and results
  translationKey("Exposure"),
  translationKey("Encryption"),
  translationKey("Recovery"),
  translationKey("Visibility"),
  translationKey("Access"),
  translationKey("Data hygiene"),
  translationKey("Residency"),
  translationKey("AI"),
  translationKey("Pass"),
  translationKey("Fail"),
  translationKey("Not applicable"),
  // Built-in data types: each name and description
  translationKey("Email address"),
  translationKey("A person's email address."),
  translationKey("Phone number"),
  translationKey("A phone number in international or national format."),
  translationKey("Person name"),
  translationKey(
    "A person's first, last or full name, found from the field's name, or by the scanner's model in free text.",
  ),
  translationKey("Street address"),
  translationKey(
    "A street address: a number, a street name and a street type.",
  ),
  translationKey("Postal code"),
  translationKey("A postal code. On its own it narrows where someone lives."),
  translationKey("Date of birth"),
  translationKey("A date next to words that say it is someone's birth date."),
  translationKey("IP address"),
  translationKey(
    "A public IPv4 or IPv6 address, which GDPR treats as personal data.",
  ),
  translationKey("MAC address"),
  translationKey(
    "A network card's hardware address, which identifies a device.",
  ),
  translationKey("Advertising ID"),
  translationKey(
    "A mobile advertising ID (IDFA, GAID, AAID) that tracks one device.",
  ),
  translationKey("Precise location"),
  translationKey("A latitude and longitude precise enough to find a building."),
  translationKey("Username"),
  translationKey(
    "A person's sign-in or account name, found from the field's name.",
  ),
  translationKey("Gender"),
  translationKey("A person's gender or sex, found from the field's name."),
  translationKey("Nationality"),
  translationKey(
    "A person's nationality or citizenship, found from the field's name.",
  ),
  translationKey("Vehicle identification number"),
  translationKey("A 17-character VIN with a valid check digit."),
  translationKey("US Social Security number"),
  translationKey("A US Social Security number."),
  translationKey("US taxpayer ID (ITIN)"),
  translationKey("A US Individual Taxpayer Identification Number."),
  translationKey("US employer ID (EIN)"),
  translationKey(
    "A US Employer Identification Number, next to words that say so.",
  ),
  translationKey("US passport number"),
  translationKey("A US passport number, next to words that say so."),
  translationKey("US driver's license number"),
  translationKey("A US driver's license number, next to words that say so."),
  translationKey("UK National Insurance number"),
  translationKey("A UK National Insurance number."),
  translationKey("UK passport number"),
  translationKey("A UK passport number, next to words that say so."),
  translationKey("UK driving licence number"),
  translationKey("A 16-character UK driving licence number."),
  translationKey("Canada Social Insurance number"),
  translationKey(
    "A Canadian Social Insurance Number with a valid check digit.",
  ),
  translationKey("Mexico CURP"),
  translationKey("A Mexican Clave Única de Registro de Población."),
  translationKey("Mexico RFC"),
  translationKey("A Mexican Registro Federal de Contribuyentes tax ID."),
  translationKey("Brazil CPF"),
  translationKey("A Brazilian Cadastro de Pessoas Físicas number."),
  translationKey("Brazil CNPJ"),
  translationKey("A Brazilian company registration number (CNPJ)."),
  translationKey("Argentina CUIT / CUIL"),
  translationKey("An Argentine tax or labour identification code."),
  translationKey("Chile RUT"),
  translationKey("A Chilean Rol Único Tributario with a valid check digit."),
  translationKey("Spain DNI"),
  translationKey(
    "A Spanish national identity document number with its check letter.",
  ),
  translationKey("Spain NIE"),
  translationKey("A Spanish foreigner identity number with its check letter."),
  translationKey("Portugal NIF"),
  translationKey("A Portuguese tax identification number."),
  translationKey("France social security number (NIR)"),
  translationKey("A French INSEE number with its two-digit key."),
  translationKey("Germany tax ID"),
  translationKey("A German Steuerliche Identifikationsnummer."),
  translationKey("Italy codice fiscale"),
  translationKey("An Italian fiscal code with a valid check character."),
  translationKey("Netherlands BSN"),
  translationKey("A Dutch citizen service number that passes the eleven test."),
  translationKey("Belgium national number"),
  translationKey("A Belgian national register number."),
  translationKey("Poland PESEL"),
  translationKey("A Polish national identification number."),
  translationKey("Sweden personal identity number"),
  translationKey("A Swedish personnummer with a valid check digit."),
  translationKey("Norway national identity number"),
  translationKey("A Norwegian fødselsnummer with both check digits."),
  translationKey("Denmark CPR number"),
  translationKey(
    "A Danish civil registration number, next to words that say so.",
  ),
  translationKey("Finland personal identity code"),
  translationKey("A Finnish henkilötunnus with its check character."),
  translationKey("Ireland PPS number"),
  translationKey("An Irish Personal Public Service Number."),
  translationKey("Switzerland AHV number"),
  translationKey("A Swiss social security number (AHV / AVS)."),
  translationKey("Romania CNP"),
  translationKey("A Romanian personal numeric code."),
  translationKey("Bulgaria EGN"),
  translationKey("A Bulgarian uniform civil number."),
  translationKey("Croatia OIB"),
  translationKey("A Croatian personal identification number."),
  translationKey("Greece AMKA"),
  translationKey("A Greek social security number."),
  translationKey("Turkey identity number"),
  translationKey("A Turkish T.C. Kimlik number."),
  translationKey("Israel identity number"),
  translationKey("An Israeli Teudat Zehut number."),
  translationKey("South Africa ID number"),
  translationKey(
    "A South African identity number with a valid date and check digit.",
  ),
  translationKey("UAE Emirates ID"),
  translationKey("A United Arab Emirates identity card number."),
  translationKey("Saudi Arabia national ID"),
  translationKey("A Saudi national ID or iqama number."),
  translationKey("India Aadhaar number"),
  translationKey("A 12-digit Aadhaar number that passes the Verhoeff check."),
  translationKey("India PAN"),
  translationKey("An Indian Permanent Account Number."),
  translationKey("China resident identity number"),
  translationKey("An 18-character Chinese resident identity card number."),
  translationKey("Japan My Number"),
  translationKey("A Japanese individual number with a valid check digit."),
  translationKey("South Korea resident registration number"),
  translationKey("A Korean resident registration number."),
  translationKey("Singapore NRIC / FIN"),
  translationKey("A Singapore identity card or foreign identification number."),
  translationKey("Hong Kong identity card number"),
  translationKey("A Hong Kong identity card number with its check digit."),
  translationKey("Taiwan national ID"),
  translationKey("A Taiwanese national identification number."),
  translationKey("Thailand national ID"),
  translationKey("A Thai citizen identification number."),
  translationKey("Malaysia MyKad number"),
  translationKey("A Malaysian identity card number."),
  translationKey("Indonesia NIK"),
  translationKey("An Indonesian population identity number."),
  translationKey("Australia tax file number"),
  translationKey("An Australian tax file number with a valid check."),
  translationKey("New Zealand IRD number"),
  translationKey(
    "A New Zealand Inland Revenue number with a valid check digit.",
  ),
  translationKey("Russia SNILS"),
  translationKey("A Russian insurance account number with its check number."),
  translationKey("Russia INN"),
  translationKey("A Russian taxpayer identification number."),
  translationKey("Passport number"),
  translationKey(
    "A passport number from any country, next to words that say so.",
  ),
  translationKey("Card number"),
  translationKey(
    "A payment card number that passes the Luhn check and belongs to a card brand.",
  ),
  translationKey("Card security code"),
  translationKey(
    "A CVV or CVC, which PCI DSS forbids keeping after a payment is authorised.",
  ),
  translationKey("Card expiry date"),
  translationKey("A card's expiry date, next to words that say so."),
  translationKey("IBAN"),
  translationKey(
    "An international bank account number that passes the mod-97 check.",
  ),
  translationKey("Bank account number"),
  translationKey("A bank account number, next to words that say so."),
  translationKey("SWIFT / BIC code"),
  translationKey("A bank's SWIFT or BIC code, next to words that say so."),
  translationKey("US bank routing number"),
  translationKey(
    "An ABA routing number with a valid checksum, next to words that say so.",
  ),
  translationKey("UK sort code"),
  translationKey("A UK bank sort code, next to words that say so."),
  translationKey("India IFSC"),
  translationKey("An Indian Financial System Code that names a bank branch."),
  translationKey("Australia BSB"),
  translationKey(
    "An Australian bank-state-branch number, next to words that say so.",
  ),
  translationKey("Bitcoin address"),
  translationKey("A Bitcoin address with a valid checksum."),
  translationKey("Ethereum address"),
  translationKey("An Ethereum address, next to words that say so."),
  translationKey("UK NHS number"),
  translationKey(
    "A UK National Health Service number with a valid check digit.",
  ),
  translationKey("US Medicare beneficiary ID"),
  translationKey("A US Medicare Beneficiary Identifier."),
  translationKey("Australia Medicare number"),
  translationKey(
    "An Australian Medicare card number with a valid check digit.",
  ),
  translationKey("Germany health insurance number"),
  translationKey(
    "A German Krankenversichertennummer with a valid check digit.",
  ),
  translationKey("Medical record number"),
  translationKey(
    "A patient's medical record number, next to words that say so.",
  ),
  translationKey("Health plan member ID"),
  translationKey(
    "A health insurance member or policy number, next to words that say so.",
  ),
  translationKey("Diagnosis code (ICD-10)"),
  translationKey("An ICD-10 diagnosis code, next to words that say so."),
  translationKey("Drug code (NDC)"),
  translationKey("A US National Drug Code, next to words that say so."),
  translationKey("US DEA number"),
  translationKey(
    "A prescriber's Drug Enforcement Administration number with a valid check digit.",
  ),
  translationKey("US provider ID (NPI)"),
  translationKey(
    "A National Provider Identifier. It names a care provider, not a patient.",
  ),
  translationKey("Health information"),
  translationKey(
    "Diagnoses, conditions, medications and other health details, found from the field's name.",
  ),
  translationKey("AWS access key ID"),
  translationKey(
    "The public half of an AWS access key. With its secret it signs AWS requests.",
  ),
  translationKey("AWS secret access key"),
  translationKey(
    "The secret half of an AWS access key, next to words that say so.",
  ),
  translationKey("Google API key"),
  translationKey("A Google Cloud or Maps API key."),
  translationKey("Google service account key"),
  translationKey(
    "A Google Cloud service account key file with its private key.",
  ),
  translationKey("Google OAuth client secret"),
  translationKey("A Google OAuth client secret."),
  translationKey("Azure storage account key"),
  translationKey(
    "An Azure storage account key or a connection string carrying one.",
  ),
  translationKey("Azure SAS token"),
  translationKey(
    "An Azure shared access signature, which grants access without a sign-in.",
  ),
  translationKey("Azure client secret"),
  translationKey("A Microsoft Entra ID application client secret."),
  translationKey("GitHub token"),
  translationKey("A GitHub personal access, OAuth, app or fine-grained token."),
  translationKey("GitLab token"),
  translationKey("A GitLab personal access token."),
  translationKey("Slack token"),
  translationKey("A Slack bot, user or app token."),
  translationKey("Slack webhook URL"),
  translationKey(
    "A Slack incoming webhook, which lets anyone post to a channel.",
  ),
  translationKey("Stripe secret key"),
  translationKey(
    "A Stripe live secret or restricted key, which can move money.",
  ),
  translationKey("Twilio API key"),
  translationKey("A Twilio API key SID with secret."),
  translationKey("SendGrid API key"),
  translationKey("A SendGrid API key."),
  translationKey("Mailgun API key"),
  translationKey("A Mailgun API key."),
  translationKey("Mailchimp API key"),
  translationKey("A Mailchimp API key."),
  translationKey("OpenAI API key"),
  translationKey("An OpenAI API key, which spends the account's credit."),
  translationKey("Anthropic API key"),
  translationKey("An Anthropic API key."),
  translationKey("Hugging Face token"),
  translationKey("A Hugging Face token."),
  translationKey("npm token"),
  translationKey("An npm access token, which can publish packages."),
  translationKey("PyPI token"),
  translationKey("A PyPI upload token."),
  translationKey("Docker Hub token"),
  translationKey("A Docker Hub personal access token."),
  translationKey("Shopify token"),
  translationKey("A Shopify access or app token."),
  translationKey("Square token"),
  translationKey("A Square access token or secret."),
  translationKey("Braintree access token"),
  translationKey("A Braintree production access token."),
  translationKey("DigitalOcean token"),
  translationKey("A DigitalOcean personal access token."),
  translationKey("New Relic API key"),
  translationKey("A New Relic user API key."),
  translationKey("Datadog API key"),
  translationKey(
    "A Datadog API or application key, next to words that say so.",
  ),
  translationKey("HashiCorp Vault token"),
  translationKey("A HashiCorp Vault service token."),
  translationKey("Terraform Cloud token"),
  translationKey("A Terraform Cloud or Enterprise API token."),
  translationKey("Atlassian API token"),
  translationKey("An Atlassian API token."),
  translationKey("Linear API key"),
  translationKey("A Linear API key."),
  translationKey("JSON web token"),
  translationKey("A signed JWT, often a session or access token."),
  translationKey("Private key"),
  translationKey("A PEM, OpenSSH or PGP private key block."),
  translationKey("Password in a URL"),
  translationKey(
    "A URL that carries a user name and password, such as a database connection string.",
  ),
  translationKey("Password in a connection string"),
  translationKey("A Password= or Pwd= value in a connection string."),
  translationKey("Authorization header"),
  translationKey(
    "A Basic or Bearer credential copied from an HTTP Authorization header.",
  ),
  translationKey("Password or secret"),
  translationKey(
    "A value assigned to a password, secret, API key or token, that looks random enough to be real.",
  ),
  translationKey("Bitcoin private key"),
  translationKey(
    "A Bitcoin private key in wallet import format, with a valid checksum.",
  ),
  translationKey("Racial or ethnic origin"),
  translationKey("Race or ethnicity, found from the field's name."),
  translationKey("Religious belief"),
  translationKey("Religion or belief, found from the field's name."),
  translationKey("Sexual orientation"),
  translationKey("Sexual orientation, found from the field's name."),
  translationKey("Political opinion"),
  translationKey(
    "Political opinions or party membership, found from the field's name.",
  ),
  translationKey("Trade union membership"),
  translationKey("Trade union membership, found from the field's name."),
  translationKey("Biometric data"),
  translationKey(
    "Fingerprints, face templates, voice prints and other biometrics, found from the field's name.",
  ),
  translationKey("Genetic data"),
  translationKey("DNA and genome data, found from the field's name."),
  translationKey("Criminal record"),
  translationKey(
    "Criminal convictions and offences (GDPR Article 10), found from the field's name.",
  ),
  translationKey("Legally privileged document"),
  translationKey(
    "A document marked attorney-client privileged or legally privileged.",
  ),
  translationKey("Document marked confidential"),
  translationKey(
    "A document marked confidential, strictly confidential or a trade secret.",
  ),
  translationKey("Document marked internal"),
  translationKey(
    "A document marked internal use only or not for distribution.",
  ),
  // Checks: each title, description and why it matters
  translationKey("Anyone on the internet can read it"),
  translationKey(
    "The store's policy, ACL or IAM bindings let anyone read its data without signing in.",
  ),
  translationKey(
    "Public stores are found by automated scanners within hours, and everything in them should be treated as already copied.",
  ),
  translationKey("Anyone on the internet can change it"),
  translationKey(
    "The store's policy, ACL or IAM bindings let anyone write or delete its data.",
  ),
  translationKey(
    "Anyone can plant malware, replace files your apps serve, or delete everything in it.",
  ),
  translationKey("Public access is not blocked"),
  translationKey(
    "S3 Block Public Access is not fully on for the bucket or its account, so one policy change can make it public.",
  ),
  translationKey(
    "Most public-bucket breaches start as a single mistaken policy edit; the block stops that edit from taking effect.",
  ),
  translationKey("The database accepts connections from the internet"),
  translationKey(
    "The database has a public endpoint or public network access turned on.",
  ),
  translationKey(
    "A reachable database is one leaked or guessed password away from a breach, and is probed for weak credentials constantly.",
  ),
  translationKey("Its firewall lets in every address"),
  translationKey(
    "A firewall rule or authorized network allows 0.0.0.0/0 or the whole address range.",
  ),
  translationKey(
    "An allow-everything rule removes the network as a layer of defence; only the password stands between the internet and the data.",
  ),
  translationKey("A snapshot of it can be restored by anyone"),
  translationKey(
    "A database snapshot is shared publicly, so any cloud account can restore a full copy.",
  ),
  translationKey(
    "A public snapshot is a complete copy of the database, handed to anyone who looks.",
  ),
  translationKey("A snapshot of it is shared with other accounts"),
  translationKey(
    "A database snapshot is shared with accounts outside your connected ones.",
  ),
  translationKey(
    "Whoever controls that account can restore a full copy of the data, outside every control you have.",
  ),
  translationKey("Accounts outside your organization can reach it"),
  translationKey(
    "The store's policy grants access to accounts, tenants or projects that are not connected to OneUptime.",
  ),
  translationKey(
    "Access you cannot see the other side of: a vendor's compromised account becomes your breach.",
  ),
  // A store you run, asked at its own address without credentials (#11140).
  translationKey("Anyone who reaches it can read it without credentials"),
  translationKey(
    "It answered OneUptime without credentials: whoever can reach its address can read its data, and change it when it has no access control at all.",
  ),
  translationKey(
    "Search clusters and databases left open are found and copied, or wiped and held for ransom, soon after anything can reach them.",
  ),
  translationKey("Its data is not encrypted at rest"),
  translationKey("Storage encryption is turned off."),
  translationKey(
    "Disks, backups and snapshots of an unencrypted store can be read by anyone who gets hold of them.",
  ),
  translationKey("Restricted data is not under your own key"),
  translationKey(
    "The store holds Restricted data but is encrypted with the provider's default key, not a customer-managed one.",
  ),
  translationKey(
    "With your own key you can revoke access to every copy at once and see each use of it in your audit log.",
  ),
  translationKey("Unencrypted connections are allowed"),
  translationKey("The store accepts connections that do not use TLS."),
  translationKey(
    "Data sent without TLS can be read and changed by anyone on the network path.",
  ),
  translationKey("It accepts TLS older than 1.2"),
  translationKey("The minimum TLS version is 1.0 or 1.1."),
  translationKey(
    "TLS 1.0 and 1.1 have known weaknesses, and PCI DSS has not allowed them since 2018.",
  ),
  translationKey("It has no backups, or keeps them under 7 days"),
  translationKey("Automated backups are off, or kept for fewer than 7 days."),
  translationKey(
    "Ransomware, a bad migration or a deleted table is permanent without a backup to restore.",
  ),
  translationKey("Point-in-time recovery is off"),
  translationKey(
    "The table or database cannot be restored to a moment before a mistake.",
  ),
  translationKey(
    "Daily backups lose a day of data; point-in-time recovery restores to the second before the damage.",
  ),
  translationKey("It can be deleted in one step"),
  translationKey("Deletion protection is off."),
  translationKey(
    "One wrong command or compromised credential deletes the whole database.",
  ),
  translationKey("Deleted or overwritten files cannot be recovered"),
  translationKey("Versioning and soft delete are both off."),
  translationKey(
    "Ransomware that overwrites objects, or a script that deletes them, leaves nothing to restore.",
  ),
  translationKey("Nobody would know who read it"),
  translationKey(
    "Reads of the store are not logged: no access logs, no data-access audit logs.",
  ),
  translationKey(
    "After a breach you cannot say what was taken or whose data it was, which most breach laws require you to tell.",
  ),
  translationKey("Anyone with the account key can read everything"),
  translationKey(
    "The storage account allows shared key access, which bypasses Microsoft Entra ID and leaves no per-person audit trail.",
  ),
  translationKey(
    "An account key is a password to every container, and leaks with every copied connection string.",
  ),
  translationKey("Objects can carry their own access rules"),
  translationKey(
    "Object ACLs are on, so one object can be made public while the bucket looks private.",
  ),
  translationKey(
    "Per-object rules are invisible in the bucket's policy, and are how single files end up public.",
  ),
  translationKey("More than 25 identities can read Restricted data"),
  translationKey("Identities unused for 90 days can still reach it"),
  translationKey(
    "Roles and users that have not been used in 90 days still hold access to the store's sensitive data.",
  ),
  translationKey(
    "Access nobody uses is access nobody watches: a forgotten role or an old key is how a leak reaches data years later.",
  ),
  translationKey(
    "Open the store's Who can reach it tab: the identities not used in 90 days are marked.",
  ),
  translationKey(
    "For each, confirm with its owner that it is no longer needed.",
  ),
  translationKey(
    "Detach the policy that grants the access, or delete the role or user if nothing uses it.",
  ),
  translationKey("Remove the access each one no longer needs."),
  translationKey(
    "More identities than most teams can review hold read access to the store.",
  ),
  translationKey(
    "Every reader is a credential that can leak; least privilege is how a single leak stays small.",
  ),
  translationKey("Secrets are stored in it"),
  translationKey(
    "Passwords, API keys, tokens or private keys were found in the store's data.",
  ),
  translationKey(
    "A secret in a data store is readable by everyone who can read the store, and is copied into every backup and export.",
  ),
  translationKey("Card security codes are stored"),
  translationKey(
    "CVV or CVC codes were found. PCI DSS forbids keeping them after a payment is authorised, encrypted or not.",
  ),
  translationKey(
    "A card number with its security code is everything a fraudster needs, and keeping codes breaks PCI DSS outright.",
  ),
  translationKey("Card numbers are stored readable"),
  translationKey(
    "Full card numbers were found in readable form. PCI DSS requires them to be unreadable wherever they are stored.",
  ),
  translationKey(
    "Readable card numbers put the store, and everything that can reach it, in PCI DSS scope.",
  ),
  translationKey("Passwords are stored in plain text"),
  translationKey(
    "A password field holds values that are not password hashes (bcrypt, argon2, scrypt or PBKDF2).",
  ),
  translationKey(
    "One read of this store hands over every user's password, and with password reuse, their other accounts.",
  ),
  translationKey("Production data was copied into a non-production store"),
  translationKey(
    "Values found in a production store were also found here, in a development, test or staging store.",
  ),
  translationKey(
    "Non-production stores are rarely guarded like production ones, so copies of real customer data leak from them most.",
  ),
  translationKey("Sensitive data nobody has used in 90 days"),
  translationKey(
    "The store holds sensitive data, and no service has been seen using it for 90 days.",
  ),
  translationKey(
    "Data you no longer use is pure risk; GDPR's storage limitation principle says to delete it.",
  ),
  translationKey("A new column holds personal data"),
  translationKey(
    "A column added in the last 14 days has a name that says it holds personal data.",
  ),
  translationKey(
    "A migration can start collecting personal data without anyone deciding it should. Catching it the day it ships is when it is cheapest to mask, move or drop.",
  ),
  translationKey(
    "Confirm the column should hold this data, and record why. If it should not, drop it or stop writing to it.",
  ),
  translationKey("Nobody owns this sensitive store"),
  translationKey("The store holds sensitive data and has no owner."),
  translationKey(
    "An issue on a store nobody owns is an issue nobody fixes. Owner rules assign owners from tags.",
  ),
  translationKey("Sensitive data is reaching your telemetry"),
  translationKey(
    "Logs, traces, metrics, exceptions, replays or AI conversations carry sensitive data that no rule masks at ingest.",
  ),
  translationKey(
    "Telemetry is copied to many places and read by many people; personal data in it widens every privacy obligation.",
  ),
  translationKey("Secrets are reaching your telemetry"),
  translationKey(
    "Passwords, API keys or tokens appear in logs, traces, metrics, exceptions or AI conversations.",
  ),
  translationKey(
    "Anyone who can read the telemetry can use the secret; rotate it and stop the code that logs it.",
  ),
  translationKey("Data is stored outside the regions it may live in"),
  translationKey(
    "The store's region, or a region its data is replicated to, breaks a residency rule.",
  ),
  translationKey(
    "Personal data moved outside its allowed regions can be an unlawful transfer under GDPR and similar laws.",
  ),
  translationKey("Sensitive data is being sent to an AI provider"),
  translationKey(
    "AI conversations recorded in OneUptime carry sensitive data to a model provider.",
  ),
  translationKey(
    "Data sent to a model provider leaves your control, may be retained, and is a transfer to a processor.",
  ),
  translationKey("Restricted data is in a store used for AI"),
  translationKey(
    "A store tagged as AI training or retrieval data holds Restricted data.",
  ),
  translationKey(
    "Models and retrieval indexes can repeat what they were given to anyone who asks the right question.",
  ),
  // How to fix each check, step by step
  translationKey("Open the bucket in the S3 console and choose Permissions."),
  translationKey(
    "Under Block public access, choose Edit, turn on all four settings and save.",
  ),
  translationKey(
    'Remove any bucket policy statement whose Principal is "*" without a restricting condition, and any ACL grant to Everyone or Authenticated users.',
  ),
  translationKey(
    "Open the storage account in the Azure portal and choose Configuration.",
  ),
  translationKey("Set Allow Blob anonymous access to Disabled and save."),
  translationKey("Set each container's access level to Private."),
  translationKey(
    "Open the bucket in the Cloud console and choose Permissions.",
  ),
  translationKey("Remove the allUsers and allAuthenticatedUsers principals."),
  translationKey("Turn on Prevent public access."),
  translationKey(
    "Open the dataset in BigQuery and choose Sharing, then Permissions.",
  ),
  translationKey("Remove allUsers and allAuthenticatedUsers."),
  translationKey(
    "Remove every grant to anonymous or all-authenticated principals.",
  ),
  translationKey(
    "If the store must serve public files, move them to a store marked public by design that holds nothing else.",
  ),
  translationKey(
    "Remove bucket policy statements and ACL grants that give s3:PutObject, s3:DeleteObject or WRITE to everyone.",
  ),
  translationKey("Turn on all four Block public access settings."),
  translationKey(
    "Remove every write or delete grant to anonymous or all-authenticated principals.",
  ),
  translationKey("Open the instance in the RDS console and choose Modify."),
  translationKey(
    "Under Connectivity, set Public access to Not publicly accessible.",
  ),
  translationKey("Apply immediately or in the next maintenance window."),
  translationKey("Modify the cluster and turn off Publicly accessible."),
  translationKey(
    "Open the SQL server in the Azure portal and choose Networking.",
  ),
  translationKey(
    "Set Public network access to Disable and use a private endpoint.",
  ),
  translationKey(
    "Open the instance in the Cloud console and choose Connections.",
  ),
  translationKey("Turn off Public IP, and turn on Private IP."),
  translationKey(
    "Turn off the public endpoint, and reach the database through a private network or a bastion.",
  ),
  translationKey(
    "Open the SQL server's Networking page and delete the rule that allows 0.0.0.0 to 255.255.255.255.",
  ),
  translationKey(
    "Add rules only for the addresses that need access, or use a private endpoint.",
  ),
  translationKey(
    "Open the instance's Connections page and remove the 0.0.0.0/0 authorized network.",
  ),
  translationKey(
    "Replace the allow-everything rule with the specific addresses or networks that need access.",
  ),
  translationKey(
    "Open the snapshot in the RDS console, choose Actions, then Share snapshot.",
  ),
  translationKey("Set DB snapshot visibility to Private and save."),
  translationKey("Make the snapshot private."),
  translationKey(
    "Open the snapshot in the RDS console, choose Actions, then Share snapshot, and remove the accounts that should not have it.",
  ),
  translationKey("Stop sharing the snapshot with outside accounts."),
  translationKey(
    "Open the bucket policy and remove, or narrow with conditions, every statement whose Principal is another account.",
  ),
  translationKey(
    "Review each outside principal, and remove the ones that do not need access.",
  ),
  translationKey(
    "Turn security on: set xpack.security.enabled: true in elasticsearch.yml on every node, restart them, and set the built-in users' passwords with elasticsearch-reset-password.",
  ),
  translationKey(
    "If anonymous access is on, remove xpack.security.authc.anonymous.roles, or give the anonymous user a role with no index privileges.",
  ),
  translationKey(
    "Give each application its own user or API key, with only the roles it needs.",
  ),
  translationKey(
    "Turn the security plugin on: remove plugins.security.disabled: true from opensearch.yml and DISABLE_SECURITY_PLUGIN from the nodes' environment, then restart every node.",
  ),
  translationKey(
    "If anonymous authentication is on, set anonymous_auth_enabled: false in the security plugin's config.yml and apply it with securityadmin.sh.",
  ),
  translationKey(
    "Give each application its own internal user, mapped to a role with only the permissions it needs.",
  ),
  translationKey(
    "Require credentials for every request, and give each application its own read-only user.",
  ),
  translationKey(
    "RDS cannot encrypt an existing instance in place: take a snapshot, copy it with encryption on, and restore the copy.",
  ),
  translationKey(
    "Point applications at the restored instance, then delete the old one.",
  ),
  translationKey("Modify the cluster and turn on database encryption."),
  translationKey("Turn on encryption at rest for the store."),
  translationKey(
    "Create a KMS key, then set the bucket's default encryption to SSE-KMS with that key.",
  ),
  translationKey(
    "Encrypt the store with a key you manage in your key service.",
  ),
  translationKey(
    "Add a bucket policy statement that denies every request where aws:SecureTransport is false.",
  ),
  translationKey("Turn on Secure transfer required for the storage account."),
  translationKey("Require SSL connections on the instance."),
  translationKey("Require TLS for every connection to the store."),
  translationKey("Set the storage account's Minimum TLS version to 1.2."),
  translationKey("Set the minimum TLS version to 1.2 or later."),
  translationKey(
    "Modify the instance and set the backup retention period to at least 7 days.",
  ),
  translationKey(
    "Turn on automated backups and keep them for at least 7 days.",
  ),
  translationKey(
    "Open the table's Backups tab and turn on point-in-time recovery.",
  ),
  translationKey("Turn on point-in-time recovery."),
  translationKey("Modify the instance and turn on Deletion protection."),
  translationKey("Turn on deletion protection for the table."),
  translationKey("Turn on deletion protection."),
  translationKey("Turn on Bucket Versioning in the bucket's Properties."),
  translationKey("Turn on soft delete for blobs and containers."),
  translationKey("Turn on Object Versioning or a soft delete policy."),
  translationKey("Turn on versioning or soft delete."),
  translationKey(
    "Turn on server access logging in the bucket's Properties, or CloudTrail data events for the bucket.",
  ),
  translationKey(
    "Add a diagnostic setting for the blob service that sends StorageRead logs to a Log Analytics workspace.",
  ),
  translationKey("Turn on Data Access audit logs for Cloud Storage."),
  translationKey("Turn on access or audit logging for reads."),
  translationKey(
    "Move applications to Microsoft Entra ID, then set Allow storage account key access to Disabled.",
  ),
  translationKey("Set Object Ownership to Bucket owner enforced."),
  translationKey("Turn on uniform bucket-level access."),
  translationKey(
    "Open the store's Who can reach it tab, and remove access that is unused or broader than needed.",
  ),
  translationKey("Rotate every secret found: treat it as leaked."),
  translationKey(
    "Move secrets to a secret manager (AWS Secrets Manager, Azure Key Vault, Google Secret Manager) and delete them from the store.",
  ),
  translationKey(
    "Stop the code that writes security codes, delete the stored codes, and confirm none remain in backups.",
  ),
  translationKey(
    "Tokenize card numbers with your payment provider, or store them encrypted at the field level, and delete the readable copies.",
  ),
  translationKey(
    "Hash passwords with bcrypt, scrypt or argon2 at sign-up and sign-in, migrate the stored ones, and force a reset for every account.",
  ),
  translationKey(
    "Replace the copy with masked or synthetic data, and delete the real data from the non-production store.",
  ),
  translationKey(
    "Confirm the data is no longer needed, then archive it with a retention date, or delete it.",
  ),
  translationKey(
    "Add an owner on the store's Owners tab, or an owner rule under Data Security > Settings that matches its tags.",
  ),
  translationKey(
    "Press Scrub It on each finding to mask that data at ingest from now on.",
  ),
  translationKey(
    "Fix the code that writes it: the finding names the service and the attribute.",
  ),
  translationKey(
    "Rotate the secret first: it has been seen by everyone who can read this telemetry.",
  ),
  translationKey(
    "Press Scrub It to mask it at ingest, then fix the code that writes it.",
  ),
  translationKey(
    "Move the data to an allowed region, or stop replicating it to the disallowed one.",
  ),
  translationKey(
    "If the transfer is lawful (for example under standard contractual clauses), accept the issue and record the basis.",
  ),
  translationKey(
    "Redact sensitive values before prompts are sent, or route these calls to a model you host.",
  ),
  translationKey(
    "Press Scrub It to stop storing the values in OneUptime's copy of the conversation.",
  ),
  translationKey(
    "Remove or mask the Restricted data before it is used to train or ground a model.",
  ),
  // Compliance frameworks: each name and scope
  translationKey("EU General Data Protection Regulation"),
  translationKey("Stores that hold personal data."),
  translationKey("California Consumer Privacy Act, as amended by the CPRA"),
  translationKey("Stores that hold personal information."),
  translationKey("HIPAA Security Rule"),
  translationKey("Stores that hold health data."),
  translationKey("PCI DSS v4.0"),
  translationKey("Stores where card numbers were found."),
  translationKey("SOC 2 Trust Services Criteria"),
  translationKey("Every data store."),
  translationKey("ISO/IEC 27001:2022"),
  translationKey("NIST Cybersecurity Framework 2.0"),
  translationKey("Brazil's General Data Protection Law"),
  translationKey("Stores that hold personal data of people in Brazil."),
  translationKey("India's Digital Personal Data Protection Act, 2023"),
  translationKey("Stores that hold personal data of people in India."),
  // Compliance requirements and their status
  translationKey("Data minimisation"),
  translationKey("Storage limitation"),
  translationKey("Data protection by design and by default"),
  translationKey("Processors"),
  translationKey("Records of processing activities"),
  translationKey("Security of processing"),
  translationKey("Transfers to third countries"),
  translationKey("Collection limited to what is necessary"),
  translationKey("Reasonable security procedures"),
  translationKey("Contingency plan"),
  translationKey("Access control"),
  translationKey("Encryption and decryption"),
  translationKey("Audit controls"),
  translationKey("Transmission security"),
  translationKey(
    "Sensitive authentication data is not kept after authorisation",
  ),
  translationKey("Card numbers are masked when displayed"),
  translationKey("Card numbers are unreadable wherever they are stored"),
  translationKey("Strong cryptography protects card data in transit"),
  translationKey("Access is defined and assigned by need"),
  translationKey("Accounts and their access are reviewed"),
  translationKey("Information access management"),
  translationKey("Access is removed when no longer needed"),
  translationKey("Access rights"),
  translationKey("Authentication factors are unreadable when stored"),
  translationKey("Audit logs record access to card data"),
  translationKey("Backup and recovery"),
  translationKey("Logical access security"),
  translationKey("Transmission of information"),
  translationKey("Monitoring of system components"),
  translationKey("Inventory of information and other associated assets"),
  translationKey("Classification of information"),
  translationKey("Privacy and protection of PII"),
  translationKey("Data masking"),
  translationKey("Data leakage prevention"),
  translationKey("Information backup"),
  translationKey("Logging"),
  translationKey("Use of cryptography"),
  translationKey("Inventories of data and metadata are maintained"),
  translationKey("Access permissions are managed"),
  translationKey("Data at rest is protected"),
  translationKey("Data in transit is protected"),
  translationKey("Backups of data are kept and tested"),
  translationKey("Data and its use are monitored"),
  translationKey("Necessity and purpose limitation"),
  translationKey("International transfer of data"),
  translationKey("Security measures"),
  translationKey("Reasonable security safeguards"),
  translationKey("Erasure when the purpose is served"),
  translationKey("Transfer outside India"),
  translationKey("Passing"),
  translationKey("Failing"),
  translationKey("Not evaluated"),
  // A requirement every store of which a resource turned off (#9555)
  translationKey("Turned off"),
  // What each response action changes, by the kind of store it acts on
  translationKey(
    "Turns off anonymous blob access on the storage account, so no container is readable by anyone on the internet. Anything that reads it without a key stops working. No blob is changed.",
  ),
  translationKey(
    "Enforces public access prevention on the bucket, so nobody on the internet can read it. Anything that reads it publicly stops working. No object is changed.",
  ),
  translationKey(
    "Turns on the bucket's four Block Public Access settings, so nobody on the internet can read it. Anything that reads it publicly - a website, a download link - stops working. No object is changed.",
  ),
  translationKey(
    "Stops sharing the snapshot with everyone, and with any account outside the ones this project has connected. The snapshot itself is not changed.",
  ),
  translationKey(
    "Stops sharing every manual snapshot of it with everyone, and with any account outside the ones this project has connected. No snapshot or database is changed.",
  ),
  translationKey(
    "Turns on versioning for the bucket, so an object that is overwritten or deleted can be restored from its earlier version. Earlier versions are kept, and billed, until a lifecycle rule removes them. No object is changed.",
  ),
  translationKey(
    "Turns on Object Versioning for the bucket, so an object that is overwritten or deleted can be restored from its earlier version. Earlier versions are kept, and billed, until a lifecycle rule removes them. No object is changed.",
  ),
  translationKey(
    "Turns on soft delete for the storage account's blobs and containers, for 14 days: a deleted blob or container can be restored in that time. Deleted data is kept, and billed, for those 14 days. No blob is changed.",
  ),
  translationKey(
    "Sets the bucket's Object Ownership to Bucket owner enforced: object ACLs no longer grant access, and the bucket's policy alone decides who reads it. Anything that is given access through an ACL - another account, a public link - stops working. No object is changed.",
  ),
  translationKey(
    "Turns on uniform bucket-level access: object ACLs no longer grant access, and the bucket's IAM policy alone decides who reads it. Anything that is given access through an ACL stops working, and after 90 days it cannot be turned off again. No object is changed.",
  ),
  translationKey(
    "Turns on Secure transfer required, and sets the minimum TLS version to 1.2, on the storage account: it then takes HTTPS only, with TLS 1.2 or later. Anything that connects over HTTP, or with older TLS, stops working. No blob is changed.",
  ),
  translationKey(
    "Turns on point-in-time recovery for the table, so it can be restored to any second of the last 35 days. AWS bills it by the table's size. No item is changed.",
  ),
];
