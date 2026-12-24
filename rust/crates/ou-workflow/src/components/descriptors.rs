//! Static built-in workflow component descriptors matching `ComponentID.ts`.

use super::{ComponentCategory, ComponentDescriptor};

/// Argument input types that accept empty-value substitution on non-table components
/// (`SETTINGS_THAT_TAKE_EMPTY_VALUES` in `packages/Common/Types/Workflow/EmptyValues.ts`).
const SETTINGS_THAT_TAKE_EMPTY_VALUES: &[&str] = &[
    "Text",
    "Long Text",
    "Markdown",
    "HTML",
    "Any Type",
    "JSON",
    "List of JSON",
    "Dictionary of String",
    "Switch Cases",
];

struct DescriptorFlags {
    is_trigger: bool,
    is_dry_run_executable: bool,
}

struct DescriptorFields<'a> {
    out_ports: &'a [&'a str],
    json_args: &'a [&'a str],
    sensitive_args: &'a [&'a str],
    sensitive_returns: &'a [&'a str],
}

fn desc(
    id: &str,
    title: &str,
    category: ComponentCategory,
    flags: DescriptorFlags,
    fields: DescriptorFields<'_>,
) -> ComponentDescriptor {
    let empty_value_argument_ids = crate::builder::catalog::component(id)
        .map(|component| {
            component
                .arguments
                .iter()
                .filter(|arg| SETTINGS_THAT_TAKE_EMPTY_VALUES.contains(&arg.input_type.as_str()))
                .map(|arg| arg.id.clone())
                .collect()
        })
        .unwrap_or_default();
    ComponentDescriptor {
        id: id.to_string(),
        title: title.to_string(),
        category,
        is_trigger: flags.is_trigger,
        is_dry_run_executable: flags.is_dry_run_executable,
        out_ports: fields.out_ports.iter().map(|s| (*s).to_string()).collect(),
        json_argument_ids: fields.json_args.iter().map(|s| (*s).to_string()).collect(),
        sensitive_argument_ids: fields
            .sensitive_args
            .iter()
            .map(|s| (*s).to_string())
            .collect(),
        sensitive_return_value_ids: fields
            .sensitive_returns
            .iter()
            .map(|s| (*s).to_string())
            .collect(),
        empty_value_argument_ids,
        table_name: None,
    }
}

/// Returns all 44 static built-in component descriptors matching `ComponentID.ts`.
pub fn static_builtin_descriptors() -> Vec<ComponentDescriptor> {
    let mut out = Vec::with_capacity(44);
    out.extend(trigger_and_control_flow_descriptors());
    out.extend(api_code_and_messaging_descriptors());
    out.extend(data_ai_and_integration_descriptors());
    out
}

fn trigger_and_control_flow_descriptors() -> Vec<ComponentDescriptor> {
    use ComponentCategory::*;
    vec![
        // 5 Triggers
        desc(
            "webhook",
            "Webhook",
            Trigger,
            DescriptorFlags {
                is_trigger: true,
                is_dry_run_executable: true,
            },
            DescriptorFields {
                out_ports: &["out"],
                json_args: &[],
                sensitive_args: &[],
                sensitive_returns: &[],
            },
        ),
        desc(
            "incoming-email",
            "Incoming Email",
            Trigger,
            DescriptorFlags {
                is_trigger: true,
                is_dry_run_executable: true,
            },
            DescriptorFields {
                out_ports: &["out"],
                json_args: &[],
                sensitive_args: &[],
                sensitive_returns: &[],
            },
        ),
        desc(
            "huntress-incident-report",
            "Huntress Incident Report",
            Trigger,
            DescriptorFlags {
                is_trigger: true,
                is_dry_run_executable: true,
            },
            DescriptorFields {
                out_ports: &["out"],
                json_args: &[],
                sensitive_args: &[],
                sensitive_returns: &[],
            },
        ),
        desc(
            "schedule",
            "Schedule",
            Trigger,
            DescriptorFlags {
                is_trigger: true,
                is_dry_run_executable: true,
            },
            DescriptorFields {
                out_ports: &["execute"],
                json_args: &[],
                sensitive_args: &[],
                sensitive_returns: &[],
            },
        ),
        desc(
            "manual",
            "Manual",
            Trigger,
            DescriptorFlags {
                is_trigger: true,
                is_dry_run_executable: true,
            },
            DescriptorFields {
                out_ports: &["success"],
                json_args: &[],
                sensitive_args: &[],
                sensitive_returns: &[],
            },
        ),
        // 8 Control Flow & Orchestration
        desc(
            "if-else",
            "If / Else",
            ControlFlow,
            DescriptorFlags {
                is_trigger: false,
                is_dry_run_executable: true,
            },
            DescriptorFields {
                out_ports: &["yes", "no"],
                json_args: &[],
                sensitive_args: &[],
                sensitive_returns: &[],
            },
        ),
        desc(
            "switch",
            "Switch / Case",
            ControlFlow,
            DescriptorFlags {
                is_trigger: false,
                is_dry_run_executable: true,
            },
            DescriptorFields {
                out_ports: &["default"],
                json_args: &[],
                sensitive_args: &[],
                sensitive_returns: &[],
            },
        ),
        desc(
            "for-each",
            "For Each (Loop)",
            ControlFlow,
            DescriptorFlags {
                is_trigger: false,
                is_dry_run_executable: true,
            },
            DescriptorFields {
                out_ports: &["success", "empty", "error"],
                json_args: &[],
                sensitive_args: &[],
                sensitive_returns: &[],
            },
        ),
        desc(
            "sleep",
            "Sleep",
            ControlFlow,
            DescriptorFlags {
                is_trigger: false,
                is_dry_run_executable: false,
            },
            DescriptorFields {
                out_ports: &["out"],
                json_args: &[],
                sensitive_args: &[],
                sensitive_returns: &[],
            },
        ),
        desc(
            "request-approval",
            "Request Approval",
            ControlFlow,
            DescriptorFlags {
                is_trigger: false,
                is_dry_run_executable: false,
            },
            DescriptorFields {
                out_ports: &["approved", "rejected", "timed-out"],
                json_args: &[],
                sensitive_args: &[],
                sensitive_returns: &[],
            },
        ),
        desc(
            "workflow-run",
            "Execute Workflow",
            ControlFlow,
            DescriptorFlags {
                is_trigger: false,
                is_dry_run_executable: false,
            },
            DescriptorFields {
                out_ports: &["out", "error"],
                json_args: &["arguments"],
                sensitive_args: &[],
                sensitive_returns: &[],
            },
        ),
        desc(
            "runbook-run",
            "Run Runbook",
            ControlFlow,
            DescriptorFlags {
                is_trigger: false,
                is_dry_run_executable: false,
            },
            DescriptorFields {
                out_ports: &["out", "error"],
                json_args: &["inputs"],
                sensitive_args: &[],
                sensitive_returns: &[],
            },
        ),
        desc(
            "log",
            "Log",
            ControlFlow,
            DescriptorFlags {
                is_trigger: false,
                is_dry_run_executable: true,
            },
            DescriptorFields {
                out_ports: &["out"],
                json_args: &[],
                sensitive_args: &[],
                sensitive_returns: &[],
            },
        ),
    ]
}

fn api_code_and_messaging_descriptors() -> Vec<ComponentDescriptor> {
    use ComponentCategory::*;
    vec![
        // 6 HTTP / API
        desc(
            "api-get",
            "API Get (JSON)",
            Api,
            DescriptorFlags {
                is_trigger: false,
                is_dry_run_executable: false,
            },
            DescriptorFields {
                out_ports: &["success", "error"],
                json_args: &["request-body"],
                sensitive_args: &["request-headers"],
                sensitive_returns: &[],
            },
        ),
        desc(
            "api-get-by-id",
            "API Get By ID (JSON)",
            Api,
            DescriptorFlags {
                is_trigger: false,
                is_dry_run_executable: false,
            },
            DescriptorFields {
                out_ports: &["success", "error"],
                json_args: &[],
                sensitive_args: &["request-headers"],
                sensitive_returns: &[],
            },
        ),
        desc(
            "api-post",
            "API Post (JSON)",
            Api,
            DescriptorFlags {
                is_trigger: false,
                is_dry_run_executable: false,
            },
            DescriptorFields {
                out_ports: &["success", "error"],
                json_args: &["request-body"],
                sensitive_args: &["request-headers"],
                sensitive_returns: &[],
            },
        ),
        desc(
            "api-put",
            "API Put (JSON)",
            Api,
            DescriptorFlags {
                is_trigger: false,
                is_dry_run_executable: false,
            },
            DescriptorFields {
                out_ports: &["success", "error"],
                json_args: &["request-body"],
                sensitive_args: &["request-headers"],
                sensitive_returns: &[],
            },
        ),
        desc(
            "api-patch",
            "API Patch (JSON)",
            Api,
            DescriptorFlags {
                is_trigger: false,
                is_dry_run_executable: false,
            },
            DescriptorFields {
                out_ports: &["success", "error"],
                json_args: &["request-body"],
                sensitive_args: &["request-headers"],
                sensitive_returns: &[],
            },
        ),
        desc(
            "api-delete",
            "API Delete (JSON)",
            Api,
            DescriptorFlags {
                is_trigger: false,
                is_dry_run_executable: false,
            },
            DescriptorFields {
                out_ports: &["success", "error"],
                json_args: &["request-body"],
                sensitive_args: &["request-headers"],
                sensitive_returns: &[],
            },
        ),
        // 2 Custom JS
        desc(
            "javascript",
            "Run Custom JavaScript",
            CustomCode,
            DescriptorFlags {
                is_trigger: false,
                is_dry_run_executable: false,
            },
            DescriptorFields {
                out_ports: &["success", "error"],
                json_args: &["arguments"],
                sensitive_args: &[],
                sensitive_returns: &[],
            },
        ),
        desc(
            "javascript-check",
            "Check With JavaScript",
            CustomCode,
            DescriptorFlags {
                is_trigger: false,
                is_dry_run_executable: false,
            },
            DescriptorFields {
                out_ports: &["yes", "no", "error"],
                json_args: &["arguments"],
                sensitive_args: &[],
                sensitive_returns: &[],
            },
        ),
        // 11 Messaging & On-Call
        desc(
            "send-email",
            "Send Email",
            MessagingAndOnCall,
            DescriptorFlags {
                is_trigger: false,
                is_dry_run_executable: false,
            },
            DescriptorFields {
                out_ports: &["success", "error"],
                json_args: &[],
                sensitive_args: &["smtp-password"],
                sensitive_returns: &[],
            },
        ),
        desc(
            "slack-send-message-to-channel",
            "Send Message to Slack",
            MessagingAndOnCall,
            DescriptorFlags {
                is_trigger: false,
                is_dry_run_executable: false,
            },
            DescriptorFields {
                out_ports: &["success", "error"],
                json_args: &[],
                sensitive_args: &["webhook-url"],
                sensitive_returns: &[],
            },
        ),
        desc(
            "discord-send-message-to-channel",
            "Send Message to Discord",
            MessagingAndOnCall,
            DescriptorFlags {
                is_trigger: false,
                is_dry_run_executable: false,
            },
            DescriptorFields {
                out_ports: &["success", "error"],
                json_args: &[],
                sensitive_args: &["webhook-url"],
                sensitive_returns: &[],
            },
        ),
        desc(
            "microsoft-teams-send-message-to-channel",
            "Send Message to Teams",
            MessagingAndOnCall,
            DescriptorFlags {
                is_trigger: false,
                is_dry_run_executable: false,
            },
            DescriptorFields {
                out_ports: &["success", "error"],
                json_args: &[],
                sensitive_args: &["webhook-url"],
                sensitive_returns: &[],
            },
        ),
        desc(
            "telegram-send-message-to-chat",
            "Send Message to Telegram",
            MessagingAndOnCall,
            DescriptorFlags {
                is_trigger: false,
                is_dry_run_executable: false,
            },
            DescriptorFields {
                out_ports: &["success", "error"],
                json_args: &[],
                sensitive_args: &["bot-token"],
                sensitive_returns: &[],
            },
        ),
        desc(
            "irc-send-message-to-channel",
            "Send Message to IRC",
            MessagingAndOnCall,
            DescriptorFlags {
                is_trigger: false,
                is_dry_run_executable: false,
            },
            DescriptorFields {
                out_ports: &["success", "error"],
                json_args: &[],
                sensitive_args: &["channel-key", "server-password", "sasl-password"],
                sensitive_returns: &[],
            },
        ),
        desc(
            "mattermost-send-message-to-channel",
            "Send Message to Mattermost",
            MessagingAndOnCall,
            DescriptorFlags {
                is_trigger: false,
                is_dry_run_executable: false,
            },
            DescriptorFields {
                out_ports: &["success", "error"],
                json_args: &[],
                sensitive_args: &["webhook-url"],
                sensitive_returns: &[],
            },
        ),
        desc(
            "page-users",
            "Page Users",
            MessagingAndOnCall,
            DescriptorFlags {
                is_trigger: false,
                is_dry_run_executable: false,
            },
            DescriptorFields {
                out_ports: &["success", "error"],
                json_args: &[],
                sensitive_args: &[],
                sensitive_returns: &[],
            },
        ),
        desc(
            "page-team",
            "Page a Team",
            MessagingAndOnCall,
            DescriptorFlags {
                is_trigger: false,
                is_dry_run_executable: false,
            },
            DescriptorFields {
                out_ports: &["success", "error"],
                json_args: &[],
                sensitive_args: &[],
                sensitive_returns: &[],
            },
        ),
        desc(
            "page-on-call",
            "Page Whoever Is On Call",
            MessagingAndOnCall,
            DescriptorFlags {
                is_trigger: false,
                is_dry_run_executable: false,
            },
            DescriptorFields {
                out_ports: &["success", "error"],
                json_args: &[],
                sensitive_args: &[],
                sensitive_returns: &[],
            },
        ),
        desc(
            "page-on-call-policy",
            "Page an On-Call Policy",
            MessagingAndOnCall,
            DescriptorFlags {
                is_trigger: false,
                is_dry_run_executable: false,
            },
            DescriptorFields {
                out_ports: &["success", "error"],
                json_args: &[],
                sensitive_args: &[],
                sensitive_returns: &[],
            },
        ),
    ]
}

fn data_ai_and_integration_descriptors() -> Vec<ComponentDescriptor> {
    use ComponentCategory::*;
    vec![
        // 12 Data, AI & Integrations
        desc(
            "json-to-text",
            "JSON to Text",
            DataAiAndIntegrations,
            DescriptorFlags {
                is_trigger: false,
                is_dry_run_executable: true,
            },
            DescriptorFields {
                out_ports: &["success", "error"],
                json_args: &["json"],
                sensitive_args: &[],
                sensitive_returns: &[],
            },
        ),
        desc(
            "text-to-json",
            "Text to JSON",
            DataAiAndIntegrations,
            DescriptorFlags {
                is_trigger: false,
                is_dry_run_executable: true,
            },
            DescriptorFields {
                out_ports: &["success", "error"],
                json_args: &[],
                sensitive_args: &[],
                sensitive_returns: &[],
            },
        ),
        desc(
            "merge-json",
            "Merge JSON",
            DataAiAndIntegrations,
            DescriptorFlags {
                is_trigger: false,
                is_dry_run_executable: true,
            },
            DescriptorFields {
                out_ports: &["success", "error"],
                json_args: &["json1", "json2"],
                sensitive_args: &[],
                sensitive_returns: &[],
            },
        ),
        desc(
            "transform-data",
            "Transform Data",
            DataAiAndIntegrations,
            DescriptorFlags {
                is_trigger: false,
                is_dry_run_executable: true,
            },
            DescriptorFields {
                out_ports: &["success", "error"],
                json_args: &[],
                sensitive_args: &[],
                sensitive_returns: &[],
            },
        ),
        desc(
            "ai-generate-text",
            "Generate Text with AI",
            DataAiAndIntegrations,
            DescriptorFlags {
                is_trigger: false,
                is_dry_run_executable: false,
            },
            DescriptorFields {
                out_ports: &["success", "error"],
                json_args: &["context", "output-schema"],
                sensitive_args: &["system-prompt", "prompt", "context"],
                sensitive_returns: &["response", "structured-output"],
            },
        ),
        desc(
            "verify-production-health",
            "Verify Production Health",
            DataAiAndIntegrations,
            DescriptorFlags {
                is_trigger: false,
                is_dry_run_executable: false,
            },
            DescriptorFields {
                out_ports: &["healthy", "regressed"],
                json_args: &[],
                sensitive_args: &[],
                sensitive_returns: &[],
            },
        ),
        desc(
            "get-files-from-markdown",
            "Get Files From Markdown",
            DataAiAndIntegrations,
            DescriptorFlags {
                is_trigger: false,
                is_dry_run_executable: false,
            },
            DescriptorFields {
                out_ports: &["success", "error"],
                json_args: &[],
                sensitive_args: &[],
                sensitive_returns: &["files"],
            },
        ),
        desc(
            "get-attachments-from-record",
            "Get Attachments From Record",
            DataAiAndIntegrations,
            DescriptorFlags {
                is_trigger: false,
                is_dry_run_executable: false,
            },
            DescriptorFields {
                out_ports: &["success", "error"],
                json_args: &[],
                sensitive_args: &[],
                sensitive_returns: &["files"],
            },
        ),
        desc(
            "incident-from-another-tool",
            "Incident From Another Tool",
            DataAiAndIntegrations,
            DescriptorFlags {
                is_trigger: false,
                is_dry_run_executable: false,
            },
            DescriptorFields {
                out_ports: &["opened", "updated", "unchanged", "error"],
                json_args: &["custom-fields"],
                sensitive_args: &[],
                sensitive_returns: &[],
            },
        ),
        desc(
            "alert-from-another-tool",
            "Alert From Another Tool",
            DataAiAndIntegrations,
            DescriptorFlags {
                is_trigger: false,
                is_dry_run_executable: false,
            },
            DescriptorFields {
                out_ports: &["opened", "updated", "unchanged", "error"],
                json_args: &["custom-fields"],
                sensitive_args: &[],
                sensitive_returns: &[],
            },
        ),
        desc(
            "openstack-propose-fix",
            "Propose an OpenStack fix",
            DataAiAndIntegrations,
            DescriptorFlags {
                is_trigger: false,
                is_dry_run_executable: false,
            },
            DescriptorFields {
                out_ports: &["success", "error"],
                json_args: &[],
                sensitive_args: &[],
                sensitive_returns: &[],
            },
        ),
        desc(
            "zabbix-update-problem",
            "Update Zabbix Problem",
            DataAiAndIntegrations,
            DescriptorFlags {
                is_trigger: false,
                is_dry_run_executable: false,
            },
            DescriptorFields {
                out_ports: &["updated", "unchanged", "error"],
                json_args: &[],
                sensitive_args: &["api-token"],
                sensitive_returns: &[],
            },
        ),
    ]
}

// ============================================================================
// Pure Data Transformation Components
// ============================================================================

// ============================================================================
// Integration & Dynamic BaseModel Components
// ============================================================================
