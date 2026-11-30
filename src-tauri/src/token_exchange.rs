//! Where OAuth codes and refresh tokens are exchanged for access tokens.
//!
//! Today every exchange is **local**: Nox posts to the provider's token
//! endpoint itself, with the client id and secret Bas saved in Credential
//! Manager. That is fine for Bas's own integration, but a published Nox must
//! not ship or ask strangers for a client secret. Then the exchange moves to a
//! small Nox server that holds the secret; only this module changes
//! (`Exchange::Server` and its request), not the login flows that call it.
//! The server is not built.
//!
//! Notion is the only flow routed through here so far (`notion_auth.rs`);
//! Google uses PKCE, where a desktop client needs no secret.

use serde_json::Value;

use crate::http::{self, ApiError};

/// Where an exchange happens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exchange {
    /// Nox calls the token endpoint itself with the saved client secret.
    Local,
}

/// The current choice for Notion. A future server version would read its
/// address from configuration here.
pub const NOTION: Exchange = Exchange::Local;

/// One request to a Notion OAuth endpoint (token, refresh, revoke): status
/// and the JSON answer (Null when it was not JSON). The caller maps errors.
pub async fn notion_post(
    url: &str,
    client_id: &str,
    client_secret: &str,
    notion_version: &str,
    body: &Value,
) -> Result<(u16, Value), ApiError> {
    match NOTION {
        Exchange::Local => {
            let response = http::client()
                .post(url)
                .basic_auth(client_id, Some(client_secret))
                .header("Notion-Version", notion_version)
                .json(body)
                .send()
                .await?;
            let status = response.status().as_u16();
            let v: Value = response.json().await.unwrap_or(Value::Null);
            Ok((status, v))
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn notion_exchanges_locally_for_now() {
        assert_eq!(super::NOTION, super::Exchange::Local);
    }
}
