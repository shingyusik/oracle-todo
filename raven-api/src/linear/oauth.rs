//! Linear OAuth 2.0 (Authorization Code + PKCE S256): authorization URL, code
//! exchange, refresh token rotation, and revoke.
//!
//! Endpoints are hard-coded; the only override is a test-only plain-http loopback
//! base via `RAVEN_LINEAR_API_URL`. Tokens, codes, state, and client secrets are
//! never logged.

use std::fmt;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use reqwest::header;
use reqwest::{StatusCode, Url};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::client::{
    LinearApiError, LinearFuture, REQUEST_TIMEOUT, execute, http_client, loopback_base,
    map_http_error, parse_json,
};
use super::secret::Secret;

pub const AUTHORIZE_URL: &str = "https://linear.app/oauth/authorize";
pub const TOKEN_URL: &str = "https://api.linear.app/oauth/token";
pub const REVOKE_URL: &str = "https://api.linear.app/oauth/revoke";

/// Read-only Linear OAuth scope.
pub const SCOPE_READ: &str = "read";

const MAX_CLIENT_FILE_BYTES: usize = 64 * 1024;
const MAX_TOKEN_BYTES: usize = 64 * 1024;
const RANDOM_BYTES: usize = 32;

pub trait LinearOAuthApi: Send + Sync {
    fn build_authorize_url(
        &self,
        config: &OAuthClientConfig,
        redirect_uri: &str,
        state: &Secret,
        code_challenge: &str,
    ) -> String {
        build_authorize_url(config, redirect_uri, state, code_challenge)
    }

    fn exchange_code<'a>(
        &'a self,
        config: &'a OAuthClientConfig,
        code: &'a Secret,
        code_verifier: &'a Secret,
        redirect_uri: &'a str,
    ) -> LinearFuture<'a, TokenResponse>;

    fn refresh_token<'a>(
        &'a self,
        config: &'a OAuthClientConfig,
        refresh_token: &'a Secret,
    ) -> LinearFuture<'a, TokenResponse>;

    /// Revokes an access or refresh token. An already-invalid token counts as revoked.
    fn revoke_token<'a>(
        &'a self,
        config: &'a OAuthClientConfig,
        token: &'a Secret,
    ) -> LinearFuture<'a, ()>;
}

/// Short-lived bearer token; kept in memory only and never written to disk.
#[derive(Clone, PartialEq, Eq)]
pub struct AccessToken(Secret);

impl AccessToken {
    pub fn new(token: Secret) -> Self {
        Self(token)
    }

    pub fn secret(&self) -> &Secret {
        &self.0
    }
}

impl fmt::Debug for AccessToken {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("AccessToken([REDACTED])")
    }
}

impl fmt::Display for AccessToken {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("[REDACTED]")
    }
}

/// Result of an authorization-code exchange or refresh-token rotation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenResponse {
    pub access_token: AccessToken,
    pub refresh_token: Option<Secret>,
    pub expires_in: Duration,
    pub scope: Vec<String>,
}

impl fmt::Display for TokenResponse {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("TokenResponse([REDACTED])")
    }
}

/// Linear OAuth client configuration. Supports both public PKCE (`client_secret: None`)
/// and confidential (`client_secret: Some(...)`) OAuth apps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuthClientConfig {
    pub client_id: String,
    pub client_secret: Option<Secret>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum OAuthClientError {
    #[error("Linear OAuth client file is too large")]
    TooLarge,
    #[error("Linear OAuth client file is invalid")]
    Invalid,
}

#[derive(Deserialize)]
struct ClientFile {
    client_id: String,
    #[serde(default)]
    client_secret: Option<String>,
}

impl OAuthClientConfig {
    pub fn new(client_id: impl Into<String>, client_secret: Option<Secret>) -> Self {
        Self {
            client_id: client_id.into(),
            client_secret,
        }
    }

    /// Parses `oauth-client.json` (`{"client_id": "...", "client_secret": "..."}`).
    /// `client_secret` is optional for public PKCE apps. Any endpoint fields are ignored.
    pub fn from_json(bytes: &[u8]) -> Result<Self, OAuthClientError> {
        if bytes.len() > MAX_CLIENT_FILE_BYTES {
            return Err(OAuthClientError::TooLarge);
        }
        let file: ClientFile =
            serde_json::from_slice(bytes).map_err(|_| OAuthClientError::Invalid)?;
        let client_id = file.client_id.trim();
        if client_id.is_empty() || !client_id.is_ascii() {
            return Err(OAuthClientError::Invalid);
        }
        let client_secret = match file.client_secret {
            None => None,
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() || !trimmed.is_ascii() {
                    return Err(OAuthClientError::Invalid);
                }
                Some(Secret::new(trimmed))
            }
        };
        Ok(Self::new(client_id, client_secret))
    }
}

/// PKCE (RFC 7636) S256 pair.
#[derive(Debug, Clone)]
pub struct Pkce {
    pub verifier: Secret,
    pub challenge: String,
}

impl Pkce {
    /// 32 random bytes → 43-char base64url verifier.
    pub fn generate() -> Result<Self, getrandom::Error> {
        let verifier = random_token()?;
        Ok(Self {
            challenge: pkce_challenge(&verifier),
            verifier,
        })
    }
}

pub fn pkce_challenge(verifier: &Secret) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.expose().as_bytes()))
}

/// Random single-use OAuth `state` (32 bytes, base64url). Compare with [`Secret::ct_eq`].
pub fn generate_state() -> Result<Secret, getrandom::Error> {
    random_token()
}

fn random_token() -> Result<Secret, getrandom::Error> {
    let mut bytes = [0_u8; RANDOM_BYTES];
    getrandom::fill(&mut bytes)?;
    Ok(Secret::new(URL_SAFE_NO_PAD.encode(bytes)))
}

/// Builds the Linear OAuth authorization URL with PKCE S256 and `scope=read`.
pub fn build_authorize_url(
    config: &OAuthClientConfig,
    redirect_uri: &str,
    state: &Secret,
    code_challenge: &str,
) -> String {
    let mut url = Url::parse(AUTHORIZE_URL).expect("static Linear authorize URL");
    url.query_pairs_mut().extend_pairs([
        ("client_id", config.client_id.as_str()),
        ("redirect_uri", redirect_uri),
        ("response_type", "code"),
        ("scope", SCOPE_READ),
        ("state", state.expose()),
        ("code_challenge", code_challenge),
        ("code_challenge_method", "S256"),
        ("prompt", "consent"),
    ]);
    url.into()
}

#[derive(Deserialize)]
struct TokenBody {
    access_token: String,
    expires_in: u64,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    token_type: Option<String>,
}

impl TokenBody {
    fn into_response(self) -> Result<TokenResponse, LinearApiError> {
        if self.access_token.is_empty()
            || self
                .token_type
                .as_deref()
                .is_some_and(|kind| !kind.eq_ignore_ascii_case("bearer"))
        {
            return Err(LinearApiError::InvalidResponse);
        }
        let scope = self
            .scope
            .as_deref()
            .unwrap_or_default()
            .split(|c: char| c.is_ascii_whitespace() || c == ',')
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        let refresh_token = self
            .refresh_token
            .filter(|token| !token.is_empty())
            .map(Secret::new);
        Ok(TokenResponse {
            access_token: AccessToken::new(Secret::new(self.access_token)),
            refresh_token,
            expires_in: Duration::from_secs(self.expires_in),
            scope,
        })
    }
}

/// Real Linear OAuth token/revoke HTTP client.
pub struct LinearOAuthHttp {
    client: reqwest::Client,
    token_url: String,
    revoke_url: String,
}

impl LinearOAuthHttp {
    pub fn new() -> anyhow::Result<Self> {
        Self::with_endpoints(TOKEN_URL, REVOKE_URL, REQUEST_TIMEOUT)
    }

    /// Honors a valid loopback override value of
    /// [`super::client::LINEAR_API_URL_ENV`] (`<base>/oauth/token`, `<base>/oauth/revoke`).
    pub fn from_env(api_url: Option<String>) -> anyhow::Result<Self> {
        match api_url.as_deref().and_then(loopback_base) {
            Some(base) => Self::with_endpoints(
                &format!("{base}/oauth/token"),
                &format!("{base}/oauth/revoke"),
                REQUEST_TIMEOUT,
            ),
            None => Self::new(),
        }
    }

    pub(crate) fn with_endpoints(
        token_url: &str,
        revoke_url: &str,
        timeout: Duration,
    ) -> anyhow::Result<Self> {
        Ok(Self {
            client: http_client(timeout)?,
            token_url: token_url.to_owned(),
            revoke_url: revoke_url.to_owned(),
        })
    }

    async fn token_request(&self, form: &[(&str, &str)]) -> Result<TokenResponse, LinearApiError> {
        let encoded = encode_form(form);
        let request = self
            .client
            .post(&self.token_url)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(header::ACCEPT, "application/json")
            .body(encoded);
        let (_, _, body) = execute(request, MAX_TOKEN_BYTES).await?;
        let parsed: TokenBody = parse_json(&body)?;
        parsed.into_response()
    }

    async fn exchange_impl(
        &self,
        config: &OAuthClientConfig,
        code: &Secret,
        code_verifier: &Secret,
        redirect_uri: &str,
    ) -> Result<TokenResponse, LinearApiError> {
        let mut form = vec![
            ("grant_type", "authorization_code"),
            ("code", code.expose()),
            ("code_verifier", code_verifier.expose()),
            ("redirect_uri", redirect_uri),
            ("client_id", config.client_id.as_str()),
        ];
        if let Some(secret) = &config.client_secret {
            form.push(("client_secret", secret.expose()));
        }
        self.token_request(&form).await
    }

    async fn refresh_impl(
        &self,
        config: &OAuthClientConfig,
        refresh_token: &Secret,
    ) -> Result<TokenResponse, LinearApiError> {
        let mut form = vec![
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token.expose()),
            ("client_id", config.client_id.as_str()),
        ];
        if let Some(secret) = &config.client_secret {
            form.push(("client_secret", secret.expose()));
        }
        self.token_request(&form).await
    }

    async fn revoke_impl(
        &self,
        config: &OAuthClientConfig,
        token: &Secret,
    ) -> Result<(), LinearApiError> {
        let mut form = vec![
            ("token", token.expose()),
            ("client_id", config.client_id.as_str()),
        ];
        if let Some(secret) = &config.client_secret {
            form.push(("client_secret", secret.expose()));
        }
        let encoded = encode_form(&form);
        let response = self
            .client
            .post(&self.revoke_url)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(header::ACCEPT, "application/json")
            .body(encoded)
            .send()
            .await
            .map_err(|_| LinearApiError::Network)?;
        let status = response.status();
        if status.is_success() {
            return Ok(());
        }
        let headers = response.headers().clone();
        let body = response.bytes().await.unwrap_or_default();
        if status == StatusCode::BAD_REQUEST && body.len() <= MAX_TOKEN_BYTES {
            #[derive(Deserialize)]
            struct RevokeError {
                error: String,
            }
            if serde_json::from_slice::<RevokeError>(&body)
                .is_ok_and(|error| error.error == "invalid_token")
            {
                return Ok(());
            }
        }
        Err(map_http_error(status, &headers, &body))
    }
}

fn encode_form(pairs: &[(&str, &str)]) -> String {
    let mut url = Url::parse("http://localhost/").expect("static base");
    {
        let mut serializer = url.query_pairs_mut();
        for (key, value) in pairs {
            serializer.append_pair(key, value);
        }
    }
    url.query().unwrap_or_default().to_owned()
}

impl LinearOAuthApi for LinearOAuthHttp {
    fn exchange_code<'a>(
        &'a self,
        config: &'a OAuthClientConfig,
        code: &'a Secret,
        code_verifier: &'a Secret,
        redirect_uri: &'a str,
    ) -> LinearFuture<'a, TokenResponse> {
        Box::pin(self.exchange_impl(config, code, code_verifier, redirect_uri))
    }

    fn refresh_token<'a>(
        &'a self,
        config: &'a OAuthClientConfig,
        refresh_token: &'a Secret,
    ) -> LinearFuture<'a, TokenResponse> {
        Box::pin(self.refresh_impl(config, refresh_token))
    }

    fn revoke_token<'a>(
        &'a self,
        config: &'a OAuthClientConfig,
        token: &'a Secret,
    ) -> LinearFuture<'a, ()> {
        Box::pin(self.revoke_impl(config, token))
    }
}

#[cfg(test)]
mod tests {
    use super::super::client::fake::{ok, response, serve};
    use super::*;

    fn confidential_config() -> OAuthClientConfig {
        OAuthClientConfig::new("lin-client-123", Some(Secret::new("lin-secret-xyz")))
    }

    fn public_config() -> OAuthClientConfig {
        OAuthClientConfig::new("lin-public-456", None)
    }

    fn form(body: &str) -> Vec<(String, String)> {
        Url::parse(&format!("http://x/?{body}"))
            .unwrap()
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect()
    }

    fn field<'a>(pairs: &'a [(String, String)], key: &str) -> Option<&'a str> {
        pairs
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    async fn oauth(
        responses: Vec<String>,
    ) -> (LinearOAuthHttp, super::super::client::fake::Served) {
        let (base, handle) = serve(responses).await;
        let client = LinearOAuthHttp::with_endpoints(
            &format!("{base}/oauth/token"),
            &format!("{base}/oauth/revoke"),
            Duration::from_secs(5),
        )
        .unwrap();
        (client, handle)
    }

    #[test]
    fn parses_public_and_confidential_client_json() {
        let conf = OAuthClientConfig::from_json(
            br#"{"client_id":"cid-1","client_secret":"csec-1","authorize_url":"https://evil.example"}"#,
        )
        .unwrap();
        assert_eq!(conf.client_id, "cid-1");
        assert_eq!(
            conf.client_secret.as_ref().map(Secret::expose),
            Some("csec-1")
        );
        assert!(!format!("{conf:?}").contains("csec-1"));

        let pub_cfg = OAuthClientConfig::from_json(br#"{"client_id":"cid-2"}"#).unwrap();
        assert_eq!(pub_cfg.client_id, "cid-2");
        assert!(pub_cfg.client_secret.is_none());

        for invalid in [
            "not json",
            "{}",
            r#"{"client_id":""}"#,
            r#"{"client_id":"cid","client_secret":"  "}"#,
        ] {
            assert_eq!(
                OAuthClientConfig::from_json(invalid.as_bytes()),
                Err(OAuthClientError::Invalid),
                "{invalid}"
            );
        }
        let huge = vec![b' '; MAX_CLIENT_FILE_BYTES + 1];
        assert_eq!(
            OAuthClientConfig::from_json(&huge),
            Err(OAuthClientError::TooLarge)
        );
    }

    #[test]
    fn pkce_and_authorize_url_use_s256_and_read_scope() {
        let pkce = Pkce::generate().unwrap();
        assert_eq!(pkce.verifier.expose().len(), 43);
        assert_eq!(pkce.challenge, pkce_challenge(&pkce.verifier));
        assert!(!format!("{pkce:?}").contains(pkce.verifier.expose()));

        let state = generate_state().unwrap();
        assert_eq!(state.expose().len(), 43);
        assert!(!state.ct_eq(&generate_state().unwrap()));

        let url = build_authorize_url(
            &confidential_config(),
            "http://127.0.0.1:3001/__raven/linear/callback",
            &state,
            &pkce.challenge,
        );
        assert!(url.starts_with("https://linear.app/oauth/authorize?"));
        assert!(!url.contains("lin-secret-xyz"));
        let pairs: Vec<(String, String)> = Url::parse(&url)
            .unwrap()
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        assert_eq!(field(&pairs, "client_id"), Some("lin-client-123"));
        assert_eq!(
            field(&pairs, "redirect_uri"),
            Some("http://127.0.0.1:3001/__raven/linear/callback")
        );
        assert_eq!(field(&pairs, "response_type"), Some("code"));
        assert_eq!(field(&pairs, "scope"), Some("read"));
        assert_eq!(field(&pairs, "state"), Some(state.expose()));
        assert_eq!(
            field(&pairs, "code_challenge"),
            Some(pkce.challenge.as_str())
        );
        assert_eq!(field(&pairs, "code_challenge_method"), Some("S256"));
    }

    #[tokio::test]
    async fn exchange_code_supports_confidential_and_public_pkce() {
        let body = r#"{"access_token":"lin_at_1","refresh_token":"lin_rt_1","expires_in":86400,"scope":"read","token_type":"Bearer"}"#;
        let (client, handle) = oauth(vec![ok(body), ok(body)]).await;

        let res1 = client
            .exchange_code(
                &confidential_config(),
                &Secret::new("code-1"),
                &Secret::new("ver-1"),
                "http://127.0.0.1:1/cb",
            )
            .await
            .unwrap();
        assert_eq!(res1.access_token.secret().expose(), "lin_at_1");
        assert_eq!(
            res1.refresh_token.as_ref().map(Secret::expose),
            Some("lin_rt_1")
        );
        assert_eq!(res1.expires_in, Duration::from_secs(86400));
        assert_eq!(res1.scope, vec!["read"]);
        let rendered = format!("{res1:?} {res1} {}", res1.access_token);
        assert!(!rendered.contains("lin_at_1"));
        assert!(!rendered.contains("lin_rt_1"));

        client
            .exchange_code(
                &public_config(),
                &Secret::new("code-2"),
                &Secret::new("ver-2"),
                "http://127.0.0.1:1/cb",
            )
            .await
            .unwrap();

        let recorded = handle.await.unwrap();
        let pairs1 = form(&recorded[0].body);
        assert_eq!(field(&pairs1, "grant_type"), Some("authorization_code"));
        assert_eq!(field(&pairs1, "code"), Some("code-1"));
        assert_eq!(field(&pairs1, "code_verifier"), Some("ver-1"));
        assert_eq!(field(&pairs1, "client_secret"), Some("lin-secret-xyz"));

        let pairs2 = form(&recorded[1].body);
        assert_eq!(field(&pairs2, "client_id"), Some("lin-public-456"));
        assert_eq!(field(&pairs2, "client_secret"), None);
    }

    #[tokio::test]
    async fn refresh_token_returns_rotated_refresh_token_and_maps_invalid_grant() {
        let (client, handle) = oauth(vec![
            ok(
                r#"{"access_token":"lin_at_2","refresh_token":"lin_rt_2","expires_in":86400,"scope":"read","token_type":"Bearer"}"#,
            ),
            response("400 Bad Request", &[], r#"{"error":"invalid_grant"}"#),
        ])
        .await;

        let rotated = client
            .refresh_token(&confidential_config(), &Secret::new("lin_rt_1"))
            .await
            .unwrap();
        assert_eq!(rotated.access_token.secret().expose(), "lin_at_2");
        assert_eq!(
            rotated.refresh_token.as_ref().map(Secret::expose),
            Some("lin_rt_2")
        );

        let err = client
            .refresh_token(&confidential_config(), &Secret::new("lin_rt_1"))
            .await
            .unwrap_err();
        assert_eq!(err, LinearApiError::InvalidGrant);

        let recorded = handle.await.unwrap();
        let pairs = form(&recorded[0].body);
        assert_eq!(field(&pairs, "grant_type"), Some("refresh_token"));
        assert_eq!(field(&pairs, "refresh_token"), Some("lin_rt_1"));
    }

    #[tokio::test]
    async fn revoke_token_tolerates_invalid_token_and_never_puts_token_in_url() {
        let (client, handle) = oauth(vec![
            ok("{}"),
            response("400 Bad Request", &[], r#"{"error":"invalid_token"}"#),
            response("500 Internal Server Error", &[], ""),
        ])
        .await;
        let tok = Secret::new("lin_rt_secret+/=");

        client
            .revoke_token(&confidential_config(), &tok)
            .await
            .unwrap();
        client
            .revoke_token(&confidential_config(), &tok)
            .await
            .unwrap();
        assert_eq!(
            client
                .revoke_token(&confidential_config(), &tok)
                .await
                .unwrap_err(),
            LinearApiError::Server
        );

        let recorded = handle.await.unwrap();
        assert!(
            recorded[0]
                .request_line()
                .starts_with("POST /oauth/revoke ")
        );
        assert!(!recorded[0].request_line().contains("lin_rt_secret"));
        let pairs = form(&recorded[0].body);
        assert_eq!(field(&pairs, "token"), Some("lin_rt_secret+/="));
    }

    #[test]
    fn from_env_rejects_non_loopback_and_accepts_loopback() {
        let real = LinearOAuthHttp::from_env(Some("https://evil.example".into())).unwrap();
        assert_eq!(real.token_url, TOKEN_URL);
        assert_eq!(real.revoke_url, REVOKE_URL);

        let fake = LinearOAuthHttp::from_env(Some("http://127.0.0.1:9999/".into())).unwrap();
        assert_eq!(fake.token_url, "http://127.0.0.1:9999/oauth/token");
        assert_eq!(fake.revoke_url, "http://127.0.0.1:9999/oauth/revoke");
    }
}
