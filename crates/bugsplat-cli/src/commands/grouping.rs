//! `grouping`: `list-grouping-rules`, `add-grouping-rule`, `set-grouping-rules` and
//! `test-grouping-rules`, plus the backup a file holds.
//! https://github.com/BugSplat-Git/bugsplat-cli/issues/4

use std::path::PathBuf;

use bugsplat_core::Error;
use clap::{Args, Subcommand};
use serde_json::{Value, json};

use super::tool::{self, ToolArguments};
use crate::context::Context;
use crate::output::{confirm, print_json};

const PATTERN_HELP: &str = "\
Patterns:
  A pattern is a case-insensitive glob matched against the frame:
    'coreclr!*'            every frame of the coreclr module
    '*!MyApp.Form1.*'      one class's methods, whatever module they are in
    'src/**/*.cpp'         with --property file, every .cpp under src
  * matches within one path segment, ** a whole segment that crosses separators, ? one
  character, [abc] one of those and [!abc] one that is not. There is no {a,b} alternation
  and no escape character. A function-name pattern also matches a frame it names exactly,
  and its wildcards cross / and \\.

Actions:
  ignore        skip the frame; the group keys on the first frame below that no ignore
                rule matches. Use it for runtime and dispatch frames above the code at fault.
  group-after   find the lowest matching frame and key the group below it.
  group-by      key the group on the topmost matching frame.
  group-by wins over group-after, which wins over ignore on its own.

A database's rules are stored as one value, so every write replaces all of them. Pass
--if-unchanged with the fingerprint `grouping list` printed to have a write refused if
someone changed the rules in the meantime.";

#[derive(Debug, Subcommand)]
pub enum GroupingCommand {
    /// List a database's crash grouping rules
    #[command(after_help = PATTERN_HELP)]
    List(ListArgs),
    /// Add one crash grouping rule
    #[command(after_help = PATTERN_HELP)]
    Add(AddArgs),
    /// Write a database's rules to a file as a backup
    Export(ExportArgs),
    /// Replace a database's rules with the ones in a file
    Import(ImportArgs),
    /// Show where the rules key a crash, and which rule decided it
    Test(TestArgs),
}

#[derive(Debug, Args)]
pub struct ListArgs {}

#[derive(Debug, Args)]
pub struct AddArgs {
    /// What a matching frame does to the group
    #[arg(value_parser = ["group-by", "group-after", "ignore"])]
    pub action: String,
    /// Glob the frame must match, for example 'coreclr!*'
    pub pattern: String,
    /// Platform the rule applies to, such as dotnet or windows; repeat for more than one
    #[arg(long = "platform", value_name = "PLATFORM", required = true)]
    pub platforms: Vec<String>,
    /// What the pattern matches: the frame's function name or its source file path
    #[arg(long, value_name = "WHAT", value_parser = ["function", "file"])]
    pub property: Option<String>,
    /// Fingerprint from `grouping list`; the write is refused if the rules changed since
    #[arg(long, value_name = "FINGERPRINT")]
    pub if_unchanged: Option<String>,
    /// Print what would change without saving it
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Debug, Args)]
pub struct ExportArgs {
    /// File to write the rules to; without one they go to stdout
    #[arg(value_name = "FILE")]
    pub file: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct ImportArgs {
    /// File written by `grouping export`, or a JSON array of rules
    #[arg(value_name = "FILE")]
    pub file: PathBuf,
    /// Fingerprint from `grouping list`; the write is refused if the rules changed since
    #[arg(long, value_name = "FINGERPRINT")]
    pub if_unchanged: Option<String>,
    /// Print what would change without saving it
    #[arg(long)]
    pub dry_run: bool,
    /// Don't ask for confirmation
    #[arg(short, long)]
    pub yes: bool,
}

#[derive(Debug, Args)]
pub struct TestArgs {
    /// Function names of the frames to test, the crashing frame first
    #[arg(value_name = "FRAME")]
    pub frames: Vec<String>,
    /// Crash report id to test instead of frames; its platform is the report's own
    #[arg(long, value_name = "ID")]
    pub report: Option<u64>,
    /// Platform the frames come from, such as dotnet; required with frames
    #[arg(long, value_name = "PLATFORM")]
    pub platform: Option<String>,
    /// Rules to try instead of the stored ones, from a file `grouping export` wrote
    #[arg(long, value_name = "FILE")]
    pub rules: Option<PathBuf>,
}

pub async fn run(command: GroupingCommand, ctx: &Context) -> anyhow::Result<()> {
    match command {
        GroupingCommand::List(_) => {
            tool::call(ctx, "list-grouping-rules", ToolArguments::for_database(ctx)).await
        }
        GroupingCommand::Add(args) => {
            let arguments = ToolArguments::for_database(ctx)
                .set("action", args.action)
                .set("pattern", args.pattern)
                .set("platforms", platforms(&args.platforms))
                .opt("property", args.property)
                .opt("ifUnchanged", args.if_unchanged)
                .flag("dryRun", args.dry_run);
            tool::call(ctx, "add-grouping-rule", arguments).await
        }
        GroupingCommand::Export(args) => export(args, ctx).await,
        GroupingCommand::Import(args) => import(args, ctx).await,
        GroupingCommand::Test(args) => {
            let rules = args.rules.as_deref().map(read_rules).transpose()?;
            let arguments = ToolArguments::for_database(ctx)
                .opt("reportId", args.report)
                .opt("platform", args.platform)
                .opt("rules", rules)
                .opt(
                    "frames",
                    (!args.frames.is_empty()).then(|| json!(args.frames)),
                );
            tool::call(ctx, "test-grouping-rules", arguments).await
        }
    }
}

/// A platform name stays text; a crash type number is sent as one, as the tool takes both.
fn platforms(given: &[String]) -> Value {
    Value::Array(
        given
            .iter()
            .map(|platform| match platform.trim().parse::<u64>() {
                Ok(crash_type) => json!(crash_type),
                Err(_) => json!(platform),
            })
            .collect(),
    )
}

/// Writes the database's rules as the JSON array `grouping import` reads back.
async fn export(args: ExportArgs, ctx: &Context) -> anyhow::Result<()> {
    let listed =
        tool::document(ctx, "list-grouping-rules", ToolArguments::for_database(ctx)).await?;
    let rules = listed.get("rules").cloned().ok_or_else(|| {
        Error::api(
            None,
            "list-grouping-rules did not return the database's rules.",
        )
    })?;
    let document = serde_json::to_string_pretty(&rules)?;

    let Some(file) = args.file else {
        println!("{document}");
        return Ok(());
    };
    std::fs::write(&file, document + "\n")
        .map_err(|error| Error::Usage(format!("Could not write {}: {error}", file.display())))?;
    let count = rules.as_array().map_or(0, Vec::len);
    let exported = json!({
        "database": listed.get("database"),
        "fingerprint": listed.get("fingerprint"),
        "ruleCount": count,
        "file": file,
    });
    if ctx.config.is_json() {
        return print_json(&exported);
    }
    println!(
        "Wrote {} to {}. `bugsplat grouping import` restores them.",
        rules_count(count),
        file.display()
    );
    Ok(())
}

async fn import(args: ImportArgs, ctx: &Context) -> anyhow::Result<()> {
    let rules = read_rules(&args.file)?;
    let count = rules.as_array().map_or(0, Vec::len);
    if !args.dry_run {
        let prompt = format!(
            "Replace every grouping rule of {} with the {} in {}?",
            ctx.config.database.as_deref().unwrap_or("your database"),
            rules_count(count),
            args.file.display()
        );
        if !confirm(&prompt, args.yes)? {
            return Err(Error::Usage("Nothing was written.".to_string()).into());
        }
    }
    let arguments = ToolArguments::for_database(ctx)
        .set("rules", rules)
        .opt("ifUnchanged", args.if_unchanged)
        .flag("dryRun", args.dry_run);
    tool::call(ctx, "set-grouping-rules", arguments).await
}

/// The rules in `file`: the array `grouping export` writes, or the whole document that
/// `list-grouping-rules --json` returned, which holds them under `rules`.
fn read_rules(file: &std::path::Path) -> bugsplat_core::Result<Value> {
    let text = std::fs::read_to_string(file)
        .map_err(|error| Error::Usage(format!("Could not read {}: {error}", file.display())))?;
    let document: Value = serde_json::from_str(&text)
        .map_err(|error| Error::Usage(format!("{} is not valid JSON: {error}", file.display())))?;
    match document {
        Value::Array(_) => Ok(document),
        Value::Object(ref fields) if fields.get("rules").is_some_and(Value::is_array) => {
            Ok(fields["rules"].clone())
        }
        _ => Err(Error::Usage(format!(
            "{} does not hold a list of grouping rules. `bugsplat grouping export` writes one.",
            file.display()
        ))),
    }
}

fn rules_count(count: usize) -> String {
    if count == 1 {
        "1 grouping rule".to_string()
    } else {
        format!("{count} grouping rules")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_names_stay_text_and_crash_types_are_numbers() {
        assert_eq!(
            platforms(&["dotnet".to_string(), "8".to_string()]),
            json!(["dotnet", 8])
        );
    }

    #[test]
    fn rules_are_read_from_an_array_or_a_whole_listing() {
        let folder = tempfile::tempdir().unwrap();
        let rule =
            json!({"crashTypes": [8], "propertyType": 1, "globPattern": "coreclr!*", "action": 3});

        let array = folder.path().join("rules.json");
        std::fs::write(&array, json!([rule]).to_string()).unwrap();
        assert_eq!(read_rules(&array).unwrap(), json!([rule]));

        let listing = folder.path().join("listing.json");
        std::fs::write(
            &listing,
            json!({"database": "fred", "fingerprint": "abc", "rules": [rule]}).to_string(),
        )
        .unwrap();
        assert_eq!(read_rules(&listing).unwrap(), json!([rule]));
    }

    #[test]
    fn a_file_that_holds_no_rules_is_a_usage_error() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("rules.json");

        std::fs::write(&path, "{\"groups\": []}").unwrap();
        assert_eq!(read_rules(&path).unwrap_err().exit_code(), 2);

        std::fs::write(&path, "not json").unwrap();
        assert_eq!(read_rules(&path).unwrap_err().exit_code(), 2);

        assert_eq!(
            read_rules(&folder.path().join("missing.json"))
                .unwrap_err()
                .exit_code(),
            2
        );
    }

    #[test]
    fn rules_are_counted_in_words() {
        assert_eq!(rules_count(1), "1 grouping rule");
        assert_eq!(rules_count(0), "0 grouping rules");
        assert_eq!(rules_count(12), "12 grouping rules");
    }
}
