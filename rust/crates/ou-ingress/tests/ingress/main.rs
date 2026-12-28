//! The ingress's certificate sidecar (`oneuptime-ingress`), checked as
//! `packages/Nginx/Tests` checked the Node.js sidecar
//! (`CertificateFetch.test.js`, and `HostCertificate.test.js`, which still
//! checks the install script's copy), and as Common's tests checked its
//! database fallback (`NginxCertificateSync`,
//! `NginxConnectsUntilPostgresAnswers`, `NginxCustomCertificatesToDisk`,
//! `NginxAcmeCertificatesToDisk`, `NginxHardeningSidecar`).

mod app_answers;
mod cli;
mod files;
mod from_app;
mod from_database;
mod host_certificate;
mod log;
mod nginx;
mod own_telemetry;
mod status;
mod support;
