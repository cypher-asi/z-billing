//! Serves the zauth web app (the built `web/` directory) from zid-server.
//!
//! Decision: the hosted deployment is a single Vercel container service with
//! a catch-all rewrite (vercel.json), so the app ships inside the same image
//! and is served on the same origin as the API: no CORS, no second service,
//! no dashboard change, and the cron keeps working.
//!
//! Invariants:
//! - The app is only the router *fallback*: every API route, `/cron/cleanup`
//!   and `/.well-known/jwks.json` keep priority, and reserved API prefixes
//!   never fall through to the app.
//! - Only GET and HEAD are served. A browser navigation (`Accept: text/html`,
//!   no file extension) to any other path gets `index.html` so client-side
//!   routes such as `/account` or OAuth callbacks load the app; other
//!   requests get the file or 404, as before the app existed.
//! - Every app response carries a strict Content-Security-Policy: scripts
//!   only from this origin plus `wasm-unsafe-eval` for the crypto module,
//!   network only to this origin and the Have I Been Pwned range API (the
//!   app's breached-password check sends a 5-character hash prefix), no
//!   framing. Images come from this origin, `data:` URLs and the origin of
//!   `APP_BASE_URL`, which profile photo links are built from (see
//!   [`csp`] for how that origin is validated).

use std::convert::Infallible;
use std::path::{Path, PathBuf};

use axum::{
    body::Body,
    extract::Request,
    http::{header, HeaderValue, Method, StatusCode},
    response::{IntoResponse, Response},
    Router,
};
use tower::ServiceExt;
use tower_http::services::{ServeDir, ServeFile};

mod csp;

/// Environment variable naming the built web app directory.
pub const WEB_APP_DIR_ENV: &str = "WEB_APP_DIR";

/// Path prefixes owned by the API; never answered with the app.
const RESERVED_PREFIXES: [&str; 3] = ["/v1/", "/.well-known/", "/cron/"];

/// Hashed build assets never change under the same name.
const IMMUTABLE: &str = "public, max-age=31536000, immutable";
/// Everything else (index.html, icons) is revalidated on each load.
const REVALIDATE: &str = "no-cache";

/// Add the web app in `dir` as the fallback of `router`, allowing images
/// from the origin of `app_base_url` (the `APP_BASE_URL` setting).
///
/// Returns `router` unchanged, with a warning, when `dir` has no
/// `index.html`, so a missing build never breaks the API.
pub fn with_web_app(router: Router, dir: &Path, app_base_url: &str) -> Router {
    let index = dir.join("index.html");
    if !index.is_file() {
        tracing::warn!(dir = %dir.display(), "Web app directory has no index.html; not serving it");
        return router;
    }
    let image_origin = csp::image_origin(app_base_url);
    if image_origin.is_none() {
        tracing::warn!(
            "APP_BASE_URL is not a plain http(s) origin; images load from this origin only"
        );
    }
    tracing::info!(dir = %dir.display(), image_origin = ?image_origin, "Serving web app");
    let app = WebApp {
        files: ServeDir::new(dir),
        index,
        policy: csp::content_security_policy(image_origin.as_deref()),
    };
    router.fallback(move |req: Request| {
        let app = app.clone();
        async move { app.serve(req).await }
    })
}

/// The web app directory from [`WEB_APP_DIR_ENV`], if set.
pub fn web_app_dir_from_env() -> Option<PathBuf> {
    std::env::var(WEB_APP_DIR_ENV)
        .ok()
        .filter(|dir| !dir.trim().is_empty())
        .map(PathBuf::from)
}

#[derive(Clone)]
struct WebApp {
    files: ServeDir,
    index: PathBuf,
    policy: HeaderValue,
}

impl WebApp {
    async fn serve(self, req: Request) -> Response {
        let path = req.uri().path().to_string();
        let readable = matches!(*req.method(), Method::GET | Method::HEAD);
        if !readable || is_reserved(&path) {
            return StatusCode::NOT_FOUND.into_response();
        }
        let served: Result<_, Infallible> = if is_navigation(&req) {
            ServeFile::new(&self.index).oneshot(req).await
        } else {
            self.files.oneshot(req).await
        };
        match served {
            Ok(response) => with_headers(response.map(Body::new), &path, &self.policy),
            Err(never) => match never {},
        }
    }
}

fn is_reserved(path: &str) -> bool {
    RESERVED_PREFIXES
        .iter()
        .any(|prefix| path.starts_with(prefix))
}

/// A page load by a browser, as opposed to a file or API request.
fn is_navigation(req: &Request) -> bool {
    let wants_html = req
        .headers()
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|accept| accept.contains("text/html"));
    let last_segment = req.uri().path().rsplit('/').next().unwrap_or_default();
    wants_html && !last_segment.contains('.')
}

fn with_headers(mut response: Response, path: &str, policy: &HeaderValue) -> Response {
    let cache = if path.starts_with("/assets/") && response.status().is_success() {
        IMMUTABLE
    } else {
        REVALIDATE
    };
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_SECURITY_POLICY, policy.clone());
    let fixed = [
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::X_FRAME_OPTIONS, "DENY"),
        (header::REFERRER_POLICY, "no-referrer"),
        (
            header::STRICT_TRANSPORT_SECURITY,
            crate::http_layers::STRICT_TRANSPORT_SECURITY,
        ),
        (header::CACHE_CONTROL, cache),
    ];
    for (name, value) in fixed {
        headers.insert(name, HeaderValue::from_static(value));
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::get;

    const DEFAULT_BASE_URL: &str = "https://zauth.zero.tech";

    fn app(dir: &Path) -> Router {
        app_with_base_url(dir, DEFAULT_BASE_URL)
    }

    fn app_with_base_url(dir: &Path, app_base_url: &str) -> Router {
        let api = Router::new().route("/health", get(|| async { "ok" }));
        with_web_app(api, dir, app_base_url)
    }

    async fn image_sources(app_base_url: &str) -> String {
        let dir = site();
        let app = app_with_base_url(dir.path(), app_base_url);
        let res = call(app, Method::GET, "/account", "text/html").await;
        let policy = res.headers()[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap();
        let img = policy
            .split("; ")
            .find(|d| d.starts_with("img-src "))
            .unwrap();
        img.to_string()
    }

    fn site() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("index.html"), "<html>app</html>").unwrap();
        std::fs::create_dir(dir.path().join("assets")).unwrap();
        std::fs::write(dir.path().join("assets/app-1a2b.js"), "console.log(1)").unwrap();
        dir
    }

    async fn call(router: Router, method: Method, path: &str, accept: &str) -> Response {
        let req = Request::builder()
            .method(method)
            .uri(path)
            .header(header::ACCEPT, accept)
            .body(Body::empty())
            .unwrap();
        router.oneshot(req).await.unwrap()
    }

    async fn body(response: Response) -> String {
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    #[tokio::test]
    async fn api_routes_keep_priority() {
        let dir = site();
        let res = call(app(dir.path()), Method::GET, "/health", "text/html").await;
        assert_eq!(body(res).await, "ok");
    }

    #[tokio::test]
    async fn root_and_client_routes_serve_the_app_with_csp() {
        let dir = site();
        for path in ["/", "/account", "/oauth/google/callback"] {
            let res = call(app(dir.path()), Method::GET, path, "text/html,*/*").await;
            assert_eq!(res.status(), StatusCode::OK, "{path}");
            assert!(res.headers()[header::CONTENT_SECURITY_POLICY]
                .to_str()
                .unwrap()
                .contains("frame-ancestors 'none'"));
            assert_eq!(res.headers()[header::CACHE_CONTROL], REVALIDATE);
            assert!(res
                .headers()
                .contains_key(header::STRICT_TRANSPORT_SECURITY));
            assert_eq!(body(res).await, "<html>app</html>");
        }
    }

    #[tokio::test]
    async fn images_are_allowed_from_the_app_base_url_origin() {
        let cases = [
            (
                DEFAULT_BASE_URL,
                "img-src 'self' data: https://zauth.zero.tech",
            ),
            (
                "http://localhost:3000/",
                "img-src 'self' data: http://localhost:3000",
            ),
            (
                "https://id.example/app/",
                "img-src 'self' data: https://id.example",
            ),
            ("https://a.example;script-src *", "img-src 'self' data:"),
            ("not a url", "img-src 'self' data:"),
        ];
        for (base_url, expected) in cases {
            assert_eq!(image_sources(base_url).await, expected, "{base_url}");
        }
    }

    #[tokio::test]
    async fn hashed_assets_are_cached_immutably() {
        let dir = site();
        let res = call(app(dir.path()), Method::GET, "/assets/app-1a2b.js", "*/*").await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()[header::CACHE_CONTROL], IMMUTABLE);
    }

    #[tokio::test]
    async fn api_prefixes_and_non_browser_misses_stay_404() {
        let dir = site();
        let cases = [
            (Method::GET, "/v1/unknown", "text/html"),
            (Method::GET, "/.well-known/other", "text/html"),
            (Method::GET, "/account", "application/json"),
            (Method::POST, "/account", "text/html"),
            (Method::GET, "/assets/missing.js", "text/html"),
        ];
        for (method, path, accept) in cases {
            let res = call(app(dir.path()), method.clone(), path, accept).await;
            assert_eq!(res.status(), StatusCode::NOT_FOUND, "{method} {path}");
        }
    }

    #[tokio::test]
    async fn missing_build_leaves_router_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let res = call(app(dir.path()), Method::GET, "/", "text/html").await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
    }
}
