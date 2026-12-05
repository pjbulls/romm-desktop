use thiserror::Error;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Error, Debug)]
pub enum Error {
    #[error("network error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("filesystem error: {0}")]
    Io(#[from] std::io::Error),
    #[error("server returned {status} for {url}: {body}")]
    Status { status: u16, url: String, body: String },
    #[error("invalid JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid TOML: {0}")]
    Toml(#[from] toml::de::Error),
    #[error("zip error: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("Xbox save: {0}")]
    Xbox(#[from] crate::xbox::XboxError),
    #[error("{0}")]
    Msg(String),
}

impl Error {
    pub fn msg(s: impl Into<String>) -> Self {
        Error::Msg(s.into())
    }
    /// HTTP status if this error came from the server.
    pub fn status(&self) -> Option<u16> {
        match self {
            Error::Status { status, .. } => Some(*status),
            _ => None,
        }
    }

    /// What of this error may go in the diagnostics log (see `diagnostics`), which holds counts and
    /// timings and "never names or addresses". Write an error there with this and never with `Display`:
    /// that is for the person looking at the screen, and carries a good deal more. A `Status` has the
    /// address that was asked and the first 500 bytes of what the server answered, an `Http` error has the
    /// address as well, a `Json` one the value that was not what it should be (a game's name, say) and a
    /// `Toml` one the line of the file.
    ///
    /// What is kept is which kind of failure it was, and the status when the server gave one. A `Msg` is
    /// kept whole: it is this program's own wording, and the ones that a call to the server makes are fixed
    /// text ("the server did not answer within 60 seconds"). Do not log one that has a name in it.
    pub fn for_log(&self) -> String {
        use serde_json::error::Category;
        match self {
            Error::Status { status, .. } => format!("server returned {status}"),
            Error::Http(e) => format!("network error: {}", http_kind(e)),
            Error::Io(e) => format!("filesystem error: {}", e.kind()),
            Error::Json(e) => {
                let kind = match e.classify() {
                    Category::Io => "read failed",
                    Category::Syntax => "syntax",
                    Category::Data => "unexpected value",
                    Category::Eof => "ended early",
                };
                format!("invalid JSON ({kind}, line {} column {})", e.line(), e.column())
            }
            Error::Toml(_) => "invalid TOML".to_string(),
            Error::Zip(_) => "zip error".to_string(),
            Error::Xbox(_) => "Xbox save error".to_string(),
            Error::Msg(m) => m.clone(),
        }
    }
}

/// How a `reqwest` failure went, in words that have no address in them (`Display` for one names the URL).
fn http_kind(e: &reqwest::Error) -> &'static str {
    if e.is_timeout() {
        "timed out"
    } else if e.is_connect() {
        "could not connect"
    } else if e.is_redirect() {
        "too many redirects"
    } else if e.is_decode() {
        "the reply could not be decoded"
    } else if e.is_body() {
        "the reply's body could not be read"
    } else if e.is_builder() {
        "the request could not be built"
    } else if e.is_request() {
        "the request could not be sent"
    } else {
        "failed"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // What each of these carries in its `Display`, and `for_log` must not.
    const HOST: &str = "romm.lan:8080";
    const NAME: &str = "Super Mario World";

    fn assert_clean(e: &Error, shown_by_display: &[&str]) -> String {
        let (shown, logged) = (e.to_string(), e.for_log());
        for needle in shown_by_display {
            assert!(shown.contains(needle), "the test is only worth something if Display has {needle:?}: {shown}");
            assert!(!logged.contains(needle), "{needle:?} must not reach the log: {logged}");
        }
        logged
    }

    #[test]
    fn a_status_error_is_logged_as_its_status_alone() {
        let e = Error::Status { status: 502, url: format!("http://{HOST}/api/roms/12?search_term={NAME}"), body: format!("{NAME} not found on /srv/romm/library") };
        assert_eq!(assert_clean(&e, &[HOST, NAME, "/srv/romm"]), "server returned 502");
    }

    #[tokio::test]
    async fn a_network_error_is_logged_without_the_address_it_was_made_to() {
        // Nothing listens on port 1: the connection is refused at once.
        let e: Error = reqwest::Client::new().get("http://127.0.0.1:1/api/roms/Zelda").send().await.unwrap_err().into();
        assert_eq!(assert_clean(&e, &["127.0.0.1", "Zelda"]), "network error: could not connect");
    }

    #[test]
    fn a_network_error_that_never_got_as_far_as_the_network_is_logged_without_the_address_too() {
        let e: Error = reqwest::Client::new().get(format!("http://{HOST}/{NAME}")).header("bad
name", "x").build().unwrap_err().into();
        assert_eq!(assert_clean(&e, &[]), "network error: the request could not be built");
    }

    #[test]
    fn a_json_error_is_logged_without_the_value_the_server_sent() {
        // The kind a game's name ends up in: a field of the wrong type quotes what it found.
        let e: Error = serde_json::from_str::<i64>(&format!("\"{NAME}\"")).unwrap_err().into();
        assert_eq!(assert_clean(&e, &[NAME]), "invalid JSON (unexpected value, line 1 column 19)");
        let e: Error = serde_json::from_str::<serde_json::Value>("{").unwrap_err().into();
        assert_eq!(e.for_log(), "invalid JSON (ended early, line 1 column 1)");
    }

    #[test]
    fn a_toml_error_is_logged_without_the_line_of_the_file() {
        let e: Error = toml::from_str::<toml::Table>(&format!("rom_dir = \"/home/{NAME}\nsync = ")).unwrap_err().into();
        assert_eq!(assert_clean(&e, &[]), "invalid TOML");
    }

    #[test]
    fn a_filesystem_error_is_logged_as_its_kind() {
        let e: Error = std::io::Error::other(format!("cannot write {NAME}.sfc")).into();
        assert_eq!(assert_clean(&e, &[NAME]), "filesystem error: other error");
        let e: Error = std::io::Error::from(std::io::ErrorKind::NotFound).into();
        assert_eq!(e.for_log(), "filesystem error: entity not found");
    }

    #[test]
    fn this_programs_own_messages_are_kept() {
        let e = Error::msg("the server did not answer within 60 seconds");
        assert_eq!(e.for_log(), e.to_string());
    }
}
