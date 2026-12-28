//! How a search cluster - Elasticsearch, OpenSearch - is reached to sample it (shared with
//! custom probes in [`ou_data_source_reader::search_cluster`]).

pub use ou_data_source_reader::search_cluster::{
    read_search_connection, ClusterTls, SearchConnection,
};
