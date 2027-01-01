use crate::api::{missing_scopes, scope_purpose, RommClient};
use crate::config::{AppDirs, Config};
use crate::error::{Error, Result};
use crate::state::State;
use crate::token_store::{delete_token, store_token};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Credentials<'a> {
    PairCode(&'a str),
    Token(&'a str),
}

impl<'a> Credentials<'a> {
    pub fn from_inputs(code: Option<&'a str>, token: Option<&'a str>) -> Result<Credentials<'a>> {
        let given = |v: Option<&'a str>| v.filter(|s| !s.trim().is_empty());
        match (given(code), given(token)) {
            (Some(code), None) => Ok(Credentials::PairCode(code)),
            (None, Some(token)) => Ok(Credentials::Token(token)),
            _ => Err(Error::msg("Give either a pairing code or a token.")),
        }
    }
}

pub struct Connected {
    pub client: RommClient,
    pub token: String,
    pub missing_scopes: Vec<&'static str>,
}

impl Connected {
    pub fn scope_warning(&self) -> Option<String> {
        if self.missing_scopes.is_empty() {
            return None;
        }
        let named: Vec<String> = self.missing_scopes.iter().map(|s| scope_purpose(s).map_or_else(|| s.to_string(), |p| format!("{s} (for {p})"))).collect();
        Some(format!(
            "This token is missing scopes that are needed: {}. Create a new token with them in RomM → Profile → Client API Tokens.",
            named.join(", ")
        ))
    }

    pub fn transport_warning(&self) -> Option<String> {
        crate::api::cleartext_warning(self.client.base_url())
    }

    pub fn warnings(&self) -> Vec<String> {
        self.scope_warning().into_iter().chain(self.transport_warning()).collect()
    }
}

#[derive(Debug, Default)]
pub struct Committed {
    pub warnings: Vec<String>,
    pub notes: Vec<String>,
}

fn named(device_name: Option<String>) -> Option<String> {
    device_name.filter(|n| !n.trim().is_empty())
}

impl Connected {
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

pub fn sign_out(dirs: &AppDirs, cfg: &mut Config) -> Result<Option<String>> {
    let removal = delete_token(dirs);
    cfg.server_url = None;
    cfg.device_id = None;
    cfg.save(dirs)?;
    Ok(removal.err().map(|e| format!("{e}. You can revoke the token in RomM under Profile \u{2192} Client API Tokens.")))
}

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
    let mut missing_scopes = scopes.map(|s| missing_scopes(&s)).unwrap_or_default();
    // Only the older save API asks for `devices.read`. If the server can't say which one it speaks, the warning stays.
    if missing_scopes.contains(&"devices.read") && client.capabilities().await.is_ok_and(|c| c.snapshots) {
        missing_scopes.retain(|s| *s != "devices.read");
    }
    Ok(Connected { client, token, missing_scopes })
}
