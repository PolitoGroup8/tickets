use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use jsonwebtoken::jwk::{JwkSet, PublicKeyUse};
use jsonwebtoken::{Algorithm, DecodingKey, Validation};
use serde::Deserialize;
use tokio::sync::RwLock;

use crate::AppState;
use crate::errors::AppError;


/// The public keys that verify the signatures of the tokens, by the id of the key.
#[async_trait]
pub trait KeySource: Send + Sync {
    /// The key whose id is `kid`, or `None` if the identity provider has no such key.
    async fn key(&self, kid: &str) -> Result<Option<DecodingKey>, String>;
}

/// The JWKS of the issuer (L23, slide 19): read on demand, refreshed at most
/// once every 30 seconds when an unknown `kid` is encountered.
pub struct Jwks {
    issuer: String,
    http: reqwest::Client,
    keys: RwLock<Option<HashMap<String, DecodingKey>>>,
    /// Tracks when we last fetched the JWKS.
    last_refresh: RwLock<SystemTime>,
}

impl Jwks {
    pub fn new(issuer: &str) -> Jwks {
        Jwks {
            issuer: issuer.to_string(),
            http: reqwest::Client::new(),
            keys: RwLock::new(None),
            last_refresh: RwLock::new(SystemTime::UNIX_EPOCH),
        }
    }

    /// The discovery document of the issuer names the JWKS (L23, slide 27).
    /// Only the keys for signatures are kept: the JWKS of Keycloak also has
    /// a key for encryption.
    async fn fetch(&self) -> Result<HashMap<String, DecodingKey>, String> {
        #[derive(Deserialize)]
        struct Discovery {
            jwks_uri: String,
        }
        let url = format!("{}/.well-known/openid-configuration", self.issuer);
        let discovery: Discovery = self
            .http
            .get(&url)
            .send()
            .await
            .map_err(|e| format!("{url}: {e}"))?
            .json()
            .await
            .map_err(|e| format!("{url}: {e}"))?;
        let uri = discovery.jwks_uri;
        let set: JwkSet = self
            .http
            .get(&uri)
            .send()
            .await
            .map_err(|e| format!("{uri}: {e}"))?
            .json()
            .await
            .map_err(|e| format!("{uri}: {e}"))?;
        let mut keys = HashMap::new();
        for jwk in &set.keys {
            if jwk.common.public_key_use != Some(PublicKeyUse::Signature) {
                continue;
            }
            let Some(kid) = jwk.common.key_id.clone() else {
                continue;
            };
            match DecodingKey::from_jwk(jwk) {
                Ok(key) => {
                    keys.insert(kid, key);
                }
                Err(e) => tracing::debug!("key {kid} of the JWKS left out: {e}"),
            }
        }
        tracing::info!(
            "JWKS read from {uri}: {} keys, {} of them for signatures",
            set.keys.len(),
            keys.len()
        );
        Ok(keys)
    }
}

#[async_trait]
impl KeySource for Jwks {
    async fn key(&self, kid: &str) -> Result<Option<DecodingKey>, String> {
        // 1. Try cached keys first.
        if let Some(keys) = self.keys.read().await.as_ref() {
            if let Some(found) = keys.get(kid).cloned() {
                return Ok(Some(found));
            }
            // kid not found — fall through to potentially refresh.
        }

        // 2. Check if we can refresh (at most once per 30s).
        let last = self.last_refresh.read().await;
        let can_refresh = last.elapsed().unwrap_or(Duration::MAX) >= Duration::from_secs(30);
        drop(last); // release the read lock before acquiring write lock

        if !can_refresh {
            tracing::debug!("JWKS not refreshed: last fetch was < 30s ago");
            return Ok(None);
        }

        // 3. Refresh the JWKS.
        tracing::info!("JWKS key '{kid}' not found, refreshing JWKS…");
        let keys = self.fetch().await?;

        // 4. Update cache and timestamp.
        *self.keys.write().await = Some(keys.clone());
        *self.last_refresh.write().await = SystemTime::now();

        // 5. Return the key if present.
        Ok(keys.get(kid).cloned())
    }
}

pub struct Verifier {
    pub keys: Arc<dyn KeySource>,
    pub issuer: String,
    pub audience: String,
}

pub fn validation(issuer: &str, audience: &str) -> Validation {
    let mut validation = Validation::new(Algorithm::RS256);
    validation.set_issuer(&[issuer]);
    validation.set_audience(&[audience]);
    validation.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
    validation.leeway = 10;
    validation
}

#[derive(Deserialize)]
struct Claims {
    sub: String,
    #[serde(default)]
    realm_access: RealmAccess,
}

#[derive(Deserialize, Default)]
struct RealmAccess {
    #[serde(default)]
    roles: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Caller {
    pub subject: String,
    pub roles: Vec<String>,
}
pub struct Customer(pub Caller);
pub struct GateStaff(pub Caller);

impl FromRequestParts<Arc<AppState>> for Caller {
    type Rejection = AppError;

    async fn from_request_parts(
        parts: &mut Parts,
        app: &Arc<AppState>,
    ) -> Result<Caller, AppError> {
        let auth = parts
            .headers
            .get(axum::http::header::AUTHORIZATION)
            .ok_or_else(|| AppError::Unauthorized("missing authorization header".into()))?;

        let token = auth
            .to_str()
            .map_err(|_| AppError::Unauthorized("invalid authorization header".into()))?
            .strip_prefix("Bearer ")
            .ok_or_else(|| {
                AppError::Unauthorized("authorization header must start with 'Bearer '".into())
            })?;

        let header = jsonwebtoken::decode_header(token)
            .map_err(|e| AppError::Unauthorized(e.to_string()))?;
        let kid = header
            .kid
            .ok_or_else(|| AppError::Unauthorized("token has no kid".into()))?;

        let key = app
            .auth
            .keys
            .key(&kid)
            .await
            .map_err(|e| AppError::Unauthorized(e.to_string()))?
            .ok_or_else(|| AppError::Unauthorized(format!("no key {} in the JWKS", kid)))?;

        let token_data = jsonwebtoken::decode::<Claims>(
            token,
            &key,
            &validation(&app.auth.issuer, &app.auth.audience),
        )
        .map_err(|e| AppError::Unauthorized(e.to_string()))?;

        Ok(Caller {
            subject: token_data.claims.sub,
            roles: token_data.claims.realm_access.roles,
        })
    }
}

impl FromRequestParts<Arc<AppState>> for Customer {
    type Rejection = AppError;

    async fn from_request_parts(
        parts: &mut Parts,
        app: &Arc<AppState>,
    ) -> Result<Customer, AppError> {
        let caller = Caller::from_request_parts(parts, app).await?;

        if !caller.roles.iter().any(|r| r == "CUSTOMER") {
            return Err(AppError::Forbidden(format!(
                "{} has no role CUSTOMER",
                caller.subject
            )));
        }

        Ok(Customer(caller))
    }
}

impl FromRequestParts<Arc<AppState>> for GateStaff {
    type Rejection = AppError;

    async fn from_request_parts(
        parts: &mut Parts,
        app: &Arc<AppState>,
    ) -> Result<GateStaff, AppError> {
        let caller = Caller::from_request_parts(parts, app).await?;

        if !caller.roles.iter().any(|r| r == "GATE_STAFF") {
            return Err(AppError::Forbidden(format!(
                "{} has no role GATE_STAFF",
                caller.subject
            )));
        }

        Ok(GateStaff(caller))
    }
}