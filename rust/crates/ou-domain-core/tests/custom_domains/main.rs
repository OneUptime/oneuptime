//! Custom domains, from the record being found to the certificate being renewed (#14509,
//! #14833): the jobs that verify, order, renew and report their certificates, the Custom
//! Domains pages' routes, and the installation's own host's certificate, on a fresh PostgreSQL.

mod jobs;
mod routes;
mod world;
