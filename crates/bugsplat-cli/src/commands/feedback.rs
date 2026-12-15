//! `feedback create`. https://github.com/BugSplat-Git/bugsplat-cli/issues/52

use bugsplat_upload::Content;
use clap::{Args, Subcommand};

use super::post::{self, NOTHING_ADDED, ReportArgs};
use crate::context::Context;

const CREATE_ABOUT: &str = "\
Post a User Feedback report: a group, with an optional description, user, email,
attributes and attached files.

Use it for a problem that is not a crash: an error an agent or a script ran into, a
point of friction in a tool, a comment from a user. The report is filed in the database
next to its crash reports, under the application and version you name.

The group is the category the feedback is filed under, for example Bug, Friction,
Configuration or Idea. A group can be narrower, for example \"UX (Menus)\",
\"UX (Gameplay)\" or \"UX (Characters)\". Feedback in the same group forms one crash
group, so the database's defect tracker and alerts work for it as they do for crashes.
The specifics of a report go in --description.

To post a crash file or a stack trace, use `bugsplat reports upload`.";

const CREATE_EXAMPLES: &str = "\
Examples:
  bugsplat feedback create -b fred -a my-agent -v 1.4.0 --group Friction \\
      --description \"The cache key includes the build timestamp, so no run reuses the cache.\"

  bugsplat feedback create -b fred -a my-agent -v 1.4.0 --group Bug \\
      --description \"Login fails behind a proxy: it answers 407 and the tool exits 1.\" \\
      --user build-bot --attribute runner=linux-arm64 --attach debug.log

  bugsplat feedback create ... --dry-run    print what would be sent, and send nothing
  bugsplat --json feedback create ...       print the report's id and link as JSON

Prints the new report's id and its link in the web app. `bugsplat reports get <id>`
shows the report.
";

#[derive(Debug, Subcommand)]
pub enum FeedbackCommand {
    /// Post a User Feedback report: a group, with an optional description, user, attributes and files
    #[command(
        long_about = CREATE_ABOUT,
        after_long_help = format!("{CREATE_EXAMPLES}\n{NOTHING_ADDED}")
    )]
    Create(CreateArgs),
}

#[derive(Debug, Args)]
pub struct CreateArgs {
    /// Category to file the feedback under, for example Bug, Friction, Configuration or
    /// Idea. Feedback in the same group forms one crash group
    #[arg(long, value_name = "TEXT")]
    pub group: String,
    #[command(flatten)]
    pub report: ReportArgs,
}

pub async fn run(command: FeedbackCommand, ctx: &Context) -> anyhow::Result<()> {
    match command {
        FeedbackCommand::Create(args) => {
            let client = post::client(ctx)?;
            let dry_run = args.report.dry_run;
            let content = Content::Feedback {
                group: post::required("--group", args.group)?,
            };
            let report = args.report.into_report(content, is_feedback_file)?;
            post::run(ctx, &client, &report, dry_run).await
        }
    }
}

fn is_feedback_file(name: &str) -> bool {
    let name = name.to_lowercase();
    name.starts_with("feedback") && (name.ends_with(".json") || name.ends_with(".xml"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attachments_named_like_the_feedback_file_are_refused() {
        for name in ["feedback.json", "Feedback.XML", "feedback-notes.json"] {
            assert!(is_feedback_file(name), "{name}");
        }
        for name in ["notes.json", "feedback.txt", "my-feedback.json"] {
            assert!(!is_feedback_file(name), "{name}");
        }
    }
}
