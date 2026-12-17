//! Kubernetes objects as OneUptime reads them (`Common/Types/Kubernetes` of the Node
//! server): the k8sobjects records the Kubernetes agent sends, parsed into the rows of
//! a cluster's inventory (`KubernetesResource`, `KubernetesContainer`), and the rules
//! that read those rows. Pure: no IO, so the ingest, the routes and the jobs share it.

pub mod cluster_provider;
pub mod compliance;
pub mod health;
pub mod inventory;
pub mod js;
pub mod js_builtins;
pub mod meaning_keys;
pub mod node_benchmark;
pub mod object_parser;
pub mod object_refresh;
pub mod openshift;
pub mod otlp_kv;
pub mod plain;
pub mod pod_security;
pub mod policy_objects;
pub mod storage_health;
pub mod storage_usage;
