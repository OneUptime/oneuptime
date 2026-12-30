//! Consolidated integration tests for `ou-http-kit` (#15509).

mod app_clients_trust_process_roots;
mod certificate_codes;
mod cluster_key_answer;
mod egress;
mod https_proxies;
mod marks_in_sources;
mod older_servers;
mod outbound_proxy;
mod pinned_clients;
mod pinned_request_errors;
mod pinned_request_proxy;
mod process_roots;
mod reading_certificates;
mod request_host;
mod requests_around_the_proxy;
mod secrets_given_as_files;
mod several_addresses;
mod sign_ins_to_aws_roles;
mod tls_options;
mod trust_roots;
