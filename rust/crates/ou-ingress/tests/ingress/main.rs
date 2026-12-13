//! The ingress's certificate sidecar (`oneuptime-ingress`), checked as
//! `packages/Nginx/Tests` checks the Node sidecar (`CertificateFetch.test.js`,
//! `HostCertificate.test.js`), and as Common's tests check its database
//! fallback (`NginxCertificateSync`, `NginxConnectsUntilPostgresAnswers`,
//! `NginxCustomCertificatesToDisk`, `NginxAcmeCertificatesToDisk`,
//! `NginxHardeningSidecar`).

mod cli;
mod files;
mod from_app;
mod from_database;
mod host_certificate;
mod log;
mod nginx;
mod status;
mod support;
