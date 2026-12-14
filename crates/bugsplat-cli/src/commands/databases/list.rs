//! `databases list`: `list-databases`.

use clap::Args as ClapArgs;

use crate::commands::tool::{self, ToolArguments};
use crate::context::Context;

#[derive(Debug, ClapArgs)]
pub struct Args {
    /// Text the database name contains (not case-sensitive)
    #[arg(long, value_name = "TEXT")]
    pub name: Option<String>,
    /// Text the company name contains (not case-sensitive)
    #[arg(long, value_name = "TEXT")]
    pub company: Option<String>,
}

pub async fn run(args: Args, ctx: &Context) -> anyhow::Result<()> {
    // `list-databases` is the one tool without a `database` argument, so the global
    // --database is not sent.
    let arguments = ToolArguments::default()
        .opt("name", args.name)
        .opt("company", args.company);
    tool::call(ctx, "list-databases", arguments).await
}
