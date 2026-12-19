use openidconnect::core::{CoreAuthenticationFlow, CoreClient, CoreProviderMetadata};
use openidconnect::{
    AuthorizationCode, ClientId, ClientSecret, CsrfToken, IssuerUrl, Nonce, OAuth2TokenResponse,
    PkceCodeChallenge, PkceCodeVerifier, RedirectUrl, TokenResponse,
};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use topcoat::context::Cx;
use topcoat::router::{
    Body, HeaderValue, Layer, LayerFuture, Method, Next, Path, StatusCode, header, request,
    response::Response,
};

tokio::task_local! { pub(crate) static ACCESS_TOKEN: String; }
static LOGIN: OnceLock<Login> = OnceLock::new();
const COOKIE: &str = "__Host-nc-session";

enum Entry {
    Pending {
        state: CsrfToken,
        nonce: Nonce,
        verifier: PkceCodeVerifier,
    },
    Active(String),
}

struct Login {
    metadata: CoreProviderMetadata,
    client_id: ClientId,
    secret: ClientSecret,
    redirect: RedirectUrl,
    http: openidconnect::reqwest::Client,
    sessions: Mutex<HashMap<String, (Instant, Entry)>>,
}

pub async fn initialize() -> Result<bool, &'static str> {
    let required = |name| {
        std::env::var(name)
            .ok()
            .filter(|value| !value.trim().is_empty())
            .ok_or("incomplete OIDC configuration")
    };
    if !std::env::vars_os().any(|(name, _)| name.to_string_lossy().starts_with("NC_OIDC_")) {
        return Ok(false);
    }
    if std::env::var_os("NC_API_TOKEN").is_some() {
        return Err("OIDC cannot use a shared NC_API_TOKEN");
    }
    let issuer = IssuerUrl::new(required("NC_OIDC_ISSUER")?).map_err(|_| "invalid issuer")?;
    let redirect =
        RedirectUrl::new(required("NC_OIDC_REDIRECT_URL")?).map_err(|_| "invalid redirect")?;
    if issuer.url().scheme() != "https"
        || redirect.url().scheme() != "https"
        || redirect.url().path() != "/"
        || redirect.url().query().is_some()
        || redirect.url().fragment().is_some()
    {
        return Err("expected HTTPS issuer and HTTPS console root callback");
    }
    let client_id = ClientId::new(required("NC_OIDC_CLIENT_ID")?);
    let secret = ClientSecret::new(required("NC_OIDC_CLIENT_SECRET")?);
    let http = openidconnect::reqwest::Client::builder()
        .https_only(true)
        .timeout(Duration::from_secs(10))
        .redirect(openidconnect::reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "OIDC client unavailable")?;
    let metadata = CoreProviderMetadata::discover_async(issuer, &http)
        .await
        .map_err(|_| "OIDC discovery failed")?;
    if metadata.authorization_endpoint().url().scheme() != "https"
        || metadata
            .token_endpoint()
            .is_none_or(|url| url.url().scheme() != "https")
    {
        return Err("expected HTTPS OIDC endpoints");
    }
    LOGIN
        .set(Login {
            metadata,
            client_id,
            secret,
            redirect,
            http,
            sessions: Mutex::default(),
        })
        .map_err(|_| "OIDC already configured")?;
    Ok(true)
}

fn response(status: StatusCode) -> Response {
    let mut response = Response::new(Body::from(String::new()));
    *response.status_mut() = status;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    response
}

fn cookie(id: &str, lifetime: Duration) -> HeaderValue {
    HeaderValue::from_str(&format!(
        "{COOKIE}={id}; Path=/; Secure; HttpOnly; SameSite=Lax; Max-Age={}",
        lifetime.as_secs()
    ))
    .expect("generated cookie")
}

impl Login {
    fn store(&self, entry: Entry, lifetime: Duration, location: &str) -> Response {
        let mut sessions = self.sessions.lock().unwrap();
        sessions.retain(|_, (expiry, _)| *expiry > Instant::now());
        if sessions.len() >= 4096 {
            return response(StatusCode::SERVICE_UNAVAILABLE);
        }
        let id = CsrfToken::new_random();
        sessions.insert(id.secret().clone(), (Instant::now() + lifetime, entry));
        let mut result = response(StatusCode::SEE_OTHER);
        result.headers_mut().insert(
            header::LOCATION,
            HeaderValue::from_str(location).expect("validated URL"),
        );
        result
            .headers_mut()
            .insert(header::SET_COOKIE, cookie(id.secret(), lifetime));
        result
    }

    async fn authenticate(&self, id: &str, query: &str) -> Option<Response> {
        let client = CoreClient::from_provider_metadata(
            self.metadata.clone(),
            self.client_id.clone(),
            Some(self.secret.clone()),
        )
        .set_redirect_uri(self.redirect.clone());
        let params: HashMap<_, _> = reqwest::Url::parse("https://localhost/")
            .ok()?
            .join(&format!("?{query}"))
            .ok()?
            .query_pairs()
            .into_owned()
            .collect();
        if params.contains_key("error") {
            return None;
        }
        if let Some(code) = params.get("code") {
            let (
                expiry,
                Entry::Pending {
                    state,
                    nonce,
                    verifier,
                },
            ) = self.sessions.lock().unwrap().remove(id)?
            else {
                return None;
            };
            if expiry <= Instant::now() || params.get("state")? != state.secret() {
                return None;
            }
            let tokens = client
                .exchange_code(AuthorizationCode::new(code.clone()))
                .ok()?
                .set_pkce_verifier(verifier)
                .request_async(&self.http)
                .await
                .ok()?;
            let claims = tokens
                .id_token()?
                .claims(&client.id_token_verifier(), &nonce)
                .ok()?;
            let lifetime = (claims.expiration() - chrono::Utc::now())
                .to_std()
                .ok()?
                .min(tokens.expires_in()?)
                .min(Duration::from_secs(3600));
            if lifetime.as_secs() == 0 {
                return None;
            }
            return Some(self.store(
                Entry::Active(tokens.access_token().secret().clone()),
                lifetime,
                "/",
            ));
        }
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let (url, state, nonce) = client
            .authorize_url(
                CoreAuthenticationFlow::AuthorizationCode,
                CsrfToken::new_random,
                Nonce::new_random,
            )
            .set_pkce_challenge(challenge)
            .url();
        Some(self.store(
            Entry::Pending {
                state,
                nonce,
                verifier,
            },
            Duration::from_secs(300),
            url.as_str(),
        ))
    }
}

pub(crate) struct SessionLayer;

impl Layer for SessionLayer {
    fn path(&self) -> Option<&Path> {
        None
    }

    fn handle<'a>(&'a self, cx: &'a Cx, body: Body, next: Next<'a>) -> LayerFuture<'a> {
        Box::pin(async move {
            let Some(login) = LOGIN.get() else {
                return next.run(cx, body).await;
            };
            let id = request::headers(cx)
                .get(header::COOKIE)
                .and_then(|value| value.to_str().ok())
                .unwrap_or("")
                .split(';')
                .filter_map(|pair| pair.trim().split_once('='))
                .find(|(name, _)| *name == COOKIE)
                .map(|(_, value)| value)
                .unwrap_or("");
            let uri = request::uri(cx);
            if request::method(cx) == Method::POST
                && uri.path() == "/"
                && uri.query() == Some("logout")
            {
                login.sessions.lock().unwrap().remove(id);
                let mut result = response(StatusCode::NO_CONTENT);
                result
                    .headers_mut()
                    .insert(header::SET_COOKIE, cookie("", Duration::ZERO));
                result.headers_mut().insert(
                    "clear-site-data",
                    HeaderValue::from_static("\"cookies\", \"storage\", \"cache\""),
                );
                return Ok(result);
            }
            let token = login
                .sessions
                .lock()
                .unwrap()
                .get(id)
                .and_then(|(expiry, entry)| match entry {
                    Entry::Active(token) if *expiry > Instant::now() => Some(token.clone()),
                    _ => None,
                });
            if let Some(token) = token {
                let mut result = ACCESS_TOKEN.scope(token, next.run(cx, body)).await?;
                result.headers_mut().insert(
                    header::CACHE_CONTROL,
                    HeaderValue::from_static("private, no-store"),
                );
                return Ok(result);
            }
            if request::method(cx) != Method::GET {
                return Ok(response(StatusCode::UNAUTHORIZED));
            }
            let query = if uri.path() == "/" {
                uri.query().unwrap_or("")
            } else {
                ""
            };
            Ok(login
                .authenticate(id, query)
                .await
                .unwrap_or_else(|| response(StatusCode::UNAUTHORIZED)))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn callback_requires_single_use_browser_state() {
        let login = Login {
            metadata: serde_json::from_value(serde_json::json!({
                "issuer":"https://id.example.org",
                "authorization_endpoint":"https://id.example.org/authorize",
                "token_endpoint":"https://id.example.org/token",
                "jwks_uri":"https://id.example.org/keys",
                "response_types_supported":["code"],
                "subject_types_supported":["public"],
                "id_token_signing_alg_values_supported":["RS256"]
            }))
            .unwrap(),
            client_id: ClientId::new("console".into()),
            secret: ClientSecret::new(CsrfToken::new_random().secret().clone()),
            redirect: RedirectUrl::new("https://console.example.org/".into()).unwrap(),
            http: openidconnect::reqwest::Client::new(),
            sessions: Mutex::default(),
        };
        let redirect = login.authenticate("", "").await.unwrap();
        assert_eq!(redirect.status(), StatusCode::SEE_OTHER);
        let url =
            reqwest::Url::parse(redirect.headers()[header::LOCATION].to_str().unwrap()).unwrap();
        let params: HashMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(params["code_challenge_method"], "S256");
        assert!(!params["nonce"].is_empty());
        let cookie = redirect.headers()[header::SET_COOKIE].to_str().unwrap();
        let id = cookie.split(';').next().unwrap().split_once('=').unwrap().1;
        let callback = format!("code=unused&state={}", params["state"]);
        assert!(login.authenticate("other", &callback).await.is_none());
        assert!(
            login
                .authenticate(id, "code=unused&state=wrong")
                .await
                .is_none()
        );
        assert!(login.authenticate(id, &callback).await.is_none());
        assert!(login.sessions.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn concurrent_requests_do_not_share_tokens() {
        let scoped = |name: &'static str| {
            ACCESS_TOKEN.scope(name.to_owned(), async move {
                tokio::task::yield_now().await;
                ACCESS_TOKEN.with(|value| assert_eq!(value, name));
            })
        };
        tokio::join!(scoped("first"), scoped("second"));
        assert!(ACCESS_TOKEN.try_with(Clone::clone).is_err());
    }

    #[test]
    fn session_cookie_is_host_only() {
        assert_eq!(
            cookie("opaque", Duration::from_secs(30)),
            "__Host-nc-session=opaque; Path=/; Secure; HttpOnly; SameSite=Lax; Max-Age=30"
        );
    }
}
