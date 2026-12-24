//! The real executors, each run as the worker runs it (through the registry
//! `register_executors` fills) on a database holding the schema a new
//! installation has.

mod ai_agent_status;
mod audit_regression_fixes;
mod container_host_counts;
mod credentials_at_rest;
mod criteria_not_judged;
mod domains;
mod external_calendars;
mod fixtures;
mod given_up;
mod health_record;
mod kubernetes_cleanup;
mod kubernetes_compliance;
mod llm_budgets;
mod monitor_status_follow_up;
mod monitor_status_timelines;
mod monitor_template_sweep;
mod no_probe_can_check;
mod no_probe_can_ping;
mod notices_behind;
mod on_call_page_counts;
mod openstack_left;
mod own_changes;
mod probe_connection_status;
mod probe_major_release;
mod probes_news;
mod recording_rules;
mod registry;
mod retention;
mod runner_status;
mod scheduled_maintenance;
mod served_certificate;
mod server_alerts;
mod server_credentials;
mod serverless_instances;
mod shown_images;
mod stored_checks;
mod subscriber_notification_workflows;
mod support;
mod update_check;
mod user_on_call_log;
mod webhook_log;
mod workspace_apps;
mod workspace_summaries;
mod workspace_user_groups;
