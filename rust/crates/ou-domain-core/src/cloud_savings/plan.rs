//! Which change a saving is, as OneUptime would make it (Node's `getCloudSavingsActionPlan`
//! and its helpers in `Types/Cloud/CloudSavingsAction.ts`), or why OneUptime does not make
//! it; and whether its resource is declared in infrastructure code
//! (`CloudAiTargets.getManagedAsCode`, `readDeclaredCode`).
//!
//! Node's patterns are matched by hand, as a JavaScript regular expression without the `u`
//! flag matches them: `\b` is a boundary between ASCII word characters and the rest.

use super::target::{
    read_aws, read_azure, read_gcp, Target, AWS, AZURE, GCP, TYPE_ADDRESS, TYPE_DATABASE,
    TYPE_IMAGE, TYPE_INSTANCE, TYPE_SNAPSHOT, TYPE_VOLUME,
};
use serde_json::{Map, Value};

/// Stops an instance.
pub const STOP_INSTANCE: &str = "StopInstance";
/// Stops an RDS database.
pub const STOP_DATABASE: &str = "StopDatabase";
/// Changes an EBS volume's type (gp2 to gp3).
pub const CHANGE_VOLUME_TYPE: &str = "ChangeVolumeType";
/// Deletes a disk.
pub const DELETE_VOLUME: &str = "DeleteVolume";
/// Deletes a snapshot.
pub const DELETE_SNAPSHOT: &str = "DeleteSnapshot";
/// Deletes an image.
pub const DELETE_IMAGE: &str = "DeleteImage";
/// Releases a public address.
pub const RELEASE_ADDRESS: &str = "ReleaseAddress";
/// Resizes an instance.
pub const RESIZE_INSTANCE: &str = "ResizeInstance";
/// Resizes an RDS database.
pub const RESIZE_DATABASE: &str = "ResizeDatabase";

/// One press puts it back.
pub const UNDO_UNDOABLE: &str = "Undoable";
/// Made again from the final snapshot taken before it was deleted.
pub const UNDO_FROM_SNAPSHOT: &str = "FromSnapshot";
/// Gone for good.
pub const UNDO_NEVER: &str = "Never";

/// Group for stopping idle instances and databases (`CloudSavingsActionGroup.Stop`).
pub const ACTION_GROUP_STOP: &str = "Stop";
/// Group for changing gp2 volumes to gp3 (`CloudSavingsActionGroup.ChangeVolumeType`).
pub const ACTION_GROUP_CHANGE_VOLUME_TYPE: &str = "ChangeVolumeType";
/// Group for resizing instances and databases (`CloudSavingsActionGroup.Resize`).
pub const ACTION_GROUP_RESIZE: &str = "Resize";
/// Group for deleting unattached disks after a final snapshot (`CloudSavingsActionGroup.DeleteVolume`).
pub const ACTION_GROUP_DELETE_VOLUME: &str = "DeleteVolume";

/// All action groups an AI savings rule may cover (`CLOUD_SAVINGS_ACTION_GROUPS`).
pub const ACTION_GROUPS: &[&str] = &[
    ACTION_GROUP_STOP,
    ACTION_GROUP_CHANGE_VOLUME_TYPE,
    ACTION_GROUP_RESIZE,
    ACTION_GROUP_DELETE_VOLUME,
];

/// Whether `value` is a known `CloudSavingsActionGroup` (`isCloudSavingsActionGroup`).
pub fn is_action_group(value: &str) -> bool {
    ACTION_GROUPS.contains(&value)
}

/// The group a kind belongs to, or `None` for one no rule may make without asking
/// (`getCloudSavingsActionGroup`).
pub fn action_group(kind: &str) -> Option<&'static str> {
    match kind {
        STOP_INSTANCE | STOP_DATABASE => Some(ACTION_GROUP_STOP),
        CHANGE_VOLUME_TYPE => Some(ACTION_GROUP_CHANGE_VOLUME_TYPE),
        RESIZE_INSTANCE | RESIZE_DATABASE => Some(ACTION_GROUP_RESIZE),
        DELETE_VOLUME => Some(ACTION_GROUP_DELETE_VOLUME),
        _ => None,
    }
}

/// A saving's kind (`CloudSavingKind`): a commitment is bought, never made.
pub const SAVING_COMMITMENT: &str = "commitment";
/// Stop or delete something idle.
pub const SAVING_IDLE: &str = "idle";
/// A smaller size.
pub const SAVING_RIGHTSIZE: &str = "rightsize";

/// Why OneUptime does not make a saving's change (`CloudSavingsNotOffered`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotOffered {
    /// A commitment: bought in the cloud's console, never by OneUptime.
    Commitment,
    /// A change of more than one step, or of a kind OneUptime does not make.
    NotOneStep,
    /// An Arm size: needs an image built for Arm.
    NeedsArmImage,
    /// The saving does not say what to change it to.
    NoTarget,
    /// The saving names no resource OneUptime can find in its cloud.
    NoResource,
}

impl NotOffered {
    /// The word the API sends.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Commitment => "Commitment",
            Self::NotOneStep => "NotOneStep",
            Self::NeedsArmImage => "NeedsArmImage",
            Self::NoTarget => "NoTarget",
            Self::NoResource => "NoResource",
        }
    }
}

/// The change a saving is: what it changes, to what, and how it is taken back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    /// `StopInstance`, `ResizeInstance`, ...
    pub kind: &'static str,
    /// The resource, as its cloud names it.
    pub target: Target,
    /// What it is now: "gp2", "m5.2xlarge".
    pub from: Option<String>,
    /// What it becomes.
    pub to: Option<String>,
    /// A deleted disk: a final snapshot `offered` (the person chooses) or `always` taken.
    pub final_snapshot: Option<&'static str>,
    /// Whether the change restarts the resource.
    pub restarts: bool,
}

impl Plan {
    fn of(kind: &'static str, target: Target) -> Self {
        Self {
            kind,
            target,
            from: None,
            to: None,
            final_snapshot: None,
            restarts: false,
        }
    }

    fn resize(kind: &'static str, target: Target, from: String, to: String) -> Self {
        Self {
            kind,
            target,
            from: (!from.is_empty()).then_some(from),
            to: Some(to),
            final_snapshot: None,
            restarts: true,
        }
    }

    fn delete_volume(target: Target, final_snapshot: &'static str) -> Self {
        Self {
            final_snapshot: Some(final_snapshot),
            ..Self::of(DELETE_VOLUME, target)
        }
    }
}

/// What the plan reads off a saving (`CloudSavingsRecommendationFacts`).
#[derive(Debug, Clone, Copy, Default)]
pub struct Facts<'a> {
    /// `aws`, `azure` or `gcp`.
    pub provider: &'a str,
    /// `rightsize`, `idle`, `commitment`, ...
    pub kind: &'a str,
    /// What the recommender says to do.
    pub action: &'a str,
    /// The resource's id in its cloud.
    pub resource_id: &'a str,
    /// Its Region.
    pub region: &'a str,
    /// What it is now.
    pub current_configuration: &'a str,
    /// What the recommender says it should be.
    pub recommended_configuration: &'a str,
    /// The account's id in its cloud.
    pub account_id: &'a str,
}

/// How a change of `kind` is taken back (`getCloudSavingsActionUndo`).
pub fn undo_of(kind: &str, final_snapshot: bool) -> &'static str {
    match kind {
        DELETE_VOLUME if final_snapshot => UNDO_FROM_SNAPSHOT,
        DELETE_VOLUME | DELETE_SNAPSHOT | DELETE_IMAGE | RELEASE_ADDRESS => UNDO_NEVER,
        _ => UNDO_UNDOABLE,
    }
}

/// Where a commitment is bought, in its cloud's own console (`CLOUD_COMMITMENT_PURCHASE_URLS`).
pub fn purchase_url(provider: &str) -> Option<&'static str> {
    match provider {
        AWS => Some(
            "https://console.aws.amazon.com/costmanagement/home#/savings-plans/recommendations",
        ),
        AZURE => Some("https://portal.azure.com/#view/Microsoft_Azure_Reservations/CreateBlade"),
        GCP => Some("https://console.cloud.google.com/compute/commitments"),
        _ => None,
    }
}

/// The change a saving is, or why OneUptime does not make it.
pub fn plan_of(facts: &Facts<'_>) -> Result<Plan, NotOffered> {
    if facts.kind == SAVING_COMMITMENT {
        return Err(NotOffered::Commitment);
    }
    match facts.provider {
        AWS => aws_plan(facts),
        AZURE => azure_plan(facts),
        GCP => gcp_plan(facts),
        _ => Err(NotOffered::NoResource),
    }
}

/// What a saving's action word says to do (Node's `says`).
fn says(action: &str, words: &[&str]) -> bool {
    let text = action.trim().to_lowercase();
    words
        .iter()
        .any(|word| text == *word || text.starts_with(&format!("{word} ")))
}

fn aws_plan(facts: &Facts<'_>) -> Result<Plan, NotOffered> {
    let target = read_aws(facts.resource_id, facts.region, facts.account_id)
        .ok_or(NotOffered::NoResource)?;
    let action = facts.action;
    let is_idle = facts.kind == SAVING_IDLE;
    let is_stop = says(action, &["stop"]);
    let is_delete = says(action, &["delete"]);
    let is_resize = says(action, &["rightsize", "upgrade", "scale in"]);
    if says(action, &["migrate to graviton"]) {
        return Err(NotOffered::NeedsArmImage);
    }
    match target.target_type.as_str() {
        TYPE_INSTANCE => {
            if is_stop || is_idle {
                return Ok(Plan::of(STOP_INSTANCE, target));
            }
            if !is_resize {
                return Err(NotOffered::NotOneStep);
            }
            let from = read_aws_instance_type(facts.current_configuration);
            let to = read_aws_instance_type(facts.recommended_configuration);
            if to.is_empty() || to == from {
                return Err(NotOffered::NoTarget);
            }
            let was = if from.is_empty() { &to } else { &from };
            if is_aws_arm_instance_type(&to) != is_aws_arm_instance_type(was) {
                return Err(NotOffered::NeedsArmImage);
            }
            Ok(Plan::resize(RESIZE_INSTANCE, target, from, to))
        }
        TYPE_DATABASE => {
            if is_stop || is_idle {
                return Ok(Plan::of(STOP_DATABASE, target));
            }
            if !is_resize {
                return Err(NotOffered::NotOneStep);
            }
            let from = read_aws_database_class(facts.current_configuration);
            let to = read_aws_database_class(facts.recommended_configuration);
            if to.is_empty() || to == from {
                return Err(NotOffered::NoTarget);
            }
            let was = if from.is_empty() { &to } else { &from };
            let size = |class: &str| class.get("db.".len()..).unwrap_or("").to_string();
            if is_aws_arm_instance_type(&size(&to)) != is_aws_arm_instance_type(&size(was)) {
                return Err(NotOffered::NeedsArmImage);
            }
            Ok(Plan::resize(RESIZE_DATABASE, target, from, to))
        }
        TYPE_VOLUME => {
            if is_delete || is_idle {
                return Ok(Plan::delete_volume(target, "offered"));
            }
            let from = read_ebs_volume_type(facts.current_configuration);
            let to = read_ebs_volume_type(facts.recommended_configuration);
            if from == "gp2" && to == "gp3" {
                return Ok(Plan {
                    from: Some(from),
                    to: Some(to),
                    ..Plan::of(CHANGE_VOLUME_TYPE, target)
                });
            }
            Err(NotOffered::NotOneStep)
        }
        TYPE_SNAPSHOT if is_delete || is_idle => Ok(Plan::of(DELETE_SNAPSHOT, target)),
        TYPE_ADDRESS if is_delete || says(action, &["release"]) || is_idle => {
            Ok(Plan::of(RELEASE_ADDRESS, target))
        }
        _ => Err(NotOffered::NotOneStep),
    }
}

fn azure_plan(facts: &Facts<'_>) -> Result<Plan, NotOffered> {
    let target = read_azure(facts.resource_id).ok_or(NotOffered::NoResource)?;
    let is_idle = facts.kind == SAVING_IDLE;
    if target.target_type == TYPE_INSTANCE {
        if facts.kind == SAVING_RIGHTSIZE {
            let from = read_azure_vm_size(facts.current_configuration);
            let to = read_azure_vm_size(facts.recommended_configuration);
            if to.is_empty() || to.to_lowercase() == from.to_lowercase() {
                return Err(NotOffered::NoTarget);
            }
            return Ok(Plan::resize(RESIZE_INSTANCE, target, from, to));
        }
        return if is_idle {
            Ok(Plan::of(STOP_INSTANCE, target))
        } else {
            Err(NotOffered::NotOneStep)
        };
    }
    if !is_idle {
        return Err(NotOffered::NotOneStep);
    }
    match target.target_type.as_str() {
        TYPE_VOLUME => Ok(Plan::delete_volume(target, "offered")),
        TYPE_SNAPSHOT => Ok(Plan::of(DELETE_SNAPSHOT, target)),
        TYPE_ADDRESS => Ok(Plan::of(RELEASE_ADDRESS, target)),
        _ => Err(NotOffered::NotOneStep),
    }
}

fn gcp_plan(facts: &Facts<'_>) -> Result<Plan, NotOffered> {
    let target = read_gcp(facts.resource_id).ok_or(NotOffered::NoResource)?;
    let action = facts.action;
    match target.target_type.as_str() {
        TYPE_INSTANCE => {
            if says(action, &["stop vm", "stop"]) {
                return Ok(Plan::of(STOP_INSTANCE, target));
            }
            if !says(action, &["change machine type"]) && facts.kind != SAVING_RIGHTSIZE {
                return Err(NotOffered::NotOneStep);
            }
            let from = read_gcp_machine_type(facts.current_configuration);
            let to = read_gcp_machine_type(facts.recommended_configuration);
            if to.is_empty() || to == from {
                return Err(NotOffered::NoTarget);
            }
            let was = if from.is_empty() { &to } else { &from };
            if is_gcp_arm_machine(&to) != is_gcp_arm_machine(was) {
                return Err(NotOffered::NeedsArmImage);
            }
            Ok(Plan::resize(RESIZE_INSTANCE, target, from, to))
        }
        TYPE_VOLUME => {
            if says(action, &["snapshot and delete disk"]) {
                return Ok(Plan::delete_volume(target, "always"));
            }
            if says(action, &["delete disk", "delete"]) {
                return Ok(Plan::delete_volume(target, "offered"));
            }
            Err(NotOffered::NotOneStep)
        }
        TYPE_ADDRESS if says(action, &["delete address", "delete"]) => {
            Ok(Plan::of(RELEASE_ADDRESS, target))
        }
        TYPE_IMAGE if says(action, &["delete image", "delete"]) => {
            Ok(Plan::of(DELETE_IMAGE, target))
        }
        _ => Err(NotOffered::NotOneStep),
    }
}

// ---------------------------------------------------------------------------------------
// Sizes read from a recommender's words
// ---------------------------------------------------------------------------------------

/// `\w` without the `u` flag.
fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// `\b` at `at`.
fn is_boundary(bytes: &[u8], at: usize) -> bool {
    let before = at > 0 && bytes.get(at - 1).is_some_and(|b| is_word(*b));
    let after = bytes.get(at).is_some_and(|b| is_word(*b));
    before != after
}

/// The end of the run of bytes from `from` that `allowed` takes.
fn run_end(bytes: &[u8], from: usize, allowed: impl Fn(u8) -> bool) -> usize {
    let mut at = from;
    while bytes.get(at).is_some_and(|b| allowed(*b)) {
        at += 1;
    }
    at
}

/// The longest end in `(after, most]` a greedy quantifier gives back to, that is followed by
/// `\b`: what `X+\b` matches once `X` took `after..most`.
fn end_at_boundary(bytes: &[u8], after: usize, most: usize) -> Option<usize> {
    (after + 1..=most)
        .rev()
        .find(|end| is_boundary(bytes, *end))
}

fn is_lower_or_digit(byte: u8) -> bool {
    byte.is_ascii_lowercase() || byte.is_ascii_digit()
}

fn first_match(text: &str, at: impl Fn(&[u8], usize) -> Option<usize>) -> String {
    let bytes = text.as_bytes();
    (0..bytes.len())
        .find_map(|start| at(bytes, start).map(|end| (start, end)))
        .and_then(|(start, end)| text.get(start..end))
        .unwrap_or("")
        .to_string()
}

/// `\b(db\.[a-z0-9]+\.[0-9]*[a-z0-9]+)\b` matched at `start`: its end.
fn db_class_at(bytes: &[u8], start: usize) -> Option<usize> {
    if !bytes.get(start..)?.starts_with(b"db.") || !is_boundary(bytes, start) {
        return None;
    }
    let family_end = run_end(bytes, start + 3, is_lower_or_digit);
    if family_end == start + 3 || bytes.get(family_end) != Some(&b'.') {
        return None;
    }
    let size_end = run_end(bytes, family_end + 1, is_lower_or_digit);
    end_at_boundary(bytes, family_end + 1, size_end)
}

/// `\b([a-z][a-z0-9-]*\d[a-z0-9-]*\.[0-9]*[a-z0-9]+)\b` matched at `start`: its end.
fn instance_type_at(bytes: &[u8], start: usize) -> Option<usize> {
    if !bytes.get(start)?.is_ascii_lowercase() || !is_boundary(bytes, start) {
        return None;
    }
    let family_end = run_end(bytes, start + 1, |b| is_lower_or_digit(b) || b == b'-');
    if bytes.get(family_end) != Some(&b'.')
        || !bytes
            .get(start + 1..family_end)
            .is_some_and(|family| family.iter().any(u8::is_ascii_digit))
    {
        return None;
    }
    let size_end = run_end(bytes, family_end + 1, is_lower_or_digit);
    end_at_boundary(bytes, family_end + 1, size_end)
}

/// The first instance type a recommender's summary names, or "" (`readAwsInstanceType`).
pub fn read_aws_instance_type(summary: &str) -> String {
    let text = summary.trim();
    if !first_match(text, db_class_at).is_empty() {
        return String::new();
    }
    first_match(text, instance_type_at)
}

/// The first RDS class a summary names, or "" (`readAwsDatabaseClass`).
pub fn read_aws_database_class(summary: &str) -> String {
    first_match(summary, db_class_at)
}

/// The first Azure VM size a summary names, or "" (`readAzureVmSize`):
/// `\b((?:Standard|Basic)_[A-Za-z0-9_]+)\b`.
pub fn read_azure_vm_size(summary: &str) -> String {
    first_match(summary, |bytes, start| {
        if !is_boundary(bytes, start) {
            return None;
        }
        let rest = bytes.get(start..)?;
        let prefix = [&b"Standard_"[..], &b"Basic_"[..]]
            .into_iter()
            .find(|prefix| rest.starts_with(prefix))?;
        let name_start = start + prefix.len();
        let end = run_end(bytes, name_start, is_word);
        end_at_boundary(bytes, name_start, end)
    })
}

/// The machine type a summary names, or "" (`readGcpMachineType`): the last part of a URL,
/// `\b([a-z][a-z0-9]*-[a-z0-9-]+)\b`.
pub fn read_gcp_machine_type(summary: &str) -> String {
    let text = summary.trim();
    let last = text.rfind('/').map_or(text, |at| &text[at + 1..]);
    first_match(last, |bytes, start| {
        if !bytes.get(start)?.is_ascii_lowercase() || !is_boundary(bytes, start) {
            return None;
        }
        let series_end = run_end(bytes, start + 1, is_lower_or_digit);
        if bytes.get(series_end) != Some(&b'-') {
            return None;
        }
        let end = run_end(bytes, series_end + 1, |b| is_lower_or_digit(b) || b == b'-');
        end_at_boundary(bytes, series_end + 1, end)
    })
}

/// The EBS volume type a summary names, or "": `\b(gp2|gp3|io1|io2|st1|sc1|standard)\b`.
fn read_ebs_volume_type(summary: &str) -> String {
    const TYPES: [&str; 7] = ["gp2", "gp3", "io1", "io2", "st1", "sc1", "standard"];
    first_match(&summary.to_lowercase(), |bytes, start| {
        if !is_boundary(bytes, start) {
            return None;
        }
        let rest = bytes.get(start..)?;
        TYPES
            .iter()
            .find(|word| {
                rest.starts_with(word.as_bytes()) && is_boundary(bytes, start + word.len())
            })
            .map(|word| start + word.len())
    })
}

/// An Arm (Graviton) size: a family with a "g" right after its generation, or a1
/// (`isAwsArmInstanceType`).
pub fn is_aws_arm_instance_type(instance_type: &str) -> bool {
    let family = instance_type.split('.').next().unwrap_or("");
    if family == "a1" {
        return true;
    }
    // ^[a-z]+\d+g[a-z]*$
    let bytes = family.as_bytes();
    let letters = run_end(bytes, 0, |b| b.is_ascii_lowercase());
    let digits = run_end(bytes, letters, |b| b.is_ascii_digit());
    letters > 0
        && digits > letters
        && bytes.get(digits) == Some(&b'g')
        && bytes
            .get(digits + 1..)
            .is_some_and(|rest| rest.iter().all(u8::is_ascii_lowercase))
}

/// Google Cloud's Arm machine series: `^(t2a|c4a)-`.
fn is_gcp_arm_machine(machine_type: &str) -> bool {
    machine_type.starts_with("t2a-") || machine_type.starts_with("c4a-")
}

// ---------------------------------------------------------------------------------------
// Declared in code
// ---------------------------------------------------------------------------------------

/// Tags whose value names the tool that manages a resource.
const MANAGED_BY_TAG_KEYS: [&str; 10] = [
    "managed-by",
    "managed_by",
    "managedby",
    "provisioned-by",
    "provisioned_by",
    "provisionedby",
    "provisioner",
    "iac",
    "deployed-by",
    "deployedby",
];

/// What such a tag's value may name, and how the plan names the tool.
const IAC_TOOLS: [(&str, &str); 7] = [
    ("terraform", "Terraform"),
    ("opentofu", "OpenTofu"),
    ("pulumi", "Pulumi"),
    ("cloudformation", "CloudFormation"),
    ("cdk", "the AWS CDK"),
    ("bicep", "Bicep"),
    ("crossplane", "Crossplane"),
];

/// The longest name of a stack shown.
const MAX_SHOWN_NAME_LENGTH: usize = 128;

/// The tool a resource's tags say manages it as code (`CloudAiTargets.getManagedAsCode`):
/// `CloudFormation stack "web"`, "Terraform", "Pulumi", ... or `None`. The tags are read in
/// the order PostgreSQL keeps a `jsonb` object's keys (shorter first, then by their bytes),
/// the order Node read them in: the first that names a tool names it.
pub fn managed_as_code(tags: Option<&Map<String, Value>>) -> Option<String> {
    let tags = tags?;
    let mut keys: Vec<&String> = tags.keys().collect();
    keys.sort_by(|a, b| a.len().cmp(&b.len()).then_with(|| a.cmp(b)));
    let mut tool: Option<String> = None;
    for key in keys {
        let value = tags.get(key).and_then(Value::as_str).unwrap_or("");
        let folded = key.trim().to_lowercase();
        if folded == "aws:cloudformation:stack-name" {
            let shown: String = value.chars().take(MAX_SHOWN_NAME_LENGTH).collect();
            return Some(format!("CloudFormation stack \"{shown}\""));
        }
        if tool.is_some() {
            continue;
        }
        if folded == "goog-terraform-provisioned"
            || folded == "terraform"
            || folded.starts_with("terraform:")
            || folded.starts_with("tf:")
        {
            if value.trim().to_lowercase() != "false" {
                tool = Some("Terraform".to_string());
            }
            continue;
        }
        if folded.starts_with("pulumi:") {
            tool = Some("Pulumi".to_string());
            continue;
        }
        if MANAGED_BY_TAG_KEYS.contains(&folded.as_str()) {
            let named = value.to_lowercase();
            tool = IAC_TOOLS
                .iter()
                .find(|(word, _)| named.contains(word))
                .map(|(_, name)| (*name).to_string());
        }
    }
    tool
}

/// Whether what `managed_as_code` read names code a change can be made in
/// (`readDeclaredCode` finds a kind of code).
pub fn is_declared_code(managed_as: &str) -> bool {
    let text = managed_as.trim();
    if text.is_empty() {
        return false;
    }
    if text.starts_with("CloudFormation stack \"") && text.ends_with('"') {
        return true;
    }
    let lowered = text.to_lowercase();
    [
        "opentofu",
        "terraform",
        "cloudformation",
        "aws cdk",
        "bicep",
        "pulumi",
        "crossplane",
        "argo cd",
        "argocd",
        "flux",
        "helm",
        "kustomize",
        "gitops",
    ]
    .iter()
    .any(|word| lowered.contains(word))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn facts<'a>(provider: &'a str, kind: &'a str, action: &'a str, id: &'a str) -> Facts<'a> {
        Facts {
            provider,
            kind,
            action,
            resource_id: id,
            region: "us-east-1",
            account_id: "123456789012",
            ..Facts::default()
        }
    }

    #[test]
    fn sizes_are_read_as_nodes_patterns_read_them() {
        assert_eq!(read_aws_instance_type("m5.2xlarge"), "m5.2xlarge");
        assert_eq!(
            read_aws_instance_type("Instance type: t3a.medium (2 vCPU)"),
            "t3a.medium"
        );
        assert_eq!(read_aws_instance_type("db.m5.large"), "");
        assert_eq!(read_aws_instance_type("m5.large_X"), "");
        assert_eq!(read_aws_instance_type("large.m5"), "");
        assert_eq!(
            read_aws_database_class("class db.r6g.xlarge"),
            "db.r6g.xlarge"
        );
        assert_eq!(
            read_azure_vm_size("Standard_D2s_v5 -> x"),
            "Standard_D2s_v5"
        );
        assert_eq!(read_azure_vm_size("xStandard_D2"), "");
        assert_eq!(
            read_gcp_machine_type("https://compute/projects/p/zones/z/machineTypes/e2-small"),
            "e2-small"
        );
        assert_eq!(read_gcp_machine_type("n2-standard-4"), "n2-standard-4");
        assert_eq!(read_ebs_volume_type("Volume type GP2"), "gp2");
        assert_eq!(read_ebs_volume_type("gp22"), "");
    }

    #[test]
    fn arm_sizes_are_told_apart() {
        for arm in [
            "m6g.large",
            "c7gd.xlarge",
            "t4g.micro",
            "x2gd.large",
            "a1.large",
        ] {
            assert!(is_aws_arm_instance_type(arm), "{arm}");
        }
        for x86 in ["g4dn.xlarge", "m5.large", "m6i.large", "m6"] {
            assert!(!is_aws_arm_instance_type(x86), "{x86}");
        }
    }

    #[test]
    fn an_idle_instance_is_stopped_and_a_rightsize_resized() {
        let stop = plan_of(&facts("aws", "idle", "Stop", "i-0abc12345def67890"));
        assert_eq!(stop.map(|p| p.kind), Ok(STOP_INSTANCE));
        let resize = plan_of(&Facts {
            current_configuration: "m5.2xlarge",
            recommended_configuration: "m5.xlarge",
            ..facts("aws", "rightsize", "Rightsize", "i-0abc12345def67890")
        });
        assert_eq!(
            resize.map(|p| (p.kind, p.from, p.to, p.restarts)),
            Ok((
                RESIZE_INSTANCE,
                Some("m5.2xlarge".to_string()),
                Some("m5.xlarge".to_string()),
                true
            ))
        );
        let to_arm = plan_of(&Facts {
            current_configuration: "m5.2xlarge",
            recommended_configuration: "m6g.xlarge",
            ..facts("aws", "rightsize", "Rightsize", "i-0abc12345def67890")
        });
        assert_eq!(to_arm, Err(NotOffered::NeedsArmImage));
        assert_eq!(
            plan_of(&facts("aws", "commitment", "Purchase", "x")),
            Err(NotOffered::Commitment)
        );
        assert_eq!(
            plan_of(&facts("aws", "other", "Stop", "nothing-here")),
            Err(NotOffered::NoResource)
        );
    }

    #[test]
    fn disks_snapshots_and_addresses_are_planned_per_cloud() {
        let disk = plan_of(&facts("aws", "idle", "Delete", "vol-0abc12345def67890"));
        assert_eq!(
            disk.map(|p| (p.kind, p.final_snapshot)),
            Ok((DELETE_VOLUME, Some("offered")))
        );
        let gp3 = plan_of(&Facts {
            current_configuration: "gp2",
            recommended_configuration: "gp3",
            ..facts("aws", "rightsize", "Upgrade", "vol-0abc12345def67890")
        });
        assert_eq!(gp3.map(|p| p.kind), Ok(CHANGE_VOLUME_TYPE));
        let gcp_disk = plan_of(&facts(
            "gcp",
            "idle",
            "Snapshot and delete disk",
            "//compute.googleapis.com/projects/my-project-1/zones/us-central1-a/disks/d1",
        ));
        assert_eq!(gcp_disk.map(|p| p.final_snapshot), Ok(Some("always")));
        let azure_vm = plan_of(&facts(
            "azure",
            "idle",
            "Shut down",
            "/subscriptions/0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0/resourceGroups/web-rg/providers/Microsoft.Compute/virtualMachines/web-01",
        ));
        assert_eq!(azure_vm.map(|p| p.kind), Ok(STOP_INSTANCE));
    }

    #[test]
    fn how_each_change_is_undone() {
        assert_eq!(undo_of(DELETE_VOLUME, true), UNDO_FROM_SNAPSHOT);
        assert_eq!(undo_of(DELETE_VOLUME, false), UNDO_NEVER);
        assert_eq!(undo_of(RELEASE_ADDRESS, false), UNDO_NEVER);
        assert_eq!(undo_of(DELETE_SNAPSHOT, false), UNDO_NEVER);
        assert_eq!(undo_of(DELETE_IMAGE, false), UNDO_NEVER);
        assert_eq!(undo_of(STOP_INSTANCE, false), UNDO_UNDOABLE);
        assert_eq!(undo_of(RESIZE_INSTANCE, false), UNDO_UNDOABLE);
        assert_eq!(undo_of(CHANGE_VOLUME_TYPE, false), UNDO_UNDOABLE);
    }

    #[test]
    fn code_is_read_off_the_tags() {
        let tags = |value: Value| value.as_object().cloned();
        assert_eq!(
            managed_as_code(tags(json!({"aws:cloudformation:stack-name": "web"})).as_ref()),
            Some("CloudFormation stack \"web\"".to_string())
        );
        assert_eq!(
            managed_as_code(tags(json!({"terraform": "true"})).as_ref()),
            Some("Terraform".to_string())
        );
        assert_eq!(
            managed_as_code(tags(json!({"terraform": "false"})).as_ref()),
            None
        );
        assert_eq!(
            managed_as_code(tags(json!({"Managed-By": "OpenTofu"})).as_ref()),
            Some("OpenTofu".to_string())
        );
        assert_eq!(managed_as_code(tags(json!({"env": "dev"})).as_ref()), None);
        assert!(is_declared_code("CloudFormation stack \"web\""));
        assert!(is_declared_code("the AWS CDK"));
        assert!(!is_declared_code("Ansible"));
    }

    #[test]
    fn action_groups_purchase_urls_all_cloud_plans_and_iac_tags_are_covered() {
        assert!(is_action_group(ACTION_GROUP_STOP));
        assert!(!is_action_group("Other"));
        assert_eq!(action_group(STOP_DATABASE), Some(ACTION_GROUP_STOP));
        assert_eq!(
            action_group(CHANGE_VOLUME_TYPE),
            Some(ACTION_GROUP_CHANGE_VOLUME_TYPE)
        );
        assert_eq!(action_group(RESIZE_DATABASE), Some(ACTION_GROUP_RESIZE));
        assert_eq!(
            action_group(DELETE_VOLUME),
            Some(ACTION_GROUP_DELETE_VOLUME)
        );
        assert_eq!(action_group(RELEASE_ADDRESS), None);
        assert_eq!(NotOffered::Commitment.as_str(), "Commitment");
        assert_eq!(NotOffered::NotOneStep.as_str(), "NotOneStep");
        assert_eq!(NotOffered::NeedsArmImage.as_str(), "NeedsArmImage");
        assert_eq!(NotOffered::NoTarget.as_str(), "NoTarget");
        assert_eq!(NotOffered::NoResource.as_str(), "NoResource");
        assert!(purchase_url(AWS).is_some());
        assert!(purchase_url(AZURE).is_some());
        assert!(purchase_url(GCP).is_some());
        assert!(purchase_url("other").is_none());

        // Unknown provider
        assert_eq!(
            plan_of(&facts("other", "idle", "Stop", "x")),
            Err(NotOffered::NoResource)
        );

        // AWS Graviton, DB stop/resize/Arm/NoTarget/NotOneStep, Snapshot, Address, Volume NotOneStep
        assert_eq!(
            plan_of(&facts(
                "aws",
                "rightsize",
                "Migrate to Graviton",
                "i-0abc12345def67890"
            )),
            Err(NotOffered::NeedsArmImage)
        );
        assert_eq!(
            plan_of(&facts("aws", "rightsize", "Other", "i-0abc12345def67890")),
            Err(NotOffered::NotOneStep)
        );
        assert_eq!(
            plan_of(&Facts {
                current_configuration: "m5.large",
                recommended_configuration: "m5.large",
                ..facts("aws", "rightsize", "Rightsize", "i-0abc12345def67890")
            }),
            Err(NotOffered::NoTarget)
        );
        let rds_arn = "arn:aws:rds:us-east-1:123456789012:db:prod-pg";
        assert_eq!(
            plan_of(&facts("aws", "idle", "Stop", rds_arn)).map(|p| p.kind),
            Ok(STOP_DATABASE)
        );
        assert_eq!(
            plan_of(&Facts {
                current_configuration: "db.m5.xlarge",
                recommended_configuration: "db.m5.large",
                ..facts("aws", "rightsize", "Rightsize", rds_arn)
            })
            .map(|p| p.kind),
            Ok(RESIZE_DATABASE)
        );
        assert_eq!(
            plan_of(&Facts {
                current_configuration: "db.m5.xlarge",
                recommended_configuration: "db.r6g.large",
                ..facts("aws", "rightsize", "Rightsize", rds_arn)
            }),
            Err(NotOffered::NeedsArmImage)
        );
        assert_eq!(
            plan_of(&Facts {
                current_configuration: "db.m5.large",
                recommended_configuration: "",
                ..facts("aws", "rightsize", "Rightsize", rds_arn)
            }),
            Err(NotOffered::NoTarget)
        );
        assert_eq!(
            plan_of(&facts("aws", "rightsize", "Other", rds_arn)),
            Err(NotOffered::NotOneStep)
        );
        assert_eq!(
            plan_of(&facts(
                "aws",
                "rightsize",
                "Upgrade",
                "vol-0abc12345def67890"
            )),
            Err(NotOffered::NotOneStep)
        );
        assert_eq!(
            plan_of(&facts("aws", "idle", "Delete", "snap-0abc12345def67890")).map(|p| p.kind),
            Ok(DELETE_SNAPSHOT)
        );
        assert_eq!(
            plan_of(&facts(
                "aws",
                "idle",
                "Release",
                "eipalloc-0abc12345def67890"
            ))
            .map(|p| p.kind),
            Ok(RELEASE_ADDRESS)
        );

        // Azure VM resize/NoTarget/NotOneStep + disk/snapshot/publicIP
        let az_vm = "/subscriptions/0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0/resourceGroups/rg/providers/Microsoft.Compute/virtualMachines/vm1";
        assert_eq!(
            plan_of(&Facts {
                current_configuration: "Standard_D4s_v5",
                recommended_configuration: "Standard_D2s_v5",
                ..facts("azure", "rightsize", "Resize", az_vm)
            })
            .map(|p| p.kind),
            Ok(RESIZE_INSTANCE)
        );
        assert_eq!(
            plan_of(&Facts {
                current_configuration: "Standard_D4s_v5",
                recommended_configuration: "Standard_D4s_v5",
                ..facts("azure", "rightsize", "Resize", az_vm)
            }),
            Err(NotOffered::NoTarget)
        );
        assert_eq!(
            plan_of(&facts("azure", "other", "Other", az_vm)),
            Err(NotOffered::NotOneStep)
        );
        let az_disk = "/subscriptions/0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0/resourceGroups/rg/providers/Microsoft.Compute/disks/d1";
        assert_eq!(
            plan_of(&facts("azure", "idle", "Delete", az_disk)).map(|p| p.kind),
            Ok(DELETE_VOLUME)
        );
        assert_eq!(
            plan_of(&facts("azure", "rightsize", "Other", az_disk)),
            Err(NotOffered::NotOneStep)
        );
        let az_snap = "/subscriptions/0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0/resourceGroups/rg/providers/Microsoft.Compute/snapshots/s1";
        assert_eq!(
            plan_of(&facts("azure", "idle", "Delete", az_snap)).map(|p| p.kind),
            Ok(DELETE_SNAPSHOT)
        );
        let az_ip = "/subscriptions/0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0/resourceGroups/rg/providers/Microsoft.Network/publicIPAddresses/ip1";
        assert_eq!(
            plan_of(&facts("azure", "idle", "Delete", az_ip)).map(|p| p.kind),
            Ok(RELEASE_ADDRESS)
        );

        // GCP VM stop/resize/Arm/NoTarget/NotOneStep + disk/address/image
        let gcp_vm =
            "//compute.googleapis.com/projects/my-project-1/zones/us-central1-a/instances/vm1";
        assert_eq!(
            plan_of(&facts("gcp", "idle", "Stop VM", gcp_vm)).map(|p| p.kind),
            Ok(STOP_INSTANCE)
        );
        assert_eq!(
            plan_of(&Facts {
                current_configuration: "n2-standard-4",
                recommended_configuration: "n2-standard-2",
                ..facts("gcp", "rightsize", "Change machine type", gcp_vm)
            })
            .map(|p| p.kind),
            Ok(RESIZE_INSTANCE)
        );
        assert_eq!(
            plan_of(&Facts {
                current_configuration: "n2-standard-4",
                recommended_configuration: "t2a-standard-2",
                ..facts("gcp", "rightsize", "Change machine type", gcp_vm)
            }),
            Err(NotOffered::NeedsArmImage)
        );
        assert_eq!(
            plan_of(&Facts {
                current_configuration: "n2-standard-4",
                recommended_configuration: "n2-standard-4",
                ..facts("gcp", "rightsize", "Change machine type", gcp_vm)
            }),
            Err(NotOffered::NoTarget)
        );
        assert_eq!(
            plan_of(&facts("gcp", "other", "Other", gcp_vm)),
            Err(NotOffered::NotOneStep)
        );
        let gcp_disk =
            "//compute.googleapis.com/projects/my-project-1/zones/us-central1-a/disks/d1";
        assert_eq!(
            plan_of(&facts("gcp", "idle", "Delete disk", gcp_disk)).map(|p| p.final_snapshot),
            Ok(Some("offered"))
        );
        assert_eq!(
            plan_of(&facts("gcp", "other", "Keep", gcp_disk)),
            Err(NotOffered::NotOneStep)
        );
        let gcp_addr =
            "//compute.googleapis.com/projects/my-project-1/regions/us-central1/addresses/ip1";
        assert_eq!(
            plan_of(&facts("gcp", "idle", "Delete address", gcp_addr)).map(|p| p.kind),
            Ok(RELEASE_ADDRESS)
        );
        let gcp_img = "//compute.googleapis.com/projects/my-project-1/global/images/img1";
        assert_eq!(
            plan_of(&facts("gcp", "idle", "Delete image", gcp_img)).map(|p| p.kind),
            Ok(DELETE_IMAGE)
        );

        // Additional IaC tag detectors
        let tags = |value: Value| value.as_object().cloned();
        assert_eq!(
            managed_as_code(tags(json!({"pulumi:stack": "prod"})).as_ref()),
            Some("Pulumi".to_string())
        );
        assert_eq!(
            managed_as_code(tags(json!({"goog-terraform-provisioned": "true"})).as_ref()),
            Some("Terraform".to_string())
        );
        assert_eq!(
            managed_as_code(tags(json!({"managed-by": "cdk"})).as_ref()),
            Some("the AWS CDK".to_string())
        );
        assert_eq!(
            managed_as_code(tags(json!({"provisioned-by": "crossplane"})).as_ref()),
            Some("Crossplane".to_string())
        );
        assert_eq!(
            managed_as_code(tags(json!({"managed-by": "Bicep"})).as_ref()),
            Some("Bicep".to_string())
        );
        assert_eq!(
            managed_as_code(tags(json!({"managed-by": "CloudFormation"})).as_ref()),
            Some("CloudFormation".to_string())
        );
        assert_eq!(
            managed_as_code(tags(json!({"managed-by": "Ansible"})).as_ref()),
            None
        );
        assert!(!is_declared_code("   "));
    }
}
