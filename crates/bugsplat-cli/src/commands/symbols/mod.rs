//! `symbols`: each subcommand lives in its own file.

pub mod delete;
pub mod dump;
pub mod find;
pub mod info;
pub mod list;
pub mod upload;

use std::sync::Arc;
use std::time::Duration;

use bugsplat_upload::{Client, TokenProvider};
use clap::Subcommand;

use crate::context::Context;

#[derive(Debug, Subcommand)]
pub enum SymbolsCommand {
    /// List the symbol files uploaded to a database
    List(list::Args),
    /// Print the debug id, module name and type of local files
    Info(info::Args),
    /// Search folders for symbol files by debug id or name
    Find(find::Args),
    /// Upload symbol files for an application version
    Upload(upload::Args),
    /// Generate Breakpad .sym files from binaries with dump_syms, without uploading them
    Dump(dump::Args),
    /// Delete an application version's symbol files
    Delete(delete::Args),
}

pub async fn run(command: SymbolsCommand, ctx: &Context) -> anyhow::Result<()> {
    match command {
        SymbolsCommand::List(args) => list::run(args, ctx).await,
        SymbolsCommand::Info(args) => info::run(args, ctx).await,
        SymbolsCommand::Find(args) => find::run(args, ctx).await,
        SymbolsCommand::Upload(args) => upload::run(args, ctx).await,
        SymbolsCommand::Dump(args) => dump::run(args, ctx).await,
        SymbolsCommand::Delete(args) => delete::run(args, ctx).await,
    }
}

/// A client for the symbol endpoints that asks for a token before every request.
fn symbols_client(ctx: &Context) -> bugsplat_core::Result<Client> {
    let config = ctx.config.clone();
    let provider: TokenProvider = Arc::new(move || {
        let config = config.clone();
        Box::pin(async move { Ok(bugsplat_auth::access_token(&config).await?.secret) })
    });
    let client = Client::with_token_provider(bugsplat_core::http_client()?, &ctx.config, provider);
    Ok(if bugsplat_auth::uses_client_credentials(&ctx.config)? {
        client.retry_refused_tokens(
            Duration::from_secs(1),
            Arc::new(bugsplat_auth::discard_client_token),
        )
    } else {
        client
    })
}
