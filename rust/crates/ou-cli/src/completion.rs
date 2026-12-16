//! `oneuptime completion <shell>`: the shell completion scripts `OperatorCommands.ts` writes,
//! for bash, zsh, fish and PowerShell. Each completes the commands, a resource's
//! subcommands, the flags of each command, the output formats and the shells, and reads the
//! contexts saved in `~/.oneuptime/config.json` as it completes, so a context saved after the
//! script was written is offered too.

use std::collections::BTreeSet;

/// The shells a completion script is written for (`SUPPORTED_SHELLS`).
pub const SUPPORTED_SHELLS: [&str; 4] = ["bash", "zsh", "fish", "powershell"];

/// The subcommands every resource has, which a script offers for any resource it does not
/// list on its own (`STANDARD_RESOURCE_SUBCOMMANDS`).
pub const STANDARD_RESOURCE_SUBCOMMANDS: [&str; 7] = [
    "list", "get", "create", "update", "delete", "count", "fields",
];

/// What a completion script completes (`CompletionMetadata`), read from the program's
/// commands: names in the order `Program.ts` registers them unless said otherwise.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CompletionMetadata {
    /// Every command the program has, sorted.
    pub top_level_commands: Vec<String>,
    /// The CLI's own commands and `help`, sorted.
    pub built_in_commands: Vec<String>,
    /// The program's long flags and `--help`, sorted.
    pub global_flags: Vec<String>,
    /// The formats `-o` takes.
    pub output_formats: Vec<String>,
    /// Each of the CLI's own commands of subcommands, with their names.
    pub built_in_subcommands: Vec<(String, Vec<String>)>,
    /// Each of the CLI's own commands, with its long flags and `--help`, sorted.
    pub built_in_flags: Vec<(String, Vec<String>)>,
    /// Each resource with a subcommand beyond the standard ones, with all of its subcommands,
    /// in the order of the resources' names.
    pub resource_subcommands_by_special: Vec<(String, Vec<String>)>,
    /// The same resources, with the subcommands beyond the standard ones.
    pub resource_extra_actions: Vec<(String, Vec<String>)>,
    /// Each subcommand of a resource (an incident's, as Node read them), with its long flags
    /// and `--help`, sorted.
    pub resource_subcommand_flags: Vec<(String, Vec<String>)>,
    /// The program's options, short and long flag, in the order it declares them.
    pub program_options: Vec<(Option<String>, Option<String>)>,
}

impl CompletionMetadata {
    fn built_in_subcommands_of(&self, name: &str) -> Option<&Vec<String>> {
        self.built_in_subcommands
            .iter()
            .find(|(command, _)| command == name)
            .map(|(_, subs)| subs)
    }

    fn has_built_in_subcommands(&self, name: &str) -> bool {
        self.built_in_subcommands_of(name).is_some()
    }

    /// `context`'s subcommands, as the scripts offer them after `context`.
    fn context_subcommands(&self) -> String {
        self.built_in_subcommands_of("context")
            .cloned()
            .unwrap_or_else(|| {
                ["list", "use", "current", "delete"]
                    .map(String::from)
                    .to_vec()
            })
            .join(" ")
    }
}

/// A command's flags and the program's, once each, sorted.
fn merged_with_globals(flags: &[String], globals: &[String]) -> Vec<String> {
    flags
        .iter()
        .chain(globals)
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// The script for `shell` (one of [`SUPPORTED_SHELLS`]), as `generateCompletionScript` writes
/// it.
pub fn completion_script(shell: &str, meta: &CompletionMetadata) -> String {
    match shell {
        "bash" => bash_completion(meta),
        "zsh" => zsh_completion(meta),
        "powershell" => powershell_completion(meta),
        _ => fish_completion(meta),
    }
}

/// How a script reads the saved contexts' names: with jq, or else node.
const READ_CONTEXTS_WITH_NODE: &str = "node -e 'try{const c=JSON.parse(require(\"fs\").readFileSync(process.argv[1],\"utf8\"));for(const k of Object.keys(c.contexts||{}))console.log(k)}catch{}' \"$cfg\" 2>/dev/null";

fn bash_completion(meta: &CompletionMetadata) -> String {
    let cmd_list = meta.top_level_commands.join(" ");
    let sub_list = STANDARD_RESOURCE_SUBCOMMANDS.join(" ");
    let flag_list = meta.global_flags.join(" ");
    let format_list = meta.output_formats.join(" ");
    let shell_list = SUPPORTED_SHELLS.join(" ");
    let context_subs = meta.context_subcommands();

    let mut built_in_cases: Vec<String> = Vec::new();
    for (name, subs) in &meta.built_in_subcommands {
        if name == "context" {
            continue;
        }
        built_in_cases.extend([
            format!("    {name})"),
            format!(
                "      COMPREPLY=( $(compgen -W \"{} {flag_list}\" -- \"$cur\") )",
                subs.join(" ")
            ),
            "      return 0 ;;".to_string(),
        ]);
    }
    for (name, flags) in &meta.built_in_flags {
        if name == "context" || name == "completion" || meta.has_built_in_subcommands(name) {
            continue;
        }
        built_in_cases.extend([
            format!("    {name})"),
            format!(
                "      COMPREPLY=( $(compgen -W \"{}\" -- \"$cur\") )",
                merged_with_globals(flags, &meta.global_flags).join(" ")
            ),
            "      return 0 ;;".to_string(),
        ]);
    }
    let mut special_resource_cases: Vec<String> = Vec::new();
    for (name, subs) in &meta.resource_subcommands_by_special {
        special_resource_cases.extend([
            format!("    {name})"),
            "      if [[ ${COMP_CWORD} -eq 2 ]]; then".to_string(),
            format!(
                "        COMPREPLY=( $(compgen -W \"{}\" -- \"$cur\") )",
                subs.join(" ")
            ),
            "        return 0".to_string(),
            "      fi ;;".to_string(),
        ]);
    }
    let mut sub_flag_cases: Vec<String> = Vec::new();
    for (name, flags) in &meta.resource_subcommand_flags {
        sub_flag_cases.extend([
            format!("    {name})"),
            format!(
                "      COMPREPLY=( $(compgen -W \"{}\" -- \"$cur\") )",
                merged_with_globals(flags, &meta.global_flags).join(" ")
            ),
            "      return 0 ;;".to_string(),
        ]);
    }

    let mut lines: Vec<String> = [
        "# Bash completion for oneuptime",
        "# Enable with: eval \"$(oneuptime completion bash)\"",
        "_oneuptime_contexts() {",
        "  local cfg=\"$HOME/.oneuptime/config.json\"",
        "  if [[ -f \"$cfg\" ]]; then",
        "    if command -v jq >/dev/null 2>&1; then",
        "      jq -r '.contexts // {} | keys[]' \"$cfg\" 2>/dev/null",
        "    elif command -v node >/dev/null 2>&1; then",
    ]
    .map(String::from)
    .to_vec();
    lines.push(format!("      {READ_CONTEXTS_WITH_NODE}"));
    lines.extend(
        [
            "    fi",
            "  fi",
            "}",
            "",
            "_oneuptime_completions() {",
            "  local cur prev",
            "  cur=\"${COMP_WORDS[COMP_CWORD]}\"",
            "  prev=\"${COMP_WORDS[COMP_CWORD-1]}\"",
            "",
            "  if [[ \"$prev\" == \"--context\" ]]; then",
            "    COMPREPLY=( $(compgen -W \"$(_oneuptime_contexts)\" -- \"$cur\") )",
            "    return 0",
            "  fi",
            "",
            "  if [[ \"$prev\" == \"-o\" || \"$prev\" == \"--output\" ]]; then",
        ]
        .map(String::from),
    );
    lines.push(format!(
        "    COMPREPLY=( $(compgen -W \"{format_list}\" -- \"$cur\") )"
    ));
    lines.extend(
        [
            "    return 0",
            "  fi",
            "",
            "  if [[ ${COMP_CWORD} -eq 1 ]]; then",
        ]
        .map(String::from),
    );
    lines.push(format!(
        "    COMPREPLY=( $(compgen -W \"{cmd_list} {flag_list}\" -- \"$cur\") )"
    ));
    lines.extend(
        [
            "    return 0",
            "  fi",
            "",
            "  case \"${COMP_WORDS[1]}\" in",
            "    context)",
            "      if [[ ${COMP_CWORD} -eq 2 ]]; then",
        ]
        .map(String::from),
    );
    lines.push(format!(
        "        COMPREPLY=( $(compgen -W \"{context_subs}\" -- \"$cur\") )"
    ));
    lines.extend(
        [
            "      elif [[ \"${COMP_WORDS[2]}\" == \"use\" || \"${COMP_WORDS[2]}\" == \"delete\" ]]; then",
            "        COMPREPLY=( $(compgen -W \"$(_oneuptime_contexts)\" -- \"$cur\") )",
            "      else",
        ]
        .map(String::from),
    );
    lines.push(format!(
        "        COMPREPLY=( $(compgen -W \"{flag_list}\" -- \"$cur\") )"
    ));
    lines.extend(["      fi", "      return 0 ;;", "    completion)"].map(String::from));
    lines.push(format!(
        "      COMPREPLY=( $(compgen -W \"{shell_list}\" -- \"$cur\") )"
    ));
    lines.push("      return 0 ;;".to_string());
    lines.extend(built_in_cases);
    lines.extend(special_resource_cases);
    lines.extend(["  esac", "", "  if [[ ${COMP_CWORD} -eq 2 ]]; then"].map(String::from));
    lines.push(format!(
        "    COMPREPLY=( $(compgen -W \"{sub_list}\" -- \"$cur\") )"
    ));
    lines.extend(["    return 0", "  fi", "", "  case \"${COMP_WORDS[2]}\" in"].map(String::from));
    lines.extend(sub_flag_cases);
    lines.push("    *)".to_string());
    lines.push(format!(
        "      COMPREPLY=( $(compgen -W \"{flag_list}\" -- \"$cur\") )"
    ));
    lines.extend(
        [
            "      return 0 ;;",
            "  esac",
            "}",
            "complete -F _oneuptime_completions oneuptime",
            "",
        ]
        .map(String::from),
    );
    lines.join("\n")
}

fn zsh_completion(meta: &CompletionMetadata) -> String {
    let sub_list = STANDARD_RESOURCE_SUBCOMMANDS.join(" ");
    let flag_list = meta.global_flags.join(" ");
    let format_list = meta.output_formats.join(" ");
    let shell_list = SUPPORTED_SHELLS.join(" ");
    let context_subs = meta.context_subcommands();
    let zsh_commands: Vec<String> = meta
        .top_level_commands
        .iter()
        .map(|name| format!("    '{name}'"))
        .collect();

    let mut built_in_cases: Vec<String> = Vec::new();
    for (name, subs) in &meta.built_in_subcommands {
        if name == "context" {
            continue;
        }
        built_in_cases.extend([
            format!("    {name})"),
            format!("      _values 'subcommand' {}", subs.join(" ")),
            "      ;;".to_string(),
        ]);
    }
    for (name, flags) in &meta.built_in_flags {
        if name == "context" || name == "completion" || meta.has_built_in_subcommands(name) {
            continue;
        }
        built_in_cases.extend([
            format!("    {name})"),
            format!(
                "      _values 'option' {}",
                merged_with_globals(flags, &meta.global_flags).join(" ")
            ),
            "      ;;".to_string(),
        ]);
    }
    let mut special_cases: Vec<String> = Vec::new();
    for (name, subs) in &meta.resource_subcommands_by_special {
        special_cases.extend([
            format!("    {name})"),
            "      if (( CURRENT == 3 )); then".to_string(),
            format!("        _values 'action' {}", subs.join(" ")),
            "      else".to_string(),
            format!("        _values 'option' {flag_list}"),
            "      fi".to_string(),
            "      ;;".to_string(),
        ]);
    }

    let mut lines: Vec<String> = [
        "#compdef oneuptime",
        "# Zsh completion for oneuptime",
        "# Enable with: eval \"$(oneuptime completion zsh)\"",
        "_oneuptime_contexts() {",
        "  local cfg=\"$HOME/.oneuptime/config.json\"",
        "  local -a contexts",
        "  if [[ -f \"$cfg\" ]]; then",
        "    if command -v jq >/dev/null 2>&1; then",
        "      contexts=(${(f)\"$(jq -r '.contexts // {} | keys[]' \"$cfg\" 2>/dev/null)\"})",
        "    elif command -v node >/dev/null 2>&1; then",
    ]
    .map(String::from)
    .to_vec();
    lines.push(format!(
        "      contexts=(${{(f)\"$({READ_CONTEXTS_WITH_NODE})\"}})"
    ));
    lines.extend(
        [
            "    fi",
            "  fi",
            "  _describe 'context' contexts",
            "}",
            "",
            "_oneuptime() {",
            "  local prev=\"${words[CURRENT-1]}\"",
            "  if [[ \"$prev\" == \"--context\" ]]; then",
            "    _oneuptime_contexts",
            "    return",
            "  fi",
            "  if [[ \"$prev\" == \"-o\" || \"$prev\" == \"--output\" ]]; then",
        ]
        .map(String::from),
    );
    lines.push(format!("    _values 'format' {format_list}"));
    lines.extend(
        [
            "    return",
            "  fi",
            "",
            "  local -a commands",
            "  commands=(",
        ]
        .map(String::from),
    );
    lines.push(zsh_commands.join("\n"));
    lines.extend(
        [
            "  )",
            "",
            "  if (( CURRENT == 2 )); then",
            "    _describe 'command' commands",
            "    return",
            "  fi",
            "",
            "  case $words[2] in",
            "    context)",
            "      if (( CURRENT == 3 )); then",
        ]
        .map(String::from),
    );
    lines.push(format!("        _values 'subcommand' {context_subs}"));
    lines.extend(
        [
            "      elif [[ \"$words[3]\" == \"use\" || \"$words[3]\" == \"delete\" ]]; then",
            "        _oneuptime_contexts",
            "      fi",
            "      ;;",
            "    completion)",
        ]
        .map(String::from),
    );
    lines.push(format!("      _values 'shell' {shell_list}"));
    lines.push("      ;;".to_string());
    lines.extend(built_in_cases);
    lines.extend(special_cases);
    lines.extend(["    *)", "      if (( CURRENT == 3 )); then"].map(String::from));
    lines.push(format!("        _values 'action' {sub_list}"));
    lines.push("      else".to_string());
    lines.push(format!("        _values 'option' {flag_list}"));
    lines.extend(
        [
            "      fi",
            "      ;;",
            "  esac",
            "}",
            "compdef _oneuptime oneuptime",
            "",
        ]
        .map(String::from),
    );
    lines.join("\n")
}

fn fish_completion(meta: &CompletionMetadata) -> String {
    let built_ins_list = meta.built_in_commands.join(" ");
    let format_list = meta.output_formats.join(" ");
    let mut lines: Vec<String> = [
        "# Fish completion for oneuptime",
        "# Enable with: oneuptime completion fish | source",
        "complete -c oneuptime -f",
        "",
        "function __oneuptime_contexts",
        "  set -l cfg \"$HOME/.oneuptime/config.json\"",
        "  if test -f \"$cfg\"",
        "    if command -q jq",
        "      jq -r '.contexts // {} | keys[]' \"$cfg\" 2>/dev/null",
        "    else if command -q node",
    ]
    .map(String::from)
    .to_vec();
    lines.push(format!("      {READ_CONTEXTS_WITH_NODE}"));
    lines.extend(
        [
            "    end",
            "  end",
            "end",
            "",
            "function __oneuptime_positionals",
            "  set -l tokens (commandline -opc)",
            "  set -e tokens[1]",
            "  set -l skip_next 0",
            "  for tok in $tokens",
            "    if test $skip_next -eq 1",
            "      set skip_next 0",
            "      continue",
            "    end",
            "    switch $tok",
            "      case --api-key --url --context -o --output",
            "        set skip_next 1",
            "      case '-*'",
            "        continue",
            "      case '*'",
            "        echo $tok",
            "    end",
            "  end",
            "end",
            "",
            "function __oneuptime_using_resource",
            "  set -l pos (__oneuptime_positionals)",
            "  test (count $pos) -eq 1; or return 1",
        ]
        .map(String::from),
    );
    lines.push(format!(
        "  contains -- \"$pos[1]\" {built_ins_list}; and return 1"
    ));
    lines.extend(
        [
            "  return 0",
            "end",
            "",
            "function __oneuptime_needs_subcommand",
            "  set -l pos (__oneuptime_positionals)",
            "  test (count $pos) -eq 1",
            "end",
            "",
        ]
        .map(String::from),
    );

    // The program's own options.
    for (short, long) in &meta.program_options {
        let Some(long_name) = long.as_deref().map(|long| long.trim_start_matches("--")) else {
            continue;
        };
        let short_part = short
            .as_deref()
            .map(|short| format!(" -s {}", short.trim_start_matches('-')))
            .unwrap_or_default();
        lines.push(match long_name {
            "context" => format!(
                "complete -c oneuptime{short_part} -l {long_name} -xa \"(__oneuptime_contexts)\""
            ),
            "output" => {
                format!("complete -c oneuptime{short_part} -l {long_name} -xa \"{format_list}\"")
            }
            _ => format!("complete -c oneuptime{short_part} -l {long_name}"),
        });
    }
    for name in &meta.top_level_commands {
        lines.push(format!(
            "complete -c oneuptime -n \"__fish_use_subcommand\" -a \"{name}\""
        ));
    }
    // The subcommands of the CLI's own commands (context, dbt, dsym, data-checks).
    for (name, subs) in &meta.built_in_subcommands {
        for sub in subs {
            lines.push(format!(
                "complete -c oneuptime -n \"__fish_seen_subcommand_from {name}; and __oneuptime_needs_subcommand\" -a \"{sub}\""
            ));
        }
    }
    // The saved contexts, for `context use` and `context delete`.
    lines.push("complete -c oneuptime -n \"__fish_seen_subcommand_from context; and __fish_seen_subcommand_from use delete\" -a \"(__oneuptime_contexts)\"".to_string());
    for shell in SUPPORTED_SHELLS {
        lines.push(format!(
            "complete -c oneuptime -n \"__fish_seen_subcommand_from completion\" -a \"{shell}\""
        ));
    }
    let is_listed_flag = |long_name: &str| !matches!(long_name, "help" | "output" | "json");
    // The flags of the CLI's own commands.
    for (name, flags) in &meta.built_in_flags {
        if name == "context" || name == "completion" {
            continue;
        }
        for flag in flags {
            let long_name = flag.trim_start_matches("--");
            if is_listed_flag(long_name) {
                lines.push(format!(
                    "complete -c oneuptime -n \"__fish_seen_subcommand_from {name}\" -l {long_name}"
                ));
            }
        }
    }
    // The standard subcommands, for every resource.
    for action in STANDARD_RESOURCE_SUBCOMMANDS {
        lines.push(format!(
            "complete -c oneuptime -n \"__oneuptime_using_resource\" -a \"{action}\""
        ));
    }
    // The subcommands only some resources have (acknowledge, resolve, add-note, ...).
    for (name, extras) in &meta.resource_extra_actions {
        for action in extras {
            lines.push(format!(
                "complete -c oneuptime -n \"__fish_seen_subcommand_from {name}; and __oneuptime_needs_subcommand\" -a \"{action}\""
            ));
        }
    }
    // The flags of a resource's subcommands.
    for (name, flags) in &meta.resource_subcommand_flags {
        for flag in flags {
            let long_name = flag.trim_start_matches("--");
            if is_listed_flag(long_name) {
                lines.push(format!(
                    "complete -c oneuptime -n \"__fish_seen_subcommand_from {name}\" -l {long_name}"
                ));
            }
        }
    }
    lines.push(String::new());
    lines.join("\n")
}

/// Names as a PowerShell list of quoted strings: `'a', 'b'`.
fn ps_string_list<S: AsRef<str>>(items: &[S]) -> String {
    items
        .iter()
        .map(|item| format!("'{}'", item.as_ref().replace('\'', "''")))
        .collect::<Vec<_>>()
        .join(", ")
}

fn powershell_completion(meta: &CompletionMetadata) -> String {
    let built_in_sub_entries: Vec<String> = meta
        .built_in_subcommands
        .iter()
        .map(|(name, subs)| format!("        '{name}' = @({})", ps_string_list(subs)))
        .collect();
    let built_in_flag_entries: Vec<String> = meta
        .built_in_flags
        .iter()
        .filter(|(name, _)| !meta.has_built_in_subcommands(name) && name != "completion")
        .map(|(name, flags)| {
            format!(
                "        '{name}' = @({})",
                ps_string_list(&merged_with_globals(flags, &meta.global_flags))
            )
        })
        .collect();
    let special_resource_entries: Vec<String> = meta
        .resource_subcommands_by_special
        .iter()
        .map(|(name, subs)| format!("        '{name}' = @({})", ps_string_list(subs)))
        .collect();
    let sub_flag_entries: Vec<String> = meta
        .resource_subcommand_flags
        .iter()
        .map(|(name, flags)| {
            format!(
                "        '{name}' = @({})",
                ps_string_list(&merged_with_globals(flags, &meta.global_flags))
            )
        })
        .collect();

    let mut lines: Vec<String> = [
        "# PowerShell completion for oneuptime",
        "# Enable with: oneuptime completion powershell | Out-String | Invoke-Expression",
        "Register-ArgumentCompleter -Native -CommandName oneuptime -ScriptBlock {",
        "    param($wordToComplete, $commandAst, $cursorPosition)",
        "",
        "    function Get-OneUptimeContexts {",
        "        $cfgPath = Join-Path $HOME '.oneuptime/config.json'",
        "        if (Test-Path $cfgPath) {",
        "            try {",
        "                $cfg = Get-Content -Path $cfgPath -Raw | ConvertFrom-Json",
        "                if ($null -ne $cfg.contexts) {",
        "                    return @($cfg.contexts.PSObject.Properties.Name)",
        "                }",
        "            } catch {}",
        "        }",
        "        return @()",
        "    }",
        "",
    ]
    .map(String::from)
    .to_vec();
    lines.extend([
        format!(
            "    $topCommands = @({})",
            ps_string_list(&meta.top_level_commands)
        ),
        format!(
            "    $globalFlags = @({})",
            ps_string_list(&meta.global_flags)
        ),
        format!(
            "    $outputFormats = @({})",
            ps_string_list(&meta.output_formats)
        ),
        format!("    $shells = @({})", ps_string_list(&SUPPORTED_SHELLS)),
        format!(
            "    $resourceSubs = @({})",
            ps_string_list(&STANDARD_RESOURCE_SUBCOMMANDS)
        ),
        "    $builtInSubs = @{".to_string(),
    ]);
    lines.extend(built_in_sub_entries);
    lines.extend(["    }".to_string(), "    $builtInFlags = @{".to_string()]);
    lines.extend(built_in_flag_entries);
    lines.extend([
        "    }".to_string(),
        "    $specialResourceSubs = @{".to_string(),
    ]);
    lines.extend(special_resource_entries);
    lines.extend(["    }".to_string(), "    $subFlags = @{".to_string()]);
    lines.extend(sub_flag_entries);
    lines.extend(
        [
            "    }",
            "",
            "    $elements = @($commandAst.CommandElements | ForEach-Object { $_.Extent.Text })",
            "    $prev = if ($elements.Count -ge 2) { $elements[$elements.Count - 1] } else { '' }",
            "    if ($wordToComplete -ne '' -and $elements.Count -ge 2) {",
            "        $prev = $elements[$elements.Count - 2]",
            "    }",
            "",
            "    $candidates = @()",
            "    if ($prev -eq '--context') {",
            "        $candidates = Get-OneUptimeContexts",
            "    } elseif ($prev -eq '-o' -or $prev -eq '--output') {",
            "        $candidates = $outputFormats",
            "    } else {",
            "        $positionals = @()",
            "        $skipNext = $false",
            "        for ($i = 1; $i -lt $elements.Count; $i++) {",
            "            $tok = $elements[$i]",
            "            if ($i -eq ($elements.Count - 1) -and $wordToComplete -ne '') { continue }",
            "            if ($skipNext) { $skipNext = $false; continue }",
            "            if ($tok -in @('--api-key', '--url', '--context', '-o', '--output')) { $skipNext = $true; continue }",
            "            if ($tok.StartsWith('-')) { continue }",
            "            $positionals += $tok",
            "        }",
            "",
            "        if ($positionals.Count -eq 0) {",
            "            $candidates = $topCommands + $globalFlags",
            "        } elseif ($positionals.Count -eq 1) {",
            "            $cmd = $positionals[0]",
            "            if ($cmd -eq 'completion') {",
            "                $candidates = $shells",
            "            } elseif ($builtInSubs.ContainsKey($cmd)) {",
            "                $candidates = $builtInSubs[$cmd]",
            "            } elseif ($builtInFlags.ContainsKey($cmd)) {",
            "                $candidates = $builtInFlags[$cmd]",
            "            } elseif ($specialResourceSubs.ContainsKey($cmd)) {",
            "                $candidates = $specialResourceSubs[$cmd]",
            "            } else {",
            "                $candidates = $resourceSubs",
            "            }",
            "        } else {",
            "            $cmd = $positionals[0]",
            "            $sub = $positionals[1]",
            "            if ($cmd -eq 'context' -and ($sub -eq 'use' -or $sub -eq 'delete')) {",
            "                $candidates = Get-OneUptimeContexts",
            "            } elseif ($subFlags.ContainsKey($sub)) {",
            "                $candidates = $subFlags[$sub]",
            "            } else {",
            "                $candidates = $globalFlags",
            "            }",
            "        }",
            "    }",
            "",
            "    $candidates | Where-Object { $_ -like \"$wordToComplete*\" } | ForEach-Object {",
            "        [System.Management.Automation.CompletionResult]::new($_, $_, 'ParameterValue', $_)",
            "    }",
            "}",
            "",
        ]
        .map(String::from),
    );
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    /// A program of two commands of its own, one of subcommands, and one resource.
    fn metadata() -> CompletionMetadata {
        CompletionMetadata {
            top_level_commands: strings(&["context", "dbt", "incident", "login"]),
            built_in_commands: strings(&["context", "dbt", "help", "login"]),
            global_flags: strings(&["--context", "--help", "--output", "--version"]),
            output_formats: strings(&["json", "table"]),
            built_in_subcommands: vec![
                (
                    "context".into(),
                    strings(&["list", "use", "current", "delete"]),
                ),
                ("dbt".into(), strings(&["upload"])),
            ],
            built_in_flags: vec![
                ("login".into(), strings(&["--help", "--skip-verify"])),
                ("context".into(), strings(&["--help"])),
                ("dbt".into(), strings(&["--help"])),
            ],
            resource_subcommands_by_special: vec![(
                "incident".into(),
                strings(&["list", "get", "acknowledge"]),
            )],
            resource_extra_actions: vec![("incident".into(), strings(&["acknowledge"]))],
            resource_subcommand_flags: vec![(
                "list".into(),
                strings(&["--all", "--help", "--output"]),
            )],
            program_options: vec![
                (Some("-V".into()), Some("--version".into())),
                (None, Some("--context".into())),
                (Some("-o".into()), Some("--output".into())),
            ],
        }
    }

    #[test]
    fn bash_completes_each_level_with_the_commands_flags_and_the_programs() {
        let script = completion_script("bash", &metadata());
        assert!(script.starts_with("# Bash completion for oneuptime\n"));
        assert!(script.ends_with("complete -F _oneuptime_completions oneuptime\n"));
        for expected in [
            // The first word: every command, and the program's flags.
            "    COMPREPLY=( $(compgen -W \"context dbt incident login --context --help --output --version\" -- \"$cur\") )",
            // The formats -o takes.
            "    COMPREPLY=( $(compgen -W \"json table\" -- \"$cur\") )",
            // A command of subcommands, with the program's flags.
            "    dbt)\n      COMPREPLY=( $(compgen -W \"upload --context --help --output --version\" -- \"$cur\") )\n      return 0 ;;",
            // A command's own flags and the program's, once each, sorted.
            "    login)\n      COMPREPLY=( $(compgen -W \"--context --help --output --skip-verify --version\" -- \"$cur\") )\n      return 0 ;;",
            // A resource with a subcommand of its own lists all of its subcommands.
            "    incident)\n      if [[ ${COMP_CWORD} -eq 2 ]]; then\n        COMPREPLY=( $(compgen -W \"list get acknowledge\" -- \"$cur\") )",
            // Any other resource: the standard subcommands.
            "    COMPREPLY=( $(compgen -W \"list get create update delete count fields\" -- \"$cur\") )",
            "    list)\n      COMPREPLY=( $(compgen -W \"--all --context --help --output --version\" -- \"$cur\") )",
            // The contexts, read from the config when completing.
            "      jq -r '.contexts // {} | keys[]' \"$cfg\" 2>/dev/null",
        ] {
            assert!(script.contains(expected), "missing {expected:?} in\n{script}");
        }
        // `context` and `completion` are completed by their own cases, not the flags' ones.
        assert!(!script.contains("    context)\n      COMPREPLY"));
    }

    #[test]
    fn zsh_completes_the_same_words() {
        let script = completion_script("zsh", &metadata());
        assert!(script.starts_with("#compdef oneuptime\n"));
        for expected in [
            "  commands=(\n    'context'\n    'dbt'\n    'incident'\n    'login'\n  )",
            "    _values 'format' json table",
            "    dbt)\n      _values 'subcommand' upload\n      ;;",
            "    login)\n      _values 'option' --context --help --output --skip-verify --version\n      ;;",
            "    incident)\n      if (( CURRENT == 3 )); then\n        _values 'action' list get acknowledge\n      else\n        _values 'option' --context --help --output --version\n      fi\n      ;;",
            "        _values 'action' list get create update delete count fields",
            "      _values 'shell' bash zsh fish powershell",
        ] {
            assert!(script.contains(expected), "missing {expected:?} in\n{script}");
        }
    }

    #[test]
    fn fish_completes_each_option_and_subcommand_on_its_own_line() {
        let script = completion_script("fish", &metadata());
        let lines: Vec<&str> = script.lines().collect();
        for expected in [
            "complete -c oneuptime -s V -l version",
            "complete -c oneuptime -l context -xa \"(__oneuptime_contexts)\"",
            "complete -c oneuptime -s o -l output -xa \"json table\"",
            "complete -c oneuptime -n \"__fish_use_subcommand\" -a \"incident\"",
            "complete -c oneuptime -n \"__fish_seen_subcommand_from dbt; and __oneuptime_needs_subcommand\" -a \"upload\"",
            "complete -c oneuptime -n \"__fish_seen_subcommand_from login\" -l skip-verify",
            "complete -c oneuptime -n \"__oneuptime_using_resource\" -a \"fields\"",
            "complete -c oneuptime -n \"__fish_seen_subcommand_from incident; and __oneuptime_needs_subcommand\" -a \"acknowledge\"",
            "complete -c oneuptime -n \"__fish_seen_subcommand_from list\" -l all",
            "  contains -- \"$pos[1]\" context dbt help login; and return 1",
        ] {
            assert!(lines.contains(&expected), "missing {expected:?} in\n{script}");
        }
        // --help, --output and --json are left to the program's own lines.
        assert!(!script.contains("__fish_seen_subcommand_from login\" -l help"));
        assert!(!script.contains("__fish_seen_subcommand_from list\" -l output"));
    }

    #[test]
    fn powershell_lists_each_word_quoted() {
        let mut meta = metadata();
        meta.built_in_subcommands
            .push(("it's".into(), strings(&["o'clock"])));
        let script = completion_script("powershell", &meta);
        for expected in [
            "    $topCommands = @('context', 'dbt', 'incident', 'login')",
            "    $outputFormats = @('json', 'table')",
            "    $shells = @('bash', 'zsh', 'fish', 'powershell')",
            "        'dbt' = @('upload')",
            "        'it's' = @('o''clock')",
            "        'login' = @('--context', '--help', '--output', '--skip-verify', '--version')",
            "        'incident' = @('list', 'get', 'acknowledge')",
            "        'list' = @('--all', '--context', '--help', '--output', '--version')",
        ] {
            assert!(
                script.contains(expected),
                "missing {expected:?} in\n{script}"
            );
        }
        // A command of subcommands, and `completion`, have no flags of their own listed.
        assert!(!script.contains("        'dbt' = @('--"));
    }

    #[test]
    fn context_falls_back_to_its_four_subcommands() {
        let mut meta = metadata();
        meta.built_in_subcommands
            .retain(|(name, _)| name != "context");
        assert!(completion_script("bash", &meta)
            .contains("COMPREPLY=( $(compgen -W \"list use current delete\" -- \"$cur\") )"));
    }
}
