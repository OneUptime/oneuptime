//! CLI command specifications, help formatting, command-line walking, and top-level dispatch.

use super::*;

/// The root program's long flags, which commander offers as guesses at an unknown option at
/// every level.
pub(super) const ROOT_LONG_FLAGS: &[&str] = &[
    "--version",
    "--api-key",
    "--url",
    "--context",
    "--output",
    "--json",
    "--quiet",
    "--no-color",
    "--help",
];

/// An option, with what its help says it does.
pub(super) fn opt(flags: &str, description: &str) -> OptionSpec {
    OptionSpec::new(flags).describe(description)
}

/// An argument, with what its help says it is.
pub(super) fn arg(spec: &str, description: &str) -> ArgSpec {
    ArgSpec::new(spec).describe(description)
}

/// `createOutputOption` and `createJsonOption`, which every command that prints takes.
pub(super) fn output_options() -> [OptionSpec; 2] {
    [
        opt(
            "-o, --output <format>",
            "Output format; defaults to table on a terminal, json when piped",
        )
        .choices(&["json", "table", "wide", "yaml"]),
        opt("--json", "Print JSON, the same as -o json"),
    ]
}

/// A command that runs, with its arguments and options, then those every printing command
/// has, last.
pub(super) fn runs(description: &str, args: Vec<ArgSpec>, options: Vec<OptionSpec>) -> CommandSpec {
    let mut options = options;
    options.extend(output_options());
    CommandSpec::described(description, args, options)
}

/// `--ingestion-key <key>`, which the commands that send telemetry take.
pub(super) fn ingestion_key_option() -> OptionSpec {
    opt("--ingestion-key <key>", "A telemetry ingestion key")
        .default_shown("ONEUPTIME_TELEMETRY_INGESTION_KEY")
}

/// One of the Node CLI's own commands, as `Program.ts` and its commands register it: one that
/// runs, or one of subcommands, with what it does.
pub(super) enum CommandTree {
    Runs(CommandSpec),
    Of(&'static str, Vec<(&'static str, CommandSpec)>),
}

/// The root program's options, as `Program.ts` declares them, for its help.
pub(super) fn root_options() -> Vec<OptionSpec> {
    let mut options = vec![
        opt("-V, --version", "output the version number"),
        opt("--api-key <key>", "API key (overrides config)"),
        opt("--url <url>", "OneUptime instance URL (overrides config)"),
        opt("--context <name>", "Use a specific context"),
    ];
    options.extend(output_options());
    options.extend([
        opt(
            "-q, --quiet",
            "Print only resource IDs, one per line, for Unix piping",
        ),
        opt("--no-color", "Disable colored output"),
    ]);
    options
}

/// What the root program says it is.
pub(super) const PROGRAM_DESCRIPTION: &str =
    "OneUptime CLI - Manage your OneUptime resources from the command line";

/// The Node CLI's own commands, in the order `Program.ts` registers them, before its
/// resources.
pub(super) fn own_commands() -> Vec<(&'static str, CommandTree)> {
    vec![
        (
            "login",
            CommandTree::Runs(runs(
                "Authenticate with a OneUptime instance",
                vec![
                    arg(
                        "[api-key]",
                        "API key for authentication (omit to prompt securely or use --api-key-stdin)",
                    ),
                    arg(
                        "[instance-url]",
                        "OneUptime instance URL (e.g. https://oneuptime.com)",
                    ),
                ],
                vec![
                    opt("--context-name <name>", "Name for this context").default_shown("\"default\""),
                    opt("--api-key-stdin", "Read the API key from standard input"),
                    opt(
                        "--skip-verify",
                        "Save credentials without validating them against the server",
                    ),
                ],
            )),
        ),
        (
            "context",
            CommandTree::Of(
                "Manage CLI contexts (environments/projects)",
                vec![
                    ("list", runs("List all configured contexts", vec![], vec![])),
                    (
                        "use",
                        runs(
                            "Switch to a different context",
                            vec![ArgSpec::new("<name>")],
                            vec![],
                        ),
                    ),
                    (
                        "current",
                        runs("Show the current active context", vec![], vec![]),
                    ),
                    (
                        "delete",
                        runs("Delete a context", vec![ArgSpec::new("<name>")], vec![]),
                    ),
                ],
            ),
        ),
        (
            "version",
            CommandTree::Runs(runs("Print CLI version", vec![], vec![])),
        ),
        (
            "whoami",
            CommandTree::Runs(runs(
                "Show current authentication info",
                vec![],
                vec![opt(
                    "--check",
                    "Ask OneUptime whether it takes the key, and show the key's project and OneUptime's version",
                )],
            )),
        ),
        (
            "resources",
            CommandTree::Runs(runs(
                "List all available resource types",
                vec![],
                vec![
                    opt("--type <type>", "Filter by model type: database, analytics"),
                    opt(
                        "--search <term>",
                        "Filter resources matching name or API path",
                    ),
                ],
            )),
        ),
        (
            "doctor",
            // Its output options come first: `doctor` declares them before its own.
            CommandTree::Runs(CommandSpec::described(
                "Diagnose CLI configuration, server reachability, authentication, and installation health; with --compose or --kubernetes, check an installation itself",
                vec![],
                output_options()
                    .into_iter()
                    .chain([
                        opt(
                            "--compose [folder]",
                            "Check the OneUptime installed with Docker Compose in this folder (the current one when not given), with npm run doctor's checks",
                        ),
                        opt(
                            "--kubernetes",
                            "Check the OneUptime Helm release kubectl reaches, with kubectl alone: no bash, jq or curl, on any OS",
                        ),
                        opt(
                            "-n, --namespace <namespace>",
                            "With --kubernetes: the namespace OneUptime runs in (found when not given)",
                        ),
                        opt(
                            "-r, --release <release>",
                            "With --kubernetes: the Helm release (found when not given)",
                        ),
                        opt(
                            "--kube-context <context>",
                            "With --kubernetes: the kubectl context to use instead of the current one (--context names it too)",
                        ),
                        opt(
                            "--component <component>",
                            "With --kubernetes: read the logs of this component only, such as app or nginx",
                        ),
                        opt(
                            "--all",
                            "With --compose or --kubernetes: list the checks that passed too",
                        ),
                        opt(
                            "--logs",
                            "With --compose or --kubernetes: show the errors each component logged in the last hour",
                        ),
                        opt(
                            "--since <duration>",
                            "With --logs: how far back to read the logs, such as 30m, 6h or 2d",
                        ),
                        opt(
                            "--reference <reference>",
                            "With --compose: show the log lines that name the reference an error message gave",
                        ),
                        opt(
                            "--fix",
                            "With --compose: offer each fix it can make, and make it when you answer yes",
                        ),
                        opt(
                            "--yes",
                            "With --fix: make every fix it offers without asking",
                        ),
                        opt(
                            "--bundle",
                            "With --compose: also write one archive of the report, logs and versions to attach to a support request",
                        ),
                    ])
                    .collect(),
            )),
        ),
        (
            "logs",
            CommandTree::Runs(runs(
                "Query and stream application logs",
                vec![],
                vec![
                    opt("--service <name>", "Filter by service name or ID"),
                    opt(
                        "--severity <level>",
                        "Filter by severity: Trace, Debug, Information, Warning, Error, Fatal",
                    ),
                    opt(
                        "--since <duration>",
                        "Show logs since duration (e.g. 15m, 1h, 24h, 7d) or ISO timestamp",
                    )
                    .default_shown("\"1h\""),
                    opt("--search <text>", "Filter logs whose body contains text"),
                    opt("--limit <n>", "Maximum logs per fetch").default_shown("\"50\""),
                    opt("-f, --follow", "Stream new logs continuously"),
                    opt(
                        "--interval <seconds>",
                        "Polling interval in seconds when following; doubles after each poll that finds nothing new, up to 30 seconds",
                    )
                    .default_shown("\"2\""),
                ],
            )),
        ),
        (
            "completion",
            CommandTree::Runs(runs(
                "Generate shell completion script for bash, zsh, fish, or powershell",
                vec![ArgSpec::new("<shell>")],
                vec![],
            )),
        ),
        (
            "deploy",
            CommandTree::Runs(runs(
                "Record a deploy, or another change, on a service's charts and for OneUptime AI's investigations",
                vec![],
                vec![
                    opt(
                        "--service <name>",
                        "The service deployed (none: a project-wide change)",
                    ),
                    opt("--service-version <version>", "The version deployed"),
                    opt("--previous-version <version>", "The version it replaced"),
                    opt("--commit <sha>", "The commit deployed"),
                    opt("--repository <url>", "The repository of the commit"),
                    opt("--branch <name>", "The branch deployed"),
                    opt("--pull-request <number>", "The pull request deployed"),
                    opt("--environment <name>", "The environment deployed to"),
                    opt("--title <title>", "The change's title").default_shown("Deploy <version>"),
                    opt("--description <text>", "Details of the change"),
                    opt("--type <type>", "The kind of change").default_shown("\"deployment\""),
                    opt("--time <time>", "When it happened").default_shown("now"),
                    opt("--attribute <key=value...>", "More attributes, as key=value"),
                    ingestion_key_option(),
                ],
            )),
        ),
        (
            "dbt",
            CommandTree::Of(
                "Send a dbt project's artifacts to Data Observability",
                vec![(
                    "upload",
                    runs(
                        "Upload a dbt project's manifest and run results after a build: its models, lineage, tests and run",
                        vec![],
                        vec![
                            opt("--target-path <dir>", "The folder dbt wrote its artifacts to")
                                .default_shown("\"target\""),
                            opt("--manifest <file>", "The manifest")
                                .default_shown("manifest.json in the target folder"),
                            opt("--run-results <file>", "The run results")
                                .default_shown("run_results.json in the target folder"),
                            opt(
                                "--project <name>",
                                "The dbt project's name, when no manifest is sent",
                            ),
                            ingestion_key_option(),
                        ],
                    ),
                )],
            ),
        ),
        (
            "dsym",
            CommandTree::Of(
                "Send an iOS app's dSYMs, so its crashes and hangs read by function",
                vec![(
                    "upload",
                    runs(
                        "Upload dSYMs after a build: .dSYM bundles, a folder or zip of them, or DWARF files",
                        vec![arg("<paths...>", "The dSYMs to upload")],
                        vec![
                            opt(
                                "--app <name>",
                                "The app they are for, as its service.name, kept beside them",
                            ),
                            ingestion_key_option(),
                        ],
                    ),
                )],
            ),
        ),
        (
            "data-checks",
            CommandTree::Of(
                "Keep Data Observability's checks in a file in your repository",
                vec![(
                    "apply",
                    runs(
                        "Make the project's data checks match a YAML file. Nothing is applied unless all of it can be.",
                        vec![ArgSpec::new("<file>")],
                        vec![
                            opt("--dry-run", "Say what would change, and change nothing"),
                            opt(
                                "--prune",
                                "Delete checks an earlier apply made that the file no longer names",
                            ),
                        ],
                    ),
                )],
            ),
        ),
    ]
}

/// Commander's guesses at an unknown option: the command's long flags, each parent's
/// (`--help`, for a command of subcommands), and the root program's.
pub(super) fn guesses(mut longs: Vec<String>, parents_of_subcommands: usize) -> Vec<String> {
    longs.extend(std::iter::repeat_n(
        "--help".to_string(),
        parents_of_subcommands,
    ));
    longs.extend(ROOT_LONG_FLAGS.iter().map(|flag| flag.to_string()));
    longs
}

/// What to run, once commander's walk of the command line lets it run.
pub(super) enum Command<'a> {
    /// One of the CLI's own commands, as clap read it.
    Own(Box<RootSubcommand>),
    /// A resource's command, with what commander read for it.
    Resource(&'a ResourceDescriptor, String, Parsed),
}

/// Where commander's walk of a command line ends.
pub(super) enum Walked<'a> {
    /// Printed as it is: help asked for, on standard output, exit 0; or commander's
    /// refusal, or the help of a command left without the subcommand it needs, on standard
    /// error, exit 1.
    Printed(String, CliExitCode),
    /// A resource's command, with what commander read for it.
    Resource(&'a ResourceDescriptor, String, Parsed),
    /// One of the CLI's own commands, for clap to read from these words: what commander
    /// read, each option once and with its value joined to it (`--since=-1h`), then `--`
    /// and the arguments the command takes, so that clap takes what commander took.
    Clap(Vec<String>),
}

pub(super) fn help_on_error(text: String) -> Walked<'static> {
    Walked::Printed(text, CliExitCode::GeneralError)
}

pub(super) fn help_asked(text: String) -> Walked<'static> {
    Walked::Printed(text, CliExitCode::Success)
}

/// How wide commander lays out help: as wide as the terminal the help is written to, standard
/// output's when asked for and standard error's on an error, or 80 columns when it is no
/// terminal (`helpWidth || DEFAULT_HELP_WIDTH`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct HelpWidths {
    pub(super) out: usize,
    pub(super) err: usize,
}

impl HelpWidths {
    pub(super) fn of(runtime: &CliRuntime) -> Self {
        let width = |columns: Option<usize>| {
            columns
                .filter(|columns| *columns > 0)
                .unwrap_or(help::DEFAULT_HELP_WIDTH)
        };
        Self {
            out: width(runtime.stdout_columns),
            err: width(runtime.stderr_columns),
        }
    }
}

/// A command of the CLI's own, as its help and its parent's show it.
pub(super) fn own_help_command(name: &str, tree: CommandTree) -> HelpCommand {
    match tree {
        CommandTree::Runs(spec) => HelpCommand::runs(name, spec),
        CommandTree::Of(description, subcommands) => HelpCommand::of(
            name,
            description,
            subcommands
                .into_iter()
                .map(|(sub, spec)| HelpCommand::runs(sub, spec))
                .collect(),
        ),
    }
}

/// What a resource's command says it is: `Manage Incidents (database)`.
pub(super) fn resource_description(resource: &ResourceDescriptor) -> String {
    let model_type = match resource.model_type {
        ResourceModelType::Database => "database",
        ResourceModelType::Analytics => "analytics",
    };
    format!("Manage {} ({model_type})", resource.plural_name)
}

/// The root program's help: its options, its commands in groups, and how many more there are.
pub(super) fn program_help(catalog: &[ResourceDescriptor], width: usize) -> String {
    let mut subcommands: Vec<HelpCommand> = own_commands()
        .into_iter()
        .map(|(name, tree)| own_help_command(name, tree))
        .collect();
    subcommands.extend(
        catalog.iter().map(|resource| {
            HelpCommand::of(&resource.name, resource_description(resource), vec![])
        }),
    );
    let program = HelpCommand {
        subcommands,
        ..HelpCommand::runs(
            "oneuptime",
            CommandSpec::described(PROGRAM_DESCRIPTION, vec![], root_options()),
        )
    };
    help::format_help(&["oneuptime"], &program, width)
}

/// The help of one of the CLI's own commands, or of its subcommand `sub`.
pub(super) fn own_command_help(
    name: &str,
    tree: CommandTree,
    sub: Option<&str>,
    width: usize,
) -> String {
    let command = own_help_command(name, tree);
    match sub.and_then(|sub| command.subcommands.iter().find(|c| c.name == sub)) {
        Some(subcommand) => {
            help::format_help(&["oneuptime", name, &subcommand.name], subcommand, width)
        }
        None => help::format_help(&["oneuptime", name], &command, width),
    }
}

/// A resource's subcommands, in the order the API's requests go.
pub(super) fn resource_subcommands(resource: &ResourceDescriptor) -> Vec<String> {
    let mut subcommands = resource.operations.clone();
    subcommands.push("fields".to_string());
    subcommands.extend(resource.actions.clone());
    if resource.name == "cloud-cost" {
        subcommands.extend(["breakdown".to_string(), "export".to_string()]);
    }
    subcommands
}

/// A resource's help: what it is, and its subcommands.
pub(super) fn resource_help(resource: &ResourceDescriptor, width: usize) -> String {
    let command = HelpCommand::of(
        &resource.name,
        resource_description(resource),
        resource_subcommands(resource)
            .iter()
            .map(|sub| HelpCommand::runs(sub, resource_command(resource, sub)))
            .collect(),
    );
    help::format_help(&["oneuptime", &resource.name], &command, width)
}

/// The help of a resource's subcommand; a custom role's delete says after it what its flags
/// are for, wrapped to standard output's width, wherever the help goes.
pub(super) fn resource_subcommand_help(
    resource: &ResourceDescriptor,
    sub: &str,
    spec: CommandSpec,
    width: usize,
    widths: HelpWidths,
) -> String {
    let mut command = HelpCommand::runs(sub, spec);
    if sub == "delete" && is_custom_role(resource) {
        command.after = Some(custom_role_delete_help_after(widths.out));
    }
    help::format_help(&["oneuptime", &resource.name, sub], &command, width)
}

/// The command `help <name>` names, after the operands that read as `help`.
pub(super) fn named_by_help(operands: &[String]) -> Option<&str> {
    operands
        .get(1)
        .filter(|_| operands[0] == "help")
        .map(String::as_str)
}

/// Walks the command line, the root program's options taken out, as commander walks it
/// down its commands: each command of subcommands sends it on, shows its help, or refuses
/// it; the command that runs reads its options and arguments, or refuses them.
pub(super) fn walk_command_line<'a>(
    rest: &[String],
    catalog: &'a [ResourceDescriptor],
    widths: HelpWidths,
) -> Walked<'a> {
    // `info`, which only this CLI has, is clap's alone.
    if rest.first().is_some_and(|name| name == "info") {
        return Walked::Clap(rest.to_vec());
    }
    let (operands, unknown) = split_operands(rest);
    let mut own = own_commands();
    let names: Vec<String> = own
        .iter()
        .map(|(name, _)| name.to_string())
        .chain(catalog.iter().map(|resource| resource.name.clone()))
        .collect();
    let index = match read_group(&operands, &unknown, &names, &guesses(Vec::new(), 0)) {
        GroupReading::Subcommand(index) => index,
        GroupReading::Help => {
            // `help <command>`: that command's help; for a command there is none of, the
            // program's, on standard error.
            let named = named_by_help(&operands);
            return match named.map(|name| names.iter().position(|known| known == name)) {
                None => help_asked(program_help(catalog, widths.out)),
                Some(None) => help_on_error(program_help(catalog, widths.err)),
                Some(Some(index)) if index < own.len() => {
                    let (name, tree) = own.swap_remove(index);
                    help_asked(own_command_help(name, tree, None, widths.out))
                }
                Some(Some(index)) => {
                    help_asked(resource_help(&catalog[index - own.len()], widths.out))
                }
            };
        }
        GroupReading::HelpOnError => return help_on_error(program_help(catalog, widths.err)),
        GroupReading::Refused(words) => return help_on_error(words),
    };
    let operands = &operands[1..];
    if index < own.len() {
        let (name, tree) = own.swap_remove(index);
        return walk_own_command(name, tree, operands, &unknown, widths);
    }
    let resource = &catalog[index - own.len()];
    let subcommands = resource_subcommands(resource);
    let subcommand = match read_group(operands, &unknown, &subcommands, &guesses(Vec::new(), 1)) {
        GroupReading::Subcommand(index) => subcommands[index].as_str(),
        GroupReading::Help => {
            return match named_by_help(operands) {
                None => help_asked(resource_help(resource, widths.out)),
                Some(sub) if subcommands.iter().any(|known| known == sub) => {
                    help_asked(resource_subcommand_help(
                        resource,
                        sub,
                        resource_command(resource, sub),
                        widths.out,
                        widths,
                    ))
                }
                Some(_) => help_on_error(resource_help(resource, widths.err)),
            }
        }
        GroupReading::HelpOnError => return help_on_error(resource_help(resource, widths.err)),
        GroupReading::Refused(words) => return help_on_error(words),
    };
    let spec = resource_command(resource, subcommand);
    match read_command(
        &operands[1..],
        &unknown,
        &spec,
        &guesses(spec.long_flags(), 1),
    ) {
        Reading::Runs(parsed) if matches!(subcommand, "breakdown" | "export") => {
            Walked::Clap(clap_words(&["cloud-cost", subcommand], &spec, &parsed))
        }
        Reading::Runs(parsed) => Walked::Resource(resource, subcommand.to_string(), parsed),
        Reading::Help => help_asked(resource_subcommand_help(
            resource, subcommand, spec, widths.out, widths,
        )),
        Reading::Refused(words) => help_on_error(words),
    }
}

/// The walk on through one of the CLI's own commands.
pub(super) fn walk_own_command(
    name: &str,
    tree: CommandTree,
    operands: &[String],
    unknown: &[String],
    widths: HelpWidths,
) -> Walked<'static> {
    let (path, spec, operands, parents) = match tree {
        CommandTree::Runs(spec) => (vec![name], spec, operands, 0),
        CommandTree::Of(description, mut subcommands) => {
            let names: Vec<String> = subcommands
                .iter()
                .map(|(name, _)| name.to_string())
                .collect();
            let index = match read_group(operands, unknown, &names, &guesses(Vec::new(), 1)) {
                GroupReading::Subcommand(index) => index,
                GroupReading::Help => {
                    let named = named_by_help(operands);
                    let known = named.is_none_or(|sub| names.iter().any(|known| known == sub));
                    let tree = CommandTree::Of(description, subcommands);
                    return if known {
                        help_asked(own_command_help(name, tree, named, widths.out))
                    } else {
                        help_on_error(own_command_help(name, tree, None, widths.err))
                    };
                }
                GroupReading::HelpOnError => {
                    return help_on_error(own_command_help(
                        name,
                        CommandTree::Of(description, subcommands),
                        None,
                        widths.err,
                    ))
                }
                GroupReading::Refused(words) => return help_on_error(words),
            };
            let (sub, spec) = subcommands.swap_remove(index);
            (vec![name, sub], spec, &operands[1..], 1)
        }
    };
    match read_command(
        operands,
        unknown,
        &spec,
        &guesses(spec.long_flags(), parents),
    ) {
        Reading::Runs(parsed) => Walked::Clap(clap_words(&path, &spec, &parsed)),
        Reading::Help => {
            let command = HelpCommand::runs(path[path.len() - 1], spec);
            let mut full_path = vec!["oneuptime"];
            full_path.extend(&path);
            help_asked(help::format_help(&full_path, &command, widths.out))
        }
        Reading::Refused(words) => help_on_error(words),
    }
}

/// What commander read, in words clap takes the same way: the command's path; each option
/// given, once, its value joined to its long flag; then `--` and the operands the command
/// has arguments for (commander lets more by, and clap would refuse them).
pub(super) fn clap_words(path: &[&str], spec: &CommandSpec, parsed: &Parsed) -> Vec<String> {
    let mut words: Vec<String> = path.iter().map(|name| name.to_string()).collect();
    for flags in spec.options.iter().map(|option| option.flags.as_str()) {
        let Some(flag) = flags.split([' ', ',']).find(|part| part.starts_with("--")) else {
            continue;
        };
        match parsed.given(flag) {
            None => {}
            Some(Given::Flag) => words.push(flag.to_string()),
            Some(Given::Text(value)) => words.push(format!("{flag}={value}")),
            Some(Given::Texts(values)) => {
                words.extend(values.iter().map(|value| format!("{flag}={value}")))
            }
        }
    }
    words.push("--".to_string());
    let variadic = spec.args.last().is_some_and(|arg| arg.variadic());
    let taken = if variadic {
        parsed.operands.len()
    } else {
        spec.args.len()
    };
    words.extend(parsed.operands.iter().take(taken).cloned());
    words
}

/// The cloud-cost periods `CloudCostCommands.ts` offers.
pub(super) const CLOUD_COST_PERIODS: [&str; 4] =
    ["this-month", "last-month", "last-week", "last-30-days"];

/// `--fields <names>`, which a list and a get take (`FIELDS_OPTION_DESCRIPTION`).
pub(super) fn fields_option() -> OptionSpec {
    opt(
        "--fields <names>",
        "The fields to return, separated by commas, such as name,createdAt",
    )
    .default_shown("every field the key may read")
}

/// What a state change's command says it does (`registerStateChangeCommand`).
pub(super) fn state_change_description(resource: &ResourceDescriptor, action: &str) -> String {
    let (verb, change) = match action {
        "acknowledge" => (
            "Acknowledge",
            "moves it to the project's acknowledged state, as the Acknowledge button does",
        ),
        "resolve" => (
            "Resolve",
            "moves it to the project's resolved state, as the Resolve button does",
        ),
        "start" => (
            "Start",
            "moves it to the project's ongoing state, as the Mark Ongoing button does",
        ),
        _ => (
            "End",
            "moves it to the project's ended state, as the End button does",
        ),
    };
    let record = if resource.singular_name == resource.plural_name {
        "it".to_string()
    } else {
        format!("the {}", resource.singular_name)
    };
    format!("{verb} {record}: {change}")
}

/// The flags a custom role's delete takes (`addDeleteChoiceFlags`), and what its help says
/// after them.
pub(super) fn custom_role_delete_choice_options() -> [OptionSpec; 2] {
    [
        opt(
            "--workflows-run-as <value>",
            "What the workflows that run as this custom role run as once it is deleted: \"Default\", the default permissions, or \"CustomRole\", another custom role you could give a team, named in --workflows-run-as-custom-role-id. Never Project Owner: deleting a role never raises what a workflow can do.",
        ),
        opt(
            "--workflows-run-as-custom-role-id <id>",
            "The ID of the other custom role the workflows run as, when --workflows-run-as is \"CustomRole\": one you could give a team, and not the role being deleted. An ID from `oneuptime custom-role list`.",
        ),
    ]
}

/// What a custom role's delete's help says after its options, wrapped to `width`.
pub(super) fn custom_role_delete_help_after(width: usize) -> String {
    [
        String::new(),
        help::wrap(
            "OneUptime deletes a custom role that workflows run as only when the delete says what they run as instead, and refuses one that does not, naming the workflows.",
            width,
            0,
        ),
        String::new(),
        "Examples:".to_string(),
        "  oneuptime custom-role delete <id> --workflows-run-as Default".to_string(),
        "  oneuptime custom-role delete <id> --workflows-run-as CustomRole --workflows-run-as-custom-role-id <custom-role-id>".to_string(),
    ]
    .join("\n")
}

pub(super) fn is_custom_role(resource: &ResourceDescriptor) -> bool {
    resource.pg_table.map(|table| table.table_name) == Some("CustomRole")
}

/// A resource's command, as `ResourceCommands.ts`, `ActionCommands.ts` and
/// `CloudCostCommands.ts` register it: one of the resource's subcommands, its options in the
/// order its help lists them.
pub(super) fn resource_command(resource: &ResourceDescriptor, name: &str) -> CommandSpec {
    let is_database = resource.model_type == ResourceModelType::Database;
    let singular = resource.singular_name.as_str();
    let plural = resource.plural_name.as_str();
    let query_option = || opt("--query <json>", "Filter query as JSON");
    match name {
        "list" => {
            let mut options = vec![
                query_option(),
                opt("--limit <n>", "Max results to return").default_shown("\"10\""),
                opt("--skip <n>", "Number of results to skip").default_shown("\"0\""),
                opt("--sort <json>", "Sort order as JSON"),
                fields_option(),
            ];
            // Records only: a telemetry table is read a page at a time, filtered by time.
            if is_database {
                options.push(
                    opt(
                        "--all",
                        "Every record that matches, page after page, in place of --limit and --skip",
                    )
                    .conflicts(&["--limit", "--skip"]),
                );
            }
            runs(&format!("List {plural}"), vec![], options)
        }
        "get" => runs(
            &format!("Get a single {singular} by ID"),
            vec![ArgSpec::new("<id>")],
            vec![fields_option()],
        ),
        "create" | "update" => {
            let (description, args, op, data, file) = if name == "update" {
                (
                    format!("Update an existing {singular}"),
                    vec![ArgSpec::new("<id>")],
                    FieldFlagOperation::Update,
                    "Fields to update as JSON",
                    "Read the fields to update from a JSON file",
                )
            } else {
                (
                    format!("Create a new {singular}"),
                    vec![],
                    FieldFlagOperation::Create,
                    "Resource data as JSON",
                    "Read resource data from a JSON file",
                )
            };
            // The field flags after `--data` and `--file`, the output options still last
            // (`keepOutputOptionsLast`).
            let mut options = vec![opt("--data <json>", data), opt("--file <path>", file)];
            options.extend(field_flag_options_for(resource, op));
            runs(&description, args, options)
        }
        "delete" => {
            let mut options = vec![
                opt("--force", "Skip confirmation"),
                opt("-y, --yes", "Skip confirmation (alias for --force)"),
            ];
            if is_custom_role(resource) {
                options.extend(custom_role_delete_choice_options());
            }
            runs(
                &format!("Delete {}", with_indefinite_article(singular)),
                vec![ArgSpec::new("<id>")],
                options,
            )
        }
        "count" => runs(&format!("Count {plural}"), vec![], vec![query_option()]),
        "count-by-group" => {
            let groupable = resource
                .pg_table
                .map(groupable_columns_pg)
                .unwrap_or_default();
            runs(
                &format!(
                    "Count {plural} by the values of one to {COUNT_BY_GROUP_MAX_COLUMNS} fields"
                ),
                vec![],
                vec![
                    opt(
                        "--group-by <fields>",
                        &format!(
                            "The fields to group by, separated by commas, from 1 to {COUNT_BY_GROUP_MAX_COLUMNS} of: {}",
                            groupable.join(", ")
                        ),
                    )
                    .mandatory(),
                    query_option(),
                ],
            )
        }
        "fields" => runs(
            &format!(
                "List the fields of {}: what each is for, and the flag that sets it",
                with_indefinite_article(singular)
            ),
            vec![],
            vec![],
        ),
        "add-note" => {
            let public = resource
                .action_spec
                .is_some_and(ActionSpecKind::supports_public_note);
            let mut options =
                vec![opt("--note <markdown>", "Required. The note, in Markdown").mandatory()];
            let description = if public {
                options.push(opt(
                    "--public",
                    "Post it on the status pages that show it, where its subscribers are told",
                ));
                format!("Add a note to the {singular}: internal, for the people who can see it, or --public, on its status pages")
            } else {
                format!("Add an internal note to the {singular}, for the people who can see it")
            };
            runs(&description, vec![ArgSpec::new("<id>")], options)
        }
        "breakdown" => runs(
            "What the clouds cost in a period by service, Region, account, resource, environment, app, tag or cost group, with the period before",
            vec![],
            vec![
                opt("--by <dimension>", "What to break the spend down by")
                    .choices(&[
                        "service",
                        "region",
                        "account",
                        "resource",
                        "environment",
                        "app",
                        "tag",
                        "group",
                    ])
                    .default_shown("\"service\""),
                opt("--tag-key <key>", "The tag, for --by tag, such as team"),
                opt("--view <id>", "The cost view whose groups --by group is by"),
                opt("--period <period>", "The days to read")
                    .choices(&CLOUD_COST_PERIODS)
                    .default_shown("\"this-month\""),
                opt("--start-date <date>", "The first day, such as 2026-11-01"),
                opt("--end-date <date>", "The last day, such as 2026-11-30"),
                opt("--account <id...>", "Only these cloud accounts' costs"),
                opt("--currency <code>", "The currency, such as USD"),
                opt("--basis <basis>", "The cost basis").choices(&["billed", "amortized", "net"]),
                opt("--no-compare", "Leave out the period before"),
                opt("--csv", "Print the CSV the Costs page's Download CSV gives"),
            ],
        ),
        "export" => runs(
            "Every cost of a period as a FOCUS 1.2 file, for finance tools that read FOCUS",
            vec![],
            vec![
                opt("--period <period>", "The days to export")
                    .choices(&CLOUD_COST_PERIODS)
                    .default_shown("\"last-month\""),
                opt("--start-date <date>", "The first day, such as 2026-11-01"),
                opt("--end-date <date>", "The last day, such as 2026-11-30"),
                opt("--account <id...>", "Only these cloud accounts' costs"),
                opt(
                    "--file <path>",
                    "Write the file here instead of to standard output",
                ),
            ],
        ),
        // acknowledge, resolve, start and end
        action => runs(
            &state_change_description(resource, action),
            vec![ArgSpec::new("<id>")],
            vec![],
        ),
    }
}

pub(super) async fn dispatch(
    command: RootSubcommand,
    cred_flags: &CredentialFlags,
    display: DisplayOptions,
    runtime: &CliRuntime,
    stderr_lines: &mut Vec<String>,
) -> Result<(String, CliExitCode), CliError> {
    match command {
        RootSubcommand::Info => {
            let url = runtime
                .env
                .get_non_empty("ONEUPTIME_URL")
                .unwrap_or_else(|| "http://localhost".to_string());
            Ok((
                json!({
                    "binary": "oneuptime-cli",
                    "version": runtime.cli_version,
                    "oneuptimeUrl": url,
                })
                .to_string(),
                CliExitCode::Success,
            ))
        }
        RootSubcommand::Version => {
            if display.is_structured_requested() {
                Ok((
                    format_value(&js!({ "version": runtime.cli_version }), display),
                    CliExitCode::Success,
                ))
            } else {
                Ok((runtime.cli_version.clone(), CliExitCode::Success))
            }
        }
        RootSubcommand::Login(args) => {
            cmd_login(args, cred_flags, display, runtime, stderr_lines).await
        }
        RootSubcommand::Context { action } => cmd_context(action, display, runtime, stderr_lines),
        RootSubcommand::Whoami { check } => {
            cmd_whoami(check, cred_flags, display, runtime, stderr_lines).await
        }
        RootSubcommand::Resources { model_type, search } => {
            cmd_resources(model_type.as_deref(), search.as_deref(), display)
        }
        RootSubcommand::Doctor(args) => {
            Box::pin(cmd_doctor(args, cred_flags, display, runtime)).await
        }
        RootSubcommand::Logs(args) => cmd_logs(args, cred_flags, display, runtime).await,
        RootSubcommand::Completion { shell } => cmd_completion(&shell, display),
        RootSubcommand::Deploy(args) => cmd_deploy(args, cred_flags, display, runtime).await,
        RootSubcommand::Dbt { action } => cmd_dbt(action, cred_flags, display, runtime).await,
        RootSubcommand::Dsym { action } => cmd_dsym(action, cred_flags, display, runtime).await,
        RootSubcommand::DataChecks { action } => {
            cmd_data_checks(action, cred_flags, display, runtime).await
        }
        RootSubcommand::CloudCost { action } => {
            cmd_cloud_cost(action, cred_flags, display, runtime).await
        }
    }
}
