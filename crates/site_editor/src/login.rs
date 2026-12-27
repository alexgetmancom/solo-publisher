//! Desktop-only entry point. Never read or copy another app's tokens.
use site_editor::{APP, MODEL, Result};
use siwc::{AppName, Client, Https, store::MemoryStore};
use std::io::Write;
use std::process::{Command, Stdio};
use std::time::Duration;

fn ops(action: &str) -> Command {
    let mut command = Command::new("cargo");
    command.args(["xtask", "ops-prod", "--as", "alex"]);
    if action == "status" {
        command.arg("site-editor-status");
    } else {
        command.args(["site-editor", "--action", action]);
    }
    command.arg("--json");
    command
}

fn main() -> Result<()> {
    if std::env::args().skip(1).ne(["--connect"]) {
        return Err("usage: cargo run -p site_editor --bin site-editor-login -- --connect");
    }
    const STATUS: &str = "check site-editor status on the Studio first";
    let answer = ops("status").output().map_err(|_| STATUS)?;
    if !answer.status.success() {
        return Err(STATUS);
    }
    let status: serde_json::Value = serde_json::from_slice(&answer.stdout).map_err(|_| STATUS)?;
    if status["enabled"] != true {
        return Err("the public site is disabled");
    }
    if status["state"] != "disconnected" {
        return Err("an account is installed; to replace it run cargo xtask ops-prod site-editor --action disconnect");
    }
    let client = Client::builder(
        AppName::new(APP).map_err(|_| "invalid app name")?,
        MemoryStore::new(),
        Https::new().map_err(|_| "HTTPS unavailable")?,
    )
    .resend_after_server_error(false)
    .build();
    let login = client.add_account().map_err(|_| "cannot start sign-in")?;
    eprintln!("Approve ChatGPT plan use for Solo Publisher. This connects the alex Studio only.");
    login
        .open_browser()
        .map_err(|_| "cannot open sign-in in your browser")?;
    let account = login
        .finish(Duration::from_secs(300))
        .map_err(|_| "sign-in did not finish")?
        .into_account();
    let available = account
        .check_plan_use()
        .and_then(|_| client.models(account.id()))
        .is_ok_and(|models| models.iter().any(|model| model.id() == MODEL));
    if !available {
        let _ = client.forget(account.id());
        return Err("ChatGPT plan or GPT-6.3 Astra unavailable");
    }
    let wire = site_editor::export(&client, account.id())?;
    const FAILED: &str = "transfer failed; check site-editor status before trying again";
    let mut child = ops("connect").stdin(Stdio::piped()).spawn().map_err(|_| FAILED)?;
    let sent = child.stdin.take().ok_or(FAILED)?.write_all(wire.as_bytes());
    drop(wire);
    if !child.wait().map_err(|_| FAILED)?.success() || sent.is_err() {
        return Err(FAILED);
    }
    Ok(())
}
