//! The command tree. Each command's arguments and `run` function live in its own file
//! under `commands/`; this file only wires them together.

use clap::{Args, Parser, Subcommand};

use crate::commands::{
    auth, completions, databases, defects, feedback, grouping, groups, reports, symbols, tool,
    versions,
};

#[derive(Debug, Parser)]
#[command(
    name = "bugsplat",
    version = concat!(env!("CARGO_PKG_VERSION"), " (", env!("BUGSPLAT_BUILD_TARGET"), ")"),
    about = "Read BugSplat crash data, find the symbol files a crash needs, and upload them."
)]
pub struct Cli {
    #[command(flatten)]
    pub global: GlobalArgs,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Args)]
pub struct GlobalArgs {
    /// BugSplat database. Defaults to your default database for commands that read crash data.
    #[arg(
        short = 'b',
        long,
        global = true,
        help_heading = "Global options",
        env = "BUGSPLAT_DATABASE"
    )]
    pub database: Option<String>,

    /// Base URL of the BugSplat API [default: https://api.bugsplat.com] [env: BUGSPLAT_API_URL, BUGSPLAT_HOST]
    #[arg(
        long,
        global = true,
        help_heading = "Global options",
        value_name = "URL"
    )]
    pub api_url: Option<String>,

    /// OAuth Client ID for the database, for CI [env: BUGSPLAT_CLIENT_ID, SYMBOL_UPLOAD_CLIENT_ID]
    #[arg(
        long,
        global = true,
        help_heading = "Global options",
        value_name = "ID"
    )]
    pub client_id: Option<String>,

    /// OAuth Client Secret for the database, for CI [env: BUGSPLAT_CLIENT_SECRET, SYMBOL_UPLOAD_CLIENT_SECRET]
    #[arg(
        long,
        global = true,
        help_heading = "Global options",
        value_name = "SECRET"
    )]
    pub client_secret: Option<String>,

    /// Print JSON instead of text
    #[arg(long, global = true, help_heading = "Global options")]
    pub json: bool,

    /// Print only results and errors
    #[arg(short, long, global = true, help_heading = "Global options")]
    pub quiet: bool,

    /// Print more detail about what the command is doing
    #[arg(long, global = true, help_heading = "Global options")]
    pub verbose: bool,
}

// Not derived: the client secret must never be printed.
impl std::fmt::Debug for GlobalArgs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GlobalArgs")
            .field("database", &self.database)
            .field("api_url", &self.api_url)
            .field("client_id", &self.client_id)
            .field("client_secret", &self.client_secret.as_ref().map(|_| "***"))
            .field("json", &self.json)
            .field("quiet", &self.quiet)
            .field("verbose", &self.verbose)
            .finish()
    }
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Sign in to BugSplat in your browser
    Login(auth::LoginArgs),
    /// Sign out and delete the stored session
    Logout(auth::LogoutArgs),
    /// Show who is signed in
    Whoami(auth::WhoamiArgs),
    /// List and create databases
    #[command(subcommand)]
    Databases(databases::DatabasesCommand),
    /// List, read and upload crash reports
    #[command(subcommand)]
    Reports(reports::ReportsCommand),
    /// Post User Feedback reports
    #[command(subcommand)]
    Feedback(feedback::FeedbackCommand),
    /// List, read and update crash groups
    #[command(subcommand)]
    Groups(groups::GroupsCommand),
    /// Read, change, back up and test the crash grouping rules
    #[command(subcommand)]
    Grouping(grouping::GroupingCommand),
    /// List application versions
    #[command(subcommand)]
    Versions(versions::VersionsCommand),
    /// File crash groups as defects in your issue tracker
    #[command(subcommand)]
    Defects(defects::DefectsCommand),
    /// Inspect, find, upload and delete symbol files
    #[command(subcommand)]
    Symbols(symbols::SymbolsCommand),
    /// Call any tool of BugSplat's MCP server
    #[command(subcommand)]
    Tool(tool::ToolCommand),
    /// Print a shell completion script
    Completions(completions::CompletionsArgs),
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    #[test]
    fn command_tree_is_consistent() {
        Cli::command().debug_assert();
    }

    #[test]
    fn debug_hides_the_client_secret() {
        use clap::Parser;

        let cli = Cli::parse_from(["bugsplat", "--client-secret", "hunter2", "whoami"]);
        let printed = format!("{cli:?}");
        assert!(!printed.contains("hunter2"), "{printed}");
        assert!(printed.contains("***"));
    }
}
