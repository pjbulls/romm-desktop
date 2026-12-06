//! Signing in: trade a pairing code for a token (or take a token as given), check that it works,
//! and say what is wrong with it if anything. The desktop app and the CLI both come through here,
//! so they sign in the same way and say the same things when it goes wrong.
//!
//! What a successful sign-in changes on this computer is `Connected::commit`, also shared: the two
//! programs keep their configuration and records in memory differently (the app behind locks, the CLI
//! in plain values), so each hands in what it holds, and the order of the steps is decided here once.

use crate::api::{missing_scopes, RommClient};
use crate::config::{AppDirs, Config};
use crate::error::{Error, Result};
use crate::state::State;
use crate::token_store::{delete_token, store_token};

/// What the user signs in with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Credentials<'a> {
    /// The short code RomM shows under Profile → Client API Tokens → Pair.
    PairCode(&'a str),
    /// A token made in RomM.
    Token(&'a str),
}

impl<'a> Credentials<'a> {
    /// Picks what was given. A blank entry counts as not given, so a form can send both fields.
    pub fn from_inputs(code: Option<&'a str>, token: Option<&'a str>) -> Result<Credentials<'a>> {
        let given = |v: Option<&'a str>| v.filter(|s| !s.trim().is_empty());
        match (given(code), given(token)) {
            (Some(code), None) => Ok(Credentials::PairCode(code)),
            (None, Some(token)) => Ok(Credentials::Token(token)),
            _ => Err(Error::msg("Give either a pairing code or a token.")),
        }
    }
}

/// A signed-in connection.
pub struct Connected {
    pub client: RommClient,
    /// The token to keep (`store_token`).
    pub token: String,
    /// What the token lacks that is needed. Only known for a token made by pairing, which says what
    /// it may do; empty for one that was typed in.
    pub missing_scopes: Vec<&'static str>,
}

impl Connected {
    /// What to tell the user about a token that lacks scopes, if it does.
    pub fn scope_warning(&self) -> Option<String> {
        if self.missing_scopes.is_empty() {
            return None;
        }
        Some(format!(
            "This token is missing scopes that are needed ({}). Create a new token with them in RomM → Profile → Client API Tokens.",
            self.missing_scopes.join(", ")
        ))
    }

    /// What to tell the user about plain `http://` to a server outside their own network, if that is
    /// what they signed in to.
    pub fn transport_warning(&self) -> Option<String> {
        crate::api::cleartext_warning(self.client.base_url())
    }

    /// Everything worth saying about this sign-in, which succeeded. The caller shows these as notes.
    pub fn warnings(&self) -> Vec<String> {
        self.scope_warning().into_iter().chain(self.transport_warning()).collect()
    }
}

/// What `Connected::commit` has to tell the user.
#[derive(Debug, Default)]
pub struct Committed {
    /// Things to be careful about: a token that lacks scopes, plain `http://` to a faraway server, a
    /// token that went to a file because the keychain was out of reach.
    pub warnings: Vec<String>,
    /// What happened to the sync records: a different server than they are of starts them afresh.
    pub notes: Vec<String>,
}

/// A device name from a form or a flag: a blank one is none.
fn named(device_name: Option<String>) -> Option<String> {
    device_name.filter(|n| !n.trim().is_empty())
}

impl Connected {
    /// Makes this sign-in the one this computer is on: keeps the token, moves the sync records over,
    /// and points the configuration at the server (which forgets the device registered with a previous
    /// one, so the caller registers afresh next: `Config::ensure_device_id`).
    ///
    /// The order is the point. The token goes first, because it is the step most likely to fail (a locked
    /// keychain with no file to fall back on) and nothing else has changed yet when it does. The records
    /// come before the configuration, so that `state` still knows which server it was signed in to when
    /// it is asked whether this one is another (a state that records none takes the one the configuration
    /// names until now: load it with `State::load_for` first). Whatever fails after the token leaves the
    /// token and the old configuration, and signing in again repeats the rest.
    ///
    /// `state` is `None` for records that could not be read; that is their own problem, and no reason
    /// not to sign in.
    pub fn commit(&self, dirs: &AppDirs, cfg: &mut Config, state: Option<&mut State>, insecure: bool, device_name: Option<String>) -> Result<Committed> {
        let stored = store_token(dirs, &self.token)?;
        let url = self.client.base_url();
        let notes = match state {
            Some(state) => state.bind_server(url, &dirs.state_file(), &dirs.previous_servers_dir()),
            None => vec![],
        };
        cfg.set_server(url, insecure, named(device_name));
        cfg.save(dirs)?;
        let warnings = self.warnings().into_iter().chain(stored.warning(dirs)).collect();
        Ok(Committed { warnings, notes })
    }
}

/// Signs out: forgets the token everywhere it might be, and the server and device in the configuration
/// (saved). The configuration changes whatever becomes of the token, since this program stops using it
/// either way. But a token that could not be removed (a locked keychain) is still a working credential
/// on the server, so that comes back as the warning to show, not as an error.
pub fn sign_out(dirs: &AppDirs, cfg: &mut Config) -> Result<Option<String>> {
    let removal = delete_token(dirs);
    cfg.server_url = None;
    cfg.device_id = None;
    cfg.save(dirs)?;
    Ok(removal.err().map(|e| format!("{e}. You can revoke the token in RomM under Profile \u{2192} Client API Tokens.")))
}

/// Signs in to `server`: trades the pairing code, if that is what was given, then proves the token
/// works by asking for the platforms. Errors are worded for the user.
pub async fn connect(server: &str, credentials: Credentials<'_>, insecure: bool) -> Result<Connected> {
    let (token, scopes) = match credentials {
        Credentials::PairCode(code) => {
            let t = RommClient::exchange_pair_code(server, code, insecure).await.map_err(|e| {
                Error::msg(match e.status() {
                    Some(404) => "That pairing code wasn't recognised. Codes are single-use and expire after 5 minutes, so create a fresh one in RomM (Profile → Client API Tokens → Pair).".to_string(),
                    Some(401) | Some(403) => format!("The server refused the request: {e}"),
                    _ => format!("Couldn't reach the server or pair with it: {e}"),
                })
            })?;
            (t.raw_token, Some(t.scopes))
        }
        Credentials::Token(t) => (t.trim().to_string(), None),
    };
    let client = RommClient::new(server, Some(token.clone()), insecure)?;
    client.platforms().await.map_err(|e| Error::msg(format!("The server accepted the token but listing platforms failed: {e}")))?;
    let missing_scopes = scopes.map(|s| missing_scopes(&s)).unwrap_or_default();
    Ok(Connected { client, token, missing_scopes })
}
