//! `databases create`: `POST /api/databases.php`.

use bugsplat_auth::TokenSource;
use bugsplat_core::Error;
use clap::Args as ClapArgs;
use serde_json::Value;

use crate::context::Context;
use crate::output::print_json;

#[derive(Debug, ClapArgs)]
#[command(
    after_help = "BugSplat may adjust the name: it removes characters a database name can't have, \
including underscores. The CLI prints the name BugSplat used.\n\n\
Creating a database needs a user signed in with `bugsplat login`. A Client ID and Client \
Secret can't create databases."
)]
pub struct Args {
    /// Name for the new database
    pub name: String,
    /// Database to copy settings from. The new database joins its company. Defaults to
    /// --database when that is set
    #[arg(long, value_name = "DATABASE")]
    pub from: Option<String>,
}

pub async fn run(args: Args, ctx: &Context) -> anyhow::Result<()> {
    let name = args.name.trim();
    if name.is_empty() {
        return Err(Error::Usage("The database name can't be empty.".to_string()).into());
    }
    let from = args
        .from
        .filter(|from| !from.trim().is_empty())
        .or_else(|| ctx.config.database.clone());

    let token = bugsplat_auth::access_token(&ctx.config).await?;
    if token.source == TokenSource::ClientCredentials {
        return Err(Error::Usage(
            "A Client ID and Client Secret can't create databases. Sign in with `bugsplat login` \
             and run the command without --client-id and --client-secret."
                .to_string(),
        )
        .into());
    }

    let mut form = vec![("database", name)];
    if let Some(from) = &from {
        form.push(("from", from.as_str()));
    }
    let response = bugsplat_core::http_client()?
        .post(ctx.config.url("/api/databases.php"))
        .bearer_auth(&token.secret)
        .form(&form)
        .send()
        .await
        .map_err(Error::from)?;
    let status = response.status().as_u16();
    let body = response.text().await.map_err(Error::from)?;
    let created = read(status, &body, name)?;

    if ctx.config.is_json() {
        return print_json(&created);
    }
    let database = created["database"].as_str().unwrap_or_default();
    match from {
        Some(from) => println!("Created database {database} (settings copied from {from})."),
        None => println!("Created database {database}."),
    }
    Ok(())
}

fn read(status: u16, body: &str, name: &str) -> bugsplat_core::Result<Value> {
    let json: Option<Value> = serde_json::from_str(body).ok();
    let detail = json.as_ref().and_then(server_message);
    let what = format!("Error creating database {name}");
    if status != 200 {
        let message = match (status, detail) {
            (401, detail) => format!(
                "{what}: BugSplat did not accept the credentials (status 401). Sign in again with `bugsplat login`{}",
                detail.map(|d| format!(": {d}")).unwrap_or_default()
            ),
            (_, Some(detail)) => format!("{what}: {detail}"),
            (_, None) => format!("{what}: status {status}"),
        };
        return Err(Error::api(status, message));
    }
    let json =
        json.ok_or_else(|| Error::api(status, format!("{what}: the response was not JSON")))?;
    let succeeded = json.get("status").and_then(Value::as_str) == Some("success");
    let named = json
        .get("database")
        .and_then(Value::as_str)
        .is_some_and(|d| !d.is_empty());
    if !succeeded || !named {
        let detail = server_message(&json).unwrap_or_else(|| "BugSplat did not say why".into());
        return Err(Error::api(status, format!("{what}: {detail}")));
    }
    Ok(json)
}

fn server_message(json: &Value) -> Option<String> {
    let message = ["message", "Error", "error_description", "error"]
        .iter()
        .find_map(|key| json.get(key).and_then(Value::as_str))?
        .trim();
    (!message.is_empty()).then(|| message.chars().take(300).collect())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn returns_the_servers_object() {
        let created = read(
            200,
            r#"{"status":"success","database":"MyNewDb"}"#,
            "My_New Db",
        )
        .unwrap();
        assert_eq!(
            created,
            json!({ "status": "success", "database": "MyNewDb" })
        );
    }

    #[test]
    fn surfaces_the_servers_message() {
        let Error::Api { status, message } =
            read(400, r#"{"message":"Database name already exists"}"#, "fred").unwrap_err()
        else {
            panic!("not an API error");
        };
        assert_eq!(status, Some(400));
        assert_eq!(
            message,
            "Error creating database fred: Database name already exists"
        );
    }

    #[test]
    fn a_response_without_a_name_fails() {
        assert!(read(200, r#"{"status":"success"}"#, "fred").is_err());
        assert!(read(200, "<html></html>", "fred").is_err());
        assert!(
            read(500, "", "fred")
                .unwrap_err()
                .to_string()
                .contains("status 500")
        );
    }
}
