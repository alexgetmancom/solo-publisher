//! One dedicated ChatGPT sign-in for the Studio. The browser stays on the
//! operator's machine. Only the Studio keeps the resulting installation.
use super::{APP, Result};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use siwc::{AccountState, AppName, Client, ErrorKind, Https, store::PrivateFiles};
use std::path::{Path, PathBuf};
use std::time::Duration;
use zeroize::Zeroizing;

pub(super) fn safe(error: siwc::Error) -> &'static str {
    match error.kind() {
        ErrorKind::UsageLimit => "site editor plan limit reached",
        ErrorKind::PlanUseNotGranted
        | ErrorKind::SignInRequired
        | ErrorKind::TokenRejected
        | ErrorKind::ClientRejected => "site editor sign-in required",
        ErrorKind::Cancelled | ErrorKind::TimedOut => "site editor timed out",
        ErrorKind::Store | ErrorKind::StoreNotPrivate | ErrorKind::StoreCorrupt => {
            "site editor private storage unavailable"
        }
        _ => "site editor unavailable",
    }
}

pub(super) fn directory(data: &Path) -> PathBuf {
    data.join(".site-editor-chatgpt")
}

pub(super) fn client(data: &Path) -> Result<Client> {
    let store = PrivateFiles::open(directory(data)).map_err(safe)?;
    let http = Https::builder()
        .connect_timeout(Duration::from_secs(5))
        .total_timeout(Duration::from_secs(25))
        .stream_idle_timeout(Duration::from_secs(15))
        .build()
        .map_err(safe)?;
    Ok(Client::builder(AppName::new(APP).map_err(safe)?, store, http)
        .resend_after_server_error(false)
        .build())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SignIn {
    Disconnected,
    Connected,
    NeedsSignIn,
}

pub fn status(data: &Path) -> Result<SignIn> {
    if !super::configured(data) {
        return Ok(SignIn::Disconnected);
    }
    let client = client(data)?;
    // An expired registration is not an empty Studio: the desktop must
    // not transfer a fresh login only for import to reject it.
    Ok(match client.selected_account().map_err(safe)? {
        Some(a) if a.state() == AccountState::SignedIn && a.plan_use() => SignIn::Connected,
        None if client.accounts().map_err(safe)?.is_empty() => SignIn::Disconnected,
        _ => SignIn::NeedsSignIn,
    })
}

/// Read only from the operator's SSH pipe, never a flag, message or log.
/// The one-use passphrase travels with the sealed export over that private
/// channel; a leftover temporary file on the desktop alone is unusable.
pub fn connect(data: &Path, wire: String) -> Result<()> {
    let wire = Zeroizing::new(wire);
    import(&client(data)?, &wire)
}

pub(super) fn import(client: &Client, wire: &str) -> Result<()> {
    if !client.accounts().map_err(safe)?.is_empty() {
        return Err("disconnect the previous site editor account first");
    }
    const INVALID: &str = "invalid site editor transfer";
    if wire.len() > 132_000 {
        return Err(INVALID);
    }
    let bytes = Zeroizing::new(STANDARD.decode(wire).map_err(|_| INVALID)?);
    let (secret, bundle) = bytes.split_at_checked(32).ok_or(INVALID)?;
    let account = client.import_account(bundle, secret).map_err(safe)?;
    if let Err(error) = account
        .check_plan_use()
        .and_then(|_| client.select_account(Some(account.id())))
    {
        let _ = client.forget(account.id());
        return Err(safe(error));
    }
    Ok(())
}

pub fn disconnect(data: &Path) -> Result<()> {
    if !super::configured(data) {
        return Ok(());
    }
    let client = client(data)?;
    for account in client.accounts().map_err(safe)? {
        let result = client.forget(account.id()).map_err(safe)?;
        if !result.revocation_confirmed() {
            return Err("local session removed; also remove Solo Publisher from ChatGPT settings");
        }
    }
    Ok(())
}

pub fn export(client: &Client, id: &siwc::AccountId) -> Result<Zeroizing<String>> {
    const FAILED: &str = "cannot export site editor sign-in";
    let temp = tempfile::tempdir().map_err(|_| FAILED)?;
    let path = temp.path().join("account.bundle");
    // Reserve room for the largest permitted export before generating the
    // passphrase so appending the bundle never reallocates the secret.
    let mut bytes = Zeroizing::new(Vec::with_capacity(32 + 96 * 1024));
    bytes.resize(32, 0);
    getrandom::fill(&mut bytes).map_err(|_| FAILED)?;
    client.export_account_to(id, &bytes, &path).map_err(safe)?;
    bytes.extend(std::fs::read(path).map_err(|_| FAILED)?);
    Ok(Zeroizing::new(STANDARD.encode(&bytes)))
}
