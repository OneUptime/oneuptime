//! What OneUptime's own servers do with a connection string somebody saved: they connect to the
//! hosts it names and sign in with what it holds, and bring nothing of the machine they run on.

use crate::support::TestResult;
use mongodb::options::{AuthMechanism, ConnectionString, Tls};
use ou_domain_platform::data_observability::collection::database_connection_hosts;

const FILES: &str = "tlsCAFile, tlsCertificateKeyFile and tlsCRLFile name files on the machine that connects, so OneUptime's servers cannot use them. Connect it through a probe.";
const SIGN_IN: &str = "OneUptime's servers sign in to MongoDB only with a user name and password: SCRAM-SHA-256, SCRAM-SHA-1 or PLAIN. Connect it through a probe to sign in another way.";
const ROUTE: &str = "OneUptime's servers connect only to the hosts a MongoDB connection string names, so it cannot set proxyHost or srvServiceName. Connect it through a probe.";

/// Why a MongoDB connection string with `options` is refused, if it is.
fn refusal(options: &str) -> Option<String> {
    let text = format!("mongodb://reader:hunter2-secret@db.example.com/shop?{options}");
    database_connection_hosts("mongodb", &text).err()
}

#[test]
fn a_mongodb_connection_string_signs_in_with_what_it_holds() {
    for options in [
        "",
        "authSource=admin",
        "authMechanism=SCRAM-SHA-256&authSource=admin",
        "authMechanism=SCRAM-SHA-1",
        "authmechanism=SCRAM%2DSHA%2D1",
        "authMechanism=PLAIN&authSource=%24external&tls=true",
        "authMechanism=MONGODB-X509&tls=true",
        "authMechanism=DEFAULT",
    ] {
        assert_eq!(refusal(options), None, "{options}");
    }
    for options in [
        "authMechanism=MONGODB-OIDC",
        "authMechanism=MONGODB-AWS",
        "authMechanism=GSSAPI",
        "authMechanism=MONGODB%2DAWS",
        "AUTHMECHANISM=MONGODB-OIDC",
        "retryWrites=true&authMechanism=MONGODB-OIDC&tls=true",
        // An exact name says which sign-in is meant, and nothing else does.
        "authMechanism=",
        "authMechanism=SCRAM",
        "authMechanism=scram-sha-256",
        "authMechanismProperties=ENVIRONMENT:k8s",
        "authMechanism=PLAIN&authMechanismProperties=SERVICE_NAME:other",
    ] {
        assert_eq!(refusal(options).as_deref(), Some(SIGN_IN), "{options}");
    }
}

#[test]
fn a_mongodb_connection_string_names_no_file_and_no_other_way_to_the_server() {
    for options in [
        "tlsCAFile=/etc/ca.pem",
        "tlsCertificateKeyFile=/etc/key.pem",
        "tlsCRLFile=/etc/crl.pem",
        "tls=true&TLSCAFILE=%2Fetc%2Fca.pem",
        "appName=shop&tlscafile",
    ] {
        assert_eq!(refusal(options).as_deref(), Some(FILES), "{options}");
    }
    for options in [
        "proxyHost=proxy.example.com",
        "proxyHost=proxy.example.com&proxyPort=1080",
        "proxyUsername=u",
        "proxyPassword=p",
        "PROXYPORT=1080",
        "srvServiceName=other",
    ] {
        assert_eq!(refusal(options).as_deref(), Some(ROUTE), "{options}");
    }
    // Neither a password nor another option's value is one of these.
    for text in [
        "mongodb://reader:tlsCAFile%3Da@db.example.com/shop",
        "mongodb://reader:p@db.example.com/shop?appName=tlsCAFile&tlsAllowInvalidHostnames=true",
        "mongodb://reader:p@db.example.com/shop?appName=a%26proxyHost%3Db",
        "mongodb+srv://reader:p@cluster.example.com/?retryWrites=true&w=majority",
    ] {
        assert!(database_connection_hosts("mongodb", text).is_ok(), "{text}");
    }
}

/// The driver connects, so its reading of a connection string is the one that counts. Whatever it
/// takes for a file, a sign-in of the machine's own or another name to ask for is refused.
#[test]
fn what_the_driver_would_take_from_this_machine_is_refused() -> TestResult {
    for text in [
        "mongodb://db.example.com/?tlsCAFile=/etc/ca.pem",
        "mongodb://db.example.com/?appName=shop#&tlsCAFile=/etc/ca.pem",
        "mongodb://db.example.com/?tls=true&tlscertificatekeyfile=%2Fetc%2Fkey.pem#",
        "mongodb://u:a%3Fb@db.example.com/shop?tlsCAFile=/etc/ca.pem",
        "mongodb://db.example.com/?authMechanism=MONGODB-OIDC&authMechanismProperties=ENVIRONMENT:k8s",
        "mongodb://db.example.com/?appName=#&AuthMechanism=MONGODB%2DOIDC&authMechanismProperties=ENVIRONMENT:k8s",
        "mongodb+srv://cluster.example.com/?srvServiceName=other",
    ] {
        let read = ConnectionString::parse(text)?;
        let names_a_file = matches!(
            &read.tls,
            Some(Tls::Enabled(tls)) if tls.ca_file_path.is_some() || tls.cert_key_file_path.is_some()
        );
        let mechanism = read.credential.and_then(|credential| credential.mechanism);
        let is_the_machines = mechanism == Some(AuthMechanism::MongoDbOidc);
        let asks_elsewhere = read.srv_service_name.is_some();
        assert!(names_a_file || is_the_machines || asks_elsewhere, "{text}");
        for text in [text.to_string(), format!(" {text}\n")] {
            assert!(database_connection_hosts("mongodb", &text).is_err(), "{text:?}");
        }
    }
    Ok(())
}

/// The settings of a session are the server's: how long a statement may take, and that it only
/// reads. What says to a pooler which database is meant is no such setting.
#[test]
fn a_postgresql_connection_string_sets_nothing_of_the_session() {
    for options in [
        "options=-c%20statement_timeout%3D0",
        "options=--statement_timeout%3D0",
        "options[statement_timeout]=0",
        "options%5Bdefault_transaction_read_only%5D=off",
        "sslmode=require&options[statement_timeout]=0",
    ] {
        let text = format!("postgres://reader:p@db.example.com/shop?{options}");
        let refused = database_connection_hosts("postgresql", &text).err();
        let refused = refused.unwrap_or_default();
        assert!(
            refused.contains("options parameter"),
            "{options}: {refused}"
        );
    }
    for options in ["options=endpoint%3Dep-example-123456", "optional=1"] {
        let text = format!("postgres://reader:p@db.example.com/shop?{options}");
        let hosts = database_connection_hosts("postgresql", &text);
        assert_eq!(hosts, Ok(vec!["db.example.com".to_string()]), "{options}");
    }
}
