//! The app's answers, copied: each answer in `tests/fixtures/app_answers` is
//! what the app's route (`packages/App/API/IngressCertificates.ts`) answers
//! for an installation's rows, to the byte, as Common's
//! `IngressCertificatesFromTheApp.test.ts` holds it. Copied from the app,
//! each writes the files the copy from the database writes from the same
//! rows, with the same modes. So a change to either side that would leave
//! nginx serving something else, from the app than from the database, fails
//! one of the two suites, as it failed that suite when it ran both sides in
//! Node.js.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use ou_admin::certificates::{AcmeCertificateRow, CustomDomainKind, UploadedCertificateRow};
use ou_ingress::from_app::{Copied, Set};
use ou_ingress::Env;

use crate::support::{
    acme_batches, acme_row, env_of, failed, mode_of, response, uploaded_row, with, App, Failure,
    Ingress, Rows, TestResult, NDJSON,
};

const PRIMARY_HOSTNAME: &str = "oneuptime.acme.com";

/// The app's answer, as the fixture `name` has it.
fn app_answer(name: &str) -> Result<String, Failure> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("app_answers")
        .join(format!("{name}.ndjson"));
    Ok(std::fs::read_to_string(path)?)
}

/// A certificate its owner uploaded for `domain`, as the TypeScript suite's
/// `uploaded` makes it.
fn uploaded(domain: &str, by: &str) -> UploadedCertificateRow {
    uploaded_row(
        domain,
        &format!("certificate of {domain}, uploaded by {by}\n"),
        &format!("key of {domain}, uploaded by {by}\n"),
    )
}

/// The `index`th Let's Encrypt certificate, for `domain`, as the TypeScript
/// suite's `letsEncrypt` makes it.
fn lets_encrypt(index: usize, domain: &str) -> AcmeCertificateRow {
    acme_row(
        index,
        domain,
        &format!("certificate of {domain}, from Let's Encrypt\n"),
        &format!("key of {domain}, from Let's Encrypt\n"),
    )
}

/// The uploaded certificates of `kind`: one name on two kinds, and one
/// written as an operator might.
fn uploaded_of(kind: CustomDomainKind) -> Vec<UploadedCertificateRow> {
    match kind {
        CustomDomainKind::StatusPage => vec![
            uploaded("status.acme.com", "a status page"),
            uploaded(" Shared.Acme.com ", "a status page"),
        ],
        CustomDomainKind::Dashboard => vec![
            uploaded("shared.acme.com", "a dashboard"),
            uploaded("dash.acme.com", "a dashboard"),
        ],
        CustomDomainKind::Form => vec![uploaded("form.acme.com", "a form")],
    }
}

/// The TypeScript suite's `installation()`: the uploaded certificates above,
/// and Let's Encrypt ones (the primary host's, one for a name with an
/// uploaded certificate, one whose key no longer decrypts, and the ACME
/// account's own record), in the order of their ids. Without the primary
/// host's when `primary_host_issued` is false.
fn installation(primary_host_issued: bool) -> Rows {
    let acme: Vec<AcmeCertificateRow> = [
        lets_encrypt(0, PRIMARY_HOSTNAME),
        lets_encrypt(1, "status.acme.com"),
        lets_encrypt(2, "le.acme.com"),
        lets_encrypt(3, "Mixed.Acme.com"),
        acme_row(
            4,
            "undecryptable.acme.com",
            "certificate of undecryptable.acme.com, from Let's Encrypt\n",
            "",
        ),
        lets_encrypt(5, "__oneuptime_acme_account_key__"),
        lets_encrypt(6, "le2.acme.com"),
    ]
    .into_iter()
    .filter(|row| primary_host_issued || row.domain.as_deref() != Some(PRIMARY_HOSTNAME))
    .collect();
    let mut rows = Rows::new();
    rows.uploaded = Box::new(|kind| Ok(uploaded_of(kind)));
    rows.uploaded_domains = Box::new(|kind| {
        Ok(uploaded_of(kind)
            .into_iter()
            .map(|row| row.full_domain)
            .collect())
    });
    rows.acme_of = Box::new({
        let acme = acme.clone();
        move |domain| {
            Ok(acme
                .iter()
                .find(|row| row.domain.as_deref() == Some(domain.as_str()))
                .cloned())
        }
    });
    rows.acme_after = Box::new(acme_batches(acme));
    rows
}

/// The files under an ingress's certificates' folder, by their path under
/// it: their content and their mode.
fn files_of(ingress: &Ingress) -> Result<BTreeMap<String, (String, u32)>, Failure> {
    fn visit(
        root: &Path,
        folder: &Path,
        files: &mut BTreeMap<String, (String, u32)>,
    ) -> Result<(), Failure> {
        if !folder.exists() {
            return Ok(());
        }
        for entry in std::fs::read_dir(folder)? {
            let path = entry?.path();
            if path.is_dir() {
                visit(root, &path, files)?;
                continue;
            }
            let name = path.strip_prefix(root)?.display().to_string();
            files.insert(name, (std::fs::read_to_string(&path)?, mode_of(&path)?));
        }
        Ok(())
    }
    let mut files = BTreeMap::new();
    let root = ingress.paths.certificates_directory.clone();
    visit(&root, &root, &mut files)?;
    Ok(files)
}

/// The fixture `name` copied from the app as `set`, by an ingress of its
/// own run with `env` added to the app's: what the copy did, and the ingress.
async fn copied_from_app(
    name: &str,
    set: Set,
    env: &[(&str, &str)],
) -> Result<(Copied, Ingress), Failure> {
    let app = App::start().await?;
    let ingress = Ingress::new()?;
    app.answer_with(response(
        200,
        &[("Content-Type", NDJSON), ("Cache-Control", "no-store")],
        &app_answer(name)?,
    ));
    let copied = ingress
        .copies_from_app(with(app.env(), env))
        .copy_set(set)
        .await
        .map_err(failed)?;
    Ok((copied, ingress))
}

/// nginx's runs, with each ingress's own configuration's path left out.
fn calls_of(ingress: &Ingress) -> Vec<String> {
    ingress
        .calls()
        .iter()
        .map(|call| call.replace(&ingress.conf(), "nginx.conf"))
        .collect()
}

#[tokio::test]
async fn the_custom_domains_answer_writes_the_files_the_database_copy_writes_from_the_same_rows_with_the_same_modes(
) -> TestResult {
    let (copied, from_the_app) = copied_from_app("custom-domains", Set::CustomDomains, &[]).await?;
    // shared.acme.com once: the dashboard's, as the database copy's files end.
    assert_eq!(
        copied,
        Copied {
            certificates: 8,
            files_written: 16,
            write_failures: 0,
            unchanged: false,
        }
    );

    let ingress = Ingress::new()?;
    let from_database = ingress.copies_from_database(Arc::new(installation(true)), Env::new());
    assert_eq!(from_database.write_uploaded_certificates().await, Ok(true));
    assert_eq!(
        from_database.write_lets_encrypt_certificates().await,
        Ok(true)
    );

    let files = files_of(&from_the_app)?;
    assert_eq!(files, files_of(&ingress)?);
    // What the rows make of it, spelled out.
    let mut expected: Vec<String> = [
        "dash.acme.com",
        "form.acme.com",
        "le.acme.com",
        "le2.acme.com",
        "mixed.acme.com",
        PRIMARY_HOSTNAME,
        "shared.acme.com",
        "status.acme.com",
    ]
    .iter()
    .flat_map(|domain| {
        [
            format!("StatusPageCerts/{domain}.crt"),
            format!("StatusPageCerts/{domain}.key"),
        ]
    })
    .collect();
    expected.sort();
    assert_eq!(files.keys().cloned().collect::<Vec<_>>(), expected);
    assert_eq!(
        files.get("StatusPageCerts/shared.acme.com.crt"),
        Some(&(
            "certificate of shared.acme.com, uploaded by a dashboard\n".to_string(),
            0o644
        ))
    );
    assert_eq!(
        files.get("StatusPageCerts/status.acme.com.key"),
        Some(&(
            "key of status.acme.com, uploaded by a status page\n".to_string(),
            0o600
        ))
    );
    assert_eq!(
        files.get("StatusPageCerts/mixed.acme.com.crt"),
        Some(&(
            "certificate of Mixed.Acme.com, from Let's Encrypt\n".to_string(),
            0o644
        ))
    );
    Ok(())
}

#[tokio::test]
async fn the_primary_hosts_answer_writes_the_files_the_database_copy_writes_and_nginx_is_reloaded_for_it_as_it_is_from_the_database(
) -> TestResult {
    let (copied, from_the_app) = copied_from_app(
        "primary-host",
        Set::PrimaryHost,
        &[("PROVISION_SSL", "true")],
    )
    .await?;
    assert_eq!(
        copied,
        Copied {
            certificates: 1,
            files_written: 2,
            write_failures: 0,
            unchanged: false,
        }
    );

    let ingress = Ingress::new()?;
    let from_database = ingress.copies_from_database(
        Arc::new(installation(true)),
        env_of(&[("PROVISION_SSL", "true"), ("HOST", PRIMARY_HOSTNAME)]),
    );
    assert_eq!(
        from_database.write_primary_host_certificate().await,
        Ok(true)
    );

    let files = files_of(&from_the_app)?;
    assert_eq!(files, files_of(&ingress)?);
    assert_eq!(
        files.keys().cloned().collect::<Vec<_>>(),
        [
            format!("ServerCerts/{PRIMARY_HOSTNAME}.crt"),
            format!("ServerCerts/{PRIMARY_HOSTNAME}.key")
        ]
    );
    assert_eq!(calls_of(&from_the_app), calls_of(&ingress));
    assert_eq!(
        calls_of(&from_the_app),
        [
            format!("envsubst {PRIMARY_HOSTNAME}"),
            "nginx -t -c nginx.conf".to_string(),
            "nginx -c nginx.conf -s reload".to_string()
        ]
    );
    Ok(())
}

#[tokio::test]
async fn the_primary_hosts_answer_before_its_certificate_is_issued_writes_nothing_as_the_database_copy_writes_nothing(
) -> TestResult {
    let (copied, from_the_app) = copied_from_app(
        "primary-host-not-issued",
        Set::PrimaryHost,
        &[("PROVISION_SSL", "true")],
    )
    .await?;
    assert_eq!(copied, Copied::default());

    let ingress = Ingress::new()?;
    let from_database = ingress.copies_from_database(
        Arc::new(installation(false)),
        env_of(&[("PROVISION_SSL", "true"), ("HOST", PRIMARY_HOSTNAME)]),
    );
    assert_eq!(
        from_database.write_primary_host_certificate().await,
        Ok(true)
    );

    assert_eq!(files_of(&from_the_app)?, BTreeMap::new());
    assert_eq!(files_of(&ingress)?, BTreeMap::new());
    assert!(from_the_app.calls().is_empty());
    assert!(ingress.calls().is_empty());
    Ok(())
}
