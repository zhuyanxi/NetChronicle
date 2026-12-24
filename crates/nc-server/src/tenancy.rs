use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::{ensure, Context};
use axum::extract::{Request, State};
use axum::http::{header, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use jsonwebtoken::{decode, decode_header, jwk::JwkSet, Algorithm, DecodingKey, Validation};
use nc_server::{api, config::ServerConfig, state::AppState};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    issuer: String,
    audience: String,
    jwks: JwkSet,
    tenants: BTreeMap<String, BTreeMap<String, Role>>,
}

#[derive(Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Role {
    Reader,
    Writer,
    Admin,
}

impl Role {
    fn allows(self, method: &Method, path: &str) -> bool {
        if self == Self::Admin {
            return true;
        }
        if matches!(*method, Method::GET | Method::HEAD) {
            return matches!(
                path,
                "/v1/health"
                    | "/v1/health/live"
                    | "/v1/health/ready"
                    | "/v1/stats"
                    | "/v1/capabilities"
                    | "/v1/graph/as-of"
                    | "/v1/graph/during"
                    | "/v1/graph/diff"
                    | "/v1/changes"
                    | "/v1/changes/stream"
                    | "/v1/analysis/apps"
                    | "/v1/analysis/runs"
                    | "/v1/analysis/reports"
            ) || path.starts_with("/v1/analysis/reports/")
                || (path.starts_with("/v1/entities/") && path.ends_with("/history"))
                || (path.starts_with("/v1/relations/") && path.ends_with("/metrics"));
        }
        method == Method::POST
            && (matches!(path, "/v1/query/path" | "/v1/query/traverse")
                || (self == Self::Writer
                    && matches!(
                        path,
                        "/v1/entities"
                            | "/v1/relations"
                            | "/v1/metrics"
                            | "/v1/analysis/runs"
                            | "/v1/analysis/imports/k6-prometheus"
                            | "/v1/analysis/reports"
                    )))
    }
}

#[derive(Deserialize)]
struct Claims {
    sub: String,
}

struct Policy {
    keys: Arc<BTreeMap<String, DecodingKey>>,
    validation: Validation,
    grants: BTreeMap<String, Role>,
}

impl Policy {
    fn subject(&self, request: &Request) -> Option<String> {
        let authorization = request
            .headers()
            .get(header::AUTHORIZATION)?
            .to_str()
            .ok()?;
        let (scheme, token) = authorization.split_once(' ')?;
        if !scheme.eq_ignore_ascii_case("bearer") || token.len() > 16384 {
            return None;
        }
        let key = self.keys.get(&decode_header(token).ok()?.kid?)?;
        Some(
            decode::<Claims>(token, key, &self.validation)
                .ok()?
                .claims
                .sub,
        )
    }
}

async fn authorize(State(policy): State<Arc<Policy>>, request: Request, next: Next) -> Response {
    if request.method() == Method::OPTIONS {
        return next.run(request).await;
    }
    let Some(subject) = policy.subject(&request) else {
        return (StatusCode::UNAUTHORIZED, [(header::WWW_AUTHENTICATE, "Bearer")], Json(serde_json::json!({"error":{"code":"unauthorized","message":"valid access token required"}}))).into_response();
    };
    if !policy
        .grants
        .get(&subject)
        .is_some_and(|role| role.allows(request.method(), request.uri().path()))
    {
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({"error":{"code":"forbidden","message":"permission denied"}})),
        )
            .into_response();
    }
    next.run(request).await
}

pub fn open(config: &ServerConfig) -> anyhow::Result<(Router, Vec<Arc<AppState>>)> {
    let Some(path) = std::env::var_os("NC_TENANTS_FILE") else {
        let state = AppState::open(config.clone()).context("opening data directory")?;
        return Ok((api::router(state.clone()), vec![state]));
    };
    let settings =
        serde_json::from_slice(&std::fs::read(path).context("reading NC_TENANTS_FILE")?)?;
    build(config, settings)
}

fn build(
    config: &ServerConfig,
    settings: Settings,
) -> anyhow::Result<(Router, Vec<Arc<AppState>>)> {
    ensure!(
        config.api_token.is_none(),
        "NC_API_TOKEN conflicts with tenant mode"
    );
    ensure!(
        settings.issuer.starts_with("https://") && !settings.audience.trim().is_empty(),
        "invalid issuer or audience"
    );
    ensure!(!settings.tenants.is_empty(), "no tenants configured");
    let mut keys = BTreeMap::new();
    for jwk in settings.jwks.keys {
        ensure!(
            matches!(
                jwk.algorithm,
                jsonwebtoken::jwk::AlgorithmParameters::RSA(_)
            ),
            "expected RSA signing key"
        );
        let id = jwk.common.key_id.as_ref().context("missing key id")?;
        ensure!(
            !id.is_empty()
                && keys
                    .insert(id.clone(), DecodingKey::from_jwk(&jwk)?)
                    .is_none(),
            "invalid or repeated key id"
        );
    }
    ensure!(!keys.is_empty(), "no verification keys");
    let keys = Arc::new(keys);
    let mut validation = Validation::new(Algorithm::RS256);
    validation.set_issuer(&[settings.issuer]);
    validation.set_audience(&[settings.audience]);
    validation.set_required_spec_claims(&["exp", "iss", "sub", "aud"]);
    validation.validate_nbf = true;
    validation.leeway = 0;
    let mut router = Router::new();
    let mut states = Vec::new();
    for (name, grants) in settings.tenants {
        ensure!(
            (1..=63).contains(&name.len())
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-'),
            "invalid tenant name"
        );
        ensure!(
            !grants.is_empty() && grants.keys().all(|subject| !subject.trim().is_empty()),
            "invalid grants"
        );
        let mut tenant = config.clone();
        tenant.data_dir = config.data_dir.join("tenants").join(&name);
        let state = AppState::open_with_tenant_auth(tenant, true)?;
        let policy = Arc::new(Policy {
            keys: keys.clone(),
            validation: validation.clone(),
            grants,
        });
        let service =
            api::router(state.clone()).layer(middleware::from_fn_with_state(policy, authorize));
        router = router.nest_service(&format!("/tenants/{name}"), service);
        states.push(state);
    }
    Ok((router, states))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tower::ServiceExt;

    #[tokio::test]
    async fn tenancy_isolates_storage_and_rejects_anonymous_requests() {
        let dir = tempfile::tempdir().unwrap();
        let config = ServerConfig {
            data_dir: dir.path().to_owned(),
            workers: false,
            ..Default::default()
        };
        let settings = serde_json::from_value(serde_json::json!({
            "issuer":"https://id.example", "audience":"api",
            "jwks":{"keys":[{"kid":"example","kty":"RSA","n":"AQAB","e":"AQAB"}]},
            "tenants":{"alpha":{"user":"reader"},"beta":{"admin":"admin"}}
        }))
        .unwrap();
        let (router, states) = build(&config, settings).unwrap();
        assert_ne!(states[0].meta.path(), states[1].meta.path());
        for (path, status) in [
            ("/v1/stats", 404),
            ("/tenants/alpha/v1/stats", 401),
            ("/tenants/beta/v1/changes/stream", 401),
            ("/tenants/alpha/v1/analysis/apps", 401),
            ("/tenants/beta/v1/analysis/reports/demo/shop/x", 401),
        ] {
            let request = Request::builder()
                .uri(path)
                .body(axum::body::Body::empty())
                .unwrap();
            assert_eq!(
                router.clone().oneshot(request).await.unwrap().status(),
                status
            );
        }
        assert!(!Role::Reader.allows(&Method::POST, "/v1/entities"));
        assert!(Role::Reader.allows(&Method::POST, "/v1/query/path"));
        assert!(Role::Writer.allows(&Method::POST, "/v1/entities"));
        assert!(!Role::Writer.allows(&Method::POST, "/v1/jobs/catalog.persist/run"));
        for path in [
            "/v1/analysis/runs",
            "/v1/analysis/imports/k6-prometheus",
            "/v1/analysis/reports",
        ] {
            assert!(!Role::Reader.allows(&Method::POST, path), "{path}");
            assert!(Role::Writer.allows(&Method::POST, path), "{path}");
        }
        for path in [
            "/v1/analysis/apps",
            "/v1/analysis/runs",
            "/v1/analysis/reports",
            "/v1/analysis/reports/demo/shop/x",
        ] {
            assert!(Role::Reader.allows(&Method::GET, path), "{path}");
        }
    }
}
