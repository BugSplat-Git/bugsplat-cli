//! `databases`: each subcommand lives in its own file.
//! https://github.com/BugSplat-Git/bugsplat-cli/issues/4

pub mod create;
pub mod list;

use clap::Subcommand;

use crate::context::Context;

#[derive(Debug, Subcommand)]
pub enum DatabasesCommand {
    /// List the databases you can open
    List(list::Args),
    /// Create a database
    Create(create::Args),
}

pub async fn run(command: DatabasesCommand, ctx: &Context) -> anyhow::Result<()> {
    match command {
        DatabasesCommand::List(args) => list::run(args, ctx).await,
        DatabasesCommand::Create(args) => create::run(args, ctx).await,
    }
}
